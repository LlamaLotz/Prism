//! Neural View backend: EmbeddingGemma Matryoshka 3D UMAP projection, SQLite cache, and PRN1 IPC.
//!
//! Strictly excludes BGE fallback vectors and never loads the ONNX session.

pub mod binary;
pub mod cache;
pub mod umap;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::path_util::strip_verbatim_str;
use crate::structure::gemma;

use binary::{
    encode_prn1, query_hover_meta_items, validate_hover_request, NeuralFoldersPayload,
    NeuralHoverMetaPayload,
};
use cache::{
    build_snapshot_and_payload, compute_state_fingerprint, inspect_cache_state,
    load_gemma_block_vectors, load_gemma_note_vectors, read_meta, registry,
    resolve_active_note_index, write_projection_batches, BlockCoordRow, CacheInspection, JobStatus,
    NoteCoordRow, ProjectionMeta,
};
use umap::{build_thread_pool, project_blocks, project_notes, validate_matryoshka_dim};

pub const NEURAL_PROJECTION_PROGRESS_CHANNEL: &str = "neural-projection-progress";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NeuralProjectionStatus {
    pub state: String,
    pub projection_version: u64,
    pub layout_kind: String,
    pub matryoshka_dim: u32,
    pub model_signature: String,
    pub embedded_notes: u32,
    pub embedded_blocks: u32,
    pub total_vault_notes: u32,
    pub computed_at_sec: u64,
    pub stale: bool,
    pub progress: f32,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NeuralProjectionProgressEvent {
    pub vault_path: String,
    pub state: String,
    pub projection_version: u64,
    pub layout_kind: String,
    pub embedded_notes: u32,
    pub total_vault_notes: u32,
    pub progress: f32,
    pub message: Option<String>,
}

fn normalized_vault_path(root: &std::path::Path) -> String {
    strip_verbatim_str(&root.to_string_lossy()).replace('\\', "/")
}

fn emit_progress(app: &AppHandle, event: NeuralProjectionProgressEvent) {
    let _ = app.emit(NEURAL_PROJECTION_PROGRESS_CHANNEL, event);
}

fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn status_from_inspection(
    inspection: &CacheInspection,
    job: Option<&JobStatus>,
) -> NeuralProjectionStatus {
    if let Some(j) = job.filter(|j| j.running) {
        return NeuralProjectionStatus {
            state: "computing".to_string(),
            projection_version: j.proj_version,
            layout_kind: j.layout_kind.clone(),
            matryoshka_dim: j.matryoshka_dim,
            model_signature: gemma::MODEL_SIGNATURE.to_string(),
            embedded_notes: inspection.embedded_note_count,
            embedded_blocks: inspection.embedded_block_count,
            total_vault_notes: inspection.total_vault_notes,
            computed_at_sec: inspection
                .meta
                .as_ref()
                .map(|m| m.computed_at.max(0) as u64)
                .unwrap_or(0),
            stale: inspection.stale,
            progress: j.progress.clamp(0.0, 1.0),
            message: j.message.clone(),
        };
    }

    if let Some(j) = job.filter(|j| j.state == "error") {
        return NeuralProjectionStatus {
            state: "error".to_string(),
            projection_version: inspection
                .meta
                .as_ref()
                .map(|m| m.proj_version)
                .unwrap_or(j.proj_version),
            layout_kind: inspection
                .meta
                .as_ref()
                .map(|m| m.layout_kind.clone())
                .unwrap_or_else(|| "none".to_string()),
            matryoshka_dim: inspection.desired_dim,
            model_signature: gemma::MODEL_SIGNATURE.to_string(),
            embedded_notes: inspection.embedded_note_count,
            embedded_blocks: inspection.embedded_block_count,
            total_vault_notes: inspection.total_vault_notes,
            computed_at_sec: inspection
                .meta
                .as_ref()
                .map(|m| m.computed_at.max(0) as u64)
                .unwrap_or(0),
            stale: inspection.stale,
            progress: 0.0,
            message: j.message.clone(),
        };
    }

    if !inspection.gemma_available {
        return NeuralProjectionStatus {
            state: "empty".to_string(),
            projection_version: inspection
                .meta
                .as_ref()
                .map(|m| m.proj_version)
                .unwrap_or(0),
            layout_kind: "none".to_string(),
            matryoshka_dim: inspection.desired_dim,
            model_signature: gemma::MODEL_SIGNATURE.to_string(),
            embedded_notes: 0,
            embedded_blocks: 0,
            total_vault_notes: inspection.total_vault_notes,
            computed_at_sec: 0,
            stale: false,
            progress: 0.0,
            message: None,
        };
    }

    if let Some(ref meta) = inspection.meta {
        let ready = meta.model_signature == gemma::MODEL_SIGNATURE;
        return NeuralProjectionStatus {
            state: if ready { "ready" } else { "idle" }.to_string(),
            projection_version: meta.proj_version,
            layout_kind: if ready {
                meta.layout_kind.clone()
            } else {
                "none".to_string()
            },
            matryoshka_dim: meta.matryoshka_dim,
            model_signature: gemma::MODEL_SIGNATURE.to_string(),
            embedded_notes: inspection.embedded_note_count,
            embedded_blocks: inspection.embedded_block_count,
            total_vault_notes: inspection.total_vault_notes,
            computed_at_sec: meta.computed_at.max(0) as u64,
            stale: inspection.stale,
            progress: if ready && !inspection.stale { 1.0 } else { 0.0 },
            message: None,
        };
    }

    NeuralProjectionStatus {
        state: "idle".to_string(),
        projection_version: 0,
        layout_kind: "none".to_string(),
        matryoshka_dim: inspection.desired_dim,
        model_signature: gemma::MODEL_SIGNATURE.to_string(),
        embedded_notes: inspection.embedded_note_count,
        embedded_blocks: inspection.embedded_block_count,
        total_vault_notes: inspection.total_vault_notes,
        computed_at_sec: 0,
        stale: inspection.stale,
        progress: 0.0,
        message: None,
    }
}

struct JobGuard {
    vault_id: String,
    finished: bool,
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        if !self.finished {
            if let Ok(mut reg) = registry().lock() {
                if let Some(job) = reg.jobs.get_mut(&self.vault_id) {
                    job.running = false;
                    if job.state == "computing" {
                        job.state = "error".to_string();
                        job.message = Some("Neural projection worker stopped unexpectedly".into());
                    }
                }
            }
        }
    }
}

