# #1632 Files service performance on macOS

## 2026-12-25 · Native verification blocked

The reviewed candidate was `47eef9aa9d3cabef8d46085ccbadb1c99a587fe4` on `fix/1632-windows-files-service-perf`. The worktree was clean at build start and when the binaries were copied. The Mac Studio (Mac15,14, Apple M3 Ultra, arm64) ran macOS 26.6.2 (25G83), Rust and Cargo 1.100.1, and Apple Git 2.54.0. Runner reported 0.22.3 (dev) and the CLI reported 0.22.3.

QA acquired `script/qa-lock` and built and launched with `make run`, using a private `HOME` under `/private/tmp/q1632.32QEDg/home` and clearing inherited mission variables and `NO_COLOR`. The temporary `com.wycstudios.runner.qa1632` app bundle used byte-identical copies of `Runner` and `runner-agent-cli`, verified with `cmp` and SHA-256. The absolute development CLI confirmed the private `com.wycstudios.runner-dev/runnerd.sock` endpoint before creating one standalone shell at `linked-1632/cwd-1632` with `session start --shell --cwd`. No agent account or development setting was changed.

The disposable repository had a main checkout (`main-1632`) and one linked checkout (`linked-1632`, branch `qa1632-linked`). The linked checkout had a modified tracked text file with distinct content from main, an untracked text file, an ignored file, a tracked file deleted from disk, a symlink, a broken symlink and a nested Git repository with its own tracked file. Fixture paths and Git status are in `fixture.txt`.

| Selected check | Result | Expected observation | Evidence |
| --- | --- | --- | --- |
| WS-FILES-01 | Blocked | Files and Changes open on the linked checkout. Files expands and tags `cwd-1632`. The checkout picker lists main and the linked branch. Both views follow the selection when switched to main and back. | Native control unavailable. See `native-control-attempts.json` and `native-after-reset.json`. |
| WS-FILES-03 | Blocked | Opening `qa1632-tracked.txt` from the linked checkout tree shows its linked-checkout marker in the viewer. | Native control unavailable. See `native-control-attempts.json`. |
| File Finder (⇧⌘O) | Blocked | A search for `qa1632` includes tracked and untracked files and both symlinks. Exact searches for the ignored file, deleted tracked file and nested repository entries return no matches. | Native control unavailable. See `native-control-attempts.json`. |
| Windows NTFS timing | Blocked | Measure Files, Changes and File Finder on native Windows/NTFS. | Deferred to Windows verification per the mission brief. |

The development app and shell started. The computer-use service returned `Sky Computer Use service startup request failed` when targeting the QA app by bundle ID and full path. A fresh Node kernel returned the same error from `list_apps` and both app targets. The macOS console owner reported `root` during investigation. No native action or screenshot was available. All required macOS checks remain unresolved and the PR should retain `needs-live-test` if opened before the checks pass.

Evidence is under `/private/tmp/q1632.32QEDg/evidence/`. It includes the build log, binary hashes, verified endpoint, fixture state, terminal ledger and native-control errors. QA stopped the single owned shell with the development CLI and verified the shell list was empty. The owned wrapper and development daemon exited, the private socket disappeared and QA released the lock. The LaunchServices unregister attempt returned `-10814`. The wrapper, fixture and evidence are retained locally.

## 2026-12-25 · Native rerun passed

**NO REMAINING MUST-FIX QA ISSUES on the selected macOS checks.** Windows NTFS timing remains deferred to the Windows verification specified in the brief.

QA reran the reviewed candidate `47eef9aa9d3cabef8d46085ccbadb1c99a587fe4` on the same Mac Studio. The worktree matched the candidate, with the prior QA record as its only untracked file. After acquiring `script/qa-lock`, QA ran `make run` against a fresh private `HOME` at `/private/tmp/q1632r.VYeWba/home`. The rebuilt app and CLI matched their wrapper copies by `cmp` and SHA-256. The app hash was `8f8eb38c9edfed172c8876f14632807a11748a78d07e7e09a7a773f1d146df05` and the CLI hash was `fcd10818dff27596482589a7fa5a34696f86be73c93d8c3696727d62ade2836f`. Native control targeted only `com.wycstudios.runner.qa1632rerun`. The absolute development CLI verified the private socket and reported app version 0.22.3 (dev) and CLI version 0.22.3.

The desktop restart cleared the earlier temporary evidence and fixture. QA recreated the main checkout and linked branch `qa1632-linked` at fixture commit `9a390d7` under `/private/tmp/q1632r.VYeWba`, with the same tracked, untracked, ignored, deleted, symlink, broken symlink and nested-repository cases. QA created a disposable project pointed at `main-1632` and opened its terminal at `linked-1632/cwd-1632` with `session start --shell --project … --cwd …` to exercise automatic root resolution. The setup also confirmed that the unfiled terminal offered to choose a folder. No agent account or development setting changed.

Screenshot and CLI evidence is under `~/Library/Logs/runner-qa/1632-47eef9aa-2026-12-25/` on the Mac Studio.

| Selected check | Result | Observed behavior | Screenshot evidence |
| --- | --- | --- | --- |
| WS-FILES-01 | Passed | Files opened on the linked checkout with `cwd-1632` expanded and tagged `cwd`. The Files picker listed main first, then the linked checkout, with branch and short commit. Selecting main switched both views to the clean checkout. Selecting `qa1632-linked` in Changes showed five changes, including the tracked deletion and modification. Files returned to the linked root and expanded `cwd-1632` again. | `01-files-linked-cwd.png`, `02-files-checkout-picker.png`, `03-files-main.png`, `04-changes-main-clean.png`, `05-changes-checkout-picker.png`, `06-changes-linked.png`, `07-files-linked-restored.png` |
| WS-FILES-03 | Passed | Clicking `qa1632-tracked.txt` in the Files tree opened the viewer at line 1 with the linked-checkout marker and the modified indicator. | `08-open-file-from-tree.png` |
| File Finder (⇧⌘O) | Passed | Searching `qa1632` returned the tracked file, untracked file, symlink and broken symlink. Searching `qa1632-ignored.txt`, `qa1632-deleted.txt` and `qa1632-nested` each returned “No matches.” | `09-finder-open.png`, `10-finder-matches.png`, `11-finder-ignored-absent.png`, `12-finder-deleted-absent.png`, `13-finder-nested-absent.png` |
| Windows NTFS timing | Blocked | Native Windows/NTFS timing for Files, Changes and File Finder was deferred under this macOS brief. | — |

QA stopped both owned terminals, deleted the empty disposable project and verified the private terminal and project lists were empty. The QA wrapper was unregistered and the wrapper and development daemon exited. The private socket disappeared and QA released the lock. The rerun fixture and evidence were retained.
