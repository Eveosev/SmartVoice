//! Optional SQLCipher at rest. The raw key lives in the OS keychain and is
//! never written to logs, errors, or the database file.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{params, Connection};

use crate::StorageError;

const KEYCHAIN_SERVICE: &str = "SmartVoice";
const KEYCHAIN_ACCOUNT: &str = "local-db-key";

pub trait KeyStore: Send + Sync {
    fn load_key(&self) -> Result<Option<String>, StorageError>;
    fn store_key(&self, key: &str) -> Result<(), StorageError>;
    fn delete_key(&self) -> Result<(), StorageError>;
}

/// macOS Keychain, Linux secret-service, Windows credential manager.
pub struct OsKeyStore;

impl KeyStore for OsKeyStore {
    fn load_key(&self) -> Result<Option<String>, StorageError> {
        let entry = keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
            .map_err(|e| StorageError::Keychain(keychain_reason(&e)))?;
        match entry.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(StorageError::Keychain(keychain_reason(&e))),
        }
    }

    fn store_key(&self, key: &str) -> Result<(), StorageError> {
        let entry = keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
            .map_err(|e| StorageError::Keychain(keychain_reason(&e)))?;
        entry
            .set_password(key)
            .map_err(|e| StorageError::Keychain(keychain_reason(&e)))
    }

    fn delete_key(&self) -> Result<(), StorageError> {
        let entry = keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
            .map_err(|e| StorageError::Keychain(keychain_reason(&e)))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(StorageError::Keychain(keychain_reason(&e))),
        }
    }
}

fn keychain_reason(err: &keyring::Error) -> String {
    match err {
        keyring::Error::NoEntry => "钥匙串里没有数据库密钥".into(),
        keyring::Error::NoStorageAccess(_) => "无法访问系统钥匙串或密钥环".into(),
        keyring::Error::PlatformFailure(_) => "系统钥匙串调用失败".into(),
        other => {
            let text = other.to_string();
            let trimmed: String = text.chars().take(160).collect();
            format!("钥匙串不可用：{trimmed}")
        }
    }
}

/// In-memory stand-in so unit tests do not touch the real keychain.
#[derive(Default)]
pub struct MemoryKeyStore {
    key: Mutex<Option<String>>,
}

impl KeyStore for MemoryKeyStore {
    fn load_key(&self) -> Result<Option<String>, StorageError> {
        let guard = self
            .key
            .lock()
            .map_err(|_| StorageError::Keychain("内存钥匙串锁失败".into()))?;
        Ok(guard.clone())
    }

    fn store_key(&self, key: &str) -> Result<(), StorageError> {
        let mut guard = self
            .key
            .lock()
            .map_err(|_| StorageError::Keychain("内存钥匙串锁失败".into()))?;
        *guard = Some(key.to_string());
        Ok(())
    }

    fn delete_key(&self) -> Result<(), StorageError> {
        let mut guard = self
            .key
            .lock()
            .map_err(|_| StorageError::Keychain("内存钥匙串锁失败".into()))?;
        *guard = None;
        Ok(())
    }
}

pub fn random_key() -> Result<String, StorageError> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| StorageError::Io(e.to_string()))?;
    Ok(to_hex(&bytes))
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

fn redact(message: String, key: &str) -> String {
    if key.is_empty() {
        message
    } else {
        message.replace(key, "[redacted]")
    }
}

/// Missing or empty files are treated as not-yet-encrypted so a new database
/// stays plaintext until the user opts in.
pub fn is_plaintext_sqlite(path: &Path) -> bool {
    if !path.exists() {
        return true;
    }
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let mut buf = [0u8; 16];
    match file.read(&mut buf) {
        Ok(0) => true,
        Ok(n) if n >= 15 => buf.starts_with(b"SQLite format 3"),
        _ => false,
    }
}

#[derive(Clone, Copy)]
struct Snapshot {
    tables: i64,
    history: i64,
}

fn snapshot(conn: &Connection) -> Result<Snapshot, StorageError> {
    let tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table'",
            [],
            |row| row.get(0),
        )
        .map_err(|e| StorageError::Db(e.to_string()))?;
    let history: i64 = conn
        .query_row("SELECT count(*) FROM history", [], |row| row.get(0))
        .unwrap_or(0);
    Ok(Snapshot { tables, history })
}

pub(crate) fn apply_key(conn: &Connection, key: &str) -> Result<(), StorageError> {
    conn.pragma_update(None, "key", key)
        .map_err(|e| StorageError::Db(redact(e.to_string(), key)))?;
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| {
        row.get::<_, i64>(0)
    })
    .map(|_| ())
    .map_err(|e| StorageError::Db(redact(e.to_string(), key)))
}

