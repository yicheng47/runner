# #1051 Phase 3 — Per-agent Hooks section in Settings → Agents

Tracking issue: [#1051](https://github.com/yicheng47/runner/issues/1051) (Phase 3; Copilot Phase 4 remains open, so use `Refs #1051`). Work only in `<repo>/.worktrees/feat-1051-agent-hooks` on branch `feat/1051-agent-hooks` (own `target/`; never touch the root checkout or sibling worktrees). Base on `origin/main` (`05c59890` or later).

## Problem and outcome

After #1051 Phases 1, 2, and 4 (Grok/OpenCode), seven of nine agents report status via native OSC 7501 and no longer show the **Status hooks** switch in **Settings → Agents → Launch**, yet **Launch → Command** still injects identity and mission-coordination hooks (`SessionStart`, `UserPromptSubmit`, pi's `-e runner-status.ts`, OpenCode's `tui.mjs`, Copilot's `--plugin-dir`) without telling the user what they do, why they are required, or how to run an agent without Runner hooks.

Outcome: implement [`docs/features/1051-agent-hooks.md`](../../features/1051-agent-hooks.md) matching the signed-off design in `runner/desktop/specs/1051-agent-hooks.pen` (`yeelinks_design` `4abdeee`, boards `gZAha` and `vfPu5`). Every agent's **General** page renders a **Hooks** section directly below **Launch** (and above Claude Code's **Accounts**): read-only for mandatory identity/mission hooks with a plain-terminal (`⌘T` / `Ctrl+Shift+T`) caption, moving Copilot's transitional **Status hooks in chats** switch out of **Launch** into **Hooks**, showing a consistent `Hooks 0` single-row card on Antigravity, TRAE CLI 2.0, and Cursor, and adding matching EN/`zh-CN` sections to the supported-agents guide. The spec and `.pen` file are authoritative.

## Read first

- [`docs/features/1051-agent-hooks.md`](../../features/1051-agent-hooks.md) (in full) and `runner/desktop/specs/1051-agent-hooks.pen` (boards `gZAha` and `vfPu5` in `~/repos/yeelinks/yeelinks_design`).
- `crates/runner-app/src/surfaces/settings/agents/{mod.rs,render.rs,launch.rs,tests.rs}` (`render_agent_page`, `render_launch`, `runtime_section_header`, `runtime_section_caption`, `osc7501_runtimes_hide_status_hooks_switch_while_copilot_keeps_it`).
- `crates/runner-core/src/protocol/runtime.rs` (`RuntimeLaunchOption::StatusHooks`, `RuntimeCommandNote`).
- `crates/runner-app/i18n/{en,zh-hans}.toml` (existing `ui.launch_*` and `ui.agent_*` keys).
- `docs/guide/reference/supported-agents.md` and `docs/guide/zh-CN/reference/supported-agents.md`.

## Deliverables and boundaries

1. **Per-agent Hooks catalog & section (`crates/runner-app/src/surfaces/settings/agents/`):**
   - Add `hooks.rs` with an exhaustive `match runtime` over all 9 `Runtime` variants matching the spec's table (counts `2/2/2/5/1/9/0/0/0`, status sources, mechanisms, events, scopes, descriptions, and zero-hook cards).
   - Render `self.render_hooks(runtime, cx)` on `AgentTab::General` directly after `self.render_launch(runtime, cx)` and before Claude Code's `self.accounts`, on both installed and not-installed agent pages.
   - Remove `RuntimeLaunchOption::StatusHooks` from `render_launch`'s switch loop and render Copilot's interactive **Status hooks in chats** switch (`AGENT_HOOKS_SWITCH_copilot_StatusHooks`) inside Copilot's **Hooks** card, wired to the existing `set_launch_option` path so toggling persists and immediately updates **Launch → Command**.
   - Ensure accent scope pills (`Required for missions`, `Chats toggle · Missions`) and mechanism bars use theme-safe tokens with readable contrast in both dark and Runner Light modes (`vfPu5` `I15x1`).
   - Show the plain-terminal caption below the card for all 6 hook-injecting agents using the platform's `New terminal` shortcut (`⌘T` on macOS, `Ctrl+Shift+T` on Windows/Linux, or live resolved binding).
2. **i18n (`en.toml`, `zh-hans.toml`):** add localized strings for all new headings, status sources, mechanism labels, scope badges, descriptions, zero-hook cards, and captions; keep raw event names and monospace CLI flags untranslated.
3. **Guide docs:** add the matching per-agent **Hooks** subsection under **Agent settings** in `docs/guide/reference/supported-agents.md` and `docs/guide/zh-CN/reference/supported-agents.md`, and update **Launch options** to reflect Copilot's switch moving into **Hooks**.

Non-goals: no changes to `runner-daemon`, `runner-cli`, client protocol, or storage; no disable switch for mandatory hooks; no 4th **Hooks** tab; no Copilot OSC 7501 runtime migration (Phase 4); no edits to `runner.pen`.

## Validation and handoffs

- **`@coder`:** add/update `crates/runner-app/src/surfaces/settings/agents/tests.rs` covering all 9 runtimes (ordering below Launch and above Claude Accounts, zero-hook cards on Antigravity/TRAE/Cursor, no StatusHooks switch in Launch on any agent, Copilot's StatusHooks toggle in Hooks persisting and updating Launch Command preview, and both EN/`zh-hans` locales). Run `cargo test -p runner-app`, `make clippy`, `cargo fmt --all -- --check`, `git diff --check`, and `python3 script/check-guide-translations.py`.
- **`@reviewer`:** review against the spec and `1051-agent-hooks.pen` (`gZAha`, `vfPu5`), checking exhaustive runtime coverage, zero daemon/protocol drift (`frontend-only`), Copilot toggle persistence + Command preview sync, Light/Dark contrast tokens, EN/`zh-hans` parity, and guide translations. Clean review names the live checks and candidate SHA, adds `reviewed`, and posts the reviewed SHA on the PR.
- **`@qa`:** run the spec's macOS Live checks in the development app while holding `script/qa-lock` (Codex/Claude/pi Hooks layout, Copilot switch move + Command preview live update + persistence, Antigravity/TRAE/Cursor `Hooks 0` cards, and Runner Light + Dark + `zh-CN` locale checks). Record pass/fail/blocked with screenshots in `docs/tests/runs/1051-agent-hooks-mac.md`.

## Authorization

Approved crew: **neon trio** (3 agents: Antigravity `gemini-4-neon` coder, Codex `gpt-6.2-astra` reviewer, Codex `gpt-6.2-sol` qa). The crew may commit and push `feat/1051-agent-hooks`, update the draft PR on this branch (mark ready once review is clean, retitle `feat(ui): add per-agent Hooks section in Settings → Agents (#1051 phase 3)`, keep `Refs #1051`, label `frontend-only`, `risk-low`, `needs-live-test`), fold this brief into the implementation commit(s), remove `needs-live-test` once all selected macOS checks pass, and drive CI green on all platforms. Do not merge.
