# #1876 New Tab launcher and Claude paste · macOS live QA

## Candidate and setup

Clean unpushed candidate `f079791356286b03bf5a0502d6a259463a65ce38` on `fix/1876-launcher-and-paste-expectations`. Built and launched from its own worktree with `make run` and `NO_COLOR` removed. Runner and CLI `0.22.3 (dev)` and `0.22.3`, arm64 Mac Studio, macOS 26.6.2 (25G83), Rust 1.100.1. Started native QA after acquiring the lock. The launcher and shell checks used a fresh private development profile. The Claude checks used the normal development profile and existing Claude account with zero pre-existing live sessions. Both wrappers were verified byte-identical to the candidate app and CLI. [Build, identity and raw evidence](/private/tmp/q1876p.NRGVbK/evidence)

## WS-CREATE-01

| Check | Result | Observation and evidence |
| --- | --- | --- |
| ⌘N from a focused terminal | Passed | ⌘N opened the standalone inline launcher. Typing `qa1876` without clicking filtered to the highlighted QA role. The inventory still held only the original terminal. One Enter started exactly one Codex chat with its own tab ID and went directly to its native welcome screen. Its working directory was the disposable project. No Codex sign-in or model turn was needed. Evidence `05–07` and the before/after CLI inventories. |
| ⌘N from an empty split and ⌘W return | Passed | ⌘D split the occupied Codex chat right. Typed `terminal` into the focused empty pane. ⌘N opened a separate full launcher with an independent empty query, and session and tab inventory stayed unchanged. ⌘W restored the split with `terminal` visible and the caret in the focused right search. Evidence `08–11`. |
| Returned Enter and ⌘T contrast | Passed | A single Enter without another click started exactly one zsh in the right pane. The original Codex peer retained its session, tab and pane IDs and its untouched welcome screen. Split Down created a third empty pane. ⌘T filled it in place with one shell and left both peers and the tab ID intact. Evidence `12–14` and CLI inventories. |

The disposable profile exposed its one-time onboarding screen on the first launcher open. Skipped setup on that profile, closed the provisional launcher and repeated ⌘N from the original terminal. Evidence `03–05`. The prior integrated smoke's result is retained in its own record.

## TERM-INPUT-01

| Check | Result | Observation and evidence |
| --- | --- | --- |
| Runner PTY boundary, plain and bracketed | Passed | A scratch raw-mode receiver in the owned zsh accepted 50 bytes exactly in plain mode and 62 bytes exactly with one `ESC [ 200 ~` / `ESC [ 201 ~` pair. The payload included separate decomposed `65 cc 81` and precomposed `c3 a9` accents, Chinese `e4 b8 ad e6 96 87` and emoji `f0 9f 99 82`. There were no duplicates or extra bytes. Evidence `15–18`, `receiver-plain.bytes` and `receiver-bracketed.bytes`. |
| First-party Claude Code direct and mission terminal | Passed | Claude Code 2.1.353 with `deepseek-flash[1m]`, low effort. Runner's input recorder captured exactly one paste with the original decomposed bytes for each owned prompt. The raw child PTY output already rendered the decomposed field as `c3 a9` before Enter. Each Claude JSONL transcript contained exactly one matching user prompt, with the same precomposition and the other fields byte-exact. Both turns reached Idle/Completed with a visible ACK. Evidence `19–23`, `25–31`. |
| Native non-Runner Claude control | Passed | Ran `/Users/jason/.local/bin/claude --model 'deepseek-flash[1m]' --effort low` in a separate native 120×36 PTY rooted in the same disposable direct-chat directory, with `TERM=xterm-256color` and `COLORTERM=truecolor`. The existing native account and permission settings were used. The native control showed Auto mode, while the existing Runner launch default showed bypass mode. No permission settings were changed. The control received one bracketed paste containing the exact decomposed bytes, drew the same precomposed field before Return and stored the same normalized prompt once. The precomposed accent, Chinese and emoji stayed byte-exact, and the transcript contains the ACK. Evidence `native-command.txt`, `native-claude.input`, `native-claude.vt`, `24-claude-native-draft-redraw.vt` and `31-claude-paste-stage-conformance.json`. |

The three raw redraws used cursor-position sequences between fields. Reconstruction matched those field positions and compared the exact UTF-8 in each field. The matching native control places the decomposition-to-precomposition change in Claude Code's paste processing before the draft redraw and before prompt storage. The Runner boundary retains the exact-byte requirement.

## Cleanup

Stopped the three private shell PTYs and archived the private Codex chat, the regular Claude direct chat and the owned Claude mission. The native control exited via `/exit`. The regular recorder produced traces only for the two owned Runner Claude sessions. All 16 pre-existing development session IDs, statuses and archive timestamps matched the initial snapshot. Shut down both wrappers and daemons and unregistered the wrappers. Removed one private Codex trust entry and two Claude trust entries. All unrelated Claude project values matched their pre-run state. Released the QA lock. The owned scratch history, fixture definitions and evidence remain available. [Cleanup log](/private/tmp/q1876p.NRGVbK/evidence/32-cleanup.txt)

**NO REMAINING MUST-FIX QA ISSUES** for the selected macOS launcher and paste checks on this candidate.
