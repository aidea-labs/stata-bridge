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
}
