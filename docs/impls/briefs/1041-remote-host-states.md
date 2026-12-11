# #1041 — Tell a paused host from an offline or reconnecting one

## 1. Starting point

- **Issue:** [yicheng47/runner#1041](https://github.com/yicheng47/runner/issues/1041). The issue body has Jason's report, the investigation and the validation list.
- **Plan:** [PR A in the Phase 2a plan](../remote-control/phase-2a-lan-direct.md#pr-a--host-states-1041). The plan wins on detail, except where this brief notes freedom of mechanism. PR A is independent of Phase 2a's other pull requests: it fixes today's relay connection and can ship in a `0.21.x` patch.
- **Branch / worktree:** `fix/1041-remote-host-states` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1041-remote-host-states`, from `origin/main` at `8a514e40`. Work only there, with its own Cargo `target/`.

## 2. Problem and outcome

When a host turns **Allow remote access** off, a viewer shows "Reconnecting to {computer}… Anything typed until then is dropped." with a spinner, indefinitely. The client cannot tell why the host went away: `Computer` carries only `online`, and the client's retry loop reports every failed attempt as `reconnecting`. With no overview loaded, the viewer even shows "No projects yet" and "No chats yet" as if the host were empty.

After this change, the viewer shows one of three states:

1. **Turned off.** "Remote access was turned off on {computer}." / "{computer} 已关闭远程访问。" Shown only when the host said so: before closing its channels on a pause, the host sends a close reason, `paused`. It is kept in memory until the host is reachable again; after a client restart the host shows as offline.
2. **Offline.** "{computer} is offline." / "{computer} 已离线。" For any unknown reason: the host quit, the relay lists it offline, or retries gave up. Never claim access was turned off without the host's reason.
3. **Reconnecting.** "Reconnecting…" / "正在重新连接…" Only for a short recovery after a drop from a connected state, then offline if retries give up.

In every state, terminal input stays disabled while disconnected, and "Anything typed until then is dropped" no longer leads. A loaded workspace stays on screen. When no overview has loaded, the existing "Can't reach {computer}" view (`client.unreachable_title`) shows instead of the empty start surface. When the host comes back, including after access is turned on again, the viewer reconnects and keeps the selected tab.

**Wire.** The close reason is additive: a new host message, such as the plan's `HostMessage::Closing { reason }`, with `companion::VERSION` still 1. Older clients ignore it through `HostMessage::Unknown`, and an older host simply never sends it. The iPhone app is out of scope (its private-beta build will adopt the reason later).

**Mechanism.** The plan sketches `availability: HostAvailability` on `Computer`. The client already reports state through `remote/connection` events (`state`, `error`) that the app maps to `Connection` in `remote_client/model.rs`. Extending that path with `paused` and `offline` is fine, and probably smaller: choose whichever carries the states with less code, and say which in the PR. Phase 2a's PR D will add a second reason, `routeDisabled`, to the same message, so keep the reason an extensible string or enum.

**Design.** The boards draw no frame for these states. Reuse the existing reconnecting banner and the existing unreachable view, changing only their text and when they show. If a new layout turns out to be needed, ask Jason through `runner ask` before building it.

Non-goals: Tailscale or LAN routes, fingerprint keying, pairing, the iPhone app, any Settings change.

## 3. Read first

- Host pause: `RemoteState::Paused` in `crates/runner-daemon/src/remote/machine.rs` and `Remote::pause` in `remote/mod.rs`; channel lifetime in `remote/channels.rs`.
- Wire: `HostMessage` in `crates/runner-core/src/companion/messages.rs`, its tests and `fixtures/`.
- Client: the `remote/connection` events and retry loop in `crates/runner-daemon/src/remote/client/route.rs` (`run`, `connect`), and `Computer` in `crates/runner-core/src/remote/client.rs`.
- App: `Connection` and `Connection::failure` in `crates/runner-app/src/surfaces/remote_client/model.rs`; the banner and unreachable view in `remote_client/workspace/render.rs`; strings in `crates/runner-app/i18n/en.toml` and `zh-hans.toml` (`client.reconnecting_banner`, `client.unreachable_title`).
- [The remote control note](../../tech/remote-control.md) §7 (adapter) and §9 (client route).

## 4. Deliverables

- The host's `paused` close reason, sent on every open channel before a pause closes them; the client's paused, offline and reconnecting states; the three messages in English and Simplified Chinese; the unavailable view in place of the empty start surface; the kept tab on recovery.
- Automated tests:
  - A `paused` reason gives the turned-off state and never a reconnecting spinner.
  - A drop without a reason gives reconnecting, then offline once retries give up.
  - The host coming back returns to connected.
  - An older client ignores the new message (wire fixture).
  - App tests for each message, the never-loaded view and the kept tab.

  Drive time with paused tokio time as `remote/client/robustness_tests.rs` does, never sleeps. Run new tests that wait on real background work 20 times with `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'`, and state the count.
- Docs: the host-state messages in `docs/guide/guides/remote-access.md` and its `zh-CN` page, and the close reason in `docs/tech/remote-control.md` §7.

## 5. Validation and handoffs

- **`@coder`:** implement, run the targeted crate tests, `make verify` and `git diff --check`, and do not launch the app. Hand the candidate SHA to `@reviewer` before pushing.
- **`@reviewer`:** check the following, then on a clean review add `reviewed` naming the head SHA and hand the candidate to `@qa`:
  - The turned-off message appears only with the host's reason.
  - Nothing ever claims a pause from a bare drop.
  - Background retries continue so recovery works.
  - Input stays disabled while disconnected.
  - Both directions of version compatibility hold.
- **`@qa`:** take `script/qa-lock acquire --timeout 540`, run on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) and record results in `docs/tests/runs/1041-remote-host-states-mac.md`:
  1. **Turned off.** Reason: the new paused state. With a remote workspace open, the host turns **Allow remote access** off: the viewer shows the turned-off message with input disabled and the workspace kept. Check it in English and Simplified Chinese. Turning access back on reconnects and keeps the selected tab.
  2. **Offline.** Reason: the neutral fallback. Quit the host instance: the viewer shows the offline message, not the turned-off one.
  3. **Reconnecting.** Reason: the recovery state. Briefly drop the host's relay connection: the viewer shows "Reconnecting…", then recovers with the tab kept.
  4. **Never loaded.** Reason: the empty-surface fix. Restart the client while the host is paused, then open the host: the unavailable view shows, not "No projects yet".
  5. **Older client.** Reason: the additive message. A debug build of `origin/main` as the client, built in a throwaway worktree that is removed afterwards, still connects to the candidate host and handles a pause as before. Never use or copy `/Applications/Runner.app`.

  Remove `needs-live-test` only when every check passes on the reviewed head.

## 6. Authorization

Jason approved one `neon trio` (`coder`, `reviewer`, `qa`) mission for #1041 on 2026-12-11. Commit and push `fix/1041-remote-host-states` and open a non-draft PR against `main` with `Fixes #1041`, labelled `risk-medium` and `needs-live-test`. Do not merge.
