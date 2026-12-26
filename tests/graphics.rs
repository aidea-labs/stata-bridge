#![cfg(target_os = "macos")]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::json;
use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery};
use stata_bridge::graphics::MAX_GRAPH_BYTES;
use stata_bridge::protocol::{Request, RequestMethod, ResponseResult};
use stata_bridge::worker::StataWorker;
use stata_bridge::{
    GraphEdit, GraphFormat, MarkerColor, StataError, StataSession, StataSessionConfig,
    StataWorkerConfig,
};

fn config(directory: &Path) -> StataWorkerConfig {
    let app = std::env::var_os("STATA_APP_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/Applications/StataNow/StataMP.app".into());
    let installation = StataDiscovery
        .discover_from_path(&app)
        .expect("licensed Stata app");
    let mut worker = StataWorkerConfig::new(env!("CARGO_BIN_EXE_stata-worker"), installation);
    worker.current_dir = Some(directory.into());
    worker
}

fn session(directory: &Path) -> StataSession {
    StataSession::spawn(&config(directory), StataSessionConfig::default()).unwrap()
}

fn run(stata: &mut StataSession, command: &str) -> String {
    let result = stata.execute(command).unwrap();
    assert_eq!(result.return_code, 0, "{command}: {}", result.output);
    result.output.trim().to_owned()
}

fn names(stata: &mut StataSession) -> Vec<String> {
    let mut names: Vec<_> = stata
        .list_graphs()
        .unwrap()
        .into_iter()
        .map(|graph| graph.name().to_owned())
        .collect();
    names.sort();
    names
}

fn rejects<T: std::fmt::Debug>(result: Result<T, StataError>, expected: &str) {
    assert!(
        matches!(&result, Err(StataError::WorkerRejected { code, .. }) if code == expected),
        "expected {expected}, got {result:?}"
    );
}

