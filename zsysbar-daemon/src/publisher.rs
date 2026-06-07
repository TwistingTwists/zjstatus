/// Zellij pipe publisher.
///
/// On each publish cadence (>= 1 s) we invoke:
///   `zellij pipe --name <pipe_name> -- <payload>`
///
/// The child process is waited-for/reaped synchronously so we NEVER accumulate
/// zombie children or open file descriptors. A new publish does not begin until
/// the previous child has been fully reaped.
///
/// When zellij is missing or the pipe call fails (no session), we apply
/// exponential backoff with jitter (via `crate::backoff::Backoff`), cap the
/// sleep at `max_backoff_ms`, and keep sampling metrics in the meantime.
use crate::backoff::Backoff;
use log::{debug, info, warn};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Configuration for the publisher.
pub struct PublisherConfig {
    /// Name passed to `zellij pipe --name`.
    pub pipe_name: String,
    /// Path/name of the zellij binary.
    pub zellij_bin: String,
    /// How often to attempt publishing (must be >= 1000ms).
    pub publish_interval_ms: u64,
    /// Base delay for backoff (ms).
    pub backoff_base_ms: u64,
    /// Maximum backoff cap (ms).
    pub backoff_max_ms: u64,
    /// Jitter added to backoff (ms).
    pub backoff_jitter_ms: u64,
}

impl Default for PublisherConfig {
    fn default() -> Self {
        Self {
            pipe_name: "pipe_sysbar".to_string(),
            zellij_bin: "zellij".to_string(),
            publish_interval_ms: 2_000,
            backoff_base_ms: 1_000,
            backoff_max_ms: 60_000,
            backoff_jitter_ms: 500,
        }
    }
}

/// The publisher state. Owns the backoff tracker and timing.
pub struct Publisher {
    cfg: PublisherConfig,
    backoff: Backoff,
    last_publish: Option<Instant>,
    last_backoff_end: Option<Instant>,
}

impl Publisher {
    pub fn new(cfg: PublisherConfig) -> Self {
        let backoff = Backoff::new(cfg.backoff_base_ms, cfg.backoff_max_ms, cfg.backoff_jitter_ms);
        Self {
            cfg,
            backoff,
            last_publish: None,
            last_backoff_end: None,
        }
    }

    /// Called from the scheduler loop on each tick. Decides whether to publish
    /// now (respecting cadence and backoff) and, if so, does the full
    /// spawn-and-reap synchronously.
    ///
    /// Returns `true` if a publish was attempted (success or fail).
    pub fn maybe_publish(&mut self, formatted: &str) -> bool {
        // --- cadence check ---
        let interval = Duration::from_millis(self.cfg.publish_interval_ms.max(1_000));
        if let Some(last) = self.last_publish {
            if last.elapsed() < interval {
                return false;
            }
        }

        // --- backoff check ---
        if let Some(backoff_end) = self.last_backoff_end {
            if Instant::now() < backoff_end {
                debug!(
                    "publisher: in backoff, waiting until {:?}",
                    backoff_end
                );
                return false;
            }
        }

        self.last_publish = Some(Instant::now());
        let success = self.run_zellij_pipe(formatted);

        if success {
            self.backoff.record_success();
            self.last_backoff_end = None;
        } else {
            self.backoff.record_failure();
            let delay = self.backoff.current_delay();
            warn!(
                "publisher: zellij pipe failed (failure #{} — backing off {:?})",
                self.backoff.failures(),
                delay
            );
            self.last_backoff_end = Some(Instant::now() + delay);
        }

        true
    }

    /// Spawn `zellij pipe --name <pipe_name> -- <formatted>`, wait for it, and
    /// return whether it exited successfully.
    ///
    /// The child is waited-for synchronously so we NEVER leak zombie processes
    /// or open file descriptors.
    fn run_zellij_pipe(&self, payload: &str) -> bool {
        debug!(
            "publisher: running `{} pipe --name {} -- ...`",
            self.cfg.zellij_bin, self.cfg.pipe_name
        );

        let result = Command::new(&self.cfg.zellij_bin)
            .args(["pipe", "--name", &self.cfg.pipe_name, "--", payload])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();

        match result {
            Err(e) => {
                warn!(
                    "publisher: failed to spawn `{}`: {}",
                    self.cfg.zellij_bin, e
                );
                false
            }
            Ok(mut child) => {
                // ALWAYS reap the child — this is the contract.
                match child.wait() {
                    Ok(status) => {
                        if status.success() {
                            info!("publisher: pipe sent successfully");
                            true
                        } else {
                            warn!(
                                "publisher: zellij pipe exited with status: {}",
                                status
                            );
                            false
                        }
                    }
                    Err(e) => {
                        warn!("publisher: failed to wait for child: {}", e);
                        false
                    }
                }
            }
        }
    }

    /// Current backoff failures (for diagnostics / UDS status endpoint).
    pub fn backoff_failures(&self) -> u32 {
        self.backoff.failures()
    }
}

/// Shared publisher wrapped in Arc<Mutex<>> for the UDS status endpoint.
#[allow(dead_code)]
pub type SharedPublisher = Arc<Mutex<Publisher>>;
