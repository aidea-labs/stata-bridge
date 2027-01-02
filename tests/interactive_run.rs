//! Exercise the installed command shape with isolated user data and configuration.
use std::{
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn cli(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stata-cli"));
    command
        .env("STATA_BRIDGE_CONFIG_PATH", root.join("config.toml"))
        .env("STATA_BRIDGE_DATA_PATH", root.join("data"))
        .env("TMPDIR", root)
        .env("TEMP", root)
        .env("TMP", root)
        .env_remove("STATA_APP_PATH")
        .current_dir(root);
    command
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn licensed_cli(root: &Path) -> Command {
    let mut command = cli(root);
    if let Some(path) = std::env::var_os("STATA_APP_PATH") {
        command.env("STATA_APP_PATH", path);
    }
    command
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires licensed Stata with verified native journal streaming"]
fn long_do_file_has_one_run_and_exactly_the_streamed_output_in_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let marker = "abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz-abcdefghijklmnopqrstuvwxyz";
    std::fs::write(
        root.join("long.do"),
        format!("quietly {{\nset linesize 200\nforvalues i = 1/100000 {{\nnoisily display \"{marker}\"\n}}\n}}\n"),
    )
    .unwrap();
    let mut child = licensed_cli(root)
        .args(["run", "-t", "stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"do long.do\nexit\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.len() > 8 * 1024 * 1024);
    assert_eq!(text.lines().filter(|line| *line == marker).count(), 100_000);

    let db = rusqlite::Connection::open(root.join("data/.stata-bridge/worker.db")).unwrap();
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM runs WHERE run_id > 0", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
    let mut stmt = db
        .prepare("SELECT sequence,content FROM outputs WHERE run_id = 1 ORDER BY sequence")
        .unwrap();
    let mut rows = stmt.query([]).unwrap();
    let mut offset = 0;
    let mut seq = 0_u64;
    while let Some(row) = rows.next().unwrap() {
        assert_eq!(row.get::<_, u64>(0).unwrap(), seq);
        let chunk: String = row.get(1).unwrap();
        assert!(text[offset..].starts_with(&chunk));
        offset += chunk.len();
        seq += 1;
    }
    assert_eq!(offset, text.len());
}

#[test]
fn db_path_is_read_only_and_stdio_is_the_only_transport() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for args in [&[][..], &["--transport", "stdio"], &["-t", "stdio"]] {
        let out = cli(root)
            .arg("run")
            .args(args)
            .arg("--db-path")
            .output()
            .unwrap();
        assert_eq!(
            Path::new(success(out).trim()),
            root.join("data/.stata-bridge/worker.db")
        );
    }
    let out = cli(root)
        .args(["run", "--transport", "http"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let missing = cli(root)
        .env("STATA_APP_PATH", root.join("missing"))
        .arg("run")
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("STATA_APP_PATH"));
    assert!(!root.join("data").exists());
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[test]
fn default_history_uses_the_project_data_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    #[cfg(target_os = "macos")]
    let directory = Some(root.join("Library/Application Support/com.aidea-labs.stata-bridge"));
    #[cfg(target_os = "linux")]
    let directory = Some(root.join("xdg-data/stata-bridge"));
    #[cfg(windows)]
    let directory = directories::ProjectDirs::from("com", "aidea-labs", "stata-bridge")
        .map(|dirs| dirs.data_dir().to_owned());

    for data_path in [None, Some("")] {
        let mut command = cli(root);
        command.env("DATA_PATH", root.join("another-app"));
        #[cfg(unix)]
        command
            .env("HOME", root)
            .env("XDG_DATA_HOME", root.join("xdg-data"));
        match data_path {
            None => command.env_remove("STATA_BRIDGE_DATA_PATH"),
            Some(value) => command.env("STATA_BRIDGE_DATA_PATH", value),
        };
        let output = command.args(["run", "--db-path"]).output().unwrap();
        if let Some(directory) = &directory {
            assert_eq!(
                Path::new(success(output).trim()),
                directory.join("worker.db")
            );
            #[cfg(unix)]
            assert!(!directory.exists());
        } else {
            assert_eq!(output.status.code(), Some(1));
            assert!(output.stdout.is_empty());
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("Unable to determine Stata Bridge directories")
            );
        }
        assert!(!root.join("another-app").exists());
    }
}

#[test]
fn relative_history_override_uses_the_process_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let output = cli(root)
        .env("STATA_BRIDGE_DATA_PATH", "历史 data")
        .args(["run", "--db-path"])
        .output()
        .unwrap();
    let database = std::path::PathBuf::from(success(output).trim());
    assert!(database.ends_with("历史 data/.stata-bridge/worker.db"));
    assert_eq!(
        database.ancestors().nth(3).unwrap().canonicalize().unwrap(),
        root.canonicalize().unwrap()
    );
    assert!(!root.join("历史 data").exists());
}

fn execute(root: &Path, args: &[&str], code: &str) -> Output {
    let mut child = licensed_cli(root)
        .arg("run")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(code.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn invalid_working_dir_fails_before_opening_history() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("file"), "").unwrap();
    for path in ["missing", "file"] {
        let output = cli(root)
            .args(["run", "--working-dir", path])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("--working-dir") && error.contains(path),
            "{error}"
        );
    }
    assert!(!root.join("data").exists());
}

