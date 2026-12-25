//! High-level Rust API for a persistent Stata session.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::error::StataError;
use crate::protocol::{
    EventKind, PROTOCOL_VERSION, Request, RequestId, RequestMethod, ResponseResult, TaskId,
    WorkerMessage,
};
use crate::runtime::StataResult;
use crate::worker::{StataWorker, StataWorkerConfig, StataWorkerReceiver, StataWorkerSender};

const READER_INTERVAL: Duration = Duration::from_millis(50);

type Completion<T> = Arc<OnceLock<Result<T, StataError>>>;

/// Time limits for a Stata session.
#[derive(Debug, Clone, Copy)]
pub struct StataSessionConfig {
    /// Time to wait for the worker's Ready event.
    pub initialization_timeout: Duration,
    /// Default limit for a request write, task wait, or interrupt exchange.
    pub request_timeout: Duration,
    /// Total time for the shutdown request, reply, and process exit.
    pub shutdown_timeout: Duration,
}

impl Default for StataSessionConfig {
    fn default() -> Self {
        Self {
            initialization_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(60),
            shutdown_timeout: Duration::from_secs(5),
        }
    }
}

/// Owns a worker process and its persistent Stata state.
///
/// Commands run one at a time. The worker is forcefully terminated and reaped
/// on drop. Use [Self::shutdown] to let Stata finish and close normally.
///
/// ```no_run
/// use stata_bridge::{StataError, StataSession};
/// use stata_bridge::worker::StataWorker;
///
/// fn run(worker: StataWorker) -> Result<(), StataError> {
///     let mut session = StataSession::new(worker)?;
///     let result = session.execute("display 1+1")?;
///     println!("{}", result.output);
///     session.shutdown()
/// }
/// ```
pub struct StataSession {
    worker: Option<StataWorker>,
    reader: Option<JoinHandle<()>>,
    shared: Arc<Shared>,
    config: StataSessionConfig,
    last_task: Option<StataTask>,
}

/// A handle to one submitted Stata command.
///
/// Clones share the same result and may wait or interrupt on different
/// threads. Dropping any or all handles does not cancel the command. The
/// session keeps draining its result and stays busy until execution finishes.
///
/// ```no_run
/// # use stata_bridge::{StataError, StataSession, StataResult};
/// fn start_and_wait(session: &mut StataSession) -> Result<StataResult, StataError> {
///     let task = session.execute_async("do analysis.do")?;
///     // A different thread may call task.interrupt() while this waits.
///     task.wait()
/// }
/// ```
#[derive(Clone)]
pub struct StataTask {
    id: TaskId,
    result: Completion<StataResult>,
    shared: Arc<Shared>,
    request_timeout: Duration,
}

struct ActiveTask {
    id: TaskId,
    result: Completion<StataResult>,
    started: bool,
}

struct PendingControl {
    kind: ControlKind,
    reply: Completion<()>,
}

#[derive(Clone, Copy)]
enum ControlKind {
    Interrupt(TaskId),
    Shutdown,
}

struct State {
    sender: StataWorkerSender,
    next_id: RequestId,
    active: Option<ActiveTask>,
    controls: HashMap<RequestId, PendingControl>,
    closing: bool,
    drained: bool,
    failure: Option<StataError>,
}

