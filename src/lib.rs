//! Stata Bridge: A native Rust bridge for Stata.

// Stata installation discovery.
pub mod discovery;

// Native Stata dynamic library loader.
pub mod loader;

// Stata session management.
pub mod session;

// Native Stata foreign function interfaces.
pub mod ffi;

pub mod runtime;

pub mod worker;

pub mod protocol;

pub mod ipc;
