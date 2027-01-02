use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader};
use std::os::fd::{AsFd, AsRawFd};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery, StataEdition, StataInstallation};
#[cfg(windows)]
use stata_bridge::graphics::windows_graph_capture_verified;
use stata_bridge::graphics::{GraphFailure, WorkerGraphics, native_graph_capture_available};
use stata_bridge::ipc::read_message;
use stata_bridge::protocol::*;
use stata_bridge::runtime::{StataInterruptHandle, StataRuntime};
use stata_bridge::worker::{set_nonblocking, write_worker_message};

#[path = "stata-worker/outbox.rs"]
mod outbox;
use outbox::Outbox;

struct Task {
    request_id: RequestId,
    operation: Operation,
}

enum Operation {
    Execute {
        id: TaskId,
        command: String,
        streaming: bool,
    },
    Graphics(GraphicsOperation),
}

#[derive(PartialEq, Eq)]
enum Active {
    Execute(TaskId),
    Graph,
}

#[derive(Default)]
struct Tasks {
    active: Option<Active>,
    used: HashSet<TaskId>,
}

#[derive(Default)]
struct Connection {
    tasks: Mutex<Tasks>,
    outbox: Outbox,
}

impl Connection {
    fn event(&self, event: EventKind) {
        self.outbox.task(
            WorkerMessage::Event(Event {
                version: PROTOCOL_VERSION,
                streaming: None,
                streaming_protocol_version: None,
                graphics_protocol_version: None,
                event,
            }),
            false,
        );
    }

    fn respond(&self, id: RequestId, result: ResponseResult) {
        self.outbox.control(response(id, result));
    }
}

fn response(id: RequestId, result: ResponseResult) -> WorkerMessage {
    WorkerMessage::Response(Response {
        version: PROTOCOL_VERSION,
        id,
        result,
    })
}

fn protocol_streams() -> io::Result<(File, File)> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let input = stdin.as_fd().try_clone_to_owned()?;
    let output = stdout.as_fd().try_clone_to_owned()?;
    let null = File::options().read(true).write(true).open("/dev/null")?;

    // Reserve the close-on-exec copies for IPC before loading Stata.
    // Native code cannot consume requests or print into the protocol pipe
    // through stdin or stdout. Command output comes from Stata's buffer.
    for fd in [stdin.as_raw_fd(), stdout.as_raw_fd()] {
        if unsafe { libc::dup2(null.as_raw_fd(), fd) } == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok((File::from(input), File::from(output)))
}

fn error(code: &str, message: impl Into<String>) -> ResponseResult {
    ResponseResult::Error {
        code: code.into(),
        message: message.into(),
    }
}

