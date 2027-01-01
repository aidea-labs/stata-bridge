use super::{CONFLICT, Edit, INVALID, Result, SERVER, launch_fields};
use serde_json::{Value, json};
use yaml_serde::Value as Yaml;

const PLUGIN: &str = "@deepseek-ai/dsh-mcp-manager/server";

struct Row {
    id: String,
    name: String,
    config: Value,
    disabled: bool,
}

// Harness applies inserts and subsequent id overrides in order. Each config override
// replaces the whole config, so carry over env, cwd and timeout settings.
fn find(rows: &[Yaml]) -> Result<Option<Row>> {
    let mut selected: Option<Row> = None;
    for row in rows {
        if !row.is_mapping() {
            return Err(INVALID);
        }
        if let Some(insert) = row.get("insert") {
            for entry in insert.as_sequence().ok_or(INVALID)? {
                let name = entry["config"]["serverName"].as_str();
                let id = entry["id"].as_str();
                if matches!(name, Some("stata" | "stata-mcp"))
                    && entry["name"].as_str() == Some(PLUGIN)
                {
                    if selected.is_some() {
                        return Err(CONFLICT);
                    }
                    selected = Some(Row {
                        id: id.ok_or(CONFLICT)?.into(),
                        name: name.unwrap().into(),
                        config: serde_json::to_value(&entry["config"]).map_err(|_| INVALID)?,
                        disabled: entry["disabled"].as_bool().unwrap_or(false),
                    });
                } else if matches!(id, Some("mcp-server-stata" | "mcp-server-stata-mcp")) {
                    return Err(CONFLICT);
                }
            }
        } else if let Some(id) = row["id"].as_str() {
            if let Some(current) = selected.as_mut().filter(|entry| entry.id == id) {
                if row["name"].as_str().is_some_and(|s| s != PLUGIN) {
                    return Err(CONFLICT);
                }
                if let Some(config) = row.get("config") {
                    current.config = serde_json::to_value(config).map_err(|_| INVALID)?;
                    if current.config["serverName"] != current.name {
                        return Err(CONFLICT);
                    }
                }
                if let Some(disabled) = row.get("disabled") {
                    current.disabled = disabled.as_bool().ok_or(INVALID)?;
                }
            } else if matches!(id, "mcp-server-stata" | "mcp-server-stata-mcp")
                || row["config"]["servers"].get("stata").is_some()
                || row["config"]["servers"].get(SERVER).is_some()
            {
                return Err(CONFLICT);
            }
        }
    }
    Ok(selected)
}

pub(super) fn edit(text: &str, command: &str) -> Result<Edit> {
    let parsed: Yaml = yaml_serde::from_str(text).map_err(|_| INVALID)?;
    let rows = match &parsed {
        Yaml::Null => &[][..],
        Yaml::Sequence(seq) => seq.as_slice(),
        _ => return Err(INVALID),
    };
    let existing = find(rows)?;
    let name = existing
        .as_ref()
        .map_or(SERVER, |row| &row.name)
        .to_string();
    let id = existing
        .as_ref()
        .map_or_else(|| format!("mcp-server-{name}"), |row| row.id.clone());
    let mut config = json!({"serverName":name,"transport":"stdio","command":command,"args":[]});
    let mut before = None;
    let mut changed = true;
    let mut effective = existing
        .as_ref()
        .map_or_else(|| json!({}), |row| row.config.clone());
    if let Some(old) = &existing {
        let mut previous = launch_fields(&old.config)?;
        changed = old.disabled
            || previous["command"] != command
            || previous.get("args").is_some_and(|args| *args != json!([]))
            || old.config["transport"] != "stdio";
        previous["serverName"] = json!(name);
        previous["transport"] = old.config["transport"].clone();
        before = Some(
            yaml_serde::to_string(&json!([{"id":id,"disabled":old.disabled,"config":previous}]))
                .map_err(|_| INVALID)?,
        );
    }
    let patch = |fields: Value| {
        if existing.is_some() {
            json!([{"id":id,"disabled":false,"config":fields}])
        } else {
            json!([{"insert":[{"id":id,"name":PLUGIN,"config":fields}]}])
        }
    };
    let after = yaml_serde::to_string(&patch(config.clone())).map_err(|_| INVALID)?;
    let mut content = text.to_owned();
    if changed {
        effective
            .as_object_mut()
            .ok_or(INVALID)?
            .append(config.as_object_mut().unwrap());
        let addition = yaml_serde::to_string(&patch(effective.clone())).map_err(|_| INVALID)?;
        // Fresh Harness profiles start with a commented header and an empty list.
        if rows.is_empty() {
            content = text
                .split_inclusive('\n')
                .filter(|line| line.trim() != "[]")
                .collect();
        }
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str(&addition);
        let verified: Vec<Yaml> = yaml_serde::from_str(&content).map_err(|_| INVALID)?;
        let installed = find(&verified)?.ok_or(INVALID)?;
        if installed.disabled || installed.config != effective {
            return Err(INVALID);
        }
    }
    Ok(Edit {
        name,
        before,
        after,
        content,
    })
}
