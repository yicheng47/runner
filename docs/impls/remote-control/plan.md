# Remote control — plan

The detail behind the [program record](README.md), gathered from the issues and from a review of the plan against the code on 2026-12-09. When a step's spec is written, it supersedes that step's section here.

## Step 1: smooth reconnects

[#1263](https://github.com/yicheng47/runner/issues/1263), designed in its [spec](../../features/archive/1263-remote-route-hardening.md) — **shipped on `main`**: desktop in [#1645](https://github.com/yicheng47/runner/pull/1645) (2026-12-10), iPhone with [runner-ios#66](https://github.com/yicheng47/runner-ios/issues/66) (2026-12-14). The host keeps the last 256 KiB sent on each attached terminal and keeps a dropped channel's terminals for 60 seconds; a reconnecting client resumes from the last sequence number it applied, with no repaint and no lost scroll position. Two points from the multi-route plan:

- A lingering terminal is matched by the device's key and the session, not by the route, so resume works across switches between LAN, Tailscale, and the relay. A switch therefore opens the new route, drops the old channel, and only then attaches with resume; attaching while the old channel is still open gets a fresh snapshot.
- The iPhone app adopts resume in [runner-ios#66](https://github.com/yicheng47/runner-ios/issues/66); it reconnects more often than the desktop.

## Step 2: direct over Local network (LAN) and Tailscale

Superseded in full detail by the signed-off feature spec [docs/features/archive/954-tailscale-remote-access.md](../../features/archive/954-tailscale-remote-access.md) and designs (`YeelinksCo/yeelinks_design` `runner/desktop/specs/954-tailscale-remote-access.pen` and `runner/ios/specs/111-tailscale-remote-access.pen`). Covers [#1640](https://github.com/yicheng47/runner/issues/1640) (LAN), [#954](https://github.com/yicheng47/runner/issues/954) (Tailscale), [#1041](https://github.com/yicheng47/runner/issues/1041) (paused/offline/reconnecting states), and iPhone [runner-ios#111](https://github.com/yicheng47/runner-ios/issues/111). ([#1593](https://github.com/yicheng47/runner/issues/1593) closed via `#1594` in `0.21.2`.)

**Landed on `main` on 2026-12-14**, for `0.22.0`: Step 2a in umbrella [#1682](https://github.com/yicheng47/runner/pull/1682) and Step 2b in [#1702](https://github.com/yicheng47/runner/pull/1702), followed by route clarity in [#1709](https://github.com/yicheng47/runner/pull/1709); iPhone in runner-ios #127–#133.

Implementation splits into two sequential pull requests on one shared architecture so both ship cleanly in `0.22.0`:

- **Step 2a — Direct core + Local network (LAN / same Wi-Fi) (four PRs: host states, fingerprint keying, pairing without a PIN, and the LAN route, detailed in [phase-2a-lan-direct.md](phase-2a-lan-direct.md)):** Moves client keying to `host_fingerprint` with migration, adds the local computer directory (`remote-computers.json`), builds the shared `/runner/v1/channel` direct WebSocket listener with pre-Noise security gates (`Origin` rejection, path lock, per-IP caps, 5-minute pairing window) bound to primary LAN IPv4 addresses, replaces static 6-digit PINs with unified zero-PIN QR / `runner://pair?v=1&...` and `runner remote pair` pairing across all routes, ships the 3-route-ready Toggle-and-Order failover engine + `#1041` states + `Nav A`/Option A Settings UI + route telemetry. Solves iOS's single-VPN conflict with mainland China proxy apps (Surge/Shadowrocket) and allows full live QA with zero VPN or account.
- **Step 2b — Tailscale route (PR 2):** Plugs OS Tailscale `100.x` / `fd7a:...` interface binding, bounded `tailscale status --json` MagicDNS discovery + 4 listener states (`Off`, `Not installed`, `Disconnected`, `Port conflict`), `&ts=` in `runner://pair` / `Welcome.tailscale`, and the expanded desktop/iOS Tailscale UI into Step 2a's listener and 3-route priority chain (`1 Local network → 2 Tailscale → 3 Runner relay`).

## Step 3: instant typing

[#1639](https://github.com/yicheng47/runner/issues/1639). Every keystroke's echo needs a round trip, so on a 100–200 ms hotspot link typing lags by that much whatever the route does. Steps 1 and 2 do not change it: resume affects reconnects, and a Tailscale route helps two computers on one Wi-Fi (about 30 ms through the relay, a few ms direct), but on a mainland China cellular network Tailscale often cannot connect directly and falls back to its own relays, which may be overseas. The fix is to show what the person types at once and correct it when the real echo disagrees, as mosh does. Typing is not local: the remote program decides what appears, so a prediction is a guess that must be checked.

**How mosh does it.** Predictions are an overlay on the last screen from the server. Each is confirmed when the server's screen matches and erased when it does not. After a wrong guess nothing is shown until a new guess is confirmed, which is also why a password that never echoes never shows. Predictions appear only once the round trip is noticeable, and are underlined when it is slower still.

**What Runner already has.**

- The client keeps a full copy of the terminal (the libghostty-vt mirror), so predictions can be painted over it in `TerminalElement` without touching the terminal state.
- `input_state` (`runner-terminal/src/input_state.rs`) finds an agent's input box on screen and locates the echo of typed text, relying on agent TUIs keeping the real cursor at the input point. It runs on the host's terminal model today; it is plain code over a screen, so the client can run it on its mirror.
- The app already receives `echo_ms` in the `remote/latency` event (`runner-app/src/surfaces/remote_client/model.rs`).

**First scope.**

- Remote panes only, and only when a recognized input box is under the cursor, so vim, `less` and password prompts never get predictions.
- Typed characters, IME commits (the IME's in-progress text is already drawn locally) and Backspace at the end of the input. Arrows, Tab, Esc, paste and Enter stop predicting until the screen catches up.
- On automatically when the route's echo reading, which the app already receives, passes a fixed cutoff (mosh uses about 30 ms to start predicting and about 80 ms to underline), with mosh's rule after a wrong guess and underlined unconfirmed text.
- `runner-terminal` and `runner-app` only: no wire or daemon change, so a `frontend-only` pull request.

**The hard parts.** Editing inside the input: insertion, wrapping at the box edge, multi-line drafts, wide CJK characters and emoji. The screen moving while typing (spinners, status lines, a scrolling transcript), which must drop predictions rather than leave them misplaced. Deciding a guess failed without a "host applied your input" signal, which is why `quietInput` ([#1641](https://github.com/yicheng47/runner/issues/1641)), which removes the per-input reply, waits for this design. And how unconfirmed and wrong guesses look, which needs design. A prototype against Claude Code, Codex and pi comes before the spec; the iPhone app, where cellular makes it matter most, follows once the desktop design settles.

## Step 4: remote polish

0.22.x, each on its own issue:

- [#1563](https://github.com/yicheng47/runner/issues/1563): one take-control pattern on host and client, absorbing [#1053](https://github.com/yicheng47/runner/issues/1053).
- [#1414](https://github.com/yicheng47/runner/issues/1414): worktree operations over the companion protocol.
- [#1537](https://github.com/yicheng47/runner/issues/1537): start missions on a remote computer from the `runner` CLI.
- [#1245](https://github.com/yicheng47/runner/issues/1245): push notifications to paired phones, through the hosted service.
- Small items outside the umbrella: [#1265](https://github.com/yicheng47/runner/issues/1265) (name the asker on feed entries) and [#1575](https://github.com/yicheng47/runner/issues/1575) (the remote computer's name in the window title).

## Step 5: SSH hosts

[#808](https://github.com/yicheng47/runner/issues/808): `ssh <host> runnerd --stdio` brings sessions on other machines into the local app's own chats and missions, after [#795](https://github.com/yicheng47/runner/issues/795) (launch steps run where the process runs) and [#818](https://github.com/yicheng47/runner/issues/818) (no blocking daemon round trip per keystroke). It carries the session protocol, not the companion channel, so it is not a remote-control route. It comes last and does not hold 0.22.0.

## Later

- **Lean data path** ([#1641](https://github.com/yicheng47/runner/issues/1641)): `quietInput` removes one reply per keystroke, and `rawTerminal` sends terminal bytes raw instead of base64 inside JSON, about a quarter fewer bytes for snapshots and floods. Their design is in the 1263 spec at [a fixed revision](https://github.com/yicheng47/runner/blob/90a5d4227a090487eac9df5378e6a18b25beb14a/docs/features/1263-remote-route-hardening.md#phase-4-lean-data-path).
- **Measure slow keystrokes** ([#1638](https://github.com/yicheng47/runner/issues/1638)): below.

### Measure slow keystrokes

[#1638](https://github.com/yicheng47/runner/issues/1638), in the backlog since 2026-12-09 (Jason): a diagnostic, not a step. Client `runnerd` only, no wire change and no screen.

**Why.** The client route logs a median of five keystroke echoes once a minute (`runnerd.log`, `remote route latency`). Jason's logs from 2026-11-11 to 2026-12-09, separated by route, hold 204 distinct readings:

| Reading | Median | 90th percentile | Samples |
| --- | --- | --- | --- |
| Network round trip (ping) | 44 ms | 112 ms | 16,251 |
| Keystroke echo | 37 ms | 79 ms | 204 |

- On a normal link the echo follows the network round trip; Runner itself adds a few milliseconds.
- Eight readings of 0.4–5.5 s came while the ping was about 30 ms. They are either real stalls inside Runner, most likely echo queued behind another pane's output, or an artifact: a reading times the first output after a keystroke, so a keystroke with no echo times the next agent output instead.
- Only 11 readings came from a slow network (ping over 100 ms), and a median of five hides the slow keystrokes that make a hotspot feel laggy.

**What.** Per route and minute, log the median, 90th percentile and maximum echo, the number of echoes over 200 ms and the computer's id; today two routes' lines can only be told apart by their timing. Log a sample over one second on its own line with the size of the output that ended it. Then reproduce a hotspot with Network Link Conditioner on the [same-Mac two-host fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos).

**What it is for.** Telling whether the eight stalls are real. If they are, they are a Runner bug that instant typing does not fully hide, and [#1580](https://github.com/yicheng47/runner/issues/1580) (serve the focused pane's output first) rises from P3. It does not gate instant typing, which turns on from the echo reading the app already receives, and it cannot show instant typing's effect: predictions change what is drawn, not when the real echo arrives.

## Out of scope

In the backlog or their own issues: QUIC and edge relays ([#1349](https://github.com/yicheng47/runner/issues/1349)), account settings and role sync ([#1487](https://github.com/yicheng47/runner/issues/1487)), pasting images into remote terminals ([#1215](https://github.com/yicheng47/runner/issues/1215)), switching the host's Claude account remotely ([#1363](https://github.com/yicheng47/runner/issues/1363)), a titlebar host switcher ([#1519](https://github.com/yicheng47/runner/issues/1519)), focused-pane relay priority ([#1580](https://github.com/yicheng47/runner/issues/1580), until the keystroke measurement shows the stalls are real) and iOS 15 ([#1402](https://github.com/yicheng47/runner/issues/1402)).
