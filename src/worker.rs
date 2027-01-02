use std::collections::VecDeque;
#[cfg(unix)]
use std::io::Write;
use std::io::{self, BufRead, BufReader};
#[cfg(unix)]
use std::os::fd::{AsRawFd, RawFd};
use std::path::{self, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
#[cfg(unix)]
use std::process::{ChildStdin as WorkerInput, ChildStdout as WorkerOutput};
use std::thread;
use std::time::{Duration, Instant};

mod stdio;
pub use stdio::protocol_streams;

#[cfg(windows)]
mod windows_pipe;
#[cfg(windows)]
use windows_pipe::Pipe as WorkerInput;
#[cfg(windows)]
use windows_pipe::Pipe as WorkerOutput;

use crate::discovery::StataInstallation;
use crate::ipc::{append_frame, decode_frame, end_of_input, write_message};
use crate::protocol::{
    Event, EventKind, MAX_STREAM_BYTES, MAX_STREAM_CHUNKS, PROTOCOL_VERSION, Request, RequestId,
    Response, WorkerMessage,
};

/// Manages an independent Stata worker process and its JSON Lines connection.
pub struct StataWorker {
    child: Child,
    sender: StataWorkerSender,
    receiver: Option<StataWorkerReceiver>,
    ready: Option<Event>,
}

/// The sending half of a worker connection, borrowed through [StataWorker::split_io].
pub struct StataWorkerSender {
    input: Option<WorkerInput>,
    used: bool,
}

/// The receiving half of a worker connection, borrowed through [StataWorker::split_io].
pub struct StataWorkerReceiver {
    output: BufReader<WorkerOutput>,
    partial: Vec<u8>,
    oversized: bool,
    pending: VecDeque<WorkerMessage>,
}

/// Launch settings for a dedicated Stata worker.
#[derive(Debug, Clone)]
pub struct StataWorkerConfig {
    /// Path to the compiled `stata-worker` executable.
    pub executable: PathBuf,
    /// Installation to load. Its native library must be trusted.
    pub installation: StataInstallation,
    /// Initial working directory, inherited from the host when absent.
    ///
    /// Stata commands can change this directory and access other paths.
    pub current_dir: Option<PathBuf>,
}

impl StataWorkerConfig {
    /// Create launch settings with the host's working directory.
    pub fn new(executable: impl Into<PathBuf>, installation: StataInstallation) -> Self {
        Self {
            executable: executable.into(),
            installation,
            current_dir: None,
        }
    }
}

impl StataWorker {
    /// Spawn a new Stata worker with piped stdin and stdout and inherited stderr.
    pub fn spawn(worker_path: &Path) -> io::Result<Self> {
        Self::spawn_command(&mut Command::new(worker_path))
    }

    /// Spawn a worker for a specific installation without changing the host environment.
    ///
    /// Paths are resolved relative to the host before setting the child's directory.
    /// The returned worker may still be initializing.
    pub fn spawn_with_config(config: &StataWorkerConfig) -> io::Result<Self> {
        Self::spawn_configured(config, false)
    }

    pub(crate) fn spawn_journaled(config: &StataWorkerConfig) -> io::Result<Self> {
        Self::spawn_configured(config, true)
    }

    fn spawn_configured(config: &StataWorkerConfig, journal: bool) -> io::Result<Self> {
        let installation = &config.installation;
        let mut command = Command::new(path::absolute(&config.executable)?);
        if journal {
            command.arg("--journal-stream");
            // CLI handles terminal interrupts and forwards to the selected task.
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(
                &mut command,
                windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP,
            );
        }
        command
            .env(
                "STATA_BRIDGE_ENTRY_PATH",
                path::absolute(&installation.entry_path)?,
            )
            .env(
                "STATA_BRIDGE_INSTALL_DIR",
                path::absolute(&installation.install_dir)?,
            )
            .env(
                "STATA_BRIDGE_EXECUTABLE",
                path::absolute(&installation.executable)?,
            )
            .env("STATA_BRIDGE_VERSION", &installation.version)
            .env(
                "STATA_BRIDGE_EDITION",
                format!("{:?}", installation.edition),
            );
        for (key, value) in [
            ("STATA_BRIDGE_LIBRARY", &installation.library),
            ("STATA_BRIDGE_LICENSE", &installation.license),
        ] {
            if let Some(value) = value {
                command.env(key, path::absolute(value)?);
            } else {
                command.env_remove(key);
            }
        }
        if let Some(directory) = &config.current_dir {
            command.current_dir(directory);
        }
        Self::spawn_command(&mut command)
    }

    /// Spawn a configured command as a worker, replacing its stdio settings.
    ///
    /// This allows setting the child's environment and working directory.
    #[cfg(unix)]
    pub fn spawn_command(command: &mut Command) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let input = child.stdin.take().expect("piped worker stdin");
        let output = child.stdout.take().expect("piped worker stdout");
        let worker = Self::from_child(child, input, output);
        // The worker owns the process before pipe setup, so Drop reaps it
        // if either setup step fails.
        set_nonblocking(worker.sender.input.as_ref().expect("piped worker stdin"))?;
        set_nonblocking(
            worker
                .receiver
                .as_ref()
                .expect("piped worker stdout")
                .output
                .get_ref(),
        )?;
        Ok(worker)
    }

    /// Spawn with overlapped host pipes and ordinary child stdin/stdout.
    #[cfg(windows)]
    pub fn spawn_command(command: &mut Command) -> io::Result<Self> {
        let (input, child_input) = windows_pipe::pair(false)?;
        let (output, child_output) = windows_pipe::pair(true)?;
        let child = command
            .stdin(Stdio::from(child_input))
            .stdout(Stdio::from(child_output))
            .stderr(Stdio::inherit())
            .spawn();
        // Command retains its configured handles after spawn. Keeping either
        // peer here would prevent the worker or the host from observing EOF.
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        Ok(Self::from_child(child?, input, output))
    }

    fn from_child(child: Child, input: WorkerInput, output: WorkerOutput) -> Self {
        Self {
            child,
            sender: StataWorkerSender {
                input: Some(input),
                used: false,
            },
            receiver: Some(StataWorkerReceiver {
                output: BufReader::new(output),
                partial: Vec::new(),
                oversized: false,
                pending: VecDeque::new(),
            }),
            ready: None,
        }
    }

    /// Return the worker process ID.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Borrow independent sending and receiving halves for use on scoped threads.
    ///
    /// Keep one receiver per connection. Match responses by request ID, and
    /// use a unique request ID within the connection for each new request.
    pub fn split_io(&mut self) -> (&mut StataWorkerSender, &mut StataWorkerReceiver) {
        (
            &mut self.sender,
            self.receiver.as_mut().expect("attached worker receiver"),
        )
    }

    /// Send a request with a write timeout.
    pub fn send_request(&mut self, request: &Request, timeout: Duration) -> io::Result<()> {
        self.sender.send_request(request, timeout)
    }

    /// Receive the next event or response, or return None on clean EOF.
    pub fn receive_message(&mut self, timeout: Duration) -> io::Result<Option<WorkerMessage>> {
        let message = self.split_io().1.receive_message(timeout)?;
        if let Some(WorkerMessage::Event(
            event @ Event {
                event: EventKind::Ready { .. },
                ..
            },
        )) = &message
        {
            self.record_ready(event)?;
        }
        Ok(message)
    }

    /// Wait for the response to a particular request, preserving other messages.
    /// Drain streaming events with [Self::receive_message] when this reports
    /// that the pending output limit has been reached.
    pub fn receive_response(&mut self, id: RequestId, timeout: Duration) -> io::Result<Response> {
        self.split_io().1.receive_response(id, timeout)
    }

    /// Wait for a Ready event and verify that it identifies this worker.
    ///
    /// Subsequent calls return the validated event already observed.
    pub fn wait_ready(&mut self, timeout: Duration) -> io::Result<Event> {
        if let Some(event) = &self.ready {
            return Ok(event.clone());
        }
        let message = self.split_io().1.receive_matching(timeout, |message| {
            matches!(
                message,
                WorkerMessage::Event(Event {
                    event: EventKind::Ready { .. },
                    ..
                })
            )
        })?;
        let WorkerMessage::Event(event) = message else {
            unreachable!("matched a Ready event");
        };
        self.record_ready(&event)?;
        Ok(event)
    }

    fn record_ready(&mut self, event: &Event) -> io::Result<()> {
        if !matches!(event.event, EventKind::Ready { pid } if pid == self.pid()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Ready event does not identify the spawned worker",
            ));
        }
        self.ready = Some(event.clone());
        Ok(())
    }

    /// Whether the worker advertised a compatible streaming protocol in Ready.
    ///
    /// Call [Self::wait_ready] first.
    pub fn supports_streaming(&self) -> bool {
        self.ready
            .as_ref()
            .and_then(|event| event.streaming_protocol_version)
            == Some(crate::protocol::STREAMING_PROTOCOL_VERSION)
    }

    pub(crate) fn can_attach_session(&self) -> bool {
        !self.sender.used && self.sender.input.is_some()
    }

    pub(crate) fn take_io(&mut self) -> io::Result<(StataWorkerSender, StataWorkerReceiver)> {
        let receiver = self
            .receiver
            .take()
            .ok_or_else(|| io::Error::other("worker receiver already detached"))?;
        let sender = StataWorkerSender {
            input: self.sender.input.take(),
            used: self.sender.used,
        };
        Ok((sender, receiver))
    }

    /// Close the request pipe, signaling EOF to the worker.
    pub fn close_input(&mut self) {
        self.sender.input.take();
    }

    /// Close the request pipe and wait for the worker process to exit.
    ///
    /// Read any outstanding responses first so the child can finish writing.
    /// Use [Self::wait_timeout] when process exit needs a deadline.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.close_input();
        self.child.wait()
    }

    /// Close the request pipe and wait up to the given timeout for process exit.
    ///
    /// A timeout leaves the process available for a later wait or termination.
    pub fn wait_timeout(&mut self, timeout: Duration) -> io::Result<ExitStatus> {
        self.close_input();
        let deadline = Deadline::new(timeout);
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            thread::sleep(deadline.remaining()?.min(Duration::from_millis(10)));
        }
    }

    /// Force the worker to exit and reap the child process.
    ///
    /// Returns the existing exit status if the worker has already exited.
    /// Forced termination discards the worker's in-memory Stata state.
    pub fn terminate(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.child.try_wait()? {
            self.close_input();
            return Ok(status);
        }
        if let Err(error) = self.child.kill() {
            // The worker may have exited between try_wait and kill.
            let status = self.child.try_wait()?.ok_or(error)?;
            self.close_input();
            return Ok(status);
        }
        self.wait()
    }
}

