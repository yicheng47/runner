# 1523 — Native Official Installers for In-App Agent Install

- **Tracking issue:** [#1523](https://github.com/yicheng47/runner/issues/1523)

Code references are to [main at 38d0c35c](https://github.com/yicheng47/runner/tree/38d0c35c). See the [spec review](https://github.com/yicheng47/runner/pull/1658#issuecomment-7647027629) and the December 12 local design in `runner/desktop/specs/1523-native-agent-installers.pen`. Board 1 option A (`q2hUF`) sets row density, Board 2 (`TRy7D`) covers Settings and edge cases, Board 3 (`CnFx0`) covers prompts and Board 4 (`bFY5b`) sets the install flow. Use the existing app chrome.

## Motivation

First-run setup ([#1171](https://github.com/yicheng47/runner/issues/1171)) restricted in-app **Install** to `npm install -g <package>` for four runtimes (Claude Code, Codex, GitHub Copilot CLI, and pi) and avoided vendor install scripts. When `npm` is not on `PATH`, Setup displays `"Installing needs Node.js and npm."` with only a **Node.js** link to `nodejs.org`, hiding the agent's own install guide and blocking users from installing native CLIs.

Use each vendor's installer and always leave a manual route. pi can offer to install Node.js and npm. OpenCode v2 on Windows still needs npm.

## Scope & Design Decisions

### 1. Supported runtimes and official installer matrix

Checked vendor scripts and package instructions on 2026-12-12. One-click in-app **Install** covers all eight verified runtimes in the table below. **TRAE CLI 2.0** (`traecli`) remains **Copy** + **Guide** only (`https://docs.trae.cn/cli/get-started-with-trae-cli-2`) because it is an opt-in (`default_enabled: false`) Enterprise Flagship runtime.

| Agent | macOS / Linux command | Unix tools including pipeline wrapper | Windows command | Windows execution & prereqs |
| --- | --- | --- | --- | --- |
| **Claude Code** (`claude`) | `curl -fsSL https://claude.ai/install.sh \| bash` | `curl`, `bash` | `irm https://claude.ai/install.ps1 \| iex` | `pwsh` / `powershell.exe` `-NoProfile -ExecutionPolicy Bypass -Command` |
| **Codex** (`codex`) | `curl -fsSL https://chatgpt.com/codex/install.sh \| sh` | `curl`, `bash`, `sh`, `tar` | `irm https://chatgpt.com/codex/install.ps1 \| iex` | `pwsh` / `powershell.exe`, with `CODEX_NON_INTERACTIVE=1` in spawned env |
| **Antigravity CLI** (`agy`) | `curl -fsSL https://antigravity.google/cli/install.sh \| bash` | `curl`, `bash`, `tar` | `irm https://antigravity.google/cli/install.ps1 \| iex` | `pwsh` / `powershell.exe` |
| **pi** (`pi`) | `curl -fsSL https://pi.dev/install.sh \| sh` | `curl`, `bash`, `sh`, `cat` | `irm https://pi.dev/install.ps1 \| iex` | `pwsh` / `powershell.exe` |
| **GitHub Copilot CLI** (`copilot`) | `curl -fsSL https://gh.io/copilot-install \| bash` | `curl`, `bash`, `tar` | `winget install GitHub.Copilot` | `winget install --id GitHub.Copilot --exact --accept-source-agreements --accept-package-agreements` (`winget`) |
| **Cursor** (`cursor-agent`) | `curl https://cursor.com/install -fsS \| bash` | `curl`, `bash`, `tar` | `irm 'https://cursor.com/install?win32=true' \| iex` | `pwsh` / `powershell.exe` |
| **Grok Build** (`grok`) | `curl -fsSL https://x.ai/cli/install.sh \| bash` | `curl`, `bash` | `irm https://x.ai/cli/install.ps1 \| iex` | `pwsh` / `powershell.exe` |
| **OpenCode v2** (`opencode`) | `curl -fsSL https://opencode.ai/v2/install \| bash` | `curl`, `bash`, `tar` | `npm install -g @opencode/cli` | `npm install -g @opencode/cli` (`npm`); degrades cleanly to **Copy** + **Guide** with `Needs npm` when absent |
| **TRAE CLI 2.0** (`traecli`) | Manual (**Copy** + **Guide** only) | — | Manual (**Copy** + **Guide** only) | — |
| **oh-my-pi** (`omp`) | Manual ([guide](https://github.com/can1357/oh-my-pi)) | — | Manual | — |

### 2. Task lifecycle and prompt handling

Install and Retry in Setup, Settings or the task list start one unlisted PTY in `runnerd` and immediately focus its live terminal in `AgentUpdateDialog`. Update still starts in the background using the agent's update command. Hide, × and Escape restore focus to the previous screen. The task continues. The pill's × only hides the pill. Stop on an active task terminates it and restores Install. Jason approved Board 4’s **Show output** beside **Stop** for running installs in Setup and Settings → Agents (list and detail) on December 12. **Answer** replaces **Show output** when input is likely. Both reopen the same terminal with history and input intact, even after the pill is dismissed.

The shared watcher in `ops/runtime_tasks.rs` shows an amber pill and Answer without taking focus after at least two quiet seconds with a cursor past column zero or, on Unix, noncanonical input or echo off (`MasterPty::get_termios`). This covers single-key menus and password prompts while ongoing spinner output resets the timer. Windows uses the cursor only and can miss a single-key menu.

Run the fixed Unix pipeline via resolved `bash -o pipefail -c '<pipeline>'`. pi asks about Node.js/npm when needed, always asks for an action (one key), and can ask about editing PATH. Linux may prompt for a password. Execute `curl -fsSL https://pi.dev/install.sh | sh | cat` so stdout skips the final launch while the earlier prompts still use /dev/tty. Check all stages including cat. For pi and Copilot, pass the captured shell PATH in the environment and restore it before the pipeline when it contains the required tools. This keeps Runner’s discovery fallbacks from masking a profile question. Windows pi can ask about Node, action, Git Bash and user PATH, then prints launch instructions with no launch prompt. Copilot may ask about a shell profile edit. Users answer all questions. Set `CODEX_NON_INTERACTIVE=1` for Codex on both platforms to skip its launch prompt. Never include wrappers or environment switches in Copy.

On Windows prefer pwsh.exe, then powershell.exe on PATH or under `%SystemRoot%\System32\WindowsPowerShell\v1.0`. Run `-NoProfile -ExecutionPolicy Bypass -Command` with terminating download errors. For pi, restore the captured Windows PATH before running the script so its user PATH question remains available. Use the exact WinGet arguments above and the npm shim for OpenCode. Preserve the normal update PTY's captured shell environment and proxy variables.

### 3. Catalog and compatibility

Keep `npm_package` for version checks and retain `RuntimeStatusResponse.npm_available` for wire compatibility. Store platform installers on `RuntimeCatalog`, including `DeclarativeRuntimeSpec`. TRAE and oh-my-pi have none. The daemon resolves prerequisites against `direct_chat_path` and chooses executable and argv from its own catalog. A client supplies only the runtime ID.

Add defaulted `install_command`, `can_install` and `install_missing_tool` fields to `RuntimeExecutableStatus`. Add a defaulted `install_command` to `RuntimeUpdateTask` so the dialog can show the host’s command when it reopens. Use the host’s clean command even if a tool is missing. With older daemons Install is unavailable by default, even if npm is present. Show Copy and Guide using the guide URL.

### 4. Verification and discovery

After a clean installer exit, verify the executable with a fresh successful version probe and respect the runtime's minimum version. A zero exit with no command (including declining pi) shows `The installer finished, but <command> was not found.` Keep Copy, Guide and Retry. A failed pipeline stays failed even if a binary exists. Publish the result, notify runtime consumers and request `refresh_background_discovery` after probing so login-shell or Registry refreshes honor the in-flight guard and test isolation.

Keep Unix fallback directories and add `~/.pi/agent/bin` and `~/.grok/bin`. Windows uses user profile `.local\bin`, `.pi\agent\bin`, `.grok\bin`, local app data `Programs\OpenAI\Codex\bin`, `agy\bin`, `Microsoft\WinGet\Links`, `cursor-agent` and roaming app data `npm`. Omit Unix system and package manager paths there.

### 5. UI layout (Option A) and affected surfaces

- **First-run Setup (`crates/runner-app/src/surfaces/start_chat/setup.rs`):**
  - Keep compact 46 px rows and the existing 4-primary / bounded-scroll overflow card structure.
  - On not-installed rows, line 1 shows `<Agent Name>` + `• Not installed` (or `• Not installed · Needs <tool>` when `install_missing_tool` is set); line 2 shows `install_command` (or `install_url` fallback for manual-only agents) in 11 px monospace `theme::muted()`.
  - Right action cluster: when `can_install` is true, show `[Copy icon]` (tooltip `"Copy command"` / `"Copied"`), `[Guide icon]` (`external-link.svg`, tooltip `"Install guide"`), and `[↓ Install]` secondary button. When `can_install` is false, omit **Install** and promote **Guide** to the labeled `[↗ Guide]` secondary button beside `[Copy icon]`.
  - Remove the `"Installing needs Node.js and npm."` (`onboarding.no_npm_detail`) dead-end and the `Node.js` (`NODEJS_DOWNLOAD_URL`) button.
  - On `Failed` / `BrokenAfterStop` install rows, keep `[Copy icon]` and `[Guide icon]` alongside `[↺ Retry]` so users can inspect or run the command manually.
- **Settings → Agents list (`crates/runner-app/src/surfaces/settings/agents/render.rs`):**
  - Not-installed rows show the exact monospace `install_command` on line 2 (except unsupported-detected-version rows such as OpenCode v1, which preserve their version explanation) and use Option A's right-side action cluster (`[Copy]` + `[Guide icon]` + `[↓ Install]` when `can_install`, or `[Copy]` + `[↗ Guide]` when `!can_install`) before the `>` chevron. Active install task states (`Installing…`, `May need input` → `Answer`, `Install failed` → `Retry`) stay intact.
- **Settings → Agents not-installed detail page (`render_not_installed_page`):**
  - Add an **Install** section directly above **Executable** with a bordered `$bg` command box containing the exact monospace command and `[Copy]` + `[↗ Guide]` + `[↓ Install]` (or active task controls / `Needs <tool>` caption when unavailable), plus a concise muted caption explaining that Install opens a terminal, Hide lets it continue, and Runner checks the installed version. Remove the redundant inline `Install instructions` ghost button next to the description.
- **Task terminal dialog (`crates/runner-app/src/surfaces/agent_update.rs`):**
  - Update `AgentUpdateRequest::command_label()` to show the active runtime's native `install_command` (with clean truncation/overflow handling inside the 640 px modal header and footer) instead of hardcoding `npm install -g <pkg>`.
- **Localization (`crates/runner-app/i18n/en.toml` & `zh-hans.toml`):**
  - Add keys for missing-prerequisite badge (`Needs {tool}` / `需要 {tool}`), Guide tooltip (`Install guide` / `安装指南`), and the Settings detail-page Install heading/caption; prune unused `onboarding.no_npm_detail` and `onboarding.nodejs` keys and keep EN/zh-hans catalog parity green.
- **User and architecture docs (updated in the same PR):**
  - `docs/guide/getting-started/install.md` and `docs/guide/zh-CN/getting-started/install.md`
  - `docs/guide/reference/supported-agents.md` and `docs/guide/zh-CN/reference/supported-agents.md`
  - `docs/guide/guides/chats-and-windows.md` and its `zh-CN` translation
  - `docs/arch/arch.md` (update agent-install summary under runtime updates/onboarding)

## Verification

### Automated checks

- `cargo test -p runner-core` — native installer metadata per runtime/platform, `RuntimeExecutableStatus` wire backwards compatibility (`#[serde(default)]`), `npm_package` preserved for update checks.
- `cargo test -p runner-daemon` — `fallback_cli_dirs` Unix (`~/.pi/agent/bin`, `~/.grok/bin`) and Windows (all eight native directories, no Unix paths) coverage; `runtime_install_spawn_spec` command/argv/env generation (including `CODEX_NON_INTERACTIVE=1`, PowerShell fallback order, WinGet flags, OpenCode npm, TRAE rejection, and missing-prereq errors); `runtime_tasks::finish` post-install version probe + guarded shell/Registry refresh + `runtime/changed` emission (hermetic under isolated `PATH`).
- `cargo test -p runner-app` — Option A row layout, Copy/Guide/Install visibility and tooltips, `!can_install` + `install_missing_tool` fallback, failed-row Copy+Guide+Retry, Settings → Agents list rows (including OpenCode v1 unsupported version) and not-installed detail page Install section, `AgentUpdateDialog` native command header, and i18n key parity. Any new async/background app tests must pass `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'`.
- `make verify` (workspace check, test, clippy, fmt-check) and green CI on macOS and Windows.

### Selected live QA checks (Test Scope)

Required because this feature modifies Setup, Settings → Agents (list and detail page), `AgentUpdateDialog`, and real daemon-spawned install execution + post-install discovery. Hold `script/qa-lock` and prove isolation of the development app, daemon, HOME, shell startup files, resolved PATH, data and writes with disposable directories or an isolated machine before installing. A PATH prefix alone cannot override login-shell discovery. Stop and report when isolation is uncertain. Preserve existing sessions, tools and settings. Use existing or user-local prerequisites, never approve sudo or use a provider. See the [brief at v0.22.0](https://github.com/yicheng47/runner/blob/v0.22.0/docs/impls/briefs/1523-native-agent-installers.md).

| Check | Scope / origin | What to verify & why |
| --- | --- | --- |
| **Setup Option A row layout & overflow** | `SET-SETUP-01` (adapted for #1523) | Open Setup in Dark and Runner Light at default and narrow window widths; verify not-installed rows show untruncated/cleanly truncated monospace native commands, `[Copy]` (copies exact command with checkmark feedback), `[Guide]` icon tooltip/link, and `[Install]`, with no `"Installing needs Node.js and npm."` dead-end even when `npm` is absent from `PATH`. Verify TRAE CLI 2.0 shows `[Copy]` + labeled `[Guide]` only. |
| **Settings → Agents list & detail page** | `SET-AGENT-04` (adapted for #1523) | Open **Settings → Agents** in Dark and Runner Light; verify not-installed rows show monospace native commands and Option A controls (`Copy`, `Guide`, `Install`, plus unsupported-version caption preserved when applicable) without row click-propagation glitches. Open a not-installed agent's detail page (e.g. Antigravity CLI or another missing runtime) and verify the new **Install** command box (`Copy`, `Guide`, `Install`) sits cleanly above **Executable** and the **Agents** breadcrumb returns to the list. |
| **Native in-app install lifecycle & post-install discovery** | `SET-SETUP-04` (replaced native flow) | Install from Setup and both Settings entry points, answer a real isolated pi prompt through verified discovery and starter crew refresh. Check foreground input and Hide/×/Escape. Dismiss the pill while running and verify **Show output** beside **Stop** on the agent row returns to the same terminal. Hide it again, wait for amber without focus theft and verify **Answer** replaces **Show output** and preserves history and input. Exercise Stop and Retry. Confirm Update stays in the background. Use an isolated controlled download failure or absent binary to verify failure recovery with Copy, Guide and Retry. |
| **Missing prerequisite fallback** | Feature-specific (#1523) | Run with an isolated `PATH` missing `curl` (macOS/Linux) or missing `winget`/`npm` (Windows); verify affected rows omit **Install**, display `Needs <tool>`, keep the verbatim command + **Copy** + labeled **Guide**, and never show a Node.js dead-end. |
| **Windows native execution** | Feature-specific (Windows) | Verify PowerShell (`irm ... \| iex`), WinGet (`winget install GitHub.Copilot`), OpenCode npm fallback, and post-install Registry/fallback `PATH` detection on Windows including reopening a running task after a missed prompt. Jason deferred Windows live checks until before release on December 12. Record them as Blocked for this run. macOS live QA and both CI platforms remain required for the PR. |

Unchanged runtime chat/mission lifecycles, IME, remote access, and unrelated Settings panes are out of scope for this feature QA pass.
