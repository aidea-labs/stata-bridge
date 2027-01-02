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

pub mod error;
pub mod graphics;

pub use error::StataError;
pub use graphics::{
    GraphEdit, GraphFormat, GraphProperties, GraphRecord, GraphStore, MarkerColor, NativeGraphData,
    NativeGraphHandle, RenderedGraph, StataGraph,
};
pub use protocol::OutputChunk;
pub use runtime::StataResult;
pub use session::{StataOutput, StataSession, StataSessionConfig, StataTask};
pub use worker::StataWorkerConfig;

pub mod config;

pub mod help;

pub mod execution;

pub mod mcp;

mod fs_security;
#[cfg(windows)]
mod windows_security;
