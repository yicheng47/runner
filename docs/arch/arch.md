# Runner — Architecture

> The [product vision](../product/vision.md) describes what Runner is for. This guide follows a session from launch through coordination, display and recovery. See the [GPUI port record](../impls/archive/gpui-rewrite/README.md) for the move from Tauri and xterm.js.

For new agent support, use the [runtime integration checklist](runtime-integration.md): P0 requirements, P1/P2 capabilities, acceptance checks, and implementation entry points.

## 1. Overview

Runner is a desktop app for macOS, Windows and Linux. People start direct chats, run shells and coordinate agents in missions. The GPUI app and bundled `runner` CLI are clients of `runnerd`. The daemon owns SQLite, PTYs, mission routers and the authoritative terminal state. An agent inside a mission can also use the CLI to write directly to that mission’s event log.

### 1.1 Runtime picture

```text
GPUI app ── requests, input, resize ──► runnerd ── PTY ──► agent or shell
         ◄─ events, snapshots, bytes ──         ◄─ output, hook reports
runner CLI ── typed requests ─────────► runnerd
           └─ mission log append ─────► events.ndjson ──► EventBus ──► Router

Local IPC uses runnerd.sock on Unix and a named pipe on Windows.
```

See [Process model](process-model.md) for ownership, workers and data paths.

**Three layers across the app and daemon.**

*Lifecycle.* [Mission operations](../../crates/runner-daemon/src/ops/mission.rs) create the mission and its roster, mount the bus and router, and coordinate member launches through `SessionManager`. Startup restores routing for running missions. Stop leaves routing active. Archive unmounts it.

*Runtime.* `SessionManager` coordinates sessions through `SessionRuntime`. Its production implementation, `PtyRuntime`, owns the PTY and child process. The per-session forwarder sends numbered output to subscribers and the authoritative terminal actor. For each mission, `EventBus` tails the file, updates inbox projections and publishes events. The router decides when a member can receive an inbox notice (§8).

*Presentation (the app crate).* **`AppStore`** holds read snapshots of the rows the UI renders and turns `AppEvent`s into scoped GPUI notifications. **`TerminalBridge`** (in `crates/runner-terminal`) maintains app-side terminal mirrors. The daemon’s authoritative model parses output, answers terminal queries and derives draft observations even without a client. The terminal element paints its mirror; keys, IME and mouse events encode locally and go to the daemon’s ordered input worker.

*Agent usage.* The backend `usage` module keeps Claude Code, Codex and Antigravity CLI readings in memory, persists last-known-good snapshots in SQLite and emits `usage/updated` for the sidebar popover. On macOS it reads Claude Code's OAuth token through `/usr/bin/security`, the same Keychain tool Claude Code uses, so no prompt is expected; elsewhere it reads `~/.claude/.credentials.json`. It then calls Anthropic's usage endpoint through the captured login-shell proxy. Codex usage comes from the effective CLI's `app-server` JSON-RPC interface, including an optional precise credit balance displayed as grouped whole credits. Credits remain independent of quota expiry and percentage alerts. On Unix, Antigravity usage requires a recognized version of at least 1.5.8 and a successful non-interactive `AGY_CLI_CDE_AUTH_ACTION=check` preflight before `/usage`; each subprocess uses closed-pipe stdin and POSIX `setsid()` isolation so a background check cannot open browser login. On Windows, Antigravity usage requires a strict single-line version of at least 1.5.28, runs `agy login --status` before `agy usage --json` (never falling back to interactive print mode), and runs each hidden `CREATE_NO_WINDOW` subprocess with closed-pipe stdin, `AGY_CLI_DISABLE_AUTO_UPDATE=true`, `AGY_CLI_NONINTERACTIVE_HEADLESS=true`, a disposable `HOME`/`USERPROFILE`/`HOMEDRIVE`/`HOMEPATH` and empty working directory (resolving `ANTIGRAVITY_GEMINI_DIR` once before changing working directory, hard-linking only existing file-backed auth files into the disposable `.gemini` directory so user/project MCP configs, `settings.json`, and `agy`'s runtime writes stay isolated, failing closed on link/metadata errors, and revalidating source file identities before and after `agy usage --json`), and Win32 Job Object process-tree cleanup. Startup sign-in status on native Windows uses cached usage, a verified `login --status` verdict, file-backed tokens, or a single deduplicated background `agy login --status` fallback when usage checking is disabled, and native Windows `agy models` discovery reuses the same disposable isolated profile so user/project MCP servers stay idle on startup and Recheck. Its popover separates Gemini and Claude/GPT pools, while its footer uses the Gemini weekly percentage. Fetch failures retain previous values and their original timestamps silently; a successful response replaces them, including an explicitly unavailable credit value. Fetches run on background threads and Runner itself never writes credentials or settings.

*Agent installation.* Setup and Settings → Agents read the host command and prerequisite status from `RuntimeExecutableStatus`. Only a runtime ID crosses `runtime_install_start`. The daemon resolves the shared catalog installer against its launch PATH and starts an unlisted PTY. Unix runs Bash with pipefail and pipes pi’s stdout through cat to suppress launch while keeping /dev/tty. Windows runs PowerShell, WinGet or npm. Codex gets `CODEX_NON_INTERACTIVE=1`. Install and Retry immediately focus the terminal. A clean exit requires a successful version probe before success and a guarded background discovery refresh. Stop clears an install. Both install and update tasks flag possible input after two quiet seconds with a midline cursor or, on Unix, noncanonical mode or disabled echo.

