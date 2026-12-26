#![cfg(target_os = "macos")]

use std::env;
use std::fs;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use stata_bridge::protocol::*;
use stata_bridge::worker::StataWorker;

const TIMEOUT: Duration = Duration::from_secs(8);
const SHORT_TIMEOUT: Duration = Duration::from_millis(100);

fn start(directory: &Path) -> StataWorker {
    let app = env::var_os("STATA_APP_PATH")
        .unwrap_or_else(|| "/Applications/StataNow/StataMP.app".into());
    let mut worker = StataWorker::spawn_command(
        Command::new(env!("CARGO_BIN_EXE_stata-worker"))
            .env("STATA_APP_PATH", app)
            .current_dir(directory),
    )
    .unwrap();
    let ready = worker.wait_ready(TIMEOUT).unwrap();
    assert!(matches!(ready.event, EventKind::Ready { pid } if pid == worker.pid()));
    worker
}

fn request(id: RequestId, method: RequestMethod) -> Request {
    Request {
        version: PROTOCOL_VERSION,
        id,
        method,
    }
}

fn send(worker: &mut StataWorker, id: RequestId, method: RequestMethod) {
    worker.send_request(&request(id, method), TIMEOUT).unwrap();
}

fn result(worker: &mut StataWorker, id: RequestId) -> ResponseResult {
    worker.receive_response(id, TIMEOUT).unwrap().result
}

fn start_task(worker: &mut StataWorker, id: RequestId, task_id: TaskId, command: &str) {
    send(
        worker,
        id,
        RequestMethod::Execute {
            task_id,
            command: command.into(),
        },
    );
    assert!(matches!(
        worker.receive_message(TIMEOUT).unwrap(),
        Some(WorkerMessage::Event(Event {
            version: PROTOCOL_VERSION,
            event: EventKind::TaskStarted { task_id: started },
            ..
        })) if started == task_id
    ));
}

fn finish(worker: &mut StataWorker) {
    assert!(worker.wait_timeout(TIMEOUT).unwrap().success());
    assert!(worker.receive_message(TIMEOUT).unwrap().is_none());
}

fn shutdown(worker: &mut StataWorker, id: RequestId) {
    send(worker, id, RequestMethod::Shutdown);
    assert!(matches!(
        result(worker, id),
        ResponseResult::ShutdownAccepted
    ));
    finish(worker);
}

fn assert_error(result: ResponseResult, expected: &str) {
    assert!(
        matches!(&result, ResponseResult::Error { code, .. } if code == expected),
        "expected {expected}, got {result:?}"
    );
}

fn assert_display(worker: &mut StataWorker, id: RequestId, expected_task: TaskId) {
    let result = result(worker, id);
    assert!(
        matches!(&result, ResponseResult::Execution {
            task_id, return_code: 0, output,
        } if *task_id == expected_task && output.lines().any(|line| line.trim() == "2")),
        "expected display result 2, got {result:?}"
    );
    println!("display result: {result:?}");
}

