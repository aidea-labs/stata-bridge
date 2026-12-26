use clap::{Parser, Subcommand};
use std::process::ExitCode;

mod config;
mod discovery;

const EXIT_NOT_FOUND: u8 = 3;
const EXIT_INVALID_PATH: u8 = 4;
const EXIT_CONFIG_ERROR: u8 = 5;

#[derive(Parser)]
#[command(name = "stata-cli", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Discover and configure Stata installations.
    Discovery(discovery::DiscoveryArgs),

    /// Manage persistent configuration.
    Config(config::ConfigArgs),
}

pub fn run() -> ExitCode {
    let cli = Cli::parse();

    match cli.command {
        Commands::Discovery(args) => discovery::run(args),
        Commands::Config(args) => config::run(args),
    }
}
