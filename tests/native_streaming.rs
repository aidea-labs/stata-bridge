//! Opt-in acceptance tests for a real, licensed Stata installation.
//! Run with STATA_APP_PATH selecting an installed Stata executable or directory.
//! The live test intentionally fails if native streaming is not yet advertised.
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery};
use stata_bridge::{StataError, StataSession, StataSessionConfig, StataWorkerConfig};

fn session(directory: &Path) -> StataSession {
    let installation = StataDiscovery
        .load_from_env()
        .expect("set STATA_APP_PATH to a licensed Stata installation");
    let worker_path = std::env::var_os("STATA_TEST_BINARY_DIR")
        .map(|dir| PathBuf::from(dir).join(format!("stata-worker{}", std::env::consts::EXE_SUFFIX)))
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_stata-worker")));
    let mut worker = StataWorkerConfig::new(worker_path, installation);
    worker.current_dir = Some(directory.to_path_buf());
    let config = StataSessionConfig {
        initialization_timeout: Duration::from_secs(30),
        request_timeout: Duration::from_secs(30),
        shutdown_timeout: Duration::from_secs(15),
    };
    StataSession::spawn(&worker, config).expect("start licensed native Stata worker")
}

#[test]
#[ignore = "requires installed, licensed Stata; verifies buffered fallback"]
fn native_buffered_execution_and_capabilities() {
    let temp = tempfile::tempdir().unwrap();
    let mut stata = session(temp.path());
    let result = stata.execute("display 314159").unwrap();
    assert_eq!(result.return_code, 0);
    assert!(result.output.lines().any(|line| line.trim() == "314159"));
    if !stata.supports_streaming() {
        assert!(matches!(
            stata.execute_streaming("display 271828"),
            Err(StataError::WorkerRejected { .. })
        ));
        let result = stata.execute("display 271828").unwrap();
        assert_eq!(result.return_code, 0);
        assert!(result.output.lines().any(|line| line.trim() == "271828"));
    }
    stata.shutdown().unwrap();
}

#[test]
#[ignore = "requires a licensed Stata build with verified native streaming"]
fn native_stream_arrives_before_completion_and_matches_buffered_output() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("stream.do"),
        r#"
quietly {
    noisily display "第一段"
    forvalues i=1/200 {
        capture confirm file "release-stream"
        if _rc == 0 continue, break
        sleep 50
    }
    confirm file "release-stream"
    noisily display "第二段"
}
"#,
    )
    .unwrap();
    let mut stata = session(temp.path());
    assert!(
        stata.supports_streaming(),
        "native streaming is not advertised for this Stata build"
    );
    let (task, mut output) = stata.execute_streaming("do stream.do").unwrap();
    let mut sequence = 0;
    let mut seen = String::new();
    while !seen.contains("第一段") {
        let chunk = output
            .next_chunk_timeout(Duration::from_secs(5))
            .unwrap()
            .expect("stream ended before first marker");
        assert_eq!(chunk.task_id, task.id());
        assert_eq!(chunk.sequence, sequence);
        sequence += 1;
        seen.push_str(&chunk.output);
    }
    assert!(matches!(
        task.wait_timeout(Duration::from_millis(100)),
        Err(StataError::Timeout(_))
    ));
    std::fs::write(temp.path().join("release-stream"), b"").unwrap();
    while let Some(chunk) = output.next_chunk().unwrap() {
        assert_eq!(chunk.task_id, task.id());
        assert_eq!(chunk.sequence, sequence);
        sequence += 1;
        seen.push_str(&chunk.output);
    }
    let result = task.wait().unwrap();
    assert_eq!(result.return_code, 0);
    assert_eq!(result.output, seen);
    assert_eq!(seen.lines().filter(|line| *line == "第一段").count(), 1);
    assert_eq!(seen.lines().filter(|line| *line == "第二段").count(), 1);
    let buffered = stata.execute("do stream.do").unwrap();
    assert_eq!(buffered.return_code, 0);
    assert_eq!(buffered.output, seen);
    stata.shutdown().unwrap();
}

