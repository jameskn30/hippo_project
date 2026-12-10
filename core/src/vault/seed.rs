use std::path::Path;

use anyhow::{Context, Result, ensure};
use rusqlite::TransactionBehavior;

use super::{registry, repository, source};

const MAX_TOTAL_BYTES: usize = 100 * 1024 * 1024;

pub fn seed(path: &Path) -> Result<(repository::Vault, usize, usize)> {
    let root = registry::canonical_root(&registry::expand_home(path)?)?;
    let mut captures = Vec::new();
    let mut total = 0;
    let inventory = source::walk_tree(&root, "Seed", |path, relative| -> Result<()> {
        let content =
            source::read_source(&root, path).with_context(|| format!("Read {}", path.display()))?;
        total += content.len();
        ensure!(
            total <= MAX_TOTAL_BYTES,
            "Seed Markdown exceeds 100 MiB in total"
        );
        captures.push((relative.to_owned(), content));
        Ok(())
    })?;
    source::verify_inventory(&root, &inventory)?;
    ensure!(
        !captures.is_empty(),
        "Seed tree must contain at least one .md file: {}",
        root.display()
    );
    captures.sort_unstable_by(|left, right| left.0.cmp(&right.0));

    let db_path = crate::config::database_path()?.canonicalize()?;
    ensure!(
        !db_path.starts_with(&root),
        "The database must be outside the seed vault"
    );
    let mut db = repository::open_database(&db_path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let vault = registry::register_root(&tx, &root)?;
    let mut inserted = 0;
    for (relative, content) in &captures {
        if repository::insert_missing_note(&tx, vault.id, relative, content)? {
            inserted += 1;
        }
    }
    tx.commit()?;
    Ok((vault, inserted, captures.len() - inserted))
}
