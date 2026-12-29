//! Numbered Stata execution with SQLite history and optional text logs.

mod history;
mod input;
mod log;
mod output;

use crate::{StataSession, StataSessionConfig, StataTask, StataWorkerConfig};
use chrono::Local;
use history::History;
use std::{
    env,
    error::Error,
    fmt, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub use input::{collect_block, read_codeblock};

/// An error from the worker, history database, log, or a caller's output sink.
pub type ExecutionError = Box<dyn Error + Send + Sync>;
type Result<T> = std::result::Result<T, ExecutionError>;

/// A command admitted to history that failed at the execution or storage layer.
#[derive(Debug)]
pub struct RunFailure {
    pub run_id: u64,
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

/// A handle that can interrupt the active command from another thread.
#[derive(Clone, Default)]
pub struct RunInterrupt(Arc<Mutex<Active>>);

impl RunInterrupt {
    /// Request a Stata break if a command is active.
    ///
    /// Returns false when there is no active command or Stata rejects the request.
    pub fn interrupt(&self) -> bool {
        let mut active = self.0.lock().unwrap();
        if let Some(task) = &active.task
            && task.interrupt().is_ok()
        {
            active.interrupted = true;
            true
        } else {
            false
        }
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
}

/// A private Stata worker with durable, independently numbered executions.
pub struct RunSession {
    session: Option<StataSession>,
    history: History,
    interrupt: RunInterrupt,
}

impl RunSession {
    /// Start a worker and record its initialization in the configured history.
    pub fn spawn(config: &StataWorkerConfig, options: RunOptions) -> Result<Self> {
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
        let session = StataSession::spawn_journaled(&config, options.session_config)?;
        history.start(
            &config.installation,
            session.pid().ok_or("No worker PID")?,
            started.timestamp_micros(),
            &workspace,
        )?;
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

    /// Obtain a handle for interrupting this session's active command.
    pub fn interrupt_handle(&self) -> RunInterrupt {
        self.interrupt.clone()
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
        let session = self.session.as_mut().ok_or("Stata run session is closed")?;
        self.history.check_log()?;
        let run_id = self.history.begin(code)?;
        let outcome = output::execute(
            session,
            &mut self.history,
            &self.interrupt.0,
            run_id,
            code,
            on_output,
        );
        let interrupted = std::mem::take(&mut *self.interrupt.0.lock().unwrap()).interrupted;
        let finish = || -> Result<RunReceipt> {
            match outcome {
                Ok(return_code) => {
                    let status = self.history.finish(Some(return_code), interrupted)?;
                    self.history.check_log()?;
                    Ok(RunReceipt {
                        run_id,
                        status,
                        return_code,
                    })
                }
                Err(err) => {
                    let recorded = self.history.append("error", &err.to_string());
                    self.history.finish(None, interrupted)?;
                    recorded?;
                    Err(err)
                }
            }
        };
        finish().map_err(|source| RunFailure { run_id, source }.into())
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
    let literal = path
        .to_str()
        .filter(|value| {
            !value.is_empty()
                && !value.contains(['"', '`', '$', '\\'])
                && !value.chars().any(char::is_control)
        })
        .ok_or_else(|| {
            format!(
                "Cannot pass do-file path literally to Stata: {}",
                path.display()
            )
        })?;
    Ok(format!("do \"{literal}\""))
}
