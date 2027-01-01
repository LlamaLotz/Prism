//! Deleted notes and folders, kept in `<vault>/.prism/trash/<id>/` until they
//! are restored or removed for good: `record.json` beside `item/<name>`.
//!
//! Each step leaves something [`recover`] can finish or take back after a
//! crash, and no step removes or replaces a file of the user:
//! - delete: record, history to its trash key, rename into the trash;
//! - restore: target into the record, rename out, history back, drop the record.
//! Version history lives under `trash:<id>/<name>` meanwhile, so that no scan
//! takes it for a missing note's and a new note at the same path starts clean.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::{db, path_util, vault_tree};

/// How long an item stays before a vault open removes it.
const KEEP_SECONDS: i64 = 30 * 86_400;
const RECORD: &str = "record.json";
/// The folder of an item that holds the deleted file or folder.
const ITEM: &str = "item";
/// An item being removed for good.
const GONE: &str = ".gone";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Note,
    Folder,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    /// Relative to the vault, with forward slashes.
    pub original_path: String,
    pub title: String,
    pub deleted_at: i64,
    pub kind: Kind,
    pub note_count: u64,
    pub size: u64,
}

pub(crate) struct Restored {
    pub item: Item,
    /// Where it is now; not the original path when that name was taken.
    pub logical: PathBuf,
    pub original: PathBuf,
}

#[cfg(test)]
thread_local!(static CRASH_AT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) });

#[cfg(test)]
fn crash_at(point: Option<&'static str>) {
    CRASH_AT.with(|at| at.set(point));
}

/// Where a test stops, as a crash would: nothing after it runs.
fn crash_point(_point: &str) -> Result<(), String> {
    #[cfg(test)]
    if CRASH_AT.with(|at| at.get()) == Some(_point) {
        return Err(format!("crash at {_point}"));
    }
    Ok(())
}

/// What `record.json` holds.
#[derive(Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    item: Item,
    /// Set while a restore is under way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restoring_to: Option<String>,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn trash_root(root: &Path) -> PathBuf {
    root.join(".prism").join("trash")
}

/// Whether a vault-relative path is the trash or inside it.
pub(crate) fn in_trash(relative: &Path) -> bool {
    let mut parts = relative.components().map(|c| c.as_os_str().to_string_lossy());
    parts.next().is_some_and(|p| p.eq_ignore_ascii_case(".prism"))
        && parts.next().is_some_and(|p| p.eq_ignore_ascii_case("trash"))
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// The trash folder, created if needed. A link there would take deleted files
/// somewhere else.
fn make_trash_root(root: &Path) -> Result<PathBuf, String> {
    let dir = trash_root(root);
    for part in [root.join(".prism"), dir.clone()] {
        if is_link(&part) {
            return Err("The vault's .prism folder is a link. Nothing was deleted.".into());
        }
    }
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Could not open Recently deleted ({e}). Nothing was deleted."))?;
    Ok(dir)
}

/// Whether `dir`, or the closest folder above it that exists, is in the vault
/// once links are followed.
fn within_vault(root: &Path, dir: &Path) -> bool {
    let Ok(root) = fs::canonicalize(root) else {
        return false;
    };
    let mut dir = dir;
    loop {
        match fs::canonicalize(dir) {
            Ok(real) => return real.starts_with(&root),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !is_link(dir) => {
                match dir.parent() {
                    Some(parent) => dir = parent,
                    None => return false,
                }
            }
            Err(_) => return false,
        }
    }
}

/// The parts of a vault-relative path that may be deleted or restored.
fn parts_of(relative: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = relative.split('/').collect();
    let plain = |part: &&str| {
        let mut components = Path::new(part).components();
        matches!(components.next(), Some(Component::Normal(_)))
            && components.next().is_none()
            && !part.eq_ignore_ascii_case(".prism")
            && !(cfg!(windows) && part.contains([':', '\\']))
    };
    parts.iter().all(plain).then_some(parts)
}

fn check_id(id: &str) -> Result<(), String> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err("That item is not in Recently deleted".into());
    }
    Ok(())
}

