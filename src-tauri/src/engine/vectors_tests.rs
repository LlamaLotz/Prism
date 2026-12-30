use std::path::Path;

use super::*;
use crate::db::{save_block_embedding, save_note_embedding, Database};
use crate::engine::embeddings::cosine_similarity;
use crate::engine::signatures::{Probe, BLOCK_BITS, NOTE_BITS};

const MODEL: &str = "test-model:v1";
const DIMS: usize = 768;

// Deterministic synthetic vectors: topic centres plus per-item noise.

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Roughly normal noise from three uniform draws per component.
fn noise(seed: u64, dims: usize) -> Vec<f32> {
    let mut state = splitmix(seed);
    (0..dims)
        .map(|_| {
            state = splitmix(state);
            let part = |shift: u32| ((state >> shift) & 0xfffff) as f32 / 0xfffff as f32 - 0.5;
            (part(0) + part(20) + part(40)) * 2.0
        })
        .collect()
}

/// Item `i` of a corpus with `topics` clusters and a shared offset, the shape
/// that makes sign bits hardest: neighbours differ only by their noise.
fn synthetic(i: u64, topics: u64) -> Vec<f32> {
    let common = noise(u64::MAX, DIMS);
    let topic = noise(1 << 40 | splitmix(i) % topics, DIMS);
    let sub = noise(2 << 40 | splitmix(i) % (topics * 8), DIMS);
    let own = noise(3 << 40 | i, DIMS);
    let mut v: Vec<f32> = (0..DIMS)
        .map(|d| 0.3 * common[d] + 0.7 * topic[d] + 0.5 * sub[d] + 0.55 * own[d])
        .collect();
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    v.iter_mut().for_each(|x| *x /= norm);
    v
}

/// A query near item `i` without being it.
fn query_near(i: u64, topics: u64) -> Vec<f32> {
    let mut v = synthetic(i, topics);
    let jitter = noise(4 << 40 | i, DIMS);
    for (x, j) in v.iter_mut().zip(jitter) {
        *x += j * 0.4 / (DIMS as f32).sqrt();
    }
    v
}

struct Vault {
    db: Database,
    dir: tempfile::TempDir,
    id: String,
}

impl Vault {
    fn new() -> Self {
        let db = Database::open(":memory:").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let id = crate::knowledge::vault(&db.conn, dir.path()).unwrap();
        ensure_columns(&db.conn).unwrap();
        Vault { db, dir, id }
    }

    fn root(&self) -> String {
        crate::path_util::path_id(self.dir.path())
    }

    fn scope(&self) -> Scope {
        Scope {
            root: self.root(),
            model: Some(MODEL.into()),
            dims: DIMS,
        }
    }

    fn signatures(&self) -> PathBuf {
        self.dir.path().join(".signatures")
    }

    fn index(&self) -> Arc<VectorIndex> {
        VectorIndex::open(&self.db.conn, &self.signatures(), self.scope()).unwrap()
    }

    fn path(&self, name: &str) -> String {
        crate::path_util::path_id(&Path::new(&self.root()).join(format!("{name}.md")))
    }

    fn add(&self, name: &str) -> String {
        add_note(&self.db.conn, &self.id, &self.path(name))
    }

    fn note(&self, name: &str, vector: &[f32]) -> String {
        let path = self.add(name);
        store_note(&self.db.conn, &path, vector);
        path
    }

    fn blocks(&self, path: &str, blocks: &[(String, Vec<f32>)]) {
        write_blocks(&self.db.conn, path, blocks, "hash", MODEL).unwrap();
    }
}

fn add_note(conn: &Connection, vault: &str, path: &str) -> String {
    conn.execute(
        "INSERT OR IGNORE INTO notes(id,title,path,updated_at) VALUES (?1,?1,?1,0)",
        [path],
    )
    .unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO knowledge_notes(id,vault_id,path,title,hash) VALUES (?1,?2,?1,?1,'hash')",
        params![path, vault],
    )
    .unwrap();
    path.to_string()
}

fn provenance(conn: &Connection, path: &str, kind: &str, model: &str) {
    conn.execute(
        "INSERT INTO knowledge_embedding_provenance(path,kind,hash,model) VALUES (?1,?2,'hash',?3)
         ON CONFLICT(path,kind) DO UPDATE SET model=excluded.model",
        params![path, kind, model],
    )
    .unwrap();
}

fn store_note(conn: &Connection, path: &str, vector: &[f32]) {
    save_note_embedding(conn, path, vector).unwrap();
    provenance(conn, path, "note", MODEL);
}

fn names(hits: &[NoteHit]) -> Vec<&str> {
    hits.iter().map(|h| h.note_id.as_str()).collect()
}

fn top_note(index: &VectorIndex, conn: &Connection, query: &[f32]) -> Option<String> {
    let hits = index.search_notes(conn, &[query], 1, None).unwrap();
    hits.first().map(|h| h.note_id.clone())
}

/// Exact top `k` ids by cosine.
fn brute_force(items: &[(String, Vec<f32>)], query: &[f32], k: usize) -> Vec<String> {
    let mut scored: Vec<(f32, &String)> = items
        .iter()
        .map(|(id, v)| (cosine_similarity(query, v), id))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(b.1)));
    scored.iter().take(k).map(|(_, id)| (*id).clone()).collect()
}

fn overlap(expected: &[String], actual: &[&str]) -> f32 {
    let found = expected.iter().filter(|e| actual.contains(&e.as_str())).count();
    found as f32 / expected.len() as f32
}

