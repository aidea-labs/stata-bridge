use super::{Agent, CONFLICT, Preview, Result, SERVER, STALE, paths, plan};
use crate::settings::is_executable;
use serde::Serialize;
use std::{
    env,
    io::{self, BufRead, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, ipc::Channel};

const MISSING: &str = "agentMissing";
const FAILED: &str = "agentFailed";
const LIMIT: u64 = 32 * 1024;
static RUNNING: Mutex<()> = Mutex::new(());

fn tool(agent: Agent) -> Option<&'static str> {
    match agent {
        Agent::Codex => Some("codex"),
        Agent::Claude => Some("claude"),
        Agent::Deepseek | Agent::Cursor | Agent::Workbuddy => None,
    }
}

fn args(agent: Agent, command: &str) -> Vec<&str> {
    let mut args = vec!["mcp", "add"];
    if matches!(agent, Agent::Claude) {
        args.extend(["--scope", "user"]);
    }
    args.extend([SERVER, "--", command]);
    args
}

pub(super) fn add_command(agent: Agent, command: &str) -> Result<Option<String>> {
    let Some(name) = tool(agent) else {
        return Ok(None);
    };
    #[cfg(windows)]
    {
        let path = format!("'{}'", command.replace('\'', "''"));
        Ok(Some(format!("{name} {}", args(agent, &path).join(" "))))
    }
    #[cfg(unix)]
    shlex::try_join(std::iter::once(name).chain(args(agent, command)))
        .map(Some)
        .map_err(|_| CONFLICT)
}

// Finder launches apps without shell startup files, so also try common CLI locations.
fn locate(agent: Agent, home: &Path) -> Result<PathBuf> {
    let name = tool(agent).ok_or(CONFLICT)?;
    let mut dirs: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .collect();
    #[cfg(windows)]
    {
        dirs.push(home.join(".local/bin"));
        if let Some(appdata) = env::var_os("APPDATA") {
            dirs.push(PathBuf::from(appdata).join("npm"));
        }
        for dir in dirs.iter().filter(|d| d.is_absolute()) {
            let exe = dir.join(name).with_extension("exe");
            if is_executable(&exe) {
                return Ok(exe);
            }
            // Resolve npm's JS entry directly, keeping free-form arguments out of cmd.exe.
            let entry = dir.join("node_modules").join(match agent {
                Agent::Codex => "@openai/codex/bin/codex.js",
                Agent::Claude => "@anthropic-ai/claude-code/cli.js",
                Agent::Deepseek | Agent::Cursor | Agent::Workbuddy => return Err(CONFLICT),
            });
            if dir.join(name).with_extension("cmd").is_file() && entry.is_file() {
                return Ok(entry);
            }
        }
        Err(MISSING)
    }
    #[cfg(unix)]
    {
        dirs.extend([
            home.join(".local/bin"),
            "/opt/homebrew/bin".into(),
            "/usr/local/bin".into(),
            home.join(".npm-global/bin"),
            home.join(".volta/bin"),
        ]);
        if let Ok(versions) = home.join(".nvm/versions/node").read_dir() {
            let mut bins: Vec<_> = versions.flatten().map(|d| d.path().join("bin")).collect();
            bins.sort();
            dirs.extend(bins.into_iter().rev());
        }
        dirs.into_iter()
            .map(|dir| dir.join(name))
            .find(|path| is_executable(path))
            .ok_or(MISSING)
    }
}

#[cfg(windows)]
fn windows_launcher(exe: &Path) -> Result<(PathBuf, Vec<&str>)> {
    if exe.extension().is_some_and(|ext| ext == "js") {
        let node = env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("node.exe"))
            .find(|p| p.is_file())
            .ok_or(MISSING)?;
        Ok((node, vec![exe.to_str().ok_or(MISSING)?]))
    } else {
        Ok((exe.into(), vec![]))
    }
}

fn client(exe: &Path, home: &Path) -> Result<Command> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let (program, args) = windows_launcher(exe)?;
        let mut cmd = Command::new(program);
        cmd.args(args).creation_flags(0x08000000); // CREATE_NO_WINDOW
        cmd
    };
    #[cfg(unix)]
    let mut cmd = Command::new(exe);
    let path = env::var_os("PATH").unwrap_or_default();
    let dirs = exe
        .parent()
        .into_iter()
        .map(Path::to_owned)
        .chain(env::split_paths(&path).filter(|dir| dir.is_absolute()));
    cmd.current_dir(home)
        .env("PATH", env::join_paths(dirs).map_err(|_| FAILED)?)
        .env("NO_COLOR", "1");
    Ok(cmd)
}