/// Starts or joins a deduplicated background recompute job for `vault_id`.
/// Returns `true` if a new background worker was spawned.
fn maybe_spawn_recompute(
    app: AppHandle,
    vault_id: String,
    vault_root: std::path::PathBuf,
    matryoshka_dim: u32,
    next_version: u64,
    embedded_notes: u32,
    total_vault_notes: u32,
) -> bool {
    {
        let mut reg = registry().lock().unwrap_or_else(|p| p.into_inner());
        if reg
            .jobs
            .get(&vault_id)
            .is_some_and(|j| j.running)
        {
            return false;
        }
        reg.jobs.insert(
            vault_id.clone(),
            JobStatus {
                running: true,
                state: "computing".to_string(),
                proj_version: next_version,
                layout_kind: if (embedded_notes as usize) < umap::SMALL_VAULT_THRESHOLD
                    && embedded_notes > 0
                {
                    "geometric_fallback".to_string()
                } else if embedded_notes > 0 {
                    "umap".to_string()
                } else {
                    "none".to_string()
                },
                matryoshka_dim,
                embedded_notes,
                total_vault_notes,
                progress: 0.0,
                message: None,
            },
        );
    }

    let vault_path_str = normalized_vault_path(&vault_root);
    let thread_vault_id = vault_id.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("neural-proj-{}", &vault_id[..vault_id.len().min(8)]))
        .spawn(move || {
            let mut guard = JobGuard {
                vault_id: thread_vault_id.clone(),
                finished: false,
            };

            let result = run_recompute_job(
                &app,
                &thread_vault_id,
                &vault_path_str,
                matryoshka_dim as usize,
                next_version,
                embedded_notes,
                total_vault_notes,
            );

            match result {
                Ok((layout_kind, final_notes, final_total)) => {
                    guard.finished = true;
                    {
                        let mut reg = registry().lock().unwrap_or_else(|p| p.into_inner());
                        reg.jobs.insert(
                            thread_vault_id.clone(),
                            JobStatus {
                                running: false,
                                state: "ready".to_string(),
                                proj_version: next_version,
                                layout_kind: layout_kind.clone(),
                                matryoshka_dim,
                                embedded_notes: final_notes,
                                total_vault_notes: final_total,
                                progress: 1.0,
                                message: None,
                            },
                        );
                    }
                    emit_progress(
                        &app,
                        NeuralProjectionProgressEvent {
                            vault_path: vault_path_str,
                            state: "ready".to_string(),
                            projection_version: next_version,
                            layout_kind,
                            embedded_notes: final_notes,
                            total_vault_notes: final_total,
                            progress: 1.0,
                            message: None,
                        },
                    );
                }
                Err(err) => {
                    guard.finished = true;
                    {
                        let mut reg = registry().lock().unwrap_or_else(|p| p.into_inner());
                        reg.jobs.insert(
                            thread_vault_id.clone(),
                            JobStatus {
                                running: false,
                                state: "error".to_string(),
                                proj_version: next_version,
                                layout_kind: "none".to_string(),
                                matryoshka_dim,
                                embedded_notes,
                                total_vault_notes,
                                progress: 0.0,
                                message: Some(err.clone()),
                            },
                        );
                    }
                    emit_progress(
                        &app,
                        NeuralProjectionProgressEvent {
                            vault_path: vault_path_str,
                            state: "error".to_string(),
                            projection_version: next_version,
                            layout_kind: "none".to_string(),
                            embedded_notes,
                            total_vault_notes,
                            progress: 0.0,
                            message: Some(err),
                        },
                    );
                }
            }
        });

    if spawned.is_err() {
        let mut reg = registry().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(job) = reg.jobs.get_mut(&vault_id) {
            job.running = false;
            job.state = "error".to_string();
            job.message = Some("Failed to spawn neural projection thread".into());
        }
        return false;
    }

    true
}

