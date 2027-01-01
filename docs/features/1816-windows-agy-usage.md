# Background Antigravity usage checks on Windows

Tracking issue [#1816](https://github.com/yicheng47/runner/issues/1816).

## Motivation

Runner should show current Antigravity quotas without interrupting work. The native Windows workaround for [#1324](https://github.com/yicheng47/runner/issues/1324) reads saved credentials, refreshes tokens and calls private Cloud Code endpoints. The [official quota command](https://antigravity.google/docs/cli/commands/usage/) now offers structured output without starting a conversation. The [CLI changelog](https://antigravity.google/docs/changelog/?tab=cli) records its introduction in 1.5.22, before Runner's 1.5.28 minimum.

## Scope

Use the configured native Windows CLI for manual and scheduled usage checks. Both must stay silent, including every descendant process. No terminal flash, browser sign-in, permission prompt, unexpected foreground change or disruption to an active session is acceptable. Preserve existing quota presentation, sign-in status, cached data and recovery. Leave agent launch, interactive sign-in, updates, Unix and WSL2 behavior unchanged. No new UI is needed.

## Implementation phases

1. Reuse the bounded CLI probe and existing quota parser in `crates/runner-daemon/src/runtimes/antigravity/usage.rs`. Verify the executable version before authentication. Use `agy login --status` then `agy usage --json` only on a recognized supported version with a successful preflight. Use closed pipe input, captured output, hidden Windows process creation, automatic updates disabled and bounded process-tree cleanup. Fail closed on unknown versions, ambiguous sign-in state or timeout.
2. Isolate probe configuration and working directory from user and project MCP servers without altering the user's settings or selecting the wrong account. Verify Credential Manager and supported file-backed sign-ins, including a custom `ANTIGRAVITY_GEMINI_DIR`. Keep secrets out of arguments, temporary copies and logs. Check the sign-in fallback in `ops/runtime.rs` as well as quota fetching. Preserve the distinction between sign-in required and transient failures.
3. Retire the native Windows private quota client and obsolete credential handling only on a candidate that meets the acceptance checks. If a guarantee fails or remains unverified, keep the current implementation on main and report the concrete gap. Update the architecture notes, the English and Chinese `docs/guide/reference/supported-agents.md` pages, and the Windows probe expectation in `docs/tests/regression/settings.md` with the change.

## Verification

Cover supported, unsupported and unknown versions, failed preflight, loss of authentication between commands, errors, valid and malformed quota data, timeouts, cleanup and unchanged WSL behavior. Keep the sign-in and no-window regressions. A hidden CLI invocation can be expected. Unexpected MCP or updater processes are evidence of failed isolation.

Use a private native Windows development build. Adapt [SET-USAGE-05 through SET-USAGE-08](../tests/regression/settings.md) to the following checks and record build identity, observations and limitations in `docs/tests/runs/1816-windows-agy-usage-win.md`.

- Refresh from the app and wait for a real scheduled refresh while another window has focus. Observe window shows, dialogs, foreground changes and process starts, including brokered terminals and browser activity. Verify the detector with a short-lived control and confirm that a disposable console shim launching Node is discoverable in the control profile and stays idle during probing.
- Verify valid readings in Usage, Settings and the footer, including both pools when available. Check sign-in status on startup, last-known-good data on transient failure, recovery and that an existing test session stays usable.
- Check signed-out, malformed or expired credentials and loss of sign-in after preflight. Use disposable test data only. Distinguish native Windows credential-store evidence from file-backed simulations. Never sign out a personal account, damage a saved token or alter global credentials.
