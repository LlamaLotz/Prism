//! Large-vault benchmark. Ignored by default; run it explicitly:
//!
//! ```text
//! PRISM_BENCH_DIR=<empty scratch dir> PRISM_BENCH_NOTES=100000 \
//!   cargo test --release scale_bench -- --ignored --nocapture --test-threads=1
//! ```
//!
//! It generates a deterministic vault and database under `PRISM_BENCH_DIR` and
//! never touches a real vault or the app-data database. The generated vault is
//! kept between runs so before/after numbers use identical files; the database
//! is rebuilt unless `PRISM_BENCH_KEEP_DB=1`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::knowledge::Scope;

const WORDS: &[&str] = &[
    "amber", "basin", "cobalt", "delta", "ember", "fathom", "granite", "harbor", "isotope",
    "juniper", "kernel", "lattice", "meridian", "nebula", "orchard", "prism", "quartz", "relay",
    "signal", "tundra", "umbra", "vector", "willow", "xenon", "yonder", "zephyr", "archive",
    "budget", "circuit", "draft", "enzyme", "fiscal", "glacier", "history", "insight", "journal",
];

/// SplitMix64: deterministic, so every run produces the same vault.
fn mix(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn word(seed: u64) -> &'static str {
    WORDS[(mix(seed) % WORDS.len() as u64) as usize]
}

/// Body word with a Zipf-like frequency over ~20,000 distinct words, so a few
/// words are in most notes and most words are rare, as in real writing.
fn body_word(seed: u64, out: &mut String) {
    let unit = (mix(seed) >> 11) as f64 / (1u64 << 53) as f64;
    let rank = 20_000f64.powf(unit) as usize - 1;
    out.push_str(WORDS[rank % WORDS.len()]);
    let mut rest = rank / WORDS.len();
    while rest > 0 {
        out.push_str(["ra", "to", "mi", "len", "su", "vek", "no", "di"][rest % 8]);
        rest /= 8;
    }
}

fn folder(i: usize) -> String {
    match i % 100 {
        // A flat folder that holds a large share of the vault.
        0..=9 => "Inbox".into(),
        // Deep nesting.
        10..=14 => format!("Deep/a/b/c/d/e/f/g/h/i/j{}", i % 7),
        // LIKE wildcards in real folder names.
        15..=19 => format!("100%_done/q_{}", i % 50),
        _ => format!("Area {}/Topic {}", (i / 100) % 200, (i / 100) % 20_011),
    }
}

fn title(i: usize) -> String {
    let i64 = i as u64;
    match i % 200 {
        // Same title in many folders.
        0 => format!("Meeting Notes {}", i % 5),
        1 => format!("量子コンピュータ {i}"),
        2 => format!("A long title about {} and {} in the {} of {} number {i}", word(i64), word(i64 + 1), word(i64 + 2), word(i64 + 3)),
        3 => format!("🚀 Launch plan {i}"),
        _ => format!("{} {} {i}", word(i64), word(i64 ^ 0xABCD)),
    }
}

fn body(i: usize, total: usize) -> String {
    let seed = i as u64;
    let mut out = String::with_capacity(1400);
    if i % 3 == 0 {
        out.push_str(&format!("---\ntags: [topic{}]\n", mix(seed) % 3000));
        if i % 30 == 0 {
            out.push_str(&format!("aliases: [alias {i}]\n"));
        }
        out.push_str("---\n");
    }
    out.push_str(&format!("# {}\n\n", title(i)));
    // About 1 note in 5,000 is large.
    let paragraphs = if i % 5000 == 17 { 1500 } else { 3 + (mix(seed ^ 7) % 5) as usize };
    for p in 0..paragraphs {
        if p == 2 {
            out.push_str("## Details\n\n");
        }
        for w in 0..24u64 {
            body_word(seed.wrapping_mul(1_000_003).wrapping_add(p as u64 * 977 + w), &mut out);
            out.push(' ');
        }
        out.push_str("\n\n");
    }
    // Two or three links per note; a few notes become hubs.
    for l in 0..(2 + mix(seed ^ 3) % 2) {
        let r = mix(seed ^ (l << 40));
        let target = if r % 10 == 0 { (r >> 8) as usize % 50 } else { (r >> 8) as usize % total };
        out.push_str(&format!("See [[{}]].\n", title(target)));
    }
    // A plain mention of another note's title, not linked.
    out.push_str(&format!("Compare with {} today.\n", title(mix(seed ^ 11) as usize % total)));
    out
}

