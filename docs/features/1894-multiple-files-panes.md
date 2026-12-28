# 1894 — Multiple Files panes per checkout in a split tab

[Tracking issue #1894](https://github.com/yicheng47/runner/issues/1894)

No Pencil changes are required for this feature. It keeps the existing peer Files pane layout, chrome, wide empty-viewer prompt, narrow single-column fallback, and per-pane navigator toggle from [1817 — Peer Files and Changes pane](archive/1817-peer-files-pane.md).

## Motivation

Under [#1817](https://github.com/yicheng47/runner/issues/1817), a live local tab allows at most one Files pane per checkout. When a user explicitly splits a pane (`⌘D` / `⇧⌘D`) and picks **Files** in the split launcher—or chooses **Split → Files** from an existing Files pane—Runner collapses the new split or switches the existing pane instead of opening a second Files pane. Because the split launcher inherits its source pane's checkout and has no checkout picker, splitting and picking Files always collapses whenever a Files pane for that checkout is already open.

Every underlying layer already supports multiple Files panes on the same checkout: daemon watches are refcounted per client (`Watched.subscribers`), `FilesHub` broadcasts events to every subscribed view, `PaneLeaf.app` is per-leaf, and `PeerFilesManager.bundles` is keyed by `(tab_id, pane_id)`. Lifting the placement restriction enables side-by-side file comparison and viewing a file beside **Changes** in the same tab without adding new chrome.

## Scope

Allow a live local tab to hold multiple peer **Files** panes for the same checkout when opened via explicit split actions or the checkout picker, while keeping tab-level shortcuts, **Toggle Files pane**, and terminal file links focused on a single deterministic target pane.

Out of scope: new UI chrome, a separate viewer-only pane type, file-tree or document-tab "Open in Split" context-menu actions, changes to Mission or archived-chat right rails, re-introducing session-header dirty chips (removed in `2ba5fc0f3`), binding `⌘/` / `Ctrl+/` on live tabs (intentionally palette-only per `#1849`), remote Files browsing, and any `runner-core` layout schema or daemon protocol changes.

### Opening and placement

| Entry | Result when another Files pane in the tab already shows this checkout | Result when no open Files pane shows this checkout |
|---|---|---|
| Split launcher (`⌘D` / `⇧⌘D` → **Files** / **Changes**, `⇧⌘E`, `⇧⌘G`, `⇧⌘O` while focused in the split launcher) | Fill the invoking empty split leaf in place with a fresh Files pane (`FillEmptySplitLeaf`). Never collapse the split leaf. Preserve any separately hidden panes in the hidden cache. | Fill the invoking empty split leaf in place, popping and restoring the most recently hidden pane for `(tab_id, checkout)` if one exists, otherwise creating a fresh pane. |
| **Split → Files** or **Split → Changes** menu on an existing **Files** pane | Split immediately to the right of that source Files pane (`50/50`) with a fresh Files pane for the source pane's checkout and tree filter, subject to `split_decision` on restored bounds. If too narrow or passive, use the standalone fallback tab path without resizing the source pane. Never short-circuit to switching the source pane's navigator. | Same (a Files pane always has its own checkout; this splits an additional Files pane beside it). |
| Checkout picker inside a Files pane (`decide_peer_root_selection`) | Switch the requesting pane's root to the selected checkout (`UpdatePaneRoot`), leaving any existing peer Files pane on that checkout intact. Passive mirrors keep their existing standalone fallback behavior. | Update the requesting pane's root (`UpdatePaneRoot`), unchanged. |
| **Split → Files / Changes** from a chat or terminal pane, `⇧⌘E`, `⇧⌘G`, `⇧⌘O`, or terminal file link | When focus is already inside a Files pane (keyboard/palette `⇧⌘E`, `⇧⌘G`, `⇧⌘O`), operate directly on that focused Files pane as today. When invoked from a session pane (or terminal link), reveal and focus the **most recently focused** open Files pane for `(tab_id, checkout)` in the tab and apply the requested navigator, uncommitted target, finder, or file link. | Restore the most recently hidden pane for `(tab_id, checkout)` if one exists, otherwise split right `50/50` from the source pane (or standalone fallback tab if too narrow / passive), unchanged from `#1817`. |
| Header segmented **Files \| Changes** switch inside a Files pane | Switches that pane's own navigator in place (`switch_peer_files_navigator`), unchanged. | Same. |

### Focus recency

Track per-tab Files pane focus recency in `PeerFilesManager` (most recently focused pane ID first). Record a Files pane as most recent whenever it is created, split, restored, explicitly focused, clicked, or receives keyboard focus inside its tab. Prune removed pane IDs and closed tabs on close, hide, tab reconciliation, and window release.

When selecting an existing open Files pane for `(tab_id, checkout)` from a session pane, terminal link, or **Toggle Files pane**, choose the matching open leaf that appears earliest in the tab's focus-recency list, falling back to layout leaf order when no recency has been recorded yet (for example, immediately after relaunch).

### Hide, restore (**Toggle Files pane**), and close (`×` / `⌘W`)

Per `#1849`, `⌘/` and `Ctrl+/` remain scoped to the docked right sidebar in Missions and archived chats; on live local tabs, hiding and restoring peer Files panes stays on the command palette's **Toggle Files pane** command (`ToggleRightSidebar` action, no default keybinding on live tabs).

- Store hidden Files panes per `(tab_id, HiddenCheckoutKey)` as a LIFO stack (`Vec<HiddenPeerFiles>`) rather than a single entry, so hiding one Files pane never overwrites or deactivates another hidden Files pane for the same checkout. When background path resolution promotes a provisional hidden key to a resolved key, append/merge stacks in chronological order without dropping existing hidden entries.
- **Files-only tabs** (`layout.is_app_only()`): **Toggle Files pane** remains a no-op even when multiple Files panes are open.
- **Hide from a focused Files pane** (in a mixed tab): hide only that focused Files pane, push it onto the `(tab_id, checkout)` hidden stack, leave sibling Files panes open, and return focus to the last active session in the tab (or a surviving sibling pane if no session remains).
- **Hide from a session pane or split launcher**: target the most recently focused open Files pane matching that checkout, hide only that pane, push it onto the hidden stack, and keep focus on the session or launcher. Repeating **Toggle Files pane** while another matching Files pane remains open hides the next most recently focused matching pane.
- **Restore via Toggle Files pane**: when no open Files pane matches `(tab_id, checkout)` and the hidden stack is non-empty, pop the most recently hidden entry and restore it at its saved sibling anchor if that sibling still exists and fits, otherwise via the standard right split or a new standalone fallback tab (without clobbering an earlier restored fallback tab).
- **Close (`×` / `⌘W`)**: `⌘W` in a focused Files pane closes its active document tab first, then closes that pane when no documents remain; `×` always closes that pane. Closing an open Files pane releases only that pane's live bundle, focus-recency entry, and invoking-session entry; it does not evict separately hidden panes in the hidden stack. Closing one Files pane beside another Files pane preserves the tab and focuses the invoking session or an adjacent surviving pane.

### Project tree, inner divider width, and dirty indicators

- Keep the existing Files pane navigator behavior unchanged: an empty Files pane shows the navigator so the user can pick a file, narrow panes (`< nav_width + 1 + FILE_VIEWER_MIN`) auto-hide the navigator when a document opens, and wide panes use the existing per-pane `tree_hidden` toggle independently per pane.
- Give each open peer Files pane its own in-memory navigator width (`PeerFilesBundle.nav_width`, no `runner-core` layout schema changes). Initialize newly opened panes from `settings.file_tree_width`, preserve a pane's width across hide/restore, and when dragging a pane's inner divider, resize only that pane while saving the dragged width to `settings.file_tree_width` as the default for newly opened panes.
- Preserve the removal of session-header dirty title chips (`2ba5fc0f3`): live session headers continue to omit dirty chips whether Files panes are open, hidden, or closed, while surviving dirty indicators (Split menu count, launcher badge, and `PEER_FILES_CHANGES_DOT` inside the Files pane header) continue to reflect checkout status.

### Documentation

Update the user guide in both English and Simplified Chinese to remove the "at most one Files pane per checkout" restriction and describe splitting additional Files panes, independent inner divider resizing, palette-only **Toggle Files pane**, and targeting the most recently focused Files pane:

- `docs/guide/guides/chats-and-windows.md`
- `docs/guide/zh-CN/guides/chats-and-windows.md`

## Implementation phases

1. **Placement, focus-recency, and per-pane width model (`files_placement.rs`, `files_pane.rs`, `tree.rs`, `open_file/watch.rs`):**
   - Pass explicit split-menu intent on `PeerFilesOrigin::TabPane` (e.g., `from_split_menu: bool`) when `SplitMenuAction::Files` or `SplitMenuAction::Changes` fires on an occupied Files pane.
   - Update `decide_direct_files_pane_action`, `decide_files_placement`, and `decide_peer_root_selection` so `SplitLauncher` (for non-Toggle intents), Files-pane **Split → Files / Changes**, and the checkout picker allow multiple Files panes for the same checkout in one tab.
   - Replace first-leaf lookup in `find_open_files_pane_by_key` with focus-recency-aware selection (`preferred_pane_ids` / MRU order).
   - Convert `PeerFilesManager.hidden` to a LIFO stack per `(tab_id, HiddenCheckoutKey)` and preserve separately hidden entries when resolving provisional keys, restoring into narrow fallback tabs, or closing an open peer pane.
   - Store per-pane `nav_width` on `PeerFilesBundle` (initialized from `settings.file_tree_width`) so dragging one Files pane's inner divider leaves sibling open Files panes unchanged while saving `settings.file_tree_width` as the default for new panes.
   - Record Files pane focus recency across focus, click, open, split, and restore paths, and prune stale IDs on close/hide/reconcile.
2. **Automated tests and guide updates:**
   - Update `#1817` placement, divider-drag, and lifecycle tests that asserted single-pane collapse/reuse or shared sibling widths, and add coverage for multi-pane same-checkout splits, Files-pane **Split → Files / Changes**, checkout picker duplicates, independent inner divider resize + new-pane default, MRU targeting for `⇧⌘E`/`⇧⌘G`/`⇧⌘O`/links, stacked **Toggle Files pane** hide/restore (including narrow single-column focus and stacked fallback tabs), independent `tree_hidden` per pane, and closing one pane while another remains open or hidden.
   - Update `docs/guide/guides/chats-and-windows.md` and `docs/guide/zh-CN/guides/chats-and-windows.md` and run `script/check-guide-translations.py`.

## Verification

### Automated

- `cargo test -p runner-app` covering `files_placement` unit tests and `files_pane_tests` (placement table, SplitLauncher duplicate fill, Files-pane Split → Files right split and narrow fallback, checkout picker same-checkout switch, MRU targeting for shortcuts/links, stacked **Toggle Files pane** hide/restore, independent inner divider resize, independent `tree_hidden`, close preserving sibling open and hidden panes, and relaunch persistence of two same-checkout Files panes).
- `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` on every new or changed test that waits on real background work (`runnerd` services, watchers, threads, or timers).
- `make clippy`, `make fmt-check` (or `cargo fmt --all -- --check`), and `python3 script/check-guide-translations.py`.

### Live QA

Record macOS development-app results and screenshot evidence in `docs/tests/runs/1894-multiple-files-panes-mac.md` (with affected cases from `docs/tests/regression/workspace.md`):

1. **Split launcher and Split → Files on the same checkout (`WS-PANE-01`, `WS-FILES-01`).** Open a local project tab with a chat and a Files pane. Split right (`⌘D`) or down (`⇧⌘D`) and pick **Files** in the split launcher; verify the split leaf fills with a second Files pane instead of collapsing. Also invoke **Split → Files** from an existing Files pane and verify a new Files pane opens to the right (and that the Files-pane Split menu omits the `⇧⌘E`/`⇧⌘G` hints). Open two different files side by side (and Files in one pane, Changes in the other) and verify independent tabs, independent inner divider resize (dragging one inner divider leaves the sibling Files pane's navigator width unchanged while newly opened panes pick up the saved width), and independent tree hide/show toggle. Reason: core placement restriction removal and independent pane state.
2. **Checkout picker duplicate and relaunch persistence.** In a tab with two Files panes (or two worktrees), use the checkout picker on one pane to switch it to the checkout already open in the other pane; verify both panes now show that checkout without collapsing or refusing. Quit and relaunch the development app and verify both Files panes restore in the same tab. Reason: `decide_peer_root_selection` and layout persistence.
3. **Most-recently-focused targeting and Toggle Files pane hide/restore (`WS-FILES-08`, `WS-PALETTE-03`).** With Chat + Files A + Files B on the same checkout, focus Files B, return focus to Chat, then trigger `⇧⌘E`, `⇧⌘G`, and a terminal file link; verify Files B is targeted. Repeat after focusing Files A and verify Files A is targeted. Run **Toggle Files pane** from the command palette (`⌘K` / `⇧⌘P`, confirming no `⌘/` binding is shown on live tabs) from Files B and verify only Files B hides while Files A stays open; run **Toggle Files pane** from Chat to hide Files A (verifying no session-header dirty chip appears and surviving Split-menu/launcher dirty counts and `Changes` dot stay accurate if dirty); run **Toggle Files pane** again and verify Files A restores, then verify hide/close checks leave no stranded pane or lost session. Reason: MRU selection, palette-only toggle contract, and stacked hidden-pane cache.
