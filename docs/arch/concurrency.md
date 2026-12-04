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
├── runner-ipc tokio runtime: runnerd.sock client protocol and accept-and-close older-app sentinel
├── per-session threads: PTY reader, idle detector, forwarder, terminal events and input
├── per-mission threads: event bus, inbox reconciliation and router timers
└── startup/version/usage helpers

runner CLI (a new process per command)
└── current-thread tokio runtime for a socket call; mission appends write the log directly
```

Production and development data each have their own daemon. The app and CLI use owner-only Unix sockets on macOS and Linux and named pipes on Windows. The CLI can start the daemon without the app, except from an SSH session or when Windows job breakaway is denied. A daemon keeps running without any client; UI-only usage polling and discovery refresh pause until a client reconnects.

## Executors and shared state

GPUI’s foreground executor owns every UI entity. Its background executor sends blocking typed requests through `DaemonClient`; render reads `AppStore` and mirrors only. The socket reader publishes runtime-neutral events and terminal frames, which GPUI tasks turn into entity updates and batched wakes. No app code reaches the daemon’s SQLite or session manager directly.

Tokio owns the daemon’s client-protocol server and older-app sentinel. Requests reach the same `AppCore` through synchronous `ops` functions; process and network waits run in its blocking pool. The daemon’s ordinary threads share the SQLite pool, manager and terminal registry through `Arc`, mutexes and channels. The app shares no address space with them.

Each client connection runs at most eight requests at once in the blocking pool and queues up to 64 more; past that, a request fails with `too many pending requests on connection`. The app sends every request over one connection, so these limits are the app's. They keep a retrying client from filling Tokio's blocking pool, which every connection shares. A remote companion channel has smaller limits of its own: one overview scan at a time, and ordinary actions one at a time in arrival order, with forks on separate workers.

The CLI uses a current-thread runtime, runs typed `DaemonClient` calls in the blocking pool, and receives pushed feed events when following a mission. Inside a mission, messages and signals append directly to `events.ndjson`; the daemon’s watcher and router continue consuming those writes while the app is closed.

## Threads inside runnerd

`runnerd`'s threads fall into three groups. Tokio's async workers run the sockets and must never block. Tokio's blocking pool runs the work clients ask for, because the core is synchronous: `rusqlite`, `std::fs` and `git` subprocesses. Dedicated threads run work that lasts as long as a session, a mission or the daemon.

```mermaid
flowchart LR
    app["Runner app<br/>one connection, all windows"]
    cli["runner CLI<br/>one connection per command"]
    phone["Remote client<br/>one relay channel each"]
    subgraph rt["runner-ipc Tokio runtime"]
        subgraph async["Async workers: one per core, never block"]
            conn["Connection loop<br/>reads, routes, writes frames"]
            chan["Companion channel loop<br/>answers Ping itself"]
        end
        subgraph pool["Blocking pool: on demand, at most 512"]
            req["Requests<br/>8 running + 64 queued per connection"]
            term["Terminal forwarder per attached pane<br/>input worker per connection"]
            cwork["Companion work per channel<br/>1 overview, 1 status, 1 action,<br/>1 feed, 1 mission write,<br/>up to 4 terminal jobs"]
        end
    end
    core["AppCore, synchronous<br/>SQLite, SessionManager, files, git"]
    subgraph own["Dedicated threads"]
        sess["Per session<br/>PTY reader and writer, output forwarder,<br/>terminal model, input"]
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
| Per live session | `pty-reader-<id>`, `pty-input-<id>`, `pty-idle-<id>`, `native-term-input-<id>`, `native-term-actor-<id>`, `native-term-events-<id>` and an unnamed output forwarder | Seven | The session |
| Per live mission | `event-bus-<mission>`, `mission-dispatch` | Two | The mission |
| Per watched root | `files-watch` | One per root that any client watches | Until the last client unwatches it |
| Daemon-wide | `mission-reports`, `mission-report-events`, `runner-telemetry`, and unnamed usage, discovery and version probes | One each | The daemon |
| Startup | `launch-resume` | Up to four at once while saved chats resume, and up to 16 left running past a stalled resume | Until each resume returns |

