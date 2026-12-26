//! Semantic section proposal from local embeddings.
//!
//! The segmenter is deliberately independent of ONNX: it accepts any
//! [`Embedder`], so the boundary math and title extraction are unit-testable
//! with a fake model. EmbeddingGemma is the primary production embedder; the
//! existing BGE engine is the fallback. The segmenter only proposes starts for
//! whole blocks. It never splits a block and never writes note text.

use super::{
    candidate_heading, gemma::mean_pool_l2_normalized, heading_text, timestamp_heading,
    SelectedSection, StructureBlock,
};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// Upper bound on dynamic-programming units. Larger notes are compressed into
/// macro-units instead of failing with a hard `LIMIT` error.
const MAX_UNITS: usize = 400;
/// Target characters per compressed macro-unit (same scale as the 1,800-char
/// embedding chunk size).
const MACRO_UNIT_TARGET_CHARS: usize = 1_800;
/// Characters per left/right comparison window. Windows include whole blocks.
const WINDOW_CHARS: usize = 700;
/// Stop growing a comparison window once it holds this much text. Without a
/// floor a single short block would give the embedder almost no context; a
/// generous ceiling lets very short blocks aggregate. Bounding the window also
/// stops a boundary near a topic shift from comparing against the *previous*
/// topic, which would otherwise create a phantom second boundary.
const MIN_WINDOW_CHARS: usize = 120;
const MIN_TITLE_WORDS: usize = 3;
/// Per-section penalty in the dynamic program. Removing a boundary from a
/// section's internal-dissimilarity sum always lowers that sum, so without a
/// penalty the cheapest partition would cut at every size-legal boundary.
/// This threshold makes a cut worthwhile only when the boundary really is more
/// dissimilar than the document's ordinary transitions.
const BOUNDARY_PENALTY: f32 = 0.30;
/// Headings are stronger evidence than raw cosine: raise their boundary score.
const HEADING_BONUS: f32 = 0.15;
/// Oversized windows/blocks are split into overlapping chunks of at most this
/// many characters before embedding and L2-normalized mean pooling.
const WINDOW_CHUNK_CHARS: usize = 1_800;
const WINDOW_CHUNK_OVERLAP: usize = 200;
/// Adjacent proposed sections at or above this averaged-topic cosine merge.
const SECTION_COHERENCE_MERGE_THRESHOLD: f32 = 0.88;

pub(crate) trait Embedder {
    fn name(&self) -> &'static str;
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String>;
}

pub(crate) struct SemanticOutcome {
    pub sections: Vec<SelectedSection>,
    pub model: String,
    pub elapsed_ms: u64,
    pub warnings: Vec<String>,
}

/// Legacy BGE fallback used only when EmbeddingGemma cannot be loaded (for
/// example a machine offline with an existing bge cache). The primary model
/// is always the shared EmbeddingGemma instance.
struct BgeEmbedder(tauri::AppHandle);

impl Embedder for BgeEmbedder {
    fn name(&self) -> &'static str {
        "bge-base-en-v1.5-q"
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        crate::engine::embeddings::bge_fallback_embed(&self.0, texts)
    }
}

/// Tries EmbeddingGemma first, then BGE. Returns an error only when neither
/// model can run; the caller falls back to the deterministic split.
pub(crate) fn split(
    app: &tauri::AppHandle,
    blocks: &[StructureBlock],
    title: &str,
    target: usize,
) -> Result<SemanticOutcome, String> {
    if blocks.len() < 2 {
        return Err("INVALID_INPUT: not enough content blocks for a semantic split".into());
    }
    let mut failures = Vec::new();

    match super::gemma::embedder(app) {
        Ok(embedder) => {
            let model = embedder.name().to_string();
            match timed_segment(blocks, title, target, embedder.as_ref()) {
                Ok((sections, elapsed_ms)) => {
                    return Ok(SemanticOutcome {
                        sections,
                        model,
                        elapsed_ms,
                        warnings: Vec::new(),
                    })
                }
                Err(error) => failures.push(format!("EmbeddingGemma: {error}")),
            }
        }
        Err(error) => failures.push(format!("EmbeddingGemma: {error}")),
    }

    let embedder = BgeEmbedder(app.clone());
    let model = embedder.name().to_string();
    match timed_segment(blocks, title, target, &embedder) {
        Ok((sections, elapsed_ms)) => {
            return Ok(SemanticOutcome {
                sections,
                model,
                elapsed_ms,
                warnings: Vec::new(),
            })
        }
        Err(error) => failures.push(format!("BGE: {error}")),
    }

    Err(format!(
        "no local embedding model was usable ({})",
        failures.join("; ")
    ))
}

fn timed_segment(
    blocks: &[StructureBlock],
    title: &str,
    target: usize,
    embedder: &dyn Embedder,
) -> Result<(Vec<SelectedSection>, u64), String> {
    let start = Instant::now();
    let sections = segment_blocks(blocks, title, target, embedder)?;
    Ok((sections, start.elapsed().as_millis() as u64))
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0f32;
    let mut na = 0f32;
    let mut nb = 0f32;
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denominator = na.sqrt() * nb.sqrt();
    if denominator <= f32::EPSILON {
        0.0
    } else {
        dot / denominator
    }
}

