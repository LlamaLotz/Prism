//! Optional local primary AI assistant: `Qwen3.5-4B-Q4_K_M` GGUF weights and
//! optional `mmproj` vision projector, downloaded on demand and served through
//! a managed `llama-server` child on an ephemeral loopback port.
//!
//! Nothing here is required for the rest of Prism: status is read-only and the
//! download/start/stop commands are entirely user-driven.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};

pub const MODEL_ID: &str = "Qwen3.5-4B-Q4_K_M";
pub const WEIGHTS_FILE: &str = "Qwen3.5-4B-Q4_K_M.gguf";
pub const MMPROJ_FILE: &str = "mmproj-Qwen3.5-4B-F16.gguf";
pub const WEIGHTS_SIZE_BYTES: u64 = 3_155_509_248;
pub const MMPROJ_SIZE_BYTES: u64 = 734_003_200;
const MANIFEST_FILE: &str = "installed.json";
const WEIGHTS_URL: &str =
    "https://huggingface.co/Qwen/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-Q4_K_M.gguf";
const MMPROJ_URL: &str =
    "https://huggingface.co/Qwen/Qwen3.5-4B-GGUF/resolve/main/mmproj-Qwen3.5-4B-F16.gguf";
const DOWNLOAD_USER_AGENT: &str = "Prism/1.0 (local-llm downloader)";

