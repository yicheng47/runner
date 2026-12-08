# 1623 — One chat identity, static avatar colors and one-paint avatars

Tracking issues: [#1623](https://github.com/yicheng47/runner/issues/1623), with [#1584](https://github.com/yicheng47/runner/issues/1584) folded in because both rewrite `crates/runner-app/src/ui/avatar.rs`. Status: assessed against `main` at `84b97140` on 2026-12-08; ready for implementation. No design: §§1–3 preserve behavior, and §4 uses one seamless device-pixel-snapped 5×5 grid formula across all sizes, fixing GPUI's per-cell rounding artifacts at non-multiple-of-5 sizes (12, 24, 26, 28, and 96 px) (Jason, 2026-12-08).

## Motivation

#1621 (fixing #1619) showed a role's avatar on role chats and adapted `RoleAvatar` to light themes. It took +1,306 / −131 lines across 26 files because the rule "a role-backed chat shows its role's avatar, anything else its runtime mark" has no single home in `runner-app`. Every surface re-derives it from raw local or remote records. [#1558](https://github.com/yicheng47/runner/issues/1558) (custom art for roles) changes that same rule. Without one owner it would have to fan out to every surface again.

The same PR put `RoleAvatar` into every role chat's sidebar row, palette result, archived row, link-picker row and pane mark. Each avatar is about 31 GPUI elements (a container, 5 row divs, 25 cell divs). The lists that show them rebuild every row on each refresh and scroll frame. That makes #1584 cheaper to do and more useful than when it was filed.

## Assessment

Each claim in the issues was checked against `84b97140`.

| Claim | Verdict | What the code shows |
|---|---|---|
| Chat identity is re-derived per surface (#1623 §1) | Confirmed | The role-handle rule (role id present, handle trimmed and non-blank; remote: session kind is not `Agent`) and the avatar-or-runtime choice appear in `role_avatar_seed_for_session`, `ChatIcon::for_chat`, `ChatIcon::for_remote_session` (`chat_icon.rs`), `SessionDisplay::remote` (`front_page/model.rs`), `remote_search_items` (`command_palette/catalog.rs`), `pane_identity_icon` (`panes/mod.rs`), `sidebar_tab_icon` / `sidebar_tab_icon_for_member` (`sidebar/menus.rs`), `ChatChoice::icon` (`sidebar/link.rs`) and `ArchivedItem::icon` (`settings/archived.rs`). Handles are trimmed in five of them. |
| Routing every surface through `SessionDisplay` (#1623 §1) | Corrected | `SessionDisplay::local` clones the whole `DirectSessionEntry`. Building one per palette item, picker row or archived row adds copying for no gain. A small `ChatIdentity` value is the right shared projection, and `SessionDisplay` holds one. |
| Local and remote Info headers duplicate each other (#1623 §2) | Partly | Only the 28 px identity slot is shared: avatar or runtime tile, with its test selector. The text columns differ on purpose. The local card has the `Role`, so it shows the display name over a monospace `@handle` and puts the runtime in the setup row. The remote card has only the handle, so it shows `@handle` over a runtime line. Extract the slot only. |
| The light palette is a runtime solver with a mirrored variant list (#1623 §3) | Confirmed | `LIGHT_VARIANTS` and `light_variant_index` duplicate `ThemeVariant::is_light()`. `AvatarHue::Fixed` stores a dark hex that `fixed_hue_index` looks up by position. Its fallback for an unknown hex is unreachable, because only `HUES` builds `Fixed`. Every other theme color is a hex constant in `theme.rs`; avatar colors are the one derived set. |
| 31 elements per avatar (#1584) | Confirmed | Unchanged since filing. |
| Corner radius `max(4, round(size × 0.23))` (#1584) | Stale | Since #1621 it is `max(2, round(size × 0.23))`. The code is the source of truth. |
| Rounded clipping (#1584) | Corrected | GPUI 0.3.14's `ContentMask` is a rectangle, so `overflow_hidden` clips cells to the tile's bounds, not its rounded corners. A painted corner cell draws square over the tile's rounded corner today, and the canvas port must keep that. Rounding the corner cells would be a visible change, outside this refactor. |
| Presence dot (#1584) | Dead code | Nothing calls `RoleAvatar::presence`. `RolePresence` is only re-exported from `ui/mod.rs`. Delete both instead of porting them. |

## Scope

Sections 1–3 preserve behavior. Section 4 replaces the old per-cell div rounding artifacts at non-multiple-of-5 sizes with an evenly filled, centered 5×5 grid (see §4). No protocol, daemon, CLI, storage or guide changes.

### 1. One chat identity (`chat_icon.rs`)

Add a value type next to `ChatIcon`:

```rust
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChatIdentity {
    pub(crate) runtime: String,
    pub(crate) role_handle: Option<String>,
}

impl ChatIdentity {
    pub(crate) fn direct(entry: &DirectSessionEntry) -> Self;
    pub(crate) fn remote(session: &runner_core::companion::Session) -> Self;
    pub(crate) fn icon(&self) -> ChatIcon;
}
```

- `direct` sets `role_handle` only when `role_id` is non-blank and `handle` is non-blank after trimming. This is today's `role_avatar_seed_for_session` rule.
- `remote` sets `runtime` to `"shell"` for `SessionKind::Shell`, and otherwise to `session.runtime` or `""`. It sets `role_handle` only when the kind is not `Agent` and the handle is non-blank after trimming. This is today's `SessionDisplay::remote` rule.
- `icon` returns `ChatIcon::for_role_avatar(handle)` when `role_handle` is set, otherwise `ChatIcon::for_runtime(&runtime)`.
- Those two constructors are the only places that normalize a handle, and `icon` is the only avatar-or-runtime decision. Delete `role_avatar_seed_for_session`, `ChatIcon::for_chat`, `ChatIcon::for_direct_session` and `ChatIcon::for_remote_session`.

Consumers:

- `SessionDisplay` replaces its `agent_runtime` and `role_handle` fields with `identity: ChatIdentity`, built by `ChatIdentity::direct` / `::remote`. Readers of `agent_runtime` move to `identity.runtime`. That is a mechanical, compiler-guided rename. `role_avatar_seed()` goes.
- `ChatChoice` (`sidebar/link.rs`) replaces `runtime` and `role_handle` with `identity: ChatIdentity`, and `icon()` returns `self.identity.icon()`. The remote branch takes the identity from the `SessionDisplay` it already builds.
- `ArchivedItem` (`settings/archived.rs`) replaces `runtime` and `role_handle` with `identity: Option<ChatIdentity>`, which is `None` for missions (rocket icon).
- The palette's `local_search_items` / `remote_search_items` use `ChatIdentity::direct(chat).icon()` / `ChatIdentity::remote(session).icon()`, and the remote group uses `identity.runtime`.
- The archived chat header (`panes/tab.rs`) uses `ChatIdentity::direct(detail).icon()`.
- `pane_identity_icon(Option<&ChatIdentity>)` returns `plus.svg` for `None`.
- `sidebar_tab_icon(pane_count, Option<&ChatIdentity>)` absorbs `sidebar_tab_icon_for_member`.

Tests that pass handles through `pane_identity_icon`, `sidebar_tab_icon` or `ChatIcon::for_chat`, including blank, whitespace and orphaned-role cases, move to `ChatIdentity` constructor tests with equivalent assertions. Tests that read the removed fields switch to `identity.*`.

### 2. Shared Info identity slot (`panes/panel.rs`)

Extract `info_identity_slot(role_handle: Option<&str>, runtime: &str) -> AnyElement`: the 28 × 28 rem-sized box holding `RoleAvatar::new(handle, 28.)` or `runtime_mark(runtime, 24.)`, with the existing `CHAT_PANEL_AVATAR {handle}` / `CHAT_PANEL_MARK {runtime}` test selectors unchanged. `render_s2_chat_info_card` calls it with `role.map(|r| r.handle.as_str())`. `render_s2_remote_chat_info_card` calls it with `session.identity.role_handle.as_deref()`. The two text columns stay as they are.

### 3. Static avatar colors (`theme.rs`, `ui/avatar.rs`)

In `theme.rs`, after `colors_for`:

```rust
pub struct AvatarColors { pub fixed: [u32; 8], pub accent: u32, pub warn: u32 }
pub const fn avatar_colors_for(variant: ThemeVariant) -> AvatarColors; // exhaustive match, no wildcard arm
pub fn avatar_colors() -> AvatarColors; // active variant
```

- Dark themes use a shared `DARK_AVATAR_FIXED` (today's eight dark hexes, `0xff8a4c` … `0xc3e88d`, in `HUES` order) with that theme's own `accent` and `warn`.
- Light themes get the values today's solver produces for that theme. Generate them once at the base commit, for example with a temporary test that prints each light theme's palette as hex. Paste them in, delete the temporary code, and list the generated table in the PR description. Rounding the solver's `Hsla` to the nearest 8-bit hex is the only allowed difference.
- In `ui/avatar.rs`, `AvatarHue::Fixed` holds a slot index (`0..8`) instead of a hex. `color()` becomes a lookup into `theme::avatar_colors()`. Delete `FIXED_HUE_PAIRS`, `LIGHT_VARIANTS`, `LightThemeAvatarPalette`, `LIGHT_AVATAR_PALETTES`, `light_variant_index`, `fixed_hue_index`, `build_light_avatar_palette` and `ensure_light_contrast_on_tiles`. Move `relative_luminance`, `contrast_ratio` and `composite_over` under `#[cfg(test)]`.
- `avatar_bg()`, `hue_for_seed`, `cells_for_seed` and the hue order are unchanged. `hue_for_seed("reviewer")` stays slot 1, which paints `0xc792ea` in Carbon.
- Tests: keep `avatar_hues_stay_legible_in_dark_and_light_themes` at ≥ 3:1 on panel and selected tiles for every light theme in `ThemeVariant::ALL`. Add an assertion that every dark theme's avatar colors equal `DARK_AVATAR_FIXED` plus its own `accent` and `warn`. Rewrite `hue_derivation_matches_the_shipped_widget` to the slot form, asserting the Carbon color as well.

### 4. One-paint identicon (#1584, `ui/avatar.rs`)

- `RoleAvatar` renders one sized element. The tile is a rounded `avatar_bg()` fill. The painted cells come from one `canvas` paint call. The 25 cell divs and 5 row divs go.
- Put the cell geometry in a pure function that returns the painted cell rectangles for a given size and scale factor, for example `painted_cell_bounds(seed, origin, size, scale_factor)`. Snap each cell edge to the device-pixel grid so adjacent painted cells share an edge with no seam or overlap. Merging horizontal runs into one quad is allowed. Cells stay square-cornered: do not round the corner cells.
- Expected geometry across sizes (Jason, 2026-12-08): one formula governs every size — snapping the tile's outer bounds to device pixels and dividing the snapped span evenly into 5 columns and 5 rows produces a centered, mirror-symmetric, seamless 5×5 grid at every size. All non-multiple-of-5 sizes (12, 24, 26, 28, and 96 px) render as that evenly filled, centered 5×5 grid (`[2, 3, 2, 3, 2]` at 12 px/1×, `[6, 5, 6, 5, 6]` at 28 px/1×, `[19, 19, 20, 19, 19]` at 96 px/1×, `[38, 39, 38, 39, 38]` at 96 px/2×); the baseline's 10-of-12-column footprint and row gaps at 12 px, clipped 4 px right column and overlapping rows at 28 px/1×, and 1–2 dp right-edge shortfalls / row seams at 28 px/2× and 96 px (including the visible 1 px horizontal seam at `y = 57` on 96 px/1×) were GPUI/Taffy per-cell rounding artifacts. Only sizes divisible by 5 (such as 15, 20, 25, 35, and 40 px) remain pixel-identical to the baseline.
- Unchanged: hue, cells, `avatar_bg()` fill, size in rems, corner radius `max(2, round(size × 0.23))`, and the 0.45 dimming that `ChatIcon::render` applies around the avatar for stopped and archived chats.
- Delete `RolePresence` and `RoleAvatar::presence` (dead code) and their re-export.
- Out of scope: virtualizing any list, rounding corner cells, crew-picture layout.

## Implementation phases

One pull request with two commits, each building and passing its tests:

1. `refactor(ui): derive chat icons from one chat identity and static avatar colors (#1623)`: Scope §§1–3, with this spec, the `docs/features/README.md` entry and the mission brief folded in.
2. `perf(ui): paint role avatar cells in one canvas (#1584)`: Scope §4.

PR labels: `frontend-only`, `risk-medium`, `needs-live-test`. Body: `Fixes #1623`, `Fixes #1584`, the generated light avatar color table, and a note explaining the change at non-multiple-of-5 sizes from the old per-cell rounding artifacts (10-of-12-column footprint and row gaps at 12 px; 1 px/1 dp row seams and 1–2 dp right-edge shortfalls at 28/96 px) to an evenly filled, centered 5×5 grid.

## Verification

### Automated

- `cargo test -p runner-app`, `make clippy`, `make fmt-check`, and `git diff --check`.
- New tests:
  - `ChatIdentity::direct` / `::remote` normalization: role chat, plain chat, orphaned role, blank or whitespace handle, blank role id, mission `Agent` kind, shell kind, and an older host with no handle.
  - `icon()` mapping.
  - Dark avatar colors exact; light ≥ 3:1.
  - Cell geometry: painted rectangles match `cells_for_seed`, edges land on device pixels at scale factors 1 and 2, adjacent painted cells share edges, and everything stays inside the tile across sizes 12, 28 and 96, plus an independent literal-coordinate fixture for `reviewer` at 12 px (1× and 2×), 40 px (1×) and 96 px (1× and 2×).
- Every existing chat-icon, sidebar, pane, palette, archived, remote-client and avatar test passes. A test whose call shape changed keeps an assertion of equal strength. The new tests are pure, with no daemon, watcher or timer, so no stress loop is needed.

### Live (macOS, development app)

Every check compares the candidate with a baseline built from the base commit `84b97140` in the same worktree and the same development data. Capture the baseline with `git switch --detach 84b97140` and `make run` before testing the candidate, then `git switch` back and confirm the branch head and a clean tree. "Same" means no visible difference at normal zoom, except for the intentional non-multiple-of-5 rounding fix described in §4 and L4.

| Check | Reason |
|---|---|
| **L1 Local identity surfaces** (Carbon and Runner Light). Use one role chat and one plain chat, both Codex on a cheap model at low effort, in a fresh `/tmp` project. Check the Projects and Active rows (selected and unselected), the pane header mark and drag ghost, a split tab's split glyph, ⌘K Search results, the Link to chat picker (dismiss it without linking), and the title Info header (role: avatar, display name, `@handle`, runtime line; plain: runtime tile). Stop the role chat and check its dimmed mark. Archive both chats, then check Settings → Archived rows and the archived role chat's read-only header. | Every one of these now derives its icon from `ChatIdentity` (§1). The local Info slot was extracted (§2). These are subsets of the #1619 run's `WS-SIDEBAR-01`, `WS-PANE-03`, `WS-PANE-05` and `WS-PANE-09` cases. |
| **L2 Remote parity** on the [same-Mac two-host relay fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos). With the L1 role and plain chats on the host, check the client's sidebar rows, pane header, remote Info card (`@handle` over the runtime line), remote Search and remote Link to chat (dismiss). | `ChatIdentity::remote` replaces three remote normalizers, and the remote Info slot was extracted. These are subsets of `REMOTE-WIN-02`, `REMOTE-WS-04` and `REMOTE-LINK-01`. |
| **L3 Light avatar colors.** Check the Roles list and a selected sidebar role-chat row in Runner Light, Solarized Light and Catppuccin Latte, then Carbon. | The static palette replaces the solver (§3). Colors must match the baseline. |
| **L4 One-paint avatars at their sizes** (Carbon and Runner Light). Check the 12 px sidebar mark, the 28 px Info card, crew pictures on the launcher's Crews step and the Crews page list (26 px), the Crews or Roles left-sidebar view (24 px), the Roles list (40 px) and a role's detail (96 px). At small sizes (12/24/26/28 px), verify the avatar looks like a scaled-down large avatar — evenly filled, centered, seamless, same pattern and colors — rather than pixel-identical to the baseline's 10-of-12-column footprint and rounding gaps. At 40 px (divisible by 5), verify no visible difference from baseline. At 96 px, verify no seam line and a full right edge, with the same pattern and colors as baseline. Also check square painted corner cells, dimmed stopped and archived marks, and redraw while scrolling the Crews and Roles lists. | The canvas replaces the per-cell divs (§4) with one seamless 5×5 grid formula across all sizes, fixing GPUI's per-cell rounding artifacts at non-multiple-of-5 sizes. |

Skipped, to be recorded as gaps: Windows and Linux (the change touches no platform code), deleted-role and older-host variants (covered by unit tests), and the mission feed and rail avatars (the same `RoleAvatar`, reached only through a running mission).

The QA record goes in `docs/tests/runs/1623-chat-identity-avatar-mac.md`.
