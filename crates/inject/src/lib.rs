//! Insert transcribed text into the focused field.
//!
//! Linux: IBus / Fcitx5 stub, then clipboard + simulated paste
//! (`enigo` Ctrl+V, then `xdotool` / `wtype` / `ydotool`).
//! macOS: clipboard + raw CGEvent Cmd+V (keycode 9, no TSM / layout lookup).
//! Windows: clipboard + Ctrl+V.

use std::process::Command;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// ANSI-standard physical `C` key (`kVK_ANSI_C`). Not layout-dependent.
pub const MACOS_ANSI_C: u16 = 0x08;
/// ANSI-standard physical `V` key (`kVK_ANSI_V`). Not layout-dependent.
pub const MACOS_ANSI_V: u16 = 0x09;
/// Left Command (`kVK_Command`).
pub const MACOS_COMMAND: u16 = 0x37;

#[derive(Debug, Error)]
pub enum InjectError {
    #[error("no focused editable field")]
    NoFocus,
    #[error("password field focused; refusing to inject")]
    PasswordFocused,
    #[error("backend failed: {0}")]
    Backend(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InjectBackendKind {
    Ibus,
    Fcitx5,
    ClipboardPaste,
    MacosAx,
    WindowsSendInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FocusKind {
    Editable,
    Password,
    None,
}

pub trait Injector: Send + Sync {
    fn kind(&self) -> InjectBackendKind;
    fn probe_focus(&self) -> Result<FocusKind, InjectError>;
    fn insert_text(&self, text: &str) -> Result<(), InjectError>;
}

#[derive(Debug, Default)]
pub struct ClipboardPasteInjector;

impl ClipboardPasteInjector {
    fn write_clipboard(text: &str) -> Result<(), InjectError> {
        let mut clipboard =
            arboard::Clipboard::new().map_err(|e| InjectError::Backend(e.to_string()))?;
        clipboard
            .set_text(text.to_string())
            .map_err(|e| InjectError::Backend(e.to_string()))?;
        Ok(())
    }

    fn simulate_paste() -> Result<(), InjectError> {
        thread::sleep(Duration::from_millis(40));
        #[cfg(target_os = "macos")]
        {
            if macos_cmd_v().is_err() {
                // Separate process; System Events runs its own main thread.
                let _ = command_ok(
                    "osascript",
                    &[
                        "-e",
                        r#"tell application "System Events" to key code 9 using command down"#,
                    ],
                );
            }
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            if Self::enigo_paste().is_ok() {
                return Ok(());
            }
            #[cfg(target_os = "linux")]
            {
                if command_ok("xdotool", &["key", "--clearmodifiers", "ctrl+v"]) {
                    return Ok(());
                }
                if command_ok("wtype", &["-M", "ctrl", "-P", "v", "-p", "v", "-m", "ctrl"]) {
                    return Ok(());
                }
                if command_ok("ydotool", &["key", "29:1", "47:1", "47:0", "29:0"]) {
                    return Ok(());
                }
            }
            Ok(())
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn enigo_paste() -> Result<(), InjectError> {
        use enigo::{
            Direction::{Click, Press, Release},
            Enigo, Key, Keyboard, Settings,
        };
        let mut enigo =
            Enigo::new(&Settings::default()).map_err(|e| InjectError::Backend(e.to_string()))?;
        let modifier = Key::Control;
        enigo
            .key(modifier, Press)
            .map_err(|e| InjectError::Backend(e.to_string()))?;
        enigo
            .key(Key::Unicode('v'), Click)
            .map_err(|e| InjectError::Backend(e.to_string()))?;
        enigo
            .key(modifier, Release)
            .map_err(|e| InjectError::Backend(e.to_string()))?;
        Ok(())
    }

    fn simulate_copy() -> Result<(), InjectError> {
        #[cfg(target_os = "macos")]
        {
            if macos_cmd_c().is_err() {
                let _ = command_ok(
                    "osascript",
                    &[
                        "-e",
                        r#"tell application "System Events" to key code 8 using command down"#,
                    ],
                );
            }
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            if Self::enigo_copy().is_ok() {
                return Ok(());
            }
            #[cfg(target_os = "linux")]
            {
                if command_ok("xdotool", &["key", "--clearmodifiers", "ctrl+c"]) {
                    return Ok(());
                }
                if command_ok("wtype", &["-M", "ctrl", "-P", "c", "-p", "c", "-m", "ctrl"]) {
                    return Ok(());
                }
            }
            Ok(())
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn enigo_copy() -> Result<(), InjectError> {
        use enigo::{
            Direction::{Click, Press, Release},
            Enigo, Key, Keyboard, Settings,
        };
        let mut enigo =
            Enigo::new(&Settings::default()).map_err(|e| InjectError::Backend(e.to_string()))?;
        let modifier = Key::Control;
        enigo
            .key(modifier, Press)
            .map_err(|e| InjectError::Backend(e.to_string()))?;
        enigo
            .key(Key::Unicode('c'), Click)
            .map_err(|e| InjectError::Backend(e.to_string()))?;
        enigo
            .key(modifier, Release)
            .map_err(|e| InjectError::Backend(e.to_string()))?;
        Ok(())
    }
}

/// Post Cmd+V with `kVK_ANSI_V` (9) and Command flags. No TSM / UCKeyTranslate.
#[cfg(target_os = "macos")]
fn macos_cmd_v() -> Result<(), InjectError> {
    macos_cmd_key(MACOS_ANSI_V)
}

/// Post Cmd+C with `kVK_ANSI_C` (8) and Command flags. No TSM / UCKeyTranslate.
#[cfg(target_os = "macos")]
fn macos_cmd_c() -> Result<(), InjectError> {
    macos_cmd_key(MACOS_ANSI_C)
}

#[cfg(target_os = "macos")]
fn macos_cmd_key(keycode: u16) -> Result<(), InjectError> {
    use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation, KeyCode};
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

    debug_assert_eq!(KeyCode::ANSI_C, MACOS_ANSI_C);
    debug_assert_eq!(KeyCode::ANSI_V, MACOS_ANSI_V);
    debug_assert_eq!(KeyCode::COMMAND, MACOS_COMMAND);

    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|()| InjectError::Backend("CGEventSource HIDSystemState".into()))?;
    let flags = CGEventFlags::CGEventFlagCommand;
    let down = CGEvent::new_keyboard_event(source.clone(), keycode, true)
        .map_err(|()| InjectError::Backend("CGEvent key down".into()))?;
    down.set_flags(flags);
    down.post(CGEventTapLocation::HID);
    thread::sleep(Duration::from_millis(8));
    let up = CGEvent::new_keyboard_event(source, keycode, false)
        .map_err(|()| InjectError::Backend("CGEvent key up".into()))?;
    up.set_flags(flags);
    up.post(CGEventTapLocation::HID);
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn command_ok(bin: &str, args: &[&str]) -> bool {
    Command::new(bin)
        .args(args)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

impl Injector for ClipboardPasteInjector {
    fn kind(&self) -> InjectBackendKind {
        InjectBackendKind::ClipboardPaste
    }

    fn probe_focus(&self) -> Result<FocusKind, InjectError> {
        Ok(FocusKind::Editable)
    }

    fn insert_text(&self, text: &str) -> Result<(), InjectError> {
        if text.is_empty() {
            return Ok(());
        }
        Self::write_clipboard(text)?;
        Self::simulate_paste()
    }
}

#[derive(Debug, Default)]
pub struct IbusInjector;

impl Injector for IbusInjector {
    fn kind(&self) -> InjectBackendKind {
        InjectBackendKind::Ibus
    }

    fn probe_focus(&self) -> Result<FocusKind, InjectError> {
        Ok(FocusKind::None)
    }

    fn insert_text(&self, _text: &str) -> Result<(), InjectError> {
        Err(InjectError::NoFocus)
    }
}

#[derive(Debug, Default)]
pub struct Fcitx5Injector;

impl Injector for Fcitx5Injector {
    fn kind(&self) -> InjectBackendKind {
        InjectBackendKind::Fcitx5
    }

    fn probe_focus(&self) -> Result<FocusKind, InjectError> {
        Ok(FocusKind::None)
    }

    fn insert_text(&self, _text: &str) -> Result<(), InjectError> {
        Err(InjectError::NoFocus)
    }
}

/// Prefer IME commit when available; M1 uses clipboard + paste.
pub fn default_injector() -> Box<dyn Injector> {
    Box::new(ClipboardPasteInjector)
}

pub fn refuse_if_password(focus: FocusKind) -> Result<(), InjectError> {
    match focus {
        FocusKind::Password => Err(InjectError::PasswordFocused),
        FocusKind::None => Err(InjectError::NoFocus),
        FocusKind::Editable => Ok(()),
    }
}

fn extract_captured_text(current: Option<&str>, sentinel: &str) -> Option<String> {
    let text = current?;
    if text == sentinel || text.trim().is_empty() {
        return None;
    }
    Some(text.to_string())
}

/// Capture currently selected text in the frontmost application by simulating
/// Cmd+C / Ctrl+C while preserving the user's previous clipboard text.
pub fn capture_selected_text() -> Result<Option<String>, InjectError> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| InjectError::Backend(e.to_string()))?;
    let previous = clipboard.get_text().ok();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let sentinel = format!("__smartvoice_sel_{}_{}__", std::process::id(), nanos);
    let _ = clipboard.set_text(sentinel.clone());

    let copy_res = ClipboardPasteInjector::simulate_copy();
    let mut captured = None;
    if copy_res.is_ok() {
        for _ in 0..8 {
            thread::sleep(Duration::from_millis(16));
            if let Ok(current) = clipboard.get_text() {
                if let Some(found) = extract_captured_text(Some(current.as_str()), &sentinel) {
                    captured = Some(found);
                    break;
                }
            }
        }
    }

    if let Some(prev) = previous {
        let _ = clipboard.set_text(prev);
    } else if captured.is_none() {
        let _ = clipboard.clear();
    }
    copy_res?;
    Ok(captured)
}

/// Replace the active selection in the foreground app by pasting `text`.
pub fn replace_selected_text(text: &str) -> Result<(), InjectError> {
    ClipboardPasteInjector.insert_text(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_is_refused() {
        assert!(refuse_if_password(FocusKind::Password).is_err());
        assert!(refuse_if_password(FocusKind::Editable).is_ok());
    }

    #[test]
    fn empty_insert_is_ok() {
        let inj = ClipboardPasteInjector;
        inj.insert_text("").unwrap();
    }

    #[test]
    fn macos_cmd_v_and_c_use_raw_ansi_keycodes() {
        assert_eq!(MACOS_ANSI_C, 8);
        assert_eq!(MACOS_ANSI_V, 9);
        assert_eq!(MACOS_COMMAND, 0x37);
    }

    #[test]
    fn extract_captured_text_ignores_sentinel_and_blank() {
        let sentinel = "__smartvoice_sel_1_2__";
        assert_eq!(extract_captured_text(None, sentinel), None);
        assert_eq!(extract_captured_text(Some(sentinel), sentinel), None);
        assert_eq!(extract_captured_text(Some("   \n\t "), sentinel), None);
        assert_eq!(
            extract_captured_text(Some("hello selection"), sentinel),
            Some("hello selection".to_string())
        );
    }
}