fn read_record(dir: &Path) -> Option<Record> {
    let record: Record = serde_json::from_slice(&fs::read(dir.join(RECORD)).ok()?).ok()?;
    let fits = dir.file_name().is_some_and(|name| name.to_string_lossy() == record.item.id.as_str());
    fits.then_some(record)
}

/// Replaces the record in one step.
fn write_record(dir: &Path, record: &Record) -> Result<(), String> {
    let staged = dir.join("record.tmp");
    let write = || -> std::io::Result<()> {
        let mut file = fs::File::create(&staged)?;
        file.write_all(&serde_json::to_vec(record)?)?;
        file.sync_all()?;
        fs::rename(&staged, dir.join(RECORD))
    };
    write().map_err(|e| format!("Could not write to Recently deleted: {e}"))
}

/// The one entry of `item/`.
fn held(dir: &Path) -> Option<PathBuf> {
    fs::read_dir(dir.join(ITEM))
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .next()
}

/// Removes an item folder that holds no deleted file. Nothing but the record is
/// removed unless empty.
fn remove_shell(dir: &Path) {
    if held(dir).is_some() {
        return;
    }
    let _ = fs::remove_dir(dir.join(ITEM));
    if !exists(&dir.join(ITEM)) {
        let _ = fs::remove_file(dir.join("record.tmp"));
        let _ = fs::remove_file(dir.join(RECORD));
    }
    let _ = fs::remove_dir(dir);
}

/// Renames without ever replacing what is at `to`.
#[cfg(windows)]
fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileW(from: *const u16, to: *const u16) -> i32;
    }
    // The verbatim spelling, which has no length limit.
    let wide = |path: &Path| -> std::io::Result<Vec<u16>> {
        let full = std::path::absolute(path)?.to_string_lossy().into_owned();
        let full = if full.starts_with(r"\\?\") {
            full
        } else if let Some(share) = full.strip_prefix(r"\\") {
            format!(r"\\?\UNC\{share}")
        } else {
            format!(r"\\?\{full}")
        };
        Ok(std::ffi::OsStr::new(&full).encode_wide().chain([0]).collect())
    };
    let (from, to) = (wide(from)?, wide(to)?);
    // SAFETY: both are NUL-terminated and live through the call.
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    let taken = || std::io::Error::from(std::io::ErrorKind::AlreadyExists);
    // A link refuses to replace; file systems without links are looked at first.
    if fs::symlink_metadata(from)?.is_file() {
        match fs::hard_link(from, to) {
            Ok(()) => return fs::remove_file(from),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(e),
            Err(_) => {}
        }
    }
    if exists(to) {
        return Err(taken());
    }
    fs::rename(from, to)
}

/// Moves the version history of `from`, and of everything below it, to `to`.
/// Doing it twice changes nothing the second time.
fn move_history(
    conn: &Connection,
    from: &str,
    from_sep: char,
    to: &str,
    to_sep: char,
) -> Result<(), String> {
    let low = format!("{from}{from_sep}");
    let high = vault_tree::prefix_upper_bound(&low);
    let below = "(note_path=?1 OR (note_path>=?3 AND note_path<?4))";
    let moved = "?2 || replace(substr(note_path, length(?1)+1), ?5, ?6)";
    // History left at a target by a file that is gone is set aside, not lost.
    let parked = format!("orphan:{}:", uuid::Uuid::new_v4().simple());
    let args = params![from, to, low, high, from_sep.to_string(), to_sep.to_string()];
    let error = |e: rusqlite::Error| e.to_string();
    let tx = db::begin_immediate(conn)?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON").map_err(error)?;
    for table in ["note_history_base", "note_history_deltas"] {
        tx.execute(
            &format!(
                "UPDATE {table} SET note_path=?7 || note_path WHERE note_path IN
                   (SELECT {moved} FROM note_history_base WHERE {below})"
            ),
            params![from, to, low, high, from_sep.to_string(), to_sep.to_string(), parked],
        )
        .map_err(error)?;
    }
    for table in ["note_history_base", "note_history_deltas"] {
        tx.execute(&format!("UPDATE {table} SET note_path={moved} WHERE {below}"), args)
            .map_err(error)?;
    }
    tx.commit().map_err(error)
}

