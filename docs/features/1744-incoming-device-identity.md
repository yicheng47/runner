# 1744 — Distinguish incoming pairing keys before revoking access

[Tracking issue #1744](https://github.com/yicheng47/runner/issues/1744) · Depends on [persistent Runner identity #1924](https://github.com/yicheng47/runner/issues/1924) · [Identity spec and plan in #1926](https://github.com/yicheng47/runner/pull/1926)

## Motivation

A Mac paired with the same Linux host three times over LAN. Between attempts, **Forget** deleted the Mac’s local client key. Linux kept each incoming grant. All three rows showed the same name, and two had the same relative last-seen time. The owner needed to tell which key was still in use before revoking an older one.

**Show the incoming key that each Revoke action will remove.** Two computers can share a name, and one installation can have several authorized keys. Each key remains individually revocable.

## Scope

[#1924](https://github.com/yicheng47/runner/issues/1924) owns identity proof, migration, trust storage, the daemon’s verified matches and the effect of Revoke. This feature uses those results in the desktop list, topology, switcher and details. It changes no pairing protocol, daemon API, CLI output or authorization policy.

- Pairing again adds a fresh grant. Keep every earlier grant until explicitly revoked. **Forget** removes only the outgoing pairing on the computer that performs it.
- **Revoke incoming access** targets one incoming key. It also blocks future automatic pairing by the verified installation. Other authorized keys and reverse access remain usable. A key whose installation is unknown can still be revoked. Show the coverage and errors reported by #1924.
- Use the daemon’s one-to-one matches. Names, account listings and last-seen times never establish a match. A verified installation can have more than one incoming key. Never pick a key based on recency or offer a bulk action.

### What the owner sees

Suppose the Linux host can also open the Mac. After the Mac pairs again, Linux has two incoming keys and one outgoing pairing for that installation.

| State on Linux | What appears | Effect of Revoke |
| --- | --- | --- |
| Two incoming keys match one outgoing pin | Two separately identifiable incoming rows and one **Can open** row | Revoking the older key leaves the live key and outgoing pairing. Once the surviving match is confirmed, they form one **Both ways** row. |
| One verified incoming key matches the outgoing pin | **Both ways** with separate computer and incoming fingerprints in details | Revoking the incoming key leaves **Can open** and the outgoing connection intact. |
| Incoming key with no verified match | A standalone incoming row, even when a computer has the same name | Only that row and its incoming edge disappear. An account listing without a local pairing stays **Not paired**. |
| Older pairing awaiting verification | Separate entries until an authenticated reconnect establishes a unique match | The owner can revoke the selected key immediately. Never infer an installation from another entry. |

### Identify the target

Keep the existing compact rows. When incoming entries share a display name, show a distinguishing part of each incoming fingerprint in the list so the owner can compare them without opening every menu. If the short values coincide, show enough groups to distinguish them. Use the full value for every action.

- In an incoming-only popover or any menu offering Revoke, including the switcher, show the full **Incoming fingerprint** for the selected grant. It matches `PairedDevice.fingerprint` in `runner remote devices --json`.
- In two-way details, keep **Computer fingerprint** and its copy action. Show **Incoming fingerprint** beside **Revoke incoming access**. The computer fingerprint identifies the pinned destination. Never pass it to Revoke.
- Use only existing public row data and the match result. Do not expose an installation key or add a peer identity field to trust, device lists or CLI output.

The design source is `runner/desktop/specs/1744-incoming-device-identity.pen` in the private design repo. The earlier one-row replacement in `IYdxt` is superseded. `U2nFWs` is a reference for the incoming popover layout only. `vKJx2` documents the original problem. Before UI implementation, update the frames for separate same-name entries and the surviving two-way row, then confirm the revised design. Keep offline layout work in [#1726](https://github.com/yicheng47/runner/issues/1726).

### Refresh and errors

Keep `Computer.id` for computer rows. Key standalone rows and their controls by incoming fingerprint. Revalidate the displayed target before dispatch. If a refresh removes the grant or changes the match under an open menu, dismiss the stale action. Never redirect it to the remaining key.

On success, use the updated trust and refreshed matches to remove only the selected incoming entry from the list, map and offline tray. On a failed save, keep the affected row visible for retry and show the daemon’s restart warning. A visible pending row does not mean access still works. After a timeout, refresh before offering a retry.

## Implementation phases

1. Use #1924’s shared row model in `crates/runner-app/src/surfaces/remote_client/{model,mod,picker,route_controls}.rs` and `settings/remote/{routes,topology}.rs`. Keep the same target across the list, map, popup and details. Preserve the daemon’s matching and revocation semantics.
2. Localize the affected labels and feedback in English and Simplified Chinese. Update [Remote access](../guide/guides/remote-access.md), [Pairing](../guide/remote-control/pairing.md) and their [Chinese](../guide/zh-CN/guides/remote-access.md) [translations](../guide/zh-CN/remote-control/pairing.md) to explain the two fingerprints and how to verify which key was revoked.

## Verification

### Automated

- Cover identical names and last-seen times, colliding short labels, different names on a verified pair, an older unverified key and an unpaired account listing. Check unique row IDs, full incoming values in every Revoke menu and the exact fingerprint sent by both desktop actions.
- Test the transitions in the table, a stale open menu during refresh, a failed save with retry and an uncertain timeout. Verify the surviving key and the reverse direction remain independently operable. Compare displayed values with the existing device-list fixture.
- Run `cargo test --locked -p runner-app`, `make clippy`, `make fmt-check`, `python3 script/check-guide-translations.py` and `git diff --check`. Stress new or changed tests that wait on real background work with 20 nextest iterations each.

### Live QA

Use the reviewed candidate, QA lock and [same-Mac two-host fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) with disposable profiles. Select the relevant portions of [REMOTE-PAIR-03, REMOTE-PAIR-06, REMOTE-PAIR-07, REMOTE-PAIR-10 and REMOTE-ROUTE-02](../tests/regression/remote.md#pin-and-pairing).

1. **Identify duplicate keys.** With LAN listening on B, pair A → B by link. Enroll both test profiles and pair B → A independently via Relay PIN. Confirm **Both ways** on B before using Forget on A. Pair A → B again with a fresh link. Once B shows the three rows from the example, compare its two same-name incoming entries against `runner remote devices --json`. Check distinct labels and the full incoming value in each menu.
2. **Keep the right access.** Revoke the older key on B while the newer connection is live. Confirm the connection survives and **Both ways** shows the surviving fingerprint. Verify the old key stays gone after refresh and restart. Reconnect, revoke the live incoming key and confirm the terminal disconnects while B can still open A.
3. **Avoid false matches.** Pair two disposable profiles with the same display name but different identities. Revoke one and reconnect the other. Check the list, topology, offline tray, switcher and details in English and Simplified Chinese, Carbon and Runner Light, at narrow and wide widths.

Record builds, evidence, cleanup, retries and coverage gaps in `docs/tests/runs/1744-incoming-device-identity-mac.md`. Omit live codes, links and secrets. Record physical Linux-host coverage separately if available.
