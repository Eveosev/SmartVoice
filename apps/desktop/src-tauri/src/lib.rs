use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};

use smartvoice_core::stream_log_enabled;
use smartvoice_core::{
    build_catalog, capture_selected_text, catalog_query_offline, detect_hardware, host_info_for,
    known_key_names, model_status_for, preview_recording_sound as core_preview_sound,
    replace_selected_text, reset_abandoned_session_for, stop_without_engine_lock, AbandonedSession,
    AssistRequest, AssistResponse, BackendKind, BackendManager, BackendStatus, CatalogModel,
    DictationOutcome, DictationPhase, DownloadSnap, Drafted, EndpointView, Engine, EngineGuard,
    EngineLock, FallbackDecideReport, FallbackDecision, HardwareInfo, HostInfo, HotkeyAction,
    HotkeyEvent, ImportStrategy, LibraryImportReport, OmniSnapshot, Role, SessionControl, Settings,
    SystemOutputMute, TestReport, APP_NAME, BATCH_FALLBACK_NOTICE, FINAL_PASS_TIMEOUT,
    RECOGNITION_TIMEOUT_NOTICE, RECOVERY_NOTICE, STATUS_EVENT,
};
use smartvoice_hotkey::{DictationActivity, HotkeyWatcher};
use smartvoice_kb::{
    select_cards, CardCommandError, CardQuery, CorrectionEvent, DuplicateHit, EntityCard,
    ImportReport, RetrievalLogEntry,
};
use smartvoice_storage::HistoryRecord;
use smartvoice_storage::StoredEndpoint;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindowBuilder};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct AskCardInit {
    mode: String,
    selected_text: Option<String>,
}

struct AppState {
    engine: Arc<EngineLock>,
    /// Phase, live flag, and epoch. The hotkey pump and the watchdog use this
    /// instead of `engine`.
    control: Arc<SessionControl>,
    /// Microphone. A stuck engine mutex must not block the next press from recording.
    capture: Arc<Mutex<smartvoice_audio::AudioCapture>>,
    capture_view: smartvoice_audio::CaptureView,
    backends: Arc<BackendManager>,
    output_mute: SystemOutputMute,
    /// Same allocation as `Engine::settings_handle`. Not held across inference.
    settings: Arc<RwLock<Settings>>,
    /// Same allocation as `Engine::cards_handle`.
    cards: Arc<RwLock<Vec<EntityCard>>>,
    phase: Arc<RwLock<DictationPhase>>,
    models_dir: std::path::PathBuf,
    hotkeys: HotkeyWatcher,
    hotkey_presses: AtomicU64,
    background_hotkey_presses: AtomicU64,
    hotkey_releases: AtomicU64,
    level_epoch: AtomicU64,
    ask_init: Mutex<Option<AskCardInit>>,
}

/// UI commands give up instead of sitting behind warmup or capture start.
const ENGINE_LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(8);

