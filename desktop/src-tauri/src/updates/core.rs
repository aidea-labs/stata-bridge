use super::{RELEASES, UpdateCheck, fetch};
use flate2::read::GzDecoder;
use semver::Version;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Error, ErrorKind},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};
use tauri::{AppHandle, Manager};
use tempfile::TempDir;

const PROGRAMS: [&str; 3] = ["stata-cli", "stata-mcp", "stata-worker"];
const TARGET: &str = env!("CORE_TARGET");
const MAX_PROGRAM: u64 = 128 * 1024 * 1024;

pub(super) fn root(app: &AppHandle) -> Result<PathBuf, &'static str> {
    app.path()
        .app_local_data_dir()
        .map(|dir| dir.join("core").join(TARGET))
        .map_err(|_| "coreMissing")
}

fn read_version(dir: &Path) -> io::Result<Version> {
    fs::read_to_string(dir.join("version"))?
        .trim()
        .parse()
        .map_err(|_| ErrorKind::InvalidData.into())
}

fn validate(dir: &Path) -> io::Result<()> {
    for name in PROGRAMS {
        let meta = dir.join(name).symlink_metadata()?;
        if !meta.is_file() || meta.len() == 0 || meta.permissions().mode() & 0o111 == 0 {
            return Err(ErrorKind::InvalidData.into());
        }
    }
    Ok(())
}

fn current(root: &Path) -> io::Result<Version> {
    let active = root.join("current");
    validate(&active)?;
    read_version(&active)
}

// Activate the three executables together. Never change a running process's files.
fn activate(root: &Path, stage: TempDir, version: &Version) -> io::Result<()> {
    validate(stage.path())?;
    fs::write(stage.path().join("version"), version.to_string())?;
    let lock = fs::File::create(root.join(".lock"))?;
    lock.try_lock().map_err(Error::from)?;
    if current(root).is_ok_and(|old| !version.cmp_precedence(&old).is_gt()) {
        return Err(ErrorKind::AlreadyExists.into());
    }
    let link = tempfile::tempdir_in(root)?;
    let next = link.path().join("next");
    symlink(stage.path().file_name().unwrap(), &next)?;
    fs::rename(next, root.join("current"))?;
    let _ = stage.keep();
    Ok(())
}

fn prepare(root: &Path, bundle: &Path) -> io::Result<()> {
    let bundled = read_version(bundle)?;
    if current(root).is_ok_and(|v| !v.cmp_precedence(&bundled).is_lt()) {
        return Ok(());
    }
    fs::create_dir_all(root)?;
    let stage = tempfile::Builder::new()
        .prefix("release-")
        .tempdir_in(root)?;
    for name in PROGRAMS {
        let dest = stage.path().join(name);
        fs::copy(bundle.join(name), &dest)?;
        fs::set_permissions(dest, fs::Permissions::from_mode(0o755))?;
    }
    activate(root, stage, &bundled)
}

pub(crate) fn initialize(app: &AppHandle) -> Result<(), &'static str> {
    let bundle = app
        .path()
        .resource_dir()
        .map_err(|_| "coreMissing")?
        .join("core");
    prepare(&root(app)?, &bundle).map_err(|_| "coreMissing")
}

#[derive(Debug)]
struct Package {
    version: Version,
    url: String,
    digest: String,
}

