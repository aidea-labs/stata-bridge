//! Metadata and export options for Stata's native in-memory graphs.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tempfile::{Builder, TempDir};

use crate::runtime::StataRuntime;

/// Maximum size of a completed graph export.
pub const MAX_GRAPH_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum combined size of the managed graph files in one worker.
pub const MAX_GRAPH_STORE_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum number of retained managed graph files in one worker.
pub const MAX_MANAGED_GRAPHS: usize = 128;
/// Maximum explicitly requested width or height, in pixels.
pub const MAX_GRAPH_DIMENSION: u32 = 8192;

pub(crate) const GRAPH_ROOT_ENV: &str = "STATA_BRIDGE_GRAPH_ROOT";

/// An in-memory graph. Its case-sensitive name identifies it within a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphInfo {
    /// Stata graph name, including the default name `Graph`.
    pub name: String,
}

/// Output formats requested from Stata's native renderer.
///
/// Availability is determined by the installed Stata runtime.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphFormat {
    /// Portable Network Graphics.
    Png,
    /// Scalable Vector Graphics.
    #[default]
    Svg,
    /// Portable Document Format.
    Pdf,
}

impl GraphFormat {
    /// Extension without a leading dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Svg => "svg",
            Self::Pdf => "pdf",
        }
    }

    /// Internet media type of an export in this format.
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Svg => "image/svg+xml",
            Self::Pdf => "application/pdf",
        }
    }
}

/// Native export format and optional dimensions.
///
/// PNG and SVG dimensions are pixels. PDF dimensions are converted to inches
/// at 96 pixels per inch. Unspecified dimensions use Stata's defaults.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GraphExportOptions {
    /// Format to request. The default is SVG.
    pub format: GraphFormat,
    /// Requested width, from 1 through [MAX_GRAPH_DIMENSION].
    pub width: Option<u32>,
    /// Requested height, from 1 through [MAX_GRAPH_DIMENSION].
    pub height: Option<u32>,
}

impl GraphExportOptions {
    fn native_size_options(self) -> Result<String, GraphFailure> {
        let mut options = String::new();
        for (dimension, pixels) in [("width", self.width), ("height", self.height)] {
            let Some(pixels) = pixels else { continue };
            if !(1..=MAX_GRAPH_DIMENSION).contains(&pixels) {
                return Err(GraphFailure::new(
                    "invalid_graph_options",
                    format!("{dimension} must be between 1 and {MAX_GRAPH_DIMENSION} pixels"),
                ));
            }
            match self.format {
                GraphFormat::Png => options.push_str(&format!(" {dimension}({pixels})")),
                GraphFormat::Svg => options.push_str(&format!(" {dimension}({pixels}px)")),
                GraphFormat::Pdf => {
                    let axis = if dimension == "width" {
                        "xsize"
                    } else {
                        "ysize"
                    };
                    options.push_str(&format!(" {axis}({:.6})", f64::from(pixels) / 96.0));
                }
            }
        }
        Ok(options)
    }
}

/// A snapshot exported by Stata, accessible on the local filesystem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphArtifact {
    /// The graph that was exported.
    pub graph: GraphInfo,
    /// Native file format.
    pub format: GraphFormat,
    /// Internet media type.
    pub mime_type: String,
    /// Size of the export in bytes.
    pub size_bytes: u64,
    /// Absolute path to the exported file.
    pub path: PathBuf,
    /// Managed files expire with the worker. Clients may unlink them sooner.
    /// Caller-owned files remain on disk until the caller removes them.
    pub managed: bool,
}

impl GraphArtifact {
    pub(crate) fn persist(mut self, destination: &Path, graph_root: &Path) -> io::Result<Self> {
        // Release the managed snapshot even when publishing the copy fails.
        let source = tempfile::TempPath::try_from_path(&self.path)?;
        let destination = std::path::absolute(destination)?;
        let parent = destination
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected a file path"))?;
        let parent = parent.canonicalize()?;
        if parent.starts_with(graph_root) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "caller-owned graph must be saved outside the managed graph directory",
            ));
        }
        let mut staged = Builder::new()
            .prefix(".stata-graph-")
            .tempfile_in(&parent)?;
        let copied = io::copy(&mut File::open(&source)?, &mut staged)?;
        if copied != self.size_bytes {
            return Err(io::Error::other(
                "graph artifact size changed before publishing",
            ));
        }
        staged.persist_noclobber(&destination)?;
        self.path = destination;
        self.managed = false;
        Ok(self)
    }
}

