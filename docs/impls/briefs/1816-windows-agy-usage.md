# Windows Antigravity quota checks

Work in `.worktrees/refactor-1816-windows-agy-usage` on `refactor/1816-windows-agy-usage`, based on `origin/main`. Read AGENTS.md, [#1816](https://github.com/yicheng47/runner/issues/1816), the [spec](../../features/1816-windows-agy-usage.md) and the [#1324 evidence](../../tests/runs/1324-agy-usage-hidden-console-both.md). Jason approved neon trio for this issue. The goal is to let the official CLI handle Windows quota reads while keeping every refresh silent.

## Evidence from this PC

On December 31, 2026, the installed 1.6.4 and a temporary verified 1.6.7 both returned JSON compatible with the existing parser. The harness used closed pipe input, CREATE_NO_WINDOW, AGY_CLI_DISABLE_AUTO_UPDATE=true and AGY_CLI_NONINTERACTIVE_HEADLESS=true. A normal test profile started its MCP shim and Node child even for `agy usage --json`. The 1.6.4 `--no-server` flag and redirecting ANTIGRAVITY_GEMINI_DIR alone did not prevent MCP startup. A disposable HOME, USERPROFILE, HOMEPATH and working directory with the test user's Antigravity directory retained skipped the shim and kept Windows sign-in working. Verify that isolation in the app.

Ten isolated signed-in checks, six file-backed error cases and two simulated losses of sign-in produced no visible windows, new browser processes or focus changes. The negative tests used SSH-mode file storage. They did not exercise a genuine Windows Credential Manager expiry. The timers were outside Runner. Recheck both in the reviewed candidate. This chat runs inside installed Runner and the coder uses agy. Protect those sessions, their settings and credentials.

## Deliverables and validation

- Coder builds the smallest native Windows candidate meeting the spec. Reuse existing probe, parser, process and timeout machinery. Do not use interactive print mode as a fallback. Preserve non-Windows behavior, account selection and safe failure handling. Update docs, tests and this spec as needed. Fold the preparation commit into the implementation before first push.
- Reviewer independently checks silent failure paths, process descendants and lifetime, profile isolation, file-backed auth, startup status, older versions, last-known-good data and WSL separation. Review the actual diff and identify the candidate SHA for QA. Coder handles relevant daemon tests, required 20-iteration nextest stress runs for new or changed real-background tests, formatting, Clippy and guide checks per AGENTS.md. Serialize heavy checks.
- QA alone acquires the shared lock with `uv run python script\qa-lock acquire --timeout 540` and uses the isolated development app and native computer use on the reviewed build. Run the spec's targeted live checks with Windows Terminal as default. Back up and restore any development settings, including agent command, usage interval and enablement. Clean up only owned fixtures and release the lock. Record per-case results and redacted evidence. Preserve genuine platform gaps as Blocked and finish independent checks. Any flash, login prompt, focus theft or interruption fails the candidate. Return failures to coder for review and retest. If the guarantees cannot be demonstrated safely, report the blocker through Runner and leave the current main behavior intact.

## Authorization

After clean review and QA, commit on this branch, push explicitly to `origin refactor/1816-windows-agy-usage`, open a non-draft PR against main with `Fixes #1816`, record live evidence and the reviewed SHA, and drive CI green. Follow the repository label rules. Stop before merge. No release, system changes, extra agents or edits to installed Runner.
