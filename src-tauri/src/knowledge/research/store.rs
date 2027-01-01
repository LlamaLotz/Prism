//! Content-addressed research cache and promoted web snapshots.
use crate::knowledge::operations;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::dedupe::sha256_hex;

pub(crate) const EXTRACTOR: &str = "prism-html-v1";
/// A page found by research: its key is its address, not its text.
pub(crate) const PAGE_EXTRACTOR: &str = "prism-page-v1";
/// Only the passages a search returned; the page could not be read.
pub(crate) const PASSAGES_EXTRACTOR: &str = "prism-passages-v1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SourceMeta {
    pub url: String,
    pub title: String,
    pub fetched_at: i64,
    pub content_type: String,
    pub extractor: String,
    pub hash: String,
}

pub(crate) fn research_root(root: &Path) -> PathBuf {
    root.join(".prism/research")
}
pub(crate) fn cache_dir(root: &Path) -> PathBuf {
    research_root(root).join("cache")
}
pub(crate) fn sources_dir(root: &Path) -> PathBuf {
    research_root(root).join("sources")
}
pub(crate) fn sessions_dir(root: &Path) -> PathBuf {
    research_root(root).join("sessions")
}

fn ensure_dir(root: &Path, dir: &Path) -> Result<(), String> {
    operations::validate(root, dir)?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())
}

pub(crate) fn valid_sha(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn web_key(sha: &str) -> String {
    format!("web:{sha}")
}

/// Extracts the content hash from a `web:<sha256>` source key.
pub(crate) fn key_sha(key: &str) -> Option<&str> {
    let sha = key.strip_prefix("web:")?;
    valid_sha(sha).then_some(sha)
}

fn paths(dir: &Path, sha: &str) -> (PathBuf, PathBuf) {
    (dir.join(format!("{sha}.md")), dir.join(format!("{sha}.json")))
}

fn write_bytes(root: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    operations::validate(root, path)?;
    if let Some(parent) = path.parent() {
        ensure_dir(root, parent)?;
    }
    operations::atomic_write(path, bytes, false)
}

fn matches_key(meta: &SourceMeta, text: &str) -> bool {
    if matches!(meta.extractor.as_str(), PAGE_EXTRACTOR | PASSAGES_EXTRACTOR) {
        super::rank::url_key(&meta.url) == web_key(&meta.hash)
    } else {
        sha256_hex(text) == meta.hash
    }
}

fn read_pair(dir: &Path, sha: &str) -> Option<(SourceMeta, String)> {
    if !valid_sha(sha) {
        return None;
    }
    let (text_path, meta_path) = paths(dir, sha);
    let text = std::fs::read_to_string(text_path).ok()?;
    let raw = std::fs::read_to_string(meta_path).ok()?;
    let meta: SourceMeta = serde_json::from_str(&raw).ok()?;
    if meta.hash != sha || !matches_key(&meta, &text) {
        return None;
    }
    // Earlier versions stored bot checks as pages.
    if meta.extractor != PASSAGES_EXTRACTOR && super::fetch::blocked_page(&meta.title, &text) {
        return None;
    }
    Some((meta, text))
}

fn write_pair(root: &Path, dir: &Path, meta: &SourceMeta, text: &str) -> Result<(), String> {
    if !valid_sha(&meta.hash) || !matches_key(meta, text) {
        return Err("Content hash does not match the extracted text".into());
    }
    if let Some((existing, body)) = read_pair(dir, &meta.hash) {
        if existing == *meta && body == text {
            return Ok(());
        }
    }
    ensure_dir(root, dir)?;
    let (text_path, meta_path) = paths(dir, &meta.hash);
    write_bytes(root, &text_path, text.as_bytes())?;
    let raw = serde_json::to_vec_pretty(meta).map_err(|e| e.to_string())?;
    write_bytes(root, &meta_path, &raw)
}

pub(crate) fn write_cache(root: &Path, meta: &SourceMeta, text: &str) -> Result<(), String> {
    write_pair(root, &cache_dir(root), meta, text)
}

pub(crate) fn cache_source(root: &Path, sha: &str) -> Option<(SourceMeta, String)> {
    read_pair(&cache_dir(root), sha)
}

pub(crate) fn snapshot_source(root: &Path, sha: &str) -> Option<(SourceMeta, String)> {
    read_pair(&sources_dir(root), sha)
}

/// The stored text of a source, if there is any: a snapshot, else the cache.
pub(crate) fn source(root: &Path, sha: &str) -> Option<(SourceMeta, String)> {
    let holds_text = |(meta, text): &(SourceMeta, String)| {
        meta.extractor != PASSAGES_EXTRACTOR || text.contains("\n> ")
    };
    snapshot_source(root, sha)
        .filter(holds_text)
        .or_else(|| cache_source(root, sha).filter(holds_text))
}

pub(crate) fn cache_exists(root: &Path, sha: &str) -> bool {
    cache_source(root, sha).is_some()
}

pub(crate) fn snapshot_exists(root: &Path, sha: &str) -> bool {
    snapshot_source(root, sha).is_some()
}

/// Copies a cache entry into the permanent snapshot store. Snapshot files are
/// what notebook sources resolve; cache entries alone are never sources.
pub(crate) fn promote(root: &Path, sha: &str) -> Result<SourceMeta, String> {
    if let Some((meta, _)) = snapshot_source(root, sha) {
        return Ok(meta);
    }
    let (meta, text) = cache_source(root, sha).ok_or("Source is no longer in the research cache")?;
    write_pair(root, &sources_dir(root), &meta, &text)?;
    Ok(meta)
}

fn older(entry: &std::fs::DirEntry, age: Duration) -> bool {
    entry
        .metadata()
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|elapsed| elapsed >= age)
}

