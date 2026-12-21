# #988 WSL agent execution — Windows QA

Date: 2026-12-18
Candidate: PR #1572, `f0b9dbb2539573d7e641fa1c615085a5cc9e0ccb`
Platform: Windows host through WSL2

## Initial QA result

**Blocked:** this QA session has shell/PowerShell access but no computer-use or
Windows GUI tool. The required checks must be performed through the development
app UI, so no live UI verdicts or screenshots can be produced safely here.

## Environment evidence

- Candidate SHA verified in the assigned checkout: `f0b9dbb2539573d7e641fa1c615085a5cc9e0ccb`.
- `script/qa-lock acquire --timeout 540` acquired the shared lock for this
  mission before inspection; it remains held until cleanup.
- `wsl.exe --status`: default distribution `Ubuntu-22.04`, default version `2`.
- `wsl.exe -l -v`: `Ubuntu-22.04` is `Running`, `docker-desktop` is `Stopped`.
- Required paths exist: `C:\zig\zig-x86_64-windows-0.17.0\zig.exe` and
  `C:\Program Files\LLVM\bin\libclang.dll`.
- WSL login PATH contains `codex`, `claude`, `agy`, and `git`; `pi` was not
  found, so pi checks are additionally blocked by missing CLI configuration.
- The candidate release directory contains `Runner.exe` and
  `runner-agent-cli.exe`; no standalone `runner.exe` sidecar was present.

## Live checks

All selected live checks are **Blocked — no computer-use/GUI access**:

- RT-LIFE-01 / 05 / 07 / 08
- RT-START-01
- MIS-MSG-01 and MIS-DRAFT-01 / 04
- stopped-distro non-waking Settings/Files and Wake & refresh
- graceful process-group stop and external WSL shutdown recovery
- pre-flight diagnostics and native regression
- WS-FILES-01 / WS-CHANGES-13

No development app, settings, chats, missions, distro state, global
configuration, or unrelated sessions were modified.

## 2026-12-18 — Direct Windows desktop retry

