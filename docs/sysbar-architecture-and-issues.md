# Sysbar Architecture and Failure Analysis

## Goal

Replace the current `zjstatus` command-widget + shell-script system metrics bar with a design that keeps Zellij rendering cheap, avoids per-render process spawning, and remains recoverable if the metrics backend or transport fails.

## Current local setup

The local Zellij layout uses `zjstatus.wasm` plus an external shell script:

- Layout: `/Users/abhishek/.config/zellij/layouts/sysbar.kdl`
- Plugin: `/Users/abhishek/.config/zellij/plugins/zjstatus.wasm`
- Script: `/Users/abhishek/.config/zellij/scripts/statusbar.sh`
- Current command config:

```kdl
format_right  "{command_sysbar}"
command_sysbar_command    "/Users/abhishek/.config/zellij/scripts/statusbar.sh"
command_sysbar_format     "{stdout}"
command_sysbar_interval   "1"
command_sysbar_rendermode "dynamic"
```

The script has local caching and a non-blocking lock, so the shell script itself is not spawning background threads. The bad part is that `zjstatus` still asks Zellij to run an external command from the render path on a one-second cadence.

## Evidence from crash logs

`./delits/zellij-crash-log.log` shows the crash mode clearly:

- repeated `zellij_server::background ... Failed to run command: Too many open files (os error 24)`
- final panic in the Zellij `pty` thread: `failed to spawn ... "Too many open files"`
- then the wasm plugin thread exits and plugin instances are torn down

So the proximate root cause is file-descriptor exhaustion (`EMFILE`) in Zellij server command/pty spawning. The status bar command path is a strong suspect because it creates repeated server-side command executions.

## zjstatus implementation notes

Relevant files in this repo:

- `src/bin/zjstatus.rs` — Zellij plugin lifecycle, events, timer, command results.
- `src/widgets/command.rs` — command widget parser/scheduler/rendering.
- `src/widgets/pipe.rs` — pipe widget rendering from in-memory `state.pipe_results`.
- `src/pipe.rs` — legacy line protocol parser for `zjstatus::pipe::<name>::<content>`.
- `src/render.rs` — widget rendering and cache masking.

Important behavior:

1. `zjstatus` subscribes to `Timer` and sets a fixed `REFRESH_INTERVAL_SECONDS = 1.0` in `src/bin/zjstatus.rs`.
2. `command` widgets are marked `UpdateEventMask::Always`, so command widget processing is revisited on every timer/render.
3. `CommandWidget::process()` calls `run_command_if_needed()` while rendering.
4. `run_command_if_needed()` decides whether to spawn using the timestamp in the last completed `RunCommandResult`.
5. There is no durable in-memory “currently in flight” state for commands that already have an older result. If a command is due and its new result is delayed, repeated renders can schedule duplicate command runs before the new result arrives.
6. There is no error backoff for spawn failures (`ENOENT`, `EACCES`, `EMFILE`) and no global command concurrency budget.

This means an interval of `1` can become much more than one command per second under latency/failure/backpressure.

## Design principles

1. **Render must be pure and cheap.** Rendering should only read in-memory state and format text.
2. **No fork/exec from render.** Running commands or sampling system metrics must be moved out of the render path.
3. **One collector, many frontends.** Multiple Zellij sessions should not multiply system metric probes.
4. **Backpressure-aware scheduling.** Never launch a new unit of work if an older one is still in flight for the same key.
5. **Stale data is better than resource storms.** On failure, render the last known value with a stale marker instead of retrying aggressively.
6. **Transport can fail.** Socket/pipe failure should be detectable and recoverable without growing unbounded processes or file descriptors.

## Preferred architecture

### Components

```text
+----------------------+           +--------------------------+
| Zellij / zjstatus    |  pipe     | zsysbar backend daemon   |
| frontend (WASM)      | <-------- | native Rust process      |
|                      |           |                          |
| - no shell commands  |           | - samples CPU/RAM/net    |
| - renders cached     |           | - samples disk/battery   |
|   pipe/sysbar state  |           | - owns UDS + publisher   |
+----------------------+           +--------------------------+
                                      ^
                                      |
                                      v
                                Unix domain socket
                         local control/status clients
```

### Frontend

Use `zjstatus` if possible rather than writing a new full UI plugin immediately:

