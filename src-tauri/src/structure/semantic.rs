//! Semantic section proposal from local embeddings.
//!
//! The segmenter is deliberately independent of ONNX: it accepts any
//! [`Embedder`], so the boundary math and title extraction are unit-testable
//! with a fake model. EmbeddingGemma is the primary production embedder; the
//! existing BGE engine is the fallback. The segmenter only proposes starts for
//! whole blocks. It never splits a block and never writes note text.

use super::{candidate_heading, heading_text, timestamp_heading, SelectedSection, StructureBlock};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// Hard cap on the dynamic-programming input. Larger notes fall back to the
/// deterministic paragraph/auto split instead of paying quadratic-ish cost.
const MAX_UNITS: usize = 400;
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
    if blocks.len() > MAX_UNITS {
        return Err(format!(
            "LIMIT: {} blocks exceeds the {MAX_UNITS}-block semantic split cap",
            blocks.len()
        ));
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

fn window(blocks: &[StructureBlock], boundary: usize, left: bool) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let mut chars = 0usize;
    if left {
        let mut j = boundary;
        while j > 0 {
            let text = &blocks[j - 1].text;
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
        while j < blocks.len() {
            let text = &blocks[j].text;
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

/// Pure segmenter: embeds candidate windows and picks the best block
/// partition. Exposed to tests with a fake embedder.
pub(crate) fn segment_blocks(
    blocks: &[StructureBlock],
    title: &str,
    target: usize,
    embedder: &dyn Embedder,
) -> Result<Vec<SelectedSection>, String> {
    let n = blocks.len();
    if n < 2 {
        return Err("not enough blocks".into());
    }
    if n > MAX_UNITS {
        return Err(format!(
            "{} blocks exceeds the {MAX_UNITS}-block semantic split cap",
            n
        ));
    }
    let first_start = if leading_title_h1(blocks, title) {
        1
    } else {
        0
    };
    if n - first_start < 2 {
        return Err("not enough content blocks after the note title".into());
    }

    // Candidate boundaries: every block start after the first section start.
    let boundaries: Vec<usize> = (first_start + 1..n).collect();

    let mut texts = Vec::with_capacity(boundaries.len() * 2);
    for &boundary in &boundaries {
        texts.push(window(blocks, boundary, true));
        texts.push(window(blocks, boundary, false));
    }
    let vectors = embedder.embed(&texts)?;
    if vectors.len() != texts.len() {
        return Err(format!(
            "embedder returned {} vectors for {} windows",
            vectors.len(),
            texts.len()
        ));
    }

    // Dissimilarity at boundary i compares the text before i with the text at
    // and after i. A bonus lowers the cut cost for genuine heading-like blocks.
    let mut raw = vec![0f32; n];
    for (index, &boundary) in boundaries.iter().enumerate() {
        // Never cut immediately after a heading: the heading and the content
        // it introduces belong to the same section. Without this an embedding
        // window that straddles the heading can look like a second topic shift.
        if blocks[boundary - 1].level.is_some() {
            continue;
        }
        let left = &vectors[2 * index];
        let right = &vectors[2 * index + 1];
        let mut dissimilarity = 1.0 - cosine(left, right);
        if !dissimilarity.is_finite() {
            dissimilarity = 0.0;
        }
        if candidate_heading(&blocks[boundary]) || timestamp_heading(&blocks[boundary]) {
            dissimilarity += HEADING_BONUS;
        }
        raw[boundary] = dissimilarity.clamp(0.0, 2.0);
    }

    // Smooth across adjacent candidate boundaries to suppress single-block
    // embedding noise.
    let mut cost = vec![0f32; n];
    for boundary in first_start + 1..n {
        let previous = if boundary > first_start + 1 {
            raw[boundary - 1]
        } else {
            raw[boundary]
        };
        let next = if boundary + 1 < n {
            raw[boundary + 1]
        } else {
            raw[boundary]
        };
        cost[boundary] = 0.25 * previous + 0.5 * raw[boundary] + 0.25 * next;
        // Keep the "never cut after a heading" rule hard: smoothing must not
        // re-introduce a cut that would orphan a heading from its content.
        if blocks[boundary - 1].level.is_some() {
            cost[boundary] = 0.0;
        }
    }

    // Prefix sums: cost prefix and character prefix.
    let mut cost_prefix = vec![0f32; n + 1];
    let mut char_prefix = vec![0usize; n + 1];
    for i in 0..n {
        cost_prefix[i + 1] = cost_prefix[i] + cost[i];
        char_prefix[i + 1] = char_prefix[i] + blocks[i].text.chars().count().max(1);
    }
    let total_chars = char_prefix[n] - char_prefix[first_start];
    let effective_target = target.min(total_chars * 3 / 5).max(200);
    let minimum = (effective_target / 6).clamp(120, 800).min(total_chars / 2);
    let maximum = (effective_target * 3 / 2).max(minimum * 2);

    let mut best = vec![f32::INFINITY; n + 1];
    let mut previous = vec![usize::MAX; n + 1];
    best[first_start] = 0.0;
    for end in first_start + 1..=n {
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

    if !best[n].is_finite() {
        return Err("no valid semantic partition within the size limits".into());
    }
    let mut starts = Vec::new();
    let mut cursor = n;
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

    let idf = build_idf(blocks);
    let mut used = HashSet::new();
    let mut sections = Vec::with_capacity(starts.len());
    for (index, &start) in starts.iter().enumerate() {
        let end = starts
            .get(index + 1)
            .map(|next| next.saturating_sub(1))
            .unwrap_or(n - 1);
        let section = section_title(blocks, start, end, index + 1, &mut used, title, &idf);
        sections.push(SelectedSection {
            start,
            end,
            title: section,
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

    #[test]
    fn too_many_blocks_is_rejected() {
        let content = (0..MAX_UNITS + 2)
            .map(|i| format!("paragraph {i}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        let parsed = blocks(&content);
        assert!(segment_blocks(&parsed, "Notes", 6000, &FakeEmbedder).is_err());
    }
}
