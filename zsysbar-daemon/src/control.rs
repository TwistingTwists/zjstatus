/// UDS control/status server.
///
/// Runs on its own thread (spawned from main). Handles one client at a time
/// (one-at-a-time is fine for a control plane — we just don't deadlock the
/// sampler loop).
///
/// Protocol: line-oriented, one command per line.
///   `ping`   → `pong\n`
///   `status` → JSON blob with last formatted string, heartbeat, per-metric ages
///
/// The listener thread holds no lock on the sampler state during I/O — it reads
/// a snapshot from shared state atomics/mutex and sends it.
use crate::metrics::SharedMetrics;
use chrono::{DateTime, Local};
use log::{debug, info, warn};
use serde::Serialize;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// Shared status exposed by the main loop to the control server.
#[derive(Debug, Clone)]
pub struct ControlState {
    /// Last formatted status string.
    pub last_formatted: String,
    /// Last heartbeat timestamp (when the main loop last completed a tick).
    pub heartbeat: SystemTime,
    /// Publish failures (backoff count).
    pub publish_failures: u32,
}

impl Default for ControlState {
    fn default() -> Self {
        Self {
            last_formatted: String::new(),
            heartbeat: SystemTime::now(),
            publish_failures: 0,
        }
    }
}

pub type SharedControlState = Arc<Mutex<ControlState>>;

pub fn new_shared_control_state() -> SharedControlState {
    Arc::new(Mutex::new(ControlState::default()))
}

#[derive(Serialize)]
struct StatusResponse<'a> {
    last_formatted: &'a str,
    heartbeat: String,
    heartbeat_age_secs: f64,
    publish_failures: u32,
    /// Per-metric latest values (informational).
    cpu_percent: Option<f32>,
    mem_used_gb: Option<f64>,
    mem_total_gb: Option<f64>,
    net_rx_bps: Option<f64>,
    net_tx_bps: Option<f64>,
    disk_used_pct: Option<f64>,
    battery_percent: Option<f32>,
    battery_charging: Option<bool>,
}

/// Spawn the control server on a background thread. Returns the join handle.
pub fn spawn_control_server(
    listener: UnixListener,
    control: SharedControlState,
    metrics: SharedMetrics,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        info!("control server: listening");
        // Set the listener to non-blocking so shutdown signals are not blocked
        // indefinitely — we just loop and check; a short timeout is cleaner.
        // For simplicity: use blocking with a short accept timeout via set_nonblocking
        // only for accept, then switch back for reads.
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    debug!("control server: client connected");
                    handle_client(stream, &control, &metrics);
                }
                Err(e) => {
                    // The listener may be closed when the daemon shuts down.
                    warn!("control server: accept error: {}", e);
                    break;
                }
            }
        }
        info!("control server: exiting");
    })
}

fn handle_client(
    stream: std::os::unix::net::UnixStream,
    control: &SharedControlState,
    metrics: &SharedMetrics,
) {
    // Clone so we can write while read is borrowing.
    let write_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(e) => {
            warn!("control: failed to clone stream: {}", e);
            return;
        }
    };
    let mut writer = std::io::BufWriter::new(write_stream);
    let reader = BufReader::new(stream);

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                debug!("control: read error: {}", e);
                break;
            }
        };

        let cmd = line.trim().to_lowercase();
        debug!("control: command: {:?}", cmd);

        let response = match cmd.as_str() {
            "ping" => "pong\n".to_string(),
            "status" => build_status_response(control, metrics),
            "" => continue,
            other => format!("error: unknown command {:?}\n", other),
        };

        if writer.write_all(response.as_bytes()).is_err() {
            break;
        }
        let _ = writer.flush();
    }
}

fn build_status_response(control: &SharedControlState, metrics: &SharedMetrics) -> String {
    let ctrl = control.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let m = metrics.lock().unwrap_or_else(|e| e.into_inner()).clone();

    let heartbeat_age = ctrl
        .heartbeat
        .elapsed()
        .unwrap_or_default()
        .as_secs_f64();

    let heartbeat_str: DateTime<Local> = ctrl.heartbeat.into();
    let heartbeat_iso = heartbeat_str.format("%Y-%m-%dT%H:%M:%S%.3f%z").to_string();

    let disk_used_pct = match (m.disk_used_bytes, m.disk_total_bytes) {
        (Some(u), Some(t)) if t > 0 => Some((u as f64 / t as f64) * 100.0),
        _ => None,
    };

    let resp = StatusResponse {
        last_formatted: &ctrl.last_formatted,
        heartbeat: heartbeat_iso,
        heartbeat_age_secs: heartbeat_age,
        publish_failures: ctrl.publish_failures,
        cpu_percent: m.cpu_percent,
        mem_used_gb: m.mem_used_bytes.map(|b| b as f64 / 1e9),
        mem_total_gb: m.mem_total_bytes.map(|b| b as f64 / 1e9),
        net_rx_bps: m.net_rx_bps,
        net_tx_bps: m.net_tx_bps,
        disk_used_pct,
        battery_percent: m.battery_percent,
        battery_charging: m.battery_charging,
    };

    match serde_json::to_string_pretty(&resp) {
        Ok(json) => format!("{}\n", json),
        Err(e) => format!("error: serialization failed: {}\n", e),
    }
}
