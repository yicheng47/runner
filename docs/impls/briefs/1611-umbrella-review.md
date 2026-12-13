# #1611 Phase 2a — Fix the whole-umbrella review findings

## 1. Starting point

- **Why:** a whole-umbrella review panel (codex `gpt-6.3-astra` lead with an antigravity `gemini-4-neon` reviewer) read the desktop umbrella `feat/1611-remote-control` at `b2d6d24d` before it lands on `main` with the iOS umbrella (runner-ios#128). It requested changes on four confirmed must-fixes. This PR fixes them and the confirmed should-fixes and nits.
- **The findings:** `docs/impls/briefs/1611-umbrella-review-findings.md` is the panel's verified report, verbatim, with `file:line` evidence and the suggested direction for each item. It is the work list. Its path abbreviations: `D` = `crates/runner-daemon/src/remote`, `A` = `crates/runner-app/src/surfaces`, `RC` = `A/remote_client`.
- **Umbrella:** this PR targets `feat/1611-remote-control`, not `main`. It holds four commits on `main`: #1681 fingerprint keying, #1684 link pairing, #1690 LAN route and route UI, #1692 relay PIN.
- **Branch / worktree:** `fix/1611-umbrella-review` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1611-umbrella-review`, from the umbrella at `b2d6d24d`. Work only there, with its own `target/`.
- **Settled decisions still bind:** `docs/impls/remote-control/phase-2a-lan-direct.md`, `docs/features/954-tailscale-remote-access.md` and the four briefs `docs/impls/briefs/1640-*.md` and `1691-relay-pin.md`. Do not re-open them; where a fix seems to need that, `runner ask` first.
- **iOS contract:** read-only in `/Volumes/samsung/repos/yicheng47/runner-ios/.worktrees/fix-111-umbrella-review` or via `git -C /Volumes/samsung/repos/yicheng47/runner-ios show origin/feat/111-remote-control:<path>`. The panel found the wire compatible; keep it that way (framing, prologues, `0x03`/`0x08`, reply/finish, Welcome, closing reasons).

## 2. Outcome

Fix, each with a deterministic test where the behavior is testable:

1. **Must-fix 1–4:** a closed link window is really dead before the UI says Closed (pair_device mark_closed vs daemon closure); disabling the last LAN route invalidates pending trust exactly as explicit Close does; the host bounds direct-channel silence after Hello with a heartbeat and releases stale adapters, permits, connected status and terminal ownership; a seamless route switch re-follows open mission feeds and fetches missed history once per replacement channel.
2. **Should-fix 5–17,** all marked Confirmed: signed-out Switch computer dials and filters targets by direct endpoint; pairing after a LAN-only host is forgotten from another window; stop on verified `wrongPin` instead of burning a second attempt on relay; origin-scoped numeric relay IDs and aliases; LAN activation after identity/trust restore, with retired upgrades and a bounded handoff; relay Retry-After tracked across dials and probes with independent LAN recovery; probe-vs-edit race; launcher-history merge by entry key with both surviving reload; Docker bridge names filtered; stale QR/link endpoints refreshed or retired; CLI pairing output from `available_routes` and the shared parser; the SQLite write moved off the route worker; the deleted 0.21 PIN assertions restored against the new surfaces.
3. **Plausible 6b** (retry after a targeted submission forgot the last local row): add a test; fix only if it reproduces.
4. **Nits,** including the rejected #7's mapping cleanup: `last_seen_at` persistence, the LAN/relay status subtitle in both locales, and every docs correction listed (EN and zh-CN guides, the 954 spec, `docs/tech/remote-control.md`, stale test wording, port labels).

Keep fixes proportional: no new subsystems, and no refactors beyond what a finding needs. Skip anything the findings mark Rejected.

## 3. Deliverables

- **Implementation and tests** as above. Tests that wait on real background work use `h.wait(…)`, never fixed sleeps.
- **Stress loop:** new or changed tests that wait on real background work run 20 times with `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'`, and the handoff states the count.
- **Docs:** the nit corrections, plus a short "Umbrella review fixes" section in `docs/impls/remote-control/phase-2a-lan-direct.md`.
- **Shell:** run git, cargo and `gh` without a pager (`GIT_PAGER=cat`, `--no-pager`, `| cat`).

## 4. Validation and handoffs

- **`@coder`:** run the targeted crate tests, `make verify` and `git diff --check`, and don't launch the app. Hand the candidate SHA to `@reviewer` before pushing.
- **`@reviewer`:** check the candidate against the findings file item by item and say for each whether it is closed, besides the usual correctness, fit and risk. Hold the line on iOS wire compatibility, 0.21 trust/identity loadability, secret handling and race-free tests. On a clean review, hand the candidate to `@qa`.
- **`@qa`:** take `script/qa-lock acquire --timeout 540`, run on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos), and record the results in `docs/tests/runs/1611-umbrella-review-mac.md`. Never use or copy `/Applications/Runner.app`. Keep PINs, links and QR codes out of the evidence. Where the fixture cannot produce a condition (interface loss, a withheld EOF), say so, point at the deterministic test that covers it, and mark that check Skipped with the reason. Checks, each with its reason:
  1. **Link window lifecycle (must-fix 1, should-fix 14):** open a LAN-only link, lose the listener, choose Done, restore the endpoint and confirm the copied link fails before expiry; change the port from a second window and confirm the stale QR/link is refreshed or retired.
  2. **Signed-out selection and history (should-fix 5, 6, 12):** cold-start signed out, open a paired LAN peer through Switch computer, and confirm merged launcher history; a relay-only peer stays out of switch targets after refresh; forget a LAN peer from a second window and pair again from the original window with an expired, then a fresh link.
  3. **Route switches (must-fix 3, 4):** keep a mission feed and a scrolled, controlled terminal open across LAN → relay → LAN; append during and after both switches and confirm once-only catch-up, typing, scroll and old-route cleanup.

  Remove `needs-live-test` only when every check passes or is Skipped with deterministic coverage on the reviewed head.

## 5. Authorization

Jason approved the `neon trio` (`coder`, `reviewer`, `qa`) for this fix pass on 2026-12-13. Commit and push `fix/1611-umbrella-review`. Open a non-draft PR against `feat/1611-remote-control` with `Refs #1611`, labelled `risk-high` and `needs-live-test`; the workflow adds `core-review`.

Before opening it, fold everything into one clean commit, `fix(remote): address the whole-umbrella review (#1611)`, including this brief, the findings file and the QA record, with no `fixup!` commits. Do not merge.
