use std::{
    env, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use crate::{
    GraphStore, StataError, StataWorkerConfig,
    config::StataBridgeConfig,
    discovery::{DiscoveryTrait, StataDiscovery, StataInstallation},
    execution::{
        ExecutionError, ExportFormat, RunFailure, RunHistory, RunInterrupt, RunOptions, RunSession,
        RunStatus, SubmittedBatch, command_transcript,
    },
    help::HelpCatalog,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use directories::BaseDirs;
use rmcp::{
    ErrorData, Json, RoleServer, ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{
        CallToolResponse, CallToolResult, CancelTaskParams, ContentBlock, CreateTaskResult,
        GetTaskParams, GetTaskResult, Icon, Implementation, JsonObject, ServerCapabilities,
        ServerConfig, UpdateTaskParams,
    },
    schemars,
    service::RequestContext,
    task_manager::{TaskExit, TaskManager, TaskOptions},
    tool, tool_handler, tool_router,
    transport::stdio,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

#[derive(Clone)]
struct StataMcp {
    installation: StataInstallation,
    session: Arc<Mutex<Option<RunSession>>>,
    admission: Arc<Mutex<()>>,
    history: Arc<OnceLock<RunHistory>>,
    interrupt: RunInterrupt,
    tasks: TaskManager,
}

const HELP_WAIT: Duration = Duration::from_secs(10);

fn run_wait(blocks: usize) -> Duration {
    Duration::from_secs((blocks as u64).saturating_mul(10).min(60))
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunArgs {
    /// Complete Stata commands or multiline blocks, executed in array order.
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

#[allow(dead_code)] // Retained until snapshot tools are ready.
#[derive(Deserialize, schemars::JsonSchema)]
struct SnapshotArgs {
    /// Local path to the worker snapshot.
    path: PathBuf,
}

#[derive(Serialize, schemars::JsonSchema)]
enum BlockStatus {
    Done,
    Fail,
    /// Submitted but never executed.
    Skipped,
    Interrupt,
}

impl From<RunStatus> for BlockStatus {
    fn from(status: RunStatus) -> Self {
        match status {
            RunStatus::Done => Self::Done,
            RunStatus::Fail => Self::Fail,
            RunStatus::Interrupted => Self::Interrupt,
        }
    }
}

#[derive(Serialize, schemars::JsonSchema)]
struct RunGraph {
    graph_id: String,
    sequence: u64,
    name: Option<String>,
    title: Option<String>,
    /// Zero-based index in the MCP content array. Null if the preview was unavailable.
    content_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_error: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct RunRecord {
    /// Assigned to every submitted block, including skipped commands.
    run_id: u64,
    command: String,
    status: BlockStatus,
    return_code: Option<i32>,
    output: String,
    /// The terminal output is preserved in SQLite when this preview is clipped.
    output_truncated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    graphs: Vec<RunGraph>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    graph_errors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct RunResult {
    session_id: String,
    runs: Vec<RunRecord>,
}

const MAX_RUN_OUTPUT_BYTES: usize = 64 * 1024;
// Leave room for the structured result and Stata transcript on the stdio transport.
const MAX_IMAGE_DATA_BYTES: usize = 8 * 1024 * 1024;
const PNG_WIDTH: u32 = 1200;

impl RunRecord {
    fn transcript(&self) -> String {
        // A multiline include can already contain commands interleaved with results.
        let output = self.output.trim_start_matches('\n');
        let echoed = self.command.contains(['\r', '\n'])
            && output
                .lines()
                .next()
                .and_then(|line| line.strip_prefix(". "))
                == self.command.lines().next();
        let mut text = if echoed {
            output.to_owned()
        } else {
            let mut transcript = command_transcript(&self.command);
            transcript.push_str(&self.output);
            transcript
        };
        if !text.ends_with('\n') {
            text.push('\n');
        }
        if self.output_truncated {
            text.push_str("[Output truncated. Full output is available in SQLite.]\n");
        }
        if let Some(error) = &self.error {
            text.push_str(error);
            text.push('\n');
        } else if let Some(rc) = self.return_code.filter(|&rc| rc != 0) {
            let message = format!("r({rc});\n");
            // Both the failed command and its enclosing include can report the same code.
            if echoed && text.ends_with(&message.repeat(2)) {
                text.truncate(text.len() - message.len());
            } else if !text.trim_end().ends_with(message.trim_end()) {
                text.push_str(&message);
            }
        }
        text
    }
}

impl RunResult {
    fn into_tool_result(mut self, store: &GraphStore) -> Result<CallToolResult, ExecutionError> {
        let mut content = Vec::new();
        let mut remaining = MAX_IMAGE_DATA_BYTES;
        for run in &mut self.runs {
            // Only attempted commands belong in the Stata transcript.
            if matches!(run.status, BlockStatus::Skipped) {
                continue;
            }
            content.push(ContentBlock::text(run.transcript()));
            let id = run.run_id;
            match store.capture_errors(&self.session_id, id) {
                Ok(errors) => run.graph_errors = errors,
                Err(error) => run.graph_errors.push(error.to_string()),
            }
            let records = store
                .list(&self.session_id, Some(id))
                .unwrap_or_else(|error| {
                    run.graph_errors.push(error.to_string());
                    Vec::new()
                });
            for record in records {
                let mut graph = RunGraph {
                    graph_id: record.graph_id,
                    sequence: record.sequence,
                    name: record.name,
                    title: record.title,
                    content_index: None,
                    preview_error: None,
                };
                match png_preview(store, &graph.graph_id, &mut remaining) {
                    Ok(image) => {
                        graph.content_index = Some(content.len());
                        content.push(image);
                    }
                    Err(error) => graph.preview_error = Some(error.to_string()),
                }
                run.graphs.push(graph);
            }
        }
        let mut result = CallToolResult::success(content);
        result.structured_content = Some(serde_json::to_value(self)?);
        Ok(result)
    }
}

fn png_preview(
    store: &GraphStore,
    graph_id: &str,
    remaining: &mut usize,
) -> Result<ContentBlock, ExecutionError> {
    const LIMIT: &str = "PNG omitted because the response image limit was reached. The graph is archived in SQLite.";
    if *remaining == 0 {
        return Err(LIMIT.into());
    }
    let bytes = store.get(graph_id)?.to_png(PNG_WIDTH)?;
    let size = base64::encoded_len(bytes.len(), true).ok_or(LIMIT)?;
    *remaining = remaining.checked_sub(size).ok_or(LIMIT)?;
    Ok(ContentBlock::image(STANDARD.encode(bytes), "image/png"))
}

fn run_batch(
    session: &mut RunSession,
    codeblocks: Vec<String>,
    mut submitted: SubmittedBatch,
) -> Result<RunResult, ExecutionError> {
    let mut runs = Vec::with_capacity(codeblocks.len());
    let mut failed = false;
    let mut output_budget = MAX_RUN_OUTPUT_BYTES;
    for (run_id, command) in (submitted.first..).zip(codeblocks) {
        if !failed && submitted.interrupt.is_cancelled() {
            submitted.skip_pending("Cancelled")?;
            break;
        }
        if failed {
            runs.push(RunRecord {
                run_id,
                command,
                status: BlockStatus::Skipped,
                return_code: None,
                output: String::new(),
                output_truncated: false,
                graphs: Vec::new(),
                graph_errors: Vec::new(),
                error: Some("Skipped after an earlier block failed or was interrupted.".into()),
            });
            continue;
        }

        let mut output = String::new();
        let mut output_truncated = false;
        let outcome = session.run_scoped(&command, Some((run_id, &submitted)), |chunk| {
            let len = chunk
                .text
                .floor_char_boundary(chunk.text.len().min(output_budget));
            output.push_str(&chunk.text[..len]);
            output_budget -= len;
            if len < chunk.text.len() {
                output_truncated = true;
                output_budget = 0;
            }
            Ok(())
        });
        let (status, return_code, error) = match outcome {
            Ok(receipt) => {
                failed = receipt.status != RunStatus::Done;
                (receipt.status.into(), Some(receipt.return_code), None)
            }
            Err(err) => {
                failed = true;
                if err.is::<RunFailure>() {
                    (BlockStatus::Fail, None, Some(err.to_string()))
                } else {
                    let reason = if submitted.interrupt.is_cancelled() {
                        "Cancelled"
                    } else {
                        "NotStarted"
                    };
                    submitted.skip_pending(reason)?;
                    (BlockStatus::Skipped, None, Some(err.to_string()))
                }
            }
        };
        runs.push(RunRecord {
            run_id,
            command,
            status,
            return_code,
            output,
            output_truncated,
            graphs: Vec::new(),
            graph_errors: Vec::new(),
            error,
        });
    }
    submitted.complete();
    Ok(RunResult {
        session_id: session.session_id().to_owned(),
        runs,
    })
}

async fn wait_or_defer(
    tasks: Option<&TaskManager>,
    wait: Duration,
    batch: Option<RunInterrupt>,
    work: impl Future<Output = Result<CallToolResult, String>> + Send + 'static,
) -> CallToolResponse {
    let mut work = Box::pin(async move {
        work.await
            .unwrap_or_else(|message| CallToolResult::error(vec![ContentBlock::text(message)]))
    });
    let Some(tasks) = tasks else {
        return work.await.into();
    };
    // Timeout only the wait. Move the same in-flight future into the task.
    if let Ok(result) = tokio::time::timeout(wait, work.as_mut()).await {
        return result.into();
    }
    // TODO: Push completion via notifications/tasks once rmcp supports task IDs
    // in subscriptions/listen. Keep tasks/get for clients that poll.
    // rmcp's default five-minute TTL would expire long Stata computations.
    // These tasks live until this stdio session disconnects.
    let task = tasks.spawn(TaskOptions::new().with_ttl_ms(None), move |task| {
        Box::pin(async move {
            tokio::select! {
                biased;
                result = &mut work => Ok(result),
                _ = task.cancelled() => {
                    if let Some(batch) = batch {
                        // The break handshake may block. Only the owning batch can be stopped.
                        tokio::task::spawn_blocking(move || {
                            batch.cancel();
                            // Dropping a queued reservation may need SQLite's writer lock.
                            drop(work);
                        }).await
                            .map_err(|err| ErrorData::internal_error(err.to_string(), None))?;
                    }
                    Err(TaskExit::Cancelled)
                }
            }
        })
    });
    CreateTaskResult::new(task).into()
}

// Internal functions, not MCP tools.
impl StataMcp {
    fn new() -> io::Result<Self> {
        Ok(Self {
            installation: Self::select_stata()?,
            session: Arc::default(),
            admission: Arc::default(),
            history: Arc::default(),
            interrupt: RunInterrupt::default(),
            tasks: TaskManager::new(),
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

    fn start_worker(&self) -> Result<RunSession, ExecutionError> {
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
            )
            .into());
        }

        let dirs = BaseDirs::new().ok_or("Unable to locate the Stata-MCP home directory")?;
        let options = RunOptions::new(dirs.home_dir().join(".statamcp/worker.db"))
            .with_interrupt(self.interrupt.clone());
        let session = RunSession::spawn(
            &StataWorkerConfig::new(executable, self.installation.clone()),
            options,
        )?;
        self.history.get_or_init(|| session.history());
        Ok(session)
    }

    async fn finish_worker(&self) -> Result<(), ExecutionError> {
        self.interrupt.cancel();
        self.tasks.shutdown();
        let session = self.session.lock().await.take();
        if let Some(mut session) = session {
            session.shutdown()?;
        }
        Ok(())
    }

    async fn export_history(
        &self,
        format: ExportFormat,
        path: Option<PathBuf>,
    ) -> Result<Json<PathBuf>, String> {
        let history = self
            .history
            .get()
            .cloned()
            .ok_or("No finished Stata commands to export in this session.")?;
        let directory = match format {
            ExportFormat::DoFile => ".statamcp/do-files",
            ExportFormat::Log => ".statamcp/stata-logs",
        };
        tokio::task::spawn_blocking(move || {
            history.export(format, path.as_deref(), Path::new(directory))
        })
        .await
        .map_err(|err| err.to_string())?
        .map(Json)
        .map_err(|err| err.to_string())
    }

    fn task_manager(&self, context: &RequestContext<RoleServer>) -> Option<&TaskManager> {
        context
            .client_capabilities()
            .is_some_and(|caps| caps.supports_tasks())
            .then_some(&self.tasks)
    }

    async fn with_session<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut RunSession) -> Result<T, ExecutionError> + Send + 'static,
    ) -> Result<T, String> {
        let mcp = self.clone();
        // Acquire the FIFO lock before dispatching blocking work to preserve submission order.
        let mut slot = self.session.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            if mcp.interrupt.is_cancelled() {
                return Err(StataError::Closed.into());
            }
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
    #[tool(
        description = "Run Stata code blocks in order in a persistent session. Return run IDs, text output and PNG previews of graphs created or edited by each block. Every submitted block gets a run ID. Stop at the first failure and mark the remaining blocks Skipped.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<RunResult>()
    )]
    async fn run(
        &self,
        Parameters(RunArgs { codeblocks }): Parameters<RunArgs>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, String> {
        if codeblocks.is_empty() || codeblocks.iter().any(|block| block.trim().is_empty()) {
            return Err("Provide at least one code block, and leave no block empty.".into());
        }
        let wait = run_wait(codeblocks.len());
        let mcp = self.clone();
        let batch = RunInterrupt::default();
        Ok(wait_or_defer(
            self.task_manager(&context),
            wait,
            Some(batch.clone()),
            async move {
                // Serialize admission only. Later calls can reserve IDs while Stata is busy.
                let admission = mcp.admission.lock().await;
                let history = match mcp.history.get() {
                    Some(history) => history.clone(),
                    None => mcp.with_session(|session| Ok(session.history())).await?,
                };
                let (submitted, codeblocks) = tokio::task::spawn_blocking(move || {
                    history
                        .submit(&codeblocks, batch)
                        .map(|submitted| (submitted, codeblocks))
                })
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
                drop(admission);
                mcp.with_session(move |session| {
                    run_batch(session, codeblocks, submitted)?.into_tool_result(session.graphs())
                })
                .await
            },
        )
        .await)
    }

    // Register only after dataset inspection is complete.
    // #[tool(description = "Return observation and variable counts for the current Stata dataset.")]
    #[allow(dead_code)]
    async fn inspect_data(&self) -> Result<Json<JsonObject>, String> {
        let (observations, variables) = self.with_session(RunSession::dataset_dimensions).await?;
        let mut summary = JsonObject::new();
        summary.insert("observations".into(), observations.into());
        summary.insert("variables".into(), variables.into());
        Ok(Json(summary))
    }

    #[tool(description = "Read local Stata help for a command or topic as plain text.")]
    async fn help(
        &self,
        Parameters(HelpArgs { command }): Parameters<HelpArgs>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResponse {
        let installation = self.installation.clone();
        wait_or_defer(self.task_manager(&context), HELP_WAIT, None, async move {
            let text = tokio::task::spawn_blocking(move || {
                HelpCatalog::from_installation(&installation).lookup(&command)
            })
            .await
            .map_err(|err| err.to_string())?
            .map_err(|err| err.to_string())?;
            Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
        })
        .await
    }

    #[tool(
        description = "Export this session's finished code blocks in submission order to a new Stata do-file. Failed, interrupted and skipped blocks are commented out. Defaults to .statamcp/do-files/YYYY-MM-DD_HH-MM-SS.do in the starting directory. Returns the absolute path."
    )]
    async fn export_to_dofile(
        &self,
        Parameters(ExportArgs { path }): Parameters<ExportArgs>,
    ) -> Result<Json<PathBuf>, String> {
        self.export_history(ExportFormat::DoFile, path).await
    }

    #[tool(
        description = "Export this session's finished Stata commands and full text output, including errors and interruptions, to a new log. Defaults to .statamcp/stata-logs/YYYY-MM-DD_HH-MM-SS.log in the starting directory. Returns the absolute path."
    )]
    async fn export_as_log(
        &self,
        Parameters(ExportArgs { path }): Parameters<ExportArgs>,
    ) -> Result<Json<PathBuf>, String> {
        self.export_history(ExportFormat::Log, path).await
    }

    // Register only once worker snapshot saving is implemented.
    // #[tool(description = "Save an idle worker's process state.")]
    #[allow(dead_code)]
    fn worker_snapshot_save(
        &self,
        Parameters(SnapshotArgs { path: _path }): Parameters<SnapshotArgs>,
    ) -> Result<(), String> {
        // TODO: Save an idle worker's process state.
        Err("Worker snapshot saving is not implemented yet.".into())
    }

    // Register only once worker snapshot restoration is implemented.
    // #[tool(description = "Restore a worker snapshot without replaying commands.")]
    #[allow(dead_code)]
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
    async fn get_task(
        &self,
        request: GetTaskParams,
        _: RequestContext<RoleServer>,
    ) -> Result<GetTaskResult, ErrorData> {
        Ok(GetTaskResult::new(self.tasks.get_task(&request.task_id)?))
    }

    async fn cancel_task(
        &self,
        request: CancelTaskParams,
        _: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        self.tasks.cancel_task(&request.task_id)
    }

    async fn update_task(
        &self,
        request: UpdateTaskParams,
        _: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        self.tasks
            .update_task(&request.task_id, request.input_responses)
    }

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

        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tasks()
                .build(),
        )
        .with_server_info(server_info)
        .with_instructions("This is Stata-MCP Server.")
    }
}

