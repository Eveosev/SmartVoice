use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::manifest::{find_model, ModelSpec};
use crate::AsrError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelStatus {
    pub id: String,
    pub path: PathBuf,
    pub present: bool,
    pub verified: bool,
    pub filename: String,
}

pub fn default_models_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("SMARTVOICE_MODELS_DIR") {
        return PathBuf::from(dir);
    }
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("smartvoice")
        .join("models")
}

pub fn model_path(spec: &ModelSpec, dir: &Path) -> PathBuf {
    let filename = spec
        .filename
        .clone()
        .unwrap_or_else(|| format!("{}.bin", spec.id));
    dir.join(filename)
}

fn sha1_file(path: &Path) -> Result<String, AsrError> {
    let mut file = File::open(path).map_err(|e| AsrError::Download(e.to_string()))?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| AsrError::Download(e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn verify(path: &Path, spec: &ModelSpec) -> Result<bool, AsrError> {
    let Some(expected) = spec.sha1.as_deref().filter(|s| !s.is_empty()) else {
        return Ok(true);
    };
    let got = sha1_file(path)?;
    if got.eq_ignore_ascii_case(expected) {
        Ok(true)
    } else {
        Err(AsrError::HashMismatch(
            spec.id.clone(),
            expected.to_string(),
            got,
        ))
    }
}

/// Download `id` into `dir` if missing. `on_progress(received, total)`.
pub fn ensure_model(
    id: &str,
    dir: &Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, AsrError> {
    let spec = find_model(id).ok_or_else(|| AsrError::ModelMissing(id.into()))?;
    let dest = model_path(&spec, dir);
    if dest.exists() {
        match verify(&dest, &spec) {
            Ok(true) => return Ok(dest),
            Ok(false) => {}
            Err(AsrError::HashMismatch(_, _, _)) => {
                let _ = fs::remove_file(&dest);
            }
            Err(e) => return Err(e),
        }
    }
    let url = spec
        .url
        .as_deref()
        .ok_or_else(|| AsrError::ModelMissing(format!("{} has no url", spec.id)))?;
    fs::create_dir_all(dir).map_err(|e| AsrError::Download(e.to_string()))?;
    let tmp = dest.with_extension("bin.part");
    let agent = ureq::AgentBuilder::new()
        .user_agent("SmartVoice/0.1 (https://github.com/Eveosev/SmartVoice)")
        .timeout(std::time::Duration::from_secs(600))
        .build();
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| AsrError::Download(e.to_string()))?;
    let total = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok());
    let mut reader = resp.into_reader();
    let mut file = File::create(&tmp).map_err(|e| AsrError::Download(e.to_string()))?;
    let mut buf = [0u8; 64 * 1024];
    let mut received = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| AsrError::Download(e.to_string()))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| AsrError::Download(e.to_string()))?;
        received += n as u64;
        on_progress(received, total);
    }
    file.flush()
        .map_err(|e| AsrError::Download(e.to_string()))?;
    drop(file);
    verify(&tmp, &spec)?;
    fs::rename(&tmp, &dest).map_err(|e| AsrError::Download(e.to_string()))?;
    Ok(dest)
}

pub fn status_for(id: &str, dir: &Path) -> Result<ModelStatus, AsrError> {
    let spec = find_model(id).ok_or_else(|| AsrError::ModelMissing(id.into()))?;
    let path = model_path(&spec, dir);
    let present = path.exists();
    let verified = if present {
        verify(&path, &spec).unwrap_or(false)
    } else {
        false
    };
    Ok(ModelStatus {
        id: spec.id,
        filename: spec.filename.unwrap_or_default(),
        path,
        present,
        verified,
    })
}