fn lock_for<'a>(engine: &'a EngineLock, name: &'static str) -> Result<EngineGuard<'a>, String> {
    let waited = std::time::Instant::now();
    loop {
        match engine.try_lock(name) {
            Some(guard) => {
                let wait_ms = waited.elapsed().as_millis();
                if wait_ms >= 30 {
                    eprintln!("smartvoice: ui {name} engine lock wait_ms={wait_ms}");
                }
                return Ok(guard);
            }
            None => {
                if waited.elapsed() >= ENGINE_LOCK_WAIT {
                    eprintln!(
                        "smartvoice: t={} step=engine-lock-busy waiter={name} holder={} wait_ms={}",
                        desktop_ms(),
                        engine.holder_name(),
                        waited.elapsed().as_millis()
                    );
                    return Err("界面正忙，请再试一次".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }
}

async fn with_engine<T, F>(engine: Arc<EngineLock>, name: &'static str, f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&mut Engine) -> Result<T, String> + Send + 'static,
{
    let started = std::time::Instant::now();
    let out = tauri::async_runtime::spawn_blocking(move || {
        let mut engine = lock_for(&engine, name)?;
        f(&mut engine)
    })
    .await
    .map_err(|err| err.to_string())??;
    log_cmd(name, started);
    Ok(out)
}

#[derive(Clone, serde::Serialize)]
struct UiState {
    phase: DictationPhase,
    last_text: Option<String>,
    error: Option<String>,
    hotkey_ok: bool,
    #[serde(default)]
    applied_cards: Vec<String>,
}

fn ui(
    phase: DictationPhase,
    last_text: Option<String>,
    error: Option<String>,
    hotkey_ok: bool,
) -> UiState {
    UiState {
        phase,
        last_text,
        error,
        hotkey_ok,
        applied_cards: Vec::new(),
    }
}

/// Routine command timings. Hidden unless `RUST_LOG` asks for `debug` or `trace`.
fn log_cmd(name: &str, started: std::time::Instant) {
    if !cmd_timing_enabled() {
        return;
    }
    eprintln!(
        "smartvoice: {name} took {}ms",
        started.elapsed().as_millis()
    );
}

fn cmd_timing_enabled() -> bool {
    std::env::var("RUST_LOG")
        .map(|raw| cmd_timing_requested(&raw))
        .unwrap_or(false)
}

fn cmd_timing_requested(raw: &str) -> bool {
    raw.split(',').any(|part| {
        let level = part
            .rsplit_once('=')
            .map(|(_, level)| level)
            .unwrap_or(part)
            .trim();
        level.eq_ignore_ascii_case("debug") || level.eq_ignore_ascii_case("trace")
    })
}

fn emit_kb(app: &AppHandle, reason: &str) {
    let _ = app.emit("kb-changed", serde_json::json!({ "reason": reason }));
}

fn emit_state(app: &AppHandle, extra: Option<UiState>) {
    let state = extra.unwrap_or_else(|| {
        let guard = app.state::<AppState>();
        let phase = guard.control.phase();
        ui(phase, None, None, guard.hotkeys.is_listening())
    });
    *app.state::<AppState>()
        .phase
        .write()
        .unwrap_or_else(|err| err.into_inner()) = state.phase.clone();
    if stream_log_enabled() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or(0);
        eprintln!(
            "smartvoice: t={t} step=overlay phase={:?} error={}",
            state.phase,
            state.error.as_deref().unwrap_or("")
        );
    }
    let _ = app.emit("dictation-state", state);
}

fn emit_session_state(app: &AppHandle, epoch: u64, state: UiState) {
    let control = Arc::clone(&app.state::<AppState>().control);
    let phase = state.phase.clone();
    control.with_epoch(epoch, &phase, || emit_state(app, Some(state)));
}

/// Restore the main window. Not used by the hotkey tap or the dictation worker.
fn show_main(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

/// Window flags for the recording HUD. `setup` runs on the main thread.
/// The dictation worker must not call AppKit, TSM, or HIToolbox.
fn configure_overlay(app: &AppHandle) {
    let Some(overlay) = app.get_webview_window("overlay") else {
        return;
    };
    let _ = overlay.set_focusable(false);
    let _ = overlay.set_always_on_top(true);
    let _ = overlay.set_visible_on_all_workspaces(true);
    let _ = overlay.set_skip_taskbar(true);
    let _ = overlay.set_shadow(false);
}

/// Order the HUD above the foreground app without making SmartVoice key.
#[tauri::command]
async fn show_recording_overlay(window: tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "overlay" {
        return Err("expected recording overlay".into());
    }
    #[cfg(target_os = "macos")]
    {
        let (done, mut result) = tauri::async_runtime::channel(1);
        let hud = window.clone();
        window
            .run_on_main_thread(move || {
                let _ = done.try_send(order_overlay_front(&hud));
            })
            .map_err(|e| e.to_string())?;
        result.recv().await.ok_or("overlay closed")?
    }
    #[cfg(not(target_os = "macos"))]
    window.show().map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn order_overlay_front(window: &tauri::WebviewWindow) -> Result<(), String> {
    use objc2_app_kit::{NSStatusWindowLevel, NSWindow, NSWindowCollectionBehavior as Behavior};
    // Called on the AppKit thread while the webview still owns this NSWindow.
    let ptr = window.ns_window().map_err(|e| e.to_string())?;
    let overlay = unsafe { (ptr as *const NSWindow).as_ref() }.ok_or("missing overlay window")?;
    let mut behavior = overlay.collectionBehavior();
    behavior.remove(
        Behavior::MoveToActiveSpace | Behavior::FullScreenPrimary | Behavior::FullScreenNone,
    );
    behavior.insert(Behavior::CanJoinAllSpaces | Behavior::FullScreenAuxiliary);
    overlay.setCollectionBehavior(behavior);
    overlay.setHidesOnDeactivate(false);
    overlay.setLevel(NSStatusWindowLevel);
    overlay.orderFrontRegardless();
    Ok(())
}

#[derive(serde::Serialize)]
struct HotkeyStatus {
    listener: &'static str,
    key: Option<String>,
    presses: u64,
    background_presses: u64,
    releases: u64,
}

#[tauri::command]
async fn hotkey_status(state: State<'_, AppState>) -> Result<HotkeyStatus, String> {
    let listener = match (
        state.hotkeys.is_listening(),
        cfg!(target_os = "macos") && HotkeyWatcher::probe().is_err(),
    ) {
        (true, true) => "access_unconfirmed",
        (false, true) => "permission_required",
        (true, false) => "listening",
        (false, false) => "starting",
    };
    let key = state
        .hotkeys
        .bindings()
        .into_iter()
        .find(|binding| binding.action == HotkeyAction::Dictation)
        .map(|binding| binding.key);
    Ok(HotkeyStatus {
        listener,
        key,
        presses: state.hotkey_presses.load(Ordering::Relaxed),
        background_presses: state.background_hotkey_presses.load(Ordering::Relaxed),
        releases: state.hotkey_releases.load(Ordering::Relaxed),
    })
}

#[tauri::command]
async fn request_hotkey_access() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        // Register SmartVoice with TCC even on a first install. A repeated
        // request may return immediately without showing a system prompt.
        HotkeyWatcher::request_input_monitoring();
        let status = std::process::Command::new("/usr/bin/open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent")
            .status()
            .map_err(|err| format!("无法打开系统设置（{err}）"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("系统设置未打开（{status}）"))
        }
    }
    #[cfg(not(target_os = "macos"))]
    Err("输入监控设置仅适用于 macOS".into())
}

fn desktop_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0)
}

fn begin_locked(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.control.is_recovering() {
        emit_state(
            app,
            Some(ui(
                state.control.phase(),
                None,
                Some(RECOVERY_NOTICE.into()),
                true,
            )),
        );
        return Err(RECOVERY_NOTICE.into());
    }
    if let Some(mut engine) = state
        .engine
        .try_lock_for("begin", std::time::Duration::from_millis(200))
    {
        if let Err(err) = engine.begin_dictation() {
            let message = err.to_string();
            let missing_mic = message.contains("no input device");
            if missing_mic && !matches!(engine.phase(), DictationPhase::Recording) {
                engine.set_phase(DictationPhase::Recording);
                engine.set_session_live(true);
            }
            if !missing_mic {
                eprintln!(
                    "smartvoice: t={} step=begin-dictation result=err reason={message}",
                    desktop_ms()
                );
                return Err(message);
            }
            eprintln!(
                "smartvoice: t={} step=begin-dictation result=ok phase=Recording mic=absent",
                desktop_ms()
            );
        } else {
            eprintln!(
                "smartvoice: t={} step=begin-dictation result=ok phase=Recording",
                desktop_ms()
            );
        }
        let epoch = state.control.epoch();
        drop(engine);
        emit_session_state(
            app,
            epoch,
            ui(
                DictationPhase::Recording,
                None,
                None,
                state.hotkeys.is_listening(),
            ),
        );
        spawn_level_pump(app);
        return Ok(());
    }
    eprintln!(
        "smartvoice: t={} step=engine-lock-busy waiter=begin holder={} wait_ms=200",
        desktop_ms(),
        state.engine.holder_name()
    );
    emit_state(
        app,
        Some(ui(
            state.control.phase(),
            None,
            Some(RECOVERY_NOTICE.into()),
            state.hotkeys.is_listening(),
        )),
    );
    Err(RECOVERY_NOTICE.into())
}

/// `audio://level` at ~30 Hz while the phase stays `recording`.
fn spawn_level_pump(app: &AppHandle) {
    let epoch = {
        let state = app.state::<AppState>();
        state.level_epoch.fetch_add(1, Ordering::Relaxed) + 1
    };
    let app = app.clone();
    std::thread::Builder::new()
        .name("smartvoice-level".into())
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(33));
            let state = app.state::<AppState>();
            if state.level_epoch.load(Ordering::Relaxed) != epoch {
                break;
            }
            if !matches!(state.control.phase(), DictationPhase::Recording) {
                break;
            }
            let level = state
                .capture
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .level();
            let partials = state
                .engine
                .try_lock("level")
                .map(|engine| engine.take_partials())
                .unwrap_or_default();
            let _ = app.emit("audio://level", level);
            for partial in partials {
                let _ = app.emit("dictation-partial", partial);
            }
        })
        .expect("level pump");
}

