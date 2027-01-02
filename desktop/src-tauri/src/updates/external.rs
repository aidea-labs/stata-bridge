use super::InstallGuard;
use crate::settings::is_executable;
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Stdio},
};
use tauri::{AppHandle, Manager};
use toml_edit::DocumentMut;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalInstall {
    path: PathBuf,
    version: Option<String>,
    source: Option<PathBuf>,
    method: Method,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum Method {
    Cargo,
    Local,
    Dist,
    Unknown,
}

fn program(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

struct Locations {
    cargo: PathBuf,
    cargo_root: PathBuf,
    receipt: PathBuf,
    search: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
}

impl Locations {
    fn from_app(app: &AppHandle) -> Result<Self, &'static str> {
        let home = app.path().home_dir().map_err(|_| "scanError")?;
        let cargo = env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cargo"));
        let cargo_root = env::var_os("CARGO_INSTALL_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| cargo.clone());
        #[cfg(windows)]
        let config = app.path().local_data_dir().map_err(|_| "scanError")?;
        #[cfg(unix)]
        let config = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let mut search = vec![
            home.join(".local/bin"),
            home.join(".cargo/bin"),
            #[cfg(unix)]
            "/opt/homebrew/bin".into(),
            #[cfg(unix)]
            "/usr/local/bin".into(),
        ];
        search.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
        let excluded = vec![
            app.path()
                .app_local_data_dir()
                .map_err(|_| "scanError")?
                .join("core"),
            app.path()
                .resource_dir()
                .map_err(|_| "scanError")?
                .join("core"),
        ];
        Ok(Self {
            cargo: cargo.join(program("bin/cargo")),
            cargo_root,
            receipt: config.join("stata-bridge/stata-bridge-receipt.json"),
            search,
            excluded,
        })
    }

    // Read the install receipts without running anything found on PATH.
    fn cargo_install(&self) -> Option<ExternalInstall> {
        let path = self.cargo_root.join(program("bin/stata-cli"));
        let doc = fs::read_to_string(self.cargo_root.join(".crates.toml"))
            .ok()?
            .parse::<DocumentMut>()
            .ok()?;
        let (key, _) = doc.get("v1")?.as_table()?.iter().find(|(key, bins)| {
            key.starts_with("stata-bridge ")
                && bins.as_array().is_some_and(|a| {
                    a.iter()
                        .any(|b| matches!(b.as_str(), Some("stata-cli" | "stata-cli.exe")))
                })
        })?;
        let (version, origin) = key.strip_prefix("stata-bridge ")?.split_once(" (")?;
        let version = Version::parse(version).ok()?;
        let origin = origin.strip_suffix(')')?;
        let mut source = None;
        let mut method = Method::Unknown;
        if is_executable(&self.cargo) {
            if origin == "registry+https://github.com/rust-lang/crates.io-index"
                || origin == "sparse+https://index.crates.io/"
            {
                method = Method::Cargo;
            } else if let Some(url) = origin.strip_prefix("path+") {
                let dir = tauri::Url::parse(url).ok()?.to_file_path().ok()?;
                let manifest = fs::read_to_string(dir.join("Cargo.toml"))
                    .ok()?
                    .parse::<DocumentMut>()
                    .ok()?;
                let pkg = manifest.get("package")?;
                let candidate = Version::parse(pkg.get("version")?.as_str()?).ok()?;
                if pkg.get("name")?.as_str() == Some("stata-bridge") && candidate >= version {
                    source = Some(dir);
                    method = Method::Local;
                }
            }
        }
        Some(ExternalInstall {
            path,
            version: Some(version.to_string()),
            source,
            method,
        })
    }

    fn dist_install(&self) -> Option<ExternalInstall> {
        let doc: Value = serde_json::from_slice(&fs::read(&self.receipt).ok()?).ok()?;
        if doc["provider"]["source"] != "cargo-dist"
            || doc["source"]["owner"] != "aidea-labs"
            || doc["source"]["name"] != "stata-bridge"
            || doc["source"]["release_type"] != "github"
            || !doc["binaries"]
                .as_array()?
                .iter()
                .any(|name| name == "stata-cli" || name == "stata-cli.exe")
        {
            return None;
        }
        let prefix = PathBuf::from(doc["install_prefix"].as_str()?);
        let version = Version::parse(doc["version"].as_str()?).ok()?;
        for dir in [prefix.clone(), prefix.join("bin")] {
            let path = dir.join(program("stata-cli"));
            let updater = dir.join(program("stata-bridge-update"));
            if is_executable(&path) && is_executable(&updater) && !updater.is_symlink() {
                return Some(ExternalInstall {
                    path,
                    version: Some(version.to_string()),
                    source: None,
                    method: Method::Dist,
                });
            }
        }
        None
    }

    fn scan(&self) -> Vec<ExternalInstall> {
        let mut found = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let excluded: Vec<_> = self
            .excluded
            .iter()
            .filter_map(|dir| dir.canonicalize().ok())
            .collect();
        let candidates = self
            .cargo_install()
            .into_iter()
            .chain(self.dist_install())
            .chain(
                std::iter::once(self.cargo_root.join("bin"))
                    .chain(self.search.iter().cloned())
                    .map(|dir| ExternalInstall {
                        path: dir.join(program("stata-cli")),
                        version: None,
                        source: None,
                        method: Method::Unknown,
                    }),
            );
        for item in candidates {
            if !item.path.is_absolute() || !is_executable(&item.path) {
                continue;
            }
            let Ok(real) = item.path.canonicalize() else {
                continue;
            };
            if excluded.iter().any(|dir| real.starts_with(dir)) || !seen.insert(real) {
                continue;
            }
            found.push(item);
        }
        found
    }

    fn update(&self, selected: &ExternalInstall) -> Result<Vec<ExternalInstall>, &'static str> {
        // Rebuild the command from trusted local locations, never from a UI-supplied executable.
        let install = self
            .scan()
            .into_iter()
            .find(|item| item == selected)
            .ok_or("releaseChanged")?;
        let mut command = match install.method {
            Method::Dist => {
                Command::new(install.path.with_file_name(program("stata-bridge-update")))
            }
            Method::Cargo | Method::Local => {
                let mut cmd = Command::new(&self.cargo);
                cmd.args(["install", "--locked", "--root"])
                    .arg(&self.cargo_root);
                if let Some(source) = install.source {
                    cmd.arg("--path").arg(source);
                } else {
                    cmd.arg("stata-bridge");
                }
                cmd
            }
            Method::Unknown => return Err("unsupported"),
        };
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
        let status = command
            .current_dir(install.path.parent().ok_or("installError")?)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|_| "installError")?;
        if !status.success() {
            return Err("installError");
        }
        let updated = self.scan();
        if !updated
            .iter()
            .any(|item| item.path == selected.path && item.method == selected.method)
        {
            return Err("installError");
        }
        Ok(updated)
    }
}

