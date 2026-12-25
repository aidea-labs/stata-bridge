use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::os::fd::{AsFd, AsRawFd};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery, StataEdition, StataInstallation};
use stata_bridge::graphics::{GraphExportOptions, GraphFailure, GraphStore};
use stata_bridge::ipc::{read_message, write_message};
use stata_bridge::protocol::*;
use stata_bridge::runtime::{StataInterruptHandle, StataRuntime};

struct Task {
    request_id: RequestId,
    operation: Operation,
}

enum Operation {
    Execute {
        id: TaskId,
        command: String,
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

struct Connection {
    tasks: Mutex<Tasks>,
    writer: Mutex<BufWriter<File>>,
}

impl Connection {
    fn send(&self, message: WorkerMessage) -> io::Result<()> {
        write_message(&mut *self.writer.lock().unwrap(), &message)
    }

    fn event(&self, event: EventKind) -> io::Result<()> {
        self.send(WorkerMessage::Event(Event {
            version: PROTOCOL_VERSION,
            event,
        }))
    }

    fn respond(&self, id: RequestId, result: ResponseResult) -> io::Result<()> {
        self.send(WorkerMessage::Response(Response {
            version: PROTOCOL_VERSION,
            id,
            result,
        }))
    }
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
) -> io::Result<()> {
    let mut reader = BufReader::new(input);
    while let Some(request) = read_message::<_, Request>(&mut reader)? {
        let id = request.id;
        if request.version != PROTOCOL_VERSION {
            connection.respond(
                id,
                error("unsupported_version", "Unsupported protocol version"),
            )?;
            continue;
        }

        // Keep task validation, the break request, and its response ordered
        // with respect to completion and admission of the next task.
        // Do not hold the writer lock while calling request_break: the
        // runtime's start callback writes while holding the break gate.
        let mut tasks = connection.tasks.lock().unwrap();
        let result = match request.method {
            RequestMethod::Execute { task_id, command } => {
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
                connection.respond(id, ResponseResult::ShutdownAccepted)?;
                break;
            }
        };
        connection.respond(id, result)?;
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
    let (input, output) = protocol_streams()?;
    let installation = installation()?;

    // The main thread owns Stata from initialization through shutdown.
    // Configure its process environment before starting the control thread.
    let mut runtime = unsafe { StataRuntime::new(installation)? };
    unsafe { runtime.initialize()? };
    let interrupt = runtime
        .interrupt_handle()
        .map_err(|error| error.to_string());

    let connection = Arc::new(Connection {
        tasks: Mutex::default(),
        writer: Mutex::new(BufWriter::new(output)),
    });
    connection.event(EventKind::Ready {
        pid: std::process::id(),
    })?;

    let (execute, commands) = mpsc::sync_channel(1);
    let control_thread = thread::Builder::new().name("stata-control".into()).spawn({
        let connection = Arc::clone(&connection);
        move || control(&connection, input, execute, interrupt)
    })?;

    let mut graphs = GraphStore::default();
    for task in commands {
        let response = match task.operation {
            Operation::Execute { id, command } => {
                let result = unsafe {
                    runtime.execute_with_start(&command, || {
                        connection.event(EventKind::TaskStarted { task_id: id })
                    })
                };
                match result {
                    Ok(result) => ResponseResult::Execution {
                        task_id: id,
                        return_code: result.return_code,
                        output: result.output,
                    },
                    Err(failure) => error("execution_error", failure.to_string()),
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

        // Publish completion before the control thread can admit another task.
        let mut tasks = connection.tasks.lock().unwrap();
        tasks.active = None;
        connection.respond(task.request_id, response)?;
    }

    // Shutdown and EOF stop admission and drain the one admitted task.
    // Join the control thread to drop its handle before native shutdown,
    // which may exit the process without returning.
    control_thread
        .join()
        .map_err(|_| io::Error::other("Stata control thread panicked"))??;
    drop(connection);
    drop(graphs);
    unsafe { runtime.shutdown()? };
    Ok(())
}
