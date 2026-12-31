mod study;
mod research;
mod note_properties;
mod document_model;
#[cfg(feature = "ingest-rust")]
mod native_ingest;
use rusqlite::params;
use std::fs;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tauri::{Emitter, Manager, Window};
#[cfg(windows)]
use windows_core::Interface;

mod auth;
mod config;
mod db;
mod engine;
mod fonts;
mod graph_api;
mod knowledge;
mod local_llm;
mod offload;
mod mcp_search;
mod relocation;
mod resolver;
pub mod scale_events;
mod search;
pub mod linker;
pub mod menu;
mod path_util;
mod purge;
mod structure;
mod topics;
mod vault_tree;
mod watcher;
#[cfg(test)]
mod scale_bench;

use linker::{LinkMention, LinkerEngine, NoteLinker};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

use crate::engine::embeddings::EmbeddingEngine;

#[derive(serde::Serialize, Clone)]
pub struct WebSearchResult {
    title: String,
    url: String,
    snippet: String,
}
use crate::engine::indexer::{suppress_self_write, SELF_WRITE_MASK_MS};

pub struct LinkerCache {
    pub dictionary: Vec<(String, String)>,
    pub linker: Arc<NoteLinker>,
    pub revision: u64,
}

pub struct AppState {
    pub linker: Mutex<Option<LinkerEngine>>,
    pub db_path: Mutex<Option<String>>,
    pub watcher_path: Mutex<Option<String>>,
    pub watcher_stop: Mutex<Option<oneshot::Sender<()>>>,
    /// Cached embedding-engine initialization result. Both success and failure
    /// are memoized so a broken model isn't re-initialized (and doesn't
    /// re-attempt network downloads) on every scan.
    pub embeddings: Arc<Mutex<Option<Result<Arc<EmbeddingEngine>, String>>>>,
    /// Serializes slow model/HNSW initialization across concurrent callers
    /// without holding `embeddings` — settings saves can lock the slot while a
    /// model is loading.
    pub embeddings_init: Arc<Mutex<()>>,
    /// Serializes all ONNX inference (backfill + per-save embeds). fastembed's
    /// onnxruntime fans out across every core per session, so two concurrent
    /// sessions double the all-core spike; this lock guarantees exactly one
    /// inference job at a time.
    /// Cached Aho-Corasick automaton (NoteLinker) plus the dictionary revision
    /// it was built from. Rebuilt only when a note is created, deleted, renamed
    /// or changes aliases, never on every 800 ms body autosave.
    pub linker_cache: Mutex<Option<LinkerCache>>,
    /// Monotonic dictionary revision bumped on note create/delete/rename and
    /// alias frontmatter changes.
    pub dictionary_revision: AtomicU64,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct Delta {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

impl From<linker::differ::Delta> for Delta {
    fn from(d: linker::differ::Delta) -> Self {
        Delta {
            added: d.added,
            removed: d.removed,
        }
    }
}

#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RenameTopicTagRequest {
    pub old_tag: String,
    pub new_tag: String,
}

#[derive(serde::Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RenameTopicTagResponse {
    pub updated_notes: usize,
}

/// Renames a unified topic tag across the active vault: YAML frontmatter
/// `tags:` and inline `@oldTag` mentions are rewritten atomically, SQLite tag
/// rows re-synced, and one `vault-tree-resync` (`topic-rename`) emitted.
#[tauri::command]
async fn rename_topic_tag(
    app_handle: tauri::AppHandle,
    request: RenameTopicTagRequest,
) -> Result<RenameTopicTagResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        // The rename takes the operations lock itself, one chunk at a time.
        let scope = knowledge::current(&app_handle)
            .map_err(|_| "VAULT_CHANGED: Open a vault before renaming a topic tag.".to_string())?;
        let old_tag = db::normalize_tag(&request.old_tag)
            .ok_or_else(|| "INVALID_INPUT: oldTag must not be empty".to_string())?;
        let new_tag = db::normalize_tag(&request.new_tag)
            .ok_or_else(|| "INVALID_INPUT: newTag must not be empty".to_string())?;
        let conn = db::init_db(&app_handle)?;
        let updated = db::rename_topic_tag_in_vault_with_app(
            &app_handle,
            &conn,
            &scope.vault_id,
            &scope.root,
            &old_tag,
            &new_tag,
        )?;
        if knowledge::current(&app_handle)
            .map(|current| current.generation != scope.generation)
            .unwrap_or(true)
        {
            return Err(
                "VAULT_CHANGED: The active vault changed while renaming the tag. Reopen the vault and retry."
                    .into(),
            );
        }
        Ok(RenameTopicTagResponse {
            updated_notes: updated.len(),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateNoteRequest {
    pub vault_path: String,
    pub source_path: String,
    pub content: Option<String>,
}

/// Duplicates a note into `<title> copy.md`, `<title> copy 2.md`, ...
#[tauri::command]
async fn duplicate_note(
    app: tauri::AppHandle,
    vault_path: String,
    source_path: String,
    content: Option<String>,
) -> Result<vault_tree::VaultTreeNoteEntry, String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        duplicate_note_impl(&app, &vault_path, &source_path, content)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn temp_sibling_path(target: &Path) -> PathBuf {
    target.with_file_name(format!(
        ".{}.{}.prism-tmp",
        target
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "note".into()),
        uuid::Uuid::new_v4().simple()
    ))
}

fn resolve_write_target(path: &Path) -> PathBuf {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return path.to_path_buf();
    };
    if !meta.file_type().is_symlink() {
        return path.to_path_buf();
    }
    let Ok(link) = fs::read_link(path) else {
        return path.to_path_buf();
    };
    let resolved = if link.is_absolute() {
        link
    } else {
        path.parent().unwrap_or_else(|| Path::new(".")).join(link)
    };
    crate::path_util::canonical_path(&resolved).unwrap_or(resolved)
}

#[cfg(windows)]
fn set_windows_file_attributes(path: &Path, attrs: u32) {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn SetFileAttributesW(file_name: *const u16, file_attributes: u32) -> i32;
    }
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        SetFileAttributesW(wide.as_ptr(), attrs);
    }
}