// ---------------------------------------------------------------------------
// Wire types (docs/IPC_CONTRACT.md)
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LocalLlmStatus {
    pub model_id: String,
    pub installed: bool,
    pub mmproj_installed: bool,
    pub running: bool,
    pub endpoint_url: Option<String>,
    pub downloading: bool,
    pub progress: f64,
    pub size_bytes: u64,
    pub error: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LocalLlmDownloadRequest {
    #[serde(default = "default_true")]
    pub include_vision: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LocalLlmDownloadResponse {
    pub job_id: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct LocalLlmCancelDownloadResponse {
    pub ok: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct LocalLlmDeleteResponse {
    pub ok: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LocalLlmStartResponse {
    pub endpoint_url: String,
    pub model_id: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct LocalLlmStopResponse {
    pub ok: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct DownloadProgress {
    model_id: String,
    phase: String,
    downloaded_bytes: u64,
    total_bytes: u64,
    progress: f64,
    error: Option<String>,
}

// ---------------------------------------------------------------------------
// Persistent manifest
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
struct LocalManifest {
    weights_size: u64,
    weights_sha256: String,
    #[serde(default)]
    mmproj_size: Option<u64>,
    #[serde(default)]
    mmproj_sha256: Option<String>,
}

fn read_manifest(dir: &Path) -> Option<LocalManifest> {
    let raw = std::fs::read_to_string(dir.join(MANIFEST_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_manifest(dir: &Path, manifest: &LocalManifest) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let raw = serde_json::to_vec_pretty(manifest).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let path = dir.join(MANIFEST_FILE);
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, raw).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    std::fs::rename(&temporary, &path).map_err(|e| format!("STORAGE_ERROR: {e}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InstallState {
    installed: bool,
    mmproj_installed: bool,
    size_bytes: u64,
}

fn artifact_matches(path: &Path, recorded_size: Option<u64>, expected_size: u64) -> Option<u64> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let len = metadata.len();
    if len == 0 {
        return None;
    }
    if let Some(recorded) = recorded_size {
        (recorded == len).then_some(len)
    } else if len == expected_size {
        Some(len)
    } else {
        None
    }
}

fn inspect_install(dir: &Path) -> InstallState {
    let manifest = read_manifest(dir);
    let weights = artifact_matches(
        &dir.join(WEIGHTS_FILE),
        manifest.as_ref().map(|m| m.weights_size),
        WEIGHTS_SIZE_BYTES,
    );
    let mmproj = artifact_matches(
        &dir.join(MMPROJ_FILE),
        manifest.as_ref().and_then(|m| m.mmproj_size),
        MMPROJ_SIZE_BYTES,
    );
    let installed = weights.is_some();
    let mmproj_installed = installed && mmproj.is_some();
    let size_bytes = weights.unwrap_or(0) + if mmproj_installed { mmproj.unwrap_or(0) } else { 0 };
    InstallState {
        installed,
        mmproj_installed,
        size_bytes,
    }
}

/// Pure path helper shared with tests: `<cache>/local-llm/qwen3.5-4b`.
pub(crate) fn model_dir_for_cache(cache: &Path) -> PathBuf {
    cache.join("local-llm").join("qwen3.5-4b")
}

fn model_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let cache = app
        .path()
        .app_cache_dir()
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    Ok(model_dir_for_cache(&cache))
}

// ---------------------------------------------------------------------------
// Runtime state
// ---------------------------------------------------------------------------

struct DownloadState {
    job_id: String,
    cancel: Arc<AtomicBool>,
    downloaded: u64,
    total: u64,
}

struct ServerState {
    child: Child,
    endpoint_url: String,
}

#[derive(Default)]
struct LlmState {
    downloading: Option<DownloadState>,
    server: Option<ServerState>,
    last_error: Option<String>,
}

static STATE: OnceLock<Mutex<LlmState>> = OnceLock::new();
static STARTING: AtomicBool = AtomicBool::new(false);

fn state() -> &'static Mutex<LlmState> {
    STATE.get_or_init(|| Mutex::new(LlmState::default()))
}

fn emit_progress(app: &tauri::AppHandle, phase: &str, downloaded: u64, total: u64, error: Option<String>) {
    let progress = if total == 0 {
        0.0
    } else {
        (downloaded as f64 / total as f64).clamp(0.0, 1.0)
    };
    let _ = app.emit(
        "local-llm-download-progress",
        DownloadProgress {
            model_id: MODEL_ID.to_string(),
            phase: phase.to_string(),
            downloaded_bytes: downloaded,
            total_bytes: total,
            progress,
            error,
        },
    );
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

// ---------------------------------------------------------------------------
// Commands — status / download lifecycle
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn local_llm_status(app: tauri::AppHandle) -> Result<LocalLlmStatus, String> {
    let dir = model_dir(&app)?;
    let install = inspect_install(&dir);
    let mut guard = state().lock().map_err(|_| "STORAGE_ERROR: local model state unavailable")?;
    // Drop a server record whose child already exited.
    if let Some(server) = guard.server.as_mut() {
        if matches!(server.child.try_wait(), Ok(Some(_))) {
            guard.server = None;
        }
    }
    let running = guard.server.is_some();
    let endpoint_url = guard.server.as_ref().map(|s| s.endpoint_url.clone());
    let downloading = guard.downloading.is_some();
    let (downloaded, total) = guard
        .downloading
        .as_ref()
        .map(|d| (d.downloaded, d.total))
        .unwrap_or((0, 0));
    let progress = if downloading {
        if total == 0 {
            0.0
        } else {
            (downloaded as f64 / total as f64).clamp(0.0, 1.0)
        }
    } else if install.installed {
        1.0
    } else {
        0.0
    };
    Ok(LocalLlmStatus {
        model_id: MODEL_ID.to_string(),
        installed: install.installed,
        mmproj_installed: install.mmproj_installed,
        running,
        endpoint_url,
        downloading,
        progress,
        size_bytes: install.size_bytes,
        error: guard.last_error.clone(),
    })
}

fn download_artifact(
    app: &tauri::AppHandle,
    cancel: &Arc<AtomicBool>,
    job_id: &str,
    url: &str,
    final_path: &Path,
    part_path: &Path,
    base_downloaded: u64,
    total: u64,
) -> Result<(u64, String), DownloadOutcome> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(DOWNLOAD_USER_AGENT)
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|error| DownloadOutcome::Failed(format!("NETWORK_ERROR: {error}")))?;
    let existing = std::fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);
    let mut request = client.get(url);
    if existing > 0 {
        request = request.header("Range", format!("bytes={existing}-"));
    }
    let mut response = request
        .send()
        .map_err(|error| DownloadOutcome::Failed(format!("NETWORK_ERROR: {error}")))?;
    let status = response.status();
    if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && existing > 0 {
        // The `.part` file already covers the full artifact.
        let _ = std::fs::remove_file(final_path);
        std::fs::rename(part_path, final_path)
            .map_err(|error| DownloadOutcome::Failed(format!("STORAGE_ERROR: {error}")))?;
        return Ok((existing, String::new()));
    } else if !status.is_success() {
        return Err(DownloadOutcome::Failed(format!(
            "NETWORK_ERROR: Download failed with HTTP {}",
            status.as_u16()
        )));
    }
    let resuming = status == reqwest::StatusCode::PARTIAL_CONTENT && existing > 0;
    let mut file = if resuming {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(part_path)
            .map_err(|error| DownloadOutcome::Failed(format!("STORAGE_ERROR: {error}")))?
    } else {
        File::create(part_path)
            .map_err(|error| DownloadOutcome::Failed(format!("STORAGE_ERROR: {error}")))?
    };
    let mut downloaded = if resuming { existing } else { 0 };
    let mut last_emit = Instant::now();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(DownloadOutcome::Cancelled);
        }
        let read = response
            .read(&mut buffer)
            .map_err(|error| DownloadOutcome::Failed(format!("NETWORK_ERROR: {error}")))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])
            .map_err(|error| DownloadOutcome::Failed(format!("STORAGE_ERROR: {error}")))?;
        downloaded += read as u64;
        if cancel.load(Ordering::SeqCst) {
            return Err(DownloadOutcome::Cancelled);
        }
        if downloaded > total.max(WEIGHTS_SIZE_BYTES + MMPROJ_SIZE_BYTES) * 2 {
            return Err(DownloadOutcome::Failed(
                "NETWORK_ERROR: Download exceeded its expected size".into(),
            ));
        }
        {
            if let Ok(mut guard) = state().lock() {
                if let Some(active) = guard.downloading.as_mut() {
                    if active.job_id == job_id {
                        active.downloaded = base_downloaded + downloaded;
                        active.total = total;
                    }
                }
            }
        }
        if last_emit.elapsed() >= Duration::from_millis(250) {
            last_emit = Instant::now();
            emit_progress(app, "downloading", base_downloaded + downloaded, total, None);
        }
    }
    file.flush().ok();
    drop(file);
    if cancel.load(Ordering::SeqCst) {
        return Err(DownloadOutcome::Cancelled);
    }
    if downloaded == 0 {
        return Err(DownloadOutcome::Failed(
            "NETWORK_ERROR: Provider returned an empty download".into(),
        ));
    }
    let _ = std::fs::remove_file(final_path);
    std::fs::rename(part_path, final_path)
        .map_err(|error| DownloadOutcome::Failed(format!("STORAGE_ERROR: {error}")))?;
    Ok((downloaded, String::new()))
}

enum DownloadOutcome {
    Cancelled,
    Failed(String),
}

fn fail_download(app: &tauri::AppHandle, job_id: &str, message: String) {
    {
        let Ok(mut guard) = state().lock() else { return };
        if guard
            .downloading
            .as_ref()
            .is_some_and(|active| active.job_id == job_id)
        {
            guard.downloading = None;
            guard.last_error = Some(message.clone());
        } else {
            return;
        }
    }
    emit_progress(app, "error", 0, 0, Some(message));
}

fn run_download(app: tauri::AppHandle, dir: PathBuf, job_id: String, include_vision: bool, cancel: Arc<AtomicBool>) {
    let weights_path = dir.join(WEIGHTS_FILE);
    let mmproj_path = dir.join(MMPROJ_FILE);
    let existing = inspect_install(&dir);
    let need_weights = !existing.installed;
    let need_mmproj = include_vision && !existing.mmproj_installed;
    let weights_expected = if need_weights { WEIGHTS_SIZE_BYTES } else { 0 };
    let mmproj_expected = if need_mmproj { MMPROJ_SIZE_BYTES } else { 0 };
    let total = weights_expected + mmproj_expected;
    let weights_part = dir.join(format!("{WEIGHTS_FILE}.part"));
    let mmproj_part = dir.join(format!("{MMPROJ_FILE}.part"));
    let mut downloaded_so_far = 0u64;

    let mut manifest = read_manifest(&dir).unwrap_or_default();
    if need_weights {
        match download_artifact(
            &app,
            &cancel,
            &job_id,
            WEIGHTS_URL,
            &weights_path,
            &weights_part,
            downloaded_so_far,
            total,
        ) {
            Ok((size, _)) => {
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                emit_progress(&app, "verifying", size, total, None);
                let sha = match sha256_file(&weights_path) {
                    Ok(sha) => sha,
                    Err(error) => return fail_download(&app, &job_id, format!("STORAGE_ERROR: {error}")),
                };
                manifest.weights_size = size;
                manifest.weights_sha256 = sha;
                downloaded_so_far = size;
            }
            Err(DownloadOutcome::Cancelled) => return,
            Err(DownloadOutcome::Failed(message)) => return fail_download(&app, &job_id, message),
        }
    } else {
        if manifest.weights_size == 0 {
            manifest.weights_size = weights_expected;
        }
    }
    if need_mmproj {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        match download_artifact(
            &app,
            &cancel,
            &job_id,
            MMPROJ_URL,
            &mmproj_path,
            &mmproj_part,
            downloaded_so_far,
            total,
        ) {
            Ok((size, _)) => {
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                emit_progress(&app, "verifying", downloaded_so_far + size, total, None);
                let sha = match sha256_file(&mmproj_path) {
                    Ok(sha) => sha,
                    Err(error) => return fail_download(&app, &job_id, format!("STORAGE_ERROR: {error}")),
                };
                manifest.mmproj_size = Some(size);
                manifest.mmproj_sha256 = Some(sha);
                downloaded_so_far += size;
                emit_progress(&app, "verifying", downloaded_so_far, total, None);
            }
            Err(DownloadOutcome::Cancelled) => return,
            Err(DownloadOutcome::Failed(message)) => return fail_download(&app, &job_id, message),
        }
    }
    if cancel.load(Ordering::SeqCst) {
        return;
    }
    if let Err(error) = write_manifest(&dir, &manifest) {
        return fail_download(&app, &job_id, error);
    }
    let installed = inspect_install(&dir);
    if !installed.installed || (include_vision && !installed.mmproj_installed) {
        return fail_download(
            &app,
            &job_id,
            "VERIFY_FAILED: The downloaded model files did not verify after download.".into(),
        );
    }
    {
        let Ok(mut guard) = state().lock() else { return };
        if !guard
            .downloading
            .as_ref()
            .is_some_and(|active| active.job_id == job_id)
        {
            return;
        }
        guard.downloading = None;
        guard.last_error = None;
    }
    emit_progress(
        &app,
        "ready",
        installed.size_bytes,
        installed.size_bytes,
        None,
    );
}

#[tauri::command]
pub fn local_llm_download(
    app: tauri::AppHandle,
    request: LocalLlmDownloadRequest,
) -> Result<LocalLlmDownloadResponse, String> {
    let dir = model_dir(&app)?;
    {
        let guard = state().lock().map_err(|_| "STORAGE_ERROR: local model state unavailable")?;
        if guard.downloading.is_some() {
            return Err("DOWNLOAD_IN_PROGRESS: A local model download is already running.".into());
        }
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let existing = inspect_install(&dir);
    if existing.installed && (!request.include_vision || existing.mmproj_installed) {
        let job_id = uuid::Uuid::new_v4().to_string();
        emit_progress(
            &app,
            "ready",
            existing.size_bytes,
            existing.size_bytes,
            None,
        );
        return Ok(LocalLlmDownloadResponse { job_id });
    }
    let needed_bytes = if existing.installed {
        MMPROJ_SIZE_BYTES
    } else if request.include_vision {
        WEIGHTS_SIZE_BYTES + MMPROJ_SIZE_BYTES
    } else {
        WEIGHTS_SIZE_BYTES
    };
    if let Ok(available) = fs2::available_space(&dir) {
        if available < needed_bytes.saturating_mul(105) / 100 {
            return Err(format!(
                "DISK_SPACE: Need about {} MB free to download the local model; only {} MB available.",
                needed_bytes / (1024 * 1024),
                available / (1024 * 1024)
            ));
        }
    }
    let job_id = uuid::Uuid::new_v4().to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let total = if existing.installed {
        if request.include_vision && !existing.mmproj_installed {
            MMPROJ_SIZE_BYTES
        } else {
            existing.size_bytes
        }
    } else if request.include_vision {
        WEIGHTS_SIZE_BYTES + MMPROJ_SIZE_BYTES
    } else {
        WEIGHTS_SIZE_BYTES
    };
    {
        let mut guard = state().lock().map_err(|_| "STORAGE_ERROR: local model state unavailable")?;
        if guard.downloading.is_some() {
            return Err("DOWNLOAD_IN_PROGRESS: A local model download is already running.".into());
        }
        guard.last_error = None;
        guard.downloading = Some(DownloadState {
            job_id: job_id.clone(),
            cancel: cancel.clone(),
            downloaded: 0,
            total,
        });
    }
    emit_progress(&app, "downloading", 0, total, None);
    let worker_app = app.clone();
    let worker_job = job_id.clone();
    let worker_dir = dir;
    let include_vision = request.include_vision;
    std::thread::spawn(move || {
        run_download(worker_app, worker_dir, worker_job, include_vision, cancel);
    });
    Ok(LocalLlmDownloadResponse { job_id })
}

#[tauri::command]
pub fn local_llm_cancel_download(app: tauri::AppHandle) -> Result<LocalLlmCancelDownloadResponse, String> {
    let active = {
        let mut guard = state()
            .lock()
            .map_err(|_| "STORAGE_ERROR: local model state unavailable")?;
        if let Some(active) = guard.downloading.take() {
            active.cancel.store(true, Ordering::SeqCst);
            guard.last_error = None;
            Some((active.downloaded, active.total))
        } else {
            None
        }
    };
    if let Some((downloaded, total)) = active {
        emit_progress(&app, "cancelled", downloaded, total, None);
    }
    Ok(LocalLlmCancelDownloadResponse { ok: true })
}

#[tauri::command]
pub fn local_llm_delete(app: tauri::AppHandle) -> Result<LocalLlmDeleteResponse, String> {
    if let Err(error) = stop_server_internal() {
        return Err(format!("MODEL_IN_USE: {error}"));
    }
    let dir = model_dir(&app)?;
    // Cancel any in-flight download before deleting its files.
    if let Ok(mut guard) = state().lock() {
        if let Some(active) = guard.downloading.take() {
            active.cancel.store(true, Ordering::SeqCst);
            emit_progress(&app, "cancelled", active.downloaded, active.total, None);
        }
        guard.last_error = None;
    }
    if !dir.exists() {
        return Ok(LocalLlmDeleteResponse { ok: true });
    }
    let mut candidates = vec![
        dir.join(WEIGHTS_FILE),
        dir.join(MMPROJ_FILE),
        dir.join(format!("{WEIGHTS_FILE}.part")),
        dir.join(format!("{MMPROJ_FILE}.part")),
        dir.join(MANIFEST_FILE),
    ];
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(".part") || name.ends_with(".tmp") || name.ends_with(".log") {
                candidates.push(entry.path());
            }
        }
    }
    candidates.sort();
    candidates.dedup();
    for path in candidates {
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        }
    }
    Ok(LocalLlmDeleteResponse { ok: true })
}

