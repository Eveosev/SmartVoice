//! System audio output auto-mute while recording, with crash recovery.
//!
//! When enabled, dictation mutes the OS output device before capture starts so
//! speakers do not bleed into the microphone, then restores the previous mute
//! state when capture stops, cancels, or drops. A small marker file records
//! active mutes so a hard crash is recovered on the next app launch.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub trait OutputMuteControl: Send + Sync {
    /// Returns `Some(true)` if output is already muted, `Some(false)` if not,
    /// or `None` if the platform cannot query it.
    fn is_muted(&self) -> Option<bool>;
    fn set_muted(&self, muted: bool) -> Result<(), String>;
}

#[derive(Debug, Default)]
pub struct PlatformOutputMute;

impl OutputMuteControl for PlatformOutputMute {
    fn is_muted(&self) -> Option<bool> {
        #[cfg(target_os = "macos")]
        {
            let out = std::process::Command::new("osascript")
                .args(["-e", "output muted of (get volume settings)"])
                .output()
                .ok()?;
            if !out.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&out.stdout)
                .trim()
                .to_ascii_lowercase();
            match text.as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            }
        }
        #[cfg(target_os = "linux")]
        {
            if let Ok(out) = std::process::Command::new("pactl")
                .args(["get-sink-mute", "@DEFAULT_SINK@"])
                .output()
            {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
                    if s.contains("yes") {
                        return Some(true);
                    }
                    if s.contains("no") {
                        return Some(false);
                    }
                }
            }
            if let Ok(out) = std::process::Command::new("wpctl")
                .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
                .output()
            {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout);
                    return Some(s.contains("[MUTED]"));
                }
            }
            None
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            None
        }
    }

    fn set_muted(&self, muted: bool) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            let script = if muted {
                "set volume with output muted"
            } else {
                "set volume without output muted"
            };
            let status = std::process::Command::new("osascript")
                .args(["-e", script])
                .status()
                .map_err(|err| err.to_string())?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("osascript exited with {status}"))
            }
        }
        #[cfg(target_os = "linux")]
        {
            let flag = if muted { "1" } else { "0" };
            if std::process::Command::new("pactl")
                .args(["set-sink-mute", "@DEFAULT_SINK@", flag])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
            {
                return Ok(());
            }
            if std::process::Command::new("wpctl")
                .args(["set-mute", "@DEFAULT_AUDIO_SINK@", flag])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
            {
                return Ok(());
            }
            let amixer_arg = if muted { "mute" } else { "unmute" };
            if std::process::Command::new("amixer")
                .args(["sset", "Master", amixer_arg])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
            {
                return Ok(());
            }
            Err("no supported Linux mixer command succeeded".into())
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = muted;
            Ok(())
        }
    }
}

struct MuteState {
    we_muted: bool,
    marker_path: Option<PathBuf>,
}

/// Coordinates muting system output across a dictation take with crash recovery.
#[derive(Clone)]
pub struct OutputMuteManager {
    control: Arc<dyn OutputMuteControl>,
    state: Arc<Mutex<MuteState>>,
}

impl OutputMuteManager {
    pub fn new(marker_path: Option<PathBuf>) -> Self {
        Self::with_control(Arc::new(PlatformOutputMute), marker_path)
    }

    pub fn with_control(control: Arc<dyn OutputMuteControl>, marker_path: Option<PathBuf>) -> Self {
        Self {
            control,
            state: Arc::new(Mutex::new(MuteState {
                we_muted: false,
                marker_path,
            })),
        }
    }

    /// If a previous process crashed while output was muted by us, unmute now.
    pub fn recover_if_dirty(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if !state
            .marker_path
            .as_ref()
            .is_some_and(|path| path.is_file())
        {
            return false;
        }
        state.we_muted = true;
        self.restore_locked(&mut state)
    }

    /// Mute system output if it is not already muted. Returns `true` if we
    /// changed the mute state and will restore it later.
    pub fn mute_for_recording(&self) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.we_muted {
            return true;
        }
        if matches!(self.control.is_muted(), Some(true)) {
            return false;
        }
        if let Some(path) = guard.marker_path.as_deref() {
            write_marker(path);
        }
        if self.control.set_muted(true).is_ok() {
            guard.we_muted = true;
            true
        } else {
            if let Some(path) = guard.marker_path.as_deref() {
                let _ = fs::remove_file(path);
            }
            false
        }
    }

    /// Restore system output if we muted it for this recording.
    pub fn restore_after_recording(&self) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.restore_locked(&mut guard)
    }

    fn restore_locked(&self, guard: &mut MuteState) -> bool {
        if !guard.we_muted {
            return false;
        }
        if let Err(err) = self.control.set_muted(false) {
            eprintln!("smartvoice: could not restore system output: {err}");
            return false;
        }
        if let Some(path) = guard.marker_path.as_deref() {
            let _ = fs::remove_file(path);
        }
        guard.we_muted = false;
        true
    }

    pub fn is_holding_mute(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .we_muted
    }
}

