# #1848 · Keep single-role split tabs under Roles

Work in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1848-split-role-tabs` on `fix/1848-split-role-tabs`, based on `origin/main` at `fba8a2191f8d61ee7729e8c3bc7da0e5468e0cc1`. Follow [#1848](https://github.com/yicheng47/runner/issues/1848) and the [approved spec](../../features/1848-split-role-tabs.md). The spec governs behavior. Option A in `runner/desktop/specs/1848-split-role-tabs.pen` governs the row. Board `piudo` uses `zwJ6h` for the grouped split and `fo47y` for a mixed-role tab.

## Scope

Start with `crates/runner-app/src/surfaces/sidebar/roles.rs` and `roles_tests.rs`. Reproduce the empty split leaving Roles. Replace the single-pane assumptions in both the sidebar row and pin checks with one consistent membership decision. Exercise transitions in both directions, preserving the same tab, selection, stored pin and linked missions. Audit `active.rs`, `menus.rs`, `rows.rs` and `drag.rs` for callers. Keep the existing split icon. Exclude unrelated smoke findings, daemon and protocol work.

## Deliverables and verification

Implement the approved behavior, matching local and remote tests, English and Chinese Roles guides and relevant workspace regression updates. Run the runner-app suite, workspace Clippy, formatting and guide translation check. Follow the stress rule for any test that waits on real background work.

After independent review, QA should use the reviewed development candidate and the cases in the spec. Split right and down to verify grouping and role counts. Add and remove a second role to verify section transitions and saved pins. Compare actual input destinations for header, row and numbered shortcut to catch focus regressions. Check folded groups, linked missions, drag and pin restrictions, Projects and Roles off, then repeat the affected cases on a single remote host and verify All Hosts is unchanged. Use the same-Mac two-host fixture. Record evidence in `docs/tests/runs/1848-split-role-tabs-mac.md` including failures and retries.

## Authorization

Jason approved Neon trio (coder, reviewer and QA) to implement #1848, commit and push this branch and open a pull request against `main` with `Fixes #1848`.
