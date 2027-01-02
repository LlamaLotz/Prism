//! Runtime configuration bridge.
//!
//! The full `AppSettings` model (vault, AI, appearance, editor, linking,
//! system) is owned by Rust and persisted as JSON at `~/.prism/settings.json`
//! — the single source of truth. The frontend loads it over IPC on startup
//! (migrating legacy localStorage settings on first run) and saves it back
//! whenever the user hits Save in the Settings page.
//!
//! Field names use `#[serde(rename_all = "camelCase")]` so the wire format
//! matches the TypeScript `AppSettings` interface exactly — no mapping layer
//! needed on either side.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::Manager;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct OmniRouteConfig {
    /// Provider id from the frontend API provider registry.
    pub provider: String,
    pub api_key: String,
    #[serde(default)]
    pub credential_ref: String,
    /// Credential strategy: `api_key` (default) or `oauth`.
    #[serde(default = "default_auth_mode")]
    pub auth_mode: String,
    /// Human-readable account label for OAuth credentials.
    #[serde(default)]
    pub account_label: Option<String>,
    /// Provider whose OAuth flow issued the credential.
    #[serde(default)]
    pub oauth_provider: Option<String>,
    /// Unix epoch milliseconds when the OAuth access token expires.
    #[serde(default)]
    pub token_expires_at: Option<i64>,
    pub base_url: String,
    pub model: String,
    pub temperature: f32,
    pub inject_user_profile: bool,
    /// Free-form user context injected into AI system prompts when
    /// `inject_user_profile` is enabled.
    pub user_profile: String,
}

pub fn default_auth_mode() -> String {
    "api_key".to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct AppearanceConfig {
    /// Visual archetype: industrial, glass, or gloss.
    pub theme_style: String,
    /// Color scheme: dark or light.
    pub theme_mode: String,
    pub startup_view: String,
    pub default_graph_mode: String,
    pub background_pattern: String,
    pub ai_panel_open_on_start: bool,
    pub sidebar_collapsed_on_start: bool,
    pub link_hub_visible_by_default: bool,
    pub link_hub_default_height: f64,
    pub label_quality: String,
    pub auto_rotate_on_load: bool,
    pub auto_rotate_speed: f64,
    /// Brand accent color (hex) applied as the CSS --color-brand-* ramp.
    pub accent_color: String,
    /// Color of the button/slider hover underglow (hex).
    pub hover_glow_color: String,
    /// Base color for knowledge-graph nodes (hex).
    pub graph_node_color: String,
    /// Selected app icon (logo id, empty = default /logo.png).
    pub app_icon: String,
    /// Status line beside the sidebar logo; supports {date}/{time} tokens.
    pub sidebar_status_text: String,
    /// Opacity of Liquid Gloss glass surfaces.
    pub liquid_glass_opacity: f64,
    /// Liquid Gloss optical budget: full, balanced, or off.
    pub gloss_effects: String,
    /// Backdrop behind the app panels: none, prism, solar-system, stars, clouds.
    pub background_environment: String,
    /// Backdrop behind the graphs: none, match, or a scene name.
    #[serde(default = "default_graph_backdrop")]
    pub graph_backdrop: String,
    /// 3D knowledge-graph visual style: regular, neural, or classic.
    #[serde(default = "default_graph_3d_style")]
    pub graph_3d_style: String,
    /// When true, the Neural View requests block satellite geometry.
    #[serde(default)]
    pub neural_show_blocks: bool,
    /// When true, enables Neural View glow rendering.
    #[serde(default)]
    pub neural_glow: bool,
    /// Neural View color palette.
    #[serde(default = "default_neural_palette")]
    pub neural_palette: String,
    /// 3D brain display mode: living or static.
    #[serde(default = "default_brain_display")]
    pub brain_display: String,
    /// Dark theme variant (default or pure-black).
    #[serde(default = "default_dark_variant")]
    pub dark_variant: String,
    /// UI font selection; `theme-default` leaves the archetype font intact.
    #[serde(default = "default_ui_font")]
    pub ui_font: String,
    /// Editor font selection; empty matches the UI font.
    #[serde(default)]
    pub editor_font: String,
    /// Monospace font selection; empty uses the bundled default.
    #[serde(default)]
    pub mono_font: String,
    /// Whether knowledge-graph nodes carry bioluminescent glow.
    #[serde(default = "default_true")]
    pub graph_bioluminescence: bool,
    /// 3D brain graph note node size scale, clamped to `0.35..=2.50`.
    #[serde(
        default = "default_brain_node_size",
        deserialize_with = "deserialize_brain_node_size"
    )]
    pub brain_node_size: f64,
}

pub const BRAIN_NODE_SIZE_MIN: f64 = 0.35;
pub const BRAIN_NODE_SIZE_MAX: f64 = 2.50;

pub fn default_brain_node_size() -> f64 {
    1.0
}

/// Clamps a brain-node size value: non-finite falls back to the default `1.0`;
/// finite values outside `0.35..=2.50` are clamped into range.
pub fn clamp_brain_node_size(value: f64) -> f64 {
    if !value.is_finite() {
        return default_brain_node_size();
    }
    value.clamp(BRAIN_NODE_SIZE_MIN, BRAIN_NODE_SIZE_MAX)
}

fn deserialize_brain_node_size<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<f64>::deserialize(deserializer)?;
    Ok(match value {
        Some(value) => clamp_brain_node_size(value),
        None => default_brain_node_size(),
    })
}

pub fn default_graph_3d_style() -> String {
    "regular".to_string()
}

