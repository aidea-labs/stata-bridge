use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StataBridgeConfig {
    pub stata_path: Option<PathBuf>,
}

impl StataBridgeConfig {
    fn project_dirs() -> io::Result<ProjectDirs> {
        ProjectDirs::from("com", "aidea-labs", "stata-bridge").ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Unable to determine Stata Bridge directories",
            )
        })
    }

    /// Get the configuration file path, honoring STATA_BRIDGE_CONFIG_PATH.
    pub fn config_path() -> io::Result<PathBuf> {
        match path_override("STATA_BRIDGE_CONFIG_PATH")? {
            Some(path) => Ok(path),
            None => Ok(Self::project_dirs()?.config_dir().join("config.toml")),
        }
    }

    /// Get the application's default directory for persistent data.
    pub fn data_dir() -> io::Result<PathBuf> {
        Ok(Self::project_dirs()?.data_dir().to_owned())
    }

    #[doc(hidden)]
    pub fn history_path_override() -> io::Result<Option<PathBuf>> {
        Ok(path_override("STATA_BRIDGE_DATA_PATH")?
            .map(|path| path.join(".stata-bridge/worker.db")))
    }

    /// Load the configuration from disk.
    pub fn load() -> io::Result<Self> {
        let path = Self::config_path()?;

        match fs::read_to_string(path) {
            Ok(content) => toml::from_str(&content)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err),
        }
    }

    /// Save the configuration to disk.
    pub fn save(&self) -> io::Result<()> {
        let path = Self::config_path()?;

        // Create the configuration directory if necessary.
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        // Serialize the configuration to TOML.
        let content = toml::to_string_pretty(self)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;

        fs::write(path, content)
    }

    /// Reset the configuration to its default state.
    pub fn reset() -> io::Result<()> {
        let path = Self::config_path()?;

        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// Set and persist the Stata installation path.
    pub fn set_stata_path(path: PathBuf) -> io::Result<()> {
        let mut config = Self::load()?;
        config.stata_path = Some(path);
        config.save()
    }

    /// Get the configured Stata installation path.
    pub fn get_stata_path() -> io::Result<Option<PathBuf>> {
        let config = Self::load()?;
        Ok(config.stata_path)
    }
}

fn path_override(variable: &str) -> io::Result<Option<PathBuf>> {
    env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(std::path::absolute)
        .transpose()
}
