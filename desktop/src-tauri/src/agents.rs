use crate::updates::core::agent_command;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use tauri::{AppHandle, Manager};
use tempfile::NamedTempFile;
use toml_edit::{DocumentMut, Item, Table, value};

type Result<T> = std::result::Result<T, &'static str>;
const INVALID: &str = "agentInvalid";
const CONFLICT: &str = "agentConflict";
const WRITE: &str = "agentWrite";
const STALE: &str = "agentChanged";
const SERVER: &str = "stata-mcp";

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Agent {
    Codex,
    Claude,
    Deepseek,
    Cursor,
    Workbuddy,
}

impl Agent {
    fn path(self, home: &Path) -> PathBuf {
        let dir = |key: &str| {
            env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        match self {
            Self::Codex => dir("CODEX_HOME")
                .unwrap_or_else(|| home.join(".codex"))
                .join("config.toml"),
            Self::Claude => dir("CLAUDE_CONFIG_DIR")
                .unwrap_or_else(|| home.to_owned())
                .join(".claude.json"),
            Self::Cursor => home.join(".cursor/mcp.json"),
            Self::Workbuddy => home.join(".workbuddy/mcp.json"),
            Self::Deepseek => dir("DSH_HOME")
                .unwrap_or_else(|| home.join(".dsh"))
                .join("profiles/desktop/cordis.patch.yml"),
        }
    }
}

// Only the launch fields are sent to the webview. Other settings may contain secrets.
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    path: PathBuf,
    revision: String,
    name: String,
    before: Option<String>,
    after: String,
    configured: bool,
    cli: Option<String>,
    diff: String,
}

struct Edit {
    name: String,
    before: Option<String>,
    after: String,
    content: String,
}

fn server_name(has: impl Fn(&str) -> bool) -> Result<&'static str> {
    match (has(SERVER), has("stata")) {
        (true, true) => Err(CONFLICT),
        (false, true) => Ok("stata"),
        _ => Ok(SERVER),
    }
}

fn check_command(command: Option<&str>) -> Result<&str> {
    let command = command.ok_or(CONFLICT)?;
    let name = Path::new(command).file_name().and_then(|p| p.to_str());
    #[cfg(windows)]
    let name = name.map(|n| n.strip_suffix(".exe").unwrap_or(n));
    match name {
        Some("stata-cli" | "stata-mcp" | "uvx") => Ok(command),
        _ => Err(CONFLICT),
    }
}

fn codex(text: &str, command: &str) -> Result<Edit> {
    let mut doc = text.parse::<DocumentMut>().map_err(|_| INVALID)?;
    let servers = doc
        .as_table_mut()
        .entry("mcp_servers")
        .or_insert_with(|| {
            let mut t = Table::new();
            t.set_implicit(true);
            Item::Table(t)
        })
        .as_table_like_mut()
        .ok_or(INVALID)?;
    let name = server_name(|n| servers.contains_key(n))?;
    let exists = servers.contains_key(name);
    if !exists {
        servers.insert(name, Item::Table(Table::new()));
    }
    let table = servers
        .get_mut(name)
        .and_then(Item::as_table_like_mut)
        .ok_or(INVALID)?;
    let show = |cmd: &str, args: &str, disabled: bool| {
        let mut body = format!(
            "[mcp_servers.{name}]\ncommand = {}",
            toml_edit::Value::from(cmd)
        );
        if !args.is_empty() {
            body.push_str(&format!("\nargs = {args}"));
        }
        if disabled {
            body.push_str("\nenabled = false");
        }
        body
    };
    let mut before = None;
    let mut changed = !exists;
    if exists {
        if table.contains_key("url") {
            return Err(CONFLICT);
        }
        let old = check_command(table.get("command").and_then(Item::as_str))?;
        let args = match table.get("args") {
            None => "",
            Some(item) => match item.as_array().ok_or(INVALID)? {
                a if a.is_empty() => "[]",
                a if a.len() == 1
                    && a.get(0).and_then(toml_edit::Value::as_str) == Some("mcp-server") =>
                {
                    r#"["mcp-server"]"#
                }
                _ => "[ … ]",
            },
        };
        let disabled = table.get("enabled").and_then(Item::as_bool) == Some(false);
        before = Some(show(old, args, disabled));
        changed = old != command || (!args.is_empty() && args != "[]") || disabled;
    }
    if changed {
        table.insert("command", value(command));
        table.remove("args");
        if table.contains_key("enabled") {
            table.insert("enabled", value(true));
        }
    }
    let after = show(
        command,
        if table.contains_key("args") { "[]" } else { "" },
        false,
    );
    Ok(Edit {
        name: name.into(),
        before,
        after,
        content: if changed {
            doc.to_string()
        } else {
            text.into()
        },
    })
}

