#![cfg(target_os = "macos")]

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery};
use stata_bridge::protocol::{
    PROTOCOL_VERSION, Request, RequestMethod, STREAMING_PROTOCOL_VERSION,
};
use stata_bridge::worker::StataWorker;
use stata_bridge::{StataError, StataResult, StataSession, StataSessionConfig, StataWorkerConfig};

const LIMIT: Duration = Duration::from_secs(8);
const SHORT: Duration = Duration::from_millis(100);

fn config() -> StataSessionConfig {
    StataSessionConfig {
        initialization_timeout: LIMIT,
        request_timeout: LIMIT,
        shutdown_timeout: LIMIT,
    }
}

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = env::temp_dir().join(format!(
            "stata-bridge-session-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn native_worker(directory: &Path) -> StataWorkerConfig {
    let app = env::var_os("STATA_APP_PATH")
        .unwrap_or_else(|| "/Applications/StataNow/StataMP.app".into());
    let installation = StataDiscovery
        .discover_from_path(Path::new(&app))
        .expect("discover a licensed Stata app");
    println!("Stata {:?} {}", installation.edition, installation.version);
    let mut worker = StataWorkerConfig::new(env!("CARGO_BIN_EXE_stata-worker"), installation);
    worker.current_dir = Some(directory.into());
    worker
}

fn successful(result: StataResult) -> String {
    assert_eq!(result.return_code, 0, "{}", result.output);
    result.output
}

fn display_two(session: &mut StataSession) {
    let output = successful(session.execute("display 1+1").unwrap());
    assert!(output.lines().any(|line| line.trim() == "2"), "{output}");
}

fn assert_reaped(pid: u32) {
    let mut status = 0;
    let result = unsafe { libc::waitpid(pid.try_into().unwrap(), &mut status, libc::WNOHANG) };
    assert_eq!(result, -1, "worker {pid} was still running or unreaped");
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
    println!("worker {pid} reaped; parent is still running");
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn adopts_ready_worker_and_keeps_data_after_stata_errors() {
    let directory = Directory::new();
    let host_install_dir = env::var_os("STATA_BRIDGE_INSTALL_DIR");
    let host_app = env::var_os("STATA_APP_PATH");
    let mut worker = StataWorker::spawn_with_config(&native_worker(&directory.0)).unwrap();
    let pid = worker.pid();
    assert_eq!(worker.wait_ready(LIMIT).unwrap().version, PROTOCOL_VERSION);
    assert_eq!(worker.wait_ready(SHORT).unwrap().version, PROTOCOL_VERSION);
    let mut session = StataSession::with_config(worker, config()).unwrap();
    assert_eq!(session.pid(), Some(pid));
    assert_eq!(env::var_os("STATA_BRIDGE_INSTALL_DIR"), host_install_dir);
    assert_eq!(env::var_os("STATA_APP_PATH"), host_app);
    display_two(&mut session);

    successful(session.execute("sysuse auto, clear").unwrap());
    let output = successful(session.execute("reg price mpg").unwrap());
    assert!(output.contains("mpg") && output.contains("74"), "{output}");

    let error = session.execute("stata_bridge_unknown_command").unwrap();
    assert_eq!(error.return_code, 199, "{}", error.output);
    assert!(error.output.contains("stata_bridge_unknown_command"));
    let output = successful(session.execute("display _N").unwrap());
    assert!(output.lines().any(|line| line.trim() == "74"), "{output}");
    println!(
        "regression retained 74 observations; Stata error code {}",
        error.return_code
    );
    display_two(&mut session);
    session.shutdown().unwrap();
    assert_reaped(pid);
    assert!(matches!(
        session.execute("display 1"),
        Err(StataError::Closed)
    ));
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn async_timeout_busy_and_interrupt_preserve_the_session() {
    let directory = Directory::new();
    fs::write(
        directory.0.join("long.do"),
        r#"file open started using "started", write text
file write started "ready"
file close started
forvalues i = 1/350 {
    sleep 100
}
display "long task completed"
"#,
    )
    .unwrap();

    let mut session = StataSession::spawn(&native_worker(&directory.0), config()).unwrap();
    let start = Instant::now();
    let task = session.execute_async("do long.do").unwrap();
    assert!(matches!(
        task.wait_timeout(SHORT),
        Err(StataError::Timeout("waiting for Stata execution"))
    ));
    assert!(matches!(
        session.execute_async("display 3"),
        Err(StataError::Busy)
    ));
    while !matches!(
        fs::read_to_string(directory.0.join("started")).as_deref(),
        Ok("ready")
    ) {
        assert!(start.elapsed() < LIMIT, "Stata task did not start");
        thread::sleep(Duration::from_millis(10));
    }

    let task_id = task.id();
    drop(task);
    let task = session.last_task().unwrap();
    assert_eq!(task.id(), task_id);
    let result = thread::scope(|scope| {
        let (waiting, ready) = mpsc::channel();
        let waiting_task = task.clone();
        let waiter = scope.spawn(move || {
            waiting.send(()).unwrap();
            waiting_task.wait_timeout(LIMIT)
        });
        ready.recv_timeout(LIMIT).unwrap();
        task.interrupt().unwrap();
        waiter.join().unwrap().unwrap()
    });
    println!(
        "interrupted after {:?}, code {}\n{}",
        start.elapsed(),
        result.return_code,
        result.output
    );
    assert!(start.elapsed() < Duration::from_secs(35));
    assert_eq!(result.return_code, 1);
    assert!(result.output.to_ascii_lowercase().contains("--break--"));
    assert!(
        !result
            .output
            .lines()
            .any(|line| line.trim() == "long task completed")
    );
    let completed = session.last_task().unwrap();
    assert_eq!(completed.wait().unwrap().return_code, 1);
    assert!(matches!(
        completed.interrupt(),
        Err(StataError::TaskFinished)
    ));
    display_two(&mut session);
    session.shutdown().unwrap();
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn sessions_isolate_data_and_initial_directories() {
    let first_dir = Directory::new();
    let second_dir = Directory::new();
    let mut first = StataSession::spawn(&native_worker(&first_dir.0), config()).unwrap();
    let mut second = StataSession::spawn(&native_worker(&second_dir.0), config()).unwrap();
    assert_ne!(first.pid(), second.pid());
    for (session, directory, value) in [
        (&mut first, &first_dir.0, 42),
        (&mut second, &second_dir.0, 99),
    ] {
        successful(session.execute("set linesize 255").unwrap());
        let output = successful(session.execute("pwd").unwrap());
        assert!(
            output
                .lines()
                .any(|line| line.trim() == directory.to_string_lossy()),
            "{output}"
        );
        successful(session.execute("set obs 1").unwrap());
        successful(session.execute(format!("generate x = {value}")).unwrap());
    }
    successful(
        first
            .execute(format!("cd \"{}\"", second_dir.0.display()))
            .unwrap(),
    );
    for (session, value) in [(&mut first, "42"), (&mut second, "99")] {
        let output = successful(session.execute("pwd").unwrap());
        assert!(
            output
                .lines()
                .any(|line| line.trim() == second_dir.0.to_string_lossy()),
            "{output}"
        );
        let output = successful(session.execute("display x[1]").unwrap());
        assert!(output.lines().any(|line| line.trim() == value), "{output}");
        session.shutdown().unwrap();
    }
    println!("both sessions used the second directory after cd and kept distinct data");
}

fn fixture(ready_version: Option<u32>, body: &str) -> StataWorker {
    let ready = ready_version.map_or_else(String::new, |version| format!(
        r#"printf '{{"kind":"event","message":{{"version":{version},"event":"ready","data":{{"pid":%s}}}}}}\n' "$$""#
    ));
    StataWorker::spawn_command(Command::new("/bin/sh").args(["-c", &format!("{ready}\n{body}")]))
        .unwrap()
}

fn with_cleanup_deadline(test: impl FnOnce() + Send + 'static) {
    let (done, completion) = mpsc::channel();
    thread::spawn(move || {
        done.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(test)))
            .unwrap();
    });
    if let Err(panic) = completion
        .recv_timeout(LIMIT)
        .expect("process cleanup timed out")
    {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn startup_failures_reap_the_worker_and_reject_used_connections() {
    with_cleanup_deadline(|| {
        let worker = fixture(None, "exit 17");
        let pid = worker.pid();
        assert!(matches!(
            StataSession::with_config(worker, config()),
            Err(StataError::Initialization(_))
        ));
        assert_reaped(pid);

        let worker = fixture(None, "exec /bin/sleep 15");
        let pid = worker.pid();
        let short = StataSessionConfig {
            initialization_timeout: SHORT,
            ..config()
        };
        assert!(matches!(
            StataSession::with_config(worker, short),
            Err(StataError::Timeout("waiting for Stata initialization"))
        ));
        assert_reaped(pid);

        let worker = fixture(Some(PROTOCOL_VERSION + 1), "exec /bin/sleep 15");
        let pid = worker.pid();
        assert!(matches!(
            StataSession::with_config(worker, config()),
            Err(StataError::Protocol(_))
        ));
        assert_reaped(pid);

        let mut worker = fixture(
            Some(PROTOCOL_VERSION),
            "IFS= read -r request; exec /bin/sleep 15",
        );
        let pid = worker.pid();
        worker.wait_ready(LIMIT).unwrap();
        worker
            .send_request(
                &Request {
                    version: PROTOCOL_VERSION,
                    id: 1,
                    method: RequestMethod::Ping,
                },
                LIMIT,
            )
            .unwrap();
        assert!(matches!(
            StataSession::with_config(worker, config()),
            Err(StataError::Initialization(_))
        ));
        assert_reaped(pid);
    });
}

#[test]
fn reports_spawn_failure() {
    use stata_bridge::discovery::{StataEdition, StataInstallation};

    let directory = Directory::new();
    let installation = StataInstallation {
        version: "19".into(),
        edition: StataEdition::MP,
        entry_path: directory.0.join("stata-mp"),
        install_dir: directory.0.clone(),
        executable: directory.0.join("stata-mp"),
        library: None,
        license: None,
    };
    let worker = StataWorkerConfig::new(directory.0.join("missing-worker"), installation);
    assert!(matches!(
        StataSession::spawn(&worker, config()),
        Err(StataError::WorkerStart(_))
    ));
}

#[test]
fn reports_unexpected_exit_to_outstanding_task() {
    with_cleanup_deadline(|| {
        let worker = fixture(Some(PROTOCOL_VERSION), "IFS= read -r request; exit 17");
        let pid = worker.pid();
        let mut session = StataSession::with_config(worker, config()).unwrap();
        let task = session.execute_async("display 1").unwrap();
        assert!(matches!(task.wait(), Err(StataError::WorkerExited)));
        assert!(matches!(
            session.execute("display 2"),
            Err(StataError::WorkerExited)
        ));
        assert!(matches!(session.shutdown(), Err(StataError::WorkerExited)));
        assert_reaped(pid);
    });
}

#[test]
fn terminate_drop_and_shutdown_timeout_reap_workers() {
    with_cleanup_deadline(|| {
        let worker = fixture(Some(PROTOCOL_VERSION), "exec /bin/sleep 15");
        let pid = worker.pid();
        let mut session = StataSession::with_config(worker, config()).unwrap();
        let task = session.execute_async("display 1").unwrap();
        session.terminate().unwrap();
        assert!(matches!(task.wait(), Err(StataError::Closed)));
        assert_reaped(pid);

        let worker = fixture(Some(PROTOCOL_VERSION), "exec /bin/sleep 15");
        let pid = worker.pid();
        let session = StataSession::with_config(worker, config()).unwrap();
        drop(session);
        assert_reaped(pid);

        let worker = fixture(Some(PROTOCOL_VERSION), "exec /bin/sleep 15");
        let pid = worker.pid();
        let short = StataSessionConfig {
            shutdown_timeout: SHORT,
            ..config()
        };
        let mut session = StataSession::with_config(worker, short).unwrap();
        assert!(matches!(session.shutdown(), Err(StataError::Timeout(_))));
        assert_reaped(pid);
    });
}

#[test]
fn graceful_shutdown_drains_an_admitted_command() {
    with_cleanup_deadline(|| {
        let worker = fixture(
            Some(PROTOCOL_VERSION),
            r#"
IFS= read -r execute
IFS= read -r shutdown
printf '%s\n' '{"kind":"response","message":{"version":1,"id":2,"type":"shutdown_accepted"}}'
printf '%s\n' '{"kind":"response","message":{"version":1,"id":1,"type":"execution","data":{"task_id":1,"return_code":0,"output":"done"}}}'
IFS= read -r unexpected && exit 18
exit 0
"#,
        );
        let pid = worker.pid();
        let mut session = StataSession::with_config(worker, config()).unwrap();
        let task = session.execute_async("display 1").unwrap();
        session.shutdown().unwrap();
        assert_eq!(task.wait().unwrap().output, "done");
        assert_reaped(pid);
    });
}

#[test]
fn sync_wait_timeout_preserves_request_and_final_result() {
    with_cleanup_deadline(|| {
        let worker = fixture(
            Some(PROTOCOL_VERSION),
            r#"
IFS= read -r execute
/bin/sleep 0.3
printf '%s\n' '{"kind":"response","message":{"version":1,"id":1,"type":"execution","data":{"task_id":1,"return_code":0,"output":"done"}}}'
IFS= read -r shutdown
printf '%s\n' '{"kind":"response","message":{"version":1,"id":2,"type":"shutdown_accepted"}}'
"#,
        );
        let short = StataSessionConfig {
            request_timeout: SHORT,
            ..config()
        };
        let mut session = StataSession::with_config(worker, short).unwrap();
        assert!(matches!(
            session.execute("display 1"),
            Err(StataError::Timeout("waiting for Stata execution"))
        ));
        let task = session.last_task().unwrap();
        assert_eq!(task.wait_timeout(LIMIT).unwrap().output, "done");
        session.shutdown().unwrap();
    });
}

#[test]
fn rejects_a_response_for_the_wrong_task() {
    with_cleanup_deadline(|| {
        let worker = fixture(
            Some(PROTOCOL_VERSION),
            r#"
IFS= read -r execute
printf '%s\n' '{"kind":"response","message":{"version":1,"id":1,"type":"execution","data":{"task_id":9,"return_code":0,"output":"wrong task"}}}'
"#,
        );
        let mut session = StataSession::with_config(worker, config()).unwrap();
        assert!(matches!(
            session.execute("display 1"),
            Err(StataError::Protocol(_))
        ));
    });
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn configured_missing_library_fails_without_legacy_discovery() {
    with_cleanup_deadline(|| {
        let directory = Directory::new();
        let mut launch = native_worker(&directory.0);
        launch.installation.library = None;
        let worker = StataWorker::spawn_with_config(&launch).unwrap();
        let pid = worker.pid();
        assert!(matches!(
            StataSession::with_config(worker, config()),
            Err(StataError::Initialization(_))
        ));
        assert_reaped(pid);
    });
}

#[test]
fn late_interrupt_acknowledgement_cannot_complete_the_next_task() {
    with_cleanup_deadline(|| {
        let worker = fixture(
            Some(PROTOCOL_VERSION),
            r#"
IFS= read -r execute
printf '%s\n' '{"kind":"event","message":{"version":1,"event":"task_started","data":{"task_id":1}}}'
IFS= read -r interrupt
printf '%s\n' '{"kind":"response","message":{"version":1,"id":1,"type":"execution","data":{"task_id":1,"return_code":1,"output":"first"}}}'
IFS= read -r execute
printf '%s\n' '{"kind":"response","message":{"version":1,"id":2,"type":"interrupt_accepted","data":{"task_id":1}}}'
printf '%s\n' '{"kind":"response","message":{"version":1,"id":3,"type":"execution","data":{"task_id":3,"return_code":0,"output":"second"}}}'
IFS= read -r shutdown
printf '%s\n' '{"kind":"response","message":{"version":1,"id":4,"type":"shutdown_accepted"}}'
"#,
        );
        let short = StataSessionConfig {
            request_timeout: SHORT,
            ..config()
        };
        let mut session = StataSession::with_config(worker, short).unwrap();
        let first = session.execute_async("display 1").unwrap();
        assert!(matches!(
            first.interrupt(),
            Err(StataError::Timeout("waiting for Stata interrupt reply"))
        ));
        assert_eq!(first.wait_timeout(LIMIT).unwrap().output, "first");
        let second = session.execute_async("display 2").unwrap();
        assert_eq!(second.wait_timeout(LIMIT).unwrap().output, "second");
        session.shutdown().unwrap();
    });
}

fn collect_live_output(output: &mut stata_bridge::StataOutput) -> String {
    let mut sequence = 0;
    let mut combined = String::new();
    while let Some(chunk) = output.next_chunk_timeout(LIMIT).unwrap() {
        assert_eq!(chunk.sequence, sequence);
        sequence += 1;
        combined.push_str(&chunk.output);
    }
    combined
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn streams_ordered_unicode_while_stata_waits_for_the_consumer() {
    let directory = Directory::new();
    fs::write(
        directory.0.join("stream.do"),
        r#"
quietly {
    noisily display ("第一" + "行") _continue
    forvalues i = 1/120 {
        capture confirm file "release-first"
        if _rc == 0 continue, break
        sleep 50
    }
    confirm file "release-first"
    noisily display "・第二段"
    noisily display "第三行"
    forvalues i = 1/120 {
        capture confirm file "release-second"
        if _rc == 0 continue, break
        sleep 50
    }
    confirm file "release-second"
    noisily display "最后一行"
}
"#,
    )
    .unwrap();
    let mut session = StataSession::spawn(&native_worker(&directory.0), config()).unwrap();
    let start = Instant::now();
    let (task, mut output) = session.execute_streaming("do stream.do").unwrap();
    let mut seen = String::new();
    let mut sequence = 0;
    for (marker, release) in [("第一行", "release-first"), ("第三行", "release-second")] {
        while !seen.contains(marker) {
            let chunk = output
                .next_chunk_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap_or_else(|| panic!("stream ended early: {:?}", task.wait()));
            assert_eq!(chunk.task_id, task.id());
            assert_eq!(chunk.sequence, sequence);
            sequence += 1;
            seen.push_str(&chunk.output);
        }
        println!("{marker} arrived after {:?}", start.elapsed());
        assert!(matches!(
            task.wait_timeout(SHORT),
            Err(StataError::Timeout(_))
        ));
        fs::write(directory.0.join(release), "").unwrap();
    }
    while let Some(chunk) = output.next_chunk().unwrap() {
        assert_eq!(chunk.sequence, sequence);
        sequence += 1;
        seen.push_str(&chunk.output);
    }
    assert_eq!(
        seen.matches("第一行・第二段\n第三行\n最后一行\n").count(),
        1,
        "{seen}"
    );
    assert_eq!(seen, successful(task.wait().unwrap()));
    assert_eq!(seen, successful(session.execute("do stream.do").unwrap()));
    session.shutdown().unwrap();
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn interrupts_while_streaming_and_isolates_sessions() {
    let first_dir = Directory::new();
    let second_dir = Directory::new();
    for (directory, marker) in [(&first_dir, "first-only"), (&second_dir, "second-only")] {
        fs::write(
            directory.0.join("stream.do"),
            format!("display \"{marker}\"\nforvalues i=1/350 {{\n sleep 100\n}}\n"),
        )
        .unwrap();
    }

    let mut first = StataSession::spawn(&native_worker(&first_dir.0), config()).unwrap();
    let mut second = StataSession::spawn(&native_worker(&second_dir.0), config()).unwrap();
    let start = Instant::now();
    let (first_task, mut first_output) = first.execute_streaming("do stream.do").unwrap();
    let (second_task, mut second_output) = second.execute_streaming("do stream.do").unwrap();

    for (task, output, marker, other) in [
        (&first_task, &mut first_output, "first-only", "second-only"),
        (
            &second_task,
            &mut second_output,
            "second-only",
            "first-only",
        ),
    ] {
        let mut sequence = 0;
        let mut seen = String::new();
        while !seen.lines().any(|line| line == marker) {
            let chunk = output.next_chunk().unwrap().unwrap();
            assert_eq!(chunk.task_id, task.id());
            assert_eq!(chunk.sequence, sequence);
            sequence += 1;
            seen.push_str(&chunk.output);
        }
        task.interrupt().unwrap();
        while let Some(chunk) = output.next_chunk().unwrap() {
            assert_eq!(chunk.sequence, sequence);
            sequence += 1;
            seen.push_str(&chunk.output);
        }
        let result = task.wait().unwrap();
        assert_eq!(result.return_code, 1);
        assert_eq!(seen, result.output);
        assert!(seen.contains("--Break--") || seen.contains("--break--"));
        assert!(!seen.contains(other));
    }
    println!("both streams interrupted after {:?}", start.elapsed());
    display_two(&mut first);
    display_two(&mut second);
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn large_output_survives_an_unread_or_dropped_consumer() {
    let directory = Directory::new();
    let mut session = StataSession::spawn(&native_worker(&directory.0), config()).unwrap();
    successful(session.execute("set linesize 255").unwrap());
    fs::write(
        directory.0.join("large.do"),
        r#"quietly {
    forvalues i=1/30000 {
        noisily display "量:" %05.0f `i' " abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz"
    }
}
"#,
    )
    .unwrap();
    let command = "do large.do";
    let (task, mut output) = session.execute_streaming(command).unwrap();
    let result = successful(task.wait_timeout(LIMIT).unwrap());
    let actual = collect_live_output(&mut output);
    assert!(result == actual, "stream and final output differ");
    let expected: String = (1..=30000)
        .map(|index| format!("量:{index:05} abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz\n"))
        .collect();
    let first_line = actual.find("\n量:").unwrap() + 1;
    let end = first_line + expected.len();
    assert!(
        &actual[first_line..end] == expected,
        "unexpected large output content"
    );
    assert_eq!(
        actual
            .lines()
            .filter(|line| line.starts_with("量:"))
            .count(),
        30000
    );
    println!(
        "validated {} bytes with no consumer reads before completion",
        result.len()
    );

    let (task, output) = session.execute_streaming(command).unwrap();
    drop(output);
    assert!(
        successful(task.wait().unwrap()) == result,
        "dropped consumer changed result"
    );
    display_two(&mut session);
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn streaming_wakes_both_handles_when_the_worker_is_killed() {
    let directory = Directory::new();
    fs::write(
        directory.0.join("kill.do"),
        "display \"before-kill\"\nsleep 30000\n",
    )
    .unwrap();
    let mut session = StataSession::spawn(&native_worker(&directory.0), config()).unwrap();
    let pid = session.pid().unwrap();
    let (task, mut output) = session.execute_streaming("do kill.do").unwrap();
    assert!(
        output
            .next_chunk()
            .unwrap()
            .unwrap()
            .output
            .contains("before-kill")
    );
    assert_eq!(
        unsafe { libc::kill(pid.try_into().unwrap(), libc::SIGKILL) },
        0
    );
    assert!(matches!(task.wait(), Err(StataError::WorkerExited)));
    loop {
        match output.next_chunk() {
            Ok(Some(_)) => continue,
            Err(StataError::WorkerExited) => break,
            other => panic!("unexpected streaming result: {other:?}"),
        }
    }
    assert!(matches!(session.shutdown(), Err(StataError::WorkerExited)));
    assert_reaped(pid);
}

#[test]
fn incompatible_worker_receives_only_the_followup_sync_command() {
    for fields in [
        "",
        r#","streaming":true"#,
        r#","streaming":true,"streaming_protocol_version":99"#,
    ] {
        let body = format!(
            r#"
printf '%s\n' '{{"kind":"event","message":{{"version":1,"event":"ready","data":{{"pid":'"$$"'}}{fields}}}}}'
IFS= read -r request
case "$request" in
    *'"method":"execute"'*'"command":"safe-sync"'*) ;;
    *) exit 17 ;;
esac
printf '%s\n' '{{"kind":"response","message":{{"version":1,"id":1,"type":"execution","data":{{"task_id":1,"return_code":0,"output":"legacy"}}}}}}'
IFS= read -r shutdown
printf '%s\n' '{{"kind":"response","message":{{"version":1,"id":2,"type":"shutdown_accepted"}}}}'
"#
        );
        let mut session = StataSession::with_config(fixture(None, &body), config()).unwrap();
        assert!(!session.supports_streaming());
        assert!(matches!(
            session.execute_streaming("must-not-run"),
            Err(StataError::WorkerRejected { code, .. }) if code == "unsupported_streaming_protocol"
        ));
        assert_eq!(successful(session.execute("safe-sync").unwrap()), "legacy");
        session.shutdown().unwrap();
    }
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn stream_output_limit_reports_failure_and_preserves_session() {
    let directory = Directory::new();
    fs::write(
        directory.0.join("too-large.do"),
        r#"quietly {
    forvalues i=1/100000 {
        noisily display "abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz"
    }
}
"#,
    )
    .unwrap();
    let mut session = StataSession::spawn(&native_worker(&directory.0), config()).unwrap();
    let (task, mut output) = session.execute_streaming("do too-large.do").unwrap();
    assert!(matches!(
        task.wait(),
        Err(StataError::WorkerRejected { code, .. }) if code == "output_limit"
    ));
    let mut received = 0;
    loop {
        match output.next_chunk() {
            Ok(Some(chunk)) => received += chunk.output.len(),
            Err(StataError::WorkerRejected { code, .. }) if code == "output_limit" => break,
            other => panic!("unexpected stream termination: {other:?}"),
        }
    }
    assert!(received > 0 && received <= 8 * 1024 * 1024);
    println!("explicit output limit after streaming {received} bytes");
    display_two(&mut session);
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn stalled_ipc_reader_does_not_block_a_live_interrupt_or_leave_a_worker_running() {
    use stata_bridge::protocol::{Event, EventKind, ResponseResult, WorkerMessage};

    let directory = Directory::new();
    fs::write(
        directory.0.join("stall.do"),
        r#"quietly {
    forvalues i=1/9000 {
        noisily display "abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz"
    }
    file open marker using "pipe-filled", write text
    file write marker "ready"
    file close marker
    forvalues i=1/350 {
        sleep 100
    }
}
"#,
    )
    .unwrap();
    let mut worker = StataWorker::spawn_with_config(&native_worker(&directory.0)).unwrap();
    worker.wait_ready(LIMIT).unwrap();
    assert!(worker.supports_streaming());

    for task_id in [1, 2] {
        if task_id == 2 {
            fs::remove_file(directory.0.join("pipe-filled")).unwrap();
        }
        worker
            .send_request(
                &Request {
                    version: PROTOCOL_VERSION,
                    id: task_id,
                    method: RequestMethod::ExecuteStreaming {
                        streaming_protocol_version: Some(STREAMING_PROTOCOL_VERSION),
                        task_id,
                        command: "do stall.do".into(),
                    },
                },
                LIMIT,
            )
            .unwrap();
        assert!(matches!(
            worker.receive_message(LIMIT).unwrap(),
            Some(WorkerMessage::Event(Event {
                event: EventKind::TaskStarted { .. },
                ..
            }))
        ));
        let start = Instant::now();
        while !matches!(
            fs::read_to_string(directory.0.join("pipe-filled")).as_deref(),
            Ok("ready")
        ) {
            assert!(
                start.elapsed() < LIMIT,
                "Stata did not reach the sleep loop"
            );
            thread::sleep(Duration::from_millis(10));
        }

        if task_id == 1 {
            // Both requests go through the control reader while the worker's
            // output writer is backed up. Drain only after sending both.
            for (id, method) in [
                (3, RequestMethod::Ping),
                (4, RequestMethod::Interrupt { task_id }),
            ] {
                worker
                    .send_request(
                        &Request {
                            version: PROTOCOL_VERSION,
                            id,
                            method,
                        },
                        LIMIT,
                    )
                    .unwrap();
            }
            thread::sleep(Duration::from_millis(100));
            assert!(matches!(
                worker.receive_response(3, LIMIT).unwrap().result,
                ResponseResult::Pong
            ));
            assert!(matches!(
                worker.receive_response(4, LIMIT).unwrap().result,
                ResponseResult::InterruptAccepted { task_id: 1 }
            ));
            assert!(matches!(
                worker.receive_response(1, LIMIT).unwrap().result,
                ResponseResult::Execution { return_code: 1, .. }
            ));
            // Read the queued output, leaving the connection ready for task 2.
            while worker
                .receive_message(SHORT)
                .is_ok_and(|message| message.is_some())
            {}
        } else {
            let status = worker.wait_timeout(Duration::from_secs(14)).unwrap();
            assert!(!status.success(), "{status}");
            println!(
                "unread IPC pipe ended the worker after {:?}",
                start.elapsed()
            );
        }
    }
}

#[test]
fn streaming_rejects_mismatched_tasks_sequences_lengths_and_contents() {
    for (task_id, sequence, final_output, expected_error) in [
        (2, 0, "alpha", "unexpected output for task 2"),
        (1, 1, "alpha", "invalid output chunk for task 1"),
        (1, 0, "al", "stream length differs from execution output"),
        (
            1,
            0,
            "omega",
            "stream content differs from execution output",
        ),
    ] {
        let body = format!(
            r#"
printf '%s\n' '{{"kind":"event","message":{{"version":1,"event":"ready","data":{{"pid":'"$$"'}},"streaming":true,"streaming_protocol_version":1}}}}'
IFS= read -r execute
printf '%s\n' '{{"kind":"event","message":{{"version":1,"event":"task_started","data":{{"task_id":1}}}}}}'
printf '%s\n' '{{"kind":"event","message":{{"version":1,"event":"output_chunk","data":{{"task_id":{task_id},"sequence":{sequence},"output":"alpha"}}}}}}'
printf '%s\n' '{{"kind":"event","message":{{"version":1,"event":"output_end","data":{{"task_id":1,"next_sequence":1}}}}}}'
printf '%s\n' '{{"kind":"response","message":{{"version":1,"id":1,"type":"execution","data":{{"task_id":1,"return_code":0,"output":"{final_output}"}}}}}}'
"#
        );
        let worker = fixture(None, &body);
        let mut session = StataSession::with_config(worker, config()).unwrap();
        let (task, mut output) = session.execute_streaming("display 1").unwrap();
        if task_id == 1 && sequence == 0 {
            assert_eq!(output.next_chunk().unwrap().unwrap().output, "alpha");
        }
        assert!(matches!(
            task.wait(),
            Err(StataError::Protocol(message)) if message.starts_with(expected_error)
        ));
        assert!(matches!(
            output.next_chunk(),
            Err(StataError::Protocol(message)) if message.starts_with(expected_error)
        ));
    }
}

#[test]
#[cfg(target_arch = "aarch64")]
#[ignore = "requires a licensed Stata installation and the macOS C toolchain"]
fn streaming_identifies_the_loaded_library_instead_of_its_version_or_path() {
    use stata_bridge::protocol::{EventKind, ResponseResult};

    let directory = Directory::new();
    let mut launch = native_worker(&directory.0);
    let original = launch.installation.library.as_ref().unwrap();
    let alternate = directory.0.join(original.file_name().unwrap());
    let mut compiler = Command::new("cc")
        .args([
            "-dynamiclib",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/alternate-stata.c"
            ),
            "-o",
        ])
        .arg(&alternate)
        .spawn()
        .unwrap();
    let start = Instant::now();
    loop {
        if let Some(status) = compiler.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        if start.elapsed() > LIMIT {
            let _ = compiler.kill();
            compiler.wait().unwrap();
            panic!("compiling alternate Stata dylib timed out");
        }
        thread::sleep(Duration::from_millis(10));
    }
    // Exercise the fingerprint rather than just the preliminary size check.
    let original_size = fs::metadata(original).unwrap().len();
    fs::OpenOptions::new()
        .write(true)
        .open(&alternate)
        .unwrap()
        .set_len(original_size)
        .unwrap();

    let mut verified = StataSession::spawn(&launch, config()).unwrap();
    assert!(verified.supports_streaming());
    let (task, mut output) = verified.execute_streaming("display 1+1").unwrap();
    assert_eq!(
        collect_live_output(&mut output),
        successful(task.wait().unwrap())
    );
    verified.shutdown().unwrap();

    // Force dyld to select the alternate binary while the advertised path
    // still refers to the genuine factory image.
    let app = env::var_os("STATA_APP_PATH")
        .unwrap_or_else(|| "/Applications/StataNow/StataMP.app".into());
    let override_worker = StataWorker::spawn_command(
        Command::new(env!("CARGO_BIN_EXE_stata-worker"))
            .env("STATA_APP_PATH", app)
            .env("DYLD_LIBRARY_PATH", &directory.0)
            .current_dir(&directory.0),
    )
    .unwrap();
    let mut overridden = StataSession::with_config(override_worker, config()).unwrap();
    assert!(!overridden.supports_streaming());
    assert_eq!(
        successful(overridden.execute("display 1").unwrap()),
        "alternate library\n"
    );
    overridden.shutdown().unwrap();

    // Keep the genuine version and edition but directly select the different binary.
    launch.installation.library = Some(alternate);
    let mut worker = StataWorker::spawn_with_config(&launch).unwrap();
    let ready = worker.wait_ready(LIMIT).unwrap();
    assert!(matches!(ready.event, EventKind::Ready { .. }));
    assert_eq!(ready.streaming, Some(false));
    assert_eq!(ready.streaming_protocol_version, None);
    assert!(!worker.supports_streaming());
    let mut session = StataSession::with_config(worker, config()).unwrap();
    assert!(!session.supports_streaming());
    assert!(matches!(
        session.execute_streaming("display 1"),
        Err(StataError::WorkerRejected { code, .. }) if code == "unsupported_streaming_protocol"
    ));
    assert_eq!(
        successful(session.execute("display 1").unwrap()),
        "alternate library\n"
    );
    session.shutdown().unwrap();

    // A raw v1 caller can bypass negotiation. The worker must reject it too.
    let mut raw = StataWorker::spawn_with_config(&launch).unwrap();
    raw.wait_ready(LIMIT).unwrap();
    raw.send_request(
        &Request {
            version: PROTOCOL_VERSION,
            id: 1,
            method: RequestMethod::ExecuteStreaming {
                streaming_protocol_version: Some(STREAMING_PROTOCOL_VERSION),
                task_id: 1,
                command: "display 1".into(),
            },
        },
        LIMIT,
    )
    .unwrap();
    assert!(matches!(
        raw.receive_response(1, LIMIT).unwrap().result,
        ResponseResult::Error { code, .. } if code == "streaming_not_supported"
    ));
}

const STARTED: &str =
    r#"{"kind":"event","message":{"version":1,"event":"task_started","data":{"task_id":1}}}"#;
const ALPHA: &str = r#"{"kind":"event","message":{"version":1,"event":"output_chunk","data":{"task_id":1,"sequence":0,"output":"alpha"}}}"#;
const OMEGA: &str = r#"{"kind":"event","message":{"version":1,"event":"output_chunk","data":{"task_id":1,"sequence":1,"output":"omega"}}}"#;
const END_ONE: &str = r#"{"kind":"event","message":{"version":1,"event":"output_end","data":{"task_id":1,"next_sequence":1}}}"#;
const END_EMPTY: &str = r#"{"kind":"event","message":{"version":1,"event":"output_end","data":{"task_id":1,"next_sequence":0}}}"#;
const FINAL_ALPHA: &str = r#"{"kind":"response","message":{"version":1,"id":1,"type":"execution","data":{"task_id":1,"return_code":0,"output":"alpha"}}}"#;
const FINAL_EMPTY: &str = r#"{"kind":"response","message":{"version":1,"id":1,"type":"execution","data":{"task_id":1,"return_code":0,"output":""}}}"#;

fn streaming_fixture(frames: &[&str], after: &str) -> StataSession {
    let mut script = String::from(
        r#"
printf '%s\n' '{"kind":"event","message":{"version":1,"event":"ready","data":{"pid":'"$$"'},"streaming":true,"streaming_protocol_version":1}}'
IFS= read -r execute || exit 17
case "$execute" in
    *'"method":"execute_streaming"'*'"streaming_protocol_version":1'*) ;;
    *) exit 18 ;;
esac
"#,
    );
    for frame in frames {
        script.push_str(&format!("printf '%s\\n' '{frame}'\n"));
    }
    script.push_str(after);
    StataSession::with_config(fixture(None, &script), config()).unwrap()
}

#[test]
fn matching_execution_before_output_end_is_rejected() {
    let mut session = streaming_fixture(&[STARTED, ALPHA, FINAL_ALPHA, OMEGA], "");
    let (task, mut output) = session.execute_streaming("display 1").unwrap();
    assert_eq!(output.next_chunk().unwrap().unwrap().output, "alpha");
    for result in [task.wait().map(|_| ()), output.next_chunk().map(|_| ())] {
        assert!(
            matches!(
                result,
                Err(StataError::Protocol(message)) if message.contains("before OutputEnd")
            ),
            "premature matching execution response was not rejected"
        );
    }
    println!(
        "an early Execution(alpha) followed by OutputChunk(omega) was rejected by both handles"
    );
}

#[test]
fn output_end_requires_a_started_task_and_exactly_one_marker() {
    for (frames, expected) in [
        (
            &[STARTED, ALPHA, END_EMPTY, FINAL_ALPHA][..],
            "invalid OutputEnd sequence",
        ),
        (&[END_EMPTY, FINAL_EMPTY][..], "unexpected OutputEnd"),
        (
            &[STARTED, END_EMPTY, END_EMPTY, FINAL_EMPTY][..],
            "duplicate OutputEnd",
        ),
        (
            &[STARTED, ALPHA, END_ONE, OMEGA, FINAL_ALPHA][..],
            "output chunk after OutputEnd",
        ),
    ] {
        let mut session = streaming_fixture(frames, "");
        let (task, mut output) = session.execute_streaming("display 1").unwrap();
        assert!(
            matches!(task.wait(), Err(StataError::Protocol(message)) if message.contains(expected))
        );
        loop {
            match output.next_chunk() {
                Ok(Some(_)) => continue,
                Err(StataError::Protocol(message)) if message.contains(expected) => break,
                other => panic!("expected {expected}, got {other:?}"),
            }
        }
    }
}

#[test]
fn output_end_waits_for_the_execution_result_even_on_an_empty_stream() {
    for (frames, expected) in [
        (&[STARTED, ALPHA, END_ONE, FINAL_ALPHA][..], "alpha"),
        (&[STARTED, END_EMPTY, FINAL_EMPTY][..], ""),
    ] {
        let mut session = streaming_fixture(frames, "");
        let (task, mut output) = session.execute_streaming("display 1").unwrap();
        assert_eq!(collect_live_output(&mut output), expected);
        assert_eq!(successful(task.wait().unwrap()), expected);
    }

    let mut session = streaming_fixture(&[STARTED, END_EMPTY], "");
    let (task, mut output) = session.execute_streaming("display 1").unwrap();
    assert!(matches!(task.wait(), Err(StataError::WorkerExited)));
    assert!(matches!(output.next_chunk(), Err(StataError::WorkerExited)));
}

#[test]
fn late_output_after_a_complete_execution_closes_the_connection() {
    let after = format!("IFS= read -r shutdown || exit 17\nprintf '%s\\n' '{OMEGA}'\n");
    let mut session = streaming_fixture(&[STARTED, ALPHA, END_ONE, FINAL_ALPHA], &after);
    let (task, mut output) = session.execute_streaming("display 1").unwrap();
    assert_eq!(collect_live_output(&mut output), "alpha");
    assert_eq!(successful(task.wait().unwrap()), "alpha");
    assert!(matches!(
        session.shutdown(),
        Err(StataError::Protocol(message)) if message.contains("unexpected output")
    ));
}
