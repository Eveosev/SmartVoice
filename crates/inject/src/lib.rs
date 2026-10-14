//! Insert transcribed text into the focused field.
//!
//! Linux: IBus / Fcitx5 stub, then clipboard + simulated paste
//! (`enigo` Ctrl+V, then `xdotool` / `wtype` / `ydotool`).
//! macOS: clipboard + Cmd+V. Windows: clipboard + Ctrl+V.

use std::process::Command;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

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
        #[cfg(target_os = "macos")]
        {
            if command_ok(
                "osascript",
                &[
                    "-e",
                    r#"tell application "System Events" to keystroke "v" using command down"#,
                ],
            ) {
                return Ok(());
            }
        }
        // Clipboard is set; caller can still paste manually.
        Ok(())
    }

    fn enigo_paste() -> Result<(), InjectError> {
        use enigo::{
            Direction::{Click, Press, Release},
            Enigo, Key, Keyboard, Settings,
        };
        let mut enigo =
            Enigo::new(&Settings::default()).map_err(|e| InjectError::Backend(e.to_string()))?;
        #[cfg(target_os = "macos")]
        let modifier = Key::Meta;
        #[cfg(not(target_os = "macos"))]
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
}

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
}
