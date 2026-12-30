//! Optional local primary AI assistant: RAM-tiered Qwen 3.5 GGUF models
//! (`qwen3.5-4b`, `qwen3.5-9b`, `qwen3.5-35b-a3b`) with an optional `mmproj`
//! vision projector, downloaded on demand from the verified Unsloth
//! repositories and served through a managed `llama-server` child on an
//! ephemeral loopback port.
//!
//! The pinned `llama-server` runtime is fetched on demand from the official
//! `ggml-org/llama.cpp` GitHub release for the host OS/arch into
//! `<app_data>/local-llm/bin/` when no existing binary is available.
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

/// Default (recommended on small machines) local model ID. Kept public for
/// callers that need a stable default identifier; tier-specific IDs live on
/// [`TierSpec::model_id`].
#[allow(dead_code)]
pub const MODEL_ID: &str = "Qwen3.5-4B-Q4_K_M";
#[allow(dead_code)]
pub const WEIGHTS_FILE: &str = "Qwen3.5-4B-Q4_K_M.gguf";
#[allow(dead_code)]
pub const MMPROJ_FILE: &str = "mmproj-F16.gguf";
#[allow(dead_code)]
pub const WEIGHTS_SIZE_BYTES: u64 = 2_740_937_888;
#[allow(dead_code)]
pub const MMPROJ_SIZE_BYTES: u64 = 672_423_616;
/// First-class built-in provider ID for the app-managed local Qwen 3.5 models.
pub const PROVIDER_ID: &str = "prism-local";
/// Sentinel base URL callers may store or send instead of a live loopback
/// endpoint. It is resolved through [`ensure_started_for_tier`] and never
/// reaches an HTTP client.
pub const SENTINEL_BASE_URL: &str = "local://prism-qwen";
const MANIFEST_FILE: &str = "installed.json";
const SELECTED_FILE: &str = "selected.json";
const DOWNLOAD_USER_AGENT: &str = "Prism/1.0 (local-llm downloader)";

/// Pinned `ggml-org/llama.cpp` release tag. Matches the revision used by the
/// desktop build/test fixtures; the asset name is resolved from the release
/// metadata for the current OS/arch.
const LLAMA_CPP_RELEASE_TAG: &str = "b12034";
const LLAMA_CPP_RELEASES_API: &str =
    "https://api.github.com/repos/ggml-org/llama.cpp/releases/tags/b12034";
const LLAMA_CPP_LATEST_API: &str =
    "https://api.github.com/repos/ggml-org/llama.cpp/releases/latest";
const LLAMA_CPP_DOWNLOAD_BASE: &str =
    "https://github.com/ggml-org/llama.cpp/releases/download/b12034";
const RUNTIME_MANIFEST_FILE: &str = "runtime.json";
const RUNTIME_ESTIMATE_BYTES: u64 = 100 * 1024 * 1024;

// ---------------------------------------------------------------------------
// RAM-tiered model catalog (verified public Unsloth GGUF repositories)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TierSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub model_id: &'static str,
    pub min_ram_gb: u32,
    pub weights_file: &'static str,
    pub mmproj_file: &'static str,
    pub weights_size_bytes: u64,
    pub mmproj_size_bytes: u64,
    pub weights_url: &'static str,
    pub mmproj_url: &'static str,
}

pub const TIERS: [TierSpec; 3] = [
    TierSpec {
        id: "qwen3.5-4b",
        label: "Qwen 3.5 4B",
        model_id: "Qwen3.5-4B-Q4_K_M",
        min_ram_gb: 8,
        weights_file: "Qwen3.5-4B-Q4_K_M.gguf",
        mmproj_file: "mmproj-F16.gguf",
        weights_size_bytes: 2_740_937_888,
        mmproj_size_bytes: 672_423_616,
        weights_url:
            "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-Q4_K_M.gguf",
        mmproj_url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/mmproj-F16.gguf",
    },
    TierSpec {
        id: "qwen3.5-9b",
        label: "Qwen 3.5 9B",
        model_id: "Qwen3.5-9B-Q4_K_M",
        min_ram_gb: 16,
        weights_file: "Qwen3.5-9B-Q4_K_M.gguf",
        mmproj_file: "mmproj-F16.gguf",
        weights_size_bytes: 5_680_522_464,
        mmproj_size_bytes: 918_166_080,
        weights_url:
            "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/Qwen3.5-9B-Q4_K_M.gguf",
        mmproj_url: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/mmproj-F16.gguf",
    },
    TierSpec {
        id: "qwen3.5-35b-a3b",
        label: "Qwen 3.5 35B-A3B",
        model_id: "Qwen3.5-35B-A3B-Q4_K_M",
        min_ram_gb: 24,
        weights_file: "Qwen3.5-35B-A3B-Q4_K_M.gguf",
        mmproj_file: "mmproj-F16.gguf",
        weights_size_bytes: 22_016_023_168,
        mmproj_size_bytes: 899_283_648,
        weights_url:
            "https://huggingface.co/unsloth/Qwen3.5-35B-A3B-GGUF/resolve/main/Qwen3.5-35B-A3B-Q4_K_M.gguf",
        mmproj_url:
            "https://huggingface.co/unsloth/Qwen3.5-35B-A3B-GGUF/resolve/main/mmproj-F16.gguf",
    },
];

pub fn tier_by_id(id: &str) -> Option<&'static TierSpec> {
    let id = id.trim().to_ascii_lowercase();
    TIERS.iter().find(|tier| tier.id == id)
}

/// Matches a Qwen 3.5 tier from a tier ID (`qwen3.5-9b`), a GGUF model ID
/// (`Qwen3.5-9B-Q4_K_M` or a prefix such as `Qwen3.5-9B-Q4_K_M.gguf`), or a
/// provider-prefixed form (`prism-local:qwen3.5-9b`). Matching is
/// case-insensitive so persisted provider configs resolve regardless of case.
pub fn tier_for_model_or_id(value: &str) -> Option<&'static TierSpec> {
    let raw = value.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    let prefixed = format!("{PROVIDER_ID}:");
    let candidate = lower
        .strip_prefix(&prefixed)
        .unwrap_or(lower.as_str())
        .trim();
    if candidate.is_empty() {
        return None;
    }
    if let Some(tier) = tier_by_id(candidate) {
        return Some(tier);
    }
    TIERS.iter().find(|tier| {
        let model_id = tier.model_id.to_ascii_lowercase();
        candidate == model_id || candidate.starts_with(&model_id)
    })
}

/// True when `base_url` holds the managed sentinel rather than a live HTTP
/// endpoint.
pub fn is_sentinel_base_url(base_url: &str) -> bool {
    base_url
        .trim()
        .to_ascii_lowercase()
        .starts_with(SENTINEL_BASE_URL)
}

/// RAM-tier recommendation: `<= 12 GB` → 4B, `13..=23 GB` → 9B, `>= 24 GB` → 35B-A3B.
pub fn recommended_tier_for_ram(system_ram_gb: u32) -> &'static TierSpec {
    if system_ram_gb >= 24 {
        &TIERS[2]
    } else if system_ram_gb >= 13 {
        &TIERS[1]
    } else {
        &TIERS[0]
    }
}

#[allow(dead_code)]
fn recommended_tier_id_for_ram(system_ram_gb: u32) -> &'static str {
    recommended_tier_for_ram(system_ram_gb).id
}

/// Converts physical memory bytes to whole gigabytes. Rounds up so a nominal
/// 16/24 GB machine (whose OS reports slightly less usable RAM after hardware
/// reservations) still lands in the intended RAM tier; at least 1 GB.
pub fn ram_gb_from_bytes(bytes: u64) -> u32 {
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    (gib.ceil() as u64).max(1) as u32
}

#[cfg(target_os = "windows")]
fn total_physical_memory_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };
    // SAFETY: `status` is a valid, correctly-sized MEMORYSTATUSEX buffer.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    (ok != 0 && status.ullTotalPhys > 0).then_some(status.ullTotalPhys)
}

#[cfg(target_os = "macos")]
fn total_physical_memory_bytes() -> Option<u64> {
    let output = Command::new("sysctl").args(["-n", "hw.memsize"]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn total_physical_memory_bytes() -> Option<u64> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return kib.checked_mul(1024);
        }
    }
    None
}

#[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
fn total_physical_memory_bytes() -> Option<u64> {
    None
}

