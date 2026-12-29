use std::path::{Path, PathBuf};

/// Available Stata editions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StataEdition {
    MP,
    SE,
    BE,
    IC,
}

/// Information about a discovered Stata installation.
#[derive(Debug, Clone)]
pub struct StataInstallation {
    /// Stata version, e.g. "19".
    pub version: String,

    /// Stata edition, e.g. MP or SE.
    pub edition: StataEdition,

    /// Platform-specific entry path of the Stata installation.
    pub entry_path: PathBuf,

    /// Root directory of the Stata installation.
    pub install_dir: PathBuf,

    /// Path to the Stata executable.
    pub executable: PathBuf,

    /// Path to the Stata dynamic library, if available.
    pub library: Option<PathBuf>,

    /// Path to the Stata license file, if available.
    pub license: Option<PathBuf>,
}

impl StataInstallation {
    fn selection_key(&self) -> (Vec<u32>, u8) {
        let version = self
            .version
            .split('.')
            .map(|part| part.parse::<u32>().unwrap_or(0))
            .collect();

        let edition = match self.edition {
            StataEdition::MP => 3,
            StataEdition::SE => 2,
            StataEdition::BE | StataEdition::IC => 1,
        };

        (version, edition)
    }
}

/// Common interface for platform-specific Stata discovery.
pub trait StataDiscovery {
    /// Discover all Stata installations on the current system.
    fn discover(&self) -> Vec<StataInstallation>;

    /// Discover a Stata installation from a specified path.
    fn discover_from_path(&self, path: &Path) -> Option<StataInstallation>;

    /// Automatically select the preferred Stata installation.
    fn auto_select_installation(
        &self,
        installations: &[StataInstallation],
    ) -> Option<StataInstallation> {
        self.select_matching_installation(installations, &|installation| {
            installation
                .library
                .as_ref()
                .is_some_and(|path| path.is_file())
        })
    }

    /// Prefer the newest installation with the resources needed by a caller.
    fn select_matching_installation(
        &self,
        installations: &[StataInstallation],
        matches: &dyn Fn(&StataInstallation) -> bool,
    ) -> Option<StataInstallation> {
        installations
            .iter()
            .filter(|installation| matches(installation))
            .max_by_key(|installation| installation.selection_key())
            .cloned()
    }

    /// Discover a Stata installation from the environment variable.
    fn load_from_env(&self) -> Option<StataInstallation> {
        // Read the Stata application path from the environment.
        let path = std::env::var_os("STATA_APP_PATH")?;

        // Discover the installation from the specified path.
        self.discover_from_path(Path::new(&path))
    }
}