// ---------------------------------------------------------------------------
// Managed llama-server lifecycle
// ---------------------------------------------------------------------------

fn executable_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_llama_server(app: &tauri::AppHandle) -> Option<PathBuf> {
    let name = executable_name("llama-server");
    if let Ok(explicit) = std::env::var("PRISM_LLAMA_SERVER") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(resource) = app.path().resource_dir() {
        candidates.push(resource.join("bin").join(&name));
        candidates.push(resource.join(&name));
    }
    if let Ok(data) = app.path().app_data_dir() {
        candidates.push(data.join("local-llm").join("bin").join(&name));
        candidates.push(data.join("bin").join(&name));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join("bin").join(&name));
            candidates.push(parent.join(&name));
        }
    }
    for candidate in candidates {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    find_on_path(&name)
}

fn log_file(dir: &Path, attempt: &str) -> Result<File, String> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(format!("llama-server-{attempt}.log")))
        .map_err(|e| format!("STORAGE_ERROR: {e}"))
}

fn spawn_llama_server(
    binary: &Path,
    dir: &Path,
    port: u16,
    gpu: bool,
) -> Result<(Child, String), String> {
    let weights = dir.join(WEIGHTS_FILE);
    let mmproj = dir.join(MMPROJ_FILE);
    let mut command = Command::new(binary);
    command
        .arg("--model")
        .arg(&weights)
        .arg("--host")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(port.to_string())
        .arg("--alias")
        .arg(MODEL_ID)
        .arg("--ctx-size")
        .arg("8192")
        .arg("--jinja")
        .arg("--parallel")
        .arg("1");
    if mmproj.is_file() {
        command.arg("--mmproj").arg(&mmproj);
    }
    if gpu {
        command.arg("-ngl").arg("99");
    } else {
        command.arg("-ngl").arg("0");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let log = log_file(dir, if gpu { "gpu" } else { "cpu" })?;
    let err_log = log
        .try_clone()
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(err_log));
    let child = command
        .spawn()
        .map_err(|e| format!("START_FAILED: Could not launch llama-server: {e}"))?;
    Ok((child, format!("http://127.0.0.1:{port}/v1")))
}

