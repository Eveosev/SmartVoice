//! One folder per model id, plus startup migration of older flat files.
//!
//! A directory the user cloned (for example `Qwen3-ASR-0.6B-hf`) is recognized
//! and left in place, including its `.git`. The mapping is recorded beside it
//! in `.smartvoice-layout.json`. `.git` is not counted in the model size, and
//! `.part` files are never deleted here.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::manifest::{is_directory_model, load_manifest, ModelSpec};

pub const LAYOUT_FILE: &str = ".smartvoice-layout.json";
pub const MODEL_META_FILE: &str = "model.json";
/// Shown in metadata for a directory sglang-omni can load directly.
pub const SGLANG_OMNI_DIRECT_NOTE: &str =
    "该目录可直接作为 sglang-omni 的 --model 路径（来源：用户实测确认）";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelHit {
    pub path: PathBuf,
    pub folder_name: String,
    pub alias_folder: bool,
    pub sglang_omni_direct: bool,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialDownload {
    pub path: PathBuf,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocateOutcome {
    Moved,
    TargetExists,
    KeptSource,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LayoutFile {
    version: u32,
    entries: Vec<LayoutEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LayoutEntry {
    id: String,
    folder: String,
    source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
    sglang_omni_model_path: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ModelMeta {
    id: String,
    source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    files: Vec<String>,
    sglang_omni_model_path: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

pub fn prepare_root(root: &Path) {
    if !root.is_dir() {
        return;
    }
    let specs = load_manifest().models;
    for spec in &specs {
        if let Some(name) = flat_filename(spec) {
            let from = root.join(&name);
            if from.is_file() {
                let to = root.join(&spec.id).join(&name);
                match relocate(&from, &to, &rename_file, &copy_file, &remove_path) {
                    RelocateOutcome::Moved => {
                        eprintln!("smartvoice: 已将 {} 移到 {}/{}", name, spec.id, name);
                        write_file_meta(root, spec, &name);
                    }
                    RelocateOutcome::TargetExists => {
                        eprintln!(
                            "smartvoice: {} 的目标 {}/{} 已存在，保留原文件",
                            name, spec.id, name
                        );
                    }
                    RelocateOutcome::KeptSource => {}
                }
            }
        }
    }
    record_directories(root, &specs);
}

pub fn find_in_root(spec: &ModelSpec, root: &Path) -> Option<ModelHit> {
    if !root.is_dir() {
        return None;
    }
    if is_directory_model(spec) {
        return directory_hit(spec, root);
    }
    let filename = file_name_of(spec);
    let canonical = root.join(&spec.id).join(&filename);
    if non_empty_file(&canonical) {
        return Some(file_hit(spec, canonical));
    }
    let flat = root.join(&filename);
    if non_empty_file(&flat) {
        return Some(file_hit(spec, flat));
    }
    None
}

pub fn model_bytes(path: &Path) -> u64 {
    if path.is_file() {
        return fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    }
    if path.is_dir() {
        return dir_size(path);
    }
    0
}

pub fn markers_ok(dir: &Path) -> bool {
    dir.is_dir() && config_present(dir) && safetensors_present(dir)
}

pub fn list_partials(roots: &[PathBuf]) -> Vec<PartialDownload> {
    let mut out = Vec::new();
    for root in roots {
        collect_partials(root, &mut out);
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out.dedup_by(|a, b| a.path == b.path);
    out
}

pub fn clear_partials(roots: &[PathBuf]) -> Result<usize, String> {
    let found = list_partials(roots);
    let mut removed = 0;
    for item in found {
        match fs::remove_file(&item.path) {
            Ok(()) => removed += 1,
            Err(err) => {
                eprintln!(
                    "smartvoice: 清理未完成下载失败 {}：{err}",
                    item.path.display()
                );
                return Err(format!("清理失败：{err}"));
            }
        }
    }
    Ok(removed)
}

pub fn canonicalize_directory(root: &Path, spec: &ModelSpec) -> Result<PathBuf, String> {
    prepare_root(root);
    let dest = root.join(&spec.id);
    if let Some(hit) = directory_hit(spec, root) {
        if !hit.alias_folder {
            return Ok(hit.path);
        }
        if dest.exists() {
            return Err("规范目录已存在，没有改名，原目录仍保留".into());
        }
        fs::rename(&hit.path, &dest).map_err(|err| {
            if is_cross_device(&err) {
                "跨卷无法改名，已保留原目录".into()
            } else {
                format!("改名失败，已保留原目录：{err}")
            }
        })?;
        prepare_root(root);
        return Ok(dest);
    }
    Err("没有找到这个模型的目录".into())
}

pub fn remove_installed(path: &Path) -> Result<(), String> {
    if path.is_file() {
        fs::remove_file(path).map_err(|err| err.to_string())?;
        if let Some(parent) = path.parent() {
            let meta = parent.join(MODEL_META_FILE);
            if meta.is_file() {
                let _ = fs::remove_file(meta);
            }
            if dir_is_empty(parent) {
                let _ = fs::remove_dir(parent);
            }
        }
        return Ok(());
    }
    if path.is_dir() {
        if path.join(".git").exists() {
            return Err(
                "这是你自己放的目录，里面有 .git，不会自动删除。请自行移走该文件夹。".into(),
            );
        }
        fs::remove_dir_all(path).map_err(|err| err.to_string())?;
    }
    Ok(())
}

fn rename_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

fn copy_file(from: &Path, to: &Path) -> io::Result<u64> {
    fs::copy(from, to)
}

fn remove_path(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}

pub fn relocate(
    from: &Path,
    to: &Path,
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
    copy: &dyn Fn(&Path, &Path) -> io::Result<u64>,
    remove: &dyn Fn(&Path) -> io::Result<()>,
) -> RelocateOutcome {
    if to.exists() {
        return RelocateOutcome::TargetExists;
    }
    if let Some(parent) = to.parent() {
        if let Err(err) = fs::create_dir_all(parent) {
            eprintln!(
                "smartvoice: 无法创建 {}，保留原文件：{err}",
                parent.display()
            );
            return RelocateOutcome::KeptSource;
        }
    }
    match rename(from, to) {
        Ok(()) => RelocateOutcome::Moved,
        Err(err) if is_cross_device(&err) => copy_across(from, to, rename, copy, remove),
        Err(err) => {
            eprintln!(
                "smartvoice: 无法移动 {} → {}，保留原文件：{err}",
                from.display(),
                to.display()
            );
            remove_empty_parent(to);
            RelocateOutcome::KeptSource
        }
    }
}

fn copy_across(
    from: &Path,
    to: &Path,
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
    copy: &dyn Fn(&Path, &Path) -> io::Result<u64>,
    remove: &dyn Fn(&Path) -> io::Result<()>,
) -> RelocateOutcome {
    let tmp = migrating_path(to);
    if let Err(err) = copy(from, &tmp) {
        eprintln!(
            "smartvoice: 跨卷复制 {} 失败，已保留原文件：{err}",
            from.display()
        );
        let _ = remove(&tmp);
        remove_empty_parent(to);
        return RelocateOutcome::KeptSource;
    }
    if let Err(err) = rename(&tmp, to) {
        eprintln!(
            "smartvoice: 跨卷就位 {} 失败，已保留原文件：{err}",
            to.display()
        );
        let _ = remove(&tmp);
        if to.exists() {
            let _ = remove(to);
        }
        remove_empty_parent(to);
        return RelocateOutcome::KeptSource;
    }
    if let Err(err) = remove(from) {
        eprintln!(
            "smartvoice: 已复制到 {}，原文件 {} 未能删除：{err}",
            to.display(),
            from.display()
        );
    }
    RelocateOutcome::Moved
}

fn migrating_path(to: &Path) -> PathBuf {
    let name = to
        .file_name()
        .map(|item| format!("{}.migrating", item.to_string_lossy()))
        .unwrap_or_else(|| "model.migrating".into());
    to.with_file_name(name)
}

fn remove_empty_parent(to: &Path) {
    let Some(parent) = to.parent() else {
        return;
    };
    if dir_is_empty(parent) {
        let _ = fs::remove_dir(parent);
    }
}

fn dir_is_empty(path: &Path) -> bool {
    fs::read_dir(path)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false)
}

fn is_cross_device(err: &io::Error) -> bool {
    err.raw_os_error() == Some(18) || err.kind() == io::ErrorKind::CrossesDevices
}

fn flat_filename(spec: &ModelSpec) -> Option<String> {
    let name = spec.filename.clone()?;
    if name.starts_with("ggml-") && name.ends_with(".bin") {
        Some(name)
    } else {
        None
    }
}

fn file_name_of(spec: &ModelSpec) -> String {
    spec.filename
        .clone()
        .unwrap_or_else(|| format!("{}.bin", spec.id))
}

fn file_hit(spec: &ModelSpec, path: PathBuf) -> ModelHit {
    let in_folder = path
        .parent()
        .and_then(|parent| parent.file_name())
        .is_some_and(|name| name == spec.id.as_str());
    ModelHit {
        bytes: model_bytes(&path),
        path,
        folder_name: if in_folder {
            spec.id.clone()
        } else {
            String::new()
        },
        alias_folder: false,
        sglang_omni_direct: false,
    }
}

fn directory_hit(spec: &ModelSpec, root: &Path) -> Option<ModelHit> {
    let canonical = root.join(&spec.id);
    if markers_ok(&canonical) {
        return Some(dir_hit(spec, canonical, false));
    }
    let mut content: Option<PathBuf> = None;
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == spec.id {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() || !markers_ok(&path) {
            continue;
        }
        if alias_name(spec, &name) {
            return Some(dir_hit(spec, path, true));
        }
        if content.is_none() && content_matches(spec, &path) {
            content = Some(path);
        }
    }
    content.map(|path| dir_hit(spec, path, true))
}

fn dir_hit(spec: &ModelSpec, path: PathBuf, alias_folder: bool) -> ModelHit {
    let folder_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let bytes = model_bytes(&path);
    ModelHit {
        path,
        folder_name,
        alias_folder,
        sglang_omni_direct: spec.sglang_omni_direct,
        bytes,
    }
}

fn alias_name(spec: &ModelSpec, name: &str) -> bool {
    spec.aliases
        .iter()
        .any(|alias| alias.eq_ignore_ascii_case(name))
}

fn content_matches(spec: &ModelSpec, dir: &Path) -> bool {
    let Some(expect_type) = spec.content_model_type.as_deref() else {
        return false;
    };
    let Some(expect_hidden) = spec.content_hidden_size else {
        return false;
    };
    let Ok(text) = read_limited(&dir.join("config.json"), 512 * 1024) else {
        return false;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    let model_type = json
        .get("model_type")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    if model_type != expect_type {
        return false;
    }
    hidden_size(&json) == Some(expect_hidden)
}

fn hidden_size(json: &serde_json::Value) -> Option<u64> {
    json.pointer("/text_config/hidden_size")
        .or_else(|| json.pointer("/thinker_config/text_config/hidden_size"))
        .and_then(|value| value.as_u64())
}

fn config_present(dir: &Path) -> bool {
    non_empty_file(&dir.join("config.json"))
}

fn safetensors_present(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.ends_with(".safetensors") && non_empty_file(&entry.path())
    })
}

fn non_empty_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        if entry.file_name() == ".git" {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if meta.is_dir() {
            total += dir_size(&entry.path());
        } else if meta.is_file() && !name.ends_with(".part") {
            total += meta.len();
        }
    }
    total
}

fn write_file_meta(root: &Path, spec: &ModelSpec, filename: &str) {
    let folder = root.join(&spec.id);
    if folder.join(".git").exists() {
        return;
    }
    let meta_path = folder.join(MODEL_META_FILE);
    if meta_path.exists() {
        return;
    }
    let meta = ModelMeta {
        id: spec.id.clone(),
        source: "migrated".into(),
        version: None,
        files: vec![filename.to_string()],
        sglang_omni_model_path: false,
        note: None,
    };
    write_json(&meta_path, &meta);
}

fn record_directories(root: &Path, specs: &[ModelSpec]) {
    let mut entries = Vec::new();
    for spec in specs {
        if !is_directory_model(spec) {
            continue;
        }
        let Some(hit) = directory_hit(spec, root) else {
            continue;
        };
        if !hit.path.join(".git").exists() && !hit.alias_folder {
            write_dir_meta(&hit.path, spec);
        }
        let folder = hit.folder_name.clone();
        entries.push(LayoutEntry {
            id: spec.id.clone(),
            folder: folder.clone(),
            source: "huggingface".into(),
            repo: spec.hf_repo.clone(),
            commit: git_commit(&hit.path),
            sglang_omni_model_path: spec.sglang_omni_direct,
            note: spec
                .sglang_omni_direct
                .then(|| SGLANG_OMNI_DIRECT_NOTE.to_string()),
            files: top_files(&hit.path),
        });
    }
    let path = root.join(LAYOUT_FILE);
    if entries.is_empty() {
        return;
    }
    let file = LayoutFile {
        version: 1,
        entries,
    };
    write_json(&path, &file);
}

fn write_dir_meta(dir: &Path, spec: &ModelSpec) {
    if dir.join(".git").exists() {
        return;
    }
    let meta_path = dir.join(MODEL_META_FILE);
    if meta_path.exists() {
        return;
    }
    let meta = ModelMeta {
        id: spec.id.clone(),
        source: "huggingface".into(),
        version: git_commit(dir),
        files: top_files(dir),
        sglang_omni_model_path: spec.sglang_omni_direct,
        note: spec
            .sglang_omni_direct
            .then(|| SGLANG_OMNI_DIRECT_NOTE.to_string()),
    };
    write_json(&meta_path, &meta);
}

fn top_files(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" || name == MODEL_META_FILE || name == LAYOUT_FILE {
                None
            } else {
                Some(name)
            }
        })
        .collect();
    names.sort();
    names
}

fn git_commit(dir: &Path) -> Option<String> {
    let git = dir.join(".git");
    if !git.is_dir() {
        return None;
    }
    let head = fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    let sha = if let Some(rest) = head.strip_prefix("ref: ") {
        fs::read_to_string(git.join(rest)).ok()?
    } else {
        head.to_string()
    };
    let sha = sha.trim();
    if sha.len() < 7 {
        None
    } else {
        Some(sha.chars().take(12).collect())
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) {
    let Ok(text) = serde_json::to_string_pretty(value) else {
        return;
    };
    if let Ok(existing) = fs::read_to_string(path) {
        if existing.trim() == text.trim() {
            return;
        }
    }
    let tmp = path.with_extension("json.tmp");
    let mut file = match File::create(&tmp) {
        Ok(file) => file,
        Err(err) => {
            eprintln!("smartvoice: 无法写入 {}：{err}", path.display());
            return;
        }
    };
    if let Err(err) = file.write_all(text.as_bytes()) {
        eprintln!("smartvoice: 无法写入 {}：{err}", path.display());
        let _ = fs::remove_file(&tmp);
        return;
    }
    if let Err(err) = fs::rename(&tmp, path) {
        eprintln!("smartvoice: 无法写入 {}：{err}", path.display());
        let _ = fs::remove_file(&tmp);
    }
}

fn read_limited(path: &Path, max: usize) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; max];
    let n = file.read(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf[..n]).into_owned())
}

