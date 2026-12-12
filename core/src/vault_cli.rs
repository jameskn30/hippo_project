use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, ensure};
use clap::{Subcommand, value_parser};
use rustix::fs::{Access, access};

use hippo_core::{config, vault};

#[derive(Subcommand)]
pub(crate) enum VaultCommand {
    /// Register a directory, or return its existing registration.
    Add {
        /// Path to an existing, readable vault directory.
        #[arg(value_parser = root_argument)]
        path: PathBuf,
    },
    /// List registered vaults in ID order, including unavailable roots.
    List,
    /// Print an active note's captured Markdown without additional text.
    Read {
        #[arg(value_parser = value_parser!(i64).range(1..))]
        note_id: i64,
    },
    /// List active notes by ID and show whether their indexes are current.
    Notes {
        #[arg(value_parser = value_parser!(i64).range(1..))]
        vault_id: i64,
        /// Maximum number of notes to return.
        #[arg(long, default_value_t = 20, value_parser = value_parser!(i64).range(1..=100))]
        limit: i64,
        /// Continue after this note ID.
        #[arg(long, default_value_t = 0, value_parser = value_parser!(i64).range(0..))]
        after: i64,
    },
    /// Show an active note's processing and index status.
    Status {
        #[arg(value_parser = value_parser!(i64).range(1..))]
        note_id: i64,
    },
    /// Scan a registered vault and reconcile its Markdown notes.
    Scan {
        #[arg(value_parser = value_parser!(i64).range(1..))]
        vault_id: i64,
    },
    /// Index captured notes without scanning or reading Markdown files.
    Index {
        #[arg(value_parser = value_parser!(i64).range(1..))]
        vault_id: i64,
    },
    /// Scan once, then index captured changes after a successful scan.
    Refresh {
        #[arg(value_parser = value_parser!(i64).range(1..))]
        vault_id: i64,
    },
    /// Keep explicitly selected vaults refreshed until stopped with Ctrl-C.
    Watch {
        #[arg(required = true, value_parser = value_parser!(i64).range(1..))]
        vault_ids: Vec<i64>,
        /// Seconds between full reconciliation scans.
        #[arg(long, default_value_t = 300, value_parser = value_parser!(u64).range(1..=86_400))]
        rescan_seconds: u64,
        /// Use only scheduled scans for mounts with unreliable filesystem events.
        #[arg(long)]
        poll: bool,
    },
    /// Search current indexed notes in one vault, best matches first.
    Search {
        #[arg(value_parser = value_parser!(i64).range(1..))]
        vault_id: i64,
        /// Words to match in the title or body. Quote multiword queries.
        query: String,
        /// Maximum number of matches to return.
        #[arg(long, default_value_t = 20, value_parser = value_parser!(i64).range(1..=100))]
        limit: i64,
        /// Number of matches to skip.
        #[arg(long, default_value_t = 0, value_parser = value_parser!(i64).range(0..))]
        offset: i64,
    },
}

pub(crate) fn database_argument(value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    ensure!(path.is_file(), "Expected an existing database file");
    access(path, Access::READ_OK | Access::WRITE_OK)?;
    Ok(path.canonicalize()?)
}

fn root_argument(value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    ensure!(path.is_dir(), "Expected an existing vault directory");
    access(path, Access::READ_OK)?;
    Ok(path.canonicalize()?)
}