impl Drop for StataWorker {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

impl StataWorkerSender {
    pub(crate) fn close(&mut self) {
        self.input.take();
    }

    /// Send a JSON Lines request, returning TimedOut if the pipe stalls.
    ///
    /// A partial write or a write with uncertain completion closes stdin to
    /// avoid sending another request on the same line. A timeout before the
    /// first I/O attempt leaves it open.
    /// A write failure does not establish whether the worker acted on a request.
    pub fn send_request(&mut self, request: &Request, timeout: Duration) -> io::Result<()> {
        if request.version != PROTOCOL_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported request protocol version",
            ));
        }
        let pipe = self
            .input
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "worker stdin is closed"))?;
        self.used = true;
        let mut writer = TimedWriter {
            pipe,
            deadline: Deadline::new(timeout),
            started: false,
        };
        let result = write_message(&mut writer, request);
        if let Err(error) = &result
            && (writer.started || error.kind() != io::ErrorKind::TimedOut)
        {
            self.input.take();
        }
        result
    }
}

impl StataWorkerReceiver {
    /// Receive the next event or response, or return None on clean EOF.
    ///
    /// A timeout preserves partially read input for the next call.
    pub fn receive_message(&mut self, timeout: Duration) -> io::Result<Option<WorkerMessage>> {
        if let Some(message) = self.pending.pop_front() {
            return Ok(Some(message));
        }
        self.read_message(&Deadline::new(timeout))
    }