pub(crate) fn has_old_cache(root: &Path, age: Duration) -> bool {
    std::fs::read_dir(cache_dir(root))
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| older(&entry, age))
}

/// Removes cache files older than `age` that no session names. Only files of
/// the research cache folder are touched.
pub(crate) fn prune_cache(root: &Path, used: &HashSet<String>, age: Duration) -> usize {
    let dir = cache_dir(root);
    if operations::validate(root, &dir).is_err() {
        return 0;
    }
    let mut removed = 0;
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let ours = path.extension().is_some_and(|kind| kind == "md" || kind == "json")
            && path.file_stem().and_then(|stem| stem.to_str()).is_some_and(|sha| {
                valid_sha(sha) && !used.contains(sha)
            });
        if ours && older(&entry, age) && entry.file_type().is_ok_and(|kind| kind.is_file()) && std::fs::remove_file(path).is_ok() {
            removed += 1;
        }
    }
    removed
}

pub(crate) struct StoredPreview {
    pub title: String,
    pub text: String,
    pub url: Option<String>,
    pub chars: usize,
}

/// Preview prefers a promoted snapshot and falls back to the discovery cache.
pub(crate) fn preview(root: &Path, key: &str, limit: usize) -> Result<StoredPreview, String> {
    let sha = key_sha(key).ok_or("Preview is only available for web source keys")?;
    let (meta, text) = snapshot_source(root, sha)
        .or_else(|| cache_source(root, sha))
        .ok_or("This web source is not available")?;
    let chars = text.chars().count();
    let text: String = text.chars().take(limit).collect();
    Ok(StoredPreview {
        title: if meta.title.is_empty() {
            meta.url.clone()
        } else {
            meta.title
        },
        text,
        url: Some(meta.url),
        chars,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(text: &str) -> SourceMeta {
        SourceMeta {
            url: "https://example.com/article".into(),
            title: "Example article".into(),
            fetched_at: 1_700_000_000,
            content_type: "text/html; charset=utf-8".into(),
            extractor: EXTRACTOR.into(),
            hash: sha256_hex(text),
        }
    }

    #[test]
    fn a_page_keyed_by_its_address_is_read_and_old_unused_cache_goes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let key = super::super::rank::url_key("https://example.com/article");
        let sha = key_sha(&key).unwrap().to_string();
        let mut page = meta("body");
        page.extractor = PAGE_EXTRACTOR.into();
        page.hash = sha.clone();
        write_cache(root, &page, "body").unwrap();
        promote(root, &sha).unwrap();
        assert_eq!(snapshot_source(root, &sha).unwrap().1, "body");
        // Another address under this key is refused.
        page.url = "https://example.com/other".into();
        assert!(write_cache(root, &page, "body").is_err());

        let kept = meta("kept");
        write_cache(root, &kept, "kept").unwrap();
        std::fs::write(cache_dir(root).join("notes.txt"), "not ours").unwrap();
        let used = HashSet::from([kept.hash.clone()]);
        assert_eq!(prune_cache(root, &used, Duration::from_secs(3600)), 0);
        assert_eq!(prune_cache(root, &used, Duration::ZERO), 2);
        assert!(cache_exists(root, &kept.hash));
        assert!(cache_dir(root).join("notes.txt").is_file());
        assert!(snapshot_exists(root, &sha));
    }

    #[test]
    fn snapshot_metadata_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let text = "Readable article body";
        let meta = meta(text);
        write_cache(root, &meta, text).unwrap();
        let promoted = promote(root, &meta.hash).unwrap();
        assert_eq!(promoted, meta);
        let (read, body) = snapshot_source(root, &meta.hash).unwrap();
        assert_eq!(read, meta);
        assert_eq!(body, text);
        assert!(!cache_exists(root, &"0".repeat(64)));
    }

    #[test]
    fn identical_content_reuses_cache_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let text = "Same extracted content";
        let meta = meta(text);
        write_cache(root, &meta, text).unwrap();
        let path = cache_dir(root).join(format!("{}.md", meta.hash));
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        write_cache(root, &meta, text).unwrap();
        let after = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(before, after);
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    }

    #[test]
    fn preview_prefers_snapshot_and_bounds_text() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let text = "x".repeat(25_000);
        let meta = meta(&text);
        write_cache(root, &meta, &text).unwrap();
        promote(root, &meta.hash).unwrap();
        let preview = preview(root, &web_key(&meta.hash), 20_000).unwrap();
        assert_eq!(preview.chars, 25_000);
        assert_eq!(preview.text.chars().count(), 20_000);
        assert_eq!(preview.url.as_deref(), Some("https://example.com/article"));
    }

    #[test]
    fn a_bot_check_cached_by_an_earlier_version_counts_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let wall = "Please enable JavaScript to proceed. A required part of this site couldn't load.";
        let sha = key_sha(&super::super::rank::url_key("https://example.com/article")).unwrap().to_string();
        let mut page = meta(wall);
        page.extractor = PAGE_EXTRACTOR.into();
        page.hash = sha.clone();
        write_cache(root, &page, wall).unwrap();
        assert!(cache_source(root, &sha).is_none());
        assert!(source(root, &sha).is_none());
        assert!(promote(root, &sha).is_err());
        // A later read replaces it.
        write_cache(root, &page, "The real article.").unwrap();
        assert_eq!(source(root, &sha).unwrap().1, "The real article.");
        // Passages with nothing in them are no text either.
        page.extractor = PASSAGES_EXTRACTOR.into();
        write_cache(root, &page, "The full page could not be read.\n").unwrap();
        assert!(source(root, &sha).is_none());
    }
}
