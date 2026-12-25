# Mission brief: #1832 — All Hosts bottom host selector and remote view-switcher gating

## Starting point

- **Issue:** [#1832](https://github.com/yicheng47/runner/issues/1832) (follow-up to [#1665](https://github.com/yicheng47/runner/issues/1665) / PR [#1818](https://github.com/yicheng47/runner/pull/1818))
- **Branch:** `feat/1832-all-hosts-bottom-selector` (branched from `origin/main` at `9f18469d`)
- **Destination worktree (Mac-Studio):** `<runner-repo>/.worktrees/feat-1832-all-hosts-bottom-selector` (own `target/`, never share `CARGO_TARGET_DIR`)
- **Authoritative spec:** `docs/features/1832-all-hosts-bottom-selector.md`
- **Signed-off Pencil design:** `runner/desktop/specs/1832-all-hosts-bottom-selector.pen` at `95382bc` in `yeelinks_design` (Board 1 `Js0gJ`, Board 2 `DgBZ6`). The canvas wins on visual detail; the spec wins on behavioral rules.

## Problem and outcome

Two follow-up UX bugs remain from `#1665`:

1. In **All Hosts**, the bottom Computers selector (`SIDEBAR_HOST_BUTTON`, popup, and `⌘⇧H`) ignores `all_hosts_mode`: it puts `✓` on whichever host owns the focused pane, kicks you out of All Hosts when you click that checked row, has no `All Hosts` entry to return symmetrically, tints the footer button like single-host remote mode, flashes redundant attention dots for peers already shown in All Hosts, hides `Open in another window`/`···` on the focused remote peer, and drops live link bars/latency on other followed peers.
2. In **single-host remote connect** (`remote_client.is_active() && !all_hosts_mode`), the top-left view switcher and `⌘.` still expose `All Hosts`, pulling the window out of that remote host and overwriting local `settings.sidebar.current`. Conversely, choosing `Projects`/`Active` or pressing `⌘.` from All Hosts while a remote pane is focused drops `all_hosts_mode` without returning to `This Mac`, trapping the window on that remote host.

Implement the signed-off Option A bidirectional sync across all three modes (`Local`, `All Hosts`, `Remote connect`), symmetric `All Hosts` top row in the bottom popup and `⌘⇧H`, calm untinted footer button + attention suppression in All Hosts, and single-host remote view-switcher gating.

## Read first

- `docs/features/1832-all-hosts-bottom-selector.md`
- `crates/runner-app/src/surfaces/remote_client/picker.rs` (`render_host_button`, `render_computer_picker`, `switch_computer_entries`)
- `crates/runner-app/src/surfaces/remote_client/bridge.rs` (`choose_computer`, `exit_all_hosts_*`, `visit_computer*`, `return_to_this_computer*`)
- `crates/runner-app/src/surfaces/remote_client/mod.rs` (`latency_subscription`)
- `crates/runner-app/src/surfaces/app_shell/switcher.rs` (`switcher_actions`, `cycle_sidebar_view`, `select_sidebar_view`)
- `crates/runner-app/src/surfaces/app_shell/sidebar.rs` & `actions.rs` (`render_sidebar_content`, `palette_shell_context`)
- `crates/runner-app/src/surfaces/command_palette/catalog.rs` & `mod.rs` (`PaletteScope::SwitchComputer`, `switch_computer_items`, `PaletteDestination`)
- `crates/runner-app/src/surfaces/remote_client/all_hosts_tests.rs` (note `#1665` footer-tint assertions on `SIDEBAR_HOST_BUTTON` are intentionally superseded by `#1832`'s calm-footer-in-All-Hosts rule)

## Deliverables and boundaries

- `frontend-only` (`crates/runner-app`, i18n, and guide docs only; zero daemon, CLI, protocol, or schema changes).
- **Bidirectional sync & remote gating:** Omit `All Hosts` from top-left switcher and `⌘.` in single-host remote connect; return cleanly to `This Mac` when leaving All Hosts via `Projects`/`Active`/`⌘.` even if a remote pane is open; 1-click return to `All Hosts` from single-host remote connect keeps the open remote tab/mission live in the workspace; focusing the already-viewed remote peer from All Hosts cleanly exits All Hosts (window-scoped, not mutating local `settings.sidebar.current`) and displays its single-host sidebar.
- **Computers popup & `⌘⇧H` parity:** Top `All Hosts` row (`layers.svg`, `{count} online · multi-host sidebar`, divider below) shown iff `has_paired_computers()` and `All Hosts` is enabled; exactly one row carries `✓` and `$accent-soft` tile; focused pane's host shows quiet `Viewing` pill in All Hosts (never `✓`); live `connection_status()` bars/latency/route on every followed peer in All Hosts (repainting on latency updates while open); `Open in another window` and `···` retained on every non-self peer in All Hosts; `shown_computer` reports `All Hosts` when active.
- **Footer chrome:** Calm untinted `SIDEBAR_HOST_BUTTON` in All Hosts (tinted only in single-host remote connect); suppress `HOST_BUTTON_ATTENTION` and `COMPUTER_ROW_ATTENTION` for peers included in All Hosts (keep only for excluded reachable peers under `HostScope::Specific`).
- **Docs & i18n:** Update `i18n/{en,zh-hans}.toml` and `docs/guide/{,zh-CN/}guides/{remote-access,chats-and-windows}.md`; verify `python3 script/check-guide-translations.py`.
- **Non-goals:** Do not modify Settings → Left sidebar layout, launcher D1 Host chip, or usage popover behavior.

## Validation and handoffs

- **Coder:** Implement per spec, update/add headless tests in `all_hosts_tests.rs` and `command_palette/tests.rs`, run `make verify`, `python3 script/check-guide-translations.py`, and `--stress-count 20` via `cargo nextest` on any new/changed test waiting on background work. Hand off clean commit(s) to `@reviewer`.
- **Reviewer:** Review code against `docs/features/1832-all-hosts-bottom-selector.md`, verify `frontend-only` / `risk-medium` scope and test coverage, and hand off the candidate commit + selected live checks to `@qa`.
- **QA:** Acquire `script/qa-lock`, run the 3 macOS live checks in `docs/features/1832-all-hosts-bottom-selector.md` on the same-Mac two-host relay fixture (Dark + Runner Light), record evidence in `docs/tests/runs/1832-all-hosts-bottom-selector-mac.md`, release lock, and report verdict.
- **PR:** Open non-draft PR against `main` (`Fixes #1832`, labels `frontend-only`, `risk-medium`, `reviewed`, and `needs-live-test` only if any required check did not pass), drive CI green on macOS and Windows, then stop for Jason to review and merge.

## Authorization

Approved crew: **neon trio** (3 agents: coder, reviewer, qa) on **Mac-Studio**. Authorized to commit on `feat/1832-all-hosts-bottom-selector`, push, open the PR against `main`, and drive CI green; stop before merge.
