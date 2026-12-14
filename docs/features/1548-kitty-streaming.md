# 1548 — Keep local Kitty graphics responsive during high-frequency updates

[Tracking issue #1548](https://github.com/yicheng47/runner/issues/1548) · Draft for review · 2026-12-14 · Investigated on [`b4d01615`](https://github.com/yicheng47/runner/commit/b4d0161538dab407f375a4e4d45ba6b338c5bd13).

**Start with the relay.** Avoid exporting pixels when no local subscriber can see them. For visible panes, remove duplicate full-image copies, preserve small frame edits and make repeated placements cheap. Require a gain on whole-image replacements as well. That is what the local browser sent on automatic, and even in animation mode scrolling changed 93% of the pane.

## Motivation

Scrolling a page in a terminal pane should track the user's input and stop on the correct frame. An adjacent shell should stay responsive. A tab that nobody is watching should keep its terminal state without writing a stream of pixel files.

The [original implementation](archive/1489-kitty-graphics-protocol.md#open-questions) delivered 90/90 distinct paints at 30 Hz in a two-process headless benchmark. [Native Metal QA](../tests/runs/1489-kitty-graphics-protocol-mac.md) recorded 29.8 visible changes/s on a different fixture. Neither result measures interactive latency at 60–120 Hz.

### What the browser sent

The installed `terminal-browser` **0.16.3** ran in a private PTY on an M5 Pro with macOS 26.6.2. Runner's release `TerminalModel` handled real terminal queries and transfers through a temporary harness. The issue reports **0.16.4**. Check its automatic selection separately and record the version used in each comparison.

Each run used a fresh profile, `TERM=xterm-256color`, no `TERM_PROGRAM`, 100×30 cells at 16×36 device pixels, `render.fps=display` and automatic transport. A local page changed a fixed 32 CSS-pixel square every animation tick for one second, paused for a second, then scrolled 1,000 CSS pixels over one second. The trace pairs `PIXEL_KITTY_LOG` with incoming and relayed Kitty headers. Counts include startup and settling and exclude the 1×1 animation capability probe. Bytes are logical RGBA payloads derived from dimensions. They exclude headers and filesystem overhead.

| Presenter | Browser → model | Model output for local mirrors |
| --- | --- | --- |
| Automatic, logged as `Full`, terminal `Unknown` | 278 full `a=T` transfers via `t=s` | 278 full `t=f` transfers, 1,921,536,000 bytes |
| Forced `animation` | 1 base image and 276 frame edits, 940,457,176 bytes | 277 full transfers, 1,914,624,000 bytes |
| Forced `patched` | 1,549 image transfers and 5,676 placements | 267,137,640 pixel bytes across 1,549 files, plus the placements |

In the animation run, 119 edits of 64×64 pixels accounted for **1.95 MB in and 822.53 MB out**. Each became a 1600×1080 canvas, a 422× expansion. During the scroll, 120 edits were 1582×1018. Cropping those saves only 6.8%. Preserving all known rectangles would have cut the animation run's payload by 50.9% and saved zero bytes on automatic.

### What Runner spent

A separate release probe (Rust 1.100.1, Zig 0.17.1) timed `scan_output_for_graphics` through the return of `feed_graphics_items` with a fresh model, a prewritten raw `t=f` source per size and a new relay file per operation. Each row used four warmups and 32 samples with the same image ID and RGBA data. Edits overwrote frame 1. File lengths were checked outside the timed interval. The canvas matches the existing 1648×1200 benchmark.

| Operation | Input bytes | Relay file bytes | Median | p95 |
| --- | ---: | ---: | ---: | ---: |
| Replace with `a=T` | 7,910,400 | 7,910,400 | 5.16 ms | 6.30 ms |
| Edit 64×64 at (16,24) | 16,384 | 7,910,400 | 2.33 ms | 4.08 ms |
| Edit 1648×64 | 421,888 | 7,910,400 | 1.90 ms | 2.94 ms |
| Edit the full frame | 7,910,400 | 7,910,400 | 1.78 ms | 2.10 ms |

Two controls narrow the diagnosis.

- One burst of 48 identical `a=p,i=1,p=1,C=1` placements took a median 0.097 ms with one stored 1×1 image, 0.562 ms with 128 and 1.971 ms with 512 (50 samples each). The p95 at 512 images was 2.085 ms.
- With a resident 1600×1080 buffer, the median producer time was 0.440 ms for `RelayStore::write_handoff` and 0.379 ms for the Unix shared-memory helper (40 interleaved samples each, cleanup excluded). Shared memory merits testing for write volume. The 0.061 ms difference alone does not explain the reported lag.

These probes stop before socket delivery, mirror replay, GPU upload and presentation. They measure amplification and CPU-side elapsed time. The dominant source of visible latency remains unmeasured. In particular, file lengths cannot establish physical SSD writes.

## Scope

Keep the [local terminal contract](../guide/concepts/sessions.md) and [Kitty frame semantics](https://sw.kovidgoyal.net/kitty/graphics-protocol/#transferring-animation-frame-data). Only runnerd reads program-supplied media and replies to the PTY. Local mirrors reproduce ordered state and tick their own animations. Companions receive text only. Preserve the snapshot format, storage limits, pixel geometry, input, z-order, clipping, alpha, scrollback and synchronized output. No new UI, preferences, guide changes or CLI flags.

Do not change `TERM_PROGRAM`, force a browser presenter or add a direct browser channel. [#1492](https://github.com/yicheng47/runner/issues/1492) was dropped in favor of [#1595](https://github.com/yicheng47/runner/issues/1595). Any program speaking Kitty should benefit.

## Implementation phases

### 1. Measure the same work on both builds

Extend [`kitty_transport_end_to_end_benchmark`](../../crates/runner-app/src/terminal/element.rs) with the workloads and counters below. Run the same harness against the base and each candidate. Use a common monotonic time base across processes and test-only counters. Log no payloads or paths. Make a unique frame number visible in the fixture so repeats, losses and stale final paints are distinguishable. Record separately when the producer issued a command, when runnerd published it, when the mirror finished applying it, when the texture was ready and when the pane painted that generation. A paint event measures submission. Use native capture to measure presentation.

### 2. Reduce work in runnerd

**Decide visibility before copying.** [`ingest_output_for_launch`](../../crates/runner-daemon/src/session/manager/output.rs) holds the session lock through model execution. [`push_graphics_frame`](../../crates/runner-daemon/src/session/manager/terminal.rs) filters subscribers only after the files exist. Pass whether any subscriber is local and visible with the graphics burst, under that same lock. Several panes can share a single mirror subscription.

With no visible local subscriber, still execute every command, process effects and replies, maintain chunk state and retire replaced or evicted handoffs. Skip pixel extraction and file creation. Return ordered text including VT cancellation boundaries and signal skipped graphics to the manager. Mark hidden locals via `graphics_skipped` so the existing visibility transition queues one resync. A pure query or unfinished chunk alone needs none. Preserve sequence accounting and suppress empty output. With any visible local subscriber, create one immutable handoff for all local readers and keep the existing hidden and companion filtering.

**Copy only what the relay sends.** [`kitty_image_pixels` and `kitty_image_frame_pixels`](../../crates/runner-terminal/src/vt/terminal.rs) copy the whole FFI slice. [`normalize_relay_pixels`](../../crates/runner-terminal/src/kitty/transport.rs) clones RGB/RGBA a second time for `a=t/T` only. Write straight from a validated borrow for RGB/RGBA, confined to the synchronous call inside the VT wrapper. This avoids two 6.91 MB copies per 1600×1080 RGBA replacement. Keep gray conversion. For rectangles, copy only packed rows directly from the borrowed frame. No Ghostty pointer may escape the actor or survive another mutation. Keep owned pixels for asynchronous consumers.

**Relay the final edited pixels.** In [`KittyRelay::process_command`](../../crates/runner-terminal/src/kitty/relay.rs), retain the first header's format and `x,y,s,v` alongside the resolved target and `r` in per-screen `PendingKind::Frame`. Continuations may omit the action. Use the existing successful-completion, eviction and deletion decisions. [Ghostty](../../vendor/libghostty-vt/src/terminal/kitty/graphics_exec.zig) edits RGBA in place. A non-displayed frame can change without advancing the displayed image generation.

| Completed operation | Mirror command |
| --- | --- |
| Existing frame, reliable raw dimensions, nonempty clipped region | Read that frame **after** composition. Emit `a=f,i=<resolved>,r=<frame>,X=1,f=32,x=<left>,y=<top>,s=<width>,v=<height>,z=<gap>,t=f,q=2` with the private file reference. Overwrite applies the already blended result exactly once. |
| New frame, PNG with decoded dimensions, ambiguous metadata, conversion that could change other pixels, or empty intersection | Keep the full resulting frame and effective gap. PNG dimensions come from the decoder. A fully clipped edit can still change timing. |
| Image replacement, placement, seek, compose, delete, rejection or incomplete transmission | Preserve the existing action and ordering. Never reinterpret a replacement as a frame edit. |

Validate the full source length and checked stride. After checking the origin, clip width and height against the remaining canvas extent. Pack exactly `4 × width × height` bytes. Preserve the effective gap, encoding zero as `z=-1`. Use the full-frame path on uncertain bounds. If accepted data cannot be exported, trigger graphics resync. Preserve atomic private files, two-second retirement grace, cleanup, whole commands within the 1 MiB output limit and missing-handoff recovery.

**Avoid inventory scans for simple placements.** The relay currently builds two maps of every image for each command and reconciles the store on mutation. For an ordinary explicit-ID `a=p,C=1` with no pending load or rebind, use the target lookup and storage mutation result. Execute the original command in Ghostty, which still handles pin and orphan cleanup. Skip image enumeration only where image membership and frame ownership cannot change. Retain the general path for ambiguous cases and compare both paths in tests.

### 3. Coalesce presentation only where the trace shows a backlog

[`MirrorActor::drain_mailbox_slice`](../../crates/runner-terminal/src/terminal.rs) already wakes viewers once per slice of up to eight frames. A visible local mirror can still publish and synchronously [prepare missing textures](../../crates/runner-app/src/terminal/graphics.rs) for each output in that slice. Keep the remote `coalesce_bursts` switch separate because it disables graphics.

If several generations are being prepared per paint, combine only consecutive, already queued graphics updates with the same presentation target. Start with frame edits and same-size replacements for one visible image in the same mirror and screen lineage. Apply **every** VT operation in order. A later patch can depend on any earlier one. Defer the expensive pixel fetch, conversion and viewport publication together until the last eligible update in the slice. Never wait for a second update. Keep the last complete snapshot and its textures pinned until the new snapshot is ready.

The browser's automatic trace opens synchronized output (`CSI ? 2026 h`) ahead of the image. Count eligible batches in that trace before doing this work. Flush before mixed text, placement or geometry changes, screen changes, image deletion, animation control, synchronized-output boundaries, resize, visibility changes, deadlines and end of slice. Preserve an existing DEC 2026 hold through its release or timeout. On failed replay, overflow or reattach, discard pending presentation and recover through the existing resync path. Keep sequence, metadata and input observations current. Preserve the prepare → publish → commit order, outstanding prepaint reservations, per-pane fallback and atlas release. If the trace shows a single preparation per paint, omit this phase.

### 4. Decide on transport and GPU work from the measurements

- **Whole-image writes.** At 1600×1080 and 120 replacements/s the relay produces 829 MB/s of logical pixel data. Re-run the existing single-reader `t=s` comparison at 60 and 120 Hz and record actual process write counters and memory. Keep private `t=f` in production for this change. [Ghostty unlinks a shared object on read](../../vendor/libghostty-vt/src/terminal/kitty/graphics_image.zig), so a second reader can miss it. The benchmark helper also lacks cleanup for unread objects. If writes remain the limiting cost, bring back a separate design for bounded ownership, late readers, crash cleanup and portable fallback before changing the medium. This draft leaves visible whole-image file volume unchanged.
- **GPU uploads.** Runner now pins [GPUI 0.3.0](../../crates/runner-app/Cargo.toml). `Window::paint_image` keys by image ID and frame index. Apple's `MetalAtlas` dedicates a texture when either side exceeds 512 px. A new painted `RenderImage` can still require a full upload after a small relay edit. The macOS color conversion [already uses Accelerate in place](../../crates/runner-app/src/surfaces/files/image.rs). `paint_surface` accepts bi-planar YCbCr on this backend and cannot preserve Kitty RGBA. Profile native allocation and upload before proposing a new renderer. Never overwrite pixels referenced by another window or an in-flight frame.

## Verification

### Paired measurements and proposed acceptance criteria

Use the same machine, power mode, display rate, pane geometry, producer version, page, build profile and capture settings. Alternate base and candidate for three pairs per workload. Report each run and compare the median of each build's run-level results. Keep the existing 90-frame control. For the new sustained streams separate cold start, ten seconds of steady updates after warmup, and drain after stop. Record p50/p95 per stage, unique generations presented, repeats, blanks, queue depth, resyncs, logical and OS-reported writes, CPU and peak and settled footprint per process. Measure input to visible response with a numbered input echoed into the next rendered frame. Record the capture rate and clock resolution.

| Workload | Pass condition |
| --- | --- |
| Existing 30 Hz release fixture, one and two local subscribers | Match the historical 90/90 distinct exact paints per subscriber with no blank or fallback. The current test only asserts ≥80 distinct paints. One file per transfer independent of viewer count. |
| 1648×1200 RGBA at 60 Hz, 64×64 and full-width 64-row edits | Exactly 16,384 and 421,888 relay bytes per eligible edit. No full-canvas extraction. At least 50% lower p95 model time for the small edit. |
| 48 placements with 128 and 512 stored images | No full image enumerations for eligible placements. At least 50% lower p95 burst time at 512. |
| Full replacements and near-full scrolling at 60 Hz on a display sustaining 60 Hz | At least 57 distinct visible updates/s for the paced fixture. Reduce p95 producer-to-paint time or combined CPU per distinct paint by at least 10% for full replacements. Allow at most 5% regression in either metric or p95 input latency across workloads. |
| Automatic browser, repeated scroll and stop on the same page | Measure wheel-to-visible movement and stop-to-stable time using timestamped inputs and native capture. Improve p95 wheel latency by ≥15% or keep it within two display intervals if already there. No backwards movement after settling. |
| 120 Hz producer, including when the display is slower | No growing backlog, no blank after first paint, no stale reversal and no normal-load resync. Final marker visible within two display intervals of the last accepted update. Report display-limited cadence separately. |
| Hidden, detached or companion-only during writes | Zero new pixel handoff files. Text and replies remain ordered. A returning hidden subscriber resyncs once and shows the correct final image. |

These are proposed targets. A failed target calls for a trace of the slow stage before widening scope. Keep the issue open if the automatic browser workload still lags even when synthetic throughput passes.

### Automated and live checks

1. Extend [relay parity tests](../../crates/runner-terminal/src/kitty/relay.rs) to compare every frame's bytes and gap, placements and replies after overlapping and disjoint edits, alpha blend, right/bottom clipping, off-canvas gap-only changes, raw/zlib, PNG fallback, `I=` resolution, chunk continuation, non-current frame edits, append, compose, seek, deletion, eviction and replacement. Verify surrounding pixels, exact handoff length and final state after snapshot restore.
2. Exercise [daemon filtering](../../crates/runner-daemon/src/session/manager/terminal/tests.rs) across zero, one and two visible locals, hidden and companion mixes, visibility changes mid-upload, failed writes, missing files, rebind and both screens. Test an interrupted VT sequence and text on both sides of a command. Check the two-second reaper and session cleanup after sustained bursts.
3. If presentation changes, force a backlog and an interrupted slice in [mirror tests](../../crates/runner-terminal/src/terminal/tests.rs). Run the [texture lifetime, replacement, hold and crop tests](../../crates/runner-app/src/terminal/element.rs) with two windows including a delayed paint. Assert exact final pixels and no stale completion after resync. Run scoped crate tests, workspace Clippy and the paired Unix benchmark. Stress changed tests that wait on real workers per the [agent guide](../../AGENTS.md#engineering-conventions).

```sh
cargo test --release -p runner-app --lib terminal::element::tests::kitty_transport_end_to_end_benchmark -- --exact --ignored --nocapture
```

4. In the locked development app run [TERM-GFX-01](../tests/regression/terminal.md) for image placement, synchronized resize, animation, Keep/reopen, hidden return, two viewers and companion text-only behavior. On Apple Silicon repeat the page with automatic, animation and patched presenters. Include manual wheel reversals, rapid stops, hover, typing in an adjacent shell and a two-window run. Confirm the actual transport and presenter in each run. Record native screen evidence and compare with the same producer in a native Kitty-capable terminal as a control. Check Windows and Linux file handoff, rendering and return from hidden on their native backends.
5. Record results in `docs/tests/runs/1548-kitty-streaming-<platform>.md` with candidate identity, fixture, command lines and distinct Passed, Failed, Blocked and Skipped results. The session-manager changes require core review.