// Replace one JSON member without reformatting unrelated settings or changing large numbers.
fn json_member(text: &str, key: &str, replacement: &str) -> Result<String> {
    let entries: BTreeMap<String, &RawValue> = serde_json::from_str(text).map_err(|_| INVALID)?;
    let mut out = text.to_owned();
    if let Some(entry) = entries.get(key) {
        let pos = entry.get().as_ptr() as usize - text.as_ptr() as usize;
        out.replace_range(pos..pos + entry.get().len(), replacement);
    } else {
        let pos = text
            .trim_end()
            .strip_suffix('}')
            .ok_or(INVALID)?
            .trim_end()
            .len();
        let comma = if entries.is_empty() { "" } else { "," };
        out.insert_str(pos, &format!("{comma}\n  {}: {replacement}\n", json!(key)));
    }
    Ok(out)
}

fn launch_fields(config: &Value) -> Result<Value> {
    let old = check_command(config["command"].as_str())?;
    if !config["url"].is_null()
        || !matches!(config["type"].as_str(), None | Some("stdio"))
        || !matches!(config["transport"].as_str(), None | Some("stdio"))
    {
        return Err(CONFLICT);
    }
    let mut launch = json!({"command":old});
    if let Some(args) = config.get("args") {
        launch["args"] = if *args == json!([]) || *args == json!(["mcp-server"]) {
            args.clone()
        } else {
            json!(["…"])
        };
    }
    Ok(launch)
}

fn json_mcp(agent: Agent, text: &str, command: &str) -> Result<Edit> {
    let input = if text.trim().is_empty() { "{}" } else { text };
    let root: BTreeMap<String, &RawValue> = serde_json::from_str(input).map_err(|_| INVALID)?;
    let section = root.get("mcpServers").map_or("{}", |value| value.get());
    let entries: BTreeMap<String, &RawValue> =
        serde_json::from_str(section).map_err(|_| INVALID)?;
    let name = server_name(|key| entries.contains_key(key))?;
    let mut old = None;
    let mut entry = String::from("{}");
    if let Some(raw) = entries.get(name) {
        entry = raw.get().to_owned();
        let config: Value = serde_json::from_str(&entry).map_err(|_| INVALID)?;
        let mut fields = launch_fields(&config)?;
        if matches!(agent, Agent::Cursor | Agent::Workbuddy) && config["disabled"] == true {
            fields["disabled"] = json!(true);
        }
        old = Some(fields);
    }
    let mut new = json!({"command":command,"args":[]});
    if !matches!(agent, Agent::Cursor) {
        new["type"] = json!("stdio");
    }
    if old.as_ref().is_some_and(|prev| prev["disabled"] == true) {
        new["disabled"] = json!(false);
    }
    let show = |fields: Value| {
        serde_json::to_string_pretty(&json!({"mcpServers":{(name):fields}})).unwrap()
    };
    let changed = old.as_ref().is_none_or(|prev| {
        prev["disabled"] == true
            || prev["command"] != command
            || prev.get("args").is_some_and(|a| *a != json!([]))
    });
    let content = if changed {
        for (k, v) in new.as_object().unwrap() {
            entry = json_member(&entry, k, &v.to_string())?;
        }
        let servers = json_member(section, name, &entry)?;
        json_member(input, "mcpServers", &servers)?
    } else {
        text.into()
    };
    Ok(Edit {
        name: name.into(),
        before: old.map(show),
        after: show(new),
        content,
    })
}

