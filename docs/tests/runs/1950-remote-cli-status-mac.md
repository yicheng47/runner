# #1950 remote CLI status on macOS

**Passed** on 2027-01-02 at reviewed commit `4eaf87b845a6666bee271d4977752e67fccb5d2f` (tree `6d1b8ced617af4be22c4c636629f927c7e6d6f75`). Clean `fix/1950-remote-cli-status` worktree before and after testing. Both ends ran 0.23.1 dev on one Mac Studio, macOS 26.6.2 arm64, through the hosted Runner relay. Evidence paths below are relative to `/private/tmp/q1950.w063/`.

Held `script/qa-lock` from before setup through cleanup. Ran `make run` under `/usr/bin/lockf -k /tmp/runner-1949-tests.lock` with a private build HOME, stopped the initial instance, then used `cmp` and SHA-256 to verify both Runner and runner-agent-cli copies in `{h,c}.app/Contents/MacOS/` against this worktree’s target/debug (see `hashes`). Cleared RUNNER_* and NO_COLOR. Verified independent private sockets at `{h,c}/Library/Application Support/com.wycstudios.runner-dev/runnerd.sock` via `status --json` (`h.json`, `c.json`). Matched both CLI login fingerprints in Chrome, set a disposable host PIN and paired Client → Host by link. Verified Relay on the client and host.

## Selected reads

Created a single Codex member (gpt-5.4-mini, low) under `project/` in host mission `01MBAW4DE637ZVGWND0S56Z2CF`. The session was `01MBAW4DE7ZGA4TPV8CZW1P64Z`. Used the client CLI with `--node <host-fingerprint>` for each read in human and `--json` formats, then repeated after host `session stop <session-id>`. The goal was to check known status translation and filtering against the same roster and verify that both live flags, counts and displayed totals followed that transition.

| Case | Running member | Stopped member | Verdict |
| --- | --- | --- | --- |
| CLI-NODE-02 session list, session show, session list --live | Both reads idle, present under --live | Both stopped, absent under --live (JSON []) | Passed |
| CLI-NODE-01 mission list | Lifecycle running, any/all true, displayed running 1/1 | Lifecycle stopped, any/all false, displayed stopped 0/1 | Passed |
| CLI-NODE-01 mission show | Member running, detail idle, live/stopped/crashed 1/0/0, displayed running | Member stopped, detail stopped, counts 0/1/0, displayed stopped | Passed |

Mission JSON retained stored status `running` after the member stopped. Phase changed from `settled` to `ended`. Human mission status reflected the known stopped roster. For all rows see native host screenshots `host-live.jpeg` and `host-stopped.jpeg` plus `live/` and `stopped/` containing `{sessions,member,live,missions,mission}.{txt,json}` from the client. An initial capture script stopped on an empty Bash argument array. The corrected script captured all 20 reads successfully.

Future statuses remain fixture-only. No physical second machine, Windows, Linux, agent response or broader regression coverage was claimed.

## Cleanup

Stopped and archived the owned mission. Both private instances showed empty live session and active mission lists. An unspaced fingerprint failed to match during teardown. After both disposable logouts, revoked the client and forgot the host with spaced fingerprints, verified both lists empty and confirmed Chrome returned to its original inventory. Closed the QA tab, quit both wrappers natively, stopped both private daemons, unregistered the wrappers and verified no private processes or sockets remained. Removed the sole scratch project trust entry from the fresh private Codex config (`trust.diff`). Released the QA lock.
