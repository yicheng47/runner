# #1337 Codex live theme refresh — macOS live QA

## 2026-12-13 — Passed

All selected macOS checks passed on reviewed candidate `6fb7322d58dcb9cefb40254425d9297c3df45129`. The existing submitted prompt and empty composer repainted across mode changes, same-mode theme changes, and Command Palette previews. Both test turns completed in the same Codex process and conversation.

### Candidate and method

Repository `yicheng47/runner`, branch `fix/1337-codex-live-theme-refresh`, base `cdb8159e3b51edb965d31b19c6592be2eb9d12d0`. The named worktree was clean before and after the build. The tracked diff SHA-256 was `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`. Mission `01M9PRDV2M38BYHMM60464NN2N` and the coder’s reviewed handoff authorized the selected checks. QA acquired the shared lock before building with `make run` using the worktree’s `target/`. Automated validation was reported separately by the coder.

macOS 26.6.2 (25G83), arm64, Runner `0.21.4 (dev)`, CLI `0.21.4`, Codex CLI `0.177.3`, Rust and Cargo `1.100.1`, Zig `0.17.1`. The Codex chat used GPT-6-Luna, low effort, standard speed and its existing permission defaults. The session environment reported `TERM_PROGRAM=ghostty` and no `TERM_PROGRAM_VERSION`.

The normal development daemon had a pre-existing session, so the run used a disposable Runner home at `/private/tmp/q1337.W9VQ36` with the existing Codex sign-in. `make run` launched a bare private candidate, which QA stopped before starting the byte-identical `Runner QA1337.app` wrapper. App SHA-256 `b152f0543666212d30d985581bab6cb4fb4c80651a75c88abeab4a15e9d22f2a`, CLI SHA-256 `d75b2641ff1aed3dbe994a29cb2aafa2c699cd165c1b1298441a2c49c649965c`. The running wrapper was PID 13510 at the copied executable path, and the byte-identical development CLI reported outside-mission mode and the private `com.wycstudios.runner-dev/runnerd.sock` endpoint, served by PID 12679. Launches omitted `NO_COLOR` and the coordinating mission variables. Initial native welcome dismissal and Settings navigation confirmed computer-use control before chat testing.

Evidence root `/private/tmp/q1337.W9VQ36/evidence/` contains `plan.md`, `git-status.txt`, `make-run.log`, `binary-hashes.txt`, `running-identity.txt`, `dev-status.json` and the native screenshots and accessibility captures named below. `chat-dark.json` and `chat-after-input.json` confirm the same Runner session, Codex conversation key and start time, with completed outcome. `codex-process-final-live.txt` confirms PID 14692 was still running with its original start time after the theme and input checks.

### Results

| Check | Result | Observations and screenshots |
| --- | --- | --- |
| #1337, SET-THEME-02, WS-PALETTE-03 adapted — dark ↔ light and preview | Passed | Submitted `Reply with OK` in Runner Dark. Settings → Appearance → Light repainted the original submitted row and composer to the light palette, without stale dark blocks. From Gruvbox Light, `⇧⌘P` → Switch theme → Runner preview repainted the original row and composer while the picker was open. Escape restored Gruvbox Light. Applying Runner Dark repainted both surfaces again. `09-runner-dark-idle.jpg`, `11-runner-light-after-settings.jpg`, `15-runner-theme-options.jpg`, `16-dark-preview-dismissed.jpg`, `17-runner-dark-reapplied.jpg`. |
| SET-THEME-02 adapted — light → light and dark → dark | Passed | Runner Light → Gruvbox Light changed the row and composer from cool cream to warmer yellow. Runner Dark → Catppuccin Mocha changed both from charcoal gray to purple-gray. Both changes were visible in preview and after applying, with the original prompt and `OK` response still on screen. `11-runner-light-after-settings.jpg`, `13-gruvbox-light-preview.jpg`, `14-gruvbox-light-applied.jpg`, `17-runner-dark-reapplied.jpg`, `18-mocha-preview.jpg`, `19-mocha-applied.jpg`. |
| TERM-INPUT-05 adapted — Codex input and rendering | Passed | Typed `Reply with OK2`. Two Option+Left presses moved the cursor to `with` and two Option+Right presses moved it back to the end. Shift+Return inserted a second line while the session stayed idle. Native paste inserted `中文测试` on that line. Return submitted both lines, the composer reset, and Codex returned `OK2`. There were no stray characters, visible escape sequences, or malformed Latin or CJK glyphs. `20-latin-draft-end.jpg` through `23-shift-return-newline.jpg`, plus `25-cjk-multiline-draft-native-paste.jpg` through `27-multiline-reply-ok2.jpg`. |

The first immediate Return after computer-use text entry inserted a newline in the unsent draft (`06-runner-dark-submit.jpg`). Removed that newline, captured the one-line draft, then submitted with a separate Return. The computer-use `typeText` call did not insert CJK characters (`24-cjk-multiline-draft.jpg`). Native paste provided the CJK rendering and submission evidence. IME composition was outside the selected cases. The Codex warning counter showed three from startup through the completed check.

Linux live coverage was skipped on this host. Windows live refresh remains unavailable in Codex CLI `0.177.3`. The run restored Runner’s Auto mode, with macOS system appearance left at its existing value throughout.

### Cleanup

The ledger contains one direct chat, `01M9PTFFKGVHVDC0BCWGTA9ZVY`, in the canonical scratch folder `chat/`, and zero test missions, roles or crews. QA stopped and archived the chat, confirmed an empty recent-session list and recorded the archive timestamp in `chat-final.json`. Native Recents also showed the chat gone (`29-owned-chat-absent-from-recents.jpg`). Conversation history is preserved.

Restored the private app’s original Auto, Runner Light, Runner Dark and Glass values (`28-restored-appearance.jpg`, `appearance-before-after.jsonl`). Removed the scratch chat’s sole trust entry from the private Codex config (`private-trust-cleanup.diff`). The shared Codex config matched the original bytes. Quit the wrapper, stopped the private daemon, unregistered the wrapper, verified that the owned PIDs and private socket were gone, and released the lock. `final-processes.txt` lists the pre-existing installed and development processes that were still running. The frozen binaries and evidence remain in the scratch root.
