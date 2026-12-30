//! User-imported custom fonts: validation, storage under
//! `<appDataDir>/fonts/`, and the four additive IPC commands documented in
//! `docs/IPC_CONTRACT.md` ("Custom Fonts").
//!
//! Imported font files live at `<appDataDir>/fonts/<id>.<ext>` and are indexed
//! by `<appDataDir>/fonts/manifest.json`. Every id and format is validated
//! before it is ever joined onto a filesystem path, so a hostile manifest or
//! request cannot escape the fonts directory.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use tauri::Manager;

/// Maximum accepted font file size (25 MB).
pub const MAX_FONT_BYTES: u64 = 25 * 1024 * 1024;
/// Minimum accepted font file size; anything smaller cannot carry a valid
/// font header plus table directory.
pub const MIN_FONT_BYTES: usize = 16;

const FONTS_DIR: &str = "fonts";
const MANIFEST_FILE: &str = "manifest.json";
const ALLOWED_FORMATS: [&str; 3] = ["ttf", "otf", "woff2"];
const DEFAULT_FAMILY: &str = "Custom Font";

// ---------------------------------------------------------------------------
// Wire types (docs/IPC_CONTRACT.md)
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CustomFontEntry {
    pub id: String,
    pub family: String,
    pub file_name: String,
    pub format: String,
    pub size_bytes: u64,
}

