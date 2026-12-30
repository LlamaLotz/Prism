//! Stable note-path identities for SQLite.
//!
//! The knowledge index keys notes by their absolute path. `std::fs::canonicalize`
//! on Windows returns an extended-length path (`\\?\C:\...`) while the vault
//! indexer and the frontend use the normal spelling (`C:\...`). Mixing the two
//! creates multiple `knowledge_notes` rows for one file, which the graph then
//! renders as duplicate notes plus a fake folder chain for every path segment.
//!
//! `path_id` is deliberately lexical: it strips the Windows verbatim prefix and
//! lets `Path::components` emit the platform's native separators, but it does
//! not resolve symlinks. Vault roots are resolved once through
//! `resolve_vault_root` (mapped drives, symlinks, junctions and UNC spellings),
//! and every note path is then derived from that single canonical root, so
//! containment checks and SQLite ids stay consistent.

use std::path::{Component, Path, PathBuf};

fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix("//?/UNC/") {
        return PathBuf::from(format!("//{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    if let Some(rest) = text.strip_prefix("//?/") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

/// Vault notes are Markdown. Anything else would be written to disk but never
/// indexed, so agent/frontend paths are normalized before publication.
pub const MAX_NOTE_FOLDER_DEPTH: usize = 32;
pub const NOTES_MUST_BE_MARKDOWN: &str = "NOTES_MUST_BE_MARKDOWN: Prism notes must use .md";

/// True for a Windows drive/UNC absolute spelling, independent of the host
/// platform. `Path::is_absolute()` alone misses these on macOS/Linux.
fn has_windows_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || path.starts_with("//")
}

/// Normalizes a vault-relative note path to a relative Markdown path.
///
/// `allow_leading_slash` is for agent tool input: a single leading `/` is
/// stripped and the remainder is treated as vault-relative. Frontend file
/// commands must pass `false` so an absolute path is still rejected.
pub fn normalize_note_path(input: &str, allow_leading_slash: bool) -> Result<PathBuf, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Path must not be empty".into());
    }
    if trimmed.contains('\0') {
        return Err("Invalid vault path".into());
    }
    let mut normalized = trimmed.replace('\\', "/");
    if has_windows_prefix(&normalized) {
        return Err("Path must be relative to the vault".into());
    }
    if allow_leading_slash {
        if let Some(rest) = normalized.strip_prefix('/') {
            normalized = rest.to_owned();
        }
        // `/C:/...` and `//server/share/...` remain absolute after stripping.
        if has_windows_prefix(&normalized) {
            return Err("Path must be relative to the vault".into());
        }
    } else if normalized.starts_with('/') || Path::new(trimmed).is_absolute() {
        return Err("Path must be relative to the vault".into());
    }

    let parts: Vec<&str> = normalized
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("Path must not be empty".into());
    }
    if parts
        .iter()
        .any(|part| *part == "." || *part == ".." || part.contains('\0') || part.contains(':'))
    {
        return Err("Invalid vault path".into());
    }
    if parts.len() - 1 > MAX_NOTE_FOLDER_DEPTH {
        return Err(format!(
            "Folders can be nested up to {MAX_NOTE_FOLDER_DEPTH} levels deep"
        ));
    }

    let filename = *parts.last().expect("checked non-empty");
    let mut path = PathBuf::from(parts.join("/"));
    match Path::new(filename).extension().and_then(|ext| ext.to_str()) {
        None => {
            path.set_extension("md");
        }
        Some(ext) if ext.eq_ignore_ascii_case("md") => {}
        Some(ext) if ext.eq_ignore_ascii_case("markdown") => {
            path.set_extension("md");
        }
        Some(_) => return Err(NOTES_MUST_BE_MARKDOWN.into()),
    }
    Ok(path)
}

/// Whether `path` names a Markdown note. Used by the index/reconcile paths so
/// `.markdown` and mixed-case extensions stay consistent with agent creation.
pub fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

