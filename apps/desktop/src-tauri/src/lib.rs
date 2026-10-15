use std::sync::mpsc;
use std::sync::Mutex;

use smartvoice_core::{
    known_key_names, DictationOutcome, DictationPhase, Engine, HotkeyAction, HotkeyEvent,
    KeyEventKind, Settings, APP_NAME,
};
use smartvoice_hotkey::{HotkeyWatcher, KeyBinding};
use smartvoice_llm::{list_models as list_polish_model_ids, test_connection};
use smartvoice_storage::HistoryRecord;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State};

struct AppState {
    engine: Mutex<Engine>,
    hotkeys: HotkeyWatcher,
}

#[derive(Clone, serde::Serialize)]
struct UiState {
    phase: DictationPhase,
    last_text: Option<String>,
    error: Option<String>,
    hotkey_ok: bool,
}

fn emit_state(app: &AppHandle, extra: Option<UiState>) {
    let state = extra.unwrap_or_else(|| {
        let guard = app.state::<AppState>();
        let engine = guard.engine.lock().expect("engine lock");
        UiState {
            phase: engine.phase(),
            last_text: None,
            error: engine.startup_notice.clone(),
            hotkey_ok: HotkeyWatcher::probe().is_ok(),
        }
    });
    let _ = app.emit("dictation-state", state);
    if let Some(overlay) = app.get_webview_window("overlay") {
        let _ = overlay.show();
    }
}

fn begin_locked(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut engine = state.engine.lock().map_err(|e| e.to_string())?;
    engine.begin_dictation().map_err(|e| e.to_string())?;
    drop(engine);
    emit_state(
        app,
        Some(UiState {
            phase: DictationPhase::Recording,
            last_text: None,
            error: None,
            hotkey_ok: HotkeyWatcher::probe().is_ok(),
        }),
    );
    Ok(())
}

fn finish_locked(app: &AppHandle) -> Result<DictationOutcome, String> {
    emit_state(
        app,
        Some(UiState {
            phase: DictationPhase::Transcribing,
            last_text: None,
            error: None,
            hotkey_ok: HotkeyWatcher::probe().is_ok(),
        }),
    );
    let state = app.state::<AppState>();
    let mut engine = state.engine.lock().map_err(|e| e.to_string())?;
    let app_clone = app.clone();
    let out = engine
        .finish_dictation(move |received, total| {
            let _ = app_clone.emit(
                "dictation-state",
                UiState {
                    phase: DictationPhase::Downloading { received, total },
                    last_text: None,
                    error: None,
                    hotkey_ok: true,
                },
            );
        })
        .map_err(|e| e.to_string())?;
    drop(engine);
    emit_state(
        app,
        Some(UiState {
            phase: DictationPhase::Idle,
            last_text: Some(out.record.transcript.clone()),
            error: None,
            hotkey_ok: HotkeyWatcher::probe().is_ok(),
        }),
    );
    Ok(out)
}

#[tauri::command]
fn get_settings(state: State<AppState>) -> Result<Settings, String> {
    Ok(state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .settings
        .clone())
}

#[tauri::command]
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

#[tauri::command]
fn list_history(state: State<AppState>) -> Result<Vec<HistoryRecord>, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .list_history(100)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_mics(state: State<AppState>) -> Result<Vec<smartvoice_audio::AudioDeviceInfo>, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .list_mics()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_models() -> Vec<smartvoice_asr::ModelSpec> {
    Engine::list_models()
}

#[tauri::command]
fn list_hotkeys() -> Vec<String> {
    known_key_names().iter().map(|s| (*s).to_string()).collect()
}

#[tauri::command]
fn get_phase(state: State<AppState>) -> Result<UiState, String> {
    let engine = state.engine.lock().map_err(|e| e.to_string())?;
    Ok(UiState {
        phase: engine.phase(),
        last_text: None,
        error: engine.startup_notice.clone(),
        hotkey_ok: HotkeyWatcher::probe().is_ok(),
    })
}

#[tauri::command]
fn model_status(state: State<AppState>) -> Result<smartvoice_asr::ModelStatus, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .model_status()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn begin_dictation(app: AppHandle) -> Result<(), String> {
    begin_locked(&app)
}

#[tauri::command]
fn finish_dictation(app: AppHandle) -> Result<DictationOutcome, String> {
    finish_locked(&app)
}

#[tauri::command]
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
                UiState {
                    phase: DictationPhase::Downloading { received, total },
                    last_text: None,
                    error: None,
                    hotkey_ok: true,
                },
            );
        })
        .map_err(|e| e.to_string())?;
    engine.model_status().map_err(|e| e.to_string())
}

#[tauri::command]
fn dictation_debug(
    state: State<AppState>,
    history_id: String,
) -> Result<Option<serde_json::Value>, String> {
    state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .dictation_debug(&history_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_polish_models(endpoint: String, timeout_secs: u32) -> Result<Vec<String>, String> {
    let timeout = u64::from(timeout_secs.clamp(1, 10));
    list_polish_model_ids(&endpoint, timeout).map_err(|e| e.to_string())
}

#[tauri::command]
fn test_polish_connection(endpoint: String, timeout_secs: u32) -> Result<String, String> {
    let timeout = u64::from(timeout_secs.clamp(1, 10));
    test_connection(&endpoint, timeout).map_err(|e| e.to_string())
}

#[tauri::command]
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
    let icon = Image::from_bytes(include_bytes!("../icons/icon.png"))?;
    TrayIconBuilder::with_id("smartvoice")
        .icon(icon)
        .menu(&menu)
        .show_menu_on_left_click(true)
        .tooltip("SmartVoice")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            }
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
                match event.kind {
                    KeyEventKind::Press => {
                        let _ = begin_locked(&handle);
                    }
                    KeyEventKind::Release => {
                        let _ = finish_locked(&handle);
                    }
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
        })
        .setup(|app| {
            setup_tray(app.handle())?;
            setup_hotkeys(app.handle());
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
            dictation_debug,
            list_polish_models,
            test_polish_connection,
            app_info
        ])
        .run(tauri::generate_context!())
        .expect("error while running SmartVoice");
}
