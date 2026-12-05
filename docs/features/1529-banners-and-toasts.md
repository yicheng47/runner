# 1529 — Feedback system: redesigned banners, bottom-right toasts, and inline alerts

Tracking issue: [#1529](https://github.com/yicheng47/runner/issues/1529). Status: design signed off 2026-12-05 (Jason: **T3 · Bottom-Right** toasts, **B1 · Tinted Inset Island** workspace banners, neutral toast cards, and 4-tier call-site migration; sidebar header left unchanged). Design source: `runner/desktop/specs/1529-banners-and-toasts.pen` in `yeelinks_design`, with PNG exports in `runner/desktop/specs/exports/1529-banners-and-toasts/` (copied to `target/design-ref/1529/` in the worktree). The canvas wins on visual detail, spacing, and tokens; this spec wins on behavior. Sample copy in the design is illustrative.

## Motivation

Error and status notices across Runner currently mix hardcoded dark-only RGB styling, uncloseable transient banners that shift and resize split PTYs, a bottom-docked remote error banner with an orphaned sibling `Retry` button, flat edge-to-edge workspace bars inside padded modals and Settings pages, and split top-center vs. bottom-center toast anchors.

Specifically:

- `notice_banner` in `crates/runner-app/src/ui/surfaces.rs` hardcodes `0x22161a` / `0x4a2226` / `0xd8d8dc` for `Tone::Danger`, breaking Runner Light and all five other light themes. `render_restore_fallback_banner` in `crates/runner-app/src/surfaces/worktree_restore.rs` duplicates the same hardcoded RGB values.
- `chat_error` (~30 write sites including `Too small to split`, attachment errors, archive errors, and terminal/tab failures) renders as a fixed 41 px `notice_banner` with no dismiss button and no timeout, pushing pane islands downward (triggering PTY resize) and sticking until a later unrelated success happens to clear `chat_error`.
- `remote.action_error` in `crates/runner-app/src/surfaces/remote_client/workspace/render.rs` is appended after `.child(body)` at the bottom of the workspace, with the optional `Retry` button rendered as a separate sibling beneath it. `mission_workspace/view.rs` similarly pushes a separate `Retry` sibling after its notice list, and `REMOTE_CONTROL_FAILED` renders an unstyled bare red line inside a pane.
- Roughly 13 modal, form, and Settings callers render flat edge-to-edge 41 px `border_b` bars inside rounded dialogs or above Settings cards, and `ToastHost` splits placement between top-center (default) and bottom-center (`pin_lock_warning`, `remote_pairing`).

## Architecture: 4-tier feedback system

Every in-app feedback message in `runner-app` maps to exactly one of four tiers, obeying four non-negotiable invariants:

1. **Zero hardcoded RGB colors:** all tinted surfaces and borders are derived dynamically from the active theme (`theme::panel()`, `tone_color(tone)`, and `theme::text()`) so all 12 dark and light themes render with coherent semantic tints and readable text contrast (AAA ≥ 10:1 in the default Dark Carbon and Runner Light themes, AA ≥ 4.5:1 in Catppuccin Mocha and Catppuccin Latte, and proportional to each palette's native panel contrast in lower-contrast palettes such as Solarized).
2. **Zero uncloseable transient errors:** every transient one-shot failure auto-dismisses and can be dismissed immediately via click or `×`.
3. **Zero bottom-docked error banners and zero orphaned action buttons:** workspace banners always dock at the top of their owning surface, and every action (`Retry`, `Open log`, `Try again`, `Restore in main checkout`) lives inside its notice.
4. **Zero accidental PTY resizes:** transient action errors float as overlays (`Toast`) and never shift split pane islands or trigger `SIGWINCH`.

### Theme-agnostic semantic surface tokens

Add a small helper in `crates/runner-app/src/theme.rs` (for example `surface_tint(base, tone, alpha)` using linear RGB/sRGB blend over `theme::panel()`) used by both `WorkspaceBanner` and `InlineAlert`:

- `surface_bg(tone)`: blend `theme::panel()` toward `tone_color(tone)` by `0.085` (8.5% semantic tint on panel ground; resolves to `#302229` Danger / `#302A23` Warning / `#1F2F36` Info in Dark Carbon, and `#F5E8EC` Danger / `#F3EDE5` Warning / `#E4EFF4` Info in Runner Light).
- `surface_border(tone)`: blend `theme::panel()` toward `tone_color(tone)` by `0.30` (30% semantic hairline; resolves to `#612C39` / `#614A22` / `#265A65` in Dark Carbon, and `#EEBFC9` / `#E8D3B3` / `#B1D8E5` in Runner Light).
- `text_color`: `theme::text()` (over 10:1 AAA contrast in Dark Carbon and Runner Light; ≥ 4.5:1 AA in Catppuccin Mocha and Catppuccin Latte; proportional to native panel contrast in lower-contrast palettes such as Solarized).
- `icon_color`: `tone_color(tone)`.
- **Per-tone default icons:** `Tone::Danger` → `circle-x.svg` (callers such as worktree restore fallback may override to `triangle-alert.svg`), `Tone::Warning` → `triangle-alert.svg`, `Tone::Info` → `info.svg`, `Tone::Accent` → `circle-check.svg`, `Tone::Neutral` / `Tone::Muted` → `info.svg`.

### Tier 1 — Toast (signed off: T3 · Bottom-Right, neutral card)

- **When:** transient one-shot results, confirmations, and action failures that should never shift layout or resize terminals.
- **Placement (T3):** unified **bottom-right** of the window (`bottom: 20 px`, `right: 20 px`, zoom-scaled) for every toast — removing the `toast.bottom` split so default, `pin_lock_warning`, and `remote_pairing` toasts all share one consistent anchor. Keeps pane headers, split dividers, top-center command palette & `REMOTE_RECONNECTING_PILL`, top-right `TerminalFindBar`, and bottom-left CLI prompts unobstructed.
- **Visual design (`cmp/Toast`):** neutral card (`bg: theme::panel()`, `border: 1 px theme::border_strong()`, `cornerRadius: 10 px`, outer shadow `0 8 24 theme::scrim()`, `padding: [9, 12, 9, 14]`, `gap: 10 px`). Tone lives in the `15 px` leading icon (`$danger`, `$warning`, `$accent`, `$muted`). Body copy is `theme::text_body()` (`13 px`), `theme::text()`, `line_height: 18 px`, wrapping cleanly past `max_w: 420 px` (`540 px` when carrying an inline action). Trailing `14 px` `close.svg` in `theme::faint()` hovering to `theme::text()`.
- **Inline action slot:** generalize `open_remote` into a clean optional `ToastAction` (label + semantic action kind, e.g. `OpenRemote`, `RetryRemoteShell`, `RetryMissionShell`, `RetryRemoteControl`, or callback) rendered inside the toast directly left of `×` as a compact `ButtonSize::Sm` secondary pill (`padding: [4, 9]`, `radius: 6 px`, `bg: theme::raised()`, `border: theme::border_strong()`). Clicking the action invokes it and dismisses the toast without bubbling to the card's plain-dismiss handler.
- **Duration & interaction:**
  - `4 000 ms` default for `Info`, `Success`, `Restart`.
  - `6 000 ms` default for `Error` and `Warning` (extra read time for failures or inline `Retry`); explicit persistent toasts (e.g. `pin_lock_warning` when `duration_ms: None`) remain until dismissed.
  - Hovering the toast pauses auto-dismiss; leaving resumes or resets the remaining expiry cleanly without leaking stale timers.
  - Clicking the toast body or `×` dismisses immediately. Never steals terminal focus.
  - While `daemon_disconnected` is true, non-daemon toasts remain suppressed so the daemon crash banner is the single clear recovery surface (preserving existing `app_shell` behavior and tests). Keep elevated z-priority (`101`) while the remote PIN modal is open.

### Tier 2 — Workspace Banner (signed off: B1 · Tinted Inset Island)

- **When:** genuine ongoing workspace/system states or blocking choices that require context and explicit user action.
- **Placement:** always docked at the **top** of its owning workspace (above the pane islands inside the chat tab, above mission tabs/body inside the mission workspace, or at top of the app shell for non-chat routes when `runnerd` is disconnected). Never appended below the workspace body.
- **Visual design (`cmp/BannerInset`):** rounded island (`cornerRadius: 10 px`, `1 px` `surface_border(tone)`, `bg: surface_bg(tone)`), inset `8 px` horizontally/top with a `6 px` gutter separating it from the pane islands below (harmonizing with `#1086` Pane Island geometry). `min-h: 40 px`, `padding: [9, 12, 9, 14]`, `gap: 10 px`. Leading `15 px` tone icon, `theme::text_ui()` (`12 px`, `line_height: 18 px`) `theme::text()` message that wraps naturally to 2–3 lines instead of rigid `41 px` single-line truncation. Right-aligned compact action cluster (`gap: 6 px`) holding optional ghost/secondary `ButtonSize::Sm` buttons inside the banner, followed by a `24×24` `×` icon dismiss button (`close.svg`, `13 px`) whenever the banner is dismissible.
- **Dismissibility:** dismissible by default via `×` (replacing verbose `"Dismiss"` text buttons when paired with an action, saving ~50 px). Non-dismissible **only** for blocking daemon outages (`render_daemon_banner` while `daemon_disconnected` is true).
- **Retained Tier 2 sites:**
  1. `render_daemon_banner` (`app_shell/notices.rs`): `Tone::Danger`, non-dismissible, `Open log` (ghost) + `Try again` (secondary, loading/disabled state preserved). Keep debug selectors `DAEMON_CRASH_BANNER`, `DAEMON_CRASH_MESSAGE`, `DAEMON_OPEN_LOG`, `DAEMON_TRY_AGAIN`.
  2. `render_restore_fallback_banner` (`worktree_restore.rs`) in chat tab (`panes/tab.rs`) and mission workspace (`mission_workspace/view.rs`): `Tone::Danger` with `triangle-alert.svg` icon, wrapping copy, `Restore in main checkout` (secondary) + `×` dismiss. Keep `RESTORE_FALLBACK_BANNER` and `RESTORE_IN_MAIN_BUTTON` debug selectors.
  3. Persistent `chat_warning` (`panes/tab.rs`) and `mission_workspace.warning` (`mission_workspace/view.rs`): `Tone::Warning`, dismissible via `×`.

### Tier 3 — Inline Alert (`cmp/InlineAlert`)

- **When:** validation errors, load failures, and recovery prompts scoped inside a dialog, launcher, form, or Settings/detail page.
- **Visual design (`cmp/InlineAlert`):** compact rounded card (`cornerRadius: 8 px`, `1 px` `surface_border(tone)`, `bg: surface_bg(tone)`, `padding: [10, 12]`, `gap: 9 px`, `alignItems: start`). Leading `14 px` tone icon wrapped with `pt: 2 px` to align to the first text line, wrapping `12 px` (`theme::text_ui()`, `line_height: 18 px`) `theme::text()` message, optional compact `Retry` / primary-recovery button, and optional `×` close icon aligned to the first line.
- **Callers migrating from `notice_banner` / `render_restore_fallback_banner` to `InlineAlert`:**
  - Modals & launchers: `start_chat/launcher.rs`, `start_chat/add_role.rs` (preserve `ADD_ROLE_ERROR`), `crews/add_slot.rs`, `mission_workspace/rail.rs` (rename modal), `template_import/render.rs` (both sites).
  - Detail & editor pages: `crews/editor.rs` (both sites), `roles/detail.rs` (all four sites), `ui/list.rs` (preserve `PAGINATED_LIST_ERROR`).
  - Settings pages: `settings/agents/render.rs` (keeps inline `Retry`), `settings/archived.rs` (both load error and `restore_fallback` using `InlineAlert` with `Restore in main checkout` + `×`, preserving `RESTORE_FALLBACK_BANNER` / `RESTORE_IN_MAIN_BUTTON`), `settings/skills.rs` (both sites), `settings/mcp.rs` (both sites), `settings/about.rs`.

### Tier 4 — Pane Strip & Floating Status Pill

- **`FILE_DELETED` (`files/open_file/render.rs`):** keep and standardize as the quiet `34 px` pane subbar (`bg: theme::panel()`, `border_b: theme::border()`, `14 px` `file-x.svg` in `theme::danger()`, `12 px` `theme::text()`, `Close tab` action). Preserve `FILE_DELETED`, `FILE_DELETED_TEXT`, `FILE_DELETED_CLOSE`.
- **`REMOTE_RECONNECTING_PILL` (`remote_client/workspace/render.rs`):** keep as the top-center floating `32 px` rounded-full status pill (`bg: theme::panel()`, `border: surface_border(Warning)`, `refresh-cw.svg` in `theme::warning()`) so reconnects never shift terminals. Preserve `REMOTE_RECONNECTING_PILL`. (Host-access-off copy remains tracked in [#1041](https://github.com/yicheng47/runner/issues/1041).)
- **`REMOTE_TAKEN_BACK` (`remote_client/workspace/render.rs`):** keep as a clean `34 px` themed pane strip (`bg: theme::panel()`, `border_b: theme::border()`, leading `monitor.svg`, `Take control` button) directly under the pane header; preserve `REMOTE_TAKEN_BACK`. (Full host-modal vs. client-banner unification remains tracked in [#1563](https://github.com/yicheng47/runner/issues/1563).)
- **`REMOTE_CONTROL_FAILED` (`remote_client/workspace/render.rs`):** retire the unstyled bare red text strip inside the pane. Failed take-control attempts emit a Tier 1 `Error` Toast (`client.take_control_failed` with inline `Retry` when `no_controller` or retryable, clearing `control_failed` cleanly on dismiss/retry/success). Update remote client tests accordingly without weakening the no-passive-sync-loop assertions.

### Call-site migration: transient errors moving to Tier 1 Toasts

- **`chat_error` (~30 write sites across `chat/{mod,layout,attachment,close,actions}.rs`, `panes/tab.rs`, `start_chat/{launch,terminal,launcher/mission}.rs`, `sidebar/{activation,archive}.rs`, `front_page/actions.rs`, `windowing/mod.rs`, `notifications.rs`, `agent_recovery.rs`, `background_tasks.rs`, `root/init.rs`):** route transient chat/pane action errors (including `Too small to split`, attachment/archive/close/launch errors) through `show_toast(..., ToastTone::Error, cx)` instead of pinning a top banner. Remove the uncloseable `CHAT_ERROR_BANNER` from `panes/tab.rs` so split panes never shift or resize when an action fails.
- **`remote.action_error` (`remote_client/workspace/{mod,render,layout,sync}.rs`, `remote_client/actions.rs`):** remove the bottom-docked `notice_banner` and its orphaned sibling `Retry` button from `render_remote_workspace`. Emit a Tier 1 `Error` Toast instead, attaching an inline `Retry` action directly inside the toast when `shell_placement` retry is available and the host supports `layout`.
- **`mission_workspace.error` + orphaned `Retry` (`mission_workspace/{view,input,drawer,rail,state}.rs`):** route transient mission action errors through the window's Tier 1 `Error` Toast (including an inline `Retry` action when `presentation.shell_retry_available()` and supported, eliminating the separate sibling `Retry` button pushed into `notices`). Keep persistent `restore_fallback` and `mission_workspace.warning` as Tier 2 top inset banners.

## Implementation phases

1. **Theme tokens & shared UI primitives (`crates/runner-app/src/{theme.rs,toast.rs,ui/surfaces.rs,ui/mod.rs}`):** add `theme::surface_tint` / semantic feedback bg & border helpers; build redesigned `WorkspaceBanner` (Option B1 inset island, wrapping, per-tone icons, built-in optional `×` dismiss and action slot) and `InlineAlert` (Tier 3 compact rounded alert); update `ToastHost` & `render_toast` (`app_shell/notices.rs`) to unified T3 bottom-right placement, 4 s / 6 s durations, hover-to-pause, and generalized inline `ToastAction` slot.
2. **Migrate transient errors & remote surfaces (`panes/tab.rs`, `chat/*`, `remote_client/*`, `mission_workspace/*`, `worktree_restore.rs`):** move `chat_error`, `remote.action_error` (+ inline `Retry`), `mission_workspace.error` (+ inline `Retry`), and `REMOTE_CONTROL_FAILED` to Tier 1 Toasts; remove bottom-docked error banner and orphaned `Retry` buttons; migrate `render_daemon_banner`, `render_restore_fallback_banner`, `chat_warning`, and `mission_workspace.warning` onto `WorkspaceBanner` (removing all hardcoded `0x22161a` / `0x4a2226` / `0xd8d8dc` RGB literals); polish `REMOTE_TAKEN_BACK` pane strip.
3. **Migrate modal, form, and Settings alerts + tests:** migrate all ~13 form/modal/detail/Settings `notice_banner` callers (plus `settings/archived.rs` `restore_fallback`) onto `InlineAlert`; retire the legacy flat `notice_banner` if unused (or keep only as a thin wrapper if any test needs it, with zero hardcoded RGBs); update and add unit/GPUI visual tests across Dark Carbon, Runner Light, Catppuccin Mocha, and Catppuccin Latte.

## Non-goals

- Sidebar header button/icon changes (dropped during design review on 2026-12-05).
- Host-access-off reconnection copy ([#1041](https://github.com/yicheng47/runner/issues/1041)) and host-modal vs. client-banner take-control unification ([#1563](https://github.com/yicheng47/runner/issues/1563)).
- Multi-toast vertical queue stacking beyond a clean single active toast slot (a new toast replaces the current one, matching existing `ToastHost` semantics).
- Any daemon, SQLite, CLI, or companion protocol changes (`frontend-only`).

## Validation

### Automated (`runner-app`)

- `theme::surface_tint` / banner & alert color tests confirming zero hardcoded dark RGBs and distinct light/dark background & border colors across `Carbon`, `RunnerLight`, `CatppuccinMocha`, and `CatppuccinLatte` at `0.8×`, `1.0×`, and `1.5×` zoom.
- `WorkspaceBanner` wrapping tests verifying multi-line messages (e.g. worktree restore fallback) grow cleanly without clipping actions or `×` in narrow windows, and `render_daemon_banner` omits `×` while keeping `Open log` and `Try again`.
- `ToastHost` and `app_shell` tests verifying unified bottom-right geometry (including `pin_lock_warning` and `remote_pairing`), 4 s vs. 6 s durations, hover pause/resume, click/`×` dismissal, inline action invocation (`Open Remote access`, `Retry`), suppression while `daemon_disconnected`, and `Too small to split` firing a toast without shifting or resizing split terminal panes.
- Remote workspace tests verifying `remote.action_error` and `REMOTE_CONTROL_FAILED` emit toasts (with inline `Retry` where applicable) and no bottom banner or orphaned sibling `Retry` renders, while `REMOTE_RECONNECTING_PILL` and `REMOTE_TAKEN_BACK` stay intact and passive syncs do not loop.
- Stress-test any background timer / async toast expiry tests with `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'`.

### Live checks on macOS (`docs/tests/runs/1529-banners-and-toasts-mac.md`)

Every check below directly exercises behavior changed by this diff:

1. **Transient split error → Bottom-Right Toast & zero PTY resize:** split panes in a chat/terminal tab until at minimum width and trigger **Split Right** again; verify `"Too small to split"` appears as a bottom-right neutral toast (`×` dismissible and auto-dismisses after ~6 s, pausing on hover), and existing terminal panes do not shift or resize.
2. **Dark Carbon & Runner Light parity (Bug 2 fix):** switch between **Runner (Dark)** and **Runner Light** (and one third-party light theme such as Catppuccin Latte) while inspecting:
   - a Tier 1 bottom-right Error/Success toast (clean neutral card + readable shadow);
   - a Tier 2 B1 inset island banner (e.g. worktree restore fallback in a chat tab with a deleted worktree/branch, or daemon banner) — verify soft theme-tinted surface, crisp hairline border, readable primary text, clean 2-line wrapping, and working `Restore in main checkout` + `×`;
   - a Tier 3 `InlineAlert` inside a modal (e.g. duplicate handle in **Add role** or invalid form submission in **Roles / Crews / Settings**) — verify rounded 8 px card instead of an edge-to-edge 41 px bar.
3. **Unified toast anchor across previously split sites:** trigger both a regular toast (e.g. save setting / copy / `Too small to split`) and a remote pairing or PIN-lock toast; verify all land at the same **bottom-right** corner with inline actions clickable.
4. **Remote workspace feedback (same-Mac two-host relay fixture):** trigger a remote action error / take-control state and reconnect state; verify `REMOTE_RECONNECTING_PILL` floats top-center without shifting terminals, `REMOTE_TAKEN_BACK` shows a clean 34 px pane strip with `Take control`, and transient remote failures appear as bottom-right toasts (with inline `Retry` where applicable) with zero bottom-docked error banner.
5. **Open file `FILE_DELETED` strip:** open a file in the Files viewer and delete it on disk; verify the 34 px `FILE_DELETED` strip stays clean in both Dark and Light modes and `Close tab` closes it.

Windows and Linux visual checks are recorded as not run on macOS; cross-platform theme/layout tests cover geometry across variants and zooms, and `needs-live-test` remains on the PR for remaining platforms.
