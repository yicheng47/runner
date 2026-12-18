# #1414 — Git worktrees on a remote computer

## Starting point

- Issue: [#1414](https://github.com/yicheng47/runner/issues/1414). Draft [PR #1764](https://github.com/yicheng47/runner/pull/1764) holds the reviewed spec and becomes the implementation PR.
- Branch `feat/1414-remote-worktrees`, worktree `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1414-remote-worktrees`, based on `origin/main` at `c602d939`.
- Spec: [1414-remote-worktrees](../../features/1414-remote-worktrees.md). It settles the behavior, protocol contract, compatibility gates, failure kinds, tests and live checks, and wins over this brief.
- Design: reuse `runner/desktop/specs/1213-worktrees.pen` in `yeelinks_design`, board `A0AUx`, sections 1, 2 and 5, and the existing restore banner. Read it through Pencil MCP without editing it. There is no new screen.

## Outcome

A desktop window connected to a paired computer can, over any Companion route:

1. Pick an existing checkout or create a **New worktree…** on the host when starting a chat, terminal or mission, with the host rechecking and creating it under its worktree lock and never falling back to the original folder.
2. Archive a chat, tab or mission and remove the linked worktrees it empties on the host, after a host-resolved preview and a per-row host recheck at removal, keeping the branch.
3. Resume after a worktree was removed, and on a failed recreation choose **Restore in main checkout** deliberately.

Older hosts keep today's behavior: controls are hidden unless every action and field capability is advertised, and no unsupported request is sent.

## Read first

- `ActionRequest` and `ActionRequest::NAMES` in `crates/runner-core/src/companion/actions.rs`; `FEATURES` in `crates/runner-daemon/src/companion/mod.rs`; the handlers in `crates/runner-daemon/src/companion/actions.rs`.
- `start_chat_remote`, `start_shell`, `archive_*` and `resume_*` in `crates/runner-app/src/surfaces/front_page/client.rs`.
- The `is_remote()` guards in `crates/runner-app/src/surfaces/start_chat/launcher/worktree.rs`, the role directory override in `start_chat/launcher.rs`, `crates/runner-app/src/surfaces/sidebar/worktree_archive.rs` and `crates/runner-app/src/surfaces/worktree_restore.rs`.
- The host service in `crates/runner-daemon/src/files/worktree.rs` (`worktree_check`, `worktree_list`, `worktree_remove_checked`, `resolve_main_checkout_fallback`), `session_archive_direct_with_missions` in `ops/session.rs` and mission archive in `ops/mission.rs`.
- Capability handling in `crates/runner-daemon/src/remote/client/route.rs` and the read/write classification in [safe route upgrades](../../features/1736-safe-route-upgrades.md).

## Deliverables and boundaries

- Follow the spec's three implementation phases. Each phase is a good commit of its own that builds and passes its tests; fold this brief and the spec into the first.
- Reuse the daemon's existing checkout, launch, removal and recovery services. Do not add a second Git path, a schema change or a new screen.
- Local (non-remote) behavior stays as it is, including ordinary terminal close and local resume.
- Out of scope, as the spec says: remote Files, Changes, Settings → Archived, standalone worktree creation, iPhone UI and remote CLI launch (#1537).
- Update the guide pages and protocol walkthrough the spec names, in English and Simplified Chinese, and localize new copy in both.

## Validation and handoffs

- **Coder:** implement each phase with the spec's automated tests, including old and new payloads in both directions, partial capabilities, a downgrade between selection and send, Windows paths on a Unix client, stale and delayed replies and disconnects. Run the affected `runner-core`, `runner-daemon` and `runner-app` tests, `make clippy`, `make fmt` and `python3 script/check-guide-translations.py`. Run a 20-run nextest stress loop, filtered to them, for new tests that wait on real `runnerd` services, Git subprocesses or timers, and give the count in the handoff. Hand each phase to the reviewer as a local commit while starting the next.
- **Reviewer:** review each phase against the spec. Must-fix areas: any path that can start in the original folder after a worktree choice, delete a checkout that was not confirmed and revalidated on the host, change paths without an explicit restore, replay a write after disconnect, or send a field an older host would silently ignore; typed `worktreeError` parsed from text; and regressions in local launch, archive and resume.
- **QA:** after a clean review of the full candidate, run the spec's live checks under `script/qa-lock` on the same-Mac two-host relay fixture with an owned Git project under `/tmp`. REMOTE-MIS-04 needs an isolated pre-#1414 host build; record it as blocked if none is available. Record the run in `docs/tests/runs/1414-remote-worktrees-mac.md` and the PR description, with screenshot evidence per check. Failures go back to the coder, and the fix is reviewed again before QA reruns the affected checks.

## Authorization

Jason approved the neon trio for this mission (2026-12-18). The crew may commit, force-push this branch with `--force-with-lease` to fold the brief into the spec commit, and turn PR #1764 into the implementation PR: retitle it, mark it ready, use `Fixes #1414`, replace `no-behavior-change` and `risk-low` with `risk-high`, and keep `needs-live-test` until QA passes. Jason merges.
