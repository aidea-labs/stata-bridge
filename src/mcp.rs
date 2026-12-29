use std::{
    collections::BTreeMap,
    env, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rmcp::{
    Json, ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{Icon, ImageContent, Implementation, JsonObject, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
    transport::stdio,
};
use serde::{Deserialize, Serialize};
use stata_bridge::{
    StataError, StataSession, StataWorkerConfig,
    config::StataBridgeConfig,
    discovery::{DiscoveryTrait, StataDiscovery, StataInstallation},
    help::HelpCatalog,
};

#[derive(Clone)]
struct StataMcp {
    installation: StataInstallation,
    // StataSession owns the worker. Start with None until Stata is needed.
    session: Arc<Mutex<Option<StataSession>>>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct RunCodeblocksArgs {
    codeblocks: Vec<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct HelpArgs {
    /// A Stata command, abbreviation, or help topic.
    command: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ExportArgs {
    /// Defaults to .statamcp/do-files/YYYY-MM-DD_HH-MM-SS.do for do-files
    /// or .statamcp/stata-logs/YYYY-MM-DD_HH-MM-SS.log for logs under the working directory.
    path: Option<PathBuf>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SnapshotArgs {
    /// Local path to the worker snapshot.
    path: PathBuf,
}

#[allow(dead_code)]
#[derive(Serialize, schemars::JsonSchema)]
enum RunStatus {
    Pending,
    Running,
    Done,
    /// The block failed or was skipped after an earlier failure in this batch.
    Fail,
    Interrupt,
}

#[allow(dead_code)]
#[derive(Serialize, schemars::JsonSchema)]
#[serde(untagged)]
enum RunOutput {
    Text(String),
    Image(ImageContent),
}

#[derive(Serialize, schemars::JsonSchema)]
struct RunRecord {
    command: String,
    status: RunStatus,
    result: Option<RunOutput>,
}

// Internal functions, not MCP tools.
impl StataMcp {
    fn new() -> io::Result<Self> {
        Ok(Self {
            installation: Self::select_stata()?,
            session: Arc::default(),
        })
    }

    fn select_stata() -> io::Result<StataInstallation> {
        let usable = |stata: &StataInstallation| {
            stata
                .executable
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                && stata.library.as_ref().is_some_and(|lib| lib.is_file())
        };
        let from_path = |path: &Path, source: &str| {
            StataDiscovery
                .discover_from_path(path)
                .filter(usable)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!(
                            "No usable Stata executable and library at {} ({source})",
                            path.display()
                        ),
                    )
                })
        };

        if let Some(path) = env::var_os("STATA_APP_PATH") {
            return from_path(Path::new(&path), "STATA_APP_PATH");
        }
        if let Some(path) = StataBridgeConfig::get_stata_path()? {
            return from_path(
                &path,
                "stata-cli config; run stata-cli discovery use or stata-cli config reset",
            );
        }

        let mut installations = StataDiscovery.discover();
        installations.retain(usable);
        let selected = StataDiscovery.auto_select_installation(&installations)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound,
                "No usable Stata installation found. Set STATA_APP_PATH or run stata-cli discovery use."))?;

        // Discovery can take time. Respect a selection saved while it was running.
        if let Err(err) = StataBridgeConfig::get_stata_path().and_then(|path| {
            if path.is_none() {
                StataBridgeConfig::set_stata_path(selected.entry_path.clone())?;
            }
            Ok(())
        }) {
            eprintln!("Could not save the Stata path for future launches: {err}");
        }
        Ok(selected)
    }

    fn start_worker(&self) -> Result<StataSession, StataError> {
        let executable = env::current_exe()
            .map_err(|e| StataError::WorkerStart(e.into()))?
            .with_file_name("stata-worker");
        if !executable.is_file() {
            return Err(StataError::WorkerStart(
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "Missing {}. Install stata-worker alongside stata-mcp.",
                        executable.display()
                    ),
                )
                .into(),
            ));
        }

        StataSession::spawn(
            &StataWorkerConfig::new(executable, self.installation.clone()),
            Default::default(),
        )
    }

    fn finish_worker(&self) -> Result<(), StataError> {
        let session = self.session.lock().map_err(|_| StataError::Closed)?.take();
        if let Some(mut session) = session {
            session.shutdown()?;
        }
        Ok(())
    }

    async fn with_session<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut StataSession) -> Result<T, StataError> + Send + 'static,
    ) -> Result<T, String> {
        let mcp = self.clone();
        // Keep blocking Stata calls off the MCP event loop. Only one caller can initialize.
        tokio::task::spawn_blocking(move || {
            let mut slot = mcp.session.lock().map_err(|_| StataError::Closed)?;
            let active = match &mut *slot {
                Some(active) => active,
                None => slot.insert(mcp.start_worker()?),
            };
            action(active)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
    }
}

#[tool_router]
impl StataMcp {
    #[tool(description = "Run Stata code blocks in order. Not implemented yet.")]
    async fn run_codeblocks(
        &self,
        Parameters(RunCodeblocksArgs {
            codeblocks: _codeblocks,
        }): Parameters<RunCodeblocksArgs>,
    ) -> Json<BTreeMap<u64, RunRecord>> {
        todo!(
            "Start the worker on demand, assign increasing run IDs per command, report each completed command and return all records keyed by run ID"
        )
    }

    #[tool(description = "Return observation and variable counts for the current Stata dataset.")]
    async fn inspect_data(&self) -> Result<Json<JsonObject>, String> {
        let result = self
            .with_session(|session| session.execute(r#"display %21.0f c(N) " " %21.0f c(k)"#))
            .await?;
        if result.return_code != 0 {
            return Err(format!(
                "Stata r({}): {}",
                result.return_code, result.output
            ));
        }
        let mut counts = result.output.split_whitespace();
        let mut summary = JsonObject::new();
        for key in ["observations", "variables"] {
            let count = counts
                .next()
                .and_then(|n| n.parse::<u64>().ok())
                .ok_or_else(|| format!("Unexpected Stata output: {}", result.output))?;
            summary.insert(key.into(), count.into());
        }
        Ok(Json(summary))
    }

    #[tool(description = "Read local Stata help for a command or topic as plain text.")]
    async fn help(
        &self,
        Parameters(HelpArgs { command }): Parameters<HelpArgs>,
    ) -> Result<String, String> {
        let installation = self.installation.clone();
        tokio::task::spawn_blocking(move || {
            HelpCatalog::from_installation(&installation).lookup(&command)
        })
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| err.to_string())
    }

    #[tool(
        description = "Export commands to a do-file. Default: .statamcp/do-files/YYYY-MM-DD_HH-MM-SS.do. Not implemented yet."
    )]
    fn export_to_dofile(
        &self,
        Parameters(ExportArgs { path: _path }): Parameters<ExportArgs>,
    ) -> Json<PathBuf> {
        todo!("Write the command history to the supplied path or a timestamped do-file")
    }

    #[tool(
        description = "Export commands and output to a log. Default: .statamcp/stata-logs/YYYY-MM-DD_HH-MM-SS.log. Not implemented yet."
    )]
    fn export_as_log(
        &self,
        Parameters(ExportArgs { path: _path }): Parameters<ExportArgs>,
    ) -> Json<PathBuf> {
        todo!("Write commands and output to the supplied path or a timestamped log file")
    }

    #[tool(description = "Save an idle worker's process state. Not implemented yet.")]
    fn worker_snapshot_save(
        &self,
        Parameters(SnapshotArgs { path: _path }): Parameters<SnapshotArgs>,
    ) -> Result<(), String> {
        // TODO: Save an idle worker's process state.
        Err("Worker snapshot saving is not implemented yet.".into())
    }

    #[tool(
        description = "Restore a worker snapshot without replaying commands. Not implemented yet."
    )]
    fn worker_snapshot_reload(
        &self,
        Parameters(SnapshotArgs { path: _path }): Parameters<SnapshotArgs>,
    ) -> Result<(), String> {
        // TODO: Restore the worker without replaying commands.
        Err("Worker snapshot reloading is not implemented yet.".into())
    }
}

#[tool_handler]
impl ServerHandler for StataMcp {
    fn get_info(&self) -> ServerConfig {
        let logo = STANDARD.encode(include_bytes!("../assets/logo.svg"));
        let icons = vec![
            Icon::new(format!("data:image/svg+xml;base64,{logo}"))
                .with_mime_type("image/svg+xml")
                .with_sizes(vec!["512x512".to_string()]),
        ];

        let server_info = Implementation::new("stata-mcp", env!("CARGO_PKG_VERSION"))
            .with_website_url("https://aidea-labs.com/open/projects/mcp-for-stata")
            .with_icons(icons);

        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(server_info)
            .with_instructions("This is Stata-MCP Server.")
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // stdout is reserved for MCP messages. Send diagnostics to stderr.
    let mcp = StataMcp::new()?;
    let server = mcp.clone().serve(stdio()).await?;
    let result = server.waiting().await;
    mcp.finish_worker()?;
    result?;
    Ok(())
}
