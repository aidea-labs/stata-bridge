use resvg::{tiny_skia, usvg};
use std::{
    io,
    sync::{Arc, LazyLock},
};

static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut db = usvg::fontdb::Database::new();
    db.load_system_fonts();
    // Stata frequently requests Helvetica even on hosts without that family.
    for family in ["Helvetica", "Arial", "Liberation Sans", "DejaVu Sans"] {
        if db
            .faces()
            .any(|face| face.families.iter().any(|(name, _)| name == family))
        {
            db.set_serif_family(family);
            db.set_sans_serif_family(family);
            break;
        }
    }
    Arc::new(db)
});

fn parse(svg: &[u8]) -> io::Result<usvg::Tree> {
    let mut options = usvg::Options {
        fontdb: Arc::clone(&FONTS),
        ..Default::default()
    };
    // Stored previews must never resolve paths relative to the caller's workspace.
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    usvg::Tree::from_data(svg, &options)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

pub(super) fn png(svg: &[u8], width: u32) -> io::Result<Vec<u8>> {
    let tree = parse(svg)?;
    let scale = width as f32 / tree.size().width();
    let height = (tree.size().height() * scale).round().max(1.0) as u32;
    // Bound the uncompressed RGBA surface to 128 MiB.
    if width == 0 || u64::from(width) * u64::from(height) > 32 * 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid or excessive PNG dimensions",
        ));
    }
    let mut image = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| io::Error::other("Invalid PNG dimensions"))?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut image.as_mut(),
    );
    image.encode_png().map_err(io::Error::other)
}

pub(super) fn pdf(svg: &[u8]) -> io::Result<Vec<u8>> {
    let tree = parse(svg)?;
    // Match usvg's CSS pixels per inch to preserve Stata's physical graph size.
    svg2pdf::to_pdf(
        &tree,
        svg2pdf::ConversionOptions::default(),
        svg2pdf::PageOptions { dpi: 96.0 },
    )
    .map_err(|e| io::Error::other(e.to_string()))
}
