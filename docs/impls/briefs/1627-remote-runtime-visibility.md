# #1627 & #1628 — Remote usage sidebar toggles and disabled agents in remote catalog

## 1. Starting point

- **Issues:** [yicheng47/runner#1627](https://github.com/yicheng47/runner/issues/1627) (`bug`, `P2`; design settled 2026-12-08) and [yicheng47/runner#1628](https://github.com/yicheng47/runner/issues/1628) (`bug`, `P2`)
- **Branch / Worktree:** `fix/1627-remote-runtime-visibility` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1627-remote-runtime-visibility`
- **Base:** `origin/main` at `84b97140`

Work only in this worktree with its own Cargo `target/`. Never share `CARGO_TARGET_DIR`. Ignore sibling worktrees (`.worktrees/fix-1626-terminal-ui-stalls-and-reconnect`, `.worktrees/feat-1527-generic-runtime-adapter`, `.worktrees/preview`); `#1626` also edits `root/store.rs` and `daemon/server.rs`, so work strictly against `origin/main`.

## 2. Problem and settled behavior

1. **#1627 — Remote usage ignores host `Settings → Usage` sidebar toggles.** Locally, `NativeRoot::sidebar_usage()` filters by `settings.usage.badge(*runtime)` so turning off a runtime or `usage.sidebar` hides its sidebar pill badge while the popover keeps all agents enabled in **Settings → Agents**. Remotely, `companion/actions.rs::usage()` filters only by `core.usage.enabled()` and sends no sidebar visibility state, and remote `sidebar_usage()` renders every returned agent.
   - **Settled contract (Jason, 2026-12-08):** Remote windows follow the **host's** **Settings → Usage** sidebar toggles (`usage.sidebar`, `codex`, `claudeCode`, `antigravity`), hiding the **sidebar badge only** (the `Usage on <host>` popover keeps all usage-capable runtimes enabled in the host's **Settings → Agents**). Older hosts without sidebar visibility fall back to showing all returned agents.
   - When the host turns off `usage.sidebar` or every installed usage runtime's badge, hide the remote sidebar pill cleanly (and close an open remote usage popover), matching local `sidebar.rs`.
   - Sync host sidebar-visible runtimes into `runnerd` at boot (`daemon/server.rs` parsing `usage` from `ui-settings.json`, defaulting to all badges on) and live from `runner-app` (`surfaces/root/store.rs` over IPC, clearing sync state on disconnect/restart).
   - Keep `runner_core::companion::Usage` / `UsageAgent` backward-compatible (e.g. `#[serde(default = "default_true", skip_serializing_if = ...)] pub sidebar: bool` on `UsageAgent`, omitted when `true` so `result_usage.json`, older hosts, and older clients keep working).

2. **#1628 — Remote `catalog` ignores host `disabledAgents`.** Locally, `load_selectable_runtimes()` filters `runtime_catalog()` by `settings.is_agent_enabled(...)`. Remotely, `companion/actions.rs::catalog()` returns unfiltered `ops::runtime::runtime_catalog(core)`, so remote **New Chat** (`launcher.rs`) and **Add Role** (`add_role.rs`) still list host-disabled runtimes whenever installed.
   - Sync the host's full enabled-agents set (all non-shell runtimes in `Runtime::ALL` passing `is_agent_enabled`, matching `daemon/server.rs::Settings::runtimes()`, including `Copilot` and `Trae` which `model_runtimes()` omits) into `runnerd`, keeping model discovery scoped as intended.
   - Propagate host enabled state on `CatalogRuntime` backward-compatibly (e.g. `#[serde(default = "default_true", skip_serializing_if = ...)] pub enabled: bool`, omitted when `true` so existing fixtures and older hosts default to `true`).
   - Filter selectable runtimes on the remote client (`ChatLauncher`, remote `Add Role`) to exclude host-disabled runtimes, matching local `load_selectable_runtimes()`, while preserving existing host roles referencing a disabled runtime (`role_runtime_options` / `controls.rs`) and `native_fork` lookups in `remote_client/workspace/{sync.rs,layout.rs}` for already-open remote sessions.

## 3. Read first