fn drop_history(conn: &Connection, id: &str) -> Result<(), String> {
    let low = format!("trash:{id}/");
    let high = vault_tree::prefix_upper_bound(&low);
    let tx = db::begin_immediate(conn)?;
    // Deltas first: they refer to the base.
    for table in ["note_history_deltas", "note_history_base"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE note_path>=?1 AND note_path<?2"),
            params![low, high],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

fn history_key(id: &str, original: &str) -> String {
    let name = original.rsplit('/').next().unwrap_or(original);
    format!("trash:{id}/{name}")
}

/// Notes and bytes in `path`. Links are not followed.
fn measure(path: &Path) -> (u64, u64) {
    if is_link(path) {
        return (0, 0);
    }
    let (mut notes, mut size) = (0, 0);
    for entry in walkdir::WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        size += entry.metadata().map_or(0, |m| m.len());
        let hidden = entry
            .path()
            .strip_prefix(path)
            .is_ok_and(crate::engine::indexer::is_hidden);
        if !hidden && path_util::is_markdown_path(entry.path()) {
            notes += 1;
        }
    }
    (notes, size)
}

fn title_of(name: &str, kind: Kind) -> String {
    match kind {
        Kind::Note => Path::new(name)
            .file_stem()
            .map_or_else(|| name.to_string(), |s| s.to_string_lossy().into_owned()),
        Kind::Folder => name.to_string(),
    }
}

/// Moves the file or folder at `physical`, known to the vault as `logical`, to
/// Recently deleted. On an error nothing has been deleted. The caller removes
/// the index rows.
pub(crate) fn move_to_trash(
    conn: &Connection,
    root: &Path,
    logical: &Path,
    physical: &Path,
    kind: Kind,
) -> Result<Item, String> {
    let refused = || "That is not something in the vault that can be deleted".to_string();
    let relative = vault_tree::relative_slashes(root, logical).ok_or_else(refused)?;
    let name = *parts_of(&relative).ok_or_else(refused)?.last().ok_or_else(refused)?;
    let parent = physical.parent().ok_or_else(refused)?;
    if !within_vault(root, parent) {
        return Err("This is reached through a link that leads out of the vault. Nothing was deleted.".into());
    }
    let meta = fs::symlink_metadata(physical).map_err(|e| format!("Not found: {e}"))?;
    let (note_count, size) = match kind {
        Kind::Note => (1, meta.len()),
        Kind::Folder => measure(physical),
    };
    let trash = make_trash_root(root)?;
    // Short, so that paths inside a folder grow as little as can be.
    let id = uuid::Uuid::new_v4().simple().to_string()[20..].to_string();
    let dir = trash.join(&id);
    fs::create_dir(&dir).map_err(|e| format!("Could not open Recently deleted ({e}). Nothing was deleted."))?;
    let item = Item {
        id,
        original_path: relative.clone(),
        title: title_of(name, kind),
        deleted_at: now(),
        kind,
        note_count,
        size,
    };
    let old_key = path_util::path_id(logical);
    let key = history_key(&item.id, &relative);
    let prepared = fs::create_dir(dir.join(ITEM))
        .map_err(|e| e.to_string())
        .and_then(|()| write_record(&dir, &Record { item: item.clone(), restoring_to: None }));
    if let Err(e) = prepared {
        remove_shell(&dir);
        return Err(format!("{e}. Nothing was deleted."));
    }
    crash_point("recorded")?;
    if let Err(e) = move_history(conn, &old_key, std::path::MAIN_SEPARATOR, &key, '/') {
        remove_shell(&dir);
        return Err(format!("{e}. Nothing was deleted."));
    }
    crash_point("history")?;
    if let Err(e) = rename_new(physical, &dir.join(ITEM).join(name)) {
        match move_history(conn, &key, '/', &old_key, std::path::MAIN_SEPARATOR) {
            Ok(()) => remove_shell(&dir),
            // The record stays, and the next open puts the history back.
            Err(error) => log::error!("history of {old_key} not put back yet: {error}"),
        }
        return Err(format!(
            "Could not move \"{}\" to Recently deleted. It may be open in another program, or be on another drive. Nothing was deleted. ({e})",
            item.title
        ));
    }
    crash_point("moved")?;
    Ok(item)
}

/// `name`, or the name to use when that one is taken.
fn nth_name(name: &str, kind: Kind, n: usize) -> String {
    if n == 0 {
        return name.to_string();
    }
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if kind == Kind::Note && dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let mark = if n == 1 {
        " (restored)".to_string()
    } else {
        format!(" (restored {n})")
    };
    // A name has at most 255 units.
    let mut stem = stem.to_string();
    let units = |s: &str| if cfg!(windows) { s.encode_utf16().count() } else { s.len() };
    while units(&stem) + units(&mark) + units(extension) > 255 {
        stem.pop();
    }
    format!("{stem}{mark}{extension}")
}

/// Puts an item back, at its original path or under a new name beside it. The
/// caller indexes what came back.
pub(crate) fn restore(
    conn: &Connection,
    root: &Path,
    id: &str,
    physical_of: &dyn Fn(&Path) -> PathBuf,
) -> Result<Restored, String> {
    check_id(id)?;
    let dir = trash_root(root).join(id);
    let item = item_at(&dir).ok_or("That item is not in Recently deleted")?;
    let source = held(&dir).ok_or("That item is not in Recently deleted")?;
    let mut parts = parts_of(&item.original_path)
        .ok_or("The record of this item names a path outside the vault")?;
    let name = parts.pop().ok_or("The record of this item is damaged")?.to_string();

    let mut logical_parent = root.to_path_buf();
    logical_parent.extend(&parts);
    let mut parent = physical_of(&logical_parent);
    let outside = || "The original folder now leads out of the vault. The item is still in Recently deleted.".to_string();
    if !within_vault(root, &parent) {
        return Err(outside());
    }
    crate::purge::check_not_deleting(&logical_parent)?;
    fs::create_dir_all(&parent).map_err(|e| {
        format!("The original folder could not be made again ({e}). The item is still in Recently deleted.")
    })?;
    if !within_vault(root, &parent) {
        return Err(outside());
    }
    // As the folder is spelled on disk, which may differ in letter case.
    if parent == logical_parent {
        if let (Ok(real), Ok(real_root)) = (fs::canonicalize(&parent), fs::canonicalize(root)) {
            if let Ok(relative) = real.strip_prefix(real_root) {
                logical_parent = root.join(relative);
                parent = logical_parent.clone();
            }
        }
    }

    let mut original = logical_parent.clone();
    original.push(&name);
    let mut record = Record { item: item.clone(), restoring_to: None };
    for n in 0..1000 {
        let candidate = nth_name(&name, item.kind, n);
        let target = parent.join(&candidate);
        if exists(&target) {
            continue;
        }
        let logical = logical_parent.join(&candidate);
        record.restoring_to = vault_tree::relative_slashes(root, &logical);
        write_record(&dir, &record)?;
        crash_point("marked")?;
        match rename_new(&source, &target) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                record.restoring_to = None;
                let _ = write_record(&dir, &record);
                return Err(format!(
                    "Could not restore \"{}\". It is still in Recently deleted. ({e})",
                    item.title
                ));
            }
        }
        crash_point("moved-back")?;
        let key = history_key(id, &item.original_path);
        match move_history(conn, &key, '/', &path_util::path_id(&logical), std::path::MAIN_SEPARATOR) {
            Ok(()) => {
                crash_point("history-back")?;
                remove_shell(&dir);
            }
            // The record stays, and the next open brings the history back.
            Err(e) => log::error!("history of a restored item is still to come: {e}"),
        }
        return Ok(Restored { item, logical, original });
    }
    Err("There are too many items with that name. The item is still in Recently deleted.".into())
}

