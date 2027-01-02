use super::base::{StataDiscovery, StataEdition, StataInstallation};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(windows)]
mod registry;

const STATA_EDITIONS: &[(&str, &str, StataEdition)] = &[
    ("StataMP-64.exe", "mp-64.dll", StataEdition::MP),
    ("StataSE-64.exe", "se-64.dll", StataEdition::SE),
    ("StataBE-64.exe", "be-64.dll", StataEdition::BE),
];

const SEARCH_ROOTS: &[&str] = &["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"];

pub struct WindowsDiscovery;

impl WindowsDiscovery {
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

    fn discover_candidates(
        candidates: impl IntoIterator<Item = PathBuf>,
    ) -> Vec<StataInstallation> {
        let mut seen = HashSet::new();
        let mut installations = Vec::new();
        for candidate in candidates {
            let Ok(directory) = fs::canonicalize(candidate) else {
                continue;
            };
            if seen.insert(directory.clone()) {
                installations.extend(Self::installations_at(&directory, None));
            }
        }
        installations
    }

    fn installations_at(
        directory: &Path,
        selected_executable: Option<&str>,
    ) -> Vec<StataInstallation> {
        let Ok(entries) = fs::read_dir(directory) else {
            return Vec::new();
        };
        let files: HashMap<_, _> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let name = entry.file_name();
                let name = name.to_str()?.to_ascii_lowercase();
                path.is_file().then_some((name, path))
            })
            .collect();
        // Stata ships an isstata.<version times ten> marker with the
        // installation, including StataNow in custom installation directories.
        let Some(version) = files
            .keys()
            .filter_map(|name| {
                let number = name.strip_prefix("isstata.")?;
                if !number.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                number.parse::<u32>().ok().filter(|version| *version >= 10)
            })
            .max()
        else {
            return Vec::new();
        };
        let version = format!("{}.{}", version / 10, version % 10);

        STATA_EDITIONS
            .iter()
            .filter_map(|&(exe_name, dll_name, edition)| {
                if selected_executable.is_some_and(|name| !name.eq_ignore_ascii_case(exe_name)) {
                    return None;
                }
                let executable = files.get(&exe_name.to_ascii_lowercase())?.clone();
                Some(StataInstallation {
                    version: version.clone(),
                    edition,
                    entry_path: executable.clone(),
                    install_dir: directory.to_path_buf(),
                    executable,
                    library: files.get(dll_name).cloned(),
                    license: files.get("stata.lic").cloned(),
                })
            })
            .collect()
    }
}

impl StataDiscovery for WindowsDiscovery {
    fn discover(&self) -> Vec<StataInstallation> {
        let mut candidates = Vec::new();
        #[cfg(windows)]
        candidates.extend(registry::install_locations());
        candidates.extend(self.discover_via_system_path());
        candidates.extend(self.discover_via_filesystem());

        Self::discover_candidates(candidates)
    }

    fn discover_from_path(&self, path: &Path) -> Option<StataInstallation> {
        let path = fs::canonicalize(path).ok()?;
        let (directory, selected_executable) = if path.is_dir() {
            (path.as_path(), None)
        } else if path.is_file() {
            (path.parent()?, Some(path.file_name()?.to_str()?))
        } else {
            return None;
        };
        Self::installations_at(directory, selected_executable)
            .into_iter()
            .next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_fixture(root: &Path, name: &str, files: &[&str]) -> PathBuf {
        let path = root.join(name);
        fs::create_dir(&path).unwrap();
        for name in files {
            fs::write(path.join(name), []).unwrap();
        }
        fs::canonicalize(path).unwrap()
    }

    #[test]
    fn discovery_respects_explicit_executable_and_optional_files() {
        let root = tempfile::tempdir().unwrap();
        let install = make_fixture(
            root.path(),
            "Stata 软件 with spaces",
            &[
                "isstata.190",
                "ISSTATA.195",
                "isstata.+999",
                "StataMP-64.exe",
                "statase-64.EXE",
                "MP-64.DLL",
                "STATA.LIC",
            ],
        );
        let chosen = WindowsDiscovery.discover_from_path(&install).unwrap();
        assert_eq!(chosen.install_dir, install);
        assert_eq!(chosen.version, "19.5");
        assert_eq!(chosen.edition, StataEdition::MP);
        assert_eq!(chosen.entry_path, install.join("StataMP-64.exe"));
        assert_eq!(chosen.entry_path, chosen.executable);
        assert_eq!(chosen.library, Some(install.join("MP-64.DLL")));
        assert_eq!(chosen.license, Some(install.join("STATA.LIC")));

        let se = WindowsDiscovery
            .discover_from_path(&install.join("statase-64.EXE"))
            .unwrap();
        assert_eq!(se.edition, StataEdition::SE);
        assert_eq!(se.entry_path, install.join("statase-64.EXE"));
        assert_eq!(se.library, None);
    }

    #[test]
    fn candidates_keep_each_edition_and_select_newest_for_the_runtime() {
        let root = tempfile::tempdir().unwrap();
        let older = make_fixture(
            root.path(),
            "Stata18",
            &["isstata.180", "StataMP-64.exe", "mp-64.dll"],
        );
        let newer = make_fixture(
            root.path(),
            "StataNow19",
            &[
                "isstata.195",
                "StataMP-64.exe",
                "StataBE-64.exe",
                "be-64.dll",
            ],
        );
        let mut candidates = vec![older, newer.clone(), newer.clone()];
        WindowsDiscovery::scan_directory(root.path(), 2, &mut candidates);

        let installations = WindowsDiscovery::discover_candidates(candidates);
        assert_eq!(installations.len(), 3);
        let chosen = WindowsDiscovery
            .auto_select_installation(&installations)
            .unwrap();
        assert_eq!(chosen.install_dir, newer);
        assert_eq!(chosen.edition, StataEdition::BE);
        assert_eq!(chosen.license, None);
    }

    #[test]
    fn discovery_rejects_missing_or_incomplete_installations() {
        let root = tempfile::tempdir().unwrap();
        let unmarked = make_fixture(root.path(), "unmarked", &["StataSE-64.exe"]);
        let incomplete = make_fixture(
            root.path(),
            "incomplete",
            &["isstata.195", "se-64.dll", "unrelated.exe"],
        );
        let version_directory = make_fixture(root.path(), "wrong marker", &["StataSE-64.exe"]);
        fs::create_dir(version_directory.join("isstata.195")).unwrap();
        for path in [
            unmarked,
            incomplete.clone(),
            incomplete.join("unrelated.exe"),
            version_directory,
            root.path().join("missing"),
        ] {
            assert!(
                WindowsDiscovery.discover_from_path(&path).is_none(),
                "{path:?}"
            );
        }
    }
}
