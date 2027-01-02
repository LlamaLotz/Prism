use rusqlite::{params, Connection};
use std::collections::HashMap;

use super::binary::{
    decode_prn1, encode_prn1, fnv1a_32, query_hover_meta_items, validate_hover_request,
    FLAG_CACHED_READY, FLAG_GEMMA_AVAILABLE, FLAG_GEOMETRIC_FALLBACK, PRN1_FORMAT_VERSION,
    PRN1_HEADER_BYTES, PRN1_MAGIC,
};
use super::cache::{
    build_snapshot_and_payload, compute_state_fingerprint, inspect_cache_state,
    load_gemma_block_vectors, load_gemma_note_vectors, resolve_active_note_index,
    write_projection_batches, NoteCoordRow, ProjectionMeta,
};
use super::umap::{
    build_thread_pool, project_blocks, project_notes, slice_and_normalize_f32,
    validate_matryoshka_dim, SplitMix64, BLOCK_SATELLITE_RADIUS,
};
use crate::structure::gemma;

fn setup_test_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE notes (id TEXT PRIMARY KEY, title TEXT);
         CREATE TABLE embeddings (
             note_id TEXT PRIMARY KEY,
             vector BLOB NOT NULL,
             updated_at INTEGER
         );
         CREATE TABLE block_embeddings (
             note_id TEXT NOT NULL,
             block_id TEXT NOT NULL,
             text TEXT NOT NULL,
             vector BLOB NOT NULL,
             updated_at INTEGER,
             PRIMARY KEY (note_id, block_id)
         );",
    )
    .unwrap();
    crate::knowledge::schema::migrate(&conn).unwrap();
    // Add vectors.rs optional columns on block_vectors_i8 to mirror upgraded DBs.
    crate::engine::vectors::ensure_columns(&conn).unwrap();
    conn
}

