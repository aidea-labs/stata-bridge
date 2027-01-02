use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use rmcp::{ServiceExt, model::CallToolRequestParams};
use serde_json::json;
use tokio::{process::Command, time::timeout};

fn test_binary(name: &str, cargo_path: &str) -> PathBuf {
    // Native tests can be run on a machine other than the build host.
    std::env::var_os("STATA_TEST_BINARY_DIR")
        .map(|dir| PathBuf::from(dir).join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
        .unwrap_or_else(|| PathBuf::from(cargo_path))
}

fn isolated(home: &Path) -> Command {
    isolated_binary(
        home,
        test_binary("stata-mcp", env!("CARGO_BIN_EXE_stata-mcp")),
    )
}

fn history_path(home: &Path) -> PathBuf {
    home.join("data/.stata-bridge/worker.db")
}

fn isolated_binary(home: &Path, executable: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(executable);
    command
        .env("STATA_BRIDGE_CONFIG_PATH", home.join("config.toml"))
        .env("STATA_BRIDGE_DATA_PATH", home.join("data"))
        .env_remove("STATA_APP_PATH")
        .current_dir(home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    command
}

#[tokio::test]
async fn cli_mcp_server_accepts_default_and_explicit_stdio()
-> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let app = mock_installation(home.path());
    fs::write(home.path().join("config.toml"), "stata_path = [")?;
    let cli = || {
        let mut command = isolated_binary(
            home.path(),
            test_binary("stata-cli", env!("CARGO_BIN_EXE_stata-cli")),
        );
        command.arg("mcp-server").env("STATA_APP_PATH", &app);
        command
    };
    for args in [&[][..], &["-t", "stdio"], &["--transport", "stdio"]] {
        let mut server = cli().args(args).spawn()?;
        timeout(Duration::from_secs(10), async {
            let client =
                ().serve((server.stdout.take().unwrap(), server.stdin.take().unwrap()))
                    .await?;
            let peer = client.peer_info().unwrap();
            assert_eq!(peer.server_info.as_ref().unwrap().name, "stata-mcp");
            assert!(
                client
                    .list_all_tools()
                    .await?
                    .iter()
                    .any(|tool| tool.name == "run")
            );
            client.cancel().await?;
            assert!(server.wait().await?.success());
            Ok::<_, Box<dyn std::error::Error>>(())
        })
        .await??;
    }
    for flag in ["-t", "--transport"] {
        // A missing installation should fail after parsing, before binding a port.
        let http = cli()
            .args([flag, "http"])
            .env("STATA_APP_PATH", home.path().join("missing"))
            .output()
            .await?;
        assert_eq!(http.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&http.stderr).contains("STATA_APP_PATH"));
    }
    let invalid = cli().args(["-t", "sse"]).output().await?;
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());
    assert!(!history_path(home.path()).exists());
    Ok(())
}

// Discovery only: these files must never be loaded into a worker.
#[cfg(unix)]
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

#[cfg(windows)]
fn mock_installation(home: &Path) -> PathBuf {
    let directory = home.join("Stata 数据 with spaces");
    fs::create_dir_all(&directory).unwrap();
    let executable = directory.join("StataMP-64.exe");
    // Use an ordinary executable to exercise PE validation without Stata.
    fs::copy(std::env::current_exe().unwrap(), &executable).unwrap();
    fs::write(directory.join("isstata.195"), "").unwrap();
    fs::write(directory.join("mp-64.dll"), "").unwrap();
    executable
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

    let binary = directory
        .path()
        .join(format!("stata-mcp{}", std::env::consts::EXE_SUFFIX));
    fs::copy(
        test_binary("stata-mcp", env!("CARGO_BIN_EXE_stata-mcp")),
        &binary,
    )?;
    let mut server = isolated_binary(directory.path(), binary)
        .env("STATA_APP_PATH", app)
        .env("S_ADO", "BASE")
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
    let config = home.path().join("config.toml");

    timeout(Duration::from_secs(30), async {
        for i in 0..2 {
            let mut command = isolated(home.path());
            command.env("HOME", home.path());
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
        let output = isolated(home.path())
            .env("HOME", home.path())
            .output()
            .await?;
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("stata-cli config"));
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn list_stata_tools_over_stdio() -> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let config = stata_bridge::config::StataBridgeConfig {
        stata_path: Some(mock_installation(home.path())),
    };
    fs::write(home.path().join("config.toml"), toml::to_string(&config)?)?;
    let mut server = isolated(home.path()).spawn()?;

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
        assert_eq!(names, ["export_as_log", "export_to_dofile", "help", "run"]);

        let schema = |name: &str| {
            &tools
                .iter()
                .find(|tool| tool.name == name)
                .unwrap()
                .input_schema
        };
        let run_tool = tools.iter().find(|tool| tool.name == "run").unwrap();
        assert!(
            run_tool
                .description
                .as_deref()
                .is_some_and(|description| description.contains("full captured output"))
        );
        let result = run_tool.output_schema.as_ref().expect("run output schema");
        assert_eq!(result["properties"]["runs"]["type"], "array");
        assert!(serde_json::to_string(result)?.contains("content_index"));
        let run = schema("run");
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

        for name in [
            "inspect_data",
            "worker_snapshot_save",
            "worker_snapshot_reload",
        ] {
            let mut request = CallToolRequestParams::new(name);
            if name != "inspect_data" {
                request = request
                    .with_arguments(serde_json::from_value(json!({"path": "test.snapshot"}))?);
            }
            let error = client
                .call_tool(request)
                .await
                .expect_err("unregistered tool");
            assert!(error.to_string().contains("tool not found"), "{error}");
        }

        let missing = client.call_tool(CallToolRequestParams::new("run")).await?;
        assert_eq!(missing.is_error, Some(true));

        let empty = client
            .call_tool(
                CallToolRequestParams::new("run")
                    .with_arguments(serde_json::from_value(json!({"codeblocks": []}))?),
            )
            .await?;
        assert_eq!(empty.is_error, Some(true));
        for tool in ["export_as_log", "export_to_dofile"] {
            let export = client.call_tool(CallToolRequestParams::new(tool)).await?;
            assert_eq!(export.is_error, Some(true));
        }
        assert!(!home.path().join(".statamcp/do-files").exists());
        assert!(!home.path().join(".statamcp/stata-logs").exists());
        assert!(!history_path(home.path()).exists());

        client.cancel().await?;
        assert!(server.wait().await?.success());
        Ok(())
    })
    .await?
}

