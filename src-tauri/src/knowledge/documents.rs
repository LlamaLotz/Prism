//! Vault-owned structured documents, reviewed import plans and batch publication.
use super::{operations, Scope};
use crate::document_model::{self as model, Fragment, Output, PrismDocument, Source};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};
use tauri::Emitter;
const CACHE_QUOTA: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentImportProgress<'a> {
    id: &'a str,
    batch_id: Option<&'a str>,
    phase: &'a str,
    completed: usize,
    total: usize,
    title: Option<&'a str>,
}

fn emit_document_import_progress(
    app: &tauri::AppHandle,
    id: &str,
    batch_id: Option<&str>,
    phase: &str,
    completed: usize,
    total: usize,
    title: Option<&str>,
) {
    let _ = app.emit(
        "document-import-progress",
        DocumentImportProgress {
            id,
            batch_id,
            phase,
            completed,
            total,
            title,
        },
    );
}
fn err(e: impl std::fmt::Display) -> String {
    format!("PERSISTENCE: {e}")
}
fn conflict(s: &str) -> String {
    format!("CONFLICT: {s}. Refresh the import preview.")
}
pub fn file_hash(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(path).map_err(err)?;
    let mut h = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = f.read(&mut buf).map_err(err)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}
fn private_dir(s: &Scope, name: &str) -> Result<PathBuf, String> {
    let path = s.root.join(".prism/documents").join(name);
    operations::validate(&s.root, &path)?;
    std::fs::create_dir_all(&path).map_err(err)?;
    Ok(path)
}
fn limited_read(path: &Path) -> Result<Vec<u8>, String> {
    if std::fs::metadata(path).map_err(err)?.len() > 96 * 1024 * 1024 {
        return Err("LIMIT: Document artifact too large".into());
    }
    std::fs::read(path).map_err(err)
}
struct ExtractionLogs {
    stage: PathBuf,
    scope: Scope,
}
impl Drop for ExtractionLogs {
    fn drop(&mut self) {
        let destination = self
            .scope
            .root
            .join(".prism/documents/logs")
            .join(uuid::Uuid::new_v4().to_string());
        for relative in ["diagnostics/logs", "legacy-runtime/logs"] {
            let source = self.stage.join(relative);
            if !source.is_dir() {
                continue;
            }
            if operations::validate(&self.scope.root, &destination).is_err()
                || std::fs::create_dir_all(&destination).is_err()
            {
                continue;
            }
            if let Ok(entries) = std::fs::read_dir(source) {
                for entry in entries.flatten() {
                    if entry.file_type().is_ok_and(|t| t.is_file()) {
                        let _ = std::fs::copy(entry.path(), destination.join(entry.file_name()));
                    }
                }
            }
        }
    }
}
/// OCR mode accepted on both single and batch import requests. Canonical wire
/// values are `"off" | "adaptive" | "on"`; legacy `"A" | "O" | "N"` from older
/// frontends are accepted and mapped to adaptive/on/off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OcrMode {
    Off,
    #[default]
    Adaptive,
    On,
}
impl OcrMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "adaptive" | "a" => Some(Self::Adaptive),
            "on" | "o" => Some(Self::On),
            "off" | "n" => Some(Self::Off),
            _ => None,
        }
    }
    pub fn canonical(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Adaptive => "adaptive",
            Self::On => "on",
        }
    }
}
impl<'de> Deserialize<'de> for OcrMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "Invalid ocrMode '{raw}'. Use 'off', 'adaptive', or 'on'."
            ))
        })
    }
}

/// Optional video visual analysis mode for local video files and YouTube URLs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum VideoVisualMode {
    Off,
    #[default]
    Ocr,
    Vision,
    OcrAndVision,
}
impl VideoVisualMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "off" | "none" | "disabled" => Some(Self::Off),
            "ocr" => Some(Self::Ocr),
            "vision" | "ai_vision" => Some(Self::Vision),
            "ocr_and_vision" | "ocr_vision" => Some(Self::OcrAndVision),
            _ => None,
        }
    }
    pub fn canonical(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Ocr => "ocr",
            Self::Vision => "vision",
            Self::OcrAndVision => "ocr_and_vision",
        }
    }
    pub fn enabled(self) -> bool {
        self != Self::Off
    }
    pub fn wants_vision(self) -> bool {
        matches!(self, Self::Vision | Self::OcrAndVision)
    }
    pub fn wants_ocr(self) -> bool {
        matches!(self, Self::Ocr | Self::OcrAndVision)
    }
}
impl<'de> Deserialize<'de> for VideoVisualMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "Invalid videoVisualAnalysis '{raw}'. Use 'off', 'ocr', 'vision', or 'ocr_and_vision'."
            ))
        })
    }
}

/// Same-host webpage crawl scope for URL imports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WebCrawlScope {
    #[default]
    Single,
    Sublinks,
}
impl WebCrawlScope {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "" | "single" | "page" | "none" => Some(Self::Single),
            "sublinks" | "sublink" | "crawl" => Some(Self::Sublinks),
            _ => None,
        }
    }
    pub fn canonical(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Sublinks => "sublinks",
        }
    }
    pub fn wants_sublinks(self) -> bool {
        self == Self::Sublinks
    }
}
pub fn parse_web_crawl_scope(value: Option<&str>) -> Result<WebCrawlScope, String> {
    match value {
        None => Ok(WebCrawlScope::Single),
        Some(raw) => WebCrawlScope::parse(raw).ok_or_else(|| {
            format!("INVALID_INPUT: Invalid webCrawlScope '{raw}'. Use 'single' or 'sublinks'.")
        }),
    }
}

