use serde::{Deserialize, Serialize};

pub const MANIFEST_TOML: &str = include_str!("../../../models/manifest.toml");

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestFile {
    #[allow(dead_code)]
    pub schema_version: u32,
    #[serde(default)]
    pub retired_dirs: Vec<String>,
    pub models: Vec<ModelSpec>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModelSpec {
    pub id: String,
    pub family: String,
    pub role: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    /// Publisher page for installing a multi-file or service-managed model.
    #[serde(default)]
    pub download_page: Option<String>,
    #[serde(default)]
    pub sha1: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default, rename = "default")]
    pub is_default: bool,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub variant: Option<String>,
    #[serde(default)]
    pub min_mem_gb: Option<f32>,
    /// Short language or context line shown on the model card.
    #[serde(default)]
    pub lang_label: Option<String>,
    #[serde(default)]
    pub context_tokens: Option<u32>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub planned: bool,
    /// `asr` | `llm` | `tts`. When omitted, derived from `role`.
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub engine: Option<String>,
    /// Local model used when a remote endpoint is unreachable.
    #[serde(default)]
    pub fallback: bool,
    /// `file` (default) or `directory`. Directory models are a folder of weights.
    #[serde(default)]
    pub layout: Option<String>,
    /// Child directory under the models root. The name itself is the model name.
    #[serde(default)]
    pub dir: Option<String>,
    /// The installed directory can be passed to sglang-omni as `--model`.
    #[serde(default)]
    pub sglang_omni_direct: bool,
    /// `cpu` or `gpu`. Whisper only. Missing entries use the name fallback.
    #[serde(default)]
    pub default_device: Option<String>,
}

/// Catalog device for a model id. `cpu` or `gpu`.
///
/// A listed `default_device` wins. Otherwise ids containing large, turbo, or
/// medium go to the GPU, and everything else stays on CPU.
pub fn catalog_default_device(model_id: &str) -> &'static str {
    if let Some(spec) = find_model(model_id) {
        match spec.default_device.as_deref() {
            Some("gpu") => return "gpu",
            Some("cpu") => return "cpu",
            _ => {}
        }
    }
    let id = model_id.to_ascii_lowercase();
    if id.contains("large") || id.contains("turbo") || id.contains("medium") {
        "gpu"
    } else {
        "cpu"
    }
}

/// `cpu` and `gpu` override the table. `auto`, missing, and anything else follow it.
pub fn resolve_model_device(model_id: &str, choice: Option<&str>) -> &'static str {
    match choice.map(str::trim) {
        Some("cpu") => "cpu",
        Some("gpu") => "gpu",
        _ => catalog_default_device(model_id),
    }
}

/// Folder name under `models/`. Falls back to `id` when `dir` is empty.
pub fn model_dir_name(spec: &ModelSpec) -> String {
    spec.dir
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| spec.id.clone())
}

pub fn is_directory_model(spec: &ModelSpec) -> bool {
    spec.layout.as_deref() == Some("directory")
}

pub fn load_manifest() -> ManifestFile {
    toml::from_str(MANIFEST_TOML).expect("models/manifest.toml must parse")
}

pub fn default_model_id() -> &'static str {
    "whisper-base"
}

pub fn find_model(id: &str) -> Option<ModelSpec> {
    load_manifest().models.into_iter().find(|m| m.id == id)
}

pub fn listed_asr_models() -> Vec<ModelSpec> {
    load_manifest()
        .models
        .into_iter()
        .filter(|m| m.role == "asr" && m.family == "whisper.cpp" && m.url.is_some())
        .collect()
}

/// `asr`, `llm`, or `tts` when this row belongs on the models page.
pub fn model_service(spec: &ModelSpec) -> Option<&'static str> {
    let raw = spec.service.as_deref().unwrap_or(match spec.role.as_str() {
        "polish" | "llm" => "llm",
        "tts" => "tts",
        "asr" => "asr",
        _ => "",
    });
    match raw {
        "asr" => Some("asr"),
        "llm" => Some("llm"),
        "tts" => Some("tts"),
        _ => None,
    }
}

pub fn catalog_specs() -> Vec<ModelSpec> {
    load_manifest()
        .models
        .into_iter()
        .filter(|spec| model_service(spec).is_some())
        .collect()
}

pub fn display_name_of(spec: &ModelSpec) -> String {
    spec.display_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| spec.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qwen_catalog_uses_only_quantized_releases() {
        let models = catalog_specs();
        for retired in ["qwen2.5-3b", "qwen3-asr-0.6b", "qwen3-asr-1.7b"] {
            assert!(find_model(retired).is_none(), "{retired}");
        }
        for id in ["qwen3-asr-0.6b-q4", "qwen3-asr-1.7b-q4"] {
            assert!(find_model(id).is_some(), "{id}");
        }
        for model in models.iter().filter(|model| model.id.starts_with("qwen")) {
            assert!(model.id.contains("q4"), "{}", model.id);
            assert!(model.download_page.is_some(), "{}", model.id);
        }
    }

    #[test]
    fn whisper_defaults_follow_the_catalog_table() {
        assert_eq!(catalog_default_device("whisper-tiny"), "cpu");
        assert_eq!(catalog_default_device("whisper-base"), "cpu");
        assert_eq!(catalog_default_device("whisper-small"), "cpu");
        assert_eq!(catalog_default_device("whisper-large-v3-turbo"), "gpu");
        assert!(
            find_model("whisper-medium").is_none(),
            "medium is not a catalog row"
        );
        assert_eq!(catalog_default_device("whisper-medium"), "gpu");
        assert_eq!(catalog_default_device("whisper-large-v3"), "gpu");
        assert_eq!(resolve_model_device("whisper-tiny", None), "cpu");
        assert_eq!(resolve_model_device("whisper-tiny", Some("auto")), "cpu");
        assert_eq!(resolve_model_device("whisper-tiny", Some("gpu")), "gpu");
        assert_eq!(
            resolve_model_device("whisper-large-v3-turbo", Some("cpu")),
            "cpu"
        );
        assert_eq!(
            resolve_model_device("whisper-large-v3-turbo", Some("auto")),
            "gpu"
        );
    }
}
