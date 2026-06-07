/// Formatter — pure function over `Metrics` → status string.
///
/// No I/O; fully unit-testable.
use crate::metrics::Metrics;

/// Configuration for the status bar format.
pub struct FormatConfig {
    /// Show CPU segment.
    pub show_cpu: bool,
    /// Show memory segment.
    pub show_mem: bool,
    /// Show network segment.
    pub show_net: bool,
    /// Show disk segment.
    pub show_disk: bool,
    /// Show battery segment (auto-hidden when battery == None).
    pub show_battery: bool,
    /// Separator between segments.
    pub separator: &'static str,
}

impl Default for FormatConfig {
    fn default() -> Self {
        Self {
            show_cpu: true,
            show_mem: true,
            show_net: true,
            show_disk: true,
            show_battery: true,
            separator: "  ",
        }
    }
}

/// Render cached metrics into a compact status-bar string.
///
/// Example: `CPU 12%  MEM 8.1/16.0G  NET ↓1.2M ↑0.3M  DISK 68%  BAT 84%`
pub fn format_metrics(m: &Metrics, cfg: &FormatConfig) -> String {
    let mut parts: Vec<String> = Vec::new();

    if cfg.show_cpu {
        if let Some(cpu) = m.cpu_percent {
            parts.push(format!("CPU {:>4.1}%", cpu));
        }
    }

    if cfg.show_mem {
        if let (Some(used), Some(total)) = (m.mem_used_bytes, m.mem_total_bytes) {
            parts.push(format!(
                "MEM {}/{}",
                fmt_bytes_gib(used),
                fmt_bytes_gib(total)
            ));
        }
    }

    if cfg.show_net {
        if let (Some(rx), Some(tx)) = (m.net_rx_bps, m.net_tx_bps) {
            parts.push(format!(
                "NET ↓{} ↑{}",
                fmt_rate(rx),
                fmt_rate(tx)
            ));
        }
    }

    if cfg.show_disk {
        match (m.disk_used_bytes, m.disk_total_bytes) {
            (Some(used), Some(total)) if total > 0 => {
                let pct = (used as f64 / total as f64) * 100.0;
                parts.push(format!("DISK {:>4.0}%", pct));
            }
            _ => {}
        }
    }

    if cfg.show_battery {
        match (m.battery_percent, m.battery_charging) {
            (Some(pct), Some(charging)) => {
                let icon = if charging { "⚡" } else { "🔋" };
                parts.push(format!("BAT{} {:>4.0}%", icon, pct));
            }
            (Some(pct), None) => {
                parts.push(format!("BAT {:>4.0}%", pct));
            }
            _ => {
                // No battery — omit segment entirely (desktop).
            }
        }
    }

    parts.join(cfg.separator)
}

// ---------------------------------------------------------------------------
// Formatting helpers (also unit-tested below)
// ---------------------------------------------------------------------------

/// Format bytes as GiB with one decimal, e.g. `8.1G`.
fn fmt_bytes_gib(bytes: u64) -> String {
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    format!("{:.1}G", gib)
}

/// Format a byte rate as a human-readable string, e.g. `1.2M`, `450K`, `0B`.
pub fn fmt_rate(bps: f64) -> String {
    if bps >= 1_000_000.0 {
        format!("{:.1}M", bps / 1_000_000.0)
    } else if bps >= 1_000.0 {
        format!("{:.0}K", bps / 1_000.0)
    } else {
        format!("{:.0}B", bps)
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn full_metrics() -> Metrics {
        Metrics {
            cpu_percent: Some(12.5),
            mem_used_bytes: Some(8_700_000_000),
            mem_total_bytes: Some(17_179_869_184), // 16 GiB
            net_rx_bps: Some(1_200_000.0),
            net_tx_bps: Some(300_000.0),
            disk_used_bytes: Some(340_000_000_000),
            disk_total_bytes: Some(500_000_000_000),
            battery_percent: Some(84.0),
            battery_charging: Some(false),
        }
    }

    #[test]
    fn test_format_full() {
        let m = full_metrics();
        let s = format_metrics(&m, &FormatConfig::default());
        assert!(s.contains("CPU"), "missing CPU: {s}");
        assert!(s.contains("MEM"), "missing MEM: {s}");
        assert!(s.contains("NET"), "missing NET: {s}");
        assert!(s.contains("DISK"), "missing DISK: {s}");
        assert!(s.contains("BAT"), "missing BAT: {s}");
    }

    #[test]
    fn test_format_no_battery_omitted() {
        let mut m = full_metrics();
        m.battery_percent = None;
        m.battery_charging = None;
        let s = format_metrics(&m, &FormatConfig::default());
        assert!(!s.contains("BAT"), "BAT should be absent: {s}");
    }

    #[test]
    fn test_format_empty_metrics() {
        let m = Metrics::default();
        let s = format_metrics(&m, &FormatConfig::default());
        // All optional — result should be empty or just separators.
        assert!(s.trim().is_empty(), "expected empty for all-None metrics, got: {s}");
    }

    #[test]
    fn test_format_cpu_value() {
        let m = Metrics {
            cpu_percent: Some(75.3),
            ..Default::default()
        };
        let s = format_metrics(&m, &FormatConfig::default());
        assert!(s.contains("75.3"), "CPU value missing: {s}");
    }

    #[test]
    fn test_format_disk_percent() {
        let m = Metrics {
            disk_used_bytes: Some(680),
            disk_total_bytes: Some(1000),
            ..Default::default()
        };
        let s = format_metrics(&m, &FormatConfig::default());
        assert!(s.contains("68"), "disk %: {s}");
    }

    #[test]
    fn test_format_charging_icon() {
        let m = Metrics {
            battery_percent: Some(50.0),
            battery_charging: Some(true),
            ..Default::default()
        };
        let s = format_metrics(&m, &FormatConfig::default());
        assert!(s.contains('⚡'), "charging icon missing: {s}");
    }

    #[test]
    fn test_fmt_rate_mb() {
        assert_eq!(fmt_rate(1_500_000.0), "1.5M");
    }

    #[test]
    fn test_fmt_rate_kb() {
        assert_eq!(fmt_rate(42_000.0), "42K");
    }

    #[test]
    fn test_fmt_rate_bytes() {
        assert_eq!(fmt_rate(512.0), "512B");
    }

    #[test]
    fn test_fmt_rate_zero() {
        assert_eq!(fmt_rate(0.0), "0B");
    }
}
