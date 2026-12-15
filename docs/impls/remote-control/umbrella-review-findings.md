# runner#1682 · Request changes on b2d6d24d

Four confirmed merge blockers. Static review of all four commits, origin/main..HEAD (#1681, #1684, #1690, #1692). No builds, tests, app launches, edits, git writes or PR activity. D = crates/runner-daemon/src/remote, A = crates/runner-app/src/surfaces, RC = A/remote_client. “Both” means lead and reviewer-neon.

## Must-fix

1. Confirmed · lead · A/settings/remote/pair_device.rs:379-387,102-107,352-365 and D/mod.rs:1737-1744,2600-2610. A signed-out LAN host loses its interface and shows “Window closed”. mark_closed discards the link and disarms Done. The daemon only publishes NoNetwork and still has LAN enabled. Restore the same IP within five minutes and the copied link can still grant access. Keep ownership until daemon closure or invalidate the matching window before showing Closed.

2. Confirmed · lead · D/mod.rs:2085,2131-2158,2182 vs :1238-1256 and D/channels.rs:318-373. Turning off the last LAN route closes the secret and clears channels but skips pending-trust invalidation. If PairFinish queued a save just before SetLan(false), the late completion still confirms the device, emits remote/paired and leaves its key trusted after re-enable. Apply the same invalidation as explicit Close before acknowledging disable. Extend D/channels/tests.rs:347 to cover a pending save and reload after LAN shutdown.

3. Confirmed · both · D/direct_listener.rs:307,842-903, D/channels.rs:1334,1354,1148 and crates/runner-daemon/src/companion/{linger.rs:127-138,mod.rs:940-947,1451}. After Hello the host has no direct receive deadline. On silent Wi-Fi loss without EOF, an idle channel can retain a permit, connected status and terminal ownership indefinitely. Relay resume sees the old active claim and takes control only if free. Bound host-side silence with a heartbeat, release stale adapters, and cover a half-open peer alongside clean close at D/channels/tests.rs:3058.

4. Confirmed · lead · D/client/route.rs:3449,3477,2783-2820 and RC/{model.rs:1052-1089,feed.rs:192-202}. Both seamless switches clear mission subscriptions and restore only terminals and overview. Connected → Connected keeps the same access generation, so an open mission feed never follows the replacement channel. Messages silently stop. Re-follow and fetch missed history once per replacement channel using feed.rs:205-282.

## Should-fix

5. Confirmed · both · RC/picker.rs:217-227,298, A/command_palette/mod.rs:859-867, RC/model.rs:556-564,939-955, D/client/{directory.rs:457-465,mod.rs:1202-1222}. Two signed-out selection errors. Lead found that cold paired LAN entries start offline, so Switch computer only refreshes the directory and never dials. Use choose_computer as the picker does. Reviewer-neon found that relay-only entries disappear at sign-out then reappear as selectable on refresh because all local rows lack a live relay ID. Filter switch targets by direct endpoint. Keep saved peers manageable in Settings per D/client/tests.rs:783-788.

6. Confirmed in narrower scope · reviewer-neon · RC/workspace/render.rs:490-496,585, RC/model.rs:1309-1313, RC/pairing.rs:534-550,621-640,972-990. Forgetting a LAN-only host from another window removes its only row. The remaining workspace’s Pair button then just refreshes, or opens the offline gate if an offline row remains. Open link entry and retain fingerprint validation for intentional forget. Downgraded from must-fix because standalone Add computer works and direct-only revocation deliberately produces a neutral error (D/client/route.rs:1260-1272). Plausible · reviewer-neon #2b · RC/pairing.rs:628,973-990. If a targeted link submission forgets the last local row and fails, the retry needs that missing row. The normal LAN-only flow is blocked earlier.

7. Confirmed · lead · D/client/mod.rs:1854-1864, D/client/route.rs:1011-1029, D/channels.rs:1061-1063. A replaced link carrying LAN and relay reaches the same host twice. Even after verifying the fingerprint and receiving wrongPin after PairFinish, the client retries on relay, burning two of five attempts in one submission. Keep pre-verification fallback for stale LAN addresses, stop on verified wrongPin. D/client/tests.rs:796 covers relay only.

8. Confirmed · both · D/client/mod.rs:1470-1475,1237,2114-2124, D/client/directory.rs:443-454, RC/pairing.rs:196-202. Numeric relay IDs collide across services. A foreign-origin LAN link sharing our number is rejected as self. If it matches another account row, merge hides the distinct paired fingerprint. Scope numeric checks and aliases by origin, including retained LAN handles. D/client/tests.rs:6711 clears the list and misses the collision.

9. Confirmed · both · D/mod.rs:943-952,1043-1075,1295-1311,1745-1761 and D/direct_listener.rs:451-455,491,811-825. Reviewer-neon confirmed LAN binds before identity/trust restore. If restore keeps failing, the queue holds 32 upgraded sockets and additional sends can wait indefinitely outside the 10s deadline. Lead also found detached upgrades can be admitted on the old port after rebind. Activate after restore, retire work with its binding, and bound the handoff including queued time.

10. Confirmed · lead · D/client/route.rs:1181-1191,1374-1391,1817,1902-1922,2551-2561. Relay-first 429 followed by LAN failure loses Retry-After. Probes also discard it. In reverse order the relay cooldown blocks even LAN on network or policy change. Track the relay deadline across dials and probes while allowing independent LAN recovery.

11. Confirmed · lead · D/client/route.rs:2913,3064-3074,2628-2632 and D/client/mod.rs:498-504. A successful probe racing a priority or endpoint edit only rechecks that the kind remains enabled. It can displace a now-preferred connection with the old target. Check the exact probed address/context is still higher than the current route before closing it.

12. Confirmed · lead · A/start_chat/launcher_model.rs:32-61,421-435. or_insert drops an entire legacy role/crew vector when two numeric IDs or new and old keys share a fingerprint. This qualifies reviewer-neon’s upgrade-safe assessment. The fixture checks only that “new” is first. Merge by entry key/crew ID retaining newest usage, then verify both survive reload as required by docs/impls/remote-control/phase-2a-lan-direct.md:118.

13. Confirmed · lead · D/direct_listener.rs:35-51,112-144,552 and docs/features/954-tailscale-remote-access.md:193. Private Docker bridge names such as br-<hex> pass the prefix filter, so the listener binds and can advertise them on Linux. Add the common Docker bridge pattern to the filter and its tests.

14. Confirmed · reviewer-neon · D/mod.rs:2121-2136,2237-2247,2355-2417 and A/settings/remote/pair_device.rs:539-544,629. An open QR/link snapshots routes and port. Changing the port in another window can leave a LAN-only link visibly open but undialable. Disabling one route can keep advertising it. Refresh or retire stale links when their advertised endpoints change, preserving valid routes.

15. Confirmed · reviewer-neon · crates/runner-cli/src/remote.rs:496-501,539-550 and D/client/mod.rs:1915-1927. Text pairing success prints routes from the URI. It advertises relay when signed out and misses LAN learned from Welcome. Use computer.available_routes to agree with JSON. The CLI also applies its own case-sensitive prefix check at :490 before the shared parser.

16. Confirmed · reviewer-neon · D/channels.rs:808, D/client/mod.rs:396-400 and crates/runner-daemon/src/{daemon/server.rs:275-278,telemetry.rs:36-51,db/mod.rs:95}. The callback synchronously checks out a pooled SQLite connection and writes on the async route worker. DB contention can stall pairing and host events for seconds. Move this best-effort write off the worker. A new cache is unnecessary.

17. Confirmed · both · crates/runner-app/src/app_store/tests.rs:45, A/app_shell/tests.rs:3046 and A/settings/remote/tests.rs:2282. PIN restoration left deleted 0.21 assertions for startup/reconnect lock silence and persistent toasts (both), plus winning-window and fresh-trust prompts, mismatch/back and secret-safe errors (lead). Restore the targeted cases against the new surfaces.

### Disputed findings resolved

Rejected · reviewer-neon #7 · RC/pairing.rs:75,144,1042-1052,1148 and crates/runner-app/src/ui/field/mod.rs:273. The expiry validation assignment is stale, but field validation only colors the border. Only the status line renders a message. The returned “no reachable route” string also misses the “no Runner relay route” matcher. Clean up that mapping as a nit.

Rejected · reviewer-neon #8 · D/client/mod.rs:1354-1367 and D/client/directory.rs:420-425. Forget on the replacement fingerprint resolves the old key by origin and relay ID. D/client/tests.rs:1904-1941 explicitly verifies removal of the old key, route and directory record.

## Nits

• Confirmed · lead · D/client/directory.rs:285-290 and D/client/mod.rs:420-429. last_seen_at alone does not mark the directory dirty. Preserve the timestamp across restart separately from route-change notifications.
• Confirmed · both · A/settings/remote.rs:493-508 and crates/runner-app/i18n/{en,zh-hans}.toml:1473-1474. LAN up masks relay reconnecting as reachable. The subtitle attributes local outgoing priority to incoming devices and reads backwards with relay first.
• Confirmed · both · docs/guide/{guides,zh-CN/guides}/remote-access.md:65,79,115,135, docs/features/954-tailscale-remote-access.md:186,193, docs/tech/remote-control.md:194,274. Correct the CLI sign-in requirement, old toggle, PIN vs link instructions, table labels, 0x03 gate, routeDisabled and relay-only network description. Reviewer-neon also found stale wording at D/channels/tests.rs:2885 and both app locales:1456-1458,1594-1596,1642. Match Chinese port labels at guide line 13 to zh-hans.toml:1498-1499.
• Confirmed · reviewer-neon · D/client/mod.rs:1790-1804 repeats the check at D/client/route.rs:1011-1026. A/settings/remote/routes.rs:1220 bypasses apply_remote_status. RC/route_controls.rs:102-120 accepts a narrower address/port range than D/client/directory.rs:355-363. The IPv4-only UI fits Phase 2a, so no broader address support requested.

## Coverage

Lead reviewed the four-commit diff, tests, plan/spec/tech, briefs and QA records, trust, persistence and migrations, host and client route lifecycles, terminal and mission-feed callers, app settings, picker, CLI, translations and both guide/reference languages. Reviewer-neon reported full core, CLI, app, packaging and docs review, daemon production code and targeted daemon tests, plus a timing audit of added tests. Neither identified a new fixed-sleep synchronization violation.

Both cross-checked iOS 36af7e6 channel, wire, pairing URI, direct route and host client code. No mismatch found in /runner/v1/channel framing, prologues, UTF-8 k, 0x03/0x08 separation, reply/finish, Welcome or closing reasons. Direct PIN refusal precedes CPace. PIN lock and link burn counters are independent. The #1691 preloaded-LAN-before-first-PIN live gap was accepted with D/client/tests.rs:6938 coverage.

## Live-check decision

Targeted QA after fixes on the same-Mac two-host private-HOME hosted-relay fixture. Reuse the other per-PR evidence.

• Open a LAN-only link, simulate listener loss within the isolated fixture, choose Done, restore the endpoint and verify the copied link fails before expiry. Change port from a second window to check stale QR handling.
• Cold-start signed out, open via Switch computer and verify merged launcher history. Check a relay-only peer stays out of switch targets on refresh. Forget a LAN peer from a second window and retry pairing from the original window with an expired then fresh link.
• Keep a mission feed and controlled scrolled terminal open across LAN → relay → LAN. Append during and after both switches and verify once-only catch-up, typing, scroll and old-route cleanup. Use a controlled silent connection for the half-open case, since a clean close cannot prove expiry. If the fixture cannot withhold EOF, cover it in the in-process socket harness.
• Use deterministic tests for pending trust writes, duplicate burns, collisions, cooldowns, probe races, failed startup, stale upgrades, CLI output and PIN regressions. No full smoke rerun needed.
