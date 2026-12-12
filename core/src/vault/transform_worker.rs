use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use rusqlite::Connection;

use super::{
    note_repository::{self, Vault},
    parser::{PROCESSOR_VERSION, markdown_parser, parse_note},
};

#[derive(Default)]
pub struct IndexCounts {
    pub indexed: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub failed: usize,
}

/// Index a vault's active captures on demand.
pub fn index(db: &mut Connection, id: i64) -> Result<(Vault, IndexCounts)> {
    let vault = note_repository::get_vault(db, id)?;
    let parser = markdown_parser();
    let mut counts = IndexCounts::default();
    for entry in note_repository::catalog(db, id)? {
        index_note(db, &parser, entry.id, &mut counts)?;
    }
    Ok((vault, counts))
}

/// Process a bounded set of pending notes and check for shutdown between notes.
pub(super) fn index_pending(
    db: &mut Connection,
    parser: &markdown_it::MarkdownIt,
    id: i64,
    limit: u16,
    stop: &AtomicBool,
) -> Result<(usize, IndexCounts)> {
    let notes = note_repository::pending_ids(db, id, PROCESSOR_VERSION, limit)?;
    let mut counts = IndexCounts::default();
    for note_id in &notes {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        index_note(db, parser, *note_id, &mut counts)?;
    }
    Ok((notes.len(), counts))
}

/// Parse one captured revision and publish it only if it is still current.
fn index_note(
    db: &mut Connection,
    parser: &markdown_it::MarkdownIt,
    note_id: i64,
    counts: &mut IndexCounts,
) -> Result<()> {
    let Some(input) = note_repository::index_input(db, note_id)?
        .filter(|input| input.processor == PROCESSOR_VERSION)
    else {
        counts.skipped += 1;
        return Ok(());
    };
    if input.current {
        counts.unchanged += 1;
        return Ok(());
    }
    match parse_note(parser, &input.content, &input.path) {
        Ok(parsed) => {
            if note_repository::publish_index(
                db,
                note_id,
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
            if note_repository::record_index_failure(
                db,
                note_id,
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
    Ok(())
}
