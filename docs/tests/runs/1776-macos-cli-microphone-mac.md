# #1776 · Local CLI microphone access on macOS

## Attempt 1 · 2026-12-19

- Reviewed candidate `55925ac9c0e1f0da8b3809af136a9d7d3ae6db49` on `fix/1776-macos-cli-microphone`. The worktree was clean at build time. Runner 0.22.1 (dev), macOS 26.6.2 (25G83), arm64, Codex CLI 0.178.0 and Antigravity CLI 1.6.1.
- Acquired the QA lock with `script/qa-lock acquire --timeout 540`. Ran `make run` with `NO_COLOR` omitted and `CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER=/private/tmp/r1776.AcmHEx/build-launch` so Cargo launched the signed wrapper through LaunchServices. Used separate private homes and development namespaces for the denial and consent wrappers. Their bundle IDs were `com.wycstudios.runner.qa1776-AcmHEx.deny` and `com.wycstudios.runner.qa1776-AcmHEx.allow`. Agent sign-ins were available through links to the existing auth files. Agent settings and conversation stores were private to the fixture.
- Copied the exact development build outputs before signing. Both wrappers carried the candidate's stated microphone purpose. Both apps and sidecars passed `codesign --verify --deep --strict` and had the hardened runtime flag. Only the enclosing app carried `com.apple.security.device.audio-input`. The denial wrapper (PID 91283) launched its private `runnerd` (PID 91562), with the daemon matching the signed CLI byte for byte. These were ad-hoc debug test signatures, with no Developer ID, timestamp, notarization or Sparkle. See `deny-signatures.txt`, `allow-signatures.txt` and `deny-status.json`.
- Started only owned runtime-only chats in fresh canonical scratch folders with the isolated development CLI. Entered the prompts and observed the ACKs in the native Runner window. GPT-5.4 Mini had been retired and Gemini 3.8 Flash fell back to Gemini Neon High, so the measured turns used GPT-6 Luna Low and Gemini Helium Low. No prompt was sent during those model preflights.
- Evidence is local to `/private/tmp/r1776.AcmHEx/evidence/`. The Antigravity ACK screenshot is cropped to remove the account header. The TCC digest records only timestamps and microphone subjects. Its two requests came from the computer-use service during its own preflight.

| Check | Result | Observations and evidence |
| --- | --- | --- |
| Startup · signed Runner QA Denial | Passed | Opened with no microphone prompt or TCC microphone request attributed to the candidate. See `deny-startup.png` and `text-microphone-attribution.txt`. |
| RT-LIFE-01 text · Codex | Passed | Exact `ACK QA-1776-CODEX`, Working → Idle/Completed, recorded conversation key and no microphone prompt. See `deny-codex-ack.png`, `deny-codex-state.jsonl` and `deny-codex-final.json`. |
| RT-LIFE-01 text · Antigravity | Passed | Exact `ACK QA-1776-AGY`, Working → Idle/Completed, recorded conversation key and no microphone prompt. See `deny-agy-ack.png` and `deny-agy-state.jsonl`. |
| Microphone denial · Codex and Antigravity | Blocked | No verified isolated audio input. Awaiting coordinated mic mute before invoking native voice, so a preexisting permission under an unexpected TCC identity cannot lead to ambient capture. No denial decision or voice attribution was observed. |
| Microphone consent and capture · Codex and Antigravity | Blocked | The signed consent wrapper is ready. Awaiting controlled input and consent through Runner. No permission grant, capture or transmission was attempted. |
| Keep running, reopen and retry voice | Blocked | Requires a verified consent and capture trial. Same-daemon voice attribution remains unverified. |

The live matrix is incomplete. Keep `needs-live-test` while voice checks remain open.

### Cleanup

Archived all four fixture chats, including the two model preflights, and verified the private session list was empty. Quit the denial wrapper by terminating only its verified PID after the native quit control stopped responding. Stopped its private daemon and the QA log stream, unregistered the denial wrapper, and verified no fixture process or daemon socket remained. The consent wrapper had never launched or registered. Released the shared QA lock while awaiting coordination. Retained the private fixtures and evidence for the retry. No TCC settings or existing grants were changed.

## Attempt 2 · 2026-12-19

Jason deferred voice capture and directed QA to continue the denial and packaging checks while keeping `needs-live-test`. He did not authorize granting access or capturing or transmitting speech. The build was still `55925ac9c0e1f0da8b3809af136a9d7d3ae6db49` and the only working-tree addition was this QA record. The OS and CLI versions were unchanged. macOS listed a Scarlett 2i2 as its default input and SMSL USB AUDIO as its default output during this attempt. QA did not change the devices.

Reacquired the QA lock, reverified strict deep signing on the original wrappers and relaunched the existing denial wrapper with a fresh private daemon. Before invoking voice, checked the Microphone settings list for existing grants and confirmed that Runner, runnerd, Antigravity and Codex shared the disposable app's responsible PID 74836. For the Codex-only retry, copied the same binaries into a fresh wrapper with identity `com.wycstudios.runner.qa1776-AcmHEx.codex-only` and a new private home. Its app and sidecar passed strict verification, the enclosing app retained the microphone entitlement, and its private daemon matched the signed sidecar. See `denial-r2-responsibility-before.txt`, `denial-r2-status.json`, `denial-r2-codex-only-signature.txt` and `denial-r2-codex-only-status.json`.

