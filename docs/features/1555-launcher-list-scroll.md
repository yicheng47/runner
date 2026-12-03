# 1555 — Launcher lists past four rows

Tracking issue: [#1555](https://github.com/yicheng47/runner/issues/1555); the pull request closes it with `Fixes #1555`. Design signed off by Jason on 2026-12-03 in `runner/desktop/specs/1555-launcher-list-scroll.pen` (`yeelinks_design` `6ded76e`, board `iFtfd`, **Option A · Scroll in place**). Code references are to `main` at `fe4b0104`.

## Problem

The launcher shows at most four ranked rows. `ranked_crews` and `ranked` in `crates/runner-app/src/surfaces/start_chat/launcher_model.rs` end in `found.truncate(4)`, so on the Crews step a fifth crew never appears, and on the Start step only four agents and roles appear. A search has the same cap, including the crew rows a Start-step search adds. The wheel does nothing, ↓ from the fourth row goes to the pinned rows, and nothing shows that more rows exist.

## Decisions

Signed off by Jason on 2026-12-03 (board `iFtfd`; options B, Recents + All crews, and C, Grow to fit, were rejected):

1. **No cap.** Every matching row is in the list. Ranking and order stay as they are: recency first with an empty search, match rank with a query.
2. **Six-row scroll area.** The ranked rows sit in a scroll area at most six rows tall (6 × `COMPACT_ROW`, in rems so it follows app zoom); further rows scroll inside the card. With six or fewer ranked rows the card is unchanged from today: no scrollbar, no fade, same height.
3. **Pinned rows stay put.** Rows for which `Choice::pinned()` is true stay outside the scroll area, below the existing divider: **Empty mission** on the Crews step, **Terminal** and **Mission** on the Start step. The design draws the Start step on #1492's not-yet-built card, whose action row replaces the pinned rows; this change ships on the current card, and #1492 keeps the same rule for its list.
4. **Overflow cue.** While rows are hidden below, a 24 px fade from transparent to `theme::panel()` covers the bottom edge of the scroll area; while rows are hidden above, the same fade covers the top edge; both show in the middle. The scrollbar is the app list scrollbar (`ui/scrollbar.rs`, `ScrollbarKind::App`): it shows on hover and while scrolling, like other app lists. The fades only paint: they never take hover or clicks from the rows under them.
5. **Keyboard.** ↑/↓ walk every row, ranked then pinned, wrapping as today. The scroll area follows the selection so the selected row is always fully visible. The wheel and trackpad scroll the list without changing the selection.
6. **Number badges 1–9.** With an empty search, the first nine ranked rows show badges and the digits `1`–`9` start them; rows past the ninth have no badge. During a search the badges stay hidden and digits type into the query, as today. Pinned rows keep their own shortcut badges.
7. **Split panes.** `fit_rows` keeps its order of giving way (recents down to one, then the pinned rows, then the last recent), but ranked rows that do not fit scroll instead of being dropped: the scroll area takes the height that fits, from one row up to six.
8. **Every launcher surface.** The rule covers the default page's Start step, the Crews step, the split-pane launcher and a remote host's launcher, which share these code paths.

## Scope

- `launcher_model.rs`: remove the cap from `ranked` and `ranked_crews`; extend `key_result` to `1`–`9`; give `fit_rows` the scrolling meaning of decision 7. Update their unit tests.
- `launcher.rs` (`ChatLauncher::rows`, `render`, `on_key`) and `launcher/mission.rs` (`crew_rows`, `typed_crew_rows`): render ranked rows in a bounded scroll container with a scroll handle, the app scrollbar and the edge fades; keep pinned rows and the divider outside it; scroll the selected row into view after ↑/↓; badges for the first nine ranked rows.
- Tests in `launcher/tests.rs` and `launcher/mission/tests.rs`: more than four crews and agents are rendered and reachable with ↓; ↓ from the last ranked row reaches the first pinned row and wraps; `5`–`9` start their rows and the tenth row has no badge; six or fewer rows render no scrollbar; split-pane launchers keep every ranked row.
- Guide, English and `zh-CN`: `docs/guide/getting-started/first-chat.md` and `docs/guide/reference/keyboard-shortcuts.md` (`1–4` becomes `1–9`, and the list scrolls past six rows), and the crew step in `docs/guide/getting-started/first-mission.md`.

The regression suite's `WS-CREATE-12` still says `1–4`; the next release sweep rewords it from this feature's test record.

## Non-goals

No ranking change, section headers, "All crews" sub-step or #1492 card work. No Page Up/Down, Home or End keys. No change to the command palette or other lists, to the daemon, protocol or CLI, or to `.pen` files.

## Live checks

The change is UI, so it needs live QA (`needs-live-test` until these pass) on macOS in the development app. For the setup, qa may create test crews and roles named with a `qa1555-` prefix in development data, and deletes them at cleanup.

| Check | What to do | Why |
| --- | --- | --- |
| L1 Crews step overflow | With ten or more crews and an empty search, open the Crews step. Six rows show with a bottom fade; hovering shows the scrollbar; the wheel scrolls; a top fade appears once scrolled; **Empty mission** stays pinned and visible throughout. | Decisions 2–4 |
| L2 Keyboard | On L1, ↓ from the first crew to the last keeps the selection visible, reaches **Empty mission**, then wraps; ↑ from the first crew goes to **Empty mission**. `7` starts the seventh crew; the tenth row has no badge. | Decisions 5–6 |
| L3 Crew search | A query matching more than six crews scrolls the same way, shows no badges, types digits into the query, and keeps **Empty mission** with ⇧↵. | Decisions 1, 6 |
| L4 Start step | With more than six agents and roles, the Start step scrolls with **Terminal** and **Mission** pinned and their shortcuts shown; a query matching more than six agents, roles and crews scrolls as one list. | Decisions 1, 3 |
| L5 Split pane | In a short split pane the list shows the rows that fit and scrolls the rest; in a tall split pane it stops at six rows. | Decision 7 |
| L6 Short lists | With four or fewer crews, and on a Start step with six or fewer agents and roles, the card looks as before: no scrollbar, no fade. | Decision 2 |
| L7 Runner Light | Repeat L1 in Runner Light: the fade blends into the card with no band or seam. | Decision 4 |

Record the run in `docs/tests/runs/1555-launcher-list-scroll-mac.md`.
