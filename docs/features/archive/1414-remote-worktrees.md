# Git worktrees on a remote computer

[Tracking issue #1414](https://github.com/yicheng47/runner/issues/1414) · [Remote control program](../../impls/remote-control/README.md) · macOS, Windows and Linux

## Motivation

A Mac connected to a Windows host should be able to start a mission on `feat/login`, open a terminal in the same checkout and clean up after the last session. Today **Change** can browse to an existing host folder and **Info** shows its branch. Creating a worktree, removing it or recovering from a deleted branch requires a trip to the host.

[The original worktree design](1213-worktrees.md#remote) limited remote use to display. The [desktop client](../../../crates/runner-app/src/surfaces/front_page/client.rs) drops the worktree choice on remote starts. [Companion](../../../crates/runner-core/src/companion/actions.rs) has no way to send it. Removing the launcher's remote checks alone would let a person choose a branch and start in the original folder.

## Scope

Use the existing desktop controls on a paired computer over any Companion route. Reuse `runner/desktop/specs/1213-worktrees.pen` in `yeelinks_design`, board `A0AUx`, sections 1, 2 and 5, and the existing restore banner. Sidebar and Info keep using the host's optional `Overview` metadata. The host owns Git, path resolution and session records. The existing pairing and access rules apply to every request. No schema change or new screen is needed.

This covers the desktop client and shared protocol. Remote Files, Changes, Settings → Archived, standalone worktree creation, iPhone UI and [remote CLI launch #1537](https://github.com/yicheng47/runner/issues/1537) remain separate. Existing clients can continue to browse host folders and launch as before.

### Choose a checkout

On the full launcher, **Checkout** follows the selected host folder through project changes, **Change**, and the mission goal step. Show it only for a Git checkout on a capable host. Keep empty split panes and non-Git folders unchanged. Reuse local keyboard order, filtering, focus return and inline errors.

- **Existing checkout.** List main, managed and external worktrees with branch or detached commit, status and running occupants. The host preserves the current subfolder when present in the target and otherwise returns its root. Keep a locked project fixed. Otherwise prefer the deepest matching host project, falling back to the main checkout's project for an external worktree.
- **New worktree…** Focus an empty branch field. Offer the host's default base and local and remote refs without fetching. Check the name and base as they change. Show the destination and the local outcome for a new branch, existing branch, already checked out branch or invalid input. Only a new branch uses a base. Disable Start and Enter while empty, invalid, pending or failed.
- **Role directory.** Picking an existing checkout or choosing **New worktree…** explicitly selects the repository, even without **Change**. Skip the [role directory override](../../../crates/runner-app/src/surfaces/start_chat/launcher.rs) for both. A role configured for B must start in the chosen checkout of A. Keep existing role defaults when the user makes no folder or checkout choice.
- **Start once.** For **New worktree…**, a chat, terminal or mission sends the source folder and branch choice together. The host rechecks under the existing worktree lock, reuses a live checkout, checks out an existing branch or creates a branch under `.worktrees/` using the local naming rules. All mission members share the resulting directory. On failure keep the form and explain the error. Never retry in the original folder. If creation succeeded before a launch failure, leave the checkout for reuse.

### Archive and clean up

Use the same options from the sidebar, chat pane, tab archive and mission workspace. Keep ordinary terminal close unchanged. Ask the host which checkouts the proposed archive would empty. For each chat with `withMissions` set, the host resolves its current links from SQLite as [archive does](../../../crates/runner-daemon/src/ops/session.rs). The dialog lists linked missions read-only. Only removal rows have checkboxes.

Exclude exactly the sessions being archived or closed, the affected missions, their members and the drawer shells [mission archive closes](../../../crates/runner-daemon/src/ops/mission.rs), including shells without a mission ID. Count every surviving unarchived session or mission, including stopped ones. Resolve subfolders and aliases on the host. Neither picker badges nor a partial overview can establish that a checkout is unused.

Open an existing confirmation immediately and load rows asynchronously. Where archive normally skips confirmation, await one bounded preview before deciding whether to prompt. Deduplicate repeated clicks. Invalidate stale previews when the target, relevant overview data or connection changes. On the same host, refresh before confirming and preserve unchecked choices for unchanged rows. Cancel on a host switch.

Offer one **Remove worktree** row per eligible linked checkout directly under the main checkout's `.worktrees/`. Check clean rows by default as in #1213. Show dirty rows disabled with the count. Exclude main, external, missing and still occupied checkouts. When status is unknown or the preview fails, allow archive alone. Cancel changes nothing.

Archive first. Only after the complete operation succeeds, send one removal per checked row to the same host. If the actual linked set differs from the preview, the archive only partly succeeds, its reply is lost or the connection changes, skip cleanup. At removal the host rechecks the exact repository, path, expected branch or detached commit, managed location, occupancy and cleanliness under its existing guards. Refuse a changed, locked or otherwise unsafe target. Use Git's normal removal without force and keep the branch. A refusal leaves the archive intact and explains which checkout remains. If a removal reply is lost, refresh before reporting the outcome or trying again.

### Resume after removal

Explicit **Resume** already tries to recreate a missing worktree at the original path when the host finds one surviving branch. Keep this behavior for chats, individual mission members and entire missions. A reconnect or startup must never recreate a removed checkout.

If recreation fails, show the host's reason and **Restore in main checkout**, including the existing Claude history warning. Only a deliberate click retries the same operation with `restoreInMain: true`. Cancel leaves paths unchanged. Under the worktree write lock, refuse relocation if the affected checkout exists again, before invoking `resolve_main_checkout_fallback`, which can otherwise redirect a session away from an existing checkout. Preserve existing subfolders in main.

For a member or mission, claim the affected members before changing paths. Refuse if a sibling is running or resuming. Relocate the mission and members together in one transaction, then resume the requested member or the whole mission. A whole-mission retry bypasses the failed recreation preflight and relocates once at mission level, even with zero members. Keep ordinary local resume behavior unchanged.

## Companion v1 contract

Advertise new action names and field capabilities in [`welcome.features`](../../../crates/runner-daemon/src/companion/mod.rs). Register the actions in `ActionRequest::NAMES` for decoding. Use normal request IDs and camelCase fields. The table groups the [local operations](../../../crates/runner-core/src/protocol/api.rs) by what the client needs.

| Request or feature | Input | Host result |
| --- | --- | --- |
| `worktreeCheckout` | `cwd`, optional `project` | `checkout` in the existing `Checkout` shape and optional `defaultBase` from `worktree_default_base`. Keep this creation base separate from Info's `autoBase` for comparisons. |
| `worktreeList` | `cwd` | `mainCheckout` and `entries` with `path`, `kind`, `managed`, `branch`, `commit`, `locked`, `prunable`, `uncommitted`, `occupants` and host-resolved `launchCwd`. The `occupants` array includes only running sessions. Each has a `kind` of `chat`, `terminal` or `missionSlot`, with `handle` required for a slot. The client localizes the badge or count. |
| `worktreeBranches` | `cwd` | Local refs and refs grouped by remote from `changes_branches`. |
| `worktreeCheck` | `cwd`, `branch`, optional `base` | `newBranch`, `existingBranch`, `alreadyCheckedOut` or `invalid` with the applicable path, base, commit or safe reason. |
| `worktreeStart` | Optional `worktree` containing `branch` and optional `base` on `startChat`, `startShell` and `startMission` | Forward [`WorktreeSpec`](../../../crates/runner-core/src/protocol/worktree.rs) to the existing start operation. Success replies stay unchanged. Existing folder picks use `cwd` alone. |
| `worktreeArchivePreview` | `sessions` with `id` and optional `withMissions` per session (default false), plus directly targeted `missions` IDs | Host-resolved `linkedMissions` IDs and one candidate per checkout with `mainCheckout`, `path`, `branch` or detached `commit`, and `uncommitted` when known. |
| `worktreeRemove` | One candidate's `mainCheckout`, `path` and expected `branch` or detached `commit` | Revalidate through the [host worktree service](../../../crates/runner-daemon/src/files/worktree.rs). Return the removed path or a refusal. |
| `worktreeRestore` | Optional `restoreInMain` on `resume` and `resumeMission` | Defaults to false. Preserve normal success replies. |

**Compatibility.** Require the underlying action and its field capability. Gate the picker on checkout and list, creation on the two additional reads and `worktreeStart`, cleanup on both preview and removal, and fallback on `worktreeRestore`. Omit unused fields. A new host accepts old payloads. With absent or unknown features, hide unsupported controls and keep legacy actions. Recheck capabilities in the [sending route](../../../crates/runner-daemon/src/remote/client/route.rs) before enqueue, since an older host can silently ignore an extra field. If support disappears after a choice, stop and ask for a fresh choice. Never silently drop the option.

**Failures.** Preserve optional typed `worktreeError` from the host through Companion, `ClientError` and the remote desktop completion handlers. Use a `kind` tag and an optional `candidateBranches` array for ambiguity. Whole-mission resume must preserve the typed error alongside `versionGate` when reporting a member failure. Never parse translated text or send raw command output.

- Only `branchGone`, `branchAmbiguous` (with candidate names) and `recreateFailed` on resume offer relocation.
- `checkoutReappeared` dismisses the fallback and refreshes the target for normal resume. `siblingBusy` explains that all members must be stopped and idle. Neither moves any path or retries automatically.
- `invalidInput`, `occupied`, `dirty` and `staleTarget` give distinct safe explanations. Keep unrelated errors and runtime updates unchanged.

**Responsiveness.** Treat host paths as strings, including Windows drive paths. Use host path and case rules without probing the client filesystem or abbreviating against its home directory. Bound host queries with existing deadlines and coalesce pending name checks. Ignore replies for a previous computer, connection, folder, form, input or archive target. Classify the five queries as reads under [route upgrades](https://github.com/yicheng47/runner/blob/v0.22.3/docs/features/1736-safe-route-upgrades.md). Protect starts, archives, removals and resumes as writes. Never replay writes after disconnect.

## Implementation phases

1. Add the Companion types, advertised features, host adapters and mixed-version tests. Reuse the daemon's checkout, launch, removal and recovery services.
2. Route the launcher through the front-page client. Keep local behavior and add remote keyboard, path, error and stale-reply tests.
3. Handle cleanup and recovery in the remote workspace and mission completion paths before they discard the result. Update [Chats and windows](../../guide/guides/chats-and-windows.md), [Missions](../../guide/concepts/missions.md) and [Remote access](../../guide/guides/remote-access.md) in English and Chinese, plus the [protocol walkthrough](../../tech/remote-control.md). Localize new copy in English and Simplified Chinese.

## Verification

Run the affected `runner-core`, `runner-daemon` and `runner-app` tests and workspace Clippy. Cover old and new payloads in both directions, partial capabilities, a downgrade between selection and send, Windows paths on a Unix client, delayed replies and disconnects. Assert that unsupported requests cause no unintended start or deletion. Check localized running badges separately from stopped occupants. Exercise the host service for branch collisions, link changes during confirmation, open mission drawer shells, concurrent occupants and partial archives. For recovery, assert no path changes on a reappeared checkout or busy sibling and check a zero-member mission.

For implementation QA use the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) and an owned Git project under `/tmp`. Adapt these [remote](../../tests/regression/remote.md) and [workspace](../../tests/regression/workspace.md#git-worktrees) cases. Record evidence in `docs/tests/runs/1414-remote-worktrees-mac.md`.

| Cases | What to verify and why |
| --- | --- |
| REMOTE-CHAT-06, REMOTE-MIS-05, WS-WT-01, WS-WT-02 | Launch a chat, terminal and mission with existing and new checkouts. Check a role bound to another repository without using **Change**, invalid input, base selection, keyboard navigation, an external worktree subfolder and a plain folder. Verify the actual host branch, cwd, filing and Info to catch a launch in the wrong checkout. |
| REMOTE-CHAT-04, REMOTE-MIS-02, WS-WT-03 | Archive shared, last, linked and dirty cases. Uncheck a clean row, cancel once, dirty a checkout after preview and check for duplicate writes after reconnect. Verify only the confirmed, still-safe checkout disappears and its branch remains. |
| REMOTE-CHAT-03, WS-WT-04 | Resume a stopped chat, member and mission (including from the sidebar) after removal. Exercise a surviving branch and a gone or ambiguous branch. Verify the warning, cancellation and explicit relocation so recovery never changes folders silently. |
| REMOTE-MIS-04 | This human-assisted check needs an isolated pre-#1414 host build. Verify hidden controls, normal folder launch, archive and resume. Record it as blocked if unavailable. Two candidate builds cannot prove backward compatibility. |
