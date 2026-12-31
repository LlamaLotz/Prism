//! Shared, deterministic document-structure layer.
//!
//! The local model may only propose block boundaries. Everything here is the
//! authority that validates those proposals and renders notes from the
//! original blocks. No model output is ever inserted as note text.

mod format;
pub(crate) mod gemma;
mod model;
mod semantic;

use crate::db;
use crate::vault_tree;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const DEFAULT_MAX_BLOCKS: usize = 5_000;
const MAX_BLOCKS: usize = 20_000;
const DEFAULT_TARGET_CHARS: usize = 6_000;
const MIN_TARGET_CHARS: usize = 500;
const MAX_TARGET_CHARS: usize = 50_000;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StructureBlock {
    pub id: String,
    pub kind: String,
    pub level: Option<u8>,
    pub text: String,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlineNode {
    pub id: String,
    pub title: String,
    pub level: u8,
    pub start_block: String,
    pub end_block: String,
    pub children: Vec<OutlineNode>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitOption {
    pub mode: String,
    pub level: Option<u8>,
    pub sections: usize,
    pub label: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StructureInspection {
    pub title: String,
    pub blocks: Vec<StructureBlock>,
    pub outline: Vec<OutlineNode>,
    pub split_options: Vec<SplitOption>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StructureInspectRequest {
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub max_blocks: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitMode {
    Auto,
    Headings,
    Paragraph,
    Topics,
    Semantic,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteSplitRequest {
    pub title: String,
    pub content: String,
    pub mode: SplitMode,
    #[serde(default)]
    pub level: Option<u8>,
    #[serde(default)]
    pub target_chars: Option<usize>,
    #[serde(default)]
    pub existing_paths: Vec<String>,
    #[serde(default)]
    pub vault_path: Option<String>,
    #[serde(default)]
    pub parent_note_path: Option<String>,
    #[serde(default = "default_allow_model")]
    pub allow_model: bool,
    #[serde(default = "default_allow_embeddings")]
    pub allow_embeddings: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyNoteSplitSection {
    pub title: String,
    pub file_name: String,
    pub content: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyNoteSplitRequest {
    pub vault_path: String,
    pub parent_note_path: String,
    pub parent_content: String,
    pub section_dir: String,
    pub sections: Vec<ApplyNoteSplitSection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ApplyNoteSplitResponse {
    pub created_paths: Vec<String>,
    pub section_dir: String,
    pub graph_version: u64,
}

fn default_allow_model() -> bool {
    true
}

fn default_allow_embeddings() -> bool {
    true
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionPlan {
    pub title: String,
    pub file_name: String,
    pub content: String,
    pub start_block: String,
    pub end_block: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitStats {
    pub blocks: usize,
    pub sections: usize,
    pub model_ms: u64,
    pub embedding_ms: u64,
    pub embedding_model: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteSplitPlan {
    pub mode: String,
    pub level: Option<u8>,
    pub model_used: bool,
    pub semantic_used: bool,
    pub parent_content: String,
    pub sections: Vec<SectionPlan>,
    pub warnings: Vec<String>,
    pub stats: SplitStats,
}

struct ParsedNote {
    frontmatter: String,
    blocks: Vec<StructureBlock>,
}

#[derive(Clone, Debug)]
struct OutlineDraft {
    heading_index: usize,
    level: u8,
    title: String,
    start: usize,
    end: usize,
    children: Vec<OutlineDraft>,
}

#[derive(Clone, Debug)]
struct SelectedSection {
    start: usize,
    end: usize,
    title: String,
}

fn frontmatter_end(content: &str) -> Option<usize> {
    let first_end = content.find('\n')?;
    if content[..first_end].trim_end_matches('\r') != "---" {
        return None;
    }
    let mut offset = first_end + 1;
    for segment in content[offset..].split_inclusive('\n') {
        offset += segment.len();
        let line = segment.trim_end_matches(['\r', '\n']);
        if line == "---" || line == "..." {
            return Some(offset);
        }
    }
    None
}

fn heading(line: &str) -> Option<(u8, String)> {
    let t = line.trim_start();
    let count = t.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&count) {
        return None;
    }
    let rest = &t[count..];
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    Some((count as u8, rest.trim().to_string()))
}

fn list_start(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("- ")
        || t.starts_with("* ")
        || t.starts_with("+ ")
        || t.split_once(". ")
            .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

fn table_start(lines: &[&str], i: usize) -> bool {
    let t = lines[i].trim_start();
    if t.starts_with('|') {
        return true;
    }
    i + 1 < lines.len()
        && lines[i + 1].contains('|')
        && lines[i + 1]
            .chars()
            .all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn split_frontmatter(content: &str) -> (String, &str) {
    match frontmatter_end(content) {
        Some(end) if content.is_char_boundary(end) => (content[..end].to_string(), &content[end..]),
        _ => (String::new(), content),
    }
}

fn parse_note(content: &str) -> ParsedNote {
    // Structure and rendered plans are LF-normalized. The source note may be
    // opened with CRLF, but every block the planner emits is canonical Markdown.
    let content = content.replace("\r\n", "\n");
    let (frontmatter, body) = split_frontmatter(&content);
    let base_line = frontmatter.matches('\n').count();
    let lines: Vec<&str> = body.split('\n').collect();
    let mut blocks = Vec::new();
    let mut i = 0usize;
    while i < lines.len() {
        if lines[i].trim().is_empty() {
            i += 1;
            continue;
        }
        let start = i;
        let t = lines[i].trim_start();
        let kind: &str;
        let mut level = None;
        if t.starts_with("```") || t.starts_with("~~~") {
            kind = "code";
            let ch = t.chars().next().unwrap();
            let width = t.chars().take_while(|c| *c == ch).count();
            i += 1;
            while i < lines.len() {
                let s = lines[i].trim();
                i += 1;
                if s.chars().take_while(|c| *c == ch).count() >= width && s.chars().all(|c| c == ch)
                {
                    break;
                }
            }
        } else if let Some((n, _)) = heading(&lines[i]) {
            kind = "heading";
            level = Some(n);
            i += 1;
        } else if t.starts_with("![") {
            kind = "media";
            i += 1;
        } else if t.starts_with('>') {
            kind = "quote";
            i += 1;
            while i < lines.len() && !lines[i].trim().is_empty() {
                i += 1;
            }
        } else if list_start(&lines[i]) {
            kind = "list";
            i += 1;
            while i < lines.len() && !lines[i].trim().is_empty() {
                let s = lines[i].trim_start();
                if heading(&lines[i]).is_some()
                    || s.starts_with("```")
                    || s.starts_with("~~~")
                    || table_start(&lines, i)
                {
                    break;
                }
                i += 1;
            }
        } else if table_start(&lines, i) {
            kind = "table";
            i += 1;
            while i < lines.len() && !lines[i].trim().is_empty() {
                if !lines[i].trim_start().starts_with('|') {
                    break;
                }
                i += 1;
            }
        } else {
            kind = "paragraph";
            i += 1;
            while i < lines.len() && !lines[i].trim().is_empty() {
                let s = lines[i].trim_start();
                if heading(&lines[i]).is_some()
                    || s.starts_with("```")
                    || s.starts_with("~~~")
                    || list_start(&lines[i])
                    || table_start(&lines, i)
                    || s.starts_with('>')
                {
                    break;
                }
                i += 1;
            }
        }
        let text = lines[start..i].join("\n");
        let end_line = base_line + i;
        blocks.push(StructureBlock {
            id: format!("b{}", blocks.len()),
            kind: kind.into(),
            level,
            text,
            start_line: base_line + start + 1,
            end_line,
        });
    }
    ParsedNote {
        frontmatter,
        blocks,
    }
}

fn heading_blocks(blocks: &[StructureBlock]) -> Vec<usize> {
    blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| b.level.map(|_| i))
        .collect()
}

fn build_outline_drafts(
    blocks: &[StructureBlock],
    headings: &[usize],
    parent_level: u8,
) -> Vec<OutlineDraft> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < headings.len() {
        let idx = headings[i];
        let level = blocks[idx].level.unwrap_or(1);
        if level <= parent_level {
            break;
        }
        let mut j = i + 1;
        while j < headings.len() {
            let next = blocks[headings[j]].level.unwrap_or(1);
            if next <= level {
                break;
            }
            j += 1;
        }
        let end = if j < headings.len() {
            headings[j].saturating_sub(1)
        } else {
            blocks.len().saturating_sub(1)
        };
        let children = build_outline_drafts(blocks, &headings[i + 1..j], level);
        out.push(OutlineDraft {
            heading_index: idx,
            level,
            title: heading_text(&blocks[idx].text),
            start: idx,
            end,
            children,
        });
        i = j;
    }
    out
}

fn to_outline(blocks: &[StructureBlock], drafts: &[OutlineDraft]) -> Vec<OutlineNode> {
    drafts
        .iter()
        .map(|d| OutlineNode {
            id: blocks[d.heading_index].id.clone(),
            title: d.title.clone(),
            level: d.level,
            start_block: blocks[d.start].id.clone(),
            end_block: blocks[d.end].id.clone(),
            children: to_outline(blocks, &d.children),
        })
        .collect()
}

fn heading_text(text: &str) -> String {
    text.trim()
        .trim_start_matches('#')
        .trim()
        .trim_end_matches('#')
        .trim()
        .to_string()
}

pub(super) fn timestamp_heading(block: &StructureBlock) -> bool {
    if block.level.is_some() {
        return false;
    }
    let first = block.text.lines().next().unwrap_or("").trim();
    first.len() >= 5
        && first.as_bytes().get(2) == Some(&b':')
        && first[..2].chars().all(|c| c.is_ascii_digit())
}

/// A conservative, deterministic signal used only to tell the local model
/// which plain-text blocks look like section titles. It never rewrites a note.
pub(super) fn candidate_heading(block: &StructureBlock) -> bool {
    if block.level.is_some() {
        return true;
    }
    let first = block.text.lines().next().unwrap_or("").trim();
    if first.is_empty() || first.contains("http://") || first.contains("https://") {
        return false;
    }
    if first.starts_with(['#', '-', '*', '+', '|', '>', '[']) {
        return false;
    }
    // Transcript timestamps are legitimate section starts.
    if timestamp_heading(block) {
        return true;
    }
    let words: Vec<&str> = first.split_whitespace().collect();
    if words.is_empty() || words.len() > 10 || first.chars().count() > 90 {
        return false;
    }
    if first
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_whitespace() || c == '.' || c == '-')
    {
        return false;
    }
    if first.to_ascii_lowercase().starts_with("page ") {
        return false;
    }
    if first.ends_with(['.', '!', '?']) {
        return false;
    }
    let alpha = first.chars().filter(|c| c.is_alphabetic()).count();
    if alpha == 0 {
        return false;
    }
    let uppercase = first.chars().filter(|c| c.is_uppercase()).count();
    if uppercase == alpha && words.len() >= 2 {
        return true;
    }
    let title_words = words
        .iter()
        .filter(|word| word.chars().next().is_some_and(|c| c.is_uppercase()))
        .count();
    if title_words * 2 < words.len() {
        return false;
    }
    words.len() >= 2 || (words.len() == 1 && words[0].chars().count() >= 4)
}

fn count_levels(blocks: &[StructureBlock]) -> [usize; 7] {
    let mut counts = [0usize; 7];
    for block in blocks {
        if let Some(level) = block.level {
            if (1..=6).contains(&level) {
                counts[level as usize] += 1;
            }
        }
    }
    counts
}

fn paragraph_chunks(blocks: &[StructureBlock], target: usize) -> Vec<(usize, usize)> {
    if blocks.is_empty() {
        return Vec::new();
    }
    let target = target.clamp(MIN_TARGET_CHARS, MAX_TARGET_CHARS);
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut chars = 0usize;
    for i in 0..blocks.len() {
        let len = blocks[i].text.chars().count();
        if i > start && chars + len > target {
            out.push((start, i - 1));
            start = i;
            chars = 0;
        }
        chars += len + 2;
    }
    out.push((start, blocks.len() - 1));
    if out.len() == 1 && blocks.len() > 1 {
        let mid = blocks.len() / 2;
        out = vec![(0, mid - 1), (mid, blocks.len() - 1)];
    }
    out
}

pub fn inspect(
    content: &str,
    title: &str,
    max_blocks: Option<usize>,
) -> Result<StructureInspection, String> {
    let parsed = parse_note(content);
    let limit = max_blocks
        .unwrap_or(DEFAULT_MAX_BLOCKS)
        .clamp(1, MAX_BLOCKS);
    if parsed.blocks.len() > limit {
        return Err(format!(
            "LIMIT: structure inspection found {} blocks (limit {limit})",
            parsed.blocks.len()
        ));
    }
    let headings = heading_blocks(&parsed.blocks);
    let outline = to_outline(
        &parsed.blocks,
        &build_outline_drafts(&parsed.blocks, &headings, 0),
    );
    let counts = count_levels(&parsed.blocks);
    let mut split_options = Vec::new();
    for level in 1u8..=6 {
        let count = counts[level as usize];
        if count > 0 {
            split_options.push(SplitOption {
                mode: "headings".into(),
                level: Some(level),
                sections: count,
                label: format!("Heading {level} · {count} section{}", plural(count)),
            });
        }
    }
    let chunks = paragraph_chunks(&parsed.blocks, DEFAULT_TARGET_CHARS).len();
    if chunks > 0 {
        split_options.push(SplitOption {
            mode: "paragraph".into(),
            level: None,
            sections: chunks,
            label: format!("Paragraph chunks · {chunks} section{}", plural(chunks)),
        });
    }
    split_options.push(SplitOption {
        mode: "topics".into(),
        level: None,
        sections: 0,
        label: "Topics · local embeddings".into(),
    });
    // Advertised unconditionally, like topics: the per-note section count is
    // only known once `plan_note_split` actually runs the embedder.
    split_options.push(SplitOption {
        mode: "semantic".into(),
        level: None,
        sections: 0,
        label: "Semantic · local embeddings".into(),
    });
    let mut warnings = Vec::new();
    if headings.is_empty() {
        warnings.push("No headings found; topic analysis or paragraph chunks are required.".into());
    } else if choose_auto_level(&parsed.blocks).is_none() {
        warnings.push(
            "Fewer than two usable section headings; the document cannot be split by heading."
                .into(),
        );
    }
    if counts[1] > 1 {
        warnings.push("Multiple H1 headings found; the note title should be the only H1.".into());
    }
    if parsed.blocks.is_empty() {
        warnings.push("The note has no content blocks.".into());
    }
    Ok(StructureInspection {
        title: title.to_string(),
        blocks: parsed.blocks,
        outline,
        split_options,
        warnings,
    })
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn choose_auto_level(blocks: &[StructureBlock]) -> Option<u8> {
    let counts = count_levels(blocks);
    for level in 2u8..=6 {
        if counts[level as usize] >= 2 {
            return Some(level);
        }
    }
    if counts[1] >= 2 {
        return Some(1);
    }
    None
}

fn select_headings(blocks: &[StructureBlock], level: u8) -> Vec<SelectedSection> {
    let headings = heading_blocks(blocks);
    let mut selected = Vec::new();
    for (pos, &idx) in headings.iter().enumerate() {
        if blocks[idx].level != Some(level) {
            continue;
        }
        let mut next = blocks.len();
        for &later in headings.iter().skip(pos + 1) {
            if blocks[later].level.is_some_and(|l| l <= level) {
                next = later;
                break;
            }
        }
        let title = heading_text(&blocks[idx].text);
        selected.push(SelectedSection {
            start: idx,
            end: next.saturating_sub(1),
            title: if title.is_empty() {
                format!("Section {}", selected.len() + 1)
            } else {
                title
            },
        });
    }
    selected
}

fn selected_from_chunks(
    blocks: &[StructureBlock],
    chunks: Vec<(usize, usize)>,
) -> Vec<SelectedSection> {
    chunks
        .into_iter()
        .enumerate()
        .map(|(i, (start, end))| {
            let title = block_title(blocks.get(start), i + 1);
            SelectedSection { start, end, title }
        })
        .collect()
}

fn block_title(block: Option<&StructureBlock>, index: usize) -> String {
    let Some(block) = block else {
        return format!("Section {index}");
    };
    if block.level.is_some() {
        let text = heading_text(&block.text);
        if !text.is_empty() {
            return truncate_title(&text);
        }
    }
    let first = block
        .text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let cleaned = first.trim_start_matches('-').trim();
    if cleaned.is_empty() {
        format!("Section {index}")
    } else {
        truncate_title(cleaned)
    }
}

fn truncate_title(value: &str) -> String {
    let mut text = value.replace(['\n', '\r'], " ");
    text = text.replace(['[', ']', '|', '#', '^'], " ");
    text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text = text.trim_matches(['*', '_', '`', ' ']).to_string();
    if text.chars().count() > 80 {
        text = text.chars().take(77).collect::<String>() + "…";
    }
    if text.is_empty() {
        "Section".into()
    } else {
        text
    }
}

fn sanitize_file_name(title: &str) -> String {
    let mut cleaned: String = title
        .chars()
        .filter(|c| {
            !matches!(
                c,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '[' | ']' | '#' | '^'
            )
        })
        .filter(|c| !c.is_control())
        .collect();
    cleaned = cleaned.trim_matches([' ', '.']).to_string();
    if cleaned.chars().count() > 200 {
        cleaned = cleaned.chars().take(200).collect();
        if let Some(space) = cleaned.rfind(' ') {
            cleaned.truncate(space);
        }
        cleaned = cleaned.trim_matches([' ', '.']).to_string();
    }
    if cleaned.is_empty() {
        "Section".into()
    } else {
        cleaned
    }
}

/// Matches the frontend's `sanitizeFolderName` helper: strips unsafe filename
/// characters and control characters, trims trailing dots/spaces, caps at 80
/// characters, and falls back to `sections`.
pub(crate) fn sanitize_folder_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| {
            !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && !c.is_control()
        })
        .collect();
    let trimmed = cleaned.trim_end_matches(['.', ' ']).trim().to_string();
    let limited: String = trimmed.chars().take(80).collect();
    let limited = limited.trim_end_matches(['.', ' ']).trim().to_string();
    if limited.is_empty() {
        "sections".into()
    } else {
        limited
    }
}

fn resolve_vault_relative(
    root: &Path,
    root_key: &str,
    input: &str,
) -> Result<String, String> {
    let path = Path::new(input);
    let rel = if path.is_absolute() {
        crate::vault_tree::relative_slashes(root, path)
            .or_else(|| crate::vault_tree::relative_slashes_from_key(root_key, input))
    } else {
        crate::vault_tree::normalize_relative_path(input)
    };
    rel.ok_or_else(|| "INVALID_INPUT: path must be inside the vault".to_string())
}

/// Collision paths for `plan_note_split`: when `parent_note_path` is provided,
/// checks only files inside `<parentDir>/<sanitizedTitle>/` (disk + SQLite +
/// explicitly supplied paths located in that subfolder). Otherwise preserves
/// the legacy `existing_paths` behavior.
pub(crate) fn collision_paths_for_split(
    vault_root: Option<&Path>,
    conn: Option<&Connection>,
    router: Option<&crate::relocation::PathRouter>,
    request: &NoteSplitRequest,
) -> Result<Vec<String>, String> {
    let Some(parent_note_path) = request.parent_note_path.as_deref() else {
        return Ok(request.existing_paths.clone());
    };
    if parent_note_path.trim().is_empty() {
        return Ok(request.existing_paths.clone());
    }
    let root = vault_root
        .ok_or_else(|| "INVALID_INPUT: parentNotePath requires vaultPath or an active vault".to_string())?;
    let root_key = crate::vault_tree::vault_root_key(root);
    let parent_rel = resolve_vault_relative(root, &root_key, parent_note_path.trim())?;
    let parent_dir = crate::vault_tree::parent_rel_of(&parent_rel);
    let folder_name = sanitize_folder_name(&request.title);
    let target_rel = if parent_dir.is_empty() {
        folder_name
    } else {
        format!("{parent_dir}/{folder_name}")
    };
    let depth = target_rel.split('/').filter(|p| !p.is_empty()).count();
    if depth > crate::MAX_VAULT_FOLDER_DEPTH {
        return Err(format!(
            "INVALID_INPUT: Folders can be nested up to {} levels deep",
            crate::MAX_VAULT_FOLDER_DEPTH
        ));
    }
    let mut out: Vec<String> = Vec::new();
    let mut push = |name: String| {
        if !out.iter().any(|existing| existing.eq_ignore_ascii_case(&name)) {
            out.push(name);
        }
    };
    // Keep only explicitly supplied paths that actually live in the target
    // subfolder; unrelated folders must never force a rename.
    for path in &request.existing_paths {
        let rel = if Path::new(path).is_absolute() {
            crate::vault_tree::relative_slashes(root, Path::new(path))
                .or_else(|| crate::vault_tree::relative_slashes_from_key(&root_key, path))
        } else {
            crate::vault_tree::normalize_relative_path(path)
        };
        if let Some(rel) = rel {
            if crate::vault_tree::parent_rel_of(&rel)
                .eq_ignore_ascii_case(&target_rel)
            {
                push(rel);
            }
        }
    }
    // Disk entries inside the target subfolder (through PathRouter if active).
    let logical_dir = root.join(target_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let physical_dir = match router {
        Some(router) => router.resolve_physical_for_read(root, &logical_dir),
        None => logical_dir,
    };
    if let Ok(entries) = std::fs::read_dir(&physical_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            if crate::path_util::is_markdown_path(Path::new(&name)) {
                push(format!("{target_rel}/{name}"));
            }
        }
    }
    // Indexed rows in that same parent folder.
    if let Some(conn) = conn {
        let prefix = crate::vault_tree::vault_path_prefix(&root_key);
        let prefix_upper = crate::vault_tree::prefix_upper_bound(&prefix);
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id FROM notes WHERE parent_rel=?1 AND id >= ?2 AND id < ?3",
        ) {
            if let Ok(rows) = stmt.query_map(
                rusqlite::params![target_rel, prefix, prefix_upper],
                |r| r.get::<_, String>(0),
            ) {
                for id in rows.flatten() {
                    if let Some(rel) =
                        crate::vault_tree::relative_slashes(root, Path::new(&id))
                    {
                        push(rel);
                    }
                }
            }
        }
    }
    Ok(out)
}

fn existing_names(paths: &[String]) -> HashSet<String> {
    paths
        .iter()
        .filter_map(|p| Path::new(p).file_name())
        .map(|n| n.to_string_lossy().to_lowercase())
        .collect()
}

fn unique_file_name(title: &str, used: &mut HashSet<String>, existing: &HashSet<String>) -> String {
    let base = sanitize_file_name(title);
    let mut candidate = base.clone();
    let mut n = 2;
    while used.contains(&candidate.to_lowercase())
        || existing.contains(&format!("{}.md", candidate.to_lowercase()))
    {
        candidate = format!("{base}-{n}");
        n += 1;
    }
    used.insert(candidate.to_lowercase());
    candidate
}

fn render_plan(
    parsed: &ParsedNote,
    title: &str,
    sections: Vec<SelectedSection>,
    existing_paths: &[String],
) -> Result<NoteSplitPlan, String> {
    if sections.len() < 2 {
        return Err("INVALID_INPUT: need at least two sections to split".into());
    }
    if sections.iter().any(|s| s.end < s.start) {
        return Err("INVALID_INPUT: invalid section range".into());
    }
    let mut used = HashSet::new();
    let existing = existing_names(existing_paths);
    let mut rendered = Vec::with_capacity(sections.len());
    let parent_title = if title.trim().is_empty() {
        "Note".to_string()
    } else {
        truncate_title(title)
    };
    for (i, section) in sections.iter().enumerate() {
        let file_name = unique_file_name(&section.title, &mut used, &existing);
        let mut body_parts = Vec::new();
        for block in &parsed.blocks[section.start..=section.end] {
            // The boundary heading becomes the H1 of the new note. Keeping it
            // here would duplicate the title and break heading-level contracts.
            if body_parts.is_empty() && block.level.is_some() {
                continue;
            }
            body_parts.push(block.text.clone());
        }
        let body = body_parts.join("\n\n");
        let content = if body.trim().is_empty() {
            format!(
                "# {}\n\n> Part of [[{}]] · Section {} of {}\n\n[[{}]]\n",
                section.title,
                parent_title,
                i + 1,
                sections.len(),
                parent_title
            )
        } else {
            format!(
                "# {}\n\n> Part of [[{}]] · Section {} of {}\n\n{}\n\n[[{}]]\n",
                section.title,
                parent_title,
                i + 1,
                sections.len(),
                body.trim_end(),
                parent_title
            )
        };
        rendered.push(SectionPlan {
            title: section.title.clone(),
            file_name,
            content,
            start_block: parsed.blocks[section.start].id.clone(),
            end_block: parsed.blocks[section.end].id.clone(),
        });
    }
    let first_start = sections
        .first()
        .map(|s| s.start)
        .unwrap_or(parsed.blocks.len());
    let intro = if first_start > 0 {
        parsed.blocks[..first_start]
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    } else {
        String::new()
    };
    let links = rendered
        .iter()
        .map(|s| format!("- [[{}]]", s.title))
        .collect::<Vec<_>>()
        .join("\n");
    let parent_body = [intro.trim_end().to_string(), "## Sections".into(), links]
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let parent_content = format!("{}{}\n", parsed.frontmatter, parent_body);
    Ok(NoteSplitPlan {
        mode: "headings".into(),
        level: None,
        model_used: false,
        semantic_used: false,
        parent_content,
        sections: rendered,
        warnings: Vec::new(),
        stats: SplitStats {
            blocks: parsed.blocks.len(),
            sections: sections.len(),
            model_ms: 0,
            embedding_ms: 0,
            embedding_model: String::new(),
        },
    })
}

fn deterministic_sections(
    blocks: &[StructureBlock],
    mode: SplitMode,
    level: Option<u8>,
    target: usize,
) -> Result<(SplitMode, Option<u8>, Vec<SelectedSection>), String> {
    match mode {
        SplitMode::Headings => {
            let level = level.ok_or("INVALID_INPUT: headings mode requires level")?;
            if !(1..=6).contains(&level) {
                return Err("INVALID_INPUT: heading level must be 1–6".into());
            }
            let sections = select_headings(blocks, level);
            if sections.len() < 2 {
                return Err(format!(
                    "INVALID_INPUT: found {} H{level} sections; need at least two",
                    sections.len()
                ));
            }
            Ok((SplitMode::Headings, Some(level), sections))
        }
        SplitMode::Auto => {
            if let Some(level) = choose_auto_level(blocks) {
                let sections = select_headings(blocks, level);
                if sections.len() >= 2 {
                    return Ok((SplitMode::Auto, Some(level), sections));
                }
            }
            let chunks = paragraph_chunks(blocks, target);
            if chunks.len() < 2 {
                return Err("INVALID_INPUT: not enough content blocks to split".into());
            }
            Ok((
                SplitMode::Paragraph,
                None,
                selected_from_chunks(blocks, chunks),
            ))
        }
        SplitMode::Paragraph => {
            let chunks = paragraph_chunks(blocks, target);
            if chunks.len() < 2 {
                return Err("INVALID_INPUT: not enough content blocks to split".into());
            }
            Ok((
                SplitMode::Paragraph,
                None,
                selected_from_chunks(blocks, chunks),
            ))
        }
        SplitMode::Topics => Err("INTERNAL: topics handled by the model path".into()),
        SplitMode::Semantic => Err("INTERNAL: semantic handled by the embedding path".into()),
    }
}

#[tauri::command]
pub async fn get_structure_model_status(
    app: tauri::AppHandle,
) -> Result<model::StructureModelStatus, String> {
    crate::offload::read(move || get_structure_model_status_blocking(app)).await
}

fn get_structure_model_status_blocking(
    app: tauri::AppHandle,
) -> Result<model::StructureModelStatus, String> {
    model::status(&app)
}

#[tauri::command]
pub async fn preview_note_format(
    app: tauri::AppHandle,
    request: format::NoteFormatRequest,
) -> Result<format::NoteFormatPreview, String> {
    format::preview(&app, request).await
}

#[tauri::command]
pub async fn inspect_note_structure(
    request: StructureInspectRequest,
) -> Result<StructureInspection, String> {
    crate::offload::read(move || inspect_note_structure_blocking(request)).await
}

fn inspect_note_structure_blocking(
    request: StructureInspectRequest,
) -> Result<StructureInspection, String> {
    inspect(&request.content, &request.title, request.max_blocks)
}

#[tauri::command]
pub async fn plan_note_split(
    app: tauri::AppHandle,
    request: NoteSplitRequest,
) -> Result<NoteSplitPlan, String> {
    let parsed = parse_note(&request.content);
    if parsed.blocks.is_empty() {
        return Err("INVALID_INPUT: the note has no content".into());
    }
    let vault_root: Option<PathBuf> = if let Some(vault_path) = request
        .vault_path
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        let requested_key = crate::path_util::compare_key(&crate::path_util::path_id(Path::new(
            vault_path,
        )));
        match crate::knowledge::current(&app) {
            Ok(scope)
                if crate::path_util::compare_key(&crate::path_util::path_id(&scope.root))
                    == requested_key =>
            {
                Some(scope.root)
            }
            _ => Some(
                std::fs::canonicalize(vault_path)
                    .unwrap_or_else(|_| PathBuf::from(vault_path)),
            ),
        }
    } else {
        crate::knowledge::current(&app).ok().map(|scope| scope.root)
    };
    let collision_conn = if vault_root.is_some() && request.parent_note_path.is_some() {
        crate::db::init_db(&app).ok()
    } else {
        None
    };
    let router = crate::relocation::router_from_app(&app);
    let collision_paths = collision_paths_for_split(
        vault_root.as_deref(),
        collision_conn.as_ref(),
        Some(&router),
        &request,
    )?;
    let target = request
        .target_chars
        .unwrap_or(DEFAULT_TARGET_CHARS)
        .clamp(MIN_TARGET_CHARS, MAX_TARGET_CHARS);
    let mut warnings = Vec::new();
    let mut model_used = false;
    let model_ms = 0u64;
    let mut semantic_used = false;
    let mut embedding_ms = 0u64;
    let mut embedding_model = String::new();

    let (effective_mode, level, sections) =
        if matches!(request.mode, SplitMode::Topics | SplitMode::Semantic) {
            let topics_mode = request.mode == SplitMode::Topics;
            // Headings are facts from the source. Embeddings are reserved for
            // documents that do not already have a usable outline.
            if let Some(level) = choose_auto_level(&parsed.blocks) {
                let sections = select_headings(&parsed.blocks, level);
                if sections.len() >= 2 {
                    warnings.push(
                        "Usable headings found; using the deterministic heading split instead of local embeddings."
                            .into(),
                    );
                    (request.mode, Some(level), sections)
                } else {
                    warnings.push(
                        "No usable section headings; using deterministic auto split instead of embeddings."
                            .into(),
                    );
                    deterministic_sections(&parsed.blocks, SplitMode::Auto, None, target)?
                }
            } else if (topics_mode && !request.allow_model)
                || (!topics_mode && !request.allow_embeddings)
            {
                warnings.push(
                    if topics_mode {
                        "Local structure model is disabled; using deterministic auto split."
                    } else {
                        "Local embeddings are disabled; using deterministic auto split."
                    }
                    .into(),
                );
                deterministic_sections(&parsed.blocks, SplitMode::Auto, None, target)?
            } else {
                let title = request.title.clone();
                let blocks = parsed.blocks.clone();
                let worker_app = app.clone();
                let analysis = tauri::async_runtime::spawn_blocking(move || {
                    semantic::split(&worker_app, &blocks, &title, target)
                })
                .await
                .map_err(|e| format!("INTERNAL: embedding worker failed: {e}"))?;
                match analysis {
                    Ok(outcome) => {
                        // `topics` and `semantic` now share the same
                        // EmbeddingGemma boundary segmenter. `modelUsed` stays
                        // true for `topics` for wire compatibility; both modes
                        // report that embeddings actually ran.
                        semantic_used = true;
                        if topics_mode {
                            model_used = true;
                        }
                        embedding_ms = outcome.elapsed_ms;
                        embedding_model = outcome.model;
                        warnings.extend(outcome.warnings);
                        warnings.push(
                            "Local embeddings proposed section boundaries; review the preview before applying."
                                .into(),
                        );
                        (request.mode, Some(2), outcome.sections)
                    }
                    Err(error) => {
                        warnings.push(format!(
                            "{} unavailable or failed ({error}); using deterministic auto split.",
                            if topics_mode {
                                "Local structure model"
                            } else {
                                "Local embeddings"
                            }
                        ));
                        deterministic_sections(&parsed.blocks, SplitMode::Auto, None, target)?
                    }
                }
            }
        } else {
            deterministic_sections(&parsed.blocks, request.mode, request.level, target)?
        };

    let mut plan = render_plan(&parsed, &request.title, sections, &collision_paths)?;
    plan.mode = match effective_mode {
        SplitMode::Auto => "auto",
        SplitMode::Headings => "headings",
        SplitMode::Paragraph => "paragraph",
        SplitMode::Topics => "topics",
        SplitMode::Semantic => "semantic",
    }
    .into();
    plan.level = level;
    plan.model_used = model_used;
    plan.semantic_used = semantic_used;
    plan.warnings = warnings;
    plan.stats.model_ms = model_ms;
    plan.stats.embedding_ms = embedding_ms;
    plan.stats.embedding_model = embedding_model;
    Ok(plan)
}

fn validate_section_file_name(file_name: &str) -> Result<String, String> {
    let mut name = file_name.trim();
    if name.is_empty() {
        return Err("INVALID_INPUT: section fileName must not be empty".into());
    }
    if name.contains(['/', '\\', ':', '\0'])
        || name.contains("..")
        || name.chars().any(|c| c.is_control())
    {
        return Err("INVALID_INPUT: invalid section fileName".into());
    }
    let lower = name.to_lowercase();
    if lower.ends_with(".markdown") {
        name = &name[..name.len() - ".markdown".len()];
    } else if lower.ends_with(".md") {
        name = &name[..name.len() - ".md".len()];
    }
    let name = name.trim();
    if name.is_empty() {
        return Err("INVALID_INPUT: section fileName must not be empty".into());
    }
    Ok(name.to_string())
}

fn join_rel(root: &Path, rel: &str) -> PathBuf {
    if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
    }
}

fn write_parent_atomically(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.exists() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let temp = path.with_file_name(format!(
        ".{}.{}.prism-tmp",
        path.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "note".into()),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::write(&temp, content).map_err(|e| e.to_string())?;
    match std::fs::rename(&temp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            Err(error.to_string())
        }
    }
}

fn rollback_split_files(files: &[PathBuf], created_dir: Option<&Path>) {
    for file in files {
        let _ = std::fs::remove_file(file);
    }
    if let Some(dir) = created_dir {
        let _ = std::fs::remove_dir(dir);
    }
}

/// Atomic apply core (separated from Tauri for direct unit testing).
pub(crate) fn apply_note_split_core(
    conn: &Connection,
    scope: &crate::knowledge::Scope,
    router: &crate::relocation::PathRouter,
    request: ApplyNoteSplitRequest,
) -> Result<(ApplyNoteSplitResponse, crate::vault_tree::VaultTreeDeltaDraft), String> {
    if request.sections.is_empty() {
        return Err("INVALID_INPUT: sections must not be empty".into());
    }
    let vault_path = request.vault_path.trim();
    if vault_path.is_empty() {
        return Err("INVALID_INPUT: vaultPath is required".into());
    }
    if crate::path_util::compare_key(&crate::path_util::path_id(Path::new(vault_path)))
        != crate::path_util::compare_key(&crate::path_util::path_id(&scope.root))
    {
        return Err("INVALID_INPUT: vaultPath does not match the active vault".into());
    }
    let root = scope.root.clone();
    let root_key = crate::vault_tree::vault_root_key(&root);
    let parent_rel_raw = resolve_vault_relative(
        &root,
        &root_key,
        request.parent_note_path.trim(),
    )?;
    if parent_rel_raw.is_empty() {
        return Err("INVALID_INPUT: parentNotePath must reference a note file".into());
    }
    let parent_rel = router.remap_logical_rel(&parent_rel_raw);
    let parent_logical = join_rel(&root, &parent_rel);
    let parent_physical = router.resolve_physical_for_write(&root, &parent_logical);
    let parent_id = crate::path_util::path_id(&parent_logical);

    let section_dir_norm = crate::vault_tree::normalize_relative_path(&request.section_dir)
        .ok_or_else(|| "INVALID_INPUT: sectionDir must be a vault-relative folder path".to_string())?;
    if section_dir_norm
        .split('/')
        .any(|part| part == ".." || part.contains(':'))
    {
        return Err("INVALID_INPUT: invalid sectionDir".into());
    }
    let effective_section_rel = router.remap_logical_rel(&section_dir_norm);
    let depth = effective_section_rel
        .split('/')
        .filter(|p| !p.is_empty())
        .count();
    if depth > crate::MAX_VAULT_FOLDER_DEPTH {
        return Err(format!(
            "INVALID_INPUT: Folders can be nested up to {} levels deep",
            crate::MAX_VAULT_FOLDER_DEPTH
        ));
    }
    let section_dir_logical = join_rel(&root, &effective_section_rel);
    let section_dir_physical = section_dir_logical.clone();

    let mut prepared: Vec<(String, String, String, PathBuf, String)> = Vec::new();
    let mut seen_section_ids: HashSet<String> = HashSet::new();
    // (title, file_name, content, physical_path, logical_id)
    for section in &request.sections {
        let file_name = validate_section_file_name(&section.file_name)?;
        let rel = if effective_section_rel.is_empty() {
            format!("{file_name}.md")
        } else {
            format!("{effective_section_rel}/{file_name}.md")
        };
        let logical_path = join_rel(&root, &rel);
        let physical_path = logical_path.clone();
        if physical_path.exists() {
            return Err(format!("CONFLICT: Section file already exists: {file_name}.md"));
        }
        let id = crate::path_util::path_id(&logical_path);
        if !seen_section_ids.insert(id.to_lowercase()) {
            return Err(format!("CONFLICT: Duplicate section file: {file_name}.md"));
        }
        let exists_db: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1)",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if exists_db {
            return Err(format!("CONFLICT: Section file already exists: {file_name}.md"));
        }
        prepared.push((
            section.title.clone(),
            file_name,
            section.content.clone(),
            physical_path,
            id,
        ));
    }
    // Mask the target folder subtree + parent note from the watcher.
    let _mask = crate::engine::indexer::hold_mask(std::slice::from_ref(&section_dir_physical));
    crate::engine::indexer::suppress_self_write(&parent_logical, crate::engine::indexer::SELF_WRITE_MASK_MS);
    crate::engine::indexer::suppress_self_write(&parent_physical, crate::engine::indexer::SELF_WRITE_MASK_MS);

    let parent_existed: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1)",
            rusqlite::params![parent_id],
            |r| r.get(0),
        )
        .unwrap_or(false);
    let dir_existed = section_dir_physical.exists();
    if !dir_existed {
        if let Err(error) = std::fs::create_dir_all(&section_dir_physical) {
            return Err(format!("STORAGE_ERROR: {error}"));
        }
    }
    let created_dir = (!dir_existed).then_some(section_dir_physical.as_path());
    let previous_parent_bytes = std::fs::read(&parent_physical).ok();
    let parent_physical_existed = parent_physical.exists();
    let mut created_files: Vec<PathBuf> = Vec::new();
    for (_, _, content, physical, _) in &prepared {
        if let Err(error) = std::fs::write(physical, content) {
            rollback_split_files(&created_files, created_dir);
            return Err(format!("STORAGE_ERROR: {error}"));
        }
        created_files.push(physical.clone());
    }
    if let Err(error) = write_parent_atomically(&parent_physical, &request.parent_content) {
        rollback_split_files(&created_files, created_dir);
        return Err(format!("STORAGE_ERROR: {error}"));
    }

    // One SQLite transaction for every created section + parent + folder counts.
    let mut added_folders: Vec<String> = Vec::new();
    let db_result = (|| -> Result<Vec<crate::vault_tree::VaultTreeDeltaNote>, String> {
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        let created_folders =
            vault_tree::ensure_folder_chain(&tx, &root_key, &effective_section_rel)?;
        added_folders.extend(created_folders);
        let mut added_notes = Vec::new();
        for (title, _file_name, content, physical, id) in &prepared {
            let (mtime_ns, size_bytes) = vault_tree::stat_for_path(physical);
            let display_title = if title.trim().is_empty() {
                Path::new(id)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default()
            } else {
                title.clone()
            };
            crate::knowledge::sync_in_tx(&tx, &scope.vault_id, id, content)?;
            db::upsert_note_with_stat_in_tx(
                &tx,
                id,
                &display_title,
                id,
                &crate::watcher::extract_aliases(content),
                mtime_ns,
                size_bytes,
                Some(&effective_section_rel),
            )?;
            db::set_knowledge_note_stat_in_tx(
                &tx,
                &scope.vault_id,
                id,
                mtime_ns,
                size_bytes,
                Some(&effective_section_rel),
            )?;
            let _ = db::sync_note_tags_in_tx(&tx, id, content);
            let _ = db::update_links_flat_in_tx(&tx, id, &db::extract_applied_links(content));
            vault_tree::adjust_folder_note_count(&tx, &root_key, &effective_section_rel, 1)?;
            let relative_path =
                vault_tree::relative_slashes(&root, Path::new(id)).unwrap_or_default();
            added_notes.push(vault_tree::VaultTreeDeltaNote {
                path: id.clone(),
                relative_path,
                title: display_title,
                updated_at: mtime_ns.map(|ns| ns / 1_000_000_000).unwrap_or(0),
            });
        }
        // Parent note update.
        let (pmtime, psize) = vault_tree::stat_for_path(&parent_physical);
        let parent_title = Path::new(&parent_id)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        crate::knowledge::sync_in_tx(
            &tx,
            &scope.vault_id,
            &parent_id,
            &request.parent_content,
        )?;
        db::upsert_note_with_stat_in_tx(
            &tx,
            &parent_id,
            &parent_title,
            &parent_id,
            &crate::watcher::extract_aliases(&request.parent_content),
            pmtime,
            psize,
            Some(&crate::vault_tree::parent_rel_of(&parent_rel)),
        )?;
        db::set_knowledge_note_stat_in_tx(
            &tx,
            &scope.vault_id,
            &parent_id,
            pmtime,
            psize,
            Some(&crate::vault_tree::parent_rel_of(&parent_rel)),
        )?;
        let _ = db::sync_note_tags_in_tx(&tx, &parent_id, &request.parent_content);
        let _ = db::update_links_flat_in_tx(
            &tx,
            &parent_id,
            &db::extract_applied_links(&request.parent_content),
        );
        if !parent_existed {
            let created_parent_folders = vault_tree::adjust_folder_note_count(
                &tx,
                &root_key,
                &crate::vault_tree::parent_rel_of(&parent_rel),
                1,
            )?;
            added_folders.extend(created_parent_folders);
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(added_notes)
    })();
    let added_notes = match db_result {
        Ok(value) => value,
        Err(error) => {
            rollback_split_files(&created_files, created_dir);
            if parent_physical_existed {
                if let Some(bytes) = &previous_parent_bytes {
                    let _ = std::fs::write(&parent_physical, bytes);
                }
            } else {
                let _ = std::fs::remove_file(&parent_physical);
            }
            return Err(format!("STORAGE_ERROR: {error}"));
        }
    };
    let response = ApplyNoteSplitResponse {
        created_paths: prepared.iter().map(|(_, _, _, _, id)| id.clone()).collect(),
        section_dir: effective_section_rel.clone(),
        graph_version: db::current_graph_version(Some(conn)),
    };
    let draft = crate::vault_tree::VaultTreeDeltaDraft {
        kind: "split".into(),
        added_notes,
        removed_paths: Vec::new(),
        moved_entries: Vec::new(),
        added_folders,
        removed_folders: Vec::new(),
    };
    Ok((response, draft))
}

#[tauri::command]
pub async fn apply_note_split(
    app: tauri::AppHandle,
    request: ApplyNoteSplitRequest,
) -> Result<ApplyNoteSplitResponse, String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        let _mutation = crate::knowledge::operations::lock()?;
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before applying a split".to_string())?;
        let conn = crate::db::init_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let router = crate::relocation::router_from_app(&app);
        let (response, draft) =
            apply_note_split_core(&conn, &scope, &router, request)?;
        let root_key = crate::vault_tree::vault_root_key(&scope.root);
        crate::vault_tree::emit_delta_best_effort(
            &app,
            Some(&conn),
            &scope.root,
            &root_key,
            draft,
        );
        crate::bump_dictionary_revision(&app);
        Ok(response)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_and_headings() {
        let parsed = parse_note(
            "---\ntitle: Test\n---\n\n# Test\n\nIntro\n\n## One\n\nBody\n\n## Two\n\nMore",
        );
        assert_eq!(parsed.frontmatter, "---\ntitle: Test\n---\n");
        assert_eq!(parsed.blocks.len(), 6);
        assert_eq!(parsed.blocks[0].kind, "heading");
        assert_eq!(parsed.blocks[0].level, Some(1));
        assert_eq!(parsed.blocks[1].kind, "paragraph");
        assert_eq!(parsed.blocks[2].level, Some(2));
    }

    #[test]
    fn outline_handles_level_jumps() {
        let parsed = parse_note("# Book\n\nIntro\n\n### Deep\n\nBody\n\n## Sibling\n\nMore");
        let headings = heading_blocks(&parsed.blocks);
        let outline = to_outline(
            &parsed.blocks,
            &build_outline_drafts(&parsed.blocks, &headings, 0),
        );
        assert_eq!(outline.len(), 1);
        assert_eq!(outline[0].children.len(), 2);
        assert_eq!(outline[0].children[0].level, 3);
        assert_eq!(outline[0].children[1].level, 2);
    }

    #[test]
    fn split_preserves_blocks_and_is_deterministic() {
        let content = "# Note\n\nIntro\n\n## One\n\nAlpha\n\n## Two\n\nBeta\n";
        let parsed = parse_note(content);
        let sections = select_headings(&parsed.blocks, 2);
        let plan = render_plan(&parsed, "Note", sections, &[]).unwrap();
        assert_eq!(plan.sections.len(), 2);
        assert!(plan.sections[0].content.contains("Alpha"));
        assert!(plan.sections[0]
            .content
            .starts_with("# One\n\n> Part of [[Note]]"));
        assert!(plan.parent_content.contains("- [[One]]"));
        assert!(plan.parent_content.contains("- [[Two]]"));
    }

    #[test]
    fn candidate_headings_are_conservative() {
        let parsed = parse_note("PLANT PHYSIOLOGY\n\nPage 4\n\n12\n\nA sentence with a full stop.\n\nExecutive Summary\n\n00:00 Welcome back.");
        assert!(candidate_heading(&parsed.blocks[0]));
        assert!(!candidate_heading(&parsed.blocks[1]));
        assert!(!candidate_heading(&parsed.blocks[2]));
        assert!(!candidate_heading(&parsed.blocks[3]));
        assert!(candidate_heading(&parsed.blocks[4]));
        assert!(candidate_heading(&parsed.blocks[5]));
    }

    #[test]
    fn auto_prefers_h2_over_h1() {
        let parsed = parse_note("# Note\n\nIntro\n\n## One\n\nA\n\n## Two\n\nB");
        assert_eq!(choose_auto_level(&parsed.blocks), Some(2));
    }

    #[test]
    fn paragraph_chunks_never_leave_one_section() {
        let parsed = parse_note("alpha\n\nbeta\n\ngamma\n\ndelta");
        let chunks = paragraph_chunks(&parsed.blocks, 1);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0], (0, 1));
        assert_eq!(chunks[1], (2, 3));
    }

    #[test]
    fn crlf_frontmatter_offsets_are_safe() {
        let parsed = parse_note("---\r\ntitle: Test\r\n---\r\n\r\n# Test\r\n\r\nBody");
        assert_eq!(parsed.frontmatter, "---\ntitle: Test\n---\n");
        assert_eq!(parsed.blocks[0].text, "# Test");
        assert_eq!(parsed.blocks[0].start_line, 5);
    }

    #[test]
    fn inspection_reports_heading_and_paragraph_options() {
        let value = inspect(
            "# Note\n\nIntro\n\n## One\n\nA\n\n## Two\n\nB",
            "Note",
            None,
        )
        .unwrap();
        assert_eq!(value.outline.len(), 1);
        assert_eq!(value.outline[0].children.len(), 2);
        assert!(value
            .split_options
            .iter()
            .any(|o| o.mode == "headings" && o.level == Some(2)));
        assert!(value.split_options.iter().any(|o| o.mode == "paragraph"));
        assert!(value.split_options.iter().any(|o| {
            o.mode == "semantic" && o.level.is_none() && o.label == "Semantic · local embeddings"
        }));
        assert!(value.warnings.is_empty());
    }

    #[test]
    fn topics_without_model_is_not_handled_deterministically() {
        let parsed = parse_note("# Note\n\nA\n\nB");
        assert!(deterministic_sections(&parsed.blocks, SplitMode::Topics, None, 6000).is_err());
    }

    #[test]
    fn topics_fallback_is_deterministic_auto_and_needs_no_lfm() {
        let content = (0..6)
            .map(|i| format!(
                "Paragraph {i} discusses osmosis and membrane transport in enough detail to stand alone as a block of content in the note."
            ))
            .collect::<Vec<_>>()
            .join("\n\n");
        let parsed = parse_note(&content);
        let (mode, level, sections) =
            deterministic_sections(&parsed.blocks, SplitMode::Auto, None, 500).unwrap();
        assert_eq!(mode, SplitMode::Paragraph);
        assert!(level.is_none());
        assert!(sections.len() >= 2);
        // The semantic topic segmenter itself is model-agnostic and already
        // covered with a fake embedder; EmbeddingGemma is its primary
        // implementation and no external GGUF worker dependency exists.
        assert_eq!(model::MODEL_NAME, "embeddinggemma-300m");
    }

    #[test]
    fn titles_are_link_safe() {
        assert_eq!(
            truncate_title("A [bracketed] #heading | title"),
            "A bracketed heading title"
        );
        assert_eq!(
            sanitize_file_name("A [bracketed] #heading ^id"),
            "A bracketed heading id"
        );
    }

    #[test]
    fn file_names_are_deduplicated() {
        let mut used = HashSet::new();
        let existing = HashSet::from(["one.md".to_string()]);
        assert_eq!(unique_file_name("One", &mut used, &existing), "One-2");
        assert_eq!(unique_file_name("One", &mut used, &existing), "One-3");
    }

    #[test]
    fn sanitize_folder_name_matches_frontend_rules() {
        assert_eq!(sanitize_folder_name("a/b:c*?<>"), "abc");
        assert_eq!(sanitize_folder_name("Book...  "), "Book");
        assert_eq!(sanitize_folder_name("   "), "sections");
        let long = "x".repeat(100);
        assert_eq!(sanitize_folder_name(&long).chars().count(), 80);
    }

    #[test]
    fn plan_split_subfolder_only_collisions_ignore_unrelated_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("Folder/Book")).unwrap();
        std::fs::create_dir_all(root.join("Other")).unwrap();
        std::fs::write(root.join("Folder/Book/One.md"), "# existing").unwrap();
        std::fs::write(root.join("Other/Two.md"), "# unrelated").unwrap();

        let request = NoteSplitRequest {
            title: "Book".into(),
            content: "# Book\n\nIntro\n\n## One\n\nAlpha\n\n## Two\n\nBeta\n".into(),
            mode: SplitMode::Headings,
            level: Some(2),
            target_chars: None,
            existing_paths: vec![
                root.join("Other/Two.md").to_string_lossy().to_string(),
                root.join("Folder/Book/Two.md").to_string_lossy().to_string(),
            ],
            vault_path: Some(root.to_string_lossy().to_string()),
            parent_note_path: Some(
                root.join("Folder/Book.md").to_string_lossy().to_string(),
            ),
            allow_model: false,
            allow_embeddings: false,
        };
        let collision_paths = collision_paths_for_split(Some(&root), None, None, &request).unwrap();
        assert!(collision_paths
            .iter()
            .any(|p| p.ends_with("Folder/Book/One.md") || p.ends_with("Folder\\Book\\One.md")));
        assert!(collision_paths
            .iter()
            .any(|p| p.ends_with("Folder/Book/Two.md") || p.ends_with("Folder\\Book\\Two.md")));
        assert!(!collision_paths.iter().any(|p| p.ends_with("Other/Two.md")));

        let parsed = parse_note(&request.content);
        let sections = select_headings(&parsed.blocks, 2);
        let plan = render_plan(&parsed, &request.title, sections, &collision_paths).unwrap();
        assert_eq!(plan.sections[0].file_name, "One-2");
        // "Two" exists in the target subfolder via explicit existingPaths, so
        // it is deduplicated too; the unrelated Other/Two.md did not matter.
        assert_eq!(plan.sections[1].file_name, "Two-2");
    }

    fn split_scope() -> (tempfile::TempDir, db::Database, crate::knowledge::Scope, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let database = db::Database::open(":memory:").unwrap();
        let vault_id = crate::knowledge::vault(&database.conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: root.clone(),
            generation: "test".into(),
        };
        (dir, database, scope, root)
    }

    #[test]
    fn apply_note_split_writes_and_indexes_atomically_even_deep() {
        let (_dir, database, scope, root) = split_scope();
        std::fs::write(root.join("Book.md"), "# Book\n\nOld").unwrap();
        let router = crate::relocation::PathRouter::default();
        let deep_dir = "L1/L2/L3/L4/L5/L6/L7/Book";
        let request = ApplyNoteSplitRequest {
            vault_path: scope.root.to_string_lossy().to_string(),
            parent_note_path: root.join("Book.md").to_string_lossy().to_string(),
            parent_content: "# Book\n\n## Sections\n\n- [[One]]\n- [[Two]]\n".into(),
            section_dir: deep_dir.into(),
            sections: vec![
                ApplyNoteSplitSection {
                    title: "One".into(),
                    file_name: "One".into(),
                    content: "# One\n\nAlpha\n".into(),
                },
                ApplyNoteSplitSection {
                    title: "Two".into(),
                    file_name: "Two".into(),
                    content: "# Two\n\nBeta\n".into(),
                },
            ],
        };
        let (response, draft) =
            apply_note_split_core(&database.conn, &scope, &router, request).unwrap();
        assert_eq!(response.section_dir, deep_dir);
        assert_eq!(response.created_paths.len(), 2);
        assert!(response.graph_version > 0);
        assert_eq!(draft.kind, "split");
        assert!(root.join("L1/L2/L3/L4/L5/L6/L7/Book/One.md").exists());
        assert!(root.join("L1/L2/L3/L4/L5/L6/L7/Book/Two.md").exists());
        assert!(std::fs::read_to_string(root.join("Book.md"))
            .unwrap()
            .contains("## Sections"));
        let root_key = vault_tree::vault_root_key(&root);
        let folder_folder_count: i64 = database
            .conn
            .query_row(
                "SELECT direct_folder_count FROM vault_folders WHERE vault_root=?1 AND rel_path='L1'",
                rusqlite::params![root_key],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(folder_folder_count, 1);
        let note_count: i64 = database
            .conn
            .query_row(
                "SELECT direct_note_count FROM vault_folders WHERE vault_root=?1 AND rel_path=?2",
                rusqlite::params![root_key, deep_dir],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(note_count, 2);
        let indexed_cell: i64 = database
            .conn
            .query_row(
                "SELECT count(*) FROM notes WHERE id=?1",
                rusqlite::params![crate::path_util::path_id(
                    &root.join("L1/L2/L3/L4/L5/L6/L7/Book/One.md")
                )],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(indexed_cell, 1);

        // 33-level section folder is rejected.
        let too_deep = (1..=33)
            .map(|i| format!("D{i}"))
            .collect::<Vec<_>>()
            .join("/");
        let rejected = apply_note_split_core(
            &database.conn,
            &scope,
            &router,
            ApplyNoteSplitRequest {
                vault_path: scope.root.to_string_lossy().to_string(),
                parent_note_path: root.join("Book.md").to_string_lossy().to_string(),
                parent_content: "# Book\n".into(),
                section_dir: too_deep,
                sections: vec![ApplyNoteSplitSection {
                    title: "X".into(),
                    file_name: "X".into(),
                    content: "# X\n".into(),
                }],
            },
        );
        assert!(rejected.unwrap_err().starts_with("INVALID_INPUT:"));
    }

    #[test]
    fn apply_note_split_rolls_back_created_files_when_parent_write_fails() {
        let (_dir, database, scope, root) = split_scope();
        // Parent path is a directory, so replacing it atomically fails after
        // the section files were written.
        std::fs::create_dir_all(root.join("BadParent.md")).unwrap();
        let router = crate::relocation::PathRouter::default();
        let request = ApplyNoteSplitRequest {
            vault_path: scope.root.to_string_lossy().to_string(),
            parent_note_path: root.join("BadParent.md").to_string_lossy().to_string(),
            parent_content: "# Parent\n".into(),
            section_dir: "RollbackBook".into(),
            sections: vec![
                ApplyNoteSplitSection {
                    title: "One".into(),
                    file_name: "One".into(),
                    content: "# One\n".into(),
                },
                ApplyNoteSplitSection {
                    title: "Two".into(),
                    file_name: "Two".into(),
                    content: "# Two\n".into(),
                },
            ],
        };
        let error = apply_note_split_core(&database.conn, &scope, &router, request).unwrap_err();
        assert!(error.starts_with("STORAGE_ERROR:"), "{error}");
        assert!(!root.join("RollbackBook/One.md").exists());
        assert!(!root.join("RollbackBook/Two.md").exists());
        assert!(!root.join("RollbackBook").exists());
    }
}
