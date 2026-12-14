# #1548 — Viewer-owned Kitty graphics for responsive high-frequency streaming

## 1. Starting point

- **Issue & PR:** [#1548](https://github.com/yicheng47/runner/issues/1548), existing draft PR [#1700](https://github.com/yicheng47/runner/pull/1700).
- **Branch & worktree:** `fix/1548-kitty-streaming` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1548-kitty-streaming` (branched from `b4d01615`).
- **Parallel isolation:** Sibling worktrees are active (`fix-1596-terminal-status`, `feat-954-tailscale-remote-access`, `feat-1527-generic-runtime-adapter`, `ci-drop-1611-umbrella-trigger`, `preview`). Work strictly in this worktree with its own `target/`; never share `CARGO_TARGET_DIR`, and run heavy test suites one at a time.
- **Spec:** `docs/features/1548-kitty-streaming.md` (signed off by Jason 2026-12-14, including the temporary Step 1 **Keep running** limitation). The spec wins on behavior, protocol contracts, and targets.

## 2. Outcome & deliverables

Implement Step 1 (`Viewer-owned graphics`) of `docs/features/1548-kitty-streaming.md`:

1. **Commit 1 — Baseline instrumentation (unchanged relay):**
   - Extend `kitty_transport_end_to_end_benchmark` with the spec's workloads, monotonic cross-process stage timestamps/counters, and explicit `90/90` check on the unchanged relay. Retain the baseline release test binary under `/tmp` and record its commit SHA for paired baseline-vs-candidate runs.
2. **Viewer-owned Kitty graphics & protocol contracts (`runner-core`, `runner-daemon`, `runner-terminal`, `runner-app`):**
   - **Ownership & attach:** Extend `ATTACH` with `claim_graphics: bool` and `replaces_subscriber: u64`, and return `graphics_owner: bool` in `SnapshotHeaderMeta`. Atomically grant/transfer ownership under `SessionState`'s lock (`reattach`/`start_resync` pass prior `subscriber_id` even if async `DETACH` arrives late) and reject late acks from old subscribers. A second independent attachment gets `graphics_owner = false`, keeps Kitty disabled, and is never promoted mid-stream on owner detach. Remove `SET_VISIBILITY` and `graphics_skipped`.
   - **Forwarding, queue budgets & detached cleanup:** Disable Kitty storage in `runnerd`'s `TerminalModel` and remove the production pixel relay, `RelayStore`, inventory diffing, command rewriting, and mirror missing-handoff checks. Forward original Kitty commands unchanged to `graphics_owner`; keep companions/non-owners text-only (preserving VT cancellation). Pack consecutive small chunks (incl. 4 KiB `m=1`) into `<= 1 MiB` frames, split oversized inline commands (`<= 48 MiB`) across ordered `<= 1 MiB` frames without crossing an owner change, raise `LOCAL_PUSH_MAILBOX_MAX_BYTES` to `64 MiB`, and raise local desktop queue frame-count headroom (`FRAME_CAPACITY`/`TERMINAL_QUEUE_CAPACITY` to `>= 256`; keep remote/companion caps unchanged). When `graphics_owner == None`, strip Kitty commands with no reply and unlink validated `t=s` shm names (`validSharedMemoryName`) and `t=t` regular files inside temp dir containing `tty-graphics-protocol`, never deleting `t=f`.
   - **Unified off-lock graphics fence, `GRAPHICS_ACK`, and `C=0` cursor sync:** On `graphics_owner == true` mirrors, configure the 320 MB/screen limit + media policy and install `GHOSTTY_TERMINAL_OPT_WRITE_PTY` strictly to capture `\x1b_G…\x1b\\` replies, dropping all non-Kitty replies and leaving other host callbacks uninstalled. Add client→daemon `GRAPHICS_ACK` (separate from `INPUT`, bypassing `controller == Controller::Desktop`) with `(session_id, subscriber_id, fence_id, reply_bytes, cursor_advance)`. Arm `fence_id` only for `q != 2` (non-`m=1`) or cursor-advancing placements (`a=T` completing or `a=p` with `C != 1`, `U == 0`, `P == 0`, tracking per-screen `pending_load_moves_cursor` across chunked `a=T`). Wait off `SessionState`'s lock (`200 ms` timeout, cancelled immediately on detach/transfer/rebind/shutdown), enqueue replies onto `TerminalModel`'s FIFO `effects_tx`, and apply `ESC D` × `rows_moved` + `CSI <target_col+1> G` to `TerminalModel` and non-owner/companion streams before feeding trailing text/queries. Zero fences on `q=2, C=1`.
3. **Docs & regression updates:** Update EN & zh-CN `docs/guide/concepts/sessions.md`, `docs/arch/arch.md`, `docs/tech/libghostty-vt.md`, and `docs/tests/regression/terminal.md` (`TERM-GFX-01`).

**Non-goals:** Step 2 image persistence across **Keep running** reopen, remote/companion graphics, `TERM_PROGRAM`/browser presenter overrides, new UI/settings/CLI flags, or replacing GPUI's `paint_image` path.

## 3. Read first

- `docs/features/1548-kitty-streaming.md`
- `crates/runner-core/src/protocol/{wire.rs,socket.rs,terminal.rs,client.rs}`
- `crates/runner-daemon/src/{daemon/server.rs,session/manager/{output.rs,terminal.rs}}`
- `crates/runner-terminal/src/{terminal.rs,terminal/model.rs,vt/terminal.rs,kitty/{scanner.rs,relay.rs,transport.rs}}`
- `crates/runner-app/src/terminal/{element.rs,graphics.rs}`
- `vendor/libghostty-vt/src/terminal/kitty/{graphics_exec.zig,graphics_image.zig}`

## 4. Checks & handoffs

- **Shell:** run `git`, `cargo`, and `gh` without a pager (`GIT_PAGER=cat`, `--no-pager`, `| cat`).
- **`@coder`:**
  - Implement Commit 1 (baseline instrumentation + retained release binary) and the viewer-owned implementation commits on `fix/1548-kitty-streaming`.
  - Cover every row in the spec's `Automated and headless checks` table (30 Hz `90/90` + text subscriber, 60/120 Hz `t=s` with zero daemon files, 4 KiB `m=1` chunked + 5–48 MiB inline `t=d` without `Resync`, detached `t=s`/`t=t` cleanup with `t=f` untouched, animation/placement/both-screen parity, `reattach`/`Resync` atomic ownership handoff, `a=q` + `DA1` FIFO + zero duplicate mirror replies, `C=0` cursor sync including PNG & chunked `m=1`, `q=2, C=1` zero fences, remote-controlled `GRAPHICS_ACK`, `200 ms` timeout & detach cancellation).
  - Run `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on new/changed background-work tests (report counts), paired 3× alternating baseline-vs-candidate release benchmark (`kitty_transport_end_to_end_benchmark`), `make verify`, `python3 script/check-guide-translations.py`, and `git diff --check`. Never launch the app. Hand unpushed candidate SHA to `@reviewer`.
- **`@reviewer`:**
  - Audit `core-review` paths (`runner-core` wire/socket, `daemon/server.rs`, `session/manager/{output,terminal}.rs`): off-lock fence deadlock/timeout/cancellation safety, FIFO reply ordering via `effects_tx`, zero duplicate `WRITE_PTY` replies from mirror, `C=0` cursor sync parity, atomic `replaces_subscriber` handoff, detached `t=s`/`t=t` path validation (never deleting `t=f`), and `t=d` queue bounds. Hand clean reviewed candidate SHA to `@qa`.
- **`@qa`:**
  - Acquire `script/qa-lock acquire --timeout 540`; run the spec's `Native QA` and `Issue-level targets` checks on macOS Apple Silicon (including `TERM-GFX-01` applicable checks, `kitten icat` `C=0` cursor alignment + tab switch/pane move retention + **Keep running** reopen + detached shm/tmp check, and paired `terminal-browser 0.16.4` automatic/animation/patched scrolling with native capture + native Kitty terminal control).
  - Record full evidence in `docs/tests/runs/1548-kitty-streaming-mac.md` (Passed / Failed / Blocked / Skipped). Keep `needs-live-test` on PR #1700 while Windows/Linux native checks remain unverified, and note whether all macOS issue-level targets passed.

## 5. Authorization

Jason approved one `astra-trio` (`coder`, `reviewer`, `qa`) mission for `#1548` on 2026-12-14. Only after code review and QA are clean, push `fix/1548-kitty-streaming` to update existing PR `#1700` (mark ready for review, set `risk-high` and `needs-live-test`, remove `no-behavior-change`/`risk-low`, link `Fixes #1548` only if native issue-level targets pass else `Refs #1548`; workflow adds `core-review`), fold this brief into an implementation commit with no `fixup!` commits, and drive CI green on all platforms. Do not merge.
