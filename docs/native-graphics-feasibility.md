# Native Stata graphics feasibility

**Decision pending.** StataNow MP 19.5.015 can save and restore editable live GPH and render PNG, JPEG, SVG and PDF headlessly. On the tested macOS ARM64 build, an anonymous pipe also accepts Stata's live GPH, SVG and PDF output. I found no documented or verified way to restore live GPH from memory or to render native PNG and JPEG to memory with this runtime. The complete file-free design has therefore reached the requested approval gate. This commit records the experiments and a proposed design. The production Graphics and Streaming code remains at the existing PR implementation.

## What is a native graph?

A name in `graph dir, memory` addresses an object in the current Stata process. Stata's installed `gr_dir.ado` returns `r(list)` from the graphics registry. `gr_current.ado` resolves the current graph and handles name replacement. `classutil describe .g1` identified a `twowaygraph_g` with styles, axes, plot regions, a title and sersets, which are the plotted data arranged per series. Inspecting `.g1.title` showed a `sized_textbox` with a text array and a textbox style. For one graph, the native object key stayed the same through title editing and renaming, changed on replacement, and was different on a copy. Drop followed by recreation also returned a different key in that experiment. This is not a guarantee of lifetime-unique graph identities or revision notification. [Graph directory](https://www.stata.com/manuals/g-2graphdir.pdf) · [Ado class programming](https://www.stata.com/manuals/pclass.pdf) · [Class inspection](https://www.stata.com/manuals/pclassutil.pdf)

Live GPH is Stata's editable interchange representation. The sample began with the `StataFileTM` live GPH header and reported graph and class format version 8. The stock saver writes the header and serializes sersets, scheme, graph and grid components. The stock reader rebuilds Stata class objects and their references from those records. The sample contains binary data, graph construction records and edit records. The original drawing command is header metadata. The restore in this experiment did not run that command or load its dataset. A GPH may expose plotted observations and source metadata, so handle the bytes as research data. Treat arbitrary GPH or GREC imports as trusted-input operations until the load boundary is designed and reviewed. As-is GPH contains a frozen rendering record and Stata documents it as non-editable. The older Stata 7 format is a third format. [GPH formats and sersets](https://www.stata.com/manuals/g-4conceptgphfiles.pdf) · [Save](https://www.stata.com/manuals/g-2graphsave.pdf) · [Restore](https://www.stata.com/manuals/g-2graphuse.pdf)

## What worked on the real runtime

The source Worker drew a scatter plus fitted line using Stata's auto dataset. A second Worker began with zero observations and an empty graph list. After opening the live GPH under a new name, it still had zero observations. Stata reported 74 price/MPG observations and a separate fitted-line series in the restored graph's sersets.

On that restored object, `gr_edit` replaced the title and updated marker fill, axis tick-label styling and legend title. The title and red marker fill were present in the new SVG, and the saved live GPH retained the edits when restored again. A separate recorded title edit applied with `graph play` appeared in the next SVG. The recording was generated for the test using Stata's installed recorder header writer and object operations. It is a sequence of edits on an existing graph. It cannot restore a graph on its own. The installed `gr_edit.ado` routes an object path through `_gm_edit` and invokes `gr_draw` to redraw. Those paths and edit commands worked for the tested graph family. They are not a stable, universal Graph Editor API. [Graph Editor and Object Browser](https://www.stata.com/manuals/g-1grapheditor.pdf) · [Recording playback](https://www.stata.com/manuals/g-2graphplay.pdf) · [StataCorp Statalist title-edit example](https://www.stata.com/statalist/archive/2014-03/msg00719.html)

| Operation on this build | Ordinary file | Anonymous pipe via inherited descriptor |
| --- | --- | --- |
| Save editable live GPH | Works | Works. The captured bytes opened and remained editable after writing them to a file in a fresh Worker. |
| Restore editable live GPH | Works in a fresh Worker with no dataset | `graph use` returned `r(601)`. Stata's low-level file reader could read bytes from the pipe, but `file seek` failed with `r(198)`. |
| Render SVG and PDF | Works | Works. The captured SVG parsed as XML and the PDF had a complete PDF header and trailer. |
| Render PNG and JPEG | Works. Both decoded through macOS ImageIO via `sips`. | Both returned `r(198)` with zero bytes written. |

