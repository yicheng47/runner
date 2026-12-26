# Runner process and terminal runtime model

[Architecture](arch.md) covers domain state and coordination. [Concurrency](concurrency.md) covers scheduling and deadlines. The [session host record](../features/archive/645-session-host.md) documents the original process split.

## OS processes and ownership

The desktop app owns GPUI windows, AppStore and terminal mirrors. `runnerd` owns AppCore, SQLite, SessionManager, PTYs, authoritative terminal models, mission buses and routers, usage and discovery. The `runner` CLI is a separate client process per command. Multiple app windows share one connection and mirror registry. A mission groups sessions; it is not an OS process.

```mermaid
flowchart TB
    subgraph app["Runner app"]
        ui["GPUI windows and panes"]
        store["AppStore snapshots / TerminalBridge mirrors"]
        ui <--> store
    end
    subgraph daemon["runnerd — one per app-data directory"]
        core["AppCore / SQLite / buses / routers"]
        manager["SessionManager / PtyRuntime"]
        terminal["Authoritative TerminalModel"]
        core <--> manager
        manager <--> terminal
    end
    store <-->|"Local IPC: requests, events, snapshots and bytes"| core
    cli["runner CLI"] <-->|"Local IPC: typed requests and pushed events"| core
    cli -->|"mission appends"| log["events.ndjson"]
    log --> core
    manager <-->|"local PTY"| child["Agent / shell and descendants"]
    child --> cli
```

Local IPC uses a Unix socket on macOS and Linux and a named pipe on Windows. On Windows, `runnerd.exe` has a hidden console and bundled `conpty.dll` and `OpenConsole.exe` beside it in app data. The daemon supervises agent process trees with kill-on-close jobs. For a shell running SSH, the daemon owns the local shell and SSH process tree. Remote jobs can survive local termination.

For [remote access](../guide/guides/remote-access.md), the desktop app still talks to its local daemon. The [route manager](../../crates/runner-daemon/src/remote/client/route.rs) connects to the paired host over LAN, Tailscale or the hosted relay. The host daemon retains the PTY, terminal model and session state across a route change.

| Component | Owns |
| --- | --- |
| AppCore / SessionManager (`runner-daemon`) | Session identity, spawn/resume policy, delivery gates, status, sequence numbers and manager forwarders. |
| PtyRuntime (`runner-daemon`) | PTY and child handles, writer mutex, process-tree supervision, reader and idle workers. |
| TerminalModel (`runner-terminal`, in daemon) | Single-owner `libghostty-vt` actor + FIFO host-effects worker: authoritative grid, synchronization deadlines, draft observations, program status and terminal replies. |
| TerminalBridge / TerminalMirror (`runner-terminal`, in app) | Single-owner `libghostty-vt` actor per attached mirror: binary/VT snapshots, bounded push stream sequencing, immutable `ViewportSnapshot` publishing, native search/selection/anchors, palette and viewer leases. |
| GPUI surface (`runner-app`) | Painting from `ViewportSnapshot`, links, IME routing and local resize ownership. |

The app’s production dependencies are `runner-core` and `runner-terminal`; `runner-daemon` is only a test dependency. The CLI links the daemon and dispatches to it when launched under the file stem `runnerd`.

## Per-session workers and output

The daemon runs a PTY reader, idle detector, manager forwarder, terminal actor, ordered effects worker and queued input worker. The PTY writer starts on first use. A client attachment adds a stream forwarder. The desktop bridge shares a mirror across panes attached to the same session.

```text
child bytes → PTY reader → RuntimeOutput queue → manager forwarder
                                               ├─ numbered bytes → client queues → app mirror → GPUI
                                               └─ authoritative parser/grid → effects and OSC status
native reports + hooks + activity → SessionModel → status events and mission projections
```

The reader sends output through a channel. The forwarder queues bytes for clients before authoritative parsing so both sides can parse concurrently. To attach, the manager requests an actor snapshot at sequence N and subscribes to subsequent output under one lock. It waits for the snapshot after releasing the lock. Unfinished parser input and synchronized-update state survive the handoff. Queue overflow forces a slow subscriber to resync.

