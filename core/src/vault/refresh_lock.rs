use std::{
    fs::{File, OpenOptions},
    path::Path,
};

use anyhow::{Context, Result};

use super::note_repository;

/// Manual commands share the lock. The watcher takes exclusive ownership.
pub enum RefreshLockMode {
    Manual,
    Watch,
}

/// Acquire the database's refresh lock and hold it until the file is dropped.
pub fn lock_refresh(database: &Path, mode: RefreshLockMode) -> Result<File> {
    let mut path = note_repository::canonical_database_path(database)?.into_os_string();
    path.push(".watch.lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("Open refresh lock {}", Path::new(&path).display()))?;

    match mode {
        RefreshLockMode::Manual => file.try_lock_shared().context(
            "Automatic refresh is active for this database; stop the watcher to run this command",
        )?,
        RefreshLockMode::Watch => file
            .try_lock()
            .context("Another watcher, scan, index, or refresh is active for this database")?,
    }
    Ok(file)
}
