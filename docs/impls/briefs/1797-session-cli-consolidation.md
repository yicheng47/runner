# Consolidate `runner chat` into `runner session` and unify session commands (#1797)

## Starting point

- **Issue / PR:** [#1797](https://github.com/yicheng47/runner/issues/1797), draft [PR #1799](https://github.com/yicheng47/runner/pull/1799) (`feat/1797-session-cli-consolidation`)
- **Worktree:** `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1797-session-cli-consolidation` (root on `main`; own `target/`, never share `CARGO_TARGET_DIR`)
- **Base commit:** `4c59270f` (spec reviewed clean by Astra on `origin/main` `88b35850`; `origin/main` `f8b3028b` touches READMEs only)
- **Sibling worktrees in flight:** `.worktrees/fix-1273-mission-questions` (active `astra-trio` `01MAE7AX6CRQNCVRG6MJGHC91H`), `.worktrees/feat-1545-devin-cli-runtime`, `.worktrees/feat-1741-ci-time`, `.worktrees/feat-wsl`, `.worktrees/fix-1705-island-rim-density`, `.worktrees/fix-1736-workspace-scans`, `.worktrees/fix-818-non-blocking-terminal`, `.worktrees/preview`. Never edit peer worktrees or assume unmerged work landed.

## Authoritative spec

Read [`docs/features/1797-session-cli-consolidation.md`](../../features/1797-session-cli-consolidation.md) (reviewed clean at `4c59270f`) and [`AGENTS.md`](../../../AGENTS.md) first. The spec governs every CLI, protocol, isolation, doc, test, and live QA requirement.

## Read first

- `crates/runner-core/src/protocol/{session.rs,api.rs,socket.rs,agent_skill.rs}` and `wsl_paths.rs` (`ExecutionTarget`)
- `crates/runner-daemon/src/ops/session.rs` and `ops/session/pane_io.rs` (`session_start_direct`, `session_start_shell_in`, `session_close`, `session_stop`, parity ops, `session_list_scoped`, `verified_drawer_owner`, `verify_mission_caller`)
- `crates/runner-daemon/src/repo/{node.rs,session.rs}` and `session/manager/status.rs` (`ensure_active_sessions`, `create_tab`, `list_archived_direct`, `agent_status` fallback)
- `crates/runner-daemon/src/ops/mission/link.rs`
- `crates/runner-cli/src/{command.rs,env.rs,client.rs,output.rs,help.rs}` and `command/{cli,chat,session,mission,shared}.rs`
- `crates/runner-cli/tests/{goldens/cli.txt,worktree_cli.rs}` and `crates/runner-daemon/src/ops/session/{pane_io/tests.rs,client_tests.rs,launch_definition_output_tests.rs}`

## Deliverables and boundaries

Execute all 3 phases in [`docs/features/1797-session-cli-consolidation.md`](../../features/1797-session-cli-consolidation.md), plus Astra's two non-blocking review notes:

1. **Protocol & daemon (`runner-core`, `runner-daemon`):** Extend `ScopedSessionEntry` and `SessionListFilter` (`kind`, `archived` with `#[serde(default)]`); add distinct wire request `session_list_scoped_v2` backed by `session_list_scoped` so old daemons fail cleanly even on `[]`. Add scoped RPCs sharing `pane_io.rs` resolution/isolation: `session_start_scoped` (chats + standalone `--shell`, carrying `ExecutionTarget` without legacy fallback), `session_show_scoped` (`ScopedSessionShow`), scoped `stop`/`resume`/`restart`/`archive` (preserving `session_archive_direct_with_missions` and `archived_mission_ids`), `unarchive`/`rename`/`pin`/`fork`, and `mission link --chat` resolution. Implement atomic find-or-create single-pane `NodeType::Tab` placement in one `IMMEDIATE` transaction for CLI start and fork (recheck active direct row, reuse repaired tab and return actual `(tab_id, pane_id)`, handle fast shell exits, emit `chat/layout-changed` when created); keep raw `session_start_shell_in` and `ops::session::session_stop` unchanged. Recheck verified drawer ownership right before mission `stop` calls `session_close`; enforce direct-chat kind/archive checks in scoped `rename`/`pin`/`unpin`/`unarchive`/`fork`. **Show notes:** (a) keep `ScopedSessionShow.title` nullable and separate from `live_title` (no `pane_io.rs` display fallback) so `RT-TITLE-04` sees `title=null` + `live_title=D`; (b) match `agent_status.lifecycle` to normalized top-level `lifecycle` (`stopped`/`error`) for persisted stopped/crashed rows without live state (never `Starting`). Wire `45s` `WSL_LAUNCH_REQUEST_TIMEOUT` (scoped start/resume/restart/unarchive), `150s` `FORK_REQUEST_TIMEOUT` (scoped fork), and `request_path` (`cwd`) for `session_start_scoped` in `socket.rs`; update `agent_skill.rs`.
2. **CLI (`runner-cli`):** Drop `runner chat`; add `runner session start` (`[ROLE] | --runtime <rt> | --shell`, `--runtime shell` == `--shell`, `--prompt`/`--prompt-file`, `--target`, unified start JSON with `session_id`/`tab_id`/`pane_id`/`execution_target`); unify bare and filtered `session list` and `show`; add `unarchive`/`rename`/`pin`/`unpin`/`fork`; migrate `mission link --chat` off `resolve_session` (refusing explicit and implicit `mission link` in mission context); refuse legacy `runner call session_*` and `mission_link` in mission context (and forged `caller`); update `help.rs` (drop `RESERVED FOR #562`, keep `remote` in ordinary `USAGE` only and out of `AGENT_GUIDE`); update unit, protocol, `pane_io`, `worktree_cli` (`session_id`), and golden tests.
3. **Docs & regression suite:** Run `make guide-cli` (`cli.md` EN/`zh-CN`). Update `drive-runner-from-agents.md`, `sessions.md`, `projects.md`, `supported-agents.md` (+ `zh-CN`), `docs/arch/arch.md` (§9.2), `docs/tests/full-smoke-test.md`, `docs/tests/regression/cli.md`, `docs/tests/regression/daemon.md` (`DAE-IO-02`), and `.agents/skills/screenshots/SKILL.md`.

**Non-goals:** `--split`/`--wait`/`--keep-open` (#1667), chat-to-chat messaging (#1751), remote CLI targeting (#1537), `session move`/`wait`/`delete`, or changing raw `session_start_shell_in` / `ops::session::session_stop` semantics.

## Validation and role boundaries

- **`coder`:** Clean, buildable commits on `feat/1797-session-cli-consolidation` (fold this brief and draft spec commits into clean PR history before final push). Run `make verify`, `make guide-cli` diff check, `python3 script/check-guide-translations.py`, and `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on new/changed tests waiting on real background work (report filter + count). Never launch the app.
- **`reviewer`:** Review frozen local SHAs before QA and before push against every spec and Verification requirement. Never launch the app. After clean code review, QA, and final push to PR #1799, add `reviewed` and a PR comment naming that exact head SHA.
- **`qa`:** Only `qa` launches the dev app. Acquire `script/qa-lock acquire --timeout 540` first (coordinate with `01MAE7AX6CRQNCVRG6MJGHC91H` if held) and release after cleanup. Preserve pre-existing dev sessions/chats (never wipe dev state or issue blanket `daemon stop` while unrelated user sessions exist; archive only QA-created sessions/missions and `/tmp` folders; release `qa-lock` once QA's app exits and QA artifacts are archived if pre-existing user chats keep the shared dev daemon running). Run all 4 macOS live checks in the spec Verification table (`CLI-WRITE-01`/`CLI-WT-01` with first-turn prompt delivery and Keep-running app-closed launch; `CLI-READ-01`/`CLI-IO-01` with `--tab here`; `CLI-REF-01`/`CLI-PROJ-01`/`WS-SHELL-02`/`WS-DRAWER-02` with standalone, split-pane survivor, and own-drawer shell `stop`; `CLI-LIFE-01`/`MIS-LINK-01`/`MIS-ARCH-03` with keyed fork, `mission link`, and `--with-missions`). Record results, screenshots, and unverified Windows checks (`--target` / WSL `--prompt-file`) in `docs/tests/runs/1797-session-cli-consolidation-mac.md` and update PR #1799's description, keeping `needs-live-test` on.

## Authorization

Jason approved **`neon trio`** (`coder`, `reviewer`, `qa`) for #1797 / PR #1799. After clean review and live QA, the crew may fold this brief and draft spec commits into clean commits on `feat/1797-session-cli-consolidation`, push (`--force-with-lease`), mark PR #1799 ready, update PR title/body (`Fixes #1797`, scope, verification, QA summary), set labels (drop `no-behavior-change`, set `risk-high`, keep `core-review` and `needs-live-test`, plus `reviewed` from `reviewer` on the pushed head), and drive macOS/Windows CI green. **Do NOT merge PR #1799** — stop once CI is green and report final handoff through Runner.
