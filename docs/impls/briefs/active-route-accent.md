# Use the theme accent for active connections

Work on `fix/active-route-accent` at `/Users/jason/repos/yicheng47/runner/.worktrees/fix-active-route-accent`, based on `origin/main` at `c602d939`. This is a small follow-up to #1757 and #1760 requested directly, with no new issue.

## Decision

An active Relay link looks idle in gray. In Settings → Remote access, use the existing LAN theme accent for every healthy active connection including Tailscale and Relay. Route labels, Wi-Fi, network and cloud icons identify the transport. The approved change supersedes the old gray and cyan directions in `docs/features/1757-remote-access-polish.md` and the corresponding desktop design `1757-remote-access-polish.pen` (`WOT5R`, `Cns0v`, `IDUEt`, `Yj8LC`). The operator is updating Pencil separately.

## Scope

Read AGENTS.md and start in `crates/runner-app/src/surfaces/settings/remote/topology.rs` at `tone`, its edge, arrow, peer and latency consumers and the local route chips. Use theme tokens in dark and light. Match the enabled TS chip to LAN and Relay. Check for other explicit active route colors in Remote access that would contradict the rule. Keep route identity, incoming links without RTT, all directions, labels, layout, idle dotted links, disabled, unpaired, warning and error states intact. Leave routing, configuration, unrelated UI, other repos and design files alone. Update any directly conflicting current feature or guide text.

## Validation and authorization

Run formatting and focused automated desktop checks per AGENTS.md. Report results and any gaps. Jason requested exactly one Astra coder. No other agents, independent review or live app runs in this mission. Open the PR with `needs-live-test` for pending live checks of active LAN, Tailscale and Relay, idle and warning states in dark and light. Apply frontend and risk labels per repo rules. Do not mark it reviewed.

Authorized to fold the brief into the implementation commit, push this branch, open a PR against main, and follow CI. Report the PR URL, head and checks through Runner. Leave it open. No merge or release.
