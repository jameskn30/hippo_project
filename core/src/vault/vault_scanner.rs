use std::{collections::BTreeMap, io, path::Path, thread, time::Duration};

use anyhow::{Context, Result};
use rusqlite::{Connection, TransactionBehavior};

use super::{
    note_repository::{self, Vault},
    source_loader,
};

const READ_ATTEMPTS: usize = 3;
const SETTLE: Duration = Duration::from_millis(50);

pub struct ScanResult {
    pub vault: Vault,
    /// An incomplete scan carries a diagnostic alongside the vault.
    pub outcome: Result<ScanCounts, String>,
}

#[derive(Default)]
pub struct ScanCounts {
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub deleted: usize,
}

pub fn scan(db: &mut Connection, id: i64) -> Result<ScanResult> {
    let mut tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let vault = note_repository::get_vault(&tx, id)?;
    // The savepoint lets us roll back note changes and still record the scan failure.
    let savepoint = tx.savepoint()?;
    let outcome = match reconcile(&savepoint, &vault) {
        Ok(counts) => {
            savepoint.commit()?;
            note_repository::record_scan(&tx, id, true, None)?;
            Ok(counts)
        }
        Err(ScanError::Filesystem(error)) => {
            // Finish the savepoint explicitly so rollback errors propagate.
            savepoint.finish()?;
            let message = format!("{error:#}");
            note_repository::record_scan(
                &tx,
                id,
                source_loader::root_available(&vault.root),
                Some(&message),
            )?;
            Err(message)
        }
        Err(ScanError::Storage(error)) => return Err(error),
    };
    tx.commit()?;
    Ok(ScanResult { vault, outcome })
}

enum ScanError {
    Filesystem(anyhow::Error),
    Storage(anyhow::Error),
}

impl From<io::Error> for ScanError {
    fn from(error: io::Error) -> Self {
        Self::Filesystem(error.into())
    }
}

fn reconcile(db: &Connection, vault: &Vault) -> Result<ScanCounts, ScanError> {
    let root = &vault.root;
    source_loader::directory_state(root, root)
        .with_context(|| format!("Access vault {}", root.display()))
        .map_err(ScanError::Filesystem)?;
    let mut remaining = note_repository::catalog(db, vault.id)
        .map_err(|error| ScanError::Storage(error.into()))?
        .into_iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect::<BTreeMap<_, _>>();
    let mut counts = ScanCounts::default();
    let inventory =
        source_loader::walk_tree(root, "Scan", |path, relative| -> Result<(), ScanError> {
            let content = read_with_retry(root, path)
                .with_context(|| format!("Read {}", path.display()))
                .map_err(ScanError::Filesystem)?;
            let hash = note_repository::hash(&content);
            match remaining.remove(relative) {
                None => {
                    note_repository::insert_note(db, vault.id, relative, &content, &hash)
                        .map_err(|error| ScanError::Storage(error.into()))?;
                    counts.created += 1;
                }
                Some(previous) if previous.hash == hash => counts.unchanged += 1,
                Some(previous) => {
                    note_repository::update_capture(db, &previous, &content, &hash)
                        .map_err(ScanError::Storage)?;
                    counts.updated += 1;
                }
            }
            Ok(())
        })?;

    // Recheck missing paths after a short delay to avoid deleting notes during transient changes.
    source_loader::verify_inventory(root, &inventory)?;
    if !remaining.is_empty() {
        confirm_absence(root, remaining.keys())?;
        thread::sleep(SETTLE);
        confirm_absence(root, remaining.keys())?;
        source_loader::verify_inventory(root, &inventory)?;
    }
    for previous in remaining.values() {
        note_repository::mark_deleted(db, previous).map_err(ScanError::Storage)?;
        counts.deleted += 1;
    }
    Ok(counts)
}

fn confirm_absence<'a>(root: &Path, paths: impl Iterator<Item = &'a String>) -> io::Result<()> {
    for path in paths.map(Path::new) {
        if !source_loader::is_absent(root, path)? {
            return Err(source_loader::invalid(
                path,
                "Note exists outside scanned inventory",
            ));
        }
    }
    Ok(())
}

fn read_with_retry(root: &Path, path: &Path) -> io::Result<String> {
    for _ in 1..READ_ATTEMPTS {
        match source_loader::read_source(root, path) {
            Err(error) if error.kind() != io::ErrorKind::InvalidData => thread::sleep(SETTLE),
            result => return result,
        }
    }
    source_loader::read_source(root, path)
}
