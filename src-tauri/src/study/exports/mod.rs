//! Pure-Rust study artifact exports and "save as note" persistence.
//!
//! Every supported format is generated locally without a Python interpreter,
//! notebook runtime, or network access.
mod apkg;
mod csv;
mod markdown;
mod pptx;
mod svg;

use super::{artifacts, check, db, error, scope, Scope};
use crate::knowledge::{self, operations};
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use std::path::PathBuf;

/// Export formats supported for each study tool kind.
pub fn allowed_formats(kind: &str) -> &'static [&'static str] {
    match kind {
        "table" => &["csv", "md"],
        "quiz" => &["apkg", "csv", "md"],
        "flashcards" => &["apkg", "csv", "md"],
        "mindmap" => &["svg", "md"],
        "slides" => &["pptx", "md"],
        "podcast" => &["mp3", "md"],
        _ => &[],
    }
}

/// Strict XML escaping shared by SVG and OOXML exporters.
pub(super) fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            ch if (ch as u32) < 0x20 && !matches!(ch, '\t' | '\n' | '\r') => {}
            ch => out.push(ch),
        }
    }
    out
}

fn is_windows_reserved(base: &str) -> bool {
    let upper = base.trim_end_matches([' ', '.']).to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let bytes = upper.as_bytes();
    bytes.len() == 4
        && matches!(&bytes[..3], b"COM" | b"LPT")
        && (b'1'..=b'9').contains(&bytes[3])
}

/// Sanitizes an artifact or collection title into a filesystem-safe stem.
pub fn sanitize_export_stem(raw: &str) -> String {
    let filtered: String = raw
        .chars()
        .filter(|ch| {
            !matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
                && (*ch as u32) > 0x1F
        })
        .take(100)
        .collect();
    let mut stem = filtered.trim();
    while stem.ends_with('.') || stem.ends_with(' ') {
        stem = stem.trim_end_matches([' ', '.']);
    }
    if stem.is_empty() {
        return "Study Material".into();
    }
    let base = stem.split('.').next().unwrap_or(stem).trim_end();
    if is_windows_reserved(base) {
        format!("_{stem}")
    } else {
        stem.to_string()
    }
}

fn resolve_folder_segments(
    collection_title: &str,
    folder: Option<&str>,
) -> Result<Vec<String>, String> {
    let Some(raw) = folder.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(vec![
            "Notebook".to_string(),
            sanitize_export_stem(collection_title),
        ]);
    };
    if raw.contains('\0') {
        return Err("Invalid folder path".into());
    }
    if raw.starts_with('/')
        || raw.starts_with('\\')
        || crate::path_util::is_windows_absolute(raw)
    {
        return Err("Folder must be relative to the vault".into());
    }
    let mut segments: Vec<String> = Vec::new();
    for part in raw.split(['/', '\\']) {
        let part = part.trim();
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err("Folder path cannot contain '..'".into());
        }
        if part.chars().any(|ch| {
            ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*')
        }) {
            return Err(format!("Invalid folder segment: {part}"));
        }
        segments.push(part.to_string());
    }
    if segments.is_empty() {
        return Err("Folder path is empty".into());
    }
    if segments.len() > crate::path_util::MAX_NOTE_FOLDER_DEPTH {
        return Err(format!(
            "Folders can be nested up to {} levels deep",
            crate::path_util::MAX_NOTE_FOLDER_DEPTH
        ));
    }
    Ok(segments)
}

