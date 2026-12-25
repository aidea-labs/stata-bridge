use std::ffi::{CStr, CString, c_char};
use std::sync::{Arc, Mutex};

use crate::discovery::StataInstallation;
use crate::ffi::{
    StataClearOutputBuffer, StataExecute, StataGetOutputBuffer, StataMain, StataSetBreak,
    StataShutdown,
};
use crate::loader::StataLoader;

/// Represents a native Stata runtime.
pub struct StataRuntime {
    /// Stata installation information.
    installation: StataInstallation,

    /// Handle to the native Stata library.
    loader: Arc<StataLoader>,

    /// Whether the runtime has been initialized.
    initialized: bool,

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

impl StataRuntime {
    /// Create a new Stata runtime without initializing it.
    ///
    /// # Safety
    /// The caller must ensure that the native library is trusted
    /// and that environment modification is safe. If interrupt handles
    /// outlive the runtime, the last handle's thread may unload the library.
    /// The caller must ensure that the library can be unloaded there.
    pub unsafe fn new(installation: StataInstallation) -> Result<Self, Box<dyn std::error::Error>> {
        // Locate the native library.
        let library_path = installation
            .library
            .as_ref()
            .ok_or("Stata dynamic library not found")?;

        // Configure the Stata installation directory.
        unsafe {
            std::env::set_var("SYSDIR_STATA", &installation.install_dir);
        }

        // Load the native library.
        let loader = unsafe { StataLoader::new(library_path)? };

        // Construct the runtime instance.
        Ok(Self {
            installation,
            loader: Arc::new(loader),
            initialized: false,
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
        // Ensure that Stata has been initialized.
        if !self.initialized {
            return Err("Stata runtime is not initialized".into());
        }

        // Resolve native functions.
        let execute = unsafe {
            self.loader
                .get_symbol::<StataExecute>(b"StataSO_Execute\0")?
        };

        let get_output = unsafe {
            self.loader
                .get_symbol::<StataGetOutputBuffer>(b"StataSO_GetOutputBuffer\0")?
        };

        let clear_output = unsafe {
            self.loader
                .get_symbol::<StataClearOutputBuffer>(b"StataSO_ClearOutputBuffer\0")?
        };

        // Convert the command to a C-compatible string.
        let command = CString::new(command)?;

        // Clear previous output.
        unsafe {
            clear_output();
        }

        // Execute the command.
        if let Some(interrupt) = &self.interrupt {
            let mut phase = interrupt.phase.lock().unwrap();
            on_start()?;
            *phase = InterruptPhase::Executing;
        } else {
            on_start()?;
        }
        let return_code = unsafe { execute(command.as_ptr(), 0) };
        if let Some(interrupt) = &self.interrupt {
            // Wait for any in-flight break request before calling Stata again.
            *interrupt.phase.lock().unwrap() = InterruptPhase::Idle;
        }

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
