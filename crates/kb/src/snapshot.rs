use std::collections::HashMap;

use serde::{Deserialize, Serialize};

fn default_true() -> bool {
    true
}

/// Foreground context used to rank hotwords and score hits.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextSnapshot {
    pub app_name: Option<String>,
    pub window_title: Option<String>,
    pub cwd_or_repo: Option<String>,
    pub project_id: Option<String>,
    /// Keys are card ids or project tags.
    #[serde(default)]
    pub project_match: HashMap<String, f32>,
    /// Password fields and denied apps set this false; retrieval and hotwords no-op.
    #[serde(default = "default_true")]
    pub allow_retrieval: bool,
    /// When the polish endpoint is not loopback, `never_cloud` cards stay out of the prompt.
    #[serde(default)]
    pub cloud_llm: bool,
}

impl Default for ContextSnapshot {
    fn default() -> Self {
        Self {
            app_name: None,
            window_title: None,
            cwd_or_repo: None,
            project_id: None,
            project_match: HashMap::new(),
            allow_retrieval: true,
            cloud_llm: false,
        }
    }
}
