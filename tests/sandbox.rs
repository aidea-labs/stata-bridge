#![cfg(target_os = "macos")]

use std::env;
use std::fs;
use std::io::{self, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery};
use stata_bridge::sandbox::{SandboxPolicy, SandboxResourceLimits};
use stata_bridge::worker::{StataWorker, StataWorkerConfig};
use stata_bridge::{StataError, StataResult, StataSession};

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        let template = env::temp_dir()
            .canonicalize()
            .unwrap()
            .join("stata-bridge-sandbox-test.XXXXXXXX");
        let mut bytes = template.into_os_string().into_vec();
        bytes.push(0);
        assert!(!unsafe { libc::mkdtemp(bytes.as_mut_ptr().cast()) }.is_null());
        bytes.pop();
        Self(std::ffi::OsString::from_vec(bytes).into())
    }

    fn subdir(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir(&path).unwrap();
        path
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn worker_config() -> StataWorkerConfig {
    let app = env::var_os("STATA_APP_PATH").expect("set STATA_APP_PATH to a licensed Stata app");
    let install = StataDiscovery.discover_from_path(Path::new(&app)).unwrap();
    eprintln!("Stata {:?} {}", install.edition, install.version);
    StataWorkerConfig::new(env!("CARGO_BIN_EXE_stata-worker"), install)
}

fn spawn(config: StataWorkerConfig, policy: SandboxPolicy) -> io::Result<StataWorker> {
    StataWorker::spawn_sandboxed(&config.with_sandbox(policy))
}

fn ok(session: &mut StataSession, command: &str) -> String {
    let StataResult {
        return_code,
        output,
    } = session.execute(command).unwrap();
    assert_eq!(return_code, 0, "{command}: {output}");
    output
}

#[test]
#[ignore = "requires STATA_APP_PATH and a licensed Stata installation"]
fn stata_runs_with_a_private_home_and_temp() {
    let root = Directory::new();
    let temps = root.subdir("temps");
    let policy = SandboxPolicy::builder()
        .temp_parent(&temps)
        .build()
        .unwrap();
    let worker = spawn(worker_config(), policy).unwrap();
    let mut session = StataSession::new(worker).unwrap();
    ok(&mut session, "set linesize 255");
    assert!(ok(&mut session, "pwd").contains(temps.to_str().unwrap()));
    assert!(ok(&mut session, "display c(tmpdir)").contains(temps.to_str().unwrap()));
    ok(&mut session, "sysuse auto, clear");
    assert!(ok(&mut session, "regress price mpg").contains("238.8943"));
    session.shutdown().unwrap();
    assert_eq!(fs::read_dir(temps).unwrap().count(), 0);
}

fn plugin(workspace: &Path) {
    let source = workspace.join("probe.c");
    fs::write(&source, include_str!("fixtures/sandbox_probe.c")).unwrap();
    assert!(
        Command::new("/usr/bin/cc")
            .args(["-O0", "-dynamiclib"])
            .arg(&source)
            .arg("-o")
            .arg(workspace.join("bridge_probe.plugin"))
            .status()
            .unwrap()
            .success()
    );
}

fn denied(session: &mut StataSession, command: &str) {
    let result = session.execute(command).unwrap();
    assert_ne!(result.return_code, 0, "{command}: {}", result.output);
}

fn reaped(pid: u32) {
    let result = unsafe { libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), libc::WNOHANG) };
    assert_eq!(result, -1);
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
}

