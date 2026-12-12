use std::{collections::BTreeMap, io, path::Path, thread, time::Duration};

use anyhow::{Context, Result};
use rusqlite::{Connection, TransactionBehavior};

use crate::common::filesystem::{DirectoryIdentity, invalid, root_available, root_identity};

use super::{
    note_repository::{self, Vault},
    source_loader::{self, TreeMode},
};

const READ_ATTEMPTS: usize = 3;
const SETTLE: Duration = Duration::from_millis(50);

/// The selected vault and its scan counts or error message.
pub struct ScanResult {
    pub vault: Vault,
    /// An incomplete scan carries a diagnostic alongside the vault.
    pub outcome: Result<ScanCounts, String>,
}

/// Note totals by outcome, including confirmed soft deletions.
#[derive(Default)]
pub struct ScanCounts {
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub deleted: usize,
}

/// Reconcile the vault's current Markdown inventory on demand.
pub fn scan(db: &mut Connection, id: i64) -> Result<ScanResult> {
    scan_with_root(db, id, None)
}

/// Reconcile a watched vault while checking its remembered root identity.
pub(super) fn scan_watched(
    db: &mut Connection,
    id: i64,
    known_root: &mut Option<DirectoryIdentity>,
) -> Result<ScanResult> {
    scan_with_root(db, id, Some(known_root))
}

/// Commit scan changes and status, or roll back captures and record the error.
fn scan_with_root(
    db: &mut Connection,
    id: i64,
    origin_root: Option<&mut Option<DirectoryIdentity>>,
) -> Result<ScanResult> {
    let mut tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let vault = note_repository::get_vault(&tx, id)?;
    // The savepoint lets us roll back note changes and still record the scan failure.
    let savepoint = tx.savepoint()?;
    let root_check = match &origin_root {
        Some(root) => RootCheck::Watched(**root),
        None => RootCheck::Manual,
    };
    let (outcome, available) = match reconcile(&savepoint, &vault, root_check) {
        Ok(capture) => {
            savepoint.commit()?;
            (Ok(capture), true)
        }
        Err(ScanError::RootChanged(error)) => {
            savepoint.finish()?;
            (Err(error), false)
        }
        Err(ScanError::Filesystem(error)) => {
            // Finish the savepoint explicitly so rollback errors propagate.
            savepoint.finish()?;
            (Err(format!("{error:#}")), root_available(&vault.root))
        }
        Err(ScanError::Storage(error)) => return Err(error),
    };
    note_repository::record_scan(
        &tx,
        id,
        available,
        outcome.as_ref().err().map(String::as_str),
    )?;
    tx.commit()?;
    Ok(ScanResult {
        vault,
        outcome: outcome.map(|(counts, new_root)| {
            if let Some(origin_root_slot) = origin_root {
                *origin_root_slot = Some(new_root);
            }
            counts
        }),
    })
}

enum ScanError {
    Filesystem(anyhow::Error),
    RootChanged(String),
    Storage(anyhow::Error),
}

impl From<io::Error> for ScanError {
    /// Classify read and inventory errors as filesystem failures.
    fn from(error: io::Error) -> Self {
        Self::Filesystem(error.into())
    }
}

enum RootCheck {
    Manual,
    Watched(Option<DirectoryIdentity>),
}

