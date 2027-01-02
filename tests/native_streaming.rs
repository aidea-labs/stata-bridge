//! Opt-in acceptance tests for a real, licensed Stata installation.
//! Run with STATA_APP_PATH selecting an installed Stata executable or directory.
//! The live test intentionally fails if native streaming is not yet advertised.
use std::{path::Path, time::Duration};

use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery};
use stata_bridge::{StataError, StataSession, StataSessionConfig, StataWorkerConfig};

fn session(directory: &Path) -> StataSession {
    let installation = StataDiscovery
        .load_from_env()
        .expect("set STATA_APP_PATH to a licensed Stata installation");
    let mut worker = StataWorkerConfig::new(env!("CARGO_BIN_EXE_stata-worker"), installation);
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
