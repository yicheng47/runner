# #987 — Files and images in the Mission Feed

The **astra-trio** works on [#1733](https://github.com/yicheng47/runner/pull/1733) in `.worktrees/feat-987-mission-attachments`, branch `feat/987-mission-attachments`. Jason approved implementation, independent review and live QA, as well as commits, pushes to this branch, PR title, description and label updates, and CI. Jason handles the merge. Do not add agents.

## Starting point

Start from `4311dccc`, Jason's spec commit. You may keep it as its own commit or fold it into the implementation. Fold this brief into an implementation commit. The branch already tracks `origin/feat/987-mission-attachments`.

## Deliverable

Implement the [spec](../../features/987-mission-feed-images.md) in full: core metadata and preparation, daemon and in-mission CLI posting, `msg read` and Feed output, the companion count, the desktop composer, Feed tiles and viewer, and the English and `zh-CN` guides with `make guide-cli`. The design is `runner/desktop/specs/987-mission-feed-images.pen` at revision `26e7762` in `yeelinks_design`. Use the approved A1 + B1 + D1 combination. Frames C1–C4 show the flows, D3 shows the narrow light composer and D4 shows the remote view. The spec decides behavior and the frames decide layout.

Read first:

- `runner-core`: `protocol/mission.rs` (`PostMessageInput`) and `companion/messages.rs` (`FeedEntry` and `FeedContent::Message`).
- `runner-daemon`: `ops/mission.rs` and `companion/feed.rs`.
- `runner-cli`: `msg.rs`, which appends to the `EventLog` directly inside a mission.
- `runner-app`, under `surfaces/mission_workspace/`: `composer.rs`, `composer_model.rs`, `input.rs` (the composer's `Paste` handler), `view.rs`, `feed.rs`, `feed_model.rs` and `remote.rs`. Do not change the terminal drop and paste code in `terminal_pane.rs`.
- `runner-app` already depends on `image` 0.25 with the PNG, JPEG, GIF and WebP features. Shared validation in `runner-core` should use the same version, read dimensions from headers and set decoder limits.

## Decisions settled before launch

1. **Linux paste of copied files is a platform gap.** GPUI 0.3 returns `ClipboardEntry::ExternalPaths` on paste only on macOS (`gpui_platform_macos/src/pasteboard.rs`) and Windows (`gpui_platform_windows/src/clipboard.rs`). Linux gives images on Wayland and text on X11. Do not add custom Linux clipboard code. Record the gap in the guide and the QA record. Pasted pixels and file drops work on every platform.
2. **The companion Feed carries a count, not names.** `FeedContent::Message` is also decoded by runner-ios. Add an additive attachment count that defaults to zero and is left out when it is zero. Leave `text` unchanged, so it is empty for a post with only attachments. The desktop remote view renders D4's **N attachments on the mission host**. Do not change runner-ios in this PR. The operator files the iOS follow-up once the field name is final, so name the field in your handoff.
3. **Labels.** Replace `no-behavior-change` and `risk-low` with `risk-high`. Add `needs-live-test` until the required live checks pass. Change `Refs #987` to `Fixes #987` when the PR completes the issue. If the core-review workflow adds `core-review`, keep it.

Keep the scope to the spec. Cross-host file transfer, remote file browsing, iOS rendering and terminal input are out of scope.

## Checks and handoff

- **Coder.** Write the automated cases from the spec's [verification](../../features/987-mission-feed-images.md#verification) section. They cover precedence, source order, empty bodies, the eight-versus-nine item limit, the exact 10 MiB boundary, corrupt or oversized dimensions, a partial copy failure, invalid managed paths, missing files, old text events, count-only projection, and paths with spaces and Unicode. Also show that the original file survives permanent deletion, and that the CLI and daemon post paths produce equivalent events. Then run the affected crate tests, workspace Clippy and formatting. Follow the stress rule for any test that waits on real background work. Coder and reviewer do not launch the app.
- **Reviewer.** Review the full PR diff. Focus on:
  - Atomicity. Copies finish before the single append, image I/O stays outside the append lock, only this attempt's copies are cleaned up after a confirmed failure, and committed files are kept when the outcome is uncertain.
  - Managed-path containment. A display name is never used as a storage path.
  - No image bytes or base64 in requests, NDJSON, notices or the companion Feed.
  - Paste precedence. A file list wins over pixels, pixels win over text, and a pasted string is never probed for a file.
  - Per-mission drafts survive a failed send.
  - Remote gating.
  - Windows paths.

  Pass the reviewed candidate to qa, then review the final pushed head again.
- **qa.** Take the development-app lock, then run the spec's six live checks. D4 uses the same-Mac two-host relay fixture. macOS is the primary platform. Record Windows and Linux coverage, or a precise gap for each. Write the evidence to `docs/tests/runs/987-mission-feed-images-<platform>.md`. Use tiny prompts on inexpensive models in fresh `/tmp` folders, and keep screenshots free of private paths beyond the test folders.
- **Final report through Runner.** Give the reviewed commit, macOS, Windows and Linux CI, the live results per check, the companion count field name and any remaining gaps.
