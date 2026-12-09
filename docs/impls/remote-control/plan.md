# Remote control — plan

The detail behind the [program record](README.md), gathered from the issues and from a review of the plan against the code on 2026-12-09. When a step's spec is written, it supersedes that step's section here.

## Step 1: smooth reconnects

[#1263](https://github.com/yicheng47/runner/issues/1263), designed in its [spec](../../features/1263-remote-route-hardening.md). The host keeps the last 256 KiB sent on each attached terminal and keeps a dropped channel's terminals for 60 seconds; a reconnecting client resumes from the last sequence number it applied, with no repaint and no lost scroll position. Two points from the multi-route plan:

- A lingering terminal is matched by the device's key and the session, not by the route, so resume works across a switch between the relay and Tailscale. A switch therefore opens the new route, drops the old channel, and only then attaches with resume; attaching while the old channel is still open gets a fresh snapshot.
- The iPhone app adopts resume too ([runner-ios#66](https://github.com/yicheng47/runner-ios/issues/66)); it reconnects more often than the desktop.

## Step 2: direct over Tailscale

[#954](https://github.com/yicheng47/runner/issues/954), with [#1593](https://github.com/yicheng47/runner/issues/1593) and the iPhone's [runner-ios#111](https://github.com/yicheng47/runner-ios/issues/111). The design and spec come first.

### Identity and routes

- Client keys are already stored per host fingerprint (`remote/store.rs`, `ClientKeys`). What still uses the relay's numeric `host_id` moves to the fingerprint: the `computer` parameter of every `remote_*` client-protocol request (`runner-core/src/protocol/api.rs`), the `remote_sidebars` app setting (`runner-app/src/app_settings.rs`), restored remote windows (`Subject::RemoteChat`) and the route lookup in `Client::route`. The persisted keys migrate.
- Today the list of computers comes from the hosted service. Client `runnerd` keeps its own list, keyed by fingerprint with each computer's name and learned routes, so a client with no relay account still lists, opens and forgets computers; the service's list merges into it by fingerprint.
- Pairing on any route trusts the device on every route. Falling back to the relay needs the client signed in to the host's account; a computer reached only over Tailscale has no fallback.

### The listener

- One opt-in WebSocket listener in host `runnerd`, off by default, bound to the computer's Tailscale address (`100.x`). It rebinds when interfaces change, which is why [#1593](https://github.com/yicheng47/runner/issues/1593)'s spurious macOS network refreshes are part of this step.
- It carries the existing Noise channel (`XXpsk3` with CPace to pair, `IK` to connect) and companion protocol v1 unchanged.
- A client can enter a MagicDNS name (`*.ts.net`) or an address by hand, in case the learned address is missing or wrong.

### Listener security

The relay lets only a computer on the host's own account try a PIN. A listener lets any device that reaches it try, and five wrong PINs lock PIN entry until someone unlocks it in Settings (`remote/trust.rs`). Tailscale limits that to the person's own devices, but these rules hold for any direct listener:

- **Pairing only while it is open.** The host opens pairing from **Pair a device** for about five minutes. Outside that window a pairing attempt is refused before CPace and counts no PIN failure. Paired devices connect at any time.
- **No browsers.** An upgrade carrying an `Origin` header is refused. Runner clients never send one and browsers always do, so a web page cannot spend PIN attempts.
- **Limits per address** on open connections and handshakes, and a bounded pairing timeout.
- **Nothing before Noise.** The listener answers only the WebSocket upgrade on one path and closes anything else without a reply.

### Choosing a route

- Prefer Tailscale, fall back fast to the relay, and return to Tailscale when it answers again. Tailscale addresses are learned from the host's authenticated `welcome` or overview while connected through the relay.
- A failed direct attempt only marks that route unreachable. An `unknownDevice` reply or a wrong host key on it never shows the not-recognized or Pair again state, because a learned address can reach a different machine, for example on another tailnet.
- A switch follows the order in step 1.
- Phones recover from Tailscale tunnels that drop silently while the app is in the background.

### Settings and states

- **Settings → Remote access** puts the computer first: **This computer** (fingerprint, PIN, pairing, paired devices) and **Other computers** work with no relay account, beside separate Tailscale and relay cards.
- From [#1041](https://github.com/yicheng47/runner/issues/1041): "Remote access was turned off on {computer}." when that is reliably known, "{computer} is offline" as the neutral fallback, and **Reconnecting…** while recovering. A deliberately unavailable host never leads with "Anything typed until then is dropped", and input stays disabled while disconnected. A loaded workspace is kept; with nothing loaded, an unavailable state replaces the empty workspace. Recovery keeps the selected tab.

### iPhone

Check App Transport Security for plain `ws://` to `*.ts.net` names and Tailscale addresses, then build the multi-route client, QR pairing and resume in `yicheng47/runner-ios`.

### Checks

- **Automated:** the listener is reachable only on its bound address and refuses an upgrade with an `Origin` header; pairing outside the window is refused without changing the PIN failure count, and a one-time code works once; a direct attempt that reaches the wrong host or gets `unknownDevice` falls back without the not-recognized state; persisted `host_id` keys migrate.
- **Live,** on the same-Mac two-host fixture extended with a Tailscale route (the spec defines how): a client with no relay account pairs, opens a terminal, types and resizes; with both routes up the computer appears once, and cutting and restoring the Tailscale route switches with no repaint or lost scroll position; an unpaired or revoked device cannot connect; the paused, offline and reconnecting states in English and Simplified Chinese; sessions survive every rejection, disconnect and switch.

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

- **Same Wi-Fi** ([#1640](https://github.com/yicheng47/runner/issues/1640)): an "Also allow same Wi-Fi" option on step 2's listener that also binds the LAN address. The listener security matters most here, since anyone on the Wi-Fi can reach it; the iPhone asks for Local Network permission; and a learned LAN address can reach a different machine on another network.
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
