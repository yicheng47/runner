# #1640 PR B — Key remote computers by fingerprint

## 1. Starting point

- **Issues:** [#1640](https://github.com/yicheng47/runner/issues/1640) (Local network) and [#954](https://github.com/yicheng47/runner/issues/954) (Tailscale). This is their shared foundation and closes neither.
- **Plan:** [PR B in the Phase 2a plan](../remote-control/phase-2a-lan-direct.md#pr-b--fingerprint-keying-and-local-computer-list), with [No re-pairing on upgrade](../remote-control/phase-2a-lan-direct.md#no-re-pairing-on-upgrade) and the [edge cases](../remote-control/phase-2a-lan-direct.md#edge-cases). The plan wins on detail.
- **Umbrella:** B targets `feat/1611-remote-control`, not `main` ([Umbrella branch](../remote-control/phase-2a-lan-direct.md#umbrella-branch)). Keep the history clean on top of the umbrella, and rebase onto `origin/feat/1611-remote-control` to catch up.
- **Branch / worktree:** `feat/1640-fingerprint-keying` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1640-fingerprint-keying`, from `origin/feat/1611-remote-control` at `67c450d4` (v0.21.4). Work only there, with its own Cargo `target/`.

## 2. Problem and outcome

Everything on a desktop client that names a remote computer keys it by the relay's numeric `host_id`. The LAN and Tailscale routes that follow have no `host_id`, so every one of those keys moves to the host's key fingerprint. Pairing keys (`ClientKeys`) are already keyed by fingerprint.

Behavior stays the same: no new route, no UI change and no change while signed out. After this change:

- `Computer.id` is the canonical hex fingerprint (equal to `fingerprint`), and `Computer` gains `relay_host_id: Option<String>` (`#[serde(default)]`).
- Every `remote_*` request's `computer` parameter takes the fingerprint. A numeric `host_id` is still accepted and resolved through the local list, for scripts and `runner remote` users.
- `Client::route` and the routes map are keyed by fingerprint.
- `remote-computers.json` holds the client's own list of paired computers, as the plan specifies: `RouteKind`, `DirectEndpoint` and `ComputerRoutePolicy` are defined now so the format is settled, but only the relay route is filled in. Each successful relay list upserts the paired computers it contains.
- `remote_computers` merges the relay list with the local list: one `Computer` per fingerprint.
- **Settings migration:** in `ui-settings.json`, `remote_sidebars` and `palette_recent_remote_places` move from `host_id` keys to fingerprints. An unresolved `host_id` key stays pending through any start without a successful relay list (offline or signed out) and is dropped only after a successful list that lacks it.
- **Window registry:** `Subject::RemoteChat { computer, .. }` takes the fingerprint. It lives only in memory, so nothing saved converts.

**No re-pairing.** Do not change the `ClientKeys`, host identity (`Identity { v: 1, key, pin }`) or `remote-trust.json` formats. Nothing that crosses between machines changes: the relay messages, the `IK` handshake and companion protocol v1 stay byte for byte the same. No SQLite table changes.

Non-goals: the LAN or Tailscale routes, pairing, any UI or Settings change, the host side, the iPhone app.

## 3. Read first

- Types: `Computer` in `crates/runner-core/src/remote/client.rs`; the `remote_*` requests in `crates/runner-core/src/protocol/api.rs`.
- Client: `crates/runner-daemon/src/remote/client/mod.rs` and `route.rs`; `ClientKeys` in `remote/store.rs`; the atomic write in `remote/trust.rs` (tempfile, `sync_all`, Windows retry) for `remote-computers.json`.
- App: `remote_sidebars`, `palette_recent_remote_places` and their load normalization in `crates/runner-app/src/app_settings.rs`; `Subject::RemoteChat` in `surfaces/windowing/mod.rs`; `computer_id()` in `surfaces/remote_client/`.
- CLI: `runner remote` in `crates/runner-cli/`.

## 4. Deliverables

- The re-keying, the local list and the settings migration above.
- Automated tests from the plan:
  - `0.21.x` fixtures: a `host-identity` secret with a `pin`, a `remote-trust.json` with `failed_pins`, a `client-keys` secret, and `remote_sidebars` and `palette_recent_remote_places` keyed by `host_id`. The fingerprint and the paired devices stay the same, and the settings migrate.
  - Pending entries survive an offline start and are dropped only after a successful list without them.
  - One merged `Computer` per fingerprint.
  - A legacy `host_id` is accepted by the protocol.
  - `remote-computers.json` round-trips and rejects a bad file without touching `ClientKeys`.

  Run new tests that wait on real background work 20 times with `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'`, and state the count.
- Docs: fingerprint keying and the local list in `docs/arch/arch.md`. If `runner remote` help changes, run `make guide-cli`.

## 5. Validation and handoffs

- **`@coder`:** implement, run the targeted crate tests (`-p runner-core`, `-p runner-daemon`, `-p runner-cli`, `-p runner-app`), `make verify` and `git diff --check`, and do not launch the app. Hand the candidate SHA to `@reviewer` before pushing.
- **`@reviewer`:** check the following, then on a clean review add `reviewed` naming the head SHA and hand the candidate to `@qa`:
  - No stored key, identity or trust format changes.
  - Nothing that crosses between machines changes.
  - No saved state is still keyed by `host_id`.
  - A numeric `host_id` still works in requests.
  - The pending rule never drops an entry without a successful list.
- **`@qa`:** take `script/qa-lock acquire --timeout 540`, run on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) and record results in `docs/tests/runs/1640-fingerprint-keying-mac.md`:
  1. **Upgrade.** Reason: the settings migration and the no-re-pairing rule. Build `origin/main` debug in a throwaway worktree, removed afterwards, and pair the two instances on it. Give the remote sidebar a non-default state (another view, a collapsed group) and open a few places from the palette on the remote computer. Relaunch both instances on the candidate with the same private `HOME`s: they connect with no pairing prompt, and the sidebar state and recent places are intact. Never use or copy `/Applications/Runner.app`.
  2. **Remote terminal.** Reason: the re-keyed routes. On the candidate, open a remote terminal, type and resize.

  Remove `needs-live-test` only when both checks pass on the reviewed head.

## 6. Authorization

Jason approved one `astra-trio` (`coder`, `reviewer`, `qa`) mission for PR B on 2026-12-12. Commit and push `feat/1640-fingerprint-keying` and open a non-draft PR against `feat/1611-remote-control` with `Refs #1640` and `Refs #954`, labelled `risk-medium` and `needs-live-test`; the workflow adds `core-review`. Do not merge.
