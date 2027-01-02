use std::ffi::{CStr, CString, c_char};
use std::io;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;
#[cfg(windows)]
use std::{
    borrow::Cow,
    path::{Component, Path, Prefix},
};

use crate::discovery::StataInstallation;
#[cfg(not(windows))]
use crate::ffi::StataSetOutputBufferSize;
use crate::ffi::{
    StataClearOutputBuffer, StataExecute, StataGetOutputBuffer, StataMain, StataSetBreak,
    StataShutdown,
};
use crate::loader::StataLoader;
use crate::protocol::{
    MAX_CHUNK_BYTES, MAX_JOURNAL_BYTES, MAX_STREAM_BYTES, MAX_STREAM_CHUNKS, journal_receipt,
};
use sha2::{Digest, Sha256};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod streaming_identity;
#[cfg(windows)]
pub(crate) mod windows_identity;

/// Represents a native Stata runtime.
pub struct StataRuntime {
    /// Stata installation information.
    installation: StataInstallation,

    /// Handle to the native Stata library.
    loader: Arc<StataLoader>,

    /// Whether the runtime has been initialized.
    initialized: bool,
    verified_streaming: bool,

    interrupt: Option<Arc<InterruptState>>,
}

/// A handle for requesting a break from another thread.
///
/// A handle belongs to one initialization of a runtime. Once that runtime
/// shuts down or is dropped, the handle no longer issues break requests.
#[derive(Clone)]
pub struct StataInterruptHandle {
    state: Arc<InterruptState>,
}

struct InterruptState {
    // Keep the resolved function pointer valid for the life of every handle.
    _loader: Arc<StataLoader>,
    set_break: StataSetBreak,
    phase: Mutex<InterruptPhase>,
}

#[derive(PartialEq, Eq)]
enum InterruptPhase {
    Idle,
    Executing,
    Requested,
    Closed,
}

impl StataInterruptHandle {
    /// Ask Stata to break the current command.
    ///
    /// Returns true if the native function was called. Stata decides when
    /// and whether the command stops. Idle, duplicate, and closed requests
    /// return false.
    ///
    /// # Safety
    ///
    /// The caller must ensure its Stata build supports calling
    /// `StataSO_SetBreak` on this thread concurrently with
    /// `StataSO_Execute`. The bridge tracks the Rust call boundary, so a
    /// request may also reach Stata just before native execution starts or
    /// just after it returns. The build must tolerate those cases.
    pub unsafe fn request_break(&self) -> bool {
        let mut phase = self.state.phase.lock().unwrap();
        if *phase != InterruptPhase::Executing {
            return false;
        }
        *phase = InterruptPhase::Requested;
        unsafe { (self.state.set_break)() };
        true
    }
}

/// Result of a Stata command execution.
#[derive(Debug, Clone)]
pub struct StataResult {
    /// Native Stata return code.
    pub return_code: i32,

    /// Captured command output.
    pub output: String,
}

#[cfg(windows)]
pub(crate) fn windows_stata_path(path: &Path) -> Option<Cow<'_, str>> {
    let text = path.to_str()?;
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Some(Cow::Borrowed(text));
    };
    let ordinary = match prefix.kind() {
        Prefix::VerbatimDisk(_) if path.has_root() => Cow::Borrowed(&text[4..]),
        Prefix::VerbatimUNC(_, _) => Cow::Owned(format!(r"\\{}", &text[8..])),
        Prefix::VerbatimDisk(_) | Prefix::Verbatim(_) | Prefix::DeviceNS(_) => return None,
        _ => return Some(Cow::Borrowed(text)),
    };
    // Ordinary Win32 paths can reinterpret names that are literal in the
    // extended namespace. Reject those instead of changing which file is used.
    for component in components {
        let name = match component {
            Component::RootDir => continue,
            Component::Normal(name) => name.to_str()?,
            _ => return None,
        };
        let stem = name.split('.').next()?.trim_end_matches(' ');
        let device = stem.to_ascii_uppercase();
        let reserved = matches!(
            device.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|&prefix| {
            device.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(suffix.as_bytes(), [b'1'..=b'9']) || matches!(suffix, "¹" | "²" | "³")
            })
        });
        if name.ends_with([' ', '.'])
            || name.contains(['/', ':', '<', '>', '"', '|', '?', '*'])
            || name.chars().any(char::is_control)
            || reserved
        {
            return None;
        }
    }
    Some(ordinary)
}

const fn streaming_capability(verified: bool) -> bool {
    verified
        && cfg!(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(windows, target_arch = "x86_64")
        ))
}

