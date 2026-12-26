# #1849 — Files shortcuts and pane header spacing

Work on `feat/1849-pane-shortcuts-and-spacing` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1849-pane-shortcuts-and-spacing` with a private target directory. The base is origin/main at 6eaa952a. Read AGENTS.md and [the spec](../../features/1849-pane-shortcuts-and-spacing.md). Jason approved this Neon trio for both changes in one PR.

Use the design in `runner/desktop/specs/1849-pane-shortcuts-and-spacing.pen` at c4a4ebf in YeelinksCo/yeelinks_design, board e5b0N3. A local export is `/tmp/runner-1849.KxLuVw/e5b0N3.png`. Preserve the existing split/menu behavior.

- **Coder**. Remove the sidebar shortcut from live tabs at binding resolution, including effective remaps. Keep it in missions and archives. Keep the live palette action without a shortcut hint. Regroup Keyboard shortcuts in both locales and tighten the gap between header actions per option A. Update the guides, regression cases and tests. Run the spec's checks before handing the local candidate to reviewer.
- **Reviewer**. Check that a live terminal actually receives otherwise unbound keys, context-specific hints and rebindings are correct, and the spacing change preserves hit targets and tip placement. Review the local diff and name the scoped live checks from the spec. Verify the published head independently.
- **QA**. Run the selected live macOS cases only after clean review and with the shared QA lock. Use a verified isolated dev home and endpoints on every launch or reactivation. Avoid activating a second wrapper in the normal dev home. Only use your own fixtures. Append evidence to the run record, report any blocked cases, restore temporary changes and release the lock. Send failures back for fixes, review and affected retests.

Fold the spec and brief into implementation history. After clean review and QA, push this branch, open a ready PR against main with Fixes #1849 and Refs #1846, keep labels and evidence current, verify the published review and drive CI green. Report the PR and any outstanding issues in the mission feed. Stop before merge.
