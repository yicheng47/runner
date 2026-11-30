# Mission brief: #1506 — Refresh remote HTTP clients on system proxy changes

## Starting point

- Issue: [#1506](https://github.com/yicheng47/runner/issues/1506)
- Branch: `fix/1506-remote-proxy-refresh`
- Worktree: `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1506-remote-proxy-refresh`
- Base: `origin/main` (`05c59890`)
- Sibling worktrees in flight: `feat-1489-kitty-graphics-protocol`, `fix-818-terminal-round-trips`, `preview` — do not read assumptions from or modify other worktrees.

Keep the root checkout on `main` and use this worktree's own `target/`.

## Problem and outcome

`crates/runner-daemon/Cargo.toml` uses `zed-reqwest 0.12.15-zed` with `macos-system-configuration`. `reqwest::Client::builder().build()` reads OS proxy settings (`SCDynamicStore::get_proxies()` on macOS, registry `Internet Settings` on Windows) once at build time and freezes them inside the `reqwest::Client` for its entire lifetime. `runnerd` builds both remote HTTP clients once and never refreshes them: the host relay worker creates `client` once in `remote::run`, and `remote::client::Client` caches `HttpService(reqwest::Client)` forever in a `tokio::sync::OnceCell`. In addition, macOS `liveness::Watcher` does not subscribe to `State:/Network/Global/Proxies`, and `transport.rs` collapses all `reqwest::Error`s into `"Remote service is unavailable"` without logging the failure class. As a result, disabling or changing the OS system proxy permanently breaks relay reconnects and `ListAccountHosts` RPCs until `runnerd` restarts.

Fix `runnerd` so OS system-proxy changes (enabled, disabled, or port changed) refresh HTTP client configuration automatically on both host and client remote paths without restarting `runnerd`, macOS immediately detects proxy changes via `SCDynamicStore`, and `runnerd.log` records a redacted error category for remote transport failures.

## Read first

- `crates/runner-daemon/Cargo.toml` (`zed-reqwest` features)
- `crates/runner-daemon/src/remote/transport.rs` (`client()`, `rpc_service()`, `limited_body()`, `connect()`, `connect_client()`, `Failure`)
- `crates/runner-daemon/src/remote/mod.rs` (`run()`, `perform()`, `liveness::Watcher` wiring, `RemoteHandle`)
- `crates/runner-daemon/src/remote/client/mod.rs` (`HttpService`, `OnceCell<Arc<dyn Service>>`, `directory` cache) and `crates/runner-daemon/src/remote/client/route.rs`
- `crates/runner-daemon/src/remote/liveness.rs` (`Watcher`, `Trigger`, macOS `register_store`, Windows `PlatformWatcher`)
- `crates/runner-daemon/src/remote/tests.rs` and `crates/runner-daemon/src/remote/client/tests.rs`

## Deliverables and boundaries

- **Refreshable remote HTTP clients (`transport.rs`, `remote/mod.rs`, `remote/client/mod.rs`, `remote/client/route.rs`):** Replace the forever-frozen `reqwest::Client` in both the host relay worker and `remote::client::Client` with a refreshable client mechanism that keeps TLS root loading off the Tokio async worker (`spawn_blocking`) and avoids rebuilding on every healthy request, while rebuilding and dropping stale pooled connections whenever a proxy/network change is signaled, on explicit `Command::Retry`, or after a transport/connect failure. Make sure `ListAccountHosts`, `StartEnrollment`, `PollEnrollment`, `SignOutHost`, `/relay/host`, and `/relay/client` all pick up the refreshed client, and ensure `remote::client::Client`'s short directory error cache does not hold onto a stale proxy failure after a proxy change or client refresh.
- **OS proxy-change detection (`liveness.rs`, `remote/mod.rs`, `remote/client/mod.rs`):** Subscribe macOS `SCDynamicStore` in `register_store` to `State:/Network/Global/Proxies` alongside IPv4/IPv6 keys so proxy changes trigger `Watcher` immediately (probing a connected relay, breaking reconnect backoff, and notifying both host and client HTTP client holders to refresh). Ensure Windows and Linux also recover cleanly without a daemon restart (refreshing on transport failure / reconnect / retry, and optionally watching Windows proxy registry changes if clean, bounded, and leak-free).
- **Redacted transport error diagnostics (`transport.rs`):** On `reqwest` / transport failures in `rpc_service`, `limited_body`, `connect`, and `connect_client`, log a concise, redacted error category (such as connect, timeout, tls, body, upgrade, plus sanitized OS/IO error kind when available, e.g., `connection_refused`, `timed_out`, `broken_pipe`) without logging credentials, bearer tokens, proxy auth, query strings, or raw server/proxy secrets. Keep user-facing `Failure::network()` messages static and redacted.
- **Non-goals:** Do not change `runner-app` UI, `core-review` paths, `usage.rs`, updater clients, or `docs/guide/`. Do not mutate machine-wide OS proxy settings in tests or live QA.

## Validation and handoffs

- **`coder`:** Add deterministic automated tests proving: (1) host relay reconnect and client `ListAccountHosts` / `/relay/client` recover when a local HTTP proxy shuts down or changes port/direct without restarting the worker (use an injectable client/proxy builder seam so tests exercise real proxy connections without mutating OS settings); (2) liveness/proxy notification invalidates cached clients and wakes reconnects; (3) redacted transport error classification covers key error kinds and never leaks secrets or URLs; (4) macOS `SCDynamicStore` watcher with `State:/Network/Global/Proxies` creates and drops cleanly. Run `cargo test -p runner-daemon`, stress-loop any new async/watcher/proxy tests with `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'`, and run `make verify`. Hand off frozen local commit(s) to `reviewer` before pushing.
- **`reviewer`:** Review the frozen local commit(s) for stale client/pool paths, `spawn_blocking` discipline, macOS/Windows/Linux parity and cleanup safety, secret redaction, and non-flaky test design. Once the PR is open on the reviewed head SHA, apply the `reviewed` label and name the reviewed commit in a PR comment.
- **`qa`:** After clean code review, acquire `script/qa-lock acquire --timeout 540` and run targeted live regression on the same-Mac two-host relay fixture (`docs/tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos`) against the hosted relay: disposable enrollment, steady `/relay/host` connection, `ListAccountHosts` / Computers list, pairing, remote terminal, manual Retry, `runnerd.log` redaction check, and clean watcher/daemon teardown. Do **not** modify macOS machine-wide system proxy settings or Surge on this active Mac; record live macOS OS-proxy toggle and native Windows registry proxy checks as **Blocked**, write the run record to `docs/tests/runs/1506-remote-proxy-refresh-mac.md`, and keep `needs-live-test` on the PR.

## Authorization

Approved crew: `neon trio` (3 agents: `coder`, `reviewer`, `qa`), authorized by Jason on 2026-11-30. The crew is authorized to commit on `fix/1506-remote-proxy-refresh` (folding this brief into an implementation commit before push), push the branch, open a pull request against `main` with `Fixes #1506`, `risk-medium`, `needs-live-test`, and `reviewed` (once clean), and drive CI green; stop at an open green PR without merging.
