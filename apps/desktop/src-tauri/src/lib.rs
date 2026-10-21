use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use smartvoice_core::{
    detect_hardware, known_key_names, BackendKind, BackendStatus, CatalogModel, DictationOutcome,
    DictationPhase, DownloadSnap, EndpointView, Engine, FallbackDecideReport, FallbackDecision,
    HardwareInfo, HostInfo, HotkeyAction, HotkeyEvent, Role, Settings, TestReport, APP_NAME,
    BATCH_FALLBACK_NOTICE, FINAL_PASS_TIMEOUT, RECOGNITION_TIMEOUT_NOTICE, STATUS_EVENT,
};
use smartvoice_hotkey::{
    dictation_hotkey_effect, DictationActivity, DictationHotkeyEffect, HotkeyWatcher, KeyBinding,
};
use smartvoice_kb::{
    CardCommandError, CardQuery, CorrectionEvent, DuplicateHit, EntityCard, ImportReport,
    RetrievalLogEntry,
};
use smartvoice_storage::HistoryRecord;
use smartvoice_storage::StoredEndpoint;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State};

struct AppState {
    engine: Mutex<Engine>,
    hotkeys: HotkeyWatcher,
    level_epoch: AtomicU64,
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
        let engine = guard.engine.lock().expect("engine lock");
        ui(engine.phase(), None, None, HotkeyWatcher::probe().is_ok())
    });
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

