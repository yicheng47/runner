# #1722 — Remote Access Adaptive Topology Hero, Compact Incoming Tiles & Simplified Device List

## 1. Starting point

- **Issue:** [#1722](https://github.com/yicheng47/runner/issues/1722) (`Fixes #1722`). Open a new PR targeting `main` from this branch.
- **Spec:** [docs/features/1722-remote-topology-and-compact-settings.md](../../features/1722-remote-topology-and-compact-settings.md) is authoritative for layout modes, `1A` tile popovers, simplified device list, copy, guides, and live QA checks.
- **Design:** `runner/desktop/specs/1722-remote-topology-and-compact-settings.pen` in `yeelinks_design`. Do not open `.pen` files directly; inspect the signed-off 2× PNG exports at `~/repos/yeelinks/yeelinks_design/runner/desktop/specs/exports/1722-remote-topology-and-compact-settings/`: `board1-settings-remote-access-full.png` (`nN5Ro`, Dark `zbLtz` & Runner Light `HtnQb`), `board2-incoming-tiles-and-popovers.png` (`tfDjB`), and `board3-adaptive-topology-matrix.png` (`q3UmpA`).
- **Branch / worktree:** `feat/1722-remote-topology-and-compact-settings` at `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1722-remote-topology-and-compact-settings`, off `origin/main` (`86a3e13e`). Work only in this worktree with its own `target/`; never share `CARGO_TARGET_DIR` or touch other `.worktrees/*` checkouts.

## 2. Outcome

Upgrade **Settings → Remote access** (`frontend-only` in `crates/runner-app`, zero daemon/protocol/schema changes) before `v0.22`:

1. **Top adaptive topology hero (`Board 1`, `Board 3`):**
   - Replace the text-only `status_card` with a live depth-≤2 star topology hero (`crates/runner-app/src/surfaces/settings/remote/topology.rs`) built from a pure deterministic `compute_topology_layout` function + a single `gpui::canvas` pass (`gpui::PathBuilder` dot grid, cubic Bézier edges, directional arrowheads) + native GPUI `div` node cards & edge pills on top. No pan/zoom/drag whiteboard framework.
   - Support all 5 adaptive modes (`Balanced`, `RelayOnly` left-anchored, `DirectOnly` centered directional, `AllOffline` compact, `Empty` compact), symmetric wing caps (`max 4` with `+N more ↓` overflow pill), bottom `Offline (N)` pill tray, narrow-window responsive compaction (`< 720 px` compact Relay badge, `< 560 px` 1-line summary), single-node placement for asymmetric `Both ways`, and distinct visual encoding (LAN emerald `theme::accent()`, Tailscale cyan `theme::info()`, Relay neutral via `☁ Relay`, amber slow/fallback/reconnecting, red dotted revoked + `Re-pair`, muted dotted unpaired + `Pair`).
   - Wire node clicks to open **Routes** / **Pair with PIN** / **Re-pair** and hover sync with the peer list below.
   - Use **`ButtonVariant::Tinted`** (`B1`) for `Pair a device` (and keep full-fingerprint copy on the header `2fd4 … 412b` chip).
2. **Compact 3-column `1A` incoming tiles & popovers (`Board 1`, `Board 2`):**
   - Replace the stacked listener rows and standalone `Relay PIN` row under **Allow connections to this computer** with 3 equal-width horizontal tiles (`Local network`, `Tailscale`, `Runner relay`) and zero toggle switches.
   - Off/Paused/Signed-out pills act in 1 click (`Turn on`, `Resume`, `Sign in`). Active pills (`● Listening ▾` emerald LAN / cyan Tailscale; `● Connected ▾` neutral Relay) open anchored popovers with bound address/MagicDNS/IPv4 copy, port change, Linux/Windows firewall hint, pairing gate, Relay PIN/Account links, and safe `Turn off` / `Pause`.
   - Keep 1-click bottom shortcuts inside each tile (LAN IP copy + `:port ✎`, Tailscale MagicDNS copy + IPv4, Relay inline `Change PIN` / tinted `Set PIN` / amber `PIN locked · Unlock` + `@user` + `Account →`) and keep the slim Linux/Windows LAN firewall strip visible below the tiles when LAN is `Listening`. Integrate popover dismissal with `remote_overlay_open()` / `dismiss_remote_dialog()`.
3. **Simplified headerless **Computers and phones** list (`Board 1`):**
   - Remove the `Device | Status | Route | Access` column header row, repeated arrow legend, dead `This computer` (`—`) row, and verbose `ⓘ` footer hint.
   - Keep the slim draggable `Route order` strip (`1 LAN → 2 Tailscale → 3 Relay`, always visible regardless of incoming listeners).
   - Render each peer as a 2-side list row: left = `26×26` icon tile + name + inline status & access direction; right = RTT + interactive route pill (with cyan Tailscale styling, amber fallback warning, `+ LAN / TS`, or tinted `Pair with PIN`) + an **explicit `26×26` edit icon button (`pencil.svg`)** replacing `more-horizontal.svg`.
4. **Localization & docs:** Update `crates/runner-app/i18n/{en,zh-hans}.toml` and `docs/guide/{guides,zh-CN/guides}/remote-access.md`. Run `python3 script/check-guide-translations.py`.

**Non-goals:** Daemon/protocol/CLI/DB changes, pan/zoom/drag whiteboard frameworks, global changes to `ButtonVariant::Primary` outside Remote access, or iOS/Android/web changes.

## 3. Read first

- `docs/features/1722-remote-topology-and-compact-settings.md`
- `crates/runner-app/src/surfaces/settings/remote.rs`, `crates/runner-app/src/surfaces/settings/remote/routes.rs`, `crates/runner-app/src/surfaces/settings/remote/tests.rs`
- `crates/runner-app/src/surfaces/remote_client/mod.rs`, `crates/runner-app/src/surfaces/remote_client/model.rs`, `crates/runner-app/src/surfaces/remote_client/tests.rs`
- `crates/runner-app/src/ui/button.rs`, `crates/runner-app/src/theme.rs`, `crates/runner-app/src/assets.rs`, `crates/runner-app/i18n/{en,zh-hans}.toml`

## 4. Checks & handoffs

- **Shell:** run `git`, `cargo`, and `gh` without a pager (`GIT_PAGER=cat`, `--no-pager`, `| cat`).
- **`@coder`:** Implement per spec + 2× PNGs. Add pure unit tests for `compute_topology_layout` (all 5 modes, wing caps, narrow width, asymmetric `Both ways`, degraded/error states) and update/add GPUI tests in `settings::remote::tests` and `remote_client::tests` (`1A` tiles/popovers, inline PIN states, simplified list, `pencil.svg` trigger, `B1` tinted CTAs, Runner Light). Run `cargo test -p runner-app`, `make verify`, `python3 script/check-guide-translations.py`, and 20× `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` on new/changed background-work tests (report counts). Never launch the app. Hand candidate SHA to `@reviewer`.
- **`@reviewer`:** Verify fidelity to the 3 PNGs, collision-free topology geometry across modes & narrow widths, popover dismissal (`Escape` + outside click), `#1708` regressions (incoming/outbound split, `Route order` always visible, Linux/Windows firewall hint, clickable route pills & unified Routes popover), `frontend-only` boundary, EN/`zh-hans` parity, and test determinism. Hand clean reviewed candidate to `@qa` and add `reviewed` on the PR.
- **`@qa`:** Acquire `script/qa-lock acquire --timeout 540`; run all 5 live checks in the spec on the same-Mac two-host relay fixture (preserve pre-existing dev sessions; clean only fixture instances; release lock on exit); record verdicts and screenshots in `docs/tests/runs/1722-remote-topology-and-compact-settings-mac.md`. Update the PR body with QA results and remove `needs-live-test` once all macOS checks pass on the reviewed head (note unverified Linux/Windows host firewall checks).

## 5. Authorization

Jason approved one `astra-trio` (`coder`, `reviewer`, `qa`) mission for `#1722` on 2026-12-15. Work on `feat/1722-remote-topology-and-compact-settings`, fold this brief into the implementation commit(s) before final push (no standalone brief or `fixup!` commits), push with `--force-with-lease` if rewriting the initial docs commit, open a PR against `main` (`Fixes #1722`, labels `frontend-only`, `risk-medium`, `needs-live-test`, plus `reviewed` from `@reviewer`), and drive CI green on both platforms. Stop at the open green PR for Jason's review; do not merge.
