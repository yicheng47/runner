# First-time tips for Split → Files

[Issue #1843](https://github.com/yicheng47/runner/issues/1843) · [Panes follow-ups #1846](https://github.com/yicheng47/runner/issues/1846) · Builds on [peer Files panes](1817-peer-files-pane.md) in [#1831](https://github.com/yicheng47/runner/pull/1831).

## Motivation

People coming from the old right sidebar can miss the Files entry in the icon-only Split menu. Give them one opportunity to learn the path without interrupting terminal input. The first example should also establish how Runner remembers a tip across windows.

## Approved design

Use `runner/desktop/specs/1843-first-time-tips.pen` in `YeelinksCo/yeelinks_design` at `5e80286`. Board `NHKYP` records the decision for A. Match the anchored tip `UPVnY`, normal menu `RIpAs` and placement board `tSHKt`, including the Simplified Chinese example `YCevj/d6QJJ4/KBMvS`. The dot and hover alternative is archived.

| Locale | Title | Menu path |
| --- | --- | --- |
| English | Open files beside your work | Split → Files |
| Simplified Chinese | 在右侧打开文件窗格 | 拆分 → 文件 |

Highlight the actual Split button and point the small callout at its center. Use the existing theme, Files icon, two lines and close control from the design. Keep header geometry, terminal rows and columns, focus and cursor unchanged. Use existing overlay positioning and zoom conventions. Split remains clickable and opens its regular menu in place of the tip. The Files action follows #1817 unchanged.

## Eligibility and lifetime

- Give this tip its own stable identifier. Remember it per local profile, independently of project, tab, window and app version. Keep the bookkeeping small and reusable. Only one window can present a tip at a time. There is no new settings page, tour or additional tip.
- Wait for the first quiet opportunity after setup or upgrade in the focused, active, locally controlled chat or terminal. Defer while typing, selecting text or interacting with a menu or dialog. Avoid a startup overlay on top of setup. Recheck the active pane and anchor when the opportunity arrives.
- Require the live Split button and an enabled Files menu item for an available folder. The existing zoom-aware right split check must allow the usual side-by-side result. A narrow pane that would fall back to a new tab stays eligible for later. Do not change the action itself. Skip launchers, existing Files panes as targets, missions, archives, remote and passive views, disabled Files or File tree, and Changes-only configurations.
- Remember the first **visible** presentation, even if it eventually times out. Scheduling, a missing target or deferral never consumes it. A successful prior opening of the peer Files pane through any entry point, including a shortcut, launcher or file link, also retires it. Account for an existing restored review. Failed requests, external editor fallback and use of the old sidebar alone do not demonstrate discovery. Use evidence available locally without reconstructing history.
- Dismiss on ×, an outside click, typing, opening Split or losing the eligible anchor. The × dismisses only the tip. Other clicks and keystrokes keep their normal destination and happen once. No focus grab or keyboard interception. Hide after eight seconds of visible time, pausing the countdown while hovered. Once shown, never repeat even in another project or after relaunch. Cancel stale callbacks when the pane or window changes.

## Implementation and documentation

Keep the work in the desktop app and follow existing profile persistence, pane and overlay patterns. Use the same eligibility and file-open paths that govern the real UI. Avoid filesystem access during paint and repeated writes on render. Update both locales, [Chats, tabs and windows](../guide/guides/chats-and-windows.md), its [Simplified Chinese translation](../guide/zh-CN/guides/chats-and-windows.md) and the relevant [workspace regression cases](../tests/regression/workspace.md).

## Scoped follow-up: viewer-only terminal file-link previews

When a successful local terminal file-link preview (`⌘`-click / `Ctrl`-click in a live local chat or shell) opens a document in a peer Files pane—including in-root links, outside-root links and standalone fallback tabs—and that pane has no open documents yet, hide the explorer column by default via the existing `tree_hidden` viewer state even when the pane is wide. Reuse the existing viewer-only layout and show/hide tree toggle without adding any preference or new UI.

Subsequent file links opened while documents are already open keep the current explorer visibility, preserving whether the user manually revealed or hid the explorer, and restoring a hidden peer Files pane with open documents keeps that choice as well. Preserve all existing path and `:line` navigation and viewer focus. Closing the last document clears `tree_hidden` and returns the usual explorer and empty viewer. Explicit `Split → Files`, tree clicks, `Changes`, mission and archive docked rails, failed probes, external fallback and first-time tip eligibility or retirement remain unchanged.

## Verification

Automate eligibility, delayed revalidation, single ownership across windows, persistence on display and prior successful use, the distinction between deferral and consumption, hover pause and dismissal with normal event delivery. Exercise both language strings and the native Split menu. Use deterministic time where possible. Also automate first terminal file-link preview opening viewer-only in a wide pane and standalone fallback, reveal/hide preservation on repeat links and hidden-pane restore, explorer recovery on closing the last document, and preserved direct `Split → Files` and link-retirement behavior.

Use isolated development profiles or restored test state for independent first appearances. Record the candidate, dispositions and screenshots in `docs/tests/runs/1843-first-time-tips-mac.md`. Select only the affected behavior from WS-PANE-01, WS-FILES-01 and WS-FILES-13 alongside these cases.

1. Inspect an eligible local chat and shell in dark and light themes, including English and Simplified Chinese. Verify wording, anchor, contrast, zoom, window resizing and absence of terminal reflow.
2. Exercise ×, outside click, typing, hover and timeout. Verify the original input reaches its target exactly once, the terminal retains focus, and Split opens the ordinary menu and Files beside the source.
3. Check suppression while typing, selecting and using menus, disabled views, a narrow pane then widening, tab or window changes and two eligible windows. Confirm a deferred opportunity survives and a visible one never repeats after restart or project change.
4. Open Files another way before the tip can appear. Confirm it stays retired on relaunch. Cover remote, passive and other excluded targets with focused automated checks, with no changes to their UI.
5. In a wide local shell, `⌘`-click a file link with `:line` and verify the first document opens in viewer-only mode at that line with the explorer hidden and the tip retired. Toggle the explorer open and closed across subsequent links to verify visibility persists, close the last tab to restore browsing, and verify direct `Split → Files` still opens with the explorer visible.
