use chrono::{DateTime, Local};
use std::{
    fs::{DirBuilder, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const SIGNATURE: &[u8] = b"Stata Bridge session log\n";

pub(super) struct SessionLog {
    file: File,
    path: PathBuf,
    at_line_start: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn an_explicit_log_can_be_reopened_after_its_lock_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let file = Path::new("analysis.log");
        let now = Local::now();
        let mut first = SessionLog::open(Some(file), dir.path(), &now, "first").unwrap();
        let second = SessionLog::open(Some(file), dir.path(), &now, "second");
        assert!(matches!(second, Err(err) if err.kind() == io::ErrorKind::WouldBlock));
        first.close().unwrap();
        drop(first);
        SessionLog::open(Some(file), dir.path(), &now, "second").unwrap();

        let contents = fs::read_to_string(dir.path().join(file)).unwrap();
        assert!(contents.contains("Session first"));
        assert!(contents.contains("Session second"));
    }

    #[test]
    fn automatic_logs_with_the_same_start_time_keep_separate_files() {
        let dir = tempfile::tempdir().unwrap();
        let now = Local::now();
        let a = SessionLog::open(None, dir.path(), &now, "first").unwrap();
        let b = SessionLog::open(None, dir.path(), &now, "second").unwrap();
        let stamp = now.format("%Y-%m-%d_%H-%M-%S");
        assert_eq!(a.path, dir.path().join(format!(".stata/{stamp}.log")));
        assert_eq!(b.path, dir.path().join(format!(".stata/{stamp}-2.log")));
    }
}

impl SessionLog {
    pub(super) fn open(
        requested: Option<&Path>,
        working_dir: &Path,
        started: &DateTime<Local>,
        session_id: &str,
    ) -> io::Result<Self> {
        let options = || {
            let mut options = OpenOptions::new();
            options
                .read(true)
                .append(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            options
        };
        let (path, mut file) = if let Some(path) = requested {
            let path = working_dir.join(path);
            let file = options().create(true).open(&path).map_err(|err| {
                io::Error::new(
                    err.kind(),
                    format!("Cannot open log {}: {err}", path.display()),
                )
            })?;
            (path, file)
        } else {
            let dir = working_dir.join(".stata");
            DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
            let stamp = started.format("%Y-%m-%d_%H-%M-%S");
            let mut suffix = 1;
            loop {
                let name = if suffix == 1 {
                    format!("{stamp}.log")
                } else {
                    format!("{stamp}-{suffix}.log")
                };
                let path = dir.join(name);
                match options().create_new(true).open(&path) {
                    Ok(file) => break (path, file),
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => suffix += 1,
                    Err(err) => {
                        return Err(io::Error::new(
                            err.kind(),
                            format!("Cannot create log {}: {err}", path.display()),
                        ));
                    }
                }
            }
        };
        if !file.metadata()?.is_file() {
            return Err(io::Error::other(format!(
                "Expected a regular log file: {}",
                path.display()
            )));
        }
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!("Log is locked by another session: {}", path.display()),
                ));
            }
            Err(TryLockError::Error(err)) => {
                return Err(io::Error::new(
                    err.kind(),
                    format!("Cannot lock log {}: {err}", path.display()),
                ));
            }
        }
        if file.metadata()?.len() == 0 {
            file.write_all(SIGNATURE)?;
        } else {
            let mut signature = [0; SIGNATURE.len()];
            if file.read_exact(&mut signature).is_err() || signature != SIGNATURE {
                return Err(io::Error::other(format!(
                    "Existing file is not a Stata Bridge session log: {}",
                    path.display()
                )));
            }
        }
        writeln!(
            file,
            "\nSession {session_id}\nStarted {started}\nWorking directory {}",
            working_dir.display()
        )?;
        Ok(Self {
            file,
            path,
            at_line_start: true,
        })
    }

    pub(super) fn record(&mut self, text: &str, line: bool) -> io::Result<()> {
        let result = (|| {
            if line && !self.at_line_start {
                self.file.write_all(b"\n")?;
            }
            self.file.write_all(text.as_bytes())?;
            if line {
                self.file.write_all(b"\n")?;
            }
            self.at_line_start = line || text.ends_with('\n');
            Ok::<(), io::Error>(())
        })();
        result.map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("Cannot write log {}: {err}", self.path.display()),
            )
        })
    }

    pub(super) fn close(&mut self) -> io::Result<()> {
        self.record("Session closed", true)?;
        self.file.sync_data()
    }
}
