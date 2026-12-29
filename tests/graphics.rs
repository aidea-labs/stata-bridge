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
        "invalid_graphics_params",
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
    use stata_bridge::protocol::GraphicsResult;
    let mut next_id = 1;
    let mut ask = |method| {
        let id = next_id;
        next_id += 1;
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
        worker.receive_response(id, timeout).unwrap().result
    };
    for (task_id, command) in [
        (1, "sysuse auto, clear"),
        (2, "scatter price mpg, name(g1) title(Original)"),
        (3, "quietly summarize price"),
    ] {
        assert!(matches!(
            ask(RequestMethod::Execute {
                task_id,
                command: command.into()
            }),
            ResponseResult::Execution { return_code: 0, .. }
        ));
    }
    let ResponseResult::Graphics(GraphicsResult::Handle { handle }) = ask(RequestMethod::Graphics(
        json!({"graphics_protocol_version":2,"operation":"get","name":"g1"}),
    )) else {
        panic!("missing graph handle");
    };
    let render =
        json!({"graphics_protocol_version":2,"operation":"render","format":"svg","handle":handle});
    let edit = json!({"graphics_protocol_version":2,"operation":"edit","handle":handle,
        "edit":{"type":"set_title","value":"Wrong title"}});
    let mut invalid = Vec::new();
    for (name, value) in [
        ("width", json!(-1)),
        ("base64", json!("????")),
        ("format", json!(8)),
        ("format", json!("png")),
        ("handle", json!(false)),
    ] {
        let mut params = render.clone();
        params[name] = value;
        invalid.push(params);
    }
    let mut missing_format = render.clone();
    missing_format.as_object_mut().unwrap().remove("format");
    invalid.push(missing_format);
    let mut invalid_handle = render.clone();
    invalid_handle["handle"]["width"] = json!(42);
    invalid.push(invalid_handle);
    let mut invalid_edit = edit.clone();
    invalid_edit["edit"]["unknown"] = json!(true);
    invalid.push(invalid_edit);
    let mut long_edit = edit.clone();
    long_edit["edit"]["value"] = json!("X".repeat(513));
    invalid.push(long_edit);
    let mut decorated_edit = edit;
    decorated_edit["width"] = json!(-1);
    invalid.push(decorated_edit);
    invalid.extend([
        json!(null),
        json!({"graphics_protocol_version":2,"operation":"list","extra":true}),
        json!({"graphics_protocol_version":2,"operation":"get","name":"x".repeat(129)}),
        json!({"graphics_protocol_version":"two","operation":"list"}),
    ]);
    for params in invalid {
        let result = ask(RequestMethod::Graphics(params));
        assert!(
            matches!(&result, ResponseResult::Error { code, .. } if code == "invalid_graphics_params"),
            "{result:?}"
        );
    }
    let old_version = ask(RequestMethod::Graphics(
        json!({"graphics_protocol_version":1,"operation":"list"}),
    ));
    assert!(
        matches!(old_version, ResponseResult::Error { code, .. } if code == "unsupported_graphics_protocol")
    );
    let properties = ask(RequestMethod::Graphics(
        json!({"graphics_protocol_version":2,"operation":"inspect","handle":handle}),
    ));
    assert!(
        matches!(properties, ResponseResult::Graphics(GraphicsResult::Properties { properties }) if properties.title == "Original")
    );
    let sync = ask(RequestMethod::Execute {
        task_id: 4,
        command: "display r(N)".into(),
    });
    assert!(
        matches!(sync, ResponseResult::Execution { return_code: 0, output, .. } if output.trim() == "74")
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
fn v1_graphics_worker_receives_only_the_followup_sync_command() {
    let fixture = r#"
printf '{"kind":"event","message":{"version":1,"graphics_protocol_version":1,"event":"ready","data":{"pid":%s}}}\n' "$$"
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
fn graphics_v2_binary_transfer_validates_message_order_and_content() {
    let fixture = r#"
import base64, hashlib, json, os, sys

mode = sys.argv[1]
def event(kind, **data):
    print(json.dumps(dict(kind="event", message=dict(version=1, event=kind, data=data))), flush=True)
def response(id, **data):
    print(json.dumps(dict(kind="response", message=dict(version=1, id=id, type="graphics", data=data))), flush=True)
def chunk(data, id=2, seq=0):
    event("graph_chunk", request_id=id, sequence=seq, base64=base64.b64encode(data).decode())
def end(data, count, id=2):
    event("graph_end", request_id=id, next_sequence=count, size=len(data),
          sha256=list(hashlib.sha256(data).digest()))
def final(data, id=2):
    response(id, operation="binary", size=len(data), sha256=list(hashlib.sha256(data).digest()))

print(json.dumps(dict(kind="event", message=dict(version=1, event="ready",
    graphics_protocol_version=2, data=dict(pid=os.getpid())))), flush=True)
sys.stdin.readline()
response(1, operation="handle", handle=dict(session_id="00000000000000000000000000000001", generation=0, name="g1"))
sys.stdin.readline()
data = "图形 Ω".encode() if mode == "unicode" else b"a" * (16*1024*1024) if mode == "max" else b"alpha"
if mode == "empty":
    end(b"", 0)
    final(b"")
elif mode == "wrong-sequence":
    chunk(data, seq=1)
elif mode == "wrong-id":
    chunk(data, id=3)
elif mode == "wrong-end-id":
    chunk(data)
    end(data, 1, id=3)
elif mode == "duplicate-chunk":
    chunk(b"a" * 32768)
    chunk(b"a" * 32768)
elif mode == "early-final":
    chunk(data)
    final(data)
    chunk(b"omega", seq=1)
elif mode == "duplicate-end":
    chunk(data)
    end(data, 1)
    end(data, 1)
    final(data)
elif mode == "chunk-after-end":
    chunk(data)
    end(data, 1)
    chunk(b"omega", seq=1)
    final(data)
elif mode == "wrong-count":
    chunk(data)
    end(data, 2)
elif mode == "wrong-digest":
    chunk(data)
    end(b"omega", 1)
elif mode == "mismatched-final":
    chunk(data)
    end(data, 1)
    final(b"omega")
else:
    chunks = 0
    for offset in range(0, len(data), 32768):
        chunk(data[offset:offset+32768], seq=chunks)
        chunks += 1
    end(data, chunks)
    if mode == "exit-after-end":
        sys.exit(0)
    final(data)
    if mode == "late-chunk":
        chunk(b"omega", seq=1)
        sys.stdin.readline()
"#;
    for mode in [
        "unicode",
        "max",
        "empty",
        "wrong-sequence",
        "wrong-id",
        "wrong-end-id",
        "duplicate-chunk",
        "early-final",
        "duplicate-end",
        "chunk-after-end",
        "wrong-count",
        "wrong-digest",
        "mismatched-final",
        "exit-after-end",
        "late-chunk",
    ] {
        let worker = StataWorker::spawn_command(
            Command::new("/usr/bin/python3").args(["-u", "-c", fixture, mode]),
        )
        .unwrap();
        let mut stata = StataSession::with_config(
            worker,
            StataSessionConfig {
                request_timeout: Duration::from_secs(10),
                ..StataSessionConfig::default()
            },
        )
        .unwrap();
        let graph = stata.get_graph("g1").unwrap();
        let result = stata.serialize_graph(&graph);
        match mode {
            "unicode" => assert_eq!(result.unwrap().bytes, "图形 Ω".as_bytes()),
            "max" => {
                let bytes = result.unwrap().bytes;
                assert_eq!(bytes.len(), MAX_GRAPH_BYTES);
                assert!(bytes.iter().all(|&byte| byte == b'a'));
            }
            "exit-after-end" => assert!(
                matches!(result, Err(StataError::WorkerExited)),
                "{result:?}"
            ),
            "late-chunk" => {
                assert_eq!(result.unwrap().bytes, b"alpha");
                assert!(matches!(stata.list_graphs(), Err(StataError::Protocol(_))));
            }
            _ => assert!(
                matches!(result, Err(StataError::Protocol(_))),
                "{mode}: {result:?}"
            ),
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
                    "graphics_protocol_version":2,"operation":"get","name":"large"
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
                "graphics_protocol_version":2,"operation":"render","handle":handle,"format":"svg"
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
    let mut ended = false;
    let mut shutdown = false;
    let mut interrupt = false;
    while let Some(message) = worker.receive_message(timeout).unwrap() {
        match message {
            WorkerMessage::Event(event) => match event.event {
                EventKind::GraphChunk {
                    request_id,
                    sequence,
                    base64,
                } => {
                    assert_eq!((request_id, sequence), (7, chunks));
                    assert!(!ended);
                    chunks += 1;
                    bytes.extend(STANDARD.decode(base64).unwrap());
                }
                EventKind::GraphEnd {
                    request_id,
                    next_sequence,
                    size,
                    sha256,
                } => {
                    assert!(!ended);
                    assert_eq!((request_id, next_sequence, size), (7, chunks, bytes.len()));
                    assert_eq!(sha256, <[u8; 32]>::from(Sha256::digest(&bytes)));
                    ended = true;
                }
                _ => {}
            },
            WorkerMessage::Response(response) => match (response.id, response.result) {
                (7, ResponseResult::Graphics(GraphicsResult::Binary { size, sha256 })) => {
                    assert!(ended);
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

#[test]
#[ignore = "requires a licensed Stata installation"]
fn live_gph_preserves_native_save_state_on_success_and_failure() {
    let directory = tempfile::tempdir().unwrap();
    let mut stata = session(directory.path());
    run(&mut stata, "set graphics off");
    run(&mut stata, "set linesize 255");
    run(&mut stata, "sysuse auto, clear");
    run(
        &mut stata,
        "scatter price mpg, name(g1) title(Caller title)",
    );

    fn state(stata: &mut StataSession) -> String {
        run(
            stata,
            "display `\"`.g1.filename'|`.g1.dirty'|`.g1.objkey'\"'",
        )
    }
    fn serialize_preserving(stata: &mut StataSession, filename_and_dirty: &str) {
        let before = state(stata);
        assert!(before.contains(filename_and_dirty), "{before}");
        let graph = stata.get_graph("g1").unwrap();
        assert!(
            stata
                .serialize_graph(&graph)
                .unwrap()
                .bytes
                .starts_with(b"StataFileTM:00001:01000:LiveGPH:")
        );
        assert_eq!(state(stata), before);
    }

    serialize_preserving(&mut stata, "|0|");
    let caller_file = directory.path().join("caller graph.gph");
    run(&mut stata, "graph save g1 \"caller graph.gph\"");
    let original = fs::read(&caller_file).unwrap();
    serialize_preserving(&mut stata, "caller graph.gph|0|");

    let graph = stata.get_graph("g1").unwrap();
    stata
        .edit_graph(&graph, GraphEdit::SetTitle("Edited title".into()))
        .unwrap();
    // Embedded gr_edit does not itself always set the Graph Editor flag.
    run(&mut stata, ".g1.dirty = 1");
    serialize_preserving(&mut stata, "caller graph.gph|1|");
    assert_eq!(fs::read(&caller_file).unwrap(), original);

    run(&mut stata, "graph save g1 subsequent.gph");
    let subsequent = fs::read(directory.path().join("subsequent.gph")).unwrap();
    assert!(subsequent.windows(12).any(|bytes| bytes == b"Edited title"));
    assert!(state(&mut stata).contains("subsequent.gph|0|"));
    assert_eq!(fs::read(&caller_file).unwrap(), original);

    // Stata completes graph save, but the pipe rejects the oversized Live GPH.
    run(&mut stata, "clear");
    run(&mut stata, "set obs 1200000");
    run(&mut stata, "generate double x = mod(_n, 999) / 7");
    run(&mut stata, "generate double y = mod(_n*137, 991) / 13");
    run(&mut stata, "scatter y x, name(g1, replace) nodraw");
    run(&mut stata, ".g1.filename = \"caller graph.gph\"");
    run(&mut stata, ".g1.dirty = 1");
    let before = state(&mut stata);
    let graph = stata.get_graph("g1").unwrap();
    rejects(stata.serialize_graph(&graph), "graph_too_large");
    assert_eq!(state(&mut stata), before);
    assert_eq!(fs::read(caller_file).unwrap(), original);
    run(&mut stata, "sysuse auto, clear");
    run(&mut stata, "scatter mpg price, name(g2)");
    run(&mut stata, "graph save g2 after-failure.gph");
    assert!(
        fs::read(directory.path().join("after-failure.gph"))
            .unwrap()
            .starts_with(b"StataFileTM:")
    );
    stata.shutdown().unwrap();
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 3);
}

#[test]
fn host_rejects_oversized_worker_frame_before_newline() {
    let fixture = r#"
import sys
block = b"x" * 65536
for i in range(1025):
    sys.stdout.buffer.write(block)
sys.stdout.buffer.flush()
sys.stdin.read(1)
"#;
    let worker =
        StataWorker::spawn_command(Command::new("/usr/bin/python3").args(["-c", fixture])).unwrap();
    let result = StataSession::with_config(
        worker,
        StataSessionConfig {
            initialization_timeout: Duration::from_secs(12),
            ..StataSessionConfig::default()
        },
    );
    assert!(
        matches!(result, Err(StataError::Protocol(message)) if message.contains("frame exceeds 64 MiB"))
    );
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn worker_rejects_oversized_host_frame_before_newline() {
    let directory = tempfile::tempdir().unwrap();
    let fixture = r#"
import json, os, subprocess, sys, threading

with subprocess.Popen([sys.argv[1]], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                      stderr=subprocess.PIPE, cwd=sys.argv[2]) as worker:
    watchdog = threading.Timer(15, worker.kill)
    watchdog.start()
    try:
        assert json.loads(worker.stdout.readline())["message"]["event"] == "ready"
        block = b" " * 65536
        try:
            for i in range(1025):
                worker.stdin.write(block)
            worker.stdin.flush()
        except BrokenPipeError:
            pass
        # Keep stdin open and send no newline. EOF on its own cannot pass this test.
        assert worker.wait(timeout=5) == 1
        assert b"frame exceeds 64 MiB" in worker.stderr.read()
    finally:
        watchdog.cancel()
        if worker.poll() is None:
            worker.kill()
        try:
            worker.stdin.close()
        except BrokenPipeError:
            pass
"#;
    let path = std::env::var_os("STATA_APP_PATH")
        .unwrap_or_else(|| "/Applications/StataNow/StataMP.app".into());
    let result = Command::new("/usr/bin/python3")
        .args(["-c", fixture, env!("CARGO_BIN_EXE_stata-worker")])
        .arg(directory.path())
        .env("STATA_APP_PATH", path)
        .status()
        .unwrap();
    assert!(result.success());
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn journal_graphs_outlive_worker_and_export_offline() {
    use stata_bridge::execution::{RunOptions, RunSession};
    use stata_bridge::{GraphStore, StataGraph};
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("worker.db");
    let mut session = RunSession::spawn(&config(directory.path()), RunOptions::new(&db)).unwrap();
    let id = session.session_id().to_owned();
    fs::write(
        directory.path().join("plots.do"),
        r#"
scatter price mpg, name(Z) title("价格与油耗")
scatter weight mpg, name(A) nodraw
quietly summarize price
"#,
    )
    .unwrap();
    let mut execute = |command: &str| {
        let mut output = String::new();
        let receipt = session
            .run(command, |chunk| {
                output.push_str(chunk.text);
                Ok(())
            })
            .unwrap();
        assert_eq!(receipt.return_code, 0, "{command}: {output}");
        output.trim().to_owned()
    };
    execute("sysuse auto, clear");
    execute("scatter mpg price");
    execute("summarize price");
    execute("scatter price weight");
    execute("do plots.do");
    assert_eq!(execute("display r(N)"), "74");
    assert_eq!(execute("quietly graph describe"), "");
    assert_eq!(execute("display r(fn)"), "A");
    execute("capture confirm variable no_such_variable");
    assert_eq!(execute("display _rc"), "111");
    execute(r#"gr_edit .title.text = {"Updated"}"#);
    execute("display 42");
    let rows = session.graphs().list(&id, None).unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| (r.run_id, r.sequence, r.name.as_deref().unwrap()))
            .collect::<Vec<_>>(),
        [
            (2, 1, "Graph"),
            (4, 1, "Graph"),
            (5, 1, "Z"),
            (5, 2, "A"),
            (11, 1, "A")
        ]
    );
    assert_eq!(rows[4].title.as_deref(), Some("Updated"));
    assert_eq!(rows[2].submitted_command, "do plots.do");
    assert_eq!(rows[2].title.as_deref(), Some("价格与油耗"));
    assert_eq!(rows[2].family.as_deref(), Some("twoway"));
    assert!(
        rows[2]
            .graph_command
            .as_ref()
            .unwrap()
            .contains("scatter price mpg")
    );
    assert!(rows.iter().all(|r| r.has_preview));
    let failed = session
        .run("scatter price mpg, name(last)\nerror 459", |_| Ok(()))
        .unwrap();
    assert_eq!(failed.return_code, 459);
    let saved = session.graphs().list(&id, Some(failed.run_id)).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].name.as_deref(), Some("last"));
    session.shutdown().unwrap();
    drop(session);
    let store = GraphStore::open(&db).unwrap();
    assert_eq!(store.list(&id, Some(5)).unwrap(), rows[2..4]);
    let first = store.get(&rows[0].graph_id).unwrap();
    let second = store.get(&rows[1].graph_id).unwrap();
    assert_ne!(first.to_gph(), second.to_gph());
    let graph = store.get(&rows[2].graph_id).unwrap();
    verify_svg(graph.to_svg().unwrap());
    let png = graph.to_png(800).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 800);
    let pdf = graph.to_pdf().unwrap();
    assert!(pdf.starts_with(b"%PDF-") && pdf.trim_ascii_end().ends_with(b"%%EOF"));
    let path = directory.path().join("export.gph");
    graph.save(&path).unwrap();
    assert_eq!(
        StataGraph::from_file(&path).unwrap().to_gph(),
        graph.to_gph()
    );
    let mut live =
        StataSession::spawn(&config(directory.path()), StataSessionConfig::default()).unwrap();
    let handle = live.load_graph(&graph, "restored").unwrap();
    assert!(live.load_graph(&graph, "restored").is_err());
    let restored = live.capture_graph(&handle).unwrap();
    assert_eq!(restored.title, graph.title);
    live.drop_graph(&handle).unwrap();
    assert!(live.list_graphs().unwrap().is_empty());
    live.shutdown().unwrap();
    let native = StataGraph::from_file(&path)
        .unwrap()
        .render_with_stata(&config(directory.path()), GraphFormat::Pdf)
        .unwrap();
    assert!(native.bytes.starts_with(b"%PDF-"));
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn journal_preserves_captured_errors_and_replacement_order() {
    use stata_bridge::execution::{RunOptions, RunSession};
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("replace.do"), "scatter price mpg, name(c)\nscatter mpg price, name(b, replace)\nscatter weight mpg, name(a, replace)\nquietly summarize price\ncapture confirm variable xyz\n").unwrap();
    let mut session =
        RunSession::spawn(&config(root), RunOptions::new(root.join("worker.db"))).unwrap();
    let mut execute = |command: &str| {
        let mut output = String::new();
        let receipt = session
            .run(command, |chunk| {
                output.push_str(chunk.text);
                Ok(())
            })
            .unwrap();
        assert_eq!(receipt.return_code, 0, "{command}: {output}");
        output.trim().to_owned()
    };
    execute("sysuse auto, clear");
    execute("scatter price mpg, name(a)");
    execute("scatter price mpg, name(b)");
    execute("include replace.do");
    assert_eq!(execute("display _rc \" \" r(N)"), "111 74");
    execute("program define drawfail\nscatter price mpg, name(d)\nerror 459\nend");
    execute("capture noisily drawfail");
    assert_eq!(execute("display _rc"), "459");
    let rows = session
        .graphs()
        .list(session.session_id(), Some(4))
        .unwrap();
    let names: Vec<_> = rows
        .iter()
        .map(|row| row.name.as_deref().unwrap())
        .collect();
    assert_eq!(names, ["c", "b", "a"]);
    session.shutdown().unwrap();
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn output_failure_does_not_transfer_graphs_to_the_next_command() {
    use stata_bridge::execution::{RunOptions, RunSession};
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(
        root.join("draw.do"),
        "display 1\nscatter price mpg, name(First)\ndisplay 2\n",
    )
    .unwrap();
    let mut session =
        RunSession::spawn(&config(root), RunOptions::new(root.join("worker.db"))).unwrap();
    session.run("sysuse auto, clear", |_| Ok(())).unwrap();
    let mut calls = 0;
    let error = session
        .run("do draw.do", |_| {
            calls += 1;
            Err(std::io::Error::other("output closed"))
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "output closed");
    assert_eq!(calls, 1);
    session.run("display 42", |_| Ok(())).unwrap();
    let rows = session.graphs().list(session.session_id(), None).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name.as_deref(), Some("First"));
    assert_eq!(rows[0].run_id, 2);
    session.shutdown().unwrap();
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn oversized_graph_does_not_discard_the_other_graph_or_return_code() {
    use stata_bridge::execution::{RunOptions, RunSession, RunStatus};
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let path = root.join("worker.db");
    let mut session = RunSession::spawn(&config(root), RunOptions::new(&path)).unwrap();
    let code = r#"set graphics off
set obs 1200000
generate double x = mod(_n, 999) / 7
generate double y = mod(_n*137, 991) / 13
scatter y x in 1/10, name(small) nodraw
scatter y x, name(big) nodraw
display "Finished""#;
    let receipt = session.run(code, |_| Ok(())).unwrap();
    assert_eq!(receipt.status, RunStatus::Done);
    assert_eq!(receipt.return_code, 0);
    session.run("display 42", |_| Ok(())).unwrap();
    let rows = session.graphs().list(session.session_id(), None).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name.as_deref(), Some("small"));
    assert_eq!(rows[0].run_id, 1);
    session.shutdown().unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    let rc: i32 = db
        .query_row(
            "SELECT return_code FROM runs WHERE run_id=1 AND status='Done'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rc, 0);
    let messages: i32 = db.query_row("SELECT count(*) FROM outputs WHERE run_id=1 AND kind='graph_error' AND content LIKE '%big%graph_too_large%'", [], |r|r.get(0)).unwrap();
    assert_eq!(messages, 1);
}
