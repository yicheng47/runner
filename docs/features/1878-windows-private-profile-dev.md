# Windows private-profile development instances

[Issue #1878](https://github.com/yicheng47/runner/issues/1878).

## Motivation

macOS live QA tests remote access on one computer by launching two isolated development instances with separate private `HOME` directories ([same-Mac two-host relay fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos)). On Windows, launching two development instances on one PC collides on three global per-session resources regardless of `APPDATA`: the single-instance mutex and activation pipe (`crates/runner-app/src/single_instance.rs`), the shared Windows Credential Manager target (`crates/runner-daemon/src/remote/store.rs`), and the fixed global daemon/MCP named pipes (`crates/runner-core/src/app_paths.rs`). Overriding `APPDATA` or `USERPROFILE` on Windows also breaks installed agent discovery (`%APPDATA%\npm` in `crates/runner-daemon/src/session/launch.rs` and `~/.codex`, `~/.claude`, `~/.pi`, etc.).

Add a Windows debug-only private data directory override (`RUNNER_DEV_DATA_DIR`) and per-root debug secret storage so multiple isolated development instances can run concurrently on one Windows host without touching `%APPDATA%`, `%USERPROFILE%`, Windows Credential Manager, the default development profile, or the installed Runner build.

## Behavior

- **Private data directory override (`RUNNER_DEV_DATA_DIR`, Windows debug builds only)**:
  - Only honored under `cfg!(all(windows, debug_assertions))`. Release builds, macOS, and Linux ignore it completely.
  - When `RUNNER_DEV_DATA_DIR` is unset, Windows debug builds keep the exact existing defaults (`%APPDATA%\com.wycstudios.runner-dev`, `\\.\pipe\com.wycstudios.runnerd-dev`, `\\.\pipe\com.wycstudios.runner-dev`, `Local\com.wycstudios.runner-dev-instance`, and `ensure_windows_toast_icon`).
  - When `RUNNER_DEV_DATA_DIR` is set in a Windows debug build, require a non-empty absolute local path. Reject empty, whitespace-only, or relative paths with a clear error rather than silently falling back to `%APPDATA%\com.wycstudios.runner-dev`.
  - Use that directory as `app_data_dir` and `<app_data_dir>\logs` as `log_dir`.
- **Scoped Windows named pipes and single-instance identity**:
  - When a private `RUNNER_DEV_DATA_DIR` is active, normalize the path lexically (case-insensitive, uniform separators, trailing separators stripped) and derive a deterministic 12-character lowercase hex SHA-256 suffix.
  - Scope `daemon_endpoint` (`\\.\pipe\com.wycstudios.runnerd-dev-<hash>`), `mcp_endpoint` (`\\.\pipe\com.wycstudios.runner-dev-<hash>`), and the Windows single-instance identifier passed to `single_instance::claim` (`com.wycstudios.runner-dev-<hash>`).
  - Keep `RUNNER_TEST_DAEMON_ENDPOINT` and `RUNNER_TEST_MCP_ENDPOINT` taking precedence over derived pipe names when set so existing test harnesses remain unchanged.
  - Launching a second debug `Runner.exe` with a *different* `RUNNER_DEV_DATA_DIR` starts as `Instance::Primary`; launching one with the *same* `RUNNER_DEV_DATA_DIR` (including case or separator variants) activates that matching instance as `Instance::Secondary`.
- **Child process and WSL2 propagation**:
  - Preserve `RUNNER_DEV_DATA_DIR` in `daemon_process::preserve_runner_env` (under `cfg!(all(windows, any(test, debug_assertions)))`) so `runnerd.exe`, spawned native shells/agents, mission shims, and hook processes inherit the active profile.
  - Forward `RUNNER_DEV_DATA_DIR` verbatim (plain bidirectional entry, no `/p` mangling) in `WSL_FORWARDED_ENV_KEYS` / `wsl_forwarded_env_keys()` under Windows debug builds so WSL2 sessions calling Windows `runner.exe` target the same private daemon.
  - Keep `%APPDATA%`, `%LOCALAPPDATA%`, and `%USERPROFILE%` unchanged so all installed Windows agents and `%APPDATA%\npm` shims work normally inside private profiles.
- **Per-root Windows debug remote secret store**:
  - In `crates/runner-daemon/src/remote/store.rs`, switch Windows debug builds (`debug == true`) to store remote secrets per `root` under `app_data_dir` (`remote-identity.json`, `remote-client-keys.json`, `remote-credential-<sha256>.json`), matching macOS debug builds' `FileStore`.
  - Use atomic temp-file writes (`tempfile::Builder::new().tempfile_in(&self.root)`, `sync_all`, `persist`) and reject reparse points / symlinks (`FILE_ATTRIBUTE_REPARSE_POINT`) on the root directory and secret files.
  - Keep Windows release builds (`debug == false`) on Windows Credential Manager unchanged.
- **Windows toast AUMID preservation**:
  - Skip `ensure_windows_toast_icon` when a private `RUNNER_DEV_DATA_DIR` is active so temporary profile paths do not overwrite `HKCU\Software\Classes\AppUserModelId\com.wycstudios.runner-dev`.

## Implementation and documentation

- `crates/runner-core/src/app_paths.rs`: debug-only `RUNNER_DEV_DATA_DIR` parsing/validation, Windows lexical normalization + 12-hex-char suffix helper, scoped `daemon_endpoint` / `mcp_endpoint`, and a scoped Windows instance identifier helper.
- `crates/runner-core/src/daemon_process.rs`: preserve `RUNNER_DEV_DATA_DIR` in `preserve_runner_env` on Windows debug/test builds, and surface invalid `RUNNER_DEV_DATA_DIR` errors cleanly in `NativePaths::resolve`.
- `crates/runner-core/src/wsl_paths.rs`: include `RUNNER_DEV_DATA_DIR` in forwarded WSL env keys on Windows debug builds (without breaking existing release/cross-platform tests).
- `crates/runner-app/src/startup.rs`: pass the scoped Windows instance identifier to `single_instance::claim` and skip `ensure_windows_toast_icon` when a private `RUNNER_DEV_DATA_DIR` is active.
- `crates/runner-cli/src/`: ensure `status`, `daemon`, and `SocketClient::connect` fail cleanly on an invalid `RUNNER_DEV_DATA_DIR` and resolve the private `app_data_dir`, sidecar, and scoped pipe consistently.
- `crates/runner-daemon/src/remote/store.rs`: enable per-`root` `FileStore` on Windows when `debug == true`, with reparse-point rejection and Windows unit tests.
- Docs: add a **Same-PC two-host relay fixture (Windows)** section to [docs/tests/full-smoke-test.md](../tests/full-smoke-test.md) (using `RUNNER_DEV_DATA_DIR`, Microsoft Edge for QA approvals, and `uv run python script\qa-lock`), and cross-reference it from [docs/arch/windows.md](../arch/windows.md) and [docs/tests/regression/remote.md](../tests/regression/remote.md).

## Verification

### Automated checks
- Unit tests in `runner-core` covering: default Windows debug paths/pipes unchanged when `RUNNER_DEV_DATA_DIR` is unset; distinct private `RUNNER_DEV_DATA_DIR` paths producing distinct scoped pipes and instance IDs; case/separator variants producing identical hashes; relative/empty `RUNNER_DEV_DATA_DIR` rejected; `RUNNER_TEST_*_ENDPOINT` precedence; `preserve_runner_env` and `WSLENV` forwarding behavior.
- Unit tests in `runner-daemon` (`remote::store`) covering: Windows `OsStore::new(root, true)` using isolated per-`root` files without touching Credential Manager, two separate roots holding independent identities/credentials/client keys, reparse-point/symlink rejection, and `debug == false` staying on Credential Manager.
- Scoped `runner-core`, `runner-daemon`, `runner-cli`, and `runner-app` tests, workspace Clippy (`-D warnings`), `cargo fmt --all --check`, and `git diff --check`. Apply the 20-run nextest stress rule if any new/changed test waits on real background work.

### Targeted Windows live QA
Record candidate identity, evidence, results, and cleanup in `docs/tests/runs/1878-windows-private-profile-dev-win.md`, acquiring the shared QA lock via `uv run python script\qa-lock acquire --timeout 540` and using **Microsoft Edge** (signed in to the Yeelinks account, leaving Chrome and the OS default browser untouched):

1. **Default dev preservation**: Launch/check default dev with `RUNNER_DEV_DATA_DIR` unset and confirm `\\.\pipe\com.wycstudios.runnerd-dev`, `%APPDATA%\com.wycstudios.runner-dev`, and unchanged `IconUri` in `HKCU\Software\Classes\AppUserModelId\com.wycstudios.runner-dev`.
2. **Two concurrent private-profile Windows dev instances**: Start `Host` and `Client` from the candidate build with two distinct `RUNNER_DEV_DATA_DIR` folders under `%TEMP%`. Verify both GUI windows remain open simultaneously, re-launching with the same `RUNNER_DEV_DATA_DIR` activates only the matching window, each private CLI reports its distinct scoped pipe and sidecar under its own `RUNNER_DEV_DATA_DIR`, `%APPDATA%` / agent discovery still works, no new `com.wycstudios.runner-dev.remote/*` Credential Manager entries appear (`cmdkey /list`), and default `IconUri` stays unchanged.
3. **Same-PC Windows two-host relay smoke via Microsoft Edge (`REMOTE-ACCOUNT-01`, `REMOTE-PAIR-01`, `REMOTE-TERM-01` subset)**: Record Edge's baseline computer list, enroll both disposable Windows instances via Edge's Add host dialog after verifying codes/fingerprints, pair `Client -> Host` with a disposable PIN, open Host's workspace in Client, run a remote Windows PowerShell command and confirm input/output and file marker on Host.
4. **Teardown to baseline**: Stop/archive owned sessions, revoke the disposable Client pairing on Host, forget Host on Client, run `runner remote logout` on both private instances, confirm Edge's computer list matches baseline, close only run-created Edge tabs, quit both dev windows, stop both private daemons, confirm zero private processes survive and installed Nightly PIDs are untouched, and release the QA lock.
