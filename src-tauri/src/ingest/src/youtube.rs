use crate::{
    audio::{self, TranscriptSegment},
    cli::VideoVisual,
    video_visual::Chapter,
    Error, Extraction, Result,
};
use std::{
    path::Path,
    process::Command,
    sync::OnceLock,
    time::Duration,
};

fn tag_stripper() -> &'static regex::Regex {
    static STRIPPER: OnceLock<regex::Regex> = OnceLock::new();
    STRIPPER.get_or_init(|| regex::Regex::new(r"<[^>]+>").unwrap())
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn clean(text: &str) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        if let Some(events) = value["events"].as_array() {
            return events
                .iter()
                .filter_map(|e| e["segs"].as_array())
                .flat_map(|s| s.iter())
                .filter_map(|s| s["utf8"].as_str())
                .collect::<Vec<_>>()
                .join("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
        }
    }
    let tags = tag_stripper();
    let plain = tags.replace_all(text, " ");
    let mut lines = Vec::new();
    let mut style = false;
    for line in plain.lines() {
        let line = line.trim();
        if line.starts_with("STYLE") {
            style = true;
            continue;
        }
        if line.is_empty() {
            style = false;
            continue;
        }
        if style
            || line.starts_with("WEBVTT")
            || line.starts_with("Kind:")
            || line.starts_with("Language:")
            || line.contains("-->")
            || line.chars().all(|c| c.is_ascii_digit())
        {
            continue;
        }
        let line = html2md::parse_html(line)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if lines.last() != Some(&line) {
            lines.push(line);
        }
    }
    lines.join(" ")
}

