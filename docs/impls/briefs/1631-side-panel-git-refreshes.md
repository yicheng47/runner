# Implement #1631 — Coalesce right side panel Git refreshes and collapse sequential Git chains

## Starting point

- **Issue:** [#1631](https://github.com/yicheng47/runner/issues/1631) (compounding [#1630](https://github.com/yicheng47/runner/issues/1630), whose CRLF and single-path fixes are already on `main`).
- **Worktree & branch:** `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1631-side-panel-git-refreshes` on `fix/1631-side-panel-git-refreshes` off `origin/main` (`939914fecc3679f898cb7b2c164c36a4d37f56e6`). Use this worktree's own `target/` directory; never share `CARGO_TARGET_DIR`.
- **Parallel isolation:** Sibling mission `#1665` (`feat/1665-multi-host-view` in `.worktrees/feat-1665-multi-host-view`) is active on this Mac Studio alongside other worktrees under `.worktrees/`. Never edit another worktree or assume unmerged branches landed, coordinate heavy workspace test suites so daemon-spawning tests do not contend, and serialize live QA through `script/qa-lock`.

## Authoritative spec & read first

Implement the Astra-signed-off spec [1631-side-panel-git-refreshes.md](../../features/1631-side-panel-git-refreshes.md) (signed off at blob `de458cf77b48`, mission `01MAM3MFX8WW7HE45M60G6YA2M`).

Read first:

1. `docs/features/1631-side-panel-git-refreshes.md` — full specification, invariants, edge cases, and verification matrix.
2. `crates/runner-core/src/protocol/{api.rs,files.rs,changes.rs}` — local client protocol additions (`changes_snapshot`, `files_watched_status`, `FilesChanged`/`FilesStatusChanged` correlation fields, enriched `ChangesDiff`).
3. `crates/runner-daemon/src/files/{mod.rs,watch.rs,git.rs}` and `crates/runner-daemon/src/daemon/server.rs` (`files_watch`) — `PreparedWatch` `RepoPaths` reuse, `WatchReadiness`, non-blocking `subscribe` with outside-`owners` `wait_watches_installed`, `RefreshOutcome` recovery/error handling, `WindowsPollBackoff`, and thread-propagated `GIT_COMMAND_RECORDER`.
4. `crates/runner-daemon/src/files/changes.rs` and `crates/runner-daemon/src/files/changes/{git.rs,collect.rs,parse.rs}` — single-pass `probe_base_refs`, SHA-pinned commit queries, parallel read-only `collect_uncommitted_entries_with_head`, bounded Stage 4 commit workers, `changes_snapshot`, and enriched `ChangesDiff`.
5. `crates/runner-app/src/surfaces/changes/{mod.rs,root.rs,snapshot.rs,pickers.rs,list.rs}` — sequenced opening snapshot after watch readiness, `WslStopped → Root` same-path wake, generation-safe `in_flight_snapshot_seq` single-flight coalescing, immediate `snapshot_seq` invalidation on `pick_base`/`external_base_change`, and pushing all fetched targets into `UnifiedViewer`.
6. `crates/runner-app/src/surfaces/files/{hub.rs,dirty.rs,panel_view/watch.rs}` and `crates/runner-app/src/surfaces/files/open_file/{watch.rs,tab_nav.rs,diff.rs,uncommitted.rs,changes.rs,read.rs}` — `hidden_stale`, last-tab `uncommitted_files` invalidation, symmetric `Changed ↔ Status` coalescing, `watch_status_seq` late-baseline guards, `DiffMetaKey` in-flight invalidation, and entry-point `load_code_hunks`/`load_tab_diff` dedup.

Astra carry-forward note for `Changed → Status` one-read dedup: when `Changed` starts a forced diff read with pre-save hints, associate that read with its flush token so its own arriving list with updated hints does not start a duplicate read, while a different flush token or an index-only `U → A` metadata change still invalidates and supersedes the older read.

Explicit non-goals: no cross-edit caching of working-tree diffs/statuses, no changes to CRLF/clean-filter algorithms or Viewed-mark keys, no replacing `notify 6`, and no UI/settings/shortcut/guide changes.

## Deliverables & verification

1. **Phase 1 — Watch startup, readiness, correlation, and Windows backoff:** Add `(watch_id, flush_seq)` / `initial` to `FilesChanged` / `FilesStatusChanged` / `FilesEvent`; reuse `RepoPaths` from `prepare_watch` in `RootWatch`; add `WatchReadiness`, outside-`owners` `wait_watches_installed` on client `files_watch`, `files_watched_status`, `RefreshOutcome::{Changed, Recovered, Unchanged, Failed}`, explicit WSL initial settling, and `WindowsPollBackoff` (`10 s → 60 s` on quiet `Unchanged`, no backoff on `Failed`, `5 s` preserved for WSL2 and Linux watch-limit fallback).
2. **Phase 2 — Daemon Git chain collapse:** Implement `probe_base_refs`, SHA-pinned `merge-base` / `log` / `rev-list --count` / `diff_tree_entries` / `--short`, parallel read-only `collect_uncommitted_entries_with_head`, composite `changes_snapshot` (bounded Stage 4 workers `min(4)`), and `ChangesDiff` enrichment (`viewed`, `changed_since_viewed`, `has_head`, `branch`, `resolved_base`). Propagate `GIT_COMMAND_RECORDER` across scoped threads, `PathLookupGate`, and `RootWatch::spawn`.
3. **Phase 3 — App refresh coalescing:** Implement sequenced opening snapshots, `WslStopped → Root` wake handling, generation-safe single-flight coalescing (`in_flight_snapshot_seq`), `FilesView`/`UnifiedViewer`/`DirtyTracker` `watch_status_seq` guards, `hidden_stale`, last-tab `uncommitted_files` invalidation, symmetric `Changed ↔ Status` coalescing, `DiffMetaKey` loaded + in-flight invalidation, entry-point hunk/diff dedup, and `changes_snapshot` / enriched `ChangesDiff` adoption.
4. **Tests:** Cover every item in the spec's Verification section across `runner-core`, `runner-daemon`, and `runner-app`, run `make verify` (or equivalent full fmt/clippy/test), and run `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on every new or changed test waiting on real watchers, threads, subprocesses, or timers, reporting exact stress counts in the handoff.

## Role boundaries & QA

- **@coder:** Implement Phases 1–3, write automated tests, run validation and required 20-run nextest stress loops, and hand off a frozen local commit SHA + validation output to `@reviewer` before pushing or opening a PR. Fold the spec and this brief into the clean implementation commit(s) rather than leaving a standalone brief commit.
- **@reviewer:** Code review only (never run the app). Verify full spec fidelity (all ordering rules, non-blocking `subscribe`, Linux 2-status contract, SHA pinning, ref/symref parity, `DiffMetaKey` in-flight invalidation, `watch_status_seq` guards, 20-run stress compliance, and clean commit history). Hand off the clean candidate commit SHA and live QA checklist to `@qa`, and apply the `reviewed` label on the final PR head SHA.
- **@qa:** Acquire the shared QA lock (`script/qa-lock acquire --timeout 540`) before building or launching the dev app. Run the spec's macOS live verification checks (1–3: `WS-CHANGES-13`, `WS-CHANGES-15`, `WS-FILES-01`, `WS-FILES-02`, `WS-CHANGES-09`, `WS-CHANGES-10`, `WS-CHANGES-04`, including `Files ↔ Changes` handoff, last-tab reopen, staging an open untracked preview, and `GIT_TRACE2_EVENT` counts separating `--ignored=matching` from `--ignored=no`) in a fresh `/tmp` repo, record evidence and screenshots in `docs/tests/runs/1631-side-panel-git-refreshes-mac.md` (explicitly noting Windows check 4 remains open), clean up only QA-created sessions/temp dirs, release `qa-lock`, and report the verdict.

## Authorization

Approved by Jason (2026-12-24) for `neon trio` (`@coder`, `@reviewer`, `@qa`): commit on `fix/1631-side-panel-git-refreshes` (folding the spec and brief into implementation commits), push, open a non-draft PR against `main` with `Fixes #1631`, accurate risk label (`risk-high` or `risk-medium` matching diff), `reviewed` on final head SHA, preserve automatic `core-review`, keep `needs-live-test` on the PR because Windows live check 4 remains open after macOS QA passes, drive CI green on both macOS and Windows, and stop before merge.
