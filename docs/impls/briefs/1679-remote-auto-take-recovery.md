# Brief: #1679 — Recover remote desktop terminal control and size when another client leaves

## Starting point

- **Issue:** [#1679](https://github.com/yicheng47/runner/issues/1679)
- **Existing draft PR:** [#1803](https://github.com/yicheng47/runner/pull/1803) — update this existing PR (mark ready for review, update title, description, and labels) rather than opening a second PR
- **Branch:** `fix/1679-remote-auto-take-recovery`
- **Worktree:** `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1679-remote-auto-take-recovery` (root checkout stays on `main`; use this worktree's own `target/`, never a shared `CARGO_TARGET_DIR`)
- **Base commit:** `082ba2be` (`origin/main`)
- **Sibling worktrees on this machine (do not touch):** `feat-1545-devin-cli-runtime`, `feat-1741-ci-time`, `feat-wsl`, `fix-1705-island-rim-density`, `fix-1736-workspace-scans`, `fix-818-non-blocking-terminal`, `preview`

## Problem & outcome

When another remote client (such as the iPhone companion) takes control of a host session viewed by Runner desktop (Mac B) and then leaves, Mac B should automatically reclaim control via `Attach { control: IfFree }` and restore its pane size. Two desktop/daemon bugs in `yicheng47/runner` break this recovery (the third root cause lives in `yicheng47/runner-ios` and is out of scope for this branch):

1. `MirrorActor::start_resync()` drops `self.active_subscription` before spawning `attach_for_sync()`, racing `wire::DETACH` ahead of the replacement `wire::ATTACH` and defeating `server.rs:retain_resync` — causing `Terminals::detach` to delete the stream and send `ClientMessage::Detach` to the host.
2. `Terminals::claim` silently returns `Ok(null)` while an attach/resync is in flight (`stream.requested || stream.assembling.is_some()`), leaving GPUI's `pane.auto_taken = true` permanently latched with no banner or retry, while `RemoteTransport::claim_if_free` (and `terminal_take_back`) records measured geometry only after the RPC returns.

**Authoritative spec (Astra-reviewed, ready for implementation):** `docs/features/1679-remote-auto-take-recovery.md` — follow Phases 1–3 and its verification checklist strictly.

## Read first

- `docs/features/1679-remote-auto-take-recovery.md` — full reviewed root-cause analysis, Phase 1–3 design, exact edge-case contracts, and test/QA matrix
- `crates/runner-terminal/src/terminal.rs` — `MirrorActor::start_resync`, `complete_resync`, `install_subscription`, `PushMailbox`, `StopFrames`/`Shutdown`
- `crates/runner-daemon/src/remote/client/terminal.rs` — `Queue`, `Stream`, `Terminals::{has_pending_attach, attach, claim, reattach, attach_result, remove, detach, refused, disconnected, close, message}`
- `crates/runner-daemon/src/remote/client/route.rs` — `Session::{request, expire, result, has_pending_write}`, `delays_route_upgrade`, `defer_higher_switch`, `Command::Claim`, `HostMessage::{Result, Error}`
- `crates/runner-daemon/src/daemon/server.rs` — `Attachments::{retain_resync, remove_nonblocking}` (context only; no change expected)
- `crates/runner-app/src/surfaces/remote_client/transport.rs` — `RemoteTransport::{claim_if_free, call(terminal_take_back), attach, resize}`
- `crates/runner-app/src/surfaces/remote_client/workspace/{sync.rs,render.rs,mod.rs}` — `reconcile_auto_take`, `request_remote_control`, `tab_held_elsewhere`

## Deliverables & boundaries

1. **Phase 1 (`runner-terminal`):** Keep `MirrorActor::active_subscription` alive across `start_resync()` until `complete_resync()` installs the replacement or clears it on `StageFailed`/`AttachFailed` (and keep existing cleanup on `shutting_down`, `StopFrames`, `Shutdown`, and EOF). Do not touch `wire.rs` or `socket.rs`.
2. **Phase 2 (`runner-daemon` & `runner-app`):**
   - Coalesced `PendingClaim` slot on `Stream`, plus `requested_geometry`, `resumed_geometry`, and `claim_request`, and `stream.pending_claim.is_some()` in `Terminals::has_pending_attach()`.
   - Claim-scoped `route::Session` helper setting `Pending.delays_upgrade = true` only for claim-derived `Viewport` requests (leaving ordinary window-drag `Viewport` requests unblocked).
   - Handle `resumed: true` in both `Terminals::attach_result` and post-resume `Terminals::claim` (before replayed `Resized`) via no-op / claim-protected `Viewport`, never a cold `Attach(IfFree, resume: None)`; handle `session.queue(...)` locally in `attach_result`'s invalid-replay fallback so queue-full fails waiters/claims without dropping the route.
   - Drain `PendingClaim` on snapshot completion in `Terminals::message` via `session.request_claim(...)` (keeping real snapshots unmodified; the rare two-full-snapshot `Browser → None` overwrite is explicitly deferred out of scope).
   - `Queue::push -> bool` + `Queue::is_closed()`, closed-listener clamping of `stream.resync_pending` in `message` and `remove`, serving valid Snapshot 1 immediately in `Terminals::attach` for resync replacements (`!config.take_control && stream.resync_pending > 0 && stream.replay_valid && stream.snapshot.is_some() && !stream.reattaching`), protecting `stream.config` from incoming non-take attaches when `pending_claim`/`claim_request`/`resync_pending` is active, and non-destructive `Terminals::refused` for non-fatal claim refusals/timeouts on live streams.
   - Update `RemoteTransport::claim_if_free` and `Request::terminal_take_back` to write clamped/normalized geometry into `self.config` before issuing the RPC.
3. **Phase 3 (`runner-app` verification & tests):** Preserve `#1535` anti-loop invariants and verify split-tab convergence without assuming a fixed `IfFree`/`Viewport` order.
4. **Out of scope:** `runner-ios` companion edits (separate repo/PR), `#1563` UI banner unification, `runner-server` keepalive changes, wire protocol / IPC schema changes (`wire.rs`/`socket.rs`), and carrying separate ownership history across IPC for two-full-snapshot `Browser → None` overwrites.

## Validation & handoffs

- **Automated (`coder`):** Implement every automated test listed in `docs/features/1679-remote-auto-take-recovery.md` across `runner-terminal`, `runner-daemon` (including real `server.rs` + `SocketTransport` + `TerminalMirror` end-to-end tests), and `runner-app`. Run `cargo test --locked -p runner-terminal -p runner-daemon -p runner-app`, stress-loop every new/changed test that waits on daemon threads or sockets 20 times via `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` (reporting the exact command and count in handoff), plus `make clippy`, `cargo fmt --all -- --check`, `git diff --check`, and `python3 script/check-guide-translations.py`.
- **Code review (`reviewer`):** Review the unpushed commits before pushing; verify every invariant in the spec, including stress-loop evidence and no unintended `core-review` wire changes. Once clean on the final pushed head, add the `reviewed` label and post the reviewed commit SHA on PR #1803.
- **Live QA (`qa`):** After clean review, acquire `script/qa-lock acquire --timeout 540`, run the desktop two-client live checks in `docs/features/1679-remote-auto-take-recovery.md` on the same-Mac two-host relay fixture (two-client handoff via detach & dropped channel, resized Client B window before recovery, 2-pane split tab handoff, `REMOTE-TERM-09` & `REMOTE-TERM-12` no-steal/auto-take, `REMOTE-TERM-14` brief reconnect & forced resync; physical iPhone companion check stays explicitly marked out of scope for the paired `runner-ios` PR), record screenshot evidence in `docs/tests/runs/1679-remote-auto-take-recovery-mac.md`, clean up only QA-created enrollments/temp folders/sessions, and release `script/qa-lock release`.
- **PR handoff:** Fold this brief cleanly into the branch commits (no standalone brief commit), push to `fix/1679-remote-auto-take-recovery` to update PR #1803 (keeping `Refs #1679` since the paired `runner-ios` PR completes Root Cause 1), mark PR #1803 ready for review, swap labels from `no-behavior-change` + `risk-low` to `risk-medium` (+ `reviewed` from reviewer, and `needs-live-test` removed once the macOS two-client live checks pass and are recorded in the PR body), and drive CI green on both macOS and Windows.

## Authorization

Approved crew: `neon trio` (`coder`, `reviewer`, `qa`). The crew is authorized to commit on `fix/1679-remote-auto-take-recovery`, push to update PR #1803 (marking it ready for review after clean review and QA), and drive CI green. Do not merge; Jason reviews and merges.