/// The item in `dir`, while it holds a deleted file.
fn item_at(dir: &Path) -> Option<Item> {
    if is_link(dir) {
        return None;
    }
    let source = held(dir)?;
    if let Some(record) = read_record(dir) {
        return Some(record.item);
    }
    // The record is lost: what is left is offered back at the top of the vault.
    let name = source.file_name()?.to_string_lossy().into_owned();
    let meta = fs::symlink_metadata(&source).ok()?;
    let kind = if meta.is_dir() { Kind::Folder } else { Kind::Note };
    let (note_count, size) = match kind {
        Kind::Note => (1, meta.len()),
        Kind::Folder => measure(&source),
    };
    let deleted_at = fs::metadata(dir)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    Some(Item {
        id: dir.file_name()?.to_string_lossy().into_owned(),
        title: title_of(&name, kind),
        original_path: name,
        deleted_at,
        kind,
        note_count,
        size,
    })
}

/// The item folders of the trash.
fn entries(root: &Path) -> Result<Vec<PathBuf>, String> {
    let dir = trash_root(root);
    if is_link(&dir) || is_link(&root.join(".prism")) {
        return Err("The vault's .prism folder is a link".into());
    }
    let read = match fs::read_dir(&dir) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && root.is_dir() => {
            return Ok(Vec::new())
        }
        Err(e) => return Err(format!("Recently deleted could not be read: {e}")),
    };
    Ok(read
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .map(|entry| entry.path())
        .collect())
}

