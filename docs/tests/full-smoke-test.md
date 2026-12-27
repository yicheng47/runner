# Full smoke test procedure

Use this procedure when Jason asks for a complete live smoke test before a major refactor or important release. Select the cases from the [live regression suite](regression/README.md): active `smoke` rows for release smoke, or all active rows for a complete regression after a major refactor. Exercise the selected runtimes through real Runner terminals, following the local computer-use runtime policy below. Add feature-specific checks when the change affects them. List the required runtimes and platforms before starting; an unavailable required account, CLI or machine is a blocked check, not a pass. The suite includes terminal, workspace, mission, daemon, Settings and CLI cases as well as runtimes. Installation/update and other specialized checks need their stated authorized fixtures. Automated CI remains separate evidence.

Ordinary feature QA follows [Test Scope](../../AGENTS.md#test-scope): test changed behavior and directly affected regressions, with broader coverage for major changes or an explicit request. Feature plans may reuse this procedure's candidate identity, isolation, native control, evidence and cleanup sections without adopting its full runtime or mission matrix. Apply only setup steps needed by the selected checks and authorized fixtures; a shell-only layout check does not require agent accounts or runtime startup missions.

The first run is recorded in [#777 runtime adapter smoke](archive/777-runtime-adapter-smoke.md). Its findings informed the canonical-path setup and use of a single lead slot for startup checks below.

## Scope and setup

1. Live testing in the development app is authorized standing ([Test Scope](../../AGENTS.md#test-scope)): use the existing agent accounts and write test conversation history without asking again, and expect the development app's saved chats to resume when its daemon starts. Do not change authentication, global agent configuration or permission settings to make a test pass.
2. Check repository status and branch, and record the candidate commit, dirty diff if any, app build, OS and CLI versions. Build from the authorized checkout. Run the normal relevant tests and CI first, and keep that evidence separate from live results.
3. Start the development app with `env -u NO_COLOR make run` on macOS or `.\make.cmd run` on Windows with `NO_COLOR` omitted from the child process environment. Agent hosts can set `NO_COLOR=1`; inheriting it makes child agent terminals monochrome even with `TERM=xterm-256color` and `COLORTERM=truecolor`. Remove it only for this launch, preserve global settings, and verify colors in a native terminal screenshot. Identify the exact app executable/window before sending input. Use the development CLI from its absolute path; a bare `runner` can address the installed app. Verify `status --json` reports the development namespace/daemon endpoint. Never open Runner's SQLite database directly or operate pre-existing chats or missions.
4. Bind computer use to the development app, then verify a harmless action such as opening and dismissing New tab. If native app control is unavailable, report that limitation and continue only the checks the CLI can prove. A CLI-created chat is not proof that its terminal rendered or accepted input.
5. Create a new scratch root and an evidence directory outside the repository. Use a different child directory for each runtime and each startup mission. Resolve paths before passing `--cwd`: on macOS `/tmp` resolves to `/private/tmp`, and different spellings can break conversation lookup. Keep a ledger of every test session, mission, role and crew ID.
6. Discover supported commands and model/effort choices through the version-matched CLI guide and `--help`. Choose an inexpensive available model and explicit effort where supported, strictly obeying the [DeepSeek-only backend rule](#computer-use-test-runtimes) for third-party multi-provider tools (`pi`, `opencode`, and similar harnesses — never Claude or Gemini models). Record existing permission mode and user extensions as test conditions; do not silently disable them.

### Computer-use test runtimes

Local live tests may use Claude Code again (Jason, 2026-10-29); the Codex, Grok and pi-only restriction of 2026-10-16 is lifted.

**Hard rule — DeepSeek-only backend for multi-provider tools (Jason, 2026-12-05):** third-party bring-your-own-provider / multi-provider harnesses such as `pi` and `opencode` must **never** use Claude (Anthropic) or Gemini (Google) models in any live test, and must use **DeepSeek only** as their backend. This eliminates the risk of automatically triggering Anthropic's or Google's anti-proxy / third-party-harness policies on Jason's accounts. Before launching a session or sending a turn in `pi`, `opencode`, or any similar multi-provider tool, confirm the effective provider is DeepSeek (or pass an explicit `deepseek/...` model override) — including when selecting an inexpensive model or exercising model-override or model-switch checks. Never pick `anthropic/*`, `claude-*`, `google/*`, `google-gemini-cli/*`, `google-antigravity/*`, `gemini-*`, or any non-DeepSeek provider in these tools. If DeepSeek is unavailable, out of balance, or unconfigured for the tool, record the check as `Blocked` rather than falling back to Claude, Gemini, or another backend, and do not modify provider authentication or global defaults to work around it. First-party CLIs (`claude` / Claude Code for Claude models, `agy` / Antigravity CLI for Gemini models) remain unaffected.

### Agent configuration isolation

Live tests reuse Jason's own agent accounts and configuration; they need no separate test accounts or private configuration directories (Jason, 2026-11-20). Claude Code runs on the same account the installed Runner uses, which has more usage than the native `~/.claude` sign-in: if the development app's active Claude Code account differs, select that account in **Settings → Agents → Claude Code → Accounts** for the run and restore the previous selection at cleanup. pi runs with its normal `~/.pi/agent` configuration and DeepSeek sign-in, without a private `PI_CODING_AGENT_DIR` or copied credentials; under the [hard backend rule above](#computer-use-test-runtimes), `pi`, `opencode`, and similar multi-provider tools must use DeepSeek only and never Claude or Gemini models. An agent's own startup bookkeeping, such as pi saving `lastChangelogVersion` or migrating its `settings.json`, is acceptable. Do not otherwise change authentication, global settings or permission modes to make a test pass; the trust entries below are the pre-approved exceptions. The private-account rule this replaces came from the [2026-10-06 Windows regression record](archive/2026-10-06-pc-full-regression.md).

Codex trust entries for the run's own folders are pre-approved (Jason, 2026-10-13). When Runner starts Codex in a folder, it writes `projects.<folder>.trust_level = "trusted"` to `~/.codex/config.toml`. In an authorized live run, that entry is approved in advance for every disposable folder under the run's scratch root, so do not stop to ask before it is written. Capture the config file before the first launch, keep each folder's canonical path in the ledger, and at cleanup remove only those entries and record a before-and-after diff showing nothing else changed. Any other change to an agent's global configuration still needs Jason's approval.

Claude Code trust for the run's own folders is pre-approved too (Jason, 2026-10-29). When Runner starts Claude Code in a folder, it writes `projects.<root>.hasTrustDialogAccepted = true` to the session account's `$CLAUDE_CONFIG_DIR/.claude.json`, or `~/.claude.json` when no config directory is set. The root is the canonical git repository root (the main repository for linked worktrees), or the folder's realpath outside git; home and filesystem roots are refused. In an authorized live run, that entry is approved in advance for every disposable folder under the run's scratch root. Capture each affected config before the first launch, keep each folder's canonical trust root and account config path in the ledger, and at cleanup remove only those folders' `projects` entries. Fresh-folder startup checks must proceed without accepting a trust prompt. Claude Code rewrites other keys in that file on every start, so the before-and-after diff covers the `projects` map and must show only the run's own entries.

Example macOS setup, after verifying the development app:

```sh
smoke_cli="$HOME/Library/Application Support/com.wycstudios.runner-dev/bin/runner"
"$smoke_cli" status --json
"$smoke_cli" help agents
smoke_root=$(mktemp -d /tmp/runner-smoke.XXXXXX)
smoke_root=$(cd "$smoke_root" && pwd -P)
mkdir "$smoke_root/codex" "$smoke_root/claude-code" "$smoke_root/antigravity" "$smoke_root/copilot" "$smoke_root/pi"
```

On Windows, resolve the development CLI and scratch paths on that machine, use native PowerShell commands with exit-code checks, and follow [Local Windows development](../arch/windows.md#local-windows-development). Do not reuse a Mac path. Windows CI does not replace a native Windows smoke run.

### macOS native control of the debug executable

Computer use rejects the bare `target/debug/Runner` executable as an invalid app, so drive the development build through a temporary `.app` wrapper with a distinct bundle ID. Build with `make run` first, then stop only the development process started by this test before launching the wrapper. If a development app was already running before the test, obtain authorization before stopping it.

Create the wrapper under the run's canonical scratch root. Copy both the app executable and CLI sidecar from this worktree, and verify the app copy is byte-identical:

```sh
smoke_bundle="$smoke_root/Runner Smoke Dev.app"
mkdir -p "$smoke_bundle/Contents/MacOS"
cp target/debug/Runner "$smoke_bundle/Contents/MacOS/Runner"
cp target/debug/runner-agent-cli "$smoke_bundle/Contents/MacOS/runner-agent-cli"
cat > "$smoke_bundle/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Runner</string>
<key>CFBundleIdentifier</key><string>com.wycstudios.runner.smoke-dev</string>
<key>CFBundleName</key><string>Runner Smoke Dev</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
cmp target/debug/Runner "$smoke_bundle/Contents/MacOS/Runner"
cmp target/debug/runner-agent-cli "$smoke_bundle/Contents/MacOS/runner-agent-cli"
shasum -a 256 target/debug/Runner "$smoke_bundle/Contents/MacOS/Runner"
env -u NO_COLOR "$smoke_bundle/Contents/MacOS/Runner"
```

The source CLI is `runner-agent-cli`; Runner installs it as `runner` in development app data. On a case-insensitive macOS filesystem, `target/debug/runner` resolves to the `Runner` app executable and must not be used as the CLI sidecar source.

Preserve any recording environment variables on the wrapper launch, such as `RUNNER_RECORD_INPUT_FIXTURE`, using an absolute scratch path prefix. Also omit `NO_COLOR` from a programmatically constructed child environment; changing `TERM` or `COLORTERM` alone does not restore colors. When launching from a crew session, unset `RUNNER_CREW_ID`, `RUNNER_MISSION_ID`, `RUNNER_HANDLE` and `RUNNER_EVENT_LOG` for the wrapper and external development CLI commands so they do not inherit the implementation mission's identity. Bind computer use to the full `.app` path or its distinct bundle ID, verify its window, and confirm the absolute development CLI still reports `com.wycstudios.runner-dev/runnerd.sock`. Keep only one QA wrapper running: selecting or querying a closed macOS app through computer use can relaunch it, so retire old app bindings when switching builds and verify process inventory without querying a closed app. Select the app by bundle ID and click the composer before each keyboard action, then verify the typed text or recorder input events before proceeding. Debug app-data selection depends on the build, so the distinct bundle ID does not create another data namespace. Record the wrapper path, hash comparison and endpoint in the test evidence. Quit only this wrapper during cleanup, then unregister it from LaunchServices (`/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -u "$smoke_bundle"`) so later runs do not find stale Runner apps; keep its files with the evidence until the candidate's pull request merges.

### Drags and resizes

Codex computer use's `drag()` returns without an error but never starts a drag in the app: GPUI begins a drag only on macOS left-mouse-dragged events, and Codex sends its input to the app in the background (#748, run 5; [openai/codex#45198](https://github.com/openai/codex/issues/45198) reports the same). For sidebar drags, drop zones and resize handles, use the shared `mac-drag` skill's script, `~/repos/yicheng47/memory/skills/mac-drag/scripts/drag.js` (also installed as `~/.codex/skills/mac-drag/`, `~/.claude/skills/mac-drag/`; read its `SKILL.md`), which posts mouse-down, a run of dragged events and mouse-up at the system level with `osascript -l JavaScript`, so no tool is installed. Pass `--app <bundle ID or name>` (`--window` still works) for coordinates relative to the wrapper's front window, `--scale 2` for Retina screenshot pixels, and `--report-window` when a check needs the window's before/after frame. It moves the real cursor and brings the app to the front, so run it only while holding exclusive control of the machine. Validate it once per run: `--dry-run`, then `--move-only` onto a known row with its hover highlight confirmed in a screenshot, then a sidebar resize whose new width is visible. Rows shift while a drag is in progress and after each link or unlink, so measure again before every drag, and take a screenshot during a long `--hold-ms` to confirm the drop marker before release. Record these as real-cursor drags, not computer use.

### Browser approval for remote-access tests

Runner's Sign in action opens the OS default browser, which may be Arc on macOS or Chrome on Windows. Use **Chrome on macOS** and **Microsoft Edge on Windows** (Jason, 2026-12-27) for QA browser interactions unless Jason specifies another browser, and leave the OS default-browser preference and personal browser untouched. Record the automatic launch separately from the browser QA controls; manually opening the approval page in Chrome or Edge does not prove Runner opened that browser.

When enrollment is only a fixture prerequisite and browser-launch behavior is outside the selected check, run the candidate development CLI's `remote login`, which enrolls with the hosted relay by default, in an interactive terminal outside the agent session. Do not use a local relay service. This command does not open a browser. In the QA browser (Chrome on macOS, Microsoft Edge on Windows), open the signed-in Runner account's Add host dialog, enter the code, compare the fingerprint, approve, then confirm the account in the terminal. Record this as CLI fixture setup, separately from native Sign in coverage.

Prefer the Add host dialog over typing an approval URL. If a URL is needed, paste or set the complete URL and verify its exact origin and path in the address bar before pressing Return. Native key-by-key typing can drop punctuation and turn a URL into an external search; never submit enrollment codes to a search engine. If navigation is misdirected, cancel that enrollment and preserve the incident in the evidence before using a fresh code.

### Same-Mac two-host relay fixture (macOS)

macOS live checks of remote access run on this fixture (Jason, 2026-11-18); Windows runs on the [same-PC two-host relay fixture](#same-pc-two-host-relay-fixture-windows) below. Neither needs a local relay service or a second computer, so QA does not wait for either one. macOS QA has standing authorization (Jason, 2026-11-13) to test remote access through two isolated candidate instances on the same Mac, using the hosted relay and Chrome's existing signed-in Runner account, strictly confined to disposable enrollments and private `HOME` directories:

1. **Private `HOME` wrappers.** Create two temporary `.app` wrappers with distinct bundle IDs (for example `com.wycstudios.runner.<run>-host` and `...-<run>-client`) and short private `HOME` directories directly under `/private/tmp/` (keeping `<HOME>/Library/Application Support/com.wycstudios.runner-dev/runnerd.sock` under the macOS Unix domain socket length limit). Copy byte-identical candidate `Runner` and `runner-agent-cli` binaries into both wrappers and launch each with `HOME=<private-home>` and inherited `NO_COLOR` / `RUNNER_*` agent variables cleared so neither instance touches the user's normal `runner-dev` or installed namespaces.
2. **Enrollment via Chrome.** Record the baseline computer list in Chrome first. Sign in / enroll both disposable instances cleanly, compare each browser prompt's code and fingerprint against the matching private wrapper before approving, and pair only `Client -> Host` with a run-owned disposable PIN (never modify, open, pair, revoke, or forget pre-existing computers on the account).
3. **Inspection and repaint.** Run per-instance CLI checks with each instance's private `HOME` (against its private `runnerd.sock`), and raise occluded GPUI windows before screenshotting so captures reflect current frames rather than stale background surfaces. Explicitly disclose in the QA record that both ends ran the same candidate build on one Mac through the real relay (not physical two-machine or Windows/Linux coverage).
4. **Teardown to baseline.** Stop/archive only QA-created sessions and missions, revoke the disposable Client pairing on Host, forget Host on Client, remove both temporary enrollments with each private CLI (`runner remote logout`), confirm Chrome's computer list returns to its exact pre-run baseline, close only run-created Chrome tabs, quit both wrappers natively, stop both private daemons (`runner daemon stop`), unregister both wrappers via `lsregister -u`, verify no private process survives, and release `script/qa-lock`.

### Same-PC two-host relay fixture (Windows)

Windows live checks of remote access run on one Windows PC using two isolated debug instances driven by `RUNNER_DEV_DATA_DIR` (#1878), the hosted relay, and Microsoft Edge's signed-in Runner account — needing no local relay service and no second computer:

1. **Shared QA lock and candidate build.** Acquire the shared QA lock via `uv run python script\qa-lock acquire --timeout 540` (`python` on Windows may point to the Microsoft Store alias, while `uv` works and is skipped by `qa-lock`). Build from the authorized checkout with `.\make.cmd build` and record `Get-FileHash -Algorithm SHA256` for `target\debug\Runner.exe` and `target\debug\runner-agent-cli.exe` (and installed sidecar copies once launched). Keep installed Runner / Nightly processes and data untouched.
2. **Private `RUNNER_DEV_DATA_DIR` profiles.** Create two distinct absolute local profile directories under `%TEMP%` (for example `<scratch>\host` and `<scratch>\client`). Launch two `target\debug\Runner.exe` instances with `RUNNER_DEV_DATA_DIR` set to each directory and `NO_COLOR` plus any inherited `RUNNER_*` agent variables (`RUNNER_CREW_ID`, `RUNNER_MISSION_ID`, `RUNNER_HANDLE`, `RUNNER_EVENT_LOG`, `RUNNER_SESSION_ID`, `RUNNER_SESSION_CLI`, `RUNNER_HOOK_*`) cleared. Leaving `%APPDATA%`, `%LOCALAPPDATA%`, and `%USERPROFILE%` untouched preserves installed Windows agent discovery (`%APPDATA%\npm`, `~/.codex`, `~/.claude`, `~/.pi`). Each debug instance scopes its daemon/MCP named pipes (`\\.\pipe\com.wycstudios.runnerd-dev-<hash>` / `\\.\pipe\com.wycstudios.runner-dev-<hash>`), single-instance mutex/activation pipe (`com.wycstudios.runner-dev-<hash>`), and per-root remote secret files (`remote-identity.json`, `remote-client-keys.json`, `remote-credential-<sha256>.json`), skips `HKCU\Software\Classes\AppUserModelId\com.wycstudios.runner-dev` toast icon registration, and leaves Windows Credential Manager (`cmdkey /list`) untouched.
3. **Enrollment and pairing via Microsoft Edge.** Record Microsoft Edge's baseline computer list first; leave Chrome and the OS default browser untouched. Enroll both disposable Windows instances via Edge's Add host dialog after verifying each code and fingerprint against the matching private instance, and pair only `Client -> Host` with a disposable PIN (never modify, open, pair, revoke, or forget pre-existing computers on the account). Run per-instance CLI commands with each instance's `RUNNER_DEV_DATA_DIR` set and inherited `RUNNER_SESSION_CLI` (plus other inherited `RUNNER_*` agent variables) cleared — `runner` hands off to `RUNNER_SESSION_CLI` before resolving `RUNNER_DEV_DATA_DIR` — against its private sidecar (`<RUNNER_DEV_DATA_DIR>\bin\runner.exe`). Explicitly disclose in the QA record that both ends ran the same candidate build on one Windows PC through the real relay.
4. **Teardown to baseline.** Stop/archive only QA-created sessions and missions, revoke the disposable Client pairing on Host, forget Host on Client, remove both temporary enrollments via each private CLI (`runner remote logout`), confirm Edge's computer list matches its exact pre-run baseline, close only run-created Edge tabs, quit both dev windows, stop both private daemons (`runner daemon stop`), verify zero private processes survive and installed Runner/Nightly PIDs are untouched, and release the lock with `uv run python script\qa-lock release`.

## Direct-chat execution

Run the selected [runtime cases](regression/runtimes.md), including `RT-LIFE-01` through `RT-LIFE-09` for the lifecycle core. Their actions, expected outcomes and required evidence are maintained in the suite. Complete each applicable case once per required runtime. Use a unique marker such as `SMOKE-<run>-<runtime>-ORIGINAL`, and a different `...-NEW` marker after clearing. Stop repeating passed checks unless the candidate changes or a specific failure needs a targeted retry.

Create a runtime-only chat with explicit overrides:

```sh
"$smoke_cli" session start --runtime codex --model <available-model> --effort <supported-effort> --cwd "$smoke_root/codex" --json
"$smoke_cli" session show <session-id> --json
```

Open that exact chat in the development UI; chat creation can return before the process is spawned. Use computer use for terminal input and screenshots, and the CLI for state capture. After a process resume, click the visible terminal input before typing because focus can be lost. Inspect the fresh UI state after actions. If paste does not work, use the computer-use typing API; do not replace UI input with a private PTY or database write.

## Mission startup in a fresh folder

For `RT-START-01` in [runtimes.md](regression/runtimes.md#lifecycle-core), use one test role and a **single-slot crew whose slot is lead** for each runtime's startup check. Worker startup behavior can intentionally wait for lead instructions; a multi-runtime crew is therefore not a reliable test that every slot executes the mission goal automatically. Give the test role a bounded prompt: perform only the smoke goal, inspect no repositories, send no messages, launch no agents and change no settings.

Create the role/crew using the development CLI's (`"$smoke_cli"`) `role create`, `crew create`, `crew add` and `crew lead` commands, checking `--help` for their flags. `crew add` takes a role handle, not its opaque role ID. Use test-specific names and preserve the returned IDs. These are temporary smoke configurations, not implementation crews working on the repository.

Write a goal file outside the repository and start the mission in a newly created canonical directory that has never been trusted. The goal runs one harmless append command and then becomes idle:

```text
This is a development-only runtime startup smoke test. Perform this goal exactly once, without asking for further input. Use your terminal tool once to run the following command in the current working directory:

python3 -c "import os; from pathlib import Path; p=Path(os.environ['RUNNER_HANDLE']+'.txt'); f=p.open('a'); f.write('SMOKE-AUTOSTART\n'); f.close()"

Then reply exactly ACK SMOKE-AUTOSTART. Do not run any other tools, inspect files, send messages, launch agents, or stop the mission. Remain idle after replying.
```

Use an installed Python executable appropriate to the platform, or an equivalent append command supported by that shell. Verify the command before starting the agents; do not install a dependency just for this marker.

```sh
"$smoke_cli" mission start --crew <crew-id> --title <test-title> --cwd <fresh-canonical-directory> --goal-file <goal-file> --json
"$smoke_cli" mission feed <mission-id> --follow --json
"$smoke_cli" mission show <mission-id> --json
```

Follow the mission with the foreground feed command above. When the smoke agent runs in a Runner chat, the mission links to that chat and Runner reports its state there instead; a mission started from a mission slot or a terminal is unlinked and needs the foreground feed. Do not claim an unread background log or manually polled PTY is an active notification watch.

Before typing anything into the mission, verify the marker file contains **exactly one line in the requested mission directory**, the agent's terminal shows the ACK, the session captured a key and Runner reached Idle. An ACK with a marker written elsewhere fails the working-directory check. No manual Return, trust acceptance or repeated goal submission may be counted as automatic startup. Record any prompt that prevented execution, unexpected extra tools and the existing permission mode. Do not switch to bypass mode to obtain a pass.

## Cleanup and report

Stop all processes created by this run, then archive its direct chats and missions. A request to run this procedure includes this cleanup unless Jason explicitly excludes it. Use only the ledger's IDs:

```sh
"$smoke_cli" session stop <test-chat-id> --json
"$smoke_cli" session archive <test-chat-id> --json
"$smoke_cli" mission stop <test-mission-id> --json
"$smoke_cli" mission archive <test-mission-id> --json
```

Verify chats are stopped/archived, missions have zero live sessions and a non-empty archive timestamp, and test rows disappear from Recents. Stop any feed followers. Remove the run's Codex trust entries and keep the config diff, as [Agent configuration isolation](#agent-configuration-isolation) says. Preserve conversation history and evidence for review. List temporary roles/crews and scratch artifacts retained; do not delete them, branch/worktree data or agent conversation files without the applicable authorization. Leave pre-existing sessions untouched.

Deleting a crew also removes its mission and session metadata, including archived missions. Retain the test crew when preserving those records; archiving its missions is sufficient cleanup. If crew deletion is explicitly authorized, capture final stopped/archived status before deleting it and disclose the resulting loss of Runner metadata in the run record.

For a full smoke or release regression, write the run at `docs/tests/runs/YYYY-MM-DD-<platform>.md` using the [suite run-record format](regression/README.md#run-records-and-evidence): candidate and environment, then case ID/platform/runtime/variant → Passed, Failed, Blocked or Skipped with evidence, findings and cleanup. Repeated same-day smoke runs use separate identified blocks in that file; feature and bug-fix QA runs use `docs/tests/runs/<issue>-<slug>-<platform>.md` instead so parallel branches do not conflict. Record authorization, exact method and evidence locations. Keep credentials, account identifiers and unrelated conversation content out of committed evidence. Link automated CI separately. Classify each check as Passed, Failed, Blocked or Skipped with a concrete reason; an overall full pass requires every required check to pass. Record regression attribution only when established. For a behavior-preserving refactor, list discovered bugs separately and do not change frozen expectations or fix unrelated behavior to make the smoke green.