#[test]
#[ignore = "requires licensed Stata"]
fn working_dir_sets_stata_paths_and_initial_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("研究 project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("check.do"), "display 314159\n").unwrap();
    let out = success(execute(
        root,
        &["--working-dir", "研究 project"],
        "set linesize 255\npwd\nnoisily do check.do\ncd ..\npwd\nexit\n",
    ));
    let out_default = success(execute(root, &[], "set linesize 255\npwd\nexit\n"));
    let project = project.canonicalize().unwrap();
    let root = root.canonicalize().unwrap();
    assert!(
        out.lines()
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .filter_map(|path| path.canonicalize().ok())
            .any(|path| path == project),
        "{out}"
    );
    assert!(out.lines().any(|line| line == "314159"), "{out}");
    assert_eq!(
        Path::new(out.lines().last().unwrap())
            .canonicalize()
            .unwrap(),
        root
    );
    assert_eq!(Path::new(out_default.trim()).canonicalize().unwrap(), root);
    let db = rusqlite::Connection::open(root.join("data/.stata-bridge/worker.db")).unwrap();
    let workspaces = db
        .prepare("SELECT workspace FROM workers ORDER BY created_at")
        .unwrap()
        .query_map([], |row| {
            row.get::<_, String>(0).map(std::path::PathBuf::from)
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        workspaces
            .iter()
            .map(|path| path.canonicalize().unwrap())
            .collect::<Vec<_>>(),
        [project, root]
    );
}

#[test]
#[ignore = "requires licensed Stata"]
fn persistent_state_clean_output_and_one_history_row_per_block() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let code = "set obs 1\ngen x=40\nlocal label \"中文\"\nforvalues i=1/2 {\n quietly replace x=x+1\n}\ndisplay \"`label'\"\ndisplay x[1]\n  ExIt  \ndisplay 999\n";
    let out = success(execute(root, &[], code));
    assert!(out.ends_with("中文\n42\n"), "{out}");
    assert!(!out.contains("forvalues") && !out.contains("999"));
    let db = rusqlite::Connection::open(root.join("data/.stata-bridge/worker.db")).unwrap();
    let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(
        count(
            "SELECT count(*) FROM workers WHERE closed_at >= created_at AND length(worker_id)=8 AND author!='' AND stata_path!=''"
        ),
        1
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM runs WHERE status='Done' AND submitted_at <= started_at AND started_at <= finished_at AND return_code=0"
        ),
        7
    );
    assert_eq!(
        count("SELECT count(*) FROM runs WHERE run_id=0 AND command='Stata initialization'"),
        1
    );
    let block: String = db
        .query_row("SELECT command FROM runs WHERE run_id=4", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(block, "forvalues i=1/2 {\n quietly replace x=x+1\n}");
    let journal:String=db.query_row("SELECT group_concat(content,'') FROM (SELECT content FROM outputs ORDER BY run_id,sequence)",[],|row|row.get(0)).unwrap();
    assert_eq!(journal, out);
    assert_eq!(success(execute(root, &["-t", "stdio"], "di _N\n")), "0\n");
    assert_eq!(
        count("SELECT count(*) FROM workers WHERE closed_at IS NOT NULL"),
        2
    );
    assert_eq!(count("SELECT count(*) FROM runs WHERE run_id=1"), 2);
    assert!(!root.join(".stata").exists());
}

