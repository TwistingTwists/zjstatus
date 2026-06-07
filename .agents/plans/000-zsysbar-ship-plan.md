---
name: 000-zsysbar-ship-plan
description: Replace shell-driven zjstatus sysbar with a daemon-fed cached frontend and harden zjstatus command scheduling.
steps:
  - phase: discovery and constraints
    steps:
      - "- [ ] step 1: verify Zellij PipeMessage fields and whether named pipe payloads can be consumed without the legacy zjstatus::pipe protocol"
      - "- [ ] step 2: verify wasm32-wasi/Zellij plugin support or lack of support for direct Unix domain sockets"
      - "- [ ] step 3: measure current command widget behavior with interval=1 and delayed RunCommandResult to confirm duplicate scheduling risk"
      - "- [ ] step 4: choose final transport: direct named pipe, legacy pipe protocol, or custom frontend fallback"
  - phase: minimal zjstatus hardening
    steps:
      - "- [ ] step 1: add command in-flight tracking so a command key cannot schedule again while a prior run is pending"
      - "- [ ] step 2: update scheduling timestamp at enqueue time, not only when RunCommandResult arrives"
      - "- [ ] step 3: add bounded retry/backoff for spawn/result errors and preserve last good output"
      - "- [ ] step 4: add tests for no duplicate scheduling, interval=0 run-once behavior, delayed result behavior, and backoff behavior"
  - phase: zjstatus pipe frontend
    steps:
      - "- [ ] step 1: extend State::pipe to accept direct named pipe updates for configured pipe widgets"
      - "- [ ] step 2: keep the existing zjstatus::pipe::<name>::<content> protocol backward compatible"
      - "- [ ] step 3: add tests for direct named pipe updates, legacy protocol updates, malformed payloads, and content containing separator-like text"
      - "- [ ] step 4: add an example layout replacing command_sysbar with pipe_sysbar plus datetime"
  - phase: zsysbar backend daemon
    steps:
      - "- [ ] step 1: create a native Rust daemon crate or separate package that does not affect wasm builds"
      - "- [ ] step 2: implement a sampler trait and initial macOS collectors for CPU, RAM, network, disk, and battery without shell commands"
      - "- [ ] step 3: implement per-metric cadences and render one formatted sysbar payload from cached metric state"
      - "- [ ] step 4: implement a single long-lived publisher to Zellij pipe with restart/backoff, not one process per tick"
      - "- [ ] step 5: add a UDS control/status server with stale socket cleanup, pid ownership checks, heartbeat, and bounded reconnect logic"
  - phase: local integration
    steps:
      - "- [ ] step 1: build zjstatus.wasm and the daemon locally"
      - "- [ ] step 2: update local sysbar layout to use pipe_sysbar instead of command_sysbar"
      - "- [ ] step 3: add launchd or manual startup instructions for zsysbar daemon"
      - "- [ ] step 4: kill stale Zellij sessions and verify no command_sysbar RunCommand calls remain"
  - phase: validation and review
    steps:
      - "- [ ] step 1: run cargo test for zjstatus changes"
      - "- [ ] step 2: run cargo clippy/fmt where applicable"
      - "- [ ] step 3: run a soak test with multiple Zellij sessions and monitor fd counts"
      - "- [ ] step 4: review logs for absence of Too many open files, Permission denied, No such file, command storms, and slow client symptoms"
---

# 000-zsysbar-ship-plan

## Original Goal

- Replace the `zjstatus` command-widget + `statusbar.sh` system metrics design with a cheaper Rust architecture.
- Prefer extending `zjstatus` minimally; write a custom frontend only if needed.
- Use a fault-tolerant backend transport, ideally involving Unix domain sockets, without letting socket failures create process/fd storms.

## Phase 1 — Discovery and Constraints

- [ ] step 1: verify Zellij PipeMessage fields and whether named pipe payloads can be consumed without the legacy `zjstatus::pipe` protocol
- [ ] step 2: verify `wasm32-wasi`/Zellij plugin support or lack of support for direct Unix domain sockets
- [ ] step 3: measure current command widget behavior with `interval=1` and delayed `RunCommandResult` to confirm duplicate scheduling risk
- [ ] step 4: choose final transport: direct named pipe, legacy pipe protocol, or custom frontend fallback

Suggested subagents:

- `api-scout`: inspect `zellij-tile` PipeMessage API and make the smallest named-pipe patch proposal.
- `wasm-scout`: verify UDS feasibility inside Zellij WASM plugins and document constraints.

Acceptance:

- We know whether direct UDS is viable from the plugin.
- We know the exact pipe event fields and can update `zjstatus` safely.

## Phase 2 — Minimal zjstatus Hardening

