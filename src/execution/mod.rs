//! Numbered Stata execution with SQLite history and optional text logs.

mod export;
mod history;
mod input;
mod log;
mod output;

use crate::{GraphStore, StataSession, StataSessionConfig, StataTask, StataWorkerConfig};
use chrono::Local;
use history::History;
use std::{
    env,
    error::Error,
    fmt, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) use export::ExportFormat;
pub use history::RunHistory;
pub(crate) use history::SubmittedBatch;
pub(crate) use input::command_transcript;
pub use input::{collect_block, read_codeblock};

/// An error from the worker, history database, log, or a caller's output sink.
pub type ExecutionError = Box<dyn Error + Send + Sync>;
type Result<T> = std::result::Result<T, ExecutionError>;

/// A command admitted to history that failed at the execution or storage layer.
#[derive(Debug)]
pub struct RunFailure {
    pub run_id: u64,
    // The worker may have returned a definitive result before SQLite failed.
    pub(crate) receipt: Option<RunReceipt>,
    pub(crate) history_saved: bool,
    source: ExecutionError,
}

impl fmt::Display for RunFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.source.fmt(f)
    }
}

impl Error for RunFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.source.as_ref())
    }
}

/// The final status stored for a numbered run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Done,
    Fail,
    Interrupted,
}

impl RunStatus {
    fn from_return_code(code: i32, interrupted: bool) -> Self {
        match code {
            0 => Self::Done,
            1 if interrupted => Self::Interrupted,
            _ => Self::Fail,
        }
    }

    fn database_name(self) -> &'static str {
        match self {
            Self::Done => "Done",
            Self::Fail => "Fail",
            Self::Interrupted => "Interrupt",
        }
    }
}

/// The outcome of a command that returned a Stata code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunReceipt {
    pub run_id: u64,
    pub status: RunStatus,
    pub return_code: i32,
}

/// One text fragment, delivered in the same order and with the same IDs as SQLite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOutput<'a> {
    pub run_id: u64,
    pub sequence: u64,
    pub text: &'a str,
}

#[derive(Default)]
struct Active {
    task: Option<StataTask>,
    interrupted: bool,
}

#[derive(Default)]
struct RunControl {
    active: Mutex<Active>,
    cancelled: AtomicBool,
}

/// A handle for interrupting or cancelling a numbered session from another thread.
#[derive(Clone, Default)]
pub struct RunInterrupt(Arc<RunControl>);

impl RunInterrupt {
    /// Request a Stata break if a command is active.
    ///
    /// Returns false when there is no active command or Stata rejects the request.
    pub fn interrupt(&self) -> bool {
        let mut active = self.0.active.lock().unwrap();
        if let Some(task) = &active.task
            && task.interrupt().is_ok()
        {
            active.interrupted = true;
            true
        } else {
            false
        }
    }

    /// Stop admitting commands for this session and request a break for its active command.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
        self.interrupt();
    }

    /// Whether this session should stop admitting commands.
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    fn check_cancelled(&self) -> io::Result<()> {
        if self.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Stata run session cancelled.",
            ));
        }
        Ok(())
    }
}

/// Choose where to write the optional Stata-style text log.
pub enum RunLog {
    /// Create a dated log in the working directory's `.stata` folder.
    InWorkspace,
    /// Use the specified path, relative to the worker's initial directory if needed.
    Path(PathBuf),
}

/// History and worker settings for a numbered Stata session.
pub struct RunOptions {
    database_path: PathBuf,
    interrupt: RunInterrupt,
    pub session_config: StataSessionConfig,
    pub log: Option<RunLog>,
}

impl RunOptions {
    /// Store the session in the given SQLite database.
    pub fn new(database_path: impl Into<PathBuf>) -> Self {
        Self {
            database_path: database_path.into(),
            interrupt: RunInterrupt::default(),
            session_config: StataSessionConfig::default(),
            log: None,
        }
    }

    /// Obtain the handle before launching the worker, for example to wire a signal handler.
    pub fn interrupt_handle(&self) -> RunInterrupt {
        self.interrupt.clone()
    }

    /// Use a handle owned by the caller for the lifetime of this session.
    pub fn with_interrupt(mut self, interrupt: RunInterrupt) -> Self {
        self.interrupt = interrupt;
        self
    }
}

/// A private Stata worker with durable, independently numbered executions.
pub struct RunSession {
    session: Option<StataSession>,
    history: History,
    interrupt: RunInterrupt,
}

