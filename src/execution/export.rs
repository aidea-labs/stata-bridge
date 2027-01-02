use super::Result;
use crate::fs_security;
use chrono::{DateTime, Local};
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy)]
pub(crate) enum ExportFormat {
    Log,
    DoFile,
}

pub(super) fn dated_path(
    dir: &Path,
    time: &DateTime<Local>,
    suffix: usize,
    extension: &str,
) -> PathBuf {
    let stamp = time.format("%Y-%m-%d_%H-%M-%S");
    if suffix == 1 {
        dir.join(format!("{stamp}.{extension}"))
    } else {
        dir.join(format!("{stamp}-{suffix}.{extension}"))
    }
}

impl ExportFormat {
    /// Write beside the destination, then publish the completed file without
    /// replacing a previous export, even if two requests chose the same name.
    pub(super) fn write_new(
        self,
        requested: Option<&Path>,
        directory: &Path,
        mut write: impl FnMut(File, &Path) -> Result<()>,
    ) -> Result<PathBuf> {
        let extension = match self {
            Self::Log => "log",
            Self::DoFile => "do",
        };
        let now = Local::now();
        let mut suffix = 1;
        loop {
            let path = requested.map_or_else(
                || dated_path(directory, &now, suffix, extension),
                Path::to_owned,
            );
            let parent = path.parent().ok_or("Expected an export file path")?;
            fs_security::create_private_dirs(parent)?;
            if path.symlink_metadata().is_ok() {
                if requested.is_some() {
                    return Err(format!("File already exists: {}", path.display()).into());
                }
                suffix += 1;
                continue;
            }
            let (file, temporary) = fs_security::temporary_export(parent)?.into_parts();
            write(file, &path)?;
            match temporary.persist_noclobber(&path) {
                Ok(()) => return Ok(path),
                Err(e) if requested.is_none() && e.error.kind() == io::ErrorKind::AlreadyExists => {
                    suffix += 1;
                }
                Err(e) => return Err(e.error.into()),
            }
        }
    }
}

/// A failed or interrupted block and the commands it prevented form one
/// comment. A cancelled, independently queued request has no preceding failure.
pub(super) fn write_dofile(file: File, mut runs: rusqlite::Rows<'_>) -> Result<()> {
    let mut out = BufWriter::new(file);
    let mut failed_run = None;
    let mut in_skipped_tail = false;
    let mut first = true;
    while let Some(row) = runs.next()? {
        let command = row.get_ref("command")?.as_str()?;
        let status = row.get_ref("status")?.as_str()?;
        let previous: Option<u64> = row.get("previous_failed_run_id")?;
        if status == "Skipped" && failed_run.is_some() && previous == failed_run {
            if !in_skipped_tail {
                writeln!(out, "\n* The following commands were skipped.")?;
                in_skipped_tail = true;
            }
            write_commented(&mut out, command)?;
            continue;
        }

        if failed_run.take().is_some() {
            writeln!(out, "*/")?;
        }
        if !first {
            writeln!(out)?;
        }
        first = false;
        match status {
            "Done" => writeln!(out, "{}", command.trim_end_matches(['\r', '\n']))?,
            "Fail" | "Interrupt" => {
                failed_run = Some(row.get::<_, u64>("run_id")?);
                in_skipped_tail = false;
                let (heading, message) = if status == "Fail" {
                    ("Error", "The following command failed.")
                } else {
                    ("Interrupted", "The following command was interrupted.")
                };
                write!(out, "/* {heading}")?;
                if let Some(rc) = row.get::<_, Option<i32>>("return_code")? {
                    write!(out, " r({rc})")?;
                }
                writeln!(out, "\n* {message}")?;
                write_commented(&mut out, command)?;
            }
            "Skipped" => {
                writeln!(out, "/* Skipped\n* This command was not executed.")?;
                write_commented(&mut out, command)?;
                writeln!(out, "*/")?;
            }
            _ => return Err(format!("Unexpected finished run status: {status}").into()),
        }
    }
    if failed_run.is_some() {
        writeln!(out, "*/")?;
    }
    out.flush()?;
    out.get_ref().sync_data()?;
    Ok(())
}

fn write_commented(out: &mut impl Write, command: &str) -> io::Result<()> {
    // Literal delimiters in skipped code must not close or nest our comment.
    let text = command
        .trim_end_matches(['\r', '\n'])
        .replace("/*", "/ *")
        .replace("*/", "* /");
    writeln!(out, "{text}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_completed_export_never_replaces_an_existing_path() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("导出 results").join("answer.do");
        let first = ExportFormat::DoFile
            .write_new(Some(&path), root.path(), |mut file, _| {
                file.write_all(b"display 42\n")?;
                Ok(())
            })
            .unwrap();
        assert_eq!(first, path);
        assert!(
            ExportFormat::DoFile
                .write_new(Some(&path), root.path(), |_, _| {
                    panic!("must not open an existing export");
                })
                .is_err()
        );
        assert_eq!(fs::read(path).unwrap(), b"display 42\n");
    }

    #[test]
    fn a_failed_export_does_not_publish_or_leave_a_temporary_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("partial.log");
        let result = ExportFormat::Log.write_new(Some(&path), root.path(), |mut file, _| {
            file.write_all(b"incomplete")?;
            Err("fixture stopped writing".into())
        });
        assert!(result.is_err());
        assert!(fs::read_dir(root.path()).unwrap().next().is_none());
    }
}