fn run_recompute_job(
    app: &AppHandle,
    vault_id: &str,
    vault_path_str: &str,
    dim: usize,
    proj_version: u64,
    initial_embedded: u32,
    initial_total: u32,
) -> Result<(String, u32, u32), String> {
    emit_progress(
        app,
        NeuralProjectionProgressEvent {
            vault_path: vault_path_str.to_string(),
            state: "computing".to_string(),
            projection_version: proj_version,
            layout_kind: if (initial_embedded as usize) < umap::SMALL_VAULT_THRESHOLD
                && initial_embedded > 0
            {
                "geometric_fallback".to_string()
            } else {
                "umap".to_string()
            },
            embedded_notes: initial_embedded,
            total_vault_notes: initial_total,
            progress: 0.0,
            message: None,
        },
    );

    // 1. Read EmbeddingGemma vectors on a read-only pooled connection (never holds write lock).
    let (total_vault_notes, notes, blocks, note_uid_to_idx) = {
        let conn = crate::db::read_db(app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM knowledge_notes WHERE vault_id = ?1 AND deleted = 0",
                [vault_id],
                |r| r.get(0),
            )
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let notes = load_gemma_note_vectors(&conn, vault_id, dim)?;
        let note_uid_to_idx: std::collections::HashMap<String, usize> = notes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.note_uid.clone(), i))
            .collect();
        let blocks = load_gemma_block_vectors(&conn, vault_id, &note_uid_to_idx, dim)?;
        (total.max(0) as u32, notes, blocks, note_uid_to_idx)
    };
    drop(note_uid_to_idx);

    let embedded_notes = notes.len() as u32;
    let embedded_blocks = blocks.len() as u32;
    let fp_pairs: Vec<(String, String)> = notes
        .iter()
        .map(|n| (n.note_uid.clone(), n.source_hash.clone()))
        .collect();
    let state_fingerprint = compute_state_fingerprint(gemma::MODEL_SIGNATURE, dim as u32, &fp_pairs);

    if notes.is_empty() {
        let meta = ProjectionMeta {
            model_signature: gemma::MODEL_SIGNATURE.to_string(),
            proj_version,
            matryoshka_dim: dim as u32,
            layout_kind: "none".to_string(),
            embedded_note_count: 0,
            embedded_block_count: 0,
            state_fingerprint,
            computed_at: unix_now_secs(),
        };
        write_projection_batches(
            || crate::db::init_db(app).map_err(|e| format!("STORAGE_ERROR: {e}")),
            vault_id,
            &meta,
            &[],
            &[],
        )?;
        return Ok(("none".to_string(), 0, total_vault_notes));
    }

    let vectors: Vec<Vec<f32>> = notes.iter().map(|n| n.vector.clone()).collect();
    let pool = build_thread_pool()?;

    let mut last_emitted = 0.0f32;
    let output = project_notes(&vectors, dim, &pool, |p| {
        if p - last_emitted >= 0.08 || p >= 0.85 {
            last_emitted = p;
            if let Ok(mut reg) = registry().lock() {
                if let Some(job) = reg.jobs.get_mut(vault_id) {
                    job.progress = p;
                }
            }
            emit_progress(
                app,
                NeuralProjectionProgressEvent {
                    vault_path: vault_path_str.to_string(),
                    state: "computing".to_string(),
                    projection_version: proj_version,
                    layout_kind: if notes.len() < umap::SMALL_VAULT_THRESHOLD {
                        "geometric_fallback".to_string()
                    } else {
                        "umap".to_string()
                    },
                    embedded_notes,
                    total_vault_notes,
                    progress: p,
                    message: None,
                },
            );
        }
    });

    // 2. Project block satellites relative to parent note coordinates.
    let block_offsets = project_blocks(&output.coords, &vectors, &output.knn, &blocks);
    emit_progress(
        app,
        NeuralProjectionProgressEvent {
            vault_path: vault_path_str.to_string(),
            state: "computing".to_string(),
            projection_version: proj_version,
            layout_kind: output.layout_kind.to_string(),
            embedded_notes,
            total_vault_notes,
            progress: 0.92,
            message: None,
        },
    );

    let note_rows: Vec<NoteCoordRow> = notes
        .iter()
        .zip(output.coords.iter())
        .map(|(n, c)| NoteCoordRow {
            note_uid: n.note_uid.clone(),
            x: c[0],
            y: c[1],
            z: c[2],
            source_hash: n.source_hash.clone(),
        })
        .collect();

    let block_rows: Vec<BlockCoordRow> = blocks
        .iter()
        .zip(block_offsets.iter())
        .map(|((parent_idx, block_uid, _), off)| BlockCoordRow {
            block_uid: block_uid.clone(),
            note_uid: notes[*parent_idx].note_uid.clone(),
            dx: off[0],
            dy: off[1],
            dz: off[2],
        })
        .collect();

    let meta = ProjectionMeta {
        model_signature: gemma::MODEL_SIGNATURE.to_string(),
        proj_version,
        matryoshka_dim: dim as u32,
        layout_kind: output.layout_kind.to_string(),
        embedded_note_count: embedded_notes,
        embedded_block_count: embedded_blocks,
        state_fingerprint,
        computed_at: unix_now_secs(),
    };

    // 3. Commit in short batched transactions while holding `offload::writing()`.
    write_projection_batches(
        || crate::db::init_db(app).map_err(|e| format!("STORAGE_ERROR: {e}")),
        vault_id,
        &meta,
        &note_rows,
        &block_rows,
    )?;

    Ok((output.layout_kind.to_string(), embedded_notes, total_vault_notes))
}