#[test]
fn int8_round_trip_preserves_direction() {
    let v = synthetic(5, 10);
    let (scale, bytes) = quantize(&v);
    assert_eq!(bytes.len(), DIMS);
    let back = dequantize(scale, &bytes);
    assert!(cosine_similarity(&v, &back) > 0.999);
    assert_eq!(quantize(&back).1, bytes, "re-quantizing must not drift");
}

/// Quality gate: recall@10 of the whole search path against exact brute force.
#[test]
fn recall_at_10_against_brute_force_on_synthetic_vectors() {
    const NOTES: u64 = 12_000;
    const TOPICS: u64 = 120;
    const QUERIES: u64 = 30;
    let vault = Vault::new();
    let mut notes = Vec::new();
    let mut blocks = Vec::new();
    vault.db.conn.execute_batch("BEGIN").unwrap();
    for i in 0..NOTES {
        let v = synthetic(i, TOPICS);
        let path = vault.note(&format!("n{i:05}"), &v);
        let (scale, bytes) = quantize(&v);
        vault
            .db
            .conn
            .execute(
                "INSERT INTO block_vectors_i8(note_id,block_id,scale,vector,updated_at,source_hash)
                 VALUES (?1,'b',?2,?3,unixepoch(),'hash')",
                params![path, scale as f64, bytes],
            )
            .unwrap();
        provenance(&vault.db.conn, &path, "block_i8", MODEL);
        blocks.push((path.clone(), dequantize(scale, &bytes)));
        notes.push((path, v));
    }
    vault.db.conn.execute_batch("COMMIT").unwrap();
    let index = vault.index();

    let (mut note_recall, mut block_recall) = (0.0, 0.0);
    for q in 0..QUERIES {
        let query = query_near(q * 397, TOPICS);
        let hits = index
            .search_notes(&vault.db.conn, &[&query], 10, None)
            .unwrap();
        note_recall += overlap(&brute_force(&notes, &query, 10), &names(&hits));
        let hits = index
            .search_blocks(&vault.db.conn, &[&query], 10, None)
            .unwrap();
        let found: Vec<&str> = hits.iter().map(|h| h.note_id.as_str()).collect();
        block_recall += overlap(&brute_force(&blocks, &query, 10), &found);
    }
    note_recall /= QUERIES as f32;
    block_recall /= QUERIES as f32;
    println!("synthetic recall@10 over {NOTES}: notes {note_recall:.3}, blocks {block_recall:.3}");
    assert!(note_recall >= 0.95, "note recall@10 {note_recall}");
    assert!(block_recall >= 0.95, "block recall@10 {block_recall}");
}

#[test]
fn signature_files_sit_beside_the_database_under_the_vault_id() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path().join("vault.db").to_str().unwrap()).unwrap();
    let root = dir.path().join("notes");
    std::fs::create_dir_all(&root).unwrap();
    let id = crate::knowledge::vault(&db.conn, &root).unwrap();
    let found = signature_dir(&db.conn, &crate::path_util::path_id(&root)).unwrap();
    assert!(found.ends_with(Path::new("semantic").join(&id)), "{found:?}");
    assert_eq!(signature_dir(&db.conn, "/no/such/vault"), None);
    let memory = Database::open(":memory:").unwrap();
    assert_eq!(signature_dir(&memory.conn, "/v"), None);
}

#[test]
fn two_vaults_in_one_database_stay_apart() {
    let vault = Vault::new();
    let v = synthetic(1, 4);
    let mine = vault.note("mine", &v);
    vault.blocks(&mine, &[("b".into(), v.clone())]);
    let other_root = tempfile::tempdir().unwrap();
    let other_id = crate::knowledge::vault(&vault.db.conn, other_root.path()).unwrap();
    let theirs = crate::path_util::path_id(&other_root.path().join("theirs.md"));
    add_note(&vault.db.conn, &other_id, &theirs);
    store_note(&vault.db.conn, &theirs, &v);
    write_blocks(&vault.db.conn, &theirs, &[("b".into(), v.clone())], "hash", MODEL).unwrap();

    let index = vault.index();
    let hits = index.search_notes(&vault.db.conn, &[&v], 10, None).unwrap();
    assert_eq!(names(&hits), [mine.as_str()]);
    let hits = index.search_blocks(&vault.db.conn, &[&v], 10, None).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].note_id, mine);
    // Nor by name, as text and tag candidates are looked up.
    assert!(index.note_vector(&vault.db.conn, &theirs).unwrap().is_none());
    assert!(index.note_blocks(&vault.db.conn, &theirs).unwrap().is_empty());
    assert_eq!(index.note_blocks(&vault.db.conn, &mine).unwrap().len(), 1);
    // A later write in the other vault is not folded in either.
    store_note(&vault.db.conn, &theirs, &synthetic(2, 4));
    let hits = index.search_notes(&vault.db.conn, &[&v], 10, None).unwrap();
    assert_eq!(names(&hits), [mine.as_str()]);
}