#[test]
#[ignore = "requires STATA_APP_PATH and a licensed Stata installation"]
fn responds_during_execution_and_interrupts_only_matching_task() {
    // macOS gives each test process a unique PID. The fixture removes its
    // directory even when an assertion times out.
    struct TestDirectory(std::path::PathBuf);
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let path = env::temp_dir().join(format!("stata-bridge-ipc-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let directory = TestDirectory(path);
    fs::write(
        directory.0.join("long-task.do"),
        r#"file open ready using "task-started", write text
file write ready "ready"
file close ready
forvalues i = 1/350 {
    sleep 100
}
display "long-task completed"
"#,
    )
    .unwrap();

    let mut worker = start(&directory.0);
    send(&mut worker, 1, RequestMethod::Interrupt { task_id: 100 });
    assert_error(result(&mut worker, 1), "task_not_active");
    start_task(&mut worker, 2, 100, "display 1+1");
    assert_display(&mut worker, 2, 100);

    let started = Instant::now();
    start_task(&mut worker, 3, 200, "do long-task.do");
    let marker = directory.0.join("task-started");
    while !matches!(fs::read_to_string(&marker).as_deref(), Ok("ready")) {
        assert!(started.elapsed() < TIMEOUT, "native task never started");
        thread::sleep(Duration::from_millis(10));
    }

    send(&mut worker, 4, RequestMethod::Interrupt { task_id: 100 });
    assert_error(result(&mut worker, 4), "task_not_active");
    send(&mut worker, 5, RequestMethod::Ping);
    assert!(matches!(result(&mut worker, 5), ResponseResult::Pong));
    send(
        &mut worker,
        6,
        RequestMethod::Execute {
            task_id: 300,
            command: "display 999".into(),
        },
    );
    assert_error(result(&mut worker, 6), "worker_busy");
    send(&mut worker, 20, RequestMethod::ListGraphs);
    assert_error(result(&mut worker, 20), "worker_busy");
    send(
        &mut worker,
        21,
        RequestMethod::ExportGraph {
            name: "g1".into(),
            options: Default::default(),
        },
    );
    assert_error(result(&mut worker, 21), "worker_busy");

    let response = thread::scope(|scope| {
        let (sender, receiver) = worker.split_io();
        scope.spawn(move || {
            sender
                .send_request(&request(7, RequestMethod::Ping), TIMEOUT)
                .unwrap();
            sender
                .send_request(
                    &request(8, RequestMethod::Interrupt { task_id: 200 }),
                    TIMEOUT,
                )
                .unwrap();
        });
        receiver.receive_response(3, TIMEOUT).unwrap()
    });
    assert!(matches!(result(&mut worker, 7), ResponseResult::Pong));
    assert!(matches!(
        result(&mut worker, 8),
        ResponseResult::InterruptAccepted { task_id: 200 }
    ));
    let response = response.result;
    let elapsed = started.elapsed();
    println!("interrupted task in {elapsed:.3?}: {response:?}");
    assert!(elapsed < Duration::from_secs(35));
    assert!(matches!(&response, ResponseResult::Execution {
        task_id: 200, return_code: 1, output,
    } if output.to_ascii_lowercase().contains("--break--")
        && !output.lines().any(|line| line.trim() == "long-task completed")));

    send(&mut worker, 9, RequestMethod::Interrupt { task_id: 200 });
    assert_error(result(&mut worker, 9), "task_not_active");
    send(
        &mut worker,
        10,
        RequestMethod::Execute {
            task_id: 200,
            command: "display 999".into(),
        },
    );
    assert_error(result(&mut worker, 10), "duplicate_task_id");
    start_task(&mut worker, 11, 300, "display 1+1");
    assert_display(&mut worker, 11, 300);
    shutdown(&mut worker, 12);
}

#[test]
#[ignore = "requires STATA_APP_PATH and a licensed Stata installation"]
fn isolates_native_stdout_and_drains_task_on_eof() {
    let mut worker = start(&env::temp_dir());
    start_task(
        &mut worker,
        1,
        100,
        "file open native using \"/dev/stdout\", write text append",
    );
    assert!(matches!(
        result(&mut worker, 1),
        ResponseResult::Execution { return_code: 0, .. }
    ));
    start_task(
        &mut worker,
        2,
        101,
        "file write native \"native-stdout\" _n",
    );
    assert!(matches!(
        result(&mut worker, 2),
        ResponseResult::Execution { return_code: 0, .. }
    ));
    start_task(&mut worker, 3, 102, "file close native");
    worker.close_input();

    let result = result(&mut worker, 3);
    assert!(
        matches!(
            result,
            ResponseResult::Execution {
                task_id: 102,
                return_code: 0,
                ..
            }
        ),
        "unexpected native file close result: {result:?}"
    );
    finish(&mut worker);
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn preserves_data_and_isolates_workers() {
    let mut first = start(&env::temp_dir());
    let mut second = start(&env::temp_dir());
    assert_ne!(first.pid(), second.pid());

    for (worker, observations, value) in [(&mut first, 3, 42), (&mut second, 1, 99)] {
        start_task(worker, 1, 100, &format!("set obs {observations}"));
        assert!(matches!(
            result(worker, 1),
            ResponseResult::Execution { return_code: 0, .. }
        ));
        start_task(worker, 2, 200, &format!("generate x = {value}"));
        assert!(matches!(
            result(worker, 2),
            ResponseResult::Execution { return_code: 0, .. }
        ));
    }

    for (worker, expected) in [(&mut first, "3 42"), (&mut second, "1 99")] {
        start_task(worker, 3, 300, r#"display _N " " x[1]"#);
        let response = result(worker, 3);
        assert!(
            matches!(&response, ResponseResult::Execution { return_code: 0, output, .. }
                if output.lines().any(|line| line.trim() == expected)),
            "expected {expected}, got {response:?}"
        );
        println!("worker {} kept data {expected}", worker.pid());
        shutdown(worker, 4);
    }
}

fn fixture(after_ready: &str) -> StataWorker {
    let script = format!(
        r#"printf '{{"kind":"event","message":{{"version":1,"event":"ready","data":{{"pid":%s}}}}}}\n' "$$"
{after_ready}
"#
    );
    let mut worker =
        StataWorker::spawn_command(Command::new("/bin/sh").args(["-c", &script])).unwrap();
    worker.wait_ready(TIMEOUT).unwrap();
    worker
}

#[test]
fn reports_unexpected_worker_exit() {
    let mut worker = fixture("IFS= read -r request; exit 17");
    send(&mut worker, 1, RequestMethod::Ping);
    let error = worker.receive_response(1, TIMEOUT).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    let status = worker.wait_timeout(TIMEOUT).unwrap();
    assert_eq!(status.code(), Some(17));
    assert!(worker.receive_message(TIMEOUT).unwrap().is_none());
    assert_eq!(
        worker
            .send_request(&request(2, RequestMethod::Ping), TIMEOUT)
            .unwrap_err()
            .kind(),
        io::ErrorKind::BrokenPipe
    );
}

#[test]
fn preserves_partial_frame_on_timeout_and_checks_version() {
    let mut worker = fixture(
        r#"printf '{"kind":"response",'
IFS= read -r request
printf '"message":{"version":1,"id":1,"type":"pong"}}\n'
printf '{"kind":"response","message":{"version":2,"id":2,"type":"pong"}}\n'
printf '{"kind":"response",'
"#,
    );
    assert_eq!(
        worker.receive_message(SHORT_TIMEOUT).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    send(&mut worker, 1, RequestMethod::Ping);
    assert!(matches!(result(&mut worker, 1), ResponseResult::Pong));
    assert_eq!(
        worker.receive_response(2, TIMEOUT).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        worker.receive_message(TIMEOUT).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    finish(&mut worker);
}

#[test]
fn times_out_when_worker_stops_reading_requests() {
    let mut worker = fixture("exec /bin/sleep 15");
    let oversized = request(
        1,
        RequestMethod::Execute {
            task_id: 100,
            command: "x".repeat(1_000_000),
        },
    );
    assert_eq!(
        worker
            .send_request(&oversized, Duration::from_secs(1))
            .unwrap_err()
            .kind(),
        io::ErrorKind::TimedOut
    );
    assert_eq!(
        worker
            .send_request(&request(2, RequestMethod::Ping), TIMEOUT)
            .unwrap_err()
            .kind(),
        io::ErrorKind::BrokenPipe
    );
}

#[test]
fn drop_and_terminate_reap_worker_processes() {
    let (done, complete) = mpsc::channel();
    thread::spawn(move || {
        let mut terminated = fixture("exec /bin/sleep 15");
        let dropped = fixture("exec /bin/sleep 15");
        let terminated_pid = terminated.pid();
        let dropped_pid = dropped.pid();

        assert_eq!(
            terminated.wait_timeout(SHORT_TIMEOUT).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        let status = terminated.terminate().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert_eq!(terminated.terminate().unwrap(), status);
        assert_eq!(terminated.wait().unwrap(), status);
        drop(dropped);
        done.send((terminated_pid, dropped_pid)).unwrap();
    });
    let (terminated_pid, dropped_pid) = complete.recv_timeout(TIMEOUT).unwrap();

    for pid in [terminated_pid, dropped_pid] {
        let mut status = 0;
        // A dead but unreaped child would still be returned by waitpid.
        assert_eq!(
            unsafe { libc::waitpid(pid.try_into().unwrap(), &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        println!("worker {pid} reaped; parent is still running");
    }
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn replies_to_one_thousand_pings_after_a_temporary_read_pause() {
    let mut worker = start(&env::temp_dir());
    let (sender, receiver) = worker.split_io();
    thread::scope(|scope| {
        let deadline = Instant::now() + TIMEOUT;
        let (sending, started) = mpsc::channel();
        let requests = scope.spawn(move || {
            for id in 1..=1000 {
                sender
                    .send_request(
                        &request(id, RequestMethod::Ping),
                        deadline.saturating_duration_since(Instant::now()),
                    )
                    .unwrap();
                if id == 1 {
                    sending.send(()).unwrap();
                }
            }
        });
        started.recv_timeout(TIMEOUT).unwrap();
        thread::sleep(Duration::from_millis(400));
        for id in 1..=1000 {
            let message = receiver
                .receive_message(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            assert!(
                matches!(message,
                    Some(WorkerMessage::Response(Response { id: actual, result: ResponseResult::Pong, .. }))
                    if id == actual
                ),
                "missing or out-of-order Pong {id}: {message:?}"
            );
        }
        requests.join().unwrap();
    });
    println!("received all 1,000 Pongs after pausing reads for 400 ms");
    shutdown(&mut worker, 1001);
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn backlogged_stream_prioritizes_interrupt_and_shutdown_and_drains_in_order() {
    struct TestDirectory(std::path::PathBuf);
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let directory = TestDirectory(
        env::temp_dir().join(format!("stata-bridge-worker-output-{}", std::process::id())),
    );
    fs::create_dir(&directory.0).unwrap();
    fs::write(directory.0.join("backlog.do"), r#"quietly {
    set linesize 255
    forvalues i=1/36000 {
        noisily display "stream-item:" %05.0f `i' " abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz"
    }
    file open marker using "backlogged", write text replace
    file write marker "ready"
    file close marker
    forvalues i=1/140 {
        capture confirm file "release"
        if _rc == 0 continue, break
        sleep 100
    }
    confirm file "release"
    noisily display ("TAIL" + "-AFTER-ACK")
}
"#).unwrap();

    for interrupt in [true, false] {
        if !interrupt {
            fs::remove_file(directory.0.join("backlogged")).unwrap();
        }
        let mut worker = start(&directory.0);
        assert!(worker.supports_streaming());
        send(
            &mut worker,
            1,
            RequestMethod::ExecuteStreaming {
                streaming_protocol_version: Some(STREAMING_PROTOCOL_VERSION),
                task_id: 7,
                command: "do backlog.do".into(),
            },
        );
        let deadline = Instant::now() + TIMEOUT;
        assert!(matches!(
            worker.receive_message(TIMEOUT).unwrap(),
            Some(WorkerMessage::Event(Event {
                event: EventKind::TaskStarted { task_id: 7 },
                ..
            }))
        ));
        while !matches!(
            fs::read_to_string(directory.0.join("backlogged")).as_deref(),
            Ok("ready")
        ) {
            assert!(
                Instant::now() < deadline,
                "Stata did not finish writing the burst"
            );
            thread::sleep(Duration::from_millis(10));
        }

        let method = if interrupt {
            RequestMethod::Interrupt { task_id: 7 }
        } else {
            RequestMethod::Shutdown
        };
        send(&mut worker, 2, method);
        thread::sleep(Duration::from_millis(400));
        let mut received = String::new();
        let mut sequence = 0;
        let mut chunks_after_ack = 0;
        let mut acknowledged = false;
        let mut ended = false;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let message = worker
                .receive_message(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            match message {
                Some(WorkerMessage::Event(Event {
                    event: EventKind::OutputChunk(chunk),
                    ..
                })) => {
                    assert!(!ended, "chunk after OutputEnd");
                    assert_eq!(chunk.task_id, 7);
                    assert_eq!(chunk.sequence, sequence);
                    sequence += 1;
                    received.push_str(&chunk.output);
                    chunks_after_ack += usize::from(acknowledged);
                }
                Some(WorkerMessage::Event(Event {
                    event:
                        EventKind::OutputEnd {
                            task_id: 7,
                            next_sequence,
                        },
                    ..
                })) => {
                    assert!(!ended, "duplicate OutputEnd");
                    assert_eq!(next_sequence, sequence);
                    ended = true;
                }
                Some(WorkerMessage::Response(Response { id: 2, result, .. })) => {
                    assert!(!acknowledged);
                    assert!(
                        matches!(result, ResponseResult::InterruptAccepted { task_id: 7 })
                            && interrupt
                            || matches!(result, ResponseResult::ShutdownAccepted) && !interrupt
                    );
                    assert!(
                        received.matches("\nstream-item:").count() < 36000,
                        "control acknowledgement was queued behind all output"
                    );
                    acknowledged = true;
                    if !interrupt {
                        fs::write(directory.0.join("release"), "").unwrap();
                    }
                }
                Some(WorkerMessage::Response(Response {
                    id: 1,
                    result:
                        ResponseResult::Execution {
                            task_id: 7,
                            return_code,
                            output,
                        },
                    ..
                })) => {
                    assert!(ended, "execution response before OutputEnd");
                    assert!(acknowledged);
                    assert!(chunks_after_ack > 0);
                    assert_eq!(return_code, i32::from(interrupt));
                    assert!(received == output, "stream and final output differ");
                    break;
                }
                other => panic!("unexpected backlog reply: {other:?}"),
            }
        }
        let mut lines = received
            .lines()
            .filter(|line| line.starts_with("stream-item:"));
        for index in 1..=36000 {
            let line = lines.next().expect("missing output line");
            assert!(
                line.starts_with(&format!("stream-item:{index:05} ")),
                "unexpected line {line}"
            );
        }
        assert!(lines.next().is_none());
        if interrupt {
            assert!(received.to_ascii_lowercase().contains("--break--"));
            shutdown(&mut worker, 3);
        } else {
            assert!(received.lines().any(|line| line == "TAIL-AFTER-ACK"));
            finish(&mut worker);
        }
        println!(
            "{} acknowledged with chunks still pending; received all {sequence} chunks in order",
            if interrupt { "Interrupt" } else { "Shutdown" }
        );
    }
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn native_stream_terminates_after_the_final_drain_even_when_empty() {
    let mut worker = start(&env::temp_dir());
    assert!(worker.supports_streaming());
    for (id, command, expected) in [(1, "display 1+1", "2\n"), (2, "quietly display 0", "")] {
        send(
            &mut worker,
            id,
            RequestMethod::ExecuteStreaming {
                streaming_protocol_version: Some(STREAMING_PROTOCOL_VERSION),
                task_id: id,
                command: command.into(),
            },
        );
        assert!(matches!(
            worker.receive_message(TIMEOUT).unwrap(),
            Some(WorkerMessage::Event(Event { event: EventKind::TaskStarted { task_id }, .. }))
                if task_id == id
        ));
        let deadline = Instant::now() + TIMEOUT;
        let mut actual = String::new();
        let mut sequence = 0;
        loop {
            let message = worker
                .receive_message(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            match message {
                Some(WorkerMessage::Event(Event {
                    event: EventKind::OutputChunk(chunk),
                    ..
                })) => {
                    assert_eq!((chunk.task_id, chunk.sequence), (id, sequence));
                    sequence += 1;
                    actual.push_str(&chunk.output);
                }
                Some(WorkerMessage::Event(Event {
                    event:
                        EventKind::OutputEnd {
                            task_id,
                            next_sequence,
                        },
                    ..
                })) => {
                    assert_eq!((task_id, next_sequence), (id, sequence));
                    break;
                }
                other => panic!("expected output or OutputEnd before execution, got {other:?}"),
            }
        }
        assert_eq!(actual, expected);
        assert_eq!(sequence == 0, expected.is_empty());
        assert!(matches!(
            worker.receive_message(TIMEOUT).unwrap(),
            Some(WorkerMessage::Response(Response {
                id: request_id,
                result: ResponseResult::Execution { task_id, return_code: 0, output },
                ..
            })) if request_id == id && task_id == id && output == actual
        ));
    }
    shutdown(&mut worker, 3);
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn task_started_precedes_interrupt_ack_when_previous_response_blocks_the_pipe() {
    struct TestDirectory(std::path::PathBuf);
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let path = env::temp_dir().join(format!(
        "stata-bridge-worker-start-order-{}",
        std::process::id()
    ));
    fs::create_dir(&path).unwrap();
    let directory = TestDirectory(path);
    let row = "row-value-".repeat(12);
    fs::write(directory.0.join("first.do"), format!(
        "quietly {{\n set linesize 255\n forvalues i=1/14000 {{\n noisily display \"{row}\"\n }}\n}}\n"
    )).unwrap();
    fs::write(
        directory.0.join("second.do"),
        r#"quietly {
    file open mark using "second-running", write text
    file close mark
    forvalues i=1/140 {
        sleep 100
    }
}
"#,
    )
    .unwrap();

    let mut worker = start(&directory.0);
    start_task(&mut worker, 1, 11, "do first.do");
    // Leave the first response, which is larger than the pipe, unread. The
    // writer can release admission as soon as it takes that frame.
    thread::sleep(Duration::from_millis(400));
    send(
        &mut worker,
        2,
        RequestMethod::ExecuteStreaming {
            streaming_protocol_version: Some(STREAMING_PROTOCOL_VERSION),
            task_id: 12,
            command: "do second.do".into(),
        },
    );
    let deadline = Instant::now() + TIMEOUT;
    while !directory.0.join("second-running").exists() {
        assert!(
            Instant::now() < deadline,
            "second task did not enter Stata while the pipe was backed up"
        );
        thread::sleep(Duration::from_millis(10));
    }
    send(&mut worker, 3, RequestMethod::Interrupt { task_id: 12 });
    // Give the control reader time to process the request before draining.
    thread::sleep(SHORT_TIMEOUT);

    let mut order = Vec::new();
    let mut sequence = 0;
    let mut ended = false;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let message = worker
            .receive_message(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        match message {
            Some(WorkerMessage::Response(Response {
                id: 1,
                result:
                    ResponseResult::Execution {
                        task_id: 11,
                        return_code: 0,
                        output,
                    },
                ..
            })) => {
                assert!(output.len() > 1024 * 1024);
                order.push("Execution#11");
            }
            Some(WorkerMessage::Event(Event {
                event: EventKind::TaskStarted { task_id: 12 },
                ..
            })) => {
                order.push("TaskStarted#12");
            }
            Some(WorkerMessage::Response(Response {
                id: 3,
                result: ResponseResult::InterruptAccepted { task_id: 12 },
                ..
            })) => {
                order.push("InterruptAccepted#12");
                assert!(
                    order.contains(&"TaskStarted#12"),
                    "interrupt acknowledged before start: {order:?}"
                );
            }
            Some(WorkerMessage::Event(Event {
                event: EventKind::OutputChunk(chunk),
                ..
            })) => {
                assert!(!ended);
                assert_eq!((chunk.task_id, chunk.sequence), (12, sequence));
                sequence += 1;
            }
            Some(WorkerMessage::Event(Event {
                event:
                    EventKind::OutputEnd {
                        task_id: 12,
                        next_sequence,
                    },
                ..
            })) => {
                assert!(!ended);
                assert_eq!(next_sequence, sequence);
                ended = true;
            }
            Some(WorkerMessage::Response(Response {
                id: 2,
                result:
                    ResponseResult::Execution {
                        task_id: 12,
                        return_code: 1,
                        ..
                    },
                ..
            })) => {
                assert!(ended);
                order.push("Execution#12");
                break;
            }
            other => panic!("unexpected JSON Lines message: {other:?}"),
        }
    }
    assert_eq!(
        order,
        [
            "Execution#11",
            "TaskStarted#12",
            "InterruptAccepted#12",
            "Execution#12"
        ]
    );
    println!(
        "JSON Lines order with the previous response blocking: {}",
        order.join(" → ")
    );
    start_task(&mut worker, 4, 13, "display 1+1");
    assert_display(&mut worker, 4, 13);
    shutdown(&mut worker, 5);
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn incompatible_streaming_requests_do_not_enter_stata_or_consume_the_task_id() {
    struct TestDirectory(std::path::PathBuf);
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let directory = TestDirectory(env::temp_dir().join(format!(
        "stata-bridge-streaming-negotiation-{}",
        std::process::id()
    )));
    fs::create_dir(&directory.0).unwrap();
    fs::write(
        directory.0.join("side_effects.do"),
        r#"replace sentinel = 99
file open marker using "should-not-exist", write text
file write marker "unexpected"
file close marker
"#,
    )
    .unwrap();

    let mut worker = start(&directory.0);
    let ready = worker.wait_ready(TIMEOUT).unwrap();
    assert_eq!(
        ready.streaming_protocol_version,
        Some(STREAMING_PROTOCOL_VERSION)
    );

    for (id, command) in [(1, "set obs 1"), (2, "generate sentinel = 17")] {
        start_task(&mut worker, id, id, command);
        assert!(matches!(
            result(&mut worker, id),
            ResponseResult::Execution { return_code: 0, .. }
        ));
    }
    for (id, version) in [(3, None), (4, Some(STREAMING_PROTOCOL_VERSION + 1))] {
        send(
            &mut worker,
            id,
            RequestMethod::ExecuteStreaming {
                task_id: 3,
                command: "do side_effects.do".into(),
                streaming_protocol_version: version,
            },
        );
        // Read the next wire frame directly to rule out a preceding start.
        assert!(matches!(
            worker.receive_message(TIMEOUT).unwrap(),
            Some(WorkerMessage::Response(Response {
                id: reply_id,
                result: ResponseResult::Error { code, .. },
                ..
            })) if reply_id == id && code == "unsupported_streaming_protocol"
        ));
        assert!(!directory.0.join("should-not-exist").exists());
    }
    start_task(&mut worker, 5, 3, "assert _N == 1 & sentinel == 17");
    assert!(matches!(
        result(&mut worker, 5),
        ResponseResult::Execution { return_code: 0, .. }
    ));
    assert!(!directory.0.join("should-not-exist").exists());
    shutdown(&mut worker, 6);
}
