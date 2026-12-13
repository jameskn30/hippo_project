//! Scan captures Markdown in SQLite. Index builds searchable fields from that capture.

mod frontmatter;
mod links;
mod note_repository;
mod parser;
mod search;
mod seed;
mod source_loader;
mod transform_worker;
mod vault_registry;
mod vault_scanner;
mod vault_watch;
mod watch_events;

pub use crate::common::database::{RefreshLockMode, lock_refresh};
pub(crate) use note_repository::active_note_count;
pub use note_repository::{
    NoteCapture, NoteStatus, SearchResult, Vault, get_vault, list, note_page, note_status,
    open_database, read, read_capture, search,
};
pub use seed::seed;
pub use transform_worker::{IndexCounts, index};
pub use vault_registry::register;
pub use vault_scanner::{ScanCounts, ScanResult, scan};
pub use vault_watch::watch;

pub struct RefreshResult {
    pub vault: Vault,
    pub outcome: Result<(ScanCounts, IndexCounts), String>,
}

/// Run indexing only after the scan completes successfully.
pub fn refresh(db: &mut rusqlite::Connection, vault_id: i64) -> anyhow::Result<RefreshResult> {
    let scan = scan(db, vault_id)?;
    let outcome = match scan.outcome {
        Ok(scanned) => {
            let (_, indexed) = index(db, vault_id)?;
            Ok((scanned, indexed))
        }
        Err(error) => Err(error),
    };
    Ok(RefreshResult {
        vault: scan.vault,
        outcome,
    })
}
