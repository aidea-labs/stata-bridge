use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use rmcp::{ServiceExt, model::CallToolRequestParams};
use serde_json::json;
use tokio::{process::Command, time::timeout};

fn isolated(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stata-mcp"));
    command
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env_remove("STATA_APP_PATH")
        .current_dir(home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    command
}

// Discovery only: these files must never be loaded into a worker.
fn mock_installation(home: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let app = home.join("Applications/StataMP.app");
    let bin = app.join("Contents/MacOS");
    fs::create_dir_all(&bin).unwrap();
    #[cfg(target_os = "macos")]
    fs::write(app.join("Contents/Info.plist"),
        r#"<plist version="1.0"><dict><key>CFBundleShortVersionString</key><string>9999</string></dict></plist>"#).unwrap();
    #[cfg(target_os = "linux")]
    fs::write(bin.join("isstata.99990"), "").unwrap();
    let exe = bin.join("stata-mp");
    fs::write(&exe, "").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        bin.join(format!("libstata-mp.{}", std::env::consts::DLL_EXTENSION)),
        "",
    )
    .unwrap();
    if cfg!(target_os = "macos") { app } else { exe }
}

#[tokio::test]
async fn invalid_env_fails_before_handshake() {
    let home = tempfile::tempdir().unwrap();
    let output = isolated(home.path())
        .env("STATA_APP_PATH", home.path().join("missing"))
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("STATA_APP_PATH"));
}

