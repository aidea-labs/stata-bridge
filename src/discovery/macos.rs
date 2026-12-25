use std::path::Path;

use super::base::{
    StataDiscovery,
    StataInstallation,
    StataEdition,
};

/// Stata discovery implementation for macOS.
pub struct MacOSDiscovery;

impl StataDiscovery for MacOSDiscovery {
    /// Discover all Stata installations on macOS.
    fn discover(&self) -> Vec<StataInstallation> {
        todo!("Implement macOS discovery")
    }

    /// Discover a Stata installation from a specified path.
    fn discover_from_path(
        &self,
        path: &Path,
    ) -> Option<StataInstallation> {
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
