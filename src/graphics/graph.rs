use super::{MAX_GRAPH_BYTES, render};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

/// An owned Live GPH snapshot. The optional SVG remains usable after Stata exits.
#[derive(Debug, PartialEq, Eq)]
pub struct StataGraph {
    pub name: Option<String>,
    pub title: Option<String>,
    pub family: Option<String>,
    pub graph_command: Option<String>,
    gph: Vec<u8>,
    pub(super) svg: Option<Vec<u8>>,
}

impl StataGraph {
    /// Read a Live GPH header without running the graph or its original command.
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> io::Result<Self> {
        let gph = bytes.into();
        if gph.len() > MAX_GRAPH_BYTES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        if !gph.starts_with(b"StataFileTM:00001:01000:LiveGPH:")
            || !gph.trim_ascii_end().ends_with(b"<EndItem>")
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected a complete Live GPH",
            ));
        }
        let mut family = None;
        let mut graph_command = None;
        // Stata's _gs_wrfilehdr writes a short text header before binary data.
        for line in gph.split(|&b| b == b'\n').skip(2) {
            let Some(field) = line.strip_prefix(b"*! ") else {
                break;
            };
            if let Some(value) = field.strip_prefix(b"family: ") {
                family = header_value(value);
            } else if let Some(value) = field.strip_prefix(b"command: ") {
                graph_command = header_value(value);
            }
        }
        Ok(Self {
            name: None,
            title: None,
            family,
            graph_command,
            gph,
            svg: None,
        })
    }

    pub fn from_file(path: impl AsRef<Path>) -> io::Result<Self> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_GRAPH_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Self::from_bytes(bytes)
    }

    /// Associate a Stata SVG export with the original graph.
    pub fn with_svg(mut self, svg: Vec<u8>) -> io::Result<Self> {
        if svg.len() > MAX_GRAPH_BYTES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        if !svg.trim_ascii_end().ends_with(b"</svg>") || std::str::from_utf8(&svg).is_err() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid SVG preview",
            ));
        }
        self.svg = Some(svg);
        Ok(self)
    }

    pub fn to_gph(&self) -> &[u8] {
        &self.gph
    }

    pub fn to_svg(&self) -> io::Result<&[u8]> {
        self.svg.as_deref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "No SVG preview. Capture this graph in Stata first.",
            )
        })
    }

    /// Rasterize the preview at the requested pixel width, preserving aspect ratio.
    pub fn to_png(&self, width: u32) -> io::Result<Vec<u8>> {
        render::png(self.to_svg()?, width)
    }

    /// Convert the stored SVG to a vector PDF with the original page dimensions.
    pub fn to_pdf(&self) -> io::Result<Vec<u8>> {
        render::pdf(self.to_svg()?)
    }

    /// Request a native export of a trusted GPH in a fresh, isolated Stata worker.
    /// This also works for imports without a stored SVG preview.
    pub fn render_with_stata(
        &self,
        config: &crate::StataWorkerConfig,
        format: super::GraphFormat,
    ) -> Result<super::RenderedGraph, crate::execution::ExecutionError> {
        let mut worker = crate::StataSession::spawn(config, Default::default())?;
        let handle = worker.load_graph(self, "Graph")?;
        let rendered = worker.render_graph(&handle, format)?;
        worker.shutdown()?;
        Ok(rendered)
    }

    /// Export by extension. Finish rendering before replacing an existing file.
    pub fn save(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let rendered;
        let bytes = match ext.to_ascii_lowercase().as_str() {
            "gph" => self.to_gph(),
            "svg" => self.to_svg()?,
            "png" => {
                rendered = self.to_png(1200)?;
                &rendered
            }
            "pdf" => {
                rendered = self.to_pdf()?;
                &rendered
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Expected .gph, .svg, .png or .pdf",
                ));
            }
        };
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        file.write_all(bytes)?;
        file.persist(path)?;
        Ok(())
    }
}

fn header_value(value: &[u8]) -> Option<String> {
    std::str::from_utf8(value.trim_ascii())
        .ok()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_preserves_aspect_ratio_and_does_not_truncate_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let gph = b"StataFileTM:00001:01000:LiveGPH:  :\n00008:00008:\n*! end\n<EndItem>\n";
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect width="120" height="60"/></svg>"#;
        assert!(StataGraph::from_bytes(&gph[..gph.len() - 5]).is_err());
        let raw = StataGraph::from_bytes(gph.as_slice()).unwrap();
        let graph = StataGraph::from_bytes(gph.as_slice())
            .unwrap()
            .with_svg(svg.to_vec())
            .unwrap();
        assert!(graph.to_png(0).is_err());
        assert!(graph.to_png(u32::MAX).is_err());
        assert_eq!(
            &graph.to_png(240).unwrap()[16..24],
            &[0, 0, 0, 240, 0, 0, 0, 120]
        );
        assert!(graph.to_pdf().unwrap().starts_with(b"%PDF-"));
        let out = dir.path().join("plot.svg");
        graph.save(&out).unwrap();
        assert!(raw.save(&out).is_err());
        assert_eq!(std::fs::read(out).unwrap(), svg);
    }
}