#[test]
#[ignore = "requires Stata and a macOS C compiler"]
fn filesystem_network_and_process_rules_apply_inside_stata() {
    let root = Directory::new();
    let workspace = root.subdir("workspace");
    let data = root.subdir("data");
    let denied_dir = root.subdir("denied");
    let visible = data.join("visible.csv");
    let hidden = denied_dir.join("hidden.csv");
    let alias = workspace.join("alias");
    let destination = denied_dir.join("no.dta");
    fs::write(&visible, "a,b\n1,2\n3,4\n").unwrap();
    fs::write(&hidden, "B\n").unwrap();
    symlink(&denied_dir, &alias).unwrap();
    symlink(&destination, workspace.join("write_alias.dta")).unwrap();
    let data_alias = root.0.join("data_alias");
    symlink(&data, &data_alias).unwrap();
    plugin(&workspace);

    let descriptor = fs::File::open(&hidden).unwrap();
    // Intentionally export a high fd to the worker, then verify it was closed.
    let inherited = unsafe { libc::fcntl(descriptor.as_raw_fd(), libc::F_DUPFD, 128) };
    assert!(inherited >= 128);
    let inherited = unsafe { OwnedFd::from_raw_fd(inherited) };
    let mut config = worker_config();
    config.current_dir = Some(workspace.clone());
    let policy = SandboxPolicy::builder()
        .allow_write(&workspace)
        .allow_read(&data_alias)
        .build()
        .unwrap();
    let worker = spawn(config, policy).unwrap();
    let pid = worker.pid();
    let mut session = StataSession::new(worker).unwrap();
    ok(&mut session, "set linesize 255");
    assert_eq!(ok(&mut session, "pwd").trim(), workspace.to_str().unwrap());

    ok(
        &mut session,
        &format!("insheet using \"{}\", clear", visible.display()),
    );
    ok(&mut session, "assert a[2] == 3");
    ok(&mut session, "save allowed.dta");
    assert!(workspace.join("allowed.dta").is_file());
    denied(
        &mut session,
        &format!("insheet using \"{}\", clear", hidden.display()),
    );
    denied(&mut session, "insheet using ../denied/hidden.csv, clear");
    denied(&mut session, "insheet using alias/hidden.csv, clear");
    denied(
        &mut session,
        &format!("save \"{}\", replace", destination.display()),
    );
    denied(&mut session, "save ../data/no.dta, replace");
    denied(&mut session, "save write_alias.dta, replace");
    assert!(!destination.exists());
    assert!(!data.join("no.dta").exists());
    let cd = session
        .execute(&format!("cd \"{}\"", denied_dir.display()))
        .unwrap();
    if cd.return_code == 0 {
        denied(&mut session, "insheet using hidden.csv, clear");
        denied(&mut session, "save cd-no.dta, replace");
    }
    ok(&mut session, &format!("cd \"{}\"", workspace.display()));

    ok(
        &mut session,
        "program bridge_probe, plugin using(bridge_probe.plugin)",
    );
    ok(&mut session, "plugin call bridge_probe, process");
    ok(
        &mut session,
        &format!(
            "plugin call bridge_probe, closed_fd {}",
            inherited.as_raw_fd()
        ),
    );
    ok(
        &mut session,
        &format!(
            "plugin call bridge_probe, read \"{}\" 97",
            visible.display()
        ),
    );
    for path in [
        hidden.clone(),
        Path::new("/System/Volumes/Data").join(hidden.strip_prefix("/").unwrap()),
        PathBuf::from(
            hidden
                .to_str()
                .unwrap()
                .replacen("/private/var/", "/var/", 1),
        ),
    ] {
        assert_eq!(fs::read(&path).unwrap(), b"B\n", "{}", path.display());
        ok(
            &mut session,
            &format!(
                "plugin call bridge_probe, read_denied \"{}\"",
                path.display()
            ),
        );
    }
    ok(
        &mut session,
        &format!(
            "plugin call bridge_probe, link \"{}\" new-link",
            visible.display()
        ),
    );
    assert!(!workspace.join("new-link").exists());

    let shell_marker = workspace.join("shell-marker");
    // The destination is writable, so a working shell would create it.
    session
        .execute("shell echo started > shell-marker")
        .unwrap();
    assert!(!shell_marker.exists());

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = listener.local_addr().unwrap();
    let baseline = TcpStream::connect(endpoint).unwrap();
    drop(listener.accept().unwrap());
    drop(baseline);
    listener.set_nonblocking(true).unwrap();
    ok(
        &mut session,
        &format!("plugin call bridge_probe, connect {}", endpoint.port()),
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );

    let raced = workspace.join("raced");
    symlink(&hidden, &raced).unwrap();
    let allowed_marker = workspace.join("marker");
    fs::write(&allowed_marker, "A").unwrap();
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        let changer = scope.spawn(|| {
            let next = workspace.join("next-link");
            let mut swaps = 0;
            while !done.load(Ordering::Relaxed) {
                let target = if swaps % 2 == 0 {
                    &allowed_marker
                } else {
                    &hidden
                };
                symlink(target, &next).unwrap();
                fs::rename(&next, &raced).unwrap();
                swaps += 1;
            }
            swaps
        });
        let result = session.execute("plugin call bridge_probe, race raced");
        done.store(true, Ordering::Relaxed);
        assert!(changer.join().unwrap() > 1);
        assert_eq!(result.unwrap().return_code, 0);
    });
    session.shutdown().unwrap();
    reaped(pid);
}

