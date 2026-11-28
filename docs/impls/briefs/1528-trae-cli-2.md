# Mission brief: #1528 — Align TRAE CLI 2.0 adapter, naming, and OSC 7501 status

## Starting point

- Issue: [#1528](https://github.com/yicheng47/runner/issues/1528)
- Branch: `feat/1528-trae-cli-2`
- Worktree: `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1528-trae-cli-2`
- Base: `origin/main` (`7f4c3c3d`)

Keep the root checkout on `main` and use this worktree's own `target/`.

## Problem and outcome

Runner's `trae` adapter still reflects an internal `0.200.19` build: blank catalog `description`, `install_url`, and `update_args`, display name `TRAE CLI` (indistinguishable from 1.0), and bare PTY silence status without OSC 7501, trust seeding, chat titles, `conversation_exists`, or native fork.

Implement [docs/features/1528-trae-cli-2.md](../../features/1528-trae-cli-2.md), which is the authoritative specification and wins on detail: rename the display name to **TRAE CLI 2.0** (keeping wire key `"trae"` and `McpClientId::Trae` intact), populate public catalog metadata and HTTPS release manifest updates (`min_version: Some("0.217.0")`, `update_args: &["update"]`), wire hookless OSC 7501 status authority (`app=traecli`, `ProgramStatusTerminal`, `program_status_transcript_outcomes: true`, `status_hooks() -> None`), honor `TRAE_HOME` and `TRAECLI_HOME`, add project trust seeding and `starts_trusted`, terminal title flags and sanitization, mission `--add-dir`, `conversation_exists`, and headless `native_fork` (`exec fork`).

## Read first

- `docs/features/1528-trae-cli-2.md` (authoritative spec and `traecli 0.217.0` probe evidence)
- `crates/runner-core/src/runtime.rs`, `crates/runner-core/src/protocol/runtime_metadata.rs`, `crates/runner-core/src/protocol/session_title.rs`
- `crates/runner-daemon/src/runtimes/trae/mod.rs` and `crates/runner-daemon/src/runtimes/trae/tests.rs`
- `crates/runner-daemon/src/runtimes/codex/mod.rs`, `codex_trust.rs`, `conversation.rs`, `fork.rs`
- `crates/runner-daemon/src/runtimes/antigravity/mod.rs` (hookless OSC 7501 + `latest_manifest_url` precedent)
- `crates/runner-daemon/src/runtime_status/versions.rs`

## Deliverables and boundaries

Deliver Phases 1–3 of `docs/features/1528-trae-cli-2.md`:

- **Core (`runner-core`)**: `Runtime::Trae.display_name() -> "TRAE CLI 2.0"`; `trae::catalog()` metadata (`description`, `install_url`, `default_enabled: false`, `min_version: Some("0.217.0")`, `update_args: &["update"]`, `npm_package: None`, `native_fork: true`); `session_title.rs` (`decoration()` brands + `is_codex_rename_progress` for `Runtime::Trae`).
- **Daemon (`runner-daemon`)**: extract small shared helpers in `runtimes/codex/` (`overrides_trust_lookup`, `codex_trust::seed_project_trust_at_with_home`, `fork::materialize_in`) without coupling `trae` to Codex's `mcp_servers.runner_hooks` or `REMOTE_PLUGIN_ENV`; wire `Trae` adapter for `TRAE_HOME`/`TRAECLI_HOME`, `latest_manifest_url`, `status_semantics`, `ProgramStatusTerminal`, `starts_trusted`, `seed_trust`, `launch_args`, `mission_dir_args`, `conversation_exists`, `fork_plan`/`materialize_fork`, `native_defaults_with_env`, `skill_roots_with_env`, `mcp_path`, `probe_uses_shell_env`, and `key_capture_for_spawn`.
- **App strings, goldens, and docs**: update EN/zh-CN i18n strings, catalog/MCP/skills goldens, `settings/agents/tests.rs`, `docs/guide/{,zh-CN/}reference/supported-agents.md`, `docs/guide/{,zh-CN/}guides/mcp-and-skills.md`, `docs/arch/arch.md`, and `docs/arch/runtime-integration.md`.
- **Hard non-goals**: do **not** add `SessionStart` / `UserPromptSubmit` hooks (`status_hooks()` stays `None`, `startup_delivery_waits_for_program_status()` stays `false`, no changes to `runner-cli/src/hook.rs` or `spawn_spec.rs` identity-hook allowlist); do **not** add `models --json` discovery, usage polling, `accepts_input_mid_turn`, or `RuntimeLaunchOption::Bypass`; keep `default_enabled: false`.

## Validation and handoffs

- `coder` implements, adds unit/replay/manager tests for all new TRAE CLI 2.0 behaviors (OSC 7501 transitions including `working` → `error` → trailing `idle`, `ProgramStatusTerminal` byte filtering, `TRAE_HOME`/`TRAECLI_HOME`, trust seeding & `starts_trusted`, `conversation_exists`, headless fork materialization, `parse_version` + manifest updater check, launch preview, title filtering), stress-loops any new async daemon-spawning test (`cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'`), and runs `cargo test -p runner-core`, `cargo test -p runner-daemon`, `cargo test -p runner-app`, and `make verify`.
- `reviewer` reviews the frozen local commit(s) before push, verifies adherence to the hookless spec and tests, and posts a clean review (adding the `reviewed` label and naming the reviewed commit once the PR is open).
- No live Enterprise Flagship QA is required or in scope (Jason has no enterprise subscription and approved `neon duo` with automated coverage only; keep the supported-agents guide honest about unverified authenticated enterprise and native Windows runs).

## Authorization

Approved crew: `neon duo` (2 agents: `coder` and `reviewer`), authorized by Jason on 2026-11-28. The crew is authorized to commit on `feat/1528-trae-cli-2`, push the branch, open a pull request against `main` with `Fixes #1528` (and `core-review` / `reviewed` labels), and drive CI green; stop at an open green PR without merging.
