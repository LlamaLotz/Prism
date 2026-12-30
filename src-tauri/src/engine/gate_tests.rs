//! Related-notes top 10 on the cached real-model corpus: full exact search
//! against reading every nominated vector and against reading a merged
//! shortlist. Ignored: it needs the model, the cache and the corpus sources.
//!
//! `PRISM_GEMMA_MODEL_DIR=.. PRISM_CORPUS_ROOTS=a;b PRISM_VECTOR_CACHE=..
//!  cargo test --release --lib related_notes_on_real_passages -- --ignored
//!  --nocapture`

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::*;
use crate::engine::corpus_tests::{corpus, Passage};

const DIMS: usize = gemma::DIMENSIONS;
const HELD_OUT: usize = 200;
const PASSAGES_PER_NOTE: usize = 30;
const QUERY_NOTES: usize = 150;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name}"))
}

fn cached_vectors(dir: &Path) -> Vec<Vec<f32>> {
    let mut vectors = Vec::new();
    for chunk in 0.. {
        let Ok(bytes) = std::fs::read(dir.join(format!("doc-{chunk:04}.f32"))) else {
            break;
        };
        vectors.extend(bytes.chunks_exact(DIMS * 4).map(|row| {
            row.chunks_exact(4)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                .collect::<Vec<f32>>()
        }));
    }
    vectors
}

struct Note {
    path: String,
    title: String,
    content: String,
    texts: Vec<String>,
    vectors: Vec<Vec<f32>>,
}

/// Consecutive passages of one source file make a note.
fn pseudo_notes(root: &str, items: &[Passage], vectors: &[Vec<f32>]) -> Vec<Note> {
    let mut files: BTreeMap<usize, Vec<(usize, usize)>> = Default::default();
    for (at, passage) in items.iter().enumerate().take(vectors.len()) {
        files.entry(passage.file).or_default().push((passage.order, at));
    }
    let mut notes = Vec::new();
    for passages in files.values_mut() {
        passages.sort_unstable();
        for part in passages.chunks(PASSAGES_PER_NOTE) {
            let number = notes.len();
            let title = items[part[0].1].title.clone();
            let texts: Vec<String> = part.iter().map(|&(_, at)| items[at].text.clone()).collect();
            let content = texts
                .iter()
                .enumerate()
                .map(|(i, text)| format!("## Part {i}\n\n{text}\n\n"))
                .collect();
            notes.push(Note {
                path: crate::path_util::path_id(&Path::new(root).join(format!("n{number:06}.md"))),
                title,
                content,
                texts,
                vectors: part.iter().map(|&(_, at)| vectors[at].clone()).collect(),
            });
        }
    }
    notes
}

fn store(conn: &Connection, root: &str, notes: &[Note]) {
    let vault = crate::knowledge::vault(conn, Path::new(root)).unwrap();
    vectors::ensure_columns(conn).unwrap();
    conn.execute_batch("BEGIN").unwrap();
    for note in notes {
        std::fs::write(&note.path, &note.content).unwrap();
        conn.execute(
            "INSERT INTO notes(id,title,path,updated_at) VALUES (?1,?2,?1,1)",
            params![note.path, note.title],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES (?1,?2,?1,?3,'h')",
            params![note.path, vault, note.title],
        )
        .unwrap();
        let mut mean = vec![0.0f32; DIMS];
        for (block, (vector, text)) in note.vectors.iter().zip(&note.texts).enumerate() {
            let id = format!("b{block}");
            mean.iter_mut().zip(vector).for_each(|(m, v)| *m += v);
            let (scale, bytes) = vectors::quantize(vector);
            conn.execute(
                "INSERT INTO block_vectors_i8(note_id,block_id,scale,vector,updated_at,source_hash)
                 VALUES (?1,?2,?3,?4,1,'h')",
                params![note.path, id, scale as f64, bytes],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES (?1,?2,?3,?4)",
                params![id, note.path, note.title, text],
            )
            .unwrap();
        }
        let norm = mean.iter().map(|x| x * x).sum::<f32>().sqrt();
        let bytes: Vec<u8> = mean.iter().flat_map(|v| (v / norm).to_le_bytes()).collect();
        conn.execute(
            "INSERT INTO embeddings(note_id,vector,updated_at) VALUES (?1,?2,1)",
            params![note.path, bytes],
        )
        .unwrap();
        for kind in ["note", "block_i8"] {
            conn.execute(
                "INSERT INTO knowledge_embedding_provenance(path,kind,hash,model)
                 VALUES (?1,?2,'h',?3)",
                params![note.path, kind, gemma::MODEL_SIGNATURE],
            )
            .unwrap();
        }
    }
    conn.execute_batch("COMMIT").unwrap();
}

