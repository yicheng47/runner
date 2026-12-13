# #1640 PR D — Local network route

## 1. Starting point

- **Issue:** [#1640](https://github.com/yicheng47/runner/issues/1640) (Local network), with groundwork for [#954](https://github.com/yicheng47/runner/issues/954). This PR is the last Phase 2a slice; the umbrella's landing PR closes #1640, not this one.
- **Plan:** [PR D in the Phase 2a plan](../remote-control/phase-2a-lan-direct.md#pr-d--local-network-route) is the source of truth for behavior, file layout, automated checks and live checks, with [No re-pairing on upgrade](../remote-control/phase-2a-lan-direct.md#no-re-pairing-on-upgrade), the [edge cases](../remote-control/phase-2a-lan-direct.md#edge-cases) and [Validation](../remote-control/phase-2a-lan-direct.md#validation). The spec's sections 2, 4, 5 and 6 ([954 spec](../../features/954-tailscale-remote-access.md)) give background; the plan wins where they differ.
- **Umbrella:** D targets `feat/1611-remote-control`, not `main`. B ([#1681](https://github.com/yicheng47/runner/pull/1681), fingerprint keying, `remote-computers.json`) and C ([#1684](https://github.com/yicheng47/runner/pull/1684), pairing window, `runner://pair` links with `lan`, `noPin` before CPace) are merged there.
- **Branch / worktree:** `feat/1640-lan-route` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1640-lan-route`, from the umbrella at `d3e768f6`. Work only there, with its own Cargo `target/`.

## 2. Problem and outcome

Two computers on the same Wi-Fi connect directly, with or without a Runner account, and a client moves between LAN and the relay by itself. In short:

- **Host:** `remote-direct.json`, the identity create-if-absent helper, and the direct listener on private IPv4 addresses only, following network changes, sleep and wake. The four checks run before any Noise or CPace work. `ChannelSink` keeps the relay's 4-byte prefix byte for byte. `Welcome.lan`, `lan` in pairing links, and `Closing { routeDisabled }`.
- **Client:** works signed out. It learns addresses from `Welcome`, applies route order and per-computer policy, and dials LAN (2 s) then relay. A direct `unknownDevice` or key mismatch only skips that route. It switches back on the 30/60/120 s probes in #1263's order.
- **Protocol, status and telemetry:** the four `remote_set_*` requests, the new `Computer` / `RemoteStatus` / `PairedDevice` fields, and `remote_routes_enabled` / `remote_routes_used_7d`.
- **macOS:** `NSLocalNetworkUsageDescription` in `script/bundle-mac`, asserted in `bundle_mac.rs`.
- **Desktop:** Settings `Nav A` regroup, the Routes card, the Route column, the `⋯` menu with the **Routes** popover and **Edit direct address…**, the Privacy preview, and Runner Light.

**No re-pairing.** Identity, `remote-trust.json` and `ClientKeys` keep their formats. A load error is surfaced and never replaced by a new identity. The `IK` handshake, companion protocol v1 (`VERSION` stays 1) and relay framing are unchanged, and every new field is additive with `#[serde(default)]`.

**Design.** Exported PNGs are in this worktree's ignored `target/design-ref/`, from `runner/desktop/specs/954-tailscale-remote-access.pen` in `yeelinks_design`:

- `ga5Zo.png`: the whole page, for context.
- `wl5fk.png`: Nav A.
- `s8Gcz0.png`: the Routes card, with the chain bar and the LAN and relay blocks.
- `lzZko.png`: Computers and phones.
- `tZz3Q.png`: the `⋯` menu and the Routes popover.
- `V3DHoC.png`: listener states, drawn for Tailscale. Reuse its pattern for LAN's no-network, port-conflict and error states.
- `UGtOq.png`: Privacy.
- `jotHf.png`: Runner Light.

Match their layout and spacing with existing theme tokens. Tailscale is Phase 2b, so leave out its block, chip, toggle and every Tailscale mention: the chain and popover show **Local network** → **Runner relay**. The menu item is **Edit direct address…**, not "Edit Tailscale address…". Rewrite the page description, status line and table footer for LAN and relay. Do not open or edit `.pen` files. If a state the designs don't draw needs a new layout, ask Jason through `runner ask`.

**Size.** Keep the ordering UI (chain bar, Routes popover, Route column) in D unless the diff gets unwieldy. If it does, `runner ask` before moving it to a fifth PR, as the plan allows.

Non-goals: Tailscale (2b), the iPhone app (runner-ios#111), the `runner-web` allowlist, and any change to how relay pairing works.

## 3. Read first

- Host: `crates/runner-daemon/src/remote/{mod,channels,store,trust,liveness,pairing_window}.rs` and the power coordinator.
- Client: `remote/client/{mod,route,directory}.rs`. A's close reasons and `RemotePaused`.
- Protocol: `crates/runner-core/src/protocol/api.rs`, `RemoteStatus`, and `companion` (`Welcome`, `HostMessage::Closing`).
- Telemetry: `crates/runner-core/src/protocol/telemetry.rs` and `crates/runner-daemon/src/telemetry.rs` (`used_mission_7d`).
- App: `surfaces/settings/page/mod.rs`, `surfaces/settings/remote.rs`, `settings/remote/`, `surfaces/settings/privacy.rs`, `surfaces/remote_client/`.

## 4. Deliverables

- Everything in the plan's PR D section, including its automated checks and docs. Regenerate the CLI reference with `make guide-cli` and run `python3 script/check-guide-translations.py`.
- New tests that wait on real background work (the listener, rebinding, probing, timeouts) run 20 times with `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'`, and the handoff states the count. Use paused time, never sleeps.
- `surfaces::remote_client::tests::remote_terminals_follow_the_viewer_cursor_and_selection_settings` is a known pre-existing CI flake. Note it if it shows up, but don't fix it here.
- Shell hygiene: run git, cargo and `gh` with no pager (`GIT_PAGER=cat`, `--no-pager`, or pipe through `| cat`). In #1684 a pager blocked a terminal for 19 minutes.

## 5. Validation and handoffs

- **`@coder`:** implement, run the targeted crate tests (`-p runner-core`, `-p runner-daemon`, `-p runner-cli`, `-p runner-app`), `make verify` and `git diff --check`, and do not launch the app. Hand the candidate SHA to `@reviewer` before pushing.
- **`@reviewer`:** besides correctness, check:
  - the four listener checks run before any Noise or CPace work, and the listener never binds `0.0.0.0`;
  - the address filter;
  - relay bytes are unchanged through `ChannelSink`;
  - a direct mismatch never shows "not recognized" or touches `ClientKeys`;
  - `routeDisabled` versus `paused`;
  - the switch order against #1263;
  - identity creation never replaces an identity that fails to load;
  - telemetry sends only allowlisted values;
  - no wire change breaks `0.21.x` peers.

  On a clean review, hand the candidate to `@qa`.
- **`@qa`:** take `script/qa-lock acquire --timeout 540`, run on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos), and record results in `docs/tests/runs/1640-lan-route-mac.md`. Run the plan's six PR D live checks, each with its reason:
  - Only the host listens, on port `41921`.
  - Build `origin/main` debug in a throwaway worktree for check 6, and remove it afterwards. Never use or copy `/Applications/Runner.app`.
  - Keep pairing secrets and QR codes out of the evidence.
  - If a LAN dial on the fixture fails because macOS Local Network permission blocks it, rather than because of the code, report it through `runner ask` and don't count it as a code failure.

  Remove `needs-live-test` only when all six pass on the reviewed head.

## 6. Authorization

Jason approved one `neon trio` (`coder`, `reviewer`, `qa`) mission for PR D on 2026-12-13. Commit and push `feat/1640-lan-route` and open a non-draft PR against `feat/1611-remote-control` with `Refs #1640` and `Refs #954`, labelled `risk-high` and `needs-live-test`. The workflow adds `core-review`. Do not merge.
