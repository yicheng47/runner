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