fn plan(agent: Agent, path: &Path, command: &str) -> Result<(Preview, String)> {
    let text = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => fs::read_to_string(path).map_err(|_| "agentRead")?,
        Ok(_) => return Err("agentRead"),
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        Err(_) => return Err("agentRead"),
    };
    let render = |source: &str| match agent {
        Agent::Codex => codex(source, command),
        Agent::Claude | Agent::Cursor | Agent::Workbuddy => json_mcp(agent, source, command),
        Agent::Deepseek => deepseek::edit(source, command),
    };
    let edit = render(&text)?;
    // Refuse to write unless the proposed file parses and is already a fixed point.
    if edit.content != text {
        let verified = render(&edit.content)?;
        if verified.content != edit.content {
            return Err(INVALID);
        }
    }
    let cli = if edit.before.is_none() {
        cli::add_command(agent, command)?
    } else {
        None
    };
    // Diff only the effective launch settings. Never send the full file to the UI.
    let before = edit.before.as_deref().unwrap_or("").trim_end();
    let after = edit.after.trim_end();
    let diff = if cli.is_none() && edit.content != text {
        similar::TextDiff::from_lines(before, after)
            .unified_diff()
            .missing_newline_hint(false)
            .to_string()
    } else {
        String::new()
    };
    let revision =
        Sha256::digest(serde_json::to_vec(&(path, command, &text)).map_err(|_| INVALID)?)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
    Ok((
        Preview {
            path: path.to_owned(),
            revision,
            name: edit.name,
            before: edit.before,
            after: edit.after,
            configured: edit.content == text,
            cli,
            diff,
        },
        edit.content,
    ))
}

fn apply(agent: Agent, path: &Path, command: &str, revision: &str) -> Result<Preview> {
    let (view, content) = plan(agent, path, command)?;
    if view.revision != revision {
        return Err(STALE);
    }
    if view.configured {
        return Ok(view);
    }
    if view.cli.is_some() {
        return Err(CONFLICT);
    }
    let parent = path.parent().ok_or(WRITE)?;
    fs::create_dir_all(parent).map_err(|_| WRITE)?;
    let mut tmp = NamedTempFile::new_in(parent).map_err(|_| WRITE)?;
    tmp.write_all(content.as_bytes()).map_err(|_| WRITE)?;
    tmp.as_file().sync_all().map_err(|_| WRITE)?;
    if plan(agent, path, command)?.0.revision != revision {
        return Err(STALE);
    }
    tmp.persist(path).map_err(|_| WRITE)?;
    Ok(plan(agent, path, command)?.0)
}

fn paths(app: AppHandle, agent: Agent) -> Result<(PathBuf, String)> {
    let home = app.path().home_dir().map_err(|_| "agentRead")?;
    let command = agent_command(app)?
        .into_os_string()
        .into_string()
        .map_err(|_| "coreMissing")?;
    Ok((agent.path(&home), command))
}

#[tauri::command]
pub async fn preview_agent(app: AppHandle, agent: Agent) -> Result<Preview> {
    let (path, command) = paths(app, agent)?;
    tauri::async_runtime::spawn_blocking(move || plan(agent, &path, &command).map(|pair| pair.0))
        .await
        .map_err(|_| "agentRead")?
}

#[tauri::command]
pub async fn apply_agent(app: AppHandle, agent: Agent, revision: String) -> Result<Preview> {
    let (path, command) = paths(app, agent)?;
    tauri::async_runtime::spawn_blocking(move || apply(agent, &path, &command, &revision))
        .await
        .map_err(|_| WRITE)?
}

pub mod cli;
mod deepseek;

#[cfg(test)]
mod tests {
    use super::*;
    const CMD: &str = "/Users/demo/Library/Application Support/Stata Bridge/current/stata-mcp";

    const CLIENTS: [Agent; 5] = [
        Agent::Codex,
        Agent::Claude,
        Agent::Deepseek,
        Agent::Cursor,
        Agent::Workbuddy,
    ];

