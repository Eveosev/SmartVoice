//! Models-page catalog, downloads, and remote endpoints.
//!
//! Secrets stay in the keychain. Views only carry [`secret_hint`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smartvoice_asr::{
    catalog_specs, check_existing, clear_partial_downloads, describe_model, display_name_of,
    file_present, find_model, list_custom_models, list_partial_downloads, model_service,
    pull_model, remove_installed, AsrError, CustomKind, DownloadTick, ModelSearch, ModelSpec,
    PartialDownload, SGLANG_OMNI_DIRECT_NOTE,
};
use smartvoice_backend::{
    endpoint_account, located_omni_model, secret_hint, BackendKind, BackendState, OmniPhase,
    OmniStart, Role, ASR_KEY_ACCOUNT, LLM_KEY_ACCOUNT,
};
use smartvoice_storage::{AppSettings, StoredEndpoint};

use crate::{CoreError, Engine};

#[derive(Debug, Clone, serde::Serialize)]
pub struct DownloadSnap {
    pub id: String,
    pub bytes: u64,
    pub total: Option<u64>,
    pub bps: u64,
    pub state: String,
    pub error: Option<String>,
}

#[derive(Clone)]
pub(crate) struct DownloadJob {
    pub snap: DownloadSnap,
    pub pause: Arc<AtomicBool>,
}