// Serialize request writes and registration with response dispatch so a
// fast reply cannot arrive before its task or control request is recorded.
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl StataSession {
    /// Adopt a fresh worker with default timeouts.
    ///
    /// A worker that already returned Ready through [StataWorker::wait_ready]
    /// may also be adopted. Do not send raw requests before transferring
    /// ownership. The worker is reaped if adoption fails.
    pub fn new(worker: StataWorker) -> Result<Self, StataError> {
        Self::with_config(worker, StataSessionConfig::default())
    }

    /// Adopt a worker with custom timeouts, following [Self::new]'s ownership rules.
    pub fn with_config(
        mut worker: StataWorker,
        config: StataSessionConfig,
    ) -> Result<Self, StataError> {
        if !worker.can_attach_session() {
            return Err(StataError::Initialization(
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected an unused worker connection",
                )
                .into(),
            ));
        }
        worker
            .wait_ready(config.initialization_timeout)
            .map_err(|error| match error.kind() {
                io::ErrorKind::InvalidData | io::ErrorKind::TimedOut => {
                    StataError::transport(error, "waiting for Stata initialization")
                }
                _ => StataError::Initialization(error.into()),
            })?;
        let (sender, receiver) = worker
            .take_io()
            .map_err(|error| StataError::Initialization(error.into()))?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                sender,
                next_id: 1,
                active: None,
                controls: HashMap::new(),
                closing: false,
                drained: false,
                failure: None,
            }),
            changed: Condvar::new(),
        });
        let reader_shared = Arc::clone(&shared);
        let reader = thread::Builder::new()
            .name("stata-session-reader".into())
            .spawn(move || read_messages(receiver, &reader_shared))
            .map_err(|error| StataError::Initialization(error.into()))?;
        Ok(Self {
            worker: Some(worker),
            reader: Some(reader),
            shared,
            config,
            last_task: None,
        })
    }

    /// Launch and initialize a worker with the given installation and settings.
    pub fn spawn(
        worker: &StataWorkerConfig,
        config: StataSessionConfig,
    ) -> Result<Self, StataError> {
        let worker = StataWorker::spawn_with_config(worker)
            .map_err(|error| StataError::WorkerStart(error.into()))?;
        Self::with_config(worker, config)
    }

    /// Return the owned worker's process ID, if the session still owns it.
    pub fn pid(&self) -> Option<u32> {
        self.worker.as_ref().map(StataWorker::pid)
    }

    /// Submit a command and wait for its result.
    ///
    /// A nonzero Stata return code is returned as a result. On a result wait
    /// timeout, [Self::last_task] returns the handle for another wait or interrupt.
    pub fn execute(&mut self, command: impl Into<String>) -> Result<StataResult, StataError> {
        self.execute_async(command)?.wait()
    }

    /// Submit a command and return without waiting for execution to finish.
    ///
    /// Returns [StataError::Busy] while another command is running. A write
    /// failure during submission closes the connection because the worker may
    /// have received a partial request.
    pub fn execute_async(&mut self, command: impl Into<String>) -> Result<StataTask, StataError> {
        if self.worker.is_none() {
            return Err(StataError::Closed);
        }
        let command = command.into();
        let mut state = self.shared.lock();
        state.ensure_open()?;
        if state.active.is_some() {
            return Err(StataError::Busy);
        }
        let id = state.allocate_id()?;
        let task = StataTask {
            id,
            result: Arc::new(OnceLock::new()),
            shared: Arc::clone(&self.shared),
            request_timeout: self.config.request_timeout,
        };
        self.shared.send(
            &mut state,
            id,
            RequestMethod::Execute {
                task_id: id,
                command,
            },
            self.config.request_timeout,
        )?;
        state.active = Some(ActiveTask {
            id,
            result: Arc::clone(&task.result),
            started: false,
        });
        self.last_task = Some(task.clone());
        Ok(task)
    }

    /// Retrieve the most recently submitted task, even after it finishes.
    pub fn last_task(&self) -> Option<StataTask> {
        self.last_task.clone()
    }

    /// Shut down and reap the worker, allowing any admitted task to finish.
    ///
    /// If normal shutdown fails or exceeds its timeout, the worker is forcibly
    /// terminated and the original shutdown error is returned.
    pub fn shutdown(&mut self) -> Result<(), StataError> {
        if self.worker.is_none() {
            return Ok(());
        }
        let start = Instant::now();
        let timeout = self.config.shutdown_timeout;
        let result = self.request_shutdown(start, timeout).and_then(|()| {
            self.shared.lock().sender.close();
            let worker = self.worker.as_mut().ok_or(StataError::Closed)?;
            let status = worker
                .wait_timeout(remaining(start, timeout))
                .map_err(|error| StataError::transport(error, "waiting for Stata shutdown"))?;
            if !status.success() {
                return Err(StataError::WorkerExited);
            }
            // Drain any final execution message before closing task handles.
            self.shared
                .wait(start, timeout, "draining Stata shutdown", |state| {
                    if let Some(error) = &state.failure {
                        Some(Err(error.clone()))
                    } else if state.drained {
                        Some(Ok(()))
                    } else {
                        None
                    }
                })
        });
        let cleanup = self.terminate();
        result.and(cleanup)
    }

    /// Forcefully terminate and reap the worker, discarding its in-memory state.
    ///
    /// Outstanding task handles are woken with [StataError::Closed].
    pub fn terminate(&mut self) -> Result<(), StataError> {
        self.shared
            .finish(&mut self.shared.lock(), StataError::Closed);
        let result = self.worker.take().map_or(Ok(()), |mut worker| {
            worker
                .terminate()
                .map(|_| ())
                .map_err(|error| StataError::transport(error, "terminating Stata worker"))
        });
        if let Some(reader) = self.reader.take() {
            let joined = reader.join().map_err(|_| {
                StataError::Communication(io::Error::other("Stata session reader stopped").into())
            });
            return result.and(joined);
        }
        result
    }

    fn request_shutdown(&self, start: Instant, timeout: Duration) -> Result<(), StataError> {
        let reply = {
            let mut state = self.shared.lock();
            state.ensure_open()?;
            state.closing = true;
            self.shared.send_control(
                &mut state,
                ControlKind::Shutdown,
                remaining(start, timeout),
            )?
        };
        self.shared
            .wait_for_reply(reply, start, timeout, "requesting Stata shutdown")
    }
}

