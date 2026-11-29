//! Global hotkeys.
//!
//! Linux: evdev (`/dev/input`). macOS: listen-only `CGEventTap` on keycodes
//! and modifier flags (no TSM / `UCKeyTranslate`). Windows: `rdev`.
//! Hold-to-talk emits Press then Release.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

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
    #[cfg(target_os = "macos")]
    listening: Arc<AtomicBool>,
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
            #[cfg(target_os = "macos")]
            listening: Arc::new(AtomicBool::new(false)),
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

    pub fn is_listening(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.listening.load(Ordering::Acquire)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::probe().is_ok()
        }
    }

    #[cfg(target_os = "macos")]
    pub fn request_input_monitoring() -> bool {
        platform::request_input_monitoring()
    }

    pub fn poll(&self) -> Option<HotkeyEvent> {
        None
    }

    /// Background listener. Returns `PermissionDenied` if no device/hook.
    ///
    /// The OS callback only enqueues; `on_event` runs on a dedicated worker
    /// so transcription / paste never run inside a `CGEventTap`.
    pub fn spawn<F>(&self, on_event: F) -> Result<JoinHandle<()>, HotkeyError>
    where
        F: Fn(HotkeyEvent) + Send + Sync + 'static,
    {
        #[cfg(not(target_os = "macos"))]
        platform::probe()?;
        self.stop.store(false, Ordering::Relaxed);
        let bindings = Arc::clone(&self.bindings);
        let stop = Arc::clone(&self.stop);
        let (tx, rx) = mpsc::channel::<HotkeyEvent>();
        let stop_worker = Arc::clone(&self.stop);
        std::thread::Builder::new()
            .name("smartvoice-hotkey-dispatch".into())
            .spawn(move || {
                while !stop_worker.load(Ordering::Relaxed) {
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(event) => on_event(event),
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .expect("hotkey dispatch worker");
        Ok(platform::spawn(
            bindings,
            stop,
            #[cfg(target_os = "macos")]
            Arc::clone(&self.listening),
            move |event| {
                let _ = tx.send(event);
            },
        ))
    }
}

/// What the dictation worker is doing when a hotkey edge arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictationActivity {
    Idle,
    Recording,
    Busy,
}

/// Hotkey edge mapped through `hold_to_talk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictationHotkeyEffect {
    Begin,
    Finish,
    Ignore,
}

/// Hold-to-talk: press begins, release finishes.
/// Tap mode (`hold_to_talk=false`): press toggles, release is ignored.
/// A release used to finish immediately, so tap mode ended on the same click.
pub fn dictation_hotkey_effect(
    hold_to_talk: bool,
    kind: KeyEventKind,
    activity: DictationActivity,
) -> DictationHotkeyEffect {
    if hold_to_talk {
        return match (kind, activity) {
            (KeyEventKind::Press, DictationActivity::Idle) => DictationHotkeyEffect::Begin,
            (KeyEventKind::Release, DictationActivity::Recording) => DictationHotkeyEffect::Finish,
            _ => DictationHotkeyEffect::Ignore,
        };
    }
    match (kind, activity) {
        (KeyEventKind::Release, _) => DictationHotkeyEffect::Ignore,
        (KeyEventKind::Press, DictationActivity::Idle) => DictationHotkeyEffect::Begin,
        (KeyEventKind::Press, DictationActivity::Recording) => DictationHotkeyEffect::Finish,
        (KeyEventKind::Press, DictationActivity::Busy) => DictationHotkeyEffect::Ignore,
    }
}

fn hotkey_wall_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0)
}