#[cfg(unix)]
#[tokio::test]
async fn history_write_failure_preserves_the_worker_result()
-> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;

    // A protocol v1 worker lets CI exercise real MCP and SQLite without a Stata license.
    let home = tempfile::tempdir()?;
    let binary = home.path().join("stata-mcp");
    fs::copy(env!("CARGO_BIN_EXE_stata-mcp"), &binary)?;
    let worker = home.path().join("stata-worker");
    fs::write(
        &worker,
        r#"#!/bin/sh
printf '{"kind":"event","message":{"version":1,"event":"ready","data":{"pid":%s}}}\n' "$$"
id=0
while IFS= read -r request; do
    id=$((id+1))
    printf '%s\n' "$request" >> received
    rc=0
    case "$request" in
        *'"method":"shutdown"'*)
            printf '{"kind":"response","message":{"version":1,"id":%s,"type":"shutdown_accepted"}}\n' "$id"
            exit 0 ;;
        *no_receipt*)
            printf '{"kind":"response","message":{"version":1,"id":%s,"type":"error","data":{"code":"no_result","message":"missing result"}}}\n' "$id"
            continue ;;
        *'display missing'*) rc=111 ;;
    esac
    printf '{"kind":"response","message":{"version":1,"id":%s,"type":"execution","data":{"task_id":%s,"return_code":%s,"output":"42\\n"}}}\n' "$id" "$id" "$rc"
done
"#,
    )?;
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700))?;
    let mut server = isolated_binary(home.path(), binary.to_str().unwrap())
        .env("STATA_APP_PATH", mock_installation(home.path()))
        .spawn()?;
    timeout(Duration::from_secs(15), async {
        let client = ().serve((server.stdout.take().unwrap(), server.stdin.take().unwrap())).await?;
        let run = |blocks: &[&str]| {
            client.call_tool(
                CallToolRequestParams::new("run")
                    .with_arguments(serde_json::from_value(json!({"codeblocks":blocks})).unwrap()),
            )
        };
        let initial = run(&["display 1"]).await?.structured_content.unwrap();
        let db = rusqlite::Connection::open(history_path(home.path()))?;
        db.execute_batch(
            "CREATE TRIGGER reject_finish BEFORE UPDATE OF status ON runs
            WHEN NEW.status IN ('Done','Fail') OR (NEW.run_id=5 AND NEW.status='Skipped')
            BEGIN SELECT RAISE(ABORT, 'test write failure'); END;",
        )?;
        for (command, status, rc, id) in [
            ("display 42", "Done", 0, 2),
            ("display missing", "Fail", 111, 4),
        ] {
            let reply = run(&[command, "never_execute"]).await?;
            let runs = &reply.structured_content.as_ref().unwrap()["runs"];
            assert_eq!(runs[0]["status"], status);
            assert_eq!(runs[0]["return_code"], rc);
            assert_eq!(runs[0]["output"], "42\n");
            assert_eq!(runs[0]["history_saved"], false);
            let warning = runs[0]["warning"].as_str().unwrap();
            assert!(warning.contains("Do not retry") && warning.contains("test write failure"));
            assert!(reply.content[0].as_text().unwrap().text.contains(warning));
            assert_eq!(runs[1]["status"], "Skipped");
            assert_eq!(runs[1]["run_id"], id + 1);
            if id == 4 {
                assert_eq!(runs[1]["history_saved"], false);
                assert!(runs[1]["warning"].is_string());
            }
        }
        db.execute_batch(
            "DROP TRIGGER reject_finish;
             CREATE TRIGGER reject_output BEFORE INSERT ON outputs
             WHEN NEW.kind='text' AND NEW.run_id=6
             BEGIN SELECT RAISE(ABORT, 'output write failure'); END;",
        )?;
        let response = run(&["display 42", "never_execute"])
            .await?
            .structured_content
            .unwrap();
        let runs = &response["runs"];
        assert_eq!(runs[0]["status"], "Done");
        assert_eq!(runs[0]["return_code"], 0);
        assert_eq!(runs[0]["output"], "42\n");
        assert_eq!(runs[0]["history_saved"], false);
        assert!(
            runs[0]["warning"]
                .as_str()
                .unwrap()
                .contains("output write failure")
        );
        assert_eq!(runs[1]["status"], "Skipped");
        db.execute_batch("DROP TRIGGER reject_output")?;
        let next = run(&["display 8"]).await?.structured_content.unwrap();
        assert_eq!(next["session_id"], initial["session_id"]);
        assert_eq!(next["runs"][0]["run_id"], 8);
        assert_eq!(next["runs"][0]["status"], "Done");
        assert!(next["runs"][0].get("warning").is_none());
        assert!(next["runs"][0].get("history_saved").is_none());
        for name in ["export_as_log", "export_to_dofile"] {
            let path = client
                .call_tool(CallToolRequestParams::new(name))
                .await?
                .into_typed::<PathBuf>()?;
            let text = fs::read_to_string(path)?;
            assert!(
                text.contains("Incomplete history") && text.contains("run 2"),
                "{text}"
            );
            assert!(text.contains("display 8"));
        }
        let states = db
            .prepare("SELECT status FROM runs WHERE run_id>0 ORDER BY run_id")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(
            states,
            [
                "Done", "Running", "Skipped", "Running", "Pending", "Done", "Skipped", "Done"
            ]
        );
        let unknown = run(&["no_receipt", "never_execute"])
            .await?
            .structured_content
            .unwrap();
        let block = &unknown["runs"][0];
        assert_eq!(block["status"], "Unknown");
        assert!(block["return_code"].is_null());
        assert!(block["warning"].as_str().unwrap().contains("Do not retry"));
        assert_eq!(unknown["runs"][1]["status"], "Skipped");
        assert!(!fs::read_to_string(home.path().join("received"))?.contains("never_execute"));
        client.cancel().await?;
        assert!(server.wait().await?.success());
        Ok(())
    })
    .await?
}

