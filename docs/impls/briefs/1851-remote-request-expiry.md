# #1851 · Phase 1A — Stop expired remote writes before dispatch

Astra trio works in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1850-architecture-consolidation` on `refactor/1850-architecture-consolidation`, based on `origin/main` at `6eaa952a`. Use this worktree's own target. This first implementation PR carries the [reviewed #1850 spec](../../features/1850-architecture-consolidation.md) and its index entry. Keep revision 2 intact. Implement only [#1851](https://github.com/yicheng47/runner/issues/1851) part 1A. The watch fix has its own PR.

## Outcome

An ordinary remote mutation such as tab rename that expires wholly unsent must never run later. Start with the current code and a controlled regression test. Demonstrate the effect on the receiving side, then correct the proven defect. If a proposed failure is impossible, show the preventing invariant and a discriminating test.

Carry one absolute deadline from before waiting for channel capacity through offline and wake queues, session admission and first dispatch. Check expiry and closed receivers at admission and before dispatch even if the expiry timer has not fired. Guard the request while credit or in-flight limits prevent the first data record. Respect the existing record framing once emission begins. Preserve order and byte accounting. Distinguish provably unsent from possible dispatch at the route result boundary. Never automatically replay. Keep the broader route extraction, protocol propagation and CLI work in #1853.

## Validation

- Exercise blocked reservation, wake backlog, exhausted credit or in-flight capacity, and earlier paced frames. Answer pings and keep each send under the 10-second writer limit. Observe zero late host effects for unsent expiry, one completion per caller and surviving neighbors in order. Also expire during a multi-record send and lose a reply after the host acts. Verify no replay after reconnect and preserve upload, priority and control behavior.
- Run relevant route, transport and daemon tests, formatting and scoped lint. Reviewer checks timer races, wake paths, handoff, teardown and multi-record ordering.
- QA uses the same-Mac two-host fixture for an owned remote mutation with reply loss and direct host inspection. Check reconnect and discarded input from REMOTE-TERM-05 where affected. Keep any disruption confined to the fixture. Use deterministic tests to prove the unsent boundary. Record outcomes in `docs/tests/runs/1851-remote-request-expiry-mac.md`. Distinguish simulated loss from observed live loss and report blocked coverage precisely.

## Delivery

Jason approved this crew to implement, commit, push its own branch and open a ready PR against `main`. Fold the handoff into implementation history before pushing. Use `Refs #1851` and `Refs #1850` because each PR delivers one independent part. The operator will track completion of both. Follow AGENTS.md, including risk and review labels. Stop before merging.

Coder owns the change, automated checks, PR and CI. Reviewer independently checks the full candidate, names live checks and signs off the published head. QA alone runs the development app under `script/qa-lock` on the reviewed candidate. Record scoped results and evidence. Send failures through correction, review and retest. Keep blocked cases explicit. Follow the 20-run rule for tests involving real background work or flake fixes. Coordinate heavy local checks with the other phase 1 crew.

Drive both platform checks green. Report the PR URL, reviewed commit, regression evidence, actual QA results, CI status and any concrete gaps through Runner. Do not start other missions or work on another phase.
