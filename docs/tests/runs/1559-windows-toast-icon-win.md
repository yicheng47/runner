# #1559 Windows toast icon QA

**Final verdict: Pass for the Windows development scope approved on 2026-12-08.** The Windows Settings icon, native banner icon, startup registration, relaunch idempotence and test isolation passed. See [scope waiver and cleanup](#scope-waiver-and-cleanup) for the Notification Center and installer dispositions.

## 2026-12-08 Windows development build

**Verdict: Incomplete.** Windows accepted a real Runner completion under the development app ID. The green Runner logo rendered in Windows Notifications Settings. The banner and Notification Center icon still need visual verification.

Candidate for PR #1561: assigned `fix/1559-windows-toast-icon` worktree, HEAD `99c914f2f9020307eba485dc9fc26a78e66ff9d2` over contributor commit `09805c5e974b53ec1251b74b1498dd88eadbc5f7`, with the reviewed working-tree files `platform_ui/windows.rs` (`f4e77c399f0575111d552ae646fe8985a401aa53`), `platform_ui/mod.rs` (`8ae1e6bb8d55b85527e8e3e1e75bdf2f4013a38f`) and `startup.rs` (`56c9494c46f5cf304338fe43a38d7a750246e315`). Git 2.55.0.windows.3, PowerShell 7.7.0, Rust and Cargo 1.98.1. The native host ran Windows 11 Pro x64 build 26300.

The approved QA run used the shared dev-app lock and `make.cmd run` (exit 0). The active app was Runner 0.21.2 (dev) from this worktree's `target/debug/Runner.exe`, SHA-256 `fdc3f87b80c3c108d26b0f351015c340c58e35ff369bde3ed02546d29f44b3b6`. The copied CLI and daemon matched the build sidecar, SHA-256 `6f9c29906e50b563e5beb8d9d5c19257d34292bf3f9de367e7e93b78aaf88b69`. The CLI reported the `com.wycstudios.runnerd-dev` pipe and version 0.21.2. Commands, hashes, screenshots and registry snapshots are in `%TEMP%/runner-1559-qa-c49c7517/` on the test host. The Settings evidence image is cropped to the Notifications heading and sender rows.

| Check | Result | Evidence and reason |
| --- | --- | --- |
| Dev startup registration | Passed | Before launch the dev AUMID had `DisplayName=Runner` and no `IconUri`. The first launch created `runner.ico` in the dev data directory and registered its absolute path as `IconUri` (REG_SZ). The file matched `assets/icon.ico`, SHA-256 `e2a1edc9a3ae6dfd7a9de00b9fa22acdac36f97241c9b7904ec06978a35000f8`. `IconBackgroundColor` was absent. See `registry-before-launch-query.txt`, `first-launch.json` and `build-hashes.json`. |
| Runner completion delivery and GPUI registration | Passed | In the owned pi 1.3.0 chat (`deepseek/deepseek-v4-pro`, thinking off), QA started a bounded turn, left the chat route, then foregrounded Windows Settings at 16:48:34.864 UTC. Runner recorded unread completion at 16:48:35.113 UTC. The Windows toast history for `com.wycstudios.runner-dev` returned the real `pi` / `Finished` entry. `IconUri`, `DisplayName`, and key write time matched the first-launch snapshot after the post. See `chat-post-status-5.json`, `dev-toast-history-5.json` and `after-notification-5.json`. |
| Windows Settings → System → Notifications icon | Passed | After reopening the Notifications page sorted by Most recent, the new top Runner entry showed the green chevrons on the logo's dark tile, legible at list size with no visible light matte. The earlier generic-icon Runner entry appeared directly below. See `windows-notifications-settings-crop.png`. |
| Native toast banner icon | Blocked | Windows Do not disturb was on and routed notifications directly to Notification Center. Checking the banner requires a short approved Do not disturb exception and a fresh background completion. |
| Notification Center icon | Blocked | The selected Windows automation did not expose the taskbar or Notification Center as targets. The app-scoped Windows history confirms delivery. A native visual check requires opening Notification Center and inspecting the icon on a fresh development Runner completion. |
| Second-launch idempotence | Passed | After exiting the first app, QA reopened the same executable (different process). Both snapshots showed `runner.ico` last-write time `1796661806668807000` ns, the same icon hash, and identical registry values and registry key last-write time `134411354066688070` (100 ns units). See `before-relaunch.json`, `after-relaunch.json` and `relaunch-stdout.log`. |
| Startup test registry isolation | Passed | `cargo test --locked -p runner-app -- startup_bootstrap_prepares_off_thread_without_losing_routes_or_onboarding_1510` exited 0, with 1 passed and 1910 filtered out in the library suite. The populated dev key, values and types, registry key last-write time, icon data and file last-write time matched across the retry. The first invocation exited 101 because Windows locked `target/debug/Runner.exe` while the app was open. The retry ran after both the candidate app and its dev daemon exited. See `startup-isolation.log`, `startup-isolation-retry.log` and `test-retry-registry-{before,after}.json`. |
| Installed build (`com.wycstudios.runner`) | Not applicable to this run | Installer-build sanity remains a manual/nightly check for Jason. |

The first three pi completions did not produce a fresh unread edge. Moving to Runner Settings before completion on a fourth attempt produced the unread edge, with no toast in the app-scoped history. The timed fifth attempt established the relevant ordering and Windows delivery. This adapts the completion trigger from SET-NOTIF-05 and the Settings observation from SET-NOTIF-08 to the icon and registration scope.

Cleanup archived only the disposable pi chat and closed the QA-opened app windows. QA stopped its development daemon, verified the installed Runner and daemon retained their original process IDs, and released the QA lock. Windows Do not disturb remained on. The temporary Snipping Tool delay was restored to No delay. The development icon file and AUMID values remain registered under the dev identity as expected after launch.

## 2026-12-08 visual retry after Do not disturb approval

**Verdict: Incomplete.** The native toast banner passed. The visual check in Notification Center is pending the interactive handoff. The earlier Settings, relaunch and registry-isolation passes still apply to the unchanged reviewed Rust files.

The retry used the same worktree and three reviewed source blobs, with documentation edits only. `make.cmd run` rebuilt Runner 0.21.2 (dev) from the same source, now SHA-256 `0f2addb7fb3a705d42203525ec254a7577a19da6cea5f53217b4c2a486c270d0`, and started `com.wycstudios.runnerd-dev`. The CLI sidecar hash matched the first attempt. The coder's full `cargo test --locked -p runner-app -- --test-threads=4` finished before this retry, exit 0 with 1910 passed and 1 ignored in the library and 29 integration tests passed. Its dev registry snapshot was unchanged. Retry evidence is in `%TEMP%/runner-1559-qa-c49c7517/visual-retry/`.

| Check | Result | Evidence and reason |
| --- | --- | --- |
| Native toast banner icon | Passed | A fresh pi completion became unread at 15:42:44.463 UTC while Windows Settings was foreground and Do not disturb was Off. Screenshots at 15:42:47.444 and 15:42:50.569 showed the green Runner logo on its dark tile in the `pi` / `Finished` banner, with no visible light matte or generic icon. The banner was gone in the next frame. See `windows-toast-banner.png`, `frame-times.json`, `third-status.json` and `third-history.json`. |
| Registry and icon after the banner | Passed | The retry's populated dev key and icon snapshot was byte-identical before launch and after the banner, including both last-write timestamps. See `before-launch.json` and `after-banner-registry.json`. |
| Notification Center icon | Pending | The fresh `pi` / `Finished` entry is in Windows toast history under the dev AUMID. The taskbar and flyout require a manual open for the visual check. |

The first retry enabled the approved Do not disturb exception too early. Windows returned it to On during foreground changes. A second background completion reached the dev AUMID before the toggle. On the passing attempt, QA left the dev chat route and foregrounded Settings at 15:42:05.795 UTC, turned Do not disturb off at 15:42:25.588 UTC, and captured the banner over maximized Settings. QA verified Do not disturb was back On at 15:43:08.002 UTC. The timed capture used a disposable pi 1.3.0 chat (`deepseek/deepseek-v4-pro`, thinking off).

### Scope waiver and cleanup

At 15:57:23 UTC on 2026-12-08, Jason explicitly waived the visual capture of the Notification Center flyout in Runner message `01M9B5ZE43DGAG6Q1YZZFD7W82` after the Windows Settings and banner visuals, idempotence and test isolation passed. Windows toast history confirms dev notification delivery. The flyout icon itself was not visually verified. Jason confirmed that installer-build sanity remains a post-merge/nightly check.

QA archived the retry's disposable pi chat, closed the development Runner and stopped its development daemon. `make.cmd run` exited 0. The installed Runner and daemon retained their original process IDs, and the QA lock reported free. See `chat-archived-state.json`, `processes-after-cleanup.json`, `make-run-exit.txt` and `qa-lock-after-cleanup.txt` in the retry evidence directory.

### Automated checks

All automated checks ran on the same reviewed Rust source blobs (`platform_ui/windows.rs` `f4e77c39`, `platform_ui/mod.rs` `8ae1e6bb`, `startup.rs` `56c9494c`):

- Initial unbounded-parallelism `cargo test --locked -p runner-app` exited `101` (1,882 passed, 28 failed on timeouts/channel-timeout `SendError` under default parallelism, 1 ignored; post-run `HKCU\Software\Classes\AppUserModelId\com.wycstudios.runner-dev` remained unchanged). All 28 timed-out tests passed on rerun under `cargo test --locked -p runner-app --lib -- --test-threads=4` (exit `0`, 28 passed).
- Full single-invocation `cargo test --locked -p runner-app -- --test-threads=4` exited `0` (1,910 passed, 0 failed, 1 ignored in `lib`; 19 passed in `pane_layout`; 4 passed in `terminal_ime`; 6 passed in `text_util`; 1 ignored each in `copilot_runtime_smoke` and `pi_runtime_smoke`). Before and after the run, the populated `HKCU\Software\Classes\AppUserModelId\com.wycstudios.runner-dev` key stayed identical (`DisplayName=Runner`, `IconUri=<dev data dir>\runner.ico`).
- `cargo clippy --locked --workspace --all-targets --profile ci -- -D warnings` exited `0`.
- `cargo clippy --locked -p runner-app --all-targets --features updater --profile ci -- -D warnings` exited `0`.
- `cargo fmt --all --check`, `git diff --check`, and `python3 script/check-guide-translations.py` (21 pages per locale) all exited `0`.
