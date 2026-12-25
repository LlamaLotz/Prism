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
const MIN_KEYFRAME_INTERVAL_MS: u64 = 5_000;
const MAX_KEYFRAMES: usize = 40;
/// Maximum Hamming distance between 64-bit dHashes considered the same shot.
const DHASH_MAX_DISTANCE: u32 = 8;
/// Consecutive OCR blocks with normalized Jaccard similarity above this are
/// treated as the same slide/screen and merged into one visual block.
const OCR_SIMILARITY_THRESHOLD: f32 = 0.85;
const VISION_BATCH_SIZE: usize = 4;
const MAX_OCR_TEXT_CHARS: usize = 8_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Chapter {
    pub start_ms: u64,
    pub title: String,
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

/// Applies minimum-interval throttling and dHash deduplication, keeping the
/// first frame and capping the total number of keyframes.
pub fn dedupe_keyframes(
    candidates: Vec<Keyframe>,
    min_interval_ms: u64,
    max_frames: usize,
    max_hamming: u32,
) -> Vec<Keyframe> {
    let mut kept: Vec<Keyframe> = Vec::new();
    for candidate in candidates {
        if kept.len() >= max_frames {
            break;
        }
        if let Some(last) = kept.last() {
            if candidate.timestamp_ms < last.timestamp_ms.saturating_add(min_interval_ms)
                && !kept.is_empty()
            {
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
    kept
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
        "select='gt(scene,{SCENE_THRESHOLD})+isnan(prev_selected_t)',showinfo,metadata=print:file={meta_file},scale='min(960,iw)':-2"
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

fn needs_vision_summary(block: &VisualBlock) -> bool {
    block.ocr_text.trim().is_empty() || crate::meaningful(&block.ocr_text) < 12
}

/// Builds a vision request payload for a batch of frames. Pure so it can be
/// unit tested without a network call.
pub fn vision_request_payload(config: &VisionConfig, images: &[String]) -> serde_json::Value {
    let count = images.len();
    let text = format!(
        "You are analyzing {count} keyframe image(s) from an instructional video. \
         For each image in order, give a concise one-sentence summary focusing on diagrams, charts, \
         code, UI demonstrations, or other visual information that is not readable as spoken words. \
         Return a JSON array of exactly {count} strings and nothing else."
    );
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
            "max_tokens": 512,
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
) -> std::result::Result<(), String> {
    let mut cursor = 0usize;
    while cursor < blocks.len() {
        let batch_indices: Vec<usize> = blocks[cursor..]
            .iter()
            .enumerate()
            .filter(|(_, block)| needs_vision_summary(block))
            .take(VISION_BATCH_SIZE)
            .map(|(offset, _)| cursor + offset)
            .collect();
        if batch_indices.is_empty() {
            break;
        }
        let mut images = Vec::new();
        for &index in &batch_indices {
            let path = blocks[index]
                .frame_path
                .as_ref()
                .ok_or_else(|| "Missing keyframe path for vision summary".to_string())?;
            let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
            images.push(base64::engine::general_purpose::STANDARD.encode(bytes));
        }
        let payload = vision_request_payload(config, &images);
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(120))
            .connect_timeout(Duration::from_secs(15))
            .user_agent("Prism/1.0 (video vision analysis)")
            .build()
            .map_err(|e| e.to_string())?;
        let url = vision_endpoint(config);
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
        let response = request.send().map_err(|e| format!("vision request failed: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("vision provider returned HTTP {}", response.status()));
        }
        let body: serde_json::Value = response
            .json()
            .map_err(|e| format!("invalid vision response: {e}"))?;
        let summaries = parse_vision_response(&body);
        for (position, &index) in batch_indices.iter().enumerate() {
            if let Some(summary) = summaries.get(position) {
                let summary = summary.trim();
                if !summary.is_empty() {
                    blocks[index].vision_summary = Some(summary.to_string());
                }
            }
        }
        let last_index = batch_indices.last().copied().unwrap_or(cursor);
        cursor = last_index + 1;
    }
    Ok(())
}

fn section_header(timestamp_ms: u64) -> String {
    format!("## {}", audio::timestamp_label(timestamp_ms))
}

/// Merges timestamped transcript segments and visual blocks into structured
/// Markdown sections combining speech and `> **On-Screen / Slide:**` blocks.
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
                section.lines.push(segment.text.trim().to_string());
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
                        .push(format!("> **On-Screen / Slide:**\n{quoted}"));
                }
                if let Some(summary) = &block.vision_summary {
                    section
                        .lines
                        .push(format!("> **Visual:** {}", summary.trim()));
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
    if !analysis.enabled() {
        return Ok((String::new(), Vec::new()));
    }
    let mut warnings = Vec::new();
    let want_vision = analysis.wants_vision();
    let vision = if want_vision {
        match parse_vision_config(vision_config) {
            Some(config) => Some(config),
            None => {
                warnings.push(
                    "Vision analysis was requested but no vision-capable model is configured; used on-screen OCR only."
                        .into(),
                );
                None
            }
        }
    } else {
        None
    };
    let keyframes = match extract_scene_keyframes(
        video,
        scratch,
        MIN_KEYFRAME_INTERVAL_MS,
        MAX_KEYFRAMES,
    ) {
        Ok(keyframes) => keyframes,
        Err(error) => {
            warnings.push(format!(
                "Video visual analysis was unavailable for this source: {error}. Transcript only."
            ));
            Vec::new()
        }
    };
    let mut visual_blocks = ocr_keyframes(&keyframes);
    if let Some(config) = &vision {
        if !visual_blocks.is_empty() {
            if let Err(error) = summarize_with_vision(config, &mut visual_blocks) {
                warnings.push(format!(
                    "Vision analysis degraded to on-screen OCR only: {error}"
                ));
            }
        }
    }
    Ok((merge_timeline(transcript, &visual_blocks, chapters), warnings))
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
    let (timeline, mut analysis_warnings) =
        analyze_media(path, scratch, analysis, vision_config, &transcript, &[])?;
    warnings.append(&mut analysis_warnings);
    if timeline.trim().is_empty() {
        return Err(Error::new(
            "quality",
            "Video produced no transcript or visual content",
        ));
    }
    Ok(Extraction {
        fragments: vec![],
        title: title.clone(),
        stem: title,
        body: timeline,
        engine: if analysis.wants_vision() {
            "Whisper.cpp ASR + RapidOCR + Vision".into()
        } else {
            "Whisper.cpp ASR + RapidOCR".into()
        },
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
        assert!(markdown.contains("Welcome to the lesson."), "{markdown}");
        assert!(markdown.contains("> **On-Screen / Slide:**"), "{markdown}");
        assert!(markdown.contains("> **Visual:** A title card with a blue gradient."), "{markdown}");
        assert!(markdown.contains("Now look at this chart."), "{markdown}");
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
}