impl RunSession {
    /// Start a worker. Its initialization is recorded with the first admitted command.
    pub fn spawn(config: &StataWorkerConfig, options: RunOptions) -> Result<Self> {
        options.interrupt.check_cancelled()?;
        let workspace = config
            .current_dir
            .as_ref()
            .map_or_else(env::current_dir, std::path::absolute)?;
        let mut config = config.clone();
        config.current_dir = Some(workspace.clone());
        let mut history = History::open(&options.database_path)?;
        let started = Local::now();
        if let Some(log) = &options.log {
            let path = match log {
                RunLog::InWorkspace => None,
                RunLog::Path(path) => Some(path.as_path()),
            };
            history.open_log(path, &workspace, &started)?;
        }
        if let Err(err) = options.interrupt.check_cancelled() {
            history.close()?;
            return Err(err.into());
        }
        let session = StataSession::spawn_journaled(&config, options.session_config)?;
        history.remember_start(
            &config.installation,
            session.pid().ok_or("No worker PID")?,
            started.timestamp_micros(),
            &workspace,
        );
        Ok(Self {
            session: Some(session),
            history,
            interrupt: options.interrupt,
        })
    }

    /// The full identifier used by the SQLite history tables.
    pub fn session_id(&self) -> &str {
        self.history.session_id()
    }

    /// Read finished runs without borrowing the live worker.
    pub fn history(&self) -> RunHistory {
        self.history.reader()
    }

    /// Query archived graphs by session and run, including after shutdown.
    pub fn graphs(&self) -> &GraphStore {
        &self.history.store
    }

    /// Obtain a handle for interrupting this session's active command.
    pub fn interrupt_handle(&self) -> RunInterrupt {
        self.interrupt.clone()
    }

