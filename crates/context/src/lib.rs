//! Opt-in foreground context. Off by default. Per-app allow list + blacklist.
//! Password fields are never captured. Screenshots stay off unless the user
//! enables them for an omni backend (LOCAL_PLAN).

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ContextError {
    #[error("disabled")]
    Disabled,
    #[error("app not allowed")]
    AppDenied,
    #[error("backend: {0}")]
    Backend(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextPolicy {
    pub enabled: bool,
    pub allow_apps: Vec<String>,
    pub deny_apps: Vec<String>,
    pub capture_selected_text: bool,
    pub capture_surrounding: bool,
    pub capture_screenshot: bool,
}

impl ContextPolicy {
    pub fn deny_all() -> Self {
        Self::default()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppContext {
    pub app_name: Option<String>,
    pub window_title: Option<String>,
    pub selected_text: Option<String>,
    pub surrounding: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ContextCollector {
    policy: ContextPolicy,
}

impl ContextCollector {
    pub fn new(policy: ContextPolicy) -> Self {
        Self { policy }
    }

    pub fn snapshot(&self) -> Result<AppContext, ContextError> {
        if !self.policy.enabled {
            return Err(ContextError::Disabled);
        }
        Ok(AppContext::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_is_off() {
        let c = ContextCollector::new(ContextPolicy::deny_all());
        assert!(matches!(c.snapshot(), Err(ContextError::Disabled)));
    }
}