pub const DEFAULT_MAX_SUBLINKS: usize = 15;
pub const MAX_SUBLINKS_CAP: usize = 30;
pub(crate) fn effective_max_sublinks(value: Option<usize>) -> usize {
    value
        .unwrap_or(DEFAULT_MAX_SUBLINKS)
        .clamp(1, MAX_SUBLINKS_CAP)
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareRequest {
    #[serde(default)]
    pub folder: String,
    pub kind: String,
    pub value: String,
    pub method: String,
    pub saved_revision: Option<String>,
    #[serde(default, alias = "ocr")]
    pub ocr_mode: OcrMode,
    #[serde(default)]
    pub video_visual_analysis: VideoVisualMode,
    #[serde(default)]
    pub web_crawl_scope: Option<String>,
    #[serde(default)]
    pub max_sublinks: Option<usize>,
}
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchPrepareRequest {
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default)]
    pub urls: Vec<String>,
    #[serde(default = "default_true")]
    pub include_subfolders: bool,
    #[serde(default, alias = "ocr")]
    pub ocr_mode: OcrMode,
    #[serde(default)]
    pub video_visual_analysis: VideoVisualMode,
    #[serde(default)]
    pub web_crawl_scope: Option<String>,
    #[serde(default)]
    pub max_sublinks: Option<usize>,
    pub method: String,
    #[serde(default)]
    pub folder: String,
}
fn default_true() -> bool {
    true
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchImportItem {
    #[serde(flatten)]
    pub summary: ImportSummary,
    pub source: String,
    pub destination: String,
    pub cached: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchFailure {
    pub source: String,
    pub error: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchPrepareResult {
    pub batch_id: String,
    pub batch_label: String,
    pub imports: Vec<BatchImportItem>,
    pub failures: Vec<BatchFailure>,
    pub skipped: Vec<BatchFailure>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchCommitResult {
    pub committed: Vec<String>,
    pub skipped: Vec<BatchFailure>,
    pub failed: Vec<BatchFailure>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportOptions {
    #[serde(default)]
    pub require_existing_folder: bool,
    pub name: String,
    pub folder: String,
    pub split_level: Option<u8>,
    pub keep_source: bool,
    pub separate_copy: bool,
    #[serde(default)]
    pub excluded_outputs: Vec<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlannedOutput {
    output: Output,
    path: String,
    mutation: Option<operations::Mutation>,
    conflict: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Plan {
    id: String,
    revision: String,
    document_id: String,
    generation: String,
    token: String,
    options: ImportOptions,
    outputs: Vec<PlannedOutput>,
    retained: Vec<String>,
    source_copy: Option<String>,
    #[serde(default)]
    batch_id: Option<String>,
    #[serde(default)]
    batch_label: Option<String>,
    #[serde(default)]
    batch_index: Option<usize>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSummary {
    pub id: String,
    pub title: String,
    pub state: String,
    pub revision: String,
    pub outputs: usize,
    pub needs_refresh: bool,
    pub batch_id: Option<String>,
    pub batch_label: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewOutput {
    pub key: String,
    pub name: String,
    pub path: String,
    pub markdown: String,
    pub total_chars: usize,
    pub conflict: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub conflicts: usize,
    pub retained_total: usize,
    pub skipped_total: usize,
    pub skipped: Vec<(String, String)>,
    pub id: String,
    pub token: String,
    pub options: ImportOptions,
    pub outputs: Vec<PreviewOutput>,
    pub offset: usize,
    pub total: usize,
    pub warnings: Vec<String>,
    pub retained: Vec<String>,
    pub needs_refresh: bool,
}
fn load_plan(c: &Connection, s: &Scope, id: &str) -> Result<(String, Plan), String> {
    let (state, json): (String, String) = c
        .query_row(
            "SELECT state,payload FROM document_imports WHERE id=?1 AND vault_id=?2",
            params![id, s.vault_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(err)?;
    Ok((state, serde_json::from_str(&json).map_err(err)?))
}
fn save_plan(c: &Connection, p: &Plan, state: &str) -> Result<(), String> {
    c.execute(
        "UPDATE document_imports SET payload=?2,state=?3 WHERE id=?1",
        params![p.id, serde_json::to_string(p).map_err(err)?, state],
    )
    .map_err(err)?;
    Ok(())
}
fn load_document(c: &Connection, s: &Scope, revision: &str) -> Result<PrismDocument, String> {
    let(path,digest):(String,String)=c.query_row("SELECT artifact,artifact_hash FROM document_revisions WHERE vault_id=?1 AND revision=?2",params![s.vault_id,revision],|r|Ok((r.get(0)?,r.get(1)?))).map_err(err)?;
    operations::validate(&s.root, Path::new(&path))?;
    let bytes = limited_read(Path::new(&path))?;
    if model::hash(&bytes) != digest {
        return Err(
            "CACHE_CORRUPT: Extract this source again; its saved document failed verification"
                .into(),
        );
    }
    let doc: PrismDocument = serde_json::from_slice(&bytes).map_err(err)?;
    doc.validate()?;
    if doc.revision != revision {
        return Err("CACHE_CORRUPT: Revision mismatch".into());
    }
    c.execute(
        "UPDATE document_revisions SET last_used=unixepoch() WHERE vault_id=?1 AND revision=?2",
        params![s.vault_id, revision],
    )
    .map_err(err)?;
    Ok(doc)
}
fn store_document(
    c: &Connection,
    s: &Scope,
    d: &PrismDocument,
    runtime: &str,
) -> Result<(), String> {
    d.validate()?;
    let bytes = serde_json::to_vec(d).map_err(err)?;
    let path = private_dir(s, "revisions")?.join(format!("{}.json", d.revision));
    operations::validate(&s.root, &path)?;
    operations::atomic_write(&path, &bytes, false)?;
    c.execute(
        "INSERT OR IGNORE INTO knowledge_documents(id,vault_id,locator) VALUES(?1,?2,?3)",
        params![d.id, s.vault_id, d.source.locator],
    )
    .map_err(err)?;
    c.execute("INSERT INTO document_revisions(revision,vault_id,document_id,source_hash,settings,runtime,artifact,artifact_hash,bytes) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(vault_id,revision) DO UPDATE SET artifact_hash=excluded.artifact_hash,last_used=unixepoch()",params![d.revision,s.vault_id,d.id,d.source.content_hash,d.settings_fingerprint,runtime,path.to_string_lossy(),model::hash(&bytes),bytes.len()]).map_err(err)?;
    Ok(())
}
fn evict(c: &Connection, s: &Scope) -> Result<(), String> {
    evict_to(c, s, CACHE_QUOTA)
}
fn evict_to(c: &Connection, s: &Scope, quota: u64) -> Result<(), String> {
    let mut stmt=c.prepare("SELECT revision,artifact,bytes FROM document_revisions r WHERE vault_id=?1 AND pinned=0 AND NOT EXISTS(SELECT 1 FROM document_imports p WHERE p.vault_id=r.vault_id AND json_extract(p.payload,'$.revision')=r.revision AND p.state IN ('review','publishing','recovery_required')) ORDER BY last_used DESC").map_err(err)?;
    let rows = stmt
        .query_map([&s.vault_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u64>(2)?,
            ))
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    let mut total = 0u64;
    for (revision, path, size) in rows {
        total = total.saturating_add(size);
        if total > quota {
            operations::validate(&s.root, Path::new(&path))?;
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(err(e)),
            };
            c.execute(
                "DELETE FROM document_revisions WHERE vault_id=?1 AND revision=?2 AND pinned=0",
                params![s.vault_id, revision],
            )
            .map_err(err)?;
        }
    }
    Ok(())
}
fn destination(s: &Scope, folder: &str, name: &str) -> Result<String, String> {
    let p = s.root.join(folder).join(name);
    operations::validate(&s.root, &p)?;
    if Path::new(folder).is_absolute()
        || Path::new(folder)
            .components()
            .find_map(|c| match c {
                std::path::Component::Normal(v) => {
                    Some(v.to_string_lossy().eq_ignore_ascii_case(".prism"))
                }
                _ => None,
            })
            .unwrap_or(false)
    {
        return Err(conflict("Choose a relative note folder outside .prism"));
    }
    Ok(crate::path_util::path_id(&p))
}
fn regenerate(c: &Connection, s: &Scope, p: &mut Plan, doc: &PrismDocument) -> Result<(), String> {
    if p.options.require_existing_folder && !s.root.join(&p.options.folder).is_dir(){return Err(conflict("Destination folder is unavailable; choose another folder"));}
    let outputs = model::outputs_selected(
        doc,
        p.options.split_level,
        &p.options.name,
        &p.options.excluded_outputs,
    )?;
    let mut planned = vec![];
    let mut paths = std::collections::HashSet::new();
    let mut recovery_bytes = 0usize;
    for output in outputs {
        let path = destination(s, &p.options.folder, &output.name)?;
        if !paths.insert(path.to_lowercase()) {
            return Err(conflict("Output filenames collide"));
        }
        let previous:Option<(String,String,String,String)>=c.query_row("SELECT path,fingerprint,physical_id,note_id FROM document_outputs WHERE vault_id=?1 AND document_id=?2 AND output_key=?3",params![s.vault_id,doc.id,output.key],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(err)?;
        let check = (|| {
            let snapshot = operations::snapshot(Path::new(&path))?;
            if let Some((old, hash, physical, note_id)) = &previous {
                if !p.options.separate_copy {
                    let actual:Option<String>=c.query_row("SELECT id FROM knowledge_notes WHERE vault_id=?1 AND path=?2 AND deleted=0",params![s.vault_id,old],|r|r.get(0)).optional().map_err(err)?;
                    if old != &path
                        || actual.as_ref() != Some(note_id)
                        || !snapshot.get("").is_some_and(|entry| {
                            &entry.fingerprint == hash && &entry.identity == physical
                        })
                    {
                        return Err(conflict("Generated note was edited, moved, deleted, or replaced; choose a separately named import"));
                    }
                    let old = std::fs::read_to_string(&path).map_err(err)?;
                    return operations::capture(
                        c,
                        s,
                        "edit_note",
                        &path,
                        None,
                        &old,
                        &output.markdown,
                    );
                }
            }
            if !snapshot.is_empty() {
                return Err(conflict(
                    "Destination belongs to an existing note; choose another name",
                ));
            }
            let retired: bool = c
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM knowledge_notes WHERE vault_id=?1 AND path=?2)",
                    params![s.vault_id, path],
                    |r| r.get(0),
                )
                .map_err(err)?;
            if retired {
                return Err(conflict(
                    "Destination has a previous note identity; choose another name",
                ));
            }
            operations::capture(c, s, "create_note", &path, None, "", &output.markdown)
        })();
        let (mutation, conflict) = match check {
            Ok(m) => (Some(m), None),
            Err(e) => (None, Some(e)),
        };
        if let Some(m) = &mutation {
            for e in m.before.values().chain(m.after.values()) {
                recovery_bytes =
                    recovery_bytes.saturating_add(e.data.as_ref().map_or(0, String::len));
            }
        }
        if recovery_bytes > 64 * 1024 * 1024 * 4 / 3 {
            return Err(
                "LIMIT: Combined recovery versions exceed 64 MiB; divide the import".into(),
            );
        }
        planned.push(PlannedOutput {
            output,
            path,
            mutation,
            conflict,
        });
    }
    let mut stmt = c
        .prepare("SELECT path FROM document_outputs WHERE vault_id=?1 AND document_id=?2")
        .map_err(err)?;
    p.retained = stmt
        .query_map(params![s.vault_id, doc.id], |r| r.get::<_, String>(0))
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?
        .into_iter()
        .filter(|path| !planned.iter().any(|o| &o.path == path))
        .collect();
    p.outputs = planned;
    p.generation = s.generation.clone();
    p.token = uuid::Uuid::new_v4().to_string();
    Ok(())
}
fn summary(p: &Plan, state: &str, s: &Scope) -> ImportSummary {
    ImportSummary {
        id: p.id.clone(),
        title: p.options.name.clone(),
        state: state.into(),
        revision: p.revision.clone(),
        outputs: p.outputs.len(),
        needs_refresh: p.generation != s.generation,
        batch_id: p.batch_id.clone(),
        batch_label: p.batch_label.clone(),
    }
}

// ---------------------------------------------------------------------------
// Smart webpage crawl: same-host sub-link discovery + chunked EmbeddingGemma
// semantic scoring (TF-IDF fallback when the local model is unavailable).
// ---------------------------------------------------------------------------

pub(crate) const CRAWL_MIN_WORDS: usize = 120;
pub(crate) const CRAWL_MAX_LINK_LIST_RATIO: f64 = 0.60;
pub(crate) const SUBLINK_SCORE_THRESHOLD: f32 = 0.52;
pub(crate) const SUBLINK_TFIDF_THRESHOLD: f32 = 0.12;
pub(crate) const SUBLINK_FALLBACK_WARNING: &str =
    "EmbeddingGemma semantic scoring is unavailable; sub-links were filtered with TF-IDF fallback.";
pub(crate) const EMBED_MAX_CHUNK_CHARS: usize = 4_400;
pub(crate) const EMBED_CHUNK_OVERLAP_CHARS: usize = 400;
pub(crate) const EMBED_MAX_CHUNKS_PER_PAGE: usize = 12;
pub(crate) const EMBED_MAX_INPUT_CHARS: usize = 4_800;
pub(crate) const EMBED_CONTEXT_TOKENS: usize = 2_048;
const CRAWL_FETCH_WORKERS: usize = 4;
const CRAWL_PAGE_TIMEOUT_SECS: u64 = 10;
const CRAWL_MAX_FETCH_CANDIDATES: usize = 45;
const CRAWL_HTML_CAP: u64 = 140 * 1024 * 1024;

fn web_main_selector() -> &'static scraper::Selector {
    static SELECTOR: OnceLock<scraper::Selector> = OnceLock::new();
    SELECTOR.get_or_init(|| scraper::Selector::parse("main, article").unwrap())
}
fn web_title_selector() -> &'static scraper::Selector {
    static SELECTOR: OnceLock<scraper::Selector> = OnceLock::new();
    SELECTOR.get_or_init(|| scraper::Selector::parse("title").unwrap())
}
fn web_h1_selector() -> &'static scraper::Selector {
    static SELECTOR: OnceLock<scraper::Selector> = OnceLock::new();
    SELECTOR.get_or_init(|| scraper::Selector::parse("h1").unwrap())
}
fn web_link_selector() -> &'static scraper::Selector {
    static SELECTOR: OnceLock<scraper::Selector> = OnceLock::new();
    SELECTOR.get_or_init(|| scraper::Selector::parse("a[href]").unwrap())
}
fn web_remove_selector() -> &'static scraper::Selector {
    static SELECTOR: OnceLock<scraper::Selector> = OnceLock::new();
    SELECTOR.get_or_init(|| {
        scraper::Selector::parse(
            "script, style, nav, footer, header, aside, noscript, iframe, button, img, picture, \
             form, dialog, [role=\"navigation\"], [role=\"banner\"], [role=\"contentinfo\"], \
             [aria-hidden=\"true\"], .sidebar, .menu, .navbar, .breadcrumb, .cookie-banner, \
             .newsletter, .comments, .share, .related-posts, \
             .mw-editsection, .navbox, .vertical-navbox, .infobox, .reference, .reflist, \
             .hatnote, .toc, #toc, .catlinks, .sistersitebox, .mw-jump-link, .vector-header, \
             .vector-column-start, .vector-column-end, .vector-page-toolbar, #mw-navigation, \
             #p-lang-btn, .printfooter, .noprint",
        )
        .unwrap()
    })
}
fn citation_link_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\[\[([^\]]+)\]\]\(([^)]*)\)").unwrap())
}
fn unsafe_link_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)\[([^\]]*)\]\((?:javascript|data|vbscript):[^)]*\)").unwrap())
}
fn sanitize_crawl_markdown(markdown: &str) -> String {
    let citations = citation_link_regex().replace_all(markdown, "[$1]($2)");
    unsafe_link_regex().replace_all(&citations, "[$1]").into_owned()
}
fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
fn clean_web_page_parts(html: &str) -> (String, String) {
    let doc = scraper::Html::parse_document(html);
    let title = doc
        .select(web_title_selector())
        .next()
        .map(|node| node.text().collect::<String>())
        .map(|title| collapse_whitespace(&title))
        .filter(|title| !title.is_empty())
        .or_else(|| {
            doc.select(web_h1_selector())
                .next()
                .map(|node| collapse_whitespace(&node.text().collect::<String>()))
                .filter(|title| !title.is_empty())
        })
        .unwrap_or_else(|| "Web Page".into());
    let content = doc
        .select(web_main_selector())
        .max_by_key(|node| node.text().map(str::len).sum::<usize>())
        .map(|element| element.html())
        .unwrap_or_else(|| html.to_string());
    let mut content = content;
    if content.len() > 2 * 1024 * 1024 {
        let mut end = 2 * 1024 * 1024;
        while !content.is_char_boundary(end) {
            end -= 1;
        }
        content.truncate(end);
    }
    let mut fragment = scraper::Html::parse_fragment(&content);
    let ids = fragment
        .select(web_remove_selector())
        .map(|node| node.id())
        .collect::<Vec<_>>();
    for id in ids {
        if let Some(mut node) = fragment.tree.get_mut(id) {
            node.detach();
        }
    }
    let markdown = sanitize_crawl_markdown(html2md::parse_html(&fragment.html()).trim());
    (title, markdown)
}
fn count_text_words(text: &str) -> usize {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .filter(|word| word.chars().any(|c| c.is_alphanumeric()))
        .count()
}
fn markdown_link_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap())
}
fn bare_url_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"https?://\S+").unwrap())
}
pub(crate) fn crawl_page_word_count(markdown: &str) -> usize {
    let without_urls = bare_url_regex().replace_all(markdown, " ");
    let with_labels = markdown_link_regex().replace_all(&without_urls, "$1");
    count_text_words(&with_labels)
}
fn is_short_link_only_list_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || !trimmed.contains("](") {
        return false;
    }
    let labels_only = markdown_link_regex().replace_all(trimmed, "$1");
    let full_words = count_text_words(&labels_only);
    let without_links = markdown_link_regex().replace_all(trimmed, " ");
    let outside_words = count_text_words(&without_links);
    outside_words <= 2 && full_words <= 12
}
pub(crate) fn crawl_link_list_ratio(markdown: &str) -> f64 {
    let mut total = 0usize;
    let mut link_lines = 0usize;
    for line in markdown.lines() {
        if line.trim().is_empty() {
            continue;
        }
        total += 1;
        if is_short_link_only_list_line(line) {
            link_lines += 1;
        }
    }
    if total == 0 {
        0.0
    } else {
        link_lines as f64 / total as f64
    }
}
pub(crate) fn is_meaningful_crawl_page(markdown: &str) -> bool {
    crawl_page_word_count(markdown) >= CRAWL_MIN_WORDS
        && crawl_link_list_ratio(markdown) <= CRAWL_MAX_LINK_LIST_RATIO
}
pub(crate) fn is_tracking_param(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.starts_with("utm_")
        || matches!(
            lower.as_str(),
            "fbclid"
                | "gclid"
                | "dclid"
                | "msclkid"
                | "mc_cid"
                | "mc_eid"
                | "igshid"
                | "yclid"
                | "_hsenc"
                | "_hsmi"
                | "ref"
                | "ref_src"
                | "si"
                | "mkt_tok"
        )
}
fn strip_tracking_params(mut url: reqwest::Url) -> reqwest::Url {
    url.set_fragment(None);
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| !is_tracking_param(key))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let had_query = url.query().is_some();
    if had_query {
        url.set_query(None);
        if !pairs.is_empty() {
            let mut query = url.query_pairs_mut();
            for (key, value) in pairs {
                query.append_pair(&key, &value);
            }
        }
    }
    url
}
fn same_host_crawl_url(base: &reqwest::Url, raw: &str) -> Option<reqwest::Url> {
    let url = base.join(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str() != base.host_str() {
        return None;
    }
    Some(strip_tracking_params(url))
}
const CRAWL_BLOCKED_SEGMENTS: &[&str] = &[
    "login", "signin", "sign-in", "logout", "signout", "signup", "sign-up", "register",
    "privacy", "terms", "tos", "legal", "cookie", "cookies", "pricing", "cart", "checkout",
    "search", "tag", "tags", "author", "wp-admin", "wp-login", "account", "auth",
];
const CRAWL_BLOCKED_EXTENSIONS: &[&str] = &[
    "css", "js", "mjs", "map", "svg", "zip", "gz", "tar", "ico", "woff", "woff2", "ttf",
    "eot", "png", "jpg", "jpeg", "gif", "webp", "bmp", "pdf", "mp3", "mp4", "webm", "mov",
    "avi", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "xml", "json", "rss", "atom", "exe",
    "dmg", "iso",
];
pub(crate) fn is_crawl_candidate_url(url: &reqwest::Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let path = url.path().to_ascii_lowercase();
    for segment in path.split('/').filter(|segment| !segment.is_empty()) {
        if CRAWL_BLOCKED_SEGMENTS.iter().any(|keyword| {
            segment == *keyword
                || segment.starts_with(&format!("{keyword}-"))
                || segment.starts_with(&format!("{keyword}_"))
                || segment.starts_with(&format!("{keyword}."))
        }) {
            return false;
        }
    }
    let last = path.rsplit('/').next().unwrap_or("");
    if let Some((_, ext)) = last.rsplit_once('.') {
        if CRAWL_BLOCKED_EXTENSIONS.contains(&ext) || ext.starts_with("woff") {
            return false;
        }
    }
    true
}
pub(crate) fn filter_crawl_candidate_url(
    base: &reqwest::Url,
    raw: &str,
) -> Option<reqwest::Url> {
    let url = same_host_crawl_url(base, raw)?;
    is_crawl_candidate_url(&url).then_some(url)
}
pub(crate) fn extract_crawl_links(html: &str, base: &reqwest::Url) -> Vec<reqwest::Url> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let doc = scraper::Html::parse_document(html);
    for root in doc.select(web_main_selector()) {
        for anchor in root.select(web_link_selector()) {
            if let Some(href) = anchor.value().attr("href") {
                if let Some(url) = same_host_crawl_url(base, href) {
                    if seen.insert(url.to_string()) {
                        out.push(url);
                    }
                }
            }
        }
    }
    if out.len() < 2 {
        let mut fallback = scraper::Html::parse_document(html);
        let ids = fallback
            .select(web_remove_selector())
            .map(|node| node.id())
            .collect::<Vec<_>>();
        for id in ids {
            if let Some(mut node) = fallback.tree.get_mut(id) {
                node.detach();
            }
        }
        for anchor in fallback.root_element().select(web_link_selector()) {
            if let Some(href) = anchor.value().attr("href") {
                if let Some(url) = same_host_crawl_url(base, href) {
                    if seen.insert(url.to_string()) {
                        out.push(url);
                    }
                }
            }
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
struct PageChunk {
    heading: String,
    text: String,
}
fn markdown_heading_line(line: &str) -> Option<(usize, &str)> {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
        Some((hashes, line[hashes + 1..].trim()))
    } else {
        None
    }
}
fn split_page_blocks(markdown: &str) -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    let mut headings: Vec<(usize, String)> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut fence: Option<char> = None;
    let flush = |headings: &[(usize, String)], current: &mut Vec<&str>, blocks: &mut Vec<(String, String)>| {
        let text = current.join("\n").trim().to_string();
        current.clear();
        if !text.is_empty() {
            let heading = headings
                .iter()
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>()
                .join(" > ");
            blocks.push((heading, text));
        }
    };
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if let Some(ch) = fence {
            current.push(line);
            let closing = trimmed.chars().take_while(|c| *c == ch).count() >= 3
                && trimmed.chars().all(|c| c == ch || c.is_whitespace());
            if closing {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            flush(&headings, &mut current, &mut blocks);
            fence = trimmed.chars().next();
            current.push(line);
            continue;
        }
        if let Some((level, name)) = markdown_heading_line(trimmed) {
            flush(&headings, &mut current, &mut blocks);
            while headings.last().is_some_and(|(l, _)| *l >= level) {
                headings.pop();
            }
            headings.push((level, name.to_string()));
            continue;
        }
        if trimmed.trim().is_empty() {
            flush(&headings, &mut current, &mut blocks);
            continue;
        }
        current.push(line);
    }
    flush(&headings, &mut current, &mut blocks);
    blocks
}
fn tail_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    let slice: String = chars[chars.len() - max_chars..].iter().collect();
    if let Some(position) = slice.find(char::is_whitespace) {
        slice[position..].trim_start().to_string()
    } else {
        slice
    }
}
fn last_chars_within(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    chars[chars.len() - max_chars..].iter().collect()
}
fn cap_representative_chunks(chunks: Vec<PageChunk>) -> Vec<PageChunk> {
    if chunks.len() <= EMBED_MAX_CHUNKS_PER_PAGE {
        return chunks;
    }
    let last = chunks.len() - 1;
    let mut out = Vec::with_capacity(EMBED_MAX_CHUNKS_PER_PAGE);
    for index in 0..EMBED_MAX_CHUNKS_PER_PAGE {
        let source = index * last / (EMBED_MAX_CHUNKS_PER_PAGE - 1);
        out.push(chunks[source].clone());
    }
    out
}
fn split_page_chunks(markdown: &str) -> Vec<PageChunk> {
    let blocks = split_page_blocks(markdown);
    let mut chunks: Vec<PageChunk> = Vec::new();
    let mut current = String::new();
    let mut current_heading = String::new();
    for (heading, text) in blocks {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let needs_heading = !heading.is_empty() && heading != current_heading;
        let prefix = if needs_heading {
            format!("{heading}\n")
        } else {
            String::new()
        };
        let piece = format!("{prefix}{text}");
        if piece.chars().count() <= EMBED_MAX_CHUNK_CHARS {
            if !current.trim().is_empty()
                && current.chars().count() + 2 + piece.chars().count() > EMBED_MAX_CHUNK_CHARS
            {
                chunks.push(PageChunk {
                    heading: current_heading.clone(),
                    text: current.trim().to_string(),
                });
                let overlap = tail_chars(&current, EMBED_CHUNK_OVERLAP_CHARS);
                let available = EMBED_MAX_CHUNK_CHARS.saturating_sub(piece.chars().count() + 1);
                current = last_chars_within(&overlap, available);
                if !current.is_empty() {
                    current.push('\n');
                }
            } else if !current.trim().is_empty() {
                current.push_str("\n\n");
            }
            current.push_str(&piece);
            current_heading = heading;
        } else {
            if !current.trim().is_empty() {
                chunks.push(PageChunk {
                    heading: current_heading.clone(),
                    text: current.trim().to_string(),
                });
                current.clear();
            }
            let heading_prefix = if heading.is_empty() {
                String::new()
            } else {
                format!("{heading}\n")
            };
            let reserve = heading_prefix.chars().count();
            let max_body = EMBED_MAX_CHUNK_CHARS.saturating_sub(reserve).max(800);
            let chars: Vec<char> = text.chars().collect();
            let step = max_body.saturating_sub(EMBED_CHUNK_OVERLAP_CHARS).max(1);
            let mut start = 0usize;
            while start < chars.len() {
                let end = (start + max_body).min(chars.len());
                let body: String = chars[start..end].iter().collect();
                let chunk_text = format!("{heading_prefix}{}", body.trim());
                if !chunk_text.trim().is_empty() {
                    chunks.push(PageChunk {
                        heading: heading.clone(),
                        text: chunk_text,
                    });
                }
                if end >= chars.len() {
                    break;
                }
                start += step;
            }
            current_heading = heading;
        }
    }
    if !current.trim().is_empty() {
        chunks.push(PageChunk {
            heading: current_heading,
            text: current.trim().to_string(),
        });
    }
    cap_representative_chunks(chunks)
}
/// Heading-aware chunks formatted with EmbeddingGemma's document prefix,
/// capped at 12 representative chunks and safely inside the 2,048-token window.
pub(crate) fn embedding_chunk_inputs(page_title: &str, markdown: &str) -> Vec<String> {
    let title = page_title.trim();
    split_page_chunks(markdown)
        .into_iter()
        .map(|chunk| {
            let mut input = format!("title: {title} | text: {}", chunk.text);
            if input.chars().count() > EMBED_MAX_INPUT_CHARS {
                input = input.chars().take(EMBED_MAX_INPUT_CHARS).collect();
            }
            input
        })
        .collect()
}
pub(crate) fn approx_token_count(text: &str) -> usize {
    text.chars().count() / 4 + 16
}
pub(crate) fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;
    for (x, y) in a.iter().zip(b) {
        let x = *x as f64;
        let y = *y as f64;
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    (dot / (norm_a * norm_b).sqrt()) as f32
}
/// `0.6 * max_{s,c} cos(s,c) + 0.4 * mean_top2(s,c)`.
pub(crate) fn semantic_sublink_score(seed: &[Vec<f32>], candidate: &[Vec<f32>]) -> f32 {
    if seed.is_empty() || candidate.is_empty() {
        return 0.0;
    }
    let mut sims: Vec<f32> = Vec::with_capacity(seed.len() * candidate.len());
    for left in seed {
        for right in candidate {
            sims.push(cosine_similarity(left, right));
        }
    }
    sims.sort_by(|a, b| b.total_cmp(a));
    let best = sims[0];
    let top2_mean = if sims.len() == 1 {
        sims[0]
    } else {
        (sims[0] + sims[1]) / 2.0
    };
    0.6 * best + 0.4 * top2_mean
}
pub(crate) fn select_semantic_sublinks(
    seed_embeddings: &[Vec<f32>],
    candidates: Vec<(String, Vec<Vec<f32>>)>,
    max_sublinks: usize,
) -> Vec<(String, f32)> {
    let mut scored: Vec<(String, f32)> = candidates
        .into_iter()
        .map(|(url, embeddings)| (url, semantic_sublink_score(seed_embeddings, &embeddings)))
        .filter(|(_, score)| *score >= SUBLINK_SCORE_THRESHOLD)
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    scored.truncate(max_sublinks);
    scored
}
const CRAWL_STOPWORDS: &[&str] = &[
    "the", "and", "for", "are", "but", "not", "you", "all", "any", "can", "had", "her", "was",
    "one", "our", "out", "his", "has", "how", "its", "may", "new", "now", "old", "see", "two",
    "way", "who", "did", "get", "let", "put", "say", "she", "too", "use", "with", "that", "this",
    "from", "they", "will", "would", "there", "their", "what", "about", "which", "when", "were",
    "been", "have", "into", "more", "also", "than", "them", "then", "some", "such", "only",
    "over", "very", "just", "your", "youre", "here", "each", "most", "other", "these", "those",
];
fn crawl_tokenize(text: &str) -> Vec<String> {
    let without_urls = bare_url_regex().replace_all(text, " ");
    let with_labels = markdown_link_regex().replace_all(&without_urls, "$1");
    let mut tokens = Vec::new();
    for raw in with_labels.split(|c: char| !c.is_alphanumeric()) {
        if raw.is_empty() {
            continue;
        }
        let lower = raw.to_lowercase();
        if lower.chars().count() >= 2 && !CRAWL_STOPWORDS.contains(&lower.as_str()) {
            tokens.push(lower);
        }
    }
    tokens
}
fn crawl_tfidf_vector(tokens: &[String], idf: &HashMap<String, f32>) -> HashMap<String, f32> {
    let mut counts: HashMap<String, f32> = HashMap::new();
    for token in tokens {
        *counts.entry(token.clone()).or_insert(0.0) += 1.0;
    }
    let total = tokens.len().max(1) as f32;
    let mut vector: HashMap<String, f32> = counts
        .into_iter()
        .map(|(token, count)| {
            let weight = (count / total) * idf.get(&token).copied().unwrap_or(1.0);
            (token, weight)
        })
        .collect();
    let norm = vector.values().map(|value| value * value).sum::<f32>().sqrt();
    if norm > f32::EPSILON {
        for value in vector.values_mut() {
            *value /= norm;
        }
    }
    vector
}
pub(crate) fn tfidf_similarities(seed: &str, candidates: &[&str]) -> Vec<f32> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut docs: Vec<Vec<String>> = Vec::with_capacity(candidates.len() + 1);
    docs.push(crawl_tokenize(seed));
    for candidate in candidates {
        docs.push(crawl_tokenize(candidate));
    }
    let n = docs.len() as f32;
    let mut df: HashMap<String, usize> = HashMap::new();
    for doc in &docs {
        let unique: HashSet<&String> = doc.iter().collect();
        for token in unique {
            *df.entry(token.clone()).or_insert(0) += 1;
        }
    }
    let idf: HashMap<String, f32> = df
        .into_iter()
        .map(|(token, count)| {
            let value = ((1.0 + n) / (1.0 + count as f32)).ln() + 1.0;
            (token, value)
        })
        .collect();
    let seed_vector = crawl_tfidf_vector(&docs[0], &idf);
    docs.iter()
        .skip(1)
        .map(|doc| {
            let vector = crawl_tfidf_vector(doc, &idf);
            let (small, large) = if seed_vector.len() <= vector.len() {
                (&seed_vector, &vector)
            } else {
                (&vector, &seed_vector)
            };
            small
                .iter()
                .filter_map(|(token, weight)| large.get(token).map(|other| weight * other))
                .sum::<f32>()
                .clamp(0.0, 1.0)
        })
        .collect()
}

