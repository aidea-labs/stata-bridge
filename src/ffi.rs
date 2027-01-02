// 这个 C 的函数签名具体是参考 https://github.com/ZihaoVistonWang/stata-all-in-one 实现的

use std::ffi::{c_char, c_int};

/// Initialize the Stata runtime.
pub type StataMain = unsafe extern "C" fn(c_int, *mut *mut c_char) -> c_int;

/// Execute a Stata command.
pub type StataExecute = unsafe extern "C" fn(*const c_char, c_int) -> c_int;

/// Retrieve the Stata output buffer.
pub type StataGetOutputBuffer = unsafe extern "C" fn() -> *mut c_char;

/// Clear the Stata output buffer.
pub type StataClearOutputBuffer = unsafe extern "C" fn();

/// Shut down the Stata runtime.
pub type StataShutdown = unsafe extern "C" fn();

/// Interrupt the current Stata execution.
pub type StataSetBreak = unsafe extern "C" fn();

/// Set the capacity of the native output buffer, in bytes.
#[cfg(not(windows))]
pub(crate) type StataSetOutputBufferSize = unsafe extern "C" fn(usize);
