# #1626 — Terminal UI stalls and false "background service keeps crashing" disconnects

## 1. Starting point

- **Issue:** [yicheng47/runner#1626](https://github.com/yicheng47/runner/issues/1626) (`bug`, `P1`)
- **Spec:** `docs/features/1626-terminal-ui-stalls-and-reconnect.md` on this branch. It is the behavior contract: its Design, Decisions, Implementation Phases and Verification sections win over this brief on detail.
- **Branch / Worktree:** `fix/1626-terminal-ui-stalls-and-reconnect` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1626-terminal-ui-stalls-and-reconnect`
- **Base:** `origin/main` at `84b97140`

Work only in this worktree with its own Cargo `target/`. Ignore sibling worktrees.

## 2. Problem and outcome

During busy multi-slot missions the desktop app freezes for 10–40 s (`main-thread turn stalled`, `root.render` / `root.store_update`), drops its socket to a healthy `runnerd`, and shows "Runner's background service keeps crashing. Sessions are stopped until it runs again." while `runnerd` keeps its PID and every session keeps running. All three defects in the spec were confirmed in code on `84b97140`:

1. **UI-thread blocking.** `TerminalBridge::attach` holds `sessions` across attach/metadata RPCs (10 s timeout each), and every render reaches `TerminalBridge::set_palette`, which takes `sessions` before its no-change check. `ManagedTransport::emit` runs `TerminalBridge::handle_event` (serial reattach, attach, metadata) inline on the `runnerd-reconnect` thread. UI calls also wait on `MirrorActor` while it is inside RPCs, and `root.store_update` / `runtime_event_task` make synchronous RPCs.
2. **False crash classification.** `ManagedTransport` counts every socket drop as a crash (`did_restart` ignored; the third drop in 5 min trips), `manual_retry` never resets after a healthy reconnect, and `AppStore` shows "Background service restarted · N sessions stopped" after any reconnect, including one to the same live daemon.
3. **No disconnect cause in default logs.** `SocketTransport::disconnect` never logs its reason, and `runnerd` logs connection errors at `debug!`.

**Outcome:** the whole spec, Phases 1–5, as one pull request in the three commits its Implementation Phases name (diagnostics + reconnect classification; bridge/mirror unblocking; app-side RPC removal), each building and passing its tests.

**Also find the first drop's cause.** The code does not show what drops the socket. The leading hypothesis is a backpressure timeout: the app's socket write timeout is `REQUEST_TIMEOUT` (10 s, `socket.rs` after the handshake); `runnerd` buffers only 64 incoming frames per connection (`server.rs`, `read_tx`) and stops reading the socket when its connection loop is blocked in a `write_frame` (10 s timeout) to the app; and #818's per-slice `terminal_metadata` calls keep the request traffic high. Confirm or refute this (an in-process test that reproduces it is the best evidence) and state the finding in the PR. A fix that stays inside the transport and server code this PR already touches belongs here. Report anything larger to the mission's operator before building it.

## 3. Read first

- The spec, in full.
- `crates/runner-terminal/src/terminal.rs`: `TerminalBridge`, `TerminalMirror::{view,set_palette,configure,viewport_snapshot}`, `MirrorActor::{drain_mailbox_slice,attempt_resync}`
- `crates/runner-core/src/protocol/{managed.rs,socket.rs}`; `crates/runner-daemon/src/daemon/server.rs` (`connection_with_limits`, `write_frame`, `forward_terminal` logging)
- `crates/runner-app/src/{app_store.rs,lifecycle.rs}`, `surfaces/root/{store.rs,init.rs}`, `surfaces/app_shell/{actions.rs,notices.rs}`, `surfaces/terminal_attachment.rs`, `terminal/element.rs`

## 4. Deliverables and boundaries

- Everything in the spec's Scope, with its Decisions: after 5 same-daemon drops in 60 s, pause recovery and show `TRANSPORT_LIMIT_NOTICE` in the existing banner with `Open log` / `Try again` (en + zh-hans i18n).
- Docs: `docs/arch/process-model.md` (live-daemon reconnect vs crash restart, WARN disconnect logs) and the troubleshooting guide in both languages (`docs/guide/guides/troubleshooting.md`, `docs/guide/zh-CN/guides/troubleshooting.md`).
- Non-goals: removing #818's metadata polling, #1267 output pacing, #1263 remote routes, banner layout or tokens.

## 5. Validation and handoffs

- **`@coder`:** implement and add the spec's automated tests. Every concurrency test waits on state, never sleeps, and passes `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'`; state the count. Run `make verify` and `git diff --check`. Do not launch the app. Hand each commit to `@reviewer` as a local SHA before pushing; fold this brief into the first commit.
- **`@reviewer`:** focus on lock ordering and deadlock freedom in `TerminalBridge` (single-flight attach, epoch races with `session/exit`/`session/spawned`), stale-generation handling in async resync and metadata, the reconnect state machine (same-daemon probe, crash window, `manual_retry_at` expiry, Retry from both pause kinds, Windows shutdown paths), no new blocking work on GPUI's main thread or the `runnerd-reconnect` thread, race-free tests, and the first-drop finding. On a clean review, add `reviewed` naming the head SHA and hand the candidate and checks to `@qa`.
- **`@qa`:** take `script/qa-lock acquire --timeout 540` before `make run` in this worktree, and release it after the app and daemon exit. Record results in `docs/tests/runs/1626-terminal-ui-stalls-and-reconnect-mac.md`. Run the spec's live checks: DAE-CRASH-01, DAE-CRASH-02, DAE-CRASH-03, DAE-CONFIG-01, TERM-QUERY-02, TERM-SET-04, TERM-HISTORY-01, and the multi-terminal load and watchdog check. Add one check, **same-daemon socket drop**: with a development-app shell streaming output in view, run `kill -STOP` on the development app's own PID (never the installed Runner) for ~15 s, then `kill -CONT`. Expect `runnerd`'s PID unchanged, the session still running, no crash banner and no "sessions stopped" toast, and a WARN line naming the disconnect cause in `runnerd.log` and/or `runner.log`. Quote any WARN disconnect lines from the load check in the record.

## 6. Authorization

Jason approved the `neon trio` (`coder`, `reviewer`, `qa`) for #1626 with the full spec as scope (2026-12-08). The crew may commit and push `fix/1626-terminal-ui-stalls-and-reconnect` and open a non-draft PR against `main` with `Fixes #1626`, labeled `core-review`, `risk-high` and `needs-live-test` (`@qa` removes `needs-live-test` once every selected check passes and is recorded in the PR body). It drives CI green on macOS and Windows and does not merge.