fn note_path(root: &Path, i: usize) -> PathBuf {
    // Folder + index keeps paths unique even when titles repeat.
    let name = if i % 200 == 0 { format!("Meeting Notes {}", i % 5) } else { title(i) };
    let dir = if i % 200 == 0 { format!("{}/m{i}", folder(i)) } else { folder(i) };
    root.join(dir).join(format!("{name}.md"))
}

fn generate(root: &Path, total: usize) {
    let marker = root.with_extension("ready");
    if std::fs::read_to_string(&marker).is_ok_and(|v| v == total.to_string()) {
        return;
    }
    let threads = 8;
    std::thread::scope(|scope| {
        for t in 0..threads {
            scope.spawn(move || {
                for i in (t..total).step_by(threads) {
                    let path = note_path(root, i);
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    let mut f = std::fs::File::create(&path).unwrap();
                    f.write_all(body(i, total).as_bytes()).unwrap();
                }
            });
        }
    });
    std::fs::write(marker, total.to_string()).unwrap();
}

/// (current, peak) working set in MB.
#[cfg(windows)]
fn memory_mb() -> (usize, usize) {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        GetProcessMemoryInfo(GetCurrentProcess(), &mut c, size);
        (c.WorkingSetSize >> 20, c.PeakWorkingSetSize >> 20)
    }
}
#[cfg(not(windows))]
fn memory_mb() -> (usize, usize) {
    (0, 0)
}