#[derive(Clone, Debug)]
struct CrawledPage {
    url: String,
    title: String,
    markdown: String,
    score: f32,
}
fn web_crawl_client(host: Option<String>) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(CRAWL_PAGE_TIMEOUT_SECS))
        .user_agent("Prism/1.0")
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 10 {
                return attempt.error("Too many redirects");
            }
            if host
                .as_ref()
                .is_some_and(|expected| attempt.url().host_str() != Some(expected))
            {
                return attempt.error("Cross-host crawl redirect");
            }
            if !matches!(attempt.url().scheme(), "http" | "https") {
                return attempt.error("Non-web redirect");
            }
            attempt.follow()
        }))
        .build()
        .map_err(|error| format!("NETWORK_ERROR: {error}"))
}
fn fetch_web_html(client: &reqwest::blocking::Client, url: &str) -> Result<String, String> {
    let response = client
        .get(url)
        .send()
        .and_then(|response| response.error_for_status())
        .map_err(|error| format!("NETWORK_ERROR: {error}"))?;
    if response.content_length().is_some_and(|length| length > CRAWL_HTML_CAP) {
        return Err("LIMIT: Webpage exceeds the download limit".into());
    }
    let mut bytes = Vec::new();
    response
        .take(CRAWL_HTML_CAP + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("NETWORK_ERROR: {error}"))?;
    if bytes.len() as u64 > CRAWL_HTML_CAP {
        return Err("LIMIT: Webpage exceeds the download limit".into());
    }
    String::from_utf8(bytes).map_err(|error| format!("INVALID_INPUT: Unsupported webpage encoding: {error}"))
}
fn authorize_web_crawl(app: &tauri::AppHandle, sources: &[String]) -> Result<(), String> {
    super::models::authorize(
        app,
        "Web document crawler",
        "EXTRACT",
        &serde_json::json!({"sources": sources, "method": "web-crawl"}).to_string(),
        false,
        false,
    )
}
fn is_youtube_url(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        let host = host.to_ascii_lowercase();
        host == "youtu.be" || host == "youtube.com" || host.ends_with(".youtube.com")
    })
}
fn is_web_page_url(raw: &str) -> bool {
    reqwest::Url::parse(raw.trim())
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && !is_youtube_url(&url))
}
fn web_page_document(
    page: &CrawledPage,
    locator: &str,
    settings: &str,
    warnings: &[String],
    title_override: Option<String>,
) -> PrismDocument {
    let mut fragments = Vec::new();
    fragments.push(Fragment {
        markdown: page.markdown.clone(),
        location: Some(model::Location {
            url: Some(page.url.clone()),
            ..Default::default()
        }),
    });
    let title = title_override
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| page.title.clone());
    let mut document = PrismDocument::new(
        title,
        Source {
            locator: locator.to_string(),
            content_hash: model::hash(page.markdown.as_bytes()),
            kind: "url".into(),
            fingerprint_kind: "extracted_snapshot".into(),
        },
        "Prism Web Crawler".into(),
        env!("CARGO_PKG_VERSION").into(),
        settings.to_string(),
        fragments,
    );
    document.warnings.extend(warnings.iter().cloned());
    document.warnings.push(
        "This revision fingerprints the extracted web snapshot. Refresh fetches the source again with privacy authorization.".into(),
    );
    document.warnings.sort();
    document.warnings.dedup();
    document
}
/// Builds the single review document for a `sublinks` import: seed content
/// first, accepted sub-pages appended as headed sections with URL provenance.
fn combined_web_crawl_document(
    pages: &[CrawledPage],
    locator: &str,
    settings: &str,
    warnings: &[String],
) -> PrismDocument {
    let seed = &pages[0];
    let mut fragments = Vec::new();
    for (index, page) in pages.iter().enumerate() {
        let markdown = if index == 0 {
            page.markdown.clone()
        } else {
            format!("## {}\n\nURL: {}\n\n{}", page.title, page.url, page.markdown)
        };
        fragments.push(Fragment {
            markdown,
            location: Some(model::Location {
                url: Some(page.url.clone()),
                ..Default::default()
            }),
        });
    }
    let combined_hash = model::hash(
        pages
            .iter()
            .map(|page| page.markdown.as_str())
            .collect::<Vec<_>>()
            .join("\n\n---\n\n")
            .as_bytes(),
    );
    let mut document = PrismDocument::new(
        seed.title.clone(),
        Source {
            locator: locator.to_string(),
            content_hash: combined_hash,
            kind: "url".into(),
            fingerprint_kind: "extracted_snapshot".into(),
        },
        "Prism Web Crawler".into(),
        env!("CARGO_PKG_VERSION").into(),
        settings.to_string(),
        fragments,
    );
    document.warnings.extend(warnings.iter().cloned());
    document.warnings.push(
        "This revision fingerprints the extracted web snapshot. Refresh fetches the source again with privacy authorization.".into(),
    );
    document.warnings.sort();
    document.warnings.dedup();
    document
}
fn gemma_scoring_ready(app: &tauri::AppHandle) -> bool {
    matches!(
        crate::structure::gemma::availability(app),
        Ok(availability) if availability.state == "ready"
    )
}
/// Crawls one webpage URL. `Single` returns only the seed page; `Sublinks`
/// discovers same-host candidates, applies the minimum-content/link-list gate,
/// and ranks them with chunked EmbeddingGemma scoring (TF-IDF fallback).
fn crawl_web_pages(
    app: &tauri::AppHandle,
    seed_url: &str,
    scope: WebCrawlScope,
    max_sublinks: usize,
) -> Result<(Vec<CrawledPage>, Vec<String>), String> {
    let seed = reqwest::Url::parse(seed_url.trim())
        .map_err(|error| format!("INVALID_INPUT: Invalid URL: {error}"))?;
    if !matches!(seed.scheme(), "http" | "https") {
        return Err("INVALID_INPUT: Only http and https URLs can be crawled".into());
    }
    let client = web_crawl_client(seed.host_str().map(str::to_owned))?;
    let seed_html = fetch_web_html(&client, seed.as_str())?;
    let (seed_title, seed_markdown) = clean_web_page_parts(&seed_html);
    if seed_markdown.trim().is_empty() {
        return Err("QUALITY: Insufficient webpage content".into());
    }
    let seed_page = CrawledPage {
        url: seed_url.trim().to_string(),
        title: seed_title,
        markdown: seed_markdown,
        score: 1.0,
    };
    let mut warnings = Vec::new();
    if !scope.wants_sublinks() {
        return Ok((vec![seed_page], warnings));
    }
    let max_sublinks = max_sublinks.clamp(1, MAX_SUBLINKS_CAP);
    let seed_canonical = strip_tracking_params(seed.clone());
    let mut seen = HashSet::new();
    let mut candidate_urls = Vec::new();
    for link in extract_crawl_links(&seed_html, &seed) {
        if link == seed_canonical || !is_crawl_candidate_url(&link) {
            continue;
        }
        if seen.insert(link.to_string()) {
            candidate_urls.push(link);
        }
    }
    let fetch_cap = max_sublinks
        .saturating_mul(3)
        .min(CRAWL_MAX_FETCH_CANDIDATES);
    candidate_urls.truncate(fetch_cap);
    let mut candidates: Vec<CrawledPage> = Vec::new();
    for batch in candidate_urls.chunks(CRAWL_FETCH_WORKERS) {
        let results: Vec<(usize, Result<(String, String), String>)> = std::thread::scope(|threads| {
            let handles: Vec<_> = batch
                .iter()
                .enumerate()
                .map(|(index, url)| {
                    let client = client.clone();
                    let url = url.clone();
                    threads.spawn(move || {
                        let result = fetch_web_html(&client, url.as_str())
                            .map(|html| clean_web_page_parts(&html));
                        (index, result)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| match handle.join() {
                    Ok(done) => done,
                    Err(_) => (usize::MAX, Err("Crawl worker panicked".to_string())),
                })
                .collect()
        });
        let mut ordered = results;
        ordered.sort_by_key(|(index, _)| *index);
        for (index, result) in ordered {
            let Some(url) = batch.get(index) else {
                continue;
            };
            if let Ok((title, markdown)) = result {
                if is_meaningful_crawl_page(&markdown) {
                    candidates.push(CrawledPage {
                        url: url.to_string(),
                        title,
                        markdown,
                        score: 0.0,
                    });
                }
            }
        }
    }
    if candidates.is_empty() {
        return Ok((vec![seed_page], warnings));
    }
    let mut ranked: Vec<CrawledPage> = Vec::new();
    let mut semantic_used = false;
    if gemma_scoring_ready(app) {
        let seed_inputs = embedding_chunk_inputs(&seed_page.title, &seed_page.markdown);
        let candidate_inputs: Vec<Vec<String>> = candidates
            .iter()
            .map(|page| embedding_chunk_inputs(&page.title, &page.markdown))
            .collect();
        let mut all_inputs = seed_inputs.clone();
        for inputs in &candidate_inputs {
            all_inputs.extend(inputs.iter().cloned());
        }
        let embedded = (|| -> Result<Vec<Vec<f32>>, String> {
            if seed_inputs.is_empty() || all_inputs.is_empty() {
                return Err("No embedding chunks".into());
            }
            let embedder = crate::structure::gemma::load(app)?;
            let vectors = embedder.embed_prefixed(&all_inputs)?;
            if vectors.len() != all_inputs.len() {
                return Err("Embedding count mismatch".into());
            }
            Ok(vectors)
        })();
        if let Ok(vectors) = embedded {
            semantic_used = true;
            let seed_embeddings = vectors[..seed_inputs.len()].to_vec();
            let mut offset = seed_inputs.len();
            let mut scored_candidates = Vec::new();
            for (page, inputs) in candidates.iter().zip(candidate_inputs) {
                let end = offset + inputs.len();
                let embeddings = vectors[offset..end].to_vec();
                offset = end;
                scored_candidates.push((page.clone(), embeddings));
            }
            let scored = select_semantic_sublinks(
                &seed_embeddings,
                scored_candidates
                    .iter()
                    .map(|(page, embeddings)| (page.url.clone(), embeddings.clone()))
                    .collect(),
                max_sublinks,
            );
            let mut by_url: HashMap<String, CrawledPage> = scored_candidates
                .into_iter()
                .map(|(page, _)| (page.url.clone(), page))
                .collect();
            for (url, score) in scored {
                if let Some(mut page) = by_url.remove(&url) {
                    page.score = score;
                    ranked.push(page);
                }
            }
        }
    }
    if !semantic_used {
        warnings.push(SUBLINK_FALLBACK_WARNING.to_string());
        let seed_text = format!("{}\n{}", seed_page.title, seed_page.markdown);
        let texts: Vec<&str> = candidates
            .iter()
            .map(|page| page.markdown.as_str())
            .collect();
        let scores = tfidf_similarities(&seed_text, &texts);
        let mut scored: Vec<(CrawledPage, f32)> = candidates
            .into_iter()
            .zip(scores)
            .filter(|(_, score)| *score >= SUBLINK_TFIDF_THRESHOLD)
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.url.cmp(&b.0.url)));
        scored.truncate(max_sublinks);
        for (mut page, score) in scored {
            page.score = score;
            ranked.push(page);
        }
    }
    let mut pages = vec![seed_page];
    pages.extend(ranked);
    Ok((pages, warnings))
}

/// App-side same-host sub-link discovery/ranking entry point: seed page first,
/// accepted sub-pages sorted by chunked EmbeddingGemma score (or TF-IDF).
fn discover_meaningful_sublinks(
    app: &tauri::AppHandle,
    seed_url: &str,
    max_sublinks: usize,
) -> Result<(Vec<CrawledPage>, Vec<String>), String> {
    crawl_web_pages(app, seed_url, WebCrawlScope::Sublinks, max_sublinks)
}

fn runtime_signature(app: &tauri::AppHandle) -> String {
    let script = crate::resolve_resource_file(app, "Extractor Final/master_extractor.py");
    let config = crate::config::load_runtime_config(app).unwrap_or_default();
    let manifest = crate::resolve_resource_file(app, "ingest-runtime/manifest.json");
    #[cfg(feature = "ingest-rust")]
    let worker = crate::native_ingest::executable(app)
        .and_then(|p| file_hash(&p).ok())
        .unwrap_or_default();
    #[cfg(not(feature = "ingest-rust"))]
    let worker = String::new();
    model::hash(
        format!(
            "{:?}:{}:{}:{}:{}",
            config.ingestion_engine,
            file_hash(&script).unwrap_or_default(),
            file_hash(&manifest).unwrap_or_default(),
            env!("CARGO_PKG_VERSION"),
            worker
        )
        .as_bytes(),
    )
}
#[tauri::command]
pub async fn prepare_document_import(
    app: tauri::AppHandle,
    window: tauri::Window,
    request: PrepareRequest,
) -> Result<ImportSummary, String> {
    let s = super::current(&app)?;
    let c = crate::db::init_db(&app)?;
    destination(&s,&request.folder,"import.md")?;
    if !s.root.join(&request.folder).is_dir(){return Err(conflict("Destination folder is unavailable; choose another folder"));}
    let (locator, legacy_ocr) = if request.kind == "file" {
        match request.value.rsplit_once('|') {
            Some((path, suffix)) if OcrMode::parse(suffix).is_some() => (
                path.to_string(),
                OcrMode::parse(suffix),
            ),
            _ => (request.value.clone(), None),
        }
    } else {
        (request.value.clone(), None)
    };
    let ocr_mode = legacy_ocr.unwrap_or(request.ocr_mode);
    if !["file", "url"].contains(&request.kind.as_str()) {
        return Err("Unsupported source kind".into());
    }
    let crawl_scope = parse_web_crawl_scope(request.web_crawl_scope.as_deref())?;
    let max_sublinks = effective_max_sublinks(request.max_sublinks);
    let settings = model::hash(
        serde_json::to_vec(&(
            request.kind.as_str(),
            request.method.as_str(),
            request.value.strip_prefix(&locator).unwrap_or(""),
            ocr_mode.canonical(),
            request.video_visual_analysis.canonical(),
            crawl_scope.canonical(),
            max_sublinks,
        ))
        .map_err(err)?
        .as_slice(),
    );
    let runtime = runtime_signature(&app);
    let source_hash = if request.kind == "file" {
        file_hash(Path::new(&locator))?
    } else {
        String::new()
    };
    let cached = if let Some(revision) = &request.saved_revision {
        let d = load_document(&c, &s, revision)?;
        if d.source.locator != locator {
            return Err(conflict("Saved revision belongs to another source"));
        }
        Some(d)
    } else if request.kind == "file" {
        let revision:Option<String>=c.query_row("SELECT revision FROM document_revisions WHERE vault_id=?1 AND document_id=?2 AND source_hash=?3 AND settings=?4 AND runtime=?5 ORDER BY last_used DESC LIMIT 1",params![s.vault_id,model::hash(locator.as_bytes()),source_hash,settings,runtime],|r|r.get(0)).optional().map_err(err)?;
        revision.and_then(|r| load_document(&c, &s, &r).ok())
    } else {
        None
    };
    let documents = if let Some(doc) = cached {
        vec![doc]
    } else if request.kind == "url"
        && crawl_scope.wants_sublinks()
        && is_web_page_url(&locator)
    {
        authorize_web_crawl(&app, std::slice::from_ref(&locator))?;
        let crawl_app = app.clone();
        let crawl_url = locator.clone();
        let (pages, warnings) = tauri::async_runtime::spawn_blocking(move || {
            discover_meaningful_sublinks(&crawl_app, &crawl_url, max_sublinks)
        })
        .await
        .map_err(err)??;
        if super::current(&app)?.generation != s.generation {
            return Err(conflict("Vault changed during extraction"));
        }
        vec![combined_web_crawl_document(
            &pages,
            &locator,
            &settings,
            &warnings,
        )]
    } else {
        let stage = tempfile::Builder::new()
            .prefix("extract-")
            .tempdir_in(private_dir(&s, "staging")?)
            .map_err(err)?;
        let _logs = ExtractionLogs {
            stage: stage.path().into(),
            scope: s.clone(),
        };
        let ext = Path::new(&locator)
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        if request.kind == "file" && matches!(ext.as_str(), "md" | "markdown" | "txt") {
            let bytes = limited_read(Path::new(&locator))?;
            let text = String::from_utf8(bytes).map_err(err)?;
            operations::atomic_write(&stage.path().join("source.md"), text.as_bytes(), true)?;
        } else {
            // Run against a verified immutable snapshot, so an edit during cloud consent
            // cannot substitute new file contents into an approved request.
            let execution_value = if request.kind == "file" {
                let input_dir = stage.path().join("input");
                std::fs::create_dir(&input_dir).map_err(err)?;
                let input = input_dir.join(
                    Path::new(&locator)
                        .file_name()
                        .ok_or("Source filename missing")?,
                );
                std::fs::copy(&locator, &input).map_err(err)?;
                if file_hash(&input)? != source_hash {
                    return Err(conflict("Source changed while staging"));
                }
                format!(
                    "{}|{}",
                    input.to_string_lossy(),
                    ocr_mode.canonical()
                )
            } else {
                request.value.clone()
            };
            crate::extract_to_stage_async(
                app.clone(),
                window.clone(),
                stage.path().to_string_lossy().into(),
                request.kind.clone(),
                execution_value,
                request.method.clone(),
                ocr_mode,
                request.video_visual_analysis,
                crawl_scope.canonical().to_string(),
                max_sublinks,
            )
            .await?;
        }
        if super::current(&app)?.generation != s.generation {
            return Err(conflict("Vault changed during extraction"));
        }
        if request.kind == "file" && file_hash(Path::new(&locator))? != source_hash {
            return Err(conflict("Source changed during extraction"));
        }
        let mut docs = vec![];
        for entry in walkdir::WalkDir::new(stage.path())
            .max_depth(1)
            .follow_links(false)
            .sort_by_file_name()
        {
            let entry = entry.map_err(err)?;
            if entry.file_type().is_symlink() {
                return Err(conflict("Extractor emitted a symlink"));
            }
            if !entry.file_type().is_file() || !entry.path().extension().is_some_and(|e| e == "md")
            {
                continue;
            }
            let markdown = String::from_utf8(limited_read(entry.path())?).map_err(err)?;
            let sidecar = entry.path().with_file_name(format!(
                "{}.prism.json",
                entry.file_name().to_string_lossy()
            ));
            let native = if sidecar.is_file() {
                let d: PrismDocument =
                    serde_json::from_slice(&limited_read(&sidecar)?).map_err(err)?;
                d.validate()?;
                Some(d)
            } else {
                None
            };
            let title = if entry.file_name() == "source.md" {
                Path::new(&locator)
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            } else {
                entry
                    .path()
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            };
            let fragments = if let Some(d) = &native {
                d.blocks
                    .iter()
                    .map(|b| Fragment {
                        markdown: b.markdown.clone(),
                        location: b.location.clone(),
                    })
                    .collect()
            } else {
                vec![Fragment {
                    markdown: markdown.clone(),
                    location: None,
                }]
            };
            let mut d = PrismDocument::new(
                title,
                Source {
                    locator: locator.clone(),
                    content_hash: if request.kind == "file" {
                        source_hash.clone()
                    } else {
                        model::hash(markdown.as_bytes())
                    },
                    kind: if matches!(ext.as_str(), "md" | "markdown") {
                        "markdown"
                    } else {
                        request.kind.as_str()
                    }
                    .into(),
                    fingerprint_kind: if request.kind == "file" {
                        "bytes"
                    } else {
                        "extracted_snapshot"
                    }
                    .into(),
                },
                native
                    .as_ref()
                    .map(|d| d.extractor.clone())
                    .unwrap_or_else(|| {
                        if entry.file_name() == "source.md" {
                            "Prism text"
                        } else {
                            "Python fallback"
                        }
                        .into()
                    }),
                runtime.clone(),
                settings.clone(),
                fragments,
            );
            if let Some(native) = &native {
                d.warnings.extend(native.warnings.clone());
            }
            if native.is_none() && entry.file_name() != "source.md" {
                d.warnings.push(
                    "Fallback supplied Markdown without verified original-source locations.".into(),
                );
            }
            if request.kind == "url" {
                d.warnings.push("This revision fingerprints the extracted web snapshot. Refresh fetches the source again with privacy authorization.".into());
            }
            docs.push(d);
        }
        if docs.is_empty() {
            return Err("Extraction produced no Markdown documents".into());
        }
        docs
    };
    // Each extractor source is reviewed as one document, preserving multiple fallback outputs in order.
    let mut doc = documents[0].clone();
    if documents.len() > 1 {
        let fragments = documents
            .iter()
            .flat_map(|d| {
                d.blocks.iter().map(|b| Fragment {
                    markdown: b.markdown.clone(),
                    location: b.location.clone(),
                })
            })
            .collect();
        if doc.source.fingerprint_kind != "bytes" {
            doc.source.content_hash = model::hash(
                documents
                    .iter()
                    .map(|d| d.source.content_hash.as_str())
                    .collect::<Vec<_>>()
                    .join(":")
                    .as_bytes(),
            );
        }
        doc = PrismDocument::new(
            doc.title,
            doc.source,
            doc.extractor,
            doc.extractor_version,
            doc.settings_fingerprint,
            fragments,
        );
        doc.warnings.push(
            "Extractor emitted multiple files; combined for a single reviewed import.".into(),
        );
    }
    let folder = request.folder.clone();
    let s_locked = s.clone();
    let app_locked = app.clone();
    let runtime_locked = runtime.clone();
    let import_summary = tauri::async_runtime::spawn_blocking(move || -> Result<ImportSummary, String> {
        let _guard = operations::lock_writable(&c)?;
        if super::current(&app_locked)?.generation != s_locked.generation {
            return Err(conflict("Vault changed"));
        }
        store_document(&c, &s_locked, &doc, &runtime_locked)?;
        let id = uuid::Uuid::new_v4().to_string();
        let mut plan = Plan {
            id: id.clone(),
            revision: doc.revision.clone(),
            document_id: doc.id.clone(),
            generation: s_locked.generation.clone(),
            token: String::new(),
            options: ImportOptions {
                require_existing_folder: true,
                name: doc.title.clone(),
                folder,
                split_level: None,
                keep_source: false,
                separate_copy: false,
                excluded_outputs: vec![],
            },
            outputs: vec![],
            retained: vec![],
            source_copy: None,
            batch_id: None,
            batch_label: None,
            batch_index: None,
        };
        regenerate(&c, &s_locked, &mut plan, &doc)?;
        let tx = c.unchecked_transaction().map_err(err)?;
        tx.execute("INSERT INTO document_imports(id,vault_id,job_id,state,payload) VALUES(?1,?2,?1,'review',?3)",params![id,s_locked.vault_id,serde_json::to_string(&plan).map_err(err)?]).map_err(err)?;
        tx.execute("INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,progress,payload) VALUES(?1,?2,'DOCUMENT_IMPORT',?1,10,'waiting_for_approval',0.8,?3)",params![id,s_locked.vault_id,serde_json::json!({"importId":id}).to_string()]).map_err(err)?;
        tx.commit().map_err(err)?;
        evict(&c, &s_locked)?;
        super::emit(&app_locked, &c, &s_locked.vault_id, "document_review_required", &id)?;
        Ok(summary(&plan, "review", &s_locked))
    })
    .await
    .map_err(err)??;
    let _ = app.emit(
        "ingestion-progress",
        "Extraction ready - review before importing notes.",
    );
    Ok(import_summary)
}
const BATCH_MAX_FILES: usize = 200;
const BATCH_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const BATCH_EXTENSIONS: &[&str] = &[
    "pdf", "docx", "pptx", "xlsx", "mp3", "wav", "m4a", "flac", "aac", "ogg", "mp4", "mov",
    "mkv", "avi", "webm", "png", "jpg", "jpeg", "webp", "html", "md", "markdown", "txt",
];

fn batch_extension_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| BATCH_EXTENSIONS.iter().any(|known| known.eq_ignore_ascii_case(ext)))
        .unwrap_or(false)
}

fn batch_component(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|ch| match ch {
            '\\' | '/' | '*' | '?' | ':' | '"' | '<' | '>' | '|' => ' ',
            _ => ch,
        })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = cleaned.trim().trim_end_matches('.').trim();
    if cleaned.is_empty() {
        "document".into()
    } else {
        cleaned.chars().take(80).collect()
    }
}

fn batch_relative_allowed(relative: &Path) -> bool {
    relative.components().all(|component| match component {
        std::path::Component::Normal(value) => {
            let name = value.to_string_lossy();
            let lower = name.to_ascii_lowercase();
            !name.starts_with('.')
                && !name.starts_with("~$")
                && lower != "thumbs.db"
                && lower != "desktop.ini"
                && lower != "legacy-runtime"
                && lower != "diagnostics"
        }
        _ => true,
    })
}

struct BatchSource {
    path: PathBuf,
    /// Relative folder below the destination base (mirrored source folder).
    suffix: String,
}

fn add_batch_source(
    path: PathBuf,
    suffix: String,
    sources: &mut Vec<BatchSource>,
    skipped: &mut Vec<BatchFailure>,
    seen: &mut HashSet<PathBuf>,
    total_bytes: &mut u64,
) -> Result<(), String> {
    if !path.is_file() {
        skipped.push(BatchFailure {
            source: path.to_string_lossy().into(),
            error: "Not a readable file".into(),
        });
        return Ok(());
    }
    let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    if !seen.insert(canonical) {
        return Ok(());
    }
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) => {
            skipped.push(BatchFailure {
                source: path.to_string_lossy().into(),
                error: error.to_string(),
            });
            return Ok(());
        }
    };
    if sources.len() >= BATCH_MAX_FILES {
        return Err(format!(
            "This batch contains more than {BATCH_MAX_FILES} supported files. Split it into smaller batches."
        ));
    }
    if total_bytes.saturating_add(metadata.len()) > BATCH_MAX_BYTES {
        return Err(
            "This batch is larger than 4 GB. Split it into smaller batches.".into(),
        );
    }
    *total_bytes += metadata.len();
    sources.push(BatchSource { path, suffix });
    Ok(())
}

