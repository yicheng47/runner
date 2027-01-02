# Consolidate redundant Rust unit tests

Work on `test/prune-redundant-unit-tests` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/test-prune-redundant-unit-tests`, based on `origin/main` at `2e9df0a3015860e1381a6d31065edb72a9059df8`. Read AGENTS.md first.

Jason requested removal of redundant unit tests. Reduce repeated setup and duplicate assertions while keeping every distinct input, branch, failure mode and platform covered. Limit edits to test code and this brief. No production or integration changes, test filtering, new frameworks, or quota for deletions.

## Candidate groups from the audit

- `crates/runner-daemon/src/ops/crew.rs` — `update_preserves_unset_fields` and `update_outer_none_preserves_existing_addendum` both rename a crew while omitting its existing addendum, then check both fields. Keep one clear test. Preserve the separate explicit-clear case.
- `crates/runner-daemon/src/ops/mission/tests.rs` — `start_records_bypass_permissions` checks the opening signal and bypass value already asserted by `start_writes_one_opening_event_and_sidecar`. Both use the same unconditional payload in `ops/mission.rs`. Preserve the projectless case in `read_events_returns_appended_in_order`, which already reads the same single event for an unfiled mission with no goal. Keep its typed signal check, and keep the raw log checks on the project-bound path.
- `crates/runner-app/src/updater/{linux,windows}.rs` — `each_release_channel_reads_its_own_release` and `release_channels_keep_nightly_and_production_addresses_separate` have identical bodies and import the same parent helper. Move one complete assertion set into the shared `updater.rs` test module where it runs on both platforms and macOS. Keep all channel cases including None, and platform-specific update behavior.
- `crates/runner-app/src/assets.rs` — 11 SVG presence-only tests between `connection_error_icons_are_registered` and `template_icons_are_registered` make 37 checks of 36 unique paths (shield.svg twice). One simple loop can preserve all 36 with the failing path in diagnostics. Keep content, geometry, negative, color and theme checks separate.
- `crates/runner-daemon/src/ops/role/tests.rs` — `create_applies_claude_code_bypass_flag_by_default` is covered by the identical empty-args Claude creation and full argv assertion at the start of `update_runtime_switch_strips_prior_bypass_flags`. Keep the latter. `create_applies_codex_bypass_flags_by_default` repeats the creation in `update_skip_approval_toggle_round_trips_for_codex`. Only fold it in if the full exact argv assertion replaces the weaker initial contains check at creation, before any update. Keep the separate default-mode creation and all round-trip checks.

## Additional findings from the second pass

These are specific opportunities to remove repeated work. Where the cases differ, keep the inputs and outcomes discoverable and consolidate only when the result is shorter and equally diagnostic.

- In the same mission tests, `stop_marks_completed_and_appends_event`, `stop_sets_archived_at_alongside_status` and `stop_rejects_already_stopped_mission` set up the same mission. Check completed status, both timestamps present and equal, log count, terminal event type and sender, then the second stop's precise error on that fixture. Preserve concurrent stop, restore, and legacy cases separately.
- In `runner-daemon/src/runtimes/codex/terminal.rs`, the first three observations in `codex_title_authority_does_not_survive_a_new_runtime` match the opening sequence of `codex_title_hint_requires_recorded_activity_frames_and_matching_rest`. Keep the fresh-instance check immediately after that sequence, preserving the reset boundary.
- In `runtimes/codex/capture.rs`, both `scan_paths_with_marker_*` cases build the same two files. Check no match and marker source before appending the marker, then the exact selected candidate and source after. In `runtimes/pi/tests.rs`, reuse the default-directory fixture to check successful lookup without overrides, then refusal to fall back with an explicitly empty agent directory. Keep the other precedence cases.
- In `runner-daemon/src/session/manager/tests/terminal_size.rs`, `mission_registration_defaults_to_80x24_when_unsized` repeats registration in `unhinted_mission_start_still_forks_at_default`. The resolver returns None and the same source here. Preserve the check of pending.spec.initial_size before completion, and the forked size afterwards. Keep caller-supplied, hint and resize timing paths separate.
- In `runner-core/src/event_log/log.rs`, the three `read_from_lossy_skips_*` tests have the same good/bad/good sequence. Consider a short named-case loop with fresh logs, keeping non-UTF8, malformed JSON and invalid ULID bytes, the specific ULID diagnostic, both good IDs in order, one skip, offset progress and empty resume. Keep separate if this obscures the regression or requires a framework.
- In daemon `runtimes/tests.rs`, the same Pi inference runs four times inside a mode loop. Check it once outside. Default Pi already occurs in the mode sweep. The exact Codex role bypass argv assertion appears in both the role and mission mappings. Keep that check in the role mapping and keep the different mission sandbox assertion. In app `surfaces/panes/tests.rs`, the same immutable both_off Mission availability assertion is adjacent twice.

Do a further focused search in the touched modules for similarly provable redundancy. Verify each against the current base. Keep any candidate that turns out to protect a different scenario. Identical names, similar code or a missing inline assert are insufficient evidence. Avoid unrelated cleanups, especially distinct runtime, platform, timeout and restart cases.

## Review and checks

Before testing, identify the affected cases and why each check covers them. Run the affected daemon modules, core event-log tests and app library assets, panes and updater tests with locked cargo test, then formatting and applicable lint checks. Apply AGENTS.md stress rules where changed tests wait on real background work. Verify unique asset paths and shared updater test discovery. Use platform CI for target-specific coverage. Test-only change, no live app checks. The reviewer should compare each removed check to its survivor and check cfg gates and references. Report the mapping, reductions, retained exceptions and results in the PR.

## Authorization

The neon duo (coder and reviewer) may commit, push and open a non-draft PR against main for this test-only cleanup.
