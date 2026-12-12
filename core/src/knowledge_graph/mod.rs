//! Rust client and command group for the local knowledge graph.

mod cli;
mod client;

pub use cli::GraphArgs;
pub use client::{Client, EntityMention, EpisodeReceipt, Fact, Source};