fn control(
    connection: &Connection,
    input: File,
    execute: mpsc::SyncSender<Task>,
    interrupt: Result<StataInterruptHandle, String>,
    streaming_supported: bool,
    stream_version: u32,
    graphics_supported: bool,
) -> io::Result<()> {
    let mut reader = BufReader::new(input);
    while let Some(value) = read_message::<_, serde_json::Value>(&mut reader)? {
        connection.outbox.wait_for_control_slot();
        let id = value.get("id").and_then(serde_json::Value::as_u64);
        let request: Request = match serde_json::from_value(value) {
            Ok(request) => request,
            Err(cause) => {
                if let Some(id) = id {
                    connection.respond(id, error("invalid_request", cause.to_string()));
                    continue;
                }
                return Err(io::Error::new(io::ErrorKind::InvalidData, cause));
            }
        };
        let id = request.id;
        if request.version != PROTOCOL_VERSION {
            connection.respond(
                id,
                error("unsupported_version", "Unsupported protocol version"),
            );
            continue;
        }

        let streaming = match &request.method {
            RequestMethod::ExecuteStreaming {
                streaming_protocol_version,
                ..
            } => {
                if *streaming_protocol_version != Some(stream_version) {
                    let message = match streaming_protocol_version {
                        Some(version) => format!(
                            "Requested streaming protocol version {version}; required version is {stream_version}"
                        ),
                        None => format!(
                            "Streaming request must select streaming protocol version {stream_version}"
                        ),
                    };
                    connection.respond(id, error("unsupported_streaming_protocol", message));
                    continue;
                }
                if !streaming_supported {
                    connection.respond(id, error(
                        "streaming_not_supported",
                        "Streaming requires the verified macOS ARM64 StataNow MP 19.5.015 library",
                    ));
                    continue;
                }
                true
            }
            _ => false,
        };

        // Keep task validation, the break request, and its response ordered
        // with respect to completion and admission of the next task.
        // Enqueue replies without waiting for the output pipe.
        let mut tasks = connection.tasks.lock().unwrap();
        let result = match request.method {
            RequestMethod::Execute { task_id, command }
            | RequestMethod::ExecuteStreaming {
                task_id, command, ..
            } => {
                if tasks.active.is_some() {
                    error("worker_busy", "A task is already running")
                } else if !tasks.used.insert(task_id) {
                    error("duplicate_task_id", "Task IDs cannot be reused")
                } else {
                    tasks.active = Some(Active::Execute(task_id));
                    // There can only be one admitted task, including the
                    // handoff to the runtime thread.
                    execute
                        .try_send(Task {
                            request_id: id,
                            operation: Operation::Execute {
                                id: task_id,
                                command,
                                streaming,
                            },
                        })
                        .map_err(io::Error::other)?;
                    continue;
                }
            }
            RequestMethod::Graphics(params) => {
                let request: GraphicsRequest = match serde_json::from_value(params) {
                    Ok(request) => request,
                    Err(cause) => {
                        connection.respond(id, error("invalid_graphics_params", cause.to_string()));
                        continue;
                    }
                };
                if let Err(failure) = WorkerGraphics::validate(&request.operation) {
                    connection.respond(id, graph_error(failure));
                    continue;
                }
                if !graphics_supported
                    || request.graphics_protocol_version != GRAPHICS_PROTOCOL_VERSION
                {
                    error(
                        "unsupported_graphics_protocol",
                        "Select the graphics version offered on Ready",
                    )
                } else if tasks.active.is_some() {
                    error("worker_busy", "A task is already running")
                } else {
                    tasks.active = Some(Active::Graph);
                    execute
                        .try_send(Task {
                            request_id: id,
                            operation: Operation::Graphics(request.operation),
                        })
                        .map_err(io::Error::other)?;
                    continue;
                }
            }
            RequestMethod::Interrupt { task_id } => {
                if tasks.active != Some(Active::Execute(task_id)) {
                    error("task_not_active", "No active task matches this Task ID")
                } else {
                    match &interrupt {
                        // Cross-thread break is supported here based on the
                        // isolated macOS StataNow MP 19.5 tests. This is not
                        // a vendor guarantee for other builds or call races.
                        Ok(handle) if unsafe { handle.request_break() } => {
                            ResponseResult::InterruptAccepted { task_id }
                        }
                        Ok(_) => error(
                            "interrupt_unavailable",
                            "The task is outside native execution or already has a break request",
                        ),
                        Err(message) => error("not_supported", message.as_str()),
                    }
                }
            }
            RequestMethod::Ping => ResponseResult::Pong,
            RequestMethod::Shutdown => {
                connection.respond(id, ResponseResult::ShutdownAccepted);
                break;
            }
        };
        connection.respond(id, result);
    }
    Ok(())
}

fn graphics_result(
    connection: &Connection,
    request_id: RequestId,
    output: GraphicsOutput,
) -> ResponseResult {
    let result = match output {
        GraphicsOutput::List { graphs } => GraphicsResult::List { graphs },
        GraphicsOutput::Handle { handle } => GraphicsResult::Handle { handle },
        GraphicsOutput::Properties { properties } => GraphicsResult::Properties { properties },
        GraphicsOutput::Edited => GraphicsResult::Edited,
        GraphicsOutput::Bytes(bytes) => {
            for (sequence, bytes) in bytes.chunks(GRAPH_CHUNK_BYTES).enumerate() {
                connection.event(EventKind::GraphChunk {
                    request_id,
                    sequence,
                    base64: STANDARD.encode(bytes),
                });
            }
            let sha256 = Sha256::digest(&bytes).into();
            connection.event(EventKind::GraphEnd {
                request_id,
                next_sequence: bytes.len().div_ceil(GRAPH_CHUNK_BYTES),
                size: bytes.len(),
                sha256,
            });
            GraphicsResult::Binary {
                size: bytes.len(),
                sha256,
            }
        }
    };
    ResponseResult::Graphics(result)
}