fn write_marker(path: &Path) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, b"muted-by-smartvoice\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct MockControl {
        muted: AtomicBool,
        set_calls: AtomicUsize,
        fail_unmute: AtomicBool,
    }

    impl MockControl {
        fn new(initial: bool) -> Arc<Self> {
            Arc::new(Self {
                muted: AtomicBool::new(initial),
                set_calls: AtomicUsize::new(0),
                fail_unmute: AtomicBool::new(false),
            })
        }
    }

    impl OutputMuteControl for MockControl {
        fn is_muted(&self) -> Option<bool> {
            Some(self.muted.load(Ordering::SeqCst))
        }

        fn set_muted(&self, muted: bool) -> Result<(), String> {
            self.set_calls.fetch_add(1, Ordering::SeqCst);
            if !muted && self.fail_unmute.load(Ordering::SeqCst) {
                return Err("mixer unavailable".into());
            }
            self.muted.store(muted, Ordering::SeqCst);
            Ok(())
        }
    }

    fn temp_marker(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "smartvoice-mute-{name}-{}.marker",
            std::process::id()
        ))
    }

    #[test]
    fn mutes_and_restores_when_unmuted_initially() {
        let marker = temp_marker("roundtrip");
        let _ = fs::remove_file(&marker);
        let ctrl = MockControl::new(false);
        let mgr = OutputMuteManager::with_control(ctrl.clone(), Some(marker.clone()));

        assert!(mgr.mute_for_recording());
        assert!(ctrl.muted.load(Ordering::SeqCst));
        assert!(marker.is_file());
        assert!(mgr.is_holding_mute());

        // Idempotent second mute call.
        assert!(mgr.mute_for_recording());
        assert_eq!(ctrl.set_calls.load(Ordering::SeqCst), 1);

        assert!(mgr.restore_after_recording());
        assert!(!ctrl.muted.load(Ordering::SeqCst));
        assert!(!marker.exists());
        assert!(!mgr.is_holding_mute());
        assert!(!mgr.restore_after_recording());
    }

    #[test]
    fn leaves_output_alone_when_user_already_muted() {
        let marker = temp_marker("already");
        let _ = fs::remove_file(&marker);
        let ctrl = MockControl::new(true);
        let mgr = OutputMuteManager::with_control(ctrl.clone(), Some(marker.clone()));

        assert!(!mgr.mute_for_recording());
        assert_eq!(ctrl.set_calls.load(Ordering::SeqCst), 0);
        assert!(!marker.exists());
        assert!(!mgr.restore_after_recording());
        assert!(ctrl.muted.load(Ordering::SeqCst));
    }

    #[test]
    fn failed_unmute_remains_recoverable_across_restart() {
        let marker = temp_marker("retry");
        let ctrl = MockControl::new(false);
        let recording = OutputMuteManager::with_control(ctrl.clone(), Some(marker.clone()));
        assert!(recording.mute_for_recording());

        ctrl.fail_unmute.store(true, Ordering::SeqCst);
        assert!(!recording.restore_after_recording());
        assert!(recording.is_holding_mute());
        assert!(ctrl.muted.load(Ordering::SeqCst));
        assert!(marker.is_file());
        drop(recording);

        let restarted = OutputMuteManager::with_control(ctrl.clone(), Some(marker.clone()));
        assert!(!restarted.recover_if_dirty());
        assert!(restarted.is_holding_mute());
        assert!(marker.is_file());
        ctrl.fail_unmute.store(false, Ordering::SeqCst);
        assert!(restarted.restore_after_recording());
        assert!(!ctrl.muted.load(Ordering::SeqCst));
        assert!(!marker.exists());
    }

    #[test]
    fn recovers_dirty_marker_left_by_crash() {
        let marker = temp_marker("recover");
        write_marker(&marker);
        let ctrl = MockControl::new(true);
        let mgr = OutputMuteManager::with_control(ctrl.clone(), Some(marker.clone()));

        assert!(mgr.recover_if_dirty());
        assert!(!ctrl.muted.load(Ordering::SeqCst));
        assert!(!marker.exists());
        assert!(!mgr.recover_if_dirty());
    }
}