fn safe_line(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    if [
        "authorization",
        "bearer ",
        "password",
        "secret",
        "api_key",
        "api-key",
        "token",
        "sk-",
        "ghp_",
        "private key",
    ]
    .iter()
    .any(|key| lower.contains(key))
    {
        return "[redacted]".into();
    }
    line.chars().filter(|ch| !ch.is_control()).collect()
}

fn run(mut cmd: Command, timeout: Duration, mut send: impl FnMut(String)) -> Result<i32> {
    let (reader, writer) = io::pipe().map_err(|_| FAILED)?;
    cmd.stdin(Stdio::null())
        .stderr(writer.try_clone().map_err(|_| FAILED)?)
        .stdout(writer);
    let mut child = cmd.spawn().map_err(|_| FAILED)?;
    drop(cmd);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut input = io::BufReader::new(reader);
        {
            let lines = (&mut input).take(LIMIT).lines();
            for line in lines.map_while(std::result::Result::ok) {
                if tx.send(safe_line(&line)).is_err() {
                    break;
                }
            }
        }
        let _ = io::copy(&mut input, &mut io::sink());
    });
    let started = Instant::now();
    loop {
        while let Ok(line) = rx.try_recv() {
            send(line);
        }
        if let Some(status) = child.try_wait().map_err(|_| FAILED)? {
            while let Ok(line) = rx.recv_timeout(Duration::from_millis(200)) {
                send(line);
            }
            return Ok(status.code().unwrap_or(-1));
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err("agentTimeout");
        }
        thread::sleep(Duration::from_millis(35));
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    exit_code: i32,
    preview: Option<Preview>,
}

fn install(
    agent: Agent,
    path: &Path,
    command: &str,
    revision: &str,
    mut cmd: Command,
    send: impl FnMut(String),
) -> Result<Outcome> {
    let _guard = RUNNING.try_lock().map_err(|_| "agentBusy")?;
    let (view, _) = plan(agent, path, command)?;
    if view.revision != revision {
        return Err(STALE);
    }
    if view.cli.is_none() || view.configured {
        return Err(CONFLICT);
    }
    cmd.args(args(agent, command));
    let code = run(cmd, Duration::from_secs(60), send)?;
    let preview = if code == 0 {
        let updated = plan(agent, path, command)?.0;
        if !updated.configured {
            return Err("agentNotVerified");
        }
        Some(updated)
    } else {
        None
    };
    Ok(Outcome {
        exit_code: code,
        preview,
    })
}

#[tauri::command]
pub async fn run_agent(
    app: AppHandle,
    agent: Agent,
    revision: String,
    output: Channel<String>,
) -> Result<Outcome> {
    let home = app.path().home_dir().map_err(|_| MISSING)?;
    let (path, command) = paths(app, agent)?;
    tauri::async_runtime::spawn_blocking(move || {
        let cmd = client(&locate(agent, &home)?, &home)?;
        install(agent, &path, &command, &revision, cmd, |line| {
            let _ = output.send(line);
        })
    })
    .await
    .map_err(|_| FAILED)?
}

