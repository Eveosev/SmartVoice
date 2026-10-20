//! API keys live in the OS keychain. Settings JSON only records `has_key`.
//!
//! Accounts match `docs/BACKEND_DESIGN.md` §12: `SmartVoice / asr-api-key` and
//! `SmartVoice / llm-api-key`. Tests use [`MemorySecretStore`] and never touch
//! the real keychain.

use std::collections::BTreeMap;
use std::sync::Mutex;

pub const KEYCHAIN_SERVICE: &str = "SmartVoice";
pub const ASR_KEY_ACCOUNT: &str = "asr-api-key";
pub const LLM_KEY_ACCOUNT: &str = "llm-api-key";

/// Keychain account for one saved endpoint. The secret itself never leaves Rust.
pub fn endpoint_account(id: &str) -> String {
    format!("endpoint:{id}")
}

/// Short mask for the models page. The result is a suffix, never the full secret.
pub fn secret_hint(secret: &str) -> String {
    let trimmed = secret.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() < 8 {
        return "••••".into();
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    if trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("sk-") {
        format!("sk-…{tail}")
    } else {
        format!("…{tail}")
    }
}

pub trait SecretStore: Send + Sync {
    fn get(&self, account: &str) -> Result<Option<String>, String>;
    fn set(&self, account: &str, secret: &str) -> Result<(), String>;
    fn delete(&self, account: &str) -> Result<(), String>;

    fn has(&self, account: &str) -> bool {
        matches!(self.get(account), Ok(Some(value)) if !value.is_empty())
    }
}

#[derive(Default)]
pub struct MemorySecretStore {
    inner: Mutex<BTreeMap<String, String>>,
}

impl std::fmt::Debug for MemorySecretStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.inner.lock().map(|guard| guard.len()).unwrap_or(0);
        f.debug_struct("MemorySecretStore")
            .field("entries", &count)
            .finish()
    }
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn slot(account: &str) -> String {
        format!("{KEYCHAIN_SERVICE}\u{0}{account}")
    }
}

impl SecretStore for MemorySecretStore {
    fn get(&self, account: &str) -> Result<Option<String>, String> {
        let guard = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        Ok(guard.get(&Self::slot(account)).cloned())
    }

    fn set(&self, account: &str, secret: &str) -> Result<(), String> {
        if secret.is_empty() {
            return self.delete(account);
        }
        let mut guard = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        guard.insert(Self::slot(account), secret.to_string());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), String> {
        let mut guard = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        guard.remove(&Self::slot(account));
        Ok(())
    }
}

/// OS keychain. macOS uses Keychain Services. Other platforms report that no
/// keychain is available so a save can fail visibly instead of writing the key
/// into `settings.json`.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsSecretStore;

impl SecretStore for OsSecretStore {
    fn get(&self, account: &str) -> Result<Option<String>, String> {
        os_get(account)
    }

    fn set(&self, account: &str, secret: &str) -> Result<(), String> {
        if secret.is_empty() {
            return self.delete(account);
        }
        os_set(account, secret)
    }

    fn delete(&self, account: &str) -> Result<(), String> {
        os_delete(account)
    }
}

#[cfg(target_os = "macos")]
fn entry(account: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYCHAIN_SERVICE, account).map_err(|err| err.to_string())
}

#[cfg(target_os = "macos")]
fn os_get(account: &str) -> Result<Option<String>, String> {
    match entry(account)?.get_password() {
        Ok(value) => Ok(Some(value)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

#[cfg(target_os = "macos")]
fn os_set(account: &str, secret: &str) -> Result<(), String> {
    entry(account)?
        .set_password(secret)
        .map_err(|err| err.to_string())
}

#[cfg(target_os = "macos")]
fn os_delete(account: &str) -> Result<(), String> {
    match entry(account)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}

#[cfg(not(target_os = "macos"))]
fn os_get(_account: &str) -> Result<Option<String>, String> {
    Ok(None)
}

#[cfg(not(target_os = "macos"))]
fn os_set(_account: &str, _secret: &str) -> Result<(), String> {
    Err("当前系统没有可用的钥匙串，无法保存 API Key".into())
}

#[cfg(not(target_os = "macos"))]
fn os_delete(_account: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_roundtrip_never_mixes_accounts() {
        let store = MemorySecretStore::new();
        assert!(!store.has(ASR_KEY_ACCOUNT));
        store.set(ASR_KEY_ACCOUNT, "lan-token").unwrap();
        store.set(LLM_KEY_ACCOUNT, "llm-token").unwrap();
        assert_eq!(
            store.get(ASR_KEY_ACCOUNT).unwrap().as_deref(),
            Some("lan-token")
        );
        assert_eq!(
            store.get(LLM_KEY_ACCOUNT).unwrap().as_deref(),
            Some("llm-token")
        );
        assert!(store.has(ASR_KEY_ACCOUNT));
        store.set(ASR_KEY_ACCOUNT, "").unwrap();
        assert!(!store.has(ASR_KEY_ACCOUNT));
        assert!(store.has(LLM_KEY_ACCOUNT));
        store.delete(LLM_KEY_ACCOUNT).unwrap();
        assert_eq!(store.get(LLM_KEY_ACCOUNT).unwrap(), None);
    }

    #[test]
    fn hint_keeps_only_a_suffix() {
        let full = "sk-live-secret-abcd";
        let hint = secret_hint(full);
        assert_eq!(hint, "sk-…abcd");
        assert!(!hint.contains("live"));
        assert_ne!(hint, full);
        assert_eq!(secret_hint("lan-token-a91f"), "…a91f");
        assert_eq!(secret_hint("short"), "••••");
        assert!(!secret_hint("short").contains("short"));
    }

    #[test]
    fn debug_output_does_not_include_the_secret() {
        let store = MemorySecretStore::new();
        store.set(ASR_KEY_ACCOUNT, "super-secret-token").unwrap();
        let rendered = format!("{store:?}");
        assert!(!rendered.contains("super-secret-token"));
        assert_eq!(
            store.get(ASR_KEY_ACCOUNT).unwrap().as_deref(),
            Some("super-secret-token")
        );
    }
}