/// Shared atomic note writer: writes a temp file in the same folder, flushes
/// and syncs it, preserves permissions, resolves symlinks to their target, and
/// replaces the target. On Windows rename can fail while another program has
/// the file open; retries for ~250 ms then falls back to an in-place write.
pub(crate) fn atomic_write_note_file(path: &Path, content: &str) -> Result<(), String> {
    purge::check_not_deleting(path)?;
    let target = resolve_write_target(path);
    let target_meta = fs::metadata(&target).ok();
    #[cfg(windows)]
    let target_attributes = target_meta.as_ref().map(|meta| {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
    });
    if let Some(meta) = &target_meta {
        if meta.permissions().readonly() {
            return Err(format!(
                "Failed to write '{}': Permission denied (file is read-only)",
                path.display()
            ));
        }
    }
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let tmp = temp_sibling_path(&target);
    let write_result = (|| -> Result<(), String> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        file.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
        file.flush().map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        if let Some(meta) = &target_meta {
            let _ = fs::set_permissions(&tmp, meta.permissions());
        }
        let mut last_error: Option<std::io::Error> = None;
        for attempt in 0..=5 {
            match fs::rename(&tmp, &target) {
                Ok(()) => {
                    #[cfg(windows)]
                    if let Some(attrs) = target_attributes {
                        set_windows_file_attributes(&target, attrs);
                    }
                    return Ok(());
                }
                Err(error) => {
                    last_error = Some(error);
                    if attempt < 5 {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
            }
        }
        // Fall back to the old in-place write (needed when Windows denies a
        // rename because another program holds the file open without delete
        // sharing).
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&target)
            .map_err(|error| {
                format!(
                    "{}: {error}",
                    last_error
                        .as_ref()
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "rename failed".into())
                )
            })?;
        file.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
        file.flush().map_err(|e| e.to_string())?;
        let _ = file.sync_all();
        let _ = fs::remove_file(&tmp);
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_result
}

fn duplicate_note_impl(
    app: &tauri::AppHandle,
    vault_path: &str,
    source_path: &str,
    content: Option<String>,
) -> Result<vault_tree::VaultTreeNoteEntry, String> {
    let vault_path = vault_path.trim();
    if vault_path.is_empty() {
        return Err("INVALID_INPUT: vaultPath is required".into());
    }
    let source_path = source_path.trim();
    if source_path.is_empty() {
        return Err("INVALID_INPUT: sourcePath is required".into());
    }
    let scope = knowledge::current(app)
        .map_err(|_| "VAULT_CHANGED: Open a vault before duplicating a note.".to_string())?;
    if path_util::compare_key(&path_util::path_id(Path::new(vault_path)))
        != path_util::compare_key(&path_util::path_id(&scope.root))
    {
        return Err(
            "VAULT_CHANGED: The requested vaultPath does not match the active vault.".into(),
        );
    }
    let router = relocation::router_from_app(app);
    let logical = if Path::new(source_path).is_absolute() || path_util::is_windows_absolute(source_path)
    {
        relocation::logical_path_for_input(&router, &scope.root, Path::new(source_path))
    } else {
        let rel = vault_tree::normalize_relative_path(source_path)
            .ok_or_else(|| "INVALID_INPUT: sourcePath is invalid".to_string())?;
        relocation::logical_path_for_input(&router, &scope.root, Path::new(&rel))
    };
    if path_util::relative_to(&scope.root, &logical).is_none() {
        return Err("INVALID_INPUT: sourcePath is outside the vault".into());
    }
    if !path_util::is_markdown_path(&logical) {
        return Err("INVALID_INPUT: sourcePath must be a Markdown note".into());
    }
    let physical = router.resolve_physical_for_read(&scope.root, &logical);
    if !physical.is_file() {
        return Err(format!(
            "NOT_FOUND: Source note does not exist: {}",
            path_util::path_id(&logical)
        ));
    }
    let bytes = match content {
        Some(text) => text.into_bytes(),
        None => fs::read(&physical).map_err(|e| format!("STORAGE_ERROR: {e}"))?,
    };
    let title = logical
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Note".to_string());
    let parent_dir = logical
        .parent()
        .ok_or_else(|| "INVALID_INPUT: sourcePath is invalid".to_string())?
        .to_path_buf();

    let mut attempt = 1usize;
    let (target_logical, target_physical) = loop {
        if attempt > 10_000 {
            return Err("CONFLICT: could not exclusively create a copy".into());
        }
        let name = if attempt == 1 {
            format!("{title} copy.md")
        } else {
            format!("{title} copy {attempt}.md")
        };
        let candidate_logical = parent_dir.join(&name);
        let candidate_physical =
            router.resolve_physical_for_write(&scope.root, &candidate_logical);
        if let Some(parent) = candidate_physical.parent() {
            if !parent.exists() {
                fs::create_dir_all(parent).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            }
        }
        suppress_self_write(&candidate_physical, SELF_WRITE_MASK_MS);
        suppress_self_write(&candidate_logical, SELF_WRITE_MASK_MS);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate_physical)
        {
            Ok(mut file) => {
                let result = (|| -> Result<(), String> {
                    file.write_all(&bytes).map_err(|e| e.to_string())?;
                    file.flush().map_err(|e| e.to_string())?;
                    file.sync_all().map_err(|e| e.to_string())?;
                    Ok(())
                })();
                drop(file);
                if let Err(error) = result {
                    let _ = fs::remove_file(&candidate_physical);
                    return Err(format!("CONFLICT: could not write copy: {error}"));
                }
                break (candidate_logical, candidate_physical);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                attempt += 1;
            }
            Err(error) => {
                return Err(format!("CONFLICT: could not exclusively create a copy: {error}"));
            }
        }
    };

    let file_id = path_util::path_id(&target_logical);
    let relative_path =
        vault_tree::relative_slashes(&scope.root, &target_logical).unwrap_or_default();
    let index_content = String::from_utf8_lossy(&bytes).into_owned();
    let new_title = Path::new(&file_id)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let (mtime_ns, size_bytes) = vault_tree::stat_for_path(&target_physical);
    let updated_at = mtime_ns.unwrap_or(0) / 1_000_000_000;
    let index_result: Result<Vec<String>, String> = (|| {
        let _mutation = knowledge::operations::lock()?;
        let conn = db::init_db(app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let root_key = vault_tree::vault_root_key(&scope.root);
        let parent_rel = vault_tree::note_parent_rel(&scope.root, &file_id);
        let aliases = watcher::extract_aliases(&index_content);
        knowledge::sync(&conn, &scope.vault_id, &file_id, &index_content)
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        db::upsert_note_with_stat(
            &conn,
            &file_id,
            &new_title,
            &file_id,
            &aliases,
            mtime_ns,
            size_bytes,
            Some(&parent_rel),
        )
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        db::sync_note_tags(&conn, &file_id, &index_content)
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        db::update_links_flat(
            &conn,
            &file_id,
            &db::extract_applied_links(&index_content),
        )
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let added = vault_tree::adjust_folder_note_count(&conn, &root_key, &parent_rel, 1)
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        bump_dictionary_revision(app);
        let mut draft = vault_tree::VaultTreeDeltaDraft::new("created");
        draft.added_notes.push(vault_tree::VaultTreeDeltaNote {
            path: file_id.clone(),
            relative_path: relative_path.clone(),
            title: new_title.clone(),
            updated_at,
        });
        draft.added_folders = added;
        vault_tree::emit_delta_best_effort(
            app,
            Some(&conn),
            &scope.root,
            &root_key,
            draft,
        );
        Ok(Vec::new())
    })();
    if let Err(error) = index_result {
        let _ = fs::remove_file(&target_physical);
        return Err(error);
    }
    Ok(vault_tree::VaultTreeNoteEntry {
        path: file_id,
        relative_path,
        title: new_title,
        updated_at,
    })
}

#[tauri::command]
async fn scan_unlinked_mentions(
    app_handle: tauri::AppHandle,
    content: String,
    current_note_id: String,
    dictionary: Vec<(String, String)>,
) -> Vec<LinkMention> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        let linker = cached_linker(&state, dictionary);
        let mut mentions = linker.find_mentions(&content, Some(&current_note_id));

        // Keep the backlink graph in sync with each scan. DB line lookups use the
        // byte offsets the scanner produced, so conversion to UTF-16 happens only
        // after persistence, on the IPC payload returned to the webview.
        if let Ok(conn) = db::init_db(&app_handle) {
            let _ = db::update_backlinks(&conn, &current_note_id, &mentions, &content);
            // Applied [[wikilinks]] drive the graph tab; resync them here too so
            // links removed from the note body never linger as ghost edges.
            let targets = db::extract_applied_links(&content);
            let _ = db::update_links_flat(&conn, &current_note_id, &targets);
        }
        linker::auto_linker::convert_mentions_to_utf16(&content, &mut mentions);

        mentions
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
async fn init_linker(app_handle: tauri::AppHandle, patterns: Vec<String>) -> Result<(), String> {
    offload::write(move || init_linker_blocking(app_handle, patterns)).await
}

fn init_linker_blocking(app_handle: tauri::AppHandle, patterns: Vec<String>) -> Result<(), String> {
    let state = app_handle.state::<AppState>();
    // Ensure the canonical app-data database exists, then point the engine at it
    let conn = db::init_db(&app_handle)?;
    drop(conn);

    let path = db::db_path(&app_handle)?;
    let path_str = path.to_string_lossy().to_string();

    let engine = LinkerEngine::new(&path_str, patterns)?;
    let mut linker = state.linker.lock().unwrap();
    *linker = Some(engine);
    let mut path_guard = state.db_path.lock().unwrap();
    *path_guard = Some(path_str);
    Ok(())
}

#[tauri::command]
async fn get_vault_dictionary(
    app_handle: tauri::AppHandle,
) -> Result<Vec<(String, String)>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::init_db(&app_handle)?;
        knowledge::dictionary(&conn, &knowledge::current(&app_handle)?.vault_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_topic_groups(
    app_handle: tauri::AppHandle,
) -> Result<Vec<(String, Vec<(String, String)>)>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::init_db(&app_handle)?;
        let scope = knowledge::current(&app_handle)?;
        let mut groups = db::get_topic_groups(&conn)?;
        for (_, notes) in &mut groups {
            notes.retain(|(path, _)| {
                crate::path_util::relative_to(&scope.root, Path::new(path)).is_some()
            });
        }
        groups.retain(|(_, notes)| !notes.is_empty());
        Ok(groups)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Model repo + files required by `fastembed` for `bge-base-en-v1.5`
/// (Qdrant int8-quantized build).
const EMBEDDING_REPO_DIR: &str = "models--Qdrant--bge-base-en-v1.5-onnx-Q";
const EMBEDDING_REQUIRED_FILES: [&str; 5] = [
    "config.json",
    "model_optimized.onnx",
    "tokenizer.json",
    "tokenizer_config.json",
    "special_tokens_map.json",
];

/// Verifies the local fastembed cache holds the full set of model files.
/// A cache dir without `refs/main` (never downloaded) passes so fastembed can
/// attempt the one-time download. An interrupted download that left the
/// snapshot incomplete is left in place: hf_hub's `get()` re-downloads only
/// the missing files on the next load, preserving the already-fetched weights.
pub(crate) fn verify_model_cache(cache_dir: &std::path::Path) -> Result<(), String> {
    let repo_dir = cache_dir.join(EMBEDDING_REPO_DIR);
    if !repo_dir.exists() {
        return Ok(());
    }

    let refs_file = repo_dir.join("refs").join("main");
    let commit_hash = match std::fs::read_to_string(&refs_file) {
        Ok(h) => h.trim().to_string(),
        Err(_) => return Ok(()),
    };
    let snapshot_dir = repo_dir.join("snapshots").join(&commit_hash);

    let missing: Vec<&str> = EMBEDDING_REQUIRED_FILES
        .iter()
        .copied()
        .filter(|f| !snapshot_dir.join(f).exists())
        .collect();

    if missing.is_empty() {
        return Ok(());
    }

    // Interrupted/partial download: leave the cache in place and let hf_hub
    // re-download only the missing files on load (its `get()` checks each file
    // and fetches absent ones). This preserves the already-downloaded ~100 MB
    // weights instead of nuking the whole repo and forcing a full re-download.
    println!(
        "[embeddings] incomplete model cache (missing {} in {}); re-downloading missing files",
        missing.join(", "),
        snapshot_dir.display()
    );
    Ok(())
}

/// Resolves the absolute cache directory for fastembed's model weights.
///
/// The model lives in the app's own cache directory — `~/Library/Caches/<bundle>/fastembed`
/// on macOS, `%LOCALAPPDATA%\<bundle>\cache\fastembed` on Windows — which is always
/// an absolute, non-symlinked path. On macOS, paths under `~/.cache/huggingface`
/// (and symlinked temp dirs like `/tmp`) can trip fastembed's one-time
/// HuggingFace downloader into raw URL-parse failures (`RelativeUrlWithoutBase`),
/// so the app-owned cache dir is used instead.
///
/// Backwards compatibility: an existing complete model in the legacy
/// `~/.prism/models` location keeps being used so existing installs don't
/// re-download the ~100 MB weights on upgrade.
pub(crate) fn resolve_embedding_cache_dir(app_handle: &tauri::AppHandle) -> Result<PathBuf, String> {
    let new_dir = app_handle
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("fastembed");
    let legacy_dir = app_handle
        .path()
        .home_dir()
        .map_err(|e| e.to_string())?
        .join(".prism")
        .join("models");
    if !new_dir.join(EMBEDDING_REPO_DIR).exists() && legacy_dir.join(EMBEDDING_REPO_DIR).exists() {
        return Ok(legacy_dir);
    }
    Ok(new_dir)
}

/// Maps raw embedding-engine init/download failures to a clean, user-facing
/// message. fastembed's one-time HuggingFace download can surface raw
/// URL-parsing errors (e.g. `RelativeUrlWithoutBase`) or transport errors when
/// the machine is offline — none of those should ever leak to the UI or break
/// file loading. Our own cache-verification message passes through unchanged.
fn sanitize_embedding_error(raw: String) -> String {
    // Log the raw cause so download failures are diagnosable — the sanitized
    // message hides whether it was a network error, a 404, TLS failure, etc.
    println!("[embeddings] model load failed: {raw}");
    if raw.contains("Embedding model cache is incomplete") {
        return raw;
    }
    let lower = raw.to_lowercase();
    if raw.contains("RelativeUrlWithoutBase")
        || raw.contains("relative url")
        || lower.contains("ureq")
        || lower.contains("reqwest")
        || lower.contains("connection")
        || lower.contains("tls")
        || lower.contains("dns")
        || lower.contains("timeout")
        || lower.contains("network")
        || lower.contains("download")
        || lower.contains("fetch")
    {
        "Semantic search requires an initial internet connection to download the model \
         weights. Related notes and block matching will become available automatically \
         once the model is downloaded (one-time)."
            .to_string()
    } else {
        raw
    }
}

/// Lazily initializes the semantic embedding engine (model load + HNSW rebuild).
///
/// The `embeddings` slot is only locked for microseconds to read/write the
/// cached result. Model loading and HNSW building happen under the separate
/// `embeddings_init` lock so `save_runtime_config` never waits on initialization.
pub(crate) fn get_embedding_engine(
    state: &tauri::State<'_, AppState>,
    app_handle: &tauri::AppHandle,
) -> Result<Arc<EmbeddingEngine>, String> {
    {
        let guard = state
            .embeddings
            .lock()
            .map_err(|_| "Embedding engine is unavailable; restart Prism")?;
        if let Some(result) = guard.as_ref() {
            return result.clone();
        }
    }

    let _initializing = state
        .embeddings_init
        .lock()
        .map_err(|_| "Embedding engine is unavailable; restart Prism")?;
    {
        let guard = state
            .embeddings
            .lock()
            .map_err(|_| "Embedding engine is unavailable; restart Prism")?;
        if let Some(result) = guard.as_ref() {
            return result.clone();
        }
    }

    let conn = db::init_db(app_handle)?;

    // Runtime-tunable embedding parameters (similarity threshold, threads,
    // batch size) come from the persisted config.
    let initial_scope = knowledge::current(app_handle)?;
    let mut runtime_config = config::load_runtime_config(app_handle).unwrap_or_default();
    runtime_config.vault_path = initial_scope.root.to_string_lossy().to_string();
    // ort can panic when a bundled library is missing or unloadable. Catch it
    // inside the mutex lifetime so a model failure cannot poison app state.
    // The embedder is the process-wide shared EmbeddingGemma instance (also
    // used by the structure layer), so the ONNX session is loaded once.
    let result = engine::embeddings::initialize_safely(|| {
        #[cfg(target_os = "windows")]
        engine::embeddings::initialize_windows_runtime()?;
        let embedder =
            crate::structure::gemma::load(app_handle).map_err(sanitize_embedding_error)?;
        EmbeddingEngine::new(&conn, embedder, &runtime_config)
            .map(Arc::new)
            .map_err(sanitize_embedding_error)
    });

    // A caught loader panic still prints its panic line via the default hook
    // before `initialize_safely` contains it — log explicitly that the app
    // survives, so a handled degradation is never mistaken for a crash.
    if let Err(e) = result.as_ref() {
        println!("[embeddings] continuing without the semantic engine (lexical search only): {e}");
    }

    let mut guard = state
        .embeddings
        .lock()
        .map_err(|_| "Embedding engine is unavailable; restart Prism")?;
    // The vault may have changed while the model was loading. Never publish an
    // engine built for the previous vault generation.
    let current_scope = knowledge::current(app_handle)?;
    if current_scope.generation != initial_scope.generation {
        return Err("Vault changed while loading the embedding engine".into());
    }
    // Settings may have changed while the model was loading: apply the latest
    // persisted runtime config before publishing the engine to the slot.
    if let Ok(engine) = result.as_ref() {
        if let Some(mut latest) = config::load_runtime_config(app_handle) {
            latest.vault_path = current_scope.root.to_string_lossy().to_string();
            let _ = engine.apply_runtime_config(&latest);
        }
    }
    *guard = Some(result.clone());
    result
}

/// Returns a `NoteLinker` for `dictionary`, reusing the cached Aho-Corasick
/// automaton when the dictionary is unchanged (building it is the expensive
/// part, and `scan_unlinked_mentions`/`write_file` run it on every save).
pub fn cached_linker(state: &AppState, dictionary: Vec<(String, String)>) -> Arc<NoteLinker> {
    let mut cache = state.linker_cache.lock().unwrap();
    if let Some(cached) = cache.as_ref() {
        if cached.dictionary == dictionary {
            return cached.linker.clone();
        }
    }
    let linker = Arc::new(NoteLinker::new(dictionary.clone()));
    let revision = state
        .dictionary_revision
        .load(std::sync::atomic::Ordering::Acquire);
    *cache = Some(LinkerCache {
        dictionary,
        linker: linker.clone(),
        revision,
    });
    linker
}

/// Single auto-link-on-save call point shared by direct saves and watcher
/// updates. Mentions are found through the title/alias indexes, so no
/// dictionary is loaded and ambiguous titles are never linked.
pub(crate) fn update_save_mentions(
    _app: &tauri::AppHandle,
    conn: &rusqlite::Connection,
    vault_id: &str,
    note_id: &str,
    content: &str,
) -> Result<(), String> {
    if content.len() > engine::embeddings::MAX_EMBED_CHARS {
        return Ok(());
    }
    let mentions = linker::mentions::auto_link_candidates(conn, vault_id, note_id, content)?;
    db::update_backlinks_in_tx(conn, note_id, &mentions, content)?;
    Ok(())
}

/// Bumps the dictionary revision after a structural change (create/delete/
/// rename or alias frontmatter change).
pub fn bump_dictionary_revision(app: &tauri::AppHandle) {
    let state = app.state::<AppState>();
    state
        .dictionary_revision
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

fn note_aliases(conn: &rusqlite::Connection, id: &str) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare("SELECT alias FROM aliases WHERE note_id=?1") else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([id], |r| r.get::<_, String>(0)) else {
        return Vec::new();
    };
    let mut aliases: Vec<String> = rows.filter_map(Result::ok).collect();
    aliases.sort();
    aliases
}

/// Generates and stores a semantic embedding for a note (fire-and-forget on save).
#[tauri::command]
async fn generate_and_store_embedding(
    app_handle: tauri::AppHandle,
    note_id: String,
    content: String,
) -> Result<(), String> {
    schedule_embedding(app_handle, note_id, content, false).await
}
async fn schedule_embedding(
    app: tauri::AppHandle,
    note_id: String,
    content: String,
    blocks: bool,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let key = format!(
            "embed:{blocks}:{note_id}:{}",
            knowledge::blocks::hash(&content)
        );
        knowledge::jobs::run(
            &app,
            "EMBED",
            10,
            &key,
            serde_json::json!({"path": note_id, "blocks": blocks}),
            |job| {
                job.check()?;
                if !Path::new(&note_id).exists() {
                    return job.progress(1.0); // renamed or deleted meanwhile
                }
                let path = path_util::canonical_path(Path::new(&note_id))?;
                if path_util::relative_to(&job.scope.root, &path).is_none() {
                    return Err("Note is outside the active vault".into());
                }
                if fs::read_to_string(&path).map_err(|e| e.to_string())? != content {
                    return Err("Note changed before embedding".into());
                }
                let state = app.state::<AppState>();
                let engine = get_embedding_engine(&state, &app)?;
                let conn = db::init_db(&app)?;
                if blocks {
                    engine.generate_and_store_blocks(&conn, &note_id, &content)?;
                } else {
                    engine.generate_and_store(&conn, &note_id, &content)?;
                }
                job.progress(1.0)
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Returns the top-K conceptually related notes for a note (block+note HNSW).
/// Runs on a blocking worker so ONNX inference never stalls Tokio workers.
#[tauri::command]
async fn find_semantic_related_notes(
    app_handle: tauri::AppHandle,
    note_id: String,
    top_k: usize,
) -> Result<Vec<db::SemanticMatch>, String> {
    let app = app_handle.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let engine = get_embedding_engine(&state, &app)?;
        let conn = db::init_db(&app)?;
        engine.find_related(&conn, &note_id, top_k)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Generates and stores block-level embeddings for a note (fire-and-forget).
#[tauri::command]
async fn generate_and_store_block_embeddings(
    app_handle: tauri::AppHandle,
    note_id: String,
    content: String,
) -> Result<(), String> {
    schedule_embedding(app_handle, note_id, content, true).await
}

/// Returns the top-K semantically matching blocks from other notes using the
/// block HNSW index, off the Tokio worker threads.
#[tauri::command]
async fn find_block_related_notes(
    app_handle: tauri::AppHandle,
    note_id: String,
    top_k: usize,
) -> Result<Vec<db::BlockEmbedding>, String> {
    let app = app_handle.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let engine = get_embedding_engine(&state, &app)?;
        let conn = db::init_db(&app)?;
        engine.find_block_matches(&conn, &note_id, top_k)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Embeds every note in the vault that does not yet have an embedding
/// (first-run backfill after indexing). Inference is batched so large vaults
/// finish quickly without blocking the Tauri command thread for too long.
///
/// Notes are processed in bounded chunks so a large vault's contents are
/// never all held in memory at once.
#[tauri::command]
async fn backfill_embeddings(app_handle: tauri::AppHandle) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || {
        knowledge::jobs::run(&app_handle, "EMBED_BACKFILL", 0, "embedding-backfill", serde_json::json!({}), |job| {
            engine::backfill::run_job(&app_handle, job)
        })
    }).await.map_err(|e|e.to_string())?
}

#[tauri::command]
async fn index_note(
    app_handle: tauri::AppHandle,
    id: String,
    title: String,
    path: String,
    aliases: Vec<String>,
) -> Result<(), String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::init_db(&app_handle)?;
        db::upsert_note(&conn, &id, &title, &path, &aliases)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_incoming_backlinks(
    app_handle: tauri::AppHandle,
    target_id: String,
) -> Result<Vec<db::BacklinkInfo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::init_db(&app_handle)?;
        db::get_incoming_backlinks(&conn, &target_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Starting and stopping replace the same watcher in several steps.
static WATCHER_SWITCH: Mutex<()> = Mutex::new(());

#[tauri::command]
async fn start_watching_vault(
    app_handle: tauri::AppHandle,
    vault_path: String,
) -> Result<(), String> {
    offload::write(move || start_watching_vault_blocking(app_handle, vault_path)).await
}

fn start_watching_vault_blocking(
    app_handle: tauri::AppHandle,
    vault_path: String,
) -> Result<(), String> {
    let _switch = WATCHER_SWITCH.lock().unwrap_or_else(|p| p.into_inner());
    let state = app_handle.state::<AppState>();
    let resolved = path_util::resolve_vault_root(Path::new(&vault_path))?;
    let vault_path = resolved.to_string_lossy().to_string();
    {
        let guard = state.watcher_path.lock().unwrap();
        if guard.as_deref() == Some(vault_path.as_str()) {
            return Ok(());
        }
    }

    // A notify watcher owns an OS handle and must be cancelled before a new
    // vault watcher replaces it. This also makes the Watch Vault toggle take
    // effect without restarting the app.
    if let Some(stop_tx) = state.watcher_stop.lock().unwrap().take() {
        let _ = stop_tx.send(());
    }

    let (stop_tx, stop_rx) = oneshot::channel();
    watcher::start_vault_watcher(vault_path.clone(), app_handle.clone(), stop_rx)?;
    *state.watcher_path.lock().unwrap() = Some(vault_path);
    *state.watcher_stop.lock().unwrap() = Some(stop_tx);
    Ok(())
}

#[tauri::command]
async fn stop_watching_vault(app_handle: tauri::AppHandle) -> Result<(), String> {
    offload::write(move || stop_watching_vault_blocking(app_handle)).await
}

fn stop_watching_vault_blocking(app_handle: tauri::AppHandle) -> Result<(), String> {
    let _switch = WATCHER_SWITCH.lock().unwrap_or_else(|p| p.into_inner());
    let state = app_handle.state::<AppState>();
    if let Some(stop_tx) = state.watcher_stop.lock().unwrap().take() {
        let _ = stop_tx.send(());
    }
    *state.watcher_path.lock().unwrap() = None;
    Ok(())
}

#[tauri::command]
async fn linker_scan(
    app_handle: tauri::AppHandle,
    file_path: String,
) -> Result<Vec<String>, String> {
    offload::read(move || linker_scan_blocking(app_handle, file_path)).await
}

fn linker_scan_blocking(
    app_handle: tauri::AppHandle,
    file_path: String,
) -> Result<Vec<String>, String> {
    let state = app_handle.state::<AppState>();
    let linker = state.linker.lock().unwrap();
    let engine = linker.as_ref().ok_or("Linker engine not initialized")?;
    engine.scan_file(&file_path).map_err(|e| e.to_string())
}

#[tauri::command]
async fn linker_diff(
    app_handle: tauri::AppHandle,
    file_path: String,
) -> Result<Option<Delta>, String> {
    offload::read(move || linker_diff_blocking(app_handle, file_path)).await
}

fn linker_diff_blocking(
    app_handle: tauri::AppHandle,
    file_path: String,
) -> Result<Option<Delta>, String> {
    let state = app_handle.state::<AppState>();
    let linker = state.linker.lock().unwrap();
    let engine = linker.as_ref().ok_or("Linker engine not initialized")?;
    let diff = engine.diff_file(&file_path).map_err(|e| e.to_string())?;
    Ok(diff.map(Delta::from))
}

#[tauri::command]
async fn linker_apply(
    app_handle: tauri::AppHandle,
    file_path: String,
) -> Result<bool, String> {
    offload::write(move || linker_apply_blocking(app_handle, file_path)).await
}

fn linker_apply_blocking(
    app_handle: tauri::AppHandle,
    file_path: String,
) -> Result<bool, String> {
    let state = app_handle.state::<AppState>();
    let _mutation = knowledge::operations::lock()?;
    let mut linker = state.linker.lock().unwrap();
    let engine = linker.as_mut().ok_or("Linker engine not initialized")?;
    engine.apply_file(&file_path).map_err(|e| e.to_string())
}

#[tauri::command]
async fn apply_approved_links(
    app_handle: tauri::AppHandle,
    file_path: String,
    approved_links: Vec<LinkMention>,
) -> Result<(), String> {
    offload::write(move || apply_approved_links_blocking(app_handle, file_path, approved_links)).await
}

fn apply_approved_links_blocking(
    app_handle: tauri::AppHandle,
    file_path: String,
    approved_links: Vec<LinkMention>,
) -> Result<(), String> {
    let state = app_handle.state::<AppState>();
    let _mutation = knowledge::operations::lock()?;
    let mut linker = state.linker.lock().unwrap();
    let engine = linker.as_mut().ok_or("Linker engine not initialized")?;

    let path = Path::new(&file_path);
    let mut content = std::fs::read_to_string(path).map_err(|e| e.to_string())?;

    // Rewrite the body first: replace each approved mention with a real
    // [[wikilink]]. The frontend passes the UTF-16 offsets returned by
    // `scan_unlinked_mentions`, so convert them to byte offsets before
    // replacing. Sort by start descending so earlier offsets stay valid while
    // replacing from the end of the file backwards.
    let mut mentions = approved_links;
    let mut byte_mentions = Vec::with_capacity(mentions.len());
    for mention in mentions.drain(..) {
        let start = linker::auto_linker::utf16_offset_to_byte(&content, mention.start)
            .ok_or("INVALID_INPUT: mention start is not a valid text offset")?;
        let end = linker::auto_linker::utf16_offset_to_byte(&content, mention.end)
            .ok_or("INVALID_INPUT: mention end is not a valid text offset")?;
        if start > end || end > content.len() {
            return Err("INVALID_INPUT: mention range is invalid".into());
        }
        byte_mentions.push((start, end, mention));
    }
    byte_mentions.sort_by(|a, b| b.0.cmp(&a.0));

    let mut targets: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (start, end, m) in &byte_mentions {
        let title = engine
            .get_note_title(&m.target_note_id)
            .unwrap_or_else(|_| m.target_note_id.clone());
        let replacement = if m.matched_text == title {
            format!("[[{}]]", title)
        } else {
            format!("[[{}|{}]]", title, m.matched_text)
        };
        content.replace_range(*start..*end, &replacement);
        if seen.insert(m.target_note_id.clone()) {
            targets.push(m.target_note_id.clone());
        }
    }

    // Perform atomic write (footer lists the applied targets once each)
    linker::writer::atomic_write(path, &content, &targets).map_err(|e| e.to_string())?;

    // Update DB
    engine
        .update_db_links(&file_path, &targets)
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
async fn add_denied_link(
    app_handle: tauri::AppHandle,
    note_path: String,
    kind: String,
    target: String,
    matched_text: Option<String>,
) -> Result<(), String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::init_db(&app_handle)?;
        db::add_denied_link(&conn, &note_path, &kind, &target, matched_text.as_deref())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_denied_links(
    app_handle: tauri::AppHandle,
    note_path: String,
) -> Result<Vec<db::DeniedLink>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::init_db(&app_handle)?;
        // Drop ghost entries (formatted/unlinked text, deleted blocks) before
        // returning, so the Denied/Hidden tabs only show live links.
        let content = std::fs::read_to_string(&note_path).ok();
        db::prune_stale_denied_links(&conn, &note_path, content.as_deref())?;
        db::get_denied_links(&conn, &note_path)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn remove_denied_link(
    app_handle: tauri::AppHandle,
    note_path: String,
    kind: Option<String>,
    target: Option<String>,
    matched_text: Option<String>,
) -> Result<(), String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::init_db(&app_handle)?;
        db::remove_denied_link(
            &conn,
            &note_path,
            kind.as_deref(),
            target.as_deref(),
            matched_text.as_deref(),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn setup_omniroute_environment(_app: tauri::AppHandle) -> Result<String, String> {
    Ok("Start the installed gateway in your terminal with: omniroute. Prism does not install or start it automatically.".into())
}

#[tauri::command]
fn select_file() -> Option<String> {
    rfd::FileDialog::new()
        .set_title("Select File to Ingest")
        .add_filter(
            "All Supported Files",
            &[
                "pdf", "docx", "pptx", "xlsx", "mp3", "wav", "m4a", "flac", "mp4", "mov", "mkv",
                "avi", "webm", "png", "jpg", "jpeg", "webp", "html", "md", "markdown", "txt",
            ],
        )
        .pick_file()
        .map(|p| p.to_string_lossy().to_string())
}

#[tauri::command]
fn select_files() -> Vec<String> {
    rfd::FileDialog::new()
        .set_title("Select Files to Ingest")
        .add_filter(
            "All Supported Files",
            &[
                "pdf", "docx", "pptx", "xlsx", "mp3", "wav", "m4a", "flac", "mp4", "mov", "mkv",
                "avi", "webm", "png", "jpg", "jpeg", "webp", "html", "md", "markdown", "txt",
            ],
        )
        .pick_files()
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect()
}

#[tauri::command]
fn select_ingest_folder() -> Option<String> {
    rfd::FileDialog::new()
        .set_title("Select Folder to Ingest")
        .pick_folder()
        .map(|p| p.to_string_lossy().to_string())
}

#[tauri::command]
fn select_folder() -> Option<String> {
    rfd::FileDialog::new()
        .set_title("Select Note Vault Folder")
        .pick_folder()
        .map(|p| {
            // Persist the resolved path (mapped drive -> UNC, symlink -> real
            // folder) so the vault keeps one stable identity across launches.
            path_util::resolve_vault_root(&p)
                .unwrap_or(p)
                .to_string_lossy()
                .to_string()
        })
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct OpenedVault {
    vault_path: String,
}

/// Makes `vault_path` the active vault without reading its notes, so the first
/// tree page can be served at once. `sequence` increases with every request of
/// the app; a request that arrives late is refused with `SUPERSEDED`.
#[tauri::command]
async fn open_vault(
    app_handle: tauri::AppHandle,
    vault_path: String,
    sequence: Option<u64>,
) -> Result<OpenedVault, String> {
    let ticket = app_handle
        .state::<knowledge::KnowledgeRuntime>()
        .request_open(sequence);
    tauri::async_runtime::spawn_blocking(move || {
        let scope = knowledge::activate_if(&app_handle, Path::new(&vault_path), || {
            app_handle.state::<knowledge::KnowledgeRuntime>().latest_open() == ticket
        })?;
        Ok(OpenedVault {
            vault_path: scope.root.to_string_lossy().into_owned(),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Streams the vault through a bounded worker pool and returns lightweight
/// note metadata (no contents) so the sidebar renders without an IPC flood.
/// The full knowledge graph is rebuilt in SQLite as a side effect.
///
/// Runs on a blocking thread (async command) — the scan walks and reads every
/// markdown file in the vault, so keeping it on the main thread froze the UI
/// (and spiked a core) for the whole duration on large vaults.
#[tauri::command]
async fn index_vault(
    app_handle: tauri::AppHandle,
    vault_path: String,
) -> Result<engine::indexer::IndexedVault, String> {
    let opened_at = app_handle.state::<knowledge::KnowledgeRuntime>().latest_open();
    tauri::async_runtime::spawn_blocking(move || {
        let resolved = path_util::resolve_vault_root(Path::new(&vault_path))?;
        knowledge::activate_if(&app_handle, &resolved, || {
            app_handle.state::<knowledge::KnowledgeRuntime>().latest_open() == opened_at
        })?;
        let resolved_text = resolved.to_string_lossy().to_string();
        knowledge::jobs::run(
            &app_handle,
            "INDEX",
            80,
            "index-vault",
            serde_json::json!({"root":resolved_text}),
            |job| {
                job.check()?;
                let result = engine::indexer::index_vault(
                    &resolved,
                    app_handle.clone(),
                    Some(job),
                )?;
                knowledge::jobs::resume_embeddings(app_handle.clone());
                Ok(result)
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Fetches the incoming backlinks (with source line ranges) for the currently
/// active note only. The whole graph never crosses the IPC boundary.
#[tauri::command]
async fn get_backlinks_for_note(
    app_handle: tauri::AppHandle,
    note_path: String,
) -> Result<Vec<db::BacklinkInfo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::read_db(&app_handle)?;
        let scope = knowledge::current(&app_handle)?;
        knowledge::search::backlinks(&conn, &scope.vault_id, &note_path)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Serves the content-free knowledge graph (nodes + edges) from SQLite so the
/// D3 force-graph never holds the full vault contents in React state.
#[tauri::command]
async fn get_graph(app_handle: tauri::AppHandle) -> Result<db::GraphPayload, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::init_db(&app_handle)?;
        let scope = knowledge::current(&app_handle)?;
        let router = relocation::router_from_app(&app_handle);
        db::get_graph_for_vault(&conn, &scope.vault_id, Some(&scope.root), Some(&router))
            .map_err(|e| format!("STORAGE_ERROR: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_graph_version(
    app_handle: tauri::AppHandle,
) -> Result<u64, String> {
    crate::offload::read(move || get_graph_version_blocking(app_handle)).await
}

fn get_graph_version_blocking(
    app_handle: tauri::AppHandle,
) -> Result<u64, String> {
    let conn = db::init_db(&app_handle).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    Ok(db::current_graph_version(Some(&conn)))
}

#[tauri::command]
async fn resolve_note_refs(
    app_handle: tauri::AppHandle,
    vault_path: String,
    from_path: Option<String>,
    targets: Vec<String>,
) -> Result<Vec<resolver::ResolvedNoteRef>, String> {
    crate::offload::read(move || resolve_note_refs_blocking(app_handle, vault_path, from_path, targets)).await
}

fn resolve_note_refs_blocking(
    app_handle: tauri::AppHandle,
    vault_path: String,
    from_path: Option<String>,
    targets: Vec<String>,
) -> Result<Vec<resolver::ResolvedNoteRef>, String> {
    if targets.len() > 1000 {
        return Err(format!(
            "LIMIT: resolve_note_refs accepts at most 1000 targets (got {})",
            targets.len()
        ));
    }
    let vault_path = vault_path.trim();
    if vault_path.is_empty() {
        return Err("INVALID_INPUT: vaultPath is required".into());
    }
    let scope = knowledge::current(&app_handle)
        .map_err(|_| "VAULT_CHANGED: Open a vault before resolving references".to_string())?;
    if path_util::compare_key(&path_util::path_id(Path::new(vault_path)))
        != path_util::compare_key(&path_util::path_id(&scope.root))
    {
        return Err(
            "VAULT_CHANGED: The requested vaultPath does not match the active vault.".into(),
        );
    }
    let conn = db::read_db(&app_handle).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let router = relocation::router_from_app(&app_handle);
    resolver::resolve_note_refs_with_conn(
        &conn,
        &scope.vault_id,
        &scope.root,
        from_path.as_deref(),
        &targets,
        Some(&router),
    )
    .map_err(|e| {
        if e.starts_with("STORAGE_ERROR:") {
            e
        } else {
            format!("STORAGE_ERROR: {e}")
        }
    })
}

/// Removes the row a renamed note had under its old path, and its tags.
fn drop_moved_note_row(conn: &rusqlite::Connection, old_id: &str, new_id: &str) {
    let _ = conn.execute("DELETE FROM notes WHERE id=?1", params![old_id]);
    // Marked after the change, so the counts cannot be taken in between.
    topics::mark(conn, old_id);
    topics::mark(conn, new_id);
}

/// Removes a note's legacy/graph rows after deletion.
fn purge_deleted_note_rows(conn: &rusqlite::Connection, file_id: &str) {
    let _ = knowledge::remove(conn, file_id);
    let _ = conn.execute("DELETE FROM notes WHERE id = ?1", params![file_id]);
    let _ = conn.execute(
        "DELETE FROM backlinks WHERE source_path = ?1 OR target_path = ?1",
        params![file_id],
    );
    let _ = conn.execute(
        "DELETE FROM links WHERE source = ?1 OR target = ?1",
        params![file_id],
    );
    let _ = conn.execute(
        "DELETE FROM resolved_graph_edges WHERE source = ?1 OR target = ?1",
        params![file_id],
    );
    let _ = conn.execute(
        "DELETE FROM denied_links WHERE note_path = ?1",
        params![file_id],
    );
    let _ = crate::db::clear_block_embeddings(conn, file_id);
    let _ = conn.execute("DELETE FROM embeddings WHERE note_id = ?1", params![file_id]);
    // The note's tags went with its row.
    topics::mark(conn, file_id);
}

#[tauri::command]
async fn write_file(
    app_handle: tauri::AppHandle,
    file_path: String,
    content: String,
) -> Result<(), String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        let _mutation = knowledge::operations::lock()?;
        let scope = knowledge::current(&app_handle)?;
        let router = relocation::router_from_app(&app_handle);
        let logical =
            relocation::logical_path_for_input(&router, &scope.root, Path::new(&file_path));
        let physical = router.resolve_physical_for_write(&scope.root, &logical);
        // Canonical SQLite identity at the logical destination path: the caller
        // may pass `C:/...` or a verbatim `\\?\C:\...` path, and during a
        // relocation the logical path is the final destination.
        let file_id = path_util::path_id(&logical);
        knowledge::validate_path(&app_handle, &logical)?;
        if content.len() as u64 > knowledge::note_io::MAX_NOTE_BYTES {
            return Err("NOTE_TOO_LARGE: Notes are limited to 50 MiB.".into());
        }
        if !path_util::is_markdown_path(Path::new(&file_id)) {
            return Err("Unsupported note file type".into());
        }
        if physical.is_file()
            && fs::metadata(&physical).map_err(|e| e.to_string())?.len() > 1024 * 1024
        {
            return Err("NOTE_TOO_LARGE: This note requires the streamed save interface.".into());
        }
        if let Some(parent) = physical.parent() {
            if !parent.exists() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        suppress_self_write(&physical, SELF_WRITE_MASK_MS);
        suppress_self_write(&logical, SELF_WRITE_MASK_MS);
        atomic_write_note_file(&physical, &content)?;

        knowledge::sync_file(&app_handle, Path::new(&file_id), &content)?;

        if let Ok(conn) = db::init_db(&app_handle) {
            let title = Path::new(&file_id)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let existed: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1)",
                    params![file_id],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            let old_aliases = note_aliases(&conn, &file_id);
            let aliases = watcher::extract_aliases(&content);
            let (mtime_ns, size_bytes) = vault_tree::stat_for_path(&physical);
            let parent_rel = vault_tree::note_parent_rel(&scope.root, &file_id);
            let _ = db::upsert_note_with_stat(
                &conn,
                &file_id,
                &title,
                &file_id,
                &aliases,
                mtime_ns,
                size_bytes,
                Some(&parent_rel),
            );
            let _ = db::sync_note_tags(&conn, &file_id, &content);

            let targets = db::extract_applied_links(&content);
            let _ = db::update_links_flat(&conn, &file_id, &targets);

            let _ = update_save_mentions(
                &app_handle,
                &conn,
                &scope.vault_id,
                &file_id,
                &content,
            );

            let mut new_aliases: Vec<String> = aliases
                .iter()
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty())
                .collect();
            new_aliases.sort();
            if !existed || old_aliases != new_aliases {
                bump_dictionary_revision(&app_handle);
            }
            if !existed {
                let root_key = vault_tree::vault_root_key(&scope.root);
                let added = vault_tree::adjust_folder_note_count(
                    &conn,
                    &root_key,
                    &parent_rel,
                    1,
                )
                .unwrap_or_default();
                let relative_path = vault_tree::relative_slashes(&scope.root, Path::new(&file_id))
                    .unwrap_or_default();
                let updated_at = mtime_ns.map(|ns| ns / 1_000_000_000).unwrap_or(0);
                let mut draft = vault_tree::VaultTreeDeltaDraft::new("created");
                draft.added_notes.push(vault_tree::VaultTreeDeltaNote {
                    path: file_id.clone(),
                    relative_path,
                    title: title.clone(),
                    updated_at,
                });
                draft.added_folders = added;
                vault_tree::emit_delta_best_effort(
                    &app_handle,
                    Some(&conn),
                    &scope.root,
                    &root_key,
                    draft,
                );
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn read_file(app_handle: tauri::AppHandle, file_path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let target = if let Ok(scope) = knowledge::current(&app_handle) {
            let router = relocation::router_from_app(&app_handle);
            let logical =
                relocation::logical_path_for_input(&router, &scope.root, Path::new(&file_path));
            router.resolve_physical_for_read(&scope.root, &logical)
        } else {
            PathBuf::from(&file_path)
        };
        knowledge::note_io::revision(&target)?;
        fs::read_to_string(&target).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) const MAX_VAULT_FOLDER_DEPTH: usize = 32;

/// Validates a path supplied by the frontend before joining it to the vault.
/// Folder nesting is limited to 32 levels from the vault root.
pub(crate) fn validate_vault_relative_path(
    relative_path: &str,
    is_file: bool,
) -> Result<PathBuf, String> {
    let normalized = relative_path.replace('\\', "/");
    if normalized.starts_with('/') || Path::new(relative_path).is_absolute() {
        return Err("Path must be relative to the vault".to_string());
    }

    let parts: Vec<&str> = normalized
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty()
        || parts
            .iter()
            .any(|part| *part == "." || *part == ".." || part.contains('\0') || part.contains(':'))
    {
        return Err("Invalid vault path".to_string());
    }

    let folder_depth = if is_file {
        parts.len().saturating_sub(1)
    } else {
        parts.len()
    };
    if folder_depth > MAX_VAULT_FOLDER_DEPTH {
        return Err(format!(
            "Folders can be nested up to {MAX_VAULT_FOLDER_DEPTH} levels deep"
        ));
    }

    Ok(PathBuf::from(parts.join("/")))
}

#[tauri::command]
async fn create_file(
    app_handle: tauri::AppHandle,
    vault_path: String,
    relative_path: String,
    content: Option<String>,
) -> Result<String, String> {
    crate::offload::write(move || create_file_blocking(app_handle, vault_path, relative_path, content)).await
}

fn create_file_blocking(
    app_handle: tauri::AppHandle,
    vault_path: String,
    relative_path: String,
    content: Option<String>,
) -> Result<String, String> {
    let _mutation = knowledge::operations::lock()?;
    let root = path_util::resolve_vault_root(Path::new(&vault_path))?;
    let validated_relative_path = path_util::normalize_note_path(&relative_path, false)?;
    let input_path = root.join(validated_relative_path);
    let active = knowledge::current(&app_handle)
        .ok()
        .filter(|s| {
            path_util::compare_key(&path_util::path_id(&s.root))
                == path_util::compare_key(&path_util::path_id(&root))
        });
    let tree_root = active
        .as_ref()
        .map(|s| s.root.clone())
        .unwrap_or_else(|| std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone()));
    let router = relocation::router_from_app(&app_handle);
    let logical = if active.is_some() {
        relocation::logical_path_for_input(&router, &tree_root, &input_path)
    } else {
        input_path
    };
    let physical = if active.is_some() {
        router.resolve_physical_for_write(&tree_root, &logical)
    } else {
        logical.clone()
    };
    purge::check_not_deleting(&logical)?;

    if let Some(parent) = physical.parent() {
        if !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }

    let file_content = content.unwrap_or_default();
    suppress_self_write(&physical, SELF_WRITE_MASK_MS);
    suppress_self_write(&logical, SELF_WRITE_MASK_MS);
    if let Ok(meta) = fs::symlink_metadata(&physical) {
        if meta.permissions().readonly() {
            return Err(format!(
                "Failed to create '{}': Permission denied (file is read-only)",
                path_util::path_id(&logical)
            ));
        }
        return Err(format!(
            "A note already exists at {}",
            path_util::path_id(&logical)
        ));
    }
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&physical)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    format!("A note already exists at {}", path_util::path_id(&logical))
                } else {
                    e.to_string()
                }
            })?;
        if let Err(error) = (|| -> std::io::Result<()> {
            file.write_all(file_content.as_bytes())?;
            file.flush()?;
            file.sync_all()?;
            Ok(())
        })() {
            drop(file);
            let _ = fs::remove_file(&physical);
            return Err(error.to_string());
        }
    }
    let file_id = path_util::path_id(&logical);
    if let Ok(conn) = db::init_db(&app_handle) {
        let vault_id = active
            .as_ref()
            .map(|s| s.vault_id.clone())
            .or_else(|| knowledge::vault(&conn, &tree_root).ok())
            .unwrap_or_default();
        if !vault_id.is_empty() {
            let title = Path::new(&file_id)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let existed: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1)",
                    params![file_id],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            let old_aliases = note_aliases(&conn, &file_id);
            let aliases = watcher::extract_aliases(&file_content);
            let _ = knowledge::sync(&conn, &vault_id, &file_id, &file_content);
            let (mtime_ns, size_bytes) = vault_tree::stat_for_path(&physical);
            let parent_rel = vault_tree::note_parent_rel(&tree_root, &file_id);
            let _ = db::upsert_note_with_stat(
                &conn,
                &file_id,
                &title,
                &file_id,
                &aliases,
                mtime_ns,
                size_bytes,
                Some(&parent_rel),
            );
            let _ = db::sync_note_tags(&conn, &file_id, &file_content);
            let _ = db::update_links_flat(
                &conn,
                &file_id,
                &db::extract_applied_links(&file_content),
            );
            let root_key = vault_tree::vault_root_key(&tree_root);
            let mut new_aliases: Vec<String> = aliases
                .iter()
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty())
                .collect();
            new_aliases.sort();
            if !existed || old_aliases != new_aliases {
                bump_dictionary_revision(&app_handle);
            }
            if !existed {
                let added =
                    vault_tree::adjust_folder_note_count(&conn, &root_key, &parent_rel, 1)
                        .unwrap_or_default();
                let relative_path =
                    vault_tree::relative_slashes(&tree_root, Path::new(&file_id))
                        .unwrap_or_default();
                let updated_at = mtime_ns.map(|ns| ns / 1_000_000_000).unwrap_or(0);
                let mut draft = vault_tree::VaultTreeDeltaDraft::new("created");
                draft.added_notes.push(vault_tree::VaultTreeDeltaNote {
                    path: file_id.clone(),
                    relative_path,
                    title,
                    updated_at,
                });
                draft.added_folders = added;
                vault_tree::emit_delta_best_effort(
                    &app_handle,
                    Some(&conn),
                    &tree_root,
                    &root_key,
                    draft,
                );
            }
        }
    }
    Ok(file_id)
}

#[tauri::command]
async fn create_folder(
    app_handle: tauri::AppHandle,
    vault_path: String,
    relative_path: String,
) -> Result<String, String> {
    crate::offload::write(move || create_folder_blocking(app_handle, vault_path, relative_path)).await
}

fn create_folder_blocking(
    app_handle: tauri::AppHandle,
    vault_path: String,
    relative_path: String,
) -> Result<String, String> {
    let _mutation = knowledge::operations::lock()?;
    let root = path_util::resolve_vault_root(Path::new(&vault_path))?;
    let validated_relative_path = validate_vault_relative_path(&relative_path, false)?;
    let input_path = root.join(&validated_relative_path);
    let active = knowledge::current(&app_handle)
        .ok()
        .filter(|s| {
            path_util::compare_key(&path_util::path_id(&s.root))
                == path_util::compare_key(&path_util::path_id(&root))
        });
    let tree_root = active
        .as_ref()
        .map(|s| s.root.clone())
        .unwrap_or_else(|| std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone()));
    let router = relocation::router_from_app(&app_handle);
    let logical = if active.is_some() {
        relocation::logical_path_for_input(&router, &tree_root, &input_path)
    } else {
        input_path
    };
    let physical = if active.is_some() {
        router.resolve_physical_for_write(&tree_root, &logical)
    } else {
        logical.clone()
    };
    purge::check_not_deleting(&logical)?;
    fs::create_dir_all(&physical).map_err(|e| e.to_string())?;
    let folder_rel = vault_tree::relative_slashes(&tree_root, &logical)
        .unwrap_or_else(|| validated_relative_path.to_string_lossy().replace('\\', "/"));
    if let Ok(conn) = db::init_db(&app_handle) {
        let root_key = vault_tree::vault_root_key(&tree_root);
        let added =
            vault_tree::ensure_folder_chain(&conn, &root_key, &folder_rel).unwrap_or_default();
        let mut draft = vault_tree::VaultTreeDeltaDraft::new("created");
        draft.added_folders = added;
        vault_tree::emit_delta_best_effort(
            &app_handle,
            Some(&conn),
            &tree_root,
            &root_key,
            draft,
        );
    }
    Ok(path_util::path_id(&logical))
}

#[tauri::command]
async fn delete_folder(
    app_handle: tauri::AppHandle,
    vault_path: String,
    relative_path: String,
    only_if_empty: Option<bool>,
) -> Result<(), String> {
    crate::offload::write(move || delete_folder_blocking(app_handle, vault_path, relative_path, only_if_empty)).await
}

fn delete_folder_blocking(
    app_handle: tauri::AppHandle,
    vault_path: String,
    relative_path: String,
    only_if_empty: Option<bool>,
) -> Result<(), String> {
    let mutation = knowledge::operations::lock()?;
    let root = path_util::resolve_vault_root(Path::new(&vault_path))?;
    let validated_relative_path = validate_vault_relative_path(&relative_path, false)?;
    let active = knowledge::current(&app_handle)
        .ok()
        .filter(|s| {
            path_util::compare_key(&path_util::path_id(&s.root))
                == path_util::compare_key(&path_util::path_id(&root))
        });
    let tree_root = active
        .as_ref()
        .map(|s| s.root.clone())
        .unwrap_or_else(|| std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone()));
    let router = relocation::router_from_app(&app_handle);
    let input_dir = root.join(&validated_relative_path);
    let logical = if active.is_some() {
        relocation::logical_path_for_input(&router, &tree_root, &input_dir)
    } else {
        input_dir.clone()
    };
    let dir = if active.is_some() {
        router.resolve_physical_for_read(&tree_root, &logical)
    } else {
        logical.clone()
    };

    // Reject path traversal, the vault root itself, and the app-managed
    // sidecar folder (its deletion would orphan note metadata).
    let rel = relative_path.replace('\\', "/");
    let rel_trimmed = rel.trim_matches('/');
    if rel_trimmed.is_empty()
        || rel_trimmed == "."
        || rel_trimmed == ".."
        || rel_trimmed.starts_with("../")
        || rel_trimmed.contains("/../")
    {
        return Err("Invalid folder path".to_string());
    }
    if !dir.exists() {
        return Err(format!("Folder not found: {}", relative_path));
    }
    if !dir.is_dir() {
        return Err(format!("Not a folder: {}", relative_path));
    }
    if dir == tree_root {
        return Err("Cannot delete the vault root folder".to_string());
    }
    if dir
        .file_name()
        .map(|n| n.to_string_lossy().eq_ignore_ascii_case("note metadata"))
        .unwrap_or(false)
    {
        return Err("Cannot delete the app-managed 'note metadata' folder".to_string());
    }

    // Optional best-effort cleanup: when `only_if_empty` is set, leave the
    // folder alone unless it contains no entries (used by Undo Split so an
    // emptied section folder is removed without risking user-added files).
    if only_if_empty.unwrap_or(false) {
        let is_empty = dir
            .read_dir()
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        if !is_empty {
            return Ok(());
        }
    }

    purge::check_not_deleting(&logical)?;
    let folder_rel = vault_tree::relative_slashes(&tree_root, &logical)
        .unwrap_or_else(|| validated_relative_path.to_string_lossy().replace('\\', "/"));
    let folder_id = path_util::path_id(&logical);
    let vault_id = active.as_ref().map(|s| s.vault_id.clone()).unwrap_or_default();
    let conn = db::init_db(&app_handle).ok();
    // Recorded first: a run cut short is finished when the vault is next opened.
    if let Some(conn) = &conn {
        purge::request(conn, &vault_id, &folder_id)?;
    }
    // The files can take long to remove; other notes are saved meanwhile, and
    // nothing is written into this folder.
    let deleting = purge::Deleting::new(&logical);
    drop(mutation);
    suppress_self_write(&dir, SELF_WRITE_MASK_MS);
    // Removing many files takes longer than a short mask: their events would
    // reach the watcher and be handled one by one.
    engine::indexer::mark_prefix(&dir);
    if let Err(e) = fs::remove_dir_all(&dir) {
        engine::indexer::suppress_prefix_self_write(&dir, 5_000);
        // Some files may be gone without the watcher having seen it.
        vault_tree::note_missed_changes(&tree_root);
        if let Some(conn) = &conn {
            let _ = purge::cancel(conn, &vault_id, &folder_id);
        }
        return Err(format!("Failed to delete folder: {e}"));
    }
    engine::indexer::suppress_prefix_self_write(&dir, 5_000);
    if let Some(conn) = conn {
        let root_key = vault_tree::vault_root_key(&tree_root);
        // Out of view now; the rest of the rows go behind the command.
        let hidden = purge::hide(
            &conn,
            &vault_id,
            &tree_root,
            &folder_id,
            Some((&root_key, &folder_rel)),
            &|path| !router.resolve_physical_for_read(&tree_root, Path::new(path)).exists(),
        )
        .unwrap_or_else(|e| {
            log::warn!("a deleted folder is still to be cleared: {e}");
            // What earlier batches took out of view is not named below.
            vault_tree::emit_tree_resync(&app_handle, Some(&conn), &tree_root, &root_key, "bulk");
            Default::default()
        });
        drop(deleting);
        bump_dictionary_revision(&app_handle);
        let mut draft = vault_tree::VaultTreeDeltaDraft::new("deleted");
        draft.removed_paths = hidden.notes;
        draft.removed_folders = hidden.folders;
        vault_tree::emit_delta_best_effort(
            &app_handle,
            Some(&conn),
            &tree_root,
            &root_key,
            draft,
        );
        match &active {
            Some(scope) => purge::finish_behind(&app_handle, &conn, scope)?,
            // No vault is open to finish it later.
            None => purge::drain(&conn, &vault_id)?,
        }
    }
    Ok(())
}

#[tauri::command]
async fn rename_folder(
    app_handle: tauri::AppHandle,
    vault_path: String,
    old_relative_path: String,
    new_relative_path: String,
) -> Result<(), String> {
    crate::offload::write(move || rename_folder_blocking(app_handle, vault_path, old_relative_path, new_relative_path)).await
}

fn rename_folder_blocking(
    app_handle: tauri::AppHandle,
    vault_path: String,
    old_relative_path: String,
    new_relative_path: String,
) -> Result<(), String> {
    let _mutation = knowledge::operations::lock()?;
    let root = path_util::resolve_vault_root(Path::new(&vault_path))?;
    let old_relative = validate_vault_relative_path(&old_relative_path, false)?;
    let new_relative = validate_vault_relative_path(&new_relative_path, false)?;
    let active = knowledge::current(&app_handle)
        .ok()
        .filter(|s| {
            path_util::compare_key(&path_util::path_id(&s.root))
                == path_util::compare_key(&path_util::path_id(&root))
        });
    let tree_root = active
        .as_ref()
        .map(|s| s.root.clone())
        .unwrap_or_else(|| std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone()));
    let router = relocation::router_from_app(&app_handle);
    let old_input = root.join(&old_relative);
    let new_input = root.join(&new_relative);
    let old_logical = if active.is_some() {
        relocation::logical_path_for_input(&router, &tree_root, &old_input)
    } else {
        old_input
    };
    let new_logical = if active.is_some() {
        let rel = path_util::relative_to(&tree_root, &new_input)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|| new_relative.to_string_lossy().replace('\\', "/"));
        tree_root.join(router.remap_logical_rel(&rel))
    } else {
        new_input
    };
    let old_dir = if active.is_some() {
        router.resolve_physical_for_read(&tree_root, &old_logical)
    } else {
        old_logical.clone()
    };
    let new_dir = if active.is_some() {
        router.resolve_physical_for_write(&tree_root, &new_logical)
    } else {
        new_logical.clone()
    };

    purge::check_not_deleting(&old_logical)?;
    purge::check_not_deleting(&new_logical)?;

    // Reject path traversal, the vault root itself, and the app-managed
    // sidecar folder (same guards as delete_folder).
    let rel = old_relative_path.replace('\\', "/");
    let rel_trimmed = rel.trim_matches('/');
    if rel_trimmed.is_empty()
        || rel_trimmed == "."
        || rel_trimmed == ".."
        || rel_trimmed.starts_with("../")
        || rel_trimmed.contains("/../")
    {
        return Err("Invalid folder path".to_string());
    }
    if !old_dir.exists() {
        return Err(format!("Folder not found: {}", old_relative_path));
    }
    if !old_dir.is_dir() {
        return Err(format!("Not a folder: {}", old_relative_path));
    }
    if old_dir == tree_root {
        return Err("Cannot rename the vault root folder".to_string());
    }
    if old_dir
        .file_name()
        .map(|n| n.to_string_lossy().eq_ignore_ascii_case("note metadata"))
        .unwrap_or(false)
    {
        return Err("Cannot rename the app-managed 'note metadata' folder".to_string());
    }
    let old_dir_key = path_util::path_id(&old_dir);
    let new_dir_key = path_util::path_id(&new_dir);
    let same_identity = old_dir_key != new_dir_key
        && path_util::compare_key(&old_dir_key) == path_util::compare_key(&new_dir_key);
    // The new path must not collide with an existing entry (case-only rename
    // names the same directory on Windows and is allowed).
    if new_dir.exists() && !same_identity {
        return Err(format!(
            "A folder named '{}' already exists",
            new_relative_path
        ));
    }
    if let Some(parent) = new_dir.parent() {
        if !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }

    suppress_self_write(&old_dir, SELF_WRITE_MASK_MS);
    suppress_self_write(&new_dir, SELF_WRITE_MASK_MS);
    engine::indexer::suppress_prefix_self_write(&old_dir, 10_000);
    engine::indexer::suppress_prefix_self_write(&new_dir, 10_000);
    if same_identity {
        let tmp = temp_sibling_path(&new_dir);
        fs::rename(&old_dir, &tmp).map_err(|e| e.to_string())?;
        if let Err(error) = fs::rename(&tmp, &new_dir) {
            let _ = fs::rename(&tmp, &old_dir);
            return Err(error.to_string());
        }
    } else {
        fs::rename(&old_dir, &new_dir).map_err(|e| e.to_string())?;
    }

    // Re-point every DB row under the old path to the new path so
    // embeddings, history and graph edges survive the move.
    let old_prefix = path_util::path_id(&old_logical);
    let new_prefix = path_util::path_id(&new_logical);
    let old_rel = vault_tree::relative_slashes(&tree_root, &old_logical)
        .unwrap_or_else(|| old_relative.to_string_lossy().replace('\\', "/"));
    let new_rel = vault_tree::relative_slashes(&tree_root, &new_logical)
        .unwrap_or_else(|| new_relative.to_string_lossy().replace('\\', "/"));
    if let Ok(conn) = db::init_db(&app_handle) {
        let root_key = vault_tree::vault_root_key(&tree_root);
        let added_folders = vault_tree::move_folder_tree_rows(
            &conn,
            &root_key,
            &old_prefix,
            &new_prefix,
            &old_rel,
            &new_rel,
        )
        .unwrap_or_default();
        let removed_folders: Vec<String> = added_folders
            .iter()
            .filter_map(|new_folder| {
                new_folder
                    .strip_prefix(&new_rel)
                    .map(|suffix| format!("{old_rel}{suffix}"))
            })
            .collect();
        bump_dictionary_revision(&app_handle);
        let mut draft = vault_tree::VaultTreeDeltaDraft::new("moved");
        draft.moved_entries.push(vault_tree::VaultTreeDeltaMove {
            kind: "folder".into(),
            old_relative_path: old_rel,
            new_relative_path: new_rel,
        });
        draft.added_folders = added_folders;
        draft.removed_folders = removed_folders;
        vault_tree::emit_delta_best_effort(
            &app_handle,
            Some(&conn),
            &tree_root,
            &root_key,
            draft,
        );
    }
    Ok(())
}

#[tauri::command]
async fn delete_file(
    app_handle: tauri::AppHandle,
    file_path: String,
) -> Result<(), String> {
    crate::offload::write(move || delete_file_blocking(app_handle, file_path)).await
}

fn delete_file_blocking(
    app_handle: tauri::AppHandle,
    file_path: String,
) -> Result<(), String> {
    let _mutation = knowledge::operations::lock()?;
    let scope = knowledge::current(&app_handle)?;
    let router = relocation::router_from_app(&app_handle);
    let logical = relocation::logical_path_for_input(&router, &scope.root, Path::new(&file_path));
    let physical = router.resolve_physical_for_read(&scope.root, &logical);
    let file_id = path_util::path_id(&logical);
    knowledge::validate_path(&app_handle, &logical)?;
    if physical.exists() {
        suppress_self_write(&physical, SELF_WRITE_MASK_MS);
        suppress_self_write(&logical, SELF_WRITE_MASK_MS);
        fs::remove_file(&physical).map_err(|e| e.to_string())?;
    }
    // The masked Remove event never reaches the watcher, so purge the note's
    // graph rows and folder summary count here.
    if let Ok(conn) = db::init_db(&app_handle) {
        let parent_rel: Option<String> = conn
            .query_row(
                "SELECT COALESCE(parent_rel,'') FROM notes WHERE id=?1",
                params![file_id],
                |r| r.get(0),
            )
            .ok();
        let parent_rel = parent_rel
            .unwrap_or_else(|| vault_tree::note_parent_rel(&scope.root, &file_id));
        purge_deleted_note_rows(&conn, &file_id);
        let root_key = vault_tree::vault_root_key(&scope.root);
        let _ = vault_tree::adjust_folder_note_count(&conn, &root_key, &parent_rel, -1);
        let _ = knowledge::publish_path_change(&app_handle, &conn, &file_id);
        bump_dictionary_revision(&app_handle);
        let mut draft = vault_tree::VaultTreeDeltaDraft::new("deleted");
        draft.removed_paths.push(file_id);
        vault_tree::emit_delta_best_effort(
            &app_handle,
            Some(&conn),
            &scope.root,
            &root_key,
            draft,
        );
    }
    Ok(())
}

fn table_has_note_id_column(conn: &rusqlite::Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name='note_id')",
        [table],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

/// Moves semantic rows keyed by note path so a rename/re-key never loses
/// embeddings through the legacy `notes` row cascade.
pub(crate) fn move_note_embedding_rows(
    conn: &rusqlite::Connection,
    old_id: &str,
    new_id: &str,
) -> Result<(), String> {
    for table in [
        "embeddings",
        "block_embeddings",
        "note_embeddings",
        "block_vectors_i8",
    ] {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [table],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if !exists || !table_has_note_id_column(conn, table) {
            continue;
        }
        conn.execute(
            &format!("UPDATE OR REPLACE {table} SET note_id=?1 WHERE note_id=?2"),
            params![new_id, old_id],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn rename_file(
    app_handle: tauri::AppHandle,
    old_path: String,
    new_path: String,
) -> Result<(), String> {
    crate::offload::write(move || rename_file_blocking(app_handle, old_path, new_path)).await
}

fn rename_file_blocking(
    app_handle: tauri::AppHandle,
    old_path: String,
    new_path: String,
) -> Result<(), String> {
    let _mutation = knowledge::operations::lock()?;
    let scope = knowledge::current(&app_handle)?;
    let router = relocation::router_from_app(&app_handle);
    let old_logical =
        relocation::logical_path_for_input(&router, &scope.root, Path::new(&old_path));
    let new_logical =
        relocation::logical_path_for_input(&router, &scope.root, Path::new(&new_path));
    let old = router.resolve_physical_for_read(&scope.root, &old_logical);
    let new = router.resolve_physical_for_write(&scope.root, &new_logical);
    knowledge::validate_path(&app_handle, &old_logical)?;
    knowledge::validate_path(&app_handle, &new_logical)?;

    let old_id = path_util::path_id(&old_logical);
    let new_id = path_util::path_id(&new_logical);
    let same_identity = path_util::compare_key(&old_id) == path_util::compare_key(&new_id);
    if old_id == new_id {
        return Ok(());
    }
    if new.exists() && !same_identity {
        return Err("A note already exists at the destination".into());
    }
    if !old.exists() {
        return Err(format!("Source file not found: {old_path}"));
    }

    if let Some(parent) = new.parent() {
        if !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    suppress_self_write(&old, SELF_WRITE_MASK_MS);
    suppress_self_write(&new, SELF_WRITE_MASK_MS);
    if same_identity {
        // Windows can reject or no-op a direct case-only rename; move through
        // a temporary sibling while keeping the same file identity.
        let tmp = temp_sibling_path(&new);
        fs::rename(&old, &tmp).map_err(|e| e.to_string())?;
        if let Err(error) = fs::rename(&tmp, &new) {
            let _ = fs::rename(&tmp, &old);
            return Err(error.to_string());
        }
    } else {
        fs::rename(&old, &new).map_err(|e| e.to_string())?;
    }
    let conn = db::init_db(&app_handle)?;
    let old_parent: String = conn
        .query_row(
            "SELECT COALESCE(parent_rel,'') FROM notes WHERE id=?1",
            params![old_id],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| vault_tree::note_parent_rel(&scope.root, &old_id));
    let old_aliases = note_aliases(&conn, &old_id);
    let content = if path_util::is_markdown_path(Path::new(&new_id)) {
        fs::read_to_string(&new).map_err(|e| e.to_string())?
    } else {
        String::new()
    };
    knowledge::move_path(&conn, &old_id, &new_id)?;
    if path_util::is_markdown_path(Path::new(&new_id)) {
        knowledge::sync_file(&app_handle, Path::new(&new_id), &content)?;
    }
    let aliases = watcher::extract_aliases(&content);
    let title = Path::new(&new_id)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let (mtime_ns, size_bytes) = vault_tree::stat_for_path(&new);
    let new_parent = vault_tree::note_parent_rel(&scope.root, &new_id);
    let _ = db::upsert_note_with_stat(
        &conn,
        &new_id,
        &title,
        &new_id,
        &aliases,
        mtime_ns,
        size_bytes,
        Some(&new_parent),
    );
    let _ = db::sync_note_tags(&conn, &new_id, &content);
    let _ = db::update_links_flat(
        &conn,
        &new_id,
        &db::extract_applied_links(&content),
    );
    // Move embeddings BEFORE deleting the old notes row, whose FK cascade
    // would otherwise drop them.
    move_note_embedding_rows(&conn, &old_id, &new_id)?;
    // Legacy rows keyed by the old path identity follow the rename.
    drop_moved_note_row(&conn, &old_id, &new_id);
    let _ = conn.execute(
        "UPDATE backlinks SET source_path=?1 WHERE source_path=?2",
        params![new_id, old_id],
    );
    let _ = conn.execute(
        "UPDATE backlinks SET target_path=?1 WHERE target_path=?2",
        params![new_id, old_id],
    );
    let _ = conn.execute(
        "UPDATE OR REPLACE links SET source=?1 WHERE source=?2",
        params![new_id, old_id],
    );
    let root_key = vault_tree::vault_root_key(&scope.root);
    let _ = vault_tree::move_folder_note_count(&conn, &root_key, &old_parent, &new_parent);
    let mut new_aliases: Vec<String> = aliases
        .iter()
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
        .collect();
    new_aliases.sort();
    if old_aliases != new_aliases || old_id != new_id {
        bump_dictionary_revision(&app_handle);
    }
    let _ = knowledge::publish_path_change(&app_handle, &conn, &new_id);
    let old_rel = vault_tree::relative_slashes(&scope.root, Path::new(&old_id)).unwrap_or_default();
    let new_rel = vault_tree::relative_slashes(&scope.root, Path::new(&new_id)).unwrap_or_default();
    let mut draft = vault_tree::VaultTreeDeltaDraft::new("moved");
    draft.moved_entries.push(vault_tree::VaultTreeDeltaMove {
        kind: "note".into(),
        old_relative_path: old_rel,
        new_relative_path: new_rel,
    });
    vault_tree::emit_delta_best_effort(
        &app_handle,
        Some(&conn),
        &scope.root,
        &root_key,
        draft,
    );
    Ok(())
}

#[tauri::command]
async fn run_ingestion_script(
    app: tauri::AppHandle,
    script_command: String,
    vault_path: String,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let key = knowledge::blocks::hash(&script_command);
        knowledge::jobs::run(
            &app,
            "EXTRACT",
            10,
            &key,
            serde_json::json!({"custom":true}),
            |job| {
                knowledge::models::authorize(
                    &app,
                    "Custom ingestion subprocess",
                    "EXTRACT",
                    &script_command,
                    false,
                    false,
                )?;
                if script_command.trim().is_empty() {
                    return Err("No script command provided".into());
                }
                let vault_path = path_util::resolve_vault_root(Path::new(&vault_path))?
                    .to_string_lossy()
                    .to_string();
                knowledge::validate_path(&app, Path::new(&vault_path))?;
                let formatted = script_command.replace("{vault_path}", &vault_path);
                #[cfg(windows)]
                let mut cmd = {
                    let mut c = Command::new("cmd");
                    c.args(["/C", &formatted]).creation_flags(0x08000000);
                    c
                };
                #[cfg(not(windows))]
                let mut cmd = {
                    let mut c = Command::new("sh");
                    c.args(["-c", &formatted]);
                    c
                };
                #[cfg(unix)]
                {
                    use std::os::unix::process::CommandExt;
                    cmd.process_group(0);
                }
                let mut child = cmd
                    .current_dir(&vault_path)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| e.to_string())?;
                let stdout = capture_ingestion_output(child.stdout.take().unwrap());
                let stderr = capture_ingestion_output(child.stderr.take().unwrap());
                let status = loop {
                    if job.check().is_err()
                        || config::load_runtime_config(&app)
                            .unwrap_or_default()
                            .models
                            .privacy
                            == knowledge::models::PrivacyMode::StrictLocal
                    {
                        stop_ingestion_child(&mut child);
                        return Err("Extraction cancelled".into());
                    }
                    if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                        break status;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                };
                let out = String::from_utf8_lossy(&stdout.join().unwrap_or_default()).to_string();
                let err = String::from_utf8_lossy(&stderr.join().unwrap_or_default()).to_string();
                if status.success() {
                    Ok(out)
                } else {
                    Err(format!("Extraction failed: {out}\n{err}"))
                }
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}
fn capture_ingestion_output(
    mut pipe: impl std::io::Read + Send + 'static,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut output = Vec::new();
        let mut bytes = [0; 8192];
        loop {
            match pipe.read(&mut bytes) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let remaining = (4 * 1024 * 1024usize).saturating_sub(output.len());
                    output.extend_from_slice(&bytes[..n.min(remaining)]);
                }
            }
        }
        output
    })
}
fn stop_ingestion_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGTERM);
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .creation_flags(0x08000000)
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Joins a pipe-reader thread only if it finished before `deadline`. A
/// grandchild process that inherited the pipe can keep the reader blocked
/// after the extractor exits; detaching at the deadline prevents Rust from
/// hanging forever while still draining all normal completions.
fn join_reader_until(handle: std::thread::JoinHandle<()>, deadline: std::time::Instant) {
    while !handle.is_finished() {
        if std::time::Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let _ = handle.join();
}

/// Bounded drain of the extractor's stdout/stderr reader threads.
fn drain_extractor_pipes(
    stdout: std::thread::JoinHandle<()>,
    stderr: std::thread::JoinHandle<()>,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    join_reader_until(stdout, deadline);
    join_reader_until(stderr, deadline);
}

const MIN_SUPPORTED_PYTHON: (u32, u32) = (3, 10);
// onnxruntime currently publishes no Python 3.15 wheels, so faster-whisper
// cannot be installed there. Stop at the newest version the ingest stack can
// resolve and let the platform installer provide Python 3.12 when needed.
const MAX_SUPPORTED_PYTHON: (u32, u32) = (3, 14);
// Prefer the version Prism's installer and CI use, then newer and older
// supported interpreters.
const PREFERRED_PYTHON_MINORS: [u32; 5] = [12, 13, 14, 11, 10];

fn python_is_supported(version: (u32, u32)) -> bool {
    version >= MIN_SUPPORTED_PYTHON && version <= MAX_SUPPORTED_PYTHON
}

#[cfg(target_os = "windows")]
fn python_candidates() -> Vec<String> {
    let mut candidates = Vec::new();
    for minor in PREFERRED_PYTHON_MINORS {
        candidates.push(format!(
            "%LOCALAPPDATA%\\Python\\pythoncore-3.{minor}-64\\python.exe"
        ));
        candidates.push(format!(
            "%LOCALAPPDATA%\\Python\\pythoncore-3.{minor}-32\\python.exe"
        ));
        candidates.push(format!(
            "%LOCALAPPDATA%\\Programs\\Python\\Python3{minor}\\python.exe"
        ));
        candidates.push(format!("%ProgramFiles%\\Python3{minor}\\python.exe"));
    }
    candidates.extend(["python.exe".to_string(), "python3.exe".to_string()]);
    candidates
}

#[cfg(target_os = "macos")]
fn python_candidates() -> Vec<String> {
    let mut candidates = Vec::new();
    for minor in PREFERRED_PYTHON_MINORS {
        candidates.extend([
            format!("/opt/homebrew/bin/python3.{minor}"),
            format!("/opt/homebrew/opt/python@3.{minor}/bin/python3.{minor}"),
            format!("/usr/local/bin/python3.{minor}"),
            format!("/usr/local/opt/python@3.{minor}/bin/python3.{minor}"),
            format!(
                "/Library/Frameworks/Python.framework/Versions/3.{minor}/bin/python3.{minor}"
            ),
            format!("python3.{minor}"),
        ]);
    }
    candidates.extend([
        "/opt/homebrew/bin/python3".to_string(),
        "/opt/homebrew/opt/python/bin/python3".to_string(),
        "/usr/local/bin/python3".to_string(),
        "/usr/local/opt/python/bin/python3".to_string(),
        "python3".to_string(),
        "python".to_string(),
    ]);
    candidates
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn python_candidates() -> Vec<String> {
    let mut candidates = Vec::new();
    for minor in PREFERRED_PYTHON_MINORS {
        candidates.extend([
            format!("python3.{minor}"),
            format!("/usr/bin/python3.{minor}"),
            format!("/usr/local/bin/python3.{minor}"),
        ]);
    }
    candidates.extend(["python3".to_string(), "python".to_string()]);
    candidates
}

fn expand_python_candidate(candidate: &str) -> String {
    candidate
        .replace(
            "%LOCALAPPDATA%",
            &std::env::var("LOCALAPPDATA").unwrap_or_default(),
        )
        .replace(
            "%ProgramFiles%",
            &std::env::var("ProgramFiles").unwrap_or_default(),
        )
}

fn python_version(command: &str) -> Option<(u32, u32)> {
    let output = std::process::Command::new(command)
        .arg("--version")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = format!(
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let mut parts = text.split_whitespace();
    let _python_label = parts.find(|part| *part == "Python")?;
    let mut pieces = parts.next()?.split('.');
    let version = (pieces.next()?.parse().ok()?, pieces.next()?.parse().ok()?);
    Some(version)
}

#[cfg(target_os = "windows")]
fn py_launcher_python(minor: u32) -> Option<String> {
    let output = std::process::Command::new("py")
        .arg(format!("-3.{minor}"))
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if path.is_empty() {
        None
    } else {
        Some(path)
    }
}

fn find_supported_python() -> Option<String> {
    #[cfg(target_os = "windows")]
    for minor in PREFERRED_PYTHON_MINORS {
        if let Some(path) = py_launcher_python(minor) {
            if python_version(&path).is_some_and(python_is_supported) {
                return Some(path);
            }
        }
    }

    python_candidates().into_iter().find_map(|candidate| {
        let expanded = expand_python_candidate(&candidate);
        match python_version(&expanded) {
            Some(version) if python_is_supported(version) => Some(expanded),
            _ => None,
        }
    })
}

fn find_python() -> String {
    find_supported_python().unwrap_or_else(|| {
        #[cfg(target_os = "windows")]
        return "py".to_string();
        #[cfg(not(target_os = "windows"))]
        return "python3".to_string();
    })
}

// Interpreter for the isolated ingestion venv (~/.prism/env). The extractor
// bootstraps this venv on first run (see master_extractor.py); prefer it once
// it exists and fall back to a system interpreter otherwise.
fn prism_env_python(app: &tauri::AppHandle) -> Option<PathBuf> {
    let home = app.path().home_dir().ok()?;
    #[cfg(target_os = "windows")]
    let candidate = home
        .join(".prism")
        .join("env")
        .join("Scripts")
        .join("python.exe");
    #[cfg(not(target_os = "windows"))]
    let candidate = home.join(".prism").join("env").join("bin").join("python");
    if !candidate.exists() {
        return None;
    }
    let candidate = candidate.to_string_lossy().to_string();
    python_version(&candidate)
        .is_some_and(python_is_supported)
        .then(|| PathBuf::from(candidate))
}

fn find_prism_python(app: &tauri::AppHandle) -> String {
    prism_env_python(app)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(find_python)
}

// Helper to find Extractor script
fn resolve_resource_file(app: &tauri::AppHandle, relative_subpath: &str) -> PathBuf {
    if let Ok(resource_dir) = app.path().resource_dir() {
        // 1. Try the full relative subpath (e.g. "Extractor Final/master_extractor.py")
        let p1 = resource_dir.join(relative_subpath);
        if p1.exists() {
            return p1;
        }
        // 2. Try inside the _up_ staging directory (dev builds)
        let p2 = resource_dir.join("_up_").join(relative_subpath);
        if p2.exists() {
            return p2;
        }
        // 2b. Directory resources are copied under their configured parent.
        let p2b = resource_dir.join("resources").join(relative_subpath);
        if p2b.exists() {
            return p2b;
        }
        // 3. Tauri may flatten globs — also try just the filename at the resource root
        if let Some(filename) = std::path::Path::new(relative_subpath).file_name() {
            let p3 = resource_dir.join(filename);
            if p3.exists() {
                return p3;
            }
            let p4 = resource_dir.join("_up_").join(filename);
            if p4.exists() {
                return p4;
            }
        }
    }

    // Dev fallback: walk up from cwd looking for the directory
    if let Ok(cwd) = std::env::current_dir() {
        let p1 = cwd.join(relative_subpath);
        if p1.exists() {
            return p1;
        }
        let p1b = cwd.join("resources").join(relative_subpath);
        if p1b.exists() {
            return p1b;
        }
        let p2 = cwd.parent().unwrap_or(&cwd).join(relative_subpath);
        if p2.exists() {
            return p2;
        }
        // Also try one more level up (e.g. cwd might be src-tauri)
        let p3 = cwd
            .parent()
            .unwrap_or(&cwd)
            .parent()
            .unwrap_or(&cwd)
            .join(relative_subpath);
        if p3.exists() {
            return p3;
        }
    }

    PathBuf::from(relative_subpath)
}

#[tauri::command]
async fn run_builtin_extractor_async(
    app: tauri::AppHandle,
    window: Window,
    vault_path: String,
    ingest_type: String,
    value: String,
    yt_method: String,
) -> Result<String, String> {
    let validating = app.clone();
    offload::read(move || {
        let vault_path = path_util::resolve_vault_root(Path::new(&vault_path))?;
        knowledge::validate_path(&validating, &vault_path)
    })
    .await?;
    let plan = knowledge::documents::prepare_document_import(
        app,
        window,
        knowledge::documents::PrepareRequest {
            folder: String::new(),
            kind: ingest_type,
            value,
            method: yt_method,
            saved_revision: None,
            ocr_mode: knowledge::documents::OcrMode::Adaptive,
            video_visual_analysis: knowledge::documents::VideoVisualMode::Ocr,
            web_crawl_scope: None,
            max_sublinks: None,
        },
    )
    .await?;
    Ok(format!(
        "Extraction ready for review. Import {} has not written any notes.",
        plan.id
    ))
}
pub(crate) struct PythonRun {
    pub success: bool,
    pub stderr_tail: String,
}

/// Read a child pipe without assuming UTF-8. Windows Python/pip can emit
/// locale-encoded bytes; a strict `lines()` reader stops on the first invalid
/// sequence and closes the pipe, which makes the child's next write fail with
/// an opaque "Invalid argument" error.
fn stream_child_lines<R: std::io::Read>(stream: R, mut on_line: impl FnMut(String)) {
    use std::io::{BufRead, BufReader};
    let mut reader = BufReader::new(stream);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) => break,
            Ok(_) => {
                let mut line = String::from_utf8_lossy(&buffer).into_owned();
                if line.ends_with('\n') {
                    line.pop();
                }
                if line.ends_with('\r') {
                    line.pop();
                }
                on_line(line);
            }
            Err(_) => break,
        }
    }
}

/// Launch the Python extractor for one or more sources and wait for it.
///
/// The caller decides what success means: a single-source import expects a
/// Markdown note, while a batch may accept partial output and report missing
/// files individually. This helper only owns authorization, environment
/// preparation, process streaming and cancellation.
pub(crate) fn run_python_extractor(
    app: &tauri::AppHandle,
    window: &tauri::Window,
    vault_path: &str,
    ingest_type: &str,
    values: &[String],
    yt_method: &str,
    ocr_mode: &str,
    job: &knowledge::jobs::JobContext,
    files_from: Option<&Path>,
    video_visual_analysis: knowledge::documents::VideoVisualMode,
    vision_config: Option<&str>,
) -> Result<PythonRun, String> {
    let _ = window;
    let authorization = serde_json::json!({
        "sources": values,
        "method": yt_method,
    })
    .to_string();
    knowledge::models::authorize(
        app,
        "Python document extractor",
        "EXTRACT",
        &authorization,
        false,
        false,
    )?;

    let script_path = resolve_resource_file(app, "Extractor Final/master_extractor.py");
    if !script_path.exists() {
        return Err(format!(
            "Extractor script not found at path: {:?}",
            script_path
        ));
    }

    // If no supported Python is available, install the platform prerequisites
    // before launching the extractor. This is only reached on first setup (or
    // after an old environment was removed), so normal ingestion is unchanged.
    let needs_installer = prism_env_python(app).is_none() && find_supported_python().is_none();
    if needs_installer {
        let installer_output = run_extractor_installer_blocking(app.clone())?;
        for line in installer_output.lines() {
            let _ = app.emit("ingestion-progress", format!("[Prism Installer] {line}"));
        }
    }

    let python_cmd = find_prism_python(app);
    let _ = app.emit(
        "ingestion-progress",
        format!("[Prism] Python interpreter: {python_cmd}"),
    );

    // The legacy extractor writes logs/downloads relative to its script.
    // Run a copy in staging so it cannot publish into installed resources.
    let runtime_dir = Path::new(vault_path).join("legacy-runtime");
    fs::create_dir_all(&runtime_dir).map_err(|e| e.to_string())?;
    let staged_script = runtime_dir.join("master_extractor.py");
    fs::copy(&script_path, &staged_script).map_err(|e| e.to_string())?;
    let clean_script_path = staged_script
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();

    let mut cmd = Command::new(&python_cmd);
    // Unbuffered so extractor progress streams to the panel instead of
    // arriving in one block on exit (block-buffered pipe symptom: frozen %).
    // UTF-8 keeps Windows pipes from carrying locale-encoded bytes.
    cmd.env("PYTHONUNBUFFERED", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .arg("-u");
    cmd.arg(clean_script_path);
    cmd.arg("--vault");
    cmd.arg(vault_path);
    cmd.arg("--ocr");
    cmd.arg(ocr_mode);
    cmd.arg("--video-visual");
    cmd.arg(video_visual_analysis.canonical());
    cmd.arg("--yt_method");
    cmd.arg(yt_method);
    let resolved_vision_config = if video_visual_analysis.wants_vision() {
        vision_config
            .map(str::to_owned)
            .or_else(|| resolve_vision_config(app, video_visual_analysis))
    } else {
        None
    };
    if let Some(vision_config) = resolved_vision_config {
        cmd.env("PRISM_VISION_CONFIG", vision_config);
    }

    if let Some(manifest) = files_from {
        cmd.arg("--files-from");
        cmd.arg(manifest);
    } else if ingest_type == "url" {
        cmd.arg("--urls");
        for value in values {
            cmd.arg(value);
        }
    } else {
        cmd.arg("--files");
        for value in values {
            cmd.arg(value);
        }
    }

    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    job.check()?;
    if config::load_runtime_config(app)
        .unwrap_or_default()
        .models
        .privacy
        == knowledge::models::PrivacyMode::StrictLocal
    {
        return Err(
            "Strict Local blocks extractor subprocesses with uncontrolled egress".into(),
        );
    }
    let mut child = cmd
        .current_dir(vault_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to launch extractor: {}", e))?;

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    // Keep the last stderr lines so a silent failure (or a successful exit
    // with no note) can explain itself instead of surfacing only a generic
    // "no output" error.
    let stderr_tail = Arc::new(Mutex::new(Vec::<String>::new()));
    // The extractor prints a terminal banner once its work item is finished.
    // Helper/ffmpeg threads occasionally linger after that; the watchdog below
    // terminates the child cleanly so the job never hangs forever.
    let saw_terminal_banner = Arc::new(AtomicBool::new(false));
    let saw_failure_banner = Arc::new(AtomicBool::new(false));

    let app_clone = app.clone();
    let stdout_banner = Arc::clone(&saw_terminal_banner);
    let stdout_failure = Arc::clone(&saw_failure_banner);
    let stdout_handle = std::thread::spawn(move || {
        stream_child_lines(stdout, |line| {
            if line.contains("COMPLETED SUCCESSFULLY!") || line.contains("ITEM(S) FAILED.") {
                stdout_banner.store(true, Ordering::SeqCst);
            }
            if line.contains("ITEM(S) FAILED.") {
                stdout_failure.store(true, Ordering::SeqCst);
            }
            let _ = app_clone.emit("ingestion-progress", line);
        });
    });

    let app_clone_err = app.clone();
    let tail_clone = Arc::clone(&stderr_tail);
    let stderr_handle = std::thread::spawn(move || {
        stream_child_lines(stderr, |line| {
            let _ = app_clone_err.emit("ingestion-error", &line);
            if let Ok(mut tail) = tail_clone.lock() {
                tail.push(line);
                if tail.len() > 40 {
                    tail.remove(0);
                }
            }
        });
    });

    let mut last_privacy_check = std::time::Instant::now();
    let mut terminal_seen_at: Option<std::time::Instant> = None;
    let exit_success = loop {
        if job.check().is_err() {
            stop_ingestion_child(&mut child);
            drain_extractor_pipes(stdout_handle, stderr_handle);
            return Err("Extraction cancelled".into());
        }
        // Privacy settings rarely change mid-run: poll the JSON config at
        // most once per second instead of ten times per second.
        if last_privacy_check.elapsed() >= std::time::Duration::from_secs(1) {
            last_privacy_check = std::time::Instant::now();
            if config::load_runtime_config(app)
                .unwrap_or_default()
                .models
                .privacy
                == knowledge::models::PrivacyMode::StrictLocal
            {
                stop_ingestion_child(&mut child);
                drain_extractor_pipes(stdout_handle, stderr_handle);
                return Err("Extraction cancelled".into());
            }
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status.success();
        }
        if saw_terminal_banner.load(Ordering::SeqCst) {
            let seen = *terminal_seen_at.get_or_insert_with(std::time::Instant::now);
            if seen.elapsed() >= std::time::Duration::from_secs(5) {
                let success = !saw_failure_banner.load(Ordering::SeqCst);
                stop_ingestion_child(&mut child);
                break success;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };

    // Join the pipe readers before returning so no late `ingestion-progress`
    // event can arrive after the import command completes. Bounded to 500 ms:
    // a grandchild that inherited the pipe can keep it open forever.
    drain_extractor_pipes(stdout_handle, stderr_handle);
    let stderr_tail = stderr_tail
        .lock()
        .map(|lines| lines.join("\n"))
        .unwrap_or_default();
    Ok(PythonRun {
        success: exit_success,
        stderr_tail,
    })
}

pub(crate) struct ExtractionRun {
    pub success: bool,
    pub stderr_tail: String,
}

pub(crate) struct ExtractionEngineRequest<'a> {
    pub vault_path: &'a str,
    pub kind: &'a str,
    /// Source values for the native Rust worker (`path|ocr-mode` allowed).
    pub native_values: &'a [String],
    /// Source values for Python authorization/arguments when no manifest is used.
    pub authorization_values: &'a [String],
    pub manifest: Option<&'a Path>,
    pub yt_method: &'a str,
    pub ocr_mode: knowledge::documents::OcrMode,
    pub video_visual_analysis: knowledge::documents::VideoVisualMode,
    pub web_crawl_scope: &'a str,
    pub max_sublinks: usize,
    pub authorization: serde_json::Value,
    pub vision_config: Option<String>,
}

fn looks_vision_capable(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    [
        "gemini", "gemma-4", "gemma4", "gpt-4o", "gpt-4.1", "gpt-5", "claude", "qwen3-vl",
        "qwen3.5", "qwen2.5-vl", "llava", "pixtral", "vision", "-vl", "deepseek-vl",
        "deepseek_vl", "kimi-vl", "glm-4v", "glm-4.1v", "omni", "o3", "o4",
    ]
    .iter()
    .any(|needle| model.contains(needle))
}

fn provider_supports_vision(profile: &knowledge::models::ConfiguredModel) -> bool {
    profile
        .capabilities
        .iter()
        .any(|capability| {
            matches!(
                capability.to_ascii_lowercase().as_str(),
                "vision" | "image" | "multimodal" | "vlm"
            )
        })
        || looks_vision_capable(&profile.config.model)
}

fn is_local_provider_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_owned))
        .is_some_and(|host| matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1"))
}

fn vision_config_json(provider: &str, base_url: &str, model: &str, api_key: &str) -> String {
    serde_json::json!({
        "provider": provider,
        "baseUrl": base_url,
        "model": model,
        "apiKey": api_key
    })
    .to_string()
}

fn resolve_local_vision_tier_from_status(
    app: &tauri::AppHandle,
    status: &crate::local_llm::LocalLlmStatus,
    requested: Option<&str>,
) -> Option<String> {
    let requested = requested.map(str::trim).filter(|value| !value.is_empty());
    let tier = match requested {
        Some(value) => crate::local_llm::tier_for_model_or_id(value)?,
        None => crate::local_llm::tier_for_model_or_id(&status.selected_tier)?,
    };
    let mmproj_installed = status
        .tiers
        .iter()
        .find(|candidate| candidate.id == tier.id)
        .map(|candidate| candidate.mmproj_installed)
        .unwrap_or_else(|| {
            status.selected_tier.eq_ignore_ascii_case(tier.id) && status.mmproj_installed
        });
    if !mmproj_installed {
        return None;
    }
    let is_active = status.selected_tier.eq_ignore_ascii_case(tier.id);
    if status.running && is_active {
        if let Some(endpoint) = status
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|endpoint| !endpoint.is_empty())
        {
            return Some(vision_config_json(
                "openai-compatible",
                endpoint,
                tier.model_id,
                "",
            ));
        }
    }
    match tauri::async_runtime::block_on(crate::local_llm::ensure_started_for_tier(
        app,
        Some(tier.id),
    )) {
        Ok((endpoint, model_id)) => {
            let endpoint = endpoint.trim();
            if endpoint.is_empty() {
                return None;
            }
            let model = if model_id.trim().is_empty() {
                tier.model_id
            } else {
                model_id.as_str()
            };
            Some(vision_config_json(
                "openai-compatible",
                endpoint,
                model,
                "",
            ))
        }
        Err(_) if status.running => status
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|endpoint| !endpoint.is_empty())
            .map(|endpoint| {
                vision_config_json("openai-compatible", endpoint, tier.model_id, "")
            }),
        Err(_) => None,
    }
}

fn resolve_local_vision_tier(app: &tauri::AppHandle, requested: Option<&str>) -> Option<String> {
    let status = crate::local_llm::local_llm_status_blocking(app.clone()).ok()?;
    resolve_local_vision_tier_from_status(app, &status, requested)
}

fn resolve_configured_vision_route(
    app: &tauri::AppHandle,
    route: &config::OmniRouteConfig,
    strict_local: bool,
) -> Option<String> {
    let provider = route.provider.trim();
    let base_url = route.base_url.trim();
    let model = route.model.trim();
    let managed_local = provider.eq_ignore_ascii_case(crate::local_llm::PROVIDER_ID)
        || crate::local_llm::is_sentinel_base_url(base_url);
    if managed_local {
        let requested = if model.is_empty() { None } else { Some(model) };
        return resolve_local_vision_tier(app, requested);
    }
    if base_url.is_empty() || model.is_empty() {
        return None;
    }
    let local_http = is_local_provider_url(base_url);
    if strict_local && !local_http {
        return None;
    }
    let Ok(key) = tauri::async_runtime::block_on(config::provider_key_async(route)) else {
        return None;
    };
    let provider_lower = provider.to_ascii_lowercase();
    if key.is_empty()
        && !local_http
        && !matches!(provider_lower.as_str(), "ollama" | "lmstudio" | "llamacpp")
    {
        return None;
    }
    Some(vision_config_json(provider, base_url, model, &key))
}

/// Resolves an optional vision-capable provider for `vision` /
/// `ocr_and_vision` video analysis. Prefers the explicit `VIDEO_VISION` route,
/// then an installed managed local Qwen 3.5 tier with the vision projector,
/// then any vision-capable configured provider (cloud providers are skipped
/// under Strict Local privacy).
pub(crate) fn resolve_vision_config(
    app: &tauri::AppHandle,
    video_visual: knowledge::documents::VideoVisualMode,
) -> Option<String> {
    if !video_visual.wants_vision() {
        return None;
    }
    let cfg = config::load_runtime_config(app).unwrap_or_default();
    let strict_local = cfg.models.privacy == knowledge::models::PrivacyMode::StrictLocal;
    if let Some(route_id) = cfg.models.routes.get("VIDEO_VISION") {
        let route_id = route_id.trim();
        if !route_id.is_empty() {
            if let Some(profile) = cfg
                .models
                .providers
                .iter()
                .find(|profile| profile.id == route_id)
            {
                if let Some(resolved) =
                    resolve_configured_vision_route(app, &profile.config, strict_local)
                {
                    return Some(resolved);
                }
            }
        }
    }
    if let Ok(status) = crate::local_llm::local_llm_status_blocking(app.clone()) {
        if status.mmproj_installed {
            if let Some(resolved) = resolve_local_vision_tier_from_status(app, &status, None) {
                return Some(resolved);
            }
        }
    }
    if strict_local {
        return None;
    }
    for profile in cfg.models.providers.iter().filter(|profile| {
        profile
            .capabilities
            .iter()
            .any(|capability| capability.eq_ignore_ascii_case("generation"))
            && provider_supports_vision(profile)
    }) {
        if let Some(resolved) =
            resolve_configured_vision_route(app, &profile.config, strict_local)
        {
            return Some(resolved);
        }
    }
    if looks_vision_capable(&cfg.omni_route.model) {
        if let Some(resolved) =
            resolve_configured_vision_route(app, &cfg.omni_route, strict_local)
        {
            return Some(resolved);
        }
    }
    None
}

/// Shared ingestion engine router used by single and batch imports.
/// Prefers the Rust worker when configured, then falls back once to Python.
pub(crate) fn run_extraction_engine(
    app: &tauri::AppHandle,
    window: &tauri::Window,
    request: ExtractionEngineRequest<'_>,
    job: &knowledge::jobs::JobContext,
) -> Result<ExtractionRun, String> {
    #[cfg(feature = "ingest-rust")]
    if config::load_runtime_config(app)
        .unwrap_or_default()
        .ingestion_engine
        == config::IngestionEngine::Rust
    {
        knowledge::models::authorize(
            app,
            "Document extractor subprocess",
            "EXTRACT",
            &request.authorization.to_string(),
            false,
            false,
        )?;
        let vision_config = if request.video_visual_analysis.wants_vision() {
            request
                .vision_config
                .clone()
                .or_else(|| resolve_vision_config(app, request.video_visual_analysis))
        } else {
            None
        };
        let result = native_ingest::run(
            app,
            window,
            request.vault_path,
            native_ingest::RunSpec {
                kind: request.kind,
                values: request.native_values,
                method: request.yt_method,
                ocr_mode: request.ocr_mode.canonical(),
                video_visual: request.video_visual_analysis.canonical(),
                web_crawl_scope: request.web_crawl_scope,
                max_sublinks: request.max_sublinks,
                vision_config: vision_config.as_deref(),
            },
            || {
                job.check()?;
                if config::load_runtime_config(app)
                    .unwrap_or_default()
                    .models
                    .privacy
                    == knowledge::models::PrivacyMode::StrictLocal
                {
                    return Err("Extraction cancelled".into());
                }
                Ok(())
            },
        );
        match result {
            Ok(_) => {
                return Ok(ExtractionRun {
                    success: true,
                    stderr_tail: String::new(),
                })
            }
            Err(error) if error == "Extraction cancelled" || job.check().is_err() => {
                return Err(error)
            }
            Err(error) if error.starts_with("FALLBACK_ATTEMPTED:") => return Err(error),
            Err(error) => {
                let _ = app.emit(
                    "ingestion-progress",
                    format!(
                        "[Prism] Rust engine failed ({error}); retrying once with Python."
                    ),
                );
            }
        }
    }
    #[cfg(not(feature = "ingest-rust"))]
    let _ = request.native_values;
    let run = run_python_extractor(
        app,
        window,
        request.vault_path,
        request.kind,
        request.authorization_values,
        request.yt_method,
        request.ocr_mode.canonical(),
        job,
        request.manifest,
        request.video_visual_analysis,
        request.vision_config.as_deref(),
    )?;
    Ok(ExtractionRun {
        success: run.success,
        stderr_tail: run.stderr_tail,
    })
}

async fn extract_to_stage_async(
    app: tauri::AppHandle,
    window: Window,
    vault_path: String,
    ingest_type: String,
    value: String,
    yt_method: String,
    ocr_mode: knowledge::documents::OcrMode,
    video_visual_analysis: knowledge::documents::VideoVisualMode,
    web_crawl_scope: String,
    max_sublinks: usize,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let key = knowledge::blocks::hash(&format!(
            "{ingest_type}:{value}:{yt_method}:{}:{}:{}:{}",
            ocr_mode.canonical(),
            video_visual_analysis.canonical(),
            web_crawl_scope,
            max_sublinks
        ));
        knowledge::jobs::run(
            &app,
            "EXTRACT",
            10,
            &key,
            serde_json::json!({"type":ingest_type}),
            |job| {
                if vault_path.trim().is_empty() {
                    return Err("Please select a note vault folder first.".to_string());
                }
                let vault_path = path_util::resolve_vault_root(Path::new(&vault_path))?
                    .to_string_lossy()
                    .to_string();

                knowledge::validate_path(&app, Path::new(&vault_path))?;
                let source_path = value
                    .rsplit_once('|')
                    .filter(|(_, suffix)| {
                        knowledge::documents::OcrMode::parse(suffix).is_some()
                    })
                    .map(|(p, _)| p)
                    .unwrap_or(&value);
                let source_hash = if ingest_type == "file" {
                    knowledge::documents::file_hash(Path::new(source_path))?
                } else {
                    String::new()
                };
                let authorization =
                    serde_json::json!({"source":value,"revision":source_hash,"method":yt_method})
                        .to_string();
                let run = run_extraction_engine(
                    &app,
                    &window,
                    ExtractionEngineRequest {
                        vault_path: &vault_path,
                        kind: &ingest_type,
                        native_values: std::slice::from_ref(&value),
                        authorization_values: std::slice::from_ref(&value),
                        manifest: None,
                        yt_method: &yt_method,
                        ocr_mode,
                        video_visual_analysis,
                        web_crawl_scope: &web_crawl_scope,
                        max_sublinks,
                        authorization: serde_json::from_str(&authorization)
                            .map_err(|e| e.to_string())?,
                        vision_config: None,
                    },
                    job,
                )?;
                let detail = if run.stderr_tail.trim().is_empty() {
                    String::new()
                } else {
                    format!("\nExtractor stderr:\n{}", run.stderr_tail)
                };
                if !run.success {
                    return Err(if detail.is_empty() {
                        "Extraction failed. Check logs for details.".to_string()
                    } else {
                        format!("Extraction failed.{detail}")
                    });
                }
                // A restarted/re-exec'd extractor used to exit 0 before the
                // replacement process wrote anything. Keep that from looking
                // like success to the import pipeline.
                let has_markdown = fs::read_dir(&vault_path)
                    .ok()
                    .into_iter()
                    .flatten()
                    .filter_map(Result::ok)
                    .any(|entry| entry.path().extension().is_some_and(|ext| ext == "md"));
                if has_markdown {
                    Ok("Extraction completed successfully.".to_string())
                } else {
                    Err(format!(
                        "Extractor exited without producing a Markdown document.{detail}"
                    ))
                }
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractorEnvStatus {
    /// ready | needs_setup | needs_python
    pub state: String,
    pub detail: String,
    pub python: Option<String>,
}

fn extractor_env_marker(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path()
        .home_dir()
        .ok()
        .map(|home| home.join(".prism").join("env").join(".prism-ready"))
}

fn extractor_env_status_inner(app: &tauri::AppHandle) -> ExtractorEnvStatus {
    let script = resolve_resource_file(app, "Extractor Final/master_extractor.py");
    let script_hash = crate::knowledge::documents::file_hash(&script).unwrap_or_default();
    let python = prism_env_python(app);
    if python.is_none() && find_supported_python().is_none() {
        return ExtractorEnvStatus {
            state: "needs_python".into(),
            detail: "Python 3.10-3.14 is required for document extraction (3.15 is not yet supported). Install Python 3.12 and retry.".into(),
            python: None,
        };
    }
    let python = python.map(|p| p.to_string_lossy().to_string());
    let marker = extractor_env_marker(app);
    let marker_json = marker
        .as_ref()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    let ready = marker_json
        .as_ref()
        .and_then(|value| value["scriptHash"].as_str())
        .is_some_and(|stored| !script_hash.is_empty() && stored == script_hash);
    if ready {
        ExtractorEnvStatus {
            state: "ready".into(),
            detail: "The isolated extractor environment is ready.".into(),
            python,
        }
    } else {
        ExtractorEnvStatus {
            state: "needs_setup".into(),
            detail: "The isolated extractor environment has not been prepared for this build.".into(),
            python,
        }
    }
}

static EXTRACTOR_SETUP_LOCK: Mutex<()> = Mutex::new(());

#[tauri::command]
async fn extractor_env_status(
    app: tauri::AppHandle,
) -> Result<ExtractorEnvStatus, String> {
    crate::offload::read(move || Ok(extractor_env_status_blocking(app))).await
}

fn extractor_env_status_blocking(
    app: tauri::AppHandle,
) -> ExtractorEnvStatus {
    extractor_env_status_inner(&app)
}

/// Prepare the isolated Python environment once (first launch, or after an
/// app update changes the extractor/requirements). The platform installer
/// calls the same `--bootstrap-only` mode, so both paths share one source of
/// truth for the dependency list.
#[tauri::command]
async fn prepare_extractor_environment(
    app: tauri::AppHandle,
    window: Window,
) -> Result<ExtractorEnvStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = EXTRACTOR_SETUP_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = extractor_env_status_inner(&app);
        if current.state != "needs_setup" {
            return Ok(current);
        }
        let _ = &window;
        let script = resolve_resource_file(&app, "Extractor Final/master_extractor.py");
        let python = find_prism_python(&app);
        let _ = app.emit(
            "ingestion-progress",
            format!("[Prism Setup] Preparing document extractor with {python}"),
        );
        let mut cmd = Command::new(&python);
        cmd.env("PYTHONUNBUFFERED", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .arg("-u")
            .arg(&script)
            .arg("--bootstrap-only")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x08000000);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Could not start the extractor environment setup: {e}"))?;
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let tail = Arc::new(Mutex::new(Vec::<String>::new()));
        let out_app = app.clone();
        std::thread::spawn(move || {
            stream_child_lines(stdout, |line| {
                let _ = out_app.emit("ingestion-progress", format!("[Prism Setup] {line}"));
            });
        });
        let err_app = app.clone();
        let err_tail = Arc::clone(&tail);
        std::thread::spawn(move || {
            stream_child_lines(stderr, |line| {
                let _ = err_app.emit("ingestion-error", format!("[Prism Setup] {line}"));
                if let Ok(mut lines) = err_tail.lock() {
                    lines.push(line);
                    if lines.len() > 40 {
                        lines.remove(0);
                    }
                }
            });
        });
        let status = child
            .wait()
            .map_err(|e| format!("Extractor environment setup failed: {e}"))?;
        std::thread::sleep(std::time::Duration::from_millis(100));
        let detail = tail
            .lock()
            .map(|lines| lines.join("\n"))
            .unwrap_or_default();
        let after = extractor_env_status_inner(&app);
        if after.state == "ready" {
            let _ = app.emit(
                "ingestion-progress",
                "[Prism Setup] Extractor environment ready.",
            );
            Ok(after)
        } else if status.success() {
            Err(format!(
                "Extractor environment setup finished but the environment is still not ready. {}",
                after.detail
            ))
        } else {
            Err(format!(
                "Extractor environment setup failed.{}",
                if detail.trim().is_empty() {
                    String::new()
                } else {
                    format!("\n{detail}")
                }
            ))
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn run_extractor_installer(
    app: tauri::AppHandle,
) -> Result<String, String> {
    crate::offload::read(move || run_extractor_installer_blocking(app)).await
}

fn run_extractor_installer_blocking(
    app: tauri::AppHandle,
) -> Result<String, String> {
    let _guard = EXTRACTOR_SETUP_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    #[cfg(target_os = "windows")]
    let script_name = "Extractor Final/windows_Installer.bat";
    #[cfg(target_os = "macos")]
    let script_name = "Extractor Final/mac_Installer.sh";
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let script_name = "Extractor Final/linux_Installer.sh";

    let installer_path = resolve_resource_file(&app, script_name);
    if !installer_path.exists() {
        return Err(format!(
            "Installer script not found at path: {:?}",
            installer_path
        ));
    }

    #[cfg(target_os = "windows")]
    let clean_installer_path = installer_path
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();

    #[cfg(target_os = "windows")]
    let mut cmd = std::process::Command::new("cmd");
    #[cfg(target_os = "windows")]
    cmd.arg("/C");
    #[cfg(target_os = "windows")]
    cmd.arg(clean_installer_path);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);

    #[cfg(not(target_os = "windows"))]
    let mut cmd = std::process::Command::new("bash");
    #[cfg(not(target_os = "windows"))]
    cmd.arg(installer_path.to_string_lossy().to_string());

    let output = cmd
        .output()
        .map_err(|e| format!("Failed to run installer script: {}", e))?;

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    if output.status.success() {
        Ok(format!(
            "Extractor Installation Succeeded:\n\n{}\n{}",
            stdout, stderr
        ))
    } else {
        Err(format!("Installer Error:\n{}\n{}", stdout, stderr))
    }
}

#[tauri::command]
async fn append_ingestion_log(
    app: tauri::AppHandle,
    level: String,
    message: String,
) -> Result<(), String> {
    crate::offload::write(move || append_ingestion_log_blocking(app, level, message)).await
}

fn append_ingestion_log_blocking(
    app: tauri::AppHandle,
    level: String,
    message: String,
) -> Result<(), String> {
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    let home = app.path().home_dir().map_err(|e| e.to_string())?;
    let log_dir = home.join(".prism");
    fs::create_dir_all(&log_dir).map_err(|e| e.to_string())?;

    let log_path = log_dir.join("ingestion.log");

    let epoch_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs() as i64;

    let (year, month, day, hour, minute, second) = civil_from_epoch(epoch_secs);
    let line = format!(
        "[{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}] [{level}] {message}\n"
    );

    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| e.to_string())?;
    file.write_all(line.as_bytes()).map_err(|e| e.to_string())?;

    Ok(())
}

/// Convert UNIX epoch seconds to UTC calendar fields (Howard Hinnant's civil-from-days algorithm).
pub(crate) fn civil_from_epoch(epoch_secs: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = epoch_secs.div_euclid(86_400);
    let secs_of_day = epoch_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };

    (year, month, day, hour, minute, second)
}

/// Appends an app action/error log line. Logs are written to a folder named
/// `appLogs` (next to the existing `.prism` data), organized by date:
///
/// ```text
/// ~/.prism/appLogs/2026-08-14/actions.log   <- app actions (info level)
/// ~/.prism/appLogs/2026-08-14/errors.log    <- app errors
/// ```
///
/// Each line carries a full timestamp: `[YYYY-MM-DD HH:MM:SS] [LEVEL] message`.
#[tauri::command]
async fn append_app_log(
    app: tauri::AppHandle,
    level: String,
    message: String,
) -> Result<(), String> {
    crate::offload::write(move || append_app_log_blocking(app, level, message)).await
}

fn append_app_log_blocking(
    app: tauri::AppHandle,
    level: String,
    message: String,
) -> Result<(), String> {
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    let home = app.path().home_dir().map_err(|e| e.to_string())?;
    let log_root = home.join(".prism").join("appLogs");

    let epoch_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs() as i64;

    let (year, month, day, hour, minute, second) = civil_from_epoch(epoch_secs);

    // Daily subfolder so logs are naturally sorted by date.
    let day_dir = log_root.join(format!("{year:04}-{month:02}-{day:02}"));
    fs::create_dir_all(&day_dir).map_err(|e| e.to_string())?;

    let level_upper = level.to_uppercase();
    let file_name = if level_upper == "ERROR" || level_upper == "WARN" {
        "errors.log"
    } else {
        "actions.log"
    };
    let log_path = day_dir.join(file_name);

    let line = format!(
        "[{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}] [{level_upper}] {message}\n"
    );

    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| e.to_string())?;
    file.write_all(line.as_bytes()).map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
async fn format_note_content(
    content: String,
) -> Result<String, String> {
    crate::offload::read(move || format_note_content_blocking(content)).await
}

fn format_note_content_blocking(
    content: String,
) -> Result<String, String> {
    Ok(knowledge::models::format(&content))
}

#[tauri::command]
async fn record_note_version(
    app_handle: tauri::AppHandle,
    note_path: String,
    content: String,
) -> Result<Option<i64>, String> {
    let _writing = crate::offload::writing();
    // Version recording reconstructs the latest content (applying every delta)
    // and runs a Myers diff — on a large formatted note that's a real CPU
    // spike, so it must not run on the main thread (it froze the UI on the
    // Format button).
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::init_db(&app_handle)?;
        db::history::record_note_version(&conn, &note_path, &content)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn reconstruct_note_version(
    app_handle: tauri::AppHandle,
    note_path: String,
    target_delta_id: Option<i64>,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::init_db(&app_handle)?;
        db::history::reconstruct_note_version(&conn, &note_path, target_delta_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_note_history(
    app_handle: tauri::AppHandle,
    note_path: String,
) -> Result<Option<db::history::NoteVersionHistory>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::init_db(&app_handle)?;
        db::history::get_note_history(&conn, &note_path)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_all_reconstructed_versions(
    app_handle: tauri::AppHandle,
    note_path: String,
) -> Result<Vec<db::history::ReconstructedVersion>, String> {
    // Reconstructing a long history replays every delta patch — move it off
    // the main thread too.
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::init_db(&app_handle)?;
        db::history::get_all_reconstructed_versions(&conn, &note_path)
    })
    .await
    .map_err(|e| e.to_string())?
}

// --- Runtime config bridge --------------------------------------------------

/// Which built-in ingestion engine is selected, and whether the native Rust
/// worker is present in this install. Python default; Rust is opt-in and
/// reports unavailable when the runtime was not bundled.
#[tauri::command]
async fn get_ingestion_engine_status(
    app: tauri::AppHandle,
) -> Result<serde_json::Value, String> {
    crate::offload::read(move || Ok(get_ingestion_engine_status_blocking(app))).await
}

fn get_ingestion_engine_status_blocking(
    app: tauri::AppHandle,
) -> serde_json::Value {
    let engine = config::load_runtime_config(&app)
        .unwrap_or_default()
        .ingestion_engine;
    let engine_name = match engine {
        config::IngestionEngine::Rust => "rust",
        config::IngestionEngine::Python => "python",
    };
    #[cfg(feature = "ingest-rust")]
    {
        match native_ingest::executable(&app) {
            Some(path) => serde_json::json!({
                "engine": engine_name,
                "rustAvailable": true,
                "rustPath": path.to_string_lossy(),
            }),
            None => serde_json::json!({
                "engine": engine_name,
                "rustAvailable": false,
                "rustPath": null,
                "reason": "Rust runtime not bundled; use Python or stage ingest-runtime.",
            }),
        }
    }
    #[cfg(not(feature = "ingest-rust"))]
    {
        serde_json::json!({
            "engine": engine_name,
            "rustAvailable": false,
            "rustPath": null,
            "reason": "This build excludes the Rust worker; use Python.",
        })
    }
}

/// Returns the persisted runtime config, or `None` on first run (no
/// `~/.prism/settings.json` yet) so the frontend can migrate legacy
/// localStorage settings before saving.
fn normalize_vault_path_setting(path: &str) -> String {
    if path.trim().is_empty() {
        return path.to_string();
    }
    path_util::resolve_vault_root(Path::new(path))
        .map(|root| root.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string())
}

#[tauri::command]
async fn get_runtime_config(
    app: tauri::AppHandle,
) -> Result<Option<config::RuntimeConfig>, String> {
    crate::offload::write(move || Ok(get_runtime_config_blocking(app))).await
}

fn get_runtime_config_blocking(
    app: tauri::AppHandle,
) -> Option<config::RuntimeConfig> {
    // Reading the settings can rewrite them (key and path migration).
    let _settings = config::lock_settings();
    let mut cfg = config::load_runtime_config(&app)?;
    let resolved_vault = normalize_vault_path_setting(&cfg.vault_path);
    let vault_changed = resolved_vault != cfg.vault_path;
    cfg.vault_path = resolved_vault;
    let keys_need_save = !cfg.omni_route.api_key.is_empty()
        || cfg
            .models
            .providers
            .iter()
            .any(|p| !p.config.api_key.is_empty());
    if keys_need_save || vault_changed {
        if config::save_runtime_config(&app, &cfg).is_ok() {
            cfg = config::load_runtime_config(&app)?;
        } else if keys_need_save {
            cfg.omni_route.api_key.clear();
            for provider in &mut cfg.models.providers {
                provider.config.api_key.clear();
            }
        }
    }
    Some(cfg)
}

/// Persists the runtime config to disk and hot-applies the live-tunable
/// embedding parameters (similarity threshold, backfill batch) to the cached
/// engine without a restart.
#[tauri::command]
async fn save_runtime_config(
    app: tauri::AppHandle,
    mut config: config::RuntimeConfig,
) -> Result<config::SettingsSaveResult, String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        let _settings = config::lock_settings();
        config.vault_path = normalize_vault_path_setting(&config.vault_path);
        let settings = config::save_runtime_config(&app, &config)?;
        let state = app.state::<AppState>();
        let runtime_warning =
            crate::engine::embeddings::apply_embedding_runtime_config(&state, &settings).err();
        Ok(config::SettingsSaveResult {
            settings,
            runtime_warning,
        })
    })
    .await
    .map_err(|_| {
        "Settings save task failed; reopen Settings to check the persisted values".to_string()
    })?
}

/// Purges version-history rows older than `retention_days` (0 = keep all).
/// Invoked on startup and whenever the retention setting changes.
#[tauri::command]
async fn purge_expired_history(
    app_handle: tauri::AppHandle,
    retention_days: u64,
) -> Result<usize, String> {
    crate::offload::write(move || purge_expired_history_blocking(app_handle, retention_days)).await
}

fn purge_expired_history_blocking(
    app_handle: tauri::AppHandle,
    retention_days: u64,
) -> Result<usize, String> {
    let conn = db::init_db(&app_handle)?;
    db::history::purge_expired_history(&conn, retention_days)
}

// --- Unified chat library ----------------------------------------------------
// Co-Pilot + Notebook conversation history, vault-scoped. Co-Pilot turns
// persist here directly; Notebook sessions are linked by backend id.

#[tauri::command]
async fn create_chat_session(
    app_handle: tauri::AppHandle,
    title: String,
    origin: String,
) -> Result<db::chat::ChatSession, String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        let scope = knowledge::current(&app_handle)?;
        let conn = db::init_db(&app_handle)?;
        db::chat::create_session(&conn, &scope.vault_id, &title, &origin)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn list_chat_sessions(
    app_handle: tauri::AppHandle,
    query: Option<String>,
    origin: Option<String>,
    limit: Option<i64>,
) -> Result<Vec<db::chat::ChatSession>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = knowledge::current(&app_handle)?;
        let conn = db::init_db(&app_handle)?;
        db::chat::list_sessions(
            &conn,
            &scope.vault_id,
            query.as_deref(),
            origin.as_deref(),
            limit.unwrap_or(100),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn rename_chat_session(
    app_handle: tauri::AppHandle,
    id: String,
    title: String,
) -> Result<db::chat::ChatSession, String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        let scope = knowledge::current(&app_handle)?;
        let conn = db::init_db(&app_handle)?;
        db::chat::rename_session(&conn, &scope.vault_id, &id, &title)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn delete_chat_session(app_handle: tauri::AppHandle, id: String) -> Result<bool, String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        let scope = knowledge::current(&app_handle)?;
        let conn = db::init_db(&app_handle)?;
        db::chat::delete_session(&conn, &scope.vault_id, &id)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_chat_messages(
    app_handle: tauri::AppHandle,
    session_id: String,
    limit: Option<i64>,
    offset: Option<i64>,
) -> Result<Vec<db::chat::ChatMessage>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = knowledge::current(&app_handle)?;
        let conn = db::init_db(&app_handle)?;
        db::chat::get_messages(
            &conn,
            &scope.vault_id,
            &session_id,
            limit.unwrap_or(200),
            offset.unwrap_or(0),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn append_chat_message(
    app_handle: tauri::AppHandle,
    session_id: String,
    role: String,
    content: String,
    metadata: Option<String>,
) -> Result<db::chat::ChatMessage, String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        let scope = knowledge::current(&app_handle)?;
        let conn = db::init_db(&app_handle)?;
        db::chat::append_message(
            &conn,
            &scope.vault_id,
            &session_id,
            &role,
            &content,
            metadata.as_deref(),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn replace_chat_transcript(
    app_handle: tauri::AppHandle,
    session_id: String,
    messages: Vec<(String, String, Option<String>)>,
) -> Result<usize, String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        let scope = knowledge::current(&app_handle)?;
        let conn = db::init_db(&app_handle)?;
        if study::managed(&scope, &session_id)? {
            return Ok(0);
        }
        db::chat::replace_messages(&conn, &scope.vault_id, &session_id, &messages)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn unlink_notebook_session(
    app_handle: tauri::AppHandle,
    notebook_session_id: String,
) -> Result<bool, String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        let scope = knowledge::current(&app_handle)?;
        let conn = db::init_db(&app_handle)?;
        db::chat::unlink_notebook_session(&conn, &scope.vault_id, &notebook_session_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Fully closes Prism and starts a fresh instance of the current executable.
/// Unlike a webview reload, this tears down and restarts the whole Tauri
/// process so anything initialized at startup (watcher, DB caches, etc.) is
/// rebuilt. The new process is detached so it survives the exit of this one.
#[tauri::command]
async fn relaunch_app(app: tauri::AppHandle) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Failed to resolve executable: {e}"))?;
    std::process::Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to relaunch: {e}"))?;
    app.exit(0);
    Ok(())
}

/// Searches the web and returns the top results. DuckDuckGo is tried first;
/// when it serves a bot challenge, public keyless APIs (Wikipedia, Stack
/// Exchange, Hacker News) keep search usable. See `search::run`.
#[tauri::command]
async fn web_search(app: tauri::AppHandle, query: String) -> Result<Vec<WebSearchResult>, String> {
    search::run(app, query).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "windows")]
    if std::env::args().any(|arg| arg == "--verify-onnx-runtime") {
        let result =
            engine::embeddings::initialize_safely(engine::embeddings::initialize_windows_runtime);
        if let Err(error) = &result {
            eprintln!("{error}");
        }
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    }

    tauri::Builder::default()
        .manage(knowledge::KnowledgeRuntime::default())
        .manage(research::Assets::default())
        // Asynchronous: a media request reads up to 32 MiB from disk.
        .register_asynchronous_uri_scheme_protocol("prism-media", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                responder.respond(research::response(&app, request));
            });
        })
        // Rust-backed fetch (reqwest) so the AI Co-Pilot's OpenAI SDK calls
        // don't depend on the webview's network stack (see Cargo.toml note).
        .plugin(tauri_plugin_http::init())
        .setup(|app| {
            #[cfg(desktop)]
            app.handle()
                .plugin(tauri_plugin_updater::Builder::new().build())?;

            app.manage(AppState {
                linker: Mutex::new(None),
                db_path: Mutex::new(None),
                watcher_path: Mutex::new(None),
                watcher_stop: Mutex::new(None),
                embeddings: app.state::<knowledge::KnowledgeRuntime>().embeddings.clone(),
                embeddings_init: Arc::new(Mutex::new(())),
                linker_cache: Mutex::new(None),
                dictionary_revision: AtomicU64::new(0),
            });

            // Disable WebView2's browser accelerator keys (Ctrl+P print, Ctrl+R /
            // F5 reload, Ctrl+O open-file, Ctrl+F find, F12 / Ctrl+Shift+I
            // devtools, tab/window management, zoom, back/forward navigation,
            // ...). These are handled by the browser process BEFORE the page can
            // preventDefault them, so the native setting is the only reliable way
            // to kill them. With the setting off, the browser ignores the keys
            // AND still delivers the key events to the page — the app's own
            // shortcuts (Ctrl+S save, Ctrl+F find-in-note, editor keybindings)
            // keep working.
            #[cfg(windows)]
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.with_webview(|webview| unsafe {
                    if let Ok(core) = webview.controller().CoreWebView2() {
                        if let Ok(settings) = core.Settings() {
                            // AreBrowserAcceleratorKeysEnabled lives on the
                            // Settings3 interface — up-cast and disable.
                            if let Ok(settings3) = settings
                                .cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3>()
                            {
                                let _ = settings3.SetAreBrowserAcceleratorKeysEnabled(false);
                            }
                        }
                    }
                });
            }
            knowledge::jobs::recover_at_start(app.handle());
            let lifecycle_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    let idle = config::load_runtime_config(&lifecycle_app).unwrap_or_default().models.idle_seconds.max(30);
                    let state = lifecycle_app.state::<AppState>();
                    let Ok(mut slot) = state.embeddings.lock() else { continue; };
                    if slot.as_ref().and_then(|r|r.as_ref().ok()).is_some_and(|engine| Arc::strong_count(engine)==1 && engine.idle_for().as_secs()>=idle) { *slot=None; structure::gemma::unload(); }
                }
            });
            // Build the native application menu bar (File / Edit / View).
            // On macOS this renders in the system menu bar even with decorations off;
            // on Windows it provides keyboard-shortcut handling.
            let menu = menu::build_app_menu(app.handle())?;
            app.set_menu(menu)?;
            menu::setup_menu_handler(app);

            if cfg!(debug_assertions) {
                app.handle().plugin(
                    tauri_plugin_log::Builder::default()
                        .level(log::LevelFilter::Info)
                        .build(),
                )?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            research::research_asset, research::research_read, research::research_close,
            research::research_open_pdf, research::research_import_attachment, research::research_annotations, research::research_save_annotations,
            study::study_request,
            study::study_generate,
            study::study_chat,
            study::exports::study_export,
            study::exports::study_save_as_note,
            study::podcast_tts::get_podcast_tts_status,
            study::podcast_tts::study_preview_voice,
            study::podcast_tts::study_generate_podcast_audio,
            knowledge::knowledge_snapshot,
            knowledge::get_knowledge_blocks,
            knowledge::search::search_knowledge,
            knowledge::search::get_relations,
            knowledge::retrieval::plan_retrieval,
            knowledge::retrieval::get_context,
            knowledge::documents::prepare_document_import,
            knowledge::documents::prepare_document_batch,
            knowledge::documents::commit_document_batch,
            knowledge::documents::list_document_imports,
            knowledge::documents::get_document_preview,
            knowledge::documents::update_document_import,
            knowledge::documents::commit_document_import,
            knowledge::documents::get_document_source,
            knowledge::documents::open_document_source,
            knowledge::documents::list_note_document_sources,
            knowledge::documents::recover_document_import,
            knowledge::agent::agent_list_tools,
            knowledge::agent::agent_call_tool,
            knowledge::agent::agent_list_pending,
            knowledge::agent::agent_resolve_pending,
            knowledge::agent::agent_undo_last,
            knowledge::agent::agent_list_operations,
            knowledge::agent::agent_recheck_operation,
            knowledge::agent::agent_undo_operation,
            knowledge::jobs::list_knowledge_jobs,
            knowledge::jobs::cancel_knowledge_job,
            knowledge::agent::prepare_ai_enhancement,
            knowledge::models::execute_model,
            knowledge::models::cancel_model_request_command,
            knowledge::note_io::read_note_chunk,
            knowledge::note_io::begin_note_save,
            knowledge::note_io::append_note_save,
            knowledge::note_io::finish_note_save,
            knowledge::note_io::cancel_note_save,
            knowledge::models::model_service_status,
            knowledge::models::list_approvals,
            knowledge::models::resolve_approval,
            init_linker,
            get_vault_dictionary,
            get_topic_groups,
            rename_topic_tag,
            index_note,
            get_incoming_backlinks,
            start_watching_vault,
            stop_watching_vault,
            linker_scan,
            linker_diff,
            linker_apply,
            apply_approved_links,
            add_denied_link,
            get_denied_links,
            remove_denied_link,
            scan_unlinked_mentions,
            get_backlinks_for_note,
            get_graph,
            get_graph_version,
            resolve_note_refs,
            vault_tree::get_vault_tree_snapshot,
            linker::mentions::scan_note_mentions,
            linker::mentions::get_incoming_mentions,
            topics::get_topic_summaries,
            topics::get_topic_notes,
            duplicate_note,
            graph_api::get_graph_neighborhood,
            graph_api::get_graph_binary,
            graph_api::get_graph_nodes,
            graph_api::find_graph_nodes,
            resolver::find_notes_by_title,
            engine::embeddings::get_embedding_progress,
            relocation::relocate_vault_entry,
            open_vault,
            index_vault,
            select_file,
            select_files,
            select_ingest_folder,
            select_folder,
            write_file,
            read_file,
            create_file,
            create_folder,
            delete_folder,
            rename_folder,
            delete_file,
            rename_file,
            run_ingestion_script,
            run_builtin_extractor_async,
            run_extractor_installer,
            extractor_env_status,
            prepare_extractor_environment,
            append_ingestion_log,
            append_app_log,
            generate_and_store_embedding,
            generate_and_store_block_embeddings,
            find_block_related_notes,
            find_semantic_related_notes,
            engine::embeddings::get_embedding_model_status,
            backfill_embeddings,
            setup_omniroute_environment,
            format_note_content,
            structure::get_structure_model_status,
            structure::inspect_note_structure,
            structure::preview_note_format,
            structure::plan_note_split,
            structure::apply_note_split,
            record_note_version,
            reconstruct_note_version,
            get_note_history,
            get_all_reconstructed_versions,
            get_runtime_config,
            save_runtime_config,
            get_ingestion_engine_status,
            purge_expired_history,
            create_chat_session,
            list_chat_sessions,
            rename_chat_session,
            delete_chat_session,
            get_chat_messages,
            append_chat_message,
            replace_chat_transcript,
            unlink_notebook_session,
            relaunch_app,
            web_search,
            knowledge::research::research_start,
            knowledge::research::research_cancel,
            knowledge::research::research_get,
            knowledge::research::research_add_sources,
            knowledge::research::notes::research_create_notes,
            knowledge::research::research_add_url,
            knowledge::research::research_preview,
            auth::auth_capabilities,
            auth::auth_start_oauth,
            auth::auth_disconnect,
            auth::provider_test_connection,
            auth::provider_list_models,
            auth::detect_local_providers,
            local_llm::local_llm_status,
            local_llm::local_llm_download,
            local_llm::local_llm_cancel_download,
            local_llm::local_llm_delete,
            local_llm::local_llm_start,
            local_llm::local_llm_stop,
            fonts::list_custom_fonts,
            fonts::import_custom_font,
            fonts::read_custom_font_data,
            fonts::delete_custom_font,
            mcp_search::web_search_mcp_status,
            mcp_search::web_search_mcp_install,
            mcp_search::web_search_mcp_set_enabled
        ])
        .build(app_context())
        .expect("error while building tauri application")
        .run(|_, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                offload::drain(std::time::Duration::from_secs(30));
                mcp_search::shutdown();
                local_llm::shutdown();
            }
        });
}

