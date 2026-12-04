# 1482 — Right sidebar and Remote access shortcuts

Implement the signed-off design for [#1482](https://github.com/yicheng47/runner/issues/1482): keyboard shortcuts and palette commands for the right sidebar (formerly the side panel), a Pin tab shortcut, Remote access commands with a Switch computer palette scope, and the product-wide rename to **left sidebar** / **right sidebar**.

Work only in this branch's worktree, `.worktrees/feat-1482-panel-and-host-shortcuts` in the mission host's runner checkout, on branch `feat/1482-panel-and-host-shortcuts` from `main` `ea2996e5`. Use this worktree's own `target/`. Scratch files and test folders go under the system temp directory with the prefix `1482-shortcuts-`.

## Read first

- **`docs/features/1482-panel-and-host-shortcuts.md`** — it wins over this brief on any detail.
- **The design**, PNGs in the private `YeelinksCo/yeelinks_design` repo at `runner/desktop/specs/exports/1482-panel-and-host-shortcuts/` (`c18dc6f`): `0-overview` through `8-switch-computer-options-and-rules`. Option A is chosen on both option boards (`3-…`, `8-…`). If this worktree's ignored `target/design-ref/1482/` lacks them, copy them there from a local `yeelinks_design` checkout or a shallow `gh repo clone` into the temp directory. Match layout and copy with existing theme tokens. Do not open or edit `.pen` files.
- Paths below are under `crates/runner-app/src/`.
- Keymap and Settings: `keymap.rs` (`entries`, `platform_default`, `find_conflict`, `frees_for_terminal`), `surfaces/settings/page/shortcuts.rs` (`ShortcutSection`), `lib.rs` (`actions!`).
- Palette: `surfaces/command_palette/catalog.rs` (`PaletteScope`, `PaletteGroup`, `KeymapCommand`, `ActiveScopes`), `mod.rs`, `render.rs`.
- Right sidebar: `surfaces/side_panel.rs` (`set_open`, activity bar and its tooltips), `surfaces/files/`, `surfaces/changes/`, `surfaces/mission_workspace/`.
- Pin: `surfaces/sidebar/menus.rs`, `surfaces/panes/mod.rs`, `surfaces/mission_workspace/actions.rs`.
- Remote: `surfaces/remote_client/bridge.rs` (`visit_computer`, `return_to_this_computer`), `mod.rs` (`render_computers`, the host popup), `pairing.rs`, `workspace/render.rs` (`remote-reconnect`).
- Copy: `crates/runner-app/i18n/en.toml`, `zh-hans.toml`.

## Deliverables

1. **Rename commit.** "Side panel" → "right sidebar" and the ambiguous "sidebar" → "left sidebar" in app strings (English and Chinese, 右侧边栏 / 左侧边栏) and every guide page in English and `zh-CN`, per the spec's Naming section. Identifiers, settings keys, keymap ids and i18n keys stay. Update tests that assert the old copy.
2. **Keymap entries** for the spec's table, with both platforms' defaults, scopes and sections; Search files moves to the Right sidebar section. Defaults pass `find_conflict`; Ctrl+/ shows Outside terminals under Terminal first; ⇧⌘G keeps Previous match inside the terminal find bar.
3. **Right sidebar commands:** toggle, Show Files / Changes / Sessions with focus in and the second press returning focus, the disabled and remote rules, and key-naming tooltips.
4. **Pin tab** with the Pin tab / Unpin tab palette label and the host-capability gate.
5. **Remote access:** the Switch computer pill scope (rows, order, status context, check, hint, Return / ⇧Return, unpaired and offline dialogs, signed-out row, Remote access settings), the root COMMANDS row, the remote-only COMPUTER group with Return to this computer and Reconnect, and the host button tooltip.
6. **Tests** in `runner-app`, as the spec's Automated section lists.
7. **Docs:** the guide pages the spec names, English and `zh-CN`; `docs/guide/reference/keyboard-shortcuts.md` lists every new key. If the code must deviate from the spec, update the spec and say why in the handoff.

Out of scope is the spec's Non-goals list. Two commits are expected: the rename first, then the shortcuts and commands.

## Validation and handoffs

The coder runs, logging each to a file and reporting each exit code from the command itself (never piped through `tail` or `grep`):

- `cargo test --locked -p runner-app`
- `make clippy`
- `cargo fmt --all -- --check`
- `git diff --check`
- `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` for any new test that waits on watcher- or timer-backed work, stating the count.

The reviewer reviews the whole diff against the spec, the PNGs and this brief, must-fix findings first with file:line pointers, checking in particular: default conflicts on both platforms; focus return on the second press; commands hidden when the right sidebar, a tool or a host capability is off; Show Sessions only in missions; the COMPUTER group only in remote windows and Reconnect only while disconnected; Shift+Enter opening a new window; no leftover user-facing "side panel" in English or Chinese. Iterate until `NO REMAINING MUST-FIX ISSUES`.

After the clean review, `qa` takes the reviewed candidate, holds `script/qa-lock` while the development app runs, and runs the spec's live checks 1–11 with screenshot evidence, recording them in `docs/tests/runs/1482-panel-and-host-shortcuts-mac.md`; check 10 uses the same-Mac two-host relay fixture. Windows and Linux rows are recorded as not run. A failure goes back to the coder, and the fix is reviewed again before qa reruns the affected checks.

## Authorization

Jason approved the neon trio on 2026-12-03. The crew may commit and push to `feat/1482-panel-and-host-shortcuts` and open a PR against `main` with `Refs #1482` (the issue keeps its finder and palette placement item), labelled `frontend-only`, `risk-medium` and `needs-live-test`, folding this brief and the spec into the first commit.