/// Total system RAM in whole gigabytes used for tier recommendation. Falls
/// back to a conservative 8 GB (4B tier) if the OS query fails.
pub fn detect_system_ram_gb() -> u32 {
    total_physical_memory_bytes()
        .map(ram_gb_from_bytes)
        .unwrap_or(8)
}

// ---------------------------------------------------------------------------
// Wire types (docs/IPC_CONTRACT.md)
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LocalLlmTierStatus {
    pub id: String,
    pub label: String,
    pub min_ram_gb: u32,
    pub weights_size_bytes: u64,
    pub mmproj_size_bytes: u64,
    pub installed: bool,
    pub mmproj_installed: bool,
    pub recommended: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LocalLlmStatus {
    pub model_id: String,
    pub installed: bool,
    pub mmproj_installed: bool,
    pub runtime_installed: bool,
    pub running: bool,
    pub endpoint_url: Option<String>,
    pub downloading: bool,
    pub progress: f64,
    pub size_bytes: u64,
    pub system_ram_gb: u32,
    pub recommended_tier: String,
    pub selected_tier: String,
    pub tiers: Vec<LocalLlmTierStatus>,
    pub error: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LocalLlmDownloadRequest {
    #[serde(default)]
    pub tier_id: Option<String>,
    #[serde(default = "default_true")]
    pub include_vision: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalLlmDeleteRequest {
    pub tier_id: Option<String>,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalLlmStartRequest {
    pub tier_id: Option<String>,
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
    tier_id: String,
    phase: String,
    stage: Option<String>,
    downloaded_bytes: u64,
    total_bytes: u64,
    progress: f64,
    error: Option<String>,
}

// ---------------------------------------------------------------------------
// Persistent manifests + selection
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

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
struct SelectedTier {
    tier_id: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
struct RuntimeManifest {
    tag: String,
    asset: String,
    binary: String,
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

fn load_selected_tier_at(root: &Path) -> Option<&'static TierSpec> {
    let raw = std::fs::read_to_string(root.join(SELECTED_FILE)).ok()?;
    let selected: SelectedTier = serde_json::from_str(&raw).ok()?;
    tier_by_id(&selected.tier_id)
}

fn write_selected_tier_at(root: &Path, tier_id: &str) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let raw = serde_json::to_vec_pretty(&SelectedTier {
        tier_id: tier_id.to_string(),
    })
    .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let path = root.join(SELECTED_FILE);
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

fn inspect_install(dir: &Path, tier: &TierSpec) -> InstallState {
    let manifest = read_manifest(dir);
    let weights = artifact_matches(
        &dir.join(tier.weights_file),
        manifest.as_ref().map(|m| m.weights_size),
        tier.weights_size_bytes,
    );
    let mmproj = artifact_matches(
        &dir.join(tier.mmproj_file),
        manifest.as_ref().and_then(|m| m.mmproj_size),
        tier.mmproj_size_bytes,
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

/// Pure path helpers shared with tests:
/// `<cache>/local-llm/<tier_id>`.
pub(crate) fn tier_dir_for_cache(cache: &Path, tier_id: &str) -> PathBuf {
    cache.join("local-llm").join(tier_id)
}

/// Default (4B) tier directory under `<cache>/local-llm/`.
#[allow(dead_code)]
pub(crate) fn model_dir_for_cache(cache: &Path) -> PathBuf {
    tier_dir_for_cache(cache, TIERS[0].id)
}

fn cache_root_for_app(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let cache = app
        .path()
        .app_cache_dir()
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    Ok(cache.join("local-llm"))
}

fn tier_dir_for_app(app: &tauri::AppHandle, tier: &TierSpec) -> Result<PathBuf, String> {
    let cache = app
        .path()
        .app_cache_dir()
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    Ok(tier_dir_for_cache(&cache, tier.id))
}

fn runtime_bin_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let data = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    Ok(data.join("local-llm").join("bin"))
}

fn selected_tier_for_app(app: &tauri::AppHandle) -> &'static TierSpec {
    let recommended = recommended_tier_for_ram(detect_system_ram_gb());
    cache_root_for_app(app)
        .ok()
        .and_then(|root| load_selected_tier_at(&root))
        .unwrap_or(recommended)
}

fn resolve_tier_request(app: &tauri::AppHandle, explicit: Option<&str>) -> Result<&'static TierSpec, String> {
    if let Some(raw) = explicit.map(str::trim).filter(|value| !value.is_empty()) {
        return tier_by_id(raw)
            .ok_or_else(|| format!("INVALID_INPUT: Unknown local model tier: {raw}"));
    }
    Ok(selected_tier_for_app(app))
}

fn persist_selected_tier(app: &tauri::AppHandle, tier: &TierSpec) {
    if let Ok(root) = cache_root_for_app(app) {
        let _ = write_selected_tier_at(&root, tier.id);
    }
}

/// True when the tier's weights are present and verified on disk.
pub fn tier_is_installed(app: &tauri::AppHandle, tier: &TierSpec) -> bool {
    tier_dir_for_app(app, tier)
        .map(|dir| inspect_install(&dir, tier).installed)
        .unwrap_or(false)
}

/// The selected tier when installed, otherwise the first installed tier,
/// falling back to the selected/recommended tier when nothing is downloaded.
fn selected_or_installed_tier(app: &tauri::AppHandle) -> &'static TierSpec {
    let selected = selected_tier_for_app(app);
    if tier_is_installed(app, selected) {
        return selected;
    }
    for candidate in &TIERS {
        if tier_is_installed(app, candidate) {
            return candidate;
        }
    }
    selected
}

/// Every downloaded Qwen 3.5 tier as a provider model entry for the built-in
/// `prism-local` provider.
pub fn installed_tier_models(app: &tauri::AppHandle) -> Vec<crate::auth::ModelInfo> {
    TIERS
        .iter()
        .filter_map(|tier| {
            let dir = tier_dir_for_app(app, tier).ok()?;
            let install = inspect_install(&dir, tier);
            install.installed.then(|| crate::auth::ModelInfo {
                id: tier.id.to_string(),
                label: format!("{} (Local)", tier.label),
                supports_vision: install.mmproj_installed,
                supports_tools: true,
            })
        })
        .collect()
}

/// Tier catalog fallback used when no app handle is available (for example
/// unit tests of the provider catalog helpers).
pub fn tier_spec_models() -> Vec<crate::auth::ModelInfo> {
    TIERS
        .iter()
        .map(|tier| crate::auth::ModelInfo {
            id: tier.id.to_string(),
            label: format!("{} (Local)", tier.label),
            supports_vision: false,
            supports_tools: true,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Runtime state
// ---------------------------------------------------------------------------

struct DownloadState {
    job_id: String,
    tier_id: String,
    cancel: Arc<AtomicBool>,
    stage: String,
    downloaded: u64,
    total: u64,
}

struct ServerState {
    child: Child,
    endpoint_url: String,
    model_id: String,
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

fn emit_progress(
    app: &tauri::AppHandle,
    tier: &TierSpec,
    phase: &str,
    stage: &str,
    downloaded: u64,
    total: u64,
    error: Option<String>,
) {
    let progress = if total == 0 {
        0.0
    } else {
        (downloaded as f64 / total as f64).clamp(0.0, 1.0)
    };
    let _ = app.emit(
        "local-llm-download-progress",
        DownloadProgress {
            model_id: tier.model_id.to_string(),
            tier_id: tier.id.to_string(),
            phase: phase.to_string(),
            stage: Some(stage.to_string()),
            downloaded_bytes: downloaded,
            total_bytes: total,
            progress,
            error,
        },
    );
}

fn update_download_state(job_id: &str, stage: &str, downloaded: u64, total: u64) {
    if let Ok(mut guard) = state().lock() {
        if let Some(active) = guard.downloading.as_mut() {
            if active.job_id == job_id {
                active.stage = stage.to_string();
                active.downloaded = downloaded;
                active.total = total;
            }
        }
    }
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
pub async fn local_llm_status(
    app: tauri::AppHandle,
) -> Result<LocalLlmStatus, String> {
    crate::offload::read(move || local_llm_status_blocking(app)).await
}

pub(crate) fn local_llm_status_blocking(
    app: tauri::AppHandle,
) -> Result<LocalLlmStatus, String> {
    let cache = app
        .path()
        .app_cache_dir()
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let system_ram_gb = detect_system_ram_gb();
    let recommended_tier = recommended_tier_for_ram(system_ram_gb);
    let selected_tier = selected_tier_for_app(&app);

    let mut tiers = Vec::with_capacity(TIERS.len());
    let mut selected_install = InstallState {
        installed: false,
        mmproj_installed: false,
        size_bytes: 0,
    };
    for tier in &TIERS {
        let dir = tier_dir_for_cache(&cache, tier.id);
        let install = inspect_install(&dir, tier);
        if tier.id == selected_tier.id {
            selected_install = install.clone();
        }
        tiers.push(LocalLlmTierStatus {
            id: tier.id.to_string(),
            label: tier.label.to_string(),
            min_ram_gb: tier.min_ram_gb,
            weights_size_bytes: tier.weights_size_bytes,
            mmproj_size_bytes: tier.mmproj_size_bytes,
            installed: install.installed,
            mmproj_installed: install.mmproj_installed,
            recommended: tier.id == recommended_tier.id,
        });
    }

    let runtime_installed = find_llama_server(&app).is_some();
    let mut guard = state()
        .lock()
        .map_err(|_| "STORAGE_ERROR: local model state unavailable")?;
    // Drop a server record whose child already exited.
    if let Some(server) = guard.server.as_mut() {
        if matches!(server.child.try_wait(), Ok(Some(_))) {
            guard.server = None;
        }
    }
    let running = guard.server.is_some();
    let endpoint_url = guard.server.as_ref().map(|s| s.endpoint_url.clone());
    let downloading = guard.downloading.is_some();
    let active_progress = guard
        .downloading
        .as_ref()
        .map(|active| (active.tier_id.clone(), active.downloaded, active.total));
    let progress = if let Some((active_tier_id, downloaded, total)) = active_progress {
        if active_tier_id == selected_tier.id {
            if total == 0 {
                0.0
            } else {
                (downloaded as f64 / total as f64).clamp(0.0, 1.0)
            }
        } else if selected_install.installed {
            1.0
        } else {
            0.0
        }
    } else if selected_install.installed {
        1.0
    } else {
        0.0
    };
    Ok(LocalLlmStatus {
        model_id: selected_tier.model_id.to_string(),
        installed: selected_install.installed,
        mmproj_installed: selected_install.mmproj_installed,
        runtime_installed,
        running,
        endpoint_url,
        downloading,
        progress,
        size_bytes: selected_install.size_bytes,
        system_ram_gb,
        recommended_tier: recommended_tier.id.to_string(),
        selected_tier: selected_tier.id.to_string(),
        tiers,
        error: guard.last_error.clone(),
    })
}

/// reqwest 0.12's blocking builder has no explicit `read_timeout`, but its
/// `.timeout()` wraps each individual connect/read/write wait (see
/// `impl Read for Response` in reqwest::blocking). Exposing it under the
/// intended name keeps the download client's intent explicit: a 90s idle read
/// timeout, never a 5-minute total transfer cap.
trait BlockingReadTimeout {
    fn read_timeout(self, timeout: Duration) -> Self;
}

impl BlockingReadTimeout for reqwest::blocking::ClientBuilder {
    fn read_timeout(self, timeout: Duration) -> Self {
        self.timeout(timeout)
    }
}

/// Builds the `/models/...` download client. Deliberately has NO total-request
/// timeout: multi-GB GGUF downloads take far longer than five minutes. Connect
/// and per-read stalls are still bounded, and redirects (HuggingFace LFS →
/// Xet/CDN) are followed.
fn download_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .user_agent(DOWNLOAD_USER_AGENT)
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(90))
        .redirect(reqwest::redirect::Policy::limited(20))
        .build()
        .map_err(|error| format!("NETWORK_ERROR: {error}"))
}

enum DownloadOutcome {
    Cancelled,
    Failed(String),
}

/// Streams a single artifact with HTTP Range resume and exact final byte
/// verification. Emits per-artifact progress under `stage`.
fn download_file(
    app: &tauri::AppHandle,
    job_id: &str,
    tier: &'static TierSpec,
    stage: &str,
    cancel: &Arc<AtomicBool>,
    url: &str,
    final_path: &Path,
    part_path: &Path,
    expected_size: Option<u64>,
) -> Result<u64, DownloadOutcome> {
    if let Some(parent) = final_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| DownloadOutcome::Failed(format!("STORAGE_ERROR: {error}")))?;
    }
    let client = download_client().map_err(DownloadOutcome::Failed)?;
    let mut stale_retry = true;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(DownloadOutcome::Cancelled);
        }
        let existing = std::fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);
        let mut request = client.get(url);
        if existing > 0 {
            request = request.header("Range", format!("bytes={existing}-"));
        }
        let initial_total = expected_size.unwrap_or(0);
        update_download_state(job_id, stage, existing, initial_total);
        emit_progress(
            app,
            tier,
            "downloading",
            stage,
            existing,
            initial_total,
            None,
        );
        let mut response = request
            .send()
            .map_err(|error| DownloadOutcome::Failed(format!("NETWORK_ERROR: {error}")))?;
        let status = response.status();
        if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && existing > 0 {
            let complete = expected_size.is_some_and(|size| existing == size);
            if complete {
                if final_path.exists() {
                    let _ = std::fs::remove_file(final_path);
                }
                std::fs::rename(part_path, final_path)
                    .map_err(|error| DownloadOutcome::Failed(format!("STORAGE_ERROR: {error}")))?;
                return Ok(existing);
            }
            if stale_retry {
                stale_retry = false;
                let _ = std::fs::remove_file(part_path);
                continue;
            }
            return Err(DownloadOutcome::Failed(format!(
                "NETWORK_ERROR: Download failed with HTTP {}",
                status.as_u16()
            )));
        }
        if !status.is_success() {
            return Err(DownloadOutcome::Failed(format!(
                "NETWORK_ERROR: Download failed with HTTP {}",
                status.as_u16()
            )));
        }
        let resuming = status == reqwest::StatusCode::PARTIAL_CONTENT && existing > 0;
        let remaining = response.content_length();
        let expected_final = expected_size.or_else(|| {
            remaining.map(|remaining| {
                if resuming {
                    existing + remaining
                } else {
                    remaining
                }
            })
        });
        let total_for_progress = expected_final.unwrap_or(0);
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
            if let Some(expected) = expected_final {
                if downloaded > expected {
                    drop(file);
                    let _ = std::fs::remove_file(part_path);
                    return Err(DownloadOutcome::Failed(
                        "NETWORK_ERROR: Download exceeded its expected size".into(),
                    ));
                }
            }
            update_download_state(job_id, stage, downloaded, total_for_progress);
            if last_emit.elapsed() >= Duration::from_millis(250) {
                last_emit = Instant::now();
                emit_progress(
                    app,
                    tier,
                    "downloading",
                    stage,
                    downloaded,
                    total_for_progress,
                    None,
                );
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
        if let Some(expected) = expected_final {
            if downloaded != expected {
                if downloaded > expected {
                    let _ = std::fs::remove_file(part_path);
                }
                return Err(DownloadOutcome::Failed(format!(
                    "NETWORK_ERROR: Download ended at {downloaded} of {expected} bytes; retry to resume."
                )));
            }
        }
        if final_path.exists() {
            let _ = std::fs::remove_file(final_path);
        }
        std::fs::rename(part_path, final_path)
            .map_err(|error| DownloadOutcome::Failed(format!("STORAGE_ERROR: {error}")))?;
        update_download_state(job_id, stage, downloaded, expected_final.unwrap_or(downloaded));
        emit_progress(
            app,
            tier,
            "downloading",
            stage,
            downloaded,
            expected_final.unwrap_or(downloaded),
            None,
        );
        return Ok(downloaded);
    }
}

fn fail_download(
    app: &tauri::AppHandle,
    job_id: &str,
    tier: &'static TierSpec,
    stage: &str,
    downloaded: u64,
    total: u64,
    message: String,
) {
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
    emit_progress(
        app,
        tier,
        "error",
        stage,
        downloaded,
        total,
        Some(message),
    );
}

// ---------------------------------------------------------------------------
// Pinned llama-server runtime download (ggml-org/llama.cpp release)
// ---------------------------------------------------------------------------

fn executable_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

/// Platform asset-name suffixes for the official `ggml-org/llama.cpp` release
/// archives, in preference order (CPU first for portability).
pub(crate) fn runtime_asset_suffixes() -> Vec<&'static str> {
    #[cfg(target_os = "windows")]
    {
        vec!["-bin-win-cpu-x64.zip", "-bin-win-vulkan-x64.zip"]
    }
    #[cfg(target_os = "macos")]
    {
        if cfg!(target_arch = "aarch64") {
            vec!["-bin-macos-arm64.zip"]
        } else {
            vec!["-bin-macos-x64.zip"]
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if cfg!(target_arch = "aarch64") {
            vec!["-bin-ubuntu-arm64.zip", "-bin-ubuntu-x64.zip"]
        } else {
            vec!["-bin-ubuntu-x64.zip", "-bin-ubuntu-vulkan-x64.zip"]
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    {
        Vec::new()
    }
}

fn runtime_asset_candidates() -> Vec<String> {
    runtime_asset_suffixes()
        .into_iter()
        .map(|suffix| format!("llama-{LLAMA_CPP_RELEASE_TAG}{suffix}"))
        .collect()
}

/// Picks a release asset from GitHub's release JSON. Returns `(name, url)`.
fn select_runtime_asset_from_release(value: &serde_json::Value) -> Option<(String, String)> {
    let assets = value.get("assets")?.as_array()?;
    let suffixes = runtime_asset_suffixes();
    for suffix in &suffixes {
        for asset in assets {
            let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if !name.starts_with("llama-") || !name.ends_with(suffix) {
                continue;
            }
            let url = asset
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !url.starts_with("https://") {
                continue;
            }
            return Some((name.to_string(), url.to_string()));
        }
    }
    None
}

fn release_asset_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .user_agent(DOWNLOAD_USER_AGENT)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| format!("NETWORK_ERROR: {error}"))
}

fn resolve_runtime_asset() -> Result<(String, String), String> {
    let candidates = runtime_asset_candidates();
    if candidates.is_empty() {
        return Err("NETWORK_ERROR: No llama-server runtime build is available for this platform.".into());
    }
    if let Ok(client) = release_asset_client() {
        for api in [LLAMA_CPP_RELEASES_API, LLAMA_CPP_LATEST_API] {
            if let Ok(response) = client.get(api).send() {
                if response.status().is_success() {
                    if let Ok(value) = response.json::<serde_json::Value>() {
                        if let Some(asset) = select_runtime_asset_from_release(&value) {
                            return Ok(asset);
                        }
                    }
                }
            }
        }
    }
    // API unavailable (rate limit/offline): construct the pinned URL directly.
    let name = candidates[0].clone();
    let url = format!("{LLAMA_CPP_DOWNLOAD_BASE}/{name}");
    Ok((name, url))
}

/// Extracts `llama-server` plus required shared libraries (`.dll`, `.dylib`,
/// `.so`) from a llama.cpp release zip into `bin_dir`, flattening any nested
/// directory and marking files executable on Unix.
fn extract_runtime_zip(zip_path: &Path, bin_dir: &Path) -> Result<Vec<String>, String> {
    let file = File::open(zip_path).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("NETWORK_ERROR: invalid llama-server runtime archive: {e}"))?;
    std::fs::create_dir_all(bin_dir).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let server_name = executable_name("llama-server");
    let mut extracted = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("NETWORK_ERROR: llama-server archive entry: {e}"))?;
        if !entry.is_file() {
            continue;
        }
        let entry_name = entry.name().to_string();
        let Some(file_name) = Path::new(&entry_name).file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if file_name.is_empty() || file_name == "." || file_name == ".." {
            continue;
        }
        let lower = file_name.to_ascii_lowercase();
        let keep = lower == server_name.to_ascii_lowercase()
            || lower.ends_with(".dll")
            || lower.ends_with(".dylib")
            || lower.ends_with(".so")
            || lower.contains(".so.");
        if !keep {
            continue;
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry
            .read_to_end(&mut bytes)
            .map_err(|e| format!("NETWORK_ERROR: reading llama-server archive entry: {e}"))?;
        let destination = bin_dir.join(file_name);
        if destination.exists() {
            let _ = std::fs::remove_file(&destination);
        }
        std::fs::write(&destination, bytes).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o755));
        }
        extracted.push(file_name.to_string());
    }
    if !extracted
        .iter()
        .any(|name| name.eq_ignore_ascii_case(&server_name))
    {
        return Err(format!(
            "NETWORK_ERROR: llama-server runtime archive did not contain {server_name}."
        ));
    }
    let _ = std::fs::remove_dir_all(bin_dir.join("__none__"));
    Ok(extracted)
}

