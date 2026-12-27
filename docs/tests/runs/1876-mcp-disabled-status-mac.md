# #1876 Codex MCP disabled status · macOS live QA

## Candidate and fixture

Clean unpushed candidate `051b721975f8f70dd19ad078324db3625c725aac` on `fix/1876-mcp-disabled-status`. Built from that worktree with `make run` and `NO_COLOR` removed under the QA lock. The temporary app and CLI were byte-identical to the build. Runner `0.22.3 (dev)`, CLI `0.22.3`, arm64 Mac Studio, macOS 26.6.2 (25G83), Codex CLI 0.179.0. Runner and native `codex mcp list --json` used the same isolated private home and Codex configuration. [Build, native listing and screenshots](/private/tmp/q1876m.jj1Mn2/evidence)

The original fixture had 23 Codex registrations and one Claude-only registration. Every endpoint was a local stdio sentinel that would write an invocation marker and exit if launched. No sentinel started and no agent session was created. Claude wrote normal first-start metadata to its private JSON during agent detection. Its entire `mcpServers` map matched the original fixture before and after all tested operations.

## SET-MCP-01

| Check | Result | Observation and evidence |
| --- | --- | --- |
| Registration versus native enabled state | Passed | Native Codex reported 21 enabled and 2 disabled registrations. The Runner catalog showed 24 servers, 2 disabled in config and 1 not registered. Explicit true and omitted `enabled` were active. The `enabled = true` entry with a custom `disabled = true` field also stayed active. Explicit false entries showed the disabled badge while their registration switches stayed on. The ordinary `runner` appeared as a user entry and sorted with the rest. Evidence `02`, `08–09` and `13`. |
| Detail and registration switch | Passed | The disabled ordinary `runner` detail showed the title badge, the disabled Codex chip and the warning explaining that the switch unregisters the entry. The source-only server initially had only its Claude chip. Toggling on and off added and removed only its Codex registration. Native Codex counts changed from 23 to 24 and back to 23 while the Claude source definition remained identical. Evidence `10–13` and the corresponding native listings and TOML snapshots. |
| Edit the disabled ordinary runner and refresh | Passed | Changed its command from the first disposable sentinel to the second through Runner's TOML editor. Native Codex still reported `enabled: false`; both comments, the `[models]` table, args, environment, tool filters, timeouts, custom field and unrelated entries survived. Refresh retained the disabled list badge and the new command. Evidence `14–19` and `16-native-edit-verified.json`. |
| Catalog and detail scrolling | Passed | Scrolled from the catalog header to the cluster ending in `qa-scroll-18`, `qa-source-only` and `runner`. Enlarged the isolated `qa-scroll-18` entry with 72 arguments, refreshed and independently verified the native entry. Within the detail, the native text scrolled from argument 01 through 72 while the title and registration controls stayed visible. Evidence `08–09`, `17-native-expanded-scroll-fixture.json`, `20–21`. |
| English and Simplified Chinese, Dark and Runner Light | Passed | The catalog count, row badge, title badge, disabled chip and registration note were readable in both languages in each theme. The visible controls and wording fit at 100% app zoom. Evidence `08`, `13`, `24–25`, `28b–29` and `31–32`. |
| Native re-enable and refresh | Passed | Edited only `enabled = true` in the ordinary runner's native TOML. The badge and note cleared immediately in Simplified Chinese. Native Codex reported that entry enabled with the edited command, and the refreshed English catalog showed exactly one remaining disabled entry. The ordinary runner kept its registration, and its refreshed detail showed the plain Codex chip with no disabled warning. Evidence `33–38`. |

## Cleanup

Restored the backed-up System language and automatic appearance. The stored language, appearance mode and both theme choices matched the settings backup. Rechecked zero agent sessions and zero sentinel invocations. Quit and unregistered the private wrapper, stopped the bootstrap and test daemons and verified the private socket was absent. Released the QA lock. Retained the isolated final fixture and evidence. [Cleanup](/private/tmp/q1876m.jj1Mn2/evidence/39-mcp-cleanup.txt)

**NO REMAINING MUST-FIX QA ISSUES** for the selected macOS MCP checks on this candidate.