#[test]
#[ignore = "requires licensed Stata"]
fn log_mirrors_sqlite_in_order_in_the_initial_working_dir() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("project");
    std::fs::create_dir(&project).unwrap();
    success(execute(
        root,
        &["--log", "--working-dir", "project"],
        "display 12345\ncd ..\ndisplay 67890\nexit\n",
    ));
    let files = std::fs::read_dir(project.join(".stata"))
        .unwrap()
        .map(|file| file.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 1);
    let log = std::fs::read_to_string(&files[0]).unwrap();
    let db = rusqlite::Connection::open(root.join("data/.stata-bridge/worker.db")).unwrap();
    let session: String = db
        .query_row("SELECT session_id FROM workers", [], |row| row.get(0))
        .unwrap();
    assert!(log.contains(&format!("name:  stata_bridge_{session}")));
    assert!(log.contains("log type:  text"));
    let mut statement = db
        .prepare(
            "SELECT r.command, GROUP_CONCAT(o.content,'')
         FROM runs r JOIN (SELECT * FROM outputs ORDER BY sequence) o USING(session_id,run_id)
         GROUP BY r.run_id ORDER BY r.run_id",
        )
        .unwrap();
    let sections = statement
        .query_map([], |row| {
            let command: String = row.get(0)?;
            let content: String = row.get(1)?;
            Ok(format!(". {command}\n{content}"))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(sections.len(), 3);
    assert!(log.contains(&sections.join("\n")), "{log}");
    assert!(
        !log.contains("[run ") && log.contains("closed on:"),
        "{log}"
    );
    assert!(!root.join(".stata").exists());

    success(execute(
        root,
        &["--log", "manual.log", "--working-dir", "project"],
        "display 88888\ndisplay 40 + ///\n 2\nprogram define demo\n display 7\nend\ndemo\nexit\n",
    ));
    let log = std::fs::read_to_string(project.join("manual.log")).unwrap();
    assert!(
        log.contains(concat!(
            ". display 88888\n88888\n\n",
            ". display 40 + ///\n>  2\n42\n\n",
            ". program define demo\n  1.  display 7\n  2. end\n\n",
            ". demo\n7\n",
        )),
        "{log}"
    );
}

#[test]
#[ignore = "requires licensed Stata"]
fn error_is_printed_once_and_does_not_poison_subsequent_input() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let out = execute(
        root,
        &["--transport", "stdio"],
        "display missing_variable\ndisplay 37 ///\n + 5\nexit\n",
    );
    assert!(!out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.matches("r(111)").count(), 1, "{text}");
    assert!(text.ends_with("r(111);\n42\n"), "{text}");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("r(111)"));
    let db = rusqlite::Connection::open(root.join("data/.stata-bridge/worker.db")).unwrap();
    let count:i64=db.query_row("SELECT count(*) FROM runs WHERE (run_id=1 AND status='Fail' AND return_code=111 AND failure_reason='StataError') OR (run_id=2 AND status='Done' AND return_code=0)",[],|r|r.get(0)).unwrap();
    assert_eq!(count, 2);
}

