# #1918 — Inline image previews in remote terminals

Work on `feat/1918-remote-terminal-images` in `.worktrees/feat-1918-remote-terminal-images` under the Runner checkout, created from `origin/main` at `5dd621b462f0369b0db298bcc78647bfe3f8e386`. Read `AGENTS.md` and the [#1918 spec](../../features/1918-remote-terminal-images.md) for acceptance criteria and boundaries.

A remote Codex prompt accepts the photo and shows `[Image #1]` with blank rows where the host shows the preview. Implement negotiated static terminal graphics for the host and remote desktop. Verify the real Codex output with disposable media. Reuse the existing terminal rendering and placement rules. Leave upload behavior, the iOS app and Mission Feed alone. Provide the wire contract and shared fixtures for mobile adoption.

## Read first

- [Local graphics ownership](../../tech/libghostty-vt.md#viewer-owned-kitty-graphics-and-pixel-geometry) and [#1548](../../features/1548-kitty-streaming.md). The earlier [#1489 Phase 2](../../features/archive/1489-kitty-graphics-protocol.md#phase-2) predates the current graphics owner.
- `crates/runner-terminal/src/kitty/routing.rs`, `terminal/model.rs` (`FeedGraphics`) and `terminal.rs` (mirror graphics configuration).
- `crates/runner-daemon/src/session/manager/{output,terminal}.rs` (`route_graphics_output`, `apply_graphics_ack`), `companion/` and `remote/client/terminal.rs`.
- `crates/runner-core/src/companion/messages.rs` and `crates/runner-app/src/terminal/graphics.rs`.

## Delivery and checks

Coder implements the scoped change, updates the spec with the chosen contract and limits, and updates the guides named there. Run the relevant core, daemon, terminal and app tests, workspace Clippy, formatting and guide checks. Preserve the existing legacy stripping tests. Give the reviewer the exact candidate and the validation results.

Reviewer checks both peers, ordering and reset behavior, bounded memory and bandwidth, media isolation, single replies and local performance. Flag any approach that enables unrestricted Kitty input on a remote mirror or ties PTY responsiveness to the network.

QA runs the spec's three live checks on the clean reviewed candidate under the QA lock with the same-Mac two-host fixture. Use disposable images and sessions. Report real Codex preview results separately from the shell case. Record candidate identities, redacted evidence and limitations in `docs/tests/runs/1918-remote-terminal-images-mac.md`.

Jason authorized Neon Trio (coder, reviewer and QA) to implement [#1918](https://github.com/yicheng47/runner/issues/1918), commit on this branch, push and open a non-draft PR against `main` with `Fixes #1918` after clean review and QA. Drive CI green and leave the merge to Jason.
