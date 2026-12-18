# Use the theme accent for active connections

Work on `fix/active-route-accent` at `/Users/jason/repos/yicheng47/runner/.worktrees/fix-active-route-accent`, based on `origin/main` at `c602d939`. This is a small follow-up to #1757 and #1760 requested directly, with no new issue.

## Decision

An active Relay link looks idle in gray. In Settings → Remote access, use the existing LAN theme accent for every healthy active connection including Tailscale and Relay. Route labels, Wi-Fi, network and cloud icons identify the transport. The approved change supersedes the old gray and cyan directions in `docs/features/1757-remote-access-polish.md` and the corresponding desktop design `1757-remote-access-polish.pen` (`WOT5R`, `Cns0v`, `IDUEt`, `Yj8LC`). The operator updated the design at `8a4f0cb`. Compare `IDUEt` for all three routes, `Yj8LC` for Runner Light and `A4oKNg` for Relay beside an idle connection.

## Scope

Read AGENTS.md and start in `crates/runner-app/src/surfaces/settings/remote/topology.rs` at `tone`, its edge, arrow, peer and latency consumers and the local route chips. Use theme tokens in dark and light. Match the enabled TS chip to LAN and Relay. Check for other explicit active route colors in Remote access that would contradict the rule. Keep route identity, incoming links without RTT, all directions, labels, layout, idle dotted links, disabled, unpaired, warning and error states intact. Leave routing, configuration, unrelated UI, other repos and design files alone. Update any directly conflicting current feature or guide text.

## Validation and authorization

Jason authorized one Astra coder and a QA role for live checks on 2026-12-18. He waived independent review. Do not add a reviewer or the `reviewed` label.

The coder runs formatting and automated desktop checks per AGENTS.md, then sends the frozen candidate SHA and results directly to QA. Only QA runs the development app, under the QA lock with the isolated same-Mac two-host fixture. In Carbon and Runner Light, verify that healthy LAN, Tailscale and Relay connections share the theme accent on lines, arrows, latency pills and peer details. Verify the route labels and icons, matching enabled TS chip, dim dotted idle links and distinct warnings. Record actual routes, evidence and gaps. If a problem is found, the coder fixes it and sends a new candidate to QA for retesting.

The coder may fold the brief into the implementation commit, push this branch, open a PR against main and follow CI. Apply the frontend and risk labels per AGENTS.md. Record QA results on the PR and keep `needs-live-test` until every selected live check passes. Report the PR URL, head and checks through Runner. Leave the PR open. No merge or release.