fn package(manifest: &Value, current: &Version) -> Result<Package, UpdateCheck> {
    let invalid = || UpdateCheck::Error;
    let release = manifest["releases"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .find(|r| r["app_name"] == "stata-bridge")
        .ok_or(UpdateCheck::NotPublished)?;
    let version: Version = release["app_version"]
        .as_str()
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let tag = format!("v{version}");
    if manifest["announcement_tag"] != tag
        || manifest["announcement_is_prerelease"] != false
        || !version.pre.is_empty()
    {
        return Err(invalid());
    }
    if !version.cmp_precedence(current).is_gt() {
        return Err(UpdateCheck::UpToDate);
    }
    let name = format!("stata-bridge-{TARGET}.tar.gz");
    let artifact = &manifest["artifacts"][&name];
    if !release["artifacts"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .any(|n| n == &name)
        || artifact["kind"] != "executable-zip"
        || !artifact["target_triples"]
            .as_array()
            .is_some_and(|targets| targets.iter().any(|t| t == TARGET))
    {
        return Err(UpdateCheck::Unsupported);
    }
    let digest = artifact["checksums"]["sha256"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(invalid)?;
    Ok(Package {
        url: format!("{RELEASES}/download/{tag}/{name}"),
        version,
        digest: digest.to_ascii_lowercase(),
    })
}

async fn latest(current: &Version) -> Result<Package, UpdateCheck> {
    let bytes = fetch(
        &format!("{RELEASES}/latest/download/dist-manifest.json"),
        4 * 1024 * 1024,
    )
    .await?;
    let manifest = serde_json::from_slice(&bytes).map_err(|_| UpdateCheck::Error)?;
    package(&manifest, current)
}

fn checksum(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn unpack(root: &Path, package: &Package, bytes: &[u8]) -> io::Result<()> {
    if checksum(bytes) != package.digest {
        return Err(ErrorKind::InvalidData.into());
    }
    let stage = tempfile::Builder::new()
        .prefix("release-")
        .tempdir_in(root)?;
    let mut archive = tar::Archive::new(GzDecoder::new(bytes));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?;
        let Some(name) = PROGRAMS
            .iter()
            .find(|name| path.file_name() == Some(name.as_ref()))
        else {
            continue;
        };
        // Never extract an archive-supplied path or follow links.
        if !entry.header().entry_type().is_file() || entry.size() > MAX_PROGRAM {
            return Err(ErrorKind::InvalidData.into());
        }
        let dest = stage.path().join(name);
        let mut file = fs::File::create_new(dest)?;
        io::copy(&mut entry, &mut file)?;
        file.set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    activate(root, stage, &package.version)
}

// Keep "current" in the configured path so upgrades also apply to the next Agent session.
fn mcp_path(root: &Path) -> io::Result<PathBuf> {
    current(root)?;
    Ok(root.join("current/stata-mcp"))
}

pub(crate) fn cli_path(app: &AppHandle) -> Result<PathBuf, &'static str> {
    let root = root(app)?;
    current(&root).map_err(|_| "coreMissing")?;
    Ok(root.join("current/stata-cli"))
}

#[tauri::command]
pub fn agent_command(app: AppHandle) -> Result<PathBuf, &'static str> {
    mcp_path(&root(&app)?).map_err(|_| "coreMissing")
}

#[tauri::command]
pub async fn core_version(app: AppHandle) -> Result<String, &'static str> {
    current(&root(&app)?)
        .map(|v| v.to_string())
        .map_err(|_| "coreMissing")
}

#[tauri::command]
pub async fn check_core_update(app: AppHandle) -> Result<UpdateCheck, &'static str> {
    let version = current(&root(&app)?).map_err(|_| "coreMissing")?;
    Ok(match latest(&version).await {
        Ok(pkg) => UpdateCheck::Available {
            version: pkg.version.to_string(),
        },
        Err(status) => status,
    })
}

