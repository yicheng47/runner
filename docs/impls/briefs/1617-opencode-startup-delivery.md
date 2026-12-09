# #1617 — OpenCode first turn and stuck startup delivery

## 1. Starting point

- **Issues:** [yicheng47/runner#1617](https://github.com/yicheng47/runner/issues/1617) (`bug`, `P1`), with the Windows field report [yicheng47/runner#1635](https://github.com/yicheng47/runner/issues/1635) (`bug`, `P1`, `windows`)
- **Spec:** [`docs/features/1617-opencode-startup-delivery.md`](../../features/1617-opencode-startup-delivery.md). It is the contract; this brief only adds mission logistics.
- **Branch / Worktree:** `fix/1617-opencode-startup-delivery` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1617-opencode-startup-delivery`
- **Base:** `origin/main` at `3af778de`

Work only in this worktree with its own Cargo `target/`. Never share `CARGO_TARGET_DIR`. Ignore sibling worktrees. Overlaps to expect at rebase time:

- Open PR [#1625](https://github.com/yicheng47/runner/pull/1625) (`feat/1602-native-system-prompt`) also edits `runtimes/opencode/mod.rs`, `router/prompt.rs` and `session/manager/output.rs`, and moves OpenCode's role brief into native instructions.
- Draft PR [#1607](https://github.com/yicheng47/runner/pull/1607) (`feat/1527-generic-runtime-adapter`) edits `session/manager/startup.rs` and `session/state/mod.rs`.

Build against `origin/main`. Keep the OpenCode trailing-whitespace rule inside the OpenCode adapter, so it survives #1625 whichever lands first, and keep the startup-gate changes small at their seams.

## 2. Work

Implement spec §§1–4 exactly:

1. OpenCode's first-turn text ends in one space, on both the `--prompt` argv and the Windows batch-shim paste.
2. A first-turn `Failed`/`Interrupted` outcome with no prior native `working` settles the startup gate instead of being buffered.
3. OpenCode plugin paths go through `ordinary_windows_path`.
4. A pending first turn not seen to start within 60 seconds of first output releases the gate. A mission member gets one feed warning, a direct chat's report gate releases silently, and the Windows paste timeout triggers the same single release.

Update the guide pages and `docs/tech/mission-message-delivery.md` as the spec's "Guide and docs" lists, in English and `zh-CN`.

Non-goals are in the spec. No `runner-app` change and no new pill.

## 3. Read first

- `crates/runner-daemon/src/session/manager/{startup.rs,status.rs,output.rs,capture.rs,mission_spawn.rs}` and `session/manager/tests/{startup.rs,windows_batch.rs}`
- `crates/runner-daemon/src/session/state/mod.rs` (`DeferWhileNativeActive` around `matches_idle_turn`)
- `crates/runner-daemon/src/runtimes/opencode/{mod.rs,status.rs,tests.rs}` and `runtimes/helpers.rs`
- `crates/runner-daemon/src/router/{dispatch.rs,mod.rs,prompt.rs}`
- `docs/tech/mission-message-delivery.md` (startup hold section)

## 4. Validation and handoffs

- **`@coder`:** one or two clean commits, folding the spec and this brief into the implementation commit. Add the automated tests the spec's Verification lists. Loop the new session-manager tests with `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'` and state the count. Run the targeted `runner-daemon` tests, `make verify` and `git diff --check`. Do not launch the app. Hand the candidate SHA to `@reviewer` before pushing.
- **`@reviewer`:** check that a startup turn that does start inside the window behaves exactly as on `main`; that resumed sessions and direct-chat report gates are covered; that exactly one warning is posted per startup, including when the Windows timeout fires first; that buffering after an observed `working` is unchanged; that tests have no race and no fixed sleep; and that other runtimes' first-turn argv is unchanged. On a clean review, apply `reviewed` naming the head SHA and hand off to `@qa`.
- **`@qa`:** take `script/qa-lock acquire --timeout 540` before building or launching, and release it after the app and daemon exit. Run the spec's live checks L1–L3 on macOS. OpenCode runs on DeepSeek only; if DeepSeek is unavailable, mark the check Blocked. Each mission uses a fresh `/tmp` folder, a cheap model and tiny prompts. Record results in `docs/tests/runs/1617-opencode-startup-delivery-mac.md` and in the PR body. L4 (Windows) has no host here: record it as not run and keep `needs-live-test`.

## 5. Authorization

Jason approved one `neon trio` (`coder`, `reviewer`, `qa`) mission for #1617 (2026-12-09). Commit and push `fix/1617-opencode-startup-delivery`. Open a non-draft PR against `main` with `Fixes #1617` and `Refs #1635`, labeled `risk-medium` and `needs-live-test` (CI adds `core-review`). Drive CI green on macOS and Windows, finish review (`reviewed`) and macOS live QA, and do not merge.
