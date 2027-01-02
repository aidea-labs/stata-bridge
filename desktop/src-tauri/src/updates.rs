pub mod core;
pub mod external;
use reqwest::{Client, StatusCode};
use semver::Version;
use serde::Serialize;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri_plugin_updater::UpdaterExt;
use tauri_plugin_updater::{RemoteRelease, RemoteReleaseInner};

const RELEASES: &str = "https://github.com/aidea-labs/stata-bridge/releases";
// Use the Tauri release asset directly. The CLI's dist-manifest.json is a
// separate format and its version is unrelated to the desktop application.
const FEED: &str =
    "https://github.com/aidea-labs/stata-bridge/releases/download/desktop-latest/latest.json";

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum UpdateCheck {
    Error,
    NotPublished,
    UpToDate,
    Unsupported,
    Available { version: String },
}

fn compare(current: &Version, release: &RemoteRelease, target: &str) -> UpdateCheck {
    if !release.version.pre.is_empty() || !release.version.cmp_precedence(current).is_gt() {
        return UpdateCheck::UpToDate;
    }
    if !matches!(release.data, RemoteReleaseInner::Static { .. })
        || !release
            .download_url(target)
            .is_ok_and(|url| url.scheme() == "https")
        || !release
            .signature(target)
            .is_ok_and(|value| !value.trim().is_empty())
    {
        return UpdateCheck::Unsupported;
    }
    UpdateCheck::Available {
        version: release.version.to_string(),
    }
}

async fn fetch(url: &str, limit: usize) -> Result<Vec<u8>, UpdateCheck> {
    let client = Client::builder()
        .user_agent("Stata-Bridge-Desktop")
        .timeout(Duration::from_secs(if limit > 4 * 1024 * 1024 {
            180
        } else {
            15
        }))
        .https_only(true)
        .build()
        .map_err(|_| UpdateCheck::Error)?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|_| UpdateCheck::Error)?;
    if response.status() == StatusCode::NOT_FOUND {
        return Err(UpdateCheck::NotPublished);
    }
    if !response.status().is_success() {
        return Err(UpdateCheck::Error);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| UpdateCheck::Error)? {
        if bytes.len() + chunk.len() > limit {
            return Err(UpdateCheck::Error);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn desktop_release(current: &Version) -> Result<(String, Value), UpdateCheck> {
    let bytes = fetch(FEED, 1024 * 1024).await?;
    let release: RemoteRelease = serde_json::from_slice(&bytes).map_err(|_| UpdateCheck::Error)?;
    let target = tauri_plugin_updater::target().ok_or(UpdateCheck::Unsupported)?;
    match compare(current, &release, &target) {
        UpdateCheck::Available { version } => Ok((
            version,
            serde_json::from_slice(&bytes).map_err(|_| UpdateCheck::Error)?,
        )),
        status => Err(status),
    }
}

async fn check(current: &Version) -> UpdateCheck {
    match desktop_release(current).await {
        Ok((version, _)) => UpdateCheck::Available { version },
        Err(status) => status,
    }
}

#[tauri::command]
pub async fn check_desktop_update(app: tauri::AppHandle) -> UpdateCheck {
    check(&app.package_info().version).await
}

fn can_replace_desktop(app: &tauri::AppHandle) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        std::env::current_exe().ok().is_some_and(|exe| {
            exe.parent().is_some_and(|p| {
                p.ends_with("Contents/MacOS")
                    && p.ancestors()
                        .nth(2)
                        .is_some_and(|root| root.extension().is_some_and(|ext| ext == "app"))
            })
        })
    }
    #[cfg(target_os = "linux")]
    {
        use tauri::Manager;
        app.env().appimage.is_some()
    }
    #[cfg(windows)]
    {
        let _ = app;
        matches!(
            tauri::utils::platform::bundle_type(),
            Some(tauri::utils::config::BundleType::Nsis)
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = app;
        false
    }
}

async fn install_desktop(app: &tauri::AppHandle, expected: &str) -> Result<(), &'static str> {
    if !can_replace_desktop(app) {
        return Err("unsupported");
    }
    let (version, raw) = desktop_release(&app.package_info().version)
        .await
        .map_err(|_| "installError")?;
    if version != expected {
        return Err("releaseChanged");
    }
    let updater = app
        .updater_builder()
        .configure_client(|client| client.https_only(true).timeout(Duration::from_secs(180)))
        .build()
        .map_err(|_| "installError")?;
    let update = updater
        .restore_update(raw)
        .map_err(|_| "installError")?
        .ok_or("releaseChanged")?;
    if update.download_url.scheme() != "https"
        || update.download_url.host_str() != Some("github.com")
        || !update
            .download_url
            .path()
            .starts_with("/aidea-labs/stata-bridge/releases/download/")
    {
        return Err("installError");
    }
    let bytes = update
        .download(|_, _| {}, || {})
        .await
        .map_err(|_| "installError")?;
    tauri::async_runtime::spawn_blocking(move || update.install(bytes))
        .await
        .map_err(|_| "installError")?
        .map_err(|_| "installError")
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Component {
    Desktop,
    Core,
}

static INSTALLING: AtomicBool = AtomicBool::new(false);
struct InstallGuard;
impl InstallGuard {
    fn acquire() -> Result<Self, &'static str> {
        if INSTALLING.swap(true, Ordering::Acquire) {
            Err("busy")
        } else {
            Ok(Self)
        }
    }
}
impl Drop for InstallGuard {
    fn drop(&mut self) {
        INSTALLING.store(false, Ordering::Release);
    }
}