fn encode_f32_blob(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn make_768_vec(seed: u64, cluster_axis: usize) -> Vec<f32> {
    let mut rng = SplitMix64::new(seed);
    let mut v: Vec<f32> = (0..gemma::DIMENSIONS)
        .map(|i| {
            let noise = (rng.next_f32() * 2.0 - 1.0) * 0.08;
            if i / 40 == cluster_axis {
                1.0 + noise
            } else {
                noise
            }
        })
        .collect();
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    for x in &mut v {
        *x /= norm;
    }
    v
}

#[test]
fn excludes_bge_and_stale_signature_rows() {
    let conn = setup_test_db();
    conn.execute("INSERT INTO knowledge_vaults(id, root) VALUES ('v1', 'C:/Vault')", [])
        .unwrap();

    // 1. Valid Gemma note + i8 block + f32 block fallback
    let gemma_vec = encode_f32_blob(&make_768_vec(1, 0));
    let (scale, i8_vec) = crate::engine::vectors::quantize(&make_768_vec(2, 0));
    let f32_block_vec = encode_f32_blob(&make_768_vec(3, 0));

    conn.execute(
        "INSERT INTO knowledge_notes(id, vault_id, path, title, hash, parent_rel, mtime_ns)
         VALUES ('n-gemma', 'v1', 'C:/Vault/Alpha/Gemma.md', 'Gemma Note', 'h1', 'Alpha', 1700000000000000000)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO embeddings(note_id, vector) VALUES ('C:/Vault/Alpha/Gemma.md', ?1)",
        params![gemma_vec],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_embedding_provenance(path, kind, hash, model)
         VALUES ('C:/Vault/Alpha/Gemma.md', 'note', 'h1', ?1)",
        params![gemma::MODEL_SIGNATURE],
    )
    .unwrap();

    // Blocks for valid note
    conn.execute(
        "INSERT INTO knowledge_blocks(id, note_id, anchor, text, kind, heading_path, hash, ordinal, start_line, end_line)
         VALUES ('b-i8', 'n-gemma', 'sec-a', 'SECRET_BODY_SENTINEL', 'paragraph', '[\"Intro\"]', 'bh1', 0, 10, 12)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_chunk_blocks(note_id, chunk_id, block_id, input_hash, model)
         VALUES ('n-gemma', 'chunk-i8', 'b-i8', 'bh1', ?1)",
        params![gemma::MODEL_SIGNATURE],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO block_vectors_i8(note_id, block_id, scale, vector, source_hash)
         VALUES ('C:/Vault/Alpha/Gemma.md', 'chunk-i8', ?1, ?2, 'bh-note')",
        params![scale as f64, i8_vec],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_embedding_provenance(path, kind, hash, model)
         VALUES ('C:/Vault/Alpha/Gemma.md', 'block_i8', 'bh-note', ?1)",
        params![gemma::MODEL_SIGNATURE],
    )
    .unwrap();

    // Valid f32 block fallback
    conn.execute(
        "INSERT INTO knowledge_blocks(id, note_id, anchor, text, kind, heading_path, hash, ordinal, start_line, end_line)
         VALUES ('b-f32', 'n-gemma', 'sec-b', 'ANOTHER_SECRET', 'paragraph', '[\"Body\"]', 'bh2', 1, 20, 22)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_chunk_blocks(note_id, chunk_id, block_id, input_hash, model)
         VALUES ('n-gemma', 'chunk-f32', 'b-f32', 'bh2', ?1)",
        params![gemma::MODEL_SIGNATURE],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO block_embeddings(note_id, block_id, text, vector)
         VALUES ('C:/Vault/Alpha/Gemma.md', 'chunk-f32', 'EMBED_SECRET', ?1)",
        params![f32_block_vec],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_embedding_provenance(path, kind, hash, model)
         VALUES ('C:/Vault/Alpha/Gemma.md', 'block', 'bh-f32', ?1)",
        params![gemma::MODEL_SIGNATURE],
    )
    .unwrap();

    // 2. BGE fallback note + blocks
    let bge_sig = "Qdrant/bge-base-en-v1.5-onnx-Q:768:max512:v1";
    conn.execute(
        "INSERT INTO knowledge_notes(id, vault_id, path, title, hash, parent_rel)
         VALUES ('n-bge', 'v1', 'C:/Vault/Legacy/BGE.md', 'BGE Note', 'hb', 'Legacy')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO embeddings(note_id, vector) VALUES ('C:/Vault/Legacy/BGE.md', ?1)",
        params![gemma_vec],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_embedding_provenance(path, kind, hash, model)
         VALUES ('C:/Vault/Legacy/BGE.md', 'note', 'hb', ?1)",
        params![bge_sig],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_blocks(id, note_id, text, kind, heading_path, hash, ordinal, start_line, end_line)
         VALUES ('b-bge', 'n-bge', 'bge text', 'paragraph', '[]', 'bhb', 0, 1, 2)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_chunk_blocks(note_id, chunk_id, block_id, input_hash, model)
         VALUES ('n-bge', 'chunk-bge', 'b-bge', 'bhb', ?1)",
        params![bge_sig],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO block_embeddings(note_id, block_id, text, vector)
         VALUES ('C:/Vault/Legacy/BGE.md', 'chunk-bge', 'bge text', ?1)",
        params![f32_block_vec],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_embedding_provenance(path, kind, hash, model)
         VALUES ('C:/Vault/Legacy/BGE.md', 'block', 'bhb', ?1)",
        params![bge_sig],
    )
    .unwrap();

    // 3. Stale EmbeddingGemma signature note + wrong vector length note
    conn.execute(
        "INSERT INTO knowledge_notes(id, vault_id, path, title, hash, parent_rel)
         VALUES ('n-stale', 'v1', 'C:/Vault/Legacy/Stale.md', 'Stale Note', 'hs', 'Legacy')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO embeddings(note_id, vector) VALUES ('C:/Vault/Legacy/Stale.md', ?1)",
        params![gemma_vec],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_embedding_provenance(path, kind, hash, model)
         VALUES ('C:/Vault/Legacy/Stale.md', 'note', 'hs', 'embeddinggemma-300m:v2-old')",
        [],
    )
    .unwrap();

    // Stale i8 block with mismatched source_hash
    conn.execute(
        "INSERT INTO knowledge_notes(id, vault_id, path, title, hash, parent_rel)
         VALUES ('n-i8-stale', 'v1', 'C:/Vault/Legacy/I8Stale.md', 'I8 Stale', 'hi8', 'Legacy')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO embeddings(note_id, vector) VALUES ('C:/Vault/Legacy/I8Stale.md', ?1)",
        params![encode_f32_blob(&vec![0.1f32; 512])], // wrong byte length
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_embedding_provenance(path, kind, hash, model)
         VALUES ('C:/Vault/Legacy/I8Stale.md', 'note', 'hi8', ?1)",
        params![gemma::MODEL_SIGNATURE],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_blocks(id, note_id, text, kind, heading_path, hash, ordinal, start_line, end_line)
         VALUES ('b-i8-mismatch', 'n-gemma', 'mismatched', 'paragraph', '[]', 'bm', 2, 30, 31)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_chunk_blocks(note_id, chunk_id, block_id, input_hash, model)
         VALUES ('n-gemma', 'chunk-i8-mismatch', 'b-i8-mismatch', 'bm', ?1)",
        params![gemma::MODEL_SIGNATURE],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO block_vectors_i8(note_id, block_id, scale, vector, source_hash)
         VALUES ('C:/Vault/Alpha/Gemma.md', 'chunk-i8-mismatch', ?1, ?2, 'WRONG-HASH')",
        params![scale as f64, i8_vec],
    )
    .unwrap();

    let notes = load_gemma_note_vectors(&conn, "v1", 256).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].note_uid, "n-gemma");
    assert_eq!(notes[0].vector.len(), 256);

    let mut note_uid_to_idx = HashMap::new();
    note_uid_to_idx.insert("n-gemma".to_string(), 0);
    let blocks = load_gemma_block_vectors(&conn, "v1", &note_uid_to_idx, 256).unwrap();
    let block_ids: Vec<&str> = blocks.iter().map(|(_, id, _)| id.as_str()).collect();
    assert_eq!(block_ids, vec!["b-i8", "b-f32"]);
}

