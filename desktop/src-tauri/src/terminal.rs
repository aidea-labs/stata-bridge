use std::{io, path::Path, process::Command};

#[cfg(target_os = "macos")]
fn terminal_script(home: &Path, argv: &[&str]) -> io::Result<String> {
    let home = shlex::try_quote(home.to_str().ok_or(io::ErrorKind::InvalidInput)?)
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    let launch = shlex::try_join(argv.iter().copied()).map_err(|_| io::ErrorKind::InvalidInput)?;
    Ok(format!(
        "#!/bin/sh\n/bin/rm -- \"$0\"\ncd {home} || exit 1\nexec {launch}\n"
    ))
}

#[cfg(target_os = "macos")]
pub fn open(home: &Path, argv: &[&str]) -> io::Result<()> {
    use std::{io::Write, os::unix::fs::PermissionsExt};
    let mut script = tempfile::Builder::new()
        .prefix("Stata-Bridge-")
        .suffix(".command")
        .tempfile()?;
    script.write_all(terminal_script(home, argv)?.as_bytes())?;
    script
        .as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o700))?;
    let status = Command::new("/usr/bin/open")
        .args(["-b", "com.apple.Terminal"])
        .arg(script.path())
        .status()?;
    if !status.success() {
        return Err(io::Error::other("Could not open Terminal"));
    }
    // Terminal reads the script asynchronously and removes it on launch.
    script.into_temp_path().disable_cleanup(true);
    Ok(())
}

#[cfg(windows)]
pub fn open_windows(
    home: &Path,
    program: &Path,
    args: &[&str],
    stata: Option<&Path>,
) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x10;
    let mut cmd = Command::new(program);
    if let Some(path) = stata {
        cmd.env("STATA_APP_PATH", path);
    }
    cmd.current_dir(home)
        .args(args)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()?;
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn open(home: &Path, argv: &[&str]) -> io::Result<()> {
    let mut child = Command::new("x-terminal-emulator")
        .current_dir(home)
        .arg("-e")
        .args(argv)
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::fs;
    #[cfg(target_os = "macos")]
    #[test]
    fn terminal_treats_the_prompt_as_one_literal_argument() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test handoff.command");
        let prompt = "Please inspect 'my example' with spaces ($HOME) and \"quotes\".";
        fs::write(
            &path,
            terminal_script(dir.path(), &["/bin/echo", prompt]).unwrap(),
        )
        .unwrap();
        let out = Command::new("/bin/sh").arg(&path).output().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), prompt);
        assert!(!path.exists());
    }
}
