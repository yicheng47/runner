# #1596 — Plain terminal status and program titles

## 1. Starting point

- **Issue & draft PR:** [#1596](https://github.com/yicheng47/runner/issues/1596), existing draft PR [#1698](https://github.com/yicheng47/runner/pull/1698) (`Fixes #1596`).
- **Branch & worktree:** `fix/1596-terminal-status` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1596-terminal-status`, from `origin/main` (`b4d01615`) + spec commit `42cda59c`.
- **Parallel isolation:** Sibling worktrees exist (`feat-954-tailscale-remote-access` active `neon trio`, `fix-1686-1693-1694-flaky-tests` active `neon duo`, `feat-1527-generic-runtime-adapter`, `ci-drop-1611-umbrella-trigger`, `preview`). Work only in this worktree with its own `target/`; never share `CARGO_TARGET_DIR` or assume peer branches landed.
- **Spec & design:** `docs/features/1596-terminal-status.md` wins on behavior; `runner/desktop/specs/1596-terminal-status.pen` (`yeelinks_design` @ `172fd75`) wins on visuals. Exported PNGs are in ignored `target/design-ref/`:
  - `amSVK.png` (Board 1), `JhUrz.png` (Option A quiet static row), `w1Brk.png` (Option F2 title hierarchy), `LWw7f.png` (Board 2: full + 272 px narrow headers, mission drawer strip, mixed-tab rollups, Runner Light parity, redraw budget).

  Match visuals with existing `theme::*` tokens; do not open `.pen` files.

## 2. Outcome & scope

Implement Phases 1–3 of `docs/features/1596-terminal-status.md`:

1. **Decouple plain terminals from agent status and rollups (`runner-app`, `runner-daemon`):**
   - `sidebar/active.rs`: stop mapping shell `SessionActivityState::Busy` to `Activity::Working` in `active_session_status`. Exclude `Runtime::is_shell()` from `StatusRollup` in terminal-only and mixed tabs (ignoring shell OSC 7501 and non-crash baseline activity), keeping `ActiveGroup::Terminals`, Active's `Running` filter, `archiving`, and crashed-shell `Error`.
   - `sidebar/rows.rs`: update `tab_status_rollup` so `Runtime::is_shell()` never contributes `Working`, `Unread`, or OSC 7501 waits (preserving `archiving` and `Lifecycle::Error` on crash).
   - `panes/pane.rs`: verify plain terminals omit `pane_status` and `pane_lifecycle_control`, stay seamless (`#1647`), and truncate long raw titles cleanly at ~272 px without clipping actions.
   - `session/{pty_runtime.rs,state/mod.rs,manager/status.rs}`: keep OSC 133 `C`/`D` (`IdleDetector::read_shell_marks`) internal for `#1366`, while preventing shell `Busy` or shell OSC 7501 from surfacing as user-visible `Working`/attention status. Keep agent OSC 7501 and `#1366` shell-mark tests passing.
   - `companion/core.rs`: map running `SessionKind::Shell` to `Status::Idle` (no `Working`, `unread`, or wait `reason`; keep `Stopped`/`Error`) and read live titles from `SessionManager::terminal_model(&id)` when `row.title` is unset.
2. **Ghostty-style self-disabling `OSC 2` hooks & live titles (`runner-daemon`, `runner-terminal`, `runner-app`):**
   - `shell-integration/zsh/.zshenv`: add self-disabling `OSC 2` `preexec`/`precmd` hooks via `__runner_osc7_sent_elsewhere`'s bounded function-graph check for `]0;`/`]2;` in `precmd`/`preexec`/`chpwd`/`PS1`/`RPS1`. Emit `\e]2;<concise command>\e\\` on `preexec` (strip env assignments/whitespace, sanitize control chars, cap length) and `\e]2;\e\\` on `precmd`, preserving `OSC 7`/`OSC 133`.
   - `shell-integration/bash/runner.bash`: mirror self-disabling `OSC 2` (`PROMPT_COMMAND` clears `OSC 2`; pre-execution emits concise command without clobbering user `DEBUG` traps or recursing on prompt hooks), backing off if `PROMPT_COMMAND`/`PS1` emits `]0;`/`]2;`.
   - `TerminalModel` / `session_title.rs`: verify empty `OSC 2` clears title to `""` and fires `terminal_metadata_changed` (`zsh`/`bash` fallback), raw glyphs (`⠋ Fix OSC 133 | runner`) survive verbatim, and manual `row.title` stays pinned.
   - `mission_workspace/view.rs` & remote client: replace `entry.default_label()` in `render_mission_drawer_strip` with `entry.label(live_title.as_deref())`; prefer attached remote `TerminalMirror::title()` in remote pane headers and sidebar rows.
3. **~10 Hz raw title redraw budget (`runner-app`, `runner-terminal`):**
   - Rapid ~10 Hz raw shell `OSC 2` updates must cause `0` extra renders on sibling terminal surfaces, unchanged panes, and the right side panel (`redraw_tests.rs`).
   - Coalesce/throttle rapid shell title sidebar/wake repaints (~100–125 ms) while keeping single transitions (`zsh` → `newsboat` → `zsh`) immediate. Keep agent `osc_provider_title` chrome stripping unchanged.
4. **Guides:** Update EN and `zh-CN` `docs/guide/concepts/sessions.md` and `docs/guide/guides/chats-and-windows.md`, verified by `python3 script/check-guide-translations.py`.

**Non-goals:** passive bell/OSC 9/777/99 badges (`#1366`), idle-prompt `cwd` (Option F1), fish/Windows process polling, removing OSC 133 marks, or `#795` shell lifecycle refactor.

## 3. Read first

- `docs/features/1596-terminal-status.md`
- `crates/runner-app/src/surfaces/sidebar/{active.rs,rows.rs}` & `crates/runner-app/src/surfaces/panes/pane.rs`
- `crates/runner-app/src/surfaces/mission_workspace/view.rs` & `crates/runner-app/src/surfaces/front_page/model.rs`
- `crates/runner-daemon/src/session/{pty_runtime.rs,state/mod.rs,manager/status.rs,manager/terminal.rs}` & `crates/runner-daemon/src/companion/core.rs`
- `crates/runner-daemon/shell-integration/{zsh/.zshenv,bash/runner.bash}`
- `crates/runner-core/src/protocol/session_title.rs`, `crates/runner-terminal/src/terminal/model.rs`, & `crates/runner-app/src/terminal/redraw_tests.rs`

## 4. Checks & role handoffs

- **Automated:** Cover all 4 Verification groups in `docs/features/1596-terminal-status.md`. Run `make verify`, `python3 script/check-guide-translations.py`, `git diff --check`, and `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on new/changed tests waiting on real PTY/shell/daemon background work (state count in handoff). Run `git`/`cargo`/`gh` without a pager (`GIT_PAGER=cat`, `--no-pager`, `| cat`).
- **`@coder`:** Never launch the live app; hand candidate SHA to `@reviewer` before pushing.
- **`@reviewer`:** Verify status decoupling (Active, Projects, mixed, remote, shell OSC 7501), shell hook safety (self-disable, bash `DEBUG` trap chaining, control-char safety, OSC 133 preserved), empty `OSC 2` reset, ~10 Hz redraw isolation/coalescing, race-free tests (`h.wait(...)`), and EN/`zh-CN` guide parity. Hand clean candidate to `@qa`.
- **`@qa`:** Acquire `script/qa-lock acquire --timeout 540`; preserve pre-existing dev sessions; use fresh `/tmp` dirs (`pi` must use DeepSeek only, never Claude/Gemini). Run all 5 macOS Dark + Runner Light checks in `docs/features/1596-terminal-status.md`: (1) no-OSC TUI `newsboat`/`nvim` + hover `⋯`/`⌘N`, (2) hand-run `codex` raw animating title + smooth redraws, (3) mixed agent+terminal split rollup, (4) manual rename pin + ~272 px truncation + mission drawer live title, (5) Runner Light parity vs `target/design-ref/LWw7f.png`. Record run & screenshots in `docs/tests/runs/1596-terminal-status-mac.md`, clean up only QA's sessions/temp dirs, exit dev app if no user sessions remain, and run `script/qa-lock release`.

## 5. Authorization

Jason authorized one `neon trio` (`coder`, `reviewer`, `qa`) mission for `#1596` on 2026-12-14. After clean review and passing macOS QA, fold this brief and all commits cleanly onto `fix/1596-terminal-status` (including the QA record, no standalone brief commit, no `fixup!` commits), push (`git push --force-with-lease`), mark draft PR `#1698` ready (`gh pr ready 1698`), update its description (`Fixes #1596`, summary, validation, macOS QA verdict, noting Windows/Linux live checks are covered by CI), update labels (`risk-medium`, remove `risk-low`, keep workflow-added `core-review` if present, remove `needs-live-test` only if all 5 macOS checks pass on reviewed head), have `@reviewer` comment the reviewed SHA and apply `reviewed`, and drive CI green across all required checks. Do **not** merge.