impl Drop for StataSession {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

impl StataTask {
    /// Return the task's identifier within its session.
    pub fn id(&self) -> TaskId {
        self.id
    }

    /// Wait for the command result using the session's request timeout.
    pub fn wait(&self) -> Result<StataResult, StataError> {
        self.wait_timeout(self.request_timeout)
    }

    /// Wait for the command result up to `timeout`.
    ///
    /// A timeout leaves the task running. It can be waited on or interrupted
    /// later. Once available, the same result is returned to every waiter.
    pub fn wait_timeout(&self, timeout: Duration) -> Result<StataResult, StataError> {
        self.shared.wait(
            Instant::now(),
            timeout,
            "waiting for Stata execution",
            |_| self.result.get().cloned(),
        )
    }

    /// Request a soft break for this task, waiting for it to start if needed.
    ///
    /// Success means the worker issued the break request. Use [Self::wait]
    /// to determine the command's outcome. A timeout does not cancel the
    /// command or establish whether the worker issued the break request.
    pub fn interrupt(&self) -> Result<(), StataError> {
        let start = Instant::now();
        let timeout = self.request_timeout;
        let reply = self
            .shared
            .wait(start, timeout, "waiting to interrupt Stata", |state| {
                if let Err(error) = state.ensure_open() {
                    return Some(Err(error));
                }
                match &state.active {
                    Some(active) if active.id == self.id && active.started => {
                        Some(self.shared.send_control(
                            state,
                            ControlKind::Interrupt(self.id),
                            remaining(start, timeout),
                        ))
                    }
                    Some(active) if active.id == self.id => None,
                    _ => Some(Err(StataError::TaskFinished)),
                }
            })?;
        self.shared
            .wait_for_reply(reply, start, timeout, "waiting for Stata interrupt reply")
    }
}

impl State {
    fn ensure_open(&self) -> Result<(), StataError> {
        if let Some(error) = &self.failure {
            Err(error.clone())
        } else if self.closing {
            Err(StataError::Closed)
        } else {
            Ok(())
        }
    }