#[test]
fn damaged_and_wrong_model_files_are_rebuilt_from_sqlite() {
    let vault = Vault::new();
    let a = vault.note("a", &synthetic(1, 4));
    let b = vault.note("b", &synthetic(2, 4));
    vault.blocks(&a, &[("x".into(), synthetic(3, 4))]);
    drop(vault.index());
    let dir = vault.signatures();
    let current = dir.join(std::fs::read_to_string(dir.join("notes.ptr")).unwrap());
    let mut bytes = std::fs::read(&current).unwrap();
    *bytes.last_mut().unwrap() ^= 0x55;
    std::fs::write(&current, bytes).unwrap();

    let index = vault.index();
    assert_eq!(top_note(&index, &vault.db.conn, &synthetic(2, 4)), Some(b.clone()));
    drop(index);
    let format = Format {
        name: "notes",
        bits: NOTE_BITS,
        dims: DIMS,
        model: MODEL.into(),
    };
    assert_eq!(Store::open(&dir, format.clone()).1, None, "rewritten file");

    // Another model: the old files are refused and old vectors are not served.
    vault
        .db
        .conn
        .execute(
            "UPDATE knowledge_embedding_provenance SET model='test-model:v2' WHERE path=?1",
            [&a],
        )
        .unwrap();
    let scope = Scope {
        model: Some("test-model:v2".into()),
        ..vault.scope()
    };
    let index = VectorIndex::open(&vault.db.conn, &dir, scope).unwrap();
    let hits = index
        .search_notes(&vault.db.conn, &[&synthetic(2, 4)], 10, None)
        .unwrap();
    assert_eq!(names(&hits), [a.as_str()]);
    assert!(Store::open(&dir, format).1.is_some());
}

#[test]
fn delete_then_re_add_and_changes_after_opening() {
    let vault = Vault::new();
    let v = synthetic(1, 4);
    let a = vault.note("a", &v);
    vault.note("b", &synthetic(2, 4));
    let index = vault.index();
    assert_eq!(top_note(&index, &vault.db.conn, &v), Some(a.clone()));

    vault
        .db
        .conn
        .execute("DELETE FROM notes WHERE id=?1", [&a])
        .unwrap();
    assert_ne!(top_note(&index, &vault.db.conn, &v), Some(a.clone()));

    vault.add("a");
    store_note(&vault.db.conn, &a, &v);
    assert_eq!(top_note(&index, &vault.db.conn, &v), Some(a.clone()));
    // Written after the files were built: also found by a fresh process.
    let c = vault.note("c", &synthetic(3, 4));
    drop(index);
    let index = vault.index();
    assert_eq!(top_note(&index, &vault.db.conn, &synthetic(3, 4)), Some(c));
}

#[test]
fn an_older_build_writing_f32_rows_wins_over_int8_rows() {
    let vault = Vault::new();
    let a = vault.add("a");
    let (old, new) = (synthetic(1, 4), synthetic(2, 4));
    vault.blocks(&a, &[("mine".into(), old.clone())]);
    let index = vault.index();
    let hits = index.search_blocks(&vault.db.conn, &[&old], 5, None).unwrap();
    assert_eq!(hits[0].block_id, "mine");

    // What the older build does on save: it knows only `block_embeddings`.
    save_block_embedding(&vault.db.conn, &a, "theirs", "text", &new).unwrap();
    provenance(&vault.db.conn, &a, "block", MODEL);
    let hits = index.search_blocks(&vault.db.conn, &[&new], 5, None).unwrap();
    assert_eq!(hits.len(), 1, "stale int8 rows are not served: {hits:?}");
    assert_eq!(hits[0].block_id, "theirs");
    let stored = index.note_blocks(&vault.db.conn, &a).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].text.as_deref(), Some("text"));

    // And this build replaces them with int8 again.
    vault.blocks(&a, &[("mine2".into(), old.clone())]);
    let hits = index.search_blocks(&vault.db.conn, &[&old], 5, None).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].block_id, "mine2");
    let legacy: i64 = vault
        .db
        .conn
        .query_row("SELECT count(*) FROM block_embeddings", [], |r| r.get(0))
        .unwrap();
    assert_eq!(legacy, 0);
}

#[test]
fn a_note_with_2000_blocks_does_not_crowd_out_other_notes() {
    let vault = Vault::new();
    let base = synthetic(1, 1);
    let big = vault.add("big");
    let blocks: Vec<(String, Vec<f32>)> = (0..2_000)
        .map(|i| (format!("b{i}"), base.clone()))
        .collect();
    vault.blocks(&big, &blocks);
    let small = vault.add("small");
    vault.blocks(&small, &[("only".into(), synthetic(9, 1))]);
    let index = vault.index();
    let hits = index
        .search_blocks(&vault.db.conn, &[&base], 10, Some(&big))
        .unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].note_id, small);
    assert_eq!(index.note_blocks(&vault.db.conn, &big).unwrap().len(), 2_000);
    let hits = index
        .search_blocks(&vault.db.conn, &[&base], 10, None)
        .unwrap();
    assert_eq!(hits.len(), 10);
}

#[test]
fn a_large_delta_is_merged_into_the_file() {
    let vault = Vault::new();
    vault.note("first", &synthetic(0, 4));
    let index = vault.index();
    vault.db.conn.execute_batch("BEGIN").unwrap();
    for i in 1..4_200u64 {
        vault.note(&format!("n{i}"), &noise(i, DIMS));
    }
    vault.db.conn.execute_batch("COMMIT").unwrap();
    let found = top_note(&index, &vault.db.conn, &noise(77, DIMS));
    assert_eq!(found, Some(vault.path("n77")));
    drop(index);
    let format = Format {
        name: "notes",
        bits: NOTE_BITS,
        dims: DIMS,
        model: MODEL.into(),
    };
    let (store, reason) = Store::open(&vault.signatures(), format);
    assert_eq!(reason, None);
    assert!(store.len() > 4_000, "{}", store.len());
}

