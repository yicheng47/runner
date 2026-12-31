# Resume a chat when restoring it from Archived

Tracking issue [#1933](https://github.com/yicheng47/runner/issues/1933).

## Motivation

When **Active** hides stopped sessions, restoring a chat removes it from **Settings → Archived** without bringing it back into view. The user has to switch to **Projects**, find the chat and click **Resume**.

## Scope

- A successful **Restore** of an archived direct chat automatically resumes that session once, using its existing ID and saved conversation. This includes a successful restore after accepting the existing worktree fallback.
- The resumed chat appears under the usual sidebar filters. Keep the user's sidebar view and filters intact. No new controls or settings are needed.
- A failed or cancelled restore must never launch an agent. If restore succeeds but resume fails, keep the chat unarchived and surface the resume error so the user can retry. Preserve normal resume eligibility and recovery behavior.
- Leave archived previews, mission restore, CLI unarchive and startup recovery unchanged.

## Implementation phases

1. Connect the desktop **Restore** action in `crates/runner-app/src/surfaces/settings/archived.rs` to the existing resume behavior after successful chat unarchive. Keep the two outcomes distinct and refresh the restored chat even if resume fails.
2. Cover success, failure and cancellation with focused tests. Update [First chat](../guide/getting-started/first-chat.md) and its [Chinese translation](../guide/zh-CN/getting-started/first-chat.md) to describe what Restore does.

## Verification

- In the development app, use **Active** with running sessions visible and stopped sessions hidden. Archive a project chat that knows a unique marker. Restore it from **Settings → Archived** and return to **Active**. Verify the chat appears once without changing views, filters or clicking **Resume**. Confirm the same Runner session ID, saved conversation and marker recall. Adapt the restore portion of [RT-NAV-11](../tests/regression/runtimes.md) to exercise automatic resume.
- Verify that a failed resume leaves the chat restored with a visible error and a working retry once the cause is resolved. Use a controlled failure in an app test if a live failure would require altering the user's agent configuration.
- In automated tests, cover ordering and single dispatch, unsuccessful restore and cancelled fallback, successful worktree fallback, and mission restore without a chat resume.
