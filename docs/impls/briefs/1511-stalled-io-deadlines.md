# #1511 + #1507 — Deadlines for stalled disk and git calls

## Starting point

- **Issues:** [#1511](https://github.com/yicheng47/runner/issues/1511) (local request slots) and [#1507](https://github.com/yicheng47/runner/issues/1507) (remote overview and actions). Both bodies carry the scope decided on 2026-12-03.
- **Branch:** `fix/1511-stalled-io-deadlines`
- **Worktree:** `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1511-stalled-io-deadlines`
- **Base:** `origin/main` at `162c5fd5`. Do not touch the sibling worktrees `feat-1330-customizable-sidebar` and `fix-1154-windows-nerd-font-fallback`.

## Problem and outcome

When a volume stalls (an external SSD for 1.5 hours on 2026-11-27), its file and `git` calls block forever. A blocking thread holds its connection slot until it returns. So 8 such requests wedge the app's only connection (#1511), and one stuck checkout lookup or watch setup wedges a remote channel's overview scan and the actions queued behind it (#1507). [Concurrency → Rules for new code](../../arch/concurrency.md#rules-for-new-code) holds the rules this mission applies.

Outcome: with one project's path stalled, requests touching it fail within their deadline with an error naming the path; everything else keeps working, locally and remotely; the project recovers without a restart.

Existing signals: `too many pending requests on connection`, `slow ConnectionWindows::dispatch` warnings in `runnerd.log`, remote `remote_overview` and `remote_request` timeouts at 30 s on the client, and `Too many actions are pending.`

## Read first

- `docs/arch/concurrency.md` and both issue bodies.
- `daemon/server.rs`: `connection_with_limits`, `spawn_connection_request`, `ConnectionRequestLimits`. `runner-core` `protocol/socket.rs`: `request_timeout`, `companion_request_timeout`.
- `files/git.rs` (`Git::command`, `Git::run`) and `runtimes/antigravity/usage.rs` (`run_command_with_timeout`, the existing deadline-and-kill pattern).
- `files/worktree.rs` (`worktree_checkout`), `files/changes.rs` (`worktree_auto_base`), `files/mod.rs` and `files/watch.rs` (`watch`, `prepare_watch`).
- The working-folder checks in `session/manager/{direct_spawn,fork,resume}.rs`, `spawn_spec.rs` (`seed_runtime_project_trust`) and `runtimes/codex/codex_trust.rs`.
- `companion/mod.rs` (`start_overview`, `start_action`, `request`), `companion/core.rs` (`overview`, `derive_overview_checkout`, `sync_overview_watches`), `companion/actions.rs` (`folders`).
- Precedent: #1510's per-root isolation in `runner-app/src/app_store/worktrees.rs`.

## Deliverables and boundaries

Two commits, each building and passing its tests.

1. **#1511, local requests**
   - **Slot deadline.** The async side holds the permit and waits on the blocking work with the request's deadline: the same values the client uses (make `request_timeout` usable from the daemon), measured from the request's arrival, so queue time counts. At the deadline it answers with an error, releases the permit and discards the late result; a late completion never sends a second reply.
   - **`git` deadline.** Every `git` call in `files/` runs under a deadline. At the deadline the child is killed and reaped in the background. Extract a shared helper from the antigravity pattern instead of adding a third copy.
   - **Bounded per-path lookup.** One helper runs a file or `git` lookup on its own thread with a deadline, with at most one in flight per path. While one is stuck, later calls for that path fail at once with a typed "path unavailable" error; once it returns, the path works again. Apply it to worktree checkout, auto base, watch setup, and the launch's working-folder check and trust seeding for chat, fork and resume.
2. **#1507, remote overview and actions**
   - Overview checkout lookups use the bounded lookup. The scan returns at its own deadline, well inside the 30 s companion timeout, with slow projects' checkout set to `None`.
   - Watch setup moves out of `overview_work` and never delays the reply. Keep watch and unwatch in order per channel.
   - Actions stay first-in-first-out (RO4, 2026-10-25), with no action-level deadline. `folders` uses the bounded lookup.

Pick the lookup deadline so that a request can still answer before its slot deadline, and the overview's so it fits inside the companion timeout. State both values and the reasons in the PR. The helpers must work on macOS, Windows and Linux: a killed `git` takes its process tree with it.

When both paths follow the rules, delete the closing "do not follow … yet" paragraph of `docs/arch/concurrency.md`.

Non-goals: a cancel message in the protocol, a separate worker pool, changes to the 8/64 limits or the companion caps, parallel actions, a watcher-fed checkout cache, app-side changes, and SQLite or wire-schema changes. If a new error reaches the UI, quote it in the PR.

Size budget: about 1,000 changed non-test lines. If the work goes past that, stop and report what is left to the operator instead of growing the PR.

## Validation and handoffs

- **`coder`:** deterministic tests through gates and hooks (the existing `watch_gate` and `missing_worktree_hooks` pattern), with short deadlines set through the limits, never real 10 s waits or sleeps:
  - (a) 8 stalled requests on one connection receive errors at their deadline, after which a fast request succeeds;
  - (b) a `git` child that hangs is killed at its deadline and reaped;
  - (c) a second lookup of a stuck path fails at once without a new thread, and the path works again once the first returns;
  - (d) the remote overview returns with checkout `None` for a stalled project and `Some` for a healthy one, and watch setup does not delay it;
  - (e) a stalled `folders` or start-chat action fails at its lookup deadline, and the next action runs in order.

  Run `cargo test -p runner-daemon -p runner-core`, stress the new tests with `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'` and report the count, then run `make clippy` and `cargo fmt --all -- --check`. Hand the candidate SHA to `reviewer`.
- **`reviewer`:** check that:
  - no request gets a second reply or keeps its permit after the deadline;
  - killed `git` children are reaped;
  - the per-path guard can neither leak entries nor wedge a path permanently;
  - actions keep their order;
  - tests cannot race.

  Name the live checks in the clean review.
- **`qa`:** after a clean review, take `script/qa-lock`. Stall one scratch project path with a controlled hold of file calls on it (the interposed-library method from the [#1512 run](../../tests/runs/1512-nonblocking-resume-on-launch-mac.md)), and put a `git` on the development daemon's `PATH` that hangs for that path.
  1. **1511-LOCAL:** in the development app, with a healthy `/tmp` project and the stalled one, switch to the stalled project at least 8 times and open its Files and Changes. Then, in the healthy project, start a chat, switch tabs, open Files and archive a chat: all work. `runnerd.log` has no `too many pending requests on connection`, and the stalled project shows an error instead of hanging. After the hold is released, the stalled project works without a restart.
  2. **1507-REMOTE:** on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos), with both projects on the host, the client's overview loads within the deadline and shows the stalled project without checkout info. A chat started in the healthy project opens. A chat started in the stalled project fails with an error, and the next action still runs. After release, the overview shows the checkout info again.

  Record the run in `docs/tests/runs/1511-stalled-io-deadlines-mac.md`.

## Authorization

Approved crew: **neon trio** (Antigravity coder, Codex reviewer, Codex qa), confirmed by Jason on 2026-12-03. The crew may commit on `fix/1511-stalled-io-deadlines`, push, and open one PR against `main` with `Fixes #1511` and `Fixes #1507`. Its labels: `risk-high` and `core-review`, plus `reviewed` once the review is clean and `needs-live-test` until both live checks pass. Do not merge.