fn title_key(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// True when the first block is an H1 that repeats the requested note title.
/// Such a block belongs to the parent intro and must never start a section.
fn leading_title_h1(blocks: &[StructureBlock], title: &str) -> bool {
    let Some(first) = blocks.first() else {
        return false;
    };
    if first.level != Some(1) {
        return false;
    }
    let first_key = title_key(&heading_text(&first.text));
    let title_key = title_key(title);
    !first_key.is_empty() && first_key == title_key
}

/// One DP unit: either a single original block or a compressed macro-unit
/// spanning a contiguous run of original `StructureBlock` indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MacroUnit {
    /// Inclusive index of the first original block in this unit.
    pub start: usize,
    /// Inclusive index of the last original block in this unit.
    pub end: usize,
    pub text: String,
    /// True when the unit starts on a heading-like/timestamp original block.
    pub heading_start: bool,
    /// True when the unit's last original block is an explicit Markdown heading
    /// (cuts immediately after it are suppressed).
    pub ends_level_heading: bool,
    /// True when the unit starts on an explicit heading tier (Markdown heading
    /// or transcript timestamp) that coherence merging must never cross.
    pub explicit_heading_start: bool,
}

fn unit_from_block(index: usize, block: &StructureBlock) -> MacroUnit {
    MacroUnit {
        start: index,
        end: index,
        text: block.text.clone(),
        heading_start: candidate_heading(block) || timestamp_heading(block),
        ends_level_heading: block.level.is_some(),
        explicit_heading_start: block.level.is_some() || timestamp_heading(block),
    }
}

fn is_heading_like(block: &StructureBlock) -> bool {
    candidate_heading(block) || timestamp_heading(block)
}

fn group_blocks_into_units(blocks: &[StructureBlock], target_chars: usize) -> Vec<MacroUnit> {
    let target = target_chars.max(1);
    let mut units = Vec::new();
    let mut index = 0usize;
    while index < blocks.len() {
        let block = &blocks[index];
        if is_heading_like(block) {
            units.push(unit_from_block(index, block));
            index += 1;
            continue;
        }
        let start = index;
        let mut end = index;
        let mut chars = block.text.chars().count();
        index += 1;
        while index < blocks.len() {
            let next = &blocks[index];
            if is_heading_like(next) {
                break;
            }
            let next_chars = next.text.chars().count();
            if chars > target || chars + 2 + next_chars > target {
                break;
            }
            chars += 2 + next_chars;
            end = index;
            index += 1;
        }
        let text = blocks[start..=end]
            .iter()
            .map(|block| block.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        units.push(MacroUnit {
            start,
            end,
            text,
            heading_start: false,
            ends_level_heading: false,
            explicit_heading_start: false,
        });
    }
    units
}

fn coalesce_units_to_fit(mut units: Vec<MacroUnit>, max_units: usize) -> Vec<MacroUnit> {
    let max_units = max_units.max(1);
    while units.len() > max_units && units.len() > 1 {
        // Keep unit 0 intact when possible so a leading title H1 stays mapped
        // to its own original block; merge the shortest adjacent pair among
        // the remaining units.
        let first_candidate = if units.len() > 2 { 1 } else { 0 };
        let mut best = first_candidate;
        let mut best_len = usize::MAX;
        for index in first_candidate..units.len() - 1 {
            let combined = units[index].text.chars().count()
                + 2
                + units[index + 1].text.chars().count();
            if combined < best_len {
                best_len = combined;
                best = index;
            }
        }
        let right = units.remove(best + 1);
        let left = &mut units[best];
        left.end = right.end;
        left.text.push_str("\n\n");
        left.text.push_str(&right.text);
        left.ends_level_heading = right.ends_level_heading;
        // `heading_start` / `explicit_heading_start` remain those of the
        // merged unit's first original block; block-index mapping stays exact.
    }
    units
}

/// Compresses a note with more than `max_units` blocks into macro-units
/// targeting ~1,800 characters, scaling the target smoothly until the unit
/// count fits. Heading/timestamp starts remain clean unit boundaries, and each
/// unit records the exact original block range it covers so DP boundaries map
/// back without losing or corrupting content.
pub(crate) fn compress_blocks_into_macro_units(
    blocks: &[StructureBlock],
    max_units: usize,
) -> Vec<MacroUnit> {
    if blocks.is_empty() {
        return Vec::new();
    }
    let max_units = max_units.max(1);
    let total_chars: usize = blocks.iter().map(|block| block.text.chars().count().max(1)).sum();
    let mut target = MACRO_UNIT_TARGET_CHARS;
    let mut units = group_blocks_into_units(blocks, target);
    let mut attempts = 0usize;
    while units.len() > max_units
        && attempts < 48
        && target < total_chars.saturating_mul(2).max(MACRO_UNIT_TARGET_CHARS)
    {
        let ratio = units.len() as f64 / max_units as f64;
        let next = ((target as f64) * ratio.max(1.2)).ceil() as usize;
        let next = next.max(target + 1);
        if next == target {
            break;
        }
        target = next;
        units = group_blocks_into_units(blocks, target);
        attempts += 1;
    }
    if units.len() > max_units {
        units = coalesce_units_to_fit(units, max_units);
    }
    units
}

fn window(units: &[MacroUnit], boundary: usize, left: bool) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let mut chars = 0usize;
    if left {
        let mut j = boundary;
        while j > 0 {
            let text = &units[j - 1].text;
            let len = text.chars().count();
            if !parts.is_empty() && chars + len > WINDOW_CHARS {
                break;
            }
            parts.push(text.as_str());
            chars += len + 2;
            j -= 1;
            if chars >= MIN_WINDOW_CHARS {
                break;
            }
        }
        parts.reverse();
    } else {
        let mut j = boundary;
        while j < units.len() {
            let text = &units[j].text;
            let len = text.chars().count();
            if !parts.is_empty() && chars + len > WINDOW_CHARS {
                break;
            }
            parts.push(text.as_str());
            chars += len + 2;
            j += 1;
            if chars >= MIN_WINDOW_CHARS {
                break;
            }
        }
    }
    parts.join("\n\n")
}

