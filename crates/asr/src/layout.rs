//! One subdirectory per model. The directory name is the model name.
//!
//! The client never moves or renames files the user placed. Loose files in the
//! models root are ignored. `.git` is not counted in the size, and `.part`
//! files are never deleted here. `model.json` is optional and is not required
//! to recognize a folder.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::manifest::{is_directory_model, load_manifest, model_dir_name, ModelSpec};

pub const MODEL_META_FILE: &str = "model.json";
/// Shown when a directory can be passed to sglang-omni as `--model`.
pub const SGLANG_OMNI_DIRECT_NOTE: &str =
    "该目录可直接作为 sglang-omni 的 --model 路径（来源：用户实测确认）";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelHit {
    pub path: PathBuf,
    pub folder_name: String,
    pub sglang_omni_direct: bool,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomKind {
    Whisper,
    HuggingFace,
}

impl CustomKind {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Whisper => "Whisper",
            Self::HuggingFace => "Hugging Face",
        }
    }
}

/// A child directory whose name is not in the catalog. Listed, not enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomModel {
    pub folder_name: String,
    pub path: PathBuf,
    pub kind: CustomKind,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialDownload {
    pub path: PathBuf,
    pub bytes: u64,
}

pub fn find_in_root(spec: &ModelSpec, root: &Path) -> Option<ModelHit> {
    if !root.is_dir() {
        return None;
    }
    let name = model_dir_name(spec);
    let dir = root.join(&name);
    if !dir.is_dir() {
        return None;
    }
    if is_directory_model(spec) {
        if crate::sherpa::model_files_ok(spec, &dir) {
            return Some(dir_hit(spec, dir));
        }
        return None;
    }
    let file = dir.join(file_name_of(spec));
    if non_empty_file(&file) {
        return Some(ModelHit {
            bytes: model_bytes(&file),
            path: file,
            folder_name: name,
            sglang_omni_direct: false,
        });
    }
    None
}

pub fn list_custom(roots: &[PathBuf]) -> Vec<CustomModel> {
    let known = known_dir_names();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for root in roots {
        for item in custom_in_root(root, &known) {
            if seen.insert(item.folder_name.clone()) {
                out.push(item);
            }
        }
    }
    out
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

fn known_dir_names() -> BTreeSet<String> {
    let manifest = load_manifest();
    manifest
        .models
        .iter()
        .map(model_dir_name)
        .chain(manifest.retired_dirs)
        .collect()
}

fn custom_in_root(root: &Path, known: &BTreeSet<String>) -> Vec<CustomModel> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || known.contains(&name) {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(kind) = classify(&path) else {
            continue;
        };
        out.push(CustomModel {
            folder_name: name,
            bytes: model_bytes(&path),
            path,
            kind,
        });
    }
    out.sort_by(|a, b| a.folder_name.cmp(&b.folder_name));
    out
}

fn classify(dir: &Path) -> Option<CustomKind> {
    if markers_ok(dir) {
        return Some(CustomKind::HuggingFace);
    }
    if ggml_present(dir) {
        return Some(CustomKind::Whisper);
    }
    None
}

fn ggml_present(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.starts_with("ggml-") && name.ends_with(".bin") && non_empty_file(&entry.path())
    })
}

fn dir_hit(spec: &ModelSpec, path: PathBuf) -> ModelHit {
    let folder_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let bytes = model_bytes(&path);
    ModelHit {
        path,
        folder_name,
        sglang_omni_direct: spec.sglang_omni_direct,
        bytes,
    }
}

