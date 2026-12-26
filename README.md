# Stata Bridge

A native Rust bridge for Stata.

## Live command output

Use `StataSession::execute_streaming` to display output from a running Stata
command. The returned `StataTask` can be waited on or interrupted from a
different thread. The `StataOutput` has one consumer.

```rust
use stata_bridge::{StataError, StataResult, StataSession};

fn run(session: &mut StataSession) -> Result<StataResult, StataError> {
    let (task, mut output) = session.execute_streaming("do analysis.do")?;
    // A UI's Stop action can call interrupt() on a clone of task.
    while let Some(chunk) = output.next_chunk()? {
        print!("{}", chunk.output);
    }
    task.wait()
}
```

`next_chunk_timeout` lets an application set its own read timeout and retry.
A chunk can contain several lines or part of a line. The successful
`StataResult.output` contains the entire transcript, including text already
delivered as chunks. Use that result directly when saving the transcript.
A nonzero Stata return code, including a soft break, is still an execution
result. A transport or capture failure can follow already delivered chunks.
Dropping the output consumer keeps the command running. For ordinary blocking
execution, use `StataSession::execute`.

### Worker protocol

The JSON Lines protocol stays at version 1. On Ready, the worker advertises
`message.streaming_protocol_version: 1` when the verified runtime supports
the streaming protocol with `output_end`. A missing or different version
prevents the host from sending a streaming command. The legacy
`message.streaming` flag still indicates native streaming capability. It
does not select a protocol.

An `execute_streaming` request must select the same version in
`params.streaming_protocol_version`, along with `task_id` and `command`.
A missing or incompatible version returns `unsupported_streaming_protocol`
before the worker admits the task. Both ends continue to support ordinary
`execute` on that connection. There is no unversioned streaming mode.

A compatible request receives `output_chunk` events with `task_id`, zero-based
`sequence`, and `output`. The per-task order is `task_started`, zero or more
`output_chunk` events, then `output_end` and the final `execution` response.
`output_end` carries the task ID and next expected sequence, including zero for
an empty stream. The worker sends it after draining the native buffer. A
submission or capture failure can return an `error` response without a
terminator. Ordinary `execute` requests never receive an `output_end`. See the
[version-1 JSON Lines examples](tests/fixtures/streaming-v1.jsonl).

The streaming capture limit is 8 MiB of UTF-8 text and 65,536 fragments per task.
A task exceeding the limit returns the `output_limit` worker error after native
execution ends. Session background reading lets a caller wait or send a break
without draining the chunks first. The worker keeps control replies in a bounded
queue and pauses request reading when that queue fills. Replies resume as the
host reads from the pipe. Task output uses a separate bounded queue, so chunk
traffic cannot consume the control queue's slots. The final execution response
follows every chunk for its task. An `interrupt_accepted` reply can overtake
queued chunks but always follows `task_started` for the same task.

A raw client shares one JSON Lines pipe for all replies. The worker can switch
between control and output at frame boundaries. If writing any frame fails or
takes longer than 10 seconds, the worker closes the connection and exits with a
failure status. The Session reports the broken connection as `WorkerExited`.

### Native behavior

Streaming is enabled on macOS ARM64 for the tested StataNow MP 19.5.015
universal library with SHA-256
`0837414ba28284a3ed6be0eab8405aa8dcb50e7696911d8d3e9bff3dea2fd944`.
The bridge fingerprints the file through a descriptor kept open during loading
and checks that macOS mapped each required native function from that file.
If verification fails, synchronous execution remains available when the
library implements the synchronous interface. The fingerprint identifies the
build used in the tests. Native threading behavior still depends on Stata.

