# #1404 wrapped-paste draft hold on macOS

## 2026-12-01, candidate a06eed46

**Result.** Runner held delivery behind an intact three-row Claude draft and confirmed one notice after the draft was cleared. Claude rejected the seed turn because the signed-in subscription was unavailable, so the required mid-turn delivery check remains blocked.

- Reviewed candidate `a06eed46864703fb48d7ea46d42d03255ab3df99` on `fix/1404-wrapped-paste-draft-hold`, with an empty working-tree diff at build time. Neon trio mission `01M8R79MRD2K1YXA6D04Z3F293`, QA handoff `01M8RB5A9YDJXRRRHFE80QZC6B`.
- macOS 26.6.2 (25G83), arm64. Runner 0.21.0 (dev), CLI 0.21.0, Claude Code 2.1.333, Haiku 5.5 with low effort. The genuine-draft check ran at 79 columns × 33 rows. Windows and Linux are outside this live run.
- Acquired the shared QA lock. The normal development daemon had a running user shell, so the candidate ran with a private `HOME` and development socket at `/private/tmp/r14h.fb93SS/Library/Application Support/com.wycstudios.runner-dev/runnerd.sock`. The Claude role alone used the normal home for the existing sign-in. Built with `ZIG=/Users/jason/.local/share/zig/0.17.0/zig make run` in the worktree's own `target/`, using the existing offline Zig dependency cache. Verified the wrapper's app and sidecar against the build outputs with `cmp`, and the private daemon against that same sidecar. App SHA-256 `5320f12ab0b3437bbf06920f35b931c7bd3d0dad6f93d5bf41b3282c93ba60a1`. Sidecar and daemon SHA-256 `d06274eaaaf81d9147d545b333722d1a0e3dd6101ba00fb5cbfca44948cca900`.
- Used native computer control for the Claude terminal and the private development CLI for fixture setup, the addressed post, and structured status. Scratch mission `01M8RBG1DV476KQB44DHZ9S53D`, Claude member session `01M8RBG1DXH7401757ADHJN4BN`. Evidence is under `/private/tmp/runner-1404-qa.yG6Y0P/evidence/`.

| Check | Result | Evidence |
| --- | --- | --- |
| Submit a three-row paste and deliver one inbox notice during the foreground `/bin/sleep 25` tool turn | Blocked | The mission's initial Claude turn returned “Claude Code can't use your Claude subscription.” The native terminal showed the provider message, and structured status recorded an open interaction. The tool and live mid-turn injection were unavailable. `03-claude-native.png`, `claude-start-status.json`. |
| Hold an addressed notice behind a genuine wrapped draft, then release it when cleared | Passed for Runner delivery | The local Claude `/clear` command returned the composer to idle with zero interactions. A 210-character single-line paste wrapped across three rows and stayed intact under the draft-hold banner after one addressed post. The notice stayed out of the transcript while the draft remained. Cleared the visual rows with Ctrl+E, Ctrl+U, Backspace and Ctrl+U, then Ctrl+U on the last row, without Return. The banner cleared and one submitted `[inbox]` notice appeared in the native transcript. The provider rejected the turn triggered by that notice, so Claude could not acknowledge it. `08-wrapped-draft-before-notice.png`, `10-draft-hold-confirmed.png`, `13-draft-cleared.png`, `14-notice-delivered.png`, `draft-notice-event.json`, `draft-delivery-timeline.log`. |

Addressed event `01M8RBJVD9G2AXRF7FXY03P8D9` was posted at `08:29:48.329882Z`. The filtered `runnerd.log` shows one confirmed attempt for the scratch mission.

```text
08:29:48.411956Z router delivery held session=01M8RBG1DXH7401757ADHJN4BN handle=@claude reason=Drafting
08:30:17.672819Z router delivery released session=01M8RBG1DXH7401757ADHJN4BN handle=@claude reason=Drafting
08:30:19.261369Z router attempt outcome=Confirmed mission=01M8RBG1DV476KQB44DHZ9S53D session=01M8RBG1DXH7401757ADHJN4BN handle=@claude runtime=claude-code
```

Archived the scratch mission and verified zero live fixture sessions. Restored the private app's backed-up UI settings, quit and unregistered the QA wrapper, stopped the private daemon, removed the two run-owned Claude trust entries and the empty scratch work directory, and released the QA lock. The normal development daemon retained its PID, and its session IDs, session statuses and mission inventory matched the baseline. Screenshots, logs and archived history remain available locally.

## 2026-12-01, same candidate, Check 1 retry

**Result.** Both selected macOS checks passed across the two runs. The refreshed native Claude sign-in let the foreground tool run, and Runner delivered one notice into Claude's queue while the tool was still running. Check 2 carries forward from the first run.

- Retested `a06eed46864703fb48d7ea46d42d03255ab3df99` using the previous candidate binaries. Both SHA-256 values matched the first run, the wrapper still matched the build outputs, and the private daemon matched the sidecar. The QA record was the only untracked file. The OS, app, CLI and Claude versions were the same as above. The test used Haiku 5.5 with low effort. Live scope was macOS.
- Ran a new scratch mission `01M8RGMNEJT2QXWJSHF7V7J4MR` with Claude member session `01M8RGMNEN65P3Q7W1VYPBYE43` on the same private development endpoint. Evidence is under `/private/tmp/runner-1404-retry.vMDzn2/evidence/`.

| Check | Result | Evidence |
| --- | --- | --- |
| Submit a three-row paste and deliver one inbox notice during the foreground `/bin/sleep 25` tool turn | Passed | The seed turn left three lines beginning with `- ` and a Churned line above the empty composer. Native paste wrapped one 205-character line across three rows at 79 × 33. After Return, the composer was empty, Claude showed Working with zero interactions, and the foreground `/bin/sleep 25` child was alive. Posted one addressed notice. Claude showed one queued `[inbox]` entry while the sleep was running, with no Runner draft-hold banner. After the tool returned, Claude read the inbox, replied `QA1404-MIDTURN-ONCE` and `QA1404-DONE`, and returned to Idle. `01-seed-completed.png`, `02-three-row-paste.png`, `03-before-post-working.png`, `04-at-post-working.json`, `05-midturn-3.png`, `06-completed-ack.png`, `native-transcript-timeline.json`. |

Addressed event `01M8RGPE92QQ58D8HMNFXRZ3VJ` posted at `09:59:08.834727Z`. Runner confirmed delivery 1.60 seconds later. The native transcript recorded the tool result at `09:59:24.317Z` and the marker acknowledgement at `09:59:28.185Z`. The filtered daemon log contains one confirmation and zero Drafting holds for the retry member.

```text
09:59:10.433672Z router attempt outcome=Confirmed mission=01M8RGMNEJT2QXWJSHF7V7J4MR session=01M8RGMNEN65P3Q7W1VYPBYE43 handle=@claude runtime=claude-code
```

Archived the retry mission and verified zero live fixture sessions. Restored private UI settings, quit and unregistered the wrapper, stopped the private daemon, removed the retry's two scratch trust entries and empty work directory, and released the lock. The normal development daemon retained its PID and its session and mission inventories matched the retry baseline.
