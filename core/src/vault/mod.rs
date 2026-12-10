mod frontmatter;
mod indexer;
mod links;
mod parser;
mod registry;
mod repository;
mod scanner;
mod search;
mod seed;
mod source;

pub use indexer::{IndexCounts, index};
pub use registry::register;
pub use repository::{
    NoteStatus, SearchResult, Vault, list, note_page, note_status, open_database, read, search,
};
pub use scanner::{ScanCounts, ScanResult, scan};
pub use seed::seed;

pub struct RefreshResult {
    pub vault: Vault,
    pub outcome: Result<(ScanCounts, IndexCounts), String>,
}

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
