# #1829 Codex chat names across resume · macOS live QA

2026-12-30, 12:46–12:54 CST. **All selected live checks passed. NO REMAINING MUST-FIX QA ISSUES.** [Approved scope](../../features/1829-codex-resume-titles.md)

## Candidate and setup

- Reviewed commit `8c020b252b9211e2d757f1dd89b8413e0dd91db5` on `fix/1829-codex-resume-titles` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1829-codex-resume-titles`. The worktree was clean before the build and before this record was added.
- Mac Studio, arm64, macOS 26.6.2 (25G83), Runner and CLI 0.23.0 dev, Codex CLI 0.180.0, Cargo 1.100.1. Used first-party Codex with the existing sign-in, GPT-6 Luna at low effort and standard speed, and a fresh Git repository with both direct chats in its `demo/api` subdirectory.
- Built with `cargo build --locked -j 4 -p runner-cli -p runner-app`. Acquired the shared QA lock and launched with `make run` against a private development home, then replaced the bare process with a temporary native wrapper. The private-home launch initially started a redundant Rust toolchain download. Retried using the installed toolchain and Cargo cache. The final binary and wrapper app matched at SHA-256 `9319572192e698fb7cb64f0176f21e8f7327e2d5f027036002d802322c3ec318`. Both CLI copies matched the installed dev sidecar at SHA-256 `fe6477c295090b09da231a93df5a2569df88b36e2eddd652e81ff7534f00fde8`.
- The wrapper used bundle ID `com.wycstudios.runner.qa-r1829-ft6mqa`. Its absolute development CLI reported `outside a mission` and the private socket `/private/tmp/r1829.Ft6MQA/h/Library/Application Support/com.wycstudios.runner-dev/runnerd.sock`. The private profile started with zero sessions. Native actions used the wrapper for prompt entry, Codex `/rename`, sidebar Rename, Stop and Resume. The scoped CLI staged the disposable sessions and captured independent `session show --json` snapshots and terminal history.

Evidence is retained at `/private/tmp/r1829.Ft6MQA/evidence/`. The directory contains screenshots, CLI snapshots, launch arguments, build logs and lock acquisition logs. The account’s model catalog omitted the initial GPT-5.4 mini choice. Archived the two startup probes without sending any turns and used the catalog’s affordable GPT-6 Luna option for the matrix. See `01-first-visible-chat.png` and `01-model-catalog.png`.

## Results

| Selected check | Result | Observation and evidence |
| --- | --- | --- |
| Automatic naming and title arguments | Passed | Both chats answered unique one-line prompts. Runner displayed Codex-generated names in both headers and sidebar rows, and each stored `title` was null. Actual launch and resume processes used `tui.terminal_title=["activity","thread-title"]`. See `02-auto-A.png`, `02-auto-B.png`, `02-launch-title-argv.txt` and `04-resume-title-argv.txt`. |
| Same topic, distinct Runner names, first stop and resume | Passed | Native `/rename` set both Codex topics to `QA1829 Review`. Sidebar Rename gave A and B distinct names. After both chats were stopped and resumed natively, the sidebar and each pane header showed its Runner name. Snapshot comparisons confirmed both stored fields and each original thread key and history. See `03-manual-A.png`, `03-manual-B.png`, `04-stopped-A.png`, `04-stopped-B.png`, `04-restored-A.png` and `04-restored-B.png`. |
| Native rename immediately after resume | Passed | As A’s first input after resume, `/rename QA1829 New API topic` changed its pane header and sidebar row and cleared its stored Runner name. B kept its own name and shared provider topic. No new model turn was sent. See `05-native-rename-A.png` and `05-native-rename-B.png`. |
| Repeated stop and resume | Passed | A kept the new provider topic and B kept its manual name through a second native Stop and Resume. Both pane headers and sidebar labels matched the stored fields. Each original history and distinct thread key was retained. See `06-restored-A.png`, `06-restored-B.png` and `06-history-{A,B}.txt`. |

The selected live matrix covered the Codex portion of RT-TITLE-03 on macOS. The approved scope assigns legacy suffix replay, long project names, the activity fallback and TRAE arguments to automated coverage.

## Session metadata

| Chat | Runner session ID | Codex thread key | History marker |
| --- | --- | --- | --- |
| A | `01MB2MKNVW24YS56M3GY0THZZX` | `01a2c549-de41-79f1-aafb-29b86abcf5c8` | `QA1829-ONE` |
| B | `01MB2MKNYFTQR75RVCDYV9CSXP` | `01a2c549-de6e-76c2-9ba8-1eb8b6ee6577` | `QA1829-TWO` |

Both IDs and thread keys matched across every snapshot below. Each entry lists `title` followed by `live_title`.

| Snapshot pair | A | B |
| --- | --- | --- |
| `02-auto-{A,B}.json` | null / Reply with QA1829-ONE | null / Reply with QA1829-TWO |
| `03-before-stop-{A,B}.json` | QA1829 API review / QA1829 Review | QA1829 UI review / QA1829 Review |
| `04-stopped-{A,B}.json` and `04-resumed-{A,B}.json` | QA1829 API review / QA1829 Review | QA1829 UI review / QA1829 Review |
| `05-native-rename-{A,B}.json` | null / QA1829 New API topic | QA1829 UI review / QA1829 Review |
| `06-stopped-{A,B}.json` and `06-resumed-{A,B}.json` | null / QA1829 New API topic | QA1829 UI review / QA1829 Review |

## Cleanup

Stopped and archived both test chats and both startup probes. The private profile reported zero unarchived sessions and four archived sessions. Quit and unregistered the wrapper, stopped the private daemon, verified its socket and the run’s processes were gone, and released the QA lock. Removed the run’s repository trust entry and verified the Codex config matched its pre-run copy byte for byte. Retained the archived histories and local evidence.