/// Splits an oversized window/block into overlapping chunks of at most
/// `max_chars` characters.
fn split_window_chunks(text: &str, max_chars: usize, overlap: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return vec![String::new()];
    }
    let max_chars = max_chars.max(1);
    if chars.len() <= max_chars {
        return vec![text.to_string()];
    }
    let overlap = overlap.min(max_chars.saturating_sub(1));
    let step = (max_chars - overlap).max(1);
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let end = (start + max_chars).min(chars.len());
        chunks.push(chars[start..end].iter().collect());
        if end >= chars.len() {
            break;
        }
        start += step;
    }
    chunks
}

/// Embeds all items in one batched `embedder.embed(...)` call, chunking any
/// item over `WINDOW_CHUNK_CHARS` into overlapping sub-chunks and returning
/// both each item's L2-normalized averaged vector and its chunk vectors.
fn embed_chunked_batch(
    embedder: &dyn Embedder,
    texts: &[String],
) -> Result<(Vec<Vec<f32>>, Vec<Vec<Vec<f32>>>), String> {
    if texts.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut all_chunks: Vec<String> = Vec::new();
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(texts.len());
    for text in texts {
        let start = all_chunks.len();
        all_chunks.extend(split_window_chunks(
            text,
            WINDOW_CHUNK_CHARS,
            WINDOW_CHUNK_OVERLAP,
        ));
        ranges.push((start, all_chunks.len()));
    }
    let vectors = embedder.embed(&all_chunks)?;
    if vectors.len() != all_chunks.len() {
        return Err(format!(
            "embedder returned {} vectors for {} windows",
            vectors.len(),
            all_chunks.len()
        ));
    }
    let mut averaged = Vec::with_capacity(texts.len());
    let mut per_item_chunks = Vec::with_capacity(texts.len());
    for (start, end) in ranges {
        let chunk_vectors = vectors[start..end].to_vec();
        let averaged_vector = mean_pool_l2_normalized(&chunk_vectors)
            .ok_or_else(|| "embedder returned an empty window vector".to_string())?;
        averaged.push(averaged_vector);
        per_item_chunks.push(chunk_vectors);
    }
    Ok((averaged, per_item_chunks))
}

/// Embeds comparison windows in one batched call. Windows (or single long
/// blocks) over 1,800 characters are split into overlapping 1,800-char chunks
/// (200-char overlap) and L2-normalized mean-pooled so late text is never
/// truncated.
fn embed_window_chunked_average(
    embedder: &dyn Embedder,
    windows: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    embed_chunked_batch(embedder, windows).map(|(averaged, _)| averaged)
}

fn truncate_heading(value: &str) -> String {
    let text = value
        .replace(['\n', '\r'], " ")
        .replace(['[', ']', '|', '#', '^', '*', '`', '_'], " ");
    let text = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string();
    if text.chars().count() > 80 {
        text.chars().take(77).collect::<String>() + "…"
    } else {
        text
    }
}

fn word_count(value: &str) -> usize {
    value.split_whitespace().count()
}

fn strip_markdown(line: &str) -> String {
    let mut text = line.trim();
    while let Some(rest) = text.strip_prefix('>') {
        text = rest.trim_start();
    }
    if let Some(rest) = text
        .strip_prefix("- ")
        .or_else(|| text.strip_prefix("* "))
        .or_else(|| text.strip_prefix("+ "))
    {
        text = rest.trim_start();
    } else if let Some((number, rest)) = text.split_once(". ") {
        if !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()) {
            text = rest.trim_start();
        }
    }
    text = text.trim_start_matches('#').trim();
    truncate_heading(text)
}

fn first_substantive(blocks: &[StructureBlock], start: usize, end: usize) -> Option<String> {
    for block in &blocks[start..=end] {
        if block.level.is_some() {
            continue;
        }
        for line in block.text.lines() {
            let candidate = strip_markdown(line);
            if word_count(&candidate) >= MIN_TITLE_WORDS {
                return Some(candidate);
            }
        }
    }
    let joined = blocks[start..=end]
        .iter()
        .filter(|block| block.level.is_none())
        .map(|block| block.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    for sentence in joined.split(['.', '!', '?', '\n']) {
        let candidate = strip_markdown(sentence);
        if word_count(&candidate) >= MIN_TITLE_WORDS {
            return Some(candidate);
        }
    }
    None
}

fn unique_title(base: String, used: &mut HashSet<String>, parent: &str) -> String {
    let parent_key = title_key(parent);
    let mut base = base;
    let mut key = title_key(&base);
    if key == parent_key || used.contains(&key) {
        let mut n = 2usize;
        loop {
            let candidate = truncate_heading(&format!("{base} ({n})"));
            let candidate_key = title_key(&candidate);
            if candidate_key != parent_key && !used.contains(&candidate_key) {
                base = candidate;
                key = candidate_key;
                break;
            }
            n += 1;
            if n > 50 {
                base = format!("Section {n}");
                key = title_key(&base);
                break;
            }
        }
    }
    used.insert(key);
    base
}

const TITLE_STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "these", "those", "from", "into", "onto", "over",
    "under", "between", "among", "about", "above", "below", "after", "before", "also", "such",
    "then", "than", "when", "where", "which", "while", "will", "would", "could", "should", "can",
    "may", "might", "must", "not", "but", "are", "was", "were", "been", "being", "have", "has",
    "had", "they", "them", "their", "there", "here", "what", "who", "whom", "whose", "why", "how",
    "you", "your", "our", "ours", "its", "his", "her", "she", "him", "one", "two", "more", "most",
    "some", "any", "all", "each", "every", "both", "other", "another", "own", "same", "very",
    "just", "only", "even", "still", "well", "because", "through", "during", "within", "without",
    "against", "across", "around", "along", "upon", "using", "used", "use", "new", "many", "much",
];