File exports from the restored object were checked with `sips`, `xmllint`, and `pdfinfo`. The pipe exit tests used a separate pipe for each format and drained it concurrently. The output directory stayed empty. The local descriptor spelling `/dev/fd/./N` supplies a dot to the live saver without naming a regular file. This is an observed implementation detail, not a Stata API contract. The loader in `gs_filetype.ado` checks the last path component for a suffix, reopens the input to examine its format and header, and `gr_read.ado` queries file position while loading. An ordinary pipe cannot be rewound. The PNG and JPEG experiments establish the failure on a pipe, not the renderer's internal reason. A RAM disk still provides file semantics and would require a separate decision. [Graph export](https://www.stata.com/manuals/g-2graphexport.pdf)

## Native interface survey

- The installed library exposes the `StataSO_*` entry points already used by Bridge for initialization, command execution, text output, interruption and shutdown. The exported wrapper set and the reviewed sources provided no supported graph-object byte-buffer getter, loader or all-format memory renderer. No undocumented FFI was called. The symbol inventory is corroborating evidence, not proof that the proprietary runtime has no internal implementation.
- Installed PyStata `ipython/grdisplay.py` reads tracking names using SFI, redisplays the named graph and calls the Stata exporter with SVG, PNG or PDF paths. It does not expose the live object payload. Stata All in One's `graphs.js` uses command-level graph tracking and file exports. It also has an SVG-to-raster fallback in its extension. That fallback cannot establish native PNG or JPEG support. [PyStata configuration](https://www.stata.com/python/pystata19/config.html) · [Stata All in One source reviewed](https://github.com/ZihaoVistonWang/stata-all-in-one/blob/51530896cdb209f2c0db657009ee1f545c21464e/src/modules/runCode/embeddedConsole/graphs.js)
- Direct structured retrieval of `r(list)` was verified via the official PyStata SFI `Macro.getGlobal` on eight 31-character graph names with default line width and `rmsg on`. The same Worker-level `display` and Mata `printf` experiments wrapped the names mid-token and added timing text. A Rust-side structured accessor still needs to be validated. One candidate is the documented C plugin interface, which provides macro access through Stata's supported plugin entry point. [SFI Macro API](https://www.stata.com/python/api19/Macro.html) · [Stata plugin interface](https://www.stata.com/plugins/)

## Proposed design, pending approval

- **Session handle.** Use an opaque Bridge session ID and graph ID, with name as a display/lookup field. Recheck the graph's runtime identity on the owning thread before acting. A verified replacement or deletion invalidates the old handle. Check identity behavior for aliases, rename, drop, arbitrary Stata commands and key reuse before guaranteeing it. The revision should count Bridge edits. Changes made through arbitrary Stata commands need detection or explicit refresh semantics. Even an in-place `gr_edit` left the native dirty flag unchanged in one test.
- **Portable editable object.** Use opaque live GPH bytes with a format/version designation. Only Stata should parse and restore them. Deserialize into an unused or explicitly replaceable name and resolve a fresh handle in the destination Session. `graph save` updates the source graph's filename and dirty state, so assess whether to snapshot a copy to avoid those side effects. Keep rendered bytes separately typed with their output format and media type. Expose GPH via serialization or a separately typed export variant.
- **API shape.** `list_graphs`, `get_graph` and `delete_graph` manage live handles. `serialize_graph` and `deserialize_graph` exchange editable bytes. `inspect_graph` returns stable, typed metadata and a supported element/property subset. `edit_graph` dispatches typed edits, beginning with title text and with no arbitrary editor-command forwarding. `render_graph` returns a byte vector such as SVG, PNG, JPEG or PDF, and callers may save any output themselves. A complete editor needs broader graph-family coverage, property discovery, stable selection paths, redraw/undo semantics, error recovery and tests for partial or simultaneous edits.

### Binary IPC

The proposed first implementation is **negotiated bounded Base64 chunks on the existing JSON Lines connection**. Base64 is wire encoding. Rust callers get `Vec<u8>`, Python could get `bytes` and TypeScript could get `Uint8Array`. An optional Graphics version on Ready follows the existing streaming negotiation pattern without changing protocol v1. The Host rejects Graphics locally when the version is absent or incompatible, and normal execution can continue. A Graphics request also selects the advertised version. A recognized Graphics envelope with a valid request ID but invalid parameters should return a structured error. Validate shape and frame size before allocating or admitting work.

