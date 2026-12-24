# #1773 AppStore updates, macOS live QA

## 2026-12-21

**NO REMAINING MUST-FIX QA ISSUES.** All five selected macOS checks passed. Native Windows and Linux validation remains unrun.

## Candidate and environment

Tested `refactor/1773-app-store-updates` at base `b84931f092c062bd8ef6995702fbd19d36ac0c0b` plus the reviewed, uncommitted `/tmp/runner-1773/1773-v2-final.patch`, SHA-256 `fdda9f386f0baf8311efc741030d39753ce2f513d7253465da3978d7b142ed65`. The coder's verifier confirmed the branch, base, exact tracked and untracked inputs, and reverse applicability before and after the build and again after live testing. This QA record is separate from the reviewed source patch.

Built from the authorized worktree with `env -u NO_COLOR make run` under the QA lock using its own `target/`. Ran byte-identical copies of the app and sidecar in native QA bundles. App SHA-256 `8b2467e699cf9abc000ebe32ba4441a6df8ca00e440f827d3c6263158fc0c716`. CLI SHA-256 `a059e30a496baef426c24158ce5f9b3d84510e26caf7598ec942f8c027cb76c8`. macOS 26.6.2 (25G83), arm64 Mac Studio, Runner and CLI 0.22.2 dev, Rust 1.100.1 and Zig 0.17.1. The local unread check used one bounded Codex GPT-6 Luna low turn. Private relay checks used zsh and Codex startup screens for terminal and lifecycle events. Neither private profile signed in to an agent account or sent a model turn.

Native input and screenshots used macOS Computer Use. Structured status came from each candidate development CLI. The initial read-only CLI probe resolved to the installed endpoint because it still inherited Runner agent context. QA discarded those readbacks, cleared all inherited Runner variables for the test CLI, verified the development socket and an empty live-session list, and only then created fixtures. Remote QA used two disposable private homes on the same Mac and the hosted Runner relay. Chrome confirmed each enrollment fingerprint and QA paired only Client → Host using a Host-generated pairing link. The Host's private CLI confirmed the active route was `relay`.

## Selected checks and evidence

Numbered screenshots and structured evidence are in `/private/tmp/q1773.RqVY0u/evidence/`. Build details are in `make-run.log`, `build-hashes.txt` and `patch-verify*.txt`. Coder measurements and automated results are recorded separately from these live checks.

| Case | Result | Observation and evidence |
| --- | --- | --- |
| WS-WINDOW-01 · Split placement, focus and recovery | Passed | The original window showed a side-by-side Codex split whose panes attached in their intended folders. A second OS window kept a vertical chat-and-shell split with independent focus. A shell title burst reached the final title and printed the secondary-window marker. Stopping the left Codex pane left the right pane attached. Resume restored the original transcript, session ID and nonempty conversation key. Closing the verified second window returned to the original split and all five previously live sessions remained running. See `08`, `13`–`16`, `75`–`80`, `local-before-resume.json`, `local-after-resume.json` and `local-after-secondary-close-live.json`. |
| WS-SIDEBAR-02 · Attention while another pane has focus | Passed | With focus in the right pane, the left Codex turn changed title, showed Working, completed with `Q1773_ACK` and went Idle. Its sidebar attention dot and structured unread timestamp persisted after opening the second window and returning. Focusing the left pane cleared the dot and unread state. See `10`–`13`, `16`, `17`, `left-unread.json` and `local-before-resume.json`. |
| Checkout-scoped views · Open pane Info, Files Following and Active row | Passed | In a split using two linked checkouts, renaming the unfocused checkout left the displayed Info worktree and Files Following label on `qa-displayed`. Renaming the displayed branch updated both open labels to `qa-displayed-next` without reopening them. Focusing the other pane showed its own `qa-unrelated-next`. The split row showed two checkouts, and after removing the second test pane the row showed the final single-checkout branch, `qa-row-final`. See `22`, `24`–`28` and the three branch readbacks. |
| Shared sidebar views · Disable Active remotely selected and refresh open switcher | Passed | Turning Active off in a separate local Client window switched the already-open remote header and body to Projects. The switcher omitted Active. QA left the remote switcher open on Roles and re-enabled Active in local Settings. The same open switcher showed Active again, Roles stayed selected, and Active became usable on the remote route. See `44`, `47`–`52`, `54`, `59` and `60`. |
| REMOTE-WIN-02 · Host updates, local isolation and reconnect | Passed | Host-origin OSC titles reached the remote sidebar and pane with the final title. Client-local output stayed in the local window. A Host relay pause showed the interruption; resuming reattached the same shell with its recovery marker and the relay route. A Host Codex chat subsequently attached, displayed Stopped after a Host-side stop, and reattached via the remote Resume control. On the focused isolation retry, a distinct Client-local chat moved from running/Idle to Stopped while the remote Host shell and Active sidebar stayed stable. The remote overview was byte-identical before and after the local stop. See `43`–`45`, `61`–`70`, `88`, `90`–`92` and `retry-host-{before,after}-local-stop.json`. |
| Native Windows, native Linux and physical two-machine relay | Skipped | The selected live matrix used one arm64 Mac with two private relay endpoints. Other platforms and physical two-machine relay remain unrun. Daemon event-buffer lag is covered by the coder's fixture, outside the native relay pause/resume check. |

