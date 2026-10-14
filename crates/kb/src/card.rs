use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyScope {
    Global,
    ProjectOnly,
    NeverCloud,
}

impl Default for PrivacyScope {
    fn default() -> Self {
        Self::Global
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityAlias {
    pub surface: String,
    /// `alias` or `misrecognition`.
    pub kind: String,
    pub pinyin_key: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityCard {
    pub id: String,
    pub name: String,
    pub aliases: Vec<EntityAlias>,
    pub description: String,
    pub project_tags: Vec<String>,
    pub lang: Option<String>,
    pub links: Vec<String>,
    pub privacy_scope: PrivacyScope,
}

impl EntityCard {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            aliases: Vec::new(),
            description: String::new(),
            project_tags: Vec::new(),
            lang: None,
            links: Vec::new(),
            privacy_scope: PrivacyScope::Global,
        }
    }

    /// Surfaces used for exact match and ASR hotwords.
    pub fn surfaces(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.name.as_str()).chain(self.aliases.iter().map(|a| a.surface.as_str()))
    }

    /// Compact line injected into the polish prompt (≤ description budget).
    pub fn prompt_line(&self) -> String {
        let aliases: Vec<&str> = self
            .aliases
            .iter()
            .filter(|a| a.kind == "alias")
            .map(|a| a.surface.as_str())
            .collect();
        if aliases.is_empty() {
            format!("- {}：{}", self.name, self.description)
        } else {
            format!(
                "- {}（别名：{}）：{}",
                self.name,
                aliases.join("、"),
                self.description
            )
        }
    }
}
