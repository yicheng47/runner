# Consolidate `runner chat` into `runner session` and unify session commands

[Issue #1797](https://github.com/yicheng47/runner/issues/1797) · Decisions approved 2026-12-22

## Motivation

`runner chat` currently holds a single command (`runner chat start`), which starts a direct-chat session and returns a `session_id`, while `runner session` owns the other nine commands (`list`, `show`, `capture`, `send`, `send-key`, `stop`, `resume`, `restart`, `archive`). Meanwhile pre-[#1530](1530-pane-io.md) commands (`list` without filters, `show`, `stop`, `resume`, `restart`, `archive`) and #1530 commands (filtered `list`, `capture`, `send`, `send-key`) use different resolvers, different JSON shapes, and different mission-caller isolation rules. In addition, the CLI cannot open a standalone terminal tab even though `runnerd` already implements `session_start_shell_in` and all read/write session verbs already work on shells.

Consolidating `chat` into `session` gives every command that creates or targets a `session_id` one home, adds standalone terminal tab creation (`--shell` / `--runtime shell`), fixes prefix resolution and caller isolation across all session verbs, exposes `initial_prompt` (already wired in `runnerd`), and closes parity gaps with `runner mission`.

## Scope

### Settled decisions

1. **Drop `runner chat` completely.** Remove the top-level `chat` subcommand (no hidden or deprecated alias). Runner's managed agent skill in [agent_skill.rs](../../../crates/runner-core/src/protocol/agent_skill.rs) refreshes automatically to match the binary, and `runner help agents` ships version-matched with `runner`. Update bundled docs, guides (including `concepts/projects.md` and `reference/supported-agents.md` plus `zh-CN`), [arch.md](../../arch/arch.md), [full-smoke-test.md](../../tests/full-smoke-test.md), regression tests (`cli.md` and `daemon.md`), and `.agents/skills/screenshots/SKILL.md` in the same pull request.
2. **Unify `runner session list`.** Replace the dual-mode legacy/scoped split with one consistent scoped listing, table format, and JSON schema across unfiltered and filtered calls, using a distinct wire request for the new `--kind`/`--archived` capabilities so older daemons fail cleanly on skew even when returning an empty list.
3. **Expose `--prompt` / `--prompt-file` and standalone `--shell` on `runner session start`.** Wire `--prompt` / `--prompt-file` directly to `StartDirectSessionArgs.initial_prompt`, which `runnerd` already accepts in [session.rs](../../../crates/runner-core/src/protocol/session.rs) and [session.rs](../../../crates/runner-daemon/src/ops/session.rs). Preserve `--target <native|wsl>` from [#988](988-wsl-agent-execution.md) on Windows agent chats. Support both agent chats and standalone terminal tabs (`--shell` / `--runtime shell`) through a dedicated scoped CLI start RPC in `runnerd` that performs atomic find-or-create single-pane `NodeType::Tab` placement for the newly spawned session (leaving raw `session_start_shell_in` untouched for mission drawer and split-pane callers).
4. **Unify reference resolution and caller isolation in `runnerd`.** Move `show`, `stop`, `resume`, `restart`, `archive`, `unarchive`, `rename`, `pin`, `unpin`, `fork`, and `mission link --chat` off client-side legacy `resolve_session` onto a shared daemon-side scoped resolver so prefix matching works across chats, mission members, and shells and mission callers stay isolated (including blocking legacy `session_*` and `mission_link` bypasses through `runner call`). In the scoped CLI `stop` path, recheck drawer ownership for mission callers and close shells cleanly via `session_close` so no unresumable dead shell tab remains while leaving raw `ops::session::session_stop` unchanged for internal callers and `resume_on_launch` tests.
5. **Normalize `runner session show`.** Add a typed scoped show RPC emitting a single JSON object keyed by `session_id` with `kind`, `tab_id`, `pane_id`, `title`, `command`, `execution_target`, `agent_session_key`, and `live_title` across all session kinds (keeping launch `env` private), normalize persisted `stopped`/`crashed` lifecycles when no live status exists, simplify the four overlapping status lines in human output, and surface shell-specific state for `shell` sessions.
6. **Thin parity verbs in scope; `move` and `delete` omitted; `session wait` deferred.** Include scoped daemon-backed wrappers over existing daemon ops (`unarchive`, `rename`, `pin`, `unpin`, `fork`, plus `list --archived` and `--kind`), enforcing direct-chat kind, archive state, and caller isolation in the scoped daemon layer rather than relying on unchecked or UI-idempotent low-level helpers. Omit `move` (projects own tabs rather than individual panes) and permanent `delete` (matching `runner mission`). Leave `session wait` as a separate follow-up if needed later.

### Out of scope

- Splitting panes (`--split`), running commands with `--wait`, and `--keep-open` exited-pane UI remain in [#1667](https://github.com/yicheng47/runner/issues/1667).
- Direct chat-to-chat messaging remains in [#1751](https://github.com/yicheng47/runner/issues/1751).
- Remote CLI targeting remains in [#1537](https://github.com/yicheng47/runner/issues/1537).
- `runner session move`, `runner session wait`, and destructive `runner session delete`.

### Command surface

```text
runner session start     (<role> | --runtime <rt> | --shell)
                         [--model <m>] [--effort <e>] [--speed <inherit|standard|fast>]
                         [--project <p>] [--cwd <dir>] [--worktree <branch> [--base <ref>]]
                         [--target <native|wsl>]
                         [--prompt <text> | --prompt-file <path|->]
runner session list      [--live] [--kind chat|member|shell] [--project <p>] [--mission <m>]
                         [--tab <tab-id|here>] [--search <text>] [--archived]
runner session show      [session]
runner session capture   <session> [--history <n>] [--lines <n>] [--format plain|vt|html] [--trim] [--unwrap]
runner session send      <session> (<text> | --stdin [--raw])
runner session send-key  <session> <key>
runner session stop      <session>
runner session resume    <session>
runner session restart   <session>
runner session archive   <session> [--with-missions]
runner session unarchive <session>
runner session rename    <session> <title>
runner session pin       <session>
runner session unpin     <session>
runner session fork      <session> [--title <title>]
```

### `runner session start`

Replaces `runner chat start` and also opens standalone terminal tabs. Both chat and shell starts go through a dedicated scoped daemon RPC (`session_start_scoped`, refusing mission callers) rather than mutating existing UI-oriented RPCs. Because it is a distinct wire request variant, explicit `--target native|wsl` (`native` / `wsl2`) is rejected cleanly by older daemons without legacy fallback.

- **Target selection:** Pass exactly one of `[ROLE]`, `--runtime <rt>`, or `--shell` (mutually exclusive). `--runtime shell` is accepted as equivalent to `--shell` (detected before agent-runtime lookup and routed through the exact same validation and shell launch path; `--shell --runtime shell` is rejected at parse time with exit `2`).
- **Agent chats (`[ROLE]` or agent `--runtime`):** Preserves `--model`, `--effort`, `--speed`, `--project`, `--cwd`, `--worktree [--base]`, and `--target <native|wsl>`, and adds `--prompt <text>` and `--prompt-file <path|->` (mutually exclusive, `-` reads stdin, blank prompt refused with exit `2`, WSL path translation applied to `--prompt-file`). Project inference and `--project` + `--cwd` follow existing `session_start_chat` semantics.
- **Standalone terminal tabs (`--shell` or `--runtime shell`):** Accepts `--project`, `--cwd`, and `--worktree [--base]`, and refuses agent-only flags (`--model`, `--effort`, `--speed`, `--target`, `--prompt`, `--prompt-file`) with exit `2`. Calls `session_start_shell_in` in `runnerd` from the scoped CLI start op without modifying raw `session_start_shell_in`, because the desktop app and Companion call `session_start_shell_in` for mission drawer shells and split-pane shells before placing them into drawer or tab layouts (a stray standalone tab node would also break `verified_drawer_owner`).
- **Atomic single-pane tab placement:** After spawning a chat or standalone shell (and after `session_fork`), run atomic find-or-create tab placement inside one SQLite `IMMEDIATE` transaction: recheck that the direct session row still exists and is unarchived (preventing ghost tabs if a shell exits immediately, returning `tab_id: null, pane_id: null` if already closed/removed), look up any `NodeType::Tab` already covering that session (reusing it and returning its actual `(tab_id, pane_id)` when a concurrent spawn/fork event already triggered `node_list` → `ensure_active_sessions` repair), and call `create_tab` (parented under its resolved project node when bound) only when uncovered; emit `chat/layout-changed` when a new tab is created. This ensures chats and standalone terminals started under **Keep running** carry a `tab_id` immediately without duplicating repaired tabs, splitting active tabs, or stealing focus.
- **Output:** `-q` prints the new `session_id`; `--json` prints one unified structured start object across chats and shells carrying `session_id`, `kind` (`chat` or `shell`), `tab_id`, `pane_id`, `runtime`, `role_id`, `handle`, `project_id`, `cwd`, and `execution_target` (always serialized as `ExecutionTarget`, i.e., `{"type":"native"}` or `{"type":"wsl2","distro":"…","user":"…"}`); human output prints a short confirmation with the session ID.

### `runner session list`

Always calls daemon-side scoped listing, regardless of whether filter flags are passed. Use a distinct wire request variant (e.g., `session_list_scoped_v2`, backed by the same daemon `session_list_scoped` op) from the new CLI so an older `runnerd` rejects the request cleanly with protocol mismatch instead of silently ignoring `--kind` or `--archived` (requiring new fields on `ScopedSessionEntry` alone is insufficient because an empty `Vec` reply `[]` from an old daemon ignoring `--archived` would decode without inspecting any element). Keep `#[serde(default)]` on added `SessionListFilter` fields (`kind`, `archived`) so older clients calling legacy `session_list_scoped` remain compatible.

| Flag | Rule |
| --- | --- |
| *(no flags)* | All unarchived sessions visible to the caller (outside a mission: chats, shells, and mission members across projects; inside a mission: only that mission's active members and drawer shells). |
| `--live` | Only sessions with a live process. |
| `--kind <chat\|member\|shell>` | Filter by session kind (reject invalid kinds at parse time). |
| `--project <id-or-name>` | Current project membership by ID or exact name. |
| `--mission <id-or-prefix>` | Members and drawer shells of one mission. |
| `--tab <tab-id\|here>` | Sessions in that saved tab; `--tab here` uses `RUNNER_SESSION_ID` as an exact ID from a direct chat in one saved tab (unchanged from [#1530](1530-pane-io.md)). |
| `--search <text>` | Case-insensitive literal substring on title, handle, or runtime. |
| `--archived` | List archived direct chats instead of unarchived sessions (outside a mission only; refused inside a mission; conflicts with `--live`, `--mission`, `--tab`, and non-`chat` `--kind`; defensively excludes any shell rows). |

Human table columns stay consistent across bare and filtered calls: `ID | STATUS | KIND | TITLE | RUNTIME | PROJECT | TAB / MISSION`. JSON returns an array of unified `ScopedSessionEntry` objects carrying `session_id`, `status`, `activity` (`Option<Activity>`, `null` when not live or for shells), `kind`, `title`, `runtime`, `role_handle` (underlying role handle for role chats and members; `null` for runtime-only chats and shells), `cwd`, `project_id`, `tab_id`, `pane_id`, `mission_id`, `handle` (mission slot handle for `member`; `null` for `chat` and `shell`), and `pinned` (`bool`). `-q` prints one full `session_id` per line.

### `runner session show [session]`

Defaults to `RUNNER_SESSION_ID` when omitted (exits `2` outside a session; an implicit `RUNNER_SESSION_ID` is matched strictly as an exact session ID, never as a prefix). When an explicit `<session>` argument is passed, resolves an exact ID or unique prefix within the caller's permitted scope, plus archived full IDs for off-bus callers — including both archived direct chats (`sessions.archived_at IS NOT NULL`) and members of archived missions (`missions.archived_at IS NOT NULL`, where mission archive stamps the parent mission rather than the member row), while still rejecting archived prefixes. Backed by a typed scoped daemon RPC (`session_show_scoped`), leaving legacy `session_get_with_status` intact for existing daemon tests and off-bus `runner call session_get`.

JSON normalizes every kind onto one typed `ScopedSessionShow` object with `session_id` always present, plus `kind` (`chat`, `member`, or `shell`), `title`, `live_title`, `runtime`, `command` (recorded launch command, preserving `docs/arch/arch.md` visibility while keeping `launch_definition_json` and launch `env` private), `role_handle`, `model`, `effort`, `speed`, `execution_target` (always serialized as `ExecutionTarget`, matching `session start`), `project_id`, `project_name`, `mission_id`, `handle` (mission slot handle for `member`; `null` otherwise), `tab_id`, `pane_id`, `pinned`, `archived_at` (the session's `archived_at`, or the parent mission's `archived_at` for an archived mission member), `resumable`, `forkable`, `agent_session_key` (preserved for operator QA such as `RT-LIFE-07` and `RT-TITLE-04`), `cwd`, `status`, `lifecycle`, `activity`, `agent_status`, and (populated for live shells, `null` otherwise) `live_cwd` (from OSC 7 terminal metadata) and `has_foreground_process` (`Option<bool>`). When no live runtime status exists in memory, map persisted `status == stopped` to `lifecycle = "stopped"` and `status == crashed` to `lifecycle = "error"` (never reporting `starting` for a stopped or crashed row).

Human output collapses the current four overlapping status rows (`ROW STATUS`, `LIFECYCLE`, `ACTIVITY`, `RAW ACTIVITY`) into `STATUS` (lifecycle plus activity summary, such as `running (idle)`, `stopped`, or `crashed`), preserves `COMMAND` alongside `MODEL`/`EFFORT`/`SPEED`, omits agent-only lines (`ROLE`, `MODEL`, `EFFORT`, `SPEED`, `WAITS`) when `kind == "shell"`, and shows `LIVE CWD` and `FOREGROUND` for live shells.

### Scoped resolution and caller isolation

Replace client-side `resolve_session` in [shared.rs](../../../crates/runner-cli/src/command/shared.rs) (including its call site in `runner mission link --chat` in [mission.rs](../../../crates/runner-cli/src/command/mission.rs)) with a daemon-side scoped resolver shared with [pane_io.rs](../../../crates/runner-daemon/src/ops/session/pane_io.rs). Preserve existing `BusContext` classification ([env.rs](../../../crates/runner-cli/src/env.rs)): handle-only direct chats (`RUNNER_HANDLE` without mission bus vars) stay off-bus, partial mission env vars exit `2` before connecting, and mission callers validate any supplied `RUNNER_SESSION_ID` against the caller's active mission roster slot (`verify_mission_caller` in [pane_io.rs](../../../crates/runner-daemon/src/ops/session/pane_io.rs)).

| Caller | `list` / `show` / `capture` | `send` / `send-key` | `stop` | `start` / `resume` / `restart` / `archive` / `unarchive` / `rename` / `pin` / `unpin` / `fork` |
| --- | --- | --- | --- | --- |
| Local operator outside a mission (including a direct chat) | All eligible local sessions (`show` also accepts archived direct-chat and archived-mission member full IDs) | Eligible live local sessions (subject to [#1530](1530-pane-io.md) guards) | Eligible unarchived local sessions (idempotent on already-stopped `chat`/`member`; for `shell`, cleans up via `session_close` in the scoped CLI stop op so no dead shell tab remains while leaving raw `ops::session::session_stop` unchanged for internal callers and tests) | Allowed for matching kind (`archive` preserving `session_archive_direct_with_missions` / `archived_mission_ids`, `unarchive`, `rename`, `pin`, `unpin`, `fork` on `chat`; `restart` on `member`; `resume` on stopped or crashed `chat` or `member`; `start` creates `chat` or `shell`) |
| Crew member inside a mission | Own mission's active members and drawer shells only | Own mission's drawer shells only (unchanged from [#1530](1530-pane-io.md)) | Own mission's drawer shells only (recheck verified drawer ownership immediately before calling `session_close`, since `session_close` itself checks only shell runtime, and remove the shell from the mission drawer layout); refuse sibling members and foreign sessions | Refuse with clear guidance (mission lifecycle and direct-chat/terminal management belong to the person/operator, matching `mission add-role`/`remove-role`; both explicit `mission link --chat` and implicit `mission link` are refused for mission callers with no link or report changes) |
| Incomplete mission context | Refuse (exit `2`) | Refuse (exit `2`) | Refuse (exit `2`) | Refuse (exit `2`) |

Prefix matching and bypass rules:

- Reject empty or blank references with exit `2` before reaching the daemon.
- Reject remote references (`remote:...`) with exit `2`.
- Treat implicit `RUNNER_SESSION_ID` (`session show` with no arg, `--tab here`) strictly as an exact ID, never as a prefix.
- For explicit `<session>` arguments, match exact session IDs first; otherwise require a unique prefix within the caller's permitted set. Ambiguous prefixes across visible kinds exit `2` listing candidate IDs without mutating anything.
- For `unarchive`, resolve against archived direct chats only (exact ID or unique prefix) so `session list --archived` followed by `session unarchive <prefix>` works directly.
- Do not register new scoped session RPCs in `runner call` or accept caller-supplied isolation fields (`caller`) in `runner call`. In addition, refuse legacy unscoped `session_*` tools (`session_list`, `session_get`, `session_start_direct`, `session_stop`, `session_resume`, `session_restart`, `session_archive`) **and** `mission_link` through `runner call` when invoked inside a mission (`BusContext::Mission(_)`), while preserving off-bus `runner call` compatibility for `CLI-CALL-01`.

### Thin parity verbs

Because low-level `session_rename` and `session_pin` currently mutate any session row without kind/archive checks and `session_unarchive` is intentionally idempotent on active chats for the UI, the scoped daemon RPCs enforce kind, archive state, and caller isolation before invoking the underlying ops:

- **`session unarchive <session>`**: resolves archived direct chats only (exact ID or unique prefix), refuses non-archived chats, mission members, and shells clearly, and calls `session_unarchive(id, false)`.
- **`session rename <session> <title>`**: resolves unarchived direct chats only, rejects blank title with exit `2` before connecting, refuses members, shells, and archived chats clearly, and calls `session_rename(id, Some(title))`.
- **`session pin <session>` / `session unpin <session>`**: resolves unarchived direct chats only, refuses members, shells, and archived chats clearly, and calls `session_pin(id, true/false)`. Note that `pin_session_and_tab` pins or unpins the chat's entire saved tab (including any sibling panes or shells sharing a split tab), matching desktop sidebar semantics.
- **`session fork <session> [--title <title>]`**: resolves unarchived direct chats only, rejects blank `--title` with exit `2` before connecting, refuses members, shells, archived chats, and non-forkable/unkeyed chats clearly, calls `session_fork(id, title, None, None)`, performs atomic find-or-create single-pane `NodeType::Tab` placement (emitting `chat/layout-changed` when created), and returns the new `session_id`, `tab_id`, and `pane_id` (`-q` prints the new `session_id`).

### `runner help` cleanup

While updating [help.rs](../../../crates/runner-cli/src/help.rs), remove the obsolete `RESERVED FOR #562` block and align the ordinary `USAGE` overview with the actual shipped commands (`worktree`, `remote`, `mission add-role|remove-role`, updated `session` verbs, and no `runner chat`), keeping person-only `remote` in ordinary `USAGE` help only and excluded from `AGENT_GUIDE` and `AGENT_TOP_LEVEL_COMMANDS`.

## Implementation phases

This lands in one pull request (structured into clean commits if helpful: daemon protocol/ops, CLI commands/help/goldens, and guide/regression docs):

1. **Protocol and daemon (`runner-core`, `runner-daemon`).** Extend `ScopedSessionEntry` and `SessionListFilter` (`kind`, `archived` with `#[serde(default)]`), add a distinct wire request (`session_list_scoped_v2`) backed by `session_list_scoped` for skew-safe filtering, add daemon-side scoped resolution and scoped RPCs for `start` (`session_start_scoped`), `show` (`session_show_scoped` returning `ScopedSessionShow`), `stop` (rechecking verified drawer ownership for mission callers and routing shells to `session_close` while keeping raw `ops::session::session_stop` intact), `resume`, `restart`, `archive` (preserving `session_archive_direct_with_missions` / `archived_mission_ids`), `unarchive`, `rename`, `pin`, `fork`, and `mission link --chat` resolution, implement atomic find-or-create single-pane `NodeType::Tab` placement plus `chat/layout-changed` on CLI chat/shell start and fork (leaving raw `session_start_shell_in` untouched), register timeouts (`WSL_LAUNCH_REQUEST_TIMEOUT` 45 s minimum on scoped start, resume, restart, and unarchive; `FORK_REQUEST_TIMEOUT` 150 s minimum on scoped fork) and `request_path` (`cwd`) for scoped start in [socket.rs](../../../crates/runner-core/src/protocol/socket.rs), and update the managed skill in [agent_skill.rs](../../../crates/runner-core/src/protocol/agent_skill.rs).
2. **CLI (`runner-cli`).** Remove `runner chat`, add `runner session start` (with `--prompt`/`--prompt-file`, `--shell`/`--runtime shell`, and `--target`), unify `runner session list` and `show`, add `unarchive`/`rename`/`pin`/`unpin`/`fork`, migrate `mission link --chat` off client-side `resolve_session` (refusing explicit and implicit `mission link` for mission callers), guard `runner call` against mission-caller bypasses on legacy `session_*` tools and `mission_link`, update `help.rs` (`USAGE` and `AGENT_GUIDE`, keeping `remote` out of `AGENT_GUIDE`), and update unit, protocol, `pane_io`, `worktree_cli` (`id` → `session_id`), and golden tests.
3. **Docs and regression suite.** Regenerate [docs/guide/reference/cli.md](../../guide/reference/cli.md) and [docs/guide/zh-CN/reference/cli.md](../../guide/zh-CN/reference/cli.md) via `make guide-cli`. Update [drive-runner-from-agents.md](../../guide/guides/drive-runner-from-agents.md), [sessions.md](../../guide/concepts/sessions.md), [projects.md](../../guide/concepts/projects.md), [supported-agents.md](../../guide/reference/supported-agents.md), their [Chinese guide](../../guide/zh-CN/README.md) counterparts, [arch.md](../../arch/arch.md) (§9.2 references), [full-smoke-test.md](../../tests/full-smoke-test.md), [regression/cli.md](../../tests/regression/cli.md), [regression/daemon.md](../../tests/regression/daemon.md) (`DAE-IO-02`), and [.agents/skills/screenshots/SKILL.md](../../../.agents/skills/screenshots/SKILL.md).

## Verification

This touches `runner-core`, `runner-daemon`, and `runner-cli` (no new desktop UI chrome, though sessions started, renamed, pinned, archived, unarchived, or forked from CLI appear in the desktop sidebar). Record live QA results in `docs/tests/runs/1797-session-cli-consolidation-<platform>.md`.

| Behavior | Live check and reason |
| --- | --- |
| `session start` (chat + prompt + shell) | [CLI-WRITE-01](../../tests/regression/cli.md#commands-and-output) and [CLI-WT-01](../../tests/regression/cli.md#commands-and-output). Start a role-backed chat and a `--runtime` chat with `--prompt` and `--prompt-file -` (verifying actual first-turn prompt delivery once), start a standalone terminal with `--shell` and `--runtime shell` (confirming agent-only flags exit `2`), verify `runner chat` exits `2`, confirm chats and standalone terminal tabs appear in the sidebar without splitting active tabs or stealing focus (including when started with the app closed under **Keep running**), and on Windows verify `--target <native|wsl>` and WSL `--prompt-file` path routing. |
| Unified `session list` and isolation | [CLI-READ-01](../../tests/regression/cli.md#commands-and-output) and [CLI-IO-01](../../tests/regression/cli.md#commands-and-output). Run bare `session list`, `--live`, `--kind chat\|member\|shell`, `--project`, `--tab here` (from an owned direct chat), and `--archived` outside a mission, then bare `session list` inside an owned mission slot to verify one schema and mission isolation (plus `--archived` refusal inside a mission). |
| Scoped prefix resolution, `show`, and shell/drawer stop | [CLI-REF-01](../../tests/regression/cli.md#commands-and-output), [CLI-PROJ-01](../../tests/regression/cli.md#commands-and-output), [WS-SHELL-02](../../tests/regression/workspace.md#panes-and-shell-lifecycle), and [WS-DRAWER-02](../../tests/regression/workspace.md#live-cwd-and-drawers). Run `session show` (defaulting to `RUNNER_SESSION_ID`), `show <prefix>`, `stop <prefix>`, `resume <prefix>`, and `restart <prefix>` on an owned mission member and `show`/`stop` on an owned standalone shell and split-pane shell (confirming standalone shell `stop` closes its tab cleanly while split-pane shell `stop` preserves the surviving pane), plus inside an owned mission slot verify own-drawer shell `stop` removes the drawer chip cleanly while cross-mission and sibling-member lifecycle mutations are refused. |
| Parity verbs, `mission link`, and `--with-missions` | [CLI-LIFE-01](../../tests/regression/cli.md#commands-and-output), [MIS-LINK-01](../../tests/regression/missions.md#feed-linked-chats-and-reports), and [MIS-ARCH-03](../../tests/regression/missions.md#archiving-chats-with-linked-missions). Run `rename`, `pin`, `unpin`, `fork` (on a keyed forkable chat), `archive` (both default chat-only and `--with-missions` verifying `archived_mission_ids`), `list --archived`, and `unarchive <prefix>` on an owned direct chat and verify sidebar reflection, JSON, and `-q` output; also verify default and `--chat` `mission link` from a chat/terminal and refusal from inside a mission. |

Automated tests (`make verify`, `make guide-cli` diff check, and `runner-cli` / `runner-daemon` / `runner-core` suites) must also cover:

- `BusContext` isolation: handle-only direct chat stays off-bus, partial env exits `2`, supplied mission `RUNNER_SESSION_ID` verified against roster, implicit `RUNNER_SESSION_ID` matched exact-only (never as a prefix), mission-caller refusal on explicit/implicit `mission link` (with no link/report changes), legacy `runner call session_*` + `mission_link` refusal in mission context, forged `runner call` `caller` fields, and drawer-ownership recheck before mission `stop` (stale drawer claims, cross-project moves, and shells also in a tab).
- Wire skew and transport (`crates/runner-core/src/protocol/tests.rs` and `socket.rs`): bidirectional skew tests for `session_list_scoped_v2` vs legacy `session_list_scoped` including empty `[]` results, `session_start_scoped` rejecting `--target` on older daemons without fallback, 45 s / 150 s request timeouts, and `request_path` (`cwd`) wiring.
- Tab placement and lifecycle safety: atomic find-or-create tab placement (repair already ran before placement, fast-exited/removed shell row), raw `session_start_shell_in` unchanged for mission-drawer/split-pane callers, `session_stop` shell cleanup via `session_close` without regressing raw `ops::session::session_stop` worktree tests, and `session_archive_direct_with_missions` (`archived_mission_ids`).
- Validation, schemas, and coverage: ambiguous prefixes across visible kinds before mutating (with `unarchive` using archived direct chats only), wrong-kind/state refusals across all lifecycle verbs (shell `resume`, invalid member `restart`, repeated `archive`, missing fork key, blank `rename`/`fork --title`, `--archived` flag conflicts, `archived_at` and archived-mission filtering), `--shell` / `--runtime shell` flag conflicts (including `--target` and `--shell --runtime shell`), `--prompt` / `--prompt-file` blank/stdin validation, persisted `stopped`/`crashed` → `stopped`/`error` lifecycle normalization, private launch `env` with recorded `command` preserved, exact `ScopedSessionEntry` field assertions (`pane_io/tests.rs`), `worktree_cli.rs` (`session_id`), unified `ScopedSessionShow` across `chat`/`member`/`shell`, and `help.rs` (`remote` excluded from `AGENT_GUIDE`) / `agent_skill.rs` command coverage.
