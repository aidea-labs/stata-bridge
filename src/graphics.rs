//! Fileless access to editable native Stata graphs and their rendered previews.

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use serde::{Deserialize, Serialize};

use crate::runtime::StataRuntime;

/// Maximum decoded size of a single native graph or preview.
pub const MAX_GRAPH_BYTES: usize = 16 * 1024 * 1024;
const MAX_METADATA_BYTES: usize = 256 * 1024;

/// An opaque name and generation in the Worker that issued it.
///
/// Graph operations preserve handles. An ordinary or streaming Stata command
/// invalidates every previous handle, since arbitrary Stata code can replace
/// an object without changing its name. Reacquire handles after execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeGraphHandle {
    session_id: String,
    generation: u64,
    name: String,
}

impl NativeGraphHandle {
    /// Case-sensitive Stata graph name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Command generation within the issuing Worker session.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Identity of the Worker session that issued this handle.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
}

/// Stata's editable Live GPH representation.
#[derive(Debug, PartialEq, Eq)]
pub struct NativeGraphData {
    /// Exact bytes produced by Stata's Live GPH serializer.
    pub bytes: Vec<u8>,
}

/// A native preview format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphFormat {
    Svg,
    Pdf,
}

impl GraphFormat {
    /// Format name used by Stata's exporter.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Pdf => "pdf",
        }
    }

    /// Internet media type of this preview format.
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Svg => "image/svg+xml",
            Self::Pdf => "application/pdf",
        }
    }
}

/// The rendered bytes of a native graph.
#[derive(Debug, PartialEq, Eq)]
pub struct RenderedGraph {
    pub format: GraphFormat,
    pub bytes: Vec<u8>,
}

/// A subset of graph properties read from Stata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphProperties {
    /// Stata's graph family, for example `twoway`.
    pub family: String,
    /// First title line, empty when the graph has no title.
    pub title: String,
}

/// Supported named marker colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerColor {
    Red,
    Blue,
    Black,
}

impl MarkerColor {
    fn name(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Blue => "blue",
            Self::Black => "black",
        }
    }
}

/// A typed edit on the existing graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum GraphEdit {
    /// Replace the title with a single line of plain text.
    SetTitle(String),
    /// Change the marker fill of the first plot in the first twoway plot region.
    SetFirstPlotMarkerColor(MarkerColor),
}

#[doc(hidden)]
pub struct GraphFailure {
    pub code: &'static str,
    pub message: String,
}

impl GraphFailure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[doc(hidden)]
pub struct GraphStore {
    session_id: String,
    generation: u64,
}

impl GraphStore {
    pub fn new(session_id: [u8; 16]) -> Self {
        Self {
            session_id: format!("{:032x}", u128::from_be_bytes(session_id)),
            generation: 0,
        }
    }

    pub fn invalidate(&mut self) {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("graph generation exhausted");
    }

