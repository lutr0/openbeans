#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use openbeans_cli::{LedgerArgs, ServeArgs, bench};

#[derive(Parser)]
#[command(
    name = "openbeans",
    about = "Serve or benchmark a Beancount ledger",
    version
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Open the ledger in your browser without a desktop session.
    Serve(ServeArgs),
    /// Benchmark the loaded books and exit.
    Bench(LedgerArgs),
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Serve(args) => args.run(),
        Command::Bench(args) => match args.path() {
            Some(path) => bench(path),
            None => bench(&openbeans_serve::demo_path()?),
        },
    }
}