pub fn default_neural_palette() -> String {
    "prism-cyan".to_string()
}

const NEURAL_PALETTES: [&str; 5] = [
    "prism-cyan",
    "synapse-violet",
    "emerald",
    "solar-amber",
    "monochrome",
];

pub fn default_brain_display() -> String {
    "living".to_string()
}

fn default_dark_variant() -> String {
    "default".to_string()
}

fn default_ui_font() -> String {
    "theme-default".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct EditorConfig {
    #[serde(default = "default_editor_mode")]
    pub default_mode: String,
    pub autosave_debounce_ms: u64,
    pub full_render_line_threshold: u64,
    pub find_debounce_ms: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct LinkingConfig {
    pub auto_link_on_save: bool,
    #[serde(alias = "minSimilarityScore", alias = "min_similarity_score")]
    pub similarity_threshold: f32,
    pub embed_debounce_ms: u64,
    pub backfill_on_vault_open: bool,
    pub embedding_threads: usize,
    pub embedding_batch_size: usize,
    pub persist_node_positions: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct SystemConfig {
    pub watch_vault: bool,
    pub sync_h1_on_startup: bool,
    pub version_retention_days: u64,
}

/// Concurrency bounds for Notebook study material generation.
///
/// Persisted values are clamped on load/save and again at scheduling time so
/// hand-edited settings can never deadlock or oversubscribe the worker pool.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudyConfig {
    /// Minimum worker budget offered to the study scheduler (`1..=8`).
    pub min_workers: usize,
    /// Maximum concurrent study materials (`1..=8`, never below `min_workers`).
    pub max_workers: usize,
}

impl<'de> Deserialize<'de> for StudyConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        struct Wire {
            min_workers: usize,
            max_workers: usize,
        }
        impl Default for Wire {
            fn default() -> Self {
                let defaults = StudyConfig::default();
                Self {
                    min_workers: defaults.min_workers,
                    max_workers: defaults.max_workers,
                }
            }
        }
        let wire = Wire::deserialize(deserializer)?;
        let mut config = Self {
            min_workers: wire.min_workers,
            max_workers: wire.max_workers,
        };
        config.normalize();
        Ok(config)
    }
}

pub const STUDY_WORKERS_MIN: usize = 1;
pub const STUDY_WORKERS_MAX: usize = 8;

impl Default for StudyConfig {
    fn default() -> Self {
        Self {
            min_workers: 1,
            max_workers: 4,
        }
    }
}

impl StudyConfig {
    /// Returns normalized `(min, max)` worker bounds with
    /// `1 <= min <= max <= 8`.
    pub fn normalized_bounds(&self) -> (usize, usize) {
        let min = self.min_workers.clamp(STUDY_WORKERS_MIN, STUDY_WORKERS_MAX);
        let max = self
            .max_workers
            .clamp(STUDY_WORKERS_MIN, STUDY_WORKERS_MAX)
            .max(min);
        (min, max)
    }

    /// Clamps the stored fields in place to match [`normalized_bounds`].
    pub fn normalize(&mut self) {
        let (min, max) = self.normalized_bounds();
        self.min_workers = min;
        self.max_workers = max;
    }
}

/// Built-in ingestion engine selector (production runtime switch).
/// Python is the stable default; Rust is experimental and opt-in.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum IngestionEngine {
    Python,
    Rust,
}

impl Default for IngestionEngine {
    fn default() -> Self {
        Self::Python
    }
}

/// Full runtime configuration, wire-compatible with the frontend
/// `AppSettings` interface (camelCase keys).
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct RuntimeConfig {
    #[serde(default)]
    pub models: crate::knowledge::models::ModelSettings,
    #[serde(default)]
    pub vault_path: String,
    pub ingestion_script: String,
    #[serde(default)]
    pub ingestion_engine: IngestionEngine,
    /// Opt-in local `mrkrsl/web-search-mcp` client for web search.
    #[serde(default)]
    pub web_search_mcp_enabled: bool,
    /// Address of the user's own SearXNG server; empty when there is none.
    #[serde(default)]
    pub research_searxng_url: String,
    pub omni_route: OmniRouteConfig,
    pub appearance: AppearanceConfig,
    pub editor: EditorConfig,
    pub linking: LinkingConfig,
    pub system: SystemConfig,
    #[serde(default)]
    pub study: StudyConfig,
}

impl Default for OmniRouteConfig {
    fn default() -> Self {
        Self {
            provider: String::new(),
            api_key: String::new(),
            credential_ref: String::new(),
            auth_mode: default_auth_mode(),
            account_label: None,
            oauth_provider: None,
            token_expires_at: None,
            // No provider is assumed before the user picks one: an empty
            // endpoint/model is the unconfigured state, never a silent default.
            base_url: String::new(),
            model: String::new(),
            temperature: 0.7,
            inject_user_profile: false,
            user_profile: String::new(),
        }
    }
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            theme_style: "industrial".to_string(),
            theme_mode: "dark".to_string(),
            startup_view: "editor".to_string(),
            default_graph_mode: "2d".to_string(),
            background_pattern: "grid".to_string(),
            ai_panel_open_on_start: false,
            sidebar_collapsed_on_start: false,
            link_hub_visible_by_default: true,
            link_hub_default_height: 220.0,
            label_quality: "high".to_string(),
            auto_rotate_on_load: false,
            auto_rotate_speed: 0.67,
            accent_color: "#38BDF8".to_string(),
            hover_glow_color: "#38BDF8".to_string(),
            graph_node_color: "#38BDF8".to_string(),
            app_icon: String::new(),
            sidebar_status_text: "{time}".to_string(),
            liquid_glass_opacity: 0.93,
            gloss_effects: "balanced".to_string(),
            background_environment: "none".to_string(),
            graph_backdrop: default_graph_backdrop(),
            graph_3d_style: default_graph_3d_style(),
            neural_show_blocks: false,
            neural_glow: false,
            neural_palette: default_neural_palette(),
            brain_display: default_brain_display(),
            dark_variant: default_dark_variant(),
            ui_font: default_ui_font(),
            editor_font: String::new(),
            mono_font: String::new(),
            graph_bioluminescence: default_true(),
            brain_node_size: default_brain_node_size(),
        }
    }
}