#[tokio::test]
async fn help_reads_local_documents_without_a_worker() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let app = mock_installation(directory.path());
    let ado = app.parent().unwrap().join("ado/base/t");
    fs::create_dir_all(&ado)?;
    fs::write(
        ado.join("test_topic.sthlp"),
        "{smcl}\n{title:Test topic}\nINCLUDE help test_fragment\n",
    )?;
    fs::write(ado.join("thelp_alias.maint"), "ttestalias test_topic\n")?;
    fs::write(
        ado.join("test_fragment.ihlp"),
        "{pstd}{cmd:Local help fragment}{p_end}\n",
    )?;

    let binary = directory.path().join("stata-mcp");
    fs::copy(env!("CARGO_BIN_EXE_stata-mcp"), &binary)?;
    let mut server = Command::new(binary)
        .env("STATA_APP_PATH", app)
        .env("S_ADO", "BASE")
        .current_dir(directory.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    assert!(!directory.path().join("stata-worker").exists());

    timeout(Duration::from_secs(10), async {
        let client = ().serve((server.stdout.take().unwrap(), server.stdin.take().unwrap())).await?;
        let request = |command: &str| {
            CallToolRequestParams::new("help")
                .with_arguments(serde_json::from_value(json!({"command":command})).unwrap())
        };
        let reply = client.call_tool(request("ttestalias")).await?;
        assert_ne!(reply.is_error, Some(true));
        let text = &reply.content[0].as_text().unwrap().text;
        assert!(
            text.contains("Test topic") && text.contains("Local help fragment"),
            "{text}"
        );
        assert!(!text.contains("{cmd:") && !text.contains("INCLUDE"));

        let missing = client.call_tool(request("test_topci")).await?;
        assert_eq!(missing.is_error, Some(true));
        let diagnostic = &missing.content[0].as_text().unwrap().text;
        assert!(
            diagnostic.contains("not found") && diagnostic.contains("Did you mean: test_topic?"),
            "{diagnostic}"
        );

        client.cancel().await?;
        assert!(server.wait().await?.success());
        Ok(())
    })
    .await?
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn auto_selection_persists_and_env_only_overrides_for_one_launch()
-> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let app = mock_installation(home.path()).canonicalize()?;
    let config_path = Command::new(env!("CARGO_BIN_EXE_stata-cli"))
        .env("HOME", home.path())
        .args(["config", "path"])
        .output()
        .await?;
    let config = PathBuf::from(String::from_utf8(config_path.stdout)?.trim());
    assert!(config.starts_with(home.path()));

    timeout(Duration::from_secs(30), async {
        for i in 0..2 {
            let mut command = isolated(home.path());
            if i == 1 {
                let override_dir = home.path().join("override");
                command.env("STATA_APP_PATH", mock_installation(&override_dir));
            }
            let mut server = command.spawn()?;
            let client =
                ().serve((server.stdout.take().unwrap(), server.stdin.take().unwrap()))
                    .await?;
            client.cancel().await?;
            assert!(server.wait().await?.success());
            let saved: stata_bridge::config::StataBridgeConfig =
                toml::from_str(&fs::read_to_string(&config)?)?;
            assert_eq!(saved.stata_path.as_ref(), Some(&app));
        }
        // Removing the selected library must prevent a silent switch to another version.
        fs::remove_file(app.join("Contents/MacOS/libstata-mp.dylib"))?;
        let output = isolated(home.path()).output().await?;
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("stata-cli config"));
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn list_stata_tools_over_stdio() -> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let mut server = isolated(home.path())
        .env("STATA_APP_PATH", mock_installation(home.path()))
        .spawn()?;

    timeout(Duration::from_secs(10), async {
        let reader = server.stdout.take().unwrap();
        let writer = server.stdin.take().unwrap();
        let client = ().serve((reader, writer)).await?;
        assert_eq!(
            client.peer_info().unwrap().instructions.as_deref(),
            Some("This is Stata-MCP Server.")
        );
        let tools = client.list_all_tools().await?;
        let mut names: Vec<_> = tools.iter().map(|tool| tool.name.as_ref()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "export_as_log",
                "export_to_dofile",
                "help",
                "inspect_data",
                "run_codeblocks",
                "worker_snapshot_reload",
                "worker_snapshot_save"
            ]
        );

        let schema = |name: &str| {
            &tools
                .iter()
                .find(|tool| tool.name == name)
                .unwrap()
                .input_schema
        };
        let run = schema("run_codeblocks");
        assert_eq!(run["required"], json!(["codeblocks"]));
        let blocks = &run["properties"]["codeblocks"];
        assert_eq!(blocks["type"], "array");
        assert_eq!(blocks["items"]["type"], "string");
        let help = schema("help");
        assert_eq!(help["required"], json!(["command"]));
        assert_eq!(help["properties"]["command"]["type"], "string");
        assert_eq!(help["properties"].as_object().unwrap().len(), 1);
        for name in ["export_to_dofile", "export_as_log"] {
            let export = schema(name);
            assert!(export["properties"].get("path").is_some());
            assert!(export.get("required").is_none_or(|v| v == &json!([])));
        }

        for name in ["worker_snapshot_save", "worker_snapshot_reload"] {
            let snapshot = schema(name);
            assert_eq!(snapshot["required"], json!(["path"]));
            assert_eq!(snapshot["properties"]["path"]["type"], "string");
            let request = CallToolRequestParams::new(name)
                .with_arguments(serde_json::from_value(json!({"path": "test.snapshot"}))?);
            assert_eq!(client.call_tool(request).await?.is_error, Some(true));
        }

        let missing = client
            .call_tool(CallToolRequestParams::new("run_codeblocks"))
            .await?;
        assert_eq!(missing.is_error, Some(true));

        client.cancel().await?;
        assert!(server.wait().await?.success());
        Ok(())
    })
    .await?
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires a licensed Stata installation"]
async fn lazy_worker_lifecycle() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir()?;
    let exe = dir.path().join("stata-mcp");
    fs::copy(env!("CARGO_BIN_EXE_stata-mcp"), &exe)?;
    let mut server = Command::new(exe)
        .env("HOME", dir.path())
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let pid = server.id().unwrap();
    let children = || {
        let output = std::process::Command::new("/usr/bin/pgrep")
            .arg("-P")
            .arg(pid.to_string())
            .output()
            .unwrap();
        assert!(matches!(output.status.code(), Some(0 | 1)));
        String::from_utf8(output.stdout).unwrap()
    };

    timeout(Duration::from_secs(30), async {
        let client = ().serve((server.stdout.take().unwrap(), server.stdin.take().unwrap())).await?;
        client.list_all_tools().await?;
        assert!(children().is_empty());

        let inspect = || client.call_tool(CallToolRequestParams::new("inspect_data"));
        // A missing worker must not leave a failed session cached.
        assert_eq!(inspect().await?.is_error, Some(true));
        symlink(
            env!("CARGO_BIN_EXE_stata-worker"),
            dir.path().join("stata-worker"),
        )?;

        let (a, b) = tokio::try_join!(inspect(), inspect())?;
        let worker = children();
        assert_eq!(worker.lines().count(), 1);
        for reply in [a, b, inspect().await?] {
            assert_eq!(
                reply.into_typed::<serde_json::Value>()?,
                json!({"observations": 0, "variables": 0})
            );
        }
        assert_eq!(children(), worker);
        client.cancel().await?;
        assert!(server.wait().await?.success());
        let worker_pid: i32 = worker.trim().parse()?;
        assert_eq!(unsafe { libc::kill(worker_pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        Ok(())
    })
    .await?
}
