use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::io;

/// Manages an independent Stata worker process.
pub struct StataWorker {
    /// Handle to the child process.
    child: Child,
}

impl StataWorker {
    /// Spawn a new Stata worker process.
    pub fn spawn(worker_path: &Path) -> io::Result<Self> {
        let child = Command::new(worker_path)
            .spawn()?;

        Ok(Self { child })
    }

    /// Return the worker process ID.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Wait for the worker process to exit.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait()
    }
}
