use std::path::Path;
use libloading::Library;

/// Native Stata dynamic library loader.
pub struct StataLoader {
    /// Handle to the loaded Stata dynamic library.
    library: Library,
}

impl StataLoader {
    /// Load the Stata dynamic library.
    ///
    /// # Safety
    /// The caller must ensure that the library is trusted
    /// and safe to load and unload.
    pub unsafe fn new(
        library_path: &Path,
    ) -> Result<Self, libloading::Error> {
        // Load the native dynamic library.
        let library = unsafe {
            Library::new(library_path)?
        };

        // Return the loader instance.
        Ok(Self { library })
    }

    /// Check whether a symbol exists in the loaded library.
    pub fn has_symbol(&self, name: &str) -> bool {
        unsafe {
            self.library
                .get::<*const std::ffi::c_void>(name.as_bytes())
                .is_ok()
        }
    }

    /// Resolve a native function from the Stata library.
    ///
    /// # Safety
    /// The caller must ensure that T matches the actual
    /// native symbol type and calling convention.
    pub unsafe fn get_symbol<T>(
        &self,
        name: &[u8],
    ) -> Result<libloading::Symbol<'_, T>, libloading::Error> {
        unsafe {
            self.library.get::<T>(name)
        }
    }
}
