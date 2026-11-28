//! Local sglang-omni (MLX) process lifecycle.
//!
//! The child is the upstream native server (`qwen3_asr_server`), not a
//! SmartVoice wrapper. `--supervised` prints JSON lines on stdout and stops
//! on a stdin `{"command":"shutdown"}`. See
//! `docs/streaming/SGLANG_OMNI_STREAM_API.md`. This module does not open
//! `/v1/realtime`; M1-7 owns that session.
//!
//! Model directories are only read. Nothing here moves, renames, or copies
//! weight files.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{describe, ErrorCode};
use crate::openai_http::{ClientConfig, OpenAiCompatClient};
use crate::state::{CRASH_LOOP_LIMIT, CRASH_WINDOW_MS};
use crate::types::BackendState;

use smartvoice_asr::{describe_model, find_model, model_dir_name, model_service, ModelSearch};

/// Wait for `/health` (or `/v1/models`) after the process says it is listening.
pub const READY_TIMEOUT: Duration = Duration::from_secs(90);
pub const HEALTH_INTERVAL: Duration = Duration::from_millis(250);
pub const HEALTH_REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OmniPhase {
    Stopped,
    Starting,
    Ready,
    Failed,
}

impl OmniPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Stopped => "已停止",
            Self::Starting => "正在启动",
            Self::Ready => "就绪",
            Self::Failed => "启动失败",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OmniSnapshot {
    pub phase: OmniPhase,
    pub phase_zh: String,
    pub endpoint: String,
    pub model_id: String,
    pub model_name: String,
    pub message_zh: String,
    pub detail: String,
}

impl Default for OmniSnapshot {
    fn default() -> Self {
        Self::stopped()
    }
}

