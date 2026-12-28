//! Pinned notes/folders shown at the top of the sidebar.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;

use super::paging::{increment_last_char, row_to_indexed_file, FolderEntry};
use super::Scope;
use crate::engine::indexer::IndexedFile;

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PinEntry {
    Note { note: IndexedFile },
    Folder { folder: FolderEntry },
}

fn normalize_kind(kind: &str) -> Result<&'static str, String> {
    match kind.trim().to_lowercase().as_str() {
        "note" => Ok("note"),
        "folder" => Ok("folder"),
        _ => Err("INVALID_INPUT: Pin kind must be 'note' or 'folder'.".into()),
    }
}

fn normalize_folder(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_matches('/')
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/")
}

/// Pins or unpins a note/folder. Pins are ordered newest-pinned first.
pub fn set_pin(
    conn: &Connection,
    scope: &Scope,
    kind: &str,
    path: &str,
    pinned: bool,
) -> Result<(), String> {
    let kind = normalize_kind(kind)?;
    if kind == "note" {
        let resolved = super::paging::resolve_notes(conn, scope, &[path.to_string()])?;
        let Some(note) = resolved.first() else {
            return Err("NOT_FOUND: Note not found in the active vault.".into());
        };
        let stored_path = crate::path_util::path_id(Path::new(&note.path));
        if pinned {
            let next: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(position), 0) + 1 FROM knowledge_pins WHERE vault_id=?1",
                    [&scope.vault_id],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            conn.execute(
                "INSERT INTO knowledge_pins(vault_id, kind, path, position, created_at)
                 VALUES (?1, 'note', ?2, ?3, unixepoch())
                 ON CONFLICT(vault_id, kind, path) DO UPDATE SET
                   position=excluded.position, created_at=excluded.created_at",
                params![scope.vault_id, stored_path, next],
            )
            .map_err(|e| e.to_string())?;
        } else {
            conn.execute(
                "DELETE FROM knowledge_pins WHERE vault_id=?1 AND kind='note' AND path=?2",
                params![scope.vault_id, stored_path],
            )
            .map_err(|e| e.to_string())?;
        }
        return Ok(());
    }

    let folder = normalize_folder(path);
    if folder.is_empty() {
        return Err("INVALID_INPUT: Folder path must not be empty.".into());
    }
    // Only existing folders in the active vault can be pinned. The materialized
    // table is authoritative; for empty folders created before the first scan
    // also accept an existing directory.
    let known: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM knowledge_folders WHERE vault_id=?1 AND path=?2)",
            params![scope.vault_id, folder],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if !known {
        let relative = folder.replace('/', std::path::MAIN_SEPARATOR_STR);
        if !scope.root.join(relative).is_dir() {
            return Err("NOT_FOUND: Folder not found in the active vault.".into());
        }
    }
    if pinned {
        let next: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(position), 0) + 1 FROM knowledge_pins WHERE vault_id=?1",
                [&scope.vault_id],
                |r| r.get(0),
            )
            .unwrap_or(1);
        conn.execute(
            "INSERT INTO knowledge_pins(vault_id, kind, path, position, created_at)
             VALUES (?1, 'folder', ?2, ?3, unixepoch())
             ON CONFLICT(vault_id, kind, path) DO UPDATE SET
               position=excluded.position, created_at=excluded.created_at",
            params![scope.vault_id, folder, next],
        )
        .map_err(|e| e.to_string())?;
    } else {
        conn.execute(
            "DELETE FROM knowledge_pins WHERE vault_id=?1 AND kind='folder' AND path=?2",
            params![scope.vault_id, folder],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Returns pinned entries newest-pinned first, resolving live note/folder
/// metadata and skipping entries that no longer exist.
pub fn list_pins(conn: &Connection, scope: &Scope) -> Result<Vec<PinEntry>, String> {
    let rows: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT kind, path FROM knowledge_pins
                 WHERE vault_id=?1 ORDER BY position DESC, path",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([&scope.vault_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    let mut out = Vec::new();
    for (kind, path) in rows {
        if kind == "note" {
            let row: Option<(String, String, i64, i64)> = conn
                .query_row(
                    "SELECT path, title, mtime_ns, updated_at FROM knowledge_notes
                     WHERE vault_id=?1 AND path=?2 AND deleted=0",
                    params![scope.vault_id, path],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some((note_path, title, mtime_ns, updated_at)) = row {
                out.push(PinEntry::Note {
                    note: row_to_indexed_file(scope, note_path, title, mtime_ns, updated_at),
                });
            }
        } else if kind == "folder" {
            let row: Option<FolderEntry> = conn
                .query_row(
                    "SELECT path, parent, name, note_count, child_count
                     FROM knowledge_folders WHERE vault_id=?1 AND path=?2",
                    params![scope.vault_id, path],
                    |r| {
                        Ok(FolderEntry {
                            path: r.get(0)?,
                            parent: r.get(1)?,
                            name: r.get(2)?,
                            note_count: r.get(3)?,
                            child_count: r.get(4)?,
                        })
                    },
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some(folder) = row {
                out.push(PinEntry::Folder { folder });
            }
        }
    }
    Ok(out)
}

pub fn on_note_removed(conn: &Connection, vault_id: &str, note_path: &str) -> Result<(), String> {
    let path = crate::path_util::path_id(Path::new(note_path));
    conn.execute(
        "DELETE FROM knowledge_pins WHERE vault_id=?1 AND kind='note' AND path=?2",
        params![vault_id, path],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn on_note_renamed(
    conn: &Connection,
    vault_id: &str,
    old_path: &str,
    new_path: &str,
) -> Result<(), String> {
    let old = crate::path_util::path_id(Path::new(old_path));
    let new = crate::path_util::path_id(Path::new(new_path));
    if old == new {
        return Ok(());
    }
    conn.execute(
        "UPDATE OR REPLACE knowledge_pins SET path=?3
         WHERE vault_id=?1 AND kind='note' AND path=?2",
        params![vault_id, old, new],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn on_folder_removed(
    conn: &Connection,
    scope: &Scope,
    relative_folder: &str,
) -> Result<(), String> {
    let folder = normalize_folder(relative_folder);
    if folder.is_empty() {
        return Ok(());
    }
    let folder_prefix = format!("{folder}/");
    let mut prefix = scope
        .root
        .join(folder.replace('/', std::path::MAIN_SEPARATOR_STR))
        .to_string_lossy()
        .to_string();
    if !prefix.ends_with(std::path::MAIN_SEPARATOR) {
        prefix.push(std::path::MAIN_SEPARATOR);
    }
    let upper = increment_last_char(&prefix);
    conn.execute(
        "DELETE FROM knowledge_pins WHERE vault_id=?1 AND (
           (kind='folder' AND (path=?2 OR substr(path,1,?3)=?4))
           OR (kind='note' AND path>=?5 AND path<?6)
         )",
        params![
            scope.vault_id,
            folder,
            folder_prefix.chars().count() as i64,
            folder_prefix,
            prefix,
            upper
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn on_folder_renamed(
    conn: &Connection,
    scope: &Scope,
    old_relative: &str,
    new_relative: &str,
) -> Result<(), String> {
    let old_folder = normalize_folder(old_relative);
    let new_folder = normalize_folder(new_relative);
    if old_folder.is_empty() || old_folder == new_folder {
        return Ok(());
    }
    // Folder pins: exact path or descendant.
    let folder_rows: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT path FROM knowledge_pins WHERE vault_id=?1 AND kind='folder'")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([&scope.vault_id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.filter_map(Result::ok)
            .filter(|path| path == &old_folder || path.starts_with(&format!("{old_folder}/")))
            .collect()
    };
    for path in folder_rows {
        let suffix = &path[old_folder.len()..];
        let updated = format!("{new_folder}{suffix}");
        conn.execute(
            "UPDATE OR REPLACE knowledge_pins SET path=?3
             WHERE vault_id=?1 AND kind='folder' AND path=?2",
            params![scope.vault_id, path, updated],
        )
        .map_err(|e| e.to_string())?;
    }
    // Note pins under the moved directory prefix.
    let mut old_prefix = scope
        .root
        .join(old_folder.replace('/', std::path::MAIN_SEPARATOR_STR))
        .to_string_lossy()
        .to_string();
    if !old_prefix.ends_with(std::path::MAIN_SEPARATOR) {
        old_prefix.push(std::path::MAIN_SEPARATOR);
    }
    let upper = increment_last_char(&old_prefix);
    let mut new_prefix = scope
        .root
        .join(new_folder.replace('/', std::path::MAIN_SEPARATOR_STR))
        .to_string_lossy()
        .to_string();
    if !new_prefix.ends_with(std::path::MAIN_SEPARATOR) {
        new_prefix.push(std::path::MAIN_SEPARATOR);
    }
    let note_rows: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT path FROM knowledge_pins
                 WHERE vault_id=?1 AND kind='note' AND path>=?2 AND path<?3",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![scope.vault_id, old_prefix, upper], |r| {
                r.get::<_, String>(0)
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    for path in note_rows {
        let suffix = path.strip_prefix(&old_prefix).unwrap_or(&path);
        let updated = format!("{new_prefix}{suffix}");
        conn.execute(
            "UPDATE OR REPLACE knowledge_pins SET path=?3
             WHERE vault_id=?1 AND kind='note' AND path=?2",
            params![scope.vault_id, path, updated],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn setup() -> (Connection, Scope) {
        let conn = Connection::open_in_memory().unwrap();
        super::super::schema::migrate(&conn).unwrap();
        conn.execute(
            "INSERT INTO knowledge_vaults(id,root) VALUES ('v','/vault')",
            [],
        )
        .unwrap();
        let scope = Scope {
            vault_id: "v".to_string(),
            root: std::path::PathBuf::from("/vault"),
            generation: "g".to_string(),
        };
        (conn, scope)
    }

    #[test]
    fn pins_notes_and_folders_newest_first_and_unpin_removes() {
        let (conn, scope) = setup();
        conn.execute_batch(
            "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,mtime_ns,size_bytes,updated_at)
             VALUES ('n1','v','/vault/A.md','Alpha','h',10,10,100),
                    ('n2','v','/vault/Projects/B.md','Beta','h',20,10,100);
             INSERT INTO knowledge_folders(vault_id,path,parent,name,note_count,child_count)
             VALUES ('v','Projects','','Projects',1,0);",
        )
        .unwrap();
        set_pin(&conn, &scope, "note", "/vault/A.md", true).unwrap();
        set_pin(&conn, &scope, "folder", "Projects", true).unwrap();
        let pins = list_pins(&conn, &scope).unwrap();
        assert_eq!(pins.len(), 2);
        match &pins[0] {
            PinEntry::Folder { folder } => assert_eq!(folder.path, "Projects"),
            _ => panic!("expected folder pin first"),
        }
        match &pins[1] {
            PinEntry::Note { note } => assert_eq!(note.title, "Alpha"),
            _ => panic!("expected note pin second"),
        }
        set_pin(&conn, &scope, "note", "/vault/A.md", false).unwrap();
        let pins = list_pins(&conn, &scope).unwrap();
        assert_eq!(pins.len(), 1);
        assert!(matches!(pins[0], PinEntry::Folder { .. }));
        // Unknown note / invalid kind are stable errors.
        assert!(set_pin(&conn, &scope, "note", "Missing", true)
            .unwrap_err()
            .starts_with("NOT_FOUND"));
        assert!(set_pin(&conn, &scope, "bogus", "x", true)
            .unwrap_err()
            .starts_with("INVALID_INPUT"));
    }

    #[test]
    fn renames_and_removals_keep_pins_consistent() {
        let (conn, scope) = setup();
        conn.execute_batch(
            "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,mtime_ns,size_bytes,updated_at)
             VALUES ('n1','v','/vault/Old/Note.md','Note','h',10,10,100);
             INSERT INTO knowledge_folders(vault_id,path,parent,name,note_count,child_count)
             VALUES ('v','Old','','Old',1,0), ('v','Old/Sub','Old','Sub',0,0);",
        )
        .unwrap();
        set_pin(&conn, &scope, "note", "/vault/Old/Note.md", true).unwrap();
        set_pin(&conn, &scope, "folder", "Old", true).unwrap();
        set_pin(&conn, &scope, "folder", "Old/Sub", true).unwrap();
        on_folder_renamed(&conn, &scope, "Old", "New").unwrap();
        // Production folder rename also rewrites knowledge_folders rows before
        // list_pins resolves the pinned paths.
        conn.execute_batch(
            "UPDATE knowledge_folders SET path='New' WHERE path='Old';
             UPDATE knowledge_folders SET path='New/Sub', parent='New' WHERE path='Old/Sub';",
        )
        .unwrap();
        let pins = list_pins(&conn, &scope).unwrap();
        let has_new_folder = pins
            .iter()
            .any(|p| matches!(p, PinEntry::Folder { folder } if folder.path == "New"));
        let has_new_sub = pins
            .iter()
            .any(|p| matches!(p, PinEntry::Folder { folder } if folder.path == "New/Sub"));
        assert!(has_new_folder && has_new_sub);
        // Folder rename also moved the pinned note's directory prefix.
        assert_eq!(
            conn.query_row(
                "SELECT path FROM knowledge_pins WHERE vault_id='v' AND kind='note'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "/vault/New/Note.md"
        );
        on_note_renamed(&conn, "v", "/vault/New/Note.md", "/vault/New/Renamed.md").unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT path FROM knowledge_pins WHERE vault_id='v' AND kind='note'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "/vault/New/Renamed.md"
        );
        on_folder_removed(&conn, &scope, "New").unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM knowledge_pins WHERE vault_id='v' AND kind='note'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        on_note_removed(&conn, "v", "/vault/Removed.md").unwrap();
    }
}
