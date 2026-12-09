# #1263 — Terminal resume after a reconnect

## 1. Starting point

- **Issue:** [yicheng47/runner#1263](https://github.com/yicheng47/runner/issues/1263), step 1 of the [remote control program](../remote-control/README.md) ([#1611](https://github.com/yicheng47/runner/issues/1611)).
- **Spec:** [`docs/features/1263-remote-route-hardening.md`](../../features/1263-remote-route-hardening.md), signed off by Jason and narrowed to resume on 2026-12-09. The spec wins on detail; [plan step 1](../remote-control/plan.md#step-1-smooth-reconnects) adds the route-switch ordering.
- **Branch / worktree:** `feat/1263-terminal-resume` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1263-terminal-resume`, from `origin/main` at `94536ee3`.

Work only in this worktree, with its own Cargo `target/`. The open #1626 branch (`fix/1626-terminal-ui-stalls-and-reconnect`) reworks the local app–daemon terminal protocol, not the remote one, and only touches `remote_client/tests.rs` here: work against `origin/main` and do not borrow from it.

## 2. Problem and outcome

Every remote reconnect sends a full snapshot of every open terminal (`remote/client/terminal.rs`, `reattach`), so a network blip, sleep/wake or relay restart repaints each pane and loses its scroll position. After this change, a reconnect within 60 seconds continues each terminal from where it left off: no resync, no repaint, same scroll position. It is also the base for switching between Tailscale and the relay in step 2.

Settled behaviour, in short (the spec has the full text):

1. **Host.** Each attached stream keeps the last 256 KiB of the `output` and `resized` messages it sent, with their `seq`. When a channel drops, its streams linger for 60 seconds, still subscribed and queueing, keyed by the device's fingerprint and the session. Control is released at once, as today.
2. **Client.** After a reconnect, each open terminal's `attach` carries `resume` with the last `seq` it applied, keeping its snapshot and replay instead of marking them invalid.
3. **Reply.** If the lingering stream still holds everything after that `seq`, the host answers `{"resumed": true}`, replays from `seq + 1` and continues. Otherwise, and on any host without `resume` in `features`, it answers as today with a snapshot. A resumed attach uses `ifFree`, as a reconnect does today.
4. **Security.** A lingering stream goes only to a channel authenticated with the same device key that attached it. Another device, or the same device after Revoke, gets a snapshot under the ordinary rules; Revoke, Reset identity and turning remote access off drop every lingering stream at once.
5. **Routes.** Matching is by device and session, not route. The client opens the new channel, drops the old one, and only then attaches with `resume`; an attach while the old channel is still open gets a snapshot.
6. **Wire.** Negotiated and additive: `resume` in `FEATURES`, the companion protocol stays version 1. Older client or older host: snapshot as today.

Non-goals: hello inside the handshake (`earlyHello`, dropped), quiet input and raw terminal bytes ([#1641](https://github.com/yicheng47/runner/issues/1641)), the iPhone ([runner-ios#66](https://github.com/yicheng47/runner-ios/issues/66)), Tailscale itself ([#954](https://github.com/yicheng47/runner/issues/954)), any UI change.

## 3. Read first

- The spec, and [the remote control note](../../tech/remote-control.md) §7 (adapter), §9 (client route) and §11 (constants).
- Host: `crates/runner-daemon/src/companion/{mod.rs,core.rs,actions.rs}` (`FEATURES`, `attach`, `Attachment`), `crates/runner-daemon/src/remote/{channels.rs,channels/,trust.rs,mod.rs}` (channel lifetime, `attach_remote`, Revoke and Reset identity).
- Client: `crates/runner-daemon/src/remote/client/{terminal.rs,route.rs,mod.rs}` (`attach`, `reattach`, route switch).
- Wire: `crates/runner-core/src/companion/{messages.rs,tests.rs,fixtures/}`, e.g. `attach_if_free.json`.

## 4. Deliverables

- Host buffer, linger and resume; client `resume`; the `resume` feature flag; wire fixtures for the new `attach` field and the `resumed` reply.
- Automated tests from the spec's Verification: resume within the buffer continues with no resync frame; past the buffer, after 60 seconds or from a different device falls back to a snapshot; Revoke, Reset identity and turning remote access off drop lingering streams; an older peer on either side gets a snapshot. Drive time with paused tokio time (`tokio::time::pause`, as `remote/client/robustness_tests.rs` does), never sleeps. Run new tests of this kind 20 times with `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` and state the count.
- Docs: `docs/guide/guides/remote-access.md` and its `zh-CN` page (a reconnect keeps a terminal's contents and scroll position when the host can resume it); `docs/tech/remote-control.md` §7, §9 and §11's table of constants; `docs/arch/arch.md` where it lists the companion protocol's features.

## 5. Validation and handoffs

- **`@coder`:** implement, run the targeted crate tests, `make verify` and `git diff --check`, and do not launch the app. Hand the candidate SHA to `@reviewer` before pushing.
- **`@reviewer`:** check the security rule (device key match, the three drops), the 256 KiB and 60 s bounds and that lingering streams cannot leak memory or keep a session controlled, `seq` continuity across the replay, the route-switch ordering, both directions of compatibility, and the `core-review` surfaces. On a clean review, add `reviewed` naming the head SHA and hand the candidate to `@qa`.
- **`@qa`:** take `script/qa-lock acquire --timeout 540`, run on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) and record results in `docs/tests/runs/1263-terminal-resume-mac.md`:
  1. **Resume.** Reason: resume is new. In a remote terminal with enough output to scroll, scroll up, cut the client's network for about 10 seconds (or stop and restart its relay connection), and on return confirm the pane keeps its contents and scroll position with no repaint; the host log shows `resumed`.
  2. **Older host fallback.** Reason: the fallback path. Copy the installed Runner's binaries (`/Applications/Runner.app`, nightly `84b9714`, built before this branch) into the host wrapper under its own private `HOME`, keep the candidate as the client, repeat the drop and confirm the terminal reloads from a snapshot as today. Never touch the installed Runner's own data.
  3. Record `echo_ms` (from the client's `remote route latency` log line) and a ping on the same link, before and after the change, and disclose that both ends ran on one Mac through the real relay.
  Remove `needs-live-test` only when both checks pass on the reviewed head.

## 6. Authorization

Jason approved one `neon trio` (`coder`, `reviewer`, `qa`) mission for #1263's terminal resume (2026-12-09). Commit and push `feat/1263-terminal-resume` and open a non-draft PR against `main` with `Fixes #1263`, labelled `risk-high` and `needs-live-test` (`core-review` added by CI). Do not merge: `core-review` waits for Jason.
