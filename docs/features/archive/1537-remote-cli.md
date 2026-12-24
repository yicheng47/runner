# Discover nodes and operate remote missions from the CLI

[Issue #1537](https://github.com/yicheng47/runner/issues/1537) · Design settled 2026-12-23

## Motivation

The desktop app and iOS companion can already start and manage missions on paired remote computers over Runner's encrypted companion channel (LAN, Tailscale, and hosted relay), and the local `runnerd` daemon already exposes `remote_computers`, `remote_overview`, and `remote_request(computer, ClientMessage)` over the local client protocol. The `runner` CLI, however, can only start and inspect missions on the local daemon: `runner mission` has no target-node selector, `runner remote` is person-only setup and device management (deliberately excluded from `AGENT_GUIDE`), and `runner call` intentionally refuses all `remote_*` RPCs.

Operators, scripts, and orchestrating agents need a safe, ergonomic CLI surface to discover accessible computers, inspect what crews, roles, and projects exist on a remote computer, and start and manage missions on it without opening the desktop UI or SSHing into the remote machine.

## Scope

This spec covers **Slice 1** (#1537): node discovery, the global `--node` targeting mechanism, and remote mission launch and lifecycle. Follow-up slices are tracked as separate issues so each pull request stays tightly scoped and independently verifiable:

- [#1806](https://github.com/yicheng47/runner/issues/1806) — remote mission `wait`, `feed [--watch]`, `answer [--note]`, `dismiss-question`, `reopen-question`, `msg post`, and metadata verbs (`rename`, `pin`/`unpin`, `move`, `link`/`unlink`).
- [#1807](https://github.com/yicheng47/runner/issues/1807) — remote `runner session` commands (`start` with `--prompt`/`--shell`/`--worktree`, `list`, `show`, `stop`, `resume`, `restart`, `archive`, `rename`, `pin`/`unpin`, `fork`).
- [#1808](https://github.com/yicheng47/runner/issues/1808) — deferred remote terminal I/O (`session capture`, `session send`, `session send-key`).

### Settled decisions

1. **Separate agent-safe `runner node` + `--node` from person-only `runner remote`.** Keep `runner remote` (`login`, `logout`, `pair`, `pin`, `devices`, `revoke`, `reset-identity`, `forget`, `computers`, `overview`, `status`) person-only and excluded from `AGENT_GUIDE`. Add `runner node` (documented in `AGENT_GUIDE` and the managed agent skill) and the global `--node <name-or-id>` flag, restricted to the current computer and computers already paired by the person.
2. **Node discovery (`runner node list` / `runner nodes` and `runner node show <node>`).** Add `runner node` with `visible_alias = "nodes"` and optional subcommand defaulting to `list`, so `runner nodes`, `runner node`, and `runner node list` all list accessible nodes, while `runner node show <node>` inspects a single node and its launch catalog.
   - `runner node list` always includes the **current computer** first, explicitly labeled as the current node (`(current)` in text, `"current": true` in JSON), even when the computer is not signed in to Runner relay or has no paired peers. Paired remote computers (`paired && !is_self`) follow, sorted online-first (matching [#1673](https://github.com/yicheng47/runner/issues/1673)), with name, fingerprint, OS/arch, status (`online`, `offline`, or `off` when turned off), and active or available routes. Unpaired computers are omitted until paired through Settings or `runner remote pair`.
   - `runner node show <node>` works for both paired remote nodes and the current computer. It returns the node's identity/status metadata plus its read-only launch catalog — **projects** (`id`, `name`, `path`), **crews** (`id`, `name`, `slots`), **roles** (`handle`, `name`, `runtime`, `model`, `effort`), and **runtimes** (`name`, `label`, `available`, `default_model`) — in one call so agents have everything required for `mission start --node` and `mission add-role --node` without exposing remote `role`, `crew`, or `project` management commands.
3. **Global `--node <name-or-id>` flag (no `RUNNER_NODE` env var).** Define `--node <NODE>` as a clap global option on `Cli` so both `runner --node studio mission start ...` and `runner mission start --node studio ...` parse identically. Omit any `RUNNER_NODE` environment variable so remote targeting stays explicit on each command and cannot leak into local mission commands.
   - **Resolution order:**
     1. Reject empty or blank `--node` with exit `2`.
     2. Literal `local` (case-insensitive) resolves to the current computer.
     3. Match the current computer and paired remote computers by: exact normalized fingerprint (20 lowercase hex chars, ignoring whitespace), exact name match, then unique nonempty hex prefix of the fingerprint (ignoring whitespace, minimum 1 hex char). Ambiguous name or prefix matches fail with exit `2` listing the matching candidates.
     4. If `--node` resolves to an unpaired computer, fail with exit `2` explaining it must be paired first (`runner remote pair` or Settings → Remote access). If it resolves to a paired remote computer whose route policy is turned off (`turned_off`), fail with exit `1` explaining remote access to that computer is turned off in Settings.
     5. If `--node` resolves to the **current computer**, route transparently to the local daemon so multi-node scripts and agents do not need special branching for `"current": true`.
4. **Caller isolation inside a mission (`RUNNER_MISSION_ID` set).** Outside a mission (direct chats and external shells), callers may run `runner node list`, `runner node show`, and supported `--node` commands. Inside a mission (`BusContext::Mission(_)`), passing `--node` to target a remote computer is refused with exit `2` before connecting to any remote host (matching Runner's existing guardrails on `mission add-role`, `mission remove-role`, `mission answer`, and cross-mission writes). `runner node list` and `runner node show` remain read-only; `node show <remote>` is also refused inside a mission (`BusContext::Mission(_)`) so mission slots stay strictly scoped to their own mission.
5. **Fail fast on unsupported commands and local-only flags.** When `--node` targets a remote computer (or before connecting on any command that never supports remote `--node`), unsupported command groups (`role`, `crew`, `project`, `worktree`, `daemon`, `remote`, `call`, `status`, `msg`, `ask`, `session`, and Slice 2+ `mission` subcommands `feed`, `wait`, `answer`, `dismiss-question`, `reopen-question`, `unarchive`, `rename`, `pin`, `unpin`, `move`, `link`, `unlink`) fail with exit `2` naming what `--node` currently supports. When `--node` targets a remote computer on supported `mission` subcommands:
   - Never canonicalize `--cwd` against the local filesystem or default to local `.`; pass `--cwd` as a raw remote path string to the host.
   - Require at least one of `--project` or `--cwd` on remote `mission start` (and if `--project` resolves to a remote project with `path: null` and `--cwd` is omitted, fail with exit `2` asking for `--cwd <remote-path>`).
   - Reject local-only flags `--linked-here` (`mission list`), `--no-report` (`mission start`), and `--target` (`mission add-role`) with exit `2` when targeting a remote computer.
   - Require an explicit `<mission>` argument on remote `mission show`, `stop`, `resume`, and `archive` (matching off-bus local rules).
6. **Backward-compatible crewless remote `StartMission`.** Relax `ActionRequest::StartMission.crew` from `String` to `Option<String>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`) and advertise `"crewlessMissionStart"` in companion `Welcome.features`. Existing payloads with `"crew": "<id>"` serialize and deserialize identically; when `--crew` is omitted on remote `mission start`, the CLI checks that the remote host advertises `"crewlessMissionStart"` (and the daemon's route guard enforces the same check) and fails with a clear upgrade error on older hosts rather than sending an incompatible request.
7. **Deterministic initial PTY size.** Remote `StartMission`, `ResumeMission`, and `AddMissionRole` require `cols` and `rows`. Pass deterministic defaults (`120 × 40`, matching the host defaults and companion fixtures) without adding a terminal-size crate; any desktop or mobile viewer resizes the PTY on attach.
8. **Consistent JSON, `-q`, and human output.** Remote `mission` commands normalize companion `Overview` / `Catalog` / `ActionRequest` results onto the same human tables, key-value summaries, `-q` ID lines, and core JSON field names used by local `runner mission` (`id`, `title`, `status`, `crew_id`, `crew_name`, `project_id`, `cwd`, `phase`, `sessions`, `pending_asks`, `handle`, `mission_id`, `session_id`), adding `"node"` metadata where helpful without breaking existing `output.rs` views. `runner call` stays closed to `remote_*` RPCs.

### Command surface

```text
runner node [list]                        # alias: runner nodes
runner node show <node>

runner --node <node> mission list [--crew <id-or-name>]
runner --node <node> mission show <mission>
runner --node <node> mission start --title <title> [--crew <id-or-name>]
                                   [--goal <text> | --goal-file <path|->]
                                   [--project <id-or-name>] [--cwd <remote-path>]
                                   [--worktree <branch> [--base <ref>]]
runner --node <node> mission add-role <mission> <role>
                                      [--handle <h>] [--runtime <rt>]
                                      [--model <m>] [--effort <e>]
                                      [--speed <inherit|standard|fast>]
                                      [--task <text> | --task-file <path|->]
runner --node <node> mission remove-role <mission> <handle>
runner --node <node> mission stop <mission>
runner --node <node> mission resume <mission>
runner --node <node> mission archive <mission>
```

Because `--node` is global, `runner mission start --node <node> ...` is accepted equivalently.

### `runner node list` and `runner node show`

#### `runner node list` (default subcommand of `runner node`, alias `runner nodes`)

Reads local host identity (`remote_status` + `remote_trust`) and paired peers (`remote_computers`). Always emits the current computer first, followed by paired remote computers sorted online-first (then alphabetically by name, then fingerprint).

- **Human table columns:** `NAME | ID | PLATFORM | STATUS | ROUTE`
  - Current computer: `NAME` is `<host_name> (current)` (falling back to OS hostname when `host_name` is unset), `ID` is the host fingerprint (or `local` if host identity is not initialized yet), `PLATFORM` is `<platform>/<arch>`, `STATUS` is `online`, `ROUTE` is `local`.
  - Remote computer: `NAME` is `computer.name`, `ID` is `computer.fingerprint`, `PLATFORM` is `<platform>/<arch>` (or `-` if unavailable), `STATUS` is `off` when `turned_off`, otherwise `online` / `offline`, `ROUTE` is the active route + RTT (e.g. `LAN · 2 ms`, `Tailscale · 18 ms`, `Relay`) or available routes (`LAN / Tailscale`).
- **JSON (`--json`):** array of node objects:
  ```json
  {
    "id": "a1b2 c3d4 e5f6 7890 abcd",
    "name": "Mac Studio",
    "current": false,
    "online": true,
    "turned_off": false,
    "platform": "macos",
    "arch": "arm64",
    "runner_version": "0.22.2",
    "active_route": "lan",
    "active_rtt_ms": 2,
    "available_routes": ["lan", "tailscale", "relay"]
  }
  ```
- **Quiet (`-q`):** one node ID per line (fingerprint, or `local` for an uninitialized current node).

#### `runner node show <node>`

Resolves `<node>` (accepting `local`, current computer name/fingerprint, or any paired remote computer). For the current computer, builds the catalog from local daemon queries (`project_list`, `crew_list`, `role_list`, `runtime_list`); for a remote computer, fetches `ActionRequest::Catalog` via `remote_request`.

- **Human output:** node summary (`NAME`, `ID`, `CURRENT`, `PLATFORM`, `VERSION`, `STATUS`, `ROUTE`) followed by compact tables for `PROJECTS` (`NAME`, `ID`, `PATH`), `CREWS` (`NAME`, `ID`, `SLOTS`), `ROLES` (`HANDLE`, `NAME`, `RUNTIME`, `MODEL`, `EFFORT`), and `RUNTIMES` (`NAME`, `AVAILABLE`, `DEFAULT MODEL`).
- **JSON (`--json`):** single object containing `"node"` (same shape as `runner node list` items) plus `"projects"`, `"crews"`, `"roles"`, `"runtimes"`, and `"recent_folders"`.
- **Quiet (`-q`):** prints the resolved node `id`.

### Remote `mission` behavior

All remote mission subcommands resolve `<node>` first, verify the caller is not inside a mission, and resolve remote references against the remote host's `Catalog` / `Overview`:

- **Crew resolution (`mission list --crew`, `mission start --crew`):** match `Catalog.crews` by exact ID or exact name. Note that `Overview.Mission.crew` carries the crew **name** (or `""` when crewless), so `mission list --crew` filters `overview.missions` by the resolved crew's name.
- **Project resolution (`mission start --project`):** match `Catalog.projects` by exact ID or exact name; pass the resolved remote project ID to `ActionRequest::StartMission`.
- **Role resolution (`mission add-role`):** match `Catalog.roles` by unique role handle (stripping any leading `@`) or exact role ID; pass the resolved remote role ID to `ActionRequest::AddMissionRole`.
- **Mission resolution (`show`, `add-role`, `remove-role`, `stop`, `resume`, `archive`):** fetch `remote_overview` and match `overview.missions` by exact ID first, otherwise unique nonempty prefix (exiting `2` on missing or ambiguous prefix).
- **`mission show`:** fetches `remote_overview` (mission, members, sessions, pending asks, linked chat, phase, checkout), `Catalog` (to map crew name → `crew_id` when present), and `ClientMessage::Feed { limit: 1, before: None }` (for `FeedPage.goal`, falling back gracefully if feed fetch fails) to build the normalized `mission show` payload.
- **`mission start`:** reads `--goal` / `--goal-file` locally (including `-` for stdin), validates remote `--project` / `--cwd` (never reading local `.`), checks `"crewlessMissionStart"` when `--crew` is omitted and `"worktreeStart"` when `--worktree` is passed, sends `ActionRequest::StartMission`, then fetches `remote_overview` (with a best-effort fallback to request fields if the follow-up overview lags) so `--json`, `-q`, and human output match local `mission start`.
- **`mission add-role` / `remove-role`:** reads `--task` / `--task-file` locally, maps companion `{"mission", "handle", "session"}` to `{"mission_id", "handle", "session_id"}` so `--json`, `-q` (prints `handle`), and human output (`Added role <handle>` / `Removed role <handle>`) match local behavior.
- **`mission stop` / `resume` / `archive`:** sends `ActionRequest::StopMission`, `ActionRequest::ResumeMission { restore_in_main: false, cols: 120, rows: 40 }`, or `ActionRequest::Archive { target: Mission, with_missions: false }` and emits the normalized `View::Mission` response (`-q` prints the mission ID).

### Out of scope

- Remote `mission wait`, `mission feed [--watch]`, `mission answer`, `dismiss-question`, `reopen-question`, `msg post`, `rename`, `pin`, `unpin`, `move`, `link`, `unlink` ([#1806](https://github.com/yicheng47/runner/issues/1806)).
- Remote `runner session` commands ([#1807](https://github.com/yicheng47/runner/issues/1807)).
- Remote `session capture`, `session send`, `session send-key` ([#1808](https://github.com/yicheng47/runner/issues/1808)).
- Remote `role`, `crew`, `project`, or `worktree` CRUD commands.
- `mission unarchive` over `--node` (no companion `Unarchive` action).
- Cross-computer mission-to-local-chat linking (`started_by_session_id` remains host-local).

## Implementation phases

Detailed file-by-file plan lives in [docs/impls/1537-remote-cli.md](https://github.com/yicheng47/runner/blob/v0.22.3/docs/impls/1537-remote-cli.md). High-level phases:

1. **Companion protocol & daemon (`runner-core`, `runner-daemon`, `runner-app`):** relax `ActionRequest::StartMission.crew` to `Option<String>`, advertise `"crewlessMissionStart"` in `FEATURES`, guard crewless `StartMission` in `route.rs` for older hosts, update desktop call site and protocol/companion fixture tests.
2. **CLI transport, `runner node`, and `--node` resolver (`runner-cli`):** expose typed `remote_status`, `remote_trust`, `remote_computers`, `remote_overview`, and `remote_request` on `SocketClient` and `Caller` (keeping `runner call` closed to remote RPCs), add `Command::Node` (`list`/`show`, `visible_alias = "nodes"`), add global `--node`, update `write_subcommand_invocation` and `validate_remote_with` guardrails, and add `output.rs` views for `NodeList` and `NodeShow`.
3. **Remote `mission` operations (`runner-cli`):** implement remote dispatch for `mission list`, `show`, `start`, `add-role`, `remove-role`, `stop`, `resume`, and `archive` over companion RPCs with normalized JSON / `-q` / human output and comprehensive unit + two-daemon integration tests.
4. **Help, skill, and docs (`runner-cli`, `runner-core`, `docs/`):** update `help.rs` (`USAGE`, `AGENT_GUIDE`, `AGENT_TOP_LEVEL_COMMANDS`), `agent_skill.rs`, goldens, regenerated CLI reference (`make guide-cli`), user guides (`drive-runner-from-agents.md`, `remote-access.md`, `concepts/missions.md`, plus `zh-CN`), and regression docs.

## Verification

This touches `runner-core`, `runner-daemon`, `runner-cli`, and `runner-app` (one-line call-site update for `Option<String>` crew), and starts/mutates missions that appear live in the remote desktop app's sidebar and remote view. Record live QA results in `docs/tests/runs/1537-remote-cli-<platform>.md` using the [same-Mac two-host relay/LAN fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos).

| Behavior | Live check and reason |
| --- | --- |
| Node discovery (`runner node list`, `runner nodes`, `runner node show`) | Verify `runner nodes` and `runner node list` show the current computer labeled `(current)` first (both unpaired/signed-out and paired) plus the paired second host online with route info, and `runner node show <node>` prints the second host's projects, crews, roles, and runtimes (`--json` and `-q`). |
| Remote mission launch (crew + crewless + worktree) | Run `runner --node <host> mission start --crew <crew> --project <p> --title ... -q` and crewless `runner mission start --node <host> --project <p> --title ... --worktree <branch> -q` followed by `mission add-role` / `remove-role` on the remote host; confirm both missions appear live in the remote host desktop sidebar (and client remote view) in the expected remote directory/worktree without touching local paths. |
| Remote mission inspect & lifecycle | Run `runner --node <host> mission list`, `mission show <prefix>`, `mission stop <prefix>`, `mission resume <prefix>`, and `mission archive <prefix>`; verify status/state transitions match the remote host UI and `-q` / `--json` output matches local schemas. |
| Guardrails & local passthrough | Verify `--node local` and `--node <current-name>` execute locally; verify `--node <remote>` inside a mission (`RUNNER_MISSION_ID` set) exits `2`; verify unsupported commands (`session capture`, `role list`, `mission wait`) and local-only flags (`--linked-here`, `--no-report`, `--target`) with `--node <remote>` exit `2` cleanly. |

Automated tests (`make verify` and `make guide-cli-check`) must also cover:

- Companion wire compatibility: `start_mission.json` (with `"crew": "crew-a"`) and crewless `StartMission` (`"crew"` omitted or `null`), `ActionRequest::field_problem` rejection of non-string `crew`, `"crewlessMissionStart"` in `FEATURES`, and route feature-gate refusal against an older host lacking `"crewlessMissionStart"` (and `"worktreeStart"`).
- Node resolution and listing: current computer synthesized when `remote_computers()` omits `is_self` (LAN/Tailscale-only or offline), online-first ordering, unpaired computers hidden, `local` / exact fingerprint / exact name / unique hex prefix (ignoring spaces) matching, ambiguous name and ambiguous prefix exit `2`, unpaired and turned-off node errors.
- CLI validation and caller isolation: `BusContext::Mission(_)` refusal of `--node <remote>` and `node show <remote>`, `--node` accepted before and after subcommands, malformed `runner --node studio session send` sanitization in `write_subcommand_invocation`, remote `mission start` requiring `--project` or `--cwd` and never resolving local `.`, pathless remote project requiring `--cwd`, unsupported commands and local-only flags failing with exit `2`, and `runner call` continuing to reject all `remote_*` RPCs.
- End-to-end two-daemon integration test (host + paired client `runnerd` over direct LAN loopback fixture) exercising `node list`, `node show`, crew and crewless `mission start`, `mission list`, `mission show`, `add-role`, `remove-role`, `stop`, `resume`, and `archive` with real companion encryption (looped 20× under nextest stress mode per `AGENTS.md`).
