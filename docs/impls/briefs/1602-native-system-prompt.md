# Mission brief: #1602 — Native role instructions for chats and mission members

## 1. Starting point

- **Issue:** [#1602](https://github.com/yicheng47/runner/issues/1602) (`feat: deliver role system_prompt through each runtime's native system/agent channel`; `needs-design` dropped after Jason's 2026-12-07 sign-off).
- **Branch & worktree:** `feat/1602-native-system-prompt` at `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1602-native-system-prompt` (base: `43b95391` on `origin/main`). Stay strictly inside this worktree with its own `target/` (never share `CARGO_TARGET_DIR`).
- **Parallel work in flight (do not touch or assume merged):** `.worktrees/feat-1329-mission-wait`, `.worktrees/feat-1330-customizable-sidebar`, `.worktrees/feat-1590-lightweight-projects`, `.worktrees/fix-1154-windows-nerd-font-fallback`, and draft PR #1607 (`feat/1527-generic-runtime-adapter`).

## 2. Authoritative spec & boundaries

- **Spec (wins on all details):** `docs/features/1602-native-system-prompt.md`.
- **Native delivery (5 verified runtimes, gated on existing `catalog.min_version`, fail-open on unknown versions):** Claude Code (`--append-system-prompt-file <path>`), Codex (`-c developer_instructions=<TOML string>` with bounded fresh `config/read` + persisted prefix), pi (`--append-system-prompt <path>` on the new member split), OpenCode (`OPENCODE_CONFIG_CONTENT.instructions` path append on `--standalone`, Windows case-folded env key), and Grok Build (`--rules <text>`).
- **Turn-1 fallback:** Antigravity (`1.5.25` tool-loss/partial-replacement/visibility blocker — zero `~/.gemini/config/agents/` files, never `--add-dir`), Cursor Agent, Copilot, and TRAE CLI 2.0.
- **Channel split:** Direct role chats deliver `role.system_prompt` natively and start quietly with empty Turn 1 unless `initial_prompt` is provided. Native mission members deliver `TEAM_COORDINATION_PREAMBLE` + `== Team conventions ==` + `== Your brief ==` natively, and `== Mission goal ==` (or the spec's short empty-goal kickoff) in Turn 1.
- **Non-goals:** No new Settings switch, role form field, or Pencil frame; no SQL migration (uses `launch_definition_json`); leave `#1527` (PR #1607) and `#577` to their own branches.

## 3. Read first

- `docs/features/1602-native-system-prompt.md` (read in full first)
- `crates/runner-daemon/src/runtimes/{mod,custom_flags}.rs` and `crates/runner-daemon/src/router/prompt.rs`
- `crates/runner-daemon/src/session/{system_prompt,launch_definition}.rs` and `crates/runner-daemon/src/session/manager/{direct_spawn,mission_spawn,resume,fork,spawn_spec,lifecycle,output,mod}.rs`
- `crates/runner-daemon/src/ops/mission.rs`, `ops/mission/{roles,roster}.rs`, `ops/runtime.rs`
- `crates/runner-daemon/src/runtimes/{pi,claude_code,codex,opencode,grok,antigravity}/mod.rs` (plus `codex/{capture,fork,usage}.rs`, `opencode/config.rs`)
- `crates/runner-app/i18n/{en,zh-hans}.toml`

## 4. Deliverables (Phases 1–4)

1. **Composition, snapshots, and artifacts:** Unified delivery plan before validation/capture marking; `launch_definition_json` layout + persisted Codex pre-existing developer prefix (legacy-compatible decoding keeping pre-feature threads on their original layout); generation-scoped atomic prompt files (`session-prompts/<session-id>-<generation>.md`, `0600` on Unix, owned `PathBuf` on `PendingMissionSpawn`/`SessionHandle` fixing the Restart unlink race and `fork.rs` cleanup leaks); `FIRST_TURN_ARGV_MAX_BYTES` check on combined direct `persona + initial_prompt` and fresh members; `PromptChannels`/`LaunchContext` passing body + managed path into `launch_args`, `launch_context_env`, registration, and preview; pi updated to the new member split.
2. **Claude Code and Codex:** Claude `--append-system-prompt-file` across fresh/resume/fork; Codex `-c developer_instructions=<TOML string>` with bounded fresh `codex app-server` `config/read` (dedup within one `mission_start` only across equivalent inputs; fresh Turn-1 fallback on `-p`/`--profile` or failed read; `model_instructions_file`/`instructions` non-conflicting), `codex/fork.rs` headless-fork propagation with Windows shim unwrap + UTF-16 check, and quiet-TUI rollout capture safety (`mark_prompt(None)` + concurrent same-cwd verification).
3. **OpenCode, Grok, Windows limits, reservations, preview, and copy:** OpenCode `OPENCODE_CONFIG_CONTENT.instructions` merge (Windows case-folded role-over-shell precedence); Grok `--rules <text>`; Windows 30,000-UTF-16 budget and PTY first-turn queueing extended from `.cmd` shims to native `.exe` (refusing cleanly before spawn on pinned native inline resume overflow); `custom_flags.rs` reservations (`every_composed_flag_across_all_runtimes_is_reserved`), fresh fallback + actionable source warnings for pre-existing conflicting flags/legacy `role.args`; Settings → Agents Command Preview (`takes_value`, `FromRole`/mission notes, OpenCode prepended redacted env row, zero file writes/leaks); revised EN/`zh-hans` Restart/closed-PTY i18n strings.
4. **Docs:** Update EN and `zh-CN/` `docs/guide/{concepts/roles,concepts/missions,guides/chats-and-windows,reference/supported-agents}.md` + `docs/arch/runtime-integration.md` (§P0.3, §P0.7, §Per-runtime launch options). Check `python3 script/check-guide-translations.py`.

## 5. Validation and handoffs

- **`@coder`:** Implement Phases 1–4 and the full automated matrix in `docs/features/1602-native-system-prompt.md` (§Automated checks). Loop new async/watcher/process tests 20× via `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'` and report filter + count. Run `make verify`, `python3 script/check-guide-translations.py`, and `git diff --check`. Do not launch the desktop app. Hand off working-tree diff to `@reviewer` first. After clean review and `@qa`'s passing macOS run, fold this brief into an implementation commit (no standalone brief commit; keep the spec, `docs/features/README.md`, and `docs/tests/runs/1602-native-system-prompt-mac.md`), push, open a non-draft PR against `main`, and drive CI green on all platforms.
- **`@reviewer`:** Audit the full working-tree diff against the spec, especially `core-review` surfaces (session lifecycle, Restart unlink race, legacy `launch_definition_json`, Codex `config/read`/`-p`/quiet capture/headless fork, Windows 30,000-UTF-16 + native `.exe`, OpenCode Windows env merge, `custom_flags.rs` conflicts, preview redaction, EN/`zh-CN` parity, and 20× stress tests). Name exact macOS live QA checks in the clean review; after PR creation, comment with the reviewed head SHA and apply `reviewed`.
- **`@qa`:** Acquire `script/qa-lock acquire --timeout 540` before building/launching the dev app, protect pre-existing dev user sessions untouched, and release once UI exits and QA artifacts are archived. Run the spec's targeted macOS live QA checks in `/tmp` folders with explicit inexpensive models — **strictly DeepSeek only (`deepseek/...`) for `pi` and `opencode` (never Claude or Gemini)**. Record SHA, CLI versions, screenshots, outcomes, and pending Windows checks in `docs/tests/runs/1602-native-system-prompt-mac.md`.

## 6. Authorization

Jason approved **`neon trio`** (`coder`, `reviewer`, `qa`, 3 agents) for `#1602`. Authorized to commit and push `feat/1602-native-system-prompt` (folding this brief into an implementation commit before final push), open a non-draft PR against `main` linking `Refs #1602` (Antigravity native delivery stays deferred to a future qualifying `agy` CLI) with `risk-high` and `needs-live-test` (Windows live QA pending; GitHub adds `core-review` automatically and `@reviewer` adds `reviewed` on the final head SHA), and drive CI green on all platforms. Do not merge.
