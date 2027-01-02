use serde::Serialize;
use stata_bridge::{
    config::StataBridgeConfig,
    discovery::{DiscoveryTrait, StataDiscovery, StataInstallation},
};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use toml_edit::{DocumentMut, value};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Installation {
    pub(crate) path: PathBuf,
    name: String,
    pub(crate) usable: bool,
}

impl From<StataInstallation> for Installation {
    fn from(app: StataInstallation) -> Self {
        let usable =
            app.library.as_ref().is_some_and(|p| p.is_file()) && is_executable(&app.executable);
        Self {
            name: format!("Stata/{:?} {}", app.edition, app.version),
            path: app.entry_path,
            usable,
        }
    }
}

pub(crate) fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    path.is_file()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Configuration {
    config_path: PathBuf,
    stata_path: Option<PathBuf>,
    installation: Option<Installation>,
    override_path: Option<PathBuf>,
}

fn read_config() -> Result<Configuration, &'static str> {
    let config_path = StataBridgeConfig::config_path().map_err(|_| "readConfig")?;
    let stata_path = StataBridgeConfig::get_stata_path().map_err(|_| "readConfig")?;
    let installation = stata_path.as_deref().and_then(|path| {
        StataDiscovery
            .discover_from_path(path)
            .map(Installation::from)
    });
    Ok(Configuration {
        config_path,
        stata_path,
        installation,
        override_path: env::var_os("STATA_APP_PATH").map(PathBuf::from),
    })
}

#[tauri::command]
pub async fn get_configuration() -> Result<Configuration, &'static str> {
    tauri::async_runtime::spawn_blocking(read_config)
        .await
        .map_err(|_| "readConfig")?
}

// Match stata-cli run: an explicit path wins even if it is no longer usable.
fn resolve_stata(discovery: &impl DiscoveryTrait, path: Option<PathBuf>) -> Option<Installation> {
    match path {
        Some(path) => discovery.discover_from_path(&path),
        None => discovery.auto_select_installation(&discovery.discover()),
    }
    .map(Installation::from)
}

pub(crate) fn active_installation() -> Result<Option<Installation>, &'static str> {
    let path = match env::var_os("STATA_APP_PATH") {
        Some(path) => Some(path.into()),
        None => StataBridgeConfig::get_stata_path().map_err(|_| "readConfig")?,
    };
    Ok(resolve_stata(&StataDiscovery, path))
}

#[tauri::command]
pub async fn active_stata() -> Result<Option<Installation>, &'static str> {
    tauri::async_runtime::spawn_blocking(active_installation)
        .await
        .map_err(|_| "discovery")?
}

#[tauri::command]
pub async fn discover_stata() -> Result<Vec<Installation>, &'static str> {
    tauri::async_runtime::spawn_blocking(|| {
        let discovery = StataDiscovery;
        let mut found = discovery.discover();
        // Include custom installations outside the standard search paths.
        for path in [
            StataBridgeConfig::get_stata_path().ok().flatten(),
            env::var_os("STATA_APP_PATH").map(PathBuf::from),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(app) = discovery.discover_from_path(&path)
                && !found.iter().any(|f| f.entry_path == app.entry_path)
            {
                found.push(app);
            }
        }
        found.sort_by(|a, b| a.entry_path.cmp(&b.entry_path));
        found.into_iter().map(Installation::from).collect()
    })
    .await
    .map_err(|_| "discovery")
}

// Edit only the selected field. Keep comments and settings from other clients.
fn write_path(file: &Path, path: Option<&str>) -> io::Result<()> {
    let mut doc = match fs::read_to_string(file) {
        Ok(raw) => raw
            .parse::<DocumentMut>()
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound && path.is_none() => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => DocumentMut::new(),
        Err(e) => return Err(e),
    };
    if let Some(path) = path {
        if let Some(item) = doc.get_mut("stata_path").and_then(|v| v.as_value_mut()) {
            let decor = item.decor().clone();
            *item = path.into();
            *item.decor_mut() = decor;
        } else {
            doc["stata_path"] = value(path);
        }
    } else {
        doc.remove("stata_path");
    }
    let parent = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(doc.to_string().as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(file)?;
    Ok(())
}

fn validate_stata(path: &Path) -> Result<PathBuf, &'static str> {
    if !path.is_absolute() {
        return Err("invalidStata");
    }
    let app = StataDiscovery
        .discover_from_path(path)
        .map(Installation::from)
        .filter(|app| app.usable)
        .ok_or("invalidStata")?;
    Ok(app.path)
}