#[derive(Serialize, Clone, Debug)]
pub struct CustomFontListResponse {
    pub fonts: Vec<CustomFontEntry>,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ImportCustomFontRequest {
    pub path: Option<String>,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ReadCustomFontDataRequest {
    pub id: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CustomFontData {
    pub id: String,
    pub family: String,
    pub format: String,
    pub data_base64: String,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DeleteCustomFontRequest {
    pub id: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct CustomFontDeleteResponse {
    pub ok: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
struct FontManifest {
    #[serde(default)]
    fonts: Vec<CustomFontEntry>,
}

// ---------------------------------------------------------------------------
// Pure validation / naming helpers
// ---------------------------------------------------------------------------

fn normalize_format(ext: &str) -> Result<String, String> {
    let normalized = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if ALLOWED_FORMATS.contains(&normalized.as_str()) {
        Ok(normalized)
    } else {
        Err(format!(
            "INVALID_INPUT: Unsupported font file type '{normalized}'. Use .ttf, .otf, or .woff2."
        ))
    }
}

fn format_is_valid(format: &str) -> bool {
    ALLOWED_FORMATS.contains(&format)
}

fn format_for_file_name(file_name: &str) -> Result<String, String> {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|ext| ext.to_str())
        .ok_or_else(|| {
            "INVALID_INPUT: Unsupported font file type. Use .ttf, .otf, or .woff2.".to_string()
        })?;
    normalize_format(ext)
}

/// Rejects empty/truncated files and files above [`MAX_FONT_BYTES`].
pub fn validate_font_size(size_bytes: u64) -> Result<(), String> {
    if size_bytes > MAX_FONT_BYTES {
        return Err("LIMIT: Font files must be 25 MB or smaller.".into());
    }
    if size_bytes < MIN_FONT_BYTES as u64 {
        return Err("INVALID_FONT: The font file is empty or truncated.".into());
    }
    Ok(())
}

/// Validates the binary magic header for `.ttf`, `.otf`, and `.woff2` files.
/// The extension must match a recognized font container header.
pub fn validate_font_bytes(ext: &str, bytes: &[u8]) -> Result<(), String> {
    let format = normalize_format(ext)?;
    if bytes.len() < MIN_FONT_BYTES {
        return Err("INVALID_FONT: The font file is empty or truncated.".into());
    }
    if bytes.len() as u64 > MAX_FONT_BYTES {
        return Err("LIMIT: Font files must be 25 MB or smaller.".into());
    }
    let valid = match format.as_str() {
        // TrueType outlines, Apple `true`, or a TrueType collection.
        "ttf" => {
            bytes.starts_with(&[0x00, 0x01, 0x00, 0x00])
                || bytes.starts_with(b"true")
                || bytes.starts_with(b"ttcf")
        }
        // OpenType CFF (`OTTO`), OpenType-TT (`00 01 00 00`), or collection.
        "otf" => {
            bytes.starts_with(b"OTTO")
                || bytes.starts_with(&[0x00, 0x01, 0x00, 0x00])
                || bytes.starts_with(b"ttcf")
        }
        "woff2" => bytes.starts_with(b"wOF2"),
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(format!(
            "INVALID_FONT: The file is not a valid .{format} font (unrecognized binary header)."
        ))
    }
}

/// Validates a font ID used in file paths: non-empty and ASCII alphanumeric
/// plus `_` and `-` only. Returns the trimmed ID.
pub fn validate_font_id(id: &str) -> Result<&str, String> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err("INVALID_INPUT: A custom font id is required.".into());
    }
    if trimmed.len() > 128
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err("INVALID_INPUT: The custom font id contains invalid characters.".into());
    }
    Ok(trimmed)
}

/// Tokens that describe weight/style/axis variants rather than the family
/// name. Kept deliberately conservative so real family names survive.
const FONT_STYLE_WORDS: &[&str] = &[
    "regular",
    "normal",
    "book",
    "roman",
    "thin",
    "hairline",
    "extralight",
    "extra-light",
    "ultralight",
    "ultra-light",
    "light",
    "semilight",
    "semi-light",
    "medium",
    "semibold",
    "semi-bold",
    "demibold",
    "demi-bold",
    "bold",
    "extrabold",
    "extra-bold",
    "ultrabold",
    "ultra-bold",
    "black",
    "heavy",
    "italic",
    "oblique",
    "variable",
    "variablefont",
    "variable-font",
    "vf",
    "wght",
    "wdth",
    "opsz",
    "ital",
    "slnt",
    "weight",
];

fn is_style_token(token: &str) -> bool {
    let lower = token.trim().to_ascii_lowercase();
    let cleaned = lower.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    if cleaned.is_empty() {
        return false;
    }
    if FONT_STYLE_WORDS.contains(&cleaned) {
        return true;
    }
    if let Some(prefix) = cleaned
        .strip_suffix("italic")
        .or_else(|| cleaned.strip_suffix("oblique"))
    {
        if !prefix.is_empty()
            && (FONT_STYLE_WORDS.contains(&prefix)
                || prefix.chars().all(|c| c.is_ascii_digit()))
        {
            return true;
        }
    }
    if cleaned.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(weight) = cleaned.parse::<u32>() {
            return (100..=900).contains(&weight);
        }
    }
    false
}

fn split_camel_words(token: &str) -> Vec<String> {
    let chars: Vec<char> = token.chars().collect();
    let mut words = Vec::new();
    let mut current = String::new();
    for (index, ch) in chars.iter().enumerate() {
        if !current.is_empty() && ch.is_uppercase() {
            let prev = chars[index - 1];
            let next = chars.get(index + 1).copied();
            let prev_lower_or_digit = prev.is_lowercase() || prev.is_ascii_digit();
            let acronym_boundary = prev.is_uppercase() && next.is_some_and(|n| n.is_lowercase());
            if prev_lower_or_digit || acronym_boundary {
                words.push(std::mem::take(&mut current));
            }
        }
        current.push(*ch);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Derives a human-readable family name from a font file name. Strips the
/// extension, splits `_`, `-`, and camel-case separators, and gently removes
/// trailing weight/style tokens (`-Regular`, `-VariableFont`, `_wght`, ...).
pub fn derive_font_family(file_name: &str) -> String {
    let path = Path::new(file_name);
    let stem = match (
        path.file_stem().and_then(|stem| stem.to_str()),
        path.extension().and_then(|ext| ext.to_str()),
    ) {
        (Some(stem), Some(_)) => stem.trim_start_matches('.'),
        (Some(stem), None) => {
            let trimmed = stem.trim_start_matches('.');
            if ALLOWED_FORMATS.contains(&trimmed.to_ascii_lowercase().as_str()) {
                ""
            } else {
                trimmed
            }
        }
        _ => "",
    };
    let mut raw_tokens: Vec<String> = stem
        .split(|c: char| c == '_' || c == '-' || c == '.' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect();
    while raw_tokens.len() > 1
        && raw_tokens
            .last()
            .is_some_and(|token| is_style_token(token))
    {
        raw_tokens.pop();
    }
    let mut words: Vec<String> = raw_tokens
        .iter()
        .flat_map(|token| split_camel_words(token))
        .collect();
    while words.len() > 1
        && words
            .last()
            .is_some_and(|word| is_style_token(word))
    {
        words.pop();
    }
    if words.is_empty()
        || words
            .iter()
            .all(|word| is_style_token(word))
    {
        return DEFAULT_FAMILY.to_string();
    }
    let name = words
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if name.is_empty() {
        DEFAULT_FAMILY.to_string()
    } else {
        name
    }
}

fn unique_family(base: &str, existing: &[CustomFontEntry]) -> String {
    let base = base.trim();
    let base = if base.is_empty() { DEFAULT_FAMILY } else { base };
    let taken = |candidate: &str| {
        existing
            .iter()
            .any(|entry| entry.family.eq_ignore_ascii_case(candidate))
    };
    if !taken(base) {
        return base.to_string();
    }
    let mut suffix = 2u32;
    loop {
        let candidate = format!("{base} {suffix}");
        if !taken(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn unique_font_id(existing: &[CustomFontEntry]) -> String {
    loop {
        let id = format!("font_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        if !existing.iter().any(|entry| entry.id == id) {
            return id;
        }
    }
}

// ---------------------------------------------------------------------------
// Manifest + filesystem helpers
// ---------------------------------------------------------------------------

/// Safe path for a validated font ID/format pair. Never escapes `dir`.
fn font_file_path(dir: &Path, id: &str, format: &str) -> Result<PathBuf, String> {
    let id = validate_font_id(id)?;
    let format = normalize_format(format)?;
    Ok(dir.join(format!("{id}.{format}")))
}

fn load_manifest(dir: &Path) -> Result<FontManifest, String> {
    let path = dir.join(MANIFEST_FILE);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(FontManifest::default())
        }
        Err(error) => return Err(format!("STORAGE_ERROR: Could not read the font manifest: {error}")),
    };
    if raw.trim().is_empty() {
        return Ok(FontManifest::default());
    }
    // Accept the canonical `{ "fonts": [...] }` object and, defensively, a
    // bare array written by early builds.
    let parsed = serde_json::from_str::<FontManifest>(&raw)
        .or_else(|_| serde_json::from_str::<Vec<CustomFontEntry>>(&raw).map(|fonts| FontManifest { fonts }))
        .map_err(|error| format!("STORAGE_ERROR: The font manifest is invalid: {error}"))?;
    let mut seen = std::collections::HashSet::new();
    let fonts = parsed
        .fonts
        .into_iter()
        .filter(|entry| {
            validate_font_id(&entry.id).is_ok()
                && format_is_valid(&entry.format)
                && seen.insert(entry.id.clone())
        })
        .collect();
    Ok(FontManifest { fonts })
}

fn save_manifest(dir: &Path, manifest: &FontManifest) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("STORAGE_ERROR: Could not create the fonts directory: {error}"))?;
    let raw = serde_json::to_vec_pretty(manifest)
        .map_err(|error| format!("STORAGE_ERROR: Could not serialize the font manifest: {error}"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(dir)
        .map_err(|error| format!("STORAGE_ERROR: Could not stage the font manifest: {error}"))?;
    temporary
        .write_all(&raw)
        .map_err(|error| format!("STORAGE_ERROR: Could not write the font manifest: {error}"))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| format!("STORAGE_ERROR: Could not sync the font manifest: {error}"))?;
    temporary
        .persist(dir.join(MANIFEST_FILE))
        .map_err(|error| format!("STORAGE_ERROR: Could not replace the font manifest: {}", error.error))?;
    Ok(())
}

fn fonts_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let data = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("STORAGE_ERROR: {error}"))?;
    Ok(data.join(FONTS_DIR))
}

// ---------------------------------------------------------------------------
// Core operations (also exercised directly by unit tests)
// ---------------------------------------------------------------------------

fn import_from_path(dir: &Path, source: &Path) -> Result<CustomFontEntry, String> {
    let file_name = source
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "INVALID_INPUT: Choose a font file with a valid name.".to_string())?
        .to_string();
    let format = format_for_file_name(&file_name)?;
    let metadata = std::fs::metadata(source)
        .map_err(|_| "INVALID_INPUT: Choose an existing font file.".to_string())?;
    if !metadata.is_file() {
        return Err("INVALID_INPUT: Choose an existing font file.".into());
    }
    validate_font_size(metadata.len())?;
    let bytes = std::fs::read(source)
        .map_err(|error| format!("STORAGE_ERROR: Could not read the font file: {error}"))?;
    validate_font_size(bytes.len() as u64)?;
    validate_font_bytes(&format, &bytes)?;

    let mut manifest = load_manifest(dir)?;
    let id = unique_font_id(&manifest.fonts);
    let family = unique_family(&derive_font_family(&file_name), &manifest.fonts);
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("STORAGE_ERROR: Could not create the fonts directory: {error}"))?;
    let destination = font_file_path(dir, &id, &format)?;
    let mut temporary = tempfile::NamedTempFile::new_in(dir)
        .map_err(|error| format!("STORAGE_ERROR: Could not stage the font file: {error}"))?;
    temporary
        .write_all(&bytes)
        .map_err(|error| format!("STORAGE_ERROR: Could not write the font file: {error}"))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| format!("STORAGE_ERROR: Could not sync the font file: {error}"))?;
    temporary
        .persist(&destination)
        .map_err(|error| format!("STORAGE_ERROR: Could not store the font file: {}", error.error))?;

    let entry = CustomFontEntry {
        id,
        family,
        file_name,
        format,
        size_bytes: bytes.len() as u64,
    };
    manifest.fonts.push(entry.clone());
    if let Err(error) = save_manifest(dir, &manifest) {
        let _ = std::fs::remove_file(&destination);
        return Err(error);
    }
    Ok(entry)
}

