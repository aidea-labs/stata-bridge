use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

struct TestContext {
    directory: TempDir,
}

impl TestContext {
    fn new() -> Self {
        Self {
            directory: tempfile::tempdir().unwrap(),
        }
    }

    fn config_file(&self) -> PathBuf {
        self.directory.path().join("isolated config/review.toml")
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stata-cli"));

        command
            .env("STATA_BRIDGE_CONFIG_PATH", self.config_file())
            .env_remove("STATA_APP_PATH");

        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn config_path(&self) -> PathBuf {
        let output = self.run(&["config", "path"]);

        assert!(output.status.success());

        let path = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());

        // Never modify a configuration outside the test directory.
        assert!(
            path.starts_with(self.directory.path()),
            "Configuration path is not isolated: {}",
            path.display()
        );

        path
    }

    fn write_config(&self, content: &str) -> PathBuf {
        let path = self.config_path();

        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();

        path
    }
}

#[test]
fn test_version_long() {
    let ctx = TestContext::new();
    let output = ctx.run(&["--version"]);

    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();

    assert_eq!(
        stdout.trim(),
        concat!("stata-cli ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn test_version_short() {
    let ctx = TestContext::new();

    let long = ctx.run(&["--version"]);
    let short = ctx.run(&["-V"]);

    assert!(short.status.success());
    assert_eq!(long.stdout, short.stdout);
}

#[test]
fn test_help() {
    let ctx = TestContext::new();
    let output = ctx.run(&["--help"]);

    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();

    assert!(stdout.contains("discovery"));
    assert!(stdout.contains("config"));
}

#[test]
fn test_invalid_command() {
    let ctx = TestContext::new();
    let output = ctx.run(&["invalid-command"]);

    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn test_config_help() {
    let ctx = TestContext::new();
    let output = ctx.run(&["config", "--help"]);

    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();

    assert!(stdout.contains("path"));
    assert!(stdout.contains("reset"));
}

#[test]
fn test_config_path() {
    let ctx = TestContext::new();
    assert_eq!(ctx.config_path(), ctx.config_file());
}

#[test]
fn relative_config_override_resolves_from_the_working_directory() {
    let ctx = TestContext::new();
    let directory = ctx.directory.path();
    let relative = Path::new("测试 config.toml");
    let output = ctx
        .command()
        .current_dir(directory)
        .env("STATA_BRIDGE_CONFIG_PATH", relative)
        .args(["config", "path"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let resolved = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
    assert_eq!(resolved.file_name(), relative.file_name());
    assert_eq!(
        resolved.parent().unwrap().canonicalize().unwrap(),
        directory.canonicalize().unwrap()
    );
    assert!(!directory.join(relative).exists());
}

#[test]
fn unset_or_empty_config_override_resolves_to_the_platform_default() {
    let ctx = TestContext::new();
    let expected = directories::ProjectDirs::from("com", "aidea-labs", "stata-bridge")
        .map(|dirs| dirs.config_dir().join("config.toml"));
    for value in [None, Some("")] {
        let mut command = ctx.command();
        match value {
            None => command.env_remove("STATA_BRIDGE_CONFIG_PATH"),
            Some(value) => command.env("STATA_BRIDGE_CONFIG_PATH", value),
        };
        let output = command.args(["config", "path"]).output().unwrap();
        if let Some(path) = &expected {
            assert!(output.status.success());
            assert_eq!(
                Path::new(String::from_utf8(output.stdout).unwrap().trim()),
                path
            );
        } else {
            assert_eq!(output.status.code(), Some(5));
            assert!(output.stdout.is_empty());
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("Unable to determine Stata Bridge directories")
            );
        }
    }
}

#[test]
fn test_config_missing() {
    let ctx = TestContext::new();
    let path = ctx.config_path();

    assert!(!path.exists());

    let output = ctx.run(&["config"]);

    assert!(output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn test_config_raw_content() {
    let ctx = TestContext::new();

    let content = concat!(
        "# User configuration\n",
        "\n",
        "stata_path = \"/test/stata\"\n",
        "\n",
        "# End of configuration"
    );

    ctx.write_config(content);

    let output = ctx.run(&["config"]);

    assert!(output.status.success());
    assert_eq!(output.stdout, content.as_bytes());
}

#[test]
fn test_config_invalid_toml() {
    let ctx = TestContext::new();

    let content = "stata_path = [";

    ctx.write_config(content);

    let output = ctx.run(&["config"]);

    assert!(output.status.success());
    assert_eq!(output.stdout, content.as_bytes());
}

#[test]
fn test_config_reset() {
    let ctx = TestContext::new();

    let path = ctx.write_config("stata_path = \"/test/stata\"\n");

    assert!(path.exists());

    let output = ctx.run(&["config", "reset"]);

    assert!(output.status.success());
    assert!(!path.exists());
}

#[test]
fn test_config_reset_idempotent() {
    let ctx = TestContext::new();
    let path = ctx.config_path();

    for _ in 0..2 {
        let output = ctx.run(&["config", "reset"]);

        assert!(output.status.success());
        assert!(!path.exists());
    }
}

#[test]
fn test_config_read_error() {
    let ctx = TestContext::new();
    let path = ctx.config_path();

    // A directory cannot be read as a configuration file.
    fs::create_dir_all(&path).unwrap();

    let output = ctx.run(&["config"]);

    assert_eq!(output.status.code(), Some(5));
    assert!(!output.stderr.is_empty());
}

#[test]
fn test_discovery_invalid_path() {
    let ctx = TestContext::new();

    let path = ctx.directory.path().join("nonexistent");

    assert!(!Path::new(&path).exists());

    let output = ctx
        .command()
        .args(["discovery", "use"])
        .arg(&path)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(4));
    assert!(!output.stderr.is_empty());
}

#[test]
fn test_discovery_invalid_path_preserves_config() {
    let ctx = TestContext::new();

    let content = "stata_path = \"/original/stata\"\n";
    let config_path = ctx.write_config(content);

    let invalid_path = ctx.directory.path().join("nonexistent");

    let output = ctx
        .command()
        .args(["discovery", "use"])
        .arg(invalid_path)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(4));

    assert_eq!(fs::read_to_string(config_path).unwrap(), content);
}
