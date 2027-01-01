//! Save selected research sources as plain vault notes.
//!
//! Notes land in `Researched Sources/<batch>/`, where `<batch>` is a safe,
//! frontend-supplied folder segment such as `2026-10-31 15-42-09`. Saving a
//! candidate never touches a notebook: the notes are ordinary Markdown files
//! that the vault indexer picks up like any other note.
use super::{dedupe, store};
use crate::engine::indexer::{suppress_self_write, SELF_WRITE_MASK_MS};
use crate::knowledge::operations;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(crate) const NOTES_ROOT: &str = "Researched Sources";
const MAX_FOLDER_CHARS: usize = 80;
const MAX_FILENAME_CHARS: usize = 80;
const MAX_BATCH: usize = 100;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ResearchNotes {
    /// Actual vault-relative batch folder (collision suffixes included).
    pub folder: String,
    /// Vault-relative paths of the notes written in this batch.
    pub paths: Vec<String>,
    /// How many of them hold only a search excerpt.
    #[serde(default)]
    pub excerpts: usize,
    /// Sources with no text at all, for which nothing was written.
    #[serde(default)]
    pub unread_keys: Vec<String>,
}

/// A resolved snapshot with its extracted text, ready to become a note.
struct ResolvedSource {
    meta: store::SourceMeta,
    text: String,
}

/// A batch that has been written to disk and still needs indexing.
pub(crate) struct PreparedNotes {
    pub result: ResearchNotes,
    pub writes: Vec<(PathBuf, String)>,
}

/// Validates the single folder segment the frontend supplies.
pub(crate) fn validate_folder(folder: &str) -> Result<String, String> {
    let folder = folder.trim();
    if folder.is_empty() {
        return Err("Enter a folder name".into());
    }
    if folder.chars().count() > MAX_FOLDER_CHARS {
        return Err("Folder names are limited to 80 characters".into());
    }
    if folder == "." || folder.contains("..") {
        return Err("Folder names must not contain '.' path segments".into());
    }
    if !folder
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
    {
        return Err(
            "Folder names may only contain letters, numbers, spaces, '-', '_' and '.'".into(),
        );
    }
    Ok(folder.to_owned())
}

fn invalid_filename_char(c: char) -> bool {
    c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

/// Turns a source title into a Windows-safe, collapsed filename stem.
pub(crate) fn sanitize_filename(title: &str) -> String {
    let mut cleaned = String::with_capacity(title.len());
    for c in title.chars() {
        cleaned.push(if invalid_filename_char(c) { ' ' } else { c });
    }
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches(|c: char| c == '.' || c == ' ');
    let mut limited: String = trimmed.chars().take(MAX_FILENAME_CHARS).collect();
    while limited.ends_with('.') || limited.ends_with(' ') {
        limited.pop();
    }
    if limited.is_empty() {
        "Source".into()
    } else {
        limited
    }
}

fn filename_with_suffix(base: &str, index: usize) -> String {
    if index <= 1 {
        return base.to_owned();
    }
    let suffix = format!(" {index}");
    let keep = MAX_FILENAME_CHARS.saturating_sub(suffix.chars().count());
    let mut stem: String = base.chars().take(keep).collect();
    while stem.ends_with('.') || stem.ends_with(' ') {
        stem.pop();
    }
    if stem.is_empty() {
        stem.push_str("Source");
    }
    format!("{stem}{suffix}")
}

/// Returns a stem that is unique both within this batch and on disk.
/// Comparison is case-insensitive so Windows and macOS do not collide later.
pub(crate) fn unique_filename(base: &str, used: &mut HashSet<String>, dir: &Path) -> String {
    // Seed with the directory's existing entries, lowercased, so a case-only
    // difference is treated as a collision even on case-sensitive filesystems.
    let existing: HashSet<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_lowercase))
        .collect();
    let mut index = 1usize;
    loop {
        let candidate = filename_with_suffix(base, index);
        let key = candidate.to_lowercase();
        let path = dir.join(format!("{candidate}.md"));
        if !used.contains(&key) && !existing.contains(&format!("{key}.md")) && !path.exists() {
            used.insert(key);
            return candidate;
        }
        index += 1;
    }
}

fn single_line(value: &str) -> String {
    super::providers::clean_line(value, 2_000)
}

/// A Markdown link to a web address, or its plain text when it is not one.
/// Titles and addresses come from the web.
fn markdown_link(label: &str, url: &str) -> String {
    let label = single_line(label)
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
        .replace('<', "&lt;");
    let Some(url) = super::providers::clean_url(url) else {
        return label;
    };
    let url = url.replace('(', "%28").replace(')', "%29").replace(' ', "%20");
    format!("[{label}]({url})")
}

