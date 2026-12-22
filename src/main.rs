#![deny(clippy::unwrap_used)]

pub mod backend;
pub mod cli;
pub mod config;
pub mod daemon;
pub mod tui;

use anyhow::Result;
use clap::Parser;

fn main() -> Result<()> {
    let _cli = cli::Cli::parse();
    Ok(())
}
