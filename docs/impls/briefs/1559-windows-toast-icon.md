# #1559 — Register Runner icon for Windows toast notifications (PR #1561 takeover)

## Starting point

- **Issue / PR:** [#1559](https://github.com/yicheng47/runner/issues/1559) and existing external PR [#1561](https://github.com/yicheng47/runner/pull/1561) (`syrr/runner`, branch `fix/1559-windows-toast-icon`, `maintainerCanModify: true`).
- **Worktree:** `C:\Users\ROG\repos\yicheng47\runner\.worktrees\fix-1559-windows-toast-icon`
- **Branch:** `fix/1559-windows-toast-icon` (upstream unset; push target is `git@github.com:syrr/runner.git`, `refs/heads/fix/1559-windows-toast-icon`).
- **Base revision:** `origin/main` at `1987c4bddcc859f0d9723b8755ed04ba6d5c4f25`.
- **Rebased contributor commit:** `09805c5e974b53ec1251b74b1498dd88eadbc5f7` (`Author: syrr <253478541+syrr@users.noreply.github.com>`), already rebased onto `origin/main` (dropping the now-redundant `Cargo.toml`/`Cargo.lock` `winreg` additions from `c445779f` and resolving `crates/runner-app/src/platform_ui/windows.rs`).
- The root checkout stays on `main`. This worktree uses its own Cargo target directory.

## Problem and outcome

On Windows, unpackaged builds (portable ZIP and dev builds) show a generic placeholder icon on desktop toast notifications and in Notification Center because `gpui-pre-windows 0.3.14`'s `register_app_user_model_id` writes only `DisplayName` under `HKCU\Software\Classes\AppUserModelId\<app_id>` and leaves `IconUri` unset.

**Outcome:** Windows toast notifications, Notification Center entries, and Windows Settings → Notifications display Runner's logo cleanly for unpackaged builds, without breaking startup on registration errors, without rewriting unchanged icon files or registry entries on subsequent launches, and without mutating the user's real registry during `cargo test`.

## Read first

- `AGENTS.md` (in this worktree)
- `crates/runner-app/src/platform_ui/windows.rs` (`ensure_windows_toast_icon`, `write_toast_icon`, `ensure_registry_values`)
- `crates/runner-app/src/platform_ui/mod.rs`
- `crates/runner-app/src/startup.rs` (`install_pre_bootstrap_globals`, `run`, `install_app_icon`, `refresh_cached_app_icon`)
- `crates/runner-app/src/app_store/tests.rs` (calls `install_pre_bootstrap_globals` with a `tempfile` data dir)
- `crates/runner-app/src/notifications/permission.rs` and `script/windows/runner.iss`
- `docs/arch/windows.md` and `docs/tests/regression/README.md`

## Deliverables and boundaries

1. **Preserve `syrr`'s contribution:**
   - Keep `syrr <253478541+syrr@users.noreply.github.com>` as author of commit 1 (`fix(windows): register Runner icon for toast notifications`).
   - Put follow-up fixes, unit tests, this brief (folded in), and the QA run record into commit 2 (2 focused commits on `origin/main`, each compiling and passing tests; if commit 1 needs adjustment, preserve `syrr` as its author).
   - Push to PR #1561's fork branch (`git push --force-with-lease=refs/heads/fix/1559-windows-toast-icon:b8838cc0213cb4dd2931b95a96994500ce42748c git@github.com:syrr/runner.git HEAD:refs/heads/fix/1559-windows-toast-icon`, updating the expected SHA on any later push) so PR #1561 updates under `syrr`.
   - Update PR #1561's description with validation/QA results, set labels (`frontend-only`, risk label, `reviewed`, and `needs-live-test` only if a required check remains unrun), and comment thanking `syrr` and summarizing the rebase/fixes.

2. **Fix test registry pollution (must-fix):**
   - `startup::install_pre_bootstrap_globals` is called by `crates/runner-app/src/app_store/tests.rs` with a temp `app_data_dir`, so `cargo test` on Windows currently overwrites `HKCU\Software\Classes\AppUserModelId\com.wycstudios.runner-dev\IconUri` with a deleted temp path.
   - Move `ensure_windows_toast_icon` into `startup::run()` (already `#[cfg(not(test))]`, alongside macOS/Linux icon setup) or gate with `#[cfg(all(windows, not(test)))]`.

3. **Verify `.ico` vs `.png` and `IconBackgroundColor` live on Windows:**
   - `syrr`'s draft writes `assets/icon.ico` -> `<app_data_dir>/runner.ico` without `IconBackgroundColor`. Windows 10/11 `IconUri` often prefers `.png` (e.g., `ToastNotificationManagerCompat` uses `Icon.png` + `IconBackgroundColor`) and may fail to render `.ico` or draw an opaque matte in Windows Settings → Notifications.
   - Verify live on Windows whether `.ico` renders cleanly in toast banner, Notification Center, and Windows Settings → Notifications, or switch to `assets/icon.png` (and/or set `IconBackgroundColor`). Confirm GPUI's later `register_app_user_model_id` (setting `DisplayName`) preserves `IconUri` and any `IconBackgroundColor`.

4. **Unit tests:**
   - Add unit tests in `crates/runner-app/src/platform_ui/windows.rs` for `write_toast_icon` (creates missing file in tempdir, overwrites stale contents, skips rewrite when bytes match) plus `app_user_model_id_key` scoping. Never touch real HKCU in unit tests.

5. **Non-goals:**
   - No `gpui-pre-windows` bump/fork, no macOS/Linux changes, no unrelated refactors, no touching the installed Runner app (`com.wycstudios.runner`).

## Validation and handoffs

- **Automated checks (`coder`, verified by `reviewer`):**
  - `cargo test --locked -p runner-app` (plus verifying `HKCU\Software\Classes\AppUserModelId\com.wycstudios.runner-dev` is unchanged by the test run)
  - `cargo clippy --locked --workspace --all-targets --profile ci -- -D warnings`
  - `cargo fmt --all --check` and `git diff --check`
  - GitHub CI green on macOS, Windows, and Linux after pushing to PR #1561.

- **Selected live checks (`qa`, Windows dev build in this worktree):**
  Acquire `python script\qa-lock acquire --timeout 540` before launching `.\make.cmd run`, release on cleanup, and record results in `docs/tests/runs/1559-windows-toast-icon-win.md`:
  1. **Unpackaged/dev toast & Notification Center icon** (covers `ensure_windows_toast_icon` + `IconUri` rendering): launch dev build (`com.wycstudios.runner-dev`), verify icon file under dev `app_data_dir` and `HKCU\Software\Classes\AppUserModelId\com.wycstudios.runner-dev` values, trigger a real Runner desktop notification, and capture screenshot evidence confirming the Runner logo renders cleanly in the toast banner, Notification Center, and Windows Settings → Notifications.
  2. **Second-launch idempotence** (covers read-before-write guard): quit and relaunch the dev build; confirm the icon file's last-write timestamp is unchanged and registry values remain identical.
  3. **Test isolation** (covers `#[cfg(not(test))]` / `startup::run` placement): snapshot `HKCU\Software\Classes\AppUserModelId\com.wycstudios.runner-dev`, run the `app_store` startup test in `runner-app`, and verify the registry key did not change.
  4. **Installer-build check (out of `qa` scope):** `qa` never touches the installed Runner (`com.wycstudios.runner`). Record installer-build sanity verification explicitly as a remaining manual/nightly check for Jason in the QA record and PR description.

If `qa` finds `.ico` does not render or looks defective, hand back to `coder` -> `reviewer` -> `qa` on the updated revision before pushing.

## Authorization

Jason approved the **`neon trio`** crew (3 slots: `coder`, `reviewer`, `qa`) for this mission. Authorized: implementation, tests, code review, live Windows QA in the isolated dev app (`com.wycstudios.runner-dev`), commits, pushing with `--force-with-lease` directly to `syrr/runner:fix/1559-windows-toast-icon` to update PR [#1561](https://github.com/yicheng47/runner/pull/1561), updating PR #1561's description/labels/comment, and driving CI green. Stop at the updated open PR #1561 with clean review, Windows QA verdict recorded, and green CI; do not merge.