fn top_ten(conn: &Connection, index: &VectorIndex, note: &Note) -> Vec<String> {
    let texts: Vec<&str> = note.texts.iter().map(String::as_str).collect();
    let chunks: Vec<QueryChunk> =
        crate::db::select_representative_indices_impl(&texts, &[], &[], QUERY_UNIT_LIMIT)
            .into_iter()
            .map(|i| QueryChunk {
                block_id: Some(format!("b{i}")),
                text: note.texts[i].clone(),
                vector: note.vectors[i].clone(),
            })
            .collect();
    let cleaned = clean_markdown_for_embedding(&note.content);
    rank_related(
        conn,
        &note.path,
        &note.title,
        &cleaned,
        &chunks,
        index,
        index,
        10,
        0.0,
        &HashSet::new(),
    )
    .unwrap()
    .into_iter()
    .map(|m| m.note_id)
    .collect()
}

#[test]
#[ignore = "needs the model, the cached corpus and its sources"]
fn related_notes_on_real_passages() {
    let cache = PathBuf::from(env("PRISM_VECTOR_CACHE"));
    let roots: Vec<PathBuf> = env("PRISM_CORPUS_ROOTS")
        .split(';')
        .map(PathBuf::from)
        .collect();
    let mut items = corpus(&roots);
    items.truncate(items.len() - HELD_OUT);
    let vectors = cached_vectors(&cache);
    assert!(vectors.len() > 10_000 && vectors.len() <= items.len());

    // The cache holds no texts: check the rebuilt selection still lines up.
    let embedder = gemma::GemmaEmbedder::load_at(Path::new(&env("PRISM_GEMMA_MODEL_DIR"))).unwrap();
    let probes: Vec<usize> = (0..16).map(|i| i * (vectors.len() - 1) / 15).collect();
    let inputs: Vec<String> = probes
        .iter()
        .map(|&i| gemma::document_input(&items[i].title, &[], &items[i].text))
        .collect();
    let mut lowest = 1.0f32;
    for (&i, again) in probes.iter().zip(embedder.embed_prefixed(&inputs).unwrap()) {
        lowest = lowest.min(again.iter().zip(&vectors[i]).map(|(a, b)| a * b).sum());
    }
    println!("lowest cosine of 16 re-embedded passages to the cache: {lowest:.5}");
    assert!(lowest > 0.99, "the cache does not match these sources");

    let dir = tempfile::tempdir().unwrap();
    let root = crate::path_util::path_id(dir.path());
    let db = crate::db::Database::open(dir.path().join("vault.db").to_str().unwrap()).unwrap();
    let notes = pseudo_notes(&root, &items, &vectors);
    store(&db.conn, &root, &notes);
    let scope = Scope {
        root: root.clone(),
        model: Some(gemma::MODEL_SIGNATURE.into()),
        dims: DIMS,
    };
    let signatures = vectors::signature_dir(&db.conn, &root).unwrap();
    let index = VectorIndex::open(&db.conn, &signatures, scope).unwrap();
    while !index.ready() {
        assert_eq!(index.failure(), None);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let long: Vec<&Note> = notes.iter().filter(|n| n.vectors.len() >= 3).collect();
    let step = (long.len() / QUERY_NOTES).max(1);
    let queries: Vec<&Note> = long.into_iter().step_by(step).take(QUERY_NOTES).collect();
    println!(
        "{} passages in {} notes; {} query notes with {:.1} units each",
        vectors.len(),
        notes.len(),
        queries.len(),
        queries
            .iter()
            .map(|n| n.vectors.len().min(QUERY_UNIT_LIMIT))
            .sum::<usize>() as f64
            / queries.len() as f64,
    );

    index.read_everything(true);
    let exact: Vec<Vec<String>> = queries.iter().map(|n| top_ten(&db.conn, &index, n)).collect();
    index.read_everything(false);
    let recall = |shortlist: (usize, usize)| {
        index.read_exactly(shortlist.0, shortlist.1);
        let (mut found, mut wanted) = (0, 0);
        for (note, exact) in queries.iter().zip(&exact) {
            let top = top_ten(&db.conn, &index, note);
            found += exact.iter().filter(|path| top.contains(path)).count();
            wanted += exact.len();
        }
        found as f64 / wanted as f64
    };
    let every = recall((0, 0));
    println!("top 10 against full exact search: every nomination read {every:.4}");
    let mut chosen = 0.0;
    for shortlist in [(25, 50), (50, 100), (100, 200), (200, 400), (400, 800)] {
        let got = recall(shortlist);
        println!("  shortlist of {} notes, {} blocks: {got:.4}", shortlist.0, shortlist.1);
        if shortlist == (200, 400) {
            chosen = got;
        }
    }
    assert!(chosen >= 0.95, "recall {chosen}");
    assert!(chosen >= every - 0.01, "recall {chosen} against {every}");
}
