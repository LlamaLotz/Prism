use crate::document_model::{Fragment, Location};
use crate::{cli::Ocr, Error, Result};
use std::{
    path::Path,
    process::Command,
    sync::OnceLock,
    time::Duration,
};

/// Minimum number of meaningful alphanumeric characters required to trust a
/// PDF's native text layer without OCR.
pub const CLEAN_TEXT_MIN_CHARS: usize = 40;
/// Minimum ratio of printable/wording characters in the extracted text.
pub const CLEAN_GLYPH_RATIO: f32 = 0.78;

/// Counts alphanumeric characters, ignoring standalone page-number lines like
/// `Page 12` / `P. 3` that extractors often inject.
pub fn meaningful_chars(text: &str) -> usize {
    static MARKER: OnceLock<regex::Regex> = OnceLock::new();
    let marker = MARKER.get_or_init(|| {
        regex::Regex::new(r"(?i)^\s*(page|p\.?)\s*[-.]?\s*\d+\s*$").unwrap()
    });
    text.lines()
        .filter(|line| !marker.is_match(line))
        .flat_map(str::chars)
        .filter(|ch| ch.is_alphanumeric())
        .count()
}

/// What a page's native text layer requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageAction {
    /// Clean selectable text: extract directly with zero OCR.
    DirectText,
    /// No usable text layer: render and OCR (in every mode for image-only pages).
    Ocr,
    /// Empty page with no renderable content and no text.
    Skip,
}

/// Ratio of readable characters (letters, digits, common punctuation and
/// whitespace) to all characters. Rejects pages whose "text layer" is mostly
/// replacement characters or binary glyph noise.
pub fn glyph_ratio(text: &str) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let mut good = 0usize;
    let mut total = 0usize;
    for ch in text.chars() {
        total += 1;
        if ch.is_alphanumeric()
            || ch.is_whitespace()
            || ch.is_ascii_punctuation()
            || matches!(ch, '\u{2010}'..='\u{2027}' | '\u{00a0}'..='\u{00ff}')
        {
            good += 1;
        }
    }
    good as f32 / total.max(1) as f32
}

/// True when the native text layer is clean enough to skip OCR entirely.
pub fn text_layer_clean(text: &str) -> bool {
    meaningful_chars(text) >= CLEAN_TEXT_MIN_CHARS && glyph_ratio(text) >= CLEAN_GLYPH_RATIO
}

/// Page-selective OCR decision:
/// - clean selectable text always wins (zero OCR, even in `on` mode);
/// - scanned/image-only pages always OCR in every mode (including `off`);
/// - weak text layers OCR in `adaptive`/`on`, and keep raw text in `off`;
/// - completely empty pages without any renderable objects are skipped.
pub fn inspect_page(text: &str, ocr: Ocr, has_visual_objects: bool) -> PageAction {
    if text_layer_clean(text) {
        return PageAction::DirectText;
    }
    let meaningful = meaningful_chars(text);
    if text.trim().is_empty() || meaningful == 0 {
        return if has_visual_objects {
            PageAction::Ocr
        } else {
            PageAction::Skip
        };
    }
    match ocr {
        Ocr::On | Ocr::Adaptive => PageAction::Ocr,
        Ocr::Off => PageAction::DirectText,
    }
}

/// Image files have no native text layer, so every OCR mode routes them to OCR.
pub fn image_file_requires_ocr(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tif" | "tiff")
}

pub fn chunks(pages: u32) -> Vec<(u32, u32)> {
    let size = if pages > 100 { 50 } else { pages.max(1) };
    (0..pages)
        .step_by(size as usize)
        .map(|s| (s, (s + size).min(pages)))
        .collect()
}

/// OCRs a single image file. Always uses the fast ONNX RapidOCR path when
/// available, with tesseract as a clean fallback.
pub fn ocr_image(path: &Path) -> Result<String> {
    crate::ocr::recognize_image(path)
}

pub fn extract(path: &Path, ocr: Ocr, scratch: &Path) -> Result<String> {
    Ok(extract_fragments(path, ocr, scratch)?
        .iter()
        .map(|f| f.markdown.as_str())
        .collect::<Vec<_>>()
        .join("\n\n---\n\n"))
}