fn list_from_dir(dir: &Path) -> Result<Vec<CustomFontEntry>, String> {
    let manifest = load_manifest(dir)?;
    let mut fonts = Vec::with_capacity(manifest.fonts.len());
    for entry in manifest.fonts {
        let Ok(path) = font_file_path(dir, &entry.id, &entry.format) else {
            continue;
        };
        if path.metadata().map(|meta| meta.is_file()).unwrap_or(false) {
            fonts.push(entry);
        }
    }
    Ok(fonts)
}

fn read_from_dir(dir: &Path, id: &str) -> Result<CustomFontData, String> {
    let id = validate_font_id(id)?;
    let manifest = load_manifest(dir)?;
    let entry = manifest
        .fonts
        .into_iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| format!("NOT_FOUND: Custom font '{id}' was not found."))?;
    let path = font_file_path(dir, &entry.id, &entry.format)?;
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("NOT_FOUND: Custom font '{id}' file is missing."));
        }
        Err(error) => {
            return Err(format!(
                "STORAGE_ERROR: Could not read the custom font file: {error}"
            ))
        }
    };
    Ok(CustomFontData {
        id: entry.id,
        family: entry.family,
        format: entry.format,
        data_base64: STANDARD.encode(bytes),
    })
}

fn delete_from_dir(dir: &Path, id: &str) -> Result<(), String> {
    let id = validate_font_id(id)?;
    let mut manifest = load_manifest(dir)?;
    let Some(position) = manifest.fonts.iter().position(|entry| entry.id == id) else {
        return Ok(());
    };
    let entry = manifest.fonts.remove(position);
    let path = font_file_path(dir, &entry.id, &entry.format)?;
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "STORAGE_ERROR: Could not remove the custom font file: {error}"
            ))
        }
    }
    save_manifest(dir, &manifest)
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn list_custom_fonts(
    app: tauri::AppHandle,
) -> Result<CustomFontListResponse, String> {
    crate::offload::read(move || list_custom_fonts_blocking(app)).await
}