/// One dictation hotkey at a time. `finish` runs on `smartvoice-final-pass`.
///
/// The final whisper call can sit inside a Metal graph until the process
/// exits. Running it on this pump would leave every later press queued on
/// `rx` and never started, even after the watchdog has put the engine back
/// in Idle.
pub fn spawn_dictation_pump<A, B, F>(
    rx: mpsc::Receiver<HotkeyEvent>,
    activity: A,
    begin: B,
    finish: F,
) -> JoinHandle<()>
where
    A: Fn() -> (bool, DictationActivity) + Send + 'static,
    B: Fn() + Send + 'static,
    F: Fn() + Send + Sync + 'static,
{
    let finish = Arc::new(finish);
    std::thread::Builder::new()
        .name("smartvoice-dictation".into())
        .spawn(move || {
            while let Ok(event) = rx.recv() {
                if event.action != HotkeyAction::Dictation {
                    continue;
                }
                let (hold_to_talk, activity) = activity();
                let effect = dictation_hotkey_effect(hold_to_talk, event.kind, activity);
                eprintln!(
                    "smartvoice: t={} step=hotkey-event kind={:?} activity={:?} effect={:?}",
                    hotkey_wall_ms(),
                    event.kind,
                    activity,
                    effect
                );
                match effect {
                    DictationHotkeyEffect::Begin => begin(),
                    DictationHotkeyEffect::Finish => {
                        eprintln!("smartvoice: t={} step=final-pass-spawned", hotkey_wall_ms());
                        let finish = Arc::clone(&finish);
                        std::thread::Builder::new()
                            .name("smartvoice-final-pass".into())
                            .spawn(move || finish())
                            .expect("final pass");
                    }
                    DictationHotkeyEffect::Ignore => {}
                }
            }
        })
        .expect("dictation worker")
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
        F: Fn(HotkeyEvent) + Send + Sync + 'static,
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

/// Carbon / HIToolbox virtual keycodes and IOHID left/right modifier bits.
/// Built on macOS and in unit tests so CI can check the mapping without TSM.
#[cfg(any(test, target_os = "macos"))]
mod macos_keys {
    use super::{KeyBinding, KeyEventKind};

    pub const RIGHT_OPTION: u16 = 0x3D;
    pub const OPTION: u16 = 0x3A;
    pub const RIGHT_CONTROL: u16 = 0x3E;
    pub const CONTROL: u16 = 0x3B;
    pub const RIGHT_SHIFT: u16 = 0x3C;
    pub const SHIFT: u16 = 0x38;
    pub const RIGHT_COMMAND: u16 = 0x36;
    pub const COMMAND: u16 = 0x37;
    pub const CAPS_LOCK: u16 = 0x39;
    pub const SPACE: u16 = 0x31;
    pub const F8: u16 = 0x64;
    pub const F9: u16 = 0x65;

    const NX_DEVICELCTL: u64 = 0x0000_0001;
    const NX_DEVICELSHIFT: u64 = 0x0000_0002;
    const NX_DEVICERSHIFT: u64 = 0x0000_0004;
    const NX_DEVICELCMD: u64 = 0x0000_0008;
    const NX_DEVICERCMD: u64 = 0x0000_0010;
    const NX_DEVICELALT: u64 = 0x0000_0020;
    const NX_DEVICERALT: u64 = 0x0000_0040;
    const NX_DEVICERCTL: u64 = 0x0000_2000;

    const FLAG_ALPHA_SHIFT: u64 = 0x0001_0000;
    const FLAG_SHIFT: u64 = 0x0002_0000;
    const FLAG_CONTROL: u64 = 0x0004_0000;
    const FLAG_ALTERNATE: u64 = 0x0008_0000;
    const FLAG_COMMAND: u64 = 0x0010_0000;

    pub fn virtual_keycode(name: &str) -> Option<u16> {
        match name {
            "RightAlt" | "AltGr" => Some(RIGHT_OPTION),
            "LeftAlt" => Some(OPTION),
            "RightCtrl" | "RightControl" => Some(RIGHT_CONTROL),
            "LeftCtrl" | "LeftControl" => Some(CONTROL),
            "RightShift" => Some(RIGHT_SHIFT),
            "LeftShift" => Some(SHIFT),
            "Super" | "Meta" | "RightSuper" => Some(RIGHT_COMMAND),
            "LeftSuper" => Some(COMMAND),
            "F8" => Some(F8),
            "F9" => Some(F9),
            "CapsLock" => Some(CAPS_LOCK),
            "Space" => Some(SPACE),
            _ => None,
        }
    }

    pub fn name_for_code(code: u16, bindings: &[KeyBinding]) -> Option<String> {
        bindings.iter().find_map(|b| {
            virtual_keycode(&b.key)
                .filter(|c| *c == code)
                .map(|_| b.key.clone())
        })
    }

    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    pub struct EventInterest {
        pub modifiers: bool,
        pub regular_keys: bool,
    }

    impl EventInterest {
        pub fn for_bindings(bindings: &[KeyBinding]) -> Self {
            let mut interest = Self::default();
            for code in bindings
                .iter()
                .filter_map(|binding| virtual_keycode(&binding.key))
            {
                if modifier_bits(code).is_some() {
                    interest.modifiers = true;
                } else {
                    interest.regular_keys = true;
                }
            }
            interest
        }
    }

    fn modifier_bits(code: u16) -> Option<(u64, u64)> {
        match code {
            RIGHT_OPTION => Some((NX_DEVICERALT, FLAG_ALTERNATE)),
            OPTION => Some((NX_DEVICELALT, FLAG_ALTERNATE)),
            RIGHT_CONTROL => Some((NX_DEVICERCTL, FLAG_CONTROL)),
            CONTROL => Some((NX_DEVICELCTL, FLAG_CONTROL)),
            RIGHT_SHIFT => Some((NX_DEVICERSHIFT, FLAG_SHIFT)),
            SHIFT => Some((NX_DEVICELSHIFT, FLAG_SHIFT)),
            RIGHT_COMMAND => Some((NX_DEVICERCMD, FLAG_COMMAND)),
            COMMAND => Some((NX_DEVICELCMD, FLAG_COMMAND)),
            CAPS_LOCK => Some((FLAG_ALPHA_SHIFT, FLAG_ALPHA_SHIFT)),
            _ => None,
        }
    }

    fn opposite_device_bit(code: u16) -> u64 {
        match code {
            RIGHT_OPTION => NX_DEVICELALT,
            OPTION => NX_DEVICERALT,
            RIGHT_CONTROL => NX_DEVICELCTL,
            CONTROL => NX_DEVICERCTL,
            RIGHT_SHIFT => NX_DEVICELSHIFT,
            SHIFT => NX_DEVICERSHIFT,
            RIGHT_COMMAND => NX_DEVICELCMD,
            COMMAND => NX_DEVICERCMD,
            _ => 0,
        }
    }

    /// Press/release from `kCGEventFlagsChanged` using keycode + flag bits only.
    pub fn kind_from_flags(code: u16, flags: u64) -> Option<KeyEventKind> {
        let (device, generic) = modifier_bits(code)?;
        let down = flags & device != 0
            || (device == generic && flags & generic != 0)
            || (flags & generic != 0 && flags & opposite_device_bit(code) == 0);
        Some(if down {
            KeyEventKind::Press
        } else {
            KeyEventKind::Release
        })
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use core_foundation::base::TCFType;
    use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop};
    use core_graphics::event::{
        CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
        CallbackResult, EventField,
    };
    use std::collections::HashMap;
    use std::time::Duration;

    use super::macos_keys::EventInterest;

    fn tap_was_disabled(etype: CGEventType) -> bool {
        matches!(
            etype,
            CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput
        )
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventTapEnable(tap: core_foundation::mach_port::CFMachPortRef, enable: bool);
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightListenEventAccess() -> bool;
        fn CGRequestListenEventAccess() -> bool;
    }
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }

    fn keyboard_access() -> bool {
        unsafe { CGPreflightListenEventAccess() || AXIsProcessTrusted() }
    }
    pub fn request_input_monitoring() -> bool {
        unsafe { CGRequestListenEventAccess() }
    }
    pub fn probe() -> Result<(), HotkeyError> {
        keyboard_access()
            .then_some(())
            .ok_or(HotkeyError::PermissionDenied)
    }

    fn run_tap<F>(
        location: CGEventTapLocation,
        interest: EventInterest,
        bindings: Arc<Mutex<Vec<KeyBinding>>>,
        stop: Arc<AtomicBool>,
        listening: &AtomicBool,
        on_event: Arc<F>,
    ) -> Result<(), ()>
    where
        F: Fn(HotkeyEvent) + Send + Sync + 'static,
    {
        use core_foundation::mach_port::CFMachPortRef;
        use core_foundation::runloop::kCFRunLoopCommonModes;
        use std::cell::Cell;
        use std::rc::Rc;

        let held = Rc::new(std::cell::RefCell::new(HashMap::<u16, HotkeyAction>::new()));
        let held_cb = Rc::clone(&held);
        let send = Arc::clone(&on_event);
        let stop_cb = Arc::clone(&stop);
        let tap_port = Rc::new(Cell::new(None::<CFMachPortRef>));
        let tap_port_cb = Rc::clone(&tap_port);
        let live_bindings = Arc::clone(&bindings);
        let mut event_types = Vec::new();
        if interest.modifiers {
            event_types.push(CGEventType::FlagsChanged);
        }
        if interest.regular_keys {
            event_types.extend([CGEventType::KeyDown, CGEventType::KeyUp]);
        }
        // Same thread as the run loop (see CGEventTap::with_enabled). The tap
        // is dropped after `run_loop_until` returns.
        let tap = unsafe {
            CGEventTap::new_unchecked(
                location,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::ListenOnly,
                event_types,
                move |_proxy, etype, event| {
                    if tap_was_disabled(etype) {
                        for (_, action) in held_cb.borrow_mut().drain() {
                            send(HotkeyEvent {
                                action,
                                kind: KeyEventKind::Release,
                            });
                        }
                        if let Some(port) = tap_port_cb.get() {
                            CGEventTapEnable(port, true);
                        }
                        return CallbackResult::Keep;
                    }
                    if stop_cb.load(Ordering::Relaxed) {
                        return CallbackResult::Keep;
                    }
                    let code =
                        event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
                    let kind = match etype {
                        CGEventType::KeyDown => Some(KeyEventKind::Press),
                        CGEventType::KeyUp => Some(KeyEventKind::Release),
                        CGEventType::FlagsChanged => {
                            macos_keys::kind_from_flags(code, event.get_flags().bits())
                        }
                        _ => None,
                    };
                    let mut held = held_cb.borrow_mut();
                    match kind {
                        Some(KeyEventKind::Press) => {
                            if let std::collections::hash_map::Entry::Vacant(entry) =
                                held.entry(code)
                            {
                                let current =
                                    live_bindings.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(binding) = macos_keys::name_for_code(code, &current)
                                    .and_then(|name| match_binding(&name, &current))
                                {
                                    entry.insert(binding.action);
                                    send(HotkeyEvent {
                                        action: binding.action,
                                        kind: KeyEventKind::Press,
                                    });
                                }
                            }
                        }
                        Some(KeyEventKind::Release) => {
                            if let Some(action) = held.remove(&code) {
                                send(HotkeyEvent {
                                    action,
                                    kind: KeyEventKind::Release,
                                });
                            }
                        }
                        None => {}
                    }
                    CallbackResult::Keep
                },
            )
        }?;
        tap_port.set(Some(tap.mach_port().as_concrete_TypeRef()));
        let loop_source = tap
            .mach_port()
            .create_runloop_source(0)
            .expect("hotkey runloop source");
        CFRunLoop::get_current().add_source(&loop_source, unsafe { kCFRunLoopCommonModes });
        tap.enable();
        listening.store(true, Ordering::Release);
        while !stop.load(Ordering::Relaxed) {
            CFRunLoop::run_in_mode(
                unsafe { kCFRunLoopDefaultMode },
                Duration::from_millis(500),
                false,
            );
            if EventInterest::for_bindings(&bindings.lock().unwrap_or_else(|e| e.into_inner()))
                != interest
            {
                break;
            }
            if unsafe {
                core_foundation::mach_port::CFMachPortIsValid(tap.mach_port().as_concrete_TypeRef())
            } == 0
            {
                break;
            }
        }
        listening.store(false, Ordering::Release);
        for (_, action) in held.borrow_mut().drain() {
            on_event(HotkeyEvent {
                action,
                kind: KeyEventKind::Release,
            });
        }
        CFRunLoop::get_current().remove_source(&loop_source, unsafe { kCFRunLoopCommonModes });
        Ok(())
    }

    pub fn spawn<F>(
        bindings: Arc<Mutex<Vec<KeyBinding>>>,
        stop: Arc<AtomicBool>,
        listening: Arc<AtomicBool>,
        on_event: F,
    ) -> JoinHandle<()>
    where
        F: Fn(HotkeyEvent) + Send + Sync + 'static,
    {
        std::thread::Builder::new()
            .name("smartvoice-hotkey-macos".into())
            .spawn(move || {
                let callback = Arc::new(on_event);
                while !stop.load(Ordering::Relaxed) {
                    let interest = EventInterest::for_bindings(
                        &bindings.lock().unwrap_or_else(|e| e.into_inner()),
                    );
                    // Quartz removes unauthorized events and refuses an empty mask.
                    // For a modifier-only shortcut the flags tap is the definitive check.
                    // A mixed tap could succeed with only flags, so check keyboard access too.
                    if interest != EventInterest::default()
                        && (!(interest.modifiers && interest.regular_keys) || keyboard_access())
                        && [CGEventTapLocation::Session, CGEventTapLocation::HID]
                            .into_iter()
                            .any(|location| {
                                run_tap(
                                    location,
                                    interest,
                                    bindings.clone(),
                                    stop.clone(),
                                    &listening,
                                    callback.clone(),
                                )
                                .is_ok()
                            })
                    {
                        continue;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            })
            .expect("spawn macOS hotkey thread")
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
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
        F: Fn(HotkeyEvent) + Send + Sync + 'static,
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

    #[test]
    fn macos_subscribes_only_to_events_needed_by_the_bindings() {
        use macos_keys::EventInterest;
        let modifier = KeyBinding::default_dictation();
        let f8 = KeyBinding {
            key: "F8".into(),
            ..modifier.clone()
        };
        let interest = EventInterest::for_bindings(std::slice::from_ref(&modifier));
        assert!(interest.modifiers && !interest.regular_keys);
        let interest = EventInterest::for_bindings(std::slice::from_ref(&f8));
        assert!(!interest.modifiers && interest.regular_keys);
        let interest = EventInterest::for_bindings(&[modifier, f8]);
        assert!(interest.modifiers && interest.regular_keys);
    }

    #[test]
    fn macos_right_option_is_keycode_61() {
        assert_eq!(macos_keys::virtual_keycode("RightAlt"), Some(61));
        assert_eq!(macos_keys::RIGHT_OPTION, 61);
        assert!(macos_keys::kind_from_flags(macos_keys::RIGHT_OPTION, 0).is_some());
        assert!(macos_keys::kind_from_flags(macos_keys::SPACE, 0).is_none());
    }

    #[test]
    fn macos_flags_changed_uses_keycode_not_layout() {
        const NX_DEVICERALT: u64 = 0x0000_0040;
        const FLAG_ALTERNATE: u64 = 0x0008_0000;
        let down = FLAG_ALTERNATE | NX_DEVICERALT;
        assert_eq!(
            macos_keys::kind_from_flags(macos_keys::RIGHT_OPTION, down),
            Some(KeyEventKind::Press)
        );
        assert_eq!(
            macos_keys::kind_from_flags(macos_keys::RIGHT_OPTION, 0),
            Some(KeyEventKind::Release)
        );
        // Left Option down must not look like Right Option down.
        const NX_DEVICELALT: u64 = 0x0000_0020;
        assert_eq!(
            macos_keys::kind_from_flags(macos_keys::RIGHT_OPTION, FLAG_ALTERNATE | NX_DEVICELALT),
            Some(KeyEventKind::Release)
        );
        let bindings = vec![KeyBinding::default_dictation()];
        assert_eq!(
            macos_keys::name_for_code(61, &bindings).as_deref(),
            Some("RightAlt")
        );
    }

    #[test]
    fn hold_to_talk_release_finishes_and_tap_release_does_not() {
        use DictationActivity::*;
        use DictationHotkeyEffect::*;
        assert_eq!(
            dictation_hotkey_effect(true, KeyEventKind::Press, Idle),
            Begin
        );
        assert_eq!(
            dictation_hotkey_effect(true, KeyEventKind::Release, Recording),
            Finish
        );
        assert_eq!(
            dictation_hotkey_effect(true, KeyEventKind::Release, Idle),
            Ignore
        );
        assert_eq!(
            dictation_hotkey_effect(false, KeyEventKind::Press, Idle),
            Begin
        );
        assert_eq!(
            dictation_hotkey_effect(false, KeyEventKind::Release, Recording),
            Ignore
        );
        assert_eq!(
            dictation_hotkey_effect(false, KeyEventKind::Press, Recording),
            Finish
        );
        assert_eq!(
            dictation_hotkey_effect(false, KeyEventKind::Press, Busy),
            Ignore
        );
    }

    #[test]
    fn a_stuck_finish_does_not_swallow_the_next_press() {
        use std::sync::atomic::AtomicUsize;

        let phase = Arc::new(Mutex::new(DictationActivity::Idle));
        let begins = Arc::new(AtomicUsize::new(0));
        let finish_entered = Arc::new(AtomicBool::new(false));
        let (unblock_tx, block_rx) = mpsc::channel::<()>();
        let block_rx = Arc::new(Mutex::new(Some(block_rx)));
        let (tx, rx) = mpsc::channel();

        let phase_now = Arc::clone(&phase);
        let phase_begin = Arc::clone(&phase);
        let begins_begin = Arc::clone(&begins);
        let phase_finish = Arc::clone(&phase);
        let entered = Arc::clone(&finish_entered);
        let blocker = Arc::clone(&block_rx);
        let pump = spawn_dictation_pump(
            rx,
            move || {
                (
                    true,
                    *phase_now.lock().unwrap_or_else(|err| err.into_inner()),
                )
            },
            move || {
                begins_begin.fetch_add(1, Ordering::SeqCst);
                *phase_begin.lock().unwrap_or_else(|err| err.into_inner()) =
                    DictationActivity::Recording;
            },
            move || {
                *phase_finish.lock().unwrap_or_else(|err| err.into_inner()) =
                    DictationActivity::Busy;
                entered.store(true, Ordering::SeqCst);
                if let Some(rx) = blocker.lock().unwrap_or_else(|err| err.into_inner()).take() {
                    let _ = rx.recv();
                }
            },
        );

        let press = HotkeyEvent {
            action: HotkeyAction::Dictation,
            kind: KeyEventKind::Press,
        };
        let release = HotkeyEvent {
            action: HotkeyAction::Dictation,
            kind: KeyEventKind::Release,
        };
        tx.send(press.clone()).expect("press");
        let ready = wait_hotkey(|| {
            begins.load(Ordering::SeqCst) == 1
                && *phase.lock().unwrap_or_else(|err| err.into_inner())
                    == DictationActivity::Recording
        });
        assert!(ready, "the first press never started");
        tx.send(release).expect("release");
        assert!(
            wait_hotkey(|| finish_entered.load(Ordering::SeqCst)),
            "the final pass never started"
        );
        *phase.lock().unwrap_or_else(|err| err.into_inner()) = DictationActivity::Idle;
        tx.send(press).expect("second press");
        assert!(
            wait_hotkey(|| begins.load(Ordering::SeqCst) >= 2),
            "the press after the timeout stayed queued behind the stuck final"
        );
        assert!(
            !pump.is_finished(),
            "the pump exited while the final was still running"
        );
        let _ = unblock_tx.send(());
        drop(tx);
        pump.join().expect("dictation pump");
    }

    fn wait_hotkey(mut pred: impl FnMut() -> bool) -> bool {
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while std::time::Instant::now() < deadline {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }
}
