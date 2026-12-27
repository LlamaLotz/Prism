use clap::Parser;
use prism_ingest::{
    audio,
    cli::{Args, Ocr},
    output, pdf, web, youtube,
};
#[test]
fn legacy_filename_contract() {
    let data: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/legacy-contracts.json")).unwrap();
    for case in data["sanitize_filename"].as_array().unwrap() {
        assert_eq!(
            output::sanitize(case["input"].as_str().unwrap()),
            case["expected"].as_str().unwrap()
        );
    }
}
#[test]
fn ocr_precedence() {
    let a = Args::parse_from([
        "prism-ingest",
        "--ocr",
        "off",
        "--yt_method",
        "A",
        "--files",
        "one.pdf|O",
        "two.pdf",
        "--urls",
        "https://example.test",
    ]);
    assert_eq!(
        a.sources().unwrap(),
        vec![
            ("one.pdf".into(), Ocr::On),
            ("two.pdf".into(), Ocr::Adaptive),
            ("https://example.test".into(), Ocr::Adaptive)
        ]
    );
}
#[test]
fn video_visual_mode_parsing_and_cli_default() {
    use prism_ingest::cli::VideoVisual;
    assert_eq!(VideoVisual::parse("off").unwrap(), VideoVisual::Off);
    assert_eq!(VideoVisual::parse("ocr").unwrap(), VideoVisual::Ocr);
    assert_eq!(VideoVisual::parse("vision").unwrap(), VideoVisual::Vision);
    assert_eq!(VideoVisual::parse("ai_vision").unwrap(), VideoVisual::Vision);
    assert_eq!(
        VideoVisual::parse("ocr_and_vision").unwrap(),
        VideoVisual::OcrAndVision
    );
    assert_eq!(
        VideoVisual::parse("ocr-and-vision").unwrap(),
        VideoVisual::OcrAndVision
    );
    assert_eq!(
        VideoVisual::parse("ocr_vision").unwrap(),
        VideoVisual::OcrAndVision
    );
    assert_eq!(VideoVisual::Vision.name(), "vision");
    assert!(VideoVisual::Vision.wants_vision());
    assert!(!VideoVisual::Vision.wants_ocr());
    assert!(VideoVisual::OcrAndVision.wants_ocr());
    assert!(VideoVisual::Ocr.wants_ocr());
    assert!(VideoVisual::parse("bogus").is_err());
    let args = Args::parse_from(["prism-ingest", "--files", "clip.mp4"]);
    assert_eq!(args.video_visual, VideoVisual::Ocr);
    let off = Args::parse_from([
        "prism-ingest",
        "--video-visual",
        "off",
        "--files",
        "clip.mp4",
    ]);
    assert_eq!(off.video_visual, VideoVisual::Off);
    let vision = Args::parse_from([
        "prism-ingest",
        "--video-visual",
        "vision",
        "--files",
        "clip.mp4",
    ]);
    assert_eq!(vision.video_visual, VideoVisual::Vision);
    let vision = Args::parse_from([
        "prism-ingest",
        "--video-visual",
        "ocr_and_vision",
        "--files",
        "clip.mp4",
    ]);
    assert_eq!(vision.video_visual, VideoVisual::OcrAndVision);
}
#[test]
fn pdf_boundaries() {
    assert_eq!(pdf::chunks(0), vec![]);
    assert_eq!(pdf::chunks(100), vec![(0, 100)]);
    assert_eq!(pdf::chunks(101), vec![(0, 50), (50, 100), (100, 101)]);
    assert_eq!(pdf::chunks(150), vec![(0, 50), (50, 100), (100, 150)]);
}
#[test]
fn captions_formats_and_gate() {
    assert_eq!(
        youtube::clean("WEBVTT\n\n00:00.000 --> 00:01.000\nHello world.\nHello world.\n"),
        "Hello world."
    );
    assert_eq!(
        youtube::clean(r#"{"events":[{"segs":[{"utf8":"Hello "},{"utf8":"world"}]}]}"#),
        "Hello world"
    );
    assert_eq!(
        youtube::clean("<transcript><text>Hello &amp; world</text></transcript>"),
        "Hello & world"
    );
    assert!(youtube::captions_acceptable(&"word ".repeat(50), None));
    assert!(!youtube::captions_acceptable(
        &"word ".repeat(49),
        Some(61.)
    ));
    assert!(youtube::captions_acceptable(&"word ".repeat(10), Some(60.)));
}
#[test]
fn meaningful_excludes_markers() {
    assert_eq!(
        prism_ingest::meaningful("Page 1\nP. 3\nPage-12\none two three"),
        3
    );
}
#[test]
fn crawl_scope() {
    let base = url::Url::parse("https://example.test/start").unwrap();
    assert_eq!(
        web::canonical(&base, "/next#foo").unwrap().as_str(),
        "https://example.test/next"
    );
    assert!(web::canonical(&base, "https://other.test").is_none());
    assert!(web::canonical(&base, "javascript:alert(1)").is_none());
}
#[test]
fn html_structure() {
    let md=web::markdown("<html><nav>ignore this</nav><main><h1>Title</h1><p>Hello <strong>world</strong>.</p><table><tr><th>A</th><th>B</th></tr><tr><td>one</td><td>two</td></tr></table><script>bad()</script></main></html>");
    assert!(md.contains("Title"));
    assert!(md.contains("**world**"));
    assert!(md.contains("one"));
    assert!(!md.contains("ignore this"));
    assert!(!md.contains("bad()"));
}
#[test]
fn overlap_timestamps() {
    assert!(!audio::new_segment(2900, 50, 3000));
    assert!(audio::new_segment(2900, 150, 3000));
}
#[test]
fn atomic_replace_and_sidecar() {
    let d = tempfile::tempdir().unwrap();
    let stage = d.path().join("stage");
    let vault = d.path().join("vault");
    let e = prism_ingest::Extraction {
        fragments: vec![],
        title: "A/B".into(),
        stem: "A/B".into(),
        body: "Body".into(),
        engine: "yt-dlp Native".into(),
        source: "https://youtu.be/test".into(),
        kind: "youtube".into(),
        warnings: vec![],
    };
    output::stage(&e, &stage).unwrap();
    output::publish(&stage, &vault).unwrap();
    assert_eq!(
        std::fs::read_to_string(vault.join("A B.md")).unwrap(),
        "# A/B\n\nBody"
    );
    let meta: serde_json::Value = serde_json::from_slice(
        &std::fs::read(vault.join("note metadata/A B.md.meta.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(meta["engine"], "yt-dlp Native");
    output::atomic(&vault.join("A B.md"), b"replacement").unwrap();
    assert_eq!(
        std::fs::read_to_string(vault.join("A B.md")).unwrap(),
        "replacement"
    );
}
#[test]
fn no_fallback_for_terminal_errors() {
    for kind in ["write", "cancelled", "input", "protocol", "denied"] {
        assert!(!prism_ingest::Error::new(kind, "test").fallback());
    }
}
fn fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}
#[test]
fn docx_preserves_heading_paragraph_table() {
    let s = prism_ingest::docs::extract(&fixture("structured.docx")).unwrap();
    assert!(s.starts_with("# Fixture heading"));
    assert!(s.contains("First paragraph."));
    assert!(s.contains("| Alpha | 42 |"));
}
#[test]
fn pptx_uses_relationship_order() {
    let s = prism_ingest::docs::extract(&fixture("ordered.pptx")).unwrap();
    assert!(s.find("First slide").unwrap() < s.find("Last slide").unwrap());
}
#[test]
fn spreadsheet_preserves_sheet_and_cells() {
    let s = prism_ingest::docs::extract(&fixture("sheets.xlsx")).unwrap();
    assert!(s.contains("## Metrics"));
    assert!(s.contains("| Alpha | 42 |"));
}
#[test]
fn pdf_off_recovers_text_in_page_order() {
    let s = pdf::range(&fixture("text-101.pdf"), 49, 51, Ocr::Off).unwrap();
    assert!(s.find("Prism fixture page 50.").unwrap() < s.find("Prism fixture page 51.").unwrap());
    assert!(!s.contains("Prism fixture page 49."));
}
#[test]
fn huge_pages_truncate_before_markdown() {
    let filler = "word ".repeat(700_000);
    let html = format!("<html><body><main><p>HEAD-MARKER</p><p>{filler}</p><p>TAIL-MARKER</p></main></body></html>");
    let md = web::markdown(&html);
    assert!(!md.is_empty());
    assert!(md.len() < html.len());
    // Converter input is capped (2MB): head survives, tail past the cut does not.
    assert!(md.contains("HEAD-MARKER"));
    assert!(!md.contains("TAIL-MARKER"));
}
#[test]
fn nested_tables_flatten_without_losing_text() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let html = std::fs::read_to_string(root.join("wiki_nested.html")).unwrap();
    let start = std::time::Instant::now();
    let md = web::markdown(&html);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(10),
        "nested-table conversion took {:?}",
        start.elapsed()
    );
    let (top_prose, top_cell, nested, tail) = (
        md.find("TOP-PROSE-MARKER").unwrap(),
        md.find("TOP-CELL-MARKER").unwrap(),
        md.find("NESTED-LEVEL1-MARKER").unwrap(),
        md.find("TAIL-PROSE-MARKER").unwrap(),
    );
    assert!(top_prose < top_cell && top_cell < nested && nested < tail);
    assert!(md.contains("NESTED-LEVEL2-MARKER"));
    assert!(md.contains("NESTED-LEVEL3-MARKER"));
    // Top-level table survives as a real Markdown table with padded cells.
    let header = md
        .lines()
        .find(|l| l.contains("Name") && l.starts_with('|'))
        .unwrap();
    assert!(header.contains("Value"), "{header}");
    assert!(md
        .lines()
        .any(|l| l.starts_with('|') && l.contains("TOP-CELL-MARKER")));
    assert!(!md.contains("CHROME-NAV-MARKER"));
}
#[test]
fn table_padding_collapses_without_losing_cells() {
    let html = "<html><body><main><table><tr><th>Name</th><th>Value</th></tr><tr><td>a very long cell value that forces padding across the whole column width</td><td>1</td></tr><tr><td>x</td><td>y \\| z</td></tr></table><p>A pipe | in prose stays.</p></main></body></html>";
    let md = web::markdown(html);
    assert!(md.lines().all(|l| l.len() < 2000), "{md}");
    assert!(md.contains("a very long cell value"));
    // html2md escapes the backslash but leaves a bare pipe; collapse must
    // preserve the text on both sides rather than drop the cell.
    assert!(md.contains('y'));
    assert!(md.contains('z'));
    assert!(md.contains("A pipe | in prose stays."));
    assert!(md.lines().any(|l| l.starts_with('|') && l.contains("Name")));
}
#[test]
fn images_strip_but_captions_survive() {
    let html = "<html><body><main><p>Intro prose alpha beta gamma delta epsilon zeta eta theta iota kappa lambda.</p><figure><img src=\"photo.jpg\" srcset=\"photo.jpg 2x\" data-info=\"noise\" alt=\"\"><figcaption>Station platform photo caption marker</figcaption></figure></main></body></html>";
    let md = web::markdown(html);
    assert!(!md.contains("<img"), "{md}");
    assert!(!md.contains("srcset"), "{md}");
    assert!(md.contains("Station platform photo caption marker"), "{md}");
}
#[test]
fn fixture_output_has_no_megabyte_rows() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let html = std::fs::read_to_string(root.join("wiki_a.html")).unwrap();
    let md = web::markdown(&html);
    assert!(md.lines().all(|l| l.len() < 2000));
}

