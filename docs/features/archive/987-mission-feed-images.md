# Mission Feed attachments

[Issue #987](https://github.com/yicheng47/runner/issues/987) · Design approved on 2026-12-16 · Implementation pending

## Motivation

Paste a screenshot, drop a log beside it, select `@impl` and send once. The recipient should be able to inspect the screenshot and read the log from the same message. A QA agent should be able to send evidence back in the same form.

Today the Feed uses a text field that reads the clipboard as text. A copied file can become a string, a screenshot can disappear, and file drops are handled for terminals. Both the composer and the daemon require message text. Supporting attachments therefore needs one message contract shared by the desktop and CLI.

## Scope

Support local mission messages from people and agents. **Save images with the mission and link ordinary files where they are.** A screenshot records what someone saw at send time. A log or source file can be large and may keep changing. The local file chip makes that distinction visible.

| Input | Draft | After send |
| --- | --- | --- |
| Screenshot or copied image pixels | Removable thumbnail | Mission-owned PNG |
| PNG, JPEG, GIF or WebP file | Removable thumbnail | Mission-owned copy of the original image |
| Other regular file | Filename, link icon and **Local file** | Reference to the original absolute path |
| Text, including a path copied as text | Normal insertion at the caret | Existing message text |

The Feed remains shared. Recipient chips, leading mentions and `--to` choose who receives an inbox notice. Anyone with access to the local mission history can see the attachments and paths. A file reference grants no new filesystem access.

Keep terminal paste and drop, chat input, mission goals, question cards, `ask_human`, inbox acknowledgement rules and read tracking unchanged. Cross-host file transfer and remote file browsing are outside this change.

### Design

Use `runner/desktop/specs/987-mission-feed-images.pen` at revision `26e7762` in the private design repo. The approved combination is **A1 + B1 + D1** for the thumbnail strip, composer tray and linked file chips. A2, A3, B2 and D2 are alternatives retained for comparison.

| Frame | Review focus |
| --- | --- |
| A1 · Thumbnail strip (`ZrNfM`), B1 · Tray above the text (`gh3bO`) | Keep the conversation compact and the draft editable. |
| C1 · Mixed attachments (`GCmze`) | A directed draft with a screenshot and a log, plus an attachment-only post in history. |
| C2 · Drop on Feed (`G1ObSy`) | Highlight the active Feed and composer together. |
| C3 · Full-size viewer (`Y2mFCc`) | Inspect one image and move through that message’s images. |
| C4 · Rejected and missing attachments (`tYD3Y`) | Keep valid draft items and show unavailable history in place. |
| D · File choices and edge states (`S1xOt`) | D1 file chip versus D2 inline path, D3 narrow light-mode composer and D4 remote view. |
| Interaction and delivery (`eOmB5`) | Posting and reading the same mixed message from the CLI. |

### Compose and send

1. With the Feed composer focused, handle native paste from the keyboard or Edit menu. Prefer a native file list over a preview bitmap or path text for the same selection, then image pixels, then normal text. A copied image file yields one item. Never probe a pasted string for an existing file.
2. A native file drag over the active Feed or its composer shows C2. Leaving or cancelling clears the overlay. A drop, a paste and **Attach files** (paperclip, multi-select) all append to the same draft in source order. Keep the existing text, caret, selection and recipients. Return focus to the field. A drop never submits or forwards input to a terminal.
3. Show the tray only while it has items. Use 64 px square image previews, file chips about 204 px wide and 8 px gaps. Wrap in a narrow field and scroll the tray after two rows so text and Send stay reachable. Truncate long names in the middle, preserving the extension. Hover or focus shows the full name and the original path for a linked file.
4. Each item has a keyboard-accessible **Remove <filename>** action. Removing it changes only the tray. Preserve the existing recipient chip, Backspace, mention picker, multiline editing and Enter behavior. When the picker owns Enter, it still selects a member.
5. Enable **Send** for nonblank text or at least one ready attachment. Recipients alone do not count. Keep existing mission, roster, control and posting guards. While preparing or posting, prevent a second submission. Send all items as one message. Clear only the successfully submitted draft in its own mission. A failure retains text, recipients and all items for correction or retry.

Allow **eight items total** and **10 MiB per encoded image**. Verify image contents and dimensions before decoding with bounded resources. Use a static first frame for animation. Keep the original resolution. Report a corrupt, unreadable or oversized image, a directory, or an item beyond the limit by name with a reason. A failed image must never silently become a file link. Other regular files, including formats without a preview, can be linked without reading their entire contents.

For a mixed desktop selection, keep valid items and report rejected ones above the field. Recheck sources at submission. If an accepted item is now unavailable, fail the entire send and let the person remove or replace it. CLI posts are all-or-nothing from the start.

### Feed and viewer

Render attachments under the Markdown body, in order, inside their own event even when several posts share an author header. An attachment-only message starts directly with its items. Reserve image bounds from metadata so loading thumbnails leaves the scroll position stable.

- Fit images within 240 × 120 px. Show up to four items. With five or more, show the first three and a **+N** tile for the rest. Activating it expands the remaining items in place. Wrap to the available width.
- Open an image over the work card, fitted initially. **100%** shows native pixels with panning. Offer **Fit**, **Copy image**, platform file reveal and **Close**. The filmstrip and arrow keys visit images from this message only, including collapsed ones. Escape returns to the same Feed position and focus.
- Selecting a local file reveals it in the platform file manager. Never launch the file automatically. If a referenced file moves or an image disappears, retain the name and show **File missing** or **Image missing**. Keep the rest of the message usable.

### Agent workflow

```sh
runner msg post --to impl --image ./dark.png --file ./test-plan.md "Reproduced with the drawer open."
runner msg post --image ./dark.png --image ./light.png
runner msg post --mission "$mission" --to qa --file "./logs/window state.log"
runner msg read
```

Add repeatable `--image <path>` and `--file <path>` flags. Preserve their order across both flags. `--image` requires a supported image. `--file` follows the desktop classification, including snapshotting supported images. Resolve relative paths against the caller’s working directory before crossing a process boundary. Keep existing sender, mission, recipient and text-size checks. Allow omitted text only when attachments are present.

Keep the short `[inbox]` notice. On a full `runner msg read`, print each attachment’s kind and absolute path on its own line before the event ID. Include image dimensions and mark missing items. The recipient can use its own file or image reader. Do not send bytes or type paths into a member’s terminal. The other-traffic digest shows counts only. Keep default, filtered and `--all` read semantics intact.

```text
[2026-12-16T12:41:07Z] @qa -> @impl: Reproduced with the drawer open.
  image: /tmp/demo/attachments/01K8Q-1.png (1440×900)
  file: /tmp/demo/qa/test-plan.md
  id: 01K8R
```

### Storage and delivery

Extend the existing `message` payload with an optional ordered `attachments` array. Retain `text`, which can be empty. A missing array means no attachments. Keep text-only events unchanged. The local `runner mission feed` text view summarizes attachments, including posts with no text. Its JSON output preserves the structured metadata.

```json
{
  "text": "Reproduced with the drawer open.",
  "attachments": [
    {"kind": "image", "name": "dark.png", "path": "attachments/01K8Q-1.png", "media_type": "image/png", "bytes": 95232, "width": 1440, "height": 900},
    {"kind": "file", "name": "test-plan.md", "path": "/tmp/demo/qa/test-plan.md"}
  ]
}
```

- The desktop stages pasted pixels in private temporary storage. Local post requests carry source paths and display names. No image bytes or base64 enter the request, NDJSON, notices or remote Feed. Clean up temporary images on removal, discard or successful submission. Keep them for a retry.
- Both the in-mission CLI writer and `runnerd` use the same validation and preparation rules. Validate the mission, sender, recipients and all sources. Finish image copies under the mission’s `attachments/` directory before appending a single event. Generate unique storage names independently of the event ID, which the log allocates under its append lock. Keep image I/O outside that lock.
- Resolve managed paths only inside that mission’s attachments directory. Never use a display name as a storage path. Treat invalid metadata as unavailable. Clean up only this attempt’s unreferenced copies after a confirmed failure. Preserve committed files if the append outcome is uncertain.
- Archive and restore retain managed images. Permanent mission deletion removes them with the mission directory. Runner never moves, rewrites or deletes a referenced file.
- Enable attachment submission only when the client and mission share the local filesystem and the posting path supports attachments. Fail an unsupported send visibly before it can degrade to a text-only post. Do not offer the picker for remote missions. A remote paste or drop of files or pixels preserves the draft and explains that attachments require a local mission. Plain text still works.
- Project attachment counts into the companion Feed alongside the text, including a readable fallback for attachment-only posts. Send no host file paths, names or content from attachment metadata. Keep the companion post API text-only.

## Implementation phases

1. **Message and storage.** Define the shared attachment metadata and preparation rules in `runner-core`. Extend local `PostMessageInput` and `runner-daemon/src/ops/mission.rs`, plus the companion Feed projection. Cover old events, atomic failure and archive lifetime.
2. **CLI.** Update argument parsing, direct `msg post`, daemon-backed `mission_post`, `msg read` and Feed summaries together. Prove that both post paths produce equivalent events and usable paths.
3. **Desktop.** In `runner-app/src/surfaces/mission_workspace/`, extend the composer state, input handling, post and Feed rendering. Scope native paste interception to this field. Reuse the existing work card and controls. Localize actions, errors and accessible names.
4. **Guide.** Update [Missions](../../guide/concepts/missions.md#feed-and-terminals), [Drive Runner from agents](../../guide/guides/drive-runner-from-agents.md) and [Remote access](../../guide/guides/remote-access.md), including their `zh-CN` counterparts. Regenerate the CLI reference with `make guide-cli`.

## Verification

Run the affected core, daemon, CLI and app tests, workspace Clippy and formatting checks. Cover file-list versus bitmap versus text precedence, source order, empty bodies, eight versus nine items, the exact image size boundary, corrupt or excessive dimensions, partial copy failure, invalid managed paths, missing files, old text events and count-only remote projection. Test paths with spaces and Unicode and verify the original file survives permanent deletion in an isolated temporary mission.

Use the [mission regression cases](../../tests/regression/missions.md) below for targeted live QA in the development app. Record event IDs, CLI output, screenshots and platform gaps in `docs/tests/runs/987-mission-feed-images-<platform>.md`.

| Check | Why it matters and what must pass |
| --- | --- |
| Native paste, picker and drop | Exercise a screenshot, a copied image file, a copied file list, mixed drag and ordinary text on macOS, Windows and Linux where available. Each item appears once. Cancelling leaves the draft intact. Dropping on a terminal still uses its existing path handling. |
| MIS-MSG-02 and MIS-MSG-05 | With a tray present, select and remove recipients, complete a mention with Enter and send a directed attachment-only post and an untargeted mixed post. Verify intended recipients and a single event per send. |
| MIS-MSG-07 | Post from a crew member and from an external local CLI. Read from another working directory, open the saved image and linked file, check filtered reads, digest, Feed JSON and a repeat read. Verify an invalid CLI batch posts nothing. |
| C1–C4, D3 and MIS-FEED-03 | In dark and light themes, resize a long Feed, expand five items, inspect at 100%, navigate and dismiss. Check scroll stability, focus, filename truncation, tray removal, named rejections and retry after a failed send. |
| MIS-FEED-01 | Reopen and archive the mission after changing or removing the source files. The original screenshot remains viewable and a missing reference is clear. |
| D4 | On the same-Mac two-host fixture, view a host post with attachments only. Verify the count, no host paths and no local-file fallback on paste or drop. Send ordinary remote text afterward. |
