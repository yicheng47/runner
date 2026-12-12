# #1640 PR B fingerprint keying — macOS QA

**Passed. NO REMAINING MUST-FIX QA ISSUES** on reviewed candidate `58d5641937febd74d643f7c6296ef526262e99a7` on `feat/1640-fingerprint-keying`. Both required macOS checks passed.

## Candidate and fixture

Tested the clean candidate against clean `origin/main` baseline `67c450d42caa4739853343e389962bfe12f36bf6` on macOS 26.6.2 (25G83), arm64. Both builds reported Runner 0.21.4 (dev) and CLI 0.21.4. Ran `make build` for each in its own worktree with a separate Cargo `target/`. Held `script/qa-lock` from before the builds through teardown. Source, wrapper and sidecar comparisons and per-instance `status --json` confirmed the binary identity and the two private daemon endpoints. See `candidate.txt`, `baseline.txt`, `*-hashes.txt` and `*-status.json`.

Both ends ran on one Mac through the hosted relay. Used short private HOMEs under `/private/tmp/r1640.qoQqos/` and byte-identical debug app and CLI copies in two native wrappers per build. Chrome showed zero hosts and zero phones before enrollment. Compared both private CLIs' fingerprints with Runner Hub and paired only the disposable Client → Host on the baseline. Only the two isolated installations were used. Evidence is under `/private/tmp/r1640.qoQqos/evidence/`.

## Results

| Check | Result | Observation and evidence |
| --- | --- | --- |
| Upgrade with the same pairing and saved remote state | **Passed** | On 0.21.4, started three Codex role chats from the Client's remote launcher, opened them from the remote command palette, selected the Active sidebar view, and collapsed both the Agents group and the QA project. Quit the baseline app and daemons, then ran the candidate on both ends with the same private HOMEs. The Client opened the Host without a PIN or pairing prompt. The Active view was restored, and after resuming one owned chat the Agents group was visibly still collapsed. The palette showed all three recent destinations, and the launcher showed all three recent roles ahead of the default agent rows in their original order. Parsed `ui-settings.json` and `launcher-recent.json` preserved the sidebar values, palette order, and launcher entries and timestamps under the fingerprint keys. The identity and client-key file hashes matched across the upgrade. `baseline-sidebar.jpg`, `candidate-sidebar-collapsed.jpg`, `candidate-computer-picker.jpg`, `{baseline,candidate}-palette-recents.jpg`, `{baseline,candidate}-launcher-recents.jpg`, `{baseline,candidate}-persisted-state.json`, `upgrade-comparison.txt`. |
| Open, type and resize a remote terminal | **Passed** | Opened zsh from the candidate Client's remote launcher. Typed `stty size` probes before and after widening the Client sidebar with a real-cursor drag. The same Host PTY changed from 46 rows × 145 columns to 46 × 131 and accepted the second command. Both probe files were present in the Host's private HOME and absent from the Client's. `candidate-terminal-before-resize.jpg`, `candidate-divider-resized.jpg`, `candidate-terminal-after-resize.jpg`, `client-divider-drag.json`, `pty-probes.txt`. |
| Optional remote crew recent | **Skipped** | The fixture had no crews. The launcher check used chat recents and launched no mission. |
| Other platforms and separate physical machines | **Skipped** | The selected fixture covers macOS on one Mac through the hosted relay. |

The Codex role chats used `gpt-5.4-mini` at low effort in canonical scratch directories. They reached the private HOME's Codex sign-in screen. No agent sign-in or model turn was needed to record a launcher recent. A computer-use input batch stalled during baseline setup. Reconnected to the same Client window, verified the partial selections, and completed the remaining actions in smaller batches before capturing the baseline.

## Cleanup

Exited the owned zsh shell, stopped the resumed chat, archived all three fixture chats, verified their stopped and archived state, and confirmed an empty active session list. Restored the Client divider width and removed the three trust entries from the private Host's Codex configuration. Revoked the Client pairing on the Host, forgot Host on Client, logged both enrollments out through their private CLIs, and verified Chrome returned to zero hosts and zero phones before closing the run-owned tab. Quit both wrappers natively, stopped both private daemons, unregistered the wrappers, and verified that no fixture process or socket survived. Removed the authorized detached baseline worktree and released the QA lock. Preserved the private fixture history and evidence.

Cleanup evidence includes `cleanup-chats.jsonl`, `fixture-codex-trust-cleanup.diff`, `cleanup-relay.txt`, `hub-baseline.jpg`, `hub-baseline-restored.jpg`, `candidate-daemon-stop.txt`, `cleanup-processes.txt`, `baseline-worktree-cleanup.txt` and `qa-lock-after.txt`.
