use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::layout::{self, ModelHit};
use crate::manifest::{find_model, is_directory_model, model_dir_name, ModelSpec};
use crate::AsrError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSource {
    Env,
    Settings,
    Platform,
    Xdg,
    Missing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelStatus {
    pub id: String,
    pub path: PathBuf,
    pub present: bool,
    pub verified: bool,
    pub filename: String,
    pub source: ModelSource,
}

/// Where to look for / write ggml weights.
///
/// Search order: `SMARTVOICE_MODELS_DIR` → settings → platform cache
/// (`dirs::cache_dir`, e.g. `~/Library/Caches` on macOS) → `~/.cache/smartvoice/models`.
/// Downloads go to the env dir if set, otherwise the platform cache.
#[derive(Debug, Clone)]
pub struct ModelSearch {
    pub env_dir: Option<PathBuf>,
    pub settings_dir: Option<PathBuf>,
    pub platform_dir: PathBuf,
    pub xdg_dir: PathBuf,
}

impl ModelSearch {
    pub fn from_env(settings_dir: Option<&str>) -> Self {
        let env_dir = std::env::var("SMARTVOICE_MODELS_DIR")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let settings_dir = settings_dir
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        Self {
            env_dir,
            settings_dir,
            platform_dir: platform_cache_models_dir(),
            xdg_dir: xdg_cache_models_dir(),
        }
    }

    pub fn candidates(&self) -> Vec<(ModelSource, PathBuf)> {
        let mut out = Vec::new();
        push_unique(&mut out, ModelSource::Env, self.env_dir.clone());
        push_unique(&mut out, ModelSource::Settings, self.settings_dir.clone());
        push_unique(
            &mut out,
            ModelSource::Platform,
            Some(self.platform_dir.clone()),
        );
        push_unique(&mut out, ModelSource::Xdg, Some(self.xdg_dir.clone()));
        out
    }

    pub fn download_dir(&self) -> PathBuf {
        self.env_dir
            .clone()
            .unwrap_or_else(|| self.platform_dir.clone())
    }
}

fn push_unique(out: &mut Vec<(ModelSource, PathBuf)>, source: ModelSource, dir: Option<PathBuf>) {
    let Some(dir) = dir else {
        return;
    };
    if out.iter().any(|(_, p)| p == &dir) {
        return;
    }
    out.push((source, dir));
}

pub fn platform_cache_models_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("smartvoice")
        .join("models")
}

/// XDG-style `~/.cache/smartvoice/models`, also searched on macOS.
pub fn xdg_cache_models_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".cache")
        .join("smartvoice")
        .join("models")
}

pub fn default_models_dir() -> PathBuf {
    ModelSearch::from_env(None).download_dir()
}

pub fn model_path(spec: &ModelSpec, dir: &Path) -> PathBuf {
    let folder = model_dir_name(spec);
    if is_directory_model(spec) {
        return dir.join(folder);
    }
    let filename = spec
        .filename
        .clone()
        .unwrap_or_else(|| format!("{}.bin", spec.id));
    dir.join(folder).join(filename)
}

pub fn describe_model(spec: &ModelSpec, search: &ModelSearch) -> Option<(ModelHit, ModelSource)> {
    for (source, dir) in search.candidates() {
        if let Some(hit) = layout::find_in_root(spec, &dir) {
            return Some((hit, source));
        }
    }
    None
}

pub fn list_custom_models(search: &ModelSearch) -> Vec<layout::CustomModel> {
    let roots: Vec<PathBuf> = search
        .candidates()
        .into_iter()
        .map(|(_, dir)| dir)
        .collect();
    layout::list_custom(&roots)
}

pub fn list_partial_downloads(search: &ModelSearch) -> Vec<layout::PartialDownload> {
    let roots: Vec<PathBuf> = search
        .candidates()
        .into_iter()
        .map(|(_, dir)| dir)
        .collect();
    layout::list_partials(&roots)
}

