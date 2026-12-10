# #1635 Windows native executable shim QA

## 2026-12-10 baseline

**Failed.** On Runner 0.21.2 dev at `2fce49dc28f1c0ad3c4a74612841669b4b856028`, OpenCode 2.5.1 via npm `opencode.cmd` missed the initial mission goal twice. Runner used batch paste, then logged `windows_paste_timeout` and released the `Starting` hold after about 30.5 seconds. The directed follow-up arrived and OpenCode replied `WIN-OC-1`. [#1635 reproduction](https://github.com/yicheng47/runner/issues/1635) · [#1653 Check 1](https://github.com/yicheng47/runner/issues/1653)

## 2026-12-10 retest

**Passed both checks.** QA built the reviewed `fix/1635-windows-native-exe-shim` worktree on Windows 11 Pro x64 build 26300 with `.\make.cmd run`. The code candidate was the six-file diff with SHA-256 `8f7307ea66ac8ca144f188bcdd95450cbe22afd3b527267d7a532f53fdf2bd28` atop the same base. QA verified the diff hash before and after testing. OpenCode 2.5.1 and pi 1.3.0 both used `deepseek/deepseek-flash`.

| Check | Result | Evidence |
| --- | --- | --- |
| #1653 Check 1 / #1635 | Pass | The development daemon launched the npm package's `opencode.exe` directly with `--prompt` and the trailing space after the mention. OpenCode submitted autonomously, posted `READY` at 4.8 seconds, and returned to Idle. The directed probe produced `inbox_read` followed by `WIN-OC-1`. Runner captured the native session key and five `program-status` transitions over ConPTY. The settled observation source was `baseline`. There were zero mission warnings, paste timeouts, or `Starting` holds during the 100-second check. |
| `pi.cmd` Node shim regression | Pass | The development daemon launched `node.exe` directly with the pi CLI script and startup goal in argv. The transcript recorded the initial turn and `WIN-PI-FIRST`, followed by Idle with zero warnings. |

QA preserved `verified-results.json`, the process traces, the mission feeds, and screenshots in `%TEMP%\win-qa-1635-retest-evidence` on the test host. QA cleaned up the test fixtures, stopped the development app and daemon, and released the QA lock. The installed Runner PIDs were unchanged.