/// Compare the disk inventory with active captures and confirm missing paths.
fn reconcile(
    db: &Connection,
    vault: &Vault,
    root_check: RootCheck,
) -> Result<(ScanCounts, DirectoryIdentity), ScanError> {
    let root = &vault.root;
    let identity = root_identity(root)
        .with_context(|| format!("Access vault {}", root.display()))
        .map_err(ScanError::Filesystem)?;
    if matches!(root_check, RootCheck::Watched(Some(previous)) if previous != identity) {
        return Err(ScanError::RootChanged(format!(
            "Vault directory changed at {}; restore the original directory or restart the watcher",
            root.display()
        )));
    }
    let mut remaining = note_repository::catalog(db, vault.id)
        .map_err(|error| ScanError::Storage(error.into()))?
        .into_iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect::<BTreeMap<_, _>>();
    let mut counts = ScanCounts::default();
    let inventory = source_loader::walk_tree(root, TreeMode::Scan, |path, relative| {
        let previous = remaining.remove(relative);
        capture(db, vault, path, relative, previous.as_ref(), &mut counts)
    })?;
    // Previously indexed paths under a newly excluded folder leave the active catalog
    // after a successful scan. Their presence says nothing about the rest of the vault.
    let missing = || {
        remaining
            .keys()
            .filter(|path| !source_loader::excluded(Path::new(path)))
    };
    let has_missing_notes = missing().next().is_some();
    if matches!(root_check, RootCheck::Watched(None))
        && counts.created + counts.updated + counts.unchanged == 0
        && has_missing_notes
    {
        return Err(ScanError::RootChanged(format!(
            "Vault at {} appears empty on startup; confirm it with a manual scan",
            root.display()
        )));
    }

    // Recheck missing paths after a short delay to avoid deleting notes during transient changes.
    source_loader::verify_inventory(root, &inventory)?;
    if has_missing_notes {
        confirm_absence(root, missing())?;
        thread::sleep(SETTLE);
        confirm_absence(root, missing())?;
        source_loader::verify_inventory(root, &inventory)?;
    }
    for previous in remaining.values() {
        note_repository::mark_deleted(db, previous).map_err(ScanError::Storage)?;
        counts.deleted += 1;
    }
    if root_identity(root)? != identity {
        return Err(ScanError::RootChanged(format!(
            "Vault directory changed during the scan: {}",
            root.display()
        )));
    }
    Ok((counts, identity))
}

/// Capture a path batch or request a full scan when its scope is uncertain.
pub(super) fn capture_paths(
    db: &mut Connection,
    vault: &Vault,
    identity: DirectoryIdentity,
    paths: impl IntoIterator<Item = impl AsRef<Path>>,
) -> Result<Option<ScanCounts>> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let is_same_root = || root_identity(&vault.root).is_ok_and(|current| current == identity);
    if !is_same_root() {
        return Ok(None);
    }
    let mut counts = ScanCounts::default();
    for relative in paths {
        let relative = relative.as_ref();
        let name = source_loader::validate_relative(relative)?;
        let path = vault.root.join(relative);
        let previous = note_repository::capture_at(&tx, vault.id, name)?;
        match capture(&tx, vault, &path, name, previous.as_ref(), &mut counts) {
            Ok(()) => {}
            Err(ScanError::Storage(error)) => return Err(error),
            // A missing or unstable path needs the full scanner's absence checks and status.
            Err(_) => return Ok(None),
        }
    }
    if !is_same_root() {
        return Ok(None);
    }
    tx.commit()?;
    Ok(Some(counts))
}

/// Read and hash one note, then write it only if its content changed.
fn capture(
    db: &Connection,
    vault: &Vault,
    path: &Path,
    relative: &str,
    previous: Option<&note_repository::CatalogEntry>,
    counts: &mut ScanCounts,
) -> Result<(), ScanError> {
    let content = read_with_retry(&vault.root, path)
        .with_context(|| format!("Read {}", path.display()))
        .map_err(ScanError::Filesystem)?;
    let hash = note_repository::hash(&content);
    match previous {
        None => {
            note_repository::insert_note(db, vault.id, relative, &content, &hash)
                .map_err(|error| ScanError::Storage(error.into()))?;
            counts.created += 1;
        }
        Some(previous) if previous.hash == hash => counts.unchanged += 1,
        Some(previous) => {
            note_repository::update_capture(db, previous, &content, &hash)
                .map_err(ScanError::Storage)?;
            counts.updated += 1;
        }
    }
    Ok(())
}

/// Recheck missing paths before marking their notes deleted.
fn confirm_absence<'a>(root: &Path, paths: impl Iterator<Item = &'a String>) -> io::Result<()> {
    for path in paths.map(Path::new) {
        if !source_loader::is_absent(root, path)? {
            return Err(invalid(path, "Note exists outside scanned inventory"));
        }
    }
    Ok(())
}

/// Retry briefly when an editor leaves a file temporarily unreadable.
fn read_with_retry(root: &Path, path: &Path) -> io::Result<String> {
    for _ in 1..READ_ATTEMPTS {
        match source_loader::read_source(root, path) {
            Err(error) if error.kind() != io::ErrorKind::InvalidData => thread::sleep(SETTLE),
            result => return result,
        }
    }
    source_loader::read_source(root, path)
}
