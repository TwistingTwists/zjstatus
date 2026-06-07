/// Shell-free macOS metric collectors.
///
/// All sampling goes through `sysinfo` or `starship-battery`.
/// Zero `std::process::Command` calls for metric gathering.
use crate::metrics::Metrics;
use log::{debug, warn};
use std::time::{Duration, Instant};
use sysinfo::{
    CpuRefreshKind, Disks, MemoryRefreshKind, Networks, RefreshKind, System,
};

/// Holds all long-lived sysinfo handles so we avoid re-init overhead.
pub struct SysinfoHandles {
    pub sys: System,
    pub networks: Networks,
    pub disks: Disks,
    /// Previous network counters for rate calculation.
    pub prev_rx: u64,
    pub prev_tx: u64,
    pub prev_net_time: Instant,
}

impl SysinfoHandles {
    pub fn new() -> Self {
        let sys = System::new_with_specifics(
            RefreshKind::nothing()
                .with_cpu(CpuRefreshKind::everything())
                .with_memory(MemoryRefreshKind::everything()),
        );
        let networks = Networks::new_with_refreshed_list();
        let disks = Disks::new_with_refreshed_list();

        // Initialise previous counters from the first reading.
        let (prev_rx, prev_tx) = sum_net_bytes(&networks);

        Self {
            sys,
            networks,
            disks,
            prev_rx,
            prev_tx,
            prev_net_time: Instant::now(),
        }
    }
}

// ---------------------------------------------------------------------------
// CPU
// ---------------------------------------------------------------------------

pub fn sample_cpu(handles: &mut SysinfoHandles, metrics: &mut Metrics) {
    handles
        .sys
        .refresh_cpu_specifics(CpuRefreshKind::everything());
    let cpus = handles.sys.cpus();
    if cpus.is_empty() {
        warn!("sysinfo: no CPUs found");
        return;
    }
    let avg = cpus.iter().map(|c| c.cpu_usage()).sum::<f32>() / cpus.len() as f32;
    debug!("CPU sample: {:.1}%", avg);
    metrics.cpu_percent = Some(avg);
}

// ---------------------------------------------------------------------------
// Memory
// ---------------------------------------------------------------------------

pub fn sample_memory(handles: &mut SysinfoHandles, metrics: &mut Metrics) {
    handles
        .sys
        .refresh_memory_specifics(MemoryRefreshKind::everything());
    let used = handles.sys.used_memory();
    let total = handles.sys.total_memory();
    debug!("MEM sample: {} / {} bytes", used, total);
    metrics.mem_used_bytes = Some(used);
    metrics.mem_total_bytes = Some(total);
}

// ---------------------------------------------------------------------------
// Network
// ---------------------------------------------------------------------------

fn sum_net_bytes(networks: &Networks) -> (u64, u64) {
    let mut rx: u64 = 0;
    let mut tx: u64 = 0;
    for (_iface, data) in networks.iter() {
        rx = rx.saturating_add(data.total_received());
        tx = tx.saturating_add(data.total_transmitted());
    }
    (rx, tx)
}

/// Compute network byte-rate deltas and update metrics.
///
/// This is a pure delta calculation: (current − previous) / elapsed_secs.
/// Tested in unit tests via `compute_net_rate`.
pub fn sample_network(handles: &mut SysinfoHandles, metrics: &mut Metrics) {
    handles.networks.refresh(true);
    let (cur_rx, cur_tx) = sum_net_bytes(&handles.networks);
    let elapsed = handles.prev_net_time.elapsed();

    let (rx_bps, tx_bps) = compute_net_rate(
        handles.prev_rx,
        handles.prev_tx,
        cur_rx,
        cur_tx,
        elapsed,
    );

    handles.prev_rx = cur_rx;
    handles.prev_tx = cur_tx;
    handles.prev_net_time = Instant::now();

    debug!("NET sample: rx={:.0} tx={:.0} bps", rx_bps, tx_bps);
    metrics.net_rx_bps = Some(rx_bps);
    metrics.net_tx_bps = Some(tx_bps);
}