pub fn extract_fragments(path: &Path, ocr: Ocr, scratch: &Path) -> Result<Vec<Fragment>> {
    // lopdf's parser materializes the PDF: larger inputs go to the file-backed PDFium reader.
    let pages = page_count(path)?;
    if pages == 0 {
        return Err(Error::new("extract", "PDF contains no pages"));
    }
    let ranges = chunks(pages);
    let workers = crate::budget().min(4);
    let mut output = Vec::new();
    for batch in ranges.chunks(workers) {
        let results = std::thread::scope(|scope| {
            batch
                .iter()
                .map(|&(start, end)| {
                    scope.spawn(move || {
                        let dest = scratch.join(format!("pages-{start}-{end}.md"));
                        let mut cmd = Command::new(std::env::current_exe()?);
                        cmd.env(
                            "PRISM_INGEST_THREADS",
                            (crate::budget() / workers).max(1).to_string(),
                        );
                        cmd.arg("--pdf-chunk")
                            .arg(path)
                            .args([
                                "--page-start",
                                &start.to_string(),
                                "--page-end",
                                &end.to_string(),
                                "--ocr",
                                ocr.name(),
                                "--chunk-output",
                            ])
                            .arg(&dest);
                        match crate::process::run(
                            &mut cmd,
                            Duration::from_secs(90),
                            4 * 1024 * 1024,
                        ) {
                            Ok(_) => std::fs::read(dest).map_err(Error::from).and_then(|bytes| {
                                serde_json::from_slice::<Vec<Fragment>>(&bytes)
                                    .map_err(|e| Error::new("protocol", e))
                            }),
                            Err(e) => {
                                if ocr == Ocr::On || e.kind != "timeout" {
                                    return Err(e);
                                }
                                crate::event(
                                    "diagnostic",
                                    format!(
                                        "Pages {}-{end} timed out; retrying text only",
                                        start + 1
                                    ),
                                );
                                let mut retry = Command::new(std::env::current_exe()?);
                                retry.env(
                                    "PRISM_INGEST_THREADS",
                                    (crate::budget() / workers).max(1).to_string(),
                                );
                                retry
                                    .arg("--pdf-chunk")
                                    .arg(path)
                                    .args([
                                        "--page-start",
                                        &start.to_string(),
                                        "--page-end",
                                        &end.to_string(),
                                        "--ocr",
                                        "off",
                                        "--chunk-output",
                                    ])
                                    .arg(&dest);
                                crate::process::run(
                                    &mut retry,
                                    Duration::from_secs(90),
                                    4 * 1024 * 1024,
                                )?;
                                std::fs::read(dest).map_err(Error::from).and_then(|bytes| {
                                    serde_json::from_slice::<Vec<Fragment>>(&bytes)
                                        .map_err(|e| Error::new("protocol", e))
                                })
                            }
                        }
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err(Error::new("extract", "PDF worker panicked")))
                })
                .collect::<Vec<_>>()
        });
        for result in results {
            output.extend(result?);
        }
    }
    Ok(output)
}
fn page_count(path: &Path) -> Result<u32> {
    #[cfg(feature = "pdfium")]
    {
        if let Ok(pdfium) = bind() {
            if let Ok(doc) = pdfium.load_pdf_from_file(path, None) {
                return Ok(doc.pages().len() as u32);
            }
        }
    }
    if path.metadata()?.len() > 256 * 1024 * 1024 {
        return Err(Error::new("unavailable", "Large PDF requires PDFium"));
    }
    Ok(lopdf::Document::load(path)
        .map_err(|e| Error::new("extract", e))?
        .get_pages()
        .len() as u32)
}
#[cfg(feature = "pdfium")]
fn bind() -> Result<pdfium_render::prelude::Pdfium> {
    use pdfium_render::prelude::*;
    let dir = std::env::var_os("PRISM_INGEST_LIB")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| crate::data_dir().join("lib"));
    let bindings = Pdfium::bind_to_library(Pdfium::pdfium_platform_library_name_at_path(&dir))
        .map_err(|e| Error::new("unavailable", e))?;
    Ok(Pdfium::new(bindings))
}
pub fn range(path: &Path, start: u32, end: u32, ocr: Ocr) -> Result<String> {
    Ok(range_fragments(path, start, end, ocr)?
        .iter()
        .map(|f| f.markdown.as_str())
        .collect::<Vec<_>>()
        .join("\n\n---\n\n"))
}
pub fn range_fragments(path: &Path, start: u32, end: u32, ocr: Ocr) -> Result<Vec<Fragment>> {
    #[cfg(feature = "pdfium")]
    if let Ok(pdfium) = bind() {
        use pdfium_render::prelude::*;
        let doc = pdfium
            .load_pdf_from_file(path, None)
            .map_err(|e| Error::new("extract", e))?;
        let scratch = tempfile::tempdir()?;
        let count = end.saturating_sub(start) as usize;
        let mut slots: Vec<Option<Fragment>> = vec![None; count];
        let mut pending: Vec<(usize, std::path::PathBuf)> = Vec::new();
        for idx in start..end {
            let page = doc
                .pages()
                .get(idx as u16)
                .map_err(|e| Error::new("extract", e))?;
            let text = page.text().map_err(|e| Error::new("extract", e))?.all();
            // Images/vectors may carry content not present in the text layer,
            // but only pages without clean selectable text need OCR.
            let objects: Vec<_> = page.objects().iter().collect();
            let has_visual = objects
                .iter()
                .any(|o| o.object_type() != PdfPageObjectType::Text);
            let action = inspect_page(&text, ocr, has_visual);
            let slot = (idx - start) as usize;
            match action {
                PageAction::DirectText => {
                    slots[slot] = Some(Fragment {
                        markdown: if ocr == Ocr::Off {
                            format!("### Page {}\n\n{}", idx + 1, text.trim())
                        } else {
                            text.trim().to_owned()
                        },
                        location: Some(Location {
                            page: Some(idx + 1),
                            ..Default::default()
                        }),
                    });
                }
                PageAction::Ocr => {
                    // Render scanned pages at an adaptive ~160 DPI instead of
                    // oversized 1800x2400 canvases.
                    let dpi = 160.0f32;
                    let target_width =
                        ((page.width().value * dpi / 72.0).round() as i32).clamp(600, 1600);
                    let target_height =
                        ((page.height().value * dpi / 72.0).round() as i32).clamp(600, 2200);
                    let image = scratch.path().join(format!("page-{idx}.png"));
                    page.render_with_config(
                        &PdfRenderConfig::new()
                            .set_target_width(target_width)
                            .set_maximum_height(target_height),
                    )
                    .map_err(|e| Error::new("extract", e))?
                    .as_image()
                    .save(&image)
                    .map_err(|e| Error::new("extract", e))?;
                    pending.push((slot, image));
                }
                PageAction::Skip => {}
            }
        }
        if !pending.is_empty() {
            let workers = crate::budget().clamp(1, 4);
            let results: Vec<(usize, Result<String>)> = std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for chunk in pending.chunks(workers) {
                    let chunk = chunk.to_vec();
                    handles.push(scope.spawn(move || {
                        chunk
                            .into_iter()
                            .map(|(slot, image)| (slot, ocr_image(&image)))
                            .collect::<Vec<_>>()
                    }));
                }
                handles
                    .into_iter()
                    .flat_map(|handle| match handle.join() {
                        Ok(values) => values,
                        Err(_) => vec![(usize::MAX, Err(Error::new("extract", "OCR worker panicked")))],
                    })
                    .collect()
            });
            for (slot, result) in results {
                if slot >= slots.len() {
                    return Err(Error::new("extract", "OCR worker panicked"));
                }
                let text = result?;
                let idx = start + slot as u32;
                slots[slot] = Some(Fragment {
                    markdown: text,
                    location: Some(Location {
                        page: Some(idx + 1),
                        ..Default::default()
                    }),
                });
            }
        }
        let texts: Vec<Fragment> = slots.into_iter().flatten().collect();
        if !texts.is_empty() {
            return Ok(texts);
        }
        if ocr == Ocr::On {
            return Err(Error::new("quality", "No text or OCR content found in PDF"));
        }
    }
    if path.metadata()?.len() > 256 * 1024 * 1024 {
        return Err(Error::new(
            "unsupported",
            "PDF exceeds text parser buffer budget",
        ));
    }
    let pages = pdf_extract::extract_text_by_pages(path).map_err(|e| Error::new("extract", e))?;
    let selected = pages
        .get(start as usize..end as usize)
        .ok_or_else(|| Error::new("extract", "Invalid page range"))?;
    let mut fragments = Vec::new();
    for (i, text) in selected.iter().enumerate() {
        let idx = start + i as u32;
        // Without PDFium we cannot render images; a page with no usable text
        // needs the PDFium/Python fallback, while clean text pages stay native.
        let action = inspect_page(text, ocr, false);
        match action {
            PageAction::DirectText => fragments.push(Fragment {
                markdown: format!("### Page {}\n\n{}", idx + 1, text.trim()),
                location: Some(Location {
                    page: Some(idx + 1),
                    ..Default::default()
                }),
            }),
            PageAction::Ocr => {
                return Err(Error::new(
                    "unavailable",
                    "PDFium is required to render OCR pages",
                ));
            }
            PageAction::Skip => {}
        }
    }
    if fragments.is_empty() {
        // A scanned/image-only PDF has no text layer and needs OCR rendering.
        return Err(Error::new(
            "unavailable",
            "PDFium is required to render OCR pages",
        ));
    }
    Ok(fragments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_text_pages_skip_ocr_in_every_mode() {
        let text = "Photosynthesis converts light energy into chemical energy. ".repeat(8);
        for mode in [Ocr::Off, Ocr::Adaptive, Ocr::On] {
            assert_eq!(inspect_page(&text, mode, true), PageAction::DirectText);
        }
        assert!(text_layer_clean(&text));
        // Threshold is character-based, not whitespace-token based.
        assert!(text_layer_clean(&"a".repeat(CLEAN_TEXT_MIN_CHARS)));
        assert!(!text_layer_clean(&"a".repeat(CLEAN_TEXT_MIN_CHARS - 1)));
        assert_eq!(meaningful_chars("Page 12\nP. 3\nabc"), 3);
    }

    #[test]
    fn scanned_pages_always_run_ocr_in_every_mode() {
        for mode in [Ocr::Off, Ocr::Adaptive, Ocr::On] {
            assert_eq!(inspect_page("", mode, true), PageAction::Ocr);
            assert_eq!(inspect_page("   \n\t ", mode, true), PageAction::Ocr);
        }
    }

    #[test]
    fn weak_text_pages_are_ocr_only_when_requested() {
        let weak = "Page 1\nshort label";
        assert_eq!(inspect_page(weak, Ocr::Adaptive, true), PageAction::Ocr);
        assert_eq!(inspect_page(weak, Ocr::On, true), PageAction::Ocr);
        assert_eq!(inspect_page(weak, Ocr::Off, true), PageAction::DirectText);
    }

    #[test]
    fn garbled_text_layer_fails_glyph_ratio() {
        let garbage = "\u{fffd}\u{0002}\u{0003}".repeat(80);
        assert!(!text_layer_clean(&garbage));
        assert!(glyph_ratio(&garbage) < CLEAN_GLYPH_RATIO);
        assert_eq!(meaningful_chars(&garbage), 0);
        // No meaningful characters at all is treated like an image-only page,
        // so OCR runs in every mode when the page has visual objects.
        for mode in [Ocr::Off, Ocr::Adaptive, Ocr::On] {
            assert_eq!(inspect_page(&garbage, mode, true), PageAction::Ocr);
        }
    }

    #[test]
    fn image_files_always_require_ocr() {
        for name in ["a.png", "b.JPG", "c.jpeg", "d.webp", "e.bmp", "f.tif", "g.TIFF"] {
            assert!(image_file_requires_ocr(Path::new(name)), "{name}");
        }
        assert!(!image_file_requires_ocr(Path::new("doc.pdf")));
        assert!(!image_file_requires_ocr(Path::new("notes.txt")));
    }

    #[test]
    fn empty_unrenderable_page_is_skipped() {
        assert_eq!(inspect_page("", Ocr::Adaptive, false), PageAction::Skip);
    }
}
