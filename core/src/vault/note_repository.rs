use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use chrono::{SecondsFormat, Utc};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params};
use sha2::{Digest, Sha256};

use crate::{common::database::canonical_database_path, schema};

const VAULT_FIELDS: &str = "vault_id, root_path, display_name";
const CAPTURE_FIELDS: &str = "note_id, relative_path, content_hash, revision";

pub struct Vault {
    pub id: i64,
    pub root: PathBuf,
    pub name: String,
}

impl Vault {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            root: PathBuf::from(row.get::<_, String>(1)?),
            name: row.get(2)?,
        })
    }
}

/// Open an existing database and verify its migration history before serving queries.
pub fn open_database(path: &Path) -> Result<Connection> {
    let path = canonical_database_path(path)?;
    let db = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.pragma_update(None, "foreign_keys", "ON")?;
    let enabled: i64 = db.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    ensure!(
        enabled == 1,
        "SQLite foreign-key enforcement is unavailable"
    );
    schema::validate(&db)?;
    Ok(db)
}

pub fn list(db: &Connection) -> rusqlite::Result<Vec<Vault>> {
    let mut statement = db.prepare(&format!(
        "SELECT {VAULT_FIELDS} FROM vault ORDER BY vault_id"
    ))?;
    statement.query_map([], Vault::from_row)?.collect()
}

pub(super) fn create_vault(db: &Connection, root: &str, name: &str) -> rusqlite::Result<Vault> {
    db.query_row(
        &format!(
            "INSERT INTO vault (root_path, display_name) VALUES (?1, ?2) RETURNING {VAULT_FIELDS}"
        ),
        (root, name),
        Vault::from_row,
    )
}

pub fn get_vault(db: &Connection, id: i64) -> Result<Vault> {
    db.query_row(
        &format!("SELECT {VAULT_FIELDS} FROM vault WHERE vault_id = ?"),
        [id],
        Vault::from_row,
    )
    .optional()?
    .with_context(|| format!("Vault {id} is not registered"))
}

pub(super) fn record_scan(
    db: &Connection,
    id: i64,
    available: bool,
    error: Option<&str>,
) -> Result<()> {
    let availability = if available { "ok" } else { "not_ok" };
    let status = if error.is_none() { "ok" } else { "not_ok" };
    let successful_at = error.is_none().then(timestamp);
    db.execute(
        "UPDATE vault SET availability = ?1, scan_status = ?2,
            last_successful_scan_at = COALESCE(?3, last_successful_scan_at),
            last_scan_error = ?4 WHERE vault_id = ?5",
        params![availability, status, successful_at, error, id],
    )?;
    Ok(())
}

pub(super) struct CatalogEntry {
    pub(super) id: i64,
    pub(super) path: String,
    pub(super) hash: String,
    pub(super) revision: i64,
}

/// List active capture metadata for a full vault scan.
pub(super) fn catalog(db: &Connection, vault_id: i64) -> rusqlite::Result<Vec<CatalogEntry>> {
    let mut statement = db.prepare(&format!(
        "SELECT {CAPTURE_FIELDS} FROM note
         WHERE vault_id = ? AND deleted_at IS NULL ORDER BY note_id",
    ))?;
    statement.query_map([vault_id], catalog_entry)?.collect()
}

/// Look up the active capture at one vault-relative path.
pub(super) fn capture_at(
    db: &Connection,
    vault_id: i64,
    path: &str,
) -> rusqlite::Result<Option<CatalogEntry>> {
    db.query_row(
        &format!(
            "SELECT {CAPTURE_FIELDS} FROM note
             WHERE vault_id = ? AND relative_path = ? AND deleted_at IS NULL",
        ),
        (vault_id, path),
        catalog_entry,
    )
    .optional()
}

/// Decode the metadata shared by full scans and path lookups.
fn catalog_entry(row: &Row<'_>) -> rusqlite::Result<CatalogEntry> {
    Ok(CatalogEntry {
        id: row.get(0)?,
        path: row.get(1)?,
        hash: row.get(2)?,
        revision: row.get(3)?,
    })
}

/// Fetch a bounded batch of notes for the active processor.
pub(super) fn pending_ids(
    db: &Connection,
    vault_id: i64,
    version: &str,
    limit: u16,
) -> rusqlite::Result<Vec<i64>> {
    let mut statement = db.prepare_cached(
        "SELECT note_id FROM note WHERE vault_id = ? AND deleted_at IS NULL
         AND required_processor_version = ? AND processing_status IN ('pending', 'processing')
         ORDER BY note_id LIMIT ?",
    )?;
    statement
        .query_map((vault_id, version, limit), |row| row.get(0))?
        .collect()
}

pub(super) fn hash(content: &str) -> String {
    format!("{:x}", Sha256::digest(content))
}

pub(super) fn insert_note(
    db: &Connection,
    vault_id: i64,
    path: &str,
    content: &str,
    hash: &str,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO note (vault_id, relative_path, content, content_hash) VALUES (?1, ?2, ?3, ?4)",
        params![vault_id, path, content, hash],
    )?;
    Ok(())
}

