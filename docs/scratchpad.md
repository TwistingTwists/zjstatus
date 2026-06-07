# zsysbar Task Scratchpad (living doc)

Ongoing log of learnings, decisions, and gotchas for replacing the
`command_sysbar` shell-driven status bar with a daemon-fed pipe frontend and
hardening the zjstatus command scheduler.

Related docs:
- Architecture/analysis: `docs/sysbar-architecture-and-issues.md`
- Ship plan: `.agents/plans/000-zsysbar-ship-plan.md`

Last updated: 2026-06-07

---

## TL;DR decisions (locked)

1. **Direct UDS from the WASM plugin is NOT possible.** UDS lives native-side
   only. The only sandbox-crossing bridge into the plugin is `zellij pipe`.
2. **Durable in-flight state must live on the widget, NOT on `ZellijState`** —
   because `render()` operates on a *clone* of state.
3. **Minimal pipe-frontend patch**: extend `pipe()` to write `pipe_message.name`
   → `state.pipe_results[name]` directly when name starts with `pipe_` and the
   payload is not the legacy `zjstatus::` protocol. Legacy protocol untouched.
4. **Daemon is a standalone native crate** (`zsysbar-daemon/`), not a workspace
   member; must not disturb the wasm build.

---

## Verified findings (from Phase 1 scouts)

### A. Command scheduler bug (CONFIRMED real)
- `run_command_if_needed` (`src/widgets/command.rs:176-218`) decides to spawn
  based **only** on the timestamp inside the last *completed* `RunCommandResult`
  (`get_timestamp_from_event_or_default`, `command.rs:330-358`).
- **No in-flight guard** anywhere (checked `CommandWidget`, `State`,
  `ZellijState`). The lockfile only covers the very first spawn (before any
  result exists); after that it is never reached.
- `command` widgets are `UpdateEventMask::Always` (`config.rs:60`) → `process()`
  runs every 1s Timer tick and bypasses the cache.
- `RunCommandResult` handler does **not** set `should_render` (`zjstatus.rs:234-265`).
- Steady-state concurrent spawns ≈ `ceil(latency / interval)`. interval=1 + 3s
  latency ≈ 3 concurrent processes *per widget*, each ≥3 fds → **EMFILE**.
- No backoff, no global concurrency budget.

### B. WASM UDS feasibility (NOT VIABLE — 4 independent layers)
- Target is `wasm32-wasip1` (`rust-toolchain.toml:4`, `.cargo/config.toml:2`).
  WASI Preview 1 has no `sock_connect`/`sock_bind`, no AF_UNIX. `wasi-sockets`
  is wasip2-only and adds TCP/UDP only — never AF_UNIX.
- Rust std `UnixStream` is `#[cfg(unix)]` → won't even compile for this target.
- Zellij host `create_wasi_ctx` grants only 4 preopened dirs + env + stdio — no
  network capability. Plugins now run on **wasmi** (since v0.44), file I/O + env.
- No socket permission exists in `PermissionType` (17 variants).
- Reference impl of the correct pattern: the **`zellij-load`** daemon
  (native process → `zellij pipe` every ~2s → plugin renders from PipeMessage).

### C. PipeMessage API + pipe data flow
- `PipeMessage { source: PipeSource, name: String, payload: Option<String>,
  args: BTreeMap<String,String>, is_private: bool }` (zellij-utils 0.44.3
  `data.rs:2999-3006`). `PipeSource::{Cli(String), Plugin(u32), Keybind}`.
- `pipe()` is a dedicated WASM export (`src/bin/zjstatus.rs:111-133`); needs **no**
  event subscription and **no** extra permission to *receive* messages.
- Current `pipe()` ignores `name` and `args`; passes `payload` to
  `pipe::parse_protocol` for all sources.
- Legacy protocol: `zjstatus::pipe::<name>::<content>` → splits on `::`,
  `parts[0]=="zjstatus"`, dispatch on `parts[1]`; `pipe` writes
  `state.pipe_results.insert(parts[2], parts[3])` (`src/pipe.rs:44-90`).
- Widget lookup key must match exactly across three places: config key
  `pipe_sysbar_format` → `pipe_sysbar`; protocol name segment; template token
  `{pipe_sysbar}` → `state.pipe_results["pipe_sysbar"]` (`src/widgets/pipe.rs`).
- `pipe()` returning `true` triggers an **immediate** render (no Timer wait).

---

## Gotchas to remember

- **render clones state**: `render_bar(self.state.clone(), ...)`
  (`zjstatus.rs:174-178`). Mutations inside `process()` are discarded — hence
  in-flight state goes on `CommandWidget` via interior mutability (the
  `Arc<dyn Widget>` in `widget_map` persists across renders).
- **`zellij pipe --name` is mandatory**: a nameless pipe message is dropped by
  Zellij (`route.rs`). Always publish with `--name pipe_sysbar`.
- **`::` in payloads** corrupts the legacy protocol (only `parts[3]` is read).
  The direct-write path stores the full payload verbatim and avoids this.
