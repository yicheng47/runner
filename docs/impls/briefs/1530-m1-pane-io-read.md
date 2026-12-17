# 1530 PR A — Session list filters and terminal capture

Jason approved the neon trio for this mission on 2026-12-17. Work only in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1530-pane-io` on `feat/1530-pane-io`, the branch of draft PR [#1748](https://github.com/yicheng47/runner/pull/1748). The branch is based on `5fd62268`. Its first commit holds the reviewed spec and plan, and the commit after it holds this brief. `main` has since moved only in `files/` and `remote/`, so rebase only if GitHub shows a conflict. The root checkout stays on `main`.

## Problem and outcome

The CLI can report a session's status, but it cannot find sessions by project, mission, tab or name, or read what a terminal shows. This mission delivers tasks 1 and 2 of [#1530](https://github.com/yicheng47/runner/issues/1530): `runner session list` filters with caller-scoped access, and `runner session capture`. Both are read-only. The [spec](../../features/1530-pane-io.md) wins on every detail, and the [plan](../1530-pane-io.md) maps each task to code and tests. The write path (`send` and `send-key`, tasks 3 and 4) is PR B, a later mission.

## Read first

- The spec's Scope, "Find a session with `session list`", "Target a live session", "Access and input checks" (the read column and caller rules), "Capture", "Completion and errors" (read and reference rows), "Decisions" and "Verification" sections, and the plan's tasks 1 and 2 with its delivery table.
- `runner-cli`: `command/session.rs`, `command/cli.rs`, `command/shared.rs` (`resolve_prefix_rows`), `env.rs`, `client.rs` (generic `runner call` dispatch), `output.rs`.
- `runner-core`: `protocol/api.rs` (request macro), `pane_layout.rs` (`PaneLayout`, `MissionLayout`), `protocol/wire.rs` (limits).
- `runner-daemon`: `ops/session.rs`, `repo/node.rs`, `session/manager/terminal.rs` (`terminal_model`).
- `runner-terminal`: `terminal/model.rs` (actor FIFO), `vt/terminal.rs` (`format_selection`), and `ghostty_formatter_format_buf` in `vendor/libghostty-vt/include/ghostty/vt/formatter.h`.

## Deliverables

1. `runner session list` accepts `--live`, `--project`, `--mission`, `--tab` (including `here`) and `--search`, combined with AND, with the spec's human, `-q` and `--json` output. Without filters, output stays byte-identical to today's.
2. Caller scope follows the access matrix: a local operator sees eligible local sessions across projects; a crew member sees only its own mission's members and drawer shells; incomplete mission context is refused. Out-of-scope callers get no titles, data or suggested IDs, and generic `runner call` accepts no forged caller fields.
3. Target resolution rejects an empty or blank session or mission reference with exit 2. It matches an exact ID first, then a unique prefix, within the permitted live set, and refuses stopped, archived, remote, unknown and ambiguous targets. It sends the daemon the full ID and its `started_at`.
4. `runner session capture` supports `--history`, `--lines`, `--format plain|vt|html`, `--trim`, `--unwrap` and `--json`, and rejects `-q`. It reads one actor turn of the active screen and history without attach or snapshot paths. It formats through a capped variant built on `ghostty_formatter_format_buf` at the 8 MiB limit, rejecting overflow before building a reply. It rechecks liveness and `started_at` after the read and discards a stale result. Plain output goes to stdout unchanged.
5. CLI help, `runner help agents`, the bundled skill, the [Drive Runner from agents](../../guide/guides/drive-runner-from-agents.md) and [Sessions](../../guide/concepts/sessions.md) guides and their Simplified Chinese counterparts cover only these two commands. Regenerate the CLI reference with `make guide-cli`.

Non-goals: `send`, `send-key` and any write path; changes to `session/manager/`, `session/state/` or `daemon/server.rs`; OSC 133 scoping, streaming and remote targets. If deliverable 3 or 4 seems to need a change in those daemon paths, stop and report to the operator before making it.

## Validation and handoffs

Automated: the plan's tests for tasks 1 and 2, including an empty reference, a partial `BusContext`, forged `runner call` fields, a missing or stale drawer association, an oversized capture that leaves the daemon usable, and a capture racing stop and resume. Run `cargo test --locked -p runner-core -p runner-cli -p runner-daemon -p runner-terminal`, workspace Clippy and fmt. Apply AGENTS.md's stress-loop rule to new tests that wait on real background work, such as the stop/resume race.

Live checks (qa, macOS, development app), each tied to the change:

- **Target selection** (CLI-READ-01, CLI-REF-01): the spec's row, with "ambiguous prefixes produce no input" read as "produce no capture". This exercises the new filters and resolution against real layouts, splits, hidden members and stopped sessions.
- **Isolation, capture only** (CLI-IDENT-02): an owned member lists and captures its own mission's member and drawer shell, and is refused for another mission, a direct chat and an unrelated shell without leaking contents. The operator outside the mission reaches all three. Repeat one capture with **Keep running** after closing the window. This exercises caller scope and window independence.
- **Capture** (TERM-HISTORY-01, TERM-RENDER-02): the spec's row. It exercises formatting, history bounds, alternate-screen privacy and the promise that a capture leaves the viewer untouched.

The coder hands the candidate to the reviewer. The clean review goes to qa with any checks the review adds. qa records the candidate, commands, exit statuses and screenshots in `docs/tests/runs/1530-pane-io-mac.md`, and notes Windows and Linux as not run live.

## Pull request

Extend PR #1748 rather than opening another:

- Retitle it for the feature and rewrite the description around the implementation, keeping the A/B delivery note. Keep `Refs #1530`.
- Remove `reviewed` with the first implementation push; the crew's reviewer adds it again on a clean head.
- Replace `no-behavior-change` and `risk-low` with `risk-medium`, and keep the `core-review` label the workflow adds.
- Add `needs-live-test` until qa passes.
- Mark it ready for review once review is clean, qa has passed and CI is green.

Fold this brief into the implementation commit.

## Authorization

The neon trio (coder, reviewer, qa) may commit, rewrite and push `feat/1530-pane-io` with `--force-with-lease`, and edit PR #1748 as above. Stop at the open PR; do not merge.
