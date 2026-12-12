use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, TransactionBehavior};
use rustix::fs::{Access, access};

use crate::common::filesystem::DirectoryIdentity;

use super::note_repository::{self, Vault};

pub fn register(db: &mut Connection, path: &Path) -> Result<Vault> {
    let root = canonical_root(path)?;
    // Serialize the overlap check and insert so two registrations cannot race.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let vault = register_root(&tx, &root)?;
    tx.commit()?;
    Ok(vault)
}

pub(super) fn canonical_root(path: &Path) -> Result<PathBuf> {
    let root = path
        .canonicalize()
        .with_context(|| format!("Resolve vault root {}", path.display()))?;
    ensure!(
        root.is_dir(),
        "Vault root is not a directory: {}",
        root.display()
    );
    access(&root, Access::READ_OK | Access::EXEC_OK)
        .with_context(|| format!("Vault root is not readable/searchable: {}", root.display()))?;
    Ok(root)
}

pub(super) fn expand_home(path: &Path) -> Result<PathBuf> {
    if let Ok(relative) = path.strip_prefix("~") {
        return Ok(PathBuf::from(env::var_os("HOME").context("HOME is not set")?).join(relative));
    }
    Ok(path.to_owned())
}

pub(super) fn register_root(db: &Connection, root: &Path) -> Result<Vault> {
    let stored_path = root
        .to_str()
        .context("Vault root must contain valid UTF-8")?;
    let name = root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(stored_path);
    ensure!(!name.is_empty(), "Vault display name must not be blank");
    for vault in note_repository::list(db)? {
        let existing = &vault.root;
        if same_directory(root, existing)? {
            return Ok(vault);
        }
        if root.starts_with(existing)
            || existing.starts_with(root)
            || ancestor_alias(root, existing)?
            || ancestor_alias(existing, root)?
        {
            bail!(
                "Vault root overlaps registered vault: {}",
                existing.display()
            );
        }
    }
    Ok(note_repository::create_vault(db, stored_path, name)?)
}

fn ancestor_alias(path: &Path, other: &Path) -> io::Result<bool> {
    for ancestor in path.ancestors().skip(1) {
        if same_directory(ancestor, other)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn same_directory(first: &Path, second: &Path) -> io::Result<bool> {
    if first == second {
        return Ok(true);
    }
    let metadata = || -> io::Result<_> { Ok((fs::metadata(first)?, fs::metadata(second)?)) };
    match metadata() {
        Ok((a, b)) => Ok(DirectoryIdentity::from(&a) == DirectoryIdentity::from(&b)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}
