# #1829 — Keep Codex chat names across resume

[Issue #1829](https://github.com/yicheng47/runner/issues/1829) reports 12 lost manual names after resuming Codex chats. Eleven chats showed the same label while their thread IDs and histories remained distinct. The reporter did not capture the startup titles. Whether Orca contributed is unknown.

## What goes wrong

Runner stores the user's name in `title` and the agent's topic in `live_title`. Resuming the same thread preserves both. By design, a new agent topic supersedes the Runner name in a chat ([#1442](https://github.com/yicheng47/runner/pull/1442)). A temporary project label can look like a new topic and erase the user's name before the original topic returns.

A replay through Runner's title parser and the resume and title SQL reproduced this with two chats named `API review` and `UI review`. From a working directory of `/tmp/demo/api` in repository `demo`, a saved `Review | demo` followed by `demo` and then `Review | demo` cleared both names. A long project name truncated by Codex can do the same. The issue's SQL-only `Starting` example bypasses the parser, which already ignores that status.

## Expected behavior

- Request `tui.terminal_title=["activity","thread-title"]` for Codex. Omit the project name on new launches and resumes. Keep TRAE's existing title configuration even though it currently shares the constant.
- On the first resume after upgrading, recognize the same topic without its previous project suffix. For example, when the stored topic is `Review | demo` and the incoming topic is `Review`, keep `API review` and `UI review` distinct. Repeated resumes must still work. Preserve meaningful separators within topics and avoid treating arbitrary prefix matches as equivalent.
- Keep the latest-name-wins behavior. An unrenamed chat follows the provider. A genuinely different topic, including a new `/rename` immediately after resume, supersedes the Runner name. A later Runner rename takes precedence until a new topic arrives. Preserve thread identity and history.
- Leave other runtimes, mission member naming and shell behavior unchanged. No new settings, schema migration, startup timer or blanket suppression of the first title. Codex gives Runner no reliable manual versus automatic origin for a changed name. This fix addresses project labels and unchanged topics.

Update the rename guidance in `docs/guide/guides/chats-and-windows.md` and its zh-CN counterpart. No new UI is needed.

## Verification

Automate the transition from an older saved topic, including a nested working directory and a truncated project name. Test unchanged replay, a real subsequent rename, a meaningful separator, and launch arguments for Codex and TRAE. Verify the activity fallback still handles the new title shape.

For live macOS QA, use the Codex portion of RT-TITLE-03 and two disposable direct chats in a Git subdirectory. Confirm automatic naming, give both the same provider topic and different Runner names, stop and resume, then verify both names in the sidebar, pane headers and session metadata. Use `/rename` in one chat before a new turn, verify only that chat changes, then resume again to check persistence. Record the session IDs, thread keys and title fields before and after using only the test chats.
