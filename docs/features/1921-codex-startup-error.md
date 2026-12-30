# Explain Codex workspace connection failures in direct chats

[Issue #1921](https://github.com/yicheng47/runner/issues/1921) covers a specific case of [#1573](https://github.com/yicheng47/runner/issues/1573). On 2026-12-30, Codex CLI 0.180.0 exited with code 1 during account lookup on five attempts to resume two saved chats. The usual “Chat stopped” card explained the PTY exit but hid the reason and offered no troubleshooting guidance. Both chats resumed when connectivity returned.

## Approved interaction

Use `runner/desktop/specs/1921-codex-startup-error.pen` in the private design repo, page **Manual resume · Codex**. Jason approved the manual flow on 2026-12-30. Frame `FGBYU` documents the current behavior. The separate automatic retry page contains earlier alternatives only.

1. In a Codex direct chat, recognize an early nonzero startup exit with this diagnostic on fresh launch or resume. The failure can follow TUI output and include a repeated account lookup prefix.

   ```text
   Error: account/read failed: account/read failed: workspace routing discovery failed (code -32603)
   ```

2. Initially show `xF21A` over the dimmed terminal. Keep the existing pane header, error status, centered stopped card and primary **Resume** action with its configured shortcut. Use the amber cloud-off glyph, title **Codex couldn’t connect**, and body “Codex failed to reach its workspace service. Check your internet connection or VPN, then try again.” The user decides when to resume. No timer, countdown, automatic retry, agent update or settings action.
3. **Show error details** opens `Py5Ge` in place. Show the original diagnostic including code in a wrapped monospace block. **Hide error details** collapses it. Toggling the disclosure must leave the process stopped and preserve selection of the chat. Keep Resume usable in smaller panes. The screenshot illustrates one message. Display the actual bounded diagnostic as plain text, excluding unrelated PTY content and terminal control sequences.
4. Resume follows the existing flow, keeping a saved conversation key where one exists. Clear stale error details on a new attempt. A repeated failure starts collapsed. A successful attempt returns to the normal terminal. Preserve the existing behavior for chats without a saved key.

## Boundaries

Match the specific Codex workspace routing discovery failure in the existing early-exit window. A generic JSON-RPC code, account lookup error, network warning or user text alone is insufficient. Avoid asserting that DNS or a VPN caused a particular incident. Preserve normal stops, in-turn errors, other agents, mission slots, unknown failures, configuration errors and version gates. Leave the general startup fallback in #1573 open.

Use the existing bounded startup output and lifecycle model. Check the early-exit path in `runner-daemon/src/session/manager/output.rs`, the Codex adapter, and `runner-app/src/surfaces/agent_recovery.rs` under `crates/`. Classified errors currently feed launch-flag remedies and runtime version checks. A connection failure should neither suggest those remedies nor disappear on a version refresh. Keep runtime classification independent of localized display copy. Reuse the existing stopped chat card in `ui/session_overlay.rs`.

Localize the UI in English and Simplified Chinese. Update the stopped-conversation section in `docs/guide/guides/troubleshooting.md` and `docs/guide/zh-CN/guides/troubleshooting.md`.

## Verification

- Cover the observed error with realistic startup noise, the initial and expanded presentation, and clearing the error on resume. Include negative cases for unrelated errors with the same code, existing config recovery, intentional stop and later output. These checks protect the classifier and existing recovery behavior.
- In the macOS development app, use an isolated scratch Codex executable that prints the example and exits 1 before a turn. Exercise fresh launch and resume of an owned chat. Check the default card, both disclosure directions, exact bounded diagnostic, narrow layout, manual-only behavior, and fresh collapsed state on repeat. Verify the action and shortcut recover after restoring the working executable.
- Use the Codex stop/resume check from `RT-LIFE-07` to confirm retained history and identity after recovery, and the config-error fixture from `SET-UPDATE-11` to confirm unrelated recovery still works. Check a normal stop retains its existing card. Use the executable override setup and restoration from `SET-AGENT-02`. Leave system networking, VPN and global Codex settings alone.