/// What can be restored, the last deleted first.
pub(crate) fn list(root: &Path) -> Result<Vec<Item>, String> {
    let mut items: Vec<Item> = entries(root)?
        .iter()
        .filter(|dir| dir.extension().is_none())
        .filter_map(|dir| item_at(dir))
        .collect();
    items.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at).then_with(|| a.id.cmp(&b.id)));
    Ok(items)
}

/// Removes the history and the files of an item marked as going.
fn finish_removal(conn: &Connection, gone: &Path) -> Result<(), String> {
    if let Some(id) = gone.file_stem() {
        drop_history(conn, &id.to_string_lossy())?;
    }
    fs::remove_dir_all(gone)
        .map_err(|e| format!("Some files could not be removed yet; Prism tries again later. ({e})"))
}

/// Takes an item out of the list, to be removed by [`finish_removal`].
fn begin_removal(root: &Path, id: &str) -> Result<PathBuf, String> {
    check_id(id)?;
    let dir = trash_root(root).join(id);
    if is_link(&trash_root(root)) || is_link(&root.join(".prism")) || item_at(&dir).is_none() {
        return Err("That item is not in Recently deleted".into());
    }
    // Out of the list in one step, so that a removal cut short is finished and
    // never leaves half an item to restore.
    let gone = dir.with_extension(&GONE[1..]);
    rename_new(&dir, &gone)
        .map_err(|e| format!("It could not be removed. A file in it may be open. ({e})"))?;
    Ok(gone)
}

pub(crate) fn delete_forever(conn: &Connection, root: &Path, id: &str) -> Result<(), String> {
    finish_removal(conn, &begin_removal(root, id)?)
}

pub(crate) fn empty(conn: &Connection, root: &Path) -> Result<(), String> {
    let mut failed = None;
    for item in list(root)? {
        if let Err(e) = remove_unlocked(conn, root, &item.id) {
            failed = Some(e);
        }
    }
    failed.map_or(Ok(()), Err)
}