fn runtime_binary_path(bin_dir: &Path) -> PathBuf {
    bin_dir.join(executable_name("llama-server"))
}

fn write_runtime_manifest(bin_dir: &Path, tag: &str, asset: &str) -> Result<(), String> {
    std::fs::create_dir_all(bin_dir).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let manifest = RuntimeManifest {
        tag: tag.to_string(),
        asset: asset.to_string(),
        binary: executable_name("llama-server"),
    };
    let raw = serde_json::to_vec_pretty(&manifest).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let path = bin_dir.join(RUNTIME_MANIFEST_FILE);
    std::fs::write(&path, raw).map_err(|e| format!("STORAGE_ERROR: {e}"))
}

#[allow(dead_code)]
fn read_runtime_manifest(bin_dir: &Path) -> Option<RuntimeManifest> {
    let raw = std::fs::read_to_string(bin_dir.join(RUNTIME_MANIFEST_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn fetch_runtime(
    app: &tauri::AppHandle,
    job_id: &str,
    tier: &'static TierSpec,
    cancel: &Arc<AtomicBool>,
    cache_root: &Path,
) -> Result<(), DownloadOutcome> {
    let (asset_name, asset_url) = resolve_runtime_asset().map_err(DownloadOutcome::Failed)?;
    let downloads = cache_root.join("runtime");
    std::fs::create_dir_all(&downloads)
        .map_err(|error| DownloadOutcome::Failed(format!("STORAGE_ERROR: {error}")))?;
    let zip_path = downloads.join(&asset_name);
    let part_path = downloads.join(format!("{asset_name}.part"));
    let bytes = download_file(
        app,
        job_id,
        tier,
        "runtime",
        cancel,
        &asset_url,
        &zip_path,
        &part_path,
        None,
    )?;
    if cancel.load(Ordering::SeqCst) {
        return Err(DownloadOutcome::Cancelled);
    }
    update_download_state(job_id, "verifying", bytes, bytes);
    emit_progress(app, tier, "verifying", "verifying", bytes, bytes, None);
    let bin_dir = runtime_bin_dir(app).map_err(DownloadOutcome::Failed)?;
    extract_runtime_zip(&zip_path, &bin_dir).map_err(DownloadOutcome::Failed)?;
    let binary = runtime_binary_path(&bin_dir);
    let valid = std::fs::metadata(&binary)
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false);
    if !valid {
        return Err(DownloadOutcome::Failed(format!(
            "NETWORK_ERROR: llama-server runtime extraction failed ({} missing).",
            binary.display()
        )));
    }
    write_runtime_manifest(&bin_dir, LLAMA_CPP_RELEASE_TAG, &asset_name)
        .map_err(DownloadOutcome::Failed)?;
    let _ = std::fs::remove_file(&zip_path);
    update_download_state(job_id, "runtime", bytes, bytes);
    emit_progress(app, tier, "downloading", "runtime", bytes, bytes, None);
    Ok(())
}

fn run_download(
    app: tauri::AppHandle,
    tier: &'static TierSpec,
    job_id: String,
    include_vision: bool,
    cancel: Arc<AtomicBool>,
) {
    let Ok(dir) = tier_dir_for_app(&app, tier) else {
        return fail_download(
            &app,
            &job_id,
            tier,
            "verifying",
            0,
            0,
            "STORAGE_ERROR: model directory unavailable".into(),
        );
    };
    if let Err(error) = std::fs::create_dir_all(&dir) {
        return fail_download(
            &app,
            &job_id,
            tier,
            "verifying",
            0,
            0,
            format!("STORAGE_ERROR: {error}"),
        );
    }
    let weights_path = dir.join(tier.weights_file);
    let mmproj_path = dir.join(tier.mmproj_file);
    let existing = inspect_install(&dir, tier);
    let need_weights = !existing.installed;
    let need_mmproj = include_vision && !existing.mmproj_installed;
    let weights_part = dir.join(format!("{}.part", tier.weights_file));
    let mmproj_part = dir.join(format!("{}.part", tier.mmproj_file));
    let mut manifest = read_manifest(&dir).unwrap_or_default();

    // 1. Pinned on-demand llama-server runtime first when no binary exists.
    if find_llama_server(&app).is_none() {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        if let Some(root) = cache_root_for_app(&app).ok() {
            if let Err(outcome) = fetch_runtime(&app, &job_id, tier, &cancel, &root) {
                match outcome {
                    DownloadOutcome::Cancelled => return,
                    DownloadOutcome::Failed(message) => {
                        return fail_download(&app, &job_id, tier, "runtime", 0, 0, message)
                    }
                }
            }
        } else {
            return fail_download(
                &app,
                &job_id,
                tier,
                "runtime",
                0,
                0,
                "STORAGE_ERROR: runtime directory unavailable".into(),
            );
        }
    }

    // 2. Tier GGUF weights.
    if need_weights {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        match download_file(
            &app,
            &job_id,
            tier,
            "weights",
            &cancel,
            tier.weights_url,
            &weights_path,
            &weights_part,
            Some(tier.weights_size_bytes),
        ) {
            Ok(size) => {
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                update_download_state(&job_id, "verifying", size, size);
                emit_progress(&app, tier, "verifying", "verifying", size, size, None);
                let sha = match sha256_file(&weights_path) {
                    Ok(sha) => sha,
                    Err(error) => {
                        return fail_download(
                            &app,
                            &job_id,
                            tier,
                            "verifying",
                            size,
                            size,
                            format!("STORAGE_ERROR: {error}"),
                        )
                    }
                };
                manifest.weights_size = size;
                manifest.weights_sha256 = sha;
            }
            Err(DownloadOutcome::Cancelled) => return,
            Err(DownloadOutcome::Failed(message)) => {
                return fail_download(&app, &job_id, tier, "weights", 0, 0, message)
            }
        }
    } else if manifest.weights_size == 0 {
        manifest.weights_size = tier.weights_size_bytes;
    }

    // 3. Optional vision projector (`mmproj`).
    if need_mmproj {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        match download_file(
            &app,
            &job_id,
            tier,
            "vision",
            &cancel,
            tier.mmproj_url,
            &mmproj_path,
            &mmproj_part,
            Some(tier.mmproj_size_bytes),
        ) {
            Ok(size) => {
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                update_download_state(&job_id, "verifying", size, size);
                emit_progress(&app, tier, "verifying", "verifying", size, size, None);
                let sha = match sha256_file(&mmproj_path) {
                    Ok(sha) => sha,
                    Err(error) => {
                        return fail_download(
                            &app,
                            &job_id,
                            tier,
                            "verifying",
                            size,
                            size,
                            format!("STORAGE_ERROR: {error}"),
                        )
                    }
                };
                manifest.mmproj_size = Some(size);
                manifest.mmproj_sha256 = Some(sha);
            }
            Err(DownloadOutcome::Cancelled) => return,
            Err(DownloadOutcome::Failed(message)) => {
                return fail_download(&app, &job_id, tier, "vision", 0, 0, message)
            }
        }
    }
    if cancel.load(Ordering::SeqCst) {
        return;
    }
    if let Err(error) = write_manifest(&dir, &manifest) {
        return fail_download(&app, &job_id, tier, "verifying", 0, 0, error);
    }
    let installed = inspect_install(&dir, tier);
    let runtime_ok = find_llama_server(&app).is_some();
    if !installed.installed
        || (include_vision && !installed.mmproj_installed)
        || !runtime_ok
    {
        return fail_download(
            &app,
            &job_id,
            tier,
            "verifying",
            installed.size_bytes,
            installed.size_bytes,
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
        tier,
        "ready",
        "ready",
        installed.size_bytes,
        installed.size_bytes,
        None,
    );
}

#[tauri::command]
pub async fn local_llm_download(
    app: tauri::AppHandle,
    request: LocalLlmDownloadRequest,
) -> Result<LocalLlmDownloadResponse, String> {
    crate::offload::write(move || local_llm_download_blocking(app, request)).await
}

fn local_llm_download_blocking(
    app: tauri::AppHandle,
    request: LocalLlmDownloadRequest,
) -> Result<LocalLlmDownloadResponse, String> {
    // Contract: omitted/null `tierId` defaults to the RAM-recommended tier.
    let tier = match request
        .tier_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(raw) => tier_by_id(raw)
            .ok_or_else(|| format!("INVALID_INPUT: Unknown local model tier: {raw}"))?,
        None => recommended_tier_for_ram(detect_system_ram_gb()),
    };
    let dir = tier_dir_for_app(&app, tier)?;
    {
        let guard = state()
            .lock()
            .map_err(|_| "STORAGE_ERROR: local model state unavailable")?;
        if guard.downloading.is_some() {
            return Err("DOWNLOAD_IN_PROGRESS: A local model download is already running.".into());
        }
    }
    persist_selected_tier(&app, tier);
    std::fs::create_dir_all(&dir).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let existing = inspect_install(&dir, tier);
    let runtime_present = find_llama_server(&app).is_some();
    if existing.installed
        && (!request.include_vision || existing.mmproj_installed)
        && runtime_present
    {
        let job_id = uuid::Uuid::new_v4().to_string();
        emit_progress(
            &app,
            tier,
            "ready",
            "ready",
            existing.size_bytes,
            existing.size_bytes,
            None,
        );
        return Ok(LocalLlmDownloadResponse { job_id });
    }
    let mut needed_bytes = 0u64;
    if !existing.installed {
        needed_bytes += tier.weights_size_bytes;
    }
    if request.include_vision && !existing.mmproj_installed {
        needed_bytes += tier.mmproj_size_bytes;
    }
    if !runtime_present {
        needed_bytes += RUNTIME_ESTIMATE_BYTES;
    }
    if needed_bytes > 0 {
        if let Ok(available) = fs2::available_space(&dir) {
            if available < needed_bytes.saturating_mul(105) / 100 {
                return Err(format!(
                    "DISK_SPACE: Need about {} MB free to download {}; only {} MB available.",
                    needed_bytes / (1024 * 1024),
                    tier.label,
                    available / (1024 * 1024)
                ));
            }
        }
    }
    let job_id = uuid::Uuid::new_v4().to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut guard = state()
            .lock()
            .map_err(|_| "STORAGE_ERROR: local model state unavailable")?;
        if guard.downloading.is_some() {
            return Err("DOWNLOAD_IN_PROGRESS: A local model download is already running.".into());
        }
        guard.last_error = None;
        guard.downloading = Some(DownloadState {
            job_id: job_id.clone(),
            tier_id: tier.id.to_string(),
            cancel: cancel.clone(),
            stage: "runtime".to_string(),
            downloaded: 0,
            total: 0,
        });
    }
    emit_progress(&app, tier, "downloading", "runtime", 0, 0, None);
    let worker_app = app.clone();
    let worker_job = job_id.clone();
    std::thread::spawn(move || {
        run_download(worker_app, tier, worker_job, request.include_vision, cancel);
    });
    Ok(LocalLlmDownloadResponse { job_id })
}

#[tauri::command]
pub async fn local_llm_cancel_download(
    app: tauri::AppHandle,
) -> Result<LocalLlmCancelDownloadResponse, String> {
    crate::offload::write(move || local_llm_cancel_download_blocking(app)).await
}

fn local_llm_cancel_download_blocking(
    app: tauri::AppHandle,
) -> Result<LocalLlmCancelDownloadResponse, String> {
    let active = {
        let mut guard = state()
            .lock()
            .map_err(|_| "STORAGE_ERROR: local model state unavailable")?;
        if let Some(active) = guard.downloading.take() {
            active.cancel.store(true, Ordering::SeqCst);
            guard.last_error = None;
            Some((active.tier_id, active.stage, active.downloaded, active.total))
        } else {
            None
        }
    };
    if let Some((tier_id, stage, downloaded, total)) = active {
        let tier = tier_by_id(&tier_id).unwrap_or_else(|| selected_tier_for_app(&app));
        emit_progress(
            &app,
            tier,
            "cancelled",
            &stage,
            downloaded,
            total,
            None,
        );
    }
    Ok(LocalLlmCancelDownloadResponse { ok: true })
}

fn delete_tier_files(dir: &Path, tier: &TierSpec) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    let mut candidates = vec![
        dir.join(tier.weights_file),
        dir.join(tier.mmproj_file),
        dir.join(format!("{}.part", tier.weights_file)),
        dir.join(format!("{}.part", tier.mmproj_file)),
        dir.join(MANIFEST_FILE),
    ];
    if let Ok(entries) = std::fs::read_dir(dir) {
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
    // Remove the tier directory when empty (ignore non-empty errors).
    let _ = std::fs::remove_dir(dir);
    Ok(())
}

#[tauri::command]
pub async fn local_llm_delete(
    app: tauri::AppHandle,
    request: Option<LocalLlmDeleteRequest>,
) -> Result<LocalLlmDeleteResponse, String> {
    crate::offload::write(move || local_llm_delete_blocking(app, request)).await
}

fn local_llm_delete_blocking(
    app: tauri::AppHandle,
    request: Option<LocalLlmDeleteRequest>,
) -> Result<LocalLlmDeleteResponse, String> {
    let explicit = request.as_ref().and_then(|request| request.tier_id.as_deref());
    let mut tier = match resolve_tier_request(&app, explicit) {
        Ok(tier) => tier,
        Err(error) => return Err(error),
    };
    if explicit.is_none() {
        // Prefer the selected tier when installed; otherwise delete an
        // installed tier if one exists, falling back to the selected tier.
        let selected_dir = tier_dir_for_app(&app, tier)?;
        if !inspect_install(&selected_dir, tier).installed {
            for candidate in &TIERS {
                if let Ok(dir) = tier_dir_for_app(&app, candidate) {
                    if inspect_install(&dir, candidate).installed {
                        tier = candidate;
                        break;
                    }
                }
            }
        }
    }
    if let Err(error) = stop_server_internal() {
        return Err(format!("MODEL_IN_USE: {error}"));
    }
    let dir = tier_dir_for_app(&app, tier)?;
    // Cancel any in-flight download before deleting its files.
    if let Ok(mut guard) = state().lock() {
        if let Some(active) = guard.downloading.take() {
            active.cancel.store(true, Ordering::SeqCst);
            let cancelled_tier = tier_by_id(&active.tier_id).unwrap_or(tier);
            emit_progress(
                &app,
                cancelled_tier,
                "cancelled",
                &active.stage,
                active.downloaded,
                active.total,
                None,
            );
        }
        guard.last_error = None;
    }
    delete_tier_files(&dir, tier)?;
    Ok(LocalLlmDeleteResponse { ok: true })
}

// ---------------------------------------------------------------------------
// Managed llama-server lifecycle
// ---------------------------------------------------------------------------

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate
            .metadata()
            .map(|meta| meta.is_file() && meta.len() > 0)
            .unwrap_or(false)
        {
            return Some(candidate);
        }
    }
    None
}