impl AppearanceConfig {
    /// Normalizes server-clamped fields in place.
    pub fn normalize(&mut self) {
        self.brain_node_size = clamp_brain_node_size(self.brain_node_size);
        if self.background_environment != "none" && !BACKDROP_SCENES.contains(&self.background_environment.as_str()) {
            self.background_environment = "none".to_string();
        }
        if !matches!(self.graph_backdrop.as_str(), "none" | "match")
            && !BACKDROP_SCENES.contains(&self.graph_backdrop.as_str())
        {
            self.graph_backdrop = default_graph_backdrop();
        }
        if !NEURAL_PALETTES.contains(&self.neural_palette.as_str()) {
            self.neural_palette = default_neural_palette();
        }
    }
}

const BACKDROP_SCENES: [&str; 4] = ["prism", "solar-system", "stars", "clouds"];

fn default_graph_backdrop() -> String {
    "prism".to_string()
}

impl RuntimeConfig {
    /// Normalizes server-clamped sections in place.
    pub fn normalize(&mut self) {
        self.study.normalize();
        self.appearance.normalize();
    }
}

fn default_editor_mode() -> String { "edit".into() }

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            default_mode: default_editor_mode(),
            autosave_debounce_ms: 800,
            full_render_line_threshold: 8_000,
            find_debounce_ms: 1_000,
        }
    }
}

impl Default for LinkingConfig {
    fn default() -> Self {
        Self {
            auto_link_on_save: true,
            // Mirrors the engine's MIN_SIMILARITY_SCORE constant so the two
            // defaults can never drift apart.
            similarity_threshold: crate::engine::embeddings::MIN_SIMILARITY_SCORE,
            embed_debounce_ms: 4_000,
            backfill_on_vault_open: true,
            // fastembed intra-op thread cap (see vendor/fastembed patch).
            embedding_threads: 1,
            embedding_batch_size: crate::engine::embeddings::BACKFILL_BATCH_SIZE,
            persist_node_positions: true,
        }
    }
}

impl Default for SystemConfig {
    fn default() -> Self {
        Self {
            watch_vault: true,
            sync_h1_on_startup: true,
            version_retention_days: 0,
        }
    }
}




impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            models: Default::default(),
            vault_path: String::new(),
            ingestion_script: String::new(),
            ingestion_engine: IngestionEngine::default(),
            web_search_mcp_enabled: false,
            research_searxng_url: String::new(),
            omni_route: OmniRouteConfig::default(),
            appearance: AppearanceConfig::default(),
            editor: EditorConfig::default(),
            linking: LinkingConfig::default(),
            system: SystemConfig::default(),
            study: StudyConfig::default(),
        }
    }
}

/// `~/.prism/settings.json` — same data directory as the SQLite index and
/// log files.
pub fn config_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    #[cfg(feature = "settings-smoke")]
    if let Some(profile) = app.try_state::<crate::settings_smoke::Profile>() {
        return Ok(profile.0.clone());
    }
    let home = app.path().home_dir().map_err(|e| e.to_string())?;
    Ok(home.join(".prism").join("settings.json"))
}

/// Loads the persisted config. Returns `None` when no file exists yet (first
/// run) or the file is corrupt — the caller falls back to legacy localStorage
/// settings and re-saves, so a corrupt file never bricks the app.
pub fn load_runtime_config(app: &tauri::AppHandle) -> Option<RuntimeConfig> {
    load_config_at(&config_path(app).ok()?)
}

/// Persists the config to disk (pretty-printed JSON for debuggability).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSaveResult {
    pub settings: RuntimeConfig,
    pub runtime_warning: Option<String>,
}

pub fn save_runtime_config(
    app: &tauri::AppHandle,
    config: &RuntimeConfig,
) -> Result<RuntimeConfig, String> {
    save_config_at(&config_path(app)?, config, migrate_key)
}

/// Held from reading the settings to writing them back, so an older copy never
/// replaces a change made meanwhile. Not reentrant.
static SETTINGS_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// For a caller that reads, changes and saves the settings itself.
pub fn lock_settings() -> std::sync::MutexGuard<'static, ()> {
    SETTINGS_FILE.lock().unwrap_or_else(|p| p.into_inner())
}

/// Applies `change` to the stored settings (the defaults when there are none)
/// and saves them if it returns true.
pub fn update_runtime_config(
    app: &tauri::AppHandle,
    change: impl FnOnce(&mut RuntimeConfig) -> bool,
) -> Result<(), String> {
    update_config_at(&config_path(app)?, change, migrate_key)
}

