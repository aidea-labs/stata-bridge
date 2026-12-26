use clap::{Args, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

use super::{EXIT_CONFIG_ERROR, EXIT_INVALID_PATH, EXIT_NOT_FOUND};
use stata_bridge::config::StataBridgeConfig;
use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery, StataInstallation};

#[derive(Args)]
pub struct DiscoveryArgs {
    #[command(subcommand)]
    command: Option<DiscoveryCommand>,
}

#[derive(Subcommand)]
enum DiscoveryCommand {
    /// List all discovered Stata installations.
    All,

    /// Select and save a Stata installation.
    Use {
        /// Path to the Stata installation.
        path: Option<PathBuf>,
    },
}

/// Select the preferred installation, falling back to the environment.
fn select_installation() -> Option<StataInstallation> {
    let discovery = StataDiscovery;
    let installations = discovery.discover();

    discovery
        .auto_select_installation(&installations)
        .or_else(|| discovery.load_from_env())
}

/// List all discovered Stata installations.
fn discover_all() -> ExitCode {
    match StataBridgeConfig::get_stata_path() {
        Ok(Some(path)) => println!("Used: {}", path.display()),
        Ok(None) => {}
        Err(err) => {
            eprintln!("Failed to read configuration: {}", err);
            return EXIT_CONFIG_ERROR.into();
        }
    }

    let installations = StataDiscovery.discover();

    if installations.is_empty() {
        eprintln!("No Stata installations found.");
        return EXIT_NOT_FOUND.into();
    }

    for installation in &installations {
        println!("{}", installation.entry_path.display());
    }

    ExitCode::SUCCESS
}

/// Discover the preferred Stata installation.
fn discover_preferred() -> ExitCode {
    if let Some(installation) = select_installation() {
        println!("{}", installation.entry_path.display());
        return ExitCode::SUCCESS;
    }

    // Fall back to the saved configuration.
    match StataBridgeConfig::get_stata_path() {
        Ok(Some(path)) => match StataDiscovery.discover_from_path(&path) {
            Some(installation) => {
                println!("{}", installation.entry_path.display());
                ExitCode::SUCCESS
            }
            None => {
                eprintln!("Configured Stata installation is invalid.");
                EXIT_INVALID_PATH.into()
            }
        },
        Ok(None) => {
            eprintln!("No suitable Stata installation found.");
            EXIT_NOT_FOUND.into()
        }
        Err(err) => {
            eprintln!("Failed to read configuration: {}", err);
            EXIT_CONFIG_ERROR.into()
        }
    }
}

/// Select and persist a Stata installation.
fn use_installation(path: Option<PathBuf>) -> ExitCode {
    let installation = match path {
        Some(path) => match StataDiscovery.discover_from_path(&path) {
            Some(installation) => installation,
            None => {
                eprintln!("Invalid Stata installation: {}", path.display());
                return EXIT_INVALID_PATH.into();
            }
        },
        None => match select_installation() {
            Some(installation) => installation,
            None => {
                eprintln!("No suitable Stata installation found.");
                return EXIT_NOT_FOUND.into();
            }
        },
    };

    match StataBridgeConfig::set_stata_path(installation.entry_path.clone()) {
        Ok(()) => {
            println!("Used: {}", installation.entry_path.display());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("Failed to save configuration: {}", err);
            EXIT_CONFIG_ERROR.into()
        }
    }
}

/// Dispatch discovery subcommands.
pub fn run(args: DiscoveryArgs) -> ExitCode {
    match args.command {
        Some(DiscoveryCommand::All) => discover_all(),
        Some(DiscoveryCommand::Use { path }) => use_installation(path),
        None => discover_preferred(),
    }
}