impl OmniSnapshot {
    pub fn stopped() -> Self {
        Self {
            phase: OmniPhase::Stopped,
            phase_zh: OmniPhase::Stopped.label_zh().into(),
            endpoint: String::new(),
            model_id: String::new(),
            model_name: String::new(),
            message_zh: OmniPhase::Stopped.label_zh().into(),
            detail: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct OmniStart {
    pub model_id: String,
    pub model_dir: PathBuf,
    pub model_name: String,
    /// Overrides `SMARTVOICE_SGLANG_OMNI_BIN` and `PATH`.
    pub binary: Option<PathBuf>,
    pub warmup: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupervisedEvent {
    Ready { port: u16, model_name: String },
    Failed { reason: String },
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthAnswer {
    Ready,
    Waiting,
}

pub struct RunOutcome {
    pub phase: OmniPhase,
    pub endpoint: String,
    pub model_name: String,
    pub message_zh: String,
    pub detail: String,
    /// Counted for tests. Production reads the phase, not this counter.
    #[allow(dead_code)]
    pub restarts: u32,
    pub io: Option<Box<dyn OmniIo>>,
}

pub trait OmniIo: Send {
    fn poll_line(&mut self) -> Option<String>;
    /// Tests ask the child to exit. Production stop goes through [`KillChild`].
    #[allow(dead_code)]
    fn request_shutdown(&mut self);
    /// `Some` once the process has exited. The inner value is the status code.
    fn try_exited(&mut self) -> Option<Option<i32>>;
    fn kill(&mut self);
    fn kill_handle(&self) -> Option<Arc<dyn KillChild>>;
}

pub trait KillChild: Send + Sync {
    fn shutdown_and_kill(&self);
}

pub trait Clock {
    fn now(&mut self) -> Instant;
    fn sleep(&mut self, delay: Duration);
    fn stamp_ms(&mut self) -> u64;
}

struct RealClock {
    start: Instant,
}

impl RealClock {
    fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Clock for RealClock {
    fn now(&mut self) -> Instant {
        Instant::now()
    }

    fn sleep(&mut self, delay: Duration) {
        std::thread::sleep(delay);
    }

    fn stamp_ms(&mut self) -> u64 {
        self.start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }
}

#[cfg(test)]
struct VirtualClock {
    at: Instant,
    /// Shared so a spawn hook can move the crash clock without a second origin.
    ms: Arc<std::sync::atomic::AtomicU64>,
}

#[cfg(test)]
impl VirtualClock {
    fn new() -> Self {
        Self {
            at: Instant::now(),
            ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    fn jump_to(&self, ms: u64) {
        self.ms.store(ms, Ordering::SeqCst);
    }

    fn handle(&self) -> Arc<std::sync::atomic::AtomicU64> {
        Arc::clone(&self.ms)
    }
}

#[cfg(test)]
impl Clock for VirtualClock {
    fn now(&mut self) -> Instant {
        self.at
    }

    fn sleep(&mut self, delay: Duration) {
        self.at += delay;
        let step = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
        self.ms.fetch_add(step, Ordering::SeqCst);
    }

    fn stamp_ms(&mut self) -> u64 {
        self.ms.load(Ordering::SeqCst)
    }
}

/// Arguments for the pinned native server. The model path is passed through.
pub fn supervised_args(model_dir: &Path, model_name: &str) -> Vec<String> {
    vec![
        "--supervised".into(),
        "--model-kind".into(),
        "qwen3_asr".into(),
        "--model-directory".into(),
        model_dir.display().to_string(),
        "--model-name".into(),
        model_name.to_string(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        "0".into(),
    ]
}

pub fn parse_supervised_line(line: &str) -> Option<SupervisedEvent> {
    let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    match value.get("event").and_then(|item| item.as_str()) {
        Some("ready") => {
            let port = value.get("port").and_then(|item| item.as_u64())?;
            let port = u16::try_from(port).ok()?;
            let model_name = value
                .get("model_name")
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string();
            Some(SupervisedEvent::Ready { port, model_name })
        }
        Some("failed") => {
            let reason = value
                .get("reason")
                .and_then(|item| item.as_str())
                .unwrap_or("unknown")
                .to_string();
            Some(SupervisedEvent::Failed { reason })
        }
        Some("stopped") => Some(SupervisedEvent::Stopped),
        _ => None,
    }
}

pub fn endpoint_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/v1")
}

/// Locate an installed sglang-omni ASR directory. Does not create or move it.
pub fn located_omni_model(id: &str, search: &ModelSearch) -> Result<(PathBuf, String), String> {
    let spec = find_model(id).ok_or_else(|| format!("清单里没有模型 {id}"))?;
    if spec.engine.as_deref() != Some("sglang-omni") || model_service(&spec) != Some("asr") {
        return Err("这个模型不是本机 sglang-omni 识别模型".into());
    }
    let (hit, _) = describe_model(&spec, search).ok_or_else(|| {
        format!(
            "没找到模型目录 {}。请放在模型目录下，应用不会移动或改名已有文件。",
            model_dir_name(&spec)
        )
    })?;
    Ok((hit.path, hit.folder_name))
}

pub fn resolve_binary(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return require_file(path);
    }
    if let Some(env) = std::env::var_os("SMARTVOICE_SGLANG_OMNI_BIN") {
        let path = PathBuf::from(env);
        if !path.as_os_str().is_empty() {
            return require_file(&path);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["qwen3_asr_server", "sglang-omni"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }
    if let Some(path) = which_in_path(&["qwen3_asr_server", "sglang-omni"]) {
        return Ok(path);
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        let path = PathBuf::from(home)
            .join(".cache/smartvoice/runtimes/sglang-omni-ef37d93/bin/qwen3_asr_server");
        if path.is_absolute() && path.is_file() {
            return Ok(path);
        }
    }
    Err(
        "没有找到 sglang-omni 可执行文件。在 Mac 上把 SMARTVOICE_SGLANG_OMNI_BIN 指到 qwen3_asr_server 后再启动。听写会继续用本地 whisper。"
            .into(),
    )
}

fn require_file(path: &Path) -> Result<PathBuf, String> {
    if path.is_file() {
        Ok(path.to_path_buf())
    } else {
        Err(format!(
            "没有找到 sglang-omni 可执行文件：{}。听写会继续用本地 whisper。",
            path.display()
        ))
    }
}

fn which_in_path(names: &[&str]) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

struct ReadyWait {
    timeout: Duration,
    interval: Duration,
    warmup: bool,
}

fn allow_restart(crashes: &mut Vec<u64>, now_ms: u64) -> bool {
    crashes.retain(|stamp| now_ms.saturating_sub(*stamp) <= CRASH_WINDOW_MS);
    crashes.push(now_ms);
    crashes.len() < CRASH_LOOP_LIMIT
}

fn run_supervised<S, H, W, C, X, R>(
    mut spawn: S,
    mut health: H,
    mut warmup: W,
    clock: &mut C,
    mut cancelled: X,
    wait: ReadyWait,
    mut allow: R,
) -> RunOutcome
where
    S: FnMut() -> Result<Box<dyn OmniIo>, String>,
    H: FnMut(&str, &str) -> HealthAnswer,
    W: FnMut(&str, &str) -> Result<(), String>,
    C: Clock,
    X: FnMut() -> bool,
    R: FnMut(u64) -> bool,
{
    let mut restarts = 0u32;
    loop {
        if cancelled() {
            return outcome(OmniPhase::Stopped, "", "", "已停止", "", restarts, None);
        }
        let mut io = match spawn() {
            Ok(io) => io,
            Err(err) => {
                return outcome(
                    OmniPhase::Failed,
                    "",
                    "",
                    &format!("本地模型服务无法启动：{err}"),
                    &err,
                    restarts,
                    None,
                );
            }
        };
        let started = clock.now();
        let deadline = started + wait.timeout;
        let mut endpoint = String::new();
        let mut model_name = String::new();
        loop {
            if cancelled() {
                io.kill();
                return outcome(OmniPhase::Stopped, "", "", "已停止", "", restarts, None);
            }
            if let Some(line) = io.poll_line() {
                match parse_supervised_line(&line) {
                    Some(SupervisedEvent::Ready {
                        port,
                        model_name: name,
                    }) if port > 0 => {
                        endpoint = endpoint_url(port);
                        model_name = name;
                    }
                    Some(SupervisedEvent::Failed { reason }) => {
                        io.kill();
                        let message = format!("本地模型服务无法启动：{reason}");
                        return outcome(
                            OmniPhase::Failed,
                            "",
                            &model_name,
                            &message,
                            &reason,
                            restarts,
                            None,
                        );
                    }
                    Some(SupervisedEvent::Stopped) => {
                        return outcome(
                            OmniPhase::Stopped,
                            "",
                            &model_name,
                            "已停止",
                            "",
                            restarts,
                            None,
                        );
                    }
                    _ => {}
                }
            }
            if !endpoint.is_empty() {
                match health(&endpoint, &model_name) {
                    HealthAnswer::Ready => {
                        if wait.warmup {
                            if let Err(err) = warmup(&endpoint, &model_name) {
                                io.kill();
                                let message =
                                    format!("预热没有完成，听写继续用本地 whisper。{err}");
                                return outcome(
                                    OmniPhase::Failed,
                                    "",
                                    &model_name,
                                    &message,
                                    &err,
                                    restarts,
                                    None,
                                );
                            }
                        }
                        return outcome(
                            OmniPhase::Ready,
                            &endpoint,
                            &model_name,
                            "就绪",
                            "",
                            restarts,
                            Some(io),
                        );
                    }
                    HealthAnswer::Waiting => {}
                }
            }
            if io.try_exited().is_some() {
                let now_ms = clock.stamp_ms();
                if allow(now_ms) {
                    restarts += 1;
                    break;
                }
                let message = describe(ErrorCode::SidecarCrashLoop, "", "crash loop").message_zh;
                let message = format!("{message}。听写继续用本地 whisper。");
                return outcome(
                    OmniPhase::Failed,
                    "",
                    &model_name,
                    &message,
                    "",
                    restarts,
                    None,
                );
            }
            if clock.now() >= deadline {
                io.kill();
                let waited = wait.timeout.as_secs();
                let message = format!("模型加载超时（已等 {waited} 秒）。听写继续用本地 whisper。");
                return outcome(
                    OmniPhase::Failed,
                    "",
                    &model_name,
                    &message,
                    "timeout",
                    restarts,
                    None,
                );
            }
            clock.sleep(wait.interval);
        }
    }
}

fn outcome(
    phase: OmniPhase,
    endpoint: &str,
    model_name: &str,
    message_zh: &str,
    detail: &str,
    restarts: u32,
    io: Option<Box<dyn OmniIo>>,
) -> RunOutcome {
    RunOutcome {
        phase,
        endpoint: endpoint.to_string(),
        model_name: model_name.to_string(),
        message_zh: message_zh.to_string(),
        detail: detail.to_string(),
        restarts,
        io,
    }
}

fn http_health(endpoint: &str, model: &str) -> HealthAnswer {
    let Ok(client) = OpenAiCompatClient::new(ClientConfig {
        endpoint: endpoint.to_string(),
        model: model.to_string(),
        api_key: None,
        timeout: HEALTH_REQUEST_TIMEOUT,
        temperature: 0.0,
        name: "本机 MLX".into(),
    }) else {
        return HealthAnswer::Waiting;
    };
    let probe = client.health_timeout(HEALTH_REQUEST_TIMEOUT);
    if probe.ok && probe.state == BackendState::Ready {
        HealthAnswer::Ready
    } else {
        HealthAnswer::Waiting
    }
}

fn http_warmup(endpoint: &str, model: &str) -> Result<(), String> {
    let client = OpenAiCompatClient::new(ClientConfig {
        endpoint: endpoint.to_string(),
        model: model.to_string(),
        api_key: None,
        timeout: READY_TIMEOUT,
        temperature: 0.0,
        name: "本机 MLX".into(),
    })
    .map_err(|info| info.message_zh)?;
    let silence = vec![0i16; 16_000];
    client
        .transcribe_pcm(&silence, 16_000, "zh", None, &[])
        .map(|_| ())
        .map_err(|err| err.info.message_zh)
}

pub type OmniListener = Arc<dyn Fn(OmniSnapshot) + Send + Sync>;

enum Down {
    Restart,
    GiveUp,
    Stale,
}

enum ReadyPulse {
    Healthy,
    Restart,
    GiveUp,
    IdleUnload,
}

struct State {
    phase: OmniPhase,
    endpoint: String,
    model_id: String,
    model_name: String,
    model_dir: String,
    message_zh: String,
    detail: String,
    generation: u64,
    /// Exits after Ready. Survives respawn; a fresh `Vec` per recursion never trips.
    crashes: Vec<u64>,
    kill: Option<Arc<dyn KillChild>>,
    listener: Option<OmniListener>,
    /// Idle auto-unload threshold in ms. `None` disables auto-unload.
    idle_unload_ms: Option<u64>,
    /// Clock stamp of the latest Ready/activity tick.
    last_activity_ms: Option<u64>,
    /// Set by callers outside the supervisor thread; refreshed on next pulse.
    activity_dirty: bool,
    /// True while a dictation session is active so we never unload mid-take.
    busy: bool,
}

#[derive(Clone)]
pub struct OmniSupervisor {
    inner: Arc<Mutex<State>>,
}

impl OmniSupervisor {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(State {
                phase: OmniPhase::Stopped,
                endpoint: String::new(),
                model_id: String::new(),
                model_name: String::new(),
                model_dir: String::new(),
                message_zh: OmniPhase::Stopped.label_zh().into(),
                detail: String::new(),
                generation: 0,
                crashes: Vec::new(),
                kill: None,
                listener: None,
                idle_unload_ms: None,
                last_activity_ms: None,
                activity_dirty: false,
                busy: false,
            })),
        }
    }

    /// Configure idle auto-unload. `None` or zero duration disables it.
    pub fn set_idle_unload(&self, timeout: Option<Duration>) {
        let ms = timeout
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .filter(|ms| *ms > 0);
        let mut guard = self.lock();
        guard.idle_unload_ms = ms;
        if ms.is_some() {
            guard.activity_dirty = true;
        }
    }

    /// Record recent use of the local sglang-omni backend to reset the idle timer.
    pub fn touch_activity(&self) {
        self.lock().activity_dirty = true;
    }

    /// Mark whether a dictation session is currently using this supervisor.
    pub fn set_busy(&self, busy: bool) {
        let mut guard = self.lock();
        guard.busy = busy;
        guard.activity_dirty = true;
    }

    pub fn set_listener(&self, listener: OmniListener) {
        self.lock().listener = Some(listener);
    }

    pub fn snapshot(&self) -> OmniSnapshot {
        Self::snap_of(&self.lock())
    }

    fn snap_of(guard: &State) -> OmniSnapshot {
        OmniSnapshot {
            phase: guard.phase,
            phase_zh: guard.phase.label_zh().into(),
            endpoint: guard.endpoint.clone(),
            model_id: guard.model_id.clone(),
            model_name: guard.model_name.clone(),
            message_zh: guard.message_zh.clone(),
            detail: guard.detail.clone(),
        }
    }

    fn emit(&self) {
        let (listener, snap) = {
            let guard = self.lock();
            (guard.listener.clone(), Self::snap_of(&guard))
        };
        if let Some(listener) = listener {
            listener(snap);
        }
    }

    pub fn native_ready(&self) -> bool {
        let guard = self.lock();
        guard.phase == OmniPhase::Ready && !guard.endpoint.is_empty()
    }

    pub fn fail(&self, model_id: &str, message: &str) {
        let mut guard = self.lock();
        guard.generation = guard.generation.wrapping_add(1);
        guard.phase = OmniPhase::Failed;
        guard.model_id = model_id.to_string();
        guard.message_zh = message.to_string();
        guard.detail = message.to_string();
        guard.endpoint.clear();
        guard.crashes.clear();
        let kill = guard.kill.take();
        drop(guard);
        if let Some(kill) = kill {
            kill.shutdown_and_kill();
        }
        self.emit();
    }

    pub fn stop(&self) {
        let kill = {
            let mut guard = self.lock();
            guard.generation = guard.generation.wrapping_add(1);
            guard.phase = OmniPhase::Stopped;
            guard.endpoint.clear();
            guard.message_zh = "已停止".into();
            guard.detail.clear();
            guard.crashes.clear();
            guard.kill.take()
        };
        if let Some(kill) = kill {
            kill.shutdown_and_kill();
        }
        self.emit();
    }

    /// Spawn the child on a background thread. Missing binaries fail immediately.
    pub fn start(&self, req: OmniStart) -> Result<(), String> {
        let binary = match resolve_binary(req.binary.as_deref()) {
            Ok(path) => path,
            Err(err) => {
                self.fail(&req.model_id, &err);
                return Err(err);
            }
        };
        let args = supervised_args(&req.model_dir, &req.model_name);
        let gen = {
            let mut guard = self.lock();
            guard.generation = guard.generation.wrapping_add(1);
            if let Some(kill) = guard.kill.take() {
                kill.shutdown_and_kill();
            }
            guard.phase = OmniPhase::Starting;
            guard.endpoint.clear();
            guard.model_id = req.model_id.clone();
            guard.model_name = req.model_name.clone();
            guard.model_dir = req.model_dir.display().to_string();
            guard.message_zh = "正在启动".into();
            guard.detail.clear();
            guard.crashes.clear();
            guard.generation
        };
        self.emit();
        eprintln!(
            "smartvoice: sglang-omni starting model={} dir={}",
            req.model_name,
            req.model_dir.display()
        );
        let sup = self.clone();
        let model_name = req.model_name.clone();
        let warmup = req.warmup;
        std::thread::Builder::new()
            .name("smartvoice-omni".into())
            .spawn(move || sup.serve(gen, binary, args, model_name, warmup))
            .map_err(|err| {
                let message = format!("本地模型服务无法启动：{err}");
                self.fail(&req.model_id, &message);
                message
            })?;
        Ok(())
    }

    fn serve(
        &self,
        gen: u64,
        binary: PathBuf,
        args: Vec<String>,
        _model_name: String,
        warmup: bool,
    ) {
        let sup = self.clone();
        self.keep_alive(
            gen,
            warmup,
            RealClock::new(),
            move || {
                let io = spawn_process(&binary, &args)?;
                if let Some(kill) = io.kill_handle() {
                    sup.install_kill(gen, kill);
                }
                Ok(io)
            },
            http_health,
            http_warmup,
        );
    }

    /// One clock for startup, ready, and every restart in this generation.
    fn keep_alive<S, H, W, C>(
        &self,
        gen: u64,
        warmup: bool,
        mut clock: C,
        mut spawn: S,
        mut health: H,
        mut warmup_fn: W,
    ) where
        S: FnMut() -> Result<Box<dyn OmniIo>, String>,
        H: FnMut(&str, &str) -> HealthAnswer,
        W: FnMut(&str, &str) -> Result<(), String>,
        C: Clock,
    {
        loop {
            if self.generation() != gen {
                return;
            }
            let crashes_of = self.clone();
            let outcome = run_supervised(
                &mut spawn,
                &mut health,
                &mut warmup_fn,
                &mut clock,
                || self.generation() != gen,
                ReadyWait {
                    timeout: READY_TIMEOUT,
                    interval: HEALTH_INTERVAL,
                    warmup,
                },
                |now_ms| crashes_of.record_exit(gen, now_ms),
            );
            if self.generation() != gen {
                drop(outcome.io);
                return;
            }
            match outcome.phase {
                OmniPhase::Ready => {
                    eprintln!(
                        "smartvoice: sglang-omni ready endpoint={}",
                        outcome.endpoint
                    );
                }
                OmniPhase::Failed => {
                    eprintln!("smartvoice: sglang-omni failed {}", outcome.message_zh);
                }
                OmniPhase::Stopped | OmniPhase::Starting => {}
            }
            let endpoint = outcome.endpoint.clone();
            let model_name = outcome.model_name.clone();
            self.publish(gen, &outcome);
            if outcome.phase != OmniPhase::Ready {
                return;
            }
            self.mark_ready_activity(gen, clock.stamp_ms());
            let Some(mut io) = outcome.io else {
                return;
            };
            loop {
                if self.generation() != gen {
                    io.kill();
                    return;
                }
                let exited = io.try_exited().is_some();
                let answer = if exited {
                    HealthAnswer::Waiting
                } else {
                    health(&endpoint, &model_name)
                };
                match self.pulse_ready(gen, &mut *io, answer, clock.stamp_ms()) {
                    ReadyPulse::Healthy => clock.sleep(HEALTH_INTERVAL),
                    ReadyPulse::Restart => {
                        eprintln!("smartvoice: sglang-omni exited, restarting");
                        io.kill();
                        break;
                    }
                    ReadyPulse::GiveUp => {
                        io.kill();
                        return;
                    }
                    ReadyPulse::IdleUnload => {
                        eprintln!("smartvoice: sglang-omni idle auto-unloaded");
                        io.request_shutdown();
                        io.kill();
                        return;
                    }
                }
            }
        }
    }

    fn mark_ready_activity(&self, gen: u64, now_ms: u64) {
        let mut guard = self.lock();
        if guard.generation == gen {
            guard.last_activity_ms = Some(now_ms);
            guard.activity_dirty = false;
        }
    }

    /// One observation after Ready. Crash timestamps stay on the supervisor.
    fn pulse_ready(
        &self,
        gen: u64,
        io: &mut dyn OmniIo,
        health: HealthAnswer,
        now_ms: u64,
    ) -> ReadyPulse {
        let down = io.try_exited().is_some() || !matches!(health, HealthAnswer::Ready);
        if !down {
            if self.should_idle_unload(gen, now_ms) {
                self.note_idle_unload(gen);
                return ReadyPulse::IdleUnload;
            }
            return ReadyPulse::Healthy;
        }
        match self.note_down(gen, now_ms) {
            Down::Restart => ReadyPulse::Restart,
            Down::GiveUp | Down::Stale => ReadyPulse::GiveUp,
        }
    }

    fn should_idle_unload(&self, gen: u64, now_ms: u64) -> bool {
        let mut guard = self.lock();
        if guard.generation != gen || guard.phase != OmniPhase::Ready {
            return false;
        }
        if guard.busy || guard.activity_dirty || guard.last_activity_ms.is_none() {
            guard.last_activity_ms = Some(now_ms);
            guard.activity_dirty = false;
            return false;
        }
        let Some(limit_ms) = guard.idle_unload_ms else {
            return false;
        };
        let last = guard.last_activity_ms.unwrap_or(now_ms);
        now_ms.saturating_sub(last) >= limit_ms
    }

    fn note_idle_unload(&self, gen: u64) {
        let changed = {
            let mut guard = self.lock();
            if guard.generation != gen {
                return;
            }
            guard.generation = guard.generation.wrapping_add(1);
            guard.phase = OmniPhase::Stopped;
            guard.endpoint.clear();
            guard.message_zh = "空闲已自动卸载".into();
            guard.detail.clear();
            guard.crashes.clear();
            guard.last_activity_ms = None;
            guard.activity_dirty = false;
            guard.kill = None;
            true
        };
        if changed {
            self.emit();
        }
    }

    /// Startup exits and exits after Ready share this history.
    fn record_exit(&self, gen: u64, now_ms: u64) -> bool {
        let mut guard = self.lock();
        if guard.generation != gen {
            return false;
        }
        allow_restart(&mut guard.crashes, now_ms)
    }

    /// Clear Ready before any respawn so `native_ready` is false while we wait.
    fn note_down(&self, gen: u64, now_ms: u64) -> Down {
        let restart = {
            let mut guard = self.lock();
            if guard.generation != gen {
                return Down::Stale;
            }
            let restart = allow_restart(&mut guard.crashes, now_ms);
            guard.endpoint.clear();
            if restart {
                guard.phase = OmniPhase::Starting;
                guard.message_zh = "正在启动".into();
                guard.detail.clear();
            } else {
                let message = format!(
                    "{}。听写继续用本地 whisper。",
                    describe(ErrorCode::SidecarCrashLoop, "", "crash loop").message_zh
                );
                guard.phase = OmniPhase::Failed;
                guard.message_zh = message.clone();
                guard.detail = message;
                eprintln!("smartvoice: sglang-omni failed {}", guard.message_zh);
            }
            restart
        };
        self.emit();
        if restart {
            Down::Restart
        } else {
            Down::GiveUp
        }
    }

    fn publish(&self, gen: u64, outcome: &RunOutcome) {
        let mut guard = self.lock();
        if guard.generation != gen {
            return;
        }
        guard.phase = outcome.phase;
        guard.endpoint = outcome.endpoint.clone();
        if !outcome.model_name.is_empty() {
            guard.model_name = outcome.model_name.clone();
        }
        guard.message_zh = outcome.message_zh.clone();
        guard.detail = outcome.detail.clone();
        drop(guard);
        self.emit();
    }

    fn install_kill(&self, gen: u64, kill: Arc<dyn KillChild>) {
        let mut guard = self.lock();
        if guard.generation != gen {
            kill.shutdown_and_kill();
            return;
        }
        guard.kill = Some(kill);
    }

    fn generation(&self) -> u64 {
        self.lock().generation
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }
}

impl Default for OmniSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

struct ProcShared {
    child: Mutex<Option<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
    killed: AtomicBool,
}

impl ProcShared {
    fn shutdown_stdin(&self) {
        if let Ok(mut slot) = self.stdin.lock() {
            if let Some(mut stdin) = slot.take() {
                let _ = writeln!(stdin, r#"{{"command":"shutdown"}}"#);
                let _ = stdin.flush();
            }
        }
    }
}

impl KillChild for ProcShared {
    fn shutdown_and_kill(&self) {
        self.shutdown_stdin();
        if self.killed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut slot) = self.child.lock() {
            if let Some(child) = slot.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

struct ProcIo {
    shared: Arc<ProcShared>,
    stdout: std::process::ChildStdout,
    pending: Vec<u8>,
    exited: Option<Option<i32>>,
}

impl ProcIo {
    fn new(shared: Arc<ProcShared>, stdout: std::process::ChildStdout) -> Self {
        set_nonblocking(&stdout);
        Self {
            shared,
            stdout,
            pending: Vec::new(),
            exited: None,
        }
    }
}

impl OmniIo for ProcIo {
    fn poll_line(&mut self) -> Option<String> {
        let mut buf = [0u8; 256];
        loop {
            if let Some(pos) = self.pending.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=pos).collect();
                let text = String::from_utf8_lossy(&line).trim().to_string();
                if !text.is_empty() {
                    return Some(text);
                }
                continue;
            }
            match self.stdout.read(&mut buf) {
                Ok(0) => return None,
                Ok(n) => self.pending.extend_from_slice(&buf[..n]),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return None,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
    }

    fn request_shutdown(&mut self) {
        self.shared.shutdown_stdin();
    }

    fn try_exited(&mut self) -> Option<Option<i32>> {
        if self.exited.is_some() {
            return self.exited;
        }
        let mut slot = self
            .shared
            .child
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(child) = slot.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.exited = Some(status.code());
                    self.exited
                }
                Ok(None) => None,
                Err(_) => {
                    self.exited = Some(None);
                    self.exited
                }
            }
        } else {
            self.exited = Some(None);
            self.exited
        }
    }

    fn kill(&mut self) {
        self.shared.shutdown_and_kill();
    }

    fn kill_handle(&self) -> Option<Arc<dyn KillChild>> {
        Some(self.shared.clone())
    }
}

impl Drop for ProcIo {
    fn drop(&mut self) {
        self.shared.shutdown_and_kill();
    }
}

fn spawn_process(binary: &Path, args: &[String]) -> Result<Box<dyn OmniIo>, String> {
    let mut command = Command::new(binary);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|err| err.to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "sglang-omni stdout was not piped".to_string())?;
    let stdin = child.stdin.take();
    if let Some(stderr) = child.stderr.take() {
        std::thread::Builder::new()
            .name("smartvoice-omni-log".into())
            .spawn(move || log_stderr(stderr))
            .ok();
    }
    let shared = Arc::new(ProcShared {
        child: Mutex::new(Some(child)),
        stdin: Mutex::new(stdin),
        killed: AtomicBool::new(false),
    });
    Ok(Box::new(ProcIo::new(shared, stdout)))
}

fn log_stderr(mut stderr: std::process::ChildStderr) {
    let mut buf = [0u8; 512];
    let mut pending = Vec::new();
    loop {
        match stderr.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                pending.extend_from_slice(&buf[..n]);
                while let Some(pos) = pending.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = pending.drain(..=pos).collect();
                    let text = String::from_utf8_lossy(&line).trim().to_string();
                    if !text.is_empty() {
                        eprintln!("sglang-omni: {text}");
                    }
                }
            }
            Err(_) => break,
        }
    }
}

#[cfg(unix)]
fn set_nonblocking(file: &std::process::ChildStdout) {
    use std::os::unix::io::AsRawFd;
    unsafe {
        let fd = file.as_raw_fd();
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
}

#[cfg(not(unix))]
fn set_nonblocking(_file: &std::process::ChildStdout) {}

#[cfg(test)]
struct ScriptIo {
    lines: std::collections::VecDeque<String>,
    exit_when_idle: bool,
    exited: bool,
}

#[cfg(test)]
impl ScriptIo {
    fn new(lines: Vec<&str>, exit_when_idle: bool) -> Self {
        Self {
            lines: lines.into_iter().map(str::to_string).collect(),
            exit_when_idle,
            exited: false,
        }
    }
}

#[cfg(test)]
impl OmniIo for ScriptIo {
    fn poll_line(&mut self) -> Option<String> {
        self.lines.pop_front()
    }

    fn request_shutdown(&mut self) {
        self.lines.push_back(r#"{"event":"stopped"}"#.into());
    }

    fn try_exited(&mut self) -> Option<Option<i32>> {
        if self.exited {
            return Some(Some(1));
        }
        if self.exit_when_idle && self.lines.is_empty() {
            self.exited = true;
            return Some(Some(1));
        }
        None
    }

    fn kill(&mut self) {
        self.exited = true;
        self.lines.clear();
    }

    fn kill_handle(&self) -> Option<Arc<dyn KillChild>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::AtomicUsize;

    fn virtual_run<S, H, W>(
        spawn: S,
        health: H,
        warmup: W,
        ready_for: Duration,
        want_warmup: bool,
    ) -> RunOutcome
    where
        S: FnMut() -> Result<Box<dyn OmniIo>, String>,
        H: FnMut(&str, &str) -> HealthAnswer,
        W: FnMut(&str, &str) -> Result<(), String>,
    {
        let mut crashes = Vec::new();
        let mut clock = VirtualClock::new();
        run_supervised(
            spawn,
            health,
            warmup,
            &mut clock,
            || false,
            ReadyWait {
                timeout: ready_for,
                interval: Duration::from_millis(100),
                warmup: want_warmup,
            },
            |now| allow_restart(&mut crashes, now),
        )
    }

    #[test]
    fn parses_ready_failed_and_stopped_lines() {
        let ready = parse_supervised_line(
            r#"{"event":"ready","host":"127.0.0.1","port":53817,"model_name":"Qwen3-ASR-0.6B-hf","server_pid":4,"startup_s":1.2}"#,
        )
        .unwrap();
        assert_eq!(
            ready,
            SupervisedEvent::Ready {
                port: 53817,
                model_name: "Qwen3-ASR-0.6B-hf".into(),
            }
        );
        assert_eq!(endpoint_url(53817), "http://127.0.0.1:53817/v1");
        let failed =
            parse_supervised_line(r#"{"event":"failed","reason":"model load failed"}"#).unwrap();
        assert_eq!(
            failed,
            SupervisedEvent::Failed {
                reason: "model load failed".into(),
            }
        );
        assert_eq!(
            parse_supervised_line(r#"{"event":"stopped"}"#).unwrap(),
            SupervisedEvent::Stopped
        );
        assert!(parse_supervised_line("not json").is_none());
    }

    #[test]
    fn launch_args_point_at_the_directory_and_do_not_move_it() {
        let dir = std::env::temp_dir().join(format!(
            "sv-omni-args-{}-{}",
            std::process::id(),
            "qwen3-asr-0.6b"
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("config.json");
        fs::write(&marker, b"{}").unwrap();
        let args = supervised_args(&dir, "Qwen3-ASR-0.6B-hf");
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--model-directory" && pair[1] == dir.display().to_string()));
        assert!(args.iter().any(|arg| arg == "--supervised"));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--model-kind", "qwen3_asr"]));
        assert!(args.windows(2).any(|pair| pair == ["--host", "127.0.0.1"]));
        assert!(args.windows(2).any(|pair| pair == ["--port", "0"]));
        assert!(args
            .iter()
            .all(|arg| arg != "mv" && !arg.contains("rename")));
        assert_eq!(fs::read(&marker).unwrap(), b"{}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn health_then_warmup_marks_ready() {
        let polls = AtomicUsize::new(0);
        let outcome = virtual_run(
            || {
                Ok(Box::new(ScriptIo::new(
                    vec![
                        r#"{"event":"ready","host":"127.0.0.1","port":9,"model_name":"Qwen3-ASR-0.6B-hf","server_pid":1,"startup_s":0.1}"#,
                    ],
                    false,
                )))
            },
            |_endpoint, model| {
                assert_eq!(model, "Qwen3-ASR-0.6B-hf");
                let n = polls.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    HealthAnswer::Waiting
                } else {
                    HealthAnswer::Ready
                }
            },
            |_endpoint, _model| Ok(()),
            Duration::from_secs(5),
            true,
        );
        assert_eq!(outcome.phase, OmniPhase::Ready);
        assert_eq!(outcome.endpoint, "http://127.0.0.1:9/v1");
        assert_eq!(outcome.message_zh, "就绪");
        assert!(polls.load(Ordering::SeqCst) >= 3);
    }

    #[test]
    fn failed_line_is_a_warning_not_a_crash_loop() {
        let outcome = virtual_run(
            || {
                Ok(Box::new(ScriptIo::new(
                    vec![r#"{"event":"failed","reason":"model load failed: missing weight"}"#],
                    false,
                )))
            },
            |_endpoint, _model| HealthAnswer::Ready,
            |_e, _m| Ok(()),
            Duration::from_secs(2),
            false,
        );
        assert_eq!(outcome.phase, OmniPhase::Failed);
        assert!(outcome.message_zh.contains("本地模型服务无法启动"));
        assert!(outcome.message_zh.contains("missing weight"));
        assert_eq!(outcome.restarts, 0);
        assert!(outcome.endpoint.is_empty());
    }

    #[test]
    fn silence_until_the_deadline_times_out() {
        let outcome = virtual_run(
            || Ok(Box::new(ScriptIo::new(vec![], false))),
            |_e, _m| panic!("health must wait for a ready line"),
            |_e, _m| Ok(()),
            Duration::from_millis(250),
            false,
        );
        assert_eq!(outcome.phase, OmniPhase::Failed);
        assert!(outcome.message_zh.contains("模型加载超时"));
        assert!(outcome.message_zh.contains("whisper"));
    }

    #[test]
    fn three_exits_stop_the_restart_loop() {
        let spawns = AtomicUsize::new(0);
        let outcome = virtual_run(
            || {
                spawns.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(ScriptIo::new(vec![], true)))
            },
            |_e, _m| HealthAnswer::Waiting,
            |_e, _m| Ok(()),
            Duration::from_secs(30),
            false,
        );
        assert_eq!(spawns.load(Ordering::SeqCst), 3);
        assert_eq!(outcome.restarts, 2);
        assert_eq!(outcome.phase, OmniPhase::Failed);
        assert!(outcome.message_zh.contains("多次意外退出"));
    }

    #[test]
    fn warmup_failure_stays_unready() {
        let outcome = virtual_run(
            || {
                Ok(Box::new(ScriptIo::new(
                    vec![
                        r#"{"event":"ready","host":"127.0.0.1","port":9,"model_name":"Qwen3-ASR-0.6B-hf"}"#,
                    ],
                    false,
                )))
            },
            |_e, _m| HealthAnswer::Ready,
            |_e, _m| Err("connection refused".into()),
            Duration::from_secs(2),
            true,
        );
        assert_eq!(outcome.phase, OmniPhase::Failed);
        assert!(outcome.message_zh.contains("预热没有完成"));
        assert!(!outcome.native_ready_endpoint());
    }

    impl RunOutcome {
        fn native_ready_endpoint(&self) -> bool {
            self.phase == OmniPhase::Ready && !self.endpoint.is_empty()
        }
    }

    #[test]
    fn missing_binary_and_missing_directory_are_chinese() {
        let err = resolve_binary(Some(Path::new("/no/such/smartvoice-sglang-omni"))).unwrap_err();
        assert!(err.contains("没有找到"));
        assert!(err.contains("whisper"));
        let root = std::env::temp_dir().join(format!("sv-omni-miss-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let loose = root.join("weights.bin");
        fs::write(&loose, b"leave-me").unwrap();
        let search = ModelSearch {
            env_dir: None,
            settings_dir: Some(root.clone()),
            platform_dir: root.join("empty-platform"),
            xdg_dir: root.join("empty-xdg"),
        };
        let err = located_omni_model("qwen3-asr-0.6b", &search).unwrap_err();
        assert!(err.contains("Qwen3-ASR-0.6B-hf"));
        assert!(err.contains("不会移动"));
        assert_eq!(fs::read(&loose).unwrap(), b"leave-me");

        let folder = root.join("Qwen3-ASR-0.6B-hf");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("config.json"), b"{}\n").unwrap();
        fs::write(folder.join("model.safetensors"), b"weights").unwrap();
        let (path, name) = located_omni_model("qwen3-asr-0.6b", &search).unwrap();
        assert_eq!(path, folder);
        assert_eq!(name, "Qwen3-ASR-0.6B-hf");
        let quantized = root.join("Qwen3-ASR-0.6B-4bit");
        fs::create_dir_all(&quantized).unwrap();
        fs::write(quantized.join("config.json"), b"{}").unwrap();
        fs::write(quantized.join("model.safetensors"), b"weights").unwrap();
        let (path, name) = located_omni_model("qwen3-asr-0.6b-q4", &search).unwrap();
        assert_eq!(path, quantized);
        assert_eq!(name, "Qwen3-ASR-0.6B-4bit");
        assert_eq!(fs::read(&loose).unwrap(), b"leave-me");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn supervisor_records_a_missing_binary_without_panicking() {
        let sup = OmniSupervisor::new();
        let err = sup
            .start(OmniStart {
                model_id: "qwen3-asr-0.6b".into(),
                model_dir: PathBuf::from("/tmp/does-not-matter"),
                model_name: "Qwen3-ASR-0.6B-hf".into(),
                binary: Some(PathBuf::from("/no/such/smartvoice-sglang-omni")),
                warmup: false,
            })
            .unwrap_err();
        assert!(err.contains("没有找到"));
        let snap = sup.snapshot();
        assert_eq!(snap.phase, OmniPhase::Failed);
        assert!(!sup.native_ready());
        sup.stop();
        assert_eq!(sup.snapshot().phase, OmniPhase::Stopped);
        assert_eq!(sup.snapshot().message_zh, "已停止");
    }

    #[test]
    fn real_child_ready_line_passes_the_mocked_health_poll() {
        let root = std::env::temp_dir().join(format!("sv-omni-child-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let script = root.join("qwen3_asr_server");
        fs::write(
            &script,
            "#!/bin/sh\nprintf '%s\\n' '{\"event\":\"ready\",\"host\":\"127.0.0.1\",\"port\":9,\"model_name\":\"Qwen3-ASR-0.6B-hf\",\"server_pid\":1,\"startup_s\":0.01}'\nwhile IFS= read -r line; do\n  printf '%s\\n' '{\"event\":\"stopped\"}'\n  exit 0\ndone\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&script, perms).unwrap();
        }
        let marker = root.join("Qwen3-ASR-0.6B-hf");
        fs::create_dir_all(&marker).unwrap();
        fs::write(marker.join("config.json"), b"{}\n").unwrap();
        let before = fs::read(marker.join("config.json")).unwrap();
        let mut crashes = Vec::new();
        let mut clock = RealClock::new();
        let outcome = run_supervised(
            || spawn_process(&script, &supervised_args(&marker, "Qwen3-ASR-0.6B-hf")),
            |endpoint, model| {
                assert_eq!(endpoint, "http://127.0.0.1:9/v1");
                assert_eq!(model, "Qwen3-ASR-0.6B-hf");
                HealthAnswer::Ready
            },
            |_e, _m| Ok(()),
            &mut clock,
            || false,
            ReadyWait {
                timeout: Duration::from_secs(3),
                interval: Duration::from_millis(20),
                warmup: false,
            },
            |now| allow_restart(&mut crashes, now),
        );
        assert_eq!(outcome.phase, OmniPhase::Ready, "{}", outcome.message_zh);
        assert_eq!(outcome.endpoint, "http://127.0.0.1:9/v1");
        if let Some(mut io) = outcome.io {
            io.request_shutdown();
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline && io.try_exited().is_none() {
                if io.poll_line().as_deref() == Some(r#"{"event":"stopped"}"#) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        assert_eq!(fs::read(marker.join("config.json")).unwrap(), before);
        let _ = fs::remove_dir_all(&root);
    }

    fn mark_ready(sup: &OmniSupervisor) {
        sup.publish(
            0,
            &RunOutcome {
                phase: OmniPhase::Ready,
                endpoint: "http://127.0.0.1:9/v1".into(),
                model_name: "Qwen3-ASR-0.6B-hf".into(),
                message_zh: "就绪".into(),
                detail: String::new(),
                restarts: 0,
                io: None,
            },
        );
    }

    #[test]
    fn startup_exits_share_the_ready_crash_window() {
        let sup = OmniSupervisor::new();
        let mut spawns = 0usize;
        let mut clock = VirtualClock::new();
        let outcome = run_supervised(
            || {
                spawns += 1;
                let exit_before_ready = spawns <= 2;
                let lines = if exit_before_ready {
                    Vec::new()
                } else {
                    vec![
                        r#"{"event":"ready","host":"127.0.0.1","port":9,"model_name":"Qwen3-ASR-0.6B-hf"}"#,
                    ]
                };
                Ok(Box::new(ScriptIo::new(lines, exit_before_ready)) as Box<dyn OmniIo>)
            },
            |_endpoint, _model| HealthAnswer::Ready,
            |_e, _m| Ok(()),
            &mut clock,
            || false,
            ReadyWait {
                timeout: Duration::from_secs(30),
                interval: Duration::from_millis(100),
                warmup: false,
            },
            |now| sup.record_exit(0, now),
        );
        assert_eq!(spawns, 3);
        assert_eq!(outcome.phase, OmniPhase::Ready, "{}", outcome.message_zh);
        assert_eq!(sup.lock().crashes.len(), 2);
        sup.publish(0, &outcome);
        assert!(sup.native_ready());
        let mut child = ScriptIo::new(vec![], true);
        let pulse = sup.pulse_ready(0, &mut child, HealthAnswer::Ready, 1_000);
        assert!(matches!(pulse, ReadyPulse::GiveUp));
        assert_eq!(sup.snapshot().phase, OmniPhase::Failed);
        assert!(sup.snapshot().message_zh.contains("多次意外退出"));
        assert!(!sup.native_ready());
    }

    #[test]
    fn long_clock_does_not_drop_a_restart_exit_as_expired() {
        let sup = OmniSupervisor::new();
        let clock = VirtualClock::new();
        clock.jump_to(600_000);
        let stamp = clock.handle();
        let mut spawns = 0usize;
        sup.keep_alive(
            0,
            false,
            clock,
            || {
                spawns += 1;
                if spawns > 3 {
                    return Err("kept restarting past the crash limit".into());
                }
                if spawns == 3 {
                    stamp.store(601_000, Ordering::SeqCst);
                }
                let exit_during_startup = spawns == 2;
                let lines = if exit_during_startup {
                    Vec::new()
                } else {
                    vec![
                        r#"{"event":"ready","host":"127.0.0.1","port":9,"model_name":"Qwen3-ASR-0.6B-hf"}"#,
                    ]
                };
                Ok(Box::new(ScriptIo::new(lines, true)) as Box<dyn OmniIo>)
            },
            |_endpoint, _model| HealthAnswer::Ready,
            |_e, _m| Ok(()),
        );
        assert_eq!(spawns, 3, "a fresh clock at 0 would keep restarting");
        assert_eq!(sup.snapshot().phase, OmniPhase::Failed);
        assert!(sup.snapshot().message_zh.contains("多次意外退出"));
        assert!(!sup.native_ready());
        let stamps = sup.lock().crashes.clone();
        assert_eq!(stamps.len(), 3, "{stamps:?}");
        assert!(
            stamps.iter().all(|t| *t >= 600_000),
            "restart must not stamp 0 on a new clock: {stamps:?}"
        );
    }

    #[test]
    fn third_exit_after_ready_stops_restarting() {
        let sup = OmniSupervisor::new();
        for n in 0..3 {
            mark_ready(&sup);
            assert!(sup.native_ready());
            let mut child = ScriptIo::new(vec![], true);
            let pulse = sup.pulse_ready(0, &mut child, HealthAnswer::Ready, n * 1_000);
            assert!(!sup.native_ready());
            assert!(sup.snapshot().endpoint.is_empty());
            if n < 2 {
                assert!(
                    matches!(pulse, ReadyPulse::Restart),
                    "exit {n} should restart"
                );
                assert_eq!(sup.snapshot().phase, OmniPhase::Starting);
            } else {
                assert!(matches!(pulse, ReadyPulse::GiveUp));
                assert_eq!(sup.snapshot().phase, OmniPhase::Failed);
                assert!(sup.snapshot().message_zh.contains("多次意外退出"));
            }
        }
    }

    #[test]
    fn http_dead_while_the_child_is_alive_clears_ready() {
        let sup = OmniSupervisor::new();
        mark_ready(&sup);
        let mut child = ScriptIo::new(vec![], false);
        let pulse = sup.pulse_ready(0, &mut child, HealthAnswer::Waiting, 0);
        assert!(matches!(pulse, ReadyPulse::Restart));
        assert!(!sup.native_ready());
        assert_eq!(sup.snapshot().phase, OmniPhase::Starting);
        assert!(sup.snapshot().endpoint.is_empty());
        assert!(
            child.try_exited().is_none(),
            "a dead HTTP check must not reap a live child"
        );
    }

    #[test]
    fn idle_timeout_unloads_without_restarting_and_respects_busy_and_activity() {
        let sup = OmniSupervisor::new();
        sup.set_idle_unload(Some(Duration::from_secs(5)));
        mark_ready(&sup);
        sup.mark_ready_activity(0, 1_000);
        let mut child = ScriptIo::new(vec![], false);

        // Before timeout -> stays healthy.
        let p1 = sup.pulse_ready(0, &mut child, HealthAnswer::Ready, 5_000);
        assert!(matches!(p1, ReadyPulse::Healthy));
        assert!(sup.native_ready());

        // Touch resets timer.
        sup.touch_activity();
        let p2 = sup.pulse_ready(0, &mut child, HealthAnswer::Ready, 6_500);
        assert!(matches!(p2, ReadyPulse::Healthy));

        // Busy session never unloads even past timeout.
        sup.set_busy(true);
        let p3 = sup.pulse_ready(0, &mut child, HealthAnswer::Ready, 20_000);
        assert!(matches!(p3, ReadyPulse::Healthy));
        sup.set_busy(false);
        let p4 = sup.pulse_ready(0, &mut child, HealthAnswer::Ready, 20_500);
        assert!(matches!(p4, ReadyPulse::Healthy));

        // Once idle past 5_000 ms after release -> IdleUnload -> Stopped.
        let p5 = sup.pulse_ready(0, &mut child, HealthAnswer::Ready, 26_000);
        assert!(matches!(p5, ReadyPulse::IdleUnload));
        assert!(!sup.native_ready());
        assert_eq!(sup.snapshot().phase, OmniPhase::Stopped);
        assert_eq!(sup.snapshot().message_zh, "空闲已自动卸载");
    }
}
