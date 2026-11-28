# Align TRAE CLI 2.0 adapter, naming, and OSC 7501 status

Tracking issue: [#1528](https://github.com/yicheng47/runner/issues/1528).

## Motivation

Runner's `trae` adapter was originally written against an internal ByteDance build (`traecli 0.200.19 (internal edition)`), leaving its catalog `description`, `install_url`, and `update_args` blank, its display name as `TRAE CLI` (indistinguishable from TRAE CLI 1.0 or internal builds), and its runtime behavior on bare terminal-activity fallback without OSC 7501 status, folder-trust seeding, terminal titles, conversation existence checks, or native fork.

ByteDance now distributes that same Codex-derived CLI publicly as **TRAE CLI 2.0** (Enterprise Flagship toB, installed via `https://trae.cn/trae-cli/install_v2.sh`, documented at `https://docs.trae.cn/cli/get-started-with-trae-cli-2`). Local probing of public `traecli 0.217.0` shows that it emits native OSC 7501 program status (`app=traecli`), supports `tui.terminal_title`, `[projects."<cwd>"]` trust in `traecli.toml`, `--add-dir`, `exec fork --json`, and a public HTTPS release manifest for `traecli update`.

Aligning the adapter brings TRAE CLI 2.0 onto Runner's hookless OSC 7501 status and updater pipeline while renaming the displayed agent to **TRAE CLI 2.0** (matching `OpenCode v2` / `"opencode"`) so users do not confuse it with TRAE CLI 1.0 or internal builds.

## Probe Evidence (`traecli 0.217.0`, 2026-11-28)

All checks below ran on macOS arm64 against public `traecli 0.217.0` installed from `https://trae.cn/trae-cli/install_v2.sh` (`traecli --version` prints `traecli 0.217.0` / `installation: public`) in isolated `/tmp` homes with no Enterprise Flagship subscription. Interactive turn behavior was verified through a local mock OpenAI Responses SSE server configured via a temporary `traecli.toml` (`wire_api = "responses"`, `requires_openai_auth = false`).

- **OSC 7501 program status**: `traecli 0.217.0` emits OSC 7501 unconditionally (no `\x1b]7501;?` probe required) with root app `app=traecli`. Verified live across three turn outcomes: normal reply emits `state=working:app=traecli` → `state=done:app=traecli` → exit `state=clear`; `Esc` cancel emits `state=working:app=traecli` → `state=idle:app=traecli` → exit `state=clear`; HTTP 400 API error emits `state=working:app=traecli` → `state=error:app=traecli` → trailing `state=idle:app=traecli` → exit `state=clear`. Binary inspection also confirms `state=blocked` with `:kind=` (`permission`, etc.), mirroring Codex's `terminal_program_status.rs`.
- **Rollout files & paths**: Bundled `traecli-guide/references/paths.md` and live runs confirm two distinct environment roots: `TRAE_HOME` (default `~/.trae`) holds `traecli.toml`, `skills/`, and `agents/`; `TRAECLI_HOME` (default `$TRAE_HOME/cli`, i.e. `~/.trae/cli`) holds `sessions/`, `archived_sessions/`, `auth.json`, `hooks.json`, and `log/`. Fresh turns write `sessions/YYYY/MM/DD/rollout-<ts>-<uuidv7>.jsonl` with Codex-compatible `session_meta` (`payload.id`).
- **Terminal title & config overrides**: `traecli exec --strict-config` (with a negative control rejecting unknown keys) and live PTY runs verified `-c check_for_update_on_startup=false` and `-c tui.terminal_title=["activity","thread-title","project-name"]` (emitting OSC 0 titles such as `<uuid> | <project>`, `⠋ <topic> | <project>`, and `<topic> | <project>`).
- **Project trust & extra dirs**: `traecli.toml` uses Codex's `[projects."<cwd>"] trust_level = "trusted"` table; `--add-dir <dir>` is accepted on the root CLI.
- **Headless fork**: `traecli exec fork <uuid> --json --skip-git-repo-check "<note>"` succeeded (`exit 0`), printed `{"type":"thread.started","thread_id":"<new-uuid>"}` as its first stdout JSON line, and wrote a new rollout file under `$TRAECLI_HOME/sessions/YYYY/MM/DD/` whose `session_meta` carries `payload.id = <new-uuid>` and `payload.forked_from_id = <source-uuid>`.
- **Release manifest & updater**: `https://lf-cdn.trae.com.cn/obj/trae-com-cn/trae-cli/v2/public/stable/latest.json` returned `{"version": "0.217.0", ...}` over HTTPS; `traecli update check` reported `Channel: public` / `Status: up to date`; `traecli update` is the built-in self-update subcommand.
- **Auth & first-run limits observed**: Official docs restrict TRAE CLI 2.0 to Enterprise Flagship (`旗舰版`); `personal_user_login` is under development (`false` by default). On a brand-new `TRAECLI_HOME` without `notices/fullscreen-default-v1`, `traecli` shows a one-time interactive fullscreen notice before the first turn; normal users clear this during interactive `traecli login` / first use. Authenticated real-model turns, `models --json` item schemas, and Windows native ConPTY execution were not probed.

## Scope

### In scope

1. **Naming, catalog metadata, version floor, and updater**:
   - Rename `Runtime::Trae.display_name()` from `"TRAE CLI"` to `"TRAE CLI 2.0"` in `crates/runner-core/src/runtime.rs`. Keep the wire key (`"trae"`), executable name (`"traecli"`), `McpClientId::Trae` key/serialization (`"trae"` / `"Trae"`), database values, and CLI flags unchanged (`McpClientId::Trae.label()` automatically reflects `"TRAE CLI 2.0"`).
   - Populate `trae::catalog()` in `crates/runner-core/src/protocol/runtime_metadata.rs`:
     - `description`: `"ByteDance TRAE CLI 2.0 (Enterprise Flagship)"`
     - `install_url`: `"https://docs.trae.cn/cli/get-started-with-trae-cli-2"`
     - `default_enabled`: `false` (keep opt-in while Enterprise Flagship is required and `personal_user_login` is unavailable)
     - `min_version`: `Some("0.217.0")` (lowest public 2.0 version verified to emit OSC 7501 and accept `-c check_for_update_on_startup=false`, `-c tui.terminal_title=...`, `--add-dir`, and `exec fork --json`; with `update_args: &["update"]` non-empty, `withhold_below_version` stays `None`, so older 2.0 installs receive Runner's version gate and one-click in-place **Update** rather than failing at spawn)
     - `update_args`: `&["update"]`, `npm_package`: `None`
     - `native_fork`: `true`
   - Implement `Trae::latest_manifest_url()` returning `Some("https://lf-cdn.trae.com.cn/obj/trae-com-cn/trae-cli/v2/public/stable/latest.json")`, plugging directly into `versions.rs`'s existing `LatestSource::ManifestUrl` check and `parse_latest()` (`version` field) with no new HTTP parser.
   - Add a `traecli 0.217.0\ninstallation: public\n` case to `versions.rs`'s `parse_version` tests.

2. **Hookless OSC 7501 status authority**:
   - Set `Trae::status_semantics()` to:
     ```rust
     StatusSemantics {
         program_status_authority: true,
         program_status_root_app: Some("traecli"),
         program_status_transcript_outcomes: true,
         ..Default::default()
     }
     ```
     `program_status_transcript_outcomes: true` preserves `TurnOutcome::Failed` when `traecli` emits its trailing `state=idle` right after `state=error` (`SessionModel` keeps `program_turn_outcome = Some(TurnOutcome::Failed)` across the trailing `Idle`). Normal turns produce `Completed` (and unread completion badges) from `state=done`, interactive prompts produce wait badges from `state=blocked`, and `Esc` cancellation lands in plain `Idle` (matching Antigravity).
   - Keep `Trae::status_hooks() -> None` (no status or identity hooks injected at spawn, matching Antigravity `#1295`). Conversation key capture remains on `KeyCapture::RolloutScan` (`codex::capture`), working uniformly across macOS, Linux, and Windows with no hook-flag surface.
   - Return `Some(Box::new(ProgramStatusTerminal::default()))` from `Trae::terminal_adapter()` so OSC 7501 sequences are stripped from raw byte-activity counts via `ActivityFilter` without inheriting Codex's legacy pre-hook title-spinner heuristics.
   - Keep `Trae::startup_delivery_waits_for_program_status()` at its default `false` (matching Antigravity): `traecli` emits no initial `state=idle` before a turn, so blank chats settle cleanly via startup output grace instead of deadlocking without a `SessionStart` hook, while active turns and `state=blocked` prompts still gate delivery deterministically once OSC 7501 reports arrive (`StartupDelivery::observation()`).

3. **Launch arguments, home-env paths, trust, chat titles, conversation lookup, and native fork**:
   - Honor both `TRAE_HOME` (default `~/.trae`) and `TRAECLI_HOME` (default `$TRAE_HOME/cli`) consistently via dedicated helpers in `crates/runner-daemon/src/runtimes/trae/mod.rs` (checking spawn/role `env`, then process env, then home dir, resolving relative paths against `cwd` like `codex_home`):
     - `trae_home` owns `traecli.toml` (`native_defaults_with_env`, `mcp_path`, `starts_trusted`, `seed_trust`) and `skills/` (`skill_roots_with_env`).
     - `traecli_home` owns `sessions/` and `archived_sessions/` (`key_capture`, `key_capture_for_spawn`, `conversation_exists`, `materialize_fork`).
     - Enable `probe_uses_shell_env() -> true` so `conversation_exists` sees login-shell `TRAE_HOME` / `TRAECLI_HOME`.
   - Extend `Trae::launch_args()`:
     - Emit `-c check_for_update_on_startup=false` and `-c tui.terminal_title=["activity","thread-title","project-name"]` (reusing `CODEX_TERMINAL_TITLE`).
     - Preserve existing `--model`, `-c model_reasoning_effort=<lower>`, and positional first-turn argv ordering.
   - Implement `Trae::mission_dir_args(dir)` using `add_dir(dir)` (`--add-dir <dir>`), matching Codex.
   - Implement `Trae::seed_trust()` and `Trae::starts_trusted()`:
     - Parameterize `codex_trust`'s project-trust writer (`seed_project_trust_at_with_home`, preserving `#[cfg(test)]` no-op safety so tests never touch the developer's `~/.trae/traecli.toml`) so `Trae::seed_trust()` writes `[projects."<root>"] trust_level = "trusted"` into `$TRAE_HOME/traecli.toml` without creating a Codex `mcp_servers.runner_hooks` stub.
     - Implement `Trae::starts_trusted()` using `codex_trust::trust_decided(cwd, &trae_home.join("traecli.toml"))` plus Codex's `-C`/`--cd`/`-c projects...` override guard (`overrides_trust_lookup`).
   - Chat title sanitization in `crates/runner-core/src/protocol/session_title.rs`:
     - Add `"trae"`, `"trae cli"`, `"trae cli 2.0"`, and `"traecli"` to `decoration()`.
     - Extend `osc_provider_title`'s `is_codex_rename_progress` check to `matches!(runtime, Runtime::Codex | Runtime::Trae)`.
   - Conversation existence & native fork:
     - Implement `Trae::conversation_exists(key, ctx)` reusing `codex::conversation::conversation_exists(&probe_traecli_home, key)` (handles both `.jsonl` and `.jsonl.zst` across `sessions/` and `archived_sessions/`).
     - Implement `Trae::fork_plan(source_key, source_label)` (`exec fork <uuid> --json --skip-git-repo-check "<note>"`) and `Trae::materialize_fork()` by parameterizing `codex::fork::materialize` with the runtime's resolved sessions root (`traecli_home/sessions`), keeping `REMOTE_PLUGIN_ENV` Codex-only.

4. **i18n, goldens, and documentation**:
   - Update TRAE CLI display strings in `crates/runner-app/i18n/en.toml`, `crates/runner-app/i18n/zh-hans.toml` (keeping skill-caption keys aligned with `crates/runner-app/src/surfaces/settings/skills/`), and all affected catalog/MCP/skills/settings goldens and tests (`crates/runner-daemon/src/session/manager/tests/expectations/catalog.json`, `catalog-mcp.json`, `crates/runner-app/src/expectations/catalog-skills-ui.json`, `crates/runner-daemon/src/runtime_status.rs`, `crates/runner-app/src/surfaces/settings/agents/tests.rs`).
   - Update user and architecture docs in the same PR:
     - `docs/guide/reference/supported-agents.md` and `docs/guide/zh-CN/reference/supported-agents.md` (rename to **TRAE CLI 2.0**, document Enterprise Flagship requirement, minimum version `0.217.0`, `traecli update`, hookless OSC 7501 status with `Esc` → plain `Idle`, initial `RolloutScan` resume without `/new` rekeying, native fork, `TRAE_HOME` / `TRAECLI_HOME`, and honest unverified-live caveat).
     - `docs/guide/guides/mcp-and-skills.md` and `docs/guide/zh-CN/guides/mcp-and-skills.md` (display name alignment).
     - `docs/arch/arch.md` and `docs/arch/runtime-integration.md` (add TRAE CLI 2.0 to the OSC 7501 runtime list and update display name references).

### Out of scope

- Injecting `SessionStart` or `UserPromptSubmit` hooks (`status_hooks()` stays `None`, matching Antigravity; mid-session `/new` rekeying and `Esc` → `Interrupted` transcript outcomes stay out of scope to avoid CLI hook-flag coupling).
- Live `models --json` discovery (authenticated JSON response schema is unprobed without an Enterprise Flagship subscription).
- Usage/quota polling or Claude-style multi-account switching.
- Changing `default_enabled` from `false` (remains opt-in while Enterprise Flagship is required and `personal_user_login` is unavailable).
- Enabling `accepts_input_mid_turn` for `Runtime::Trae` (mid-turn queueing/steering has not been live-verified; stays idle-only).
- Adding `RuntimeLaunchOption::Bypass` to Settings → Agents for TRAE CLI 2.0 (keeps existing per-role `Default` / `Bypass` permission modes and mission bypass `--permission-mode bypass_permissions` unchanged).
- Native Windows ConPTY verification.
- Suppressing `traecli`'s one-time `notices/fullscreen-default-v1` first-run banner in Runner (users already sign in via interactive `traecli login`, which creates `TRAECLI_HOME`).

## Implementation Phases

Single PR on `feat/1528-trae-cli-2`, labeled `core-review` (touches `runtimes/`, `runner-core`):

1. **Core metadata, naming & titles (`runner-core`)**:
   - Rename `Runtime::Trae.display_name()` to `"TRAE CLI 2.0"`, populate `trae::catalog()` (`description`, `install_url`, `min_version: Some("0.217.0")`, `update_args: &["update"]`, `native_fork: true`), add `Runtime::Trae` unit assertions mirroring `opencode_v2_display_and_catalog_metadata_keep_wire_ids_intact`.
   - Update `session_title.rs` (`decoration()` + `is_codex_rename_progress` for `Runtime::Trae`).
2. **Daemon adapter & shared Codex-lineage helpers (`runner-daemon`)**:
   - Extract small shared helpers in `runtimes/codex/` (`overrides_trust_lookup`, `codex_trust::seed_project_trust_at_with_home`, `fork::materialize_in`) so `trae` reuses them without duplicating logic or coupling to Codex's `mcp_servers.runner_hooks` / `REMOTE_PLUGIN_ENV`.
   - Implement `Trae` adapter upgrades: `TRAE_HOME`/`TRAECLI_HOME` resolution, `latest_manifest_url`, `status_semantics`, `ProgramStatusTerminal`, `starts_trusted`, `seed_trust`, `launch_args`, `mission_dir_args`, `conversation_exists`, `fork_plan` / `materialize_fork`, `native_defaults_with_env`, `skill_roots_with_env`, `mcp_path`, and `key_capture_for_spawn`.
3. **App strings, goldens, tests & docs (`runner-app`, `runner-daemon`, `docs/`)**:
   - Update i18n strings, catalog/MCP/skills goldens, and `settings/agents/tests.rs`.
   - Add unit, replay, and manager tests for TRAE CLI 2.0: OSC 7501 transitions (`working` → `done`, `working` → `error` → trailing `idle`, `working` → `idle`, `blocked` waits), `ProgramStatusTerminal` byte-activity filtering, `TRAE_HOME`/`TRAECLI_HOME` resolution, trust seeding & `starts_trusted`, `conversation_exists`, headless fork materialization, `parse_version` + manifest updater check, launch command preview, and session title filtering.
   - Update English and Chinese guide pages and architecture docs.

## Verification

### Automated

- `cargo test -p runner-core`
- `cargo test -p runner-daemon` (including new TRAE CLI 2.0 adapter, status replay, spawn-spec, fork, trust, version, and golden tests; loop any new async/daemon-spawning integration tests with `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'`)
- `cargo test -p runner-app`
- `make verify` (check + test + clippy + fmt-check)

### Live QA boundary

Because no Enterprise Flagship subscription is available, authenticated real-model live QA in the development app is **out of scope** for this PR; OSC 7501 status, rollout files, titles, and `exec fork` were verified directly against public `traecli 0.217.0` using an isolated local mock OpenAI Responses SSE server and are locked down by deterministic daemon replay/unit tests. User-facing UI text changes are limited to catalog metadata (`TRAE CLI 2.0` label, description, install link, launch preview, and Skills caption), all covered by `runner-app` golden and widget tests; no layout or GPUI interaction changes are introduced. Authenticated enterprise sessions and Windows native runs remain explicitly documented as unverified in the supported-agents guide until community or enterprise testing confirms them.
