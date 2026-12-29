//! High-level Rust API for a persistent Stata session.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};

use sha2::{Digest, Sha256};

use crate::error::StataError;
use crate::graphics::{
    GraphBatch, GraphEdit, GraphFormat, GraphProperties, MAX_GRAPH_BYTES, NativeGraphData,
    NativeGraphHandle, RenderedGraph, StataGraph,
};
use crate::protocol::{
    EventKind, GRAPH_CHUNK_BYTES, GRAPHICS_PROTOCOL_VERSION, GraphicsOperation, GraphicsRequest,
    GraphicsResult, JOURNAL_STREAMING_PROTOCOL_VERSION, MAX_CHUNK_BYTES, MAX_JOURNAL_BYTES,
    MAX_STREAM_BYTES, MAX_STREAM_CHUNKS, OutputChunk, PROTOCOL_VERSION, Request, RequestId,
    RequestMethod, ResponseResult, STREAMING_PROTOCOL_VERSION, TaskId, WorkerMessage,
    journal_receipt,
};
use crate::runtime::StataResult;
use crate::worker::{StataWorker, StataWorkerConfig, StataWorkerReceiver, StataWorkerSender};

const READER_INTERVAL: Duration = Duration::from_millis(50);

type Completion<T> = Arc<OnceLock<Result<T, StataError>>>;

/// Time limits for a Stata session.
#[derive(Debug, Clone, Copy)]
pub struct StataSessionConfig {
    /// Time to wait for the worker's Ready event.
    pub initialization_timeout: Duration,
    /// Default limit for a request write, task wait, or interrupt exchange.
    pub request_timeout: Duration,
    /// Total time for the shutdown request, reply, and process exit.
    pub shutdown_timeout: Duration,
}

impl Default for StataSessionConfig {
    fn default() -> Self {
        Self {
            initialization_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(60),
            shutdown_timeout: Duration::from_secs(5),
        }
    }
}

/// Owns a worker process and its persistent Stata state.
///
/// Commands run one at a time. The worker is forcefully terminated and reaped
/// on drop. Use [Self::shutdown] to let Stata finish and close normally.
///
/// ```no_run
/// use stata_bridge::{StataError, StataSession};
/// use stata_bridge::worker::StataWorker;
///
/// fn run(worker: StataWorker) -> Result<(), StataError> {
///     let mut session = StataSession::new(worker)?;
///     let result = session.execute("display 1+1")?;
///     println!("{}", result.output);
///     session.shutdown()
/// }
/// ```
pub struct StataSession {
    worker: Option<StataWorker>,
    reader: Option<JoinHandle<()>>,
    shared: Arc<Shared>,
    config: StataSessionConfig,
    last_task: Option<StataTask>,
    streaming_protocol_version: Option<u32>,
    graphics_protocol_version: Option<u32>,
}

/// A handle to one submitted Stata command.
///
/// Clones share the same result and may wait or interrupt on different
/// threads. Dropping any or all handles does not cancel the command. The
/// session keeps draining its result and stays busy until execution finishes.
///
/// ```no_run
/// # use stata_bridge::{StataError, StataSession, StataResult};
/// fn start_and_wait(session: &mut StataSession) -> Result<StataResult, StataError> {
///     let task = session.execute_async("do analysis.do")?;
///     // A different thread may call task.interrupt() while this waits.
///     task.wait()
/// }
/// ```
#[derive(Clone)]
pub struct StataTask {
    id: TaskId,
    result: Completion<StataResult>,
    shared: Arc<Shared>,
    request_timeout: Duration,
}

/// The single consumer for a streaming task's output.
///
/// Dropping the consumer discards unread fragments but lets the task continue.
/// Waiting for the task result and sending an interrupt work independently of
/// the consumer. A successful result already contains the full streamed text.
pub struct StataOutput {
    task: StataTask,
    receiver: mpsc::Receiver<OutputChunk>,
}

struct OutputDispatch {
    version: u32,
    sender: mpsc::Sender<OutputChunk>,
    next_sequence: u64,
    total_bytes: usize,
    digest: Sha256,
    ended: bool,
}

struct ActiveTask {
    id: RequestId,
    operation: ActiveOperation,
}

enum ActiveOperation {
    Execute {
        result: Completion<StataResult>,
        started: bool,
        output: Option<OutputDispatch>,
    },
    Graph {
        reply: Completion<GraphReply>,
        kind: GraphReplyKind,
        bytes: Vec<u8>,
        next_sequence: usize,
        end: Option<(usize, [u8; 32])>,
    },
}

type GraphReply = (GraphicsResult, Arc<Vec<u8>>);

enum GraphReplyKind {
    List,
    Handle,
    Properties,
    Edited,
    Binary,
}

impl GraphReplyKind {
    fn accepts(&self, result: &GraphicsResult) -> bool {
        matches!(
            (self, result),
            (Self::List, GraphicsResult::List { .. })
                | (Self::Handle, GraphicsResult::Handle { .. })
                | (Self::Properties, GraphicsResult::Properties { .. })
                | (Self::Edited, GraphicsResult::Edited)
                | (Self::Binary, GraphicsResult::Binary { .. })
        )
    }
}

struct PendingControl {
    kind: ControlKind,
    reply: Completion<()>,
}

#[derive(Clone, Copy)]
enum ControlKind {
    Interrupt(TaskId),
    Shutdown,
}

struct State {
    sender: StataWorkerSender,
    next_id: RequestId,
    active: Option<ActiveTask>,
    controls: HashMap<RequestId, PendingControl>,
    closing: bool,
    drained: bool,
    failure: Option<StataError>,
}