    /// Wait for the response to a request, leaving other responses and events
    /// available for later calls. EOF before the response is an error.
    /// Use [Self::receive_message] to drain output if the pending stream limit
    /// is reached, then retry waiting for the response.
    pub fn receive_response(&mut self, id: RequestId, timeout: Duration) -> io::Result<Response> {
        let message = self.receive_matching(
            timeout,
            |message| matches!(message, WorkerMessage::Response(response) if response.id == id),
        )?;
        let WorkerMessage::Response(response) = message else {
            unreachable!("matched a response");
        };
        Ok(response)
    }

    fn receive_matching(
        &mut self,
        timeout: Duration,
        matches: impl Fn(&WorkerMessage) -> bool,
    ) -> io::Result<WorkerMessage> {
        if let Some(index) = self.pending.iter().position(&matches) {
            return Ok(self.pending.remove(index).expect("pending message index"));
        }
        let (mut output_bytes, mut output_chunks) =
            self.pending
                .iter()
                .fold((0, 0), |(bytes, count), message| match message {
                    WorkerMessage::Event(Event {
                        event: EventKind::OutputChunk(chunk),
                        ..
                    }) => (bytes + chunk.output.len(), count + 1),
                    _ => (bytes, count),
                });
        let mut graph_bytes: usize = self
            .pending
            .iter()
            .filter_map(|message| match message {
                WorkerMessage::Event(Event {
                    event: EventKind::GraphChunk { base64, .. },
                    ..
                }) => Some(base64.len()),
                _ => None,
            })
            .sum();
        // One maximum-sized transfer plus per-chunk Base64 padding.
        let graph_budget = crate::graphics::MAX_GRAPH_BYTES
            .div_ceil(crate::protocol::GRAPH_CHUNK_BYTES)
            * crate::protocol::GRAPH_CHUNK_BYTES.div_ceil(3)
            * 4;
        let deadline = Deadline::new(timeout);
        loop {
            if output_bytes > MAX_STREAM_BYTES || output_chunks > MAX_STREAM_CHUNKS {
                return Err(io::Error::other("pending streaming output limit reached"));
            }
            if graph_bytes > graph_budget {
                return Err(io::Error::other("pending graphics output limit reached"));
            }
            let message = self.read_message(&deadline)?.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "worker exited or closed stdout",
                )
            })?;
            if matches(&message) {
                return Ok(message);
            }
            if let WorkerMessage::Event(Event {
                event: EventKind::OutputChunk(chunk),
                ..
            }) = &message
            {
                output_bytes += chunk.output.len();
                output_chunks += 1;
            }
            if let WorkerMessage::Event(Event {
                event: EventKind::GraphChunk { base64, .. },
                ..
            }) = &message
            {
                graph_bytes = graph_bytes.saturating_add(base64.len());
            }
            self.pending.push_back(message);
            deadline.remaining()?;
        }
    }

    fn read_message(&mut self, deadline: &Deadline) -> io::Result<Option<WorkerMessage>> {
        if self.oversized {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "worker connection exceeded the IPC frame limit",
            ));
        }
        #[cfg(unix)]
        let fd = self.output.get_ref().as_raw_fd();
        #[cfg(windows)]
        {
            self.output.get_mut().deadline = *deadline;
        }
        loop {
            let data = match self.output.fill_buf() {
                Ok(data) => data,
                #[cfg(unix)]
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    deadline.poll(fd, libc::POLLIN)?;
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    deadline.remaining()?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            if data.is_empty() {
                let result = end_of_input(&self.partial);
                self.partial.clear();
                return result;
            }
            let (count, complete) = match append_frame(&mut self.partial, data) {
                Ok(frame) => frame,
                Err(error) => {
                    self.partial = Vec::new();
                    self.oversized = true;
                    return Err(error);
                }
            };
            self.output.consume(count);
            if complete {
                let result = decode_frame(&self.partial);
                self.partial.clear();
                let message = result?;
                let version = match &message {
                    WorkerMessage::Event(event) => event.version,
                    WorkerMessage::Response(response) => response.version,
                };
                if version != PROTOCOL_VERSION {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unsupported worker protocol version {version}"),
                    ));
                }
                return Ok(Some(message));
            }
            deadline.remaining()?;
        }
    }
}

