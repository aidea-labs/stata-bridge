use std::ffi::{c_char, CStr, CString};

use crate::ffi::{
    StataMain,
    StataExecute,
    StataGetOutputBuffer,
    StataClearOutputBuffer,
    StataShutdown,
};
use crate::discovery::StataInstallation;
use crate::loader::StataLoader;

/// Represents a native Stata runtime.
pub struct StataRuntime {
    /// Stata installation information.
    installation: StataInstallation,

    /// Handle to the native Stata library.
    loader: StataLoader,

    /// Whether the runtime has been initialized.
    initialized: bool,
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
    /// and that environment modification is safe.
    pub unsafe fn new(
        installation: StataInstallation,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        // Locate the native library.
        let library_path = installation
            .library
            .as_ref()
            .ok_or("Stata dynamic library not found")?;

        // Configure the Stata installation directory.
        unsafe {
            std::env::set_var(
                "SYSDIR_STATA",
                &installation.install_dir,
            );
        }

        // Load the native library.
        let loader = unsafe {
            StataLoader::new(library_path)?
        };

        // Construct the runtime instance.
        Ok(Self {
            installation,
            loader,
            initialized: false,
        })
    }

    /// Check whether the runtime has been initialized.
    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Initialize the native Stata runtime.
    ///
    /// # Safety
    /// The caller must ensure that no other Stata runtime
    /// is initialized in the current process and that
    /// native runtime calls obey Stata's threading requirements.
    pub unsafe fn initialize(
        &mut self,
    ) -> Result<i32, Box<dyn std::error::Error>> {
        // Prevent repeated initialization.
        if self.initialized {
            return Err("Stata runtime is already initialized".into());
        }

        // Resolve the native initialization function.
        let stata_main = unsafe {
            self.loader.get_symbol::<StataMain>(
                b"StataSO_Main\0",
            )?
        };

        // Prepare the executable path.
        let mut executable = self.installation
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
        let rc = unsafe {
            stata_main(2, argv.as_mut_ptr())
        };

        // Validate the initialization return code.
        if rc < 0 && rc != -7100 {
            return Err(
                format!("Stata initialization failed: {}", rc).into()
            );
        }

        // Update the runtime state.
        self.initialized = true;

        Ok(rc)
    }

    /// Execute a Stata command and capture its output.
    ///
    /// # Safety
    /// The caller must ensure that execution occurs on
    /// the runtime's owning thread without concurrent calls.
    pub unsafe fn execute(
        &mut self,
        command: &str,
    ) -> Result<StataResult, Box<dyn std::error::Error>> {
        // Ensure that Stata has been initialized.
        if !self.initialized {
            return Err("Stata runtime is not initialized".into());
        }

        // Resolve native functions.
        let execute = unsafe {
            self.loader.get_symbol::<StataExecute>(
                b"StataSO_Execute\0",
            )?
        };

        let get_output = unsafe {
            self.loader.get_symbol::<StataGetOutputBuffer>(
                b"StataSO_GetOutputBuffer\0",
            )?
        };

        let clear_output = unsafe {
            self.loader.get_symbol::<StataClearOutputBuffer>(
                b"StataSO_ClearOutputBuffer\0",
            )?
        };

        // Convert the command to a C-compatible string.
        let command = CString::new(command)?;

        // Clear previous output.
        unsafe {
            clear_output();
        }

        // Execute the command.
        let return_code = unsafe {
            execute(command.as_ptr(), 0)
        };

        // Collect output from the native buffer.
        let mut output = String::new();

        loop {
            let ptr = unsafe { get_output() };

            if ptr.is_null() {
                break;
            }

            let message = unsafe {
                CStr::from_ptr(ptr)
            }.to_string_lossy().into_owned();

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
    pub unsafe fn shutdown(
        &mut self,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if !self.initialized {
            return Ok(());
        }

        // Resolve the native shutdown function.
        let shutdown = unsafe {
            self.loader.get_symbol::<StataShutdown>(
                b"StataSO_Shutdown\0",
            )?
        };

        // Shut down the native runtime.
        unsafe {
            shutdown();
        }

        // Update the state if shutdown returns.
        self.initialized = false;

        Ok(())
    }
}
