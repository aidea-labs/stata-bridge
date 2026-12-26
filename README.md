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

A `StataSession` can list named graphs in memory and export a snapshot on demand.
Stata does the rendering, including in a Worker without a graph window. PNG,
SVG, and PDF are verified on macOS ARM64 with StataNow MP 19.5.015. The installed
runtime determines format availability, and a rejected export reports Stata's
return code and output.

```rust
use stata_bridge::{GraphExportOptions, GraphFormat, StataError, StataSession};

fn export(session: &mut StataSession) -> Result<(), StataError> {
    for command in ["sysuse auto, clear", "scatter price mpg, name(g1, replace)"] {
        let result = session.execute(command)?;
        assert_eq!(result.return_code, 0, "{}", result.output);
    }
    let graphs = session.list_graphs()?;
    let options = GraphExportOptions {
        format: GraphFormat::Png,
        width: Some(960),
        height: Some(640),
    };
    let artifact = session.export_graph_to("g1", options, "price-mpg.png")?;
    println!("{graphs:?} → {}", artifact.path.display());
    Ok(())
}
```

A graph's case-sensitive name identifies it within the session. Stata assigns
the name `Graph` if the plotting command omits a name. Use Stata's
`name(g1, replace)` to replace a graph and `graph drop g1` to delete it.
Previously exported snapshots are independent of these operations. The Bridge
uses `graph dir, memory` and its stored result `r(list)`, then
`graph display` and `graph export` for native rendering. Export can make
the selected graph current in Stata. Listing and exporting preserve the user's
`r()` results. They share the execution slot with user commands and can return
`Busy`. An export timeout keeps the slot busy until Stata returns.

Exports accept optional pixel dimensions. PDF interprets these at 96 pixels
per inch. Each requested dimension is limited to 8192 and the runtime may
apply additional format-specific constraints.

`export_graph` returns a managed local file, which callers can unlink after
reading. The Worker clears managed exports at orderly exit. The Rust host
also cleans its Worker directory when it reaps a killed Worker.
`export_graph_to` publishes a caller-owned copy that survives exit. The path
is relative to the host. Its parent must exist outside the managed store,
and existing files are protected from replacement. Completed exports are limited to 16 MiB each and
managed storage is limited to 128 files and 128 MiB per Worker. Stata can
temporarily write more while rendering. Exports above the limit are discarded.

### JSON Lines

Protocol version 1 adds `list_graphs` and `export_graph` requests. They reply
with `graph_list` and `graph_export` respectively, or an `error`.

```jsonl
{"version":1,"id":1,"method":"list_graphs"}
{"version":1,"id":2,"method":"export_graph","params":{"name":"g1","options":{"format":"svg","width":960}}}
```

`graph_list` carries `data.graphs` with a `name` per entry. `graph_export`
carries `data.artifact` with `graph.name`, `format`, `mime_type`,
`size_bytes`, `path` and `managed`. Clients read the absolute path on the
same filesystem, then can copy or unlink the file. Direct Worker launchers
that need cleanup after a forced kill can set `STATA_BRIDGE_GRAPH_ROOT` to a
private existing absolute directory they own and remove it after reaping the
process. Clients should use matching Worker and SDK builds for graph requests.

The API does not attribute graph changes to an execution task. A name
comparison cannot detect same-name replacements. PyStata's internal
`_gr_list` tracking reports names from a capture interval and can retain a
name after deletion or report a redisplay. This Bridge queries live graphs
explicitly and uses its existing Stata execution interface.

[Stata graph directory](https://www.stata.com/manuals/g-2graphdir.pdf) ·
[Stata graph export](https://www.stata.com/manuals/g-2graphexport.pdf) ·
[PyStata graphics configuration](https://www.stata.com/python/pystata19/config.html)

## License

[AGPL-3.0 LICENSE](LICENSE)
