# Stata Bridge
A native Rust bridge for Stata.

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