fn update_config_at(
    path: &std::path::Path,
    change: impl FnOnce(&mut RuntimeConfig) -> bool,
    store_key: impl FnMut(&mut OmniRouteConfig) -> Result<(), String>,
) -> Result<(), String> {
    let _settings = lock_settings();
    let mut config = load_config_at(path).unwrap_or_default();
    if change(&mut config) {
        save_config_at(path, &config, store_key)?;
    }
    Ok(())
}

fn load_config_at(path: &std::path::Path) -> Option<RuntimeConfig> {
    let raw = std::fs::read_to_string(path).ok()?;
    let mut config: RuntimeConfig = serde_json::from_str(&raw).ok()?;
    config.normalize();
    Some(config)
}

fn save_config_at(
    path: &std::path::Path,
    config: &RuntimeConfig,
    mut store_key: impl FnMut(&mut OmniRouteConfig) -> Result<(), String>,
) -> Result<RuntimeConfig, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut config = config.clone();
    config.normalize();
    if config.omni_route.api_key.is_empty() && config.omni_route.credential_ref.is_empty() {
        if let Some(previous) = std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<RuntimeConfig>(&raw).ok())
        {
            if previous.omni_route.provider == config.omni_route.provider
                && previous.omni_route.base_url == config.omni_route.base_url
            {
                config.omni_route.credential_ref = previous.omni_route.credential_ref;
                if config.omni_route.auth_mode == default_auth_mode() {
                    config.omni_route.auth_mode = previous.omni_route.auth_mode;
                }
                if config.omni_route.account_label.is_none() {
                    config.omni_route.account_label = previous.omni_route.account_label;
                }
                if config.omni_route.oauth_provider.is_none() {
                    config.omni_route.oauth_provider = previous.omni_route.oauth_provider;
                }
                if config.omni_route.token_expires_at.is_none() {
                    config.omni_route.token_expires_at = previous.omni_route.token_expires_at;
                }
            }
        }
    }
    store_key(&mut config.omni_route)?;
    for provider in &mut config.models.providers {
        store_key(&mut provider.config)?;
    }
    let raw = serde_json::to_string_pretty(&config)
        .map_err(|e| format!("Failed to serialize config: {e}"))?;
    use std::io::Write;
    let mut temporary =
        tempfile::NamedTempFile::new_in(path.parent().ok_or("Settings directory missing")?)
            .map_err(|e| e.to_string())?;
    temporary
        .write_all(raw.as_bytes())
        .map_err(|e| e.to_string())?;
    temporary.as_file().sync_all().map_err(|e| e.to_string())?;
    temporary
        .persist(&path)
        .map_err(|e| format!("Failed to replace settings: {e}"))?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_changes_to_the_settings_are_both_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        save_config_at(&path, &RuntimeConfig::default(), |_| Ok(())).unwrap();
        let (reading, first_has_read) = std::sync::mpsc::channel();
        std::thread::scope(|threads| {
            threads.spawn(|| {
                update_config_at(
                    &path,
                    |config| {
                        reading.send(()).unwrap();
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        config.web_search_mcp_enabled = true;
                        true
                    },
                    |_| Ok(()),
                )
                .unwrap();
            });
            first_has_read.recv().unwrap();
            update_config_at(
                &path,
                |config| {
                    config.ingestion_engine = IngestionEngine::Rust;
                    true
                },
                |_| Ok(()),
            )
            .unwrap();
        });
        let kept = load_config_at(&path).unwrap();
        assert!(kept.web_search_mcp_enabled);
        assert!(matches!(kept.ingestion_engine, IngestionEngine::Rust));
    }

    #[test]
    fn settings_save_round_trip_returns_the_canonical_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut config = RuntimeConfig::default();
        config.omni_route.api_key = "test-key".into();
        let saved = save_config_at(&path, &config, |provider| {
            if !provider.api_key.is_empty() {
                provider.credential_ref = "test-reference".into();
                provider.api_key.clear();
            }
            Ok(())
        })
        .unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        let loaded: RuntimeConfig = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            loaded.omni_route.credential_ref,
            saved.omni_route.credential_ref
        );
        assert!(!raw.contains("test-key"));
        let again = save_config_at(&path, &RuntimeConfig::default(), |_| Ok(())).unwrap();
        assert_eq!(again.omni_route.credential_ref, "test-reference");
    }

    #[test]
    fn credential_failure_preserves_previous_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        save_config_at(&path, &RuntimeConfig::default(), |_| Ok(())).unwrap();
        let before = std::fs::read(&path).unwrap();
        let mut changed = RuntimeConfig::default();
        changed.omni_route.api_key = "new-test-key".into();
        assert!(
            save_config_at(&path, &changed, |_| Err("Credential store locked".into())).is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn saved_credential_reference_resolves_without_persisting_the_secret() {
        use std::collections::HashMap;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut config = RuntimeConfig::default();
        config.omni_route.api_key = "test-secret-value".into();
        let mut credentials = HashMap::new();

        let saved = save_config_at(&path, &config, |provider| {
            if !provider.api_key.is_empty() {
                let reference = "test-reference".to_string();
                credentials.insert(reference.clone(), provider.api_key.clone());
                provider.credential_ref = reference;
                provider.api_key.clear();
            }
            Ok(())
        })
        .unwrap();

        assert_eq!(saved.omni_route.credential_ref, "test-reference");
        assert!(saved.omni_route.api_key.is_empty());
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("test-secret-value"));
        assert_eq!(
            provider_key_with(&saved.omni_route, |reference| {
                credentials
                    .get(reference)
                    .cloned()
                    .ok_or_else(|| "missing test credential".to_string())
            })
            .unwrap(),
            "test-secret-value"
        );
    }

    #[test]
    fn unavailable_credentials_return_actionable_errors_without_secrets() {
        let config = OmniRouteConfig {
            credential_ref: "missing-reference".into(),
            ..Default::default()
        };
        let error = provider_key_with(&config, |_| Err("backend detail".into())).unwrap_err();

        assert_eq!(
            error,
            "Provider credential unavailable; unlock the system credential store or configure the provider again"
        );
        assert!(!error.contains("backend detail"));
        assert!(!error.contains("test-secret-value"));
    }

    #[cfg(unix)]
    #[test]
    fn unwritable_directory_preserves_previous_settings() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        save_config_at(&path, &RuntimeConfig::default(), |_| Ok(())).unwrap();
        let before = std::fs::read(&path).unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = save_config_at(&path, &RuntimeConfig::default(), |_| Ok(()));
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }


    #[test]
    fn focused_defaults_preserve_existing_appearance_choices() {
        for appearance in [serde_json::json!({}), serde_json::json!({"themeMode": "light"})] {
            let config: AppearanceConfig = serde_json::from_value(appearance).unwrap();
            assert_eq!(config.startup_view, "editor");
            assert_eq!(config.default_graph_mode, "2d");
        }
        for view in ["editor", "graph", "split", "topics", "notebook"] {
            let saved = serde_json::json!({"startupView": view, "defaultGraphMode": "3d"});
            let config: AppearanceConfig = serde_json::from_value(saved).unwrap();
            let reopened: AppearanceConfig = serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
            assert_eq!(reopened.startup_view, view);
            assert_eq!(reopened.default_graph_mode, "3d");
        }
    }


    #[test]
    fn ingestion_engine_defaults_to_python_for_old_settings() {
        let mut json = serde_json::to_value(RuntimeConfig::default()).unwrap();
        json.as_object_mut().unwrap().remove("ingestionEngine");
        let restored: RuntimeConfig = serde_json::from_value(json).unwrap();
        assert_eq!(restored.ingestion_engine, IngestionEngine::Python);
        let mut rust_json = serde_json::to_value(RuntimeConfig::default()).unwrap();
        rust_json.as_object_mut().unwrap().insert(
            "ingestionEngine".into(),
            serde_json::Value::String("rust".into()),
        );
        let rust: RuntimeConfig = serde_json::from_value(rust_json).unwrap();
        assert_eq!(rust.ingestion_engine, IngestionEngine::Rust);
        let wire = serde_json::to_string(&RuntimeConfig::default()).unwrap();
        assert!(
            wire.contains("\"ingestionEngine\""),
            "expected ingestionEngine key: {wire}"
        );
    }

    #[test]
    fn runtime_config_roundtrips_camel_case() {
        let cfg = RuntimeConfig::default();
        let json = serde_json::to_string(&cfg).unwrap();

        // Wire format must use camelCase keys matching the TS AppSettings
        // interface exactly — no mapping layer on either side.
        assert!(
            json.contains("\"vaultPath\""),
            "expected vaultPath key: {json}"
        );
        assert!(json.contains("\"similarityThreshold\""));
        assert!(json.contains("\"embeddingThreads\""));
        assert!(json.contains("\"versionRetentionDays\""));
        assert!(json.contains("\"injectUserProfile\""));
        assert!(json.contains("\"provider\""));
        assert!(json.contains("\"themeStyle\""));
        assert!(json.contains("\"themeMode\""));
        assert!(json.contains("\"backgroundPattern\""));
        assert!(json.contains("\"userProfile\""));
        assert!(json.contains("\"accentColor\""));
        assert!(json.contains("\"hoverGlowColor\""));
        assert!(json.contains("\"graphNodeColor\""));
        assert!(json.contains("\"appIcon\""));
        assert!(json.contains("\"sidebarStatusText\""));
        assert!(json.contains("\"liquidGlassOpacity\""));
        assert!(!json.contains("\"glassEngine\""), "retired glassEngine must not be serialized");
        assert!(json.contains("\"glossEffects\""));
        assert!(json.contains("\"backgroundEnvironment\""));
        assert!(json.contains("\"graphBackdrop\""));
        assert!(json.contains("\"graph3dStyle\""));
        assert!(json.contains("\"brainDisplay\""));
        assert!(json.contains("\"webSearchMcpEnabled\""));

        let back: RuntimeConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.appearance.background_pattern, "grid");
        assert_eq!(back.appearance.default_graph_mode, "2d");
        assert_eq!(back.appearance.accent_color, "#38BDF8");
        assert_eq!(back.appearance.app_icon, "");
        assert_eq!(back.appearance.gloss_effects, "balanced");
        assert_eq!(back.appearance.graph_3d_style, "regular");
        assert_eq!(back.appearance.brain_display, "living");
        assert!((back.linking.similarity_threshold - 0.48).abs() < 1e-6);
        assert_eq!(back.linking.embedding_threads, 1);
        assert_eq!(back.system.version_retention_days, 0);
        assert_eq!(back.omni_route.auth_mode, "api_key");
        assert!(!back.web_search_mcp_enabled);
    }

    #[test]
    fn backdrop_settings_default_round_trip_and_normalise() {
        let mut old = serde_json::to_value(RuntimeConfig::default()).unwrap();
        old["appearance"].as_object_mut().unwrap().remove("graphBackdrop");
        old["appearance"]["backgroundEnvironment"] = "stars".into();
        let mut loaded: RuntimeConfig = serde_json::from_value(old).unwrap();
        loaded.normalize();
        assert_eq!(loaded.appearance.graph_backdrop, "prism");
        assert_eq!(loaded.appearance.background_environment, "stars");

        for (graph, app) in [("none", "prism"), ("match", "clouds"), ("solar-system", "none")] {
            loaded.appearance.graph_backdrop = graph.into();
            loaded.appearance.background_environment = app.into();
            let mut back: RuntimeConfig =
                serde_json::from_str(&serde_json::to_string(&loaded).unwrap()).unwrap();
            back.normalize();
            assert_eq!(back.appearance.graph_backdrop, graph);
            assert_eq!(back.appearance.background_environment, app);
        }

        loaded.appearance.graph_backdrop = "aurora".into();
        loaded.appearance.background_environment = "match".into();
        loaded.normalize();
        assert_eq!(loaded.appearance.graph_backdrop, "prism");
        assert_eq!(loaded.appearance.background_environment, "none");
    }

    #[test]
    fn legacy_glass_engine_and_live_editor_settings_load_cleanly() {
        let legacy = serde_json::json!({
            "appearance": {"glassEngine": "optical", "themeStyle": "glass"},
            "editor": {"defaultMode": "live", "autosaveDebounceMs": 500},
            "omniRoute": {"provider": "openrouter", "apiKey": "fixture-only", "authMode": "oauth", "accountLabel": "user@example.com", "oauthProvider": "openrouter", "tokenExpiresAt": 42},
            "ingestionScript": ""
        });
        let config: RuntimeConfig = serde_json::from_value(legacy).unwrap();
        assert_eq!(config.appearance.theme_style, "glass");
        assert_eq!(config.editor.default_mode, "live");
        assert_eq!(config.omni_route.auth_mode, "oauth");
        assert_eq!(config.omni_route.account_label.as_deref(), Some("user@example.com"));
        assert_eq!(config.omni_route.oauth_provider.as_deref(), Some("openrouter"));
        assert_eq!(config.omni_route.token_expires_at, Some(42));
        assert_eq!(config.ingestion_script, "");
    }

    #[test]
    fn untouched_defaults_use_edit_mode_and_no_hardcoded_ingestion_script() {
        let config = RuntimeConfig::default();
        assert_eq!(config.editor.default_mode, "edit");
        assert_eq!(config.ingestion_script, "");
        assert_eq!(config.omni_route.auth_mode, "api_key");
        assert!(!config.web_search_mcp_enabled);
        let parsed: EditorConfig = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(parsed.default_mode, "edit");
    }

    #[test]
    fn appearance_3d_brain_settings_default_and_round_trip() {
        let defaults: AppearanceConfig = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(defaults.graph_3d_style, "regular");
        assert_eq!(defaults.brain_display, "living");

        // Legacy settings files that predate these fields still load cleanly.
        let legacy: RuntimeConfig = serde_json::from_value(serde_json::json!({
            "appearance": {"themeStyle": "glass"}
        }))
        .unwrap();
        assert_eq!(legacy.appearance.graph_3d_style, "regular");
        assert_eq!(legacy.appearance.brain_display, "living");

        let configured: AppearanceConfig = serde_json::from_value(serde_json::json!({
            "graph3dStyle": "neural",
            "brainDisplay": "static"
        }))
        .unwrap();
        assert_eq!(configured.graph_3d_style, "neural");
        assert_eq!(configured.brain_display, "static");
        let round_tripped: AppearanceConfig =
            serde_json::from_str(&serde_json::to_string(&configured).unwrap()).unwrap();
        assert_eq!(round_tripped.graph_3d_style, "neural");
        assert_eq!(round_tripped.brain_display, "static");
        assert!(!defaults.neural_show_blocks);
        assert!(!defaults.neural_glow);
        assert_eq!(defaults.neural_palette, "prism-cyan");
        assert!(!legacy.appearance.neural_show_blocks);
        assert!(!legacy.appearance.neural_glow);
        assert_eq!(legacy.appearance.neural_palette, "prism-cyan");

        let mut neural_cfg: AppearanceConfig = serde_json::from_value(serde_json::json!({
            "graph3dStyle": "neural",
            "neuralShowBlocks": true,
            "neuralGlow": true,
            "neuralPalette": "synapse-violet"
        }))
        .unwrap();
        neural_cfg.normalize();
        let neural_rt: AppearanceConfig =
            serde_json::from_str(&serde_json::to_string(&neural_cfg).unwrap()).unwrap();
        assert_eq!(neural_rt.graph_3d_style, "neural");
        assert!(neural_rt.neural_show_blocks);
        assert!(neural_rt.neural_glow);
        assert_eq!(neural_rt.neural_palette, "synapse-violet");

        neural_cfg.neural_palette = "invalid-palette".to_string();
        neural_cfg.normalize();
        assert_eq!(neural_cfg.neural_palette, "prism-cyan");
    }

    #[test]
    fn appearance_typography_and_bioluminescence_round_trip_preserves_every_field() {
        let raw = r#"{
            "appearance": {
                "darkVariant": "pure-black",
                "uiFont": "faustina",
                "editorFont": "custom:font_123",
                "monoFont": "fira-code",
                "graphBioluminescence": false
            }
        }"#;

        let config: RuntimeConfig = serde_json::from_str(raw).unwrap();
        assert_eq!(config.appearance.dark_variant, "pure-black");
        assert_eq!(config.appearance.ui_font, "faustina");
        assert_eq!(config.appearance.editor_font, "custom:font_123");
        assert_eq!(config.appearance.mono_font, "fira-code");
        assert!(!config.appearance.graph_bioluminescence);

        let serialized = serde_json::to_value(&config).unwrap();
        let saved = serialized
            .get("appearance")
            .and_then(serde_json::Value::as_object)
            .expect("serialized appearance object");
        assert_eq!(
            saved.get("darkVariant").and_then(serde_json::Value::as_str),
            Some("pure-black")
        );
        assert_eq!(
            saved.get("uiFont").and_then(serde_json::Value::as_str),
            Some("faustina")
        );
        assert_eq!(
            saved.get("editorFont").and_then(serde_json::Value::as_str),
            Some("custom:font_123")
        );
        assert_eq!(
            saved.get("monoFont").and_then(serde_json::Value::as_str),
            Some("fira-code")
        );
        assert_eq!(
            saved
                .get("graphBioluminescence")
                .and_then(serde_json::Value::as_bool),
            Some(false)
        );

        let reopened: RuntimeConfig = serde_json::from_value(serialized).unwrap();
        assert_eq!(reopened.appearance.dark_variant, "pure-black");
        assert_eq!(reopened.appearance.ui_font, "faustina");
        assert_eq!(reopened.appearance.editor_font, "custom:font_123");
        assert_eq!(reopened.appearance.mono_font, "fira-code");
        assert!(!reopened.appearance.graph_bioluminescence);
    }

    #[test]
    fn appearance_typography_and_bioluminescence_default_for_legacy_settings() {
        let legacy: RuntimeConfig = serde_json::from_value(serde_json::json!({
            "appearance": {"themeStyle": "glass"}
        }))
        .unwrap();
        assert_eq!(legacy.appearance.dark_variant, "default");
        assert_eq!(legacy.appearance.ui_font, "theme-default");
        assert_eq!(legacy.appearance.editor_font, "");
        assert_eq!(legacy.appearance.mono_font, "");
        assert!(legacy.appearance.graph_bioluminescence);

        let defaults = AppearanceConfig::default();
        assert_eq!(defaults.dark_variant, "default");
        assert_eq!(defaults.ui_font, "theme-default");
        assert_eq!(defaults.editor_font, "");
        assert_eq!(defaults.mono_font, "");
        assert!(defaults.graph_bioluminescence);
    }

    #[test]
    fn r2_w1_m2_prism_local_is_keyless_and_ignores_stale_credentials() {
        let config = OmniRouteConfig {
            provider: "prism-local".into(),
            credential_ref: "missing-reference".into(),
            api_key: "stale-key".into(),
            ..Default::default()
        };
        assert_eq!(provider_key(&config).unwrap(), "");
        assert_eq!(
            provider_key_with(&config, |_| Err("credential store should not be consulted".into()))
                .unwrap(),
            ""
        );
        let async_config = OmniRouteConfig {
            provider: "PRISM-LOCAL".into(),
            credential_ref: "missing-reference".into(),
            ..Default::default()
        };
        assert_eq!(
            tauri::async_runtime::block_on(provider_key_async(&async_config)).unwrap(),
            ""
        );
        // A cloud provider with a missing credential still fails loudly.
        let cloud = OmniRouteConfig {
            provider: "openrouter".into(),
            credential_ref: "missing-reference".into(),
            ..Default::default()
        };
        assert!(provider_key_with(&cloud, |_| Err("missing".into())).is_err());
    }

    #[test]
    fn study_config_round_trips_camel_case() {
        let mut config = RuntimeConfig::default();
        config.study = StudyConfig {
            min_workers: 2,
            max_workers: 6,
        };
        let raw = serde_json::to_string(&config).unwrap();
        assert!(raw.contains("\"study\":{\"minWorkers\":2,\"maxWorkers\":6}"), "{raw}");
        let reopened: RuntimeConfig = serde_json::from_str(&raw).unwrap();
        assert_eq!(reopened.study.min_workers, 2);
        assert_eq!(reopened.study.max_workers, 6);
    }

    #[test]
    fn study_config_defaults_for_legacy_settings() {
        let legacy: RuntimeConfig = serde_json::from_value(serde_json::json!({
            "appearance": {"themeStyle": "glass"}
        }))
        .unwrap();
        assert_eq!(legacy.study, StudyConfig::default());
        assert_eq!(legacy.study.normalized_bounds(), (1, 4));

        let empty: StudyConfig = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(empty, StudyConfig::default());
        let partial: StudyConfig =
            serde_json::from_value(serde_json::json!({"minWorkers": 3})).unwrap();
        assert_eq!(partial.normalized_bounds(), (3, 4));
        assert_eq!((partial.min_workers, partial.max_workers), (3, 4));
        let clamped: StudyConfig =
            serde_json::from_value(serde_json::json!({"minWorkers": 0, "maxWorkers": 99}))
                .unwrap();
        assert_eq!((clamped.min_workers, clamped.max_workers), (1, 8));
        let raised: StudyConfig =
            serde_json::from_value(serde_json::json!({"minWorkers": 6, "maxWorkers": 2}))
                .unwrap();
        assert_eq!((raised.min_workers, raised.max_workers), (6, 6));
        let serialized = serde_json::to_value(RuntimeConfig::default()).unwrap();
        assert_eq!(serialized["study"]["minWorkers"], 1);
        assert_eq!(serialized["study"]["maxWorkers"], 4);
    }

    #[test]
    fn study_config_clamps_worker_bounds() {
        let bounds = |min, max| {
            StudyConfig {
                min_workers: min,
                max_workers: max,
            }
            .normalized_bounds()
        };
        assert_eq!(bounds(0, 0), (1, 1));
        assert_eq!(bounds(0, 99), (1, 8));
        assert_eq!(bounds(99, 0), (8, 8));
        assert_eq!(bounds(6, 2), (6, 6));
        assert_eq!(bounds(2, 6), (2, 6));
        assert_eq!(bounds(8, 8), (8, 8));
        assert_eq!(bounds(usize::MAX, usize::MAX), (8, 8));
    }

    #[test]
    fn brain_node_size_defaults_clamps_and_round_trips() {
        let defaults: AppearanceConfig = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(defaults.brain_node_size, 1.0);
        let null_value: AppearanceConfig =
            serde_json::from_value(serde_json::json!({"brainNodeSize": null})).unwrap();
        assert_eq!(null_value.brain_node_size, 1.0);
        let low: AppearanceConfig =
            serde_json::from_value(serde_json::json!({"brainNodeSize": 0.1})).unwrap();
        assert_eq!(low.brain_node_size, 0.35);
        let high: AppearanceConfig =
            serde_json::from_value(serde_json::json!({"brainNodeSize": 9.9})).unwrap();
        assert_eq!(high.brain_node_size, 2.5);
        let mid: AppearanceConfig =
            serde_json::from_value(serde_json::json!({"brainNodeSize": 1.4})).unwrap();
        assert_eq!(mid.brain_node_size, 1.4);

        let legacy: RuntimeConfig = serde_json::from_value(serde_json::json!({
            "appearance": {"themeStyle": "glass"}
        }))
        .unwrap();
        assert_eq!(legacy.appearance.brain_node_size, 1.0);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut config = RuntimeConfig::default();
        config.appearance.brain_node_size = f64::NAN;
        let saved = save_config_at(&path, &config, |_| Ok(())).unwrap();
        assert_eq!(saved.appearance.brain_node_size, 1.0);
        config.appearance.brain_node_size = 99.0;
        let saved = save_config_at(&path, &config, |_| Ok(())).unwrap();
        assert_eq!(saved.appearance.brain_node_size, 2.5);
        let raw = std::fs::read_to_string(&path).unwrap();
        let loaded: RuntimeConfig = serde_json::from_str(&raw).unwrap();
        assert_eq!(loaded.appearance.brain_node_size, 2.5);
    }

    #[test]
    fn save_config_at_normalizes_study_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut config = RuntimeConfig::default();
        config.study = StudyConfig {
            min_workers: 6,
            max_workers: 2,
        };
        let saved = save_config_at(&path, &config, |_| Ok(())).unwrap();
        assert_eq!(saved.study.normalized_bounds(), (6, 6));
        let raw = std::fs::read_to_string(&path).unwrap();
        let loaded: RuntimeConfig = serde_json::from_str(&raw).unwrap();
        assert_eq!(loaded.study.min_workers, 6);
        assert_eq!(loaded.study.max_workers, 6);
    }
}

