use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};

use smartvoice_core::{
    build_catalog, catalog_query_offline, detect_hardware, host_info_for, known_key_names,
    model_status_for, BackendKind, BackendStatus, CatalogModel, DictationOutcome, DictationPhase,
    DownloadSnap, Drafted, EndpointView, Engine, FallbackDecideReport, FallbackDecision,
    HardwareInfo, HostInfo, HotkeyAction, HotkeyEvent, ReleaseStep, Role, Settings, TestReport,
    APP_NAME, BATCH_FALLBACK_NOTICE, FINAL_PASS_TIMEOUT, RECOGNITION_TIMEOUT_NOTICE, STATUS_EVENT,
};
use smartvoice_core::{stream_log_enabled, stream_trace};
use smartvoice_hotkey::{DictationActivity, HotkeyWatcher, KeyBinding};
use smartvoice_kb::{
    select_cards, CardCommandError, CardQuery, CorrectionEvent, DuplicateHit, EntityCard,
    ImportReport, RetrievalLogEntry,
};
use smartvoice_storage::HistoryRecord;
use smartvoice_storage::StoredEndpoint;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State};

struct AppState {
    engine: Arc<Mutex<Engine>>,
    /// Same allocation as `Engine::settings_handle`. Not held across inference.
    settings: Arc<RwLock<Settings>>,
    /// Same allocation as `Engine::cards_handle`.
    cards: Arc<RwLock<Vec<EntityCard>>>,
    phase: Arc<RwLock<DictationPhase>>,
    models_dir: std::path::PathBuf,
    hotkeys: HotkeyWatcher,
    level_epoch: AtomicU64,
}

/// UI commands give up instead of sitting behind warmup or capture start.
const ENGINE_LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(8);

fn lock_for<'a>(
    engine: &'a Mutex<Engine>,
    name: &str,
) -> Result<std::sync::MutexGuard<'a, Engine>, String> {
    let waited = std::time::Instant::now();
    loop {
        match engine.try_lock() {
            Ok(guard) => {
                let wait_ms = waited.elapsed().as_millis();
                if wait_ms >= 30 {
                    eprintln!("smartvoice: ui {name} engine lock wait_ms={wait_ms}");
                }
                return Ok(guard);
            }
            Err(std::sync::TryLockError::Poisoned(err)) => return Ok(err.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                if waited.elapsed() >= ENGINE_LOCK_WAIT {
                    eprintln!(
                        "smartvoice: ui {name} engine lock wait_ms={}",
                        waited.elapsed().as_millis()
                    );
                    return Err("界面正忙，请再试一次".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }
}

async fn with_engine<T, F>(
    engine: Arc<Mutex<Engine>>,
    name: &'static str,
    f: F,
) -> Result<T, String>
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
        let phase = if let Ok(engine) = guard.engine.try_lock() {
            engine.phase()
        } else {
            guard
                .phase
                .read()
                .unwrap_or_else(|err| err.into_inner())
                .clone()
        };
        ui(phase, None, None, HotkeyWatcher::probe().is_ok())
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

fn desktop_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0)
}

fn begin_locked(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut engine = match state.engine.lock() {
        Ok(engine) => engine,
        Err(err) => {
            let message = err.to_string();
            eprintln!(
                "smartvoice: t={} step=begin-dictation result=err reason=engine-lock {message}",
                desktop_ms()
            );
            return Err(message);
        }
    };
    if let Err(err) = engine.begin_dictation() {
        let message = err.to_string();
        eprintln!(
            "smartvoice: t={} step=begin-dictation result=err reason={message}",
            desktop_ms()
        );
        return Err(message);
    }
    eprintln!(
        "smartvoice: t={} step=begin-dictation result=ok phase=Recording",
        desktop_ms()
    );
    drop(engine);
    emit_state(
        app,
        Some(ui(
            DictationPhase::Recording,
            None,
            None,
            HotkeyWatcher::probe().is_ok(),
        )),
    );
    spawn_level_pump(app);
    Ok(())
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
            let Ok(engine) = state.engine.try_lock() else {
                continue;
            };
            if !matches!(engine.phase(), DictationPhase::Recording) {
                break;
            }
            let level = engine.audio_level();
            let partials = engine.take_partials();
            drop(engine);
            let _ = app.emit("audio://level", level);
            for partial in partials {
                let _ = app.emit("dictation-partial", partial);
            }
        })
        .expect("level pump");
}

fn spawn_final_watch(app: &AppHandle) -> Arc<AtomicBool> {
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
            // The engine lock is not held across whisper_full. Retry briefly in
            // case release is still classifying the take, then reset everything
            // the stuck call was sitting on: phase, permit, and a fresh runtime.
            let state = watch_app.state::<AppState>();
            let mut abandoned = false;
            for _ in 0..40 {
                if let Ok(mut engine) = state.engine.try_lock() {
                    engine.abandon_stuck_final();
                    abandoned = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            if abandoned {
                eprintln!("smartvoice: t={} step=watchdog-reset-done", desktop_ms());
            } else {
                eprintln!(
                    "smartvoice: t={} step=final-abandon engine-lock-busy",
                    desktop_ms()
                );
            }
            emit_state(
                &watch_app,
                Some(ui(
                    DictationPhase::Idle,
                    None,
                    Some(RECOGNITION_TIMEOUT_NOTICE.to_string()),
                    HotkeyWatcher::probe().is_ok(),
                )),
            );
        })
        .expect("final budget");
    finished
}

