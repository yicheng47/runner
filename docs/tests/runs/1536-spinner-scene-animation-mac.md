# #1536 spinner animation macOS live QA

## 2026-11-30 — `d90b1062`

The working-agent CPU and redraw checks, macOS visual checks, and terminal interaction passed. `TERM-PERF-02` passed within its 10–15% note band at 20 Hz, with two shell measurements exceeding the brief’s stricter <10% target. Native macOS Reduce Motion and native Windows and Linux coverage remain unverified.

Tested `d90b1062d1f6944d96bd20755870acb59b460357` from a clean `fix/1536-spinner-scene-animation` worktree. Mac Studio (M3 Ultra, 28 logical cores), macOS 26.6.2 (25G83), and a 120 Hz main display. Runner 0.20.5 dev and CLI 0.20.5 were built with `env -u NO_COLOR ZIG="$HOME/.local/share/zig/0.17.0/zig" make run` under the shared QA lock, using this worktree’s own target directory. Native computer use targeted a byte-identical app and CLI wrapper. The development CLI reported the `com.wycstudios.runner-dev/runnerd.sock` endpoint. Evidence is in the [scratch run](/private/tmp/runner-1536.ASEvWG). Screenshot and log names below are relative to `evidence/`.

| Check | Result | Observed behavior and evidence |
| --- | --- | --- |
| `TERM-PERF-02`, idle baseline | Passed | One visible idle pi chat with the Active sidebar. `idle-pi.png`, `idle/top.txt`, `idle/runner.sample.txt`. |
| `TERM-PERF-02`, shell spinner in one pane and alongside an idle pane | Passed under the suite threshold | The 20 Hz probes completed 600 updates each and kept the adjacent pane’s text. Peaks were 13.1% single and 10.9% split, above the brief’s <10% target. The 10 Hz split peaked at 5.5%. `shell-single-running.png`, `shell-split-running.png`, `shell-split-10hz-running.png`, corresponding `top.txt`, samples and helper logs. |
| Working agent CPU and redraw | Passed | Visible pi on DeepSeek Flash at low effort ran `sleep 60` with no command output and a changing elapsed-time line. Runner used 7.0–8.1%, compared with the 30.9–35.5% previously reported in #1536. With the same agent still working and an idle shell visible, Runner used 2.7–3.6%. That sample contained zero `Window::draw`, `Sidebar::render_sidebar_contents`, `Scene::replay`, and `BoundsTree::insert` samples on the main thread. `working-pi-a.png`, `working-pi-b.png`, `shell-new.png`, and the `working-pi/` and `working-pi-hidden/` profiles. |
| Dark and Light sidebar rotation, normal and narrow widths | Passed | Two pi chats running bounded `sleep 120` calls showed centered arcs with matching phase and no clipping in all four variants. Native captures show successive rotation poses. Widths were approximately 228 and 200 app units at 140% zoom. `{dark,light}-{normal,narrow}-two-working.png` and `*-spinner-strip.png`. |
| Non-sidebar spinner | Passed | The Working status spinner in the pane header rotated in place without clipping. `working-pi-a.png`, `working-pi-b.png`, `pane-header-spinner-strip.png`. |
| Terminal interaction while two agents worked | Passed | A native scroll gesture changed the right pane from history lines 151–180 to 89–120. Typing and submitting `echo QA1536-TYPING-OK` in the left pane returned the marker, with the right pane still on the same history. `light-normal-shell-split.png`, `two-working-scroll-history.png`, `two-working-typed-marker.png`. |
| Native macOS Reduce Motion | Skipped | Changing the system-wide accessibility setting through computer use requires action-time confirmation. This run left the setting alone. The reviewed automated tests cover Reduce Motion for the SVG spinner and the three capped animations. |
| Native Windows (DirectX) and Linux (WGPU) | Skipped | This mission’s live runner was macOS. Native visual and CPU checks remain unverified on both platforms. |

## CPU and samples

The sidebar stayed visible in Active view. Measured the wrapper and the development daemon with `top -l 5 -s 2 -pid 70026 -pid 68925 -stats pid,cpu,command`, then sampled each PID for three seconds with `/usr/bin/sample`. Values are percent of one core, reported as median [range] across the four intervals after warm-up. System idle was 71.9–83.7% across the primary matrix and 65.2–71.5% during the supplemental 10 Hz split probe. Sibling tests and another background process were active. Each case’s `host.txt` and `top.txt` retain the load snapshots.

| Visible workload | Runner % | runnerd % |
| --- | ---: | ---: |
| Idle pi chat | 0.30 [0.0–0.9] | 0.20 [0.2–0.2] |
| 20 Hz shell spinner, one pane | 12.05 [9.4–13.1] | 2.95 [2.0–3.4] |
| Working pi chat during `sleep 60` | 7.35 [7.0–8.1] | 1.40 [1.3–1.5] |
| Idle shell with pi still working in the sidebar | 3.00 [2.7–3.6] | 2.55 [2.2–2.9] |
| 20 Hz shell spinner, split with idle shell | 9.50 [8.8–10.9] | 1.70 [1.6–1.9] |
| 10 Hz shell spinner, split with idle shell | 5.40 [4.5–5.5] | 0.90 [0.8–1.0] |

The visible pi sample included 99 `Window::draw` samples out of 2,528 main-thread samples while pi refreshed its elapsed-time line. The same working session with the idle shell visible had zero `Window::draw` samples out of 2,533, with the sidebar spinner still visible. The split 20 Hz stream had two `Scene::replay` samples and zero `BoundsTree::insert` samples under the display-link stack. The busy-agent measurements cover the quiet tool-call workload for #840. This run did not compare sustained model output against a local baseline.

The supplemental 10 Hz single-pane run was excluded from the verdict. Sibling test suites saturated the host during acquisition, with 0.1–3.2% system idle. Its raw profile and screenshot remain under `shell-single-10hz/` and `shell-single-10hz-running.png`.

## Cleanup

Stopped the two owned shell sessions, archived both owned pi chats, and verified none remained in Recents and there were no surviving QA processes. Restored the original Dark mode, exact sidebar width, visibility and All Items filter from the backup. Quit and unregistered only the QA wrapper, stopped the development daemon started by this run, and released the QA lock. Conversation history, helper logs and screenshots remain in the scratch run.
