# Mission brief — #1527 Generic declarative runtime adapter

## Starting point

- **Issue & draft PR:** [#1527](https://github.com/yicheng47/runner/issues/1527) (sub-issues #1545 Devin, #1605 omp, #1606 Qoder); existing draft PR [#1607](https://github.com/yicheng47/runner/pull/1607).
- **Branch & worktree:** `feat/1527-generic-runtime-adapter` at `.worktrees/feat-1527-generic-runtime-adapter` (`/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1527-generic-runtime-adapter`), from `origin/main` (`b527fd1b`), spec at `b970c46b`.
- **Isolation:** Keep root checkout on `main`. No sibling feature worktrees are active (`preview` is separate). Use this worktree's own Cargo `target/` (never share `CARGO_TARGET_DIR`).

## Problem and outcome

Implement Runner's single generic, declarative `RuntimeAdapter` (`DeclarativeRuntimeSpec` + `GenericAdapter`) as the Baseline support tier for new curated CLI runtimes — zero custom hooks, cross-platform `PtyPaste` first-turn delivery, OSC 7501 `LatchFirst` root scoping with silence fallback, optional caller-assigned resume (`None`, `SessionId`, `SessionFile`; no OSC 7577), low-boilerplate UI/preview/custom-flags wiring, and honest non-resumable mission-slot copy.

**Authoritative spec:** `docs/features/1527-generic-runtime-adapter.md` on this branch wins on all schema, edge-case, and contract details (including the three support tiers and promotion ladder in decision 6).

## Read first

- `docs/features/1527-generic-runtime-adapter.md` (authoritative spec)
- `crates/runner-core/src/runtime.rs` and `crates/runner-core/src/protocol/{runtime.rs,runtime_metadata.rs,session_title.rs}`
- `crates/runner-daemon/src/runtimes/{mod.rs,status.rs,custom_flags.rs}`
- `crates/runner-daemon/src/session/{state/mod.rs,manager/capture.rs,manager/output.rs,manager/spawn_spec.rs,manager/resume.rs}`
- `crates/runner-app/src/{runtime_ui.rs,surfaces/settings/agents/hooks.rs,surfaces/settings/agents/presentation.rs,surfaces/mission_workspace/terminal_pane.rs}`
- `docs/arch/runtime-integration.md`

## Deliverables and boundaries

Implement Phases 1–3 of `docs/features/1527-generic-runtime-adapter.md`:

1. **`runner-core`:** Add `protocol/runtime_declarative.rs` (`DeclarativeRuntimeSpec`, `FirstTurnDelivery`, `SystemPromptDelivery`, `ResumeStrategy`, `Osc7501Policy`, `declarative_spec(Runtime)`). Add `#[serde(default = "default_true")] pub supports_resume: bool` and `#[serde(default)] pub generic_baseline: bool` to `RuntimeCapabilities` (backwards-compatible). Route `Runtime::display_name`, `command`, `managed_skill_root`, `catalog_for`, `permissions`, and `session_title::decoration` through `declarative_spec` fallback.
2. **`runner-daemon`:**
   - Implement `GenericAdapter` in `runtimes/generic.rs` and static registration in `runtimes/mod.rs`.
   - Extend `PromptChannels` / `LaunchContext` for `SystemPromptDelivery::{None, FileFlag, InlineFlag}` (argv-size and Windows batch-shim fallback to `first_turn`, aligned with #1602).
   - Add `ResumeContext` + default `RuntimeAdapter::resume_plan_in` and `ProbeContext.app_data_dir`; implement `ResumeStrategy::{None, SessionId, SessionFile}` with flat-filename traversal guards, `prepare_capture` dir creation, existence probe, and `remove_capture` / `cleanup_capture` sweep.
   - Ungate `pending_first_turn` (`capture.rs`, `output.rs`) to cross-platform `FirstTurnDelivery::PtyPaste` across `direct_spawn.rs`, `mission_spawn.rs`, and `resume.rs`, with non-OSC turn confirmation while preserving Windows `.cmd` shim unwrapping and `windows_batch.rs`.
   - Replace `program_status_root_app: Option<&'static str>` with `ProgramStatusRootFilter::{Any, Fixed(&'static str), LatchFirst}` in `runtimes/status.rs` and `session/state/mod.rs` (latch first root non-`Clear` `app`, ignore child `id=` for root/unread/delivery, keep latch across `Clear`, reset on respawn, silence fallback when no OSC arrives).
   - Generalize `spawn_spec::command_lines` and `custom_flags::reserved_flags` (synthesizing placeholder model/effort samples when static lists are empty).
3. **`runner-app` & `docs/`:** Derive Settings → Agents zero-hooks card (`agents/hooks.rs`), custom-flags placeholder (`agents/presentation.rs`), and fallback presentation (`runtime_ui.rs`) from `declarative_spec`. Update mission stopped/paused overlay copy (`mission_workspace/terminal_pane.rs`) + EN / `zh-hans` i18n for non-resumable slots. Update `docs/arch/runtime-integration.md` (2 user-facing tiers + dedicated vs. generic baseline contract).

**Non-goals:** No Devin (#1545), oh-my-pi (#1605), or Qoder (#1606) `Runtime` variants in this PR; no user-defined custom agent UI or `Runtime` enum removal; no OSC 7577; no generic folder-trust seeding; no drift in the 9 shipped runtimes or existing catalog goldens; no DB migration.

## Validation and handoffs

- **`coder`:** Add unit, replay, and app tests covering every matrix row in `docs/features/1527-generic-runtime-adapter.md#verification` via test-only `DeclarativeRuntimeSpec` fixtures. Run `make verify`, `python3 script/check-guide-translations.py`, `git diff --check`, and loop new async/PTY tests 20× via `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'`.
- **`reviewer`:** Audit `core-review` seams (`PtyPaste` delivery gate, `LatchFirst` transitions, `SessionFile` path safety, `RuntimeCapabilities` compatibility, zero regression on shipped runtimes) and apply `reviewed` on the clean head SHA.
- **`qa`:** Hold `script/qa-lock`, run macOS dev-app checks in `docs/tests/runs/1527-generic-runtime-adapter-mac.md`: (1) shipped first-tier spot-check (Codex / Claude Code / pi launch, resume, OSC 7501 status), and (2) mission stopped-slot and paused overlay rendering in light/dark themes (non-resumable vs. resumable copy). Leave pre-existing dev sessions untouched; archive only QA-created sessions and `/tmp` dirs.

## Authorization

Approved crew: `neon trio` (`coder`, `reviewer`, `qa`), authorized by Jason on 2026-12-06. Commit on `feat/1527-generic-runtime-adapter`, fold this brief and the spec into the implementation commits, push (`--force-with-lease` if rewriting/folding), convert draft PR [#1607](https://github.com/yicheng47/runner/pull/1607) to ready for review (title `feat(runtime): generic declarative runtime adapter for baseline support (#1527)`, body `Fixes #1527`, labels `risk-medium` + `core-review` removing `no-behavior-change`/`risk-low`, plus `reviewed` and `needs-live-test` per status), and drive CI green. Do not merge.
