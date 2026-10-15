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

impl PrivacyScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::ProjectOnly => "project_only",
            Self::NeverCloud => "never_cloud",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "project_only" => Self::ProjectOnly,
            "never_cloud" => Self::NeverCloud,
            _ => Self::Global,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityAlias {
    pub surface: String,
    /// `alias` or `misrecognition`.
    pub kind: String,
    pub pinyin_key: Option<String>,
    pub source: String,
    #[serde(default)]
    pub hits: u32,
}

impl EntityAlias {
    pub fn new(
        surface: impl Into<String>,
        kind: impl Into<String>,
        source: impl Into<String>,
    ) -> Self {
        let surface = surface.into();
        let key = crate::pinyin_key(&surface);
        Self {
            pinyin_key: if key.is_empty() { None } else { Some(key) },
            surface,
            kind: kind.into(),
            source: source.into(),
            hits: 0,
        }
    }

    pub fn is_misrecognition(&self) -> bool {
        self.kind == "misrecognition"
    }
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
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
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
            created_at: 0,
            updated_at: 0,
        }
    }

    /// Surfaces used for exact match and ASR hotwords: canonical name, then aliases.
    pub fn surfaces(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.name.as_str()).chain(self.aliases.iter().map(|a| a.surface.as_str()))
    }

    /// Compact line injected into the polish prompt.
    pub fn prompt_line(&self) -> String {
        let aliases: Vec<&str> = self
            .aliases
            .iter()
            .filter(|a| a.kind == "alias")
            .map(|a| a.surface.as_str())
            .collect();
        if aliases.is_empty() {
            if self.description.is_empty() {
                format!("- {}", self.name)
            } else {
                format!("- {}：{}", self.name, self.description)
            }
        } else if self.description.is_empty() {
            format!("- {}（别名：{}）", self.name, aliases.join("、"))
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CardQuery {
    pub search: Option<String>,
    pub project_id: Option<String>,
    #[serde(default)]
    pub include_deleted: bool,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

fn default_limit() -> u32 {
    200
}

impl CardQuery {
    pub fn all() -> Self {
        Self {
            limit: 10_000,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    /// Newly created cards.
    pub inserted: u32,
    /// Same count as `inserted`, for callers that say "created".
    #[serde(default)]
    pub created: u32,
    /// Rows merged into an existing card with the same normalized name.
    #[serde(default)]
    pub merged: u32,
    /// Kept equal to `merged` so older clients still see an update count.
    pub updated: u32,
    pub skipped: u32,
    pub errors: Vec<String>,
}

pub const CSV_HEADER: &[&str] = &[
    "name",
    "aliases",
    "misrecognitions",
    "description",
    "project_tags",
    "lang",
    "privacy_scope",
];

/// Descriptions are capped at 40 Unicode scalars (design budget).
pub fn clip_description(raw: &str) -> String {
    raw.trim().chars().take(40).collect()
}
