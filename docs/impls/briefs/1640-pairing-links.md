# #1640 PR C — Pairing without a PIN

## 1. Starting point

- **Issue:** [#1640](https://github.com/yicheng47/runner/issues/1640) (Local network). This PR is one slice of it and does not close it.
- **Plan:** [PR C in the Phase 2a plan](../remote-control/phase-2a-lan-direct.md#pr-c--pairing-without-a-pin), with [No re-pairing on upgrade](../remote-control/phase-2a-lan-direct.md#no-re-pairing-on-upgrade) and the [edge cases](../remote-control/phase-2a-lan-direct.md#edge-cases). The plan wins on behavior and file layout; the spec's [Unified Zero-PIN Pairing](../../features/954-tailscale-remote-access.md#3-unified-zero-pin-pairing-runnerpair--runner-remote-pair-phase-2a) wins on the link format.
- **Umbrella:** C targets `feat/1611-remote-control`, not `main`. B ([#1681](https://github.com/yicheng47/runner/pull/1681)) is merged there: computers are keyed by fingerprint, and `remote-computers.json` is the client's local list.
- **Branch / worktree:** `feat/1640-pairing-links` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1640-pairing-links`, from `origin/feat/1611-remote-control` at `68fecbc8`. Work only there, with its own Cargo `target/`.

## 2. Problem and outcome

Pairing today uses a static 6-digit PIN set on the host. After this change, the host opens a 5-minute, single-use pairing window, and a `runner://pair?v=1&fp=…&k=…` link or QR code carries its secret. The secret is the CPace password in the existing `XXpsk3` + CPace handshake. C works over the relay only (the link carries `r`); D adds LAN.

- **Window:** 16 random bytes, held only in `runnerd` memory, never on disk, in logs, or in `remote/status` events. It works once, burns after 5 failed attempts, expires at 300 s, and **Regenerate**, a new `runner remote pair`, reset identity and shutdown each invalidate it.
- **Relay:** a `pair` frame outside an open window gets `noPin` before CPace runs; a wrong secret gets `wrongPin`; `pinLocked` is no longer sent. `IK` from paired devices is unaffected.
- **Protocol and CLI:** the plan's `remote_pair_open` / `remote_pair_close` / `remote_pair_link`, `RemoteStatus.pairing_window`, and `runner remote pair [link]` with the QR code, gated by `login_allowed`; `runner remote pin` and the PIN requests go away.
- **Desktop:** the **This computer** card (host name, fingerprint with Copy, **Pair a device**) replaces the PIN row (`settings/remote/pin.rs` is removed); the **Pair a device** and **Add computer** modals. A relay computer that isn't paired yet opens **Add computer** from its row.

**No re-pairing.** `Identity { v: 1, key, pin }` keeps its shape and any stored `pin` is left alone. `remote-trust.json` stays `version: 1` and every write still passes today's check (`failed_pins <= 5 && (failed_pins == 5) == pin_locked`). Stop calling `record_failed_pin`; `record_paired` no longer refuses on `pin_locked`. `ClientKeys`, the `IK` handshake, companion protocol v1 and relay framing stay byte for byte the same. A successful pairing saves the `ClientKey` and its `remote-computers.json` entry together.

**Design.** Exported PNGs are in this worktree's ignored `target/design-ref/` (from `runner/desktop/specs/954-tailscale-remote-access.pen` in `yeelinks_design`): `NeCv9.png` (Pair a device), `PmRdY.png` (Add computer), `VsxJT.png` (This computer card) and `TyAB7.png` (the whole page, for context only). Match their layout and spacing with existing theme tokens. On copy: **New link** is the plan's Regenerate and **Done** closes the window, which ends pairing. The sample link, the "Tailscale" badge and text, and the `.ts.net` destination predate the spec: show the spec's link and the routes the link actually carries (relay only in C). Do not open or edit `.pen` files. If a state the designs don't draw needs a new layout, ask Jason through `runner ask`.

Non-goals: the LAN route, listener and routes card (D), the Settings navigation regroup (D), Tailscale (Phase 2b), the iPhone app (runner-ios#111), any change to how paired devices connect.

## 3. Read first

- Handshake and CPace: `crates/runner-core/src/companion/channel/{handshake,cpace}.rs`.
- Host pairing: `crates/runner-daemon/src/remote/{channels,trust,mod}.rs` (`set_pin`, `unlock_pin`, `record_failed_pin`, `record_paired`) and the identity in `remote/store.rs`.
- Client: `Client::pair` in `remote/client/mod.rs` and `remote/client/directory.rs` from B.
- Protocol: the `remote_*` requests in `crates/runner-core/src/protocol/api.rs` and `RemoteStatus`.
- CLI: `crates/runner-cli/src/remote.rs` (`RemoteCommand`, `login_allowed`, `interactive_command`).
- App: `crates/runner-app/src/surfaces/settings/remote.rs`, `settings/remote/pin.rs`, `surfaces/remote_client/pairing.rs`.

## 4. Deliverables

- Everything in the plan's PR C section, including `pairing_uri.rs` with `qr_matrix` (`qrcode`, `default-features = false`) and `pairing_window.rs`.
- The plan's automated checks: link round trips with and without each optional field, `k` redaction and every parse rule; the window works once, burns after 5 failures, expires at 5 minutes, and Regenerate invalidates the previous secret; a `pair` frame outside the window is rejected with `noPin` before CPace, while `IK` is unaffected; the `0.21.x` identity and trust fixtures load unchanged; `runner remote pair` refuses when `RUNNER_HANDLE` is set or stdio is not a TTY, and `--json` prints the documented shape. Use paused time, not sleeps, for expiry. Run new tests that wait on real background work 20 times with `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` and state the count.
- Docs: the pairing sections of `docs/guide/guides/remote-access.md` and its `zh-CN` page, `docs/tech/remote-control.md` for the window, and `make guide-cli` for the CLI reference.

## 5. Validation and handoffs

- **`@coder`:** implement, run the targeted crate tests (`-p runner-core`, `-p runner-daemon`, `-p runner-cli`, `-p runner-app`), `make verify` and `git diff --check`, and do not launch the app. Hand the candidate SHA to `@reviewer` before pushing.
- **`@reviewer`:** besides correctness, check that the secret never reaches disk, logs, `Debug` output or status events; the window's single use, 5-failure burn, expiry and invalidation on Regenerate, reset and shutdown; `noPin` before CPace and `IK` untouched; the identity and trust files stay loadable by `0.21.x`; agents cannot mint a link; and that no wire format changes. On a clean review, hand the candidate to `@qa`.
- **`@qa`:** take `script/qa-lock acquire --timeout 540`, run on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos), and record results in `docs/tests/runs/1640-pairing-links-mac.md`. Build `origin/main` debug in a throwaway worktree, removed afterwards, for checks 3 and 4; never use or copy `/Applications/Runner.app`.
  1. **Pair by link.** Reason: the new pairing flow. Pair the two instances with **Pair a device** and **Add computer**; forget, then pair again with `runner remote pair` in a user terminal on the host and `runner remote pair <link>` on the client.
  2. **Rejections.** Reason: the window rules. An expired link, a link replaced by **New link**, and a pairing attempt with the window closed are each rejected with their message, and the host's open sessions survive every rejection.
  3. **Upgrade.** Reason: no re-pairing. A pairing made on the `origin/main` build keeps connecting on the candidate with no pairing prompt.
  4. **Mixed versions.** Reason: pairing changed on the host. A `main`-build client already paired with the candidate host keeps connecting; then swap roles. A `main`-build client that tries to pair with the candidate host gets its existing "no PIN" message.

  Remove `needs-live-test` only when all four pass on the reviewed head.

## 6. Authorization

Jason approved one `neon-astra trio` (`coder`, `reviewer`, `qa`) mission for PR C on 2026-12-12. Commit and push `feat/1640-pairing-links` and open a non-draft PR against `feat/1611-remote-control` with `Refs #1640`, labelled `risk-high` and `needs-live-test`; the workflow adds `core-review`. Do not merge.