| Check | Result | Observations and evidence |
| --- | --- | --- |
| Native voice request · Codex 0.178.0 | Failed | In an owned Codex chat without a grant, entered `/voice` and expected a microphone prompt for the responsible Runner app. Codex showed Connecting, then reported that the voice audio devices could not open. This reproduced in a fresh Codex-only bundle with no prior Antigravity request. TCC attributed `com.openai.codex.voice-host` to each signed app and logged microphone preflights `430.1773` and `430.1776` with `authValue=1, authReason=0`. No microphone prompt was observed for Codex. See `denial-r2-codex-only-failed.jpg`, `denial-r2-codex-only-result.txt` and `denial-r2-mic-tcc.txt`. |
| Native voice request · Antigravity 1.6.1 | Passed | In the owned Antigravity chat, `/voice` entered macOS's microphone prompting path. TCC attributed the asynchronous request `76360.3` to `com.wycstudios.runner.qa1776-AcmHEx.deny` and recorded `AUTHREQ_PROMPTING` for that subject. See `denial-r2-agy-waiting.jpg` for the candidate UI and `denial-r2-mic-tcc.txt` for evidence of the system prompt. |
| Explicit microphone denial · Antigravity and Codex | Blocked | Native computer use refused access to the macOS permission dialog owner for Antigravity. QA closed the requesting chat without making a permission decision. Codex never presented a dialog in either identity. A persisted **Don't Allow** decision was not verified. |
| Microphone consent and capture · Antigravity and Codex | Blocked | Deferred by Jason. No grant, audio capture or speech transmission. The Codex failure was observed with no grant. Its behavior after consent remains unknown. |
| Keep running, reopen and retry voice | Blocked | The consent and capture prerequisite is pending. |

The text checks from Attempt 1 stand. The Codex request failure and the incomplete microphone matrix keep `needs-live-test` open. The evidence establishes process attribution for both CLIs and a prompt for Antigravity. It does not establish that Codex can prompt or capture using only the packaging change.

### Cleanup

Archived the two denial-wrapper chats and the Codex-only retry chat. Verified empty fixture session lists and quit both wrappers natively. Stopped the two private daemons and the scoped TCC log stream, unregistered the wrappers, verified there were no remaining fixture processes or sockets, and released the QA lock. Preserved the scratch fixtures and sanitized evidence under `/private/tmp/r1776.AcmHEx/evidence/`. QA selected no permission decision and reset no existing grant.

## Attempt 3 · 2026-12-19

The coder traced the two Attempt 2 Codex failures to the unanswered Antigravity microphone prompt. The prior Antigravity CoreAudio request unblocked at 23:23:06.014 after the pending dialogs were dismissed. The queued CoreAudio threads from both Codex attempts opened their TCC connections within 1 ms, after their requesting processes had exited. The second bundle ID had isolated the permission identity while sharing the system CoreAudio service. See `denial-r2-system-prompt-release.txt`. The original failed runs stand as observations with this fixture limitation.

Retested only Codex's first-use microphone request on the same Runner candidate and macOS build. Held the shared QA lock and signed a fresh wrapper with bundle ID `com.wycstudios.runner.qa1776-AcmHEx.codex-retry`, matching the prior entitlement, purpose string, hardened flags and strict verification. No Antigravity process was started. The host installation had moved to Codex 0.179.0, so the retry used the official 0.178.0 arm64 executable and helper from the existing npm cache, located through the isolated app's launch PATH. The transcript confirmed 0.178.0. A 0.179.0 startup preflight was archived before any voice action. Native Computer Use returned a pipe startup error after reconnect attempts, so the voice command was submitted through the private development CLI into the exact candidate's app-spawned PTY. This provides TCC and terminal evidence without native dialog screenshots.

| Check | Result | Observations and evidence |
| --- | --- | --- |
| First-use microphone request · Codex 0.178.0 | Passed | After `/voice`, TCC attributed `com.openai.codex.voice-host` (PID 10696) to the signed retry app (PID 10494). At 23:29:49.288, request `430.1786` reached `AUTHREQ_PROMPTING` for `kTCCServiceMicrophone`. This confirms the checkpoint that failed in Attempt 2. See `denial-r3-mic-tcc.txt` and `denial-r3-signatures.txt`. |
| Native denial, consent and capture · Codex | Blocked | The Codex terminal eventually reported an audio-device connection failure while permission was pending. QA archived the chat and stopped the app and daemon at 23:30:04 without acting on the prompt. TCC recorded an Allow decision for the disposable identity at 23:30:12.914 after teardown. CoreAudio then logged that the requesting client object was gone. The grant remains scoped to the disposable identity. QA did not relaunch it, and this does not establish a consent-and-capture pass. See `denial-r3-codex-terminal.txt`, `denial-r3-mic-tcc.txt` and `denial-r3-permission-after-teardown.txt`. |

Both CLIs reached macOS microphone prompting under the candidate's signed app identity across the attempts. A user-selected denial, controlled audio capture after consent, and voice after Keep running and reopening remain unverified. Keep `needs-live-test`.

### Cleanup

Archived both owned Codex chats and confirmed the private session list was empty. Stopped only the retry app by its verified PID because native control was unavailable, shut down its private daemon, unregistered the wrapper, and stopped the scoped log stream. Verified no fixture process or daemon socket remained and released the QA lock. Preserved the fixture and evidence. QA did not grant access, record audio, transmit speech or reset any privacy decision.
