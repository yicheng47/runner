# 1617 — OpenCode first turn and stuck startup delivery

Tracking issues: [#1617](https://github.com/yicheng47/runner/issues/1617), with the Windows field report [#1635](https://github.com/yicheng47/runner/issues/1635) folded in because it hits the same silent `Starting` hold. Status: assessed against `main` at `3af778de` on 2026-12-09; ready for implementation. No design: the only new UI is one feed warning in the existing warning style.

## Motivation

A mission member on OpenCode v2 can hold every message sent to it forever. The member shows `running` and idle, `runnerd` logs `router delivery held … reason=Starting`, and neither the feed nor the pane says anything. Restarting the session repeats the hold. The coordinator cannot tell the difference between "posted", "delivered" and "started work".

The hold is the startup gate (`StartupDelivery`, `session/manager/startup.rs`). With a pending first turn, OpenCode's gate opens only when its program status (OSC 7501) or a turn outcome shows the first turn ran. If that turn never starts, nothing opens the gate, and `Dispatcher::hold` deliberately posts no warning for `Starting`.

## Assessment

Three causes keep the first turn from starting or from being seen. One fallback is missing.

1. **A trailing `@` mention swallows OpenCode's `--prompt` submit.** Reproduced live on `opencode 2.4.2`. Runner launches a fresh slot with `opencode --standalone --prompt <body>`, and `compose_member_first_turn` (`router/prompt.rs`) trims trailing whitespace from each section. When the body's last whitespace-separated token starts with `@` (`Wait for @codex.`, `等待 @codex。`), OpenCode opens its mention autocomplete (`No matching files, agents, or references`), which swallows the synthetic submit. The prompt stays in the composer. OpenCode reports `state=idle` and never `state=working`. The same prompt with one trailing space or newline submits at once. On Windows, an unwrapped `.cmd` shim or an over-limit command line pastes the same body and presses Return (`deliver_windows_batch_first_turn_loop`, `session/manager/output.rs`), which meets the same popup. After [#1625](https://github.com/yicheng47/runner/pull/1625) moves OpenCode's role brief into native instructions, the first turn ends with the mission goal or team conventions. Either can still end in a mention.
2. **A first turn that fails before `working` is buffered, not settled.** Once OpenCode has reported `idle`, a `Failed` or `Interrupted` outcome read from `opencode.db` with `ProgramOutcomePolicy::DeferWhileNativeActive` is buffered (`session/state/mod.rs`, around the `matches_idle_turn` check) unless an idle-completed turn was observed. A first turn that fails before OpenCode ever reports `working` never gets one, so the outcome never reaches the gate.
3. **Windows plugin paths keep the `\\?\` prefix.** `status::model_config` and `status::launch_config` (`runtimes/opencode/status.rs`) put `plugin_dir(app_data).canonicalize()?` straight into `OPENCODE_CONFIG_CONTENT` and `OPENCODE_CLI_CONFIG_CONTENT`. On Windows that is a `\\?\C:\…` verbatim path, which Bun's package resolution may reject. Then the identity plugin `tui.mjs` and `model.mjs` never load. Claude Code, pi and Antigravity already pass such paths through `runtimes::ordinary_windows_path`. Whether ConPTY passes OSC 7501 through to `runnerd` on Windows has never been verified (`RT-HOOK-06` was deferred in the `1051` macOS run). If neither OSC 7501 nor the plugin reaches `runnerd`, the gate has no signal at all.
4. **Missing fallback: nothing ends a startup that never starts.** The Windows paste path gives up after 30 seconds of Return retries. It logs `first-turn submission for … not confirmed within 30s` and returns, leaving the gate closed. The general gate has no deadline for a pending first turn either.

## Scope

### 1. OpenCode's first turn ends in whitespace

OpenCode's first-turn text always ends with one trailing space, on both delivery paths: the `--prompt` argument (`first_turn_argv` / `launch_args`) and the Windows batch-shim paste (`queue_windows_batch_first_turn`). Put this in the OpenCode adapter, not in `compose_member_first_turn`. Other runtimes keep their exact body, because a trailing newline in an unbracketed paste can submit early. The appended byte comes after the existing size validation (`ensure_first_turn_fits`); a body at the 32 KB ceiling still launches on Unix and already falls back to the paste path on Windows. Direct OpenCode chats get the same treatment because it lives in the adapter. A first turn that *starts* with `/` also fails to auto-submit; that does not occur for mission members, whose body starts with the coordination preamble, and stays out of scope.

### 2. A first turn that fails before `working` settles the gate

When a `Failed` or `Interrupted` outcome arrives for OpenCode's root session, while its program status is idle and no native `working` has been observed since launch, it is published as the turn's outcome and clears the startup gate. It is not buffered. Once a native `working` has been observed, the current `DeferWhileNativeActive` buffering is unchanged. A reducer test reproduces the buffered outcome on `main` and shows the fix.

### 3. Ordinary Windows paths for OpenCode's plugin

`model_config` and `launch_config` normalize the canonical plugin directory with `ordinary_windows_path` before writing it into the config JSON, as the other runtimes do. A `#[cfg(windows)]` test asserts that neither config contains `\\?\`.

### 4. A pending first turn that never starts releases the gate with a warning

`StartupDelivery` gets a deadline for a pending first turn: if 60 seconds pass after the agent's first output and the first turn has not been seen to start (no `working`, no hook turn, no outcome), the gate releases. Measure from first output, not spawn, so a slow TUI start (MCP servers, a stalled `models.dev` fetch) does not count. Releasing means what an opened gate means today: `handle.startup = None` and `SessionDeliveryEvent::StartupReady`, after which normal readiness decides. Draft and unsubmitted-notice holds, idle-only redelivery and their two-minute warnings all still apply. If the bootstrap prompt is still in the composer, the next inbox notice is typed after it and both are submitted together, or a draft hold shows its existing pill.

On release, a mission member's feed gets one warning, worded like the existing hold warnings, for example: `@worker's first turn was not confirmed within 60s; Runner is delivering its messages anyway. Check its terminal.` `runner mission show` lists it under RECENT WARNINGS like the others. A direct chat's report gate (`for_reports`) releases on the same deadline without a feed warning. `runnerd` logs one `warn` line naming the session and which signals it saw (any program status, any hook, first output), so the next field report shows whether OSC 7501 reached `runnerd`.

The Windows paste path's 30-second timeout ends in the same release and warning at once instead of only logging. There is one warning per startup, not one from each path.

A gate that is open already, a resumed session (`pending_turn == false`) and a first turn that starts late but inside the deadline behave as today.

### Non-goals

- Changing OpenCode's prompt composition for other runtimes, or the `/`-prefixed prompt case.
- A new pane pill or any `runner-app` change. The release falls through to the existing holds and their pills.
- Fixing ConPTY OSC 7501 passthrough on Windows. This change makes a missing signal visible and recoverable, and the Windows live check records whether it arrives.

## Guide and docs

- `docs/guide/concepts/missions.md` and `docs/guide/zh-CN/concepts/missions.md`: the paragraph that says a starting member "gets no such warning" now says a member whose first turn is not confirmed to start within a minute gets one warning and its held messages are delivered.
- `docs/tech/mission-message-delivery.md`: the `Starting` row and the `StartupDelivery` paragraph describe the first-turn deadline.

## Implementation phases

One pull request, in one or two commits: the OpenCode adapter fixes (§1, §3) and the gate changes (§2, §4). It touches session state and the startup gate, so it gets `core-review`; it is `risk-medium`. It closes #1617 and refers to #1635, which stays open until the Windows check runs.

## Verification

### Automated

- OpenCode adapter: the `--prompt` value and the queued Windows paste body end in one space for bodies ending in `@codex.`, `等待 @codex。` and plain text; other runtimes' first-turn argv is unchanged.
- Windows: OpenCode plugin config paths carry no `\\?\` prefix (`#[cfg(windows)]`).
- State reducer: an OpenCode root `Failed` outcome after `idle` with no prior `working` settles; after an observed `working` it still buffers as today.
- Startup gate: with an injected clock, a pending first turn with no start releases at 60 s after first output and not before; a turn seen working inside the window keeps today's behavior; a resumed session is unaffected; the release emits exactly one mission warning, including when the Windows paste timeout fires first. Session-manager tests wait on state with `h.wait(…)`, never a fixed sleep, and new ones are looped 20 times with `cargo nextest run --stress-count 20`.

### Live (development app, DeepSeek-backed OpenCode only)

OpenCode runs only against a DeepSeek model in every check; if DeepSeek is unavailable the check is Blocked.

1. **L1 — trailing mention, macOS.** A mission with a Codex slot (`@codex`) and an OpenCode v2 slot whose first turn ends in `Wait for @codex.`. OpenCode starts its first turn by itself with no mention popup, and a `runner msg post --to <opencode handle>` from Codex is typed and read. Reason: §1, the reproduced cause.
2. **L2 — CJK trailing mention, macOS.** The same with `等待 @codex。`. Reason: §1 with a full-width terminator, also reproduced.
3. **L3 — first turn that cannot run, macOS.** An OpenCode slot on an invalid DeepSeek model id, so its first turn fails or never starts. Within about 60 seconds, the Codex message to it is no longer silently held: either the failure releases delivery at once (§2) or the feed shows the new warning and the message is typed (§4). Record which path ran, with `runner session show <id> --json`. Reason: §2 and §4, the silent hold.
4. **L4 — Windows.** On a Windows host, an OpenCode v2 mission from the `.cmd` shim install. The first turn starts, a Codex message is delivered, the OpenCode config env contains no `\\?\` path, and the record states whether `session show` reported OSC 7501 `program_status`. Reason: §3, §4 and #1635. Without a Windows host this check stays open and `needs-live-test` stays on.
