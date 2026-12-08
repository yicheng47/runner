# Native file-backed role instructions for chats and mission members

Tracking issue [#1602](https://github.com/yicheng47/runner/issues/1602). Signed off by Jason on 2026-12-07 and narrowed to **file-backed native channels only** on 2026-12-08 against Runner `84b97140` (`origin/main`). CLI probes ran on macOS on 2026-12-07. The implementation needs `core-review`, `risk-medium` and targeted live QA on the three native runtimes plus Turn-1 fallback verification.

## Motivation and scope

A direct chat opened from a role should wait quietly for the person's first message instead of pasting the role prompt as a synthetic Turn 1 and burning an acknowledgment turn. A mission member should start work on the goal immediately and retain its role, crew conventions and Runner coordination instructions even after `/compact` summarizes conversation history.

Enable file-backed native delivery on **Claude Code**, **pi**, and **OpenCode v2**, gated on Runner's existing `catalog.min_version` floors (`Claude Code 2.1.295`, `pi 1.1.0`, `OpenCode 2.1.0`, preserving fail-open `version_below(None, _) == false` for custom wrappers and test shims). Keep **Codex**, **Grok Build**, **Antigravity**, **Cursor Agent**, **GitHub Copilot CLI**, and **TRAE CLI 2.0** on their existing Turn-1 delivery without modifying their runtime adapters.

No new Settings switch, role form field, SQLite schema migration, or Pencil frame is needed. Reuse the existing **Settings → Agents → Launch → Command** preview controls and update the three Restart-slot / closed-PTY copy keys in `crates/runner-app/i18n/{en,zh-hans}.toml` (`format.restart_slot_conversation`, `format.s_pty_is_closed_still_running_resume_continues_its_conversation_where_it_left`, and `format.signal_slot_restarted_fresh_conversation_brief_re_sent`) that currently state the whole brief is sent as Turn 1.

## Runtime matrix and CLI spike evidence

Live macOS CLI probes on 2026-12-07 established why file-backed channels are clean and why inline/custom-agent runtimes are deferred:

| Runtime (probed on) | Delivery channel | Spike findings & rationale |
| --- | --- | --- |
| Claude Code (`2.1.336` / `2.1.339`, floor `2.1.295`) | **Native file:** `--append-system-prompt-file <path>` | Appends to Claude's built-in prompt while preserving `CLAUDE.md`. Quiet direct start sends zero model requests before user input. Supplying the immutable snapshotted file on every launch works across `/compact`, `--resume <uuid>`, and `--fork-session` with default or off snapshot behavior, keeping prompt text out of argv on all OSes. |
| pi (`1.6.1`, floor `1.1.0`) | **Native file:** `--append-system-prompt <path>` | Already wired for direct chats; verified with DeepSeek across direct start, `/compact`, keyed resume, `--fork`, and the new static-vs-goal member split while preserving `AGENTS.md`. |
| OpenCode (`v2.4.2`, floor `2.1.0`) | **Native file in env:** append `<path>` to `OPENCODE_CONFIG_CONTENT.instructions` on `--standalone` | Layers cleanly with global `opencode.json`, project `opencode.json`, pre-existing `OPENCODE_CONFIG_CONTENT.instructions`, and workspace `AGENTS.md`. Verified with DeepSeek across fresh start, `/compact`, and `--session <id>` resume. |
| Codex (`0.172.0`) | **Turn 1 (deferred)** | `-c developer_instructions=...` is inline-only (no file or append flag), shadows `~/.codex/config.toml` `developer_instructions` (requiring a `codex app-server` `config/read` subprocess to merge), removes Codex's Turn-1 rollout-capture marker on quiet starts, and hits Windows 30,000-UTF-16 argv limits on 16 KiB roles. Deferred until upstream adds a native append/file channel. |
| Grok Build (`1.0.92`) | **Turn 1 (deferred)** | `--rules <text>` is inline-only, requiring Windows `CreateProcessW`/`.cmd` inline-argv budgeting and PTY fallback. Deferred alongside Codex to keep launch plumbing lean. |
| Antigravity (`1.5.25` / `1.5.26`) | **Turn 1 (deferred)** | `--agent` custom main agents displace stock `<identity>` guidance, drop model-declared tools from 18 to 5 when `tools:` is omitted (losing `run_command`, `write_file`, `edit_file`), stay visible in `/agents` even with `hidden: true, subagent: false`, and break `--conversation --agent` reopen if removed. `--add-dir` is forbidden (#1295). Deferred until upstream provides a hidden additive channel preserving default tools. |
| Cursor Agent (`2026.11.13`), Copilot, TRAE CLI 2.0 | **Turn 1** | No isolated per-process append file channel verified; keep existing behavior untouched. |

## Decisions (signed off 2026-12-07 and 2026-12-08)

1. **File-backed native channels only (2026-12-08):** Ship Claude Code, pi, and OpenCode v2 now; keep Codex, Grok, Antigravity, Cursor, Copilot, and TRAE on Turn 1 without adding `codex app-server` `config/read` or Windows inline-argv/PTY-queue fallback machinery. Keep `#1602` linked with `Refs #1602` until deferred runtimes are revisited.
2. **Mission member split (2026-12-07):** Put `TEAM_COORDINATION_PREAMBLE`, optional `== Team conventions ==`, and optional `== Your brief ==` in the native prompt file; send only `== Mission goal ==` (or the short empty-goal kickoff) in Turn 1 so coordination rules survive compaction.
3. **Conservative backwards compatibility (2026-12-07):** Keep pre-feature conversations on their original layout, preserve existing user configs/flags by taking Turn-1 fallback with a warning on fresh launches that carry conflicting prompt flags, and refuse cleanly before spawn if a pinned native resume gains a conflicting flag.

## Prompt composition and session lifecycle

Resolve the effective runtime (after slot/chat overrides) and whether native file delivery applies before validating Turn-1 length or writing prompt files. Native prompt files never set `pending_turn`, never consume a model turn, and never delay inbox delivery. Trim whitespace only to detect blank sections; preserve exact bytes of nonblank instructions.

| Entry point | Native prompt file (Claude, pi, OpenCode) | User Turn 1 |
| --- | --- | --- |
| New direct role chat | Saved `role.system_prompt`, when nonblank | Only nonblank `initial_prompt`; otherwise `None` (quiet idle TUI). |
| Fresh mission member (`mission_start`, `mission_add_role`, explicit slot Restart) | `TEAM_COORDINATION_PREAMBLE` + optional `== Team conventions ==` + optional `== Your brief ==` | Latest nonblank `== Mission goal ==\n<goal>`, or the short empty-goal kickoff once when blank. |
| Genuine resume (direct or member) | Regenerate from the session's snapshotted instructions | `None` (normal inbox/user flow resumes). |
| Missing transcript on permitted manual fresh fallback | Regenerate from the session's snapshotted instructions | Direct stays `None`; member gets latest goal or empty-goal kickoff once. |
| Direct fork (Claude, pi) | Regenerate from the source session's snapshotted instructions under the child's generation | `None`. |
| Turn-1 fallback (other runtimes, legacy sessions, or fresh flag conflict) | None | Existing direct persona (+ optional `initial_prompt`) or existing `compose_member_first_turn`. |

**Member composition.** Add one concise sentence to `TEAM_COORDINATION_PREAMBLE` noting that after compaction a member can check `runner mission feed` for the latest mission goal. For a native member with a blank goal, send **“Read your Runner inbox and act on any assigned task. If there is none, wait for a handoff.”** Keep `mission_add_role --task` as its own addressed human event without duplicating it into Turn 1.

**Size validation.** Keep the 16 KiB role cap (`MAX_SYSTEM_PROMPT_BYTES`), 8 KiB mission goal cap, and 32 KiB `FIRST_TURN_ARGV_MAX_BYTES`. Enforce `FIRST_TURN_ARGV_MAX_BYTES` on every fresh Turn-1 body before spawning — including combined direct `persona + "\n\n" + initial_prompt` on Turn-1 fallback chats (which currently lacks a pre-spawn check) and every fresh member path.

**Direct resume and Restart.** Use the final `ResumePlan.resuming` after missing-transcript detection so a retained assigned UUID with no transcript does not masquerade as a genuine resume. Ensure native direct chats always restore their snapshotted role on permitted manual fresh fallback (independent of `resend_persona_on_fresh`, which remains scoped to Turn-1 fallback runtimes), while preserving `resume_on_launch`'s refusal for missing transcripts. Explicit slot Restart (`fresh: true`) builds a new `LaunchDefinition` from the currently resolved role, captured crew conventions, and latest goal, persisting it with the new launch.

## Snapshots and generation-scoped prompt files

**`LaunchDefinition` layout persistence (`launch_definition_json`, no SQL migration).** Keep `LaunchDefinition.system_prompt` as the saved role text so Chat Info remains clean. Add minimal optional `#[serde(default)]` fields to record the session's delivery layout (legacy vs. native file) and, for native mission members, the snapshotted static member instructions (preamble + crew conventions + role brief) so genuine resume never drifts after role/crew edits or Runner upgrades. Missing fields decode as the legacy pre-feature layout, keeping existing threads and their forks on their original behavior (including pi's existing direct/member resume behavior).

**Generation-scoped atomic files (`crates/runner-daemon/src/session/system_prompt.rs`).** Today `session::system_prompt::write` writes `<app-data>/session-prompts/<session-id>.md` directly, which races on slot Restart (`output.rs` unlinks `<session-id>.md` on old-PTY EOF after `resume.rs` writes the replacement). Switch to `<app-data>/session-prompts/<session-id>-<generation>.md` (using a fresh ULID per spawn), written atomically via a same-directory temp file (`0600` on Unix) and rename before spawn. Store the owned `Option<PathBuf>` on `PendingMissionSpawn` and `SessionHandle` so normal exit (`output.rs`), stop/kill (`lifecycle.rs`), archive, and every error/rollback path (including fixing the existing `fork.rs` leaks on `accounts.apply_spawn_spec` and `runnerd is stopping`) remove only that generation's file. Keep `clear_leftovers` at daemon boot sweeping orphaned files in `<app-data>/session-prompts/`.

## Adapter wiring, conflicts, and command preview

Keep the adapter layer minimal — extend `PromptChannels` and `LaunchContext` directly instead of introducing a heavy generic planner or touching non-file runtimes:

- **`ClaudeCode`:** Set `PromptChannels { system_prompt: true, .. }`. In `launch_args`, emit `["--append-system-prompt-file", path]` when `ctx.system_prompt` is `Some(path)`. Keep `--settings` and `accounts` behavior unchanged.
- **`Pi`:** Keep `PromptChannels { system_prompt: true, .. }` and `["--append-system-prompt", path]`, now using the updated Direct/Member split and generation-scoped files.
- **`OpenCode`:** Set `PromptChannels { system_prompt: true, .. }`. Pass `system_prompt` into `launch_context_env` in `spawn_spec.rs` (currently passes `None`) so `OpenCode::launch_context_env` appends `path` (deduplicated) into `OPENCODE_CONFIG_CONTENT.instructions` on both fresh launches and resumes, preserving existing `instructions`, `model`, `variant`, `update`, and unrelated keys. On Windows, fold ASCII key case when reading/writing `OPENCODE_CONFIG_CONTENT` in `spec.env` (preserving role-over-shell precedence). If inherited `OPENCODE_CONFIG_CONTENT` is malformed JSON or its `instructions` field is not an array, leave it intact for OpenCode's own diagnostic and fall back to Turn 1 on fresh launches (or fail before spawn on a pinned native resume).
- **Other 6 runtimes:** Untouched (`system_prompt: false`). Keep existing Windows `.cmd` shim unwrapping unchanged; file paths fit comfortably in argv and JSON env.

**Reserved flags and legacy conflicts (`crates/runner-daemon/src/runtimes/custom_flags.rs`).** Reserve `--append-system-prompt-file` (Claude) and `--append-system-prompt` (pi) on Settings save (`every_composed_flag_across_all_runtimes_is_reserved` stays green), and detect competing user prompt flags across Settings custom flags and legacy `role.args`:

- **Claude Code:** `--append-system-prompt-file`, `--append-system-prompt`, `--system-prompt`, `--system-prompt-file`, `--system-prompt-snapshot`, and `--agent`.
- **pi:** `--append-system-prompt`, `--system-prompt`, `--system-prompt-file`.
- **OpenCode:** malformed `OPENCODE_CONFIG_CONTENT` or non-array `instructions` in effective env.

On a fresh launch with a pre-existing conflict, keep the user's flags intact, fall back to Turn-1 delivery for Runner's brief, and log a clear warning naming the option and source (`Settings → Agents → Custom flags` or stored role args). On a genuine resume of a session already pinned to native delivery, refuse before spawn with an actionable message naming how to clear the conflict.

**Settings → Agents Command Preview (`spawn_spec.rs`, `ops/runtime.rs`).** Add `--append-system-prompt-file` and `--append-system-prompt` to `takes_value`. Supply a representative placeholder (`<role instruction file>`) for Claude Code, pi, and OpenCode when previewing Chat and Mission, annotated with `RuntimeCommandNote::FromRole` (keeping mission notes consistent), with `<first message>` for Chat and `<mission goal or kickoff>` for Mission. For OpenCode, prepend a redacted `OPENCODE_CONFIG_CONTENT` env row (reusing `ops/runtime.rs`'s existing `CLAUDE_CONFIG_DIR` prepend pattern). Preview never writes a real file or exposes real prompt contents.

## Implementation phases and docs

1. **Core lifecycle & generation-scoped files:** Generation-scoped atomic `0600` files with handle ownership (`system_prompt.rs`, `PendingMissionSpawn`, `SessionHandle`, `output.rs`, `lifecycle.rs`, `fork.rs` leak fixes), `LaunchDefinition` layout/member-instructions snapshot with legacy decoding, Direct/Member split in `router/prompt.rs`, direct combined-Turn-1 size guard, and `pi` updated onto the new member split.
2. **Claude Code & OpenCode adapters:** Wire `--append-system-prompt-file` in `claude_code/mod.rs`, pass `system_prompt` into `launch_context_env` in `spawn_spec.rs`, wire `OPENCODE_CONFIG_CONTENT.instructions` merge + Windows case-folded env handling in `opencode/mod.rs`.
3. **Conflicts, Command Preview, i18n, and docs:** Wire `custom_flags.rs` reservations & legacy-conflict fallback/warnings, Command Preview tokens & OpenCode redacted env row, the three EN/`zh-hans` i18n copy updates in `crates/runner-app/i18n/{en,zh-hans}.toml`, `docs/arch/runtime-integration.md` (§P0.3, §P0.7, §Per-runtime launch options), and matching EN/`zh-CN` guide pages (`concepts/roles.md`, `concepts/missions.md`, `guides/chats-and-windows.md`, `reference/supported-agents.md`).

## Verification

### Automated checks

- Table tests for Direct and Member composition across native (Claude, pi, OpenCode) and fallback runtimes: empty/blank/nonblank role, crew addendum, goal, `initial_prompt`, empty-goal kickoff, and `FIRST_TURN_ARGV_MAX_BYTES` on combined direct `persona + initial_prompt` and fresh members.
- Lifecycle & snapshot tests: legacy `launch_definition_json` decoding (including existing pi direct/member rows), role/crew edits not altering genuine resume or direct fork, explicit Restart refreshing role + keeping captured crew conventions + latest goal, untouched Claude missing-transcript manual fresh fallback vs. `resume_on_launch` refusal, and role deletion cleanup.
- Generation-scoped artifact tests: atomic `0600` creation, Restart old-generation exit never unlinking the new generation's file, concurrent same-cwd sessions, rollback on `accounts.apply_spawn_spec` / `runnerd is stopping` / spawn error, and startup `clear_leftovers`.
- OpenCode env merge tests: preserving existing `instructions` / `model` / `variant` / `update`, Windows ASCII case-folded role-over-shell precedence, malformed JSON / non-array `instructions` fresh fallback vs. pinned resume refusal.
- `custom_flags.rs` & Command Preview tests: new-save rejection, `every_composed_flag_across_all_runtimes_is_reserved`, legacy conflict fallback + source warning, pinned resume conflict refusal, preview tokens/notes/OpenCode redacted row with zero file writes, and unchanged Codex/Grok/Antigravity/Cursor/Copilot/TRAE spawn goldens.
- Loop new async/watcher/process tests 20× via `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'`; run `make verify`, `python3 script/check-guide-translations.py`, and `git diff --check`.

### Targeted live QA (macOS)

Run in the isolated development app under `script/qa-lock` in fresh `/tmp` folders, keeping pre-existing dev sessions untouched and archiving only QA-created sessions. Use **DeepSeek only** (`deepseek/deepseek-flash`) for `pi` and `opencode` (hard backend rule) and Jason's approved DeepSeek-backed profile **`~/.claude-deepseek`** (`CLAUDE_CONFIG_DIR=/Users/jason/.claude-deepseek`, unset `ANTHROPIC_API_KEY`, `haiku` → `deepseek-flash`) for Claude Code. Record evidence in `docs/tests/runs/1602-native-system-prompt-mac.md`:

- **Direct chats (Claude Code, pi, OpenCode):** quiet role-only start (empty composer, zero turn burned) and explicit `initial_prompt` start (one turn, recalls blind role + workspace markers, runs stock shell `pwd` in cwd).
- **Compaction, pinned resume, and fork:** `/compact` + unused role marker recall on Claude Code, pi, and OpenCode; Stop → edit role → Resume keeps original role/cwd with no replay while a fresh chat picks up the edit; keyed Fork on Claude Code and pi survives two Stop/Resume cycles with distinct child key and original role.
- **Mission coordination (`MIS-LIFE-01`, `MIS-MSG-06`):** native pi + Claude (or OpenCode) mission with goal-only Turn 1, compacted inbox handoff using crew rule, Stop/Resume zero replay, Restart picking up edited role + single goal, and empty-goal `add-role` short kickoff + addressed task delivery.
- **Preview, conflicts, fallback sanity, and artifact cleanup:** Settings → Agents Command Preview for Claude, pi, OpenCode (redacted env row), and one Turn-1 fallback (Codex); reserved-flag save rejection and disposable legacy-conflict Turn-1 fallback warning; verify `0600` generation files and zero leftovers after archive/spawn failure.
- **Windows:** Keep `needs-live-test` on the PR while Windows live verification for Claude/pi/OpenCode file paths and case-folded `OPENCODE_CONFIG_CONTENT` remains pending.
