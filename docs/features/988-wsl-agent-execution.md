# 988 — Run WSL2 agent CLIs from Windows Runner

Tracking issue: [#988](https://github.com/yicheng47/runner/issues/988). Status: draft (`needs-design`, proposed for maintainer design and architecture sign-off before implementation).

Code references are to `main` at `8a5f62ca` (2026-12-02). Because implementation spans `LaunchDefinitionRow` persistence, `runnerd` process/PTY lifecycle, runtime adapters, `files/` git execution, and Windows UI surfaces, implementation pull requests carry `core-review`, `risk-high`, and `needs-live-test` (Windows).

## Motivation

On Windows, Runner spawns agent CLIs natively on the host OS only (decided in [#437](https://github.com/yicheng47/runner/issues/437): "native spawn, never WSL"). Many Windows developers keep their repositories, SSH keys, language toolchains, and coding-agent CLIs (`codex`, `claude`, `pi`) inside a WSL2 distribution instead. Today they must reinstall Node.js, Git for Windows, and each agent CLI natively on Windows, sign in again, and work against Windows paths.

Letting the native Windows app and `runnerd` spawn an agent CLI inside WSL2 lets users keep their existing Linux agent installations, accounts, skills, MCP servers, and toolchains while coordinating chats and missions from Windows Runner.

This is distinct from [#823](archive/823-linux-support.md), which runs the Linux build of Runner itself (`runner-app`, `runnerd`, `runner`) inside Linux or WSLg. Here the GPUI desktop app and `runnerd` stay native on Windows (`%APPDATA%\com.wycstudios.runner[-dev]`, ConPTY, `\\.\pipe\com.wycstudios.runnerd[-dev]`), and only the spawned agent session runs inside WSL2.

## Decisions

Proposed answers to the open questions in [#988](https://github.com/yicheng47/runner/issues/988) and `v1` scope boundaries:

1. **Execution target lives on the session (versioned in `LaunchDefinitionRow`), not on the role.** `ExecutionTarget` (`Native` by default, or `Wsl2 { distro: String, user: String }`) is stored on each session's launch definition (`LaunchDefinitionRow` in `crates/runner-daemon/src/repo/session.rs`, mapped into `LaunchDefinition` in `crates/runner-daemon/src/model.rs` and surfaced on `SessionRow` and `DirectSessionEntry`), leaving `Role` templates environment-agnostic and reusable across Windows and WSL2. Native rows keep `LaunchDefinitionRow.version = 1`; WSL2 rows write `version = 2` so older Runner builds reject them rather than silently spawning a Windows agent on downgrade.
2. **Default WSL2 distribution only in `v1`, with both `distro` and `user` pinned at creation.** `v1` launches new WSL sessions in the machine's **current default WSL distribution** only (requiring WSL version 2; WSL1 is rejected) rather than adding a multi-distro picker across the UI. At spawn time, `runnerd` resolves and records the concrete distribution name (for example `"Ubuntu"`) and non-optional Linux username (for example `"alice"`) so later `wsl --set-default` or default-UID changes never redirect `session_resume` or mission slot restarts to a different distribution or home directory.
3. **Three of the four first-class runtimes in `v1` (`Codex`, `Claude Code`, `pi`).** Runner's four first-class runtimes (`CONTRIBUTING.md`) are **Claude Code**, **Codex**, **Antigravity CLI**, and **pi**. `v1` implements WSL2 support for **Codex**, **Claude Code**, and **pi** behind a runtime-agnostic `ExecutionTarget` seam; the fourth first-class runtime (**Antigravity CLI**) and the community-supported runtimes (`Grok Build`, `GitHub Copilot CLI`, `Cursor`, `OpenCode v2`, `TRAE CLI 2.0`) follow in `v2` once the core interop, hook, and lifecycle contracts are proven on native Windows + WSL2.
4. **WSL interop to the bundled Windows `runner.exe` sidecar, with Rust-side path translation.** Linux processes inside WSL2 cannot open Windows named pipes (`\\.\pipe\com.wycstudios.runnerd[-dev]`). Instead of shipping a second Linux `runner` binary and exposing a cross-VM TCP or `AF_VSOCK` listener in `v1`, `runnerd` generates a thin per-session Linux `runner` wrapper that exports `RUNNER_WSL_DISTRO`, builds `WSLENV` from shared Rust env constants, and `exec`s the exact bundled Windows sidecar (`%APPDATA%\com.wycstudios.runner[-dev]\bin\runner.exe`). `runner.exe` itself translates its typed `PathBuf` CLI arguments in Rust using the shared `wsl` path translator, so free-text message bodies stay untouched by construction and shell scripts never duplicate `clap` flag definitions.
5. **On-demand distro start, graceful Linux process-group stop before Win32 Job termination, and explicit user resume.** Starting a WSL2 session boots the default distro automatically if stopped. Stopping a session signals only that session's recorded Linux process group inside WSL (when the distro is still running) before terminating the Windows `wsl.exe` Job Object — never calling `wsl --terminate` or `wsl --shutdown`, and never booting a stopped distro just to send `kill`. If WSL shuts down externally while a session is live, Runner marks the session interrupted/stopped and offers explicit user `Resume` without automatically re-submitting the prior prompt or mission task.
6. **Fail closed with actionable errors — never fall back silently to Windows.** When a session targets WSL2 and pre-flight validation fails (WSL not installed, default distro is WSL1, Windows interop disabled, agent missing from the WSL login `PATH`, or project folder unreachable from that distro), launch stops with a specific diagnostic and recovery action rather than spawning a Windows binary.

## Scope

### In scope (`v1`)

- Session-scoped `ExecutionTarget` (`Native` | `Wsl2 { distro: String, user: String }`) persisted in `LaunchDefinitionRow` (`version: 1` for `Native`, `version: 2` for `Wsl2`) with forward-compatible list loading so an unsupported row version never breaks loading sibling sessions, and preserved across `session_resume`, `session_fork`, and mission slot restarts.
- Locale-independent WSL2 discovery via Windows Registry (`HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss`) paired with `WSL_UTF8=1 wsl.exe -l --running -q`, WSL2-only version gate, interop check, and login-shell `PATH` capture inside the default WSL2 distro for **Codex**, **Claude Code**, and **pi** (without cold-booting stopped distros when opening Settings).
- ConPTY spawning through `wsl.exe -d <distro> -u <user> --cd <linux_cwd> -- …` with per-session Linux bootstrap, PGID recording, environment injection, and pre-flight validation.
- Per-session Linux `runner` wrapper delegating to the exact bundled Windows `runner.exe` sidecar with `WSLENV` assembled from Rust constants and `PathBuf` argument translation performed inside `runner.exe`.
- Bidirectional Windows ↔ WSL2 path resolution (`wslpath`, `\\wsl.localhost\<distro>\…`, legacy `\\wsl$\<distro>\…`), covering paths with spaces and CJK characters across both Windows-drive projects and WSL2-filesystem projects.
- Full `Files` and `Changes` side-panel support on WSL2-hosted projects (`\\wsl.localhost\<distro>\…`) by running native Linux `git` inside `<distro>` and using non-waking status/stamp polling in `files/watch.rs`.
- End-to-end status, identity, transcript/rollout tailing, folder trust, native fork, and mission delivery across **Codex**, **Claude Code**, and **pi** (combining zero-IPC ConPTY OSC 7501 program status with WSL-adapted identity/coordination hooks and WSL `$HOME` state discovery).
- Windows UI integration in the Launcher, mission slot configuration, and **Settings → Agents** (after Pencil sign-off), plus bilingual EN/`zh-CN` user guide updates.

### Deferred to `v2` and non-goals

- **`v2` runtime expansion:** WSL2 support for the fourth first-class runtime (**Antigravity CLI**) and community-supported runtimes (`Grok Build`, `GitHub Copilot CLI`, `Cursor`, `OpenCode v2`, `TRAE CLI 2.0`), plus optional multi-distro selection if user demand warrants it.
- **WSL1 support (non-goal):** WSL1 lacks a real Linux kernel and differs in filesystem, symlink, and process-group semantics; WSL1 default distros are refused with an upgrade hint.
- **Separate Linux `runner` binary or TCP/vsock bridge in `v1` (non-goal):** Deferred unless Step 0 measurements show `runner.exe` interop cannot meet mission and hook latency bounds.
- **Role/crew template mutations (non-goal):** Execution target is a host-local session choice on Windows, not portable `.role.toml` / `.crew.toml` state ([#804](archive/804-crew-role-templates.md)).
- **Host-scoped management pages in `v1` (non-goal):** **Settings → Skills**, **Settings → MCP**, **Settings → Usage**, **Claude Code Accounts** (`CLAUDE_CONFIG_DIR` switcher), **First-run Setup `npm` installs**, and **Settings → Agents → Update** background tasks remain scoped to native Windows `%USERPROFILE%` in `v1`; WSL2 sessions use the Linux user's native `<wsl_home>` configurations directly, and WSL2 CLI upgrades run inside WSL. (Runner's managed `runner` discovery skill is reconciled into `<wsl_home>` on WSL2 spawn when the global skill switch is enabled.)
- **Global WSL VM management (non-goal):** Runner never runs `wsl --terminate` or `wsl --shutdown`, never keeps a background daemon inside WSL, and never modifies `/etc/wsl.conf`.

## Design

### 1. Session data model, row versioning, and downgrade/list safety

`LaunchDefinition` (`crates/runner-daemon/src/model.rs`, plain in-memory struct without serde) and `LaunchDefinitionRow` (`crates/runner-daemon/src/repo/session.rs:22`, which owns `sessions.launch_definition_json` serialization) gain `ExecutionTarget`:

```rust
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExecutionTarget {
    #[default]
    Native,
    Wsl2 {
        distro: String,
        user: String,
    },
}
```

- **Row format version (`version: 1` vs `version: 2`):**
  - `ExecutionTarget::Native` rows continue serializing as `LaunchDefinitionRow { version: 1, execution_target: None, .. }`, keeping pure-native databases 100% compatible with older builds.
  - `ExecutionTarget::Wsl2 { distro, user }` rows serialize with `version: 2` and `execution_target: Some(...)`. `TryFrom<LaunchDefinitionRow>` accepts `version == 1` (`Native`) and `version == 2` (requiring `execution_target`). Because already-shipped builds (`<= 0.21.0`) reject `row.version != 1` (`repo/session.rs:57`), a downgrade fails closed instead of ignoring the field and silently resuming a WSL2 session as a native Windows process (preserving Decision 6).
- **Resilient list loading when a row version is unsupported:**
  - Today in `crates/runner-daemon/src/repo/session.rs`, `list_recent_direct` (`:1106`), `list_archived_direct` (`:1126`), `list_for_mission` (`:1017`), and `roster_rows_for_mission` (`:1059`) deserialize `SessionRowDb` eagerly inside `stmt.query_map(…)?` + `rows.collect()`. A single row returning an error from `launch_definition_json::deserialize` currently aborts loading the **entire** session list.
  - To prevent one rejected row from breaking sibling sessions on future version bumps (or corrupt/newer row payloads), change `SessionRowDb::launch_definition` decoding so an unsupported `LaunchDefinitionRow.version` (for example `version > 2`) decodes into a non-fatal `Unsupported { version: u32 }` state (logging a warning once) instead of failing `from_row::<SessionRowDb>`. List queries still render every other session and surface the unsupported row as non-resumable/non-forkable; `session_resume` (`session/manager/resume.rs:233`), `session_fork` (`session/manager/fork.rs:88`), and `set_live_agent_session_key` (`repo/session.rs:536`) explicitly refuse or skip mutating an `Unsupported` row with `"unsupported launch definition version: <n>"`. (Note on already-shipped `<= 0.21.0` binaries: their compiled `query_map` cannot be changed retroactively, so if a user creates a `version: 2` WSL2 row and downgrades to `<= 0.21.0`, `0.21.0` rejects the query rather than silently launching on Windows.)
- **Pinned identity across resume, fork, and mission slot restart:**
  - At creation, `runnerd` resolves both `distro` and `user` (`String`, never `Option`) and stores them in `ExecutionTarget::Wsl2 { distro, user }`.
  - `RosterSlot` in `crates/runner-core/src/mission_roster.rs` (`<mission_dir>/roster.json`) also gains `#[serde(default, skip_serializing_if = "ExecutionTarget::is_native")] pub execution_target: ExecutionTarget` (wired through `mission_spawn` and `ops/mission/roles.rs` `add_role`), so `session_resume`, `session_fork`, and mission `Restart slot` (`session/manager/resume.rs:208-248` when `fresh == true`) all preserve the pinned `(distro, user)`.

### 2. Locale-independent WSL2 discovery and login-shell `PATH`

`wsl.exe -l -v` localizes its column headers and `Running` / `Stopped` labels to the Windows display language (breaking text parsers on Chinese, Japanese, or German Windows). Runner avoids `wsl -l -v` completely:

1. **Registry metadata (`HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss`):**
   - `runnerd` reads `DefaultDistribution` (REG_SZ GUID) under `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss` and inspects the matching `<GUID>` subkey in-process via Win32 Registry APIs — zero subprocess spawn, locale-independent, and guaranteed never to boot a stopped VM:
     - `DistributionName` (`REG_SZ`): concrete distro name (e.g. `"Ubuntu"`).
     - `Version` (`REG_DWORD`): `2` required; `1` reports `WslUnsupportedVersion { distro, version: 1 }`.
     - `DefaultUid` (`REG_DWORD`): default Linux UID (for example `1000` or `0`).
     - `Flags` (`REG_DWORD`): bit `0x1` (`WSL_DISTRIBUTION_FLAGS_ENABLE_INTEROP`) gives an immediate static check before even invoking `wsl.exe` if per-distro registry flags disabled interop.
   - If the `Lxss` key or `DefaultDistribution` is absent (or `wsl.exe` is missing from `System32`), WSL2 targets remain unavailable.
2. **Running-state check (`WSL_UTF8=1 wsl.exe -l --running -q`):**
   - To check whether `<distro>` is currently running without booting it and without localized status words, `runnerd` runs `wsl.exe --list --running --quiet` with `WSL_UTF8=1` and `CREATE_NO_WINDOW`. Output is UTF-8 distro names only, one per line; exact line match against `DistributionName` determines `Running` vs `Stopped`.
3. **Consistent login-shell `PATH` and LKG caching:**
   - Agent CLIs in WSL2 are commonly installed via `nvm`, `fnm`, `mise`, `pnpm`, `~/.local/bin`, or `~/.cargo/bin`. When probing a running distro (or during session pre-flight), `runnerd` resolves the username and `$HOME` for `DefaultUid` (`getent passwd <uid>` / `id -un`) and captures the user's login-shell `PATH` (`$SHELL -lic` mirroring `crates/runner-daemon/src/shell_path.rs`), using that identical `PATH` for discovery and launch.
   - Opening **Settings → Agents** never cold-boots a `Stopped` distro: if `Stopped`, Settings displays the cached LKG discovery snapshot (`_app_state` keyed by `distro`) with a `Cached (WSL stopped)` badge and an explicit **Refresh** button that boots and re-probes only when clicked.

### 3. ConPTY launch, Linux bootstrap, and pre-flight validation

Windows `runnerd` keeps ownership of `PtyRuntime` (`crates/runner-daemon/src/session/pty_runtime.rs`) and bundled `conpty.dll` (`crates/runner-daemon/src/session/launch.rs`), spawning `wsl.exe` as the ConPTY child:

```text
Runner.exe (Windows GPUI)
  ──► runnerd.exe (Windows daemon, SQLite, router, authoritative TerminalModel)
        ──► ConPTY (bundled conpty.dll + OpenConsole.exe)
              ──► wsl.exe -d <distro> -u <user> --cd <linux_cwd> -- <session-bootstrap> <agent> <args…>
```

**Per-session Linux runtime directory and bootstrap (`<wsl_home>/.cache/runner[-dev]/sessions/<session_id>/`):**
`runnerd` stages per-session files with LF line endings inside `<wsl_home>/.cache/runner[-dev]/sessions/<session_id>/` (written from Windows via `\\wsl.localhost\<distro>\<linux_home>\.cache\runner[-dev]\sessions\<session_id>\` and chmodded `0700`/`0600` by the bootstrap):
- `bootstrap.sh`:
  1. Exports the captured Linux login-shell `PATH` (with the session's `bin/` wrapper directory prepended), role `env` overrides, and session `RUNNER_*` + `WSLENV` variables (because arbitrary Win32 `CreateProcessW` env vars do not cross `wsl.exe` into Linux unless listed in `WSLENV`).
  2. Writes the Linux foreground process-group ID (`ps -o pgid= -p $$` / `$$` as session leader of the slave PTY) atomically to `<wsl_home>/.cache/runner[-dev]/sessions/<session_id>/pgid` (`pgid.tmp` → `mv` to `pgid`), giving `runnerd` an authoritative Linux PGID file at `\\wsl.localhost\<distro>\<linux_home>\.cache\runner[-dev]\sessions\<session_id>\pgid`.
  3. `exec "$@"` to replace the shell in-place with `<agent> <args…>`, preserving exact `argv` boundaries and avoiding Windows `CreateProcessW` 30,000-UTF-16 `.cmd` limits for the Linux agent's prompt arguments.

**Executable resolution, version gates, and projectless default `cwd` (`session/manager/spawn_spec.rs`):**
- Today `resolve_role_executable` (`spawn_spec.rs:109-144`) resolves default runtime commands against Windows `runtime_overrides` and Windows `self.shell_env`, which fails when an agent CLI is installed only inside WSL2 or wrongly substitutes a Windows `.cmd`/`.exe` override into a WSL2 launch. For `ExecutionTarget::Wsl2 { distro, user }`, executable resolution and `<command> --version` minimum-version probing run against `<distro>`'s captured Linux login-shell `PATH` (ignoring host-Windows `runtime_overrides`), and a below-minimum WSL2 CLI returns a WSL2-specific update hint rather than starting a host-Windows `runtime_task_start` job. Launcher model/effort defaults read `<wsl_home>` config files (`runtime_defaults.rs`) and fall back cleanly to static/WSL-probed catalogs when no Windows binary is installed.
- Today `resolve_spawn_cwd` (`spawn_spec.rs:485-497`) defaults projectless chats (`cwd == None`) to `runner_core::app_paths::home_dir()` (`%USERPROFILE%`). For `ExecutionTarget::Wsl2`, a projectless chat defaults to `\\wsl.localhost\<distro>\<linux_home>` (`<wsl_home>`) so the Linux agent starts in `/home/<user>` on ext4 rather than `/mnt/c/Users/<win_user>`.
- When **Settings → General → Runner skill for agents** is enabled, spawning a WSL2 session reconciles the managed `runner` / `runner-dev` skill (`crates/runner-daemon/src/agent_skill.rs`) into `<wsl_home>/.claude/skills` and `<wsl_home>/.agents/skills` (rendering the WSL `runner` command rather than a Windows `C:\…` path).

**Pre-flight checklist before spawning:**
1. Registry `Lxss` confirms `<distro>` exists with `Version == 2` and `wsl.exe` is present (booting `<distro>` on demand if `Stopped`, while showing `Starting WSL2 (<distro>)…`).
2. Linux `user`, `<wsl_home>`, and translated `<linux_cwd>` exist and are accessible.
3. Agent CLI resolves on the WSL login `PATH` and satisfies `runtime_status::versions` minimum gates ([#1165](archive/1165-agent-cli-version-gate.md): Codex `0.164.0+`, Claude Code `2.1.295+`, pi `1.1.0+`).
4. Windows interop is active inside `<distro>` (`/proc/sys/fs/binfmt_misc/WSLInterop` or `WSLInterop-late` enabled, and the bundled `runner.exe` sidecar executes cleanly — catching `/etc/wsl.conf` `[interop] enabled=false` even when registry `Flags` bit `0x1` is set).
5. Session `bootstrap.sh`, `bin/runner` wrapper, system-prompt files, folder trust, and hook configuration are staged.

### 4. Cross-boundary `runner` CLI wrapper, `WSLENV`, and Rust-side path translation

Inside WSL2, agents and command hooks invoke `runner …` from the prepended session `bin/runner` script:

```text
WSL2 agent (codex / claude / pi)
  ──► session `<wsl_home>/.cache/runner[-dev]/sessions/<id>/bin/runner`
        ──► exact Windows sidecar `<wsl-mount>/…/com.wycstudios.runner[-dev]/bin/runner.exe`
              ──► Windows named pipe `\\.\pipe\com.wycstudios.runnerd[-dev]`
                    ──► Windows runnerd (or local NTFS append to `events.ndjson`)
```

1. **Pinning the exact `runner.exe` sidecar path:**
   - Bare `runner.exe` on `PATH` fails when `/etc/wsl.conf` sets `appendWindowsPath=false`, and when both `Runner` (installed) and `runner-dev` (debug) exist on the same PC it can resolve to the wrong binary — talking to the wrong named pipe (`com.wycstudios.runnerd` vs `com.wycstudios.runnerd-dev`) or a mismatched client-protocol version. (Note: CLI and hook clients pass an empty `exe_sha256` in `wire::Hello` per `crates/runner-cli/src/client.rs:74` and `daemon/server.rs:1029`; pinning the path is specifically for pipe/environment isolation and version parity.)
   - At spawn time, `runnerd` converts `app_data_dir.join("bin").join("runner.exe")` through `wsl.exe -d <distro> -- wslpath -u <sidecar>` and embeds that exact Linux mount path into `bin/runner`.
2. **Programmatic `WSLENV` from shared Rust constants:**
   - Interop only forwards Linux environment variables to `runner.exe` when listed in `WSLENV`. To prevent missing-variable drift, promote the mission bus env names in `crates/runner-cli/src/env.rs` (`RUNNER_CREW_ID`, `RUNNER_MISSION_ID`, `RUNNER_HANDLE`, `RUNNER_EVENT_LOG`, plus `MISSION_CWD` and the new `RUNNER_WSL_DISTRO`) to shared constants in `crates/runner-core/src/protocol/` alongside `SESSION_ID_ENV` (`RUNNER_SESSION_ID`, `protocol/mission.rs:7`) and `hook::{ENDPOINT_ENV, SESSION_ENV, GENERATION_ENV, EXECUTABLE_ENV}` (`protocol/hook.rs:11-14`), and expose a single `wsl_forwarded_env_keys() -> &'static [&'static str]` helper tested against every `std::env::var` read in `runner-cli`.
   - Every variable is exported in `WSLENV` as a plain string entry (no `/p` auto-mangling on named-pipe paths like `\\.\pipe\…`), preserving any pre-existing user `WSLENV` entries (`WSLENV="${WSLENV:+${WSLENV}:}RUNNER_SESSION_ID:RUNNER_WSL_DISTRO:…"`), while unsetting `SESSION_CLI_ENV` (`#1149`) inside the wrapper.
3. **Path translation inside `runner.exe` (zero flag parsing in shell):**
   - The shell wrapper does **no** CLI flag inspection: it sets the session env vars (including `RUNNER_WSL_DISTRO='<distro>'`) and `exec '<sidecar>/runner.exe' "$@"`.
   - In `crates/runner-cli/`, when `RUNNER_WSL_DISTRO` is non-empty on Windows, `runner.exe` normalizes its parsed `clap` `PathBuf` / path-typed inputs in Rust (such as `--cwd`, file-backed `--task-file` when not `"-"`, and template import/export file arguments) using the shared `wsl` translator: Linux paths (`/home/…`, or automount `/mnt/c/…` resolved via cached distro mount root) convert to Windows `\\wsl.localhost\<distro>\…` or drive paths before `runner.exe` opens local files or sends daemon requests. Free-text message bodies (`runner msg post`, `runner ask`, `runner signal`), stdin streams, and exit codes remain untouched by construction.

### 5. Path rules across Windows and WSL2

| Path artifact | Source of truth & translation rule |
| --- | --- |
| **Windows-hosted project folder** (e.g. `D:\work\my repo\中文`) | Stored as a Windows path; translated at session spawn via `wsl.exe -d <distro> -- wslpath -u <path>` (caching the distro's automount prefix so custom `/etc/wsl.conf` `[automount] root = /` mounts work without hardcoding `/mnt/<drive>`). |
| **WSL2-hosted project folder** (e.g. `/home/alice/proj` or `\\wsl.localhost\Ubuntu\home\alice\proj`) | Canonicalized on Windows to `\\wsl.localhost\<distro>\home\alice\proj` (accepting legacy `\\wsl$\<distro>\…` on input) and stripped to `/home/alice/proj` for `--cd` inside `<distro>`. In `v1`, if a user picks `\\wsl.localhost\<other>\…` belonging to a non-default distro, pre-flight refuses launch with a clear distro-mismatch message. |
| **Agent config, credentials, skills & transcripts** | Resolved strictly under `\\wsl.localhost\<distro>\<linux_home>` for the session's `(distro, user)` — never `%USERPROFILE%`. |
| **Mission `events.ndjson`** | Kept under Windows `%APPDATA%\com.wycstudios.runner[-dev]\missions\<id>\events.ndjson`; `RUNNER_EVENT_LOG` holds that Windows path so `runner.exe` appends locally on NTFS (`crates/runner-cli/src/command.rs:111`) without DrvFS/9P `flock` issues. |

### 6. `Files` and `Changes` side panels on WSL2-hosted projects

Projects on Windows drives (`D:\…`) already use native NTFS `std::fs`, `ReadDirectoryChangesW`, and Windows `git.exe` with zero changes. Projects hosted inside WSL2 (`\\wsl.localhost\<distro>\<linux_path>`) break two assumptions in `crates/runner-daemon/src/files/` today:
1. Windows `git.exe` run against `\\wsl.localhost\…` fails with `fatal: detected dubious ownership` (9P files are owned by the Linux UID rather than the Windows SID) and pays severe 9P per-file `stat` overhead on large repositories; and
2. `notify::RecommendedWatcher` (`files/watch.rs:179`, `ReadDirectoryChangesW`) does not reliably deliver events when Linux processes inside WSL2 modify files on ext4.

`v1` supports `Files` and `Changes` end-to-end on `\\wsl.localhost\<distro>\…` roots inside `crates/runner-daemon/src/files/` while keeping all client-protocol paths as canonical `\\wsl.localhost\<distro>\…` UNC paths (zero `runner-app` protocol changes):

- **In-distro Linux `git` dispatch (`files/git.rs`):**
  - When `dir` parses as `\\wsl.localhost\<distro>\<linux_path>`, `Git` invokes native Linux `git` inside that distro (`wsl.exe -d <distro> --cd <linux_path> -- git -c core.fsmonitor=false …` with `CREATE_NO_WINDOW`) instead of host `git.exe` — avoiding `dubious ownership` and running against local ext4 at native Linux speed (even if Git for Windows is not installed).
  - Three absolute-path seams are translated inside `files/`:
    1. `Git::rev_parse` (`git.rs:113`: `--show-toplevel`, `--absolute-git-dir`, `--git-common-dir`) and `Git::worktrees` (`git.rs:252`: `git worktree list --porcelain`) map returned Linux paths (`/home/…`) back to `\\wsl.localhost\<distro>\home\…`, keeping `RepoPaths` and `.worktrees/` management (`files/worktree.rs`) seamless. (`status`, `ls-files`, `diff`, `hash-object`, and `cat-file` already exchange repo-relative `/` paths or `stdin`/`stdout` bytes.)
    2. `changes/working.rs` (`run_git_neutral_no_index` / `no_index_numstat`, `:310-360`) stages its temporary `old_tmp` and `.empty-attributes` under `<wsl_home>/.cache/runner[-dev]/diff-tmp/` (or translates both paths to Linux paths) before invoking `git diff --no-index -- <old> <new>`, instead of passing Windows `%TEMP%` or UNC paths to Linux `git`.
    3. Single-folder `fs::list` (`read_dir`) and single-file `fs::read` (`File::open`, `<= 10 MB`) continue reading directly via Windows `std::fs` over `\\wsl.localhost\<distro>\…` (single-call latency is a few milliseconds), with `fs::resolve` verifying that symlinks stay inside `canonical_root`.
- **Non-waking poll watcher (`files/watch.rs`):**
  - Step 0 verifies `ReadDirectoryChangesW` behavior over `\\wsl.localhost` on Windows 11. For `\\wsl.localhost\<distro>\…` roots, `watch.rs` skips `RecommendedWatcher` and drives updates from its existing `POLL` loop (`watch.rs:40, 80`, already active on Windows at 5 s):
    - **Never boot a stopped distro:** Before running a poll cycle on a WSL root, `watch.rs` checks `WSL_UTF8=1 wsl.exe -l --running -q`. If `<distro>` is `Stopped`, the poll cycle is skipped silently so an open `Files` panel never wakes a stopped WSL VM.
    - **Change detection for both Git and plain/open files:** Each active poll runs in-distro `git status` (for Git roots) and compares `(mtime, size)` stamps of `.git/HEAD`, `.git/index`, `refs`, and currently watched/open paths so edits to an already-modified file or a non-git folder still emit `files/changed` alongside `files/status`.

### 7. Status reporting, hooks, and conversation stores (`v1` runtimes)

All three `v1` runtimes (`Codex 0.164.0+`, `Claude Code 2.1.295+`, `pi 1.1.0+`) use **OSC 7501 terminal program status** (`crates/runner-terminal/src/program_status.rs`, [#861](archive/861-program-status.md), [#1051](1051-agent-hooks.md)) as their primary status authority. Because `wsl.exe` forwards PTY stdout bytes transparently through ConPTY into `runnerd`'s `libghostty-vt` `TerminalModel`, OSC 7501 works across WSL2 with **zero extra process spawns or IPC**.

Identity/coordination hooks, transcript watchers, and home-directory configs adapt as follows:

| Runtime | Native Windows mechanism today | WSL2 adaptation in `#988` |
| --- | --- | --- |
| **Claude Code** (`runtimes/claude_code/`) | `--settings {"hooks":{…}}` (`SessionStart`, `UserPromptSubmit`) quoting `<app_data_dir>/bin/runner.exe hook report`; polls `transcript_path`; reads `~/.claude.json` trust & host `AccountService` (`CLAUDE_CONFIG_DIR`). | `--settings` hook command invokes `<linux_session_dir>/bin/runner hook report …`. `ClaudeParser` translates Linux `transcript_path` (`/home/…/.claude/projects/….jsonl`) to `\\wsl.localhost\<distro>\…` for polling `TranscriptTail`. Folder trust (`trust.rs`) seeds `<linux_cwd>` in `<wsl_home>/.claude.json`. Host Windows `AccountService` (`claude_code/accounts/mod.rs`, which manages `%USERPROFILE%\.claude*`) is bypassed (`claude_account: None`) so WSL2 sessions use the distro user's native `~/.claude` (or explicit Linux `CLAUDE_CONFIG_DIR` from role `env`). |
| **Codex** (`runtimes/codex/`) | `-c mcp_servers.runner_hooks={command=…,args=["hook","serve"],env_vars=[…]}` (`runtimes/codex/mod.rs:155`); `RolloutScan` (`capture.rs`); `codex_trust` (`seed_hook_server` + `seed_project_trust`); `--add-dir <mission_dir>`; `codex exec fork`. | Because Codex's MCP launcher **scrubs inherited env vars** to `env_vars`, `mcp_servers.runner_hooks.command` points to `<linux_session_dir>/bin/runner` (which sets `WSLENV` before `exec`ing `runner.exe`, or `"WSLENV"` is added to `env_vars` alongside the WSL-mounted `runner.exe`), maintaining **one persistent named-pipe connection** per session. `codex_trust` seeds both `seed_hook_server` (`codex_trust.rs:46`, required for Codex's background thread-title config reload) and `<linux_cwd>` project trust into `<wsl_home>/.codex/config.toml`; `--add-dir` receives the `wslpath -u` mission dir; and Fork runs `wsl.exe -d <distro> -u <user> -- codex exec fork …`. |
| **pi** (`runtimes/pi/pi_status.rs`) | Passes `-e <app_data_dir>/pi-hooks/runner-status.ts` and `--append-system-prompt <file>`; `runner-status.ts` calls `net.Socket().connect(RUNNER_HOOK_ENDPOINT)` with a 250 ms deadline. | Stages `runner-status.ts` and `system-prompt.md` inside `<linux_session_dir>/` so `pi` receives valid Linux paths on `-e` and `--append-system-prompt`. Because Linux Node.js cannot `net.Socket().connect` to `\\.\pipe\…` and per-event `runner.exe` spawns risk exceeding 250 ms on 100 ms `editor_draft` toggles, `runner-status.ts` under `RUNNER_WSL_DISTRO` spawns **one persistent child `runner.exe hook serve` stdio bridge** (`crates/runner-cli/src/hook.rs`, extended to forward line-delimited `HookReport` envelopes alongside Codex MCP requests). |

**Conversation probes and `RolloutScan` must match `<linux_cwd>` under `<wsl_home>`:**
- Both `claude_code_project_dir(cwd)` (`claude_code/mod.rs:105`, `~/.claude/projects/<encoded-cwd>/`) and `pi_project_slug(cwd)` (`pi/mod.rs:23`, `~/.pi/agent/sessions/--<encoded-cwd>--/`) encode the **Linux `cwd`** (`/mnt/d/…` or `/home/alice/…`) seen by the Linux process, not `D:\…` or `\\wsl.localhost\…`. Likewise, `Codex` `RolloutScan` (`codex/capture.rs:101`, where Windows `spawn_pid` is `wsl.exe` rather than the inner Linux `codex` PID) matches `session_meta.payload.cwd` against `<linux_cwd>` under `\\wsl.localhost\<distro>\<linux_home>\.codex\sessions`. `ProbeContext` (`runtimes/mod.rs:140`) and `CaptureRequest` therefore carry `<wsl_home>` and `<linux_cwd>` for WSL2 sessions so `conversation_exists`, `recover_conversation`, and hooks-off `RolloutScan` succeed on `session_resume` and `session_fork`.

All hook admissions retain per-launch `generation` checks (`crates/runner-daemon/src/session/hook_queue.rs`) so late reports from an old WSL process are discarded.

### 8. Distro and session process lifecycle (including Windows stop sequence)

Today on Windows, `stop_and_reap_child` (`crates/runner-daemon/src/session/pty_runtime.rs:752-780`) calls `terminate_session_job` immediately with no grace period, killing the Windows `wsl.exe` client process while potentially stranding backgrounded Linux tool children inside WSL2 (or cutting short `claude-code`'s tool-shell cleanup).

**WSL2 stop sequence in `pty_runtime.rs` (runs before `terminate_session_job`):**
1. **Check whether `<distro>` is running first:** Query `WSL_UTF8=1 wsl.exe -l --running -q`. If `<distro>` is already `Stopped`, skip step 2 completely — stopping a session **never boots a stopped distro** just to run `kill`.
2. **Signal the recorded Linux process group:** Read the integer PGID from `\\wsl.localhost\<distro>\<linux_home>\.cache\runner[-dev]\sessions\<session_id>\pgid` (recorded by `bootstrap.sh` at startup; validate `pgid > 1`). Run `wsl.exe -d <distro> -u <user> -- sh -c 'kill -HUP -- -$1 2>/dev/null || true' _ <pgid>` (and close/drop the ConPTY master if Step 0 confirms `ClosePseudoConsole` also delivers `SIGHUP` cleanly to the foreground group), then poll `kill -0 -- -<pgid>` / `wsl.exe` exit for up to `HUP_GRACE` (`6s` in production, `250ms` in tests, matching Unix `pty_runtime.rs:55-58`). If any member of `-<pgid>` survives `HUP_GRACE`, escalate to `kill -KILL -- -<pgid>`.
3. **Terminate Windows Job Object and clean up:** Call `terminate_session_job` (`pty_runtime.rs:752`) to reap `wsl.exe` within `WINDOWS_KILL_GRACE` and remove the session's `sessions/<session_id>/` runtime directory. Unrelated shells and background services in `<distro>` remain untouched.

| Lifecycle event | Behavior |
| --- | --- |
| **Default distro is `Stopped` at launch** | `runnerd` boots it on demand via `wsl.exe -d <distro>`, surfacing `Starting WSL2 (<distro>)…` until the TUI renders. |
| **Launch fails or times out** | Show the specific pre-flight or spawn error with **Retry**, keeping `LaunchDefinitionRow` intact. |
| **Long quiet tool execution** | Keep session live; OSC 7501 `working` holds Working status without mistaking silence for exit. |
| **External `wsl --shutdown` / `wsl --terminate` or VM crash** | `wsl.exe` exits / ConPTY hits EOF; `runnerd` marks the session interrupted/stopped (using [#1187](archive/1187-interrupted-missions.md) mission semantics), preserves `agent_session_key`, and offers explicit **Resume** — **never** auto-replaying the prior prompt or mission turn. |
| **User clicks Resume (`session_resume`)** | Re-runs pre-flight against the pinned `(distro, user)`, boots `<distro>` if stopped, translates `cwd`, and runs native conversation resume (`codex resume <id>`, `claude --resume <id>`, `pi --session-id <id>`). |

### 9. Launcher, mission, and Settings UI (Windows only)

> [!IMPORTANT]
> Per `CONTRIBUTING.md` and `AGENTS.md`, visual UI changes wait for signed-off Pencil frames in `runner/desktop/specs/988-wsl-agent-execution.pen` (`YeelinksCo/yeelinks_design`) before UI code lands. Backend/daemon steps (`Step 0`–`Step 3`) carry no UI changes and can be built and verified independently once the spec is signed off.

Proposed Windows UI touch points:
- **Launcher (`start_chat`) and mission slot selection:** Surface the default WSL2 environment alongside native Windows for installed `v1` agents (e.g. `Codex` and `Codex (WSL2 · Ubuntu)`, or via the maintainer-chosen control from Open Question 1), keeping Windows `Native` as the default.
- **Pane header / Info popover and terminal interactions:** Show `WSL2 · <distro>` on WSL2 sessions so the active execution environment is always visible. In WSL2 terminal panes, `Ctrl`-clicked Linux file links (`crates/runner-app/src/file_links.rs`) resolve through the session's `(distro, automount_root)` to `\\wsl.localhost\<distro>\…` or Windows drive paths so **Files** preview and external editors open them; Explorer file drag-and-drop / path paste (`crates/runner-app/src/terminal/paste.rs`) formats Linux paths (`/mnt/<drive>/…` or `/home/…`); and image-paste key dispatch uses Linux TUI shortcuts (`\x16` rather than Windows `Claude Code`'s `\x1bv`).
- **Settings → Agents (Windows):** Display default WSL2 distribution status (`WSL2 · <distro>`) and per-agent WSL2 detection (`Codex`, `Claude Code`, `pi`), showing `Cached (WSL stopped)` when stopped and booting/re-probing only on explicit **Refresh**.
- **Actionable error catalog:** Distinguish WSL not installed, default distro is WSL1 (`wsl --set-version <distro> 2`), recorded distro deleted, agent missing from WSL login `PATH`, project folder in a non-default WSL distro or inaccessible, `/etc/wsl.conf` `interop.enabled=false`, and hook/shim setup failure.

## Crate touch points

- **`crates/runner-core/`**
  - `src/protocol/session.rs`, `src/protocol/mission.rs`, `src/protocol/runtime.rs`, `src/mission_roster.rs`: additive `ExecutionTarget` (`Native` | `Wsl2 { distro: String, user: String }`) on session/mission protocol types and `RosterSlot`, shared mission/WSL env constants (`RUNNER_WSL_DISTRO`, mission bus vars, `wsl_forwarded_env_keys()`), and WSL2 runtime status types.
  - `src/wsl_paths.rs` (pure Windows↔WSL path helpers shared by `runner-daemon`, `runner-cli`, and `runner-app`): `\\wsl.localhost\<distro>\…` / `\\wsl$\<distro>\…` parsing and mount-root translation.
- **`crates/runner-daemon/`**
  - `src/model.rs`, `src/repo/session.rs`, `src/session/launch_definition.rs`, `src/ops/mission/{roster,roles}.rs`: `ExecutionTarget` on `LaunchDefinition` and `LaunchDefinitionRow` (`version: 1` for `Native`, `version: 2` for `Wsl2`), resilient `Unsupported { version }` decoding in `SessionRowDb` so list queries never fail on a single unsupported row, and preservation across `resume`, `fork`, `add_role`, and `Restart slot`.
  - `src/wsl/` (`cfg(windows)` runtime helpers + cross-platform unit-tested parsers): `Lxss` registry reader (`DefaultDistribution`, `DistributionName`, `Version`, `DefaultUid`, `Flags`), `WSL_UTF8=1 wsl.exe -l --running -q` probe, login-shell `PATH`/`$HOME` capture with `_app_state` LKG cache, pre-flight validator, and Linux PGID stop helper.
  - `src/cli_install.rs` and `src/agent_skill.rs`: `install_wsl_session_runner_shim` writing the per-session Linux `bin/runner` wrapper, and managed `runner` skill reconciliation into `<wsl_home>/.{claude,agents}/skills`.
  - `src/session/launch.rs`, `src/session/pty_runtime.rs`, `src/session/manager/{spawn_spec,direct_spawn,mission_spawn,resume,fork}.rs`: WSL2 executable/version resolution (`resolve_role_executable` bypassing Windows `runtime_overrides`), `<wsl_home>` default `cwd` for projectless chats, `wsl.exe` `CommandBuilder` assembly, `bootstrap.sh` + `pgid` staging, and non-waking graceful `-<pgid>` teardown ahead of `terminate_session_job`.
  - `src/runtimes/{mod,codex,claude_code,pi}/`: target-aware `<linux_session_dir>` arg paths (`-e`, `--append-system-prompt`, `--settings`, `--add-dir`, `mcp_servers.runner_hooks` preserving `WSLENV` under Codex's `env_vars` scrubbing), `<wsl_home>` + `<linux_cwd>` `ProbeContext` (`conversation_exists`, `RolloutScan`, `seed_hook_server` + folder trust, `codex exec fork`, host `AccountService` bypass for WSL2 Claude Code), and `pi_status.rs` persistent `runner.exe hook serve` stdio.
  - `src/files/{git.rs,watch.rs,fs.rs}` and `src/files/changes/working.rs`: in-distro `wsl.exe -d <distro> -- git …` execution for `\\wsl.localhost\<distro>\…` roots, `rev_parse`/`worktrees` Linux→UNC mapping, Linux-visible `--no-index` temp files, and non-waking poll refresh.
- **`crates/runner-cli/`**
  - `src/command.rs`, `src/env.rs`: shared env constants and Rust-side `PathBuf` translation when `RUNNER_WSL_DISTRO` is set.
  - `src/hook.rs`: extend `Command::Serve` stdio loop to accept line-delimited `pi` `HookReport` envelopes alongside Codex MCP/hook requests.
- **`crates/runner-app/`** (`cfg(windows)` UI & terminal links/paste, after Pencil sign-off)
  - `src/surfaces/start_chat/`, `src/surfaces/mission_workspace/`, `src/surfaces/settings/agents/`, `src/file_links.rs`, `src/terminal/paste.rs`, `i18n/{en,zh-hans}.toml`.

## Open questions for maintainer sign-off

1. **UI representation in Launcher and Mission setup (`needs-design`):** Combined runtime entries (`Codex`, `Codex (WSL2 · Ubuntu)`) directly in the agent picker vs. a compact secondary `Environment: Windows | WSL2 (Ubuntu)` selector when an eligible agent is highlighted.
2. **CLI flag surface (`needs-design`):** Whether `runner chat start` and `runner mission add-role` should accept `--target wsl` on Windows in `v1` or remain UI-only initially.
3. **Antigravity CLI timing:** Confirming `v1` covers three of the four first-class runtimes (**Codex**, **Claude Code**, **pi**) first, leaving the fourth first-class runtime (**Antigravity CLI**) to `v2` alongside community runtimes.

## Guide pages affected

Implementation PRs that ship user-visible WSL2 controls update both English and `zh-CN` guide pages together (`python3 script/check-guide-translations.py`):

- `docs/guide/getting-started/install.md` and `docs/guide/zh-CN/getting-started/install.md` — replace the "On Windows, agents run natively without WSL" note with native-default + optional WSL2 default-distro setup and interop requirements.
- `docs/guide/reference/supported-agents.md` and `docs/guide/zh-CN/reference/supported-agents.md` — document WSL2 support for Codex, Claude Code, and pi, cached Settings discovery, and WSL2 hook/status mechanics.
- `docs/guide/concepts/sessions.md` and `docs/guide/guides/troubleshooting.md` (plus `zh-CN` mirrors) — document pinned per-session execution targets, external `wsl --shutdown` interruption & explicit resume, and WSL1 / `interop.enabled=false` / `nvm` `PATH` diagnostics.

## Implementation steps

0. **Step 0 — Windows 11 + WSL2 hardware spike (gate before Steps 1–4):**
   - Verify five empirical behaviors on a real Windows 11 + WSL2 Ubuntu host (including Chinese display language / CJK + space paths):
     1. `HKCU\…\Lxss` registry fields + `WSL_UTF8=1 wsl.exe -l --running -q` accuracy on localized Windows without waking a `Stopped` distro.
     2. Per-session `bin/runner` wrapper (`WSLENV` + `RUNNER_WSL_DISTRO`) → `runner.exe` (`PathBuf` translation + NTFS `events.ndjson` append + named pipe) round trip for `msg post`, `msg read`, and `mission feed`.
     3. One-shot `Claude Code` `runner hook report` + polling `\\wsl.localhost` `TranscriptTail`, plus persistent `runner.exe hook serve` stdio latency for `Codex` and `pi` (`editor_draft` well under 250 ms).
     4. Whether `ClosePseudoConsole` (closing the ConPTY master) delivers `SIGHUP` to the Linux foreground process group inside WSL2, paired with explicit `-<pgid>` `HUP` → `KILL` cleanup for backgrounded children, and `wsl --terminate <distro>` interruption without auto-replay.
     5. Confirm `notify::RecommendedWatcher` (`ReadDirectoryChangesW`) behavior on `\\wsl.localhost\<distro>\…` and measure `wsl.exe -d <distro> -- git status` / `git diff` latency for `Files` and `Changes`.
1. **Step 1 — `ExecutionTarget`, `LaunchDefinitionRow` v2, and `Lxss` discovery (`runner-core`, `runner-daemon`):**
   - Add `ExecutionTarget` (`user: String`), `LaunchDefinitionRow` `version: 2` for WSL2 rows, and resilient `Unsupported { version }` list decoding in `repo/session.rs`; implement `wsl_paths.rs` and `crates/runner-daemon/src/wsl/` (`Lxss` registry reader, `WSL_UTF8=1 wsl -l --running -q`, login-shell `PATH` probe + `_app_state` LKG cache).
2. **Step 2 — ConPTY `wsl.exe` spawn, `bootstrap.sh` + `pgid` stop, `WSLENV` wrapper, and `runner.exe` path translation (`runner-daemon`, `runner-cli`):**
   - Wire `ExecutionTarget::Wsl2` through `launch.rs`, `pty_runtime.rs` (non-waking graceful `-<pgid>` kill before `terminate_session_job`), `cli_install.rs`, and `runner-cli` (`RUNNER_WSL_DISTRO` `PathBuf` translation + `wsl_forwarded_env_keys()`).
3. **Step 3 — First-class runtime adapters (`Codex`, `Claude Code`, `pi`) and WSL `Files`/`Changes` (`runner-daemon`, `runner-cli`):**
   - Adapt `<wsl_home>` trust/config/transcripts/fork across `codex`, `claude_code`, and `pi`; extend `crates/runner-cli/src/hook.rs` `Command::Serve` for `pi` `runner-status.ts` persistent stdio; add in-distro `git` + non-waking poll watching in `crates/runner-daemon/src/files/`.
4. **Step 4 — Windows UI surfaces and bilingual guide updates (`runner-app`, `docs/guide/`):**
   - After `988-wsl-agent-execution.pen` sign-off, implement Windows Launcher / mission slot WSL2 selection, session `WSL2 · <distro>` indicator, **Settings → Agents** cached WSL2 status + **Refresh**, localized strings, and EN/`zh-CN` guide updates.

## Verification

### Automated

- **Persistence & list resilience (`runner-daemon`, all platforms):**
  - `Native` rows write `LaunchDefinitionRow` `version: 1` (identical to existing goldens); `Wsl2 { distro: "Ubuntu", user: "alice" }` rows write `version: 2` and survive `session_resume`, `session_fork`, and mission `Restart slot` unchanged even when mocked default distro/user changes.
  - Inserting a synthetic `version: 99` row into `sessions` leaves `list_recent_direct`, `list_archived_direct`, `list_for_mission`, and `roster_rows_for_mission` succeeding for all other rows while `session_resume` and `session_fork` cleanly reject only the `version: 99` row.
- **Discovery, `WSLENV`, and Rust-side CLI path translation (`runner-core`, `runner-daemon`, `runner-cli`, all platforms):**
  - Mocked `Lxss` registry snapshots (missing key, WSL1 `Version = 1`, `Flags` interop bit off, multiple distros with `DefaultDistribution` GUID) + `wsl -l --running -q` UTF-8 output parsing across non-ASCII distro names.
  - Exhaustive check that `wsl_forwarded_env_keys()` covers `SESSION_ID_ENV`, all `hook::*_ENV` constants, mission bus vars, and `RUNNER_WSL_DISTRO`, while excluding `SESSION_CLI_ENV`.
  - `runner-cli` `PathBuf` translation under `RUNNER_WSL_DISTRO=Ubuntu`: translates `--cwd /home/alice/repo` and `--task-file /tmp/t.md` (leaving `--task-file -` alone), translates custom automount paths (`/c/Users/孙继瑞/My Repo`), rejects cross-distro UNC paths, and leaves `runner msg post` / `ask` message text completely untouched.
- **Adapters & `files/` WSL git (`runner-daemon`):**
  - WSL2 `resolve_role_executable` succeeding when a CLI exists only in WSL2 (and ignoring host-Windows `runtime_overrides`); Codex `mcp_servers.runner_hooks` preserving `WSLENV` across `env_vars` scrubbing; `conversation_exists` and `RolloutScan` matching `<linux_cwd>` slugs (`-mnt-d-…` / `--home-alice-…`) under `<wsl_home>`; host `ClaudeCode` `AccountService` bypassed (`claude_account: None`) on WSL2 spawns; Linux `transcript_path` → `\\wsl.localhost\<distro>\…` mapping; `files::Git` Linux→UNC `rev_parse` and `worktrees` rewriting; and `watch.rs` skipping poll cycles when `<distro>` is absent from `--running -q`.
- **Gates:** `make verify` / Windows CI equivalents (`cargo clippy --locked --workspace --all-targets --profile ci -- -D warnings`, `cargo test --locked --workspace`, `cargo fmt --all -- --check`, `git diff --check`, and `python3 script/check-guide-translations.py`), plus `cargo nextest run --stress-count 20` on new process-stop and `files/watch` polling tests.

### Live checks

Selected per `AGENTS.md` Test Scope on a native Windows 11 x64 host with WSL2 (including localized Windows display language verification), recorded in `docs/tests/runs/988-wsl-agent-execution-win.md`:

| Check | Platform | Why |
| --- | --- | --- |
| **RT-LIFE-01 / 05 / 07 / 08** (`codex`, `claude-code`, `pi` on `WSL2`) | `win` | Verifies fresh WSL2 chat spawn, OSC 7501 status, Escape interrupt reconciliation via UNC-polled transcripts, stop/resume into pinned `(distro, user)`, and `/new` or `/clear` rekeying. |
| **RT-START-01** (`codex`, `claude-code`, `pi` on `WSL2`) | `win` | Verifies unattended first-turn delivery and `<wsl_home>` folder-trust seeding in both a Windows folder (`C:\tmp\smoke 空格 中文`) and a native WSL2 folder (`/tmp/smoke 空格 中文`). |
| **MIS-MSG-01 & MIS-DRAFT-01 / 04** (mixed Windows + WSL2 crew) | `win` | Verifies `RUNNER_SESSION_ID` / `RUNNER_HOOK_ENDPOINT` forwarding via `WSLENV`, `msg post`/`read`, `UserPromptSubmit`/`input` confirmation, and `pi` `editor_draft` hold over `runner.exe hook serve`. |
| **#988 Stopped distro cold-start & non-waking Settings/Files** (feature-specific) | `win` | With `<distro>` `Stopped`, open **Settings → Agents** and keep a WSL-rooted **Files** panel open; confirm `wsl -l --running -q` stays empty (never cold-booted), then start a WSL2 chat and confirm on-demand boot succeeds. |
| **#988 Graceful `-<pgid>` stop & `wsl --terminate` interruption** (feature-specific) | `win` | Run an unrelated `sleep 300` in a separate WSL shell alongside a Runner WSL2 agent running a tool subshell; click **Stop** in Runner and verify both the agent and its tool child exit cleanly before Job termination while `sleep 300` survives; then run `wsl --terminate <distro>` on a live session and verify Runner marks it interrupted/stopped without auto-replaying the prompt, and stopping an already-stopped distro session does not boot WSL. |
| **#988 Pre-flight diagnostics & native regression** (feature-specific) | `win` | Verify clear non-fallback errors for missing CLI in WSL, `interop.enabled=false`, and WSL1; verify native Windows `Codex` / `Claude Code` / `pi` sessions still write `version: 1` and run unchanged. |
| **WS-FILES-01 / WS-CHANGES-01** (WSL2-hosted project `\\wsl.localhost\<distro>\…`) | `win` | Open a Git repo inside `/home/<user>/…` in **Files** and **Changes**: verify zero `dubious ownership` error, fast status/diff rendering (`Uncommitted`, `Branch`, `Commit`, and untracked `--no-index` diff), and poll-driven live refresh when the WSL2 agent edits and commits files. |
