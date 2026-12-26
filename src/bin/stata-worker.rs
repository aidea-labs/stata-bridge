use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader};
use std::os::fd::{AsFd, AsRawFd};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery, StataEdition, StataInstallation};
use stata_bridge::graphics::{GraphExportOptions, GraphFailure, GraphStore};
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
    ListGraphs,
    ExportGraph {
        name: String,
        options: GraphExportOptions,
    },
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
) -> io::Result<()> {
    let mut reader = BufReader::new(input);
    while let Some(request) = read_message::<_, Request>(&mut reader)? {
        connection.outbox.wait_for_control_slot();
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
                if *streaming_protocol_version != Some(STREAMING_PROTOCOL_VERSION) {
                    let message = match streaming_protocol_version {
                        Some(version) => format!(
                            "Requested streaming protocol version {version}; required version is {STREAMING_PROTOCOL_VERSION}"
                        ),
                        None => format!(
                            "Streaming request must select streaming protocol version {STREAMING_PROTOCOL_VERSION}"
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
            method @ (RequestMethod::ListGraphs | RequestMethod::ExportGraph { .. }) => {
                if tasks.active.is_some() {
                    error("worker_busy", "A task is already running")
                } else {
                    let operation = match method {
                        RequestMethod::ListGraphs => Operation::ListGraphs,
                        RequestMethod::ExportGraph { name, options } => {
                            Operation::ExportGraph { name, options }
                        }
                        _ => unreachable!("matched a graph method"),
                    };
                    tasks.active = Some(Active::Graph);
                    execute
                        .try_send(Task {
                            request_id: id,
                            operation,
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (input, mut output) = protocol_streams()?;
    set_nonblocking(&output)?;
    let installation = installation()?;

    // The main thread owns Stata from initialization through shutdown.
    // Configure its process environment before starting the control thread.
    let mut runtime = unsafe { StataRuntime::new(installation)? };
    unsafe { runtime.initialize()? };
    let interrupt = runtime
        .interrupt_handle()
        .map_err(|error| error.to_string());

    let streaming = runtime.supports_streaming();
    let connection = Arc::new(Connection::default());
    connection.outbox.task(
        WorkerMessage::Event(Event {
            version: PROTOCOL_VERSION,
            streaming: Some(streaming),
            streaming_protocol_version: streaming.then_some(STREAMING_PROTOCOL_VERSION),
            event: EventKind::Ready {
                pid: std::process::id(),
            },
        }),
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
        move || control(&connection, input, execute, interrupt, streaming)
    })?;

    let mut graphs = GraphStore::default();
    for task in commands {
        let result = match task.operation {
            Operation::Execute {
                id,
                command,
                streaming,
            } => {
                let on_start = || {
                    connection.event(EventKind::TaskStarted { task_id: id });
                    Ok(())
                };
                let mut sequence = 0;
                let result = unsafe {
                    if streaming {
                        runtime.execute_streaming(&command, on_start, |output| {
                            connection.event(EventKind::OutputChunk(OutputChunk {
                                task_id: id,
                                sequence,
                                output: output.to_owned(),
                            }));
                            sequence += 1;
                            Ok(())
                        })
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
            Operation::ListGraphs => unsafe { GraphStore::list(&mut runtime) }
                .map(|graphs| ResponseResult::GraphList { graphs })
                .unwrap_or_else(graph_error),
            Operation::ExportGraph { name, options } => {
                unsafe { graphs.export(&mut runtime, &name, options) }
                    .map(|artifact| ResponseResult::GraphExport { artifact })
                    .unwrap_or_else(graph_error)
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