| Wire strategy | Trade-off |
| --- | --- |
| One Base64 reply | Simple but a 16 MiB payload becomes about 21.33 MiB before JSON. One long frame occupies the writer, delaying control messages. |
| Bounded Base64 chunks | Preserves JSON Lines framing and leaves boundaries for control traffic. It costs about one third more bytes than raw and requires sequence tracking. |
| Length-prefixed raw binary on the current stream | Removes encoding overhead. A mixed framing mode changes the reader and adds compatibility and stream-recovery work. |
| Separate binary channel | Separates bulk data from control and avoids encoding overhead. It requires setup, lifetime coordination, cancellation and transfer correlation across channels, and is harder to transport to a remote Worker. |

A local Python measurement encoded and decoded a 16 MiB buffer constructed by repeating the probe's native GPH bytes. One frame took about 124 ms and peaked at 80 MiB in traced transient allocations. Processing 32 KiB at a time took about 118 ms, added about 7.2 KiB of wire overhead and peaked at about 0.23 MiB in traced transient allocations. The latter consumer discarded each chunk. An SDK returning a vector still retains the 16 MiB result. This is a local serialization measurement, not a Stata or end-to-end IPC benchmark.

For implementation, start with at most one admitted Graphics operation, a bounded frame size, and a per-object limit such as 16 MiB. The first message declares request ID, graph identity when relevant, format and total size. Chunks carry the request ID and monotonically increasing sequence. Completion checks exact decoded byte count and an integrity digest. Uploads are admitted to Stata only after complete validation. Use bounded queues and the existing outbox's control scheduling so a draining client can receive control traffic between chunks. A stalled consumer can still block a pipe write. Use timeouts and the existing terminal/reap behavior for that case. Early EOF or Worker exit discards an incomplete transfer. Keep graph calls serialized with Stata commands. Native interruption of a Graphics operation needs separate verification before advertising it. Shutdown drains or discards an admitted transfer under its existing deadline. Preserve synchronous execution and Streaming v1 behavior.

### Prior review status

| Issue | Evidence or planned fix | Status |
| --- | --- | --- |
| P1 graph name wrapping | Real runtime reproduced the wrapping; structured SFI read returned all eight exact names. | Rust accessor and integration test pending. |
| P1 capability negotiation | Optional Graphics version on Ready plus request selection; test a new Host with an old Worker before admission. | Pending. |
| P2 invalid parameters exit the Worker | An identifiable `export_graph` with ID 42 and an invalid format exited the real Worker with code 1 and no response. Decode the request envelope before Graphics parameters. | Reproduced, fix pending. |
| P2 temporary directory blocks synchronous use | Current spawn makes the graph root before starting any Worker. Remove that precondition. Any approved staging must be scoped to Graphics operations in the Worker. | Confirmed by code inspection, fix pending. |

## Baseline and remaining acceptance

On macOS 26.4 ARM64 with StataNow MP 19.5.015, the reproducible probe passed. The existing branch also passed `cargo check --all-targets`, `cargo test` and `cargo test --tests -- --ignored --test-threads=1` with the licensed runtime. Those existing tests cover Streaming, synchronous execution, interrupts, shutdown and the old Graphics export path. They do not establish a new Graphics IPC, SDK API, import validation or Graphics and Streaming interoperability. No production edits or fixes from the prior review are included in this report commit.

## Maintainer decision

1. **Keep the fully file-free requirement.** Pause the redesign and request a supported, versioned Stata byte-buffer import/render interface from StataCorp. The anonymous-pipe findings are useful experiments but do not complete this design.
2. **Approve Worker-local staging for native operations that require it.** The Worker may use private, bounded, on-demand files for Stata's restore and native rendering calls and send bytes to the Host over IPC. No file path would be delivered or shared across processes or machines. This is the practical path to a portable editable object and all five formats on the tested runtime. It needs explicit approval because it relaxes the generation/restore/render requirement.

Reproduce the core experiments from this worktree as follows. The probe uses the normal Bridge execution protocol, launches real Stata Workers and cleans up its scratch directory. It makes no changes to production code.

```sh
cargo build --bin stata-worker
STATA_APP_PATH=/Applications/StataNow/StataMP.app \
  python3 docs/experiments/native_graph_probe.py target/debug/stata-worker
```
