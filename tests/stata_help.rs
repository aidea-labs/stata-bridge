use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

struct HelpFixture(tempfile::TempDir);

impl HelpFixture {
    fn new() -> Self {
        let fixture = Self(tempfile::tempdir().unwrap());
        for directory in [
            "ado/base/a",
            "ado/base/s",
            "ado/base/n",
            "ado/base/t",
            "third-party",
        ] {
            fs::create_dir_all(fixture.root().join(directory)).unwrap();
        }
        fixture
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.root().join(file), text).unwrap();
    }

    fn cli(&self) -> Command {
        let root = self.root();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_stata-cli"));
        cmd.current_dir(root)
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("STATA_APP_PATH", root)
            .env("STATA_BRIDGE_DATA_PATH", root.join("history"))
            .env_remove("S_ADO");
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cli().args(args).output().unwrap()
    }
}

fn text(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn sample() -> HelpFixture {
    let fixture = HelpFixture::new();
    fixture.write(
        "ado/base/a/adjust_test.sthlp",
        concat!(
            "{smcl}\n",
            "{marker syntax}{...}\n",
            "{title:Syntax}\n\n",
            "{pstd}{cmd:adjust_test} {varlist} {ifin}{p_end}\n\n",
            "{synoptset 18}\n",
            "{synopthdr:Options}\n",
            "{synoptline}\n",
            "{synopt:{opt r:obust}}use {bf:robust} standard errors{p_end}\n",
            "INCLUDE help sample_options\n",
            "{synoptline}\n",
            "{title:Examples}\n",
            "{phang2}{cmd:. adjust_test y x, robust}{p_end}\n",
            "{pstd}{findalias notice}{p_end}\n",
        ),
    );
    fixture.write("ado/base/a/ahelp_alias.maint", "adj adjust_test\n");
    fixture.write(
        "ado/base/s/sample_options.ihlp",
        "{synopt:{opt l:evel(#)}}set the confidence level{p_end}\nINCLUDE help nested_fragment\n",
    );
    fixture.write(
        "ado/base/s/sample_options.sthlp",
        "{pstd}This standalone topic is not the include.{p_end}\n",
    );
    fixture.write(
        "ado/base/n/nested_fragment.ihlp",
        "{synopt:{opt detail}}show diagnostics{p_end}\n",
    );
    fixture.write(
        "ado/base/n/nsmcl_alias.maint",
        "notice {manlink U 1 Local reference}\n",
    );
    fixture.write(
        "ado/base/t/two_words.sthlp",
        "{smcl}\n{pstd}A topic with spaces.{p_end}\n",
    );
    fixture
}

#[test]
fn help_reads_and_renders_local_files_without_an_executable_or_library() {
    let fixture = sample();
    let full = text(fixture.run(&["help", "adjust_test"]));
    let alias = text(fixture.run(&["help", "adj"]));
    assert_eq!(full, alias);
    for expected in [
        "Syntax",
        "adjust_test varlist [if] [in]",
        "robust standard errors",
        "set the confidence level",
        "show diagnostics",
        ". adjust_test y x, robust",
        "[U] 1 Local reference",
    ] {
        assert!(full.contains(expected), "Missing {expected:?}:\n{full}");
    }
    assert!(!full.contains('{') && !full.contains("INCLUDE"));
    assert!(!full.contains("This standalone topic"));
    assert!(text(fixture.run(&["help", "two", "words"])).contains("A topic with spaces."));
    assert!(!fixture.root().join("history").exists());
}

#[test]
fn grep_and_output_share_the_same_rendered_text() {
    let fixture = sample();
    let filtered = text(fixture.run(&[
        "help",
        "adj",
        "--grep",
        r"^(Syntax| +robust\b)",
        "--output",
        "help.txt",
    ]));
    assert_eq!(filtered.lines().count(), 2);
    assert!(filtered.contains("standard errors"));
    assert_eq!(
        filtered,
        fs::read_to_string(fixture.root().join("help.txt")).unwrap()
    );

    let overwrite = fixture.run(&["help", "adj", "--output", "help.txt"]);
    assert!(!overwrite.status.success());
    assert_eq!(
        filtered,
        fs::read_to_string(fixture.root().join("help.txt")).unwrap()
    );

    let invalid_regex = fixture.run(&["help", "adj", "--grep", "("]);
    assert!(!invalid_regex.status.success());
    let no_match = fixture.run(&["help", "adj", "--grep", "some nonmatching string"]);
    assert!(!no_match.status.success());
    assert!(String::from_utf8_lossy(&no_match.stderr).contains("No matching lines"));
}

#[test]
fn help_reports_missing_topics_with_local_suggestions() {
    let fixture = sample();
    let missing = fixture.run(&["help", "adjsut_test"]);
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    let diagnostic = String::from_utf8_lossy(&missing.stderr);
    assert!(
        diagnostic.contains("not found") && diagnostic.contains("Did you mean: adjust_test?"),
        "{diagnostic}"
    );

    let path = fixture.run(&["help", "../adjust_test"]);
    assert!(!path.status.success());
    assert!(String::from_utf8_lossy(&path.stderr).contains("not a file path"));
}

#[test]
fn help_respects_an_explicit_ado_path_and_rejects_circular_includes() {
    let fixture = sample();
    fixture.write(
        "third-party/adjust_test.sthlp",
        "{smcl}\n{pstd}Project documentation.{p_end}\n",
    );
    let result = fixture
        .cli()
        .env("S_ADO", "third-party;BASE")
        .args(["help", "adjust_test"])
        .output()
        .unwrap();
    assert!(text(result).contains("Project documentation."));

    fixture.write(
        "ado/base/s/sample_options.ihlp",
        "INCLUDE help nested_fragment\n",
    );
    fixture.write(
        "ado/base/n/nested_fragment.ihlp",
        "INCLUDE help sample_options\n",
    );
    let cycle = fixture.run(&["help", "adjust_test"]);
    assert!(!cycle.status.success());
    assert!(String::from_utf8_lossy(&cycle.stderr).contains("Circular"));
}

#[test]
fn help_keeps_cli_help_available() {
    let fixture = sample();
    assert!(text(fixture.run(&["--help"])).contains("Read help from the local Stata installation"));
    assert!(text(fixture.run(&["help"])).contains("Usage:"));
    assert!(text(fixture.run(&["help", "--help"])).contains("--grep"));
}

#[test]
fn an_sdk_caller_can_look_up_help_without_the_cli() {
    use stata_bridge::help::{HelpCatalog, HelpError};

    let fixture = sample();
    let catalog = HelpCatalog::from_ado_paths([fixture.root().join("ado/base")]);
    assert_eq!(
        catalog.lookup("adj").unwrap(),
        catalog.lookup("adjust_test").unwrap()
    );
    assert!(catalog.lookup("adj").unwrap().contains("show diagnostics"));
    let err = catalog.lookup("adjsut_test").unwrap_err();
    assert!(
        matches!(err, HelpError::NotFound { suggestions, .. } if suggestions == ["adjust_test"])
    );
}