- `crates/runner-core/src/companion/{actions.rs,tests.rs}` and `crates/runner-core/src/protocol/api.rs`
- `crates/runner-daemon/src/daemon/{server.rs,boot.rs}`, `crates/runner-daemon/src/usage.rs`, `crates/runner-daemon/src/companion/actions.rs`
- `crates/runner-app/src/app_settings.rs`, `crates/runner-app/src/surfaces/root/store.rs`, `crates/runner-app/src/surfaces/app_shell/{usage.rs,sidebar.rs}`, `crates/runner-app/src/surfaces/remote_client/usage.rs`
- `crates/runner-app/src/surfaces/front_page/model.rs`, `crates/runner-app/src/surfaces/start_chat/{mod.rs,controls.rs,launcher.rs,add_role.rs}`, `crates/runner-app/src/surfaces/remote_client/workspace/{sync.rs,layout.rs}`

## 4. Deliverables and non-goals

- Automated tests:
  - `runner-core`: companion wire round-trip and backward compatibility (omitted fields default to `true`, `false` round-trips, existing fixtures unchanged).
  - `runner-daemon`: boot `ui-settings.json` parsing (`usage` + `disabledAgents`/`enabledAgents`), live IPC updates (including `Copilot`/`Trae`), and `companion/actions.rs` tests for `usage` (`sidebar`) and `catalog` (`enabled`).
  - `runner-app`: remote `sidebar_usage()` hiding host-toggled-off badges (and hiding the pill when `usage.sidebar` or all badges are off) while `render_usage_popover()` keeps all host-enabled usage agents; older-host fallback; remote `ChatLauncher` and `Add Role` hiding host-disabled runtimes while preserving `native_fork` and saved roles.
- Docs: update `docs/guide/guides/remote-access.md` and `docs/guide/zh-CN/guides/remote-access.md` concisely if remote usage/launcher visibility copy needs clarification.
- Non-goals: changing local popover semantics, remote settings editing, client-side `five_hour` filtering, or `ui-settings.json` keys.

## 5. Validation and handoffs

- **`@coder`:** implement in 1–2 clean commits, folding this brief into the implementation commit before final push. Run targeted tests plus `make verify` and `git diff --check`. Do not launch the app. Hand candidate SHA to `@reviewer` before pushing.
- **`@reviewer`:** check bidirectional wire compatibility, boot + live daemon sync (including reconnect clearing sync state and `Copilot`/`Trae`), `usage.sidebar: false`, `native_fork` and saved-role handling, and `core-review` surfaces (`api.rs`, `daemon/`). On a clean review, apply `reviewed` naming the head SHA and hand off to `@qa`.
- **`@qa`:** take `script/qa-lock acquire --timeout 540` before launching/wrapping builds and release after app + daemon exit. Record results in `docs/tests/runs/1627-remote-runtime-visibility-mac.md`. Run live checks on the [same-Mac two-host relay fixture](docs/tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) (no real agent chats needed):
  1. **Remote usage sidebar toggle (#1627):** on the isolated host, toggle one usage runtime off in **Settings → Usage → Left sidebar** (kept enabled in **Settings → Agents**); confirm the remote sidebar pill hides that badge while **Usage on \<host\>** still shows it. Turn off **Show in left sidebar** on the host and confirm the remote pill hides; restore and verify recovery.
  2. **Remote disabled agent (#1628 + #1627):** disable an installed runtime in the host's **Settings → Agents**; confirm it disappears from remote **New Chat** (and **Add Role** if exercised) and remote usage pill + popover; re-enable and verify recovery.
  3. **Host daemon boot persistence:** restart the isolated host daemon headless with one sidebar badge off and one agent disabled and confirm the remote client still sees the filtered usage badges and catalog.
  4. Record checks, evidence paths, and same-Mac disclosure in the PR body; remove `needs-live-test` only when all selected checks pass on the reviewed head SHA.

## 6. Authorization

Jason approved one `neon trio` (`coder`, `reviewer`, `qa`) mission for `#1627` and `#1628` (2026-12-08). Commit and push `fix/1627-remote-runtime-visibility`, open a non-draft PR against `main` with `Fixes #1627` and `Fixes #1628`, labeled `risk-medium` and `needs-live-test` (`core-review` added by CI). Drive CI green on macOS and Windows, finish review (`reviewed`) and live QA, and do not merge (`core-review` waits for Jason).