/// Display title for a note: source title, then domain, then URL, then "Source".
pub(crate) fn source_title(meta: &store::SourceMeta) -> String {
    let title = single_line(&meta.title);
    if !title.is_empty() {
        return title;
    }
    let domain = dedupe::domain(&meta.url);
    if !domain.is_empty() {
        return domain;
    }
    let url = meta.url.trim();
    if !url.is_empty() {
        return url.to_owned();
    }
    "Source".into()
}

/// `YYYY-MM-DD` of a UNIX timestamp where the clock is `offset` from UTC.
fn date_at(epoch_secs: i64, offset: chrono::FixedOffset) -> String {
    chrono::DateTime::from_timestamp(epoch_secs, 0)
        .map(|at| at.with_timezone(&offset).format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// The user's local date, for everything shown, written or told to the model.
pub(crate) fn retrieved_date(epoch_secs: i64) -> String {
    use chrono::{Offset, TimeZone};
    let offset = chrono::Local
        .timestamp_opt(epoch_secs, 0)
        .single()
        .map_or_else(|| chrono::Utc.fix(), |at| at.offset().fix());
    date_at(epoch_secs, offset)
}

/// Quotes a value for a YAML double-quoted scalar.
pub(crate) fn yaml_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Builds the complete Markdown note: YAML frontmatter, title heading, source
/// line, then the extracted text.
pub(crate) fn render_note(meta: &store::SourceMeta, text: &str) -> String {
    let title = source_title(meta);
    let domain = dedupe::domain(&meta.url);
    let url = meta.url.trim();
    let source_line = if url.is_empty() {
        domain.clone()
    } else {
        markdown_link(if domain.is_empty() { url } else { &domain }, url)
    };
    let body = text.trim();
    let body = if body.is_empty() {
        String::new()
    } else {
        format!("\n{body}\n")
    };
    format!(
        "---\ntitle: {}\nsource: {}\ndomain: {}\nretrieved: {}\ntype: source\n---\n\n# {}\n\nSource: {}\n{}",
        yaml_quote(&title),
        yaml_quote(url),
        yaml_quote(&domain),
        yaml_quote(&retrieved_date(meta.fetched_at)),
        single_line(&title).replace('<', "&lt;").replace("![", "["),
        source_line,
        body
    )
}

/// Drops later duplicates by content hash or canonical URL within one batch.
fn dedupe_sources(sources: Vec<ResolvedSource>) -> Vec<ResolvedSource> {
    let mut hashes = HashSet::new();
    let mut urls = HashSet::new();
    sources
        .into_iter()
        .filter(|source| {
            let hash = source.meta.hash.as_str();
            let url = dedupe::normalize_url(&source.meta.url);
            let duplicate_hash = !hash.is_empty() && hashes.contains(hash);
            let duplicate_url = url.as_ref().is_some_and(|url| urls.contains(url));
            if duplicate_hash || duplicate_url {
                return false;
            }
            if !hash.is_empty() {
                hashes.insert(hash.to_owned());
            }
            if let Some(url) = url {
                urls.insert(url);
            }
            true
        })
        .collect()
}

/// Resolves every key from the promoted snapshot first, then the cache. A
/// notebook membership is deliberately not required.
fn resolve_sources(root: &Path, keys: &[String]) -> Result<(Vec<ResolvedSource>, Vec<String>), String> {
    let mut sources = Vec::new();
    let mut unread = Vec::new();
    for raw in keys {
        let key = crate::study::normalize_key(raw);
        let Some(sha) = store::key_sha(&key) else {
            return Err(format!("{key} is not a web source key"));
        };
        match store::source(root, sha) {
            Some((meta, text)) => sources.push(ResolvedSource { meta, text }),
            None => unread.push(key),
        }
    }
    Ok((dedupe_sources(sources), unread))
}

/// Creates `Researched Sources/<folder>`, suffixing ` 2`, ` 3`, ... when the
/// folder already exists. Returns the vault-relative folder and its path.
pub(crate) fn create_batch_folder(root: &Path, folder: &str) -> Result<(String, PathBuf), String> {
    let base = validate_folder(folder)?;
    let parent = root.join(NOTES_ROOT);
    operations::validate(root, &parent)?;
    std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
    let mut index = 1usize;
    loop {
        let name = if index == 1 {
            base.clone()
        } else {
            format!("{base} {index}")
        };
        let dir = parent.join(&name);
        operations::validate(root, &dir)?;
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok((format!("{NOTES_ROOT}/{name}"), dir)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                index += 1;
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// Writes every unique source as a note and returns the files to index.
pub(crate) fn prepare_notes(
    root: &Path,
    keys: &[String],
    folder: &str,
) -> Result<PreparedNotes, String> {
    if keys.is_empty() {
        return Err("Select at least one source to save".into());
    }
    if keys.len() > MAX_BATCH {
        return Err("Save at most 100 sources at once".into());
    }
    let (sources, unread_keys) = resolve_sources(root, keys)?;
    if sources.is_empty() {
        return Ok(PreparedNotes {
            result: ResearchNotes { folder: String::new(), paths: Vec::new(), excerpts: 0, unread_keys },
            writes: Vec::new(),
        });
    }
    let excerpts = sources
        .iter()
        .filter(|source| source.meta.extractor == store::PASSAGES_EXTRACTOR)
        .count();
    let (folder, dir) = create_batch_folder(root, folder)?;
    let mut used = HashSet::new();
    let mut paths = Vec::with_capacity(sources.len());
    let mut writes = Vec::with_capacity(sources.len());
    for source in &sources {
        let stem = unique_filename(&sanitize_filename(&source_title(&source.meta)), &mut used, &dir);
        let path = dir.join(format!("{stem}.md"));
        operations::validate(root, &path)?;
        let content = render_note(&source.meta, &source.text);
        // Mask the create so the watcher does not re-index the same write.
        suppress_self_write(&path, SELF_WRITE_MASK_MS);
        operations::atomic_write(&path, content.as_bytes(), true)?;
        paths.push(format!("{folder}/{stem}.md"));
        writes.push((path, content));
    }
    Ok(PreparedNotes {
        result: ResearchNotes { folder, paths, excerpts, unread_keys },
        writes,
    })
}

/// Gives a note written by `prepare_notes` its tree row, tags and links.
fn place_written_note(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    path: &Path,
    content: &str,
) -> Result<(), String> {
    let id = crate::path_util::path_id(path);
    let title = path.file_stem().unwrap_or_default().to_string_lossy();
    crate::vault_tree::place_note(
        conn,
        &scope.root,
        &scope.vault_id,
        &id,
        &title,
        &crate::watcher::extract_aliases(content),
    )?;
    crate::db::sync_note_tags(conn, &id, content)?;
    crate::db::update_links_flat(conn, &id, &crate::db::extract_applied_links(content))
}

#[tauri::command]
pub async fn research_create_notes(
    app: tauri::AppHandle,
    vault_path: String,
    keys: Vec<String>,
    folder: String,
) -> Result<ResearchNotes, String> {
    let (checked, path) = (app.clone(), vault_path.clone());
    let scope = crate::offload::read(move || crate::study::scope(&checked, &path)).await?;
    super::materialise(&app, scope.root, &keys).await?;
    crate::offload::write(move || research_create_notes_blocking(app, vault_path, keys, folder)).await
}

fn research_create_notes_blocking(
    app: tauri::AppHandle,
    vault_path: String,
    keys: Vec<String>,
    folder: String,
) -> Result<ResearchNotes, String> {
    let scope = crate::study::scope(&app, &vault_path)?;
    let _lock = operations::lock()?;
    crate::study::check(&app, &scope)?;
    let prepared = prepare_notes(&scope.root, &keys, &folder)?;
    if !prepared.writes.is_empty() {
        index_written(&app, &scope, &prepared.writes)?;
    }
    Ok(prepared.result)
}

/// The new notes are masked from the watcher, so their rows are written here.
fn index_written(
    app: &tauri::AppHandle,
    scope: &crate::knowledge::Scope,
    writes: &[(PathBuf, String)],
) -> Result<(), String> {
    let indexed = crate::db::init_db(app).and_then(|conn| {
        for (path, content) in writes {
            crate::knowledge::sync_file(app, path, content)?;
            place_written_note(&conn, scope, path, content)?;
        }
        Ok(())
    });
    let indexed = indexed.or_else(|error: String| {
        for (path, _) in writes {
            let id = crate::path_util::path_id(path);
            crate::knowledge::late_index::or_later(app, &scope.root, &id, Err(error.clone()))?;
        }
        Ok::<(), String>(())
    });
    if let Err(error) = indexed {
        // Files are on disk without rows: the next pass must look.
        crate::vault_tree::note_missed_changes(&scope.root);
        return Err(error);
    }
    Ok(())
}

/// The address in the frontmatter of a source note.
fn note_source(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::File::open(path).ok()?.take(8192).read_to_end(&mut head).ok()?;
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.lines();
    if lines.next()? != "---" {
        return None;
    }
    let value = lines
        .take_while(|line| *line != "---")
        .find_map(|line| line.strip_prefix("source: "))?;
    let value = value.trim();
    let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
    Some(value.replace("\\\"", "\"").replace("\\\\", "\\"))
}

/// The research note already holding one of these pages, vault-relative.
fn saved_note_for(root: &Path, urls: &[&str]) -> Option<String> {
    let wanted: Vec<String> = urls.iter().filter_map(|url| dedupe::normalize_url(url)).collect();
    let mut folders = vec![NOTES_ROOT.to_owned()];
    let mut found = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(root.join(&folder)).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = format!("{folder}/{name}");
            if kind.is_dir() {
                folders.push(relative);
            } else if kind.is_file()
                && name.ends_with(".md")
                && note_source(&entry.path())
                    .and_then(|url| dedupe::normalize_url(&url))
                    .is_some_and(|url| wanted.contains(&url))
            {
                found.push(relative);
            }
        }
    }
    found.into_iter().min()
}

#[derive(Debug, Serialize)]
pub struct UrlNote {
    pub path: String,
    /// The page was saved before; nothing was written.
    pub existing: bool,
}

enum UrlPage {
    Saved(String),
    New(super::fetch::FetchedPage),
}

/// The page to write for `url`, or the note that already holds it.
async fn page_to_save<F, Fut>(root: PathBuf, url: String, fetch: F) -> Result<UrlPage, String>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<super::fetch::FetchedPage, String>>,
{
    super::page_address(&url)?;
    let wanted = url.clone();
    let saved = crate::offload::read(move || Ok(saved_note_for(&root, &[&wanted]))).await?;
    Ok(match saved {
        Some(path) => UrlPage::Saved(path),
        None => UrlPage::New(fetch(url).await?),
    })
}

/// Writes the page into `Researched Sources`, unless a note holds it by now:
/// an address that redirects is only known after the page was read.
fn write_url_note(
    root: &Path,
    requested: &str,
    page: &super::fetch::FetchedPage,
) -> Result<(UrlNote, Option<(PathBuf, String)>), String> {
    if let Some(path) = saved_note_for(root, &[requested, &page.url]) {
        return Ok((UrlNote { path, existing: true }, None));
    }
    let meta = store::SourceMeta {
        url: page.url.clone(),
        title: page.title.clone(),
        fetched_at: page.fetched_at,
        content_type: page.content_type.clone(),
        extractor: store::EXTRACTOR.into(),
        hash: page.hash.clone(),
    };
    let dir = root.join(NOTES_ROOT);
    operations::validate(root, &dir)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stem = unique_filename(&sanitize_filename(&source_title(&meta)), &mut HashSet::new(), &dir);
    let path = dir.join(format!("{stem}.md"));
    operations::validate(root, &path)?;
    let content = render_note(&meta, &page.text);
    suppress_self_write(&path, SELF_WRITE_MASK_MS);
    operations::atomic_write(&path, content.as_bytes(), true)?;
    let note = UrlNote {
        path: format!("{NOTES_ROOT}/{stem}.md"),
        existing: false,
    };
    Ok((note, Some((path, content))))
}

/// Saves one web page straight into the vault, without a notebook.
#[tauri::command]
pub async fn research_add_url_note(
    app: tauri::AppHandle,
    vault_path: String,
    url: String,
) -> Result<UrlNote, String> {
    let (checked, path) = (app.clone(), vault_path.clone());
    let scope = crate::offload::read(move || crate::study::scope(&checked, &path)).await?;
    let url = url.trim().to_owned();
    let fetching = app.clone();
    let page = page_to_save(scope.root, url.clone(), |url| async move {
        super::fetch::fetch_page(&fetching, &url, &url).await
    })
    .await?;
    let page = match page {
        UrlPage::Saved(path) => return Ok(UrlNote { path, existing: true }),
        UrlPage::New(page) => page,
    };
    crate::offload::write(move || {
        let scope = crate::study::scope(&app, &vault_path)?;
        let _lock = operations::lock()?;
        crate::study::check(&app, &scope)?;
        let (note, written) = write_url_note(&scope.root, &url, &page)?;
        if let Some(written) = written {
            index_written(&app, &scope, &[written])?;
        }
        Ok(note)
    })
    .await
}

/// One note with the question, the answer and the sources it cites.
pub(crate) fn render_report(session: &super::ResearchSession) -> String {
    let date = retrieved_date(session.created);
    let question = single_line(&session.query).replace('<', "&lt;").replace("![", "[");
    let valid = session.candidates.iter().filter_map(|c| c.n).collect();
    // Tidied again: the session file may have been changed since.
    let answer = super::answer::tidy(&session.answer, &valid);
    let cited = super::answer::cited(&answer);
    let mut listed: Vec<&super::Candidate> = session
        .candidates
        .iter()
        .filter(|c| c.n.is_some_and(|n| cited.contains(&n)))
        .collect();
    if listed.is_empty() {
        listed = session.candidates.iter().take(20).collect();
    }
    listed.sort_by_key(|c| c.n);
    let mut note = format!(
        "---\ntitle: {}\nretrieved: {}\ntype: research\n---\n\n# {question}\n\n",
        yaml_quote(&question),
        yaml_quote(&date),
    );
    if answer.is_empty() {
        note.push_str("No answer was written for this question.\n");
    } else {
        note.push_str(answer.trim());
        note.push('\n');
    }
    note.push_str("\n## Sources\n\n");
    for candidate in listed {
        let title = if candidate.title.trim().is_empty() {
            &candidate.url
        } else {
            &candidate.title
        };
        let published = candidate
            .published_at
            .as_deref()
            .and_then(super::providers::clean_date)
            .map(|date| format!(", published {date}"))
            .unwrap_or_default();
        note.push_str(&format!(
            "- {}{}{published}, retrieved {date}\n",
            candidate.n.map(|n| format!("[{n}] ")).unwrap_or_default(),
            markdown_link(title, &candidate.url),
        ));
    }
    note
}

fn write_report(
    root: &Path,
    session: &super::ResearchSession,
) -> Result<(String, PathBuf, String), String> {
    let dir = root.join(NOTES_ROOT);
    operations::validate(root, &dir)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stem = unique_filename(&sanitize_filename(&session.query), &mut HashSet::new(), &dir);
    let path = dir.join(format!("{stem}.md"));
    operations::validate(root, &path)?;
    let content = render_report(session);
    suppress_self_write(&path, SELF_WRITE_MASK_MS);
    operations::atomic_write(&path, content.as_bytes(), true)?;
    Ok((format!("{NOTES_ROOT}/{stem}.md"), path, content))
}

#[derive(Serialize)]
pub struct SavedReport {
    pub path: String,
}

#[tauri::command]
pub async fn research_save_report(
    app: tauri::AppHandle,
    vault_path: String,
    session_id: String,
) -> Result<SavedReport, String> {
    crate::offload::write(move || {
        let scope = crate::study::scope(&app, &vault_path)?;
        let _lock = operations::lock()?;
        crate::study::check(&app, &scope)?;
        let session = super::load_session(&scope.root, &session_id)?;
        let (relative, path, content) = write_report(&scope.root, &session)?;
        index_written(&app, &scope, &[(path, content)])?;
        Ok(SavedReport { path: relative })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(url: &str, title: &str, hash: &str, fetched_at: i64) -> store::SourceMeta {
        store::SourceMeta {
            url: url.into(),
            title: title.into(),
            fetched_at,
            content_type: "text/html; charset=utf-8".into(),
            extractor: store::EXTRACTOR.into(),
            hash: hash.into(),
        }
    }

    fn source(url: &str, hash: &str, text: &str) -> ResolvedSource {
        ResolvedSource {
            meta: meta(url, "", hash, 0),
            text: text.into(),
        }
    }

    #[test]
    fn a_saved_source_note_gets_its_folder_rows_and_counts() {
        let dir = tempfile::tempdir().unwrap();
        let root = PathBuf::from(crate::path_util::path_id(
            &std::fs::canonicalize(dir.path()).unwrap(),
        ));
        let db = crate::db::Database::open(":memory:").unwrap();
        let vault_id = crate::knowledge::vault(&db.conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: root.clone(),
            generation: "test".into(),
        };
        let (_, batch) = create_batch_folder(&root, "Batch").unwrap();
        let path = batch.join("Note.md");
        std::fs::write(&path, "body").unwrap();
        place_written_note(&db.conn, &scope, &path, "body").unwrap();
        // Saving it again must not count it twice.
        place_written_note(&db.conn, &scope, &path, "body").unwrap();
        let rows: Vec<(String, i64, i64)> = db
            .conn
            .prepare("SELECT rel_path,direct_folder_count,direct_note_count FROM vault_folders ORDER BY rel_path")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                ("Researched Sources".to_string(), 1, 0),
                ("Researched Sources/Batch".to_string(), 0, 1),
            ]
        );
    }

    #[test]
    fn folder_names_are_validated_and_trimmed() {
        assert_eq!(
            validate_folder("  2026-10-31 15-42-09  ").unwrap(),
            "2026-10-31 15-42-09"
        );
        assert_eq!(validate_folder("Batch_01.v2").unwrap(), "Batch_01.v2");
        for (folder, reason) in [
            ("", "empty"),
            ("   ", "blank"),
            (".", "dot segment"),
            ("..", "parent segment"),
            ("../escape", "parent traversal"),
            ("a/b", "forward slash"),
            ("a\\b", "backslash"),
            ("C:name", "colon"),
            ("bad*name", "wildcard"),
            (&"x".repeat(81), "too long"),
        ] {
            assert!(
                validate_folder(folder).is_err(),
                "{reason} folder {folder:?} should be rejected"
            );
        }
    }

    #[test]
    fn batch_folders_get_numbered_suffixes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (first, first_dir) = create_batch_folder(root, "2026-10-31 15-42-09").unwrap();
        let (second, _) = create_batch_folder(root, "2026-10-31 15-42-09").unwrap();
        let (third, _) = create_batch_folder(root, "2026-10-31 15-42-09").unwrap();
        assert_eq!(first, "Researched Sources/2026-10-31 15-42-09");
        assert_eq!(second, "Researched Sources/2026-10-31 15-42-09 2");
        assert_eq!(third, "Researched Sources/2026-10-31 15-42-09 3");
        assert!(first_dir.is_dir());
    }

    #[test]
    fn filenames_are_slugged_and_collisions_are_case_insensitive() {
        assert_eq!(
            sanitize_filename("  A / B : C * ? \" < > | D.  "),
            "A B C D"
        );
        assert_eq!(sanitize_filename("... trimmed ..."), "trimmed");
        assert_eq!(sanitize_filename("   "), "Source");
        assert_eq!(sanitize_filename(&"x".repeat(120)).chars().count(), 80);

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut used = HashSet::new();
        assert_eq!(unique_filename("Note", &mut used, root), "Note");
        assert_eq!(unique_filename("Note", &mut used, root), "Note 2");
        assert_eq!(unique_filename("note", &mut used, root), "note 3");
    }

    #[test]
    fn existing_files_are_avoided_case_insensitively() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("Existing.md"), "note").unwrap();
        let mut used = HashSet::new();
        assert_eq!(unique_filename("existing", &mut used, root), "existing 2");
    }

    #[test]
    fn dates_are_those_of_the_given_offset() {
        let at = |hours: i32, epoch| date_at(epoch, chrono::FixedOffset::east_opt(hours * 3600).unwrap());
        assert_eq!(at(0, 0), "1970-01-01");
        assert_eq!(at(0, 86_400), "1970-01-02");
        assert_eq!(at(0, 1_741_741_200), "2025-03-12");
        // 2027-01-01 02:00 UTC is still the old year west of Greenwich.
        assert_eq!(at(0, 1_798_768_800), "2027-01-01");
        assert_eq!(at(-5, 1_798_768_800), "2026-12-31");
        assert_eq!(at(9, 1_798_725_600), "2026-12-31");
        assert_eq!(at(14, 1_798_725_600), "2027-01-01");
    }

    #[test]
    fn note_markdown_has_escaped_frontmatter_and_source_line() {
        let meta = meta(
            "https://www.example.com/article?x=1",
            "He said \"hi\" \\ bye",
            "hash",
            1_700_000_000,
        );
        let note = render_note(&meta, "  Body paragraph.\n\nSecond paragraph.  ");
        assert!(
            note.starts_with(
                "---\ntitle: \"He said \\\"hi\\\" \\\\ bye\"\n\
                 source: \"https://www.example.com/article?x=1\"\n\
                 domain: \"example.com\"\n\
                 retrieved: \"2023-11-14\"\n\
                 type: source\n---\n"
            ),
            "{note}"
        );
        assert!(note.contains("# He said \"hi\" \\ bye"));
        assert!(note.contains("Source: [example.com](https://www.example.com/article?x=1)"));
        assert!(note.contains("Body paragraph.\n\nSecond paragraph."));
        assert!(!note.contains("  Body paragraph"));
    }

    #[test]
    fn titles_fall_back_to_domain_url_then_source() {
        assert_eq!(
            source_title(&meta("https://www.example.com/x", "", "h", 0)),
            "example.com"
        );
        assert_eq!(source_title(&meta("", "", "h", 0)), "Source");
        assert_eq!(
            source_title(&meta("https://example.com/x", "  Real   title  ", "h", 0)),
            "Real title"
        );
    }

    #[test]
    fn duplicate_urls_and_hashes_are_dropped_within_a_batch() {
        let sources = vec![
            source("https://example.com/a?utm_source=x", "h1", "one"),
            // Same canonical URL (tracking stripped, host case, slash) -> dropped.
            source("https://EXAMPLE.com/a/", "h2", "two"),
            // Same content hash as the first -> dropped.
            source("https://example.com/b", "h1", "three"),
            source("https://example.com/c", "h3", "four"),
        ];
        let deduped = dedupe_sources(sources);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].meta.hash, "h1");
        assert_eq!(deduped[1].meta.hash, "h3");
    }

    fn page(url: &str, title: &str) -> super::super::fetch::FetchedPage {
        super::super::fetch::FetchedPage {
            url: url.into(),
            title: title.into(),
            text: "Body of the page.".into(),
            hash: dedupe::sha256_hex("Body of the page."),
            content_type: "text/html".into(),
            fetched_at: 1_700_000_000,
        }
    }

    fn offer(root: &Path, url: &str) -> Result<UrlPage, String> {
        tauri::async_runtime::block_on(page_to_save(root.to_path_buf(), url.into(), |url| async move {
            super::super::fetch::read_url(&url).await
        }))
    }

    #[test]
    fn a_url_note_is_not_read_from_a_refused_address() {
        let dir = tempfile::tempdir().unwrap();
        for url in [
            "http://127.0.0.1:8080/a",
            "http://localhost/a",
            "http://[::1]/a",
            "http://192.168.1.1/admin",
            "http://169.254.169.254/latest/meta-data",
            "https://user:secret@93.184.216.34/a",
            "file:///etc/passwd",
            "not a url",
        ] {
            assert!(offer(dir.path(), url).is_err(), "{url}");
        }
        assert!(!dir.path().join(NOTES_ROOT).exists());
    }

    #[test]
    fn a_page_is_saved_as_one_note() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let url = "https://example.com/article?a=\"1\"";
        let (first, written) = write_url_note(root, url, &page(url, "An article")).unwrap();
        assert_eq!(first.path, "Researched Sources/An article.md");
        assert!(!first.existing);
        let (path, content) = written.unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), content);
        assert!(content.contains("type: source") && content.contains("Body of the page."));

        // The same address again is answered without reading it.
        let again = tauri::async_runtime::block_on(page_to_save(
            root.to_path_buf(),
            format!("{url}&utm_source=x"),
            |_| async { panic!("the page is already saved") },
        ));
        assert!(matches!(again, Ok(UrlPage::Saved(path)) if path == first.path));

        // So is an address that only turns out to be the same after a redirect.
        let (second, written) =
            write_url_note(root, "https://example.com/short", &page(url, "Renamed")).unwrap();
        assert!(second.existing && written.is_none());
        assert_eq!(second.path, first.path);
        assert_eq!(std::fs::read_dir(root.join(NOTES_ROOT)).unwrap().count(), 1);

        // Another page with the same title gets its own name.
        let (other, _) = write_url_note(
            root,
            "https://example.com/other",
            &page("https://example.com/other", "An article"),
        )
        .unwrap();
        assert_eq!(other.path, "Researched Sources/An article 2.md");
    }

    #[test]
    fn a_page_saved_with_other_sources_is_found_in_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let meta = meta(
            "https://example.com/article",
            "Example article",
            &dedupe::sha256_hex("text"),
            0,
        );
        store::write_cache(root, &meta, "text").unwrap();
        let prepared = prepare_notes(root, &[store::web_key(&meta.hash)], "Batch").unwrap();
        assert_eq!(
            saved_note_for(root, &["https://example.com/article"]).as_ref(),
            prepared.result.paths.first()
        );
        assert_eq!(saved_note_for(root, &["https://example.com/elsewhere"]), None);
    }

    #[test]
    fn a_report_keeps_the_cited_sources_and_defuses_web_text() {
        let candidate = |n, title: &str, url: &str| super::super::Candidate {
            key: String::new(),
            title: title.into(),
            url: url.into(),
            domain: String::new(),
            snippet: String::new(),
            extracted_chars: 0,
            relevance: Default::default(),
            duplicate_of: None,
            why: String::new(),
            n: Some(n),
            published_at: Some("2026-02-01".into()),
            passages: Vec::new(),
            cited: false,
            full_text: false,
        };
        let session = super::super::ResearchSession {
            query: "How do reefs recover?\n![x](http://evil.example)".into(),
            answer: "They recover slowly [2]. ![p](http://evil.example/?d=1)".into(),
            created: 1_700_000_000,
            candidates: vec![
                candidate(1, "Unused", "https://example.com/1"),
                candidate(2, "Bad ](javascript:x) <b>", "https://example.com/a_(b)"),
            ],
            ..Default::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let (relative, _, note) = write_report(dir.path(), &session).unwrap();
        assert!(relative.starts_with("Researched Sources/How do reefs recover"));
        assert!(note.contains("They recover slowly [2]. p"));
        assert!(!note.contains("evil.example/?d"));
        assert!(!note.contains("![x]"));
        assert!(note.contains(
            "- [2] [Bad \\](javascript:x) &lt;b>](https://example.com/a_%28b%29), published 2026-02-01, retrieved 2023-11-14"
        ), "{note}");
        assert!(!note.contains("Unused"));
    }

    #[test]
    fn prepare_notes_writes_under_a_timestamped_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let text = "Extracted body text";
        let meta = meta(
            "https://example.com/article",
            "Example article",
            &dedupe::sha256_hex(text),
            1_700_000_000,
        );
        store::write_cache(root, &meta, text).unwrap();
        let keys = vec![
            store::web_key(&meta.hash),
            store::web_key(&meta.hash), // duplicate key in one batch
        ];
        let prepared = prepare_notes(root, &keys, "2026-10-31 15-42-09").unwrap();
        assert_eq!(prepared.result.folder, "Researched Sources/2026-10-31 15-42-09");
        assert_eq!(prepared.result.paths.len(), 1);
        assert_eq!(
            prepared.result.paths[0],
            "Researched Sources/2026-10-31 15-42-09/Example article.md"
        );
        let written = std::fs::read_to_string(
            root.join("Researched Sources/2026-10-31 15-42-09/Example article.md"),
        )
        .unwrap();
        assert_eq!(written, prepared.writes[0].1);
        assert!(written.contains("retrieved: \"2023-11-14\""));
    }

    #[test]
    fn a_mixed_save_writes_what_has_text_and_says_what_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let candidate = |url: &str, passages: &[&str]| super::super::Candidate {
            key: super::super::rank::url_key(url),
            title: url.rsplit('/').next().unwrap().into(),
            url: url.into(),
            domain: "example.com".into(),
            snippet: String::new(),
            extracted_chars: 0,
            relevance: Default::default(),
            duplicate_of: None,
            why: String::new(),
            n: Some(1),
            published_at: None,
            passages: passages.iter().map(|p| p.to_string()).collect(),
            cited: false,
            full_text: false,
        };
        let good = candidate("https://example.com/good", &["Words the search found."]);
        let excerpt = candidate("https://example.com/excerpt", &["Evapotranspiration rose in summer."]);
        let nothing = candidate("https://example.com/nothing", &[]);
        let blocked = || Err(super::super::fetch::BLOCKED.to_string());
        super::super::cache_candidate(&root, &good, Ok("The whole article.".into())).unwrap();
        super::super::cache_candidate(&root, &excerpt, blocked()).unwrap();
        super::super::cache_candidate(&root, &nothing, blocked()).unwrap();

        let keys = [good.key.clone(), excerpt.key.clone(), nothing.key.clone()];
        let saved = prepare_notes(&root, &keys, "Batch").unwrap().result;
        assert_eq!(saved.paths, ["Researched Sources/Batch/good.md", "Researched Sources/Batch/excerpt.md"]);
        assert_eq!(saved.excerpts, 1);
        assert_eq!(saved.unread_keys, [nothing.key.clone()]);
        let note = std::fs::read_to_string(root.join(&saved.paths[1])).unwrap();
        assert!(note.starts_with("---\ntitle: \"excerpt\"\nsource: \"https://example.com/excerpt\"\n"), "{note}");
        assert!(note.contains("This is an excerpt from search results, because the site did not let Prism read the page.\n"), "{note}");
        assert!(note.contains("> Evapotranspiration rose in summer."));
        assert_eq!(note_source(&root.join(&saved.paths[1])).as_deref(), Some("https://example.com/excerpt"));

        let none = prepare_notes(&root, std::slice::from_ref(&nothing.key), "Empty").unwrap();
        assert!(none.result.paths.is_empty() && none.writes.is_empty());
        assert_eq!(none.result.unread_keys, [nothing.key]);
        assert!(!root.join("Researched Sources/Empty").exists());
    }
}
