//! Builds the cached real-model corpus the recall measurements read. Ignored:
//! it needs the model and about an hour of CPU.
//!
//! `PRISM_GEMMA_MODEL_DIR=.. PRISM_CORPUS_ROOTS=a;b PRISM_VECTOR_CACHE=..
//!  cargo test --release --lib build_corpus_cache -- --ignored --nocapture`

use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::structure::gemma;

const PASSAGES: usize = 20_000;
const QUERIES: usize = 200;
const CHUNK: usize = 256;

/// Crate folders differ only by version; one copy of each is enough.
fn crate_name(dir: &str) -> &str {
    match dir.rfind('-') {
        Some(at) if dir[at + 1..].starts_with(|c: char| c.is_ascii_digit()) => &dir[..at],
        _ => dir,
    }
}

fn collect(dir: &Path, depth: usize, seen_crates: &mut HashSet<String>, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if depth == 0 && !seen_crates.insert(crate_name(&name).to_string()) {
                continue;
            }
            collect(&entry.path(), depth + 1, seen_crates, out);
        } else if kind.is_file() {
            out.push(entry.path());
        }
    }
}

fn hash(text: &str) -> u64 {
    text.bytes()
        .filter(|b| b.is_ascii_alphanumeric())
        .fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ u64::from(b.to_ascii_lowercase())).wrapping_mul(0x100_0000_01b3)
        })
}

pub(crate) struct Passage {
    pub title: String,
    pub text: String,
    /// Source file, and the passage's place among those kept from it.
    pub file: usize,
    pub order: usize,
}

/// Keeps a passage when it reads as prose and was not seen before.
fn take(title: &str, text: &mut String, file: usize, out: &mut BTreeMap<u64, Passage>) {
    let letters = text.chars().filter(|c| c.is_alphabetic() || *c == ' ').count();
    let length = text.chars().count();
    if length >= 120 && letters * 4 >= length * 3 {
        let order = out.len();
        out.entry(hash(text)).or_insert_with(|| Passage {
            title: title.to_string(),
            text: text.clone(),
            file,
            order,
        });
    }
    text.clear();
}

/// Passages of 200 to 900 characters under one heading; `lines` are Markdown.
fn passages<'a>(
    title: &str,
    lines: impl Iterator<Item = &'a str>,
    file: usize,
    out: &mut BTreeMap<u64, Passage>,
) {
    let mut heading = title.to_string();
    let mut text = String::new();
    let mut fenced = false;
    for line in lines {
        let line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || line.starts_with(['|', '<', '!', '[']) {
            continue;
        }
        if line.starts_with('#') {
            take(&heading, &mut text, file, out);
            heading = line.trim_start_matches('#').trim().to_string();
        } else if line.is_empty() {
            if text.len() >= 200 {
                take(&heading, &mut text, file, out);
            }
        } else {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(line);
            if text.len() >= 900 {
                take(&heading, &mut text, file, out);
            }
        }
    }
    take(&heading, &mut text, file, out);
}

