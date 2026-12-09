# #1637 inferred project scope with two stalled roots — macOS live QA

## Verdict

**Passed. No remaining must-fix QA issues for the required macOS check.** The development CLI returned in **4,032.4 ms** while both filesystem probes were still held. The CLI and native sidebar agreed that the chat belonged to the healthy project registered through a symlink.

| Check | Result | Evidence |
| --- | --- | --- |
| Start a chat through CLI project inference with two earlier registered roots stalled | Passed | Started in `real/nested` with the hold armed. The daemon probed both stalled roots and the healthy symlink in the first 12 ms. The request returned successfully under the 10 s deadline with both stalled probes outstanding. See `launch-timing.json`, `launch-verification.json`, and `fixture.log`. |
| Verify the CLI and native sidebar agree on the inferred project | Passed | `session show --json` reported project `01M9CEGMR0XCQ21CG5B304Y8J1` for session `01M9CEJYT9KCSBZR2XQB59K5NM`. The Projects sidebar grouped Codex under **QA 1637 Healthy**, and opening that row displayed `real/nested` in the terminal. See `session-show.json`, `sidebar.png`, and `healthy-chat-open.png`. |

## Candidate and environment

QA ran on 2026-12-09 on macOS 26.6.2 (25G83), arm64, with Runner 0.21.2 (dev), Rust and Cargo 1.98.1, Zig 0.17.1, Apple clang 17.0.0 and Codex CLI 0.173.0. The clean worktree was `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1637-flaky-project-infer-test` at reviewed candidate `700b4d709caa2b5ddafff03fdcd11a2ea013f8e1` for PR #1642. After taking the shared QA lock, QA built and launched via `make run`, then switched to a byte-identical temporary macOS app wrapper for native Computer Use. The development CLI and fixture daemon matched the built sidecar SHA-256 `3fa3b0d4b824a0fa1ff9f34d3fe9c9518e9980037750078240e1d330953122f5`, and the wrapper used the `com.wycstudios.runner-dev/runnerd.sock` development endpoint. See `identity.txt`, `artifact-hashes.txt`, `wrapper-status.json` and `wrapper-daemon-status.json`.

## Fixture and execution

The run's local evidence directory is `/private/tmp/qa1637.9EJ6Il/evidence/`. The run-owned library `/private/tmp/qa1637.9EJ6Il/hold.dylib` interposed `realpath`, metadata and directory-open calls in the development daemon. It blocked calls under the two scratch stalled roots until the arm marker was removed. A separate fixture self-test observed two simultaneously blocked `realpath` calls, successful canonicalization of `link` to `real`, and release of both held calls when the marker was removed.

QA registered `stalled-a`, `stalled-b`, and `link -> real` in that order through the development CLI. The stored healthy project path was `/private/tmp/qa1637.9EJ6Il/link`. From `/private/tmp/qa1637.9EJ6Il/real/nested`, QA timed the development CLI's `chat start --runtime codex --model gpt-6-luna --effort low --json`, with scope and working directory inferred from the caller. No agent prompt was submitted. The same arm marker inode remained present after the native screenshot. Removing it released both held calls. A sequential scan with the former 6 s shared budget would have spent the budget on the two stalled roots before reaching the healthy symlink.

The first attempt also passed project inference in 4,034.7 ms, with both probes held and the same healthy project visible. Opening that chat showed Codex's GPT-5.4 Mini retirement notice. QA archived that chat and reran the same check on the same daemon with GPT-6 Luna at low effort. The first attempt's screenshots and command output are retained in `first-launch/`.

## Cleanup

QA archived both test chats and verified their stopped, archived state. QA deleted the three scratch project registrations, removed the temporary Codex trust entry and verified that the Codex configuration matched its baseline byte for byte. QA quit and unregistered the temporary app wrapper, stopped the run's development daemon through the development CLI, verified both processes and the development socket had exited, and released the shared lock. Fixture source and evidence remain under the scratch root.