#[test]
#[ignore = "requires STATA_APP_PATH and a licensed Stata installation"]
fn stata_http_command_cannot_reach_a_local_endpoint() {
    let root = Directory::new();
    let workspace = root.subdir("workspace");
    let mut config = worker_config();
    config.current_dir = Some(workspace.clone());
    let policy = SandboxPolicy::builder()
        .allow_write(&workspace)
        .build()
        .unwrap();
    let worker = spawn(config, policy).unwrap();
    let pid = worker.pid();
    let mut session = StataSession::new(worker).unwrap();
    assert_eq!(ok(&mut session, "display 1+1").trim(), "2");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        let server = scope.spawn(|| {
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\nA",
                        );
                        break true;
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if done.load(Ordering::Relaxed) {
                            break false;
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("test HTTP listener failed: {error}"),
                }
            }
        });
        let result = session.execute(format!("copy \"http://{endpoint}/data\" network.txt"));
        done.store(true, Ordering::Relaxed);
        assert!(
            !server.join().unwrap(),
            "Stata reached the controlled HTTP endpoint"
        );
        match result {
            Ok(result) => assert_ne!(result.return_code, 0, "{}", result.output),
            Err(StataError::WorkerExited) => {
                eprintln!("Stata exited when initializing its network client under Seatbelt");
            }
            Err(error) => panic!("unexpected Stata HTTP failure: {error}"),
        }
    });
    match fs::read(workspace.join("network.txt")) {
        Ok(bytes) => assert!(bytes.is_empty(), "HTTP output contains unexpected data"),
        Err(error) => assert_eq!(error.kind(), io::ErrorKind::NotFound),
    }

    drop(session);
    reaped(pid);
}

#[test]
#[ignore = "requires STATA_APP_PATH and a licensed Stata installation"]
fn different_workers_keep_distinct_grants_and_drop_reaps() {
    let root = Directory::new();
    let left = root.subdir("left");
    let right = root.subdir("right");
    let temps = root.subdir("temps");
    let mut sessions = Vec::new();
    for path in [&left, &right] {
        let policy = SandboxPolicy::builder()
            .allow_write(path)
            .temp_parent(&temps)
            .build()
            .unwrap();
        sessions.push(StataSession::new(spawn(worker_config(), policy).unwrap()).unwrap());
    }
    for (index, session) in sessions.iter_mut().enumerate() {
        let own = [&left, &right][index];
        let other = [&right, &left][index];
        ok(session, "sysuse auto, clear");
        ok(session, &format!("save \"{}/mine.dta\"", own.display()));
        denied(session, &format!("save \"{}/other.dta\"", other.display()));
    }
    for (index, session) in sessions.iter_mut().enumerate() {
        let other = [&right, &left][index];
        denied(
            session,
            &format!("use \"{}/mine.dta\", clear", other.display()),
        );
    }
    assert_eq!(fs::read_dir(&temps).unwrap().count(), 2);
    let pids: Vec<_> = sessions
        .iter()
        .map(|session| session.pid().unwrap())
        .collect();
    drop(sessions);
    for pid in pids {
        reaped(pid);
    }
    assert_eq!(fs::read_dir(temps).unwrap().count(), 0);
}

#[test]
#[ignore = "requires Stata and a macOS C compiler"]
fn file_growth_limit_is_enforced_by_the_kernel() {
    let root = Directory::new();
    let workspace = root.subdir("workspace");
    let temps = root.subdir("temps");
    plugin(&workspace);
    let mut config = worker_config();
    config.current_dir = Some(workspace.clone());
    let policy = SandboxPolicy::builder()
        .allow_write(&workspace)
        .temp_parent(&temps)
        .resource_limits(SandboxResourceLimits {
            file_size_bytes: Some(4096),
            ..Default::default()
        })
        .build()
        .unwrap();
    let mut session = StataSession::new(spawn(config, policy).unwrap()).unwrap();
    ok(
        &mut session,
        "program bridge_probe, plugin using(bridge_probe.plugin)",
    );
    ok(&mut session, "plugin call bridge_probe, file_limit limited");
    assert_eq!(fs::metadata(workspace.join("limited")).unwrap().len(), 4096);
    session.shutdown().unwrap();

    assert_eq!(fs::read_dir(temps).unwrap().count(), 0);
}