#[derive(Clone)]
pub(crate) struct EndpointHealth {
    pub latency_ms: Option<u64>,
    pub checked_at: i64,
    pub error: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ModelIndexEntry {
    pub model_id: String,
    pub display_name: String,
    pub upstream_languages: String,
    pub quality_evidence: String,
    pub quality_source: String,
    pub model_url: String,
    pub size_mb: f64,
    pub size_basis: String,
}

pub fn model_index() -> &'static BTreeMap<String, ModelIndexEntry> {
    static INDEX: std::sync::OnceLock<BTreeMap<String, ModelIndexEntry>> =
        std::sync::OnceLock::new();
    INDEX.get_or_init(|| {
        csv::Reader::from_reader(include_bytes!("../../../models/index.csv").as_slice())
            .deserialize::<ModelIndexEntry>()
            .map(|row| {
                let entry = row.expect("invalid bundled models/index.csv");
                (entry.model_id.clone(), entry)
            })
            .collect()
    })
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CatalogModel {
    pub info: Option<&'static ModelIndexEntry>,
    pub acquisition: &'static str,
    pub id: String,
    pub service: String,
    pub display_name: String,
    pub variant: String,
    pub size_bytes: Option<u64>,
    pub min_mem_gb: Option<f32>,
    pub lang_label: String,
    pub context_tokens: Option<u32>,
    pub capabilities: Vec<String>,
    pub planned: bool,
    pub family: String,
    pub engine: String,
    pub is_default: bool,
    pub is_fallback: bool,
    pub present: bool,
    pub verified: bool,
    pub running: bool,
    pub download_state: Option<String>,
    pub download_bytes: u64,
    pub download_total: Option<u64>,
    pub download_bps: u64,
    pub download_error: Option<String>,
    /// Installed file or directory. Empty when the model is not on disk.
    pub located_path: String,
    /// Folder name when the weights live in a directory. Empty for a flat file.
    pub folder_name: String,
    /// Empty, or the note that this directory is a sglang-omni `--model` path.
    pub direct_note: String,
    /// A child directory that is not in the catalog. Listed only.
    pub custom: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct EndpointView {
    pub id: String,
    pub service: String,
    pub kind: String,
    pub name: String,
    pub base_url: String,
    pub auth: String,
    pub remote_model: String,
    pub primary: bool,
    pub secret_set: bool,
    pub secret_hint: Option<String>,
    pub latency_ms: Option<u64>,
    pub last_check_at: Option<i64>,
    pub last_error: Option<String>,
    pub last_check_text: Option<String>,
    /// False when the keychain has not been read yet. The page must not block on it.
    pub secret_known: bool,
}

#[derive(Clone)]
pub struct CatalogQuery {
    pub search: ModelSearch,
    pub snaps: BTreeMap<String, DownloadSnap>,
    pub asr_model: String,
    pub llm_model: String,
    pub fallback_model: String,
    pub asr_enabled: bool,
    pub llm_enabled: bool,
    pub asr_local: bool,
    pub asr_hot: bool,
    pub llm_hot: bool,
    pub verified: BTreeSet<String>,
    pub omni_model: String,
    pub omni_enabled: bool,
    /// `stopped` / `starting` / `ready` / `failed`.
    pub omni_phase: String,
}

#[derive(Clone)]
pub struct EndpointProbe {
    pub id: String,
    pub llm: bool,
    pub kind: BackendKind,
    pub base_url: String,
    pub secret: Option<String>,
    pub remote_model: String,
    pub allow_cloud: bool,
}

/// Catalog built from the settings snapshot. Hot flags stay false: this is
/// the warmup fallback, when the engine mutex is busy.
pub fn catalog_query_offline(
    settings: &AppSettings,
    platform_dir: &std::path::Path,
) -> CatalogQuery {
    let mut search = ModelSearch::from_env(settings.models_dir.as_deref());
    if search.env_dir.is_none() {
        search.platform_dir = platform_dir.to_path_buf();
    }
    CatalogQuery {
        search,
        snaps: BTreeMap::new(),
        asr_model: settings.model_id.clone(),
        llm_model: settings.llm_model.clone(),
        fallback_model: settings.fallback_model.clone(),
        asr_enabled: settings.asr_enabled,
        llm_enabled: settings.llm_enabled,
        asr_local: matches!(
            settings.asr_backend.as_str(),
            "whisper_inproc" | "sherpa_onnx"
        ),
        asr_hot: false,
        llm_hot: false,
        verified: BTreeSet::new(),
        omni_model: settings.local_omni_model.clone(),
        omni_enabled: settings.local_omni_enabled,
        omni_phase: "stopped".into(),
    }
}

impl Engine {
    pub fn host_info(&self) -> smartvoice_backend::HostInfo {
        smartvoice_backend::host_info(&self.model_search().download_dir())
    }

    pub fn model_catalog(&self) -> Vec<CatalogModel> {
        build_catalog(self.catalog_query())
    }

    pub fn catalog_query(&self) -> CatalogQuery {
        let rows = self.backends.statuses(None);
        let hot = |role: Role| {
            rows.iter().any(|row| {
                row.role == role && matches!(row.state, BackendState::Ready | BackendState::Loading)
            })
        };
        CatalogQuery {
            search: self.model_search(),
            snaps: self.download_snaps(),
            asr_model: self.settings.model_id.clone(),
            llm_model: self.settings.llm_model.clone(),
            fallback_model: self.settings.fallback_model.clone(),
            asr_enabled: self.settings.asr_enabled,
            llm_enabled: self.settings.llm_enabled,
            asr_local: matches!(
                self.settings.asr_backend.as_str(),
                "whisper_inproc" | "sherpa_onnx"
            ),
            asr_hot: hot(Role::Asr),
            llm_hot: hot(Role::Llm),
            verified: self
                .verified_ids
                .lock()
                .map(|guard| guard.clone())
                .unwrap_or_default(),
            omni_model: self.settings.local_omni_model.clone(),
            omni_enabled: self.settings.local_omni_enabled,
            omni_phase: self.backends.omni_snapshot().phase.as_str().into(),
        }
    }

    pub fn omni_status(&self) -> smartvoice_backend::OmniSnapshot {
        self.backends.omni_snapshot()
    }

    pub(crate) fn launch_omni(&self, id: &str) -> Result<(), CoreError> {
        let (model_dir, model_name) = match located_omni_model(id, &self.model_search()) {
            Ok(found) => found,
            Err(message) => {
                self.backends.fail_omni(id, &message);
                return Err(CoreError::Message(message));
            }
        };
        self.backends
            .start_omni(OmniStart {
                model_id: id.to_string(),
                model_dir,
                model_name,
                binary: None,
                warmup: self.settings.asr_warmup,
            })
            .map_err(|err| CoreError::Message(err.to_string()))
    }

    pub fn list_endpoints(&self, service: Option<&str>) -> Vec<EndpointView> {
        self.settings
            .endpoints
            .iter()
            .filter(|ep| service.map(|name| ep.service == name).unwrap_or(true))
            .map(|ep| self.endpoint_view(ep))
            .collect()
    }

    pub fn upsert_endpoint(
        &mut self,
        mut endpoint: StoredEndpoint,
    ) -> Result<EndpointView, CoreError> {
        normalize_endpoint(&mut endpoint)?;
        let mut next = self.settings.clone();
        if endpoint.primary {
            for other in &mut next.endpoints {
                if other.service == endpoint.service && other.id != endpoint.id {
                    other.primary = false;
                }
            }
        }
        if let Some(slot) = next.endpoints.iter_mut().find(|row| row.id == endpoint.id) {
            *slot = endpoint.clone();
        } else {
            next.endpoints.push(endpoint.clone());
        }
        self.apply_primary_fields(&mut next, &endpoint);
        self.save_settings(next)?;
        Ok(self.endpoint_view(&endpoint))
    }

    pub fn delete_endpoint(&mut self, id: &str) -> Result<(), CoreError> {
        if !self.settings.endpoints.iter().any(|ep| ep.id == id) {
            return Err(CoreError::NotFound(id.to_string()));
        }
        let mut next = self.settings.clone();
        let endpoint = next
            .endpoints
            .iter()
            .find(|ep| ep.id == id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(id.to_string()))?;
        next.endpoints.retain(|ep| ep.id != id);
        if endpoint.primary
            && endpoint.service == "asr"
            && next.asr_endpoint == endpoint.base_url
            && next.asr_backend != "whisper_inproc"
        {
            next.asr_backend = "whisper_inproc".into();
        }
        self.save_settings(next)?;
        let account = endpoint_account(id);
        let _ = self.secrets.delete(&account);
        self.remember_secret(&account, None);
        if let Ok(mut health) = self.endpoint_health.lock() {
            health.remove(id);
        }
        Ok(())
    }

    pub fn set_endpoint_secret(
        &mut self,
        id: &str,
        secret: &str,
    ) -> Result<EndpointView, CoreError> {
        let endpoint = self
            .settings
            .endpoints
            .iter()
            .find(|ep| ep.id == id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(id.to_string()))?;
        let account = endpoint_account(id);
        let result = if secret.is_empty() {
            self.secrets.delete(&account)
        } else {
            self.secrets.set(&account, secret)
        };
        result.map_err(CoreError::Message)?;
        self.remember_secret(
            &account,
            if secret.is_empty() {
                None
            } else {
                Some(secret.to_string())
            },
        );
        let mut next = self.settings.clone();
        self.apply_primary_fields(&mut next, &endpoint);
        self.save_settings(next)?;
        let stored = self
            .settings
            .endpoints
            .iter()
            .find(|ep| ep.id == id)
            .cloned()
            .unwrap_or(endpoint);
        Ok(self.endpoint_view(&stored))
    }

    /// Accounts the page has not read yet, and primary endpoints whose health is stale.
    /// Neither the keychain nor the network is touched here.
    pub fn endpoint_followup(&self) -> (Vec<String>, Vec<String>) {
        let mut accounts = Vec::new();
        let mut seen = BTreeSet::new();
        let mut push = |account: String| {
            if seen.insert(account.clone()) && self.peek_secret(&account).is_none() {
                accounts.push(account);
            }
        };
        for endpoint in &self.settings.endpoints {
            push(endpoint_account(&endpoint.id));
            if endpoint.service == "llm" {
                push(LLM_KEY_ACCOUNT.to_string());
            } else {
                push(ASR_KEY_ACCOUNT.to_string());
            }
        }
        let probes = self
            .settings
            .endpoints
            .iter()
            .filter(|endpoint| endpoint.primary && !self.health_is_fresh(&endpoint.id))
            .map(|endpoint| endpoint.id.clone())
            .collect();
        (accounts, probes)
    }

    pub fn probe_job(&self, id: &str) -> Result<EndpointProbe, CoreError> {
        let endpoint = self
            .settings
            .endpoints
            .iter()
            .find(|ep| ep.id == id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(id.to_string()))?;
        let secret = self.endpoint_secret(&endpoint);
        Ok(EndpointProbe {
            id: endpoint.id,
            llm: endpoint.service == "llm",
            kind: if endpoint.kind == "cloud" {
                BackendKind::CloudOpenai
            } else {
                BackendKind::LanServer
            },
            base_url: endpoint.base_url,
            secret,
            remote_model: endpoint.remote_model,
            allow_cloud: endpoint.kind != "cloud" || self.settings.allow_cloud_audio_upload,
        })
    }

    pub fn store_probe(
        &self,
        id: &str,
        report: &smartvoice_backend::TestReport,
    ) -> Result<EndpointView, CoreError> {
        let endpoint = self
            .settings
            .endpoints
            .iter()
            .find(|ep| ep.id == id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(id.to_string()))?;
        let error = if report.ok {
            None
        } else {
            Some(
                report
                    .error
                    .as_ref()
                    .map(|info| info.message_zh.clone())
                    .unwrap_or_else(|| "连接失败".into()),
            )
        };
        if let Ok(mut health) = self.endpoint_health.lock() {
            health.insert(
                id.to_string(),
                EndpointHealth {
                    latency_ms: if report.ok { Some(report.rtt_ms) } else { None },
                    checked_at: now_secs(),
                    error,
                    text: format!("{} {}", local_hm(), if report.ok { "正常" } else { "失败" }),
                },
            );
        }
        Ok(self.endpoint_view(&endpoint))
    }

    pub fn test_endpoint(&self, id: &str) -> Result<EndpointView, CoreError> {
        let job = self.probe_job(id)?;
        let report = smartvoice_backend::BackendManager::probe_saved(
            job.llm,
            job.kind,
            &job.base_url,
            job.secret.as_deref(),
            &job.remote_model,
            job.allow_cloud,
            Duration::from_secs(2),
        );
        self.store_probe(id, &report)
    }

    pub fn start_model(&mut self, id: &str) -> Result<(), CoreError> {
        let spec = require_spec(id)?;
        let service = require_service(&spec)?;
        reject_planned(&spec, service)?;
        match service {
            "asr" if is_omni_asr(&spec) => {
                let mut next = self.settings.clone();
                let already = next.local_omni_enabled;
                next.local_omni_enabled = true;
                next.local_omni_model = id.to_string();
                next.asr_backend = "mlx_sidecar".into();
                next.asr_enabled = true;
                self.save_settings(next)?;
                let phase = self.backends.omni_snapshot().phase;
                if already || phase == OmniPhase::Stopped {
                    self.launch_omni(id)?;
                } else if phase == OmniPhase::Failed {
                    return Err(CoreError::Message(self.backends.omni_snapshot().message_zh));
                }
            }
            "asr" => {
                let backend = local_file_backend(&spec)?;
                self.require_present(id)?;
                let mut next = self.settings.clone();
                next.model_id = id.to_string();
                next.local_omni_enabled = false;
                next.asr_backend = backend.into();
                next.asr_enabled = true;
                self.save_settings(next)?;
                self.backend_prepare(Role::Asr)?;
            }
            "llm" => {
                require_ollama(&spec)?;
                let mut next = self.settings.clone();
                next.llm_model = spec.id.clone();
                next.llm_enabled = true;
                next.llm_backend = "ollama".into();
                self.save_settings(next)?;
                self.backend_prepare(Role::Llm)?;
            }
            _ => return Err(CoreError::Message("这个服务还不能启动".into())),
        }
        Ok(())
    }

    pub fn stop_model(&mut self, id: &str) -> Result<(), CoreError> {
        let spec = require_spec(id)?;
        let service = require_service(&spec)?;
        reject_planned(&spec, service)?;
        match service {
            "asr" if is_omni_asr(&spec) => {
                if self.settings.local_omni_model != id || !self.omni_is_active() {
                    return Err(CoreError::Message("这个模型没有在运行".into()));
                }
                self.backends.stop_omni();
                let mut next = self.settings.clone();
                next.local_omni_enabled = false;
                if next.asr_backend == "mlx_sidecar" {
                    next.asr_backend = "whisper_inproc".into();
                }
                self.save_settings(next)?;
            }
            "asr" if self.settings.model_id == id => self.backend_unload(Role::Asr)?,
            "llm" if self.settings.llm_model == id => self.backend_unload(Role::Llm)?,
            _ => return Err(CoreError::Message("这个模型没有在运行".into())),
        }
        Ok(())
    }

    pub fn reload_model(&mut self, id: &str) -> Result<(), CoreError> {
        let spec = require_spec(id)?;
        let service = require_service(&spec)?;
        reject_planned(&spec, service)?;
        match service {
            "asr" if is_omni_asr(&spec) => {
                self.backends.stop_omni();
                let mut next = self.settings.clone();
                let already = next.local_omni_enabled && next.asr_backend == "mlx_sidecar";
                next.local_omni_enabled = true;
                next.local_omni_model = id.to_string();
                next.asr_backend = "mlx_sidecar".into();
                next.asr_enabled = true;
                self.save_settings(next)?;
                let phase = self.backends.omni_snapshot().phase;
                if already || phase == OmniPhase::Stopped {
                    self.launch_omni(id)?;
                } else if phase == OmniPhase::Failed {
                    return Err(CoreError::Message(self.backends.omni_snapshot().message_zh));
                }
            }
            "asr" => {
                let backend = local_file_backend(&spec)?;
                self.require_present(id)?;
                let mut next = self.settings.clone();
                next.model_id = id.to_string();
                next.local_omni_enabled = false;
                next.asr_backend = backend.into();
                self.save_settings(next)?;
                let _ = self.backend_unload(Role::Asr);
                self.backend_prepare(Role::Asr)?;
            }
            "llm" => {
                require_ollama(&spec)?;
                let mut next = self.settings.clone();
                next.llm_model = spec.id.clone();
                next.llm_enabled = true;
                next.llm_backend = "ollama".into();
                self.save_settings(next)?;
                let _ = self.backend_unload(Role::Llm);
                self.backend_prepare(Role::Llm)?;
            }
            _ => return Err(CoreError::Message("这个服务还不能重新加载".into())),
        }
        Ok(())
    }

    pub fn set_default_model(&mut self, service: &str, id: &str) -> Result<(), CoreError> {
        let spec = require_spec(id)?;
        let actual = require_service(&spec)?;
        if actual != service {
            return Err(CoreError::Message("模型不属于这个服务".into()));
        }
        if spec.planned {
            return Err(CoreError::Message("规划中的模型不能设为默认".into()));
        }
        let mut next = self.settings.clone();
        match service {
            "asr" if is_omni_asr(&spec) => next.local_omni_model = id.to_string(),
            "asr" => {
                let backend = local_file_backend(&spec)?;
                next.model_id = id.to_string();
                if matches!(
                    next.asr_backend.as_str(),
                    "whisper_inproc" | "sherpa_onnx" | "mlx_sidecar"
                ) {
                    next.local_omni_enabled = false;
                    next.asr_backend = backend.into();
                }
            }
            "llm" => next.llm_model = id.to_string(),
            "tts" => return Err(CoreError::Message("TTS 还在规划中".into())),
            _ => return Err(CoreError::Message("未知服务".into())),
        }
        self.save_settings(next)
    }

    fn model_is_running(&self, spec: &ModelSpec) -> bool {
        let Some(service) = model_service(spec) else {
            return false;
        };
        if spec.planned {
            return false;
        }
        let rows = self.backends.statuses(None);
        let hot = |role: Role| {
            rows.iter().any(|row| {
                row.role == role && matches!(row.state, BackendState::Ready | BackendState::Loading)
            })
        };
        match service {
            "asr" if is_omni_asr(spec) => {
                self.omni_is_active() && self.settings.local_omni_model == spec.id
            }
            "asr" => {
                self.settings.asr_enabled
                    && self.settings.model_id == spec.id
                    && matches!(
                        self.settings.asr_backend.as_str(),
                        "whisper_inproc" | "sherpa_onnx"
                    )
                    && hot(Role::Asr)
            }
            "llm" => {
                self.settings.llm_enabled && self.settings.llm_model == spec.id && hot(Role::Llm)
            }
            _ => false,
        }
    }

    pub fn note_verified(&self, id: &str, ok: bool) {
        if let Ok(mut verified) = self.verified_ids.lock() {
            if ok {
                verified.insert(id.to_string());
            } else {
                verified.remove(id);
            }
        }
    }

    /// Locate the file without hashing. The caller hashes outside the engine lock.
    pub fn verify_target(&self, id: &str) -> Result<VerifyTarget, CoreError> {
        let spec = require_spec(id)?;
        let search = self.model_search();
        let Some((path, source)) = file_present(&spec, &search) else {
            self.note_verified(id, false);
            return Err(CoreError::Message("模型文件不在本机".into()));
        };
        Ok(VerifyTarget {
            id: id.to_string(),
            path,
            spec,
            source,
        })
    }

    pub fn mark_verified(&self, id: &str) {
        self.note_verified(id, true);
    }

    pub fn delete_model_file(&mut self, id: &str) -> Result<(), CoreError> {
        let spec = require_spec(id)?;
        if self.model_is_running(&spec) {
            return Err(CoreError::Message("请先停止这个模型".into()));
        }
        let search = self.model_search();
        if let Some((path, _)) = file_present(&spec, &search) {
            remove_installed(&path).map_err(CoreError::Message)?;
            let part = partial_path(&path);
            if part.is_file() {
                let _ = std::fs::remove_file(part);
            }
        }
        if let Ok(mut verified) = self.verified_ids.lock() {
            verified.remove(id);
        }
        Ok(())
    }

    pub fn verify_model(&self, id: &str) -> Result<smartvoice_asr::ModelStatus, CoreError> {
        let target = self.verify_target(id)?;
        let hashed = check_existing(&target.path, &target.spec);
        self.note_verified(id, hashed.is_ok());
        hashed.map_err(CoreError::from)?;
        Ok(status_from_target(target))
    }

    pub fn spawn_download(
        &self,
        id: &str,
        on_event: impl Fn(DownloadSnap) + Send + Sync + 'static,
    ) -> Result<(), CoreError> {
        let spec = require_spec(id)?;
        let service = require_service(&spec)?;
        reject_planned(&spec, service)?;
        if spec.url.as_deref().map(str::trim).unwrap_or("").is_empty() {
            return Err(CoreError::Message("这个模型还没有下载地址".into()));
        }
        let pause = Arc::new(AtomicBool::new(false));
        let snap = DownloadSnap {
            id: id.to_string(),
            bytes: 0,
            total: spec.size_bytes,
            bps: 0,
            state: "running".into(),
            error: None,
        };
        {
            let mut jobs = self
                .downloads
                .lock()
                .map_err(|err| CoreError::Message(err.to_string()))?;
            jobs.insert(
                id.to_string(),
                DownloadJob {
                    snap: snap.clone(),
                    pause: Arc::clone(&pause),
                },
            );
        }
        let search = self.model_search();
        let downloads = Arc::clone(&self.downloads);
        let model_id = id.to_string();
        let on_event = Arc::new(on_event);
        let first = on_event.clone();
        first(snap);
        std::thread::Builder::new()
            .name("smartvoice-model-download".into())
            .spawn(move || {
                run_download(model_id, search, pause, downloads, on_event);
            })
            .map_err(|err| CoreError::Message(err.to_string()))?;
        Ok(())
    }

    pub fn pause_download(&self, id: &str) -> Result<(), CoreError> {
        let jobs = self
            .downloads
            .lock()
            .map_err(|err| CoreError::Message(err.to_string()))?;
        let Some(job) = jobs.get(id) else {
            return Err(CoreError::Message("没有正在进行的下载".into()));
        };
        if job.snap.state != "running" {
            return Err(CoreError::Message("没有正在进行的下载".into()));
        }
        job.pause.store(true, Ordering::Relaxed);
        Ok(())
    }

    pub fn partial_downloads(&self) -> Vec<PartialDownload> {
        list_partial_downloads(&self.model_search())
    }

    pub fn clear_partial_downloads(&self) -> Result<usize, CoreError> {
        Ok(clear_partial_downloads(&self.model_search())?)
    }

    fn require_present(&self, id: &str) -> Result<(), CoreError> {
        let spec = require_spec(id)?;
        if file_present(&spec, &self.model_search()).is_some() && runtime_present(&spec) {
            Ok(())
        } else {
            Err(CoreError::Message("请先下载这个模型".into()))
        }
    }

    fn endpoint_secret(&self, endpoint: &StoredEndpoint) -> Option<String> {
        let account = endpoint_account(&endpoint.id);
        if let Some(value) = self.load_secret(&account) {
            return Some(value);
        }
        let role = if endpoint.service == "llm" {
            LLM_KEY_ACCOUNT
        } else {
            ASR_KEY_ACCOUNT
        };
        let matches = if endpoint.service == "llm" {
            endpoint.base_url == self.settings.llm_base_url
        } else {
            endpoint.base_url == self.settings.asr_endpoint
        };
        if !matches {
            return None;
        }
        self.load_secret(role)
    }

    /// `(known, secret)`. Unknown means the keychain has not been consulted yet.
    fn peek_endpoint_secret(&self, endpoint: &StoredEndpoint) -> (bool, Option<String>) {
        let account = endpoint_account(&endpoint.id);
        if let Some(value) = self.peek_secret(&account) {
            if value.is_some() {
                return (true, value);
            }
        } else {
            return (false, None);
        }
        let role = if endpoint.service == "llm" {
            LLM_KEY_ACCOUNT
        } else {
            ASR_KEY_ACCOUNT
        };
        let matches = if endpoint.service == "llm" {
            endpoint.base_url == self.settings.llm_base_url
        } else {
            endpoint.base_url == self.settings.asr_endpoint
        };
        if !matches {
            return (true, None);
        }
        match self.peek_secret(role) {
            Some(value) => (true, value),
            None => (false, None),
        }
    }

    fn health_is_fresh(&self, id: &str) -> bool {
        self.endpoint_health
            .lock()
            .ok()
            .and_then(|guard| {
                guard
                    .get(id)
                    .map(|row| now_secs().saturating_sub(row.checked_at) < 30)
            })
            .unwrap_or(false)
    }

    fn endpoint_view(&self, endpoint: &StoredEndpoint) -> EndpointView {
        let (secret_known, secret) = self.peek_endpoint_secret(endpoint);
        let health = self
            .endpoint_health
            .lock()
            .ok()
            .and_then(|guard| guard.get(&endpoint.id).cloned());
        EndpointView {
            id: endpoint.id.clone(),
            service: endpoint.service.clone(),
            kind: endpoint.kind.clone(),
            name: endpoint.name.clone(),
            base_url: endpoint.base_url.clone(),
            auth: endpoint.auth.clone(),
            remote_model: endpoint.remote_model.clone(),
            primary: endpoint.primary,
            secret_set: secret.is_some(),
            secret_hint: secret.as_deref().map(secret_hint),
            secret_known,
            latency_ms: health.as_ref().and_then(|row| row.latency_ms),
            last_check_at: health.as_ref().map(|row| row.checked_at),
            last_error: health.as_ref().and_then(|row| row.error.clone()),
            last_check_text: health.as_ref().map(|row| row.text.clone()),
        }
    }

    fn apply_primary_fields(
        &self,
        settings: &mut smartvoice_storage::AppSettings,
        endpoint: &StoredEndpoint,
    ) {
        if !endpoint.primary {
            return;
        }
        let has_secret = self.endpoint_secret(endpoint).is_some();
        if endpoint.service == "asr" {
            settings.asr_endpoint = endpoint.base_url.clone();
            settings.asr_remote_model = endpoint.remote_model.clone();
            if has_secret && endpoint.kind == "lan" {
                settings.asr_backend = "lan_server".into();
            } else if has_secret && endpoint.kind == "cloud" && settings.allow_cloud_audio_upload {
                settings.asr_backend = "cloud_openai".into();
            }
            if let Some(secret) = self.endpoint_secret(endpoint) {
                let _ = self.secrets.set(ASR_KEY_ACCOUNT, &secret);
            }
        } else if endpoint.service == "llm" {
            settings.llm_base_url = endpoint.base_url.clone();
            settings.llm_model = endpoint.remote_model.clone();
            settings.llm_enabled = true;
            settings.llm_backend = if endpoint.kind == "cloud" {
                "cloud_openai".into()
            } else {
                "lan_server".into()
            };
            if let Some(secret) = self.endpoint_secret(endpoint) {
                let _ = self.secrets.set(LLM_KEY_ACCOUNT, &secret);
            }
        }
    }

    fn download_snaps(&self) -> BTreeMap<String, DownloadSnap> {
        self.downloads
            .lock()
            .map(|guard| {
                guard
                    .iter()
                    .map(|(id, job)| (id.clone(), job.snap.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[derive(Clone)]
pub struct VerifyTarget {
    pub id: String,
    pub path: std::path::PathBuf,
    pub spec: ModelSpec,
    pub source: smartvoice_asr::ModelSource,
}

fn status_from_target(target: VerifyTarget) -> smartvoice_asr::ModelStatus {
    let filename = target
        .spec
        .filename
        .clone()
        .unwrap_or_else(|| format!("{}.bin", target.id));
    smartvoice_asr::ModelStatus {
        id: target.id,
        path: target.path,
        present: true,
        verified: true,
        filename,
        source: target.source,
    }
}

pub fn build_catalog(query: CatalogQuery) -> Vec<CatalogModel> {
    let mut rows: Vec<CatalogModel> = catalog_specs()
        .into_iter()
        .filter_map(|spec| {
            let service = model_service(&spec)?.to_string();
            Some(catalog_row(spec, service, &query))
        })
        .collect();
    rows.extend(custom_rows(&query));
    rows
}

fn runtime_present(spec: &ModelSpec) -> bool {
    spec.engine.as_deref() != Some("sherpa-onnx")
        || smartvoice_asr::sherpa::runtime_library().is_ok_and(|p| p.is_file())
}

fn catalog_row(spec: ModelSpec, service: String, query: &CatalogQuery) -> CatalogModel {
    let described = describe_model(&spec, &query.search);
    let present = described.is_some() && runtime_present(&spec);
    let (located_path, folder_name, direct_note, disk_bytes) = match described {
        Some((hit, _)) => {
            let note = if hit.sglang_omni_direct {
                SGLANG_OMNI_DIRECT_NOTE.to_string()
            } else {
                String::new()
            };
            (
                hit.path.display().to_string(),
                hit.folder_name,
                note,
                Some(hit.bytes),
            )
        }
        None => (String::new(), String::new(), String::new(), None),
    };
    let verified = present && query.verified.contains(&spec.id);
    let snap = query.snaps.get(&spec.id);
    let lang = spec
        .lang_label
        .clone()
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| {
            spec.context_tokens
                .map(|tokens| format!("{}K 上下文", tokens / 1024))
                .unwrap_or_default()
        });
    let engine = spec
        .engine
        .clone()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| spec.family.clone());
    let display_name = display_name_of(&spec);
    let omni_asr = service == "asr" && spec.engine.as_deref() == Some("sglang-omni");
    let running = !spec.planned
        && match service.as_str() {
            "asr" if omni_asr => {
                query.omni_enabled
                    && query.omni_model == spec.id
                    && matches!(query.omni_phase.as_str(), "starting" | "ready")
            }
            "asr" => {
                query.asr_enabled && query.asr_model == spec.id && query.asr_local && query.asr_hot
            }
            "llm" => query.llm_enabled && query.llm_model == spec.id && query.llm_hot,
            _ => false,
        };
    let is_default = if omni_asr {
        query.omni_enabled && query.omni_model == spec.id
    } else {
        (service == "asr" && !query.omni_enabled && query.asr_local && query.asr_model == spec.id)
            || (service == "llm" && query.llm_model == spec.id)
    };
    let is_fallback = service == "asr" && query.fallback_model == spec.id;
    CatalogModel {
        info: model_index().get(&spec.id),
        acquisition: if spec.download_page.is_some() {
            "publisher"
        } else if spec.url.as_deref().is_some_and(|url| !url.is_empty()) {
            "download"
        } else {
            "unavailable"
        },
        running,
        is_default,
        is_fallback,
        id: spec.id,
        display_name,
        variant: spec.variant.unwrap_or_default(),
        size_bytes: disk_bytes.filter(|bytes| *bytes > 0).or(spec.size_bytes),
        min_mem_gb: spec.min_mem_gb,
        lang_label: lang,
        context_tokens: spec.context_tokens,
        capabilities: spec.capabilities,
        planned: spec.planned,
        family: spec.family,
        engine,
        service,
        present,
        verified,
        download_state: snap.map(|row| row.state.clone()),
        download_bytes: snap.map(|row| row.bytes).unwrap_or(0),
        download_total: snap.and_then(|row| row.total),
        download_bps: snap.map(|row| row.bps).unwrap_or(0),
        download_error: snap.and_then(|row| row.error.clone()),
        located_path,
        folder_name,
        direct_note,
        custom: false,
    }
}

fn custom_rows(query: &CatalogQuery) -> Vec<CatalogModel> {
    list_custom_models(&query.search)
        .into_iter()
        .map(|item| {
            let kind = match item.kind {
                CustomKind::Whisper => "Whisper",
                CustomKind::HuggingFace => "Hugging Face",
            };
            CatalogModel {
                info: None,
                acquisition: "unavailable",
                id: format!("local:{}", item.folder_name),
                service: "asr".into(),
                display_name: item.folder_name.clone(),
                variant: "本地".into(),
                size_bytes: Some(item.bytes).filter(|bytes| *bytes > 0),
                min_mem_gb: None,
                lang_label: format!("本地自定义模型 · {kind}"),
                context_tokens: None,
                capabilities: Vec::new(),
                planned: false,
                family: kind.to_string(),
                engine: match item.kind {
                    CustomKind::Whisper => "whisper.cpp".into(),
                    CustomKind::HuggingFace => "huggingface".into(),
                },
                is_default: false,
                is_fallback: false,
                present: true,
                verified: false,
                running: false,
                download_state: None,
                download_bytes: 0,
                download_total: None,
                download_bps: 0,
                download_error: None,
                located_path: item.path.display().to_string(),
                folder_name: item.folder_name,
                direct_note: String::new(),
                custom: true,
            }
        })
        .collect()
}

fn partial_path(path: &std::path::Path) -> std::path::PathBuf {
    let name = path
        .file_name()
        .map(|item| format!("{}.part", item.to_string_lossy()))
        .unwrap_or_else(|| "model.bin.part".into());
    path.with_file_name(name)
}

fn require_spec(id: &str) -> Result<ModelSpec, CoreError> {
    find_model(id).ok_or_else(|| CoreError::NotFound(id.to_string()))
}

fn require_service(spec: &ModelSpec) -> Result<&'static str, CoreError> {
    model_service(spec).ok_or_else(|| CoreError::Message("这个模型没有对应的服务".into()))
}

fn reject_planned(spec: &ModelSpec, service: &str) -> Result<(), CoreError> {
    if spec.planned || service == "tts" {
        Err(CoreError::Message("TTS 还在规划中，暂时不能操作".into()))
    } else {
        Ok(())
    }
}

fn is_omni_asr(spec: &ModelSpec) -> bool {
    model_service(spec) == Some("asr") && spec.engine.as_deref() == Some("sglang-omni")
}

impl Engine {
    fn omni_is_active(&self) -> bool {
        self.settings.local_omni_enabled
            && matches!(
                self.backends.omni_snapshot().phase,
                OmniPhase::Starting | OmniPhase::Ready
            )
    }
}

pub(crate) fn local_file_backend(spec: &ModelSpec) -> Result<&'static str, CoreError> {
    if spec.engine.as_deref() == Some("sherpa-onnx") {
        Ok("sherpa_onnx")
    } else if spec.family == "whisper.cpp" {
        Ok("whisper_inproc")
    } else {
        Err(CoreError::Message(
            "sglang-omni 运行时还没有随应用分发，这个模型暂时不能在本机启动".into(),
        ))
    }
}

fn require_ollama(spec: &ModelSpec) -> Result<(), CoreError> {
    if spec.engine.as_deref() == Some("ollama") {
        Ok(())
    } else {
        Err(CoreError::Message(
            "本机 MLX 润色运行时还没有随应用分发".into(),
        ))
    }
}

fn normalize_endpoint(endpoint: &mut StoredEndpoint) -> Result<(), CoreError> {
    endpoint.service = endpoint.service.trim().to_ascii_lowercase();
    endpoint.kind = endpoint.kind.trim().to_ascii_lowercase();
    endpoint.name = endpoint.name.trim().to_string();
    endpoint.base_url = endpoint.base_url.trim().trim_end_matches('/').to_string();
    endpoint.remote_model = endpoint.remote_model.trim().to_string();
    endpoint.auth = match endpoint.auth.trim() {
        "api_key" => "api_key".into(),
        "none" => "none".into(),
        _ => "lan_token".into(),
    };
    if endpoint.id.trim().is_empty() {
        endpoint.id = uuid::Uuid::new_v4().to_string();
    }
    if endpoint.service != "asr" && endpoint.service != "llm" {
        return Err(CoreError::Message("端点只能属于 ASR 或 LLM".into()));
    }
    if endpoint.kind != "lan" && endpoint.kind != "cloud" {
        return Err(CoreError::Message("端点类型需要是局域网或云端".into()));
    }
    if endpoint.name.is_empty() {
        return Err(CoreError::Message("请填写端点名称".into()));
    }
    if !(endpoint.base_url.starts_with("http://") || endpoint.base_url.starts_with("https://")) {
        return Err(CoreError::Message(
            "地址需要以 http:// 或 https:// 开头".into(),
        ));
    }
    if endpoint.remote_model.is_empty() {
        return Err(CoreError::Message("请填写远端模型名".into()));
    }
    Ok(())
}

fn run_download(
    id: String,
    search: smartvoice_asr::ModelSearch,
    pause: Arc<AtomicBool>,
    downloads: Arc<Mutex<BTreeMap<String, DownloadJob>>>,
    on_event: Arc<dyn Fn(DownloadSnap) + Send + Sync>,
) {
    let started = Instant::now();
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let result = pull_model(&id, &search, |bytes, total| {
        if pause.load(Ordering::Relaxed) {
            return DownloadTick::Pause;
        }
        let elapsed = started.elapsed().as_secs_f64().max(0.05);
        let snap = DownloadSnap {
            id: id.clone(),
            bytes,
            total,
            bps: (bytes as f64 / elapsed) as u64,
            state: "running".into(),
            error: None,
        };
        store_snap(&downloads, &snap);
        if last_emit.elapsed() >= Duration::from_millis(200) {
            last_emit = Instant::now();
            on_event(snap);
        }
        DownloadTick::Continue
    });
    let (state, error, bytes) = match result {
        Ok(path) => (
            "done",
            None,
            std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0),
        ),
        Err(AsrError::Paused) => ("paused", None, current_bytes(&downloads, &id)),
        Err(err) => (
            "error",
            Some(err.to_string()),
            current_bytes(&downloads, &id),
        ),
    };
    let snap = DownloadSnap {
        id: id.clone(),
        bytes,
        total: current_total(&downloads, &id),
        bps: 0,
        state: state.into(),
        error,
    };
    store_snap(&downloads, &snap);
    on_event(snap);
}

fn store_snap(downloads: &Mutex<BTreeMap<String, DownloadJob>>, snap: &DownloadSnap) {
    if let Ok(mut jobs) = downloads.lock() {
        if let Some(job) = jobs.get_mut(&snap.id) {
            job.snap = snap.clone();
        }
    }
}

fn current_bytes(downloads: &Mutex<BTreeMap<String, DownloadJob>>, id: &str) -> u64 {
    downloads
        .lock()
        .ok()
        .and_then(|jobs| jobs.get(id).map(|job| job.snap.bytes))
        .unwrap_or(0)
}

fn current_total(downloads: &Mutex<BTreeMap<String, DownloadJob>>, id: &str) -> Option<u64> {
    downloads
        .lock()
        .ok()
        .and_then(|jobs| jobs.get(id).and_then(|job| job.snap.total))
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn local_hm() -> String {
    if let Ok(output) = std::process::Command::new("date").arg("+%H:%M").output() {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if text.len() == 5 {
                return text;
            }
        }
    }
    let day = now_secs().rem_euclid(86_400);
    format!("{:02}:{:02}", day / 3600, (day % 3600) / 60)
}
