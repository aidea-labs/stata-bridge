use std::fs::File;
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED,
    ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE,
    INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_READ_ATTRIBUTES,
    FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
    PIPE_ACCESS_OUTBOUND, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS,
    SetNamedPipeHandleState,
};
use windows_sys::Win32::System::Threading::CreateEventW;

use super::{Deadline, TimedWriter};
use crate::windows_security::PrivateSecurity;

const BUFFER_SIZE: u32 = 64 * 1024;

pub(super) struct Pipe {
    file: OwnedHandle,
    event: OwnedHandle,
    pub(super) deadline: Deadline,
}

/// Only the host endpoint is overlapped. The peer remains suitable for the
/// child's ordinary synchronous standard streams, including arbitrary fixtures.
pub(super) fn pair(host_reads: bool) -> io::Result<(Pipe, OwnedHandle)> {
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    let name: Vec<u16> = format!(
        "\\\\.\\pipe\\stata-bridge-{:032x}\0",
        u128::from_be_bytes(nonce)
    )
    .encode_utf16()
    .collect();
    let (mode, peer_access) = if host_reads {
        (PIPE_ACCESS_INBOUND, GENERIC_WRITE | FILE_READ_ATTRIBUTES)
    } else {
        (PIPE_ACCESS_OUTBOUND, GENERIC_READ)
    };
    let security = PrivateSecurity::new(false)?;
    let host = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            mode | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            BUFFER_SIZE,
            BUFFER_SIZE,
            0,
            &security.attributes(),
        )
    };
    if host == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let file = unsafe { OwnedHandle::from_raw_handle(host) };
    let event = unsafe { CreateEventW(null(), 1, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    let pipe = Pipe {
        file,
        event: unsafe { OwnedHandle::from_raw_handle(event) },
        deadline: Deadline::new(Duration::from_secs(1)),
    };
    let peer = unsafe {
        CreateFileW(
            name.as_ptr(),
            peer_access,
            0,
            null(),
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            null_mut(),
        )
    };
    if peer == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let peer = unsafe { OwnedHandle::from_raw_handle(peer) };
    let mut operation = pipe.operation();
    // The client is already open; ConnectNamedPipe normally reports
    // ERROR_PIPE_CONNECTED in this ordering.
    if unsafe { ConnectNamedPipe(host, &mut operation) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
            pipe.complete(&operation, Err(error), &pipe.deadline)?;
        }
    }
    Ok((pipe, peer))
}

impl Pipe {
    fn operation(&self) -> OVERLAPPED {
        OVERLAPPED {
            hEvent: self.event.as_raw_handle(),
            ..OVERLAPPED::default()
        }
    }

    fn complete(
        &self,
        operation: &OVERLAPPED,
        submission: io::Result<()>,
        deadline: &Deadline,
    ) -> io::Result<usize> {
        let handle = self.file.as_raw_handle();
        let mut transferred = 0;
        match submission {
            Ok(()) => {
                return if unsafe { GetOverlappedResult(handle, operation, &mut transferred, 0) }
                    != 0
                {
                    Ok(transferred as usize)
                } else {
                    Err(io::Error::last_os_error())
                };
            }
            Err(error) if error.raw_os_error() == Some(ERROR_IO_PENDING as i32) => {}
            Err(error) => return Err(error),
        }

        let remaining = deadline.remaining().unwrap_or_default();
        let millis = remaining
            .as_nanos()
            .div_ceil(1_000_000)
            .min(u32::MAX as u128 - 1) as u32;
        if unsafe { GetOverlappedResultEx(handle, operation, &mut transferred, millis, 0) } != 0 {
            return Ok(transferred as usize);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(WAIT_TIMEOUT as i32) {
            return Err(error);
        }
        // Cancellation is a request, not a completion. Always collect the
        // final result before dropping the OVERLAPPED or releasing its buffer.
        // If the operation won the race, keep its bytes (especially on reads).
        unsafe { CancelIoEx(handle, operation) };
        if unsafe { GetOverlappedResult(handle, operation, &mut transferred, 1) } != 0 {
            return Ok(transferred as usize);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32) {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "worker operation timed out",
            ))
        } else {
            Err(error)
        }
    }

    fn write_until(&self, data: &[u8], deadline: &Deadline) -> io::Result<usize> {
        let mut operation = self.operation();
        let result = unsafe {
            WriteFile(
                self.file.as_raw_handle(),
                data.as_ptr(),
                data.len().min(BUFFER_SIZE as usize) as u32,
                null_mut(),
                &mut operation,
            )
        };
        self.complete(&operation, submitted(result), deadline)
            .map_err(|error| {
                if closed_pipe(&error) {
                    io::Error::new(io::ErrorKind::BrokenPipe, error)
                } else {
                    error
                }
            })
    }
}

fn submitted(success: i32) -> io::Result<()> {
    if success != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn closed_pipe(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| {
        matches!(
            code as u32,
            ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED
        )
    })
}

impl Read for Pipe {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let mut operation = self.operation();
        let result = unsafe {
            ReadFile(
                self.file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len().min(BUFFER_SIZE as usize) as u32,
                null_mut(),
                &mut operation,
            )
        };
        match self.complete(&operation, submitted(result), &self.deadline) {
            Err(error) if closed_pipe(&error) => Ok(0),
            other => other,
        }
    }
}

impl Write for TimedWriter<'_, Pipe> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.deadline.remaining()?;
        // Windows may report cancellation without a reliable byte count.
        // A submitted write therefore makes a later timeout unrecoverable.
        self.started = true;
        self.pipe.write_until(data, &self.deadline)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn prepare_child_output(file: &File) -> io::Result<()> {
    let handle = file.as_raw_handle();
    match unsafe { GetFileType(handle) } {
        FILE_TYPE_PIPE => {
            // Inherited Windows stdout is synchronous. Only the worker's
            // private copy uses immediate, short writes; the host endpoints
            // above use overlapped operations.
            let mode = PIPE_NOWAIT;
            submitted(unsafe { SetNamedPipeHandleState(handle, &mode, null(), null()) })
        }
        FILE_TYPE_DISK => Ok(()),
        _ => Err(io::Error::other(
            "worker stdout is neither a pipe nor a regular file",
        )),
    }
}

impl Write for TimedWriter<'_, File> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        loop {
            let remaining = self.deadline.remaining()?;
            let mut written = MaybeUninit::<u32>::uninit();
            let result = submitted(unsafe {
                WriteFile(
                    self.pipe.as_raw_handle(),
                    data.as_ptr(),
                    data.len().min(BUFFER_SIZE as usize) as u32,
                    written.as_mut_ptr(),
                    null_mut(),
                )
            });
            match result {
                Ok(()) => {
                    let amount = unsafe { written.assume_init() } as usize;
                    if amount != 0 || data.is_empty() {
                        self.started |= amount != 0;
                        return Ok(amount);
                    }
                }
                Err(error) if closed_pipe(&error) => {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, error));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
            std::thread::sleep(remaining.min(Duration::from_millis(2)));
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.pipe.flush()
    }
}
