//! Safe, deterministic note formatting.
//!
//! This formatter never infers structure from prose and never joins lines. It
//! only normalizes the syntax a note already has, so running it cannot delete
//! page numbers, merge paragraphs, or invent headings.

use super::{
    choose_auto_level, heading, inspect, parse_note, select_headings, semantic, split_frontmatter,
    OutlineNode, SelectedSection, StructureBlock, DEFAULT_TARGET_CHARS,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteFormatRequest {
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub generate_headings: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteFormatPreview {
    pub content: String,
    pub changed: bool,
    pub outline: Vec<OutlineNode>,
    pub warnings: Vec<String>,
    pub generated_headings: usize,
    pub semantic_used: bool,
}

fn first_h1(body: &str) -> Option<String> {
    let mut in_fence = false;
    for line in body.lines() {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some((1, text)) = heading(line) {
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

fn normalize_heading(line: &str, title: &str) -> Option<String> {
    let (level, text) = heading(line)?;
    let text = text.trim();
    if level == 1 {
        if text.eq_ignore_ascii_case(title) {
            return None;
        }
        // The note title is the only H1. Preserve every other H1 as a section.
        return Some(if text.is_empty() {
            "##".to_string()
        } else {
            format!("## {text}")
        });
    }
    Some(if text.is_empty() {
        "#".repeat(level as usize)
    } else {
        format!("{} {text}", "#".repeat(level as usize))
    })
}

fn normalize(body: &str, title: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut in_fence = false;
    for line in body.lines() {
        let line = line.trim_end();
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            out.push(line.to_string());
            continue;
        }
        if in_fence {
            out.push(line.to_string());
            continue;
        }
        let leading = line.chars().take_while(|c| *c == ' ' || *c == '\t').count();
        if leading >= 4 {
            // Indented code blocks are not headings and keep their content.
            out.push(line.to_string());
            continue;
        }
        if let Some(normalized) = normalize_heading(line, title) {
            if out
                .last()
                .is_some_and(|previous| !previous.trim().is_empty())
            {
                out.push(String::new());
            }
            out.push(normalized);
            out.push(String::new());
        } else if heading(line)
            .is_some_and(|(level, text)| level == 1 && text.trim().eq_ignore_ascii_case(title))
        {
            // The title H1 is inserted at the top; drop only this duplicate.
        } else if line.trim().is_empty() {
            if out
                .last()
                .is_some_and(|previous| !previous.trim().is_empty())
            {
                out.push(String::new());
            }
        } else {
            out.push(line.to_string());
        }
    }
    while out.first().is_some_and(|line| line.trim().is_empty()) {
        out.remove(0);
    }
    while out.last().is_some_and(|line| line.trim().is_empty()) {
        out.pop();
    }
    out
}

/// Deterministic, offline safe formatting. Never infers headings.
pub(super) fn format_safe(request: &NoteFormatRequest) -> Result<NoteFormatPreview, String> {
    if request.content.len() > 64 * 1024 * 1024 {
        return Err("LIMIT: note exceeds the 64 MiB formatting preview limit".into());
    }
    let content = request.content.replace("\r\n", "\n").replace('\r', "\n");
    let (frontmatter, body) = split_frontmatter(&content);
    let title = if request.title.trim().is_empty() {
        first_h1(body).unwrap_or_else(|| "Note".into())
    } else {
        request.title.trim().to_string()
    };
    let lines = normalize(body, &title);
    let mut out = String::new();
    if !frontmatter.is_empty() {
        out.push_str(frontmatter.trim_end_matches('\n'));
        out.push_str("\n\n");
    }
    out.push_str(&format!("# {title}\n"));
    if !lines.is_empty() {
        out.push('\n');
        out.push_str(&lines.join("\n"));
        out.push('\n');
    }
    let formatted = out;
    let (outline, warnings) = match super::inspect(&formatted, &title, None) {
        Ok(value) => (value.outline, value.warnings),
        Err(error) => (Vec::new(), vec![error]),
    };
    Ok(NoteFormatPreview {
        changed: formatted != content,
        content: formatted,
        outline,
        warnings,
        generated_headings: 0,
        semantic_used: false,
    })
}

/// Formatting preview plus optional extractive heading generation.
///
/// `generateHeadings` runs the same local semantic boundary engine as
/// `plan_note_split` after safe formatting. It only ever inserts `##` lines
/// with titles copied from the section text. Notes that already have a usable
/// outline, or where no embedder is available, return the safe formatted
/// content unchanged with `generatedHeadings: 0`.
pub(super) async fn preview(
    app: &tauri::AppHandle,
    request: NoteFormatRequest,
) -> Result<NoteFormatPreview, String> {
    let mut preview = format_safe(&request)?;
    if !request.generate_headings {
        return Ok(preview);
    }
    let title = if request.title.trim().is_empty() {
        let (_, body) = split_frontmatter(&preview.content);
        first_h1(body).unwrap_or_else(|| "Note".into())
    } else {
        request.title.trim().to_string()
    };
    let parsed = parse_note(&preview.content);
    if let Some(level) = choose_auto_level(&parsed.blocks) {
        if select_headings(&parsed.blocks, level).len() >= 2 {
            preview
                .warnings
                .push("Usable headings found; no headings were generated.".into());
            return Ok(preview);
        }
    }

    let blocks = parsed.blocks.clone();
    let worker_title = title.clone();
    let worker = app.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        semantic::split(&worker, &blocks, &worker_title, DEFAULT_TARGET_CHARS)
    })
    .await
    .map_err(|e| format!("INTERNAL: embedding worker failed: {e}"))?;

    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            preview.warnings.push(format!(
                "Local embeddings unavailable or failed ({error}); returning safe formatted content."
            ));
            return Ok(preview);
        }
    };

    let (content, inserted) =
        insert_section_headings(&preview.content, &parsed.blocks, &outcome.sections);
    if inserted == 0 {
        preview
            .warnings
            .push("No extractive headings could be inserted.".into());
        return Ok(preview);
    }
    preview.content = content;
    preview.changed = true;
    preview.generated_headings = inserted;
    preview.semantic_used = true;
    if let Ok(value) = inspect(&preview.content, &title, None) {
        preview.outline = value.outline;
        preview.warnings = value.warnings;
    }
    preview.warnings.push(format!(
        "Generated {inserted} extractive section heading{} with local embeddings.",
        if inserted == 1 { "" } else { "s" }
    ));
    Ok(preview)
}