fn file_name_of(spec: &ModelSpec) -> String {
    spec.filename
        .clone()
        .unwrap_or_else(|| format!("{}.bin", spec.id))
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

fn dir_is_empty(path: &Path) -> bool {
    fs::read_dir(path)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false)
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
    use crate::manifest::find_model;

    fn scratch() -> PathBuf {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sv-layout-{}-{}", std::process::id(), n));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn whisper_base() -> ModelSpec {
        find_model("whisper-base").unwrap()
    }

    fn qwen_small() -> ModelSpec {
        find_model("qwen3-asr-0.6b-q4").unwrap()
    }

    #[test]
    fn root_ggml_is_ignored_and_left_in_place() {
        let root = scratch();
        fs::write(root.join("ggml-base.bin"), b"loose").unwrap();
        assert!(find_in_root(&whisper_base(), &root).is_none());
        assert_eq!(fs::read(root.join("ggml-base.bin")).unwrap(), b"loose");
        assert!(!root.join(".smartvoice-layout.json").exists());
    }

    #[test]
    fn folder_name_selects_the_catalog_file() {
        let root = scratch();
        let dest = root.join("whisper-base").join("ggml-base.bin");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, b"weights").unwrap();
        fs::write(root.join("ggml-base.bin"), b"loose").unwrap();
        let hit = find_in_root(&whisper_base(), &root).unwrap();
        assert_eq!(hit.path, dest);
        assert_eq!(hit.folder_name, "whisper-base");
        assert_eq!(fs::read(root.join("ggml-base.bin")).unwrap(), b"loose");
        assert!(!hit.sglang_omni_direct);
    }

    #[test]
    fn nemotron_catalog_requires_all_three_graphs_and_tokens() {
        let root = tempfile::tempdir().unwrap();
        let spec = crate::find_model(crate::sherpa::NEMOTRON).unwrap();
        let dir = root.path().join(model_dir_name(&spec));
        fs::create_dir(&dir).unwrap();
        for file in ["tokens.txt", "encoder.int8.onnx", "decoder.int8.onnx"] {
            fs::write(dir.join(file), b"fixture").unwrap();
        }
        assert!(find_in_root(&spec, root.path()).is_none());
        fs::write(dir.join("joiner.int8.onnx"), []).unwrap();
        assert!(find_in_root(&spec, root.path()).is_none());
        fs::write(dir.join("joiner.int8.onnx"), b"fixture").unwrap();
        assert_eq!(find_in_root(&spec, root.path()).unwrap().path, dir);
    }

    #[test]
    fn named_hf_dir_is_usable_without_renaming_or_model_json() {
        let root = scratch();
        let folder = root.join("Qwen3-ASR-0.6B-4bit");
        fs::create_dir_all(folder.join(".git").join("objects")).unwrap();
        fs::write(folder.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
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
        assert!(!folder.join(MODEL_META_FILE).exists());
        let hit = find_in_root(&qwen_small(), &root).unwrap();
        assert_eq!(hit.path, folder);
        assert_eq!(hit.folder_name, "Qwen3-ASR-0.6B-4bit");
        assert!(!hit.sglang_omni_direct);
        assert_eq!(
            hit.bytes,
            "safetensors-bytes".len() as u64
                + fs::metadata(folder.join("config.json")).unwrap().len()
        );
        assert!(hit.bytes < 4000, "git objects must not count");
        assert!(!root.join(".smartvoice-layout.json").exists());
        assert_eq!(folder.file_name().unwrap(), "Qwen3-ASR-0.6B-4bit");
    }

    #[test]
    fn unknown_child_dirs_are_classified_and_root_files_are_not() {
        let root = scratch();
        let ggml = root.join("my-ggml");
        fs::create_dir_all(&ggml).unwrap();
        fs::write(ggml.join("ggml-tiny.bin"), b"tiny").unwrap();
        let hf = root.join("Extra-HF");
        fs::create_dir_all(&hf).unwrap();
        fs::write(hf.join("config.json"), b"{}").unwrap();
        fs::write(hf.join("model.safetensors"), b"w").unwrap();
        fs::create_dir_all(root.join("notes")).unwrap();
        fs::write(root.join("notes").join("README.md"), b"hi").unwrap();
        fs::write(root.join("ggml-base.bin"), b"loose").unwrap();
        let custom = custom_in_root(&root, &known_dir_names());
        assert_eq!(custom.len(), 2);
        assert_eq!(custom[0].folder_name, "Extra-HF");
        assert_eq!(custom[0].kind, CustomKind::HuggingFace);
        assert_eq!(custom[1].folder_name, "my-ggml");
        assert_eq!(custom[1].kind, CustomKind::Whisper);
        assert!(root.join("ggml-base.bin").is_file());
    }

    #[test]
    fn partial_files_are_listed_and_only_removed_on_request() {
        let root = scratch();
        fs::write(root.join("ggml-base.bin.part"), b"old").unwrap();
        fs::create_dir_all(root.join("whisper-base")).unwrap();
        fs::write(root.join("whisper-base").join("ggml-base.bin.part"), b"new").unwrap();
        fs::create_dir_all(root.join("Qwen").join(".git")).unwrap();
        fs::write(root.join("Qwen").join(".git").join("x.part"), b"nope").unwrap();
        let parts = list_partials(std::slice::from_ref(&root));
        assert_eq!(parts.len(), 2);
        assert_eq!(clear_partials(std::slice::from_ref(&root)).unwrap(), 2);
        assert!(!root.join("ggml-base.bin.part").exists());
        assert!(root.join("Qwen").join(".git").join("x.part").is_file());
    }
}
