# 1545 — Devin CLI Baseline runtime preset

Tracking issue: [#1545](https://github.com/yicheng47/runner/issues/1545). Related: [#1527](https://github.com/yicheng47/runner/issues/1527) (generic declarative runtime adapter), [#1605](https://github.com/yicheng47/runner/issues/1605) (`oh-my-pi` Baseline preset), [#1550](https://github.com/yicheng47/runner/pull/1550) (prior community dedicated-adapter PR, closed in favor of the Baseline tier). Status: draft spec; awaiting live probe of the current `devin` CLI binary before implementation.

## Motivation

Users subscribed to Cognition's Devin CLI (`devin`) want to run Devin chats and mission slots inside Runner. Earlier community PR [#1550](https://github.com/yicheng47/runner/pull/1550) attempted a dedicated Rust adapter spanning 55 files (+2,958 / -69 lines) with project-local `.devin/hooks.v1.json` injection, custom model discovery, and MCP config editing before Runner introduced its three-tier runtime model in [#1527](https://github.com/yicheng47/runner/issues/1527) / [#1607](https://github.com/yicheng47/runner/pull/1607).

Under [Adding an agent runtime](../arch/runtime-integration.md#support-tiers), every new runtime enters at the **Baseline** tier as a single `DeclarativeRuntimeSpec` backed by `GenericAdapter` with zero injected hooks and no bespoke daemon adapter. Adding Devin CLI as a Baseline preset delivers interactive chats, unattended missions, skills discovery, and install-heartbeat telemetry with minimal maintenance cost, and lets real `active_runtimes` usage decide whether Devin later earns promotion to Community-supported.

## Scope

### 1. Declarative preset (`DeclarativeRuntimeSpec`)

Add `Runtime::Devin` (wire key `devin`) in `crates/runner-core/src/runtime.rs` and one entry in `DECLARATIVE_SPECS` in `crates/runner-core/src/protocol/runtime_declarative.rs`. Every field below is tentative from Devin CLI documentation (`docs.devin.ai/cli`) and PR [#1550](https://github.com/yicheng47/runner/pull/1550) notes and must be confirmed by a live probe against a real `devin` binary on macOS (and Linux/Windows where available) before implementation merges.

| Field | Candidate value | What the live probe confirms |
| --- | --- | --- |
| `runtime` / `key` / `display_name` / `command` | `Runtime::Devin` / `devin` / `Devin CLI` / `devin` | Login-shell `PATH` discovery, executable override, and `devin --version` output shape for `runtime_status/versions.rs`. |
| `default_enabled` | `true` (confirm) | Enabled when detected on `PATH`, matching `omp` and `pi`, or opt-in if unauthenticated installs cause noise. |
| `default_args` / `strip_role_value_flags` | `&["--process-model", "in-process"]` / `&["--process-model"]` (confirm) | Confirm whether current `devin` still supports and benefits from `--process-model in-process` for per-session PTY/env isolation when no hooks are injected; omit if unnecessary or removed. |
| `first_turn` | `FirstTurnDelivery::DoubleDash` | Confirm `devin -- <prompt>` starts the first turn cleanly in interactive TUI mode without early startup swallowing the body; fall back to `Positional` or `PtyPaste` if needed. |
| `system_prompt` | `SystemPromptDelivery::None` | Confirm whether `devin` exposes an interactive system-prompt file/inline flag (such as `--append-system-prompt`); if none exists in TUI mode, keep `None` so Runner folds persona and mission instructions into Turn 1. |
| `permissions` | `Permissions::baseline(&[("--permission-mode", true)], Some(&["--permission-mode", "bypass"]))` | Verify direct chats strip `--permission-mode` (`normal`, `auto`, `accept-edits`, `smart`, `bypass`, `yolo`, `dangerous`, `autonomous`) and missions run file edits, shell commands, and `runner` bus calls unattended in a fresh `/tmp` directory. Also probe workspace-trust behavior (`--respect-workspace-trust`): per [P0.5](../arch/runtime-integration.md#p05-permissions-and-folder-trust), do not add config-file trust seeding; confirm whether `--permission-mode bypass` alone clears trust or whether missions need an explicit trust flag or documented first-run trust approval. |
| `mission_dir_flag` | `None` | Docs currently show interactive `/add-dir` rather than a launch-time flag; wire only if `devin --help` exposes a verified launch-time directory flag. |
| `model_flag` / `static_models` | `Some("--model")` / `&[]` | Verify `--model <value>` reaches the session and Default omits the flag; live model discovery (`devin models list --format json`) stays off at Baseline. |
| `effort_flag` / `static_efforts` | `None` / `&[]` | Confirm `devin` still has no launch-time effort/thinking flag; offer no invented mapping. |
| `resume` | `ResumeStrategy::None` | Docs currently expose `--resume [SESSION_ID]` and `--continue` without a caller-assigned create-session-ID flag. Keep `ResumeStrategy::None` (honest fresh-start copy on stopped chats and mission slots) unless the probe verifies a safe caller-assigned `SessionId` or `SessionFile` flag. |
| `osc_7501` | `root_app: None` (`LatchFirst`) or `Some("devin")`, `cancel_interrupt: true` (probe) | Capture real PTY output under Runner's OSC 7501 probe to verify whether `devin` emits OSC 7501, its exact `app=` tag, whether `Esc` / `Ctrl+C` settles to `idle`, whether `working -> idle` completes turns (`idle_completes`), and whether subagent child `id=` records appear (`suppress_child_tasks`). If `devin` does not emit OSC 7501, `GenericAdapter` automatically falls back to terminal activity. |
| `skills_dirs` / `managed_skill_root` | `&[".config/devin/skills", ".agents/skills"]` / `Some(".agents/skills")` (probe) | Confirm which personal/global skill roots `devin` reads on macOS/Linux (`.config/devin/skills` vs `.devin/skills`) and Windows (`%APPDATA%\devin\skills`), and confirm `~/.agents/skills` loads Runner's managed `runner` skill. |
| `title_decorations` | `&["devin", "devin cli"]` | Check real OSC window titles emitted by `devin` (including spinner prefixes) so generic brand titles do not overwrite session names. |
| `custom_flags_placeholder` | Probe (e.g. `"--verbosity 1"` or `"--sandbox"`) | Use a real flag verified in `devin --help` that does not conflict with Runner-managed flags. |
| `min_version` / `update_args` / `installer` / `npm_package` | `min_version` from probe, `update_args: &[]`, `installer: None` (confirm), `npm_package: None` | Pin `min_version` only if a required flag (such as `--process-model` or OSC 7501) has a verified floor. Decide whether to wire official platform installers (`curl -fsSL https://cli.devin.ai/install.sh \| bash` and `irm https://static.devin.ai/cli/setup.ps1 \| iex`) or keep `installer: None` like `omp`. |

### 2. Wiring outside the spec

- **Core identity (`crates/runner-core/src/runtime.rs`):** register `Runtime::Devin` in `Runtime`, `ALL`, `SETUP_ORDER` (after dedicated adapters, alongside Baseline presets), `key()`, `display_name()`, `command()`, and `managed_skill_root()`. `GenericAdapter` registration, Settings → Agents zero-hooks card, launch command preview, reserved custom flags, and fallback UI presentation wire automatically from `DECLARATIVE_SPECS`.
- **Icon asset (`crates/runner-app/assets/`):** add a clean, license-appropriate Devin mark (or use a neutral fallback icon until an asset is cleared) and wire `icon` in the spec and `assets.rs` / `chat_icon.rs`.
- **Install heartbeat (`crates/runner-daemon/src/telemetry.rs` and Worker allowlist):** add `"devin"` to `ALLOWED_RUNTIMES` and the SQL `IN (...)` clause in `compute_meta`, and raise the `active_runtimes` cap above 10 in both `crates/runner-daemon/src/telemetry.rs` (`.take(...)`) and the telemetry Worker allowlist/cap, since `omp` (#1605) occupied the 10th slot.
- **Test & golden updates:** update the catalog, permissions, spawn, command-preview, and telemetry tests/expectations across `runner-core`, `runner-daemon`, and `runner-app` (following commit `b697e78a`).

### 3. Documentation

- Update `docs/guide/reference/supported-agents.md`, `docs/guide/zh-CN/reference/supported-agents.md`, `README.md`, and `README.zh-CN.md` together: list Devin CLI under **Baseline**, add its install/sign-in row and Capabilities column (honestly stating zero hooks, resume status from the probe, and no usage/accounts/MCP/fork/in-app updates/live model discovery), and note any workspace-trust prerequisite discovered during probing.

### Non-goals & promotion path

- No bespoke `crates/runner-daemon/src/runtimes/devin/` adapter, no project-local `.devin/hooks.v1.json` file injection, no live model discovery, no MCP config editing, no chat Bypass launch switch, no account usage reads, and no native fork.
- If `active_runtimes` telemetry and user feedback later outgrow Baseline, a separate follow-up issue will promote Devin CLI to **Community-supported** with a dedicated adapter covering native session-ID capture for `--resume <id>`, `devin models list --format json`, MCP config editing (`mcp_config.json`), and verified cross-platform hook or transcript integration.

## Open questions (to settle during the live probe)

1. **Workspace trust in unattended missions:** does `devin --permission-mode bypass -- <prompt>` execute edits and shell commands unattended in a brand-new `/tmp` directory, or does Devin's workspace-trust dialog block Turn 1 unless `--respect-workspace-trust false` is passed?
2. **Process isolation flag:** is `--process-model in-process` still supported and needed when Runner injects zero hooks, or is plain `devin` preferable?
3. **Caller-assigned resume:** does current `devin` accept a caller-assigned session ID on creation, or does Baseline stay on `ResumeStrategy::None`?
4. **Native installer & default-enabled:** should `default_enabled` be `true` (like `omp`) and should `installer` wire Devin's official `curl` / PowerShell install commands or stay `None`?

## Implementation Phases

1. **Phase 0 — Live CLI probe:** install and authenticate current `devin` locally, capture `--version`, `--help`, first-turn argv delivery, `--permission-mode bypass` + workspace-trust behavior in a fresh `/tmp` directory, OSC 7501 stream bytes, OSC titles, and global skill roots, and record exact findings in this spec.
2. **Phase 1 — Declarative spec & telemetry:** add `Runtime::Devin` and its `DeclarativeRuntimeSpec`, icon asset, telemetry `ALLOWED_RUNTIMES` + raised cap (and coordinate the telemetry Worker allowlist/cap update), and unit/golden expectations.
3. **Phase 2 — Docs & live QA:** update EN/`zh-CN` supported-agents guides and READMEs, pass `make verify` and CI, and complete the live development-app checks below before marking the PR ready for review.

## Verification

### Automated

- Focused `DeclarativeRuntimeSpec` and `GenericAdapter` tests covering Devin's catalog, direct-chat permission stripping, mission `--permission-mode bypass`, model flag, first-turn argv, reserved custom flags, and title decoration stripping.
- Updated `runner-daemon` and `runner-app` catalog, permissions, spawn, command-preview, and telemetry tests (including the raised `active_runtimes` cap).
- Full `make verify` (check, test, clippy, fmt-check) and `script/check-guide-translations.py`.

### Live checks (macOS, development app)

Selected under [Test Scope](../../AGENTS.md#test-scope) because adding a runtime changes Settings → Agents, the chat launcher, role/crew selection, and PTY launch/status behavior. Run each check in a fresh `/tmp` directory with real `devin` in the development app and record results with screenshots in `docs/tests/runs/1545-devin-cli-runtime-mac.md`.

| Check | Why |
| --- | --- |
| **L1 Settings → Agents discovery & preview.** Devin CLI appears under **Installed** with detected path and version, zero-hooks card, and accurate Chat/Mission **Command** previews; executable override and enable toggle work cleanly. | P0.1 identity, discovery, and Settings presentation. |
| **L2 Direct chat & Turn 1.** Start a direct Devin chat in `/tmp/<fresh>` with an initial prompt; confirm the prompt runs cleanly without duplicating or swallowing input, terminal resize/scroll/interrupt work, and direct-chat permissions follow Devin's own default rather than Bypass. | P0.2, P0.3, P0.5 direct-chat contract. |
| **L3 Unattended mission slot.** Run a mission slot with Devin in `/tmp/<fresh>`; confirm `--permission-mode bypass` lets Devin edit a file, run a shell command, and post via the bundled `runner` CLI without hanging on tool prompts. | P0.4 and P0.5 mission coordination and unattended execution. |
| **L4 Model override & status.** Launch with an explicit `--model` override (and with Default) and verify argv/behavior; verify status transitions between Working and Idle (and OSC 7501 blocked/done/interrupted states if `devin` emits OSC 7501). | P0.6 and P0.8 honest status and overrides. |
| **L5 Stop & Restart / Resume copy.** Stop a Devin chat and mission slot; verify Resume continues the session if `ResumeStrategy::SessionId` was probed and enabled, or clearly shows honest fresh-start copy (`supports_resume: false`) when `ResumeStrategy::None`. | P0.7 generic baseline resume contract. |
