# Stata Bridge
A native Rust bridge for Stata.

## License
[AGPL-3.0 LICENSE](LICENSE)

## Sandboxed Stata workers on macOS

Use the bundled `stata-worker` executable from the same build as the library.
Create a policy for each worker and attach the resulting worker to a session.

```rust
use std::path::Path;
use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery};
use stata_bridge::sandbox::{SandboxPolicy, SandboxResourceLimits};
use stata_bridge::worker::{StataWorker, StataWorkerConfig};
use stata_bridge::StataSession;

fn run(app: &Path, worker: &Path, data: &Path, workspace: &Path)
    -> Result<(), Box<dyn std::error::Error>>
{
    let install = StataDiscovery.discover_from_path(app).ok_or("Stata not found")?;
    let policy = SandboxPolicy::builder()
        .allow_read(data)
        .allow_write(workspace)
        .allow_network(false)
        .resource_limits(SandboxResourceLimits {
            file_size_bytes: Some(64 * 1024 * 1024),
            ..Default::default()
        })
        .build()?;

    let mut config = StataWorkerConfig::new(worker, install);
    config.current_dir = Some(workspace.into());
    let worker = StataWorker::spawn_sandboxed(&config.with_sandbox(policy))?;
    let mut session = StataSession::new(worker)?;
    let result = session.execute("display 1+1")?;
    println!("{}", result.output);
    session.shutdown()?;
    Ok(())
}
```

### Policy and compatibility

| Setting | macOS backend |
| --- | --- |
| File access | Read existing files or trees with `allow_read`. Use `allow_write` for read/write access. New output files need a writable directory grant. |
| Built-in access | Read the configured Stata installation, executable, library, and license, plus system libraries under `/System/Library` and `/usr/lib`. Read and write data on `/dev/null`. |
| Working directory | Set `StataWorkerConfig::current_dir` to select the start directory. Grant access to that directory separately. It defaults to the worker's private scratch directory. |
| Temporary files | The worker gets a private scratch directory for `HOME`, `TMPDIR`, and `STATATMP`. Use `temp_parent` to choose where Bridge creates it. |
| Network and external programs | Denied by default. Requests to enable either return `io::ErrorKind::Unsupported`. |
| Resources | `file_size_bytes` applies POSIX `RLIMIT_FSIZE` to the worker. A hard CPU budget, a memory ceiling, disk quotas, and process-tree budgets are unsupported. |

The backend calls the legacy Seatbelt initializer in the worker before Stata
loads. The kernel enforces a default-deny profile during file operations,
including resolution of symlinks and path aliases. The worker starts with a
clean environment and closes inherited descriptors other than its IPC streams
and stderr, which is redirected to `/dev/null`. Sandbox activation has a
separate startup confirmation. Failure aborts the launch.

Treat the worker executable, Stata installation, and policy as trusted inputs.
Directory grants authorize trees by path and include files already reachable
through hard links inside those trees. Use trusted, stable grant roots and
scratch parents, and keep unrelated workers' grants disjoint. The profile
blocks creating hard links, which can also block Stata features that rely
on link-based file operations. Bridge removes the scratch directory after
reaping the worker. Permissions can prevent cleanup, and a forced exit of
the host can leave the scratch directory behind.

Validation covers macOS 26.4 ARM64 and StataNow MP 19.5.015. Other macOS and
Stata releases require validation. Stata features that rely on additional OS
services can fail under this policy. On the tested installation,
`import delimited` failed to initialize Java, while `insheet` read the local
CSV fixture. The built-in HTTP `copy` command exited the worker while
initializing its network client and left an empty destination. The controlled
endpoint received no connection. Arbitrary native plugins run inside the worker and can access
its memory and IPC. The policy provides OS access controls with the
worker's existing user identity and kernel.

### Backend notes

- Seatbelt supports per-launch path rules. The independent `sandbox-exec`
  probe applied the profile before the executable started, requiring extra
  launch permissions. Applying it in the trusted Rust worker avoids that
  startup dependency and permits denying all later execs. Both interfaces
  are deprecated, and the custom profile interface has no stable public
  contract. [sandbox-exec(1)](https://man.freebsd.org/cgi/man.cgi?manpath=macOS+26.7&query=sandbox-exec&sektion=1),
  [sandbox_init(3)](https://man.freebsd.org/cgi/man.cgi?manpath=macOS+26.7&query=sandbox_init&sektion=3)
- Apple App Sandbox uses code-signed entitlements to define the app's
  baseline permissions, with user-mediated grants for additional files.
  That distribution model would require a signed host/helper integration to
  deliver this per-worker API. [Configuring App Sandbox](https://developer.apple.com/documentation/xcode/configuring-the-macos-app-sandbox),
  [Accessing files](https://developer.apple.com/documentation/security/accessing-files-from-the-macos-app-sandbox)
- In a separate Darwin experiment, `RLIMIT_CPU` delivered `SIGXCPU`
  with the default signal disposition. A process ignoring it continued
  running even with equal soft and hard values, so CPU budgets are rejected.
  [Apple setrlimit(2)](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/setrlimit.2.html)
- A Linux backend could combine mount, PID, and network namespaces
  (potentially through bubblewrap), Landlock for supported access rules,
  seccomp to narrow the available syscalls, and cgroups for aggregate
  resources and lifecycle. [bubblewrap](https://github.com/containers/bubblewrap),
  [Landlock](https://www.kernel.org/doc/html/latest/userspace-api/landlock.html),
  [seccomp](https://www.kernel.org/doc/html/latest/userspace-api/seccomp_filter.html),
  [cgroup v2](https://www.kernel.org/doc/html/latest/admin-guide/cgroup-v2.html)
- A Windows backend could pair AppContainer, which declares resource
  capabilities, with a Job Object to limit and reap a group of processes.
  A Restricted Token reduces token privileges and access to objects with
  access-control lists. [AppContainer](https://learn.microsoft.com/en-us/windows/win32/secauthz/appcontainer-isolation),
  [Restricted Tokens](https://learn.microsoft.com/en-us/windows/win32/secauthz/restricted-tokens),
  [Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)

Run the real-runtime sandbox tests with a licensed installation and the
macOS command-line compiler.

```sh
STATA_APP_PATH=/path/to/StataMP.app cargo test --test sandbox -- --include-ignored
```
