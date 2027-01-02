# #1950 — Consistent remote CLI status

Work in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1950-remote-cli-status` on `fix/1950-remote-cli-status`, prepared from `origin/main` at `1be9ae61eb466ec751c3af27c3dda6130c818115`. The PR fixes [#1950](https://github.com/yicheng47/runner/issues/1950) and references [#1949](https://github.com/yicheng47/runner/issues/1949). Carry the approved [Revision 2](../../features/1949-architecture-boundaries.md) and active index row in this PR. Implement section 1 only. The feed has its own branch.

## Outcome

The same host can report a future member status such as `paused` that the session CLI calls unknown but the mission CLI counts as idle and live. Characterize both today, share the CLI-local overview decoding and separate the intentional status correction from the mechanical extraction in reviewable commits.

- In `crates/runner-cli/src/command/remote_session.rs` and `remote_mission.rs`, share only the `remote_request(Overview)` decoding. Keep `client.remote_overview` callers on the existing RPC. Preserve peer versus local daemon gates, catalog/project handling, diagnostics, ordering and write retry behavior.
- Use one raw member-status interpretation with the spec's distinct output vocabularies. Unknown contributes to the total only. Preserve missing-session and mission-state fallbacks, known statuses, local output, wire defaults and non-CLI behavior. Audit consumers of counts.
- In `crates/runner-cli/src/output.rs` inspect explicit unknown rows for list and show. A running mission whose sole member is unknown still displays running and 0/1 live. A fully known nonempty all-stopped or all-error roster still displays stopped. An empty roster keeps its status.
- Update the paired-node sections of `guides/remote-access.md` and `guides/drive-runner-from-agents.md` under both guide locales. Regenerate the reference only if CLI help changes.

## Verification

List changed behaviors and selected checks with reasons first. Use the same fake overview in session and mission JSON and human tests for known, future, mixed, absent and empty cases. Include `--live`, both live flags, totals, show without optional counts, malformed overview, independent capability failures and request counts. Preserve existing tests for empty, stopped and error rosters. Run targeted tests, `cargo test -p runner-cli`, relevant formatting and lint checks, and `python3 script/check-guide-translations.py`. Apply the repo's stress rule to any qualifying test.

QA uses the read portions of CLI-NODE-01 and CLI-NODE-02 on the same owned host mission member. Compare session list/show, live filtering and mission list/show in JSON and human output while running and after stopping the owned member to verify known-state parity and totals. Use fixtures for unknown future statuses. Create the QA record under `docs/tests/runs/` as `1950-remote-cli-status-mac.md`. Keep the matrix to affected reads.

## Delivery

Jason approved a local Neon trio on this existing branch. Coder may commit, push this branch and open a non-draft PR to `main` after clean independent review and targeted live QA. Drive required CI green and stop before merge. Follow AGENTS.md and the crew's handoffs. Reviewer and QA wait for their respective handoffs. Fold the preparation commit into the implementation history. Keep the reviewed code and QA evidence traceable to the final PR head. Report the PR, checks and any blockers via Runner.

The two #1949 trios share a Mac. Use only this worktree's Cargo target. Serialize heavy test suites across both by prefixing those commands with `/usr/bin/lockf -k /tmp/runner-1949-tests.lock`. Release it between commands. QA alone takes `script/qa-lock` before app setup and holds it through cleanup. Use only run-owned data in the development environment. Follow the [same-Mac two-host procedure](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) for remote checks. Record which checks ran, evidence and any gaps. No full smoke, other issue implementation, merge or release.
