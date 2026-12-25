use std::ffi::c_char;

use crate::ffi::StataMain;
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
}
