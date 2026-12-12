use anyhow::Result;
use rusqlite::Connection;

use super::{
    parser::{PROCESSOR_VERSION, markdown_parser, parse_note},
    repository::{self, Vault},
};

#[derive(Default)]
pub struct IndexCounts {
    pub indexed: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub failed: usize,
}

pub fn index(db: &mut Connection, id: i64) -> Result<(Vault, IndexCounts)> {
    let vault = repository::get_vault(db, id)?;
    let parser = markdown_parser();
    let mut counts = IndexCounts::default();
    for entry in repository::catalog(db, id)? {
        let Some(input) = repository::index_input(db, entry.id)?
            .filter(|input| input.processor == PROCESSOR_VERSION)
        else {
            counts.skipped += 1;
            continue;
        };
        if input.current {
            counts.unchanged += 1;
            continue;
        }
        match parse_note(&parser, &input.content, &input.path) {
            Ok(parsed) => {
                if repository::publish_index(
                    db,
                    entry.id,
                    input.revision,
                    PROCESSOR_VERSION,
                    &parsed,
                )? {
                    counts.indexed += 1;
                } else {
                    counts.skipped += 1;
                }
            }
            Err(error) => {
                let message = format!("{error:#}");
                if repository::record_index_failure(
                    db,
                    entry.id,
                    input.revision,
                    PROCESSOR_VERSION,
                    &message,
                )? {
                    counts.failed += 1;
                } else {
                    counts.skipped += 1;
                }
            }
        }
    }
    Ok((vault, counts))
}