#[cfg(test)]
mod capability_tests {
    use super::streaming_capability;

    #[test]
    fn streaming_requires_both_a_verified_binary_and_the_verified_platform() {
        assert!(!streaming_capability(false));
        assert_eq!(
            streaming_capability(true),
            cfg!(any(
                all(target_os = "macos", target_arch = "aarch64"),
                all(windows, target_arch = "x86_64"),
            ))
        );
    }
}

impl StataRuntime {
    /// Create a new Stata runtime without initializing it.
    ///
    /// # Safety
    /// The caller must ensure that the native library is trusted
    /// and that environment modification is safe. The caller must prevent
    /// concurrent changes to the installed library and native code mappings. If interrupt handles
    /// outlive the runtime, the last handle's thread may unload the library.
    /// The caller must ensure that the library can be unloaded there.
    pub unsafe fn new(installation: StataInstallation) -> Result<Self, Box<dyn std::error::Error>> {
        // Locate the native library.
        let library_path = installation
            .library
            .as_ref()
            .ok_or("Stata dynamic library not found")?;

        // Stata's Windows runtime expects an ordinary path in SYSDIR_STATA.
        #[cfg(windows)]
        let install_dir = windows_stata_path(&installation.install_dir)
            .ok_or("Stata installation directory is not representable as a Windows path")?;
        #[cfg(windows)]
        let install_dir = Path::new(&*install_dir);
        #[cfg(not(windows))]
        let install_dir = installation.install_dir.as_path();
        unsafe {
            std::env::set_var("SYSDIR_STATA", install_dir);
        }

        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let candidate = streaming_identity::Candidate::open(library_path);
        #[cfg(windows)]
        let candidate = windows_identity::Candidate::open(&installation);
        let loader = unsafe { StataLoader::new(library_path)? };
        #[cfg(any(windows, all(target_os = "macos", target_arch = "aarch64")))]
        let verified_streaming = candidate.is_some_and(|candidate| candidate.matches(&loader));
        #[cfg(not(any(windows, all(target_os = "macos", target_arch = "aarch64"))))]
        let verified_streaming = false;

        // Construct the runtime instance.
        Ok(Self {
            installation,
            loader: Arc::new(loader),
            initialized: false,
            verified_streaming,
            interrupt: None,
        })
    }

    /// Check whether the runtime has been initialized.
    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Create a handle for the current initialization.
    ///
    /// Returns an error if the runtime is not initialized or if
    /// the native library does not export `StataSO_SetBreak`.
    pub fn interrupt_handle(&mut self) -> Result<StataInterruptHandle, Box<dyn std::error::Error>> {
        if !self.initialized {
            return Err("Stata runtime is not initialized".into());
        }
        if let Some(state) = &self.interrupt {
            return Ok(StataInterruptHandle {
                state: Arc::clone(state),
            });
        }
        // PyStata calls this no-argument entry point and ignores its result.
        let set_break = unsafe {
            *self
                .loader
                .get_symbol::<StataSetBreak>(b"StataSO_SetBreak\0")?
        };
        let state = Arc::new(InterruptState {
            _loader: Arc::clone(&self.loader),
            set_break,
            phase: Mutex::new(InterruptPhase::Idle),
        });
        self.interrupt = Some(Arc::clone(&state));
        Ok(StataInterruptHandle { state })
    }

    /// Initialize the native Stata runtime.
    ///
    /// # Safety
    /// The caller must ensure that no other Stata runtime
    /// is initialized in the current process and that
    /// native runtime calls obey Stata's threading requirements.
    pub unsafe fn initialize(&mut self) -> Result<i32, Box<dyn std::error::Error>> {
        // Prevent repeated initialization.
        if self.initialized {
            return Err("Stata runtime is already initialized".into());
        }

        // Resolve the native initialization function.
        let stata_main = unsafe { self.loader.get_symbol::<StataMain>(b"StataSO_Main\0")? };

        // Prepare the executable path.
        let mut executable = self
            .installation
            .executable
            .as_os_str()
            .as_encoded_bytes()
            .to_vec();

        executable.push(0);

        // Prepare startup arguments.
        let mut quiet = b"-q\0".to_vec();

        let mut argv: Vec<*mut c_char> = vec![
            executable.as_mut_ptr().cast(),
            quiet.as_mut_ptr().cast(),
            std::ptr::null_mut(),
        ];

        // Initialize the native runtime.
        let rc = unsafe { stata_main(2, argv.as_mut_ptr()) };

        // Validate the initialization return code.
        if rc < 0 && rc != -7100 {
            return Err(format!("Stata initialization failed: {}", rc).into());
        }

        // Update the runtime state.
        self.initialized = true;

        Ok(rc)
    }

