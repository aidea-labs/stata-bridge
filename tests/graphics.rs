#![cfg(target_os = "macos")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery};
use stata_bridge::graphics::MAX_GRAPH_BYTES;
use stata_bridge::worker::StataWorker;
use stata_bridge::{
    GraphArtifact, GraphExportOptions, GraphFormat, StataError, StataSession, StataSessionConfig,
    StataWorkerConfig,
};

fn session(directory: &Path) -> StataSession {
    let app = std::env::var_os("STATA_APP_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/Applications/StataNow/StataMP.app".into());
    let installation = StataDiscovery
        .discover_from_path(&app)
        .expect("discover a licensed Stata app");
    println!("Stata {:?} {}", installation.edition, installation.version);
    let mut worker = StataWorkerConfig::new(env!("CARGO_BIN_EXE_stata-worker"), installation);
    worker.current_dir = Some(directory.into());
    StataSession::spawn(&worker, StataSessionConfig::default()).unwrap()
}

fn run(session: &mut StataSession, command: &str) -> String {
    let result = session.execute(command).unwrap();
    assert_eq!(result.return_code, 0, "{command}: {}", result.output);
    result.output.trim().to_owned()
}

fn names(session: &mut StataSession) -> Vec<String> {
    let mut names: Vec<_> = session
        .list_graphs()
        .unwrap()
        .into_iter()
        .map(|graph| graph.name)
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

fn options(format: GraphFormat, width: u32, height: u32) -> GraphExportOptions {
    GraphExportOptions {
        format,
        width: Some(width),
        height: Some(height),
    }
}

fn check_artifact(artifact: &GraphArtifact, name: &str, format: GraphFormat) -> Vec<u8> {
    assert!(artifact.path.is_absolute());
    assert_eq!(artifact.graph.name, name);
    assert_eq!(artifact.format, format);
    assert_eq!(artifact.mime_type, format.mime_type());
    let content = fs::read(&artifact.path).unwrap();
    assert_eq!(content.len() as u64, artifact.size_bytes);
    assert!(!content.is_empty());
    content
}

fn command_output(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}: {:?}", output);
    String::from_utf8(output.stdout).unwrap()
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn native_graphs_round_trip_via_session() {
    let directory = tempfile::tempdir().unwrap();
    let mut stata = session(directory.path());
    let mut other = session(directory.path());
    let svg = options(GraphFormat::Svg, 900, 600);

    assert!(names(&mut stata).is_empty());
    run(&mut stata, "set graphics off");
    run(&mut stata, "sysuse auto, clear");
    run(&mut stata, "scatter price mpg, title(Bridge Default)");
    run(&mut stata, "graph save disk_only.gph");
    run(
        &mut stata,
        "scatter price mpg, name(sales, replace) title(Bridge Sales)",
    );
    run(
        &mut stata,
        "scatter mpg weight, name(汽车图, replace) nodraw title(Bridge Mileage)",
    );
    assert_eq!(names(&mut stata), ["Graph", "sales", "汽车图"]);
    assert!(names(&mut other).is_empty());
    rejects(other.export_graph("sales", svg), "graph_not_found");

    run(&mut other, "sysuse auto, clear");
    run(
        &mut other,
        "histogram price, name(sales, replace) title(Other Session)",
    );
    let other_svg = other.export_graph("sales", svg).unwrap();
    assert!(
        String::from_utf8(check_artifact(&other_svg, "sales", GraphFormat::Svg))
            .unwrap()
            .contains("Other Session")
    );
    assert_eq!(names(&mut other), ["sales"]);

    let last_task = stata.execute_async("summarize price, meanonly").unwrap();
    assert_eq!(last_task.wait().unwrap().return_code, 0);
    let mean = run(&mut stata, "display r(mean)");
    let summary_task = stata.last_task().unwrap().id();
    let first = stata.export_graph("sales", svg).unwrap();
    assert!(first.managed);
    let inside_store = first.path.with_file_name("keep.svg");
    assert!(matches!(
        stata.export_graph_to("sales", svg, &inside_store),
        Err(StataError::GraphFile(_))
    ));
    assert!(!inside_store.exists());
    let first_bytes = check_artifact(&first, "sales", GraphFormat::Svg);
    let xml = String::from_utf8(first_bytes.clone()).unwrap();
    assert!(xml.contains("Bridge Sales") && xml.contains("generated SVG file"));
    assert!(xml.contains("width=\"900px\"") && xml.contains("height=\"600px\""));
    command_output(
        Command::new("/usr/bin/xmllint")
            .arg("--noout")
            .arg(&first.path),
    );

    let output_path = directory.path().join("keep $` \" mileage.png");
    let png = stata
        .export_graph_to("汽车图", options(GraphFormat::Png, 900, 600), &output_path)
        .unwrap();
    let png_bytes = check_artifact(&png, "汽车图", GraphFormat::Png);
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(!png.managed);
    let tiff = directory.path().join("decoded.tiff");
    command_output(
        Command::new("/usr/bin/sips")
            .args(["-s", "format", "tiff"])
            .arg(&output_path)
            .arg("--out")
            .arg(&tiff),
    );
    let decoded = command_output(
        Command::new("/usr/bin/sips")
            .args(["-g", "pixelWidth", "-g", "pixelHeight"])
            .arg(&tiff),
    );
    assert!(decoded.contains("pixelWidth: 900") && decoded.contains("pixelHeight: 600"));
    assert!(fs::metadata(tiff).unwrap().len() > 900 * 600);

    let pdf = stata
        .export_graph("sales", options(GraphFormat::Pdf, 576, 384))
        .unwrap();
    let pdf_bytes = check_artifact(&pdf, "sales", GraphFormat::Pdf);
    assert!(pdf_bytes.starts_with(b"%PDF-"));
    let structure = String::from_utf8_lossy(&pdf_bytes);
    for token in [
        "/Type /Page",
        "/MediaBox [ 0 0 432 288 ]",
        "/Contents",
        "startxref",
        "%%EOF",
    ] {
        assert!(structure.contains(token), "PDF is missing {token}");
    }

    assert_eq!(stata.last_task().unwrap().id(), summary_task);
    assert_eq!(run(&mut stata, "display r(mean)"), mean);
    assert_eq!(run(&mut stata, "display c(graphics)"), "off");
    assert_eq!(run(&mut stata, "display _N"), "74");
    run(&mut stata, "regress price mpg");

    run(
        &mut stata,
        "scatter price weight, name(sales, replace) title(Replacement)",
    );
    assert_eq!(names(&mut stata), ["Graph", "sales", "汽车图"]);
    let replacement = stata.export_graph("sales", svg).unwrap();
    assert_ne!(first.path, replacement.path);
    assert!(
        String::from_utf8(fs::read(&replacement.path).unwrap())
            .unwrap()
            .contains("Replacement")
    );
    assert_eq!(fs::read(&first.path).unwrap(), first_bytes);
    run(&mut stata, "graph drop sales");
    assert_eq!(names(&mut stata), ["Graph", "汽车图"]);
    rejects(stata.export_graph("sales", svg), "graph_not_found");
    rejects(stata.export_graph("disk_only", svg), "graph_not_found");
    rejects(
        stata.export_graph("汽车图) replace", svg),
        "invalid_graph_name",
    );
    rejects(
        stata.export_graph("汽车图", options(GraphFormat::Png, 9000, 600)),
        "invalid_graph_options",
    );
    assert!(matches!(
        stata.export_graph_to("汽车图", svg, &output_path),
        Err(StataError::GraphFile(_))
    ));
    assert_eq!(fs::read(&output_path).unwrap(), png_bytes);

    let task = stata.execute_async("sleep 500").unwrap();
    assert!(matches!(stata.list_graphs(), Err(StataError::Busy)));
    assert!(matches!(
        stata.export_graph("汽车图", svg),
        Err(StataError::Busy)
    ));
    assert_eq!(task.wait().unwrap().return_code, 0);

    if let Some(samples) = std::env::var_os("STATA_GRAPH_SAMPLE_DIR") {
        export_review_samples(&mut stata, Path::new(&samples));
    }
    stata.shutdown().unwrap();
    for artifact in [first, pdf, replacement] {
        assert!(!artifact.path.exists());
        assert!(!artifact.path.parent().unwrap().exists());
    }
    assert_eq!(fs::read(output_path).unwrap(), png_bytes);
    assert!(other_svg.path.is_file());
    other.terminate().unwrap();
    assert!(!other_svg.path.exists());
    assert!(!other_svg.path.parent().unwrap().exists());
}

#[test]
#[ignore = "requires a licensed Stata installation"]
fn large_graphs_use_files_and_respect_the_size_limit() {
    let directory = tempfile::tempdir().unwrap();
    let mut stata = session(directory.path());
    run(&mut stata, "set graphics off");
    run(&mut stata, "set obs 18000");
    run(&mut stata, "generate x = mod(_n, 999)");
    run(&mut stata, "generate y = mod(_n*137, 991)");
    run(&mut stata, "scatter y x, name(big, replace) nodraw");
    let artifact = stata
        .export_graph("big", GraphExportOptions::default())
        .unwrap();
    println!("Large SVG: {} bytes", artifact.size_bytes);
    assert!(artifact.size_bytes > 1024 * 1024 && artifact.size_bytes <= MAX_GRAPH_BYTES);
    command_output(
        Command::new("/usr/bin/xmllint")
            .arg("--noout")
            .arg(&artifact.path),
    );
    let parent = artifact.path.parent().unwrap();
    assert_eq!(fs::read_dir(parent).unwrap().count(), 1);

    run(&mut stata, "set obs 180000");
    run(&mut stata, "replace x = mod(_n, 999)");
    run(&mut stata, "replace y = mod(_n*137, 991)");
    run(&mut stata, "scatter y x, name(big, replace) nodraw");
    let result = stata.export_graph("big", GraphExportOptions::default());
    println!("Oversized export: {result:?}");
    rejects(result, "graph_too_large");
    assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
    fs::remove_file(&artifact.path).unwrap();
    assert_eq!(fs::read_dir(parent).unwrap().count(), 0);
    assert_eq!(run(&mut stata, "display _N"), "180000");
    stata.shutdown().unwrap();
    assert!(!parent.exists());
}

#[test]
fn timed_out_export_keeps_runtime_busy_and_releases_the_late_artifact() {
    let fixture = r#"
printf '{"kind":"event","message":{"version":1,"event":"ready","data":{"pid":%s}}}\n' "$$"
IFS= read -r export
/bin/sleep 0.4
mkdir "$STATA_BRIDGE_GRAPH_ROOT/capture"
file="$STATA_BRIDGE_GRAPH_ROOT/capture/late.svg"
printf '<svg/>' > "$file"
printf '{"kind":"response","message":{"version":1,"id":1,"type":"graph_export","data":{"artifact":{"path":"%s","managed":true,"graph":{"name":"late"},"format":"svg","mime_type":"image/svg+xml","size_bytes":6}}}}\n' "$file"
IFS= read -r list
test ! -e "$file" || exit 2
printf '%s\n' '{"kind":"response","message":{"version":1,"id":2,"type":"graph_list","data":{"graphs":[]}}}'
IFS= read -r shutdown
printf '%s\n' '{"kind":"response","message":{"version":1,"id":3,"type":"shutdown_accepted"}}'
"#;
    let worker = StataWorker::spawn_command(Command::new("/bin/sh").args(["-c", fixture])).unwrap();
    let config = StataSessionConfig {
        request_timeout: Duration::from_millis(100),
        ..StataSessionConfig::default()
    };
    let mut stata = StataSession::with_config(worker, config).unwrap();
    assert!(matches!(
        stata.export_graph("late", GraphExportOptions::default()),
        Err(StataError::Timeout("waiting for Stata graphics"))
    ));
    assert!(matches!(stata.execute("display 1"), Err(StataError::Busy)));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match stata.list_graphs() {
            Err(StataError::Busy) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            result => {
                assert!(result.unwrap().is_empty());
                break;
            }
        }
    }
    stata.shutdown().unwrap();
}

// Keep sample artifacts only when the caller requests a persistent directory.
fn export_review_samples(stata: &mut StataSession, directory: &Path) {
    run(
        stata,
        "scatter price mpg, name(auto, replace) title(1978 automobile data) subtitle(Price versus fuel economy)",
    );
    for format in [GraphFormat::Png, GraphFormat::Svg, GraphFormat::Pdf] {
        let path = directory.join(format!("auto-price-mpg.{}", format.extension()));
        let artifact = stata
            .export_graph_to("auto", options(format, 960, 640), path)
            .unwrap();
        println!(
            "{} ({} bytes)",
            artifact.path.display(),
            artifact.size_bytes
        );
    }
}