- **Cargo config inheritance**: repo-root `.cargo/config.toml` sets
  `[build] target = "wasm32-wasip1"`. Cargo walks **up** the tree for config, so
  a plain `cargo build` inside `zsysbar-daemon/` would inherit the wasm target
  and fail. The daemon needs its own `.cargo/config.toml` (host target) or an
  explicit `--target`.
- **Pipe cadence ≥ 1s**: the pipe channel briefly blocks plugin render during
  delivery; avoid sub-second publishing.
- **Single publisher instance**: never spawn a new `zellij pipe` child before
  reaping the previous one; multiple Zellij sessions must not each launch a
  publisher (enforce via pidfile).

## Build/validation commands
- Lint: `cargo clippy --all-features --lib`
- Tests: `cargo nextest run --lib` (or `cargo test --lib`); run under
  `wasm32-wasip1` default with the `wasmtime` runner from `.cargo/config.toml`.
- Dev run: `just run` (uses `tests/zjstatus/{config,layout}.kdl`).
- Daemon: build/test for **host** target (override inherited wasm default).

---

## Status log

- 2026-06-07: Phase 1 (discovery) complete — all three scouts reported; findings
  above. Transport decision locked (pipe bridge; native-only UDS).
- 2026-06-07: Launched two parallel implementation tracks (Sonnet 4.6):
  - Track A — wasm plugin: scheduler in-flight guard + direct pipe frontend +
    tests + example layout.
  - Track B — native daemon: `zsysbar-daemon/` crate (sampler trait, shell-free
    macOS metrics, reap-each-time `zellij pipe` publisher w/ backoff, UDS control
    server w/ pidfile + stale-socket cleanup).
- 2026-06-07: **Track A complete & verified.**
  - `command.rs:192-288` — in-flight guard via `RefCell<BTreeMap<String,DateTime>>`
    on `CommandWidget` (interior mutability, confirmed NOT on ZellijState).
    `>=` timestamp-arrival check; TTL = max(interval*5, 30s); stamp inserted
    before spawn. interval==0 run-once preserved.
  - `zjstatus.rs:111-135` — direct `pipe_*` named-pipe path; legacy
    `zjstatus::` payloads fall through unchanged.
  - `examples/pipe-sysbar.kdl` — example layout + inline migration guide.
  - Tests: 6 in `pipe.rs`, 4 new in `command.rs`. `cargo fmt` clean; wasm build
    OK; 28 host tests pass; clippy clean (only pre-existing host dead-code warns).
  - Caveat: `wasmtime` not installed locally → wasm-target test runner can't
    execute; host-target tests cover the new logic.
- 2026-06-07: **Track B complete & verified.** New `zsysbar-daemon/` crate:
  `main, metrics, sampler, collectors, formatter, backoff, publisher, pidfile,
  control`. sysinfo 0.35 (CPU/RAM/net/disk) + starship-battery 0.10 (battery,
  degrades silently on desktop). signal-hook for SIGINT/SIGTERM (ctrlc had a
  broken macOS build). Publisher: cadence(≥2s) + backoff gate, `spawn()` then
  `child.wait()` reap every attempt → no fd/child accumulation. UDS:
  `bind_with_stale_cleanup()` probes pidfile owner via `libc::kill(pid,0)`,
  unlinks stale socket+pidfile if owner dead, `PidfileGuard` Drop cleans up.
  22 tests pass; clippy clean.
- 2026-06-07: Added `zsysbar-daemon/.cargo/config.toml` (`target =
  aarch64-apple-darwin`) so plain `cargo build`/`test` work despite the inherited
  wasm default. (Agent had relied on explicit `--target`.)
- 2026-06-07: **Integration validation green:**
  - daemon: plain `cargo build` OK, 22 tests pass, clippy clean.
  - wasm: `cargo build` (wasm32-wasip1) OK, 28 host lib tests pass, `cargo fmt
    --check` clean, `cargo clippy --all-features --lib` clean.
- (pending, MANUAL — needs live wasmtime/zellij) fd soak: install plugin,
  switch layout to pipe_sysbar, run daemon, multi-session, watch fd trend.

---

## Open questions / to verify during integration
- [x] Track A put in-flight state on `CommandWidget` (RefCell), not `ZellijState`.
- [x] daemon overrode inherited wasm cargo target (added local .cargo/config.toml).
- [x] wasm crate left untouched by the daemon track (root configs unchanged).
- [ ] Soak (MANUAL): watch fd count across multiple Zellij sessions — no upward
      trend. Requires live wasmtime + zellij + installed plugin; cannot run in
      this sandbox.

## How to deploy locally (manual steps for the user)
1. Build release wasm: `cargo build --release` → `target/wasm32-wasip1/release/zjstatus.wasm`.
2. Copy to `~/.config/zellij/plugins/zjstatus.wasm`.
3. Build daemon: `cd zsysbar-daemon && cargo build --release`.
4. Switch the layout's `format_right` from `{command_sysbar}` to
   `{pipe_sysbar} {datetime}` (see `examples/pipe-sysbar.kdl`).
5. Start the daemon (it publishes via `zellij pipe --name pipe_sysbar`).
   Optional: launchd plist in `zsysbar-daemon/README.md`.
6. Kill stale Zellij sessions; confirm no `command_sysbar` RunCommand calls and
   watch fd count stays flat.
