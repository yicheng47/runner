# 1530 PR B — Checked terminal input: send and send-key

Jason approved the neon trio for this mission on 2026-12-17. Work only in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1530-pane-input` on `feat/1530-pane-input`, cut from `origin/main` at `8a3a5648`. Its first commit holds this brief. PR A ([#1748](https://github.com/yicheng47/runner/pull/1748)) is merged, so its list filters, scoped access and capture are on the base. The root checkout stays on `main` and has someone else's uncommitted docs edits; leave it alone.

## Problem and outcome

The CLI can find and read a live terminal but cannot type into one. This mission delivers tasks 3 and 4 of [#1530](https://github.com/yicheng47/runner/issues/1530): `runner session send` (text paste, or exact bytes with `--raw --stdin`) and `runner session send-key`. Each call makes at most one checked, acknowledged write. The [spec](../../features/1530-pane-io.md) wins on every detail and its three decisions are settled. The [plan](../1530-pane-io.md) maps tasks 3 and 4 to code and tests.

## Read first

- The spec from "Target a live session" to "Completion and errors" (skip "Capture"), then "Verification" and "Decisions". The plan's tasks 3 and 4 and "Verification and delivery".
- `runner-daemon`: `ops/session/pane_io.rs`, `daemon/server.rs` (input thread and the `wire::INPUT` arm), `session/manager/{input_writer,output,terminal,bookkeeping}.rs`, `session/state/mod.rs`.
- `runner-terminal`: `mappings.rs`, `terminal/model.rs`, `input_state.rs`. `runner-cli`: `client.rs`, `command/{cli,session,shared}.rs`.

## Code facts to build on

- `resubmit` in `bookkeeping.rs` is the closest precedent for admission: it checks the gate, generation, tickets and input revision, then uses `push_when_idle` without waiting. `inject_direct_stdin` is the wrong base for CLI writes: it waits on the delivery gate, and turns `Written::Overdue` into success.
- `PendingWrite::wait` returns the same `Err` for a write that never started and for one already in the PTY when the sink failed or `close()` ran. Only a write known not to have started is `refused`. Every other error after admission is `unknown`.
- Desktop frames pass through the unbounded `input_tx` channel in `server.rs` before `desktop_input` adds them to `TerminalInput.queued`. The existing counter misses that first stretch, so count from the connection reader's acceptance and release the count on every exit, including errors and disconnects.
- `draft_hold` drops a screen-observed draft after `OBSERVED_DRAFT_HOLD_CAP`. The empty-composer check needs the underlying draft state, not that hold.
- `TerminalModel::mode()` returns empty flags when the actor is gone. Add a fallible read.
- `encode_paste` silently strips ESC, so reject disallowed controls before calling it.
- `verify_capture_target` lets a mission caller reach members as well as drawer shells, and its messages say "capture". Writes need a drawer-only rule for mission callers. Share its checks rather than copying them.
- `SocketClient::invoke` maps any error on a closed transport to `NotRunning` (exit 3). For a dispatched write, a disconnect, a client timeout and an undecodable reply are all `unknown`, exit 1.

## Deliverables

1. `runner session send <session> <text>`, `--stdin` and `--raw --stdin`, with the spec's input validation and 1 MiB limit, enforced by both the CLI and the daemon. Raw bytes are never decoded as UTF-8. Text uses the target's bracketed-paste mode and never appends a submit key.
2. `runner session send-key <session> <key>`, parsed fully before any write and encoded through `classify_key` and `encode_key` with the target's current modes, matching desktop bytes.
3. One admission path for both verbs, applying the spec's access matrix and its rules for all targets, managed agents, text and raw input, explicit keys and shells. It refuses at once instead of waiting, and rechecks process (`started_at`), controller, input state and modes as the write is admitted. It never takes control, and never holds a controller or session lock while waiting on the PTY.
4. Results as the spec defines: `written` only for `Written::Done`, a leading `refused` or `unknown` on stderr, empty stdout on failure, the exit codes in its table, `--json` and `-q`. Never retry. Never echo input in diagnostics, logs, telemetry or events.
5. CLI writes count as user input for draft and inbox tracking, in order with admission, so inbox delivery cannot race the echo. A refused write changes no draft and leaves no hold.
6. CLI help, `runner help agents`, the bundled skill, the [Drive Runner from agents](../../guide/guides/drive-runner-from-agents.md) and [Sessions](../../guide/concepts/sessions.md) guides and their Simplified Chinese counterparts. Regenerate the CLI reference with `make guide-cli`.

Non-goals: changing desktop typing's asynchronous path beyond the pending count, changing router delivery policy, remote targets, new UI, waiting or streaming, and #1667. If a deliverable seems to need a redesign of desktop transport, the delivery gate or the router, stop and raise it with `runner ask --human` and the simpler alternative.

## Validation and handoffs

Automated: every test the plan lists for tasks 3 and 4 and the spec's closing paragraph under "Verification", including an overdue write, a stop during a write in flight, a reply lost after the PTY took the bytes (exit 1 and exactly one write), desktop input paused in the server handoff, bracketed paste switched off before admission, a controller change, a replaced process, forged `runner call` fields, and a healthy sibling beside a stalled writer. Assert bytes at the PTY writer on every platform, and raw child equality on macOS and Linux only. Existing desktop input, delivery and resubmit tests must pass without weakened assertions. Run `cargo test --locked -p runner-core -p runner-cli -p runner-daemon -p runner-terminal`, workspace Clippy and fmt, and apply AGENTS.md's 20-run stress rule.

Review focus: lock order, the gap between check and write, `refused` versus `unknown`, and regressions in desktop typing and inbox delivery.

Live checks (qa, macOS, development app). Run these rows of the spec's Verification table, using Claude Code on an inexpensive model at low effort. Any pi check uses DeepSeek only.

- **Isolation** (CLI-IDENT-02) with both write verbs, including one write under **Keep running**, plus the ambiguous-prefix case from **Target selection**: a wrong target would type into someone else's session.
- **Paste and raw writes** (TERM-INPUT-01), **Draft protection** (MIS-DRAFT-01, scoped as the row says) and **Key encoding** (TERM-INPUT-09): these exercise the new write path and its effect on drafts and held notices.
- **Ownership and lifecycle** (REMOTE-TERM-03) on the same-Mac two-host relay fixture: control and process replacement are checked at admission.
- Desktop typing and paste in an owned agent and an owned shell still arrive once and in order, because the pending count touches that path.

The coder hands the candidate to the reviewer. The clean review goes to qa with any checks it adds. qa appends this run to `docs/tests/runs/1530-pane-io-mac.md`, keeping evidence of refused and uncertain writes, and notes Windows and Linux as not run live.

## Pull request

Open one PR against `main` with `Fixes #1530`, labelled `risk-high`, and `needs-live-test` until qa passes. Keep the `core-review` label the workflow adds. Say in the description which core paths changed and why, since Jason reviews them closely. Fold this brief into an implementation commit. No co-author trailers.

## Authorization

The neon trio (coder, reviewer, qa) may commit, push `feat/1530-pane-input` (with `--force-with-lease` after rewrites) and open the PR. Stop at the open PR with CI green; do not merge.
