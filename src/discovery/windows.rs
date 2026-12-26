use super::base::{StataDiscovery, StataEdition, StataInstallation};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const STATA_EDITIONS: &[(&str, &str, StataEdition)] = &[
    ("StataMP-64.exe", "mp-64.dll", StataEdition::MP),
    ("StataSE-64.exe", "se-64.dll", StataEdition::SE),
    ("StataBE-64.exe", "be-64.dll", StataEdition::BE),
];

const SEARCH_ROOTS: &[&str] = &["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"];

const REGISTRY_ROOTS: &[&str] = &[
    r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
    r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
];

pub struct WindowsDiscovery;

/// TODO: 当前的实现是基于理论的推演实现的，具体真机测试还没跑，等我买得起 windows 的设备再来测。
impl WindowsDiscovery {
    /// Search for Stata installations using the Windows Registry.
    fn discover_via_registry(&self) -> Vec<PathBuf> {
        let mut candidates = Vec::new();

        for root in REGISTRY_ROOTS {
            for view in ["/reg:64", "/reg:32"] {
                let Ok(output) = Command::new("reg.exe")
                    .args(["query", root, "/s", "/v", "InstallLocation", view])
                    .output()
                else {
                    continue;
                };

                if !output.status.success() {
                    continue;
                }

                let stdout = String::from_utf8_lossy(&output.stdout);

                for line in stdout.lines() {
                    let line = line.trim();

                    if !line.starts_with("InstallLocation") {
                        continue;
                    }

                    if let Some((_, value)) = line.split_once("REG_SZ") {
                        let path = PathBuf::from(value.trim());

                        if STATA_EDITIONS
                            .iter()
                            .any(|(name, _, _)| path.join(name).is_file())
                        {
                            candidates.push(path);
                        }
                    }
                }
            }
        }

        candidates
    }

    /// Search for Stata installations using the system PATH.
    fn discover_via_system_path(&self) -> Vec<PathBuf> {
        let Some(path) = env::var_os("PATH") else {
            return Vec::new();
        };

        let mut candidates = Vec::new();

        for directory in env::split_paths(&path) {
            for &(exe_name, _, _) in STATA_EDITIONS {
                let executable = directory.join(exe_name);

                if !executable.is_file() {
                    continue;
                }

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
            if let Some(path) = env::var_os(root) {
                Self::scan_directory(Path::new(&path), 2, &mut candidates);
            }
        }

        candidates
    }

    /// Recursively scan directories for Stata executables.
    fn scan_directory(directory: &Path, depth: usize, candidates: &mut Vec<PathBuf>) {
        if STATA_EDITIONS
            .iter()
            .any(|(name, _, _)| directory.join(name).is_file())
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
}

impl StataDiscovery for WindowsDiscovery {
    fn discover(&self) -> Vec<StataInstallation> {
        let mut candidates = self.discover_via_registry();
        candidates.extend(self.discover_via_system_path());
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

    fn discover_from_path(&self, path: &Path) -> Option<StataInstallation> {
        todo!("Implement Windows executable after validation on a real Windows installation")
    }
}
