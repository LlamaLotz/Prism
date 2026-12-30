//! Ignored concurrency/performance stress tests for SQLite WAL hardening.
//!
//! Run with:
//! `cargo test --manifest-path src-tauri/Cargo.toml -- --ignored stress_`
use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Barrier, Mutex,
};
use std::time::Instant;

fn study_scope() -> (tempfile::TempDir, Scope) {
    let dir = tempfile::tempdir().unwrap();
    let canonical = std::fs::canonicalize(dir.path()).unwrap();
    let root = std::path::PathBuf::from(crate::path_util::path_id(&canonical));
    let scope = Scope {
        vault_id: "vault-stress".into(),
        root,
        generation: "gen-stress".into(),
    };
    (dir, scope)
}

fn record_error(errors: &Mutex<Vec<String>>, message: String) {
    errors.lock().unwrap().push(message);
}

fn join_errors(errors: Arc<Mutex<Vec<String>>>) -> Vec<String> {
    match Arc::try_unwrap(errors) {
        Ok(mutex) => mutex.into_inner().unwrap(),
        Err(shared) => shared.lock().unwrap().clone(),
    }
}

#[test]
#[ignore = "stress: concurrent study library workers and chat poller"]
fn stress_study_library_concurrent_workers_and_poller() {
    const WORKERS: usize = 4;
    const ARTIFACTS_PER_WORKER: usize = 25;
    const CHAT_WRITES: usize = 50;
    const READERS: usize = 2;

    let (_dir, scope) = study_scope();
    {
        let c = db(&scope).unwrap();
        c.execute(
            "INSERT INTO collections(id,title,sources) VALUES('collection-1','Stress Notebook','[]')",
            [],
        )
        .unwrap();
    }
    let errors = Arc::new(Mutex::new(Vec::new()));
    let start = Arc::new(Barrier::new(WORKERS + 1 + READERS));
    let stop = Arc::new(AtomicBool::new(false));

    let mut writers = Vec::new();
    for worker in 0..WORKERS {
        let scope = scope.clone();
        let errors = Arc::clone(&errors);
        let start = Arc::clone(&start);
        writers.push(std::thread::spawn(move || {
            start.wait();
            let conn = match db(&scope) {
                Ok(conn) => conn,
                Err(error) => {
                    record_error(&errors, format!("worker {worker} open: {error}"));
                    return;
                }
            };
            for index in 0..ARTIFACTS_PER_WORKER {
                let result = (|| -> Result<(), String> {
                    let tx = conn.unchecked_transaction().map_err(error)?;
                    let snapshot_id = format!("snap-{worker}-{index}");
                    tx.execute(
                        "INSERT INTO snapshots(id,body) VALUES(?1,?2)",
                        params![snapshot_id, format!("{{\"worker\":{worker},\"index\":{index}}}")],
                    )
                    .map_err(error)?;
                    tx.execute(
                        "INSERT INTO artifacts(id,collection_id,kind,title,version,parent_id,snapshot_id,body,created)
                         VALUES(?1,'collection-1','flashcards',?2,1,NULL,?3,?4,?5)",
                        params![
                            format!("artifact-{worker}-{index}"),
                            format!("Cards {worker}-{index}"),
                            snapshot_id,
                            format!("{{\"title\":\"Cards {worker}-{index}\",\"cards\":[]}}"),
                            now() + index as i64
                        ],
                    )
                    .map_err(error)?;
                    tx.commit().map_err(error)
                })();
                if let Err(error) = result {
                    record_error(&errors, format!("worker {worker} write {index}: {error}"));
                    break;
                }
            }
        }));
    }

    let chat = {
        let scope = scope.clone();
        let errors = Arc::clone(&errors);
        let start = Arc::clone(&start);
        std::thread::spawn(move || {
            start.wait();
            let conn = match db(&scope) {
                Ok(conn) => conn,
                Err(error) => {
                    record_error(&errors, format!("chat writer open: {error}"));
                    return;
                }
            };
            for index in 0..CHAT_WRITES {
                let result = (|| -> Result<(), String> {
                    let id = format!("chat-{index}");
                    conn.execute(
                        "INSERT INTO sessions(id,collection_id) VALUES(?1,'collection-1')
                         ON CONFLICT(id) DO UPDATE SET collection_id=excluded.collection_id",
                        [&id],
                    )
                    .map_err(error)?;
                    conn.execute(
                        "INSERT INTO chat_preferences(id,provider_id) VALUES(?1,?2)
                         ON CONFLICT(id) DO UPDATE SET provider_id=excluded.provider_id",
                        params![id, format!("provider-{}", index % 3)],
                    )
                    .map_err(error)?;
                    Ok(())
                })();
                if let Err(error) = result {
                    record_error(&errors, format!("chat write {index}: {error}"));
                    break;
                }
            }
        })
    };

    let mut readers = Vec::new();
    for reader in 0..READERS {
        let scope = scope.clone();
        let errors = Arc::clone(&errors);
        let start = Arc::clone(&start);
        let stop = Arc::clone(&stop);
        readers.push(std::thread::spawn(move || {
            start.wait();
            let mut conn = match db(&scope) {
                Ok(conn) => conn,
                Err(error) => {
                    record_error(&errors, format!("reader {reader} open: {error}"));
                    return;
                }
            };
            let mut polls = 0usize;
            while !stop.load(Ordering::Relaxed) {
                let result = (|| -> Result<(), String> {
                    let collections: i64 = conn
                        .query_row("SELECT count(*) FROM collections", [], |row| row.get(0))
                        .map_err(error)?;
                    if collections < 1 {
                        return Err("collection disappeared".into());
                    }
                    let _: i64 = conn
                        .query_row("SELECT count(*) FROM artifacts", [], |row| row.get(0))
                        .map_err(error)?;
                    let mut stmt = conn
                        .prepare(
                            "SELECT id,kind,title FROM artifacts ORDER BY created DESC, rowid DESC LIMIT 20",
                        )
                        .map_err(error)?;
                    let rows: Vec<(String, String, String)> = stmt
                        .query_map([], |row| {
                            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                        })
                        .map_err(error)?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(error)?;
                    drop(stmt);
                    let _ = rows.len();
                    let _: i64 = conn
                        .query_row("SELECT count(*) FROM snapshots", [], |row| row.get(0))
                        .map_err(error)?;
                    let _: Option<String> = conn
                        .query_row("SELECT provider_id FROM chat_preferences LIMIT 1", [], |row| {
                            row.get(0)
                        })
                        .optional()
                        .map_err(error)?;
                    Ok(())
                })();
                if let Err(error) = result {
                    record_error(&errors, format!("reader {reader} poll {polls}: {error}"));
                    break;
                }
                polls += 1;
                if polls % 20 == 0 {
                    // Re-open through db(): read connections must not acquire a
                    // write transaction on the v==1 schema.
                    match db(&scope) {
                        Ok(next) => conn = next,
                        Err(error) => {
                            record_error(&errors, format!("reader {reader} reopen: {error}"));
                            break;
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            if polls == 0 {
                record_error(&errors, format!("reader {reader} never polled"));
            }
        }));
    }

    for handle in writers {
        handle.join().expect("worker thread panicked");
    }
    chat.join().expect("chat writer panicked");
    stop.store(true, Ordering::Relaxed);
    for handle in readers {
        handle.join().expect("reader thread panicked");
    }

    let errors = join_errors(errors);
    assert!(errors.is_empty(), "concurrent study errors:\n{}", errors.join("\n"));

    let c = db(&scope).unwrap();
    let count = |sql: &str| -> i64 { c.query_row(sql, [], |row| row.get(0)).unwrap() };
    assert_eq!(
        count("SELECT count(*) FROM artifacts"),
        (WORKERS * ARTIFACTS_PER_WORKER) as i64
    );
    assert_eq!(
        count("SELECT count(*) FROM snapshots"),
        (WORKERS * ARTIFACTS_PER_WORKER) as i64
    );
    assert_eq!(count("SELECT count(*) FROM sessions"), CHAT_WRITES as i64);
    assert_eq!(
        count("SELECT count(*) FROM chat_preferences"),
        CHAT_WRITES as i64
    );
    let journal: String = c
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(journal.to_lowercase(), "wal");
    let version: i64 = c
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 1);
}

#[test]
#[ignore = "stress: agent writes alongside vault reconcile"]
fn stress_agent_writes_alongside_vault_reconcile() {
    const AGENT_NOTES: usize = 24;
    const BASE_NOTES: usize = 8;
    const RECONCILE_PASSES: usize = 20;

    let dir = tempfile::tempdir().unwrap();
    let vault_dir = dir.path().join("vault");
    std::fs::create_dir_all(vault_dir.join("reconcile")).unwrap();
    let canonical = std::fs::canonicalize(&vault_dir).unwrap();
    let root = std::path::PathBuf::from(crate::path_util::path_id(&canonical));
    let index_path = dir.path().join("index.db");

    let setup = crate::db::Database::open(&index_path).unwrap();
    let vault_id = crate::knowledge::vault(&setup.conn, &root).unwrap();
    let scope = Scope {
        vault_id: vault_id.clone(),
        root: root.clone(),
        generation: "gen-stress".into(),
    };
    for k in 0..BASE_NOTES {
        let path = root.join("reconcile").join(format!("base-{k}.md"));
        let content = format!("# Base {k}\n\nInitial body for base note {k}.\n");
        std::fs::write(&path, &content).unwrap();
        let path_str = path.to_string_lossy().to_string();
        crate::knowledge::sync(&setup.conn, &vault_id, &path_str, &content).unwrap();
        crate::db::upsert_note(&setup.conn, &path_str, &format!("Base {k}"), &path_str, &[])
            .unwrap();
    }
    drop(setup);

    let barrier = Arc::new(Barrier::new(2));
    let errors = Arc::new(Mutex::new(Vec::new()));

    let agent = {
        let scope = scope.clone();
        let errors = Arc::clone(&errors);
        let barrier = Arc::clone(&barrier);
        let index_path = index_path.clone();
        std::thread::spawn(move || {
            let db = match crate::db::Database::open(&index_path) {
                Ok(db) => db,
                Err(error) => {
                    record_error(&errors, format!("agent open: {error}"));
                    return;
                }
            };
            let conn = db.conn;
            barrier.wait();
            for i in 0..AGENT_NOTES {
                let result = (|| -> Result<(), String> {
                    let _guard = crate::knowledge::operations::lock()?;
                    let path = scope.root.join("agent").join(format!("note-{i:02}.md"));
                    let path_str = path.to_string_lossy().to_string();
                    let v1 = format!("# Agent Note {i}\n\nOriginal agent body {i}.\n");
                    let v2 = format!("# Agent Note {i}\n\nEdited agent body {i}.\n");
                    let create = crate::knowledge::operations::capture(
                        &conn,
                        &scope,
                        "create_note",
                        &path_str,
                        None,
                        "",
                        &v1,
                    )?;
                    crate::knowledge::operations::apply(&conn, &scope, &create)?;
                    let edit = crate::knowledge::operations::capture(
                        &conn,
                        &scope,
                        "edit_note",
                        &path_str,
                        None,
                        &v1,
                        &v2,
                    )?;
                    let edit_id = crate::knowledge::operations::apply(&conn, &scope, &edit)?;
                    if i % 2 == 1 {
                        crate::knowledge::operations::undo(&conn, &scope, &edit_id)?;
                    }
                    let expected = if i % 2 == 1 { &v1 } else { &v2 };
                    let on_disk = std::fs::read_to_string(&path).map_err(error)?;
                    if &on_disk != expected {
                        return Err(format!("agent note {i} content mismatch"));
                    }
                    Ok(())
                })();
                if let Err(error) = result {
                    record_error(&errors, format!("agent note {i}: {error}"));
                    break;
                }
                std::thread::yield_now();
            }
        })
    };

    let reconcile = {
        let scope = scope.clone();
        let errors = Arc::clone(&errors);
        let barrier = Arc::clone(&barrier);
        let index_path = index_path.clone();
        std::thread::spawn(move || {
            let db = match crate::db::Database::open(&index_path) {
                Ok(db) => db,
                Err(error) => {
                    record_error(&errors, format!("reconcile open: {error}"));
                    return;
                }
            };
            let conn = db.conn;
            barrier.wait();
            for pass in 0..RECONCILE_PASSES {
                for k in 0..BASE_NOTES {
                    let result = (|| -> Result<(), String> {
                        let path = scope.root.join("reconcile").join(format!("base-{k}.md"));
                        let version = pass + 2;
                        let content = format!(
                            "# Base {k}\n\nReconciled body v{version} for base note {k}.\n\nPass {pass} updates @biology notes.\n"
                        );
                        std::fs::write(&path, &content).map_err(error)?;
                        let path_str = path.to_string_lossy().to_string();
                        crate::knowledge::sync(&conn, &scope.vault_id, &path_str, &content)?;
                        crate::db::upsert_note(
                            &conn,
                            &path_str,
                            &format!("Base {k}"),
                            &path_str,
                            &[],
                        )?;
                        crate::db::sync_note_tags(&conn, &path_str, &content)?;
                        crate::db::update_links_flat(
                            &conn,
                            &path_str,
                            &crate::db::extract_applied_links(&content),
                        )?;
                        Ok(())
                    })();
                    if let Err(error) = result {
                        record_error(&errors, format!("reconcile pass {pass} base {k}: {error}"));
                        break;
                    }
                }
                std::thread::yield_now();
            }
            if let Err(error) = crate::knowledge::reconcile_paths(&conn, &scope.vault_id) {
                record_error(&errors, format!("reconcile_paths: {error}"));
            }
        })
    };

    agent.join().expect("agent thread panicked");
    reconcile.join().expect("reconcile thread panicked");
    let errors = join_errors(errors);
    assert!(errors.is_empty(), "agent/reconcile errors:\n{}", errors.join("\n"));

    let verify = crate::db::Database::open(&index_path).unwrap();
    for i in 0..AGENT_NOTES {
        let path = root.join("agent").join(format!("note-{i:02}.md"));
        let expected = if i % 2 == 1 {
            format!("# Agent Note {i}\n\nOriginal agent body {i}.\n")
        } else {
            format!("# Agent Note {i}\n\nEdited agent body {i}.\n")
        };
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert_eq!(on_disk, expected, "agent note {i} lost an edit");
        let path_id = crate::path_util::path_id(&path);
        let rows: i64 = verify
            .conn
            .query_row(
                "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1 AND path=?2",
                params![vault_id, path_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1, "duplicate knowledge_notes rows for agent note {i}");
        let (hash, deleted): (String, i64) = verify
            .conn
            .query_row(
                "SELECT hash,deleted FROM knowledge_notes WHERE vault_id=?1 AND path=?2",
                params![vault_id, path_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(deleted, 0);
        assert_eq!(
            hash,
            crate::knowledge::blocks::hash(&expected),
            "index lost agent edit {i}"
        );
        let meta: i64 = verify
            .conn
            .query_row(
                "SELECT count(*) FROM knowledge_note_meta m JOIN knowledge_notes n ON n.id=m.note_id
                 WHERE n.vault_id=?1 AND n.path=?2",
                params![vault_id, path_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(meta, 1);
    }
    for k in 0..BASE_NOTES {
        let path = root.join("reconcile").join(format!("base-{k}.md"));
        let path_id = crate::path_util::path_id(&path);
        let content = std::fs::read_to_string(&path).unwrap();
        let (hash, deleted): (String, i64) = verify
            .conn
            .query_row(
                "SELECT hash,deleted FROM knowledge_notes WHERE vault_id=?1 AND path=?2",
                params![vault_id, path_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(deleted, 0);
        assert_eq!(hash, crate::knowledge::blocks::hash(&content));
    }
    let total: i64 = verify
        .conn
        .query_row(
            "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1",
            [&vault_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(total as usize, AGENT_NOTES + BASE_NOTES);
    let distinct: i64 = verify
        .conn
        .query_row(
            "SELECT count(DISTINCT path) FROM knowledge_notes WHERE vault_id=?1",
            [&vault_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(distinct, total);
}

fn rss_bytes() -> Option<u64> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) != 0 {
            Some(counters.WorkingSetSize as u64)
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut usage) == 0 {
            #[cfg(target_os = "macos")]
            {
                Some(usage.ru_maxrss as u64)
            }
            #[cfg(not(target_os = "macos"))]
            {
                Some((usage.ru_maxrss as u64).saturating_mul(1024))
            }
        } else {
            None
        }
    }
}

#[test]
#[ignore = "stress: 10k note reconcile and lexical search p95"]
fn stress_10k_note_vault_reconcile_and_lexical_search_p95() {
    const NOTES: usize = 10_000;
    const TOPICS: [(&str, &str); 20] = [
        (
            "Photosynthesis",
            "photosynthesis converts light energy in chloroplasts using chlorophyll and water",
        ),
        (
            "Cellular Respiration",
            "cellular respiration releases energy from glucose inside mitochondria",
        ),
        (
            "Quantum Mechanics",
            "quantum mechanics describes particles with wave functions and probability",
        ),
        (
            "Neural Networks",
            "neural networks learn patterns through weighted connections and gradients",
        ),
        (
            "Cell Membrane",
            "cell membrane controls transport through lipid bilayer proteins",
        ),
        (
            "Thermodynamics",
            "thermodynamics studies heat entropy and work in physical systems",
        ),
        (
            "Organic Chemistry",
            "organic chemistry examines carbon bonds and molecular synthesis",
        ),
        (
            "Linear Algebra",
            "linear algebra studies vectors matrices and linear transformations",
        ),
        (
            "World History",
            "world history traces empires trade and cultural exchange",
        ),
        (
            "Macroeconomics",
            "macroeconomics analyzes inflation growth and monetary policy",
        ),
        (
            "Genetics",
            "genetics explains inheritance through dna genes and chromosomes",
        ),
        (
            "Ecology",
            "ecology studies ecosystems species interactions and energy flow",
        ),
        (
            "Electromagnetism",
            "electromagnetism links electric fields magnetic fields and light",
        ),
        (
            "Algorithms",
            "algorithms solve problems with sorting searching and dynamic programming",
        ),
        (
            "Databases",
            "databases organize records with indexes transactions and queries",
        ),
        (
            "Microbiology",
            "microbiology investigates bacteria viruses and microbial growth",
        ),
        (
            "Immunology",
            "immunology explains antibodies immune cells and vaccine memory",
        ),
        (
            "Statistics",
            "statistics summarizes data with distributions and hypothesis tests",
        ),
        (
            "Astronomy",
            "astronomy observes stars galaxies planets and cosmic expansion",
        ),
        (
            "Geology",
            "geology interprets rocks minerals plate tectonics and erosion",
        ),
    ];

    let dir = tempfile::tempdir().unwrap();
    let index_path = dir.path().join("index.db");
    let raw_root = dir.path().join("vault");
    std::fs::create_dir_all(&raw_root).unwrap();
    let root = std::path::PathBuf::from(crate::path_util::path_id(&raw_root));
    let db = crate::db::Database::open(&index_path).unwrap();
    let conn = &db.conn;
    let vault_id = crate::knowledge::vault(conn, &root).unwrap();

    let populate_start = Instant::now();
    {
        let tx = conn.unchecked_transaction().unwrap();
        {
            let mut insert_note = tx
                .prepare(
                    "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,revision,deleted)
                     VALUES(?1,?2,?3,?4,?5,1,0)",
                )
                .unwrap();
            let mut insert_block = tx
                .prepare(
                    "INSERT INTO knowledge_blocks(id,note_id,anchor,text,kind,heading_path,hash,ordinal,start_line,end_line)
                     VALUES(?1,?2,NULL,?3,?4,?5,?6,?7,?8,?9)",
                )
                .unwrap();
            let mut insert_fts = tx
                .prepare(
                    "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES(?1,?2,?3,?4)",
                )
                .unwrap();
            let mut update_block_fts = tx
                .prepare("UPDATE knowledge_blocks SET fts_rowid=?2 WHERE id=?1")
                .unwrap();
            let mut insert_meta = tx
                .prepare("INSERT INTO knowledge_note_meta(note_id,fts_rowid) VALUES(?1,?2)")
                .unwrap();
            let mut insert_alias = tx
                .prepare("INSERT INTO aliases(note_id,alias) VALUES(?1,?2)")
                .unwrap();
            let mut insert_legacy_note = tx
                .prepare("INSERT INTO notes(id,title,path,updated_at) VALUES(?1,?2,?3,0)")
                .unwrap();
            let mut insert_tag = tx
                .prepare("INSERT INTO tags(note_id,tag_name) VALUES(?1,?2)")
                .unwrap();

            for i in 0..NOTES {
                let (topic, body) = TOPICS[i % TOPICS.len()];
                let folder = format!("folder{:02}", i % 40);
                let path = crate::path_util::path_id(
                    &root.join(&folder).join(format!("Topic {i:05}.md")),
                );
                let title = format!("{topic} Lecture {:02}", (i % 25) + 1);
                let note_id = format!("note-{i:05}");
                let digest = crate::knowledge::blocks::hash(&format!(
                    "{title}\n{body}\n\nAnchored passage {i}"
                ));
                insert_note
                    .execute(params![note_id, vault_id, path, title, digest])
                    .unwrap();

                let heading_path = json!([title.clone(), topic.to_string()]).to_string();
                let heading_id = format!("blk-{i:05}-heading");
                let heading_text = format!("# {title} {topic}");
                insert_block
                    .execute(params![
                        heading_id,
                        note_id,
                        heading_text,
                        "heading",
                        heading_path,
                        crate::knowledge::blocks::hash(&heading_text),
                        0i64,
                        1i64,
                        1i64
                    ])
                    .unwrap();
                insert_fts
                    .execute(params![
                        heading_id,
                        note_id,
                        title,
                        format!("{title}\n{heading_text}")
                    ])
                    .unwrap();
                let rowid = tx.last_insert_rowid();
                update_block_fts.execute(params![heading_id, rowid]).unwrap();

                let paragraph_id = format!("blk-{i:05}-body");
                let paragraph_text = format!(
                    "{body}. Section {i} studies {topic} with anchored observation {i}."
                );
                insert_block
                    .execute(params![
                        paragraph_id,
                        note_id,
                        paragraph_text,
                        "paragraph",
                        heading_path,
                        crate::knowledge::blocks::hash(&paragraph_text),
                        1i64,
                        3i64,
                        5i64
                    ])
                    .unwrap();
                insert_fts
                    .execute(params![
                        paragraph_id,
                        note_id,
                        title,
                        format!("{title} > {topic}\n{paragraph_text}")
                    ])
                    .unwrap();
                let rowid = tx.last_insert_rowid();
                update_block_fts.execute(params![paragraph_id, rowid]).unwrap();

                let topic_lower = topic.to_lowercase();
                insert_fts
                    .execute(params![
                        "__meta__",
                        note_id,
                        title,
                        format!("{topic} @{topic_lower} {folder}")
                    ])
                    .unwrap();
                let meta_rowid = tx.last_insert_rowid();
                insert_meta.execute(params![note_id, meta_rowid]).unwrap();
                insert_legacy_note
                    .execute(params![path, title, path])
                    .unwrap();
                if i % 20 == 0 {
                    insert_alias
                        .execute(params![path, format!("{topic} Alias {}", i % 7)])
                        .unwrap();
                }
                if i % 3 == 0 {
                    insert_tag
                        .execute(params![path, format!("@{topic_lower}")])
                        .unwrap();
                }
            }
        }
        tx.commit().unwrap();
    }
    let populate_ms = populate_start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(
        conn.query_row("SELECT count(*) FROM knowledge_notes", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        NOTES as i64
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM knowledge_fts", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        (NOTES * 3) as i64
    );

    let reconcile_start = Instant::now();
    let stale = crate::knowledge::reconcile_paths(conn, &vault_id).unwrap();
    let reconcile_ms = reconcile_start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(stale, 0);

    let mut queries: Vec<String> = Vec::with_capacity(60);
    for (topic, body) in TOPICS {
        let lower = topic.to_lowercase();
        let prefix: String = lower.chars().take(5).collect();
        let words: Vec<&str> = body.split_whitespace().collect();
        queries.push(prefix);
        queries.push(format!("{} {}", words[0], words[words.len() - 1]));
        queries.push(format!("{lower} {}", words[2]));
    }
    assert_eq!(queries.len(), 60);

    // Warm up FTS statement cache before timing.
    let _ = crate::knowledge::search::lexical(
        conn,
        &vault_id,
        &crate::knowledge::search::SearchQuery {
            text: "quantum".into(),
            mode: "lexical".into(),
            offset: 0,
            limit: 100,
            folder: None,
            tag: None,
            trace_id: None,
            request_group: None,
        },
    )
    .unwrap();

    let mut latencies_ms = Vec::with_capacity(queries.len());
    for query in &queries {
        let started = Instant::now();
        let hits = crate::knowledge::search::lexical(
            conn,
            &vault_id,
            &crate::knowledge::search::SearchQuery {
                text: query.clone(),
                mode: "lexical".into(),
                offset: 0,
                limit: 100,
                folder: None,
                tag: None,
                trace_id: None,
                request_group: None,
            },
        )
        .unwrap();
        latencies_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(!hits.is_empty(), "query `{query}` returned no lexical hits");
    }
    let mut sorted = latencies_ms.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p50 = sorted[sorted.len() / 2];
    let p95_index = ((sorted.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    let p95 = sorted[p95_index];
    let max = *sorted.last().unwrap();
    let rss = rss_bytes()
        .map(|bytes| format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0)))
        .unwrap_or_else(|| "unknown".into());
    println!(
        "[stress 10k] populate={populate_ms:.1}ms reconcile={reconcile_ms:.1}ms stale={stale} lexical p50={p50:.2}ms p95={p95:.2}ms max={max:.2}ms rss={rss}"
    );
    let budget_ms = if cfg!(debug_assertions) { 80.0 } else { 50.0 };
    assert!(
        p95 < budget_ms,
        "lexical search p95 {p95:.2}ms exceeded {budget_ms:.0}ms budget"
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1 AND deleted=0",
            [&vault_id],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        NOTES as i64
    );
}
