# Generic declarative runtime adapter for baseline agent support

Tracking issue: [#1527](https://github.com/yicheng47/runner/issues/1527). Sub-issues: [#1545](https://github.com/yicheng47/runner/issues/1545) (Devin CLI), [#1605](https://github.com/yicheng47/runner/issues/1605) (oh-my-pi), [#1606](https://github.com/yicheng47/runner/issues/1606) (Qoder CLI). Related: [#1602](https://github.com/yicheng47/runner/issues/1602) (native `system_prompt` channels), [#1051](https://github.com/yicheng47/runner/issues/1051) (OSC 7501 program status).

Code references are to `main` at `b527fd1b` (2026-12-06).

## Motivation

Adding a curated CLI coding agent to Runner currently requires a dedicated Rust adapter under `crates/runner-daemon/src/runtimes/` and per-runtime wiring across `runner-core`, `runner-daemon`, `runner-cli`, and `runner-app`. For example, the community Devin CLI pull request ([#1550](https://github.com/yicheng47/runner/pull/1550)) touches 55 files (+2,958 / -69 lines) across all four crates and 14 golden expectation files just to support one non-first-tier CLI.

That per-runtime tax existed because status tracking and coordination used to depend on vendor-specific hooks and transcript parsers. Two foundations now make baseline integration runtime-agnostic:

- **Mission coordination is CLI-driven:** per-slot `runner` PATH shims, `RUNNER_*` environment variables, `SESSION_ID_ENV`, and `SESSION_CLI_ENV` let any agent capable of running shell commands participate in missions with zero hooks and no MCP registration.
- **Status already has a generic two-tier path:** `runner-terminal` parses OSC 7501 ([#861](https://github.com/yicheng47/runner/issues/861), [#1051](https://github.com/yicheng47/runner/issues/1051)) on every PTY and falls back cleanly to `IdleDetector` silence activity, `StartupDelivery`'s output-settle gate, and screen-based `InputProbe` delivery checks when OSC 7501 is absent.

Runner will continue to curate and list every supported agent — users choose from Runner's catalog rather than authoring arbitrary custom runtimes — while backing every new runtime with a single generic, declarative `RuntimeAdapter` implementation that forms a third support tier, **Baseline** (decision 6).

## Decisions

Settled with Jason on 2026-12-06 (recorded on [#1527](https://github.com/yicheng47/runner/issues/1527)):

1. **Curated list only, no user-defined runtimes.** Supported agents remain entries on `runner_core::Runtime`. There is no custom-runtime CRUD editor in Settings → Agents, no dynamic custom slug engine, and no TOML runtime import/export.
2. **Relax `P0.7` resume to optional for baseline runtimes; do not adopt OSC 7577.**
   - **Why OSC 7577 (Superlogical/Rex Program Resume Protocol) is out:** OSC 7577 passes executable `argv` over PTY output authenticated by an `OSC7577_TOKEN` environment variable. Any tool or subshell spawned by an agent inherits that token unless scrubbed before every child exec, introducing flag-smuggling risk (for example injecting bypass flags into an attended chat, violating Runner's permission-stripping invariant from `328545ff`). Adoption across long-tail CLIs is also narrow, Runner already owns launch `argv` composition and only wants an opaque conversation key, and OSC 7577's `clear=1` targets daemon crash/reboot auto-restore rather than Runner's explicit Stop → Resume workflow.
   - **Baseline resume contract:** Declarative runtimes support zero-hook caller-assigned resume (`SessionId` or `SessionFile`) when the CLI safely accepts a Runner-assigned key, and allow `ResumeStrategy::None` as an honest fallback. Sessions without a saved conversation key remain unresumable (`resumable = false`, skipped by `resume_on_launch`) and display clear UI copy stating that restarting starts a fresh process instead of restoring history.
3. **Folder-trust dialogs.** Do not build generic config-file trust seeding. Document "approve folder trust once in a normal session, or supply the CLI's trust/bypass flag" for baseline runtimes that show a workspace trust prompt.
4. **OSC 7501 root scoping.** Each declarative spec may declare an explicit `osc_app: Option<&'static str>`. When omitted (`None`), `SessionModel` latches the first root (`id.is_empty()`) OSC 7501 `app` name observed on that spawn generation so nested subshells or child tools cannot hijack root status. Child `id=` records never alter root status, unread badges, or crew delivery.
5. **Existing bespoke community adapters stay untouched in v1.** Keep `copilot`, `cursor`, `grok`, `opencode`, and `trae` on their shipped adapters. Use the generic adapter for new curated baseline runtimes ([#1545](https://github.com/yicheng47/runner/issues/1545), [#1605](https://github.com/yicheng47/runner/issues/1605), [#1606](https://github.com/yicheng47/runner/issues/1606), and future additions).
6. **Three support tiers on one promotion ladder** (Jason, 2026-12-10, replacing the 2026-12-06 decision to keep two tiers). A runtime's tier says which adapter backs it and how much Runner commits to keeping it working:
   - **First-tier**: Claude Code, Codex, Antigravity CLI and pi. Dedicated adapters; actively developed, live-tested before releases and kept current against upstream CLI changes.
   - **Community-supported**: Grok Build, GitHub Copilot CLI, Cursor, OpenCode v2 and TRAE CLI 2.0. Dedicated adapters, maintained on a best-effort basis through community issues and pull requests.
   - **Baseline**: every runtime backed by `GenericAdapter`, starting with Devin ([#1545](https://github.com/yicheng47/runner/issues/1545)), oh-my-pi ([#1605](https://github.com/yicheng47/runner/issues/1605)) and Qoder ([#1606](https://github.com/yicheng47/runner/issues/1606)). Chats and missions work with zero hooks; usage, accounts, MCP editing, native fork, in-app updates and live model discovery stay off, and resume depends on the spec's `ResumeStrategy`.

   Every new runtime enters at Baseline. It is promoted to Community-supported, and gets a dedicated adapter, when real usage outgrows the generic adapter, such as users asking for conversation resume, live status or a model list the declarative spec cannot provide. Promotion to First-tier is a separate commitment to test the runtime before every release. The install heartbeat's `active_runtimes` ([#1341](https://github.com/yicheng47/runner/issues/1341)) is the usage signal, so each Baseline runtime's PR adds its key to `ALLOWED_RUNTIMES` in `crates/runner-daemon/src/telemetry.rs` and to `RUNTIMES` in `runner-web`'s `worker/heartbeat.ts`. The Worker rejects a whole heartbeat that names an unknown runtime, so its change deploys before the Runner change merges; both the daemon (`.take(10)`) and the Worker cap the array at 10 keys and Runner already sends up to 9, so the second Baseline runtime also raises both caps. User documentation names all three tiers once the first Baseline runtime ships (see [Guide and architecture pages](#guide-and-architecture-pages)).

## Scope

### In scope

1. **Declarative runtime schema in `runner-core`** (`DeclarativeRuntimeSpec` and supporting value enums) describing identity, default launch args/env, first-turn delivery, optional system-prompt delivery, mission permissions, model/effort flags, optional zero-hook resume, skills roots, OSC 7501 policy, and UI fallback metadata.
2. **Single generic adapter in `runner-daemon`** (`crates/runner-daemon/src/runtimes/generic.rs`, `GenericAdapter(&'static DeclarativeRuntimeSpec)` implementing `RuntimeAdapter`) plus a static lookup `declarative_spec(Runtime) -> Option<&'static DeclarativeRuntimeSpec>`.
3. **Cross-platform `PtyPaste` first-turn delivery** generalizing Windows' existing `pending_first_turn` (`TuiReadiness` + bracketed paste + confirmed Enter retry loop) to Unix so CLIs without interactive prompt argv flags work identically on macOS, Linux, and Windows.
4. **OSC 7501 `LatchFirst` root-app scoping** in `crates/runner-daemon/src/session/state/mod.rs` and `StatusSemantics` so baseline CLIs that emit OSC 7501 automatically promote to authoritative status without hardcoding or risking subshell hijacking, while non-OSC CLIs fall back seamlessly to silence activity and startup output-settle delivery.
5. **Caller-assigned `SessionFile` resume lifecycle** (`ResumeContext`, `ProbeContext.app_data_dir`, session-file path validation, and cleanup on session delete / daemon startup sweep).
6. **Low-boilerplate registration across `runner-core`, `runner-daemon`, and `runner-app`** so adding a listed baseline runtime no longer requires bespoke arms in `agents/hooks.rs`, `agents/presentation.rs`, `runtime_ui.rs`, `spawn_spec.rs` preview annotator, or `custom_flags.rs`.
7. **Honest non-resumable UI copy** across both direct chats (preserving `chat_lifecycle::ended_subtitle`) and mission stopped/paused overlays (`crates/runner-app/src/surfaces/mission_workspace/terminal_pane.rs`).
8. **Adapter contract documentation** updating `docs/arch/runtime-integration.md` to describe the three support tiers and the promotion ladder (decision 6), and to document the **generic baseline adapter** behind the Baseline tier with its relaxed P0.7 / folder-trust / zero-hooks contract.
9. **oh-my-pi (`omp`) as the first production preset** ([#1605](https://github.com/yicheng47/runner/issues/1605); Jason, 2026-12-10), so the generic adapter lands with a real CLI and its live QA exercises one end to end: the `Runtime::Omp` variant, its `DeclarativeRuntimeSpec`, an icon, `omp` in the install heartbeat's `ALLOWED_RUNTIMES` (after `runner-web` accepts it, per decision 6), and the Baseline tier with omp in the user docs.

### Out of scope

- User-defined / custom arbitrary agents, dynamic runtime slugs outside `Runtime`, or TOML runtime import/export.
- OSC 7577 (Program Resume Protocol) parsing or token injection.
- Generic config-file folder-trust seeding.
- Migrating shipped first-tier (`claude-code`, `codex`, `antigravity`, `pi`) or bespoke community (`copilot`, `cursor`, `grok`, `opencode`, `trae`) adapters onto `GenericAdapter`.
- Usage/quota polling, multi-account management, MCP config editing, native chat fork, live model discovery parsers, and in-app updaters for generic runtimes (all remain unsupported no-ops).
- Adding Devin (#1545) or Qoder (#1606); each lands in its own focused follow-up slice after live-probing its current CLI binary (see [Sub-issue preset rollout](#7-sub-issue-preset-rollout-1545-1605-1606)). oh-my-pi (#1605) is in scope (item 9).

## Design

### 1. Declarative schema (`crates/runner-core/src/protocol/runtime_declarative.rs`)

Keep the declarative specification as plain `'static` data in `runner-core` so both `runner-daemon` and `runner-app` read one source of truth without duplicating metadata tables.

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstTurnDelivery {
    /// Trailing positional argument: `<cmd> ... <body>`
    Positional,
    /// Trailing positional separated by `--`: `<cmd> ... -- <body>`
    DoubleDash,
    /// Flag + value: `<cmd> ... <flag> <body>` (e.g. `-i`, `--prompt`)
    Flag(&'static str),
    /// No argv prompt; deliver via cross-platform post-startup PTY paste.
    PtyPaste,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemPromptDelivery {
    /// Fold persona + crew notes + mission goal into `first_turn`.
    None,
    /// Pass Runner's managed `session-prompts/<id>.md` path via `<flag> <path>`.
    FileFlag(&'static str),
    /// Pass inline prompt text via `<flag> <text>` when within argv limits,
    /// falling back to `first_turn` if oversized or under a Windows `.cmd` shim.
    InlineFlag(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeStrategy {
    /// No conversation key is persisted; stopped rows start fresh honestly.
    None,
    /// Caller-assigned UUID passed on fresh spawn (`create_flag`) and resume
    /// (`resume_flag`). Set `create_flag == resume_flag` when one flag handles
    /// both (e.g. `--session-id`).
    SessionId {
        create_flag: &'static str,
        resume_flag: &'static str,
        prepend: bool,
    },
    /// Caller-assigned Runner-owned file under
    /// `<app_data_dir>/runtime-sessions/<runtime_key>/<uuid>.<extension>`.
    SessionFile {
        flag: &'static str,
        extension: &'static str,
        prepend: bool,
        reuse_missing_key: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Osc7501Policy {
    /// Pin root reports to one `app` value, or `None` to latch the first root
    /// `app` observed on each spawn generation.
    pub root_app: Option<&'static str>,
    /// Treat root `working -> idle` (without `done`) as completed turn.
    pub idle_completes: bool,
    /// Reconcile Esc/Ctrl+C mid-turn followed by `idle` into `Interrupted`.
    pub cancel_interrupt: bool,
    /// Ignore child `id=` records for background-task detail text.
    pub suppress_child_tasks: bool,
}

pub struct DeclarativeRuntimeSpec {
    pub runtime: Runtime,
    pub display_name: &'static str,
    pub command: &'static str,
    pub description: &'static str,
    pub install_url: &'static str,
    pub default_enabled: bool,
    pub default_args: &'static [&'static str],
    pub default_env: &'static [(&'static str, &'static str)],
    pub strip_role_value_flags: &'static [&'static str],
    pub first_turn: FirstTurnDelivery,
    pub system_prompt: SystemPromptDelivery,
    pub permissions: &'static Permissions,
    pub mission_dir_flag: Option<&'static str>,
    pub model_flag: Option<&'static str>,
    pub effort_flag: Option<&'static str>,
    pub effort_lowercase: bool,
    pub effort_needs_launch_model: bool,
    pub static_models: &'static [(&'static str, &'static str)],
    pub static_efforts: &'static [&'static str],
    pub resume: ResumeStrategy,
    pub skills_dirs: &'static [&'static str],
    pub managed_skill_root: Option<&'static str>,
    pub osc_7501: Osc7501Policy,
    pub title_decorations: &'static [&'static str],
    pub custom_flags_placeholder: &'static str,
    pub icon: &'static str,
    pub min_version: Option<&'static str>,
    pub update_args: &'static [&'static str],
    pub npm_package: Option<&'static str>,
}
```

Design notes on the schema:

- **`Permissions` reuse:** Generic specs reuse `runner_core::protocol::runtime_metadata::Permissions` directly with a static `mission_bypass: Some(&[...])`, `strip_flags: &[...]`, and `offered: &[]` (no per-role permission-mode dropdown unless a runtime explicitly declares modes). Direct chats strip `strip_flags` unconditionally via `Permissions::strip`, preserving `328545ff`; missions append `mission_bypass`.
- **`RuntimeCapabilities` & catalog:** Add `#[serde(default = "default_true")] pub supports_resume: bool` and `#[serde(default)] pub generic_baseline: bool` to `RuntimeCapabilities` (and `RuntimeCatalogEntry` via `RuntimeCatalog::capabilities`, preserving wire compatibility with existing clients and companion apps). For declarative runtimes, `supports_resume = !matches!(spec.resume, ResumeStrategy::None)` and `generic_baseline = true`; all optional capabilities (`usage`, `global_skill_toggle`, `codex_speed`, `native_fork`) default to `false`.
- **`SystemPromptDelivery` alignment with #1602:** Extend `PromptChannels` (`crates/runner-daemon/src/runtimes/mod.rs`) with `system_prompt_flag: Option<&'static str>` and `system_prompt_inline: bool`, implement `RuntimeAdapter::system_prompt_args`, and add `system_prompt_body: Option<&'a str>` to `LaunchContext`. For `SystemPromptDelivery::FileFlag(flag)`, `GenericAdapter` writes generation-scoped `session-prompts/<session>-<generation>.md` via the existing `session::system_prompt` lifecycle and emits `[flag, path]`. For `SystemPromptDelivery::InlineFlag(flag)`, `GenericAdapter` emits `[flag, body]` when `body.len() <= FIRST_TURN_ARGV_MAX_BYTES` and not running behind an unwrapped Windows `.cmd` batch shim, otherwise folds it into `first_turn` so long personas never hit `CreateProcess` argv limits.
- **Registry lookup:** Expose `pub fn declarative_spec(runtime: Runtime) -> Option<&'static DeclarativeRuntimeSpec>` in `runner-core`. For any runtime where `declarative_spec(runtime)` returns `Some(spec)`, `Runtime::display_name()`, `Runtime::command()`, `Runtime::managed_skill_root()`, `runtime_metadata::catalog_for()`, `RuntimeMetadata::permissions()`, and `session_title::decoration()` read from `spec` automatically.

### 2. Generic adapter (`crates/runner-daemon/src/runtimes/generic.rs`)

`pub struct GenericAdapter(pub &'static DeclarativeRuntimeSpec);` implements `RuntimeAdapter`:

- **`status_semantics()`:**
  ```rust
  StatusSemantics {
      program_status_authority: true,
      program_status_root_filter: match self.0.osc_7501.root_app {
          Some(app) => ProgramStatusRootFilter::Fixed(app),
          None => ProgramStatusRootFilter::LatchFirst,
      },
      program_status_idle_completes: self.0.osc_7501.idle_completes,
      program_status_cancel_interrupt: self.0.osc_7501.cancel_interrupt,
      program_status_suppress_child_tasks: self.0.osc_7501.suppress_child_tasks,
      ..Default::default()
  }
  ```
- **`terminal_adapter(_)`:** Always returns `Some(Box::new(ProgramStatusTerminal::default()))` so recognized OSC 7501 sequences never count as raw byte activity, while all ordinary bytes flow through `IdleDetector` unchanged when a CLI emits no OSC 7501.
- **`startup_delivery_waits_for_program_status(_)`:** Returns `false` (matching `Antigravity` and `Trae`). A baseline CLI may emit no OSC 7501 at all, or emit none until its first turn, so `StartupDelivery` must settle via output grace (`STARTUP_OUTPUT_GRACE` + `DEFAULT_IDLE_THRESHOLD`) when silent and promote deterministically via `StartupDelivery::observation()` as soon as any OSC 7501 report arrives.
- **`status_hooks()`:** Always returns `None`.
- **`launch_env()`:** Returns `self.0.default_env`.
- **`launch_role_args(args)`:** Strips any flags listed in `self.0.strip_role_value_flags` (both `--flag value` and `--flag=value` forms) plus `model_flag` / `effort_flag` when overridden so role args never conflict with `default_args` or launch overrides.
- **`first_turn_argv(body)` & `delivers_first_turn_via_paste()`:**
  - `Positional` → `positional_first_turn(body)`
  - `DoubleDash` → `prefixed_first_turn("--", body)`
  - `Flag(flag)` → `prefixed_first_turn(flag, body)`
  - `PtyPaste` → `Vec::new()`, and `delivers_first_turn_via_paste()` returns `true`
- **`model_effort_args(model, effort)`:** Emits `[model_flag, model]` and `[effort_flag, effort]` (lowercasing effort when `effort_lowercase` is true; omitting effort when `effort_needs_launch_model` is true and no model is supplied).
- **`mission_dir_args(dir)`:** Emits `[flag, dir]` when `self.0.mission_dir_flag` is `Some(flag)`.
- **`launch_args(ctx)`:** Emits `default_args`, then `model_effort_args`, then `system_prompt` args (when configured), then `first_turn_argv` when `!ctx.resuming`.
- **`skills()`:** Returns `SkillSupport { roots: self.0.skills_dirs, ..Default::default() }` (read/edit catalog, no global toggle).
- **`prompt_channels()`:** Sets `system_prompt = !matches!(self.0.system_prompt, SystemPromptDelivery::None)` and `resend_persona_on_fresh = true` so fresh restarts of direct chats and mission slots always re-deliver role instructions.
- **`probe_uses_shell_env()`:** Returns `true`.
- **Unsupported P1/P2 hooks:** `usage()`, `accounts()`, `mcp()`, `model_discovery()`, `fork_plan()`, `materialize_fork()`, `seed_trust()`, `latest_manifest_url()` all keep their `RuntimeAdapter` no-op defaults.

`crates/runner-daemon/src/runtimes/mod.rs` selects `GenericAdapter` automatically for any `Runtime` backed by `declarative_spec(runtime)` via a static adapter table so `adapter(runtime)` still returns `&'static dyn RuntimeAdapter` with zero heap allocation.

### 3. Cross-platform `PtyPaste` first-turn delivery

Today, `queue_windows_batch_first_turn` (`crates/runner-daemon/src/session/manager/capture.rs:119-150`) and `deliver_windows_batch_first_turn` / `deliver_windows_batch_first_turn_loop` (`crates/runner-daemon/src/session/manager/output.rs:575-715`) are compiled only under `#[cfg(windows)]` and gated on `is_windows_batch(&role.command)`. Their mechanism — `TuiReadiness` watching PTY output for `\x1b[?2004h`, `\x1b[?1049h`, or `\x1b[?47h` with a bounded deadline, writing a bracketed paste (`\x1b[200~…\x1b[201~` when bracketed paste mode was seen), and running a `delivery_gate`-serialized Enter + confirmation retry loop that aborts immediately if the human types or `needs_you()` activates — is already OS-agnostic.

Changes:

1. Remove `#[cfg(windows)]` from `PendingFirstTurn`, `queue_windows_batch_first_turn` (rename to `queue_pending_first_turn`), `deliver_windows_batch_first_turn` (rename to `deliver_pending_first_turn`), `deliver_windows_batch_first_turn_loop` (rename to `deliver_pending_first_turn_loop`), and the test timing/worker hooks on `SessionManager`.
2. Add `fn delivers_first_turn_via_paste(&self) -> bool { false }` on `RuntimeAdapter`.
3. Trigger `queue_pending_first_turn` in `direct_spawn.rs`, `mission_spawn.rs`, and `resume.rs` whenever `!first_turn_delivered_via_argv && !plan.resuming && !is_shell` and either:
   - `adapter.delivers_first_turn_via_paste()` is `true`, or
   - `cfg!(windows) && crate::session::launch::is_windows_batch(&role.command)` (preserving exact existing Windows `.cmd`/`.bat` behavior).
4. In `deliver_pending_first_turn_loop`, confirm turn start via `s.turn_started` (which OSC 7501 `working` sets) **or** baseline activity transition / screen-based `InputProbe` confirmation (for non-OSC baseline CLIs, avoid looping Enter blindly once the prompt has cleared from the input rows or byte-activity `Busy` began after our Enter write). Keep the 30-second cap and abort immediately on human input (`delivery_gate` ticket/generation change), `needs_you()`, or session stop.
5. Keep `windows_batch.rs` tests passing unchanged on Windows and add cross-platform Unix+Windows tests for `FirstTurnDelivery::PtyPaste` (TUI readiness paste, non-TUI timeout fallback, human-input preemption, OSC 7501 confirmation, and non-OSC baseline confirmation).

### 4. OSC 7501 `LatchFirst` root-app scoping

Currently `StatusSemantics::program_status_root_app` and `SessionModel::program_status_root_app` hold `Option<&'static str>` (`crates/runner-daemon/src/runtimes/status.rs:33`, `crates/runner-daemon/src/session/state/mod.rs:355,625-706`). When `None`, `SessionModel` falls back to `update.current`, which lets any child record or nested tool overwrite root status.

Replace `Option<&'static str>` with:

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProgramStatusRootFilter {
    /// Existing unscoped behavior (used by passive shell tabs and Antigravity).
    #[default]
    Any,
    /// Pin root status to one known `app` value (Codex, Claude Code, pi, Grok,
    /// OpenCode, TRAE, or a declarative spec with explicit `osc_app`).
    Fixed(&'static str),
    /// Latch the first root (`id.is_empty()`) non-Clear report's `app` on this
    /// spawn generation, then filter identically to `Fixed(&latched)`.
    LatchFirst,
}
```

Exact `SessionModel` rules for `LatchFirst` (storing `program_status_latched_app: Option<String>` on `SessionModel`, reset on spawn/rebind):

- Before a root `app` is latched:
  - A child record (`!trigger.id.is_empty()`) is ignored (cannot latch or alter root status).
  - A root `State::Clear` is applied normally without latching.
  - A root non-`Clear` record with `app: Some(name)` latches `program_status_latched_app = Some(name.to_owned())` and applies the report.
  - A root non-`Clear` record with `app: None` applies as a root report without latching (so an OSC 7501 CLI that omits `app=` still works, while a subsequent root `app=` latches normally).
- Once `program_status_latched_app` is `Some(latched)`:
  - Filtering runs the exact same code path as `Fixed(latched.as_str())`: foreign root/child reports are ignored, same-app child `id=` records only update `background_tasks` (or are suppressed when `program_status_suppress_child_tasks` is true), and `State::Clear` from the latched app or unscoped `app: None` clears active turn/children **without dropping the latch** (so a post-`/clear` subshell cannot hijack the session).
- On session restart/respawn (`create_terminal_from_binding` / `SessionEvent::Spawned`), `program_status_latched_app` resets to `None`.
- When a generic runtime never emits OSC 7501, `self.status.observation.program_status` stays `None` and `IdleDetector` baseline activity + `StartupDelivery` output-settle operate identically to `Cursor`.

### 5. Caller-assigned `ResumeContext` and `SessionFile` lifecycle

`RuntimeAdapter::resume_plan(&self, prior_key: Option<&str>)` currently has no access to `app_data_dir` or `session_id`. To support `ResumeStrategy::SessionFile` without breaking existing adapters:

1. Add:
   ```rust
   pub struct ResumeContext<'a> {
       pub app_data_dir: &'a Path,
       pub session_id: &'a str,
       pub prior_key: Option<&'a str>,
   }
   ```
   and a default method on `RuntimeAdapter`:
   ```rust
   fn resume_plan_in(&self, ctx: &ResumeContext<'_>) -> ResumePlan {
       self.resume_plan(ctx.prior_key)
   }
   ```
   Update `direct_spawn.rs`, `mission_spawn.rs`, `resume.rs`, `spawn_spec.rs` (`compose_preview_args`), and `custom_flags.rs` to call `resume_plan_in`. Existing adapters remain untouched.
2. Add `pub app_data_dir: Option<&'a Path>` to `ProbeContext<'a>` (`crates/runner-daemon/src/runtimes/mod.rs:140`) and populate it in `resume.rs` (`conversation_exists` probe).
3. `GenericAdapter` resume behavior:
   - **`ResumeStrategy::None`:** `resume_plan_in` returns `ResumePlan::fresh()` (`assigned_key: None`, `resuming: false`); `conversation_exists` returns `None`. Rows keep `agent_session_key = NULL` (`resumable = false`). `resume_on_launch` skips them automatically (`repo/session.rs`); manual Resume starts a fresh process and re-delivers the role persona / mission brief (`resend_persona_on_fresh: true`).
   - **`ResumeStrategy::SessionId { create_flag, resume_flag, prepend }`:** Validates `prior_key` with `is_uuid(key)`. When valid, emits `[resume_flag, key]` with `resuming: true`; when absent/invalid, generates `Uuid::new_v4()` and emits `[create_flag, id]` with `resuming: false, assigned_key: Some(id)`. `conversation_exists` returns `None` (no vendor-specific transcript layout is assumed; if a CLI rejects a deleted conversation, the user sees its output and can Restart).
   - **`ResumeStrategy::SessionFile { flag, extension, prepend, reuse_missing_key }`:** Stores a validated flat filename `<uuid>.<extension>` in `agent_session_key` (rejecting any string containing `/`, `\`, `..`, or wrong extension). Resolves the concrete path to `<app_data_dir>/runtime-sessions/<runtime_key>/<filename>`. `prepare_capture` ensures `<app_data_dir>/runtime-sessions/<runtime_key>/` exists before spawn; `conversation_exists` checks `path.is_file()` when `ProbeContext.app_data_dir` is `Some`; `missing_conversation` sets `reuse_key: reuse_missing_key, resume_on_launch: false`; `remove_capture` removes the session's file on session delete (looking up or sweeping by filename); and `cleanup_capture` sweeps files in `runtime-sessions/<runtime_key>/` that are not referenced by any `sessions.agent_session_key` row on daemon startup.

### 6. Low-boilerplate registration & UI presentation

Goal: adding a new curated baseline runtime touches only its `Runtime` variant + one `DeclarativeRuntimeSpec` entry + optional SVG icon + guide row, with zero new match arms in command preview, custom flags, hooks UI, or skills UI.

- **Settings → Agents → Hooks (`crates/runner-app/src/surfaces/settings/agents/hooks.rs`):**
  - Before matching bespoke runtimes, check `runner_core::protocol::runtime_metadata::declarative_spec(runtime)`. When `Some(spec)`, return a shared zero-hooks card (`count: 0`, `StatusSource::Osc7501Auto` displaying `Status: Terminal (OSC 7501 / activity)` or `Terminal (OSC 7501)` when `spec.osc_7501.root_app.is_some()`, icon `circle-check.svg`, title `No hooks injected`, and concise copy explaining Runner injects no hooks and uses OSC 7501 when reported by the CLI with automatic terminal-activity fallback). Add matching EN and `zh-hans` i18n keys once for all declarative runtimes.
- **Settings → Agents → Launch preview (`crates/runner-daemon/src/session/manager/spawn_spec.rs`):**
  - Teach `command_lines(...)` to recognize flags declared by `declarative_spec(runtime)` (`model_flag`, `effort_flag`, `mission_dir_flag`, `first_turn` flag, `system_prompt` flag, `resume` flags, and `permissions.strip_flags` / `mission_bypass`) so preview lines receive accurate `FromChat` / `FromRole` / `MissionFiles` / `FirstTurn` / `AlwaysInMissions` / `Always` annotations without adding runtime-specific branches.
- **Custom flags validation (`crates/runner-daemon/src/runtimes/custom_flags.rs`):**
  - When `declarative_spec(runtime)` declares `model_flag` or `effort_flag` with empty `static_models` / `static_efforts`, `sample_launch_contexts` synthesizes one placeholder `(Some("<model>"), Some("<effort>"))` sample so `reserved_flags` automatically reserves `model_flag`, `effort_flag`, `default_args`, `mission_dir_flag`, `system_prompt` flag, `first_turn` flag, `resume` flags, and permission flags.
- **Fallback presentation (`crates/runner-app/src/runtime_ui.rs`, `agents/presentation.rs`):**
  - Default `runtime_ui(runtime)` to `spec.icon` (falling back to `"message-square.svg"`), `theme::text()`, and `READ_ONLY_CAPTION` for any `declarative_spec(runtime)` entry.
  - Default `custom_flags_placeholder(runtime)` to `spec.custom_flags_placeholder` (e.g. `"--verbose"`).
- **Honest non-resumable UI copy:**
  - Direct chats: `chat_lifecycle::ended_subtitle` (`crates/runner-app/src/surfaces/chat_lifecycle.rs:68`) already returns honest copy when `!resumable` ("The PTY is closed. Resume to start a fresh agent process — there's no saved conversation to pick up from this row."). Preserve this invariant for `ResumeStrategy::None`.
  - Mission slots: update `stopped_slot_description` and `render_mission_paused_overlay` (`crates/runner-app/src/surfaces/mission_workspace/terminal_pane.rs:394-434`) to inspect `session.session.agent_session_key.is_some()` (and `catalog.capabilities.supports_resume`): when a stopped slot has no saved conversation or its runtime does not support resume, show honest copy stating that resuming starts a fresh agent process with the slot's brief rather than claiming it continues prior history. Add matching EN and `zh-hans` i18n keys.
- **Managed skill root invariant (`crates/runner-core/src/runtime.rs`):**
  - Keep `RUNNER_SKILL_ROOTS` verified by the existing unit test `runtime_wire_names_round_trip` so any new declarative runtime whose `managed_skill_root` introduces a new relative directory (or reuses `.agents/skills`) stays consistent.

### 7. Sub-issue preset rollout (#1545, #1605, #1606)

The foundation PR (#1527) builds and tests `DeclarativeRuntimeSpec` + `GenericAdapter` and ships oh-my-pi (#1605) as its first production preset, live-probed before landing. Devin and Qoder then each land as a tiny, independently live-probed preset (~30–50 lines + icon + guide row) after probing the current CLI binary on macOS (and Windows where available) per [Adding an agent runtime](../../arch/runtime-integration.md#checklist-for-a-runtime-spec):

| Sub-issue | Candidate runtime | Expected declarative mapping (to live-probe before landing) |
| --- | --- | --- |
| [#1545](https://github.com/yicheng47/runner/issues/1545) | **Devin CLI** (`devin`) | `default_args: &["--process-model", "in-process"]`, `strip_role_value_flags: &["--process-model"]`, `first_turn: DoubleDash`, `mission_bypass: &["--permission-mode", "bypass"]`, `model_flag: Some("--model")`, `resume: None` (unless a create-session-id flag exists), `skills_dirs: &[".devin/skills", ".agents/skills"]`, `osc_7501: LatchFirst` (or `Some("devin")` if verified) |
| [#1605](https://github.com/yicheng47/runner/issues/1605) | **oh-my-pi** (`omp`), **ships in this PR** | Probed on macOS against `omp/19.4.11` (2026-12-10): `default_enabled: true`, `first_turn: DoubleDash` (`--` starts the turn directly without the early composer swallowing it), `system_prompt: FileFlag("--append-system-prompt")` (reads the file path), `mission_bypass: &["--yolo"]` (runs edits and bash unattended in untrusted `/tmp`; strips `--yolo`, `--auto-approve`, `--approval-mode` in direct chats), `mission_dir_flag: Some("--add-dir")`, `model_flag: Some("--model")`, `effort_flag: Some("--thinking")` with `static_efforts` `off`/`minimal`/`low`/`medium`/`high`/`xhigh`/`max`, `resume: SessionId { create_flag: "--session-id", resume_flag: "--session-id", prepend: false }` (creates on first launch and continues across restart), `osc_7501: { root_app: Some("omp"), cancel_interrupt: true, idle_completes: false, suppress_child_tasks: false }` (root-only `app=omp` reports, `Esc` moves to `idle`, subagents emit no child `id=` records), `skills_dirs: &[".omp/agent/skills", ".agents/skills"]`, `managed_skill_root: Some(".agents/skills")`, `npm_package: None`, `min_version: Some("19.4.11")`. Probe findings folded in: `parse_version` handles the `omp/` prefix (`omp/19.4.11`), and `session_title` strips omp's `π <state-sep>` / `π:` terminal-title prefixes so unnamed cwd titles drop cleanly and generated titles stay stable across spinner frames. Full table and sources: [#1605](https://github.com/yicheng47/runner/issues/1605) |
| [#1606](https://github.com/yicheng47/runner/issues/1606) | **Qoder CLI** (`qodercli`) | `first_turn: Positional` (or `Flag("-i")`), `system_prompt` (verify `--append-system-prompt` in TUI), `mission_bypass: &["--permission-mode", "auto"]` (check for newer bypass flag), `model_flag: Some("--model")`, `resume: SessionId { create_flag: "--session-id", resume_flag: "--resume", prepend: false }`, `skills_dirs` (probe), `osc_7501: LatchFirst` |

## Guide and architecture pages

- `docs/arch/runtime-integration.md`: describe the three support tiers (**First-tier**, **Community-supported**, **Baseline**) and the promotion ladder from decision 6, with the generic baseline adapter as the mechanism behind the Baseline tier, including the relaxed P0.7 optional-resume contract, explicit non-adoption of OSC 7577, folder-trust documentation rule, and zero-hooks `GenericAdapter` workflow in **Adding a runtime**.
- `docs/guide/reference/supported-agents.md`, `docs/guide/zh-CN/reference/supported-agents.md`, `README.md` and `README.zh-CN.md`: omp ships in this PR as the first Baseline runtime, so this PR adds the **Baseline** tier to their tier paragraphs, omp to their agent lists and install notes, and an omp column to the Capabilities table that states what Baseline lacks.

## Implementation Phases

Recommended execution in a single foundation PR for **#1527** (labeled `core-review` and `risk-medium`, since it touches `session/manager/`, `session/state/`, `runtimes/`, and `runner-app` overlay copy), including the oh-my-pi preset (#1605), followed by thin per-preset PRs for #1545 and #1606:

1. **Phase 1 — Declarative schema & core metadata (`runner-core`):**
   - Add `crates/runner-core/src/protocol/runtime_declarative.rs` with `DeclarativeRuntimeSpec`, `FirstTurnDelivery`, `SystemPromptDelivery`, `ResumeStrategy`, `Osc7501Policy`, and `declarative_spec(Runtime)`.
   - Add `supports_resume` and `generic_baseline` to `RuntimeCapabilities` (`#[serde(default)]` backwards-compatible).
   - Wire `Runtime`, `runtime_metadata`, and `session_title` fallbacks to `declarative_spec`.
2. **Phase 2 — Generic adapter, `ResumeContext`, `PtyPaste`, and `LatchFirst` (`runner-daemon`):**
   - Implement `GenericAdapter` in `crates/runner-daemon/src/runtimes/generic.rs` and wire `runtimes/mod.rs`.
   - Add `ResumeContext` + `resume_plan_in` and `ProbeContext.app_data_dir`, plus `SessionFile` path validation, directory creation, and delete/startup cleanup.
   - Generalize `pending_first_turn` (`capture.rs`, `output.rs`, `direct_spawn.rs`, `mission_spawn.rs`, `resume.rs`) from `#[cfg(windows)]` batch-only to cross-platform `FirstTurnDelivery::PtyPaste`.
   - Replace `program_status_root_app: Option<&'static str>` with `ProgramStatusRootFilter` (`Any` | `Fixed` | `LatchFirst`) in `runtimes/status.rs` and `session/state/mod.rs`.
   - Generalize `spawn_spec.rs` `command_lines` and `custom_flags.rs` reserved-flag discovery for declarative specs.
3. **Phase 3 — Low-boilerplate UI, honest mission copy, and docs (`runner-app`, `docs/`):**
   - Wire automatic zero-hooks card (`agents/hooks.rs`), custom-flags placeholder (`agents/presentation.rs`), and fallback presentation (`runtime_ui.rs`) from `declarative_spec`.
   - Update mission stopped/paused overlay copy (`mission_workspace/terminal_pane.rs`) and EN / `zh-hans` i18n strings for non-resumable slots.
   - Update `docs/arch/runtime-integration.md`.
4. **Phase 4 — oh-my-pi preset (#1605) in this PR:**
   - Live-probe `omp` on macOS, add `Runtime::Omp` + its `DeclarativeRuntimeSpec` + icon + `ALLOWED_RUNTIMES` entry + EN/`zh-CN` guide and README entries, and verify in the development app.
5. **Later — Devin (#1545) and Qoder (#1606) presets** in separate PRs, the same way.

## Verification

### Automated

All existing runtime tests and catalog goldens must stay unchanged and green (confirming zero behavioral drift for all 9 shipped runtimes), plus focused new coverage using test-only `DeclarativeRuntimeSpec` fixtures:

- **`runner-core`:**
  - `RuntimeCapabilities` JSON round-trip preserves backwards compatibility when `supports_resume` / `generic_baseline` are omitted by older payloads.
  - `DeclarativeRuntimeSpec` catalog construction, permission stripping/mission bypass, and `session_title` decoration filtering.
- **`runner-daemon`:**
  - `GenericAdapter` unit matrix covering all 4 `FirstTurnDelivery` variants, all 3 `SystemPromptDelivery` variants (including inline-flag size overflow fallback and Windows `.cmd` shim fallback), `model_flag` / `effort_flag` / `effort_lowercase` / `effort_needs_launch_model`, `strip_role_value_flags`, `mission_dir_flag`, and `skills()`.
  - `ResumeStrategy` tests: `None` leaves `agent_session_key` null, is skipped by `resume_on_launch`, and replays persona/member brief on manual fresh restart; `SessionId` generates/reuses UUIDs and rejects malformed keys; `SessionFile` creates files under `<app_data_dir>/runtime-sessions/<key>/`, rejects traversal keys (`../`, `/`, `\`), probes existence via `ProbeContext.app_data_dir`, and sweeps orphans via `remove_capture` / `cleanup_capture`.
  - Cross-platform `PtyPaste` tests on Unix and Windows: TUI readiness triggers bracketed paste + Enter retry, non-TUI timeout fallback delivers cleanly, human input aborts retry loop, OSC 7501 `working` confirms submission, non-OSC baseline activity / prompt clear confirms submission, and existing `windows_batch.rs` tests pass unchanged.
  - OSC 7501 `ProgramStatusRootFilter::LatchFirst` replay tests in `session/state/tests.rs` and `session/manager/tests/program_status.rs`: first root `app` latches, foreign subshell root/child reports are ignored, same-app child `id=` updates `background_tasks` without altering root status/unread/delivery, `State::Clear` preserves the latch across `/clear`, respawn resets the latch, and non-OSC CLIs settle via silence baseline without deadlocking `StartupDelivery`.
  - `spawn_spec::command_lines` and `custom_flags::reserved_flags` tests for declarative specs with empty `static_models` / `static_efforts`.
  - Loop new async/PTY manager tests 20× via `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'`.
- **`runner-app`:**
  - Zero-hooks card rendering and EN/`zh-hans` localization for declarative specs.
  - Honest non-resumable ended-session overlay copy for both direct chats and mission stopped/paused slots.
- **Full gates:** `make verify` (`check`, `test`, `clippy`, `fmt-check`) and `git diff --check`.

### Live QA checks

Because the foundation PR changes session launch/delivery (`PtyPaste`), OSC 7501 reduction (`LatchFirst`), and mission stopped-slot UI copy, implementation runs in a **neon trio** with live macOS development-app checks by `qa` (holding `script/qa-lock`, recorded in `docs/tests/runs/1527-generic-runtime-adapter-mac.md`):

| Check | Why |
| --- | --- |
| Existing agent regression spot-check (Codex / Claude Code / pi) | Confirm `ResumeContext`, `ProgramStatusRootFilter`, and un-gated `pending_first_turn` introduce no launch, resume, or OSC 7501 status regression on shipped first-tier runtimes. |
| Mission stopped-slot & paused overlay copy | Verify non-resumable slot copy renders cleanly without clipping or broken layout in light and dark themes, and resumable slots keep their existing copy unchanged. |
| oh-my-pi (`omp`) end-to-end, on DeepSeek only (BYO-provider rule), Blocked rather than another provider if DeepSeek is not configured for omp | Launch `omp` in a direct chat and a mission in `/tmp`: verify Settings → Agents zero-hooks card & command preview, first-turn delivery (including `PtyPaste` if used), mission bus messaging (`runner msg post`), OSC 7501 or silence-baseline status transitions, and honest fresh restart / caller-assigned resume. |
