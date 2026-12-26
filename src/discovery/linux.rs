use super::base::{StataDiscovery, StataEdition, StataInstallation};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const STATA_EDITIONS: &[(&str, &str, StataEdition)] = &[
    ("stata-mp", "libstata-mp.so", StataEdition::MP),
    ("stata-se", "libstata-se.so", StataEdition::SE),
    ("stata", "libstata.so", StataEdition::BE),
];

const SEARCH_ROOTS: &[&str] = &[
    "/usr/local",
    "/opt",
    "/usr/lib",
    // std::env::home_dir()
];

const STATA_EXECUTABLES: &[&str] = &["stata-mp", "stata-se", "stata", "stata-be"];

pub struct LinuxDiscovery;

impl LinuxDiscovery {
    /// Search for Stata installations using the system PATH.
    fn discover_via_system_path(&self) -> Vec<PathBuf> {
        let Some(path) = env::var_os("PATH") else {
            return Vec::new();
        };

        let mut candidates = Vec::new();

        for directory in env::split_paths(&path) {
            for name in ["stata-mp", "stata-se", "stata", "stata-be"] {
                let executable = directory.join(name);

                if !executable.is_file() {
                    continue;
                }

                // Resolve symbolic links to the actual executable.
                if let Ok(resolved) = fs::canonicalize(&executable) {
                    if let Some(parent) = resolved.parent() {
                        candidates.push(parent.to_path_buf());
                    }
                }
            }
        }

        candidates
    }

    /// Search for Stata installations in common directories.
    fn discover_via_filesystem(&self) -> Vec<PathBuf> {
        let mut candidates = Vec::new();

        for root in SEARCH_ROOTS {
            Self::scan_directory(Path::new(root), 2, &mut candidates);
        }

        candidates
    }

    /// Scan directories for Stata executables.
    fn scan_directory(directory: &Path, depth: usize, candidates: &mut Vec<PathBuf>) {
        if STATA_EXECUTABLES
            .iter()
            .any(|name| directory.join(name).is_file())
        {
            candidates.push(directory.to_path_buf());
        }

        if depth == 0 {
            return;
        }

        let Ok(entries) = fs::read_dir(directory) else {
            return;
        };

        for entry in entries.flatten() {
            let path = entry.path();

            if path.is_dir() && !path.is_symlink() {
                Self::scan_directory(&path, depth - 1, candidates);
            }
        }
    }

    /// Detect the Stata version from installation marker files.
    fn detect_version(directory: &Path) -> Option<String> {
        fs::read_dir(directory)
            .ok()?
            .flatten()
            .filter(|entry| entry.path().is_file())
            .filter_map(|entry| {
                let name = entry.file_name();
                let name = name.to_str()?;
                let suffix = name.strip_prefix("isstata.")?;
                suffix.parse::<u32>().ok()
            })
            .max()
            .map(|version| format!("{}.{}", version / 10, version % 10))
    }
}

impl StataDiscovery for LinuxDiscovery {
    /// Discover all Stata installations on Linux.
    fn discover(&self) -> Vec<StataInstallation> {
        let mut candidates = self.discover_via_system_path();
        candidates.extend(self.discover_via_filesystem());

        let mut seen = HashSet::new();
        let mut installations = Vec::new();

        for candidate in candidates {
            let Ok(path) = fs::canonicalize(&candidate) else {
                continue;
            };

            if !seen.insert(path.clone()) {
                continue;
            }

            if let Some(installation) = self.discover_from_path(&path) {
                installations.push(installation);
            }
        }

        installations
    }

    /// Validate and parse a Stata installation directory or executable.
    fn discover_from_path(&self, path: &Path) -> Option<StataInstallation> {
        let path = fs::canonicalize(path).ok()?;

        let (install_dir, specified_executable) = if path.is_dir() {
            (path.clone(), None)
        } else if path.is_file() {
            (path.parent()?.to_path_buf(), Some(path.as_path()))
        } else {
            return None;
        };

        let version = Self::detect_version(&install_dir)?;

        for &(exe_name, lib_name, edition) in STATA_EDITIONS {
            let executable = install_dir.join(exe_name);

            if !executable.is_file() {
                continue;
            }

            // Preserve the explicitly selected edition.
            if let Some(specified) = specified_executable {
                if executable != specified {
                    continue;
                }
            }

            let library = install_dir.join(lib_name);
            let license = install_dir.join("stata.lic");

            return Some(StataInstallation {
                version,
                edition,
                entry_path: executable.clone(),
                install_dir,
                executable,
                library: library.is_file().then_some(library),
                license: license.is_file().then_some(license),
            });
        }

        None
    }
}