fn plan(conn: &Connection, sql: &str) -> Vec<String> {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let nulls = vec![rusqlite::types::Null; stmt.parameter_count()];
    stmt.query_map(rusqlite::params_from_iter(nulls), |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn hot_queries_never_scan_a_table() {
    let vault = Vault::new();
    let _index = vault.index();
    let conn = &vault.db.conn;
    let mut statements = Vec::new();
    for source in [NOTES, BLOCKS_F32, BLOCKS_I8] {
        statements.push(fetch_sql(source, true));
        statements.push(fetch_sql(source, false));
        statements.push(backlog_sql(source));
        statements.push(same_second_sql(source));
        statements.push(later_seconds_sql(source));
        statements.push(new_rows_sql(source));
        statements.push(page_sql(source));
        statements.push(format!(
            "SELECT rowid FROM {} WHERE note_id=?1",
            TABLES[source]
        ));
        statements.push(format!(
            "SELECT t.vector FROM {} t WHERE t.note_id=?1 AND ({}) ORDER BY t.rowid",
            TABLES[source],
            valid_sql(source)
        ));
    }
    for sql in statements {
        let lines = plan(conn, &sql);
        for line in &lines {
            assert!(
                !line.starts_with("SCAN")
                    || line.contains("json_each")
                    // Reading a LIMITed subquery, not a table.
                    || line.starts_with("SCAN (subquery")
                    || line == "SCAN CONSTANT ROW",
                "full scan in {sql}: {lines:?}"
            );
        }
    }
}

/// Catching up must not read the vectors of the other vaults in the database.
#[test]
fn syncing_never_loads_vectors_of_another_vault() {
    let vault = Vault::new();
    let index = vault.index();
    let other_dir = tempfile::tempdir().unwrap();
    let other = crate::knowledge::vault(&vault.db.conn, other_dir.path()).unwrap();
    for i in 0..30u64 {
        let path = crate::path_util::path_id(&other_dir.path().join(format!("o{i}.md")));
        add_note(&vault.db.conn, &other, &path);
        store_note(&vault.db.conn, &path, &synthetic(i, 4));
        vault.blocks(&path, &[("b".into(), synthetic(i, 4))]);
    }
    index.sync(&vault.db.conn).unwrap();
    assert_eq!(index.loaded_inline.load(Ordering::Relaxed), 0);
    let own = vault.note("mine", &synthetic(99, 4));
    assert_eq!(top_note(&index, &vault.db.conn, &synthetic(99, 4)), Some(own));
    assert!(index.loaded_inline.load(Ordering::Relaxed) >= 1);
}

/// Many changed rows are caught up behind the caller, never inside a search or
/// `open`.
#[test]
fn a_large_backlog_is_caught_up_in_the_background() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path().join("vault.db").to_str().unwrap()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let id = crate::knowledge::vault(&db.conn, root.path()).unwrap();
    ensure_columns(&db.conn).unwrap();
    let scope = Scope {
        root: crate::path_util::path_id(root.path()),
        model: Some(MODEL.into()),
        dims: DIMS,
    };
    let index = VectorIndex::open(&db.conn, &dir.path().join("semantic"), scope).unwrap();
    index.inline_limit.store(10, Ordering::Relaxed);
    let path = |i: u64| crate::path_util::path_id(&root.path().join(format!("n{i}.md")));
    for i in 0..50 {
        add_note(&db.conn, &id, &path(i));
        store_note(&db.conn, &path(i), &synthetic(i, 4));
    }
    index.sync(&db.conn).unwrap();
    assert_eq!(index.loaded_inline.load(Ordering::Relaxed), 0);
    let waiting = std::time::Instant::now();
    while index.catching_up.load(Ordering::SeqCst) {
        assert!(waiting.elapsed().as_secs() < 60, "catch-up did not finish");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(index.loaded_behind.load(Ordering::Relaxed), 50);
    assert_eq!(top_note(&index, &db.conn, &synthetic(7, 4)), Some(path(7)));
}

/// A build that fails (disk full, database busy) is tried again, and says why
/// meanwhile.
#[test]
fn a_failed_build_is_retried_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path().join("vault.db").to_str().unwrap()).unwrap();
    ensure_columns(&db.conn).unwrap();
    let scope = Scope {
        root: String::new(),
        model: None,
        dims: DIMS,
    };
    db.conn
        .execute("INSERT INTO notes(id,title,path,updated_at) VALUES ('a','a','a',0)", [])
        .unwrap();
    save_note_embedding(&db.conn, "a", &synthetic(1, 4)).unwrap();
    // A file where the folder belongs makes every write fail.
    let blocked = dir.path().join("semantic");
    std::fs::write(&blocked, "x").unwrap();
    let index = VectorIndex::open(&db.conn, &blocked, scope).unwrap();
    assert!(!index.ready());
    assert!(index.failure().is_some());
    std::thread::sleep(std::time::Duration::from_millis(50));
    std::fs::remove_file(&blocked).unwrap();
    let waiting = std::time::Instant::now();
    while index.failure().is_some() || !index.ready() {
        assert!(waiting.elapsed().as_secs() < 30, "no retry");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(top_note(&index, &db.conn, &synthetic(1, 4)), Some("a".into()));
}

/// Unit vectors with the neighbour structure of real EmbeddingGemma vectors:
/// 128 latent factors of slowly falling weight, a shared offset and noise.
/// Fitted to 16,000 embedded prose passages: the share of true top-10 among the
/// 200 nearest of 10,000 by 256-bit Hamming distance (0.69 real, 0.69 here),
/// by 768 bits (0.95, 0.97) and by the second score among 50 (0.92, 0.92).
fn lifelike(count: usize) -> Vec<Vec<f32>> {
    const LATENT: usize = 128;
    let mut state = 0x11fe_u64;
    let mut gaussian = move || {
        let mut uniform = || {
            state = splitmix(state);
            ((state >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        };
        ((-2.0 * uniform().ln()).sqrt() * (std::f64::consts::TAU * uniform()).cos()) as f32
    };
    let unit = |v: &mut Vec<f32>| {
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter_mut().for_each(|x| *x /= norm);
    };
    let width = (DIMS as f32).sqrt();
    let basis: Vec<Vec<f32>> = (0..LATENT)
        .map(|_| (0..DIMS).map(|_| gaussian() / width).collect())
        .collect();
    let mut weights: Vec<f32> = (1..=LATENT).map(|k| (k as f32).powf(-0.3)).collect();
    unit(&mut weights);
    let mut common: Vec<f32> = (0..DIMS).map(|_| gaussian()).collect();
    unit(&mut common);
    (0..count)
        .map(|_| {
            let mut v: Vec<f32> = common.iter().map(|c| 0.5 * c).collect();
            for (factor, weight) in basis.iter().zip(&weights) {
                let z = gaussian() * weight;
                v.iter_mut().zip(factor).for_each(|(x, b)| *x += z * b);
            }
            v.iter_mut().for_each(|x| *x += 0.3 * gaussian() / width);
            unit(&mut v);
            v
        })
        .collect()
}

/// The quality gate at scale. Ten thousand items cannot show a pool that is too
/// small for millions, so the production minimums are scaled down with the
/// corpus: the coarse pool twentyfold, the exact pool as it is. 256-bit block
/// signatures, or pools a quarter of the size, fail it.
#[test]
fn the_smallest_pools_keep_recall_on_a_lifelike_corpus() {
    const ITEMS: usize = 10_000;
    const QUERIES: usize = 40;
    let mut items = lifelike(ITEMS + QUERIES);
    let queries = items.split_off(ITEMS);
    let truth: Vec<Vec<u64>> = queries
        .iter()
        .map(|query| {
            let mut scored: Vec<(f32, u64)> = items
                .iter()
                .zip(0..)
                .map(|(v, i)| (dot(query, v), i))
                .collect();
            scored.sort_by(|a, b| b.0.total_cmp(&a.0));
            scored.iter().take(10).map(|x| x.1).collect()
        })
        .collect();
    let recall = |bits: usize, coarse: usize, pool: usize| {
        let mut store = Store::memory(Format {
            name: "blocks",
            bits,
            dims: DIMS,
            model: MODEL.into(),
        });
        for (i, v) in items.iter().enumerate() {
            store.set(i as u64, signature(v, bits));
        }
        let probes: Vec<Probe> = queries.iter().map(|q| Probe::new(q, bits)).collect();
        let found: Vec<Vec<u64>> = store
            .search(&probes, coarse, pool, &HashSet::new())
            .into_iter()
            .map(|hits| hits.into_iter().map(|hit| hit.0).collect())
            .collect();
        let kept: usize = truth
            .iter()
            .zip(&found)
            .map(|(truth, found)| truth.iter().filter(|t| found.contains(t)).count())
            .sum();
        kept as f32 / (10 * QUERIES) as f32
    };
    let (coarse, pool) = (MIN_COARSE / 20, MIN_POOL);
    let kept = recall(BLOCK_BITS, coarse, pool);
    println!("lifelike recall@10 at the smallest pools: {kept:.3}");
    assert!(kept >= 0.95, "recall@10 {kept}");
    let units = recall(BLOCK_BITS, coarse, UNIT_POOL);
    assert!(units >= 0.95, "several query vectors: {units}");
    println!("per query of several: {units:.3}");
    // The corpus is hard enough to tell: these settings do not pass.
    let (narrow, small) = (recall(256, coarse, pool), recall(BLOCK_BITS, coarse / 4, pool / 4));
    println!("256 bits {narrow:.3}, quarter pools {small:.3}");
    assert!(narrow < 0.95, "256-bit signatures: {narrow}");
    assert!(small < 0.95, "quarter pools: {small}");
}

/// An older build decides what to embed from `block` provenance and reads only
/// `block_embeddings`, so int8 rows must not claim to be `block`.
#[test]
fn int8_rows_leave_an_older_build_nothing_to_mistake_for_f32_blocks() {
    let vault = Vault::new();
    let a = vault.add("a");
    save_block_embedding(&vault.db.conn, &a, "old", "text", &synthetic(1, 4)).unwrap();
    provenance(&vault.db.conn, &a, "block", MODEL);
    vault.blocks(&a, &[("new".into(), synthetic(2, 4))]);
    let kinds: Vec<String> = vault
        .db
        .conn
        .prepare("SELECT kind FROM knowledge_embedding_provenance WHERE path=?1 ORDER BY kind")
        .unwrap()
        .query_map([&a], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(kinds, ["block_i8"]);

    // The older build re-embeds and finds no chunks: it leaves only its own
    // provenance, which retires the int8 rows.
    let index = vault.index();
    assert_eq!(index.note_blocks(&vault.db.conn, &a).unwrap().len(), 1);
    provenance(&vault.db.conn, &a, "block", MODEL);
    assert!(index.note_blocks(&vault.db.conn, &a).unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// Measurements (ignored: they need model files or a release build)
// ---------------------------------------------------------------------------

/// Share of each exact top 10 that the signature scan puts into a pool.
fn pool_recall(
    store: &Store,
    queries: &[Vec<f32>],
    truth: &[Vec<u64>],
    pool: usize,
    bits: usize,
) -> f32 {
    let mut total = 0.0;
    for (query, truth) in queries.iter().zip(truth) {
        let found = &store.scan(&[signature(query, bits)], pool, &HashSet::new())[0];
        let found: HashSet<u64> = found.iter().copied().collect();
        total += truth.iter().filter(|k| found.contains(k)).count() as f32 / truth.len() as f32;
    }
    total / queries.len() as f32
}

fn text_topics() -> Vec<Vec<&'static str>> {
    [
        "osmosis membrane water solute cell gradient diffusion pressure",
        "baroque cantata fugue organ choir composer counterpoint Leipzig",
        "sourdough starter flour yeast dough crumb oven fermentation",
        "quantum particle wave superposition entanglement measurement photon spin",
        "Roman legion senate emperor aqueduct province forum republic",
        "compiler parser lexer register optimizer bytecode type syntax",
        "glacier moraine ice valley erosion meltwater crevasse climate",
        "mortgage interest principal lender equity amortization refinance credit",
        "vaccine antibody antigen immunity pathogen lymphocyte booster clinical",
        "sailing keel rudder mast tack wind harbour navigation",
        "orchard pruning graft rootstock apple blossom harvest pollinator",
        "neuron synapse axon dopamine cortex plasticity memory signal",
        "tectonic plate earthquake fault magma volcano subduction crust",
        "chess opening gambit endgame bishop knight checkmate tempo",
        "espresso grinder roast extraction crema bean portafilter brew",
        "contract clause liability breach plaintiff tort damages court",
        "telescope galaxy nebula redshift supernova orbit spectrum star",
        "knitting yarn needle stitch gauge pattern wool sweater",
        "database index transaction query replication schema lock commit",
        "marathon pace interval tempo glycogen recovery mileage taper",
        "watercolour pigment wash brush palette glaze paper composition",
        "bee hive queen nectar honeycomb swarm drone apiary",
        "solar panel inverter battery kilowatt grid voltage charge array",
        "pottery kiln glaze clay wheel bisque firing porcelain",
    ]
    .iter()
    .map(|line| line.split(' ').collect())
    .collect()
}

/// A short generated note about one topic, borrowing a word from another.
fn generated_text(i: u64, topics: &[Vec<&str>]) -> String {
    let mut state = splitmix(i ^ 0x5eed);
    let mut next = |bound: usize| {
        state = splitmix(state);
        (state % bound as u64) as usize
    };
    let topic = &topics[next(topics.len())];
    let other = &topics[next(topics.len())];
    let templates = [
        "The {a} changes how the {b} behaves over time.",
        "I noted that {a} depends on {b} more than on {c}.",
        "A practical guide to {a}: start with the {b}, then check the {c}.",
        "Why does the {b} matter for {a}?",
        "Yesterday's session compared {a} with {c} and ignored {b}.",
        "Common mistakes with {a} usually involve the {b}.",
        "Compare this with the {x} idea from another field.",
    ];
    (0..2 + next(3))
        .map(|_| {
            templates[next(templates.len())]
                .replace("{a}", topic[next(topic.len())])
                .replace("{b}", topic[next(topic.len())])
                .replace("{c}", topic[next(topic.len())])
                .replace("{x}", other[next(other.len())])
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `PRISM_GEMMA_MODEL_DIR=... ORT_DYLIB_PATH=... cargo test --lib real_model -- --ignored --nocapture`
#[test]
#[ignore = "requires PRISM_GEMMA_MODEL_DIR pointing at the q8 ONNX files"]
fn recall_at_10_on_real_model_vectors() {
    use crate::structure::gemma;
    let dir = std::env::var_os("PRISM_GEMMA_MODEL_DIR").expect("PRISM_GEMMA_MODEL_DIR");
    let started = std::time::Instant::now();
    let embedder = gemma::GemmaEmbedder::load_at(Path::new(&dir)).expect("load EmbeddingGemma");
    println!("model load: {:?}", started.elapsed());
    const NOTES: u64 = 6_000;
    const QUERIES: u64 = 100;
    let topics = text_topics();
    let embed = |texts: Vec<String>| -> Vec<Vec<f32>> {
        texts
            .chunks(32)
            .flat_map(|chunk| embedder.embed_prefixed(chunk).expect("inference"))
            .collect()
    };
    // Notes and blocks use different texts and different title prompts.
    let notes = embed(
        (0..NOTES)
            .map(|i| gemma::document_input(&format!("Note {i}"), &[], &generated_text(i, &topics)))
            .collect(),
    );
    let blocks = embed(
        (0..NOTES)
            .map(|i| gemma::document_input("", &[], &generated_text(1_000_000 + i, &topics)))
            .collect(),
    );
    let queries = embed(
        (0..QUERIES)
            .map(|i| gemma::similarity_input(&generated_text(2_000_000 + i, &topics)))
            .collect(),
    );
    println!("embedded {} texts in {:?}", NOTES * 2 + QUERIES, started.elapsed());

    let vault = Vault::new();
    let mut note_items = Vec::new();
    let mut block_items = Vec::new();
    vault.db.conn.execute_batch("BEGIN").unwrap();
    for i in 0..NOTES as usize {
        let path = vault.note(&format!("n{i:05}"), &notes[i]);
        let (scale, bytes) = quantize(&blocks[i]);
        vault
            .db
            .conn
            .execute(
                "INSERT INTO block_vectors_i8(note_id,block_id,scale,vector,updated_at,source_hash)
                 VALUES (?1,'b',?2,?3,unixepoch(),'hash')",
                params![path, scale as f64, bytes],
            )
            .unwrap();
        provenance(&vault.db.conn, &path, "block_i8", MODEL);
        note_items.push((path.clone(), notes[i].clone()));
        block_items.push((path, blocks[i].clone()));
    }
    vault.db.conn.execute_batch("COMMIT").unwrap();
    let index = vault.index();

    let (mut note_recall, mut block_recall) = (0.0, 0.0);
    for query in &queries {
        let hits = index.search_notes(&vault.db.conn, &[query], 10, None).unwrap();
        note_recall += overlap(&brute_force(&note_items, query, 10), &names(&hits));
        let hits = index.search_blocks(&vault.db.conn, &[query], 10, None).unwrap();
        let found: Vec<&str> = hits.iter().take(10).map(|h| h.note_id.as_str()).collect();
        // Truth uses the exact f32 vectors, so int8 loss counts against recall.
        block_recall += overlap(&brute_force(&block_items, query, 10), &found);
    }
    note_recall /= QUERIES as f32;
    block_recall /= QUERIES as f32;
    println!("real-model recall@10 over {NOTES}: notes {note_recall:.3}, blocks {block_recall:.3}");

    // How much of the pool the signatures actually need.
    for (name, items, bits) in [("notes", &note_items, NOTE_BITS), ("blocks", &block_items, BLOCK_BITS)] {
        let format = Format {
            name: "notes",
            bits,
            dims: DIMS,
            model: MODEL.into(),
        };
        let mut store = Store::memory(format);
        for (i, (_, vector)) in items.iter().enumerate() {
            store.set(i as u64, signature(vector, bits));
        }
        let ids: Vec<(String, Vec<f32>)> = items
            .iter()
            .enumerate()
            .map(|(i, (_, v))| (i.to_string(), v.clone()))
            .collect();
        let truth: Vec<Vec<u64>> = queries
            .iter()
            .map(|q| {
                brute_force(&ids, q, 10)
                    .iter()
                    .map(|id| id.parse().unwrap())
                    .collect()
            })
            .collect();
        for pool in [50, 100, 200, 500, 1000] {
            let recall = pool_recall(&store, &queries, &truth, pool, bits);
            println!("{name}: pool {pool} of {NOTES}: {recall:.3}");
        }
    }
    assert!(note_recall >= 0.95, "note recall@10 {note_recall}");
    assert!(block_recall >= 0.95, "block recall@10 {block_recall}");
}

#[cfg(windows)]
fn memory_mib() -> (u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: plain data filled by the call, with its size passed along.
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        K32GetProcessMemoryInfo(GetCurrentProcess(), (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(), size);
        (
            counters.WorkingSetSize as u64 >> 20,
            counters.PrivateUsage as u64 >> 20,
        )
    }
}

#[cfg(not(windows))]
fn memory_mib() -> (u64, u64) {
    (0, 0)
}

/// `cargo test --release --lib million -- --ignored --nocapture`
/// Vectors are generated as a stream; only signatures and query results stay.
#[test]
#[ignore = "large: writes 300 MB of signatures; run with --release"]
fn a_million_notes_scan_time_recall_and_memory() {
    const NOTES: u64 = 1_000_000;
    const BLOCKS: u64 = 5_000_000;
    const TOPICS: u64 = 5_000;
    let dir = tempfile::tempdir().unwrap();
    let format = |name, bits| Format {
        name,
        bits,
        dims: DIMS,
        model: MODEL.into(),
    };
    let queries: Vec<Vec<f32>> = (0..24).map(|q| query_near(q * 39_983, TOPICS)).collect();
    let (mut notes, _) = Store::open(dir.path(), format("notes", NOTE_BITS));
    let (mut blocks, _) = Store::open(dir.path(), format("blocks", BLOCK_BITS));
    let mut note_writer = Writer::create(dir.path(), notes.format()).unwrap();
    let mut block_writer = Writer::create(dir.path(), blocks.format()).unwrap();
    let mut best: Vec<Vec<(f32, u64)>> = vec![Vec::new(); queries.len()];
    let started = std::time::Instant::now();
    for i in 0..NOTES {
        let vector = synthetic(i, TOPICS);
        note_writer.push(i, &signature(&vector, NOTE_BITS)).unwrap();
        block_writer.push(i, &signature(&vector, BLOCK_BITS)).unwrap();
        for (query, best) in queries.iter().zip(best.iter_mut()) {
            // Both are unit-or-near vectors; cosine without the query norm ranks alike.
            let score: f32 = query.iter().zip(&vector).map(|(a, b)| a * b).sum();
            if best.len() < 10 || score > best[9].0 {
                best.push((score, i));
                best.sort_by(|a, b| b.0.total_cmp(&a.0));
                best.truncate(10);
            }
        }
    }
    // The other blocks only have to cost what real ones cost.
    for i in NOTES..BLOCKS {
        let words: Vec<u64> = (0..BLOCK_BITS as u64 / 64)
            .map(|w| splitmix(i * 12 + w))
            .collect();
        block_writer.push(i, &words).unwrap();
    }
    notes.publish(note_writer, Default::default()).unwrap();
    blocks.publish(block_writer, Default::default()).unwrap();
    println!("generated and built in {:?}", started.elapsed());
    let truth: Vec<Vec<u64>> = best
        .iter()
        .map(|b| b.iter().map(|(_, i)| *i).collect())
        .collect();
    drop((notes, blocks));

    let before = memory_mib();
    let started = std::time::Instant::now();
    let (notes, reason) = Store::open(dir.path(), format("notes", NOTE_BITS));
    assert_eq!(reason, None);
    let (blocks, reason) = Store::open(dir.path(), format("blocks", BLOCK_BITS));
    assert_eq!(reason, None);
    println!("open and verify checksums: {:?}", started.elapsed());
    for (name, store, bits) in [("notes", &notes, NOTE_BITS), ("blocks", &blocks, BLOCK_BITS)] {
        let one = [signature(&queries[0], bits)];
        let many: Vec<Vec<u64>> = queries.iter().map(|q| signature(q, bits)).collect();
        for (label, set, pool) in [("1 query", &one[..], 2_000), ("24 queries", &many[..], 256)] {
            let started = std::time::Instant::now();
            for _ in 0..5 {
                std::hint::black_box(store.scan(set, pool, &HashSet::new()));
            }
            println!(
                "{name} ({} records) {label}, pool {pool}: {:?}",
                store.len(),
                started.elapsed() / 5
            );
        }
        for pool in [256, 500, 1_000, 2_000, 5_000, 10_000] {
            let recall = pool_recall(store, &queries, &truth, pool, bits);
            println!("{name}: recall@10 with pool {pool}: {recall:.3}");
        }
    }
    let after = memory_mib();
    println!(
        "working set / private MiB before {before:?}, after {after:?} (mapped files count only in the working set)"
    );
    let size: u64 = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .sum();
    println!("signature files: {} MiB", size >> 20);

    let mut notes = notes;
    for i in 0..60_000u64 {
        notes.set(i, vec![splitmix(i); NOTE_BITS / 64]);
    }
    let started = std::time::Instant::now();
    notes.merge().unwrap();
    println!("merge of 60,000 changes into 1,000,000 records: {:?}", started.elapsed());
}

/// Whole search on an on-disk database: change check, scan and exact re-rank.
#[test]
#[ignore = "large: writes a 200 MB database; run with --release"]
fn search_latency_with_exact_rerank_from_disk() {
    const NOTES: u64 = 50_000;
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path().join("vault.db").to_str().unwrap()).unwrap();
    let root = dir.path().join("v");
    std::fs::create_dir_all(&root).unwrap();
    let vault = crate::knowledge::vault(&db.conn, &root).unwrap();
    ensure_columns(&db.conn).unwrap();
    let root = crate::path_util::path_id(&root);
    db.conn.execute_batch("BEGIN").unwrap();
    for i in 0..NOTES {
        let path = crate::path_util::path_id(&Path::new(&root).join(format!("{i}.md")));
        add_note(&db.conn, &vault, &path);
        store_note(&db.conn, &path, &synthetic(i, 500));
    }
    db.conn.execute_batch("COMMIT").unwrap();
    let scope = Scope {
        root,
        model: Some(MODEL.into()),
        dims: DIMS,
    };
    let started = std::time::Instant::now();
    let index = VectorIndex::open(&db.conn, &dir.path().join("semantic"), scope).unwrap();
    while !index.ready() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    println!("index and signature build for {NOTES}: {:?}", started.elapsed());
    // Let the build's one-second change window pass.
    std::thread::sleep(std::time::Duration::from_secs(2));
    let queries: Vec<Vec<f32>> = (0..24).map(|q| query_near(q * 997, 500)).collect();
    let refs: Vec<&[f32]> = queries.iter().map(Vec::as_slice).collect();
    index.search_notes(&db.conn, &refs[..1], 10, None).unwrap();
    println!("memory after build (working set, private MiB): {:?}", memory_mib());
    for (label, set, k) in [("1 query", &refs[..1], 10), ("24 queries", &refs[..], 32)] {
        let started = std::time::Instant::now();
        for _ in 0..10 {
            std::hint::black_box(index.search_notes(&db.conn, set, k, None).unwrap());
        }
        println!("search_notes, {label}: {:?}", started.elapsed() / 10);
    }
}

/// Several query vectors at once: their nominations are merged by estimated
/// cosine and only a shortlist is read exactly. The notes a related-notes search
/// goes on to rerank (the 48 best by their best unit) must still be there.
#[test]
fn a_merged_shortlist_keeps_the_best_blocks_of_many_queries() {
    const ITEMS: usize = 10_000;
    const QUERIES: usize = 24;
    const SHORTLIST: usize = 200;
    const WANTED: usize = 48;
    let mut items = lifelike(ITEMS + QUERIES);
    let queries = items.split_off(ITEMS);
    let db = Database::open(":memory:").unwrap();
    for (i, vector) in items.iter().enumerate() {
        let id = format!("n{i:05}");
        db.conn
            .execute(
                "INSERT INTO notes(id,title,path,updated_at) VALUES (?1,?1,?1,0)",
                [&id],
            )
            .unwrap();
        save_block_embedding(&db.conn, &id, "b", "", vector).unwrap();
    }
    let scope = Scope {
        root: String::new(),
        model: None,
        dims: DIMS,
    };
    let index = VectorIndex::in_memory(&db.conn, scope).unwrap();
    let queries: Vec<&[f32]> = queries.iter().map(Vec::as_slice).collect();
    let best = || -> Vec<String> {
        let hits = index.search_blocks(&db.conn, &queries, 40, None).unwrap();
        hits.into_iter().take(WANTED).map(|hit| hit.note_id).collect()
    };
    index.read_everything(true);
    let exact = best();
    index.read_everything(false);
    index.read_exactly(SHORTLIST, SHORTLIST);
    let hits = index.search_blocks(&db.conn, &queries, 40, None).unwrap();
    assert!(hits.len() <= SHORTLIST, "read {} rows", hits.len());
    let found = best();
    let recall = exact.iter().filter(|id| found.contains(id)).count() as f64 / WANTED as f64;
    println!("recall of {WANTED} from a shortlist of {SHORTLIST}: {recall:.3}");
    assert!(recall >= 0.95, "recall {recall}");
}