    /// Reject invalid values before entering Stata or admitting a task.
    pub fn validate(operation: &crate::protocol::GraphicsOperation) -> Result<(), GraphFailure> {
        use crate::protocol::GraphicsOperation as Op;
        let name = match operation {
            Op::Get { name } => Some(name.as_str()),
            _ => operation.handle().map(NativeGraphHandle::name),
        };
        if name.is_some_and(|name| !valid_name(name))
            || operation.handle().is_some_and(|handle| {
                handle.session_id.len() != 32
                    || !handle
                        .session_id
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit())
            })
        {
            return Err(GraphFailure::new(
                "invalid_graphics_params",
                "Invalid graph name or handle",
            ));
        }
        if let Op::Edit {
            edit: GraphEdit::SetTitle(title),
            ..
        } = operation
            && (title.len() > 512
                || title
                    .chars()
                    .any(|ch| ch.is_control() || matches!(ch, '"' | '`' | '$' | '\\' | '{' | '}')))
        {
            return Err(GraphFailure::new(
                "invalid_graphics_params",
                "Title must be a single line of plain text (up to 512 UTF-8 bytes)",
            ));
        }
        Ok(())
    }

    /// # Safety
    /// Invoke only on the runtime's owning thread.
    pub unsafe fn run(
        &self,
        runtime: &mut StataRuntime,
        operation: crate::protocol::GraphicsOperation,
    ) -> Result<crate::protocol::GraphicsOutput, GraphFailure> {
        use crate::protocol::{GraphicsOperation as Op, GraphicsOutput as Out};

        Self::validate(&operation)?;

        let hold = format!("__sb_returns_{}", std::process::id());
        run(
            runtime,
            &format!("_return hold {hold}"),
            "graph_state_error",
        )?;
        let result = (|| {
            if let Some(handle) = operation.handle()
                && (handle.session_id != self.session_id || handle.generation != self.generation)
            {
                return Err(GraphFailure::new(
                    "stale_graph_handle",
                    "Graph handle is for another session or command generation",
                ));
            }
            run(runtime, "quietly graph dir, memory", "graph_list_failed")?;
            let names = macro_bytes(runtime, "st_global(\"r(list)\")")?;
            let names: Vec<_> = names.split_whitespace().collect();
            if matches!(operation, Op::List {}) {
                return Ok(Out::List {
                    graphs: names.into_iter().map(|name| self.handle(name)).collect(),
                });
            }
            let name = match &operation {
                Op::Get { name } => name,
                _ => operation.handle().expect("operation has a graph").name(),
            };
            if !names.contains(&name) {
                return Err(GraphFailure::new(
                    if operation.handle().is_some() {
                        "stale_graph_handle"
                    } else {
                        "graph_not_found"
                    },
                    format!("Graph {name} is no longer in memory"),
                ));
            }
            match operation {
                Op::Get { .. } => Ok(Out::Handle {
                    handle: self.handle(name),
                }),
                Op::Inspect { .. } => {
                    run(
                        runtime,
                        &format!("quietly gs_graphinfo {name}"),
                        "graph_inspect_failed",
                    )?;
                    let family = macro_bytes(runtime, "st_global(\"r(family)\")")?;
                    // Assign via an ado class substitution, then transfer the string with Mata.
                    // Use a request-local name and remove it even if capture fails.
                    let local = format!("__sb_title_{}", std::process::id());
                    run(
                        runtime,
                        &format!("local {local} `\"`.{name}.title.text[1]'\"'"),
                        "graph_inspect_failed",
                    )?;
                    let title = macro_bytes(runtime, &format!("st_local(\"{local}\")"));
                    run(runtime, &format!("local {local}"), "graph_state_error")?;
                    Ok(Out::Properties {
                        properties: GraphProperties {
                            family,
                            title: title?,
                        },
                    })
                }
                Op::Edit { ref edit, .. } => {
                    let edit = match edit {
                        GraphEdit::SetTitle(title) => format!(".title.text = {{\"{title}\"}}"),
                        GraphEdit::SetFirstPlotMarkerColor(color) => format!(
                            ".plotregion1.plot1.style.editstyle marker(fillcolor({})) editcopy",
                            color.name()
                        ),
                    };
                    run(
                        runtime,
                        &format!("quietly graph display {name}"),
                        "graph_display_failed",
                    )?;
                    run(
                        runtime,
                        &format!("quietly gr_edit {edit}"),
                        "graph_edit_failed",
                    )?;
                    Ok(Out::Edited)
                }
                Op::Serialize { .. } => {
                    let snapshot = format!("__sb_save_{}", &self.session_id[..16]);
                    let bytes = serialize_live_graph(runtime, name, &snapshot)?;
                    if !bytes.starts_with(b"StataFileTM:00001:01000:LiveGPH:") {
                        return Err(GraphFailure::new(
                            "invalid_graph_data",
                            "Stata did not produce Live GPH",
                        ));
                    }
                    Ok(Out::Bytes(bytes))
                }
                Op::Render { format, .. } => {
                    run(
                        runtime,
                        &format!("quietly graph display {name}"),
                        "graph_display_failed",
                    )?;
                    let extension = format.extension();
                    let bytes = capture(MAX_GRAPH_BYTES, |path| {
                        run(
                            runtime,
                            &format!(
                                "quietly graph export \"{path}\", as({extension}) name({name}) replace"
                            ),
                            "graph_render_failed",
                        )
                    })?;
                    let valid = match format {
                        GraphFormat::Svg => {
                            bytes.starts_with(b"<?xml")
                                && bytes.trim_ascii_end().ends_with(b"</svg>")
                        }
                        GraphFormat::Pdf => {
                            bytes.starts_with(b"%PDF-")
                                && bytes.trim_ascii_end().ends_with(b"%%EOF")
                        }
                    };
                    if !valid {
                        return Err(GraphFailure::new(
                            "invalid_graph_data",
                            "Stata produced an incomplete preview",
                        ));
                    }
                    Ok(Out::Bytes(bytes))
                }
                Op::List {} => unreachable!(),
            }
        })();
        run(
            runtime,
            &format!("_return restore {hold}"),
            "graph_state_error",
        )?;
        result
    }

    fn handle(&self, name: &str) -> NativeGraphHandle {
        NativeGraphHandle {
            name: name.into(),
            generation: self.generation,
            session_id: self.session_id.clone(),
        }
    }
}

