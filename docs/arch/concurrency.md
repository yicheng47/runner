# Concurrency: processes, threads and async runtimes

Runner separates the app, background service and command-line client. [Architecture §11](arch.md#11-process-and-thread-model) has the cost model; [Process model](process-model.md) maps terminal ownership and data paths.

## Three processes

```text
Runner.app
├── GPUI foreground executor: rendering, input, windows and entity updates
├── GPUI background executor: blocking client requests and UI work
├── socket reader/writer: client-protocol frames and terminal mirrors
└── managed reconnect worker: daemon recovery, pauses automatic restarts after three crashes in five minutes; Try again requests one start

runnerd (one per app-data directory)
├── AppCore: SQLite pool, SessionManager, buses, routers, usage and discovery
├── runner-ipc Tokio runtime: local IPC, legacy sentinel and companion work
├── session workers: PTY I/O, idle detection, forwarding, terminal actor and effects
├── mission workers: event bus and dispatch
└── startup/version/usage helpers

runner CLI (a new process per command)
└── current-thread tokio runtime for a socket call; mission appends write the log directly
```

Production and development data each have their own daemon. The app and CLI use owner-only Unix sockets on macOS and Linux and named pipes on Windows. The CLI can start the daemon without the app, except from an SSH session or when Windows job breakaway is denied. A daemon keeps running without any client; UI-only usage polling and discovery refresh pause until a client reconnects.

## Executors and shared state

GPUI’s foreground executor owns every UI entity. Its background executor sends blocking typed requests through `DaemonClient`; render reads `AppStore` and mirrors only. The socket reader publishes runtime-neutral events and terminal frames, which GPUI tasks turn into entity updates and batched wakes. No app code reaches the daemon’s SQLite or session manager directly.

Tokio owns the daemon’s client-protocol server and older-app sentinel. Requests reach the same `AppCore` through synchronous `ops` functions; process and network waits run in its blocking pool. The daemon’s ordinary threads share the SQLite pool, manager and terminal registry through `Arc`, mutexes and channels. The app shares no address space with them.

Each local connection admits eight active requests and up to 64 queued requests. Overflow returns `too many pending requests on connection`. All windows in the app share one connection. A separate CLI process has its own admission limits. Connections share the blocking pool, and a timed-out operation can still occupy a thread after its connection slot is free.

The [app’s worktree scheduler](../../crates/runner-app/src/app_store/worktrees.rs) caps concurrent checkout, base and watch requests at four, with one at a time per storage domain. This leaves room for foreground requests on the shared connection. When the app can identify the underlying volume, projects on that volume share the same scheduling limit. The [daemon’s file service](../../crates/runner-daemon/src/files/mod.rs) owns the filesystem watches, status cache and worktree locks.

File-watch consumers (`FilesView`, `UnifiedViewer`, `ChangesView`, `CheckoutBadgeService`, `DirtyTracker` and the worktree scheduler) key subscriptions and `FilesEvent` routing by `(FilesTarget, backend root key)` through [logical root identity](../../crates/runner-app/src/surfaces/files/identity.rs) and pinned [watch registrations](../../crates/runner-app/src/surfaces/files/watch.rs). Connection generation scopes only physical registration ownership on a connection, while requested subfolder, watched directory and Git checkout top stay separate and non-local keys remain opaque. Watch consumers drop stale watcher generations, out-of-order flushes and late initial status snapshots; lag refreshes without re-registering, and reconnect re-registers remaining demand once without foreground filesystem probes or waking dormant WSL distributions.

The CLI uses a current-thread runtime, runs typed `DaemonClient` calls in the blocking pool, and receives pushed feed events when following a mission. Inside a mission, messages and signals append directly to `events.ndjson`; the daemon’s watcher and router continue consuming those writes while the app is closed.

## Threads inside runnerd

`runnerd`'s threads fall into three groups. Tokio's async workers run the sockets and must never block. Tokio's blocking pool runs the work clients ask for, because the core is synchronous: `rusqlite`, `std::fs` and `git` subprocesses. Dedicated threads run work that lasts as long as a session, a mission or the daemon.

```mermaid
flowchart LR
    app["Runner app<br/>one connection, all windows"]
    cli["runner CLI<br/>one connection per command"]
    phone["Remote client<br/>direct or relay channel"]
    subgraph rt["runner-ipc Tokio runtime"]
        subgraph async["Async workers: one per core, never block"]
            conn["Connection loop<br/>reads, routes, writes frames"]
            chan["Companion channel loop<br/>answers Ping itself"]
        end
        subgraph pool["Blocking pool: on demand, at most 512"]
            req["Requests<br/>8 slots + 64 queued per connection"]
            term["Forwarder per attachment stream<br/>input worker per connection"]
            cwork["Companion work per channel<br/>overview, watches, status, actions,<br/>feed, mission writes, forks,<br/>up to 4 terminal jobs"]
        end
    end
    core["AppCore, synchronous<br/>SQLite, SessionManager, files, git"]
    subgraph own["Dedicated threads"]
        sess["Per session<br/>PTY I/O, idle detector, forwarder,<br/>terminal actor, effects and input"]
        mis["Per mission<br/>event bus, dispatch"]
        dw["Daemon-wide<br/>folder watchers, reports, telemetry, probes"]
    end
    app --> conn
    cli --> conn
    phone --> chan
    conn --> req
    conn --> term
    chan --> cwork
    req --> core
    cwork --> core
    term <--> sess
    own -.-> core
```

| Group | Thread names | How many | Lifetime |
| --- | --- | --- | --- |
| Async workers | `runner-ipc` | One per CPU core | The daemon |
| Blocking pool | `runner-ipc` too | Started on demand, at most 512; idle threads exit after 10 s | One task |
| Per live session | `pty-reader-<id>`, `pty-idle-<id>`, output forwarder, `native-term-actor-<id>`, `native-term-events-<id>`, `native-term-input-<id>` and `pty-input-<id>` | Up to seven in the regular PTY path, excluding adapter-specific helpers | The ordered PTY writer starts on first use. Workers belong to that process generation. |
| Per live mission | `event-bus-<mission>`, `mission-dispatch` | Two | The mission |
| Per watched root | `files-watch` | One per root that any client watches | Until the last client unwatches it |
| Daemon-wide | `mission-reports`, `mission-report-events`, `runner-telemetry`, and unnamed usage, discovery and version probes | One each | The daemon |
| Startup | `launch-resume` | Up to four at once while saved chats resume, and up to 16 left running past a stalled resume | Until each resume returns |

### One request, end to end

1. The [server](../../crates/runner-daemon/src/daemon/server.rs) decodes the frame and computes a deadline when it receives the request. Time in the queue counts against that budget.
2. A free slot admits the request. Otherwise the connection queues it up to the limit. An expired queued request gets a timeout without dispatch.
3. A blocking worker checks for cancellation and expiry before entering `ConnectionWindows::dispatch`. The handler calls synchronous code against `AppCore`.
4. The server waits for either completion or the deadline, releases the slot before enqueueing the reply and discards late results. A handler already inside a blocking call can finish after the timeout.
5. The [timeout policy](../../crates/runner-core/src/protocol/socket.rs) starts at 10 seconds for the daemon and app. The [CLI](../../crates/runner-cli/src/client.rs) can wait 30 seconds for an ordinary call, so it can receive a server timeout earlier. Remote operations and Claude Code sign-out get at least 45 seconds, a local fork 150 seconds and a remote fork 160 seconds.

Terminal frames bypass ordinary request slots. The connection has one worker for input and resize frames and a blocking forwarder per attachment stream. Multiple panes can share the same mirror and stream. These workers still consume blocking-pool capacity.

A remote client opens a [companion channel](../../crates/runner-daemon/src/companion/mod.rs) over a direct or relayed connection. The loop answers `Ping` and schedules overview, watch, status, ordinary action, feed and mission-write work separately. Ordinary actions run in order, forks have separate workers, and up to four terminal jobs can run at once across sessions.

One [route loop](../../crates/runner-daemon/src/remote/client/route.rs) owns the ordered companion writer. Ordinary requests keep one absolute deadline from capacity reservation through wake draining and frame selection. Until the first data record, expiry can prevent dispatch. After that boundary, the writer must finish the records while connected. [Reply bookkeeping](../../crates/runner-daemon/src/remote/client/route/replies.rs) retires the request ID on completion, expiry or disconnect. A late reply cannot complete another caller, and reconnect never replays the operation.

### What a stalled call holds

**A timeout bounds the wait.** A stalled filesystem call can keep a thread, locks and a checked-out SQLite connection after the local request slot is returned. A write already dispatched can still take effect. Check the resulting state before retrying a mutation. The companion channel schedules its own jobs independently of the local request deadline.

The [path lookup gate](../../crates/runner-daemon/src/files/path_lookup.rs) limits concurrent work for each protected path and uses a four-second default deadline. A stuck lookup prevents another worker from starting on that path. The Files list, read and index operations still lack this per-path protection.

## Terminal threads

`PtyRuntime` reads the PTY on a blocking thread. The manager forwarder numbers chunks and publishes them to bounded subscriber queues before feeding the authoritative actor. A separate effects worker handles terminal replies. The daemon parses output even when no app is attached. The app’s socket reader feeds a mirror that publishes immutable snapshots for GPUI.

During [attachment](../../crates/runner-daemon/src/session/manager/terminal.rs), the manager queues the snapshot at the current output sequence and registers the subscriber under one lock. It releases the lock before waiting for the actor. Later output can accumulate in the subscriber queue while the snapshot is built. Overflow triggers resync.

The per-session input worker applies the delivery gate to desktop input. User input, router writes and terminal replies ultimately share the [ordered writer](../../crates/runner-daemon/src/session/manager/input_writer.rs). If a PTY write stalls for five seconds, callers receive an overdue result. The writer drops unsent work and refuses new input until the in-flight write completes. Repeating the overdue bytes could deliver them twice.

## Rules for new code

- Tokio I/O, timers and task spawning stay inside the daemon’s IPC runtime. GPUI and ordinary threads use runtime-neutral channels or blocking work.
- `tokio::sync` channels work under either executor.
- UI database and process work goes through background client requests; render never calls a request.
- Long waits in socket handlers use `tokio::task::spawn_blocking`.
- A blocking read that never ends gets its own thread.
- A file, `git` or network call can hang instead of failing: an external drive or network share can stall for hours, and a thread blocked inside such a call cannot be interrupted. Every such call outside the daemon's own data directory runs under a deadline. A `git` child is killed at its deadline; an in-process file call is left on its thread, and its caller gets an error.
- Count queue time toward the request deadline. Release the local slot on timeout and discard late results. Bound the underlying work separately.
- Use the path lookup gate for potentially stalled volumes. Coalesce or reject additional work for a path while its previous lookup is stuck.
- A reply that gathers many projects returns what it has at its deadline instead of waiting for the slowest one.

## Inspecting the processes

Activity Monitor and `ps -M <pid>` on macOS show the app and `runnerd` separately. Named `runner-ipc`, `pty-reader-…` and `event-bus-…` threads belong to the daemon. On Windows, Task Manager shows `runnerd.exe` and its console helpers separately. App logs are `runner.log`; daemon logs are `runnerd.log` beside them.