/// Markdown files first; Rust doc comments make up the rest.
pub(crate) fn corpus(roots: &[PathBuf]) -> Vec<Passage> {
    let mut files = Vec::new();
    let mut crates = HashSet::new();
    for root in roots {
        collect(root, 0, &mut crates, &mut files);
    }
    let (mut markdown, mut comments) = (BTreeMap::new(), BTreeMap::new());
    for (index, file) in files.iter().enumerate() {
        let name = file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_uppercase();
        let skipped = ["CHANGE", "HISTORY", "LICENSE", "LICENCE", "COPYING", "CODE_OF", "RELEASE"]
            .iter()
            .any(|p| name.starts_with(p));
        let md = name.ends_with(".MD") && !skipped;
        if !md && !name.ends_with(".RS") {
            continue;
        }
        if file.metadata().map_or(true, |m| m.len() > 200_000) {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(file) else {
            continue;
        };
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        if md {
            passages(&stem, content.lines(), index, &mut markdown);
        } else if comments.len() < PASSAGES * 2 {
            let docs = content.lines().map(|line| {
                let line = line.trim_start();
                line.strip_prefix("///")
                    .or_else(|| line.strip_prefix("//!"))
                    .unwrap_or("")
            });
            passages(&stem, docs, index, &mut comments);
        }
    }
    println!(
        "{} passages from Markdown, {} from doc comments",
        markdown.len(),
        comments.len()
    );
    // Hash order is a fixed random sample: half of each source where possible.
    comments.retain(|key, _| !markdown.contains_key(key));
    let wanted = PASSAGES + QUERIES;
    let from_markdown = markdown.len().min(wanted * 2 / 3);
    let mut all: BTreeMap<u64, Passage> = markdown.into_iter().take(from_markdown).collect();
    all.extend(comments.into_iter().take(wanted - from_markdown));
    all.into_values().collect()
}

fn write_vectors(path: &Path, vectors: &[Vec<f32>]) {
    let temp = path.with_extension("part");
    let mut file = std::fs::File::create(&temp).unwrap();
    for vector in vectors {
        assert_eq!(vector.len(), gemma::DIMENSIONS);
        for value in vector {
            file.write_all(&value.to_le_bytes()).unwrap();
        }
    }
    file.sync_all().unwrap();
    std::fs::rename(temp, path).unwrap();
}

#[test]
#[ignore = "needs the model and about an hour of CPU"]
fn build_corpus_cache() {
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name}"));
    let model = env("PRISM_GEMMA_MODEL_DIR");
    let cache = PathBuf::from(env("PRISM_VECTOR_CACHE"));
    std::fs::create_dir_all(&cache).unwrap();
    let roots: Vec<PathBuf> = env("PRISM_CORPUS_ROOTS")
        .split(';')
        .map(PathBuf::from)
        .collect();
    let minutes: u64 = env("PRISM_CORPUS_MINUTES").parse().unwrap();
    let mut items = corpus(&roots);
    assert!(items.len() > 4 * QUERIES, "corpus too small");
    let held_out: Vec<Passage> = items.split_off(items.len() - QUERIES);

    let load = || gemma::GemmaEmbedder::load_at(Path::new(&model)).expect("load model");
    let first = load();
    let documents = |items: &[Passage]| -> Vec<String> {
        items
            .iter()
            .map(|p| gemma::document_input(&p.title, &[], &p.text))
            .collect()
    };
    write_vectors(
        &cache.join("query-document.f32"),
        &first.embed_prefixed(&documents(&held_out)).unwrap(),
    );
    let similarity: Vec<String> = held_out
        .iter()
        .map(|p| gemma::similarity_input(&p.text))
        .collect();
    write_vectors(
        &cache.join("query-similarity.f32"),
        &first.embed_prefixed(&similarity).unwrap(),
    );

    let chunks: Vec<&[Passage]> = items.chunks(CHUNK).collect();
    let next = AtomicUsize::new(0);
    let started = std::time::Instant::now();
    std::thread::scope(|scope| {
        for embedder in [first, load()] {
            let (next, chunks, cache, documents) = (&next, &chunks, &cache, &documents);
            scope.spawn(move || loop {
                let at = next.fetch_add(1, Ordering::SeqCst);
                if at >= chunks.len() || started.elapsed().as_secs() > minutes * 60 {
                    break;
                }
                let file = cache.join(format!("doc-{at:04}.f32"));
                if file.exists() {
                    continue;
                }
                // Batches of like length pad less; the file keeps chunk order.
                let inputs = documents(chunks[at]);
                let mut order: Vec<usize> = (0..inputs.len()).collect();
                order.sort_by_key(|&i| inputs[i].len());
                let sorted: Vec<String> = order.iter().map(|&i| inputs[i].clone()).collect();
                let mut vectors = vec![Vec::new(); inputs.len()];
                for (i, vector) in order.into_iter().zip(embedder.embed_prefixed(&sorted).unwrap())
                {
                    vectors[i] = vector;
                }
                write_vectors(&file, &vectors);
                println!("chunk {at} of {} at {:?}", chunks.len(), started.elapsed());
            });
        }
    });
}
