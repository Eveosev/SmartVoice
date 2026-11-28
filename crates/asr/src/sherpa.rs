//! Install the upstream INT8 graph packages and their pinned native runtime.
//! Archives are hashed before extraction. Staging is on the destination volume.
use crate::{file_present, model_dir_name, AsrError, DownloadTick, ModelSearch, ModelSpec};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub const SENSEVOICE: &str = "sensevoice-small";
pub const NEMOTRON: &str = "nemotron-3.5-asr-streaming-0.6b";
pub const VERSION: &str = "2.0.3";

pub fn model_files_ok(spec: &ModelSpec, dir: &Path) -> bool {
    let files: &[&str] = match spec.id.as_str() {
        SENSEVOICE => &["tokens.txt", "model.int8.onnx"],
        NEMOTRON => &[
            "tokens.txt",
            "encoder.int8.onnx",
            "decoder.int8.onnx",
            "joiner.int8.onnx",
        ],
        _ => return crate::layout::markers_ok(dir),
    };
    files.iter().all(|name| {
        dir.join(name)
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0)
    })
}

fn runtime_asset() -> Result<(&'static str, &'static str), AsrError> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok((
            "osx-arm64-shared-no-tts-lib",
            "fb8854a17d2abd0704217da577a555a6b4b949f509f54f6e5386ded7c74b8818",
        )),
        ("macos", "x86_64") => Ok((
            "osx-x64-shared-no-tts-lib",
            "cd652ba19061af79af4c475681ae2a204e413f529d1e696c1d9517ac23214c07",
        )),
        ("linux", "x86_64") => Ok((
            "linux-x64-shared-no-tts-lib",
            "7e8dcc277dfab8efdb4a3461df46983fa565a95313732ecb4ae1682f0b3ff58d",
        )),
        ("windows", "x86_64") => Ok((
            "win-x64-shared-MD-Release-no-tts-lib",
            "ebf6e870716c0a733b73048acff8efdd7d45febad8c7f06723e028194f09f045",
        )),
        _ => Err(AsrError::Download(
            "当前平台没有配置 sherpa-onnx 运行包".into(),
        )),
    }
}

fn runtime_location() -> Result<(PathBuf, String, &'static str), AsrError> {
    let (variant, digest) = runtime_asset()?;
    let folder = format!("sherpa-onnx-v{VERSION}-{variant}");
    let cache = dirs::cache_dir().ok_or_else(|| AsrError::Download("找不到用户缓存目录".into()))?;
    Ok((cache.join("smartvoice/runtimes"), folder, digest))
}

fn library_in(root: &Path) -> PathBuf {
    if cfg!(windows) {
        let direct = root.join("lib/sherpa-onnx-c-api.dll");
        if direct.is_file() {
            return direct;
        }
        root.join("bin/sherpa-onnx-c-api.dll")
    } else if cfg!(target_os = "macos") {
        root.join("lib/libsherpa-onnx-c-api.dylib")
    } else {
        root.join("lib/libsherpa-onnx-c-api.so")
    }
}

pub fn runtime_library() -> Result<PathBuf, AsrError> {
    let (cache, dir, _) = runtime_location()?;
    Ok(library_in(&cache.join(dir)))
}

fn download_error(e: impl std::fmt::Display) -> AsrError {
    AsrError::Download(e.to_string())
}

fn install_archive(
    url: &str,
    digest: &str,
    root: &Path,
    folder: &str,
    valid: impl Fn(&Path) -> bool,
    progress: &mut impl FnMut(u64, Option<u64>) -> DownloadTick,
) -> Result<PathBuf, AsrError> {
    let dest = root.join(folder);
    if valid(&dest) {
        return Ok(dest);
    }
    if dest.exists() {
        return Err(download_error(format!(
            "目录不完整，请移走后重试：{}",
            dest.display()
        )));
    }
    fs::create_dir_all(root).map_err(download_error)?;
    let staging = tempfile::Builder::new()
        .prefix(".smartvoice-install-")
        .tempdir_in(root)
        .map_err(download_error)?;
    let archive = staging.path().join("package.tar.bz2");
    let response = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(1800))
        .build()
        .get(url)
        .set("User-Agent", "SmartVoice")
        .call()
        .map_err(download_error)?;
    let total = response
        .header("Content-Length")
        .and_then(|v| v.parse().ok());
    let mut input = response.into_reader();
    let mut out = fs::File::create(&archive).map_err(download_error)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut bytes = 0;
    loop {
        let count = input.read(&mut buf).map_err(download_error)?;
        if count == 0 {
            break;
        }
        hasher.update(&buf[..count]);
        out.write_all(&buf[..count]).map_err(download_error)?;
        bytes += count as u64;
        if progress(bytes, total) == DownloadTick::Pause {
            return Err(AsrError::Paused);
        }
    }
    drop(out);
    let actual = format!("{:x}", hasher.finalize());
    if actual != digest {
        return Err(AsrError::HashMismatch(folder.into(), digest.into(), actual));
    }
    let status = Command::new("tar")
        .arg("-xjf")
        .arg(&archive)
        .arg("-C")
        .arg(staging.path())
        .status()
        .map_err(download_error)?;
    let extracted = staging.path().join(folder);
    if !status.success() || !valid(&extracted) {
        return Err(download_error(format!("解包后缺少必要文件：{folder}")));
    }
    if let Err(e) = fs::rename(extracted, &dest) {
        if !valid(&dest) {
            return Err(download_error(e));
        }
    }
    Ok(dest)
}

pub fn install(
    spec: &ModelSpec,
    search: &ModelSearch,
    mut progress: impl FnMut(u64, Option<u64>) -> DownloadTick,
) -> Result<PathBuf, AsrError> {
    let (root, folder, digest) = runtime_location()?;
    let runtime_url = format!(
        "https://github.com/k2-fsa/sherpa-onnx/releases/download/v{VERSION}/{folder}.tar.bz2"
    );
    install_archive(
        &runtime_url,
        digest,
        &root,
        &folder,
        |dir| library_in(dir).is_file(),
        &mut |_, _| progress(0, spec.size_bytes),
    )?;
    if let Some((p, _)) = file_present(spec, search) {
        return Ok(p);
    }
    install_archive(
        spec.url.as_deref().ok_or(AsrError::NotConfigured)?,
        spec.sha256.as_deref().ok_or(AsrError::NotConfigured)?,
        &search.download_dir(),
        &model_dir_name(spec),
        |dir| model_files_ok(spec, dir),
        &mut progress,
    )
}