fn list_custom_fonts_blocking(
    app: tauri::AppHandle,
) -> Result<CustomFontListResponse, String> {
    let dir = fonts_dir(&app)?;
    Ok(CustomFontListResponse {
        fonts: list_from_dir(&dir)?,
    })
}

#[tauri::command]
pub async fn import_custom_font(
    app: tauri::AppHandle,
    request: ImportCustomFontRequest,
) -> Result<Option<CustomFontEntry>, String> {
    let dir = fonts_dir(&app)?;
    let explicit = request
        .path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string);
    tauri::async_runtime::spawn_blocking(move || match explicit {
        Some(path) => import_from_path(&dir, Path::new(&path)).map(Some),
        None => {
            let picked = rfd::FileDialog::new()
                .add_filter("Font files", &["ttf", "otf", "woff2"])
                .pick_file();
            match picked {
                Some(path) => import_from_path(&dir, &path).map(Some),
                None => Ok(None),
            }
        }
    })
    .await
    .map_err(|error| format!("STORAGE_ERROR: {error}"))?
}

#[tauri::command]
pub async fn read_custom_font_data(
    app: tauri::AppHandle,
    request: ReadCustomFontDataRequest,
) -> Result<CustomFontData, String> {
    crate::offload::read(move || read_custom_font_data_blocking(app, request)).await
}

