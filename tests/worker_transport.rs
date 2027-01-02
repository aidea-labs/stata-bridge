//! This native test executable can also act as a child with clean stdout.
//! No shell or licensed Stata installation is involved.
use std::{
    env,
    fs::File,
    io::{self, BufReader, Read, Write},
    process::Command,
    thread,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use stata_bridge::{
    StataError, StataSession,
    ipc::{MAX_IPC_FRAME_BYTES, read_message, write_message},
    protocol::{
        Event, EventKind, JOURNAL_STREAMING_PROTOCOL_VERSION, OutputChunk, PROTOCOL_VERSION,
        Request, RequestMethod, Response, ResponseResult, WorkerMessage,
    },
    worker::{StataWorker, protocol_streams, set_nonblocking, write_worker_message},
};

const LIMIT: Duration = Duration::from_secs(10);
const SHORT: Duration = Duration::from_millis(500);

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--worker-fixture") {
        fixture(&args[1]).unwrap();
        return;
    }
    let tests: &[(&str, fn())] = &[
        (
            "orders_responses_and_observes_clean_eof",
            orders_responses_and_observes_clean_eof,
        ),
        (
            "resumes_a_partial_read_after_timeout",
            resumes_a_partial_read_after_timeout,
        ),
        (
            "rejects_mid_frame_eof_and_overflow",
            rejects_mid_frame_eof_and_overflow,
        ),
        (
            "stalled_host_and_worker_writes_expire",
            stalled_host_and_worker_writes_expire,
        ),
        (
            "buffered_execution_can_be_interrupted",
            buffered_execution_can_be_interrupted,
        ),
        (
            "journal_checks_completion_and_receipt",
            journal_checks_completion_and_receipt,
        ),
        (
            "journal_propagates_capture_failure",
            journal_propagates_capture_failure,
        ),
        (
            "reaps_a_stalled_child_on_drop",
            reaps_a_stalled_child_on_drop,
        ),
    ];
    let filter = args.iter().find(|arg| !arg.starts_with('-'));
    for (name, run) in tests {
        if filter.is_some_and(|filter| !name.contains(filter.as_str())) {
            continue;
        }
        if args.iter().any(|arg| arg == "--list") {
            println!("{name}: test");
            continue;
        }
        run();
        println!("{name}: ok");
    }
}

fn message(id: u64, result: ResponseResult) -> WorkerMessage {
    WorkerMessage::Response(Response {
        version: PROTOCOL_VERSION,
        id,
        result,
    })
}

fn event(event: EventKind) -> WorkerMessage {
    WorkerMessage::Event(Event {
        version: PROTOCOL_VERSION,
        streaming: Some(false),
        streaming_protocol_version: None,
        graphics_protocol_version: None,
        event,
    })
}

fn fixture(mode: &str) -> io::Result<()> {
    // No other thread has started in this process.
    let (input, mut output) = unsafe { protocol_streams()? };
    // Neither Rust/Win32 nor C standard output should reach the JSON pipe.
    io::stdout().write_all(b"Rust stdout noise\n")?;
    io::stdout().flush()?;
    let data = b"C stdout noise\n";
    assert!(unsafe { libc::write(1, data.as_ptr().cast(), data.len() as _) } > 0);
    let mut input = BufReader::new(input);
    let journal = mode.starts_with("journal-");
    write_message(
        &mut output,
        &WorkerMessage::Event(Event {
            version: PROTOCOL_VERSION,
            streaming: Some(journal),
            streaming_protocol_version: journal.then_some(JOURNAL_STREAMING_PROTOCOL_VERSION),
            graphics_protocol_version: None,
            event: EventKind::Ready {
                pid: std::process::id(),
            },
        }),
    )?;
    match mode {
        "partial" => {
            let first = read_message::<_, Request>(&mut input)?.unwrap();
            let frame = serde_json::to_vec(&message(first.id, ResponseResult::Pong))?;
            let (start, remainder) = frame.split_at(frame.len() / 2);
            output.write_all(start)?;
            output.flush()?;
            // Wait for the host's timeout before releasing the rest of this frame.
            let second = read_message::<_, Request>(&mut input)?.unwrap();
            output.write_all(remainder)?;
            output.write_all(b"\n")?;
            write_message(&mut output, &message(second.id, ResponseResult::Pong))?;
        }
        "truncated" => output.write_all(b"{")?,
        "oversized" => {
            io::copy(
                &mut io::repeat(b'x').take(MAX_IPC_FRAME_BYTES as u64 + 1),
                &mut output,
            )?;
        }
        "no-input" => thread::sleep(Duration::from_secs(30)),
        "blocked-output" => {
            let request = read_message::<_, Request>(&mut input)?.unwrap();
            set_nonblocking(&output)?;
            let response = message(
                request.id,
                ResponseResult::Execution {
                    task_id: request.id,
                    return_code: 0,
                    output: "a".repeat(2 * 1024 * 1024),
                },
            );
            let error = write_worker_message(&mut output, &response, SHORT).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        }
        "responsive" => answer_requests(input, output)?,
        mode if journal => answer_journal(mode, input, output)?,
        _ => panic!("unknown worker fixture"),
    }
    Ok(())
}

