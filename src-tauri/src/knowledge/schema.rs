//! Additive runtime schema. Legacy tables remain readable by existing clients.
use rusqlite::Connection;
use std::sync::Mutex;
static MIGRATION: Mutex<()> = Mutex::new(());

pub fn migrate(conn: &Connection) -> Result<(), String> {
    let _guard = MIGRATION.lock().map_err(|_| "Migration lock unavailable")?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if version > 5 {
        return Err("This database was created by a newer Prism version".into());
    }
    if version == 5 {
        // Additive scale migration is idempotent and runs on already-v5
        // databases once so older v5 files gain the stat/tree columns.
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        ensure_knowledge_columns(&tx)?;
        tx.execute_batch(SCALE_SCHEMA).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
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
    ensure_knowledge_columns(&tx)?;
    tx.execute_batch(SCALE_SCHEMA).map_err(|e| e.to_string())?;
    tx.execute_batch("PRAGMA user_version = 5")
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

fn ensure_column(conn: &Connection, table: &str, column: &str, definition: &str) -> Result<(), String> {
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
            rusqlite::params![table, column],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !exists {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn ensure_knowledge_columns(conn: &Connection) -> Result<(), String> {
    ensure_column(conn, "knowledge_notes", "mtime_ns", "INTEGER")?;
    ensure_column(conn, "knowledge_notes", "size_bytes", "INTEGER")?;
    ensure_column(conn, "knowledge_notes", "parent_rel", "TEXT")?;
    ensure_column(conn, "knowledge_vaults", "tags_reconciled_v1", "INTEGER NOT NULL DEFAULT 0")?;
    Ok(())
}

/// Indexes on pre-existing tables that are safe to create immediately only for
/// small vaults. Large vaults get them from a background maintenance task.
pub(crate) const DEFERRED_INDEXES: &[(&str, &str)] = &[
    (
        "idx_knowledge_notes_vault_hash",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_notes_vault_hash ON knowledge_notes(vault_id, hash)",
    ),
    (
        "idx_knowledge_edges_target",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_edges_target ON knowledge_edges(target_ref COLLATE NOCASE)",
    ),
    (
        "idx_knowledge_chunk_blocks_block",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_chunk_blocks_block ON knowledge_chunk_blocks(block_id)",
    ),
    (
        "idx_links_target",
        "CREATE INDEX IF NOT EXISTS idx_links_target ON links(target)",
    ),
    (
        "idx_tags_name_nocase",
        "CREATE INDEX IF NOT EXISTS idx_tags_name_nocase ON tags(tag_name COLLATE NOCASE, note_id)",
    ),
];

/// Creates `DEFERRED_INDEXES` right away when `knowledge_notes` holds at most
/// 20,000 rows. Larger databases defer index creation to a background builder.
pub(crate) fn create_deferred_indexes_if_small(conn: &Connection) -> Result<(), String> {
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM knowledge_notes", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if rows > 20_000 {
        return Ok(());
    }
    for (_, sql) in DEFERRED_INDEXES {
        conn.execute_batch(sql).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Additive scale tables/columns/indexes (idempotent).
const SCALE_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS vault_folders (
 vault_root TEXT NOT NULL, rel_path TEXT NOT NULL, parent_rel TEXT NOT NULL, name TEXT NOT NULL,
 direct_folder_count INTEGER NOT NULL DEFAULT 0, direct_note_count INTEGER NOT NULL DEFAULT 0,
 PRIMARY KEY(vault_root, rel_path));
CREATE INDEX IF NOT EXISTS idx_vault_folders_parent ON vault_folders(vault_root, parent_rel, name COLLATE NOCASE);
CREATE TABLE IF NOT EXISTS vault_relocations (
 id TEXT PRIMARY KEY, vault_root TEXT NOT NULL, kind TEXT NOT NULL, old_rel TEXT NOT NULL,
 new_rel TEXT NOT NULL, state TEXT NOT NULL, fs_done INTEGER NOT NULL DEFAULT 0,
 total_items INTEGER NOT NULL DEFAULT 1, moved_items INTEGER NOT NULL DEFAULT 0, error TEXT,
 created_at INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE INDEX IF NOT EXISTS idx_vault_relocations_vault ON vault_relocations(vault_root, state);
CREATE TABLE IF NOT EXISTS resolved_graph_edges (
 source TEXT NOT NULL, target TEXT NOT NULL, PRIMARY KEY(source, target));
CREATE INDEX IF NOT EXISTS idx_resolved_graph_edges_target ON resolved_graph_edges(target);
CREATE INDEX IF NOT EXISTS idx_knowledge_notes_parent_rel ON knowledge_notes(vault_id, deleted, parent_rel, title COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_knowledge_notes_title_nocase ON knowledge_notes(title COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_knowledge_notes_vault_title_nocase ON knowledge_notes(vault_id, deleted, title COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_knowledge_notes_path_nocase ON knowledge_notes(vault_id, deleted, path COLLATE NOCASE);
CREATE TABLE IF NOT EXISTS knowledge_edge_targets (
 source_block TEXT NOT NULL, target_ref TEXT NOT NULL, source TEXT NOT NULL, target_key TEXT NOT NULL,
 PRIMARY KEY(source_block, target_ref));
CREATE INDEX IF NOT EXISTS idx_knowledge_edge_targets_key ON knowledge_edge_targets(target_key, source);
CREATE TABLE IF NOT EXISTS graph_node_degree (
 vault_id TEXT NOT NULL, note_id TEXT NOT NULL, degree INTEGER NOT NULL DEFAULT 0,
 PRIMARY KEY(vault_id, note_id));
CREATE INDEX IF NOT EXISTS idx_graph_node_degree_vault ON graph_node_degree(vault_id, degree DESC);
CREATE TABLE IF NOT EXISTS block_vectors_i8 (
 note_id TEXT NOT NULL, block_id TEXT NOT NULL, scale REAL NOT NULL, vector BLOB NOT NULL,
 PRIMARY KEY(note_id, block_id));
CREATE TABLE IF NOT EXISTS maintenance_state (
 vault_id TEXT NOT NULL, task TEXT NOT NULL, state TEXT NOT NULL, cursor TEXT,
 updated_at INTEGER NOT NULL, PRIMARY KEY(vault_id, task));
CREATE TABLE IF NOT EXISTS topic_rename_journal (
 id TEXT PRIMARY KEY, vault_id TEXT NOT NULL, old_key TEXT NOT NULL, new_tag TEXT NOT NULL,
 cursor TEXT, state TEXT NOT NULL, created_at INTEGER NOT NULL);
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
CREATE TABLE knowledge_vaults(id TEXT PRIMARY KEY, root TEXT NOT NULL UNIQUE, revision INTEGER NOT NULL DEFAULT 0, tags_reconciled_v1 INTEGER NOT NULL DEFAULT 0);
CREATE TABLE knowledge_notes(
 id TEXT PRIMARY KEY, vault_id TEXT NOT NULL REFERENCES knowledge_vaults(id),
 path TEXT NOT NULL UNIQUE, title TEXT NOT NULL, hash TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1,
 deleted INTEGER NOT NULL DEFAULT 0, empty_fts_rowid INTEGER, updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
 mtime_ns INTEGER, size_bytes INTEGER, parent_rel TEXT);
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
    fn v5_database_gains_scale_tables_and_deferred_indexes_without_losing_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("existing-v5.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch(DOCUMENTS).unwrap();
            c.execute_batch(JOURNAL).unwrap();
            c.execute_batch(
                "PRAGMA user_version=5;
                 INSERT INTO knowledge_vaults(id,root) VALUES('v','/vault');
                 INSERT INTO knowledge_notes(id,vault_id,path,title,hash,revision,deleted)
                   VALUES('n1','v','/vault/A.md','A','h1',1,0),
                         ('n2','v','/vault/B.md','B','h2',1,0);
                 INSERT INTO knowledge_blocks(id,note_id,text,kind,heading_path,hash,ordinal,start_line,end_line)
                   VALUES('b1','n1','keep me','paragraph','[]','bh',0,1,1);
                 INSERT INTO knowledge_edges(source,source_block,target_ref,start_line)
                   VALUES('/vault/A.md','b1','B',1);
                 INSERT INTO knowledge_chunk_blocks(note_id,chunk_id,block_id,input_hash,model)
                   VALUES('n1','c1','b1','ih','m');",
            )
            .unwrap();
        }
        {
            let db = crate::db::Database::open(&path).unwrap();
            assert_eq!(
                db.conn
                    .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                5
            );
            assert_eq!(
                db.conn
                    .query_row("SELECT count(*) FROM knowledge_notes", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                2
            );
            assert_eq!(
                db.conn
                    .query_row("SELECT text FROM knowledge_blocks WHERE id='b1'", [], |r| r
                        .get::<_, String>(0))
                    .unwrap(),
                "keep me"
            );
            assert_eq!(
                db.conn
                    .query_row("SELECT count(*) FROM knowledge_edges", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                1
            );
            assert_eq!(
                db.conn
                    .query_row("SELECT count(*) FROM knowledge_chunk_blocks", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                1
            );
            for table in [
                "knowledge_edge_targets",
                "graph_node_degree",
                "block_vectors_i8",
                "maintenance_state",
                "topic_rename_journal",
            ] {
                let exists: bool = db
                    .conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                        [table],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert!(exists, "missing table {table}");
            }
            for (name, _) in DEFERRED_INDEXES {
                let exists: bool = db
                    .conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
                        [name],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert!(exists, "missing deferred index {name}");
            }
            for table in [
                "knowledge_edge_targets",
                "graph_node_degree",
                "block_vectors_i8",
                "maintenance_state",
                "topic_rename_journal",
            ] {
                assert_eq!(
                    db.conn
                        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                            .get::<_, i64>(0))
                        .unwrap(),
                    0,
                    "new table {table} starts empty"
                );
            }
        }
        crate::db::reset_db_init_cache_for_test();
        {
            let db = crate::db::Database::open(&path).unwrap();
            assert_eq!(
                db.conn
                    .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                5
            );
            assert_eq!(
                db.conn
                    .query_row("SELECT count(*) FROM knowledge_notes", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                2
            );
            for (name, _) in DEFERRED_INDEXES {
                let exists: bool = db
                    .conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
                        [name],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert!(exists, "deferred index {name} disappeared on reopen");
            }
        }
    }

    #[test]
    fn deferred_indexes_are_created_only_up_to_twenty_thousand_rows() {
        fn build(rows: usize) -> Connection {
            let c = Connection::open_in_memory().unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch(
                "CREATE TABLE links(source TEXT, target TEXT);
                 CREATE TABLE tags(note_id TEXT, tag_name TEXT);
                 INSERT INTO knowledge_vaults(id,root) VALUES('v','/vault');",
            )
            .unwrap();
            c.execute_batch("BEGIN").unwrap();
            {
                let mut stmt = c
                    .prepare(
                        "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,revision,deleted)
                         VALUES(?1,'v',?2,?3,?4,1,0)",
                    )
                    .unwrap();
                for index in 0..rows {
                    stmt.execute(rusqlite::params![
                        format!("n{index}"),
                        format!("/vault/{index}.md"),
                        format!("T{index}"),
                        format!("h{index}")
                    ])
                    .unwrap();
                }
            }
            c.execute_batch("COMMIT").unwrap();
            c
        }
        fn created_count(c: &Connection) -> i64 {
            c.query_row(
                "SELECT count(*) FROM sqlite_master
                 WHERE type='index' AND name IN (
                   'idx_knowledge_notes_vault_hash',
                   'idx_knowledge_edges_target',
                   'idx_knowledge_chunk_blocks_block',
                   'idx_links_target',
                   'idx_tags_name_nocase'
                 )",
                [],
                |r| r.get(0),
            )
            .unwrap()
        }

        let small = build(20_000);
        create_deferred_indexes_if_small(&small).unwrap();
        assert_eq!(created_count(&small), 5);
        // Running again is a no-op.
        create_deferred_indexes_if_small(&small).unwrap();
        assert_eq!(created_count(&small), 5);

        let large = build(20_001);
        create_deferred_indexes_if_small(&large).unwrap();
        assert_eq!(created_count(&large), 0);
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
                if fail { 1 } else { 5 }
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
                if fail { 2 } else { 5 }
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
