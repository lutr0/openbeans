#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use openbeans_cli::{LedgerArgs, ServeArgs, UpdateArgs, bench};
use openbeans_update::Binary;

#[derive(Parser)]
#[command(
    name = "openbeans",
    about = "Serve, benchmark, or update OpenBeans",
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
    /// Check for updates or install a verified OpenBeans release.
    Update(UpdateArgs),
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Serve(args) => args.run(Binary::Cli),
        Command::Bench(args) => match args.path() {
            Some(path) => bench(path),
            None => bench(&openbeans_serve::demo_path()?),
        },
        Command::Update(args) => args.run(Binary::Cli),
    }
}
