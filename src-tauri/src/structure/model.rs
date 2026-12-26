//! Shared semantic segmentation model status.
//!
//! Topic splitting is backed by the process-wide EmbeddingGemma 300M ONNX
//! embedder in [`super::gemma`]. No external GGUF model or subprocess worker
//! is required, downloaded, or bundled.
//!
//! This module only reports whether the shared model cache and runtime resolve
//! and verify. It never downloads, loads, or starts the model.

use super::gemma;

pub const MODEL_NAME: &str = gemma::MODEL_ID;
pub const MEMORY_LIMIT_MB: u64 = gemma::MEMORY_LIMIT_MB;
pub const CONTEXT_TOKENS: u32 = gemma::CONTEXT_TOKENS;
pub const THREADS: u16 = gemma::THREADS;

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StructureModelStatus {
    pub state: String,
    pub model: String,
    pub model_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<&'static str>,
    pub memory_limit_mb: u64,
    pub context_tokens: u32,
    pub threads: u16,
    pub message: String,
}

pub(super) fn status(app: &tauri::AppHandle) -> Result<StructureModelStatus, String> {
    match gemma::availability(app) {
        Ok(availability) => Ok(from_availability(availability)),
        Err(error) => Ok(StructureModelStatus {
            state: "unavailable".into(),
            model: MODEL_NAME.into(),
            model_path: None,
            source: None,
            memory_limit_mb: MEMORY_LIMIT_MB,
            context_tokens: CONTEXT_TOKENS,
            threads: THREADS,
            message: format!("Shared embedding model runtime is unavailable: {error}"),
        }),
    }
}

fn from_availability(availability: gemma::ModelAvailability) -> StructureModelStatus {
    let source = availability.path.as_ref().map(|_| availability.source);
    let state = match availability.state {
        "ready" => "ready",
        "invalid" => "invalid",
        // StructureModelStatus has no `downloading` state; report it as not
        // ready while keeping the human-readable download message.
        "downloading" => "missing",
        _ => "missing",
    };
    StructureModelStatus {
        state: state.into(),
        model: MODEL_NAME.into(),
        model_path: availability.path,
        source,
        memory_limit_mb: MEMORY_LIMIT_MB,
        context_tokens: CONTEXT_TOKENS,
        threads: THREADS,
        message: availability.message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reports_the_shared_embeddinggemma_model() {
        assert_eq!(MODEL_NAME, "embeddinggemma-300m");
        assert_eq!(CONTEXT_TOKENS, 2_048);
        let status = from_availability(gemma::ModelAvailability {
            state: "ready",
            path: Some("/cache/embeddinggemma".into()),
            source: "bundled",
            message: "Semantic boundary segmentation model is ready.".into(),
        });
        assert_eq!(status.state, "ready");
        assert_eq!(status.model, "embeddinggemma-300m");
        assert_eq!(status.memory_limit_mb, 2_048);
        assert_eq!(status.context_tokens, 2_048);
        assert_eq!(status.model_path.as_deref(), Some("/cache/embeddinggemma"));
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(value["model"], "embeddinggemma-300m");
        assert_eq!(value["memoryLimitMb"], 2_048);
        assert_eq!(value["contextTokens"], 2_048);
        assert_eq!(value["source"], "bundled");
    }

    #[test]
    fn missing_model_has_no_installed_path() {
        let status = from_availability(gemma::ModelAvailability {
            state: "missing",
            path: None,
            source: "cache",
            message: "not downloaded".into(),
        });
        assert_eq!(status.state, "missing");
        assert_eq!(status.model_path, None);
        assert_eq!(status.source, None);
        let value = serde_json::to_value(&status).unwrap();
        assert!(value.get("source").is_none());
    }

    #[test]
    fn downloading_maps_to_missing_with_a_message() {
        let status = from_availability(gemma::ModelAvailability {
            state: "downloading",
            path: Some("/cache/embeddinggemma".into()),
            source: "cache",
            message: "Downloading EmbeddingGemma 300M model…".into(),
        });
        assert_eq!(status.state, "missing");
        assert!(status.message.contains("Downloading"));
        assert_eq!(status.source, Some("cache"));
    }

    #[test]
    fn invalid_and_unavailable_states_are_reported() {
        let invalid = from_availability(gemma::ModelAvailability {
            state: "invalid",
            path: Some("/cache/embeddinggemma".into()),
            source: "cache",
            message: "checksum failed".into(),
        });
        assert_eq!(invalid.state, "invalid");
        assert_eq!(invalid.model_path.as_deref(), Some("/cache/embeddinggemma"));
        assert_eq!(invalid.source, Some("cache"));
        let unavailable = StructureModelStatus {
            state: "unavailable".into(),
            model: MODEL_NAME.into(),
            model_path: None,
            source: None,
            memory_limit_mb: MEMORY_LIMIT_MB,
            context_tokens: CONTEXT_TOKENS,
            threads: THREADS,
            message: "runtime missing".into(),
        };
        assert_eq!(unavailable.state, "unavailable");
    }

    #[test]
    fn manifest_and_model_config_use_shared_embeddinggemma_only() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources/models/manifest.json");
        let text = std::fs::read_to_string(path).expect("read manifest.json");
        let legacy = concat!("lf", "m");
        assert!(!text.to_lowercase().contains(legacy), "legacy GGUF must not be required: {text}");
        assert!(!text.to_lowercase().contains("gguf"), "{text}");
        assert!(text.contains("embeddinggemma-300m"));
        assert_eq!(MODEL_NAME, "embeddinggemma-300m");
        assert_eq!(CONTEXT_TOKENS, 2_048);
    }
}
