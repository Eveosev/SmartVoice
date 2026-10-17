//! Health cache (default TTL 5s) and the 4 Hz progress throttle.

use std::time::{Duration, Instant};

use crate::types::BackendStatus;

pub const HEALTH_TTL: Duration = Duration::from_secs(5);
/// 4 events per second → 250 ms between progress emissions.
pub const STATUS_PROGRESS_MIN_GAP: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheRead {
    Fresh,
    Stale,
    Miss,
}

#[derive(Debug, Clone)]
pub struct HealthCache {
    ttl: Duration,
    stored: Option<(BackendStatus, Instant)>,
}

impl HealthCache {
    pub fn new(ttl: Duration) -> Self {
        Self { ttl, stored: None }
    }

    pub fn put(&mut self, status: BackendStatus, at: Instant) {
        self.stored = Some((status, at));
    }

    pub fn get(&self, now: Instant) -> (CacheRead, Option<&BackendStatus>) {
        match &self.stored {
            None => (CacheRead::Miss, None),
            Some((status, at)) => {
                let fresh = now.saturating_duration_since(*at) < self.ttl;
                if fresh {
                    (CacheRead::Fresh, Some(status))
                } else {
                    (CacheRead::Stale, Some(status))
                }
            }
        }
    }
}

impl Default for HealthCache {
    fn default() -> Self {
        Self::new(HEALTH_TTL)
    }
}

#[derive(Debug, Clone)]
pub struct ProgressThrottle {
    min_gap: Duration,
    last: Option<Instant>,
}

impl ProgressThrottle {
    pub fn new(min_gap: Duration) -> Self {
        Self {
            min_gap,
            last: None,
        }
    }

    /// `true` when this progress tick should be emitted.
    pub fn allow(&mut self, now: Instant) -> bool {
        if let Some(prev) = self.last {
            match now.checked_duration_since(prev) {
                Some(elapsed) if elapsed >= self.min_gap => {}
                _ => return false,
            }
        }
        self.last = Some(now);
        true
    }
}

impl Default for ProgressThrottle {
    fn default() -> Self {
        Self::new(STATUS_PROGRESS_MIN_GAP)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BackendKind, BackendState, Role};
    use chrono::Utc;

    fn status(seq: u64) -> BackendStatus {
        BackendStatus {
            role: Role::Asr,
            backend_id: "whisper_inproc:whisper-base".into(),
            kind: BackendKind::WhisperInproc,
            state: BackendState::Downloading,
            model: Some("whisper-base".into()),
            progress: Some(0.1),
            eta_ms: None,
            eta_is_estimate: false,
            error: None,
            retry_in_ms: None,
            fallback_active: false,
            updated_at: Utc::now(),
            seq,
        }
    }

    #[test]
    fn cache_is_fresh_inside_ttl_and_stale_after() {
        let now = Instant::now();
        let mut cache = HealthCache::new(Duration::from_secs(5));
        assert_eq!(cache.get(now).0, CacheRead::Miss);
        cache.put(status(1), now);
        assert_eq!(cache.get(now + Duration::from_secs(4)).0, CacheRead::Fresh);
        assert_eq!(cache.get(now + Duration::from_secs(5)).0, CacheRead::Stale);
        assert_eq!(cache.get(now + Duration::from_secs(5)).1.unwrap().seq, 1);
    }

    #[test]
    fn progress_throttle_stays_at_four_hertz() {
        let start = Instant::now();
        let mut throttle = ProgressThrottle::default();
        let mut emits = 0;
        for i in 0..20 {
            if throttle.allow(start + Duration::from_millis(i * 50)) {
                emits += 1;
            }
        }
        assert_eq!(emits, 4);
        assert!(STATUS_PROGRESS_MIN_GAP.as_millis() == 250);
    }
}
