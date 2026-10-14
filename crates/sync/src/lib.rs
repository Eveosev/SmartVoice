//! End-to-end encrypted sync stub (M5).
//!
//! Ciphertext only on the wire (age / libsodium). Transports: user-owned
//! WebDAV / S3 / Syncthing. Field-level last-writer-wins plus set-merge for
//! aliases and misrecognitions.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SyncError {
    #[error("sync is not enabled")]
    Disabled,
    #[error("not implemented")]
    NotImplemented,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncTransport {
    WebDav,
    S3,
    Syncthing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncConfig {
    pub enabled: bool,
    pub transport: SyncTransport,
    pub endpoint: Option<String>,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            transport: SyncTransport::Syncthing,
            endpoint: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct SyncClient {
    config: SyncConfig,
}

impl SyncClient {
    pub fn new(config: SyncConfig) -> Self {
        Self { config }
    }

    pub fn push(&self) -> Result<(), SyncError> {
        if !self.config.enabled {
            return Err(SyncError::Disabled);
        }
        Err(SyncError::NotImplemented)
    }

    pub fn pull(&self) -> Result<(), SyncError> {
        if !self.config.enabled {
            return Err(SyncError::Disabled);
        }
        Err(SyncError::NotImplemented)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_sync_is_off() {
        let c = SyncClient::new(SyncConfig::default());
        assert!(matches!(c.push(), Err(SyncError::Disabled)));
    }
}