fn begin_locked(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut engine = state.engine.lock().map_err(|e| e.to_string())?;
    engine.begin_dictation().map_err(|e| e.to_string())?;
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

fn finish_locked(app: &AppHandle) -> Result<DictationOutcome, String> {
    let hotkey_ok = HotkeyWatcher::probe().is_ok();
    emit_state(
        app,
        Some(ui(DictationPhase::Transcribing, None, None, hotkey_ok)),
    );
    let finished = Arc::new(AtomicBool::new(false));
    let finished_flag = Arc::clone(&finished);
    let watch_app = app.clone();
    std::thread::Builder::new()
        .name("smartvoice-final-budget".into())
        .spawn(move || {
            std::thread::sleep(FINAL_PASS_TIMEOUT + std::time::Duration::from_secs(5));
            if finished_flag.swap(true, Ordering::SeqCst) {
                return;
            }
            if let Ok(engine) = watch_app.state::<AppState>().engine.try_lock() {
                engine.request_asr_cancel();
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
    let state = app.state::<AppState>();
    let mut engine = match state.engine.lock() {
        Ok(engine) => engine,
        Err(err) => {
            finished.store(true, Ordering::SeqCst);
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
    let app_clone = app.clone();
    let result = engine.finish_dictation(move |received, total| {
        let _ = app_clone.emit(
            "dictation-state",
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
    let out = match result {
        Ok(out) => out,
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
    let history_id = out.record.id.clone();
    let applied_cards = app
        .state::<AppState>()
        .engine
        .lock()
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
    Ok(out)
}

#[tauri::command(rename_all = "snake_case")]
async fn get_settings(state: State<'_, AppState>) -> Result<Settings, String> {
    let started = std::time::Instant::now();
    let settings = state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .settings_view();
    log_cmd("get_settings", started);
    Ok(settings)
}

#[tauri::command(rename_all = "snake_case")]
fn save_settings(state: State<AppState>, settings: Settings) -> Result<(), String> {
    let mut engine = state.engine.lock().map_err(|e| e.to_string())?;
    engine.save_settings(settings).map_err(|e| e.to_string())?;
    state.hotkeys.set_bindings(vec![KeyBinding {
        action: HotkeyAction::Dictation,
        key: engine.settings.hotkey.clone(),
        hold_to_talk: engine.settings.hold_to_talk,
    }]);
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
fn list_history(state: State<AppState>) -> Result<Vec<HistoryRecord>, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .list_history(100)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn list_mics(state: State<AppState>) -> Result<Vec<smartvoice_audio::AudioDeviceInfo>, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .list_mics()
        .map_err(|e| e.to_string())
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
fn get_phase(state: State<AppState>) -> Result<UiState, String> {
    let engine = state.engine.lock().map_err(|e| e.to_string())?;
    Ok(ui(
        engine.phase(),
        None,
        None,
        HotkeyWatcher::probe().is_ok(),
    ))
}

#[tauri::command(rename_all = "snake_case")]
fn model_status(state: State<AppState>) -> Result<smartvoice_asr::ModelStatus, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .model_status()
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn begin_dictation(app: AppHandle) -> Result<(), String> {
    begin_locked(&app)
}

#[tauri::command(rename_all = "snake_case")]
fn finish_dictation(app: AppHandle) -> Result<DictationOutcome, String> {
    finish_locked(&app)
}

#[tauri::command(rename_all = "snake_case")]
fn ensure_model(
    app: AppHandle,
    state: State<AppState>,
) -> Result<smartvoice_asr::ModelStatus, String> {
    let mut engine = state.engine.lock().map_err(|e| e.to_string())?;
    let handle = app.clone();
    engine
        .ensure_model(move |received, total| {
            let _ = handle.emit(
                "dictation-state",
                ui(
                    DictationPhase::Downloading { received, total },
                    None,
                    None,
                    true,
                ),
            );
        })
        .map_err(|e| e.to_string())?;
    engine.model_status().map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn list_cards(
    state: State<AppState>,
    search: Option<String>,
    project_id: Option<String>,
    limit: Option<u32>,
) -> Result<Vec<EntityCard>, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .list_cards(CardQuery {
            search,
            project_id,
            include_deleted: false,
            limit: limit.unwrap_or(200),
        })
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn upsert_card(
    app: AppHandle,
    state: State<AppState>,
    card: EntityCard,
) -> Result<EntityCard, CardCommandError> {
    let saved = match state.engine.lock() {
        Ok(mut engine) => match engine.upsert_card(card) {
            Ok(saved) => saved,
            Err(smartvoice_core::CoreError::Kb(err)) => return Err(CardCommandError::from(err)),
            Err(err) => {
                return Err(CardCommandError::Other {
                    message: err.to_string(),
                })
            }
        },
        Err(err) => {
            return Err(CardCommandError::Other {
                message: err.to_string(),
            })
        }
    };
    emit_kb(&app, "upsert");
    Ok(saved)
}

#[tauri::command(rename_all = "snake_case")]
fn find_duplicate_card(
    state: State<AppState>,
    name: String,
    aliases: Vec<String>,
    misrecognitions: Vec<String>,
    exclude_id: Option<String>,
) -> Result<Option<DuplicateHit>, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .find_duplicate_card(&name, &aliases, &misrecognitions, exclude_id.as_deref())
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn delete_card(app: AppHandle, state: State<AppState>, id: String) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .delete_card(&id)
        .map_err(|e| e.to_string())?;
    emit_kb(&app, "delete");
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
fn import_cards_csv(
    app: AppHandle,
    state: State<AppState>,
    csv: String,
) -> Result<ImportReport, String> {
    let report = state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .import_cards_csv(&csv)
        .map_err(|e| e.to_string())?;
    emit_kb(&app, "import");
    Ok(report)
}

#[tauri::command(rename_all = "snake_case")]
fn export_cards_csv(state: State<AppState>) -> Result<String, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .export_cards_csv()
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn update_history_text(
    app: AppHandle,
    state: State<AppState>,
    history_id: String,
    new_text: String,
) -> Result<Option<CorrectionEvent>, String> {
    let ev = state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .update_history_text(&history_id, &new_text)
        .map_err(|e| e.to_string())?;
    if ev.is_some() {
        emit_kb(&app, "learn");
    }
    Ok(ev)
}

#[tauri::command(rename_all = "snake_case")]
fn add_term_to_dictionary(
    app: AppHandle,
    state: State<AppState>,
    surface: String,
    card_id: Option<String>,
) -> Result<EntityCard, String> {
    let card = state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .add_term_to_dictionary(&surface, card_id.as_deref())
        .map_err(|e| e.to_string())?;
    emit_kb(&app, "upsert");
    Ok(card)
}

#[tauri::command(rename_all = "snake_case")]
fn retrieval_debug(
    state: State<AppState>,
    history_id: String,
) -> Result<Vec<RetrievalLogEntry>, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .retrieval_debug(&history_id)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn reject_retrieval(
    app: AppHandle,
    state: State<AppState>,
    history_id: String,
    card_id: String,
) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .reject_retrieval(&history_id, &card_id)
        .map_err(|e| e.to_string())?;
    emit_kb(&app, "learn");
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
fn undo_rewrite(app: AppHandle, state: State<AppState>, history_id: String) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .undo_rewrite(&history_id)
        .map_err(|e| e.to_string())?;
    emit_kb(&app, "learn");
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn backend_status(
    state: State<'_, AppState>,
    role: Option<Role>,
) -> Result<Vec<BackendStatus>, String> {
    let started = std::time::Instant::now();
    let rows = state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .backend_statuses(role);
    log_cmd("backend_status", started);
    Ok(rows)
}

#[tauri::command(rename_all = "snake_case")]
fn backend_detect_hardware() -> HardwareInfo {
    detect_hardware()
}

#[tauri::command(rename_all = "snake_case")]
fn backend_prepare(state: State<AppState>, role: Role) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .backend_prepare(role)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn backend_unload(state: State<AppState>, role: Role) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .backend_unload(role)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn backend_retry_now(state: State<AppState>, role: Role) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .backend_retry_now(role)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn backend_test_connection(
    state: State<AppState>,
    kind: BackendKind,
    endpoint: String,
    api_key: Option<String>,
    model: String,
    allow_cloud: bool,
) -> Result<TestReport, String> {
    Ok(state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .backend_test_connection(kind, &endpoint, api_key.as_deref(), &model, allow_cloud))
}

#[tauri::command(rename_all = "snake_case")]
fn backend_fallback_decide(
    state: State<AppState>,
    role: Role,
    decision: FallbackDecision,
    remember: bool,
) -> Result<FallbackDecideReport, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .backend_fallback_decide(role, decision, remember)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn backend_switch(
    state: State<AppState>,
    role: Role,
    kind: BackendKind,
    model: String,
    endpoint: Option<String>,
    api_key: Option<String>,
) -> Result<BackendStatus, String> {
    // Secrets go through save_settings into the keychain. Never log the value.
    drop(api_key);
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .backend_switch(role, kind, model, endpoint)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
async fn host_info(state: State<'_, AppState>) -> Result<HostInfo, String> {
    let started = std::time::Instant::now();
    let dir = state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .model_search_dir();
    let info = tauri::async_runtime::spawn_blocking(move || smartvoice_core::host_info(&dir))
        .await
        .map_err(|err| err.to_string())?;
    log_cmd("host_info", started);
    Ok(info)
}

#[tauri::command(rename_all = "snake_case")]
async fn model_catalog(state: State<'_, AppState>) -> Result<Vec<CatalogModel>, String> {
    let started = std::time::Instant::now();
    let query = state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .catalog_query();
    let rows = tauri::async_runtime::spawn_blocking(move || smartvoice_core::build_catalog(query))
        .await
        .map_err(|err| err.to_string())?;
    log_cmd("model_catalog", started);
    Ok(rows)
}

#[tauri::command(rename_all = "snake_case")]
fn start_model(state: State<AppState>, id: String) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .start_model(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn stop_model(state: State<AppState>, id: String) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .stop_model(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn reload_model(state: State<AppState>, id: String) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .reload_model(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn set_default_model(state: State<AppState>, service: String, id: String) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .set_default_model(&service, &id)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn delete_model(state: State<AppState>, id: String) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .delete_model_file(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
async fn verify_model(app: AppHandle, id: String) -> Result<smartvoice_asr::ModelStatus, String> {
    let started = std::time::Instant::now();
    let target = app
        .state::<AppState>()
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .verify_target(&id)
        .map_err(|e| e.to_string())?;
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
    app.state::<AppState>()
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .note_verified(&target.id, ok);
    log_cmd("verify_model", started);
    result.map_err(|err| err.to_string())?;
    Ok(status)
}

#[tauri::command(rename_all = "snake_case")]
fn download_model(app: AppHandle, state: State<AppState>, id: String) -> Result<(), String> {
    let engine = state.engine.lock().map_err(|e| e.to_string())?;
    engine
        .spawn_download(&id, move |snap: DownloadSnap| {
            if snap.state == "done" {
                if let Ok(engine) = app.state::<AppState>().engine.lock() {
                    engine.mark_verified(&snap.id);
                }
            }
            let _ = app.emit("model-download", snap);
        })
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn pause_download(state: State<AppState>, id: String) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .pause_download(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn partial_downloads(
    state: State<AppState>,
) -> Result<Vec<smartvoice_asr::PartialDownload>, String> {
    Ok(state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .partial_downloads())
}

#[tauri::command(rename_all = "snake_case")]
fn clear_partial_downloads(state: State<AppState>) -> Result<usize, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .clear_partial_downloads()
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
async fn list_endpoints(
    app: AppHandle,
    state: State<'_, AppState>,
    service: Option<String>,
) -> Result<Vec<EndpointView>, String> {
    let started = std::time::Instant::now();
    let (views, missing, probes) = {
        let engine = state.engine.lock().map_err(|e| e.to_string())?;
        let views = engine.list_endpoints(service.as_deref());
        let (missing, probes) = engine.endpoint_followup();
        (views, missing, probes)
    };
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
fn upsert_endpoint(
    state: State<AppState>,
    endpoint: StoredEndpoint,
) -> Result<EndpointView, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .upsert_endpoint(endpoint)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn delete_endpoint(state: State<AppState>, id: String) -> Result<(), String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .delete_endpoint(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
fn set_endpoint_secret(
    state: State<AppState>,
    id: String,
    secret: String,
) -> Result<EndpointView, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .set_endpoint_secret(&id, &secret)
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
async fn test_endpoint(app: AppHandle, id: String) -> Result<EndpointView, String> {
    let started = std::time::Instant::now();
    let job = app
        .state::<AppState>()
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .probe_job(&id)
        .map_err(|e| e.to_string())?;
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
    let view = app
        .state::<AppState>()
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .store_probe(&id, &report)
        .map_err(|e| e.to_string())?;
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
                let state = app.state::<AppState>();
                let recording = state
                    .engine
                    .lock()
                    .map(|e| matches!(e.phase(), DictationPhase::Recording))
                    .unwrap_or(false);
                if recording {
                    let _ = finish_locked(app);
                } else {
                    let _ = begin_locked(app);
                }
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
    let handle = app.clone();
    std::thread::Builder::new()
        .name("smartvoice-dictation".into())
        .spawn(move || {
            for event in rx {
                if event.action != HotkeyAction::Dictation {
                    continue;
                }
                // The tap callback only enqueues. Capture, ASR, KB, and paste run here,
                // off the hotkey thread, and this path does not call TSM / HIToolbox.
                let state = handle.state::<AppState>();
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
                match dictation_hotkey_effect(hold_to_talk, event.kind, activity) {
                    DictationHotkeyEffect::Begin => {
                        let _ = begin_locked(&handle);
                    }
                    DictationHotkeyEffect::Finish => {
                        let _ = finish_locked(&handle);
                    }
                    DictationHotkeyEffect::Ignore => {}
                }
            }
        })
        .expect("dictation worker");
    match state.hotkeys.spawn(move |event: HotkeyEvent| {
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

    tauri::Builder::default()
        .manage(AppState {
            engine: Mutex::new(engine),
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