// The worker binary uses these types to run graph operations on the owning thread.
#[doc(hidden)]
#[derive(Default)]
pub struct GraphStore {
    directory: Option<TempDir>,
}

#[doc(hidden)]
#[derive(Debug)]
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

    fn io(error: io::Error) -> Self {
        Self::new("graph_io_error", error.to_string())
    }
}

impl GraphStore {
    /// # Safety
    /// The caller must be on the owning Stata thread with exclusive runtime access.
    pub unsafe fn list(runtime: &mut StataRuntime) -> Result<Vec<GraphInfo>, GraphFailure> {
        unsafe { preserve_returns(runtime, list_graphs) }
    }

    /// # Safety
    /// The caller must be on the owning Stata thread with exclusive runtime access.
    pub unsafe fn export(
        &mut self,
        runtime: &mut StataRuntime,
        name: &str,
        options: GraphExportOptions,
    ) -> Result<GraphArtifact, GraphFailure> {
        let size_options = options.native_size_options()?;
        // Permit Unicode Stata identifiers while excluding command punctuation.
        if name.is_empty()
            || name.chars().any(|ch| {
                ch.is_control()
                    || ch.is_whitespace()
                    || (ch.is_ascii() && !(ch.is_ascii_alphanumeric() || ch == '_'))
            })
        {
            return Err(GraphFailure::new(
                "invalid_graph_name",
                "Expected a Stata graph name",
            ));
        }

        let (graph, file, size) = unsafe {
            preserve_returns(runtime, |runtime| {
                let graph = list_graphs(runtime)?
                    .into_iter()
                    .find(|graph| graph.name == name)
                    .ok_or_else(|| {
                        GraphFailure::new(
                            "graph_not_found",
                            format!("Graph {name} is not in memory"),
                        )
                    })?;

                let extension = options.format.extension();
                let directory = self.directory()?;
                let available = available_bytes(directory)?;
                let file = Builder::new()
                    .prefix("graph-")
                    .suffix(&format!(".{extension}"))
                    .tempfile_in(directory)
                    .map_err(GraphFailure::io)?
                    .into_temp_path();
                let path = file
                    .to_str()
                    .filter(|path| {
                        !path
                            .chars()
                            .any(|ch| ch.is_control() || matches!(ch, '"' | '`' | '$' | '\\'))
                    })
                    .ok_or_else(|| {
                        GraphFailure::new(
                            "graph_io_error",
                            "Temporary directory path cannot be passed literally to Stata",
                        )
                    })?;

                // Redisplay even if the graph already exists in memory.
                // A nodraw graph or a graph that is no longer current can lack a window.
                run(
                    runtime,
                    &format!("quietly graph display {name}"),
                    "graph_display_failed",
                )?;
                run(
                    runtime,
                    &format!(
                        "quietly graph export \"{path}\", as({extension}) name({name}) replace{size_options}"
                    ),
                    "graph_export_failed",
                )?;
                let size = fs::metadata(&file).map_err(GraphFailure::io)?.len();
                if size > MAX_GRAPH_BYTES {
                    return Err(GraphFailure::new(
                        "graph_too_large",
                        format!("{extension} export is {size} bytes (limit: {MAX_GRAPH_BYTES})"),
                    ));
                }
                if size > available {
                    return Err(store_full());
                }
                verify_header(&file, options.format)?;
                Ok((graph, file, size))
            })
        }?;
        Ok(GraphArtifact {
            graph,
            format: options.format,
            mime_type: options.format.mime_type().into(),
            size_bytes: size,
            path: file.keep().map_err(|error| GraphFailure::io(error.error))?,
            managed: true,
        })
    }

    fn directory(&mut self) -> Result<&Path, GraphFailure> {
        if self.directory.is_none() {
            let root = std::env::var_os(GRAPH_ROOT_ENV)
                .map_or_else(std::env::temp_dir, PathBuf::from)
                .canonicalize()
                .map_err(GraphFailure::io)?;
            self.directory = Some(
                Builder::new()
                    .prefix("stata-graphics-")
                    .tempdir_in(root)
                    .map_err(GraphFailure::io)?,
            );
        }
        Ok(self.directory.as_ref().unwrap().path())
    }
}