    fn allocate_id(&mut self) -> Result<RequestId, StataError> {
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .ok_or_else(|| StataError::Protocol("request ID space exhausted".into()))?;
        Ok(id)
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn wait<T>(
        &self,
        start: Instant,
        timeout: Duration,
        operation: &'static str,
        mut ready: impl FnMut(&mut State) -> Option<Result<T, StataError>>,
    ) -> Result<T, StataError> {
        let mut state = self.lock();
        loop {
            if let Some(result) = ready(&mut state) {
                return result;
            }
            let time_left = remaining(start, timeout);
            if time_left.is_zero() {
                return Err(StataError::Timeout(operation));
            }
            (state, _) = self
                .changed
                .wait_timeout(state, time_left)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn wait_for_reply(
        &self,
        (id, reply): (RequestId, Completion<()>),
        start: Instant,
        timeout: Duration,
        operation: &'static str,
    ) -> Result<(), StataError> {
        self.wait(start, timeout, operation, |state| {
            if let Some(result) = reply.get() {
                return Some(result.clone());
            }
            if let Some(error) = &state.failure {
                return Some(Err(error.clone()));
            }
            if remaining(start, timeout).is_zero() {
                state.controls.remove(&id);
                return Some(Err(StataError::Timeout(operation)));
            }
            None
        })
    }

    fn send_control(
        &self,
        state: &mut State,
        kind: ControlKind,
        timeout: Duration,
    ) -> Result<(RequestId, Completion<()>), StataError> {
        let id = state.allocate_id()?;
        let method = match kind {
            ControlKind::Interrupt(task_id) => RequestMethod::Interrupt { task_id },
            ControlKind::Shutdown => RequestMethod::Shutdown,
        };
        self.send(state, id, method, timeout)?;
        let reply = Arc::new(OnceLock::new());
        state.controls.insert(
            id,
            PendingControl {
                kind,
                reply: Arc::clone(&reply),
            },
        );
        Ok((id, reply))
    }

    fn send(
        &self,
        state: &mut State,
        id: RequestId,
        method: RequestMethod,
        timeout: Duration,
    ) -> Result<(), StataError> {
        let operation = "sending Stata request";
        if timeout.is_zero() {
            return Err(StataError::Timeout(operation));
        }
        let request = Request {
            version: PROTOCOL_VERSION,
            id,
            method,
        };
        if let Err(error) = state.sender.send_request(&request, timeout) {
            let error = StataError::transport(error, operation);
            // A failed write may have left a partial JSON frame.
            self.finish(state, error.clone());
            return Err(error);
        }
        Ok(())
    }

    fn finish(&self, state: &mut State, error: StataError) {
        if state.failure.is_none() {
            if let Some(active) = state.active.take() {
                let _ = active.result.set(Err(error.clone()));
            }
            state.controls.clear();
            state.sender.close();
            state.failure = Some(error);
            self.changed.notify_all();
        }
    }

    fn dispatch(&self, state: &mut State, message: WorkerMessage) -> Result<(), StataError> {
        match message {
            WorkerMessage::Event(event) => match event.event {
                EventKind::TaskStarted { task_id } => {
                    let active = state
                        .active
                        .as_mut()
                        .filter(|active| active.id == task_id && !active.started)
                        .ok_or_else(|| {
                            StataError::Protocol(format!("unexpected start for task {task_id}"))
                        })?;
                    active.started = true;
                }
                EventKind::Ready { .. } => {
                    return Err(StataError::Protocol("duplicate Ready event".into()));
                }
            },
            WorkerMessage::Response(response) => {
                let id = response.id;
                if state.active.as_ref().is_some_and(|active| active.id == id) {
                    let result = match response.result {
                        ResponseResult::Execution {
                            task_id,
                            return_code,
                            output,
                        } if task_id == id => Ok(StataResult {
                            return_code,
                            output,
                        }),
                        ResponseResult::Error { code, message } => {
                            Err(StataError::WorkerRejected { code, message })
                        }
                        _ => {
                            return Err(StataError::Protocol(format!(
                                "invalid execution reply for request {id}"
                            )));
                        }
                    };
                    if let Some(active) = state.active.take() {
                        let _ = active.result.set(result);
                    }
                } else if let Some(control) = state.controls.remove(&id) {
                    let result = match (control.kind, response.result) {
                        (
                            ControlKind::Interrupt(expected),
                            ResponseResult::InterruptAccepted { task_id },
                        ) if expected == task_id => Ok(()),
                        (ControlKind::Shutdown, ResponseResult::ShutdownAccepted) => Ok(()),
                        (_, ResponseResult::Error { code, message }) => {
                            Err(StataError::WorkerRejected { code, message })
                        }
                        _ => {
                            return Err(StataError::Protocol(format!(
                                "invalid control reply for request {id}"
                            )));
                        }
                    };
                    let _ = control.reply.set(result);
                } else if id == 0 || id >= state.next_id {
                    return Err(StataError::Protocol(format!(
                        "reply for unknown request {id}"
                    )));
                }
                // Older unmatched replies can arrive after a control timeout.
            }
        }
        self.changed.notify_all();
        Ok(())
    }
}

fn read_messages(mut receiver: StataWorkerReceiver, shared: &Shared) {
    loop {
        let message = receiver.receive_message(READER_INTERVAL);
        let mut state = shared.lock();
        if state.failure.is_some() {
            return;
        }
        let error = match message {
            Ok(Some(message)) => match shared.dispatch(&mut state, message) {
                Ok(()) => continue,
                Err(error) => error,
            },
            Ok(None) if state.closing && state.active.is_none() && state.controls.is_empty() => {
                state.drained = true;
                shared.changed.notify_all();
                return;
            }
            Ok(None) => StataError::WorkerExited,
            Err(error) if error.kind() == io::ErrorKind::TimedOut => continue,
            Err(error) => StataError::transport(error, "reading Stata message"),
        };
        shared.finish(&mut state, error);
        return;
    }
}

fn remaining(start: Instant, timeout: Duration) -> Duration {
    timeout.saturating_sub(start.elapsed())
}