// The partial unique constraint applies to active paths only, so a
// previously deleted path can be seeded again with a new note ID.
pub(super) fn insert_missing_note(
    db: &Connection,
    vault_id: i64,
    path: &str,
    content: &str,
) -> rusqlite::Result<bool> {
    let exists: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM note WHERE vault_id = ?1 AND relative_path = ?2 AND deleted_at IS NULL)",
        (vault_id, path),
        |row| row.get(0),
    )?;
    if exists {
        return Ok(false);
    }
    insert_note(db, vault_id, path, content, &hash(content))?;
    Ok(true)
}

/// Capture changed content and advance the note's pending revision.
pub(super) fn update_capture(
    db: &Connection,
    note: &CatalogEntry,
    content: &str,
    hash: &str,
) -> Result<()> {
    let affected = db.execute(
        "UPDATE note SET content = ?1, content_hash = ?2,
            revision = revision + CASE WHEN content = ?1 THEN 0 ELSE 1 END,
            processing_status = CASE WHEN content = ?1 THEN processing_status ELSE 'pending' END,
            last_error = CASE WHEN content = ?1 THEN last_error ELSE NULL END
         WHERE note_id = ?3 AND revision = ?4 AND deleted_at IS NULL",
        params![content, hash, note.id, note.revision],
    )?;
    ensure!(
        affected == 1,
        "Note {} is missing, deleted, or no longer at revision {}; reload before updating",
        note.id,
        note.revision
    );
    Ok(())
}

/// Keep the last capture and advance the revision to invalidate in-flight index work.
pub(super) fn mark_deleted(db: &Connection, note: &CatalogEntry) -> Result<()> {
    let affected = db.execute(
        "UPDATE note SET deleted_at = ?1, revision = revision + 1
         WHERE note_id = ?2 AND revision = ?3 AND deleted_at IS NULL",
        params![timestamp(), note.id, note.revision],
    )?;
    ensure!(
        affected == 1,
        "Note {} is missing, deleted, or no longer at revision {}; reload before marking it deleted",
        note.id,
        note.revision
    );
    Ok(())
}

pub fn read(db: &Connection, id: i64) -> Result<String> {
    Ok(read_capture(db, id)?.content)
}

pub struct NoteCapture {
    pub id: i64,
    pub vault_id: i64,
    pub path: String,
    pub revision: i64,
    pub content: String,
}

/// Read the Markdown and its revision together so provenance matches the captured content.
pub fn read_capture(db: &Connection, id: i64) -> Result<NoteCapture> {
    ensure!(id > 0, "Note ID must be positive");
    db.query_row(
        "SELECT vault_id, relative_path, revision, content
         FROM note WHERE note_id = ? AND deleted_at IS NULL",
        [id],
        |row| {
            Ok(NoteCapture {
                id,
                vault_id: row.get(0)?,
                path: row.get(1)?,
                revision: row.get(2)?,
                content: row.get(3)?,
            })
        },
    )
    .optional()?
    .with_context(|| format!("Note {id} is missing or deleted"))
}

pub struct NoteStatus {
    pub id: i64,
    pub vault_id: i64,
    pub path: String,
    pub revision: i64,
    pub state: String,
    pub required_processor: String,
    pub error: Option<String>,
    pub indexed_revision: Option<i64>,
    pub index_processor: Option<String>,
}

impl NoteStatus {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            vault_id: row.get(1)?,
            path: row.get(2)?,
            revision: row.get(3)?,
            state: row.get(4)?,
            required_processor: row.get(5)?,
            error: row.get(6)?,
            indexed_revision: row.get(7)?,
            index_processor: row.get(8)?,
        })
    }

    pub fn is_current(&self) -> bool {
        self.state == "ready"
            && self.indexed_revision == Some(self.revision)
            && self.index_processor.as_deref() == Some(&self.required_processor)
    }
}

const STATUS_QUERY: &str = "SELECT n.note_id, n.vault_id, n.relative_path, n.revision,
        n.processing_status, n.required_processor_version, n.last_error,
        i.indexed_revision, i.processor_version
    FROM note AS n LEFT JOIN note_index AS i ON i.note_id = n.note_id";

pub fn note_status(db: &Connection, id: i64) -> Result<NoteStatus> {
    ensure!(id > 0, "Note ID must be positive");
    db.query_row(
        &format!("{STATUS_QUERY} WHERE n.note_id = ? AND n.deleted_at IS NULL"),
        [id],
        NoteStatus::from_row,
    )
    .optional()?
    .with_context(|| format!("Note {id} is missing or deleted"))
}

pub(crate) fn active_note_count(db: &Connection, vault_id: i64) -> Result<u64> {
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM note WHERE vault_id = ? AND deleted_at IS NULL",
            [vault_id],
            |row| row.get(0),
        )
        .context("Count active vault notes")?;
    u64::try_from(count).context("Convert active vault note count")
}

