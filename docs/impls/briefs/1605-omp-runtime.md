# Mission brief — #1605 oh-my-pi preset in PR #1607

## Starting point

- **PR and branch:** draft PR [#1607](https://github.com/yicheng47/runner/pull/1607) on `feat/1527-generic-runtime-adapter`, worktree `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1527-generic-runtime-adapter`. The generic adapter (#1527) is implemented; its 2026-12-07 live QA was blocked by a locked console (`docs/tests/runs/1527-generic-runtime-adapter-mac.md`), so none of its live checks have passed yet.
- **Authoritative:** `docs/features/1527-generic-runtime-adapter.md` (decision 6, scope item 9, the #1605 row of the preset table, Phase 4, Live QA checks) and issue [#1605](https://github.com/yicheng47/runner/issues/1605), whose table gives each spec field with its source in omp's docs.
- **Supersedes** the "no oh-my-pi `Runtime` variant" non-goal in `docs/impls/briefs/1527-generic-runtime-adapter.md` (Jason, 2026-12-10).

## Problem and outcome

Ship oh-my-pi (`omp`) in #1607 as the first production Baseline runtime, so the generic adapter lands with a real CLI and its live QA exercises one end to end. omp is enabled by default when detected, like pi.

## Deliverables

1. **Probe** the installed `omp` on macOS and record its version. Confirm each row of #1605's table: the `--` first turn starts a turn in the TUI (the early composer does not swallow it); `--append-system-prompt <file>` reads the file; `--session-id <uuid>` creates a session on first launch and continues it after a restart; `--yolo` runs edits and commands unattended in an untrusted `/tmp` folder; `--add-dir` reaches the mission folder; the `--thinking` levels; OSC 7501 root reports carry `app=omp`, and whether subagents emit child `id=` records; omp's user skills folder. Where the probe contradicts the table, follow the probe and correct the spec row.
2. **Code:** `Runtime::Omp` (key `omp`) in `crates/runner-core/src/runtime.rs` (`ALL`, `SETUP_ORDER` after the dedicated-adapter runtimes, `key()`), its `DeclarativeRuntimeSpec` in `DECLARATIVE_SPECS` with `min_version` set to the probed release, and `omp` in `ALLOWED_RUNTIMES` (`crates/runner-daemon/src/telemetry.rs`). Add an icon only if omp publishes a mark whose license allows it; otherwise keep the spec's fallback glyph. The spec claims no other match arms are needed: if the compiler demands any, add them and list them in the PR description.
3. **Docs:** `docs/guide/reference/supported-agents.md` and its zh-CN copy name three tiers (Baseline: oh-my-pi) and add omp's install notes and a Capabilities column that states what Baseline lacks; `README.md` and `README.zh-CN.md` change together the same way. Mention that under `--yolo` omp still asks where the user configured `deny`/`prompt` policies or `tools.restrictedFolders`.
4. **Tests:** omp catalog entry, fresh-chat and mission argv (bypass, `--add-dir`, appended system prompt, `--` first turn), resume argv with `--session-id`, permission stripping in direct chats, and the command-preview expectations.

**Non-goals:** Devin (#1545) and Qoder (#1606); any dedicated omp adapter (session-store discovery, hooks, `omp models`); changes to the generic adapter beyond what omp needs.

## Prerequisites and rules

- `omp` is not installed on this Mac yet. Jason installs it and signs it in to DeepSeek. Implement from the documented mapping first; when you reach the probe or a live check and `omp` is missing or has no DeepSeek sign-in, ask through `runner ask` and wait. Never install omp, change its authentication or point it at another provider yourselves.
- omp is a bring-your-own-provider harness: every live run uses an explicit `deepseek/...` model. If DeepSeek is unavailable, record the check as Blocked.
- `runner-web`'s Worker (`worker/heartbeat.ts`, `RUNTIMES`) rejects a whole heartbeat that names an unknown runtime, so the `omp` heartbeat key needs the Worker change deployed first. Say so in the PR description as a merge prerequisite; do not change `runner-web`.

## Validation and handoffs

- **`coder`:** `make verify`, `python3 script/check-guide-translations.py`, `git diff --check`. Loop any new async or PTY test 20 times with `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'`.
- **`reviewer`:** review the omp delta and the docs commits from `aff85a99` on, and confirm the generic adapter's earlier review findings are closed. Apply `reviewed` on the clean head and name the commit.
- **`qa`:** hold `script/qa-lock`, append results to `docs/tests/runs/1527-generic-runtime-adapter-mac.md`. Run the checks blocked on 2026-12-07 (Codex / Claude Code / pi launch, resume and OSC 7501 status; mission stopped-slot and paused overlays in light and dark; the remote saved stopped-slot overlay in one theme) plus omp end to end on DeepSeek: Settings → Agents shows omp detected and enabled with the no-hooks card and command preview; a direct chat takes its first turn; a mission slot on omp edits a file and runs a command unattended in an untrusted `/tmp` folder and posts and reads through `runner msg`; status moves through working to done or idle; Stop → Resume continues the same conversation; a model and thinking override reaches argv. Windows stays unverified for omp and is labeled so.

## Authorization

Approved crew: `neon trio` (`coder`, `reviewer`, `qa`), authorized by Jason on 2026-12-10. Commit on `feat/1527-generic-runtime-adapter` with this brief folded into the omp commit, push (`--force-with-lease` when folding), and keep #1607's description current: `Fixes #1527` and `Fixes #1605`, the Worker prerequisite, and which checks ran. Keep `core-review` and `risk-medium`, `needs-live-test` until every selected check passes, and `reviewed` per the reviewer. Convert #1607 to ready for review once review and QA pass, and drive CI green on both platforms. Do not merge.