#[test]
#[ignore = "requires STATA_APP_PATH and a licensed Stata installation"]
fn required_sandbox_rejects_unsupported_requests_and_unconfirmed_startup() {
    for builder in [
        SandboxPolicy::builder().allow_network(true),
        SandboxPolicy::builder().allow_subprocesses(true),
        SandboxPolicy::builder().resource_limits(SandboxResourceLimits {
            cpu_seconds: Some(1),
            ..Default::default()
        }),
        SandboxPolicy::builder().resource_limits(SandboxResourceLimits {
            memory_bytes: Some(1024),
            ..Default::default()
        }),
    ] {
        let policy = builder.build().unwrap();
        let error = spawn(worker_config(), policy)
            .err()
            .expect("launch must fail");
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    }
    let root = Directory::new();
    let temps = root.subdir("temps");
    let policy = SandboxPolicy::builder()
        .temp_parent(&temps)
        .build()
        .unwrap();
    let mut config = worker_config();
    let file = root.0.join("not-a-directory");
    fs::write(&file, "").unwrap();
    config.current_dir = Some(file);
    let error = spawn(config.clone(), policy.clone())
        .err()
        .expect("sandbox startup must fail");
    assert!(error.to_string().contains("Not a directory"), "{error}");
    assert_eq!(fs::read_dir(&temps).unwrap().count(), 0);

    config.current_dir = None;
    config.executable = "/usr/bin/true".into();
    let error = spawn(config, policy).err().expect("launch must fail");
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    assert_eq!(fs::read_dir(temps).unwrap().count(), 0);
}

#[test]
#[ignore = "requires STATA_APP_PATH and a licensed Stata installation"]
fn sandboxed_session_keeps_ipc_and_interrupt_working() {
    let root = Directory::new();
    let workspace = root.subdir("workspace");
    let script = workspace.join("task.do");
    fs::write(
        &script,
        r#"file open marker using started, write text
file write marker "ready"
file close marker
forvalues i = 1/300 {
    sleep 100
}
"#,
    )
    .unwrap();
    let mut config = worker_config();
    config.current_dir = Some(workspace.clone());
    let mut session = StataSession::new(
        spawn(
            config,
            SandboxPolicy::builder()
                .allow_write(&workspace)
                .build()
                .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    let task = session.execute_async("do task.do").unwrap();
    let marker = workspace.join("started");
    let start = std::time::Instant::now();
    while fs::read_to_string(&marker).as_deref().ok() != Some("ready") {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "Stata command did not start"
        );
        thread::sleep(Duration::from_millis(10));
    }
    task.interrupt().unwrap();
    assert_eq!(
        task.wait_timeout(Duration::from_secs(5))
            .unwrap()
            .return_code,
        1
    );
    assert_eq!(ok(&mut session, "display 2+2").trim(), "4");
    let pid = session.pid().unwrap();
    session.shutdown().unwrap();
    reaped(pid);
}

#[test]
fn invalid_seatbelt_profile_aborts_before_worker_ready() {
    let root = Directory::new();
    let output = Command::new(env!("CARGO_BIN_EXE_stata-worker"))
        .env_clear()
        .env(
            "STATA_BRIDGE_SANDBOX_BOOTSTRAP",
            serde_json::json!({
                "profile": "(version 1)(not-a-seatbelt-operation)",
                "current_dir": root.0,
                "file_size_bytes": null,
            })
            .to_string(),
        )
        .arg("--sandbox-bootstrap")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let startup: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(startup["sandbox_startup"], "failed");
    assert!(startup["message"].as_str().unwrap().contains("Seatbelt"));
}

#[test]
#[ignore = "requires STATA_APP_PATH and a licensed Stata installation"]
fn sandboxed_session_supports_streaming_without_native_graphics() {
    let policy = SandboxPolicy::builder().build().unwrap();
    let worker = spawn(worker_config(), policy).unwrap();
    let mut session = StataSession::new(worker).unwrap();
    assert!(session.supports_streaming());
    let (task, mut output) = session.execute_streaming("display 12345678").unwrap();
    let mut streamed = String::new();
    while let Some(chunk) = output.next_chunk().unwrap() {
        streamed.push_str(&chunk.output);
    }
    assert_eq!(task.wait().unwrap().return_code, 0);
    assert_eq!(streamed.trim(), "12345678");

    assert!(!session.supports_graphics());
    assert!(matches!(
        session.list_graphs(),
        Err(StataError::WorkerRejected { code, .. }) if code == "unsupported_graphics_protocol"
    ));
    session.shutdown().unwrap();
}