#[test]
fn cached_reopen_produces_valid_prn1_without_onnx() {
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("prism_vault.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE notes (id TEXT PRIMARY KEY, title TEXT);
         CREATE TABLE embeddings (note_id TEXT PRIMARY KEY, vector BLOB NOT NULL, updated_at INTEGER);
         CREATE TABLE block_embeddings (note_id TEXT NOT NULL, block_id TEXT NOT NULL, text TEXT NOT NULL, vector BLOB NOT NULL, updated_at INTEGER, PRIMARY KEY (note_id, block_id));",
    )
    .unwrap();
    crate::knowledge::schema::migrate(&conn).unwrap();
    conn.execute("INSERT INTO knowledge_vaults(id, root) VALUES ('v1', 'C:/Vault')", [])
        .unwrap();

    for i in 0..5 {
        let uid = format!("note-{i}");
        let path = format!("C:/Vault/Research/Note{i}.md");
        let hash = format!("hash-{i}");
        let v = encode_f32_blob(&make_768_vec(100 + i, i as usize % 3));
        conn.execute(
            "INSERT INTO knowledge_notes(id, vault_id, path, title, hash, parent_rel, mtime_ns)
             VALUES (?1, 'v1', ?2, ?3, ?4, 'Research', 1700000100000000000)",
            params![uid, path, format!("Note {i}"), hash],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO embeddings(note_id, vector) VALUES (?1, ?2)",
            params![path, v],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO knowledge_embedding_provenance(path, kind, hash, model)
             VALUES (?1, 'note', ?2, ?3)",
            params![path, hash, gemma::MODEL_SIGNATURE],
        )
        .unwrap();
    }

    let notes = load_gemma_note_vectors(&conn, "v1", 256).unwrap();
    let pool = build_thread_pool().unwrap();
    let vecs: Vec<Vec<f32>> = notes.iter().map(|n| n.vector.clone()).collect();
    let proj = project_notes(&vecs, 256, &pool, |_| {});
    let note_rows: Vec<NoteCoordRow> = notes
        .iter()
        .zip(proj.coords.iter())
        .map(|(n, c)| NoteCoordRow {
            note_uid: n.note_uid.clone(),
            x: c[0],
            y: c[1],
            z: c[2],
            source_hash: n.source_hash.clone(),
        })
        .collect();
    let fp_pairs: Vec<(String, String)> = notes
        .iter()
        .map(|n| (n.note_uid.clone(), n.source_hash.clone()))
        .collect();
    let meta = ProjectionMeta {
        model_signature: gemma::MODEL_SIGNATURE.to_string(),
        proj_version: 7,
        matryoshka_dim: 256,
        layout_kind: proj.layout_kind.to_string(),
        embedded_note_count: notes.len() as u32,
        embedded_block_count: 0,
        state_fingerprint: compute_state_fingerprint(gemma::MODEL_SIGNATURE, 256, &fp_pairs),
        computed_at: 1700000200,
    };
    drop(conn);

    write_projection_batches(
        || Connection::open(&db_path).map_err(|e| e.to_string()),
        "v1",
        &meta,
        &note_rows,
        &[],
    )
    .unwrap();

    // Simulate fresh reopen: open SQLite directly, zero ONNX session.
    let reopened = Connection::open(&db_path).unwrap();
    let inspection = inspect_cache_state(&reopened, "v1", None).unwrap();
    assert!(!inspection.stale);
    assert!(inspection.gemma_available);

    let (snapshot, payload) =
        build_snapshot_and_payload(&reopened, "v1", "C:/Vault", &inspection, false, false).unwrap();
    assert_eq!(snapshot.projection_version, 7);
    assert_eq!(snapshot.note_uids.len(), 5);

    let bytes = encode_prn1(&payload).unwrap();
    let decoded = decode_prn1(&bytes).unwrap();
    assert_eq!(decoded.header.projection_version, 7);
    assert_eq!(decoded.header.note_count, 5);
    assert_eq!(decoded.header.block_count, 0);
    assert_eq!(decoded.header.folder_count, 1);
    assert_eq!(decoded.header.matryoshka_dim, 256);
    assert_ne!(decoded.header.flags & FLAG_CACHED_READY, 0);
    assert_ne!(decoded.header.flags & FLAG_GEMMA_AVAILABLE, 0);
    assert_ne!(decoded.header.flags & FLAG_GEOMETRIC_FALLBACK, 0);
    assert_eq!(decoded.note_folder_hash[0], fnv1a_32("Research"));
}