    /// Execute a Stata command and capture its output.
    ///
    /// # Safety
    /// The caller must ensure that execution occurs on
    /// the runtime's owning thread without concurrent native calls, except
    /// for a break request under the handle's separate safety contract.
    pub unsafe fn execute(
        &mut self,
        command: &str,
    ) -> Result<StataResult, Box<dyn std::error::Error>> {
        unsafe { self.execute_with_start(command, || Ok(())) }
    }

    /// Execute a command with a notification at the native call boundary.
    ///
    /// The callback runs after command preparation and before native execution.
    /// If it fails, the command is skipped. The callback must not use an
    /// interrupt handle for this runtime because the break gate is locked.
    ///
    /// # Safety
    /// The same requirements as [Self::execute] apply.
    pub unsafe fn execute_with_start(
        &mut self,
        command: &str,
        on_start: impl FnOnce() -> std::io::Result<()>,
    ) -> Result<StataResult, Box<dyn std::error::Error>> {
        let (execute, get_output, clear_output) = self.command_functions()?;
        let command = CString::new(command)?;
        unsafe { clear_output() };
        let return_code = self.run_command(on_start, || unsafe { execute(command.as_ptr(), 0) })?;

        // Collect output from the native buffer.
        let mut output = String::new();

        loop {
            let ptr = unsafe { get_output() };

            if ptr.is_null() {
                break;
            }

            let message = unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned();

            if message.is_empty() {
                break;
            }

            output.push_str(&message);
        }

        // Return the execution result.
        Ok(StataResult {
            return_code,
            output,
        })
    }

    /// Whether this runtime matches the native build verified for streaming.
    pub fn supports_streaming(&self) -> bool {
        streaming_capability(self.verified_streaming)
    }

    /// Execute and emit ordered UTF-8 fragments while the native command runs.
    ///
    /// The output callback runs on a dedicated reader thread and must return
    /// promptly. The fragments together equal the captured output in a successful
    /// result. Bridge caps the capture at 8 MiB or 65,536 fragments.
    /// On Windows, an extreme burst can overflow Stata's default output buffer
    /// between reads. Bridge cannot detect text that Stata discards before capture.
    ///
    /// # Safety
    ///
    /// The requirements of [Self::execute] apply. The caller must also ensure
    /// the runtime uses the default output buffer configuration. The bridge
    /// verifies the binary against the tested build. This identifies the
    /// scope of the experiments, not a vendor threading guarantee. The dedicated
    /// thread is the sole caller of the native getter until it is joined.
    pub unsafe fn execute_streaming(
        &mut self,
        command: &str,
        on_start: impl FnOnce() -> io::Result<()>,
        on_output: impl FnMut(&str) -> io::Result<()> + Send,
    ) -> Result<StataResult, Box<dyn std::error::Error>> {
        unsafe { self.stream(command, on_start, on_output, false) }
    }

    /// Worker-only journal mode. Execution.output carries a small receipt;
    /// the consumer retains the emitted fragments.
    ///
    /// # Safety
    /// Same native and callback requirements as [Self::execute_streaming].
    #[doc(hidden)]
    pub unsafe fn execute_journaled(
        &mut self,
        command: &str,
        on_start: impl FnOnce() -> io::Result<()>,
        on_output: impl FnMut(&str) -> io::Result<()> + Send,
    ) -> Result<StataResult, Box<dyn std::error::Error>> {
        unsafe { self.stream(command, on_start, on_output, true) }
    }