## Retries and cleanup

The first relay pass established local title and output isolation. Its immediate shell readback did not establish a local semantic status transition. QA repeated only status isolation using a verified Client-local Codex lifecycle change and retained both attempts. One long native-control batch stalled and was retried in a fresh native-control session. No product failure was confirmed in either run.

Archived eight owned chats and stopped four owned shells across the local, Host and Client profiles, including the retry. Each fixture profile reported zero live sessions before shutdown. Removed only the run-owned Codex trust entries. The two local roles, project, scratch checkouts, archived history and evidence were retained. Restored saved UI preferences byte-for-byte. Revoked the sole test pairing on Host, forgot Host on Client and logged out both disposable enrollments after each relay pass. Chrome showed the same two pre-run computers and two phones before and after the enrollments. Closed the dedicated Chrome windows, quit and unregistered the QA wrappers, stopped their daemons and verified that all three sockets disappeared. See `30`, `81`, `82`, `93`, `codex-trust-cleanup.txt` and `final-sockets-after-cleanup.txt`.

## Coder measurements for #1773

Preserved from the pruned [#1770 spec at v0.22.3](https://github.com/yicheng47/runner/blob/v0.22.3/docs/features/1770-gpui-responsiveness.md#measurements-for-1773). Both runs used the same five tests in serial on an Apple M3 Ultra Mac Studio with Cargo's unoptimized test profile and debug information. The first run used `b84931f0` with only the test fixtures and counters added (instrumentation patch SHA-256 `cea223d330e26a9c5077780b4fd798a1e149e83dfd9d9c465a423f8546f6d84c`). The second used the implementation with the tighter budgets (`12e8f22b`).

```sh
cargo nextest run --locked -p runner-app --lib --no-capture --stress-count 5 -E 'test(deterministic_ui_work_counts) | test(rapid_raw_shell_osc2) | test(store_updates_in_two_split_windows) | test(local_updates_beside_remote_sidebar) | test(async_bridge_attach_transitions)'
```

| Action | Callbacks | Scans / visits | Projections | Sidebar renders | Side panel renders | Pane renders | Terminal paints |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Hidden status | 1/1/1 | 1/2 → 0/0 | 4+0 → 2+0 | 2 → 1 | 2 → 0 | 4 → 0 | 4 → 0 |
| Switch away from split | 4/4/4 → 4–5 each | 4/4 → 1/1 | 12+0 → 12–14+0 | 6 → 6–7 | 6 → 5–6 | 7 → 6–7 | 7 → 6–7 |
| Switch back to split | 4–5 each → 4–6 each | 4–5/8–10 → 1/2 | 10–12+0 → 10–14+0 | 5–6 → 5–7 | 5–6 → 4–5 | 10–12 → 8–12 | 10–12 → 8–12 |
| Six title changes | 2/2/2 | 2/4 → 0/0 | 4+0 | 2 | 0 | 7 | 7 |
| Hidden checkout | 2/2/2 | 2/4 → 0/0 | 4+0 | 2 | 2 → 0 | 4 → 0 | 2 → 0 |
| Visible unread | 2/2/2 | 2/4 → 0/0 | 4+0 | 2 | 2 → 0 | 4 → 2 | 2 → 1 |
| Local status beside remote | 2/3/3 | 1/1 → 0/0 | 2+2 → 2+0 | 2 → 1 | 2 → 0 | 2 → 1 | 2 → 1 |
| Shared sidebar settings | 2/3/3 | 1/1 → 0/0 | 2+2 | 2 | 2 → 0 | 2 → 0 | 2 → 0 |
| Remote host status | 0/0/0 | 0/0 | 2+2 | 2 | 2 → 1 | 2 → 1 | 2 → 1 |
| Unrelated status during gated mission attachment | 1/1/1 | 1/3 → 0/0 | 2+0 | 1 | 0 | 0 | 0 |

| Action | Parent ms, median [min–max] | Candidate ms, median [min–max] |
| --- | --- | --- |
| Hidden status | 5.679 [5.523–5.800] | 2.111 [1.943–2.142] |
| Switch away from split | 17.678 [17.261–17.777] | 18.992 [16.528–19.579] |
| Switch back to split | 13.453 [11.653–13.669] | 13.404 [11.319–15.282] |
| Six title changes | 11.081 [10.799–11.191] | 11.555 [11.281–11.795] |
| Hidden checkout | 2.832 [2.818–2.852] | 1.250 [1.212–1.330] |
| Visible unread | 2.898 [2.881–2.915] | 2.247 [2.200–2.343] |
| Local status beside remote | 3.346 [3.282–3.707] | 1.446 [1.339–1.476] |
| Shared sidebar settings | 3.395 [3.348–3.505] | 1.208 [1.173–1.280] |
| Remote host status | 3.405 [3.378–3.595] | 2.916 [2.844–3.033] |
| Unrelated status during gated mission attachment | 0.924 [0.918–0.954] | 1.021 [0.957–1.089] |
