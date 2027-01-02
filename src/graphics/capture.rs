use super::GraphFailure;

#[cfg(any(unix, test))]
use std::io;
#[cfg(unix)]
use std::{
    fs::File,
    io::Read,
    os::fd::{AsRawFd, FromRawFd, RawFd},
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

#[cfg(windows)]
pub(super) fn capture(
    _limit: usize,
    _produce: impl FnOnce(&str) -> Result<String, GraphFailure>,
) -> Result<Vec<u8>, GraphFailure> {
    Err(GraphFailure::new(
        "graphics_unsupported",
        "native graph capture is unverified on Windows",
    ))
}

#[cfg(any(unix, test))]
struct CaptureBytes {
    bytes: Vec<u8>,
    limit: usize,
    oversized: bool,
}

#[cfg(any(unix, test))]
impl CaptureBytes {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            oversized: false,
        }
    }

    fn push(&mut self, block: &[u8]) {
        self.oversized |= block.len() > self.limit - self.bytes.len();
        if !self.oversized {
            self.bytes.extend_from_slice(block);
        }
    }

    fn finish(self) -> io::Result<Vec<u8>> {
        if self.oversized {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        Ok(self.bytes)
    }
}

#[cfg(unix)]
pub(super) fn capture(
    limit: usize,
    produce: impl FnOnce(&str) -> Result<String, GraphFailure>,
) -> Result<Vec<u8>, GraphFailure> {
    let pipe_error = |error: io::Error| GraphFailure::new("graph_pipe_error", error.to_string());
    let mut descriptors = [0; 2];
    if unsafe { libc::pipe(descriptors.as_mut_ptr()) } != 0 {
        return Err(pipe_error(io::Error::last_os_error()));
    }
    // Both descriptors are owned, including on configuration or command failure.
    let [read, write] = descriptors.map(|fd| unsafe { File::from_raw_fd(fd) });
    for fd in descriptors {
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
            return Err(pipe_error(io::Error::last_os_error()));
        }
    }
    crate::worker::set_nonblocking(&read).map_err(pipe_error)?;
    let stopped = AtomicBool::new(false);
    thread::scope(|scope| {
        let stopped = &stopped;
        let reader = thread::Builder::new()
            .name("stata-graph-pipe".into())
            .spawn_scoped(scope, move || drain(read, limit, stopped))
            .map_err(pipe_error)?;
        // A dotted path prevents graph save from appending a .gph suffix.
        let result = produce(&format!("/dev/fd/./{}", write.as_raw_fd()));
        drop(write);
        stopped.store(true, Ordering::Release);
        let bytes = reader
            .join()
            .map_err(|_| GraphFailure::new("graph_pipe_error", "Graph pipe reader failed"))?;
        result?;
        bytes.map_err(|error| {
            if error.kind() == io::ErrorKind::FileTooLarge {
                GraphFailure::new(
                    "graph_too_large",
                    format!("Graph output exceeds {limit} bytes"),
                )
            } else {
                pipe_error(error)
            }
        })
    })
}

#[cfg(unix)]
fn drain(mut reader: File, limit: usize, stopped: &AtomicBool) -> io::Result<Vec<u8>> {
    let mut bytes = CaptureBytes::new(limit);
    let mut finished = false;
    let mut buffer = [0; 32 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                // Keep draining an oversized payload so Stata can finish writing.
                bytes.push(&buffer[..read]);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if finished {
                    // The producer has returned and released its descriptor.
                    // A duplicate writer must not keep the operation busy.
                    return Err(io::Error::other("Stata left the graph pipe open"));
                }
                // Read again after observing completion, since the last write
                // can land between a nonblocking read and the completion flag.
                finished = stopped.load(Ordering::Acquire);
                if !finished {
                    wait_readable(reader.as_raw_fd())?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    bytes.finish()
}

#[cfg(unix)]
fn wait_readable(fd: RawFd) -> io::Result<()> {
    let mut poll = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    if unsafe { libc::poll(&mut poll, 1, 50) } < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_limit_is_exact_and_stays_exceeded_across_chunks() {
        let mut exact = CaptureBytes::new(4);
        exact.push(&[0, 255]);
        exact.push(&[1, 2]);
        assert_eq!(exact.finish().unwrap(), [0, 255, 1, 2]);

        let mut oversized = CaptureBytes::new(4);
        oversized.push(&[0, 1, 2]);
        oversized.push(&[3, 4]);
        oversized.push(&[5]);
        assert_eq!(oversized.bytes, [0, 1, 2]);
        assert_eq!(
            oversized.finish().unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
    }

    #[cfg(unix)]
    #[test]
    fn capture_drains_the_pipe_after_the_limit_and_preserves_producer_errors() {
        let error = capture(8, |path| {
            std::fs::write(path, [0; 256 * 1024]).unwrap();
            Ok(String::new())
        })
        .unwrap_err();
        assert_eq!(error.code, "graph_too_large");

        let error =
            capture(8, |_| Err(GraphFailure::new("producer_failed", "fixture"))).unwrap_err();
        assert_eq!(error.code, "producer_failed");

        assert_eq!(
            capture(8, |path| {
                std::fs::write(path, [1, 2, 3]).unwrap();
                Ok(String::new())
            })
            .unwrap_or_else(|error| panic!("{}", error.message)),
            [1, 2, 3]
        );
    }

    #[cfg(windows)]
    #[test]
    fn unverified_windows_capture_does_not_run_the_producer() {
        let error =
            capture(8, |_| panic!("must not run an unverified native command")).unwrap_err();
        assert_eq!(error.code, "graphics_unsupported");
    }
}
