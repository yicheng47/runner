# #1337 — Codex live theme refresh on Unix

Implement Unix live theme refresh for [#1337](https://github.com/yicheng47/runner/issues/1337) on branch `fix/1337-codex-live-theme-refresh` in worktree `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1337-codex-live-theme-refresh`, cut from `origin/main` at `cdb8159e`. Sibling worktrees exist under `.worktrees/` (`feat-1330-customizable-sidebar`, `feat-1437-split-animation`, `feat-1590-lightweight-projects`, `feat-1602-native-system-prompt`, `feat-1640-lan-direct-remote`, `feat-1647-pane-elevation`, `fix-1154-windows-nerd-font-fallback`); stay strictly inside this worktree, keep its own `target/`, and never assume unmerged peer branches landed.

## Scope and decisions

Upstream `codex-cli >= 0.175.0` (`openai/codex#65238`, `codex-rs/tui/src/tui/palette_source.rs`) supports live theme refresh on Unix via DEC mode 2031 (`CSI ? 2031 $ p` → `CSI ? 2031 h` → re-query OSC 10/11 on `CSI ? 997 ; 1|2 n` or `FocusGained`), and Runner already answers OSC 10/11 and DEC 2031 via `libghostty-vt`. Two gaps block live refresh in Runner today: (1) Codex's `live_palette_supported()` allowlists `TerminalName::Kitty | Ghostty | Rex` while Runner sets no `TERM_PROGRAM` for Codex, and (2) `TerminalModel` currently emits `CSI ? 997 ; 1|2 n` only when `is_light()` flips, skipping same-polarity swaps (dark→dark and light→light).

Jason confirmed this narrowed scope:

- **In scope:** enable live theme refresh for Codex (`>= 0.175.0`) on Unix (macOS/Linux) with no restart, for both cross-polarity (dark↔light) and same-polarity (dark→dark, light→light) switches (Settings → Appearance, Command Palette switch/preview, and Auto system appearance).
- **Non-goals:** do **not** raise Codex's `min_version` gate (keep `0.164.0`); do **not** add any fallback UI banner/hint/resume prompt for Windows or Codex `< 0.175.0`; do **not** change Windows Codex behavior or unrelated runtimes (upstream Codex still compiles out `mod palette_source` behind `#[cfg(unix)]`).

## Read first

- `crates/runner-daemon/src/runtimes/codex/mod.rs` — Codex `RuntimeAdapter` (compare `launch_env()` in `crates/runner-daemon/src/runtimes/antigravity/mod.rs`)
- `crates/runner-daemon/src/session/manager/spawn_spec.rs` — `agent_env_with_case()` and `apply_launch_env()`
- `crates/runner-daemon/src/session/pty_runtime.rs` — `apply_command_env()` and `env_remove`
- `crates/runner-terminal/src/terminal/model.rs` — `ModelCommand::SetPalette` (~lines 1532–1549)
- `crates/runner-daemon/src/session/manager/terminal/tests.rs` — `a_subscribed_tui_learns_of_a_scheme_flip` (~lines 1136–1208)
- `crates/runner-daemon/src/session/manager/tests/expectations/` — check golden spawn/fork expectations across macOS, Linux, and Windows

## Deliverables

1. **Codex Unix terminal identity:** advertise `TERM_PROGRAM=ghostty` scoped to Codex on Unix via a testable `codex_launch_env(unix: bool)` helper (mirroring `antigravity_launch_env(windows: bool)`), without setting it on Windows or for other runtimes. Verify whether an inherited parent `TERM_PROGRAM_VERSION` (when `runnerd` starts from iTerm2/Terminal/VS Code) affects any Codex `Ghostty` check or should be cleared cleanly via `env_remove`, without disturbing legitimate user env. Keep golden expectations green on macOS, Linux, and Windows CI.
2. **Audit Codex `TerminalName::Ghostty` side effects:** verify `libghostty-vt` / `runner-terminal` handles everything Codex enables for `Ghostty` cleanly: DEC 2031 + OSC 10/11; Kitty keyboard flags (`\x1b[>5u` vs `Unknown`'s `\x1b[>7u`); Kitty graphics (local support + remote pane safety); OSC 8 links; OSC 9 notifications (255-byte cap) and OSC 22 pointer reset (`\x1b]22;text\x1b\\`) ignored cleanly with no screen garbage or log spam; and `needs_bidi_layout` (confirm no LTR/CJK regressions). Add targeted `runner-terminal` unit tests for any sequence not yet covered.
3. **DEC 2031 report on any palette change:** in `crates/runner-terminal/src/terminal/model.rs` (`ModelCommand::SetPalette`), emit `CSI ? 997 ; 1|2 n` whenever `self.palette.theme != palette` (matching Ghostty's `vendor/libghostty-vt/src/termio/Termio.zig` `changeConfig`) and `self.term.mode(vt::dec_mode(2031))` is set — not only when `is_light()` flips — so dark→dark and light→light swaps refresh Codex too. Keep identical-palette calls and unsubscribed sessions (`CSI ? 2031 l`) silent.
4. **Tests and checks:** update `a_subscribed_tui_learns_of_a_scheme_flip` and add unit tests for cross-polarity, same-polarity, no-op, and unsubscribed DEC 2031 reports, plus `codex_launch_env` (Unix vs Windows) and inherited env edge cases. Run `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on every new or changed test waiting on real background threads/daemons (`TerminalModel` / `runnerd`), plus `make fmt`, `make clippy`, and workspace tests.

## Role boundaries and live QA

Follow `astra-trio` (`coder` → `reviewer` → `qa`). Only `qa` launches the development app, always acquiring `script/qa-lock acquire --timeout 540` first and releasing it after cleanup. Preserve pre-existing dev sessions; create and archive only QA's own test chats in fresh `/tmp` folders.

Required macOS live checks (`codex-cli >= 0.175.0`, currently `0.177.3` here):

1. **Dark ↔ Light live refresh (#1337 repro):** start a fresh Codex chat in Runner Dark, wait for the composer, submit a tiny prompt (`Reply with OK`, inexpensive model / low effort) so both a submitted prompt row and the composer are visible. Switch Runner to a light theme (Settings → Appearance and/or Command Palette `⌘⇧P`) and verify with screenshots that the composer and submitted prompt row recolor live with no dark block and no restart. Switch back Light → Dark and verify live repaint.
2. **Same-polarity theme switches (`SET-THEME-02` adapted for Codex):** in the live Codex session, switch Dark → another Dark theme (e.g. Runner Dark → Catppuccin Mocha / Monokai) and Light → another Light theme (e.g. Runner Light → Rosé Pine Dawn / Gruvbox Light), verifying live composer updates with no restart.
3. **Ghostty-capability interactive spot-check (`TERM-INPUT-05` adapted):** in the live Codex composer, verify typing, `Shift+Enter` newline, `Option+Left`/`Option+Right` word nav, and prompt submission work cleanly with no stray escape output.

Record the QA run, candidate identity, result matrix, and screenshot paths in `docs/tests/runs/1337-codex-live-theme-refresh-mac.md` (keep `needs-live-test` only if a required check fails or is blocked; state in the PR that Linux was not live-tested on this host and Windows remains upstream-blocked in Codex).

## Authorization

Jason authorized `astra-trio` (`coder`, `reviewer`, `qa`) to implement, review, live-QA, commit, push `fix/1337-codex-live-theme-refresh` to `origin`, open a PR against `main`, and drive CI green across all required checks. Fold this brief into the PR's commit history (no standalone brief commit). Link `Refs #1337` in the PR description (leaving `#1337` open for Windows upstream follow-up), set the matching risk label (`risk-low` or `risk-medium`), keep any workflow-added `core-review` label intact, have `reviewer` apply `reviewed` on the final head SHA, and include the QA verdict in the PR description. Stop once review, live QA, and CI are green — do **not** merge.
