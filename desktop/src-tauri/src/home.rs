use crate::{settings, terminal, updates::core};
use serde::Deserialize;
use stata_bridge::config::StataBridgeConfig;
#[cfg(unix)]
use std::path::Path;
use tauri::{AppHandle, Manager};

const REPO: &str = "https://github.com/aidea-labs/stata-bridge";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HomeAction {
    Terminal,
    ConfigFolder,
    Documentation,
    Github,
}

#[cfg(unix)]
fn launch_args(cli: &Path, stata: &Path) -> Result<Vec<String>, &'static str> {
    // Finder and the user's shell can have different environments. Pin this session only.
    Ok(vec![
        "/usr/bin/env".into(),
        format!("STATA_APP_PATH={}", stata.to_str().ok_or("invalidStata")?),
        cli.to_str().ok_or("coreMissing")?.into(),
        "run".into(),
    ])
}

#[tauri::command]
pub async fn home_action(app: AppHandle, action: HomeAction) -> Result<(), &'static str> {
    tauri::async_runtime::spawn_blocking(move || match action {
        HomeAction::Terminal => {
            let home = app.path().home_dir().map_err(|_| "openTerminalError")?;
            let cli = core::cli_path(&app)?;
            let stata = settings::active_installation()?
                .filter(|a| a.usable)
                .ok_or("invalidStata")?;
            #[cfg(windows)]
            let opened = terminal::open_windows(&home, &cli, &["run"], Some(&stata.path));
            #[cfg(unix)]
            let opened = {
                let args = launch_args(&cli, &stata.path)?;
                terminal::open(&home, &args.iter().map(String::as_str).collect::<Vec<_>>())
            };
            opened.map_err(|_| "openTerminalError")
        }
        HomeAction::ConfigFolder => {
            let file = StataBridgeConfig::config_path().map_err(|_| "openFolderError")?;
            let folder = file.parent().ok_or("openFolderError")?;
            std::fs::create_dir_all(folder).map_err(|_| "openFolderError")?;
            tauri_plugin_opener::open_path(folder, None::<&str>).map_err(|_| "openFolderError")
        }
        HomeAction::Documentation => {
            tauri_plugin_opener::open_url(format!("{REPO}#quick-start"), None::<&str>)
                .map_err(|_| "openError")
        }
        HomeAction::Github => {
            tauri_plugin_opener::open_url(REPO, None::<&str>).map_err(|_| "openError")
        }
    })
    .await
    .map_err(|_| "openError")?
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn runs_the_managed_cli_with_the_selected_app() {
        let path = "/Users/demo/Application Support/core/current/stata-cli";
        let stata = "/Applications/Stata Now/StataMP.app";
        assert_eq!(
            launch_args(Path::new(path), Path::new(stata)).unwrap(),
            [
                "/usr/bin/env",
                "STATA_APP_PATH=/Applications/Stata Now/StataMP.app",
                path,
                "run"
            ]
        );
    }
}
