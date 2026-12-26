# #1853 · Phase 3 — Remote dispatch and typed outcomes

Astra trio works in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1853-remote-dispatch` on `refactor/1853-remote-dispatch` from `origin/main` at `f09d2c1b`. Implement [#1853](https://github.com/yicheng47/runner/issues/1853) using phase 3 and the verification table in the [reviewed design](../../features/1850-architecture-consolidation.md). Phase 1A landed in #1858. Inspect the new route-level Dispatch result and the conversions in remote/client/mod.rs before changing code.

## Outcome

A remote operator needs to distinguish a command that could never have reached the host, a definite host result, a potentially partial action and a lost or unconfirmed result. Keep a single ordered route owner. Make the behavior-preserving extraction and outcome corrections separately reviewable in the history.

- Consolidate the repeated offline command decisions for local follow/detach, bounded waiting and immediate refusal. Keep deadline and reply bookkeeping separate from route choice and connection transitions. Preserve per-route feature gates, wake generations, active write handoff, queue limits, cancellation, ordering and terminal priorities. Preserve #1858's dispatch boundary and regression tests.
- Carry structured dispatch evidence, companion error code, worktree and version details through the daemon and CLI, including the api.rs and daemon error conversion round trip. Use checked local RPC semantics for mutations. Handle submission and reply loss on the two connections independently. Never automatically repeat a mutation. Do not expose arbitrary remote text.
- In session and mission commands classify before formatting. Preserve inspection hints, successful JSON, exit codes and old peer handling. Keep confirmation read failure distinct from write failure. Combined archive can partially succeed even when the host returns Failed. Retain known IDs and guidance to inspect chats and missions. No new verbs or remote product changes. Update affected English and Chinese guides consistently.

## Validation

- Cover admission, wake, shutdown and reconnect, pressure, route replacement, late or malformed replies, loss on both sides of dispatch, concurrent reads and changed feature sets. Test the full error round trip, differing display copy, old peers, remote session and mission start, add-role, link, archive and acknowledgement with failed verification. Require one outcome per caller, ordered surviving requests and no replay.
- Run relevant core, daemon and CLI tests, formatting, Clippy and guide checks. Reviewer checks both failure boundaries, safe diagnostics, compatibility, route liveness and terminal ordering. Preserve any core-review label.
- QA uses the same-Mac two-host relay fixture with owned bounded data. Exercise affected CLI actions, inspect actual host state on loss, and verify affected control, background output, paste and reconnect paths from REMOTE-TERM-09/12/14. Select relevant REMOTE-TERM-13 cases if sleep/wake draining changes. Record hardware and platform gaps. Distinguish deterministic injected cases from live observations.

## Delivery

Jason authorized astra-trio to implement, commit, push this branch and open a ready PR against `main`. Include `Fixes #1853` and `Refs #1850`. Fold the local handoff into implementation history before pushing. Follow AGENTS.md, including the separate worktree target, test selection, 20-run nextest rule for tests with real background work and flaky fixes, and risk, review and live-test labels.

Coder owns the change, automated checks, PR and CI. Reviewer independently reviews the full candidate, names affected live checks, and verifies and signs off the published head. QA alone runs the development app under `script/qa-lock` on the reviewed candidate. Record selected results and evidence in `docs/tests/runs/1853-remote-dispatch-mac.md`. Resolve failures through correction, review and retest. Explicitly identify any blocked coverage.

Drive CI green on both required platforms. Report the PR URL, reviewed commit, regression evidence, actual QA and CI results and any gaps to the linked chat through Runner. Leave the merge to the operator. Stay on this phase and do not launch additional missions.
