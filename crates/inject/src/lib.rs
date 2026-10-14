//! Insert transcribed text into the focused field.
//!
//! Linux: IBus / Fcitx5 engine (`commit_text`) first; fallback clipboard +
//! paste (`uinput` / ydotool / wtype / xdotool). Never inject into password
//! fields. macOS: AX / Cmd+V. Windows: SendInput / UIA.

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

impl Injector for ClipboardPasteInjector {
    fn kind(&self) -> InjectBackendKind {
        InjectBackendKind::ClipboardPaste
    }

    fn probe_focus(&self) -> Result<FocusKind, InjectError> {
        Ok(FocusKind::None)
    }

    fn insert_text(&self, _text: &str) -> Result<(), InjectError> {
        Ok(())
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

/// Prefer IME commit when available; otherwise clipboard + paste (M1).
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
}
