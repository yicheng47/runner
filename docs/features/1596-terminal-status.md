# 1596 — Plain terminal status and program titles

Tracking issue: [#1596](https://github.com/yicheng47/runner/issues/1596). Status: design signed off 2026-12-14 (Jason); ready for implementation. Design source: `runner/desktop/specs/1596-terminal-status.pen` in `yeelinks_design` (`172fd75`; `Board 1` `amSVK` Option A `JhUrz` + Option F2 `w1Brk`, `Board 2` `LWw7f`).

## Motivation

Plain terminals currently reuse the agent turn-status model: a shell session's `SessionActivityState::Busy` (driven by OSC 133 `C`/`D` marks) and any OSC 7501 reports from a hand-run agent feed into `AgentStatus` (`Activity::Working`) and render the spinning Working circle in Active view, mixed-tab rollups, and remote overviews. A terminal is not an agent taking turns, so the spinner fails in both directions: long-lived foreground programs such as `newsboat`, `nvim`, `htop`, `lazygit`, `tmux`, `ssh`, dev servers, or REPLs spin indefinitely until exit, while hand-run `codex` inside a shell spins inconsistently because none of Runner's Codex chat handling applies. Meanwhile, programs that do not emit OSC 0/2 by default (such as `newsboat`, `htop`, `lazygit`, `cargo nextest`, or stock `nvim`) stay labeled `zsh` unless the user's own shell config sets OSC 2 in `preexec`, and the mission terminal drawer strip and remote overviews ignore live shell titles altogether.

## Design (Option A + Option F2)

The canvas wins on visual detail; this spec wins on behavior.

- **Option A — Quiet static row (`Board 1` `JhUrz`):** Plain terminals drop `Activity::Working` and every agent status/unread/wait glyph across Active view, Projects view, mixed-tab rollups, and remote overviews. A running terminal tab keeps its static accent `square-terminal` icon (`columns-2` when split) and leaves its `16 × 18 px` trailing slot empty at rest, revealing `⋯` on hover and the `⌘N` / `Ctrl+N` shortcut pill on modifier hold with zero height or width shift. Mixed tabs (agents plus terminals) roll up only their agent panes: the row spins while an agent works, shows an unread dot when an agent finishes, and stays quiet when all agent panes are idle even while a terminal pane runs `newsboat` or `cargo nextest`.
- **Option F2 — `Manual` → `Raw OSC 0/2` → `Running command` → `zsh` (`Board 1` `w1Brk`):** Plain terminals carry foreground activity the way Ghostty and Kitty do — through the raw terminal title shown in the 34 px pane header (already status-free and without Stop/Resume in `pane.rs`), the sidebar row, the mission terminal drawer strip, and remote overviews. Explicit OSC 0/2 titles keep spinner glyphs verbatim (such as hand-run Codex's `⠋ Fix OSC 133 | runner` or Claude Code's `✳ Claude Code`) while agent chats continue stripping chrome via `provider_title_clean`. When a foreground program sets no OSC 0/2 title, Ghostty-style shell integration emits `OSC 2` with the running command in `preexec` (so `newsboat`, `htop`, and `cargo nextest` show immediately) and clears `OSC 2` to empty in `precmd` so idle shells fall back to the shell binary (`zsh`, `bash`) without duplicating Active view's project/branch location line.
- **Pane headers and narrow truncation (`Board 2` `LWw7f`):** Full-width and narrow (272 px) split terminal pane headers stay seamless (no bottom hairline under the header, preserving `#1647`), omit all status indicators and lifecycle controls, and truncate long raw titles cleanly with ellipsis while keeping split, maximize, and close buttons unclipped. A user's manual pane or tab rename stays pinned over OSC and command titles until cleared.
- **Runner Light parity (`Board 2` `LWw7f`):** Static accent `square-terminal` / `columns-2` icons (`#00A66A`), frosted selection veil (`#FFFFFF8C`), Rosé Pine Dawn terminal surface (`#F5F1EB`), and raw title contrast derive strictly from `theme::*` tokens.

## Scope

### 1. Decouple plain terminals from agent status and rollups (`runner-app`, `runner-daemon`)

- **Active view (`crates/runner-app/src/surfaces/sidebar/active.rs`):** Stop mapping shell `SessionActivityState::Busy` to `Activity::Working` in `active_session_status`. Exclude `Runtime::is_shell()` sessions from `StatusRollup` entries in both terminal-only tabs and mixed tabs (ignoring shell `program_status` from hand-run OSC 7501 and non-crash baseline activity), while keeping terminal-only tabs in `ActiveGroup::Terminals`, preserving `live` status filtering (`row_matches_status`), and keeping archiving feedback (`mark_archiving_status`) and crashed-shell error handling intact if a crashed shell remains visible.
- **Projects and shared tab rollups (`crates/runner-app/src/surfaces/sidebar/rows.rs`):** Update `tab_status_rollup` so `Runtime::is_shell()` sessions never contribute `Working`, `Unread`, or OSC 7501 `program_status` waits to a tab's rollup (even when an agent is started by hand inside the shell). Keep `archiving_sessions` feedback and `Lifecycle::Error` / `error_since` only when a shell actually crashes.
- **Pane header (`crates/runner-app/src/surfaces/panes/pane.rs`):** Verify plain terminals (`entry.identity.runtime == "shell"`) continue rendering no `pane_status` and no `pane_lifecycle_control`, and ensure raw title changes repaint the focused and unfocused headers cleanly.
- **Daemon internal state (`crates/runner-daemon/src/session/pty_runtime.rs`, `crates/runner-daemon/src/session/state/mod.rs`):** Keep OSC 133 `C`/`D` tracking (`IdleDetector::read_shell_marks`) internal in `runnerd` so `#1366` command-finished notifications and future prompt-boundary features still have command start/end marks; do not surface shell `SessionActivityState::Busy` or shell OSC 7501 reports as user-visible `Working`/attention status on plain terminals. If daemon-side `AgentStatus` stops applying OSC 7501 to shell sessions (or marks shell activity non-agent), keep all existing agent OSC 7501 tests and `#1366` shell-mark tests passing.
- **Remote overview (`crates/runner-daemon/src/companion/core.rs`):** For `SessionKind::Shell`, never emit `Status::Working`, `unread: true`, or agent wait `reason` from shell marks or shell OSC 7501 — map running shells to `Status::Idle` (preserving `Stopped` / `Error` lifecycle when exited/crashed).

### 2. Ghostty-style shell-integration `OSC 2` title fallback (`runner-daemon`)

- **Zsh integration (`crates/runner-daemon/shell-integration/zsh/.zshenv`):** Add a lightweight `OSC 2` title hook alongside `__runner_osc7` and `__runner_osc133`:
  - Before emitting `OSC 2`, detect whether the user's own `precmd`/`preexec`/`chpwd` hooks or `PS1`/`RPS1` already emit `OSC 0` or `OSC 2` (`]0;` or `]2;`), using the same bounded function-graph inspection pattern as `__runner_osc7_sent_elsewhere`. If user config already manages terminal titles, remove Runner's title hooks automatically so Runner never fights Oh My Zsh, Starship, Powerlevel10k, or custom user scripts.
  - On `preexec`: emit `\e]2;<command>\e\\` using the foreground command being started (trimmed to a concise command summary — e.g. `newsboat`, `cargo nextest`, `nvim pane.rs` — stripping leading env assignments or whitespace and capping length so huge multi-line shell commands stay readable and never break control sequences).
  - On `precmd`: emit `\e]2;\e\\` (empty OSC 2) so Runner clears the previous command's title and falls back to the shell binary (`zsh`) via `default_label`.
  - When a foreground program emits its own `OSC 0/2` after `preexec` (such as `codex`, `claude`, `nvim` with `:set title`, or `newsboat` with `notify-xterm yes`), its title naturally overwrites `preexec` in the same VT title slot and stays visible until `precmd` clears it on exit.
- **Bash integration (`crates/runner-daemon/shell-integration/bash/runner.bash`):** Mirror the same self-disabling `OSC 2` behavior where bash supports it cleanly: clear `OSC 2` in `PROMPT_COMMAND` (`precmd` equivalent) and emit the running command before execution (via `DEBUG` trap guarded against recursive/prompt invocations and chained without clobbering a user's existing `DEBUG` trap, or `PS0` where safe), backing off immediately if the user's `PROMPT_COMMAND`/`PS1` already emits `]0;` or `]2;`.
- **Shells without integration (fish, Windows PowerShell/cmd):** Continue using explicit `OSC 0/2` when emitted and falling back to `default_label` (`fish`, `pwsh`, `cmd`); do not add cross-platform foreground-process polling in this issue.
- **Title precedence (`crates/runner-core/src/protocol/session_title.rs`, `crates/runner-terminal/src/terminal/model.rs`):** Keep existing `preferred_title` and `TerminalModel` shell behavior: `1) manual row.title` → `2) raw sanitized OSC 0/2 (empty string clears back to None)` → `3) default_label` (shell binary basename). Verify empty `OSC 2` (`\e]2;\e\\`) clears `TerminalModel`'s held title to `""` and fires `terminal_metadata_changed` so the header and sidebar immediately return from `newsboat` to `zsh`.

### 3. Live shell titles across mission drawer and remote windows (`runner-app`, `runner-daemon`)

- **Mission terminal drawer strip (`crates/runner-app/src/surfaces/mission_workspace/view.rs`):** Replace `entry.default_label()` in `render_mission_drawer_strip` with the live shell label (`entry.label(live_title.as_deref())`, reading the attached local/remote terminal's `title()`), falling back to `default_label()` when empty.
- **Remote host overview (`crates/runner-daemon/src/companion/core.rs`) and remote client (`crates/runner-app/src/surfaces/front_page/model.rs`, `crates/runner-app/src/surfaces/remote_client/`):** Because shell titles are transient and not persisted to SQLite `sessions.live_title`, read the in-memory live title from `SessionManager::terminal_model(&id)` when building `SessionKind::Shell` overview entries (when `row.title` is unset), and prefer the attached remote `TerminalMirror::title()` in local/remote pane headers and sidebar rows when available.

### 4. Redraw budget for ~10 Hz raw animating titles (`runner-app`, `runner-terminal`)

- **Problem:** A hand-run `codex` or TUI in a plain terminal animates its raw `OSC 2` title at ~10 Hz. Today, every shell title change calls `events.terminal_metadata_changed(id)` → `TerminalMirror` metadata refresh → `AppStore` `labels_changed` → increments `revisions.terminal_wake` → notifies `NativeRoot` and `Sidebar`.
- **Requirement:** Keep ~10 Hz raw title updates from reintroducing the redraw cost fixed in `#814` and `#1536`:
  - Updating one shell pane's raw title must never re-render sibling terminal surfaces, unchanged split panes, or the right side panel (`0` extra renders in `redraw_tests.rs`).
  - Coalesce/throttle shell `terminal_metadata_changed` / `terminal_wake` title notifications for sidebar repaints (or isolate pane-header title rendering and coalesce rapid shell title ticks around ~100–125 ms) so a 10 Hz title burst produces bounded, cheap header/row updates rather than full-window or per-chunk churn, while still keeping single title transitions (such as `zsh` → `newsboat` → `zsh`) feeling immediate.
  - Keep agent chat title handling unchanged: `osc_provider_title` continues stripping spinner frames for agent chats so spinner-only agent title updates still produce zero metadata refreshes.

### 5. Guide pages affected

- `docs/guide/concepts/sessions.md` and `docs/guide/zh-CN/concepts/sessions.md` — clarify under **Read the state** that Working/Idle indicators apply to agents, while plain terminals show activity through the foreground program's title instead of a spinner.
- `docs/guide/guides/chats-and-windows.md` and `docs/guide/zh-CN/guides/chats-and-windows.md` — document that plain terminal headers and sidebar rows show the foreground program's raw title (including running commands via zsh/bash shell integration) with no status indicator, that mixed split tabs roll up agent status only, and that a manual rename stays pinned until cleared.

### Non-goals

- Adding passive bell or OSC 9/777/99 notification badges to terminal sidebar rows (rejected Option B; deferred to [#1366](https://github.com/yicheng47/runner/issues/1366)).
- Showing `cwd` at an idle shell prompt instead of `zsh` (rejected Option F1; users whose own prompt emits OSC 0/2 still keep their prompt's title).
- Cross-platform PTY foreground-process polling for fish/Windows PowerShell/cmd titles.
- Removing OSC 133 `C`/`D` shell integration marks (retained internally for `#1366`) or refactoring full shell/agent lifecycle separation ([#795](https://github.com/yicheng47/runner/issues/795)).

## Implementation Phases

1. **Status and rollup decoupling:** Update `active.rs`, `rows.rs`, `companion/core.rs`, and any daemon shell-status guard so plain terminals never surface `Working`, shell OSC 7501 waits, or unread badges in Active view, Projects view, mixed tabs, or remote overviews; update existing sidebar/active/remote tests that asserted shell `Working` spinners.
2. **Shell integration `OSC 2` and live title surfaces:** Add self-disabling `OSC 2` `preexec`/`precmd` hooks to `zsh/.zshenv` and `bash/runner.bash`, verify empty `OSC 2` clears `TerminalModel` title back to `""` (`zsh` fallback), wire live titles into `render_mission_drawer_strip` and `companion/core.rs` shell overview entries, and add shell-integration + unit tests.
3. **Redraw isolation and verification:** Measure and bound ~10 Hz raw shell title redraws in `runner-app` (`redraw_tests.rs`), update EN and `zh-CN` guide pages (`script/check-guide-translations.py`), and run automated + live checks.

## Verification

### Automated

- **Shell integration (`runner-daemon`):** Zsh and bash integration tests verifying: (a) `preexec` emits `OSC 2` with the running command (`newsboat`, `cargo nextest`, env-prefixed commands) and `precmd` emits empty `OSC 2` clearing back to `""`; (b) a foreground program's own `OSC 2` overrides `preexec` until exit; (c) user shell configs that already emit `]0;` or `]2;` cause Runner's `OSC 2` hook to self-disable without disturbing `OSC 7` or `OSC 133`; (d) OSC 133 `C`/`D` marks still reach `IdleDetector`.
- **Status and rollup (`runner-app`, `runner-daemon`):** Unit and visual tests confirming: (a) Active view `TERMINALS` rows have empty `StatusRollup` even when `session_activity` is `Busy` or shell OSC 7501 is received; (b) Projects and Active mixed tabs (`Agent + Shell`) spin only when the agent works, show unread only when the agent is unread, and stay quiet when the agent is idle while the shell runs; (c) terminal-only tabs remain visible under Active's `Running` filter; (d) remote overview maps running `SessionKind::Shell` to `Status::Idle` and reports live shell titles.
- **Titles and mission drawer (`runner-core`, `runner-terminal`, `runner-app`):** Tests confirming raw glyphs survive in plain shells (`⠋ Fix OSC 133 | runner`), empty `OSC 2` reverts title to `zsh`, manual renames stay pinned over live OSC/command titles, and mission drawer strip tabs reflect live shell titles.
- **Redraw regression (`runner-app`, `redraw_tests.rs`):** Feed a rapid ~10 Hz sequence of changing raw shell `OSC 2` titles (`⠋`/`⠙`/`⠹`…) on a split pane and assert sibling terminal surfaces, unchanged panes, and the right side panel record `0` extra renders while the shell's pane header and sidebar row update cleanly.
- **Gates:** `make verify`, `python3 script/check-guide-translations.py`, and `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` for any new or changed test waiting on real PTY/shell/daemon background work.

### Live checks (macOS, Dark and Runner Light)

Selected under `AGENTS.md` Test Scope because this changes sidebar status rendering, pane header and drawer title behavior, injected shell integration, and live ~10 Hz terminal redraws.

| Check | Platform | Why |
| :--- | :--- | :--- |
| **#1596 Long-lived no-OSC TUI (`newsboat` / `nvim`)** | macOS | Open a plain terminal tab in Active view and Projects view; launch `newsboat` (or `nvim` without `:set title`) and confirm the pane header and sidebar row update from `zsh` to `newsboat` with no spinning Working circle, hover still reveals `⋯` and `⌘` still reveals `⌘N`, and quitting returns the title to `zsh`. |
| **#1596 Hand-run `codex` raw animating title & redraws** | macOS | Run `codex` directly inside a plain terminal pane alongside an idle split pane, give it a tiny prompt in `/tmp`, and confirm the raw animating title (`⠋ …`) appears in the pane header and sidebar with no agent Working spinner and smooth responsiveness (no CPU/redraw spike). |
| **#1596 Mixed agent + terminal split tab** | macOS | Split a Claude Code (or pi on DeepSeek) chat with a plain terminal running a long command (`sleep 30` / `newsboat`); confirm the sidebar row stays quiet while the agent is idle, spins only while the agent works, and shows the unread dot only when the agent completes. |
| **#1596 Manual rename, narrow split & mission drawer** | macOS | Manually rename a terminal pane and confirm the manual name stays pinned while running commands; shrink a split pane to narrow width (~272 px) and confirm long raw titles truncate without clipping header actions; open a mission terminal drawer, run a command, and confirm the drawer tab updates from `zsh` to the running command. |
| **#1596 Runner Light parity** | macOS | Switch to Runner Light and inspect Active view `TERMINALS` rows, mixed tab rows, and split terminal pane headers (`newsboat` + animating title) for accent icon contrast, frosted selection veil, seamless header ground, and zero visual clipping. |

Windows and Linux share the GPUI sidebar/header/rollup logic and are covered by CI automated tests; bash shell integration is covered by automated Unix tests on macOS/Linux CI. Record native Windows/Linux live checks as not run if unavailable.
