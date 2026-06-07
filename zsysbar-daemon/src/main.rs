/// zsysbar-daemon — native macOS system metrics daemon for Zellij zjstatus.
///
/// # Architecture
///
/// ```text
///  ┌──────────────────────────────────────────────────────────────┐
///  │  main thread — scheduler loop (300ms tick)                   │
///  │                                                              │
///  │  per-metric cadence scheduling (Scheduled entries)           │
///  │  ├── CPU    sample every 2.5s  (via sysinfo)                 │
///  │  ├── MEM    sample every 4s    (via sysinfo)                 │
///  │  ├── NET    sample every 1.5s  (via sysinfo, rate deltas)    │
///  │  ├── DISK   sample every 90s   (via sysinfo)                 │
///  │  └── BATTERY sample every 30s  (via starship-battery)        │
///  │                                                              │
///  │  SharedMetrics (Arc<Mutex<Metrics>>) — updated in place      │
///  │  formatter → formatted string → Publisher::maybe_publish()   │
///  └──────────────────────────────────────────────────────────────┘
///            │                          │
///            │  Arc<Mutex<Metrics>>     │  zellij pipe (spawn+reap)
///            ▼                          ▼
///  ┌──────────────┐          ┌────────────────────────┐
///  │ UDS control  │          │ Zellij / zjstatus wasm │
///  │ server thread│          │  {pipe_sysbar} widget  │
///  │ (status/ping)│          └────────────────────────┘
///  └──────────────┘
/// ```
///
/// # Running
///
/// ```sh
/// cd zsysbar-daemon
/// cargo build --release
/// ./target/release/zsysbar-daemon
/// # Or with debug logging:
/// RUST_LOG=debug ./target/release/zsysbar-daemon
/// ```
///
/// # UDS control
///
/// ```sh
/// echo ping   | nc -U /tmp/zsysbar-<uid>.sock
/// echo status | nc -U /tmp/zsysbar-<uid>.sock
/// ```
mod backoff;
mod collectors;
mod control;
mod formatter;
mod metrics;
mod pidfile;
mod publisher;
mod sampler;

use anyhow::{Context, Result};
use collectors::SysinfoHandles;
use control::{new_shared_control_state, spawn_control_server};
use formatter::FormatConfig;
use log::{debug, info};
use metrics::new_shared;
use pidfile::{bind_with_stale_cleanup, compute_paths, PidfileGuard};
use publisher::{Publisher, PublisherConfig};
use sampler::{
    Scheduled, CADENCE_BATTERY_MS, CADENCE_CPU_MS, CADENCE_DISK_MS, CADENCE_MEM_MS,
    CADENCE_NET_MS, TICK_MS,
};
use signal_hook::{consts::SIGTERM, consts::SIGINT, iterator::Signals};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, SystemTime};

fn main() -> Result<()> {
    // Default to info; override with RUST_LOG env var.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    info!("zsysbar-daemon starting");

    // --- single instance enforcement ---
    let (socket_path, pidfile_path) = compute_paths();
    info!("socket path: {:?}", socket_path);
    info!("pidfile path: {:?}", pidfile_path);

    let listener = bind_with_stale_cleanup(&socket_path, &pidfile_path)
        .context("single-instance check failed")?;

    // Set non-blocking so the control server thread can shut down cleanly.
    listener
        .set_nonblocking(false)
        .context("failed to configure listener")?;

    // Keep the guard alive for the duration of the process; Drop cleans up.
    let _guard = PidfileGuard::new(socket_path, pidfile_path);

    // --- shared state ---
    let shared_metrics = new_shared();
    let shared_control = new_shared_control_state();

    // --- shutdown signal (SIGINT + SIGTERM) ---
    let shutdown = Arc::new(AtomicBool::new(false));
    {
        let shutdown = Arc::clone(&shutdown);
        let mut signals = Signals::new([SIGINT, SIGTERM])
            .context("failed to register signal handler")?;
        thread::spawn(move || {
            for sig in signals.forever() {
                info!("received signal {} — shutting down", sig);
                shutdown.store(true, Ordering::SeqCst);
            }
        });
    }

    // --- UDS control server (background thread) ---
    let _control_thread = spawn_control_server(
        listener,
        Arc::clone(&shared_control),
        Arc::clone(&shared_metrics),
    );

    // --- run the main scheduler loop ---
    run_scheduler_loop(shared_metrics, shared_control, Arc::clone(&shutdown))
}

fn run_scheduler_loop(
    shared_metrics: metrics::SharedMetrics,
    shared_control: control::SharedControlState,
    shutdown: Arc<AtomicBool>,
) -> Result<()> {
    // Initialise sysinfo handles (long-lived — amortises library init cost).
    let mut handles = SysinfoHandles::new();

    // Per-metric schedules.
    let mut sched_cpu = Scheduled::new("cpu", CADENCE_CPU_MS);
    let mut sched_mem = Scheduled::new("mem", CADENCE_MEM_MS);
    let mut sched_net = Scheduled::new("net", CADENCE_NET_MS);
    let mut sched_disk = Scheduled::new("disk", CADENCE_DISK_MS);
    let mut sched_battery = Scheduled::new("battery", CADENCE_BATTERY_MS);

    let fmt_cfg = FormatConfig::default();

    let pub_cfg = PublisherConfig::default();
    let mut publisher = Publisher::new(pub_cfg);

    let tick = Duration::from_millis(TICK_MS);

    while !shutdown.load(Ordering::SeqCst) {
        // --- sample due metrics ---
        {
            let mut m = shared_metrics.lock().unwrap_or_else(|e| e.into_inner());

            if sched_cpu.is_due() {
                debug!("sampling: cpu");
                collectors::sample_cpu(&mut handles, &mut m);
                sched_cpu.reschedule();
            }
            if sched_mem.is_due() {
                debug!("sampling: mem");
                collectors::sample_memory(&mut handles, &mut m);
                sched_mem.reschedule();
            }
            if sched_net.is_due() {
                debug!("sampling: net");
                collectors::sample_network(&mut handles, &mut m);
                sched_net.reschedule();
            }
            if sched_disk.is_due() {
                debug!("sampling: disk");
                collectors::sample_disk(&mut handles, &mut m);
                sched_disk.reschedule();
            }
            if sched_battery.is_due() {
                debug!("sampling: battery");
                collectors::sample_battery(&mut m);
                sched_battery.reschedule();
            }
        }

        // --- format + publish ---
        let formatted = {
            let m = shared_metrics.lock().unwrap_or_else(|e| e.into_inner());
            formatter::format_metrics(&m, &fmt_cfg)
        };

        // Update control state (heartbeat + last formatted string).
        {
            let mut ctrl = shared_control.lock().unwrap_or_else(|e| e.into_inner());
            ctrl.last_formatted = formatted.clone();
            ctrl.heartbeat = SystemTime::now();
            ctrl.publish_failures = publisher.backoff_failures();
        }

        if !formatted.is_empty() {
            publisher.maybe_publish(&formatted);
        }

        // --- sleep until next tick ---
        thread::sleep(tick);
    }

    info!("scheduler loop exiting");
    Ok(())
}
