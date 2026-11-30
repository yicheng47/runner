# 1051 Phase 3 — Per-agent Hooks section in Settings → Agents

Tracking issue: [#1051](https://github.com/yicheng47/runner/issues/1051) (Phase 3; Copilot Phase 4 remains open on the same tracker, so this pull request uses `Refs #1051`). Design signed off by Jason on 2026-11-30 in `runner/desktop/specs/1051-agent-hooks.pen` (`yeelinks_design` `4abdeee`, boards `gZAha` and `vfPu5`). Because all behavior changes live in `runner-app` UI, i18n strings, and user docs with no daemon, CLI, client protocol, or storage behavior changes, this pull request carries `frontend-only`, `risk-low`, and `needs-live-test`.

Code references are to `main` at `05c59890` (2026-11-30).

## Motivation

Phases 1, 2, and 4 (Grok and OpenCode) of [#1051](https://github.com/yicheng47/runner/issues/1051) moved seven of Runner's nine agents onto native OSC 7501 terminal status and dropped their status hooks, removing the old **Status hooks** switch from **Settings → Agents → Launch** on every agent except Copilot. Today the **Command** preview still shows `-c hooks.<event>=[…] × 2`, `--settings {"hooks":{…2 events}}`, `-e <Runner data>/pi-hooks/runner-status.ts`, or `--plugin-dir <Runner data>/copilot-hooks` labeled `identity hook`, without explaining what Runner injects, why those hooks are required, or how to run an agent without any Runner hooks.

## Decisions

Signed off by Jason on 2026-11-30 (`runner/desktop/specs/1051-agent-hooks.pen`, `4abdeee`):

1. **Placement — Option A (`gZAha`, `MhBvz`).** Every agent's **General** tab gets a dedicated **Hooks** section directly below **Launch** (and above **Accounts** on Claude Code), using the existing section-header + `SettingsCard` + caption rhythm. The tab strip stays `General | Skills | MCP`.
2. **Read-only for mandatory hooks — no disable switch.** Codex, Claude Code, Grok (macOS/Linux), pi, and OpenCode have no switch to turn off Runner's remaining hooks: status already comes from terminal OSC 7501, and the injected hooks are required for chat resume, `/clear` rekeying, transcript error/interrupt checks, and mandatory mission delivery confirmation or draft holds. A quiet caption below the card tells users who want zero Runner hooks (or to bypass Runner reporting for Grok's persistent Unix hooks file when `RUNNER_HOOK_EXECUTABLE` is unset) to open a plain terminal tab (`⌘T` on macOS, `Ctrl+Shift+T` on Windows and Linux).
3. **Copilot's transitional switch moves into `Hooks` (`vfPu5`, `eOSab`).** Copilot is the only agent still registering optional status hooks in chats (13 total plugin events: `SessionStart` plus 12 other subscribed events). Its existing **Status hooks** switch moves out of **Launch** and into the top row of Copilot's **Hooks** card (titled **Status hooks in chats** with the `Chats` badge), keeping the exact same `RuntimeLaunchOption::StatusHooks` persistence and immediate **Launch → Command** preview sync. When Copilot Phase 4 later migrates Copilot to OSC 7501, deleting that single row makes Copilot match Codex/Claude/Grok with no changes to **Launch**.
4. **Consistent zero-hook state across all nine agents (`vfPu5`, `Ks1OT`).** Antigravity CLI, TRAE CLI 2.0, Cursor, and Grok Build on Windows still render the **Hooks** section (`Hooks 0`) with a calm single-row card stating that no status or coordination hooks are injected (explicitly distinguishing Antigravity's separate `--settings` chat-title callback and Cursor's local `~/.cursor` watcher on macOS/Linux), so every agent page answers the same transparency question consistently.
5. **Guide parity.** `docs/guide/reference/supported-agents.md` and `docs/guide/zh-CN/reference/supported-agents.md` get a matching per-agent **Hooks** section (and update **Launch options** to reflect Copilot's switch moving into **Hooks**).

## Scope

### Settings → Agents → General → Hooks (`crates/runner-app/src/surfaces/settings/agents/`)

Render `self.render_hooks(runtime, cx)` on `AgentTab::General` directly after `self.render_launch(runtime, cx)` and before Claude Code's `self.accounts` (`crates/runner-app/src/surfaces/settings/agents/render.rs`, `render_agent_page`), for both installed and not-installed agent pages (matching `render_launch`).

Each agent's **Hooks** section has three parts (`gZAha`, `vfPu5`):

- **Section header:** Left side uses `runtime_section_header(i18n("ui.hooks"), Some(count))` (`Hooks` + muted count badge `0`, `1`, `2`, `5`, or `13`). Right side shows the agent's status source label: `Status: Terminal (OSC 7501)` in `theme::accent()` for OSC 7501 agents, `Status: Hooks plugin` in `theme::muted()` for Copilot, and `Status: Terminal activity` in `theme::muted()` for Cursor.
- **Card (`SettingsCard`):**
  - **Agents with injected/installed hooks (Codex, Claude Code, Grok on macOS/Linux, pi, OpenCode, Copilot):**
    - Top mechanism bar (tinted `theme::raised()`, compact horizontal padding matching the design): short mechanism label on the left and monospace CLI/env/config mechanism on the right.
    - For **Copilot only**, the first row below the mechanism bar is the interactive **Status hooks in chats** (`Chats` badge) toggle bound to `RuntimeLaunchOption::StatusHooks` (same `set_launch_option` action and disabled-while-saving behavior as before). Toggling it refreshes the **Launch → Command** preview above immediately. Remove `RuntimeLaunchOption::StatusHooks` from `render_launch`'s switch loop so it is never duplicated.
    - One read-only row per injected hook (or grouped status-hook row on Copilot): monospace event name on the left, scope badge on the right (`Chats & missions` in muted pill; `Required for missions` or `Chats toggle · Missions` in subtle accent pill with light/dark readable contrast per `I15x1`), and concise wrapped description below explaining what Runner uses it for.
  - **Zero-hook agents (Antigravity CLI, TRAE CLI 2.0, Cursor, and Grok on Windows):**
    - A single calm row with a leading 16 px icon (`circle-check.svg` in `theme::accent()` for Antigravity, TRAE CLI 2.0, and Grok on Windows; `folder-search.svg` in `theme::muted()` for Cursor), title (`No hooks injected` / `No status or coordination hooks` / `No CLI hooks injected`), and concise explanation.
- **Footer caption (`runtime_section_caption`):** Shown below the card for all agents that inject/install hooks (Codex, Claude Code, Grok on macOS/Linux, pi, OpenCode, Copilot), stating how Runner wires them automatically (or noting Grok's persistent `hooks/runner-status.json` file staying inert without `RUNNER_HOOK_EXECUTABLE`, or Copilot's plugin) and pointing users to a plain terminal tab using the platform shortcut (`⌘T` on macOS, `Ctrl+Shift+T` on Windows and Linux — or the live resolved `New terminal` binding if rebound). Zero-hook cards need no plain-terminal escape caption.

### Per-agent hook catalog (exhaustive across all 9 `Runtime` variants)

Keep the per-agent hook metadata in a dedicated `crates/runner-app/src/surfaces/settings/agents/hooks.rs` module with an exhaustive `match runtime` over `Runtime` so adding any new runtime requires declaring its Hooks metadata. Every table entry below reflects the shipped adapters on `main` at `05c59890`:

| Agent | Count | Status source | Mechanism (right mono) | Rows (Event · Scope · Purpose) |
| --- | ---: | --- | --- | --- |
| **Codex** | 2 | Terminal (OSC 7501) | `-c hooks.<event> · runnerd IPC` | `SessionStart` (`Chats & missions`): conversation ID and transcript path for resume, `/clear`, and Interrupted / API-error checks. `UserPromptSubmit` (`Required for missions`): confirms a delivered mission prompt started a turn before Runner clears or retries inbox delivery. |
| **Claude Code** | 2 | Terminal (OSC 7501) | `--settings {"hooks":{…2 events}}` | `SessionStart` (`Chats & missions`): conversation ID and transcript path for resume, `/clear`, and Claude account-switch continuity. `UserPromptSubmit` (`Required for missions`): confirms a delivered mission prompt started a turn before Runner clears or retries inbox delivery. |
| **Grok Build** | 2 (macOS/Linux) / 0 (Windows) | Terminal (OSC 7501) | `hooks/runner-status.json · runnerd IPC` (macOS/Linux) / — (Windows) | On macOS and Linux: `SessionStart` (`Chats & missions`): conversation ID for resume and `/clear` tracking. `UserPromptSubmit` (`Required for missions`): confirms a delivered mission prompt started a turn before Runner clears or retries inbox delivery. Config persists in `GROK_HOME/hooks/runner-status.json` and stays inert without `RUNNER_HOOK_EXECUTABLE`, so a plain terminal bypasses Runner hook reporting. On Windows: zero-hook card (`circle-check.svg`): **No hooks injected** — Runner does not install Grok hooks on Windows; status comes natively from terminal OSC 7501. |
| **pi** | 5 | Terminal (OSC 7501) | `-e runner-status.ts · runnerd IPC` | `session_start` (`Chats & missions`): session ID and session file path for resume and `/clear` rekeying. `input` (`Required for missions`): confirms a delivered mission prompt was received before clearing delivery. `editor_draft` (`Required for missions`): detects unsent composer text so Runner holds incoming crew messages until the draft clears. `ui_prompt_start / end` (`Chats & missions`): tracks interactive extension dialogs so Runner marks the session waiting on input. `session_shutdown` (`Chats & missions`): stops draft polling cleanly when pi exits. |
| **OpenCode v2** | 1 | Terminal (OSC 7501) | `OPENCODE_CLI_CONFIG_CONTENT · tui.mjs` | `Root session ID poll` (`Chats & missions`): polls the active root session ID from OpenCode's TUI router for resume and `/clear` rekeying. |
| **Copilot CLI** | 13 | Hooks plugin | `--plugin-dir <Runner plugin>` | Interactive toggle row: **Status hooks in chats** (`Chats`). `SessionStart` (`Always · Chats & missions`): conversation ID so Runner can resume Copilot chats. `Status hooks (12 events)` (`Chats toggle · Missions`): `SessionEnd`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `PermissionRequest`, `Notification`, `Stop`, `ErrorOccurred`, `PreCompact`, `SubagentStart`, `SubagentStop` — tracks tools, approvals, notifications, compaction, and turn completion until Copilot moves to OSC 7501. |
| **Antigravity CLI** | 0 | Terminal (OSC 7501) | — | Zero-hook card (`circle-check.svg`): **No status or coordination hooks** — Runner injects no status or mission-coordination hooks into Antigravity; status comes natively from terminal OSC 7501. A separate `--settings` chat-title callback (`runner hook title`) still updates the chat title. |
| **TRAE CLI 2.0** | 0 | Terminal (OSC 7501) | — | Zero-hook card (`circle-check.svg`): **No hooks injected** — Runner launches TRAE CLI 2.0 with no hook scripts or extensions; status comes natively from terminal OSC 7501. |
| **Cursor** | 0 | Terminal activity | — | Zero-hook card (`folder-search.svg`): **No CLI hooks injected** — Runner adds no hook flags to Cursor; on macOS and Linux, Runner watches `~/.cursor` session files locally to support chat resume. |

### Internationalization (`en.toml` and `zh-hans.toml`)

All headings, status-source labels, mechanism labels, scope badges, hook descriptions, zero-hook cards, and plain-terminal captions live in `crates/runner-app/i18n/en.toml` and `crates/runner-app/i18n/zh-hans.toml`. Raw event names (`SessionStart`, `UserPromptSubmit`, `session_start`, `input`, `editor_draft`, `ui_prompt_start / end`, `session_shutdown`) and monospace CLI/env flags remain untranslated.

### Non-goals

- No changes to daemon hook injection, `StatusHooks` adapters, `RuntimeLaunchOptions` wire format, or Copilot's runtime behavior (Copilot's OSC 7501 migration stays in Phase 4).
- No new disable toggle for mandatory identity or mission hooks.
- No 4th **Hooks** tab on Settings → Agents.
- No changes to `runner.pen` (deferred to post-ship product canvas reconciliation per design repo conventions).

## Guide pages

- `docs/guide/reference/supported-agents.md` and `docs/guide/zh-CN/reference/supported-agents.md`:
  - Add a **Hooks** subsection under **Agent settings** (right after **Launch options**) with a per-agent table matching the 9-agent catalog above (status source, injected mechanism, events and what each provides, and the plain-terminal escape hatch for running any CLI with zero Runner hooks).
  - Update **Launch options** to note that Copilot's **Status hooks in chats** switch lives in the **Hooks** section rather than **Launch**.

## Verification

### Automated

- **Exhaustive coverage & UI rendering (`crates/runner-app/src/surfaces/settings/agents/tests.rs`):**
  - Every `Runtime` variant renders an `AGENT_HOOKS_<runtime>` section on `General` (both installed and not-installed) positioned below `AGENT_LAUNCH_<runtime>` and, on Claude Code, above Accounts.
  - `render_launch` never renders a `StatusHooks` switch on any runtime; only Copilot renders the `StatusHooks` switch inside `AGENT_HOOKS_copilot` (`AGENT_HOOKS_SWITCH_copilot_StatusHooks`), and toggling it updates `RuntimeLaunchOptions::status_hooks` and refreshes the Launch command preview.
  - Zero-hook cards (Antigravity, TRAE CLI 2.0, Cursor, and Grok on Windows) render with count `0` and no switch (distinguishing Antigravity's separate `--settings` chat-title callback and Cursor's `~/.cursor` watcher); Codex, Claude Code, Grok on macOS/Linux, pi, and OpenCode render their expected counts (`2`, `2`, `2`, `5`, `1`) with no disable switch and the plain-terminal caption (with Grok's `RUNNER_HOOK_EXECUTABLE` reporting caveat on Unix), and Copilot renders count `13` (`SessionStart` plus 12 status hook events).
  - Both `Locale::English` and `Locale::SimplifiedChinese` resolve every new i18n key cleanly (no missing keys or untranslated placeholders).
- **Gates:** `cargo test -p runner-app`, `make clippy`, `cargo fmt --all -- --check`, `git diff --check`, and `python3 script/check-guide-translations.py`.

### Live checks

On the macOS development app by `qa` holding `script/qa-lock`, recorded with screenshots in `docs/tests/runs/1051-agent-hooks-mac.md`:

| Check | Why |
| --- | --- |
| Codex / Claude Code / Grok / pi Hooks layout | Verify **Hooks** renders below **Launch** (and above **Accounts** on Claude Code) with crisp spacing, readable monospace event names, aligned scope badges, and the plain-terminal `⌘T` caption (including Grok's `hooks/runner-status.json` / `RUNNER_HOOK_EXECUTABLE` reporting caveat and `pi`'s 5-row extension list with no clipping or crowding). |
| Copilot **Status hooks in chats** switch | Verify `Hooks 13` (`SessionStart` + `Status hooks (12 events)`), that the switch moved out of **Launch** into **Hooks**, toggling it off and back on persists across reopening the agent page, and the **Launch → Command** preview updates live (`--plugin-dir` switches between status plugin and identity plugin in Chat preview while Mission preview stays `Always in missions`). |
| Zero-hook agents (Antigravity, TRAE CLI 2.0, Cursor) | Verify each shows `Hooks 0` with its calm single-row card (Antigravity's separate `--settings` chat-title callback note, TRAE `No hooks injected`, Cursor `~/.cursor` watcher note) and no switch. |
| Light and Dark mode + Chinese locale | Switch Appearance to Runner Light and back to Dark, and check `zh-CN` locale on at least Codex and Copilot so accent pills (including Runner Light's green pill contrast), borders, wrapped Chinese copy, and count badges remain legible with no clipping or overlap. |

No existing live regression case outside Settings → Agents is affected by this read-only section and Copilot switch move; `TERM-*`, `REMOTE-*`, and agent session runtime checks are unchanged.
