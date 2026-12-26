use clap::{Args, Subcommand};
use std::path::PathBuf;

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
fn discover_all() {
    match StataBridgeConfig::get_stata_path() {
        Ok(Some(path)) => println!("Used: {}", path.display()),
        Ok(None) => {}
        Err(err) => {
            eprintln!("Failed to read configuration: {}", err);
        }
    }

    let installations = StataDiscovery.discover();

    if installations.is_empty() {
        eprintln!("No Stata installations found.");
        return;
    }

    for installation in &installations {
        println!("{}", installation.entry_path.display());
    }
}

/// Discover the preferred Stata installation.
fn discover_preferred() {
    if let Some(installation) = select_installation() {
        println!("{}", installation.entry_path.display());
        return;
    }

    // Fall back to the saved configuration.
    match StataBridgeConfig::get_stata_path() {
        Ok(Some(path)) => match StataDiscovery.discover_from_path(&path) {
            Some(installation) => {
                println!("{}", installation.entry_path.display());
            }
            None => {
                eprintln!("Configured Stata installation is invalid.");
            }
        },
        Ok(None) => {
            eprintln!("No suitable Stata installation found.");
        }
        Err(err) => {
            eprintln!("Failed to read configuration: {}", err);
        }
    }
}

/// Select and persist a Stata installation.
fn use_installation(path: Option<PathBuf>) {
    let installation = match path {
        Some(path) => StataDiscovery.discover_from_path(&path),
        None => select_installation(),
    };

    let Some(installation) = installation else {
        eprintln!("No valid Stata installation found.");
        return;
    };

    match StataBridgeConfig::set_stata_path(installation.entry_path.clone()) {
        Ok(()) => {
            println!("Used: {}", installation.entry_path.display());
        }
        Err(err) => {
            eprintln!("Failed to save configuration: {}", err);
        }
    }
}

/// Dispatch discovery subcommands.
pub fn run(args: DiscoveryArgs) {
    match args.command {
        Some(DiscoveryCommand::All) => discover_all(),
        Some(DiscoveryCommand::Use { path }) => use_installation(path),
        None => discover_preferred(),
    }
}