#[cfg(feature = "settings-smoke")]
mod settings_smoke;
#[cfg(feature = "settings-smoke")]
pub use settings_smoke::run as run_settings_smoke;

fn app_context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

#[cfg(test)]
mod scale_files_tests {
    use super::*;

    #[test]
    fn atomic_write_keeps_exact_content_and_rejects_readonly_targets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Note.md");
        fs::write(&path, "a\r\nb\r\n").unwrap();
        atomic_write_note_file(&path, "x\ny\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "x\ny\n");

        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms).unwrap();
        let error = atomic_write_note_file(&path, "changed").unwrap_err();
        assert!(error.contains("read-only"), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "x\ny\n");
        let mut perms = fs::metadata(&path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&path, perms).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn atomic_write_retries_then_falls_back_when_file_is_open_without_delete_sharing() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Open.md");
        fs::write(&path, "old").unwrap();
        let holder = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0x1 | 0x2)
            .open(&path)
            .unwrap();
        let start = std::time::Instant::now();
        atomic_write_note_file(&path, "new").unwrap();
        let elapsed = start.elapsed();
        assert!(
            elapsed >= std::time::Duration::from_millis(150),
            "should retry rename before falling back ({elapsed:?})"
        );
        drop(holder);
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_preserves_symlinks_and_permissions() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("Target.md");
        let link = dir.path().join("Link.md");
        fs::write(&target, "old").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&target, &link).unwrap();
        atomic_write_note_file(&link, "new").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "permissions must be preserved");
    }

    #[test]
    fn moving_embedding_rows_survives_note_rekey() {
        let database = db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        for id in ["/vault/Old.md", "/vault/New.md"] {
            conn.execute(
                "INSERT INTO notes(id,title,path,updated_at) VALUES (?1,'N',?1,1)",
                params![id],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO embeddings(note_id,vector,updated_at) VALUES ('/vault/Old.md', x'00', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO block_embeddings(note_id,block_id,text,vector,updated_at)
             VALUES ('/vault/Old.md','b1','text', x'00', 1)",
            [],
        )
        .unwrap();
        move_note_embedding_rows(conn, "/vault/Old.md", "/vault/New.md").unwrap();
        let note_rows: i64 = conn
            .query_row(
                "SELECT count(*) FROM embeddings WHERE note_id='/vault/New.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let block_rows: i64 = conn
            .query_row(
                "SELECT count(*) FROM block_embeddings WHERE note_id='/vault/New.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let old_rows: i64 = conn
            .query_row(
                "SELECT count(*) FROM embeddings WHERE note_id='/vault/Old.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!((note_rows, block_rows, old_rows), (1, 1, 0));
    }
}

#[cfg(test)]
mod child_pipe_tests {
    use super::stream_child_lines;

    #[test]
    fn reader_survives_invalid_utf8_and_keeps_later_lines() {
        let mut lines = Vec::new();
        stream_child_lines(
            std::io::Cursor::new(b"first\r\n\x85invalid\nthird\n".to_vec()),
            |line| lines.push(line),
        );
        assert_eq!(lines, vec!["first", "\u{FFFD}invalid", "third"]);
    }
}

#[cfg(test)]
mod backend_concurrency_tests {
    use super::*;
    use std::sync::mpsc;

    fn test_app_state() -> AppState {
        AppState {
            linker: Mutex::new(None),
            db_path: Mutex::new(None),
            watcher_path: Mutex::new(None),
            watcher_stop: Mutex::new(None),
            embeddings: Arc::new(Mutex::new(None)),
            embeddings_init: Arc::new(Mutex::new(())),
            linker_cache: Mutex::new(None),
            dictionary_revision: AtomicU64::new(0),
        }
    }

    #[test]
    fn holding_embeddings_init_does_not_block_locking_the_embeddings_slot() {
        let state = Arc::new(test_app_state());
        let init = Arc::clone(&state.embeddings_init);
        let (holding_tx, holding_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let initializer = std::thread::spawn(move || {
            let _guard = init.lock().unwrap();
            holding_tx.send(()).unwrap();
            let _ = release_rx.recv();
        });
        holding_rx.recv().unwrap();

        // Simulates save_runtime_config during a slow model load: it only
        // touches the embeddings slot and must complete without waiting on
        // embeddings_init.
        let worker_state = Arc::clone(&state);
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let locked_slot = worker_state.embeddings.lock().is_ok();
            let applied = engine::embeddings::apply_embedding_runtime_config(
                &worker_state,
                &config::RuntimeConfig::default(),
            );
            let _ = done_tx.send((locked_slot, applied));
        });
        let outcome = done_rx.recv_timeout(std::time::Duration::from_secs(2));
        let _ = release_tx.send(());
        initializer.join().unwrap();
        let outcome = outcome.expect("locking state.embeddings must not wait for embeddings_init");
        worker.join().unwrap();
        let (locked_slot, applied) = outcome;
        assert!(locked_slot);
        assert!(applied.is_ok());
    }
}
