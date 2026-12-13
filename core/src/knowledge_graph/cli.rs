use std::{
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
    time::Duration,
};

use anyhow::{Context, Result};
use clap::{Args, Subcommand, value_parser};
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use rusqlite::Connection;

use crate::{config, vault};

use super::Client;

#[derive(Args)]
pub struct GraphArgs {
    /// Override the vault database used to read captured notes.
    #[arg(long, value_name = "PATH", value_parser = config::database_argument)]
    database: Option<PathBuf>,
    #[command(subcommand)]
    command: GraphCommand,
}

#[derive(Subcommand)]
enum GraphCommand {
    /// Check whether the graph service is ready.
    Status,
    /// Ingest one captured note, a vault, or all registered vaults by default.
    Ingest {
        /// Ingest the current capture for this note ID.
        #[arg(long = "note", value_name = "NOTE_ID", value_parser = value_parser!(i64).range(1..), conflicts_with = "vault_id")]
        note_id: Option<i64>,
        /// Ingest the current captures for this vault ID.
        #[arg(long = "vault", value_name = "VAULT_ID", value_parser = value_parser!(i64).range(1..))]
        vault_id: Option<i64>,
        #[arg(hide = true, value_name = "NOTE_ID", value_parser = value_parser!(i64).range(1..), conflicts_with_all = ["note_id", "vault_id"])]
        legacy_note_id: Option<i64>,
    },
    /// Extract entity mentions from a captured note with GLiNER.
    Entities {
        #[arg(value_parser = value_parser!(i64).range(1..))]
        note_id: i64,
    },
    /// Search graph facts for a note, a vault, or all registered vaults by default.
    Search {
        /// Search facts sourced from this note ID.
        #[arg(long = "note", value_name = "NOTE_ID", value_parser = value_parser!(i64).range(1..), conflicts_with = "vault_id")]
        note_id: Option<i64>,
        /// Search facts from this vault ID.
        #[arg(long = "vault", value_name = "VAULT_ID", value_parser = value_parser!(i64).range(1..))]
        vault_id: Option<i64>,
        /// Quote queries that contain spaces.
        query: String,
        #[arg(hide = true, conflicts_with_all = ["note_id", "vault_id"])]
        legacy_query: Option<String>,
        /// Maximum number of facts across the selected scope.
        #[arg(long, default_value_t = 10, value_parser = value_parser!(i64).range(1..=100))]
        limit: i64,
    },
}

