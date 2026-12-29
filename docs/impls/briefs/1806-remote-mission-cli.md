# Remote mission CLI for [#1806](https://github.com/yicheng47/runner/issues/1806)

## Starting point

Use `feat/1806-remote-mission-cli` on Mac-Studio in `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1806-remote-mission-cli`, based on `origin/main` at `4e4839f3fd18790d356a1f607e1c5276ea4c06a3`. Read [the spec](../../features/1806-remote-mission-cli.md) and `AGENTS.md`. The spec describes Jason's narrowed issue. The older `1806-remote-mission-link.md` describes the already shipped link commands.

## Outcome

An external operator on computer A can inspect a single window of a mission's feed on B, handle questions with any answer condition intact, and organize the mission on B. Add remote support for `mission feed` with the four filters/options in the spec, `answer` with optional note or note file, `dismiss-question`, `reopen-question`, `rename`, `pin`, `unpin` and `move`. Exclude remote wait, watch/follow, posting, new report delivery and the messaging work. Keep local commands and the desktop UI unchanged.

## Read first

- `crates/runner-cli/src/command.rs` and `command/{remote_mission,remote_write,mission,feed}.rs` for targeting, single-dispatch errors, local note parsing and feed filtering.
- `crates/runner-core/src/companion/{messages,actions}.rs` and `crates/runner-daemon/src/companion/{feed,actions}.rs` for host capabilities, projection and mutations. The host hides events before paging and currently has no note field on answer requests.
- `crates/runner-daemon/src/ops/mission.rs`, `ops/mission/link.rs` and `ops/node.rs` for move order, pin and link invariants.

## Delivery and verification

Coder implements the spec, including the named guides in both languages, managed skill, agent help, generated references, tests and compatibility fixtures. Reuse existing remote operations. Keep the protocol additions opt-in. Never submit an answer without a supplied condition or replay an uncertain mutation. Reviewer checks those guarantees, target isolation, event selection and output, old clients, and movement in mixed projects.

After a clean review, QA runs the spec's selected CLI-NODE-01, REMOTE-MIS-02 and MIS-ASK-03 steps plus the organization checks on the same-Mac two-host fixture. Compare the calling CLI with host state and the desktop UI to catch wrong targets, duplicate replies, dropped notes, and unintended moves or link changes. Keep the missing-capability and lost-reply checks deterministic in automated tests. Record the reviewed SHA, stress counts, evidence, failures and retries in `docs/tests/runs/1806-remote-mission-cli-mac.md`. Report the PR, reviewed head, checks and gaps to the linked host chat.

## Authorization

Jason approved Neon Trio (coder, reviewer and QA) on Mac-Studio to implement this scope, commit, push and open a pull request against `main` with `Fixes #1806`.
