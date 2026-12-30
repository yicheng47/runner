# 1924 — Implement persistent Runner device identity

[Tracking issue #1924](https://github.com/yicheng47/runner/issues/1924) · [Feature spec and live checks](../features/1924-persistent-device-identity.md) · Prerequisite for [MagicDNS pairing #1867](https://github.com/yicheng47/runner/issues/1867)

**Release invariant.** A working pairing must reconnect after either side upgrades, even if the other side never upgrades or installation verification is unavailable. Use the existing host key to recognize an installation. Keep the per-host client credential as the authority for its existing access. No startup migration, new listener, second pairing notification or user prompt.

Land the following steps in order on the #1924 branch. Keep the new capability unadvertised until both sides, persistence and revocation are ready. This plan assumes the spec’s current **Revoke incoming access** rule. A separate action for removing stale entries remains undecided. Do not add that action, a new settings screen, Tailscale lookups, discovery or automatic admission here.

## 1. Establish the upgrade baseline and one identity owner

Start with fixtures in `crates/runner-daemon/src/remote/` from the current formats in `store.rs`, `trust.rs` and `client/directory.rs`. Include two-way access, a never-hosted client, a v1 Relay enrollment carrying its original key, a locked PIN and an offline peer. Use disposable test identities. Compare full public keys, host pins, pairing timestamps, account links, endpoint settings and disabled routes before and after upgrade.

| Current storage | Change in #1924 |
| --- | --- |
| `Identity` under `host-identity` | Reuse the saved key and PIN. A client that has never hosted can create its first identity lazily. |
| `ClientKeys` under `client-keys` | Leave the representation and sharding intact. Each entry contains this client’s dedicated private key and the destination’s pinned public key. Never treat that public field as the local installation. |
| `remote-trust.json` v1 | Add private associations and revocations in step 2. Old records need no rewrite to work. |
| Local computer directory | Keep computer IDs, aliases, names, routes and priority. Never reconstruct trust from this directory. |

In `remote/mod.rs`, make `remote::run` the single owner of installation identity creation. Finish `store::restore` and legacy key adoption before serving proof requests. Preserve the order needed by #1867 to capture new-install eligibility before creating secrets. A later proof request cannot consume that suggestion.

1. Give `client::Client` a private, bounded request path to the existing remote actor in `spawn_with_signal_and_options`. Only a selected authenticated route can request a proof. Never expose an operation that accepts arbitrary data to prove or returns a private key through local IPC or Companion.
2. Serialize first use with listener enablement, sign-in and `RemoteHandle::reset_identity`. Reuse the loaded `Machine` identity. For a genuine first creation, run `Identity::load_or_create` off the actor thread, persist before use and install the same result in the machine. Do not hold the client pairing or directory lock while awaiting the actor.
3. Treat read errors, invalid secrets and evidence of a missing prior identity differently from first use. Check existing enrollment, incoming trust and prior identity metadata. When continuity is uncertain, skip optional learning and preserve usable client credentials. Never replace an unreadable key or associate old trust with a new one. Invalidate outstanding work before reset clears the client store. Discard results from an earlier identity generation.

**Check.** Concurrent first client use and host enablement produce the same fingerprint. A client-only connection leaves all incoming routes off. A store failure or an older peer cannot turn a successful reconnect into a pairing request. Extend `legacy_enrollment_upgrade_reconnects_with_its_original_fingerprint` and `set_tailscale_creates_identity_when_absent_and_never_replaces_load_error` in `remote/tests.rs` to check the same identity after first client use.

## 2. Persist associations and enforce revocation first

Extend `remote/trust.rs` with an optional, independently versioned private record scoped to the local host public key. Store a map from full incoming pairing public key to verified installation public key, a set of revoked pairing keys and a set of installation keys blocked from automatic enrollment. Use the existing canonical key encoding. Use fingerprints only to select existing rows. Resolve to one full key before mutation and reject an ambiguous selection.

Read the extension as a raw JSON value before validating its version, owner and keys. Missing legacy data starts unknown. Preserve unreadable or newer data on unrelated saves. Keep valid outer device records, PIN counters and lock state usable. Unknown or damaged policy cannot authorize automatic enrollment. A missing association is never a positive match.

| Operation | Serialized decision |
| --- | --- |
| Learn on an authorized connection | Require the same live channel instance, host generation and still-trusted client key. Insert once. Repeat of the same binding succeeds without rewriting. Reject a conflicting binding and preserve the earlier one. |
| Reconnect or pair explicitly | Check the exact key against pending and durable revocations. Keep existing trusted keys usable even when their installation is blocked from automatic enrollment. A fresh explicit pairing can create a different key without removing the block. |
| Revoke one key | Capture the binding before removing the device. Revoke the exact key and block its verified installation from future automatic pairing in one atomic replacement. If unknown, revoke the key alone and report the narrower coverage. Preserve sibling keys, the reverse direction and the global setting. |
| Forget or reset | Forget uses the existing outgoing key removal path. A confirmed reset invalidates old operations and clears local access state with the identity change. Never carry associations to a different host key or modify another host’s denials. |

### Write ordering and failure

Use the shared `Inbox::trust_writes` and `channels::TrustWrites` for both direct and Relay pools. Record the pending restriction before closing channels. Keep `Channels::revoke` on direct connections and `channels::transition` for Relay and terminal resume cleanup. Reject a pending key in `authorize`, pairing completion and `Trust::record_paired` paths. A late proof must never recreate a device.

- Build each save from the current actor state with pending restrictions applied. Keep the generation ordering in `persist`. A superseded job returning successfully is insufficient evidence of a particular mutation. Acknowledge only when the durable snapshot includes it. Do not save `apply_input`’s pre-mutation snapshot over a newer denial or restore a revoked key on rollback.
- Handle revoke failures directly in `remote::run`. Letting `Effect::SaveTrust` propagate an error can restart the actor with stale disk state. Keep the restriction and the retry information in the shared writer across actor restarts. Keep the row visible and retryable, reject its access and return an error explaining the risk of a full daemon restart before saving. Do not report success on an unrelated status update.
- If an optional binding write fails, preserve the authorized pairing and retry on a later authenticated connection. Publish a verified match only after persistence. Recheck the key and revision on completion. A revoke ordered after verified learning must include that binding, even if the earlier save is still completing.

**Check.** Exercise revoke during learning, delayed and failed saves, retry, actor restart, full restart after success, two keys with the same name and two keys from one installation. Verify no reopened channels, lost denials or changes to independent access. Keep `failed_reset_identity_save_preserves_trust_after_signout` passing so an unsuccessful reset cannot erase existing access.

## 3. Define the proof once and check compatibility

The proof design below is a proposal for independent protocol review. It reuses the [feature spec’s exchange](../features/1924-persistent-device-identity.md#2-prove-the-association-on-the-authenticated-channel). Freeze the wire format and shared fixtures before advertising support.

### Carry authenticated context

In `runner-core/src/companion/channel/handshake.rs`, capture the final [Noise channel binding](https://noiseprotocol.org/noise.html#channel-binding) with [`snow` 0.9.6](https://docs.rs/snow/0.9.6/snow/struct.HandshakeState.html#method.get_handshake_hash) after handshake completion and before consuming the state with `into_transport_mode`. Cover both sides of `HostPair::finish` / `BrowserPair::finish` and `connect` / `BrowserConnect::accept`. Return a small connection-scoped context alongside the transport. Include the operation, full host key, authenticated client pairing public key and handshake hash. Derive them from the established session. Never accept replacements from a message body.

Keep the existing PIN, link and reconnect frames, prologues and transcript fixtures byte-compatible. Propagate the context through the host’s `Authorized` result and `Decision::Open`, and through the client’s `route::pair`, `connect_handshake` and `InitialRoute`. Discard it with the channel. No change to the outer `Records` counters or credit handling.

### Verify possession

Use a separate standard Noise IK exchange in `runner-core/src/companion/channel/` through the existing `snow` library. Use the connecting installation’s host key as initiator and the verified destination host key as responder. Give the proof its own versioned purpose, distinct from reconnect, explicit pairing and MagicDNS. Agree on one canonical representation of the operation, host and client keys in role order, and final outer hash. Both peers construct it locally. Cover explicit link, PIN, reconnect and future MagicDNS confirm as distinct operations.

Accept only the authenticated initiator key from the proof. Reject a match to the destination itself. Return a verified installation key to the daemon and a proof reply for the initiating peer. Never turn the inner exchange into an open Companion session. Keep private key material, proof bytes, hashes and associations out of diagnostics. Bound message size and work per connection. Drop partial state on timeout, cancellation or channel replacement.

| Caller | When proof can run | Failure or interruption |
| --- | --- | --- |
| #1924 explicit pairing or normal reconnect | Optional, after the host has authenticated the pairing key and the client has verified the host and received encrypted `Welcome`. | Keep the working credential and any earlier binding. Retry learning on a later eligible connection. |
| #1867 automatic confirmation | Required in a distinct encrypted record after outer message 3 and before trust commit or `Hello`. The confirmation version requires proof without waiting for capability negotiation. | No admission without proof. Once proof transmission starts, a lost reply can mean the host saved a key. #1867 owns the recovery flow. |

Provide #1867 with the shared verifier and a host-local check for a verified installation against current and pending blocks. Return a distinct unavailable result when the policy cannot be read. A clear installation check alone grants nothing. #1867 adds live same-owner and node checks, repeats the decision at the serialized write, saves the key with both bindings and sends encrypted success only after persistence. Exercise the boundary with fixtures here. Do not ship a MagicDNS listener or confirmation path in #1924.

**Check.** Preserve `golden_channel_transcripts` and add separate interoperability fixtures for the proof. Verify matching peers, the wrong connection, operation or key, conflicting identity, self, missing or invalid proof, cancellation and a lost acknowledgement. Get independent review of the concrete protocol and vectors before enablement.

## 4. Learn identity on the selected connection

1. **Negotiate.** Define an additive Companion v1 feature such as `installationProofV1` in `runner-core/src/companion/mod.rs`. Add a bounded request and reply in `companion/messages.rs`, including the numeric request ID, explicit decoding, redacted debug output and response routing. Advertise via `runner-daemon/src/companion/mod.rs::FEATURES` only when ready. With no feature, send nothing. A capable host never waits for a legacy client to prove itself.
2. **Select the client route.** In `remote/client/route.rs::run`, start learning only on the installed, authenticated route after `Welcome`. For a new explicit pair, use the route handed off after `client::pair_with_targets` saves the credential. The lower-level handshake also serves candidate races, route probes and **Test & Save**. None of those callers should create an identity or transmit proof. Use the existing request queue and one outstanding proof per live channel. Continue terminal traffic while it runs.
3. **Verify on the host.** In `remote/channels.rs::serve`, handle proof within the encrypted channel before forwarding ordinary requests to the Companion adapter. Carry channel ID, instance and authenticated context to the daemon. Verify against the live entry and send the binding to the writer from step 2. Process completion asynchronously so terminal data, heartbeat and sleep handling continue. Reply only to that channel instance after a durable insert or an identical durable match.
4. **Handle churn.** Cancel on route replacement, sleep, Forget, revoke, reset or disconnect. A reply from an old generation cannot affect the new one. Keep a rejected or interrupted optional exchange separate from PIN and link failure counters, pairing windows, account state, pairing notifications and reconnect policy. A peer that learns nothing still has exactly the access granted by its saved key.

**Check.** Run a mixed-version matrix with each side upgraded first. Include a never-hosted client, a phone that lacks the capability, a cancelled race with two viable routes and a higher-priority route replacing an active terminal. Only the selected authenticated route may disclose the installation to the paired host. Two authorized hosts could compare the stable identity they each receive.

## 5. Match directions and revoke exactly one key

Add two local daemon operations in `runner-core/src/protocol/api.rs`. Keep them out of remote Companion commands and the CLI’s generic request path. Do not add binding data to `PairedDevice`, `Computer` or `RemoteTrust`.

| Proposed local operation | Result and consumer |
| --- | --- |
| `remote_device_matches()` | Return a revision and one-to-one pairs of existing outgoing computer IDs and incoming pairing fingerprints to the desktop. Compare the verified incoming installation against `ClientKey.public` inside the daemon. Omit missing, ambiguous, revoked and self matches. Never send raw installation keys. |
| `remote_revoke_device_with_coverage(fingerprint)` | Return updated trust and booleans for whether this revoke blocked a verified installation and a verified Tailscale node. Node coverage stays false until #1867. Keep `remote_revoke_device` as a compatibility wrapper around the same mutation. Never retry an uncertain write through a second API. |

- **Invalidate matches.** `remote::publish` currently emits `remote/trust` only when the public snapshot changes. Learning a private association can leave that snapshot equal. Send a local revision-only invalidation when a durable match input changes, including `save_paired`, `update_key`, reset and binding updates. Publish only a revision on the event stream. Fetch the matches through the typed local request. Refresh the map on initial load and reconnect too. Fetch from local state without a Relay directory request. Ignore stale responses and clear uncertain matches until refreshed.
- **Display.** Handle invalidation in `runner-app/src/app_store.rs` and keep the map with the remote client state. Pass it through `surfaces/remote_client/model.rs::incoming_devices` and `computer_rows`, the picker, list, detail and topology consumers. Remove the unique-name join. Show **Both ways** only for a current verified one-to-one match. If multiple incoming keys have one verified identity, show separate entries and preserve the outgoing computer. Keep a listing without a local key unpaired.
- **Act.** Replace the fingerprint loops in `remote_client/mod.rs` and `route_controls.rs::revoke_computer_incoming` with the selected incoming fingerprint. Revalidate the target if the selection changed. Refresh trust and matches on success. On failure retain the entry and surface retry. Forget still uses the outgoing computer ID. In `runner-cli/src/remote.rs`, preserve the existing revoke command and both list JSON shapes. Limit feedback to coverage and outcome. #1867 adds its user-facing warning about automatic admission.
- **Verify isolation.** Cover new request and reply serialization in `runner-core/src/protocol/tests.rs`, the generic request exclusion in `runner-cli/src/client.rs`, both CLI JSON outputs and the legacy revoke result. Exercise both desktop actions, updates with unchanged public trust, stale replies, mismatched names, identical names, failed writes and the transition from **Both ways** to **Can open**.

## 6. Validate and hand off to #1867

| Evidence | Required result |
| --- | --- |
| Upgrade fixtures and real builds | Pair on the prior release using disposable development data. Upgrade the client first, then repeat with the host first from a fresh baseline. Reconnect and open a terminal at each step and after restarting both. No new approval, fingerprint change or loss of routes. |
| Identity and authorization | A client with listeners off learns its identity without enabling hosting. A deliberate reverse pairing uses that identity and its own credential. Learning alone grants nothing. Legacy and offline peers remain usable. |
| Revocation and recovery | Forget, pair again, then revoke one of two keys. Verify the active target disconnects on all routes, the other key and reverse access work, the saved block survives restart and a fresh explicit key leaves the block in place. Test automatic admission decisions through the local policy interface only. |
| Privacy and resilience | Check the desktop map and CLI outputs, failed saves, actor restarts, interrupted proof and explicit reset. Logs, events and screenshots contain no private proof material. |

Use [the spec’s live matrix](../features/1924-persistent-device-identity.md#live-checks) and the [remote regression cases](../tests/regression/remote.md) on the reviewed implementation candidate. Record the prior and candidate builds, upgrade order, case results, redacted evidence and any blocked checks in `docs/tests/runs/1924-persistent-device-identity-<platform>.md`. Keep real Tailscale owner and tunnel validation in #1867.

Run focused tests at each step. For the integrated candidate run the following checks, then stress each new or changed real-background test with `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'`.

```sh
cargo test --locked -p runner-core -p runner-daemon -p runner-cli -p runner-app
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
python3 script/check-guide-translations.py
```

Update [Pairing](../guide/remote-control/pairing.md), [Remote access](../guide/guides/remote-access.md), [Troubleshooting](../guide/guides/troubleshooting.md), their Simplified Chinese counterparts and the [remote protocol walkthrough](../tech/remote-control.md) with the implementation. Explain the difference between recognizing a device and granting access, why older rows may remain separate and what Revoke changes. Update affected regression expectations. Regenerate the CLI reference only if help changes.

**Handoff.** #1867 can rely on #1924 once the reviewed proof exchange, durable binding and denial checks, local coverage result and tests showing that upgrades preserve access are in place. Reuse those paths. Leave #1867 responsible for proving the live Tailscale connection, obtaining host consent and enforcing both installation and node blocks before admission.
