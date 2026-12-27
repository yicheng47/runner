# #1876 remote Mission Feed keyboard focus · macOS live QA

## Candidate and setup

Clean unpushed candidate `85dd6b4c9d1f9ca3edfc8a158d69b4cf8bd3e950` on `fix/1876-residual-findings`. Built in that worktree's own target with `make run` under the QA lock, in a private bootstrap home with `NO_COLOR` removed. Runner `0.22.3 (dev)`, CLI `0.22.3`, arm64 Mac Studio, macOS 26.6.2 (25G83), Rust 1.100.1. Verified HEAD and the clean tracked tree again after the run. [Identity, build log, hashes and native screenshots](/private/tmp/q1876f.gvNovf/evidence)

Both development wrappers ran byte-identical candidate app and CLI binaries, using distinct private homes and daemon sockets. Chrome matched each enrollment fingerprint. The Client paired only to the disposable Host, and both CLI and native picker confirmed the hosted relay route. The machines in the sidebar were two instances on this Mac. The owned targets used zsh and Codex 0.179.0. Codex opened its input editor but rejected `gpt-5.4-mini` at low effort with this account, including the fresh fixture's bounded ACK task. The selected checks required native keystroke routing and unsent drafts. No successful model response was needed or claimed.

## REMOTE-TERM-15

| Check | Result | Observation and evidence |
| --- | --- | --- |
| Single-host Active · first entry and neutral exit | Passed | From the Host shell, ⌘3 opened the untouched Feed. Native `nqa` left the composer empty and was absent from the Host PTY captures. On the controlled neutral repeat, `v` was ignored and ⌘1 immediately activated Host chat B with an empty prompt. Evidence `09–11`, `15c`, `19–21`, `*-first-neutral-*.txt`, `66`. |
| Single-host Active · reselect and return to a focused draft | Passed | Typed `ab` with the caret between the characters. Reselecting the active mission with ⌘3 and typing `x` produced `axb`. ⌘1 activated Host chat B. ⌘3 followed by a native `y` without a click produced `axyb`. Neither Feed marker reached a Host shell or the Host member. Evidence `22–25`, `66`. |
| Single-host Active · palette and rename modal | Passed | The sidebar Search button opened the palette from the focused Feed. ⌘2 was suppressed and `q` appeared only in search. Esc restored the prior caret, so `z` produced `axyzb`. With the Rename mission modal confirmed open, ⌘3 and `r` left focus in its name field. Esc cancelled the edit and the mission retained its title and Feed draft. Evidence `26b–28`, `31–37`, `66`. |
| Single-host Active · active member and explicit neutral Feed | Passed | Clicking the member tab routed `j` to its Codex editor. Cleared it without submitting. Clicking the Feed tab without focusing its composer, then switching ⌘1 → ⌘3 and typing `w`, left the existing `axyzb` draft and all PTY destinations unchanged. Evidence `35–39`, `66`. |
| Single-host paused Feed · protected draft and exit | Passed | Stopping the one Host member left its mission running with zero live sessions. The default Active view removed its row, so the numbered paused return used the same Host's Projects view. ⌘3 showed the paused overlay and dimmed `cmkd` draft. `p` left both unchanged, and ⌘1 exited to Host chat A without clicking. Evidence `53–61`, including `56-paused-host-mission.json` and `66`. |
| All Hosts · independent fresh mission first entry | Passed | From Host chat A, ⌘3 opened a second remote Feed the Client had never visited. The native `f` left the composer empty and added no input to either the old Host shell or the new member. ⌘4 exited to Host chat A. Evidence `62–66`. |
| All Hosts · same-host and cross-host draft return | Passed | The first switch into the existing Host Feed from the local terminal kept its earlier draft neutral. In the focused check, prepared `cd` with the caret in the middle. ⌘4 reached Host chat A, and ⌘3 followed by `m` produced `cmd`. ⌘2 reached the local shell, and ⌘3 followed by `k` produced `cmkd` at the restored caret across the host switch. No markers reached the old shells or mission members. Evidence `41–44`, `47–52`, `66`. |
| All Hosts · #1854 R2 local shortcut exit | Passed | From Host chat A, ⌘1 opened the local mission. ⌘2 exited directly to the local shell, where native `l` appeared unsent. Only the local shell recorder received it during this check. Cleared it with Ctrl+U. Evidence `44–47`, `66`. |

## Preserved attempts

The first neutral-exit screenshots stayed on the Feed after ⌘1 and ⌘2. The next attempted draft put `leftrig` into Host chat A, establishing that the rendered frame had been stale and ⌘2 had reached the correct shell. The input batch also hit the computer-use action limit. Rebound the native controls, captured the actual shell, cleared it, and repeated the neutral exit with a window Raise before capture. The raised frame showed the expected Host chat B. Subsequent marker keys were sent before the Raise, and the PTY recorder independently confirmed their destinations. Evidence `12–20`, `66`. The initial shortcut failure report was withdrawn after the controlled repeat.

The first rename attempt sent the shortcut before the dialog's open state had been verified and put `r` in Host chat B. Cleared that input, reopened Rename, and verified the dialog before typing. The settled modal check kept the marker in the Name field. Evidence `29–34`, `66`.

## Cleanup

Stopped all three owned shell terminals and archived all three owned missions. Both development profiles reported zero live sessions. Revoked the one incoming Client grant, forgot its saved Host, and logged out both disposable enrollments. Chrome's 65 normalized accessibility rows matched its pre-run computer and phone list exactly, and the owned tab was closed. Quit and unregistered both wrappers, stopped their private daemons and the bootstrap daemon, and verified all three socket paths were absent. Removed the three fixture-only private Codex trust keys and verified that the existing Codex config matched its backup byte-for-byte. The QA lock was released. The paused draft was left unsent in the retired private fixture. [Input summary and cleanup evidence](/private/tmp/q1876f.gvNovf/evidence)

**NO REMAINING MUST-FIX QA ISSUES** for the selected macOS remote Feed checks on this candidate.