    /// Read the active dataset's observation and variable counts without recording a run.
    pub fn dataset_dimensions(&mut self) -> Result<(u64, u64)> {
        self.interrupt.check_cancelled()?;
        let session = self.session.as_mut().ok_or("Stata run session is closed")?;
        let result = session.execute(r#"display %21.0f c(N) " " %21.0f c(k)"#)?;
        if result.return_code != 0 {
            return Err(format!("Stata r({}): {}", result.return_code, result.output).into());
        }
        let mut counts = result.output.split_whitespace();
        match (
            counts.next().and_then(|n| n.parse().ok()),
            counts.next().and_then(|n| n.parse().ok()),
            counts.next(),
        ) {
            (Some(observations), Some(variables), None) => Ok((observations, variables)),
            _ => Err(format!("Unexpected Stata output: {}", result.output).into()),
        }
    }

    /// Execute one command or complete block, preserving its SQLite run ID.
    ///
    /// Stata's nonzero return codes are returned as receipts. Bridge and
    /// output errors return an error, with a [RunFailure] after admission.
    pub fn run(
        &mut self,
        code: &str,
        on_output: impl FnMut(RunOutput<'_>) -> io::Result<()>,
    ) -> Result<RunReceipt> {
        self.run_scoped(code, None, on_output)
    }

    /// A batch can be cancelled independently of the session's shutdown handle.
    pub(crate) fn run_scoped(
        &mut self,
        code: &str,
        reservation: Option<(u64, &SubmittedBatch)>,
        on_output: impl FnMut(RunOutput<'_>) -> io::Result<()>,
    ) -> Result<RunReceipt> {
        let submitted_batch = reservation.map(|(_, batch)| batch);
        let batch = submitted_batch.map(|batch| &batch.interrupt);
        self.interrupt.check_cancelled()?;
        if let Some(batch) = batch {
            batch.check_cancelled()?;
        }
        let session = self.session.as_mut().ok_or("Stata run session is closed")?;
        self.history.check_log()?;
        let prepared = output::prepare(code);
        let (run_id, submitted) = {
            let mut active = self.interrupt.0.active.lock().unwrap();
            let mut scoped = batch.map(|handle| handle.0.active.lock().unwrap());
            self.interrupt.check_cancelled()?;
            self.history.begin(
                code,
                prepared.is_ok(),
                reservation.map(|(id, _)| id),
                || {
                    // Admission can wait for SQLite's writer lock.
                    self.interrupt.check_cancelled()?;
                    if let Some(batch) = batch {
                        batch.check_cancelled()?;
                    }
                    let submitted = prepared.and_then(|(command, source)| {
                        let (task, stream) = output::submit(session, command)?;
                        active.task = Some(task.clone());
                        if let Some(scoped) = scoped.as_mut() {
                            scoped.task = Some(task.clone());
                        }
                        Ok((task, stream, source))
                    });
                    // Roll back Pending -> Running if dispatch itself failed.
                    // Direct CLI calls retain their original preparation errors.
                    if reservation.is_some() {
                        submitted.map(Ok)
                    } else {
                        Ok(submitted)
                    }
                },
            )?
        };
        self.history.mirror_command();
        let outcome = submitted.and_then(|(task, stream, source)| {
            output::relay(
                &mut self.history,
                run_id,
                code,
                source.is_some(),
                task,
                stream,
                on_output,
            )
        });
        let mut interrupted =
            std::mem::take(&mut *self.interrupt.0.active.lock().unwrap()).interrupted;
        if let Some(batch) = batch {
            interrupted |= std::mem::take(&mut *batch.0.active.lock().unwrap()).interrupted;
        }
        let failure = |source, receipt, history_saved| -> ExecutionError {
            RunFailure {
                run_id,
                receipt,
                history_saved,
                source,
            }
            .into()
        };
        let output::RelayResult {
            return_code,
            sink_error,
            history_error,
        } = match outcome {
            Ok(completed) => completed,
            Err(error) => {
                let recorded = self.history.append("error", &error.to_string());
                self.history
                    .finish(None, interrupted, Default::default(), submitted_batch)
                    .map_err(|err| failure(err, None, false))?;
                recorded.map_err(|err| failure(err, None, false))?;
                return Err(failure(error, None, true));
            }
        };
        let receipt = RunReceipt {
            run_id,
            status: RunStatus::from_return_code(return_code, interrupted),
            return_code,
        };
        let graphs = session.capture_recent_graphs();
        self.history
            .finish(Some(return_code), interrupted, graphs, submitted_batch)
            .map_err(|err| failure(err, Some(receipt), false))?;
        if let Some(error) = history_error {
            return Err(failure(error, Some(receipt), false));
        }
        if let Some(error) = sink_error {
            return Err(failure(error.into(), Some(receipt), true));
        }
        self.history
            .check_log()
            .map_err(|err| failure(err.into(), Some(receipt), true))?;
        Ok(receipt)
    }

    /// Shut down and reap Stata, close the history, and flush the optional log.
    pub fn shutdown(&mut self) -> Result<()> {
        if let Some(mut session) = self.session.take() {
            let shutdown = session.shutdown();
            let closed = self.history.close();
            shutdown?;
            closed?;
        }
        Ok(())
    }
}

impl Drop for RunSession {
    fn drop(&mut self) {
        if let Some(mut session) = self.session.take() {
            let _ = session.terminate();
            let _ = self.history.close();
        }
    }
}

/// Build a Stata `do` command for a literal file path.
pub fn do_command(path: &Path) -> Result<String> {
    let invalid = || {
        format!(
            "Cannot pass do-file path literally to Stata: {}",
            path.display()
        )
    };
    #[cfg(windows)]
    let literal = crate::runtime::windows_stata_path(path)
        .map(|path| path.replace('\\', "/"))
        .ok_or_else(&invalid)?;
    #[cfg(not(windows))]
    let literal = path.to_str().ok_or_else(&invalid)?;
    if literal.is_empty()
        || literal.contains(['"', '`', '$', '\\'])
        || literal.chars().any(char::is_control)
    {
        return Err(invalid().into());
    }
    Ok(format!("do \"{literal}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_do_paths_keep_spaces_unicode_and_volume_names() {
        for (input, expected) in [
            (r"folder name\数据.do", "do \"folder name/数据.do\""),
            (r"C:\work dir\数据.do", "do \"C:/work dir/数据.do\""),
            (r"\\?\C:\work dir\数据.do", "do \"C:/work dir/数据.do\""),
            (
                r"\\?\UNC\server\share\job.do",
                "do \"//server/share/job.do\"",
            ),
        ] {
            assert_eq!(do_command(Path::new(input)).unwrap(), expected);
        }
    }

    #[test]
    fn do_paths_reject_stata_syntax_and_control_characters() {
        for input in ["", "a\"b.do", "a`b.do", "$name.do", "a\nb.do"] {
            assert!(do_command(Path::new(input)).is_err());
        }
        #[cfg(windows)]
        for input in [
            r"\\?\C:\folder.\job.do",
            r"\\?\C:\data\NUL.do",
            r"\\?\Volume{volume-id}\job.do",
        ] {
            assert!(do_command(Path::new(input)).is_err());
        }
        #[cfg(unix)]
        assert!(do_command(Path::new(r"a\b.do")).is_err());
    }

    #[test]
    fn cancellation_persists_between_commands() {
        let handle = RunInterrupt::default();
        assert!(!handle.interrupt());
        assert!(!handle.is_cancelled());
        handle.clone().cancel();
        assert_eq!(
            handle.check_cancelled().unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }
}