    unsafe fn stream(
        &mut self,
        command: &str,
        on_start: impl FnOnce() -> io::Result<()>,
        on_output: impl FnMut(&str) -> io::Result<()> + Send,
        journal: bool,
    ) -> Result<StataResult, Box<dyn std::error::Error>> {
        if !self.supports_streaming() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unverified native streaming build",
            )
            .into());
        }
        let (execute, get_output, clear_output) = self.command_functions()?;
        #[cfg(not(windows))]
        let set_size = unsafe {
            *self
                .loader
                .get_symbol::<StataSetOutputBufferSize>(b"StataSO_SetOutputBufferSz\0")?
        };
        let command = CString::new(command)?;
        // Buffer resizing has been verified on macOS only. Windows uses the
        // default native buffer, which may drop old output during a burst.
        unsafe {
            #[cfg(not(windows))]
            set_size(
                2 * if journal {
                    MAX_JOURNAL_BYTES
                } else {
                    MAX_STREAM_BYTES
                },
            );
            clear_output();
        }

        let result = run_streaming_capture(get_output, on_output, journal, |start| {
            self.run_command(
                move || {
                    on_start()?;
                    start.send(()).map_err(io::Error::other)
                },
                || unsafe { execute(command.as_ptr(), 0) },
            )
        });

        unsafe {
            #[cfg(not(windows))]
            set_size(2 * 1024 * 1024);
            clear_output();
        }
        Ok(result?)
    }

    fn command_functions(
        &self,
    ) -> Result<
        (StataExecute, StataGetOutputBuffer, StataClearOutputBuffer),
        Box<dyn std::error::Error>,
    > {
        if !self.initialized {
            return Err("Stata runtime is not initialized".into());
        }
        unsafe {
            Ok((
                *self.loader.get_symbol(b"StataSO_Execute\0")?,
                *self.loader.get_symbol(b"StataSO_GetOutputBuffer\0")?,
                *self.loader.get_symbol(b"StataSO_ClearOutputBuffer\0")?,
            ))
        }
    }

    fn run_command(
        &self,
        on_start: impl FnOnce() -> io::Result<()>,
        execute: impl FnOnce() -> i32,
    ) -> io::Result<i32> {
        if let Some(interrupt) = &self.interrupt {
            let mut phase = interrupt.phase.lock().unwrap();
            on_start()?;
            *phase = InterruptPhase::Executing;
        } else {
            on_start()?;
        }
        let return_code = execute();
        if let Some(interrupt) = &self.interrupt {
            // Wait for any in-flight break request before touching Stata again.
            *interrupt.phase.lock().unwrap() = InterruptPhase::Idle;
        }
        Ok(return_code)
    }

    /// Shut down the native Stata runtime.
    ///
    /// # Safety
    /// This function may terminate the entire process.
    /// It must only be called inside a dedicated worker
    /// process, on the runtime's owning thread.
    pub unsafe fn shutdown(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        if !self.initialized {
            return Ok(());
        }

        // Resolve the native shutdown function.
        let shutdown = unsafe {
            *self
                .loader
                .get_symbol::<StataShutdown>(b"StataSO_Shutdown\0")?
        };

        self.close_interrupt();

        // Shut down the native runtime.
        unsafe {
            shutdown();
        }

        // Update the state if shutdown returns.
        self.initialized = false;

        Ok(())
    }

    fn close_interrupt(&mut self) {
        if let Some(interrupt) = self.interrupt.take() {
            *interrupt.phase.lock().unwrap() = InterruptPhase::Closed;
        }
    }
}

impl Drop for StataRuntime {
    fn drop(&mut self) {
        self.close_interrupt();
    }
}

fn run_streaming_capture(
    get_output: StataGetOutputBuffer,
    on_output: impl FnMut(&str) -> io::Result<()> + Send,
    journal: bool,
    run: impl FnOnce(mpsc::Sender<()>) -> io::Result<i32>,
) -> io::Result<StataResult> {
    thread::scope(|scope| {
        let (stop, running) = mpsc::channel();
        let (start, started) = mpsc::channel();
        let reader = thread::Builder::new()
            .name("stata-output".into())
            .spawn_scoped(scope, move || {
                if started.recv().is_err() {
                    return Ok(String::new());
                }
                capture_output(get_output, running, on_output, journal)
            })?;
        let return_code = run(start);
        // The reader performs its final drain after the command and any
        // in-flight break have returned.
        drop(stop);
        let output = reader
            .join()
            .map_err(|_| io::Error::other("Stata output reader panicked"))??;
        Ok(StataResult {
            return_code: return_code?,
            output,
        })
    })
}