fn is_nonempty_file(path: &Path) -> bool {
    path.metadata()
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
}

fn find_llama_server(app: &tauri::AppHandle) -> Option<PathBuf> {
    let name = executable_name("llama-server");
    if let Ok(explicit) = std::env::var("PRISM_LLAMA_SERVER") {
        let path = PathBuf::from(explicit);
        if is_nonempty_file(&path) {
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
        if is_nonempty_file(&candidate) {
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
    tier: &TierSpec,
    port: u16,
    gpu: bool,
) -> Result<(Child, String), String> {
    let weights = dir.join(tier.weights_file);
    let mmproj = dir.join(tier.mmproj_file);
    let mut command = Command::new(binary);
    command
        .arg("--model")
        .arg(&weights)
        .arg("--host")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(port.to_string())
        .arg("--alias")
        .arg(tier.model_id)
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

fn healthy_running(guard: &mut LlmState) -> Option<(String, String)> {
    if let Some(server) = guard.server.as_mut() {
        match server.child.try_wait() {
            Ok(None) => return Some((server.endpoint_url.clone(), server.model_id.clone())),
            _ => {
                guard.server = None;
            }
        }
    }
    None
}

/// Starts the managed `llama-server` for a verified tier. Callers must have
/// already checked that the tier is installed and resolved its cache dir.
async fn start_tier_server(
    app: &tauri::AppHandle,
    tier: &'static TierSpec,
    dir: &Path,
) -> Result<LocalLlmStartResponse, String> {
    let binary = find_llama_server(app).ok_or_else(|| {
        "START_FAILED: llama-server runtime not installed. Run local_llm_download to fetch it."
            .to_string()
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
        let (mut child, endpoint) = match spawn_llama_server(&binary, dir, tier, port, gpu) {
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
                let details = log_tail(dir, attempt);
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
    persist_selected_tier(app, tier);
    {
        let mut guard = state()
            .lock()
            .map_err(|_| "START_FAILED: local model state unavailable")?;
        if let Some((endpoint, model_id)) = healthy_running(&mut guard) {
            let mut child = child;
            let _ = child.kill();
            let _ = child.wait();
            return Ok(LocalLlmStartResponse {
                endpoint_url: endpoint,
                model_id,
            });
        }
        guard.server = Some(ServerState {
            child,
            endpoint_url: endpoint.clone(),
            model_id: tier.model_id.to_string(),
        });
        guard.last_error = None;
    }
    Ok(LocalLlmStartResponse {
        endpoint_url: endpoint,
        model_id: tier.model_id.to_string(),
    })
}

enum Start {
    Running(LocalLlmStartResponse),
    Launch(&'static TierSpec, PathBuf),
}

fn prepare_start(
    app: tauri::AppHandle,
    request: Option<LocalLlmStartRequest>,
) -> Result<Start, String> {
    {
        let mut guard = state()
            .lock()
            .map_err(|_| "START_FAILED: local model state unavailable")?;
        if let Some((endpoint, model_id)) = healthy_running(&mut guard) {
            return Ok(Start::Running(LocalLlmStartResponse {
                endpoint_url: endpoint,
                model_id,
            }));
        }
    }
    let explicit = request.as_ref().and_then(|request| request.tier_id.as_deref());
    let mut tier = resolve_tier_request(&app, explicit)?;
    let mut dir = tier_dir_for_app(&app, tier)?;
    if explicit.is_none() && !inspect_install(&dir, tier).installed {
        // "selected/installed tier": if the stored selection is missing, start
        // an installed tier when one exists.
        for candidate in &TIERS {
            if let Ok(candidate_dir) = tier_dir_for_app(&app, candidate) {
                if inspect_install(&candidate_dir, candidate).installed {
                    tier = candidate;
                    dir = candidate_dir;
                    break;
                }
            }
        }
    }
    let install = inspect_install(&dir, tier);
    if !install.installed {
        if dir.join(tier.weights_file).exists() {
            return Err(
                "MODEL_INVALID: Local model files failed verification; delete and download again."
                    .into(),
            );
        }
        return Err(format!(
            "MODEL_MISSING: Download the {} model first.",
            tier.label
        ));
    }
    Ok(Start::Launch(tier, dir))
}

#[tauri::command]
pub async fn local_llm_start(
    app: tauri::AppHandle,
    request: Option<LocalLlmStartRequest>,
) -> Result<LocalLlmStartResponse, String> {
    // The health check and the file verification must not hold an async worker.
    let prepared = app.clone();
    match crate::offload::read(move || prepare_start(prepared, request)).await? {
        Start::Running(response) => Ok(response),
        Start::Launch(tier, dir) => start_tier_server(&app, tier, &dir).await,
    }
}

/// Resolves, verifies, and (re)starts the managed `llama-server` for a Qwen
/// 3.5 tier, returning `(endpoint_url, model_id)` ready for OpenAI-compatible
/// requests. A blank `tier_or_model` uses the selected or installed tier.
/// Reuses a healthy server already serving the requested tier without restart.
pub async fn ensure_started_for_tier(
    app: &tauri::AppHandle,
    tier_or_model: Option<&str>,
) -> Result<(String, String), String> {
    let requested = tier_or_model
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let tier = match requested {
        Some(value) => tier_for_model_or_id(value)
            .ok_or_else(|| format!("INVALID_INPUT: Unknown local model tier: {value}"))?,
        None => selected_or_installed_tier(app),
    };
    let dir = tier_dir_for_app(app, tier)?;
    let install = inspect_install(&dir, tier);
    if !install.installed {
        if dir.join(tier.weights_file).exists() {
            return Err(
                "MODEL_INVALID: Local model files failed verification; delete and download again."
                    .into(),
            );
        }
        return Err(format!(
            "MODEL_MISSING: Qwen 3.5 tier '{}' is not downloaded yet. Download it in Settings → AI assistant.",
            tier.id
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut attempts = 0usize;
    loop {
        {
            let mut guard = state()
                .lock()
                .map_err(|_| "START_FAILED: local model state unavailable")?;
            if let Some((endpoint, model_id)) = healthy_running(&mut guard) {
                if model_id == tier.model_id {
                    return Ok((endpoint, model_id));
                }
            }
        }
        if STARTING.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return Err(
                    "START_FAILED: Timed out waiting for the local model to start.".into(),
                );
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        }
        attempts += 1;
        if attempts > 3 {
            return Err("START_FAILED: The requested local model could not be started.".into());
        }
        // Switching tiers: stop the server currently serving a different tier.
        if let Err(error) = stop_server_internal() {
            return Err(format!("START_FAILED: {error}"));
        }
        match start_tier_server(app, tier, &dir).await {
            Ok(response) if response.model_id == tier.model_id => {
                return Ok((response.endpoint_url, response.model_id));
            }
            Ok(_) => {
                // Another tier won a concurrent start race; stop it and retry.
                let _ = stop_server_internal();
                continue;
            }
            Err(error) if error.contains("already starting") => continue,
            Err(error) => return Err(error),
        }
    }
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
pub async fn local_llm_stop(
    _app: tauri::AppHandle,
) -> Result<LocalLlmStopResponse, String> {
    crate::offload::write(move || local_llm_stop_blocking(_app)).await
}

fn local_llm_stop_blocking(
    _app: tauri::AppHandle,
) -> Result<LocalLlmStopResponse, String> {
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
    let Some((endpoint, _)) = healthy_running(&mut guard) else {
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

    fn fake_manifest(dir: &Path, tier: &TierSpec, weights_len: u64, mmproj_len: Option<u64>) {
        std::fs::write(dir.join(tier.weights_file), vec![b'w'; weights_len as usize]).unwrap();
        if let Some(len) = mmproj_len {
            std::fs::write(dir.join(tier.mmproj_file), vec![b'm'; len as usize]).unwrap();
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
    fn ram_recommended_tier_matches_contract() {
        assert_eq!(recommended_tier_for_ram(8).id, "qwen3.5-4b");
        assert_eq!(recommended_tier_for_ram(12).id, "qwen3.5-4b");
        assert_eq!(recommended_tier_for_ram(13).id, "qwen3.5-9b");
        assert_eq!(recommended_tier_for_ram(16).id, "qwen3.5-9b");
        assert_eq!(recommended_tier_for_ram(23).id, "qwen3.5-9b");
        assert_eq!(recommended_tier_for_ram(24).id, "qwen3.5-35b-a3b");
        assert_eq!(recommended_tier_for_ram(64).id, "qwen3.5-35b-a3b");
        assert_eq!(recommended_tier_id_for_ram(0), "qwen3.5-4b");
    }

    #[test]
    fn ram_bytes_round_to_whole_gigabytes() {
        let gib = 1024u64 * 1024 * 1024;
        assert_eq!(ram_gb_from_bytes(8 * gib), 8);
        assert_eq!(ram_gb_from_bytes((15.8 * gib as f64) as u64), 16);
        assert_eq!(ram_gb_from_bytes((31.9 * gib as f64) as u64), 32);
        assert_eq!(ram_gb_from_bytes(1), 1);
        assert!(detect_system_ram_gb() >= 1);
    }

    #[test]
    fn tier_metadata_uses_verified_unsloth_repos_and_sizes() {
        assert_eq!(TIERS[0].id, "qwen3.5-4b");
        assert_eq!(TIERS[0].label, "Qwen 3.5 4B");
        assert_eq!(TIERS[0].model_id, "Qwen3.5-4B-Q4_K_M");
        assert_eq!(TIERS[0].min_ram_gb, 8);
        assert_eq!(TIERS[0].weights_size_bytes, 2_740_937_888);
        assert_eq!(TIERS[0].mmproj_size_bytes, 672_423_616);
        assert_eq!(
            TIERS[0].weights_url,
            "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-Q4_K_M.gguf"
        );
        assert_eq!(
            TIERS[0].mmproj_url,
            "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/mmproj-F16.gguf"
        );

        assert_eq!(TIERS[1].id, "qwen3.5-9b");
        assert_eq!(TIERS[1].weights_size_bytes, 5_680_522_464);
        assert_eq!(TIERS[1].mmproj_size_bytes, 918_166_080);
        assert_eq!(
            TIERS[1].weights_url,
            "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/Qwen3.5-9B-Q4_K_M.gguf"
        );
        assert_eq!(
            TIERS[1].mmproj_url,
            "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/mmproj-F16.gguf"
        );

        assert_eq!(TIERS[2].id, "qwen3.5-35b-a3b");
        assert_eq!(TIERS[2].model_id, "Qwen3.5-35B-A3B-Q4_K_M");
        assert_eq!(TIERS[2].weights_size_bytes, 22_016_023_168);
        assert_eq!(TIERS[2].mmproj_size_bytes, 899_283_648);
        assert_eq!(
            TIERS[2].weights_url,
            "https://huggingface.co/unsloth/Qwen3.5-35B-A3B-GGUF/resolve/main/Qwen3.5-35B-A3B-Q4_K_M.gguf"
        );
        assert_eq!(
            TIERS[2].mmproj_url,
            "https://huggingface.co/unsloth/Qwen3.5-35B-A3B-GGUF/resolve/main/mmproj-F16.gguf"
        );

        for tier in &TIERS {
            assert!(!tier.weights_url.contains("Qwen/Qwen3.5"));
            assert_eq!(tier.mmproj_file, "mmproj-F16.gguf");
            assert!(tier.weights_url.ends_with(tier.weights_file));
            assert_eq!(tier_by_id(tier.id).map(|found| found.id), Some(tier.id));
        }
        assert!(tier_by_id("not-a-tier").is_none());
        assert_eq!(MODEL_ID, "Qwen3.5-4B-Q4_K_M");
        assert_eq!(WEIGHTS_SIZE_BYTES, TIERS[0].weights_size_bytes);
        assert_eq!(MMPROJ_SIZE_BYTES, TIERS[0].mmproj_size_bytes);
    }

    #[test]
    fn tier_directories_are_stable_under_cache() {
        let cache = Path::new("/tmp/prism-cache");
        assert_eq!(model_dir_for_cache(cache), tier_dir_for_cache(cache, "qwen3.5-4b"));
        for tier in &TIERS {
            let dir = tier_dir_for_cache(cache, tier.id);
            assert!(dir.ends_with(format!("local-llm/{}", tier.id)));
            assert_eq!(dir, tier_dir_for_cache(cache, tier.id));
        }
    }

    #[test]
    fn install_state_requires_matching_manifest_sizes() {
        let tier = &TIERS[0];
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            inspect_install(dir.path(), tier),
            InstallState {
                installed: false,
                mmproj_installed: false,
                size_bytes: 0
            }
        );
        fake_manifest(dir.path(), tier, 16, None);
        let state = inspect_install(dir.path(), tier);
        assert!(state.installed);
        assert!(!state.mmproj_installed);
        assert_eq!(state.size_bytes, 16);

        fake_manifest(dir.path(), tier, 16, Some(8));
        let with_vision = inspect_install(dir.path(), tier);
        assert!(with_vision.mmproj_installed);
        assert_eq!(with_vision.size_bytes, 24);

        // Tampering with the size invalidates the install.
        std::fs::write(dir.path().join(tier.weights_file), b"short").unwrap();
        let tampered = inspect_install(dir.path(), tier);
        assert!(!tampered.installed);
        assert!(!tampered.mmproj_installed);
        assert_eq!(tampered.size_bytes, 0);
    }

    #[test]
    fn missing_files_never_report_installed() {
        let tier = &TIERS[1];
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
        assert!(!inspect_install(dir.path(), tier).installed);
    }

    #[test]
    fn status_defaults_and_download_request_deserialize() {
        let request: LocalLlmDownloadRequest = serde_json::from_value(
            serde_json::json!({"tierId": "qwen3.5-9b", "includeVision": false}),
        )
        .unwrap();
        assert_eq!(request.tier_id.as_deref(), Some("qwen3.5-9b"));
        assert!(!request.include_vision);
        let default: LocalLlmDownloadRequest =
            serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(default.include_vision);
        assert!(default.tier_id.is_none());

        let delete: LocalLlmDeleteRequest =
            serde_json::from_value(serde_json::json!({"tierId": "qwen3.5-4b"})).unwrap();
        assert_eq!(delete.tier_id.as_deref(), Some("qwen3.5-4b"));
        let start: LocalLlmStartRequest = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(start.tier_id.is_none());
    }

    #[test]
    fn status_payload_matches_contract_shape() {
        let status_json = serde_json::to_value(LocalLlmStatus {
            model_id: TIERS[1].model_id.into(),
            installed: true,
            mmproj_installed: true,
            runtime_installed: true,
            running: false,
            endpoint_url: None,
            downloading: false,
            progress: 1.0,
            size_bytes: TIERS[1].weights_size_bytes + TIERS[1].mmproj_size_bytes,
            system_ram_gb: 16,
            recommended_tier: "qwen3.5-9b".into(),
            selected_tier: "qwen3.5-9b".into(),
            tiers: TIERS
                .iter()
                .map(|tier| LocalLlmTierStatus {
                    id: tier.id.into(),
                    label: tier.label.into(),
                    min_ram_gb: tier.min_ram_gb,
                    weights_size_bytes: tier.weights_size_bytes,
                    mmproj_size_bytes: tier.mmproj_size_bytes,
                    installed: tier.id == "qwen3.5-9b",
                    mmproj_installed: tier.id == "qwen3.5-9b",
                    recommended: tier.id == "qwen3.5-9b",
                })
                .collect(),
            error: None,
        })
        .unwrap();
        assert_eq!(status_json["modelId"], "Qwen3.5-9B-Q4_K_M");
        assert_eq!(status_json["mmprojInstalled"], true);
        assert_eq!(status_json["runtimeInstalled"], true);
        assert_eq!(status_json["systemRamGb"], 16);
        assert_eq!(status_json["recommendedTier"], "qwen3.5-9b");
        assert_eq!(status_json["selectedTier"], "qwen3.5-9b");
        assert_eq!(status_json["tiers"].as_array().unwrap().len(), 3);
        let tier_json = &status_json["tiers"][0];
        assert_eq!(tier_json["id"], "qwen3.5-4b");
        assert_eq!(tier_json["label"], "Qwen 3.5 4B");
        assert_eq!(tier_json["minRamGb"], 8);
        assert_eq!(tier_json["weightsSizeBytes"], 2_740_937_888u64);
        assert_eq!(tier_json["mmprojSizeBytes"], 672_423_616u64);
        assert_eq!(tier_json["installed"], false);
        assert_eq!(tier_json["recommended"], false);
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
    fn selected_tier_round_trips_and_rejects_unknown_ids() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_selected_tier_at(dir.path()).is_none());
        write_selected_tier_at(dir.path(), "qwen3.5-9b").unwrap();
        assert_eq!(
            load_selected_tier_at(dir.path()).map(|tier| tier.id),
            Some("qwen3.5-9b")
        );
        std::fs::write(
            dir.path().join(SELECTED_FILE),
            r#"{"tierId":"unknown-tier"}"#,
        )
        .unwrap();
        assert!(load_selected_tier_at(dir.path()).is_none());
    }

    #[test]
    fn progress_event_shape_matches_contract() {
        let progress = DownloadProgress {
            model_id: TIERS[1].model_id.into(),
            tier_id: "qwen3.5-9b".into(),
            phase: "downloading".into(),
            stage: Some("weights".into()),
            downloaded_bytes: 1,
            total_bytes: 4,
            progress: 0.25,
            error: None,
        };
        let value = serde_json::to_value(progress).unwrap();
        assert_eq!(value["modelId"], "Qwen3.5-9B-Q4_K_M");
        assert_eq!(value["tierId"], "qwen3.5-9b");
        assert_eq!(value["phase"], "downloading");
        assert_eq!(value["stage"], "weights");
        assert_eq!(value["downloadedBytes"], 1);
        assert_eq!(value["totalBytes"], 4);
        assert_eq!(value["progress"], 0.25);
        assert!(value["error"].is_null());
    }

    #[test]
    fn runtime_asset_names_cover_host_platform() {
        let candidates = runtime_asset_candidates();
        assert!(!candidates.is_empty());
        for name in &candidates {
            assert!(name.starts_with(&format!("llama-{LLAMA_CPP_RELEASE_TAG}-")));
            assert!(name.ends_with(".zip"));
        }
        #[cfg(target_os = "windows")]
        assert!(candidates[0].ends_with("-bin-win-cpu-x64.zip"));
        #[cfg(target_os = "macos")]
        assert!(candidates[0].contains("-bin-macos-"));
        #[cfg(all(unix, not(target_os = "macos")))]
        assert!(candidates[0].contains("-bin-ubuntu-"));
    }

    #[test]
    fn release_json_asset_selection_prefers_cpu_package() {
        let suffixes = runtime_asset_suffixes();
        let preferred = format!("llama-{LLAMA_CPP_RELEASE_TAG}{}", suffixes[0]);
        let release = serde_json::json!({
            "assets": [
                {"name": "some-other-file.zip", "browser_download_url": "https://example.test/other.zip"},
                {"name": preferred, "browser_download_url": "https://example.test/llama.zip"}
            ]
        });
        let selected = select_runtime_asset_from_release(&release).unwrap();
        assert_eq!(selected.0, preferred);
        assert_eq!(selected.1, "https://example.test/llama.zip");
        assert!(select_runtime_asset_from_release(&serde_json::json!({"assets": []})).is_none());
    }

    #[test]
    fn extract_runtime_zip_keeps_server_and_shared_libraries() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("runtime.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            writer
                .start_file("build/bin/llama-server.exe", options)
                .unwrap();
            writer.write_all(b"server-binary").unwrap();
            writer
                .start_file("build/bin/ggml-base.dll", options)
                .unwrap();
            writer.write_all(b"dll").unwrap();
            writer
                .start_file("build/bin/llama-cli.exe", options)
                .unwrap();
            writer.write_all(b"ignored").unwrap();
            writer.finish().unwrap();
        }
        let bin_dir = dir.path().join("bin");
        let extracted = extract_runtime_zip(&zip_path, &bin_dir).unwrap();
        assert!(extracted.iter().any(|name| name == "llama-server.exe"));
        assert!(extracted.iter().any(|name| name == "ggml-base.dll"));
        assert!(!extracted.iter().any(|name| name == "llama-cli.exe"));
        assert!(is_nonempty_file(&bin_dir.join("llama-server.exe")));
        assert!(is_nonempty_file(&bin_dir.join("ggml-base.dll")));
    }

    #[test]
    fn r2_w1_m2_tier_for_model_or_id_matches_tier_model_and_prefixed_forms() {
        for tier in &TIERS {
            assert_eq!(tier_for_model_or_id(tier.id).map(|t| t.id), Some(tier.id));
            assert_eq!(
                tier_for_model_or_id(&tier.id.to_ascii_uppercase()).map(|t| t.id),
                Some(tier.id)
            );
            assert_eq!(
                tier_for_model_or_id(tier.model_id).map(|t| t.id),
                Some(tier.id)
            );
            assert_eq!(
                tier_for_model_or_id(&tier.model_id.to_ascii_lowercase()).map(|t| t.id),
                Some(tier.id)
            );
            assert_eq!(
                tier_for_model_or_id(&format!("{PROVIDER_ID}:{}", tier.id)).map(|t| t.id),
                Some(tier.id)
            );
        }
        assert_eq!(
            tier_for_model_or_id("Qwen3.5-9B-Q4_K_M.gguf").map(|t| t.id),
            Some("qwen3.5-9b")
        );
        assert_eq!(
            tier_for_model_or_id("prism-local:Qwen3.5-35B-A3B-Q4_K_M").map(|t| t.id),
            Some("qwen3.5-35b-a3b")
        );
        assert!(tier_for_model_or_id("").is_none());
        assert!(tier_for_model_or_id("   ").is_none());
        assert!(tier_for_model_or_id("prism-local:").is_none());
        assert!(tier_for_model_or_id("qwen3.5:9b").is_none());
        assert!(tier_for_model_or_id("openai/gpt-4o-mini").is_none());
    }

    #[test]
    fn r2_w1_m2_provider_constants_and_tier_spec_models() {
        assert_eq!(PROVIDER_ID, "prism-local");
        assert_eq!(SENTINEL_BASE_URL, "local://prism-qwen");
        assert!(is_sentinel_base_url("local://prism-qwen"));
        assert!(is_sentinel_base_url(" LOCAL://PRISM-QWEN "));
        assert!(!is_sentinel_base_url("http://127.0.0.1:11434/v1"));
        let specs = tier_spec_models();
        assert_eq!(specs.len(), TIERS.len());
        for (spec, tier) in specs.iter().zip(TIERS.iter()) {
            assert_eq!(spec.id, tier.id);
            assert_eq!(spec.label, format!("{} (Local)", tier.label));
            assert!(spec.supports_tools);
            assert!(!spec.supports_vision);
        }
    }
}
