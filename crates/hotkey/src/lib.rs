//! Global hotkeys.
//!
//! Linux: evdev (`/dev/input`) with `input` group / udev rules, X11/Wayland
//! portal as fallback. macOS: CGEventTap. Windows: low-level keyboard hook.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum HotkeyError {
    #[error("permission denied (need input group or accessibility)")]
    PermissionDenied,
    #[error("backend unavailable: {0}")]
    Backend(String),
}

/// Dictation / translation / ask bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HotkeyAction {
    Dictation,
    Translation,
    Ask,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyBinding {
    pub action: HotkeyAction,
    /// OS-neutral key name, e.g. `"RightAlt"`.
    pub key: String,
    /// Hold-to-talk vs toggle.
    pub hold_to_talk: bool,
}

impl KeyBinding {
    pub fn default_dictation() -> Self {
        Self {
            action: HotkeyAction::Dictation,
            key: "RightAlt".into(),
            hold_to_talk: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyEventKind {
    Press,
    Release,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotkeyEvent {
    pub action: HotkeyAction,
    pub kind: KeyEventKind,
}

/// Platform watcher stub.
#[derive(Debug, Default)]
pub struct HotkeyWatcher {
    bindings: Vec<KeyBinding>,
}

impl HotkeyWatcher {
    pub fn new() -> Self {
        Self {
            bindings: vec![KeyBinding::default_dictation()],
        }
    }

    pub fn set_bindings(&mut self, bindings: Vec<KeyBinding>) {
        self.bindings = bindings;
    }

    pub fn bindings(&self) -> &[KeyBinding] {
        &self.bindings
    }

    /// Start OS-specific monitoring. M1: evdev / rdev.
    pub fn start(&self) -> Result<(), HotkeyError> {
        Ok(())
    }

    pub fn poll(&self) -> Option<HotkeyEvent> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_binding_is_right_alt_hold() {
        let b = KeyBinding::default_dictation();
        assert_eq!(b.key, "RightAlt");
        assert!(b.hold_to_talk);
    }
}