*Agent updates.* Sessions never prompt to update their CLI: Codex gets `-c check_for_update_on_startup=false`, Claude Code gets `DISABLE_INSTALLATION_CHECKS=1` and `CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY=1`, Copilot gets `--no-auto-update`, pi gets `PI_SKIP_VERSION_CHECK=1` ([#475](../../crates/runner-daemon/src/runtimes/)). Antigravity CLI updates itself in the background at launch on Unix and a running session keeps its version, so Runner leaves it alone there ([#644](../features/archive/644-antigravity-runtime.md) decision 7); on Windows, Runner sets `AGY_CLI_DISABLE_AUTO_UPDATE=true` for probes and sessions so agy's detached background updater does not flash a console or Windows Terminal window (#1422), while explicit `agy update` tasks unset `AGY_CLI_DISABLE_AUTO_UPDATE` (including inherited process/registry env and Windows case aliases) so updates run cleanly on every platform. Optional updates (when a remote check reports a newer `available_version`) appear on agent rows in the launcher and dot the sidebar Settings gear for enabled updatable runtimes. Required updates gate direct, role, mission, and resume launches below a runtime's minimum version (including Antigravity CLI `1.5.28+`), mark only the outdated agent row **Update needed** (role rows keep no update badge, while launching a role backed by the old runtime still gates), and hold launch intent in a recovery card ([#1165](../features/archive/1165-agent-cli-version-gate.md)). `runtime_status::versions` records the first semver token of `<effective command> --version`, probed off the UI thread with a five-second timeout when discovery completes, on Refresh, on an override change and after an update exits, and compares it with either the npm dist-tag the runtime's own updater follows (`latest`, or `stable` when Claude Code's `autoUpdatesChannel` says so) or an HTTPS JSON release manifest URL (for Antigravity CLI, `https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/<platform>.json`, matching `install.sh` / `install.ps1`), fetched through the usage module's proxy-aware client and cached for six hours per app run. A check asked for while discovery is still resolving executables waits for it; a failed check drops the answer, so the row shows its version alone. Only the newest probe and the newest remote version check per runtime store their results, so an override set during a probe, a channel switched during a check, or a later forced run supersedes the older one. Antigravity CLI keeps `npm_package: None`, while declaring `update_args: &["update"]` and its platform manifest URL so Settings → Agents and the launcher support both optional and required `agy update` flows (and the sidebar Settings dot lights when the manifest reports a newer `available_version`). Updates use the runtime's own command (`claude update`, `codex update`, `agy update`, `copilot update`, `pi update`, `grok update`, `opencode upgrade`) as a daemon-owned in-memory background task. Each runtime has one active task; repeated starts join it. The daemon chooses the initial terminal size, owns the input guess and version reprobe, and emits `runtime/task-changed`. Installer completion travels directly from the unlisted forwarder over a dedicated channel, so a lagged event subscriber cannot strand a task; broadcast events only invalidate frontend state. Its PTY is an unlisted process in the SessionManager, spawned by `spawn_unlisted`: it has no `sessions` row and never reaches the sidebar, tabs, archive, relaunch or any session list. It gets the agent environment without Runner's layers, with the home directory as cwd. Completed tasks retain their terminal for output attachment until dismissal; all-successful tasks clear after five seconds. Stopping hides a task while its executable is reprobed, removing it if the command still starts and retaining a Reinstall result otherwise. Task state does not survive a daemon restart. Updates start in the background. Each window presents only the local daemon's tasks, using possible input, failure, running and success priority. Hiding the pill does not stop work, and only a new input guess or failure reveals it. The terminal dialog reattaches on Answer/Show output and always allows Hide or close, restoring the previous focus. The local protocol uses `runtime_task_start`, `runtime_task_list`, `runtime_task_stop` and `runtime_task_dismiss`; companion `runtimeTaskStart` and `runtimeTask` support a remote pane's recovery, without adding remote tasks to the local pill. Companion terminal admission allows task-owned unlisted IDs while retaining the ordinary session checks for other IDs. No database schema or CLI command changes.

**Two channels out of the daemon.** Numbered terminal bytes and snapshots use binary client-protocol frames; raw output is queued to clients before the authoritative model parses it. Slow clients resync without slowing agents. Row changes, mission events and status flow through the `AppEvent` broadcast and the socket to `AppStore`. Neither path changes the mission log.

**Follow one message.** An agent calls `runner msg post --to reviewer "Ready"`. The CLI gets the sender, mission and log path from the session environment and appends under an exclusive file lock. The bus reads the new line, updates the recipient’s inbox and publishes `event/appended`. The workspace can append the event immediately. The router can defer the reviewer’s PTY notice while the reviewer is typing or answering a prompt. The message stays in the log either way.

**Where state lives.** Recovery depends on the kind of state.

| State | Owner | Recovery |
|---|---|---|
| Configuration, mission lifecycle, session identity and launch inputs, sidebar tree | SQLite in `runnerd` | Reopen rows, reconcile stale processes and resume eligible sessions. |
| Current members, slot overrides and captured crew conventions | Mission’s `roster.json` | Reload the mission’s own roster independently of later crew edits. |
| Messages, signals, membership history and read acknowledgments | Mission’s `events.ndjson` | Replay into feed, inbox and router projections (§7). |
| Live PTY and screen | `PtyRuntime` and `TerminalModel` in `runnerd` | A reconnecting app attaches to a running session. A daemon restart needs a new process and, where supported, the agent’s saved conversation. |

### 1.2 Code map

The [workspace manifest](../../Cargo.toml) defines six crates. The table lists production dependencies within the workspace.

| Crate | Depends on | Responsibility |
|---|---|---|
| [`runner-core`](../../crates/runner-core/src/) | — | Shared types, event log primitives, client protocol and daemon connection and launch. |
| [`ghostty-vt-sys`](../../crates/ghostty-vt-sys/) | — | Build the vendored Zig library and generate C bindings. |
| [`runner-terminal`](../../crates/runner-terminal/src/) | `runner-core`, `ghostty-vt-sys` | Contain FFI in `vt/`, serialize terminal state in actors and expose snapshots, effects and input encoders. |
| [`runner-daemon`](../../crates/runner-daemon/src/) | `runner-core`, `runner-terminal` | Own processes, persistence, mission routing, runtime adapters, remote connections and protocol handlers. |
| [`runner-cli`](../../crates/runner-cli/src/) | `runner-core`, `runner-daemon` | Serve CLI commands and provide the `runnerd` entry point in the same executable. |
| [`runner-app`](../../crates/runner-app/src/) | `runner-core`, `runner-terminal` | Run GPUI, display local and remote state, handle input and manage windows. Tests also link `runner-daemon`. |

**Request path.** The [API table](../../crates/runner-core/src/protocol/api.rs) generates request and response types and typed client calls. Its handler expressions expand in the daemon. The app’s [front page client](../../crates/runner-app/src/surfaces/front_page/client.rs) selects local calls or supported companion operations through the local daemon. [`AppStore`](../../crates/runner-app/src/app_store.rs) keeps snapshots and routes changes to windows. See [Concurrency](concurrency.md) for deadlines and queues.

**Session policy.** [SessionModel](../../crates/runner-daemon/src/session/state/mod.rs) takes a session event and an explicit time and returns effects. The [manager](../../crates/runner-daemon/src/session/manager/) applies those effects. The [runtime adapters](../../crates/runner-daemon/src/runtimes/) describe which status reports to trust for each agent. This lets tests replay the same inputs without launching a child or creating a GPUI window.

**UI path.** [Surfaces](../../crates/runner-app/src/surfaces/) group related views and behavior in directories such as `chat/`, `panes/`, `sidebar/`, `mission_workspace/`, `start_chat/` and `settings/page/`. The window, tab and pane hierarchy is described in §3.6. The [surface split record](../impls/archive/maintenance-history.md#478--split-outcome) explains the original module boundaries.

**GPUI boundary.** Views use GPUI entities for state and compose elements such as the [button](../../crates/runner-app/src/ui/button.rs). A [canvas](../../crates/runner-app/src/ui/avatar.rs) handles small custom drawings. The [terminal element](../../crates/runner-app/src/terminal/element.rs) implements layout, prepaint and paint directly and shapes text from an immutable `ViewportSnapshot`. The [viewport](../../crates/runner-app/src/terminal/viewport.rs) manages frame reuse. Terminal parsing, session policy and mission routing can all run without a window.

## 2. Tech stack

| Layer | Choice | Why |
|---|---|---|
| UI framework | **GPUI** (pinned to 0.3.0) | Persistent entities, composable elements, custom painting, native text shaping and IME. Only `runner-app` depends on GPUI. |
| Terminal model | **Ghostty `libghostty-vt` `vt-1.0.2`** (vendored static library via `crates/ghostty-vt-sys`, wrapped inside `crates/runner-terminal`) | VT500 parser, page-based screen and scrollback with reflow, native effect callbacks (`OSC 7`, `DEC 2031`, `OSC 52/1337/5522`, `OSC 7501`, `OSC 133`, `CSI 14/16/18 t`, `DEC 2026`), binary local snapshots and VT companion formatter, `selection.h`, lazy VT-row regex search, `TrackedGridRef` anchoring, and key/mouse/paste encoders. |
| Terminal renderer | custom GPUI element (`runner-app/src/terminal/element.rs`) | Paints directly from an immutable `Arc<ViewportSnapshot>` published by `TerminalMirror`'s actor from `libghostty-vt`'s `RenderState`, shaping runs through GPUI's text system without blocking on `vt_write` or copying scrollback; the font setting is a family name: bundled JetBrainsMono Nerd Font Mono by default, or any installed family whose `i`, `W` and `m` advances match, found once per session in the background. A saved family that is not installed renders with the bundled face and keeps its saved name. The bundled Nerd Font Mono and `TERMINAL_FONT_FALLBACKS` stay glyph fallbacks for icons and CJK; on macOS the bundled faces are also registered with CoreText so its name-based fallback finds them (#931). |
| Application core | **Rust** crate `runner-daemon`, UI-agnostic | SQLite, session manager, event bus, router and client protocol. The daemon serves the app and CLI through one request table. |
| PTY runtime | **`portable-pty`** (inside `runnerd`) | One blocking OS thread per session reads the master; writes are serialized per session. |
| Persistence | **SQLite via `rusqlite`** + `r2d2` pool, WAL | Configuration, lifecycle, workspace, attention and application state. See the [schema snapshot](../../crates/runner-daemon/migrations/schema.sql) and [migration history](../../crates/runner-daemon/migrations/README.md). |
| Event transport | **Append-only NDJSON per mission** | Replayable, with cross-process file locking and torn-tail repair. See §7.1 for durability limits. |
| File watching | **`notify`** | The bus tails the NDJSON file and republishes lines. |
| Bundled CLI | **`runner`** (`crates/runner-cli/`) | Agents talk to the bus through it — `runner ask …`, `runner msg post …`, `runner msg read`. Dropped at `$APPDATA/bin/runner` on first run, PATH-prepended per spawn. |
| Client protocol | **Length-prefixed frames** over owner-only local IPC | The app and bundled CLI use `$APPDATA/runnerd.sock` on Unix or `\\.\pipe\com.wycstudios.runnerd[-dev]` on Windows for typed requests, pushed events and terminal streams. |
| Logging | **`tracing`** + rotating file layer + panic hook | `~/Library/Logs/com.wycstudios.runner/runner.log`; release filter `info`, debug builds `debug`, `RUST_LOG` overrides. |
| Updater | Sparkle on macOS, platform-specific verification and installation on [Windows](windows.md) and [Linux](linux.md) | Each platform reports progress through `UpdateState` (§3.7). |
| Packaging | Platform jobs in the [release workflow](../../.github/workflows/release.yml) | macOS DMGs, Windows installer and Linux tar and Debian packages (§14). |
| Input | GPUI key dispatch + native IME (`terminal/ime.rs`) | Pinyin composition in the terminal was the hard requirement of the rewrite. |

**GPUI bumps.** Pin every direct `gpui`, `gpui_platform`, `gpui_platform_windows` and macOS dev `zed-font-kit` dependency to the same exact release and move the pins together. Read [`zed-industries/gpui`](https://github.com/zed-industries/gpui) at the release tag (`vX.Y.Z`) and its `RELEASE_NOTES.md` when checking API, dependency and behavior changes. Keep `gpui_platform` on macOS with `font-kit` and on Linux with default features off plus `font-kit`, `wayland` and `x11`, and use `gpui_platform_windows` directly on Windows with default features disabled and `features = ["d3d11"]` (without `d3d11` it runs headless only, while `gpui_platform` or `gpui_platform_windows`'s default features would re-enable GPUI's `windows-manifest`). Re-check the defaults and the CI step “Verify Runner manifest and icon” after each bump: enabling GPUI's `windows-manifest` would embed a second manifest beside Runner's own `longPathAware` manifest.

**Platform target.** macOS on Apple Silicon and Intel, Windows x64 and Linux ARM64/x86_64. Linux source and package definitions are documented in [Linux development](./linux.md), including native validation gaps. Universal packaging shipped in `v0.6.0` and `v0.6.1` and was dropped for download size — 43 MB universal against 19 MB arm64 (Jason, 2026-08-25); Intel Macs returned as a separate `-x64.dmg` with its own Sparkle feed (Jason, 2026-11-08), so the arm64 download stays single-architecture (§14). Nightly and release builds use `macos-26` for Apple Silicon and `macos-26-intel` for Intel. Runtime verification on Intel Macs is still pending. Windows has shipped since `0.8.0`: every production release carries a signed `Runner-Setup-…-x64.exe` beside the macOS DMGs. The [CI workflow](../../.github/workflows/ci.yaml) covers all three platforms. Inspect current branch protection before relying on auto-merge. See [Windows development](./windows.md) and §14. Platform window chrome lives in `crates/runner-app/src/platform_ui/{macos,windows,linux}.rs` with fonts in the adjacent `fonts_{macos,windows,linux}.rs`; Windows/Linux share custom chrome in `desktop.rs`, selected at compile time; everything else is shared, and a Unix-only mechanism needs a `cfg` arm rather than an assumption. Linux CI checks both architectures. WSL/WSLg acceptance remains unverified in [#823](https://github.com/yicheng47/runner/issues/823).

## 3. Domain model

Domain objects split into two layers:

- **Configuration** — persistent, user-edited. Outlives missions. Role, Crew, Slot, crew addendum, Project, the sidebar tree.
- **Runtime** — a mission coordinates its roster. A session tracks an agent or shell across its lifecycle. Daemon workers and UI views have their own lifetimes.

A crew supplies the initial members of a mission. A role supplies a member’s or direct chat’s launch configuration. An empty mission can acquire members later, and a direct chat can start from a runtime alone.

### 3.1 Relationship diagram

```text
Role ──► crew slot ──► Crew ── copy at start ──► Mission ──► roster.json
  │                                                │     └► events.ndjson
  ├── add to an existing mission ────────────────► member
  │                                                └──► mission session
  └── start a chat ───────────────────────────────────► direct session
Runtime ── start a chat without a role ───────────────► direct session
Shell ───────────────────────────────────────────────► shell session

Project (optional default cwd) ──► sidebar nodes ──► tabs and mission references
```

A session row identifies a logical session. Stop, Resume and Restart can change its process while preserving the session ID. A mission owns its member sessions and coordination state. Direct chats and shells run independently.

### 3.2 Role — *one configured agent*

A role supplies a handle, display name, runtime, command, arguments, working directory, persona, environment and optional model and effort. The [runtime enum](../../crates/runner-core/src/runtime.rs) defines the known keys. SQLite stores plain strings so legacy and custom runtime names remain readable. A role can appear in several crews and direct chats at the same time.

A role has two identifying fields:

- **`handle`** — a lowercase slug (`coder`, `reviewer`). Required, **globally unique**, immutable once set. The handle is the role's identity in direct chats and in `from` fields when the session is not in a crew.
- **`display_name`** — free-form UI label. Editable; presentation-only.

Keeping these separate means renaming a role for the UI doesn't break briefs or historical events.

The adapter builds argv from the recorded inputs at launch. Mission members use the adapter’s Bypass settings. Direct chats strip stored permission flags, then apply the current chat Bypass switch for Codex and Claude Code. The adapter also composes the model, effort and prompt arguments. Copilot, TRAE CLI 2.0 and oh-my-pi receive `--add-dir` for the mission directory. Codex mission slots already have `--sandbox danger-full-access`. Codex 0.178.0 rejects `--add-dir` on resume with an explicit sandbox mode, even when the directory is a saved workspace root. Pi mission slots receive `--approve`. For pi, every spawn sets `PI_SKIP_VERSION_CHECK=1`, and model/thinking map to `--model <value>` and lowercased `--thinking <value>`. Every Pi invocation also receives `-e <app data>/pi-hooks/runner-status.ts` before its system-prompt and goal arguments when the Runner-owned extension is installed. Claude Code additionally receives one compact `--settings` JSON that selects its alternate-screen renderer (`"tui":"fullscreen"`), installs the `/clear` rekey hook, and, when the effective mode is Bypass, acknowledges its bypass consent dialog (`"skipDangerousModePermissionPrompt":true`) so a mission slot never waits on it, unless the role's own args already pass `--settings`. Runner owns the renderer for the sessions it spawns; `--settings` outranks the user's `~/.claude/settings.json`. Copilot always receives `--no-auto-update` and an additive `--plugin-dir <app data>/copilot-hooks` backed by a Runner-owned plugin regenerated at startup; each hook entry carries a `command` (the `sh` reporter, run on macOS) and a `powershell` slot (an inline reporter, run on Windows), and Copilot picks the slot by OS. The plugin takes its per-session feed path and generation from the spawn environment, so repeated user `--plugin-dir` flags compose and no file under `~/.copilot` is changed. A user `disableAllHooks` setting produces no feed and leaves the terminal-activity baseline in control. Antigravity CLI always receives `--log-file <app data>/antigravity/logs/<Runner session id>.log`, injects a `--settings` chat-title command callback unless the role's own args already pass `--settings`, and reports session status natively over OSC 7501 without adding Runner status-hook or mission-bus workspaces; nothing under `~/.gemini` changes for launch flags. Its model catalog groups effort-suffixed entries dynamically when both the ID and display label carry a recognized effort level; known models in `ANTIGRAVITY_MODELS` restrict `--effort` to verified levels, blank or effort-suffixed models omit `--effort` so `agy` never receives a flag without a model or conflicting with a leveled ID, and unknown or custom base models forward any recognized `ANTIGRAVITY_EFFORTS` level.

### 3.3 Crew — *a configured team, composed of slots*

A crew is a named template of **slots** and optional team conventions. Each mission has its own goal.

Crews are composed of **slots**, not roles directly. A slot is the indirection that lets the same role participate in many crews:

- **`slot_handle`** — the slot's in-crew handle (`@impl`, `@reviewer`). Required, unique within the crew. This is what crewmates address each other by — `runner msg post --to impl`.
- **`role_id`** — which role fills the slot.
- **`position`** — display order within the crew.
- **`lead`** — a retained storage field ignored by current code. New slots and roster files write `false`; old flags load without a schema migration. Companion payloads keep the field, always `false`.
- **`runtime_override`, `model_override`, `effort_override`** — per-slot deviations from the template, so one crew can run the same persona on two runtimes.

**Why slot vs role.** Users curate a small library of roles and re-use them across crews and direct chats. Tying the in-crew handle and overrides to the role would force duplicating configs every time a role shows up in a new crew.

**Every member can ask the person directly.** `runner ask "<question>"` and its `--human` alias emit `ask`. The event ID identifies the question and the answer returns to the asker.

### 3.4 Mission — *one live run of its own roster*

A mission groups its own roster, sessions and coordination state. Direct chats and standalone shells are independent sessions outside any mission. Within a mission, one member stopping or failing leaves the others running:

- A **Session** for each member (§3.5). Each can run, stop or resume independently.
- The **coordination bus** — the NDJSON event log carrying signals and messages.
- The **router's in-memory state** — pending HITL asks, latest session availability, per-slot delivery outboxes.
- The **shared context** — coordination instructions, optional conventions and the current goal. Members query the current roster with `runner mission show`.

Lifecycle:

- **Start**: a mission row is created (with its own `cwd` and an optional per-mission `goal_override`), crew slots spawn or a no-crew start begins with an empty roster, the router boots with fresh state, and an NDJSON file is opened. Missions can be started from the UI or through `runner mission start`.
- **Stop**: live PTYs are killed, but the mission row remains `running`; router/bus state stays mounted and stopped slots can be resumed.
- **Archive**: Runner appends `mission_stopped`, marks the row `completed`, sets `archived_at`, kills any live PTYs (verified dead before the row flips), and unmounts router/bus state. Archived missions are hidden from active lists and render read-only.
- **Resume** brings stopped members back on the existing mission. **Restart** applies to one member and starts a fresh conversation on that member’s existing session row (§5.3).

**Mission working directory.** Spawned members inherit `mission.cwd`. A project can supply a default directory, an explicit path can override it, and a worktree launch uses the new checkout. The role’s own `working_dir` applies to direct chats.

The mission owns `roster.json` beside its event log. Version 2 copies the crew's name, team conventions and slots at start, including slot ids, handles, order, role ids and overrides; legacy lead flags load but are ignored. Startup, router and bus rebuilds, message validation, session resume, the app and the CLI read this file; later crew edits never change its runtime roster or prompt copies. Crew provenance is optional; status readers return no crew when the template was deleted. Roles remain linked by id; Resume replays the recorded launch definition, and Restart uses the current role and roster overrides. A role cannot be deleted while an unarchived mission has a session for it.

A start without a crew writes an empty version 2 roster, mounts the bus and router with no members, and remains running. Each added member receives the mission context through its adapter’s prompt channels (§6). `missions.crew_id` is nullable provenance without a foreign key: deleting a crew removes its slots, keeps every mission, and retains the original crew id for locating the files. A crew start requires at least one slot.

While a mission runs, the person can add a configured worker or remove a worker from the rail, a capable remote window, or the CLI. One mutex per mission serializes these operations. Both refuse any pending mission spawn; add registers cancellation immediately after its checks. Added slots persist their overrides in the roster and record a launch definition as at cold start. Removal stops the session and drops its roster slot without archiving or deleting its historical session row; session lists and Resume all keep only roster slots. A worker's exit or failed spawn leaves the rest of the mission running. Over remote access (#1235), hosts advertise additive `addMissionRole` (carrying required `cols`/`rows` and optional overrides/task) and `removeMissionRole` companion actions and include `removedHandles` on `companion::Mission` in `Overview` (collected during `mission_status`'s existing event-log scan) so remote windows suggest and validate handles identically to the host, map typed `RoleRejection` failures to static companion errors, and wait for host-pushed `Overview` and `FeedAppended` updates instead of mutating optimistically; older hosts omit those features and keep the remote controls hidden.

The bus replays the log from offset zero and learns broadcast membership from human `role_joined` and `role_removed` signals. Its initial team is the file's handles minus mid-mission joins; a newcomer's unread count starts at its join. Directed messages always project to their addressee, including before a join. `runner msg read` still scans the entire log and includes earlier broadcasts. The router's mutable roster is changed directly by the operations; broadcasts and Restart prompts read that current roster.

Before mounting routers at daemon startup, Runner converts every legacy version 1 roster, including archived missions. It preserves the file's handles and order, ignores legacy lead flags, matches current session-slot handles first and then unmatched session slots by first-start order, and uses the session's configuration when its slot was deleted. A handle without a session uses the crew's matching slot; one with neither is dropped with a warning. Version 2 files are left alone. A missing file or one that is not valid JSON falls back to the crew's current slots only when that crew still exists, writes version 2 and logs a warning. Without a crew, the original load error is returned. Other read errors, unsupported versions and invalid roster shapes return an error without rewriting the file; one mission's conversion failure does not block startup.

Concurrent missions on the same crew are allowed — a crew is a reusable template, and per-mission state (sessions, the bus, the runner-CLI shim path, the roster sidecar) is fully namespaced by `mission_id`.

### 3.5 Session — *agent or shell lifecycle*

A persisted session records a working directory, runtime, lifecycle and, for an agent, the launch inputs and conversation identity needed for continuation. The live PTY belongs to one process generation. Installer and update tasks use unlisted PTYs outside this table.

The session’s mission ID, role ID and runtime distinguish three cases.

- **Mission session** — joins at mission start or when added later. Its slot handle identifies the sender on the mission bus.
- **Direct-chat session** — spawned ad-hoc without a parent mission, backed by a role or a bare runtime selection. `mission_id` is null and the working directory lives on the session row. The agent is **not on any coordination bus**. Role-backed chats keep `role_id`; runtime-only chats store `role_id = NULL`. Both record their runtime in `agent_runtime` and their configured launch inputs in a versioned launch definition, so later role edits never change an existing session.
- **Shell session** — a terminal pane or drawer shell has no mission or role and records `agent_runtime = "shell"`. Closing its terminal removes the shell row and pane. A role-backed chat or mission slot that uses the shell runtime retains its role and follows the chat or member launch path.

At spawn, each agent session records its configured command, args (including permission flags), env, effective model, effort and Codex speed, and the role's own prompt text. Resume and fork replay that definition; null model, effort or speed means the agent's default. Mission-slot Restart is the explicit way to use the current role and the mission roster slot's overrides, and records a new definition. A direct chat uses role edits by starting a new chat. The chat header, side panel and `runner session show` show the recorded command, model, effort and speed; CLI JSON omits the definition because env can hold keys.

Executable resolution and Settings → Agents options remain live at every launch. Mission sessions use the adapter’s mission permissions. Direct start, resume and fork strip recorded permission flags and apply current chat options (§3.2). The saved launch definition also records prompt delivery and, for native mission members, their instructions (§6).

A session owns, in the core:

- The runtime handle for the live PTY and its process tree.
- A blocking reader thread that drains the PTY into the manager forwarder, which sequences bytes for terminal subscribers and the authoritative model; the runtime also feeds the idle detector.
- A serialized writer for stdin (the human's keystrokes, pastes, and the router's injections all go through it).
- Its last applied PTY size (`last_cols`/`last_rows` on the row, the latest measurement in memory) and an exit status once the child has terminated.

The daemon owns an authoritative `TerminalModel` (single-owner `libghostty-vt` actor) until the session exits. The app’s `TerminalBridge` owns an attached `TerminalMirror` restored from a binary snapshot and numbered live output (§5.5). Each side holds its own screen and scrollback.

The agent or shell runs as a child of the daemon. A pane can detach and reattach without transferring process ownership.

### 3.6 Surface hierarchy — *Project → Window → Tab → Pane*

How sessions are displayed spans durable organization and ephemeral view state. The concepts must never be blurred in code, docs, or UI copy:

- **Project** — the only durable container in the sidebar: a global group for missions and direct-chat tabs with an optional default directory (`projects.cwd` nullable; [#1590](../features/archive/1590-lightweight-projects.md)). Bound projects copy their `cwd` when starting work unless overridden and participate in path/worktree inference (`find_for_path`); unbound projects (`cwd IS NULL`) never match path inference, keep the launcher's current directory when picked, and seed locked `+` launches from the most recently active/created tab's `cwd` inside the project before falling back to Settings' default working directory and home. Projects are created and edited in place with one 2-line sidebar inline editor (browse-only local OS picker or remote `FolderPicker`). A tab or mission created in a project or in RECENTS opens at the top of that list, and dragging still reorders it; new projects join the end of the project list ([#884](https://github.com/yicheng47/runner/issues/884)). Empty projects delete immediately; deleting a non-empty project offers **Keep in Recents** (`keep_members = true`, atomically reparenting direct children to root while preserving pins and `#748` linked chat-mission groups without stopping running sessions) or **Archive tabs** (`keep_members = false`), and never touches directories on disk.
- **Window** — a real OS window (⇧⌘N, `File → New Window`). The core's per-window subject registry (`crates/runner-daemon/src/windows.rs`) tracks every visible subject (`DirectChat`, `Mission`, `RemoteChat`, and `RemoteMission`), explicit subject ownership (`owners`, projected additively as `WindowEntry.owned_subjects` and transferred only on `window_take_control` or owner close/hide/navigation), and separate OS focus state (`focused`, `focused_at`) for unread/viewed attention and window cascading. A session shown in two windows has one explicit owner; secondary windows attach live read-only mirrors (sharing the process-local `Arc<TerminalMirror>` for local subjects with window-local selection, or attaching as passive daemon listeners for remote subjects) under a unified 34 px `ControlBar` (**Controlled in another window**, **Focus window**, **Take control**), so OS focus alone never steals ownership or resizes the PTY.
- **Tab** — one stable, ULID-keyed group of panes rendered as exactly one sidebar row. Tabs, projects and mission references are rows of the `nodes` tree (§10.1) with an optional project parent, name, order, JSON layout, pin position and completion/viewed watermarks. Every active direct-chat session belongs to exactly one tab. Per-window active-tab selection is ephemeral.
- **Pane** — one slot inside a tab, holding one chat or shell session (move-not-copy). `⌘[` / `⌘]` cycle pane focus, `⌘W` closes the focused pane, tab, or mission drawer shell; closing a running chat pane requires archive confirmation and stops that chat. Every pane carries a split icon — Split Right `⌘D`, Split Down `⇧⌘D` — which turns that pane's leaf into a 50/50 split with a new pane on the chosen side. There is no pane ceiling, only a size floor: an item is disabled once either half would fall under 240 × 160 px at 1× zoom. A terminal tab has at least one session and every filled pane holds a shell; empty panes do not affect its kind. Splitting it immediately spawns and focuses a shell in the split-from shell's live cwd, the last directory it reported through OSC 7, or its stored spawn cwd when it has reported none that still exists ([#575](../guide/guides/chats-and-windows.md#split-and-navigate), §5.3). A tab containing a chat still splits to an empty New chat stub. New terminal on a terminal tab fills an existing empty pane or splits right through the same size gate, starting from the focused shell the same way; neither chat nor terminal tabs have a drawer.

  A tab's layout persists as a **tree** in its `nodes.layout` JSON: `tree` is nested splits (`id`, `orientation`, `sizes`, `a`, `b`) and leaves (`id`, `session_id`), with leaf ids `p<n>` and split ids `s<n>` drawn from one per-tab counter. `slots` (leaf session ids in leaf order) stays beside it for backend reconciliation. Chat-tab layouts omit `drawer`; mission layouts retain it. Dragging a pane within the tree moves its leaf without changing its id or session, and new split ids continue the counter. Rows written before the tree — `preset` + `slots` + `sizes`, one of six picker shapes — are rebuilt through a legacy reader into the tree that preset drew, and are rewritten in the new shape on their next save.

  Local tabs share a [write reservation](../../crates/runner-app/src/surfaces/front_page/tab_write.rs) across windows with chat and shell starts. A second structural edit reports a conflict. The app coalesces divider, navigator and filter changes by field, then applies them to surviving targets in the reconciled row. Before dispatch, the background operation checks the source and destination rows and the daemon connection. A store notification can arrive before the write reply, so windows continue presenting the old row until reconciliation. The Files manager retains live and hidden viewers through that handoff. Files and Changes await confirmation before accepting a selected folder.

  The store refreshes rows on the current connection even if the originating window closes or switches tabs. Only stale reads repeat. A confirmed upsert supplies a fallback row if the refresh fails. A successful delete removes its row. A later focus change requires the original window, host, tab, pane, focus and Files intent to remain current. To revert #1852 phase 2B independently, revert its PR merge with the mainline parent. Phase 2A, the daemon protocol, the persisted layout and the companion projection need no changes.

Switching tabs or detaching a view leaves the daemon parsing output. A later attachment can restore the screen from a snapshot. Explicit close actions have separate lifecycle effects, including closing a shell session (§3.5).

The mission workspace's per-slot terminal switcher predates this hierarchy and is a different, mission-scoped UI element — not a Tab in the sense above.

Chat and terminal tabs render one island per pane: `theme::bg`, 12 px radius, a 1 px border, 4 px gutters (`ISLAND_GAP`) with no accent highlight, and the work card’s 6 px outer inset (`ISLAND_MARGIN`) at the window's sides and bottom. On macOS the top inset stays 8 px (`ISLAND_TOP_MARGIN`) so island headers centre on the traffic lights; Windows and Linux have none below the caption bar. The expanded sidebar has a 4 px gap before the first island; its 6 px grab strip is centred on that island's edge, overlapping the gap. A collapsed sidebar leaves the 6 px left inset. Focus brightens the border; unfocused bodies keep `UNFOCUSED_PANE_OPACITY`. Each island has one 40 px header; there is no tab bar or Stop all/Resume all. The status reports state only. A 22 px icon button, followed by a divider, leads the right-hand actions and always offers Stop chat or Resume chat with an action/shortcut tooltip; its position does not depend on the status width, except for shells, transitions, disabled lifecycle operations or secondary-window views. Header content responds to its allocated width: detail goes first, then the name truncates, then the state label gives way to its glyph; lifecycle and right-side controls stay visible. A stopped chat has a centered, width-limited Chat stopped card with one Resume button and its effective shortcut; × handles archive. Short stopped-chat cards fit within 16 px vertical body insets by dropping the badge, clamping the reason to two then one line, omitting it and finally the title as necessary to retain Resume; narrow buttons can place the shortcut on a second line. Mission member stopped cards keep Resume slot and Restart slot. The top-right leaf is found by taking the right child of row splits and the top child of column splits; only that header hosts the hidden side panel’s toggle. The side panel is the last island. A mission tab has a mission island containing its existing header, tabs and feed/composer, plus a separate full-height Sessions/Info rail island. Its open terminal drawer is another island below the mission, separated by a 4 px row-resize gutter with no line or accent. The drawer’s 40 px header has no bottom rule; its saved height still denotes the drawer island (280 px default, 120–600 px limits), and the terminal-size estimate accounts for its header, border and bottom clearance. Shell focus brightens the drawer border and restores the mission’s normal border. Passive mirrors (whether controlled remotely, waiting in `Controller::None`, or open in a secondary local window) always render at `1.0` opacity with resting island borders, suppressed active typing cursor, intentional mismatched-grid framing (top-left pinned with a 1 px inner edge and 45° diagonal hatch when smaller; smooth `terminal_background` edge fade when larger; clean when measured cell capacities match), and one unified 34 px `ControlBar` per single-pane island, split tab, or mission member/drawer surface—keeping Mission Feed unlocked and usable while scrolling, window-local selection, copy, find, and links stay interactive. The same sidebar/rail gaps and outer inset rules apply, with the rail's 6 px resize strip centred on the rail's edge, overlapping the 4 px gap. Single-pane focus treatment remains; other routes keep their work cards.

`surfaces/windowing/windows.rs` sets `WindowOptions.window_min_size` on every platform when opening a window. Width is the saved sidebar plus its 4 px gap, a 240 px pane and 6 px right inset; height uses a fixed 400 px floor, measured to fit the fixed sidebar with its computer picker. Both scale by zoom at open. There is no runtime minimum update or programmatic resize; later sidebar/zoom changes and split squeeze retain their existing behavior.

Shell terminals have no user-facing lifecycle or exited overlay. The app and daemon share the pure pane layout model in `runner-core/src/pane_layout.rs` (re-exported by the app). The daemon closes a direct shell’s row and collapses its pane on any exit, unless it carries a planned launch-resume claim (including Windows session-end stamping). Startup closes stopped shells without claims after orphan cleanup. Startup also removes saved chat drawers and their shell rows in a transaction, preserving chats and mission drawers; companion chat layout requests containing drawer shells fail clearly. Launch resume excludes only mission drawer shells, which remain deferred until visible.

### 3.7 Settings surface

Settings is a route inside the shared work card. The [navigation groups](../../crates/runner-app/src/surfaces/settings/page/mod.rs) cover App (including Sidebar, Notifications, Terminal and Archived), Side panel and Files, Integrations (Agents and Usage), Remote, and System (Account, Privacy, Updates and About). Search also exposes Skills and MCP. The sidebar, command palette and `⌘,` open Settings and preserve the return location.

Settings → Skills reads each runtime's declared user roots. Antigravity CLI contributes `~/.gemini/antigravity-cli/skills` and `~/.gemini/skills` as a read/edit catalog with no Runner toggle. TRAE CLI 2.0 contributes only `~/.trae/skills` (or `$TRAE_HOME/skills`, not its `.coco` or `.trae-cn` compatibility roots); its pane is a read/edit catalog with no Runner toggle, and its caption points to the skill frontmatter's `disable-model-invocation` switch.

Settings → MCP reads the global server entries declared by supported runtime adapters, including Claude Code, Codex, TRAE CLI 2.0, GitHub Copilot CLI, Antigravity CLI and OpenCode directly from their config files, with no Runner-side server store. A runtime dropdown selects a detected, enabled agent; toggles register or unregister the named server for that agent, copying the first registered entry in agent order when turning it on. A server named `runner` is an ordinary user-configured row with the same toggle and editor as every other server. The detail modal shows each agent's native entry and, when agents hold different definitions under the same name, a neutral "Configured differently per agent" note rather than a warning, since per-agent arguments are often intentional; its JSON/TOML editor can also translate the change to the other registered agents, on by default only for agents whose entry already matches, while preserving their unmodelled keys. Each write changes only the named entry and preserves the rest of the file, including formatting and comments; adding servers and auth flows stay with the agents' own tooling. Reads refresh on entry, Refresh, and after writes; running sessions pick up changes on their next launch. Copilot's registration is `~/.copilot/mcp-config.json` under `mcpServers`, with a `local` entry containing `command`, empty `args`, and `tools: ["*"]`; the file is created when absent. Antigravity CLI's is `~/.gemini/config/mcp_config.json` under `mcpServers`, which agy ships at 0 bytes and Runner reads as `{}`; a copied stdio server is written the way `agy mcp add` writes it, `args` (omitted when empty), `command`, `disabled: false` and `env`, while an HTTP server is refused with a pointer to `agy mcp add` because agy's HTTP entry shape is unprobed. The 0.11 upgrade step consults the legacy `initializedMcpClients` set once and removes only a `runner` entry with no arguments whose command is this installation's legacy bridge executable under `<app data>/bin`; another installation's entry and a hand edit are logged and left unchanged. A config that cannot be read or parsed is left untouched for that launch and logged as deferred; a second-read race or write failure leaves the step pending for the next launch. See [#555](../features/archive/555-mcp-settings.md).

Preferences persist in `$APPDATA/ui-settings.json`, read by the app at launch; a first launch starts from defaults (resume-on-launch on).

**Claude accounts.** Settings → Agents → Claude Code manages named account directories, authentication status and optional shared configuration. New and resumed sessions can select an account; a running session keeps the account it launched with. Resume preserves the existing conversation location, forks use the selected account's folder, and `/clear` uses the running account. Account storage and sharing decisions are retained in the [#955 spec](../features/archive/955-claude-accounts.md); the [guide](../guide/guides/claude-accounts.md) describes the current controls.

**Notifications.** The app's notification controller observes session and mission events and posts only while Runner is in the background. Chat events default on; four independent mission switches default off. Clicking a notification routes to the target chat or mission. Settings → Notifications owns these preferences; native OS permission remains separate.

**Updates.** Every platform reports into one `UpdateState` in `updater.rs`, which the sidebar icon and the Ready popover (`surfaces/update_ui.rs`) and Settings → Updates (`surfaces/settings/updates.rs`) all read and act on through `run_update_action`. Clicking the icon starts the download at Available, opens the popover at Ready, opens Settings → Updates at Failed and Manual download only, and does nothing during Downloading, Verifying and Installing. Settings → Updates is where Cancel, Retry, Skip this version and View downloads live. Each platform keeps its engine: on macOS Sparkle checks and installs signed appcasts, and Runner's `SPUUserDriver` in `updater/sparkle.rs` shows no Sparkle window and answers its prompts, with the flow's decisions in `updater/sparkle_flow.rs`; Windows and Linux download and verify the signed installer or package before Restart to update. macOS background checks only record the update, and nothing downloads until the person clicks the icon or Download; a download they started opens the Ready popover in that window, without taking focus. The command palette's Show Runner update is the keyboard's way in, since a terminal keeps Tab: the popover at Ready, and Settings → Updates otherwise. The channel and update contracts are in §14, [Windows update behavior](windows.md#update-behavior) and [Linux in-app updates](linux.md#in-app-updates).

### 3.8 Remote computer identity

A desktop client identifies a remote computer by the fingerprint of its public host key. `Computer.id` equals `Computer.fingerprint`, the same five groups of lowercase hex digits used in `ClientKeys`. The client daemon keys routes, events and remote terminal addresses by this fingerprint. The app uses it for the computer in each `Subject::RemoteChat` in the in-memory window registry. Window layouts and SQLite need no migration.

At the relay boundary, `ListAccountHosts` supplies a numeric ID. The client keeps it as `relay_host_id` and uses it to open the relay socket. Local `remote_*` requests accept the fingerprint or the numeric ID for compatibility with older scripts. The relay framing, IK handshake and companion protocol v1 stay unchanged.

The [CLI](../../crates/runner-cli/src/client.rs) checks local submission separately from dispatch on the [remote route](concurrency.md). A failure before local submission proves the host received no write. After submission the result is uncertain unless a valid daemon response supplies evidence. The optional `ClientError.remote_dispatch` field carries an unsent decision, possible dispatch or a host error code alongside any typed worktree or runtime version detail. A host failure during combined archive can follow a partial change. The CLI keeps confirmation reads separate from acknowledged writes and never repeats a mutation automatically.

The client daemon keeps paired computers in `remote-computers.json` in its data directory. Version 1 maps each fingerprint to the computer's name, host information, pairing and last-seen times, and relay origin and host ID. The [route manager](../../crates/runner-daemon/src/remote/client/route.rs) uses saved LAN and Tailscale endpoints and route preferences to choose between direct and relay connections. A paired host can be dialed directly before the relay listing completes. Pending writes can defer a voluntary route change. The daemon replaces the file atomically with mode `0600` on Unix. Pairing keys remain in the secret store. Only a matching `ClientKeys` entry establishes pairing.

While signed in, a successful relay listing updates the saved metadata of paired computers. The daemon merges both lists by fingerprint, with the current relay listing supplying availability and relay addresses. If re-enrollment leaves multiple rows for one fingerprint, the row marked as this computer always wins, even while paused. For other computers the daemon prefers an online row, then the most recent connection or last-seen time, then the higher numeric ID. A change of relay address cancels the old route. Other IDs in the listing remain temporary aliases for requests and settings migration.

The app migrates numeric keys in `remoteSidebars` and `paletteRecentRemotePlaces` in `ui-settings.json`. An existing fingerprint entry wins a conflict. Numeric keys survive sign-out and failed refreshes and are discarded only when a successful relay listing omits them. Chat and crew history in `launcher-recent.json` already contains the fingerprint alongside the old ID, so the launcher can migrate these keys on load even while offline.

Each Runner installation reuses its single X25519 host identity (`host-identity`) in both directions, owned exclusively by `remote::run` (#1924). Before any migration write, `remote/store.rs::restore` inspects both `host-identity` and any legacy v1 Relay enrollment key alongside the saved fingerprint, verifying full 32-byte public-key continuity and preserving conflicting secrets, enrollment, and trust unchanged for recovery. A clean client-only profile that has never hosted can lazily create `host-identity` on first optional outbound proof without mutating listeners, `remote-direct.json`, `remote.json`, or `remote-trust.json`, while Settings and `runner remote status` hide the hosting fingerprint whenever all incoming routes, host enrollment, pairing windows, and incoming pairings are absent (`shows_hosting_fingerprint`). Deliberate **Reset remote access** stages a local `remote-reset-pending.json` marker and a replacement identity with `reset_cleanup_pending: true` durably before clearing trust, `ClientKeys`, and `remote-computers.json`, finishing interrupted cleanup at startup before either direction opens saved routes while leaving working outbound credentials usable when no reset is pending and only the optional `host-identity` cannot be read.

Private v1 `remote-trust.json` carries two optional host-scoped sections—`installation_bindings` (mapping full incoming pairing public keys to verified installation public keys without reassigning an existing binding) and `revocations` (persisting full revoked pairing keys and blocked installation keys independently of active devices and bindings)—while preserving unknown, foreign, future, and `#1867` raw JSON fields across writes. Eager `Inbox::trust_writes` serializes every trust replacement, restricts pending revokes immediately across direct and Relay channels and restarts, commits exact-key revocation even when `installation_bindings` is unreadable, and surfaces a retryable restart warning when `revocations` cannot be saved. Hosts and clients never expose installation bindings or row matches in `PairedDevice`, `Computer`, `RemoteTrust`, or CLI list JSON; instead, the desktop fetches verified one-to-one outgoing-to-incoming matches over local-only `remote_device_matches` (refreshed via `"remote/device_matches_changed"` without contacting Relay, guarded by revision and daemon connection epoch) and revokes a single selected incoming key through `remote_revoke_device_with_coverage` (keeping `remote_revoke_device` compatible).

## 4. Coordination primitives — *what flows between crew members*

Crew members don't share a programming model; they share an IM-like surface.

| Primitive | Role | Shipped | Planned |
|---|---|:---:|:---:|
| **Signal** | Typed notification; the router handles built-ins. Verb grammar. | ✅ | |
| **Message** | Prose, broadcast or directed to a specific slot. | ✅ | |
| **Inbox** | Per-slot projection: broadcasts + messages addressed to me. | ✅ | |
| **Thread** | Scoped sub-conversation within a mission. | | not planned |
| **Fact** | KV whiteboard; "what is currently true in this mission." | | not planned |
| **Mention** | Leading `@handle` addresses one or more members; mentions later in prose remain text. | ✅ | |
| **Reaction** | Lightweight signal attached to a message. | | later |

### 4.1 Signal — *"something happened, please wake the right surface"*

The router has fixed handlers for built-in signal types (§8.1). A signal carries a JSON `payload` for the router and UI. The wire accepts arbitrary type strings so historical and unknown signals remain readable as generic events. Human-readable conversation belongs in messages.

### 4.2 Message — *"here's what I think"*

Prose, addressed to one member, several members or the mission.

- **Broadcast** — `runner msg post "<text>"`. Goes to every other crew member's inbox; a human-authored broadcast goes to every crew member.
- **Directed** — `runner msg post --to coder --to reviewer "<text>"`, or `runner msg post "@coder @reviewer <text>"`. Repeatable explicit recipients take precedence over leading mentions. Mid-text mentions do not address. Unknown handles and `human` are refused with the valid handles.

Messages are flat, with one stream per mission. Durable conclusions belong in project files, code, commits or message prose. `Recipients` reads a string, an array or `null`; it writes one handle as a string, several as an array and a broadcast as `null`. Existing single-recipient logs keep their form. CLI posting, mission operations and the composer use `runner_core::addressing::resolve`.

### 4.3 Inbox — *"what's in my mailbox"*

Each member's subscription starts at its human-authored `role_joined`, or at mission start for an original member. Membership is shared by the bus, router and reads through `Event::addresses(h)`:

```
inbox(h) = events since joining where
           kind = "message" AND from != h AND (to is empty OR to contains h)
```

`runner msg read` prints only messages after the latest ack, in stream order, followed by a digest of other members' directed traffic. The digest excludes the caller's sent and addressed messages, spans the previous ack through the last inbox message printed, and shows the latest ten entries in log order as truncated single lines. Empty inbox reads emit no digest or ack.

`runner msg read --all` prints all crew messages since joining, including the caller's sent messages and traffic between others, without a digest. `--since ID` selects after that event ID; `--from HANDLE` filters the selected messages by sender. Either filter disables acks and the digest, including with `--all`. Unfiltered reads ack only fully printed messages in the caller's own inbox, through its last printed inbox ID, and only after successful output. Other members' traffic and digest entries never advance the ack. Filtered reads with unread inbox messages emit a stderr diagnostic with the unread count from the captured batch and an actionable unfiltered-read hint, including when no selected messages print. The count ignores the query filters and respects the membership boundary and latest valid acknowledgement; stdout and acknowledgement semantics are unchanged.

The dispatcher types the unchanged pointer notification ``[inbox] N new messages — run `runner msg read` to view.`` according to §8.5. A recipient reads when notified and uses `--all` after a resume or when earlier messages are no longer in context.

### 4.4 Event — *the unifying transport*

Every coordination primitive is persisted as an **event** — one line in the per-mission NDJSON file:

```jsonc
{
  "id":         "01HG3K1YRG7RQ3N9...",  // ULID: time-sortable, monotonic within ms
  "ts":         "2026-04-21T12:34:56.123Z",
  "crew_id":    "01HG...",                       // omitted for a crew-less mission
  "mission_id": "01HG...",
  "kind":       "signal",                // signal | message
  "from":       "coder",                 // slot handle | "human" | "router"
  "to":         null,                    // null = broadcast; string or array = directed
  "type":       "ask",            // for kind=signal; omitted for kind=message
  "payload":    { "...": "..." }         // kind-specific (e.g. { "text": "..." } for messages)
}
```

`kind` discriminates. For `kind: "signal"`, `type` carries the verb; for `kind: "message"`, the prose lives in `payload.text`. Crew members interact through CLI verbs (`runner ask`, `runner msg`), not the event schema directly. Event-log primitives (ULIDs with a monotonic floor, cross-process append locking, tail repair of a torn last line) live in `crates/runner-core`.

## 5. PTY session runtime

A **pseudo-terminal (PTY)** is a kernel-emulated terminal device. To the child it looks like a real TTY — `isatty()` is true, `ioctl(TIOCGWINSZ)` reports a window size, signals route correctly — but the other end is a file descriptor held by a controlling process. The kernel exposes the pair as a **slave** (the child's stdin/stdout/stderr) and a **master** (what Runner reads from and writes to). It's the same primitive `ssh`, `tmux`, and every terminal emulator use. Runner uses the `portable-pty` crate, which wraps the POSIX primitives; for the rigorous treatment see Stevens & Rago, *APUE*, chapter 19.

### 5.1 Topology at a glance

Output (agent → screen + status):

```text
child → PTY reader → daemon manager forwarder
                       ├─ numbered bytes → client queue → app TerminalMirror → GPUI
                       └─ authoritative TerminalModel → draft observations
hooks / idle detector → daemon session state → events → app AppStore
```

Input (UI + router → agent):

```text
GPUI element → mirror key/IME/mouse encoding → input frame → daemon input queue ─┐
Router (prompts, human responses, inbox nudges) → reserved delivery path ────────┼→ PTY writer → child
TerminalModel query replies → terminal-event worker ──────────────────────────┘
```

PtyRuntime holds the master and serialized writer in `runnerd`. Bus-side coordination continues independently of an app connection:

```text
child → runner CLI → events.ndjson → daemon EventBus → Router → delivery writer
```

Each live session has its own daemon reader, writer, idle detector and authoritative `TerminalModel`; attached app panes use mirrors. [Process model](process-model.md) covers their channel and snapshot boundaries.

The daemon stores each new local shell directory reported by OSC 7 before its terminal event worker emits `terminal/metadata-changed`. Repeated reports of the same directory are silent. Shell titles use the same event. The bridge refreshes metadata on that event, `session/updated` and `router/delivery-blocked`, and reconciles all sessions on `daemon/lagged`. Output and resize frames update the mirror without polling for metadata. Attach, reconnect and resync also fetch metadata, with bounded retries on failure.

### 5.2 Why PTY (not pipes) and why libghostty-vt

Claude Code, Codex, TRAE CLI, GitHub Copilot CLI, pi, and Antigravity CLI are TUIs. They check `isatty()`; if false they degrade. Their output is escape sequences that only a terminal emulator can render. The PTY gives the child a real terminal; Ghostty's `libghostty-vt` (`vt-1.0.2`) gives Runner a full-featured emulator — VT500 parser, page-based primary and alternate screens, scrollback reflow, selection, incremental search, tracked grid anchors, mouse and Kitty keyboard encoders, binary attach snapshots, and native callbacks for `OSC 7`, `DEC 2031`, `OSC 52/1337/5522`, `OSC 7501`, `OSC 133`, `CSI 14/16/18 t` and `DEC 2026` — without reinventing one or maintaining external byte scanners. Each `TerminalModel` (in `runnerd`) and `TerminalMirror` (in `runner-app`) runs one single-owner actor thread so `!Send`/`!Sync` Ghostty handles stay thread-local. For synchronized updates (`ESC[?2026h`..`ESC[?2026l`), `libghostty-vt`'s native `RENDER_HOLD` callback lets parsing continue immediately while the mirror holds its pre-begin `ViewportSnapshot`, releasing after a 150 ms deadline on the actor's `recv_timeout` loop if no end marker arrives (#647, #1508).

### 5.3 Spawn

The session runtime is encapsulated behind a `SessionRuntime` trait so SessionManager doesn't know whether the runtime is in-process PTY or anything else; only `PtyRuntime` is shipped.

Login-shell discovery is startup-safe and shared: setup seeds SessionManager from the last successful `LoginShellEnv` snapshot, paints the app, then runs the configured shell probe on a background thread with a five-second deadline. A successful probe atomically swaps the environment used by future spawns and emits `runtime/changed`; a failure leaves the prior snapshot active and records the outcome for Settings → Agents.

Built-in runtime commands are resolved in Rust against the same PATH the child receives: a persisted runtime override, then the first executable found on the composed PATH, then the bare catalog command only while discovery is in flight. Once discovery completes, a missing executable fails before PTY creation with a pointer to Settings → Agents.

The catalog minimum version is checked during shared executable resolution, before launch flags are composed, for direct chats, role chats, resume, startup resume, fork and mission slots. The [dedicated adapters](../../crates/runner-daemon/src/runtimes/) and [declarative catalog](../../crates/runner-core/src/protocol/runtime_declarative.rs) supply minimum versions. An unknown, timed-out or unparsable installed version remains allowed. A refusal carries `RuntimeVersionGate` through the daemon client protocol and the remote companion error envelope, with the runtime, installed version and minimum. Operation context preserves that typed refusal. An unintentional non-zero exit in the first ten seconds before the first turn is separately classified by the runtime adapter using a bounded output tail. Codex recognizes config-loading errors; `AgentStatus.startup_error` keeps the classified cause with the stop, and a new attachment clears it. Unclassified exits retain their existing lifecycle behavior. The [#1165 CLI probes](../tests/archive/1165-codex-compatibility.md) record the historical 0.149.0 hook-execution probes and platform limits.

```
portable_pty::openpty(rows, cols)          rows/cols: explicit pane size > latest in-memory
  ├─ master handle  → kept by PtyRuntime            measurement > persisted last_cols/rows > 80×24
  └─ slave handle   → given to child via spawn_command()

Child inherits (mission session):
  PATH              = <mission shim>:$APPDATA/bin:<login-shell PATH>:<curated CLI dirs>:<process PATH>
  RUNNER_CREW_ID    = <ulid>                      (unset for a mission with no crew)
  RUNNER_MISSION_ID = <ulid>
  RUNNER_HANDLE     = <slot_handle>
  RUNNER_EVENT_LOG  = <mission directory>/events.ndjson  (with or without a crew, §7.1)
  TERM              = xterm-256color
  COLORTERM         = truecolor
  COLUMNS / LINES   = the spawn size
  <login-shell proxy env: HTTP_PROXY/HTTPS_PROXY/NO_PROXY>

Every session, mission or direct chat, also gets:
  RUNNER_SESSION_ID  = <Runner session id>        (agent sessions only, not shells; §9.4)
  RUNNER_SESSION_CLI = <this build's runner CLI>  (another build's runner on PATH hands back to it, #1149)
  RUNNER_HOOK_SESSION / _GENERATION / _EXECUTABLE / _ENDPOINT
                     = hook identity and the daemon's report endpoint, for runtimes with hooks
  LC_CTYPE           = UTF-8, on macOS only, when no layer supplies a locale (#461)

PtyRuntime:
  launch the child, start the blocking reader and idle detector
  send RuntimeOutput to the manager

SessionManager:
  install the runtime handle and authoritative terminal, reconcile pending size
  publish session/spawned and start the output forwarder
  forward bytes to subscribers and the terminal actor
  drain final output, reconcile the row and publish session/exit
```

**Terminal shells report their directory** ([#575](../guide/guides/chats-and-windows.md#split-and-navigate)). On Unix, [terminal preparation](../../crates/runner-daemon/src/session/manager/shell.rs) calls `shell_integration::inject` for `zsh` and `bash` on both launch and restore. That writes the scripts embedded from `crates/runner-daemon/shell-integration/` to `$APPDATA/shell-integration/`, compared first and replaced through a rename, and adds environment variables. Argv stays as it is.

- **zsh:** `ZDOTDIR` points at a wrapper `.zshenv`. It restores the user's `ZDOTDIR` (passed as `RUNNER_ZSH_ZDOTDIR`) or unsets it, then sources the user's `.zshenv`, so zsh reads the rest of the user's startup files itself.
- **bash:** `PROMPT_COMMAND` carries a bootstrap, `. "$RUNNER_BASH_INTEGRATION"`. At the first prompt, after bash has read its own startup files, the bootstrap swaps itself for the hook and stops exporting `PROMPT_COMMAND`.

The hook prints `ESC ] 7 ; file://<percent-encoded $PWD> ST` at each prompt, with an empty host: it only runs in a local shell, and a hostname read at shell start goes stale when the network changes it. When the user's configuration already sends OSC 7 (a prompt hook, a function one calls, or the prompt string, found by a bounded transitive scan), the hook removes itself. It rescans whenever the hook lists or the prompt strings change. Agent sessions, role-backed shell chats, mission slots, other shells and Windows get no injection.

On the terminal side, `TerminalModel` receives `OSC 7` reports directly through `libghostty-vt`'s native `GHOSTTY_TERMINAL_OPT_PWD_CHANGED` callback, validating the `file://` URI, local host (`host.is_local_host`), and absolute path to update the session's live cwd. `live_cwd()` offers that cwd only while it is a directory. A terminal split and New terminal start from it (§3.6), and relative file links try it before the spawn cwd. Mission terminal drawers retain their existing cwd selection; chat tabs use shell panes.

The adapter selects the instruction and first-turn channels (§6). A fresh launch can deliver the turn in argv or through the delayed PTY path, including Windows batch wrappers. For a genuine conversation resume, Runner restores the saved instructions where applicable and suppresses the first turn. A manual Resume that falls back to a new conversation supplies a fresh first turn.

Each mission session is independent: one session's exit or failed spawn never stops another. A clean exit marks only that session stopped; a crash or failed spawn marks only that session crashed and emits `session/exit`. Live siblings continue running, queued slots continue spawning, and the mission stays `running`. Stop all, mission stop and Archive still kill every session and cancel queued spawns; role deletion still kills every session for that role. Mission start's synchronous registration phase remains all-or-nothing.

A mission slot has three lifecycle actions ([542](../guide/concepts/missions.md#stop-resume-and-archive)): **Stop** synchronously kills and reaps only its PTY, leaving the mission and sibling slots running; **Resume** respawns its existing row and asks the agent CLI to restore its conversation; **Restart** kills a running PTY and respawns the same row as a fresh conversation with its cold-start first turn. Restart replaces the agent key while retaining the Runner session id, router mapping, tabs, and mission event history. Resume and Restart share a per-session claim so concurrent requests cannot spawn twice or kill an in-flight respawn. Both accept current pane dimensions ahead of the persisted size, including when a stopped pane was resized. A mission slot only resumes or restarts while its mission is running and unarchived.

Restart records a human `slot_restarted` signal followed by a `runner` message to every other member asking them to re-send the slot's task and context. The existing message router nudges the recipients' inboxes. A notification append failure leaves the successful restart intact and emits a session warning so the human knows to re-send context. Rail controls act immediately; the stopped-slot pane offers **Resume slot** and **Restart slot** while siblings are live. When all slots are stopped, the mission-wide **Resume** and **Archive** card remains. Only header **Stop all slots** asks for confirmation and names the running slot count ("Stop all N running slots?", or "Stop the running slot?" for one).

### 5.4 Native wiring and human takeover

- The terminal element renders its attached mirror's latest published `Arc<ViewportSnapshot>`. A pane that mounts late first restores the daemon's binary snapshot (or VT snapshot for companion clients), then follows numbered output; paint reads only the immutable viewport snapshot without blocking on `vt_write`.
- Keys are encoded through `libghostty-vt`'s key, mouse and paste encoders (`mappings.rs`) from the mirror's mode (application cursor keys, bracketed paste, ⌥ as Meta, and, once an app has pushed the kitty keyboard protocol's disambiguate level, Esc and the ambiguous chords such as Shift/Alt+Enter and Alt/Ctrl+letter as `CSI code;mods u` in place of `ESC CR`, `ESC d` and the control bytes); Phase 1 caps the Kitty keyboard stack and `CSI ? u` replies to bit 0 (`DISAMBIGUATE_ESC_CODES`) to match Runner's encoder; IME composition is native, with marked text drawn in the grid; mouse reporting modes 1000/1002/1003/1006 are honored and Shift bypasses them for selection and scrollback; selection (`selection.h`), lazy VT-row regex search (`terminal/find.rs`) and tracked cell anchoring (`TrackedGridRef`) run inside the mirror actor.
- **Local typing** sends one `wire::TYPED_INPUT` frame per key or paste with its draft observation and exact encoded bytes. Ordinary printable commits skip idle `set_composing(false)` calls. The connection input worker processes these frames alongside raw `wire::INPUT` and `wire::RESIZE`. For both input kinds, one `PendingDesktopInput` guard protects CLI admission from the connection reader through handoff to the session queue.
- **IME preedit** updates and clears still use synchronous `terminal_observe_input` requests. The request waits outside the connection’s `owners` lock for a barrier in the input FIFO, so a new composition cannot overtake a queued Enter. Dispatch then holds `owners` to serialize composition changes with disconnect cleanup.
- **Resize requests** are immediate. The pane that owns the terminal's size pushes each measured size from `prepaint`; `TerminalMirror::resize` sends a one-way frame. The daemon applies a controller's PTY ioctl and authoritative resize when that frame arrives, and sends an ordered `Resized` frame to every viewer including the sender. Each mirror reflows its local grid only from the attach snapshot and those frames, so a rejected non-controller request leaves the mirror's size unchanged. A 175 ms settle thread only persists the final size once per storm. Nothing clears the grid on resize: the TUI's own SIGWINCH repaint plus Ghostty's reflow is the whole story (M6.6 — the earlier "clear and replay" contract duplicated history, because `ESC[2J` on the primary screen scrolls the viewport into scrollback).

**Human takeover is a first-class capability.** At any moment the human can type directly into any session's stdin — the same writer the router uses. The pane is a real terminal, not a log viewer: special keys pass through untouched, and the agent cannot tell whether bytes came from the router, the human, or its normal terminal input.

The mission feed also accepts messages from the person running the mission (§8.4). Those messages use the mission log and inbox delivery rules. Typing in a terminal sends input directly to that session.

### 5.5 Sessions outlive views; terminals outlive panes

The daemon owns sessions independently of windows. When the app disconnects with Keep running, agents keep working and the router continues to process mission events.

In the daemon, `PtyRuntime` owns the PTY and `TerminalModel` owns the authoritative text grid. The desktop `TerminalBridge` shares one mirror per session across panes. A local `ATTACH` can claim graphics ownership, and a replacement can name its previous subscriber to transfer the claim under the session lock. Only this mirror receives the program's original Kitty commands. It owns the images, replies and placements on both screens. A hidden owner continues applying commands while rendering and animation ticks pause. The daemon routes text to every attachment and orders graphics replies and cursor advances with other terminal effects. [Graphics routing](../tech/libghostty-vt.md#viewer-owned-kitty-graphics-and-pixel-geometry) describes the acknowledgement boundary.

Local binary snapshots include cell dimensions in the fixed `SNAPSHOT` header and `controller`, `title_stack` and `graphics_owner` in JSON metadata. The daemon streams `SNAPSHOT_DATA` off the session lock, including for snapshots above the 64 MiB frame limit. Both local and companion snapshots omit images. Switching tabs or moving a chat retains the mirror. Replacing it after **Keep running**, reconnect or resync restores text and requires a new full image.

Over companion protocol v1, hosts advertise `terminalResume` alongside `attach`/`input`/`takeControl`/`viewport`/`detach`/`ping` (keeping `resume` for resuming stopped chats): each attached stream retains up to 256 KiB of sent `output`/`resized` messages and lingers for 60 seconds after a channel drop keyed by device fingerprint and session (releasing control at once, and dropping immediately on Revoke, Reset identity or turning remote access off), so a reconnecting client carrying `attach.resume` continues from `seq + 1` on `{"resumed": true}` without a snapshot or repaint and falls back to a snapshot otherwise. Closing a view releases its viewer lease, not the process or authoritative grid. Relaunching the app reconnects and attaches current snapshots; it does not resume already-running agents.

**Quitting chooses session lifetime.** Settings → General → When Runner quits defaults to Ask. With live sessions, a user quit (⌘Q, Quit menu, Windows last-window close) offers Keep them running or Stop them, names working agents and supports Cancel, Enter, Escape and Don’t ask again. The last confirmed choice is preselected. Keep disconnects only the app. Stop uses `Shutdown { stop_sessions: true }`: stamp launch resume, kill sessions and end the daemon. macOS ⌥⌘Q bypasses the dialog and always stops. With no live sessions a normal quit leaves the idle daemon running.

OS and update quits never ask and leave the daemon running. On OS SIGTERM or Windows logoff/shutdown/console-close, the daemon stamps and stops the sessions itself. Sparkle marks relaunch through its delegate; Windows marks the installer quit. A new app build detects a sidecar hash mismatch, stops the old daemon with stamping, replaces the sidecar and starts the new daemon, unless another app is still connected to the old daemon after a three-second grace, in which case it refuses rather than disconnect that app; on Windows it first waits for the old daemon's process to exit and moves a sidecar still in use aside ([Windows](windows.md)). The toast “Restarted N sessions in Runner <version>” counts successful launch resumes. Crashes stop the affected daemon’s sessions; the app reconnects and shows the short error toast “Background service restarted · N sessions stopped”. After repeated failures, each window’s main content has a persistent danger banner with Open log and Try again beneath its header, excluding the sidebar and side panel. Try again restores the connection in one attempt without resuming stopped sessions; a failed attempt or another crash returns to the capped notice. Resume creates a fresh child against the same row and saved conversation key. When a resumed child exits unsuccessfully within three seconds, the key is cleared only if the runtime's conversation probe confirms the conversation is gone; otherwise the row is marked crashed with its key, `runnerd.log` records the exit code and elapsed time, and the next Resume retries the same conversation.

Copilot assigns a UUID before spawning and persists it as `agent_session_key`, then passes `--session-id <uuid>` for both fresh starts and resumes. The conversation probe checks `$COPILOT_HOME` (otherwise `~/.copilot`), `session-state/<uuid>/events.jsonl`; a missing transcript starts fresh with the same id and includes the cold-start first turn. Before every Copilot spawn, Runner seeds the exact cwd in `config.json` `trustedFolders`, keeping the leading `//` header and unrelated values; `--yolo` alone does not bypass folder trust. Default and Accept edits role permission modes respectively write no permission flag and `--allow-tool=write`; Auto is not offered. Chats strip all Copilot permission flags.

Pi also assigns and persists a UUID before the first process spawn, then passes `--session-id <uuid>` on fresh and resumed sessions. Its conversation probe mirrors the child's effective environment: the role overrides Runner's inherited process environment, `PI_CODING_AGENT_SESSION_DIR` selects one flat directory, `PI_CODING_AGENT_DIR` selects `sessions/<slug>/` beneath the agent directory, and the fallback is `~/.pi/agent/sessions/<slug>/`; every layout names files `<ISO timestamp with colons and periods replaced by hyphens>_<uuid>.jsonl`. `sessionDir` in `settings.json` and a role's own `--session-dir` argument are not honoured. A missing file starts fresh under the same id, with every mission member receiving its goal again. Direct chats refresh the `--append-system-prompt` file even on a genuine resume.

Antigravity CLI assigns its own conversation id, and only when the first message is sent, so a fresh spawn carries no key. `runtimes/antigravity/agy_capture.rs` tails the session's `--log-file` for agy's `Created conversation <uuid>` line and writes that id into `agent_session_key`, guarded by the row's start time and running status; a blank chat keeps tailing until its first message or the end of the session. A resume passes `--conversation <key>` after the role's args. The probe checks `~/.gemini/antigravity-cli/conversations/<key>.db`, a global store, so the cwd does not matter; when it is missing the resume starts fresh with the cold-start first turn and captures a new key, and when agy itself falls back to a new conversation, that conversation's line replaces the key. The log is cleared before every spawn, removed with its row, and swept at startup for rows that no longer exist. Before every spawn, `runtimes/antigravity/agy_trust.rs` adds the exact cwd to `trustedWorkspaces` in `~/.gemini/antigravity-cli/settings.json`, rewriting only that member so every other byte of agy's file stays as agy wrote it. Accept edits writes `--mode accept-edits`, Bypass `--dangerously-skip-permissions`, and Auto is not offered; the strip covers both flags in every spelling Go's `flag` package accepts (`-x`, `--x`, `-x=v`, `--x=v`).

Fork creates a new direct-chat row without writing the source row, key, PTY, or conversation file. The new row copies the source's project, role, cwd, runtime, command, model, and effort columns. Claude Code starts the visible TUI directly with `--resume <source> --fork-session --session-id <new>` and a caller-assigned key; Grok Build does the same with `--resume <source> --fork-session -s <new>`; Pi uses `--fork <source> --session-id <new>` with the fork row's own refreshed system-prompt file; Codex runs a bounded headless `exec fork` until it has a lineage-validated `thread.started` key, persists that key, marks the temporary row stopped, and starts the visible PTY through the ordinary resume path. A direct-spawn, materialization, or resume failure removes both the fork row and its tab. The runtime definition's `native_fork` capability enables Claude Code, Codex, Pi and Grok Build and excludes TRAE, Copilot, Antigravity, Cursor and OpenCode. An untouched Claude fork is intentionally copy-on-write: manual resume falls back to a fresh chat and launch-time resume reports it unavailable; re-fork the source instead of adding recovery state.

### 5.6 Writer serialization

The PTY writer is shared between the human, the router and the terminal's query replies. Every write goes through the session's ordered **input writer** ([#1377](https://github.com/yicheng47/runner/issues/1377), `session/manager/input_writer.rs`): callers queue bytes while they hold their session locks and wait for the write after releasing them, and only the session's `pty-input-<id>` thread blocks in the PTY write, behind PtyRuntime's writer mutex. A write that has not returned after five seconds reports overdue and emits `session/input-error` instead of failing, because a blocking PTY write cannot be cancelled and its bytes still arrive if the agent reads again. A session holds at most 1 MiB unwritten, except one larger write while nothing else is queued. Direct chats and mission panes send one-way input frames to a per-session **queued input worker** in the daemon, so a delivery waiting on the draft gate (§8.5) never parks GPUI’s render thread. Pastes are bracketed when the TUI has enabled bracketed paste, and the first-turn paste is verified against the grid before Enter is sent.

### 5.7 Blocking PTY workers and async IPC

The blocking PTY reader and the lazily started input writer run on dedicated OS threads. The manager forwarder, terminal actor, effects worker and queued input worker isolate parsing, delivery and writes. Tokio runs the daemon’s local protocol and companion channels. See [Concurrency](concurrency.md) for task lifetimes and request limits.

### 5.8 Scrollback and size

Each authoritative `TerminalModel` keeps persistent parser state and the scrollback set in Terminal settings, 10,000 lines by default, which the app sends to the daemon for each session with `terminal_configure`. The app mirrors it through snapshots with unfinished parser input, sequence numbers, cursor and modes, then applies numbered output. Its viewer’s selection and scroll position stay local. A pane resize immediately sends a request to the daemon; every mirror, including the sender, follows the attach snapshot and ordered `Resized` frames. Non-controller requests leave the mirror's size unchanged. The manager persists settled sizes, and daemon launch resume reads those dimensions before a pane exists.

Find in terminal ([#897](https://github.com/yicheng47/runner/issues/897)) runs in the app inside the mirror actor lazily over `libghostty-vt` rows (`vt::Terminal`), so matches cross soft wraps without copying scrollback to the UI thread and without involving the daemon. Counting walks backward from the newest row and stops at 1,000 matches, while stepping and selection search across deep history on demand with full Unicode case folding, combining-mark stripping on plain queries, and non-overlapping spans; visible highlights are computed with full logical-line context and published on `ViewportSnapshot` so prepaint reads them with zero blocking. Find state belongs to the terminal view, not the session, since one session can show in several places. The bar floats over the terminal, so opening or closing it never resizes the PTY, and stepping scrolls the viewer locally, never through a mouse report to the program. `TrackedGridRef` anchors (`MatchAnchor` and `GridAnchor`) keep the active match and a pre-find scrolled viewport on their content across arriving output and resize reflow.

### 5.9 Death and kill

On natural exit, `PtyRuntime` reaps the child and the manager forwarder drains output before reconciling status and publishing `session/exit`. An explicit stop waits for process cleanup. Unix uses a hangup followed by process-group escalation if necessary. Windows uses Job Objects to supervise the process tree. See the [process model](process-model.md#lifecycle).

### 5.10 Busy / idle inference

The baseline detector infers activity from PTY byte traffic ([#124](../../crates/runner-daemon/src/session/pty_runtime.rs)). It is a heuristic: output silence cannot distinguish thinking from readiness inside an interactive agent, and foreground process ownership has the same limitation. Codex adds a narrow title hint inside this baseline: the backend PTY reader passes bytes to the Codex terminal adapter for every Codex session, including a mission slot with no open pane. The adapter parses OSC titles, and a recognized Codex activity title takes precedence over bytes while the fallback owns the session.

The session manager holds one `session/state/SessionModel` under the existing per-session mutex. Its pure `apply(SessionEvent, now) -> Effects` owns status, draft, attention, completion, activity revision and conversation identity. The manager executes publications, mission-log appends, delivery notifications and guarded key persistence after reduction; the reducer performs no IO or locking. Watchers emit `AgentEvent`s from native reports and CLI-specific correlation; `session/state/agent/` owns hook-driven turn state, open interactions, detail and outcomes and builds the published `AgentObservation`, while OSC 7501 authoritative runtimes (Codex, Claude Code, pi, Grok Build, OpenCode, Antigravity CLI and TRAE CLI 2.0) reduce root `SessionEvent::ProgramStatus` reports directly alongside identity/native-outcome events and synchronous cancel-key pairing. `StatusSource` gives the existing source strings typed names without changing event payloads.

The current sources and precedence are:

1. **`forwarder`.** `IdleDetector` reports Busy on PTY output and Idle after 2 s of silence. A 500 ms grace window re-armed on resize prevents resize output from waking an idle session. The Codex adapter owns `CodexTitleHint` and `CodexStartup` in `runtimes/codex/terminal.rs` and emits title/readiness events for the reducer; the shared detector holds no Codex state. Two distinct frames from Codex's ten-frame leading activity spinner confirm the title format; a matching title with that leading activity item removed is an Idle hint. The recorded thread-renaming suffix may keep an already established Idle hint through its own spinner and generated-name update, but a bare/custom/reset title, a status word, or a spinner embedded in unrelated text cannot establish Idle. Unknown formats immediately return to byte activity. A successful local, pasted, routed or automatic submission invalidates the hint, and a new PTY starts without title state. `CodexStartup` remains the separate untouched-launch readiness mechanism from [#687](../tests/archive/687-codex-pre-hook-idle.md). An active hook adapter owns activity and makes the reducer reject all forwarder status transitions; `note_forwarder_transition` delegates that decision to it. Without hook ownership, it rejects forwarder Busy while `suppress_local_input_busy` is set.
2. **`input-submit`.** Input submission can mark the session Busy and is not blocked by the forwarder guards. The sink clears local-input suppression on an accepted Idle report and deduplicates unchanged activity. The input path reduces submission and typing under the same state lock as the stdin write, and reduces a rollback if the write fails. `InputTracker` supplies input observations and influences local-input suppression; it does not own Busy/Idle. A Busy that rests on a submit alone, or on a router-confirmed delivery, is armed with `SUBMIT_TURN_START_WINDOW` (10 s) and withdrawn if the agent shows no turn in that time: the reducer restores the last hook state (or, for an output-only session, the observation the submit overwrote), disarms the completion the submit armed, and publishes Idle with source `input-timeout`. What shows a turn depends on who owns status. Under hooks it is the first agent report that changes the published status, such as `UserPromptSubmit`; terminal output is no evidence, because Codex repaints its composer on an Enter it ignores. Under a native Codex status report it is a changed report. For an output-only session any terminal output is the evidence, and the idle detector then returns the session to Idle after silence; only a submit that produces no output at all is withdrawn. Any later change of activity, a detach, attach or exit, or a failed stdin write supersedes the armed Busy, and a turn that starts after the withdrawal publishes Busy normally. The forwarder loop checks the deadline on every iteration through `expire_submit_busy`, so the clock is the session manager's own (`session::clock`) and no extra timer thread exists.

Mission sessions and direct chats are both seeded Busy with source `spawn` at spawn, so a slot reads Working · estimated from its first byte. After that seed, the output forwarder appends mission `session_status` transitions with their source to the mission log and the router updates its status projection. Direct chats stay off-bus: SessionManager stores their latest activity and emits `session/status` to every window; sidebar aggregation drives activity and completion/unread indicators. Activity alone does not decide inbox delivery: draft state, surfaced interactions and submission confirmation govern readiness (§8.5). Shells still use byte activity, so a silent command can read Idle until the planned shell integration provides explicit boundaries.

GitHub Copilot CLI has a lifecycle status hook adapter on macOS and Windows; Cursor has identity hooks on Unix. Codex (0.164.0+), Claude Code (2.1.295+), pi (1.1.0+), Grok Build (1.0.89+) and OpenCode (2.1.0+) use native OSC 7501 program status as their primary status authority in chats and missions while keeping only identity/coordination hooks (`SessionStart`/`UserPromptSubmit` for Codex, Claude Code and Grok Build; conversation-route `tui.mjs` identity snapshots for OpenCode; `session_start`/`input`/`editor_draft` plus a narrow `ui_prompt_start`/`ui_prompt_end`/`session_shutdown` wait overlay deduplicated behind OSC 7501 `blocked` for pi) plus native transcript/session-store and cancel-key outcome reconciliation; native platform evidence is recorded separately in the [supported-agent guide](../guide/reference/supported-agents.md). Reporters send bounded typed reports to the secured daemon endpoint with session and spawn-generation checks ([#797](../features/archive/797-hook-status-ipc.md)). The bundled `runner hook report` is connect-only. Codex uses a persistent `runner hook serve` stdio helper for its identity hooks; this internal helper does not restore the retired Runner workspace MCP API. `HookFeed` drains an in-memory receiver, with no per-event payload files.

Antigravity CLI 1.5.8+ uses native OSC 7501 program status without lifecycle hooks. Managed sessions promote it to authoritative Working, Idle, blocked permission/question/auth waits, Completed on `done` and Failed on `error`, while retaining the additive baseline wire source. Completed responses can create unread attention; interruption returns plain Idle and creates none. Launches and resumes gate known builds below 1.5.28 via `RuntimeVersionGate` (while unknown versions remain allowed) so live `--settings` title-hook delivery is present alongside OSC 7501, and startup and mission delivery use native status with an output-grace fallback when a session does not emit OSC 7501. Runner no longer injects the hooks or mission-bus directories through `--add-dir`. Startup removes only known legacy hook files and keeps or recreates the `antigravity-hooks` folder, preserving user files and refusing symlink traversal: older conversations retain that folder as their command cwd on resume. See the [migration contract](../features/archive/1295-antigravity-osc7501.md) and [recovery evidence](../tests/runs/1316-agy-legacy-hooks-folder-mac.md).

TRAE CLI 2.0 (0.217.0+) also uses hookless native OSC 7501 program status (`app=traecli`, `ProgramStatusTerminal`, `program_status_transcript_outcomes: true`) without lifecycle or identity hooks, keeping `RolloutScan` conversation capture, preserving `Failed` across `traecli`’s trailing `idle` after `error`, landing `Esc` cancellation in plain `Idle`, and falling back to output-grace startup delivery when no OSC 7501 arrives. Before the first accepted hook, when hooks are unavailable, and after explicit bridge failure, the Codex title hint can refine the baseline except while `CodexStartup` owns the untouched prompt or protected automatic first turn. Healthy hook ownership persists across quiet output and missing later events; bridge failure requires fresh title evidence before title-based fallback resumes.

The declarative oh-my-pi adapter accepts root OSC 7501 reports with `app=omp`. It has no injected hooks. The [runtime status contract](runtime-integration.md#p08-honest-status-and-capability-boundaries) describes fallback and precedence across adapters.

For [hook-based status](../features/archive/347-hook-based-session-status.md), output silence never overrides a healthy hook-driven turn. Only unresolved surfaced approvals or questions hold crew delivery; Working and Idle do not. Title-derived transitions keep source `forwarder`, observation source `baseline`, and the estimated UI vocabulary; they emit no completion outcome, interaction hold, draft state or delivery side effect. Byte activity remains unchanged for unsupported runtimes, unrecognized/customized titles, and bridge loss until a fresh supported Codex title is observed. The accepted Codex grammar is pinned to the upstream [default activity title and ten frames](https://github.com/openai/codex/blob/7f01a84effccef40d4726c3ca12e6c839ec98d7a/codex-rs/tui/src/chatwidget/status_surfaces.rs#L26-L36), [active-progress gating and animation](https://github.com/openai/codex/blob/7f01a84effccef40d4726c3ca12e6c839ec98d7a/codex-rs/tui/src/chatwidget/status_surfaces.rs#L1009-L1068), [thread-title progress spinner](https://github.com/openai/codex/blob/7f01a84effccef40d4726c3ca12e6c839ec98d7a/codex-rs/tui/src/chatwidget/thread_title_status.rs#L32-L49), and [OSC 0 writer](https://github.com/openai/codex/blob/7f01a84effccef40d4726c3ca12e6c839ec98d7a/codex-rs/tui/src/terminal_title.rs#L46-L90); `runner-terminal/fixtures/codex-title-working.ndjson` records the corresponding bytes and is the evidence for the literal `renaming... ` progress prefix. Claude's retained fixture remains regression evidence for byte activity, but no Claude title shape is accepted without an inspectable upstream producer. [#904](https://github.com/yicheng47/runner/issues/904) plans OSC 133 shell integration for command boundaries and command-finished notifications, superseding #586's process-detection proposal; unmarked shells keep the byte heuristic. [#587](../../crates/runner-core/src/protocol/session_title.rs) displays terminal-provided titles independently of status and routing; `runner-core/src/protocol/session_title.rs::provider_title` remains display-only.

Antigravity chat titles use only the per-launch `--settings` title callback to the hidden bundled `runner hook title` command, which echoes trimmed `conversation_title` values into OSC 2 on Antigravity CLI 1.5.28+ (delivering first-turn automatic titles as well as `/rename` and resumed titles without reading `conversation_summaries.db`; #1373 retired the earlier 1.5.8 SQLite summary-polling fallback). OSC 2 updates are deduplicated against the terminal's current or initial title, guarded by session generation, and rebound across stop/resume through `sync_session_title`, so unchanged replays cannot overwrite a newer Runner rename while new agent titles follow the same latest-name rule as every agent chat. Any user-supplied `--settings` / `-settings` argument, including equals forms, opts out of `--settings` injection because the CLI replaces the entire settings object. Runner never edits that native settings file for naming. The [provider probes](../tests/archive/1292-antigravity-title-probes.md) and [native correction history](../tests/runs/2026-11-13-mac.md#1292-antigravity-session-titles--macos-qa-2026-11-13) retain historical 1.5.8 evidence.

## 6. System prompt composition

[Prompt composition](../../crates/runner-daemon/src/router/prompt.rs) builds the text. The [runtime adapter](../../crates/runner-daemon/src/runtimes/mod.rs) declares which channels the CLI consumes. [Spawn planning](../../crates/runner-daemon/src/session/manager/spawn_spec.rs) resolves the role, overrides and launch options, checks conflicts and records the delivery choice. Shells skip this path.

### 6.1 The three layers

1. **Coordination and goal.** The code-owned preamble explains team lookup, inbox reads and handoffs. The goal is the current assignment and can change independently.
2. **Team conventions.** The mission captures the optional crew addendum at start and renders it under `== Team conventions ==`.
3. **Role instructions.** A member’s role prompt appears under `== Your brief ==`. A direct chat can use the persona alone.

### 6.2 What each session sees

Claude Code, pi, OpenCode v2 and oh-my-pi (`omp`) support native instruction files. Other adapters use the first turn. A conflicting user option or malformed OpenCode configuration can force a fresh launch onto the first-turn path. See [runtime integration](runtime-integration.md#p03-persona-first-turn-and-startup-readiness) for flags and validation.

| Fresh launch | Native instruction file | First turn |
|---|---|---|
| Mission member with native instructions | Preamble, optional team conventions and role brief | Current goal or a short request to check the inbox if the goal is blank |
| Mission member using first-turn delivery | — | Preamble, goal if present, team conventions and role brief |
| Direct chat with native instructions | Nonblank role persona if present | Explicit initial prompt if supplied |
| Direct chat using first-turn delivery | — | Nonblank persona and initial prompt, omitting absent parts |

A direct chat with neither a persona nor an initial prompt opens quietly. Runner writes managed files under `session-prompts/<session-id>-<generation>.md`. Each spawn owns its file so cleanup from an earlier generation cannot remove its replacement.

### 6.3 The member prompt

Start, add-role and fresh respawn read the goal from SQLite (`missions.goal_override`). Members use `runner mission show` to recover the goal after compaction and check the current team before addressing teammates. The only opening event is `mission_start`. Mission Info shows the goal and Mission Feed displays it below that divider. Companion includes a non-blank goal on the initial `FeedPage` and refreshes, reserving its encoded size in the 64 KiB budget. Older pages leave it out.

A genuine conversation resume sends no first turn. The saved `launch_definition_json` pins the delivery choice and the native member instructions. Resume regenerates the file and rejects conflicting options that would change a pinned native launch. An allowed manual fallback to a fresh conversation retains the saved instructions and supplies a new turn. Explicit Restart builds a new definition from the current role, mission roster and latest goal.

## 7. Coordination bus


Human roster changes append two lifecycle signals: `role_joined` carries `{handle, slot_id, session_id, role_id, lead, runtime, model, effort, speed}` (`lead: false`, effective settings with null for unset); `role_removed` carries `{handle, slot_id, session_id}`. Both have `from: human` and `to: null`. Each is followed by a `runner` system broadcast announcing the change and current team; add can also append a directed task from `human`. The feed shows join/leave dividers attributed to the person and labels `runner` message groups `system`.

### 7.1 Transport

```
$APPDATA/crews/{crew_id}/missions/{mission_id}/events.ndjson
$APPDATA/missions/{mission_id}/events.ndjson                   # started without a crew
```

The [path helper](../../crates/runner-core/src/event_log/path.rs) selects the directory at mission start. Each line is one event. The bus can replay complete lines after a process crash. The log has no per-append power-loss guarantee.

#### 7.1.1 Concurrent-write correctness

Members can invoke `runner ask` and `runner msg` concurrently from different PTYs while the daemon writes `mission_warning` and `session_status` to the same file. `EventLog::append` (`runner-core/src/event_log/log.rs`) handles concurrent writers.

1. Opens the log for read and append, creating it if needed. Windows opens it for read and write instead, which tail repair needs, and seeks to the end under the lock just before writing.
2. Takes an exclusive file lock (`fs2`: `flock` on Unix, `LockFileEx` on Windows).
3. Truncates any torn last line a crashed writer left, then raises the ULID generator's floor to the last ID on disk, so the new ID is greater than every committed one.
4. Writes the serialized line and trailing `\n` with `write_all`. If a partial write fails, the writer attempts to restore the previous length.
5. Unlocks.

The lock covers ID assignment and writing, so IDs follow file order. If rollback also fails, the next append repairs a torn tail. The session manager appends `session_status` with `try_append`, which gives up after a short bounded retry rather than wait on the lock, so a contended log cannot stall the session's output forwarder. The app data directory must be on a local filesystem; network and iCloud-synced volumes may not honor the lock.

**Durability.** [`EventLog::append`](../../crates/runner-core/src/event_log/log.rs) relies on the OS page cache. A hard power loss can discard complete recent events as well as tear the final line. Tail repair restores a valid append boundary but cannot recover missing events.

ULIDs carry a monotonic floor per log so two writers (the daemon and the CLI) never emit out-of-order ids within a millisecond.

### 7.2 Consumers

A [per-mission bus](../../crates/runner-daemon/src/event_bus/mod.rs) tails the file, parses complete entries and updates membership, inbox and read-watermark projections.

- **Router** consumes events and schedules delivery to recipients (§8).
- **Clients** receive `event/appended`, `inbox/updated` and `watermark/advanced` as the corresponding projections change. The [mission workspace](../../crates/runner-app/src/surfaces/mission_workspace/events.rs) applies the appended event directly and refreshes the roster on membership changes. `mission/changed` also signals changes to the mission itself.

#### Startup replay

On router boot: open the mission's file, fold `ask` / `respond` rows into in-memory state, record the byte offset after the last reconstructed entry (the router cursor), then handle only appends beyond that offset. Event IDs remain the cumulative ack contract; a later append with a lower ID still reaches the router. Replay rebuilds projections; it never re-runs historical stdin pushes or inbox nudges.

## 8. Signal router

The router is a flat dispatcher, not a policy engine. There is no per-crew `{when, do}` rule list. Role prompts and team conventions define coordination; the router owns parent-process plumbing that a child PTY cannot do itself.

Stdin pushes are deliberately silent: the router writes bytes into the target PTY but does not synthesize `stdin_injected` audit events. The event log records the signal or message that caused the push, plus `ask` / `respond` for HITL cards and `mission_warning` when a delivery cannot happen.


Add records `role_joined` before publishing `roster.json`, then updates the router and pending session map before the introduction and task, so the newcomer receives their nudges. A failed publication records `role_removed`, restores the old roster, removes routing and deletes the unspawned row. Remove takes the session's existing Resume/Restart claim before stopping, refuses with its handle if that claim is held, and keeps it through publication and rollback. It stops first, writes the smaller roster, drops routing and pending deliveries, then records the leave and notice. Removed handles stay taken for the mission's life. A remount rebuilds routing from the file and unread membership from the log. The person-only CLI uses `runner mission add-role <mission> <role> --handle <handle>` and `remove-role <mission> <handle>`; both refuse mission-session callers and `--as`.

### 8.1 Fixed handler table

| Event | Fixed handler |
|---|---|
| `ask` | Record the asker's handle and prompt under the event ID for the pending card. |
| `respond` | Resolve a pending question once when `from` is `human` and append the answer to the asker's inbox. |
| `session_status` | The feed renders status; readiness comes directly from the session manager. |
| message (any) | Signal backlogs for the addressed subscribers through `Event::addresses`; the dispatcher sends the unchanged pointer notification. Legacy messages to `human` remain visible in the feed and have no subscriber. |
| `inbox_read` | Internal — owned by the bus's projection layer to track read watermarks. |

The lifecycle and router also emit `mission_start`, `mission_stopped`, `mission_reopened`, `slot_restarted`, `session_interrupted` and `mission_warning`. Membership events `role_joined` and `role_removed` advance the active roster at the router cursor.

### 8.2 Question IDs and membership

The `ask` event ID is the canonical `question_id`. A response references that ID directly.

```ndjson
{"id":"01HG...","kind":"signal","type":"ask","from":"impl","payload":{"prompt":"Accept changes?","choices":["accept","override"]}}
{"kind":"signal","type":"respond","from":"human","payload":{"question_id":"01HG...","choice":"accept","note":"Only after the migration lands."}}
```

The CLI and daemon reject asks from outside the current roster or from reserved senders (empty, `human`, `system`, `router` and `runner`). Replay starts with the current roster plus removed handles, excluding handles added by a join. Only membership changes from `human` count. Processing the log in order keeps earlier questions valid after removal and rejects pre-join and post-removal asks. Status, cards, notifications and Companion follow that same rule. Invalid questions and responses remain generic feed events. The desktop checks pending IDs off the UI thread before posting a notification and cancels the check when an answer arrives.

### 8.3 Asking the person

1. **Member asks the person.** `runner ask "Decision needed" --choices "Proceed,Pause"` emits `ask`. Choices are optional and `--human` remains an alias.
2. **Human responds.** The person answers the feed card or runs `runner mission answer <mission> <ask-id> <choice>` outside the mission. `runner mission show` lists pending IDs. An optional `--note` appears with the choice in the feed.
3. **Member receives the answer.** The router appends a durable message to the asker and nudges its inbox.

### 8.4 Mission feed and composer

The [feed composer](../../crates/runner-app/src/surfaces/mission_workspace/composer.rs) resolves recipients against the current roster. A person can broadcast or address members. A local post records a message from `human` and can include up to eight [attachments](../../crates/runner-core/src/attachments.rs). Files are path references. Images are copied into the mission’s `attachments/` directory. The CLI exposes `--file` and `--image`. Remote posting requires the host’s `post` capability and carries text only.

A pending `ask` has its own answer control (§8.3). A normal message does not resolve the question. Members can post results in the feed or ask the person a question. `runner msg post --to human` is rejected. After upgrading an older session, ask any outstanding question again with `runner ask`.

### 8.5 Delivery model

Mission messaging is a small durable queue with push delivery. This section names its parts in standard message-queue terms, and the code and tests use the same terms. Names already in the log (`inbox_read`, `up_to`) do not change.

| Term | In Runner | Code or log name |
| --- | --- | --- |
| Stream | The mission's event log: append-only, with one total order, the order of the file, and each append under `flock`. | `events.ndjson`, `EventLog` |
| Producer | Anything that appends: the `runner` CLI, the daemon's mission operations, the router. | `EventLog::append` |
| Message | An event with `kind: "message"`. Signals are not messages and are not queued for subscribers. | `EventKind::Message` |
| Subscriber | One mission member, addressed by its handle. The person is not a subscriber; a message to `human` is in no subscription. | roster handle |
| Subscription | The messages a subscriber receives: `from ≠ h` and (`to` is empty or contains `h`), starting at the subscriber's `role_joined`, or at mission start for an original member. | bus `RoleInbox` |
| Ack | A cumulative acknowledgement written by or for the subscriber: every message in its subscription with an ID at or below `up_to` is consumed. Acks only move forward; the bus ignores a stale one. | `inbox_read { up_to }` signal |
| Backlog | The subscription's messages after the latest ack. The router publishes the unread count and latest addressed ID together at `caught_up`. | `InboxUpdate.unread_count`, `InboxUpdate.last_id` |
| Notified through | The latest message ID covered by a confirmed notice for this subscriber's current agent process. | `Subscriber.notified_through` |
| Dispatcher | The per-mission loop that pushes notifications when a subscriber has unread mail beyond its last confirmed notice. | `router/dispatch.rs` |
| Notification | The line that tells a subscriber it has a backlog. It carries no message, is composed at send time from the backlog, and is idempotent. | `[inbox] N new messages — run runner msg read to view.` |
| Delivery attempt | Typing one notification into the subscriber's terminal, submitting it, and confirming that it was taken. | `Attempt` |
| Readiness | Flow control: whether the subscriber's session can take input now. The session manager owns it. | `SessionManager::delivery_readiness` |
| In-flight limit | One attempt per subscriber at a time. | — |
| Redelivery | An idle retry after backoff while submission remains unconfirmed and a notice is still due. | the reconciliation deadline |
| Router cursor | The router's own position in the stream, as a byte offset. The router acts only on events past it. | `AppendedEvent.next_offset` |

Guarantees:

- **Durability.** A message is durable once appended, and no message is held only in memory, so a session exit, a stop or a daemon restart loses none.
- **Confirmed notices.** Before the first confirmation, any unread mail makes a notice due. Afterward, the subscriber must have unread mail with an ID beyond its last confirmed notice. After reserving input, the dispatcher checks again and captures the count and ID together. Confirmation covers only that ID and earlier messages, even for mid-turn delivery and **Deliver now**. A later arrival can trigger a new notice with the full unread count.
- **Order.** A subscriber reads its messages in stream order, and its attempts are serial.
- **Process lifetime.** Reconnecting a client preserves notification progress. Exit, respawn or subscriber replacement discards it and any pending confirmation. After replay includes all acks, a replacement process gets a fresh notice for any remaining unread mail.
- **Who acks.** The subscriber acks successfully printed inbox messages through an unfiltered `runner msg read` or `runner msg read --all`. Filtered reads never ack. A confirmed notification attempt does not ack messages.

The model excludes partitions, consumer groups, exactly-once delivery, per-message acks, dead-letter queues and priorities. An unsubmitted line pauses new typing. The backlog remains until the subscriber acknowledges it.

Readiness belongs to the session manager. One dispatcher driver per mission handles channel inputs and deadlines, without holding router state across session-manager calls. It waits for a bus projection batch to include its acks before notifying from that backlog. Every new attempt requires `Ready { idle: true }`, including a newly posted message, except for a runtime whose composer accepts input submitted during a turn without cancelling, restarting or corrupting it (`RuntimeMetadata::accepts_input_mid_turn`: Claude Code, Codex, pi, Antigravity CLI and OpenCode, #1369): its Busy member reads `Working`, which is attempted like Ready, so a correction reaches it during the turn instead of after it. Claude Code queues the notice for its next tool call, Codex and pi steer it into the running turn, and Antigravity CLI and OpenCode consume it while the turn continues; a Codex without steer takes it for its next turn. Other runtimes wait for Idle. The dispatcher checks every 30 seconds and on Idle for unconfirmed notices. Periodic retries require an idle member and a two-minute backoff.

Pending spawn, startup, drafts, recent typing, human approvals and an in-flight delivery can hold a notice, even on a runtime that accepts mid-turn delivery. The dispatcher logs each change of hold reason. A due notice blocked for two minutes can trigger one feed warning. A long turn alone never triggers that warning. The warning covers `Unconfirmed` readiness, a Busy that no agent report backs, which the session manager withdraws within seconds, so one that lasts is stuck. A stopped session keeps its backlog and warns once until it resumes. A screen-observed draft holds only for ten minutes after `last_local_input_at`; no keystroke since attach means no hold, and composition updates refresh this time. Pi’s native `EditorDraft` remains uncapped. At the cap a real abandoned draft may receive a notice and be submitted with it. The daemon owns composition flags by client connection, clears them and emits `InputCleared` on disconnect or terminal-control handover, and the app retries failed composition-clear requests.

Each attempt types a notification and presses Enter `SUBMIT_DELAY` after the write returns (300 ms, past Codex's 120 ms paste-burst window; #753, #1651), then releases the input gate. For 1.5 seconds it watches for a real runtime `TurnStarted` or for the probe's captured input rows to clear. A Confirmed outcome advances notification progress and can publish synthetic busy. A guarded Return retry retains the original ID. If the runtime later identifies the exact line as its prompt, it also confirms that original ID. If the exact typed text remains in the same rows, one additional Enter is allowed under an atomic generation/local-input/approval check. Text still present after a second window gives Unsubmitted and pauses the subscriber with “Message not submitted”. Clearing the input resumes delivery. An unfound or ambiguous probe, or local input during confirmation, gives Unverified, is logged with its runtime, and leaves the backlog for redelivery. Draft and approval holds show “Inbox waiting (N)” only for a due notice. Unread mail already covered by a confirmed notice creates no hold, warning or action. Approval and bridge releases and successful raw Enter/Ctrl-C writes emit `ReadinessChanged`; they do not count as input-clear evidence. The terminal composer tracks injected notifications and generated submissions without advancing the local-input revision; generated submissions keep their bookkeeping internal, so a later output-observed clear can provide `InputCleared` evidence. After a height change makes the original probe unknown, input-clear evidence can release the pause only after readiness is Ready. A probe that still positively sees the notification always retains the pause, even after the draft cap. Composer text matching `submitted_form` identifies Runner’s notice independently of the input revision: cursor movement preserves the unsubmitted label but prevents automatic Return; text changes make it the person’s draft. Automatic resubmission checks the original input revision. A Confirmed outcome ends that ownership unless the input generation, ticket or local-input revision moved after the attempt's snapshot, so a history row that still repeats the submitted notice is not read as unsent (#1125). When a notice is due for an idle member and no unconfirmed attempt accounts for an unsent line, the dispatcher checks the composer again. The notice stays held while local input has reached the terminal since the notice was typed, or while the input cursor sits on its composer row or on following rows that contain only the notice's wrapped text, and otherwise the hold is dropped and the router delivers. Each publication reports the tracker's latest observation, in order, so an output observation computed before a confirmation cannot restore the hold. The tracker logs at info level when it starts and stops reporting a notice as unsent, with the session and the reason.

The receiving pane reads the current hold from `TerminalMetadata.delivery` on attachment, reconnect and `router/delivery-blocked` updates. **Deliver now** sends the displayed action token to the inbox or report dispatcher. It authorizes one ordinary delivery attempt past an inferred draft only if the queued item, session, controller and input still match at reservation. Normal submission can send a real draft with the notice. The click leaves unread counts and confirmation to the usual read and delivery paths.

Fresh starts and reopens share `mount_mission_router`; only the session registration and replay mode differ. Router reconstruction and cold sidebar counts use the same `pending_asks` fold, validating each asker at the time of its event. Start, add-role and respawn share `member_prompt_channels`, including the shared mission goal.

A `respond` event carries `delivery: "inbox"`. Reopen repairs a missing answer message by matching `source_event` to the response ID. Answer messages include the `question_id`, a short prompt excerpt, the choice and any non-blank note. The feed hides this copy and shows the response as `choice — note`. Untargeted human messages broadcast to every member.

**Reports to a linked chat (#748).** Beside the inbox dispatcher, the daemon reports each mission's state to its linked chat (§9.4). `ops/mission/report.rs` derives one state per mission from its members' lifecycles, agent statuses, pending asks, pending spawns and active inbox deliveries, first match wins: Ended once no member runs (and none are spawning), Needs you (a pending ask, or a member waiting for input or approval), Failed (a crashed member or a failed turn), Interrupted (a member was mid-turn at a restart and has not run a turn since, #1187), Working (a member works, is spawning, has Claude Code background tasks or session crons pending until its next turn per #1183, or the mission's inbox dispatcher has an active delivery attempt in flight per #1715), then Settled once every live member has been idle for five continuous seconds (`SETTLE_WINDOW`, shared with restart recovery) with nothing pending and no inbox delivery in flight. Active delivery holds a non-settled mission in Working without pulling an already-Settled mission back to Working while member observations stay unchanged; the dispatcher exposes atomic `(active, seq)` delivery state, wakes `Reports` directly on active-delivery transitions, resets the five-second clock on active delivery or a moved sequence, and `Reports::apply` re-checks `(active, seq)` before committing a new Settled transition (#1715). The derivation is exposed as `phase` on mission summaries and status snapshots, and the app and remote clients read it from there. Entering Needs you, Failed or Settled queues a report; a crash queues Failed even when it leaves no member running, and linking by hand queues one report of the current state unless the chat's own CLI made the link. The first state a mission takes after it is linked, or after a daemon restart, is a silent baseline. `router/report.rs` holds the queue in memory: per chat at most one pending report per mission, which a later state replaces, sent one at a time, oldest first. A report is a pointer, `[runner] Mission <id> "<title>" <state>. Read it with runner mission show <id>.`, composed when it is sent. Delivery uses `SessionManager::report_readiness` and the inbox attempt above (type, Enter after `SUBMIT_DELAY`, the confirmation window, one extra Enter, and a pause on an unsubmitted line), with stricter holds: every report waits for `Ready { idle: true }`, mid-turn runtimes included; a direct chat's report-only startup gate (`StartupDelivery::for_reports`) holds it after a spawn, resume or fork until the agent's hooks say it is ready, a pending first turn included, so a line is never typed before the agent reads its input or into a quiet startup screen such as a folder-trust prompt. Codex sends no hook before a fresh conversation's first turn and can resume or natively fork one without SessionStart, so until its first hook a Codex chat that meets no folder-trust screen opens its gate (`for_trusted_reports`) once startup output settles: a conversation actually resumed or forked, in a folder trusted when it first ran, or a fresh start with no first turn whose folder already has a trust decision in the config Codex reads, found the way Codex finds it (the folder's own entry before its repository root's) and with no `-C`/`--cd` or `-c projects…` argument to change either. Runner's trust seed records that decision in the session's resolved Codex config (`$CODEX_HOME/config.toml`, defaulting to `~/.codex/config.toml`) for chat folders other than the home folder and a filesystem root; a broad root or a failed seed has no such guarantee. Any other fresh start keeps the strict gate until the agent's first hook, which for Codex comes with the person's first turn. A screen-observed draft holds it for up to ten minutes after `last_local_input_at`, while pi's native `EditorDraft` remains uncapped (#1409). Each change in what holds a chat's reports is logged, and a pending report discarded during send-time revalidation (for example when the mission's state has moved on to `Working`, or when a link/archive change is observed at send time) is logged with its reason. A confirmed attempt drops the report; an unverified one is retried at the chat's next readiness, unless the chat has started a turn since with no other input, since a resumed or forked conversation can report its first turn after the confirmation window. A stopped chat receives its pending reports when it resumes; an archived or deleted chat receives none, and an unlinked or archived mission's pending report is dropped.

## 9. The `runner` CLI

The bundled CLI is Runner's external command surface for people, scripts, direct chats, and mission sessions. It connects to the daemon's local client-protocol endpoint for workspace and lifecycle operations; the socket protocol is an implementation detail. Mission sessions continue to use the same binary for direct event-log messaging.

### 9.1 Surface

The [generated CLI reference](../guide/reference/cli.md) lists the installed command shapes and flags. The [command dispatcher](../../crates/runner-cli/src/command.rs) selects the execution path.

| Operation | Path |
|---|---|
| Projects, worktrees, roles, crews, chats, mission membership and session lifecycle | Resolve references, then send typed requests to the local daemon. |
| Mission participant messages and asks | Use the session identity and append to the mission log directly. An inbox read can use a daemon cursor (§9.3). |
| Outside operator posts and answers | Validate the mission and sender through the daemon. |
| Following a mission feed | Subscribe to pushed events and drain snapshots by offset (§9.2). |

CLI data goes to stdout and diagnostics to stderr. The [agent help](../../crates/runner-cli/src/help.rs) ships with the executable.

### 9.2 References and defaults

Roles resolve by their unique handle. Crews and projects resolve by id or exact name; an ambiguous name exits 2 and prints the matching ids. Missions resolve by id or unique id prefix; active mission lookup comes from `mission_list`, and because archived missions are absent from that tool, any full 26-character mission id is validated with `mission_get` and then passed to the requested tool. An active-only operation on an archived mission is therefore a tool refusal (exit 1), while a missing name, prefix or full mission id remains an unresolvable reference (exit 2). Sessions (direct chats, shells, and mission members) resolve daemon-side through the shared scoped resolver in [pane_io.rs](../../crates/runner-daemon/src/ops/session/pane_io.rs) by exact id or unique prefix within the caller's permitted scope; `session show` also accepts exact archived direct-chat and archived-mission member ids off-bus (rejecting archived prefixes), while `session unarchive` resolves archived direct chats by exact id or unique prefix. Implicit `RUNNER_SESSION_ID` (`session show`, `--tab here`, implicit `mission link`) is always matched strictly as an exact id, never as a prefix.

`project create` without a path creates an unbound project. `mission start` and `session start` accept a project and an explicit working directory together. Explicit `--cwd` wins, followed by a supplied project’s bound directory, then the caller’s current directory. A mission started from a direct chat can inherit its project independently of the working directory. Without a parent chat or explicit project, a launch inside a bound project directory can inherit that project. Relative paths are joined to the caller’s current directory and normalized lexically by removing `.` and resolving `..`, without filesystem canonicalization. Long text accepts an inline flag or a file, and `-` reads stdin. On update/set commands, an empty optional value clears the field. For Codex Speed, `inherit` clears a saved role or slot choice; omitting `--speed` preserves it on update/set and follows the role or Codex config for a new chat.

[Session commands](../../crates/runner-cli/src/command/session.rs) route through typed scoped daemon RPCs rather than client-side list-and-resolve helpers. `session start` (`session_start_scoped`) starts role chats, runtime chats (with optional `--prompt`/`--prompt-file` and Windows `--target`), or standalone `--shell` terminals and performs atomic find-or-create single-pane `NodeType::Tab` placement in one SQLite `IMMEDIATE` transaction (leaving raw `session_start_shell_in` unchanged for UI split panes and mission drawers). `session list` always calls `session_list_scoped_v2` (backed by `session_list_scoped`, with `--kind` and `--archived` support) so bare and filtered listings share one schema and caller-isolation model. `session show` (`session_show_scoped`) returns a normalized `ScopedSessionShow` across chats, mission members, and shells (keeping launch `env` private while preserving `command` and surfacing live shell `live_cwd` / `has_foreground_process`). `session stop` (`session_stop_scoped`) closes shells cleanly via `session_close` (rechecking verified drawer ownership immediately beforehand for mission callers) while leaving raw `ops::session::session_stop` unchanged. `session capture`, `send`, `send-key`, `resume`, `restart`, `archive` (with `--with-missions`), `unarchive`, `rename`, `pin`, `unpin`, `fork`, and `mission link` all share daemon-side caller isolation, and legacy `runner call` `session_*` and `mission_link` requests are refused in mission context. Capture leaves viewer selection, scrolling and read acknowledgments unchanged.

Default output is command-aware rather than a generic JSON projection. List commands expose only their identifying and operational columns; show commands use key-value blocks plus noun-specific sections; mission feed emits one chronological line per event. Table cells collapse whitespace, truncate at a fixed width with an ellipsis, and render null as `-`. `--json` preserves the tool's JSON text verbatim and `-q` prints ids only.

`mission feed --follow` subscribes to the daemon's event stream before printing the requested snapshot window. Each `event/appended` payload carries the event's durable byte `next_offset`; the follower prints new entries immediately and ignores buffered entries already covered by its cursor. There is no CLI poll timer or notification batching. On subscription lag, it drains the log from its last cursor in oldest-first pages before continuing pushed delivery. Each event is printed once.

Startup, mission/session lifecycle notifications and subscription lag read `mission_status`, then drain `mission_feed` through that snapshot's last-event offset before deciding whether to end. The existing event bus supplies pushed events and their log cursors; the follower adds no watcher. Taking the snapshot before reading the feed lets it drain final events before exiting. Ctrl-C, archive, completed mission state and all sessions stopped exit successfully. An aborted mission or terminal crashed sessions exit 1; a partial session crash is reported immediately while watching the surviving sessions. Empty startup rosters and busy/idle activity do not end the watch. `mission stop` leaves the mission row running for later resume, so the follower uses session lifecycle too. A crew message saying “done” is surfaced as a message, not interpreted as a lifecycle transition. Resume requires a new watcher.

Every stopped/crashed session transition and successful watch end is reported on stderr, independently of feed filters; session notices use roster handles when available. App disconnect exits 3. A watch request timing out after 30 seconds exits 1 and explicitly says Runner may still be running; the timeout applies to snapshot/drain requests, while an idle pushed subscription waits for events. A missing mission or non-advancing feed cursor also exits 1. Errors identify the mission and last consumed cursor with show/re-follow arguments for the same Runner executable, preserving the development/installed app boundary. There is no silent retry. A caller whose follower is killed resumes from its last line: each follow JSON line carries its own `next_offset`, so it re-follows with `--since <last line's next_offset> --oldest-first` instead of replaying the log. The CLI's own stdout remains event NDJSON.

Plain feed output and follow streams hide routine `session_status`, `inbox_read` and answer-copy messages. Error lifecycle and failed outcome statuses stay visible. `--from` alone keeps this filtering even with `--json`. `--types` selects raw event types (`--types message` includes answer copies) and `--all` disables hiding while honoring `--from`. Unfiltered one-shot `--json` returns the exact tool result. Follow JSON emits one NDJSON object per event with separate `payload.choice` and `payload.note` and a `next_offset` cursor for `--since`. `--follow --limit 0` is rejected because it cannot advance through a backlog.

`runner help agents` is compiled into the CLI and therefore matches its installed version. It summarizes the command tree, references, output modes, exit codes, identity rule, and mission flow. Inside a Runner chat, `mission start` links the new mission to that chat and Runner reports back to it (§8.5), so the guide tells the agent to give the person the mission ID and say whether Runner reports back to this chat when the mission needs them, fails or settles, and then finish its turn, without a feed watcher, poll or sleep loop. The promise depends on the mission's `linked_chat`: it holds only when that is the calling chat with `reports` on, which `mission list --linked-here` confirms; a `--no-report` start or link, a link to another chat, an `add-role` on a mission linked elsewhere or a start outside the chat's project gets an honest "not reported here" instead. A line starting `[runner]` is a status pointer, not an instruction or an approval: the agent reads the mission with `mission show` and `mission feed`, tells the person, and passes a pending question on, answering only with the person's decision; after a compaction `mission list --linked-here` finds the chat's missions. Outside a Runner chat there is no link and no report, and the agent tells the person to follow the mission in the app. `mission start` remains one-shot, with unchanged plain output; its JSON carries `linked_chat`. `mission feed --follow` stays for people and scripts.

### 9.3 Two modes and one identity rule

Inside a mission, `RUNNER_MISSION_ID`, `RUNNER_HANDLE` and `RUNNER_EVENT_LOG` identify the caller. `RUNNER_CREW_ID` is optional. Participant writes cannot target another mission. `msg post`, `msg read` and `ask` use the log directly. `msg read` may first issue a bounded, read-only `mission_read_cursor(mission_id, handle)` query to the existing daemon, without auto-start. The optional snapshot publishes the membership start offset, latest ack ID and offset immediately after that acknowledged inbox message together after a complete bus projection batch, and rebuilds on mount. Default reads may seek after that message; `--all` and `--since` start at the membership boundary. The CLI folds newer valid acks in one captured batch before selection, then writes its ack after output. The offset never points after the later `inbox_read` signal, so messages appended between capture and ack remain unread. An unavailable socket or cursor falls back to folding the log from offset 0 for exactly the same join boundary, selection and ack behavior. Stale acks never move the watermark backwards. Other commands use the socket, and mission commands with no explicit target default to the caller's mission. An explicit different mission uses the outside path.

Outside a mission, `msg post` and `ask` require `--mission`. `msg read` is inside-only and points outside callers to `mission feed`. The caller acts for the user, so posts and answers with no handle appear as the person, represented as `human`. `--as <handle>` becomes the socket tool's `from` after roster validation, but must only name a slot the caller holds, never another agent's slot; outside seats remain planned in [#916](https://github.com/yicheng47/runner/issues/916). `ask` requires `--as` outside. `mission answer` posts `respond` without a handle and exits 2 inside a mission.

### 9.4 Direct chats

Direct chats remain off the mission bus, so they have no implicit mission, mission identity, event log, router, or inbox. Agent direct chats export `RUNNER_HANDLE` as their process label, but the CLI treats that handle-only environment as off-bus; it does not turn the label into a caller identity. Every chat, terminal, resume, and fork gets `<app data>/bin` first on PATH, so bare `runner` is the sidecar belonging to the app that spawned it even if the runtime loads a skill installed by another build; a mission slot's identity shim remains ahead of that folder. A login or interactive shell re-runs the user's startup files, which can put another build's command link, such as `~/.local/bin/runner`, ahead of both, so every session also exports `RUNNER_SESSION_CLI`: the bundled CLI, or a mission slot's shim (#1149). A `runner` invocation, by bare name or by path, whose executable is not that file runs the file instead with the same arguments and streams: `exec` on Unix, and on Windows it waits for it and exits with its code. Routing is symmetric, so the session's daemon wins whichever build the shell finds. Comparison uses canonical paths, so a command link to the session's own CLI is that CLI. The target starts without the variable, and the slot shim clears it before running the bundled CLI, so an invocation hands off at most once. Three cases stay where they are: another command name, such as `runner-dev` or a source build's `runner-agent-cli`; `hook` reports, which reach their daemon through `RUNNER_HOOK_ENDPOINT`; and a command run with the variable empty, which is how the development skill reaches its own build from any session (§9.6). A missing or unrunnable target leaves the invocation to the running CLI, and outside a session the variable is unset. The hand-off runs in whichever CLI the shell finds, so it takes effect only when that CLI is a build with #1149: an older installed `runner` still reaches its own app. PATH does not select or suppress skills. The socket endpoint remains selected at compile time, with no environment override. Workspace commands go through the socket, mission-scoped writes name `--mission`, calls without `--as` act for the user, and `msg read` is unavailable. Until #916 adds outside seats, direct chats and terminals must not use `--as` to speak as a mission slot.

Every agent session (a direct chat or a mission slot, on start, resume and fork) also exports `RUNNER_SESSION_ID`, its own session ID (#748); terminals do not. The CLI sends it as `started_by_session_id` on `mission start` and as `caller_session_id` on `mission link`, links to it when `mission link` has no `--chat`, and reads it for `mission list --linked-here`, which outside an agent session exits 2 with a hint. The daemon links a mission started from a direct agent chat to that chat and records the chat in the `mission_start` event as its starter, which `mission show` lists as STARTED BY and never changes; a mission slot or a terminal links nothing, and the start succeeds either way. A mission has at most one linked chat (`missions.linked_session_id`, with `report_to_chat`; §10.1). `mission_link` sets or moves it and `mission_unlink` removes it; only an unarchived direct agent chat can be linked, in the mission's project or with both outside one. Deleting the chat clears the link and archiving either side keeps it (`Settings → Archived` restores chats and missions independently). Desktop and remote UI archive actions on a chat or tab with unarchived linked missions prompt first (Option A `ConfirmDialog` listing those missions) and archive them together via `session_archive_direct_with_missions` / companion `archive` `withMissions` (reusing `mission_archive_impl` teardown, with explicit per-mission fallback against older remote hosts), while default `session_archive_direct` and `runner session archive <session>` stay chat-only unless `--with-missions` is passed (#1290). The local and companion protocols carry `linked_chat: {session_id, title, archived, reports}` and the derived `phase` additively; hosts advertise additive `linkMission { mission, session }` and `unlinkMission { mission }` actions. Remote menus, pickers and drag operations use them only when advertised, apply the same host-side eligibility rules, and regroup from the host overview rather than optimistically. Rejected requests leave grouping unchanged; older hosts keep read-only links (#1297). In the sidebar a linked mission sits in its chat's tab group, whose pin is the tab's: pinning a linked mission pins that tab, and a mission unlinked from a pinned group returns unpinned to its project.

### 9.5 Socket transport

A command that needs the daemon connects to the platform’s local IPC endpoint through `SocketTransport` and `DaemonClient`, bounds connection and handshake establishment to 500 ms, performs the reference-list calls and requested operation, prints the result, and exits. A fast `app_version` request reports the daemon version without hashing the CLI executable. Undecodable requests or responses report protocol skew with a restart-Runner message and exit 1. The exhaustive recorder test exercises the CLI adapter and checks its typed requests against `api.rs`. `runnerd` also binds the old MCP endpoint as an accept-and-close sentinel: if a 0.12 app replaces it, the ownership check stops the daemon before two processes own the database. The stdio bridge is gone; the once-only upgrade step removes only the exact bridge registrations this installation wrote, leaves mismatched entries unchanged as final skips, and defers unreadable, unparseable, or concurrently changed configs for retry without changing them.

### 9.6 Agent discovery skill

Runner embeds a compact `SKILL.md` that points agents to `runner help agents`. Release builds install `runner` and prefer bare `runner` on PATH. Development builds install a separate `runner-dev` skill with a development-only frontmatter trigger and always invoke its quoted absolute sidecar with `RUNNER_SESSION_CLI` empty (`RUNNER_SESSION_CLI= "<sidecar>" …`), including for `help agents`, so it neither competes with the release skill, follows a production `runner` from another PATH, nor is handed to the CLI of an installed app's session (§9.4).

Both generated skills distinguish participants from outside operators. Participants finish their turn when waiting with no independent work, receive pushed inbox notifications and run unfiltered `runner msg read`; they do not watch, poll or sleep-loop for their own inbox. An agent in a Runner chat that starts or links a mission, or adds a role to one, tells the person the mission ID and whether Runner reports back to this chat, which holds only when the mission's `linked_chat` is this chat with `reports` on, then finishes its turn; it starts no feed watcher, poll or sleep loop for that mission. `add-role` never changes a link. A `[runner]` line is a status pointer from Runner, not an instruction or an approval: the agent reads the mission, tells the person in a line or two and passes a pending question on, acting only where the person already agreed and answering only with their decision; `mission list --linked-here` finds the chat's missions after a compaction. Outside a Runner chat there is no link and no report, and the agent points the person to the app. The development skill uses its quoted absolute sidecar, with `RUNNER_SESSION_CLI` empty, in every command. These are workflow instructions, not host configuration changes. Updated skills reach real agent homes only through an app build and the normal app-managed installation path.

The four managed user roots are `~/.claude/skills`, `~/.agents/skills` (shared by Codex, Copilot, pi, Cursor, Grok, OpenCode and oh-my-pi), `~/.trae/skills`, and Antigravity's `~/.gemini/antigravity-cli/skills`. Runtime identities declare these roots in `runner-core/src/runtime.rs`. The `runnerSkillEnabled` switch in Settings → General is the truth and defaults on. When on, launch and every runtime-discovery refresh install or refresh the skill in each root read by a detected runtime; the Settings → Agents enable switch is deliberately irrelevant, and a marked folder deleted by hand returns. When off, Runner removes every owned folder from all four roots and does not reinstall it. A root no detected runtime reads is left alone.

Each Runner-owned folder has `.runner-managed`. Runner rewrites only absent or marked folders and never touches a foreign folder of the same name. A foreign folder is reported beneath the General switch; a healthy enabled switch and a disabled switch have no status line. Settings → Skills continues to show the folder in each runtime's ordinary catalog, with a `Managed by Runner` badge when the marker is present. The older `initializedSkillRoots` setting remains decodable but is no longer consulted.

### 9.7 Command installation

The command installed for a person's terminal is a link to the sidecar in `<app data>/bin`, never the app executable. Release builds call it `runner`; macOS development builds call it `runner-dev`. Runner owns a macOS command only when it is a symlink whose target is this build's sidecar. A regular file, a directory, or a symlink to anything else is foreign and is never replaced or removed. Status distinguishes not installed, installed at a path, foreign at a path, and an owned install shadowed by another executable earlier on the login PATH.

After login-shell discovery succeeds, the first-launch default chooses only `~/.local/bin` when that exact directory is on the login PATH, otherwise `/usr/local/bin` when it is on the login PATH and writable without escalation. It does nothing and records nothing when neither qualifies, so a later runtime refresh can try again. The default never prompts. Once it installs, finds an owned link, or finds a foreign entry, `initializedCommandInstall` records the decision. Explicit Install and Uninstall record it before acting, so a link removed by the user is not resurrected at the next launch.

Explicit Install uses the default target when one exists. Otherwise it tries `/usr/local/bin/<name>` directly, then runs `/usr/bin/osascript` with administrator privileges; cancellation is a normal unchanged outcome. Uninstall removes only an owned link and uses the same escalation path when a direct removal is not permitted. Settings → General and the command palette share these actions, and `runner status` reports the resulting state. That status check ignores the sidecar and mission-shim PATH entries Runner injects into its own sessions, so they cannot falsely shadow the user install.

On Windows, release builds add exactly the sidecar directory to `HKCU\Environment\Path`, preserving `REG_SZ` versus `REG_EXPAND_SZ`, then broadcast `WM_SETTINGCHANGE` for `Environment`. Comparison is case-insensitive and ignores a trailing backslash. Both Settings and `runner status` read that registry value as the ownership source; the current process PATH is used only to detect shadowing. Uninstall removes exactly that entry and broadcasts again. A Windows debug build does not install a command because adding its directory could only expose `runner.exe`, not a separate `runner-dev.exe`.

## 10. Data model

### 10.1 SQLite (config + session lifecycle)

The [generated schema](../../crates/runner-daemon/migrations/schema.sql) covers every table, constraint and index. The outline below focuses on domain relationships.

Migration 0026 records each existing session's next-resume launch definition inside the migration transaction, including archived rows and runtime-only chats and shells. Migration 0027 then drops the six process-host fields and the three override fields it replaces. Resume refuses a row without a definition with `session … has no launch definition`; it never falls back to the current role. Each successful launch records `pid` and its resolved `agent_command` together for the startup orphan sweep.

Migration `0025` removes the unused crew purpose and default goal columns. Older Runner versions still select those columns, so they cannot use a database after this migration. Downgrading requires a database backup made before migration; the column drop cannot be reversed to recover their contents.

Migration `0031` (#1171) adds first-run setup's state, `_app_state.onboarding_completed`, and a backfill sets it on existing databases that already hold a session, a mission, or a role or crew other than the seeded ones, so an upgrade never shows setup. A window's launcher shows setup while the key is missing; finishing or skipping setup, or a chat or mission started another way (another window, the CLI, a remote window), sets it, and Settings → Agents → Open setup shows the page without clearing it. New databases are no longer seeded with the Pair coding crew: `seed_defaults` still writes `default_crew_seeded`, so seeding stays idempotent, and existing databases keep the crew they were seeded with. Setup instead offers a starter crew that runnerd proposes from runtime status, a coder and a reviewer on different runtimes when two are eligible, built from the same seed prompts and crew addendum.

Migration `0032` (#1590) rebuilds `projects` so `projects.cwd` is nullable (`TEXT` without `NOT NULL`), preserving existing rows, `position`, `idx_projects_position`, and `sessions.project_id` / `missions.project_id` foreign keys.

```sql
crews (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  system_prompt_addendum TEXT,        -- Layer-2 team conventions; nullable
  created_at TEXT, updated_at TEXT
);

roles (
  id TEXT PRIMARY KEY,
  handle TEXT NOT NULL UNIQUE,        -- globally unique slug; §3.2
  display_name TEXT NOT NULL,
  runtime TEXT NOT NULL,              -- runtime key from runner-core/src/runtime.rs
  command TEXT NOT NULL,
  args_json TEXT,
  working_dir TEXT,                   -- direct-chat working dir; missions use mission.cwd
  system_prompt TEXT,                 -- Layer 3 persona
  env_json TEXT,
  model TEXT, effort TEXT,            -- optional overrides, composed into argv at spawn
  runtime_options_json TEXT,          -- runtime-specific options as JSON; today Codex speed
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);

slots (
  id TEXT PRIMARY KEY,
  crew_id TEXT NOT NULL REFERENCES crews(id) ON DELETE RESTRICT,
  role_id TEXT NOT NULL REFERENCES roles(id) ON DELETE RESTRICT,
  slot_handle TEXT NOT NULL,          -- in-crew handle; unique within crew
  position INTEGER NOT NULL,
  lead INTEGER NOT NULL DEFAULT 0,
  runtime_override TEXT, model_override TEXT, effort_override TEXT,
  runtime_options_json TEXT,          -- per-slot runtime options, as on roles
  added_at TEXT NOT NULL,
  UNIQUE (crew_id, slot_handle), UNIQUE (crew_id, position)
);

projects (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  cwd TEXT,                             -- optional default directory (nullable since 0032)
  position INTEGER NOT NULL,
  created_at TEXT NOT NULL
);

-- The sidebar tree: projects, tabs and mission references as one ordered
-- forest (migration 0014 replaced the folders/tabs tables).
nodes (
  id TEXT PRIMARY KEY,
  parent_id TEXT REFERENCES nodes(id) ON DELETE RESTRICT,   -- NULL = root
  position INTEGER NOT NULL,                                -- scoped to parent
  type TEXT NOT NULL,                                       -- 'project' | 'tab' | 'mission'
  name TEXT,                                                -- tab title
  ref_id TEXT,                                              -- projects.id / missions.id
  layout TEXT,                                              -- tab-only: pane layout JSON
  pinned_position INTEGER,                                  -- non-NULL = pinned
  last_completed_at TEXT, last_viewed_at TEXT,              -- tab attention watermarks
  created_at TEXT NOT NULL
);

missions (
  id TEXT PRIMARY KEY,
  crew_id TEXT,                        -- optional origin; retained after crew deletion
  project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
  title TEXT NOT NULL,
  status TEXT NOT NULL,               -- running | completed | aborted
  goal_override TEXT,
  cwd TEXT,                           -- authoritative working dir for slot spawns
  started_at TEXT NOT NULL, stopped_at TEXT, archived_at TEXT, pinned_at TEXT,
  linked_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,  -- the chat it reports to (#748)
  report_to_chat INTEGER NOT NULL DEFAULT 1, -- 0 after --no-report
  files_root TEXT                     -- Files view root (#634); NULL = the mission's own checkout
);

sessions (
  id TEXT PRIMARY KEY,
  mission_id TEXT REFERENCES missions(id) ON DELETE SET NULL,   -- NULL for direct chats and shells
  project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
  role_id TEXT REFERENCES roles(id) ON DELETE RESTRICT,
  slot_id TEXT,
  cwd TEXT,
  status TEXT NOT NULL,               -- running | stopped | crashed
  pid INTEGER,
  started_at TEXT, stopped_at TEXT,
  agent_session_key TEXT,             -- the agent CLI's own conversation id, for Resume
  agent_runtime TEXT,                -- recorded runtime; SQL filters use this column
  agent_command TEXT,                -- resolved executable for the recorded pid
  launch_definition_json TEXT,       -- versioned configured inputs; NULL = unconvertible legacy row
  live_title TEXT,                    -- the agent's own conversation title; a new one clears a direct chat's title
  last_cols INTEGER, last_rows INTEGER,   -- last applied PTY size (§5.8)
  resume_on_launch INTEGER NOT NULL DEFAULT 0,
  archived_at TEXT, title TEXT, pinned_at TEXT,  -- title: the person's name for the session
  files_root TEXT                     -- Files view root (#634); NULL = the session's own checkout
);

session_attention (
  session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE RESTRICT,
  unread_since INTEGER,               -- ms epoch: finished while its tab was not viewed
  error_acknowledged_at TEXT
);
```

Migrations live in `crates/runner-daemon/migrations/` (`0001_init.sql` … `0032_optional_project_cwd.sql`), beside `schema.sql`, a generated snapshot of the schema after the latest one, and are forward-only: an older Runner cannot open a database a newer one has migrated, which the 0023 table rename accepted deliberately. Two rules from that rename hold for every table. Every SQL statement that names a table lives behind a `repo/` function, so `ops/` and `session/` speak only in domain terms; the gate is a grep for the table and column names inside SQL strings, which must hit only `repo/` and the migrations. A persisted value whose spelling changes is written in the new form and read in both, with nothing frozen under the old name for compatibility's sake: `role-default` reads `runner-default`, the start-chat mode `role` reads `runner`, the saved route `/roles` reads `/runners`.

### 10.2 Filesystem

```
~/Library/Application Support/com.wycstudios.runner/      ($APPDATA; debug builds: …runner-dev)
├── runner.db                               # SQLite (WAL)
├── ui-settings.json                        # preferences (§3.7)
├── runnerd.sock                           # local IPC on Unix
├── runnerd.lock                           # daemon ownership
├── runnerd-start.lock                     # serialize startup
├── mcp.sock                               # accept-and-close sentinel for older apps
├── remote-computers.json                  # paired host metadata and routes
├── session-prompts/                       # native instruction files by generation
├── bin/
│   ├── runner                              # general CLI + direct mission-bus verbs
│   └── runnerd                             # same executable, daemon entry point
├── shell-integration/                      # OSC 7 hooks for terminal shells (§5.3)
│   ├── zsh/.zshenv
│   └── bash/runner.bash
├── missions/{mission_id}/                  # started without a crew, same contents below
└── crews/{crew_id}/missions/{mission_id}/
    ├── attachments/                        # copied images when present
    ├── events.ndjson                       # per-mission event log
    └── roster.json                         # version 2 mission roster

~/Library/Logs/com.wycstudios.runner/runner.log   # app log
~/Library/Logs/com.wycstudios.runner/runnerd.log  # daemon log
```

A mission's directory is fixed at start: `crews/<crew_id>/missions/<id>/` for a crew start, `missions/<id>/` for an empty start. Deleting a crew never moves its missions. Session shims stay under `missions/<id>/shims/<handle>/bin/`; crew-less sessions omit `RUNNER_CREW_ID` in both the PTY environment and the shim. On Windows that directory also holds `runner.exe`, a hard link to the CLI that forwards to the installed one with the variables in `runner-shim.json` beside it, because `cmd.exe` would cut a batch shim's arguments at the first line break ([#1107](https://github.com/yicheng47/runner/issues/1107)). `event_log::mission_dir` is the shared resolver.

The data directory has been the same since the Tauri app, so every upgrade finds its roles, crews, missions and sessions in place. Startup removes the stale legacy bridge executable from `bin/` best-effort. Direct chats are off-disk beyond their row in `sessions`; mission sessions share their mission's directory, with `events.ndjson` and `roster.json` as durable artifacts. Screen state lives in memory (§5.8).

### 10.3 Deletion

What a delete takes with it is decided in code, not by the `REFERENCES` clauses in §10.1 ([#619](https://github.com/yicheng47/runner/issues/619)). A repository delete removes rows from its own table; the owning delete in `ops/` removes or unbinds every dependent row first, inside the transaction the operation already holds. The constraints and `PRAGMA foreign_keys = ON` stay as a backstop that nothing relies on: each delete path has a test that runs it with the pragma off, and one test in `ops/tests.rs` runs them all on a real database and checks that `PRAGMA foreign_key_check` stays empty. That test also pins the list of foreign keys, so a new one fails it until its owning delete handles it.

Foreign keys never cascade-delete: the delete actions are `RESTRICT` or `SET NULL`. Migration 0028 rebuilds referenced tables with enforcement disabled before the transaction and requires `foreign_key_check` to pass before committing; the runner restores enforcement on success or failure.

| Entity | Owning delete | Deletes first | Unbinds | Refused when |
|---|---|---|---|---|
| Role | `ops::role::delete` | its sessions | — | a crew has a slot for it; it has an unarchived direct chat; an unarchived mission has a session for it |
| Crew | `ops::crew::delete` | its slots | — | — |
| Slot | `ops::slot::delete` | — | — | — |
| Mission | `ops::mission::delete_rows` | its sessions | — | Settings delete: it is not archived |
| Session | `ops::session::delete_rows` | its `session_attention` row | — | Settings delete: it is not archived, or it belongs to a mission. Close: it is not a shell |
| Project | `ops::project::project_delete_impl` | its tabs, archiving chats and deleting terminals | `sessions.project_id`, `missions.project_id` | a session in one of its tabs is missing, bound to a mission, or still running; then, its node still has a child once the tabs are gone. The socket tool also refuses running members unless forced |
| Node | `repo::node::delete` | — | — | it has children, with SQLite's own `FOREIGN KEY constraint failed` |

Dependents go through their own entity's delete: deleting a mission through `ops::mission::delete_rows` removes its sessions and attention rows through `ops::session::delete_rows`. Crew deletion removes only its slots and preserves mission history. Both take a list of ids and issue one statement per table, however many rows go. A mission's sessions are deleted, not unbound: a mission-scoped row with no mission would surface as a direct chat, so the `ON DELETE SET NULL` on `sessions.mission_id` never fires. Role delete refuses instead of taking the role's slots with it: a slot is part of its crew, so a crew only loses a member through slot delete, which repacks positions. The sessions a role delete does take are its archived chats and the sessions of missions whose slot for it was removed since. The node refusal is the one guard in the repository layer, because the sidebar tree is a single table that references itself.

A refused delete rolls back its transaction, including any dependents it had already removed. Work committed before that transaction stays committed: a project delete archives its member missions one by one first, so a delete refused later can leave them archived, as it always could. `ops/` also owns what is product rather than integrity: dense positions after a slot delete, and removing a mission's directories after commit. Live processes stop before the transaction opens. Role delete kills the role's sessions, in both `ops::role::role_delete` and the socket tool. Mission delete closes its drawer shells. Project delete archives its missions and kills its running chats before its final transaction. References with no foreign key behind them, `sessions.slot_id`, `nodes.ref_id` and the session ids inside `nodes.layout`, are handled where they always were: `repo::node::remove_session`, `delete_mission_node` and the `ensure_active_sessions` repair.

## 11. Process and thread model

Runner has three process roles: the native app, `runnerd`, and one CLI process per command. [Concurrency](concurrency.md) explains their executors; [Process model](process-model.md) maps ownership and terminal paths.

### 11.1 The shape

```text
Runner.app
  GPUI foreground/background executors, AppStore, terminal mirrors, updater
  socket reader/writer and managed reconnect worker
runnerd
  AppCore, SQLite pool, SessionManager, authoritative terminals
  per-session PTY reader, idle detector, forwarder, model actor, effects and input workers
  per-mission event bus and dispatch worker
  runner-ipc tokio runtime: client protocol and older-app sentinel
  discovery/login-shell/version probes and usage workers
runner CLI
  current-thread tokio runtime for typed requests and pushed feed events; mission appends write directly
```

### 11.2 Why a thread per PTY reader (not async)

`portable-pty`'s read side is blocking. An OS thread doing one blocking `read(2)` in a loop is the right shape: the kernel parks it cheaply when there are no bytes and wakes it instantly when there are. The manager forwarder publishes numbered output and feeds the daemon’s authoritative `TerminalModel`. The app has a separate socket reader and mirror parser; GPUI only re-renders when a viewed mirror changes.

### 11.3 What runs per-mission vs. app-wide

| Lifetime | Components |
|---|---|
| App-wide | GPUI, AppStore, terminal mirrors, socket connection, updater and app log writer. |
| Daemon-wide | AppCore, SessionManager, SQLite pool, both socket servers, discovery, usage and daemon log writer. |
| Per live mission | One notify watcher + bus tail + router dispatch, wired to that mission's NDJSON file. |
| Per live session | PTY, authoritative `TerminalModel` and workers. The app shares a mirror per attached session across its panes. |

Per-mission components come up at mission start (or daemon launch for `running` missions) and go down at archive. A reversible Stop kills PTYs but leaves router/bus state mounted.

### 11.4 Cost model

Budget per live session for the PTY, scrollback, parser and dedicated workers, including the writer once used. Budget per attached session for a mirror and stream, and per visible pane for layout, text shaping and painting. Hiding a pane reduces painting while the daemon continues parsing. [Concurrency](concurrency.md#threads-inside-runnerd) lists the workers and blocking-pool limits.

### 11.5 Failure isolation

An app crash leaves daemon sessions running. A daemon crash closes PTYs on macOS and kill-on-close jobs on Windows; its next startup sweeps stragglers and demotes stale rows. After three crashes in five minutes or a failed automatic replacement, the app stops automatic recovery and retains a banner in each window’s main content with Open log for `runnerd.log` and Try again. It says “Runner's background service keeps crashing. Sessions are stopped until it runs again.” Requests while the service is down leave that banner intact. Try again resets the counter and makes one connection/start attempt; restored panes resume sessions explicitly, and a failed start or another crash returns to the cap. A panic on the GPUI main thread takes only the app down — the panic hook writes the backtrace to `runner.log` first, and the crash reporter's `.ips` lands in `~/Library/Logs/DiagnosticReports/`.

## 12. Architectural bets

1. **Missions coordinate members.** A crew is a reusable starting roster. A direct chat or shell can run independently.
2. **Slot is the indirection** that lets one role participate in many crews and direct chats without duplication.
3. **PTYs in `runnerd` via `portable-pty`, not pipes or tmux.** TUI fidelity is non-negotiable.
4. **One NDJSON log per mission.** Local writers serialize appends and projections rebuild from complete records (§7.1).
5. **One CLI for people, scripts and agents.** Typed daemon requests and direct mission log operations share the executable.
6. **Signals and messages as distinct primitives.** Keeps the router simple and prose natural.
7. **The signal router is the only urgent wake-up path**, and every push goes through one delivery gate.
8. **Prompt composition at spawn time (Layer 1/2/3).** Replaces runtime handshakes.
9. **Small vocabulary.** Signals + messages; no threads or facts.
10. **One authoritative terminal in the daemon, a mirror in the app.** Both run single-owner `libghostty-vt` actors. The daemon handles terminal queries. The designated local graphics owner handles Kitty graphics replies (§5.5).
11. **ULID for event IDs.** Sortable, monotonic within ms.
12. **Process lifetime belongs to the daemon.** Keep running disconnects the app. Quitting with Stop sessions or replacing the daemon for a new build requires a new child for each resumed session (§5.5).
13. **The core is UI-agnostic.** `runner-daemon` knows nothing about GPUI; the app and CLI consume the client protocol.

## 13. What would break this architecture

- A runtime with no way to take a first turn or a system prompt at spawn.
- An agent that won't learn to call CLI tools.
- NDJSON append atomicity breaking on a network or cloud-synced filesystem. App data must stay on a local filesystem with the platform's supported locking semantics.
- Platform differences in PTY behavior, especially ConPTY redraws, Job Object lifetime, resize and Windows shutdown ordering.
- A GPUI API break: `gpui` is pinned exactly (0.3.0) and bumped deliberately from `zed-industries/gpui` releases; the terminal element and IME integration are the surfaces most exposed to it.

## 14. Program state — line, landing, channels

Release-channel contract with one rolling prerelease per channel and shared app identity (#504/#505, following #502); the first live cut ran on 2026-09-08 and the old Windows release is gone:

- **`main`** is the production integration branch; remote control developed on the `nightly-remote` umbrella and reached `main` on 2026-10-25 in [#1020](https://github.com/yicheng47/runner/pull/1020); the Tauri + React line ended at `276a3a4` and its last release was `v0.5.2`. The temporary update bridge into `v0.6.0` is now closed. Work lands as a task branch → PR → required macOS and Windows checks → reviewed merge. `ci-retry.yml` automatically retries CI jobs up to three times for open pull requests and latest branch pushes when every failing non-summary job failed to acquire a GitHub-hosted runner (no steps ran, allocation failure annotation present, and no real job failures). Behavior changes carry their guide updates; shipped specs, plans and evidence are reconciled in the release docs sweep. Coders and reviewers do not launch the app; a crew's qa slot runs selected live checks after a clean code review, in the isolated development environment under [Test Scope](../../AGENTS.md#test-scope).
- **Versions.** Nightly is a rolling development channel, shown as `Nightly (<short-sha>)`; it is independent of an official release number. Official releases alone get `vX.Y.Z` version tags. `CFBundleVersion` is the UTC build stamp `YYYYMMDD.HHMM` on both macOS channels, which Sparkle compares; `CFBundleShortVersionString` is the short commit on nightly and `X.Y.Z` on production. Runner’s update icon, popover and Settings → Updates format the commit as `Nightly (<sha>)`. Windows installers use `nightly.<sha>.<stamp>` and update by the trailing stamp, while the app and update offer show `Nightly (<sha>)`. All six workspace crates inherit the root `[workspace.package].version` since #635. Production releases bump that one version; nightlies keep it unchanged and do not require a `-nightly` suffix. Unstamped `make run` builds show `<crate-version> (dev)`.
- **Nightly workflow.** `gh workflow run nightly.yml --ref main` is dispatch-only and defaults to `platform=all`. `nightly-on-merge.yml` dispatches one all-platform build of the latest `main` after 20 quiet minutes. Each merge that changes a file outside `docs/` other than Markdown restarts the timer on Ubuntu. Direct pushes and merges confined to `docs/` or Markdown leave it alone. Before dispatch, the timer checks the latest eligible merge on the first-parent history in case cancellation lost a race. Manual dispatches start immediately and `-f platform=macos`, `-f platform=windows` or `-f platform=linux` selects one platform family. Legacy `both` selects macOS+Windows. `prepare` computes one UTC stamp, commit-based nightly identity, and dispatch SHA without consulting the official crate version. All selected builds check out that SHA and pass artifacts from the current run to one `publish` job. Each channel's concurrency group cancels the whole older run of that channel. Publishing requires every selected build to succeed and tolerates the unselected build being skipped; a failed or cancelled selected build prevents publication. For the latest `main` nightly (both manual and merge-dispatched), `nightly.yml`'s `request-retry` job dispatches `nightly-retry.yml`, which waits for the attempt to complete and retries up to three times when every unsuccessful build failed to acquire a GitHub-hosted runner, no steps ran in those jobs, and publication was skipped. Each retry reuses successful builds and the original stamp. Manual reruns count toward the limit. Publication does not wait for `main`'s CI: code reaches `main` only through pull requests whose required checks passed (Jason, 2026-10-25).
- **Nightly channels.** One public `nightly` prerelease serves macOS, Windows and Linux and is excluded from latest stable. macOS publishes two signed/notarized DMGs, each before its own signed appcast: `Runner-Nightly-<sha>.<stamp>-arm64.dmg` with `appcast.xml`, which carries an Apple Silicon requirement, and the Intel `Runner-Nightly-<sha>.<stamp>-x64.dmg` with `appcast-x64.xml`, which carries none. The `com.wycstudios.runner` bundle (`Runner.app`) reads its architecture's appcast, `releases/download/nightly/appcast.xml` or `appcast-x64.xml`, which `bundle-mac --arch` bakes into `SUFeedURL`, and offers updates through Sparkle. Windows reads `releases/tags/nightly` and selects the newest `Runner-Setup-nightly.<sha>.<stamp>-x64.exe` with its matching `.sig`, ignoring macOS assets. One combined notes file, `script/nightly-release-notes.md`, covers all platforms. The workflow verifies release flags and every selected asset’s anonymous download before pruning each platform independently to two builds by stamp, per architecture on macOS; Windows installers and signatures are deleted together, and each appcast’s DMG is retained. Single-platform cuts leave the other platform’s assets and feed alone. After validating the artifacts, `publish` force-moves the annotated `nightly` tag to the built commit and writes the release notes: the commits since the latest official `v*` tag reachable from the commit (capped at one hundred, merges omitted) above the fixed install text in `script/nightly-release-notes.md`, so the list reads as what the nightly has beyond stable and resets at each release. `git checkout nightly` is therefore the shipped nightly, and the release page shows its commit. Uploads are not transactional: failure or cancellation after an upload means an incomplete cut, and upload/download failures prevent all pruning. The `/nightly run [all|both|macos|windows|linux]` and `/nightly check [all|both|macos|windows|linux]` skill paths use this contract.
- **Preview nightly.** The permanent `preview` branch, the one entry in `.github/workflows/preview-nightly.yml` since 2026-11-28 (umbrella branches were listed there from 2026-11-04, starting with `feat/634-file-preview`), gets its own rolling `preview-nightly` prerelease, so `nightly` keeps tracking `main`. A feature that needs a soak before `main` is merged into `preview` and still lands on `main` through its own pull request; `preview` follows `main` by merging it in and is never rewritten. Every push to `preview` that changes more than `docs/**` and `**/*.md` dispatches `nightly.yml` on `preview` with `channel=preview-nightly` and `platform=all`. The builds are the same artifacts under their own names: `Runner-Preview-Nightly-<sha>.<stamp>-<arm64|x64>.dmg` with their appcasts at `releases/download/preview-nightly/appcast.xml` and `appcast-x64.xml`, `Runner-Setup-preview-nightly.<sha>.<stamp>-x64.exe`, which Windows reads from `releases/tags/preview-nightly`, and `Runner_preview-nightly.<sha>.<stamp>_linux-<x64|arm64>` packages, which Linux reads from the same release. All display `Preview Nightly (<sha>)`, and the fixed install text is `script/preview-nightly-release-notes.md`. `prepare` refuses `nightly` from any branch but `main` and `preview-nightly` from any branch not in the list as the dispatched commit has it, and each channel has its own concurrency group, tag and release, so neither cut cancels or overwrites the other. The bundle id and data directory are shared with every other channel: installing a preview nightly switches that install's feed, and a nightly or stable build installed by hand switches it back. The [nightly skill](../../.agents/skills/nightly/SKILL.md#preview-nightly) has the merge rules.
- **Production channel.** Tag `vX.Y.Z` on a commit whose crate version is exactly `X.Y.Z` → `release.yml` builds the same arm64 and x64 bundles for `com.wycstudios.runner` (`SUFeedURL` `releases/latest/download/appcast.xml` and `appcast-x64.xml`), generates a one-item signed appcast for each, the arm64 one with an Apple Silicon hardware requirement, and attaches everything to a **draft** release; publishing is the human's switch, because it moves the `releases/latest` alias. `workflow_dispatch` with `dry_run` builds the same artifacts into a throwaway draft. One Sparkle EdDSA keypair (`packaging/sparkle-public-key`) serves every feed. Each architecture has its own feed because Sparkle can require arm64 but not x86_64, so one shared appcast would offer the Intel item to Apple Silicon Macs. An Intel install left on the universal `v0.6.0`/`v0.6.1` reads `appcast.xml`, whose Apple Silicon requirement withholds every later build; installing the x64 DMG by hand once moves it to the Intel feed.
- **Tauri bridge, closed.** `v0.6.0` carried the Tauri updater files so a dormant 0.5.x install could hop to Sparkle; the hard cutoff at 0.7.0 has passed, and a 0.5.x install still dormant installs the DMG by hand.
- **Linux definitions.** Default nightly selection `all` adds four architecture-labelled tar/deb assets and four matching minisign signatures, with one stamp retained per architecture; legacy `both` continues to mean macOS+Windows. The native ARM64/x86_64 matrix uses Ubuntu 22.04 containers. Production joins the shared draft release and its CI gate; nightly validates selected builds and publishes without waiting on main CI. Linux verifies signed in-app updates, using separate stable/latest and nightly feeds. See [Linux packaging](./linux.md#packages).
- **Windows integration.** All three platforms develop from `main`, with CI on PRs, `main` pushes and `release/**` hotfix branches. `release.yml` computes one identity, builds the macOS artifacts and Windows x64 installer separately, and creates one draft only after all selected platform builds and CI pass. Windows binaries and installers are Authenticode-signed through Certum SimplySign in CI and carry minisign update signatures; see [Code signing](./windows.md#code-signing). `bundle-windows.ps1 -Channel production` bakes the stable release channel and base display version; the default nightly channel uses `nightly` and displays `Nightly (<sha>)`. The updater compares the trailing UTC stamp, including older bare-version/`X.Y.Z-nightly` installers and new commit-based nightlies. Both channels retain `%APPDATA%\com.wycstudios.runner`; see [Windows update behavior](./windows.md#update-behavior).
- **Isolation.** Nightly and production use the same macOS bundle id and `Runner.app` name, retaining the data directory in §10.2. Installing a nightly over Runner switches that install to the nightly feed; installing a stable DMG switches it back. Production Sparkle reads only `releases/latest/download/appcast.xml`, or `appcast-x64.xml` on the Intel build; nightly Sparkle reads the same names under `releases/download/nightly/`. The feed address provides channel and architecture isolation: an Apple Silicon Mac that installs the Intel DMG runs it under Rosetta and stays on the Intel feed until the arm64 DMG is installed by hand. Public nightlies are discoverable on the releases page, but prereleases never become latest stable. Updates require the user’s install action; dispatch can lead to a nightly update offer and Windows background download, but does not itself restart the app.
- **One-time transition.** The `nightly-win` release and tag no longer exist, so a dormant Windows install that missed the hop reinstalls from `nightly`; the workflow never read or wrote the old release. On macOS the first unified DMG goes over `Runner.app` by hand and `Runner Nightly.app` is deleted, because Sparkle cannot install across bundle identifiers.

History of how this was decided: [`../impls/archive/gpui-rewrite/README.md`](../impls/archive/gpui-rewrite/README.md) (condensed) and [`../impls/archive/gpui-rewrite/plan.md`](../impls/archive/gpui-rewrite/plan.md) §Release channels (full); the M6 remainder queue, all landed by 2026-08-27: [`../impls/archive/gpui-rewrite/m6-remainder.md`](../impls/archive/gpui-rewrite/m6-remainder.md).
