use std::path::Path;

use anyhow::{Context, Result, ensure};
use rusqlite::TransactionBehavior;

use crate::common::database::{RefreshLockMode, canonical_database_path, lock_refresh};

use super::{note_repository, source_loader, vault_registry};

const MAX_TOTAL_BYTES: usize = 100 * 1024 * 1024;

/// Validate the Markdown tree before inserting missing active captures.
pub fn seed(path: &Path) -> Result<(note_repository::Vault, usize, usize)> {
    let root = vault_registry::canonical_root(&vault_registry::expand_home(path)?)?;
    let mut captures = Vec::new();
    let mut total = 0;
    let inventory = source_loader::walk_tree(
        &root,
        source_loader::TreeMode::Seed,
        |path, relative| -> Result<()> {
            let content = source_loader::read_source(&root, path)
                .with_context(|| format!("Read {}", path.display()))?;
            total += content.len();
            ensure!(
                total <= MAX_TOTAL_BYTES,
                "Seed Markdown exceeds 100 MiB in total"
            );
            captures.push((relative.to_owned(), content));
            Ok(())
        },
    )?;
    ensure!(
        !captures.is_empty(),
        "Seed tree must contain at least one .md file: {}",
        root.display()
    );
    captures.sort_unstable_by(|left, right| left.0.cmp(&right.0));

    let db_path = canonical_database_path(&crate::config::database_path()?)?;
    ensure!(
        !db_path.starts_with(&root),
        "The database must be outside the seed vault"
    );
    let _manual_refresh = lock_refresh(&db_path, RefreshLockMode::Manual)?;
    source_loader::verify_inventory(&root, &inventory)?;
    let mut db = note_repository::open_database(&db_path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let vault = vault_registry::register_root(&tx, &root)?;
    let mut inserted = 0;
    for (relative, content) in &captures {
        if note_repository::insert_missing_note(&tx, vault.id, relative, content)? {
            inserted += 1;
        }
    }
    tx.commit()?;
    Ok((vault, inserted, captures.len() - inserted))
}
