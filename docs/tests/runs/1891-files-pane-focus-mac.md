# #1891 · Pane shortcuts in Files on macOS

## 2026-12-28 · Automated reproduction

On macOS 26.6.2, the GPUI split test on the original code selected the Files pane but left its visible preview without keyboard focus when the window narrowed. Sending the return shortcut left the Files pane selected instead of the shell. With the tree visible, the same round trip worked.

With the fix, `peer_files_split_launcher_click_search_syncs_focus_and_cmd_t_fills_inherited_folder` passed 20 of 20 nextest stress iterations. It sends both pane shortcuts through the platform keymap with the tree visible, hidden by the narrow layout and hidden manually. It checks the selected pane and keyboard focus on entry and on return to the attached shell.

The first full `runner-app` run had 2,443 passes, two ignored tests and one failure. `peer_files_lifecycle_watch_release_and_narrow_split_diff_maximize` exposed a GPUI panic when Split requested maximization during a viewer update. The focus path tried to read that same viewer. The revised callback defers the request until the update finishes and checks that the same tab is active. The shortcut and maximize tests then both passed 20 of 20 nextest stress iterations.

The full `cargo test --locked -p runner-app` rerun passed with 2,489 tests passing and four ignored. Workspace and updater Clippy, formatting and the guide translation check passed.

## 2026-12-28 · Review follow-up

The Git settings test reproduced both findings on the first PR revision. With the Changed filter selected, ⌘[ left the Files pane selected. After mounting the focus handle on the Changed list, that round trip passed, but disabling File tree still sent focus to the hidden tree instead of Changes. Pane focus now uses the same navigator selection as rendering.

The shortcut, Git settings and narrow diff maximize tests passed 20/20 nextest iterations together. The Git test covers a populated Changed list, fallback in both directions when one navigator is disabled, and the case where neither navigator is enabled.

The revised code passed the full app suite again with 2,489 passed and four ignored. Both Clippy passes, formatting and guide translation checks also passed.

## 2026-12-28 · Rebase after #1900

[The previous Windows run](https://github.com/yicheng47/runner/actions/runs/52229351997/job/161513769478) failed both attempts at the CLI hook transport test with a timeout. This PR leaves that test and the CLI unchanged.

The rebase uses #1900’s existing preview focus handling, per-tab Files pane history and deferred maximize callback. The remaining changes cover the Changed filter, unavailable navigators and the originating tab check when maximizing a diff.

All three targeted tests passed together for 20 iterations. The full app suite passed with 2,498 tests passing and four ignored, including all three multi-pane tests from #1900. Workspace and updater Clippy, formatting and guide translation checks passed.

## Pending live checks

- [WS-PANE-02](../regression/workspace.md) · In a local split with a shell and Files, use ⌘] and ⌘[ in both directions, first with no document and then with a document beside the tree. Check that focus moves to the visible navigator and back. Type into the shell without clicking to verify keyboard focus follows the highlighted pane.
- [WS-FILES-13](../regression/workspace.md) · Open a file link in Runner preview with the tree hidden, then repeat in a split narrow enough to show only the document. Cycle into Files and back with the same shortcuts. Verify the preview receives focus, the file stays open, the tree stays hidden and the shell takes input immediately.
- In a Git checkout, try the Changed filter and then turn off File tree while leaving Changes enabled. Verify that the visible list receives focus and the return shortcut works. Repeat with the opposite setting and with Files disabled, then restore the original settings. These cases check that an unavailable navigator cannot trap keyboard focus.
- [WS-CHANGES-06](../regression/workspace.md) · With a narrow diff open in Changes and the list hidden, repeat the round trip. Select Split and verify that the pane maximizes. Restore the split tab and check that pane cycling still works. This covers the maximize callback that refocuses the viewer.
