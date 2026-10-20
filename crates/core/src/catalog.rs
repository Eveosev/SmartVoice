//! Models-page catalog, downloads, and remote endpoints.
//!
//! Secrets stay in the keychain. Views only carry [`secret_hint`].

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smartvoice_asr::{
    catalog_specs, check_existing, display_name_of, find_model, model_service, pull_model,
    resolve_model, status_for, AsrError, DownloadTick, ModelSpec,
};
use smartvoice_backend::{
    endpoint_account, secret_hint, BackendKind, BackendState, Role, ASR_KEY_ACCOUNT,
    LLM_KEY_ACCOUNT,
};
use smartvoice_storage::StoredEndpoint;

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

#[derive(Debug, Clone, serde::Serialize)]
pub struct CatalogModel {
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
}

impl Engine {
    pub fn host_info(&self) -> smartvoice_backend::HostInfo {
        smartvoice_backend::host_info(&self.model_search().download_dir())
    }

    pub fn model_catalog(&self) -> Vec<CatalogModel> {
        let snaps = self.download_snaps();
        catalog_specs()
            .into_iter()
            .filter_map(|spec| {
                let service = model_service(&spec)?.to_string();
                Some(self.catalog_row(spec, service, &snaps))
            })
            .collect()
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
        let _ = self.secrets.delete(&endpoint_account(id));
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

    pub fn test_endpoint(&self, id: &str) -> Result<EndpointView, CoreError> {
        let endpoint = self
            .settings
            .endpoints
            .iter()
            .find(|ep| ep.id == id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(id.to_string()))?;
        let secret = self.endpoint_secret(&endpoint);
        let report = if endpoint.service == "llm" {
            self.backends.test_llm_connection(
                &endpoint.base_url,
                secret.as_deref(),
                &endpoint.remote_model,
            )
        } else {
            let kind = if endpoint.kind == "cloud" {
                BackendKind::CloudOpenai
            } else {
                BackendKind::LanServer
            };
            let allow = endpoint.kind != "cloud" || self.settings.allow_cloud_audio_upload;
            self.backends.test_connection(
                kind,
                &endpoint.base_url,
                secret.as_deref(),
                &endpoint.remote_model,
                allow,
            )
        };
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
        let text = format!("{} {}", local_hm(), if report.ok { "正常" } else { "失败" });
        if let Ok(mut health) = self.endpoint_health.lock() {
            health.insert(
                id.to_string(),
                EndpointHealth {
                    latency_ms: if report.ok { Some(report.rtt_ms) } else { None },
                    checked_at: now_secs(),
                    error: error.clone(),
                    text: text.clone(),
                },
            );
        }
        let _ = (error, text);
        Ok(self.endpoint_view(&endpoint))
    }

    pub fn start_model(&mut self, id: &str) -> Result<(), CoreError> {
        let spec = require_spec(id)?;
        let service = require_service(&spec)?;
        reject_planned(&spec, service)?;
        match service {
            "asr" => {
                require_whisper(&spec)?;
                self.require_present(id)?;
                let mut next = self.settings.clone();
                next.model_id = id.to_string();
                next.asr_backend = "whisper_inproc".into();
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
            "asr" => {
                require_whisper(&spec)?;
                self.require_present(id)?;
                let mut next = self.settings.clone();
                next.model_id = id.to_string();
                next.asr_backend = "whisper_inproc".into();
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
            "asr" => next.model_id = id.to_string(),
            "llm" => next.llm_model = id.to_string(),
            "tts" => return Err(CoreError::Message("TTS 还在规划中".into())),
            _ => return Err(CoreError::Message("未知服务".into())),
        }
        self.save_settings(next)
    }

    pub fn delete_model_file(&mut self, id: &str) -> Result<(), CoreError> {
        let spec = require_spec(id)?;
        if self.row_running(&spec) {
            return Err(CoreError::Message("请先停止这个模型".into()));
        }
        let search = self.model_search();
        let status = status_for(id, &search)?;
        if status.present {
            std::fs::remove_file(&status.path)
                .map_err(|err| CoreError::Message(err.to_string()))?;
        }
        let part = status.with_extension_part();
        if part.exists() {
            let _ = std::fs::remove_file(part);
        }
        Ok(())
    }

    pub fn verify_model(&self, id: &str) -> Result<smartvoice_asr::ModelStatus, CoreError> {
        let spec = require_spec(id)?;
        let search = self.model_search();
        let Some((path, _)) = resolve_model(&spec, &search) else {
            return Err(CoreError::Message("模型文件不在本机".into()));
        };
        check_existing(&path, &spec)?;
        Ok(status_for(id, &search)?)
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

    fn catalog_row(
        &self,
        spec: ModelSpec,
        service: String,
        snaps: &BTreeMap<String, DownloadSnap>,
    ) -> CatalogModel {
        let search = self.model_search();
        let status = status_for(&spec.id, &search).ok();
        let present = status.as_ref().is_some_and(|row| row.present);
        let verified = status.as_ref().is_some_and(|row| row.verified);
        let snap = snaps.get(&spec.id);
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
        let is_default = (service == "asr" && self.settings.model_id == spec.id)
            || (service == "llm" && self.settings.llm_model == spec.id);
        let is_fallback = service == "asr" && self.settings.fallback_model == spec.id;
        let running = self.row_running(&spec);
        CatalogModel {
            running,
            is_default,
            is_fallback,
            id: spec.id,
            display_name,
            variant: spec.variant.unwrap_or_default(),
            size_bytes: spec.size_bytes,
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
        }
    }

    fn row_running(&self, spec: &ModelSpec) -> bool {
        if spec.planned {
            return false;
        }
        let rows = self.backends.statuses(None);
        let hot = |role: Role| {
            rows.iter().any(|row| {
                row.role == role && matches!(row.state, BackendState::Ready | BackendState::Loading)
            })
        };
        match model_service(spec) {
            Some("asr") => {
                self.settings.asr_enabled
                    && self.settings.model_id == spec.id
                    && self.settings.asr_backend == "whisper_inproc"
                    && hot(Role::Asr)
            }
            Some("llm") => {
                self.settings.llm_enabled && self.settings.llm_model == spec.id && hot(Role::Llm)
            }
            _ => false,
        }
    }

    fn require_present(&self, id: &str) -> Result<(), CoreError> {
        let status = status_for(id, &self.model_search())?;
        if status.present {
            Ok(())
        } else {
            Err(CoreError::Message("请先下载这个模型".into()))
        }
    }

    fn endpoint_secret(&self, endpoint: &StoredEndpoint) -> Option<String> {
        self.secrets
            .get(&endpoint_account(&endpoint.id))
            .ok()
            .flatten()
            .filter(|value| !value.is_empty())
            .or_else(|| {
                let account = if endpoint.service == "llm" {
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
                self.secrets
                    .get(account)
                    .ok()
                    .flatten()
                    .filter(|value| !value.is_empty())
            })
    }

    fn endpoint_view(&self, endpoint: &StoredEndpoint) -> EndpointView {
        let secret = self.endpoint_secret(endpoint);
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

fn require_whisper(spec: &ModelSpec) -> Result<(), CoreError> {
    if spec.family == "whisper.cpp" {
        Ok(())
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

trait PartPath {
    fn with_extension_part(&self) -> std::path::PathBuf;
}

impl PartPath for smartvoice_asr::ModelStatus {
    fn with_extension_part(&self) -> std::path::PathBuf {
        let name = self
            .path
            .file_name()
            .map(|n| format!("{}.part", n.to_string_lossy()))
            .unwrap_or_else(|| "model.bin.part".into());
        self.path.with_file_name(name)
    }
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