fn title_terms(text: &str) -> Vec<(String, String)> {
    // (lowercase key, original surface form) in first-occurrence order.
    let mut out = Vec::new();
    for raw in text.split(|c: char| !(c.is_alphanumeric() || c == '-')) {
        let token = raw.trim_matches('-');
        let count = token.chars().count();
        if count < 3 {
            continue;
        }
        let key = token.to_lowercase();
        if TITLE_STOPWORDS.contains(&key.as_str()) || key.chars().all(|c| c.is_numeric()) {
            continue;
        }
        out.push((key, token.to_string()));
    }
    out
}

fn build_idf(blocks: &[StructureBlock]) -> HashMap<String, f32> {
    let mut df: HashMap<String, usize> = HashMap::new();
    for block in blocks {
        let mut seen = HashSet::new();
        for (key, _) in title_terms(&block.text) {
            if seen.insert(key.clone()) {
                *df.entry(key).or_insert(0) += 1;
            }
        }
    }
    let total = blocks.len().max(1) as f32;
    df.into_iter()
        .map(|(key, docs)| {
            let idf = ((1.0 + total) / (1.0 + docs as f32)).ln() + 1.0;
            (key, idf)
        })
        .collect()
}

/// Deterministic extractive title from the section's highest TF-IDF terms.
/// Terms are emitted in their original order of appearance, never invented.
fn tfidf_phrase_title(
    blocks: &[StructureBlock],
    start: usize,
    end: usize,
    idf: &HashMap<String, f32>,
) -> Option<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut first_pos: HashMap<String, (usize, String)> = HashMap::new();
    let mut position = 0usize;
    for block in &blocks[start..=end] {
        for (key, surface) in title_terms(&block.text) {
            *counts.entry(key.clone()).or_insert(0) += 1;
            first_pos.entry(key).or_insert_with(|| {
                let pos = position;
                position += 1;
                (pos, surface)
            });
        }
        position += 1;
    }
    if counts.is_empty() {
        return None;
    }
    let mut scored: Vec<(String, f32, usize)> = counts
        .into_iter()
        .map(|(key, tf)| {
            let idf = idf.get(&key).copied().unwrap_or(1.0);
            let pos = first_pos.get(&key).map(|(p, _)| *p).unwrap_or(usize::MAX);
            (key, tf as f32 * idf, pos)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.2.cmp(&b.2))
            .then(a.0.cmp(&b.0))
    });
    scored.truncate(3);
    scored.sort_by_key(|(_, _, pos)| *pos);
    let phrase = scored
        .iter()
        .filter_map(|(key, _, _)| first_pos.get(key).map(|(_, surface)| surface.as_str()))
        .collect::<Vec<_>>()
        .join(" ");
    if phrase.is_empty() {
        return None;
    }
    let mut chars = phrase.chars();
    let capitalized = match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => phrase,
    };
    Some(truncate_heading(&capitalized))
}

fn section_title(
    blocks: &[StructureBlock],
    start: usize,
    end: usize,
    index: usize,
    used: &mut HashSet<String>,
    parent: &str,
    idf: &HashMap<String, f32>,
) -> String {
    let block = &blocks[start];
    let raw = if block.level.is_some() {
        heading_text(&block.text)
    } else if candidate_heading(block) || timestamp_heading(block) {
        strip_markdown(block.text.lines().next().unwrap_or(""))
    } else {
        tfidf_phrase_title(blocks, start, end, idf)
            .or_else(|| first_substantive(blocks, start, end))
            .unwrap_or_default()
    };
    let cleaned = truncate_heading(&raw);
    let base = if cleaned.is_empty() {
        format!("Section {index}")
    } else {
        cleaned
    };
    unique_title(base, used, parent)
}

#[derive(Clone, Debug)]
struct CoherentSection {
    start_unit: usize,
    end_unit: usize,
    embedding: Option<Vec<f32>>,
}

fn section_chunk_embedding(
    unit_chunks: &[Vec<Vec<f32>>],
    start_unit: usize,
    end_unit: usize,
) -> Option<Vec<f32>> {
    let mut vectors: Vec<Vec<f32>> = Vec::new();
    for chunks in &unit_chunks[start_unit..=end_unit] {
        for vector in chunks {
            vectors.push(vector.clone());
        }
    }
    mean_pool_l2_normalized(&vectors)
}

/// Merges adjacent micro-sections whose chunk-averaged topic embeddings are at
/// least 0.88 cosine-similar, while never crossing an explicit heading and
/// while keeping the merged character size within `maximum_chars`.
fn merge_coherent_sections(
    mut sections: Vec<CoherentSection>,
    char_prefix: &[usize],
    units: &[MacroUnit],
    unit_chunks: &[Vec<Vec<f32>>],
    maximum_chars: usize,
) -> Vec<CoherentSection> {
    loop {
        let mut merged_any = false;
        let mut index = 0usize;
        while index + 1 < sections.len() {
            let right_start = sections[index + 1].start_unit;
            let crosses_explicit_heading = units
                .get(right_start)
                .is_some_and(|unit| unit.explicit_heading_start);
            let left_start = sections[index].start_unit;
            let merged_end = sections[index + 1].end_unit;
            let merged_chars = char_prefix
                .get(merged_end + 1)
                .copied()
                .unwrap_or(0)
                .saturating_sub(char_prefix.get(left_start).copied().unwrap_or(0));
            let within_bounds = merged_chars <= maximum_chars;
            let coherent = match (&sections[index].embedding, &sections[index + 1].embedding) {
                (Some(left), Some(right)) => {
                    cosine(left, right) >= SECTION_COHERENCE_MERGE_THRESHOLD
                }
                _ => false,
            };
            if !crosses_explicit_heading && within_bounds && coherent {
                let combined = section_chunk_embedding(unit_chunks, left_start, merged_end)
                    .or_else(|| sections[index].embedding.clone());
                sections[index].end_unit = merged_end;
                sections[index].embedding = combined;
                sections.remove(index + 1);
                merged_any = true;
            } else {
                index += 1;
            }
        }
        if !merged_any {
            break;
        }
    }
    sections
}