fn export_to(conn: &Connection, dest: &Path, key: Option<&str>) -> Result<(), StorageError> {
    let dest_str = dest
        .to_str()
        .ok_or_else(|| StorageError::Io("数据库路径不是 UTF-8".into()))?;
    let secret = key.unwrap_or("");
    let attached = match key {
        Some(k) => conn.execute(
            "ATTACH DATABASE ?1 AS migr_dest KEY ?2",
            params![dest_str, k],
        ),
        None => conn.execute("ATTACH DATABASE ?1 AS migr_dest KEY ''", params![dest_str]),
    };
    attached.map_err(|e| StorageError::Db(redact(e.to_string(), secret)))?;
    let exported = (|| -> Result<(), rusqlite::Error> {
        let mut stmt = conn.prepare("SELECT sqlcipher_export('migr_dest')")?;
        let mut rows = stmt.query([])?;
        let _ = rows.next()?;
        Ok(())
    })();
    let detached = conn.execute("DETACH DATABASE migr_dest", []);
    exported.map_err(|e| StorageError::Db(redact(e.to_string(), secret)))?;
    detached.map_err(|e| StorageError::Db(redact(e.to_string(), secret)))?;
    Ok(())
}

fn verify_file(path: &Path, key: Option<&str>, expect: Snapshot) -> Result<(), StorageError> {
    match key {
        Some(_) if is_plaintext_sqlite(path) => {
            return Err(StorageError::Migration(
                "加密后的文件头仍是明文，已中止并保留原库".into(),
            ));
        }
        None if !is_plaintext_sqlite(path) => {
            return Err(StorageError::Migration(
                "解密后的文件头不是明文 SQLite，已中止".into(),
            ));
        }
        _ => {}
    }
    let conn = Connection::open(path).map_err(|e| StorageError::Db(e.to_string()))?;
    if let Some(k) = key {
        apply_key(&conn, k)?;
    }
    let got = snapshot(&conn)?;
    if got.history != expect.history || got.tables < expect.tables {
        return Err(StorageError::Migration(format!(
            "迁移校验失败（表 {}→{}，历史 {}→{}），已保留原库",
            expect.tables, got.tables, expect.history, got.history
        )));
    }
    Ok(())
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

fn migrating_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".migrating");
    PathBuf::from(name)
}

fn swap_with_backup(live: &Path, staged: &Path) -> Result<(), StorageError> {
    let bak = backup_path(live);
    if bak.exists() {
        fs::remove_file(&bak).map_err(|e| StorageError::Io(e.to_string()))?;
    }
    fs::rename(live, &bak).map_err(|e| StorageError::Io(e.to_string()))?;
    if let Err(err) = fs::rename(staged, live) {
        let _ = fs::rename(&bak, live);
        return Err(StorageError::Io(err.to_string()));
    }
    Ok(())
}

fn restore_backup(live: &Path) -> Result<(), StorageError> {
    let bak = backup_path(live);
    if !bak.exists() {
        return Err(StorageError::Migration(
            "校验失败且找不到 .bak，未继续覆盖".into(),
        ));
    }
    if live.exists() {
        let mut bad = live.as_os_str().to_os_string();
        bad.push(".bad");
        let _ = fs::rename(live, PathBuf::from(bad));
    }
    fs::rename(&bak, live).map_err(|e| StorageError::Io(e.to_string()))
}

fn remove_backup(live: &Path) -> Result<(), StorageError> {
    let bak = backup_path(live);
    if bak.exists() {
        fs::remove_file(&bak).map_err(|e| StorageError::Io(e.to_string()))?;
    }
    Ok(())
}

/// Copy `path` into a SQLCipher file, verify, then atomically replace it.
/// The `.bak` is removed only after the swapped file verifies.
pub fn encrypt_database_file(path: &Path, key: &str) -> Result<(), StorageError> {
    let staged = migrating_path(path);
    let _ = fs::remove_file(&staged);
    let result = (|| {
        let conn = Connection::open(path).map_err(|e| StorageError::Db(e.to_string()))?;
        let snap = snapshot(&conn)?;
        export_to(&conn, &staged, Some(key))?;
        drop(conn);
        verify_file(&staged, Some(key), snap)?;
        swap_with_backup(path, &staged)?;
        if let Err(err) = verify_file(path, Some(key), snap) {
            let _ = restore_backup(path);
            return Err(err);
        }
        remove_backup(path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

/// Decrypt `path` back to a standard SQLite file. `.bak` stays until the
/// plaintext file verifies.
pub fn decrypt_database_file(path: &Path, key: &str) -> Result<(), StorageError> {
    let staged = migrating_path(path);
    let _ = fs::remove_file(&staged);
    let result = (|| {
        let conn = Connection::open(path).map_err(|e| StorageError::Db(e.to_string()))?;
        apply_key(&conn, key)?;
        let snap = snapshot(&conn)?;
        export_to(&conn, &staged, None)?;
        drop(conn);
        verify_file(&staged, None, snap)?;
        swap_with_backup(path, &staged)?;
        if let Err(err) = verify_file(path, None, snap) {
            let _ = restore_backup(path);
            return Err(err);
        }
        remove_backup(path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}
