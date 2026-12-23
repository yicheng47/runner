# Implementation plan: discover nodes and operate remote missions from the CLI (#1537)

Tactical plan for [docs/features/1537-remote-cli.md](../features/1537-remote-cli.md) ([Issue #1537](https://github.com/yicheng47/runner/issues/1537)). Follow-up slices are tracked separately in [#1806](https://github.com/yicheng47/runner/issues/1806), [#1807](https://github.com/yicheng47/runner/issues/1807), and [#1808](https://github.com/yicheng47/runner/issues/1808).

## Goal and commit shape

Land Slice 1 in one pull request against `main` from branch `feat/1537-remote-cli` (worktree `.worktrees/feat-1537-remote-cli`), structured into 3–4 clean, independently compiling commits:

1. `feat(companion): allow crewless remote StartMission behind feature gate` (`runner-core`, `runner-daemon`, `runner-app`)
2. `feat(cli): add runner node list/show and global --node resolution` (`runner-cli`)
3. `feat(cli): support remote mission launch and lifecycle via --node` (`runner-cli`)
4. `docs(cli): document runner node and remote mission CLI` (`runner-core` skill, `runner-cli` help/goldens, `docs/guide/`, `docs/tests/regression/`, plus the spec and this plan folded cleanly)

## Phase 1 — Companion protocol and daemon (`runner-core`, `runner-daemon`, `runner-app`)

### 1.1 Relax `ActionRequest::StartMission.crew` (`crates/runner-core/src/companion/`)

- In `crates/runner-core/src/companion/actions.rs`:
  - Change `ActionRequest::StartMission.crew` from `String` to `#[serde(default, skip_serializing_if = "Option::is_none")] crew: Option<String>`.
  - Update `ActionRequest::field_problem` for `"startMission"` from `crew: String => "a string"` to check `crew` only when present (`value.get("crew").is_some()` → `Option<String> => "a string or null"`), so missing or `null` `crew` is accepted while invalid non-string values (e.g. numbers/booleans) still produce `badRequest`.
- In `crates/runner-core/src/companion/mod.rs`:
  - Define `pub const CREWLESS_MISSION_START_FEATURE: &str = "crewlessMissionStart";` (or add `"crewlessMissionStart"` directly alongside `"worktreeStart"` in `crates/runner-daemon/src/companion/mod.rs` and mirror the constant in `runner-core` so CLI and daemon share the string).
- In `crates/runner-core/src/companion/tests.rs`:
  - Update the `ActionRequest::StartMission` construction site (`crew: Some(...)`).
  - Keep `crates/runner-core/src/companion/fixtures/start_mission.json` unchanged and verify it still round-trips identically with `"crew": "crew-a"`.
  - Add round-trip and decode tests for crewless `StartMission` (both `"crew"` omitted and `"crew": null`) and invalid non-string `"crew": 123` → `BadRequest`.
  - Assert `"crewlessMissionStart"` is NOT in `ActionRequest::NAMES` (it is a capability flag like `"worktreeStart"`, not a request type).

### 1.2 Host handler and client route guard (`crates/runner-daemon/src/companion/`, `crates/runner-daemon/src/remote/client/route.rs`)

- In `crates/runner-daemon/src/companion/mod.rs`:
  - Add `"crewlessMissionStart"` to `pub(crate) const FEATURES`.
- In `crates/runner-daemon/src/companion/actions.rs`:
  - In `ActionRequest::StartMission { crew, .. }`, pass `crew_id: crew` (already `Option<String>` on `p::MissionStart` in `ops::mission::mission_start_impl_with_size`).
  - Reject an empty/whitespace-only `Some("")` crew string cleanly with `bad_request()` rather than looking up an empty ID.
  - Update the test helper at line ~3804 (`crew: Some(...)`) and add a daemon companion test exercising `ActionRequest::StartMission { crew: None, .. }` followed by `ActionRequest::AddMissionRole`.
- In `crates/runner-daemon/src/remote/client/route.rs`:
  - Generalize `required_worktree_features` (around line 2325) into a helper returning `Option<(&'static [&'static str], &'static str)>` (or add a companion `required_feature_error` alongside it) so:
    - `StartMission { worktree: Some(_), .. }` continues checking `&["startMission", "worktreeStart"]` with `WORKTREE_UNSUPPORTED_ERROR`.
    - `StartMission { crew: None, .. }` checks `&["startMission", "crewlessMissionStart"]` with a dedicated message (`"The remote computer requires a newer Runner version to start a mission without a crew. Pass --crew <name> or update Runner on that computer."`).
    - When BOTH `crew: None` and `worktree: Some(_)` are set, check both requirements!
  - Update the two `ActionRequest::StartMission` test sites in `route.rs` (lines ~8189, ~8425) to `crew: Some(...)` and add a route-level test verifying refusal when the host's `Welcome.features` omits `"crewlessMissionStart"`.

### 1.3 Desktop call site (`crates/runner-app/src/surfaces/front_page/client.rs`)

- Update `ActionRequest::StartMission` around line 1494 to pass `crew: Some(crew)` (desktop UI still requires choosing a crew in its launcher; no UI change).

## Phase 2 — CLI transport, `runner node`, and global `--node` (`crates/runner-cli/`)

### 2.1 Typed remote methods on `SocketClient` and `Caller`

- In `crates/runner-cli/src/client.rs`:
  - Add typed methods on `SocketClient` wrapping `invoke_protocol`:
    - `remote_status(&self) -> Result<runner_core::remote::RemoteStatus, ClientError>`
    - `remote_trust(&self) -> Result<runner_core::remote::RemoteTrust, ClientError>`
    - `remote_computers(&self) -> Result<Vec<runner_core::remote::Computer>, ClientError>`
    - `remote_overview(&self, computer: String) -> Result<runner_core::companion::Overview, ClientError>` (unwrapping `RemoteOverview`)
    - `remote_request(&self, computer: String, request: runner_core::companion::ClientMessage) -> Result<runner_core::remote::RemoteResult, ClientError>`
  - Do **not** register any `remote_*` RPC in `call_daemon` / `runner call`; keep `generic_call_has_no_remote_requests` green.
- In `crates/runner-cli/src/command/shared.rs`:
  - Add matching async trait methods on `Caller` (with default unimplemented errors for unrelated unit-test mocks, implemented on `SocketClient` and on remote unit-test fake callers) so every `node` and remote `mission` flow is unit-testable without spawning daemons.

### 2.2 Clap definitions and parsing (`crates/runner-cli/src/command/cli.rs`, `crates/runner-cli/src/command.rs`)

- In `crates/runner-cli/src/command/cli.rs`:
  - Add global flag on `Cli`:
    ```rust
    /// Target a paired remote node (or `local`) by name, fingerprint, or unique hex prefix.
    #[arg(long, global = true, value_name = "NODE")]
    pub(super) node: Option<String>,
    ```
  - Add top-level `Command::Node`:
    ```rust
    /// List accessible nodes or inspect a node's projects, crews, roles, and runtimes.
    #[command(visible_alias = "nodes")]
    Node {
        #[command(subcommand)]
        command: Option<NodeCommand>,
    },
    ```
    with `enum NodeCommand { List, Show { node: String } }`.
- In `crates/runner-cli/src/command.rs`:
  - **Important sanitizer fix:** update `write_subcommand_invocation` so `--node <VALUE>` skips the value argument (and `--node=<VALUE>` is skipped as a single flag token), preserving diagnostic sanitization for malformed `runner --node studio session send ...` invocations.
  - Ensure `Command::Remote`, `Command::Hook`, and `Command::Help` check `cli.node.is_some()` first! Do NOT silently ignore `--node` on `runner --node studio remote status` or `runner --node studio help` — reject `--node` with exit `2` on commands that never accept it (except `help` / `--help`? Clap intercepts `--help` before `run`; for `runner --node studio help`, fail with exit `2` rather than ignoring `--node`).
  - Ensure `run_local` (which intercepts `msg post`/`msg read`/`ask` inside a mission) does NOT run before rejecting `--node`! Validate `cli.node` at the top of `validate_remote_with` (and before `run_local` when `cli.node.is_some()`) so `runner --node studio msg post ...` inside a mission exits `2` cleanly rather than posting locally!

### 2.3 Node model, listing, resolution, and `runner node show` (`crates/runner-cli/src/command/node.rs`)

Create `crates/runner-cli/src/command/node.rs` (wired into `command.rs` and `output.rs`):

- **Current node synthesis (`build_node_list`):**
  - Call `remote_status()`, `remote_trust()`, and `remote_computers()`.
  - Find any `is_self` entry in `remote_computers()`; if absent (normal when not signed in to Runner relay, e.g. LAN/Tailscale-only or fresh local install), synthesize the current node from:
    - `name`: `status.host_name` → fallback to `HostInfo::current().hostname` → fallback `"This computer"`
    - `id`: `trust.fingerprint.or(status.fingerprint).unwrap_or_else(|| "local".to_owned())`
    - `platform` / `arch` / `runner_version`: from `HostInfo::current()`
    - `current: true`, `online: true`, `turned_off: false`, `active_route: None`, `active_rtt_ms: None`, `available_routes: []`.
  - If `remote_computers()` DID include an `is_self` entry, merge `HostInfo::current()` / `trust.fingerprint` so `platform`, `arch`, `runner_version`, and `id` are never blank, and force `current: true`, `online: true`.
  - Filter remote entries to `paired && !is_self` for `runner node list` (keep the full raw `Vec<Computer>` available inside `resolve_node` so targeting an unpaired computer gives a clear "pair it first" error instead of a generic "not found").
  - Sort remote entries: `online && !turned_off` first, then `!turned_off && !online`, then `turned_off`; tie-break by lowercase `name`, then `id`.
- **Node resolution (`resolve_node(client, raw)`):**
  - Trim `raw`; reject empty with exit `2`.
  - If `raw.eq_ignore_ascii_case("local")` → `ResolvedNode::Local(current_node)`.
  - Normalize hex helper `normalize_hex(s)`: strip ASCII whitespace and lowercase; `is_hex` checks non-empty all ASCII hex digits.
  - Matching precedence across `[current_node] + paired_remote_nodes`:
    1. Exact normalized fingerprint match (20 hex chars, spaces ignored).
    2. Exact `name` match (if multiple nodes share the exact name, fail with exit `2` listing their names and fingerprints).
    3. Unique nonempty hex prefix match on normalized fingerprint (spaces ignored; if multiple match, fail with exit `2` listing candidates).
  - If no current/paired match: check unpaired entries from `remote_computers()`; if one matches by name/fingerprint/prefix, fail with exit `2`: `"node <name> (<fp>) is not paired; pair it first with \`runner remote pair\` or Settings → Remote access"`. Otherwise fail with exit `2`: `"node not found: <raw>; run \`runner node list\` to see accessible nodes"`.
  - If resolved to a paired remote node with `turned_off == true`: fail with exit `1`: `"remote access to <name> is turned off in Settings → Remote access"`.
  - Note on `BusContext::Mission(_)`: inside a mission, `resolve_node` refuses any remote resolution with exit `2` (`"targeting remote nodes with --node is not allowed inside a mission; ask the person or an external operator"`). For `runner node show <node>` inside a mission, allow `local` / current computer or refuse remote with the same clear exit `2` message; `runner node list` is read-only and allowed anywhere (or verify whether `node list` works cleanly inside a mission — yes, read-only discovery never mutates state).
- **`runner node show <node>`:**
  - If resolved to `Local`: build catalog from local daemon queries (`project_list`, `crew_list`, `role_list`, `runtime_list`) and serialize to the same `{ node, projects, crews, roles, runtimes, recent_folders }` JSON schema (`recent_folders: []` locally or omitted/empty).
  - If resolved to `Remote(computer)`: send `ClientMessage::Action(Box::new(ActionRequest::Catalog { id: 0 }))` via `remote_request`, parse `Catalog`, and serialize `{ node, projects, crews, roles, runtimes, recent_folders }`.
  - Note: reuse `Catalog` structures directly so `projects` includes `path`, `crews` includes `slots` (`handle`, `role`), `roles` includes `handle`/`name`/`runtime`/`model`/`effort`, and `runtimes` includes `name`/`label`/`available`/`default_model`.

### 2.4 Output rendering (`crates/runner-cli/src/output.rs`)

- Add `View::NodeList` and `View::NodeShow` to `output::View` and wire `output_view(&cli.command)` in `command/shared.rs`.
- `View::NodeList`:
  - Table: `NAME | ID | PLATFORM | STATUS | ROUTE`.
  - Current row renders `NAME` as `<name> (current)` and `ROUTE` as `local`.
  - `-q` prints one `id` per line (handled automatically by `ids()` since each object has `"id"`).
- `View::NodeShow`:
  - Key-value header: `NAME`, `ID`, `CURRENT` (`yes`/`no`), `PLATFORM`, `VERSION`, `STATUS`, `ROUTE`.
  - Sections (omitted if empty): `PROJECTS`, `CREWS`, `ROLES`, `RUNTIMES`.
  - `-q` prints `value["node"]["id"]` (add explicit arm in `machine_lines` for `View::NodeShow`).

## Phase 3 — Remote mission operations (`crates/runner-cli/src/command/remote_mission.rs`)

Create `crates/runner-cli/src/command/remote_mission.rs` for clean separation from local `mission.rs`, keeping `mission.rs` untouched for local callers and routing through `run_remote_mission` whenever `--node` resolves to `ResolvedNode::Remote(computer)`.

### 3.1 Pre-connect validation (`validate_remote_with`)

When `cli.node` is `Some(raw)`:
- Reject blank `raw` with exit `2`.
- Reject `BusContext::Mission(_)` unless `raw.eq_ignore_ascii_case("local")` (and after connecting, still reject if `raw` resolves to a remote node).
- Check supported command matrix:
  - Always rejected with `--node` (even for `local`? Wait: for `--node local` or `--node <current>`, wait — if someone runs `runner --node local role list` vs `runner --node studio role list`, failing consistently on unsupported command groups whenever `--node` is passed avoids confusing divergent behavior where `--node local` accepts commands that `--node studio` rejects; OR only failing when targeting a remote node. **Decision:** reject unsupported command groups whenever `--node` is present, with a clear message: `"runner <cmd>: --node currently supports only \`mission list|show|start|add-role|remove-role|stop|resume|archive\` (run \`runner node list\` to inspect nodes)"`, so scripts behave identically regardless of whether the selected node happens to be current or remote!).
  - Wait — double-check `runner node show` + `--node`: reject `--node` on `runner node` itself (exit `2`: `"--node is not used with \`runner node\`; pass the node as a positional argument to \`runner node show <node>\`"`).
- When `cli.node` resolves to `ResolvedNode::Local`: dispatch straight to existing `run_mission(...)` so local behavior (including `--cwd`, project inference, chat linking) is 100% preserved!
- When `cli.node` resolves to `ResolvedNode::Remote(node)`:
  - Reject local-only flags with exit `2`:
    - `MissionCommand::List { linked_here: true, .. }` → `"--linked-here is only available for local Runner chats"`
    - `MissionCommand::Start { no_report: true, .. }` → `"--no-report is only available for local Runner chats; remote missions cannot link to a local chat"`
    - `MissionCommand::AddRole { target: Some(_), .. }` → `"--target is not yet supported with --node"`
    - `MissionCommand::Start { project: None, cwd: None, .. }` → `"remote mission start requires --project or --cwd (local working directory is not inherited)"`
    - `MissionCommand::Show/Stop/Resume/Archive { mission: None }` → `"a mission reference is required with --node"`

### 3.2 Remote mission helpers and constants

- `const DEFAULT_REMOTE_COLS: u16 = 120;`
- `const DEFAULT_REMOTE_ROWS: u16 = 40;`
- `resolve_remote_mission(overview: &Overview, target: &str) -> Result<&overview::Mission, CliError>`:
  - Reject blank `target` with exit `2`.
  - Exact ID match first; otherwise unique prefix match across `overview.missions`. Missing → exit `2`; ambiguous → exit `2` listing matching IDs and titles.
- `resolve_remote_crew(catalog: &Catalog, target: &str) -> Result<&CatalogCrew, CliError>`:
  - Exact ID match first, then exact name match (error with exit `2` if ambiguous or missing).
- `resolve_remote_project(catalog: &Catalog, target: &str) -> Result<&CatalogProject, CliError>`:
  - Exact ID match first, then exact name match (error with exit `2` if ambiguous or missing).
- `resolve_remote_role(catalog: &Catalog, target: &str) -> Result<&CatalogRole, CliError>`:
  - Strip leading `@`; match `role.handle == clean || role.id == target` (error with exit `2` if missing or ambiguous).
- `map_companion_session_status(status: &companion::SessionStatus) -> (lifecycle, state, is_live)`:
  - `Status::Starting` → `("starting", "starting", true)`
  - `Status::Working` → `("running", "working", true)`
  - `Status::Idle` → `("running", "idle", true)`
  - `Status::NeedsYou` → `("running", "needs_you", true)`
  - `Status::Stopped` → `("stopped", "stopped", false)`
  - `Status::Error` → `("error", "error", false)`
- `map_companion_phase(phase: Option<&companion::MissionPhase>) -> Option<&'static str>`:
  - `NeedsYou => "needs_you"`, `Failed => "failed"`, `Interrupted => "interrupted"`, `Working => "working"`, `Settled => "settled"`, `Ended => "ended"`.

### 3.3 Per-subcommand remote execution & JSON normalization

1. **`mission list [--crew <crew>]`:**
   - Fetch `Overview` (and `Catalog` if `--crew` is passed or to populate `crew_id` when available).
   - If `--crew` is given: resolve `CatalogCrew` and filter `overview.missions` where `m.crew == resolved_crew.name` (remember `Overview.Mission.crew` is the crew **name**, not ID!).
   - Map each mission to a JSON object matching `output::render_mission_list` and local `mission list --json`:
     - `id`, `node` (`computer.id`), `crew_id` (matched from `Catalog` by name, else `null`), `crew_name` (`None` if `m.crew.is_empty()`), `project_id` (`m.project`), `title`, `status` (`"running"` / `"stopped"`), `cwd` (`m.cwd`), `pinned_at` (`null`), `linked_chat`, `pending_ask_count` (`m.asks.len()`), `phase`, `session_statuses` (paired `[session_id, {"lifecycle": ...}]` for each member in `m.members`), `any_session_live`, `all_sessions_live`.
2. **`mission show <mission>`:**
   - Fetch `Overview`, resolve mission by ID/prefix.
   - Fetch `Catalog` (best-effort for `crew_id`) and `ClientMessage::Feed { id: 0, mission: m.id, before: None, limit: 1 }` (best-effort for `FeedPage.goal`).
   - Normalize to local `mission show --json` shape consumed by `output::render_mission_show`:
     - `node` (`computer.id`), `mission` (`id`, `crew_id`, `project_id`, `title`, `status`, `goal_override`, `cwd`, `started_at: null`, `linked_chat`), `phase`, `crew` (`{"id", "name"}` or `null`), `sessions` (from `m.members` joined with `overview.sessions`), `latest_session_status_by_handle`, `pending_asks` (from `m.asks`), `pending_ask_count`, `live_session_count`, `stopped_session_count`, `crashed_session_count`, `dismissed_asks: []`, `recent_warnings: []`.
3. **`mission start`:**
   - Read `--goal` / `--goal-file` locally (`read_text`).
   - Fetch `Catalog` via `remote_request` (this also returns `RemoteResult.features`!).
   - Resolve `--crew` (if `Some`) against `Catalog.crews`. If `crew` is `None`:
     - Verify `features.contains("crewlessMissionStart")`; if missing, return exit `1` upgrade error without sending `StartMission`.
   - Resolve `--project` (if `Some`) against `Catalog.projects`.
   - Pass `--cwd` verbatim as `Option<String>` (`path.to_string_lossy().into_owned()` — NEVER call `absolute_path`!).
   - If `cwd.is_none()`, require the resolved `CatalogProject.path` to be `Some` (otherwise exit `2`: `"project <name> on <node> has no default path; pass --cwd <remote-path>"`).
   - If `--worktree` is `Some(branch)`:
     - Verify `features.contains("worktreeStart")`; if missing, return exit `1` upgrade error.
     - Build `WorktreeSpec { branch, base }`.
   - Send `ActionRequest::StartMission { id: 0, crew: resolved_crew_id, project: resolved_project_id, title, goal, cwd, worktree, cols: DEFAULT_REMOTE_COLS, rows: DEFAULT_REMOTE_ROWS }`.
   - Extract returned `mission` ID from `{"mission": "<id>"}`.
   - Fetch `remote_overview` (best-effort) to populate `cwd` (especially when `--worktree` created a linked worktree path on the remote host!), falling back to request fields if the overview lookup fails.
   - Return normalized `{"node": computer.id, "mission": {"id", "crew_id", "crew_name", "project_id", "title", "status": "running", "goal_override", "cwd", "started_at": null, "linked_chat": null}, "goal": goal.unwrap_or_default()}`.
4. **`mission add-role <mission> <role>`:**
   - Read `--task` / `--task-file` locally (`read_text`).
   - Fetch `Overview` + `Catalog`, resolve `mission` (ID/prefix) and `role` (handle/ID).
   - Map `speed` (`Option<SpeedArg>` → `Option<String>`: `Inherit => None`, `Standard => Some("standard")`, `Fast => Some("fast")`).
   - Send `ActionRequest::AddMissionRole { id: 0, mission, role, handle, runtime, model, effort, speed, task, cols: DEFAULT_REMOTE_COLS, rows: DEFAULT_REMOTE_ROWS }`.
   - Map companion `{"mission", "handle", "session"}` → `{"node": computer.id, "mission_id", "handle", "session_id"}` (renders identically with `View::RoleChange("Added role")` and `-q` prints `handle`).
5. **`mission remove-role <mission> <handle>`:**
   - Fetch `Overview`, resolve `mission` (ID/prefix).
   - Send `ActionRequest::RemoveMissionRole { id: 0, mission, handle: handle.trim_start_matches('@').to_owned() }`.
   - Map companion `{"mission", "handle", "session"}` → `{"node": computer.id, "mission_id", "handle", "session_id"}` (renders identically with `View::RoleChange("Removed role")` and `-q` prints `handle`).
6. **`mission stop` / `resume` / `archive`:**
   - Fetch `Overview`, resolve `mission` (ID/prefix), capture mission metadata (title, crew name, project, cwd).
   - Send `StopMission`, `ResumeMission { restore_in_main: false, cols: DEFAULT_REMOTE_COLS, rows: DEFAULT_REMOTE_ROWS }`, or `Archive { target: ActionTarget { kind: ActionKind::Mission, id }, with_missions: false }`.
   - Return normalized `View::Mission` JSON (`{"node": computer.id, "id", "title", "status", "crew_id", "crew_name", "project_id", "cwd", ...}`) so `-q` prints the mission ID and human output matches local `mission stop|resume|archive`.

## Phase 4 — Help, managed agent skill, goldens, and docs

1. **`crates/runner-cli/src/help.rs`:**
   - Add `runner node [list|show]` (alias `nodes`) and `--node <node>` to `USAGE`.
   - Add `"node"` to `AGENT_TOP_LEVEL_COMMANDS`.
   - Add a `REMOTE NODES` section to `AGENT_GUIDE` covering `runner node list` / `runner nodes`, `runner node show <node>`, and `--node <node>` with `mission list|show|start|add-role|remove-role|stop|resume|archive`, plus the mission-caller ban and local-cwd non-inheritance rule.
   - Keep `runner remote` strictly excluded from `AGENT_GUIDE` and `AGENT_TOP_LEVEL_COMMANDS` (existing test `agent_guide_names_agent_commands_and_excludes_person_only_remote` continues passing).
2. **`crates/runner-core/src/protocol/agent_skill.rs`:**
   - Add a concise paragraph/rule covering `runner node list` / `runner node show <node>` and `--node <node>` for starting and managing remote missions, with matching unit test assertions.
3. **CLI goldens & generated reference:**
   - Update `crates/runner-cli/tests/golden.rs` and `crates/runner-cli/tests/goldens/cli.txt` (including `runner node list`, `runner nodes`, `runner node show local`, `runner --node local mission list`, and error-case blocks for `--node` guardrails).
   - Run `make guide-cli` to regenerate `docs/guide/reference/cli.md` and `docs/guide/zh-CN/reference/cli.md`, then verify with `make guide-cli-check` (which also runs `script/check-guide-translations.py`).
4. **User guide & regression docs (EN + `zh-CN`):**
   - `docs/guide/guides/drive-runner-from-agents.md` and `docs/guide/zh-CN/guides/drive-runner-from-agents.md`: add remote-node discovery and `--node` mission launch workflow.
   - `docs/guide/guides/remote-access.md` and `docs/guide/zh-CN/guides/remote-access.md`: add CLI remote mission operation (`runner node` + `--node`) alongside existing `runner remote` pairing docs.
   - `docs/guide/concepts/missions.md` and `docs/guide/zh-CN/concepts/missions.md`: brief note on launching/managing missions on paired computers via `--node`.
   - `docs/tests/regression/cli.md` (and `docs/tests/regression/remote.md` if appropriate): add regression test case(s) for `runner node` and `runner --node <host> mission start|list|show|add-role|remove-role|stop|resume|archive`.

## Verification plan

### Automated checks

1. **Workspace verification:** `make verify` and `make guide-cli-check`.
2. **Unit tests (`runner-core`, `runner-daemon`, `runner-cli`):**
   - Companion wire compat for `StartMission` (`Some(crew)`, `None`, omitted, invalid type) and `"crewlessMissionStart"` capability advertisement & route guard.
   - Node listing synthesis (no relay login / `remote_computers()` without `is_self`, signed-in with `is_self`, online-first sorting, unpaired omission, `turned_off` display).
   - Node resolution (`local`, exact fingerprint, spaced vs unspaced hex prefix, exact name, ambiguous name/prefix exit `2`, unpaired exit `2`, turned-off exit `1`, mission-caller ban exit `2`).
   - Remote mission CLI validation (before/after `--node` placement, `write_subcommand_invocation` with `--node <val>`, unsupported command exit `2`, local-only flag exit `2`, missing `--project`/`--cwd` exit `2`, pathless remote project exit `2`, raw remote `--cwd` never canonicalized locally).
   - Remote mission handler unit tests with mock `Caller` covering `list` (with and without `--crew` verifying `Overview.Mission.crew` name filtering), `show` (including `FeedPage.goal`), `start` (crew, crewless, worktree, old-host capability errors), `add-role`, `remove-role`, `stop`, `resume`, `archive`, and `runner call` remote-RPC rejection.
3. **Two-daemon end-to-end integration test (`crates/runner-cli/tests/remote_nodes.rs`):**
   - Spin up two isolated `runnerd` instances (host + client) paired via one-time LAN pairing link (`runner://pair` on loopback), run the real `runner-agent-cli` binary for `node list`, `nodes`, `node show`, `mission start` (crew + crewless + worktree), `mission list`, `mission show`, `mission add-role`, `mission remove-role`, `mission stop`, `mission resume`, `mission archive`, and mission-caller refusal.
   - Stress-loop the new two-daemon integration test 20× per `AGENTS.md`:
     `cargo nextest run -p runner-cli --stress-count 20 -E 'test(remote_nodes)'`.

### Live QA (macOS — same-Mac two-host fixture)

Run in `qa` role (`neon trio`) and record in `docs/tests/runs/1537-remote-cli-mac.md` following the verification table in [docs/features/1537-remote-cli.md](../features/1537-remote-cli.md#verification):

- Pair two isolated dev instances (host + client) on the same Mac.
- Verify `runner nodes`, `runner node list`, and `runner node show <host>` (`--json`, `-q`, and human output), including `(current)` labeling when unpaired and paired.
- Start a crew mission and a crewless worktree mission on the remote host via `--node`, run `mission add-role` / `remove-role`, inspect via `mission list` / `show`, and run `stop` / `resume` / `archive`, verifying visual reflection in the remote host desktop UI.
- Verify `--node local` / `--node <current>` passthrough, mission-caller refusal, and unsupported-command / local-only-flag exit `2` messages.