#[tauri::command]
pub async fn get_neural_projection_binary(
    app: AppHandle,
    include_blocks: Option<bool>,
) -> Result<tauri::ipc::Response, String> {
    let want_blocks = include_blocks.unwrap_or(false);
    crate::offload::read(move || {
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before reading the neural projection".to_string())?;
        let conn = crate::db::read_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let inspection = inspect_cache_state(&conn, &scope.vault_id, None)?;

        let mut computing = registry()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .jobs
            .get(&scope.vault_id)
            .is_some_and(|j| j.running);

        if inspection.gemma_available && inspection.stale && !computing {
            let next_ver = inspection
                .meta
                .as_ref()
                .map(|m| m.proj_version + 1)
                .unwrap_or(1);
            computing = maybe_spawn_recompute(
                app.clone(),
                scope.vault_id.clone(),
                scope.root.clone(),
                inspection.desired_dim,
                next_ver,
                inspection.embedded_note_count,
                inspection.total_vault_notes,
            );
        }

        let vault_root_str = normalized_vault_path(&scope.root);
        let (snapshot, payload) = build_snapshot_and_payload(
            &conn,
            &scope.vault_id,
            &vault_root_str,
            &inspection,
            want_blocks,
            computing,
        )?;

        {
            let mut reg = registry().lock().unwrap_or_else(|p| p.into_inner());
            reg.snapshots.insert(scope.vault_id.clone(), snapshot);
        }

        let bytes = encode_prn1(&payload)?;
        Ok(tauri::ipc::Response::new(bytes))
    })
    .await
}

