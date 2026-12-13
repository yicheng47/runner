# #1691 PR E — Keep PIN pairing on Runner relay

## 1. Starting point

- **Issue:** [#1691](https://github.com/yicheng47/runner/issues/1691) is the spec for this PR: its Why, Behavior, Compatibility and checks are binding. It is part of Phase 2 (#1611, under #954). This PR is the desktop side; the iPhone side follows in runner-ios#111, so link it with `Refs #1691`.
- **Umbrella:** E targets `feat/1611-remote-control`, not `main`. B (#1681), C (#1684, link pairing, PIN removed) and D (#1690, LAN route, Routes card) are merged there.
- **Branch / worktree:** `feat/1691-relay-pin` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1691-relay-pin`, from the umbrella at `f7da7964`. Work only there, with its own `target/`.
- **The 0.21 PIN flow is the reference:** it is still on `main` because the umbrella hasn't landed. Read it with `git show origin/main:<path>`:
  - the PIN handling in `crates/runner-daemon/src/remote/{channels,trust,store,machine}.rs` and its `channels/tests.rs`;
  - `crates/runner-core/src/companion/channel/{handshake,mod}.rs` (`Reject::WrongPin` / `PinLocked`, the CPace opener);
  - `crates/runner-app/src/surfaces/settings/remote/pin.rs` and its tests;
  - `RemoteCommand::Pin` in `crates/runner-cli/src/remote.rs`;
  - the PIN requests in `crates/runner-core/src/protocol/api.rs`.

  `git show 3122758c^1..3122758c^2 --stat` lists what C removed.

## 2. Outcome

A computer signed in to the same account can pair over the relay with the host's six-digit PIN, as in 0.21. The QR code and link stay as C and D made them.

- **Host and relay.**
  - Restore the 0.21 relay PIN exchange: CPace with the PIN, the five-failure lock in `remote-trust.json`, local unlock, and one attempt per submission. Configured PINs, the lock state and pairings survive upgrades.
  - Changing the PIN neither unlocks nor disconnects. The PIN never leaves the machine or reaches a log.
  - PIN pairing is **relay only**. The direct listener refuses a PIN attempt before any CPace work, while link pairing keeps working on every route.
- **Telling link from PIN (the core design point).** Today a link and a 0.21 PIN attempt open the handshake identically. Keep the 0.21 opener byte for byte as **PIN**, so 0.21 clients and hosts still pair. Give link pairing a distinguishable, additive opener on every route:
  - The host never tries both secrets.
  - A failed link attempt counts against the window's burn, never the PIN lock, and a wrong PIN never against the window.
  - A closed window doesn't block a relay PIN, and a locked PIN leaves link pairing usable.
  - Write the chosen encoding into the plan and spec, since runner-ios#111 implements the same.
- **Client.** **Pair with PIN** on a same-account computer that isn't paired yet:
  - it always uses the authenticated relay, even when a LAN address is known, overriding D's route order for this attempt;
  - it creates the same per-device trust record as a link, so saved keys reconnect over any enabled route and revocation works across routes.
- **Desktop UI.**
  - The Runner relay block in D's Routes card gets: **Set PIN** (finish setup), **Change PIN**, and **Unlock** with its warning.
  - After sign-in completes without a PIN, **Set PIN** opens. **Cancel** leaves Finish setup in place.
  - Keep the weak-PIN warning, and don't add a Remove PIN action.
  - The **Pair with PIN** dialog has the six digit fields, the host's fingerprint, the incorrect-PIN and locked states, and **Use pairing link**.
- **CLI.** Restore `runner remote pin` with its 0.21 behaviour and `login_allowed`-style guards. Regenerate the reference with `make guide-cli`.

**Design.** Exported PNGs are in this worktree's ignored `target/design-ref/`, from `runner/desktop/specs/954-tailscale-remote-access.pen` at design commit `c448fa8`:

- `ga5Zo.png`: the page with the relay PIN, and **Pair with PIN** on a discovered computer.
- `Agrxk.png`: the Runner relay block.
- `nHbpk.png`: the host states (no PIN, PIN set, locked).
- `bdjvu.png`: Set and Change PIN, confirmation and weak PIN.
- `mnaOC.png`: Pair with PIN, incorrect PIN, locked.

Match them with existing tokens. Tailscale content is Phase 2b, so leave it out as D did. Don't open the `.pen` files. If a state isn't drawn, ask Jason through `runner ask`.

Non-goals: Tailscale, iPhone changes, any change to link pairing beyond its new opener, and a Remove PIN action.

## 3. Deliverables

- **Implementation:** the Behavior and Compatibility sections of #1691.
- **Tests:** old fixtures load (an identity with a `pin`, a trust file with `failed_pins` / `pin_locked`). The 0.21 opener pairs with the PIN, and a link opener pairs with the window. The two failure counters are independent. Direct PIN attempts are refused before CPace. The relay is forced for PIN pairing. Changing the PIN while locked stays locked.
- **Stress loop:** new tests that wait on real background work run 20 times with `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'`, and the handoff states the count.
- **Docs:** update `docs/features/954-tailscale-remote-access.md` (the pairing decision), add a PR E section to `docs/impls/remote-control/phase-2a-lan-direct.md`, and update the EN and zh-CN `docs/guide/guides/remote-access.md`.
- **Shell:** run git, cargo and `gh` without a pager (`GIT_PAGER=cat`, `--no-pager`, `| cat`).

## 4. Validation and handoffs

- **`@coder`:** run the targeted crate tests, `make verify` and `git diff --check`, and don't launch the app. Hand the candidate SHA to `@reviewer` before pushing.
- **`@reviewer`:** besides correctness, check:
  - 0.21 wire compatibility in both directions;
  - that the host never tries both secrets;
  - counter independence;
  - that direct PIN attempts are refused pre-CPace;
  - that the PIN is never logged, sent to the service, or shown in `Debug`;
  - that trust and identity files stay 0.21-loadable;
  - that PIN pairing can't silently fall back to LAN.

  On a clean review, hand the candidate to `@qa`.
- **`@qa`:** take `script/qa-lock acquire --timeout 540`, run on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos), and record the results in `docs/tests/runs/1691-relay-pin-mac.md`. Build `origin/main` debug (0.21 PIN) in a throwaway worktree for the old-version checks, and remove it afterwards. Never use or copy `/Applications/Runner.app`. Keep PINs, links and QR codes out of the evidence. Run #1691's three check groups, each with its reason:
  1. **Upgrade and setup:** a `main` host with a PIN and one without; the sign-in prompt, cancelling, and finishing later; old and new clients against a host with a PIN; saved pairings reconnect without prompts.
  2. **Remote PIN pairing:** from a fresh same-account client, with the window closed and then open; a wrong PIN, the lock, changing the PIN while locked, and unlocking on the host. A locked PIN still allows link pairing.
  3. **Routes:** a direct PIN attempt fails; link pairing works on relay and LAN; switching routes keeps the pairing; revoking ends access on every route.

  Remove `needs-live-test` only when all three pass on the reviewed head.

## 5. Authorization

Jason approved driving the rest of Phase 2 with the `neon trio` (`coder`, `reviewer`, `qa`) on 2026-12-13. Commit and push `feat/1691-relay-pin`. Open a non-draft PR against `feat/1611-remote-control` with `Refs #1691` and `Refs #954`, labelled `risk-high` and `needs-live-test`; the workflow adds `core-review`.

Before opening it, fold everything into one clean commit, including the brief and the QA record, with no `fixup!` commits. Do not merge.
