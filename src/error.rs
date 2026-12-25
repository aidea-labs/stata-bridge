//! Errors reported by the Stata Session SDK.

use std::{error::Error, fmt, io, sync::Arc};

/// An SDK, worker, or transport failure.
///
/// Stata command return codes are reported in
/// [`StataResult`](crate::runtime::StataResult), including nonzero codes.
#[derive(Debug, Clone)]
pub enum StataError {
    /// The worker process could not be spawned or its pipes could not be configured.
    WorkerStart(Arc<io::Error>),
    /// The worker exited or could not be adopted during initialization.
    Initialization(Arc<io::Error>),
    /// Reading from or writing to the worker failed.
    Communication(Arc<io::Error>),
    /// The worker sent an invalid or incompatible protocol message.
    Protocol(String),
    /// The operation exceeded its deadline.
    Timeout(&'static str),
    /// A graph could not be saved to the caller's destination.
    GraphFile(Arc<io::Error>),
    /// The session already has a runtime operation in progress.
    Busy,
    /// The worker exited or closed its connection unexpectedly.
    WorkerExited,
    /// The session has been closed explicitly.
    Closed,
    /// An interrupt was requested for a task whose result is already available.
    TaskFinished,
    /// The worker rejected a request. The code and message come from the worker.
    WorkerRejected {
        /// Machine-readable protocol error code.
        code: String,
        /// Human-readable description.
        message: String,
    },
}

impl StataError {
    pub(crate) fn transport(error: io::Error, operation: &'static str) -> Self {
        match error.kind() {
            io::ErrorKind::TimedOut => Self::Timeout(operation),
            io::ErrorKind::InvalidData => Self::Protocol(error.to_string()),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe => Self::WorkerExited,
            _ => Self::Communication(error.into()),
        }
    }
}

impl fmt::Display for StataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WorkerStart(error) => write!(f, "could not start Stata worker: {error}"),
            Self::Initialization(error) => write!(f, "could not initialize Stata session: {error}"),
            Self::Communication(error) => write!(f, "Stata worker communication failed: {error}"),
            Self::Protocol(message) => write!(f, "Stata protocol error: {message}"),
            Self::Timeout(operation) => write!(f, "timed out while {operation}"),
            Self::GraphFile(error) => write!(f, "could not save Stata graph: {error}"),
            Self::Busy => f.write_str("a Stata task is already running"),
            Self::WorkerExited => {
                f.write_str("Stata worker exited or closed its connection unexpectedly")
            }
            Self::Closed => f.write_str("Stata session is closed"),
            Self::TaskFinished => f.write_str("Stata task has already finished"),
            Self::WorkerRejected { code, message } => {
                write!(f, "Stata worker rejected request ({code}): {message}")
            }
        }
    }
}

impl Error for StataError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::WorkerStart(error)
            | Self::Initialization(error)
            | Self::Communication(error)
            | Self::GraphFile(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}