fn answer_journal(mode: &str, mut input: BufReader<File>, mut output: File) -> io::Result<()> {
    let request = read_message::<_, Request>(&mut input)?.expect("journal execution");
    let RequestMethod::ExecuteStreaming {
        task_id,
        streaming_protocol_version,
        ..
    } = request.method
    else {
        panic!("the client must select journal streaming");
    };
    assert_eq!(
        streaming_protocol_version,
        Some(JOURNAL_STREAMING_PROTOCOL_VERSION)
    );
    write_message(&mut output, &event(EventKind::TaskStarted { task_id }))?;
    write_message(
        &mut output,
        &event(EventKind::OutputChunk(OutputChunk {
            task_id,
            sequence: 0,
            output: "alpha".into(),
        })),
    )?;

    let result = if mode == "journal-capture-error" {
        ResponseResult::Error {
            code: "output_limit".into(),
            message: "too large".into(),
        }
    } else {
        if mode != "journal-no-end" {
            write_message(
                &mut output,
                &event(EventKind::OutputEnd {
                    task_id,
                    next_sequence: 1,
                }),
            )?;
        }
        let bytes = if mode == "journal-bad-size" { 4 } else { 5 };
        let digest = if mode == "journal-bad-digest" {
            [0; 32]
        } else {
            Sha256::digest(b"alpha").into()
        };
        let receipt = if mode == "journal-no-receipt" {
            "alpha".into()
        } else {
            format!("journal-v2:{bytes}:sha256:{}", STANDARD.encode(digest))
        };
        ResponseResult::Execution {
            task_id,
            return_code: 111,
            output: receipt,
        }
    };
    write_message(&mut output, &message(request.id, result))?;
    if let Some(request) = read_message::<_, Request>(&mut input)? {
        assert!(matches!(request.method, RequestMethod::Shutdown));
        write_message(
            &mut output,
            &message(request.id, ResponseResult::ShutdownAccepted),
        )?;
    }
    Ok(())
}

fn answer_requests(mut input: BufReader<File>, mut output: File) -> io::Result<()> {
    let mut active = None;
    while let Some(Request { id, method, .. }) = read_message(&mut input)? {
        let result = match method {
            RequestMethod::Ping => ResponseResult::Pong,
            RequestMethod::Execute { task_id, command } => {
                write_message(&mut output, &event(EventKind::TaskStarted { task_id }))?;
                if command == "wait-for-interrupt" {
                    active = Some((id, task_id));
                    continue;
                }
                ResponseResult::Execution {
                    task_id,
                    return_code: 0,
                    output: command,
                }
            }
            RequestMethod::Interrupt { task_id } => {
                let (original, running) = active.take().expect("command is waiting");
                assert_eq!(running, task_id);
                write_message(
                    &mut output,
                    &message(id, ResponseResult::InterruptAccepted { task_id }),
                )?;
                write_message(
                    &mut output,
                    &message(
                        original,
                        ResponseResult::Execution {
                            task_id,
                            return_code: 1,
                            output: "interrupted".into(),
                        },
                    ),
                )?;
                continue;
            }
            RequestMethod::Shutdown => {
                return write_message(&mut output, &message(id, ResponseResult::ShutdownAccepted));
            }
            _ => panic!("an unadvertised capability received a request"),
        };
        write_message(&mut output, &message(id, result))?;
    }
    Ok(())
}

fn start(mode: &str) -> StataWorker {
    let mut command = Command::new(env::current_exe().unwrap());
    command.args(["--worker-fixture", mode]);
    let mut worker = StataWorker::spawn_command(&mut command).unwrap();
    let ready = worker.wait_ready(LIMIT).unwrap();
    assert!(matches!(ready.event, EventKind::Ready { pid } if pid == worker.pid()));
    assert!(!worker.supports_streaming());
    worker
}

fn request(id: u64, method: RequestMethod) -> Request {
    Request {
        id,
        version: PROTOCOL_VERSION,
        method,
    }
}

fn ping(worker: &mut StataWorker, id: u64) {
    worker
        .send_request(&request(id, RequestMethod::Ping), LIMIT)
        .unwrap();
}

