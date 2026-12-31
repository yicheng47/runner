# 1924 — Recognize a Runner installation in both directions

[Tracking issue #1924](https://github.com/yicheng47/runner/issues/1924) · [Pairing umbrella #1911](https://github.com/yicheng47/runner/issues/1911) · Prerequisite for [MagicDNS pairing #1867](https://github.com/yicheng47/runner/issues/1867)

## Motivation

**Upgrading Runner must never require pairing again.** A MacBook Pro paired to Mac Studio yesterday should open the same terminal after either computer updates. No new invitation, PIN, sign-in, approval or listener is required.

Today Mac Studio recognizes the MacBook’s incoming pairing key. If the MacBook forgets Mac Studio and later pairs again, it generates a different key. Mac Studio cannot tell whether the two keys came from the same Runner installation. Before #1867 can admit a device by Tailscale ownership, the host needs to recognize a previously revoked installation even when it presents a fresh key.

## Scope

Use the existing Runner host key as the installation identity on desktop and headless Runner, including when Runner acts as a client. Each explicit pairing creates an independent credential for one direction. Apply the same rules over LAN, Tailscale and Runner Relay. Older desktop and mobile clients keep working.

| What Runner knows | What it means |
| --- | --- |
| Installation | Possession of the existing host private key identifies this Runner installation. Compare the full verified public key internally. Keep the current fingerprint for display and existing computer IDs. |
| Pairing | A dedicated client key lets one installation open one host. That host records and revokes the key independently of all other keys. |
| Route | A way to reach the pinned host. Adding, disabling or reordering routes changes neither identity nor access. |

**Pairing again preserves earlier grants.** Even when the host recognizes the installation, it cannot tell which earlier keys the owner still uses. #1924 owns identity proof, matching and revocation. [#1744](https://github.com/yicheng47/runner/issues/1744) uses those results to distinguish the incoming keys and show exactly which one Revoke targets. Neither feature automatically replaces a key or adds a separate cleanup action.

Recognizing a computer never grants access, opens a reverse connection or enables a listener. Keep link, QR and Relay PIN authorization unchanged. #1867 owns the same-owner policy, Tailscale node checks, MagicDNS UI and warnings about possible automatic admission.

### What a user sees

Suppose MacBook Pro can open Mac Studio through Relay. Mac Studio cannot open MacBook Pro.

1. **Upgrade either computer.** Access works immediately with the saved key. Once both support identity verification, Mac Studio learns the MacBook’s identity on a normal authenticated connection. No second pairing notification appears.
2. **Add LAN.** The MacBook tests the new address against the pinned Mac Studio key. It keeps the same pairing, even if the identity update has not happened yet.
3. **Pair in reverse.** Mac Studio needs its own explicit authorization. Once the verified incoming installation matches the outgoing pin, Runner can show **Both ways** even if the names differ.
4. **Forget Mac Studio on the MacBook.** Remove only that outgoing pairing locally. Mac Studio keeps its incoming record. Its independently authorized access to the MacBook still works.
5. **Pair the MacBook again.** Once Mac Studio verifies the fresh key belongs to the same installation, it shows two incoming entries and one outgoing entry. Each incoming key has its own Revoke action.
6. **Revoke the older key.** The newer key and reverse access keep working. Once Runner confirms the remaining one-to-one match, Mac Studio shows **Both ways** again. Revoking that last incoming key leaves **Can open**.

### Upgrade without re-pairing

| Situation | Required behavior |
| --- | --- |
| Either peer runs an older build | Keep the existing pairing and reconnect protocols. Send no unsupported messages. A missing installation binding stays unknown. No deadline for upgrading the other peer. |
| Both peers support identity proof | On the next ordinary authenticated connection, verify and record the association in the background. Repeat safely after interruption. An offline computer needs no migration until it connects. |
| New explicit pairing | Keep generating a fresh client key. When both peers support the exchange, prove the installation on that connection. If recording the association is interrupted, keep the explicitly authorized key and retry on reconnect. |
| Only outgoing access has ever been used | Reuse any existing host identity, including a restored legacy identity. If this installation has never had one, create it once in the existing secret store when needed. Leave incoming routes, account state and PIN untouched. |
| Proof unavailable, invalid or inconsistent | Preserve the working pairing and any earlier verified association. Do not record a guessed identity. Retry a transient failure on a later connection. Refuse any new admission that depends on missing or conflicting evidence. |

Preserve all existing host pins, private keys, pairing times, route choices, disabled states, Relay links and PIN lock state. Do not rewrite all records at startup, rotate credentials, contact offline peers, or ask users to delete working pairings. A successful identity update must not change the terminal session or count as a new device.

### Revocation and reset

**Revoke incoming access** on Mac Studio targets the selected pairing key. Close its channels on every route, reject subsequent use of that key, and retain a local block against future automatic pairing by its verified installation. Do this even before #1867 ships. Keep other already authorized keys active, including another key for that installation. To end those connections too, revoke those keys individually.

- A new client key, local Forget, a changed name or address, a restarted daemon or a changed route cannot clear the block. A fresh authorized link, QR code or Relay PIN may establish a different key. It never reinstates the revoked key or erases the block on automatic pairing.
- If an older key is revoked before its installation can be verified, revoke the key anyway. Report the missing binding to the local caller. Never infer identity from a matching name or account, nor delay revocation until the client reconnects. #1867 also blocks any independently verified Tailscale node and warns when coverage is incomplete. Leave other devices’ settings alone.
- If Runner cannot read the installation bindings, it can still revoke the selected key using the separate revocation record. Report only the blocks actually saved. If Runner cannot save the exact key and any known block, report failure, keep the row available for retry and explain that a full daemon restart can lose the unsaved restriction.
- **Reset remote access** remains a deliberate identity change. Preserve its existing confirmation and effects, including clearing local pairings in both directions, the PIN and Relay enrollment. Other computers keep their pins and blocks. A changed host key still requires the existing explicit verification and pairing flow. An upgrade never invokes reset.
- The identity follows the key. Two isolated Runner profiles on one computer can have different identities. Copies of the same private key cannot be distinguished. A reset or loss of that key can make the installation unrecognizable. #1867 checks the verified Tailscale node independently even after a Runner reset.

## Implementation phases

### 1. Reuse the host identity

In `runner-daemon/src/remote/store.rs`, check identity continuity **before the first migration write**. Read the stored host identity, any v1 Relay key and the saved host fingerprint. Where both keys exist, compare their full public keys. Verify the selected key against the saved fingerprint when present. On any disagreement, preserve both secrets, enrollment and trust unchanged for recovery. A matching legacy key can be adopted once. Verify the saved identity before removing the legacy copy.

Let `remote::run` finish restore and first-use eligibility checks before considering creation. Keep `Identity` and `host-identity` as the single source of truth. Serialize first client use with host enablement, sign-in and reset. Share the resulting identity with the daemon’s host state. Keep `ClientKeys` and the fresh key generation in `client::pair_with_targets` independent.

Distinguish a client that never hosted from a failed read, corrupt identity or evidence of a missing prior key. Never overwrite a stored identity on error or associate a replacement with old trust automatically. If continuity is uncertain, skip optional identity learning and preserve usable outbound credentials. Creating a client identity must not consume the first-use Tailscale choice in #1867.

### 2. Prove the association on the authenticated channel

The [current protocol](../tech/remote-control.md) authenticates each pairing key separately. Keep its link, PIN and reconnect frames and known-answer fixtures compatible. For explicit pairing and reconnect, use an additive Companion v1 capability in `Welcome.features`. Only participating clients send proof, after authenticating the host and checking its pin or completing explicit host verification. Bind the result to the actual connection in `runnerd`. Skip probes, endpoint tests, directory lookups and unconfirmed previews. Acknowledge a learned association only after saving it. If the reply is lost, verifying the same association again is harmless.

The proof must establish possession of the installation’s private key for this session, host, operation and authenticated pairing key. A claimed fingerprint, a public key in `Hello` or control of the pairing key alone is insufficient.

**Proposed exchange for protocol review.** Use the standard Noise IK pattern already supported by `snow` in a separate, versioned exchange inside the encrypted connection. The client uses its installation key for this proof only. It already knows the verified host key. Bind the exchange to a distinct purpose, operation, both outer public keys and the completed outer handshake hash using [Noise channel binding](https://noiseprotocol.org/noise.html#channel-binding) and [`snow` 0.9.6](https://docs.rs/snow/0.9.6/snow/struct.HandshakeState.html#method.get_handshake_hash). Derive the installation identity from the authenticated peer key. Reject a match with the destination’s own host key. Never accept the proof as a normal reconnect, create another Companion session or pass commands through it. Keep proof work bounded and cancellable. Require independent protocol review and interoperability fixtures before shipping.

**MagicDNS confirmation in #1867 requires proof before admission.** Once outer Noise XX message 3 completes, both sides have the final handshake hash and the host has the new pairing key. The client now sends #1924’s proof in a dedicated encrypted frame on that channel. The versioned confirmation requires this exchange without waiting for `Welcome.features`. The host verifies the proof, refreshes live Tailscale evidence and checks both installation and node blocks before committing trust. Only a durable commit permits an encrypted success reply followed by `Hello` and `Welcome`. Reject a missing or invalid proof without granting access. The optional compatibility path applies only to explicit pairing and reconnect.

Only the authenticated destination learns the client’s stable identity. Hosts that receive that identity can recognize it across pairings and could compare it with each other. Limit that disclosure to the encrypted exchange and private host storage. Omit the new association from invitations, Relay metadata, peer discovery, logs and telemetry. Keep installation bindings and row matches out of `PairedDevice`, `Computer`, `RemoteTrust` and both `runner remote devices --json` and `runner remote computers --json`. Do not publish a new directory of installation IDs.

### 3. Persist verified bindings and revocations

Extend private v1 `remote-trust.json` with two independent records scoped to this host identity. The bindings record maps each full incoming public key to at most one verified installation. Several keys can belong to one installation. Never silently reassign a bound key. The revocation record retains full revoked pairing keys and installation blocks independently of the active device list and bindings.

Absent legacy bindings mean unknown. Preserve damaged, newer or foreign records on unrelated writes and keep valid device rows readable. Disable automatic admission while either record is unreadable. A successful revoke always saves the exact revoked key, even when the binding is unknown. If the revocation record itself is unreadable, refuse new grants, keep unrelated existing pairings working and follow the failed revoke path.

Use the serialized trust writer in `remote/channels.rs`. Before recording proof, recheck the channel, host identity, exact pairing key and current trust generation. Discard stale results after disconnect, revoke or reset. Persist removal of a key and any verified block together. Recheck the block at admission commit so a concurrent attempt cannot restore revoked access.

Handle a failed revoke inside `remote::run` and return a retryable error. Keep the affected row visible for retry. Reject the key in `channels::authorize` and retain pending restrictions across actor restarts until the save succeeds. Warn that an unsaved restriction can be lost on full daemon restart.

### 4. Match directions without guessing

Replace the unique-name heuristic in `remote_client/model.rs::incoming_devices` with a daemon-verified match to the full pinned outgoing host key. Add two local operations in `runner-core/src/protocol/api.rs`. Neither is available through remote Companion commands.

- The desktop requests a separate map from outgoing computer IDs to incoming pairing fingerprints, containing only one-to-one matches. Refresh it whenever `Trust` or `ClientKeys` changes, including after learning, Forget or Revoke. Discard stale results. If the map is unavailable, keep rows separate.
- An additive revoke operation returns updated trust and two coverage flags indicating whether the host blocked a verified installation and a verified Tailscale node. #1867 supplies the node check. The desktop and CLI use the flags for local feedback without returning identity values. Keep the old `remote_revoke_device` response compatible and enforce the same revocation through both calls.

Reuse the current **Computers and phones** states. Show **Both ways** only for a verified one-to-one match. If several incoming keys match, keep each separately addressable alongside the outgoing entry. Keep unknown or conflicting entries separate even if names are identical. An account listing alone cannot establish a match.

Update [Pairing](../guide/remote-control/pairing.md), [Remote access](../guide/guides/remote-access.md), [Troubleshooting](../guide/guides/troubleshooting.md), their Simplified Chinese counterparts, [remote computer identity](../arch/arch.md#38-remote-computer-identity) and the [protocol walkthrough](../tech/remote-control.md) with the implementation. Explain why an unfamiliar older entry can remain separate until it reconnects.

## Verification

### Automated

- **Upgrade compatibility.** Load pre-feature secret stores, trust and directory fixtures, including a client-only profile, legacy Relay identity, disabled routes and a locked PIN. Exercise both upgrade orders and an older phone client. Compare original credentials, pins and settings before and after reconnect. Verify no pairing prompt, window, notification or new permission. For conflicting keys or a mismatched host fingerprint, verify zero migration writes across restart.
- **Proof and privacy.** Cover successful proof on dedicated pairing keys, absent capability, interrupted backfill, conflicting evidence, a proof from a different session, wrong host or key and an unexpected identity after reset. Keep legacy wire fixtures passing. Reject self and early `Hello` during automatic admission. Check that neither CLI list exposes the new association. Test the local map, coverage flags, legacy revoke response and stale replies.
- **Concurrency and durability.** Race first outgoing use with listener enablement and reset. Exercise failed stores, repeated backfill, revoke during proof or admission, restart and stale writes. With unreadable bindings, verify a successful revoke survives daemon restart. With unreadable revocations, verify failure, immediate restriction and retry. Verify known, unknown and blocked outcomes for #1867 without enabling MagicDNS pairing.
- **Direction and route independence.** Cover matching keys with different names, different keys with identical names, multiple credentials for one installation, renames, changed pins, route edits, fallback, explicit recovery and reverse access. Stress new or changed tests that use real background work with 20 nextest iterations each.

### Live checks

Use isolated development profiles in the [same-Mac](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) or [same-PC](../tests/full-smoke-test.md#same-pc-two-host-relay-fixture-windows) fixture. Select the affected portions of the [remote regression cases](../tests/regression/remote.md). Never reset or revoke a real user’s device.

| Changed behavior | Check and evidence |
| --- | --- |
| Upgrade without re-pairing | Start with a working pair on the prior release. Upgrade one side, reconnect, then upgrade the other and restart both. Repeat in the opposite order. Open a terminal each time with the original credentials, settings and pairing dates. Verify no new approval or notification (REMOTE-PAIR-02). |
| Client-only identity and reverse access | Pair by link with incoming routes off, then enable hosting and pair in reverse via Relay PIN. Verify no listener started earlier. Rename one side and confirm **Both ways**. A same-name unrelated profile stays separate (REMOTE-PAIR-01, REMOTE-PAIR-03, REMOTE-PAIR-10). |
| Route independence | Test and save a second route, switch routes and reconnect. Check one unchanged pairing, including with Tailscale where available (REMOTE-ROUTE-01). |
| Forget, pair again and revoke | Repeat the MacBook example above. Revoke a live key via desktop and repeat with `runner remote revoke` on a disposable pair. Verify disconnection across routes, unchanged independent access and persistence after restart (REMOTE-PAIR-06, REMOTE-PAIR-07). |
| Reset versus upgrade | Reset only an isolated test host. Verify the changed fingerprint, cleared local trust, rejection of the stale host key and deliberate recovery (REMOTE-ACCOUNT-03). |

Record the builds, upgrade order, platforms, outcomes, gaps and redacted evidence in `docs/tests/runs/1924-persistent-device-identity-<platform>.md`. Mark unavailable required checks blocked. The two-node Tailscale ownership checks belong to #1867.