pub(super) async fn install(root: PathBuf, expected: &str) -> Result<(), &'static str> {
    let version = current(&root).map_err(|_| "coreMissing")?;
    let pkg = latest(&version).await.map_err(|_| "installError")?;
    if pkg.version.to_string() != expected {
        return Err("releaseChanged");
    }
    let bytes = fetch(&pkg.url, 128 * 1024 * 1024)
        .await
        .map_err(|_| "installError")?;
    tauri::async_runtime::spawn_blocking(move || unpack(&root, &pkg, &bytes))
        .await
        .map_err(|_| "installError")?
        .map_err(|_| "installError")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn bundle(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        for program in PROGRAMS {
            fs::write(dir.join(program), b"old").unwrap();
        }
        fs::write(dir.join("version"), "0.1.0").unwrap();
    }
    fn archive(names: &[&str]) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for name in names {
            let mut header = tar::Header::new_gnu();
            header.set_size(3);
            header.set_cksum();
            tar.append_data(&mut header, format!("pkg/{name}"), &b"new"[..])
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn install_all_or_nothing_and_never_downgrade() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("managed");
        let src = dir.path().join("bundle");
        bundle(&src);
        prepare(&root, &src).unwrap();
        let old = root.join("current").canonicalize().unwrap();
        let command = mcp_path(&root).unwrap();
        assert!(command.is_absolute());
        assert_eq!(fs::read(&command).unwrap(), b"old");
        let bytes = archive(&PROGRAMS);
        let mut pkg = Package {
            version: Version::new(1, 0, 0),
            digest: checksum(&bytes),
            url: String::new(),
        };
        assert!(unpack(&root, &pkg, b"corrupt").is_err());
        for bad in [
            archive(&PROGRAMS[..2]),
            archive(&["stata-cli", "stata-cli", "stata-worker", "stata-mcp"]),
        ] {
            pkg.digest = checksum(&bad);
            assert!(unpack(&root, &pkg, &bad).is_err());
        }
        assert_eq!(root.join("current").canonicalize().unwrap(), old);
        pkg.digest = checksum(&bytes);
        unpack(&root, &pkg, &bytes).unwrap();
        prepare(&root, &src).unwrap();
        assert_eq!(current(&root).unwrap(), pkg.version);
        assert_eq!(mcp_path(&root).unwrap(), command);
        assert_eq!(fs::read(&command).unwrap(), b"new");
        for program in PROGRAMS {
            assert_eq!(
                fs::read(root.join("current").join(program)).unwrap(),
                b"new"
            );
            assert_eq!(fs::read(old.join(program)).unwrap(), b"old");
        }
        assert!(unpack(&root, &pkg, &bytes).is_err());
    }

    #[test]
    fn only_accept_compatible_release_with_checksum() {
        let name = format!("stata-bridge-{TARGET}.tar.gz");
        let mut doc = json!({"announcement_tag":"v1.2.0","announcement_is_prerelease":false,
            "releases":[{"app_name":"stata-bridge","app_version":"1.2.0","artifacts":[name]}],
            "artifacts":{(name.clone()):{"kind":"executable-zip","target_triples":[TARGET],
                "checksums":{"sha256":"a".repeat(64)}}}});
        let old = Version::new(1, 0, 0);
        assert!(
            package(&doc, &old)
                .unwrap()
                .url
                .ends_with(&format!("/v1.2.0/{name}"))
        );
        assert_eq!(
            package(&doc, &Version::new(1, 2, 0)).unwrap_err(),
            UpdateCheck::UpToDate
        );
        doc["artifacts"][&name]["checksums"] = Value::Null;
        assert_eq!(package(&doc, &old).unwrap_err(), UpdateCheck::Error);
        doc["artifacts"][&name]["target_triples"] = json!(["other"]);
        assert_eq!(package(&doc, &old).unwrap_err(), UpdateCheck::Unsupported);
        doc["announcement_tag"] = json!("v1.3.0");
        assert_eq!(package(&doc, &old).unwrap_err(), UpdateCheck::Error);
    }

    #[test]
    #[ignore = "downloads the public Core release into a temporary directory"]
    fn live_core_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("core");
        let src = dir.path().join("bundle");
        bundle(&src);
        prepare(&root, &src).unwrap();
        tauri::async_runtime::block_on(async {
            let pkg = latest(&current(&root).unwrap()).await.unwrap();
            let version = pkg.version.to_string();
            install(root.clone(), &version).await.unwrap();
            assert_eq!(current(&root).unwrap(), pkg.version);
            assert_eq!(
                latest(&pkg.version).await.unwrap_err(),
                UpdateCheck::UpToDate
            );
            println!("Verified and installed Core {version} for {TARGET} in a temporary directory");
        });
    }
}