/// Pure segmenter: embeds candidate windows and picks the best (macro-)unit
/// partition. Exposed to tests with a fake embedder.
pub(crate) fn segment_blocks(
    blocks: &[StructureBlock],
    title: &str,
    target: usize,
    embedder: &dyn Embedder,
) -> Result<Vec<SelectedSection>, String> {
    let block_count = blocks.len();
    if block_count < 2 {
        return Err("not enough blocks".into());
    }
    let units: Vec<MacroUnit> = if block_count > MAX_UNITS {
        compress_blocks_into_macro_units(blocks, MAX_UNITS)
    } else {
        blocks
            .iter()
            .enumerate()
            .map(|(index, block)| unit_from_block(index, block))
            .collect()
    };
    let unit_count = units.len();
    if unit_count < 2 {
        return Err("not enough content blocks after macro-unit compression".into());
    }
    let first_start = if leading_title_h1(blocks, title) {
        1
    } else {
        0
    };
    if unit_count.saturating_sub(first_start) < 2 {
        return Err("not enough content blocks after the note title".into());
    }

    // Candidate boundaries: every unit start after the first section start.
    let boundaries: Vec<usize> = (first_start + 1..unit_count).collect();

    let mut texts = Vec::with_capacity(boundaries.len() * 2);
    for &boundary in &boundaries {
        texts.push(window(&units, boundary, true));
        texts.push(window(&units, boundary, false));
    }
    let vectors = embed_window_chunked_average(embedder, &texts)?;
    if vectors.len() != texts.len() {
        return Err(format!(
            "embedder returned {} vectors for {} windows",
            vectors.len(),
            texts.len()
        ));
    }

    // Dissimilarity at boundary i compares the text before i with the text at
    // and after i. A bonus lowers the cut cost for genuine heading-like blocks.
    let mut raw = vec![0f32; unit_count];
    for (index, &boundary) in boundaries.iter().enumerate() {
        // Never cut immediately after a heading: the heading and the content
        // it introduces belong to the same section. Without this an embedding
        // window that straddles the heading can look like a second topic shift.
        if units[boundary - 1].ends_level_heading {
            continue;
        }
        let left = &vectors[2 * index];
        let right = &vectors[2 * index + 1];
        let mut dissimilarity = 1.0 - cosine(left, right);
        if !dissimilarity.is_finite() {
            dissimilarity = 0.0;
        }
        if units[boundary].heading_start {
            dissimilarity += HEADING_BONUS;
        }
        raw[boundary] = dissimilarity.clamp(0.0, 2.0);
    }

    // Smooth across adjacent candidate boundaries to suppress single-block
    // embedding noise.
    let mut cost = vec![0f32; unit_count];
    for boundary in first_start + 1..unit_count {
        let previous = if boundary > first_start + 1 {
            raw[boundary - 1]
        } else {
            raw[boundary]
        };
        let next = if boundary + 1 < unit_count {
            raw[boundary + 1]
        } else {
            raw[boundary]
        };
        cost[boundary] = 0.25 * previous + 0.5 * raw[boundary] + 0.25 * next;
        // Keep the "never cut after a heading" rule hard: smoothing must not
        // re-introduce a cut that would orphan a heading from its content.
        if units[boundary - 1].ends_level_heading {
            cost[boundary] = 0.0;
        }
    }

    // Prefix sums: cost prefix and character prefix.
    let mut cost_prefix = vec![0f32; unit_count + 1];
    let mut char_prefix = vec![0usize; unit_count + 1];
    for i in 0..unit_count {
        cost_prefix[i + 1] = cost_prefix[i] + cost[i];
        char_prefix[i + 1] = char_prefix[i] + units[i].text.chars().count().max(1);
    }
    let total_chars = char_prefix[unit_count] - char_prefix[first_start];
    let max_unit_chars = units
        .iter()
        .map(|unit| unit.text.chars().count().max(1))
        .max()
        .unwrap_or(1);
    let effective_target = target.min(total_chars * 3 / 5).max(200);
    let minimum = (effective_target / 6).clamp(120, 800).min(total_chars / 2);
    let maximum = (effective_target * 3 / 2)
        .max(minimum * 2)
        .max(max_unit_chars);

    let mut best = vec![f32::INFINITY; unit_count + 1];
    let mut previous = vec![usize::MAX; unit_count + 1];
    best[first_start] = 0.0;
    for end in first_start + 1..=unit_count {
        for start in first_start..end {
            if !best[start].is_finite() {
                continue;
            }
            let size = char_prefix[end] - char_prefix[start];
            if size < minimum || size > maximum {
                continue;
            }
            // Internal boundaries are s+1..=end-1; cutting at `start` removes
            // that boundary's dissimilarity from this section's cost.
            let internal = if end > start + 1 {
                cost_prefix[end] - cost_prefix[start + 1]
            } else {
                0.0
            };
            let candidate = best[start] + internal + BOUNDARY_PENALTY;
            if candidate < best[end] {
                best[end] = candidate;
                previous[end] = start;
            }
        }
    }

    if !best[unit_count].is_finite() {
        return Err("no valid semantic partition within the size limits".into());
    }
    let mut starts = Vec::new();
    let mut cursor = unit_count;
    while cursor != first_start {
        let start = previous[cursor];
        if start == usize::MAX {
            return Err("semantic partition backtracking failed".into());
        }
        starts.push(start);
        cursor = start;
    }
    starts.reverse();
    if starts.len() < 2 {
        return Err("semantic split produced fewer than two sections".into());
    }

    // Per-unit chunk embeddings are computed once and reused both for each
    // proposed section's chunk-averaged topic vector and for coherent merges.
    let unit_texts: Vec<String> = units.iter().map(|unit| unit.text.clone()).collect();
    let (_, unit_chunks) = embed_chunked_batch(embedder, &unit_texts)?;
    let proposed: Vec<CoherentSection> = starts
        .iter()
        .enumerate()
        .map(|(index, &start)| {
            let end = starts
                .get(index + 1)
                .map(|next| next.saturating_sub(1))
                .unwrap_or(unit_count - 1);
            CoherentSection {
                start_unit: start,
                end_unit: end,
                embedding: section_chunk_embedding(&unit_chunks, start, end),
            }
        })
        .collect();
    let merged_sections = merge_coherent_sections(
        proposed,
        &char_prefix,
        &units,
        &unit_chunks,
        maximum,
    );

    let idf = build_idf(blocks);
    let mut used = HashSet::new();
    let mut sections = Vec::with_capacity(merged_sections.len());
    for (index, section) in merged_sections.iter().enumerate() {
        let start_block = units[section.start_unit].start;
        let end_block = units[section.end_unit].end;
        let title = section_title(
            blocks,
            start_block,
            end_block,
            index + 1,
            &mut used,
            title,
            &idf,
        );
        sections.push(SelectedSection {
            start: start_block,
            end: end_block,
            title,
        });
    }
    Ok(sections)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fake embedder: vectors are fixed by the first word of the text, so a
    /// repeated topic word yields a high cosine and a topic change a low one.
    struct FakeEmbedder;

    impl Embedder for FakeEmbedder {
        fn name(&self) -> &'static str {
            "fake"
        }

        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
            Ok(texts.iter().map(|text| fake_vector(text)).collect())
        }
    }

    fn fake_vector(text: &str) -> Vec<f32> {
        let lower = text.to_lowercase();
        // Three broad topic clusters. Within a cluster, add a small amount of
        // text-dependent noise so windows are not identical.
        let mut base = if lower.contains("photosynthesis") || lower.contains("chlorophyll") {
            vec![1.0, 0.0, 0.0]
        } else if lower.contains("roman") || lower.contains("empire") {
            vec![0.0, 1.0, 0.0]
        } else if lower.contains("recipe") || lower.contains("flour") {
            vec![0.0, 0.0, 1.0]
        } else {
            vec![0.3, 0.3, 0.3]
        };
        let noise = (text.len() % 7) as f32 / 100.0;
        for value in &mut base {
            *value += noise;
        }
        base
    }

    fn blocks(content: &str) -> Vec<StructureBlock> {
        super::super::parse_note(content).blocks
    }

    fn words(topic: &str, count: usize) -> String {
        (0..count)
            .map(|i| format!("{topic} detail {i}."))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn detects_topic_shift() {
        let topic_a = words("photosynthesis chlorophyll", 8);
        let topic_b = words("roman empire", 8);
        let content = format!("{topic_a}\n\n{topic_a} more\n\n{topic_b}\n\n{topic_b} more");
        let parsed = blocks(&content);
        let sections = segment_blocks(&parsed, "Notes", 900, &FakeEmbedder).unwrap();
        assert_eq!(
            sections.len(),
            2,
            "expected one boundary at the topic shift"
        );
        assert_eq!(sections[0].start, 0);
        assert_eq!(sections[1].start, 2);
        assert!(sections[1].end == parsed.len() - 1);
    }

    #[test]
    fn respects_the_leading_title_h1() {
        let topic_a = words("photosynthesis chlorophyll", 8);
        let topic_b = words("roman empire", 8);
        let content = format!("# Notes\n\n{topic_a}\n\n{topic_b}");
        let parsed = blocks(&content);
        let sections = segment_blocks(&parsed, "Notes", 900, &FakeEmbedder).unwrap();
        assert!(sections.iter().all(|section| section.start >= 1));
        assert_eq!(sections.len(), 2);
    }

    #[test]
    fn respects_existing_headings() {
        let content = format!(
            "# Notes\n\n{}\n\n## Photosynthesis\n\n{}\n\n## Rome\n\n{}",
            words("photosynthesis chlorophyll", 4),
            words("photosynthesis chlorophyll", 8),
            words("roman empire", 8)
        );
        let parsed = blocks(&content);
        let sections = segment_blocks(&parsed, "Notes", 900, &FakeEmbedder).unwrap();
        // A genuine H2 start is kept even in a document whose other content is
        // prose, and the extractive title uses the heading text.
        let rome = sections
            .iter()
            .find(|section| section.start == 4)
            .expect("heading boundary kept");
        assert_eq!(rome.title, "Rome");
        for section in &sections {
            if section.start == 2 {
                assert_eq!(section.title, "Photosynthesis");
            }
        }
    }

    #[test]
    fn enforces_min_and_max_sizes() {
        let content = format!(
            "{}\n\n{}",
            words("photosynthesis chlorophyll", 2),
            words("roman empire", 2)
        );
        let parsed = blocks(&content);
        // The whole document is too small for two minimum-sized sections.
        assert!(segment_blocks(&parsed, "Notes", 900, &FakeEmbedder).is_err());
    }

    #[test]
    fn coverage_is_complete_and_ordered() {
        let parts: Vec<String> = [
            ("photosynthesis chlorophyll", 6),
            ("photosynthesis chlorophyll", 6),
            ("roman empire", 6),
            ("roman empire", 6),
            ("recipe flour", 6),
            ("recipe flour", 6),
        ]
        .iter()
        .map(|(topic, count)| words(topic, *count))
        .collect();
        let parsed = blocks(&parts.join("\n\n"));
        let sections = segment_blocks(&parsed, "Notes", 700, &FakeEmbedder).unwrap();
        assert!(sections.len() >= 2);
        assert_eq!(sections.first().unwrap().start, 0);
        assert_eq!(sections.last().unwrap().end, parsed.len() - 1);
        for pair in sections.windows(2) {
            assert_eq!(pair[0].end + 1, pair[1].start);
        }
    }

    #[test]
    fn titles_are_extractive_and_deduplicated() {
        let parsed = blocks(&format!(
            "{}\n\n{}",
            words("photosynthesis chlorophyll", 8),
            words("roman empire", 8)
        ));
        let sections = segment_blocks(&parsed, "Notes", 700, &FakeEmbedder).unwrap();
        assert!(sections.len() >= 2);
        let titles: HashSet<String> = sections.iter().map(|s| s.title.clone()).collect();
        assert_eq!(titles.len(), sections.len(), "titles must be unique");
        for section in &sections {
            assert!(section.title.chars().count() <= 81);
            assert!(!section.title.is_empty());
            assert!(
                section.title.to_lowercase().contains("photo")
                    || section.title.to_lowercase().contains("roman")
            );
        }
    }

    #[test]
    fn duplicate_titles_get_a_numeric_suffix() {
        let mut used = HashSet::new();
        let first = unique_title("Overview".into(), &mut used, "Parent");
        let second = unique_title("Overview".into(), &mut used, "Parent");
        let parent = unique_title("Parent".into(), &mut used, "Parent");
        assert_eq!(first, "Overview");
        assert_eq!(second, "Overview (2)");
        assert_eq!(parent, "Parent (2)");
    }

    struct RecordingTopicEmbedder {
        calls: std::sync::Mutex<usize>,
        inputs: std::sync::Mutex<Vec<String>>,
    }

    impl RecordingTopicEmbedder {
        fn new() -> Self {
            Self {
                calls: std::sync::Mutex::new(0),
                inputs: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl Embedder for RecordingTopicEmbedder {
        fn name(&self) -> &'static str {
            "recording-topics"
        }

        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
            *self.calls.lock().unwrap() += 1;
            self.inputs.lock().unwrap().extend(texts.iter().cloned());
            Ok(texts
                .iter()
                .map(|text| {
                    let lower = text.to_ascii_lowercase();
                    if lower.contains("photosynthesis") {
                        vec![1.0, 0.0, 0.0]
                    } else if lower.contains("sourdough") {
                        vec![0.0, 1.0, 0.0]
                    } else if lower.contains("roman") {
                        vec![0.0, 0.0, 1.0]
                    } else {
                        vec![0.5, 0.5, 0.0]
                    }
                })
                .collect())
        }
    }

    #[test]
    fn compresses_many_blocks_into_contiguous_macro_units() {
        let content = (0..900)
            .map(|i| {
                format!(
                    "Paragraph number {i} explains a stable factual topic in ordinary prose."
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let parsed = blocks(&content);
        assert!(
            parsed.len() > MAX_UNITS,
            "fixture must exceed {MAX_UNITS} blocks, got {}",
            parsed.len()
        );
        let units = compress_blocks_into_macro_units(&parsed, MAX_UNITS);
        assert!(!units.is_empty());
        assert!(
            units.len() <= MAX_UNITS,
            "expected <= {MAX_UNITS} macro units, got {}",
            units.len()
        );
        assert_eq!(units[0].start, 0);
        assert_eq!(units.last().unwrap().end, parsed.len() - 1);
        assert!(units.iter().any(|unit| unit.end > unit.start));
        for unit in &units {
            assert!(unit.start <= unit.end);
            assert!(unit.end < parsed.len());
            assert!(!unit.text.trim().is_empty());
        }
        for pair in units.windows(2) {
            assert_eq!(pair[0].end + 1, pair[1].start);
        }
    }

    #[test]
    fn large_note_over_500_blocks_splits_without_limit_error() {
        let mut paragraphs = Vec::new();
        for i in 0..190 {
            paragraphs.push(format!(
                "Photosynthesis chlorophyll detail {i} converts light energy inside the chloroplast."
            ));
        }
        for i in 0..190 {
            paragraphs.push(format!(
                "Roman empire detail {i} expanded across the Mediterranean and built roads."
            ));
        }
        for i in 0..190 {
            paragraphs.push(format!(
                "Recipe flour detail {i} kneads dough for sourdough bread in the kitchen."
            ));
        }
        let parsed = blocks(&paragraphs.join("\n\n"));
        assert!(
            parsed.len() > 500,
            "fixture must exceed 500 blocks, got {}",
            parsed.len()
        );
        let sections = segment_blocks(&parsed, "Big Notes", 6000, &FakeEmbedder)
            .expect("macro-unit compression must remove the 400-block hard failure");
        assert!(sections.len() >= 2);
        assert_eq!(sections.first().unwrap().start, 0);
        assert_eq!(sections.last().unwrap().end, parsed.len() - 1);
        for section in &sections {
            assert!(section.start <= section.end);
            assert!(section.end < parsed.len());
        }
        for pair in sections.windows(2) {
            assert_eq!(pair[0].end + 1, pair[1].start);
        }
    }

    #[test]
    fn oversized_windows_and_giant_blocks_chunk_and_average_without_truncation() {
        let text = format!(
            "{} {}",
            "photosynthesis ".repeat(700),
            "sourdough ".repeat(700)
        );
        assert!(text.chars().count() > 8_000);
        let embedder = RecordingTopicEmbedder::new();
        let averaged = embed_window_chunked_average(&embedder, &[text.clone()]).unwrap();
        assert_eq!(averaged.len(), 1);
        assert_eq!(
            *embedder.calls.lock().unwrap(),
            1,
            "all sub-chunks must be embedded in one batched call"
        );
        {
            let recorded = embedder.inputs.lock().unwrap();
            assert!(
                recorded.len() > 4,
                "expected multiple chunks, got {}",
                recorded.len()
            );
            assert!(recorded
                .iter()
                .all(|chunk| chunk.chars().count() <= WINDOW_CHUNK_CHARS));
            assert!(recorded.iter().any(|chunk| chunk.contains("photosynthesis")));
            assert!(recorded.iter().any(|chunk| chunk.contains("sourdough")));
        }
        let pooled = &averaged[0];
        assert!(
            pooled[0] > 0.3 && pooled[1] > 0.3,
            "both early and late content must influence the averaged window: {pooled:?}"
        );
        let norm = pooled.iter().map(|value| value * value).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5);

        let unique_text = (0..1500)
            .map(|index| format!("word{index:04} "))
            .collect::<String>();
        let chunks = split_window_chunks(
            &unique_text,
            WINDOW_CHUNK_CHARS,
            WINDOW_CHUNK_OVERLAP,
        );
        assert!(chunks.len() > 1);
        assert!(chunks
            .iter()
            .all(|chunk| chunk.chars().count() <= WINDOW_CHUNK_CHARS));
        fn overlap_chars(a: &str, b: &str) -> usize {
            let a: Vec<char> = a.chars().collect();
            let b: Vec<char> = b.chars().collect();
            for len in (1..=a.len().min(b.len())).rev() {
                if a[a.len() - len..] == b[..len] {
                    return len;
                }
            }
            0
        }
        for pair in chunks.windows(2) {
            let overlap = overlap_chars(&pair[0], &pair[1]);
            assert!(
                overlap > 0 && overlap <= WINDOW_CHUNK_OVERLAP,
                "expected bounded overlap, got {overlap}"
            );
        }

        let giant = format!(
            "{} {}",
            "photosynthesis ".repeat(420),
            "sourdough ".repeat(250)
        );
        assert!(giant.chars().count() > 8_000);
        let roman = "Roman empire detail expanded across the Mediterranean and built durable roads everywhere. ".repeat(12);
        let parsed = blocks(&format!("{giant}\n\n{roman}"));
        assert_eq!(parsed.len(), 2);
        let embedder = RecordingTopicEmbedder::new();
        let sections = segment_blocks(&parsed, "Giant", 6000, &embedder).unwrap();
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].start, 0);
        assert_eq!(sections[0].end, 0);
        assert_eq!(sections[1].start, 1);
        assert_eq!(sections[1].end, 1);
    }

    #[test]
    fn adjacent_identical_topic_micro_sections_merge_with_bounds_and_heading_barrier() {
        let make_unit = |start: usize, end: usize, text: &str, explicit: bool| MacroUnit {
            start,
            end,
            text: text.to_string(),
            heading_start: explicit,
            ends_level_heading: false,
            explicit_heading_start: explicit,
        };
        let units = vec![
            make_unit(0, 0, "topic a", false),
            make_unit(1, 1, "topic a more", false),
            make_unit(2, 2, "## Heading", true),
            make_unit(3, 3, "topic a after heading", false),
        ];
        let mut char_prefix = vec![0usize];
        for unit in &units {
            char_prefix.push(
                char_prefix.last().copied().unwrap_or(0) + unit.text.chars().count().max(1),
            );
        }
        let unit_chunks: Vec<Vec<Vec<f32>>> = vec![
            vec![vec![1.0, 0.0]],
            vec![vec![1.0, 0.0]],
            vec![vec![1.0, 0.0]],
            vec![vec![1.0, 0.0]],
        ];
        let sections = vec![
            CoherentSection {
                start_unit: 0,
                end_unit: 0,
                embedding: Some(vec![1.0, 0.0]),
            },
            CoherentSection {
                start_unit: 1,
                end_unit: 1,
                embedding: Some(vec![1.0, 0.0]),
            },
            CoherentSection {
                start_unit: 2,
                end_unit: 2,
                embedding: Some(vec![1.0, 0.0]),
            },
            CoherentSection {
                start_unit: 3,
                end_unit: 3,
                embedding: Some(vec![1.0, 0.0]),
            },
        ];

        let merged = merge_coherent_sections(
            sections.clone(),
            &char_prefix,
            &units,
            &unit_chunks,
            1_000,
        );
        assert_eq!(merged.len(), 2, "expected heading barrier to keep two groups");
        assert_eq!((merged[0].start_unit, merged[0].end_unit), (0, 1));
        assert_eq!((merged[1].start_unit, merged[1].end_unit), (2, 3));

        // A small maximum section size blocks both merges.
        let size_blocked = merge_coherent_sections(
            sections.clone(),
            &char_prefix,
            &units,
            &unit_chunks,
            15,
        );
        assert_eq!(size_blocked.len(), 4);

        // Similarity just below/above 0.88 controls merging.
        let close = |cos_value: f32| -> Vec<f32> {
            vec![
                cos_value,
                (1.0 - cos_value * cos_value).max(0.0).sqrt(),
            ]
        };
        let pair_units = vec![
            make_unit(0, 0, "alpha", false),
            make_unit(1, 1, "alpha again", false),
        ];
        let pair_prefix = vec![0, 5, 16];
        let unit_chunks = vec![
            vec![vec![1.0, 0.0]],
            vec![close(0.90)],
        ];
        let pair_sections = |similarity: f32| {
            vec![
                CoherentSection {
                    start_unit: 0,
                    end_unit: 0,
                    embedding: Some(vec![1.0, 0.0]),
                },
                CoherentSection {
                    start_unit: 1,
                    end_unit: 1,
                    embedding: Some(close(similarity)),
                },
            ]
        };
        let above = merge_coherent_sections(
            pair_sections(0.89),
            &pair_prefix,
            &pair_units,
            &unit_chunks,
            1_000,
        );
        assert_eq!(above.len(), 1);
        let below = merge_coherent_sections(
            pair_sections(0.85),
            &pair_prefix,
            &pair_units,
            &unit_chunks,
            1_000,
        );
        assert_eq!(below.len(), 2);
    }
}
