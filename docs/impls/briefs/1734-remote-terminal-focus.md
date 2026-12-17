# 1734 — Focus a newly opened remote terminal

Jason approved the astra-trio for this mission on 2026-12-16. Work only in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1734-remote-terminal-focus` on `fix/1734-remote-terminal-focus`, the branch of draft PR [#1735](https://github.com/yicheng47/runner/pull/1735). The branch has been rebased onto `main` at `b57baab7` to resolve a `docs/features/README.md` conflict, so its local history differs from the pushed one: the spec commit is now `01040ab2`, and the commit after it holds this brief and the spec's approval. Push with `--force-with-lease`. The root checkout stays on `main`.

## Problem and outcome

On a remote computer, **New terminal** (⌘T, Ctrl+Shift+T, the palette's **New terminal** or the launcher's terminal path) opens a shell that is visible and controlled but has no keyboard focus. The [spec](../../features/1734-remote-terminal-focus.md) traces it to the previous terminal staying attached: its live focus handle fails `allows_auto_terminal_focus`, so attachment never restores focus to the new shell. The fix extends #1718's focus handoff to foreground shell creation, triggered once when sync consumes the matching activation, and leaves any later user choice alone. The spec wins on every detail. The diagnosis comes from reading the code, with no live reproduction yet: if the first automated test cannot reproduce the failure on unmodified code, stop and report to the operator before changing behavior.

## Read first

- [The spec](../../features/1734-remote-terminal-focus.md), whole.
- Under `crates/runner-app/src/surfaces/`: `windowing/mod.rs` (`can_auto_focus_remote_terminal`, `restore_remote_terminal_focus_if_eligible`), `remote_client/workspace/mod.rs` (`allows_auto_terminal_focus`, `dropped_terminal_focuses`), `remote_client/workspace/sync.rs` (`activate_session` / `activate_placement`), `remote_client/actions.rs` (`apply_remote_completion`), `remote_client/bridge.rs`, `chat/attachment.rs` (`focus_active_terminal`), `chat/close.rs`, `sidebar/activation.rs`, `start_chat/terminal.rs`, `start_chat/launcher.rs`, `front_page/actions.rs`.
- Tests: `front_page/tests.rs` (the new-terminal test) and `remote_client/tests.rs` (`placed_starts_ignore_intermediate_tabs_and_activate_only_the_destination`, `remote_tab_shortcuts_keep_keyboard_focus_across_first_attach_and_repeat_visits`).

## Deliverables

1. An explicit foreground remote shell start records the initiating window's focus with the existing target, epoch, navigation and placement checks, for the shortcut, the palette and the launcher.
2. When sync consumes the matching activation for the requested tab and pane, whichever of the action reply and the host overview arrives first, the initiating window hands focus to B once. It focuses B if B is attached, and otherwise moves focus to `chat_focus` so ordinary attachment restoration finishes the job. It does nothing if B already has focus, or if the user has since moved to another tab, pane, the palette or a field. The general auto-focus guard stays as it is.
3. The request is dropped on superseding navigation, host change, conflicting placement, cancellation or failure. A failed attachment leaves shortcuts usable, and an explicit placement retry reuses the staged shell.
4. Update the English and Simplified Chinese keyboard-shortcut guides with the click-free behavior.

Non-goals, as the spec says: nothing outside `runner-app`; no UI, protocol, daemon or storage changes; no buffering or replay of early keystrokes; and no change to background host updates, warm attachments, control arbitration, local terminal launches, mission drawers, tab placement or working directories.

## Validation and handoffs

Automated: show the failure on unmodified code first, then cover the spec's four regression scenarios with window focus checked by `is_focused(window)` and input destinations checked on the fake transport. Also run `cargo test --locked -p runner-app`, workspace Clippy and fmt. Apply AGENTS.md's stress-loop rule to any new or changed test that waits on real background work.

Live checks (qa, macOS, on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos)), each tied to the change:

- **Baseline:** on the base build `b57baab7`, run the shortcut case from a focused remote shell once, and record where the first keystroke goes. This is the issue's missing live reproduction. If it does not reproduce, record that and continue.
- **WS-CREATE-21, remote portion, plus first-key checks:** do this on the candidate. Create a standalone terminal with the shortcut, then again from the palette, then once more in a focused empty split. Type a distinct marker as soon as each prompt appears. It must land once in the new shell and never in the previous one. This exercises the new handoff on each entry path.
- **Navigation away:** open the palette or switch tabs while a shell connects. The later choice must keep keyboard input. This checks that a late completion cannot take focus.
- **REMOTE-TERM-08, switching portion:** this protects #1718's tab-switch focus, which shares the restoration path.

The coder hands the candidate to the reviewer. The clean review goes to qa with any checks the review adds. qa records the candidate, client and host builds, input destinations and screenshots in `docs/tests/runs/1734-remote-terminal-focus-mac.md`.

## Pull request

Extend PR #1735 rather than opening another:

- Retitle it for the fix and rewrite the description around the implementation.
- Change `Refs #1734` to `Fixes #1734`.
- Replace `no-behavior-change` and `risk-low` with `frontend-only` and `risk-medium`.
- Add `needs-live-test` until qa passes.
- Mark it ready for review once review is clean, qa has passed and CI is green.

Fold this brief into the implementation commit.

## Authorization

The astra-trio (coder, reviewer, qa) may commit, rewrite and push this branch with `--force-with-lease`, and edit PR #1735 as above. Stop at the open PR; do not merge.
