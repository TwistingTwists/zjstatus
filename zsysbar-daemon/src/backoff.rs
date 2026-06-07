/// Exponential backoff with jitter for the Zellij pipe publisher.
///
/// The publisher uses this when `zellij pipe` fails (no session, zellij
/// binary missing, etc.) to avoid hammering a broken channel.
use std::time::Duration;

pub struct Backoff {
    /// Base delay in milliseconds.
    base_ms: u64,
    /// Maximum delay cap in milliseconds.
    max_ms: u64,
    /// Current consecutive failure count.
    failures: u32,
    /// Jitter range in milliseconds (added randomly up to this value).
    jitter_ms: u64,
}

impl Backoff {
    pub fn new(base_ms: u64, max_ms: u64, jitter_ms: u64) -> Self {
        Self {
            base_ms,
            max_ms,
            failures: 0,
            jitter_ms,
        }
    }

    /// Record a publish success — reset failure counter.
    pub fn record_success(&mut self) {
        self.failures = 0;
    }

    /// Record a publish failure — increment failure counter.
    pub fn record_failure(&mut self) {
        self.failures = self.failures.saturating_add(1);
    }

    /// Whether the publisher is currently in backoff (any failures).
    #[allow(dead_code)]
    pub fn is_backing_off(&self) -> bool {
        self.failures > 0
    }

    /// Current delay to wait before the next publish attempt.
    ///
    /// Uses power-of-two growth: base * 2^failures, capped at max_ms,
    /// plus deterministic jitter derived from the failure count.
    pub fn current_delay(&self) -> Duration {
        if self.failures == 0 {
            return Duration::ZERO;
        }
        // 2^failures, capped at a shift that won't overflow u64.
        let shift = self.failures.min(62);
        let multiplier = 1u64.checked_shl(shift).unwrap_or(u64::MAX);
        let raw = self.base_ms.saturating_mul(multiplier);
        let capped = raw.min(self.max_ms);
        // Deterministic "jitter" — use (failures * prime) % jitter_ms so tests
        // are reproducible, while real runs get non-uniform spacing.
        let jitter = if self.jitter_ms > 0 {
            (self.failures as u64 * 7919) % self.jitter_ms
        } else {
            0
        };
        Duration::from_millis(capped + jitter)
    }

    /// Failure count (for tests / diagnostics).
    pub fn failures(&self) -> u32 {
        self.failures
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_initial_no_backoff() {
        let b = Backoff::new(1000, 60_000, 500);
        assert_eq!(b.current_delay(), Duration::ZERO);
        assert!(!b.is_backing_off());
    }

    #[test]
    fn test_first_failure_base_delay() {
        let mut b = Backoff::new(1000, 60_000, 0);
        b.record_failure();
        // 1 failure → base * 2^1 = 2000ms (no jitter)
        assert_eq!(b.current_delay(), Duration::from_millis(2000));
    }

    #[test]
    fn test_second_failure_doubles() {
        let mut b = Backoff::new(1000, 60_000, 0);
        b.record_failure();
        b.record_failure();
        // 2 failures → base * 2^2 = 4000ms
        assert_eq!(b.current_delay(), Duration::from_millis(4000));
    }

    #[test]
    fn test_cap_enforced() {
        let mut b = Backoff::new(1000, 30_000, 0);
        for _ in 0..20 {
            b.record_failure();
        }
        // Must be capped at max_ms (no jitter configured).
        assert_eq!(b.current_delay(), Duration::from_millis(30_000));
    }

    #[test]
    fn test_success_resets() {
        let mut b = Backoff::new(1000, 60_000, 0);
        b.record_failure();
        b.record_failure();
        b.record_failure();
        assert!(b.is_backing_off());
        b.record_success();
        assert!(!b.is_backing_off());
        assert_eq!(b.current_delay(), Duration::ZERO);
    }

    #[test]
    fn test_progressive_delays_increasing() {
        let mut b = Backoff::new(500, 60_000, 0);
        let mut prev = Duration::ZERO;
        for _ in 0..8 {
            b.record_failure();
            let d = b.current_delay();
            assert!(d >= prev, "delay should not decrease: {d:?} < {prev:?}");
            prev = d;
        }
    }

    #[test]
    fn test_jitter_stays_within_cap() {
        let mut b = Backoff::new(1000, 30_000, 2000);
        for _ in 0..20 {
            b.record_failure();
        }
        // Even with jitter, delay should not exceed max + jitter_ms.
        let delay = b.current_delay();
        assert!(
            delay <= Duration::from_millis(32_000),
            "delay too large: {delay:?}"
        );
    }
}
