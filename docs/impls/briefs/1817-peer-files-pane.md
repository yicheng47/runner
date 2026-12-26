# Implement the peer Files pane in PR #1831

Use the existing branch `feat/1817-peer-files-pane` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1817-peer-files-pane` with its own Cargo target. Continue [draft PR #1831](https://github.com/yicheng47/runner/pull/1831) for [#1817](https://github.com/yicheng47/runner/issues/1817). At handoff the base is `9f18469d` and the published draft head is `9dd030d0`. The next local commit contains this brief and the independently reviewed spec. Start from that local HEAD.

Read [the reviewed spec](../../features/1817-peer-files-pane.md) in full. It governs behavior and verification, including the shortcut refinements. The PR description still describes the original draft. Use `runner/desktop/specs/1817-right-activity-bar.pen` in `YeelinksCo/yeelinks_design` for visual detail: boards `yvm6g`, `qDFj6` and `F9KPhx` at `1b4dbe0`, and Settings frame `akGO2` on board `fSpSu` at `135497a` (**Settings → Extensions → Files**, including **Diff layout** `Q4DAWZ`). Verify the design revision before using the local copy. The pinned file is also available read-only through the GitHub contents API.

## Outcome

Let people review files and changes beside an agent, move or maximize the review, and return to work without losing their place. Follow the spec's four implementation steps.

1. Preserve the distinction between launchers, sessions and Files throughout pane operations, sidebar and daemon cleanup. Persist root, optional tree filter and navigator. Prove the last session can disappear without losing Files.
2. Keep remote terminals usable and protect host-only panes on mixed tabs, including older client writes, sidebar ordering and project deletion. Preserve Mission and archived-chat rails.
3. Reuse the unified viewer, with one review per checkout per tab, explicit focus and hide/close rules, passive-window and narrow fallbacks, and shared checkout status without diff work for badges.
4. Finish the title chip, Split menu, B2 launcher, preview links, shortcuts, settings (**Settings → Extensions → Files** per `akGO2` at `135497a`, replacing the retired **Right sidebar** group / **Panel** destination and global `showSidePanel` while routing old `side-panel` links to **Files**, preserving explicit `filesView` / `changesView` / viewer / editor prefs on upgrade, mentioning diffs in Viewer Font description, adding the shared **Diff layout** `Unified | Split` row backed by `changesDiffMode`, and keeping **General → File links** with its File tree-off editor fallback), translations and the spec's named bilingual guide and regression updates.

## Handoffs and validation

- Coder follows the spec's automated matrix for core, daemon, companion, file service and app. Run scoped crate tests, workspace Clippy, formatting and guide checks. Use the required 20-run nextest stress checks for tests waiting on real background work. Hand the unpushed commit and evidence to reviewer.
- Reviewer checks the candidate against the spec and the actual callers, especially positional slot integrity, host writes, root and watch lifetimes, focus, shortcut availability and launch races. Name required live checks in the clean review.
- QA takes the reviewed candidate and the shared QA lock. Run all six targeted groups in the spec under Verification in the macOS development app, including the same-Mac two-host relay fixture. Record outcomes, screenshots, candidate and retries in `docs/tests/runs/1817-peer-files-pane-mac.md`. Return failures for fixes, delta review and affected retests. Report any blocked required checks explicitly.

## Authorization

Jason approved the three-member `neon trio` to implement, review, validate, commit and push this branch and complete the existing draft #1831. Fold the local brief into implementation history. After clean review and QA, update that PR in place with `Fixes #1817`, actual scope, evidence and applicable labels (expect `risk-high`, retire the draft's `risk-low` and `no-behavior-change`), mark ready, drive CI green and stop before merge.