#[test]
#[ignore = "requires licensed Stata"]
fn exiting_without_a_command_does_not_record_a_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    success(execute(root, &["--log", "empty.log"], "\nexit\n"));
    let db = rusqlite::Connection::open(root.join("data/.stata-bridge/worker.db")).unwrap();
    let counts: (i64, i64) = db
        .query_row(
            "SELECT (SELECT count(*) FROM workers), (SELECT count(*) FROM runs)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, (0, 0));
    let log = std::fs::read_to_string(root.join("empty.log")).unwrap();
    assert!(
        !log.contains("Stata initialization") && log.contains("closed on:"),
        "{log}"
    );
}

#[test]
#[ignore = "requires licensed Stata"]
fn preparation_failure_is_recorded_alongside_initialization() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let scratch = root.join("stata$files");
    std::fs::create_dir(&scratch).unwrap();
    let mut child = licensed_cli(root)
        .env("TMPDIR", &scratch)
        .env("TEMP", &scratch)
        .env("TMP", &scratch)
        .args(["run", "--log", "failure.log"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let code = "display 123 ///\n + 1";
    writeln!(child.stdin.take().unwrap(), "{code}").unwrap();
    let result = child.wait_with_output().unwrap();
    let error = "Invalid temporary directory for Stata include";
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&result.stderr).trim(), error);
    let db = rusqlite::Connection::open(root.join("data/.stata-bridge/worker.db")).unwrap();
    let runs = db
        .prepare("SELECT run_id, command, status FROM runs ORDER BY run_id")
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        runs,
        [
            (0, "Stata initialization".into(), "Done".into()),
            (1, code.into(), "Fail".into())
        ]
    );
    let recorded: String = db
        .query_row(
            "SELECT content FROM outputs WHERE run_id=1 AND kind='error'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(recorded, error);
    let log = std::fs::read_to_string(root.join("failure.log")).unwrap();
    assert!(
        log.contains(&format!(". display 123 ///\n>  + 1\n{error}")),
        "{log}"
    );
}

#[test]
#[ignore = "requires licensed Stata"]
fn full_multiline_commands_and_do_file_abbreviations_run_in_one_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(
        root.join("legacy.do"),
        "pr de demo_legacy\n display 43\nend\n",
    )
    .unwrap();
    let out = success(execute(
        root,
        &[],
        concat!(
            "display 40 + ///\n2\n",
            "program define demo_full\n display 44\nend\n",
            "demo_full\n",
            "do legacy.do\n",
            "demo_legacy\n",
            "input x\n7\nend\n",
            "forvalues i=1/2 {\n display x[1] + `i'\n}\nexit\n",
        ),
    ));
    let values = out
        .lines()
        .filter_map(|line| line.trim().parse::<i32>().ok())
        .collect::<Vec<_>>();
    assert_eq!(values, [42, 44, 43, 8, 9], "{out}");
}

#[test]
fn startup_and_batch_require_file_arguments() {
    let temp = tempfile::tempdir().unwrap();
    for option in ["--do", "--batch"] {
        let output = cli(temp.path()).args(["run", option]).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
    }
    assert!(!temp.path().join("data").exists());
}

#[test]
#[ignore = "requires licensed Stata"]
fn setup_file_leaves_the_worker_available_for_more_commands() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("setup.do"), "quietly set obs 7\n").unwrap();
    let out = success(execute(root, &["--do", "setup.do"], "display _N\nexit\n"));
    assert_eq!(out.lines().last(), Some("7"), "{out}");
    assert!(!root.join(".stata").exists());
}