pub fn clear_partial_downloads(search: &ModelSearch) -> Result<usize, AsrError> {
    let roots: Vec<PathBuf> = search
        .candidates()
        .into_iter()
        .map(|(_, dir)| dir)
        .collect();
    layout::clear_partials(&roots).map_err(AsrError::Download)
}

fn hash_hex(path: &Path, algo: &str) -> Result<String, AsrError> {
    let mut file = File::open(path).map_err(|e| AsrError::Download(e.to_string()))?;
    let mut buf = [0u8; 64 * 1024];
    match algo {
        "sha1" => {
            let mut hasher = Sha1::new();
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
        "sha256" => {
            let mut hasher = Sha256::new();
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
        other => Err(AsrError::Download(format!("unknown hash {other}"))),
    }
}

/// Size (if listed) then sha256 / sha1 (if listed). Empty files are never valid.
pub fn check_existing(path: &Path, spec: &ModelSpec) -> Result<(), AsrError> {
    if is_directory_model(spec) {
        if crate::sherpa::model_files_ok(spec, path) {
            return Ok(());
        }
        return Err(AsrError::ModelMissing(path.display().to_string()));
    }
    let meta = fs::metadata(path).map_err(|e| AsrError::Download(e.to_string()))?;
    if !meta.is_file() {
        return Err(AsrError::ModelMissing(path.display().to_string()));
    }
    if meta.len() == 0 {
        return Err(AsrError::Download(format!("{} is empty", path.display())));
    }
    if let Some(expected) = spec.size_bytes {
        if meta.len() != expected {
            return Err(AsrError::Download(format!(
                "{} size {} != {}",
                spec.id,
                meta.len(),
                expected
            )));
        }
    }
    if let Some(expected) = spec.sha256.as_deref().filter(|s| !s.is_empty()) {
        let got = hash_hex(path, "sha256")?;
        if !got.eq_ignore_ascii_case(expected) {
            return Err(AsrError::HashMismatch(
                spec.id.clone(),
                expected.to_string(),
                got,
            ));
        }
    }
    if let Some(expected) = spec.sha1.as_deref().filter(|s| !s.is_empty()) {
        let got = hash_hex(path, "sha1")?;
        if !got.eq_ignore_ascii_case(expected) {
            return Err(AsrError::HashMismatch(
                spec.id.clone(),
                expected.to_string(),
                got,
            ));
        }
    }
    Ok(())
}

pub fn resolve_model(spec: &ModelSpec, search: &ModelSearch) -> Option<(PathBuf, ModelSource)> {
    for (source, dir) in search.candidates() {
        if let Some(hit) = layout::find_in_root(spec, &dir) {
            if check_existing(&hit.path, spec).is_ok() {
                return Some((hit.path, source));
            }
        }
    }
    None
}

/// Non-empty file in the search path. Does not hash. The models page uses this
/// for the grid; [`check_existing`] runs only when the user clicks verify.
pub fn file_present(spec: &ModelSpec, search: &ModelSearch) -> Option<(PathBuf, ModelSource)> {
    describe_model(spec, search).map(|(hit, source)| (hit.path, source))
}

fn part_path(dest: &Path) -> PathBuf {
    let name = dest
        .file_name()
        .map(|n| format!("{}.part", n.to_string_lossy()))
        .unwrap_or_else(|| "model.bin.part".into());
    dest.with_file_name(name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadTick {
    Continue,
    Pause,
}

/// Reuse a valid existing file; otherwise download into the platform (or env) dir.
pub fn ensure_model(
    id: &str,
    search: &ModelSearch,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, AsrError> {
    pull_model(id, search, |received, total| {
        on_progress(received, total);
        DownloadTick::Continue
    })
}

/// Same as [`ensure_model`], but the callback can pause the transfer.
///
/// A pause flushes the `.part` file and returns [`AsrError::Paused`]. The next
/// pull starts over. HTTP range resume is deferred.
pub fn pull_model(
    id: &str,
    search: &ModelSearch,
    mut on_progress: impl FnMut(u64, Option<u64>) -> DownloadTick,
) -> Result<PathBuf, AsrError> {
    let spec = find_model(id).ok_or_else(|| AsrError::ModelMissing(id.into()))?;
    if spec.engine.as_deref() == Some("sherpa-onnx") {
        return crate::sherpa::install(&spec, search, on_progress);
    }
    if let Some((path, _)) = resolve_model(&spec, search) {
        return Ok(path);
    }
    let dir = search.download_dir();
    let dest = model_path(&spec, &dir);
    let url = spec
        .url
        .as_deref()
        .ok_or_else(|| AsrError::ModelMissing(format!("{} has no url", spec.id)))?;
    let parent = dest.parent().unwrap_or(dir.as_path());
    fs::create_dir_all(parent).map_err(|e| AsrError::Download(e.to_string()))?;
    let tmp = part_path(&dest);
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
        if on_progress(received, total) == DownloadTick::Pause {
            file.flush()
                .map_err(|e| AsrError::Download(e.to_string()))?;
            return Err(AsrError::Paused);
        }
    }
    file.flush()
        .map_err(|e| AsrError::Download(e.to_string()))?;
    drop(file);
    if let Err(err) = check_existing(&tmp, &spec) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if dest.exists() {
        fs::remove_file(&dest).map_err(|e| AsrError::Download(e.to_string()))?;
    }
    fs::rename(&tmp, &dest).map_err(|e| AsrError::Download(e.to_string()))?;
    Ok(dest)
}

pub fn status_for(id: &str, search: &ModelSearch) -> Result<ModelStatus, AsrError> {
    let spec = find_model(id).ok_or_else(|| AsrError::ModelMissing(id.into()))?;
    let filename = spec
        .filename
        .clone()
        .unwrap_or_else(|| format!("{}.bin", spec.id));
    if let Some((path, source)) = resolve_model(&spec, search) {
        return Ok(ModelStatus {
            id: spec.id,
            filename,
            path,
            present: true,
            verified: true,
            source,
        });
    }
    let dest = model_path(&spec, &search.download_dir());
    Ok(ModelStatus {
        id: spec.id,
        filename,
        path: dest,
        present: false,
        verified: false,
        source: ModelSource::Missing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn scratch() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("sv-model-search-{}-{}", std::process::id(), n));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn spec(
        filename: &str,
        sha1: Option<&str>,
        size: Option<u64>,
        sha256: Option<&str>,
    ) -> ModelSpec {
        let mut spec: ModelSpec =
            toml::from_str("id = \"fixture\"\nfamily = \"test\"\nrole = \"asr\"\n")
                .expect("fixture spec");
        spec.filename = Some(filename.into());
        spec.sha1 = sha1.map(str::to_string);
        spec.sha256 = sha256.map(str::to_string);
        spec.size_bytes = size;
        spec
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let dir = dir.join("fixture");
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        fs::write(&p, bytes).unwrap();
        p
    }

    fn search(
        env: Option<&Path>,
        settings: Option<&Path>,
        platform: &Path,
        xdg: &Path,
    ) -> ModelSearch {
        ModelSearch {
            env_dir: env.map(Path::to_path_buf),
            settings_dir: settings.map(Path::to_path_buf),
            platform_dir: platform.to_path_buf(),
            xdg_dir: xdg.to_path_buf(),
        }
    }

    #[test]
    fn order_env_settings_platform_xdg() {
        let root = scratch();
        let env = root.join("env");
        let settings = root.join("settings");
        let platform = root.join("platform");
        let xdg = root.join("xdg");
        write(&env, "m.bin", b"env");
        write(&settings, "m.bin", b"set");
        write(&platform, "m.bin", b"plat");
        write(&xdg, "m.bin", b"xdg");
        let spec = spec("m.bin", None, None, None);
        let s = search(Some(&env), Some(&settings), &platform, &xdg);
        let (path, source) = resolve_model(&spec, &s).unwrap();
        assert_eq!(source, ModelSource::Env);
        assert_eq!(fs::read(&path).unwrap(), b"env");
    }

    #[test]
    fn falls_through_to_xdg_like_macos_home_cache() {
        let root = scratch();
        let platform = root.join("Library/Caches/smartvoice/models");
        let xdg = root.join(".cache/smartvoice/models");
        write(&xdg, "ggml-base.bin", b"predownloaded");
        let spec = spec("ggml-base.bin", None, None, None);
        let s = search(None, None, &platform, &xdg);
        let (path, source) = resolve_model(&spec, &s).unwrap();
        assert_eq!(source, ModelSource::Xdg);
        assert!(path.ends_with("ggml-base.bin"));
        assert_eq!(s.download_dir(), platform);
    }

    #[test]
    fn skips_wrong_size_and_uses_next() {
        let root = scratch();
        let platform = root.join("p");
        let xdg = root.join("x");
        write(&platform, "m.bin", b"xx");
        write(&xdg, "m.bin", b"ok!");
        let spec = spec("m.bin", None, Some(3), None);
        let s = search(None, None, &platform, &xdg);
        let (path, source) = resolve_model(&spec, &s).unwrap();
        assert_eq!(source, ModelSource::Xdg);
        assert_eq!(fs::read(path).unwrap(), b"ok!");
    }

    #[test]
    fn settings_beats_platform_and_xdg() {
        let root = scratch();
        let settings = root.join("settings");
        let platform = root.join("platform");
        let xdg = root.join("xdg");
        write(&settings, "m.bin", b"set");
        write(&platform, "m.bin", b"plat");
        write(&xdg, "m.bin", b"xdg");
        let spec = spec("m.bin", None, None, None);
        let s = search(None, Some(&settings), &platform, &xdg);
        let (path, source) = resolve_model(&spec, &s).unwrap();
        assert_eq!(source, ModelSource::Settings);
        assert_eq!(fs::read(&path).unwrap(), b"set");
    }

    #[test]
    fn skips_empty_file() {
        let root = scratch();
        let platform = root.join("p");
        let xdg = root.join("x");
        write(&platform, "m.bin", b"");
        write(&xdg, "m.bin", b"ok");
        let spec = spec("m.bin", None, None, None);
        let s = search(None, None, &platform, &xdg);
        let (path, source) = resolve_model(&spec, &s).unwrap();
        assert_eq!(source, ModelSource::Xdg);
        assert_eq!(fs::read(path).unwrap(), b"ok");
    }

    #[test]
    fn skips_bad_sha256() {
        let root = scratch();
        let platform = root.join("p");
        let xdg = root.join("x");
        write(&platform, "m.bin", b"bad");
        let good = write(&xdg, "m.bin", b"ok");
        let sha = hash_hex(&good, "sha256").unwrap();
        let spec = spec("m.bin", None, None, Some(&sha));
        let s = search(None, None, &platform, &xdg);
        let (path, source) = resolve_model(&spec, &s).unwrap();
        assert_eq!(source, ModelSource::Xdg);
        assert_eq!(path, good);
    }

    #[test]
    fn duplicate_platform_and_xdg_listed_once() {
        let root = scratch();
        let same = root.join("same");
        let s = search(None, None, &same, &same);
        let dirs: Vec<_> = s.candidates();
        assert_eq!(dirs.len(), 1);
        assert_eq!(dirs[0].0, ModelSource::Platform);
    }

    #[test]
    fn missing_when_all_invalid() {
        let root = scratch();
        let platform = root.join("p");
        let xdg = root.join("x");
        write(&platform, "m.bin", b"xx");
        write(&xdg, "m.bin", b"");
        let spec = spec("m.bin", None, Some(3), None);
        let s = search(None, None, &platform, &xdg);
        assert!(resolve_model(&spec, &s).is_none());
        let st = status_for("whisper-base", &s).unwrap();
        assert!(!st.present);
        assert_eq!(st.source, ModelSource::Missing);
        assert_eq!(
            st.path,
            s.download_dir().join("whisper-base").join("ggml-base.bin")
        );
    }

    #[test]
    fn official_base_has_sha1_not_size() {
        let spec = crate::manifest::find_model("whisper-base").unwrap();
        assert_eq!(spec.sha1.as_deref().unwrap().len(), 40);
        assert!(spec.size_bytes.is_none());
        assert!(spec.sha256.is_none());
    }

    #[test]
    fn whisper_base_catalog_lands_in_its_folder() {
        let spec = crate::manifest::find_model("whisper-base").unwrap();
        let dest = model_path(&spec, Path::new("/models"));
        assert_eq!(dest, PathBuf::from("/models/whisper-base/ggml-base.bin"));
        assert_eq!(
            spec.url.as_deref(),
            Some("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin")
        );
        assert_eq!(spec.dir.as_deref(), Some("whisper-base"));
    }

    #[test]
    fn skips_bad_sha1() {
        let root = scratch();
        let platform = root.join("p");
        let xdg = root.join("x");
        write(&platform, "m.bin", b"bad");
        let good = write(&xdg, "m.bin", b"ok");
        let sha = hash_hex(&good, "sha1").unwrap();
        let spec = spec("m.bin", Some(&sha), None, None);
        let s = search(None, None, &platform, &xdg);
        let (path, source) = resolve_model(&spec, &s).unwrap();
        assert_eq!(source, ModelSource::Xdg);
        assert_eq!(path, good);
    }

    #[test]
    fn download_dir_prefers_env_then_platform() {
        let root = scratch();
        let env = root.join("e");
        let platform = root.join("p");
        let xdg = root.join("x");
        let with_env = search(Some(&env), None, &platform, &xdg);
        assert_eq!(with_env.download_dir(), env);
        let no_env = search(None, Some(&root.join("s")), &platform, &xdg);
        assert_eq!(no_env.download_dir(), platform);
    }

    #[test]
    fn from_env_reads_smartvoice_models_dir() {
        let _guard = ENV_LOCK.lock().unwrap();
        let root = scratch();
        let dir = root.join("from-env");
        let prev = std::env::var("SMARTVOICE_MODELS_DIR").ok();
        struct Restore(Option<String>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("SMARTVOICE_MODELS_DIR", v),
                    None => std::env::remove_var("SMARTVOICE_MODELS_DIR"),
                }
            }
        }
        let _restore = Restore(prev);
        std::env::set_var("SMARTVOICE_MODELS_DIR", &dir);
        let s = ModelSearch::from_env(Some("/configured/models"));
        assert_eq!(s.env_dir.as_deref(), Some(dir.as_path()));
        assert_eq!(
            s.settings_dir.as_deref(),
            Some(Path::new("/configured/models"))
        );
    }

    #[test]
    fn present_file_does_not_require_a_matching_hash() {
        let root = scratch();
        let platform = root.join("p");
        let xdg = root.join("x");
        let path = write(&platform, "big.bin", b"not-the-official-bytes");
        let spec = spec(
            "big.bin",
            Some("0123456789abcdef0123456789abcdef01234567"),
            None,
            None,
        );
        let search = search(None, None, &platform, &xdg);
        assert!(check_existing(&path, &spec).is_err());
        assert!(resolve_model(&spec, &search).is_none());
        assert!(file_present(&spec, &search).is_some());
    }

    #[test]
    fn part_path_keeps_filename() {
        let dest = PathBuf::from("/tmp/ggml-base.bin");
        assert_eq!(part_path(&dest), PathBuf::from("/tmp/ggml-base.bin.part"));
    }
}
