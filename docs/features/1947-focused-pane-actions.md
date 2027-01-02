# Layout controls on the focused pane

[Issue #1947](https://github.com/yicheng47/runner/issues/1947) · Approved Pencil frame `Pane actions · Focused layout controls` (`A2seQ3`) in `runner/desktop/specs/1947-focused-pane-actions.pen`.

## Scope

In a split tab, hovering over an inactive header currently brings its dimmed controls back to full brightness. Two headers can then look active while only one pane receives keyboard input. Use the presence of the layout controls to show where focus is.

Only the focused chat, terminal or Files pane shows **Split**, **Maximize/Restore** and **Close** at the right edge, subject to their existing availability. Click and keyboard navigation move the controls with pane focus. Hover alone leaves them hidden. Hidden controls have no pointer targets, keyboard stops or tooltips. A first click in the vacant space must never invoke the newly visible control. Keep existing shortcuts, title menus, drag grips, runtime marks and Files navigation available.

In a split chat header, place a thin divider after the title group, then status and **Stop/Resume**. Keep these together and available even in inactive panes. A single click still acts on the indicated chat. Preserve the account chip and existing lifecycle states, including cases with no available action. Terminals and Files gain no chat controls.

Keep the title, status and button positions stable across focus changes. For a fixed title and pane width, reserve the same status width as the chat moves between Idle and Working, including changes in detail text. In the English design, a 70 pt status slot precedes a 4 pt gap and a 22 pt lifecycle button. Allow for localization, zoom and narrow layouts. Preserve status tooltips, compact indicators and usable controls when space runs short. Different title lengths may place Stop at different horizontal positions across panes.

Leave single-pane tabs, pane body opacity, borders, session behavior and focus routing unchanged. A maximized split retains its Restore action.

## Implementation phases

1. Separate the chat status and lifecycle control from the trailing layout actions. Apply the same visibility rule to session and peer Files headers. Maintain the geometry of the focused layout controls.
2. Cover placement, hidden targets and focus transitions in `runner-app`. Update [Chats and windows](../guide/guides/chats-and-windows.md) and its [Chinese translation](../guide/zh-CN/guides/chats-and-windows.md). Reconcile the affected split-header expectations in the [workspace regression suite](../tests/regression/workspace.md) with this design.

## Verification

Run the app tests and workspace Clippy. Cover actual header bounds across focus, status, long titles, narrow widths and zoom. Test hidden actions and visible targets separately, including the peer Files header.

Run these focused macOS checks on the reviewed build. The case IDs refer only to the relevant parts of the [workspace suite](../tests/regression/workspace.md). This design supersedes the old split-header placement in WS-PANE-05.

1. **Focus and hover (WS-PANE-02).** In a two-chat split, hover the inactive header, then alternate focus by click and ⌘[ / ⌘]. Repeat with a terminal and a peer Files pane. Verify that only the focused header has layout controls, that hover reveals no buttons or tooltips and that the title and status stay in place. This checks both header implementations.
2. **Status and Stop (WS-PANE-05).** At a fixed title and width, capture Idle → Working → Idle and compare Stop positions. Repeat with a long title in a narrow split. Check that Stop and Resume on an inactive test chat act on that chat in one click. This checks spacing and targeting after moving the button.
3. **Hidden actions and restore (WS-PANE-05, WS-PANE-07).** Click where Close would be on an inactive pane and verify it stays open. Use visible Split, Maximize/Restore and Close on owned panes, check the restored focus cue and confirm the single-pane header is unchanged. This catches accidental activation on focus and regressions in shared controls.

Record the candidate, verdicts and screenshot evidence in `docs/tests/runs/1947-focused-pane-actions-mac.md`.