#[test]
#[ignore = "requires licensed Stata"]
fn batch_runs_multiple_files_in_order_and_logs_to_one_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let steps = root.join("steps");
    std::fs::create_dir(&steps).unwrap();
    for (path, code) in [
        (
            root.join("setup.do"),
            "quietly set obs 1\nquietly gen x=10\ncd steps\n",
        ),
        (steps.join("a.do"), "quietly replace x=x+11\ndisplay x[1]\n"),
        (
            steps.join("b space.do"),
            "quietly replace x=x*2\ndisplay x[1]\n",
        ),
        (steps.join("c.do"), "quietly replace x=x+1\ndisplay x[1]\n"),
    ] {
        std::fs::write(path, code).unwrap();
    }
    let output = success(execute(
        root,
        &["--batch", "a.do", "b space.do", "c.do", "--do", "setup.do"],
        "display 99999\n",
    ));
    let values = output
        .lines()
        .filter_map(|line| line.trim().parse::<i32>().ok())
        .collect::<Vec<_>>();
    assert_eq!(values, [21, 42, 43], "{output}");

    let db = rusqlite::Connection::open(root.join("data/.stata-bridge/worker.db")).unwrap();
    let workers: u32 = db
        .query_row(
            "SELECT count(*) FROM workers WHERE closed_at IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(workers, 1);
    let mut query = db
        .prepare("SELECT command FROM runs WHERE run_id>0 ORDER BY run_id")
        .unwrap();
    let commands = query
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        commands,
        [
            "do \"setup.do\"",
            "do \"a.do\"",
            "do \"b space.do\"",
            "do \"c.do\"",
        ]
    );
    let mut logs = std::fs::read_dir(root.join(".stata")).unwrap();
    let log = std::fs::read_to_string(logs.next().unwrap().unwrap().path()).unwrap();
    assert!(logs.next().is_none());
    for command in &commands {
        assert!(log.contains(&format!("\n. {command}\n")));
    }
    assert!(!log.contains("[run ") && log.contains("closed on:"));
    assert!(!steps.join(".stata").exists());
}