/// [`delete_forever`] that holds up saving only for the first step: removing
/// many files takes long.
fn remove_unlocked(conn: &Connection, root: &Path, id: &str) -> Result<(), String> {
    let gone = {
        let _mutation = crate::knowledge::operations::lock()?;
        begin_removal(root, id)?
    };
    finish_removal(conn, &gone)
}

/// Finishes or takes back what a crash cut short. Reads one small file per item.
pub(crate) fn recover(conn: &Connection, root: &Path) {
    let dirs = match entries(root) {
        Ok(dirs) => dirs,
        Err(e) => return log::warn!("{e}"),
    };
    for dir in dirs {
        if dir.extension().is_some_and(|e| e == &GONE[1..]) {
            if let Err(e) = finish_removal(conn, &dir) {
                log::warn!("{e}");
            }
            continue;
        }
        let Some(mut record) = read_record(&dir) else {
            // Removed only when there is nothing in it.
            remove_shell(&dir);
            continue;
        };
        if held(&dir).is_some() {
            // A restore that had not begun to move.
            if record.restoring_to.take().is_some() {
                let _ = write_record(&dir, &record);
            }
            continue;
        }
        // The file is not here: the delete never moved it, or a restore did.
        let back = record.restoring_to.as_deref().unwrap_or(&record.item.original_path);
        let Some(parts) = parts_of(back) else {
            continue;
        };
        let mut logical = root.to_path_buf();
        logical.extend(parts);
        let key = history_key(&record.item.id, &record.item.original_path);
        let target = path_util::path_id(&logical);
        match move_history(conn, &key, '/', &target, std::path::MAIN_SEPARATOR) {
            Ok(()) => remove_shell(&dir),
            Err(e) => log::warn!("a restored item is still to be finished: {e}"),
        }
    }
}

/// Removes items deleted more than 30 days before `now`. Returns how many.
pub(crate) fn expire(conn: &Connection, root: &Path, now: i64) -> usize {
    let mut removed = 0;
    for dir in entries(root).unwrap_or_default() {
        // Without a readable record the age is a guess: such items stay.
        let Some(record) = read_record(&dir) else {
            continue;
        };
        if now.saturating_sub(record.item.deleted_at) <= KEEP_SECONDS {
            continue;
        }
        match remove_unlocked(conn, root, &record.item.id) {
            Ok(()) => removed += 1,
            Err(e) => log::warn!("an old deleted item stays for now: {e}"),
        }
    }
    removed
}

