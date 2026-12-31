# Add a Tailscale computer by MagicDNS name

[Tracking issue #1867](https://github.com/yicheng47/runner/issues/1867) · [Pairing umbrella #1911](https://github.com/yicheng47/runner/issues/1911) · [Implementation plan](../impls/1867-magicdns-pairing.md) · Desktop design signed off 2026-12-30

## Motivation

A laptop owner who knows their server’s name should be able to pair from the laptop alone. Today direct Tailscale pairing requires a fresh five-minute pairing window on the host for each new client. For a headless server that usually means opening SSH, running `runner remote pair` and copying the link before it expires.

After one setup on the host, enter `mac-studio` or `mac-studio.tail1a2b.ts.net`, check the destination and connect. The host decides whether the two devices have the same Tailscale owner. Automatic discovery and a picker belong to [#1909](https://github.com/yicheng47/runner/issues/1909).

## Scope

Ship the first Tailscale slice on desktop and in the headless host CLI. After setup, a person on a new computer can enter the host’s MagicDNS name and confirm its identity without SSH, a link, a PIN, a Runner account or a second approval on the host. The name locates the computer. Runner grants access only after the host verifies that both ends belong to the same personal Tailscale owner and that this device is eligible to pair.

Keep the host’s existing one-way Runner pairing model. One pairing can authenticate over any configured and enabled route to that host. The client saves only the Tailscale endpoint during this flow. The user can add LAN or link Relay later under the existing rules. Receiving access never grants access in the reverse direction.

**Existing devices keep working without pairing again.** [Persistent device identity #1924](./1924-persistent-device-identity.md) landed in [#1926](https://github.com/yicheng47/runner/pull/1926). Runner uses the same host key to identify an installation in either role. Each direction keeps its own pairing credential. Upgrading either end preserves the host fingerprint, saved keys and route choices. Existing connections can learn the installation identity in the background. Only new pairing by name requires that proof before the host grants access. Recognizing an installation alone grants nothing.

The shared controls needed here are the incoming route cards, the MagicDNS row in **Pair a device** and the name entry and review screens in **Add computer**. Keep links, QR codes and account PIN pairing working. Defer [device discovery](https://github.com/yicheng47/runner/issues/1909), the [LAN](https://github.com/yicheng47/runner/issues/1912), [Relay](https://github.com/yicheng47/runner/issues/1913) and [invitation](https://github.com/yicheng47/runner/issues/1914) redesigns beyond those shared controls, a redesign of the outgoing route editor and mobile name entry. Support pasting a copied name with a port into the existing Tailscale editor. No new LAN pairing by IP, Relay authorization method or phone release is required.

## Signed-off design

Use `runner/desktop/specs/1867-magicdns-pairing.pen` in the private design repo at `b6b9c52`, page **Pairing · 4 journeys**. Mac Studio is the host and MacBook Pro is the client.

| Board | Implementation reference |
| --- | --- |
| 01 · Set up this computer (`yqVex`) | Follow the Tailscale column (`mtqpr`) through first setup (`M8Wqj`) and **Pair a device** (`H2fHey`). |
| 01B · Remote access (`gHEjK`) | Keep the three route cards (`TEtRp`). See `SzHtQ` for the first-use dialog (`LnzEj`) and **Listening** menu (`wWREy`, switch off at `G1lwFJ`). |
| 02 · Add a computer (`WCsaL`) | In either account state (`v1rEn`, `zS1t4`), follow **Enter a MagicDNS name** (`T0Ykum`) through fingerprint review (`yD7FB`). |
| 03 and 03B (`HRivi`, `y6BIre`) | Compatibility reference for an already paired computer, route priorities and **Test & Save**. |
| 04 · Manage access (`Xl7vj`) | Distinguish pausing a route, forgetting a host locally and revoking a device on the host. |

## Host setup

**Settings → Remote access** keeps one incoming switch per card. LAN and Tailscale control their listeners. Signed-out Relay shows **Sign in**. The signed-in switch uses the existing pause/resume behavior and retains the account and PIN controls. Status opens details. **Outgoing route order** belongs to the client. No fourth switch appears on the main page.

| Situation | What the host sees and what takes effect |
| --- | --- |
| First Tailscale enable on a new installation | Show **Turn on Tailscale?** with **Let my devices pair without a link** preselected only for a verified personal owner. Name that owner and explain that current and future devices they own can run commands and retain access until revoked, including after leaving Tailscale. **Cancel** changes nothing. **Turn on Tailscale** applies the displayed choice. Turning the switch off in the dialog enables only the listener. |
| Upgrade, restart or listener toggle | Preserve listener, route, PIN and pairing settings. Upgrading from #1924 or earlier leaves name pairing off even on a listening host. A missing first-use marker never qualifies for preselection. Restart, reconnect, port changes, listener toggles and identity recovery cannot create a grant. |
| Change later | Under **Tailscale → Listening**, turning the choice on shows the verified owner and the same lasting-access warning for confirmation. Turning it off stops new and pending name pairings. Keep the listener and existing pairings. Allow turning off a saved grant in disconnected, missing-client, port-conflict and error details too. |
| Unverified, tagged, missing owner, or forwarding-blocked tunnel | Explain why name pairing is unavailable—distinguishing local IP forwarding preventing macOS tunnel verification from owner-verification failure when established, and keeping generic errors elsewhere. Offer listener-only setup and explicit pairing with a fresh link. Completing setup this way uses up the first-use suggestion. Restoring verification cannot turn a declined or unavailable choice on. Temporary loss of verification or forwarding suspends or marks an existing grant unavailable without erasing it. A confirmed change of owner or account requires fresh consent. |

### Headless setup

Run `runner remote tailscale --allow-my-devices` in an interactive terminal outside agent sessions. Verify ownership as the user running `runnerd`. If Tailscale denies access to the current profile and Runner cannot otherwise verify the same scope, explain that pairing by name is unavailable and offer `runner remote pair`. Never ask for elevated privileges. Show the verified owner, whether the listener will start or is already on, and the lasting command access. Require affirmative confirmation. A decline, failed verification or changed owner leaves settings untouched. On acceptance start the listener if needed and enable the grant. Report the effective state and, when available, the copyable name with any custom port.

`runner remote tailscale --disallow-my-devices` works without a prompt or TTY, including when the listener is off or Tailscale is unavailable. It only stops new and pending name pairings. Keep `runner remote status`, `runner remote devices` and `runner remote revoke <fingerprint>` useful without a desktop.

### Pair a device

Keep one QR code and one copyable link for the active five-minute window. Both work independently of the name-pairing setting and retain current expiry, replacement, single-use and route behavior. Keep the action disabled if no incoming route is usable. A phone that can reach the host over Tailscale can scan the invitation away from the LAN.

Show **MagicDNS name → Copy name** when the listener is ready, the grant matches a verified personal owner and the name is available. Copy the name with a non-default port. **Listening** still exposes the address for route management. The name conveys no secret. Opening, closing or replacing an invitation has no effect on the grant. Copying the name or pairing by name neither consumes nor extends an open invitation. No pairing window is needed for a client that knows the name.

## Client flow

**Add computer** offers **Use a pairing link** and **Enter a MagicDNS name** whether signed in or out. Preserve direct link preview and the existing signed-in account actions. Listing a computer through a Runner account grants no access. Pair through that account with a link or Relay PIN, or enter the MagicDNS name separately.

1. Choose **Add computer → Enter a MagicDNS name**. Focus **MagicDNS name**. Accept a machine name or full [MagicDNS name](https://tailscale.com/docs/features/magicdns), optionally followed by the host’s direct port. A copied value from **Pair a device** or **Listening** should work unchanged. Use port `41920` when omitted. Do not require the client’s incoming listener to be on.
2. Enable **Continue** for a valid name. Enter submits. On submit, qualify a short name with the active tailnet’s MagicDNS suffix before looking it up. Check only that destination. Keep the input in place, show progress and prevent duplicate submissions. No background peer enumeration or connections while typing. Only a verified Tailscale destination qualifies. Never retry via LAN or Relay.
3. For a new computer, show the host’s name, destination, Tailscale route, fingerprint and the one-way access being granted across enabled routes. **Back** from review keeps the name for editing. **Back** from entry returns to the method list. Cancel work immediately on Back, Escape or close, even during the initial lookup. Ignore stale replies after editing, changing method or closing. A preview creates no saved pairing on either side.
4. **Connect & pair** shows progress and rechecks the reviewed host key, destination, permission, personal owner and device eligibility. Prove the client installation and bind the new pairing key to it. Stop on any mismatch. Pin the full host key and save only the verified full MagicDNS name and port. Do not enable LAN, enroll in Relay or grant reverse access. Return to the invoking surface and show one computer.
5. If preview verifies a host key already saved here, open that computer’s settings. Prefill a new Tailscale address for **Test & Save**. An exact saved endpoint can be a shortcut to settings only. If the host declines preview, Runner may have no way to identify it. Offer **Already paired?** with directions to the known computer’s **Tailscale → Add → Test & Save**. Keep all saved keys and preferences intact.

Preserve targeted re-pairing and Relay PIN entry. **Use a pairing link** from a recovery screen opens the same input. **Back** returns to the originating screen. Keep the link out of the name field and never resolve or log it as a hostname.

### Compatibility with paired computers

Preserve the existing computer details flow. Keep **Add** beside each missing direct route, the Relay toggle and **Paste pairing link**. The user can add LAN after pairing through MagicDNS, or add Tailscale after pairing through Relay or a link. Neither action needs a new pairing window or permission to pair by name. Keep #1924’s one-to-one matches between incoming and outgoing access. Show unverified or ambiguous entries separately, even when the names match.

- **Local network** accepts an IP or hostname and a port. **Tailscale** accepts the same short or full name and optional port as Add computer. Split a pasted `name:port` into the existing fields. A name alone leaves the port field unchanged. Preserve Tailscale IPs, including IPv6, and custom ports. **Test & Save** must authenticate the destination against the saved host identity before changing the address. A failure preserves the last working configuration.
- **Paste pairing link** imports addresses only for the same full fingerprint. Keep the pairing, route settings and Relay configuration intact. The link cannot restore revoked access through this action.
- **Runner relay** keeps its account, enrollment and host-link requirements. Reuse an existing pairing only for the same verified computer. Follow the usual priority and fallback rules for configured, enabled routes.

Turning off the last outgoing route keeps Mac Studio paired. Show **Turned off** in Remote access and omit the computer from All Hosts until a route is enabled again. **Forget Mac Studio** removes the client’s outgoing pairing. Neither action changes any access in the other direction.

### First pairing and revocation

MagicDNS locates the computer. Only the host can authorize a new pairing. Require the actual Tailscale connection and compare the [verified identities](https://tailscale.com/docs/reference/targets-and-selectors) of both endpoints against the personal owner who enabled pairing. A name, IP, display email, client claim or shared tailnet alone grants nothing. [Tagged devices](https://tailscale.com/docs/features/tags) lack the personal owner this policy requires. They continue to use explicit pairing. The host must keep its account details private from unverified peers.

| Event | Expected behavior |
| --- | --- |
| New MagicDNS pairing | Require host permission and verified same-owner eligibility on the actual connection. Reject revoked devices. If verification fails, offer explicit pairing. Never fall back to a different route for enrollment. |
| Connection or reconnect after pairing | Authenticate the paired device and pinned host on every route using the existing Runner checks. A new address cannot confer trust or replace a mismatched identity. |
| Owner changes or a device leaves the tailnet | Require a fresh choice after a host account change. An existing Runner key can still use configured LAN or Relay routes. Revoke the device in Runner before transferring it or when it is lost. |
| Turn off **Let my devices pair without a link** | Stop new and pending pairings by this method. Keep existing pairings, listener settings and other pairing methods intact. |
| Revoke incoming access | Disconnect and revoke the selected key on every route. For future name pairings, block a match on either the verified Runner installation or any verified Tailscale node associated with the key. This survives restart, Forget, key replacement and permission toggles. Leave the permission, other keys and reverse access alone. |

A fresh link, QR code or authorized Relay PIN can pair a new key explicitly. It never revives the revoked key or erases the block on automatic pairing. A Runner identity reset alone cannot bypass a known node block. Changing Tailscale nodes alone cannot bypass a known installation block. If both identities change, Runner cannot recognize the same hardware.

For older pairings, [record only verified identities](../impls/1867-magicdns-pairing.md#2-persist-consent-and-revocation). Report the protection actually saved in both the host UI and CLI. If just one identity is known, block it and explain the limit. When neither is known, revoke the key and warn the owner. For example, “Access revoked for this key. Runner couldn’t identify the installation or Tailscale device. If it still belongs to your account, it can pair again by name when allowed. [Remove the device from Tailscale](https://tailscale.com/docs/features/access-control/device-management/how-to/remove) to prevent this.” Never switch off pairing for unrelated devices because a legacy key lacks an identity.

If saving a revocation fails, restrict the selected key immediately, keep the entry available for retry and warn that a daemon restart can lose unsaved restrictions. Show success only after the revocation is saved. If the result is unknown after a timeout, refresh the device list before retrying.

### Recovery

| Condition | Next action |
| --- | --- |
| Empty or malformed name or port | Keep Continue disabled. Explain the accepted format after invalid input. |
| Name does not resolve | Retain the name, suggest the full MagicDNS name and allow a retry. |
| No response | Show the attempted port and suggest checking the host listener. Retry keeps the address. |
| Host declines preview, requires a link or runs an older Runner | Offer **Use a pairing link** and the existing-computer directions above. Suggest checking **Tailscale → Listening** on a compatible host. |
| Owner is different, tagged, unverifiable, or local tunnel blocked by forwarding | Distinguish established local IP forwarding preventing macOS tunnel verification from owner-verification failure without asking users to disable forwarding; preserve generic errors elsewhere and never infer a remote cause from connection refusal (`No response`). Offer explicit pairing with an enabled listener and a fresh link without disclosing private account details. |
| Host key changed or access revoked | Preserve the saved computer on mismatch. Show **Access revoked** for a known local revocation or a verified host’s explicit denial. Require explicit re-pairing. Never silently retry owner admission. |
| Confirmation interrupted | If the installation proof was never sent, retry from preview. If the host may have saved the pairing, show the new client key’s fingerprint and the recovery steps below. |

On the host, refresh **Computers and phones** after the attempt finishes. Compare the full **incoming** fingerprint. A two-way row can show the other computer’s fingerprint instead. If the incoming key is unclear or the host is headless, run `runner remote devices` on the host. Ignore display names. Retry by name only when a successful refresh confirms the key is absent. If the list is unavailable, check again before retrying.

If the key is present, revoke only that incoming key. On the host, use `runner remote revoke "<fingerprint>"` with the exact fingerprint from the list. After a successful revoke, pair explicitly with a fresh link, QR code or permitted Relay PIN. Revocation blocks further name pairing for that device. Leave reverse access intact.

## Implementation phases

1. First check that a headless host running as an ordinary user can verify its active Tailscale owner and control authority. Verify both ends of an actual Tailscale connection on each supported platform. Enable pairing by name only where the host can verify the owner, the Tailscale node and the #1924 installation proof. Keep explicit pairing and existing connections available elsewhere.
2. Implement [consent, node tracking, preview, confirmation and cancellation](../impls/1867-magicdns-pairing.md) using the existing proof, trust writer and revocation checks. Verify upgrades in either order and revocation across versions before exposing the switch.
3. Connect host settings, headless commands and the client flow. Update [Remote access](../guide/guides/remote-access.md), [Pair a computer or phone](../guide/remote-control/pairing.md), [Troubleshooting](../guide/guides/troubleshooting.md) and their Simplified Chinese counterparts. Regenerate the CLI reference with `make guide-cli` and update the affected [remote regression cases](../tests/regression/remote.md).

## Verification

Run the [automated checks](../impls/1867-magicdns-pairing.md#5-verification) and the following checks on the implementation candidate. Two private homes on one computer share one OS Tailscale node. They can test UI and compatibility but cannot prove a remote device’s identity.

### 1. Same-machine development fixture

Use the [same-Mac](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) or [same-PC](../tests/full-smoke-test.md#same-pc-two-host-relay-fixture-windows) fixture for required crew QA. Use isolated Runner data and leave the machine’s Tailscale settings and account untouched.

| Behavior | Check and reason |
| --- | --- |
| Host settings | **REMOTE-ROUTE-02**. Verify cards, sign-in, pause/resume and switch placement in light/dark themes, narrow/wide windows and English/Simplified Chinese. Use fresh, upgraded and previously disabled profiles to check defaults, Cancel, listener-only setup, later changes and restart. With an available personal owner check disclosure, copy with a custom port, invitation expiry and interactive CLI enable/decline/disable. |
| Client and invitations | Check both sign-in states, invalid input, Back, Escape, recovery and self-connection refusal. Run **REMOTE-PAIR-10** and the PIN path of **REMOTE-PAIR-01** to verify QR/link with the setting off, unchanged expiry and no direct PIN. |
| Compatibility | Run the applicable portions of **REMOTE-ROUTE-01**, **REMOTE-PAIR-06** and **REMOTE-PAIR-07**. Reconnect a pre-existing pairing after upgrade without a new prompt or fingerprint change. Test pasted names with ports, priority, failed edits, Forget, two same-name keys, targeted disconnection and the legacy revocation warning. Exercise the host CLI recovery steps with a two-way row and verify reverse access survives. |

**Direct upgrade from v0.23.1.** Users can skip #1924. Follow [the identity upgrade check](1924-persistent-device-identity.md#live-checks) on macOS and Windows with isolated release credential stores. Start each order from a fresh working pair on signed `v0.23.1`. Upgrade the host first in one run and the client first in the other, directly to the candidate. Open a terminal at mixed versions and after both restart. Verify unchanged fingerprints, pairing dates, routes, listener choice and PIN lock, no new approval or pairing notification (**REMOTE-PAIR-02**), and no grant or first-use preselection. Keep production credentials untouched. Record unavailable release fixtures separately from development results.

### 2. Distinct Tailscale devices

Require two separately authorized same-owner nodes with isolated development data before shipping name pairing. Verify actual OS peer and tunnel evidence on each supported platform, including a headless host. Record unavailable platforms explicitly.

- Pair while signed out, then signed in, using a short name, a full name and a custom port. Test timeout, cancellation and opt-out during review. Confirm one saved computer and an open terminal without a link, PIN or open invitation. On a headless host, record whether the normal service user can verify ownership with existing permissions. Verify setup, status, repeat pairing without another host command, device listing and revoke. A successful fallback to a link does not establish that pairing by name worked.
- Complete **REMOTE-ROUTE-01**. Add LAN after name pairing and Tailscale to an existing pairing with permission off. Verify **Test & Save**, unchanged state on mismatch, fallback and continued access by key.
- Complete **REMOTE-PAIR-06/07**. Revoke during a live session, check every configured route, restart, Forget and retry with a new key. Verify the same-node block, explicit recovery, and unaffected unrelated access.

### 3. Controlled identity changes

Use required injected-provider tests for different owners, tagged peers, unavailable verification, mid-review account changes, loss of Tailscale, a known installation on a different node and a reset installation on a known node. Repeat live only on dedicated authorized fixtures. Never sign out of or reconfigure someone’s real tailnet for a test.

Record platform, candidate, cases, outcomes, gaps and redacted evidence in `docs/tests/runs/1867-magicdns-pairing-<platform>.md` when testing the implementation. Mark missing required checks blocked and keep `needs-live-test` until they pass or Jason explicitly waives them.