Shell title and local OSC 7 directory changes reach mirrors through `terminal/metadata-changed`. The bridge coalesces these events with `session/updated` and `router/delivery-blocked` on its bounded RPC pool. On `daemon/lagged` it marks pending attaches for reconciliation and refreshes attached mirrors after releasing the sessions lock. Neither push nor pull subscriptions fetch metadata for ordinary output or resize frames.

A failed change, attach, reattach or resync fetch arms the mirror actor’s existing deadline loop. It retries after 50, 150 and 500 ms. Each fresh trigger gets a new retry budget. A delayed success can update older visible state, but only a reply covering the highest failed request sequence clears recovery. A changed result from a retry or resync wakes the app even when the session has no visible pane.

The authoritative model keeps parsing with no viewer attached. Its effects worker handles ordinary terminal queries. A designated local mirror can own Kitty graphics, process the original commands and return replies and cursor effects through the [graphics acknowledgment path](../tech/libghostty-vt.md#viewer-owned-kitty-graphics-and-pixel-geometry). Other mirrors discard generated replies.

GPUI wake batching affects when panes repaint. Session status comes from the daemon’s reducer, which considers native program status, hooks and activity according to the adapter. Output silence alone cannot establish turn completion.

## Input and resize

The desktop app encodes input according to the mirror’s modes. Each local key or paste sends a single one-way `wire::TYPED_INPUT` frame containing the session ID, a length-prefixed JSON observation and the exact PTY bytes. One writer queue slot accepts the entire frame up to the 64 MiB limit including its kind. The connection input worker handles these frames in order with raw `wire::INPUT` and `wire::RESIZE`.

For local sessions, both input kinds hold one `PendingDesktopInput` guard from reader acceptance through handoff to the session’s input queue. Under `terminal_control`, the worker verifies desktop control and queue capacity before updating the draft tracker and enqueuing the complete write. An empty encoded paste updates the tracker without writing. Checked CLI sends see pending input throughout the handoff and until the session worker finishes.

Ordinary printable commits skip idle `set_composing(false)` calls. Genuine IME preedit updates and clears use synchronous `terminal_observe_input` requests. Each waits for an `InputWork::Barrier` queued at request arrival, outside the connection’s `owners` lock. This keeps earlier Enter observations ahead of new compositions. Dispatch holds `owners` during the update to serialize it with disconnect cleanup.

User input passes through the delivery gate, the router reserves delivery, and terminal replies bypass the gate. All three queue their bytes on the same [ordered PTY writer](../../crates/runner-daemon/src/session/manager/input_writer.rs). Callers release session locks before waiting for the writer to finish. An overdue write may still reach the child.

A pane sends a one-way resize immediately. The daemon applies a controller's size to its PTY/model, emits an ordered `Resized` frame to every viewer including the sender, and persists settled geometry. Every mirror adopts its size from the attach snapshot and those frames; a request from a non-controller leaves its size unchanged. Snapshot restoration (binary `ghostty_snapshot_encode` locally, `GhosttyFormatter` VT for companion clients) and live resize preserve parser modes, continuation bytes and wide-character state. Runner retains its own `portable-pty` readers and embeds Ghostty's `libghostty-vt` (`vt-1.0.2`) inside single-owner actor threads.

## Lifecycle

The daemon prepares a `SpawnSpec` with command, arguments, environment, working directory and geometry. Agent preparation also resolves conversation identity, permissions, trust and prompts. [Terminal preparation](../../crates/runner-daemon/src/session/manager/shell.rs) starts the selected login shell or restores its saved command, arguments and environment overrides from the launch definition. Both use the same PTY runtime, which launches the child on its slave, owns process-tree cleanup and starts the reader. The manager installs the handle, creates the authoritative terminal and emits spawn. App attachment takes a snapshot and then the exact live stream.

Natural exit drains output before the manager reconciles status and releases the terminal. Explicit stop asks the runtime to stop/reap children before clearing the handle. macOS and Linux use SIGHUP and then process-group SIGKILL after its grace period, including captured descendants (Linux discovers them from `/proc`); Windows terminates the job and verifies root termination. Explicit cancellation does not promise all queued final bytes are painted.

Resume creates a new child and terminal model under the same Runner session ID. Agents restore their conversations when supported. A terminal starts a new shell in its recorded directory. If the directory has disappeared, Runner chooses the nearest existing ancestor, then the project directory or home, and displays the fallback before the shell’s first output. Reattach connects to the existing child and current grid. These are separate operations.

The daemon keeps running without clients or live sessions; it pauses UI-only usage and discovery work. Ask/Keep/Stop controls explicit app quits, and macOS ⌥⌘Q always stops. Keep disconnects the app. Stop stamps launch resume, kills sessions and exits the daemon. OS and update quits never ask and leave it running. The daemon handles OS termination with stamping; the new build handles update hash mismatch by stopping, replacing and restarting it. runnerd counts an app before acknowledging its handshake and reports the count in every handshake reply. A replacing app stops the old daemon with a takeover, which runnerd refuses with a `daemon/takeover-refused` event while an app is connected. It decides under the same lock that admits apps, so an app admitted after the starter's probe is never disconnected, and once a takeover is accepted no further app is admitted. The starter retries for three seconds, the grace for a quitting app, then fails with `ConnectError::InUse`. Once a stop has begun, runnerd welcomes no further client, so a recovering app meets whichever daemon comes next instead of reconnecting to the one exiting. A starter whose handshake fails while `runnerd.lock` is held treats the daemon as slow or stopping rather than absent and keeps trying, so a busy daemon of another build still ends in the in-use pause instead of a start that cannot take the lock; if the lock is still held when the in-use grace and one stop budget have passed, the starter fails without starting a daemon (#1160). At launch `ConnectError::InUse` stops the app; during recovery the app pauses with an in-use banner, and Try again replaces the daemon once the other app has quit. `runner daemon stop` stays unconditional (#1116). Successful resumes supply the restart toast’s count.

`ManagedTransport` separates live-daemon socket reconnects from actual daemon crash restarts by probing the existing endpoint once without spawning and comparing `(pid, started_at)` against the prior `Welcome` (#1626). When the probe reaches the same live daemon, `runnerd` did not crash and sessions keep running: recovery does not increment the crash counter or check post-Retry crash probation, reconnects transparently (with 250 ms and 1 s bounded backoff on the 3rd and 4th drops inside a 60-second window), and emits `daemon/reconnected` with `{"same_daemon": true}` so `AppStore` suppresses the stopped-session toast. After 5 same-daemon drops in 60 seconds, recovery pauses with `{"transport_limit": true}` and shows `TRANSPORT_LIMIT_NOTICE` in the workspace banner with Open log and Try again; Try again reconnects without arming crash probation. When the probe fails or reaches a different daemon identity, crashes demote stale rows and leave Resume buttons; the app caps automatic crash recovery at 2 restarts inside a 300-second window (`RESTART_LIMIT_NOTICE` on the 3rd crash) and shows a short stopped-session-count error toast after automatic recovery (`same_daemon: false`). After repeated crashes or a failed automatic replacement, each window shows a persistent banner beneath the main content header with Open log and Try again, excluding sidebar and side panel. Try again makes one connection/start attempt without resuming sessions; restored panes keep their Resume buttons, and the post-Retry single-crash probation expires after 300 seconds of healthy operation so a later crash regains normal automatic recovery.

Unexpected client socket disconnects (`SocketTransport::disconnect` when not intentionally closed by `Drop` or `shutdown`) log at `WARN` with the failing half (`source=reader` or `source=writer`), daemon PID, and error reason. On `runnerd`, each client connection decouples outbound socket writes onto a dedicated writer task so slow reads or event bursts do not stall inbound request draining; clean client EOF stays at `DEBUG` (and cancelled terminal forwarders log `stream_id={id} forwarding stopped` at `DEBUG`), while operational connection errors such as `write_frame` 10-second timeouts, `BrokenPipe`/`ConnectionReset` write failures, or protocol/decode errors log once at `WARN` naming the connection ID and cause.

App and CLI starters keep the child handle until connection succeeds, checking for an early exit on every retry. An exited daemon fails immediately with its exit status and `runnerd.log` path; a live daemon gets a 60-second startup budget. The startup lock covers the three-second in-use grace, a 15-second stop budget shared by waiting out a slow or stopping daemon and replacing one, and that startup budget, with five seconds of margin. Stop waits use the shared teardown budgets: eight seconds for session teardown, one second for launch-resume completion, one second for the Tokio runtime and five seconds of margin. The app’s Stop action and `runner daemon stop` use the same stop budget. These durations are defined together in `runner-core::daemon_process` and used by both clients and the server.

A failed client or legacy-sentinel accept is logged and backs off for 100 ms before serving continues; it does not stop sessions or enter teardown. Windows disconnects a failed pipe instance so the next client can connect. Explicit shutdown, an OS termination signal or loss of endpoint ownership ends the serve loop. On Unix, startup raises the soft `RLIMIT_NOFILE` toward the hard limit (capped at `OPEN_MAX` on macOS) and logs the resulting limits or failure.

On Windows, a dedicated thread pumps a never-shown top-level window for `WM_QUERYENDSESSION` and `WM_ENDSESSION`, covering restart, shutdown and sign-out. A message-only window would not receive these broadcasts. Console close, logoff and shutdown handlers remain registered, but they are insufficient alone: [loading `user32.dll` or `gdi32.dll` suppresses console logoff/shutdown events](https://learn.microsoft.com/en-us/windows/console/setconsolectrlhandler), and runnerd loads both. Startup attempts to set the process shutdown level to `0x3ff`, in the application-first range, ahead of ordinary agent and ConPTY processes at the default `0x280`. Shutdown-priority or window-creation failures log a warning and leave the daemon serving; without a window, its shutdown future waits only for console events. Unexpected closure of an established window channel logs that the window closed before entering teardown.

`WM_QUERYENDSESSION` gates new child-exit reconciliation before acknowledging the query. Exits already in progress retain their pre-exit rows in memory; database work never holds the window-state mutex. A cancelled `WM_ENDSESSION` releases the gate and discards captured exits without stopping the daemon or stamping sessions. A confirmed end-session wakes the server's OS shutdown future; teardown quiesces launch resume and new spawns, waits for in-flight exits on its worker, and commits the running-session stamp together with captured exits. Captured rows are guarded by generation and current resume eligibility, with conversation keys restored if the fast-resume-failure heuristic cleared them. Only then are the window handler and queued child exits released. The handler waits at most four seconds for the commit, logging failure or timeout explicitly; it does not wait for the full eight-second PTY teardown or indefinitely block Windows shutdown. PTY cleanup is best-effort after the stamp because Windows may end the process as soon as the handler returns. `runnerd.log` records the window messages and the committed resume stamp. Forced termination, a failed database write or an exhausted shutdown deadline cannot guarantee resume; live restart and sign-out validation remain separate from synthetic message tests.

Local requests have [server and client deadlines](concurrency.md#one-request-end-to-end). Expiry releases a local request slot even when an underlying operation continues. Terminal attachment has its own wait budget, using the transport timeout for a local session and at least 45 seconds for a remote one. Reattachment restores the screen without replaying user input.

## Source map

- [App bootstrap](../../crates/runner-app/src/bootstrap.rs), [quit dialog](../../crates/runner-app/src/surfaces/quit_dialog.rs), and [AppStore](../../crates/runner-app/src/app_store.rs).
- [Daemon server](../../crates/runner-daemon/src/daemon/server.rs), [boot](../../crates/runner-daemon/src/daemon/boot.rs), and [resume](../../crates/runner-daemon/src/daemon/resume.rs).
- [Runtime contract](../../crates/runner-daemon/src/session/runtime.rs), [PTY runtime](../../crates/runner-daemon/src/session/pty_runtime.rs), and [session manager](../../crates/runner-daemon/src/session/manager/mod.rs).
- [Terminal model](../../crates/runner-terminal/src/terminal/model.rs), [mirror bridge](../../crates/runner-terminal/src/terminal.rs), and [terminal element](../../crates/runner-app/src/terminal/element.rs).
- [Daemon launch](../../crates/runner-core/src/daemon_process.rs), [managed connection](../../crates/runner-core/src/protocol/managed.rs), and [socket transport](../../crates/runner-core/src/protocol/socket.rs).