// Serialize request writes and registration with response dispatch so a
// fast reply cannot arrive before its task or control request is recorded.
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl StataSession {
    /// Adopt a fresh worker with default timeouts.
    ///
    /// A worker that already returned Ready through [StataWorker::wait_ready]
    /// may also be adopted. Do not send raw requests before transferring
    /// ownership. The worker is reaped if adoption fails.
    pub fn new(worker: StataWorker) -> Result<Self, StataError> {
        Self::with_config(worker, StataSessionConfig::default())
    }

    /// Adopt a worker with custom timeouts, following [Self::new]'s ownership rules.
    pub fn with_config(
        mut worker: StataWorker,
        config: StataSessionConfig,
    ) -> Result<Self, StataError> {
        if !worker.can_attach_session() {
            return Err(StataError::Initialization(
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected an unused worker connection",
                )
                .into(),
            ));
        }
        let ready =
            worker
                .wait_ready(config.initialization_timeout)
                .map_err(|error| match error.kind() {
                    io::ErrorKind::InvalidData | io::ErrorKind::TimedOut => {
                        StataError::transport(error, "waiting for Stata initialization")
                    }
                    _ => StataError::Initialization(error.into()),
                })?;
        let (sender, receiver) = worker
            .take_io()
            .map_err(|error| StataError::Initialization(error.into()))?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                sender,
                next_id: 1,
                active: None,
                controls: HashMap::new(),
                closing: false,
                drained: false,
                failure: None,
            }),
            changed: Condvar::new(),
        });
        let reader_shared = Arc::clone(&shared);
        let reader = thread::Builder::new()
            .name("stata-session-reader".into())
            .spawn(move || read_messages(receiver, &reader_shared))
            .map_err(|error| StataError::Initialization(error.into()))?;
        Ok(Self {
            worker: Some(worker),
            reader: Some(reader),
            shared,
            config,
            last_task: None,
            streaming_protocol_version: ready.streaming_protocol_version,
            graphics_protocol_version: ready.graphics_protocol_version,
        })
    }

    /// Launch and initialize a worker with the given installation and settings.
    pub fn spawn(
        worker: &StataWorkerConfig,
        config: StataSessionConfig,
    ) -> Result<Self, StataError> {
        let worker = StataWorker::spawn_with_config(worker)
            .map_err(|error| StataError::WorkerStart(error.into()))?;
        Self::with_config(worker, config)
    }

    /// Start a worker in its own process group for terminal-managed interrupts.
    /// Enables journal streaming on supported installations.
    pub fn spawn_journaled(
        worker: &StataWorkerConfig,
        config: StataSessionConfig,
    ) -> Result<Self, StataError> {
        let worker = StataWorker::spawn_journaled(worker)
            .map_err(|error| StataError::WorkerStart(error.into()))?;
        Self::with_config(worker, config)
    }

    /// Return the owned worker's process ID, if the session still owns it.
    pub fn pid(&self) -> Option<u32> {
        self.worker.as_ref().map(StataWorker::pid)
    }

    /// Submit a command and wait for its result.
    ///
    /// A nonzero Stata return code is returned as a result. On a result wait
    /// timeout, [Self::last_task] returns the handle for another wait or interrupt.
    pub fn execute(&mut self, command: impl Into<String>) -> Result<StataResult, StataError> {
        self.execute_async(command)?.wait()
    }

    /// Submit a command and return without waiting for execution to finish.
    ///
    /// Returns [StataError::Busy] while another command is running. A write
    /// failure during submission closes the connection because the worker may
    /// have received a partial request.
    pub fn execute_async(&mut self, command: impl Into<String>) -> Result<StataTask, StataError> {
        self.submit(command.into(), None)
    }

    /// Whether the worker advertised the streaming protocol supported by this session.
    pub fn supports_streaming(&self) -> bool {
        self.streaming_protocol_version == Some(STREAMING_PROTOCOL_VERSION)
    }

    /// Whether the worker supports recording output without a duplicate final copy.
    pub fn supports_journal_streaming(&self) -> bool {
        self.streaming_protocol_version == Some(JOURNAL_STREAMING_PROTOCOL_VERSION)
    }

    /// Consume output via the stream. The completed task's output is empty.
    pub fn execute_journaled(
        &mut self,
        command: String,
    ) -> Result<(StataTask, StataOutput), StataError> {
        self.stream(command, JOURNAL_STREAMING_PROTOCOL_VERSION)
    }

    /// Submit a command and return both its task handle and its live output.
    ///
    /// Returns an error before sending the command if the worker did not
    /// advertise a compatible streaming protocol version.
    pub fn execute_streaming(
        &mut self,
        command: impl Into<String>,
    ) -> Result<(StataTask, StataOutput), StataError> {
        self.stream(command.into(), STREAMING_PROTOCOL_VERSION)
    }

    fn stream(
        &mut self,
        command: String,
        version: u32,
    ) -> Result<(StataTask, StataOutput), StataError> {
        // Dispatch enforces per-task byte and chunk limits and never waits
        // for the application to receive output.
        let (sender, receiver) = mpsc::channel();
        let task = self.submit(
            command,
            Some(OutputDispatch {
                version,
                sender,
                next_sequence: 0,
                total_bytes: 0,
                digest: Sha256::new(),
                ended: false,
            }),
        )?;
        let output = StataOutput {
            task: task.clone(),
            receiver,
        };
        Ok((task, output))
    }

    fn submit(
        &mut self,
        command: String,
        output: Option<OutputDispatch>,
    ) -> Result<StataTask, StataError> {
        if self.worker.is_none() {
            return Err(StataError::Closed);
        }
        let mut state = self.shared.lock();
        state.ensure_open()?;
        if state.active.is_some() {
            return Err(StataError::Busy);
        }
        if let Some(stream) = &output
            && self.streaming_protocol_version != Some(stream.version)
        {
            let required = stream.version;
            let message = match self.streaming_protocol_version {
                Some(version) => format!(
                    "Worker advertises streaming protocol version {version}; required version is {required}"
                ),
                None => format!(
                    "Worker did not advertise a streaming protocol version; required version is {required}"
                ),
            };
            return Err(StataError::WorkerRejected {
                code: "unsupported_streaming_protocol".into(),
                message,
            });
        }
        let id = state.allocate_id()?;
        let task = StataTask {
            id,
            result: Arc::new(OnceLock::new()),
            shared: Arc::clone(&self.shared),
            request_timeout: self.config.request_timeout,
        };
        let method = if let Some(stream) = &output {
            RequestMethod::ExecuteStreaming {
                task_id: id,
                command,
                streaming_protocol_version: Some(stream.version),
            }
        } else {
            RequestMethod::Execute {
                task_id: id,
                command,
            }
        };
        self.shared
            .send(&mut state, id, method, self.config.request_timeout)?;
        state.active = Some(ActiveTask {
            id,
            operation: ActiveOperation::Execute {
                result: Arc::clone(&task.result),
                started: false,
                output,
            },
        });
        self.last_task = Some(task.clone());
        Ok(task)
    }

    /// Whether this Worker advertises a compatible native graphics protocol.
    pub fn supports_graphics(&self) -> bool {
        self.graphics_protocol_version == Some(GRAPHICS_PROTOCOL_VERSION)
    }

    /// List the current in-memory graphs and obtain handles for them.
    pub fn list_graphs(&mut self) -> Result<Vec<NativeGraphHandle>, StataError> {
        let (GraphicsResult::List { graphs }, _) =
            self.graph_request(GraphicsOperation::List {}, GraphReplyKind::List)?
        else {
            unreachable!("graph reply was checked by the reader")
        };
        Ok(graphs)
    }

    /// Detach a live graph from its worker. Preview failure does not discard a valid GPH.
    pub fn capture_graph(&mut self, handle: &NativeGraphHandle) -> Result<StataGraph, StataError> {
        let bytes = self.serialize_graph(handle)?.bytes;
        let mut graph =
            StataGraph::from_bytes(bytes).map_err(|e| StataError::Protocol(e.to_string()))?;
        graph.name = Some(handle.name().to_owned());
        match self.inspect_graph(handle) {
            Ok(properties) => {
                graph.title = Some(properties.title).filter(|s| !s.is_empty());
                graph.family = Some(properties.family).filter(|s| !s.is_empty());
            }
            Err(StataError::WorkerRejected { code, .. })
                if matches!(
                    code.as_str(),
                    "graph_inspect_failed" | "graph_metadata_failed"
                ) => {}
            Err(error) => return Err(error),
        }
        match self.render_graph(handle, GraphFormat::Svg) {
            Ok(svg) => graph
                .with_svg(svg.bytes)
                .map_err(|e| StataError::Protocol(e.to_string())),
            Err(StataError::WorkerRejected { code, .. })
                if matches!(
                    code.as_str(),
                    "graph_render_failed"
                        | "graph_display_failed"
                        | "graph_too_large"
                        | "invalid_graph_data"
                ) =>
            {
                Ok(graph)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn capture_recent_graphs(&mut self) -> GraphBatch {
        let mut batch = GraphBatch::default();
        if !self.supports_graphics() {
            return batch;
        }
        let handles = match self.graph_request(GraphicsOperation::Recent {}, GraphReplyKind::List) {
            Ok((GraphicsResult::List { graphs }, _)) => graphs,
            // Older graphics v2 workers support explicit capture only.
            Err(StataError::WorkerRejected { code, .. }) if code == "invalid_graphics_params" => {
                return batch;
            }
            Err(error) => {
                batch.errors.push(error.to_string());
                return batch;
            }
            _ => unreachable!("graph reply was checked by the reader"),
        };
        for handle in handles {
            match self.capture_graph(&handle) {
                Ok(graph) => {
                    if graph.to_svg().is_err() {
                        batch
                            .errors
                            .push(format!("{}: SVG preview unavailable", handle.name()));
                    }
                    batch.graphs.push(graph);
                }
                Err(error) => batch.errors.push(format!("{}: {error}", handle.name())),
            }
        }
        batch
    }

    /// Obtain a session-scoped handle for a case-sensitive graph name.
    pub fn get_graph(&mut self, name: impl Into<String>) -> Result<NativeGraphHandle, StataError> {
        let (GraphicsResult::Handle { handle }, _) = self.graph_request(
            GraphicsOperation::Get { name: name.into() },
            GraphReplyKind::Handle,
        )?
        else {
            unreachable!("graph reply was checked by the reader")
        };
        Ok(handle)
    }

    /// Import a trusted Live GPH into Stata under an unused name. Like graph use,
    /// this makes the imported graph current and invalidates earlier handles.
    /// Stata reopens and seeks the input, so only this explicit import needs a
    /// private temporary GPH. Normal capture and offline export do not.
    pub fn load_graph(
        &mut self,
        graph: &StataGraph,
        name: &str,
    ) -> Result<NativeGraphHandle, crate::execution::ExecutionError> {
        use std::io::Write;
        if !crate::graphics::valid_name(name) {
            return Err("Invalid Stata graph name".into());
        }
        if self
            .list_graphs()?
            .iter()
            .any(|handle| handle.name() == name)
        {
            return Err(format!("A graph named {name} already exists").into());
        }
        let mut file = tempfile::Builder::new().suffix(".gph").tempfile()?;
        file.write_all(graph.to_gph())?;
        let path = file
            .path()
            .to_str()
            .filter(|path| {
                !path.contains(['"', '`', '$', '\\']) && !path.chars().any(char::is_control)
            })
            .ok_or("Invalid temporary directory for Stata graph import")?;
        let result = self.execute(format!("quietly graph use \"{path}\", name({name})"))?;
        if result.return_code != 0 {
            return Err(format!(
                "Stata graph use failed (r({})): {}",
                result.return_code,
                result.output.trim()
            )
            .into());
        }
        // Detach the Stata object from the private filename before unlinking it.
        let result = self.execute(format!(".{name}.filename = \"\""))?;
        if result.return_code != 0 {
            return Err("Could not detach the imported graph from its temporary file".into());
        }
        self.get_graph(name).map_err(Into::into)
    }

    /// Drop a live graph after validating that the handle belongs to this generation.
    pub fn drop_graph(&mut self, handle: &NativeGraphHandle) -> Result<(), StataError> {
        self.inspect_graph(handle)?;
        let result = self.execute(format!("graph drop {}", handle.name()))?;
        if result.return_code != 0 {
            return Err(StataError::WorkerRejected {
                code: "graph_drop_failed".into(),
                message: result.output,
            });
        }
        Ok(())
    }

    /// Read supported properties of the existing native graph.
    pub fn inspect_graph(
        &mut self,
        handle: &NativeGraphHandle,
    ) -> Result<GraphProperties, StataError> {
        let (GraphicsResult::Properties { properties }, _) = self.graph_request(
            GraphicsOperation::Inspect {
                handle: handle.clone(),
            },
            GraphReplyKind::Properties,
        )?
        else {
            unreachable!("graph reply was checked by the reader")
        };
        Ok(properties)
    }

    /// Apply a supported edit and redraw the same native graph.
    pub fn edit_graph(
        &mut self,
        handle: &NativeGraphHandle,
        edit: GraphEdit,
    ) -> Result<(), StataError> {
        self.graph_request(
            GraphicsOperation::Edit {
                handle: handle.clone(),
                edit,
            },
            GraphReplyKind::Edited,
        )?;
        Ok(())
    }

    /// Serialize the existing graph as Live GPH in memory.
    pub fn serialize_graph(
        &mut self,
        handle: &NativeGraphHandle,
    ) -> Result<NativeGraphData, StataError> {
        let (_, bytes) = self.graph_request(
            GraphicsOperation::Serialize {
                handle: handle.clone(),
            },
            GraphReplyKind::Binary,
        )?;
        Ok(NativeGraphData {
            bytes: Arc::unwrap_or_clone(bytes),
        })
    }

    /// Return the native SVG or PDF rendering in memory.
    pub fn render_graph(
        &mut self,
        handle: &NativeGraphHandle,
        format: GraphFormat,
    ) -> Result<RenderedGraph, StataError> {
        let (_, bytes) = self.graph_request(
            GraphicsOperation::Render {
                handle: handle.clone(),
                format,
            },
            GraphReplyKind::Binary,
        )?;
        Ok(RenderedGraph {
            format,
            bytes: Arc::unwrap_or_clone(bytes),
        })
    }

    fn graph_request(
        &mut self,
        operation: GraphicsOperation,
        kind: GraphReplyKind,
    ) -> Result<GraphReply, StataError> {
        if self.worker.is_none() {
            return Err(StataError::Closed);
        }
        if !self.supports_graphics() {
            return Err(StataError::WorkerRejected {
                code: "unsupported_graphics_protocol".into(),
                message: "Worker did not advertise a compatible native graphics version".into(),
            });
        }
        let start = Instant::now();
        let timeout = self.config.request_timeout;
        let reply = Arc::new(OnceLock::new());
        let method = RequestMethod::Graphics(
            serde_json::to_value(GraphicsRequest {
                graphics_protocol_version: GRAPHICS_PROTOCOL_VERSION,
                operation,
            })
            .map_err(|error| StataError::Protocol(error.to_string()))?,
        );
        {
            let mut state = self.shared.lock();
            state.ensure_open()?;
            if state.active.is_some() {
                return Err(StataError::Busy);
            }
            let id = state.allocate_id()?;
            self.shared
                .send(&mut state, id, method, remaining(start, timeout))?;
            state.active = Some(ActiveTask {
                id,
                operation: ActiveOperation::Graph {
                    reply: Arc::clone(&reply),
                    kind,
                    bytes: Vec::new(),
                    next_sequence: 0,
                    end: None,
                },
            });
        }
        // The reader continues to drain an admitted operation after a caller times out.
        self.shared
            .wait(start, timeout, "waiting for Stata graphics", |_| {
                reply.get().cloned()
            })
    }

    /// Retrieve the most recently submitted task, even after it finishes.
    pub fn last_task(&self) -> Option<StataTask> {
        self.last_task.clone()
    }

    /// Shut down and reap the worker, allowing any admitted task to finish.
    ///
    /// If normal shutdown fails or exceeds its timeout, the worker is forcibly
    /// terminated and the original shutdown error is returned.
    pub fn shutdown(&mut self) -> Result<(), StataError> {
        if self.worker.is_none() {
            return Ok(());
        }
        let start = Instant::now();
        let timeout = self.config.shutdown_timeout;
        let result = self.request_shutdown(start, timeout).and_then(|()| {
            self.shared.lock().sender.close();
            let worker = self.worker.as_mut().ok_or(StataError::Closed)?;
            let status = worker
                .wait_timeout(remaining(start, timeout))
                .map_err(|error| StataError::transport(error, "waiting for Stata shutdown"))?;
            if !status.success() {
                return Err(StataError::WorkerExited);
            }
            // Drain any final execution message before closing task handles.
            self.shared
                .wait(start, timeout, "draining Stata shutdown", |state| {
                    if let Some(error) = &state.failure {
                        Some(Err(error.clone()))
                    } else if state.drained {
                        Some(Ok(()))
                    } else {
                        None
                    }
                })
        });
        let cleanup = self.terminate();
        result.and(cleanup)
    }

    /// Forcefully terminate and reap the worker, discarding its in-memory state.
    ///
    /// Outstanding task handles are woken with [StataError::Closed].
    pub fn terminate(&mut self) -> Result<(), StataError> {
        self.shared
            .finish(&mut self.shared.lock(), StataError::Closed);
        let result = self.worker.take().map_or(Ok(()), |mut worker| {
            worker
                .terminate()
                .map(|_| ())
                .map_err(|error| StataError::transport(error, "terminating Stata worker"))
        });
        if let Some(reader) = self.reader.take() {
            let joined = reader.join().map_err(|_| {
                StataError::Communication(io::Error::other("Stata session reader stopped").into())
            });
            return result.and(joined);
        }
        result
    }

    fn request_shutdown(&self, start: Instant, timeout: Duration) -> Result<(), StataError> {
        let reply = {
            let mut state = self.shared.lock();
            state.ensure_open()?;
            state.closing = true;
            self.shared.send_control(
                &mut state,
                ControlKind::Shutdown,
                remaining(start, timeout),
            )?
        };
        self.shared
            .wait_for_reply(reply, start, timeout, "requesting Stata shutdown")
    }
}

impl Drop for StataSession {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

impl StataTask {
    /// Distinguish a failed task from a temporary wait timeout.
    pub fn has_terminal_error(&self) -> bool {
        self.result.get().is_some_and(Result::is_err)
    }

    /// Return the task's identifier within its session.
    pub fn id(&self) -> TaskId {
        self.id
    }

    /// Wait for the command result using the session's request timeout.
    pub fn wait(&self) -> Result<StataResult, StataError> {
        self.wait_timeout(self.request_timeout)
    }

    /// Wait for the command result up to `timeout`.
    ///
    /// A timeout leaves the task running. It can be waited on or interrupted
    /// later. Once available, the same result is returned to every waiter.
    pub fn wait_timeout(&self, timeout: Duration) -> Result<StataResult, StataError> {
        self.shared.wait(
            Instant::now(),
            timeout,
            "waiting for Stata execution",
            |_| self.result.get().cloned(),
        )
    }

    /// Request a soft break for this task, waiting for it to start if needed.
    ///
    /// Success means the worker issued the break request. Use [Self::wait]
    /// to determine the command's outcome. A timeout does not cancel the
    /// command or establish whether the worker issued the break request.
    pub fn interrupt(&self) -> Result<(), StataError> {
        let start = Instant::now();
        let timeout = self.request_timeout;
        let reply = self
            .shared
            .wait(start, timeout, "waiting to interrupt Stata", |state| {
                if let Err(error) = state.ensure_open() {
                    return Some(Err(error));
                }
                match &state.active {
                    Some(ActiveTask {
                        id,
                        operation: ActiveOperation::Execute { started: true, .. },
                    }) if *id == self.id => Some(self.shared.send_control(
                        state,
                        ControlKind::Interrupt(self.id),
                        remaining(start, timeout),
                    )),
                    Some(active) if active.id == self.id => None,
                    _ => Some(Err(StataError::TaskFinished)),
                }
            })?;
        self.shared
            .wait_for_reply(reply, start, timeout, "waiting for Stata interrupt reply")
    }
}

impl StataOutput {
    /// Receive the next fragment using the session's request timeout.
    pub fn next_chunk(&mut self) -> Result<Option<OutputChunk>, StataError> {
        self.next_chunk_timeout(self.task.request_timeout)
    }

    /// Wait for the next fragment. A timeout leaves the stream usable.
    ///
    /// Buffered fragments are returned before a terminal error. Returns
    /// `Ok(None)` after all fragments of a successful execution are read.
    pub fn next_chunk_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<OutputChunk>, StataError> {
        self.task
            .shared
            .wait(Instant::now(), timeout, "waiting for Stata output", |_| {
                if let Ok(chunk) = self.receiver.try_recv() {
                    return Some(Ok(Some(chunk)));
                }
                self.task.result.get().map(|result| match result {
                    Ok(_) => Ok(None),
                    Err(error) => Err(error.clone()),
                })
            })
    }
}

impl State {
    fn started_output(&mut self, task_id: TaskId) -> Option<&mut OutputDispatch> {
        match self.active.as_mut() {
            Some(ActiveTask {
                id,
                operation:
                    ActiveOperation::Execute {
                        started: true,
                        output,
                        ..
                    },
            }) if *id == task_id => output.as_mut(),
            _ => None,
        }
    }

    fn ensure_open(&self) -> Result<(), StataError> {
        if let Some(error) = &self.failure {
            Err(error.clone())
        } else if self.closing {
            Err(StataError::Closed)
        } else {
            Ok(())
        }
    }

    fn allocate_id(&mut self) -> Result<RequestId, StataError> {
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .ok_or_else(|| StataError::Protocol("request ID space exhausted".into()))?;
        Ok(id)
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn wait<T>(
        &self,
        start: Instant,
        timeout: Duration,
        operation: &'static str,
        mut ready: impl FnMut(&mut State) -> Option<Result<T, StataError>>,
    ) -> Result<T, StataError> {
        let mut state = self.lock();
        loop {
            if let Some(result) = ready(&mut state) {
                return result;
            }
            let time_left = remaining(start, timeout);
            if time_left.is_zero() {
                return Err(StataError::Timeout(operation));
            }
            (state, _) = self
                .changed
                .wait_timeout(state, time_left)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn wait_for_reply(
        &self,
        (id, reply): (RequestId, Completion<()>),
        start: Instant,
        timeout: Duration,
        operation: &'static str,
    ) -> Result<(), StataError> {
        self.wait(start, timeout, operation, |state| {
            if let Some(result) = reply.get() {
                return Some(result.clone());
            }
            if let Some(error) = &state.failure {
                return Some(Err(error.clone()));
            }
            if remaining(start, timeout).is_zero() {
                state.controls.remove(&id);
                return Some(Err(StataError::Timeout(operation)));
            }
            None
        })
    }

    fn send_control(
        &self,
        state: &mut State,
        kind: ControlKind,
        timeout: Duration,
    ) -> Result<(RequestId, Completion<()>), StataError> {
        let id = state.allocate_id()?;
        let method = match kind {
            ControlKind::Interrupt(task_id) => RequestMethod::Interrupt { task_id },
            ControlKind::Shutdown => RequestMethod::Shutdown,
        };
        self.send(state, id, method, timeout)?;
        let reply = Arc::new(OnceLock::new());
        state.controls.insert(
            id,
            PendingControl {
                kind,
                reply: Arc::clone(&reply),
            },
        );
        Ok((id, reply))
    }

    fn send(
        &self,
        state: &mut State,
        id: RequestId,
        method: RequestMethod,
        timeout: Duration,
    ) -> Result<(), StataError> {
        let operation = "sending Stata request";
        if timeout.is_zero() {
            return Err(StataError::Timeout(operation));
        }
        let request = Request {
            version: PROTOCOL_VERSION,
            id,
            method,
        };
        if let Err(error) = state.sender.send_request(&request, timeout) {
            let error = StataError::transport(error, operation);
            // A failed write may have left a partial JSON frame.
            self.finish(state, error.clone());
            return Err(error);
        }
        Ok(())
    }

    fn finish(&self, state: &mut State, error: StataError) {
        if state.failure.is_none() {
            if let Some(active) = state.active.take() {
                match active.operation {
                    ActiveOperation::Execute { result, .. } => {
                        let _ = result.set(Err(error.clone()));
                    }
                    ActiveOperation::Graph { reply, .. } => {
                        let _ = reply.set(Err(error.clone()));
                    }
                }
            }
            state.controls.clear();
            state.sender.close();
            state.failure = Some(error);
            self.changed.notify_all();
        }
    }

    fn dispatch(&self, state: &mut State, message: WorkerMessage) -> Result<(), StataError> {
        match message {
            WorkerMessage::Event(event) => match event.event {
                EventKind::TaskStarted { task_id } => match state.active.as_mut() {
                    Some(ActiveTask {
                        id,
                        operation: ActiveOperation::Execute { started, .. },
                    }) if *id == task_id && !*started => *started = true,
                    _ => {
                        return Err(StataError::Protocol(format!(
                            "unexpected start for task {task_id}"
                        )));
                    }
                },
                EventKind::OutputChunk(chunk) => {
                    let output = state.started_output(chunk.task_id).ok_or_else(|| {
                        StataError::Protocol(format!(
                            "unexpected output for task {}",
                            chunk.task_id
                        ))
                    })?;
                    if output.ended {
                        return Err(StataError::Protocol(format!(
                            "output chunk after OutputEnd for task {}",
                            chunk.task_id
                        )));
                    }
                    let max_bytes = if output.version == JOURNAL_STREAMING_PROTOCOL_VERSION {
                        MAX_JOURNAL_BYTES
                    } else {
                        MAX_STREAM_BYTES
                    };
                    if output.next_sequence != chunk.sequence
                        || chunk.output.is_empty()
                        || chunk.output.len() > MAX_CHUNK_BYTES
                        || output.next_sequence >= MAX_STREAM_CHUNKS
                        || chunk.output.len() > max_bytes - output.total_bytes
                    {
                        return Err(StataError::Protocol(format!(
                            "invalid output chunk for task {}",
                            chunk.task_id
                        )));
                    }
                    output.next_sequence += 1;
                    output.total_bytes += chunk.output.len();
                    output.digest.update(chunk.output.as_bytes());
                    let _ = output.sender.send(chunk);
                }
                EventKind::OutputEnd {
                    task_id,
                    next_sequence,
                } => {
                    let output = state.started_output(task_id).ok_or_else(|| {
                        StataError::Protocol(format!("unexpected OutputEnd for task {task_id}"))
                    })?;
                    if output.ended {
                        return Err(StataError::Protocol(format!(
                            "duplicate OutputEnd for task {task_id}"
                        )));
                    }
                    if output.next_sequence != next_sequence {
                        return Err(StataError::Protocol(format!(
                            "invalid OutputEnd sequence for task {task_id}"
                        )));
                    }
                    output.ended = true;
                }
                EventKind::GraphChunk {
                    request_id,
                    sequence,
                    base64,
                } => {
                    let Some(ActiveTask {
                        id,
                        operation:
                            ActiveOperation::Graph {
                                kind: GraphReplyKind::Binary,
                                bytes,
                                next_sequence,
                                end,
                                ..
                            },
                    }) = state.active.as_mut()
                    else {
                        return Err(invalid_reply(request_id, "graphics chunk"));
                    };
                    if end.is_some()
                        || *id != request_id
                        || sequence != *next_sequence
                        || base64.len() > GRAPH_CHUNK_BYTES.div_ceil(3) * 4
                    {
                        return Err(invalid_reply(request_id, "graphics chunk"));
                    }
                    let chunk = STANDARD
                        .decode(base64)
                        .map_err(|_| invalid_reply(request_id, "graphics chunk encoding"))?;
                    if chunk.is_empty()
                        || chunk.len() > GRAPH_CHUNK_BYTES
                        || bytes.len() % GRAPH_CHUNK_BYTES != 0
                        || chunk.len() > MAX_GRAPH_BYTES - bytes.len()
                    {
                        return Err(invalid_reply(request_id, "graphics chunk size"));
                    }
                    bytes.extend_from_slice(&chunk);
                    *next_sequence += 1;
                }
                EventKind::GraphEnd {
                    request_id,
                    next_sequence,
                    size,
                    sha256,
                } => {
                    let Some(ActiveTask {
                        id,
                        operation:
                            ActiveOperation::Graph {
                                kind: GraphReplyKind::Binary,
                                bytes,
                                next_sequence: received,
                                end,
                                ..
                            },
                    }) = state.active.as_mut()
                    else {
                        return Err(invalid_reply(request_id, "graphics end"));
                    };
                    if *id != request_id
                        || end.is_some()
                        || *received != next_sequence
                        || size == 0
                        || size != bytes.len()
                        || sha256 != <[u8; 32]>::from(Sha256::digest(&*bytes))
                    {
                        return Err(invalid_reply(request_id, "graphics end"));
                    }
                    *end = Some((size, sha256));
                }
                EventKind::Ready { .. } => {
                    return Err(StataError::Protocol("duplicate Ready event".into()));
                }
            },
            WorkerMessage::Response(response) => {
                let id = response.id;
                if state.active.as_ref().is_some_and(|active| active.id == id) {
                    // Keep the operation registered if the reply is invalid so
                    // the reader can still wake its waiter with the protocol error.
                    let active = state.active.as_mut().unwrap();
                    match &mut active.operation {
                        ActiveOperation::Execute { result, output, .. } => {
                            let mut execution = match response.result {
                                ResponseResult::Execution {
                                    task_id,
                                    return_code,
                                    output,
                                } if task_id == id => Ok(StataResult {
                                    return_code,
                                    output,
                                }),
                                ResponseResult::Error { code, message } => {
                                    Err(StataError::WorkerRejected { code, message })
                                }
                                _ => return Err(invalid_reply(id, "execution")),
                            };
                            if let (Some(stream), Ok(result)) = (output, &mut execution) {
                                if !stream.ended {
                                    return Err(StataError::Protocol(format!(
                                        "execution response before OutputEnd for task {id}"
                                    )));
                                }
                                if stream.version == JOURNAL_STREAMING_PROTOCOL_VERSION {
                                    let receipt = journal_receipt(
                                        stream.total_bytes,
                                        stream.digest.clone().finalize().into(),
                                    );
                                    if result.output != receipt {
                                        return Err(invalid_reply(id, "journal length or digest"));
                                    }
                                    result.output.clear();
                                } else if stream.total_bytes != result.output.len() {
                                    return Err(StataError::Protocol(format!(
                                        "stream length differs from execution output for task {id}"
                                    )));
                                } else if stream.digest.clone().finalize()
                                    != Sha256::digest(result.output.as_bytes())
                                {
                                    return Err(StataError::Protocol(format!(
                                        "stream content differs from execution output for task {id}"
                                    )));
                                }
                            }
                            let _ = result.set(execution);
                        }
                        ActiveOperation::Graph {
                            reply,
                            kind,
                            bytes,
                            end,
                            ..
                        } => {
                            let graph_result = match response.result {
                                ResponseResult::Graphics(result) if kind.accepts(&result) => {
                                    if let GraphicsResult::Binary { size, sha256 } = &result
                                        && *end != Some((*size, *sha256))
                                    {
                                        return Err(invalid_reply(id, "graphics payload"));
                                    }
                                    Ok((result, Arc::new(std::mem::take(bytes))))
                                }
                                ResponseResult::Error { code, message }
                                    if bytes.is_empty() && end.is_none() =>
                                {
                                    Err(StataError::WorkerRejected { code, message })
                                }
                                _ => return Err(invalid_reply(id, "graphics")),
                            };
                            let _ = reply.set(graph_result);
                        }
                    }
                    state.active = None;
                } else if let Some(control) = state.controls.remove(&id) {
                    let result = match (control.kind, response.result) {
                        (
                            ControlKind::Interrupt(expected),
                            ResponseResult::InterruptAccepted { task_id },
                        ) if expected == task_id => Ok(()),
                        (ControlKind::Shutdown, ResponseResult::ShutdownAccepted) => Ok(()),
                        (_, ResponseResult::Error { code, message }) => {
                            Err(StataError::WorkerRejected { code, message })
                        }
                        _ => {
                            return Err(StataError::Protocol(format!(
                                "invalid control reply for request {id}"
                            )));
                        }
                    };
                    let _ = control.reply.set(result);
                } else if id == 0
                    || id >= state.next_id
                    || matches!(response.result, ResponseResult::Graphics(_))
                {
                    return Err(StataError::Protocol(format!(
                        "reply for unknown request {id}"
                    )));
                }
                // Older unmatched replies can arrive after a control timeout.
            }
        }
        self.changed.notify_all();
        Ok(())
    }
}

fn invalid_reply(id: RequestId, operation: &str) -> StataError {
    StataError::Protocol(format!("invalid {operation} reply for request {id}"))
}

fn read_messages(mut receiver: StataWorkerReceiver, shared: &Shared) {
    loop {
        let message = receiver.receive_message(READER_INTERVAL);
        let mut state = shared.lock();
        if state.failure.is_some() {
            return;
        }
        let error = match message {
            Ok(Some(message)) => match shared.dispatch(&mut state, message) {
                Ok(()) => continue,
                Err(error) => error,
            },
            Ok(None) if state.closing && state.active.is_none() && state.controls.is_empty() => {
                state.drained = true;
                shared.changed.notify_all();
                return;
            }
            Ok(None) => StataError::WorkerExited,
            Err(error) if error.kind() == io::ErrorKind::TimedOut => continue,
            Err(error) => StataError::transport(error, "reading Stata message"),
        };
        shared.finish(&mut state, error);
        return;
    }
}

fn remaining(start: Instant, timeout: Duration) -> Duration {
    timeout.saturating_sub(start.elapsed())
}

#[cfg(test)]
mod journal_tests {
    use super::*;
    use std::process::Command;

    // Check negotiation and final-frame verification without a Stata license.
    fn fixture(ending: &str) -> StataSession {
        let mut worker = Command::new("/bin/sh");
        worker.arg("-c").arg(r#"
printf '%s\n' '{"kind":"event","message":{"version":1,"event":"ready","data":{"pid":'"$$"'},"streaming":true,"streaming_protocol_version":2}}'
IFS= read -r request || exit 17
case "$request" in
    *'"method":"execute_streaming"'*'"streaming_protocol_version":2'*) ;;
    *) exit 18 ;;
esac
printf '%s\n' '{"kind":"event","message":{"version":1,"event":"task_started","data":{"task_id":1}}}'
printf '%s\n' '{"kind":"event","message":{"version":1,"event":"output_chunk","data":{"task_id":1,"sequence":0,"output":"alpha"}}}'
printf '%s\n' "$1"
IFS= read -r shutdown || exit 19
printf '%s\n' '{"kind":"response","message":{"version":1,"id":2,"type":"shutdown_accepted"}}'
"#).arg("fixture").arg(ending);
        StataSession::new(StataWorker::spawn_command(&mut worker).unwrap()).unwrap()
    }

    fn completion(receipt: &str, end: bool) -> String {
        let mut frames = String::new();
        if end {
            frames.push_str(r#"{"kind":"event","message":{"version":1,"event":"output_end","data":{"task_id":1,"next_sequence":1}}}"#);
            frames.push('\n');
        }
        frames.push_str(
            &serde_json::json!({
                "kind":"response","message":{"version":1,"id":1,"type":"execution",
                "data":{"task_id":1,"return_code":111,"output":receipt}}
            })
            .to_string(),
        );
        frames
    }

    #[test]
    fn journal_checks_end_and_digest_and_preserves_return_code() {
        let digest: [u8; 32] = Sha256::digest(b"alpha").into();
        let receipt = journal_receipt(5, digest);
        for ending in [
            completion(&receipt, false),
            completion(&journal_receipt(4, digest), true),
            completion(&journal_receipt(5, [0; 32]), true),
            completion("alpha", true),
        ] {
            let mut session = fixture(&ending);
            let (task, _) = session.execute_journaled("test".into()).unwrap();
            assert!(matches!(task.wait(), Err(StataError::Protocol(_))));
        }

        let mut session = fixture(&completion(&receipt, true));
        assert!(session.supports_journal_streaming());
        assert!(!session.supports_streaming());
        assert!(matches!(
            session.execute_streaming("must not run"),
            Err(StataError::WorkerRejected { .. })
        ));
        let (task, mut stream) = session.execute_journaled("test".into()).unwrap();
        assert_eq!(stream.next_chunk().unwrap().unwrap().output, "alpha");
        assert!(stream.next_chunk().unwrap().is_none());
        let result = task.wait().unwrap();
        assert_eq!(result.return_code, 111);
        assert!(result.output.is_empty());
        session.shutdown().unwrap();
    }

    #[test]
    fn journal_partial_capture_failure_is_not_reported_as_success() {
        let mut session = fixture(
            r#"{"kind":"response","message":{"version":1,"id":1,"type":"error","data":{"code":"output_limit","message":"too large"}}}"#,
        );
        let (task, mut stream) = session.execute_journaled("test".into()).unwrap();
        assert_eq!(stream.next_chunk().unwrap().unwrap().output, "alpha");
        assert!(
            matches!(stream.next_chunk(),Err(StataError::WorkerRejected{code,..}) if code=="output_limit")
        );
        assert!(
            matches!(task.wait(),Err(StataError::WorkerRejected{code,..}) if code=="output_limit")
        );
        session.shutdown().unwrap();
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    #[ignore = "requires licensed verified STATA_APP_PATH and STATA_TEST_WORKER_PATH"]
    fn journal_delivers_more_than_eight_mib_once() {
        use crate::discovery::{DiscoveryTrait, StataDiscovery};
        let dir = tempfile::tempdir().unwrap();
        let mut config = StataWorkerConfig::new(
            std::env::var_os("STATA_TEST_WORKER_PATH").unwrap(),
            StataDiscovery.load_from_env().unwrap(),
        );
        config.current_dir = Some(dir.path().to_owned());
        let script = r#"quietly {
    forvalues i=1/100000 {
        noisily display _dup(96) char(88)
    }
}
"#;
        std::fs::write(dir.path().join("long.do"), script).unwrap();
        let mut session = StataSession::spawn_journaled(&config, Default::default()).unwrap();
        assert!(session.supports_journal_streaming());
        let (task, mut output) = session.execute_journaled("do long.do".into()).unwrap();
        let mut total = 0usize;
        let mut next = 0;
        while let Some(chunk) = output.next_chunk().unwrap() {
            assert_eq!(chunk.sequence, next);
            next += 1;
            assert!(chunk.output.len() <= MAX_CHUNK_BYTES);
            total += chunk.output.matches('X').count();
        }
        let reply = task.wait().unwrap();
        assert_eq!(reply.return_code, 0);
        assert_eq!(total, 9_600_000);
        assert!(reply.output.is_empty());
        assert_eq!(session.execute("display 42").unwrap().output.trim(), "42");
        session.shutdown().unwrap();
    }
}