// A separate, user-confirmed interactive session. No shell is used for MCP installation.
#[tauri::command]
pub async fn open_agent_help(app: AppHandle, agent: Agent, prompt: String) -> Result<()> {
    if prompt.len() > 8192
        || prompt.trim().is_empty()
        || prompt.trim_start().starts_with('-')
        || prompt.contains('\0')
    {
        return Err(FAILED);
    }
    let home = app.path().home_dir().map_err(|_| MISSING)?;
    let exe = locate(agent, &home)?;
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        let opened = {
            let (program, mut args) = windows_launcher(&exe)?;
            args.push(&prompt);
            crate::terminal::open_windows(&home, &program, &args, None)
        };
        #[cfg(unix)]
        let opened = crate::terminal::open(&home, &[exe.to_str().ok_or(MISSING)?, &prompt]);
        opened.map_err(|_| "agentTerminal")
    })
    .await
    .map_err(|_| FAILED)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const MCP: &str = "/Users/test/Library/Application Support/core/current/stata-mcp";

    #[test]
    fn cli_uses_separate_arguments_and_user_scope() {
        for agent in [Agent::Codex, Agent::Claude] {
            let cmd = add_command(agent, MCP).unwrap().unwrap();
            let words = shlex::split(&cmd).unwrap();
            assert_eq!(words[0], tool(agent).unwrap());
            assert_eq!(&words[1..], args(agent, MCP));
            assert_eq!(words.last().unwrap(), MCP);
        }
        assert_eq!(
            args(Agent::Claude, MCP),
            ["mcp", "add", "--scope", "user", "stata-mcp", "--", MCP]
        );
        assert!(add_command(Agent::Deepseek, MCP).unwrap().is_none());
    }

    #[cfg(windows)]
    #[test]
    fn preview_quotes_windows_paths_for_powershell() {
        let path = r"C:\Users\O'Brian\我的 应用\stata-mcp.exe";
        assert_eq!(
            add_command(Agent::Codex, path).unwrap().unwrap(),
            r"codex mcp add stata-mcp -- 'C:\Users\O''Brian\我的 应用\stata-mcp.exe'"
        );
    }

    #[cfg(unix)]
    #[test]
    fn logs_both_streams_and_failure_without_secrets() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "echo starting; echo 'API_KEY=not-for-sharing' >&2; echo failed >&2; exit 7",
        ]);
        let mut lines = Vec::new();
        assert_eq!(
            run(cmd, Duration::from_secs(3), |line| lines.push(line)).unwrap(),
            7
        );
        assert_eq!(lines, ["starting", "[redacted]", "failed"]);
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("2");
        assert_eq!(
            run(cmd, Duration::from_millis(50), |_| {}),
            Err("agentTimeout")
        );
    }

    #[test]
    fn effective_diff_omits_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cordis.patch.yml");
        fs::write(
            &path,
            r#"- insert:
    - id: mcp-server-stata
      name: "@deepseek-ai/dsh-mcp-manager/server"
      config:
        serverName: stata
        transport: stdio
        command: /old/stata-cli
        args: [mcp-server]
        env: { EXAMPLE: secret }
"#,
        )
        .unwrap();
        let (preview, _) = plan(Agent::Deepseek, &path, MCP).unwrap();
        assert!(
            preview
                .diff
                .lines()
                .any(|l| l.starts_with('-') && l.contains("/old/stata-cli"))
        );
        assert!(
            preview
                .diff
                .lines()
                .any(|l| l.starts_with('+') && l.contains(MCP))
        );
        assert!(!preview.diff.contains("secret"));
        assert!(preview.cli.is_none());
    }

    #[test]
    #[ignore = "requires local Codex and Claude CLIs and temporary config directories"]
    fn real_clients_in_isolation() {
        for agent in [Agent::Codex, Agent::Claude] {
            let exe = locate(agent, &env::home_dir().unwrap()).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path();
            let path = home.join(match agent {
                Agent::Codex => "config.toml",
                _ => ".claude.json",
            });
            let start = plan(agent, &path, MCP).unwrap().0;
            let make_cmd = || {
                let mut cmd = client(&exe, home).unwrap();
                cmd.env("HOME", home)
                    .env("CODEX_HOME", home)
                    .env("CLAUDE_CONFIG_DIR", home)
                    .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
                cmd
            };
            let mut messages = vec![];
            let outcome = install(agent, &path, MCP, &start.revision, make_cmd(), |s| {
                messages.push(s)
            })
            .unwrap();
            assert_eq!(outcome.exit_code, 0, "{messages:?}");
            let preview = outcome.preview.unwrap();
            assert!(preview.configured && preview.cli.is_none());
            println!(
                "{}: verified, {} output lines",
                tool(agent).unwrap(),
                messages.len()
            );
            assert!(matches!(
                install(agent, &path, MCP, &start.revision, make_cmd(), |_| {}),
                Err(STALE)
            ));
            let changed = plan(agent, &path, "/new/stata-mcp").unwrap().0;
            assert!(changed.cli.is_none() && !changed.configured);
            assert!(matches!(
                install(
                    agent,
                    &path,
                    "/new/stata-mcp",
                    &changed.revision,
                    make_cmd(),
                    |_| {}
                ),
                Err(CONFLICT)
            ));
            assert!(
                super::super::apply(agent, &path, "/new/stata-mcp", &changed.revision)
                    .unwrap()
                    .configured
            );
        }
    }
}