#[doc(hidden)]
#[cfg(unix)]
pub fn set_nonblocking(pipe: &impl AsRawFd) -> io::Result<()> {
    let fd = pipe.as_raw_fd();
    // Only the parent's end of each pipe is configured here.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[doc(hidden)]
#[cfg(windows)]
pub fn set_nonblocking(pipe: &std::fs::File) -> io::Result<()> {
    windows_pipe::prepare_child_output(pipe)
}

#[derive(Clone, Copy)]
struct Deadline {
    start: Instant,
    timeout: Duration,
}

impl Deadline {
    fn new(timeout: Duration) -> Self {
        Self {
            start: Instant::now(),
            timeout,
        }
    }

    fn remaining(&self) -> io::Result<Duration> {
        let remaining = self.timeout.saturating_sub(self.start.elapsed());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "worker operation timed out",
            ));
        }
        Ok(remaining)
    }

    #[cfg(unix)]
    fn poll(&self, fd: RawFd, events: libc::c_short) -> io::Result<()> {
        let mut descriptor = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        loop {
            let millis = self.remaining()?.as_millis().clamp(1, i32::MAX as u128) as i32;
            match unsafe { libc::poll(&mut descriptor, 1, millis) } {
                n if n > 0 => return Ok(()),
                0 => continue,
                _ => {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
            }
        }
    }
}

/// Write a worker message to an already configured nonblocking pipe.
#[doc(hidden)]
#[cfg(unix)]
pub fn write_worker_message(
    pipe: &mut (impl Write + AsRawFd),
    message: &WorkerMessage,
    timeout: Duration,
) -> io::Result<()> {
    write_message(
        &mut TimedWriter {
            pipe,
            deadline: Deadline::new(timeout),
            started: false,
        },
        message,
    )
}

/// Write on the worker's detached copy of its original stdout.
#[doc(hidden)]
#[cfg(windows)]
pub fn write_worker_message(
    pipe: &mut std::fs::File,
    message: &WorkerMessage,
    timeout: Duration,
) -> io::Result<()> {
    write_message(
        &mut TimedWriter {
            pipe,
            deadline: Deadline::new(timeout),
            started: false,
        },
        message,
    )
}

struct TimedWriter<'a, W> {
    pipe: &'a mut W,
    deadline: Deadline,
    started: bool,
}

#[cfg(unix)]
impl<W: Write + AsRawFd> Write for TimedWriter<'_, W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        loop {
            self.deadline.remaining()?;
            match self.pipe.write(data) {
                Ok(written) => {
                    self.started |= written > 0;
                    return Ok(written);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.deadline.poll(self.pipe.as_raw_fd(), libc::POLLOUT)?;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.pipe.flush()
    }
}