#[tauri::command]
pub async fn install_update(
    app: tauri::AppHandle,
    component: Component,
    version: String,
) -> Result<(), &'static str> {
    let _guard = InstallGuard::acquire()?;
    match component {
        Component::Desktop => install_desktop(&app, &version).await,
        Component::Core => core::install(core::root(&app)?, &version).await,
    }
}

#[tauri::command]
pub fn open_releases() -> Result<(), &'static str> {
    tauri_plugin_opener::open_url(RELEASES, None::<&str>).map_err(|_| "openReleases")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[ignore = "contacts the public GitHub releases feed"]
    fn check_live_desktop_feed() {
        let result = tauri::async_runtime::block_on(check(
            &Version::parse(env!("CARGO_PKG_VERSION")).unwrap(),
        ));
        assert_ne!(result, UpdateCheck::Error);
        println!("Desktop update status: {result:?}");
    }

    #[test]
    fn ignore_cli_metadata_and_preview_versions() {
        let cli = json!({"dist_version":"0.34.0", "announcement_tag":"v1.0.0"});
        assert!(serde_json::from_value::<RemoteRelease>(cli).is_err());
        let preview: RemoteRelease = serde_json::from_value(json!({
          "version":"1.0.0-beta.2", "platforms":{}
        }))
        .unwrap();
        assert_eq!(
            compare(&Version::new(0, 1, 0), &preview, "darwin-aarch64"),
            UpdateCheck::UpToDate
        );
    }

    #[test]
    fn check_version_and_platform_without_downloading() {
        let remote: RemoteRelease = serde_json::from_value(json!({
            "version":"0.10.0",
            "platforms":{"darwin-aarch64":{"url":"https://example.org/app.tar.gz","signature":"test"}}
        })).unwrap();
        assert_eq!(
            compare(&Version::new(0, 9, 0), &remote, "darwin-aarch64"),
            UpdateCheck::Available {
                version: "0.10.0".into()
            }
        );
        assert_eq!(
            compare(&Version::new(0, 10, 0), &remote, "darwin-aarch64"),
            UpdateCheck::UpToDate
        );
        assert_eq!(
            compare(&Version::new(0, 9, 0), &remote, "linux-x86_64"),
            UpdateCheck::Unsupported
        );
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
#[ignore = "requires a signed Tauri update fixture"]
fn verify_desktop_package_in_isolation() {
    use std::{fs, path::PathBuf};
    use tauri::test::{mock_builder, mock_context, noop_assets};
    let archive = PathBuf::from(std::env::var_os("TEST_DESKTOP_ARCHIVE").unwrap());
    let signature = fs::read_to_string(format!("{}.sig", archive.display())).unwrap();
    let bytes = fs::read(&archive).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("Desktop.app");
    let exe = dest.join("Contents/MacOS/stata-bridge-desktop");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, b"old").unwrap();
    let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    let mut context = mock_context(noop_assets());
    context.config_mut().plugins = serde_json::from_value(config["plugins"].clone()).unwrap();
    context.package_info_mut().version = Version::new(0, 0, 1);
    let key = std::env::var("TEST_DESKTOP_PUBKEY").unwrap_or_else(|_| {
        config["plugins"]["updater"]["pubkey"]
            .as_str()
            .unwrap()
            .to_owned()
    });
    let app = mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().pubkey(key).build())
        .build(context)
        .unwrap();
    let updater = app
        .updater_builder()
        .executable_path(&exe)
        .endpoints(vec![FEED.parse().unwrap()])
        .unwrap()
        .build()
        .unwrap();
    let target = tauri_plugin_updater::target().unwrap();
    let mut raw = serde_json::json!({"version":env!("CARGO_PKG_VERSION"), "platforms":{(target):{"signature":signature.trim(),"url":"https://github.com/aidea-labs/stata-bridge/releases/download/desktop-latest/test.tar.gz"}}});
    let update = updater.restore_update(raw.clone()).unwrap().unwrap();
    assert!(update.install(b"bad").is_err());
    raw["version"] = serde_json::json!("99.0.0");
    assert!(
        updater
            .restore_update(raw)
            .unwrap()
            .unwrap()
            .install(&bytes)
            .is_err()
    );
    assert_eq!(fs::read(&exe).unwrap(), b"old");
    update.install(&bytes).unwrap();
    assert!(exe.is_file());
    assert_ne!(fs::read(exe).unwrap(), b"old");
}
