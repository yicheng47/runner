# Keep the UI responsive during local chat and shell launches (#1771)

## Mission and authorization

Jason selected `astra-trio` for [#1771](https://github.com/yicheng47/runner/issues/1771), part of [#1770](https://github.com/yicheng47/runner/issues/1770). Implement, independently review and live-test the change. Leave the result uncommitted for Jason. No commits, pushes, PR, merge or issue edits are authorized. Use a frozen patch with a SHA-256 digest for each handoff, including new files. Report the final candidate, checks, measurements, findings and gaps through Runner.

Use the existing branch `refactor/1771-local-launch-waits` at `90fd0583` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1771-local-launch-waits` with its own `target/`. The uncommitted edits to this brief and `docs/features/1770-gpui-responsiveness.md` are intentional mission inputs. Preserve them. Read `AGENTS.md` and Slice 2 of the spec. Work only on #1771.

## Coder

Before changing production behavior, measure the baseline against `90fd0583` in this worktree. Repeat the workload on the candidate with the same machine and profile. Record per-path daemon call counts, foreground waits, other-pane input latency and time to an input-ready target. Use a repeatable test harness for local measurements. Only QA launches the live app.

Trace local chat completion in `surfaces/start_chat/{launcher,launch}.rs`, including background and changed-target branches. Cover both shell callers in `start_chat/terminal.rs`, `front_page/actions.rs`, mission drawer creation and persistence in `mission_workspace/{drawer,state}.rs` and their session/node refreshes in `root/mod.rs` and `app_store.rs`. Follow success, partial success and error paths. Move blocking launch, persistence and refresh requests off GPUI's foreground thread. Preserve operation ordering, target identity, focus, attachment and error recovery. Keep production changes inside `runner-app`. Leave remote behavior, daemon contracts, UI, #1585, #818 and #1773 alone.

For each affected reply, prove unrelated foreground work completes while the reply is held and count zero blocking foreground waits. Test duplicate submits, selection changes, closed targets, reversed replies, timeout after dispatch and reconnect. Never retry an ambiguous mutation automatically, duplicate a session, steal focus or restore stale layout. Run `cargo test --locked -p runner-app`, `make clippy` and `make fmt-check`. Follow the repo's wait and nextest stress rules for tests with real background work. Keep timing thresholds out of CI.

## Review and QA

Reviewer waits for the coder's frozen candidate. Check the before/after evidence, all foreground follow-ups, concurrency tests and recovery invariants. After clean review, coder hands the same candidate to QA. Route fixes back through review before retesting affected cases.

QA uses the development app under the shared QA lock and project isolation rules. Check only the affected parts of `WS-CREATE-01` and `WS-CREATE-15` for a local chat and terminal tab replacing the launcher once, `WS-PANE-01` for split and empty-pane placement, and `WS-DRAWER-01` for mission shell identity, cwd and persistence after reopening. Exercise input in another pane and switching away mid-launch. Verify the intended session becomes usable without moving focus back or overwriting newer state. Record candidate digest, evidence, failures, retries, cleanup and platform gaps in `docs/tests/runs/1771-local-launch-waits-mac.md`. Report any unverified behavior explicitly.