fn verify_svg(bytes: &[u8]) {
    let mut child = Command::new("/usr/bin/xmllint")
        .args(["--noout", "-"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn fileless_graphs_round_trip_via_session() {
    let directory = tempfile::tempdir().unwrap();
    let mut stata = session(directory.path());
    let mut other = session(directory.path());
    assert!(stata.supports_graphics());
    assert!(names(&mut stata).is_empty());

    run(&mut stata, "set graphics off");
    run(&mut stata, "sysuse auto, clear");
    run(
        &mut stata,
        "scatter price mpg, title(Original Title) name(g1)",
    );
    run(
        &mut stata,
        "scatter mpg weight, title(Other graph) name(汽车图) nodraw",
    );
    let mut expected = vec!["g1".into(), "汽车图".into()];
    for i in 0..8 {
        let name = format!("graph_long_name_for_probe_{i:05}");
        run(&mut stata, &format!("graph copy g1 {name}"));
        expected.push(name);
    }
    run(&mut stata, "set rmsg on");
    expected.sort();
    assert_eq!(names(&mut stata), expected);
    run(&mut stata, "set rmsg off");
    assert!(names(&mut other).is_empty());

    run(&mut other, "set graphics off");
    run(&mut other, "sysuse auto, clear");
    run(&mut other, "scatter price weight, name(g1)");
    run(&mut stata, "summarize price, meanonly");
    let graph = stata.get_graph("g1").unwrap();
    let other_graph = other.get_graph("g1").unwrap();
    assert_ne!(graph.session_id(), other_graph.session_id());
    rejects(other.inspect_graph(&graph), "stale_graph_handle");
    let props = stata.inspect_graph(&graph).unwrap();
    assert_eq!(props.family, "twoway");
    assert_eq!(props.title, "Original Title");
    let hidden = stata.get_graph("汽车图").unwrap();
    assert_eq!(stata.inspect_graph(&hidden).unwrap().title, "Other graph");
    assert!(
        stata
            .render_graph(&hidden, GraphFormat::Svg)
            .unwrap()
            .bytes
            .len()
            > 1000
    );
    let original = stata.render_graph(&graph, GraphFormat::Svg).unwrap();
    let original_gph = stata.serialize_graph(&graph).unwrap();

    stata
        .edit_graph(&graph, GraphEdit::SetTitle("Edited native title".into()))
        .unwrap();
    stata
        .edit_graph(&graph, GraphEdit::SetFirstPlotMarkerColor(MarkerColor::Red))
        .unwrap();
    rejects(
        stata.edit_graph(&graph, GraphEdit::SetTitle("bad \" quote".into())),
        "invalid_graph_edit",
    );
    assert_eq!(
        stata.inspect_graph(&graph).unwrap().title,
        "Edited native title"
    );
    rejects(stata.inspect_graph(&other_graph), "stale_graph_handle");
    let updated = stata.render_graph(&graph, GraphFormat::Svg).unwrap().bytes;
    verify_svg(&updated);
    let svg = String::from_utf8(updated).unwrap();
    assert!(svg.contains("Edited native title") && svg.contains("fill:#FF0000"));
    assert!(
        String::from_utf8(original.bytes)
            .unwrap()
            .contains("Original Title")
    );
    let gph = stata.serialize_graph(&graph).unwrap();
    assert!(gph.bytes.starts_with(b"StataFileTM:00001:01000:LiveGPH:"));
    assert!(
        gph.bytes
            .windows(b"Edited native title".len())
            .any(|part| part == b"Edited native title")
    );
    assert_ne!(gph.bytes, original_gph.bytes);
    assert!(names(&mut stata).contains(&"g1".into()));
    let pdf = stata.render_graph(&graph, GraphFormat::Pdf).unwrap().bytes;
    assert!(pdf.starts_with(b"%PDF-") && pdf.trim_ascii_end().ends_with(b"%%EOF"));
    assert!(
        pdf.windows(b"/Contents".len())
            .any(|part| part == b"/Contents")
    );
    // Quartz decodes the PDF directly from stdin. The test creates no graph files.
    let mut quartz = Command::new("/usr/bin/swift")
        .args(["-e", "import PDFKit; import Foundation; let bytes = FileHandle.standardInput.readDataToEndOfFile(); let document = PDFDocument(data: bytes)!; precondition(document.pageCount == 1); withExtendedLifetime(document) { precondition(document.page(at: 0)!.thumbnail(of: NSSize(width: 200, height: 120), for: .mediaBox).isValid) }"])
        .stdin(Stdio::piped()).spawn().unwrap();
    quartz.stdin.take().unwrap().write_all(&pdf).unwrap();
    assert!(quartz.wait().unwrap().success());

    assert_eq!(run(&mut stata, "display r(N)"), "74");
    let task = stata.execute_async("sleep 1000").unwrap();
    assert!(matches!(stata.list_graphs(), Err(StataError::Busy)));
    task.interrupt().unwrap();
    assert_eq!(task.wait().unwrap().return_code, 1);
    run(
        &mut stata,
        "scatter price weight, title(Replacement) name(g1, replace)",
    );
    rejects(
        stata.edit_graph(&graph, GraphEdit::SetTitle("old".into())),
        "stale_graph_handle",
    );
    let replacement = stata.get_graph("g1").unwrap();
    assert_ne!(replacement, graph);
    assert_eq!(
        stata.inspect_graph(&replacement).unwrap().title,
        "Replacement"
    );
    run(&mut stata, "graph drop g1");
    rejects(stata.inspect_graph(&replacement), "stale_graph_handle");
    rejects(stata.get_graph("g1"), "graph_not_found");
    assert_eq!(other.inspect_graph(&other_graph).unwrap().family, "twoway");

    let (task, mut output) = stata.execute_streaming("display _N").unwrap();
    let mut streamed = String::new();
    while let Some(chunk) = output.next_chunk().unwrap() {
        streamed.push_str(&chunk.output);
    }
    assert_eq!(streamed.trim(), "74");
    assert_eq!(task.wait().unwrap().return_code, 0);
    stata.shutdown().unwrap();
    other.shutdown().unwrap();
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn large_graphs_are_bounded_and_leave_no_files() {
    let directory = tempfile::tempdir().unwrap();
    let mut stata = session(directory.path());
    run(&mut stata, "set graphics off");
    run(&mut stata, "set obs 18000");
    run(&mut stata, "generate x = mod(_n, 999)");
    run(&mut stata, "generate y = mod(_n*137, 991)");
    run(&mut stata, "scatter y x, name(big) nodraw");
    let graph = stata.get_graph("big").unwrap();
    let bytes = stata.render_graph(&graph, GraphFormat::Svg).unwrap().bytes;
    assert!((1024 * 1024..=MAX_GRAPH_BYTES).contains(&bytes.len()));
    println!("Rendered large SVG: {} bytes", bytes.len());
    verify_svg(&bytes);

    run(&mut stata, "set obs 180000");
    run(&mut stata, "replace x = mod(_n, 999)");
    run(&mut stata, "replace y = mod(_n*137, 991)");
    run(&mut stata, "scatter y x, name(big, replace) nodraw");
    let graph = stata.get_graph("big").unwrap();
    rejects(
        stata.render_graph(&graph, GraphFormat::Svg),
        "graph_too_large",
    );
    assert_eq!(run(&mut stata, "display _N"), "180000");
    stata.shutdown().unwrap();
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn malformed_graphics_request_keeps_worker_alive() {
    let directory = tempfile::tempdir().unwrap();
    let mut worker = StataWorker::spawn_with_config(&config(directory.path())).unwrap();
    let timeout = Duration::from_secs(8);
    worker.wait_ready(timeout).unwrap();
    for (id, params, expected) in [
        (
            1,
            json!({"graphics_protocol_version":1,"operation":"render","format":"png"}),
            "invalid_graphics_params",
        ),
        (
            2,
            json!({"graphics_protocol_version":99,"operation":"list"}),
            "unsupported_graphics_protocol",
        ),
        (3, json!(null), "invalid_graphics_params"),
    ] {
        worker
            .send_request(
                &Request {
                    version: 1,
                    id,
                    method: RequestMethod::Graphics(params),
                },
                timeout,
            )
            .unwrap();
        let response = worker.receive_response(id, timeout).unwrap();
        assert!(
            matches!(&response.result, ResponseResult::Error { code, .. } if code == expected),
            "{response:?}"
        );
    }
    worker
        .send_request(
            &Request {
                version: 1,
                id: 4,
                method: RequestMethod::Execute {
                    task_id: 4,
                    command: "display 21".into(),
                },
            },
            timeout,
        )
        .unwrap();
    let response = worker.receive_response(4, timeout).unwrap();
    assert!(
        matches!(response.result, ResponseResult::Execution { return_code: 0, output, .. } if output.trim() == "21")
    );
    assert!(worker.wait_timeout(timeout).unwrap().success());
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn sync_without_temp_directory() {
    if std::env::var_os("BRIDGE_TEST_INVALID_TMP").is_some() {
        let directory = PathBuf::from(std::env::var_os("STATATMP").unwrap());
        let mut stata = session(&directory);
        assert_eq!(run(&mut stata, "display 42"), "42");
        stata.shutdown().unwrap();
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "sync_without_temp_directory", "--ignored"])
        .env("TMPDIR", directory.path().join("does-not-exist"))
        .env("STATATMP", directory.path())
        .env("BRIDGE_TEST_INVALID_TMP", "1")
        .status()
        .unwrap();
    assert!(status.success());
    assert!(!directory.path().join("does-not-exist").exists());
}

#[test]
fn old_worker_receives_only_the_followup_sync_command() {
    let fixture = r#"
printf '{"kind":"event","message":{"version":1,"event":"ready","data":{"pid":%s}}}\n' "$$"
IFS= read -r request
case "$request" in *'"method":"execute"'*) ;; *) exit 2 ;; esac
printf '%s\n' '{"kind":"response","message":{"version":1,"id":1,"type":"execution","data":{"task_id":1,"return_code":0,"output":"41"}}}'
IFS= read -r request
printf '%s\n' '{"kind":"response","message":{"version":1,"id":2,"type":"shutdown_accepted"}}'
"#;
    let worker = StataWorker::spawn_command(Command::new("/bin/sh").args(["-c", fixture])).unwrap();
    let mut stata = StataSession::new(worker).unwrap();
    assert!(!stata.supports_graphics());
    rejects(stata.list_graphs(), "unsupported_graphics_protocol");
    assert_eq!(run(&mut stata, "display 41"), "41");
    stata.shutdown().unwrap();
}

#[test]
fn corrupt_or_incomplete_graph_transfer_fails_the_session() {
    let fixture = r#"
printf '{"kind":"event","message":{"version":1,"graphics_protocol_version":1,"event":"ready","data":{"pid":%s}}}\n' "$$"
IFS= read -r request
printf '%s\n' '{"kind":"response","message":{"version":1,"id":1,"type":"graphics","data":{"operation":"handle","handle":{"session_id":"fixture","generation":0,"name":"g1"}}}}'
IFS= read -r request
printf '%s\n' '{"kind":"event","message":{"version":1,"event":"graph_chunk","data":{"request_id":2,"sequence":0,"base64":"YWJj"}}}'
if [ -n "$TEST_GRAPH_REPLY" ]; then printf '%s\n' "$TEST_GRAPH_REPLY"; fi
"#;
    let corrupt = json!({"kind":"response","message":{
        "version":1,"id":2,"type":"graphics",
        "data":{"operation":"binary","size":3,"sha256": vec![0u8;32]}
    }})
    .to_string();
    for reply in ["", &corrupt] {
        let worker = StataWorker::spawn_command(
            Command::new("/bin/sh")
                .args(["-c", fixture])
                .env("TEST_GRAPH_REPLY", reply),
        )
        .unwrap();
        let mut stata = StataSession::new(worker).unwrap();
        let graph = stata.get_graph("g1").unwrap();
        let result = stata.serialize_graph(&graph);
        if reply.is_empty() {
            assert!(
                matches!(result, Err(StataError::WorkerExited)),
                "{result:?}"
            );
        } else {
            assert!(matches!(result, Err(StataError::Protocol(_))), "{result:?}");
        }
    }
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn raw_graph_transfer_drains_alongside_worker_controls() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};
    use stata_bridge::protocol::{EventKind, GraphicsResult, WorkerMessage};

    let directory = tempfile::tempdir().unwrap();
    let mut worker = StataWorker::spawn_with_config(&config(directory.path())).unwrap();
    let timeout = Duration::from_secs(15);
    worker.wait_ready(timeout).unwrap();
    let commands = [
        "set graphics off",
        "set obs 18000",
        "generate x = mod(_n, 999)",
        "generate y = mod(_n*137, 991)",
        "scatter y x, name(large) nodraw",
    ]
    .into_iter();
    for (index, command) in commands.enumerate() {
        let id = index as u64 + 1;
        worker
            .send_request(
                &Request {
                    version: 1,
                    id,
                    method: RequestMethod::Execute {
                        task_id: id,
                        command: command.into(),
                    },
                },
                timeout,
            )
            .unwrap();
        assert!(matches!(
            worker.receive_response(id, timeout).unwrap().result,
            ResponseResult::Execution { return_code: 0, .. }
        ));
    }

    worker
        .send_request(
            &Request {
                version: 1,
                id: 6,
                method: RequestMethod::Graphics(json!({
                    "graphics_protocol_version":1,"operation":"get","name":"large"
                })),
            },
            timeout,
        )
        .unwrap();
    let ResponseResult::Graphics(GraphicsResult::Handle { handle }) =
        worker.receive_response(6, timeout).unwrap().result
    else {
        panic!("expected a native graph handle");
    };
    for (id, method) in [
        (
            7,
            RequestMethod::Graphics(json!({
                "graphics_protocol_version":1,"operation":"render","handle":handle,"format":"svg"
            })),
        ),
        (8, RequestMethod::Interrupt { task_id: 7 }),
        (9, RequestMethod::Shutdown),
    ] {
        worker
            .send_request(
                &Request {
                    version: 1,
                    id,
                    method,
                },
                timeout,
            )
            .unwrap();
    }
    let mut bytes = Vec::new();
    let mut chunks = 0;
    let mut finished = false;
    let mut shutdown = false;
    let mut interrupt = false;
    while let Some(message) = worker.receive_message(timeout).unwrap() {
        match message {
            WorkerMessage::Event(event) => {
                if let EventKind::GraphChunk {
                    request_id,
                    sequence,
                    base64,
                } = event.event
                {
                    assert_eq!((request_id, sequence), (7, chunks));
                    assert!(!finished);
                    chunks += 1;
                    bytes.extend(STANDARD.decode(base64).unwrap());
                }
            }
            WorkerMessage::Response(response) => match (response.id, response.result) {
                (7, ResponseResult::Graphics(GraphicsResult::Binary { size, sha256 })) => {
                    assert_eq!(size, bytes.len());
                    assert_eq!(sha256, <[u8; 32]>::from(Sha256::digest(&bytes)));
                    finished = true;
                }
                (8, ResponseResult::Error { code, .. }) if code == "task_not_active" => {
                    interrupt = true
                }
                (9, ResponseResult::ShutdownAccepted) => shutdown = true,
                unexpected => panic!("unexpected response: {unexpected:?}"),
            },
        }
    }
    assert!(chunks > 1 && finished && shutdown && interrupt);
    assert!(worker.wait_timeout(timeout).unwrap().success());
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
}
