# #1708 — Remote Route Clarity, Unified Host Routes & Direct Reachability Hints

## 1. Starting point

- **Issue:** [#1708](https://github.com/yicheng47/runner/issues/1708) (`Fixes #1708`). Existing draft PR targets `main` — keep this branch and PR; do not open a second branch or PR.
- **Spec:** [docs/features/1708-remote-route-clarity-and-hints.md](../../features/1708-remote-route-clarity-and-hints.md) is authoritative for behavior, protocol, UI copy, guide updates, and live checks.
- **Design:** `runner/desktop/specs/1708-remote-route-clarity-and-hints.pen` in the private `yeelinks_design` repo at `af18b4c`. Do not open `.pen` files directly; inspect the 2× PNG exports at `~/repos/yeelinks/yeelinks_design/runner/desktop/specs/exports/1708-remote-route-clarity-and-hints/`: `board1-settings-remote-access.png` (`pplbd` / `gSizl`), `board2-routes-popover-and-probes.png` (`Q8dKO` / `KPd25` / `WiiJD` / `v6nJ5` / `Gz9yl`), `board3-host-hint-matrix-light.png` (`AbAbm` / `EKePr` / `nfhix` / `fIakn`).
- **Branch / worktree:** `feat/1708-remote-route-clarity-and-hints` at `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1708-remote-route-clarity-and-hints`, off `origin/main` (`3062d2fc`). Work only in this worktree with its own `target/`; never share `CARGO_TARGET_DIR` or touch other `.worktrees/*` checkouts (including `feat-1216-pane-delivery` and `fix-1596-terminal-status`).

## 2. Outcome

Fix three remote-access UX and diagnostics gaps surfaced while dogfooding direct LAN between macOS and Ubuntu:

1. **Incoming vs. outbound clarity (`Board 1`):**
   - Rename the incoming listener card to **`Allow connections to this computer`** (`How other devices reach {computer}`), remove `#1/#2/#3` outbound rank badges and the `Priority` bar from that card, clarify LAN copy so turning it off clearly does not block outbound LAN, and add the quiet Linux/Windows firewall hint strip (`sudo ufw allow {port}/tcp` + `Copy` on Linux; Windows Firewall note on Windows; omitted on macOS) when LAN is `Listening`.
   - Embed outbound **`Default order`** (`1 Local network → 2 Tailscale → 3 Runner relay`, draggable) as the top strip inside **Computers and phones**, always visible and editable regardless of whether incoming LAN, Tailscale, or Relay hosting is enabled on this computer.
2. **Unified per-computer route controls (`Board 2`, `Board 3`):**
   - Make paired rows' `Route` pills interactive (`[LAN ▾]`, `[Tailscale ▾]`, `[Relay ▾]`, `[+ LAN / TS]` on Relay-only hosts, clickable amber `[⚠ LAN timed out]` / refused / mismatch badge when a manual/tested direct route failed while falling back to Relay; stay quiet on the row when an auto-learned direct IP is unreachable away from office Wi-Fi, while still showing status inside the popover).
   - Simplify `⋯` to `Fingerprint`, `Routes & addresses`, `Revoke incoming access`, and `Forget computer` (remove the duplicate `Edit direct address…` menu item and standalone modal).
   - Add inline **`+ Add`** / `Edit` address editing inside the unified **Routes** popover (`IPv4` or `MagicDNS / 100.x`, `Port`, `Auto-learn`, `Cancel`, **`Test & Save`**) plus an inline diagnostic card with **`Retry now`** on failing routes.
3. **Never fail silently — live reachability probing & `runnerd.log` (`Board 2`):**
   - Add `DirectProbeFailureKind` (`TimedOut`, `ConnectionRefused`, `HostMismatch`, `Unreachable`), `DirectRouteDiagnostic`, `DirectEndpointTestResult`, `remote_test_computer_endpoint`, and immediate retry support (`remote_retry_computer_route` or equivalent) in `runner-core` and `runner-daemon` (all new `Computer` fields `#[serde(default)]`).
   - Run a bounded real Noise handshake test (3 s timeout, clean close after `Welcome`, strictly non-fatal — never revokes or mutates `ClientKeys`) on **`Test & Save`**. Show **Testing…**, **Reachable · {ms} ms**, **Timed out** (firewall/`ufw` hint + `Retry` / `Save anyway`), **Connection refused** (host LAN off/port hint + `Retry` / `Save anyway`), and **Host mismatch** (danger hint, keys untouched).
   - Track per-`(fingerprint, RouteKind)` failure diagnostics in the client daemon, clear on success/disable/auto-learn reset, push live updates to the UI, and emit deduplicated `WARN` logs in `runnerd.log` when direct dials or higher-route probes fail.
4. **Localization & docs:** Update `crates/runner-app/i18n/{en,zh-hans}.toml`, `docs/guide/guides/remote-access.md`, `docs/guide/zh-CN/guides/remote-access.md`, and `docs/tech/remote-control.md`. Run `python3 script/check-guide-translations.py`.

**Non-goals:** `runner-ios`/`runner-android`/`runner-web`, modifying OS firewall rules, or changing wire protocol `VERSION` (`1`) / `ClientKeys` trust rules.

## 3. Read first

- `docs/features/1708-remote-route-clarity-and-hints.md`
- `crates/runner-core/src/remote/client.rs`, `crates/runner-core/src/protocol/{api,socket}.rs`
- `crates/runner-daemon/src/remote/client/{directory,mod,route}.rs`
- `crates/runner-app/src/surfaces/settings/remote.rs`, `crates/runner-app/src/surfaces/settings/remote/routes.rs`
- `crates/runner-app/src/surfaces/remote_client/{mod,route_controls}.rs`, `crates/runner-app/i18n/{en,zh-hans}.toml`

## 4. Checks & handoffs

- **Shell:** run `git`, `cargo`, and `gh` without a pager (`GIT_PAGER=cat`, `--no-pager`, `| cat`).
- **`@coder`:** Implement per spec + PNGs. Add tests for probe failure classes, non-fatal key preservation, diagnostic clearing, log deduplication, immediate retry, separated incoming/outbound UI when incoming LAN/Tailscale are off, clickable Route pills, inline popover editing, 4 probe states, quiet off-LAN auto-learned fallback vs. manual-IP warning, and Runner Light parity. Run `cargo test` for `runner-core`, `runner-daemon`, `runner-app`, `runner-cli`, `make verify`, `python3 script/check-guide-translations.py`, and 20× `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on new/changed background-work tests (report counts). Never launch the app. Hand candidate SHA to `@reviewer`.
- **`@reviewer`:** Verify incoming/outbound decoupling, non-fatal direct-route security neutrality (never classifies `HostMismatch`/timeout as `Revoked` or touches `ClientKeys`), probe cancellation/leak safety, log deduplication, `Computer` serde backwards compatibility, EN/`zh-CN` copy, and test determinism (no races/sleeps). Hand clean reviewed candidate to `@qa`.
- **`@qa`:** Acquire `script/qa-lock acquire --timeout 540`; run the 5 live checks in `docs/features/1708-remote-route-clarity-and-hints.md#required-live-qa-checks-macos-same-mac-two-host-relay-fixture` on the same-Mac two-host relay fixture (preserve all pre-existing user dev sessions; clean up only fixture instances/temp dirs; release lock on exit); record screenshots and per-check verdicts in `docs/tests/runs/1708-remote-route-clarity-and-hints-mac.md`. Update the PR body with QA results and remove `needs-live-test` only when all macOS checks pass on the reviewed head (explicitly noting unverified Linux/Windows host checks).

## 5. Authorization

Jason approved one `neon trio` (`coder`, `reviewer`, `qa`) mission for `#1708` on 2026-12-14. Work on the existing branch `feat/1708-remote-route-clarity-and-hints` and existing **draft PR** against `main`. Fold this brief into the implementation commit(s) before final push (no standalone brief or `fixup!` commits), push with `--force-with-lease` if rewriting the initial docs commit, update the PR title, description, and labels (`risk-medium`, `reviewed` from `@reviewer`, `needs-live-test` updated by `@qa`; workflow auto-adds `core-review` when `protocol/api.rs` or `socket.rs` changes — never remove `core-review`), and drive CI green. **Keep the PR as a draft** for Jason's review; do not mark ready or merge.
