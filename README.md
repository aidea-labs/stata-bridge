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

## License

[AGPL-3.0 LICENSE](LICENSE)
