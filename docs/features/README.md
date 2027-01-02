# Feature specs

File an issue first. When development starts, write `<issue>-<slug>.md` on the feature branch and include it in the code PR. Keep priorities and milestones on the issue. The [roadmap](../roadmap.md) summarizes the plan.

## Active

| Issue | Spec | Remaining work |
| --- | --- | --- |
| [#1482](https://github.com/yicheng47/runner/issues/1482) | [Right sidebar and remote access shortcuts](./1482-panel-and-host-shortcuts.md) | Open the file finder and command palette in the same position. Shortcuts, Pin tab and Switch computer shipped in [0.21.2](https://github.com/yicheng47/runner/pull/1589). |
| [#1548](https://github.com/yicheng47/runner/issues/1548) | [Kitty graphics streaming](./1548-kitty-streaming.md) | Finish [image persistence across reopen](./1548-kitty-streaming.md#follow-up-image-persistence) and native Kitty checks. Step 1 shipped in [0.22.0](https://github.com/yicheng47/runner/pull/1700). |
| [#1947](https://github.com/yicheng47/runner/issues/1947) | [Layout controls on the focused pane](./1947-focused-pane-actions.md) | Show layout controls only on the focused pane and keep Stop beside a stable status slot. |
| [#1949](https://github.com/yicheng47/runner/issues/1949) | [Runner ownership boundaries](./1949-architecture-boundaries.md) | Track the seven changes to remote CLI status, mission feeds, pane controls, remote routing, UI state, PTY publication and terminal modules in the linked issues. |
| [#1966](https://github.com/yicheng47/runner/issues/1966) | [Linked mission count button](./1966-linked-mission-toggle.md) | Toggle linked missions beside the chat status in Projects, Active and All Hosts. |

## Awaiting the release sweep

These issues are closed. The [archive policy](../README.md#archive-policy) determines which specs to keep at the next release.

| Issue | Spec |
| --- | --- |
| [#1216](https://github.com/yicheng47/runner/issues/1216) | [Pane delivery](./1216-pane-delivery.md) shipped in [0.22.0](https://github.com/yicheng47/runner/pull/1703). The issue [closed without stall alerts or CLI report details](https://github.com/yicheng47/runner/issues/1216#issuecomment-8241455139). |
| [#1436](https://github.com/yicheng47/runner/issues/1436) | [Filter model suggestions and show runtime logos](./1436-model-suggestions.md) |
| [#1575](https://github.com/yicheng47/runner/issues/1575) | [Show remote computer names in window titles](./1575-remote-window-title.md) |
| [#1744](https://github.com/yicheng47/runner/issues/1744) | [Distinguish incoming pairing keys before revoking access](./1744-incoming-device-identity.md) |
| [#1816](https://github.com/yicheng47/runner/issues/1816) | [Check Antigravity usage in the background on Windows](./1816-windows-agy-usage.md) |
| [#1829](https://github.com/yicheng47/runner/issues/1829) | [Keep Codex chat names across resume](./1829-codex-resume-titles.md) |
| [#1924](https://github.com/yicheng47/runner/issues/1924) | [Recognize a Runner installation in both pairing directions](./1924-persistent-device-identity.md) |
| [#1933](https://github.com/yicheng47/runner/issues/1933) | [Resume a restored chat](./1933-resume-restored-chat.md) |
| [#1942](https://github.com/yicheng47/runner/issues/1942) | [Add computer and Runner relay](./1942-remote-access-ux.md) |

## Archive

The [archive index](archive/README.md) explains which decisions were retained. For current behavior, see the [guide](../guide/README.md) and [architecture](../arch/arch.md). For shipped work, see the [release history](../roadmap.md#releases) and [original recaps with links to removed specs](https://github.com/yicheng47/runner/blob/af2aa3513854ba8683c5999d09c5a55d7695040c/docs/features/README.md?plain=1#L21-L71).

Runner began using issue numbers on 2026-09-01. Earlier specs (01–64) kept their numbers, including “Fork a chat” (60), with three exceptions (05→73, 58→393, 61→403).

- [#1108](https://github.com/yicheng47/runner/issues/1108) tracks the setting for delivering messages to working agents after #1103.
- [Test records](../tests/README.md) document gaps in [Linux beta acceptance](../arch/linux.md), [signed updates on Windows and Linux](../tests/archive/1204-update-experience.md#blocked-and-skipped), remote-host and native Windows and Linux checks for agent updates (#1165) and [Windows sidebar shortcuts](../tests/archive/1266-switch-sidebar-view.md#results). The [regression suite](../tests/regression/README.md) lists current checks.
- The [#1773 test record](../tests/runs/1773-app-store-updates-mac.md#coder-measurements-for-1773) preserves the AppStore measurements from the removed #1770 spec.
