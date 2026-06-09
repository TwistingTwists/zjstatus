/// Zellij pipe publisher.
///
/// On each publish cadence (>= 1 s) we discover the live (non-EXITED) zellij
/// sessions via `zellij list-sessions --no-formatting` and then invoke, once
/// per session:
///   `ZELLIJ_SESSION_NAME=<session> zellij pipe --name <pipe_name> -- <payload>`
///
/// The session MUST be targeted explicitly: when more than one session is
/// active and no target is given, `zellij pipe` prints "Please specify the
/// session name" and exits 0 WITHOUT delivering anything — a silent drop.
///
/// Children are spawned one at a time and reaped synchronously (with a bounded
/// wait — a pipe aimed at a session that died between discovery and publish
/// can block forever) so we NEVER accumulate zombie children or open file
/// descriptors.
///
/// When zellij is missing or no session is reachable, we apply exponential
/// backoff with jitter (via `crate::backoff::Backoff`), cap the sleep at
/// `max_backoff_ms`, and keep sampling metrics in the meantime.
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

/// Maximum time to wait for a single `zellij` child before killing it. A pipe
/// targeted at a session that disappeared between discovery and publish can
/// block indefinitely; the bounded wait keeps the publisher loop alive.
const CHILD_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const CHILD_WAIT_POLL: Duration = Duration::from_millis(50);

/// Wait for the child with a deadline. On timeout or poll error the child is
/// killed AND reaped, so no zombie/fd is ever leaked. Returns the exit status,
/// or None if the child had to be killed.
fn wait_with_timeout(child: &mut std::process::Child) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + CHILD_WAIT_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(CHILD_WAIT_POLL);
            }
            Err(e) => {
                warn!("publisher: failed to poll child: {e}");
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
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

    /// List the names of live (non-EXITED) zellij sessions.
    ///
    /// The ZELLIJ/ZELLIJ_SESSION_NAME env vars are stripped so the listing is
    /// not scoped to a session the daemon may have inherited from.
    fn discover_live_sessions(&self) -> Vec<String> {
        let result = Command::new(&self.cfg.zellij_bin)
            .args(["list-sessions", "--no-formatting"])
            .env_remove("ZELLIJ")
            .env_remove("ZELLIJ_SESSION_NAME")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();

        match result {
            Err(e) => {
                warn!(
                    "publisher: failed to run `{} list-sessions`: {}",
                    self.cfg.zellij_bin, e
                );
                Vec::new()
            }
            Ok(output) => {
                // "no sessions found" exits non-zero — same as no live sessions.
                if !output.status.success() {
                    return Vec::new();
                }
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .filter(|line| !line.contains("EXITED"))
                    .filter_map(|line| line.split_whitespace().next().map(str::to_owned))
                    .collect()
            }
        }
    }

    /// Pipe `payload` to every live session, one child at a time, each reaped
    /// synchronously with a bounded wait. Returns true if at least one session
    /// accepted the payload.
    fn run_zellij_pipe(&self, payload: &str) -> bool {
        let sessions = self.discover_live_sessions();
        if sessions.is_empty() {
            debug!("publisher: no live zellij sessions");
            return false;
        }

        let mut delivered = 0usize;
        for session in &sessions {
            let result = Command::new(&self.cfg.zellij_bin)
                .args(["pipe", "--name", &self.cfg.pipe_name, "--", payload])
                .env_remove("ZELLIJ")
                .env("ZELLIJ_SESSION_NAME", session)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();

            match result {
                Err(e) => {
                    warn!(
                        "publisher: failed to spawn `{}` for session {session}: {e}",
                        self.cfg.zellij_bin
                    );
                }
                Ok(mut child) => match wait_with_timeout(&mut child) {
                    Some(status) if status.success() => {
                        debug!("publisher: pipe sent to session {session}");
                        delivered += 1;
                    }
                    Some(status) => {
                        warn!("publisher: zellij pipe to session {session} exited with {status}");
                    }
                    None => {
                        warn!("publisher: zellij pipe to session {session} timed out; killed");
                    }
                },
            }
        }

        if delivered > 0 {
            info!(
                "publisher: pipe sent to {delivered}/{} session(s)",
                sessions.len()
            );
            true
        } else {
            false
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
