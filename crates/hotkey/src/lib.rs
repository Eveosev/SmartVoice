//! Global hotkeys.
//!
//! Linux: evdev (`/dev/input`). macOS / Windows: `rdev` (CGEventTap /
//! low-level hook). Hold-to-talk emits Press then Release.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum HotkeyError {
    #[error("permission denied (need input group or accessibility)")]
    PermissionDenied,
    #[error("unknown key: {0}")]
    UnknownKey(String),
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

pub fn known_key_names() -> &'static [&'static str] {
    &[
        "RightAlt",
        "LeftAlt",
        "RightCtrl",
        "LeftCtrl",
        "RightShift",
        "LeftShift",
        "Super",
        "F8",
        "F9",
        "CapsLock",
        "Space",
    ]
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

/// Platform watcher. Bindings can be updated while the thread runs.
#[derive(Clone)]
pub struct HotkeyWatcher {
    bindings: Arc<Mutex<Vec<KeyBinding>>>,
    stop: Arc<AtomicBool>,
}

impl Default for HotkeyWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for HotkeyWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HotkeyWatcher")
            .field("bindings", &self.bindings())
            .finish()
    }
}

impl HotkeyWatcher {
    pub fn new() -> Self {
        Self {
            bindings: Arc::new(Mutex::new(vec![KeyBinding::default_dictation()])),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn set_bindings(&self, bindings: Vec<KeyBinding>) {
        if let Ok(mut guard) = self.bindings.lock() {
            *guard = bindings;
        }
    }

    pub fn bindings(&self) -> Vec<KeyBinding> {
        self.bindings.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Probe whether a backend can open. Does not start a thread.
    pub fn probe() -> Result<(), HotkeyError> {
        platform::probe()
    }

    /// Start OS-specific monitoring (legacy no-op if spawn is used).
    pub fn start(&self) -> Result<(), HotkeyError> {
        platform::probe()
    }

    pub fn poll(&self) -> Option<HotkeyEvent> {
        None
    }

    /// Background listener. Returns `PermissionDenied` if no device/hook.
    pub fn spawn<F>(&self, on_event: F) -> Result<JoinHandle<()>, HotkeyError>
    where
        F: Fn(HotkeyEvent) + Send + 'static,
    {
        platform::probe()?;
        self.stop.store(false, Ordering::Relaxed);
        let bindings = Arc::clone(&self.bindings);
        let stop = Arc::clone(&self.stop);
        Ok(platform::spawn(bindings, stop, on_event))
    }
}

fn match_binding(name: &str, bindings: &[KeyBinding]) -> Option<KeyBinding> {
    bindings
        .iter()
        .find(|b| b.key.eq_ignore_ascii_case(name))
        .cloned()
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use evdev::{Device, EventSummary, KeyCode};
    use std::fs;
    use std::os::unix::fs::FileTypeExt;
    use std::time::Duration;

    pub fn probe() -> Result<(), HotkeyError> {
        if open_keyboards().is_empty() {
            return Err(HotkeyError::PermissionDenied);
        }
        Ok(())
    }

    fn open_keyboards() -> Vec<Device> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir("/dev/input") else {
            return out;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !fname.starts_with("event") {
                continue;
            }
            if let Ok(meta) = fs::metadata(&path) {
                if !meta.file_type().is_char_device() {
                    continue;
                }
            }
            if let Ok(dev) = Device::open(&path) {
                let keys = dev.supported_keys();
                let interesting = keys
                    .map(|k| {
                        k.contains(KeyCode::KEY_RIGHTALT)
                            || k.contains(KeyCode::KEY_LEFTALT)
                            || k.contains(KeyCode::KEY_A)
                    })
                    .unwrap_or(false);
                if interesting {
                    let _ = dev.set_nonblocking(true);
                    out.push(dev);
                }
            }
        }
        out
    }

    fn evdev_key(name: &str) -> Option<KeyCode> {
        match name {
            "RightAlt" | "AltGr" => Some(KeyCode::KEY_RIGHTALT),
            "LeftAlt" => Some(KeyCode::KEY_LEFTALT),
            "RightCtrl" | "RightControl" => Some(KeyCode::KEY_RIGHTCTRL),
            "LeftCtrl" | "LeftControl" => Some(KeyCode::KEY_LEFTCTRL),
            "RightShift" => Some(KeyCode::KEY_RIGHTSHIFT),
            "LeftShift" => Some(KeyCode::KEY_LEFTSHIFT),
            "Super" | "Meta" | "RightSuper" => Some(KeyCode::KEY_RIGHTMETA),
            "LeftSuper" => Some(KeyCode::KEY_LEFTMETA),
            "F8" => Some(KeyCode::KEY_F8),
            "F9" => Some(KeyCode::KEY_F9),
            "CapsLock" => Some(KeyCode::KEY_CAPSLOCK),
            "Space" => Some(KeyCode::KEY_SPACE),
            _ => None,
        }
    }

    fn name_for_key(key: KeyCode, bindings: &[KeyBinding]) -> Option<String> {
        for b in bindings {
            if evdev_key(&b.key) == Some(key) {
                return Some(b.key.clone());
            }
        }
        None
    }

    pub fn spawn<F>(
        bindings: Arc<Mutex<Vec<KeyBinding>>>,
        stop: Arc<AtomicBool>,
        on_event: F,
    ) -> JoinHandle<()>
    where
        F: Fn(HotkeyEvent) + Send + 'static,
    {
        std::thread::spawn(move || {
            let mut devices = open_keyboards();
            while !stop.load(Ordering::Relaxed) {
                if devices.is_empty() {
                    devices = open_keyboards();
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
                for dev in &mut devices {
                    let events = match dev.fetch_events() {
                        Ok(ev) => ev,
                        Err(_) => continue,
                    };
                    for event in events {
                        let EventSummary::Key(_, key, value) = event.destructure() else {
                            continue;
                        };
                        let kind = match value {
                            1 => KeyEventKind::Press,
                            0 => KeyEventKind::Release,
                            _ => continue,
                        };
                        let current = bindings.lock().map(|g| g.clone()).unwrap_or_default();
                        if let Some(name) = name_for_key(key, &current) {
                            if let Some(binding) = match_binding(&name, &current) {
                                on_event(HotkeyEvent {
                                    action: binding.action,
                                    kind,
                                });
                            }
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        })
    }

    #[allow(dead_code)]
    pub fn validate_key(name: &str) -> Result<(), HotkeyError> {
        evdev_key(name)
            .map(|_| ())
            .ok_or_else(|| HotkeyError::UnknownKey(name.into()))
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::*;
    use rdev::{EventType, Key};

    pub fn probe() -> Result<(), HotkeyError> {
        Ok(())
    }

    fn rdev_key(name: &str) -> Option<Key> {
        match name {
            "RightAlt" | "AltGr" => Some(Key::AltGr),
            "LeftAlt" => Some(Key::Alt),
            "RightCtrl" | "RightControl" => Some(Key::ControlRight),
            "LeftCtrl" | "LeftControl" => Some(Key::ControlLeft),
            "RightShift" => Some(Key::ShiftRight),
            "LeftShift" => Some(Key::ShiftLeft),
            "Super" | "Meta" | "RightSuper" => Some(Key::MetaRight),
            "LeftSuper" => Some(Key::MetaLeft),
            "F8" => Some(Key::F8),
            "F9" => Some(Key::F9),
            "CapsLock" => Some(Key::CapsLock),
            "Space" => Some(Key::Space),
            _ => None,
        }
    }

    fn name_for_key(key: Key, bindings: &[KeyBinding]) -> Option<String> {
        for b in bindings {
            if rdev_key(&b.key) == Some(key) {
                return Some(b.key.clone());
            }
        }
        None
    }

    pub fn spawn<F>(
        bindings: Arc<Mutex<Vec<KeyBinding>>>,
        stop: Arc<AtomicBool>,
        on_event: F,
    ) -> JoinHandle<()>
    where
        F: Fn(HotkeyEvent) + Send + 'static,
    {
        std::thread::spawn(move || {
            let callback_stop = Arc::clone(&stop);
            let _ = rdev::listen(move |event| {
                if callback_stop.load(Ordering::Relaxed) {
                    return;
                }
                let (key, kind) = match event.event_type {
                    EventType::KeyPress(k) => (k, KeyEventKind::Press),
                    EventType::KeyRelease(k) => (k, KeyEventKind::Release),
                    _ => return,
                };
                let current = bindings.lock().map(|g| g.clone()).unwrap_or_default();
                if let Some(name) = name_for_key(key, &current) {
                    if let Some(binding) = match_binding(&name, &current) {
                        on_event(HotkeyEvent {
                            action: binding.action,
                            kind,
                        });
                    }
                }
            });
        })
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

    #[test]
    fn known_keys_include_right_alt() {
        assert!(known_key_names().contains(&"RightAlt"));
    }
}
