use std::{path::PathBuf, process::ExitCode};

use anyhow::{Context, Result};
use clap::{Args, Subcommand, value_parser};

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
    /// Send the current captured revision of a note to the graph service.
    Ingest {
        #[arg(value_parser = value_parser!(i64).range(1..))]
        note_id: i64,
    },
    /// Extract entity mentions from a captured note with GLiNER.
    Entities {
        #[arg(value_parser = value_parser!(i64).range(1..))]
        note_id: i64,
    },
    /// Search one vault's graph and print facts with source notes as JSON.
    Search {
        #[arg(value_parser = value_parser!(i64).range(1..))]
        vault_id: i64,
        query: String,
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
            GraphCommand::Ingest { note_id } => {
                let note = vault::read_capture(&db, note_id)?;
                let vault = vault::get_vault(&db, note.vault_id)?;
                let receipt = graph.ingest(catalog, &vault, &note)?;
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
            GraphCommand::Search {
                vault_id,
                query,
                limit,
            } => {
                let vault = vault::get_vault(&db, vault_id)?;
                let facts = graph.search(catalog, &vault, &query, limit)?;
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
