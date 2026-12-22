# Use the Antigravity title hook and require agy 1.5.28 (#1373)

Jason authorized the Runner `neon trio` to implement [#1373](https://github.com/yicheng47/runner/issues/1373), review it, run live QA, commit, push and open a PR against `main`. Use the existing branch `fix/1373-agy-title-hook` in `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1373-agy-title-hook`, based on `origin/main` at `c8f83a63`. Follow AGENTS.md and the crew workflow. Fold this brief into the implementation history. Leave the PR open for Jason and report the PR, candidate, CI, review and QA results through Runner.

## Evidence and scope

Google's [1.5.28 release notes](https://github.com/google-antigravity/antigravity-cli/releases/tag/1.5.28) confirm fresh conversations now deliver generated titles through the window title command. This Mac has agy 1.6.1. Runner's existing `hook title` handles synthetic payloads. Verify real delivery without the database fallback. [Earlier reports](https://github.com/yicheng47/runner/issues/1373#issuecomment-7210512921) linked substantial background writes to repeated SQLite opens.

- Raise the existing Antigravity launch minimum in `crates/runner-core/src/protocol/runtime_metadata.rs` from 1.5.8 to 1.5.28. Reuse version detection and update guidance for launches and resumes, including custom commands and WSL2. Keep the existing policy for unknown versions and leave independent usage/auth checks and other agents alone.
- Use the existing per-launch `--settings` title command and OSC 2 path. Remove `SummaryTitleSync`, the summaries database lookups and WSL snapshot copies, and any tracking needed only to reconcile those reads with OSC titles. Keep conversation-ID log capture for resume, status reporting, generation safety, latest-name-wins behavior and the custom settings opt-out. Keep native settings untouched. Note the hook's conversation ID support in the PR without replacing key capture. Avoid other runtime or protocol changes.
- Update affected tests, architecture notes, the English and Chinese supported-agents guides, and relevant regression expectations. Distinguish the new launch minimum from older capability thresholds.

## Verification

Cover 1.5.27 rejection before spawn, 1.5.28 and later acceptance, unknown-version behavior, launch and resume, title propagation and absence of summaries DB access. Exercise affected core, CLI, daemon and app tests, formatting, Clippy and guide checks. Apply the repo's stress rule to changed tests with real background work. Review WSL behavior and remove obsolete poll-specific fixtures while preserving coverage for shared behavior.

After clean review, QA alone uses the locked development app and owned scratch chats. Run the Antigravity portions of RT-TITLE-01, RT-TITLE-03 and RT-TITLE-04 in `docs/tests/regression/runtimes.md`. Confirm live first-turn titles reach the pane, sidebar and saved title, then check `/rename`, a later Runner rename surviving a repeat and stop/resume, a new agent rename taking effect, `/new`, switching back and custom settings opt-out. Verify outdated-version guidance with a disposable fixture and confirm supported agy launches. Record the exact build, agy version, evidence, failures and any platform gaps in `docs/tests/runs/1373-agy-title-hook-mac.md`. If the real hook fails, report the evidence before changing the agreed approach.