fn log_tail(dir: &Path, attempt: &str) -> String {
    let raw = std::fs::read_to_string(dir.join(format!("llama-server-{attempt}.log")))
        .unwrap_or_default();
    let lines = raw.lines().rev().take(6).collect::<Vec<_>>();
    lines
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ")
        .chars()
        .take(500)
        .collect()
}

async fn wait_for_server(
    child: &mut Child,
    endpoint: &str,
    timeout: Duration,
) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(1))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("START_FAILED: {e}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("process exited with {status}"));
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for llama-server to listen".into());
        }
        let probe = format!("{endpoint}/models");
        if let Ok(response) = client.get(&probe).send().await {
            if response.status().is_success() {
                return Ok(());
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

fn healthy_running(guard: &mut LlmState) -> Option<String> {
    if let Some(server) = guard.server.as_mut() {
        match server.child.try_wait() {
            Ok(None) => return Some(server.endpoint_url.clone()),
            _ => {
                guard.server = None;
            }
        }
    }
    None
}

#[tauri::command]
pub async fn local_llm_start(app: tauri::AppHandle) -> Result<LocalLlmStartResponse, String> {
    {
        let mut guard = state().lock().map_err(|_| "START_FAILED: local model state unavailable")?;
        if let Some(endpoint) = healthy_running(&mut guard) {
            return Ok(LocalLlmStartResponse {
                endpoint_url: endpoint,
                model_id: MODEL_ID.to_string(),
            });
        }
    }
    let dir = model_dir(&app)?;
    let install = inspect_install(&dir);
    if !install.installed {
        if dir.join(WEIGHTS_FILE).exists() {
            return Err(
                "MODEL_INVALID: Local model files failed verification; delete and download again."
                    .into(),
            );
        }
        return Err("MODEL_MISSING: Download the Qwen 3.5 4B model first.".into());
    }
    let binary = find_llama_server(&app).ok_or_else(|| {
        "START_FAILED: llama-server runtime not found. Set PRISM_LLAMA_SERVER or install llama.cpp.".to_string()
    })?;
    if STARTING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("START_FAILED: The local model is already starting.".into());
    }
    struct StartingGuard;
    impl Drop for StartingGuard {
        fn drop(&mut self) {
            STARTING.store(false, Ordering::SeqCst);
        }
    }
    let _starting = StartingGuard;

    let port = {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("PORT_UNAVAILABLE: {e}"))?;
        listener
            .local_addr()
            .map_err(|e| format!("PORT_UNAVAILABLE: {e}"))?
            .port()
    };
    // Primary attempt lets llama.cpp offload layers to the GPU; a failed or
    // timed-out attempt transparently retries on CPU.
    let mut last_error = String::new();
    let mut ready: Option<(Child, String)> = None;
    for (attempt, gpu) in [("gpu", true), ("cpu", false)] {
        let (mut child, endpoint) = match spawn_llama_server(&binary, &dir, port, gpu) {
            Ok(spawned) => spawned,
            Err(error) => {
                last_error = error;
                if gpu {
                    continue;
                }
                break;
            }
        };
        match wait_for_server(&mut child, &endpoint, Duration::from_secs(75)).await {
            Ok(()) => {
                ready = Some((child, endpoint));
                break;
            }
            Err(reason) => {
                let _ = child.kill();
                let _ = child.wait();
                let details = log_tail(&dir, attempt);
                last_error = if details.is_empty() {
                    format!("START_FAILED: {reason}")
                } else {
                    format!("START_FAILED: {reason} ({details})")
                };
            }
        }
    }
    let Some((child, endpoint)) = ready else {
        if let Ok(mut guard) = state().lock() {
            guard.last_error = Some(last_error.clone());
        }
        return Err(if last_error.is_empty() {
            "START_FAILED: The local model server did not start.".into()
        } else {
            last_error
        });
    };
    {
        let mut guard = state().lock().map_err(|_| "START_FAILED: local model state unavailable")?;
        if let Some(endpoint) = healthy_running(&mut guard) {
            let mut child = child;
            let _ = child.kill();
            let _ = child.wait();
            return Ok(LocalLlmStartResponse {
                endpoint_url: endpoint,
                model_id: MODEL_ID.to_string(),
            });
        }
        guard.server = Some(ServerState {
            child,
            endpoint_url: endpoint.clone(),
        });
        guard.last_error = None;
    }
    Ok(LocalLlmStartResponse {
        endpoint_url: endpoint,
        model_id: MODEL_ID.to_string(),
    })
}

