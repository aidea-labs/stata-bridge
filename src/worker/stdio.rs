use std::fs::File;
use std::io;
#[cfg(unix)]
use std::os::fd::{AsFd, AsRawFd};

/// Preserve the protocol streams and point native stdin/stdout at the null device.
///
/// # Safety
/// Call only at startup, before any other thread or native code uses these streams.
#[doc(hidden)]
#[cfg(unix)]
pub unsafe fn protocol_streams() -> io::Result<(File, File)> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let input = stdin.as_fd().try_clone_to_owned()?;
    let output = stdout.as_fd().try_clone_to_owned()?;
    let null = File::options().read(true).write(true).open("/dev/null")?;

    // Reserve the close-on-exec copies for IPC before loading Stata.
    // Native code cannot consume requests or print into the protocol pipe
    // through stdin or stdout. Command output comes from Stata's buffer.
    for fd in [stdin.as_raw_fd(), stdout.as_raw_fd()] {
        if unsafe { libc::dup2(null.as_raw_fd(), fd) } == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok((File::from(input), File::from(output)))
}

/// Preserve the protocol streams and point native stdin/stdout at the null device.
///
/// # Safety
/// Call only at startup, before any other thread or native code uses these streams.
#[doc(hidden)]
#[cfg(windows)]
pub unsafe fn protocol_streams() -> io::Result<(File, File)> {
    use std::os::windows::io::AsHandle;
    use windows_sys::Win32::System::Console::{STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};

    let input = io::stdin().as_handle().try_clone_to_owned()?;
    let output = io::stdout().as_handle().try_clone_to_owned()?;
    // Redirect both interfaces before the dynamic library is loaded: Stata
    // code can use either the C runtime descriptors or Win32 standard handles.
    let null = unsafe { libc::open(c"NUL".as_ptr(), libc::O_RDWR | libc::O_NOINHERIT) };
    if null == -1 {
        return Err(io::Error::other("cannot open the Windows null device"));
    }
    let redirected = (|| {
        for (fd, slot) in [(0, STD_INPUT_HANDLE), (1, STD_OUTPUT_HANDLE)] {
            if null != fd && unsafe { libc::dup2(null, fd) } == -1 {
                return Err(io::Error::other(
                    "cannot redirect the worker C standard streams",
                ));
            }
            let handle = unsafe { libc::get_osfhandle(fd) };
            if handle == -1 {
                return Err(io::Error::other("no Windows handle for redirected stream"));
            }
            if unsafe { SetStdHandle(slot, handle as _) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    })();
    if null > 1 {
        unsafe { libc::close(null) };
    }
    redirected?;
    Ok((File::from(input), File::from(output)))
}