#[test]
#[ignore = "requires a licensed Stata build with verified native streaming"]
fn native_stream_preserves_long_unicode_and_repeated_output() {
    use std::fmt::Write;

    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("burst.do"),
        r#"
quietly {
    forvalues i=1/12500 {
        noisily display "ROW|" %05.0f `i' "|" _dup(20) "中🧪é" "漢ab"
    }
    forvalues i=1/40 {
        noisily display ("SAME|" + "重复 café 🧪")
    }
}
"#,
    )
    .unwrap();
    let payload = "中🧪é".repeat(20) + "漢ab";
    std::fs::write(
        temp.path().join("fast.do"),
        format!(
            r#"
quietly {{
    noisily mata: for (i=1; i<=12500; i++) printf("ROW|%05.0f|%s\n", i, "{payload}")
}}
"#,
        ),
    )
    .unwrap();

    let mut stata = session(temp.path());
    assert!(stata.supports_streaming());
    assert_eq!(stata.execute("set linesize 255").unwrap().return_code, 0);
    let mut expected = String::new();
    for row in 1..=12500 {
        writeln!(expected, "ROW|{row:05}|{payload}").unwrap();
    }
    assert!(expected.len() > 2 * 1024 * 1024);

    for (command, repeats) in [("do burst.do", 40), ("do burst.do", 40), ("do fast.do", 0)] {
        let (task, mut output) = stata.execute_streaming(command).unwrap();
        let mut transcript = String::new();
        let mut sequence = 0;
        while let Some(chunk) = output.next_chunk_timeout(Duration::from_secs(30)).unwrap() {
            assert_eq!((chunk.task_id, chunk.sequence), (task.id(), sequence));
            sequence += 1;
            transcript.push_str(&chunk.output);
        }
        let result = task.wait().unwrap();
        assert_eq!(result.return_code, 0, "{command}");
        assert_eq!(result.output, transcript);
        let mut rows = String::new();
        for line in transcript.lines().filter(|line| line.starts_with("ROW|")) {
            writeln!(rows, "{line}").unwrap();
        }
        assert_eq!(rows.len(), expected.len(), "{command} lost output");
        assert!(rows == expected, "{command} altered Unicode or row order");
        assert_eq!(
            transcript
                .lines()
                .filter(|line| *line == "SAME|重复 café 🧪")
                .count(),
            repeats,
            "{command}",
        );
    }
    stata.shutdown().unwrap();
}

#[test]
#[ignore = "requires a licensed Stata build with verified native streaming"]
fn native_interrupt_preserves_session_data_and_graphs() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("interrupt.do"),
        r#"
quietly {
    noisily display ("INTERRUPT_" + "FIRST")
    forvalues i=1/300 {
        sleep 50
    }
    noisily display ("INTERRUPT_" + "FINISHED")
}
"#,
    )
    .unwrap();
    let mut stata = session(temp.path());
    assert!(stata.supports_streaming());
    for command in [
        "set obs 8",
        "generate x = _n",
        "generate y = 2 * x + mod(x, 2)",
        "scalar preserved = 374827",
    ] {
        assert_eq!(stata.execute(command).unwrap().return_code, 0, "{command}");
    }
    let (task, mut output) = stata.execute_streaming("do interrupt.do").unwrap();
    let mut transcript = String::new();
    while !transcript.contains("INTERRUPT_FIRST") {
        let chunk = output
            .next_chunk_timeout(Duration::from_secs(8))
            .unwrap()
            .expect("task ended before the first marker");
        transcript.push_str(&chunk.output);
    }
    task.interrupt().unwrap();
    while let Some(chunk) = output.next_chunk().unwrap() {
        transcript.push_str(&chunk.output);
    }
    let interrupted = task.wait().unwrap();
    assert_eq!(interrupted.return_code, 1);
    assert_eq!(interrupted.output, transcript);
    assert!(!transcript.contains("INTERRUPT_FINISHED"));

    let (failed, mut output) = stata.execute_streaming("error 459").unwrap();
    while output.next_chunk().unwrap().is_some() {}
    assert_eq!(failed.wait().unwrap().return_code, 459);
    assert!(matches!(failed.interrupt(), Err(StataError::TaskFinished)));
    assert_eq!(
        stata
            .execute("assert _N == 8 & y == 2 * x + mod(x, 2) & preserved == 374827")
            .unwrap()
            .return_code,
        0,
    );
    assert!(stata.supports_graphics());
    assert_eq!(
        stata
            .execute("scatter y x, name(recovered)")
            .unwrap()
            .return_code,
        0
    );
    let graph = stata.get_graph("recovered").unwrap();
    let gph = stata.serialize_graph(&graph).unwrap();
    assert!(gph.bytes.starts_with(b"StataFileTM:"));
    let graph = stata.get_graph("recovered").unwrap();
    let svg = stata
        .render_graph(&graph, stata_bridge::GraphFormat::Svg)
        .unwrap();
    assert!(svg.bytes.trim_ascii_end().ends_with(b"</svg>"));
    stata.shutdown().unwrap();
}

#[test]
#[ignore = "requires a licensed Stata build with verified native streaming"]
fn native_interrupt_near_completion_does_not_stop_the_next_task() {
    let temp = tempfile::tempdir().unwrap();
    let mut stata = session(temp.path());
    assert!(stata.supports_streaming());
    for _ in 0..16 {
        let (task, mut output) = stata.execute_streaming("display 13").unwrap();
        match task.interrupt() {
            Ok(()) | Err(StataError::TaskFinished) => {}
            Err(StataError::WorkerRejected { code, .. })
                if matches!(code.as_str(), "task_not_active" | "interrupt_unavailable") => {}
            Err(error) => panic!("{error}"),
        }
        while output.next_chunk().unwrap().is_some() {}
        assert!(matches!(task.wait().unwrap().return_code, 0 | 1));
        let next = stata.execute("display 19").unwrap();
        assert_eq!(next.return_code, 0);
        assert!(next.output.lines().any(|line| line.trim() == "19"));
    }
    stata.shutdown().unwrap();
}