fn orders_responses_and_observes_clean_eof() {
    // Keep Command alive after spawn to catch leaked child-side pipe handles.
    let mut command = Command::new(env::current_exe().unwrap());
    command.args(["--worker-fixture", "responsive"]);
    let mut worker = StataWorker::spawn_command(&mut command).unwrap();
    worker.wait_ready(LIMIT).unwrap();
    ping(&mut worker, 10);
    ping(&mut worker, 11);
    assert!(matches!(
        worker.receive_response(11, LIMIT).unwrap().result,
        ResponseResult::Pong
    ));
    assert!(matches!(
        worker.receive_message(LIMIT).unwrap(),
        Some(WorkerMessage::Response(Response {
            id: 10,
            result: ResponseResult::Pong,
            ..
        }))
    ));
    assert!(worker.wait_timeout(LIMIT).unwrap().success());
    assert!(worker.receive_message(LIMIT).unwrap().is_none());
    drop(command);
}

fn resumes_a_partial_read_after_timeout() {
    let mut worker = start("partial");
    ping(&mut worker, 20);
    assert_eq!(
        worker.receive_message(SHORT).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    ping(&mut worker, 21);
    for id in [20, 21] {
        assert!(matches!(
            worker.receive_response(id, LIMIT).unwrap().result,
            ResponseResult::Pong
        ));
    }
    assert!(worker.wait_timeout(LIMIT).unwrap().success());
    assert!(worker.receive_message(LIMIT).unwrap().is_none());
}

fn rejects_mid_frame_eof_and_overflow() {
    let mut worker = start("truncated");
    assert_eq!(
        worker.receive_message(LIMIT).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert!(worker.wait_timeout(LIMIT).unwrap().success());

    let mut worker = start("oversized");
    for _ in 0..2 {
        assert_eq!(
            worker.receive_message(LIMIT).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}

fn stalled_host_and_worker_writes_expire() {
    let mut worker = start("no-input");
    let pending = request(
        30,
        RequestMethod::Execute {
            task_id: 30,
            command: "a".repeat(2 * 1024 * 1024),
        },
    );
    assert_eq!(
        worker.send_request(&pending, SHORT).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert_eq!(
        worker
            .send_request(&request(31, RequestMethod::Ping), LIMIT)
            .unwrap_err()
            .kind(),
        io::ErrorKind::BrokenPipe
    );
    worker.terminate().unwrap();

    let mut worker = start("blocked-output");
    ping(&mut worker, 32);
    // Waiting without reading forces the worker writer to hit its deadline.
    assert!(worker.wait_timeout(LIMIT).unwrap().success());
    assert_eq!(
        worker.receive_message(LIMIT).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}

fn buffered_execution_can_be_interrupted() {
    let mut session = StataSession::new(start("responsive")).unwrap();
    assert!(!session.supports_streaming());
    assert!(!session.supports_graphics());
    assert!(session.execute_streaming("unverified").is_err());
    let task = session.execute_async("wait-for-interrupt").unwrap();
    assert!(task.wait_timeout(SHORT).is_err());
    assert!(!task.has_terminal_error());
    task.interrupt().unwrap();
    let result = task.wait().unwrap();
    assert_eq!(result.return_code, 1);
    assert_eq!(result.output, "interrupted");
    assert_eq!(
        session.execute("next command").unwrap().output,
        "next command"
    );
    session.shutdown().unwrap();
}

fn journal_checks_completion_and_receipt() {
    for mode in [
        "journal-no-end",
        "journal-bad-size",
        "journal-bad-digest",
        "journal-no-receipt",
    ] {
        let mut session = StataSession::new(start(mode)).unwrap();
        let (task, _) = session.execute_journaled("test".into()).unwrap();
        assert!(
            matches!(task.wait(), Err(StataError::Protocol(_))),
            "{mode}"
        );
    }
    let mut session = StataSession::new(start("journal-valid")).unwrap();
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

fn journal_propagates_capture_failure() {
    let mut session = StataSession::new(start("journal-capture-error")).unwrap();
    let (task, mut stream) = session.execute_journaled("test".into()).unwrap();
    assert_eq!(stream.next_chunk().unwrap().unwrap().output, "alpha");
    assert!(
        matches!(stream.next_chunk(), Err(StataError::WorkerRejected { code, .. }) if code == "output_limit")
    );
    assert!(
        matches!(task.wait(), Err(StataError::WorkerRejected { code, .. }) if code == "output_limit")
    );
    session.shutdown().unwrap();
}

#[cfg(unix)]
fn reaps_a_stalled_child_on_drop() {
    let worker = start("no-input");
    let pid = worker.pid() as libc::pid_t;
    drop(worker);
    let mut status = 0;
    assert_eq!(
        unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
        -1
    );
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
}

#[cfg(windows)]
fn reaps_a_stalled_child_on_drop() {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};

    let worker = start("no-input");
    let process = unsafe { OpenProcess(SYNCHRONIZE, 0, worker.pid()) };
    assert!(!process.is_null());
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    assert_eq!(
        unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
        WAIT_TIMEOUT
    );
    drop(worker);
    assert_eq!(
        unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
        WAIT_OBJECT_0
    );
}
