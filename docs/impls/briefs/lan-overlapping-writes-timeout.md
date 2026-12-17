# Stabilize the eight flaky Runner tests

Work on the existing `fix/lan-overlapping-writes-timeout` branch at `924e433d` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-lan-overlapping-writes-timeout`. Follow `AGENTS.md`. Jason expanded the original LAN timeout investigation on December 17 to include all eight flaky tests in a single test-only pull request following [#1750](https://github.com/yicheng47/runner/pull/1750). The Linux-only test investigation in [#1754](https://github.com/yicheng47/runner/issues/1754) stays separate.

## Original LAN failure

The `runner-daemon` test `remote::client::tests::lan_route_tests::overlapping_writes_block_upgrade_until_last_settles_while_reads_allow_upgrade` hit nextest's five-minute timeout three times on December 17. Each retry passed in 56–57 ms.

| Run | Platform | First try | Retry |
| --- | --- | ---: | ---: |
| [49992737315](https://github.com/yicheng47/runner/actions/runs/49992737315/attempts/1) | Windows shard 3 | 300.030 s | 0.056 s |
| [50020697676](https://github.com/yicheng47/runner/actions/runs/50020697676/attempts/1) | Linux arm64 | 300.009 s | 0.057 s |
| [50022523918](https://github.com/yicheng47/runner/actions/runs/50022523918/attempts/1) | Linux x86_64 | 300.008 s | 0.056 s |

## Expanded scope

The December 17 CI audit identified these additional failures. Preserve all assertions and coverage. Group the fixes by cause and surface any production defect to the operator. Do not add sleeps, retries, longer timeouts, exclusions or production workarounds.

| Test | Example incident | Failure |
| --- | --- | --- |
| `kitty_socket_owner_hidden_media_and_fresh_reattach` | [Linux x86_64](https://github.com/yicheng47/runner/actions/runs/49984923707/attempts/1) | Owner still had the inner title. |
| `an_open_update_terminal_follows_terminal_settings_changes` | [macOS](https://github.com/yicheng47/runner/actions/runs/50029667800/attempts/1) | The mirror cursor still had blinking off. |
| `deferred_upgrade_rechecks_policy_cooldown_backoff_isolation_and_future_deadline` | [Linux arm64](https://github.com/yicheng47/runner/actions/runs/50022523918/attempts/1) | The connection event timed out. |
| `shell_titles_keep_braille_without_persistence` | [Linux arm64](https://github.com/yicheng47/runner/actions/runs/50029667800/attempts/1) | The attached mirror returned an empty title. |
| `scheduler_retries_after_failure_cooldown_without_relaunch` | [Windows](https://github.com/yicheng47/runner/actions/runs/49952931211/attempts/1) | The retry had no persisted send time. |
| `kitty_socket_large_inline_and_chunked_uploads_keep_prior_images` | [macOS](https://github.com/yicheng47/runner/actions/runs/50009067651/attempts/2) | The upload marker did not appear in time. |
| `narrow_sheet_show_commands_reveal_visible_tool_bounds_and_preserve_open_tabs` | [Windows](https://github.com/yicheng47/runner/actions/runs/49994144053/attempts/3) | The test hit the five-minute cutoff. |

For the overlapping writes case, trace the paused Tokio clock, host gates, request failures and teardown. Keep overlapping writes, refusal, timeout, late replies, the last write releasing the upgrade, and the read-only cases. Ensure the test observes the actual transitions and releases its blocked workers.

## Validation and handoff

Before testing, name the checks and what each proves. Run the affected tests and any tests sharing changed helpers. Serialize heavy suites. Run at least 20 filtered nextest stress iterations per affected test. Apply formatting and scoped lint checks. Record results, failures and retries in `docs/tests/runs/lan-overlapping-writes-timeout-both.md`, identifying which platforms ran. No app QA is needed for a test-only fix.

Review each unpushed candidate and the combined head before publication. Verify the final PR head and hosted CI on macOS, Windows and both Linux architectures. Report the PR link, reviewed commit, stress counts and gaps through Runner.

## Authorization

Jason approved the Astra duo, GPT-6.3 Astra at xhigh as coder and Gemini 4 Neon at xhigh as reviewer, to commit, push and open a separate PR against `main` after clean review. Leave it open.
