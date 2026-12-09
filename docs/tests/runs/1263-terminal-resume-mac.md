# #1263 — Terminal resume on macOS

## 2026-12-09 run 1

Reviewed candidate `e69c2fca1dc93b6fff56088ba88a1cf30c460066` on `feat/1263-terminal-resume`. The worktree was clean when built with `make run` using its own target directory. Both native wrappers used byte-identical copies of the resulting Runner and 0.21.2 CLI sidecar, verified by SHA-256. macOS 26.6.2 (25G83), arm64. Both ends ran on one Mac through the real hosted relay, with separate private homes, daemon sockets and disposable enrollments. The two test terminals ran local zsh and needed no agent accounts. Evidence root is `/private/tmp/r1263.zEB46w/evidence`.

| Check | Result | Evidence |
| --- | --- | --- |
| Visible and hidden remote tabs resume after a short client-link drop | Passed | `a-before.jpg`, `a-during.jpg`, `a-after.jpg`, `b-before.jpg`, `b-after.jpg`, and `viewport-comparison.txt` |
| Output generated during the drop arrives and output continues | Passed | `a-replay.jpg`, `b-replay.jpg`, `a-new-output.jpg`, `client-recovered-current.jpg`, and `host-resume.log` |
| Candidate client falls back to a snapshot against the installed nightly `84b9714` | Blocked | The nightly uses the same production macOS Keychain service as the installed app for the device identity and relay credential. A private home isolates its app data, while the Keychain items remain shared. The installed app was left untouched. Requested authorization to build the same commit in debug mode with private file-backed credentials. No legacy-host UI evidence for this run. |

A stayed visible and B stayed hidden over the outage. With `HTTPS_PROXY` scoped to the private client, a local CONNECT forwarder passed encrypted traffic through to the real relay and closed the client's tunnels for 10.001 seconds. The host stayed online and its old channel closed. Both shells emitted distinct test markers while the link was down. The route reconnected 11.83 seconds after the initial drop and the host logged `remote terminal resumed` for both sessions. The captured terminal rows matched before and after in both tabs (A 131–174, B 128–171). A also matched during the outage. Both markers appeared when scrolled down and fresh native shell commands echoed and returned results. The matching views and host resume logs establish that neither tab loaded a replacement snapshot during the observed reconnect. See `tunnel.log` and `client-route.log`.

| Measurement | Before interruption | After reconnect |
| --- | ---: | ---: |
| Client `echo_ms` from `remote route latency` | 33 ms | 32 ms |
| `ping -c 4 runner.yeelinks.com.cn` mean | 4.671 ms | 4.448 ms |

ICMP resolved the relay hostname to a virtual address on the Mac's network proxy, so it measures the local proxy path. The application echo traversed the hosted relay. These are before-and-after interruption measurements on the candidate. An older-build latency baseline is pending the older-host check.

Cleanup stopped the two disposable shell sessions and confirmed the private host session list was empty. Stopping the shell-only sessions removed their rows, so the archive command found no remaining session. Revoked the candidate client pairing, forgot the candidate host, and logged both disposable instances out. Chrome showed the same empty account host list as before the run (`relay-baseline.png`, `relay-cleanup.png`). Closed the cleanup tab. Chrome lost its attachment to the original test tab after a tool reset, and the original tab was still open at the empty Hosts page when checked. Quit both wrappers, stopped the private daemons and forwarder, unregistered the wrappers, checked process IDs and private sockets, and released the QA lock. Scratch binaries, private homes and evidence were retained.

## 2026-12-09 run 2 — Older-host fallback

Jason approved a debug build of `94536ee35f3e0fff999c16b5c8f813f8b3c52d02`, the pre-change main commit, in the detached `.worktrees/qa-1263-older-host` worktree. This approval replaced the released-nightly variant from run 1. The host was built from a clean checkout with `cargo build --locked -p runner-cli -p runner-app` using that worktree's own target. Its wrapper binaries matched the output by `cmp` and SHA-256 (`fallback-binary-sha256.txt`). The host kept credentials in its private home's files. The installed Runner binaries and Keychain were untouched. The client reused the frozen `e69c2fca` binaries from run 1 and had a separate private home and daemon. Both ran on the same macOS arm64 machine through the real hosted relay.

| Check | Result | Evidence |
| --- | --- | --- |
| Candidate client reloads the terminal from a snapshot when the older host lacks `terminalResume` | Passed | `fallback-before.jpg`, `fallback-during.jpg`, `fallback-after.jpg`, `fallback-scroll-after.jpg`, `fallback-new-output.jpg`, `fallback-viewport-comparison.txt`, `fallback-client-route.log`, and `fallback-host-route.log` |

The older host advertised no `terminalResume` feature. The client was scrolled up to the numbered lines starting at `QA1263-OLD-131` before and during the client-only interruption. The CONNECT forwarder cut the link for 10.002 seconds and the client route recovered 12.72 seconds after the drop, opening a new channel on the older host. With no input or scrolling between the drop and the recovered capture, the view reloaded at the live shell prompt (numbered lines 203–240 and `QA1263-OLD-DURING-DROP`). Earlier lines were available when scrolled up again. A fresh `echo QA1263-OLDER-AFTER-RECONNECT` returned its marker. The same candidate client retained its scroll position with the candidate host in run 1.

| Measurement | Older host before drop | Older host after reconnect | Candidate host before drop | Candidate host after reconnect |
| --- | ---: | ---: | ---: | ---: |
| Client `echo_ms` through the hosted relay | 31 ms | 31 ms | 33 ms | 32 ms |
| Four ICMP pings to the configured relay hostname, mean | 3.956 ms | 3.845 ms | 4.671 ms | 4.448 ms |

The client build stayed constant across both runs. ICMP resolved to the Mac's proxy virtual address, and the application echo used the hosted relay. The timings are single-fixture observations. See `fallback-ping-before.txt`, `fallback-ping-after.txt` and `fallback-tunnel.log`.

**Verdict.** No remaining must-fix QA issues for the required macOS matrix on `e69c2fca`. Candidate resume passed in run 1 and the approved older-host fallback passed in run 2.

Cleanup stopped the older-host shell and confirmed the session list was empty. Revoked the disposable pairing, forgot the older host, and logged both instances out. Chrome confirmed the empty account baseline (`fallback-cleanup.png`) and the run-created relay tabs were closed, including the original tab noted in run 1. Quit and unregistered the two wrappers, stopped the private daemons and forwarder, and verified the private process IDs and sockets were gone. Removed the authorized detached worktree and its target with `git worktree remove`, and released the QA lock. Scratch evidence was retained.
