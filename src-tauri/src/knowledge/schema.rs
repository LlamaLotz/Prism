//! Additive runtime schema. Legacy tables remain readable by existing clients.
use rusqlite::Connection;
use std::sync::Mutex;
static MIGRATION: Mutex<()> = Mutex::new(());

pub fn migrate(conn: &Connection) -> Result<(), String> {
    let _guard = MIGRATION.lock().map_err(|_| "Migration lock unavailable")?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if version > 7 {
        return Err("This database was created by a newer Prism version".into());
    }
    if version == 7 {
        return Ok(());
    }
    // SQLite backup includes committed WAL pages; copying just the main file does not.
    if let Some(path) = conn.path().filter(|p| !p.is_empty() && *p != ":memory:") {
        let backup = format!("{path}.before-runtime-{}.db", uuid::Uuid::new_v4());
        conn.backup(rusqlite::DatabaseName::Main, &backup, None)
            .map_err(|e| format!("Cannot back up index: {e}"))?;
    }
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    if version == 0 {
        tx.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
    }
    if version < 2 {
        tx.execute_batch(JOURNAL).map_err(|e| e.to_string())?;
    }
    if version < 3 { tx.execute_batch(DOCUMENTS).map_err(|e| e.to_string())?; }
    if version < 5 {
        tx.execute_batch(META_FTS).map_err(|e| e.to_string())?;
        super::backfill_meta_fts(&tx)?;
    }
    if version < 6 {
        tx.execute_batch(SCALE_V6).map_err(|e| e.to_string())?;
    }
    if version < 7 {
        tx.execute_batch(PINS_V7).map_err(|e| e.to_string())?;
    }
    tx.execute_batch("PRAGMA user_version = 7")
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

/// v6 scale groundwork: per-file stat columns for incremental reconciliation,
/// a reverse index for the explicit-link graph, and small key/value state for
/// indexer checkpoints (dictionary signature, last scan, etc.).
const SCALE_V6: &str = r#"
ALTER TABLE knowledge_notes ADD COLUMN mtime_ns INTEGER NOT NULL DEFAULT 0;
ALTER TABLE knowledge_notes ADD COLUMN size_bytes INTEGER NOT NULL DEFAULT 0;
CREATE INDEX IF NOT EXISTS knowledge_edges_target ON knowledge_edges(target_ref);
CREATE INDEX IF NOT EXISTS knowledge_notes_title ON knowledge_notes(vault_id, deleted, title COLLATE NOCASE, id);
CREATE INDEX IF NOT EXISTS knowledge_notes_updated ON knowledge_notes(vault_id, deleted, mtime_ns DESC, id);
CREATE TABLE IF NOT EXISTS knowledge_index_state(
 vault_id TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
 PRIMARY KEY(vault_id,key));
CREATE TABLE IF NOT EXISTS knowledge_folders(
 vault_id TEXT NOT NULL, path TEXT NOT NULL, parent TEXT NOT NULL DEFAULT '',
 name TEXT NOT NULL, note_count INTEGER NOT NULL DEFAULT 0,
 child_count INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(vault_id, path));
CREATE INDEX IF NOT EXISTS knowledge_folders_parent ON knowledge_folders(vault_id, parent);
"#;

/// v7: pinned notes/folders shown at the top of the sidebar.
const PINS_V7: &str = r#"
CREATE TABLE IF NOT EXISTS knowledge_pins(
 vault_id TEXT NOT NULL,
 kind TEXT NOT NULL,
 path TEXT NOT NULL,
 position INTEGER NOT NULL DEFAULT 0,
 created_at INTEGER NOT NULL DEFAULT (unixepoch()),
 PRIMARY KEY (vault_id, kind, path));
CREATE INDEX IF NOT EXISTS knowledge_pins_order
 ON knowledge_pins(vault_id, position DESC, path);
"#;

/// Tracks the synthetic `__meta__` FTS row per note so alias/tag/folder/anchor
/// changes can replace it without scanning the whole FTS index.
const META_FTS: &str = r#"
CREATE TABLE IF NOT EXISTS knowledge_note_meta(note_id TEXT PRIMARY KEY, fts_rowid INTEGER NOT NULL);
"#;

const DOCUMENTS: &str = r#"
CREATE TABLE knowledge_documents(id TEXT NOT NULL, vault_id TEXT NOT NULL, locator TEXT NOT NULL, PRIMARY KEY(vault_id,id));
CREATE TABLE document_revisions(revision TEXT NOT NULL, vault_id TEXT NOT NULL, document_id TEXT NOT NULL, source_hash TEXT NOT NULL, settings TEXT NOT NULL, runtime TEXT NOT NULL, artifact TEXT NOT NULL, artifact_hash TEXT NOT NULL, bytes INTEGER NOT NULL, pinned INTEGER NOT NULL DEFAULT 0, last_used INTEGER NOT NULL DEFAULT(unixepoch()), PRIMARY KEY(vault_id,revision));
CREATE TABLE document_imports(id TEXT PRIMARY KEY,vault_id TEXT NOT NULL,job_id TEXT,state TEXT NOT NULL,payload TEXT NOT NULL,created_at INTEGER NOT NULL DEFAULT(unixepoch()));
CREATE INDEX document_imports_vault ON document_imports(vault_id,state);
CREATE TABLE document_outputs(vault_id TEXT NOT NULL,document_id TEXT NOT NULL,output_key TEXT NOT NULL,note_id TEXT NOT NULL,path TEXT NOT NULL,revision TEXT NOT NULL,fingerprint TEXT NOT NULL,physical_id TEXT NOT NULL,PRIMARY KEY(vault_id,document_id,output_key));
CREATE TABLE document_block_sources(block_id TEXT PRIMARY KEY,document_id TEXT NOT NULL,revision TEXT NOT NULL,document_block_id TEXT NOT NULL,content_hash TEXT NOT NULL,location TEXT);
CREATE TABLE document_import_batches(id TEXT PRIMARY KEY,vault_id TEXT NOT NULL,state TEXT NOT NULL,payload TEXT NOT NULL,error TEXT,created_at INTEGER NOT NULL DEFAULT(unixepoch()));
"#;

const JOURNAL: &str = "CREATE TABLE knowledge_operations(id TEXT PRIMARY KEY, vault_id TEXT NOT NULL, tool TEXT NOT NULL, state TEXT NOT NULL, payload TEXT NOT NULL, error TEXT, created_at INTEGER NOT NULL DEFAULT (unixepoch())); CREATE INDEX knowledge_operations_vault ON knowledge_operations(vault_id,created_at);";

const SCHEMA: &str = r#"
CREATE TABLE knowledge_vaults(id TEXT PRIMARY KEY, root TEXT NOT NULL UNIQUE, revision INTEGER NOT NULL DEFAULT 0);
CREATE TABLE knowledge_notes(
 id TEXT PRIMARY KEY, vault_id TEXT NOT NULL REFERENCES knowledge_vaults(id),
 path TEXT NOT NULL UNIQUE, title TEXT NOT NULL, hash TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1,
 deleted INTEGER NOT NULL DEFAULT 0, empty_fts_rowid INTEGER, updated_at INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE INDEX knowledge_notes_vault ON knowledge_notes(vault_id, deleted, path);
CREATE TABLE knowledge_blocks(
 id TEXT PRIMARY KEY, note_id TEXT NOT NULL REFERENCES knowledge_notes(id), anchor TEXT,
 text TEXT NOT NULL, kind TEXT NOT NULL, heading_path TEXT NOT NULL, hash TEXT NOT NULL,
 ordinal INTEGER NOT NULL, start_line INTEGER NOT NULL, end_line INTEGER NOT NULL,
 source_id TEXT, source_page INTEGER, source_bbox TEXT, fts_rowid INTEGER, deleted INTEGER NOT NULL DEFAULT 0,
 updated_at INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE INDEX knowledge_blocks_note ON knowledge_blocks(note_id, deleted, ordinal);
CREATE VIRTUAL TABLE knowledge_fts USING fts5(block_id UNINDEXED, note_id UNINDEXED, title, text, tokenize='unicode61');
CREATE TABLE knowledge_edges(source TEXT NOT NULL, source_block TEXT NOT NULL, target_ref TEXT NOT NULL, target_anchor TEXT, start_line INTEGER NOT NULL, PRIMARY KEY(source_block,target_ref,target_anchor));
CREATE INDEX knowledge_edges_source ON knowledge_edges(source);
CREATE TABLE knowledge_embedding_provenance(path TEXT NOT NULL, kind TEXT NOT NULL, hash TEXT NOT NULL, model TEXT NOT NULL, PRIMARY KEY(path,kind));
CREATE TABLE knowledge_chunk_blocks(
 note_id TEXT NOT NULL, chunk_id TEXT NOT NULL, block_id TEXT NOT NULL REFERENCES knowledge_blocks(id),
 input_hash TEXT NOT NULL, model TEXT NOT NULL, PRIMARY KEY(note_id,chunk_id,block_id));
CREATE TABLE knowledge_jobs(
 id TEXT PRIMARY KEY, vault_id TEXT NOT NULL, kind TEXT NOT NULL, dedup TEXT NOT NULL,
 priority INTEGER NOT NULL, state TEXT NOT NULL, progress REAL NOT NULL DEFAULT 0,
 payload TEXT NOT NULL, dependencies TEXT NOT NULL DEFAULT '[]',
 cpu_budget INTEGER NOT NULL DEFAULT 1, gpu_budget INTEGER NOT NULL DEFAULT 0,
 memory_estimate INTEGER NOT NULL DEFAULT 0, error TEXT, created_at INTEGER NOT NULL DEFAULT (unixepoch()),
 updated_at INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE UNIQUE INDEX knowledge_jobs_active ON knowledge_jobs(vault_id,dedup) WHERE state IN ('queued','running','waiting_for_approval');
CREATE TABLE knowledge_events(sequence INTEGER PRIMARY KEY AUTOINCREMENT, vault_id TEXT NOT NULL, kind TEXT NOT NULL, entity_id TEXT NOT NULL, created_at INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE INDEX knowledge_events_vault ON knowledge_events(vault_id,sequence);
"#;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration_is_additive_and_repeatable() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE history(value TEXT); INSERT INTO history VALUES ('keep')")
            .unwrap();
        migrate(&c).unwrap();
        migrate(&c).unwrap();
        assert_eq!(
            c.query_row("SELECT value FROM history", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "keep"
        );
        assert!(c
            .execute(
                "INSERT INTO knowledge_fts VALUES ('b','n','Title','unopened content')",
                []
            )
            .is_ok());
    }
    #[test]
    fn v6_upgrade_adds_scale_columns_index_and_state_tables() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        c.execute_batch(DOCUMENTS).unwrap();
        c.execute_batch(META_FTS).unwrap();
        c.execute_batch(JOURNAL).unwrap();
        c.execute_batch(
            "INSERT INTO knowledge_vaults(id,root) VALUES ('v','/vault');
             INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES ('n','v','/vault/A.md','A','h');
             PRAGMA user_version=5;",
        )
        .unwrap();
        migrate(&c).unwrap();
        // Existing rows survive with zero-initialized stat columns (0 => the
        // next scan treats them as needing a metadata refresh).
        let (mtime, size): (i64, i64) = c
            .query_row(
                "SELECT mtime_ns,size_bytes FROM knowledge_notes WHERE id='n'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((mtime, size), (0, 0));
        // The reverse edge index exists for backlink lookups.
        let index_count: i64 = c
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='index' AND name='knowledge_edges_target'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(index_count, 1);
        c.execute(
            "INSERT INTO knowledge_index_state(vault_id,key,value) VALUES ('v','dict','h')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO knowledge_folders(vault_id,path,parent,name,note_count,child_count) VALUES ('v','A','','A',0,0)",
            [],
        )
        .unwrap();
        let title_index: i64 = c
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='index' AND name IN ('knowledge_notes_title','knowledge_notes_updated','knowledge_folders_parent')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(title_index, 3);
        migrate(&c).unwrap();
        c.execute(
            "INSERT INTO knowledge_pins(vault_id,kind,path,position) VALUES ('v','note','/vault/A.md',1)",
            [],
        )
        .unwrap();
        assert_eq!(
            c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            7
        );
    }

    #[test]
    fn v5_upgrade_backfills_meta_fts_rows_once() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        c.execute_batch(DOCUMENTS).unwrap();
        c.execute_batch(
            "CREATE TABLE aliases(note_id TEXT, alias TEXT);
             CREATE TABLE tags(note_id TEXT, tag_name TEXT);
             INSERT INTO knowledge_vaults(id,root) VALUES ('v','/vault');
             INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES ('n1','v','/vault/Biology/Cell.md','Cell','h');
             INSERT INTO aliases VALUES ('/vault/Biology/Cell.md','Plasma Membrane');
             INSERT INTO tags VALUES ('/vault/Biology/Cell.md','@cytology');
             INSERT INTO knowledge_blocks(id,note_id,text,kind,heading_path,hash,ordinal,start_line,end_line,anchor)
               VALUES ('b1','n1','ATP fuel','paragraph','[\"Cell\"]','h',0,1,1,'energy');
             PRAGMA user_version=4;",
        )
        .unwrap();
        migrate(&c).unwrap();
        let (block_id, title, text): (String, String, String) = c
            .query_row(
                "SELECT f.block_id,f.title,f.text FROM knowledge_fts f JOIN knowledge_note_meta m ON m.fts_rowid=f.rowid WHERE m.note_id='n1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(block_id, "__meta__");
        assert_eq!(title, "Cell");
        assert!(text.contains("Plasma Membrane"), "{text}");
        assert!(text.contains("cytology"), "{text}");
        assert!(text.contains("Biology"), "{text}");
        assert!(text.contains("^energy"), "{text}");
        // Re-running the migration (or an upgrade) must not duplicate rows:
        // one rebuilt block FTS row plus one synthetic metadata row.
        migrate(&c).unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_fts", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_note_meta", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
    #[test]
    fn failed_schema_rolls_back() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE knowledge_blocks(id TEXT)")
            .unwrap();
        assert!(migrate(&c).is_err());
        assert_eq!(
            c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert!(c.prepare("SELECT * FROM knowledge_vaults").is_err());
    }
}

#[cfg(test)]
mod backup_tests {
    use super::*;
    #[test]
    fn upgrade_v1_and_failed_upgrade_preserve_original_database_and_markdown() {
        for fail in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("index.db");
            let note = dir.path().join("note.md");
            std::fs::write(&note, "# Original 🦀").unwrap();
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch("PRAGMA user_version=1; CREATE TABLE history(value TEXT); INSERT INTO history VALUES('keep');").unwrap();
            if fail {
                c.execute_batch("CREATE INDEX knowledge_operations_vault ON history(value)")
                    .unwrap();
            }
            assert_eq!(migrate(&c).is_err(), fail);
            assert_eq!(
                c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                if fail { 1 } else { 7 }
            );
            assert_eq!(
                c.query_row("SELECT value FROM history", [], |r| r.get::<_, String>(0))
                    .unwrap(),
                "keep"
            );
            if fail {
                assert!(c.prepare("SELECT * FROM knowledge_operations").is_err());
            } else {
                migrate(&c).unwrap();
            }
            assert_eq!(std::fs::read_to_string(&note).unwrap(), "# Original 🦀");
            let backups: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().contains("before-runtime"))
                .collect();
            assert_eq!(backups.len(), 1);
            let backup = Connection::open(backups[0].path()).unwrap();
            assert_eq!(
                backup
                    .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                1
            );
            assert_eq!(
                backup
                    .query_row("SELECT value FROM history", [], |r| r.get::<_, String>(0))
                    .unwrap(),
                "keep"
            );
        }
    }
    #[test]
    fn document_upgrade_v2_backups_and_rolls_back_without_touching_notes() {
        for fail in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("index.db");
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch(JOURNAL).unwrap();
            c.execute_batch("PRAGMA user_version=2; CREATE TABLE history(value TEXT); INSERT INTO history VALUES('preserve');").unwrap();
            let note = dir.path().join("Original.md");
            std::fs::write(&note, "Unchanged 日本").unwrap();
            if fail {
                c.execute_batch("CREATE INDEX document_imports_vault ON history(value)")
                    .unwrap();
            }
            assert_eq!(migrate(&c).is_err(), fail);
            assert_eq!(
                c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                if fail { 2 } else { 7 }
            );
            if fail {
                assert!(c.prepare("SELECT * FROM knowledge_documents").is_err());
            } else {
                migrate(&c).unwrap();
            }
            assert_eq!(std::fs::read_to_string(note).unwrap(), "Unchanged 日本");
            let backups = std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().contains("before-runtime"))
                .collect::<Vec<_>>();
            assert_eq!(backups.len(), 1);
            let backup = Connection::open(backups[0].path()).unwrap();
            assert_eq!(
                backup
                    .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                2
            );
            assert_eq!(
                backup
                    .query_row("SELECT value FROM history", [], |r| r.get::<_, String>(0))
                    .unwrap(),
                "preserve"
            );
        }
    }
    #[test]
    fn backup_contains_committed_wal_and_original_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.db");
        let c = Connection::open(&path).unwrap();
        c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE history(value TEXT); INSERT INTO history VALUES ('precious history');").unwrap();
        migrate(&c).unwrap();
        let backup = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.to_string_lossy().contains("before-runtime"))
            .unwrap();
        let b = Connection::open(backup).unwrap();
        assert_eq!(
            b.query_row("SELECT value FROM history", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "precious history"
        );
        assert_eq!(
            b.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