#[test]
fn structured_office_boundaries_and_document_sidecar() {
    let slides=prism_ingest::docs::extract_fragments(&fixture("ordered.pptx")).unwrap();
    assert_eq!(slides[0].location.as_ref().unwrap().slide,Some(1));
    assert!(slides.iter().enumerate().all(|(i,f)|f.location.as_ref().unwrap().slide==Some(i as u32+1)));
    let sheets=prism_ingest::docs::extract_fragments(&fixture("sheets.xlsx")).unwrap();
    assert!(sheets.iter().all(|f|f.location.as_ref().unwrap().sheet.is_some()));
    let temp=tempfile::tempdir().unwrap();
    let extracted=prism_ingest::Extraction{title:"Original".into(),stem:"Original".into(),source:fixture("ordered.pptx").to_string_lossy().into(),engine:"fixture".into(),kind:"document".into(),body:slides.iter().map(|f|f.markdown.as_str()).collect::<Vec<_>>().join("\n\n"),fragments:slides,warnings:vec![]};
    output::stage(&extracted,temp.path()).unwrap();
    let document:prism_ingest::document_model::PrismDocument=serde_json::from_slice(&std::fs::read(temp.path().join("Original.md.prism.json")).unwrap()).unwrap();
    document.validate().unwrap();assert!(document.blocks.iter().all(|b|b.location.as_ref().unwrap().slide.is_some()));
}
