use std::io::{self, BufReader, BufWriter};

use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery};
use stata_bridge::ipc::{read_message, write_message};
use stata_bridge::protocol::*;
use stata_bridge::runtime::StataRuntime;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Load environment variables.
    dotenvy::dotenv().ok();

    // Discover the Stata installation.
    let installation = StataDiscovery
        .load_from_env()
        .ok_or("Stata installation not found")?;

    // Create and initialize the runtime.
    let mut runtime = unsafe { StataRuntime::new(installation)? };

    unsafe {
        runtime.initialize()?;
    }

    // Create IPC reader and writer.
    let mut reader = BufReader::new(io::stdin().lock());
    let mut writer = BufWriter::new(io::stdout().lock());

    // Notify the host that the worker is ready.
    write_message(
        &mut writer,
        &WorkerMessage::Event(Event {
            version: PROTOCOL_VERSION,
            event: EventKind::Ready {
                pid: std::process::id(),
            },
        }),
    )?;

    // Process incoming requests.
    while let Some(request) = read_message::<_, Request>(&mut reader)? {
        let id = request.id;

        // Validate the protocol version.
        let result = if request.version != PROTOCOL_VERSION {
            ResponseResult::Error {
                code: "unsupported_version".into(),
                message: "Unsupported protocol version".into(),
            }
        } else {
            match request.method {
                RequestMethod::Execute { task_id, command } => {
                    match unsafe { runtime.execute(&command) } {
                        Ok(result) => ResponseResult::Execution {
                            task_id,
                            return_code: result.return_code,
                            output: result.output,
                        },
                        Err(error) => ResponseResult::Error {
                            code: "execution_error".into(),
                            message: error.to_string(),
                        },
                    }
                }

                RequestMethod::Ping => ResponseResult::Pong,

                RequestMethod::Interrupt { .. } => ResponseResult::Error {
                    code: "not_supported".into(),
                    message: "Interrupt IPC is not implemented yet".into(),
                },

                RequestMethod::Shutdown => {
                    // Acknowledge before Stata terminates the process.
                    write_message(
                        &mut writer,
                        &WorkerMessage::Response(Response {
                            version: PROTOCOL_VERSION,
                            id,
                            result: ResponseResult::ShutdownAccepted,
                        }),
                    )?;

                    break;
                }
            }
        };

        // Send the response to the host.
        write_message(
            &mut writer,
            &WorkerMessage::Response(Response {
                version: PROTOCOL_VERSION,
                id,
                result,
            }),
        )?;
    }

    // Shut down when requested or when stdin is closed.
    unsafe {
        runtime.shutdown()?;
    }

    Ok(())
}