#[tokio::test]
#[ignore = "requires licensed Stata with verified graph capture"]
async fn cli_and_both_mcp_entry_points_share_the_isolated_history()
-> Result<(), stata_bridge::execution::ExecutionError> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use stata_bridge::GraphStore;

    let root = tempfile::tempdir()?;
    let home = root.path().join("研究 workspace");
    fs::create_dir(&home)?;
    let installation = std::env::var_os("STATA_APP_PATH")
        .ok_or("set STATA_APP_PATH to a licensed Stata installation")?;
    let config = stata_bridge::config::StataBridgeConfig {
        stata_path: Some(installation.into()),
    };
    fs::write(home.join("config.toml"), toml::to_string(&config)?)?;

    let cli = test_binary("stata-cli", env!("CARGO_BIN_EXE_stata-cli"));
    let mcp = test_binary("stata-mcp", env!("CARGO_BIN_EXE_stata-mcp"));
    let database = history_path(&home);
    let path = isolated_binary(&home, &cli)
        .args(["run", "--db-path"])
        .output()
        .await?;
    assert!(path.status.success());
    assert_eq!(Path::new(String::from_utf8(path.stdout)?.trim()), database);
    assert!(!database.exists());

    fs::write(home.join("setup.do"), "display \"CLI_ISOLATED_HISTORY\"\n")?;
    let batch = isolated_binary(&home, &cli)
        .args(["run", "--batch", "setup.do"])
        .output()
        .await?;
    assert!(batch.status.success(), "{batch:?}");
    assert!(database.is_file());

    for (binary, args, label) in [
        (&mcp, &[][..], "standalone_mcp"),
        (&cli, &["mcp-server"][..], "cli_mcp"),
    ] {
        let mut server = isolated_binary(&home, binary).args(args).spawn()?;
        timeout(Duration::from_secs(45), async {
            let client =
                ().serve((server.stdout.take().unwrap(), server.stdin.take().unwrap()))
                    .await?;
            let commands = [
                "set obs 8",
                "generate x = _n",
                "generate y = 2*x + mod(x, 2)",
                "scatter y x, name(isolated_graph)",
                "display _N",
            ];
            let reply = client
                .call_tool(
                    CallToolRequestParams::new("run")
                        .with_arguments(serde_json::from_value(json!({"codeblocks": commands}))?),
                )
                .await?;
            let result = reply
                .structured_content
                .as_ref()
                .expect("structured MCP output");
            let runs = result["runs"].as_array().expect("MCP runs");
            assert_eq!(runs.len(), commands.len(), "{label}");
            assert!(
                runs.iter().all(|run| run["return_code"] == 0),
                "{label}: {runs:?}"
            );
            assert_eq!(runs[4]["output"].as_str().unwrap().trim(), "8");

            let graph = &runs[3]["graphs"][0];
            let graph_id = graph["graph_id"].as_str().expect("stored graph ID");
            let index = graph["content_index"]
                .as_u64()
                .expect("image content index");
            let preview = reply.content[index as usize]
                .as_image()
                .expect("PNG preview");
            assert_eq!(preview.mime_type, "image/png");
            assert!(
                STANDARD
                    .decode(&preview.data)?
                    .starts_with(b"\x89PNG\r\n\x1a\n")
            );
            let stored = GraphStore::open(&database)?.get(graph_id)?;
            assert!(stored.to_gph().starts_with(b"StataFileTM:"));

            let export = client
                .call_tool(CallToolRequestParams::new("export_as_log").with_arguments(
                    serde_json::from_value(json!({"path": format!("{label}.log")}))?,
                ))
                .await?
                .into_typed::<PathBuf>()?;
            let captured = fs::read_to_string(export)?;
            assert!(captured.contains(". display _N\n8"));
            assert!(!captured.contains("CLI_ISOLATED_HISTORY"));
            client.cancel().await?;
            assert!(server.wait().await?.success());
            Ok::<_, stata_bridge::execution::ExecutionError>(())
        })
        .await??;
    }

    let db = rusqlite::Connection::open(&database)?;
    let workers: u32 = db.query_row("SELECT count(*) FROM workers", [], |row| row.get(0))?;
    assert_eq!(workers, 3);
    let graphs: u32 = db.query_row("SELECT count(*) FROM graphs", [], |row| row.get(0))?;
    assert_eq!(graphs, 2);
    let cli_commands: u32 = db.query_row(
        "SELECT count(*) FROM runs WHERE command=?",
        ["do \"setup.do\""],
        |row| row.get(0),
    )?;
    assert_eq!(cli_commands, 1);
    assert!(!home.join(".statamcp/worker.db").exists());
    Ok(())
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires a licensed Stata installation"]
async fn failed_history_commit_does_not_repeat_a_stata_mutation()
-> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let mut server = isolated(home.path())
        .env(
            "STATA_APP_PATH",
            std::env::var_os("STATA_APP_PATH")
                .unwrap_or_else(|| "/Applications/StataNow/StataMP.app".into()),
        )
        .spawn()?;
    timeout(Duration::from_secs(30), async {
        let client = ().serve((server.stdout.take().unwrap(), server.stdin.take().unwrap())).await?;
        let run = |blocks: &[&str]| {
            client.call_tool(
                CallToolRequestParams::new("run")
                    .with_arguments(serde_json::from_value(json!({"codeblocks": blocks})).unwrap()),
            )
        };
        let setup = run(&["set obs 1", "generate price = 10"])
            .await?
            .structured_content
            .unwrap();
        let db = rusqlite::Connection::open(history_path(home.path()))?;
        db.execute_batch(
            "CREATE TRIGGER reject_done BEFORE UPDATE OF status ON runs
             WHEN NEW.run_id=3 AND NEW.status='Done'
             BEGIN SELECT RAISE(ABORT, 'cannot record result'); END;",
        )?;
        let reply = run(&["replace price = price * 2", "replace price = 99"]).await?;
        let runs = &reply.structured_content.unwrap()["runs"];
        assert_eq!(runs[0]["status"], "Done");
        assert_eq!(runs[0]["return_code"], 0);
        assert_eq!(runs[0]["history_saved"], false);
        assert!(
            runs[0]["warning"]
                .as_str()
                .unwrap()
                .contains("Do not retry")
        );
        assert_eq!(runs[1]["status"], "Skipped");
        db.execute_batch("DROP TRIGGER reject_done")?;
        let next = run(&["display price[1]"])
            .await?
            .structured_content
            .unwrap();
        assert_eq!(next["session_id"], setup["session_id"]);
        assert_eq!(next["runs"][0]["run_id"], 5);
        assert_eq!(next["runs"][0]["output"].as_str().unwrap().trim(), "20");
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
    let mut server = isolated_binary(dir.path(), exe)
        .env("HOME", dir.path())
        .env(
            "STATA_APP_PATH",
            std::env::var_os("STATA_APP_PATH")
                .unwrap_or_else(|| "/Applications/StataNow/StataMP.app".into()),
        )
        .env_remove("STATA_BRIDGE_DATA_PATH")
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

        let database = dir.path().join(".statamcp/worker.db");
        let run =
            |blocks: &[&str]| {
                client.call_tool(CallToolRequestParams::new("run").with_arguments(
                    serde_json::from_value(json!({ "codeblocks": blocks })).unwrap(),
                ))
            };
        // A missing worker must not leave a failed session cached.
        assert_eq!(run(&["display 1"]).await?.is_error, Some(true));
        assert!(!database.exists());
        symlink(
            env!("CARGO_BIN_EXE_stata-worker"),
            dir.path().join("stata-worker"),
        )?;

        let first = run(&["sysuse auto, clear", "display _N"])
            .await?
            .into_typed::<serde_json::Value>()?;
        let session = first["session_id"].as_str().unwrap();
        assert_eq!(first["runs"][0]["run_id"], 1);
        assert_eq!(first["runs"][0]["status"], "Done");
        assert_eq!(first["runs"][1]["run_id"], 2);
        assert_eq!(first["runs"][1]["return_code"], 0);
        assert_eq!(first["runs"][1]["output"].as_str().unwrap().trim(), "74");
        let worker = children();
        assert_eq!(worker.lines().count(), 1);

        let failure = run(&["display no_such_var", "display 123456", "clear"]).await?;
        assert_eq!(failure.content.len(), 1);
        let text = &failure.content[0].as_text().unwrap().text;
        assert!(text.starts_with(". display no_such_var\n"));
        assert_eq!(text.matches("r(111);").count(), 1);
        assert!(!text.contains("123456"));
        let failed = failure.into_typed::<serde_json::Value>()?;
        assert_eq!(failed["session_id"], session);
        assert_eq!(failed["runs"][0]["run_id"], 3);
        assert_eq!(failed["runs"][0]["return_code"], 111);
        assert_eq!(failed["runs"][0]["status"], "Fail");
        for (index, id) in [(1, 4), (2, 5)] {
            let skipped = &failed["runs"][index];
            assert_eq!(skipped["status"], "Skipped");
            assert_eq!(skipped["run_id"], id);
            assert!(skipped["return_code"].is_null());
            assert_eq!(skipped["output"], "");
        }
        assert_eq!(failed["runs"][2]["command"], "clear");
        assert!(
            failed["runs"][1]["error"]
                .as_str()
                .unwrap()
                .contains("Skipped")
        );

        let last = run(&["display _N + 1"])
            .await?
            .into_typed::<serde_json::Value>()?;
        assert_eq!(last["session_id"], session);
        assert_eq!(last["runs"][0]["run_id"], 6);
        assert_eq!(last["runs"][0]["output"].as_str().unwrap().trim(), "75");

        let large_reply = run(&[r#"quietly {
    forvalues i = 1/700 {
        noisily display _dup(40) "预览"
    }
}"#])
        .await?;
        let transcript = &large_reply.content[0].as_text().unwrap().text;
        assert!(transcript.starts_with(". quietly {\n预览"));
        assert_eq!(transcript.matches(". quietly {").count(), 1);
        assert!(transcript.contains(
            "[Output truncated. Use export_as_log to retrieve the full captured output.]"
        ));
        let large = large_reply.into_typed::<serde_json::Value>()?;
        let preview = large["runs"][0]["output"].as_str().unwrap();
        assert_eq!(large["runs"][0]["run_id"], 7);
        assert_eq!(large["runs"][0]["status"], "Done");
        assert_eq!(large["runs"][0]["output_truncated"], true);
        assert!(!preview.is_empty() && preview.len() <= 64 * 1024);

        let export = || client.call_tool(CallToolRequestParams::new("export_as_log"));
        let (a, b) = tokio::try_join!(export(), export())?;
        let path = a.into_typed::<PathBuf>()?;
        let other = b.into_typed::<PathBuf>()?;
        assert!(path.is_absolute());
        assert_ne!(path, other);
        assert_eq!(
            path.parent().unwrap(),
            dir.path().join(".statamcp/stata-logs").canonicalize()?
        );
        let log = fs::read_to_string(&path)?;
        assert!(log.contains(". sysuse auto, clear"));
        assert!(log.contains(". display no_such_var\n"));
        assert!(log.contains("r(111);"));
        assert!(log.contains(". display _N + 1\n75"));
        assert!(log.contains("closed on:"));
        assert!(!log.contains(". display 123456"));
        assert!(!log.contains("Stata initialization"));
        assert!(!log.contains("[Output truncated."));
        let custom =
            || {
                client.call_tool(CallToolRequestParams::new("export_as_log").with_arguments(
                    serde_json::from_value(json!({"path":"logs/分析.log"})).unwrap(),
                ))
            };
        let explicit = custom().await?.into_typed::<PathBuf>()?;
        assert_eq!(explicit, dir.path().canonicalize()?.join("logs/分析.log"));
        let original = fs::read(&explicit)?;
        assert_eq!(custom().await?.is_error, Some(true));
        assert_eq!(fs::read(explicit)?, original);

        assert_eq!(children(), worker);
        client.cancel().await?;
        assert!(server.wait().await?.success());
        let worker_pid: i32 = worker.trim().parse()?;
        assert_eq!(unsafe { libc::kill(worker_pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );

        let db = rusqlite::Connection::open(database)?;
        let recorded = db
            .prepare("SELECT run_id, status FROM runs WHERE session_id=? ORDER BY run_id")?
            .query_map([session], |row| {
                Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(
            recorded,
            [
                (0, "Done".into()),
                (1, "Done".into()),
                (2, "Done".into()),
                (3, "Fail".into()),
                (4, "Skipped".into()),
                (5, "Skipped".into()),
                (6, "Done".into()),
                (7, "Done".into()),
            ]
        );
        assert!(db.query_row(
            "SELECT closed_at IS NOT NULL FROM workers WHERE session_id=?",
            [session],
            |row| row.get::<_, bool>(0)
        )?);
        let skipped: i64 = db.query_row(
            "SELECT count(*) FROM runs r WHERE session_id=? AND run_id IN (4,5)
             AND previous_failed_run_id=3 AND started_at IS NULL AND finished_at IS NOT NULL
             AND return_code IS NULL AND NOT EXISTS (
                 SELECT 1 FROM outputs o WHERE o.session_id=r.session_id AND o.run_id=r.run_id
             )",
            [session],
            |row| row.get(0),
        )?;
        assert_eq!(skipped, 2);
        // Stata can wrap a line between the two characters of 预览.
        // Compare the complete journal stream, including its continuation prompts.
        let stored: String = db.query_row(
            "SELECT group_concat(content,'') FROM
             (SELECT content FROM outputs WHERE session_id=? AND run_id=7 ORDER BY sequence)",
            [session],
            |row| row.get(0),
        )?;
        assert!(stored.len() > 64 * 1024 && stored.len() > preview.len());
        assert!(log.contains(&stored));
        assert!(fs::read_to_string(other)?.contains(&stored));
        Ok(())
    })
    .await?
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires a licensed Stata installation"]
async fn run_returns_png_blocks_for_only_the_current_runs()
-> Result<(), stata_bridge::execution::ExecutionError> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use resvg::tiny_skia::Pixmap;
    use stata_bridge::GraphStore;

    let home = tempfile::tempdir()?;
    let mut server = isolated(home.path())
        .env(
            "STATA_APP_PATH",
            std::env::var_os("STATA_APP_PATH")
                .unwrap_or_else(|| "/Applications/StataNow/StataMP.app".into()),
        )
        .spawn()?;
    timeout(Duration::from_secs(60), async {
        let client = ().serve((server.stdout.take().unwrap(), server.stdin.take().unwrap())).await?;
        let run = |blocks: &[&str]| {
            client.call_tool(
                CallToolRequestParams::new("run")
                    .with_arguments(serde_json::from_value(json!({"codeblocks":blocks})).unwrap()),
            )
        };
        run(&["sysuse auto, clear"]).await?;
        let reply = run(&[
            "reg mpg price",
            "scatter mpg price, title(Mileage)",
            "display _N",
            "scatter price weight, name(Z)\nscatter mpg weight, name(A)\nerror 459",
            "scatter price mpg",
        ])
        .await?;
        let result = reply.structured_content.as_ref().unwrap();
        let records = result["runs"].as_array().unwrap();
        assert_eq!(records[2]["output"].as_str().unwrap().trim(), "74");
        assert_eq!(records[3]["return_code"], 459);
        assert_eq!(records[4]["run_id"], 6);
        assert_eq!(records[4]["status"], "Skipped");
        for index in [0, 2, 4] {
            assert!(records[index].get("graphs").is_none());
        }
        assert_eq!(reply.content.len(), 7);
        let text = &reply.content[0].as_text().unwrap().text;
        assert_eq!(
            text,
            &format!(
                ". reg mpg price\n{}",
                records[0]["output"].as_str().unwrap()
            )
        );
        assert!(text.contains("Coefficient"));
        assert!(!text.contains(r"\n"));
        assert_eq!(
            reply.content[1].as_text().unwrap().text,
            ". scatter mpg price, title(Mileage)\n"
        );
        assert_eq!(
            reply.content[3].as_text().unwrap().text,
            ". display _N\n74\n"
        );
        let failed = &reply.content[4].as_text().unwrap().text;
        assert_eq!(
            failed
                .lines()
                .filter(|line| line.starts_with(". "))
                .collect::<Vec<_>>(),
            [
                ". scatter price weight, name(Z)",
                ". scatter mpg weight, name(A)",
                ". error 459"
            ]
        );
        assert_eq!(failed.matches("r(459);").count(), 1);
        assert_eq!(records[1]["graphs"][0]["title"], "Mileage");
        let db = GraphStore::open(history_path(home.path()))?;
        let stored = db.list(result["session_id"].as_str().unwrap(), None)?;
        assert_eq!(stored.len(), 3);
        for (i, (block, number, name, index)) in
            [(1, 0, "Graph", 2), (3, 0, "Z", 5), (3, 1, "A", 6)]
                .into_iter()
                .enumerate()
        {
            let graph = &records[block]["graphs"][number];
            assert_eq!(graph["name"], name);
            assert_eq!(graph["graph_id"], stored[i].graph_id);
            assert_eq!(graph["sequence"], number + 1);
            assert_eq!(records[block]["run_id"], stored[i].run_id);
            assert_eq!(graph["content_index"], index);
            let image = reply.content[index].as_image().expect("MCP image");
            assert_eq!(image.mime_type, "image/png");
            let bytes = STANDARD.decode(&image.data)?;
            let png = Pixmap::decode_png(&bytes)?;
            assert_eq!(png.width(), 1200);
            assert_eq!(bytes, db.get(&stored[i].graph_id)?.to_png(1200)?);
        }
        let plain = run(&["display _N + 1"]).await?;
        assert_eq!(plain.content.len(), 1);
        let next = plain.into_typed::<serde_json::Value>()?;
        assert_eq!(next["runs"][0]["run_id"], 7);
        assert!(next["runs"][0].get("graphs").is_none());
        assert_eq!(next["runs"][0]["output"].as_str().unwrap().trim(), "75");
        assert!(!fs::read_dir(home.path())?.flatten().any(|file| matches!(
            file.path().extension().and_then(|x| x.to_str()),
            Some("gph" | "svg" | "png")
        )));
        client.cancel().await?;
        assert!(server.wait().await?.success());
        Ok(())
    })
    .await?
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires a licensed Stata installation"]
async fn ordinary_cancellation_stops_only_the_requested_batch()
-> Result<(), stata_bridge::execution::ExecutionError> {
    use rmcp::{
        model::{
            CallToolRequest, ClientCapabilities, ClientConfig, Implementation, ProtocolVersion,
        },
        service::PeerRequestOptions,
    };

    for capabilities in [
        ClientCapabilities::default(),
        ClientCapabilities::builder().enable_tasks().build(),
    ] {
        let home = tempfile::tempdir()?;
        let mut server = isolated(home.path())
            .env(
                "STATA_APP_PATH",
                std::env::var_os("STATA_APP_PATH")
                    .unwrap_or_else(|| "/Applications/StataNow/StataMP.app".into()),
            )
            .spawn()?;
        let config = ClientConfig::new(capabilities, Implementation::from_build_env())
            .with_protocol_version(ProtocolVersion::V_2025_11_25);
        let client = config
            .serve((server.stdout.take().unwrap(), server.stdin.take().unwrap()))
            .await?;
        let run = |blocks: &[&str]| {
            CallToolRequestParams::new("run")
                .with_arguments(serde_json::from_value(json!({"codeblocks": blocks})).unwrap())
        };
        let submit = |blocks: &[&str]| {
            client.peer().send_cancellable_request(
                CallToolRequest::new(run(blocks)).into(),
                PeerRequestOptions::no_options(),
            )
        };
        let initial = client
            .call_tool(run(&["set obs 1"]))
            .await?
            .structured_content
            .unwrap();
        let db = rusqlite::Connection::open(history_path(home.path()))?;
        let states = || -> rusqlite::Result<Vec<String>> {
            db.prepare("SELECT status FROM runs WHERE run_id >= 2 ORDER BY run_id")?
                .query_map([], |row| row.get(0))?
                .collect()
        };
        // All cancellations happen before either request can become an MCP task.
        timeout(Duration::from_secs(8), async {
            let active = submit(&["sleep 12000", "generate marker = 456"]).await?;
            while states()? != ["Running", "Pending"] {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let queued = submit(&["clear"]).await?;
            while states()?.len() < 3 {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            queued.cancel(None).await?;
            while states()?[2] == "Pending" {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert_eq!(states()?, ["Running", "Pending", "Skipped"]);
            active.cancel(None).await?;
            // One observation and zero variables: neither clear nor generate ran.
            let next = client
                .call_tool(run(&[r#"display _N " " c(k)"#]))
                .await?
                .structured_content
                .unwrap();
            assert_eq!(states()?, ["Interrupt", "Skipped", "Skipped", "Done"]);
            assert_eq!(next["session_id"], initial["session_id"]);
            assert_eq!(next["runs"][0]["output"].as_str().unwrap().trim(), "1 0");
            Ok::<_, stata_bridge::execution::ExecutionError>(())
        })
        .await??;
        client.cancel().await?;
        assert!(server.wait().await?.success());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires licensed Stata and waits for real MCP task thresholds"]
async fn native_tasks_keep_one_worker_and_cancel_only_the_requested_batch()
-> Result<(), stata_bridge::execution::ExecutionError> {
    use rmcp::model::{
        CallToolResponse, CancelTaskParams, ClientCapabilities, ClientConfig, GetTaskParams,
        Implementation, TaskPayload, TaskStatus,
    };

    let home = tempfile::tempdir()?;
    let mut server = isolated(home.path())
        .env(
            "STATA_APP_PATH",
            std::env::var_os("STATA_APP_PATH")
                .unwrap_or_else(|| "/Applications/StataNow/StataMP.app".into()),
        )
        .spawn()?;
    let config = ClientConfig::new(
        ClientCapabilities::builder().enable_tasks().build(),
        Implementation::from_build_env(),
    );
    timeout(Duration::from_secs(80), async {
        let client = config
            .serve((server.stdout.take().unwrap(), server.stdin.take().unwrap()))
            .await?;
        let run = |blocks: &[&str]| {
            client.call_tool_once(
                CallToolRequestParams::new("run")
                    .with_arguments(serde_json::from_value(json!({"codeblocks":blocks})).unwrap()),
            )
        };
        let CallToolResponse::Complete(initial) = run(&["sysuse auto, clear"]).await? else {
            panic!("short run should return immediately");
        };
        let session = initial.structured_content.unwrap()["session_id"].clone();
        let CallToolResponse::Task(created) = run(&["sleep 12000\nscatter mpg price"]).await?
        else {
            panic!("expected a task for a slow single block");
        };
        let task_id = created.task.task_id;
        let completed = loop {
            let task = client
                .peer()
                .get_task(GetTaskParams::new(&task_id))
                .await?
                .task;
            if task.status().is_terminal() {
                break task.payload;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        let TaskPayload::Completed { result } = completed else {
            panic!("expected graph result")
        };
        assert_eq!(result["structuredContent"]["session_id"], session);
        assert_eq!(result["structuredContent"]["runs"][0]["run_id"], 2);
        assert_eq!(result["content"][1]["mimeType"], "image/png");

        let CallToolResponse::Task(active) = run(&["sleep 60000", "display 123456"]).await? else {
            panic!("expected running task")
        };
        let CallToolResponse::Task(queued) = run(&["clear"]).await? else {
            panic!("expected queued task")
        };
        let db = rusqlite::Connection::open(history_path(home.path()))?;
        let states = || -> rusqlite::Result<Vec<(u64, String, String)>> {
            db.prepare("SELECT run_id, command, status FROM runs WHERE run_id>=3 ORDER BY run_id")?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect()
        };
        assert_eq!(
            states()?,
            [
                (3, "sleep 60000".into(), "Running".into()),
                (4, "display 123456".into(), "Pending".into()),
                (5, "clear".into(), "Pending".into()),
            ]
        );
        let export = || client.call_tool(CallToolRequestParams::new("export_as_log"));
        let during = timeout(Duration::from_secs(5), export())
            .await??
            .into_typed::<PathBuf>()?;
        let log = fs::read_to_string(during)?;
        assert!(log.contains("scatter mpg price"));
        assert!(!log.contains("sleep 60000"));
        let dofile = || client.call_tool(CallToolRequestParams::new("export_to_dofile"));
        let script = fs::read_to_string(
            timeout(Duration::from_secs(5), dofile())
                .await??
                .into_typed::<PathBuf>()?,
        )?;
        assert_eq!(
            script,
            "sysuse auto, clear\n\nsleep 12000\nscatter mpg price\n"
        );
        for task in [queued.task, active.task] {
            let id = task.task_id;
            assert_eq!(
                client
                    .peer()
                    .get_task(GetTaskParams::new(&id))
                    .await?
                    .task
                    .status(),
                TaskStatus::Working
            );
            client
                .peer()
                .cancel_task(CancelTaskParams::new(&id))
                .await?;
            loop {
                let status = client
                    .peer()
                    .get_task(GetTaskParams::new(&id))
                    .await?
                    .task
                    .status();
                if status.is_terminal() {
                    assert_eq!(status, TaskStatus::Cancelled);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        let CallToolResponse::Complete(next) = run(&["display _N"]).await? else {
            panic!("session did not resume")
        };
        let result = next.structured_content.unwrap();
        assert_eq!(result["session_id"], session);
        assert_eq!(result["runs"][0]["run_id"], 6);
        assert_eq!(result["runs"][0]["output"].as_str().unwrap().trim(), "74");
        let after = fs::read_to_string(export().await?.into_typed::<PathBuf>()?)?;
        assert!(after.contains(". sleep 60000"));
        assert!(!after.contains(". clear\n"));
        let script = fs::read_to_string(dofile().await?.into_typed::<PathBuf>()?)?;
        assert!(
            script.ends_with(concat!(
                "/* Interrupted r(1)\n* The following command was interrupted.\nsleep 60000\n\n",
                "* The following commands were skipped.\ndisplay 123456\n*/\n\n",
                "/* Skipped\n* This command was not executed.\nclear\n*/\n\n",
                "display _N\n"
            )),
            "{script}"
        );
        client.cancel().await?;
        assert!(server.wait().await?.success());
        assert_eq!(
            states()?,
            [
                (3, "sleep 60000".into(), "Interrupt".into()),
                (4, "display 123456".into(), "Skipped".into()),
                (5, "clear".into(), "Skipped".into()),
                (6, "display _N".into(), "Done".into()),
            ]
        );
        let causes = db
            .prepare(
                "SELECT previous_failed_run_id FROM runs WHERE status='Skipped' ORDER BY run_id",
            )?
            .query_map([], |row| row.get::<_, Option<u64>>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(causes, [Some(3), None]);
        Ok(())
    })
    .await?
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires licensed Stata"]
async fn exported_dofile_replays_only_successful_blocks() -> Result<(), Box<dyn std::error::Error>>
{
    let home = tempfile::tempdir()?;
    let root = home.path().canonicalize()?;
    let mut server = isolated(home.path())
        .env(
            "STATA_APP_PATH",
            std::env::var_os("STATA_APP_PATH")
                .unwrap_or_else(|| "/Applications/StataNow/StataMP.app".into()),
        )
        .spawn()?;
    timeout(Duration::from_secs(60), async {
        let client = ().serve((server.stdout.take().unwrap(), server.stdin.take().unwrap())).await?;
        let run = |blocks: &[&str]| {
            client.call_tool(
                CallToolRequestParams::new("run")
                    .with_arguments(serde_json::from_value(json!({"codeblocks":blocks})).unwrap()),
            )
        };
        let failed = run(&[
            "sysuse auto, clear",
            "reg mpg prices",
            "scatter mpg price",
            "display \"*/\"\nclear\n/* nested */",
        ])
        .await?
        .into_typed::<serde_json::Value>()?;
        assert_eq!(failed["runs"][1]["return_code"], 111);
        let followup = run(&[
            "reg mpg price",
            "quietly {\n generate double twice=price*2\n}",
        ])
        .await?
        .into_typed::<serde_json::Value>()?;
        assert_eq!(followup["runs"][1]["status"], "Done");

        let default = || client.call_tool(CallToolRequestParams::new("export_to_dofile"));
        let (a, b) = tokio::try_join!(default(), default())?;
        let path = a.into_typed::<PathBuf>()?;
        let other = b.into_typed::<PathBuf>()?;
        assert_eq!(path.parent().unwrap(), root.join(".statamcp/do-files"));
        assert_eq!(path.extension().unwrap(), "do");
        assert_ne!(path, other);
        let script = fs::read_to_string(&path)?;
        assert_eq!(fs::read_to_string(other)?, script);
        assert_eq!(
            script,
            concat!(
                "sysuse auto, clear\n\n",
                "/* Error r(111)\n* The following command failed.\nreg mpg prices\n\n",
                "* The following commands were skipped.\nscatter mpg price\n",
                "display \"* /\"\nclear\n/ * nested * /\n*/\n\n",
                "reg mpg price\n\nquietly {\n generate double twice=price*2\n}\n"
            )
        );
        let custom = || {
            client.call_tool(
                CallToolRequestParams::new("export_to_dofile").with_arguments(
                    serde_json::from_value(json!({"path":"analysis/复现.do"})).unwrap(),
                ),
            )
        };
        let selected = custom().await?.into_typed::<PathBuf>()?;
        assert_eq!(selected, root.join("analysis/复现.do"));
        assert_eq!(custom().await?.is_error, Some(true));
        assert_eq!(fs::read_to_string(selected)?, script);
        let replay = run(&[
            "do \"analysis/复现.do\"",
            "assert _N == 74 & twice == price * 2",
        ])
        .await?
        .into_typed::<serde_json::Value>()?;
        assert_eq!(replay["runs"][0]["run_id"], 7);
        assert_eq!(replay["runs"][0]["status"], "Done");
        assert_eq!(replay["runs"][1]["status"], "Done");
        client.cancel().await?;
        assert!(server.wait().await?.success());
        Ok(())
    })
    .await?
}