#[test]
fn small_vault_uses_geometric_fallback_with_finite_unit_coords() {
    let pool = build_thread_pool().unwrap();
    let vectors: Vec<Vec<f32>> = (0..12)
        .map(|i| {
            let blob = encode_f32_blob(&make_768_vec(200 + i, i as usize % 4));
            slice_and_normalize_f32(&blob, 256).unwrap()
        })
        .collect();
    let out = project_notes(&vectors, 256, &pool, |_| {});
    assert_eq!(out.layout_kind, "geometric_fallback");
    assert_eq!(out.coords.len(), 12);
    for c in &out.coords {
        for &axis in c {
            assert!(axis.is_finite(), "coord must be finite: {axis}");
            assert!((-1.0..=1.0).contains(&axis), "coord out of [-1, 1]: {axis}");
        }
    }
}

#[test]
fn three_cluster_768d_truncated_to_256d_separates_in_umap() {
    let pool = build_thread_pool().unwrap();
    let mut vectors = Vec::new();
    let mut labels = Vec::new();
    for cluster in 0..3 {
        for i in 0..18 {
            let blob = encode_f32_blob(&make_768_vec(1000 + (cluster * 100 + i) as u64, cluster * 4));
            vectors.push(slice_and_normalize_f32(&blob, 256).unwrap());
            labels.push(cluster);
        }
    }

    let out = project_notes(&vectors, 256, &pool, |_| {});
    assert_eq!(out.layout_kind, "umap");
    assert_eq!(out.coords.len(), 54);
    for c in &out.coords {
        for &axis in c {
            assert!(axis.is_finite());
            assert!((-1.0..=1.0).contains(&axis));
        }
    }

    let mut intra_sum = 0.0f64;
    let mut intra_cnt = 0usize;
    let mut inter_sum = 0.0f64;
    let mut inter_cnt = 0usize;
    for i in 0..out.coords.len() {
        for j in (i + 1)..out.coords.len() {
            let dx = (out.coords[i][0] - out.coords[j][0]) as f64;
            let dy = (out.coords[i][1] - out.coords[j][1]) as f64;
            let dz = (out.coords[i][2] - out.coords[j][2]) as f64;
            let d = (dx * dx + dy * dy + dz * dz).sqrt();
            if labels[i] == labels[j] {
                intra_sum += d;
                intra_cnt += 1;
            } else {
                inter_sum += d;
                inter_cnt += 1;
            }
        }
    }
    let mean_intra = intra_sum / intra_cnt as f64;
    let mean_inter = inter_sum / inter_cnt as f64;
    assert!(
        mean_intra < 0.5 * mean_inter,
        "expected well-separated UMAP clusters: mean_intra={mean_intra:.4}, mean_inter={mean_inter:.4}"
    );

    // Also verify block satellite offsets stay bounded within BLOCK_SATELLITE_RADIUS.
    let block_vec = vectors[0].clone();
    let offsets = project_blocks(
        &out.coords,
        &vectors,
        &out.knn,
        &[(0, "blk-1".to_string(), block_vec)],
    );
    let r = (offsets[0][0].powi(2) + offsets[0][1].powi(2) + offsets[0][2].powi(2)).sqrt();
    assert!(r <= BLOCK_SATELLITE_RADIUS + 1e-5, "satellite radius {r} exceeded bound");
}

