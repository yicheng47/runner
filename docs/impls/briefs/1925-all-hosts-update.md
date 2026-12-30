# #1925 — Keep local Runner updates usable in All Hosts

Work on the existing branch `fix/1925-all-hosts-update` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1925-all-hosts-update`, based on `origin/main` at `0eb95c7cf`. Read `AGENTS.md` and [#1925](https://github.com/yicheng47/runner/issues/1925).

## Fix

Windows Nightly showed a clickable download icon that did nothing with a remote chat selected in All Hosts. In the shared desktop UI, `surfaces/app_shell/sidebar.rs` shows the local update icon in All Hosts, but `surfaces/update_ui.rs` rejects remote workspaces on click, when opening Ready automatically and when rendering the popover. Use the existing `NativeRoot::is_single_host_remote()` distinction consistently across those paths. Keep the current design, local updater and single-host behavior. Update the English and zh-CN guide text on local updates in All Hosts.

## Verification

- Coder adds focused GPUI regression coverage with an active remote workspace and All Hosts selected. Exercise the actual icon, local updater state, both Ready paths and Settings fallback. Preserve the single-host remote exclusion and existing local behavior. Run the runner-app tests, workspace Clippy, formatting and guide checks. Apply the repo stress rule where applicable.
- Reviewer checks the unpushed candidate for consistent host scope, focus and local routing. Hand the clean SHA and selected checks to QA.
- QA combines the relevant parts of SET-UPDATE-06 and REMOTE-WIN-07 on the same-Mac two-host relay fixture under the QA lock. Use child-only `RUNNER_DEV_UPDATE_AVAILABLE=9.9.9:<state>` in the development client. This exercises shared UI without installing anything. Record the candidate, results, screenshot evidence and platform limits in `docs/tests/runs/1925-all-hosts-update-mac.md`.

1. With a remote chat active in All Hosts, click Available. Verify one local preview download progresses without switching chats. Ready opens automatically in the initiating window without taking terminal focus. Dismiss it, click the Ready icon to reopen it, and verify dismissal restores focus.
2. With the same remote selection, click Failed and manual-only Available. Both must open local Settings → Updates. Back returns to the remote workspace.
3. With an update visible, switch to a single-host remote view and verify the icon and popover are hidden. Return to This computer and verify the local action still works.

## Authorization

Jason approved the neon trio to fix #1925. Commit on this branch, fold the brief into the implementation commit, and after clean review and QA push and open a non-draft PR against `main` with `Fixes #1925`. Drive CI green on macOS and Windows and report the PR and validation. Stop before merge.