    #[test]
    fn cursor_and_workbuddy_only_change_the_user_stata_entry() {
        for (agent, file) in [
            (Agent::Cursor, ".cursor/mcp.json"),
            (Agent::Workbuddy, ".workbuddy/mcp.json"),
        ] {
            let home = tempfile::tempdir().unwrap();
            let path = agent.path(home.path());
            assert_eq!(path, home.path().join(file));
            let (preview, fresh) = plan(agent, &path, CMD).unwrap();
            assert!(preview.cli.is_none());
            assert!(preview.diff.contains(CMD));
            let parsed: Value = serde_json::from_str(&fresh).unwrap();
            let entry = &parsed["mcpServers"]["stata-mcp"];
            assert_eq!(entry["command"], CMD);
            assert_eq!(entry["args"], json!([]));
            assert!(!path.exists());

            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let original = r#"{"mcpServers":{"other":{"command":"unrelated"},"stata":{"command":"stata-cli","args":["mcp-server"],"env":{"X":"private"},"disabled":true}},"n":12345678901234567890}"#;
            fs::write(&path, original).unwrap();
            let preview = plan(agent, &path, CMD).unwrap().0;
            assert!(!preview.configured);
            assert!(!preview.diff.contains("private"));
            assert!(!preview.diff.contains("unrelated"));
            assert!(preview.diff.contains("disabled"));
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
            let done = apply(agent, &path, CMD, &preview.revision).unwrap();
            assert!(done.configured);
            let updated = fs::read_to_string(&path).unwrap();
            assert!(updated.contains("12345678901234567890"));
            let parsed: Value = serde_json::from_str(&updated).unwrap();
            let servers = &parsed["mcpServers"];
            assert!(servers.get("stata-mcp").is_none());
            assert_eq!(servers["other"]["command"], "unrelated");
            assert_eq!(servers["stata"]["env"]["X"], "private");
            assert_eq!(servers["stata"]["command"], CMD);
            assert_eq!(servers["stata"]["disabled"], false);
            assert_eq!(servers["stata"]["args"], json!([]));

            for conflict in [
                r#"{"mcpServers":{"stata":{"url":"https://example.org"}}}"#,
                r#"{"mcpServers":{"stata":{},"stata-mcp":{}}}"#,
            ] {
                fs::write(&path, conflict).unwrap();
                assert_eq!(plan(agent, &path, CMD).unwrap_err(), CONFLICT);
                assert_eq!(fs::read_to_string(&path).unwrap(), conflict);
            }
        }
    }

    #[test]
    fn dry_run_apply_and_repeat() {
        for agent in CLIENTS {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("missing/config");
            let preview = plan(agent, &path, CMD).unwrap().0;
            assert!(!path.parent().unwrap().exists());
            assert!(preview.after.contains(CMD));
            assert!(preview.before.is_none());
            if preview.cli.is_some() {
                assert_eq!(
                    apply(agent, &path, CMD, &preview.revision).unwrap_err(),
                    CONFLICT
                );
                assert!(!path.exists());
                continue;
            }
            let done = apply(agent, &path, CMD, &preview.revision).unwrap();
            assert!(done.configured);
            let file = fs::read(&path).unwrap();
            assert!(apply(agent, &path, CMD, &done.revision).unwrap().configured);
            assert_eq!(file, fs::read(&path).unwrap());
            assert_eq!(fs::read_to_string(path).unwrap().matches(CMD).count(), 1);
        }
    }

    #[test]
    fn stale_or_invalid_configs_are_never_overwritten() {
        for agent in CLIENTS {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config");
            let preview = plan(agent, &path, CMD).unwrap().0;
            fs::write(&path, "  \n").unwrap();
            assert_eq!(
                apply(agent, &path, CMD, &preview.revision).unwrap_err(),
                STALE
            );
            fs::write(&path, "[broken").unwrap();
            assert!(plan(agent, &path, CMD).is_err());
            assert_eq!(fs::read_to_string(path).unwrap(), "[broken");
        }
    }