pub fn provider_key(config: &OmniRouteConfig) -> Result<String, String> {
    provider_key_with(config, |reference| {
        crate::auth::resolve_credential_sync(reference)
            .map_err(|_| "credential-store lookup failed".to_string())
    })
}

/// The built-in managed local Qwen provider never needs an API key, even if a
/// legacy settings file still carries a stale key or credential reference.
fn is_keyless_local_provider(config: &OmniRouteConfig) -> bool {
    config
        .provider
        .trim()
        .eq_ignore_ascii_case(crate::local_llm::PROVIDER_ID)
        || crate::local_llm::is_sentinel_base_url(&config.base_url)
}

/// Async credential resolution used on Tokio workers: plain API keys pass
/// through and OAuth references refresh before returning the bearer token.
pub async fn provider_key_async(config: &OmniRouteConfig) -> Result<String, String> {
    if is_keyless_local_provider(config) {
        return Ok(String::new());
    }
    if config.credential_ref.is_empty() {
        return Ok(config.api_key.clone());
    }
    crate::auth::resolve_credential_async(&config.credential_ref)
        .await
        .map_err(|_| {
            "Provider credential unavailable; unlock the system credential store or configure the provider again"
                .to_string()
        })
}

fn provider_key_with(
    config: &OmniRouteConfig,
    mut load_credential: impl FnMut(&str) -> Result<String, String>,
) -> Result<String, String> {
    if is_keyless_local_provider(config) {
        return Ok(String::new());
    }
    if config.credential_ref.is_empty() {
        return Ok(config.api_key.clone());
    }

    load_credential(&config.credential_ref).map_err(|_| {
        "Provider credential unavailable; unlock the system credential store or configure the provider again".into()
    })
}

fn migrate_key(config: &mut OmniRouteConfig) -> Result<(), String> {
    if is_keyless_local_provider(config) {
        config.api_key.clear();
        return Ok(());
    }
    if config.api_key.is_empty() {
        return Ok(());
    }
    let reference = uuid::Uuid::new_v4().to_string();
    let entry = keyring::Entry::new("com.prism.app.models", &reference)
        .map_err(|_| "System credential store unavailable; unlock or enable the credential store")?;
    entry
        .set_password(&config.api_key)
        .map_err(|_| "Cannot save provider credential to the system credential store")?;
    if entry
        .get_password()
        .map_err(|_| "Cannot verify provider credential; unlock the system credential store")?
        != config.api_key
    {
        return Err("Credential verification failed".into());
    }
    config.credential_ref = reference;
    config.api_key.clear();
    Ok(())
}