#[tauri::command]
pub async fn get_neural_folders(
    app: AppHandle,
    projection_version: u64,
    active_note_path: Option<String>,
) -> Result<NeuralFoldersPayload, String> {
    crate::offload::read(move || {
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before reading neural folders".to_string())?;
        let vault_root_str = normalized_vault_path(&scope.root);
        let reg = registry().lock().unwrap_or_else(|p| p.into_inner());
        let Some(snapshot) = reg.snapshots.get(&scope.vault_id) else {
            return Ok(NeuralFoldersPayload {
                stale: true,
                projection_version: 0,
                active_note_index: None,
                folders: Vec::new(),
            });
        };
        if snapshot.projection_version != projection_version {
            return Ok(NeuralFoldersPayload {
                stale: true,
                projection_version: snapshot.projection_version,
                active_note_index: None,
                folders: Vec::new(),
            });
        }
        let active_note_index =
            resolve_active_note_index(snapshot, &vault_root_str, active_note_path.as_deref());
        Ok(NeuralFoldersPayload {
            stale: false,
            projection_version: snapshot.projection_version,
            active_note_index,
            folders: snapshot.folders.clone(),
        })
    })
    .await
}

#[tauri::command]
pub async fn get_neural_hover_meta(
    app: AppHandle,
    projection_version: u64,
    kind: String,
    indices: Vec<u32>,
) -> Result<NeuralHoverMetaPayload, String> {
    validate_hover_request(&kind, &indices)?;
    crate::offload::read(move || {
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before reading neural metadata".to_string())?;
        let (note_uids, block_slots) = {
            let reg = registry().lock().unwrap_or_else(|p| p.into_inner());
            let Some(snapshot) = reg.snapshots.get(&scope.vault_id) else {
                return Ok(NeuralHoverMetaPayload {
                    stale: true,
                    items: Vec::new(),
                });
            };
            if snapshot.projection_version != projection_version {
                return Ok(NeuralHoverMetaPayload {
                    stale: true,
                    items: Vec::new(),
                });
            }
            (snapshot.note_uids.clone(), snapshot.block_slots.clone())
        };

        let conn = crate::db::read_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let items = query_hover_meta_items(
            &conn,
            &scope.vault_id,
            &note_uids,
            &block_slots,
            &kind,
            &indices,
        )?;
        Ok(NeuralHoverMetaPayload { stale: false, items })
    })
    .await
}

#[tauri::command]
pub async fn get_neural_projection_status(app: AppHandle) -> Result<NeuralProjectionStatus, String> {
    crate::offload::read(move || {
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before reading neural status".to_string())?;
        let conn = crate::db::read_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let inspection = inspect_cache_state(&conn, &scope.vault_id, None)?;
        let job = registry()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .jobs
            .get(&scope.vault_id)
            .cloned();
        Ok(status_from_inspection(&inspection, job.as_ref()))
    })
    .await
}

#[tauri::command]
pub async fn recompute_neural_projection(
    app: AppHandle,
    matryoshka_dim: Option<u32>,
) -> Result<NeuralProjectionStatus, String> {
    let dim = validate_matryoshka_dim(matryoshka_dim)? as u32;
    crate::offload::write(move || {
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before recomputing neural projection".to_string())?;
        let conn = crate::db::read_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let inspection = inspect_cache_state(&conn, &scope.vault_id, Some(dim))?;
        let prev_ver = read_meta(&conn, &scope.vault_id)?
            .map(|m| m.proj_version)
            .unwrap_or(0);
        drop(conn);

        if inspection.gemma_available {
            let next_ver = prev_ver + 1;
            maybe_spawn_recompute(
                app.clone(),
                scope.vault_id.clone(),
                scope.root.clone(),
                dim,
                next_ver,
                inspection.embedded_note_count,
                inspection.total_vault_notes,
            );
        }

        let job = registry()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .jobs
            .get(&scope.vault_id)
            .cloned();
        Ok(status_from_inspection(&inspection, job.as_ref()))
    })
    .await
}

#[cfg(test)]
mod tests;