impl GraphArgs {
    pub fn run(self) -> Result<ExitCode> {
        let graph = Client::from_env()?;
        if matches!(self.command, GraphCommand::Status) {
            graph.check()?;
            println!("Knowledge graph is ready.");
            return Ok(ExitCode::SUCCESS);
        }

        let path = match self.database {
            Some(path) => path,
            None => config::database_path()?,
        };
        let db = vault::open_database(&path)?;
        let catalog = db.path().context("Resolve vault catalog path")?;
        match self.command {
            GraphCommand::Ingest {
                vault_id: Some(vault_id),
                ..
            } => {
                let vault = vault::get_vault(&db, vault_id)?;
                ingest_vault(&graph, &db, catalog, &vault)?;
            }
            GraphCommand::Ingest {
                note_id: Some(note_id),
                ..
            }
            | GraphCommand::Ingest {
                legacy_note_id: Some(note_id),
                ..
            } => {
                let note = vault::read_capture(&db, note_id)?;
                let vault = vault::get_vault(&db, note.vault_id)?;
                let progress = graph_progress(None)?;
                show_progress(
                    &progress,
                    format!("Ingesting note {} revision {}", note.id, note.revision),
                );
                let receipt = graph.ingest(catalog, &vault, &note)?;
                progress.finish_and_clear();
                let action = if receipt.already_ingested {
                    "Already ingested"
                } else {
                    "Ingested"
                };
                println!(
                    "{action} note {} revision {} as episode {}.",
                    note.id, note.revision, receipt.episode_id
                );
            }
            GraphCommand::Ingest { .. } => {
                let vaults = vault::list(&db)?;
                if vaults.is_empty() {
                    println!("No vaults registered.");
                }
                for vault in &vaults {
                    ingest_vault(&graph, &db, catalog, vault)?;
                }
            }
            GraphCommand::Search {
                note_id,
                mut vault_id,
                query,
                legacy_query,
                limit,
            } => {
                let query = if let Some(legacy_query) = legacy_query {
                    vault_id = Some(query.parse::<i64>().ok().filter(|id| *id > 0).context(
                        "Expected a positive vault ID before the query or a single quoted query",
                    )?);
                    legacy_query
                } else {
                    query
                };
                let (vaults, message) = match (note_id, vault_id) {
                    (Some(note_id), _) => {
                        let note = vault::note_status(&db, note_id)?;
                        let vault = vault::get_vault(&db, note.vault_id)?;
                        (vec![vault], format!("Searching graph for note {note_id}"))
                    }
                    (None, Some(vault_id)) => {
                        let vault = vault::get_vault(&db, vault_id)?;
                        (vec![vault], format!("Searching graph in vault {vault_id}"))
                    }
                    (None, None) => {
                        let vaults = vault::list(&db)?;
                        let message =
                            format!("Searching graph across {} registered vaults", vaults.len());
                        (vaults, message)
                    }
                };
                let progress = graph_progress(None)?;
                show_progress(&progress, message);
                let facts = graph.search_scope(catalog, &vaults, note_id, &query, limit)?;
                progress.finish_and_clear();
                println!("{}", serde_json::to_string_pretty(&facts)?);
            }
            GraphCommand::Entities { note_id } => {
                let note = vault::read_capture(&db, note_id)?;
                let output = serde_json::json!({
                    "source": {"note_id": note.id, "revision": note.revision, "path": note.path},
                    "entities": graph.entities(&note.content)?,
                });
                println!("{}", serde_json::to_string_pretty(&output)?);
            }
            GraphCommand::Status => unreachable!(),
        }
        Ok(ExitCode::SUCCESS)
    }
}

fn ingest_vault(
    graph: &Client,
    db: &Connection,
    catalog: &str,
    vault: &vault::Vault,
) -> Result<()> {
    let vault_id = vault.id;
    let mut total = vault::active_note_count(db, vault_id)?;
    let progress = graph_progress(Some(total))?;
    let mut cursor = 0;
    let mut ingested = 0;
    let mut reused = 0;

    loop {
        let notes = vault::note_page(db, vault_id, cursor, 100)?;
        if notes.is_empty() {
            break;
        }
        for status in notes {
            let note = vault::read_capture(db, status.id)?;
            let current = ingested + reused + 1;
            if current > total {
                total = current;
                progress.set_length(total);
            }
            show_progress(
                &progress,
                format!(
                    "Vault {vault_id} · {current}/{total} · ingesting note {} revision {}",
                    note.id, note.revision
                ),
            );
            let receipt = graph.ingest(catalog, vault, &note).with_context(|| {
                format!(
                    "Ingest note {} revision {} from vault {vault_id}",
                    note.id, note.revision
                )
            })?;
            if receipt.already_ingested {
                reused += 1;
            } else {
                ingested += 1;
            }
            progress.inc(1);
            cursor = status.id;
        }
    }

    progress.finish_and_clear();
    println!("Vault {vault_id}: {ingested} ingested, {reused} already ingested.");
    Ok(())
}

fn graph_progress(total: Option<u64>) -> Result<ProgressBar> {
    let template = if total.is_some() {
        "{spinner} [{elapsed_precise}] [{bar:16}] {msg}"
    } else {
        "{spinner} [{elapsed_precise}] {msg}"
    };
    let progress = ProgressBar::with_draw_target(total, ProgressDrawTarget::stderr())
        .with_style(ProgressStyle::with_template(template)?);
    if !progress.is_hidden() {
        progress.enable_steady_tick(Duration::from_millis(100));
    }
    Ok(progress)
}

fn show_progress(progress: &ProgressBar, message: String) {
    if progress.is_hidden() {
        let _ = writeln!(io::stderr(), "{message}");
    } else {
        progress.set_message(message);
    }
}