### One request, end to end

1. The connection's reader task reads a frame, and the connection loop decodes the request.
2. If one of the connection's eight slots is free, the loop starts the request in the blocking pool with that slot. Otherwise the request waits in the connection's queue, or fails once 64 are waiting.
3. The blocking thread calls `ConnectionWindows::dispatch`, which runs a synchronous `ops` function against `AppCore`: SQLite reads and writes, file access, `git`.
4. The thread hands the reply to the connection loop, which writes it to the socket. The slot is free again when the function returns.
5. The client waits up to `REQUEST_TIMEOUT`, 10 s, or longer for remote, fork and sign-out requests. When it gives up, it drops its waiter; the protocol has no cancel message, so the daemon finishes the request anyway.

Terminal traffic takes a separate path. Attaching a pane starts a forwarder in the blocking pool that streams the session's output for as long as the pane stays attached, and each connection has one input worker for keys and resizes. Neither uses a request slot, so open terminals keep working when every slot is busy.

A remote client reaches the host through a companion channel instead of a connection. The channel's loop answers `Ping` itself and runs each kind of work in the blocking pool, one at a time per kind: an overview scan, a status refresh, an ordinary action (forks run beside it), a feed request and a mission write. Terminal jobs run up to four at a time.

### What a stalled call holds

A thread blocked inside a file read or a `git` call on a stalled volume cannot be interrupted. Until the volume responds, it holds a blocking-pool thread, any lock or SQLite connection it took before the call, and the slot it ran in: one of its connection's eight request slots, or its companion channel's only overview or action slot. Once every slot is held, the connection or channel stops answering, even for requests that never touch that volume. The rules below keep each of these bounded.

## Terminal threads

`portable-pty` has a blocking reader, so each session gets a reader thread. A manager forwarder numbers chunks, publishes them to bounded client queues and feeds the authoritative model. The daemon’s terminal-event worker answers queries; its input worker serializes user input behind the delivery gate. The app’s socket reader feeds a separate mirror parser, and panes paint the mirror. All sessions parse while no app is attached.

A slow mirror never slows an agent: terminal queue overflow asks the client to resync from a snapshot. App wake batching affects painting, not daemon parsing or routing. Snapshot capture and stream subscription share the session’s sequence lock.

## Rules for new code

- Tokio I/O, timers and task spawning stay inside the daemon’s IPC runtime. GPUI and ordinary threads use runtime-neutral channels or blocking work.
- `tokio::sync` channels work under either executor.
- UI database and process work goes through background client requests; render never calls a request.
- Long waits in socket handlers use `tokio::task::spawn_blocking`.
- A blocking read that never ends gets its own thread.
- A file, `git` or network call can hang instead of failing: an external drive or network share can stall for hours, and a thread blocked inside such a call cannot be interrupted. Every such call outside the daemon's own data directory runs under a deadline. A `git` child is killed at its deadline; an in-process file call is left on its thread, and its caller gets an error.
- A request gives its slot back at its deadline, not when its thread returns. The daemon's deadline for a request is the one its client already waits for, so the daemon never holds a slot for a reply nobody is waiting for.
- At most one lookup runs at a time per path. While one is stuck, later lookups of that path wait for it or fail at once, so a stalled volume costs one thread per path, not one per request.
- A reply that gathers many projects returns what it has at its deadline instead of waiting for the slowest one.

The Files list, read, and index requests do not follow the per-path lookup rule yet; they rely on the request slot and git deadlines.

## Inspecting the processes

Activity Monitor and `ps -M <pid>` on macOS show the app and `runnerd` separately. Named `runner-ipc`, `pty-reader-…` and `event-bus-…` threads belong to the daemon. On Windows, Task Manager shows `runnerd.exe` and its console helpers separately. App logs are `runner.log`; daemon logs are `runnerd.log` beside them.
