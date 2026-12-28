//! Video visual analysis: scene-change keyframe extraction, perceptual-hash
//! deduplication, batched on-frame OCR and optional vision-model summaries.
use crate::{
    audio::{self, TranscriptSegment},
    cli::VideoVisual,
    ocr, Error, Extraction, Result,
};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

const SCENE_THRESHOLD: f32 = 0.28;
const PERIODIC_KEYFRAME_SECS: u64 = 30;
const MIN_KEYFRAME_INTERVAL_MS: u64 = 5_000;
const MAX_KEYFRAMES: usize = 40;
/// Maximum Hamming distance between 64-bit dHashes considered the same shot.
const DHASH_MAX_DISTANCE: u32 = 8;
/// Consecutive OCR blocks with normalized Jaccard similarity above this are
/// treated as the same slide/screen and merged into one visual block.
const OCR_SIMILARITY_THRESHOLD: f32 = 0.85;
const VISION_BATCH_SIZE: usize = 4;
const MAX_OCR_TEXT_CHARS: usize = 8_000;
const FRAME_CONTEXT_WINDOW_MS: u64 = 20_000;
const MAX_SPOKEN_EXCERPT_CHARS: usize = 500;
const MAX_OCR_EXCERPT_CHARS: usize = 300;
const SPOKEN_AT_TIMESTAMP_WINDOW_MS: u64 = 5_000;
const MAX_SPOKEN_AT_TIMESTAMP_CHARS: usize = 280;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Chapter {
    pub start_ms: u64,
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FramePromptContext {
    pub timestamp_label: String,
    pub chapter_title: Option<String>,
    pub spoken_excerpt: String,
    pub ocr_excerpt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaVisualOutcome {
    pub markdown: String,
    pub warnings: Vec<String>,
    pub used_ocr: bool,
    pub used_vision: bool,
}

#[derive(Debug, Clone)]
pub struct Keyframe {
    pub timestamp_ms: u64,
    pub path: PathBuf,
    pub hash: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VisualBlock {
    pub timestamp_ms: u64,
    pub ocr_text: String,
    pub vision_summary: Option<String>,
    pub frame_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisionConfig {
    #[serde(default)]
    pub provider: String,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: String,
}

/// 64-bit difference hash from a 9x8 grayscale grid.
pub fn dhash_from_gray(gray: &[u8], width: usize, height: usize) -> u64 {
    if width < 9 || height < 8 || gray.len() < width * height {
        return 0;
    }
    let mut hash = 0u64;
    let mut bit = 0u32;
    for y in 0..8 {
        for x in 0..8 {
            let left = gray[y * width + x];
            let right = gray[y * width + x + 1];
            if left > right {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}

/// Computes a perceptual dHash for an image by resizing it to 9x8 grayscale.
pub fn dhash_image(path: &Path) -> std::result::Result<u64, String> {
    let image = image::open(path)
        .map_err(|e| format!("Could not decode keyframe {}: {e}", path.display()))?
        .to_rgb8();
    let small = image::imageops::resize(&image, 9, 8, image::imageops::FilterType::Triangle);
    let mut gray = Vec::with_capacity(9 * 8);
    for pixel in small.pixels() {
        let luma =
            0.299 * pixel[0] as f32 + 0.587 * pixel[1] as f32 + 0.114 * pixel[2] as f32;
        gray.push(luma.round().clamp(0.0, 255.0) as u8);
    }
    Ok(dhash_from_gray(&gray, 9, 8))
}

pub fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Applies minimum-interval throttling and dHash deduplication across the
/// entire candidate timeline, then evenly caps the result to `max_frames`
/// while preserving the first and last frames across the full duration.
pub fn dedupe_keyframes(
    candidates: Vec<Keyframe>,
    min_interval_ms: u64,
    max_frames: usize,
    max_hamming: u32,
) -> Vec<Keyframe> {
    if max_frames == 0 {
        return Vec::new();
    }
    let mut kept: Vec<Keyframe> = Vec::new();
    for candidate in candidates {
        if let Some(last) = kept.last() {
            if candidate.timestamp_ms < last.timestamp_ms.saturating_add(min_interval_ms) {
                // Allow a genuinely different shot inside the throttle window only
                // when the frame is visually very distinct (scene cut), otherwise
                // static talking-head frames are dropped here.
                if hamming_distance(last.hash, candidate.hash) <= max_hamming {
                    continue;
                }
            }
            if hamming_distance(last.hash, candidate.hash) <= max_hamming {
                continue;
            }
        }
        kept.push(candidate);
    }
    if kept.len() <= max_frames {
        return kept;
    }
    if max_frames == 1 {
        return kept.into_iter().take(1).collect();
    }
    let last_index = kept.len() - 1;
    let interior_count = last_index - 1;
    let segments = max_frames - 2;
    let mut selected_indices = Vec::with_capacity(max_frames);
    selected_indices.push(0usize);
    let mut previous = 0usize;
    for segment in 0..segments {
        let start = 1 + (segment * interior_count) / segments;
        let end = 1 + ((segment + 1) * interior_count) / segments;
        let mut best: Option<(usize, u32)> = None;
        for index in start..end {
            let distance = hamming_distance(kept[previous].hash, kept[index].hash);
            if best.map_or(true, |(_, best_distance)| distance > best_distance) {
                best = Some((index, distance));
            }
        }
        if let Some((index, _)) = best {
            selected_indices.push(index);
            previous = index;
        }
    }
    selected_indices.push(last_index);
    selected_indices
        .into_iter()
        .filter_map(|index| kept.get(index).cloned())
        .collect()
}

/// Normalized lowercase alphanumeric whitespace tokenization for OCR dedup.
pub fn normalize_ocr_text(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_alphanumeric() { ch.to_ascii_lowercase() } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Word Jaccard similarity (0..=1). Identical normalized text is 1.0.
pub fn text_similarity(a: &str, b: &str) -> f32 {
    let a = normalize_ocr_text(a);
    let b = normalize_ocr_text(b);
    if a == b {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let left: HashSet<&str> = a.split_whitespace().collect();
    let right: HashSet<&str> = b.split_whitespace().collect();
    let intersection = left.intersection(&right).count();
    let union = left.union(&right).count().max(1);
    // Short single-word slides ("Agenda", "Agenda") compare by character
    // trigrams so near-identical frames still collapse.
    if left.len() == 1 && right.len() == 1 && intersection == 0 {
        let ga = char_trigrams(&a);
        let gb = char_trigrams(&b);
        let inter = ga.intersection(&gb).count();
        let uni = ga.union(&gb).count().max(1);
        return inter as f32 / uni as f32;
    }
    intersection as f32 / union as f32
}

fn char_trigrams(text: &str) -> HashSet<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 3 {
        return HashSet::from([text.to_string()]);
    }
    chars
        .windows(3)
        .map(|window| window.iter().collect::<String>())
        .collect()
}

/// Collapses consecutive near-identical OCR text blocks (> 0.85 similarity).
pub fn dedupe_visual_blocks(blocks: Vec<VisualBlock>) -> Vec<VisualBlock> {
    let mut out: Vec<VisualBlock> = Vec::new();
    for block in blocks {
        let trimmed = block.ocr_text.trim().to_string();
        let block = VisualBlock {
            ocr_text: trimmed,
            ..block
        };
        if let Some(last) = out.last_mut() {
            let both_empty = last.ocr_text.is_empty() && block.ocr_text.is_empty();
            if both_empty && last.vision_summary.is_none() && block.vision_summary.is_none() {
                continue;
            }
            if !block.ocr_text.is_empty()
                && !last.ocr_text.is_empty()
                && text_similarity(&last.ocr_text, &block.ocr_text) > OCR_SIMILARITY_THRESHOLD
            {
                if last.vision_summary.is_none() {
                    last.vision_summary = block.vision_summary;
                }
                continue;
            }
        }
        out.push(block);
    }
    out
}

fn timestamp_ms_from_secs(value: f64) -> u64 {
    if !value.is_finite() || value <= 0.0 {
        0
    } else {
        (value * 1000.0).round() as u64
    }
}

fn parse_scene_metadata(text: &str) -> Vec<u64> {
    let mut times = Vec::new();
    for line in text.lines() {
        if let Some(index) = line.find("pts_time:") {
            let rest = &line[index + "pts_time:".len()..];
            let token: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if let Ok(seconds) = token.parse::<f64>() {
                times.push(timestamp_ms_from_secs(seconds));
            }
        }
    }
    times
}

/// Extracts scene-change keyframes with ffmpeg and deduplicates them by dHash.
pub fn extract_scene_keyframes(
    video: &Path,
    scratch: &Path,
    min_interval_ms: u64,
    max_frames: usize,
) -> Result<Vec<Keyframe>> {
    let frames_dir = scratch.join("keyframes");
    if frames_dir.exists() {
        let _ = std::fs::remove_dir_all(&frames_dir);
    }
    std::fs::create_dir_all(&frames_dir)?;
    let meta_file = "scene-meta.txt";
    let meta_path = frames_dir.join(meta_file);
    let _ = std::fs::remove_file(&meta_path);
    let filter = format!(
        "select='isnan(prev_selected_t)+gt(scene,{SCENE_THRESHOLD})+gte(t-prev_selected_t,{PERIODIC_KEYFRAME_SECS})',showinfo,metadata=print:file={meta_file},scale='min(960,iw)':-2"
    );
    let output_pattern = frames_dir.join("frame-%04d.jpg");
    let mut last_error: Option<Error> = None;
    let mut succeeded = false;
    // FFmpeg 5.1+ uses `-fps_mode vfr`; older builds only accept `-vsync vfr`.
    for flag in ["-fps_mode", "-vsync"] {
        let _ = std::fs::remove_file(&meta_path);
        let mut cmd = std::process::Command::new(crate::process::binary("ffmpeg"));
        cmd.current_dir(&frames_dir)
            .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(video)
            .args(["-vf", &filter, flag, "vfr", "-q:v", "3"])
            .arg(&output_pattern);
        match crate::process::run(&mut cmd, Duration::from_secs(1800), 4 * 1024 * 1024) {
            Ok(_) => {
                succeeded = true;
                break;
            }
            Err(error) if error.kind == "unavailable" => {
                return Err(Error::new(
                    "unavailable",
                    format!("ffmpeg is unavailable for keyframe extraction: {error}"),
                ));
            }
            Err(error)
                if error.message.contains("Unrecognized option")
                    || error.message.contains("Option not found") =>
            {
                last_error = Some(error);
                continue;
            }
            Err(error) => return Err(error),
        }
    }
    if !succeeded {
        return Err(last_error
            .unwrap_or_else(|| Error::new("extract", "ffmpeg keyframe extraction failed")));
    }
    let metadata = std::fs::read_to_string(&meta_path).unwrap_or_default();
    let times = parse_scene_metadata(&metadata);
    let mut images: Vec<PathBuf> = std::fs::read_dir(&frames_dir)?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jpg"))
        })
        .collect();
    images.sort();
    let mut candidates = Vec::new();
    for (index, path) in images.iter().enumerate() {
        let timestamp_ms = times.get(index).copied().unwrap_or_else(|| {
            times
                .last()
                .map(|last| last.saturating_add(1_000))
                .unwrap_or(0)
        });
        match dhash_image(path) {
            Ok(hash) => candidates.push(Keyframe {
                timestamp_ms,
                path: path.clone(),
                hash,
            }),
            Err(error) => crate::event("diagnostic", format!("Keyframe hashing failed: {error}")),
        }
    }
    let kept = dedupe_keyframes(candidates, min_interval_ms, max_frames, DHASH_MAX_DISTANCE);
    let kept_paths: HashSet<&Path> = kept.iter().map(|k| k.path.as_path()).collect();
    for path in &images {
        if !kept_paths.contains(path.as_path()) {
            let _ = std::fs::remove_file(path);
        }
    }
    Ok(kept)
}

/// Runs OCR over unique keyframes in parallel (bounded pool) and collapses
/// consecutive near-identical slides.
pub fn ocr_keyframes(keyframes: &[Keyframe]) -> Vec<VisualBlock> {
    if keyframes.is_empty() {
        return Vec::new();
    }
    let workers = crate::budget().clamp(1, 4);
    let results: Vec<(usize, String)> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in keyframes.iter().enumerate().collect::<Vec<_>>().chunks(workers) {
            let chunk = chunk
                .iter()
                .map(|(index, keyframe)| (*index, keyframe.path.clone()))
                .collect::<Vec<_>>();
            handles.push(scope.spawn(move || {
                chunk
                    .into_iter()
                    .map(|(index, path)| {
                        let mut text = ocr::recognize_image_allow_empty(&path);
                        if text.chars().count() > MAX_OCR_TEXT_CHARS {
                            text = text.chars().take(MAX_OCR_TEXT_CHARS).collect();
                        }
                        (index, ocr::clean_ocr_lines(&[text]))
                    })
                    .collect::<Vec<_>>()
            }));
        }
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_default())
            .collect()
    });
    let mut by_index: Vec<Option<String>> = vec![None; keyframes.len()];
    for (index, text) in results {
        if index < by_index.len() {
            by_index[index] = Some(text);
        }
    }
    let blocks = keyframes
        .iter()
        .zip(by_index)
        .map(|(keyframe, text)| VisualBlock {
            timestamp_ms: keyframe.timestamp_ms,
            ocr_text: text.unwrap_or_default(),
            vision_summary: None,
            frame_path: Some(keyframe.path.clone()),
        })
        .collect();
    dedupe_visual_blocks(blocks)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        text.chars().take(max_chars).collect()
    }
}

/// Returns what was being said at `timestamp_ms`, truncating cleanly to 280
/// characters. Prefers segments directly containing the timestamp, then falls
/// back to a tight ±5s window.
pub fn spoken_at_timestamp(transcript: &[TranscriptSegment], timestamp_ms: u64) -> Option<String> {
    let join = |segments: &[&TranscriptSegment]| -> Option<String> {
        let spoken = segments
            .iter()
            .map(|segment| segment.text.trim())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if spoken.is_empty() {
            None
        } else {
            Some(truncate_chars(&spoken, MAX_SPOKEN_AT_TIMESTAMP_CHARS))
        }
    };
    let direct: Vec<&TranscriptSegment> = transcript
        .iter()
        .filter(|segment| {
            segment.end_ms > 0
                && segment.start_ms <= timestamp_ms
                && timestamp_ms <= segment.end_ms
        })
        .collect();
    if !direct.is_empty() {
        return join(&direct);
    }
    let start = timestamp_ms.saturating_sub(SPOKEN_AT_TIMESTAMP_WINDOW_MS);
    let end = timestamp_ms.saturating_add(SPOKEN_AT_TIMESTAMP_WINDOW_MS);
    let window: Vec<&TranscriptSegment> = transcript
        .iter()
        .filter(|segment| {
            if segment.end_ms == 0 {
                segment.start_ms >= start && segment.start_ms <= end
            } else {
                segment.end_ms >= start && segment.start_ms <= end
            }
        })
        .collect();
    join(&window)
}

/// Builds per-frame grounding context (±20s transcript window, active chapter,
/// and optional collapsed OCR excerpt) for context-aware vision prompting.
pub fn build_frame_contexts(
    blocks: &[VisualBlock],
    transcript: &[TranscriptSegment],
    chapters: &[Chapter],
    include_ocr_hint: bool,
) -> Vec<FramePromptContext> {
    blocks
        .iter()
        .map(|block| {
            let timestamp = block.timestamp_ms;
            let start = timestamp.saturating_sub(FRAME_CONTEXT_WINDOW_MS);
            let end = timestamp.saturating_add(FRAME_CONTEXT_WINDOW_MS);
            let spoken = transcript
                .iter()
                .filter(|segment| {
                    if segment.end_ms == 0 {
                        segment.start_ms >= start && segment.start_ms <= end
                    } else {
                        segment.end_ms >= start && segment.start_ms <= end
                    }
                })
                .map(|segment| segment.text.trim())
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let spoken_excerpt = truncate_chars(&spoken, MAX_SPOKEN_EXCERPT_CHARS);
            let chapter_title = chapters
                .iter()
                .filter(|chapter| {
                    !chapter.title.trim().is_empty() && chapter.start_ms <= timestamp
                })
                .max_by_key(|chapter| chapter.start_ms)
                .map(|chapter| chapter.title.trim().to_string());
            let ocr_excerpt = if include_ocr_hint {
                let collapsed = block
                    .ocr_text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                if collapsed.is_empty() {
                    None
                } else {
                    Some(truncate_chars(&collapsed, MAX_OCR_EXCERPT_CHARS))
                }
            } else {
                None
            };
            FramePromptContext {
                timestamp_label: audio::timestamp_label(timestamp),
                chapter_title,
                spoken_excerpt,
                ocr_excerpt,
            }
        })
        .collect()
}

/// Builds a context-aware vision request payload for a batch of frames. Pure so
/// it can be unit tested without a network call.
pub fn vision_request_payload_with_context(
    config: &VisionConfig,
    images: &[String],
    video_title: Option<&str>,
    contexts: &[FramePromptContext],
    previous_summary: Option<&str>,
    pure_vision: bool,
) -> serde_json::Value {
    let count = images.len();
    let mut text = format!(
        "You are analyzing {count} sequential keyframe image(s) from an instructional video, in order. \
         Explain the meaning and context behind each visual rather than only describing surface appearance."
    );
    if let Some(title) = video_title.map(str::trim).filter(|title| !title.is_empty()) {
        text.push_str(&format!("\n\nVideo title: {title}"));
    }
    if let Some(previous) = previous_summary
        .map(str::trim)
        .filter(|previous| !previous.is_empty())
    {
        text.push_str(&format!("\n\nPrevious visual context: {previous}"));
    }
    if !contexts.is_empty() {
        text.push_str("\n\nFrame context (in order):");
        for (index, context) in contexts.iter().enumerate() {
            text.push_str(&format!(
                "\nFrame {} {}:",
                index + 1,
                context.timestamp_label
            ));
            if let Some(chapter) = context
                .chapter_title
                .as_deref()
                .map(str::trim)
                .filter(|chapter| !chapter.is_empty())
            {
                text.push_str(&format!("\n  Chapter: {chapter}"));
            }
            if !context.spoken_excerpt.trim().is_empty() {
                text.push_str(&format!(
                    "\n  Spoken around this moment: \"{}\"",
                    context.spoken_excerpt.trim()
                ));
            }
            if !pure_vision {
                if let Some(ocr) = context
                    .ocr_excerpt
                    .as_deref()
                    .map(str::trim)
                    .filter(|ocr| !ocr.is_empty())
                {
                    text.push_str(&format!(
                        "\n  Detected on-screen text (for grounding, do not repeat verbatim): \"{ocr}\""
                    ));
                }
            }
        }
    }
    text.push_str(
        "\n\nFor each image, write 1-3 concise, insightful sentences explaining what is visually shown or demonstrated and what it means in the context of the speaker's explanation. Interpret diagrams, chart trends, architecture and flows, code or UI actions, physical demonstrations, and visual metaphors, and note what changed from prior frames.",
    );
    if pure_vision {
        text.push_str(
            " Also weave in essential readable on-screen labels, metrics, formulas, code identifiers, or slide takeaways so key factual details are preserved cleanly without raw OCR dumps.",
        );
    } else {
        text.push_str(
            " Do not repeat the OCR text verbatim; instead explain the visual meaning, layout, diagrams, and contextual significance.",
        );
    }
    text.push_str(&format!(
        "\nReturn ONLY a JSON array of exactly {count} strings and nothing else."
    ));
    if config.provider.eq_ignore_ascii_case("anthropic") {
        let mut content = Vec::new();
        for data in images {
            content.push(serde_json::json!({
                "type": "image",
                "source": { "type": "base64", "media_type": "image/jpeg", "data": data }
            }));
        }
        content.push(serde_json::json!({"type": "text", "text": text}));
        serde_json::json!({
            "model": config.model,
            "max_tokens": 1536,
            "temperature": 0.2,
            "messages": [{ "role": "user", "content": content }]
        })
    } else {
        let mut content = vec![serde_json::json!({"type": "text", "text": text})];
        for data in images {
            content.push(serde_json::json!({
                "type": "image_url",
                "image_url": { "url": format!("data:image/jpeg;base64,{data}") }
            }));
        }
        serde_json::json!({
            "model": config.model,
            "temperature": 0.2,
            "messages": [{ "role": "user", "content": content }]
        })
    }
}

/// Builds a vision request payload for a batch of frames. Pure so it can be
/// unit tested without a network call.
pub fn vision_request_payload(config: &VisionConfig, images: &[String]) -> serde_json::Value {
    vision_request_payload_with_context(config, images, None, &[], None, true)
}

fn vision_endpoint(config: &VisionConfig) -> String {
    let base = config.base_url.trim().trim_end_matches('/');
    if config.provider.eq_ignore_ascii_case("anthropic") {
        if base.ends_with("/messages") {
            base.to_string()
        } else if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        }
    } else if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    }
}