    #[test]
    fn preserves_options_and_hides_unrelated_data() {
        let codex_text = "# Keep me\n[mcp_servers.stata]\ncommand='stata-cli'\nargs=['mcp-server']\nenabled=false\nstartup_timeout_sec=90\n[mcp_servers.stata.env]\nX='secret'\n";
        let edit = codex(codex_text, CMD).unwrap();
        assert!(edit.content.contains("# Keep me"));
        let parsed = edit.content.parse::<DocumentMut>().unwrap();
        let row = &parsed["mcp_servers"]["stata"];
        assert_eq!(row["command"].as_str(), Some(CMD));
        assert_eq!(row["enabled"].as_bool(), Some(true));
        assert_eq!(row["env"]["X"].as_str(), Some("secret"));
        assert_eq!(row["startup_timeout_sec"].as_integer(), Some(90));
        assert!(!edit.before.unwrap().contains("secret"));
        assert!(!edit.after.contains("secret"));
        let original = r#"{"unrelated":[ 12345678901234567890 ],"mcpServers":{"other":{"command":"something"},"stata":{"command":"stata-cli","args":["mcp-server"],"env":{"X":"secret"}}}}"#;
        let edit = json_mcp(Agent::Claude, original, CMD).unwrap();
        assert!(
            edit.content
                .starts_with(r#"{"unrelated":[ 12345678901234567890 ]"#)
        );
        let parsed: Value = serde_json::from_str(&edit.content).unwrap();
        assert_eq!(parsed["mcpServers"]["other"]["command"], "something");
        assert_eq!(parsed["mcpServers"]["stata"]["env"]["X"], "secret");
        assert!(!edit.before.unwrap().contains("secret"));
        assert!(!edit.after.contains("secret"));
        assert!(
            json_mcp(
                Agent::Claude,
                r#"{"mcpServers":{"stata":{"url":"https://example.org"}}}"#,
                CMD
            )
            .is_err()
        );
        assert!(codex("[mcp_servers.stata]\ncommand='other'", CMD).is_err());
    }

    #[test]
    fn harness_starts_with_the_default_commented_empty_list() {
        let edit = deepseek::edit("# Header\n# More help\n[]\n", CMD).unwrap();
        assert!(edit.content.starts_with("# Header\n# More help\n"));
        assert_eq!(
            deepseek::edit(&edit.content, CMD).unwrap().content,
            edit.content
        );
    }

    #[test]
    fn harness_resolves_existing_overrides_and_does_not_add_a_second_server() {
        let input = r#"# a user preference
- id: theme
  config: { mode: dark }
- insert:
    - id: mcp-server-stata
      name: "@deepseek-ai/dsh-mcp-manager/server"
      config:
        serverName: stata
        transport: stdio
        command: /debug/stata-cli
- id: mcp-server-stata
  disabled: false
  config:
    serverName: stata
    transport: stdio
    command: /release/stata-cli
    args: [mcp-server]
    env: { TOKEN: secret }
"#;
        let edit = deepseek::edit(input, CMD).unwrap();
        assert_eq!(edit.name, "stata");
        let before = edit.before.unwrap();
        assert!(before.contains("/release/stata-cli"));
        assert!(!before.contains("secret"));
        assert!(!edit.after.contains("secret"));
        assert!(edit.content.starts_with(input));
        assert_eq!(edit.content.matches("insert:").count(), 1);
        assert_eq!(
            deepseek::edit(&edit.content, CMD).unwrap().content,
            edit.content
        );
    }

    #[test]
    #[ignore = "read-only previews against real local config files"]
    fn preview_local_files() {
        for agent in [Agent::Codex, Agent::Claude, Agent::Deepseek] {
            let path = agent.path(&std::env::home_dir().unwrap());
            let original = fs::read(&path).ok();
            let (view, content) = plan(agent, &path, CMD).unwrap();
            assert_eq!(fs::read(&path).ok(), original);
            let copy = tempfile::tempdir().unwrap();
            let test_path = copy.path().join("test");
            fs::write(&test_path, content).unwrap();
            assert!(plan(agent, &test_path, CMD).unwrap().0.configured);
            println!(
                "{}: {} ({})",
                path.display(),
                view.name,
                if view.before.is_some() {
                    "replace"
                } else {
                    "add"
                }
            );
        }
    }
}