pub fn captions_acceptable(text: &str, duration: Option<f64>) -> bool {
    let n = crate::meaningful(text);
    n >= 50 || (duration.is_some_and(|d| d <= 60.0) && n >= 10)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum YoutubeMethod {
    Captions,
    Whisper,
    Auto,
}

fn normalize_method(method: &str) -> YoutubeMethod {
    match method.trim().to_ascii_lowercase().as_str() {
        "captions" | "caption" | "native" => YoutubeMethod::Captions,
        "whisper" | "asr" | "whisper_asr" => YoutubeMethod::Whisper,
        // `yt-dlp`, `auto`, and unknown values are adaptive: use clean native
        // captions when they meet the quality gate, otherwise Whisper.
        _ => YoutubeMethod::Auto,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptionRoute {
    UseCaptions,
    NeedWhisper,
    FailNoCaptions,
}

fn route_captions(
    method: YoutubeMethod,
    captions: &str,
    duration: Option<f64>,
) -> CaptionRoute {
    match method {
        YoutubeMethod::Whisper => CaptionRoute::NeedWhisper,
        YoutubeMethod::Captions => {
            if captions.trim().is_empty() {
                CaptionRoute::FailNoCaptions
            } else {
                CaptionRoute::UseCaptions
            }
        }
        YoutubeMethod::Auto => {
            if captions_acceptable(captions, duration) {
                CaptionRoute::UseCaptions
            } else {
                CaptionRoute::NeedWhisper
            }
        }
    }
}

fn parse_timestamp_ms(token: &str) -> Option<u64> {
    let token = token.trim().replace(',', ".");
    let parts: Vec<&str> = token.split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut seconds = 0f64;
    for part in &parts {
        let value: f64 = part.parse().ok()?;
        seconds = seconds * 60.0 + value;
    }
    Some((seconds * 1000.0).round().max(0.0) as u64)
}

/// Parses timed captions (JSON3 / WebVTT / SRT / TTML-ish) into timestamped
/// transcript segments while preserving deterministic line deduplication.
pub fn parse_caption_segments(text: &str) -> Vec<TranscriptSegment> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        if let Some(events) = value.get("events").and_then(|v| v.as_array()) {
            let mut segments: Vec<TranscriptSegment> = Vec::new();
            for event in events {
                let start_ms = event.get("tStartMs").and_then(|v| v.as_u64()).unwrap_or(0);
                let duration_ms = event.get("dDurationMs").and_then(|v| v.as_u64()).unwrap_or(0);
                let raw = event
                    .get("segs")
                    .and_then(|v| v.as_array())
                    .map(|segs| {
                        segs.iter()
                            .filter_map(|seg| seg.get("utf8").and_then(|v| v.as_str()))
                            .collect::<Vec<_>>()
                            .join("")
                    })
                    .unwrap_or_default();
                let cleaned = collapse_whitespace(&tag_stripper().replace_all(&raw, " "));
                if cleaned.is_empty() {
                    continue;
                }
                if segments.last().is_some_and(|last| last.text == cleaned) {
                    if let Some(last) = segments.last_mut() {
                        last.end_ms = last.end_ms.max(start_ms.saturating_add(duration_ms));
                    }
                    continue;
                }
                segments.push(TranscriptSegment {
                    start_ms,
                    end_ms: start_ms.saturating_add(duration_ms),
                    text: cleaned,
                });
            }
            if !segments.is_empty() {
                return segments;
            }
        }
    }
    // Cue-based WebVTT/SRT parser.
    let mut cues: Vec<TranscriptSegment> = Vec::new();
    let mut active: Option<(u64, u64)> = None;
    let mut collected: Vec<String> = Vec::new();
    let flush = |cues: &mut Vec<TranscriptSegment>,
                 active: &mut Option<(u64, u64)>,
                 collected: &mut Vec<String>| {
        if let Some((start_ms, end_ms)) = active.take() {
            let joined = collapse_whitespace(&tag_stripper().replace_all(&collected.join(" "), " "));
            collected.clear();
            if !joined.is_empty() && !cues.last().is_some_and(|last| last.text == joined) {
                cues.push(TranscriptSegment {
                    start_ms,
                    end_ms,
                    text: joined,
                });
            }
        } else {
            collected.clear();
        }
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.contains("-->") {
            flush(&mut cues, &mut active, &mut collected);
            let mut parts = trimmed.split("-->");
            let start = parts.next().and_then(parse_timestamp_ms);
            let end = parts
                .next()
                .map(|rest| rest.split_whitespace().next().unwrap_or(""))
                .and_then(parse_timestamp_ms);
            if let Some(start) = start {
                active = Some((start, end.unwrap_or(start)));
            }
            continue;
        }
        if trimmed.is_empty() {
            flush(&mut cues, &mut active, &mut collected);
            continue;
        }
        if active.is_some() {
            collected.push(trimmed.to_string());
        }
    }
    flush(&mut cues, &mut active, &mut collected);
    if !cues.is_empty() {
        return cues;
    }
    let cleaned = clean(text);
    if cleaned.is_empty() {
        Vec::new()
    } else {
        vec![TranscriptSegment {
            start_ms: 0,
            end_ms: 0,
            text: cleaned,
        }]
    }
}

fn fetch_captions(meta: &serde_json::Value) -> (String, Vec<TranscriptSegment>) {
    let Ok(client) = crate::web::client(None) else {
        return (String::new(), Vec::new());
    };
    for key in ["subtitles", "automatic_captions"] {
        if let Some(langs) = meta[key].as_object() {
            for (lang, formats) in langs {
                if lang != "en" && !lang.starts_with("en-") {
                    continue;
                }
                for ext in ["json3", "vtt", "srv1", "ttml"] {
                    if let Some(formats) = formats.as_array() {
                        for format in formats {
                            if format["ext"] != ext {
                                continue;
                            }
                            if let Some(url) = format["url"].as_str() {
                                if let Ok(text) = crate::web::fetch(&client, url) {
                                    let cleaned = clean(&text);
                                    if !cleaned.is_empty() {
                                        let segments = parse_caption_segments(&text);
                                        return (cleaned, segments);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let _ = &client;
    (String::new(), Vec::new())
}

fn chapters_from_meta(meta: &serde_json::Value) -> Vec<Chapter> {
    meta.get("chapters")
        .and_then(|v| v.as_array())
        .map(|chapters| {
            chapters
                .iter()
                .filter_map(|chapter| {
                    let title = chapter.get("title").and_then(|v| v.as_str())?.trim();
                    if title.is_empty() {
                        return None;
                    }
                    let start = chapter
                        .get("start_time")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    Some(Chapter {
                        start_ms: (start.max(0.0) * 1000.0).round() as u64,
                        title: title.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn download_audio(url: &str, scratch: &Path) -> Result<std::path::PathBuf> {
    let media = scratch.join("media.audio");
    let mut cmd = Command::new(crate::process::binary("yt-dlp"));
    cmd.args(["--no-playlist", "-f", "bestaudio/best", "--no-progress", "-o"])
        .arg(&media)
        .args(["--", url]);
    crate::process::run(&mut cmd, Duration::from_secs(7200), 4 * 1024 * 1024)?;
    Ok(media)
}

fn download_low_res_video(url: &str, scratch: &Path) -> Result<std::path::PathBuf> {
    let video = scratch.join("youtube-video.mp4");
    for format in [
        "bestvideo[height<=480][ext=mp4]/bestvideo[height<=480]/best[height<=480]",
        "best[height<=480]/best",
    ] {
        let mut cmd = Command::new(crate::process::binary("yt-dlp"));
        cmd.args([
            "--no-playlist",
            "-f",
            format,
            "--no-progress",
            "-o",
        ])
        .arg(&video)
        .args(["--", url]);
        if crate::process::run(&mut cmd, Duration::from_secs(7200), 4 * 1024 * 1024).is_ok()
            && video.is_file()
        {
            return Ok(video);
        }
    }
    Err(Error::new(
        "unavailable",
        "Low-resolution video stream unavailable for visual analysis",
    ))
}

pub fn extract(url: &str, method: &str, scratch: &Path) -> Result<Extraction> {
    extract_with(url, method, scratch, VideoVisual::Off, None)
}

pub fn extract_with(
    url: &str,
    method: &str,
    scratch: &Path,
    video_visual: VideoVisual,
    vision_config: Option<&str>,
) -> Result<Extraction> {
    let mut cmd = Command::new(crate::process::binary("yt-dlp"));
    cmd.args([
        "--no-playlist",
        "--skip-download",
        "--dump-single-json",
        "--",
        url,
    ]);
    let bytes = crate::process::run(&mut cmd, Duration::from_secs(120), 16 * 1024 * 1024)?;
    let meta: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| Error::new("extract", e))?;
    let title = meta["title"].as_str().unwrap_or("YouTube video").to_owned();
    let duration = meta["duration"].as_f64();
    let method = normalize_method(method);
    let (captions, caption_segments) = if method != YoutubeMethod::Whisper {
        fetch_captions(&meta)
    } else {
        (String::new(), Vec::new())
    };
    let route = route_captions(method, &captions, duration);
    if route == CaptionRoute::FailNoCaptions {
        return Err(Error::new("quality", "No native captions available"));
    }
    // Auto mode uses clean captions immediately — no audio download and no
    // Whisper invocation are attempted when captions pass the quality gate.
    let (plain_body, segments, base_engine) = if route == CaptionRoute::UseCaptions {
        let segments = if caption_segments.is_empty() {
            vec![TranscriptSegment {
                start_ms: 0,
                end_ms: 0,
                text: captions.clone(),
            }]
        } else {
            caption_segments
        };
        (captions, segments, "yt-dlp Native")
    } else {
        let media = download_audio(url, scratch)?;
        if video_visual.enabled() {
            let segments = audio::extract_segments(&media, scratch)?;
            let body = segments
                .iter()
                .map(|segment| segment.text.trim())
                .collect::<Vec<_>>()
                .join(" ");
            (body, segments, "Whisper.cpp ASR")
        } else {
            (audio::extract(&media, scratch)?, Vec::new(), "Whisper.cpp ASR")
        }
    };

    if !video_visual.enabled() {
        return Ok(Extraction {
            fragments: vec![],
            stem: title.clone(),
            title,
            body: plain_body,
            source: url.into(),
            engine: base_engine.into(),
            kind: "youtube".into(),
            warnings: vec![],
        });
    }

    let chapters = chapters_from_meta(&meta);
    let mut warnings = Vec::new();
    let mut timeline = String::new();
    let mut used_ocr = false;
    let mut used_vision = false;
    match download_low_res_video(url, scratch) {
        Ok(video) => {
            match crate::video_visual::analyze_media_with_title(
                &video,
                scratch,
                video_visual,
                vision_config,
                Some(&title),
                &segments,
                &chapters,
            ) {
                Ok(mut outcome) => {
                    timeline = outcome.markdown;
                    used_ocr = outcome.used_ocr;
                    used_vision = outcome.used_vision;
                    warnings.append(&mut outcome.warnings);
                }
                Err(error) => warnings.push(format!(
                    "Video visual analysis failed ({error}); used captions/transcript only."
                )),
            }
        }
        Err(error) => warnings.push(format!(
            "Video visual analysis degraded to transcript only: {error}"
        )),
    }
    let mut body = String::new();
    if let Some(description) = meta["description"].as_str().map(str::trim) {
        if !description.is_empty() {
            let excerpt: String = description.chars().take(2000).collect();
            body.push_str("## Description\n\n");
            for line in excerpt.lines() {
                body.push_str("> ");
                body.push_str(line.trim());
                body.push('\n');
            }
            body.push('\n');
        }
    }
    if timeline.trim().is_empty() {
        body.push_str(&plain_body);
    } else {
        body.push_str(&timeline);
    }
    let engine = if timeline.is_empty() {
        base_engine.to_string()
    } else {
        match (used_ocr, used_vision) {
            (true, true) => format!("{base_engine} + RapidOCR + AI Vision"),
            (false, true) => format!("{base_engine} + AI Vision"),
            (true, false) => format!("{base_engine} + RapidOCR"),
            (false, false) => base_engine.to_string(),
        }
    };
    Ok(Extraction {
        fragments: vec![],
        stem: title.clone(),
        title,
        body: body.trim().to_string(),
        source: url.into(),
        engine,
        kind: "youtube".into(),
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_mode_prefers_acceptable_captions_without_whisper() {
        let long = "word ".repeat(50);
        assert_eq!(normalize_method("yt-dlp"), YoutubeMethod::Auto);
        assert_eq!(
            route_captions(YoutubeMethod::Auto, &long, None),
            CaptionRoute::UseCaptions
        );
        assert_eq!(
            route_captions(YoutubeMethod::Auto, "", Some(120.0)),
            CaptionRoute::NeedWhisper
        );
        assert_eq!(
            route_captions(YoutubeMethod::Captions, "", None),
            CaptionRoute::FailNoCaptions
        );
        assert_eq!(
            route_captions(YoutubeMethod::Whisper, &long, None),
            CaptionRoute::NeedWhisper
        );
    }

    #[test]
    fn json3_captions_preserve_timestamps() {
        let raw = r#"{"events":[
            {"tStartMs":0,"dDurationMs":2000,"segs":[{"utf8":"Hello "},{"utf8":"world"}]},
            {"tStartMs":2500,"dDurationMs":1500,"segs":[{"utf8":"Second line"}]}
        ]}"#;
        let segments = parse_caption_segments(raw);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].start_ms, 0);
        assert_eq!(segments[0].end_ms, 2000);
        assert_eq!(segments[0].text, "Hello world");
        assert_eq!(segments[1].start_ms, 2500);
        assert_eq!(segments[1].text, "Second line");
    }

    #[test]
    fn vtt_captions_preserve_timestamps() {
        let raw = "WEBVTT\n\n00:00:01.000 --> 00:00:03.500\nFirst <b>cue</b>\n\n00:01:05.000 --> 00:01:07.000\nSecond cue\n";
        let segments = parse_caption_segments(raw);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].start_ms, 1_000);
        assert_eq!(segments[0].end_ms, 3_500);
        assert_eq!(segments[0].text, "First cue");
        assert_eq!(segments[1].start_ms, 65_000);
    }

    #[test]
    fn chapters_parse_start_times() {
        let meta = serde_json::json!({"chapters":[{"start_time":12.5,"title":"Intro"},{"start_time":95.0,"title":"Main"}]});
        let chapters = chapters_from_meta(&meta);
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].start_ms, 12_500);
        assert_eq!(chapters[1].title, "Main");
    }
}