/// Gives the rows kept for a deleted note to the place it was restored to, and
/// withdraws a removal of the folder's rows that has not run.
pub(crate) fn repoint_rows(
    conn: &Connection,
    vault_id: &str,
    restored: &Restored,
) -> Result<(), String> {
    let old = path_util::path_id(&restored.original);
    let new = path_util::path_id(&restored.logical);
    conn.execute(
        "DELETE FROM purge_queue WHERE vault_id=?1 AND folder=1 AND path=?2",
        params![vault_id, old],
    )
    .map_err(|e| e.to_string())?;
    if old == new {
        return Ok(());
    }
    let low = format!("{old}{}", std::path::MAIN_SEPARATOR);
    let high = vault_tree::prefix_upper_bound(&low);
    conn.execute(
        "UPDATE knowledge_notes SET path=?2 || substr(path, length(?1)+1), revision=revision+1
         WHERE vault_id=?5 AND deleted<>0 AND (path=?1 OR (path>=?3 AND path<?4))
           AND NOT EXISTS(SELECT 1 FROM knowledge_notes k
               WHERE k.vault_id=?5 AND k.path=?2 || substr(knowledge_notes.path, length(?1)+1))",
        params![old, new, low, high, vault_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Called as a vault is opened, before anything scans it: finishes what a crash
/// cut short, and removes old items behind.
pub(crate) fn on_open(app: &tauri::AppHandle, conn: &Connection, root: &Path) {
    recover(conn, root);
    if entries(root).map_or(true, |dirs| dirs.is_empty()) {
        return;
    }
    let (app, root) = (app.clone(), root.to_path_buf());
    std::thread::spawn(move || match db::init_db(&app) {
        Ok(conn) => {
            expire(&conn, &root, now());
        }
        Err(e) => log::warn!("old deleted items stay for now: {e}"),
    });
}

#[tauri::command]
pub(crate) async fn list_trash(app: tauri::AppHandle) -> Result<Vec<Item>, String> {
    crate::offload::read(move || list(&crate::knowledge::current(&app)?.root)).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RestoreResult {
    path: String,
    relative_path: String,
    title: String,
    kind: Kind,
}

#[tauri::command]
pub(crate) async fn restore_trash_item(
    app: tauri::AppHandle,
    id: String,
) -> Result<RestoreResult, String> {
    crate::offload::write(move || restore_and_index(app, id)).await
}

fn restore_and_index(app: tauri::AppHandle, id: String) -> Result<RestoreResult, String> {
    let _mutation = crate::knowledge::operations::lock()?;
    let scope = crate::knowledge::current(&app)?;
    let router = crate::relocation::router_from_app(&app);
    let conn = db::init_db(&app)?;
    let restored = restore(&conn, &scope.root, &id, &|logical| {
        router.resolve_physical_for_write(&scope.root, logical)
    })?;
    let physical = router.resolve_physical_for_read(&scope.root, &restored.logical);
    crate::engine::indexer::suppress_self_write(&physical, crate::engine::indexer::SELF_WRITE_MASK_MS);
    // The file is back; the command does not fail for its rows.
    if let Err(e) = repoint_rows(&conn, &scope.vault_id, &restored) {
        log::error!("rows of a restored item not moved: {e}");
    }
    let path = path_util::path_id(&restored.logical);
    let relative = vault_tree::relative_slashes(&scope.root, &restored.logical).unwrap_or_default();
    match restored.item.kind {
        Kind::Note => {
            let indexed = fs::read_to_string(&physical)
                .map_err(|e| e.to_string())
                .and_then(|content| {
                    crate::knowledge::late_index::saved(&app, &scope, &path, &physical, &content)
                });
            if let Err(e) = indexed {
                log::error!("restored note not indexed: {e}");
                vault_tree::note_missed_changes(&scope.root);
            }
            crate::knowledge::jobs::resume_embeddings(app.clone());
        }
        Kind::Folder => {
            let root_key = vault_tree::vault_root_key(&scope.root);
            let mut draft = vault_tree::VaultTreeDeltaDraft::new("created");
            draft.added_folders =
                vault_tree::ensure_folder_chain(&conn, &root_key, &relative).unwrap_or_default();
            vault_tree::emit_delta_best_effort(&app, Some(&conn), &scope.root, &root_key, draft);
            // Reading many notes takes long: behind the command.
            let (app, root, folder) = (app.clone(), scope.root.clone(), restored.logical.clone());
            std::thread::spawn(move || {
                crate::watcher::reconcile_folders(&app, &root, &[folder], "restored");
                crate::knowledge::jobs::resume_embeddings(app);
            });
        }
    }
    crate::bump_dictionary_revision(&app);
    Ok(RestoreResult {
        title: title_of(relative.rsplit('/').next().unwrap_or(&relative), restored.item.kind),
        kind: restored.item.kind,
        relative_path: relative,
        path,
    })
}

#[tauri::command]
pub(crate) async fn delete_trash_item(app: tauri::AppHandle, id: String) -> Result<(), String> {
    crate::offload::write(move || {
        let root = crate::knowledge::current(&app)?.root;
        remove_unlocked(&db::init_db(&app)?, &root, &id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn empty_trash(app: tauri::AppHandle) -> Result<(), String> {
    crate::offload::write(move || {
        let root = crate::knowledge::current(&app)?.root;
        empty(&db::init_db(&app)?, &root)
    })
    .await
}

#[cfg(test)]
#[path = "trash_tests.rs"]
mod tests;
