# #1933 — Resume a chat when restoring it from Archived

Work on Mac Studio in `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1933-resume-restored-chat`, branch `feat/1933-resume-restored-chat`, based on `origin/main` at `4c335bb8459a5995334490f90a42fd6221c4c1b8`.

## Outcome

Implement [#1933](https://github.com/yicheng47/runner/issues/1933) per [the spec](../../features/1933-resume-restored-chat.md). Today Restore only unarchives the chat and refreshes the store. A user whose Active view hides stopped chats has to find it in Projects. Restore should resume the same conversation once and let the user continue from Active with existing filters.

## Work and handoff

- Coder, start with `restore_with_options` in `crates/runner-app/src/surfaces/settings/archived.rs` and the resume flow in `crates/runner-app/src/surfaces/chat/attachment.rs`. Keep this scoped to the desktop chat action. Preserve worktree recovery, mission restore and CLI unarchive semantics. Update First chat in English and Chinese. Cover the spec's dispatch and recovery cases, run runner-app tests and workspace Clippy, and send the candidate SHA and results to the reviewer.
- Reviewer, check that only a successful chat restore triggers resume, the original conversation survives, and a resume failure leaves the restored chat available for retry. Identify the reviewed SHA and live checks for QA.
- QA, on the reviewed candidate run the spec's Active view and history check using an owned development chat. Verify the failed-resume recovery case as described in the spec. Record checks, evidence and any gaps in `docs/tests/runs/1933-resume-restored-chat-mac.md`. Report the verdict to the coder.
- Include the reviewed commit, QA evidence, CI results and PR link in the handoff. Use `Fixes #1933` in the PR.

## Authorization

Jason approved the three-agent neon trio on Mac Studio to implement, review and live-test this change, commit and push on the issue branch, and open a PR against `main`.