/// Runs `f` `runs` times and prints the first, median and p95 time.
fn timed<T>(notes: usize, name: &str, runs: usize, mut f: impl FnMut(usize) -> T) -> T {
    let mut times = Vec::with_capacity(runs);
    let mut last = None;
    for run in 0..runs {
        let start = Instant::now();
        last = Some(f(run));
        times.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let first = times[0];
    times.sort_by(f64::total_cmp);
    let p95 = times[((times.len() * 95).div_ceil(100)).clamp(1, times.len()) - 1];
    let (now, peak) = memory_mb();
    println!(
        "BENCH notes={notes} step={name} runs={runs} first_ms={first:.1} median_ms={:.1} p95_ms={p95:.1} rss_mb={now} peak_mb={peak}",
        times[times.len() / 2]
    );
    last.unwrap()
}

#[test]
#[ignore = "large-vault benchmark; set PRISM_BENCH_DIR and run explicitly"]
fn scale_bench() {
    let dir = PathBuf::from(std::env::var("PRISM_BENCH_DIR").expect("set PRISM_BENCH_DIR"));
    let n: usize = std::env::var("PRISM_BENCH_NOTES").ok().and_then(|v| v.parse().ok()).unwrap_or(10_000);
    let vault = dir.join(format!("vault-{n}"));
    let db_file = dir.join(format!("bench-{n}.sqlite"));
    std::fs::create_dir_all(&vault).unwrap();
    timed(n, "generate", 1, |_| generate(&vault, n));

    let keep = std::env::var("PRISM_BENCH_KEEP_DB").is_ok_and(|v| v == "1");
    if !keep {
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", db_file.display()));
        }
    }
    let root = crate::path_util::resolve_vault_root(&vault).unwrap();
    let conn = timed(n, "open_db", 1, |_| crate::db::Database::open(&db_file).unwrap().conn);
    let vault_id = crate::knowledge::vault(&conn, &root).unwrap();
    let scope = Scope { vault_id: vault_id.clone(), root: root.clone(), generation: "bench".into() };
    let root_key = crate::vault_tree::vault_root_key(&root);

    if !keep {
        let start = Instant::now();
        timed(n, "first_index", 1, |_| {
            crate::engine::indexer::index_vault_with_conn(&root, &conn, &scope, None).unwrap().total_notes
        });
        println!("BENCH notes={n} step=index_rate notes_per_s={:.0}", n as f64 / start.elapsed().as_secs_f64());
    }
    timed(n, "reindex_unchanged", 1, |_| {
        crate::engine::indexer::index_vault_with_conn(&root, &conn, &scope, None).unwrap().total_notes
    });

    // What the app does in the background after indexing.
    timed(n, "deferred_indexes", 1, |_| {
        let disk = crate::knowledge::schema::DiskSpace::default();
        crate::knowledge::schema::run_deferred_index_build(&conn, &vault_id, disk, |_| {}).unwrap();
    });
    timed(n, "edge_targets", 1, |_| {
        crate::knowledge::schema::run_edge_targets(&conn, &vault_id, 500, || true, |_| {}).unwrap();
    });
    timed(n, "resolved_edges", 1, |_| {
        crate::resolver::rebuild_resolved_edges(&conn, &vault_id, &root, None, 500).unwrap()
    });

    let router = crate::relocation::PathRouter::default();
    timed(n, "open_known_vault", 10, |_| {
        let conn = crate::db::Database::open(&db_file).unwrap().conn;
        let id = crate::knowledge::vault(&conn, &root).unwrap();
        assert!(!crate::vault_tree::first_index_pending(&conn, &id));
        crate::vault_tree::snapshot_from_db(&conn, &root, &root_key, &router, "", 0, 500).unwrap()
    });
    let page = |folder: &str, offset: usize| {
        crate::vault_tree::snapshot_from_db(&conn, &root, &root_key, &router, folder, offset, 500).unwrap()
    };
    let snapshot = timed(n, "tree_root_page", 20, |_| page("", 0));
    assert_eq!(snapshot.total_notes, n, "every generated note must be indexed");
    timed(n, "tree_flat_folder_page", 20, |_| page("Inbox", 0));
    timed(n, "tree_flat_folder_last_page", 5, |_| page("Inbox", (n / 10).saturating_sub(700)));

    let search = |text: &str| {
        let query = crate::knowledge::search::SearchQuery { text: text.into(), limit: 50, ..Default::default() };
        crate::knowledge::search::lexical(&conn, &vault_id, &query).unwrap().len()
    };
    let queries = ["a", "pr", "amber", "granite harbor", "cobaltrato", "meeting notes", "量子", "topic42", "zzzznotfound"];
    for query in queries {
        timed(n, &format!("search[{query}]"), 3, |_| search(query));
    }

    let path_of = |i: usize| crate::path_util::path_id(&note_path(&root, i));
    timed(n, "backlinks_hub", 3, |_| crate::knowledge::search::backlinks(&conn, &vault_id, &path_of(4)).unwrap().len());
    timed(n, "backlinks_plain", 5, |i| {
        crate::knowledge::search::backlinks(&conn, &vault_id, &path_of(1000 + i * 7 + 5)).unwrap().len()
    });
    timed(n, "save_note", 10, |i| {
        let p = path_of(2000 + i * 13 + 5);
        crate::knowledge::sync(&conn, &vault_id, &p, &format!("{}\nedited {i}\n", body(2005 + i * 13, n))).unwrap();
    });
    timed(n, "outgoing_mentions", 10, |i| {
        let at = 3000 + i * 17 + 5;
        crate::linker::mentions::scan_mentions(&conn, &vault_id, &path_of(at), &body(at, n), 500).unwrap().len()
    });
    timed(n, "incoming_mentions", 10, |i| {
        crate::linker::mentions::incoming_mentions(&conn, &scope, &path_of(1500 + i * 19 + 5), 500).unwrap().items.len()
    });
    timed(n, "title_lookup", 10, |i| {
        crate::resolver::notes_by_title(&conn, &vault_id, &root, &title(1200 + i * 11 + 5), 50).unwrap().len()
    });
    timed(n, "graph_neighborhood", 5, |i| {
        let active = Some(path_of(1000 + i * 7 + 5));
        crate::graph_api::get_graph_neighborhood_impl(&conn, &vault_id, &root, None, active, None, Some(300), Some(false))
            .unwrap()
            .nodes
            .len()
    });
    let bytes = timed(n, "graph_binary", 2, |_| {
        crate::graph_api::graph_binary_bytes(&conn, &vault_id, &root, None, true, false).unwrap().len()
    });
    println!("BENCH notes={n} step=graph_binary_mb value={}", bytes >> 20);
    timed(n, "topic_groups", 1, |_| crate::db::get_topic_groups(&conn).unwrap().len());
    timed(n, "linker_dictionary", 1, |_| {
        crate::linker::NoteLinker::new(crate::knowledge::dictionary(&conn, &vault_id).unwrap());
    });
    let graph = timed(n, "graph_payload", 1, |_| {
        crate::db::get_graph_for_vault(&conn, &vault_id, Some(&root), None).unwrap()
    });
    let json = timed(n, "graph_json", 1, |_| serde_json::to_vec(&graph).unwrap().len());
    let db_mb = std::fs::metadata(&db_file).map(|m| m.len() >> 20).unwrap_or(0);
    println!("BENCH notes={n} step=sizes db_mb={db_mb} graph_json_mb={}", json >> 20);
}
