# Paste images and files into remote terminals

[Tracking issue #1215](https://github.com/yicheng47/runner/issues/1215) · Companion v1 (`upload`, `terminalPasteUploads`) · macOS, Windows and Linux

## Motivation

In a local window, pasting a screenshot sends the agent’s image-paste shortcut (`Ctrl+V`, or `Alt+V` for Claude Code on Windows) so the agent reads the system clipboard directly, and dropping or copying files inserts their quoted host paths ([`terminal/paste.rs`](../../../crates/runner-app/src/terminal/paste.rs)). Both depend on the clipboard, files and agent living on the same machine.

In a remote window, they do not. Every remote terminal renders through [`render_remote_terminal_content`](../../../crates/runner-app/src/surfaces/remote_client/workspace/render.rs), whose `Paste` handler reads only text and which has no external file drop target. Pasting a screenshot or copied file does nothing, and dragging a file onto a remote pane is ignored.

Solving this requires a bounded, chunked client-to-host file upload mechanism inside Companion v1’s `1 MiB` message limit (`MAX_MESSAGE_SIZE`). Designing that transfer layer once as a reusable staged-upload primitive also unblocks remote Mission Feed attachments ([#1745](https://github.com/yicheng47/runner/issues/1745)) and mobile companion uploads ([#912](https://github.com/yicheng47/runner/issues/912)) without building a second transport.

## Scope

Enable pasting screenshots, pasting copied files and dropping local files into any interactive remote terminal pane (chat pane, split pane, mission member tab or drawer shell) over every Companion route (LAN, Tailscale and Relay), and establish the shared chunked-upload contract in `runner-core` and `runner-daemon`.

- **Paste quoted host paths** in one operation, with bracketed paste when the terminal enables it, matching local drag-and-drop (#898). Leave the host clipboard untouched. This works without a graphical host session and lets the host handle WSL2 path translation (#988).
- **Accept both images and regular files** in remote terminals, matching local terminal drag-and-drop and copied-file paste:
  - **Clipboard image pixels** (`ClipboardEntry::Image`): decoded with bounded resources (`runner_core::attachments::decode`, `MAX_SIDE = 16,384`, `MAX_PIXELS = 32 MP`), encoded to PNG in a private client temp file named `Screenshot-<n>.png`, and uploaded.
  - **Copied or dropped image files** (detected by magic bytes or `.png`/`.jpg`/`.jpeg`/`.gif`/`.webp` extension): validated on the client with `attachments::decode` before uploading so corrupt or excessive-dimension images fail immediately without consuming wire bandwidth. Original bytes and format are preserved.
  - **Other regular files** (logs, source files, configs, PDFs, etc.): verified as regular files on the client (`is_file()`, not directories) within the size cap, uploaded as raw bytes, and written non-executable (`0600` on Unix) on the host.
- **Preflight the whole gesture** before sending any bytes. Accept 1–8 items, up to **10 MiB per file** and **32 MiB total** (1 MiB = 1,048,576 bytes). Count the encoded PNG for clipboard pixels and original bytes for disk files. Apply both byte limits to regular files too. [#987](987-mission-feed-images.md) links those files locally, so `AttachmentSource::inspect` alone does not check their size. Reject invalid images, directories, unreadable items and over-limit batches before the first `uploadStart`. Keep the original resolution.
- **Trigger keys stay aligned with local Runner:** native `Paste` (`⌘V` on macOS, `Ctrl+V` on Windows/Linux, and **Edit → Paste**) plus native file drag-and-drop (`ExternalPaths`). Do not intercept raw `Ctrl+V` on macOS so shells and editors like Vim keep their native keystroke.
- **Out of scope for #1215:** remote Mission Feed composer UI, `PostRequest` attachments and remote attachment viewing ([#1745](https://github.com/yicheng47/runner/issues/1745)); SSH/SFTP host transfer ([#808](https://github.com/yicheng47/runner/issues/808)); iOS/Android companion UI ([#912](https://github.com/yicheng47/runner/issues/912)); local terminal clipboard-shortcut paste behavior; and standalone CLI `runner session put` verbs.

### Clipboard precedence and terminal drop

Every interactive remote terminal applies the same native precedence established in [#987](987-mission-feed-images.md) ([`mission_workspace/attachments.rs`](../../../crates/runner-app/src/surfaces/mission_workspace/attachments.rs)):

1. **Native file list first:** `ClipboardEntry::ExternalPaths`, falling back to `session_clipboard_file_paths()` on macOS/Windows when `ExternalPaths` is empty. A copied image file that also carries a preview bitmap or filename text uploads once as that file.
2. **Image pixels second:** `ClipboardEntry::Image` when no native file list is present.
3. **Plain text last:** existing `paste_text_from_clipboard` unchanged. Never probe a pasted text string for local filesystem paths.

Interactive remote terminals add [`file_drop_target`](../../../crates/runner-app/src/ui/file_drop.rs) only when the pane is interactive (`connected && controlled && running`) and the host advertises both `"upload"` and `"terminalPasteUploads"`. Dropping files focuses the pane (matching local terminals) and enters the same preflight-and-upload flow. Dropping onto an inactive, disconnected or taken-back pane does nothing.

### Feedback and input ordering

Use the existing drop highlight and bottom-right toasts. No new screen or Pencil frame is needed.

- **Show progress** with a localized `ToastTone::Info` such as **Uploading image…** or **Uploading {count} files…** if the batch is still running at 300 ms. Dismiss it on every exit.
- **Reserve the target terminal** from the moment the client recognizes a file or image gesture through preflight and the final result. Allow one batch per computer and session across panes showing the same terminal. Reject a second upload, Enter, other keys, IME commits and text pastes immediately with one coalesced **Wait for the upload to finish** notice. In another local window viewing the same remote tab or mission (including drawer shells), explicit **Take control** (button or passive Enter) is also rejected with that wait notice from preflight through settlement, keeping the current owner without queuing the handoff and requiring a fresh click afterward. Never buffer or replay those attempts. Keep selection, copy, scrolling, output, resizing, unrelated tabs or missions, real host takeover cancellation, automatic promotion on owner departure and input to other sessions working.
- **Report the specific cause** in a localized `ToastTone::Error`, including separate item, per-file and batch limits, busy host, invalid file, host update required, lost control, timeout or disconnect. If the host may already have accepted the paste, say **Paste unconfirmed. Check the terminal before trying again.** Never retry automatically.

Apply the guard to the input path in [`RemoteTransport`](../../../crates/runner-app/src/surfaces/remote_client/transport.rs) as well as the [pane actions](../../../crates/runner-app/src/surfaces/remote_client/workspace/render.rs). A key handler alone misses committed text. Release only the matching batch’s guard on success, preflight failure, cancellation or error. A late completion from a previous attachment must leave a new batch alone.

### Reuse by #1745, #912 and #808

Keep transfer mechanics strictly separate from terminal paste semantics:

- **[#1745](https://github.com/yicheng47/runner/issues/1745)** reuses the staging store and `upload_files` driver without a terminal binding. The Feed feature owns its `postAttachments` capability, `PostRequest` upload IDs, mission attachment storage and read/download requests.
- **`#912` (iOS and Android companions)** speaks the exact same Companion v1 JSON messages (`uploadStart` / `uploadChunk` / `uploadCancel` + `terminalPasteUploads`) over its Noise channel without needing host path quoting or WSL2 translation logic.
- **`#808` (SSH hosts)** shares the desktop clipboard/drop extraction, validation and host-staged path-paste UX, substituting SSH/SFTP transfer beneath the daemon boundary.

## Local daemon protocol

Preserve the [#877](https://github.com/yicheng47/runner/issues/877) invariant: **no image or file bytes cross the local `runner-app` ↔ `runnerd` IPC socket.** Reuse [`runner_core::attachments::AttachmentSource`](../../../crates/runner-core/src/attachments.rs) (`path`, `name`, `require_image`).

- `runner-app` runs preflight off the UI thread. Share the file-list and image staging helpers in [`mission_workspace/attachments.rs`](../../../crates/runner-app/src/surfaces/mission_workspace/attachments.rs). Hold a private `tempfile::TempPath` for each clipboard PNG until the call settles, then release it on every exit. Discard preflight results if the originating attachment closed, disconnected or lost control in the meantime.
- Add `remote_terminal_paste_files(computer: String, session: String, files: Vec<AttachmentSource>) -> u32` to [`protocol/api.rs`](../../../crates/runner-core/src/protocol/api.rs) as a non-retryable request. Reject all four upload messages on the generic [`remote_request` path](../../../crates/runner-daemon/src/remote/client/mod.rs) alongside other terminal-only operations.
- Client `runnerd` requires an already attached, controlled terminal on a ready route with both capabilities. Capture that route generation before revalidating every source and the full batch on disk. Reserve all files with `uploadStart` before streaming any chunks. Use a shared `remote::client::upload::upload_files` driver for this and future [#1745](https://github.com/yicheng47/runner/issues/1745) posts. If another batch holds quota, cancel the reservations acquired by this attempt and report that the host is busy.

### Ordering and deadlines

Preserve [#1812](https://github.com/yicheng47/runner/pull/1812)’s one-way input path. The [IPC server](../../../crates/runner-daemon/src/daemon/server.rs) handles input and RPCs separately, and the [route](../../../crates/runner-daemon/src/remote/client/route.rs) receives input and commands separately. Order the paste after previously accepted input for that session at both boundaries. Use the server’s input barrier for preceding frames and ensure earlier input reaches the route’s outgoing FIFO before `terminalPasteUploads`. Never wait for file I/O or upload replies on the shared input worker or route loop.

Give the [local RPC](../../../crates/runner-core/src/protocol/socket.rs) **180 s**. Enforce a separate **150 s** absolute batch deadline in client `runnerd` from receipt, including queueing, validation, transfer and commit. Limit each Companion request to the smaller of 30 s and the remaining batch time. Successful chunks never extend the batch deadline. The IPC server can return a timeout while a blocking worker continues, so pass the deadline and connection cancellation into the driver. Check both when queueing a request and immediately before sending a queued commit.

Before dispatch, expiry or cancellation stops new work and discards unsent batch messages. Once the commit may have reached the host, a lost reply is an **unknown outcome**. Follow [#1736](https://github.com/yicheng47/runner/blob/v0.22.3/docs/features/1736-safe-route-upgrades.md) and report it without replay. A timeout alone cannot prove that the host did nothing.

## Companion v1 contract

Keep `companion::VERSION = 1`. Advertise two additive capabilities in [`welcome.features`](../../../crates/runner-daemon/src/companion/mod.rs):

- `"upload"` — enables `uploadStart`, `uploadChunk` and `uploadCancel`.
- `"terminalPasteUploads"` — enables `terminalPasteUploads`.

Register all four top-level [`ClientMessage` variants](../../../crates/runner-core/src/companion/messages.rs). Give upload operations a bounded worker separate from the eight-item `ActionRequest` queue. Serialize chunks per upload. Only `terminalPasteUploads` joins the session’s `TerminalJob` queue with `Attach`, `Detach` and `Input`.

| Message (`type`) | Input fields (camelCase) | Host result |
| --- | --- | --- |
| `uploadStart` | `id`, `name: String`, `size: u64`, optional `mediaType: String` and `terminalSession: String` | `{ "uploadId": "<ulid>", "chunkSize": 65536 }`. Check the terminal binding when supplied. Reserve one slot and the declared bytes atomically before opening a private `0600` staging file. Enforce 10 MiB per file, 8 slots and 32 MiB per channel, and 128 MiB across the host. Release the reservation if open fails. |
| `uploadChunk` | `id`, `uploadId: String`, `offset: u64`, `data: TerminalBytes` (standard padded base64) | `null`. Verifies channel ownership, strict sequential `offset == received`, decoded byte length in `1..=chunkSize`, and `received + len <= size`. Appends directly to the `.part` file on disk (never buffering a 10 MiB upload in RAM) and refreshes the upload’s 5-minute idle TTL. |
| `uploadCancel` | `id`, `uploadId: String` | `null`. Cancel a channel-owned staged upload idempotently. If a paste has claimed the ID, cancel the whole pending paste before input admission. After admission this is a no-op. |
| `terminalPasteUploads` | `id`, `session: String`, `uploads: Vec<String>` | `{ "count": <u32> }` after the session’s `TerminalJob` accepts all paths as one paste. Require 1–8 distinct, complete uploads bound to this terminal and channel, totaling at most 32 MiB. |

### Binding a paste to terminal control

For terminal delivery, send `terminalSession` on **every** `uploadStart`. The host checks that the channel is attached and owns the running terminal under [`SessionManager::terminal_control`](../../../crates/runner-daemon/src/session/manager/terminal.rs). Save the channel, session, live terminal instance and its existing `controller_revision` on each staged entry. Read the revision from host state at reservation, before any file bytes arrive. A future Feed upload omits `terminalSession` and cannot be committed to a terminal.

A controller change invalidates the batch, even if the same channel gets control back before commit. [#1803](https://github.com/yicheng47/runner/pull/1803) can reclaim a free terminal during recovery. Recheck the original binding on the host independently of the latest UI state. Cancel locally on observed control loss, final detach or terminal replacement. A resize or mirror resync that preserves the same live terminal, channel and control leaves the batch intact.

### Framing, pacing and route safety

- A **full 64 KiB chunk** encodes to 87,384 base64 characters, about 85.4 KiB with the JSON envelope. It fits in two Noise records, below the 1 MiB message limit and 512 KiB initial credit. Short final chunks are valid. Wait for all chunk acknowledgements before commit.
- Allow **at most four chunks in flight** per batch, in offset order. Across all batches on a route, admit a chunk only if it leaves at least 256 KiB free in the 1 MiB outgoing queue. Wait for capacity off the route loop so input, pings, resizes and other requests can proceed.
- **Defer voluntary route upgrades** by classifying all four messages in `delays_route_upgrade`. Count `active_uploads` on [`Session`](../../../crates/runner-daemon/src/remote/client/route.rs) from the first reservation through commit or bounded cleanup. This protects the gaps between chunks. Release the count exactly once on every exit, including deadline and cancellation. Disconnect, route disablement, pause and sleep still take effect immediately.
- **On failure**, stop reading files and send `uploadCancel` for each known ID if the original generation is still available. Never reopen a route for cleanup or extend the deadline to wait for cancellation. Channel teardown or staging expiry recovers reservations whose IDs never reached the client.
- **Require both capabilities** (`"upload"` and `"terminalPasteUploads"`) in `welcome.features`, and recheck live capabilities in `route.rs` before enqueueing (same invariant as [#1414](1414-remote-worktrees.md)). New hosts accept older clients unchanged. Against an older host, keep plain text paste working. Image or file paste shows a clear localized update toast and never falls back to pasting local client paths.

### Host terminal injection

Move `shell_quote_path` and `format_pasted_paths` out of `runner-app` into `runner-core` so local and remote path quoting share one implementation.

Handle `terminalPasteUploads` in the session’s `TerminalJob` worker. **Successful admission to the terminal input queue is the commit point.** It confirms one queued paste. Agent acceptance is a separate live check.

1. Validate the whole list before moving anything. Require channel ownership, matching terminal bindings, complete contents (`received == size`), distinct IDs and the batch limits. Reject a malformed list without changing any entry. Claim all valid IDs together so a second commit cannot use them. Check the original binding. Return `ErrorCode::NotRunning` for a stopped terminal or `ErrorCode::Failed` for lost control.
2. Outside `terminal_control`, sync and rename each `.part` file into `<app_data_dir>/remote-uploads/terminal/<session_id>/<ulid>/<safe_name>`. Track every destination created by this attempt. For `ExecutionTarget::Wsl2`, use `runner_core::wsl_paths::host_to_linux_path` and the resolved automount root. Fail on translation errors. Call `format_pasted_paths` in gesture order.
3. Under `terminal_control`, recheck the attachment, running terminal instance, owning channel and original revision. Expire a pending commit after 30 s from host receipt, including queue time. Check expiry and cancellation in the same critical section as final admission. Read the authoritative `TerminalModeFlags::BRACKETED_PASTE`, encode with `runner_terminal::mappings::encode_paste` and check queue capacity before recording input, as in [#1812](https://github.com/yicheng47/runner/pull/1812). Observe one `InputEvent::Paste` before enqueueing its bytes with `queue_terminal_input`. Append no newline.
4. On **any failure after claiming the IDs and before admission**, including a failed second rename, translation, cancellation, changed controller or full queue, remove this attempt’s remaining staging files and all destinations it created. Release its quota once. Leave unrelated uploads and earlier pastes intact. No partial path list reaches the terminal.
5. **After admission**, consume the IDs, release staging quota and clear attention as [`DaemonCore::input`](../../../crates/runner-daemon/src/companion/core.rs) does. Treat an attention update failure as a warning. Retain the files even if the reply is lost. A late cancel or duplicate commit can neither remove them nor inject another paste.

## Host storage and cleanup

Store files under `<app_data_dir>/remote-uploads/` for per-instance isolation and same-volume renames. The agent reads the path with its existing permissions. Keep sandbox permissions unchanged and document any runtime that requires an approval or cannot open the staged file.

- **Permissions:** create `remote-uploads/`, `staging/`, `terminal/` and per-session directories with `0700` on Unix and uploaded files with `0600` (never executable).
- **Filename sanitization (`safe_name`):** strip directory components (`/` and `\`), replace control characters, whitespace and shell-special characters (`$`, `` ` ``, `'`, `"`, `;`, `|`, `&`, `<`, `>`, `(`, `)`, `[`, `]`, `{`, `}`, `*`, `?`, `~`, `!`, `#`, `\`) with `_` while preserving letters/digits/`.`/`-`/`_`, strip leading dots and trailing dots/spaces, neutralize Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`9`, `LPT1`–`9`), cap length to 120 UTF-8 bytes while preserving the extension, and fall back to `"file"` (or append `.png`/`.jpg`/`.gif`/`.webp` from `mediaType` / magic bytes when an uploaded image has no extension).
- **Remove pending files and reservations** on cancel, channel close, revoke, pause or shutdown. Every 60 s expire staging entries idle for 5 minutes. Wipe staging on daemon startup. Only the worker that claimed a batch can finish or roll it back. Sweepers must skip files in that transition.
- **Committed files survive turns and resumes** until archive, permanent deletion, age expiry or eviction, whichever comes first. Archive and deletion remove the session directory immediately. At startup and hourly, remove files **24 hours or more after commit**, including those in active sessions. Reading or resuming never renews the lifetime. Enforce **256 MiB** across terminal uploads at commit and during sweeps by evicting the oldest committed `<ulid>` directories first, then prune empty directories. Exclude the incoming batch from eviction.

## Implementation phases

Build on `main` with [#1803](https://github.com/yicheng47/runner/pull/1803) and [#1812](https://github.com/yicheng47/runner/pull/1812) included. The implementation touches the daemon request surface and terminal control, so it needs `core-review`.

1. In **`runner-core`**, move the path quoting helpers, define the four wire messages and capabilities, and share constants for 8 items, 10 MiB per file, 32 MiB per batch and 64 KiB chunks. Add the path-only RPC, deadlines and compatibility fixtures.
2. In the **host daemon**, implement the staging store and bounded upload worker, control binding at reservation, one terminal job per paste, rollback and cleanup.
3. In the **client daemon**, implement disk validation and streaming in `remote/client/upload.rs`, ordering with earlier input, route and capability checks, deadline enforcement and cancellation.
4. In **`runner-app`**, share clipboard preparation, wire paste and drop, guard the target terminal and localize feedback in `i18n/en.toml` and `i18n/zh-hans.toml`. Document limits, input behavior, retention, runtime access and uncertain results in [Remote access](../../guide/guides/remote-access.md), [its zh-CN counterpart](../../guide/zh-CN/guides/remote-access.md) and [the remote control walkthrough](../../tech/remote-control.md).

## Verification

Run the affected `runner-core`, `runner-daemon` and `runner-app` unit and integration tests, workspace Clippy and formatting checks. Any new or changed test that waits on real background work (`runnerd` services, file I/O workers, timers or sockets) must follow the no-race rules in `AGENTS.md` and pass a 20-run `cargo nextest run --stress-count 20` loop.

### Automated coverage

Use explicit gates to pause transfers and a controlled clock for deadlines and cleanup.

| Case | Required result |
| --- | --- |
| Protocol | Round-trip all four messages, including `uploadStart` with and without `terminalSession`. Reject malformed known fields and upload requests through generic local IPC. Verify the full chunk fits `MAX_MESSAGE_SIZE`, older hosts remain usable and the route rechecks capabilities at enqueue. |
| Client preflight | Accept eight items, a 10 MiB file and a 32 MiB mixed batch at the boundary. Reject nine items, 10 MiB + 1 B, 32 MiB + 1 B across valid files, four 10 MiB files, directories, unreadable files and corrupt images with zero starts. Repeat against the daemon directly. |
| Staging | Reject out-of-order chunks, incomplete or duplicate IDs, wrong channels, wrong sessions and unbound uploads. Race reservations against the 8-slot, 32 MiB channel and 128 MiB host caps. On refusal, release only this attempt’s reservations. Test private permissions, traversal, shell characters, Unicode, Windows device names and missing extensions. |
| Input order | Hold earlier typed input and verify it reaches the terminal before the paste. During preflight and transfer, try Enter, text, IME commit, text paste and a second upload in the same terminal. None arrive later. Verify one paste observation, bracketed mode on and off, no implicit Enter, then normal input after success and failure. |
| Control and rollback | Pause after reservation and again after a rename. Take back, then return control to the same channel, including automatic recovery. Expect zero input and no leftover files. Repeat with a replaced terminal, failed second rename, WSL2 translation failure, full input queue and cancellation. Unchanged control across resize or resync still succeeds. |
| Deadline and uncertain result | Stall one request for 30 s, keep chunks progressing past 150 s, disconnect the local caller and expire a queued commit before dispatch in separate tests. Verify that the client sends no commit after cancellation or expiry. Hold a commit in the host queue for 30 s and assert rollback with no input. Then lose the reply after admission and send a late cancel. Verify one paste, retained files, an unconfirmed result and no retry. |
| Route and cleanup | Hold a voluntary upgrade between chunks and exercise two simultaneous uploads. Preserve headroom, sibling input, pings and resizes. Abort without replay on disconnect, pause or sleep. Check guard, quota and `active_uploads` release. Cover startup wipe, 5-minute idle expiry, active-session expiry at 24 hours, eviction at 256 MiB, archive and deletion. |
| Desktop | Prefer native files over bitmap and text, clean up temporary PNGs on every exit and keep plain text paste working. Check the older-host toast and hidden drop target, the 300 ms progress threshold, stale completion after reattachment, and multi-window explicit Take control blocking (button and passive Enter) with fresh retry after settlement while preserving unrelated groups and owner-departure promotion. |

### Live QA

Run targeted live QA on macOS using the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) with candidate builds on both instances and a fresh project under `/tmp`, adapting [remote regression cases](../../tests/regression/remote.md). Record screenshots, file hashes and cleanup evidence in `docs/tests/runs/1215-remote-image-paste-mac.md`.

| Check | Why it matters and what must pass |
| --- | --- |
| Screenshot paste (`REMOTE-TERM-01`) | Paste a screenshot in a chat and a mission member terminal. Verify one quoted path including macOS `Application Support`, no automatic submit and no clipboard write by Runner. Check the shared macOS pasteboard change count across the gesture. |
| Copied files and drop (#898) | Copy an image and a log in Finder, then drop a selection onto a chat pane and a drawer shell. Check highlight, focus, ordered paths, matching file hashes and `0600` permissions. |
| Slow upload and typing | Paste a 5–8 MiB image over Relay with text already in the prompt. Press Enter during upload and type in a sibling pane. Verify the wait notice, progress toast appearing at 300 ms and clearing on completion, no premature or delayed submission, a responsive sibling and one path after the existing text. Press Enter again after completion to submit. |
| Rejections and control (`REMOTE-TERM-03`, `REMOTE-TERM-05`) | Try an oversized file, four 10 MiB files, nine files, a folder and a corrupt PNG. During a slow transfer, take back and regain control. Separately disconnect before commit and reconnect. Check English and Simplified Chinese errors, clean staging, zero partial input and no replay. |
| Cleanup and older host (`REMOTE-MIS-04`) | Archive the session and verify its upload directory disappears. Against an isolated older host, check plain text paste, hidden drop highlight and the update toast for images. Record a missing older build as blocked. |

### Prove that agents can read the file

Use a fresh screenshot with a random code visible only in the pixels. After verifying that Runner left the clipboard untouched, replace the shared clipboard contents before asking the agent to read the staged file. Record the agent’s answer, runtime version, permission mode and any approval prompt. For a model without image input, ask the agent to hash the staged file and compare it with the source PNG. Record that as file access only. A visible path alone cannot establish that the agent read the image.

- On the Mac fixture, exercise the [first-tier agents](../../guide/reference/supported-agents.md) in their normal chat permissions, including a sandboxed chat. Cover Claude Code, Codex, Antigravity CLI and pi. Follow the [test runtime rules](../../tests/full-smoke-test.md#computer-use-test-runtimes), including DeepSeek only for pi. Record whether the runtime attaches the image automatically or reads it on request.
- On Windows, verify the host path locally using the same staging and formatting code. Check native paths and WSL2 paths with the actual distribution and automount root. Verify a matching file hash from inside WSL2 and repeat the image read in a WSL2 agent session. Record this host-side check in `docs/tests/runs/1215-remote-image-paste-win.md`. Keep remote connection tests on the Mac fixture.
- Record an unavailable runtime, backend or platform as blocked. Report a denied read or wrong answer separately from transport success. Keep existing sandbox settings throughout.