fn stop_server_internal() -> Result<(), String> {
    let server = {
        let mut guard = state()
            .lock()
            .map_err(|_| "state unavailable".to_string())?;
        guard.server.take()
    };
    if let Some(mut server) = server {
        if matches!(server.child.try_wait(), Ok(None)) {
            server
                .child
                .kill()
                .map_err(|e| format!("Could not stop llama-server: {e}"))?;
        }
        server
            .child
            .wait()
            .map_err(|e| format!("Could not stop llama-server: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
pub fn local_llm_stop(_app: tauri::AppHandle) -> Result<LocalLlmStopResponse, String> {
    stop_server_internal().map_err(|e| format!("STOP_FAILED: {e}"))?;
    Ok(LocalLlmStopResponse { ok: true })
}

/// True while a URL points at the managed local llama-server origin.
pub fn is_managed_endpoint(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    let Ok(mut guard) = state().lock() else {
        return false;
    };
    let Some(endpoint) = healthy_running(&mut guard) else {
        return false;
    };
    let Ok(base) = reqwest::Url::parse(&endpoint) else {
        return false;
    };
    parsed.host_str() == base.host_str() && parsed.port() == base.port()
}

/// Best-effort cleanup invoked when the app exits.
pub fn shutdown() {
    let _ = stop_server_internal();
    if let Ok(mut guard) = state().lock() {
        if let Some(active) = guard.downloading.take() {
            active.cancel.store(true, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_manifest(dir: &Path, weights_len: u64, mmproj_len: Option<u64>) {
        std::fs::write(dir.join(WEIGHTS_FILE), vec![b'w'; weights_len as usize]).unwrap();
        if let Some(len) = mmproj_len {
            std::fs::write(dir.join(MMPROJ_FILE), vec![b'm'; len as usize]).unwrap();
        }
        write_manifest(
            dir,
            &LocalManifest {
                weights_size: weights_len,
                weights_sha256: "hash".into(),
                mmproj_size: mmproj_len,
                mmproj_sha256: mmproj_len.map(|_| "hash".to_string()),
            },
        )
        .unwrap();
    }

    #[test]
    fn model_directory_is_stable_under_cache() {
        let cache = Path::new("/tmp/prism-cache");
        let dir = model_dir_for_cache(cache);
        assert!(dir.ends_with("local-llm/qwen3.5-4b"));
        assert_eq!(dir, model_dir_for_cache(cache));
        assert_eq!(MODEL_ID, "Qwen3.5-4B-Q4_K_M");
        assert!(WEIGHTS_FILE.ends_with(".gguf"));
        assert!(MMPROJ_FILE.starts_with("mmproj-"));
    }

    #[test]
    fn install_state_requires_matching_manifest_sizes() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            inspect_install(dir.path()),
            InstallState {
                installed: false,
                mmproj_installed: false,
                size_bytes: 0
            }
        );
        fake_manifest(dir.path(), 16, None);
        let state = inspect_install(dir.path());
        assert!(state.installed);
        assert!(!state.mmproj_installed);
        assert_eq!(state.size_bytes, 16);

        fake_manifest(dir.path(), 16, Some(8));
        let with_vision = inspect_install(dir.path());
        assert!(with_vision.mmproj_installed);
        assert_eq!(with_vision.size_bytes, 24);

        // Tampering with the size invalidates the install.
        std::fs::write(dir.path().join(WEIGHTS_FILE), b"short").unwrap();
        let tampered = inspect_install(dir.path());
        assert!(!tampered.installed);
        assert!(!tampered.mmproj_installed);
        assert_eq!(tampered.size_bytes, 0);
    }

    #[test]
    fn missing_files_never_report_installed() {
        let dir = tempfile::tempdir().unwrap();
        write_manifest(
            dir.path(),
            &LocalManifest {
                weights_size: 16,
                weights_sha256: "hash".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!inspect_install(dir.path()).installed);
    }

    #[test]
    fn status_defaults_and_download_request_deserialize() {
        let request: LocalLlmDownloadRequest =
            serde_json::from_value(serde_json::json!({"includeVision": false})).unwrap();
        assert!(!request.include_vision);
        let default: LocalLlmDownloadRequest =
            serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(default.include_vision);
        let status_json = serde_json::to_value(LocalLlmStatus {
            model_id: MODEL_ID.into(),
            installed: true,
            mmproj_installed: true,
            running: false,
            endpoint_url: None,
            downloading: false,
            progress: 1.0,
            size_bytes: 3155509248,
            error: None,
        })
        .unwrap();
        assert_eq!(status_json["modelId"], "Qwen3.5-4B-Q4_K_M");
        assert_eq!(status_json["mmprojInstalled"], true);
        assert_eq!(status_json["sizeBytes"], 3155509248_u64);
    }

    #[test]
    fn manifest_round_trips_and_handles_corrupt_json() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = LocalManifest {
            weights_size: 10,
            weights_sha256: "abc".into(),
            mmproj_size: Some(2),
            mmproj_sha256: Some("def".into()),
        };
        write_manifest(dir.path(), &manifest).unwrap();
        let loaded = read_manifest(dir.path()).unwrap();
        assert_eq!(loaded.weights_size, 10);
        assert_eq!(loaded.mmproj_sha256.as_deref(), Some("def"));
        std::fs::write(dir.path().join(MANIFEST_FILE), "not-json").unwrap();
        assert!(read_manifest(dir.path()).is_none());
    }

    #[test]
    fn progress_event_shape_matches_contract() {
        let progress = DownloadProgress {
            model_id: MODEL_ID.into(),
            phase: "downloading".into(),
            downloaded_bytes: 1,
            total_bytes: 4,
            progress: 0.25,
            error: None,
        };
        let value = serde_json::to_value(progress).unwrap();
        assert_eq!(value["modelId"], "Qwen3.5-4B-Q4_K_M");
        assert_eq!(value["downloadedBytes"], 1);
        assert_eq!(value["totalBytes"], 4);
        assert_eq!(value["progress"], 0.25);
        assert!(value["error"].is_null());
    }
}
