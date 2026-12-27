# #1876 · Keep a file link’s line number separate from the next output row

Neon trio works in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1876-terminal-link-location` on `fix/1876-terminal-link-location`, based on `origin/main` at `fba8a2191f8d61ee7729e8c3bc7da0e5468e0cc1`. This change addresses [#1876, finding 6](https://github.com/yicheng47/runner/issues/1876) only. The other findings remain open.

## Reproduction and scope

With a real 24-line `alpha.txt`, run `printf '%s\n' './alpha.txt:12' '34'` in its directory. Command-click wrongly lands on line 24. Replacing the second row with `END` correctly lands on line 12. The [earlier #1852 run](../../tests/runs/1852-local-tab-writes-mac.md) also underlined the leading digits in `46 145` from `stty size` after `src/alpha.txt:12`. The bug affects hover and the parsed target before the viewer clamps the line.

Start with the file-link path in `crates/runner-terminal/src/terminal/links.rs`, including the longest-first search and `build_hard_wrapped_candidates`. Inspect both the whole-row and leading-fragment joins. A complete line or column suffix must keep its value across a hard break followed by independent digits. A pointer on those digits must not select the preceding link. Keep real soft wraps, multi-row paths, explicitly introduced suffixes such as `src/lib.rs` followed by `:42`, adjacent paths, prefixed paths, OSC 8 and URL behavior, and existing probes and row bounds intact. See [#1452](https://github.com/yicheng47/runner/blob/v0.20.4/docs/features/1452-terminal-file-link-detection.md). Keep this local to file-link resolution. Avoid viewer workarounds, global bans on numeric path fragments and unrelated changes to terminal selection.

## Verification

- Reproduce in deterministic tests first. Use explicit hard breaks and real scratch targets to cover both numeric examples. Assert the exact file, line, column and hit range from both rows, including a completed line and column. Keep positive soft-wrap and true hard-wrap controls and existing prefix and probe-limit tests. The lab fixture must distinguish the parsed location from viewer clamping.
- Run `cargo test --locked -p runner-terminal`, applicable Clippy, formatting and guide translation checks. Follow AGENTS.md for changed tests involving real background work. Update the affected regression cases and both languages of the relevant guide for the visible behavior.
- After clean review, QA runs the scoped parts of [TERM-LINK-03](../../tests/regression/terminal.md) and [WS-FILES-13](../../tests/regression/workspace.md) on the reviewed macOS development candidate. Verify hover bounds and actual preview line 12 in both numeric cases above, the nonnumeric control, and a narrow genuine wrap with a separate explicit location. Check a second line or column target to catch a stale preview and verify adjacent paths stay independent. Use only owned shell fixtures and the QA lock. Record the candidate, evidence and any retries in `docs/tests/runs/1876-terminal-link-location-mac.md`.

## Authorization

The approved Neon trio (coder, reviewer and QA) may implement the fix, commit and push the branch, and open a PR against `main`. Use `Refs #1876` because the tracker covers six other findings.