#[test]
#[ignore = "requires licensed Stata"]
fn batch_stops_on_failure_and_honors_an_explicit_log() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("fail.do"), "error 459\n").unwrap();
    std::fs::write(root.join("later.do"), "display 99999\n").unwrap();
    let output = execute(
        root,
        &["--batch", "fail.do", "later.do", "--log", "batch.log"],
        "",
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("459"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("99999"));
    let log = std::fs::read_to_string(root.join("batch.log")).unwrap();
    assert!(
        log.contains(". do \"fail.do\"") && log.contains("r(459);"),
        "{log}"
    );
    assert!(!log.contains("[run ") && log.contains("closed on:"));
    assert!(!root.join(".stata").exists());
    let db = rusqlite::Connection::open(root.join("data/.stata-bridge/worker.db")).unwrap();
    let runs: u32 = db
        .query_row("SELECT count(*) FROM runs WHERE run_id>0", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(runs, 1);
}

#[cfg(unix)]
mod batch_interrupt {
    use super::*;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        process::Child,
        thread,
        time::{Duration, Instant},
    };

    struct BatchChild(Child);

    impl Drop for BatchChild {
        fn drop(&mut self) {
            if self.0.try_wait().ok().flatten().is_none() {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }

    fn spawn(command: &mut Command) -> BatchChild {
        BatchChild(
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }

    fn wait_for_marker(child: &mut BatchChild, path: &Path) {
        let start = Instant::now();
        while !path.exists() {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "CLI exited before {}",
                path.display()
            );
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "Missing {}",
                path.display()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn interrupt(child: &BatchChild) {
        // Signal only the test-owned CLI. Its worker has its own process group.
        assert_eq!(
            unsafe { libc::kill(child.0.id() as libc::pid_t, libc::SIGINT) },
            0
        );
    }

    fn assert_cancelled(mut child: BatchChild) {
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break status;
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "Batch did not exit"
            );
            thread::sleep(Duration::from_millis(10));
        };
        let mut stderr = String::new();
        use std::io::Read;
        child
            .0
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert_eq!(status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("Stata batch cancelled."), "{stderr}");
    }

    fn runs(root: &Path) -> Vec<(String, String, Option<i32>)> {
        let db = rusqlite::Connection::open(root.join("data/.stata-bridge/worker.db")).unwrap();
        let closed: bool = db
            .query_row("SELECT closed_at IS NOT NULL FROM workers", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(closed);
        db.prepare("SELECT command,status,return_code FROM runs ORDER BY run_id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    }

    #[test]
    #[ignore = "requires licensed Stata"]
    fn interrupt_during_worker_startup_starts_no_batch_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let cli_copy = root.join("stata-cli");
        fs::copy(env!("CARGO_BIN_EXE_stata-cli"), &cli_copy).unwrap();
        let worker_wrapper = root.join("stata-worker");
        fs::write(
            &worker_wrapper,
            r#"#!/bin/sh
: > worker-starting
attempt=0
while [ "$attempt" -lt 100 ]; do
    if [ -f allow-worker-start ]; then
        exec "$TEST_REAL_STATA_WORKER" "$@"
    fi
    attempt=$((attempt + 1))
    sleep 0.05
done
exit 1
"#,
        )
        .unwrap();
        fs::set_permissions(&worker_wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            root.join("first.do"),
            "display \"first file must not run\"\n",
        )
        .unwrap();
        fs::write(
            root.join("second.do"),
            "display \"second file must not run\"\n",
        )
        .unwrap();
        let mut child = spawn(
            Command::new(&cli_copy)
                .envs(
                    licensed_cli(root)
                        .get_envs()
                        .filter_map(|(key, value)| value.map(|value| (key, value))),
                )
                .current_dir(root)
                .env("TEST_REAL_STATA_WORKER", env!("CARGO_BIN_EXE_stata-worker"))
                .args([
                    "run",
                    "--batch",
                    "first.do",
                    "second.do",
                    "--log",
                    "startup.log",
                ]),
        );
        wait_for_marker(&mut child, &root.join("worker-starting"));
        interrupt(&child);
        fs::write(root.join("allow-worker-start"), "").unwrap();
        assert_cancelled(child);
        let db = rusqlite::Connection::open(root.join("data/.stata-bridge/worker.db")).unwrap();
        let counts: (i64, i64) = db
            .query_row(
                "SELECT (SELECT count(*) FROM workers), (SELECT count(*) FROM runs)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(counts, (0, 0));
        let log = fs::read_to_string(root.join("startup.log")).unwrap();
        assert!(
            !log.contains("first.do") && !log.contains("second.do") && log.contains("closed on:"),
            "{log}"
        );
    }

    #[test]
    #[ignore = "requires licensed Stata"]
    fn interrupt_running_file_preserves_its_output_and_skips_the_rest() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("first.do"), "display \"Completed first file\"\n").unwrap();
        fs::write(
            root.join("active.do"),
            r#"display "Before the interruption"
quietly {
    file open ready using "active-started", write text
    file write ready "ready"
    file close ready
    forvalues i = 1/50 {
        sleep 250
    }
}
"#,
        )
        .unwrap();
        fs::write(
            root.join("later.do"),
            "display \"Later file must not run\"\n",
        )
        .unwrap();
        let mut child = spawn(licensed_cli(root).args([
            "run",
            "--batch",
            "first.do",
            "active.do",
            "later.do",
            "--log",
            "running.log",
        ]));
        wait_for_marker(&mut child, &root.join("active-started"));
        interrupt(&child);
        assert_cancelled(child);
        assert_eq!(
            runs(root),
            [
                ("Stata initialization".into(), "Done".into(), Some(0)),
                ("do \"first.do\"".into(), "Done".into(), Some(0)),
                ("do \"active.do\"".into(), "Interrupt".into(), Some(1)),
            ]
        );
        let log = fs::read_to_string(root.join("running.log")).unwrap();
        assert!(
            log.contains("Completed first file") && log.contains("--Break--"),
            "{log}"
        );
        assert!(
            log.contains("closed on:") && !log.contains("later.do"),
            "{log}"
        );
    }
}