#[test]
fn rename_and_move_preserve_cached_coords_and_update_live_metadata() {
    let conn = setup_test_db();
    conn.execute("INSERT INTO knowledge_vaults(id, root) VALUES ('v1', 'C:/Vault')", [])
        .unwrap();
    conn.execute(
        "INSERT INTO knowledge_notes(id, vault_id, path, title, hash, parent_rel, mtime_ns)
         VALUES ('uuid-1', 'v1', 'C:/Vault/OldFolder/OldTitle.md', 'OldTitle', 'h1', 'OldFolder', 1700000000000000000)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO neural_projection_meta(vault_id, model_signature, proj_version, matryoshka_dim, layout_kind, embedded_note_count, embedded_block_count, state_fingerprint, computed_at)
         VALUES ('v1', ?1, 3, 256, 'geometric_fallback', 1, 0, 'fp', 1700000000)",
        params![gemma::MODEL_SIGNATURE],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO neural_note_coords(vault_id, note_uid, x, y, z, source_hash)
         VALUES ('v1', 'uuid-1', 0.25, -0.5, 0.75, 'h1')",
        [],
    )
    .unwrap();

    // Rename & move the note without touching neural_note_coords.
    conn.execute(
        "UPDATE knowledge_notes SET path = 'C:/Vault/NewFolder/NewTitle.md', title = 'NewTitle', parent_rel = 'NewFolder'
         WHERE id = 'uuid-1'",
        [],
    )
    .unwrap();

    let inspection = inspect_cache_state(&conn, "v1", None).unwrap();
    let (snapshot, payload) =
        build_snapshot_and_payload(&conn, "v1", "C:/Vault", &inspection, false, false).unwrap();

    assert_eq!(payload.note_xyz, vec![0.25, -0.5, 0.75]);
    assert_eq!(snapshot.folders.len(), 1);
    assert_eq!(snapshot.folders[0].path, "NewFolder");
    assert_eq!(snapshot.folders[0].name, "NewFolder");
    assert_eq!(
        resolve_active_note_index(&snapshot, "C:/Vault", Some("NewFolder/NewTitle.md")),
        Some(0)
    );
    assert_eq!(
        resolve_active_note_index(&snapshot, "C:/Vault", Some("C:/Vault/OldFolder/OldTitle.md")),
        None
    );

    let hover = query_hover_meta_items(&conn, "v1", &snapshot.note_uids, &[], "note", &[0]).unwrap();
    assert_eq!(hover.len(), 1);
    assert_eq!(hover[0].title, "NewTitle");
    assert_eq!(hover[0].folder, "NewFolder");
    assert_eq!(hover[0].note_path, "C:/Vault/NewFolder/NewTitle.md");
}

