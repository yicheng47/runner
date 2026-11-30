# Mission brief: #1510 — Eliminate synchronous filesystem calls on UI thread and daemon event loop

## Starting point

- Issue: [#1510](https://github.com/yicheng47/runner/issues/1510) (may share a root cause with [#1494](https://github.com/yicheng47/runner/issues/1494))
- Branch: `fix/1510-ui-sync-fs-stalls`
- Worktree: `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1510-ui-sync-fs-stalls`
- Base: `origin/main` (`05c59890`)
- Sibling worktrees in flight: `feat-1489-kitty-graphics-protocol`, `fix-1506-remote-proxy-refresh`, `fix-818-terminal-round-trips`, `preview` — do not modify or assume unmerged changes from other worktrees.

Keep the root checkout on `main` and use this worktree's own `target/`.

## Problem and outcome

The desktop UI runs synchronous filesystem syscalls (`std::fs::canonicalize()` and `is_existing_dir()`) on GPUI's main thread during rendering, navigation, and startup, and synchronously inside `AppStore`'s shared daemon event loop (`events_bg_task`). When any workspace or worktree sits on a slow, networked, or stalled volume (such as an APFS external SSD stall), those syscalls freeze the desktop app and stall daemon-to-UI event delivery even for unrelated projects on local disk. `fetch_worktree_keys` / `fetch_worktree_auto_bases` also run all RPCs serially in one background loop, letting one stalled mount starve unrelated local checkouts.

Remove blocking filesystem I/O from the GPUI main thread and from `events_bg_task`'s receive loop across `#1510`'s core paths so rendering, route/pane switching, archive checks, startup, and daemon event processing remain responsive when one volume stalls.

## Read first

- `crates/runner-app/src/app_store/worktrees.rs` (`worktree_checkout_for`, `worktree_auto_base_for`, `ensure_worktree_auto_base`, `refresh_worktrees_for_root`, `sync_worktree_watches`, `fetch_worktree_keys`, `fetch_worktree_auto_bases`)
- `crates/runner-app/src/app_store.rs` (`events_bg_task`, `AppStore::new`) and `crates/runner-app/src/startup.rs`
- `crates/runner-core/src/app_paths.rs` (`normalize_checkout_path`, `same_checkout_path`, `clean_lexical_path`, `is_existing_dir`)
- `crates/runner-core/src/protocol/files.rs` (`FilesChanged`), `crates/runner-daemon/src/files/watch.rs` (`mark_root_missing`), `crates/runner-daemon/src/files/worktree.rs` (`worktree_checkout_state`, `detect_missing_worktree`)
- `crates/runner-app/src/surfaces/sidebar/{location.rs,worktree_archive.rs}` and `crates/runner-app/src/surfaces/panes/{panel.rs,header.rs}`

## Deliverables and boundaries

- **Zero UI-thread `canonicalize()` / FS syscalls in worktree lookup, render, and archive paths:** Export a pure lexical path-normalization helper (zero syscalls) in `runner_core::app_paths` and maintain an off-thread-populated canonical-path index in `AppStore` (updated on background tasks alongside `worktree_checkout` / `auto_base` fetches) so `worktree_checkout_for`, `worktree_auto_base_for`, `ensure_worktree_auto_base`, `refresh_worktrees_for_root`, `sync_worktree_watches`, `sidebar/location.rs`, and `sidebar/worktree_archive.rs` never call `std::fs::canonicalize()` or `is_existing_dir()` on GPUI's main thread. Ensure `runnerd`'s `worktree_checkout_state` returns already-normalized `top` and `main_checkout` (including `detect_missing_worktree`), while preserving symlink/alias and Windows path matching via cached background canonicalization. Isolate per-key/per-root background worktree fetches and watch syncs so one stalled volume cannot serialize or block local projects.
- **Non-blocking `events_bg_task`:** Remove synchronous `is_existing_dir(&changed.root)` from `events_bg_task`'s `events.recv()` loop. Have `runnerd`'s `watch.rs` emit `#[serde(default)] pub root_missing: bool` on `FilesChanged` when `mark_root_missing` fires (backward-compatible), keeping `events_bg_task` strictly free of blocking FS syscalls.
- **Non-blocking `AppStore::new` startup:** Move `initialize_mcp_removal`, `initialize_skill_defaults`, and `initialize_command_default` off the GPUI main thread via background reconcile helpers. Move blocking initial `AppStore::new` refreshes off GPUI's main thread cleanly (e.g., pre-loading the initial snapshot on a background thread before window creation in `startup.rs`, or async bootstrap that preserves saved-route restoration with zero empty/onboarding flash and keeps `AppStore::new` tests deterministic).
- **Non-goals (separate follow-up PR):** Do not sweep `surfaces/changes/*`, `surfaces/files/*`, `surfaces/start_chat/launcher/worktree.rs`, `surfaces/worktree_restore.rs`, or `app_settings.rs` unless required for compilation/tests. Do not touch `core-review` paths (`protocol/files.rs` is outside `core-review.yml`).

## Validation and handoffs

- **`coder`:** Add deterministic automated tests proving: (1) `worktree_checkout_for`, `worktree_auto_base_for`, `refresh_worktrees_for_root`, `sync_worktree_watches`, `sidebar/location`, and `worktree_archive` perform zero UI-thread FS syscalls while matching symlinked/aliased paths after background resolution; (2) one slow/blocked worktree fetch does not block unrelated local projects; (3) `events_bg_task` handles `FilesChanged` (`root_missing: true` and normal updates) without stalling unrelated daemon events; (4) startup initialization completes off-thread without losing restored routes or onboarding state. Run `cargo test -p runner-core`, `cargo test -p runner-daemon`, `cargo test -p runner-app`, stress-loop new async/watcher tests with `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'`, and run `make verify`. Hand off frozen local commit(s) to `reviewer` before pushing.
- **`reviewer`:** Review frozen local commit(s) for any remaining main-thread FS calls in `#1510`'s paths, symlink/Windows matching parity, per-root fetch isolation, `FilesChanged.root_missing` compatibility, startup route-restoration safety, and non-flaky tests. Apply `reviewed` naming the reviewed commit once the PR is open.
- **`qa`:** Acquire `script/qa-lock acquire --timeout 540` after clean review and verify live in the dev app on macOS: (1) clean startup and saved-route restoration with no empty/onboarding flash or `main-thread turn stalled` warnings in `runner.log`; (2) sidebar worktree badges, pane headers, and Info panel `auto_base` for a real git repo + linked worktree (including a symlink alias); (3) live branch switch and worktree removal refreshing UI without stalling unrelated chats; (4) archive confirmation modal listing Runner-managed worktree cleanup options accurately. Write `docs/tests/runs/1510-ui-sync-fs-stalls-mac.md` and update `needs-live-test` honestly for any remaining platform/stalled-mount limits.

## Authorization

Approved crew: `neon trio` (3 agents: `coder`, `reviewer`, `qa`), authorized by Jason on 2026-11-30. The crew is authorized to commit on `fix/1510-ui-sync-fs-stalls` (folding this brief into an implementation commit before push), push the branch, open a pull request against `main` with `Fixes #1510`, `risk-medium`, `needs-live-test` (until required checks pass/are disclosed), and `reviewed` (once clean), and drive CI green; stop at an open green PR without merging.