fn parse_vision_response(body: &serde_json::Value) -> Vec<String> {
    let text = body
        .pointer("/choices/0/message/content")
        .and_then(|content| {
            content.as_str().map(str::to_string).or_else(|| {
                content.as_array().map(|parts| {
                    parts
                        .iter()
                        .filter_map(|part| part.get("text").and_then(|t| t.as_str()))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
            })
        })
        .or_else(|| {
            body.pointer("/content")
                .and_then(|content| content.as_array())
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(|part| part.get("text").and_then(|t| t.as_str()))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
        })
        .or_else(|| body.get("text").and_then(|t| t.as_str()).map(str::to_string))
        .unwrap_or_default();
    let trimmed = text.trim();
    let json_text = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .unwrap_or(trimmed)
        .trim()
        .trim_end_matches("```")
        .trim();
    if let Ok(list) = serde_json::from_str::<Vec<String>>(json_text) {
        return list;
    }
    // Some models return {"summaries":[...]}.
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(json_text) {
        if let Some(list) = value
            .get("summaries")
            .or_else(|| value.get("items"))
            .and_then(|v| v.as_array())
        {
            return list
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect();
        }
    }
    trimmed
        .lines()
        .map(|line| line.trim_start_matches(['-', '*', '1', '2', '3', '4', '.', ')', ' ']).trim())
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

fn summarize_with_vision(
    config: &VisionConfig,
    blocks: &mut [VisualBlock],
    video_title: Option<&str>,
    contexts: &[FramePromptContext],
    pure_vision: bool,
) -> std::result::Result<(), String> {
    if blocks.is_empty() {
        return Ok(());
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .connect_timeout(Duration::from_secs(15))
        .user_agent("Prism/1.0 (video vision analysis)")
        .build()
        .map_err(|e| e.to_string())?;
    let url = vision_endpoint(config);
    let mut previous_summary: Option<String> = None;
    let mut cursor = 0usize;
    while cursor < blocks.len() {
        let end = (cursor + VISION_BATCH_SIZE).min(blocks.len());
        let mut images = Vec::with_capacity(end - cursor);
        for block in &blocks[cursor..end] {
            let path = block
                .frame_path
                .as_ref()
                .ok_or_else(|| "Missing keyframe path for vision summary".to_string())?;
            let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
            images.push(base64::engine::general_purpose::STANDARD.encode(bytes));
        }
        let batch_contexts = contexts.get(cursor..end).unwrap_or(&[]);
        let payload = vision_request_payload_with_context(
            config,
            &images,
            video_title,
            batch_contexts,
            previous_summary.as_deref(),
            pure_vision,
        );
        let mut request = client
            .post(&url)
            .header("content-type", "application/json")
            .json(&payload);
        if config.provider.eq_ignore_ascii_case("anthropic") {
            request = request
                .header("anthropic-version", "2023-06-01")
                .header("x-api-key", &config.api_key);
        } else if !config.api_key.is_empty() {
            request = request.bearer_auth(&config.api_key);
        }
        let response = request
            .send()
            .map_err(|e| format!("vision request failed: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("vision provider returned HTTP {}", response.status()));
        }
        let body: serde_json::Value = response
            .json()
            .map_err(|e| format!("invalid vision response: {e}"))?;
        let summaries = parse_vision_response(&body);
        for (position, block) in blocks[cursor..end].iter_mut().enumerate() {
            if let Some(summary) = summaries.get(position) {
                let summary = summary.trim();
                if !summary.is_empty() {
                    block.vision_summary = Some(summary.to_string());
                }
            }
        }
        if let Some(last) = blocks[cursor..end]
            .iter()
            .rev()
            .find_map(|block| block.vision_summary.as_deref())
        {
            previous_summary = Some(last.to_string());
        }
        cursor = end;
    }
    Ok(())
}

fn section_header(timestamp_ms: u64) -> String {
    format!("## {}", audio::timestamp_label(timestamp_ms))
}

/// Merges timestamped transcript segments and visual blocks into structured
/// Markdown sections combining speech and timestamped
/// `> **On-Screen / Slide [MM:SS]:**` blocks.
pub fn merge_timeline(
    transcript: &[TranscriptSegment],
    visual: &[VisualBlock],
    chapters: &[Chapter],
) -> String {
    enum Event<'a> {
        Transcript(&'a TranscriptSegment),
        Visual(&'a VisualBlock),
        Chapter(&'a Chapter),
    }
    let mut events: Vec<Event> = Vec::new();
    for segment in transcript {
        if !segment.text.trim().is_empty() {
            events.push(Event::Transcript(segment));
        }
    }
    for block in visual {
        if !block.ocr_text.trim().is_empty() || block.vision_summary.is_some() {
            events.push(Event::Visual(block));
        }
    }
    for chapter in chapters {
        if !chapter.title.trim().is_empty() {
            events.push(Event::Chapter(chapter));
        }
    }
    events.sort_by_key(|event| match event {
        Event::Transcript(segment) => segment.start_ms,
        Event::Visual(block) => block.timestamp_ms,
        Event::Chapter(chapter) => chapter.start_ms,
    });
    struct Section {
        start_ms: u64,
        has_transcript: bool,
        lines: Vec<String>,
    }
    let mut sections: Vec<Section> = Vec::new();
    for event in events {
        match event {
            Event::Chapter(chapter) => {
                sections.push(Section {
                    start_ms: chapter.start_ms,
                    has_transcript: false,
                    lines: vec![format!("### {}", chapter.title.trim())],
                });
            }
            Event::Transcript(segment) => {
                let start_ms = segment.start_ms;
                let need_new = match sections.last() {
                    None => true,
                    Some(last) => {
                        last.has_transcript && start_ms.saturating_sub(last.start_ms) > 30_000
                    }
                };
                if need_new {
                    sections.push(Section {
                        start_ms,
                        has_transcript: true,
                        lines: Vec::new(),
                    });
                }
                let section = sections.last_mut().expect("section exists");
                section.has_transcript = true;
                section.lines.push(format!(
                    "{} {}",
                    audio::timestamp_label(segment.start_ms),
                    segment.text.trim()
                ));
            }
            Event::Visual(block) => {
                let start_ms = block.timestamp_ms;
                let need_new = match sections.last() {
                    None => true,
                    Some(last) => start_ms.saturating_sub(last.start_ms) > 45_000,
                };
                if need_new {
                    sections.push(Section {
                        start_ms,
                        has_transcript: false,
                        lines: Vec::new(),
                    });
                }
                let section = sections.last_mut().expect("section exists");
                let ts = audio::timestamp_label(block.timestamp_ms);
                if !block.ocr_text.trim().is_empty() {
                    let mut quoted = String::new();
                    for (index, line) in block.ocr_text.lines().enumerate() {
                        if index > 0 {
                            quoted.push('\n');
                        }
                        quoted.push_str("> ");
                        quoted.push_str(line.trim());
                    }
                    section
                        .lines
                        .push(format!("> **On-Screen / Slide {ts}:**\n{quoted}"));
                }
                if let Some(summary) = &block.vision_summary {
                    let mut visual_line = format!("> **Visual {ts}:** {}", summary.trim());
                    if let Some(spoken) = spoken_at_timestamp(transcript, block.timestamp_ms) {
                        visual_line.push_str(&format!("\n> *Spoken at {ts}:* \"{spoken}\""));
                    }
                    section.lines.push(visual_line);
                }
            }
        }
    }
    let mut out = String::new();
    for section in sections {
        if section.lines.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&section_header(section.start_ms));
        out.push_str("\n\n");
        out.push_str(&section.lines.join("\n\n"));
    }
    out
}

fn parse_vision_config(raw: Option<&str>) -> Option<VisionConfig> {
    let raw = raw
        .map(str::to_string)
        .or_else(|| std::env::var("PRISM_VISION_CONFIG").ok())?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let config: VisionConfig = serde_json::from_str(trimmed).ok()?;
    if config.base_url.trim().is_empty() || config.model.trim().is_empty() {
        return None;
    }
    Some(config)
}

/// Routes extracted keyframes through the requested visual analysis mode.
fn analyze_keyframes(
    keyframes: Vec<Keyframe>,
    analysis: VideoVisual,
    vision_config: Option<&str>,
    video_title: Option<&str>,
    transcript: &[TranscriptSegment],
    chapters: &[Chapter],
    ocr: impl Fn(&[Keyframe]) -> Vec<VisualBlock>,
) -> MediaVisualOutcome {
    let mut warnings = Vec::new();
    let mut used_ocr = false;
    let mut used_vision = false;
    let mut visual_blocks: Vec<VisualBlock> = Vec::new();
    match analysis {
        VideoVisual::Off => {}
        VideoVisual::Ocr => {
            visual_blocks = ocr(&keyframes);
            used_ocr = true;
        }
        VideoVisual::Vision => match parse_vision_config(vision_config) {
            Some(config) => {
                let mut blocks: Vec<VisualBlock> = keyframes
                    .iter()
                    .map(|keyframe| VisualBlock {
                        timestamp_ms: keyframe.timestamp_ms,
                        ocr_text: String::new(),
                        vision_summary: None,
                        frame_path: Some(keyframe.path.clone()),
                    })
                    .collect();
                if !blocks.is_empty() {
                    let contexts = build_frame_contexts(&blocks, transcript, chapters, false);
                    let result = summarize_with_vision(
                        &config,
                        &mut blocks,
                        video_title,
                        &contexts,
                        true,
                    );
                    let summarized = blocks
                        .iter()
                        .any(|block| block.vision_summary.is_some());
                    match result {
                        Ok(()) if summarized => {
                            visual_blocks = blocks;
                            used_vision = true;
                        }
                        Ok(()) => {
                            warnings.push(
                                "Vision analysis degraded to on-screen OCR only: vision model returned no summaries."
                                    .into(),
                            );
                            visual_blocks = ocr(&keyframes);
                            used_ocr = true;
                        }
                        Err(error) => {
                            warnings.push(format!(
                                "Vision analysis degraded to on-screen OCR only: {error}"
                            ));
                            visual_blocks = ocr(&keyframes);
                            used_ocr = true;
                        }
                    }
                }
            }
            None => {
                warnings.push(
                    "Vision analysis was requested but no vision-capable model is configured; used on-screen OCR only."
                        .into(),
                );
                visual_blocks = ocr(&keyframes);
                used_ocr = true;
            }
        },
        VideoVisual::OcrAndVision => {
            visual_blocks = ocr(&keyframes);
            used_ocr = true;
            match parse_vision_config(vision_config) {
                Some(config) => {
                    if !visual_blocks.is_empty() {
                        let contexts =
                            build_frame_contexts(&visual_blocks, transcript, chapters, true);
                        match summarize_with_vision(
                            &config,
                            &mut visual_blocks,
                            video_title,
                            &contexts,
                            false,
                        ) {
                            Ok(()) => {
                                used_vision = visual_blocks
                                    .iter()
                                    .any(|block| block.vision_summary.is_some());
                            }
                            Err(error) => {
                                warnings.push(format!(
                                    "Vision analysis degraded to on-screen OCR only: {error}"
                                ));
                            }
                        }
                    }
                }
                None => {
                    warnings.push(
                        "Vision analysis was requested but no vision-capable model is configured; used on-screen OCR only."
                            .into(),
                    );
                }
            }
        }
    }
    MediaVisualOutcome {
        markdown: merge_timeline(transcript, &visual_blocks, chapters),
        warnings,
        used_ocr,
        used_vision,
    }
}

/// Analyzes a video file's keyframes and produces the merged transcript +
/// visual markdown plus any degradation warnings.
pub fn analyze_media_with_title(
    video: &Path,
    scratch: &Path,
    analysis: VideoVisual,
    vision_config: Option<&str>,
    video_title: Option<&str>,
    transcript: &[TranscriptSegment],
    chapters: &[Chapter],
) -> Result<MediaVisualOutcome> {
    if !analysis.enabled() {
        return Ok(MediaVisualOutcome {
            markdown: String::new(),
            warnings: Vec::new(),
            used_ocr: false,
            used_vision: false,
        });
    }
    let keyframes = match extract_scene_keyframes(
        video,
        scratch,
        MIN_KEYFRAME_INTERVAL_MS,
        MAX_KEYFRAMES,
    ) {
        Ok(keyframes) => keyframes,
        Err(error) => {
            let mut outcome = analyze_keyframes(
                Vec::new(),
                analysis,
                vision_config,
                video_title,
                transcript,
                chapters,
                ocr_keyframes,
            );
            outcome.warnings.insert(
                0,
                format!(
                    "Video visual analysis was unavailable for this source: {error}. Transcript only."
                ),
            );
            return Ok(outcome);
        }
    };
    Ok(analyze_keyframes(
        keyframes,
        analysis,
        vision_config,
        video_title,
        transcript,
        chapters,
        ocr_keyframes,
    ))
}

/// Analyzes a video file's keyframes and produces the merged transcript +
/// visual markdown plus any degradation warnings.
pub fn analyze_media(
    video: &Path,
    scratch: &Path,
    analysis: VideoVisual,
    vision_config: Option<&str>,
    transcript: &[TranscriptSegment],
    chapters: &[Chapter],
) -> Result<(String, Vec<String>)> {
    let outcome = analyze_media_with_title(
        video,
        scratch,
        analysis,
        vision_config,
        None,
        transcript,
        chapters,
    )?;
    Ok((outcome.markdown, outcome.warnings))
}

/// Full local video pipeline: timestamped Whisper transcript plus selective
/// visual analysis (when enabled).
pub fn extract(
    path: &Path,
    scratch: &Path,
    analysis: VideoVisual,
    vision_config: Option<&str>,
) -> Result<Extraction> {
    let title = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| "Video".into());
    let mut warnings = Vec::new();
    let transcript = match audio::extract_segments(path, scratch) {
        Ok(segments) => segments,
        Err(error) => {
            if !analysis.enabled() {
                return Err(error);
            }
            warnings.push(format!(
                "Audio transcription unavailable ({error}); visual analysis only."
            ));
            Vec::new()
        }
    };
    if !analysis.enabled() {
        let body = transcript
            .iter()
            .map(|segment| {
                format!(
                    "{} {}",
                    audio::timestamp_label(segment.start_ms),
                    segment.text.trim()
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        if body.trim().is_empty() {
            return Err(Error::new("quality", "Whisper produced no speech"));
        }
        return Ok(Extraction {
            fragments: vec![],
            title: title.clone(),
            stem: title,
            body,
            engine: "Whisper.cpp ASR".into(),
            source: path.to_string_lossy().into(),
            kind: "video".into(),
            warnings,
        });
    }
    let MediaVisualOutcome {
        markdown: timeline,
        warnings: mut analysis_warnings,
        used_ocr,
        used_vision,
    } = analyze_media_with_title(
        path,
        scratch,
        analysis,
        vision_config,
        Some(&title),
        &transcript,
        &[],
    )?;
    warnings.append(&mut analysis_warnings);
    if timeline.trim().is_empty() {
        return Err(Error::new(
            "quality",
            "Video produced no transcript or visual content",
        ));
    }
    let engine = match (used_ocr, used_vision) {
        (true, true) => "Whisper.cpp ASR + RapidOCR + AI Vision",
        (false, true) => "Whisper.cpp ASR + AI Vision",
        _ => "Whisper.cpp ASR + RapidOCR",
    };
    Ok(Extraction {
        fragments: vec![],
        title: title.clone(),
        stem: title,
        body: timeline,
        engine: engine.into(),
        source: path.to_string_lossy().into(),
        kind: "video".into(),
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyframe(timestamp_ms: u64, hash: u64) -> Keyframe {
        Keyframe {
            timestamp_ms,
            path: PathBuf::from(format!("frame-{timestamp_ms}.jpg")),
            hash,
        }
    }

    #[test]
    fn dhash_detects_gradient_and_distinguishes_inversions() {
        let gradient: Vec<u8> = (0..72).map(|i| (i % 9) as u8 * 20).collect();
        let inverted: Vec<u8> = gradient.iter().map(|v| 255 - v).collect();
        let a = dhash_from_gray(&gradient, 9, 8);
        let b = dhash_from_gray(&inverted, 9, 8);
        let flat = dhash_from_gray(&[128u8; 72], 9, 8);
        assert_eq!(hamming_distance(a, b), 64);
        assert_eq!(hamming_distance(a, flat), 0);
        assert!(hamming_distance(a, a) == 0);
    }

    #[test]
    fn keyframe_dedupe_throttles_interval_and_hashes() {
        let candidates = vec![
            keyframe(0, 0),
            keyframe(1_000, 0),                           // duplicate hash inside interval
            keyframe(2_000, u64::MAX),                    // visually distinct cut inside interval
            keyframe(7_000, 0x0F0F_0F0F_0F0F_0F0F),       // new scene after interval
            keyframe(13_000, 0x0F0F_0F0F_0F0F_0F0F),      // near-duplicate hash
            keyframe(20_000, 0xF0F0_F0F0_F0F0_F0F0),
        ];
        let kept = dedupe_keyframes(candidates, 5_000, 40, 8);
        let times: Vec<u64> = kept.iter().map(|k| k.timestamp_ms).collect();
        assert_eq!(times, vec![0, 2_000, 7_000, 20_000]);
        // Hard cap is honoured.
        let many: Vec<Keyframe> = (0..60)
            .map(|i| keyframe(i * 6000, if i % 2 == 0 { 0 } else { u64::MAX }))
            .collect();
        assert_eq!(dedupe_keyframes(many, 5_000, 40, 8).len(), 40);
    }

    #[test]
    fn ocr_blocks_dedupe_similar_consecutive_slides() {
        let blocks = vec![
            VisualBlock {
                timestamp_ms: 1_000,
                ocr_text: "Agenda: Introduction Methods Results".into(),
                vision_summary: None,
                frame_path: None,
            },
            VisualBlock {
                timestamp_ms: 6_000,
                ocr_text: "Agenda: Introduction Methods Results".into(),
                vision_summary: None,
                frame_path: None,
            },
            VisualBlock {
                timestamp_ms: 12_000,
                ocr_text: "Completely different conclusion slide".into(),
                vision_summary: None,
                frame_path: None,
            },
        ];
        let deduped = dedupe_visual_blocks(blocks);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].timestamp_ms, 1_000);
        assert_eq!(deduped[1].timestamp_ms, 12_000);
    }

    #[test]
    fn timeline_merges_transcript_and_visual_blocks() {
        let transcript = vec![
            TranscriptSegment { start_ms: 0, end_ms: 4_000, text: "Welcome to the lesson.".into() },
            TranscriptSegment { start_ms: 10_000, end_ms: 15_000, text: "Now look at this chart.".into() },
        ];
        let visual = vec![
            VisualBlock {
                timestamp_ms: 1_000,
                ocr_text: "Title Slide\nLesson 1".into(),
                vision_summary: Some("A title card with a blue gradient.".into()),
                frame_path: None,
            },
            VisualBlock {
                timestamp_ms: 11_000,
                ocr_text: "Revenue 42%".into(),
                vision_summary: None,
                frame_path: None,
            },
        ];
        let markdown = merge_timeline(&transcript, &visual, &[]);
        assert!(markdown.contains("## [00:00]"), "{markdown}");
        assert!(markdown.contains("[00:00] Welcome to the lesson."), "{markdown}");
        assert!(markdown.contains("> **On-Screen / Slide [00:01]:**"), "{markdown}");
        assert!(
            markdown.contains("> **Visual [00:01]:** A title card with a blue gradient."),
            "{markdown}"
        );
        assert!(
            markdown.contains("> *Spoken at [00:01]:* \"Welcome to the lesson.\""),
            "{markdown}"
        );
        assert!(markdown.contains("[00:10] Now look at this chart."), "{markdown}");
        assert!(markdown.contains("> **On-Screen / Slide [00:11]:**"), "{markdown}");
        assert!(markdown.contains("Revenue 42%"), "{markdown}");
        assert_eq!(merge_timeline(&[], &[], &[]), "");
    }

    #[test]
    fn vision_payload_uses_data_urls_or_anthropic_blocks() {
        let openai = VisionConfig {
            provider: "openrouter".into(),
            base_url: "https://openrouter.ai/api/v1".into(),
            model: "gpt-4o".into(),
            api_key: "k".into(),
        };
        let payload = vision_request_payload(&openai, &["QUJD".into()]);
        assert_eq!(payload["messages"][0]["content"][1]["image_url"]["url"], "data:image/jpeg;base64,QUJD");
        assert_eq!(vision_endpoint(&openai), "https://openrouter.ai/api/v1/chat/completions");
        let anthropic = VisionConfig { provider: "anthropic".into(), ..openai };
        let payload = vision_request_payload(&anthropic, &["QUJD".into()]);
        assert_eq!(payload["messages"][0]["content"][0]["source"]["data"], "QUJD");
        assert_eq!(vision_endpoint(&anthropic), "https://openrouter.ai/api/v1/messages");
    }

    #[test]
    fn scene_metadata_parser_reads_pts_times() {
        let text = "frame:0    pts:0       pts_time:0\nframe:1    pts:15360   pts_time:1.5\n";
        assert_eq!(parse_scene_metadata(text), vec![0, 1_500]);
    }

    #[test]
    fn ffmpeg_scene_keyframes_extract_when_ffmpeg_is_available() {
        let ffmpeg = crate::process::binary("ffmpeg");
        if std::process::Command::new(&ffmpeg)
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("clip.mp4");
        let status = std::process::Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=320x240:d=2",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=320x240:d=2",
                "-filter_complex",
                "[0:v][1:v]concat=n=2:v=1[v]",
                "-map",
                "[v]",
            ])
            .arg(&clip)
            .status();
        if !status.is_ok_and(|status| status.success()) {
            return;
        }
        let keyframes = extract_scene_keyframes(&clip, dir.path(), 5_000, 40).unwrap();
        assert!(!keyframes.is_empty());
        assert!(keyframes.iter().all(|keyframe| keyframe.path.is_file()));
        assert!(keyframes
            .windows(2)
            .all(|pair| pair[0].timestamp_ms <= pair[1].timestamp_ms));
    }

    #[test]
    fn vision_response_parser_accepts_code_fences() {
        let body = serde_json::json!({
            "choices": [{"message": {"content": "```json\n[\"A bar chart rises.\", \"A code editor shows Rust.\"]\n```"}}]
        });
        assert_eq!(parse_vision_response(&body), vec!["A bar chart rises.", "A code editor shows Rust."]);
    }

    #[test]
    fn dedupe_keyframes_downsampling_preserves_full_timeline() {
        let candidates: Vec<Keyframe> = (0..60)
            .map(|i| {
                let hash = ((i as u64) << 32)
                    ^ if i % 2 == 0 { 0x5555_5555 } else { 0xAAAA_AAAA };
                keyframe(i * 6_000, hash)
            })
            .collect();
        let kept = dedupe_keyframes(candidates.clone(), 5_000, 40, 8);
        assert_eq!(kept.len(), 40);
        assert_eq!(kept.first().unwrap().timestamp_ms, 0);
        assert_eq!(kept.last().unwrap().timestamp_ms, 59 * 6_000);
        assert!(kept
            .windows(2)
            .all(|pair| pair[0].timestamp_ms < pair[1].timestamp_ms));
        assert_eq!(dedupe_keyframes(candidates.clone(), 5_000, 1, 8)[0].timestamp_ms, 0);
        assert!(dedupe_keyframes(candidates, 5_000, 0, 8).is_empty());
    }

    #[test]
    fn frame_contexts_ground_vision_payloads_in_transcript_and_chapters() {
        let blocks = vec![VisualBlock {
            timestamp_ms: 60_000,
            ocr_text: format!("Heading\n{}", "word ".repeat(120)),
            vision_summary: None,
            frame_path: None,
        }];
        let transcript = vec![
            TranscriptSegment {
                start_ms: 20_000,
                end_ms: 25_000,
                text: "Before the window.".into(),
            },
            TranscriptSegment {
                start_ms: 45_000,
                end_ms: 50_000,
                text: "  This diagram shows the pipeline.  ".into(),
            },
            TranscriptSegment {
                start_ms: 70_000,
                end_ms: 0,
                text: "Zero-duration marker inside the window.".into(),
            },
            TranscriptSegment {
                start_ms: 80_001,
                end_ms: 85_000,
                text: "After the window.".into(),
            },
        ];
        let chapters = vec![
            Chapter {
                start_ms: 0,
                title: "Intro".into(),
            },
            Chapter {
                start_ms: 40_000,
                title: "Architecture".into(),
            },
            Chapter {
                start_ms: 55_000,
                title: "   ".into(),
            },
            Chapter {
                start_ms: 90_000,
                title: "Later".into(),
            },
        ];
        let contexts = build_frame_contexts(&blocks, &transcript, &chapters, true);
        assert_eq!(contexts.len(), 1);
        let context = &contexts[0];
        assert_eq!(context.timestamp_label, "[01:00]");
        assert_eq!(context.chapter_title.as_deref(), Some("Architecture"));
        assert!(context
            .spoken_excerpt
            .contains("This diagram shows the pipeline."));
        assert!(context
            .spoken_excerpt
            .contains("Zero-duration marker inside the window."));
        assert!(!context.spoken_excerpt.contains("Before the window."));
        assert!(!context.spoken_excerpt.contains("After the window."));
        assert!(context.spoken_excerpt.chars().count() <= 500);
        let ocr = context.ocr_excerpt.as_deref().unwrap();
        assert!(ocr.starts_with("Heading word word"));
        assert_eq!(ocr.chars().count(), 300);
        assert_eq!(
            build_frame_contexts(&blocks, &transcript, &chapters, false)[0].ocr_excerpt,
            None
        );

        let openai = VisionConfig {
            provider: "openrouter".into(),
            base_url: "https://example.test/v1".into(),
            model: "vision-model".into(),
            api_key: "k".into(),
        };
        let pure = vision_request_payload_with_context(
            &openai,
            &["QUJD".into()],
            Some("Deep Dive"),
            &contexts,
            Some("Earlier frame showed a title."),
            true,
        );
        let text = pure["messages"][0]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(text.contains("Video title: Deep Dive"));
        assert!(text.contains("Previous visual context: Earlier frame showed a title."));
        assert!(text.contains("Frame 1 [01:00]"));
        assert!(text.contains("Chapter: Architecture"));
        assert!(text.contains("Spoken around this moment: \"This diagram shows the pipeline."));
        assert!(text.contains("without raw OCR dumps"));
        assert!(!text.contains("Detected on-screen text"));
        assert!(pure.get("max_tokens").is_none());

        let hybrid = vision_request_payload_with_context(
            &openai,
            &["QUJD".into()],
            None,
            &contexts,
            None,
            false,
        );
        let text = hybrid["messages"][0]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(text.contains(
            "Detected on-screen text (for grounding, do not repeat verbatim): \"Heading word word"
        ));
        assert!(text.contains("Do not repeat the OCR text verbatim"));

        let anthropic = VisionConfig {
            provider: "anthropic".into(),
            ..openai
        };
        let payload = vision_request_payload_with_context(
            &anthropic,
            &["QUJD".into()],
            None,
            &contexts,
            None,
            false,
        );
        assert_eq!(payload["max_tokens"], 1536);
    }

    fn write_test_image(path: &Path) {
        let image = image::RgbImage::from_pixel(16, 16, image::Rgb([32, 64, 128]));
        image.save(path).unwrap();
    }

    fn serve_vision_response(
        body: String,
        status_line: &'static str,
        requests: usize,
    ) -> (String, std::thread::JoinHandle<()>) {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for _ in 0..requests {
                let (mut stream, _) = server.accept().unwrap();
                let mut received = Vec::new();
                let mut chunk = [0u8; 8192];
                let mut header_end = None;
                loop {
                    match std::io::Read::read(&mut stream, &mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            received.extend_from_slice(&chunk[..n]);
                            if let Some(position) = received
                                .windows(4)
                                .position(|window| window == b"\r\n\r\n")
                            {
                                header_end = Some(position);
                                break;
                            }
                        }
                    }
                }
                let mut remaining = 0usize;
                if let Some(position) = header_end {
                    let headers = String::from_utf8_lossy(&received[..position]);
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            let (key, value) = line.split_once(':')?;
                            key.trim()
                                .eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    remaining = content_length.saturating_sub(received.len() - (position + 4));
                }
                while remaining > 0 {
                    match std::io::Read::read(&mut stream, &mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => remaining = remaining.saturating_sub(n),
                    }
                }
                let reply = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = std::io::Write::write_all(&mut stream, reply.as_bytes());
                let _ = std::io::Write::flush(&mut stream);
            }
        });
        (format!("http://{address}/v1"), handle)
    }

    #[test]
    fn pure_vision_mode_skips_ocr_and_uses_mock_vision_summaries() {
        let dir = tempfile::tempdir().unwrap();
        let frame1 = dir.path().join("frame-1.jpg");
        let frame2 = dir.path().join("frame-2.jpg");
        write_test_image(&frame1);
        write_test_image(&frame2);
        let keyframes = vec![
            Keyframe {
                timestamp_ms: 10_000,
                path: frame1,
                hash: 1,
            },
            Keyframe {
                timestamp_ms: 20_000,
                path: frame2,
                hash: 2,
            },
        ];
        let response = serde_json::json!({
            "choices": [{
                "message": {
                    "content": "[\"A two-stage pipeline diagram highlights the input stage.\", \"The flow moves to the output stage while the speaker explains caching.\"]"
                }
            }]
        })
        .to_string();
        let (base_url, server) = serve_vision_response(response, "200 OK", 1);
        let config = serde_json::json!({
            "provider": "openai-compatible",
            "baseUrl": base_url,
            "model": "mock-vision",
            "apiKey": ""
        })
        .to_string();
        let transcript = vec![TranscriptSegment {
            start_ms: 5_000,
            end_ms: 15_000,
            text: "Here is the pipeline.".into(),
        }];
        let ocr_called = std::sync::atomic::AtomicBool::new(false);
        let outcome = analyze_keyframes(
            keyframes,
            VideoVisual::Vision,
            Some(&config),
            Some("Mock lesson"),
            &transcript,
            &[],
            |_| {
                ocr_called.store(true, std::sync::atomic::Ordering::SeqCst);
                vec![VisualBlock {
                    timestamp_ms: 10_000,
                    ocr_text: "Fallback OCR text".into(),
                    vision_summary: None,
                    frame_path: None,
                }]
            },
        );
        server.join().unwrap();
        assert!(!ocr_called.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!outcome.used_ocr);
        assert!(outcome.used_vision);
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert!(outcome
            .markdown
            .contains("> **Visual [00:10]:** A two-stage pipeline diagram"));
        assert!(outcome
            .markdown
            .contains("[00:05] Here is the pipeline."));
        assert!(outcome
            .markdown
            .contains("> *Spoken at [00:10]:* \"Here is the pipeline.\""));
        assert!(outcome
            .markdown
            .contains("> **Visual [00:20]:** The flow moves to the output stage"));
        assert!(outcome.markdown.contains("caching"));
        assert!(!outcome.markdown.contains("Fallback OCR text"));
    }

    #[test]
    fn visual_timestamp_within_section_pairs_its_own_spoken_context() {
        let transcript = vec![
            TranscriptSegment {
                start_ms: 0,
                end_ms: 4_000,
                text: "Intro at the start.".into(),
            },
            TranscriptSegment {
                start_ms: 27_000,
                end_ms: 30_000,
                text: "Here is the rising chart.".into(),
            },
        ];
        let visual = vec![VisualBlock {
            timestamp_ms: 28_000,
            ocr_text: String::new(),
            vision_summary: Some("A line chart trends upward.".into()),
            frame_path: None,
        }];
        let markdown = merge_timeline(&transcript, &visual, &[]);
        assert!(markdown.contains("## [00:00]"), "{markdown}");
        assert!(
            markdown.contains("> **Visual [00:28]:** A line chart trends upward."),
            "{markdown}"
        );
        assert!(
            markdown.contains("> *Spoken at [00:28]:* \"Here is the rising chart.\""),
            "{markdown}"
        );
        assert!(
            !markdown.contains("> *Spoken at [00:28]:* \"Intro at the start.\""),
            "{markdown}"
        );
    }

    #[test]
    fn silent_video_omits_spoken_context_but_keeps_visual_timestamp() {
        let visual = vec![VisualBlock {
            timestamp_ms: 12_000,
            ocr_text: String::new(),
            vision_summary: Some("Slides advance with no narration.".into()),
            frame_path: None,
        }];
        let markdown = merge_timeline(&[], &visual, &[]);
        assert!(
            markdown.contains("> **Visual [00:12]:** Slides advance with no narration."),
            "{markdown}"
        );
        assert!(!markdown.contains("Spoken at"), "{markdown}");
    }

    #[test]
    fn long_recording_visual_timestamp_uses_hours_format() {
        let transcript = vec![TranscriptSegment {
            start_ms: 3_720_000,
            end_ms: 3_730_000,
            text: "Final wrap-up near the end.".into(),
        }];
        let visual = vec![VisualBlock {
            timestamp_ms: 3_725_000,
            ocr_text: "Thanks for watching".into(),
            vision_summary: Some("Closing slide with contact details.".into()),
            frame_path: None,
        }];
        let markdown = merge_timeline(&transcript, &visual, &[]);
        assert!(
            markdown.contains("[01:02:00] Final wrap-up near the end."),
            "{markdown}"
        );
        assert!(
            markdown.contains("> **On-Screen / Slide [01:02:05]:**"),
            "{markdown}"
        );
        assert!(
            markdown.contains("> **Visual [01:02:05]:** Closing slide with contact details."),
            "{markdown}"
        );
        assert!(
            markdown.contains("> *Spoken at [01:02:05]:* \"Final wrap-up near the end.\""),
            "{markdown}"
        );
    }

    #[test]
    fn spoken_at_timestamp_prefers_direct_then_window_and_truncates() {
        let transcript = vec![
            TranscriptSegment {
                start_ms: 0,
                end_ms: 4_000,
                text: "Early line.".into(),
            },
            TranscriptSegment {
                start_ms: 10_000,
                end_ms: 12_000,
                text: "Direct line.".into(),
            },
            TranscriptSegment {
                start_ms: 20_000,
                end_ms: 0,
                text: "Marker line.".into(),
            },
            TranscriptSegment {
                start_ms: 100_000,
                end_ms: 102_000,
                text: "x".repeat(400),
            },
        ];
        assert_eq!(
            spoken_at_timestamp(&transcript, 11_000).as_deref(),
            Some("Direct line.")
        );
        assert_eq!(
            spoken_at_timestamp(&transcript, 14_000).as_deref(),
            Some("Direct line.")
        );
        assert_eq!(
            spoken_at_timestamp(&transcript, 24_000).as_deref(),
            Some("Marker line.")
        );
        assert_eq!(spoken_at_timestamp(&transcript, 40_000), None);
        let truncated = spoken_at_timestamp(&transcript, 101_000).unwrap();
        assert_eq!(truncated.chars().count(), 280);
    }

    #[test]
    fn pure_vision_mode_degrades_to_ocr_when_no_vision_model() {
        let keyframes = vec![keyframe(5_000, 0)];
        let outcome = analyze_keyframes(
            keyframes,
            VideoVisual::Vision,
            None,
            Some("Lesson"),
            &[],
            &[],
            |_| {
                vec![VisualBlock {
                    timestamp_ms: 5_000,
                    ocr_text: "On-screen outline".into(),
                    vision_summary: None,
                    frame_path: None,
                }]
            },
        );
        assert!(outcome.used_ocr);
        assert!(!outcome.used_vision);
        assert!(outcome.warnings.iter().any(|warning| warning.contains(
            "Vision analysis was requested but no vision-capable model is configured; used on-screen OCR only."
        )));
        assert!(outcome.markdown.contains("On-screen outline"));
    }

    #[test]
    fn pure_vision_mode_degrades_to_ocr_when_vision_request_fails() {
        let dir = tempfile::tempdir().unwrap();
        let frame = dir.path().join("frame.jpg");
        write_test_image(&frame);
        let keyframes = vec![Keyframe {
            timestamp_ms: 10_000,
            path: frame,
            hash: 1,
        }];
        let (base_url, server) = serve_vision_response("{}".into(), "500 Internal Server Error", 1);
        let config = serde_json::json!({
            "provider": "openai-compatible",
            "baseUrl": base_url,
            "model": "mock-vision",
            "apiKey": ""
        })
        .to_string();
        let outcome = analyze_keyframes(
            keyframes,
            VideoVisual::Vision,
            Some(&config),
            Some("Lesson"),
            &[],
            &[],
            |_| {
                vec![VisualBlock {
                    timestamp_ms: 10_000,
                    ocr_text: "Recovered OCR text".into(),
                    vision_summary: None,
                    frame_path: None,
                }]
            },
        );
        server.join().unwrap();
        assert!(outcome.used_ocr);
        assert!(!outcome.used_vision);
        assert!(outcome
            .warnings
            .iter()
            .any(|warning| warning.starts_with("Vision analysis degraded to on-screen OCR only:")));
        assert!(outcome.markdown.contains("Recovered OCR text"));
    }
}
