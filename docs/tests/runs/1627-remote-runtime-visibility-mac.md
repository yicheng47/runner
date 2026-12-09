# #1627 and #1628 remote runtime visibility — macOS QA

## Attempt 1 · 2026-12-08

### Candidate and fixture

- Reviewed candidate `943b085ef54275a5240c7c22172863cb58159cda` on `fix/1627-remote-runtime-visibility`. The worktree was clean at build time. Runner 0.21.2 (dev), CLI 0.21.2, macOS 26.6.2 (25G83), arm64.
- Held `script/qa-lock acquire --timeout 540`. Built with `make run` in the candidate worktree against the private Host home, then stopped that bare app and drove the two temporary .app wrappers with native Computer Use. Both wrappers and both private daemons matched the built candidate artifacts byte for byte. See `artifact-hashes.txt`, `host-cli-status.json`, and `client-cli-status.json`.
- Both ends ran on one Mac using distinct private homes and development sockets over the hosted Runner relay. Chrome Runner Hub started with no hosts or phones. Matched the two enrollments by fingerprint and paired only Client → Host with a disposable PIN. This run covers macOS. No physical second machine or Windows/Linux was exercised.
- The isolated Host detected Codex, Claude Code, Antigravity CLI, and other installed runtimes. The private homes had no agent sign-ins. Usage showed unavailable values, sufficient to verify badge and section visibility. No agent chats were started.
- Evidence is retained locally under `/private/tmp/r1627.0LDn6B/evidence/`. The backup of the Host's usage and agent settings is `host-ui-settings.before.json`. Screenshots include the original native viewport. Automated tests were the coder's gate.

### Selected live checks

| Check | Result | Observations and evidence |
| --- | --- | --- |
| #1627 · Per-agent badge | Passed | Turned off the Host Codex badge in Settings → Usage, leaving Codex enabled under Agents. Only Claude Code and Antigravity remained in the remote pill. The remote popover still had all three sections. See `host-codex-badge-off.png` and `remote-codex-badge-off-popover.png`. |
| #1627 · Master switch and recovery | Passed | Turned off **Show usage in the left sidebar** with the remote popover open. It stayed open after the Host setting changed and the Client window was raised, then the next remote usage refresh removed the pill and closed the popover without a Client click. Restoring the master setting brought the pill back in the same window while the Codex badge stayed off. See `remote-popover-before-next-poll.png`, `remote-master-toggle-hidden.png` and `remote-master-restored.png`. |
| #1628 and #1627 · Disable and re-enable Claude Code | Passed | While the remote launcher was already visible, disabled Claude Code on the Host and invoked New Chat again. Searching for Claude showed only the saved Claude role, which remained selectable. The Claude badge and popover section disappeared. Re-enabling Claude Code and invoking New Chat again restored the direct choice and both usage surfaces. See `remote-claude-and-saved-role-baseline.png`, `remote-launcher-claude-disabled.png`, `remote-usage-claude-disabled.png` and `remote-claude-reenabled.png`. |
| #1627 and #1628 · Headless daemon restart | Passed | Saved Codex badge off and Claude Code agent disabled through the Host UI, quit the Host app, and stopped and started its private runnerd with the same settings file. Verified the new daemon PID and connected status with no Host UI process. In the remote window, Codex remained in New Chat and the popover with no badge. Claude Code was absent from the direct choices, pill and popover. Antigravity remained the sole badge. See `host-headless-settings.json`, `headless-processes.txt`, `host-headless-status.json` and `remote-headless-agent-and-usage.png`. |
| #1628 · Remote Add Role | Skipped | Optional in the handoff. The private fixture had no live mission, and its CLI rejected both a crew with no slots and a shell-backed role. No agent session was opened to reach this control. |

**NO REMAINING MUST-FIX QA ISSUES.** All required checks in the selected macOS fixture passed. The older-host compatibility and existing-session fork paths were outside this native matrix.

### Cleanup

Verified both private session lists and the Host mission list were empty. Revoked the disposable Client pairing, forgot Host on Client, logged out both enrollments, and confirmed Runner Hub was back to zero hosts and zero phones. Closed the two run-created Chrome tabs. Quit both wrappers, stopped both private daemons, restored Host UI settings byte for byte, unregistered the wrappers, verified no private processes or daemon sockets survived, and released the QA lock. The two private scratch homes, their saved role and empty crew, and local evidence were retained. See `relay-cleanup.png`, `relay-cleanup.txt`, `settings-restoration.txt`, `final-private-processes.txt` and `qa-lock-release.txt`.
