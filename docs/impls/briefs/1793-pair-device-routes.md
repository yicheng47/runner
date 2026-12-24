# #1793 — Pairing guidance and incoming route switches

Work on Mac Studio in `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1793-pair-device-routes` on `fix/1793-pair-device-routes`, based on `0557f52`. Use this worktree's own target directory.

Implement [#1793](https://github.com/yicheng47/runner/issues/1793) according to [the approved spec](../../features/1793-pair-device-routes.md). Use `runner/desktop/specs/1793-pair-device-routes.pen` at `a4c94ce` in `yeelinks_design`, frames `x13NRG`, `I1FKV`, `zuHEt` and the right column of `QYJmu`. The settled design puts the persistent all-off hint under **Pair a device**, uses switches for LAN and Tailscale and a **Sign in** button for relay. Keep the existing eligibility, pairing flow and outbound behavior.

- Coder implements the settings UI, both languages, guides and focused tests. Run the spec's automated checks and hand the candidate commit to the reviewer.
- Reviewer checks the diff against the spec, especially the distinction between all off, busy and an enabled listener with a problem. Give QA the reviewed commit and selected live checks after clean review.
- QA follows the spec's targeted Mac checks using the shared QA lock and isolated development fixture. Record evidence in `docs/tests/runs/1793-pair-device-routes-mac.md` and return failures to the coder for review and retest.

Jason approved neon trio to commit, push and open a non-draft PR against `main` after clean review and QA. Fold the brief into the implementation history. Include `Fixes #1793`, apply the repository's review and risk labels, drive CI green and stop for Jason before merge.
