#![cfg(windows)]

use std::fs;
use std::path::PathBuf;

use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery};
use stata_bridge::execution::{RunOptions, RunSession};
use stata_bridge::{GraphFormat, GraphStore, StataSession, StataWorkerConfig};

fn worker(directory: PathBuf) -> StataWorkerConfig {
    let installation = StataDiscovery
        .load_from_env()
        .expect("set STATA_APP_PATH to the verified, licensed Windows Stata installation");
    let executable = std::env::var_os("STATA_TEST_BINARY_DIR")
        .map(|directory| PathBuf::from(directory).join("stata-worker.exe"))
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_stata-worker")));
    let mut worker = StataWorkerConfig::new(executable, installation);
    worker.current_dir = Some(directory);
    worker
}

#[test]
#[ignore = "requires verified licensed StataNow/MP on Windows"]
fn automatic_capture_keeps_graph_identity_order_and_output_after_errors() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("图形 fixture");
    fs::create_dir(&workspace).unwrap();
    let db = workspace.join("history/worker.db");
    fs::write(
        workspace.join("data.do"),
        "clear\ninput byte x byte y\n1 3\n2 5\n3 4\n4 8\n5 7\n6 9\n7 10\n8 12\nend\n",
    )
    .unwrap();
    fs::write(
        workspace.join("multiple.do"),
        "scatter y x, name(Z) title(\"图形 Z\")\nscatter x y, name(A) nodraw\nquietly summarize y, meanonly\ncapture confirm variable missing_pr35_fixture\n",
    )
    .unwrap();
    fs::write(
        workspace.join("fail.do"),
        "scatter x y, name(failure)\nerror 459\n",
    )
    .unwrap();

    let mut session = RunSession::spawn(&worker(workspace), RunOptions::new(&db)).unwrap();
    let session_id = session.session_id().to_owned();
    let mut execute = |code| {
        let mut output = String::new();
        let receipt = session
            .run(code, |chunk| {
                output.push_str(chunk.text);
                Ok(())
            })
            .unwrap();
        (receipt, output.trim().to_owned())
    };
    let (data, _) = execute("do data.do");
    let (first, _) = execute("scatter y x, name(same, replace)");
    let (same_again, _) = execute("scatter y x, name(same, replace)");
    let (change_data, _) = execute("replace y = y + 1");
    let (changed, _) = execute("scatter y x, name(same, replace)");
    let (multiple, _) = execute("do multiple.do");
    assert_eq!(execute("display _rc \"|\" r(mean)").1, "111|8.25");
    let (edited, _) = execute(r#"gr_edit .title.text = {"Edited title"}"#);
    let (failed, _) = execute("do fail.do");
    let (after, output) = execute("display 42");
    assert_eq!(failed.return_code, 459);
    assert_eq!(after.return_code, 0);
    assert_eq!(output, "42");
    session.shutdown().unwrap();
    drop(session);

    let store = GraphStore::open(&db).unwrap();
    for receipt in [data, change_data, after] {
        assert!(
            store
                .list(&session_id, Some(receipt.run_id))
                .unwrap()
                .is_empty()
        );
    }
    let mut ids = Vec::new();
    for (receipt, expected) in [
        (first, &["same"][..]),
        (same_again, &["same"][..]),
        (changed, &["same"][..]),
        (multiple, &["Z", "A"][..]),
        (edited, &["A"][..]),
        (failed, &["failure"][..]),
    ] {
        assert!(
            store
                .capture_errors(&session_id, receipt.run_id)
                .unwrap()
                .is_empty()
        );
        let rows = store.list(&session_id, Some(receipt.run_id)).unwrap();
        let names: Vec<_> = rows
            .iter()
            .map(|row| row.name.as_deref().unwrap())
            .collect();
        assert_eq!(names, expected);
        assert!(rows.iter().all(|row| row.has_preview));
        ids.extend(rows.into_iter().map(|row| row.graph_id));
    }
    assert_ne!(ids[0], ids[1]);
    let graph = store.get(&ids[3]).unwrap();
    assert_eq!(graph.title.as_deref(), Some("图形 Z"));
    assert_eq!(graph.family.as_deref(), Some("twoway"));
    assert!(graph.to_gph().starts_with(b"StataFileTM:"));
    let png = graph.to_png(800).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 800);
}

#[test]
#[ignore = "requires verified licensed StataNow/MP on Windows"]
fn capture_without_a_current_graph_preserves_the_absence_of_one() {
    let root = tempfile::tempdir().unwrap();
    let mut session =
        StataSession::spawn(&worker(root.path().to_owned()), Default::default()).unwrap();
    assert!(session.supports_graphics());
    assert!(!session.supports_streaming());
    for code in [
        "set obs 8",
        "generate x = _n",
        "generate y = x * 2",
        "scatter y x, name(saved)",
        "scatter x y, name(current)",
        "graph drop current",
    ] {
        assert_eq!(session.execute(code).unwrap().return_code, 0);
    }
    assert_ne!(session.execute("graph describe").unwrap().return_code, 0);
    let handle = session.get_graph("saved").unwrap();
    let gph = session.serialize_graph(&handle).unwrap();
    assert!(gph.bytes.starts_with(b"StataFileTM:"));
    assert_ne!(session.execute("graph describe").unwrap().return_code, 0);
    let handle = session.get_graph("saved").unwrap();
    let svg = session.render_graph(&handle, GraphFormat::Svg).unwrap();
    assert!(svg.bytes.trim_ascii_end().ends_with(b"</svg>"));
    assert_ne!(session.execute("graph describe").unwrap().return_code, 0);
    assert_eq!(session.list_graphs().unwrap()[0].name(), "saved");
    session.shutdown().unwrap();
}