pub fn note_page(
    db: &Connection,
    vault_id: i64,
    after: i64,
    limit: i64,
) -> Result<Vec<NoteStatus>> {
    ensure!(vault_id > 0, "Vault ID must be positive");
    ensure!(after >= 0, "Note cursor must not be negative");
    ensure!(
        (1..=100).contains(&limit),
        "Limit must be between 1 and 100"
    );
    get_vault(db, vault_id)?;
    let mut statement = db.prepare(&format!(
        "{STATUS_QUERY} WHERE n.vault_id = ?1 AND n.note_id > ?2 AND n.deleted_at IS NULL
         ORDER BY n.note_id LIMIT ?3"
    ))?;
    Ok(statement
        .query_map(params![vault_id, after, limit], NoteStatus::from_row)?
        .collect::<rusqlite::Result<_>>()?)
}

fn timestamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub struct SearchResult {
    pub id: i64,
    pub path: String,
    pub title: String,
}

pub fn search(
    db: &Connection,
    vault_id: i64,
    query: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<SearchResult>> {
    ensure!(vault_id > 0, "Vault ID must be positive");
    ensure!(offset >= 0, "Search offset must not be negative");
    ensure!(
        (1..=100).contains(&limit),
        "Limit must be between 1 and 100"
    );
    let expression = super::search::expression(query)?;
    get_vault(db, vault_id)?;
    // Filter out stale index rows here. BM25 weights title matches higher and ranks lower scores first.
    let mut statement = db.prepare(
        "SELECT n.note_id, n.relative_path, i.title, bm25(note_search, 5.0, 1.0) AS score
         FROM note_search
         JOIN note_index AS i ON i.note_id = note_search.rowid
         JOIN note AS n ON n.note_id = i.note_id
         WHERE note_search MATCH ?1 AND n.vault_id = ?2
             AND n.deleted_at IS NULL AND n.processing_status = 'ready'
             AND n.revision = i.indexed_revision AND n.required_processor_version = i.processor_version
         ORDER BY score, n.note_id LIMIT ?3 OFFSET ?4",
    )?;
    Ok(statement
        .query_map(params![expression, vault_id, limit, offset], |row| {
            Ok(SearchResult {
                id: row.get(0)?,
                path: row.get(1)?,
                title: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) struct IndexInput {
    pub(super) path: String,
    pub(super) content: String,
    pub(super) revision: i64,
    pub(super) processor: String,
    pub(super) current: bool,
}

/// Read the captured revision and index freshness for one active note.
pub(super) fn index_input(db: &Connection, id: i64) -> rusqlite::Result<Option<IndexInput>> {
    db.query_row(
        "SELECT n.relative_path, n.content, n.revision, n.required_processor_version,
            EXISTS (SELECT 1 FROM note_index AS i WHERE i.note_id = n.note_id
              AND n.processing_status = 'ready' AND i.indexed_revision = n.revision
              AND i.processor_version = n.required_processor_version)
         FROM note AS n WHERE n.note_id = ?1 AND n.deleted_at IS NULL",
        [id],
        |row| {
            Ok(IndexInput {
                path: row.get(0)?,
                content: row.get(1)?,
                revision: row.get(2)?,
                processor: row.get(3)?,
                current: row.get(4)?,
            })
        },
    )
    .optional()
}

/// Commit the index and ready status together. Return `false` if the result is stale.
pub(super) fn publish_index(
    db: &mut Connection,
    id: i64,
    revision: i64,
    version: &str,
    note: &super::parser::NoteIndexFields,
) -> Result<bool> {
    let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let updated = transaction.execute(
        "UPDATE note SET processing_status = 'ready', last_error = NULL
         WHERE note_id = ?1 AND revision = ?2 AND required_processor_version = ?3 AND deleted_at IS NULL",
        params![id, revision, version],
    )?;
    if updated == 0 {
        return Ok(false);
    }
    transaction.execute(
        "INSERT INTO note_index (note_id, title, frontmatter_json, tags_json, headings_json,
                                 links_json, searchable_text, indexed_revision, processor_version, indexed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT (note_id) DO UPDATE SET
            title = excluded.title, frontmatter_json = excluded.frontmatter_json, tags_json = excluded.tags_json,
            headings_json = excluded.headings_json, links_json = excluded.links_json, searchable_text = excluded.searchable_text,
            indexed_revision = excluded.indexed_revision, processor_version = excluded.processor_version, indexed_at = excluded.indexed_at",
        params![id, note.title, note.frontmatter_json, note.tags_json, note.headings_json, note.links_json,
                note.searchable_text, revision, version, timestamp()],
    )?;
    transaction.commit()?;
    Ok(true)
}

/// Record an error only while the attempted revision still needs indexing.
pub(super) fn record_index_failure(
    db: &Connection,
    id: i64,
    revision: i64,
    version: &str,
    error: &str,
) -> Result<bool> {
    // Another run may have already published a current index for this note.
    let updated = db.execute(
        "UPDATE note SET processing_status = 'failed', last_error = ?1
         WHERE note_id = ?2 AND revision = ?3 AND required_processor_version = ?4
             AND deleted_at IS NULL AND NOT EXISTS (
                 SELECT 1 FROM note_index WHERE note_index.note_id = note.note_id
                     AND note_index.indexed_revision = note.revision
                     AND note_index.processor_version = note.required_processor_version
             )",
        params![error, id, revision, version],
    )?;
    Ok(updated == 1)
}
