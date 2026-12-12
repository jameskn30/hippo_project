mod completion;
mod graph_cli;
mod vault_cli;

use std::{
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand, error::ErrorKind};
use hippo_core::vault;

#[derive(Parser)]
#[command(
    name = "hippo",
    about = "Hippo core command-line interface.",
    version,
    disable_help_subcommand = true,
    arg_required_else_help = true
)]
struct Cli {
    /// Print a completion script for the current shell.
    #[arg(long, conflicts_with = "install_completion")]
    show_completion: bool,

    /// Install completion for the current shell.
    #[arg(long)]
    install_completion: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Manage local Markdown vaults and read, list, or search captured notes.
    #[command(arg_required_else_help = true)]
    Vault {
        /// Override the database configured in .env.migrations or the environment.
        #[arg(long, value_name = "PATH", value_parser = vault_cli::database_argument)]
        database: Option<PathBuf>,
        #[command(subcommand)]
        command: vault_cli::VaultCommand,
    },
    /// Extract entities, import notes, and search the knowledge graph.
    #[command(arg_required_else_help = true)]
    Graph {
        /// Override the vault database used to read captured notes.
        #[arg(long, value_name = "PATH", value_parser = vault_cli::database_argument)]
        database: Option<PathBuf>,
        #[command(subcommand)]
        command: graph_cli::GraphCommand,
    },
    /// Validate one Markdown tree and seed its missing active notes.
    #[command(hide = true)]
    Seed {
        /// Directory to register as one vault.
        path: PathBuf,
    },
}

fn run(cli: Cli) -> Result<ExitCode> {
    if cli.show_completion || cli.install_completion {
        completion::run(&mut Cli::command(), cli.install_completion)?;
        return Ok(ExitCode::SUCCESS);
    }
    match cli.command {
        Some(Command::Vault { database, command }) => vault_cli::run(database, command),
        Some(Command::Graph { database, command }) => graph_cli::run(database, command),
        Some(Command::Seed { path }) => {
            let (vault, inserted, skipped) = vault::seed(&path)?;
            vault_cli::print_vault(&vault);
            println!("Notes inserted: {inserted}; existing active notes skipped: {skipped}");
            Ok(ExitCode::SUCCESS)
        }
        None => Ok(ExitCode::from(2)),
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) if error.kind() == ErrorKind::DisplayVersion => {
            println!("Hippo core {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(error) if error.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            let _ = write!(io::stdout(), "{error}");
            return ExitCode::from(2);
        }
        Err(error) => error.exit(),
    };

    match run(cli) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("Error: {error:#}");
            ExitCode::FAILURE
        }
    }
}
