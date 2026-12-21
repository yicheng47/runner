# #988 — WSL2 agent execution review fixes (PR #1774)

## Starting point

- Issue #988; draft PR #1774 on `feat/988-wsl` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-988-wsl`.
- Base commit `eba652be` (`Author: sunjirui <sunjirui1993@126.com>`), rebased onto `origin/main` (`b84931f0`). **Keep `eba652be` untouched as commit #1** — never amend, squash into, or rewrite it. Add fixes as new commits on top, folding this brief into the first fix commit.
- Spec: `docs/features/988-wsl-agent-execution.md`. Full findings & repros: PR #1572 review `6422126647` (`gh api repos/yicheng47/runner/pulls/1572/reviews/6422126647`) and `/tmp/runner-1572-review/{lead-report,astra,neon}.md`.

## Outcome

Fix every must-fix (`MF-1`–`MF-4`), should-fix (`SF-1`–`SF-21`), nit, and process item from #1572's review on the existing `TargetOs`/`RuntimeTargetContext` architecture, cover them with unit tests and macOS + Windows + Linux CI, and pass macOS native-regression live QA.

## Deliverables (3 pipelined commits on top of `eba652be`)

### Slice 1 — Core, paths, protocol, and native file-watch fixes

- Delete `docs/features/988-wsl-agent-execution.zh-CN.md`.
- **MF-1:** compute `wsl_lru_key` only for WSL roots via lexical keys (`files/mod.rs:189–196,651–676`), restore pure `same_normalized_checkout_path` in `surfaces/files/dirty.rs`, and assert zero disk syscalls via `record_fs_syscall` for two native roots.
- **MF-4:** add `Request::session_start_shell_in` (45 s) and `ActionRequest::StartShell` (`companion_request_timeout`) in `protocol/socket.rs`, with tests.
- **SF-3:** stop newer CLIs with explicit `--target wsl` from running natively on a pre-#988 daemon (capability check or distinct request; keep legacy call when omitted), with an old-decoder test.
- **SF-6:** in `app_paths.rs` and `files/worktree.rs`, fold ASCII case only on UNC server + distro and compare/key Linux suffixes case-sensitively, tested with `.worktrees/Foo` vs `.worktrees/foo`.
- **SF-7:** reject `Wsl2` in `runtime_set_execution_preference` off Windows and ignore stored `Wsl2` in `runtime_status.rs` off Windows; split the cross-platform test.
- **SF-14 & SF-18:** guard stopped-distro hints in `worktree_checkout_state_with_hint`; add stopped-distro guards (or preflight + 45 s timeout) in `worktree_create` and `worktree_remove_from_pool` before `worktree_gate.write()`.
- **SF-19:** preserve the unsupported launch-definition version flag in local mission lists (`repo/session.rs`, `front_page/model.rs`).
- **Nits:** strip `\\?\` / normalize `\\?\UNC\` in `windows_path_for_wslpath` (`wsl_paths.rs`) and update its test; drop stale `"completed in Step 3"` comment (`files/mod.rs:886`).

### Slice 2 — WSL lifecycle, stop budget, deadlines, and Linux hygiene

- **MF-2:** restore native `WINDOWS_KILL_GRACE` to 2 s (`pty_runtime.rs`); bound WSL teardown under one 8 s deadline (read + validate PGID in one bounded Linux helper, reserve Job wait, move UNC cleanup off the critical path after reap).
- **SF-1:** keep `preflight_for_target` failures per slot in `ops/mission.rs` so one broken WSL slot does not block healthy native slots or skip partial-success reporting.
- **SF-2:** verify interop, cwd translation, and sidecar once before side effects: worktree/project creation in `session_start_direct`, row mutation / old PTY stop on fresh restart (`resume.rs`), and headless Codex fork (`fork.rs`).
- **SF-4 & SF-5:** revalidate effective runtime against the v1 four-runtime allowlist on WSL restart (`spawn_spec.rs`/`resume.rs`); restore slot `ExecutionTarget` from session rows when rebuilding missing `roster.json` (`ops/mission/roster.rs`).
- **SF-10:** reserve a 15 s spawn margin in `fork.rs`, carry one deadline across boot/probe/interop/staging, reuse probes, abort before spawn/publish on expiry, and recheck launch-resume revocation / mission cancellation after slow staging.
- **SF-12:** keep `Pi::launch_args()` pure and stage `runner-status.ts` in `prepare_wsl_spawn_spec` after `ensure_private_staging_dir`; preserve `~/.claude.json` `0600` mode in WSL trust seeding; use a per-user private diff temp root on cold cache; unlink `bootstrap.sh` immediately inside the running shell before `exec` (keeping cleanup non-waking).
- **SF-13:** detect distro default-user mismatch against a pinned session user before mutating the session and fail clearly; re-check `id -un` before reusing a cached login for a new pin.
- **SF-20 & Nit:** parse login env via NUL-delimited `printenv -0` with start/end markers (`wsl/windows.rs`); apply the Windows-exe filter to absolute role commands (`/mnt/c/.../codex.exe`).

### Slice 3 — Runtime adapters, usage, CLI attachments, and UI

- **MF-3:** derive WSL link, paste/drop, and Info context from the pinned session target rather than the default-distro snapshot (`file_links.rs`, `app_store.rs`, `panes/panel.rs`); treat a live WSL session as running; invalidate `WslService::status_cache` and emit `runtime/changed` after `ensure_distro_ready` or `files::root_wake`; keep UNC `metadata` off the GPUI thread.
- **SF-8:** show `wsl.interrupted_body` only when a distro stop/shutdown is known; keep normal crash copy for ordinary non-zero exits (`panes/pane.rs`, `mission_workspace/terminal_pane.rs`).
- **SF-9:** choose Codex `launch_env`/`launch_env_remove` by `TargetOs` so WSL Codex gets `TERM_PROGRAM=ghostty`, and honor `env_remove` (`unset TERM_PROGRAM_VERSION`) in `bootstrap.sh`.
- **SF-11:** pass `&core.wsl` into `cached_wsl_identity` (no `WslService::new()`), expand `~`/`~/` in `CLAUDE_CONFIG_DIR`, pass host `LoginShellEnv` to `fetch_token`, and separate missing creds from distro stop/transient errors so LKG is never wiped on stop.
- **SF-15 & SF-16:** translate `runner msg post --file`/`--image` via `shared::resolve_host_path`, and host attachments via `host_to_linux_path` in `runner msg read` when `RUNNER_WSL_DISTRO` is set.
- **SF-17 & SF-21:** honor `role_env["HOME"]` in `antigravity_conversation_exists_opt`; throttle `is_distro_running` in `codex/capture.rs` (every 2–3 s or on read error).
- **Nits:** resolve `timeout`/`setsid` via `command -v` + fallback in `wsl::usage_command`. Keep Codex's 30-day fallback (`app_shell/usage.rs:172–180`) shared and note it in PR #1774.

## Validation and handoffs

- **Coder:** add unit tests per fix, run affected crate tests, `make clippy`, `make fmt-check`, `check-guide-translations.py`, and CLI reference check. Run `cargo nextest run --stress-count 20` on `wsl::tests::boot_barrier` and new threaded/timer tests. Hand each slice to `reviewer` as a local commit while starting the next.
- **Reviewer:** check every finding, `cfg(windows)` paths carefully, and verify `eba652be` stays untouched as commit #1. Hand the clean candidate to `qa`.
- **QA:** under `script/qa-lock` in the macOS dev app, check: (1) two Files views on different native roots while typing and closing one (MF-1), plus native chat start/stop/resume and Files/Changes/worktree sanity; (2) Settings → Agents has no WSL2 UI/state leak on macOS (SF-7). Record results + screenshots in `docs/tests/runs/988-wsl-agent-execution-mac.md` and PR #1774. Mark Windows 11 + WSL2 checks (Items 1–5 + native Windows stop timing) `Blocked (requires Windows 11 + WSL2 host)` and keep `needs-live-test` on #1774.

## Authorization

Jason approved `neon trio` (2026-12-21) on `feat/988-wsl` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-988-wsl`. After clean review and macOS QA, `coder` may commit, push `feat/988-wsl` with `--force-with-lease` to update draft PR #1774 (keeping `eba652be` intact as commit #1, updating PR #1774's description/checklist, keeping `core-review`, `risk-high`, `needs-live-test`, and keeping it draft while Windows live QA is pending), and drive macOS + Windows + Linux CI green (`gh pr checks 1774 --watch`). Do not merge; Jason handles Windows live QA and the merge.
