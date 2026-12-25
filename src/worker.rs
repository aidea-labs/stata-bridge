use std::io;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};

/// Manages an independent Stata worker process.
pub struct StataWorker {
    /// Handle to the child process.
    child: Child,
}

impl StataWorker {
    /// Spawn a new Stata worker process.
    pub fn spawn(worker_path: &Path) -> io::Result<Self> {
        let child = Command::new(worker_path).spawn()?;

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

    /// Force the worker to exit and reap the child process.
    ///
    /// Returns the existing exit status if the worker has already exited.
    /// Forced termination discards the worker's in-memory Stata state.
    pub fn terminate(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.child.try_wait()? {
            return Ok(status);
        }
        if let Err(error) = self.child.kill() {
            // The worker may have exited between try_wait and kill.
            return self.child.try_wait()?.ok_or(error);
        }
        self.child.wait()
    }
}

impl Drop for StataWorker {
    fn drop(&mut self) {
        // Terminate and reap the worker process.
        let _ = self.terminate();
    }
}
