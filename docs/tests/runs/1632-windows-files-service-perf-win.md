# #1632 — Files service performance on Windows

## 2026-12-25 — Native Windows QA passed

Runner 0.22.3 (dev) built with `.\make.cmd run` from `C:\Users\ROG\repos\yicheng47\runner`, clean `main` at `404618ee1926f5851448cc13989c4a23f24a9959`, containing #1836. Windows 11 Pro x64 build 26300, NTFS, PowerShell 7.7.1, Git for Windows 2.55.0.windows.3, Cargo and Rust 1.100.1. The development CLI reported 0.22.3 outside the mission on `\\.\pipe\com.wycstudios.runnerd-dev`. Git for Windows reported `core.autocrlf=true` from its system config. QA changed Git settings only inside fixtures.

The development `Runner.exe` SHA-256 was `015b3263e9de6803252682b485187980ac114c8d1d005d7d9f54a9924d022520`. The built `runner-agent-cli.exe`, installed development CLI, and development daemon had SHA-256 `abd55310b4db299af6a28d598f0f8369faa5acd6b6b0d613ed31057515a84fbc`. An initial read-only status call followed the inherited `RUNNER_SESSION_CLI` to the installed instance. QA removed the variable, verified the development endpoint and relaunched the development candidate with the named mission variables and `NO_COLOR` absent before creating fixtures in Runner or collecting measurements.

Evidence is under `%TEMP%\runner-files-perf-qa-20261225-212538` on the Windows QA host. `fixtures.json` records the two-worktree and eight-worktree fixtures. Both an intact symlink and a broken one were created and verified as Windows symbolic links in the linked worktree.

| Check | Result | Observation and evidence |
| --- | --- | --- |
| A1 · WS-FILES-01 | Pass | Files opened on `linked-1632` with the nested `cwd-1632` expanded and tagged `cwd`. Both pickers listed main first, then the linked checkout with branch and short commit. Switching in Files to main left Changes clean. Selecting the linked branch in Changes restored the dirty list and moved Files back to the linked root. QA also selected main from Changes and returned to the linked checkout from Files. `A1-*.jpeg`. |
| A2 · WS-FILES-03 | Pass | Opening the tracked file from the linked tree showed `LINKED CHECKOUT MARKER 1632`, the M badge, and one changed hunk. `A2-linked-viewer.jpeg`. |
| A3 · Ctrl+Shift+O | Pass | `qa1632` returned both symlinks, the modified file, and the untracked file. Exact searches for the ignored file, deleted file, directory replacement, and nested repository each showed No matches. `A3-*.jpeg`. |
| A4 · NTFS request timing | Pass | All requests completed in under 0.44 seconds. The large checkout returned all 2,000 tracked paths and described eight worktrees. No slow `ConnectionWindows::dispatch` warning appeared for the run. `timings.jsonl`, `git-trace.jsonl`, and `runnerd-run.log`. |

### Native request timings

Elapsed Windows development-daemon pipe round trips in milliseconds. The first sample is the first measured request for each fixture and operation. The same daemon and Git cache served both fixtures, and there was no forced OS-cache flush or pre-change comparison. Trace2 records Git launches and arguments and does not count NTFS metadata syscalls. The dirty replacement and deleted-file checks exercise the observable result of the optimized index.

| Fixture | Request | First | Subsequent runs |
| --- | --- | ---: | ---: |
| Two worktrees, linked session in subfolder | `files_root` | 437.19 | 370.18, 96.75 |
| Two worktrees, linked session in subfolder | `files_index` | 246.99 | 179.22, 181.02 |
| Eight worktrees, 2,000 tracked files | `files_root` | 94.09 | 92.80, 92.96 |
| Eight worktrees, 2,000 tracked files | `files_index` | 286.23 | 289.96, 287.76 |

See [the combined run record](1631-side-panel-git-refreshes-win.md) for shared cleanup and automated checks.
