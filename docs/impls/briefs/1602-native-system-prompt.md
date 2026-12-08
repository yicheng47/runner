# Mission brief: #1602 — Native file-backed role instructions (Claude Code, pi, OpenCode)

## 1. Starting point

- **Issue:** [#1602](https://github.com/yicheng47/runner/issues/1602) (`feat: deliver role system_prompt through each runtime's native system/agent channel`; signed off 2026-12-07 and narrowed to **file-backed channels only** on 2026-12-08 after closing oversized PR #1613).
- **Branch & worktree:** `feat/1602-native-system-prompt` at `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1602-native-system-prompt` (base: `84b97140` on `origin/main`). Stay strictly inside this worktree with its own `target/` (never share `CARGO_TARGET_DIR`).
- **Parallel work in flight (do not touch or assume merged):** `.worktrees/feat-1330-customizable-sidebar`, `.worktrees/feat-1437-split-animation`, `.worktrees/feat-1590-lightweight-projects`, `.worktrees/fix-1154-windows-nerd-font-fallback`, and draft PR #1607 (`feat/1527-generic-runtime-adapter`).

## 2. Authoritative spec & simplicity bar

- **Spec (wins on all details):** `docs/features/1602-native-system-prompt.md`.
- **Scope (3 file-backed runtimes only, gated on existing `catalog.min_version`, fail-open on unknown versions):**
  - **Claude Code:** `--append-system-prompt-file <path>` (fresh, resume, direct fork).
  - **pi:** `--append-system-prompt <path>` (fresh direct, updated static-vs-goal member split, resume, direct fork).
  - **OpenCode v2:** append `<path>` into `OPENCODE_CONFIG_CONTENT.instructions` on `--standalone` (preserving existing config + Windows ASCII case-folded env precedence).
- **Explicit non-goals (DO NOT TOUCH):** Keep Codex, Grok, Antigravity, Cursor Agent, Copilot, and TRAE CLI 2.0 completely unchanged on Turn-1 delivery — do NOT touch `runtimes/{codex,grok,antigravity,cursor_agent,copilot,trae}/`, do NOT add `codex app-server` `config/read` or `session/process/bounded.rs`, do NOT add Windows 30,000-UTF-16 inline-argv budgeting or native-`.exe` PTY-queue fallback, and do NOT add a new Settings switch, role field, SQL migration, or Pencil frame.
- **Keep it lean:** Prior PR #1613 was closed specifically because inline/Codex abstractions bloated daemon prod code to +4,125 lines. Extend existing `PromptChannels`, `LaunchContext`, `router/prompt.rs`, `system_prompt.rs`, and `custom_flags.rs` directly — aim for a clean, idiomatic ~800–1,400 prod-line diff with zero speculative abstractions.

## 3. Read first

- `docs/features/1602-native-system-prompt.md` (read in full before editing code)
- `crates/runner-daemon/src/runtimes/{mod,custom_flags,claude_code/mod,pi/mod,opencode/mod,opencode/config}.rs`
- `crates/runner-daemon/src/router/prompt.rs`
- `crates/runner-daemon/src/session/{system_prompt,launch_definition}.rs`
- `crates/runner-daemon/src/session/manager/{direct_spawn,mission_spawn,resume,fork,spawn_spec,lifecycle,output,mod}.rs`
- `crates/runner-daemon/src/ops/{mission.rs,mission/roles.rs,mission/roster.rs,runtime.rs}`
- `crates/runner-app/i18n/{en,zh-hans}.toml`

## 4. Deliverables

1. **Core prompt split, snapshots & generation-scoped files:** Direct chats pass `role.system_prompt` natively with empty Turn 1 unless `initial_prompt` is provided; native mission members put `TEAM_COORDINATION_PREAMBLE` (+ one sentence on checking `runner mission feed` for the latest goal after compaction) + optional `== Team conventions ==` + optional `== Your brief ==` in the prompt file and send `== Mission goal ==` (or the spec's short empty-goal kickoff) in Turn 1; add `FIRST_TURN_ARGV_MAX_BYTES` check on combined direct `persona + initial_prompt` as well as fresh members; persist layout + snapshotted native member instructions in `launch_definition_json` with backwards-compatible legacy decoding (pre-feature threads stay on their original layout); replace `<session-id>.md` with atomic `0600` generation-scoped `<session-id>-<generation>.md` owned by `PendingMissionSpawn`/`SessionHandle` (fixing the Restart unlink race and `fork.rs` error-exit leaks).
2. **Three adapters:** Wire Claude Code (`--append-system-prompt-file`), update pi to the new member split, and pass `system_prompt` into `launch_context_env` in `spawn_spec.rs` so OpenCode merges the path into `OPENCODE_CONFIG_CONTENT.instructions` (Windows case-folded role-over-shell precedence; malformed JSON/non-array `instructions` preserved with fresh Turn-1 fallback or pre-spawn error on pinned native resume).
3. **Conflicts, preview, i18n, docs:** Reserve `--append-system-prompt-file` (Claude) and `--append-system-prompt` (pi) in `custom_flags.rs` (`every_composed_flag_across_all_runtimes_is_reserved`), handle pre-existing conflicting prompt flags (`--append-system-prompt*`, `--system-prompt*`, `--agent` on Claude; `--system-prompt*` on pi) via fresh Turn-1 fallback + source warning and pinned-resume refusal; update Command Preview (`takes_value`, `<role instruction file>` with `FromRole`/mission notes, OpenCode prepended redacted env row, zero real file writes); revise the 3 Restart/closed-PTY keys in `crates/runner-app/i18n/{en,zh-hans}.toml`; update `docs/arch/runtime-integration.md` and EN/`zh-CN` `docs/guide/{concepts/roles,concepts/missions,guides/chats-and-windows,reference/supported-agents}.md`.

## 5. Validation and handoffs

- **`@coder`:** Implement cleanly, add focused automated tests covering the spec's Verification matrix, loop new async/artifact tests 20× via `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'` (state exact filter and count), and run `RUST_TEST_THREADS=4 make verify`, `python3 script/check-guide-translations.py`, and `git diff --check`. Do not launch the desktop app. Hand off working-tree diff to `@reviewer` first (no commit/push/PR before clean review). After clean review and `@qa`'s passing macOS run, fold this brief into the implementation commit (keep `docs/features/1602-native-system-prompt.md`, `docs/features/README.md`, and `docs/tests/runs/1602-native-system-prompt-mac.md`), push, open a non-draft PR against `main`, and drive CI green on all platforms.
- **`@reviewer`:** Audit the full working-tree diff against the spec — specifically verify zero dead abstractions, zero unintended edits to deferred runtimes (`codex`, `grok`, `antigravity`, `cursor_agent`, `copilot`, `trae`), Restart/generation unlink safety, `launch_definition_json` legacy decoding, OpenCode Windows env folding, `custom_flags.rs` conflicts, preview redaction, EN/`zh-CN` doc parity, and 20× stress tests. Name exact macOS live QA checks for `@qa` in the clean review; after PR creation, comment with the reviewed head SHA and apply `reviewed`.
- **`@qa`:** Acquire `script/qa-lock acquire --timeout 540` before building/launching the dev app, protect pre-existing dev user sessions untouched, and release once UI exits and QA artifacts are archived. Run the spec's macOS live QA checks in fresh `/tmp` folders: use **DeepSeek only (`deepseek/deepseek-flash`)** for `pi` and `opencode` (hard backend rule), and use Jason's approved DeepSeek-backed profile **`~/.claude-deepseek`** (`CLAUDE_CONFIG_DIR=/Users/jason/.claude-deepseek`, unset `ANTHROPIC_API_KEY`, `haiku` → `deepseek-flash`) for Claude Code (removing only QA folder trust entries added to `~/.claude-deepseek/.claude.json` at cleanup). Record SHA, CLI versions, screenshots, outcomes, and pending Windows checks in `docs/tests/runs/1602-native-system-prompt-mac.md`.

## 6. Authorization

Jason approved a fresh **`neon trio`** (`coder`, `reviewer`, `qa`, 3 agents) for `#1602` (file-backed only). Authorized to commit and push `feat/1602-native-system-prompt` (folding this brief into the implementation commit before final push), open a non-draft PR against `main` linking `Refs #1602` (Codex/Grok/Antigravity stay deferred) with `risk-medium` and `needs-live-test` (Windows live QA pending; GitHub adds `core-review` automatically and `@reviewer` adds `reviewed` on the final head SHA), and drive CI green on all platforms. Do not merge.
