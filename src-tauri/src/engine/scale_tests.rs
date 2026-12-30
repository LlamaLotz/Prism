//! `find_related` end to end on a generated database of a million notes.
//! Ignored: it needs the model, about 12 GB of disk and a release build.
//!
//! `PRISM_GEMMA_MODEL_DIR=.. PRISM_SCALE_DIR=.. cargo test --release --lib
//!  find_related_at_a_million_notes -- --ignored --nocapture`
//!
//! The database is kept in `PRISM_SCALE_DIR` and reused; delete it afterwards.

use std::path::PathBuf;
use std::time::Instant;

use super::*;

const NOTES: u64 = 1_000_000;
const BLOCKS_PER_NOTE: u64 = 5;
/// Query notes are long enough to use every query unit.
const QUERY_NOTES: u64 = 40;
const QUERY_BLOCKS: u64 = 30;
const DIMS: usize = gemma::DIMENSIONS;

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Precomputed noise vectors, so six million blocks are cheap to compose.
struct Bank(Vec<Vec<f32>>);

impl Bank {
    fn new() -> Self {
        Bank((0..4096u64)
            .map(|i| {
                (0..DIMS as u64)
                    .map(|d| (mix(i << 32 | d) % 2001) as f32 / 1000.0 - 1.0)
                    .collect()
            })
            .collect())
    }

    /// Topic, subtopic and two levels of detail, unit length.
    fn vector(&self, note: u64, block: u64) -> Vec<f32> {
        let pick = |salt: u64, value: u64| &self.0[(mix(salt << 56 | value) % 4096) as usize];
        let topic = pick(1, mix(note) % 500);
        let sub = pick(2, mix(note) % 20_000);
        let own = pick(3, note);
        let fine = pick(4, note << 8 | block);
        let finer = pick(5, note << 8 | block);
        let mut v: Vec<f32> = (0..DIMS)
            .map(|d| {
                0.8 * topic[d] + 0.6 * sub[d] + 0.45 * own[d] + 0.35 * fine[d] + 0.35 * finer[d]
            })
            .collect();
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter_mut().for_each(|x| *x /= norm);
        v
    }
}

fn note_path_in(root: &str, note: u64) -> String {
    crate::path_util::path_id(
        &Path::new(root)
            .join(format!("d{:03}", note % 1000))
            .join(format!("n{note:07}.md")),
    )
}