Stata runs on its existing main thread. One output thread drains
`StataSO_GetOutputBuffer` about every 15 ms and once after execution returns.
The installed PyStata uses an output thread with the same polling interval,
and the installed library serializes reads and appends with its own semaphore.
The Rust thread copies each returned string before its next call. Buffer
clear, resize, initialization, and shutdown stay on the runtime thread.
Other builds require independent validation. [PyStata streaming documentation](https://www.stata.com/python/pystata19/notebook/Magic%20Commands3.html)

Stata's buffered output is distinct from process stdout. The native buffer
can discard old lines when it fills, and the C interface has no overflow
indicator. The worker gives the native buffer more room than the bridge's
per-task limit, but an extreme burst that fills the native buffer between
reads can still be truncated upstream. The C getter also uses NUL-terminated
strings.

## Native graphics

Use a session-scoped handle to inspect and edit a named graph, copy out the
editable Live GPH, or render an SVG or PDF preview in memory. Graphics is
enabled for the verified macOS ARM64 StataNow MP 19.5.015 runtime.
Check `session.supports_graphics()` before exposing the feature in a UI.

```rust
use stata_bridge::{GraphEdit, GraphFormat, MarkerColor, StataError, StataSession};

fn preview(session: &mut StataSession) -> Result<Vec<u8>, StataError> {
    for command in ["sysuse auto, clear", "scatter price mpg, name(g1, replace)"] {
        let result = session.execute(command)?;
        assert_eq!(result.return_code, 0, "{}", result.output);
    }
    let graph = session.get_graph("g1")?;
    let properties = session.inspect_graph(&graph)?;
    println!("Graph family: {}", properties.family);
    session.edit_graph(&graph, GraphEdit::SetTitle("Price and fuel economy".into()))?;
    session.edit_graph(&graph, GraphEdit::SetFirstPlotMarkerColor(MarkerColor::Red))?;
    let native = session.serialize_graph(&graph)?;
    assert!(!native.bytes.is_empty());
    Ok(session.render_graph(&graph, GraphFormat::Svg)?.bytes)
}
```

A handle identifies a Worker session, command generation and case-sensitive
graph name. It remains valid through Graphics calls. Reacquire handles after
any synchronous or streaming Stata command, which may replace, rename or
delete a graph. The Worker rejects stale handles and handles from another
session. Inspection exposes the graph family and first title line. Editing
supports a single line of plain title text and a named marker fill for the
first plot in the first twoway plot region. The verified marker-edit target
is a scatterplot. The rest of the Graph Editor property tree is outside the
MVP.

Stata writes Live GPH, SVG and PDF through an anonymous pipe. Clients get
bytes and may save them themselves. Graphics commands run in the same
execution slot as ordinary commands. A busy session rejects additional work.
An admitted Graphics operation continues draining after a caller timeout.
Task interrupts apply to ordinary and streaming Stata commands. Shutdown
drains the admitted Graphics operation under the existing worker deadline.

Preview and edit can make the target the current Stata graph. Live GPH
serialization saves and restores the original filename and dirty flag in
Stata before reporting success or failure. A caller timeout leaves an
admitted operation draining and running that restoration. Live GPH includes
plotted data and is distinct from
rendered previews. There is no fileless restore API or native PNG/JPEG output
in this version. See the [native communication research](docs/native-graphics-communication.md).

### Graphics protocol

The worker advertises optional `message.graphics_protocol_version: 2` on
Ready. API clients check that field before sending a Graphics request. A
missing or incompatible version disables Graphics on that connection,
including Graphics v1 Workers. The global JSON Lines version and the
Streaming protocol remain at version 1.

```jsonl
{"version":1,"id":1,"method":"graphics","params":{"graphics_protocol_version":2,"operation":"list"}}
{"version":1,"id":2,"method":"graphics","params":{"graphics_protocol_version":2,"operation":"get","name":"g1"}}
```

The final response has type `graphics` (or `error`). The `data.operation`
discriminator is `list`, `handle`, `properties`, `edited` or `binary`.
Send a returned handle back unchanged for `inspect`, `edit`, `serialize`
or `render`. Render takes a `format` of `svg` or `pdf`. The `edit` field
takes a tagged operation such as `{"type":"set_title","value":"New title"}`.
Extra fields and malformed Graphics parameters return structured errors before
any graph commands run.

A successful binary reply consists of one or more `graph_chunk` events,
exactly one `graph_end` event and the final `graphics` response. Chunk events
carry `request_id`, zero-based `sequence` and `base64`. The end event
contains the request ID, `next_sequence` (the chunk count), decoded `size`
and the 32-byte `sha256` array. The final response repeats size and digest.
The Host validates the entire sequence before returning bytes. A premature
response, duplicate ending or data after the end is a protocol error. An
error response from Stata ends a failed transfer without data. The decoded
limit is 16 MiB with chunks up to 32 KiB. The Worker drains oversized native
output without retaining it, then returns `graph_too_large`.

Raw clients should drain the connection during a transfer. Control replies
can appear between frames. An interrupted pipe or lost Worker invalidates
an incomplete result. Either peer closes the connection when receiving a
JSON Lines frame larger than 64 MiB, excluding the newline. The reader
rejects the frame at the limit without reading the remainder. The cap
accommodates the full Streaming transcript, including JSON string escaping.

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

Sandboxed workers support streaming on the tested Stata runtime. The
fileless native Graphics API is unavailable in sandboxed sessions because
it reopens pipe descriptors through `/dev/fd`. Use `supports_graphics()`
to check the session capability.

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
