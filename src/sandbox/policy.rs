use std::io;
use std::path::PathBuf;

/// Access and resource restrictions for a dedicated Stata worker.
///
/// Policies deny network access and external processes by default. Builder
/// paths are interpreted relative to the host's working directory at launch.
#[derive(Clone, Debug)]
pub struct SandboxPolicy {
    pub(super) read: Vec<PathBuf>,
    pub(super) write: Vec<PathBuf>,
    pub(super) temp_parent: Option<PathBuf>,
    pub(super) network: bool,
    pub(super) subprocesses: bool,
    pub(super) limits: SandboxResourceLimits,
}

/// Optional resource ceilings. Each ceiling applies to one worker process.
#[derive(Clone, Copy, Debug, Default)]
pub struct SandboxResourceLimits {
    /// Hard CPU budget in seconds across the worker's threads.
    /// Currently unsupported on macOS.
    pub cpu_seconds: Option<u64>,
    /// POSIX file-growth ceiling in bytes for writes to individual regular files.
    pub file_size_bytes: Option<u64>,
    /// Maximum process memory in bytes. Currently unsupported on macOS.
    pub memory_bytes: Option<u64>,
}

/// Builds a policy with no user filesystem grants by default.
pub struct SandboxPolicyBuilder(SandboxPolicy);

impl SandboxPolicy {
    /// Begin an opt-in policy. The backend grants Stata and system runtime
    /// access as needed to start, plus a private temporary directory.
    pub fn builder() -> SandboxPolicyBuilder {
        SandboxPolicyBuilder(Self {
            read: Vec::new(),
            write: Vec::new(),
            temp_parent: None,
            network: false,
            subprocesses: false,
            limits: SandboxResourceLimits::default(),
        })
    }
}

impl SandboxPolicyBuilder {
    /// Allow reading an existing file or a directory tree.
    pub fn allow_read(mut self, path: impl Into<PathBuf>) -> Self {
        self.0.read.push(path.into());
        self
    }

    /// Allow reading and writing an existing file or directory tree.
    pub fn allow_write(mut self, path: impl Into<PathBuf>) -> Self {
        self.0.write.push(path.into());
        self
    }

    /// Create the worker's private temporary directory under this existing
    /// host directory. The parent itself receives no access grant.
    pub fn temp_parent(mut self, path: impl Into<PathBuf>) -> Self {
        self.0.temp_parent = Some(path.into());
        self
    }

    /// Request network access. The current macOS backend supports denial only.
    pub fn allow_network(mut self, allow: bool) -> Self {
        self.0.network = allow;
        self
    }

    /// Request external process creation. The current macOS backend supports denial only.
    pub fn allow_subprocesses(mut self, allow: bool) -> Self {
        self.0.subprocesses = allow;
        self
    }

    /// Set optional per-process resource ceilings.
    pub fn resource_limits(mut self, limits: SandboxResourceLimits) -> Self {
        self.0.limits = limits;
        self
    }

    /// Validate resource values. Platform capabilities and paths are checked at launch.
    pub fn build(self) -> io::Result<SandboxPolicy> {
        let limits = self.0.limits;
        if [
            limits.cpu_seconds,
            limits.file_size_bytes,
            limits.memory_bytes,
        ]
        .contains(&Some(0))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sandbox resource limits must be positive",
            ));
        }
        Ok(self.0)
    }
}
