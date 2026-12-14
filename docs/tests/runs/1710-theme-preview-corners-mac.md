# #1710 — Theme preview corners — macOS QA

## 2026-12-14 — Initial setup attempts

Jason authorized a QA-only run of the theme gallery subset of SET-THEME-01 in the development app. The handoff requests Dark mode with light previews and Light mode with dark previews at 100% and 130%, selected and unselected left corners, the internal divider and keyboard focus separation. No test chat or product runtime is needed. Automated tests and Clippy passed according to the handoff.

The `yicheng47/runner` worktree is on `fix/1710-theme-preview-corners` with HEAD and base `e9d3991caac5553eddc1ad58771968cd057a5ad6`. The binary diff of `appearance.rs` and `tests.rs` under `crates/runner-app/src/surfaces/settings/page/` matched the expected SHA-256 `e4573438fcc409b739bd13581fb746113e9619d16522946bd0e9ef1e9e2c0fc8`. The host is macOS 26.6.2 (25G83), arm64. Coordination used Runner CLI 0.21.4 and Codex CLI 0.177.3. Rust and Cargo are 1.100.1, GNU Make is 3.81 and shell-default Zig is 0.17.1.

Three 540-second setup attempts timed out while mission `01M9SVZDTXYTF29PYN6SJB9Y1G`, handle `qa`, held the shared development lock (holder PID 92606, owner PID 82112). The mission operator received the lock holder and retry status. The candidate app and daemon did not launch during these attempts. The native input check, all four gallery/zoom combinations and keyboard focus checks were **Blocked** for these attempts. No development settings, sessions or windows were changed and no QA-owned app or daemon needed teardown. The fourth attempt acquired the lock at 18:51 CST.

The plan, candidate identity and lock attempts are in `plan.md`, `identity.txt` and `acquire.txt` under `/private/tmp/runner-1710-qa.uCRN2T/`.

## 2026-12-14 — Live run after lock acquisition

**Verdict: Passed for the selected macOS checks.** Both left corners followed the selected and neutral border curves at 100% and 130% app zoom in the light and dark galleries. The fill showed no square spill, visible gap or uneven edge, and the internal divider remained straight. Keyboard focus retained a visible gap from the selection border.

### Candidate and method

- `make run` built and launched Runner 0.21.4 (dev) from the authorized worktree. HEAD and the two-file SHA-256 matched the handoff immediately before build and again after teardown. The run used the original 1304 × 900 point window at both zoom settings (2608 × 1800 screenshot pixels) because both target previews and their corners fit at that size.
- The normal development daemon was already running with live processes. QA seeded an isolated development home at `/private/tmp/q1710.DnDeUs` with the backed-up appearance settings and window geometry. Cargo launched its app through the Rust target runner with that private home. The initial settings were Light mode, Runner Light, Runner and 120% app zoom. The native General capture shows 120% and zero live sessions in the fixture.
- The bare development app (PID 30247) opened the isolated daemon (PID 31715), then QA ended the bare app to use the byte-identical native wrapper (PID 32311). The wrapper path was `/private/tmp/runner-1710-qa.uCRN2T/Runner 1710 QA.app/Contents/MacOS/Runner`, bundle ID `com.wycstudios.runner.qa1710-ucrn2t`. App SHA-256 was `eba118e58b4a4f23c1117c1a4f9ce5eed5f9f91a11c16c6481092d9535eb6cbf`. CLI, wrapper sidecar and running daemon executable SHA-256 was `fc7a732bdddb20757c8c7014ea8f4c99e3f2655170ddfd9d4fd2756913172ec9`. The absolute candidate CLI reported version 0.21.4, outside-mission mode and `/private/tmp/q1710.DnDeUs/Library/Application Support/com.wycstudios.runner-dev/runnerd.sock`. The wrapper and candidate CLI ran without the coordinating mission environment. The early `make run` exit followed the intentional termination of the bare app after successful build, launch and identity verification.
- Codex native computer use targeted the verified wrapper. Command-comma opened Settings and the Appearance sidebar click rendered its galleries. The gallery controls exposed no accessibility elements, so QA used screenshot coordinates and separately saved the persisted Mode, theme and zoom fields for each capture. A large automation batch hit the computer-use tool's round limit during 100% setup. QA rebound the same live wrapper and repeated the affected keyboard sequence in a smaller batch. The tool saved native JPEGs. The derived PNG strips use 3× nearest-neighbor magnification to inspect the original capture, with no claim of lossless capture or subpixel color precision.
- The screenshot originals, JSON settings projections, accessibility snapshots and magnified strips are under `/private/tmp/runner-1710-qa.uCRN2T/evidence/`. Logs and hashes are in its parent directory. Names below use the screenshot stem. The four corner strips show, left to right, Runner selected, the alternative unselected, Runner unselected, and the alternative selected. The focus strips compare selection alone on the left with selection plus focus on the right.

### Result matrix

| Check | Result | Observations and evidence |
| --- | --- | --- |
| Native target and Settings input | Passed | The verified app opened Settings and switched to Appearance. `native-settings-open.jpg`, `appearance-100-initial.jpg` and `wrapper-dev-status.json`. |
| SET-THEME-01 theme cards at 100%, Dark mode | Passed | Runner Light and Catppuccin Latte each switched between the 2 px accent selection border and the 1 px neutral border. Both left corners tracked both borders and the divider stayed straight. `100-dark-runner-light.jpg`, `100-dark-latte.jpg` and `100-dark-runner-light-corners.png`. |
| SET-THEME-01 theme cards at 100%, Light mode | Passed | Runner and Catppuccin Mocha had clean top-left and bottom-left curves with each border and a straight divider. `100-light-runner.jpg`, `100-light-mocha.jpg` and `100-light-runner-corners.png`. |
| SET-THEME-01 theme cards at 130%, Dark mode | Passed | Runner Light and Catppuccin Latte retained uniform curves and straight dividers in both selection states. `130-dark-runner-light.jpg`, `130-dark-latte.jpg` and `130-dark-runner-light-corners.png`. |
| SET-THEME-01 theme cards at 130%, Light mode | Passed | Runner and Catppuccin Mocha retained uniform curves and straight dividers in both selection states. `130-light-runner.jpg`, `130-light-mocha.jpg` and `130-light-runner-corners.png`. |
| SET-THEME-01 keyboard focus at 100% and 130% | Passed | Clicked selected Runner Light or Runner, pressed Tab to move forward, then Shift-Tab back. A panel-colored gap separates the outside focus ring from the inner selection border in both modes and at both zooms. The selection check and label remain visible. `{100,130}-{dark-runner-light,light-runner}-focus.jpg` and corresponding `-focus-detail.png` files. |
| Other SET-THEME-01 variants and other platforms | Skipped | The handoff selected the macOS theme-card and focus checks. |

### Teardown

Restored Light mode, Runner Light, Runner and 120% in the fixture UI and captured `restored-appearance.jpg` with its settings JSON. Matching 2608 × 1800 images confirm original and final window dimensions. After quitting the wrapper, QA used the absolute isolated development CLI to stop daemon PID 31715 and unregistered the wrapper. The fixture settings and window-state files were then restored byte-for-byte from backup. The regular development UI settings, window-state and window-layout files matched their backups, and its original daemon PID 31674 remained running.

The process and socket check found no owned app or daemon remaining. The shared lock was released and the next mission acquired it. QA created zero product chats, missions, roles or crews. The scratch home, wrapper and evidence are retained. See `identity-after.txt`, `processes-after.txt`, `daemon-stop.txt`, `window-size-check.txt`, `lock-release.txt` and `evidence-sha256.txt`.
