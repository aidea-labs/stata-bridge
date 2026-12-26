use super::base::{StataDiscovery, StataEdition, StataInstallation};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Stata discovery implementation for macOS.
pub struct MacOSDiscovery;

impl MacOSDiscovery {
    /// Discover Stata application bundles using Spotlight.
    fn discover_via_spotlight(&self) -> Vec<PathBuf> {
        let output = match Command::new("/usr/bin/mdfind")
            .arg("-0")
            .arg(r#"kMDItemCFBundleIdentifier == "com.stata.*""#)
            .output()
        {
            Ok(output) if output.status.success() => output,
            _ => return Vec::new(),
        };

        String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .collect()
    }

    /// Discover Stata application bundles in standard application directories.
    fn discover_via_filesystem(&self) -> Vec<PathBuf> {
        let mut roots = vec![PathBuf::from("/Applications")];

        // Include the user's application directory.
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join("Applications"));
        }

        let mut candidates = Vec::new();

        for root in roots {
            Self::scan_directory(&root, 3, &mut candidates);
        }

        candidates
    }

    /// Recursively scan a directory for Stata application bundles.
    fn scan_directory(directory: &Path, depth: usize, candidates: &mut Vec<PathBuf>) {
        if depth == 0 {
            return;
        }

        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(_) => return,
        };

        for entry in entries.flatten() {
            let path = entry.path();

            if !path.is_dir() {
                continue;
            }

            // Do not descend into application bundles.
            if path.extension().is_some_and(|ext| ext == "app") {
                if let Some(name) = path.file_name() {
                    if name
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .starts_with("stata")
                    {
                        candidates.push(path);
                    }
                }

                continue;
            }

            // Avoid recursively following symbolic links.
            if path.is_symlink() {
                continue;
            }

            Self::scan_directory(&path, depth - 1, candidates);
        }
    }
}

impl StataDiscovery for MacOSDiscovery {
    /// Discover all available Stata installations on macOS.
    fn discover(&self) -> Vec<StataInstallation> {
        // Collect candidates from both discovery mechanisms.
        let mut candidates = self.discover_via_spotlight();
        candidates.extend(self.discover_via_filesystem());

        let mut seen = HashSet::new();
        let mut installations = Vec::new();

        for candidate in candidates {
            // Resolve symbolic links and normalize the path.
            let path = match fs::canonicalize(&candidate) {
                Ok(path) => path,
                Err(_) => continue,
            };

            // Skip duplicate installation paths.
            if !seen.insert(path.clone()) {
                continue;
            }

            // Validate and parse the installation.
            if let Some(installation) = self.discover_from_path(&path) {
                installations.push(installation);
            }
        }

        installations
    }

    /// Discover a Stata installation from a specified path.
    fn discover_from_path(&self, path: &Path) -> Option<StataInstallation> {
        // Check whether the specified path exists.
        if !path.exists() {
            return None;
        }

        // Resolve the path to its canonical absolute form.
        let path = path.canonicalize().ok()?;

        let app_name = path.file_name()?.to_str()?;

        let edition = match app_name {
            "StataMP.app" => StataEdition::MP,
            "StataSE.app" => StataEdition::SE,
            "StataBE.app" => StataEdition::BE,
            "StataIC.app" => StataEdition::IC,
            _ => return None,
        };

        // Locate the application's Info.plist file
        let plist_path = path.join("Contents/Info.plist");

        // Read and parse the property list.
        let info = plist::Value::from_file(&plist_path).ok()?;

        // Get the root dictionary.
        let info = info.as_dictionary()?;

        // Extract the Stata version.
        let version = info
            .get("CFBundleShortVersionString")?
            .as_string()?
            .to_string();

        // println!("Stata version: {}", version);
        // println!("Stata edition: {:?}", edition);

        // Get the root directory of the Stata installation.
        let install_dir = path.parent()?.to_path_buf();

        // Determine the filename suffix for the Stata edition.
        let suffix = match edition {
            StataEdition::MP => "mp",
            StataEdition::SE => "se",
            StataEdition::BE => "be",
            StataEdition::IC => "ic",
        };

        // Locate the cmd executable.
        let executable = path
            .join("Contents/MacOS")
            .join(format!("stata-{}", suffix));

        // Reject installations without an executable.
        if !executable.is_file() {
            return None;
        }

        // Locate the dynamic library.
        let library = path
            .join("Contents/MacOS")
            .join(format!("libstata-{}.dylib", suffix));

        // Locate the Stata license file.
        let license = install_dir.join("stata.lic");

        // Return the discovered Stata installation information.
        Some(StataInstallation {
            version,
            edition,
            entry_path: path,
            install_dir,
            executable,
            library: if library.is_file() {
                Some(library)
            } else {
                None
            },
            license: if license.is_file() {
                Some(license)
            } else {
                None
            },
        })
    }
}
