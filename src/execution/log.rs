use super::input::command_transcript;
use chrono::{DateTime, Local};
use std::{
    fs::{DirBuilder, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const LEGACY_SIGNATURE: &[u8] = b"Stata Bridge session log\n";
const RULE: &str =
    "-------------------------------------------------------------------------------";
const LOG_NAME_PREFIX: &str = "stata_bridge_";
const LOG_TIMESTAMP: &str = "%e %b %Y, %H:%M:%S";

fn wrap_log_path(path: &Path) -> String {
    let mut line = String::from("       log:  ");
    let mut column = line.len();
    for ch in path.to_string_lossy().chars() {
        if column == RULE.len() {
            line.push_str("\n> ");
            column = 2;
        }
        line.push(ch);
        column += 1;
    }
    line
}

pub(super) struct SessionLog {
    file: File,
    path: PathBuf,
    name: String,
    trailing_newlines: usize,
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
        assert!(contents.contains("name:  stata_bridge_first"));
        assert!(contents.contains("name:  stata_bridge_second"));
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

    #[test]
    fn legacy_logs_can_be_preserved_and_appended() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("previous.log");
        fs::write(&path, LEGACY_SIGNATURE).unwrap();
        let mut log = SessionLog::open(Some(&path), dir.path(), &Local::now(), "new").unwrap();
        log.write_command("display 42").unwrap();
        log.write_output("42\n").unwrap();
        log.close().unwrap();
        let contents = fs::read_to_string(path).unwrap();
        assert!(contents.starts_with("Stata Bridge session log\n"));
        assert!(contents.contains("\n. display 42\n42\n"));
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
        let (path, file) = if let Some(path) = requested {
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
            let mut suffix = 1;
            loop {
                let path = dated_path(&dir, started, suffix);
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
        Self::start(file, path, started, session_id)
    }

    fn start(
        mut file: File,
        path: PathBuf,
        started: &DateTime<Local>,
        session_id: &str,
    ) -> io::Result<Self> {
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
        if file.metadata()?.len() != 0 {
            let signature = format!("{RULE}\n      name:  {LOG_NAME_PREFIX}");
            let mut prefix = Vec::new();
            (&mut file)
                .take(signature.len() as u64)
                .read_to_end(&mut prefix)?;
            if !prefix.starts_with(signature.as_bytes()) && !prefix.starts_with(LEGACY_SIGNATURE) {
                return Err(io::Error::other(format!(
                    "Existing file is not a Stata Bridge session log: {}",
                    path.display()
                )));
            }
            file.write_all(b"\n")?;
        }
        let mut log = Self {
            file,
            path,
            name: format!("{LOG_NAME_PREFIX}{session_id}"),
            trailing_newlines: 0,
        };
        log.write_output(&format!("{RULE}\n"))?;
        log.write_metadata("opened on", started)?;
        Ok(log)
    }

    /// Build a complete log privately. Only publish it after the footer and sync
    /// succeed, and never append a second copy of history to an existing file.
    pub(super) fn export(
        requested: Option<&Path>,
        directory: &Path,
        started: &DateTime<Local>,
        session_id: &str,
        mut write: impl FnMut(&mut Self) -> super::Result<()>,
    ) -> super::Result<PathBuf> {
        let now = Local::now();
        let mut suffix = 1;
        loop {
            let path =
                requested.map_or_else(|| dated_path(directory, &now, suffix), Path::to_owned);
            let parent = path.parent().ok_or("Expected a log file path")?;
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
            if path.symlink_metadata().is_ok() {
                if requested.is_some() {
                    return Err(format!("Log already exists: {}", path.display()).into());
                }
                suffix += 1;
                continue;
            }
            let (file, temporary) = tempfile::NamedTempFile::new_in(parent)?.into_parts();
            let mut log = Self::start(file, path.clone(), started, session_id)?;
            write(&mut log)?;
            log.close()?;
            match temporary.persist_noclobber(&path) {
                Ok(()) => return Ok(path),
                Err(e) if requested.is_none() && e.error.kind() == io::ErrorKind::AlreadyExists => {
                    suffix += 1;
                }
                Err(e) => return Err(e.error.into()),
            }
        }
    }

    fn write_metadata(&mut self, label: &str, time: &DateTime<Local>) -> io::Result<()> {
        let date = time.format(LOG_TIMESTAMP).to_string();
        self.write_output(&format!(
            "      name:  {}\n{}\n  log type:  text\n {label}:  {}\n",
            self.name,
            wrap_log_path(&self.path),
            date.trim_start()
        ))
    }

    fn blank_line(&mut self) -> io::Result<()> {
        self.write_output(match self.trailing_newlines {
            0 => "\n\n",
            1 => "\n",
            _ => "",
        })
    }

    pub(super) fn write_command(&mut self, command: &str) -> io::Result<()> {
        self.blank_line()?;
        self.write_output(&command_transcript(command))
    }

    pub(super) fn write_output(&mut self, text: &str) -> io::Result<()> {
        self.file.write_all(text.as_bytes()).map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("Cannot write log {}: {err}", self.path.display()),
            )
        })?;
        let trailing = text
            .bytes()
            .rev()
            .take_while(|&b| b == b'\n')
            .take(2)
            .count();
        self.trailing_newlines = if trailing == text.len() {
            (self.trailing_newlines + trailing).min(2)
        } else {
            trailing
        };
        Ok(())
    }

    pub(super) fn close(&mut self) -> io::Result<()> {
        self.blank_line()?;
        self.write_metadata("closed on", &Local::now())?;
        self.write_output(&format!("{RULE}\n"))?;
        self.file.sync_data()
    }
}

fn dated_path(dir: &Path, time: &DateTime<Local>, suffix: usize) -> PathBuf {
    let stamp = time.format("%Y-%m-%d_%H-%M-%S");
    if suffix == 1 {
        dir.join(format!("{stamp}.log"))
    } else {
        dir.join(format!("{stamp}-{suffix}.log"))
    }
}