fn unique_note_path(
    scope: &Scope,
    segments: &[String],
    stem: &str,
) -> Result<(PathBuf, String), String> {
    let mut folder = scope.root.clone();
    for segment in segments {
        folder = folder.join(segment);
        operations::validate(&scope.root, &folder)?;
        match std::fs::metadata(&folder) {
            Ok(meta) if !meta.is_dir() => {
                return Err(format!("Folder path is not a directory: {segment}"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("PERSISTENCE: {e}")),
        }
    }
    let folder_relative = segments.join("/");
    for attempt in 1..=10_000usize {
        let file_stem = if attempt == 1 {
            stem.to_string()
        } else {
            format!("{stem} ({attempt})")
        };
        let file_name = format!("{file_stem}.md");
        let absolute = folder.join(&file_name);
        operations::validate(&scope.root, &absolute)?;
        if !absolute.exists() {
            return Ok((absolute, format!("{folder_relative}/{file_name}")));
        }
    }
    Err("Could not choose an unused filename".into())
}

struct QuizRow {
    id: String,
    question: String,
    options: Vec<String>,
    answer: usize,
    explanation: String,
}

fn option_letter(index: usize) -> char {
    (b'A' + (index % 26) as u8) as char
}

/// The questions of a validated quiz, for the table and card exports.
fn quiz_rows(body: &Value) -> Result<Vec<QuizRow>, String> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let questions = body["questions"].as_array().ok_or("Invalid quiz questions")?;
    questions
        .iter()
        .map(|q| {
            Ok(QuizRow {
                id: text(&q["id"]),
                question: text(&q["question"]),
                options: q["options"].as_array().ok_or("Invalid quiz options")?.iter().map(text).collect(),
                answer: q["answer"].as_u64().ok_or("Invalid quiz answer")? as usize,
                explanation: text(&q["explanation"]),
            })
        })
        .collect()
}

/// An Anki card per question: the options on the front, the answer on the back.
fn quiz_as_cards(a: &artifacts::Artifact) -> Result<artifacts::Artifact, String> {
    let cards: Vec<Value> = quiz_rows(&a.body)?
        .into_iter()
        .map(|q| {
            let lettered: Vec<String> = q
                .options
                .iter()
                .enumerate()
                .map(|(i, option)| format!("{}. {option}", option_letter(i)))
                .collect();
            json!({
                "id": q.id,
                "front": format!("{}\n\n{}", q.question, lettered.join("\n")),
                "back": format!("{}\n\n{}", lettered[q.answer], q.explanation),
            })
        })
        .collect();
    let mut deck = a.clone();
    deck.kind = "flashcards".into();
    deck.body = json!({"title": a.title, "cards": cards});
    Ok(deck)
}

/// Renders an artifact fully offline in the requested format.
pub fn render_artifact_export(
    s: &Scope,
    a: &artifacts::Artifact,
    format: &str,
) -> Result<Vec<u8>, String> {
    if !allowed_formats(&a.kind).contains(&format) {
        return Err(format!(
            "Unsupported export format '{format}' for {} artifacts",
            a.kind
        ));
    }
    artifacts::validate(&a.kind, &a.body)
        .map_err(|message| format!("Invalid {} artifact: {message}", a.kind))?;
    match format {
        "md" => markdown::render(a).map(String::into_bytes),
        "csv" => csv::render(a),
        "svg" => svg::render(a).map(String::into_bytes),
        "apkg" if a.kind == "quiz" => apkg::render(&quiz_as_cards(a)?),
        "apkg" => apkg::render(a),
        "pptx" => pptx::render(a),
        "mp3" => {
            let audio = s
                .root
                .join(".prism/study/media")
                .join(format!("{}.mp3", a.id));
            operations::validate(&s.root, &audio)?;
            if !audio.is_file() {
                return Err("Generate and save the podcast audio first".into());
            }
            std::fs::read(&audio).map_err(error)
        }
        other => Err(format!("Unsupported export format '{other}'")),
    }
}

/// Creates a new Markdown note from a saved artifact through the journaled
/// library mutations. Callers must hold [`operations::lock`]. The last of the
/// returned values is false when the note is written but the database was too
/// busy to index it.
fn publish_artifact_note(
    scope: &Scope,
    library: &rusqlite::Connection,
    index: &rusqlite::Connection,
    artifact_id: &str,
    folder: Option<&str>,
) -> Result<(String, String, bool), String> {
    let artifact = artifacts::get(library, artifact_id)?;
    let collection_title: String = library
        .query_row(
            "SELECT title FROM collections WHERE id=?1",
            [&artifact.collection_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(error)?
        .ok_or("Notebook no longer exists")?;
    let markdown = render_artifact_export(scope, &artifact, "md")?;
    let markdown = String::from_utf8(markdown)
        .map_err(|e| format!("INTERNAL: rendered Markdown is not UTF-8: {e}"))?;
    let segments = resolve_folder_segments(&collection_title, folder)?;
    let stem = sanitize_export_stem(&artifact.title);
    let (absolute, relative) = unique_note_path(scope, &segments, &stem)?;
    let absolute_string = absolute.to_string_lossy().to_string();
    let mutation = operations::capture(
        index,
        scope,
        "create_note",
        &absolute_string,
        None,
        "",
        &markdown,
    )?;
    let operation_id = uuid::Uuid::new_v4().to_string();
    let indexed = match operations::apply_named(index, scope, &mutation, &operation_id) {
        Err(e) if e.starts_with(operations::UNINDEXED) => false,
        applied => {
            applied?;
            true
        }
    };
    Ok((relative, operation_id, indexed))
}

#[cfg(test)]
pub(crate) fn save_artifact_note(
    scope: &Scope,
    library: &rusqlite::Connection,
    index: &rusqlite::Connection,
    artifact_id: &str,
    folder: Option<&str>,
) -> Result<(String, String), String> {
    publish_artifact_note(scope, library, index, artifact_id, folder)
        .map(|(relative, operation, _)| (relative, operation))
}

#[tauri::command]
pub async fn study_export(
    app: tauri::AppHandle,
    vault_path: String,
    id: String,
    format: String,
) -> Result<bool, String> {
    let s = scope(&app, &vault_path)?;
    tauri::async_runtime::spawn_blocking(move || {
        let c = db(&s)?;
        let artifact = artifacts::get(&c, &id)?;
        let bytes = render_artifact_export(&s, &artifact, &format)?;
        check(&app, &s)?;
        let stem = sanitize_export_stem(&artifact.title);
        let Some(destination) = rfd::FileDialog::new()
            .set_file_name(format!("{stem}.{format}"))
            .add_filter("Study export", &[format.as_str()])
            .save_file()
        else {
            return Ok(false);
        };
        check(&app, &s)?;
        let parent = destination.parent().ok_or("Invalid export destination")?;
        let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(error)?;
        {
            use std::io::Write;
            staged.write_all(&bytes).map_err(error)?;
        }
        staged.as_file().sync_all().map_err(error)?;
        staged.persist(&destination).map_err(error)?;
        Ok(true)
    })
    .await
    .map_err(error)?
}

#[tauri::command]
pub async fn study_save_as_note(
    app: tauri::AppHandle,
    vault_path: String,
    id: String,
    folder: Option<String>,
) -> Result<Value, String> {
    let _writing = crate::offload::writing();
    let s = scope(&app, &vault_path)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = operations::lock()?;
        check(&app, &s)?;
        let library = db(&s)?;
        let index = crate::db::init_db(&app)?;
        let (relative_path, operation_id, indexed) =
            publish_artifact_note(&s, &library, &index, &id, folder.as_deref())?;
        if indexed {
            let told = knowledge::emit(&app, &index, &s.vault_id, "agent_applied", &operation_id);
            knowledge::late_index::unless_busy(told)?;
        } else {
            let op = &operation_id;
            knowledge::late_index::operation_later(&app, &s.root, op, "agent_applied", op);
        }
        Ok(json!({ "relativePath": relative_path }))
    })
    .await
    .map_err(error)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use std::collections::BTreeMap;
    use std::io::Read;

    fn artifact(kind: &str, title: &str, body: Value) -> artifacts::Artifact {
        artifacts::Artifact {
            id: "artifact-1".into(),
            collection_id: "collection-1".into(),
            kind: kind.into(),
            title: title.into(),
            version: 1,
            parent_id: None,
            snapshot_id: "snapshot-1".into(),
            body,
            created: 0,
        }
    }

    fn unzip(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec()))
            .expect("valid zip archive");
        let mut entries = BTreeMap::new();
        for index in 0..archive.len() {
            let mut file = archive.by_index(index).unwrap();
            let mut buffer = Vec::new();
            file.read_to_end(&mut buffer).unwrap();
            entries.insert(file.name().to_string(), buffer);
        }
        entries
    }

    fn assert_well_formed_xml(xml: &str) {
        let bytes = xml.as_bytes();
        let mut stack: Vec<String> = Vec::new();
        let mut index = 0usize;
        while index < bytes.len() {
            if bytes[index] == b'<' {
                let end = xml[index + 1..]
                    .find('>')
                    .map(|offset| index + 1 + offset)
                    .unwrap_or_else(|| panic!("unterminated XML tag in {xml}"));
                let inner = &xml[index + 1..end];
                index = end + 1;
                if inner.starts_with('?') || inner.starts_with('!') {
                    continue;
                }
                if let Some(close) = inner.strip_prefix('/') {
                    let name = close.trim();
                    let opened = stack.pop().expect("closing tag without opener");
                    assert_eq!(opened, name, "mismatched XML tags");
                } else {
                    let self_closing = inner.ends_with('/');
                    let body = inner.trim_end_matches('/').trim();
                    let name = body
                        .split(|ch: char| ch.is_whitespace())
                        .next()
                        .unwrap_or("");
                    if !self_closing {
                        stack.push(name.to_string());
                    }
                }
            } else {
                index += 1;
            }
        }
        assert!(stack.is_empty(), "unclosed XML tags: {stack:?}");
    }

    #[test]
    fn format_matrix_matches_the_contract() {
        assert_eq!(allowed_formats("table"), &["csv", "md"]);
        assert_eq!(allowed_formats("quiz"), &["apkg", "csv", "md"]);
        assert_eq!(allowed_formats("flashcards"), &["apkg", "csv", "md"]);
        assert_eq!(allowed_formats("mindmap"), &["svg", "md"]);
        assert_eq!(allowed_formats("slides"), &["pptx", "md"]);
        assert_eq!(allowed_formats("podcast"), &["mp3", "md"]);
        assert!(allowed_formats("unknown").is_empty());
    }

    #[test]
    fn table_markdown_and_csv_cover_escaping_and_formula_injection() {
        let scope = Scope {
            vault_id: "v".into(),
            root: std::env::temp_dir(),
            generation: "g".into(),
        };
        let a = artifact(
            "table",
            "Research Table",
            json!({
                "title": "Research Table",
                "shortfall": "Only two sources found.",
                "columns": ["Formula", "Notes"],
                "rows": [
                    {"cells": ["=SUM(A1)", "line1\nline2|pipe"], "sourceIds": []},
                    {"cells": ["+1", null], "sourceIds": []}
                ]
            }),
        );
        let md = String::from_utf8(render_artifact_export(&scope, &a, "md").unwrap()).unwrap();
        assert!(md.starts_with("# Research Table\n\n> **Note:** Only two sources found."));
        assert!(md.contains("| Formula | Notes |"));
        assert!(md.contains("| --- | --- |"));
        assert!(md.contains("| =SUM(A1) | line1<br>line2\\|pipe |"));
        assert!(md.contains("| +1 | — |"));

        let csv = String::from_utf8(render_artifact_export(&scope, &a, "csv").unwrap()).unwrap();
        assert_eq!(
            csv,
            "Formula,Notes\r\n'=SUM(A1),\"line1\nline2|pipe\"\r\n'+1,\r\n"
        );
    }

    #[test]
    fn quiz_markdown_has_options_and_answer_key() {
        let scope = Scope {
            vault_id: "v".into(),
            root: std::env::temp_dir(),
            generation: "g".into(),
        };
        let a = artifact(
            "quiz",
            "Cell Quiz",
            json!({
                "title": "Cell Quiz",
                "questions": [
                    {
                        "question": "Which organelle makes ATP?",
                        "options": ["Nucleus", "Mitochondria", "Ribosome"],
                        "answer": 1,
                        "explanation": "Mitochondria perform oxidative phosphorylation.",
                        "sourceIds": []
                    },
                    {
                        "question": "Which pigment absorbs light?",
                        "options": ["Chlorophyll", "Hemoglobin"],
                        "answer": 0,
                        "explanation": "Chlorophyll absorbs light in chloroplasts.",
                        "sourceIds": []
                    }
                ]
            }),
        );
        let md = String::from_utf8(render_artifact_export(&scope, &a, "md").unwrap()).unwrap();
        assert!(md.starts_with("# Cell Quiz"));
        assert!(md.contains("1. Which organelle makes ATP?"));
        assert!(md.contains("   A. Nucleus"));
        assert!(md.contains("   B. Mitochondria"));
        assert!(md.contains("   C. Ribosome"));
        assert!(md.contains("\n\n---\n\n## Answer Key & Explanations"));
        assert!(md.contains("1. **B. Mitochondria** — Mitochondria perform oxidative phosphorylation."));
        assert!(md.contains("2. **A. Chlorophyll** — Chlorophyll absorbs light in chloroplasts."));
    }

    #[test]
    fn quiz_exports_as_csv_and_anki() {
        let scope_dir = tempfile::tempdir().unwrap();
        let scope = Scope {
            vault_id: "v".into(),
            root: scope_dir.path().to_path_buf(),
            generation: "g".into(),
        };
        let quiz = artifact(
            "quiz",
            "Check",
            json!({"title":"Check","questions":[
                {"id":"q1","question":"Which, then?","options":["=A","Beta"],"answer":1,"explanation":"Because <b>.","sourceIds":[]},
                {"id":"q2","question":"Third","options":["x","y","z"],"answer":0,"explanation":"e","sourceIds":[]}
            ]}),
        );
        let csv = String::from_utf8(render_artifact_export(&scope, &quiz, "csv").unwrap()).unwrap();
        assert_eq!(
            csv,
            "Question,Option A,Option B,Option C,Correct answer,Explanation\r\n\"Which, then?\",'=A,Beta,,B,Because <b>.\r\nThird,x,y,z,A,e\r\n"
        );
        let package = unzip(&render_artifact_export(&scope, &quiz, "apkg").unwrap());
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), &package["collection.anki2"]).unwrap();
        let c = rusqlite::Connection::open(file.path()).unwrap();
        let fields: String = c
            .query_row("SELECT flds FROM notes ORDER BY sfld DESC LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fields, "Which, then?<br><br>A. =A<br>B. Beta\u{1f}B. Beta<br><br>Because &lt;b&gt;.");
        let cards: i64 = c.query_row("SELECT count(*) FROM cards", [], |r| r.get(0)).unwrap();
        assert_eq!(cards, 2);
    }

    #[test]
    fn flashcards_markdown_csv_and_apkg_are_stable_across_exports() {
        let scope = Scope {
            vault_id: "v".into(),
            root: std::env::temp_dir(),
            generation: "g".into(),
        };
        let a = artifact(
            "flashcards",
            "Cell <Cards> & More",
            json!({
                "title": "Cell <Cards> & More",
                "cards": [
                    {"id": "card-1", "front": "What is <ATP> & \"energy\"?", "back": "Line1\nLine2 > end"},
                    {"id": "card-2", "front": "Second front", "back": "Second back"}
                ]
            }),
        );
        let md = String::from_utf8(render_artifact_export(&scope, &a, "md").unwrap()).unwrap();
        assert!(md.contains("### Card 1\n**Front:** What is <ATP> & \"energy\"?\n**Back:** Line1\nLine2 > end"));
        assert!(md.contains("### Card 2"));
        let csv = String::from_utf8(render_artifact_export(&scope, &a, "csv").unwrap()).unwrap();
        assert_eq!(
            csv,
            "Front,Back\r\n\"What is <ATP> & \"\"energy\"\"?\",\"Line1\nLine2 > end\"\r\nSecond front,Second back\r\n"
        );

        let first = render_artifact_export(&scope, &a, "apkg").unwrap();
        let second = render_artifact_export(&scope, &a, "apkg").unwrap();
        let entries = unzip(&first);
        assert_eq!(entries.get("media").map(Vec::as_slice), Some(&b"{}"[..]));
        let collection = entries.get("collection.anki2").expect("collection.anki2");
        let extract = tempfile::tempdir().unwrap();
        let db_path = extract.path().join("collection.anki2");
        std::fs::write(&db_path, collection).unwrap();
        assert!(!extract.path().join("collection.anki2-wal").exists());
        assert!(!extract.path().join("collection.anki2-shm").exists());
        let read_rows = |bytes: &[u8]| -> (Vec<(i64, String, String, i64)>, Vec<(i64, i64, i64)>, Value, Value) {
            let entries = unzip(bytes);
            let collection = entries.get("collection.anki2").unwrap();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("collection.anki2");
            std::fs::write(&path, collection).unwrap();
            let conn = rusqlite::Connection::open(&path).unwrap();
            let journal: String = conn
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                .unwrap();
            assert_eq!(journal.to_lowercase(), "delete");
            let mut stmt = conn
                .prepare("SELECT id,guid,flds,csum FROM notes ORDER BY flds")
                .unwrap();
            let notes: Vec<(i64, String, String, i64)> = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            let mut card_stmt = conn
                .prepare("SELECT id,nid,did FROM cards ORDER BY nid, id")
                .unwrap();
            let cards: Vec<(i64, i64, i64)> = card_stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(
                conn.query_row("SELECT count(*) FROM revlog", [], |row| row.get::<_, i64>(0))
                    .unwrap(),
                0
            );
            assert_eq!(
                conn.query_row("SELECT count(*) FROM graves", [], |row| row.get::<_, i64>(0))
                    .unwrap(),
                0
            );
            let (models, decks): (String, String) = conn
                .query_row("SELECT models,decks FROM col WHERE id=1", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap();
            (
                notes,
                cards,
                serde_json::from_str(&models).unwrap(),
                serde_json::from_str(&decks).unwrap(),
            )
        };
        let (notes, cards, models, decks) = read_rows(&first);
        let (notes_again, cards_again, _, _) = read_rows(&second);
        assert_eq!(notes.len(), 2);
        assert_eq!(cards.len(), 2);
        assert_eq!(
            notes.iter().map(|n| (&n.0, &n.1, &n.2)).collect::<Vec<_>>(),
            notes_again
                .iter()
                .map(|n| (&n.0, &n.1, &n.2))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            cards.iter().map(|c| (&c.0, &c.1)).collect::<Vec<_>>(),
            cards_again.iter().map(|c| (&c.0, &c.1)).collect::<Vec<_>>()
        );
        for (id, guid, flds, csum) in &notes {
            assert!(*id > 0);
            assert_eq!(guid.len(), 10);
            assert!(guid.chars().all(|ch| ch.is_ascii_alphanumeric()));
            assert!(*csum >= 0);
            assert!(flds.contains('\u{1f}'));
        }
        let first_fields: Vec<&str> = notes
            .iter()
            .find(|note| note.2.contains("ATP"))
            .expect("ATP card row")
            .2
            .split('\u{1f}')
            .collect();
        assert_eq!(first_fields[0], "What is &lt;ATP&gt; &amp; &quot;energy&quot;?");
        assert_eq!(first_fields[1], "Line1<br>Line2 &gt; end");
        let model_id = apkg::positive_id_from_hash("prism-anki-basic-v1");
        let deck_id = apkg::positive_id_from_hash(&format!("prism-deck:{}", a.id));
        let model_key = model_id.to_string();
        let deck_key = deck_id.to_string();
        assert_eq!(models[model_key.as_str()]["id"], json!(model_id));
        assert_eq!(models[model_key.as_str()]["flds"][0]["name"], "Front");
        assert_eq!(models[model_key.as_str()]["flds"][1]["name"], "Back");
        assert_eq!(decks[deck_key.as_str()]["name"], "Cell <Cards> & More");
        for card in &cards {
            assert_eq!(card.2, deck_id);
            assert!(
                notes.iter().any(|note| note.0 == card.1),
                "card must point at an exported note"
            );
        }
    }

    #[test]
    fn mindmap_markdown_and_svg_tree_are_well_formed_and_non_overlapping() {
        let scope = Scope {
            vault_id: "v".into(),
            root: std::env::temp_dir(),
            generation: "g".into(),
        };
        let a = artifact(
            "mindmap",
            "Map & <Plan>",
            json!({
                "title": "Map & <Plan>",
                "nodes": [
                    {"id": "root", "parentId": null, "label": "Root & <Start> \"quoted\" 'single'", "sourceIds": []},
                    {"id": "a", "parentId": "root", "label": "Branch A with a long label that wraps onto multiple lines", "sourceIds": []},
                    {"id": "b", "parentId": "root", "label": "Branch B", "sourceIds": []},
                    {"id": "c", "parentId": "root", "label": "Branch C", "sourceIds": []},
                    {"id": "a1", "parentId": "a", "label": "Leaf A1", "sourceIds": []}
                ]
            }),
        );
        let md = String::from_utf8(render_artifact_export(&scope, &a, "md").unwrap()).unwrap();
        assert!(md.contains("\n- Root & <Start> \"quoted\" 'single'"));
        assert!(md.contains("\n  - Branch A with a long label that wraps onto multiple lines"));
        assert!(md.contains("\n    - Leaf A1"));
        assert!(md.contains("\n  - Branch B"));

        let svg = String::from_utf8(render_artifact_export(&scope, &a, "svg").unwrap()).unwrap();
        assert!(svg.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        assert!(svg.contains("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 "));
        assert!(svg.contains("<rect "));
        assert!(svg.contains("rx=\"10\""));
        assert!(svg.contains("<path d=\"M ") && svg.contains(" C "));
        assert!(svg.contains("Root &amp; &lt;Start&gt; &quot;quoted&quot;"));
        assert!(svg.contains("&apos;single&apos;"));
        assert!(!svg.contains("<Start>"));
        assert!(!svg.contains("& <Start>"));
        assert_well_formed_xml(svg.trim());
        // Wrapped multi-line label produces multiple tspans.
        assert!(svg.matches("<tspan").count() >= 7);

        // Every pair of boxes in the same column must not overlap vertically.
        let mut boxes: Vec<(f64, f64, f64, f64)> = Vec::new();
        for line in svg
            .lines()
            .filter(|line| line.starts_with("<rect ") && line.contains("rx=\"10\""))
        {
            let attr = |name: &str| -> f64 {
                let marker = format!("{name}=\"");
                let start = line.find(&marker).unwrap() + marker.len();
                let end = line[start..].find('"').unwrap() + start;
                line[start..end].parse().unwrap()
            };
            boxes.push((attr("x"), attr("y"), attr("width"), attr("height")));
        }
        assert!(boxes.len() >= 5, "expected a box per node, got {boxes:?}");
        for (index, first) in boxes.iter().enumerate() {
            for second in boxes.iter().skip(index + 1) {
                if first.0 == second.0 {
                    let first_bottom = first.1 + first.3;
                    let second_bottom = second.1 + second.3;
                    assert!(
                        first_bottom <= second.1 || second_bottom <= first.1,
                        "overlapping boxes {first:?} and {second:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn slides_markdown_and_pptx_package_are_valid_and_linked() {
        let scope = Scope {
            vault_id: "v".into(),
            root: std::env::temp_dir(),
            generation: "g".into(),
        };
        let a = artifact(
            "slides",
            "Photosynthesis <Deck> & \"Quotes\"",
            json!({
                "title": "Photosynthesis <Deck> & \"Quotes\"",
                "slides": [
                    {
                        "title": "Intro & <Start>",
                        "bullets": ["Light <energy> & \"water\" conversion", "Chloroplast 'structure'"],
                        "notes": "First line of notes & <more>\nSecond line",
                        "sourceIds": []
                    },
                    {
                        "title": "Calvin Cycle",
                        "bullets": ["ATP & NADPH", "Carbon fixation"],
                        "notes": "Final notes",
                        "sourceIds": []
                    }
                ]
            }),
        );
        let md = String::from_utf8(render_artifact_export(&scope, &a, "md").unwrap()).unwrap();
        assert!(md.starts_with("# Photosynthesis <Deck> & \"Quotes\""));
        assert!(md.contains("## Slide 1: Intro & <Start>"));
        assert!(md.contains("- Light <energy> & \"water\" conversion"));
        assert!(md.contains("> **Speaker notes:** First line of notes & <more>\n> Second line"));
        assert!(md.contains("\n\n---\n\n## Slide 2: Calvin Cycle"));
        assert!(md.contains("> **Speaker notes:** Final notes"));

        let bytes = render_artifact_export(&scope, &a, "pptx").unwrap();
        let entries = unzip(&bytes);
        for name in [
            "[Content_Types].xml",
            "_rels/.rels",
            "docProps/core.xml",
            "docProps/app.xml",
            "ppt/presentation.xml",
            "ppt/_rels/presentation.xml.rels",
            "ppt/theme/theme1.xml",
            "ppt/slideMasters/slideMaster1.xml",
            "ppt/slideMasters/_rels/slideMaster1.xml.rels",
            "ppt/slideLayouts/slideLayout1.xml",
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
            "ppt/slides/slide1.xml",
            "ppt/slides/slide2.xml",
            "ppt/slides/_rels/slide1.xml.rels",
            "ppt/slides/_rels/slide2.xml.rels",
            "ppt/notesMasters/notesMaster1.xml",
            "ppt/notesMasters/_rels/notesMaster1.xml.rels",
            "ppt/notesSlides/notesSlide1.xml",
            "ppt/notesSlides/notesSlide2.xml",
            "ppt/notesSlides/_rels/notesSlide1.xml.rels",
            "ppt/notesSlides/_rels/notesSlide2.xml.rels",
        ] {
            let content = entries
                .get(name)
                .unwrap_or_else(|| panic!("missing pptx part {name}"));
            let text = std::str::from_utf8(content).expect("UTF-8 XML part");
            assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\""), "{name}");
            assert_well_formed_xml(text);
        }
        let part = |name: &str| -> String {
            String::from_utf8(entries.get(name).unwrap().clone()).unwrap()
        };
        let presentation = part("ppt/presentation.xml");
        assert!(presentation.contains("cx=\"12192000\" cy=\"6858000\""));
        assert!(presentation.contains("<p:sldId id=\"256\" r:id=\"rId2\"/>"));
        assert!(presentation.contains("<p:sldId id=\"257\" r:id=\"rId3\"/>"));
        assert!(presentation.contains("<p:notesMasterId r:id=\"rId4\"/>"));
        let presentation_rels = part("ppt/_rels/presentation.xml.rels");
        assert!(presentation_rels.contains("Target=\"slideMasters/slideMaster1.xml\""));
        assert!(presentation_rels.contains("Target=\"slides/slide1.xml\""));
        assert!(presentation_rels.contains("Target=\"slides/slide2.xml\""));
        assert!(presentation_rels.contains("Target=\"notesMasters/notesMaster1.xml\""));
        assert!(presentation_rels.contains("Target=\"theme/theme1.xml\""));
        let slide1 = part("ppt/slides/slide1.xml");
        assert!(slide1.contains("Intro &amp; &lt;Start&gt;"));
        assert!(slide1.contains("Light &lt;energy&gt; &amp; &quot;water&quot; conversion"));
        assert!(slide1.contains("Chloroplast &apos;structure&apos;"));
        assert!(slide1.contains("<a:buChar char=\"•\"/>"));
        assert!(!slide1.contains("<Start>"));
        let slide2 = part("ppt/slides/slide2.xml");
        assert!(slide2.contains("Calvin Cycle"));
        assert!(slide2.contains("ATP &amp; NADPH"));
        let slide1_rels = part("ppt/slides/_rels/slide1.xml.rels");
        assert!(slide1_rels.contains("Target=\"../notesSlides/notesSlide1.xml\""));
        assert!(slide1_rels.contains("Target=\"../slideLayouts/slideLayout1.xml\""));
        let notes1 = part("ppt/notesSlides/notesSlide1.xml");
        assert!(notes1.contains("First line of notes &amp; &lt;more&gt;"));
        assert!(notes1.contains("Second line"));
        let notes1_rels = part("ppt/notesSlides/_rels/notesSlide1.xml.rels");
        assert!(notes1_rels.contains("Target=\"../notesMasters/notesMaster1.xml\""));
        assert!(notes1_rels.contains("Target=\"../slides/slide1.xml\""));
        let notes2 = part("ppt/notesSlides/notesSlide2.xml");
        assert!(notes2.contains("Final notes"));
        let notes2_rels = part("ppt/notesSlides/_rels/notesSlide2.xml.rels");
        assert!(notes2_rels.contains("Target=\"../slides/slide2.xml\""));
        let content_types = part("[Content_Types].xml");
        assert!(content_types.contains("/ppt/slides/slide2.xml"));
        assert!(content_types.contains("/ppt/notesSlides/notesSlide2.xml"));
        let app = part("docProps/app.xml");
        assert!(app.contains("<Slides>2</Slides><Notes>2</Notes>"));
    }

    #[test]
    fn podcast_markdown_and_mp3_export_use_saved_audio() {
        let dir = tempfile::tempdir().unwrap();
        let scope = Scope {
            vault_id: "v".into(),
            root: dir.path().to_path_buf(),
            generation: "g".into(),
        };
        let a = artifact(
            "podcast",
            "Cell Audio",
            json!({
                "title": "Cell Audio",
                "speakers": [
                    {"id": "host", "name": "Alex Host", "role": "host"},
                    {"id": "guest", "name": "Maya Co-Host", "role": "guest"}
                ],
                "segments": [
                    {"speakerId": "host", "text": "Welcome & <start>", "pauseMs": 200},
                    {"speakerId": "guest", "text": "Thanks for having me."}
                ],
                "transcript": "Alex Host: Welcome & <start>\nMaya Co-Host: Thanks for having me."
            }),
        );
        let md = String::from_utf8(render_artifact_export(&scope, &a, "md").unwrap()).unwrap();
        assert!(md.starts_with("# Cell Audio"));
        assert!(md.contains("**Alex Host:** Welcome & <start>"));
        assert!(md.contains("**Maya Co-Host:** Thanks for having me."));
        assert!(render_artifact_export(&scope, &a, "mp3")
            .unwrap_err()
            .contains("Generate and save the podcast audio first"));
        let media = dir.path().join(".prism/study/media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join(format!("{}.mp3", a.id)), b"ID3fake-audio").unwrap();
        assert_eq!(
            render_artifact_export(&scope, &a, "mp3").unwrap(),
            b"ID3fake-audio"
        );
    }

    #[test]
    fn unsupported_formats_and_malformed_bodies_are_rejected() {
        let scope = Scope {
            vault_id: "v".into(),
            root: std::env::temp_dir(),
            generation: "g".into(),
        };
        let quiz = artifact(
            "quiz",
            "Quiz",
            json!({"title": "Quiz", "questions": [{"question": "Q", "options": ["A", "B"], "answer": 0, "explanation": "E"}]}),
        );
        let err = render_artifact_export(&scope, &quiz, "svg").unwrap_err();
        assert!(err.contains("Unsupported export format"), "{err}");
        let malformed = artifact("table", "Broken", json!({}));
        let err = render_artifact_export(&scope, &malformed, "md").unwrap_err();
        assert!(err.contains("Invalid table artifact"), "{err}");
        let unknown = artifact("mystery", "Mystery", json!({"title": "Mystery"}));
        let err = render_artifact_export(&scope, &unknown, "md").unwrap_err();
        assert!(err.contains("Unsupported export format"), "{err}");
    }

    #[test]
    fn sanitize_export_stem_filters_windows_unsafe_and_reserved_names() {
        assert_eq!(sanitize_export_stem("CON"), "_CON");
        assert_eq!(sanitize_export_stem("con.notes"), "_con.notes");
        assert_eq!(sanitize_export_stem("PRN"), "_PRN");
        assert_eq!(sanitize_export_stem("COM1"), "_COM1");
        assert_eq!(sanitize_export_stem("lpt9.txt"), "_lpt9.txt");
        assert_eq!(sanitize_export_stem("COM0"), "COM0");
        assert_eq!(sanitize_export_stem("CONSOLE"), "CONSOLE");
        assert_eq!(
            sanitize_export_stem("a<b>c:d\"e/f\\g|h?i*j\u{1}k"),
            "abcdefghijk"
        );
        assert_eq!(sanitize_export_stem("  name. . "), "name");
        assert_eq!(sanitize_export_stem(""), "Study Material");
        assert_eq!(sanitize_export_stem("<>:\"/\\|?*"), "Study Material");
        assert_eq!(sanitize_export_stem(&"x".repeat(150)).chars().count(), 100);
    }

    #[test]
    fn save_as_note_succeeds_when_the_database_turns_busy_after_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let canonical = std::fs::canonicalize(dir.path()).unwrap();
        let root = PathBuf::from(crate::path_util::path_id(&canonical));
        let index = crate::db::Database::open(dir.path().join("index.db")).unwrap();
        let vault_id = knowledge::vault(&index.conn, &root).unwrap();
        let scope = Scope {
            vault_id,
            root,
            generation: "test-gen".into(),
        };
        let library = db(&scope).unwrap();
        library
            .execute(
                "INSERT INTO collections(id,title,sources) VALUES('col-1','Cells','[]')",
                [],
            )
            .unwrap();
        let body = json!({"title":"Cells","cards":[{"front":"a","back":"b","sourceIds":[]}]});
        let artifact =
            artifacts::insert(&library, "col-1", "flashcards", body, "snap-1", None).unwrap();
        index
            .conn
            .busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        let other = crate::db::Database::open(dir.path().join("index.db"))
            .unwrap()
            .conn;
        let _lock = crate::knowledge::late_index::tests::lock_when(
            other,
            &index.conn,
            "UPDATE knowledge_operations SET payload",
        );
        let (relative, _) =
            save_artifact_note(&scope, &library, &index.conn, &artifact.id, None).unwrap();
        assert!(scope.root.join(relative).is_file());
    }

    #[test]
    fn save_as_note_uses_collisions_explicit_folders_and_fts_indexing() {
        let dir = tempfile::tempdir().unwrap();
        let vault_dir = dir.path().join("vault");
        std::fs::create_dir_all(&vault_dir).unwrap();
        let canonical = std::fs::canonicalize(&vault_dir).unwrap();
        let root = PathBuf::from(crate::path_util::path_id(&canonical));
        let index = crate::db::Database::open(dir.path().join("index.db")).unwrap();
        let vault_id = knowledge::vault(&index.conn, &root).unwrap();
        let scope = Scope {
            vault_id,
            root,
            generation: "test-gen".into(),
        };
        let library = db(&scope).unwrap();
        library
            .execute(
                "INSERT INTO collections(id,title,sources) VALUES('col-1','Cell Biology','[]')",
                [],
            )
            .unwrap();
        let artifact = artifacts::insert(
            &library,
            "col-1",
            "flashcards",
            json!({
                "title": "Cells",
                "cards": [
                    {"front": "Photosynthesis converts light energy", "back": "Chloroplast", "sourceIds": []},
                    {"front": "Mitochondria produces ATP", "back": "Cellular respiration", "sourceIds": []}
                ]
            }),
            "snap-1",
            None,
        )
        .unwrap();

        let (relative1, op1) =
            save_artifact_note(&scope, &library, &index.conn, &artifact.id, None).unwrap();
        assert_eq!(relative1, "Notebook/Cell Biology/Cells.md");
        let abs1 = scope.root.join("Notebook").join("Cell Biology").join("Cells.md");
        let content = std::fs::read_to_string(&abs1).unwrap();
        assert!(content.starts_with("# Cells"));
        assert!(content.contains("### Card 1"));
        assert!(content.contains("**Front:** Photosynthesis converts light energy"));
        let identity = crate::path_util::path_id(&abs1);
        let (note_id, title, deleted): (String, String, i64) = index
            .conn
            .query_row(
                "SELECT id,title,deleted FROM knowledge_notes WHERE vault_id=?1 AND path=?2",
                params![scope.vault_id, identity],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(title, "Cells");
        assert_eq!(deleted, 0);
        let fts_hits: i64 = index
            .conn
            .query_row(
                "SELECT count(*) FROM knowledge_fts WHERE note_id=?1 AND knowledge_fts MATCH 'photosynth*'",
                [&note_id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(fts_hits >= 1, "new note must be immediately searchable in FTS5");
        let meta: i64 = index
            .conn
            .query_row(
                "SELECT count(*) FROM knowledge_note_meta WHERE note_id=?1",
                [&note_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(meta, 1);
        let state: String = index
            .conn
            .query_row(
                "SELECT state FROM knowledge_operations WHERE id=?1",
                [&op1],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state, "applied");

        let (relative2, op2) =
            save_artifact_note(&scope, &library, &index.conn, &artifact.id, None).unwrap();
        assert_eq!(relative2, "Notebook/Cell Biology/Cells (2).md");
        let (relative3, _) =
            save_artifact_note(&scope, &library, &index.conn, &artifact.id, None).unwrap();
        assert_eq!(relative3, "Notebook/Cell Biology/Cells (3).md");
        assert!(scope
            .root
            .join("Notebook")
            .join("Cell Biology")
            .join("Cells (2).md")
            .is_file());
        assert_eq!(
            index
                .conn
                .query_row(
                    "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1 AND deleted=0",
                    [&scope.vault_id],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            3
        );
        // Undo removes the created note and its indexed row.
        operations::undo(&index.conn, &scope, &op2).unwrap();
        assert!(!scope
            .root
            .join("Notebook")
            .join("Cell Biology")
            .join("Cells (2).md")
            .exists());
        assert_eq!(
            index
                .conn
                .query_row(
                    "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1 AND deleted=0",
                    [&scope.vault_id],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            2
        );

        // Explicit nested folder is created as needed; filename is sanitized.
        let (relative4, _) = save_artifact_note(
            &scope,
            &library,
            &index.conn,
            &artifact.id,
            Some("Notebook/Biology 101"),
        )
        .unwrap();
        assert_eq!(relative4, "Notebook/Biology 101/Cells.md");
        assert!(scope
            .root
            .join("Notebook")
            .join("Biology 101")
            .join("Cells.md")
            .is_file());

        for folder in [
            "../escape",
            "/absolute",
            r"C:\Vault\Notes",
            r"\\server\share",
            "a/../../b",
        ] {
            assert!(
                save_artifact_note(&scope, &library, &index.conn, &artifact.id, Some(folder))
                    .is_err(),
                "folder must be rejected: {folder}"
            );
        }
        let too_deep = vec!["a"; crate::path_util::MAX_NOTE_FOLDER_DEPTH + 1].join("/");
        assert!(
            save_artifact_note(
                &scope,
                &library,
                &index.conn,
                &artifact.id,
                Some(&too_deep)
            )
            .is_err(),
            "folder deeper than 32 levels must be rejected"
        );
        assert!(!dir.path().join("escape").exists());

        // Reserved device-name titles are prefixed in file output.
        library
            .execute(
                "INSERT INTO collections(id,title,sources) VALUES('col-2','CON','[]')",
                [],
            )
            .unwrap();
        let reserved = artifacts::insert(
            &library,
            "col-2",
            "flashcards",
            json!({"title": "AUX", "cards": [{"front": "F", "back": "B", "sourceIds": []}]}),
            "snap-2",
            None,
        )
        .unwrap();
        let (relative5, _) =
            save_artifact_note(&scope, &library, &index.conn, &reserved.id, None).unwrap();
        assert_eq!(relative5, "Notebook/_CON/_AUX.md");
    }
}
