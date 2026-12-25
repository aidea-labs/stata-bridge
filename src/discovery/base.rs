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

    /// Root directory of the Stata installation.
    pub install_dir: PathBuf,

    /// Path to the Stata executable.
    pub executable: PathBuf,

    /// Path to the Stata dynamic library, if available.
    pub library: Option<PathBuf>,

    /// Path to the Stata license file, if available.
    pub license: Option<PathBuf>,
}

/// Common interface for platform-specific Stata discovery.
pub trait StataDiscovery {
    /// Discover all Stata installations on the current system.
    fn discover(&self) -> Vec<StataInstallation>;

    /// Discover a Stata installation from a specified path.
    fn discover_from_path(
        &self,
        path: &Path,
    ) -> Option<StataInstallation>;

    /// Automatically select the preferred Stata installation.
    fn auto_select_installation(
        &self,
        installations: &[StataInstallation],
    ) -> Option<StataInstallation> {
        todo!("Implement installation selection strategy")
    }

    /// Discover a Stata installation from the environment variable.
    fn load_from_env(&self) -> Option<StataInstallation> {
        // Read the Stata application path from the environment.
        let path = std::env::var_os("STATA_APP_PATH")?;

        // Discover the installation from the specified path.
        self.discover_from_path(Path::new(&path))
    }

}
