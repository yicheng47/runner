# Recognize a returning computer when it pairs again

[Runner #1744](https://github.com/yicheng47/runner/issues/1744) · Desktop pairing and Remote access

## Motivation

A Mac paired with the same Linux host three times over LAN. Between attempts, **Forget** deleted the Mac’s local client key. Linux kept each incoming grant. The host ended up with three identical names and no way to tell which grants came from the same computer.

**Pair the same verified computer again and it keeps one row with one current incoming key.** Two computers named Mac Studio still get two independent grants. Opening a computer in the reverse direction still requires its own pairing.

## Scope

### Identity and access

On a connection from A to B, A proves its persistent Runner host identity to B during an explicitly authorized pairing. B uses that identity to recognize A. B continues to authorize ordinary connections with A’s separate client key for B. Keeping these keys separate lets each destination revoke access independently without rotating A’s identity.

| Value | Meaning | Lifetime |
| --- | --- | --- |
| A’s host public key | Identifies A’s Runner installation across routes, names and pairing attempts | Survives Forget, disconnect, sign-out and restart. Reset remote access replaces it. |
| A’s client key for B | Grants A permission to open B | Reused for reconnects. A new pairing creates a fresh key. B revokes or replaces only this grant. |
| B’s host public key | Identifies the destination A verified | Pinned by A. B changing identity requires explicit pairing again. |

Identity follows the installation. Profiles with distinct keys on one Mac remain separate. Profiles sharing an exact copy of a key count as one identity. Only a successful PIN or one-time link pairing can create or replace a grant. Knowing a name, fingerprint, relay ID or account never grants access. A host key alone cannot reconnect, restore revoked access or open the reverse direction.

### Pairing contract

1. Keep the relay-only PIN, single-use links, route rules and deadlines. Reconnect reuses the saved client key. If still paired locally, Forget before pairing again. For both pairing modes, have `client::Client` request the persistent host identity through an internal command to the daemon’s host loop. Load or create it under the same ownership as PIN setup, enrollment and direct listeners, even when signed out. Publish the local `RemoteTrust.fingerprint`, recheck self-pairing and leave enrollment, PIN, listeners and routes alone. Abort visibly on storage errors. Hold the same pairing lock through the outbound operation and, separately, across **both** clearing client state and completing `Command::ResetIdentity` in `RemoteHandle::reset_identity`. Neither operation can interleave with the other.
2. Extend the encrypted `PairFinish` JSON in `crates/runner-core/src/companion/channel/handshake.rs` with optional `computerProofV1`. Updated desktops send it for both pairing modes. Keep the first two frames, outer Noise handshake, frame kinds, pairing links, relay, Companion v1 and ordinary IK reconnect unchanged. Require the expected destination fingerprint from the account listing or link. Verify B’s key from `PairReply` against it before constructing and sending the proof. Move this check inside the desktop finish path, where `route::pair` currently checks after construction. Do not add an identity claim to the display name, link, directory service or Hello.
3. Use the existing `snow` implementation of [Noise X](https://noiseprotocol.org/noise.html#one-way-handshake-patterns) (`Noise_X_25519_ChaChaPoly_SHA256`) for a single authenticated message with empty payload inside that field. A uses its persistent host key as sender and the verified B host key as recipient. B uses its own host key and obtains A’s public key from the completed, authenticated message. No nested transport. Use standard padded base64 of the 96-byte message. The [prologue](https://noiseprotocol.org/noise.html#prologue) is ASCII `runner-computer-proof-v1` followed, in order, by the exact Pair or PairLink frame (97 bytes), PairReply frame (129 bytes), B’s host public key and A’s new client public key (32 bytes each). Frame sizes include kind and exclude relay wrapping. B reconstructs these from the current exchange and the authenticated outer client key. Use fresh library randomness for every attempt. Never transmit private keys.
4. B authenticates the existing outer pairing before accepting a proof and verifies it before changing trust. Missing field means legacy. A present but invalid proof, including null, fails with `BadHandshake`. Never retry as legacy. Only the existing outer `WrongPin` result counts toward the relevant PIN or link failure limit. Reject self identity, reuse of a host key as the client key and conflicting bindings. The client’s self-reported kind cannot establish or change a binding.
5. The destination learns a stable identity it can correlate across pairings and with a host listing. Different destinations can also compare identities. This is a privacy tradeoff even when the client never turns on an incoming route. Keep proofs out of logs, events and CLI output. Explain the privacy tradeoff in the pairing guide. Require protocol review and pinned interoperability fixtures before shipping the extension.

### Host commit and replacement

Separate the on-disk and local IPC representations of `PairedDevice`. In v1 `remote-trust.json`, store the verified 32-byte public host key on the grant as optional `peer_host_public_key` using standard padded base64 (`remote::encode_key`). In `Machine::trust`, project only its five-group `peer_host_fingerprint`. Omit either optional field when absent. Older files and IPC responses default to absent. The existing `public_key` and `fingerprint` still refer to the incoming client key.

On load, treat malformed peer metadata or a peer key equal to the local host key or the grant’s own client key as unverified. An invalid optional field alone must never quarantine the trust file or block startup. Keep duplicate peer bindings separately revocable and block automatic replacement or joining for the ambiguous identity.

At pairing, compare complete public keys. Reject conflicts with `BadHandshake` and leave trust untouched. This includes multiple predecessors, a verified candidate reusing a client key bound to another or unverified peer, a legacy candidate reusing a verified key, and distinct client keys with the same display fingerprint.

| Incoming pairing | Host action |
| --- | --- |
| First proof for A | Add one verified grant. Same-name grants and unverified entries stay intact. |
| Same proven A, new client key | Replace A’s previous verified grant in place. Refresh name, pairing time and last seen. Retire the old client key. Keep the row’s stable identity. |
| Same verified binding and same client key | Ignore duplicate delivery of the same completion. A distinct authorized exchange for the same pair of keys still consumes its own link or resets the PIN failure counter on success. Keep the grant and its live channels without emitting a duplicate pairing event. |
| Different proven identity, including after A resets | Add a separate grant even if the name matches. |
| Legacy pairing without proof | Keep the existing per-client-key grant. Reject a client key already bound to a proven identity. Never infer identity from a name. |

Apply the following rules in `crates/runner-daemon/src/remote/{channels,trust,mod}.rs`.

- Use one authoritative committed state in `TrustWrites` across relay and direct channels. Serialize all mutations against it, including pairings, legacy grants, authentication updates, PIN counters, unlock, revoke and reset. Never overwrite it with stale snapshots or report a skipped write as a commit. Keep candidates out of published trust. Continue serving unrelated channels during I/O. Reserve one in-flight commit per verified identity, including first pairing. Reject a concurrent second completion with `BadHandshake`.
- Capture the pairing generations at the opener. Once B learns A’s identity, check for changes to that grant since the opener, including a revoke before `PairFinish` or a concurrent first grant. Revalidate the predecessor, generations and PIN or link eligibility under the same ordering before writing the file. A revoke or invalidation ordered first cancels the pending replacement. A later revoke for a retired fingerprint cannot touch its successor. A write failure leaves the old grant and its channels intact. Failure must preserve independent changes. Release the link reservation without consuming the link or announcing success.
- Persist the new record and removal of its predecessor in one atomic file replacement. That write commits the host change. On replacement, reject old-key reconnects, close its channels in both pools, flush relay `CloseChannel` frames and discard its `LingerStore` entries as Revoke does. This cleanup, publication and link consumption must run even if the new channel already closed. Publish the updated snapshot. Consume the link for link pairing. Emit one pairing event per new or replaced grant with the new client fingerprint. Send Welcome if the channel is still open. A lost Welcome or failed client save after that point cannot undo the host’s decision. The client reports failure and can explicitly pair again with a fresh link or valid PIN.
- A saves its client key only after verifying B and receiving Welcome. **Forget** remains local, including offline. **Revoke incoming access** removes the selected client grant and its binding. Neither operation alters the reverse grant.

### Settings

Use `runner/desktop/specs/1744-incoming-device-identity.pen` in the private design repo. Frame `IYdxt` shows the same Mac Studio row before and after pairing again. The computer fingerprint still ends in `931f`, while the incoming fingerprint changes from `2dc7` to `e019`. `U2nFWs` compares the incoming-only popover for verified and older grants. `vKJx2` explains current behavior. The earlier row comparisons are superseded.

Use one matching rule for the list, topology, switcher and details. A unique verified grant can join exactly one non-self computer by host fingerprint. An unpaired account listing can match for display only. For a paired computer, additionally require a full key match. Missing, conflicting or ambiguous matches stay separate. Names never decide.

Have the daemon compare the stored peer key to the exact host key pinned in `ClientKeys`. Include the incoming client fingerprints with confirmed matches in a local `RemoteTrust.matched_client_fingerprints` list, defaulting to empty. Recompute and republish when trust or cached pins change, including initial load, pairing, Forget and reset. Until a match is confirmed, keep a paired computer and the incoming grant separate. This list stays out of the file, relay and CLI devices output.

Preserve the compact rows, map layout and `Computer.id` for computer rows. For standalone rows, use `peer:<peer_host_fingerprint>` when unique and `device:<client_fingerprint>` for legacy or ambiguous grants. Use these distinct keys for hover, menus and map items. Invalidate stale menus and popovers when a grant changes. Revoke always targets the incoming client fingerprint shown when the action opened.

- A paired computer with a verified incoming grant shows **Both ways**. In details keep **Computer fingerprint** with its copy action and show **Incoming fingerprint** beside **Revoke incoming access**.
- Show both labeled fingerprints in the existing standalone incoming popover for a verified peer and in an account menu offering both pairing and Revoke. A legacy grant has only an incoming fingerprint. Every menu offering Revoke, including the switcher, shows that full incoming value. Keep values readable at narrow widths. No expanded list rows, extra timestamps or new dialogs.

After revoke, remove the incoming edge and grant immediately. An incoming-only entry disappears from the list and map or offline tray. A remaining outgoing pairing shows **Can open**. An account listing alone shows unpaired. Preserve the grant and show the existing error on a rejected request. Keep offline layout work in [#1726](https://github.com/yicheng47/runner/issues/1726).

### Compatibility and migration

- Older clients, phones and browsers keep pairing and reconnecting without proof. Older desktop hosts ignore the optional field and retain their current behavior. Test both directions. Do not change the relay or require all clients to update together.
- Existing grants remain usable and independently revocable. Removing the name heuristic may split a previously combined legacy row. To replace a legacy pairing, explicitly revoke the identified old grant, Forget on the client and pair with both desktops updated. Forget alone leaves an unverified orphan that even a fresh proof cannot attribute. Never merge, delete or backfill it automatically. A downgraded writer may drop the optional metadata. Treat such a record as unverified on upgrade.
- In local `RemoteTrust` and `runner remote devices --json`, expose the verified peer host fingerprint as an optional `peer_host_fingerprint` and keep `fingerprint` unchanged. Plain-text device output stays unchanged. `runner remote revoke` still takes the incoming client fingerprint. No new CLI commands or changes to `--node` resolution.

## Implementation phases

1. Add optional pairing proof, daemon-owned identity initialization, compatibility vectors and validation in `runner-core` and `runner-daemon`. Validate the wire contract with the pinned library before continuing.
2. Implement durable host replacement, retirement, local trust projection and restart behavior. Cover the shared direct and relay writer and existing pending-pair invalidation paths.
3. Replace name matching in `crates/runner-app/src/surfaces/remote_client/{model,mod,picker,route_controls}.rs` and update `settings/remote/{routes,topology}.rs`. Check JSON output in `crates/runner-cli/src/remote.rs`. Localize English and Simplified Chinese. Update [Remote access](../guide/guides/remote-access.md), [Pairing](../guide/remote-control/pairing.md), their [Chinese](../guide/zh-CN/guides/remote-access.md) [translations](../guide/zh-CN/remote-control/pairing.md), [remote identity](../arch/arch.md#38-remote-computer-identity) and [protocol notes](../tech/remote-control.md).

## Verification

### Automated

- Core and daemon fixtures cover both pairing modes, old and new peers in either order, unchanged legacy vectors, proof validation and binding to the current exchange, failure accounting, destination checks, fresh outbound-only identity creation, storage failure and reset during pairing. Ordinary reconnect never rotates a key.
- Exercise replacement across LAN, Tailscale and relay with a rename, distinct same-name installations, an old unverified grant, one-way and reverse grants. Assert exact grant sets and old/new connection outcomes. Cover reload with malformed and duplicate metadata, concurrent first grants, pending saves across both pools, stale completions, revoke before finish, reset, failed writes, channel loss before completion, retirement including relay closure and lost Welcome. Preserve independent lockout counters, single-use windows and unrelated active channels.
- App and CLI tests assert stable rows across rotation, unique row IDs, two-way matching despite different names, pin mismatch and delayed pin loading, no name-only joins, both popovers and menus, stale action safety, selective revoke, failure feedback and optional JSON fields. Update existing name-based fixtures to supply verified identities where appropriate. Retain explicit legacy cases.
- Run `cargo test --locked -p runner-core -p runner-daemon -p runner-cli -p runner-app`, `make clippy`, `make fmt-check`, `python3 script/check-guide-translations.py` and `git diff --check`. Apply the repository’s 20-run nextest stress rule to tests waiting on real background work.

### Live QA

Use the reviewed candidate, QA lock and [same-Mac two-host fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos). Limit changes to disposable profiles. Use [REMOTE-PAIR-06, REMOTE-PAIR-07, REMOTE-PAIR-10 and REMOTE-ROUTE-02](../tests/regression/remote.md#pin-and-pairing) where they exercise these behaviors.

1. Start signed out with LAN listening only on B. Pair A → B three times with fresh links and local Forget between attempts. Compare B’s `runner remote devices --json` and incoming popover in Settings after each. Expect one stable peer host fingerprint, changing client fingerprints and one incoming row. Restart B and reconnect A. Confirm that A never enabled incoming routes.
2. Use the same profiles with hosted relay enrollment. Forget B on A and pair again by relay PIN. Confirm B still has one grant. Check a rename and pair B → A. Compare both fingerprints, revoke incoming access during a live connection and verify the opposite direction survives. Check the list, map, offline tray, Refresh and restart.
3. Forget B on A if still paired locally, then pair A → B again after the revoke. For the same-name check, pair from a second private home on A in place of the original, keeping the same hostname. Switch back to the first profile and reconnect to B to verify both grants still work. Revoke one and confirm the other survives. Compare the affected controls in English and Simplified Chinese, Carbon and Runner Light, at narrow and wide widths.

Record evidence, cleanup, retries and coverage gaps in `docs/tests/runs/1744-incoming-device-identity-mac.md`. Omit live codes, links and secrets. The fixture exercises two local instances on macOS. Record physical Linux-host coverage separately if available.
