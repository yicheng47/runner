# #1216 · Deliver now for linked chats and mission inboxes

Jason approved the revised design and requested the local `astra-trio`. Implement the waiting indicator and **Deliver now** on the existing [draft PR #1703](https://github.com/yicheng47/runner/pull/1703), branch `feat/1216-pane-delivery` in `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1216-pane-delivery`. The published starting head is `60899a88`. Keep this checkout and PR. No second branch, PR or mission.

## Outcome

Follow [the spec](../../features/1216-pane-delivery.md) for behavior, scope, guide pages and live checks. Use `runner/desktop/specs/1216-pane-delivery.pen` in the private design repo at `3ccbbfb`. The two PNGs in `~/repos/yeelinks/yeelinks_design/runner/desktop/specs/exports/1216-pane-delivery/` show boards `ICKt9` and `nN03A`. Use the current actions in linked chat `w0MO2` and mission member `Z3PhA`.

- A linked review report waited silently behind an inferred draft. Surface actionable holds in the receiving pane, including when it opens mid-hold. Reuse the mission indicator. Account for replacement, unlinking, stale reports, multiple missions, reconnects and the independent inbox unread count.
- Replace the mission button’s direct Return and delayed reset. In both surfaces **Deliver now** requests one ordinary delivery attempt for the displayed item with only the inferred draft hold bypassed. Keep the tooltip warning that normal terminal submission may include a real draft. No standalone Enter, persistent override, tracker reset, duplicate notice, implicit acknowledgement or new shortcut.
- Validate the target and input at reservation. Preserve native draft signals, active composition, typing and approval guards, existing report idle and inbox mid-turn policies, submission confirmation and retry rules. Reject stale and concurrent clicks. Show no action on an already unsubmitted notice.
- Keep scope to this part of #1216. Leave the heuristic algorithm, stall timer, CLI visibility, per-runtime transports and future direct messaging separate. Localize and update the guide pages in both languages per spec.

## Verification and handoff

Follow AGENTS.md and the crew pipeline. The coder implements and runs relevant terminal, daemon and app checks, workspace Clippy and formatting. Check exact terminal writes, failure paths, new input and stale item races. Apply the repo’s 20-run nextest rule where required. Hand a frozen local candidate to the reviewer, then hand the clean reviewed candidate to QA. Only QA launches the development app under the QA lock. Run the spec’s focused live checks on this Mac using owned test sessions, including both surfaces, stale and genuine disposable drafts, approval and composition safety, ignored submission, counts, pane isolation, reconnect and narrow, wide and light layouts. Record candidate, evidence, verdicts and any blocked checks in `docs/tests/runs/1216-pane-delivery-mac.md`. Route fixes back through review and affected checks.

## Authorization

PR mode is authorized on #1703. The coder may commit, fold this brief into the implementation, push the reviewed work after QA and update that PR against main. Replace the docs-only title, description and labels to reflect implementation, risk, core review and live QA status. Keep `Refs #1216` because the tracker has additional work. Drive CI green and report the PR head, review, QA and CI results via Runner. Leave the PR open for Jason. No merge, release or cleanup.