fn serialize_live_graph(
    runtime: &mut StataRuntime,
    name: &str,
    snapshot: &str,
) -> Result<Vec<u8>, GraphFailure> {
    let code = "graph_state_error";
    run(runtime, &format!(".{snapshot} = .null.new"), code)?;
    let result = (|| {
        // Assign between native class fields. The caller's filename is never
        // interpolated into an executable Stata command.
        for command in [
            format!(".{snapshot}.Declare string filename"),
            format!(".{snapshot}.Declare double dirty"),
            format!(".{snapshot}.filename = .{name}.filename"),
            format!(".{snapshot}.dirty = .{name}.dirty"),
        ] {
            run(runtime, &command, code)?;
        }

        let data = capture(MAX_GRAPH_BYTES, |path| {
            run(
                runtime,
                &format!("quietly graph save {name} \"{path}\", replace"),
                "graph_serialize_failed",
            )
        });
        // A failed or oversized save can still have executed the native
        // command. Finish restoration before publishing any terminal result.
        let filename = run(
            runtime,
            &format!(".{name}.filename = .{snapshot}.filename"),
            code,
        );
        let dirty = run(runtime, &format!(".{name}.dirty = .{snapshot}.dirty"), code);
        let notify = run(runtime, "_gedi dirtychanged", code);
        filename.and(dirty).and(notify)?;
        data
    })();
    let cleanup = run(runtime, &format!("classutil drop {snapshot}"), code);
    cleanup?;
    result
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.chars().all(|ch| {
            ch == '_'
                || ch.is_ascii_alphanumeric()
                || (!ch.is_ascii() && !ch.is_whitespace() && !ch.is_control())
        })
}

fn macro_bytes(runtime: &mut StataRuntime, expression: &str) -> Result<String, GraphFailure> {
    let handle = format!("__sb_pipe_{}", std::process::id());
    let bytes = capture(MAX_METADATA_BYTES, |path| {
        let result = run(
            runtime,
            &format!(
                "mata: {handle}=fopen(\"{path}\", \"w\"); fwrite({handle}, {expression}); fclose({handle})"
            ),
            "graph_metadata_failed",
        );
        let _ = run(
            runtime,
            &format!("mata: mata drop {handle}"),
            "graph_metadata_failed",
        );
        result
    })?;
    String::from_utf8(bytes)
        .map_err(|error| GraphFailure::new("graph_metadata_failed", error.to_string()))
}

fn run(
    runtime: &mut StataRuntime,
    command: &str,
    code: &'static str,
) -> Result<String, GraphFailure> {
    // Only GraphStore's owning-thread operations call this.
    let result = unsafe { runtime.execute(command) }
        .map_err(|error| GraphFailure::new(code, error.to_string()))?;
    if result.return_code != 0 {
        return Err(GraphFailure::new(
            code,
            format!(
                "Stata returned r({}): {}",
                result.return_code,
                result.output.trim()
            ),
        ));
    }
    Ok(result.output)
}

fn capture(
    limit: usize,
    produce: impl FnOnce(&str) -> Result<String, GraphFailure>,
) -> Result<Vec<u8>, GraphFailure> {
    let pipe_error = |error: io::Error| GraphFailure::new("graph_pipe_error", error.to_string());
    let mut descriptors = [0; 2];
    if unsafe { libc::pipe(descriptors.as_mut_ptr()) } != 0 {
        return Err(pipe_error(io::Error::last_os_error()));
    }
    // Both descriptors are owned, including on configuration or command failure.
    let [read, write] = descriptors.map(|fd| unsafe { File::from_raw_fd(fd) });
    for fd in descriptors {
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
            return Err(pipe_error(io::Error::last_os_error()));
        }
    }
    crate::worker::set_nonblocking(&read).map_err(pipe_error)?;
    let stopped = AtomicBool::new(false);
    thread::scope(|scope| {
        let stopped = &stopped;
        let reader = thread::Builder::new()
            .name("stata-graph-pipe".into())
            .spawn_scoped(scope, move || drain(read, limit, stopped))
            .map_err(pipe_error)?;
        // A dotted path prevents graph save from appending a .gph suffix.
        let result = produce(&format!("/dev/fd/./{}", write.as_raw_fd()));
        drop(write);
        stopped.store(true, Ordering::Release);
        let bytes = reader
            .join()
            .map_err(|_| GraphFailure::new("graph_pipe_error", "Graph pipe reader failed"))?;
        result?;
        bytes.map_err(|error| {
            if error.kind() == io::ErrorKind::FileTooLarge {
                GraphFailure::new(
                    "graph_too_large",
                    format!("Graph output exceeds {limit} bytes"),
                )
            } else {
                pipe_error(error)
            }
        })
    })
}

fn drain(mut reader: File, limit: usize, stopped: &AtomicBool) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut oversized = false;
    let mut finished = false;
    let mut buffer = [0; 32 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                oversized |= read > limit - bytes.len();
                if !oversized {
                    bytes.extend_from_slice(&buffer[..read]);
                }
                // Keep draining an oversized payload so Stata can finish writing.
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if finished {
                    // The producer has returned and released its descriptor.
                    // A duplicate writer must not keep the operation busy.
                    return Err(io::Error::other("Stata left the graph pipe open"));
                }
                // Read again after observing completion, since the last write
                // can land between a nonblocking read and the completion flag.
                finished = stopped.load(Ordering::Acquire);
                if !finished {
                    wait_readable(reader.as_raw_fd())?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    if oversized {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(bytes)
}

fn wait_readable(fd: RawFd) -> io::Result<()> {
    let mut poll = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    if unsafe { libc::poll(&mut poll, 1, 50) } < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(())
}
