# #1953 — Isolate route policy and ordered event handling

Use the prepared branch `refactor/1953-remote-routes` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1953-remote-routes` from `origin/main` commit `b23e947f246f6b9a116b266154c04ce3be765478`. Read [#1953](https://github.com/yicheng47/runner/issues/1953), section 4 and the verification table of the [approved #1949 spec](../../features/1949-architecture-boundaries.md). Limit changes to this child issue. The operator coordinates the other four crews.

## Outcome

Keep a single ordered route owner and the existing request guards, queue, reply handling, actor and wire protocol. Use independent, buildable commits with focused review for the three stages below. Start in `crates/runner-daemon/src/remote/client/route.rs`.

1. Characterize, then isolate pure policy for capability and worktree field gates, route-upgrade delay and connection choice. Retain #1851 and #1853 cancellation, offline, uncertainty and dispatch rules.
2. Extract handlers by family with all ordering explicit. Preserve biased versus unbiased select behavior, one writer, absolute deadlines, request generation, route policy epoch, current input drain before terminal paste, upload FIFO, 256 KiB headroom and probe cancellation and rescheduling. Keep task and timer ownership stable.
3. After client checks pass, isolate the corresponding host wake and reconnect handling in `crates/runner-daemon/src/remote/mod.rs`. Keep effects in the coordinator and reuse `machine.rs`. Host checks cover trust identities and receipts, stale direct accepts, binding cancellation and deadlines, and socket close versus applied sleep generation. Client route upgrades remain client-owned.

## Checks

Run focused tests at each stage, relevant `runner-daemon` coverage, Clippy and formatting. Test before/after dispatch cancellation, expired and delayed requests, writer saturation, route generation and probe changes under load, keypress followed by paste, host stale events and one terminal outcome per pending request. No dispatch after cancellation wins and no automatic replay of a possibly applied mutation. QA covers the affected REMOTE-ROUTE-01 and REMOTE-TERM-05 actions for route choice and interrupted input. Where handlers are touched add REMOTE-TERM-12 and REMOTE-TERM-14 stream recovery, REMOTE-TERM-17 input and paste ordering, one bounded interrupted CLI-NODE-02 mutation and REMOTE-PAIR-10 host route toggles.

## Coordination and delivery

Before testing, name the affected behavior, selected checks and reasons. Follow [Test Scope](../../../AGENTS.md#test-scope), including 20 filtered nextest stress runs for qualifying tests. Keep assertions and goldens intact. Report failures and any blocked cases accurately.

Five crews share this Mac. Keep Cargo targets local to this worktree and use `CARGO_BUILD_JOBS=4` for local builds to limit concurrent load. Prefix heavy test suites and stress runs with `/usr/bin/lockf -k /tmp/runner-1949-tests.lock` so only one runs at a time. Release between commands and before live QA.

QA waits for the reviewed candidate and takes `script/qa-lock` before app setup through cleanup. Use only owned development fixtures. Use the [isolated two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) for remote checks. Record selected live checks under `docs/tests/runs/` as `1953-remote-routes-mac.md`. No full smoke.

Jason approved the neon trio for #1953. Coder may commit and push this branch and open a non-draft PR against `main` after clean independent review and required live QA. Follow the crew handoffs, fold the preparation commit into implementation and drive CI green. Use `Fixes #1953` when complete. Include `Refs #1949`. Have the reviewer verify the final head and record review on GitHub. Report the PR, reviewed SHA, checks, evidence and any concerns via Runner. Stop before merge. The operator handles merge gates and cleanup.
