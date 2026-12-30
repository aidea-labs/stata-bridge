#![cfg(unix)]

use rusqlite::Connection;
use stata_bridge::{
    StataWorkerConfig,
    discovery::{StataEdition, StataInstallation},
    execution::{RunLog, RunOptions, RunReceipt, RunSession, RunStatus},
};
use std::{fs, os::unix::fs::PermissionsExt};

#[test]
fn an_sdk_caller_runs_numbered_commands_and_receives_stored_output() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let worker = root.join("fixture-worker");
    fs::write(
        &worker,
        r#"#!/bin/sh
printf '{"kind":"event","message":{"version":1,"event":"ready","data":{"pid":%s}}}\n' "$$"
IFS= read -r first || exit 17
printf '%s\n' '{"kind":"response","message":{"version":1,"id":1,"type":"execution","data":{"task_id":1,"return_code":0,"output":"42\n"}}}'
IFS= read -r second || exit 18
printf '%s\n' '{"kind":"response","message":{"version":1,"id":2,"type":"execution","data":{"task_id":2,"return_code":111,"output":"not found\nr(111);\n"}}}'
IFS= read -r shutdown || exit 19
printf '%s\n' '{"kind":"response","message":{"version":1,"id":3,"type":"shutdown_accepted"}}'
"#,
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();

    let installation = StataInstallation {
        version: "test".into(),
        edition: StataEdition::MP,
        entry_path: root.to_owned(),
        install_dir: root.to_owned(),
        executable: worker.clone(),
        library: None,
        license: None,
    };
    let mut config = StataWorkerConfig::new(&worker, installation);
    config.current_dir = Some(root.to_owned());
    let path = root.join("mcp-history.db");
    let mut options = RunOptions::new(&path);
    options.log = Some(RunLog::Path("results.log".into()));

    let mut session = RunSession::spawn(&config, options).unwrap();
    let session_id = session.session_id().to_owned();
    let mut output = Vec::new();
    let first = session
        .run("display 42", |chunk| {
            output.push((chunk.run_id, chunk.sequence, chunk.text.to_owned()));
            Ok(())
        })
        .unwrap();
    let second = session
        .run("display missing", |chunk| {
            output.push((chunk.run_id, chunk.sequence, chunk.text.to_owned()));
            Ok(())
        })
        .unwrap();
    assert_eq!(
        first,
        RunReceipt {
            run_id: 1,
            status: RunStatus::Done,
            return_code: 0
        }
    );
    assert_eq!(
        second,
        RunReceipt {
            run_id: 2,
            status: RunStatus::Fail,
            return_code: 111
        }
    );
    assert!(!session.interrupt_handle().interrupt());
    let history = session.history();
    session.shutdown().unwrap();
    assert!(session.run("display 0", |_| Ok(())).is_err());
    drop(session);
    let exported = history.export_as_log("snapshots/result.log").unwrap();
    assert_eq!(exported, root.join("snapshots/result.log"));
    assert!(history.export_as_log(&exported).is_err());

    let db = Connection::open(path).unwrap();
    let mut statement = db
        .prepare("SELECT run_id,sequence,content FROM outputs WHERE session_id=? ORDER BY run_id,sequence")
        .unwrap();
    let recorded = statement
        .query_map([&session_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(output, recorded);
    assert_eq!(
        output,
        [(1, 0, "42\n".into()), (2, 0, "not found\nr(111);\n".into())]
    );
    let closed: bool = db
        .query_row(
            "SELECT closed_at IS NOT NULL FROM workers WHERE session_id=?",
            [&session_id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(closed);
    let log = fs::read_to_string(root.join("results.log")).unwrap();
    assert!(log.contains(". display 42\n42\n\n. display missing\nnot found\nr(111);\n"));
    let saved = fs::read_to_string(exported).unwrap();
    assert_eq!(saved.matches("opened on:").count(), 1);
    assert!(saved.contains(&format!("name:  stata_bridge_{session_id}")));
    fn body(log: &str) -> &str {
        log.split_once("\n\n")
            .unwrap()
            .1
            .rsplit_once("\n\n      name:")
            .unwrap()
            .0
    }
    assert_eq!(body(&saved), body(&log));
    let dofile = history.export_to_dofile("snapshots/analysis.do").unwrap();
    assert_eq!(dofile, root.join("snapshots/analysis.do"));
    assert!(history.export_to_dofile(&dofile).is_err());
    assert_eq!(
        fs::read_to_string(dofile).unwrap(),
        "display 42\n\n/* Error r(111)\n* The following command failed.\ndisplay missing\n*/\n"
    );
}
