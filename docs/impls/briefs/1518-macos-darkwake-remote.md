# #1518 — macOS sleep disconnect and DarkWake suppression

## Starting point

- **Issue:** [#1518](https://github.com/yicheng47/runner/issues/1518)
- **Branch:** `fix/1518-macos-darkwake-remote`
- **Worktree:** `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1518-macos-darkwake-remote`
- **Base:** `origin/main` at `7f584980`. The root checkout stays on `main`; use this worktree's own Cargo target directory and do not touch sibling worktrees.

## Problem and outcome

When a macOS laptop enters sleep, `runnerd` immediately calls `IOAllowPowerChange` without closing `/relay/host` or `/relay/client`, then reconnects during transient DarkWake / Power Nap wakes via clock-jump probes, `SCDynamicStore` callbacks, overdue ping timers, and `Wake::Probe -> HttpClient::refresh()` broadcasts (amplified by #1542). Other machines see the sleeping Mac flip `online` with a bumped `last_seen_at`, and sleeping clients open ghost `/relay/client` channels against peer hosts.

Outcome: on `kIOMessageSystemWillSleep`, `runnerd` cleanly closes `/relay/host`, active `/relay/client` routes, and in-flight `Client::pair()` sockets with priority `Close(CloseCode::Away)` before `IOAllowPowerChange` under a single 1.2 s receipt-based close budget (with an independent 2.0 s GCD fallback), suppresses host and client dials during sleep and DarkWake, preserves awake headless, display-only-sleep, and active clamshell Macs, and reconnects automatically on FullWake (`kIOMessageSystemHasPoweredOn`).

**Authoritative spec:** [docs/features/1518-macos-darkwake-remote.md](../../features/1518-macos-darkwake-remote.md) (reviewed and signed off by Codex Astra). The spec wins on every design detail, state transition, lock ordering, error contract, and test case.

## Read first

- `docs/features/1518-macos-darkwake-remote.md` (read in full before editing).
- `crates/runner-daemon/src/remote/liveness.rs`: `Trigger`, `Watcher`, `PlatformWatcher`, `on_power_change`, `on_store_change`, `ClockJump`.
- `crates/runner-daemon/src/remote/machine.rs`: `Machine`, `State`, `Input`, `Effect`, `Retry`, `Machine::connect`, `Machine::restore`.
- `crates/runner-daemon/src/remote/mod.rs` and `transport.rs`: `Remote`, `run`, `Relay`, `Transport`, `send_hello`, `HttpClient::refresh`.
- `crates/runner-daemon/src/remote/client/mod.rs` and `route.rs`: `Client`, `pair`, `follow`, `computers`, `Writer`, `route::run`, `route::connect`, `route::pair`, `wait_for_refresh`.
- `crates/runner-app/src/surfaces/remote_client/model.rs`: `load` (`remote_follow` -> `remote_overview` error classification).
- `docs/tech/remote-control.md`, `docs/guide/guides/remote-access.md`, `docs/guide/zh-CN/guides/remote-access.md`.

## Deliverables and boundaries

Implement all four phases from `docs/features/1518-macos-darkwake-remote.md`:

1. **Power watcher and macOS IOKit plumbing (`remote/liveness.rs`):** single-publisher `Signal` publishing `PowerSnapshot` (`sleeping`, `generation`, `last_sleep_gen`, `origin`, `last_sleep_deadline`), `PowerPort` with injectable `AckSink`, single-owner non-`Clone` `SleepAck` + completion-token-only 2.0 s GCD `dispatch_after_f` fallback, direct legacy `HasPoweredOn` handling without synchronous `"System Capabilities"` gating, startup-in-DarkWake detection with generation-checked 500 ms re-read + `recheck_startup_dark_wake`, and `SCDynamicStore` suppression while sleeping.
2. **Host state machine, fenced coordinator, and priority close (`remote/machine.rs`, `remote/mod.rs`, `remote/transport.rs`):** independent `power_coordinator` publishing monotonic `wake_released_tx` strictly after `http.refresh()`, universal admission/dial fence `!snap.sleeping && *wake_released_rx >= snap.generation`, `HostSleepGate` (`active_close` independent of blocked `SaveTrust`, plus `dialing`), centralized `Machine::connect` sleep gate, `Confirming` vs pending-`Start` deadline preservation, cross-platform `/relay/host` `Retry::After` guard against `Input::Probe`, distinct `Shutdown`/`Logout`/`ResetIdentity` sleep semantics, `send_hello(&mut ws)` socket ownership, and priority `Relay` `Close(Away)` preempting full queues under one receipt-based 1.2 s deadline.
3. **Client barrier, independent pairing/route close, and desktop UI (`remote/client/mod.rs`, `remote/client/route.rs`, `remote_client/model.rs`):** `Client` reading `power_rx` + `wake_released_rx`, lock-ordered `routes` + `active_pairs` sleep barrier with direct `WriterCloseHandle` triggering independent of blocked `update_key`, `&mut socket` ownership outside cancellable `route::pair`/`route::connect`, race-safe `SessionOutcome::Power` on `WriterExit::SleepClosed`, `last_sleep_gen` coalesced-sleep reconciliation, atomic `initial_follower` parked route seeding, unexpired `Retry-After` preservation on client routes, and `model.rs` `load()` mapping follow-succeeded + overview-sleep-error to `Connection::Reconnecting`.
4. **Docs:** update `docs/tech/remote-control.md`, `docs/guide/guides/remote-access.md`, and `docs/guide/zh-CN/guides/remote-access.md`.

Non-goals: awake macOS `SCDynamicStore` interface filtering (tracked separately in [#1593](https://github.com/yicheng47/runner/issues/1593)); new `RemoteState` wire/UI enum variants, Settings UI, i18n strings, or `remote.json` schema changes; Windows/Linux sleep-disconnect behavior beyond the shared `/relay/host` `Retry::After` cooldown guard and cross-platform compilation/tests; `runner-server` or `runner-ios` changes.

## Validation and handoffs

- **`coder`:** implement every automated test in the spec's Verification section (`remote::liveness::tests`, `remote::machine::tests`, `remote::tests`, `remote::client::tests`, and `runner-app` `remote_client` tests) using deterministic gates and hooks, never real sleeps. Run `cargo test -p runner-daemon` and `cargo test -p runner-app remote_client`, stress new/updated async remote tests with `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'` and report the count, then run `make verify`. Hand the candidate SHA to `reviewer`.
- **`reviewer`:** verify every invariant from `docs/features/1518-macos-darkwake-remote.md` — `PowerPort` single-ack and `IOServiceClose` ordering, direct legacy `HasPoweredOn`, `HostSleepGate` / `PairEntry` / `route::Handle` lock ordering and `req_gen > admitted_sleep_gen` scoping, single receipt-based 1.2 s deadline plus independent close under blocked `SaveTrust`/`update_key`, `SessionOutcome::Power` vs `IdleExit`, coalesced `Sleep -> Wake` socket disposal, atomic `initial_follower`, `Retry::After` preservation, and race-free tests. Name the live checks in the clean review.
- **`qa`:** after a clean review, take `script/qa-lock` and run the macOS live check on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos): confirm awake/headless host connect (`IOPMrootDomain` startup check does not false-gate), two-host pairing, Computers list online state, remote overview, live remote terminal echo, and clean teardown. Record results and screenshot evidence in `docs/tests/runs/1518-macos-darkwake-remote-mac.md`. Keep `needs-live-test` on the PR: real MacBook sleep + DarkWake cycle (with an independent awake observer) plus display-only sleep and active clamshell mode remain hardware checks for Jason after the PR opens.

## Authorization

Approved crew: **neon trio** (Antigravity `coder`, Codex `reviewer`, Codex `qa`), confirmed by Jason on 2026-12-04. The crew may commit on `fix/1518-macos-darkwake-remote`, push, and open one PR against `main` with `Fixes #1518` and labels `risk-medium` and `needs-live-test` (plus `reviewed` once review is clean; keep `needs-live-test` until hardware sleep/DarkWake and clamshell checks pass). Do not merge.
