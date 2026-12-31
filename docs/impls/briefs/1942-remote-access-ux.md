# #1942 — Add computer and Runner relay

Work in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1942-remote-access-ux` on `feat/1942-remote-access-ux` from `origin/main` at `0f324f946`. Read [the spec](../../features/1942-remote-access-ux.md) and match the approved one-page design at `/Users/jason/Downloads/Runner-1942-remote-access/1942-review/uzKhr.png`.

Jason wants a small frontend-only diff. In the existing Add computer dialog, add the signed-out Relay shortcut and invite link. In the existing route cards, expose Relay pause/resume and align all three headers. Reuse the current actions in `surfaces/settings/remote` and `surfaces/remote_client/pairing.rs`. Leave direct routing, pairing policy and the closed #1934 code alone. Ask before expanding scope or adding infrastructure.

Include focused UI tests, English and Chinese strings and guide edits. Reviewer checks the diff and selected cases against the spec. QA runs those checks on the reviewed candidate using the same-Mac development fixture and records screenshots and results as specified.

Jason authorized the neon trio to implement, review, live-test, commit, push and open a non-draft PR against `main` with `Fixes #1942`. Drive CI green and stop for Jason before merge.
