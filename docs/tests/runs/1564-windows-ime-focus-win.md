# #1564 Windows Pinyin focus-transfer QA

## 2027-01-02 baseline

**Verdict — Fail (reproduced #1564).** The Pinyin popup stayed open after focus moved from terminal pane A to pane B. Space delivered the old candidate to B.

QA built the clean `fix/1564-windows-ime-focus` checkout at `6020a4bae3164a9b2d231fa1fd38835a502a4372` in the assigned worktree. This commit adds only the mission brief to `1be9ae61eb466ec751c3af27c3dda6130c818115`. The host was Windows 11 Pro x64 build 26300, with PowerShell 7.7.1, Rust and Cargo 1.100.1, Zig 0.17.0, Python 3.14.7, Git 2.55.0.windows.3, Codex CLI 0.180.0 and Runner CLI 0.23.1.

`.\make.cmd build` exited 0 and left the tree clean. The launched app was Runner 0.23.1 (dev), `target/debug/Runner.exe`, SHA-256 `38C89AFCBD1ACA70CDEDEEE9C6AE21ED8D351E33277FF822BA5C010213670C70`. The development CLI reported the private daemon pipe `\\.\pipe\com.wycstudios.runnerd-dev-b97c46b66639`. QA used `RUNNER_DEV_DATA_DIR` and held the shared QA lock for the app launch, native interactions and cleanup. The installed app and daemon kept their original PIDs.

Scope was the same-window focus-transfer reproduction from [TERM-IME-01](../regression/terminal.md#rendering-and-input). Both terminals ran scratch receivers that logged UTF-8 bytes with Console line buffering and echo disabled. QA used physical key events for Pinyin and Space.

| Step | Pane A bytes | Pane B bytes | Observation |
| --- | --- | --- | --- |
| Focus A, enable Microsoft Pinyin and type `zai` | Empty | Empty | Underlined `zai` and candidate popup in A. The first candidate was `再`. |
| Click the terminal area of B with the popup visible | Empty | Empty | B's cursor showed focus. A's marked text cleared and the popup stayed below A's cursor. |
| Press Space with B focused | Empty | `e5 86 8d` | B received the UTF-8 encoding of `再`. A remained empty. Expected B to receive only `20`. |

This is a high-severity input-routing failure. The focused destination received composition text entered in a different shell. Evidence is under `%TEMP%/runner-1564-qa-01MBARQH/`: `baseline-preedit-1.jpeg`, `baseline-focus-transfer-1.jpeg`, `baseline-after-space-1.jpeg` and the corresponding `*-A.bin` and `*-B.bin` receiver snapshots. `baseline-build.log`, `baseline-build.exit`, `baseline-build-hashes.txt` and `baseline-status.json` record the build and daemon identity.

Alt+Shift restored English. A subsequent physical `x` sent `78` to B, recorded separately in `baseline-restored-input-B.bin`. Both scratch shells stopped successfully and the private CLI listed zero live sessions. QA closed the app, stopped its daemon (exit 0), verified the fixture processes had exited and released the QA lock.

## 2027-01-02 reviewed candidate

**Pass on Windows 11 Pro x64 build 26300.** Both runs dismissed the native popup and marked text on focus transfer. Neither receiver gained bytes until Space, which sent only `20` to B.

QA built `6020a4ba` plus the reviewed working tree on `fix/1564-windows-ime-focus`. Git blob prefixes before and after the run matched the handoff for `Cargo.toml` (`52a4b12c`), `terminal_attachment.rs` (`165f7bc0`), `ime.rs` (`e147d0d3`), and the English and Chinese guides (`52dab50b`, `454f6260`). Under the QA lock, `.\make.cmd build` exited 0. Runner 0.23.1 (dev) ran from the worktree's `target/debug/Runner.exe`, SHA-256 `575CC8362F08BCE49E82D311EC43EAF2FDF27B560E4A22807CA9AAF5CC7319EB`. Its private CLI matched the built sidecar and reported `\\.\pipe\com.wycstudios.runnerd-dev-caa8066c0e3d`.

Windows Computer Use drove both passes. Two initial layout probes delivered ASCII `zaizai` to A with no preedit or candidate list. QA preserved those six bytes in `candidate-live-preedit-A.bin`, switched input separately, and required an underlined preedit and visible candidates for each Pinyin trial. The table reports new bytes relative to the preceding capture. The same receivers ran continuously through both passes.

| Native check | First launch | Reattached | Observation in each pass |
| --- | --- | --- | --- |
| Type `zai` in A and click B without Escape | Pass | Pass | Underlined text and the list headed by `再` appeared in A. Both disappeared when B gained the solid cursor. Neither receiver gained bytes. |
| Press Space in B | Pass | Pass | A gained zero bytes. B gained exactly `20`. |
| TERM-IME-01 repaint and commit | Pass | Pass | B retained composition while `zhong` updated to `zhong wen`. No preedit bytes arrived. Space and Return delivered `中文` once followed by CR, `e4 b8 ad e6 96 87 0d`. |
| TERM-IME-01 Escape and ordinary typing | Pass | Pass | Escape cleared the separate `ni` preedit and popup with zero added bytes. Alt+Shift restored English and `x` delivered `78` to B. |

Quit with **Keep them running** closed UI PID 42064. Daemon 27148, shells 32020 and 40584, and receivers 6004 and 21864 retained their PIDs and start times while the UI was absent and after UI PID 13732 reattached. Both session IDs and the split tab persisted.

The baseline evidence directory also contains `candidate-{first,second}-{preedit,transfer,space,zhong,zhongwen,commit,ni,escape,ascii}-1.jpeg`, matching `-A.bin` and `-B.bin` snapshots, `candidate-quit-1.jpeg`, `candidate-*-processes.txt`, `candidate-blobs.txt`, `candidate-hashes.txt` and `candidate-build.log`. All 36 per-pane byte comparisons passed (exit 0, `candidate-deltas.txt`).

The coder separately reported 166 filtered library tests and 29 integration tests passing, plus successful formatting, diff, guide translation and Clippy checks. QA stopped both owned shells and verified zero live sessions. The private UI and daemon exited and the installed app and daemon retained their original PIDs. The first lock release exited 1 because the development CLI wrapper had cleared mission variables in that shell. Release from the mission environment exited 0 and status confirmed the lock was free.