fn words(note: u64, salt: u64, count: u64) -> String {
    (0..count)
        .map(|i| {
            let x = mix(note << 16 | salt << 8 | i);
            // Squaring skews towards low numbers: a few common words, a long tail.
            let r = (x % 1_000_000) as f64 / 1_000_000.0;
            format!("term{}", (r * r * r * 50_000.0) as u64)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn content(note: u64, sections: u64) -> String {
    (0..sections)
        .map(|s| {
            format!(
                "## Section {s} of note {note}\n\nThis part records that {} and then explains {}.\n\n",
                words(note, s, 12),
                words(note, s + 100, 12)
            )
        })
        .collect()
}

fn write_note(root: &str, note: u64, sections: u64) {
    let path = note_path_in(root, note);
    std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
    std::fs::write(&path, content(note, sections)).unwrap();
}

fn generate(dir: &Path, root: &str) {
    let started = Instant::now();
    let db = crate::db::Database::open(dir.join("vault.db").to_str().unwrap()).unwrap();
    let c = &db.conn;
    let vault = crate::knowledge::vault(c, Path::new(root)).unwrap();
    vectors::ensure_columns(c).unwrap();
    c.execute_batch("PRAGMA synchronous=OFF; PRAGMA cache_size=-200000;")
        .unwrap();
    let bank = Bank::new();
    let model = gemma::MODEL_SIGNATURE;
    for chunk in 0..NOTES / 20_000 {
        c.execute_batch("BEGIN").unwrap();
        for note in chunk * 20_000..(chunk + 1) * 20_000 {
            let path = note_path_in(root, note);
            let title = format!("Note {note}");
            let long = note < QUERY_NOTES;
            let ids: Vec<String> = if long {
                write_note(root, note, QUERY_BLOCKS);
                split_into_sections(&content(note, QUERY_BLOCKS), &title)
                    .into_iter()
                    .map(|chunk| chunk.id)
                    .collect()
            } else {
                (0..BLOCKS_PER_NOTE).map(|b| format!("block-{note:07}-{b}")).collect()
            };
            c.prepare_cached("INSERT INTO notes(id,title,path,updated_at) VALUES (?1,?2,?1,1)")
                .unwrap()
                .execute(params![path, title])
                .unwrap();
            c.prepare_cached(
                "INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES (?1,?2,?1,?3,'h')",
            )
            .unwrap()
            .execute(params![path, vault, title])
            .unwrap();
            let mut mean = vec![0.0f32; DIMS];
            for (block, id) in ids.iter().enumerate() {
                let vector = bank.vector(note, block as u64);
                mean.iter_mut().zip(&vector).for_each(|(m, v)| *m += v);
                let (scale, bytes) = vectors::quantize(&vector);
                c.prepare_cached(
                    "INSERT INTO block_vectors_i8(note_id,block_id,scale,vector,updated_at,source_hash)
                     VALUES (?1,?2,?3,?4,1,'h')",
                )
                .unwrap()
                .execute(params![path, id, scale as f64, bytes])
                .unwrap();
                c.prepare_cached(
                    "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES (?1,?2,?3,?4)",
                )
                .unwrap()
                .execute(params![id, path, title, words(note, block as u64, 12)])
                .unwrap();
            }
            let norm = mean.iter().map(|x| x * x).sum::<f32>().sqrt();
            let bytes: Vec<u8> = mean.iter().flat_map(|v| (v / norm).to_le_bytes()).collect();
            c.prepare_cached("INSERT INTO embeddings(note_id,vector,updated_at) VALUES (?1,?2,1)")
                .unwrap()
                .execute(params![path, bytes])
                .unwrap();
            for kind in ["note", "block_i8"] {
                c.prepare_cached(
                    "INSERT INTO knowledge_embedding_provenance(path,kind,hash,model)
                     VALUES (?1,?2,'h',?3)",
                )
                .unwrap()
                .execute(params![path, kind, model])
                .unwrap();
            }
        }
        c.execute_batch("COMMIT").unwrap();
        if chunk % 10 == 9 {
            println!("{} notes at {:?}", (chunk + 1) * 20_000, started.elapsed());
        }
    }
    std::fs::write(dir.join("complete"), "").unwrap();
    println!("generated in {:?}", started.elapsed());
}

/// Asks Windows to drop its cached pages of a file: opening it unbuffered does,
/// when nothing else holds it. Best effort.
fn evict(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
        let _ = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_NO_BUFFERING)
            .open(path);
    }
}

fn evict_all(dir: &Path) {
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.file_name().is_some_and(|n| n == "notes-files") {
                continue;
            }
            if path.is_dir() {
                pending.push(path);
            } else {
                evict(&path);
            }
        }
    }
}

fn summary(mut times: Vec<f64>) -> String {
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times[((times.len() - 1) as f64 * q).round() as usize];
    format!(
        "p50 {:.0} ms, p95 {:.0} ms, max {:.0} ms over {}",
        at(0.5),
        at(0.95),
        at(1.0),
        times.len()
    )
}