#[test]
fn hover_meta_never_exposes_block_or_embedding_body_text() {
    let conn = setup_test_db();
    let sentinel_kb = "PRIVACY_SENTINEL_KB_TEXT_998877";
    let sentinel_emb = "PRIVACY_SENTINEL_EMBED_TEXT_445566";

    conn.execute("INSERT INTO knowledge_vaults(id, root) VALUES ('v1', 'C:/Vault')", [])
        .unwrap();
    conn.execute(
        "INSERT INTO knowledge_notes(id, vault_id, path, title, hash, parent_rel, mtime_ns)
         VALUES ('n1', 'v1', 'C:/Vault/Journal/Entry.md', 'Entry', 'h1', 'Journal', 1700000500000000000)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO knowledge_blocks(id, note_id, anchor, text, kind, heading_path, hash, ordinal, start_line, end_line)
         VALUES ('blk-1', 'n1', 'my-anchor', ?1, 'paragraph', '[\"Journal\", \"Morning\"]', 'bh', 0, 42, 48)",
        params![sentinel_kb],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO block_embeddings(note_id, block_id, text, vector)
         VALUES ('C:/Vault/Journal/Entry.md', 'chunk-1', ?1, X'00')",
        params![sentinel_emb],
    )
    .unwrap();

    let note_items =
        query_hover_meta_items(&conn, "v1", &["n1".to_string()], &[], "note", &[0]).unwrap();
    let note_json = serde_json::to_string(&note_items).unwrap();
    assert!(!note_json.contains(sentinel_kb));
    assert!(!note_json.contains(sentinel_emb));
    assert!(note_items[0].block_heading.is_none());
    assert!(note_items[0].block_anchor.is_none());
    assert!(note_items[0].block_line.is_none());

    let block_items = query_hover_meta_items(
        &conn,
        "v1",
        &["n1".to_string()],
        &[("blk-1".to_string(), 0)],
        "block",
        &[0],
    )
    .unwrap();
    let block_json = serde_json::to_string(&block_items).unwrap();
    assert!(!block_json.contains(sentinel_kb));
    assert!(!block_json.contains(sentinel_emb));
    assert_eq!(block_items[0].block_heading.as_deref(), Some("Journal > Morning"));
    assert_eq!(block_items[0].block_anchor.as_deref(), Some("my-anchor"));
    assert_eq!(block_items[0].block_line, Some(42));
}

#[test]
fn prn1_round_trip_with_and_without_blocks() {
    use super::binary::{NeuralProjectionHeader, NeuralProjectionPayload};

    let without_blocks = NeuralProjectionPayload {
        header: NeuralProjectionHeader {
            projection_version: 42,
            note_count: 2,
            block_count: 0,
            folder_count: 2,
            total_vault_notes: 10,
            embedded_note_count: 2,
            flags: FLAG_CACHED_READY | FLAG_GEMMA_AVAILABLE,
            matryoshka_dim: 256,
            computed_at_sec: 1798853974,
        },
        note_xyz: vec![0.1, -0.2, 0.3, -0.4, 0.5, -0.6],
        note_folder_idx: vec![0, 1],
        note_folder_hash: vec![fnv1a_32("A"), fnv1a_32("B")],
        note_timestamp_sec: vec![100, 200],
        note_degree: vec![3, 7],
        block_parent_idx: Vec::new(),
        block_delta_xyz: Vec::new(),
    };
    let bytes_no_blocks = encode_prn1(&without_blocks).unwrap();
    assert_eq!(&bytes_no_blocks[0..4], &PRN1_MAGIC);
    assert_eq!(
        u32::from_le_bytes(bytes_no_blocks[4..8].try_into().unwrap()),
        PRN1_FORMAT_VERSION
    );
    assert_eq!(bytes_no_blocks.len(), PRN1_HEADER_BYTES + (6 + 2 + 2 + 2 + 2) * 4);
    assert_eq!(decode_prn1(&bytes_no_blocks).unwrap(), without_blocks);

    let mut with_blocks = without_blocks.clone();
    with_blocks.header.block_count = 2;
    with_blocks.header.matryoshka_dim = 128;
    with_blocks.block_parent_idx = vec![0, 1];
    with_blocks.block_delta_xyz = vec![0.01, -0.02, 0.03, -0.01, 0.02, -0.03];
    let bytes_blocks = encode_prn1(&with_blocks).unwrap();
    assert_eq!(
        bytes_blocks.len(),
        PRN1_HEADER_BYTES + (6 + 2 + 2 + 2 + 2 + 2 + 6) * 4
    );
    assert_eq!(decode_prn1(&bytes_blocks).unwrap(), with_blocks);
}

#[test]
fn validates_matryoshka_dim_and_hover_inputs() {
    assert_eq!(validate_matryoshka_dim(None).unwrap(), 256);
    assert_eq!(validate_matryoshka_dim(Some(128)).unwrap(), 128);
    assert_eq!(validate_matryoshka_dim(Some(256)).unwrap(), 256);
    assert!(validate_matryoshka_dim(Some(64))
        .unwrap_err()
        .starts_with("INVALID_INPUT: matryoshkaDim must be 128 or 256"));
    assert!(validate_matryoshka_dim(Some(768))
        .unwrap_err()
        .starts_with("INVALID_INPUT:"));

    assert!(validate_hover_request("note", &[0, 1]).is_ok());
    assert!(validate_hover_request("block", &[0; 64]).is_ok());
    assert!(validate_hover_request("folder", &[0])
        .unwrap_err()
        .starts_with("INVALID_INPUT:"));
    assert!(validate_hover_request("note", &[0; 65])
        .unwrap_err()
        .starts_with("INVALID_INPUT: indices must contain at most 64 items"));
}

