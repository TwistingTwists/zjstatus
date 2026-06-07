/// Sampling cadences (in milliseconds).
pub const CADENCE_CPU_MS: u64 = 2_500;
pub const CADENCE_MEM_MS: u64 = 4_000;
pub const CADENCE_NET_MS: u64 = 1_500;
pub const CADENCE_DISK_MS: u64 = 90_000;
pub const CADENCE_BATTERY_MS: u64 = 30_000;

/// Main tick interval of the scheduler loop.
pub const TICK_MS: u64 = 300;

/// How long a sampler can be overdue before we log a warning.
#[allow(dead_code)]
pub const SAMPLER_WARN_OVERDUE_MS: u64 = 5_000;

use std::time::{Duration, Instant};

/// A scheduled sampler entry, tracking when it is next due.
pub struct Scheduled {
    #[allow(dead_code)]
    pub name: &'static str,
    pub cadence: Duration,
    pub next_due: Instant,
}

impl Scheduled {
    pub fn new(name: &'static str, cadence_ms: u64) -> Self {
        Self {
            name,
            cadence: Duration::from_millis(cadence_ms),
            // Run immediately on first tick.
            next_due: Instant::now(),
        }
    }

    pub fn is_due(&self) -> bool {
        Instant::now() >= self.next_due
    }

    pub fn reschedule(&mut self) {
        self.next_due = Instant::now() + self.cadence;
    }
}
