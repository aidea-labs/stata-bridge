#![cfg(target_os = "macos")]

use std::env;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery};
use stata_bridge::runtime::StataRuntime;
use stata_bridge::worker::StataWorker;

const READY_TIMEOUT: Duration = Duration::from_secs(8);
const SOFT_TIMEOUT: Duration = Duration::from_secs(15);
const BASELINE_TIMEOUT: Duration = Duration::from_secs(55);
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const TASK_DURATION: Duration = Duration::from_secs(35);
const MODE_ENV: &str = "STATA_BRIDGE_INTERRUPT_TEST";

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        let path = env::temp_dir().join(format!(
            "stata-bridge-interrupt-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let directory = Self(path);
        fs::write(
            directory.0.join("long-task.do"),
            r#"forvalues i = 1/350 {
    sleep 100
    if `i' == 1 {
        file open ready using "task-started", write text
        file write ready "ready"
        file close ready
    }
}
display "long-task completed"
"#,
        )
        .unwrap();
        directory
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wait_until_started(directory: &Path) -> bool {
    let started = Instant::now();
    let marker = directory.join("task-started");
    while started.elapsed() < READY_TIMEOUT {
        if matches!(fs::read_to_string(&marker).as_deref(), Ok("ready")) {
            return true;
        }
        thread::sleep(POLL_INTERVAL);
    }
    false
}

fn verify_runtime_child(mode: &str, timeout: Duration) {
    let directory = TestDirectory::new();
    let mut child = Command::new(env::current_exe().unwrap())
        .args(["--ignored", "--exact", "runtime_child", "--nocapture"])
        .env(MODE_ENV, mode)
        .current_dir(&directory.0)
        .spawn()
        .unwrap();
    let started = Instant::now();

    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(
                status.success(),
                "{mode} runtime child exited with {status}"
            );
            return;
        }
        if started.elapsed() >= timeout {
            if let Err(error) = child.kill() {
                assert!(
                    child.try_wait().unwrap().is_some(),
                    "{mode} runtime child exceeded {timeout:?} and could not be killed: {error}"
                );
            }
            let status = child.wait().unwrap();
            panic!("{mode} runtime child exceeded {timeout:?} and was reaped ({status})");
        }
        thread::sleep(POLL_INTERVAL);
    }
}

#[test]
#[ignore = "requires STATA_APP_PATH and a licensed Stata installation"]
fn soft_interrupt_keeps_session_usable() {
    verify_runtime_child("soft", SOFT_TIMEOUT);
}

#[test]
#[ignore = "requires Stata and takes at least 35 seconds"]
fn uninterrupted_task_baseline() {
    verify_runtime_child("baseline", BASELINE_TIMEOUT);
}

#[test]
#[ignore = "requires STATA_APP_PATH and a licensed Stata installation"]
fn hard_interrupt_reaps_worker_and_keeps_parent_alive() {
    let directory = TestDirectory::new();
    symlink(env::current_exe().unwrap(), directory.0.join("test-driver")).unwrap();
    let launcher = directory.0.join("worker-fixture");
    fs::write(
        &launcher,
        "#!/bin/sh\ncd \"$(dirname \"$0\")\" || exit 1\nSTATA_BRIDGE_INTERRUPT_TEST=hard exec ./test-driver --ignored --exact runtime_child --nocapture\n",
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();

    let parent_pid = std::process::id();
    let mut worker = StataWorker::spawn(&launcher).unwrap();
    let started = wait_until_started(&directory.0);
    let status = worker.terminate().unwrap();
    assert!(started, "worker did not reach the long Stata command");
    assert_eq!(status.signal(), Some(9));
    assert_eq!(worker.wait().unwrap(), status);
    assert_eq!(worker.terminate().unwrap(), status);
    assert_eq!(std::process::id(), parent_pid);
    println!(
        "Worker {} exited with {status}; parent {parent_pid} is still running",
        worker.pid()
    );
}

#[test]
#[ignore = "subprocess fixture"]
fn runtime_child() {
    let Ok(mode) = env::var(MODE_ENV) else {
        return;
    };
    let installation = StataDiscovery.load_from_env().expect("set STATA_APP_PATH");

    // Initialize before spawning the interrupt thread because new() sets
    // the process environment. This fixture never calls native shutdown.
    let mut runtime = unsafe { StataRuntime::new(installation).unwrap() };
    assert!(runtime.interrupt_handle().is_err());
    let rc = unsafe { runtime.initialize().unwrap() };
    let version = unsafe { runtime.execute("display c(stata_version)").unwrap() };
    println!(
        "Runtime initialized with code {rc}, Stata version {}",
        version.output.trim()
    );

    let handle = runtime.interrupt_handle().unwrap();
    assert!(!unsafe { handle.request_break() });
    let interrupter = (mode == "soft").then(|| {
        let handle = handle.clone();
        thread::spawn(move || {
            assert!(
                wait_until_started(Path::new(".")),
                "Stata never wrote its start marker"
            );
            // Exercise the cross-thread call in an isolated, time-limited
            // process. This test is evidence for this build only.
            assert!(unsafe { handle.request_break() });
            assert!(!unsafe { handle.request_break() });
        })
    });

    let started = Instant::now();
    let result = unsafe { runtime.execute("do long-task.do").unwrap() };
    let elapsed = started.elapsed();
    println!(
        "{mode} command elapsed {elapsed:.3?}, code {}\n{}",
        result.return_code, result.output
    );

    if let Some(interrupter) = interrupter {
        interrupter.join().unwrap();
        assert!(elapsed < TASK_DURATION);
        assert_eq!(result.return_code, 1);
        assert!(result.output.to_ascii_lowercase().contains("--break--"));
        assert!(
            !result
                .output
                .lines()
                .any(|line| line.trim() == "long-task completed")
        );

        assert!(!unsafe { handle.request_break() });
        let result = unsafe { runtime.execute("display 1+1").unwrap() };
        println!(
            "Post-break command returned {}\n{}",
            result.return_code, result.output
        );
        assert_eq!(result.return_code, 0);
        assert!(result.output.lines().any(|line| line.trim() == "2"));
        drop(runtime);
        assert!(!unsafe { handle.request_break() });
    } else {
        assert_eq!(mode, "baseline", "hard interrupt should kill this process");
        assert!(elapsed >= TASK_DURATION);
        assert_eq!(result.return_code, 0);
        assert!(
            result
                .output
                .lines()
                .any(|line| line.trim() == "long-task completed")
        );
    }
}