fn store_full() -> GraphFailure {
    GraphFailure::new(
        "graph_store_full",
        "Managed graph storage is full. Remove unused managed files and retry.",
    )
}

fn available_bytes(directory: &Path) -> Result<u64, GraphFailure> {
    let mut bytes = MAX_GRAPH_STORE_BYTES;
    let mut files = 0;
    for entry in fs::read_dir(directory).map_err(GraphFailure::io)? {
        let entry = entry.map_err(GraphFailure::io)?;
        match entry.metadata() {
            Ok(metadata) => {
                bytes = bytes.saturating_sub(metadata.len());
                files += 1;
            }
            // A client can unlink a managed export while the worker is scanning.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(GraphFailure::io(error)),
        }
        if files >= MAX_MANAGED_GRAPHS || bytes == 0 {
            return Err(store_full());
        }
    }
    Ok(bytes)
}

fn verify_header(path: &Path, format: GraphFormat) -> Result<(), GraphFailure> {
    let mut header = Vec::new();
    File::open(path)
        .and_then(|file| file.take(4096).read_to_end(&mut header))
        .map_err(GraphFailure::io)?;
    let matches = match format {
        GraphFormat::Png => header.starts_with(b"\x89PNG\r\n\x1a\n"),
        GraphFormat::Svg => header.windows(5).any(|bytes| bytes == b"<svg "),
        GraphFormat::Pdf => header.starts_with(b"%PDF-"),
    };
    if !matches {
        return Err(GraphFailure::new(
            "invalid_graph_artifact",
            format!("Stata did not produce a {} file", format.extension()),
        ));
    }
    Ok(())
}

unsafe fn preserve_returns<T>(
    runtime: &mut StataRuntime,
    operation: impl FnOnce(&mut StataRuntime) -> Result<T, GraphFailure>,
) -> Result<T, GraphFailure> {
    // _return hold refuses to overwrite a hold with the same name.
    let hold = format!("__stata_bridge_graph_{}", std::process::id());
    run(
        runtime,
        &format!("_return hold {hold}"),
        "graph_state_error",
    )?;
    let result = operation(runtime);
    run(
        runtime,
        &format!("_return restore {hold}"),
        "graph_state_error",
    )?;
    result
}

fn list_graphs(runtime: &mut StataRuntime) -> Result<Vec<GraphInfo>, GraphFailure> {
    run(runtime, "quietly graph dir, memory", "graph_list_failed")?;
    let output = run(
        runtime,
        "display \"STATA_BRIDGE_GRAPHS:\" r(list)",
        "graph_list_failed",
    )?;
    let names = output
        .trim()
        .strip_prefix("STATA_BRIDGE_GRAPHS:")
        .ok_or_else(|| {
            GraphFailure::new("graph_list_failed", "Stata did not return a graph list")
        })?;
    Ok(names
        .split_whitespace()
        .map(|name| GraphInfo { name: name.into() })
        .collect())
}

fn run(
    runtime: &mut StataRuntime,
    command: &str,
    code: &'static str,
) -> Result<String, GraphFailure> {
    // GraphStore is used only inside the owning thread's admitted operation.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_storage_limits_respect_released_files() {
        let directory = tempfile::tempdir().unwrap();
        let oversized = directory.path().join("oversized.svg");
        File::create(&oversized)
            .unwrap()
            .set_len(MAX_GRAPH_STORE_BYTES)
            .unwrap();
        assert_eq!(
            available_bytes(directory.path()).unwrap_err().code,
            "graph_store_full"
        );
        fs::remove_file(oversized).unwrap();

        for index in 0..MAX_MANAGED_GRAPHS {
            fs::write(directory.path().join(format!("{index}.svg")), b"test").unwrap();
        }
        assert_eq!(
            available_bytes(directory.path()).unwrap_err().code,
            "graph_store_full"
        );
        fs::remove_file(directory.path().join("0.svg")).unwrap();
        assert_eq!(
            available_bytes(directory.path()).unwrap(),
            MAX_GRAPH_STORE_BYTES - (MAX_MANAGED_GRAPHS as u64 - 1) * 4,
        );
    }
}