fn graph_error(failure: GraphFailure) -> ResponseResult {
    error(failure.code, failure.message)
}

fn installation() -> Result<StataInstallation, Box<dyn std::error::Error>> {
    use std::env::{var, var_os};

    if let Some(install_dir) = var_os("STATA_BRIDGE_INSTALL_DIR") {
        let edition = match var("STATA_BRIDGE_EDITION")?.as_str() {
            "MP" => StataEdition::MP,
            "SE" => StataEdition::SE,
            "BE" => StataEdition::BE,
            "IC" => StataEdition::IC,
            _ => return Err("Invalid Stata edition in worker configuration".into()),
        };
        return Ok(StataInstallation {
            entry_path: var_os("STATA_BRIDGE_ENTRY_PATH")
                .ok_or("Missing worker Stata entry path")?
                .into(),
            install_dir: install_dir.into(),
            executable: var_os("STATA_BRIDGE_EXECUTABLE")
                .ok_or("Missing worker Stata executable")?
                .into(),
            version: var("STATA_BRIDGE_VERSION")?,
            edition,
            library: var_os("STATA_BRIDGE_LIBRARY").map(Into::into),
            license: var_os("STATA_BRIDGE_LICENSE").map(Into::into),
        });
    }

    dotenvy::dotenv().ok();
    StataDiscovery
        .load_from_env()
        .ok_or_else(|| "Stata installation not found".into())
}

fn ready(pid: u32, streaming: bool, stream_version: u32, graphics: bool) -> WorkerMessage {
    WorkerMessage::Event(Event {
        version: PROTOCOL_VERSION,
        streaming: Some(streaming),
        streaming_protocol_version: streaming.then_some(stream_version),
        graphics_protocol_version: graphics.then_some(GRAPHICS_PROTOCOL_VERSION),
        event: EventKind::Ready { pid },
    })
}

#[cfg(test)]
mod capability_tests {
    use super::*;

    #[test]
    fn ready_has_no_optional_protocols_when_the_runtime_is_unverified() {
        let WorkerMessage::Event(event) =
            ready(42, false, JOURNAL_STREAMING_PROTOCOL_VERSION, false)
        else {
            panic!("expected Ready");
        };
        assert_eq!(event.streaming, Some(false));
        assert_eq!(event.streaming_protocol_version, None);
        assert_eq!(event.graphics_protocol_version, None);
        assert!(matches!(event.event, EventKind::Ready { pid: 42 }));
    }

    #[test]
    fn verified_graphics_can_be_advertised_without_native_streaming() {
        let WorkerMessage::Event(event) =
            ready(42, false, JOURNAL_STREAMING_PROTOCOL_VERSION, true)
        else {
            panic!("expected Ready");
        };
        assert_eq!(event.streaming, Some(false));
        assert_eq!(event.streaming_protocol_version, None);
        assert_eq!(
            event.graphics_protocol_version,
            Some(GRAPHICS_PROTOCOL_VERSION)
        );
    }

