# #1867 — Pair a computer by MagicDNS name

Implement [#1867](https://github.com/yicheng47/runner/issues/1867) in [draft PR #1934](https://github.com/yicheng47/runner/pull/1934) on `feat/1867-magicdns-pairing` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1867-magicdns-pairing`. The base is `origin/main` at `4c335bb8459a5995334490f90a42fd6221c4c1b8`. Read [AGENTS.md](../../../AGENTS.md), the [feature spec](../../features/1867-magicdns-pairing.md) and [implementation plan](../1867-magicdns-pairing.md) first. The spec governs behavior. Follow its signed-off boards in `runner/desktop/specs/1867-magicdns-pairing.pen` at `b6b9c52` in the private design repo. Preserve local design edits.

## First milestone

Prove the [provider contract](../1867-magicdns-pairing.md#1-establish-the-identity-boundary) before building the consent flow. The coder checks current-profile access as an ordinary headless service user and records the outcome with the platform and Tailscale version. Check actual support for verifying the owner and tunnel at both socket endpoints. Do not infer support from local status or two private homes on one node. Use only authorized fixtures. Keep private identifiers out of evidence.

If the profile read is denied, require an equivalent verified scope or offer explicit pairing. Never elevate privileges, change personal Tailscale settings or relax ownership checks. Report platform gaps early. Keep unsupported configurations unavailable for name pairing and continue independent work. If the core headless use case proves infeasible, raise the decision through Runner before changing the scope.

## Delivery and review

- The coder implements consent, pairing by name and revocation using the merged #1924 identity and serialized trust writer. Preserve working credentials in both upgrade orders. Never preselect or enable a grant on upgrade. Only the confirmed pairing can create trust. Save only the Tailscale endpoint. Keep links, QR, PIN and all configured reconnect routes working.
- Implement the desktop and headless flows, translations, guides, CLI reference and applicable regression cases named in the spec. Include CLI recovery for an interrupted confirmation when a two-way row hides the incoming fingerprint. Keep #1744’s UI redesign and #1909’s discovery out of scope.
- The reviewer checks the provider milestone, protocol interoperability and proof ordering before enablement, then reviews the full candidate for consent loss, partial writes, racing revokes, downgrade reconciliation, exact-key recovery and upgrade compatibility. Send the clean candidate and selected live checks to QA.

## Verification

- The coder runs the [automated matrix](../1867-magicdns-pairing.md#5-verification), including both upgrade orders from v0.23.1 and #1924 independently, rollback, unavailable profile access, cancellation and targeted revocation. Record scoped tests, required stress runs, Clippy, formatting and guide validation.
- QA follows the [live matrix](../../features/1867-magicdns-pairing.md#verification) on the reviewed candidate. Use isolated development fixtures for UI, link and PIN compatibility and exact-key recovery. Check direct upgrades from signed v0.23.1 only in isolated release credential stores. Verify continued terminal access at mixed versions and after restart. Never touch installed Runner, personal pairings or production credentials.
- Real owner and tunnel checks require two separately authorized same-owner nodes, including a headless host. Mark missing prerequisites blocked, finish independent checks and distinguish live results from injected evidence. Record builds, platforms, upgrade order, results, gaps and redacted evidence in `docs/tests/runs/1867-magicdns-pairing-<platform>.md`.

## Authorization

Jason approved neon trio (coder, reviewer and QA) to implement #1867, commit and push on this branch and update the existing #1934 PR against `main`. Use `Fixes #1867` for the implementation, update its description and labels, and keep the PR in draft with `needs-live-test` while required checks are outstanding.