- Replace `{command_sysbar}` with `{pipe_sysbar}`.
- Add or improve named pipe ingestion so `zellij pipe --name sysbar -- <payload>` directly updates `state.pipe_results["pipe_sysbar"]` or `state.pipe_results["sysbar"]`.
- Keep legacy `zjstatus::pipe::<name>::<content>` protocol for compatibility.
- Frontend only renders the latest payload; no `RunCommands` permission is needed for sysbar.

Example target config:

```kdl
format_right "{pipe_sysbar} {datetime}"
pipe_sysbar_format "{output}"
pipe_sysbar_rendermode "dynamic"
```

The built-in `datetime` widget can keep the clock fresh without shelling out.

### Backend daemon

A native Rust daemon collects metrics and publishes preformatted output.

Suggested cadences:

- network bytes/rates: 1-2s
- CPU: 2-3s
- RAM: 3-5s
- battery: 15-60s
- disk: 60-300s
- clock: frontend `datetime`, not backend shell

The daemon should prefer native APIs/crates over shell commands:

- CPU/RAM: `libc`/Mach APIs or a lightweight Rust crate after measuring cost.
- Network: interface byte counters via system APIs, not `netstat`.
- Disk: `statfs`, not `df`.
- Battery: IOKit/power source APIs on macOS.

### Transport

Direct UDS from a Zellij WASM plugin is probably not available on `wasm32-wasi`/Zellij’s plugin sandbox. Verify this before implementing, but assume the frontend cannot open a Unix socket directly.

Recommended transport split:

1. Backend exposes a UDS for native clients/control/health.
2. Backend publishes frontend updates through a long-lived `zellij pipe` publisher process or equivalent Zellij IPC bridge.
3. Frontend receives updates through Zellij `PipeMessage` events and stores them in memory.

This still gives us UDS for the backend architecture while avoiding unsupported socket calls inside the WASM plugin.

### Fault tolerance

Backend/UDS rules:

- Use a pid/lock file to enforce one daemon per user or per configured namespace.
- Bind socket at `$TMPDIR/zsysbar-$UID.sock` or `$XDG_RUNTIME_DIR/zsysbar.sock`.
- If bind fails and the owner pid is dead, unlink the stale socket and retry.
- If bind fails and owner is alive, act as a client or exit cleanly.
- Use heartbeat timestamps in a state file for diagnostics.
- Bound reconnect attempts with exponential backoff and jitter.

Publisher rules:

- Keep at most one `zellij pipe` publisher child per target session/plugin set.
- If pipe stdin write fails, kill/reap the child and restart with backoff.
- If no Zellij session is available, keep sampling but skip publishing until sessions return.
- Never spawn a new publisher every tick.

Frontend rules:

- Keep `last_update_at` for sysbar data.
- If data is stale, render the cached value with a subtle marker or fallback text.
- Never try to recover by launching repeated commands from render.

## Minimal extension vs new plugin

### Minimal path: extend zjstatus

This is likely fastest and lowest risk:

1. Add direct named pipe support to `zjstatus`.
2. Harden the command widget scheduler so existing users do not hit command storms.
3. Add docs/examples for daemon-driven sysbar using `{pipe_sysbar}`.
4. Build the native backend separately.

Pros:

- Reuses formatting, color, layout, tabs, modes, datetime, and existing config.
- Minimal change to local Zellij layout.
- Upstreamable improvements to `zjstatus`.

Cons:

- Backend still needs a separate native binary/process.
- Full UDS frontend/backend communication is constrained by WASM sandboxing.

### Full custom plugin path

Write a new `zsysbar.wasm` frontend plus `zsysbar-daemon` backend only if `zjstatus` pipe support is insufficient.

Pros:

- Smaller frontend surface area.
- Purpose-built config and stale/health display.

Cons:

- Reimplements status rendering features `zjstatus` already has.
- More maintenance and testing.
- Still likely cannot use UDS directly from WASM.

## Recommended decision

Start with the minimal `zjstatus` extension path:

1. Stop using `command_sysbar` for system metrics.
2. Feed `{pipe_sysbar}` from a native daemon.
3. Add command-widget backpressure to prevent similar failures for any remaining command widgets.
4. Only build a custom frontend if the `zjstatus` pipe path proves inadequate.