/// Canonical identity of an existing filesystem path: resolves symlinks,
/// mapped Windows drives, junctions, SUBST drives and 8.3 names, then strips
/// Windows verbatim prefixes so the result matches how notes are indexed.
pub fn canonical_path(path: &Path) -> Result<PathBuf, String> {
    let canonical = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    Ok(PathBuf::from(path_id(&canonical)))
}

/// Resolves a vault folder selected in the native picker (UNC path, mapped
/// drive letter, symlink, junction or ordinary local path) to the single
/// canonical root spelling used by the index, watcher and UI.
pub fn resolve_vault_root(path: &Path) -> Result<PathBuf, String> {
    let root = canonical_path(path)?;
    if !root.is_dir() {
        return Err("Vault folder does not exist or is not a directory".into());
    }
    Ok(root)
}

/// Canonicalizes the longest existing prefix of `path` and keeps any
/// not-yet-created tail. Used for paths that may be created by the operation
/// being validated.
pub fn canonicalize_lenient(path: &Path) -> Result<PathBuf, String> {
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("Path contains '..'".into());
    }
    let mut ancestor = path;
    let mut suffix: Vec<&std::ffi::OsStr> = Vec::new();
    while !ancestor.exists() {
        let name = ancestor.file_name().ok_or("Path has no existing ancestor")?;
        suffix.push(name);
        ancestor = ancestor.parent().ok_or("Path has no existing ancestor")?;
    }
    let mut resolved = canonical_path(ancestor)?;
    for part in suffix.iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

/// True when two paths name the same root, allowing Windows verbatim/UNC
/// spellings and slash/case differences.
pub fn same_root(a: &Path, b: &Path) -> bool {
    let left = compare_key(&path_id(a));
    let right = compare_key(&path_id(b));
    !left.is_empty() && left == right
}

/// Returns `path` relative to the canonical vault `root` when it is inside,
/// accepting both canonical paths and legacy alias spellings (mapped drive,
/// symlinked root). The returned relative path keeps the caller's tail
/// components so callers can still reject symlinks *inside* the vault.
pub fn vault_relative(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let outside = || "Path is outside the active vault".to_string();
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(outside());
    }
    let windows_absolute = path.to_str().is_some_and(is_windows_absolute);
    let candidate = if path.is_absolute() || windows_absolute {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    if let Some(relative) = relative_to(root, &candidate) {
        return Ok(relative);
    }
    // Alias spelling: find the ancestor that resolves to the vault root and
    // keep the remaining lexical components untouched for symlink checking.
    let mut ancestor = candidate.as_path();
    loop {
        if ancestor.exists() {
            if let Ok(canonical) = canonical_path(ancestor) {
                if same_root(&canonical, root) {
                    return candidate
                        .strip_prefix(ancestor)
                        .map(Path::to_path_buf)
                        .map_err(|_| outside());
                }
            }
        }
        let Some(parent) = ancestor.parent() else {
            return Err(outside());
        };
        if parent == ancestor {
            return Err(outside());
        }
        ancestor = parent;
    }
}

/// Resolves `path` against a canonical vault root, returning the canonical
/// absolute spelling (using `root.join(relative)`) and the relative path.
pub fn resolve_in_vault(root: &Path, path: &Path) -> Result<(PathBuf, PathBuf), String> {
    let relative = vault_relative(root, path)?;
    let absolute = root.join(&relative);
    Ok((absolute, relative))
}

