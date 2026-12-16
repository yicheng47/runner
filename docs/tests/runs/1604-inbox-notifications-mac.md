# #1604 inbox notifications — macOS live QA

## Candidate and environment

- Candidate `0261acb23e24d725ab8adbae592f5c8d8ac09202`, branch `fix/1604-inbox-notifications`, from the issue worktree. The tree was clean at build. The reviewer cleared this snapshot before the handoff.
- macOS 26.6.2 (25G83), arm64, Runner app and CLI 0.22.0 (dev), Codex CLI 0.177.4, `gpt-6-luna` at low effort and standard speed through the existing Codex sign-in. The receiver used the role's default permission mode.
- Acquired `script/qa-lock acquire --timeout 540`, then used `make run` with the implementation mission's environment and `NO_COLOR` cleared. The normal development daemon already had live sessions, so the build and wrapper ran under a private `HOME` in `/private/tmp/q1604.zIVCXF/home`. The build used the issue worktree's own Cargo target directory. The absolute development CLI reported the isolated `com.wycstudios.runner-dev/runnerd.sock` endpoint and outside-mission mode.
- After the bare candidate app started, stopped it and launched `Runner 1604 QA.app`, bundle ID `com.wycstudios.runner.qa1604`, from byte-identical app and sidecar copies. App SHA-256 `5a5c36998023a4f628a90d90398c0d8c00ef45fbe35ac3344940ec9037146b09`. Sidecar and private daemon SHA-256 `36cfc98cc265d80b18946d9e648a3749e349a15798df62b4825f3fb453aef3c7`. Evidence includes `make-run.log`, `artifact-hashes.txt`, `status.json` and `daemon-status.json`.
- Used native macOS computer use for the wrapper's launcher, mission pane, prompts and draft. Used the version-matched development CLI for fixture creation, addressed messages, status and feed. The mission was `01M9YR4HBCY1N05FPEBBVR2899`, receiver `@lead`, session `01M9YR4HBED4G8KN004N9TE6ZA`, and fixture cwd `/private/tmp/q1604.zIVCXF/mission`. Evidence root is `/private/tmp/q1604.zIVCXF/evidence/`.

## Selected checks

- MIS-MSG-01 exercises delivery and reading in Working and Idle because both sends now use the same eligibility check.
- MIS-DRAFT-05 exercises covering reads while an actual draft holds a notice because holds and indicators now follow notice eligibility.
- The #1604 reproduction exercises the distinction between a confirmed notification and unread mail over two 120-second windows and a 30-second reconciliation interval.

The fixture's first deferral wording led Codex to start a wait tool during setup. I cancelled that turn and used a final-response-only prompt before posting A. The scored interval started from the idle completion of A and used the same agent process throughout. The Codex footer showed four warnings before any scored post. Runner's mission warnings and inbox hold logs were checked separately.

## Results

All three selected macOS Codex checks passed. No required live check remains unresolved.

| Check | Result | Observation and evidence |
| --- | --- | --- |
| #1604 confirmed notice and unread mail | Passed | A produced one native notice for one message. The daemon logged `Confirmed` at 06:21:50.327903 UTC. The same session remained Idle through the 271.033-second sample with one total attempt, zero inbox reads and zero mission warnings. The native pane showed no Inbox waiting pill or Deliver now action. B produced one more notice, for two messages, confirmed at 06:26:27.723162 UTC. The first unfiltered read returned A then B, with one watermark through B. The second read was empty. See `a-idle-visual.png`, `a-after-two-windows-and-tick.png`, `a-quiet-timing.txt`, `a-before-b-feed.json`, `b-single-notice-count-two.png`, `b-before-read-router.log`, `ab-read-completed.png`, and `qa1604-first.txt` / `qa1604-second.txt`. |
| MIS-MSG-01 Working | Passed | One addressed message posted during the bounded Working shell turn generated one native notice and one `Confirmed` outcome. The covering read at 06:27:43.770025 UTC preceded Idle at 06:27:44.941505 UTC. The second read was empty. See `working-notice-visible.png`, `working-read-completed.png`, `working-after-read-feed.json`, `working-after-read-router.log`, and `work-first.txt` / `work-second.txt`. |
| MIS-MSG-01 Idle | Passed | One addressed message to the Idle member generated one native notice, one `Confirmed` outcome and one covering read. The second read was empty. See `idle-notice-native.png`, `draft-held-pill.png` for the final native ACK, `idle-after-read-feed.json`, `idle-after-read-router.log`, and `idle-first.txt` / `idle-second.txt`. |
| MIS-DRAFT-05 covering read behind a draft | Passed | An unsent draft stayed intact as the notice entered a `Drafting` hold and displayed Inbox waiting and Deliver now. The authorized recipient-side `runner msg read` advanced through the held message and released the hold. The pill and action disappeared while the draft text was still present. The first Ctrl+U cleared only the text before the caret. I moved to the end of the line and used Ctrl+U again, then verified the empty composer before timing the reconciliation interval. After the next reconciliation interval the recipient had the original Idle event, with zero extra notice attempts, submissions, reads or warnings. See `draft-held-pill.png`, `draft-ack-cleared-pill-kept-text.png`, `draft-after-reconcile.png`, `draft-covering-read.txt`, `draft-after-reconcile-router.log` and `draft-after-reconcile-feed.json`. |

| Post | Message ID | Covering inbox read ID |
| --- | --- | --- |
| A | `01M9YR78JPPGG1EX3WJS8XHT0T` | `01M9YRGAC0ET415DHZ8GBQHPX4` (through B) |
| B | `01M9YRFQEQE83J05BWDQ3QA7T2` | `01M9YRGAC0ET415DHZ8GBQHPX4` |
| Working | `01M9YRH5JC9E2XKBE510X9QCCB` | `01M9YRJ3GTHJYWH01WFEC0G7P4` |
| Idle | `01M9YRJJMP97T4JEGT0QNZXYF2` | `01M9YRJNM83K8KBBW02A4M9C2C` |
| Draft held | `01M9YRK5Z2HDH77A9SYJRQBXRZ` | `01M9YRKEQJBTX54ZENHPTKMTZD` |

## Cleanup

Stopped and archived the owned test mission and verified zero live sessions and a stopped receiver. Quit the candidate wrapper, stopped the private daemon, unregistered the bundle and verified that the wrapper, daemon and test Codex process exited. The existing development daemon retained PID 18770. Removed the fixture trust stanza from the private Codex config and verified the shared Codex configuration remained byte-identical. Released the QA lock. The temporary role, crew, conversation and evidence remain under the fixture's scratch root.

Runner CLI archive state and process checks are in `cleanup-final-mission.json` and `cleanup-processes.txt`. The automated suite was handled by the coder.
