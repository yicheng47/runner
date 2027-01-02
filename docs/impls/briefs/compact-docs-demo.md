# Demonstrate compact-docs on the active feature index

Jason requested a neon trio demo. Work in the existing branch `docs/compact-docs-demo` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/docs-compact-docs-demo`, based on `origin/main` at `af2aa3513854ba8683c5999d09c5a55d7695040c`. No tracking issue.

## Coder

Use `.agents/skills/compact-docs/SKILL.md` and the archive policy in `docs/README.md`. Demonstrate the audit and an explicitly scoped cleanup. The 52,527-byte `docs/features/README.md` has roughly 47 KB of old release recaps under Active, starting at 0.19.0. Replace that recap block with concise pointers to the roadmap, archived specs and, for the original decisions and historical citations, the recap block at the full base SHA on GitHub. Keep the active spec links, naming guidance, headings, current caveats and archive navigation. Leave all underlying files and release records intact. Do not change issue states or perform a release sweep.

Limit changes to that index and this brief. Record the original and resulting bytes and show a short before/after example in the mission feed and PR. Hand the local commit to reviewer, then the reviewed candidate to qa.

## Review and QA

Reviewer checks the scope, preservation of unique information, historical pointer and navigation. After clean review, qa independently verifies the candidate against the base. Compare active spec link sets, check the pinned history destination and local links, and confirm the diff leaves archives, test evidence and other files untouched. Run the compact-docs audit before and after to identify new findings, the guide translation check for parity and git diff --check against the base. Report the checks, any new findings and size reduction in the feed. Existing unrelated warnings stay outside this demo. Documentation only, no app launch or live product tests.

## Authorization

Jason approved neon trio (coder, reviewer, qa). The crew may commit locally on this branch and, after clean review and QA, push it and open a non-draft PR against main. Follow AGENTS.md for CI and stop before merge. No archive deletion or direct main writes.
