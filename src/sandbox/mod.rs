//! Optional operating-system isolation for a dedicated Stata worker.

use std::io;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::ipc::write_message;
use crate::worker::StataWorkerConfig;

#[cfg(target_os = "macos")]
mod macos;
mod policy;

pub use policy::{SandboxPolicy, SandboxPolicyBuilder, SandboxResourceLimits};

/// Launch settings for a worker that must start under an OS sandbox.
#[derive(Clone, Debug)]
pub struct SandboxedWorkerConfig {
    pub(crate) worker: StataWorkerConfig,
    pub(crate) policy: SandboxPolicy,
}

const SANDBOX_BOOTSTRAP_ARG: &str = "--sandbox-bootstrap";
const BOOTSTRAP_ENV: &str = "STATA_BRIDGE_SANDBOX_BOOTSTRAP";

#[doc(hidden)] // Shared with the bundled worker binary, outside the request protocol.
#[derive(Serialize, Deserialize)]
#[serde(tag = "sandbox_startup", rename_all = "snake_case")]
pub enum SandboxStartup {
    Applied,
    Failed { message: String, unsupported: bool },
}

impl SandboxStartup {
    pub(crate) fn into_result(self) -> io::Result<()> {
        match self {
            Self::Applied => Ok(()),
            Self::Failed {
                message,
                unsupported: true,
            } => Err(io::Error::new(io::ErrorKind::Unsupported, message)),
            Self::Failed {
                message,
                unsupported: false,
            } => Err(io::Error::other(message)),
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use macos::WorkerTemp;

#[cfg(not(target_os = "macos"))]
pub(crate) struct WorkerTemp;

pub(crate) fn prepare(
    command: &mut Command,
    config: &SandboxedWorkerConfig,
) -> io::Result<WorkerTemp> {
    #[cfg(target_os = "macos")]
    {
        macos::prepare(command, config)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (command, config);
        Err(unsupported("this operating system"))
    }
}

fn unsupported(feature: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("Stata sandbox does not support {feature}"),
    )
}

/// Apply the requested isolation before initializing the bundled worker.
/// Returns whether the worker is sandboxed.
///
/// # Safety
/// Call only in the single-threaded startup of the dedicated worker process.
/// This may close inherited file descriptors and permanently restrict the
/// calling process.
#[doc(hidden)]
pub unsafe fn enter_worker_sandbox() -> io::Result<bool> {
    if std::env::args_os().nth(1).as_deref() != Some(SANDBOX_BOOTSTRAP_ARG.as_ref()) {
        return Ok(false);
    }
    let settings = std::env::var_os(BOOTSTRAP_ENV).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "missing required worker sandbox settings",
        )
    })?;
    // No worker thread or native runtime has started yet.
    unsafe { std::env::remove_var(BOOTSTRAP_ENV) };
    #[cfg(target_os = "macos")]
    let result = macos::enter(settings.as_encoded_bytes());
    #[cfg(not(target_os = "macos"))]
    let result = {
        let _ = settings;
        Err(unsupported("this operating system"))
    };
    let startup = match &result {
        Ok(()) => SandboxStartup::Applied,
        Err(error) => SandboxStartup::Failed {
            message: error.to_string(),
            unsupported: error.kind() == io::ErrorKind::Unsupported,
        },
    };
    write_message(&mut io::stdout().lock(), &startup)?;
    result.map(|()| true)
}