#[test]
#[ignore = "needs the model, 12 GB of disk and a release build"]
fn find_related_at_a_million_notes() {
    let dir = PathBuf::from(std::env::var("PRISM_SCALE_DIR").expect("PRISM_SCALE_DIR"));
    let model = std::env::var("PRISM_GEMMA_MODEL_DIR").expect("PRISM_GEMMA_MODEL_DIR");
    std::fs::create_dir_all(&dir).unwrap();
    let root = crate::path_util::path_id(&dir.join("notes-files"));
    std::fs::create_dir_all(&root).unwrap();
    if !dir.join("complete").exists() {
        generate(&dir, &root);
    }
    let database = dir.join("vault.db");
    let size = std::fs::metadata(&database).unwrap().len();
    println!("database: {} MB", size >> 20);
    let embedder = Arc::new(gemma::GemmaEmbedder::load_at(Path::new(&model)).expect("model"));
    let config = crate::config::RuntimeConfig {
        vault_path: root.clone(),
        ..Default::default()
    };
    let conn = crate::db::Database::open(database.to_str().unwrap()).unwrap().conn;
    {
        // Build the signature files (on a thread of its own at this size).
        let scope = Scope {
            root: root.clone(),
            model: Some(gemma::MODEL_SIGNATURE.into()),
            dims: DIMS,
        };
        let signatures = vectors::signature_dir(&conn, &root).unwrap();
        let started = Instant::now();
        let index = VectorIndex::open(&conn, &signatures, scope).unwrap();
        while !index.ready() {
            assert_eq!(index.failure(), None);
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        println!("signature files ready after {:?}", started.elapsed());
        for entry in std::fs::read_dir(&signatures).unwrap().flatten() {
            let bytes = entry.metadata().unwrap().len();
            println!("  {:?}: {} MB", entry.file_name(), bytes >> 20);
        }
    }
    let queries: Vec<String> = (0..QUERY_NOTES).map(|n| note_path_in(&root, n)).collect();
    // `find_related` skips candidates whose file is missing: create the files
    // the searches can nominate.
    {
        let engine = EmbeddingEngine::new(&conn, embedder.clone(), &config).unwrap();
        let mut candidates = HashSet::new();
        for query in &queries {
            let units = representative_blocks(&conn, &engine.vectors, query, QUERY_UNIT_LIMIT)
                .unwrap();
            assert_eq!(units.len(), QUERY_UNIT_LIMIT, "query units of {query}");
            let vectors: Vec<&[f32]> = units.iter().map(|u| u.2.as_slice()).collect();
            let blocks = engine.vectors.search_blocks(&conn, &vectors, 40, Some(query)).unwrap();
            candidates.extend(blocks.into_iter().map(|h| h.note_id));
            let notes = engine.vectors.search_notes(&conn, &vectors, 40, Some(query)).unwrap();
            candidates.extend(notes.into_iter().map(|h| h.note_id));
        }
        for path in &candidates {
            if !Path::new(path).exists() {
                std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
                std::fs::write(path, content(1, BLOCKS_PER_NOTE)).unwrap();
            }
        }
        println!("{} candidate files", candidates.len());
    }
    drop(conn);

    for cold in [true, false] {
        let (mut total, mut block_time, mut note_time) = (Vec::new(), Vec::new(), Vec::new());
        let mut found = 0;
        let mut open = None;
        for query in &queries {
            if cold {
                open = None;
                evict_all(&dir);
            }
            let (engine, conn) = open.get_or_insert_with(|| {
                let conn = Connection::open(&database).unwrap();
                let engine = EmbeddingEngine::new(&conn, embedder.clone(), &config).unwrap();
                (engine, conn)
            });
            let started = Instant::now();
            let matches = engine.find_related(conn, query, 10).unwrap();
            total.push(started.elapsed().as_secs_f64() * 1000.0);
            found += matches.len();
            if !cold {
                let units =
                    representative_blocks(conn, &engine.vectors, query, QUERY_UNIT_LIMIT).unwrap();
                let vectors: Vec<&[f32]> = units.iter().map(|u| u.2.as_slice()).collect();
                let started = Instant::now();
                engine.vectors.search_blocks(conn, &vectors, 40, Some(query)).unwrap();
                block_time.push(started.elapsed().as_secs_f64() * 1000.0);
                let started = Instant::now();
                engine.vectors.search_notes(conn, &vectors, 40, Some(query)).unwrap();
                note_time.push(started.elapsed().as_secs_f64() * 1000.0);
            }
        }
        let state = if cold { "cold" } else { "warm" };
        println!("find_related {state}: {} ({found} matches)", summary(total));
        if !cold {
            println!("  of which block search: {}", summary(block_time));
            println!("  of which note search: {}", summary(note_time));
        }
    }
}
