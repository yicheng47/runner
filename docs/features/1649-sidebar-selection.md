# Sidebar selection after pane elevation

Tracking issue: [#1649](https://github.com/yicheng47/runner/issues/1649)

Design source: `runner/desktop/specs/1649-sidebar-selection.pen` in the private `YeelinksCo/yeelinks_design` repo (commits `708a6d3`, `8636388`). Board `H08h8` compares the shipped look with three options under Glass; **Option B · Panel chip** is signed off (Jason, 2026-12-09), with the idle linked group drawn in `Panel chip · Projects` and `Panel chip · Active (idle group)` (`t35NYy`).

## Problem

#1647 elevated the panes over a darker sidebar but left the sidebar's selection on its old treatment. Under Glass a selected row was a 7% white wash with a 1 pt white border, through which the wallpaper glow showed; a selected linked group was two-toned, the selected row's band over a 2% group card; an idle expanded group was an empty outline in the opaque `line` color; and in **Projects** a pinned linked group reached 6 px left of the other pinned rows, because its gutter, which clears a project's rule, also applied under **PINNED**.

## Design and behavior

- **Selection:** `theme::chrome_selected()` is the theme's opaque `sidebar_selected` under Glass and Solid alike. Every dark theme's `sidebar_selected` becomes its `panel` (Runner `#24262D`); light themes keep theirs.
- **Rim:** `theme::chrome_selected_border()` is the resting island rim (white at 10% in dark themes, `text` at 10% in light ones). Sidebar rows and linked-group outlines draw it one device pixel wide (`island_hairline`). A row keeps its transparent 1 px layout border, and the rim is an overlay over it, so no row content or link line moves.
- **Rows:** a selected row is the chip with its rim and keeps its fill on hover; hovering any other row shows `chrome_hover` and the rim. Sidebar rows take a 6 px radius in both views.
- **Linked groups:** a group is one card. Idle, it fills with the new `theme::chrome_group()`, halfway between the sidebar and a selection (Runner about `#1C1E23`); while the chat or one of its missions is selected, the whole card takes the chip, and its rows paint no fill of their own: the bold title marks the selected row. The outline is the rim in both states. This holds for collapsed groups too.
- **Pinned groups in Projects:** a group under **PINNED** has no gutter and uses Active's geometry (head and mission shapes, chevron, line and flag positions), so it spans the pinned rows' width. Groups inside a project keep their gutter.
- The sidebar's drag ghost now keeps its shadow under Glass, since its fill is opaque.

**One Runner dark theme:** Runner Midnight, added by #1647 and never released, is removed (Jason, 2026-12-09), so Runner is the one Runner dark theme and the Dark gallery has six cards, fitting at desktop width like the Light gallery.

Other sidebar chrome that shares these tokens (the view switcher button, the Crews and Roles rows and the Settings navigation) takes the same opaque selection and rim. Menus drawn on `panel` cannot use the chip, which equals `panel` in dark themes, so they select with `surface_selected` and hover or highlight with it at 60%, as `ui/select.rs` does: the view switcher menu, the computer picker, the team Add menu, the Settings → Sidebar views card and Status menu, and the roles list menu.

**Tab shortcut pills reveal after 150 ms again:** #1437 raised the hold-`⌘` / `Ctrl` delay before the sidebar's `⌘1`–`⌘9` pills appear from `150 ms` to `500 ms`; it felt too slow, so `SHORTCUT_PILL_REVEAL_DELAY` is back to `150 ms` (Jason, 2026-12-09). #1437's modifier latch is kept, so a key press, a click or a second modifier still hides the pills until `⌘` is released, and `WS-SIDEBAR-06` holds for ~150 ms.

## Affected documentation

`docs/guide/guides/chats-and-windows.md` and `docs/guide/zh-CN/guides/chats-and-windows.md` note that a linked group is a card, highlighted whole when the chat or any of its missions is selected. `docs/guide/guides/appearance.md` and its zh-CN page list six dark themes without Runner Midnight, and `SET-THEME-01` in `docs/tests/regression/settings.md` expects six dark cards. `WS-SIDEBAR-06` in `docs/tests/regression/workspace.md` holds `⌘` for ~150 ms.

## Validation

### Automated checks

- `theme::tests::sidebar_selection_is_an_opaque_chip_over_a_halfway_group_card`: in every theme and both materials the selection is opaque `sidebar_selected`, the group card is opaque and lies between the sidebar and the selection, the rim is 10%, and each dark theme's `sidebar_selected` is its `panel`.
- `link_tests::a_group_is_one_card_that_takes_the_selection_without_moving`: an idle group fills with `chrome_group`, selecting its mission fills it with `chrome_selected`, the outline keeps the rim, and nothing moves.
- `link_tests::a_pinned_link_group_in_projects_lines_up_with_the_pinned_rows`: a pinned group's outline has the pinned rows' left and right edges, a row's rim covers its box, and the chevron, line, flag and mission row keep Active's geometry.
- `cargo test -p runner-app`, `make clippy`, `make fmt`.

### Live checks (macOS, Jason)

1. **Glass, Runner dark, Active:** a selected row is an opaque chip with a hairline rim that does not change over bright wallpaper; hovering another row shows a subtle fill and rim; hovering the selected row keeps the chip.
2. **Linked group, Active and Projects:** an expanded, unselected group shows its card and rim; selecting the chat, then its mission, turns the whole card into the chip with no two-tone band, and nothing shifts; collapsing the group keeps the card.
3. **Projects, PINNED:** with a pinned chat above a pinned linked group, both share left and right edges; the chevron, line and flag sit as before; a group inside a project keeps its gutter.
4. **Solid and Runner Light:** the same selection, card and rim read clearly in Solid and in Runner Light.
5. **Dark themes:** Settings → Appearance and the Command Palette list six dark themes, Runner first and no Runner Midnight; both galleries fit at desktop width and the Dark gallery still steps with `<` / `>` in a narrow window.
6. **Shared chrome:** the view switcher's open state, a Crews or Roles selection, the Settings navigation and a sidebar drag ghost under Glass look consistent with the sidebar rows; in the view switcher menu and the computer picker, the current item and the hover and arrow-key highlight stand out from the menu's background.
7. **Tab shortcut pills:** holding bare `⌘` reveals `⌘1`–`⌘9` after about 150 ms; `⌘C`, `⇧⌘P` and `⌘`-click do not leave the pills showing.