/// Inserts `## Title` lines before the chosen section start blocks.
///
/// Operates on `StructureBlock::start_line`, which always points at the first
/// line of a block outside code fences and frontmatter. Returns the rewritten
/// content and the number of headings actually inserted. Sections that already
/// start with a heading are skipped.
pub(super) fn insert_section_headings(
    content: &str,
    blocks: &[StructureBlock],
    sections: &[SelectedSection],
) -> (String, usize) {
    let mut insertions: std::collections::BTreeMap<usize, String> =
        std::collections::BTreeMap::new();
    for section in sections {
        if section.start == 0 {
            continue;
        }
        let Some(block) = blocks.get(section.start) else {
            continue;
        };
        if block.level.is_some() {
            continue;
        }
        let title = section.title.trim();
        if title.is_empty() {
            continue;
        }
        let line = block.start_line.saturating_sub(1);
        insertions
            .entry(line)
            .or_insert_with(|| format!("## {title}"));
    }
    if insertions.is_empty() {
        return (content.to_string(), 0);
    }
    let mut out: Vec<String> = Vec::new();
    let mut inserted = 0usize;
    for (index, line) in content.split('\n').enumerate() {
        if let Some(heading) = insertions.get(&index) {
            if out
                .last()
                .is_some_and(|previous| !previous.trim().is_empty())
            {
                out.push(String::new());
            }
            out.push(heading.clone());
            if !line.trim().is_empty() {
                out.push(String::new());
            }
            inserted += 1;
        }
        out.push(line.to_string());
    }
    (out.join("\n"), inserted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(title: &str, content: &str) -> String {
        format_safe(&NoteFormatRequest {
            title: title.into(),
            content: content.into(),
            generate_headings: false,
        })
        .unwrap()
        .content
    }

    /// Fake embedder that maps three topic clusters onto orthogonal axes.
    struct FakeEmbedder;

    impl semantic::Embedder for FakeEmbedder {
        fn name(&self) -> &'static str {
            "fake"
        }

        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
            Ok(texts
                .iter()
                .map(|text| {
                    let lower = text.to_lowercase();
                    let mut vector = if lower.contains("photosynthesis") {
                        vec![1.0f32, 0.0, 0.0]
                    } else if lower.contains("roman") {
                        vec![0.0f32, 1.0, 0.0]
                    } else if lower.contains("flour") {
                        vec![0.0f32, 0.0, 1.0]
                    } else {
                        vec![0.3f32, 0.3, 0.3]
                    };
                    let noise = (text.len() % 7) as f32 / 100.0;
                    for value in &mut vector {
                        *value += noise;
                    }
                    vector
                })
                .collect())
        }
    }

    fn topic(topic: &str, count: usize) -> String {
        (0..count)
            .map(|i| format!("{topic} detail {i}."))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn is_idempotent_and_keeps_paragraph_lines() {
        let input = "# Note\n\nA line\ncontinues here\n\n##  Methods\n\n- one\n- two\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n";
        let once = format("Note", input);
        let twice = format("Note", &once);
        assert_eq!(once, twice);
        assert!(once.contains("A line\ncontinues here"));
        assert!(once.contains("## Methods"));
    }

    #[test]
    fn code_fences_are_verbatim() {
        let input = "```rust\n##  not a heading\n# also not\n```\n";
        let out = format("Note", input);
        assert!(out.contains("```rust\n##  not a heading\n# also not\n```"));
    }

    #[test]
    fn title_is_the_only_h1_and_duplicates_are_demoted() {
        let input = "# Other\n\nBody\n\n# Note\n\nMore\n";
        let out = format("Note", input);
        assert_eq!(out.lines().filter(|line| line.starts_with("# ")).count(), 1);
        assert!(out.starts_with("# Note\n"));
        assert!(out.contains("## Other"));
        assert!(!out.contains("# Note\n\n# Note"));
    }

    #[test]
    fn indented_code_and_trailing_hashes_are_preserved() {
        let out = format("Note", "    # not a heading\n\n## C#\n\n## Title ##\n");
        assert!(out.contains("    # not a heading"));
        assert!(out.contains("## C#"));
        assert!(out.contains("## Title ##"));
    }

    #[test]
    fn frontmatter_is_preserved() {
        let input = "---\ntags: [a]\n---\n\n# Note\n\nBody\n";
        let out = format("Note", input);
        assert!(out.starts_with("---\ntags: [a]\n---\n\n# Note\n"));
    }

    #[test]
    fn crlf_is_normalized() {
        let out = format("Note", "# Note\r\n\r\nBody\r\n");
        assert!(!out.contains('\r'));
        assert!(out.ends_with("Body\n"));
    }

    fn headingless_note() -> String {
        format!(
            "Photosynthesis converts light energy inside chloroplasts. {}\n\nThe Calvin cycle fixes carbon dioxide in the stroma. {}\n\nThe Roman empire expanded across the Mediterranean. {}\n\nRoman roads connected distant provinces. {}\n\nThe recipe mixes flour with water and salt. {}\n\nFlour hydrates slowly and the dough rests overnight. {}",
            topic("photosynthesis", 4),
            topic("photosynthesis", 4),
            topic("roman empire", 4),
            topic("roman empire", 4),
            topic("flour recipe", 4),
            topic("flour recipe", 4),
        )
    }

    #[test]
    fn inserts_extractive_headings_and_preserves_blocks() {
        let safe = format("Notes", &headingless_note());
        let parsed = super::super::parse_note(&safe);
        let sections =
            semantic::segment_blocks(&parsed.blocks, "Notes", 900, &FakeEmbedder).unwrap();
        let (content, inserted) = insert_section_headings(&safe, &parsed.blocks, &sections);
        assert!(inserted >= 2);
        assert!(content.contains("\n## "));
        // Every original content line survives verbatim.
        for line in safe.lines().filter(|line| !line.trim().is_empty()) {
            assert!(
                content.lines().any(|candidate| candidate == line),
                "lost original line: {line}"
            );
        }
        // Headings are separated from the surrounding body by blank lines.
        let lines: Vec<&str> = content.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if line.starts_with("## ") {
                assert!(index > 0 && lines[index - 1].trim().is_empty());
                assert!(index + 1 < lines.len() && lines[index + 1].trim().is_empty());
            }
        }
    }

    #[test]
    fn skips_sections_that_already_start_with_a_heading() {
        let safe = format(
            "Notes",
            "## Existing\n\nBody text\n\n## Second\n\nMore text\n",
        );
        let parsed = super::super::parse_note(&safe);
        let sections = vec![
            SelectedSection {
                start: 1,
                end: 2,
                title: "Existing".into(),
            },
            SelectedSection {
                start: 3,
                end: 4,
                title: "Second".into(),
            },
        ];
        let (content, inserted) = insert_section_headings(&safe, &parsed.blocks, &sections);
        assert_eq!(inserted, 0);
        assert_eq!(content, safe);
    }

    #[test]
    fn heading_generation_is_idempotent_once_an_outline_exists() {
        let safe = format("Notes", &headingless_note());
        let parsed = super::super::parse_note(&safe);
        let sections =
            semantic::segment_blocks(&parsed.blocks, "Notes", 900, &FakeEmbedder).unwrap();
        let (with_headings, inserted) = insert_section_headings(&safe, &parsed.blocks, &sections);
        assert!(inserted >= 2);

        // A second run sees a usable outline, so the generation gate is a no-op.
        let reparsed = super::super::parse_note(&with_headings);
        let level = choose_auto_level(&reparsed.blocks).expect("generated outline is usable");
        assert!(select_headings(&reparsed.blocks, level).len() >= 2);
        let inspection = inspect(&with_headings, "Notes", None).unwrap();
        assert!(inspection
            .split_options
            .iter()
            .any(|option| option.mode == "headings" && option.level == Some(2)));
        let h2 = inspection
            .blocks
            .iter()
            .filter(|b| b.level == Some(2))
            .count();
        assert!(h2 >= 2);
    }

    #[test]
    fn generated_headings_cohere_with_the_planner() {
        let safe = format("Notes", &headingless_note());
        let parsed = super::super::parse_note(&safe);
        let sections =
            semantic::segment_blocks(&parsed.blocks, "Notes", 900, &FakeEmbedder).unwrap();
        let (with_headings, inserted) = insert_section_headings(&safe, &parsed.blocks, &sections);
        assert!(inserted >= 2);

        let inspection = inspect(&with_headings, "Notes", None).unwrap();
        let h2 = inspection
            .blocks
            .iter()
            .filter(|b| b.level == Some(2))
            .count();
        assert!(h2 >= 2);

        let reparsed = super::super::parse_note(&with_headings);
        let (_, _, selected) = super::super::deterministic_sections(
            &reparsed.blocks,
            super::super::SplitMode::Headings,
            Some(2),
            900,
        )
        .unwrap();
        let plan = super::super::render_plan(&reparsed, "Notes", selected, &[]).unwrap();
        assert!(plan.sections.len() >= 2);
        // All original body lines are preserved across the split.
        for line in safe
            .lines()
            .filter(|line| !line.trim().is_empty() && !line.starts_with("# "))
        {
            if line.starts_with("## ") {
                continue;
            }
            assert!(
                plan.sections
                    .iter()
                    .any(|section| section.content.contains(line))
                    || plan.parent_content.contains(line),
                "planner lost line: {line}"
            );
        }
    }

    #[test]
    fn insertion_never_lands_inside_a_code_fence() {
        let safe = format(
            "Notes",
            "Intro text before the code.\n\n```rust\nlet x = 1;\n// inside fence\n```\n\nAfter code.\n",
        );
        let parsed = super::super::parse_note(&safe);
        let sections = vec![
            SelectedSection {
                start: 0,
                end: 0,
                title: "Intro".into(),
            },
            SelectedSection {
                start: 1,
                end: 2,
                title: "Code".into(),
            },
        ];
        let (content, inserted) = insert_section_headings(&safe, &parsed.blocks, &sections);
        assert_eq!(inserted, 1);
        let mut in_fence = false;
        for line in content.lines() {
            if line.trim_start().starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            assert!(
                !(in_fence && line.starts_with("## ")),
                "heading inserted inside a code fence"
            );
        }
    }
}
