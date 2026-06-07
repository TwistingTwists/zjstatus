/// Cached system metrics state.
///
/// All fields are `Option` so each sampler can update independently and the
/// formatter can degrade gracefully when a metric is unavailable.
#[derive(Debug, Clone, Default)]
pub struct Metrics {
    /// CPU usage 0–100 %
    pub cpu_percent: Option<f32>,
    /// RAM used, bytes
    pub mem_used_bytes: Option<u64>,
    /// RAM total, bytes
    pub mem_total_bytes: Option<u64>,
    /// Network receive rate, bytes/s
    pub net_rx_bps: Option<f64>,
    /// Network transmit rate, bytes/s
    pub net_tx_bps: Option<f64>,
    /// Disk (root fs) used, bytes
    pub disk_used_bytes: Option<u64>,
    /// Disk (root fs) total, bytes
    pub disk_total_bytes: Option<u64>,
    /// Battery charge 0–100 %
    pub battery_percent: Option<f32>,
    /// Battery is charging
    pub battery_charging: Option<bool>,
}

/// Shared state protected by a mutex.
pub type SharedMetrics = std::sync::Arc<std::sync::Mutex<Metrics>>;

pub fn new_shared() -> SharedMetrics {
    std::sync::Arc::new(std::sync::Mutex::new(Metrics::default()))
}
