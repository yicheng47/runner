# Mission Brief: #1894 — Multiple Files panes per checkout in a split tab

## Starting point

- **Issue:** [#1894](https://github.com/yicheng47/runner/issues/1894)
- **Branch:** `feat/1894-multiple-files-panes`
- **Base revision:** `origin/main` (`6198942661013413d1ee340537794a78476fa4b1`)
- **Destination worktree (Mac-Studio):** `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1894-multiple-files-panes`
- **Parallel isolation:** Keep the root checkout on `main`, use this worktree's own `target/` (never share `CARGO_TARGET_DIR`), and do not touch sibling in-flight worktrees on Mac-Studio (such as `#1745`).

## Problem and outcome

Under `#1817`, a live local tab allows at most one Files pane per checkout, so splitting a pane and choosing **Files** collapses the empty split leaf back to the existing Files pane, **Split → Files** on a Files pane switches its navigator in place, and the checkout picker refuses to open a checkout already shown in a sibling Files pane.

Remove that single-pane-per-checkout placement restriction in `runner-app` per the authoritative spec `docs/features/1894-multiple-files-panes.md`. Explicit splits (`SplitLauncher` → Files/Changes, **Split → Files / Changes** from an existing Files pane, and the checkout picker) open or switch to an additional Files pane for the same checkout. Tab-level shortcuts (`⇧⌘E`, `⇧⌘G`, `⇧⌘O`), dirty title chips, terminal file links, **Split → Files / Changes** from a session pane, and `⌘/` target the most recently focused matching Files pane, with stacked per-pane hide/restore. No new UI chrome or Pencil changes are part of this task.

## Read first

- `docs/features/1894-multiple-files-panes.md` (authoritative spec)
- `docs/features/archive/1817-peer-files-pane.md` (baseline `#1817` contracts to preserve outside the changed placement/targeting rules)
- `crates/runner-app/src/surfaces/panes/files_placement.rs` (`find_open_files_pane_by_key`, `decide_direct_files_pane_action`, `decide_files_placement`, `decide_peer_root_selection`)
- `crates/runner-app/src/surfaces/panes/files_pane.rs` (`PeerFilesManager`, `PeerFilesOrigin`, `open_peer_files_with_guard`, `complete_open_peer_files`, `hide_peer_files_pane`, `close_peer_files_pane`, `apply_resolved_batch`)
- `crates/runner-app/src/surfaces/panes/tree.rs` (`SplitMenuAction::Files | SplitMenuAction::Changes`)
- `docs/guide/guides/chats-and-windows.md` and `docs/guide/zh-CN/guides/chats-and-windows.md`

## Deliverables and boundaries

1. **Explicit splits open an additional Files pane:**
   - `PlacementOrigin::SplitLauncher` (`ShowFiles`, `ShowChanges`, `SearchFiles`): fill the invoking empty split leaf in place instead of collapsing it when another Files pane for the same checkout is already open; preserve separately hidden panes when an open pane already exists, and restore the most recently hidden pane when none is open.
   - **Split → Files / Changes** clicked on an existing Files pane: split right `50/50` to open a fresh Files pane for that checkout/tree filter (falling back to standalone tab when `split_decision` blocks or the tab is passive). Keep the Files pane header's segmented **Files | Changes** switch switching that pane in place.
   - `decide_peer_root_selection`: allow switching a Files pane to a checkout already open in another Files pane in the same tab (`UpdatePaneRoot`).
2. **Most-recently-focused targeting & stacked `⌘/` hide/restore:**
   - Track per-tab Files pane focus recency in `PeerFilesManager` across focus, click, open, split, and restore, pruning on close/hide/reconcile/release.
   - Target the most recently focused open Files pane for `(tab_id, checkout)` on tab-level shortcuts (`⇧⌘E`, `⇧⌘G`, `⇧⌘O` from session panes), dirty chips, terminal links, **Split → Files / Changes** from session panes, and `⌘/` (falling back to leaf order when no recency is recorded). Keep keyboard/palette shortcuts invoked while focused in a Files pane operating on that focused pane.
   - Change `PeerFilesManager.hidden` to a LIFO stack per `(tab_id, HiddenCheckoutKey)` (preserving order on provisional→resolved promotion) so `⌘/` hides and restores one pane at a time without clobbering sibling open or hidden panes. Keep `⌘/` a no-op on Files-only tabs. Ensure closing one open Files pane (`×` / `⌘W`) does not evict separately hidden panes.
3. **Guide parity:** Update `docs/guide/guides/chats-and-windows.md` and `docs/guide/zh-CN/guides/chats-and-windows.md` to reflect multiple Files panes per checkout and MRU targeting; verify with `python3 script/check-guide-translations.py`.
4. **Non-goals:** No new pane type, no new buttons or context-menu actions (no "Open in Split"), no changes to Mission or archived-chat rails, no remote Files editing, and no `runner-core` layout schema or daemon protocol changes (PR should qualify as `frontend-only`).

## Validation and handoffs

- **Coder:** Implement in `runner-app`, update affected `#1817` tests and add unit + visual tests in `files_placement.rs` and `files_pane_tests` covering every deliverable above. Run `cargo test -p runner-app`, `make clippy`, `cargo fmt --all -- --check`, `python3 script/check-guide-translations.py`, and `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` on every new or changed test waiting on real background work (report the exact filter and pass count in handoff). Fold this brief into implementation commits before final push.
- **Reviewer:** Review code, spec adherence, focus-recency edge cases, hidden-stack provisional/alias resolution, no-foreground-FS invariants, and test stress-loop compliance. Add `reviewed` on the clean head commit and name the live QA checks for `qa`.
- **QA:** After clean review, acquire `script/qa-lock acquire --timeout 540` (serializing cleanly with any other Mac-Studio mission), run the three live macOS dev-app checks named in `docs/features/1894-multiple-files-panes.md` (split launcher + Split → Files duplicate panes and independent tree/tabs/dividers; checkout picker duplicate + relaunch restore; MRU targeting + stacked `⌘/` hide/restore + dirty chip), record evidence and screenshots in `docs/tests/runs/1894-multiple-files-panes-mac.md`, archive only QA's own sessions, and release `script/qa-lock`.

## Authorization

Jason approved the `neon trio` crew (coder, reviewer, qa) on `Mac-Studio` for `#1894` to implement, review, run live macOS QA, commit on `feat/1894-multiple-files-panes`, push, open a non-draft PR against `main` (`Fixes #1894`, `frontend-only`, `risk-medium`, `reviewed`, removing `needs-live-test` once macOS live QA passes), and drive CI green on both platforms, then stop for Jason's review and merge.
