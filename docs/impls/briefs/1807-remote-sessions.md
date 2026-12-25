# Start and manage remote sessions with --node

Implement [#1807](https://github.com/yicheng47/runner/issues/1807) against [the spec](../../features/1807-remote-sessions.md). Use `feat/1807-remote-sessions` in `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1807-remote-sessions` on Mac Studio with its own Cargo target. The coder prepares the branch once. Reviewer and QA wait for the coder's confirmation before working.

An operator should be able to find or start a direct chat on a paired host, use its ID with the existing mission link command, manage chat and member lifecycles and open or close host terminals. Keep report routing an explicit operator choice. Exclude archived discovery, unarchive and #1808 terminal I/O.

- Coder implements the CLI, companion protocol and host behavior, English and Chinese guides, generated references, help and managed skill. Reuse the host's atomic tab placement without changing existing desktop callers. Run the spec's automated checks, including real paired-daemon coverage and the required 20-run stress checks for tests waiting on real background work. Coordinate heavy suites on this Mac.
- Reviewer checks the entire candidate against the spec. Pay particular attention to local passthrough, caller isolation, host-only paths, explicit targeting, capability checks, single prompt delivery, split and drawer ownership, and uncertain writes without replay. Hand a clean candidate SHA to QA.
- QA acquires the shared QA lock and runs all four live scenarios in the isolated same-Mac two-host development fixture. Exercise only test-owned sessions and missions. Record candidate identity, evidence, failures and retries in `docs/tests/runs/1807-remote-sessions-mac.md`. Send failures back for correction, review and retest.

Jason authorized neon trio to commit, push and open a non-draft PR against `main` after clean review and passing QA. Keep the spec and brief with the feature and follow the branch history rules in AGENTS.md. Use `Fixes #1807`, choose the risk label from the diff, drive CI green and stop before merge. Jason will link this mission to his frontman himself. Leave that link alone.