fn collect_partials(root: &Path, out: &mut Vec<PartialDownload>) {
    if !root.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == ".git" || name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() && name.ends_with(".part") {
            out.push(PartialDownload {
                path,
                bytes: meta.len(),
            });
        } else if meta.is_dir() {
            let Ok(children) = fs::read_dir(&path) else {
                continue;
            };
            for child in children.flatten() {
                let child_name = child.file_name();
                let child_name = child_name.to_string_lossy();
                if child_name == ".git" || !child_name.ends_with(".part") {
                    continue;
                }
                if let Ok(child_meta) = child.metadata() {
                    if child_meta.is_file() {
                        out.push(PartialDownload {
                            path: child.path(),
                            bytes: child_meta.len(),
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sv-layout-{}-{}", std::process::id(), n));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn whisper_base() -> ModelSpec {
        crate::manifest::find_model("whisper-base").unwrap()
    }

    fn qwen_small() -> ModelSpec {
        crate::manifest::find_model("qwen3-asr-0.6b").unwrap()
    }

    #[test]
    fn flat_ggml_moves_into_the_model_folder() {
        let root = scratch();
        fs::write(root.join("ggml-base.bin"), b"weights").unwrap();
        prepare_root(&root);
        let dest = root.join("whisper-base").join("ggml-base.bin");
        assert_eq!(fs::read(&dest).unwrap(), b"weights");
        assert!(!root.join("ggml-base.bin").exists());
        let meta: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(root.join("whisper-base").join(MODEL_META_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(meta["id"], "whisper-base");
        assert_eq!(meta["files"][0], "ggml-base.bin");
        assert_eq!(meta["sglang_omni_model_path"], false);
        let hit = find_in_root(&whisper_base(), &root).unwrap();
        assert_eq!(hit.path, dest);
        assert!(!hit.alias_folder);
    }

    #[test]
    fn existing_target_keeps_both_files() {
        let root = scratch();
        fs::create_dir_all(root.join("whisper-base")).unwrap();
        fs::write(root.join("whisper-base").join("ggml-base.bin"), b"already").unwrap();
        fs::write(root.join("ggml-base.bin"), b"flat").unwrap();
        prepare_root(&root);
        assert_eq!(
            fs::read(root.join("whisper-base").join("ggml-base.bin")).unwrap(),
            b"already"
        );
        assert_eq!(fs::read(root.join("ggml-base.bin")).unwrap(), b"flat");
    }

    #[test]
    fn cross_device_failure_rolls_back_and_keeps_the_source() {
        let root = scratch();
        let from = root.join("ggml-base.bin");
        fs::write(&from, b"flat-weights").unwrap();
        let to = root.join("whisper-base").join("ggml-base.bin");
        let copy = |src: &Path, dest: &Path| -> io::Result<u64> {
            fs::write(dest, b"partial")?;
            let _ = src;
            Err(io::Error::other("no space"))
        };
        let outcome = relocate(
            &from,
            &to,
            &|_, _| Err(io::Error::from_raw_os_error(18)),
            &copy,
            &remove_path,
        );
        assert_eq!(outcome, RelocateOutcome::KeptSource);
        assert_eq!(fs::read(&from).unwrap(), b"flat-weights");
        assert!(!to.exists());
        assert!(!to.with_file_name("ggml-base.bin.migrating").exists());
    }

    #[test]
    fn hf_alias_is_recorded_without_renaming_or_touching_git() {
        let root = scratch();
        let folder = root.join("Qwen3-ASR-0.6B-hf");
        fs::create_dir_all(folder.join(".git").join("refs").join("heads")).unwrap();
        fs::write(folder.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            folder.join(".git").join("refs").join("heads").join("main"),
            "7f1569a0abcd\n",
        )
        .unwrap();
        fs::create_dir_all(folder.join(".git").join("objects")).unwrap();
        fs::write(
            folder.join(".git").join("objects").join("pack"),
            vec![9u8; 4000],
        )
        .unwrap();
        fs::write(
            folder.join("config.json"),
            r#"{"model_type":"qwen3_asr","text_config":{"hidden_size":1024}}"#,
        )
        .unwrap();
        fs::write(folder.join("model.safetensors"), b"safetensors-bytes").unwrap();
        prepare_root(&root);
        assert!(folder.join(".git").join("HEAD").is_file());
        assert!(!folder.join(MODEL_META_FILE).exists());
        assert_eq!(folder.file_name().unwrap(), "Qwen3-ASR-0.6B-hf");
        let hit = find_in_root(&qwen_small(), &root).unwrap();
        assert_eq!(hit.path, folder);
        assert!(hit.alias_folder);
        assert!(hit.sglang_omni_direct);
        assert_eq!(
            hit.bytes,
            "safetensors-bytes".len() as u64
                + fs::metadata(folder.join("config.json")).unwrap().len()
        );
        assert!(
            hit.bytes < 4000,
            "git objects must not count, bytes={}",
            hit.bytes
        );
        let layout: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(root.join(LAYOUT_FILE)).unwrap()).unwrap();
        let entry = &layout["entries"][0];
        assert_eq!(entry["id"], "qwen3-asr-0.6b");
        assert_eq!(entry["folder"], "Qwen3-ASR-0.6B-hf");
        assert_eq!(entry["sglang_omni_model_path"], true);
        assert_eq!(entry["commit"], "7f1569a0abcd");
        assert_eq!(entry["note"], SGLANG_OMNI_DIRECT_NOTE);
        assert!(entry["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|name| name != ".git"));
    }

    #[test]
    fn partial_files_are_listed_and_only_removed_on_request() {
        let root = scratch();
        fs::write(root.join("ggml-base.bin.part"), b"old").unwrap();
        fs::create_dir_all(root.join("whisper-base")).unwrap();
        fs::write(root.join("whisper-base").join("ggml-base.bin.part"), b"new").unwrap();
        fs::create_dir_all(root.join("Qwen").join(".git")).unwrap();
        fs::write(root.join("Qwen").join(".git").join("x.part"), b"nope").unwrap();
        prepare_root(&root);
        assert!(root.join("ggml-base.bin.part").is_file());
        let parts = list_partials(std::slice::from_ref(&root));
        assert_eq!(parts.len(), 2, "{parts:?}");
        assert_eq!(clear_partials(std::slice::from_ref(&root)).unwrap(), 2);
        assert!(!root.join("ggml-base.bin.part").exists());
        assert!(root.join("Qwen").join(".git").join("x.part").is_file());
    }
}
