# Harden remote control routes: terminal resume

Tracking issue: [#1263](https://github.com/yicheng47/runner/issues/1263), step 1 of the [remote control program](../../impls/remote-control/README.md). No new screen. The machinery it changes is walked through in the [remote control note](../../tech/remote-control.md), whose section numbers this spec cites as "note §n".

Signed off by Jason on 2026-11-11 for four phases. The spec lives on `main` and not on one of their branches because it covers several pull requests.

## Status

Phases 1 and 2 shipped in 0.19.8 and host relay liveness (item 21) in 0.20.1; the remote control note describes that behaviour. On 2026-12-09 Jason narrowed what is left to terminal resume, which lands before Tailscale ([#954](https://github.com/yicheng47/runner/issues/954)): a dropped connection, or an automatic switch between Tailscale and the relay, is a reconnect, and without resume it reloads every open terminal. Hello inside the handshake (finding 9, `earlyHello`) is dropped, since it saved one round trip per connect, about 30 ms on the relay, for the riskiest change to the handshake. Phase 4, quiet input and raw terminal bytes, moved to [#1641](https://github.com/yicheng47/runner/issues/1641). The full spec of all four phases, with every finding, decision and check, remains at a [fixed revision](https://github.com/yicheng47/runner/blob/90a5d4227a090487eac9df5378e6a18b25beb14a/docs/features/1263-remote-route-hardening.md).

## Finding

No resume: every reconnect sends a full snapshot of every open terminal (`remote/client/terminal.rs`, `reattach`), so a network blip repaints every pane and loses its scroll position.

## Decision

Resume costs the host memory (Jason, 2026-11-11): the host keeps the last 256 KiB sent on each attached terminal, and keeps a dropped channel's terminals for 60 seconds so the same device can continue.

## Security

A lingering stream is handed only to a channel authenticated with the same device key that attached it. A different paired device, or the same device after Revoke, gets a snapshot under the ordinary rules; Revoke, Reset identity and turning remote access off drop every lingering stream at once.

## Resume a terminal after a reconnect

A negotiated, additive wire change; the companion protocol version stays 1.

- **Host.** Each stream keeps the last 256 KiB of the `output` and `resized` messages it sent, with their `seq`. When a channel drops, its streams linger for 60 seconds, still subscribed and queueing, keyed by the device's fingerprint and the session. Control is released at once, as today, so the host desktop is never held by a client that is gone.
- **Client.** After a reconnect, each open terminal's `attach` carries `resume` with the last `seq` it applied. It keeps its snapshot and replay instead of marking them invalid.
- **Reply.** If the lingering stream still holds everything after that `seq`, the host answers `{"resumed": true}`, replays from `seq + 1` and continues; the pane neither resyncs nor repaints, and keeps its scroll position. Otherwise, and on any host without `terminalResume` in `features`, the host answers as today and sends a snapshot. (The feature is named `terminalResume` because `resume` is already advertised for the stopped-chat resume action; Jason, 2026-12-09.)
- A resumed terminal is attached with `ifFree`, as a reconnect attaches today, so control follows the existing rules.
- **Switching routes.** A lingering stream is matched by device and session, not by route, so resume also carries a terminal across a switch between Tailscale and the relay. The client opens the new route, drops the old channel, and only then attaches with `resume`; an attach while the old channel is still open gets a snapshot.

## Compatibility

| New client, older host | Older client, new host |
| --- | --- |
| Host lacks `terminalResume`; client sends no `resume`; snapshot as today | Host never receives `resume`; snapshot as today |

The iPhone app adopts `resume` in [runner-ios#66](https://github.com/yicheng47/runner-ios/issues/66).

## Guide and docs

- `docs/guide/guides/remote-access.md` and its `zh-CN` page: a reconnect keeps a terminal's contents and scroll position when the host can resume it.
- `docs/tech/remote-control.md`: §7 the adapter, §9 the client's route and §11's table of constants.
- `docs/arch/arch.md` where it describes the companion protocol's features.

## Verification

Automated: resume within the buffer continues with no resync frame; resume past the buffer, after 60 seconds, or for a different device falls back to a snapshot; Revoke, Reset identity and turning remote access off drop lingering streams.

Live checks, by the trio's `qa`, on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos):

| Check | Reason |
| --- | --- |
| Drop the network for 10 seconds with a terminal scrolled up; on return its contents and scroll position are kept, with no repaint | Resume is new |
| The same against a host on the previous release; the terminal reloads from a snapshot as today | The fallback path |

The test record states `echo_ms` and the ping for the same link before and after the change.

## Implementation

One pull request, by a trio since it has live checks. The 2026-11-11 sign-off named a claude trio; the crew is confirmed at the mission's start.