- [ ] step 1: add command in-flight tracking so a command key cannot schedule again while a prior run is pending
- [ ] step 2: update scheduling timestamp at enqueue time, not only when `RunCommandResult` arrives
- [ ] step 3: add bounded retry/backoff for spawn/result errors and preserve last good output
- [ ] step 4: add tests for no duplicate scheduling, `interval=0` run-once behavior, delayed result behavior, and backoff behavior

Suggested subagents:

- `command-scheduler`: implement the scheduler/backpressure changes in `src/widgets/command.rs` and related state.
- `command-tests`: add focused tests for duplicate scheduling and error/backoff cases.

Acceptance:

- A command key has max one in-flight run.
- Delayed command results do not schedule repeated spawns every render.
- Existing command configs remain backward compatible.

## Phase 3 — zjstatus Pipe Frontend

- [ ] step 1: extend `State::pipe` to accept direct named pipe updates for configured pipe widgets
- [ ] step 2: keep the existing `zjstatus::pipe::<name>::<content>` protocol backward compatible
- [ ] step 3: add tests for direct named pipe updates, legacy protocol updates, malformed payloads, and content containing separator-like text
- [ ] step 4: add an example layout replacing `command_sysbar` with `pipe_sysbar` plus `datetime`

Suggested subagents:

- `pipe-frontend`: implement named pipe ingestion and tests.
- `examples-docs`: add the sysbar example and migration notes.

Acceptance:

- Backend can run `zellij pipe --name sysbar -- <formatted payload>` or equivalent and the bar updates without `RunCommands`.
- Legacy pipe users are not broken.

## Phase 4 — zsysbar Backend Daemon

- [ ] step 1: create a native Rust daemon crate or separate package that does not affect wasm builds
- [ ] step 2: implement a sampler trait and initial macOS collectors for CPU, RAM, network, disk, and battery without shell commands
- [ ] step 3: implement per-metric cadences and render one formatted sysbar payload from cached metric state
- [ ] step 4: implement a single long-lived publisher to Zellij pipe with restart/backoff, not one process per tick
- [ ] step 5: add a UDS control/status server with stale socket cleanup, pid ownership checks, heartbeat, and bounded reconnect logic

Suggested subagents:

- `daemon-core`: create daemon skeleton, scheduler, state model, and formatted output.
- `macos-metrics`: implement shell-free macOS metric collectors.
- `uds-supervisor`: implement UDS ownership, stale cleanup, health, reconnect/backoff.
- `pipe-publisher`: implement long-lived `zellij pipe` publishing and restart logic.

Acceptance:

- Daemon emits sysbar payloads without spawning shell commands for metrics.
- At most one publisher process exists per configured target.
- Socket or pipe failure recovers without unbounded child processes or fd growth.

## Phase 5 — Local Integration

- [ ] step 1: build `zjstatus.wasm` and the daemon locally
- [ ] step 2: update local sysbar layout to use `pipe_sysbar` instead of `command_sysbar`
- [ ] step 3: add launchd or manual startup instructions for `zsysbar` daemon
- [ ] step 4: kill stale Zellij sessions and verify no `command_sysbar` RunCommand calls remain

Acceptance:

- Local Zellij status bar displays CPU/RAM/network/disk/battery from daemon-fed pipe data.
- The old `statusbar.sh` is not invoked by Zellij.

## Phase 6 — Validation and Review

- [ ] step 1: run `cargo test` for `zjstatus` changes
- [ ] step 2: run `cargo fmt` and `cargo clippy` where applicable
- [ ] step 3: run a soak test with multiple Zellij sessions and monitor fd counts
- [ ] step 4: review logs for absence of `Too many open files`, `Permission denied`, `No such file`, command storms, and slow client symptoms

Suggested subagents:

- `soak-test`: run multi-session soak and collect fd/process/log evidence.
- `reviewer`: review implementation against the architecture doc and original failure mode.

Acceptance:

- No fd growth trend under soak.
- No repeating `zellij_server::background Failed to run command` errors for sysbar.
- Review finds no blocking issues.

## P0/P1 Split

P0:

1. Direct pipe frontend support in `zjstatus`.
2. Native daemon with shell-free metrics and long-lived Zellij pipe publisher.
3. Local config migration away from `command_sysbar`.
4. Command scheduler in-flight guard to prevent future command storms.

P1:

1. UDS control/status API with robust supervisor behavior.
2. launchd integration.
3. More precise native macOS APIs if first collector uses a higher-level crate.
4. Upstream docs/examples and compatibility polish.

P2:

1. Fully custom `zsysbar.wasm` frontend if `zjstatus` extension is too constrained.
2. Multi-platform daemon collectors beyond macOS.