fn expand_batch_sources(
    request: &BatchPrepareRequest,
) -> Result<(Vec<BatchSource>, Vec<BatchFailure>), String> {
    let mut sources = Vec::new();
    let mut skipped = Vec::new();
    let mut seen = HashSet::new();
    let mut total_bytes = 0u64;

    for file in &request.files {
        add_batch_source(
            PathBuf::from(file),
            String::new(),
            &mut sources,
            &mut skipped,
            &mut seen,
            &mut total_bytes,
        )?;
    }

    let mut root_labels = HashMap::<String, usize>::new();
    let mut seen_roots = HashSet::new();
    for folder in &request.folders {
        let root = PathBuf::from(folder);
        if !root.is_dir() {
            skipped.push(BatchFailure {
                source: folder.clone(),
                error: "Folder does not exist".into(),
            });
            continue;
        }
        let canonical_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        if !seen_roots.insert(canonical_root) {
            continue;
        }
        let base_label = root
            .file_name()
            .and_then(|name| name.to_str())
            .map(batch_component)
            .unwrap_or_else(|| "Folder".into());
        let count = root_labels.entry(base_label.to_lowercase()).or_insert(0);
        *count += 1;
        let label = if *count == 1 {
            base_label
        } else {
            format!("{base_label} ({count})")
        };

        let walker = if request.include_subfolders {
            walkdir::WalkDir::new(&root)
        } else {
            walkdir::WalkDir::new(&root).max_depth(1)
        };
        for entry in walker.follow_links(false).sort_by_file_name() {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    skipped.push(BatchFailure {
                        source: folder.clone(),
                        error: error.to_string(),
                    });
                    continue;
                }
            };
            if entry.path() == root
                || !entry.file_type().is_file()
                || entry.file_type().is_symlink()
            {
                continue;
            }
            let Ok(relative) = entry.path().strip_prefix(&root) else {
                continue;
            };
            if !batch_relative_allowed(relative) || !batch_extension_supported(entry.path()) {
                continue;
            }
            let parent = relative
                .parent()
                .map(|path| {
                    path.components()
                        .filter_map(|component| match component {
                            std::path::Component::Normal(value) => {
                                Some(batch_component(&value.to_string_lossy()))
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let mut parts = vec![label.clone()];
            parts.extend(parent);
            add_batch_source(
                entry.path().to_path_buf(),
                parts.join("/"),
                &mut sources,
                &mut skipped,
                &mut seen,
                &mut total_bytes,
            )?;
        }
    }

    sources.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((sources, skipped))
}

struct PreparedBatchSource {
    index: usize,
    path: PathBuf,
    /// Original source string (local path or URL) surfaced to the review UI.
    source: String,
    title: String,
    source_hash: String,
    plan_folder: String,
    plan_name: String,
    staged_stem: String,
    text_direct: bool,
    was_cached: bool,
    is_url: bool,
    document: Option<PrismDocument>,
}

fn batch_join(base: &str, suffix: &str) -> String {
    let base = base.trim_matches('/').replace('\\', "/");
    let suffix = suffix.trim_matches('/').replace('\\', "/");
    match (base.is_empty(), suffix.is_empty()) {
        (true, true) => String::new(),
        (true, false) => suffix,
        (false, true) => base,
        (false, false) => format!("{base}/{suffix}"),
    }
}

fn cached_revision(
    c: &Connection,
    s: &Scope,
    locator: &Path,
    source_hash: &str,
    settings: &str,
    runtime: &str,
) -> Option<String> {
    c.query_row(
        "SELECT revision FROM document_revisions WHERE vault_id=?1 AND document_id=?2 AND source_hash=?3 AND settings=?4 AND runtime=?5 ORDER BY last_used DESC LIMIT 1",
        params![
            s.vault_id,
            model::hash(locator.to_string_lossy().as_bytes()),
            source_hash,
            settings,
            runtime
        ],
        |row| row.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

fn batch_document(
    source: &PreparedBatchSource,
    mut markdown: String,
    settings: &str,
    native: Option<&PrismDocument>,
) -> PrismDocument {
    if !source.text_direct {
        // The extractor names files after the indexed staging copy. Replace
        // those internal names so the reviewed note carries the real source.
        let extension = source
            .path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        let staged_name = format!("{}.{}", source.staged_stem, extension);
        if let Some(original_name) = source.path.file_name().and_then(|name| name.to_str()) {
            markdown = markdown.replace(&staged_name, original_name);
        }
        markdown = markdown.replace(&source.staged_stem, &source.title);
    }
    if let Some(native) = native {
        let mut document = PrismDocument::new(
            source.title.clone(),
            Source {
                locator: source.path.to_string_lossy().into(),
                content_hash: source.source_hash.clone(),
                kind: "file".into(),
                fingerprint_kind: "bytes".into(),
            },
            if native.extractor.trim().is_empty() {
                "Prism Documents".into()
            } else {
                native.extractor.clone()
            },
            env!("CARGO_PKG_VERSION").into(),
            settings.into(),
            native
                .blocks
                .iter()
                .map(|block| Fragment {
                    markdown: if block.markdown.trim().is_empty() {
                        markdown.clone()
                    } else {
                        block.markdown.clone()
                    },
                    location: block.location.clone(),
                })
                .collect(),
        );
        document.warnings.extend(native.warnings.iter().cloned());
        document.warnings.sort();
        document.warnings.dedup();
        return document;
    }
    let extractor = if source.text_direct {
        "Prism text"
    } else {
        "Python fallback"
    };
    let mut document = PrismDocument::new(
        source.title.clone(),
        Source {
            locator: source.path.to_string_lossy().into(),
            content_hash: source.source_hash.clone(),
            kind: "file".into(),
            fingerprint_kind: "bytes".into(),
        },
        extractor.into(),
        env!("CARGO_PKG_VERSION").into(),
        settings.into(),
        vec![Fragment {
            markdown,
            location: None,
        }],
    );
    if !source.text_direct {
        document.warnings.push(
            "Fallback supplied Markdown without verified original-source locations.".into(),
        );
    }
    document
}

fn web_page_display_title(url: &reqwest::Url, title: &str) -> String {
    let title = title.trim();
    if !title.is_empty() && !title.eq_ignore_ascii_case("web page") {
        return title.to_string();
    }
    url.path_segments()
        .and_then(|mut segments| {
            segments
                .next_back()
                .map(str::trim)
                .filter(|segment| !segment.is_empty())
                .map(|segment| segment.trim_end_matches(".html").trim_end_matches(".htm"))
                .map(|segment| segment.replace(['-', '_'], " "))
        })
        .or_else(|| url.host_str().map(str::to_string))
        .map(|value| collapse_whitespace(&value))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Web Page".into())
}

/// Extracts a URL that needs the external engine (YouTube / yt-dlp / Whisper)
/// into a staged review document inside the batch's private staging area.
fn extract_url_document_via_engine(
    app: &tauri::AppHandle,
    window: &tauri::Window,
    scope: &Scope,
    url: &str,
    method: &str,
    ocr_mode: OcrMode,
    video_visual_analysis: VideoVisualMode,
    settings: &str,
    job: &super::jobs::JobContext,
) -> Result<PrismDocument, String> {
    let stage = tempfile::Builder::new()
        .prefix("batch-url-")
        .tempdir_in(private_dir(scope, "staging")?)
        .map_err(err)?;
    let values = vec![url.to_string()];
    let authorization = serde_json::json!({"source": url, "method": method});
    let run = crate::run_extraction_engine(
        app,
        window,
        crate::ExtractionEngineRequest {
            vault_path: stage.path().to_string_lossy().as_ref(),
            kind: "url",
            native_values: &values,
            authorization_values: &values,
            manifest: None,
            yt_method: method,
            ocr_mode,
            video_visual_analysis,
            web_crawl_scope: "single",
            max_sublinks: DEFAULT_MAX_SUBLINKS,
            authorization,
            vision_config: None,
        },
        job,
    )?;
    if !run.success {
        let detail = run.stderr_tail.lines().last().unwrap_or("").trim();
        return Err(if detail.is_empty() {
            "Extraction failed. Check logs for details.".into()
        } else {
            format!("Extraction failed. {detail}")
        });
    }
    let mut docs = Vec::new();
    for entry in walkdir::WalkDir::new(stage.path())
        .max_depth(1)
        .follow_links(false)
        .sort_by_file_name()
    {
        let entry = entry.map_err(err)?;
        if entry.file_type().is_symlink() {
            return Err(conflict("Extractor emitted a symlink"));
        }
        if !entry.file_type().is_file() || entry.path().extension().map_or(true, |e| e != "md") {
            continue;
        }
        let markdown = String::from_utf8(limited_read(entry.path())?).map_err(err)?;
        let sidecar = entry.path().with_file_name(format!(
            "{}.prism.json",
            entry.file_name().to_string_lossy()
        ));
        let native = if sidecar.is_file() {
            limited_read(&sidecar)
                .ok()
                .and_then(|raw| serde_json::from_slice::<PrismDocument>(&raw).ok())
                .filter(|document| document.validate().is_ok())
        } else {
            None
        };
        let title = native
            .as_ref()
            .map(|document| document.title.clone())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| {
                entry
                    .path()
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
        let fragments = native
            .as_ref()
            .map(|document| {
                document
                    .blocks
                    .iter()
                    .map(|block| Fragment {
                        markdown: block.markdown.clone(),
                        location: block.location.clone(),
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| {
                vec![Fragment {
                    markdown: markdown.clone(),
                    location: Some(model::Location {
                        url: Some(url.to_string()),
                        ..Default::default()
                    }),
                }]
            });
        let mut document = PrismDocument::new(
            title,
            Source {
                locator: url.to_string(),
                content_hash: model::hash(markdown.as_bytes()),
                kind: "url".into(),
                fingerprint_kind: "extracted_snapshot".into(),
            },
            native
                .as_ref()
                .map(|document| document.extractor.clone())
                .filter(|extractor| !extractor.trim().is_empty())
                .unwrap_or_else(|| "Url Extractor".into()),
            env!("CARGO_PKG_VERSION").into(),
            settings.to_string(),
            fragments,
        );
        if let Some(native) = native {
            document.warnings.extend(native.warnings);
        }
        document.warnings.push(
            "This revision fingerprints the extracted web snapshot. Refresh fetches the source again with privacy authorization.".into(),
        );
        document.warnings.sort();
        document.warnings.dedup();
        docs.push(document);
    }
    if docs.is_empty() {
        return Err("Extraction produced no Markdown documents".into());
    }
    let mut primary = docs.remove(0);
    if !docs.is_empty() {
        let fragments = std::iter::once(&primary)
            .chain(docs.iter())
            .flat_map(|document| {
                document.blocks.iter().map(|block| Fragment {
                    markdown: block.markdown.clone(),
                    location: block.location.clone(),
                })
            })
            .collect();
        let mut combined = PrismDocument::new(
            primary.title.clone(),
            primary.source.clone(),
            primary.extractor.clone(),
            primary.extractor_version.clone(),
            primary.settings_fingerprint.clone(),
            fragments,
        );
        combined.warnings.extend(primary.warnings.clone());
        for document in &docs {
            combined.warnings.extend(document.warnings.clone());
        }
        combined.warnings.sort();
        combined.warnings.dedup();
        primary = combined;
    }
    Ok(primary)
}

fn create_batch_plan(
    c: &Connection,
    s: &Scope,
    doc: &PrismDocument,
    source: &PreparedBatchSource,
    batch_id: &str,
    batch_label: &str,
    runtime: &str,
) -> Result<Plan, String> {
    if !source.was_cached {
        store_document(c, s, doc, runtime)?;
    }
    let id = uuid::Uuid::new_v4().to_string();
    let mut plan = Plan {
        id: id.clone(),
        revision: doc.revision.clone(),
        document_id: doc.id.clone(),
        generation: s.generation.clone(),
        token: String::new(),
        options: ImportOptions {
            require_existing_folder: false,
            name: source.plan_name.clone(),
            folder: source.plan_folder.clone(),
            split_level: None,
            keep_source: false,
            separate_copy: false,
            excluded_outputs: vec![],
        },
        outputs: vec![],
        retained: vec![],
        source_copy: None,
        batch_id: Some(batch_id.to_string()),
        batch_label: Some(batch_label.to_string()),
        batch_index: Some(source.index),
    };
    regenerate(c, s, &mut plan, doc)?;
    let tx = c.unchecked_transaction().map_err(err)?;
    tx.execute("INSERT INTO document_imports(id,vault_id,job_id,state,payload) VALUES(?1,?2,?1,'review',?3)",params![id,s.vault_id,serde_json::to_string(&plan).map_err(err)?]).map_err(err)?;
    tx.execute("INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,progress,payload) VALUES(?1,?2,'DOCUMENT_IMPORT',?1,10,'waiting_for_approval',0.8,?3)",params![id,s.vault_id,serde_json::json!({"importId":id}).to_string()]).map_err(err)?;
    tx.commit().map_err(err)?;
    Ok(plan)
}

fn prepare_document_batch_inner(
    app: &tauri::AppHandle,
    window: &tauri::Window,
    request: &BatchPrepareRequest,
    job: &super::jobs::JobContext,
) -> Result<BatchPrepareResult, String> {
    let s = super::current(app)?;
    let c = crate::db::init_db(app)?;
    destination(&s, &request.folder, "import.md")?;
    if !s.root.join(&request.folder).is_dir() {
        return Err(conflict("Destination folder is unavailable; choose another folder"));
    }

    let (sources, skipped) = expand_batch_sources(request)?;
    if sources.is_empty() && request.urls.is_empty() {
        if let Some(first) = skipped.first() {
            return Err(format!("No files could be prepared: {}", first.error));
        }
        return Err("No supported files were selected".into());
    }

    let batch_id = uuid::Uuid::new_v4().to_string();
    let local_source_count = sources.len();
    let crawl_scope = parse_web_crawl_scope(request.web_crawl_scope.as_deref())?;
    let max_sublinks = effective_max_sublinks(request.max_sublinks);
    let runtime = runtime_signature(app);
    let settings = model::hash(
        serde_json::to_vec(&(
            "file",
            request.method.as_str(),
            format!("|{}|{}", request.ocr_mode.canonical(), request.video_visual_analysis.canonical()),
        ))
        .map_err(err)?
        .as_slice(),
    );
    let web_settings = model::hash(
        serde_json::to_vec(&(
            "url",
            request.method.as_str(),
            request.ocr_mode.canonical(),
            request.video_visual_analysis.canonical(),
            crawl_scope.canonical(),
            max_sublinks,
        ))
        .map_err(err)?
        .as_slice(),
    );

    let mut prepared = Vec::new();
    let mut failures = Vec::new();
    for (offset, source) in sources.into_iter().enumerate() {
        job.check()?;
        let title = source
            .path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_string)
            .unwrap_or_else(|| "Document".into());
        let source_display = source.path.to_string_lossy().to_string();
        let source_hash = match file_hash(&source.path) {
            Ok(hash) => hash,
            Err(error) => {
                failures.push(BatchFailure {
                    source: source_display,
                    error,
                });
                continue;
            }
        };
        let extension = source
            .path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let text_direct = matches!(extension.as_str(), "md" | "markdown" | "txt");
        let plan_folder = batch_join(&request.folder, &source.suffix);
        let plan_name = batch_component(&title);
        let index = offset + 1;
        let staged_stem = format!("{index:04}__{}", batch_component(&title));
        let mut prepared_source = PreparedBatchSource {
            index,
            path: source.path,
            source: source_display,
            title,
            source_hash: source_hash.clone(),
            plan_folder,
            plan_name,
            staged_stem,
            text_direct,
            was_cached: false,
            is_url: false,
            document: None,
        };
        if let Some(revision) = cached_revision(
            &c,
            &s,
            &prepared_source.path,
            &source_hash,
            &settings,
            &runtime,
        ) {
            if let Ok(document) = load_document(&c, &s, &revision) {
                prepared_source.was_cached = true;
                prepared_source.document = Some(document);
            }
        }
        prepared.push(prepared_source);
    }

    // Mixed batches accept YouTube URLs, webpage URLs, local files and folders.
    let mut valid_urls: Vec<(String, reqwest::Url)> = Vec::new();
    for raw in &request.urls {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        match reqwest::Url::parse(trimmed) {
            Ok(url) if matches!(url.scheme(), "http" | "https") => {
                valid_urls.push((trimmed.to_string(), url));
            }
            _ => failures.push(BatchFailure {
                source: trimmed.to_string(),
                error: "Invalid URL".into(),
            }),
        }
    }
    let webpage_urls: Vec<String> = valid_urls
        .iter()
        .filter(|(_, url)| !is_youtube_url(url))
        .map(|(source, _)| source.clone())
        .collect();
    if !webpage_urls.is_empty() {
        authorize_web_crawl(app, &webpage_urls)?;
    }
    let mut next_index = local_source_count + 1;
    for (source_url, parsed) in valid_urls {
        job.check()?;
        if is_youtube_url(&parsed) {
            match extract_url_document_via_engine(
                app,
                window,
                &s,
                &source_url,
                &request.method,
                request.ocr_mode,
                request.video_visual_analysis,
                &web_settings,
                job,
            ) {
                Ok(document) => {
                    let title = document.title.clone();
                    let index = next_index;
                    next_index += 1;
                    prepared.push(PreparedBatchSource {
                        index,
                        path: PathBuf::from(&source_url),
                        source: source_url,
                        title: title.clone(),
                        source_hash: document.source.content_hash.clone(),
                        plan_folder: batch_join(&request.folder, ""),
                        plan_name: batch_component(&title),
                        staged_stem: format!("{index:04}__{}", batch_component(&title)),
                        text_direct: false,
                        was_cached: false,
                        is_url: true,
                        document: Some(document),
                    });
                }
                Err(error) => failures.push(BatchFailure {
                    source: source_url,
                    error,
                }),
            }
        } else {
            match crawl_web_pages(app, &source_url, crawl_scope, max_sublinks) {
                Ok((pages, warnings)) => {
                    for page in pages {
                        let page_url =
                            reqwest::Url::parse(&page.url).unwrap_or_else(|_| parsed.clone());
                        let title = web_page_display_title(&page_url, &page.title);
                        let document = web_page_document(
                            &page,
                            &page.url,
                            &web_settings,
                            &warnings,
                            Some(title.clone()),
                        );
                        let index = next_index;
                        next_index += 1;
                        prepared.push(PreparedBatchSource {
                            index,
                            path: PathBuf::from(&page.url),
                            source: page.url.clone(),
                            title: title.clone(),
                            source_hash: document.source.content_hash.clone(),
                            plan_folder: batch_join(&request.folder, ""),
                            plan_name: batch_component(&title),
                            staged_stem: format!("{index:04}__{}", batch_component(&title)),
                            text_direct: false,
                            was_cached: false,
                            is_url: true,
                            document: Some(document),
                        });
                    }
                }
                Err(error) => failures.push(BatchFailure {
                    source: source_url,
                    error,
                }),
            }
        }
    }
    let total_sources = prepared.len();
    let batch_label = if request.files.len() == 1
        && request.folders.is_empty()
        && request.urls.is_empty()
    {
        Path::new(&request.files[0])
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(batch_component)
            .unwrap_or_else(|| "Document".into())
    } else if request.folders.len() == 1 && request.files.is_empty() && request.urls.is_empty() {
        Path::new(&request.folders[0])
            .file_name()
            .and_then(|name| name.to_str())
            .map(batch_component)
            .unwrap_or_else(|| "Folder".into())
    } else if request.urls.len() == 1 && request.files.is_empty() && request.folders.is_empty() {
        reqwest::Url::parse(request.urls[0].trim())
            .ok()
            .map(|url| batch_component(&web_page_display_title(&url, "")))
            .unwrap_or_else(|| "Webpage".into())
    } else {
        format!("{} file(s)", prepared.len())
    };

    // Disambiguate note names within each mirrored destination folder.
    let mut used_names = HashMap::<(String, String), usize>::new();
    for source in &mut prepared {
        let key = (
            source.plan_folder.to_lowercase(),
            source.plan_name.to_lowercase(),
        );
        let count = used_names.entry(key).or_insert(0);
        *count += 1;
        if *count > 1 {
            source.plan_name = format!("{} ({count})", source.plan_name);
        }
    }

    let stage = tempfile::Builder::new()
        .prefix("batch-")
        .tempdir_in(private_dir(&s, "staging")?)
        .map_err(err)?;
    let _logs = ExtractionLogs {
        stage: stage.path().into(),
        scope: s.clone(),
    };
    let input_dir = stage.path().join("input");
    std::fs::create_dir(&input_dir).map_err(err)?;
    let manifest_path = stage.path().join("batch-input.json");
    let mut manifest = Vec::new();

    for source in &prepared {
        job.check()?;
        if source.was_cached || source.is_url || source.document.is_some() {
            continue;
        }
        let _ = app.emit(
            "ingestion-progress",
            format!(
                "[Prism] Staging {}/{}: {}",
                source.index,
                total_sources,
                source
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default()
            ),
        );
        if source.text_direct {
            let output = stage.path().join(format!("{}.md", source.staged_stem));
            match std::fs::read_to_string(&source.path) {
                Ok(text) => {
                    if let Err(error) = std::fs::write(&output, text) {
                        failures.push(BatchFailure {
                            source: source.source.clone(),
                            error: error.to_string(),
                        });
                    }
                }
                Err(error) => failures.push(BatchFailure {
                    source: source.source.clone(),
                    error: format!("Could not read text source: {error}"),
                }),
            }
        } else {
            let extension = source
                .path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default();
            let staged = input_dir.join(format!("{}.{}", source.staged_stem, extension));
            match std::fs::copy(&source.path, &staged) {
                Ok(_) => match file_hash(&staged) {
                    Ok(hash) if hash == source.source_hash => {
                        manifest.push(format!(
                            "{}|{}",
                            staged.to_string_lossy(),
                            request.ocr_mode.canonical()
                        ));
                    }
                    Ok(_) => failures.push(BatchFailure {
                        source: source.source.clone(),
                        error: "Source changed while staging".into(),
                    }),
                    Err(error) => failures.push(BatchFailure {
                        source: source.source.clone(),
                        error,
                    }),
                },
                Err(error) => failures.push(BatchFailure {
                    source: source.source.clone(),
                    error: error.to_string(),
                }),
            }
        }
    }

    let mut extraction_detail = String::new();
    if !manifest.is_empty() {
        std::fs::write(
            &manifest_path,
            serde_json::to_vec(&manifest).map_err(err)?,
        )
        .map_err(err)?;
        let authorization_sources = prepared
            .iter()
            .filter(|source| !source.was_cached && !source.is_url && source.document.is_none())
            .map(|source| source.source.clone())
            .collect::<Vec<_>>();
        let run = crate::run_extraction_engine(
            app,
            window,
            crate::ExtractionEngineRequest {
                vault_path: stage.path().to_string_lossy().as_ref(),
                kind: "file",
                native_values: &manifest,
                authorization_values: &authorization_sources,
                manifest: Some(&manifest_path),
                yt_method: &request.method,
                ocr_mode: request.ocr_mode,
                video_visual_analysis: request.video_visual_analysis,
                web_crawl_scope: crawl_scope.canonical(),
                max_sublinks,
                authorization: serde_json::json!({
                    "sources": authorization_sources,
                    "method": request.method,
                }),
                vision_config: None,
            },
            job,
        )?;
        extraction_detail = run.stderr_tail;
    }

    // Map `<index>__<name>.md` outputs back to their source file.
    let mut outputs = HashMap::<usize, PathBuf>::new();
    if let Ok(entries) = std::fs::read_dir(stage.path()) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().map_or(true, |ext| ext != "md") {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(prefix) = name.split("__").next() else {
                continue;
            };
            if let Ok(index) = prefix.parse::<usize>() {
                outputs.insert(index, path);
            }
        }
    }

    for source in &mut prepared {
        if source.was_cached || source.document.is_some() {
            continue;
        }
        job.check()?;
        let Some(output) = outputs.remove(&source.index) else {
            failures.push(BatchFailure {
                source: source.source.clone(),
                error: if extraction_detail.trim().is_empty() {
                    "Extractor produced no Markdown note for this file".into()
                } else {
                    format!(
                        "Extractor produced no Markdown note. {}",
                        extraction_detail.lines().last().unwrap_or("")
                    )
                },
            });
            continue;
        };
        if file_hash(&source.path)? != source.source_hash {
            failures.push(BatchFailure {
                source: source.source.clone(),
                error: "Source changed during extraction".into(),
            });
            continue;
        }
        let bytes = match limited_read(&output) {
            Ok(bytes) => bytes,
            Err(error) => {
                failures.push(BatchFailure {
                    source: source.source.clone(),
                    error,
                });
                continue;
            }
        };
        let native = {
            let sidecar = output.with_file_name(format!(
                "{}.prism.json",
                output.file_name().unwrap_or_default().to_string_lossy()
            ));
            if sidecar.is_file() {
                limited_read(&sidecar)
                    .ok()
                    .and_then(|raw| serde_json::from_slice::<PrismDocument>(&raw).ok())
                    .filter(|document| document.validate().is_ok())
            } else {
                None
            }
        };
        let markdown = match String::from_utf8(bytes) {
            Ok(markdown) => markdown,
            Err(_) => {
                failures.push(BatchFailure {
                    source: source.source.clone(),
                    error: "Extractor output was not UTF-8 Markdown".into(),
                });
                continue;
            }
        };
        if markdown.trim().is_empty()
            || [
                "No content extracted.",
                "[PDF extraction produced no text]",
                "Office conversion failed:",
            ]
            .iter()
            .any(|placeholder| markdown.contains(placeholder))
        {
            failures.push(BatchFailure {
                source: source.source.clone(),
                error: "Extractor produced an empty or failure placeholder".into(),
            });
            continue;
        }
        source.document = Some(batch_document(source, markdown, &settings, native.as_ref()));
    }

    if prepared.iter().all(|source| source.document.is_none()) {
        let detail = failures
            .first()
            .map(|failure| failure.error.clone())
            .unwrap_or_else(|| "Extraction produced no usable notes".into());
        return Err(format!("Batch extraction failed: {detail}"));
    }

    let mut imports = Vec::new();
    for source in &mut prepared {
        let Some(document) = source.document.take() else {
            continue;
        };
        // One hold per source: a batch must not block saves until its end.
        let _guard = operations::lock_writable(&c)?;
        if super::current(app)?.generation != s.generation {
            return Err(conflict("Vault changed during extraction"));
        }
        let warnings = document.warnings.clone();
        let plan = match create_batch_plan(
            &c,
            &s,
            &document,
            source,
            &batch_id,
            &batch_label,
            &runtime,
        ) {
            Ok(plan) => plan,
            Err(error) => {
                failures.push(BatchFailure {
                    source: source.source.clone(),
                    error,
                });
                continue;
            }
        };
        let summary = summary(&plan, "review", &s);
        imports.push(BatchImportItem {
            summary,
            source: source.source.clone(),
            destination: batch_join(&plan.options.folder, &plan.options.name),
            cached: source.was_cached,
            warnings,
        });
        super::emit(app, &c, &s.vault_id, "document_review_required", &plan.id)?;
    }
    if imports.is_empty() {
        let detail = failures
            .first()
            .map(|failure| failure.error.clone())
            .unwrap_or_else(|| "No import plans could be created".into());
        return Err(format!("Batch import failed: {detail}"));
    }
    let _guard = operations::lock()?;
    evict(&c, &s)?;
    let _ = app.emit(
        "ingestion-progress",
        format!(
            "Batch prepared: {} import(s), {} failed, {} skipped.",
            imports.len(),
            failures.len(),
            skipped.len()
        ),
    );
    Ok(BatchPrepareResult {
        batch_id,
        batch_label,
        imports,
        failures,
        skipped,
    })
}

#[tauri::command]
pub async fn prepare_document_batch(
    app: tauri::AppHandle,
    window: tauri::Window,
    request: BatchPrepareRequest,
) -> Result<BatchPrepareResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let crawl_scope = parse_web_crawl_scope(request.web_crawl_scope.as_deref())?;
        let mut key_parts = request.files.clone();
        key_parts.extend(request.folders.clone());
        key_parts.extend(request.urls.clone());
        key_parts.sort();
        let key = format!(
            "batch:{}:{}:{}:{}:{}:{}",
            request.method,
            request.ocr_mode.canonical(),
            request.video_visual_analysis.canonical(),
            crawl_scope.canonical(),
            effective_max_sublinks(request.max_sublinks),
            model::hash(key_parts.join("\n").as_bytes())
        );
        super::jobs::run(
            &app,
            "EXTRACT",
            10,
            &key,
            serde_json::json!({"batch": true}),
            |job| prepare_document_batch_inner(&app, &window, &request, job),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn commit_document_batch(
    app: tauri::AppHandle,
    window: tauri::Window,
    batch_id: String,
) -> Result<BatchCommitResult, String> {
    let _ = &window;
    tauri::async_runtime::spawn_blocking(move || {
        let batch_started = std::time::Instant::now();
        let s = super::current(&app)?;
        let c = crate::db::init_db(&app)?;
        let mut stmt = c
            .prepare("SELECT id,payload FROM document_imports WHERE vault_id=?1 AND json_extract(payload,'$.batchId')=?2 AND state='review' ORDER BY json_extract(payload,'$.batchIndex')")
            .map_err(err)?;
        let rows = stmt
            .query_map(params![s.vault_id, batch_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        let total = rows.len();
        let mut result = BatchCommitResult {
            committed: vec![],
            skipped: vec![],
            failed: vec![],
        };
        for (position, (id, payload)) in rows.into_iter().enumerate() {
            let completed = position + 1;
            let plan: Plan = match serde_json::from_str(&payload) {
                Ok(plan) => plan,
                Err(error) => {
                    emit_document_import_progress(
                        &app,
                        &id,
                        Some(batch_id.as_str()),
                        "publishing",
                        completed,
                        total,
                        Some(id.as_str()),
                    );
                    emit_document_import_progress(
                        &app,
                        &id,
                        Some(batch_id.as_str()),
                        "error",
                        completed,
                        total,
                        Some(id.as_str()),
                    );
                    result.failed.push(BatchFailure {
                        source: id,
                        error: error.to_string(),
                    });
                    continue;
                }
            };
            let title = plan.options.name.clone();
            emit_document_import_progress(
                &app,
                &id,
                Some(batch_id.as_str()),
                "publishing",
                completed,
                total,
                Some(title.as_str()),
            );
            if plan.generation != s.generation {
                let error = "Vault changed; refresh the import preview".to_string();
                emit_document_import_progress(
                    &app,
                    &id,
                    Some(batch_id.as_str()),
                    "error",
                    completed,
                    total,
                    Some(title.as_str()),
                );
                result.skipped.push(BatchFailure {
                    source: title,
                    error,
                });
                continue;
            }
            if plan
                .outputs
                .iter()
                .any(|output| output.conflict.is_some() || output.mutation.is_none())
            {
                let error = "Resolve output conflicts before importing".to_string();
                emit_document_import_progress(
                    &app,
                    &id,
                    Some(batch_id.as_str()),
                    "error",
                    completed,
                    total,
                    Some(title.as_str()),
                );
                result.skipped.push(BatchFailure {
                    source: title,
                    error,
                });
                continue;
            }
            let _ = app.emit(
                "ingestion-progress",
                format!("[Prism] Committing {}/{}: {}", completed, total, plan.options.name),
            );
            match commit_document_import_inner(app.clone(), id.clone(), plan.token) {
                Ok(_) => {
                    emit_document_import_progress(
                        &app,
                        &id,
                        Some(batch_id.as_str()),
                        "done",
                        completed,
                        total,
                        Some(title.as_str()),
                    );
                    result.committed.push(id);
                }
                Err(error) if error.starts_with("CONFLICT:") => {
                    emit_document_import_progress(
                        &app,
                        &id,
                        Some(batch_id.as_str()),
                        "error",
                        completed,
                        total,
                        Some(title.as_str()),
                    );
                    result.skipped.push(BatchFailure {
                        source: title,
                        error,
                    });
                }
                Err(error) => {
                    emit_document_import_progress(
                        &app,
                        &id,
                        Some(batch_id.as_str()),
                        "error",
                        completed,
                        total,
                        Some(title.as_str()),
                    );
                    result.failed.push(BatchFailure { source: title, error });
                }
            }
        }
        log::info!(
            "[Prism] document batch commit batch_id={} total={} committed={} skipped={} failed={} elapsed_ms={}",
            batch_id,
            total,
            result.committed.len(),
            result.skipped.len(),
            result.failed.len(),
            batch_started.elapsed().as_millis()
        );
        Ok(result)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn list_document_imports_inner(app: tauri::AppHandle) -> Result<Vec<ImportSummary>, String> {
    let s = super::current(&app)?;
    let c = crate::db::init_db(&app)?;
    list_imports(&c, &s)
}
/// Whether an interrupted or cancelled import waits to be tidied up.
fn upkeep_due(c: &Connection, s: &Scope) -> Result<bool, String> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM knowledge_operations WHERE vault_id=?1 AND state NOT IN ('applied','undone','aborted','recovery_required','undo_recovery_required'))
             OR EXISTS(SELECT 1 FROM document_import_batches WHERE vault_id=?1 AND state IN ('publishing','undoing','rolling_back'))
             OR EXISTS(SELECT 1 FROM document_imports p CROSS JOIN knowledge_jobs j ON j.id=p.job_id WHERE p.vault_id=?1 AND p.state='review' AND j.state='cancelled')",
        [&s.vault_id],
        |r| r.get(0),
    )
    .map_err(err)
}
fn upkeep(c: &Connection, s: &Scope) -> Result<(), String> {
    recover_batches(c, s)?;
    c.execute("UPDATE document_imports SET state='cancelled' WHERE vault_id=?1 AND state='review' AND EXISTS(SELECT 1 FROM knowledge_jobs j WHERE j.id=document_imports.job_id AND j.state='cancelled')",[&s.vault_id]).map_err(err)?;
    Ok(())
}
/// The window asks every few seconds, so this only reads unless there is work,
/// and it never queues behind a long operation: a later call does the work.
fn list_imports(c: &Connection, s: &Scope) -> Result<Vec<ImportSummary>, String> {
    if upkeep_due(c, s)? {
        if let Some(_guard) = operations::try_lock()? {
            // A poll: a busy database is left for a later one, soon.
            let patience: i64 = c
                .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
                .map_err(err)?;
            c.busy_timeout(operations::BACKGROUND_WAIT).map_err(err)?;
            let done = upkeep(c, s);
            c.busy_timeout(std::time::Duration::from_millis(patience.max(0) as u64))
                .map_err(err)?;
            match done {
                Err(e) if crate::db::is_busy(&e) => {}
                other => other?,
            }
        }
    }
    let mut stmt=c.prepare("SELECT p.id,p.state,json_extract(p.payload,'$.options.name'),json_extract(p.payload,'$.revision'),json_array_length(p.payload,'$.outputs'),json_extract(p.payload,'$.generation'),json_extract(p.payload,'$.batchId'),json_extract(p.payload,'$.batchLabel') FROM document_imports p JOIN knowledge_jobs j ON j.id=p.job_id WHERE p.vault_id=?1 AND p.state IN ('review','publishing','recovery_required') AND j.state!='cancelled' ORDER BY p.created_at DESC LIMIT 500").map_err(err)?;
    let rows = stmt
        .query_map([&s.vault_id], |r| {
            Ok(ImportSummary {
                id: r.get(0)?,
                state: r.get(1)?,
                title: r.get(2)?,
                revision: r.get(3)?,
                outputs: r.get(4)?,
                needs_refresh: r.get::<_, String>(5)? != s.generation,
                batch_id: r.get(6)?,
                batch_label: r.get(7)?,
            })
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    Ok(rows)
}
fn get_document_preview_inner(
    app: tauri::AppHandle,
    id: String,
    offset: Option<usize>,
    limit: Option<usize>,
    content_offset: Option<usize>,
) -> Result<Preview, String> {
    let s = super::current(&app)?;
    let c = crate::db::init_db(&app)?;
    let (_, p) = load_plan(&c, &s, &id)?;
    let doc = load_document(&c, &s, &p.revision)?;
    let skipped = if p.options.excluded_outputs.is_empty() {
        vec![]
    } else {
        model::outputs(&doc, p.options.split_level, &p.options.name)?
            .into_iter()
            .filter(|o| p.options.excluded_outputs.contains(&o.key) && o.key != "root")
            .map(|o| (o.key, o.name))
            .collect::<Vec<_>>()
    };
    let offset = offset
        .unwrap_or(0)
        .min(p.outputs.len().max(p.retained.len()).max(skipped.len()));
    let limit = limit.unwrap_or(100).clamp(1, 100);
    Ok(Preview {
        conflicts: p.outputs.iter().filter(|o| o.conflict.is_some()).count(),
        retained_total: p.retained.len(),
        skipped_total: skipped.len(),
        skipped: skipped.into_iter().skip(offset).take(limit).collect(),
        id: p.id,
        token: p.token,
        options: p.options,
        outputs: p
            .outputs
            .iter()
            .skip(offset)
            .take(limit)
            .map(|o| PreviewOutput {
                key: o.output.key.clone(),
                name: o.output.name.clone(),
                path: o.path.clone(),
                markdown: o
                    .output
                    .markdown
                    .chars()
                    .skip(content_offset.unwrap_or(0))
                    .take(8000)
                    .collect(),
                total_chars: o.output.markdown.chars().count(),
                conflict: o.conflict.clone(),
            })
            .collect(),
        offset,
        total: p.outputs.len(),
        warnings: doc
            .warnings
            .into_iter()
            .take(100)
            .map(|w| w.chars().take(1000).collect())
            .collect(),
        retained: p.retained.into_iter().skip(offset).take(limit).collect(),
        needs_refresh: p.generation != s.generation,
    })
}
fn update_document_import_inner(
    app: tauri::AppHandle,
    id: String,
    options: ImportOptions,
) -> Result<(), String> {
    let _guard = operations::lock()?;
    let s = super::current(&app)?;
    let c = crate::db::init_db(&app)?;
    let (state, mut p) = load_plan(&c, &s, &id)?;
    if state != "review" {
        return Err(conflict("Import is not awaiting review"));
    }
    let doc = load_document(&c, &s, &p.revision)?;
    p.options = options;
    regenerate(&c, &s, &mut p, &doc)?;
    save_plan(&c, &p, "review")
}
#[derive(Clone, Serialize, Deserialize)]
struct PreviousOutput {
    key: String,
    note_id: String,
    path: String,
    revision: String,
    fingerprint: String,
    physical_id: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct Batch {
    plan: Plan,
    children: Vec<String>,
    previous: Vec<PreviousOutput>,
    #[serde(default)]
    folders: std::collections::BTreeMap<String, operations::Snapshot>,
}
fn output_rows(c: &Connection, s: &Scope, document: &str) -> Result<Vec<PreviousOutput>, String> {
    let mut q=c.prepare("SELECT output_key,note_id,path,revision,fingerprint,physical_id FROM document_outputs WHERE vault_id=?1 AND document_id=?2").map_err(err)?;
    let rows = q
        .query_map(params![s.vault_id, document], |r| {
            Ok(PreviousOutput {
                key: r.get(0)?,
                note_id: r.get(1)?,
                path: r.get(2)?,
                revision: r.get(3)?,
                fingerprint: r.get(4)?,
                physical_id: r.get(5)?,
            })
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    Ok(rows)
}
fn map_sources(
    c: &Connection,
    s: &Scope,
    path: &str,
    doc: &PrismDocument,
    selected: Option<&[String]>,
) -> Result<(), String> {
    let mut q=c.prepare("SELECT b.id,b.text,b.hash FROM knowledge_blocks b JOIN knowledge_notes n ON n.id=b.note_id WHERE n.vault_id=?1 AND n.path=?2 AND n.deleted=0 AND b.deleted=0 ORDER BY b.ordinal").map_err(err)?;
    let rows = q
        .query_map(params![s.vault_id, path], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    let selected_ids = selected.map(|ids| ids.iter().collect::<std::collections::HashSet<_>>());
    let candidates: Vec<_> = doc
        .blocks
        .iter()
        .filter(|b| {
            selected_ids
                .as_ref()
                .map_or(true, |ids| ids.contains(&b.id))
        })
        .collect();
    let mut by_text = std::collections::HashMap::<&str, Vec<&model::DocumentBlock>>::new();
    for block in &candidates {
        by_text.entry(&block.markdown).or_default().push(block);
    }
    // Output order is known during publication, including duplicate paragraphs.
    // On historical restoration without an output manifest, require unique text.
    let ordered: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|b| !super::blocks::parse(&b.markdown).is_empty())
        .collect();
    let mut used = std::collections::HashSet::new();
    for (ordinal, (id, text, hash)) in rows.into_iter().enumerate() {
        let matches: Vec<_> = by_text
            .get(text.as_str())
            .into_iter()
            .flatten()
            .copied()
            .filter(|b| !used.contains(&b.id))
            .collect();
        let b = if selected.is_some() && ordered.get(ordinal).is_some_and(|b| b.markdown == text) {
            ordered[ordinal]
        } else if matches.len() == 1 {
            matches[0]
        } else {
            continue;
        };
        used.insert(b.id.clone());
        let location = serde_json::to_string(&b.location).map_err(err)?;
        c.execute("INSERT OR REPLACE INTO document_block_sources(block_id,document_id,revision,document_block_id,content_hash,location) VALUES(?1,?2,?3,?4,?5,?6)",params![id,doc.id,doc.revision,b.id,hash,location]).map_err(err)?;
        c.execute(
            "UPDATE knowledge_blocks SET source_id=?2,source_page=?3,source_bbox=?4 WHERE id=?1",
            params![
                id,
                doc.id,
                b.location.as_ref().and_then(|l| l.page),
                b.location
                    .as_ref()
                    .and_then(|l| l.bbox)
                    .map(|b| serde_json::to_string(&b).unwrap())
            ],
        )
        .map_err(err)?;
    }
    Ok(())
}
fn finish_import(c: &Connection, s: &Scope, batch: &Batch) -> Result<(), String> {
    let p = &batch.plan;
    let doc = load_document(c, s, &p.revision)?;
    for id in &batch.children {
        operations::check_undo(c, s, id)?;
    }
    let tx = c.unchecked_transaction().map_err(err)?;
    for output in &p.outputs {
        let snapshot = operations::snapshot(Path::new(&output.path))?;
        let entry = snapshot
            .get("")
            .ok_or_else(|| conflict("Published note is missing"))?;
        let expected = output
            .mutation
            .as_ref()
            .and_then(|m| m.after.get(""))
            .ok_or_else(|| conflict("Recovery evidence missing"))?;
        if entry.fingerprint != expected.fingerprint {
            return Err(conflict("Published note changed during reconciliation"));
        }
        let id: String = tx
            .query_row(
                "SELECT id FROM knowledge_notes WHERE vault_id=?1 AND path=?2 AND deleted=0",
                params![s.vault_id, output.path],
                |r| r.get(0),
            )
            .map_err(err)?;
        let key = if p.options.separate_copy {
            format!("{}:{}", p.id, output.output.key)
        } else {
            output.output.key.clone()
        };
        tx.execute("INSERT OR REPLACE INTO document_outputs(vault_id,document_id,output_key,note_id,path,revision,fingerprint,physical_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",params![s.vault_id,p.document_id,key,id,output.path,p.revision,entry.fingerprint,entry.identity]).map_err(err)?;
        map_sources(&tx, s, &output.path, &doc, Some(&output.output.blocks))?;
    }
    tx.execute(
        "UPDATE document_revisions SET pinned=1 WHERE vault_id=?1 AND revision=?2",
        params![s.vault_id, p.revision],
    )
    .map_err(err)?;
    tx.execute(
        "UPDATE document_imports SET state='imported' WHERE id=?1",
        [&p.id],
    )
    .map_err(err)?;
    tx.execute(
        "UPDATE knowledge_jobs SET state='succeeded',progress=1,error=NULL WHERE id=?1",
        [&p.id],
    )
    .map_err(err)?;
    for id in &batch.children {
        operations::check_undo(&tx, s, id)?;
    }
    tx.commit().map_err(err)?;
    Ok(())
}
fn set_batch(c: &Connection, id: &str, state: &str, error: Option<&str>) -> Result<(), String> {
    c.execute(
        "UPDATE document_import_batches SET state=?2,error=?3 WHERE id=?1",
        params![id, state, error],
    )
    .map_err(err)?;
    Ok(())
}
fn commit_document_import_inner(
    app: tauri::AppHandle,
    id: String,
    token: String,
) -> Result<serde_json::Value, String> {
    let commit_started = std::time::Instant::now();
    let lock_started = std::time::Instant::now();
    let _guard = operations::lock()?;
    let lock_wait_ms = lock_started.elapsed().as_millis();
    let progress_title = |plan: &Plan| -> Option<String> {
        plan.outputs
            .first()
            .map(|o| o.output.name.clone())
            .or_else(|| Some(plan.options.name.clone()))
    };
    let result = (|| -> Result<serde_json::Value, String> {
        let s = super::current(&app)?;
        let c = crate::db::init_db(&app)?;
        let (state, mut p) = load_plan(&c, &s, &id)?;
        if p.options.require_existing_folder && !s.root.join(&p.options.folder).is_dir() {
            return Err(conflict("Destination folder is unavailable; choose another folder"));
        }
        if state != "review" || p.token != token || p.generation != s.generation {
            return Err(conflict("Import approval is stale"));
        }
        let job_state: String = c
            .query_row("SELECT state FROM knowledge_jobs WHERE id=?1", [&id], |r| {
                r.get(0)
            })
            .map_err(err)?;
        if job_state != "waiting_for_approval" {
            return Err(conflict("Import job is no longer awaiting approval"));
        }
        let doc = load_document(&c, &s, &p.revision)?;
        if doc.source.fingerprint_kind == "bytes"
            && file_hash(Path::new(&doc.source.locator))? != doc.source.content_hash
        {
            return Err(conflict("Original source changed"));
        }
        let mut approval_bytes = 0usize;
        for output in &p.outputs {
            let m = output
                .mutation
                .as_ref()
                .ok_or_else(|| conflict("Resolve output conflicts before importing"))?;
            operations::verify_approval(&c, &s, m)?;
            approval_bytes = approval_bytes.saturating_add(
                m.before
                    .values()
                    .chain(m.after.values())
                    .filter_map(|e| e.data.as_ref())
                    .map(|v| v.len())
                    .sum::<usize>(),
            );
        }
        if approval_bytes > 64 * 1024 * 1024 * 4 / 3 {
            return Err("LIMIT: Combined recovery versions exceed 64 MiB; divide the import".into());
        }
        let outputs_total = p.outputs.len();
        let title = progress_title(&p);
        emit_document_import_progress(
            &app,
            &id,
            None,
            "verifying",
            0,
            outputs_total,
            title.as_deref(),
        );
        if p.options.keep_source && doc.source.fingerprint_kind == "bytes" {
            let extension = Path::new(&doc.source.locator)
                .extension()
                .unwrap_or_default()
                .to_string_lossy();
            let dest = private_dir(&s, "sources")?.join(format!(
                "{}.{}",
                doc.source.content_hash,
                model::safe_name(&extension)
            ));
            operations::validate(&s.root, &dest)?;
            if !dest.exists() {
                let mut temp =
                    tempfile::NamedTempFile::new_in(dest.parent().unwrap()).map_err(err)?;
                let mut source = std::fs::File::open(&doc.source.locator).map_err(err)?;
                std::io::copy(&mut source, &mut temp).map_err(err)?;
                temp.as_file().sync_all().map_err(err)?;
                if file_hash(temp.path())? != doc.source.content_hash {
                    return Err(conflict("Source changed while retaining it"));
                }
                temp.persist_noclobber(&dest).map_err(err)?;
            }
            if file_hash(&dest)? != doc.source.content_hash {
                return Err("CACHE_CORRUPT: Retained source failed verification".into());
            }
            p.source_copy = Some(dest.to_string_lossy().into());
        }
        save_plan(&c, &p, "review")?;
        let (batch_id, batch) = begin_batch(&c, &s, &p)?;
        emit_document_import_progress(
            &app,
            &id,
            None,
            "publishing",
            0,
            outputs_total,
            title.as_deref(),
        );
        let result = apply_batch(
            &c,
            &s,
            &batch_id,
            &batch,
            || {
                if super::current(&app)?.generation != s.generation {
                    return Err(conflict("Vault changed during publication"));
                }
                let state: String = c
                    .query_row("SELECT state FROM knowledge_jobs WHERE id=?1", [&id], |r| {
                        r.get(0)
                    })
                    .map_err(err)?;
                if state == "cancelled" {
                    return Err("Import cancelled; partial publication requires recovery".into());
                }
                Ok(())
            },
            |completed, total, output_title| {
                emit_document_import_progress(
                    &app,
                    &id,
                    None,
                    "publishing",
                    completed,
                    total,
                    output_title.or(title.as_deref()),
                );
            },
        );
        // The files are written: the import succeeded, its rows come later.
        let pending = matches!(&result, Err(e) if all_written(&c, &batch, e));
        if pending {
            super::late_index::batch_later(&app, &s.root, &batch_id, &id);
        } else if let Err(e) = result {
            if e.starts_with(operations::UNINDEXED) {
                // A part of the batch: index the notes that were written.
                for child in &batch.children {
                    if matches!(
                        operation_state(&c, child).as_deref(),
                        Some("prepared" | "published")
                    ) {
                        let root = &s.root;
                        super::late_index::operation_later(&app, root, child, "agent_applied", child);
                    }
                }
            }
            emit_document_import_progress(
                &app,
                &id,
                None,
                "error",
                0,
                outputs_total,
                title.as_deref(),
            );
            set_batch(&c, &batch_id, "recovery_required", Some(&e))?;
            save_plan(&c, &p, "recovery_required")?;
            c.execute(
                "UPDATE knowledge_jobs SET state='failed',error=?2 WHERE id=?1",
                params![id, e],
            )
            .map_err(err)?;
            return Err(format!(
                "RECOVERY_REQUIRED: Import {batch_id}: {e}. Recovery versions retained."
            ));
        }
        if !pending {
            let told = super::emit(&app, &c, &s.vault_id, "document_imported", &id);
            super::late_index::unless_busy(told)?;
        }
        emit_document_import_progress(
            &app,
            &id,
            None,
            "done",
            outputs_total,
            outputs_total,
            title.as_deref(),
        );
        Ok(
            serde_json::json!({"operationId":batch_id,"undoAvailable":true,"paths":p.outputs.iter().map(|o|&o.path).collect::<Vec<_>>()}),
        )
    })();
    let elapsed_ms = commit_started.elapsed().as_millis();
    match &result {
        Ok(_) => log::info!(
            "[Prism] document import commit id={} lock_wait_ms={} elapsed_ms={}",
            id, lock_wait_ms, elapsed_ms
        ),
        Err(e) => log::info!(
            "[Prism] document import commit id={} lock_wait_ms={} elapsed_ms={} error={}",
            id, lock_wait_ms, elapsed_ms, e
        ),
    }
    result
}
fn begin_batch(c: &Connection, s: &Scope, p: &Plan) -> Result<(String, Batch), String> {
    for output in &p.outputs {
        operations::verify_approval(
            c,
            s,
            output
                .mutation
                .as_ref()
                .ok_or_else(|| conflict("Output conflict"))?,
        )?;
    }
    let batch_id = format!("document:{}", uuid::Uuid::new_v4());
    let children = (0..p.outputs.len())
        .map(|i| format!("import:{batch_id}:{i}"))
        .collect();
    let batch = Batch {
        previous: output_rows(c, s, &p.document_id)?,
        plan: p.clone(),
        children,
        folders: Default::default(),
    };
    let tx = c.unchecked_transaction().map_err(err)?;
    tx.execute("INSERT INTO document_import_batches(id,vault_id,state,payload) VALUES(?1,?2,'publishing',?3)",params![batch_id,s.vault_id,serde_json::to_string(&batch).map_err(err)?]).map_err(err)?;
    save_plan(&tx, p, "publishing")?;
    tx.execute(
        "UPDATE knowledge_jobs SET state='running' WHERE id=?1",
        [&p.id],
    )
    .map_err(err)?;
    tx.commit().map_err(err)?;
    Ok((batch_id, batch))
}
fn apply_batch(
    c: &Connection,
    s: &Scope,
    id: &str,
    b: &Batch,
    mut checkpoint: impl FnMut() -> Result<(), String>,
    mut on_output_applied: impl FnMut(usize, usize, Option<&str>),
) -> Result<(), String> {
    let total = b.plan.outputs.len();
    for (index, (output, child)) in b.plan.outputs.iter().zip(&b.children).enumerate() {
        checkpoint()?;
        let mut m = output
            .mutation
            .clone()
            .ok_or_else(|| conflict("Output conflict"))?;
        m.parents.retain(|p| !Path::new(p).exists());
        operations::apply_named(c, s, &m, child)?;
        on_output_applied(index + 1, total, Some(output.output.name.as_str()));
    }
    finish_import(c, s, b)?;
    record_folders(c, s, id, b)?;
    set_batch(c, id, "applied", None)
}
fn operation_state(c: &Connection, id: &str) -> Option<String> {
    c.query_row(
        "SELECT state FROM knowledge_operations WHERE id=?1",
        [id],
        |r| r.get(0),
    )
    .ok()
}
/// Whether `apply_batch` stopped for a busy database with every note written.
fn all_written(c: &Connection, b: &Batch, error: &str) -> bool {
    let Some(last) = b.children.last().and_then(|id| operation_state(c, id)) else {
        return false;
    };
    error.starts_with(operations::UNINDEXED) || (crate::db::is_busy(error) && last == "applied")
}
/// Indexes and closes a batch for which `all_written` held.
pub(crate) fn settle_batch(c: &Connection, s: &Scope, id: &str) -> Result<(), String> {
    let (state, json): (String, String) = c
        .query_row(
            "SELECT state,payload FROM document_import_batches WHERE vault_id=?1 AND id=?2",
            params![s.vault_id, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(err)?;
    if state != "publishing" {
        return Ok(());
    }
    let b: Batch = serde_json::from_str(&json).map_err(err)?;
    for child in &b.children {
        operations::settle(c, s, child)?;
    }
    match finish_import(c, s, &b) {
        Ok(()) => {
            record_folders(c, s, id, &b)?;
            set_batch(c, id, "applied", None)
        }
        Err(e) if crate::db::is_busy(&e) => Err(e),
        Err(e) => {
            set_batch(c, id, "recovery_required", Some(&e))?;
            save_plan(c, &b.plan, "recovery_required")
        }
    }
}
fn folder_snapshot(s: &Scope, path: &str) -> Result<operations::Snapshot, String> {
    operations::validate(&s.root, Path::new(path))?;
    let mut snapshot = operations::snapshot(Path::new(path))?;
    for entry in snapshot.values_mut() {
        entry.data = None;
    }
    Ok(snapshot)
}
fn record_folders(c: &Connection, s: &Scope, id: &str, b: &Batch) -> Result<(), String> {
    let mut b = b.clone();
    for output in &b.plan.outputs {
        if let Some(m) = &output.mutation {
            for path in &m.parents {
                b.folders.insert(path.clone(), folder_snapshot(s, path)?);
            }
        }
    }
    c.execute(
        "UPDATE document_import_batches SET payload=?2 WHERE id=?1",
        params![id, serde_json::to_string(&b).map_err(err)?],
    )
    .map_err(err)?;
    Ok(())
}
fn check_folders(s: &Scope, b: &Batch) -> Result<(), String> {
    for (path, expected) in &b.folders {
        if &folder_snapshot(s, path)? != expected {
            return Err(conflict(
                "An import-created folder changed; no notes were undone",
            ));
        }
    }
    Ok(())
}

pub fn recover_batches(c: &Connection, s: &Scope) -> Result<(), String> {
    operations::recover(c, s)?;
    let mut q=c.prepare("SELECT id,state,payload FROM document_import_batches WHERE vault_id=?1 AND state IN ('publishing','undoing','rolling_back')").map_err(err)?;
    let rows = q
        .query_map([&s.vault_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    for (id, state, json) in rows {
        let b: Batch = serde_json::from_str(&json).map_err(err)?;
        if state == "publishing" {
            match finish_import(c, s, &b) {
                Ok(()) => {
                    record_folders(c, s, &id, &b)?;
                    set_batch(c, &id, "applied", None)?;
                }
                Err(e) => {
                    set_batch(c, &id, "recovery_required", Some(&e))?;
                    save_plan(c, &b.plan, "recovery_required")?;
                }
            }
        } else {
            let done = b.children.iter().all(|id| {
                c.query_row(
                    "SELECT state FROM knowledge_operations WHERE id=?1",
                    [id],
                    |r| r.get::<_, String>(0),
                )
                .ok()
                .as_deref()
                    == Some("undone")
            });
            if done {
                restore_mappings(c, s, &b)?;
                set_batch(c, &id, "undone", None)?;
            } else {
                set_batch(
                    c,
                    &id,
                    "recovery_required",
                    Some("Undo interrupted; current notes and recovery versions retained"),
                )?;
            }
        }
    }
    Ok(())
}
fn restore_mappings(c: &Connection, s: &Scope, b: &Batch) -> Result<(), String> {
    let tx = c.unchecked_transaction().map_err(err)?;
    restore_mappings_inner(&tx, s, b)?;
    tx.commit().map_err(err)
}
fn restore_mappings_inner(c: &Connection, s: &Scope, b: &Batch) -> Result<(), String> {
    for child in &b.children {
        let state: Option<String> = c
            .query_row(
                "SELECT state FROM knowledge_operations WHERE id=?1",
                [child],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        if state.as_deref() == Some("undone") {
            operations::check_restored(c, s, child)?;
        }
    }
    for output in &b.plan.outputs {
        let key = if b.plan.options.separate_copy {
            format!("{}:{}", b.plan.id, output.output.key)
        } else {
            output.output.key.clone()
        };
        c.execute(
            "DELETE FROM document_outputs WHERE vault_id=?1 AND document_id=?2 AND output_key=?3",
            params![s.vault_id, b.plan.document_id, key],
        )
        .map_err(err)?;
    }
    for previous in &b.previous {
        if !b.plan.outputs.iter().any(|o| o.path == previous.path) {
            continue;
        }
        let snap = operations::snapshot(Path::new(&previous.path))?;
        let entry = snap
            .get("")
            .ok_or_else(|| conflict("Restored note missing"))?;
        if entry.fingerprint != previous.fingerprint {
            return Err(conflict(
                "Restored note changed before metadata reconciliation",
            ));
        }
        c.execute("INSERT OR REPLACE INTO document_outputs(vault_id,document_id,output_key,note_id,path,revision,fingerprint,physical_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",params![s.vault_id,b.plan.document_id,previous.key,previous.note_id,previous.path,previous.revision,entry.fingerprint,entry.identity]).map_err(err)?;
        let doc = load_document(c, s, &previous.revision)?;
        map_sources(c, s, &previous.path, &doc, None)?;
    }
    c.execute(
        "UPDATE document_imports SET state='undone' WHERE id=?1",
        [&b.plan.id],
    )
    .map_err(err)?;
    Ok(())
}
pub fn undo_import(c: &Connection, s: &Scope, id: &str) -> Result<serde_json::Value, String> {
    let (state, json): (String, String) = c
        .query_row(
            "SELECT state,payload FROM document_import_batches WHERE vault_id=?1 AND id=?2",
            params![s.vault_id, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(err)?;
    if state != "applied" {
        return Err(conflict("Batch is not available for undo"));
    }
    let b: Batch = serde_json::from_str(&json).map_err(err)?;
    check_folders(s, &b)?;
    for child in &b.children {
        operations::check_undo(c, s, child)?;
    }
    set_batch(c, id, "undoing", None)?;
    let result = (|| {
        for child in b.children.iter().rev() {
            operations::undo(c, s, child)?;
        }
        restore_mappings(c, s, &b)?;
        set_batch(c, id, "undone", None)
    })();
    if let Err(e) = result {
        set_batch(c, id, "recovery_required", Some(&e))?;
        return Err(format!("RECOVERY_REQUIRED: {e}"));
    }
    Ok(
        serde_json::json!({"operationId":id,"notePath":s.root,"relativePath":"document import","preview":"Restored the complete import batch","restoredVersion":null}),
    )
}
pub fn operation_views(
    c: &Connection,
    s: &Scope,
) -> Result<Vec<operations::OperationView>, String> {
    recover_batches(c, s)?;
    let mut q=c.prepare("SELECT id,state,json_extract(payload,'$.plan.options.name'),error FROM document_import_batches WHERE vault_id=?1 ORDER BY rowid DESC LIMIT 100").map_err(err)?;
    let rows = q
        .query_map([&s.vault_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    rows.into_iter()
        .map(|(id, state, name, error)| {
            Ok(operations::OperationView {
                id,
                tool: "document_import".into(),
                note_path: name,
                state: state.clone(),
                undo_available: state == "applied",
                error,
            })
        })
        .collect()
}
pub fn recheck_import(c: &Connection, s: &Scope, id: &str) -> Result<(), String> {
    let json:String=c.query_row("SELECT payload FROM document_import_batches WHERE id=?1 AND vault_id=?2 AND state='recovery_required'",params![id,s.vault_id],|r|r.get(0)).map_err(err)?;
    let b: Batch = serde_json::from_str(&json).map_err(err)?;
    for child in &b.children {
        let state: Option<String> = c
            .query_row(
                "SELECT state FROM knowledge_operations WHERE id=?1",
                [child],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        if state.is_some_and(|s| s.contains("recovery")) {
            operations::recheck(c, s, child)?;
        }
    }
    finish_import(c, s, &b)?;
    record_folders(c, s, id, &b)?;
    set_batch(c, id, "applied", None)
}
fn get_document_source_inner(
    app: tauri::AppHandle,
    block_id: String,
) -> Result<serde_json::Value, String> {
    let s = super::current(&app)?;
    let c = crate::db::init_db(&app)?;
    let(revision,document_block,recorded,current):(String,String,String,String)=c.query_row("SELECT p.revision,p.document_block_id,p.content_hash,b.hash FROM document_block_sources p JOIN knowledge_blocks b ON b.id=p.block_id JOIN knowledge_notes n ON n.id=b.note_id WHERE b.id=?1 AND n.vault_id=?2 AND n.deleted=0 AND b.deleted=0",params![block_id,s.vault_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).map_err(|_|"No original document source is recorded for this block".to_string())?;
    let d = load_document(&c, &s, &revision)?;
    let block = d
        .blocks
        .iter()
        .find(|b| b.id == document_block)
        .ok_or("Recorded document block unavailable")?;
    let copy:Option<String>=c.query_row("SELECT json_extract(payload,'$.sourceCopy') FROM document_imports WHERE vault_id=?1 AND json_extract(payload,'$.revision')=?2 AND json_extract(payload,'$.sourceCopy') IS NOT NULL ORDER BY created_at DESC LIMIT 1",params![s.vault_id,revision],|r|r.get(0)).optional().map_err(err)?;
    let path = copy.as_deref().unwrap_or(&d.source.locator);
    let status = if d.source.fingerprint_kind != "bytes" {
        "web_snapshot"
    } else {
        match file_hash(Path::new(path)) {
            Ok(hash) if hash == d.source.content_hash => "available",
            Ok(_) => "changed",
            Err(_) => "missing",
        }
    };
    Ok(
        serde_json::json!({"blockId":block_id,"revision":revision,"title":d.title,"extractor":d.extractor,"extractorVersion":d.extractor_version,"location":block.location,"excerpt":block.markdown.chars().take(8000).collect::<String>(),"modified":recorded!=current,"source":d.source.locator,"sourceStatus":status,"retained":copy.is_some()}),
    )
}
pub fn pdf_source_path(app: &tauri::AppHandle, block_id: &str) -> Result<PathBuf, String> {
    let details = get_document_source_inner(app.clone(), block_id.to_string())?;
    if details["sourceStatus"] != "available" { return Err("Original source is missing or changed".into()); }
    let scope = super::current(app)?;
    let c = crate::db::init_db(app)?;
    let revision = details["revision"].as_str().ok_or("Missing revision")?;
    let copy: Option<String> = c.query_row("SELECT json_extract(payload,'$.sourceCopy') FROM document_imports WHERE vault_id=?1 AND json_extract(payload,'$.revision')=?2 AND json_extract(payload,'$.sourceCopy') IS NOT NULL LIMIT 1", params![scope.vault_id, revision], |r| r.get(0)).optional().map_err(err)?;
    let path = PathBuf::from(copy.unwrap_or_else(|| details["source"].as_str().unwrap_or_default().to_string()));
    if file_hash(&path)? != load_document(&c, &scope, revision)?.source.content_hash { return Err("Original source changed".into()); }
    Ok(path)
}
fn open_document_source_inner(app: tauri::AppHandle, block_id: String) -> Result<(), String> {
    let details = get_document_source_inner(app.clone(), block_id)?;
    if details["sourceStatus"] != "available" {
        return Err(
            "Original source is missing or changed; the stored excerpt remains available".into(),
        );
    }
    let s = super::current(&app)?;
    let c = crate::db::init_db(&app)?;
    let revision = details["revision"].as_str().unwrap();
    let copy:Option<String>=c.query_row("SELECT json_extract(payload,'$.sourceCopy') FROM document_imports WHERE vault_id=?1 AND json_extract(payload,'$.revision')=?2 AND json_extract(payload,'$.sourceCopy') IS NOT NULL LIMIT 1",params![s.vault_id,revision],|r|r.get(0)).optional().map_err(err)?;
    let path = copy.unwrap_or_else(|| details["source"].as_str().unwrap().to_string());
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "linux")]
    let mut command = std::process::Command::new("xdg-open");
    #[cfg(target_os = "windows")]
    let mut command = std::process::Command::new("explorer");
    let doc = load_document(&c, &s, revision)?;
    if file_hash(Path::new(&path))? != doc.source.content_hash {
        return Err(conflict("Original source changed"));
    }
    command
        .arg(std::fs::canonicalize(path).map_err(err)?)
        .spawn()
        .map_err(err)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (tempfile::TempDir, crate::db::Database, Scope) {
        let dir = tempfile::tempdir().unwrap();
        let canonical = std::fs::canonicalize(dir.path()).unwrap();
        let root = std::path::PathBuf::from(crate::path_util::path_id(&canonical));
        let db = crate::db::Database::open(":memory:").unwrap();
        let vault_id = super::super::vault(&db.conn, &root).unwrap();
        (
            dir,
            db,
            Scope {
                root,
                vault_id,
                generation: "session".into(),
            },
        )
    }
    fn document(s: &Scope, text: &str) -> PrismDocument {
        PrismDocument::new(
            "Source".into(),
            Source {
                locator: s.root.join("original.txt").to_string_lossy().into(),
                content_hash: model::hash(text.as_bytes()),
                kind: "file".into(),
                fingerprint_kind: "bytes".into(),
            },
            "fixture".into(),
            "1".into(),
            "settings".into(),
            vec![Fragment {
                markdown: text.into(),
                location: Some(model::Location {
                    page: Some(2),
                    ..Default::default()
                }),
            }],
        )
    }
    fn plan(c: &Connection, s: &Scope, doc: &PrismDocument) -> Plan {
        store_document(c, s, doc, "runtime").unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let mut p = Plan {
            id: id.clone(),
            revision: doc.revision.clone(),
            document_id: doc.id.clone(),
            generation: s.generation.clone(),
            token: String::new(),
            options: ImportOptions {
            require_existing_folder: false,
                name: "Imported".into(),
                folder: "Imported folder".into(),
                split_level: Some(2),
                keep_source: false,
                separate_copy: false,
                excluded_outputs: vec![],
            },
            outputs: vec![],
            retained: vec![],
            source_copy: None,
            batch_id: None,
            batch_label: None,
            batch_index: None,
        };
        regenerate(c, s, &mut p, doc).unwrap();
        c.execute("INSERT INTO document_imports(id,vault_id,job_id,state,payload) VALUES(?1,?2,?1,'review',?3)",params![id,s.vault_id,serde_json::to_string(&p).unwrap()]).unwrap();
        c.execute("INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload) VALUES(?1,?2,'DOCUMENT_IMPORT',?1,10,'waiting_for_approval','{}')",params![id,s.vault_id]).unwrap();
        p
    }
    #[test]
    fn a_batch_published_on_a_busy_database_is_finished_later() {
        let dir = tempfile::tempdir().unwrap();
        let canonical = std::fs::canonicalize(dir.path()).unwrap();
        let root = std::path::PathBuf::from(crate::path_util::path_id(&canonical));
        let path = dir.path().join("prism.db");
        let db = crate::db::Database::open(&path).unwrap();
        let c = &db.conn;
        let vault_id = super::super::vault(c, &root).unwrap();
        let s = Scope {
            root,
            vault_id,
            generation: "session".into(),
        };
        let p = plan(c, &s, &document(&s, "Intro"));
        let (id, b) = begin_batch(c, &s, &p).unwrap();
        c.busy_timeout(std::time::Duration::from_millis(50)).unwrap();
        let other = crate::db::Database::open(&path).unwrap().conn;
        let lock = crate::knowledge::late_index::tests::lock_when(
            other,
            c,
            "UPDATE knowledge_operations SET payload",
        );
        let error = apply_batch(c, &s, &id, &b, || Ok(()), |_, _, _| {}).unwrap_err();
        assert!(all_written(c, &b, &error), "{error}");
        // Off, so that settling does not take the lock again.
        unsafe {
            rusqlite::ffi::sqlite3_trace_v2(c.handle(), 0, None, std::ptr::null_mut());
        }
        lock.other.execute_batch("COMMIT").unwrap();
        settle_batch(c, &s, &id).unwrap();
        let view = &operation_views(c, &s).unwrap()[0];
        assert_eq!(view.state, "applied");
        assert!(view.undo_available);
    }
    fn publish(c: &Connection, s: &Scope, p: &Plan) -> String {
        let (id, b) = begin_batch(c, s, p).unwrap();
        apply_batch(c, s, &id, &b, || Ok(()), |_, _, _| {}).unwrap();
        id
    }
    /// The list is polled, so it must not wait for a writer or for a long
    /// operation when there is nothing to tidy up, nor when there is.
    #[test]
    fn imports_are_listed_while_others_hold_the_locks() {
        let dir = tempfile::tempdir().unwrap();
        let canonical = std::fs::canonicalize(dir.path()).unwrap();
        let root = std::path::PathBuf::from(crate::path_util::path_id(&canonical));
        let path = dir.path().join("prism.db");
        let db = crate::db::Database::open(&path).unwrap();
        let vault_id = super::super::vault(&db.conn, &root).unwrap();
        let s = Scope {
            root,
            vault_id,
            generation: "session".into(),
        };
        let p = plan(&db.conn, &s, &document(&s, "# A\n\ntext"));
        let writer = Connection::open(&path).unwrap();
        let reader = crate::db::Database::open(&path).unwrap().conn;
        reader
            .busy_timeout(std::time::Duration::from_millis(20))
            .unwrap();

        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let held = operations::lock().unwrap();
        assert_eq!(list_imports(&reader, &s).unwrap().len(), 1);
        writer.execute_batch("ROLLBACK").unwrap();

        // A cancelled import: left alone while the database or the
        // operation lock is taken, tidied up afterwards.
        db.conn
            .execute("UPDATE knowledge_jobs SET state='cancelled'", [])
            .unwrap();
        let state = || -> String {
            db.conn
                .query_row("SELECT state FROM document_imports WHERE id=?1", [&p.id], |r| r.get(0))
                .unwrap()
        };
        assert!(list_imports(&reader, &s).unwrap().is_empty());
        assert_eq!(state(), "review");
        drop(held);
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(list_imports(&reader, &s).unwrap().is_empty());
        writer.execute_batch("ROLLBACK").unwrap();
        // Other tests hold the process-wide lock, a while on a busy PC.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::time::Instant::now() < until {
            assert!(list_imports(&reader, &s).unwrap().is_empty());
            if state() == "cancelled" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(state(), "cancelled");
    }
    #[test]
    fn batch_expansion_filters_and_mirrors_folders() {
        let root = tempfile::tempdir().unwrap();
        let research = root.path().join("Research");
        std::fs::create_dir_all(research.join("sub")).unwrap();
        std::fs::write(research.join("a.pdf"), b"a").unwrap();
        std::fs::write(research.join("notes.txt"), b"notes").unwrap();
        std::fs::write(research.join("ignore.bin"), b"ignore").unwrap();
        std::fs::write(research.join("sub").join("b.docx"), b"b").unwrap();
        std::fs::write(research.join("sub").join(".hidden.pdf"), b"hidden").unwrap();

        let request = BatchPrepareRequest {
            files: vec![],
            folders: vec![research.to_string_lossy().into()],
            urls: vec![],
            include_subfolders: true,
            ocr_mode: OcrMode::Adaptive,
            video_visual_analysis: VideoVisualMode::Ocr,
            web_crawl_scope: None,
            max_sublinks: None,
            method: "yt-dlp".into(),
            folder: String::new(),
        };
        let (sources, skipped) = expand_batch_sources(&request).unwrap();
        assert!(skipped.is_empty());
        assert_eq!(sources.len(), 3);
        let names = sources
            .iter()
            .map(|source| {
                (
                    source.path.file_name().unwrap().to_string_lossy().to_string(),
                    source.suffix.clone(),
                )
            })
            .collect::<Vec<_>>();
        assert!(names.contains(&("a.pdf".into(), "Research".into())));
        assert!(names.contains(&("notes.txt".into(), "Research".into())));
        assert!(names.contains(&("b.docx".into(), "Research/sub".into())));

        let shallow = BatchPrepareRequest {
            files: vec![],
            folders: vec![research.to_string_lossy().into()],
            include_subfolders: false,
            ..request.clone()
        };
        let (sources, _) = expand_batch_sources(&shallow).unwrap();
        assert_eq!(sources.len(), 2);
        assert!(sources.iter().all(|source| !source.path.ends_with("b.docx")));

        let individual = BatchPrepareRequest {
            files: vec![research.join("a.pdf").to_string_lossy().into()],
            folders: vec![],
            urls: vec![],
            include_subfolders: true,
            ocr_mode: OcrMode::Adaptive,
            video_visual_analysis: VideoVisualMode::Ocr,
            web_crawl_scope: None,
            max_sublinks: None,
            method: "yt-dlp".into(),
            folder: String::new(),
        };
        let (sources, _) = expand_batch_sources(&individual).unwrap();
        assert_eq!(sources.len(), 1);
        assert!(sources[0].suffix.is_empty());
    }
    #[test]
    fn import_requests_accept_new_modes_and_legacy_ocr_values() {
        use crate::knowledge::documents::{BatchPrepareRequest, OcrMode, PrepareRequest, VideoVisualMode};
        let single: PrepareRequest = serde_json::from_value(serde_json::json!({
            "kind": "file",
            "value": "paper.pdf",
            "method": "yt-dlp",
            "ocrMode": "on",
            "videoVisualAnalysis": "ocr_and_vision"
        }))
        .unwrap();
        assert_eq!(single.ocr_mode, OcrMode::On);
        assert_eq!(single.video_visual_analysis, VideoVisualMode::OcrAndVision);
        assert_eq!(single.ocr_mode.canonical(), "on");
        assert_eq!(single.video_visual_analysis.canonical(), "ocr_and_vision");

        let vision_only: PrepareRequest = serde_json::from_value(serde_json::json!({
            "kind": "file",
            "value": "clip.mp4",
            "method": "yt-dlp",
            "videoVisualAnalysis": "vision"
        }))
        .unwrap();
        assert_eq!(vision_only.video_visual_analysis, VideoVisualMode::Vision);
        assert_eq!(vision_only.video_visual_analysis.canonical(), "vision");
        assert!(vision_only.video_visual_analysis.wants_vision());
        assert!(!vision_only.video_visual_analysis.wants_ocr());
        assert!(VideoVisualMode::OcrAndVision.wants_vision());
        assert!(VideoVisualMode::OcrAndVision.wants_ocr());
        assert!(VideoVisualMode::Ocr.wants_ocr());
        assert!(!VideoVisualMode::Ocr.wants_vision());
        assert_eq!(
            VideoVisualMode::parse("ai_vision"),
            Some(VideoVisualMode::Vision)
        );

        let legacy: PrepareRequest = serde_json::from_value(serde_json::json!({
            "kind": "file",
            "value": "paper.pdf",
            "method": "yt-dlp",
            "ocr": "N"
        }))
        .unwrap();
        assert_eq!(legacy.ocr_mode, OcrMode::Off);
        assert_eq!(legacy.video_visual_analysis, VideoVisualMode::Ocr);

        let defaulted: PrepareRequest = serde_json::from_value(serde_json::json!({
            "kind": "url",
            "value": "https://youtu.be/x",
            "method": "yt-dlp"
        }))
        .unwrap();
        assert_eq!(defaulted.ocr_mode, OcrMode::Adaptive);
        assert_eq!(defaulted.video_visual_analysis, VideoVisualMode::Ocr);
        assert_eq!(
            parse_web_crawl_scope(defaulted.web_crawl_scope.as_deref()).unwrap(),
            WebCrawlScope::Single
        );
        assert_eq!(effective_max_sublinks(defaulted.max_sublinks), 15);

        let crawled: PrepareRequest = serde_json::from_value(serde_json::json!({
            "kind": "url",
            "value": "https://example.com/guide",
            "method": "yt-dlp",
            "webCrawlScope": "sublinks",
            "maxSublinks": 99
        }))
        .unwrap();
        assert_eq!(crawled.web_crawl_scope.as_deref(), Some("sublinks"));
        assert_eq!(
            parse_web_crawl_scope(crawled.web_crawl_scope.as_deref()).unwrap(),
            WebCrawlScope::Sublinks
        );
        assert_eq!(effective_max_sublinks(crawled.max_sublinks), 30);
        let zero: PrepareRequest = serde_json::from_value(serde_json::json!({
            "kind": "url",
            "value": "https://example.com/guide",
            "method": "yt-dlp",
            "webCrawlScope": "sublinks",
            "maxSublinks": 0
        }))
        .unwrap();
        assert_eq!(effective_max_sublinks(zero.max_sublinks), 1);

        let batch: BatchPrepareRequest = serde_json::from_value(serde_json::json!({
            "files": ["a.pdf"],
            "folders": ["C:\\Docs"],
            "urls": ["https://youtu.be/x", "https://example.com/article"],
            "method": "yt-dlp",
            "ocrMode": "off",
            "videoVisualAnalysis": "off",
            "webCrawlScope": "sublinks",
            "maxSublinks": 7
        }))
        .unwrap();
        assert_eq!(batch.ocr_mode, OcrMode::Off);
        assert_eq!(batch.video_visual_analysis, VideoVisualMode::Off);
        assert_eq!(batch.urls.len(), 2);
        assert_eq!(batch.web_crawl_scope.as_deref(), Some("sublinks"));
        assert_eq!(effective_max_sublinks(batch.max_sublinks), 7);
        assert!(batch.include_subfolders);
        let invalid_scope: BatchPrepareRequest = serde_json::from_value(serde_json::json!({
            "files": [],
            "urls": ["https://example.com/a"],
            "method": "yt-dlp",
            "webCrawlScope": "everything"
        }))
        .unwrap();
        assert!(parse_web_crawl_scope(invalid_scope.web_crawl_scope.as_deref()).is_err());

        let legacy_batch: BatchPrepareRequest = serde_json::from_value(serde_json::json!({
            "files": ["a.pdf"],
            "method": "yt-dlp",
            "ocr": "O"
        }))
        .unwrap();
        assert_eq!(legacy_batch.ocr_mode, OcrMode::On);
        assert_eq!(legacy_batch.video_visual_analysis, VideoVisualMode::Ocr);

        for (raw, expected) in [("A", OcrMode::Adaptive), ("O", OcrMode::On), ("N", OcrMode::Off)] {
            assert_eq!(OcrMode::parse(raw), Some(expected));
        }
        assert!(serde_json::from_value::<BatchPrepareRequest>(serde_json::json!({
            "files": ["a.pdf"],
            "method": "yt-dlp",
            "ocrMode": "sometimes"
        }))
        .is_err());
        let invalid_video_visual = match serde_json::from_value::<PrepareRequest>(
            serde_json::json!({
                "kind": "file",
                "value": "a.pdf",
                "method": "yt-dlp",
                "videoVisualAnalysis": "deep"
            }),
        ) {
            Ok(_) => panic!("invalid videoVisualAnalysis should be rejected"),
            Err(error) => error.to_string(),
        };
        assert!(
            invalid_video_visual.contains(
                "Invalid videoVisualAnalysis 'deep'. Use 'off', 'ocr', 'vision', or 'ocr_and_vision'."
            ),
            "{invalid_video_visual}"
        );
    }
    #[test]
    fn batch_join_keeps_relative_mirror_paths() {
        assert_eq!(batch_join("Imported", "Research/Papers"), "Imported/Research/Papers");
        assert_eq!(batch_join("", "Research"), "Research");
        assert_eq!(batch_join("Imported", ""), "Imported");
        assert_eq!(batch_join("Imported/", ""), "Imported");
    }
    #[test]
    fn batch_plans_create_mirrored_folders_on_commit() {
        let (_d, db, s) = fixture();
        let c = &db.conn;
        let doc = document(&s, "Intro\n\n## Alpha\n\nFirst");
        let source = PreparedBatchSource {
            index: 1,
            path: s.root.join("original.txt"),
            source: s.root.join("original.txt").to_string_lossy().into(),
            title: "Q1".into(),
            source_hash: doc.source.content_hash.clone(),
            plan_folder: "Imported/Research/Papers".into(),
            plan_name: "Q1".into(),
            staged_stem: "0001__Q1".into(),
            text_direct: true,
            was_cached: false,
            is_url: false,
            document: None,
        };
        let p = create_batch_plan(c, &s, &doc, &source, "batch-1", "Research", "runtime")
            .unwrap();
        assert_eq!(p.options.folder, "Imported/Research/Papers");
        assert_eq!(p.batch_id.as_deref(), Some("batch-1"));
        assert_eq!(p.batch_index, Some(1));
        publish(c, &s, &p);
        assert!(s.root.join("Imported/Research/Papers/Q1.md").is_file());
    }
    #[test]
    fn imports_validate_an_existing_destination_folder_on_every_refresh() {
        let (_d, db, s) = fixture();
        let c = &db.conn;
        let doc = document(&s, "Intro\n\n## Alpha\n\nFirst");
        store_document(c, &s, &doc, "runtime").unwrap();
        let mut p = Plan {
            id: uuid::Uuid::new_v4().to_string(),
            revision: doc.revision.clone(),
            document_id: doc.id.clone(),
            generation: s.generation.clone(),
            token: String::new(),
            options: ImportOptions {
                require_existing_folder: true,
                name: "Imported".into(),
                folder: "Chosen".into(),
                split_level: Some(2),
                keep_source: false,
                separate_copy: false,
                excluded_outputs: vec![],
            },
            outputs: vec![],
            retained: vec![],
            source_copy: None,
            batch_id: None,
            batch_label: None,
            batch_index: None,
        };
        // A selected folder that is not (or no longer) available fails the
        // preview instead of silently importing into the vault root.
        let error = regenerate(c, &s, &mut p, &doc).unwrap_err();
        assert!(error.contains("Destination folder is unavailable"));
        std::fs::create_dir_all(s.root.join("Chosen")).unwrap();
        regenerate(c, &s, &mut p, &doc).unwrap();
        assert!(p
            .outputs
            .iter()
            .all(|o| crate::path_util::relative_to(&s.root, Path::new(&o.path))
                .is_some_and(|relative| relative.starts_with("Chosen"))));
        std::fs::remove_dir_all(s.root.join("Chosen")).unwrap();
        assert!(regenerate(c, &s, &mut p, &doc).is_err());
        // Plans that never selected a folder keep creating their historical destination.
        p.options.require_existing_folder = false;
        p.options.folder = "Imported folder".into();
        regenerate(c, &s, &mut p, &doc).unwrap();
    }
    #[test]
    fn reviewed_split_identity_provenance_restart_and_batch_undo() {
        let (_d, db, s) = fixture();
        let c = &db.conn;
        let doc = document(&s, "Intro 🦀\n\n## Alpha\n\nFirst\n\n## Beta\n\nSecond");
        let p = plan(c, &s, &doc);
        assert_eq!(p.outputs.len(), 3);
        assert!(!Path::new(&p.outputs[0].path).exists());
        super::super::jobs::recover(c).unwrap();
        assert_eq!(
            c.query_row(
                "SELECT state FROM knowledge_jobs WHERE id=?1",
                [&p.id],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "waiting_for_approval"
        );
        let id = publish(c, &s, &p);
        recover_batches(c, &s).unwrap();
        assert!(operation_views(c, &s).unwrap()[0].undo_available);
        let provenance: i64 = c
            .query_row("SELECT count(*) FROM document_block_sources", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(provenance >= 5);
        let before = output_rows(c, &s, &doc.id).unwrap();
        let revised = document(
            &s,
            "Intro 🦀\n\n## Alpha\n\nFirst revised\n\n## Beta\n\nSecond",
        );
        let p2 = plan(c, &s, &revised);
        assert!(p2.outputs.iter().all(|o| o.conflict.is_none()));
        let id2 = publish(c, &s, &p2);
        let after = output_rows(c, &s, &doc.id).unwrap();
        assert!(before
            .iter()
            .zip(&after)
            .all(|(a, b)| a.note_id == b.note_id));
        undo_import(c, &s, &id2).unwrap();
        assert_eq!(
            std::fs::read_to_string(&p.outputs[1].path).unwrap(),
            p.outputs[1].output.markdown
        );
        // A previous operation's physical postimage has been superseded by reimport.
        assert!(undo_import(c, &s, &id).is_err());
        assert!(undo_import(c, &s, &id2).is_err());
    }
    #[test]
    fn edited_moved_deleted_replaced_and_occupied_outputs_block_whole_plan() {
        for action in ["edit", "move", "delete", "replace"] {
            let (_d, db, s) = fixture();
            let c = &db.conn;
            let doc = document(&s, "Intro\n\n## One\n\nBody");
            let p = plan(c, &s, &doc);
            let id = publish(c, &s, &p);
            let path = &p.outputs[1].path;
            match action {
                "edit" => std::fs::write(path, "User changes").unwrap(),
                "move" => std::fs::rename(path, s.root.join("moved.md")).unwrap(),
                "delete" => std::fs::remove_file(path).unwrap(),
                _ => operations::atomic_write(
                    Path::new(path),
                    p.outputs[1].output.markdown.as_bytes(),
                    false,
                )
                .unwrap(),
            }
            let again = plan(c, &s, &doc);
            assert!(again.outputs[1].conflict.is_some(), "{action}");
            assert!(begin_batch(c, &s, &again).is_err());
            assert!(undo_import(c, &s, &id).is_err());
            assert!(Path::new(&p.outputs[0].path).is_file());
            let mut separate = again;
            separate.options.separate_copy = true;
            separate.options.name = "Separate".into();
            regenerate(c, &s, &mut separate, &doc).unwrap();
            assert!(separate.outputs.iter().all(|o| o.conflict.is_none()));
        }
        let (_d, db, s) = fixture();
        let doc = document(&s, "Intro");
        let p = plan(&db.conn, &s, &doc);
        std::fs::create_dir_all(Path::new(&p.outputs[0].path).parent().unwrap()).unwrap();
        std::fs::write(&p.outputs[0].path, "Unrelated").unwrap();
        assert!(begin_batch(&db.conn, &s, &p).is_err());
        assert_eq!(
            std::fs::read_to_string(&p.outputs[0].path).unwrap(),
            "Unrelated"
        );
    }
    #[test]
    fn publication_failures_retain_evidence_and_do_not_replay() {
        let (_d, db, s) = fixture();
        let c = &db.conn;
        let doc = document(&s, "Intro\n\n## One\n\nBody");
        let p = plan(c, &s, &doc);
        let (id, b) = begin_batch(c, &s, &p).unwrap();
        let mut count = 0;
        assert!(apply_batch(c, &s, &id, &b, || {
            count += 1;
            if count == 2 {
                Err("Injected cancellation".into())
            } else {
                Ok(())
            }
        }, |_, _, _| {})
        .is_err());
        recover_batches(c, &s).unwrap();
        assert!(Path::new(&p.outputs[0].path).is_file());
        assert!(!Path::new(&p.outputs[1].path).exists());
        assert_eq!(
            operation_views(c, &s).unwrap()[0].state,
            "recovery_required"
        );
        let json: String = c
            .query_row(
                "SELECT payload FROM document_import_batches WHERE id=?1",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(json.contains("Body"));
    }
    #[test]
    fn reconciliation_failure_is_recoverable_and_cannot_adopt_external_edits() {
        let (_d, db, s) = fixture();
        let c = &db.conn;
        let doc = document(&s, "Intro");
        let p = plan(c, &s, &doc);
        let (id, b) = begin_batch(c, &s, &p).unwrap();
        c.execute_batch("CREATE TRIGGER fail_mapping BEFORE INSERT ON document_outputs BEGIN SELECT RAISE(FAIL,'injected'); END").unwrap();
        assert!(apply_batch(c, &s, &id, &b, || Ok(()), |_, _, _| {}).is_err());
        c.execute_batch("DROP TRIGGER fail_mapping").unwrap();
        recover_batches(c, &s).unwrap();
        assert!(operation_views(c, &s).unwrap()[0].undo_available);
        std::fs::write(&p.outputs[0].path, "External edit").unwrap();
        assert!(finish_import(c, &s, &b).is_err());
        assert!(undo_import(c, &s, &id).is_err());
    }
    #[test]
    fn cache_verification_quota_pins_and_revision_identity() {
        let (_d, db, s) = fixture();
        let c = &db.conn;
        let d = document(&s, "First");
        store_document(c, &s, &d, "runtime").unwrap();
        assert_eq!(
            load_document(c, &s, &d.revision).unwrap().markdown(),
            "First"
        );
        let path: String = c
            .query_row(
                "SELECT artifact FROM document_revisions WHERE revision=?1",
                [&d.revision],
                |r| r.get(0),
            )
            .unwrap();
        std::fs::write(&path, b"corrupt").unwrap();
        assert!(load_document(c, &s, &d.revision)
            .unwrap_err()
            .starts_with("CACHE_CORRUPT"));
        store_document(c, &s, &d, "runtime").unwrap();
        let other = document(&s, "Second");
        let p = plan(c, &s, &other);
        evict_to(c, &s, 0).unwrap();
        assert!(load_document(c, &s, &d.revision).is_err());
        assert!(load_document(c, &s, &p.revision).is_ok());
        let id = publish(c, &s, &p);
        evict_to(c, &s, 0).unwrap();
        assert!(load_document(c, &s, &p.revision).is_ok());
        undo_import(c, &s, &id).unwrap();
        assert!(load_document(c, &s, &p.revision).is_ok());
        let changed = PrismDocument::new(
            d.title.clone(),
            Source {
                locator: "/another.txt".into(),
                ..d.source.clone()
            },
            d.extractor.clone(),
            d.extractor_version.clone(),
            d.settings_fingerprint.clone(),
            vec![Fragment {
                markdown: "First".into(),
                location: None,
            }],
        );
        assert_ne!(changed.revision, d.revision);
    }
    #[test]
    fn batch_undo_blocks_unexpected_files_and_explicit_recovery_rolls_back_partial_publication() {
        let (_d, db, s) = fixture();
        let c = &db.conn;
        let doc = document(&s, "Intro\n\n## One\n\nBody");
        let p = plan(c, &s, &doc);
        let (id, b) = begin_batch(c, &s, &p).unwrap();
        let mut calls = 0;
        assert!(apply_batch(c, &s, &id, &b, || {
            calls += 1;
            if calls == 2 {
                Err("injected".into())
            } else {
                Ok(())
            }
        }, |_, _, _| {})
        .is_err());
        recover_batches(c, &s).unwrap();
        rollback_interrupted(c, &s, &id).unwrap();
        assert!(p.outputs.iter().all(|o| !Path::new(&o.path).exists()));
        let mut next = plan(c, &s, &doc);
        next.options.folder = "Another folder".into();
        regenerate(c, &s, &mut next, &doc).unwrap();
        let id = publish(c, &s, &next);
        std::fs::write(s.root.join("Another folder/user-file.txt"), "User content").unwrap();
        assert!(undo_import(c, &s, &id).is_err());
        assert!(next.outputs.iter().all(|o| Path::new(&o.path).is_file()));
    }
    #[test]
    fn stale_session_refresh_and_retained_outputs() {
        let (_d, db, s) = fixture();
        let doc = document(&s, "Intro\n\n## One\n\nFirst\n\n## Two\n\nSecond");
        let p = plan(&db.conn, &s, &doc);
        publish(&db.conn, &s, &p);
        let mut again = plan(&db.conn, &s, &doc);
        again.options.split_level = None;
        regenerate(&db.conn, &s, &mut again, &doc).unwrap();
        assert_eq!(again.retained.len(), 2);
        let restarted = Scope {
            generation: "next-session".into(),
            ..s.clone()
        };
        assert!(summary(&again, "review", &restarted).needs_refresh);
        let old_token = again.token.clone();
        regenerate(&db.conn, &restarted, &mut again, &doc).unwrap();
        assert_ne!(old_token, again.token);
        assert!(!summary(&again, "review", &restarted).needs_refresh);
    }
    #[test]
    fn crawl_url_prefilter_rejects_chrome_assets_and_strips_tracking() {
        let base = reqwest::Url::parse("https://example.test/guide/start").unwrap();
        let ok = filter_crawl_candidate_url(
            &base,
            "/articles/cells?utm_source=feed&id=7&fbclid=x#section",
        )
        .expect("clean same-host article URL");
        assert_eq!(ok.as_str(), "https://example.test/articles/cells?id=7");
        assert!(filter_crawl_candidate_url(&base, "https://other.test/a").is_none());
        assert!(filter_crawl_candidate_url(&base, "javascript:alert(1)").is_none());
        for path in [
            "/login",
            "/signup",
            "/register",
            "/privacy",
            "/terms",
            "/cookie-policy",
            "/pricing",
            "/cart",
            "/search?q=x",
            "/tag/biology",
            "/author/me",
            "/wp-admin/options",
            "/account/settings",
            "/legal/notice",
            "/auth/callback",
        ] {
            assert!(
                filter_crawl_candidate_url(&base, path).is_none(),
                "{path} should be rejected"
            );
        }
        for path in [
            "/style.css",
            "/app.js",
            "/logo.svg",
            "/archive.zip",
            "/favicon.ico",
            "/font.woff2",
            "/font.woff",
            "/photo.png",
            "/photo.jpg",
            "/paper.pdf",
        ] {
            assert!(
                filter_crawl_candidate_url(&base, path).is_none(),
                "{path} should be rejected"
            );
        }
    }
    #[test]
    fn crawl_meaningful_gate_rejects_thin_and_link_list_pages() {
        let prose = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu ".repeat(12);
        assert!(crawl_page_word_count(&prose) >= CRAWL_MIN_WORDS);
        assert!(is_meaningful_crawl_page(&prose));
        assert!(!is_meaningful_crawl_page("Only a few words."));
        let mut directory = format!("{prose}\n\n");
        for index in 0..12 {
            directory.push_str(&format!("- [Page {index}](https://example.test/p{index})\n"));
        }
        assert!(crawl_page_word_count(&directory) >= CRAWL_MIN_WORDS);
        assert!(
            crawl_link_list_ratio(&directory) > CRAWL_MAX_LINK_LIST_RATIO,
            "ratio was {}",
            crawl_link_list_ratio(&directory)
        );
        assert!(!is_meaningful_crawl_page(&directory));
    }
    #[test]
    fn crawl_chunks_respect_heading_budget_overlap_and_prefix() {
        let mut markdown = String::from("# Main\n\n## Alpha\n\n");
        markdown.push_str(&"alpha cell membrane transport ".repeat(220));
        markdown.push_str("\n\n## Beta\n\n");
        markdown.push_str(&"beta mitochondria atp energy ".repeat(220));
        let inputs = embedding_chunk_inputs("Seed Title", &markdown);
        assert!(inputs.len() >= 2, "expected multiple chunks, got {}", inputs.len());
        assert!(inputs.len() <= EMBED_MAX_CHUNKS_PER_PAGE);
        for input in &inputs {
            assert!(
                input.starts_with("title: Seed Title | text: "),
                "missing EmbeddingGemma prefix: {input:?}"
            );
            assert!(
                input.chars().count() <= EMBED_MAX_INPUT_CHARS,
                "chunk exceeded char budget: {}",
                input.chars().count()
            );
            assert!(
                input.chars().count() <= 4_800,
                "chunk exceeded target 3,600-4,800 char range"
            );
            assert!(
                approx_token_count(input) <= EMBED_CONTEXT_TOKENS,
                "chunk exceeded 2,048 token window (~{} tokens)",
                approx_token_count(input)
            );
        }
        assert!(inputs.iter().any(|input| input.contains("Alpha")));
        assert!(inputs.iter().any(|input| input.contains("Beta")));

        // Oversized blocks split into windows with ~400-char overlap.
        let huge = "word ".repeat(12_000);
        let huge_inputs = embedding_chunk_inputs("Big Page", &huge);
        assert_eq!(huge_inputs.len(), EMBED_MAX_CHUNKS_PER_PAGE);
        for input in &huge_inputs {
            assert!(approx_token_count(input) <= EMBED_CONTEXT_TOKENS);
            assert!(input.chars().count() <= EMBED_MAX_INPUT_CHARS);
        }
        let tail: String = huge_inputs[0]
            .chars()
            .rev()
            .take(40)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        assert!(
            huge_inputs[1].contains(&tail),
            "consecutive chunks should share ~400 chars of overlap"
        );
    }
    #[test]
    fn semantic_score_is_six_tenths_max_plus_four_tenths_top2_mean() {
        let seed = vec![vec![1.0f32, 0.0]];
        let candidate = vec![
            vec![0.9f32, (1.0 - 0.81f32).sqrt()],
            vec![0.5f32, (1.0 - 0.25f32).sqrt()],
            vec![0.0f32, 1.0],
        ];
        let score = semantic_sublink_score(&seed, &candidate);
        let expected = 0.6 * 0.9 + 0.4 * ((0.9 + 0.5) / 2.0);
        assert!(
            (score - expected).abs() < 1e-5,
            "expected {expected}, got {score}"
        );
        // Selection threshold (0.52), descending order, and max cap.
        let low = vec![vec![0.3f32, (1.0 - 0.09f32).sqrt()]];
        let best = vec![
            vec![0.95f32, (1.0 - 0.9025f32).sqrt()],
            vec![0.91f32, (1.0 - 0.8281f32).sqrt()],
        ];
        let selected = select_semantic_sublinks(
            &seed,
            vec![
                ("https://example.test/low".into(), low),
                ("https://example.test/mid".into(), candidate),
                ("https://example.test/best".into(), best),
            ],
            1,
        );
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].0, "https://example.test/best");
        assert!(selected[0].1 > 0.9);
        let all = select_semantic_sublinks(
            &seed,
            vec![
                (
                    "https://example.test/low".into(),
                    vec![vec![0.3f32, (1.0 - 0.09f32).sqrt()]],
                ),
                (
                    "https://example.test/mid".into(),
                    vec![
                        vec![0.9f32, (1.0 - 0.81f32).sqrt()],
                        vec![0.5f32, (1.0 - 0.25f32).sqrt()],
                    ],
                ),
            ],
            10,
        );
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, "https://example.test/mid");
    }
    #[test]
    fn tfidf_fallback_prefers_overlap_and_is_thresholded() {
        let seed = "Mitochondria produce ATP through oxidative phosphorylation in cells.";
        let related =
            "Oxidative phosphorylation inside mitochondria generates ATP for cellular work.";
        let unrelated = "The Roman empire built roads and aqueducts across the Mediterranean.";
        let scores = tfidf_similarities(seed, &[related, unrelated]);
        assert_eq!(scores.len(), 2);
        assert!(scores[0] > scores[1], "scores: {scores:?}");
        assert!(scores[0] >= SUBLINK_TFIDF_THRESHOLD);
        assert!(scores[1] < SUBLINK_TFIDF_THRESHOLD);
        assert!(SUBLINK_FALLBACK_WARNING.contains("EmbeddingGemma"));
        assert!(SUBLINK_FALLBACK_WARNING.contains("TF-IDF"));
    }
    #[test]
    fn mixed_youtube_webpage_and_local_batch_request_is_supported() {
        let request: BatchPrepareRequest = serde_json::from_value(serde_json::json!({
            "files": ["C:\\Docs\\paper.pdf"],
            "folders": ["C:\\Docs\\videos"],
            "urls": [
                "https://www.youtube.com/watch?v=abc123",
                "https://example.com/articles/cells",
                "https://example.com/articles/atp"
            ],
            "includeSubfolders": true,
            "method": "yt-dlp",
            "folder": "Imports",
            "webCrawlScope": "sublinks",
            "maxSublinks": 15
        }))
        .unwrap();
        assert_eq!(request.files.len(), 1);
        assert_eq!(request.folders.len(), 1);
        assert_eq!(request.urls.len(), 3);
        assert_eq!(request.web_crawl_scope.as_deref(), Some("sublinks"));
        assert_eq!(effective_max_sublinks(request.max_sublinks), 15);
        let youtube = reqwest::Url::parse(&request.urls[0]).unwrap();
        assert!(is_youtube_url(&youtube));
        assert!(!is_web_page_url(&request.urls[0]));
        let webpage = reqwest::Url::parse(&request.urls[1]).unwrap();
        assert!(!is_youtube_url(&webpage));
        assert!(is_web_page_url(&request.urls[1]));
        assert_eq!(
            web_page_display_title(&webpage, "Web Page"),
            "cells"
        );
        assert_eq!(
            web_page_display_title(&webpage, "Cell Biology"),
            "Cell Biology"
        );
    }
    #[test]
    fn combined_crawl_document_stages_seed_and_subpages_with_fallback_warning() {
        let seed = CrawledPage {
            url: "https://example.test/guide".into(),
            title: "Guide".into(),
            markdown: "# Guide\n\nSeed page body.".into(),
            score: 1.0,
        };
        let sub = CrawledPage {
            url: "https://example.test/guide/cells".into(),
            title: "Cells".into(),
            markdown: "Cell membrane details.".into(),
            score: 0.66,
        };
        let warnings = vec![SUBLINK_FALLBACK_WARNING.to_string()];
        let combined = combined_web_crawl_document(
            &[seed.clone(), sub.clone()],
            "https://example.test/guide",
            "settings",
            &warnings,
        );
        let markdown = combined.markdown();
        assert!(markdown.contains("Seed page body."));
        assert!(markdown.contains("## Cells"));
        assert!(markdown.contains("https://example.test/guide/cells"));
        assert!(combined
            .warnings
            .iter()
            .any(|warning| warning == SUBLINK_FALLBACK_WARNING));
        assert!(combined
            .warnings
            .iter()
            .any(|warning| warning.contains("web snapshot")));
        assert_eq!(combined.source.locator, "https://example.test/guide");
        assert_eq!(combined.blocks[0].location.as_ref().and_then(|location| location.url.as_deref()), Some("https://example.test/guide"));
        let single = web_page_document(&sub, &sub.url, "settings", &warnings, Some("Cells".into()));
        assert_eq!(single.title, "Cells");
        assert_eq!(single.source.locator, "https://example.test/guide/cells");
        assert!(single
            .warnings
            .iter()
            .any(|warning| warning == SUBLINK_FALLBACK_WARNING));
    }
}

fn list_note_document_sources_inner(
    app: tauri::AppHandle,
    path: String,
    offset: Option<usize>,
) -> Result<serde_json::Value, String> {
    let s = super::current(&app)?;
    let c = crate::db::init_db(&app)?;
    let offset = offset.unwrap_or(0).min(i64::MAX as usize) as i64;
    let total:i64=c.query_row("SELECT count(*) FROM document_block_sources p JOIN knowledge_blocks b ON b.id=p.block_id JOIN knowledge_notes n ON n.id=b.note_id WHERE n.vault_id=?1 AND n.path=?2 AND n.deleted=0 AND b.deleted=0",params![s.vault_id,path],|r|r.get(0)).map_err(err)?;
    let mut q=c.prepare("SELECT b.id,substr(b.text,1,160),b.start_line FROM document_block_sources p JOIN knowledge_blocks b ON b.id=p.block_id JOIN knowledge_notes n ON n.id=b.note_id WHERE n.vault_id=?1 AND n.path=?2 AND n.deleted=0 AND b.deleted=0 ORDER BY b.ordinal LIMIT 100 OFFSET ?3").map_err(err)?;
    let entries=q.query_map(params![s.vault_id,path,offset],|r|Ok(serde_json::json!({"blockId":r.get::<_,String>(0)?,"excerpt":r.get::<_,String>(1)?,"line":r.get::<_,i64>(2)?}))).map_err(err)?.collect::<Result<Vec<_>,_>>().map_err(err)?;
    Ok(serde_json::json!({"entries":entries,"offset":offset,"total":total}))
}

/// Explicit recovery only: first validate every recorded file, then reverse known
/// published children. Missing/unpublished children are never replayed.
fn rollback_interrupted(c: &Connection, s: &Scope, id: &str) -> Result<(), String> {
    operations::recover(c, s)?;
    let (state, json): (String, String) = c
        .query_row(
            "SELECT state,payload FROM document_import_batches WHERE id=?1 AND vault_id=?2",
            params![id, s.vault_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(err)?;
    if !["recovery_required", "rolling_back"].contains(&state.as_str()) {
        return Err(conflict("Import does not require recovery"));
    }
    let b: Batch = serde_json::from_str(&json).map_err(err)?;
    let mut applied = vec![];
    for (output, child) in b.plan.outputs.iter().zip(&b.children) {
        let mut state: Option<String> = c
            .query_row(
                "SELECT state FROM knowledge_operations WHERE id=?1 AND vault_id=?2",
                params![child, s.vault_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        if state.as_ref().is_some_and(|s| s.contains("recovery")) {
            operations::recheck(c, s, child)?;
            state = c
                .query_row(
                    "SELECT state FROM knowledge_operations WHERE id=?1",
                    [child],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)?;
        }
        match state.as_deref(){
   Some("applied")=>{operations::check_undo(c,s,child)?;applied.push(child);},
   None|Some("aborted")=>operations::verify(s,output.mutation.as_ref().ok_or("Missing recovery evidence")?,false,true)?,
   Some("undone")=>operations::check_restored(c,s,child)?,
   _=>return Err("RECOVERY_REQUIRED: Ambiguous file state. Recovery data is retained; resolve changed files before rolling back.".into()),
  }
    }
    set_batch(c, id, "rolling_back", None)?;
    let result = (|| {
        for child in applied.iter().rev() {
            operations::undo(c, s, child)?;
        }
        restore_mappings(c, s, &b)?;
        c.execute(
            "UPDATE knowledge_jobs SET state='cancelled',error=NULL WHERE id=?1",
            [&b.plan.id],
        )
        .map_err(err)?;
        super::jobs::mark_job_cancelled(&b.plan.id);
        set_batch(c, id, "undone", None)
    })();
    if let Err(e) = result {
        set_batch(c, id, "recovery_required", Some(&e))?;
        return Err(format!("RECOVERY_REQUIRED: {e}"));
    }
    Ok(())
}
fn recover_document_import_inner(app: tauri::AppHandle, id: String) -> Result<(), String> {
    let _guard = operations::lock()?;
    let s = super::current(&app)?;
    let c = crate::db::init_db(&app)?;
    let operation:String=c.query_row("SELECT id FROM document_import_batches WHERE vault_id=?1 AND json_extract(payload,'$.plan.id')=?2 AND state IN ('recovery_required','rolling_back') ORDER BY rowid DESC LIMIT 1",params![s.vault_id,id],|r|r.get(0)).map_err(err)?;
    rollback_interrupted(&c, &s, &operation)?;
    super::emit(&app, &c, &s.vault_id, "document_import_rolled_back", &id)
}

#[tauri::command]
pub async fn list_document_imports(app: tauri::AppHandle) -> Result<Vec<ImportSummary>, String> {
    tauri::async_runtime::spawn_blocking(move || list_document_imports_inner(app))
        .await
        .map_err(err)?
}

#[tauri::command]
pub async fn get_document_preview(
    app: tauri::AppHandle,
    id: String,
    offset: Option<usize>,
    limit: Option<usize>,
    content_offset: Option<usize>,
) -> Result<Preview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        get_document_preview_inner(app, id, offset, limit, content_offset)
    })
    .await
    .map_err(err)?
}

#[tauri::command]
pub async fn update_document_import(
    app: tauri::AppHandle,
    id: String,
    options: ImportOptions,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || update_document_import_inner(app, id, options))
        .await
        .map_err(err)?
}

#[tauri::command]
pub async fn commit_document_import(
    app: tauri::AppHandle,
    id: String,
    token: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || commit_document_import_inner(app, id, token))
        .await
        .map_err(err)?
}

#[tauri::command]
pub async fn get_document_source(
    app: tauri::AppHandle,
    block_id: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || get_document_source_inner(app, block_id))
        .await
        .map_err(err)?
}

#[tauri::command]
pub async fn open_document_source(app: tauri::AppHandle, block_id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || open_document_source_inner(app, block_id))
        .await
        .map_err(err)?
}

#[tauri::command]
pub async fn list_note_document_sources(
    app: tauri::AppHandle,
    path: String,
    offset: Option<usize>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        list_note_document_sources_inner(app, path, offset)
    })
    .await
    .map_err(err)?
}

#[tauri::command]
pub async fn recover_document_import(app: tauri::AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || recover_document_import_inner(app, id))
        .await
        .map_err(err)?
}
