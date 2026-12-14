# #954 Phase 2b — Tailscale route and fast relay fallback

## 1. Starting point

- **Issue:** [#954](https://github.com/yicheng47/runner/issues/954) (Step 2b of [#1611](https://github.com/yicheng47/runner/issues/1611)). Single PR targeting `main` (`Fixes #954`, `Refs #1611`).
- **Spec:** [docs/features/954-tailscale-remote-access.md](../../features/954-tailscale-remote-access.md) (updated here with the 500 ms direct head-start) and `#954` are binding. Phase 2a (`#1682`) already landed the shared schema and `/runner/v1/channel` core on `main`.
- **Branch / worktree:** `feat/954-tailscale-remote-access` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-954-tailscale-remote-access`, off `origin/main` (`b4d01615`). Work only here with its own `target/`; ignore sibling worktrees (`ci-drop-1611-umbrella-trigger`, `feat-1527-generic-runtime-adapter`, `preview`).

## 2. Outcome

Enable OS Tailscale as the third coexisting route (`1 Local network → 2 Tailscale → 3 Runner relay`) on Phase 2a's direct listener, plus `#954`'s 500 ms shared direct head-start.

- **Host listener & RPC:**
  - Add `remote_set_tailscale(enabled: bool, port: Option<u16>) -> RemoteStatus` (`protocol/api.rs` & daemon), creating host identity only when absent (never replacing a load error).
  - Extend `direct_listener.rs` so LAN and Tailscale run independently on shared `direct_port` (`41920`) and `/runner/v1/channel`: toggling or losing one never disrupts the other. Bind Tailscale strictly to `100.64.0.0/10` / `fd7a:115c:a1e0::/48` tunnel adapters (`utun*`, `tailscale*`, Tailscale WireGuard; never `0.0.0.0`), follow `liveness.rs` rebinding + sleep/wake, and keep all pre-Noise gates (`Origin`, path lock, per-IP caps, 10 s timeout, 10 s Ping / 5 s Pong, pre-CPace `0x03` refusal).
  - Probe `tailscale status --json` with a bounded non-blocking timeout (degrading to raw `100.x` IP when CLI is off `PATH`) for MagicDNS (`*.ts.net`, trailing dot stripped) and `Off`, `Listening`, `NotInstalled`, `Disconnected`, `PortConflict`, `Error`.
  - Advertise `Welcome.tailscale` (MagicDNS preferred over IP) and `&ts=` in `runner://pair` links. Send `Closing { routeDisabled }` on Tailscale disable when another route stays on; send `paused` and close the pairing window / invalidate pending link trust when losing the last active route (matching `#1696`).
- **Client multi-route, 500 ms fallback & telemetry:**
  - Add `DialTarget::Tailscale(DirectEndpoint)` (`DIRECT_TAILSCALE_TIMEOUT = 3s`) and activate `RouteKind::Tailscale` in `directory.rs`, `client/mod.rs` (`dial_plan_and_auto_learned`, `pair_link`, auto-learning, manual override, mismatch-safe skip), and `client/route.rs` (30/60/120 s probes + `#1263` resume switch).
  - **500 ms shared direct head-start (`#954`):** On connect/reconnect, probe enabled LAN and/or Tailscale routes ahead of an eligible relay concurrently with one shared 500 ms head start. Start relay at 500 ms if none is ready (while direct attempts finish within 2 s / 3 s), or immediately if all fail sooner. Zero delay when relay is first; skip relay when disabled/signed-out/on-cooldown or beaten inside 500 ms; keep one active channel and switch via `#1263` resume if a higher route wins later.
  - Record `"tailscale"` in `remote_routes_enabled` and `remote_routes_used_7d` (SQLite writes off the async worker).
- **Desktop UI, CLI & docs:**
  - 2x PNGs from `yeelinks_design` `954-tailscale-remote-access.pen` (`c448fa8`) live in ignored `target/design-ref/`: `ga5Zo.png`, `s8Gcz0.png`, `TyAB7.png`, `V3DHoC.png`, `lzZko.png`, `tZz3Q.png`, `NeCv9.png`, `PmRdY.png`, `jotHf.png`. Match with existing tokens; do not open `.pen` files.
  - Enable the 3-chip Priority chain bar (2+ routes on), **Tailscale** block (toggle, rank badge, MagicDNS/IPv4 copy chips hiding `41920`, technical strip, 4 non-active states), 3-route `⋯ → Routes`, LAN + Tailscale address edit, `Route` column (`Tailscale · <n> ms`, `Tailscale · Incoming`), and Tailscale badges in `Pair a device` / `Add computer` (EN/`zh-CN`, Dark/Runner Light).
  - Unfilter `RouteKind::Tailscale` in `runner-cli` (`status`, `computers`, `devices`, `pair`) and run `make guide-cli`. Update EN/`zh-CN` `docs/guide/guides/remote-access.md` and `docs/tech/remote-control.md`, and run `python3 script/check-guide-translations.py`.

**Non-goals:** `runner-ios#111`, `runner-web`, embedded `tsnet`, Tailscale ACLs, or breaking `0.21.x`/Phase 2a compatibility (`VERSION` stays 1).

## 3. Read first

- `docs/features/954-tailscale-remote-access.md`, `docs/impls/remote-control/phase-2a-lan-direct.md`.
- `crates/runner-core/src/protocol/api.rs`, `crates/runner-core/src/remote/{status,pairing_uri,client}.rs`.
- `crates/runner-daemon/src/remote/{mod,direct_listener,direct_config,machine,channels}.rs`, `remote/client/{directory,mod,route}.rs`.
- `crates/runner-app/src/surfaces/settings/remote.rs`, `settings/remote/{routes,pair_device}.rs`, `surfaces/remote_client/route_controls.rs`, `crates/runner-cli/src/remote.rs`.

## 4. Checks

- **Tests:** Tailscale address filter & `tailscale status --json` states/fallback; pre-Noise gates & direct `0x03` refusal; independent LAN/Tailscale lifecycle & `routeDisabled`/`paused`/window closure; **500 ms head-start on paused Tokio clock (no sleeps)** for every `#954` case; 3-route policy; `Welcome.tailscale` learning & override; `"tailscale"` telemetry; CLI & Settings UI tests.
- **Stress loop:** 20x `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on new/changed background-work tests (report count in handoff).
- **Shell:** run `git`, `cargo`, and `gh` without a pager (`GIT_PAGER=cat`, `--no-pager`, `| cat`).

## 5. Handoffs

- **`@coder`:** run `-p runner-core`, `-p runner-daemon`, `-p runner-cli`, `-p runner-app` tests, `make verify`, `python3 script/check-guide-translations.py`, and `git diff --check`; never launch the app. Hand candidate SHA to `@reviewer` before pushing.
- **`@reviewer`:** check address filter & no `0.0.0.0`, pre-Noise gates & direct `0x03` refusal, LAN/Tailscale independence, 500 ms dialer cancellation/leak safety, mismatch safety, `#1263` resume order, `0.21.x`/Phase 2a compatibility, and non-blocking CLI probe. Hand clean candidate to `@qa`.
- **`@qa`:** acquire `script/qa-lock acquire --timeout 540`; run on the same-Mac two-host relay fixture (host on port `41921`; Tailscale is live on this Mac — never stop/alter Jason's OS Tailscale daemon, and redact real tailnet names/IPs, secrets, and QR codes); record in `docs/tests/runs/954-tailscale-route-mac.md`:
  1. Account-free Tailscale pairing (`Pair a device` → `Add computer`, `runner remote pair`) + terminal typing & resize.
  2. 3-route coexistence (LAN + Tailscale + Relay): single row, 3-chip drag, `⋯ → Routes`, Tailscale address edit, `Tailscale · <n> ms`.
  3. Seamless switch & 500 ms fallback: scrolled-up terminal survives Tailscale off/on with relay on; unresponsive LAN + Tailscale falls back within 500 ms and resumes on return.
  4. Security & durability: `Origin`, wrong path, closed window, direct `0x03` PIN, and revoked device rejected while sessions survive.
  5. Settings & Runner Light: `Off`, `Listening`, `Port conflict` (`nc -l`; `Not installed`/`Disconnected` via automated tests), Privacy preview, Runner Light (`jotHf.png`).
  6. Upgrade / auto-learning: paired host/client reconnect without prompt and learn `Welcome.tailscale`.

  Remove `needs-live-test` only when all six macOS checks pass on the reviewed head (noting unverified Windows/Linux/two-machine checks in the PR body).

## 6. Authorization

Jason approved one `neon trio` (`coder`, `reviewer`, `qa`) mission for Phase 2b (`#954`) on 2026-12-14. Commit and push `feat/954-tailscale-remote-access` and open a non-draft PR against `main` with `Fixes #954` and `Refs #1611`, labelled `risk-high` and `needs-live-test` (workflow adds `core-review`). Fold this brief into the implementation commit(s) before final push with no `fixup!` commits. Do not merge.
