# Focus a newly opened remote terminal

[Bug #1734](https://github.com/yicheng47/runner/issues/1734) · Approved for implementation · 2026-12-16 · based on `main` at `04041d50`

## Expected behavior

From a focused terminal on a remote computer, press **⌘T** on macOS or **Ctrl+Shift+T** on Windows or Linux. When the new shell shows its prompt, type without clicking. The first character must reach the new shell exactly once. The previous terminal must receive nothing. If the user selects another pane or starts typing in a field during startup, that later choice wins.

## Investigation

The user reported that the new terminal opens without keyboard focus. Code inspection identifies a path that leaves the previous terminal focused. A live reproduction is still needed to establish where the first keystroke goes. The relevant desktop code is unchanged between `v0.22.0` and the inspected revision.

The client tracks the selected pane, control of the remote terminal and GPUI keyboard focus separately. Here is how they can diverge when opening B from A. All paths below are under `crates/runner-app/src/surfaces/`.

1. **Request B.** [New terminal](../../crates/runner-app/src/surfaces/start_chat/terminal.rs) builds a tab or fills the focused empty pane. [WorkspaceAction::shell](../../crates/runner-app/src/surfaces/front_page/actions.rs) starts the remote shell and places it in the host layout. The remote branch completes asynchronously, bypassing the local focus transition.
2. **Select B.** [apply_remote_completion](../../crates/runner-app/src/surfaces/remote_client/actions.rs) records the session and intended placement if navigation is still current. [Remote workspace sync](../../crates/runner-app/src/surfaces/remote_client/workspace/sync.rs) waits for that placement in the host overview, selects B’s tab and pane, and requests control. It leaves the window’s keyboard focus unchanged.
3. **Keep A attached.** The same sync path retains open terminals so switching back is fast. A’s focus handle can remain valid even while A is hidden. It never enters `dropped_terminal_focuses` in this case.
4. **Attach B.** `finish_attach_remote_pane` calls [restore_remote_terminal_focus_if_eligible](../../crates/runner-app/src/surfaces/windowing/mod.rs). The window treats root and chat focus as neutral. [allows_auto_terminal_focus](../../crates/runner-app/src/surfaces/remote_client/workspace/mod.rs) accepts an absent or dropped handle. A’s retained terminal handle fails that check. B can be visible and controlled while lacking keyboard focus.

[PR #1718](https://github.com/yicheng47/runner/pull/1718) handles an explicit [sidebar activation](../../crates/runner-app/src/surfaces/sidebar/activation.rs) by calling [focus_active_terminal](../../crates/runner-app/src/surfaces/chat/attachment.rs). That helper focuses the selected terminal immediately if attached, otherwise it moves focus to the visible chat until attachment. Creating B bypasses that step. [PR #1353](https://github.com/yicheng47/runner/pull/1353) governs control ownership, which can already be correct in this failure.

## Proposed fix

**Use the same focus handoff when the client activates its newly created shell.** Keep the protection against background attachments stealing focus.

- At launch, remember the originating window’s focus for this explicit shell start. Use the existing target, epoch, navigation and placement checks. Cover the shortcut, the command palette’s **New terminal** action and the [launcher’s terminal path](../../crates/runner-app/src/surfaces/start_chat/launcher.rs). Limit the change to foreground shell starts in a tab or pane.
- Trigger the handoff once, when sync consumes the matching `activate_session` and `activate_placement`. The action reply and the host overview can arrive in either order. A temporary host tab containing B is insufficient. Wait for the requested tab and pane.
- The [sync entry point](../../crates/runner-app/src/surfaces/remote_client/bridge.rs) has no `Window` argument. Use the initiating window’s existing handle to apply the accepted activation and recheck the destination in that callback. The [remote pane close path](../../crates/runner-app/src/surfaces/chat/close.rs) shows how to compare the original focus and target after asynchronous work. Keep the general auto-focus guard intact.
- Only hand off if B is still the selected session in the initiating window, the pane is primary, and focus is still at the launch source or a neutral location. Respect the existing window, dialog, picker and field guards. If B is already focused, do nothing. If B is still connecting, use `chat_focus` so A stops owning input. Let ordinary attachment restoration finish the handoff. Do not buffer or replay early keystrokes.
- Drop the request on superseding navigation, host change, conflicting placement, cancellation or failure. A late reply must never reclaim focus from another tab, a different split pane, the palette or a text field. A failed attachment must leave shortcuts usable. An explicit placement retry must reuse the staged shell.

Keep this in `runner-app`. Preserve background host updates, warm attachments, control arbitration, local terminal launches, mission drawers, tab placement and working directories. No new UI, protocol, daemon or storage changes are needed. Update the [English](../guide/reference/keyboard-shortcuts.md#navigation-and-creation) and [Simplified Chinese](../guide/zh-CN/reference/keyboard-shortcuts.md) shortcut guides with the click-free behavior.

## Verification

### Automated regression

First demonstrate the failure on the unmodified behavior. The existing [new-terminal test](../../crates/runner-app/src/surfaces/front_page/tests.rs) checks the requested folder and layout. Extend coverage through the host overview and terminal attachment using the [remote client tests](../../crates/runner-app/src/surfaces/remote_client/tests.rs). Follow `placed_starts_ignore_intermediate_tabs_and_activate_only_the_destination` for placement and `remote_tab_shortcuts_keep_keyboard_focus_across_first_attach_and_repeat_visits` for focus and transport assertions.

| Scenario | Required result |
| --- | --- |
| A owns keyboard focus. Start B and keep A attached. | Wait until B’s terminal focus handle reports `is_focused(window)` without any click or test-driven focus change. Type a single character through the window. The fake transport records that character exactly once for B and never for A. |
| Deliver the overview before the action reply, then reverse the order. Include an intermediate host tab. | Only the final placement gets focus. A ready B focuses immediately. A delayed B gets focus on attachment. |
| Select another tab before placement, or focus a sibling pane or palette while B attaches. | The newer selection or field keeps focus through the late completion and receives the marker. |
| Fail placement or attachment and retry. | No stale focus transfer, shortcuts remain usable, and retrying placement creates no second shell. |

Wait on observed state changes without sleeps. For new or changed tests that wait on real background work, run 20 filtered nextest stress iterations. Run `cargo test --locked -p runner-app`, workspace Clippy and formatting checks on the implementation.

### Live QA

Use the [same-Mac two-host relay fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) in the development app. Record the candidate, client and host builds, input destinations and screenshots in `docs/tests/runs/1734-remote-terminal-focus-mac.md`.

1. Extend the remote portion of [WS-CREATE-21](../tests/regression/workspace.md) with first-key checks. From a focused shell, create a standalone terminal with the shortcut and again from the command palette. Repeat in a focused empty split. Verify the expected location and type a distinct marker as soon as each prompt appears. Check the previous shell for stray input.
2. Open the palette or switch tabs while a shell connects. Verify the later choice retains keyboard input. Exercise the switching portion of [REMOTE-TERM-08](../tests/regression/remote.md) afterward to protect the behavior fixed in #1718.
