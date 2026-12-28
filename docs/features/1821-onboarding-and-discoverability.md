# Onboarding v2 and zero-chrome feature discoverability

Tracking issue: [#1821](https://github.com/yicheng47/runner/issues/1821) · Status: Draft design & spec (awaiting sign-off on open canvas options) · Design source: `runner/desktop/specs/1821-onboarding-and-discoverability.pen` in `YeelinksCo/yeelinks_design` at `b1c2ff7`.

## Motivation

Runner `0.23.0` shipped the peer **Files** pane and B2 Launcher tool strip ([#1817](https://github.com/yicheng47/runner/issues/1817)), reusable first-time tips starting with `Split → Files` ([#1843](https://github.com/yicheng47/runner/issues/1843)), and tightened pane headers and scoped shortcuts ([#1849](https://github.com/yicheng47/runner/issues/1849)). Even with those in place, new users still face a steep first-run threshold and core capabilities remain difficult to find once Setup completes:

- **Standard discovery channels dead-end.** `app_menus()` in [startup.rs](../../crates/runner-app/src/startup.rs) only exposes `New Window` under **File** and `Enter Full Screen` under **View**, with no **Session** or **Help** menu for macOS `Help → Search` indexing. Clicking the sidebar `🔍>` button (`⌘K`) opens strictly places-only `[Search]` ([command_palette/mod.rs](../../crates/runner-app/src/surfaces/command_palette/mod.rs)), so searching for `theme`, `crews`, `setup`, or `split` hits `"No places match"` unless the user notices the `Backspace`-on-empty-input hint; Root Commands itself omits `Crews`, `Roles`, `New crew`, `New role`, `Import template…`, `Browse sample crews`, `Open setup`, `Keyboard shortcuts`, `Runner guide`, and `Reveal logs`.
- **Empty states and team primitives lack clear entry points.** `No projects yet.` in [sidebar/view.rs](../../crates/runner-app/src/surfaces/sidebar/view.rs) is passive text instead of an action. Since [#1330](https://github.com/yicheng47/runner/issues/1330) moved **Crews** and **Roles** into `Projects ▾` ([switcher.rs](../../crates/runner-app/src/surfaces/app_shell/switcher.rs)), team management and sample crews sit hidden at rest even though Setup's Starter Crew card still tells users to `"edit it later in Crews"`.
- **Onboarding stops short of Runner's core value.** Setup ([setup.rs](../../crates/runner-app/src/surfaces/start_chat/setup.rs)) never asks for a project folder, so **Start your first chat** drops users onto the Launcher in `~` with a home-directory sample prompt — leaving **Projects**, **Checkout (Git worktrees)**, and **Files/Changes** unused on day one. Clicking **Open terminal** on a `Sign in needed` row abandons Setup for a blank `~` shell instead of running the CLI login command in place. Vocabulary cards (`Chat`/`Crew`/`Mission`) omit `Role`, and onboarding ends permanently after a solo chat with no bridge to trying a multi-agent `Pair coding` **Mission**.

## Settled decisions

- **Design together, ship in two phased PRs.** Track 1 (zero-chrome discoverability) and Track 2 (Onboarding v2) share one coordinated design spec and land as two focused PRs so Track 1 ships quickly as a `frontend-only` win while Track 2 follows cleanly with Setup v2, in-place sign-in, and Launcher progression.
- **Native menu bar on macOS only.** macOS populates `app_menus()` (**Runner**, **File**, **Edit**, **View**, **Session**, **Window**, **Help**). Windows and Linux keep their chrome-free custom `WinTitlebar` with no added menu bar and expose the same actions through `Ctrl+Shift+P` Command Palette and Settings.
- **Related open issues stay separate.** [#1482](https://github.com/yicheng47/runner/issues/1482) (unified file finder and palette placement) and [#1636](https://github.com/yicheng47/runner/issues/1636) (quiet-start role chat hint) remain tracked separately.

## Design options on canvas (awaiting sign-off)

All six boards live on `Issue #1821 — Onboarding & Discoverability` in `runner/desktop/specs/1821-onboarding-and-discoverability.pen` (`b1c2ff7`), each with Dark and Runner Light verification. The recommended combination is **`1A + 3A + S1 + M2`**.

| Decision | Board & ID | Options drawn | Recommended & main tradeoff |
| --- | --- | --- | --- |
| `⌘K` `[Search]` command discovery | `T1-A · Command Palette — Unified Search & Catalog (1821)` (`qx07k`) | **Option A:** Always append matching `COMMANDS` below Places while typing (empty `[Search]` stays places-only). **Option B:** Show `COMMANDS` only when 0 places match. | **Option A.** Prevents common chat/crew titles (`"setup"`, `"crews"`, `"theme"`, `"split"`) from blocking command fallback, at the cost of 1–4 command rows below place hits when both match. |
| `Crews` & `Roles` visibility | `T1-C · Empty States, Crews & Roles Visibility & Launcher Hints (1821)` (`HrLPh`) | **Option A:** Zero extra sidebar chrome (`Projects ▾` unchanged) + Launcher `Step::Crews` footer links (`+ New crew`, `Manage crews`, `Samples ↗`) + `⌘K` + macOS `View` menu. **Option B:** Quiet `users` icon in sidebar footer beside Host & Settings. **Option C:** Slim `Crews · Roles` bar above the footer divider. | **Option A.** Preserves `#1330`'s calm sidebar and surfaces team controls at the exact point users enter Mission, vs. adding a 3rd bare footer icon (**B**) or 28 px permanent vertical chrome (**C**). |
| Setup v2 layout | `T2-A · Setup v2 — First Project, Intro & Starter Crew (1821)` (`Yy6dc`) | **Option S1:** Single-screen Setup compacting vocabulary cards into one 4-term bar (`Chat · Role · Crew · Mission`) + optional `First project` card + adaptive CTA (`Start in runner ↵`). **Option S2:** 2-step wizard (`1. Agents` → `2. Project & Crew`). | **Option S1.** Keeps single-screen ~60 s Setup fitting cleanly in 900 px with zero extra clicks, vs. extra breathing room at the cost of a mandatory `Continue →` step (**S2**). |
| Solo chat → first Mission bridge | `T2-C · Post-Setup Launcher Bridge — Solo Chat → First Mission (1821)` (`K6JIx`) | **Option M1:** Dismissible 3-item Getting Started checklist below the Launcher card. **Option M2:** Single calm dismissible `Try a Mission with Pair coding` card after 1st chat with 0 missions, opening a pre-filled editable read-only starter goal. **Option M3:** Zero extra cards; `#1843` anchored tip on the Launcher's `Mission` tile. | **Option M2.** Avoids duplicating `#1843`'s `Split → Files` tip (unlike **M1**) while keeping a persistent, 1-click editable starter Mission until tried or dismissed (unlike **M3**'s transient 8 s tip). |

Additional settled-shape boards in the same file:

- `T1-B · macOS Native Menu Bar & Help Menu (1821)` (`b1wmi3`) — complete `app_menus()` layout, macOS `Help → Search` indexing preview, shared GPUI action wiring, remote-window gating, and Windows/Linux parity contract.
- `T2-B · In-Place Agent Sign-In & Auto-Recheck (1821)` (`krf60`) — 3-step journey reusing `AgentUpdateDialog` (`640×320` live modal terminal) with `RuntimeTaskKind::SignIn`, per-runtime auth command table (`claude auth login`, `codex login`, `agy auth login`), Runner Light check, and auto-recheck + Starter Crew upgrade on exit.

## Scope

### Phase 1 (PR 1) — Zero-chrome feature discoverability (`frontend-only`)

1. **Command Palette cross-matching and +10 Root commands** ([command_palette/mod.rs](../../crates/runner-app/src/surfaces/command_palette/mod.rs), [catalog.rs](../../crates/runner-app/src/surfaces/command_palette/catalog.rs), [render.rs](../../crates/runner-app/src/surfaces/command_palette/render.rs)):
   - Keep empty `[Search]` (`⌘K` / sidebar `🔍>`) strictly places-only (`RECENTS`, `MISSIONS`, `CHATS`, `TERMINALS`, `ROLES`, `CREWS`).
   - Apply the signed-off Option A or Option B behavior when a non-empty query is typed inside `[Search]`, excluding the redundant `Search…` pill item and allowing pill commands (`Switch theme…`, `Settings…`, `Switch computer…`) to swap pills seamlessly; `Backspace` on empty input continues popping to Root.
   - Add 10 Root commands with English and Simplified Chinese aliases, omitting local-only actions in remote windows: `Crews`, `Roles`, `New crew`, `New role`, `Import template…`, `Browse sample crews`, `Open setup`, `Keyboard shortcuts`, `Runner guide` (`https://runnersh.dev/docs/` / `/zh-CN/docs/`), and `Reveal logs`.
2. **macOS native menu bar and Help menu** ([startup.rs](../../crates/runner-app/src/startup.rs), [lib.rs](../../crates/runner-app/src/lib.rs)):
   - Expand `app_menus()` across **Runner** (`Settings…`, `Open Setup…`), **File** (`New Tab`, `New Terminal`, `New Mission`, `New Window`, `Add Project…`, `New Crew`, `New Role`, `Import Template…`, `Close Pane`, `Close Window`), **Edit** (`Find in Terminal`), **View** (`Command Palette`, `Commands`, `Toggle Left Sidebar`, `Switch Sidebar View`, `Crews`, `Roles`, `Show Files`, `Show Changes`, `Search Files`, `Zoom In/Out/Actual Size`, `Enter Full Screen`), **Session** (`Split Pane Right/Down`, `Maximize Pane`, `Previous/Next Pane`, `Session Info`, `Pin Tab`, `Stop/Resume Session`), **Window** (`Minimize`, `Switch Computer…`, `Return to This Computer`, `Previous/Next Page`), and **Help** (`Runner Guide`, `Sample Crews`, `Keyboard Shortcuts`, `Open Setup…`, `Reveal Logs in Finder`, `Report an Issue…`).
   - Dispatch through the shared GPUI action layer so live keybindings, locale changes, and remote-window gating stay aligned with the Command Palette.
3. **Actionable sidebar empty state, `Crews`/`Roles` entry, and quiet Launcher hints** ([sidebar/view.rs](../../crates/runner-app/src/surfaces/sidebar/view.rs), [launcher.rs](../../crates/runner-app/src/surfaces/start_chat/launcher.rs), [launcher/mission.rs](../../crates/runner-app/src/surfaces/start_chat/launcher/mission.rs)):
   - Turn passive `No projects yet.` under `PROJECTS` into a clickable `+ Add a project…` row triggering the existing inline project creator.
   - Implement the signed-off `Crews` & `Roles` visibility option (`3A`, `3B`, or `3C`), including Launcher `Step::Crews` footer links (`+ New crew`, `Manage crews`, `Browse samples ↗`) under Option A.
   - Add a whisper-quiet borderless shortcut strip (`⌘K Search & commands · ⇧⌘P Commands · ⌘. Views & Crews · ⌘, Settings` on macOS, platform-adjusted keys on Windows/Linux) beneath the full-page New Tab Launcher only, hidden in split panes and narrow heights.

### Phase 2 (PR 2) — Onboarding v2 (first value in ~60 seconds)

1. **Setup v2 with optional First Project and 4-term intro** ([setup.rs](../../crates/runner-app/src/surfaces/start_chat/setup.rs), [ops/onboarding.rs](../../crates/runner-daemon/src/ops/onboarding.rs)):
   - Apply the signed-off Setup layout (`S1` single-screen with compact 4-term `Chat · Role · Crew · Mission` concept bar, or `S2` 2-step wizard).
   - Add an optional **First project** card supporting Empty (`Choose folder…`), Plain folder, and Git repo (`main · Git repo`) states via the native folder picker plus `Change` and `×` clear.
   - On finish with a folder selected, create the project in Runner, open the Launcher scoped to that project and Git checkout, populate the editable sample prompt for that codebase instead of `~`, and adapt the primary button label (`Start in <project> ↵`). Update Starter Crew copy and reopen hint to match `Projects ▾ → Crews`, `Help`, and `⌘K`.
2. **In-place agent sign-in and auto-recheck** ([setup.rs](../../crates/runner-app/src/surfaces/start_chat/setup.rs), [agent_update.rs](../../crates/runner-app/src/surfaces/agent_update.rs), [ops/runtime.rs](../../crates/runner-daemon/src/ops/runtime.rs), `crates/runner-core/src/protocol/`):
   - Add `RuntimeTaskKind::SignIn` alongside `Install` and `Update` in `runnerd`'s runtime task runner, mapping `ClaudeCode` → `claude auth login`, `Codex` → `codex login`, and `Antigravity` → `agy auth login` (falling back to the interactive CLI when no dedicated auth subcommand exists).
   - Replace Setup's `Open terminal` button on `Sign in needed` rows with `Sign in`, launching the existing `640×320` live terminal modal over Setup (with `Hide` → bottom-right task pill) and automatically running `runtime_refresh` + refreshing the Starter Crew proposal on exit.
3. **Launcher-only solo chat → first Mission bridge** ([launcher.rs](../../crates/runner-app/src/surfaces/start_chat/launcher.rs), [launcher/mission.rs](../../crates/runner-app/src/surfaces/start_chat/launcher/mission.rs), [app_settings.rs](../../crates/runner-app/src/app_settings.rs)):
   - Implement the signed-off progression option (`M1`, `M2`, or `M3`) strictly on the full-page local New Tab Launcher (never overlaying active terminals, never in split panes or remote windows).
   - Under recommended Option M2, show the dismissible starter-Mission card only when `onboarding_completed && chats_started >= 1 && missions_started == 0 && !dismissed && has_runnable_crew`, retiring permanently once any Mission starts or the user clicks `×`. Clicking `Try it →` opens Launcher `Step::Goal` with `Pair coding` (or the first runnable crew), the active project/folder, and an editable read-only repo-tour starter goal.

## Implementation phases

1. **Design sign-off:** Review `1821-onboarding-and-discoverability.pen` (`b1c2ff7`), finalize `1A/1B`, `3A/3B/3C`, `S1/S2`, and `M1/M2/M3`, remove `needs-design` from `#1821`, and lock the chosen options in this spec.
2. **Phase 1 PR (Track 1 — Discoverability):** Implement Command Palette cross-matching and +10 Root commands, macOS `app_menus()` + shared actions, clickable `+ Add a project…` empty state, chosen `Crews`/`Roles` entry, quiet full-page Launcher shortcut strip, EN/ZH translations, and bilingual guide updates.
3. **Phase 2 PR (Track 2 — Onboarding v2):** Implement `RuntimeTaskKind::SignIn` in `runner-core`/`runner-daemon`, Setup v2 First Project + 4-term intro + in-place sign-in modal + auto-recheck, Launcher solo-chat → first-Mission bridge with editable read-only starter goal, EN/ZH translations, and bilingual guide updates.

## Guide pages affected

- **Phase 1:** [docs/guide/guides/chats-and-windows.md](../guide/guides/chats-and-windows.md), [docs/guide/reference/keyboard-shortcuts.md](../guide/reference/keyboard-shortcuts.md), [docs/guide/concepts/crews.md](../guide/concepts/crews.md), [docs/guide/concepts/projects.md](../guide/concepts/projects.md), and their `docs/guide/zh-CN/` mirrors.
- **Phase 2:** [docs/guide/getting-started/install.md](../guide/getting-started/install.md), [docs/guide/getting-started/first-chat.md](../guide/getting-started/first-chat.md), [docs/guide/getting-started/first-mission.md](../guide/getting-started/first-mission.md), and their `docs/guide/zh-CN/` mirrors.

## Verification

**Automated**

- **Phase 1:** Extend `command_palette/tests.rs` (empty `[Search]` places-only, typing cross-match/fallback behavior, pill switching from `[Search]`, all 10 new commands, EN/ZH aliases, remote-window filtering), `startup.rs` / menu action dispatch tests (macOS menu structure and live shortcut rebuilds), sidebar empty-state click test, and full-page vs split Launcher shortcut strip visibility tests. Run `cargo test --locked -p runner-app`, `make clippy`, `make fmt-check`, and `python3 script/check-guide-translations.py`.
- **Phase 2:** Add `runner-daemon` unit/integration tests for `RuntimeTaskKind::SignIn` command resolution, exit verification, and `runtime/changed` refresh (stress-looping any test waiting on real background work with `cargo nextest run --stress-count 20`); extend `setup_tests.rs` (First Project empty/plain/git selection, project creation and Launcher handoff on finish, in-place sign-in modal open/hide/recheck, Starter Crew refresh) and `launcher/tests.rs` (solo-chat → Mission bridge eligibility, dismissal persistence, auto-retirement on Mission start, pre-filled safe starter goal, split/remote exclusion). Run `make verify` and `python3 script/check-guide-translations.py`.

**Live QA after implementation**

Record Phase 1 and Phase 2 live QA runs in `docs/tests/runs/1821-onboarding-and-discoverability-<platform>.md` under the QA lock, covering both Dark and Runner Light:

- **Phase 1 checks** (extending [WS-PALETTE-04](../tests/regression/workspace.md), [WS-SIDEBAR-07](../tests/regression/workspace.md), [WS-SIDEBAR-08](../tests/regression/workspace.md), and [WS-CREATE-24](../tests/regression/workspace.md)):
  - Verify `⌘K` / sidebar `🔍>` keeps empty `[Search]` places-only, surfaces matching commands when typing (`"crews"`, `"theme"`, `"setup"`), switches pills cleanly, and exposes all 10 new Root commands with bilingual matching (and hides local-only items in remote windows).
  - On macOS, inspect every `app_menus()` menu (**Runner**, **File**, **Edit**, **View**, **Session**, **Window**, **Help**), trigger representative actions (including `Help → Search`, `Runner Guide`, `Keyboard Shortcuts`, `Open Setup…`, `Reveal Logs in Finder`), and verify custom keybinding changes update menu shortcuts live. On Windows/Linux, verify `WinTitlebar` adds zero chrome and `Ctrl+Shift+P` reaches the new actions.
  - On a fresh database, verify `+ Add a project…` under `PROJECTS` starts inline project creation, verify the signed-off `Crews`/`Roles` entry point, and verify the quiet shortcut strip appears only on the full-page Launcher (never split panes).
- **Phase 2 checks** (extending [SET-SETUP-01..05](../tests/regression/settings.md)):
  - On a fresh isolated profile, open Setup v2, verify the 4-term concept bar and layout fit cleanly without unintended clipping, pick a scratch Git repo in **First project**, confirm `Start in <repo> ↵` creates the project, opens the Launcher on that repo/branch, and populates the editable sample prompt for that folder.
  - Using a controlled sign-in stub in a disposable `HOME`, click **Sign in** on a `Sign in needed` row, verify the in-place `640×320` live terminal modal runs over Setup without dropping into a blank `~` shell, test **Hide** → bottom-right pill → restore, and verify exit auto-rechecks sign-in status and refreshes Starter Crew.
  - Start one bounded solo chat in the scratch repo, return to the full-page Launcher (`⌘N`), verify the signed-off solo-chat → Mission bridge appears (never over active terminals or split panes), click `Try it →` to verify the editable read-only starter goal in `Step::Goal`, and confirm both dismissal (`×`) and starting a Mission retire it permanently across restart.
