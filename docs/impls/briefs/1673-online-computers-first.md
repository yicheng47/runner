# #1673 — Online computers first

Work in `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1673-online-computers-first` on the existing `feat/1673-online-computers-first` branch, based on `origin/main` at `69383405`. See [#1673](https://github.com/yicheng47/runner/issues/1673) and the [signed-off spec](../../features/1673-online-computers-first.md). Use **A · One list** in `runner/desktop/specs/1673-online-computers-first.pen` (frame `fs30S`, private `yeelinks_design` checkout). The spec governs behavior.

## Scope

Offline rows can precede online destinations. Change the shared `RemoteClient::ordered_picker_computers` in `crates/runner-app/src/surfaces/remote_client/picker.rs`. Keep this computer first, then online and offline peers in stable order. Use reported online status, independent of pairing. A saved address alone permits a direct attempt without proving a live connection. Preserve search ranking, selection by computer identity, actions, labels, Settings order and connection behavior. Update the English and Simplified Chinese remote access guides.

## Handoffs

- Coder, cover interleaved rows, stable order within both groups and the local row. Include an online unpaired peer and a saved direct endpoint with no live connection. Run the native UI checks in AGENTS.md.
- Reviewer, check the shared order and confirm that the current checkmark, highlighted destination and direct fallback stay attached to the correct computers through refresh.
- QA, verify the reviewed candidate on the [same-Mac relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos). Exercise only the Switch computer portion of WS-PALETTE-03 and its sidebar equivalent. Compare both lists, the local row, online before offline, the current checkmark and the Settings entry. Change the disposable host’s availability with the palette open and verify selection survives refresh and Return targets the intended computer. Use only fixture-owned devices for actions. Record screenshots, verdict and any coverage gaps in `docs/tests/runs/1673-online-computers-first-mac.md`.

## Authorization

Jason approved Runner’s `astra-trio` (coder, reviewer, QA) to implement #1673, commit locally, review and run live QA. After clean review and QA’s verdict, the crew may push the branch and open a PR against `main` with `Fixes #1673`. Leave the PR open for Jason.
