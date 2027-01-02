mod http;

use std::{
    borrow::Cow,
    env, io,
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
    fs_security::executable_file,
    help::HelpCatalog,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use directories::BaseDirs;
use rmcp::{
    ErrorData, Json, RoleServer, ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{
        CallToolResponse, CallToolResult, CancelTaskParams, ContentBlock, CreateTaskResult,
        GetTaskParams, GetTaskResult, Icon, Implementation, JsonObject, ProtocolVersion,
        ServerCapabilities, ServerConfig, UpdateTaskParams,
    },
    schemars,
    service::RequestContext,
    task_manager::{TaskExit, TaskManager, TaskOptions},
    tool, tool_handler, tool_router,
    transport::stdio,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

/// Transport for the MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Transport {
    Stdio,
    Http,
}

struct StataMcp {
    worker: WorkerState,
    tasks: TaskManager,
    transport: Transport,
}

// Only the handler owns the task manager. In-flight work shares the worker
// state, so closing an HTTP session can interrupt it even during a long run.
#[derive(Clone)]
struct WorkerState {
    installation: StataInstallation,
    session: Arc<Mutex<Option<RunSession>>>,
    admission: Arc<Mutex<()>>,
    history: Arc<OnceLock<RunHistory>>,
    interrupt: RunInterrupt,
}

const HELP_WAIT: Duration = Duration::from_secs(10);

fn run_wait(blocks: usize) -> Duration {
    Duration::from_secs((blocks as u64).saturating_mul(10).min(60))
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunArgs {
    /// Non-empty array of complete Stata commands or multiline code blocks.
    /// Each string is one execution unit; keep loops and other multiline constructs together.
    /// Blocks execute in array order. Empty or whitespace-only strings are invalid.
    codeblocks: Vec<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct HelpArgs {
    /// Stata command name, recognized abbreviation, or help topic, such as "regress".
    command: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ExportArgs {
    /// Optional absolute destination path or a path relative to the session's original
    /// working directory. Must name a new file; existing files are not overwritten.
    /// Omit or use null for the tool's timestamped default destination.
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
    /// Executed successfully.
    Done,
    /// Execution failed.
    Fail,
    /// Submitted but never executed.
    Skipped,
    /// Execution was interrupted.
    Interrupt,
    /// The worker did not confirm the outcome. Check the session before retrying.
    Unknown,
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
    /// Identifier of the archived graph.
    graph_id: String,
    /// Graph sequence number within the run.
    sequence: u64,
    /// Stata graph name, if available.
    name: Option<String>,
    /// Graph title, if available.
    title: Option<String>,
    /// Zero-based index in the MCP content array. Null if the preview was unavailable.
    content_index: Option<usize>,
    /// Reason a PNG preview could not be returned, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_error: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct RunRecord {
    /// Assigned to every submitted block, including skipped commands.
    run_id: u64,
    /// Original Stata code block.
    command: String,
    /// Execution status for this block.
    status: BlockStatus,
    /// Stata return code, or null if no return code is available.
    return_code: Option<i32>,
    /// False if SQLite could not confirm this record. Omitted on normal runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    history_saved: Option<bool>,
    /// A recording problem or uncertain outcome that requires attention.
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
    /// Captured text output, possibly truncated.
    output: String,
    /// If true and history was saved, export_as_log retrieves the full captured output.
    output_truncated: bool,
    /// Graphs captured for this block, omitted when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    graphs: Vec<RunGraph>,
    /// Graph capture errors, omitted when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    graph_errors: Vec<String>,
    /// Diagnostic for a failed or skipped block, if available.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct RunResult {
    /// Identifier of the live Stata session.
    session_id: String,
    /// Execution records in submission order.
    runs: Vec<RunRecord>,
}

const MAX_RUN_OUTPUT_BYTES: usize = 64 * 1024;
// Leave room for the structured result and Stata transcript in the MCP response.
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
            if self.history_saved == Some(false) {
                text.push_str("[Output truncated.]\n");
            } else {
                text.push_str(
                    "[Output truncated. Use export_as_log to retrieve the full captured output.]\n",
                );
            }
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
        if let Some(warning) = &self.warning {
            text.push_str(warning);
            text.push('\n');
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
    const LIMIT: &str = "PNG preview omitted because the response reached its image size limit.";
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
    let mut history_failed = false;
    let mut tail_warning: Option<String> = None;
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
                history_saved: tail_warning.as_ref().map(|_| false),
                warning: tail_warning.clone(),
                output: String::new(),
                output_truncated: false,
                graphs: Vec::new(),
                graph_errors: Vec::new(),
                error: Some(if history_failed {
                    "Skipped because history recording failed.".into()
                } else {
                    "Skipped after an earlier block failed or was interrupted.".into()
                }),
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
        let mut warning = None;
        let (status, return_code, error) = match outcome {
            Ok(receipt) => {
                failed = receipt.status != RunStatus::Done;
                (receipt.status.into(), Some(receipt.return_code), None)
            }
            Err(err) => {
                failed = true;
                if let Some(failure) = err.downcast_ref::<RunFailure>() {
                    let (status, code) = match failure.receipt {
                        Some(receipt) => (receipt.status.into(), Some(receipt.return_code)),
                        None => (BlockStatus::Unknown, None),
                    };
                    if !failure.history_saved {
                        history_failed = true;
                        let mut message = format!(
                            "History recording failed for run {run_id}: {err}. Exports may be incomplete. Do not retry the command automatically."
                        );
                        if let Err(skip_error) = submitted.history_failed(run_id) {
                            let detail =
                                format!("Skipped statuses could not be saved: {skip_error}.");
                            message.push(' ');
                            message.push_str(&detail);
                            tail_warning = Some(detail);
                        }
                        warning = Some(message);
                        (status, code, None)
                    } else {
                        if code.is_none() {
                            warning =
                                Some("Stata outcome unknown. Do not retry automatically.".into());
                        }
                        (status, code, Some(err.to_string()))
                    }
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
            history_saved: history_failed.then_some(false),
            warning,
            output,
            output_truncated,
            graphs: Vec::new(),
            graph_errors: Vec::new(),
            error,
        });
    }
    if !history_failed {
        submitted.complete();
    }
    Ok(RunResult {
        session_id: session.session_id().to_owned(),
        runs,
    })
}

async fn cancel_work(
    batch: Option<RunInterrupt>,
    work: impl Send + 'static,
) -> Result<(), tokio::task::JoinError> {
    if let Some(batch) = batch {
        // Both the Stata break handshake and releasing queued SQLite reservations can block.
        tokio::task::spawn_blocking(move || {
            batch.cancel();
            drop(work);
        })
        .await?;
    }
    Ok(())
}

async fn wait_or_defer(
    tasks: Option<&TaskManager>,
    wait: Duration,
    batch: Option<RunInterrupt>,
    cancelled: impl Future<Output = ()>,
    work: impl Future<Output = Result<CallToolResult, String>> + Send + 'static,
) -> CallToolResponse {
    let mut work = Box::pin(async move {
        work.await
            .unwrap_or_else(|message| CallToolResult::error(vec![ContentBlock::text(message)]))
    });
    // Only listen to the request until handoff: rmcp also cancels its token
    // when the task ID is returned. After that only tasks/cancel owns the batch.
    let defer = async {
        let Some(tasks) = tasks else {
            return std::future::pending().await;
        };
        tokio::time::sleep(wait).await;
        tasks
    };
    let tasks = tokio::select! {
        biased;
        _ = cancelled => {
            let message = match cancel_work(batch, work).await {
                Ok(()) => "Request cancelled".to_owned(),
                Err(err) => err.to_string(),
            };
            return CallToolResult::error(vec![ContentBlock::text(message)]).into();
        }
        result = &mut work => return result.into(),
        tasks = defer => tasks,
    };
    // TODO: Push completion via notifications/tasks once rmcp supports task IDs
    // in subscriptions/listen. Keep tasks/get for clients that poll.
    // rmcp's default five-minute TTL would expire long Stata computations.
    // These tasks live until this MCP session disconnects.
    let task = tasks.spawn(TaskOptions::new().with_ttl_ms(None), move |task| {
        Box::pin(async move {
            tokio::select! {
                biased;
                result = &mut work => Ok(result),
                _ = task.cancelled() => {
                    cancel_work(batch, work).await
                        .map_err(|err| ErrorData::internal_error(err.to_string(), None))?;
                    Err(TaskExit::Cancelled)
                }
            }
        })
    });
    CreateTaskResult::new(task).into()
}

// Internal functions, not MCP tools.
impl StataMcp {
    fn new(installation: StataInstallation, transport: Transport) -> Self {
        Self {
            worker: WorkerState {
                installation,
                session: Arc::default(),
                admission: Arc::default(),
                history: Arc::default(),
                interrupt: RunInterrupt::default(),
            },
            tasks: TaskManager::new(),
            transport,
        }
    }

    fn select_stata() -> io::Result<StataInstallation> {
        let usable = |stata: &StataInstallation| {
            executable_file(&stata.executable)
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

    fn task_manager(&self, context: &RequestContext<RoleServer>) -> Option<&TaskManager> {
        context
            .client_capabilities()
            .is_some_and(|caps| caps.supports_tasks())
            .then_some(&self.tasks)
    }
}

impl Drop for StataMcp {
    fn drop(&mut self) {
        self.worker.interrupt.cancel();
        self.tasks.shutdown();
    }
}

impl WorkerState {
    fn start_worker(&self) -> Result<RunSession, ExecutionError> {
        let executable = env::current_exe()
            .map_err(|e| StataError::WorkerStart(e.into()))?
            .with_file_name("stata-worker")
            .with_extension(env::consts::EXE_EXTENSION);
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

        let database_path = match StataBridgeConfig::history_path_override()? {
            Some(path) => path,
            None => BaseDirs::new()
                .ok_or("Unable to locate the Stata-MCP home directory")?
                .home_dir()
                .join(".statamcp/worker.db"),
        };
        let options = RunOptions::new(database_path).with_interrupt(self.interrupt.clone());
        let session = RunSession::spawn(
            &StataWorkerConfig::new(executable, self.installation.clone()),
            options,
        )?;
        self.history.get_or_init(|| session.history());
        Ok(session)
    }

    async fn finish_worker(&self) -> Result<(), ExecutionError> {
        self.interrupt.cancel();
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
    /// Execute Stata code blocks in order in the same live Stata session.
    ///
    /// Use this tool for any Stata command available in the session. You can run do-files,
    /// load and transform data, perform statistical analyses, and create graphs.
    /// The dataset and session state persist across calls. Each submitted block gets a run ID.
    /// A failure or interruption stops the batch. Remaining blocks are marked Skipped.
    ///
    /// Returns Stata commands and text output, available PNG graph previews, and structured
    /// records with the session ID, run IDs, statuses, return codes, and output.
    /// Check status and warnings before continuing. A history write failure does not undo
    /// Stata commands. Do not retry automatically. If the response is truncated and history
    /// was saved, export_as_log retrieves the full captured output. A burst can overflow
    /// Stata's default Windows buffer before Bridge reads it. History cannot recover text
    /// lost at that point.
    ///
    /// Example: {"codeblocks":["sysuse auto, clear","regress mpg price","scatter mpg price"]}
    /// Keep each multiline command in a single string, including the entire loop body.
    /// Example: {"codeblocks":["sysuse auto, clear","foreach v of varlist mpg price {\n    summarize `v'\n}"]}
    #[tool(output_schema = rmcp::handler::server::tool::schema_for_output::<RunResult>())]
    async fn run(
        &self,
        Parameters(RunArgs { codeblocks }): Parameters<RunArgs>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, String> {
        if codeblocks.is_empty() || codeblocks.iter().any(|block| block.trim().is_empty()) {
            return Err("Provide at least one code block, and leave no block empty.".into());
        }
        let wait = run_wait(codeblocks.len());
        let mcp = self.worker.clone();
        let batch = RunInterrupt::default();
        Ok(wait_or_defer(
            self.task_manager(&context),
            wait,
            Some(batch.clone()),
            context.ct.cancelled(),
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
        let (observations, variables) = self
            .worker
            .with_session(RunSession::dataset_dimensions)
            .await?;
        let mut summary = JsonObject::new();
        summary.insert("observations".into(), observations.into());
        summary.insert("variables".into(), variables.into());
        Ok(Json(summary))
    }

    /// Look up a Stata command or help topic.
    ///
    /// Use this tool when trying a new or unfamiliar command, or when a command fails.
    /// Check the syntax, options, and usage before running the command.
    /// Accepts command names, recognized abbreviations, and help topics.
    ///
    /// Returns plain-text help or a diagnostic if the topic cannot be found.
    ///
    /// Example: {"command":"regress"}
    #[tool]
    async fn help(
        &self,
        Parameters(HelpArgs { command }): Parameters<HelpArgs>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResponse {
        let installation = self.worker.installation.clone();
        wait_or_defer(
            self.task_manager(&context),
            HELP_WAIT,
            None,
            context.ct.cancelled(),
            async move {
                let text = tokio::task::spawn_blocking(move || {
                    HelpCatalog::from_installation(&installation).lookup(&command)
                })
                .await
                .map_err(|err| err.to_string())?
                .map_err(|err| err.to_string())?;
                Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
            },
        )
        .await
    }

    /// Export this session's finished code blocks to a new Stata do-file (.do).
    ///
    /// Use this tool to preserve the analysis commands for later replay. Successful
    /// blocks are written in submission order; failed, interrupted, and skipped
    /// blocks are retained as comments, so they are not executed during replay.
    /// This exports history; it does not execute the file or save the live dataset.
    ///
    /// By default the file is written to .statamcp/do-files/YYYY-MM-DD_HH-MM-SS.do
    /// under the session's original working directory. Existing files are not overwritten.
    /// Returns the absolute path to the new file.
    ///
    /// Example: {"path":"analysis.do"}; omit path to use the default.
    #[tool]
    async fn export_to_dofile(
        &self,
        Parameters(ExportArgs { path }): Parameters<ExportArgs>,
    ) -> Result<Json<PathBuf>, String> {
        self.worker.export_history(ExportFormat::DoFile, path).await
    }

    /// Export this session's finished commands and full text output to a new Stata log (.log).
    ///
    /// Use this tool to export the full captured output of recorded commands, including
    /// errors and interruptions, or to retrieve captured output truncated in a run response.
    /// Skipped commands are excluded. Graph image files and live dataset state are not exported.
    ///
    /// By default the file is written to .statamcp/stata-logs/YYYY-MM-DD_HH-MM-SS.log
    /// under the session's original working directory. Existing files are not overwritten.
    /// Returns the absolute path to the new file.
    ///
    /// Example: {"path":"analysis.log"}; omit path to use the default.
    #[tool]
    async fn export_as_log(
        &self,
        Parameters(ExportArgs { path }): Parameters<ExportArgs>,
    ) -> Result<Json<PathBuf>, String> {
        self.worker.export_history(ExportFormat::Log, path).await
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
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        match self.transport {
            Transport::Stdio => Cow::Borrowed(ProtocolVersion::KNOWN_VERSIONS),
            // HTTP needs Mcp-Session-Id so successive runs use the same dataset.
            Transport::Http => Cow::Owned(
                ProtocolVersion::KNOWN_VERSIONS
                    .iter()
                    .filter(|version| version.has_initialize())
                    .cloned()
                    .collect(),
            ),
        }
    }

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
pub fn run_stdio() -> Result<(), ExecutionError> {
    run(Transport::Stdio)
}

/// Start the requested transport with one Stata installation selected at startup.
#[tokio::main(flavor = "current_thread")]
pub async fn run(transport: Transport) -> Result<(), ExecutionError> {
    let installation = StataMcp::select_stata()?;
    match transport {
        Transport::Stdio => {
            let mcp = StataMcp::new(installation, transport);
            let worker = mcp.worker.clone();
            let server = mcp.serve(stdio()).await?;
            let result = server.waiting().await;
            worker.finish_worker().await?;
            result?;
            Ok(())
        }
        Transport::Http => http::serve(installation).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::TaskPayload;
    use std::future::pending;
    use tokio::time::{Instant, sleep};

    #[tokio::test(start_paused = true)]
    async fn request_cancellation_reaches_the_batch_before_deferral() {
        let tasks = TaskManager::new();
        for manager in [None, Some(&tasks)] {
            let batch = RunInterrupt::default();
            let result = wait_or_defer(
                manager,
                run_wait(1),
                Some(batch.clone()),
                sleep(Duration::from_secs(1)),
                async {
                    sleep(Duration::from_secs(15)).await;
                    Ok(CallToolResult::success(vec![]))
                },
            )
            .await;
            assert!(batch.is_cancelled());
            assert!(matches!(result, CallToolResponse::Complete(_)));
        }
    }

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
        let response = wait_or_defer(Some(&tasks), HELP_WAIT, None, pending(), slow_lookup()).await;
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

        let legacy = wait_or_defer(None, HELP_WAIT, None, pending(), slow_lookup()).await;
        assert!(matches!(legacy, CallToolResponse::Complete(_)));
        let two = wait_or_defer(Some(&tasks), run_wait(2), None, pending(), slow_lookup()).await;
        assert!(matches!(two, CallToolResponse::Complete(_)));
        assert_eq!(run_wait(1), Duration::from_secs(10));
        assert_eq!(run_wait(2), Duration::from_secs(20));
        assert_eq!(run_wait(5), Duration::from_secs(50));
        assert_eq!(run_wait(6), Duration::from_secs(60));
        assert_eq!(run_wait(7), Duration::from_secs(60));
        assert_eq!(run_wait(usize::MAX), Duration::from_secs(60));
    }
}
