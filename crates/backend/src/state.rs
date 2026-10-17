//! Backend status state machine from `docs/BACKEND_DESIGN.md` §4.
//!
//! Transitions that are not in the diagram are ignored, except three edges the
//! existing dictate path needs:
//! - `DownloadStarted` from any state except `awaiting_fallback_confirm`, so a
//!   whisper weight download (already selected, not an onboarding step) shows
//!   `downloading`.
//! - `DownloadFailed` from any state, so a failed `ensure_model` is visible.
//! - `UserSwitchModel` / `ClearConfig` from any state, so a settings change is
//!   not only valid while `ready` or `unavailable`.

use crate::error::ErrorCode;
use crate::types::{BackendState, FallbackPolicy};

/// Crashes counted toward `E_SIDECAR_CRASH_LOOP`.
pub const CRASH_WINDOW_MS: u64 = 5 * 60 * 1000;
pub const CRASH_LOOP_LIMIT: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceOrigin {
    /// In-process whisper. This is the fallback target, not something that falls back.
    InProc,
    /// Local sidecar. Confirm before leaving it (B4 owns the process).
    Sidecar,
    /// User-supplied URL (LAN or cloud).
    UserUrl,
}

#[derive(Debug, Clone)]
pub enum MachineInput {
    SelectNeedsDownload,
    SelectExistingOrRemote,
    DownloadStarted,
    DownloadVerified,
    DownloadFailed {
        code: ErrorCode,
        detail: String,
    },
    HealthReady,
    LoadFailed {
        code: ErrorCode,
        detail: String,
    },
    IdleTimeout,
    Unload,
    HotkeyOrPrewarm,
    HealthCheckFailed,
    RequestFailed {
        code: ErrorCode,
        detail: String,
    },
    BackoffElapsed,
    RetryNow,
    ConsiderFallback,
    UserChoseLocal {
        remember: bool,
    },
    UserChoseRetryLater {
        remember: bool,
    },
    PrimaryRecovered,
    UserSwitchModel,
    ClearConfig,
    ModelMissing {
        searched: usize,
    },
    SidecarCrashed {
        now_ms: u64,
    },
    /// An active probe or transcribe against a user-supplied URL failed.
    /// Unlike a background health tick, this enters `unavailable` immediately
    /// so the UI can ask before any local fallback.
    RemoteUnreachable {
        code: ErrorCode,
        detail: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionFx {
    pub state: BackendState,
    pub error: Option<ErrorCode>,
    pub retry_in_ms: Option<u64>,
    pub fallback_active: bool,
    pub restart_sidecar: bool,
}

#[derive(Debug, Clone)]
pub struct Machine {
    pub state: BackendState,
    pub consecutive_failures: u32,
    pub backoff_attempt: u32,
    pub origin: ServiceOrigin,
    pub fallback_policy: FallbackPolicy,
    pub local_whisper_available: bool,
    pub idle_unload_enabled: bool,
    pub crashes: Vec<u64>,
    pub last_error: Option<ErrorCode>,
    pub error_detail: String,
    pub retry_in_ms: Option<u64>,
    pub fallback_active: bool,
    pub restart_sidecar: bool,
    pub jitter: f64,
    pub searched_paths: usize,
}

impl Machine {
    pub fn new(origin: ServiceOrigin) -> Self {
        Self {
            state: BackendState::Unconfigured,
            consecutive_failures: 0,
            backoff_attempt: 0,
            origin,
            fallback_policy: FallbackPolicy::Ask,
            local_whisper_available: true,
            idle_unload_enabled: false,
            crashes: Vec::new(),
            last_error: None,
            error_detail: String::new(),
            retry_in_ms: None,
            fallback_active: false,
            restart_sidecar: false,
            jitter: 0.0,
            searched_paths: 0,
        }
    }

    pub fn transition(&mut self, input: MachineInput) -> TransitionFx {
        self.restart_sidecar = false;
        match (self.state, input) {
            (BackendState::Unconfigured, MachineInput::SelectNeedsDownload) => {
                self.state = BackendState::Downloading;
                self.clear_error();
            }
            (BackendState::Unconfigured, MachineInput::SelectExistingOrRemote) => {
                self.state = BackendState::Loading;
                self.clear_error();
            }
            (BackendState::Downloading, MachineInput::DownloadVerified) => {
                self.state = BackendState::Loading;
                self.clear_error();
            }
            (BackendState::Loading, MachineInput::HealthReady) => self.enter_ready(),
            (BackendState::Loading, MachineInput::LoadFailed { code, detail }) => {
                self.enter_unavailable(code, detail)
            }
            (BackendState::Ready, MachineInput::IdleTimeout) if self.idle_unload_enabled => {
                self.state = BackendState::IdleUnloaded;
                self.retry_in_ms = None;
            }
            (BackendState::Ready, MachineInput::Unload) => {
                self.state = BackendState::IdleUnloaded;
                self.retry_in_ms = None;
            }
            (BackendState::IdleUnloaded, MachineInput::HotkeyOrPrewarm) => {
                self.state = BackendState::Loading;
            }
            (BackendState::Ready, MachineInput::HealthCheckFailed) => {
                self.note_ready_failure(ErrorCode::Connect, String::new());
            }
            (BackendState::Ready, MachineInput::RequestFailed { code, detail })
            | (BackendState::DegradedLocal, MachineInput::RequestFailed { code, detail }) => {
                self.note_ready_failure(code, detail);
            }
            (BackendState::Loading, MachineInput::RequestFailed { .. })
            | (BackendState::Loading, MachineInput::HealthCheckFailed) => {
                self.enter_unavailable(ErrorCode::LoadTimeout, String::new());
            }
            (BackendState::Unavailable, MachineInput::BackoffElapsed)
            | (BackendState::Unavailable, MachineInput::RetryNow) => self.begin_retry(),
            (BackendState::AwaitingFallbackConfirm, MachineInput::RetryNow)
            | (BackendState::DegradedLocal, MachineInput::RetryNow) => self.begin_retry(),
            (BackendState::Unavailable, MachineInput::ConsiderFallback) => self.consider_fallback(),
            (BackendState::AwaitingFallbackConfirm, MachineInput::UserChoseLocal { remember }) => {
                if remember {
                    self.fallback_policy = FallbackPolicy::Always;
                }
                self.state = BackendState::DegradedLocal;
                self.fallback_active = true;
            }
            (
                BackendState::AwaitingFallbackConfirm,
                MachineInput::UserChoseRetryLater { remember },
            ) => {
                if remember {
                    self.fallback_policy = FallbackPolicy::Never;
                }
                self.state = BackendState::Unavailable;
                self.fallback_active = false;
            }
            (BackendState::AwaitingFallbackConfirm, MachineInput::PrimaryRecovered)
            | (BackendState::DegradedLocal, MachineInput::PrimaryRecovered) => self.enter_ready(),
            (_, MachineInput::UserSwitchModel) => {
                self.state = BackendState::Loading;
                self.consecutive_failures = 0;
                self.fallback_active = false;
                self.retry_in_ms = None;
                self.clear_error();
            }
            (_, MachineInput::ClearConfig) => {
                self.reset_unconfigured();
                self.last_error = Some(ErrorCode::NotConfigured);
            }
            (_, MachineInput::ModelMissing { searched }) => {
                self.reset_unconfigured();
                self.searched_paths = searched;
                self.last_error = Some(ErrorCode::ModelNotFound);
                self.error_detail = searched.to_string();
            }
            (_, MachineInput::DownloadFailed { code, detail }) => {
                self.enter_unavailable(code, detail);
            }
            (BackendState::AwaitingFallbackConfirm, MachineInput::DownloadStarted) => {}
            (_, MachineInput::DownloadStarted) => {
                self.state = BackendState::Downloading;
                self.fallback_active = false;
                self.clear_error();
            }
            (_, MachineInput::SidecarCrashed { now_ms }) => self.on_crash(now_ms),
            (_, MachineInput::RemoteUnreachable { code, detail }) => {
                self.enter_unavailable(code, detail);
            }
            (_, MachineInput::LoadFailed { code, detail }) => self.enter_unavailable(code, detail),
            (_, MachineInput::RequestFailed { code, detail }) => {
                self.enter_unavailable(code, detail)
            }
            (_, MachineInput::HealthCheckFailed) => {
                self.enter_unavailable(ErrorCode::Connect, String::new());
            }
            _ => {}
        }
        self.fx()
    }

    /// A finished transcribe or a verified local model file. Funnels through
    /// `loading → ready` when the machine was not already ready, so the
    /// documented edge still runs.
    pub fn observe_success(&mut self) {
        if self.state == BackendState::Ready {
            self.enter_ready();
            return;
        }
        if self.state != BackendState::Loading {
            self.state = BackendState::Loading;
        }
        let _ = self.transition(MachineInput::HealthReady);
    }

    fn note_ready_failure(&mut self, code: ErrorCode, detail: String) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= 2 {
            self.enter_unavailable(code, detail);
        }
    }

    fn begin_retry(&mut self) {
        self.consecutive_failures = 0;
        self.crashes.clear();
        self.retry_in_ms = None;
        self.fallback_active = false;
        self.restart_sidecar = true;
        self.clear_error();
        self.state = BackendState::Loading;
    }

    fn consider_fallback(&mut self) {
        if !matches!(self.origin, ServiceOrigin::UserUrl | ServiceOrigin::Sidecar) {
            return;
        }
        if !self.local_whisper_available {
            if self.last_error != Some(ErrorCode::SidecarCrashLoop) {
                self.last_error = Some(ErrorCode::FallbackUnavailable);
                self.error_detail.clear();
            }
            return;
        }
        match self.fallback_policy {
            FallbackPolicy::Ask => {
                self.state = BackendState::AwaitingFallbackConfirm;
                self.fallback_active = false;
            }
            FallbackPolicy::Always => {
                self.state = BackendState::DegradedLocal;
                self.fallback_active = true;
            }
            FallbackPolicy::Never => {}
        }
    }

    fn on_crash(&mut self, now_ms: u64) {
        self.crashes
            .retain(|t| now_ms.saturating_sub(*t) <= CRASH_WINDOW_MS);
        self.crashes.push(now_ms);
        if self.crashes.len() >= CRASH_LOOP_LIMIT {
            self.state = BackendState::Unavailable;
            self.last_error = Some(ErrorCode::SidecarCrashLoop);
            self.error_detail.clear();
            self.retry_in_ms = None;
            self.fallback_active = false;
            self.restart_sidecar = false;
            return;
        }
        self.state = BackendState::Loading;
        self.restart_sidecar = true;
        self.retry_in_ms = Some(0);
        self.clear_error();
    }

    fn enter_unavailable(&mut self, code: ErrorCode, detail: String) {
        self.state = BackendState::Unavailable;
        self.last_error = Some(code);
        self.error_detail = detail;
        self.fallback_active = false;
        self.restart_sidecar = false;
        if code == ErrorCode::SidecarCrashLoop {
            self.retry_in_ms = None;
            return;
        }
        self.retry_in_ms = Some(backoff_delay_ms(self.backoff_attempt, self.jitter));
        self.backoff_attempt = self.backoff_attempt.saturating_add(1);
    }

    pub fn enter_ready(&mut self) {
        self.state = BackendState::Ready;
        self.consecutive_failures = 0;
        self.backoff_attempt = 0;
        self.retry_in_ms = None;
        self.fallback_active = false;
        self.restart_sidecar = false;
        self.crashes.clear();
        self.clear_error();
    }

    pub fn reset_unconfigured(&mut self) {
        self.state = BackendState::Unconfigured;
        self.consecutive_failures = 0;
        self.backoff_attempt = 0;
        self.retry_in_ms = None;
        self.fallback_active = false;
        self.restart_sidecar = false;
        self.crashes.clear();
        self.searched_paths = 0;
        self.clear_error();
    }

    fn clear_error(&mut self) {
        self.last_error = None;
        self.error_detail.clear();
    }

    fn fx(&self) -> TransitionFx {
        TransitionFx {
            state: self.state,
            error: self.last_error,
            retry_in_ms: self.retry_in_ms,
            fallback_active: self.fallback_active,
            restart_sidecar: self.restart_sidecar,
        }
    }
}

/// Base delays: 1s, 2s, 4s, 8s, 16s, then 30s. `attempt` 0 is the first retry.
pub fn backoff_base_ms(attempt: u32) -> u64 {
    const TABLE: [u64; 6] = [1_000, 2_000, 4_000, 8_000, 16_000, 30_000];
    TABLE.get(attempt as usize).copied().unwrap_or(30_000)
}

/// `jitter` is clamped to ±20%.
pub fn backoff_delay_ms(attempt: u32, jitter: f64) -> u64 {
    let fraction = jitter.clamp(-0.2, 0.2);
    let ms = backoff_base_ms(attempt) as f64 * (1.0 + fraction);
    ms.round().max(0.0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(code: ErrorCode) -> MachineInput {
        MachineInput::RequestFailed {
            code,
            detail: "x".into(),
        }
    }

    fn drive(start: BackendState, input: MachineInput) -> Machine {
        let mut machine = Machine::new(ServiceOrigin::InProc);
        machine.state = start;
        machine.transition(input);
        machine
    }

    #[test]
    fn documented_edges() {
        let cases: &[(BackendState, MachineInput, BackendState)] = &[
            (
                BackendState::Unconfigured,
                MachineInput::SelectNeedsDownload,
                BackendState::Downloading,
            ),
            (
                BackendState::Unconfigured,
                MachineInput::SelectExistingOrRemote,
                BackendState::Loading,
            ),
            (
                BackendState::Downloading,
                MachineInput::DownloadVerified,
                BackendState::Loading,
            ),
            (
                BackendState::Downloading,
                MachineInput::DownloadFailed {
                    code: ErrorCode::DownloadNetwork,
                    detail: "reset".into(),
                },
                BackendState::Unavailable,
            ),
            (
                BackendState::Loading,
                MachineInput::HealthReady,
                BackendState::Ready,
            ),
            (
                BackendState::Loading,
                MachineInput::LoadFailed {
                    code: ErrorCode::LoadTimeout,
                    detail: String::new(),
                },
                BackendState::Unavailable,
            ),
            (
                BackendState::IdleUnloaded,
                MachineInput::HotkeyOrPrewarm,
                BackendState::Loading,
            ),
            (
                BackendState::Unavailable,
                MachineInput::BackoffElapsed,
                BackendState::Loading,
            ),
            (
                BackendState::Ready,
                MachineInput::UserSwitchModel,
                BackendState::Loading,
            ),
            (
                BackendState::Unavailable,
                MachineInput::ClearConfig,
                BackendState::Unconfigured,
            ),
            (
                BackendState::Ready,
                MachineInput::Unload,
                BackendState::IdleUnloaded,
            ),
            (
                BackendState::Unconfigured,
                MachineInput::DownloadStarted,
                BackendState::Downloading,
            ),
        ];
        for (start, input, end) in cases {
            let machine = drive(*start, input.clone());
            assert_eq!(machine.state, *end, "{start:?} + {input:?}");
        }
    }

    #[test]
    fn illegal_edges_do_not_move() {
        let machine = drive(BackendState::Ready, MachineInput::DownloadVerified);
        assert_eq!(machine.state, BackendState::Ready);
        let machine = drive(BackendState::Downloading, MachineInput::HealthReady);
        assert_eq!(machine.state, BackendState::Downloading);
        let machine = drive(BackendState::Ready, MachineInput::PrimaryRecovered);
        assert_eq!(machine.state, BackendState::Ready);
        let machine = drive(
            BackendState::Ready,
            MachineInput::UserChoseLocal { remember: true },
        );
        assert_eq!(machine.state, BackendState::Ready);
        assert_eq!(machine.fallback_policy, FallbackPolicy::Ask);
    }

    #[test]
    fn idle_timeout_respects_the_switch() {
        let mut off = Machine::new(ServiceOrigin::InProc);
        off.state = BackendState::Ready;
        off.transition(MachineInput::IdleTimeout);
        assert_eq!(off.state, BackendState::Ready);

        let mut on = Machine::new(ServiceOrigin::InProc);
        on.state = BackendState::Ready;
        on.idle_unload_enabled = true;
        on.transition(MachineInput::IdleTimeout);
        assert_eq!(on.state, BackendState::IdleUnloaded);
    }

    #[test]
    fn two_failures_required_before_unavailable() {
        let mut machine = Machine::new(ServiceOrigin::InProc);
        machine.state = BackendState::Ready;
        machine.transition(MachineInput::HealthCheckFailed);
        assert_eq!(machine.state, BackendState::Ready);
        assert_eq!(machine.consecutive_failures, 1);
        assert!(machine.last_error.is_none());
        machine.transition(MachineInput::HealthCheckFailed);
        assert_eq!(machine.state, BackendState::Unavailable);
        assert_eq!(machine.last_error, Some(ErrorCode::Connect));

        let mut requests = Machine::new(ServiceOrigin::InProc);
        requests.state = BackendState::Ready;
        requests.transition(req(ErrorCode::Timeout));
        assert_eq!(requests.state, BackendState::Ready);
        requests.transition(req(ErrorCode::Timeout));
        assert_eq!(requests.state, BackendState::Unavailable);
        assert_eq!(requests.last_error, Some(ErrorCode::Timeout));
        assert_eq!(requests.retry_in_ms, Some(1_000));
    }

    #[test]
    fn loading_request_failure_is_immediate() {
        let machine = drive(BackendState::Loading, req(ErrorCode::Timeout));
        assert_eq!(machine.state, BackendState::Unavailable);
        assert_eq!(machine.last_error, Some(ErrorCode::LoadTimeout));
    }

    #[test]
    fn backoff_schedule_jitter_and_ready_reset() {
        assert_eq!(
            (0..7).map(backoff_base_ms).collect::<Vec<_>>(),
            vec![1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000]
        );
        assert_eq!(backoff_delay_ms(0, 0.2), 1_200);
        assert_eq!(backoff_delay_ms(0, -0.2), 800);
        assert_eq!(backoff_delay_ms(0, 0.9), 1_200);
        assert_eq!(backoff_delay_ms(1, -0.9), 1_600);

        let mut machine = Machine::new(ServiceOrigin::InProc);
        machine.jitter = 0.0;
        let mut expected = [1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000];
        for delay in &mut expected {
            machine.state = BackendState::Loading;
            machine.transition(MachineInput::LoadFailed {
                code: ErrorCode::LoadTimeout,
                detail: String::new(),
            });
            assert_eq!(machine.retry_in_ms, Some(*delay));
            machine.transition(MachineInput::BackoffElapsed);
            assert_eq!(machine.state, BackendState::Loading);
        }

        machine.transition(MachineInput::HealthReady);
        assert_eq!(machine.state, BackendState::Ready);
        assert_eq!(machine.backoff_attempt, 0);
        machine.transition(req(ErrorCode::Timeout));
        machine.transition(req(ErrorCode::Timeout));
        assert_eq!(machine.retry_in_ms, Some(1_000));
    }

    #[test]
    fn fallback_requires_user_url_or_sidecar_and_a_policy() {
        let mut local = Machine::new(ServiceOrigin::InProc);
        local.state = BackendState::Unavailable;
        local.transition(MachineInput::ConsiderFallback);
        assert_eq!(local.state, BackendState::Unavailable);

        let mut ask = Machine::new(ServiceOrigin::UserUrl);
        ask.state = BackendState::Unavailable;
        ask.last_error = Some(ErrorCode::Connect);
        ask.transition(MachineInput::ConsiderFallback);
        assert_eq!(ask.state, BackendState::AwaitingFallbackConfirm);
        assert!(!ask.fallback_active);

        ask.transition(MachineInput::UserChoseLocal { remember: true });
        assert_eq!(ask.state, BackendState::DegradedLocal);
        assert!(ask.fallback_active);
        assert_eq!(ask.fallback_policy, FallbackPolicy::Always);
        ask.transition(MachineInput::PrimaryRecovered);
        assert_eq!(ask.state, BackendState::Ready);
        assert!(!ask.fallback_active);

        let mut always = Machine::new(ServiceOrigin::Sidecar);
        always.fallback_policy = FallbackPolicy::Always;
        always.state = BackendState::Unavailable;
        always.transition(MachineInput::ConsiderFallback);
        assert_eq!(always.state, BackendState::DegradedLocal);
        assert!(always.fallback_active);

        let mut never = Machine::new(ServiceOrigin::UserUrl);
        never.fallback_policy = FallbackPolicy::Never;
        never.state = BackendState::Unavailable;
        never.transition(MachineInput::ConsiderFallback);
        assert_eq!(never.state, BackendState::Unavailable);
        never.transition(MachineInput::UserChoseRetryLater { remember: false });
        assert_eq!(never.state, BackendState::Unavailable);

        let mut waiting = Machine::new(ServiceOrigin::UserUrl);
        waiting.state = BackendState::AwaitingFallbackConfirm;
        waiting.transition(MachineInput::UserChoseRetryLater { remember: true });
        assert_eq!(waiting.state, BackendState::Unavailable);
        assert_eq!(waiting.fallback_policy, FallbackPolicy::Never);

        let mut no_local = Machine::new(ServiceOrigin::UserUrl);
        no_local.local_whisper_available = false;
        no_local.state = BackendState::Unavailable;
        no_local.last_error = Some(ErrorCode::Connect);
        no_local.transition(MachineInput::ConsiderFallback);
        assert_eq!(no_local.state, BackendState::Unavailable);
        assert_eq!(no_local.last_error, Some(ErrorCode::FallbackUnavailable));
    }

    #[test]
    fn sidecar_crash_restarts_immediately_then_stops_after_three() {
        let mut machine = Machine::new(ServiceOrigin::Sidecar);
        machine.state = BackendState::Ready;
        let t0 = 1_000_000_u64;
        let first = machine.transition(MachineInput::SidecarCrashed { now_ms: t0 });
        assert!(first.restart_sidecar);
        assert_eq!(first.retry_in_ms, Some(0));
        assert_eq!(machine.state, BackendState::Loading);

        let second = machine.transition(MachineInput::SidecarCrashed { now_ms: t0 + 1_000 });
        assert!(second.restart_sidecar);
        assert_eq!(machine.crashes.len(), 2);

        let third = machine.transition(MachineInput::SidecarCrashed { now_ms: t0 + 2_000 });
        assert!(!third.restart_sidecar);
        assert_eq!(machine.state, BackendState::Unavailable);
        assert_eq!(machine.last_error, Some(ErrorCode::SidecarCrashLoop));
        assert_eq!(machine.retry_in_ms, None);

        let mut later = Machine::new(ServiceOrigin::Sidecar);
        later.state = BackendState::Ready;
        later.transition(MachineInput::SidecarCrashed { now_ms: t0 });
        later.transition(MachineInput::SidecarCrashed { now_ms: t0 + 1 });
        let after = later.transition(MachineInput::SidecarCrashed {
            now_ms: t0 + CRASH_WINDOW_MS + 2,
        });
        assert!(after.restart_sidecar);
        assert_eq!(later.crashes.len(), 1);
        assert_eq!(later.state, BackendState::Loading);
    }

    #[test]
    fn success_observation_reaches_ready_and_clears_backoff() {
        let mut machine = Machine::new(ServiceOrigin::InProc);
        machine.backoff_attempt = 4;
        machine.consecutive_failures = 3;
        machine.observe_success();
        assert_eq!(machine.state, BackendState::Ready);
        assert_eq!(machine.backoff_attempt, 0);
        assert_eq!(machine.consecutive_failures, 0);
        assert!(machine.last_error.is_none());
    }
}