#[tauri::command]
pub async fn external_installs(app: AppHandle) -> Result<Vec<ExternalInstall>, &'static str> {
    let locations = Locations::from_app(&app)?;
    tauri::async_runtime::spawn_blocking(move || locations.scan())
        .await
        .map_err(|_| "scanError")
}

#[tauri::command]
pub async fn update_external(
    app: AppHandle,
    selected: ExternalInstall,
) -> Result<Vec<ExternalInstall>, &'static str> {
    let locations = Locations::from_app(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = InstallGuard::acquire()?;
        locations.update(&selected)
    })
    .await
    .map_err(|_| "installError")?
}

#[cfg(all(test, windows))]
#[test]
fn finds_windows_cli_and_excludes_the_bundled_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let bin = root.join("bin");
    let managed = root.join("core");
    for dir in [&bin, &managed] {
        fs::create_dir(dir).unwrap();
        fs::write(dir.join("stata-cli.exe"), b"test").unwrap();
    }
    fs::write(bin.join("cargo.exe"), b"test").unwrap();
    fs::write(
        root.join(".crates.toml"),
        r#"[v1]
"stata-bridge 1.0.0 (registry+https://github.com/rust-lang/crates.io-index)" = ["stata-cli.exe"]"#,
    )
    .unwrap();
    let list = Locations {
        cargo: bin.join("cargo.exe"),
        cargo_root: root.into(),
        receipt: root.join("missing"),
        search: vec![bin.clone(), managed.clone()],
        excluded: vec![managed],
    }
    .scan();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].path, bin.join("stata-cli.exe"));
    assert_eq!(list[0].method, Method::Cargo);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    fn executable(path: &Path, data: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn fixture(dir: &Path) -> Locations {
        Locations {
            cargo: dir.join("tools/cargo"),
            cargo_root: dir.join("cargo root"),
            receipt: dir.join("receipt.json"),
            search: vec![dir.join("bin"), dir.join("alias")],
            excluded: vec![dir.join("managed")],
        }
    }
    #[test]
    fn no_external_install_or_alias_of_bundled_core() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let locations = fixture(dir);
        assert!(locations.scan().is_empty());
        executable(&dir.join("managed/current/stata-cli"), "builtin");
        fs::create_dir_all(dir.join("bin")).unwrap();
        symlink(
            dir.join("managed/current/stata-cli"),
            dir.join("bin/stata-cli"),
        )
        .unwrap();
        assert!(locations.scan().is_empty());
    }
    #[test]
    fn dist_requires_explicit_action_and_matching_receipt() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let locations = fixture(dir);
        executable(&dir.join("bin/stata-cli"), "#!/bin/sh\ntouch unexpected");
        executable(
            &dir.join("bin/stata-bridge-update"),
            "#!/bin/sh\ntouch called",
        );
        symlink(dir.join("bin"), dir.join("alias")).unwrap();
        let unknown = locations.scan().pop().unwrap();
        assert_eq!(locations.update(&unknown), Err("unsupported"));
        let receipt = serde_json::json!({"provider":{"source":"cargo-dist"},"source":{"owner":"aidea-labs","name":"stata-bridge","release_type":"github"},"version":"1.0.0","binaries":["stata-cli"],"install_prefix":dir.join("bin")});
        fs::write(&locations.receipt, receipt.to_string()).unwrap();
        let list = locations.scan();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].method, Method::Dist);
        assert!(!dir.join("bin/called").exists());
        assert_eq!(locations.update(&unknown), Err("releaseChanged"));
        locations.update(&list[0]).unwrap();
        assert!(dir.join("bin/called").is_file());
        assert!(!dir.join("bin/unexpected").exists());
        executable(&dir.join("bin/stata-bridge-update"), "#!/bin/sh\nexit 1");
        assert_eq!(locations.update(&list[0]), Err("installError"));
    }
    #[test]
    fn cargo_registry_install_preserves_root_and_ignores_forged_target() {
        let tmp = tempfile::tempdir().unwrap();
        let locations = fixture(tmp.path());
        let bin = locations.cargo_root.join("bin");
        executable(&bin.join("stata-cli"), "cargo");
        executable(&locations.cargo, "#!/bin/sh\nprintf '%s\\n' \"$@\" > args");
        fs::write(
            locations.cargo_root.join(".crates.toml"),
            r#"[v1]
"stata-bridge 0.8.0 (registry+https://github.com/rust-lang/crates.io-index)" = ["stata-cli"]"#,
        )
        .unwrap();
        let found = locations.scan().pop().unwrap();
        assert_eq!(found.method, Method::Cargo);
        let mut bad = found.clone();
        bad.path = tmp.path().join("other/stata-cli");
        assert_eq!(locations.update(&bad), Err("releaseChanged"));
        assert!(!bin.join("args").exists());
        locations.update(&found).unwrap();
        assert_eq!(
            fs::read_to_string(bin.join("args")).unwrap(),
            format!(
                "install\n--locked\n--root\n{}\nstata-bridge\n",
                locations.cargo_root.display()
            )
        );
    }

    #[test]
    #[ignore = "runs Cargo on a throwaway local package in an isolated install root"]
    fn update_local_cargo_install() {
        let tmp = tempfile::tempdir().unwrap();
        let mut locations = fixture(tmp.path());
        locations.cargo = env::var_os("CARGO").unwrap().into();
        let src = tmp.path().join("test project");
        fs::create_dir_all(src.join("src/bin")).unwrap();
        fs::write(src.join("src/bin/stata-cli.rs"), "fn main() {}").unwrap();
        let manifest = src.join("Cargo.toml");
        let write = |ver: &str| {
            fs::write(
                &manifest,
                format!("[package]\nname='stata-bridge'\nversion='{ver}'\nedition='2024'\n"),
            )
            .unwrap();
            assert!(
                Command::new(&locations.cargo)
                    .current_dir(&src)
                    .args(["generate-lockfile", "--offline"])
                    .status()
                    .unwrap()
                    .success()
            );
        };
        write("0.1.0");
        assert!(
            Command::new(&locations.cargo)
                .args(["install", "--offline", "--locked", "--root"])
                .arg(&locations.cargo_root)
                .arg("--path")
                .arg(&src)
                .status()
                .unwrap()
                .success()
        );
        write("1.0.0");
        let item = locations.scan().pop().unwrap();
        assert_eq!(item.method, Method::Local);
        assert_eq!(item.version.as_deref(), Some("0.1.0"));
        let updated = locations.update(&item).unwrap();
        assert_eq!(updated[0].version.as_deref(), Some("1.0.0"));
        assert_eq!(locations.update(&item), Err("releaseChanged"));
    }
    #[test]
    #[ignore = "read-only inventory of the current user's CLI installations"]
    fn scan_this_mac() {
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let home = app.path().home_dir().unwrap();
        let found = Locations {
            cargo: home.join(".cargo/bin/cargo"),
            cargo_root: home.join(".cargo"),
            receipt: home.join(".config/stata-bridge/stata-bridge-receipt.json"),
            search: vec![home.join(".local/bin")],
            excluded: vec![],
        }
        .scan();
        println!("Detected {found:?}");
    }
}
