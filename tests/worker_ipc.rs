#![cfg(target_os = "macos")]

use std::env;
use std::fs;
use std::io::{self, BufReader};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use stata_bridge::ipc::{read_message, write_message};
use stata_bridge::protocol::*;

const TIMEOUT: Duration = Duration::from_secs(8);

struct Worker {
    child: Child,
    input: Option<ChildStdin>,
    output: mpsc::Receiver<io::Result<WorkerMessage>>,
}

impl Worker {
    fn start(directory: &Path) -> Self {
        let app_path = env::var_os("STATA_APP_PATH").expect("set STATA_APP_PATH");
        let mut child = Command::new(env!("CARGO_BIN_EXE_stata-worker"))
            .env("STATA_APP_PATH", app_path)
            .current_dir(directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let (send, output) = mpsc::channel();
        thread::spawn(move || {
            loop {
                match read_message(&mut reader) {
                    Ok(Some(message)) => {
                        if send.send(Ok(message)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        let _ = send.send(Err(error));
                        break;
                    }
                }
            }
        });
        let worker = Self {
            child,
            input,
            output,
        };
        assert!(matches!(
            worker.receive(),
            WorkerMessage::Event(Event {
                version: PROTOCOL_VERSION,
                event: EventKind::Ready { pid },
            }) if pid == worker.child.id()
        ));
        worker
    }

    fn send(&mut self, id: RequestId, method: RequestMethod) {
        write_message(
            self.input.as_mut().unwrap(),
            &Request {
                version: PROTOCOL_VERSION,
                id,
                method,
            },
        )
        .unwrap();
    }

    fn receive(&self) -> WorkerMessage {
        self.output
            .recv_timeout(TIMEOUT)
            .expect("timed out or worker stdout closed before the expected message")
            .expect("worker stdout must contain only JSON Lines")
    }

    fn result(&self, id: RequestId) -> ResponseResult {
        match self.receive() {
            WorkerMessage::Response(response) => {
                assert_eq!(response.version, PROTOCOL_VERSION);
                assert_eq!(response.id, id);
                response.result
            }
            other => panic!("expected response to {id}, got {other:?}"),
        }
    }

    fn start_task(&mut self, id: RequestId, task_id: TaskId, command: &str) {
        self.send(
            id,
            RequestMethod::Execute {
                task_id,
                command: command.into(),
            },
        );
        assert!(matches!(
            self.receive(),
            WorkerMessage::Event(Event {
                version: PROTOCOL_VERSION,
                event: EventKind::TaskStarted { task_id: started },
            }) if started == task_id
        ));
    }

    fn finish(&mut self) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "worker exited with {status}");
                break;
            }
            assert!(Instant::now() < deadline, "worker did not shut down");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(
            self.output.recv_timeout(TIMEOUT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn assert_error(result: ResponseResult, expected: &str) {
    assert!(
        matches!(&result, ResponseResult::Error { code, .. } if code == expected),
        "expected {expected}, got {result:?}"
    );
}

fn assert_display(worker: &Worker, id: RequestId, expected_task: TaskId) {
    let result = worker.result(id);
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

    let mut worker = Worker::start(&directory.0);
    worker.send(1, RequestMethod::Interrupt { task_id: 100 });
    assert_error(worker.result(1), "task_not_active");
    worker.start_task(2, 100, "display 1+1");
    assert_display(&worker, 2, 100);

    let started = Instant::now();
    worker.start_task(3, 200, "do long-task.do");
    let marker = directory.0.join("task-started");
    while !matches!(fs::read_to_string(&marker).as_deref(), Ok("ready")) {
        assert!(started.elapsed() < TIMEOUT, "native task never started");
        thread::sleep(Duration::from_millis(10));
    }

    worker.send(4, RequestMethod::Interrupt { task_id: 100 });
    assert_error(worker.result(4), "task_not_active");
    worker.send(5, RequestMethod::Ping);
    assert!(matches!(worker.result(5), ResponseResult::Pong));
    worker.send(
        6,
        RequestMethod::Execute {
            task_id: 300,
            command: "display 999".into(),
        },
    );
    assert_error(worker.result(6), "worker_busy");

    worker.send(7, RequestMethod::Interrupt { task_id: 200 });
    assert!(matches!(
        worker.result(7),
        ResponseResult::InterruptAccepted { task_id: 200 }
    ));
    let result = worker.result(3);
    let elapsed = started.elapsed();
    println!("interrupted task in {elapsed:.3?}: {result:?}");
    assert!(elapsed < Duration::from_secs(35));
    assert!(matches!(&result, ResponseResult::Execution {
            task_id: 200, return_code: 1, output,
        } if output.to_ascii_lowercase().contains("--break--")
            && !output.lines().any(|line| line.trim() == "long-task completed")));

    worker.send(8, RequestMethod::Interrupt { task_id: 200 });
    assert_error(worker.result(8), "task_not_active");
    worker.send(
        9,
        RequestMethod::Execute {
            task_id: 200,
            command: "display 999".into(),
        },
    );
    assert_error(worker.result(9), "duplicate_task_id");
    worker.start_task(10, 300, "display 1+1");
    assert_display(&worker, 10, 300);

    worker.send(11, RequestMethod::Shutdown);
    assert!(matches!(
        worker.result(11),
        ResponseResult::ShutdownAccepted
    ));
    worker.finish();
}

#[test]
#[ignore = "requires STATA_APP_PATH and a licensed Stata installation"]
fn isolates_native_stdout_and_drains_task_on_eof() {
    let mut worker = Worker::start(&env::temp_dir());
    worker.start_task(
        1,
        100,
        "file open native using \"/dev/stdout\", write text append",
    );
    assert!(matches!(
        worker.result(1),
        ResponseResult::Execution { return_code: 0, .. }
    ));
    worker.start_task(2, 101, "file write native \"native-stdout\" _n");
    assert!(matches!(
        worker.result(2),
        ResponseResult::Execution { return_code: 0, .. }
    ));
    worker.start_task(3, 102, "file close native");
    drop(worker.input.take());

    let result = worker.result(3);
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
    worker.finish();
}
