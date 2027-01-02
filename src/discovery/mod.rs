mod base;

pub use base::{StataEdition, StataInstallation};

// Re-export the common discovery interface.
pub use base::StataDiscovery as DiscoveryTrait;

// Reject unsupported operating systems.
#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
compile_error!("Unsupported operating system");

// macOS implementation.
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::MacOSDiscovery as StataDiscovery;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::LinuxDiscovery as StataDiscovery;

#[cfg(any(target_os = "windows", test))]
mod windows;

#[cfg(target_os = "windows")]
pub use windows::WindowsDiscovery as StataDiscovery;
