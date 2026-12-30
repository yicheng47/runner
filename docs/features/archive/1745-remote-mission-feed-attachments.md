# Remote Mission Feed attachments

[Tracking issue #1745](https://github.com/yicheng47/runner/issues/1745) · Companion v1 (`upload`, `postAttachments`) · Design signed off on 2026-12-28

## Motivation

[#987](987-mission-feed-images.md) lets a local Mission Feed post carry images and files, and [#1215](1215-remote-image-paste.md) established the chunked Companion v1 `upload` pipeline for pasting files into remote terminals. Remote Mission Feed views still show only a count pill (`2 attachments on the mission host`), hide the Attach button, and reject drops or pastes with a local-only notice. Someone steering a mission from another desktop computer cannot send screenshots or logs to the crew, inspect `@qa` evidence images, or download files shared in the Feed.

This feature reuses `#1215`'s staged upload pipeline and `#987`'s mission attachment storage and Feed layout, adding mission-owned storage for uploaded non-image files, Companion v1 metadata projection without host paths, chunked host-to-client thumbnail and file fetching, and remote desktop composer, viewer, and save flows.

## Scope

Deliver the shared Companion v1 protocol (`postAttachments`), mission host storage, client daemon transfer/caching, and remote desktop Mission Feed UI in `yicheng47/runner` (approved combination **1A + 2A + 3A + 4A**).

- **Send images and files from remote desktop Mission Feed views** over every Companion route (LAN, Tailscale and Relay), using native paste (`⌘V`/`Ctrl+V`/Edit → Paste), drag-and-drop over the active Feed or composer, and the **Attach files** paperclip button. Apply `#987`/`#1215` native precedence (file list > image pixels > plain text) and preflight limits: **1–8 items**, **10 MiB per file**, **32 MiB per batch** (for both images and regular files), and `attachments::decode` bounds (`MAX_SIDE = 16,384`, `MAX_PIXELS = 32 MP`). No terminal control or live member terminal is required to post.
- **Store all remote-uploaded attachments on the mission host** under `<mission_dir>/attachments/` (`0600` non-executable): images as `<ulid>.<ext>` (matching `#987`) and non-image files as `<ulid>-<safe_name>` (since client paths have no meaning on the host). Archive and restore keep them; permanent mission deletion removes them with the mission directory. Agents on the host read them identically to local attachments via `runner msg read`.
- **Auto-load visible image thumbnails in remote Feed (1A):** Project structured attachment metadata in `FeedContent::Message` (name, kind, media type, bytes, dimensions, missing — never host paths). Reserve exact aspect ratio from metadata so scroll stays stable, automatically stream host-resized thumbnails (fit `480 × 240`, typically ~15–60 KB) as entries scroll into view, and fetch full-resolution bytes only when the user opens an image in the viewer.
- **Remote file chips and image viewer actions without host paths (2A):** In the remote composer tray, non-image file chips read `<size> · Copied to host` (instead of `Local file`). In the remote Feed, file chips read `<size> · Save`, show an inline 2 px progress hairline and `Downloading… <pct>% (<received>)` with a cancel `×` while downloading, and save atomically via the native save dialog. Missing host files render `File missing on host` / `Image missing`. In the remote full-size image viewer, replace **Show in Finder** with **Save image…** (keeping **100%**, **Fit**, **Copy image**, filmstrip navigation and **Close**).
- **Inline composer upload progress and Cancel (3A):** While uploading a remote post with attachments, lock the draft and tray in place, draw a 2 px `$accent` progress hairline along the top edge of the field, show item/byte progress (`2/3 · 4.2 / 6.1 MB`), and replace **Send** with **Cancel**. Cancelling before post commit aborts the upload and restores the editable draft. Failures (disconnect, timeout, busy host, rejection) preserve text, recipients and all tray items and show an inline error above the field for 1-click retry.
- **Older-host and older-client compatibility:** Against hosts without `"postAttachments"`, preserve `#987` D4 behavior: count-only `2 attachments on the mission host` pill, hidden Attach button, localized `"Update {host} to send or view attachments."` notice on drop/paste while preserving text, and working plain-text posts. Hosts continue emitting `attachmentCount` alongside structured `attachments` so older desktop and mobile clients remain compatible.
- **Out of scope for #1745 (4A):** iOS and Android companion UI (follow-ups in `runner-ios` and `runner-android` reusing this exact Companion v1 contract), inline remote text/Markdown preview overlays for Feed file chips (Option 2B), remote CLI `runner --node ... mission post --image/--file`, and SSH hosts (#808).

### Design

Use `runner/desktop/specs/1745-remote-mission-feed-attachments.pen` at revision `57d8841` in the private `YeelinksCo/yeelinks_design` repo. The approved combination is **1A + 2A + 3A + 4A** (signed off 2026-12-28). Options 1B, 2B, 3B and 4B are retained on the boards as rejected comparison alternatives.

| Board | ID | Focus |
| --- | --- | --- |
| `01 · Decisions 1 & 2 · Remote Thumbnails & File Chips` | `fQE93` | Auto-loaded thumbnails + loading skeleton (`1A`), composer `Copied to host` chip, remote Feed `Save` / `Downloading…` / `File missing on host` chips, and remote full-size image viewer toolbar with `Save image…` (`2A`). |
| `02 · Decision 3 · Composer Upload States, Fallback & Light Mode` | `Q38cRJ` | Inline composer upload progress hairline + `Cancel`, draft-preserving inline failure/retry (`3A`), older-host fallback (`COMPAT`), and Runner Light contrast check (`1A + 2A + 3A`). |
| `03 · Decision 4 · Scope & Approved Remote Workspace (1A + 2A + 3A)` | `UdKYs` | Host/desktop scope (`4A`) and full remote desktop Mission Feed window preview on `Mac Studio · Relay`. |

## Mission host storage and `runner-core` model

Extend `Attachment::File` in `crates/runner-core/src/attachments.rs` additively while keeping existing local `#987` events unchanged:

- Add optional `#[serde(default, skip_serializing_if = "Option::is_none")] pub bytes: Option<u64>` on `Attachment::File` (omitted for legacy/local linked files unless populated).
- Keep local `#987` linked files storing an absolute path. Store remote-uploaded non-image files under `<mission_dir>/attachments/<ulid>-<safe_name>` (relative NDJSON path `"attachments/<ulid>-<safe_name>"`) with `0600` permissions on Unix and `safe_name` sanitization shared with `#1215` (no `/`, `\`, `..`, control chars, leading dots, Windows device names, length-capped while preserving extension).
- Update `Attachment::path(&self, mission: &Path) -> Option<PathBuf>`: absolute paths retain existing `#987` resolution; relative `"attachments/<file>"` paths validate a single safe filename inside `managed_dir(mission)`, verify non-symlink regular file (and matching `bytes` when recorded), and resolve to the canonical host path. Reject any other relative path or traversal as unavailable (`None`).
- Keep `runner msg read`, `runner mission feed`, archive, restore and permanent mission deletion working through `Attachment::path(mission)` with no separate code path for remote-originated files.

## Companion v1 contract

Keep `companion::VERSION = 1`. Advertise one additive capability in `welcome.features` (`crates/runner-daemon/src/companion/mod.rs`):

- **`"postAttachments"`** — enables `PostRequest.uploads`, structured `FeedContent::Message.attachments`, and `attachmentFetch`. Sending attachments requires both `"upload"` (from `#1215`) and `"postAttachments"`. Viewing and downloading attachments requires `"postAttachments"`.

### Wire messages

| Message (`type`) | Input / extended fields (camelCase) | Host behavior and result |
| --- | --- | --- |
| `uploadStart` / `uploadChunk` / `uploadCancel` | Reused unchanged from `#1215` with `terminalSession` omitted (unbound upload). | Same channel/host quotas (8 slots, 32 MiB/channel, 128 MiB/host), `0600` `.part` files, 64 KiB chunks, 5-minute idle TTL. Unbound uploads cannot be committed to `terminalPasteUploads`. |
| `post` (`PostRequest`) | Add optional `uploads: Vec<String>` (default empty, omitted when empty). | Existing text-only behavior when `uploads` is empty. When non-empty: allow empty `text`; require 1–8 distinct, complete, **unbound** uploads owned by this `channel`, totaling ≤ 32 MiB. Classify and validate every item (`attachments::decode` for images, rejecting corrupt/oversized images without downgrading to files), copy/rename into `<mission_dir>/attachments/`, and append one NDJSON message atomically with all file I/O outside the append lock. Roll back destination files and release staging quota on any failure before commit; consume staging IDs and retain mission files once committed. Result stays `null`. |
| `attachmentFetch` (`AttachmentFetchRequest`) | `id`, `mission: String`, `eventId: String`, `index: u32`, `variant: "thumbnail" \| "original"`, `offset: u64`, optional `maxBytes: u32` | Run on a bounded attachment-fetch worker separate from the 8-item `ActionRequest` queue and terminal I/O. Validate mission/event/index from the mission event log and resolve via `Attachment::path(mission)` (never accepting a path from the client). For `"thumbnail"` (images only): decode with `attachments::decode`, resize to fit `480 × 240`, encode opaque images as JPEG (quality 82) and alpha images as PNG, cache in a bounded host LRU (e.g. 32 MiB / 128 entries keyed by mission + event + index + mtime/len), and return slice `[offset .. offset + len]` up to `min(maxBytes, 65536)`. For `"original"` (images and files): verify regular file and `size <= MAX_UPLOAD_FILE_BYTES` (10 MiB; return a clear size error for oversized local linked host files), `Seek` + read `[offset .. offset + len]` up to `min(maxBytes, 65536)` without buffering the whole file in RAM. Result: `{ totalBytes, offset, data: TerminalBytes, eof, mediaType? }`. |

### Remote Feed metadata projection (`FeedContent::Message`)

Extend `FeedContent::Message` in `crates/runner-core/src/companion/messages.rs` and `crates/runner-daemon/src/companion/feed.rs`:

- Keep `attachmentCount: usize` for older clients.
- Add `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub attachments: Vec<FeedAttachment>` where each `FeedAttachment` contains: `index: u32`, `kind: "image" | "file"`, `name: String`, `bytes: Option<u64>`, `mediaType: Option<String>`, `width: Option<u32>`, `height: Option<u32>`, `missing: bool`.
- Never include any host filesystem path in `FeedAttachment`, errors, or `attachmentFetch` replies.
- Keep `FeedEntry` size bounded by `ENTRY_BUDGET` (`64 KiB - 1024`); cap display names cleanly if needed so 8 attachments always fit comfortably.

### Host worker isolation and channel ownership

- Thread `channel: u64` into `MissionWriteJob::Post` → `DaemonCore::post(channel, request)` so `uploads` ownership is strictly checked against the sending channel.
- Claim unbound uploads atomically in `UploadStore` before moving/copying files into `<mission_dir>/attachments/`, using the same claimed-batch rollback pattern as `terminalPasteUploads` so concurrent cancels or sweeps cannot race an in-progress commit.
- Bound `attachmentFetch` concurrency per host (separate worker pool / semaphore from `ActionRequest`, `UploadJob`, and `TerminalJob`) so large file downloads or thumbnail bursts never starve terminal typing, output streaming, pings or Feed updates.

## Local daemon protocol and client caching

Preserve the `#877` invariant: **no image or file bytes cross the local `runner-app` ↔ `runnerd` IPC socket.**

### Sending remote posts with attachments

- Add non-retryable local RPC `remote_mission_post_attachments(computer: String, mission: String, to: Vec<String>, text: String, files: Vec<AttachmentSource>, op_id: String) -> ()` (180 s socket timeout, 150 s client batch deadline, 30 s per Companion request, matching `#1215`) and `remote_mission_post_cancel(op_id: String) -> bool`.
- Reject `AttachmentFetch` and upload-bearing `Post` on the generic `remote_request` IPC path (matching `#1215`'s guard on `upload*` and `terminalPasteUploads`).
- Reuse `remote::client::upload::upload_files` with `terminal_session: None` and `required_features: &["upload", "postAttachments"]`. Extend `upload_files` with an optional progress callback that emits throttled `AppEvent::RemoteMissionUploadProgress { op_id, computer, mission, completed_items, total_items, sent_bytes, total_bytes }` events (per chunk/item, coalesced).
- Track `op_id -> CancellationToken` in the client daemon while active. `remote_mission_post_cancel(op_id)` cancels only before `Post` commit dispatch; once `Post` has been dispatched on the wire, a lost reply returns an **unconfirmed outcome** (`"Post unconfirmed. Check the Feed before trying again."`) without retrying, and never auto-replays on reconnect.
- Defer voluntary route upgrades during upload and commit via `#1215`'s existing `active_uploads` counter and `delays_route_upgrade` classification (`Post` with non-empty `uploads`).

### Fetching remote thumbnails, full-size images and saving files

- Add `remote_mission_attachment_fetch(computer: String, mission: String, event_id: String, index: u32, variant: RemoteAttachmentVariant, op_id: String) -> RemoteAttachmentFile` (`{ path: PathBuf, media_type: Option<String>, bytes: u64 }`), `remote_mission_attachment_save(computer: String, mission: String, event_id: String, index: u32, dest_path: PathBuf, op_id: String) -> u64`, and `remote_mission_attachment_cancel(op_id: String) -> bool`.
- **Client disk cache for thumbnails and full-size viewer images:** Store fetched bytes under `<app_data_dir>/remote-attachment-cache/<computer_fingerprint>/<mission>/<event_id>/<index>-<variant>` (`0700` dirs, `0600` files, atomic `.part` + rename). Deduplicate concurrent in-flight fetches for the same key. Enforce a bounded disk LRU (128 MiB across the cache) with eviction of oldest files and full cleanup on computer unpair/revoke and daemon startup sweep of stale `.part` files.
- **Saving files (`Save` chip / `Save image…`):** `runner-app` opens the native save dialog first (prefilled with sanitized `name`), then calls `remote_mission_attachment_save` with `dest_path`. Client `runnerd` streams `variant: "original"` in 64 KiB chunks into a sibling `.part` temp file, emits throttled `AppEvent::RemoteAttachmentDownloadProgress { op_id, received_bytes, total_bytes }`, syncs, and atomically renames to `dest_path` (removing `.part` on cancel or error).
- Keep chunk fetches polite to interactive terminal traffic: bound concurrent thumbnail fetches (e.g. max 3 in flight per route), check route readiness/generation before each chunk, and cancel cleanly when scrolled out, viewer closed, or user clicks `×`.

## Desktop UI behavior

Extend `crates/runner-app/src/surfaces/mission_workspace/` to mirror `#987` on remote missions when the connected host advertises `"postAttachments"` (and `"upload"` for sending):

1. **Composer & drag-and-drop:** Enable the **Attach files** paperclip button, native paste (`⌘V`/`Ctrl+V`), and Feed/composer drag-and-drop overlay (`C2` from `#987`) on remote missions when the host advertises `"upload"` and `"postAttachments"`. Stage pasted clipboard PNGs into private `tempfile::TempPath`s (cleaned up on removal, discard, or confirmed success; retained for retry on error). Enforce 8 items, 10 MiB per file, and 32 MiB total batch preflight off the UI thread, showing `#987`-style named inline rejections above the field for invalid/oversized/folder items. Render non-image draft chips as `<size> · Copied to host` (`upload` icon).
2. **Inline upload progress & Cancel (3A):** While a remote attachment post is in flight, lock the draft text, recipients, tray remove buttons and Attach button (preventing duplicate submission), render the 2 px `$accent` hairline progress bar along the top edge of the field, display `<done>/<total> · <sent> / <total_size>` with a spinner, and swap **Send** for **Cancel** (disabling Cancel once the final `Post` commit is in flight). Clear the draft and temporary PNGs only after confirmed commit for that mission; keep the entire draft intact calmly on user cancellation, or with an inline error line above the field on failure or unconfirmed outcome. Preserve draft isolation across switching missions and snapshot/restore (`RemoteMissionSnapshot`).
3. **Remote Feed rendering (1A & 2A):**
   - When `FeedContent::Message.attachments` is present, render images and file chips in order using `#987`'s layout (`240 × 120` max bounds, up to 4 items or 3 + `+N` expand tile). Reserve image frame size from `width × height` before bytes arrive so scroll position stays stable.
   - Automatically fetch `variant: "thumbnail"` for visible (non-missing) image tiles through client `runnerd`, showing a calm bordered `Loading thumbnail…` tile while in flight and an inline retry tile if a transient fetch fails. Missing host images show `Image missing`.
   - Render non-image files with the `#987` file chip layout widened (`296 × 64` scaled with app zoom, capped at `max_w_full`) so `<size> · Copied to host`, `<size> · Save`, `Downloading… <pct>% (<received>)`, and `File missing on host` fit without clipping at default and zoomed scales. Clicking opens the native save dialog and starts `remote_mission_attachment_save`, showing inline `Downloading… <pct>% (<received>)`, a 2 px `$accent` bottom progress bar, and a cancel `×`. Show a brief completion toast (with **Show in Finder / Reveal** on the saved local file) on success, or an inline/toast error on failure (including host linked files > 10 MiB). Missing host files render `File missing on host`.
   - Clicking a remote image opens `#987`'s full-size image viewer, immediately showing the cached thumbnail while streaming `variant: "original"` and upgrading seamlessly to full resolution (with a subtle loading indicator until original arrives). Replace **Show in Finder** with **Save image…** (which saves the fetched original via the native save dialog); keep **100%**, **Fit**, **Copy image**, filmstrip navigation across that message's images, and **Escape** focus return.
4. **Older host fallback & localization:** When the remote host lacks `"postAttachments"`, keep `#987` D4 unchanged (count pill only, hidden Attach button, localized `"Update {host} to send or view attachments."` on paste/drop, plain-text posting intact). Localize all new strings in both `crates/runner-app/i18n/en.toml` and `crates/runner-app/i18n/zh-hans.toml`.

## Implementation phases

Touches `runner-core`, `runner-daemon` (Companion protocol, upload store, feed projection, client daemon — `core-review`), and `runner-app`:

1. **`runner-core` model and protocol:** Extend `Attachment::File` with managed `attachments/<ulid>-<safe_name>` resolution and optional `bytes`. Add `postAttachments` capability, `PostRequest.uploads`, `FeedContent::Message.attachments` (`FeedAttachment`), `AttachmentFetchRequest`/`AttachmentFetchResult`, local IPC RPCs and `AppEvent` progress variants, plus JSON round-trip compatibility fixtures.
2. **Host daemon (`runner-daemon` companion + ops):** Thread `channel` into `MissionWriteJob::Post` / `DaemonCore::post`, add unbound batch claim/move/rollback into `<mission_dir>/attachments/` in `uploads.rs` + `ops/mission`, project structured `FeedAttachment` metadata without host paths in `companion/feed.rs`, and implement the bounded `attachmentFetch` worker (thumbnail generation + bounded LRU cache + chunked original `Seek` reads + 10 MiB cap).
3. **Client daemon (`runner-daemon` remote client):** Extend `upload_files` with throttled progress reporting, wire `remote_mission_post_attachments` and `remote_mission_post_cancel` (reusing `active_uploads`, route deferral, deadlines and post-dispatch unknown-outcome guards), and implement `remote_mission_attachment_fetch`, `remote_mission_attachment_save`, `remote_mission_attachment_cancel` and the bounded `remote-attachment-cache` disk LRU.
4. **Desktop UI (`runner-app`) and guides:** Enable remote Feed paste/drop/Attach with `Copied to host` chips, inline upload progress hairline + `Cancel` + retry (3A), auto-loaded remote thumbnails + loading/retry states (1A), remote file `Save` + inline download progress/cancel + remote full-size viewer `Save image…` (2A), older-host fallback, and `en.toml` / `zh-hans.toml` strings. Update [Remote access](../../guide/guides/remote-access.md), [Missions](../../guide/concepts/missions.md#feed-and-terminals), their `zh-CN` counterparts, and [the remote control walkthrough](../../tech/remote-control.md).

## Verification

Run the affected `runner-core`, `runner-daemon` and `runner-app` unit and integration tests, workspace Clippy (`make clippy`), and formatting checks (`make fmt-check`). Any new or changed test that waits on real background work (`runnerd` services, file I/O workers, timers or sockets) must follow the no-race rules in `AGENTS.md` and pass a 20-run `cargo nextest run --stress-count 20` loop.

### Automated coverage

| Area | Required cases |
| --- | --- |
| Protocol & compat | Round-trip `PostRequest` (with and without `uploads`), `FeedContent::Message` (keeping `attachmentCount` + `attachments`), and `AttachmentFetchRequest`/`Result`. Verify no host paths ever appear in `FeedAttachment` or errors. Reject `AttachmentFetch` and upload-bearing `Post` on generic `remote_request`. Verify older host without `postAttachments` keeps plain-text posts and count-only projection. |
| Host storage & post commit | Commit mixed images + non-image files from unbound uploads into `<mission_dir>/attachments/` (`0600`, sanitized names, no traversal). Reject terminal-bound uploads, wrong channel, incomplete/duplicate IDs, 9 items, > 10 MiB file, > 32 MiB batch, and corrupt images without downgrading to files or appending an event. Roll back partial copies on failure. Verify `runner msg read` prints valid host paths for both images and remote-uploaded files, archive retains them, and permanent delete removes them. |
| Host `attachmentFetch` | Serve resized `thumbnail` (opaque JPEG + alpha PNG, LRU hit/eviction) and chunked `original` for both managed attachments and host-linked local files; enforce 10 MiB cap on oversized linked files; reject invalid mission/event/index; keep worker isolated from `ActionRequest` and `TerminalJob`. |
| Client upload, cancel & unconfirmed | Progress events fire during multi-chunk upload; `Cancel` before commit aborts upload, sends `uploadCancel`, releases `active_uploads` and restores draft; `Cancel` or disconnect after `Post` dispatch returns unconfirmed without retry; voluntary route upgrade deferred during upload/commit. |
| Client fetch, cache & save | Deduplicate concurrent thumbnail fetches, verify `0600` cache files and LRU eviction + unpair wipe, verify atomic `.part` save and `.part` cleanup on cancel/error. |
| Desktop UI | Remote paste/drop/picker precedence and `Copied to host` chips; inline upload progress bar + `Cancel` + failure draft retention/retry; auto-loaded remote thumbnails reserving dimensions and upgrading to full-size in viewer with `Save image…`; remote file `Save` progress/cancel and `File missing on host`; older-host fallback; dark and Runner Light rendering. |

### Live QA

Run targeted live QA on macOS using the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) with candidate builds on both instances and a fresh project under `/tmp`, adapting [remote regression cases](../../tests/regression/remote.md) and [mission regression cases](../../tests/regression/missions.md). Record screenshots, file hashes, agent read evidence, and cleanup in `docs/tests/runs/1745-remote-mission-feed-attachments-mac.md`.

| Check | Why it matters and what must pass |
| --- | --- |
| Remote send (paste, drop, picker) | From the remote client over Relay, paste a screenshot, drop a `.log` file (`Copied to host` chip), and attach an image via the paperclip; verify an attachment-only post and a directed mixed post (`@impl`) succeed without needing terminal control and appear identically on both host and remote Feed. |
| Inline upload progress, Cancel & retry (3A) | Upload a 5–8 MiB batch over Relay; verify the 2 px progress hairline, `2/3 · ... MB` counter, and `Cancel` mid-upload restoring the intact draft and cleaning up host staging. Separately disconnect mid-upload, verify the inline error preserves the draft, reconnect, and complete with 1-click `Send`. |
| Auto-loaded thumbnails & full-size viewer (1A, 2A) | Scroll a remote Feed containing host-posted `@qa` screenshots (including > 4 images with `+N` tile); verify stable scroll bounds, automatic thumbnail loading, clicking into full-size viewer upgrading to full res, **Copy image**, **Save image…** (hash matches host original), and zero host paths shown anywhere. |
| Remote file Save & missing states (2A) | Download both a remote-uploaded file and a host-linked local file (`runner msg post --file`) via the Feed `Save` chip; verify inline progress, cancel cleanup (no leftover `.part`), completed save hash match, and `File missing on host` after deleting a host-linked file. |
| Agent reads uploaded evidence on host | Send a fresh screenshot with a unique pixel code and a text log from the remote Feed to an agent on the host; prove via `runner msg read` that the host agent receives valid local paths and actually reads the image pixels / hashes the uploaded file. |
| Dark/Light themes, limits & older-host fallback | Verify Runner Dark and Runner Light contrast on remote composer/chips/progress; test 9 items, > 10 MiB file, > 32 MiB batch, folder, and corrupt PNG rejections; verify older-host count-only + update notice + working plain-text post when `postAttachments` is absent. |
