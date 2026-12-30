use clap::{Parser, Subcommand};
use stata_bridge::mcp::{self, Transport};
use std::process::ExitCode;

mod config;
mod discovery;
mod help;
mod run;

const EXIT_NOT_FOUND: u8 = 3;
const EXIT_INVALID_PATH: u8 = 4;
const EXIT_CONFIG_ERROR: u8 = 5;

#[derive(Parser)]
#[command(name = "stata-cli", version, about, disable_help_subcommand = true)]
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

    /// Read help from the local Stata installation.
    Help(help::HelpArgs),

    /// Start the Stata MCP server for an AI client.
    McpServer {
        /// Use standard streams or Streamable HTTP on http://127.0.0.1:8765/mcp.
        #[arg(short, long, value_enum, default_value_t = Transport::Stdio)]
        transport: Transport,
    },

    /// Start an interactive Stata session. Type exit to close it.
    #[command(
        after_help = "Use ↑ for command history, Ctrl+C to interrupt and Ctrl+D to exit.\nCommands and output are stored locally in SQLite. Use --db-path to locate the file."
    )]
    Run(run::RunArgs),
}

pub fn run() -> ExitCode {
    let cli = Cli::parse();

    let result = match cli.command {
        Commands::Discovery(args) => return discovery::run(args),
        Commands::Config(args) => return config::run(args),
        Commands::Help(args) => return help::run(args),
        Commands::McpServer { transport } => mcp::run(transport),
        Commands::Run(args) => run::run(args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
