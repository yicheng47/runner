# #1924 — Preserve existing pairings while recognizing a Runner installation

Implement [#1924](https://github.com/yicheng47/runner/issues/1924) in [draft PR #1926](https://github.com/yicheng47/runner/pull/1926) on `feat/1924-persistent-device-identity` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1924-persistent-device-identity`. Base is `origin/main` at `0eb95c7cf3c8a30878f58429960a69c98eb233d7`. The approved [feature spec](../../features/1924-persistent-device-identity.md) and [implementation plan](../1924-persistent-device-identity.md) are in `f8cf0f9e07ff316e811d5aa8f4d5fd02e52afbe1`. Read both and `AGENTS.md` first. The spec governs user behavior.

## Release gate

**No healthy pairing may require re-pairing after upgrading either computer.** Verify both upgrade orders and mixed versions. A saved credential must keep working without an invitation, PIN, new approval, sign-in, listener or pairing notification. Optional identity learning cannot delay terminal readiness or break reconnect. Preserve the original pins, pairing dates, routes, disabled states and PIN lock. Treat any regression as a blocker. Never work around it by deleting a pairing or resetting the fixture.

## Implementation and review

- The coder follows the plan in order. Start with upgrade fixtures, `remote/store.rs::restore`, `remote::run` and the trust writer. Check continuity before migration writes, preserve conflicting records for recovery and finish interrupted reset cleanup before old routes open. Persist exact revoked keys independently of installation bindings. Keep failed revokes restricted and retryable.
- Reuse the existing host identity in both directions. Each pairing retains its own credential. A fresh pairing preserves earlier grants. Revoke only the selected key and block future automatic pairing by its verified installation. Preserve sibling keys and reverse access. Match **Both ways** only by a unique verified association. Keep CLI list JSON compatible.
- The reviewer independently checks the proposed Companion exchange, its interoperability fixtures and legacy compatibility before the capability is advertised. Review the complete candidate for upgrade and reset ordering, failed writes, background proof, revocation, stale UI matches and privacy. Resolve findings with the coder and pass the clean commit and selected checks to QA.
- Keep #1744’s duplicate-key UI and #1867’s automatic MagicDNS pairing, Tailscale owner checks and setup changes out of this mission. Use existing desktop states. Update the English and Chinese guides, architecture and protocol pages named in the spec.

## Verification and handoff

- The coder runs the plan’s focused and integrated checks, including the four crate suites, workspace Clippy, formatting, translation checks and 20 nextest iterations for each applicable background test. Verify missing or conflicting identity, interrupted migration and reset, blocked or unavailable optional proof, unreadable records, failed revoke and restart. Exercise the platform credential adapters only under dedicated test namespaces.
- QA uses the reviewed candidate, QA lock and isolated development fixtures in the spec. Start from the prior release (currently `v0.23.1`) using disposable profiles. On macOS and Windows, pair once per baseline, upgrade client first and then host, repeat host first with a fresh baseline, open a terminal at every stage and restart both. Compare the original credentials and settings without disclosing secrets. Keep installed Runner, personal credentials and existing pairings untouched.
- Run the spec’s remaining live checks for client-only identity, reverse access and unique matching, route changes, Forget and re-pair, individual desktop and CLI revocation, persistence and deliberate reset. Record exact builds, order, per-case verdicts, redacted evidence and gaps in `docs/tests/runs/1924-persistent-device-identity-<platform>.md`. If a platform or prerequisite is unavailable, finish independent checks, record it as blocked and report the gap to the operator. CI or a debug file store cannot stand in for live upgrade or release credential-store checks.

## Authorization

Jason approved neon trio (coder, reviewer and QA) for #1924, including commits and pushes on this branch. Use the existing #1926 PR with `Fixes #1924`, update its description and labels for the implementation, and keep it in draft with `needs-live-test` until the required checks pass. Mark it ready after clean review and QA, drive CI green and leave it open for Jason. No merge or release.