User-authorized desktop retry on the same f0b9dbb2 candidate. Built via
make.cmd run, verified target/debug/Runner.exe and runnerd-dev. Used
Simplified Chinese UI, Ubuntu-22.04 and the development sidecar. Local
screenshots are in target/qa1572/*.jpeg and are excluded from Git.

- Pass, Settings cold start. Ubuntu remained stopped after ordinary refresh
  (empty running list). Wake and refresh found Codex 0.178.0 and agy ready,
  Claude Code requiring upgrade and pi absent (discovery, wsl-settings).
- Reproduced, usage. Native Codex showed 69%. WSL removed both the row
  and percentage even with sidebar usage enabled and manual refresh.
  Restoring Windows brought both back (usage-wsl, usage-windows).
- Partial RT-LIFE / RT-START. First two launches correctly rejected a
  missing /tmp fixture after Ubuntu restarted. Recreated the fixture and
  kept Ubuntu running. A dev CLI chat inherited WSL from Settings and
  opened the Linux working directory with spaces and Chinese characters.
  Stopped via CLI, restored Windows preference, clicked Resume. Info still
  showed Ubuntu, original user, host UNC and Linux cwd. No conversation
  key existed, so this verified process restart only (session, resume, info).
  Explicit --target wsl mapped a Windows directory to /mnt/d with Chinese
  and spaces intact (drive).
- Pass for selected WS-FILES-01 / WS-CHANGES-13 steps. Opened the Linux
  repository via UNC. Files marked sample.txt modified. Changes displayed
  its +1 diff, then automatically updated to +2 and added untracked new.txt
  (+1) after external writes (files, diff, refresh-later).
- No model prompts or CLI UI interactions. First-turn delivery, transcript
  continuation, mixed missions, other agent sessions, forced shutdown,
  WSL1, disabled interop and remaining Git cases remain unverified.
- Archived both test chats, restored Windows preference, removed fixtures,
  closed the dev app, stopped its daemon and verified the QA lock was free.

## 2026-12-18 — WSL usage implementation, local working tree

Based on f0b9dbb2 with uncommitted changes. Windows, Simplified Chinese,
Ubuntu-22.04. Direct desktop retry authorized by the user. The initial
development settings for all three agents were Windows. Screenshots are
local JPEG files in target/qa1572.

- Pass, Codex environment isolation. Windows showed 70% weekly. After
  selecting WSL2 and clicking Wake & refresh, Linux Codex returned 3%
  for 43200 minutes. The first build left a dash in the footer
  (new-wsl-usage.jpeg). Added a 30-day fallback when weekly limits are
  absent and verified the rebuilt footer, popover and Settings all show
  3% with the 30-day window (usage-popover.jpeg, usage-restart.jpeg).
- Pass, non-waking cache. After Ubuntu stopped naturally, a usage refresh
  retained the reading. Restarting both development processes restored it.
  The running distribution list remained empty after opening the popover.
- Pass for Linux-only detection and signed-out handling. Claude Code and
  Antigravity appeared beside Codex with sign-in prompts (usage-three.jpeg).
  Signed-in readings for these two remain unverified. Claude Code 2.1.42
  also showed the minimum-version warning. No login or upgrade performed.
- Pass, return to native. Restored all three preferences to Windows and
  confirmed only native Codex remained with its weekly value
  (native-restored.jpeg). Closed the debug app, stopped runnerd-dev and
  verified that the QA lock was free.
- Initial daemon compilation failed on a missing Runtime qualification.
  Corrected it and passed 53 usage tests. The first full desktop run
  reported seven worktree failures and one theme failure. Stopped it for
  excessive load. The machine also displayed a CPU temperature warning.
  Retried the usage tests, worktree group and affected theme test with two
  threads. All 44 passed, including all eight earlier failures. This was a
  scoped retry, with 2018 other library tests filtered out.
- Final checks passed for 53 daemon usage tests, workspace Clippy with warnings denied, formatting, diff whitespace and bilingual guide validation.

## 2026-12-18 — Local review after rebase

Base candidate `e0af21d5` plus local changes. Targeted checks cover drive-root
translation, default-user discovery and quota isolation, and private staging
before the launch or fork bootstrap runs.

- On Ubuntu-22.04, the Windows debug CLI ran through WSL interop. The initial
  `session start` command was invalid. Both `chat start --help` and
  `mission add-role --help` listed the native and WSL choices.
  `wslpath` preserved a directory name containing Chinese text and a space.
- Ran the staging shell snippet from the Windows implementation under WSL
  in a fresh temporary directory. The initial harness failed to decode the
  Rust source using GBK. With UTF-8, both a new directory and an existing
  0755 directory ended at 0700, a symlink was refused, and cleanup succeeded.
- The development daemon was offline, so no Runner QA role was available for
  a fresh desktop run. The earlier GUI results apply to the earlier candidate.
  Still to verify live are the quota display across default-user changes and
  actual WSL chat launch, resume and Codex fork after the staging change.
  Codex, Claude Code and Antigravity were on the login PATH. pi was absent.
- Final scoped rerun with two test threads passed all 93 selected tests
  (10 core, 76 daemon, 1 terminal, 3 CLI and 3 desktop). Workspace Clippy
  with all targets and warnings denied, rustfmt and diff checks passed.

## 2026-12-18 — Agent installation controls

Local changes on `d62ef978`, built with `make.cmd build` and tested in
`target/debug/Runner.exe` with Simplified Chinese and Ubuntu-22.04.

- The agent list identified Windows as the installation target. GitHub
  Copilot CLI showed Windows-only support on its detail page.
- Switched missing pi from Windows to WSL2. The Windows installation action
  disappeared from the list. Reopening the page retained WSL2. The guide,
  manual Linux steps and refresh action were visible. Clicking the disabled
  install button did not start a task. No agent was installed or launched.
- Restored Windows and verified the native command and button returned.
  Local evidence under `target/qa1572/` includes `install-wsl-disabled.jpeg`
  and `install-windows-restored.jpeg`. Closed the dev window, stopped the
  dev daemon and released the QA lock. The existing release app stayed open.
- All 50 Agents settings tests passed, including a failed Windows task
  followed by WSL selection. Workspace Clippy and guide checks passed.

## 2026-12-18 — WSL2 review follow-up

Local changes on `e95ac3b7`, Windows development build, Ubuntu-22.04.

- Ran the teardown script from the candidate with `wsl.exe --exec` against
  two isolated test process groups. The first exited on HUP. The second
  ignored HUP and exited on KILL after the 600 ms grace period.
- In a temporary Linux Git repository, `git ls-files -z` returned the exact
  requested filename for `O'Brien.txt`, `src-$HOME.txt` and `a b.txt`.
- With Ubuntu already running, **Wake & refresh** returned all four statuses
  within 4.35 seconds. The deadline and out-of-order responses were covered
  by unit tests. No running distribution was stopped to simulate cold boot.
- In the development app, changed missing pi from Windows to WSL2. The
  wizard hid the Windows installer and command. Clicking the disabled WSL2
  button started no task. The first Chinese hint truncated the distribution
  name. Rebuilt with shorter copy and verified the full Ubuntu-22.04 hint
  and guide after restart. Restored Windows and verified the native command
  returned. No agent was installed and no chats were started. Shut down
  the test app and its daemon and released the QA lock.
- Evidence in `target/qa1572/` includes `review5-wake.jpeg`,
  `review5-wizard-final.jpeg` and `review5-restored.jpeg`.
- Passed 10 core, 80 daemon and 1 terminal tests, including user-scoped
  cache keys and late model replies. The Linux default user was unchanged.
- Two desktop runs with two test threads exited with Windows `0xc0000409`
  at different points. Both native and WSL2 installation tests passed
  together in isolation.
  A single-threaded retry with a backtrace exposed the cause. A real
  `wsl-status-refresh-Ubuntu-22.04` thread emitted `runtime/changed` and
  woke GPUI's deterministic scheduler outside its test thread. Test cores
  now use an isolated discovery service. Explicit WSL2 fixtures still
  supply the wizard and settings probes. The production service is unchanged
  by this test isolation.
- After isolation the original two-thread desktop run passed all 71 cases.
  The affected telemetry/skip test and the new WSL2 wizard test passed all
  20 nextest stress iterations each. The 91 backend and terminal checks,
  workspace Clippy with warnings denied, formatting, guide parity and diff
  checks passed on the final changes.

## 2026-12-21 — PR #1774 Windows 11 live QA (`ed849611`)

**Verdict: Fail.** Tested `ed849611d1e99c2da8ccca5efe39d8b3ae3afb77` in Runner 0.22.2 (dev) on Windows 11 Pro x64 build 26300 (Chinese OS display language) with Ubuntu on WSL 3.0.5.0 (Linux 6.18.58.1, Git 2.34.1). Native runtime inventory was Codex 0.179.0, Claude Code 2.1.351, Antigravity CLI 1.5.26, and pi 1.3.0. Local evidence stored outside Git under `runner-988-win-qa-20261221-220045/evidence/`.

| Check | Result | Evidence |
| --- | --- | --- |
| 1. Discovery and usage | Blocked in part | Settings Refresh, Files, Changes, Windows folder selection, usage refresh, and pointer movement over a WSL path left Ubuntu stopped. Wake & refresh started Ubuntu and detected the missing/outdated Linux tools. Windows Codex usage disappeared under WSL2 and returned when restored to Windows. Runner Light rendered the discovery card. Signed-in Linux runtimes were required for WSL LKG usage. |
| 2. Four WSL runtimes | Blocked | Ubuntu Codex, Antigravity CLI, and Linux pi were missing; Claude Code was 2.0.25 (below 2.1.295 minimum). A controlled executable verified Windows and Linux directories with spaces and CJK characters, pinned WSL2 Resume, Info, `TERM_PROGRAM=ghostty`, unset `TERM_PROGRAM_VERSION`, and `bootstrap.sh` self-unlink. |
| 3. Mixed mission | Fail | Native Codex and a controlled WSL role exchanged readable file and image attachments via the bundled CLI. The WSL slot stayed pinned after UI Restart slot with Codex defaulted to Windows. Fresh preflight isolated a missing WSL command while Windows resumed. With a warm probe (1.83 s after restart), `runner mission resume` exited 0 reporting both slots running, then the WSL slot crashed with exit 127 while Windows stayed running (`crates/runner-daemon/src/wsl/mod.rs:1936`, Decision 7). |
| 4. WSL Files, Changes, worktrees and shell | Pass | Saved WSL root showed Wake controls in Files and Changes while Ubuntu stayed stopped. Wake WSL2 loaded both views; external edits refreshed Linux Git diff and statuses. `.worktrees/Foo` and `.worktrees/foo` coexisted and were removed independently. PowerShell started on the Windows project while Ubuntu was stopped. |
| 5. WSL stop and recovery | Blocked in part | Controlled HUP and KILL cases stopped in 0.29 s and 3.29 s; target process groups disappeared and an unrelated sleep survived. Exit 42 with Ubuntu running showed the ordinary error state. Unrelated interactive WSL activity left external termination and recovery open. |
| 6. Windows native regression | Pass | Two separate native Files views refreshed during terminal input; the Git view kept updating after the non-Git view closed. Native Codex stopped in 0.12 s and resumed with the same key and marker. Launcher, Add role, and the pane header retained native controls. |
| 7. Fail-closed diagnostics | Pass | Fresh launches for missing Codex/Antigravity and below-minimum Claude Code returned actionable WSL errors, including when inheriting WSL2 from Settings. |

QA sessions and mission were archived/closed, development preferences and trust entries were restored, owned development processes exited, and `qa-lock` was released.

## 2026-12-21 — PR #1774 Windows 11 retest after preflight fix & Linux CLI setup

**Verdict: Fail (Antigravity WSL quota).** Tested reviewed three-file preflight fix over `ed849611d1e99c2da8ccca5efe39d8b3ae3afb77` (committed in `c7efab46`) on Runner 0.22.2 (dev), Windows 11 Pro x64 build 26300, Ubuntu WSL2 3.0.5.0 with Codex 0.179.0, Claude Code 2.1.353, Antigravity CLI 1.6.1, and pi 1.10.0 on the normal Linux login PATH. Local evidence stored outside Git under `runner-988-win-retest-20261221-225832/evidence/`.

| Check | Result | Evidence |
| --- | --- | --- |
| Mixed mission Resume, missing WSL executable (warm & expired probe) | Pass | Exit 1 at 5.15 s and 31.59 s after seeding. Both named the Ubuntu WSL slot and install guidance, returned only the resumed Windows slot ID, kept WSL stopped with spawn count unchanged, and never produced exit 127. |
| Warm same-path WSL downgrade, restore, and pinned Restart/Resume | Pass | Fixture downgraded from 0.179.0 to 0.100.0 failed closed at 0.53 s with exit 1, 0.164.0 minimum, and Ubuntu upgrade guidance while Windows resumed. After restoration, the original WSL slot restarted and resumed pinned on Ubuntu. |
| RT-LIFE-01 / 05 / 07 / 08 (all 4 real WSL runtimes) | Pass | Codex 0.179.0, Claude Code 2.1.353 (DeepSeek Flash), Antigravity 1.6.1, and pi 1.10.0 (DeepSeek Flash) completed turns (`Working` → `Idle`), Escape cancel to `Idle`, blind recall with matching marker and conversation key across Stop/Resume, and `/new` or `/clear` rekeying. |
| Codex Fork through daemon API | Pass | WSL fork received a new native key, stayed on Ubuntu in the original Linux working directory, and recalled the original marker. Title-menu UI click remained blocked with the desktop pipe. |
| RT-START-01 (unattended startup in fresh working directories) | Pass | Four single-slot peer crews appended one line and replied with the expected ACK without typing, trust acceptance, or resend, including a 7,220-byte multiline goal in a Windows-drive path with spaces/CJK, two native Linux paths, and an Antigravity linked WSL Git worktree with spaces/CJK. |
| MIS-MSG-01 (live mixed Windows + WSL attachment routing) | Pass (tested exchange) | Real WSL pi slot fetched a Windows text file and PNG through the managed shim, verified both, and posted the marker back to native Codex. Full runtime/state matrix not run. |
| MIS-DRAFT-01 / 04 (selected live pi hold and release) | Pass (tested cases) | Draft held before submit and while `x` sat in the composer for 8.8 s; Backspace released one read and ACK. `/reload` kept the conversation key; Stop/Resume kept Ubuntu and the key, and the next notice produced one read and ACK. |
| WSL Codex usage (warm refresh & persisted LKG) | Pass | Usage returned a weekly window and stored it in the dev DB WSL quota record keyed to Ubuntu. Cold replay and UI display remained blocked. |
| WSL Antigravity quota | Fail | Repeatedly reported `SignIn` with no quota/LKG even though signed-in Ubuntu `agy 1.6.1` returned `SUCCESS` (2 groups, 4 buckets) on `agy -p /usage --output-format json` and exit 0 on `agy login --status`; legacy `AGY_CLI_CDE_AUTH_ACTION=check` exited 1 on unified OAuth storage. |
| WSL Claude Code OAuth quota | Not applicable | Waived by Jason for Windows QA (Claude Code turns passed via DeepSeek API; fixture had no Anthropic OAuth access token). |
| Ubuntu stopped / passive discovery / Files / usage LKG / terminate & recovery | Blocked | Non-QA interactive login and services kept Ubuntu running throughout the retest. |
| Desktop-only UI checks (Settings, Title Info, links/paste/drop, Files/Changes, relaunch) | Blocked | Windows computer-use native pipe was unavailable from both tool surfaces during the retest. |

QA built cleanly with `.\make.cmd build` (22.33 s) and `git diff --check`, cleaned up all test chats/missions/roles/crews, restored development preferences and QA trust entries, stopped dev app/daemon, and released `qa-lock`.

## 2026-12-21 — PR #1774 targeted Windows retest for Antigravity 1.6.1 WSL quota (`c7efab46`)

**Verdict: Incomplete (executed quota checks passed; desktop and stopped-distro checks remain blocked).** Tested the clean-reviewed five-file diff over `ed849611d1e99c2da8ccca5efe39d8b3ae3afb77` (committed as `c7efab462f5294c8f0385123a36b44892b016ebc`) on Runner 0.22.2 (dev), Windows 11 Pro x64 build 26300, Ubuntu WSL2 3.0.5.0, Ubuntu Antigravity CLI 1.6.1, Windows Antigravity CLI 1.5.26. Local evidence stored outside Git under `runner-988-win-agy-retest-20261221-233236/evidence/`.

| Check | Result | Evidence |
| --- | --- | --- |
| Signed-in Ubuntu `agy 1.6.1` usage and manual refreshes | Pass | With Antigravity set to WSL2, three manual refreshes (two initial plus one after switching back from Windows) completed with no `SignIn` or error. All three Runner readings matched direct `agy -p /usage --output-format json` across 2 groups, 4 windows, percentages, and reset times. |
| WSL LKG partition and Windows ↔ WSL2 isolation | Pass | Read-only dev DB inspection confirmed a WSL quota entry keyed to Ubuntu and its default Linux user. Native Windows refresh advanced only native LKG; switching back to WSL2 immediately surfaced the saved Ubuntu reading before refreshing; the third Ubuntu refresh updated only WSL LKG and preserved native. Restored baseline Windows preference. |
| No browser, terminal, or TUI popup during refresh | Blocked | Windows computer-use native pipe was unavailable and CIM process-creation tracing was denied; desktop visual observation across refreshes remains pending. |
| Passive usage with Ubuntu stopped and explicit Wake & refresh | Blocked | Unrelated interactive Ubuntu login/services kept Ubuntu running; cold LKG retention and wake update remain pending a stopped-distro window. |
| Other #988 desktop & forced-stop checks | Blocked | Retains prior run's desktop UI, WSL links/paste/drop, Files/Changes on final build, relaunch, and forced-stop interruption gaps. |
| Claude Code OAuth quota | Not applicable | Waived by Jason for Windows QA. |

Automated validation on `c7efab46`: `cargo fmt --all -- --check`, `git diff --check`, `runner-daemon` `antigravity::usage` (19/19), `wsl` (62/62), `version_gate` (5/5), `mission_resume` (13/13), `golden` (5/5), 20/20 `cargo nextest run --stress-count 20` on `wsl_cli_probe_uses_login_status_for_1_5_28_plus_and_legacy_cde_check_for_older`, and `cargo clippy --locked --workspace --all-targets --profile ci -- -D warnings` all passed. QA independently ran `.\make.cmd build` (18.40 s) and `git diff --check`, restored the Windows preference, stopped dev app/daemon, and released `qa-lock`. PR #1774 retains `needs-live-test` and draft status.