fn capture_output(
    get_output: StataGetOutputBuffer,
    running: mpsc::Receiver<()>,
    mut emit: impl FnMut(&str) -> io::Result<()>,
    journal: bool,
) -> io::Result<String> {
    const INTERVAL: Duration = Duration::from_millis(15);
    let limit = if journal {
        MAX_JOURNAL_BYTES
    } else {
        MAX_STREAM_BYTES
    };
    let mut output = String::new();
    let mut digest = Sha256::new();
    let mut total = 0;
    let mut bytes = Vec::new();
    let mut chunks = 0;
    loop {
        let finished = running
            .recv_timeout(INTERVAL)
            .is_err_and(|error| error == mpsc::RecvTimeoutError::Disconnected);
        // Verified builds drain pending output into a separate string. Only
        // this thread calls the getter and the owner waits before clearing it.
        let ptr = unsafe { get_output() };
        let mut incoming = if ptr.is_null() {
            &[][..]
        } else {
            unsafe { CStr::from_ptr(ptr) }.to_bytes()
        };
        if total + bytes.len() + incoming.len() > limit {
            return Err(output_limit());
        }
        // Keep the journal decoder bounded even for a large native burst.
        // UTF-8 tails carry over between windows and across native reads.
        loop {
            let width = if journal {
                incoming.len().min(MAX_CHUNK_BYTES)
            } else {
                incoming.len()
            };
            bytes.extend_from_slice(&incoming[..width]);
            incoming = &incoming[width..];
            let decoded = decode_output(&mut bytes, finished && incoming.is_empty());
            if total + decoded.len() > limit {
                return Err(output_limit());
            }
            let mut remaining = decoded.as_str();
            while !remaining.is_empty() {
                let end = remaining.floor_char_boundary(MAX_CHUNK_BYTES.min(remaining.len()));
                let chunk = &remaining[..end];
                chunks += 1;
                if chunks > MAX_STREAM_CHUNKS {
                    return Err(output_limit());
                }
                emit(chunk)?;
                total += chunk.len();
                if journal {
                    digest.update(chunk.as_bytes());
                } else {
                    output.push_str(chunk);
                }
                remaining = &remaining[end..];
            }
            if incoming.is_empty() {
                break;
            }
        }
        if finished {
            return Ok(if journal {
                journal_receipt(total, digest.finalize().into())
            } else {
                output
            });
        }
    }
}

fn output_limit() -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        "Stata streaming output exceeded its capture limit",
    )
}

fn decode_output(bytes: &mut Vec<u8>, finished: bool) -> String {
    let mut decoded = String::new();
    let mut remaining = bytes.as_slice();
    loop {
        match std::str::from_utf8(remaining) {
            Ok(text) => {
                decoded.push_str(text);
                remaining = &[];
                break;
            }
            Err(error) => {
                let (prefix, tail) = remaining.split_at(error.valid_up_to());
                decoded.push_str(std::str::from_utf8(prefix).expect("validated UTF-8 prefix"));
                match error.error_len() {
                    Some(length) => {
                        decoded.push(char::REPLACEMENT_CHARACTER);
                        remaining = &tail[length..];
                    }
                    None if finished => {
                        decoded.push(char::REPLACEMENT_CHARACTER);
                        remaining = &[];
                        break;
                    }
                    None => {
                        remaining = tail;
                        break;
                    }
                }
            }
        }
    }
    let consumed = bytes.len() - remaining.len();
    bytes.drain(..consumed);
    decoded
}

#[cfg(test)]
mod streaming_prototype;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_decodes_across_window_boundaries_and_returns_only_a_receipt() {
        static BURST: std::sync::OnceLock<CString> = std::sync::OnceLock::new();
        unsafe extern "C" fn read_once() -> *mut c_char {
            BURST.get().unwrap().as_ptr().cast_mut()
        }
        let text = "a".repeat(MAX_CHUNK_BYTES - 1) + "中文\n" + &"z".repeat(MAX_CHUNK_BYTES);
        BURST.set(CString::new(text.as_str()).unwrap()).unwrap();
        // Dropping the sender before capture requests only the final drain.
        let (stop, running) = mpsc::channel();
        drop(stop);
        let mut chunks = String::new();
        let receipt = capture_output(
            read_once,
            running,
            |chunk| {
                assert!(!chunk.is_empty() && chunk.len() <= MAX_CHUNK_BYTES);
                chunks.push_str(chunk);
                Ok(())
            },
            true,
        )
        .unwrap();
        assert_eq!(chunks, text);
        assert_eq!(
            receipt,
            journal_receipt(text.len(), Sha256::digest(text.as_bytes()).into())
        );
    }

    #[test]
    fn decodes_utf8_across_native_reads_and_replaces_invalid_bytes() {
        let mut bytes = b"before \xe4\xb8".to_vec();
        assert_eq!(decode_output(&mut bytes, false), "before ");
        assert_eq!(bytes, b"\xe4\xb8");
        bytes.extend_from_slice(b"\xad\xff\xe6");
        assert_eq!(decode_output(&mut bytes, false), "中�");
        assert_eq!(decode_output(&mut bytes, true), "�");
        assert!(bytes.is_empty());
    }
}