fn read_custom_font_data_blocking(
    app: tauri::AppHandle,
    request: ReadCustomFontDataRequest,
) -> Result<CustomFontData, String> {
    let dir = fonts_dir(&app)?;
    read_from_dir(&dir, &request.id)
}

#[tauri::command]
pub async fn delete_custom_font(
    app: tauri::AppHandle,
    request: DeleteCustomFontRequest,
) -> Result<CustomFontDeleteResponse, String> {
    crate::offload::write(move || delete_custom_font_blocking(app, request)).await
}

fn delete_custom_font_blocking(
    app: tauri::AppHandle,
    request: DeleteCustomFontRequest,
) -> Result<CustomFontDeleteResponse, String> {
    let dir = fonts_dir(&app)?;
    delete_from_dir(&dir, &request.id)?;
    Ok(CustomFontDeleteResponse { ok: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font_bytes(header: &[u8]) -> Vec<u8> {
        let mut bytes = header.to_vec();
        bytes.resize(MIN_FONT_BYTES.max(header.len()) + 8, 0);
        bytes
    }

    #[test]
    fn r2_w1_m3_validate_font_bytes_accepts_valid_headers_and_rejects_invalid() {
        assert!(validate_font_bytes("ttf", &font_bytes(&[0x00, 0x01, 0x00, 0x00])).is_ok());
        assert!(validate_font_bytes("TTF", &font_bytes(b"true")).is_ok());
        assert!(validate_font_bytes("ttf", &font_bytes(b"ttcf")).is_ok());
        assert!(validate_font_bytes("otf", &font_bytes(b"OTTO")).is_ok());
        assert!(validate_font_bytes("OTF", &font_bytes(&[0x00, 0x01, 0x00, 0x00])).is_ok());
        assert!(validate_font_bytes("otf", &font_bytes(b"ttcf")).is_ok());
        assert!(validate_font_bytes("woff2", &font_bytes(b"wOF2")).is_ok());

        let wrong_header = validate_font_bytes("woff2", &font_bytes(b"OTTO")).unwrap_err();
        assert!(wrong_header.starts_with("INVALID_FONT:"));
        let garbage = validate_font_bytes("ttf", &font_bytes(b"NOPE")).unwrap_err();
        assert!(garbage.starts_with("INVALID_FONT:"));
        let wrong_woff1 = validate_font_bytes("woff2", &font_bytes(b"wOFF")).unwrap_err();
        assert!(wrong_woff1.starts_with("INVALID_FONT:"));
        let unsupported = validate_font_bytes("woff", &font_bytes(b"wOFF")).unwrap_err();
        assert!(unsupported.starts_with("INVALID_INPUT:"));
        let empty = validate_font_bytes("ttf", &[]).unwrap_err();
        assert!(empty.starts_with("INVALID_FONT:"));
        let short = validate_font_bytes("ttf", &[0x00, 0x01, 0x00, 0x00]).unwrap_err();
        assert!(short.starts_with("INVALID_FONT:"));
        let mut huge = font_bytes(b"wOF2");
        huge.resize((MAX_FONT_BYTES + 1) as usize, 0);
        let oversized = validate_font_bytes("woff2", &huge).unwrap_err();
        assert!(oversized.starts_with("LIMIT:"));
    }

    #[test]
    fn r2_w1_m3_validate_font_size_enforces_empty_and_25mb_limits() {
        assert!(validate_font_size(0).is_err());
        assert!(validate_font_size(15).is_err());
        assert!(validate_font_size(MIN_FONT_BYTES as u64).is_ok());
        assert!(validate_font_size(MAX_FONT_BYTES).is_ok());
        let over = validate_font_size(MAX_FONT_BYTES + 1).unwrap_err();
        assert!(over.starts_with("LIMIT:"));
    }

    #[test]
    fn r2_w1_m3_derive_font_family_cleans_separators_and_styles() {
        assert_eq!(derive_font_family("IBMPlexSans-Regular.woff2"), "IBM Plex Sans");
        assert_eq!(derive_font_family("Inter-VariableFont_wght.ttf"), "Inter");
        assert_eq!(derive_font_family("JetBrainsMono-Bold.otf"), "Jet Brains Mono");
        assert_eq!(derive_font_family("MyCool_Font_SemiBold.ttf"), "My Cool Font");
        assert_eq!(derive_font_family("Inter-BoldItalic.ttf"), "Inter");
        assert_eq!(derive_font_family("Inter_18pt-Regular.ttf"), "Inter 18pt");
        assert_eq!(derive_font_family("Regular.ttf"), "Custom Font");
        assert_eq!(derive_font_family(".ttf"), "Custom Font");
        assert_eq!(derive_font_family(""), "Custom Font");
    }

    #[test]
    fn r2_w1_m3_ids_reject_path_traversal_and_empty_values() {
        assert!(validate_font_id("font_a1b2c3d4").is_ok());
        assert!(validate_font_id("font_Ab-12").is_ok());
        for invalid in [
            "",
            "   ",
            "../escape",
            "..\\escape",
            "font/../../secret",
            "font/abc",
            "font\\abc",
            "font.abc",
            "font abc",
            "..",
        ] {
            let error = validate_font_id(invalid).unwrap_err();
            assert!(error.starts_with("INVALID_INPUT:"), "{invalid}: {error}");
        }
        let dir = tempfile::tempdir().unwrap();
        let error = read_from_dir(dir.path(), "../secret").unwrap_err();
        assert!(error.starts_with("INVALID_INPUT:"));
        let error = delete_from_dir(dir.path(), "../secret").unwrap_err();
        assert!(error.starts_with("INVALID_INPUT:"));
        let error = read_from_dir(dir.path(), "").unwrap_err();
        assert!(error.starts_with("INVALID_INPUT:"));
    }

    #[test]
    fn r2_w1_m3_import_list_read_delete_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let fonts = dir.path().join("fonts");
        let source_dir = dir.path().join("sources");
        std::fs::create_dir_all(&source_dir).unwrap();

        let bytes = {
            let mut bytes = font_bytes(b"wOF2");
            bytes.extend_from_slice(b"payload");
            bytes
        };
        let source = source_dir.join("Inter-Regular.woff2");
        std::fs::write(&source, &bytes).unwrap();

        let entry = import_from_path(&fonts, &source).unwrap();
        assert!(entry.id.starts_with("font_"));
        assert_eq!(entry.family, "Inter");
        assert_eq!(entry.file_name, "Inter-Regular.woff2");
        assert_eq!(entry.format, "woff2");
        assert_eq!(entry.size_bytes, bytes.len() as u64);
        let stored = fonts.join(format!("{}.woff2", entry.id));
        assert_eq!(std::fs::read(&stored).unwrap(), bytes);
        assert!(fonts.join("manifest.json").is_file());

        let listed = list_from_dir(&fonts).unwrap();
        assert_eq!(listed, vec![entry.clone()]);

        let data = read_from_dir(&fonts, &entry.id).unwrap();
        assert_eq!(data.id, entry.id);
        assert_eq!(data.family, "Inter");
        assert_eq!(data.format, "woff2");
        assert_eq!(data.data_base64, STANDARD.encode(&bytes));

        // Duplicate family names are disambiguated.
        let ttf = font_bytes(b"true");
        let duplicate = source_dir.join("Inter-Bold.ttf");
        std::fs::write(&duplicate, &ttf).unwrap();
        let second = import_from_path(&fonts, &duplicate).unwrap();
        assert_ne!(second.id, entry.id);
        assert_eq!(second.family, "Inter 2");
        assert_eq!(second.format, "ttf");
        assert_eq!(list_from_dir(&fonts).unwrap().len(), 2);

        delete_from_dir(&fonts, &entry.id).unwrap();
        assert!(!stored.exists());
        assert_eq!(
            list_from_dir(&fonts)
                .unwrap()
                .into_iter()
                .map(|font| font.id)
                .collect::<Vec<_>>(),
            vec![second.id.clone()]
        );
        // Idempotent delete.
        delete_from_dir(&fonts, &entry.id).unwrap();
        let missing = read_from_dir(&fonts, &entry.id).unwrap_err();
        assert!(missing.starts_with("NOT_FOUND:"));

        // Missing files are filtered out of the listing.
        std::fs::remove_file(fonts.join(format!("{}.ttf", second.id))).unwrap();
        assert!(list_from_dir(&fonts).unwrap().is_empty());
        let no_manifest = tempfile::tempdir().unwrap();
        assert!(list_from_dir(no_manifest.path()).unwrap().is_empty());
    }

    #[test]
    fn r2_w1_m3_import_rejects_invalid_magic_extension_and_oversized_files() {
        let dir = tempfile::tempdir().unwrap();
        let fonts = dir.path().join("fonts");
        let source_dir = dir.path().join("sources");
        std::fs::create_dir_all(&source_dir).unwrap();

        let invalid = source_dir.join("Broken.ttf");
        std::fs::write(&invalid, font_bytes(b"NOPE")).unwrap();
        let error = import_from_path(&fonts, &invalid).unwrap_err();
        assert!(error.starts_with("INVALID_FONT:"));
        assert!(!fonts.join("manifest.json").exists());

        let unsupported = source_dir.join("Old.woff");
        std::fs::write(&unsupported, font_bytes(b"wOFF")).unwrap();
        let error = import_from_path(&fonts, &unsupported).unwrap_err();
        assert!(error.starts_with("INVALID_INPUT:"));

        let too_small = source_dir.join("Tiny.ttf");
        std::fs::write(&too_small, [0x00, 0x01, 0x00, 0x00]).unwrap();
        let error = import_from_path(&fonts, &too_small).unwrap_err();
        assert!(error.starts_with("INVALID_FONT:"));

        let oversized = source_dir.join("Huge.ttf");
        let file = std::fs::File::create(&oversized).unwrap();
        file.set_len(MAX_FONT_BYTES + 1).unwrap();
        drop(file);
        let error = import_from_path(&fonts, &oversized).unwrap_err();
        assert!(error.starts_with("LIMIT:"));

        let missing = import_from_path(&fonts, &source_dir.join("missing.ttf")).unwrap_err();
        assert!(missing.starts_with("INVALID_INPUT:"));
    }

    #[test]
    fn r2_w1_m3_wire_shapes_match_contract_camel_case() {
        let entry = CustomFontEntry {
            id: "font_a1b2c3d4".into(),
            family: "IBM Plex Sans".into(),
            file_name: "IBMPlexSans-Regular.woff2".into(),
            format: "woff2".into(),
            size_bytes: 48210,
        };
        let value = serde_json::to_value(CustomFontListResponse {
            fonts: vec![entry],
        })
        .unwrap();
        assert_eq!(value["fonts"][0]["fileName"], "IBMPlexSans-Regular.woff2");
        assert_eq!(value["fonts"][0]["sizeBytes"], 48210);
        let data = serde_json::to_value(CustomFontData {
            id: "font_a1b2c3d4".into(),
            family: "IBM Plex Sans".into(),
            format: "woff2".into(),
            data_base64: "d09GMg".into(),
        })
        .unwrap();
        assert_eq!(data["dataBase64"], "d09GMg");
        let deleted = serde_json::to_value(CustomFontDeleteResponse { ok: true }).unwrap();
        assert_eq!(deleted["ok"], true);
        let request: ImportCustomFontRequest =
            serde_json::from_value(serde_json::json!({"path": null})).unwrap();
        assert!(request.path.is_none());
        let request: ImportCustomFontRequest =
            serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(request.path.is_none());
        let request: ReadCustomFontDataRequest =
            serde_json::from_value(serde_json::json!({"id": "font_a1b2c3d4"})).unwrap();
        assert_eq!(request.id, "font_a1b2c3d4");
        let request: DeleteCustomFontRequest =
            serde_json::from_value(serde_json::json!({"id": "font_a1b2c3d4"})).unwrap();
        assert_eq!(request.id, "font_a1b2c3d4");
    }
}
