# Discover nodes and operate remote missions from the CLI (#1537)

## Starting point

- **Issue / PR:** [#1537](https://github.com/yicheng47/runner/issues/1537), draft [PR #1809](https://github.com/yicheng47/runner/pull/1809) (`feat/1537-remote-cli`)
- **Worktree:** `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1537-remote-cli` (root on `main`; own `target/`, never share `CARGO_TARGET_DIR`)
- **Base commit:** `448b57b8` (spec + impl plan on `origin/main` `b2cf5562`)
- **Sibling worktrees (do not edit or assume landed):** `.worktrees/fix-818-non-blocking-terminal` (`astra-trio` `01MAGEM85HRECA5GJ4D090YGY9`), `.worktrees/fix-1679-remote-auto-take-recovery` (`neon trio` `01MAGEKZETQPBQPC4SBAH347DA`), `.worktrees/feat-1545-devin-cli-runtime`, `.worktrees/feat-1741-ci-time`, `.worktrees/feat-wsl`, `.worktrees/fix-1705-island-rim-density`, `.worktrees/fix-1736-workspace-scans`, `.worktrees/preview`.

## Authoritative spec and plan

Read [`docs/features/1537-remote-cli.md`](../../features/1537-remote-cli.md), [`docs/impls/1537-remote-cli.md`](../1537-remote-cli.md), and [`AGENTS.md`](../../../AGENTS.md) first. The feature spec governs contract, guardrails, and verification; the plan governs tactical mechanics (with the audit clarifications below taking precedence).

## Read first

- `crates/runner-core/src/companion/{actions.rs,mod.rs,overview.rs,messages.rs,status.rs,tests.rs}` and `remote/{client.rs,status.rs,identity.rs}`
- `crates/runner-daemon/src/companion/{mod.rs,actions.rs,core.rs}` and `remote/client/route.rs` (`required_worktree_features`, `WORKTREE_UNSUPPORTED_ERROR`, `Session::request`)
- `crates/runner-app/src/surfaces/front_page/client.rs` (`ActionRequest::StartMission`)
- `crates/runner-cli/src/{client.rs,command.rs,output.rs,help.rs,remote.rs}` and `command/{cli.rs,mission.rs,shared.rs}`
- `crates/runner-core/src/protocol/agent_skill.rs` and `crates/runner-cli/tests/{golden.rs,goldens/cli.txt}`

## Deliverables and boundaries

Execute all 4 phases in [`docs/impls/1537-remote-cli.md`](../1537-remote-cli.md) in 3–4 clean, independently compiling commits (folding this brief and draft spec commit before final push):

1. **Companion & daemon (`runner-core`, `runner-daemon`, `runner-app`):** Make `ActionRequest::StartMission.crew` `Option<String>` (`skip_serializing_if = "Option::is_none"`), accept missing/`null` `crew` while rejecting non-string `crew` in `field_problem`, advertise `"crewlessMissionStart"` in `FEATURES` (not `ActionRequest::NAMES`), reject blank `Some("")` crew in daemon `StartMission` with `bad_request()`, guard crewless `StartMission` in `route.rs` for older hosts, and update desktop `client.rs` to `crew: Some(crew)`.
2. **CLI transport, `runner node`, global `--node` (`runner-cli`):** Add typed `remote_status`, `remote_trust`, `remote_computers`, `remote_overview`, and `remote_request` on `SocketClient` and `Caller` (keep `runner call` closed to `remote_*` RPCs). Add `Command::Node` (`visible_alias = "nodes"`, default `list`, plus `show <node>`) and global `--node <NODE>` (no `RUNNER_NODE` env var). Update `write_subcommand_invocation` to skip `--node <VAL>` / `--node=<VAL>`, reject `--node` on `Remote`/`Hook`/`Help`/`Node` and unsupported commands before `run_local`, enforce `BusContext::Mission(_)` isolation, and render `View::NodeList` and `View::NodeShow`.
3. **Remote `mission` ops (`runner-cli`):** Add `command/remote_mission.rs` for `mission list [--crew]`, `show`, `start` (crew or crewless + `--worktree [--base]`, requiring `--project` or `--cwd`, never resolving local `.`, `120x40` PTY), `add-role`, `remove-role`, `stop`, `resume`, and `archive` with local-schema-compatible `--json`, `-q`, and human output. Add unit tests and the two-daemon encrypted LAN integration test (`crates/runner-cli/tests/remote_nodes.rs`).
4. **Help, skill, goldens, docs:** Update `help.rs` (`USAGE`, `AGENT_TOP_LEVEL_COMMANDS`, `AGENT_GUIDE`), `agent_skill.rs`, CLI goldens, `make guide-cli` (`cli.md` EN/`zh-CN`), `drive-runner-from-agents.md`, `remote-access.md`, `concepts/missions.md` (+ `zh-CN`), and `docs/tests/regression/cli.md`.

**Audit clarifications (override any conflicting line in the draft plan):**

- **`Status::Starting` lifecycle:** `output::render_mission_list` counts only `lifecycle == "running"` toward `LIVE` and `displayed_mission_status` flips `"running"` to `"stopped"` if `running == 0 && total > 0` (local `mission_list_summary_impl` maps all live sessions to `lifecycle = "running"`). Map `Status::Starting` to `lifecycle = "running"` (`state = "starting"`, `is_live = true`), not `lifecycle = "starting"`.
- **Dual feature gate in `route.rs`:** When `StartMission` has both `crew: None` and `worktree: Some(_)`, check BOTH `"worktreeStart"` and `"crewlessMissionStart"`; keep `WORKTREE_UNSUPPORTED_ERROR` unchanged for existing worktree tests.
- **Crewless start with 0 crews:** Do not reject remote crewless `mission start` when `catalog.crews` is empty; allow it whenever the host advertises `"crewlessMissionStart"`.
- **`AGENT_GUIDE` remote test:** `agent_guide_names_agent_commands_and_excludes_person_only_remote` asserts `!AGENT_GUIDE.contains("runner remote")`; never write the literal substring `runner remote` in `AGENT_GUIDE` (refer to Settings → Remote access).
- **`HostInfo::current().arch`:** Normalizes `aarch64` to `"arm64"` on Apple Silicon; assert against `HostInfo::current().arch` and align the spec JSON example.

**Non-goals:** Follow-ups #1806 (`wait`, `feed`, `answer`, `dismiss/reopen-question`, `msg post`, metadata), #1807 (remote `session`), #1808 (remote terminal I/O), remote CRUD for `role`/`crew`/`project`/`worktree`, remote `mission unarchive`, or cross-host chat linking.

## Validation and role boundaries

- **`coder`:** Run `make verify`, `make guide-cli-check`, and `cargo nextest run -p runner-cli --stress-count 20 -E 'test(remote_nodes)'` (report filter + count; avoid contending with sibling missions' heavy workspace test runs). Never launch the app.
- **`reviewer`:** Review frozen local commits before QA and before push against every spec item, guardrail, wire-compat check, and test requirement. Never launch the app. After clean review, QA, and final push to PR #1809, add `reviewed` and comment naming that exact head SHA.
- **`qa`:** Only `qa` runs live checks. Acquire `script/qa-lock acquire --timeout 540` first (wait cleanly if sibling missions `#818`/`#1679` hold it) and release after cleanup. Use the same-Mac two-host fixture (two isolated private-`HOME` candidate dev instances; never touch installed Runner or pre-existing user sessions; if unrelated user chats keep the shared dev daemon running, release `qa-lock` once QA's app exits and QA artifacts/temp dirs are cleaned). Run all 4 live checks in `docs/features/1537-remote-cli.md#verification`, record verdict and screenshot paths in `docs/tests/runs/1537-remote-cli-mac.md`, and update PR #1809's body (remove `needs-live-test` only if every required check passes).

## Authorization

Jason approved **`neon trio`** (`coder`, `reviewer`, `qa`) for #1537 / PR #1809. After clean review and live QA, fold this brief and the draft spec commit into clean commits on `feat/1537-remote-cli`, push (`--force-with-lease`), mark PR #1809 ready, update PR title/body (`Fixes #1537`, scope, verification, QA summary), set labels (drop `no-behavior-change`, set `risk-medium`, keep `core-review` if added, `reviewed` from `reviewer` on pushed head, `needs-live-test` per QA verdict), and drive macOS/Windows CI green. **Do NOT merge PR #1809** — stop once CI is green and report through Runner.
