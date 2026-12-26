use clap::{Args, Subcommand};
use std::fs;
use std::io;
use std::process::ExitCode;

use super::EXIT_CONFIG_ERROR;
use stata_bridge::config::StataBridgeConfig;

#[derive(Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    command: Option<ConfigCommand>,
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Print the configuration file path.
    Path,

    /// Reset the configuration to defaults.
    Reset,
}

/// Print the raw configuration file content.
fn show_config() -> ExitCode {
    let path = match StataBridgeConfig::config_path() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("Failed to determine configuration path: {}", err);
            return EXIT_CONFIG_ERROR.into();
        }
    };

    match fs::read_to_string(path) {
        Ok(content) => {
            print!("{}", content);
            ExitCode::SUCCESS
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Failed to read configuration: {}", err);
            EXIT_CONFIG_ERROR.into()
        }
    }
}

/// Print the configuration file path.
fn show_path() -> ExitCode {
    match StataBridgeConfig::config_path() {
        Ok(path) => {
            println!("{}", path.display());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("Failed to determine configuration path: {}", err);
            EXIT_CONFIG_ERROR.into()
        }
    }
}

/// Reset the persisted configuration.
fn reset_config() -> ExitCode {
    match StataBridgeConfig::reset() {
        Ok(()) => {
            println!("Configuration reset.");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("Failed to reset configuration: {}", err);
            EXIT_CONFIG_ERROR.into()
        }
    }
}

/// Dispatch configuration subcommands.
pub fn run(args: ConfigArgs) -> ExitCode {
    match args.command {
        Some(ConfigCommand::Path) => show_path(),
        Some(ConfigCommand::Reset) => reset_config(),
        None => show_config(),
    }
}
