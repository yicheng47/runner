# #1531 — Fix Windows daemon proxy bypass and telemetry heartbeat DAU undercounting

Fix two related daemon issues in one mission and one PR: restore proxy support for `runner-daemon` HTTP clients on Windows, and switch the anonymous install heartbeat from a rolling 24h throttle + permanent per-launch failure latch to UTC calendar-day gating + a 1-hour failure cooldown.

## Starting point

- Issue: [#1531](https://github.com/yicheng47/runner/issues/1531). Read it in full before coding.
- Branch `fix/1531-telemetry-proxy-dau`, worktree `.worktrees/fix-1531-telemetry-proxy-dau`, cut from `origin/main` at `05c59890`.
- Keep root checkout on `main`; use this worktree's own `target/`.
- In flight elsewhere (not on `main`; do not touch): `.worktrees/feat-1533-macos-ci-time` (active #1533 mission), `.worktrees/fix-1536-spinner-scene-animation`, `.worktrees/feat-1489-kitty-graphics-protocol`, `.worktrees/preview`.
- Scratch files go under `/tmp/1531-*` only.

## Read first

- `crates/runner-daemon/src/usage.rs` (`http_client`, `http_client_no_redirect`, `http_client_builder`) and `crates/runner-daemon/src/usage_tests.rs`
- `crates/runner-daemon/src/runtimes/antigravity/usage.rs` (`effective_env_value`, `build_http_client_with`) — reference proxy pattern
- `crates/runner-daemon/src/shell_path.rs` (`registry_login_shell_env`)
- `crates/runner-daemon/src/telemetry.rs` and `crates/runner-daemon/src/telemetry_tests.rs`
- `crates/runner-app/src/surfaces/start_chat/setup_tests.rs` (constructs `TelemetryConfig`)
- `docs/guide/guides/privacy.md` and `docs/guide/zh-CN/guides/privacy.md`

## Deliverables

### 1. Windows daemon HTTP proxy resolution (`crates/runner-daemon/src/usage.rs`)

`usage::http_client_builder` calls `.no_proxy()` unconditionally and only applies proxy env vars from `LoginShellEnv.vars`. Because Windows `registry_login_shell_env` returns empty `vars`, all callers of `usage::http_client` and `usage::http_client_no_redirect` (telemetry heartbeat, Claude Code usage, CLI version checks) drop both process proxy env vars and system proxy settings.

- Match `antigravity/usage.rs::build_http_client_with`: resolve `ALL_PROXY`/`all_proxy`, `HTTP_PROXY`/`http_proxy`, `HTTPS_PROXY`/`https_proxy`, and `NO_PROXY`/`no_proxy` from `LoginShellEnv.vars` first, falling back to process env vars (trimming whitespace, ignoring empty values).
- Call `.no_proxy()` only when explicit proxy overrides exist (or when tests disable system proxy via an internal `http_client_builder_with` helper). When no explicit overrides exist, keep `reqwest`'s default system proxy resolution.
- Keep `http_client` and `http_client_no_redirect` signatures unchanged.
- Add unit tests in `usage_tests.rs`: login-shell precedence over process env, process-env fallback when `LoginShellEnv.vars` is empty, `ALL_PROXY` + `NO_PROXY`, and system-proxy preservation with no overrides.

### 2. Telemetry UTC calendar-day cadence & 1h failure cooldown (`crates/runner-daemon/src/telemetry.rs`)

D1 `daily_pings` buckets DAU by UTC calendar day (`PRIMARY KEY (day, install_id)`), but `telemetry.rs` currently uses rolling 24h (`now - telemetry_last_sent_at >= 24h`) and permanently latches off on the first failure until a `0 -> 1` client reconnect (`latch_failure`). Rolling 24h drifts across days and misses active users; the permanent failure latch silences long-running installs after one offline/wake blip.

- Switch to **UTC calendar-day gating**: due when `telemetry_last_sent_at` is absent or `last_sent_at.date_naive() < now.date_naive()` (UTC). Keep `telemetry_last_sent_at` stored as RFC 3339 in `_app_state` for backward compatibility and `TelemetryStatus.last_sent_at`.
- Handle future timestamps (clock skew) cleanly without spinning or re-sending.
- Replace `failed_generation` / `latch_failure` with a bounded **1-hour failure cooldown** (`HEARTBEAT_FAILURE_COOLDOWN = Duration::from_secs(60 * 60)`, configurable on `TelemetryConfig` for fast unit tests). Failures drop silently (5s hard timeout, no redirects, zero UI impact). A fresh `0 -> 1` desktop client connection clears the cooldown so an explicit relaunch can try immediately.
- Update `next_wait`: when already sent today (UTC), wake promptly after UTC midnight while capping sleep duration (e.g. `<= 1 hour`, with a sane floor to avoid busy loops) so OS sleep/wake pausing monotonic `Condvar::wait_timeout` still catches the new UTC day promptly.
- Preserve all privacy gates: dev builds never send, `DO_NOT_TRACK=1` / `RUNNER_TELEMETRY=0` lock off, opt-out clears `install_id`, onboarding gates first ping, and Settings/SQLite never block on HTTP.
- Update `telemetry_tests.rs` (and `setup_tests.rs` if `TelemetryConfig` fields change) for: same-UTC-day dedup, crossing UTC midnight in `< 24h`, silent failure retrying after cooldown without relaunch, `0 -> 1` launch clearing cooldown, and future-timestamp clock skew.

### 3. Guide updates

- Update `docs/guide/guides/privacy.md` and `docs/guide/zh-CN/guides/privacy.md` to say **at most once per UTC calendar day** and silent failure handling with at most an hourly retry cooldown.
- Verify `crates/runner-app/i18n/en.toml` and `zh-hans.toml` stay accurate (already say "daily" / "每天").

## Non-goals

- No Cloudflare Worker or D1 changes (`runner-web` already deduplicates on `(day, install_id)`).
- No UI changes to **Settings → Privacy** or First-run Setup.
- Do not expand Windows registry reads in `shell_path.rs` unless required.

## Validation

- `cargo test -p runner-daemon` (and `cargo test -p runner-app` if `setup_tests.rs` changes).
- 20-run nextest stress loop on background telemetry tests: `cargo nextest run -p runner-daemon --stress-count 20 -E 'test(telemetry)'` (state pass count in handoff).
- `python3 script/check-guide-translations.py`, `make clippy`, `make fmt`. Avoid running workspace-wide suites concurrently with the active `#1533` mission.
- CI green on macOS, Linux, and Windows.
- Coder and reviewer do not run the app. Reviewer's clean review states whether any live check is required (expected: no macOS UI live checks; optional Windows behind-a-proxy verification left to Jason, with `needs-live-test` if the reviewer marks it required).

## Authorization

- Crew: `neon duo` (2 agents: Antigravity `coder` + Codex `reviewer`), approved by Jason on 2026-11-30.
- The crew may commit on `fix/1531-telemetry-proxy-dau` (folding this brief into its implementation commits), push, open one PR against `main` with `Fixes #1531`, and drive CI green, then stop. Do not merge.
- PR labels: `risk-medium` (or per final diff under `AGENTS.md`), `reviewed` from `reviewer` on the clean head, and `needs-live-test` if the reviewer requires a Windows proxy live check.
