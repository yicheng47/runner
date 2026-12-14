# 1548 — Keep local Kitty graphics responsive during high-frequency updates

[Tracking issue #1548](https://github.com/yicheng47/runner/issues/1548) · Signed off by Jason on 2026-12-14 (temporary Keep running limitation approved for Step 1) · Investigated on [`b4d01615`](https://github.com/yicheng47/runner/commit/b4d0161538dab407f375a4e4d45ba6b338c5bd13). Core-review, `risk-high` (`runner-core` protocol, `runner-daemon` session manager, `runner-terminal`, `runner-app`).

**The desktop viewer will own Kitty graphics for each live session.** Keep the work in two steps.

1. [Move graphics into the viewer](#viewer-owned-graphics) for #1548. Forward the program's original commands to the local terminal mirror. This removes the intermediate file Runner wrote for each of the 281 full images in the automatic browser trace. Measure the effect on visible scrolling in the native app.
2. [Add image persistence](#follow-up-image-persistence) in a separate change. Restore images when the desktop app reopens a running session, while keeping graphics ownership in the viewer.

Remote graphics are outside both steps. Remote control continues to work with text-only terminal output.

## What happens when you come back

Run `kitten icat cat.png` and wait for the shell prompt. The program sent the image once and exited. Today Runner's background process keeps the image and its position alongside the terminal text. When the desktop app reconnects, it gets a [snapshot of the terminal](../tech/libghostty-vt.md#snapshots-streamed-binary-local-vs-vt-companion) and then receives new output. The shell never has to run the command again.

In the first step, the desktop app keeps images and their positions only in memory. Its copy of the terminal for a session is called a mirror. The background process keeps the session and its text, so a new mirror gets a snapshot without the old pictures.

| Action | Result after the first step |
| --- | --- |
| Switch tabs, scroll back or move a session between panes while its mirror stays alive | The image stays available. The mirror continues receiving changes in the background. |
| Quit the desktop app with **Keep running**, then reopen it | The shell, prompt and text history return. The old picture is missing. The original file on disk is untouched. |
| Reconnect after losing the mirror's state or replacing it with a fresh snapshot | The new mirror starts without images. A fresh full image can be displayed. A command to move or edit a missing image cannot reconstruct it. |

A live browser can recover when it sends another full frame. An idle page may send nothing. Even a recording of the old terminal commands would be insufficient for the reported workload. The browser gave the terminal the name of a [shared memory object](../../vendor/libghostty-vt/src/terminal/kitty/graphics_image.zig) that the terminal unlinks after reading it. Replaying that name cannot recover the pixels.

This temporarily changes the [Keep running guarantee](../guide/concepts/sessions.md#images-and-pixel-mouse). Document the limitation when the viewer change ships. Image persistence is a separate deliverable and does not block #1548.

## Why change the path

Scrolling a page should track input and stop on the correct frame. An adjacent shell should stay responsive. The [original implementation](archive/1489-kitty-graphics-protocol.md#open-questions) delivered 90/90 distinct paints at 30 Hz in a two-process headless benchmark. [Native Metal QA](../tests/runs/1489-kitty-graphics-protocol-mac.md) recorded 29.8 visible changes/s on a different fixture. Neither result measures interactive latency at 60–120 Hz.

The following measurements describe the existing daemon relay. They establish the cost of the current design and a baseline for [PR #1700](https://github.com/yicheng47/runner/pull/1700#issuecomment-7687542777).

### What the browser sent

The build from the report, `terminal-browser` **0.16.4**, ran in a private PTY on an M5 Pro with macOS 26.6.2. The arm64 archive matched the [Homebrew checksum](https://github.com/Homebrew/homebrew-cask/blob/fce544e4589a2fb5cb038fccc96b301f2dd1c867/Casks/t/terminal-browser.rb). Runner's release `TerminalModel` handled queries and transfers. The installed 0.16.3 had also selected `Full` on automatic, sending 278 full images on this fixture.

Each run used a fresh profile, `TERM=xterm-256color`, no `TERM_PROGRAM`, 100×30 cells at 16×36 device pixels, `render.fps=display` and automatic transport. A local page changed a fixed 32 CSS-pixel square every animation tick for one second, paused for a second, then scrolled 1,000 CSS pixels over one second. The trace pairs `PIXEL_KITTY_LOG` with incoming and relayed Kitty headers. Counts include startup and settling and exclude the 1×1 animation capability probe. Bytes are logical RGBA payloads derived from dimensions.

| Presenter in 0.16.4 | Browser → model | Model output for local mirrors |
| --- | --- | --- |
| Automatic, logged as `Full`, terminal `Unknown` | 281 full `a=T` transfers via `t=s` | 281 full `t=f` transfers, 1,942,272,000 bytes |
| Forced `animation` | 1 base image and 278 frame edits, 947,385,560 bytes | 279 full transfers, 1,928,448,000 bytes |
| Forced `patched` | 1,547 image transfers and 5,675 placements | 266,214,376 pixel bytes across 1,547 files, plus the placements |

In animation mode, 120 edits of 64×64 pixels expanded from **1.97 MB to 829.44 MB**. Each became a 1600×1080 canvas, a 422× expansion. The 1582×1018 scrolling updates covered 93.2% of the canvas. Preserving the rectangles would have saved 50.9% across the animation run, 6.8% per scrolling update and zero bytes on automatic.

### Where automatic scrolling spends time

A temporary probe connected the release model to a real [`TerminalMirror`](../../crates/runner-terminal/src/terminal.rs) via an in-process frame sink. A graphics observer fetched the visible pixels and performed the [in-place Accelerate conversion](../../crates/runner-app/src/surfaces/files/image.rs). After publication, a separate worker allocated a shared BGRA8 texture and called `replaceRegion` for each generation, matching the large-image operations in `gpui_platform_apple` 0.3.0. The tables report nearest-rank percentiles of elapsed time through the offscreen upload. The probe omits Runner's input routing, daemon socket, GPUI scheduling, atlas bookkeeping, GPU completion and display presentation.

**Wheel response.** Three fresh automatic runs used a static scrolling page with a grayscale ramp repeating every 8 CSS pixels. Each run injected 24 SGR pixel wheel events at (800,600), 317 ms apart, reversing every six events. The first image header read from the PTY after each input corresponded to a changed frame in all 72 cases. The probe checked for a change of at least four intensity levels at any of three device-pixel positions on the ramp, (90,550), (90,750) and (90,900). The mirror replayed all 899 replacements without a resync, using the original relay headers.

| Interval for the 72 first responses | Median | p95 |
| --- | ---: | ---: |
| PTY wheel write to receipt of the first changed image command | 17.01 ms | 21.51 ms |
| Model scan start through relay return | 2.71 ms | 3.06 ms |
| Model scan start through mirror commit, including the relay | 3.94 ms | 4.39 ms |
| Model scan start through offscreen Metal upload return, including the above processing | 5.31 ms | 5.92 ms |

The last three rows share a start time. The first row includes browser input handling, production and PTY delivery, which a faster relay cannot directly shorten. These isolated wheel events leave time to drain between inputs. Sustained lag, queueing and time to visible movement still need a native trace.

**Exact file length.** Four more automatic runs on the original page produced 573 replacements. Every one included `CSI ? 2026 h`, cursor home, the image and `CSI ? 2026 l` in the same relayed output. The median interval between updates was about 16.7 ms here, versus 8 ms in the 281-image capture. Compare within runs. For each group of four, the probe used the original header, added `S=6912000` twice, then used the original again. It reversed this order on alternate runs. After 16 warmups per run, the next 124 frames gave 248 samples per variant.

| Stage, median / p95 | Original header | With `S=` |
| --- | ---: | ---: |
| Frame enqueue to mirror preparation callback, including file replay | 0.489 / 0.684 ms | 0.494 / 0.693 ms |
| Pixel fetch and copy | 0.112 / 0.140 ms | 0.110 / 0.146 ms |
| RGBA → BGRA | 0.114 / 0.144 ms | 0.113 / 0.151 ms |
| Offscreen texture allocation and upload | 0.748 / 1.053 ms | 0.747 / 1.051 ms |

[`S=` selects an exact read](../../vendor/libghostty-vt/src/terminal/kitty/graphics_image.zig) and makes truncation detectable. This trace showed no consistent speedup. Forwarding original commands removes the Runner file and its generated header entirely.

### Synthetic relay costs

A separate release probe (Rust 1.100.1, Zig 0.17.1) timed `scan_output_for_graphics` through the return of `feed_graphics_items` with a fresh model, a prewritten raw `t=f` source per size and a new relay file per operation. Each row used four warmups and 32 samples with the same image ID and RGBA data. Edits overwrote frame 1. File lengths were checked outside the timed interval. The canvas matches the existing 1648×1200 benchmark.

| Operation | Input bytes | Relay file bytes | Median | p95 |
| --- | ---: | ---: | ---: | ---: |
| Replace with `a=T` | 7,910,400 | 7,910,400 | 5.16 ms | 6.30 ms |
| Edit 64×64 at (16,24) | 16,384 | 7,910,400 | 2.33 ms | 4.08 ms |
| Edit 1648×64 | 421,888 | 7,910,400 | 1.90 ms | 2.94 ms |
| Edit the full frame | 7,910,400 | 7,910,400 | 1.78 ms | 2.10 ms |

Two controls narrow the diagnosis.

- One burst of 48 identical `a=p,i=1,p=1,C=1` placements took a median 0.097 ms with one stored 1×1 image, 0.562 ms with 128 and 1.971 ms with 512 (50 samples each). The p95 at 512 images was 2.085 ms.
- With a resident 1600×1080 buffer, the median producer time was 0.440 ms for `RelayStore::write_handoff` and 0.379 ms for the Unix shared-memory helper (40 interleaved samples each, cleanup excluded). The 0.061 ms difference alone does not explain the reported lag.

These synthetic timings end at the model. The full replacement reads a source file, whereas the browser sent shared memory. File lengths cannot establish physical SSD writes.

## Viewer-owned graphics

Follow the division of work in [Herdr's desktop relay](https://github.com/herdrdev/herdr-core/blob/2df14d7dde7cbe1160e536e544d3c96f52bd3225/crates/herdr-core/src/relay.rs#L1-L18) and [desktop terminal](https://github.com/herdrdev/herdr-app/blob/3b155aa71d8945d8fc3c5fbeb2be9ac711ce7885/src/terminal.rs#L679-L705). Use Runner's existing terminal connection, local mirror and GPUI renderer.

| Component | Responsibility |
| --- | --- |
| Program | Send standard Kitty commands and provide the image data. Keep the browser's default presenter and environment. |
| `runnerd` | Own the running process, PTY, text terminal, snapshots and ordered delivery. Route graphics to one local desktop attachment. Keep companion and other subscribers text-only. |
| Desktop `TerminalMirror` | Execute Kitty commands, read the original media once, reply to graphics requests and own images, frames, placements and eviction. |
| Visible pane | Draw the mirror's current state with the existing texture preparation, clipping, alpha, z-order and synchronized output handling. |

### One mirror per session

[Assigning a chat](../../crates/runner-core/src/pane_layout.rs) moves it between panes. When the same chat is selected in two windows, [the secondary normally shows a placeholder](../arch/arch.md#36-surface-hierarchy--project--window--tab--pane). The desktop [`TerminalBridge`](../../crates/runner-terminal/src/terminal.rs) already shares one mirror per session. The benchmark's two independent subscribers exercise the daemon API.

Use the local desktop attachment's subscriber identity for graphics. Extend `ATTACH` with `claim_graphics: bool` and `replaces_subscriber: u64` (`0` for a fresh attach; the prior `subscriber_id` on `TerminalMirror::reattach` and `start_resync`), and return `graphics_owner: bool` in `SnapshotHeaderMeta`. Under `SessionState`'s lock, `SessionManager` grants ownership when `claim_graphics` is true and either no owner exists or `replaces_subscriber` matches the current owner — atomically transferring ownership across `reattach` / `Resync` even if the old subscription's async `DETACH` has not arrived yet, and immediately rejecting late acks from the old subscriber. A second independent attachment while an owner exists receives `graphics_owner = false`, keeps Kitty storage disabled, and stays text-only even if the owner later detaches (never promoted mid-stream). Keep the same owner across focus changes, pane moves, hidden tabs and changes to who controls input. Invalidate ownership on detach or session replacement; a fresh owner receives only new commands after its snapshot boundary.

A hidden owner continues to apply commands, consume temporary media and answer queries while `TerminalMirror` skips render-state publication, texture preparation, animation ticks and paint when `viewers == 0`. Remove the daemon's `SET_VISIBILITY` frame, hidden graphics skip and `graphics_skipped` catch-up snapshot path. With no owner (`graphics_owner == None`), keep the text session running without advertising graphics support, replying or decoding pixels, and clean up one-shot media referenced by stripped commands so a streaming producer left running after **Keep running** cannot exhaust POSIX shared memory or `/tmp`: unlink `t=s` objects on Unix after applying Ghostty's `validSharedMemoryName` rules, unlink `t=t` regular files only after canonical-path verification inside the temp directory with `tty-graphics-protocol` in the filename, and never delete `t=f` regular files.

### Forward original commands

Keep the plain output fast path in [session ingestion](../../crates/runner-daemon/src/session/manager/output.rs). Use the existing [scanner](../../crates/runner-terminal/src/kitty/scanner.rs) to separate graphics for routing. Preserve the order of text, cursor movement, Kitty commands, synchronized output boundaries and resize events. Preserve VT cancellation when stripping a command. Keep partial commands and media references out of text snapshots, companion output and logs.

Disable image storage in the [daemon model](../../crates/runner-terminal/src/terminal/model.rs). Remove the production pixel relay, file store, image inventory comparisons, command rewriting and mirror checks for missing relay files. Forward the original command bytes unchanged to the owner. A small frame edit stays small. A shared memory transfer carries the program's reference directly. Inline data still crosses the socket: pack consecutive small pieces (including 4 KiB `m=1` chunks within a burst) into frames up to `1 MiB` (`MAX_RELAY_FRAME_BYTES`), and split any single oversized inline command (`> 1 MiB`, up to `Scanner::MAX_COMMAND_BYTES = 48 MiB`) across ordered `<= 1 MiB` `TerminalFrame::Output` chunks in the same parser stream without ever resuming a half-sent command on a different owner. Raise `LOCAL_PUSH_MAILBOX_MAX_BYTES` from `4 MiB` to `64 MiB` (below `TERMINAL_QUEUE_MAX_BYTES = 128 MiB`) and raise local desktop queue frame-count headroom (`FRAME_CAPACITY` / `TERMINAL_QUEUE_CAPACITY` from `64` to at least `256` for local desktop attachments, leaving remote and companion limits unchanged) so multi-megabyte or 4 KiB-chunked inline `t=d` transfers do not spuriously trigger `Resync` and wipe mirror images.

Configure a `graphics_owner == true` local mirror's VT with the current model's 320,000,000-byte limit per screen and media policy, including inline data, regular files, temporary files and Unix shared memory where supported. Preserve the existing file restrictions. Use the same configuration after restoring a text snapshot. Non-owner mirrors (`graphics_owner == false`) and remote sessions keep `kitty_image_storage_limit = 0`, no local file access and no `WRITE_PTY` callback. Keep the existing renderer and scheduling for this change.

### Replies and cursor position

Only the current `graphics_owner` mirror may answer a Kitty request. On a `graphics_owner == true` mirror, install `GHOSTTY_TERMINAL_OPT_WRITE_PTY` strictly to capture Kitty APC responses (`\x1b_G…\x1b\\`), dropping all non-Kitty VT replies and leaving `SIZE`, `COLOR_SCHEME`, `DEVICE_ATTRIBUTES`, `BELL`, `PWD`, `CLIPBOARD`, `PROGRAM_STATUS` and `SEMANTIC_PROMPT` callbacks uninstalled on mirrors so unrelated host callbacks stay in the daemon with zero duplicate `DA1`/`DSR`/`DECRQM` replies.

Return replies and cursor-advance feedback through a dedicated client→daemon `GRAPHICS_ACK` wire frame (separate from `INPUT`, so it bypasses `controller == Controller::Desktop` checks and still works when a remote browser holds input control), carrying `(session_id, subscriber_id, fence_id, reply_bytes, cursor_advance: Option<(u32, u16)>)`. Validate `subscriber_id == graphics_owner` and the active launch generation before accepting.

Use one unified, off-lock graphics fence in `runnerd` for both reply ordering (`a=q` + `DA1`) and cursor-advancing placements (`C != 1`, e.g. `kitten icat` and `chafa`):

- **Zero overhead on streaming:** A Kitty command arms a monotonic `fence_id` only when `graphics_owner` is present and either (a) it may produce a Kitty reply (`q != 2`, i.e. `q` omitted / `0` / `1`, and not an intermediate `m=1` chunk), or (b) it is a cursor-moving placement (`a=T` completing via non-direct medium or final `m=0` chunk, or `a=p`, with `C != 1`, `U == 0` and `P == 0`, tracking per-screen `pending_load_moves_cursor` across chunked `a=T` loads and clearing on `a=d`, non-direct abandonment or rebind). Silent `q=2, C=1` streaming frames (`terminal-browser`, animations, patched placements) never arm a fence and require zero round trips.
- **Exact boundary and off-lock wait:** Send the fenced command to the owner with `(fence_id, report_cursor)` (on a dedicated `TerminalFrame::GraphicsSync` frame or explicit fence bracket on the owner stream), release `SessionState`'s mutex, and wait on the session's PTY output path for the matching `GRAPHICS_ACK`, bounded by a `200 ms` timeout and cancelled immediately on owner detach, ownership transfer, launch replacement or shutdown.
- **FIFO replies and daemon cursor sync:** Before feeding any trailing text (`Text_1`, `DA1`, `CSI 6 n`) to `TerminalModel`, enqueue any non-empty `reply_bytes` on `TerminalModel`'s ordered `effects_tx` (`HostEffect::WriteReply`) so replies strictly follow prior text replies and precede trailing device reports. When `cursor_advance = Some((rows_moved, target_col))` is reported (computed by the mirror from Ghostty's actual `index()` count and resulting 0-based column when the placement succeeded), apply synthetic `ESC D` × `rows_moved` + `CSI <target_col+1> G` to `runnerd`'s `TerminalModel` and forward those cursor-advance bytes to non-owner and companion subscribers (never back to the graphics owner), keeping daemon text, `CSI 6 n`, `input_tracker`, companion output and snapshots aligned with the viewer. Verify that `terminal-browser` still selects the measured automatic path.

## Verification for #1548

Keep the spec and implementation together on `fix/1548-kitty-streaming`. Use `Refs #1548` until the native targets below are demonstrated. The session manager and protocol changes need core review.

Update the [English](../guide/concepts/sessions.md#images-and-pixel-mouse) and [Chinese](../guide/zh-CN/concepts/sessions.md) session guides, [session architecture](../arch/arch.md#55-sessions-outlive-views-terminals-outlive-panes), [terminal architecture notes](../tech/libghostty-vt.md#viewer-owned-kitty-graphics-and-pixel-geometry) and [TERM-GFX-01](../tests/regression/terminal.md) in the implementation PR. Keep separate checks for returning to a retained mirror and reopening a session with a fresh mirror.

### Comparable measurements

Use the first implementation commit on the branch for fixtures, counters and extensions to [`kitty_transport_end_to_end_benchmark`](../../crates/runner-app/src/terminal/element.rs) on the unchanged relay. Record the base and instrumented commit IDs and retain the release binary. Apply the viewer change in subsequent commits. Keep fixtures, counters and flags comparable. Rebuild both if the base or instrumentation changes.

Alternate three baseline and candidate pairs on the same machine, power mode, display, pane geometry, producer version, page and capture settings. Separate startup, ten seconds of steady updates after warmup and drain after stop. Use a monotonic clock and a visible frame number to correlate PTY output, daemon routing, socket receipt, mirror processing, [texture preparation](../../crates/runner-app/src/terminal/graphics.rs), publication and paint. Log no media paths or payloads. Report individual runs and medians across runs, p50/p95 per stage, unique frames, preparations per paint, queue depth, resyncs, CPU, logical bytes, OS writes and peak and settled memory per process.

The [paired headless results](../tests/1548-kitty-streaming.md) record each run and the medians. Native checks below determine whether the issue-level targets are met.

### Automated and headless checks

The headless harness ends at paint submission. It cannot measure presentation or wheel-to-visible latency.

| Workload | Required result |
| --- | --- |
| 30 Hz release control with one local owner, then an additional text subscriber | 90/90 distinct exact paints on the owner, no blanks or fallback. Check the count explicitly. The second subscriber gets ordered text, no media and no reply rights. |
| Automatic 1600×1080 replacements at 60 and 120 Hz, cursor home inside DEC 2026 | One read of the producer's shared memory per transfer by the mirror. Zero daemon media reads, decoded images or Runner pixel files. Correct final frame. |
| Inline, file, temporary file and shared memory, including 4 KiB `m=1` chunked uploads and 5–48 MiB inline commands | Verify pixels, permissions, single consumption, bounded queues (no spurious `Resync` on 5–48 MiB or 4 KiB-chunked `t=d`) and detached `t=s`/`t=t` cleanup (with `t=f` untouched). Exercise invalid media, oversize commands, interrupted sequences and detach mid-transfer. No media references reach a companion. |
| Animation edits, placements, compose, delete, eviction and both screens | Match a single VT fed the original stream for pixels, frame timing, cursor, placements and replies. Include small edits, alpha, clipping, image numbers and Unicode placeholders. |
| Hidden tab, pane move, duplicate window, repeated attach, `reattach`/`Resync` ownership handoff, disconnect and launch replacement | A retained mirror applies all updates without hidden texture work. `reattach`/`start_resync` with `replaces_subscriber` atomically keeps ownership even when old `DETACH` arrives late; a second non-owner stays text-only on owner detach. A fresh mirror starts empty, ignores edits with no base according to Kitty semantics and recovers on a new full image. No stale replies or replay of consumed media. |
| Graphics probe (`q != 2`) followed by device reports, `C=0` cursor-advancing placements, silent `q=2, C=1` frames, remote-controlled `GRAPHICS_ACK`, no owner and `200 ms` timeout | Correct FIFO answer order and zero duplicate `DA1`/`DSR`/`DECRQM` replies from the mirror. `C=0` placements (`kitten icat`-style `a=T`/`a=p`, including PNG and chunked `m=1`) advance daemon, companion and snapshot cursor/scrollback identically to the viewer; `q=2, C=1` arms zero fences. `GRAPHICS_ACK` works while a remote browser holds input control. No indefinite wait, duplicate reply or false support when detached. |

Run scoped terminal, daemon and app tests, workspace Clippy and the paired release benchmark. Stress changed tests that wait on real workers per the [agent guide](../../AGENTS.md#engineering-conventions).

```sh
cargo test --release -p runner-app --lib terminal::element::tests::kitty_transport_end_to_end_benchmark -- --exact --ignored --nocapture
```

### Native QA

Run the applicable [TERM-GFX-01](../tests/regression/terminal.md) checks in the locked development app. Check placement, pixel geometry, alpha, animations, synchronized resize, hover, adjacent shell responsiveness and companion text-only behavior. Verify a one-time image survives tab switches and a pane move. Quit with **Keep running** and reopen. Confirm the same process and text history return, the old image is absent and a newly sent image displays correctly. Repeat with a paused browser, a streaming browser and a fresh full redraw. Check temporary resource growth during detach. Cover supported media, hidden return and reconnect on macOS, Windows and Linux. Record build identities, fixtures, commands, evidence and separate Passed, Failed, Blocked and Skipped results in `docs/tests/runs/1548-kitty-streaming-<platform>.md`.

On Apple Silicon, repeat the automatic 0.16.4 page with isolated wheel inputs, sustained scrolling and rapid reversals. Verify the actual presenter and medium. Compare a native Kitty-capable terminal using the same producer. Also exercise forced animation and patched modes. Timestamp input, PTY write, first changed command, mirror publication, Metal allocation and upload, submission and first visible movement. Record capture resolution, actual producer and display rates, stop-to-stable time, skipped generations and final-frame delay. Mark insufficient capture resolution inconclusive.

### Issue-level targets

Reserve `Fixes #1548` for native results against the original instrumented baseline. If scrolling still lags, use the trace to distinguish browser turnaround, transport, queued work, unpainted texture preparation and GPU or display time before adding another optimization.

| Workload | Target |
| --- | --- |
| Full replacements and near-full scrolling at a sustained 60 Hz | At least 57 distinct visible updates/s. For full replacements, improve p95 producer-to-paint time or combined CPU per distinct paint by ≥10%, with neither metric regressing by more than 5%. |
| Automatic wheel input | Improve p95 wheel-to-visible latency by ≥15%, or keep it within two display intervals if already there. Keep p95 input regressions across workloads within 5%. |
| 120 Hz producer, including a slower display | No growing queue, blank after first paint, stale reversal or normal-load resync. Show the final marker within two display intervals of the last accepted update. |

## Follow-up: Image persistence

Restore the images the local viewer had already received when the user quits with **Keep running** and reopens the same live session. Keep the saved image data and placements under viewer ownership. Choose the storage format and save timing in the follow-up. Keep per-frame file writes out of the streaming path.

Use the one-time `kitten icat` example as the acceptance test. After the command exits, quit and reopen Runner. The picture should return next to the same text in scrollback without rerunning the command, reading the original file again or waiting for a redraw.

Repeat with text output while the viewer is closed. Restore each image at its updated position only if its original rows still exist and can be identified. Discard stale placements when rows leave history or the session is replaced. Verify that a new full image can replace a restored one. Update the guides and reinstate the image restoration expectation in TERM-GFX-01 when this ships.
