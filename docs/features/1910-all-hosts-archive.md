# 1910 — Archive remote sessions from All Hosts

[Tracking issue #1910](https://github.com/yicheng47/runner/issues/1910)

## Motivation

All Hosts already offers Archive on local chats. For a remote chat, the sidebar currently makes the user switch to the host and find the same chat again. The remote row should offer the same archive action as that host’s single-host sidebar.

## Scope

- Right-click or open **⋯** on an eligible remote chat in All Hosts, including a pinned row. Reuse the existing **Archive** or **Archive all** item, icon, destructive styling and confirmation flow for that tab. The existing single-host menu and dialogs define the design.
- Use the row’s computer and tab throughout the operation, including any preview and confirmation. The focused workspace can belong to a different computer. Respect the target host’s capabilities, split membership, linked missions and worktree handling.
- Stay in All Hosts. Cancelling leaves the sessions intact. On success the archived chats disappear from the combined list and the owning host’s active list. If the target becomes unavailable, preserve existing error handling and never redirect the action to another host.
- Keep local actions, standalone mission and shell menus, and the existing remote protocol unchanged.

Update the All Hosts guidance in [Remote access](../guide/guides/remote-access.md) and [Chats and windows](../guide/guides/chats-and-windows.md), including both Chinese translations.

## Implementation

In `crates/runner-app/src/surfaces/sidebar/`, start with `open_all_hosts_row_menu` in `all_hosts.rs`. Compare the single-host tab actions in `menus.rs`, capability checks in `model.rs` and archive flow in `archive.rs`. Reuse that behavior while keeping the owner explicit. Cover cross-host routing and eligibility in `remote_client/all_hosts_tests.rs`.

## Verification

Exercise the All Hosts and chat archive portions of [REMOTE-WIN-07 and REMOTE-CHAT-04](../tests/regression/remote.md) on the same-Mac two-host relay fixture, using only QA-created chats.

1. With a local chat focused, right-click a plain remote chat and choose **Archive**. Verify it archives immediately on both desktops while the local chat stays usable and All Hosts stays selected. This checks cross-host targeting, immediate archive parity and list refresh.
2. With a local chat focused, on a QA-created remote chat tab that normally prompts (such as one with an open drawer shell), open **⋯**, choose **Archive** and cancel the confirmation; verify both chats and the drawer shell remain intact with All Hosts selected. Then open **⋯** → **Archive** again and confirm; verify the remote tab disappears on both desktops while the local chat and All Hosts selection stay intact. This checks confirmation, cancellation and execution across hosts.
3. Use **Archive all** on a chat-only remote split with two chats. Verify both chats in that split archive immediately while unrelated remote tabs and the local chat remain intact and All Hosts stays selected. This checks split tab membership and immediate archive parity.

Use focused automated tests for an inactive remote host while a different remote host is active, unavailable capabilities, confirmation/cancellation and worktree/linked-mission parity, and unchanged local routing. These cases distinguish the clicked row’s identity from the current workspace.