fn fail_idle(
    app: &AppHandle,
    hotkey_ok: bool,
    finished: &AtomicBool,
    message: String,
) -> Result<DictationOutcome, String> {
    finished.store(true, Ordering::SeqCst);
    emit_state(
        app,
        Some(ui(
            DictationPhase::Idle,
            None,
            Some(message.clone()),
            hotkey_ok,
        )),
    );
    Err(message)
}

fn publish_outcome(app: &AppHandle, out: DictationOutcome, hotkey_ok: bool) -> DictationOutcome {
    let history_id = out.record.id.clone();
    let applied_cards = app
        .state::<AppState>()
        .engine
        .try_lock()
        .ok()
        .and_then(|engine| engine.retrieval_debug(&history_id).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.action == "rewrite" || row.action == "inject")
        .map(|row| row.surface)
        .collect();
    let notice = out.notice.clone();
    let stream_note = notice.as_deref() == Some(BATCH_FALLBACK_NOTICE);
    emit_state(
        app,
        Some(UiState {
            phase: DictationPhase::Idle,
            last_text: if notice.is_some() && !stream_note {
                None
            } else {
                Some(out.record.refined_text.clone())
            },
            error: notice,
            hotkey_ok,
            applied_cards,
        }),
    );
    out
}

fn finish_locked(app: &AppHandle) -> Result<DictationOutcome, String> {
    let hotkey_ok = HotkeyWatcher::probe().is_ok();
    let state = app.state::<AppState>();
    let mut engine = match state.engine.lock() {
        Ok(engine) => engine,
        Err(err) => {
            let message = err.to_string();
            emit_state(
                app,
                Some(ui(
                    DictationPhase::Idle,
                    None,
                    Some(message.clone()),
                    hotkey_ok,
                )),
            );
            return Err(message);
        }
    };
    let step = match engine.begin_release() {
        Ok(step) => step,
        Err(err) => {
            drop(engine);
            let message = err.to_string();
            emit_state(
                app,
                Some(ui(
                    DictationPhase::Idle,
                    None,
                    Some(message.clone()),
                    hotkey_ok,
                )),
            );
            return Err(message);
        }
    };
    let pending = match step {
        ReleaseStep::Done(out) => {
            drop(engine);
            return Ok(publish_outcome(app, out, hotkey_ok));
        }
        ReleaseStep::Pending(pending) => pending,
    };
    drop(engine);
    emit_state(
        app,
        Some(ui(DictationPhase::Transcribing, None, None, hotkey_ok)),
    );
    let finished = spawn_final_watch(app);
    stream_trace("step=final-dispatch");
    let state = app.state::<AppState>();
    let mut engine = match state.engine.lock() {
        Ok(engine) => engine,
        Err(err) => return fail_idle(app, hotkey_ok, &finished, err.to_string()),
    };
    let drafted = match engine.draft_joined(pending) {
        Ok(drafted) => drafted,
        Err(err) => {
            drop(engine);
            return fail_idle(app, hotkey_ok, &finished, err.to_string());
        }
    };
    let job = match drafted {
        Drafted::Done(out) => {
            drop(engine);
            finished.store(true, Ordering::SeqCst);
            return Ok(publish_outcome(app, out, hotkey_ok));
        }
        Drafted::Ready(job) => job,
    };
    if engine.scripted_decode() {
        let app_clone = app.clone();
        let result = engine.run_prepared_job(job, move |received, total| {
            emit_state(
                &app_clone,
                Some(ui(
                    DictationPhase::Downloading { received, total },
                    None,
                    None,
                    true,
                )),
            );
        });
        drop(engine);
        finished.store(true, Ordering::SeqCst);
        return match result {
            Ok(out) => Ok(publish_outcome(app, out, hotkey_ok)),
            Err(err) => fail_idle(app, hotkey_ok, &finished, err.to_string()),
        };
    }
    let epoch = engine.begin_final();
    engine.arm_final_budget();
    drop(engine);
    eprintln!(
        "smartvoice: t={} step=finish-execute-enter epoch={epoch}",
        desktop_ms()
    );
    let app_clone = app.clone();
    let run = job.execute(move |received, total| {
        emit_state(
            &app_clone,
            Some(ui(
                DictationPhase::Downloading { received, total },
                None,
                None,
                true,
            )),
        );
    });
    eprintln!(
        "smartvoice: t={} step=finish-execute-return epoch={epoch}",
        desktop_ms()
    );
    let state = app.state::<AppState>();
    let mut engine = match state.engine.lock() {
        Ok(engine) => engine,
        Err(err) => return fail_idle(app, hotkey_ok, &finished, err.to_string()),
    };
    if finished.swap(true, Ordering::SeqCst) {
        drop(engine);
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
    engine.clear_final_budget();
    let result = engine.finish_job_epoch(epoch, job, run);
    drop(engine);
    match result {
        Ok(out) => Ok(publish_outcome(app, out, hotkey_ok)),
        Err(err) => fail_idle(app, hotkey_ok, &finished, err.to_string()),
    }
}

#[tauri::command(rename_all = "snake_case")]
async fn get_settings(state: State<'_, AppState>) -> Result<Settings, String> {
    let engine = Arc::clone(&state.engine);
    let snap = Arc::clone(&state.settings);
    let started = std::time::Instant::now();
    let settings = tauri::async_runtime::spawn_blocking(move || {
        if let Ok(engine) = engine.try_lock() {
            engine.settings_view()
        } else {
            snap.read().unwrap_or_else(|err| err.into_inner()).clone()
        }
    })
    .await
    .map_err(|err| err.to_string())?;
    log_cmd("get_settings", started);
    Ok(settings)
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
    let engine = Arc::clone(&state.engine);
    let phase_snap = Arc::clone(&state.phase);
    tauri::async_runtime::spawn_blocking(move || {
        let phase = if let Ok(engine) = engine.try_lock() {
            let phase = engine.phase();
            *phase_snap.write().unwrap_or_else(|err| err.into_inner()) = phase.clone();
            phase
        } else {
            phase_snap
                .read()
                .unwrap_or_else(|err| err.into_inner())
                .clone()
        };
        Ok(ui(phase, None, None, HotkeyWatcher::probe().is_ok()))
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
        if let Ok(engine) = engine.try_lock() {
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
        if let Ok(engine) = engine.try_lock() {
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
        let mut engine = engine.lock().map_err(|err| CardCommandError::Other {
            message: err.to_string(),
        })?;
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
        if let Ok(engine) = engine.try_lock() {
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
        if let Ok(engine) = engine.try_lock() {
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
    let engine = Arc::clone(&app.state::<AppState>().engine);
    tauri::async_runtime::spawn_blocking(move || {
        let engine = lock_for(&engine, "download_model")?;
        engine
            .spawn_download(&id, move |snap: DownloadSnap| {
                if snap.state == "done" {
                    if let Ok(engine) = app.state::<AppState>().engine.lock() {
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
                .lock()
                .ok()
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
                if let Ok(engine) = app.state::<AppState>().engine.lock() {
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
                    let Ok(engine) = state.engine.lock() else {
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
                if let Ok(engine) = app.state::<AppState>().engine.lock() {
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
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &record, &quit])?;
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
                        let recording = if let Ok(engine) = state.engine.try_lock() {
                            matches!(engine.phase(), DictationPhase::Recording)
                        } else {
                            matches!(
                                *state.phase.read().unwrap_or_else(|err| err.into_inner()),
                                DictationPhase::Recording
                            )
                        };
                        if recording {
                            let _ = finish_locked(&app);
                        } else {
                            let _ = begin_locked(&app);
                        }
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
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let state = handle.state::<AppState>();
            let Ok(mut engine) = state.engine.try_lock() else {
                continue;
            };
            if !engine.wants_backend_poll() {
                continue;
            }
            engine.poll_asr();
        })
        .expect("backend poll");
}

fn setup_backend_events(app: &AppHandle) {
    let handle = app.clone();
    let state = app.state::<AppState>();
    let engine = state.engine.lock().expect("engine lock");
    engine.set_backend_listener(Arc::new(move |status| {
        let _ = handle.emit(STATUS_EVENT, status);
    }));
    engine.publish_backend_status();
}

fn setup_hotkeys(app: &AppHandle) {
    let state = app.state::<AppState>();
    let binding = state
        .engine
        .lock()
        .map(|e| e.hotkey_binding())
        .unwrap_or_else(|_| KeyBinding::default_dictation());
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
            let activity = state
                .engine
                .lock()
                .map(|engine| match engine.phase() {
                    DictationPhase::Idle => DictationActivity::Idle,
                    DictationPhase::Recording => DictationActivity::Recording,
                    _ => DictationActivity::Busy,
                })
                .unwrap_or(DictationActivity::Busy);
            (hold_to_talk, activity)
        },
        move || {
            let _ = begin_locked(&begin_app);
        },
        move || {
            let _ = finish_locked(&finish_app);
        },
    );
    match state.hotkeys.spawn(move |event: HotkeyEvent| {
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
    let models_dir = engine.paths.models_dir.clone();
    tauri::Builder::default()
        .manage(AppState {
            engine: Arc::new(Mutex::new(engine)),
            settings,
            cards,
            phase: Arc::new(RwLock::new(DictationPhase::Idle)),
            models_dir,
            hotkeys: HotkeyWatcher::new(),
            level_epoch: AtomicU64::new(0),
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(|app| {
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
            start_model,
            stop_model,
            reload_model,
            set_default_model,
            delete_model,
            verify_model,
            download_model,
            pause_download,
            partial_downloads,
            clear_partial_downloads,
            list_endpoints,
            upsert_endpoint,
            delete_endpoint,
            set_endpoint_secret,
            test_endpoint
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