    #[test]
    fn verified_streaming_can_be_advertised_without_native_graph_capture() {
        let WorkerMessage::Event(event) = ready(42, true, STREAMING_PROTOCOL_VERSION, false) else {
            panic!("expected Ready");
        };
        assert_eq!(
            event.streaming_protocol_version,
            Some(STREAMING_PROTOCOL_VERSION)
        );
        assert_eq!(event.graphics_protocol_version, None);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (input, mut output) = protocol_streams()?;
    set_nonblocking(&output)?;
    let installation = installation()?;
    #[cfg(windows)]
    let graphics_verified = windows_graph_capture_verified(&installation);

    // The main thread owns Stata from initialization through shutdown.
    // Configure its process environment before starting the control thread.
    let mut runtime = unsafe { StataRuntime::new(installation)? };
    unsafe { runtime.initialize()? };
    let interrupt = runtime
        .interrupt_handle()
        .map_err(|error| error.to_string());

    let streaming = runtime.supports_streaming();
    #[cfg(not(windows))]
    let graphics_verified = streaming;
    // A normal SDK worker only offers v1. The CLI opts in before startup;
    // each command must explicitly select the offered version as well.
    let journal = std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--journal-stream");
    let stream_version = if journal {
        JOURNAL_STREAMING_PROTOCOL_VERSION
    } else {
        STREAMING_PROTOCOL_VERSION
    };
    // Unix graphics use the same verified runtime as streaming. Windows
    // uses private files and its own verified Stata build.
    let mut session_id = [0; 16];
    let graphics = graphics_verified
        && native_graph_capture_available()
        && getrandom::fill(&mut session_id).is_ok();
    let connection = Arc::new(Connection::default());
    connection.outbox.task(
        ready(std::process::id(), streaming, stream_version, graphics),
        false,
    );
    let writer = thread::Builder::new()
        .name("stata-ipc-writer".into())
        .spawn({
            let connection = Arc::clone(&connection);
            move || {
                while let Some((message, finished)) = connection.outbox.next() {
                    if finished {
                        // The final frame is now in the writer's hands.
                        // Admission can resume without waiting for the pipe.
                        connection.tasks.lock().unwrap().active = None;
                    }
                    if let Err(error) =
                        write_worker_message(&mut output, &message, Duration::from_secs(10))
                    {
                        eprintln!("Stata worker IPC write failed: {error}");
                        // A failed write may have emitted part of a frame.
                        // Terminate the connection even if native code is still running.
                        std::process::exit(1);
                    }
                }
            }
        })?;

    let (execute, commands) = mpsc::sync_channel(1);
    let control_thread = thread::Builder::new().name("stata-control".into()).spawn({
        let connection = Arc::clone(&connection);
        move || {
            control(
                &connection,
                input,
                execute,
                interrupt,
                streaming,
                stream_version,
                graphics,
            )
        }
    })?;

    let mut graphs = WorkerGraphics::new(session_id);
    for task in commands {
        let result = match task.operation {
            Operation::Execute {
                id,
                command,
                streaming,
            } => {
                graphs.invalidate();
                if journal && graphics {
                    unsafe { graphs.begin_run(&mut runtime) };
                }
                let on_start = || {
                    connection.event(EventKind::TaskStarted { task_id: id });
                    Ok(())
                };
                let mut sequence = 0;
                let result = unsafe {
                    if streaming {
                        let emit = |output: &str| {
                            connection.event(EventKind::OutputChunk(OutputChunk {
                                task_id: id,
                                sequence,
                                output: output.to_owned(),
                            }));
                            sequence += 1;
                            Ok(())
                        };
                        if journal {
                            runtime.execute_journaled(&command, on_start, emit)
                        } else {
                            runtime.execute_streaming(&command, on_start, emit)
                        }
                    } else {
                        runtime.execute_with_start(&command, on_start)
                    }
                };
                match result {
                    Ok(result) => {
                        // Streaming returns only after the reader has drained the
                        // native tail and joined. Capture errors send no terminator.
                        if streaming {
                            connection.event(EventKind::OutputEnd {
                                task_id: id,
                                next_sequence: sequence,
                            });
                        }
                        ResponseResult::Execution {
                            task_id: id,
                            return_code: result.return_code,
                            output: result.output,
                        }
                    }
                    Err(cause) => {
                        let code = if cause
                            .downcast_ref::<io::Error>()
                            .is_some_and(|error| error.kind() == io::ErrorKind::FileTooLarge)
                        {
                            "output_limit"
                        } else {
                            "execution_error"
                        };
                        error(code, cause.to_string())
                    }
                }
            }
            Operation::Graphics(operation) => {
                match unsafe { graphs.run(&mut runtime, operation) } {
                    Ok(result) => graphics_result(&connection, task.request_id, result),
                    Err(failure) => graph_error(failure),
                }
            }
        };

        // Serialize the completion barrier with control replies and keep the
        // slot occupied until the writer takes the final frame.
        let _tasks = connection.tasks.lock().unwrap();
        connection
            .outbox
            .task(response(task.request_id, result), true);
    }

    // Stop admission, then flush replies and task output before native shutdown.
    let control_result = control_thread
        .join()
        .map_err(|_| io::Error::other("Stata control thread panicked"));
    connection.outbox.close();
    writer
        .join()
        .map_err(|_| io::Error::other("Stata IPC writer panicked"))?;
    control_result??;
    drop(graphs);
    unsafe { runtime.shutdown()? };
    Ok(())
}
