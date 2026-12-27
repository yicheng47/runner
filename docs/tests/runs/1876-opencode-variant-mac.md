# #1876 OpenCode model variant · macOS live QA

## R1 · Candidate and fixture

Clean unpushed candidate `3e4e410d05dbfe8223115341c91d11df9f745c4b` on `fix/1876-opencode-variant`, built in that worktree with `make run` and `NO_COLOR` removed under the QA lock. Runner `0.22.3 (dev)`, CLI `0.22.3`, arm64 Mac Studio, macOS 26.6.2 (25G83). The temporary wrapper was byte-identical to the candidate app and CLI. [Build and fixture evidence](/private/tmp/q1876o.SWlwmZ/evidence)

OpenCode v2.3.2 ran with a private home, configuration, state and database. The only enabled provider and the only credential present were DeepSeek. The native model listing confirmed `deepseek/deepseek-flash`; the fixture pinned it as both the default and small model, and Runner explicitly requested it with `low`. The fixture seeded the native model-state shape with DeepSeek Flash's stored `high`, as on the original Mac run. The DeepSeek credential was accessed via a disposable symlink to the existing auth file. The unchanged auth and native state hashes were verified at cleanup.

The native database was queried read-only for each owned `ses_…` key. The assistant message's `model` recorded the effective provider, model and variant independently of the Runner request. The caption showed DeepSeek Flash before every bounded turn, and the persisted model was verified before each resume. User inputs asked for only a marker and no tools.

| Check | Result | Observation and evidence |
| --- | --- | --- |
| RT-LIFE-03 · fresh launch and first effective variant | **Failed** | Runner recorded `deepseek/deepseek-flash` and `low`. The first ready capture and a settled capture before any input both showed `high`. The ORIGINAL turn returned its marker and the OpenCode DB recorded `deepseek/deepseek-flash` with `high`. Evidence `03–08`. |
| RT-LIFE-08 · /new before any native override | **Passed rekey and history. Failed variant.** | `/new` opened an empty selected root and NEW completed with a different key. Its native root had no parent and no ORIGINAL marker. Both the pre-input caption and the actual assistant variant were `high` with Runner still recording `low`. Evidence `09–12`. |
| RT-LIFE-09 · stop/resume the NEW key and blind recall | **Passed key and recall. Failed variant.** | The selected NEW history and captured key survived stop/resume, and a prompt containing neither marker returned only NEW. The native caption and recall turn still used `high`. Evidence `13–16`. |
| RT-LIFE-03 · explicit native override and resume | Passed | Ctrl+T visibly selected `max` from the already-effective `high`, which made the intentional choice distinguishable from the seeded preference and Runner's `low`. The following marker turn executed as Max. Stop/resume retained the same key, the Max caption and the Max effective variant on the resumed marker turn. Runner metadata remained `low`. Evidence `17–23`. |
| RT-LIFE-03 · fresh root after resume | **Failed** | `/new` opened another empty root and completed the FRESH-AFTER turn at a third key. Both its pre-input caption and its recorded assistant variant inherited `max` where `low` was requested. Both prior native root snapshots remained byte-identical through this last check. Evidence `24–26`. |

The failures affect native execution as well as the caption on the tested version. A newer OpenCode version was outside this run. No child conversation was deliberately launched in this live matrix. The required fresh-root variant behavior remains open for correction and retest.

## Cleanup

Archived the only owned Runner chat and verified zero live sessions. Quit and unregistered the private app, stopped both the bootstrap and test daemons, verified no owned OpenCode process retained the fixture directory, and released the QA lock. Removed only the disposable auth symlink. Preserved the fixture's database, evidence and all three native histories. [Cleanup](/private/tmp/q1876o.SWlwmZ/evidence/28-cleanup.txt)

**FAILED** on the reviewed candidate. The fresh and new root variant checks require correction. Rekey, selected history isolation, blind recall and native override persistence passed.

## R2 · Candidate and fixture

Reviewed unpushed candidate `2360f168409dff85c5827b4efbea37660ac47b89` on `fix/1876-opencode-variant`. The tracked tree was clean and the untracked R1 record was present at launch. Built with `make run` in that worktree under the QA lock with `NO_COLOR` removed. The private wrapper matched the candidate app and CLI binaries byte-for-byte. Runner `0.22.3 (dev)`, CLI `0.22.3`, OpenCode v2.3.2, arm64 Mac Studio, macOS 26.6.2 (25G83). [R2 build, captures and raw evidence](/private/tmp/q1876r2.W77rh9/evidence)

Recreated R1's private DeepSeek-only config and exact native `model.json` seed with DeepSeek Flash at `high`. The configured default and small model, Runner's requested model and every observed effective assistant model were `deepseek/deepseek-flash`. Before each turn, verified the native DeepSeek caption. Before each resume, verified the persisted Runner request, the DeepSeek-only config and the owned native assistant model. Every checkpoint verified the original private native `model.json` hash. The app-managed state copy initially matched the native seed semantically with only `variant["deepseek/deepseek-flash"]` set to `low`. All native database reads were read-only and scoped to the three owned roots.

| Check | Result | Observation and evidence |
| --- | --- | --- |
| RT-LIFE-03 · fresh launch | Passed | Runner requested Low, and the first ready and settled OpenCode captions both showed Low before input. The ORIGINAL marker had exactly one stored user turn and one ACK in a native root with no parent. Its assistant model recorded DeepSeek Flash Low. Evidence `03–07`. |
| RT-LIFE-08 · /new before any override | Passed | `/new` selected an empty editor with Low before input. The NEW marker completed at Low. Runner captured a new key with no parent and no ORIGINAL marker in that root. Evidence `08–09`. |
| RT-LIFE-09 · stop/resume and blind recall | Passed | Runner resumed the same NEW key. The native caption stayed Low, and a question containing neither marker recalled only `Q1876-R2-NEW-8M3K`. The native assistant row recorded Low. Evidence `10–11`. |
| RT-LIFE-03 · intentional High and resume | Passed | Ctrl+T visibly selected High. The next assistant row recorded High, and stop/resume preserved the same key and High in the caption and next assistant row. Runner continued to record the requested Low. The isolated state copy recorded High before stopping and Low again on resume, while the resumed native root retained High. Evidence `12–15`. |
| RT-LIFE-03 · fresh root after resuming High | Passed | `/new` created a third parentless root and showed Low before input. Its assistant completed the FRESH-AFTER turn at Low. Read-only snapshots of both preceding native roots matched their earlier snapshots byte-for-byte. Evidence `16–18`. |
| Native preference isolation | Passed | The original private native file retained its starting High and matched its baseline bytes at every checkpoint and after cleanup. The existing user auth and model-state files also matched their starting hashes. Evidence `01-native-model-before.json`, `19-native-model-final.json` and `20-cleanup.txt`. |

The first paste attempt preceded explicit prompt focus. The Runner input recorder showed no delivered input and the chat still had no native key, so the prompt was clicked before retrying. The resulting ORIGINAL root contained exactly one user turn. OpenCode v2.3.2 is the scope of this run.

Archived the only owned Runner chat and verified zero live sessions. Quit and unregistered the private app, stopped the private daemons and verified the fixture socket and process were gone. Removed only the fixture's credential symlink, preserved the private database and raw evidence, and released the QA lock.

**NO REMAINING MUST-FIX QA ISSUES** for the selected macOS OpenCode checks on the R2 candidate.
