use std::ffi::{CStr, CString, c_char};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;

use libloading::os::unix::Library;
use serde::{Deserialize, Serialize};

use super::{BOOTSTRAP_ENV, SANDBOX_BOOTSTRAP_ARG, SandboxedWorkerConfig, unsupported};

#[derive(Serialize, Deserialize)]
struct Bootstrap {
    profile: String,
    current_dir: PathBuf,
    file_size_bytes: Option<u64>,
}

pub(crate) struct WorkerTemp(PathBuf);

impl WorkerTemp {
    fn new(parent: &Path) -> io::Result<Self> {
        let template = parent.join("stata-bridge.XXXXXXXX");
        let template = CString::new(template.as_os_str().as_bytes())?;
        let mut bytes = template.into_bytes_with_nul();
        if unsafe { libc::mkdtemp(bytes.as_mut_ptr().cast()) }.is_null() {
            return Err(io::Error::last_os_error());
        }
        bytes.pop();
        use std::os::unix::ffi::OsStringExt;
        Ok(Self(std::ffi::OsString::from_vec(bytes).into()))
    }
}

impl Drop for WorkerTemp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn prepare(
    command: &mut Command,
    config: &SandboxedWorkerConfig,
) -> io::Result<WorkerTemp> {
    let policy = &config.policy;
    if unsafe { libc::geteuid() } == 0 {
        return Err(unsupported("running as root"));
    }
    if policy.network {
        return Err(unsupported("enabling network access on macOS"));
    }
    if policy.subprocesses {
        return Err(unsupported("enabling external processes on macOS"));
    }
    let limits = policy.limits;
    if limits.memory_bytes.is_some() {
        return Err(unsupported("a hard memory ceiling on macOS"));
    }
    if limits.cpu_seconds.is_some() {
        return Err(unsupported("a hard CPU-time ceiling on macOS"));
    }
    if limits
        .file_size_bytes
        .is_some_and(|limit| limit >= libc::RLIM_INFINITY)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "sandbox resource limit exceeds the finite macOS limit range",
        ));
    }

    let parent = match &policy.temp_parent {
        Some(path) => path.canonicalize()?,
        None => std::env::temp_dir().canonicalize()?,
    };
    let temp = WorkerTemp::new(&parent)?;
    let current_dir = match &config.worker.current_dir {
        Some(directory) => directory.canonicalize()?,
        None => temp.0.clone(),
    };
    let install = &config.worker.installation;
    let mut profile = String::from(
        "(version 1)\n(deny default)\n\
         (allow file-read* (subpath \"/System/Library\") (subpath \"/usr/lib\"))\n\
         (allow file-read* file-write-data (literal \"/dev/null\"))\n",
    );
    grant(&mut profile, "file-read*", &install.install_dir)?;
    for path in std::iter::once(&install.executable)
        .chain(install.library.iter())
        .chain(install.license.iter())
    {
        grant(&mut profile, "file-read*", path)?;
    }
    for path in &policy.read {
        grant(&mut profile, "file-read*", path)?;
    }
    for path in policy.write.iter().chain(std::iter::once(&temp.0)) {
        grant(&mut profile, "file-read* file-write*", path)?;
    }
    // Hard-link creation would introduce an additional name for an inode.
    // The deny follows the grants so it also covers writable trees.
    profile.push_str("(deny file-link)\n");
    let settings = Bootstrap {
        profile,
        current_dir,
        file_size_bytes: limits.file_size_bytes,
    };
    command
        .arg(SANDBOX_BOOTSTRAP_ARG)
        .current_dir("/")
        .env("HOME", &temp.0)
        .env("TMPDIR", &temp.0)
        .env("STATATMP", &temp.0)
        .env(BOOTSTRAP_ENV, serde_json::to_string(&settings)?);
    Ok(temp)
}

fn grant(profile: &mut String, operations: &str, path: &Path) -> io::Result<()> {
    let path = path.canonicalize()?;
    let metadata = path.metadata()?;
    let filter = if metadata.is_dir() {
        "subpath"
    } else if metadata.is_file() {
        "literal"
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "sandbox grants require regular files or directories: {}",
                path.display()
            ),
        ));
    };
    let path = path
        .to_str()
        .filter(|path| !path.chars().any(char::is_control))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "sandbox paths must be UTF-8 without control characters",
            )
        })?;
    let literal = serde_json::to_string(path)?;
    writeln!(profile, "(allow {operations} ({filter} {literal}))").expect("write to String");
    Ok(())
}

pub(super) fn enter(settings: &[u8]) -> io::Result<()> {
    // The worker has only its startup thread and hasn't opened IPC copies yet.
    close_inherited_fds()?;
    let settings: Bootstrap = serde_json::from_slice(settings)?;
    if let Some(bytes) = settings.file_size_bytes {
        set_limit(libc::RLIMIT_FSIZE, bytes)?;
    }
    set_limit(libc::RLIMIT_CORE, 0)?;
    apply_profile(&settings.profile)?;
    std::env::set_current_dir(settings.current_dir)?;
    Ok(())
}

fn set_limit(resource: libc::c_int, value: u64) -> io::Result<()> {
    let limit = libc::rlimit {
        rlim_cur: value,
        rlim_max: value,
    };
    if unsafe { libc::setrlimit(resource, &limit) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn close_inherited_fds() -> io::Result<()> {
    // Open descriptors remain usable under some sandbox checks. Enumerate the
    // actual descriptors, including ones above a lowered RLIMIT_NOFILE.
    let mut capacity = 32;
    loop {
        let mut descriptors = Vec::<libc::proc_fdinfo>::with_capacity(capacity);
        let bytes = (capacity * size_of::<libc::proc_fdinfo>())
            .try_into()
            .map_err(io::Error::other)?;
        let copied = unsafe {
            libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDLISTFDS,
                0,
                descriptors.as_mut_ptr().cast(),
                bytes,
            )
        };
        if copied <= 0 {
            return Err(io::Error::last_os_error());
        }
        if copied >= bytes {
            capacity *= 2;
            continue;
        }
        unsafe { descriptors.set_len(copied as usize / size_of::<libc::proc_fdinfo>()) };
        for entry in descriptors {
            if entry.proc_fd > libc::STDERR_FILENO && unsafe { libc::close(entry.proc_fd) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        return Ok(());
    }
}

fn apply_profile(profile: &str) -> io::Result<()> {
    type Init = unsafe extern "C" fn(*const c_char, u64, *mut *mut c_char) -> libc::c_int;
    type FreeError = unsafe extern "C" fn(*mut c_char);

    // Resolve at runtime so a macOS release without the legacy API can
    // still run ordinary workers and reject sandboxed launches explicitly.
    let system = Library::this();
    let init = unsafe { system.get::<Init>(b"sandbox_init\0") }
        .map_err(|_| unsupported("Seatbelt profile initialization on this macOS release"))?;
    let free_error = unsafe { system.get::<FreeError>(b"sandbox_free_error\0") }
        .map_err(|_| unsupported("Seatbelt profile initialization on this macOS release"))?;
    let profile = CString::new(profile)?;
    let mut error = ptr::null_mut();
    if unsafe { init(profile.as_ptr(), 0, &mut error) } == 0 {
        return Ok(());
    }
    let message = if error.is_null() {
        io::Error::last_os_error().to_string()
    } else {
        let message = unsafe { CStr::from_ptr(error) }
            .to_string_lossy()
            .into_owned();
        unsafe { free_error(error) };
        message
    };
    Err(io::Error::other(format!(
        "Seatbelt initialization failed: {message}"
    )))
}
