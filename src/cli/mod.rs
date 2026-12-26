use clap::{Parser, Subcommand};

mod config;
mod discovery;

#[derive(Parser)]
#[command(name = "stata", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Discover and configure Stata installations.
    Discovery(discovery::DiscoveryArgs),
}

pub fn run() {
    let cli = Cli::parse();

    match cli.command {
        Commands::Discovery(args) => discovery::run(args),
    }
}