fn spawn_recovery(app: &AppHandle, abandoned: AbandonedSession) {
    let app = app.clone();
    std::thread::Builder::new()
        .name("smartvoice-recovery".into())
        .spawn(move || {
            let state = app.state::<AppState>();
            state.output_mute.restore_after_recording();
            if let Err(err) =
                stop_without_engine_lock(&state.control, &state.capture, abandoned.epoch)
            {
                eprintln!(
                    "smartvoice: step=recovery-capture-error epoch={} error={err}",
                    abandoned.epoch
                );
                return;
            }
            while !state
                .capture
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .device_released()
            {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            // These calls may block on the backend, but never own the Engine mutex.
            state.backends.abandon_stuck_asr();
            state.backends.set_dictation_live(false);
            loop {
                if let Some(mut engine) = state.engine.try_lock("recovery") {
                    engine.finish_abandon(abandoned.epoch);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            eprintln!(
                "smartvoice: step=recovery-complete epoch={}",
                abandoned.epoch
            );
        })
        .expect("recovery");
}

fn spawn_final_watch(app: &AppHandle, epoch: u64) -> Arc<AtomicBool> {
    let finished = Arc::new(AtomicBool::new(false));
    let finished_flag = Arc::clone(&finished);
    let watch_app = app.clone();
    std::thread::Builder::new()
        .name("smartvoice-final-budget".into())
        .spawn(move || {
            std::thread::sleep(FINAL_PASS_TIMEOUT + std::time::Duration::from_secs(5));
            let already = finished_flag.swap(true, Ordering::SeqCst);
            eprintln!(
                "smartvoice: t={} step=watchdog-fired already_finished={}",
                desktop_ms(),
                u8::from(already)
            );
            if already {
                return;
            }
            // Phase, live, and epoch do not take the engine mutex. The overlay
            // matches that reset even when whisper_full still holds the mutex.
            let state = watch_app.state::<AppState>();
            let Some(abandoned) = reset_abandoned_session_for(&state.control, epoch) else {
                return;
            };
            emit_session_state(
                &watch_app,
                abandoned.epoch,
                ui(
                    abandoned.phase.clone(),
                    None,
                    Some(abandoned.error.to_string()),
                    state.hotkeys.is_listening(),
                ),
            );
            spawn_recovery(&watch_app, abandoned);
        })
        .expect("final budget");
    finished
}

fn fail_session(
    app: &AppHandle,
    epoch: u64,
    hotkey_ok: bool,
    finished: &AtomicBool,
    message: String,
) -> Result<DictationOutcome, String> {
    finished.store(true, Ordering::SeqCst);
    let state = app.state::<AppState>();
    // A commit failure owns completion; release it before abandoning this epoch.
    state.control.release_completion(epoch);
    let Some(abandoned) = reset_abandoned_session_for(&state.control, epoch) else {
        emit_session_state(
            app,
            epoch,
            ui(DictationPhase::Idle, None, Some(message.clone()), hotkey_ok),
        );
        return Err(message);
    };
    emit_session_state(
        app,
        abandoned.epoch,
        ui(DictationPhase::Idle, None, Some(message.clone()), hotkey_ok),
    );
    spawn_recovery(app, abandoned);
    Err(message)
}

fn publish_outcome(
    app: &AppHandle,
    epoch: u64,
    out: DictationOutcome,
    hotkey_ok: bool,
) -> DictationOutcome {
    let history_id = out.record.id.clone();
    let applied_cards = app
        .state::<AppState>()
        .engine
        .try_lock("reader")
        .and_then(|engine| engine.retrieval_debug(&history_id).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.action == "rewrite" || row.action == "inject")
        .map(|row| row.surface)
        .collect();
    let notice = out.notice.clone();
    let stream_note = notice.as_deref() == Some(BATCH_FALLBACK_NOTICE);
    emit_session_state(
        app,
        epoch,
        UiState {
            phase: DictationPhase::Idle,
            last_text: if notice.is_some() && !stream_note {
                None
            } else {
                Some(out.record.refined_text.clone())
            },
            error: notice,
            hotkey_ok,
            applied_cards,
        },
    );
    out
}

fn finish_locked(app: &AppHandle) -> Result<DictationOutcome, String> {
    let state = app.state::<AppState>();
    let hotkey_ok = state.hotkeys.is_listening();
    let epoch = state
        .control
        .claim_release(&state.capture_view)
        .ok_or_else(|| "not recording".to_string())?;
    eprintln!("smartvoice: step=input-disabled epoch={epoch}");
    let finished = spawn_final_watch(app, epoch);
    emit_session_state(
        app,
        epoch,
        ui(DictationPhase::Transcribing, None, None, hotkey_ok),
    );
    let drafted = match state.engine.prepare_release(epoch) {
        Ok(drafted) => drafted,
        Err(err) => {
            return fail_session(app, epoch, hotkey_ok, &finished, err.to_string());
        }
    };
    let job = match drafted {
        Drafted::Done(out) => {
            finished.store(true, Ordering::SeqCst);
            if state.control.is_current(epoch) {
                return Ok(publish_outcome(app, epoch, out, hotkey_ok));
            }
            return Ok(out);
        }
        Drafted::Ready(job) => job,
    };
    let Some(mut engine) = state
        .engine
        .try_lock_for("finish-prepare", std::time::Duration::from_millis(200))
    else {
        return fail_session(app, epoch, hotkey_ok, &finished, RECOVERY_NOTICE.into());
    };
    if !state.control.is_current(epoch) {
        return Err(RECOGNITION_TIMEOUT_NOTICE.into());
    }
    if engine.scripted_decode() {
        if !state.control.claim_completion(epoch) {
            return Err(RECOGNITION_TIMEOUT_NOTICE.into());
        }
        let app_clone = app.clone();
        let result = engine.run_prepared_job(job, move |received, total| {
            emit_session_state(
                &app_clone,
                epoch,
                ui(
                    DictationPhase::Downloading { received, total },
                    None,
                    None,
                    true,
                ),
            );
        });
        drop(engine);
        finished.store(true, Ordering::SeqCst);
        return match result {
            Ok(out) => Ok(publish_outcome(app, epoch, out, hotkey_ok)),
            Err(err) => fail_session(app, epoch, hotkey_ok, &finished, err.to_string()),
        };
    }
    drop(engine);
    eprintln!(
        "smartvoice: t={} step=finish-execute-enter epoch={epoch}",
        desktop_ms()
    );
    let app_clone = app.clone();
    let run = job.execute(move |received, total| {
        if app_clone.state::<AppState>().control.is_current(epoch) {
            emit_session_state(
                &app_clone,
                epoch,
                ui(
                    DictationPhase::Downloading { received, total },
                    None,
                    None,
                    true,
                ),
            );
        }
    });
    // Runtime release can wait on native work. Keep it outside Engine, with
    // the watchdog still eligible to replace that runtime.
    if app.state::<AppState>().control.is_current(epoch) {
        job.finish_backend();
    }
    eprintln!(
        "smartvoice: t={} step=finish-execute-return epoch={epoch}",
        desktop_ms()
    );
    let state = app.state::<AppState>();
    if finished.load(Ordering::SeqCst) || !state.control.is_current(epoch) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or(0);
        eprintln!("smartvoice: t={t} step=final-late-return epoch={epoch} ignored=1");
        return Ok(DictationOutcome {
            record: HistoryRecord {
                id: String::new(),
                mode: "voice_transcript".into(),
                transcript: String::new(),
                refined_text: String::new(),
                duration_ms: 0,
                audio_path: None,
                model: None,
                created_at: 0,
            },
            injected: false,
            notice: Some(RECOGNITION_TIMEOUT_NOTICE.to_string()),
        });
    }
    let Some(mut engine) = state
        .engine
        .try_lock_for("finish-commit", std::time::Duration::from_millis(200))
    else {
        return fail_session(app, epoch, hotkey_ok, &finished, RECOVERY_NOTICE.into());
    };
    let result = engine.finish_job_epoch(epoch, job, run);
    drop(engine);
    finished.store(true, Ordering::SeqCst);
    match result {
        Ok(out) => Ok(publish_outcome(app, epoch, out, hotkey_ok)),
        Err(err) => fail_session(app, epoch, hotkey_ok, &finished, err.to_string()),
    }
}

#[tauri::command(rename_all = "snake_case")]
async fn get_settings(state: State<'_, AppState>) -> Result<Settings, String> {
    // The engine publishes its sanitized snapshot on open and after each save.
    Ok(state
        .settings
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .clone())
}

#[tauri::command(rename_all = "snake_case")]
async fn save_settings(app: AppHandle, settings: Settings) -> Result<(), String> {
    let engine = Arc::clone(&app.state::<AppState>().engine);
    let binding = with_engine(engine, "save_settings", move |engine| {
        engine
            .save_settings(settings)
            .map_err(|err| err.to_string())?;
        Ok(engine.hotkey_binding())
    })
    .await?;
    app.state::<AppState>().hotkeys.set_bindings(vec![binding]);
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn list_history(state: State<'_, AppState>) -> Result<Vec<HistoryRecord>, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "list_history", |engine| {
        engine.list_history(100).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn list_mics() -> Result<Vec<smartvoice_audio::AudioDeviceInfo>, String> {
    let started = std::time::Instant::now();
    let mics = tauri::async_runtime::spawn_blocking(|| {
        smartvoice_audio::list_input_devices().map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())??;
    log_cmd("list_mics", started);
    Ok(mics)
}

#[tauri::command(rename_all = "snake_case")]
fn list_models() -> Vec<smartvoice_asr::ModelSpec> {
    Engine::list_models()
}

#[tauri::command(rename_all = "snake_case")]
fn list_hotkeys() -> Vec<String> {
    known_key_names().iter().map(|s| (*s).to_string()).collect()
}

#[tauri::command(rename_all = "snake_case")]
async fn get_phase(state: State<'_, AppState>) -> Result<UiState, String> {
    let control = Arc::clone(&state.control);
    let phase_snap = Arc::clone(&state.phase);
    let hotkey_ok = state.hotkeys.is_listening();
    tauri::async_runtime::spawn_blocking(move || {
        let phase = control.phase();
        *phase_snap.write().unwrap_or_else(|err| err.into_inner()) = phase.clone();
        Ok(ui(phase, None, None, hotkey_ok))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
async fn model_status(state: State<'_, AppState>) -> Result<smartvoice_asr::ModelStatus, String> {
    let engine = Arc::clone(&state.engine);
    let settings = Arc::clone(&state.settings);
    let models_dir = state.models_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(engine) = engine.try_lock("reader") {
            return engine.model_status().map_err(|err| err.to_string());
        }
        let settings = settings.read().unwrap_or_else(|err| err.into_inner());
        model_status_for(&settings, &models_dir).map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
async fn begin_dictation(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || begin_locked(&app))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
async fn finish_dictation(app: AppHandle) -> Result<DictationOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || finish_locked(&app))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
async fn ensure_model(app: AppHandle) -> Result<smartvoice_asr::ModelStatus, String> {
    let engine = Arc::clone(&app.state::<AppState>().engine);
    tauri::async_runtime::spawn_blocking(move || {
        let mut engine = lock_for(&engine, "ensure_model")?;
        engine
            .ensure_model(|received, total| {
                let _ = app.emit(
                    "dictation-state",
                    ui(
                        DictationPhase::Downloading { received, total },
                        None,
                        None,
                        true,
                    ),
                );
            })
            .map_err(|err| err.to_string())?;
        engine.model_status().map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
async fn list_cards(
    state: State<'_, AppState>,
    search: Option<String>,
    project_id: Option<String>,
    limit: Option<u32>,
) -> Result<Vec<EntityCard>, String> {
    let engine = Arc::clone(&state.engine);
    let snap = Arc::clone(&state.cards);
    let query = CardQuery {
        search,
        project_id,
        include_deleted: false,
        limit: limit.unwrap_or(200),
    };
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(engine) = engine.try_lock("reader") {
            return engine.list_cards(query).map_err(|err| err.to_string());
        }
        let cards = snap.read().unwrap_or_else(|err| err.into_inner());
        Ok(select_cards(&cards, &query))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
async fn upsert_card(app: AppHandle, card: EntityCard) -> Result<EntityCard, CardCommandError> {
    let engine = Arc::clone(&app.state::<AppState>().engine);
    let saved = tauri::async_runtime::spawn_blocking(move || {
        let mut engine = engine.lock_traced("upsert-card");
        match engine.upsert_card(card) {
            Ok(saved) => Ok(saved),
            Err(smartvoice_core::CoreError::Kb(err)) => Err(CardCommandError::from(err)),
            Err(err) => Err(CardCommandError::Other {
                message: err.to_string(),
            }),
        }
    })
    .await
    .map_err(|err| CardCommandError::Other {
        message: err.to_string(),
    })??;
    emit_kb(&app, "upsert");
    Ok(saved)
}

#[tauri::command(rename_all = "snake_case")]
async fn find_duplicate_card(
    state: State<'_, AppState>,
    name: String,
    aliases: Vec<String>,
    misrecognitions: Vec<String>,
    exclude_id: Option<String>,
) -> Result<Option<DuplicateHit>, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "find_duplicate_card", move |engine| {
        engine
            .find_duplicate_card(&name, &aliases, &misrecognitions, exclude_id.as_deref())
            .map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn delete_card(app: AppHandle, id: String) -> Result<(), String> {
    let engine = Arc::clone(&app.state::<AppState>().engine);
    with_engine(engine, "delete_card", move |engine| {
        engine.delete_card(&id).map_err(|err| err.to_string())
    })
    .await?;
    emit_kb(&app, "delete");
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn import_cards_csv(app: AppHandle, csv: String) -> Result<ImportReport, String> {
    let engine = Arc::clone(&app.state::<AppState>().engine);
    let report = with_engine(engine, "import_cards_csv", move |engine| {
        engine.import_cards_csv(&csv).map_err(|err| err.to_string())
    })
    .await?;
    emit_kb(&app, "import");
    Ok(report)
}

#[tauri::command(rename_all = "snake_case")]
async fn export_cards_csv(state: State<'_, AppState>) -> Result<String, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "export_cards_csv", |engine| {
        engine.export_cards_csv().map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command]
async fn confirm_correction(app: AppHandle, id: i64) -> Result<(), String> {
    let engine = Arc::clone(&app.state::<AppState>().engine);
    with_engine(engine, "confirm_correction", move |engine| {
        engine.confirm_correction(id).map_err(|err| err.to_string())
    }).await?;
    emit_kb(&app, "learn");
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn update_history_text(
    app: AppHandle,
    history_id: String,
    new_text: String,
) -> Result<Option<CorrectionEvent>, String> {
    let engine = Arc::clone(&app.state::<AppState>().engine);
    let ev = with_engine(engine, "update_history_text", move |engine| {
        engine
            .update_history_text(&history_id, &new_text)
            .map_err(|err| err.to_string())
    })
    .await?;
    if ev.is_some() {
        emit_kb(&app, "learn");
    }
    Ok(ev)
}

#[tauri::command(rename_all = "snake_case")]
async fn add_term_to_dictionary(
    app: AppHandle,
    surface: String,
    card_id: Option<String>,
) -> Result<EntityCard, String> {
    let engine = Arc::clone(&app.state::<AppState>().engine);
    let card = with_engine(engine, "add_term_to_dictionary", move |engine| {
        engine
            .add_term_to_dictionary(&surface, card_id.as_deref())
            .map_err(|err| err.to_string())
    })
    .await?;
    emit_kb(&app, "upsert");
    Ok(card)
}

#[tauri::command(rename_all = "snake_case")]
async fn retrieval_debug(
    state: State<'_, AppState>,
    history_id: String,
) -> Result<Vec<RetrievalLogEntry>, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "retrieval_debug", move |engine| {
        engine
            .retrieval_debug(&history_id)
            .map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn reject_retrieval(
    app: AppHandle,
    history_id: String,
    card_id: String,
) -> Result<(), String> {
    let engine = Arc::clone(&app.state::<AppState>().engine);
    with_engine(engine, "reject_retrieval", move |engine| {
        engine
            .reject_retrieval(&history_id, &card_id)
            .map_err(|err| err.to_string())
    })
    .await?;
    emit_kb(&app, "learn");
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn undo_rewrite(app: AppHandle, history_id: String) -> Result<(), String> {
    let engine = Arc::clone(&app.state::<AppState>().engine);
    with_engine(engine, "undo_rewrite", move |engine| {
        engine
            .undo_rewrite(&history_id)
            .map_err(|err| err.to_string())
    })
    .await?;
    emit_kb(&app, "learn");
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn backend_status(
    state: State<'_, AppState>,
    role: Option<Role>,
) -> Result<Vec<BackendStatus>, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "backend_status", move |engine| {
        Ok(engine.backend_statuses(role))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn backend_detect_hardware() -> HardwareInfo {
    tauri::async_runtime::spawn_blocking(detect_hardware)
        .await
        .unwrap_or_else(|_| detect_hardware())
}

#[tauri::command(rename_all = "snake_case")]
async fn backend_prepare(state: State<'_, AppState>, role: Role) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "backend_prepare", move |engine| {
        engine.backend_prepare(role).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn backend_unload(state: State<'_, AppState>, role: Role) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "backend_unload", move |engine| {
        engine.backend_unload(role).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn backend_retry_now(state: State<'_, AppState>, role: Role) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "backend_retry_now", move |engine| {
        engine
            .backend_retry_now(role)
            .map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn backend_test_connection(
    state: State<'_, AppState>,
    kind: BackendKind,
    endpoint: String,
    api_key: Option<String>,
    model: String,
    allow_cloud: bool,
) -> Result<TestReport, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "backend_test_connection", move |engine| {
        Ok(
            engine.backend_test_connection(
                kind,
                &endpoint,
                api_key.as_deref(),
                &model,
                allow_cloud,
            ),
        )
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn backend_fallback_decide(
    state: State<'_, AppState>,
    role: Role,
    decision: FallbackDecision,
    remember: bool,
) -> Result<FallbackDecideReport, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "backend_fallback_decide", move |engine| {
        engine
            .backend_fallback_decide(role, decision, remember)
            .map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn backend_switch(
    state: State<'_, AppState>,
    role: Role,
    kind: BackendKind,
    model: String,
    endpoint: Option<String>,
    api_key: Option<String>,
) -> Result<BackendStatus, String> {
    // Secrets go through save_settings into the keychain. Never log the value.
    drop(api_key);
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "backend_switch", move |engine| {
        engine
            .backend_switch(role, kind, model, endpoint)
            .map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn host_info(state: State<'_, AppState>) -> Result<HostInfo, String> {
    let engine = Arc::clone(&state.engine);
    let settings = Arc::clone(&state.settings);
    let models_dir = state.models_dir.clone();
    let started = std::time::Instant::now();
    let info = tauri::async_runtime::spawn_blocking(move || {
        if let Some(engine) = engine.try_lock("reader") {
            return engine.host_info();
        }
        let settings = settings.read().unwrap_or_else(|err| err.into_inner());
        host_info_for(&settings, &models_dir)
    })
    .await
    .map_err(|err| err.to_string())?;
    log_cmd("host_info", started);
    Ok(info)
}

#[tauri::command(rename_all = "snake_case")]
async fn model_catalog(state: State<'_, AppState>) -> Result<Vec<CatalogModel>, String> {
    let engine = Arc::clone(&state.engine);
    let settings = Arc::clone(&state.settings);
    let models_dir = state.models_dir.clone();
    let started = std::time::Instant::now();
    let rows = tauri::async_runtime::spawn_blocking(move || {
        if let Some(engine) = engine.try_lock("reader") {
            return engine.model_catalog();
        }
        let settings = settings.read().unwrap_or_else(|err| err.into_inner());
        build_catalog(catalog_query_offline(&settings, &models_dir))
    })
    .await
    .map_err(|err| err.to_string())?;
    log_cmd("model_catalog", started);
    Ok(rows)
}

#[tauri::command(rename_all = "snake_case")]
async fn omni_status(state: State<'_, AppState>) -> Result<OmniSnapshot, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "omni_status", |engine| Ok(engine.omni_status())).await
}

#[tauri::command(rename_all = "snake_case")]
async fn start_model(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "start_model", move |engine| {
        engine.start_model(&id).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn stop_model(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "stop_model", move |engine| {
        engine.stop_model(&id).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn reload_model(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "reload_model", move |engine| {
        engine.reload_model(&id).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn set_default_model(
    state: State<'_, AppState>,
    service: String,
    id: String,
) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "set_default_model", move |engine| {
        engine
            .set_default_model(&service, &id)
            .map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn delete_model(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "delete_model", move |engine| {
        engine.delete_model_file(&id).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn verify_model(app: AppHandle, id: String) -> Result<smartvoice_asr::ModelStatus, String> {
    let started = std::time::Instant::now();
    let engine = Arc::clone(&app.state::<AppState>().engine);
    let target = tauri::async_runtime::spawn_blocking(move || {
        lock_for(&engine, "verify_model")?
            .verify_target(&id)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())??;
    let hashed = tauri::async_runtime::spawn_blocking(move || {
        let result = smartvoice_asr::check_existing(&target.path, &target.spec);
        (target, result)
    })
    .await
    .map_err(|err| err.to_string())?;
    let (target, result) = hashed;
    let ok = result.is_ok();
    let filename = target
        .spec
        .filename
        .clone()
        .unwrap_or_else(|| format!("{}.bin", target.id));
    let status = smartvoice_asr::ModelStatus {
        id: target.id.clone(),
        path: target.path,
        present: true,
        verified: ok,
        filename,
        source: target.source,
    };
    let engine = Arc::clone(&app.state::<AppState>().engine);
    let noted = target.id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        lock_for(&engine, "verify_model")?.note_verified(&noted, ok);
        Ok::<(), String>(())
    })
    .await
    .map_err(|err| err.to_string())??;
    log_cmd("verify_model", started);
    result.map_err(|err| err.to_string())?;
    Ok(status)
}

#[tauri::command(rename_all = "snake_case")]
async fn download_model(app: AppHandle, id: String) -> Result<(), String> {
    // Only manifest entries can supply a page; do not pass repository HTML to the file downloader.
    if let Some(page) = smartvoice_asr::find_model(&id).and_then(|spec| spec.download_page) {
        return tauri::async_runtime::spawn_blocking(move || open_model_download_page(&page))
            .await
            .map_err(|err| err.to_string())?;
    }
    let engine = Arc::clone(&app.state::<AppState>().engine);
    tauri::async_runtime::spawn_blocking(move || {
        let engine = lock_for(&engine, "download_model")?;
        engine
            .spawn_download(&id, move |snap: DownloadSnap| {
                if snap.state == "done" {
                    if let Some(engine) = app.state::<AppState>().engine.try_lock("download-done") {
                        engine.mark_verified(&snap.id);
                    }
                }
                let _ = app.emit("model-download", snap);
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn open_model_reference(id: String, quality: bool) -> Result<(), String> {
    let entry = smartvoice_core::model_index().get(&id).ok_or("未知模型")?;
    let page = if quality {
        &entry.quality_source
    } else {
        &entry.model_url
    };
    tauri::async_runtime::spawn_blocking(move || open_model_download_page(page))
        .await
        .map_err(|err| err.to_string())?
}

fn open_model_download_page(page: &str) -> Result<(), String> {
    if !page.starts_with("https://arxiv.org/")
        && !page.starts_with("https://github.com/")
        && !page.starts_with("https://huggingface.co/")
        && !page.starts_with("https://ollama.com/library/")
    {
        return Err("模型下载页面地址无效".into());
    }
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "linux")]
    let mut command = std::process::Command::new("xdg-open");
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = std::process::Command::new("rundll32.exe");
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    let status = command
        .arg(page)
        .status()
        .map_err(|err| format!("无法打开模型下载页面：{err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("无法打开模型下载页面：{status}"))
    }
}

#[tauri::command(rename_all = "snake_case")]
async fn pause_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "pause_download", move |engine| {
        engine.pause_download(&id).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn partial_downloads(
    state: State<'_, AppState>,
) -> Result<Vec<smartvoice_asr::PartialDownload>, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "partial_downloads", |engine| {
        Ok(engine.partial_downloads())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn clear_partial_downloads(state: State<'_, AppState>) -> Result<usize, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "clear_partial_downloads", |engine| {
        engine
            .clear_partial_downloads()
            .map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn list_endpoints(
    app: AppHandle,
    service: Option<String>,
) -> Result<Vec<EndpointView>, String> {
    let engine = Arc::clone(&app.state::<AppState>().engine);
    let started = std::time::Instant::now();
    let (views, missing, probes) = tauri::async_runtime::spawn_blocking(move || {
        let engine = lock_for(&engine, "list_endpoints")?;
        let views = engine.list_endpoints(service.as_deref());
        let (missing, probes) = engine.endpoint_followup();
        Ok::<_, String>((views, missing, probes))
    })
    .await
    .map_err(|err| err.to_string())??;
    log_cmd("list_endpoints", started);
    spawn_endpoint_refresh(&app, missing, probes);
    Ok(views)
}

fn spawn_endpoint_refresh(app: &AppHandle, missing: Vec<String>, probes: Vec<String>) {
    if missing.is_empty() && probes.is_empty() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if !missing.is_empty() {
            let secrets = app
                .state::<AppState>()
                .engine
                .try_lock("endpoint-secrets")
                .map(|engine| engine.secrets_handle());
            if let Some(secrets) = secrets {
                let accounts = missing;
                let pairs = tauri::async_runtime::spawn_blocking(move || {
                    accounts
                        .into_iter()
                        .map(|account| {
                            let value = secrets
                                .get(&account)
                                .ok()
                                .flatten()
                                .filter(|item| !item.is_empty());
                            (account, value)
                        })
                        .collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
                if let Some(engine) = app.state::<AppState>().engine.try_lock("endpoint-remember") {
                    engine.remember_secrets(&pairs);
                    let _ = app.emit("endpoints-updated", engine.list_endpoints(None));
                }
            }
        }
        for id in probes {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let job = {
                    let state = app.state::<AppState>();
                    let Some(engine) = state.engine.try_lock("probe-job") else {
                        return;
                    };
                    let Ok(job) = engine.probe_job(&id) else {
                        return;
                    };
                    job
                };
                let report = tauri::async_runtime::spawn_blocking(move || {
                    let started = std::time::Instant::now();
                    let report = smartvoice_core::BackendManager::probe_saved(
                        job.llm,
                        job.kind,
                        &job.base_url,
                        job.secret.as_deref(),
                        &job.remote_model,
                        job.allow_cloud,
                        std::time::Duration::from_secs(2),
                    );
                    log_cmd("test_endpoint", started);
                    report
                })
                .await;
                let Ok(report) = report else {
                    return;
                };
                if let Some(engine) = app.state::<AppState>().engine.try_lock("store-probe") {
                    if engine.store_probe(&id, &report).is_ok() {
                        let _ = app.emit("endpoints-updated", engine.list_endpoints(None));
                    }
                }
            });
        }
    });
}

#[tauri::command(rename_all = "snake_case")]
async fn upsert_endpoint(
    state: State<'_, AppState>,
    endpoint: StoredEndpoint,
) -> Result<EndpointView, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "upsert_endpoint", move |engine| {
        engine
            .upsert_endpoint(endpoint)
            .map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn delete_endpoint(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "delete_endpoint", move |engine| {
        engine.delete_endpoint(&id).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn set_endpoint_secret(
    state: State<'_, AppState>,
    id: String,
    secret: String,
) -> Result<EndpointView, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "set_endpoint_secret", move |engine| {
        engine
            .set_endpoint_secret(&id, &secret)
            .map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn test_endpoint(app: AppHandle, id: String) -> Result<EndpointView, String> {
    let started = std::time::Instant::now();
    let engine = Arc::clone(&app.state::<AppState>().engine);
    let probe_id = id.clone();
    let job = tauri::async_runtime::spawn_blocking(move || {
        lock_for(&engine, "test_endpoint")?
            .probe_job(&probe_id)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())??;
    let report = tauri::async_runtime::spawn_blocking(move || {
        smartvoice_core::BackendManager::probe_saved(
            job.llm,
            job.kind,
            &job.base_url,
            job.secret.as_deref(),
            &job.remote_model,
            job.allow_cloud,
            std::time::Duration::from_secs(2),
        )
    })
    .await
    .map_err(|err| err.to_string())?;
    let engine = Arc::clone(&app.state::<AppState>().engine);
    let view = tauri::async_runtime::spawn_blocking(move || {
        lock_for(&engine, "test_endpoint")?
            .store_probe(&id, &report)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())??;
    log_cmd("test_endpoint", started);
    Ok(view)
}

#[tauri::command(rename_all = "snake_case")]
fn preview_recording_sound(preset: String) {
    core_preview_sound(&preset);
}

#[tauri::command(rename_all = "snake_case")]
async fn capture_selection() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(capture_selected_text)
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| err.to_string())
}

fn show_ask_card_window(app: &AppHandle, init: AskCardInit) -> Result<(), String> {
    {
        let state = app.state::<AppState>();
        *state.ask_init.lock().unwrap_or_else(|e| e.into_inner()) = Some(init.clone());
    }
    let window = if let Some(existing) = app.get_webview_window("ask-card") {
        existing
    } else if let Some(cfg) = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "ask-card")
    {
        WebviewWindowBuilder::from_config(app, cfg)
            .map_err(|err| err.to_string())?
            .build()
            .map_err(|err| err.to_string())?
    } else {
        WebviewWindowBuilder::new(
            app,
            "ask-card",
            tauri::WebviewUrl::App("src/windows/ask-card/index.html".into()),
        )
        .title("SmartVoice · 改写 / 翻译 / 问答")
        .inner_size(560.0, 540.0)
        .min_inner_size(440.0, 380.0)
        .always_on_top(true)
        .build()
        .map_err(|err| err.to_string())?
    };
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
    let _ = app.emit_to("ask-card", "ask-card-init", init);
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn open_ask_card(
    app: AppHandle,
    mode: Option<String>,
    selected_text: Option<String>,
    capture: Option<bool>,
) -> Result<(), String> {
    let resolved_text = if selected_text.is_some() {
        selected_text
    } else if capture.unwrap_or(false) {
        tauri::async_runtime::spawn_blocking(capture_selected_text)
            .await
            .ok()
            .and_then(|res| res.ok())
            .flatten()
    } else {
        None
    };
    let init = AskCardInit {
        mode: mode.unwrap_or_else(|| "rewrite".into()),
        selected_text: resolved_text,
    };
    show_ask_card_window(&app, init)
}

#[tauri::command(rename_all = "snake_case")]
fn take_ask_card_init(state: State<'_, AppState>) -> Option<AskCardInit> {
    state
        .ask_init
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

#[tauri::command(rename_all = "snake_case")]
async fn assist_run(
    state: State<'_, AppState>,
    request: AssistRequest,
) -> Result<AssistResponse, String> {
    let engine = Arc::clone(&state.engine);
    let started = std::time::Instant::now();
    let out = tauri::async_runtime::spawn_blocking(move || {
        let mut engine = engine
            .try_lock_for("assist_run", std::time::Duration::from_millis(250))
            .ok_or_else(|| "引擎正忙，请稍后再试".to_string())?;
        engine.assist(request).map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())??;
    log_cmd("assist_run", started);
    Ok(out)
}

#[tauri::command(rename_all = "snake_case")]
async fn assist_replace_selection(app: AppHandle, text: String) -> Result<(), String> {
    if text.trim().is_empty() {
        return Ok(());
    }
    if let Some(window) = app.get_webview_window("ask-card") {
        let _ = window.hide();
    }
    tauri::async_runtime::spawn_blocking(move || {
        std::thread::sleep(std::time::Duration::from_millis(90));
        replace_selected_text(&text)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command(rename_all = "snake_case")]
async fn assist_voice_start(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || begin_locked(&app))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
async fn assist_voice_stop(app: AppHandle) -> Result<String, String> {
    let app_clone = app.clone();
    let text = tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let mut engine = state
            .engine
            .try_lock_for("assist_voice_stop", std::time::Duration::from_millis(300))
            .ok_or_else(|| "引擎正忙，请稍后再试".to_string())?;
        let res = engine.finish_assist_voice().map_err(|err| err.to_string());
        drop(engine);
        emit_state(&app_clone, None);
        res
    })
    .await
    .map_err(|err| err.to_string())??;
    Ok(text)
}

#[tauri::command(rename_all = "snake_case")]
async fn export_library_bundle(
    state: State<'_, AppState>,
    include_history: bool,
) -> Result<String, String> {
    let engine = Arc::clone(&state.engine);
    with_engine(engine, "export_library_bundle", move |engine| {
        engine
            .export_library(include_history)
            .map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
async fn import_library_bundle(
    app: AppHandle,
    content: String,
    strategy: String,
) -> Result<LibraryImportReport, String> {
    let engine = Arc::clone(&app.state::<AppState>().engine);
    let (report, binding) = tauri::async_runtime::spawn_blocking(move || {
        let mut engine = lock_for(&engine, "import_library_bundle")?;
        let parsed = ImportStrategy::parse(&strategy);
        let report = engine
            .import_library(&content, parsed)
            .map_err(|err| err.to_string())?;
        let binding = engine.hotkey_binding();
        Ok::<_, String>((report, binding))
    })
    .await
    .map_err(|err| err.to_string())??;
    app.state::<AppState>().hotkeys.set_bindings(vec![binding]);
    emit_kb(&app, "library-import");
    Ok(report)
}

#[tauri::command(rename_all = "snake_case")]
fn app_info() -> serde_json::Value {
    serde_json::json!({
        "name": APP_NAME,
        "version": env!("CARGO_PKG_VERSION"),
        "telemetry": false,
        "network": "model-download-only",
    })
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "打开主窗口", true, None::<&str>)?;
    let record = MenuItem::with_id(app, "record", "开始 / 结束听写", true, None::<&str>)?;
    let ask = MenuItem::with_id(app, "ask", "改写 / 翻译选中文本…", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &record, &ask, &quit])?;
    // 18pt template. The @2x bitmap is shown at 18pt, so retina bars stay sharp.
    // Recording does not swap this icon.
    let icon = Image::from_bytes(include_bytes!("../icons/trayTemplate@2x.png"))?;
    TrayIconBuilder::with_id("smartvoice")
        .icon(icon)
        .icon_as_template(true)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("SmartVoice")
        .on_tray_icon_event(|tray, event| {
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                button_state: tauri::tray::MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                match app.get_webview_window("main") {
                    Some(window) if window.is_visible().unwrap_or(false) => {
                        let _ = window.hide();
                    }
                    _ => show_main(app),
                }
            }
        })
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main(app),
            "record" => {
                let app = app.clone();
                let _ = std::thread::Builder::new()
                    .name("smartvoice-tray-record".into())
                    .spawn(move || {
                        let state = app.state::<AppState>();
                        let recording = matches!(state.control.phase(), DictationPhase::Recording);
                        if recording {
                            let _ = finish_locked(&app);
                        } else {
                            let _ = begin_locked(&app);
                        }
                    });
            }
            "ask" => {
                let app = app.clone();
                let _ = std::thread::Builder::new()
                    .name("smartvoice-tray-ask".into())
                    .spawn(move || {
                        let selected = capture_selected_text().ok().flatten();
                        let _ = show_ask_card_window(
                            &app,
                            AskCardInit {
                                mode: "rewrite".into(),
                                selected_text: selected,
                            },
                        );
                    });
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .build(app)?;
    Ok(())
}

/// Re-probe a user-supplied endpoint. Never focuses a window.
fn setup_backend_poll(app: &AppHandle) {
    let handle = app.clone();
    std::thread::Builder::new()
        .name("smartvoice-backend-poll".into())
        .spawn(move || {
            let mut pending = None;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let state = handle.state::<AppState>();
                let Some(mut engine) = state.engine.try_lock("backend-poll") else {
                    continue;
                };
                if let Some(result) = pending.take() {
                    engine.apply_backend_poll(&result);
                }
                if state.control.is_recovering() {
                    continue;
                }
                let job = engine.backend_poll_job();
                drop(engine);
                pending = Some(job.execute());
            }
        })
        .expect("backend poll");
}

fn setup_backend_events(app: &AppHandle) {
    let handle = app.clone();
    let state = app.state::<AppState>();
    let engine = state.engine.lock_traced("setup-backend");
    engine.set_backend_listener(Arc::new(move |status| {
        let _ = handle.emit(STATUS_EVENT, status);
    }));
    let omni_handle = app.clone();
    engine.set_omni_listener(Arc::new(move |snap: OmniSnapshot| {
        let _ = omni_handle.emit("omni-status", snap);
    }));
    engine.publish_backend_status();
}

fn setup_hotkeys(app: &AppHandle) {
    let state = app.state::<AppState>();
    let binding = state.engine.lock_traced("setup-hotkeys").hotkey_binding();
    state.hotkeys.set_bindings(vec![binding]);
    let (tx, rx) = mpsc::channel::<HotkeyEvent>();
    let activity_app = app.clone();
    let begin_app = app.clone();
    let finish_app = app.clone();
    // Dropping the handle detaches the pump. `finish_locked` runs on
    // smartvoice-final-pass so a Metal graph that never returns cannot keep
    // the next Right Option queued on this thread.
    let _pump = smartvoice_hotkey::spawn_dictation_pump(
        rx,
        move || {
            let state = activity_app.state::<AppState>();
            let hold_to_talk = state
                .hotkeys
                .bindings()
                .into_iter()
                .find(|binding| binding.action == HotkeyAction::Dictation)
                .map(|binding| binding.hold_to_talk)
                .unwrap_or(true);
            let activity = match state.control.phase() {
                DictationPhase::Idle => DictationActivity::Idle,
                DictationPhase::Recording => DictationActivity::Recording,
                _ => DictationActivity::Busy,
            };
            (hold_to_talk, activity)
        },
        move || {
            let _ = begin_locked(&begin_app);
        },
        move || {
            let _ = finish_locked(&finish_app);
        },
    );
    let event_app = app.clone();
    match state.hotkeys.spawn(move |event: HotkeyEvent| {
        if event.action == HotkeyAction::Dictation {
            let state = event_app.state::<AppState>();
            let counter = match event.kind {
                smartvoice_hotkey::KeyEventKind::Press => &state.hotkey_presses,
                smartvoice_hotkey::KeyEventKind::Release => &state.hotkey_releases,
            };
            counter.fetch_add(1, Ordering::Relaxed);
            #[cfg(target_os = "macos")]
            if event.kind == smartvoice_hotkey::KeyEventKind::Press {
                let foreground =
                    objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication();
                if foreground.is_some_and(|app| {
                    app.processIdentifier() > 0
                        && app.processIdentifier() as u32 != std::process::id()
                }) {
                    state
                        .background_hotkey_presses
                        .fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        eprintln!(
            "smartvoice: t={} step=hotkey-recv kind={:?} action={:?}",
            desktop_ms(),
            event.kind,
            event.action
        );
        let _ = tx.send(event);
    }) {
        Ok(_) => {}
        Err(err) => {
            eprintln!("smartvoice: global hotkey unavailable ({err}); use the UI button");
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let engine = Engine::open().unwrap_or_else(|err| {
        eprintln!("smartvoice: failed to open engine ({err}); using temp data dir");
        let tmp = std::env::temp_dir().join(format!("smartvoice-{}", std::process::id()));
        let paths = smartvoice_core::Paths {
            db_path: tmp.join("smartvoice.db"),
            settings_path: tmp.join("settings.json"),
            models_dir: tmp.join("models"),
            data_dir: tmp,
        };
        Engine::open_with_paths(paths, None).expect("engine")
    });

    let settings = engine.settings_handle();
    let cards = engine.cards_handle();
    let control = engine.session_control();
    let capture = engine.capture_handle();
    let capture_view = capture.lock().unwrap_or_else(|err| err.into_inner()).view();
    let backends = engine.backend_handle();
    let output_mute = engine.output_mute_handle();
    let models_dir = engine.paths.models_dir.clone();
    tauri::Builder::default()
        .manage(AppState {
            engine: Arc::new(EngineLock::new(engine)),
            control,
            capture,
            capture_view,
            backends,
            output_mute,
            settings,
            cards,
            phase: Arc::new(RwLock::new(DictationPhase::Idle)),
            models_dir,
            hotkeys: HotkeyWatcher::new(),
            hotkey_presses: AtomicU64::new(0),
            background_hotkey_presses: AtomicU64::new(0),
            hotkey_releases: AtomicU64::new(0),
            level_epoch: AtomicU64::new(0),
            ask_init: Mutex::new(None),
        })
        .on_window_event(|window, event| {
            if window.label() != "main" && window.label() != "ask-card" {
                return;
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(|app| {
            let model = app
                .path()
                .resource_dir()?
                .join("punctuation/model.int8.onnx");
            if let Err(err) = app
                .state::<AppState>()
                .engine
                .lock_traced("load punctuation")
                .load_punctuation_model(&model)
            {
                eprintln!("smartvoice: local punctuation model unavailable: {err}");
            }
            setup_tray(app.handle())?;
            configure_overlay(app.handle());
            setup_hotkeys(app.handle());
            setup_backend_events(app.handle());
            setup_backend_poll(app.handle());
            emit_state(app.handle(), None);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            list_history,
            list_mics,
            list_models,
            list_hotkeys,
            show_recording_overlay,
            hotkey_status,
            request_hotkey_access,
            get_phase,
            model_status,
            begin_dictation,
            finish_dictation,
            ensure_model,
            list_cards,
            upsert_card,
            find_duplicate_card,
            delete_card,
            import_cards_csv,
            export_cards_csv,
            update_history_text,
            confirm_correction,
            add_term_to_dictionary,
            retrieval_debug,
            reject_retrieval,
            undo_rewrite,
            app_info,
            backend_status,
            backend_detect_hardware,
            backend_prepare,
            backend_unload,
            backend_retry_now,
            backend_switch,
            backend_test_connection,
            backend_fallback_decide,
            host_info,
            model_catalog,
            omni_status,
            start_model,
            stop_model,
            reload_model,
            set_default_model,
            delete_model,
            verify_model,
            download_model,
            open_model_reference,
            pause_download,
            partial_downloads,
            clear_partial_downloads,
            list_endpoints,
            upsert_endpoint,
            delete_endpoint,
            set_endpoint_secret,
            test_endpoint,
            preview_recording_sound,
            capture_selection,
            open_ask_card,
            take_ask_card_init,
            assist_run,
            assist_replace_selection,
            assist_voice_start,
            assist_voice_stop,
            export_library_bundle,
            import_library_bundle
        ])
        .build(tauri::generate_context!())
        .expect("error while running SmartVoice")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                show_main(app);
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
}

#[cfg(test)]
mod tests {
    use super::cmd_timing_requested;

    #[test]
    fn command_timings_stay_quiet_unless_debug_or_trace() {
        assert!(!cmd_timing_requested(""));
        assert!(!cmd_timing_requested("info"));
        assert!(!cmd_timing_requested("warn,smartvoice_desktop=info"));
        assert!(cmd_timing_requested("debug"));
        assert!(cmd_timing_requested("TRACE"));
        assert!(cmd_timing_requested("info,smartvoice_desktop=debug"));
    }
}