#[tauri::command]
pub async fn select_stata(path: Option<PathBuf>) -> Result<Configuration, &'static str> {
    tauri::async_runtime::spawn_blocking(move || {
        let selected = path.as_deref().map(validate_stata).transpose()?;
        let config = read_config()?;
        let path = selected
            .as_ref()
            .map(|p| p.to_str().ok_or("invalidStata"))
            .transpose()?;
        write_path(&config.config_path, path).map_err(|_| "writeConfig")?;
        read_config()
    })
    .await
    .map_err(|_| "writeConfig")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a local Stata installation"]
    fn select_and_read_back_in_an_isolated_home() {
        const CHILD: &str = "STATA_BRIDGE_TEST_HOME";
        let Some(dir) = env::var_os(CHILD) else {
            let dir = tempfile::tempdir().unwrap();
            let result = std::process::Command::new(env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "settings::tests::select_and_read_back_in_an_isolated_home",
                    "--nocapture",
                ])
                .env("HOME", dir.path())
                .env(CHILD, dir.path())
                .env_remove("STATA_APP_PATH")
                .status()
                .unwrap();
            assert!(result.success());
            return;
        };
        let file = StataBridgeConfig::config_path().unwrap();
        assert!(file.starts_with(&dir) && !file.exists());
        tauri::async_runtime::block_on(async {
            let list = discover_stata().await.unwrap();
            let found = list.iter().find(|app| app.usable).unwrap();
            assert!(active_stata().await.unwrap().is_some_and(|app| app.usable));
            assert!(resolve_stata(&StataDiscovery, Some(dir.clone().into())).is_none());
            let config = select_stata(Some(found.path.clone())).await.unwrap();
            assert_eq!(active_stata().await.unwrap().unwrap().path, found.path);
            assert_eq!(config.stata_path.as_ref(), Some(&found.path));
            assert_eq!(
                StataBridgeConfig::get_stata_path().unwrap().as_ref(),
                Some(&found.path)
            );
            assert_eq!(
                get_configuration()
                    .await
                    .unwrap()
                    .installation
                    .unwrap()
                    .name,
                found.name
            );
            println!("Detected and saved {}", found.name);
            assert!(select_stata(Some(dir.into())).await.is_err());
            assert_eq!(
                StataBridgeConfig::get_stata_path().unwrap().as_ref(),
                Some(&found.path)
            );
            assert!(select_stata(None).await.unwrap().stata_path.is_none());
        });
    }

    #[test]
    fn edit_and_clear_only_stata_path() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("nested/config.toml");
        write_path(&file, None).unwrap();
        assert!(!file.exists());
        write_path(&file, Some("/a folder/Stata.app")).unwrap();
        let initial = fs::read_to_string(&file).unwrap();
        assert!(initial.contains("/a folder/Stata.app"));
        fs::write(
            &file,
            "# note\nstata_path = \"old\" # selected\n[extra]\nenabled = true\n",
        )
        .unwrap();
        write_path(&file, Some("/opt/Stata")).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "# note\nstata_path = \"/opt/Stata\" # selected\n[extra]\nenabled = true\n"
        );
        write_path(&file, None).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "[extra]\nenabled = true\n"
        );
    }

    #[test]
    fn invalid_toml_and_invalid_paths_are_not_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("config.toml");
        fs::write(&file, "[unfinished").unwrap();
        assert!(write_path(&file, Some("other")).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "[unfinished");
        assert_eq!(validate_stata(root.path()), Err("invalidStata"));
    }
}