/// Run the Stata MCP server on this process's standard streams until disconnect.
#[tokio::main(flavor = "current_thread")]
pub async fn run_stdio() -> Result<(), ExecutionError> {
    // stdout is reserved for MCP messages. Send diagnostics to stderr.
    let mcp = StataMcp::new()?;
    let server = mcp.clone().serve(stdio()).await?;
    let result = server.waiting().await;
    mcp.finish_worker().await?;
    result?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::TaskPayload;
    use tokio::time::{Instant, sleep};

    #[tokio::test(start_paused = true)]
    async fn only_slow_calls_with_task_support_are_deferred() {
        let tasks = TaskManager::new();
        let slow_lookup = || async {
            sleep(Duration::from_secs(11)).await;
            Ok(CallToolResult::success(vec![ContentBlock::text(
                "help result",
            )]))
        };
        let start = Instant::now();
        let response = wait_or_defer(Some(&tasks), HELP_WAIT, None, slow_lookup()).await;
        let CallToolResponse::Task(created) = response else {
            panic!("expected a task")
        };
        assert_eq!(start.elapsed(), Duration::from_secs(10));
        let id = created.task.task_id;
        assert!(matches!(
            tasks.get_task(&id).unwrap().payload,
            TaskPayload::Working
        ));
        sleep(Duration::from_secs(2)).await;
        let TaskPayload::Completed { result } = tasks.get_task(&id).unwrap().payload else {
            panic!("the original lookup should have finished")
        };
        assert_eq!(result["content"][0]["text"], "help result");

        let legacy = wait_or_defer(None, HELP_WAIT, None, slow_lookup()).await;
        assert!(matches!(legacy, CallToolResponse::Complete(_)));
        let two = wait_or_defer(Some(&tasks), run_wait(2), None, slow_lookup()).await;
        assert!(matches!(two, CallToolResponse::Complete(_)));
        assert_eq!(run_wait(1), Duration::from_secs(10));
        assert_eq!(run_wait(2), Duration::from_secs(20));
        assert_eq!(run_wait(5), Duration::from_secs(50));
        assert_eq!(run_wait(6), Duration::from_secs(60));
        assert_eq!(run_wait(7), Duration::from_secs(60));
        assert_eq!(run_wait(usize::MAX), Duration::from_secs(60));
    }
}
