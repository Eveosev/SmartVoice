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
