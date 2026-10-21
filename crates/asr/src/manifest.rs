use serde::{Deserialize, Serialize};

pub const MANIFEST_TOML: &str = include_str!("../../../models/manifest.toml");

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestFile {
    #[allow(dead_code)]
    pub schema_version: u32,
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
    /// Folder names that mean this model, besides `id`.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// `config.json` `model_type` used to recognize a directory the user named themselves.
    #[serde(default)]
    pub content_model_type: Option<String>,
    /// `text_config.hidden_size` (or `thinker_config.text_config.hidden_size`).
    #[serde(default)]
    pub content_hidden_size: Option<u64>,
    #[serde(default)]
    pub hf_repo: Option<String>,
    /// The installed directory can be passed to sglang-omni as `--model`.
    #[serde(default)]
    pub sglang_omni_direct: bool,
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