pub fn strip_verbatim_str(text: &str) -> String {
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = text.strip_prefix("//?/UNC/") {
        return format!("//{rest}");
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    if let Some(rest) = text.strip_prefix("//?/") {
        return rest.to_string();
    }
    text.to_string()
}

/// Normalizes a path spelling for comparison only: strips Windows verbatim
/// prefixes, converts both slash styles to `/`, collapses repeated slashes and
/// lowercases Windows drive/UNC spellings. Never use the result as a database
/// identity; `path_id` owns that.
pub fn compare_key(path: &str) -> String {
    let stripped = strip_verbatim_str(path);
    let bytes = stripped.as_bytes();
    let windows_absolute = (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || stripped.starts_with(r"\\")
        || stripped.starts_with("//");
    let slashed = stripped.replace('\\', "/");
    let leading = slashed.starts_with('/');
    let parts: Vec<&str> = slashed.split('/').filter(|p| !p.is_empty()).collect();
    let mut out = String::new();
    if leading && !(parts.first().is_some_and(|p| {
        p.len() == 2 && p.as_bytes()[0].is_ascii_alphabetic() && p.as_bytes()[1] == b':'
    })) {
        out.push('/');
    }
    out.push_str(&parts.join("/"));
    if windows_absolute {
        out.to_lowercase()
    } else {
        out
    }
}

/// True for a Windows drive/UNC absolute spelling, independent of host OS.
pub fn is_windows_absolute(text: &str) -> bool {
    let stripped = strip_verbatim_str(text);
    let bytes = stripped.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || stripped.starts_with(r"\\")
        || stripped.starts_with("//")
}

/// Returns the canonical database identity for a filesystem path.
///
/// `components().collect()` collapses repeated separators and rewrites mixed
/// `/` + `\` input to the platform-native form, which is what every caller uses
/// as a `knowledge_notes.path` key.
pub fn path_id(path: &Path) -> String {
    let stripped = strip_verbatim(path);
    let text = stripped.to_string_lossy();
    let is_windows_native = {
        let bytes = text.as_bytes();
        (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
            || text.starts_with(r"\\")
    };
    // On Windows, POSIX-style or relative `/` paths (used by virtual vault
    // fixtures and frontend-relative helpers) keep their `/` spelling instead
    // of acquiring a leading `\`; real drive/UNC paths still use native form.
    if cfg!(windows) && !is_windows_native {
        let slashed = text.replace('\\', "/");
        let leading = slashed.starts_with('/');
        let parts: Vec<&str> = slashed
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .collect();
        if parts.is_empty() {
            return slashed;
        }
        let mut out = String::new();
        if leading {
            out.push('/');
        }
        out.push_str(&parts.join("/"));
        return out;
    }
    stripped
        .components()
        .collect::<PathBuf>()
        .to_string_lossy()
        .into_owned()
}

/// Splits a Windows-spelled path (drive letter or UNC) into normalized
/// components, independent of the host platform. Returns `None` for native
/// paths and for traversal attempts, so callers fall back to `Path::components`.
fn windows_parts(path: &Path) -> Option<Vec<String>> {
    let text = strip_verbatim(path).to_string_lossy().into_owned();
    let bytes = text.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    let unc = text.starts_with(r"\\") || text.starts_with("//");
    if !drive && !unc {
        return None;
    }
    let parts = text
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    (!parts.iter().any(|part| part == "..")).then_some(parts)
}

fn same_component(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// Returns `path` relative to `root` when it is inside, after stripping
/// Windows verbatim prefixes.
///
/// Raw `Path::starts_with` cannot be used for vault containment on Windows:
/// `knowledge::activate_if` stores the canonical root (`\\?\C:\Vault`) while
/// indexed notes keep the normal spelling (`C:\Vault\Note.md`). Both name the
/// same directory, but the verbatim prefix makes the raw prefix comparison
/// fail, which rejected every note in the vault (including the post-save read
/// that reports "CONFLICT"). Comparing normalized components also makes the
/// check case-insensitive on Windows, where the filesystem is.
///
/// The comparison is lexical: it does not resolve symlinks. Callers that must
/// reject symlinked components (see `knowledge::operations::validate`) still
/// walk the returned relative path.
pub fn relative_to(root: &Path, path: &Path) -> Option<PathBuf> {
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    if let (Some(root_parts), Some(path_parts)) = (windows_parts(root), windows_parts(path)) {
        if path_parts.len() < root_parts.len()
            || !root_parts
                .iter()
                .zip(&path_parts)
                .all(|(root, path)| root.eq_ignore_ascii_case(path))
        {
            return None;
        }
        return Some(path_parts[root_parts.len()..].iter().collect());
    }
    // Native paths: compare components directly so non-UTF-8 names stay exact.
    let mut root_parts = root.components();
    let mut path_parts = path.components();
    for root_part in root_parts.by_ref() {
        let path_part = path_parts.next()?;
        if !same_component(root_part.as_os_str(), path_part.as_os_str()) {
            return None;
        }
    }
    Some(path_parts.as_path().to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_paths_gain_a_markdown_extension() {
        assert_eq!(
            normalize_note_path("Note", true).unwrap(),
            PathBuf::from("Note.md")
        );
        assert_eq!(
            normalize_note_path("Folder/Note.markdown", true).unwrap(),
            PathBuf::from("Folder/Note.md")
        );
        assert_eq!(
            normalize_note_path("Folder/Note.MD", true).unwrap(),
            PathBuf::from("Folder/Note.MD")
        );
    }

    #[test]
    fn agent_paths_allow_one_leading_slash_but_frontend_paths_do_not() {
        assert_eq!(
            normalize_note_path("/Folder/Note", true).unwrap(),
            PathBuf::from("Folder/Note.md")
        );
        assert!(normalize_note_path("/Folder/Note.md", false).is_err());
    }

    #[test]
    fn note_paths_reject_windows_absolute_traversal_and_non_markdown() {
        assert!(normalize_note_path(r"C:\Vault\Note.md", true).is_err());
        assert!(normalize_note_path(r"\\server\share\Note.md", true).is_err());
        assert!(normalize_note_path("Folder/../Note.md", true).is_err());
        assert!(normalize_note_path("Folder/./Note.md", true).is_err());
        assert!(normalize_note_path("Note.txt", true)
            .unwrap_err()
            .starts_with("NOTES_MUST_BE_MARKDOWN:"));
    }

    #[test]
    fn note_paths_enforce_depth_and_collapse_separators() {
        assert!(normalize_note_path("a/b/c/d/e/f.md", true).is_ok());
        let deep = format!("{}/note.md", (1..=32).map(|i| format!("d{i}")).collect::<Vec<_>>().join("/"));
        assert!(normalize_note_path(&deep, true).is_ok());
        let too_deep = format!("{}/note.md", (1..=33).map(|i| format!("d{i}")).collect::<Vec<_>>().join("/"));
        assert!(normalize_note_path(&too_deep, true).is_err());
        assert_eq!(
            normalize_note_path(r"a//b\\c.md", true).unwrap(),
            PathBuf::from("a/b/c.md")
        );
    }

    #[test]
    fn markdown_detection_accepts_both_extensions_case_insensitively() {
        assert!(is_markdown_path(Path::new("Note.md")));
        assert!(is_markdown_path(Path::new("Note.MARKDOWN")));
        assert!(!is_markdown_path(Path::new("Note.txt")));
        assert!(!is_markdown_path(Path::new("Note")));
    }

    // `has_windows_prefix` already covers drive/UNC spellings above.
    // Retained as a regression test against separator normalization changes.
    #[test]
    fn compare_keys_match_slash_and_verbatim_variants() {
        assert_eq!(
            compare_key(r"\\?\C:\Vault\notes\A.md"),
            compare_key("C:/Vault/notes/A.md")
        );
        assert_eq!(
            compare_key("C:/Vault/Notes/a.md"),
            compare_key(r"C:\vault\notes\A.md")
        );
        assert_eq!(
            compare_key(r"\\?\UNC\server\share\a.md"),
            compare_key("//server/share/a.md")
        );
        assert_ne!(compare_key("/Vault/A.md"), compare_key("/Vault/B.md"));
    }

    #[test]
    fn strips_windows_verbatim_prefix() {
        assert_eq!(
            path_id(Path::new(r"\\?\C:\Vault\a\Note.md")),
            r"C:\Vault\a\Note.md"
        );
        assert_eq!(
            path_id(Path::new("//?/C:/Vault/a/Note.md")),
            path_id(Path::new("C:/Vault/a/Note.md"))
        );
    }

    #[test]
    fn strips_verbatim_unc_prefix() {
        assert_eq!(
            path_id(Path::new(r"\\?\UNC\server\share\a\Note.md")),
            r"\\server\share\a\Note.md"
        );
    }

    #[cfg(windows)]
    #[test]
    fn normalizes_mixed_separators() {
        assert_eq!(
            path_id(Path::new("C:\\Vault/a\\Note.md")),
            r"C:\Vault\a\Note.md"
        );
    }

    #[test]
    fn relative_to_matches_verbatim_and_normal_windows_spellings() {
        // `activate` canonicalizes the root (verbatim on Windows); the indexer
        // and frontend use the normal spelling for every note.
        let root = Path::new(r"\\?\C:\Users\Shiva\Documents\New folder");
        assert_eq!(
            relative_to(
                root,
                Path::new(r"C:\Users\Shiva\Documents\New folder\Untitled Note.md")
            ),
            Some(Path::new("Untitled Note.md").to_path_buf())
        );
        // Windows paths are case-insensitive.
        assert_eq!(
            relative_to(root, Path::new(r"c:\users\shiva\documents\new folder\a.md")),
            Some(Path::new("a.md").to_path_buf())
        );
        // UNC roots are stored verbatim too.
        let unc = Path::new(r"\\?\UNC\server\share\Vault");
        assert_eq!(
            relative_to(unc, Path::new(r"\\server\share\Vault\a.md")),
            Some(Path::new("a.md").to_path_buf())
        );
    }

    #[test]
    fn resolves_missing_tail_against_existing_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical_path(dir.path()).unwrap();
        let missing = root.join("new-folder").join("Note.md");
        assert_eq!(canonicalize_lenient(&missing).unwrap(), missing);
        assert!(canonicalize_lenient(&root.join("..").join("escape.md")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_vault_alias_resolves_to_canonical_root_and_relative_paths() {
        use std::os::unix::fs::symlink;
        let real = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        std::fs::write(real.path().join("Note.md"), "# Note").unwrap();
        let alias = parent.path().join("vault-link");
        symlink(real.path(), &alias).unwrap();

        let root = resolve_vault_root(&alias).unwrap();
        assert_eq!(root, canonical_path(real.path()).unwrap());
        assert_eq!(
            vault_relative(&root, &alias.join("Note.md")).unwrap(),
            PathBuf::from("Note.md")
        );
        assert_eq!(
            vault_relative(&root, &alias.join("missing").join("Note.md")).unwrap(),
            PathBuf::from("missing").join("Note.md")
        );
        let outside = tempfile::tempdir().unwrap();
        assert!(vault_relative(&root, &outside.path().join("Note.md")).is_err());
        assert!(vault_relative(&root, &root.join("..").join("escape.md")).is_err());
    }

    #[test]
    fn relative_to_respects_component_boundaries_and_traversal() {
        let root = Path::new(r"\\?\C:\Vault");
        assert!(relative_to(root, Path::new(r"C:\Vault2\a.md")).is_none());
        assert!(relative_to(root, Path::new(r"C:\Other\a.md")).is_none());
        assert!(relative_to(root, Path::new(r"C:\Vault\..\a.md")).is_none());
        assert_eq!(
            relative_to(root, Path::new(r"C:\Vault")),
            Some(PathBuf::new())
        );
        assert_eq!(
            relative_to(Path::new("/vault"), Path::new("/vault/a.md")),
            Some(Path::new("a.md").to_path_buf())
        );
        assert!(relative_to(Path::new("/vault"), Path::new("/vault2/a.md")).is_none());
        assert!(relative_to(Path::new("/vault"), Path::new("/vault/../etc/passwd")).is_none());
    }
}