#[test]
fn neural_cache_tables_have_no_foreign_keys() {
    let conn = setup_test_db();
    for table in [
        "neural_projection_meta",
        "neural_note_coords",
        "neural_block_coords",
    ] {
        let fk_count: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM pragma_foreign_key_list('{table}')"),
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fk_count, 0, "{table} must have no foreign key constraints");
    }
}

#[test]
fn cached_reopen_benchmark_2k_notes_8k_blocks() {
    const NOTE_COUNT: usize = 2_000;
    const BLOCKS_PER_NOTE: usize = 4;
    const BLOCK_COUNT: usize = NOTE_COUNT * BLOCKS_PER_NOTE;
    const FOLDER_COUNT: usize = 10;

    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("prism_vault_bench.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE notes (id TEXT PRIMARY KEY, title TEXT);
         CREATE TABLE embeddings (note_id TEXT PRIMARY KEY, vector BLOB NOT NULL, updated_at INTEGER);
         CREATE TABLE block_embeddings (note_id TEXT NOT NULL, block_id TEXT NOT NULL, text TEXT NOT NULL, vector BLOB NOT NULL, updated_at INTEGER, PRIMARY KEY (note_id, block_id));",
    )
    .unwrap();
    crate::knowledge::schema::migrate(&conn).unwrap();
    crate::engine::vectors::ensure_columns(&conn).unwrap();
    conn.execute("INSERT INTO knowledge_vaults(id, root) VALUES ('v1', 'C:/Vault')", [])
        .unwrap();

    let note_vec_bytes = (gemma::DIMENSIONS * 4) as i64;
    let block_vec_bytes = gemma::DIMENSIONS as i64;

    {
        let tx = conn.unchecked_transaction().unwrap();
        let mut ins_note = tx
            .prepare(
                "INSERT INTO knowledge_notes(id, vault_id, path, title, hash, parent_rel, mtime_ns)
                 VALUES (?1, 'v1', ?2, ?3, ?4, ?5, 1700000100000000000)",
            )
            .unwrap();
        let mut ins_emb = tx
            .prepare("INSERT INTO embeddings(note_id, vector) VALUES (?1, zeroblob(?2))")
            .unwrap();
        let mut ins_prov = tx
            .prepare(
                "INSERT INTO knowledge_embedding_provenance(path, kind, hash, model)
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .unwrap();
        let mut ins_note_coord = tx
            .prepare(
                "INSERT INTO neural_note_coords(vault_id, note_uid, x, y, z, source_hash)
                 VALUES ('v1', ?1, ?2, ?3, ?4, ?5)",
            )
            .unwrap();
        let mut ins_block = tx
            .prepare(
                "INSERT INTO knowledge_blocks(id, note_id, anchor, text, kind, heading_path, hash, ordinal, start_line, end_line)
                 VALUES (?1, ?2, ?3, 'bench block text', 'paragraph', '[\"Section\"]', ?4, ?5, ?6, ?7)",
            )
            .unwrap();
        let mut ins_chunk_map = tx
            .prepare(
                "INSERT INTO knowledge_chunk_blocks(note_id, chunk_id, block_id, input_hash, model)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )
            .unwrap();
        let mut ins_block_i8 = tx
            .prepare(
                "INSERT INTO block_vectors_i8(note_id, block_id, scale, vector, source_hash)
                 VALUES (?1, ?2, 0.01, zeroblob(?3), ?4)",
            )
            .unwrap();
        let mut ins_block_coord = tx
            .prepare(
                "INSERT INTO neural_block_coords(vault_id, block_uid, note_uid, dx, dy, dz)
                 VALUES ('v1', ?1, ?2, ?3, ?4, ?5)",
            )
            .unwrap();

        for i in 0..NOTE_COUNT {
            let folder = format!("Folder{:02}", i % FOLDER_COUNT);
            let uid = format!("note-{i:04}");
            let path = format!("C:/Vault/{folder}/Note{i:04}.md");
            let title = format!("Note {i:04}");
            let hash = format!("nh-{i:04}");

            ins_note
                .execute(params![uid, path, title, hash, folder])
                .unwrap();
            ins_emb.execute(params![path, note_vec_bytes]).unwrap();
            ins_prov
                .execute(params![path, "note", hash, gemma::MODEL_SIGNATURE])
                .unwrap();
            ins_prov
                .execute(params![path, "block_i8", hash, gemma::MODEL_SIGNATURE])
                .unwrap();

            let t = i as f64 / NOTE_COUNT as f64;
            let x = (t * 2.0 - 1.0).clamp(-1.0, 1.0);
            let y = ((i % 97) as f64 / 48.0 - 1.0).clamp(-1.0, 1.0);
            let z = ((i % 53) as f64 / 26.0 - 1.0).clamp(-1.0, 1.0);
            ins_note_coord.execute(params![uid, x, y, z, hash]).unwrap();

            for b in 0..BLOCKS_PER_NOTE {
                let buid = format!("blk-{i:04}-{b}");
                let chunk_id = format!("chk-{i:04}-{b}");
                let anchor = format!("sec-{b}");
                let bhash = format!("bh-{i:04}-{b}");
                let start_line = (b as i64) * 10 + 1;
                let end_line = start_line + 8;

                ins_block
                    .execute(params![buid, uid, anchor, bhash, b as i64, start_line, end_line])
                    .unwrap();
                ins_chunk_map
                    .execute(params![uid, chunk_id, buid, bhash, gemma::MODEL_SIGNATURE])
                    .unwrap();
                ins_block_i8
                    .execute(params![path, chunk_id, block_vec_bytes, hash])
                    .unwrap();

                let off = 0.01 * (b as f64 + 1.0);
                ins_block_coord
                    .execute(params![buid, uid, off, -off * 0.5, off * 0.25])
                    .unwrap();
            }
        }

        tx.execute(
            "INSERT INTO neural_projection_meta(
                vault_id, model_signature, proj_version, matryoshka_dim, layout_kind,
                embedded_note_count, embedded_block_count, state_fingerprint, computed_at
             ) VALUES ('v1', ?1, 1, 256, 'umap', ?2, ?3, 'bench-fp', 1700000200)",
            params![gemma::MODEL_SIGNATURE, NOTE_COUNT as i64, BLOCK_COUNT as i64],
        )
        .unwrap();
        drop(ins_note);
        drop(ins_emb);
        drop(ins_prov);
        drop(ins_note_coord);
        drop(ins_block);
        drop(ins_chunk_map);
        drop(ins_block_i8);
        drop(ins_block_coord);
        tx.commit().unwrap();
    }
    drop(conn);

    // Fresh cached reopen with zero ONNX session.
    let reopened = Connection::open(&db_path).unwrap();
    let started = std::time::Instant::now();
    let inspection = inspect_cache_state(&reopened, "v1", None).unwrap();
    let (snapshot, payload) =
        build_snapshot_and_payload(&reopened, "v1", "C:/Vault", &inspection, true, false).unwrap();
    let bytes = encode_prn1(&payload).unwrap();
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "neural cached_reopen_benchmark_2k_notes_8k_blocks: {:.2} ms ({} bytes, {} notes, {} blocks, {} folders)",
        elapsed_ms,
        bytes.len(),
        payload.header.note_count,
        payload.header.block_count,
        payload.header.folder_count
    );

    let expected_bytes =
        PRN1_HEADER_BYTES + NOTE_COUNT * 24 + FOLDER_COUNT * 4 + BLOCK_COUNT * 16;
    assert!(!inspection.stale, "cached projection should not be stale");
    assert!(inspection.gemma_available, "gemma provenance should be detected");
    assert_eq!(payload.header.note_count as usize, NOTE_COUNT);
    assert_eq!(payload.header.block_count as usize, BLOCK_COUNT);
    assert_eq!(payload.header.folder_count as usize, FOLDER_COUNT);
    assert_eq!(snapshot.note_uids.len(), NOTE_COUNT);
    assert_eq!(snapshot.block_slots.len(), BLOCK_COUNT);
    assert_eq!(bytes.len(), expected_bytes);
    assert_ne!(payload.header.flags & FLAG_CACHED_READY, 0);
    assert_ne!(payload.header.flags & FLAG_GEMMA_AVAILABLE, 0);
    assert!(
        elapsed_ms < 500.0,
        "cached reopen for 2k notes + 8k blocks exceeded 500 ms budget in debug build: {elapsed_ms:.2} ms"
    );
}
