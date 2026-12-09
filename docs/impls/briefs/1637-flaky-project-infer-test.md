# Mission brief: #1637 — Flaky macOS CI test for project inference with a stalled root

## 1. Starting point

- **Issue:** [#1637](https://github.com/yicheng47/runner/issues/1637) (`bug`, `P2`).
- **Branch & worktree:** `fix/1637-flaky-project-infer-test` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1637-flaky-project-infer-test`, based on `origin/main` at `90a5d422`. Stay inside this worktree with its own `target/`.
- **Parallel work:** the #1626 mission is running in `.worktrees/fix-1626-terminal-ui-stalls-and-reconnect`, and other worktrees are live. Run heavy or workspace-wide test suites one at a time on this machine, and never touch another worktree.

## 2. Problem

`daemon::server::tests::inferred_launch_snapshots_projects_and_ignores_unrelated_stalled_root_1511` fails intermittently in the macOS CI shard `Rust / macOS (2/2)`. When it fails, both nextest tries fail at about 0.3 s, so the retry does not help and the required `Rust / macOS` check goes red until the job is re-run:

```
assertion `left == right` failed: symlinked healthy project must still match during ProjectScope::Infer
  left: None
```

Failures so far: `main` at `6dffb6a1` (run 47994822087), and PR #1625 runs 47986556544 and 48209140186, whose code does not touch project inference.

**Working hypothesis (verify, don't assume):** `find_project_in_snapshot` gives every project probe one shared deadline of `2 × path_lookup.timeout()`, which is 240 ms in this test. The stalled root, registered first, uses up its full 120 ms by design, so the healthy symlinked project's `canonicalize` probe gets only what is left. If it misses, the lexical `starts_with` fallback cannot match: the cwd is under the real path, the project is registered under the symlink, and on macOS the tempdir sits behind `/var` → `/private/var`. A timing miss therefore becomes `None` rather than a slow success.

## 3. Read first

- The test in `crates/runner-daemon/src/daemon/server_tests.rs`.
- `crates/runner-daemon/src/ops/project.rs`: `resolve_scope`, `resolve_scope_from_projects`, `find_project_in_snapshot`.
- `crates/runner-daemon/src/files/path_lookup.rs`: `run_with_deadline`, `timeout`, `set_timeout`, and how stuck entries and hooks behave.
- The #1511 history for why the shared deadline exists: `git log -S find_project_in_snapshot` and PR #1587.

## 4. Deliverables

1. **Reproduce first.** Show the failure locally, for example with `cargo nextest run -p runner-daemon --stress-count 50 -E 'test(inferred_launch_snapshots_projects_and_ignores_unrelated_stalled_root_1511)'` while the machine is under CPU load. Record the failure rate before the fix. If it cannot be reproduced, say so and explain how the fix was verified instead.
2. **Find the root cause and decide where the fix belongs.** If only the test's time budget is too tight, fix the test. If the shared deadline can make a real launch lose its healthy project on a slow machine, that is a production bug: fix `find_project_in_snapshot`, for example so a stalled probe cannot use up the time the other projects need. Keep #1511's guarantee that a stalled root never blocks a launch or holds a SQLite connection. State the decision and why in the PR.
3. **Keep the test meaningful.** Do not weaken or drop its assertions: the healthy symlinked project must still match, and the SQLite connection must stay released while probing. Wait on the expected state rather than relying on a tight fixed budget, and add no fixed sleeps (AGENTS.md, Engineering Conventions). If other tests depend on the same tight budget, check them too.

Non-goals: no change to inference semantics beyond the deadline handling, no unrelated refactors, no UI work.

## 5. Validation and handoffs

- **`@coder`:** after the fix, stress the test at least 50 times under CPU load with `cargo nextest run -p runner-daemon --stress-count 50 -E '<filter>'` and state the count and result. Also run the `ops::project` and `files::path_lookup` tests, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo fmt --all --check` and `git diff --check`. Do not launch the desktop app. Hand the working-tree diff to `@reviewer` before committing.
- **`@reviewer`:** check that the diagnosis is supported by evidence, the assertions are not weakened, there are no fixed sleeps or new races, and #1511's no-blocking and no-SQLite-hold guarantees still hold. Decide from the diff whether live checks are needed under Test Scope. A test-only fix needs none. If production inference changes, name any checks, and the operator adds `qa`. After the PR opens, comment with the reviewed head SHA and add `reviewed`.

## 6. Authorization

Jason approved the **neon duo** (`coder`, `reviewer`; 2 agents) for #1637 on 2026-12-09. The crew may commit and push `fix/1637-flaky-project-infer-test`, folding this brief into the fix commit. It may open a non-draft PR against `main` with `Fixes #1637`, a risk label, and `no-behavior-change` if the fix is test-only. It drives CI green on all platforms and does not merge.
