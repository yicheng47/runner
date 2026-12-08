# #1623 (+ #1584) — One chat identity, static avatar colors and one-paint avatars

## 1. Starting point

- **Issues:** [#1623](https://github.com/yicheng47/runner/issues/1623) (refactor) and [#1584](https://github.com/yicheng47/runner/issues/1584) (one-paint avatar), folded together because both rewrite `crates/runner-app/src/ui/avatar.rs`.
- **Spec:** `docs/features/1623-chat-identity-avatar.md` on this branch. It is the contract and wins over the issue text, which it corrects in its Assessment table.
- **Branch / worktree:** `refactor/1623-chat-identity-avatar` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1623-chat-identity-avatar`, own Cargo `target/`.
- **Base:** `origin/main` at `84b97140`.
- **Overlap:** open PR #1622 touches other hunks of `panes/{mod,pane,tab}.rs`. The running #1627 mission touches another struct in `front_page/model.rs`. If either lands first, rebase onto `origin/main`.

## 2. Problem and outcome

#1621 needed 26 files to show role avatars on role chats. The cause is that the rule "a role-backed chat shows its role's avatar, anything else its runtime mark" has no owner: nine places re-derive it, and five of them trim handles. Light-theme avatar colors come from a runtime WCAG solver that keeps its own list of light themes. Each `RoleAvatar` is about 31 GPUI elements, and since #1621 there is one in every role chat's row.

Outcome: a behavior-preserving refactor in `runner-app` only, with no visible change.

1. `ChatIdentity` (in `chat_icon.rs`) has two constructors, `direct` and `remote`. They are the only places a handle is normalized, and its `icon()` is the only avatar-or-runtime decision. `SessionDisplay`, `ChatChoice`, `ArchivedItem`, the palette, the archived header, `pane_identity_icon` and `sidebar_tab_icon` all use it (spec §1).
2. The local and remote Info cards share an extracted `info_identity_slot`, and their text columns stay as they are (spec §2).
3. Avatar colors become static, exhaustive `theme::avatar_colors_for(variant)` data. The light values are generated once from today's solver. `AvatarHue::Fixed` holds a slot index, and the solver and its mirror list go (spec §3).
4. `RoleAvatar` paints its cells in one `canvas`, with edges snapped to device pixels and square cells as today. The unused presence dot is deleted (spec §4).

## 3. Read first

- `docs/features/1623-chat-identity-avatar.md`, all of it.
- `crates/runner-app/src/chat_icon.rs`, `ui/avatar.rs`, and `theme.rs` (`ThemeColors`, `colors_for`, `ThemeVariant::is_light`).
- `surfaces/front_page/model.rs` (`SessionDisplay`), `surfaces/sidebar/{link.rs,menus.rs,rows_render.rs,active.rs}`, `surfaces/settings/archived.rs`, `surfaces/command_palette/catalog.rs`, `surfaces/panes/{mod.rs,pane.rs,tab.rs,panel.rs}`.
- `git show 0e477e61` (#1621's change) for the shape of every call site.

## 4. Deliverables and boundaries

- Two commits, each building and passing its tests:
  1. `refactor(ui): derive chat icons from one chat identity and static avatar colors (#1623)`: spec §§1–3, with the spec, its `docs/features/README.md` entry and this brief folded in.
  2. `perf(ui): paint role avatar cells in one canvas (#1584)`: spec §4.
- The PR description lists the generated light avatar color table (spec §3) and says how it was produced.
- Non-goals: no protocol, daemon, CLI, storage or guide changes. No rounding of corner cells. No list virtualization. No crew-picture layout changes. The mission feed and rail keep using `hue_for_seed(..).color()`, and their values do not change.
- Every existing test passes without weaker assertions. A test whose call shape changes keeps an assertion of equal strength. Normalization cases move to `ChatIdentity` tests.

## 5. Validation and handoffs

- **`@coder`:**
  - Implement both commits and add the spec's automated tests (identity normalization, icon mapping, dark colors exact, light ≥ 3:1, cell geometry at sizes 12/28/96 and scale factors 1/2).
  - Run `cargo test -p runner-app`, `make clippy`, `make fmt-check` and `git diff --check`. The new tests are pure, so no stress loop is needed. Run heavy suites one at a time with other active worktrees.
  - Do not launch the app. Hand the committed candidate to `@reviewer`.
- **`@reviewer`:**
  - Check that every surface in spec §1 goes through `ChatIdentity`, with no leftover trims or `for_chat` / `for_remote_session` paths.
  - Check that the remote rules are preserved (kind `Agent`, shell runtime, older host), that the Info slot keeps its selectors, and that the light colors match the solver's output at `84b97140` (re-derive a few with a scratch test).
  - Check the canvas geometry (snapping, no seams or overlap, square corner cells, 0.45 dimming still applied by `ChatIcon::render`), and confirm the dead presence code is gone.
  - Check that no assertion got weaker. On a clean review, hand the candidate SHA and the live checks to `@qa`, and add `reviewed` naming the head once the PR is open.
- **`@qa`:**
  - Take `script/qa-lock acquire --timeout 540` before building, and release it after the app and daemon exit.
  - Build the baseline first: `git switch --detach 84b97140`, then `make run`, and capture each check's surfaces. Then `git switch refactor/1623-chat-identity-avatar` and confirm HEAD is the candidate and the tree is clean.
  - Run the spec's L1–L4 on the candidate, comparing with the baseline: L1 local identity surfaces and L4 one-paint sizes in Carbon and Runner Light, L2 remote parity on the same-Mac two-host relay fixture, L3 light colors in Runner Light, Solarized Light and Catppuccin Latte.
  - Use Codex on a cheap model at low effort in fresh `/tmp` projects. Archive only your own chats.
  - Record the run in `docs/tests/runs/1623-chat-identity-avatar-mac.md`, commit it on the branch, and put the per-check results in the PR body. Remove `needs-live-test` only when every check passes.

## 6. Authorization

Jason approved the `neon trio` (`coder`, `reviewer`, `qa`; 3 agents) for #1623 with #1584 folded in. The crew may commit and push `refactor/1623-chat-identity-avatar`. It opens a non-draft PR against `main` with `Fixes #1623` and `Fixes #1584`, labeled `no-behavior-change`, `risk-medium` and `needs-live-test`, and drives CI green on macOS and Windows. Do not merge.