/// Open the selected database and dispatch the vault command.
pub(crate) fn run(database: Option<PathBuf>, command: VaultCommand) -> Result<ExitCode> {
    let database = match database {
        Some(path) => path,
        None => config::database_path()?,
    };
    let mut db = vault::open_database(&database)?;
    let _manual_refresh = matches!(
        command,
        VaultCommand::Scan { .. } | VaultCommand::Index { .. } | VaultCommand::Refresh { .. }
    )
    .then(|| vault::lock_refresh(&database, vault::RefreshLockMode::Manual))
    .transpose()?;
    match command {
        VaultCommand::Add { path } => print_vault(&vault::register(&mut db, &path)?),
        VaultCommand::List => {
            let vaults = vault::list(&db)?;
            if vaults.is_empty() {
                println!("No vaults registered.");
            }
            for vault in &vaults {
                print_vault(vault);
            }
        }
        VaultCommand::Read { note_id } => {
            // Emit the exact captured bytes so callers can pipe them to a file.
            io::stdout().write_all(vault::read(&db, note_id)?.as_bytes())?;
        }
        VaultCommand::Notes {
            vault_id,
            after,
            limit,
        } => {
            let notes = vault::note_page(&db, vault_id, after, limit)?;
            if notes.is_empty() {
                println!("No active notes found.");
            } else {
                println!("Note ID\tPath\tRevision\tState\tIndex current");
                for note in notes {
                    println!(
                        "{}\t{}\t{}\t{}\t{}",
                        note.id,
                        note.path,
                        note.revision,
                        note.state,
                        yes_no(note.is_current())
                    );
                }
            }
        }
        VaultCommand::Status { note_id } => {
            let note = vault::note_status(&db, note_id)?;
            println!("Field\tValue");
            println!("Note ID\t{}", note.id);
            println!("Vault ID\t{}", note.vault_id);
            println!("Path\t{}", note.path);
            println!("Revision\t{}", note.revision);
            println!("State\t{}", note.state);
            println!("Required processor\t{}", note.required_processor);
            println!(
                "Indexed revision\t{}",
                note.indexed_revision
                    .map(|id| id.to_string())
                    .as_deref()
                    .unwrap_or("—")
            );
            println!(
                "Index processor\t{}",
                note.index_processor.as_deref().unwrap_or("—")
            );
            println!("Index current\t{}", yes_no(note.is_current()));
            println!("Last error\t{}", note.error.as_deref().unwrap_or("—"));
        }
        VaultCommand::Scan { vault_id } => {
            let scan = vault::scan(&mut db, vault_id)?;
            print_vault_name(&scan.vault);
            match scan.outcome {
                Ok(counts) => print_scan("", &counts, 0),
                Err(error) => {
                    print_scan("", &vault::ScanCounts::default(), 1);
                    eprintln!("Error: Scan incomplete: {error}");
                    return Ok(ExitCode::FAILURE);
                }
            }
        }
        VaultCommand::Index { vault_id } => {
            let (vault, counts) = vault::index(&mut db, vault_id)?;
            print_vault_name(&vault);
            print_index("", &counts);
            if counts.failed > 0 || counts.skipped > 0 {
                eprintln!(
                    "Error: Indexing incomplete. Inspect note.last_error for failures; skipped notes changed or require another processor version."
                );
                return Ok(ExitCode::FAILURE);
            }
        }
        VaultCommand::Refresh { vault_id } => {
            let result = vault::refresh(&mut db, vault_id)?;
            print_vault_name(&result.vault);
            let counts = match result.outcome {
                Ok((scanned, indexed)) => {
                    print_scan("Scan: ", &scanned, 0);
                    indexed
                }
                Err(error) => {
                    print_scan("Scan: ", &vault::ScanCounts::default(), 1);
                    eprintln!(
                        "Error: Refresh stopped; scan incomplete: {error}. Indexing was not run."
                    );
                    return Ok(ExitCode::FAILURE);
                }
            };
            print_index("Index: ", &counts);
            if counts.failed > 0 || counts.skipped > 0 {
                eprintln!(
                    "Error: Refresh incomplete; indexing had failed or skipped notes. Inspect note.last_error for failures; skipped notes changed or require another processor version."
                );
                return Ok(ExitCode::FAILURE);
            }
        }
        VaultCommand::Watch {
            vault_ids,
            rescan_seconds,
            poll,
        } => {
            let stop = Arc::new(AtomicBool::new(false));
            let stop_signal = Arc::clone(&stop);
            ctrlc::set_handler(move || stop_signal.store(true, Ordering::Relaxed))?;
            vault::watch(
                &mut db,
                &database,
                &vault_ids,
                Duration::from_secs(rescan_seconds),
                poll,
                &stop,
            )?;
        }
        VaultCommand::Search {
            vault_id,
            query,
            limit,
            offset,
        } => {
            let matches = vault::search(&db, vault_id, &query, limit, offset)?;
            if matches.is_empty() {
                println!("No matching notes.");
            } else {
                println!("Rank\tNote ID\tTitle\tPath");
                for (index, hit) in matches.iter().enumerate() {
                    println!(
                        "{}\t{}\t{}\t{}",
                        offset as u64 + index as u64 + 1,
                        hit.id,
                        hit.title,
                        hit.path
                    );
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn yes_no(answer: bool) -> &'static str {
    if answer { "yes" } else { "no" }
}

pub(crate) fn print_vault(vault: &vault::Vault) {
    print_vault_name(vault);
    println!("  {}", vault.root.display());
}

fn print_vault_name(vault: &vault::Vault) {
    println!("Vault {}: {}", vault.id, vault.name);
}

fn print_scan(prefix: &str, counts: &vault::ScanCounts, failed: usize) {
    println!(
        "{prefix}Created: {} | Updated: {} | Unchanged: {} | Deleted: {} | Failed: {failed}",
        counts.created, counts.updated, counts.unchanged, counts.deleted
    );
}

fn print_index(prefix: &str, counts: &vault::IndexCounts) {
    println!(
        "{prefix}Indexed: {} | Unchanged: {} | Skipped: {} | Failed: {}",
        counts.indexed, counts.unchanged, counts.skipped, counts.failed
    );
}
