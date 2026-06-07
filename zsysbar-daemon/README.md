# zsysbar-daemon

Native macOS system metrics daemon for the `zjstatus` Zellij status-bar plugin.

Samples CPU, RAM, network, disk, and battery **without spawning any shell commands** for metrics, and pushes a preformatted status string into the Zellij status bar via `zellij pipe`.

---

## Architecture

```
scheduler loop (300ms tick)
  ├── CPU      every 2.5s   via sysinfo
  ├── MEM      every 4s     via sysinfo
  ├── NET      every 1.5s   via sysinfo (byte-counter deltas)
  ├── DISK     every 90s    via sysinfo
  └── BATTERY  every 30s    via starship-battery

SharedMetrics (Arc<Mutex>)
  │
  ├── formatter → compact string
  │     "CPU 12.3%  MEM 8.1/16.0G  NET ↓1.2M ↑0.3M  DISK 68%  BAT⚡ 84%"
  │
  ├── publisher → zellij pipe --name pipe_sysbar -- "<string>"
  │     - child is spawn + wait (reap) — never accumulates zombies/fds
  │     - exponential backoff when zellij is absent (cap 60s + jitter)
  │
  └── UDS control server (background thread)
        $TMPDIR/zsysbar-<uid>.sock  (or $XDG_RUNTIME_DIR/zsysbar.sock)
        commands: ping | status
```

Single-instance enforcement: pidfile alongside the socket. On startup, if the
socket path is occupied by a dead pid the stale socket + pidfile are removed
and bind retried automatically.

---

## Building

```sh
cd zsysbar-daemon
cargo build --release --target aarch64-apple-darwin
# Binary: target/aarch64-apple-darwin/release/zsysbar-daemon
```

**Important:** build from _inside_ `zsysbar-daemon/`, not from the repo root.
The repo root has `.cargo/config.toml` that pins `wasm32-wasip1`. This crate
has its own `Cargo.toml` and is not a workspace member.

---

## Running

```sh
# Foreground (logs to stderr):
RUST_LOG=info ./target/aarch64-apple-darwin/release/zsysbar-daemon

# Debug logging:
RUST_LOG=debug ./target/aarch64-apple-darwin/release/zsysbar-daemon
```

The daemon:
- Enforces a single instance per user via a pidfile.
- Publishes to Zellij every ~2 s while a session is active.
- Backs off exponentially (up to 60 s) when no Zellij session is reachable.
- Cleans up its socket and pidfile on SIGINT / SIGTERM.

---

## Zellij pipe contract

The daemon runs:

```sh
zellij pipe --name pipe_sysbar -- "CPU 12.3%  MEM 8.1/16.0G  NET ↓1.2M ↑0.3M  DISK 68%  BAT⚡ 84%"
```

In your `zjstatus` layout configuration, replace `{command_sysbar}` with
`{pipe_sysbar}`:

```kdl
format_right "{pipe_sysbar} {datetime}"
pipe_sysbar_format "{output}"
pipe_sysbar_rendermode "dynamic"
```

The `--name` argument (`pipe_sysbar`) corresponds to the widget name in your
layout. The plugin must have been extended to handle direct named pipe payloads
(see `src/widgets/pipe.rs`).

---

## UDS control server

The daemon binds a Unix socket for control/status queries.

**Socket path** (in order of preference):
1. `$XDG_RUNTIME_DIR/zsysbar.sock`
2. `$TMPDIR/zsysbar-<uid>.sock`

**Commands** (newline-terminated, one per connection):

| Command  | Response                         |
|----------|----------------------------------|
| `ping`   | `pong`                           |
| `status` | JSON blob (see below)            |

### Example

```sh
UID=$(id -u)
echo ping   | nc -U /tmp/zsysbar-${UID}.sock
echo status | nc -U /tmp/zsysbar-${UID}.sock
```

### Status JSON schema

```json
{
  "last_formatted": "CPU  5.2%  MEM 9.1/16.0G  ...",
  "heartbeat": "2026-06-07T10:45:00.123+0530",
  "heartbeat_age_secs": 0.31,
  "publish_failures": 0,
  "cpu_percent": 5.2,
  "mem_used_gb": 9.1,
  "mem_total_gb": 16.0,
  "net_rx_bps": 1200000.0,
  "net_tx_bps": 300000.0,
  "disk_used_pct": 68.0,
  "battery_percent": 84.0,
  "battery_charging": false
}
```

---

## Environment variables

| Variable          | Effect                                    |
|-------------------|-------------------------------------------|
| `RUST_LOG`        | Log level (`error`, `warn`, `info`, `debug`) |
| `XDG_RUNTIME_DIR` | Preferred directory for socket + pidfile  |
| `TMPDIR`          | Fallback directory for socket + pidfile   |

The pipe name and zellij binary path are currently constants in
`src/publisher.rs` (`PublisherConfig::default()`). Future work: config file.

---

## launchd integration (macOS, P1)

Save the following plist as
`~/Library/LaunchAgents/com.zsysbar.daemon.plist`, then load it:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN"
  "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.zsysbar.daemon</string>

    <key>ProgramArguments</key>
    <array>
        <!-- Adjust path to wherever you installed the binary -->
        <string>/Users/abhishek/.local/bin/zsysbar-daemon</string>
    </array>

    <key>EnvironmentVariables</key>
    <dict>
        <key>RUST_LOG</key>
        <string>info</string>
        <!-- Ensure zellij is on PATH for the pipe publisher -->
        <key>PATH</key>
        <string>/usr/local/bin:/usr/bin:/bin:/opt/homebrew/bin</string>
    </dict>

    <!-- Restart automatically if it exits -->
    <key>KeepAlive</key>
    <true/>

    <key>StandardOutPath</key>
    <string>/tmp/zsysbar-daemon.log</string>
    <key>StandardErrorPath</key>
    <string>/tmp/zsysbar-daemon.log</string>

    <!-- Start when the user logs in -->
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
```

```sh
# Install binary
cp target/aarch64-apple-darwin/release/zsysbar-daemon ~/.local/bin/

# Load agent
launchctl load ~/Library/LaunchAgents/com.zsysbar.daemon.plist

# Check status
launchctl list | grep zsysbar

# Unload
launchctl unload ~/Library/LaunchAgents/com.zsysbar.daemon.plist
```

---

## Tests

```sh
cargo test --target aarch64-apple-darwin
```

Covered:
- `formatter` — all metric combinations, missing battery, empty state, rate formatting
- `backoff` — initial delay, doubling, cap, jitter bound, success reset, progressive increase
- `collectors` — network rate delta math, counter wrap, zero-elapsed safety
