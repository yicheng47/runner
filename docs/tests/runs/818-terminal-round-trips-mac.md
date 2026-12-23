# #818 terminal round trips — macOS live QA

## PR A · 2026-12-23

Tested reviewed candidate `e7a29b05839028db00144774d4a9276b73e3f986` on `fix/818-non-blocking-terminal`. The worktree was clean when the build started and when the binaries were copied. The host was a Mac Studio (`Mac15,14`, Apple M3 Ultra, arm64, 96 GiB) running macOS 26.6.2 (25G83), with `/bin/zsh` 5.9. The development app reported `0.22.2 (dev)` and the CLI reported `0.22.2`.

After acquiring `script/qa-lock acquire --timeout 540`, QA built and launched the candidate with `make run` with `NO_COLOR` and mission identity omitted, then copied `Runner` and `runner-agent-cli` into `/private/tmp/r818-qa.BM9kcq/Runner 818 QA.app` and checked both copies with `cmp`. Native computer use targeted `com.wycstudios.runner.qa818`. The absolute development CLI confirmed the endpoint under `com.wycstudios.runner-dev/runnerd.sock`. A development CLI `session start --shell --cwd` created the initial fixture in the canonical scratch directory `origin`. Terminal input, split, launcher and title checks ran in the native window. No agent turn was required.

| Check | Result | Observation | Local evidence under `/private/tmp/r818-qa.BM9kcq/evidence/` |
| --- | --- | --- | --- |
| Live cwd · macOS zsh | Failed | The terminal prompt showed each directory after `cd ../cwd-one-818` and `cd ../cwd-two-818`. The Active tab row and pane title stayed `zsh`. With the original shell focused, `⌘N` showed the configured default folder under **No project** instead of the latest scratch directory. QA dismissed the launcher at that point. | `cwd-one.png`, `cwd-two.png`, `cwd-new-chat-launcher.png` |
| Live cwd · macOS split-shell inheritance | Passed | `⌘D` from the original shell opened a sibling shell in `cwd-two-818`. Its first prompt and development CLI `session list --kind shell --json` both showed the latest directory. | `cwd-inherited-split.png`, `owned-shells.json` |
| Shell title · macOS zsh | Passed | `printf '\e]0;marker-818\a'; read -r` updated the Active tab row to `marker-818` while `read` was waiting. The terminal showed no subsequent output or prompt. | `shell-title.png` |
| Live cwd and Shell title · Windows | Blocked | This run used the macOS host. Windows still needs native checks with explicit OSC 7 and OSC 0 emitters. | — |

Live cwd remains unresolved under the PR A spec. The split check establishes that the latest cwd reached Runner and was used by the split action. This run did not compare the failed title or new-tab observations against the base build, so regression attribution is unverified. The Windows checks remain pending and `needs-live-test` stays on the PR. [PR A live checks](../../features/818-terminal-round-trips.md#live-checks)

QA closed the two owned shell panes (`01MAGMX8T5BZR7T9H8GM182S5V`, `01MAGMYPYRXB2KFWXKZ2A8P2FC`) and verified that neither remained in the session list. QA restored the sidebar view, quit and unregistered the wrapper, stopped the development daemon started by the run, verified both processes and the development socket were gone, and removed the three empty scratch folders. QA preserved the wrapper and evidence, left existing sessions alone, and released the shared lock.

## PR A rerun · 2026-12-23

Jason clarified that the terminal title follows the foreground program and that `⌘N` from Recents uses the configured default directory. He approved checking the launcher's folder label from a shell tab in a project with no default folder. The original failure above records the earlier expectations. [Clarified Live cwd check](../../features/818-terminal-round-trips.md#live-checks)

Tested clean, reviewed candidate `e9c6d970e302f817b8854ec31ac5ee4f8f23a586` on the same host. After acquiring the QA lock, QA ran `make run`, verified byte-identical app and CLI copies with `cmp`, and used `/private/tmp/r818-q2.vp0Bhr/Runner 818 QA Rerun.app` (`com.wycstudios.runner.qa818rerun`) for native input. The development CLI confirmed the `runner-dev` endpoint. `project create` without `--path` returned `cwd: null` for `QA 818 vp0Bhr`. `session start --shell --project` started the original shell in the scratch `origin` folder.

| Check | Result | Observation | Local evidence under `/private/tmp/r818-q2.vp0Bhr/evidence/` |
| --- | --- | --- | --- |
| Live cwd · macOS project launcher | Passed | From the same shell tab, `cd ../cd-first-818` and `cd ../cd-second-818` each changed the default folder shown by `⌘N` without touching the folder picker. `⌘T` from the second launcher opened a fresh terminal. Native `pwd -P` and development CLI `session list` both showed `/private/tmp/r818-q2.vp0Bhr/cd-second-818`. | `project-created.json`, `launcher-first.png`, `launcher-second-after-prompt.png`, `shell-pwd.png`, `owned-shells.json` |
| Live cwd · immediate launcher timing observation | Failed on first attempt | A `⌘N` sent directly after Return for the second `cd`, before QA confirmed the updated prompt, showed the first folder. QA dismissed the launcher, verified the second prompt, and reopened it. The second folder then appeared without manual selection. | `launcher-second.png`, `source-after-second-attempt.png`, `launcher-second-after-prompt.png` |
| Shell title · macOS zsh | Passed in initial run | The reviewed delta changed documentation only. The initial pass applies to the same implementation. | `shell-title.png` in the initial run's evidence directory |
| Live cwd and Shell title · Windows | Blocked | No Windows live check was run. | — |

The required macOS checks passed with the clarified project-launcher scope. The immediate-open observation is recorded separately from the check after the directory change was visible. Windows remains pending, so `needs-live-test` stays on the PR.

QA closed both owned shell tabs, verified the test project had zero sessions, removed only the owned project, and confirmed it was absent. QA restored the sidebar view, quit and unregistered the wrapper, stopped the development daemon, removed the three empty scratch folders, and released the QA lock. The wrapper and evidence remain available locally.
