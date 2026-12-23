# #1215 — Paste images and files into remote terminals

## Starting point

Continue [draft PR #1804](https://github.com/yicheng47/runner/pull/1804) for [#1215](https://github.com/yicheng47/runner/issues/1215) on the existing branch `feat/1215-remote-image-paste` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1215-remote-image-paste`. The local base is `origin/main` at `19dbc84c42d5908b0cf49b12320254c62634674c`, including #1803 and #1812. The draft on GitHub started at `d00dad728dbb9a169f8582a29c2c1557d213bc9a`. Use the [revised spec in this worktree](../../features/1215-remote-image-paste.md) as the contract. It supersedes the original draft description.

## Outcome

Implement all four phases of the spec. A screenshot, copied file list or drop in a controlled remote chat, split, mission member or drawer shell should produce one ordered paste of usable host paths. Preserve plain text, local terminal behavior and the host clipboard. Use existing drop feedback and localized toasts. Keep the transfer reusable for #1745 and mobile clients. Leave their UI, Feed delivery and SSH out of scope.

- Start with `runner-core/src/companion/messages.rs`, `protocol/{api,socket}.rs` and `attachments.rs` under `crates/`. Keep local IPC path-only and Companion v1 capability-gated. Preflight the whole gesture at 8 items, 10 MiB per file and 32 MiB total.
- In `runner-daemon`, follow `companion/mod.rs`, `remote/client/{route,terminal}.rs`, `daemon/server.rs` and `session/manager/terminal.rs`. Preserve input order and route generation, bind each reservation to the live terminal and controller revision, enforce deadlines, and roll back failures before input admission. Never replay a possibly committed paste.
- In `runner-app`, share clipboard staging with `mission_workspace/attachments.rs` and guard the target terminal across `remote_client/workspace/render.rs` and `remote_client/transport.rs`. Keep sibling panes responsive. Update both Remote access guides and `docs/tech/remote-control.md` as specified.

## Validation and handoff

1. The coder implements and tests the spec’s automated matrix. Run scoped Cargo tests for the affected crates including runner-app, workspace Clippy, formatting, guide parity and diff checks. Run 20 filtered nextest stress iterations for tests that wait on real background work. Hand the reviewer a local candidate SHA.
2. The reviewer checks that candidate for input and control races, ordering across both queues, quota and cleanup isolation, mixed versions, error outcomes and coverage. Hand the same clean candidate to QA. Route fixes through review and rerun affected checks.
3. QA takes the shared QA lock and uses the same-Mac two-host relay fixture for the spec’s live checks. Verify actual agent file reads, sibling typing, early Enter, takeover and recovery, interrupted uploads, cleanup and older-host behavior. Follow the test runtime restrictions including DeepSeek only for pi. Record evidence and blocked cases in `docs/tests/runs/1215-remote-image-paste-mac.md` and Windows host-side results or gaps in `docs/tests/runs/1215-remote-image-paste-win.md`. Keep `needs-live-test` while required checks remain outstanding.

## Authorization

Jason approved the three-agent `neon trio` (coder, reviewer, QA) to implement, commit and push this branch after clean review and QA, update the existing #1804 against `main` and mark it ready for review. Use the repo’s lease-protected push for the rebased branch after verifying the remote head, replace the draft’s docs-only description and labels with implementation scope, `Fixes #1215`, `risk-high`, `core-review` and current validation evidence, drive CI green and leave #1804 open for Jason without merging.
