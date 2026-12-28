# Mission brief: #1745 — Remote Mission Feed attachments

## Starting point

- **Issue:** [#1745](https://github.com/yicheng47/runner/issues/1745) (follows [#987](https://github.com/yicheng47/runner/issues/987), reuses [#1215](https://github.com/yicheng47/runner/issues/1215))
- **Branch:** `feat/1745-remote-mission-feed-attachments` (base `origin/main` `67944030`)
- **Destination worktree (Mac-Studio):** `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1745-remote-mission-feed-attachments`
- **Authoritative spec:** `docs/features/1745-remote-mission-feed-attachments.md` (wins on protocol, storage, error and test details)
- **Approved design:** `runner/desktop/specs/1745-remote-mission-feed-attachments.pen` at revision `57d8841` in `YeelinksCo/yeelinks_design` (`fQE93`, `Q38cRJ`, `UdKYs`; approved **1A + 2A + 3A + 4A**)

## Problem and outcome

Remote desktop Mission Feed views currently show only a count pill (`2 attachments on the mission host`), hide the Attach button, and reject dropped or pasted files/screenshots. Implement remote Mission Feed sending, viewing and downloading by reusing `#1215`'s staged Companion v1 `upload` pipeline (`uploadStart` / `uploadChunk` / `uploadCancel` and `remote::client::upload::upload_files`) and `#987`'s Mission Feed attachment UX and `<mission_dir>/attachments/` storage.

Approved UX and scope (**1A + 2A + 3A + 4A**):

1. **Auto-load visible thumbnails (1A):** Project structured `FeedAttachment` metadata (never host paths) alongside legacy `attachmentCount`; reserve exact aspect ratio from metadata and stream host-resized thumbnails (`480 × 240`, opaque JPEG / alpha PNG) automatically as entries enter view; fetch full resolution on demand in the viewer.
2. **Host-stored remote files + Save chips (2A):** Store remote-uploaded non-image files under `<mission_dir>/attachments/<ulid>-<safe_name>` (`0600`) alongside images; composer chips show `<size> · Copied to host`; remote Feed file chips show `<size> · Save` with inline 2 px download progress + cancel `×`; remote full-size viewer replaces `Show in Finder` with `Save image…`.
3. **Inline composer upload status + Cancel (3A):** Lock the draft during upload with a 2 px `$accent` hairline progress bar, item/byte count, and `Cancel` replacing `Send` (effective before `Post` commit dispatch); failures preserve text, recipients and tray items with an inline error above the field for 1-click retry; older hosts without `postAttachments` keep `#987` D4 fallback and working plain-text posts.
4. **Host + Desktop scope (4A):** Land the shared Companion v1 contract (`postAttachments`, `PostRequest.uploads`, `FeedAttachment`, chunked `attachmentFetch`), mission host storage, client daemon upload/cache/save, and remote desktop UI here; iOS/Android companion UI stay out of scope.

## Read first

- `docs/features/1745-remote-mission-feed-attachments.md` (full contract, limits, rollback, cache and verification matrix)
- `docs/features/archive/1215-remote-image-paste.md` and `docs/features/archive/987-mission-feed-images.md`
- `crates/runner-core/src/attachments.rs`, `crates/runner-core/src/companion/messages.rs`, `crates/runner-core/src/protocol/api.rs`
- `crates/runner-daemon/src/companion/uploads.rs`, `crates/runner-daemon/src/companion/core.rs`, `crates/runner-daemon/src/companion/mod.rs`, `crates/runner-daemon/src/companion/feed.rs`
- `crates/runner-daemon/src/remote/client/upload.rs`, `crates/runner-daemon/src/remote/client/mod.rs`, `crates/runner-daemon/src/remote/client/route.rs`
- `crates/runner-app/src/surfaces/mission_workspace/{attachments.rs,attachment_view.rs,remote.rs,composer.rs,actions.rs}`

## Deliverables and boundaries

- Keep `#877` intact: zero image or file bytes cross the local `runner-app` ↔ `runnerd` IPC socket (use path-only `AttachmentSource`, client-daemon `remote-attachment-cache` disk LRU, and direct save to `dest_path` via atomic `.part` rename).
- Keep host worker isolation intact: `attachmentFetch` runs on its own bounded worker separate from `ActionRequest` and `TerminalJob`; `MissionWriteJob::Post` threads `channel: u64` into `DaemonCore::post` to enforce upload ownership and unbound-upload checks.
- Preserve non-retryable commit semantics: once `Post` with uploads is dispatched, lost replies surface an unconfirmed error without automatic retry.
- Update `en.toml` / `zh-hans.toml` and user/tech guides named in the spec (`remote-access.md`, `concepts/missions.md`, `zh-CN` counterparts, `docs/tech/remote-control.md`).
- Fold this brief into the implementation commits rather than landing it as a standalone commit; mark the PR `core-review` and `risk-high`, link `Fixes #1745`, and remove `needs-live-test` only once all macOS live QA checks pass.

## Validation and handoffs

- **Coder:** Implement all four phases, run scoped crate tests + workspace Clippy + formatting, and run 20-iteration `cargo nextest run --stress-count 20` loops on every new or changed test that waits on real background work (reporting the exact count and filters in the handoff). Do not run the dev app.
- **Reviewer:** Review the diff closely (`core-review` protocol/storage/worker boundaries, no host-path leaks, no-race tests, spec compliance) and confirm the exact live QA checklist for `qa`.
- **QA:** Take `script/qa-lock`, run the targeted macOS live checks in `docs/features/1745-remote-mission-feed-attachments.md#live-qa` on the same-Mac two-host relay fixture (including proving a host agent actually reads uploaded screenshot pixels and hashes an uploaded file via `runner msg read`), record evidence in `docs/tests/runs/1745-remote-mission-feed-attachments-mac.md`, record checks in the PR description, and release the lock.

## Authorization

Jason approved **`neon trio`** (3 agents: coder, reviewer, qa) on **Mac-Studio** on 2026-12-28 to implement `#1745`, commit, push, open a non-draft PR against `main`, run review and macOS live QA, and drive CI green on both platforms, stopping before merge.