/// Pure rate calculation — exposed for unit tests.
pub fn compute_net_rate(
    prev_rx: u64,
    prev_tx: u64,
    cur_rx: u64,
    cur_tx: u64,
    elapsed: Duration,
) -> (f64, f64) {
    let secs = elapsed.as_secs_f64().max(1e-6); // avoid divide-by-zero
    let rx_bps = cur_rx.saturating_sub(prev_rx) as f64 / secs;
    let tx_bps = cur_tx.saturating_sub(prev_tx) as f64 / secs;
    (rx_bps, tx_bps)
}

// ---------------------------------------------------------------------------
// Disk (root filesystem)
// ---------------------------------------------------------------------------

pub fn sample_disk(handles: &mut SysinfoHandles, metrics: &mut Metrics) {
    handles.disks.refresh(true);
    // Find the disk that mounts at "/".
    let root = handles.disks.iter().find(|d| d.mount_point().to_str() == Some("/"));
    match root {
        Some(d) => {
            let total = d.total_space();
            let avail = d.available_space();
            let used = total.saturating_sub(avail);
            debug!("DISK sample: {} / {} bytes", used, total);
            metrics.disk_used_bytes = Some(used);
            metrics.disk_total_bytes = Some(total);
        }
        None => {
            warn!("sysinfo: root disk '/' not found");
        }
    }
}

// ---------------------------------------------------------------------------
// Battery (starship-battery)
// ---------------------------------------------------------------------------

pub fn sample_battery(metrics: &mut Metrics) {
    match starship_battery::Manager::new() {
        Ok(manager) => match manager.batteries() {
            Ok(mut batteries) => {
                if let Some(Ok(battery)) = batteries.next() {
                    use starship_battery::State;
                    let pct = battery.state_of_charge().value * 100.0;
                    let charging = matches!(battery.state(), State::Charging | State::Full);
                    debug!("BAT sample: {:.1}% charging={}", pct, charging);
                    metrics.battery_percent = Some(pct);
                    metrics.battery_charging = Some(charging);
                } else {
                    // No battery (desktop) — leave None; formatter will omit segment.
                    debug!("BAT: no battery device found (desktop?)");
                    metrics.battery_percent = None;
                    metrics.battery_charging = None;
                }
            }
            Err(e) => {
                warn!("battery: could not list batteries: {}", e);
            }
        },
        Err(e) => {
            warn!("battery: could not create manager: {}", e);
        }
    }
}

// ---------------------------------------------------------------------------
// Unit tests for the pure delta-math (no sysinfo calls)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn test_net_rate_basic() {
        // 1 MB received in 1 second → 1_000_000 B/s.
        let (rx, tx) = compute_net_rate(0, 0, 1_000_000, 0, Duration::from_secs(1));
        assert!((rx - 1_000_000.0).abs() < 0.01, "rx rate: {rx}");
        assert!(tx.abs() < 0.01, "tx rate: {tx}");
    }

    #[test]
    fn test_net_rate_half_second() {
        // 500 KB received in 0.5s → 1_000_000 B/s.
        let (rx, _tx) = compute_net_rate(0, 0, 500_000, 0, Duration::from_millis(500));
        assert!((rx - 1_000_000.0).abs() < 1.0, "rx rate: {rx}");
    }

    #[test]
    fn test_net_rate_counter_wrap_protection() {
        // If the current counter is somehow less than previous (reset / wrap),
        // saturating_sub gives 0 → rate is 0, not negative.
        let (rx, tx) = compute_net_rate(1_000_000, 500_000, 0, 0, Duration::from_secs(1));
        assert_eq!(rx, 0.0, "rx should be 0 on counter underflow");
        assert_eq!(tx, 0.0, "tx should be 0 on counter underflow");
    }

    #[test]
    fn test_net_rate_zero_elapsed_no_panic() {
        // elapsed ≈ 0 — should not divide by zero.
        let (rx, tx) = compute_net_rate(0, 0, 1_000, 1_000, Duration::ZERO);
        assert!(rx.is_finite(), "rx must be finite: {rx}");
        assert!(tx.is_finite(), "tx must be finite: {tx}");
    }

    #[test]
    fn test_net_rate_tx_and_rx_independent() {
        let (rx, tx) = compute_net_rate(0, 0, 2_000_000, 500_000, Duration::from_secs(2));
        assert!((rx - 1_000_000.0).abs() < 0.01, "rx: {rx}");
        assert!((tx - 250_000.0).abs() < 0.01, "tx: {tx}");
    }
}
