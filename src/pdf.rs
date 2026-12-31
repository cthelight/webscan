//! Assemble per-page scanned images into a single multi-page PDF.
//!
//! We deliberately do *not* use `scanimage --format=pdf`: several SANE backends
//! silently drop all but the first page in PDF mode. Instead each page is
//! scanned to an image and we build the PDF ourselves, one image per page, with
//! the page sized to the image's physical dimensions at the scan resolution
//! (the same approach `img2pdf` uses). This keeps full resolution and avoids
//! scaling/orientation bugs.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use printpdf::{
    ImageCompression, ImageOptimizationOptions, Mm, Op, PdfDocument, PdfPage, PdfSaveOptions,
    PdfParseErrorSeverity, RawImage, XObjectTransform,
};

/// Build a multi-page PDF at `out_path` from the page images in `pages`
/// (in order). Returns the number of pages written.
pub fn assemble_pdf(
    pages: &[PathBuf],
    dpi: f32,
    out_path: &Path,
    compression: &str,
) -> Result<usize> {
    if pages.is_empty() {
        anyhow::bail!("no pages to assemble");
    }

    let mut doc = PdfDocument::new("WebScan");
    let mut warnings = Vec::new();
    let mut pdf_pages = Vec::with_capacity(pages.len());

    for (i, page) in pages.iter().enumerate() {
        let bytes =
            std::fs::read(page).with_context(|| format!("reading page image {}", page.display()))?;
        let image = RawImage::decode_from_bytes(&bytes, &mut warnings).map_err(|e| {
            anyhow!(
                "decoding page {} ({}): {}",
                i + 1,
                page.display(),
                e
            )
        })?;

        let id = doc.add_image(&image);
        // Physical page size = image pixel size at the scan resolution.
        let w_mm = image.width as f32 * 25.4 / dpi;
        let h_mm = image.height as f32 * 25.4 / dpi;
        let ops = vec![Op::UseXobject {
            id,
            transform: XObjectTransform {
                dpi: Some(dpi),
                ..Default::default()
            },
        }];
        pdf_pages.push(PdfPage::new(Mm(w_mm), Mm(h_mm), ops));
    }

    let save_options = PdfSaveOptions {
        image_optimization: Some(ImageOptimizationOptions {
            // Preserve the full scanned resolution: `None` disables the default
            // 2MB down-scaling that would otherwise degrade document scans.
            max_image_size: None,
            quality: Some(0.9),
            format: Some(map_compression(compression)),
            ..Default::default()
        }),
        ..Default::default()
    };

    let out = doc.with_pages(pdf_pages).save(&save_options, &mut warnings);
    std::fs::write(out_path, &out)
        .with_context(|| format!("writing PDF to {}", out_path.display()))?;

    // printpdf reports routine progress (decoded format, dimensions, …) as
    // Info-severity messages; only surface anything that is actually unusual.
    let notable: Vec<_> = warnings
        .iter()
        .filter(|w| w.severity != PdfParseErrorSeverity::Info)
        .collect();
    for w in notable.iter().take(10) {
        tracing::warn!(page = w.page, severity = ?w.severity, "printpdf: {}", w.msg);
    }
    if notable.len() > 10 {
        tracing::warn!(total = notable.len(), "…more printpdf warnings suppressed");
    }

    Ok(pages.len())
}

fn map_compression(value: &str) -> ImageCompression {
    match value.to_ascii_lowercase().as_str() {
        "jpeg" | "jpg" => ImageCompression::Jpeg,
        "flate" | "zlib" => ImageCompression::Flate,
        "none" | "raw" => ImageCompression::None,
        _ => ImageCompression::Auto,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compression_mapping() {
        assert!(matches!(map_compression("auto"), ImageCompression::Auto));
        assert!(matches!(map_compression("JPEG"), ImageCompression::Jpeg));
        assert!(matches!(map_compression("flate"), ImageCompression::Flate));
        assert!(matches!(map_compression("none"), ImageCompression::None));
        assert!(matches!(map_compression("whatever"), ImageCompression::Auto));
    }
}