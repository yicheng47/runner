#[path = "../tests/common/daemon.rs"]
mod daemon_fixture;
#[path = "socket_terminal/helper.rs"]
mod helper;
#[path = "socket_terminal/transport.rs"]
mod transport;

use daemon_fixture::Daemon;
use helper::BURST_BYTES;
use runner_core::protocol::DaemonClient;
use runner_terminal::terminal::{TerminalBridge, TerminalMirror};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use transport::{Counters, CountingTransport, Health};

const WORKLOAD: &str = "socket_terminal";

fn should_run_bench(name: &str) -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--list") {
        if args.iter().any(|arg| arg == "--bench") {
            println!("{name}: benchmark");
        }
        return false;
    }
    args.iter().any(|arg| arg == "--bench")
}

#[derive(Default)]
struct Wake {
    tick: Mutex<u64>,
    changed: Condvar,
}

impl Wake {
    fn notify(&self) {
        *self.tick.lock().unwrap() += 1;
        self.changed.notify_all();
    }

    fn until(&self, timeout: u64, what: &str, ready: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(timeout);
        loop {
            let observed = *self.tick.lock().unwrap();
            if ready() {
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "socket_terminal timeout waiting for {what}"
            );
            let tick = self.tick.lock().unwrap();
            drop(
                self.changed
                    .wait_timeout_while(tick, left.min(Duration::from_millis(5)), |tick| {
                        *tick == observed
                    })
                    .unwrap(),
            );
        }
    }
}

struct Bench<'a> {
    daemon: &'a Daemon,
    client: DaemonClient,
    bridge: Arc<TerminalBridge>,
    wake: Arc<Wake>,
    counters: Counters,
    health: Health,
    sessions: Vec<String>,
    stops: Vec<PathBuf>,
    sender: Option<(mpsc::Sender<()>, thread::JoinHandle<usize>)>,
}

impl Drop for Bench<'_> {
    fn drop(&mut self) {
        for stop in &self.stops {
            let _ = fs::write(stop, []);
        }
        self.stop_sender();
        self.health.finish();
        for id in &self.sessions {
            let _ = self.client.input(id, &[4]);
            let _ = self.client.session_close(id);
        }
    }
}

fn contains(mirror: &TerminalMirror, marker: &str) -> bool {
    mirror
        .visible_lines()
        .iter()
        .any(|line| line.trim() == marker)
}

fn latency(name: &str, samples: &mut [f64]) -> String {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    format!(
        "{name}_p50_ms={:.6} {name}_p99_ms={:.6} {name}_max_ms={:.6}",
        samples[n / 2 - 1],
        samples[n * 99 / 100 - 1],
        samples[n - 1]
    )
}

impl Bench<'_> {
    fn start(&mut self, mode: &str, key: &str, extra: &str) -> Arc<TerminalMirror> {
        let id = self.daemon.shell(&self.client).id;
        self.sessions.push(id.clone());
        let args = format!("--bench-helper {mode} {key}.ready {extra}");
        #[cfg(unix)]
        let command = format!(
            "exec '{}' {args}\n",
            std::env::current_exe()
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\'', "'\\''")
        );
        #[cfg(windows)]
        let command = format!("bh.exe {args}\r\n");
        self.client.input(&id, command.as_bytes()).unwrap();
        let ready = self.daemon.root.path().join(format!("{key}.ready"));
        self.wake.until(20, key, || {
            ready.exists()
                && self
                    .bridge
                    .session(&id)
                    .is_some_and(|m| contains(&m, "BENCH_READY"))
                && self.counters.settled(&id)
        });
        self.bridge.session(&id).unwrap()
    }

    fn echo(&self, mirror: &TerminalMirror, n: usize) -> String {
        let mut calls = Vec::with_capacity(n);
        let mut echoes = Vec::with_capacity(n);
        for i in 0..n {
            let col = i % 67;
            if col == 0 {
                self.client.input(mirror.session_id(), b"\r").unwrap();
                self.wake.until(5, "cursor reset", || {
                    mirror
                        .viewport_snapshot()
                        .view()
                        .raw_cursor_point()
                        .column
                        .0
                        == 0
                });
            }
            let character = char::from(b'A' + (i % 26) as u8);
            let text = character.to_string();
            let before = mirror.output_activity().last_seq;
            let start = Instant::now();
            mirror.send_text(&text).unwrap();
            calls.push(start.elapsed().as_secs_f64() * 1000.0);
            self.wake.until(5, "echo cell", || {
                if mirror.output_activity().last_seq <= before {
                    return false;
                }
                let snapshot = mirror.viewport_snapshot();
                let view = snapshot.view();
                let mut point = view.raw_cursor_point();
                if point.column.0 != col + 1 {
                    return false;
                }
                point.column.0 = col;
                view.cell(point).is_some_and(|cell| cell.c() == character)
            });
            echoes.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        format!(
            "samples={n} echo_unit=ms {} {}",
            latency("call", &mut calls),
            latency("echo", &mut echoes)
        )
    }

    fn quiet(&mut self) -> String {
        let echo = self.start("echo", "w1", "");
        let _view = echo.view();
        let ids = [echo.session_id().to_owned()];
        self.counters.begin(&ids);
        let timing = self.echo(&echo, 10_000);
        let counts = self.counters.end(&ids);
        assert_eq!(counts.observations, 0);
        assert_eq!(counts.typed_inputs, 10_000);
        format!("{timing} {}", counts.metrics())
    }

    fn burst(&mut self) -> String {
        let mut payload = fs::File::create(self.daemon.root.path().join("burst.dat")).unwrap();
        let block = format!("{}\r\n", "x".repeat(78)).repeat(8192);
        for _ in 0..BURST_BYTES / block.len() {
            payload.write_all(block.as_bytes()).unwrap();
        }
        assert_eq!(payload.metadata().unwrap().len(), BURST_BYTES as u64);
        drop(payload);
        let burst = self.start("burst", "w2", "burst.dat");
        let _view = burst.view();
        let ids = [burst.session_id().to_owned()];
        self.counters.begin(&ids);
        let start = Instant::now();
        self.client.input(burst.session_id(), b"G").unwrap();
        self.wake
            .until(180, "BENCH_DONE", || contains(&burst, "BENCH_DONE"));
        let elapsed = start.elapsed().as_secs_f64();
        let counts = self.counters.end(&ids);
        format!("burst_bytes={BURST_BYTES} burst_seconds={elapsed:.6} burst_unit=mib_per_second burst_mib_per_second={:.6} {}", 50.0 / elapsed, counts.metrics())
    }

    fn stop_sender(&mut self) -> usize {
        let Some((stop, worker)) = self.sender.take() else {
            return 0;
        };
        drop(stop);
        let count = worker.join();
        if thread::panicking() {
            0
        } else {
            count.unwrap()
        }
    }

    fn contended(&mut self, key: &str, busy: bool) -> String {
        let root = self.daemon.root.path();
        let first = self.sessions.len();
        let mut streams = Vec::new();
        for i in 0..4 {
            let mode = if busy && i == 0 {
                "stream-echo"
            } else {
                "stream"
            };
            let name = format!("{key}-{i}");
            self.stops.push(root.join(format!("{name}.stop")));
            let extra = format!("{name}.go {name}.stop {name}.stats");
            streams.push(self.start(mode, &name, &extra));
        }
        let echo = self.start("echo", key, "");
        let _view = echo.view();
        let seqs = || {
            streams
                .iter()
                .map(|m| m.output_activity().last_seq)
                .collect::<Vec<_>>()
        };
        let advanced = |before: &[u64]| seqs().iter().zip(before).all(|(a, b)| a > b);
        let initial = seqs();
        for i in 0..4 {
            fs::write(root.join(format!("{key}-{i}.go")), []).unwrap();
        }
        self.wake
            .until(10, "four active streams", || advanced(&initial));
        let before = seqs();
        self.counters.begin(&self.sessions[first..]);
        if busy {
            let mirror = streams[0].clone();
            let (stop, rx) = mpsc::channel();
            self.sender = Some((
                stop,
                thread::spawn(move || {
                    let mut sent = 0;
                    loop {
                        mirror.send_text("W").unwrap();
                        sent += 1;
                        if !matches!(
                            rx.recv_timeout(Duration::from_millis(1)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ) {
                            return sent;
                        }
                    }
                }),
            ));
        }
        let timing = self.echo(&echo, 2_000);
        let sent = self.stop_sender();
        let counts = self.counters.end(&self.sessions[first..]);
        assert!(advanced(&before), "stream stalled during {key}");
        if busy {
            self.client.input(streams[0].session_id(), &[4]).unwrap();
            assert!(sent > 0);
        }
        for stop in &self.stops {
            fs::write(stop, []).unwrap();
        }
        self.stops.clear();
        let mut bytes = Vec::new();
        let mut consumed = 0;
        for i in 0..4 {
            let stats = root.join(format!("{key}-{i}.stats"));
            self.wake.until(65, "stream stats", || stats.exists());
            let report = fs::read_to_string(stats).unwrap();
            let value = |field: &str| {
                report
                    .split_whitespace()
                    .find_map(|s| s.strip_prefix(field))
                    .unwrap()
                    .parse::<usize>()
                    .unwrap()
            };
            assert_eq!(value("timed_out="), 0);
            bytes.push(value("streamed_bytes="));
            consumed += value("inputs_consumed=");
        }
        assert_eq!(sent, consumed);
        assert_eq!(counts.observations, 0);
        assert_eq!(counts.typed_inputs, 2_000 + sent);
        format!("{timing} {} streamed_bytes={} stream_bytes={} busy_inputs_sent={sent} busy_inputs_consumed={consumed}",
            counts.metrics(), bytes.iter().sum::<usize>(), bytes.iter().map(usize::to_string).collect::<Vec<_>>().join(","))
    }
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--bench-helper") {
        helper::run(&args[1..]);
        return;
    }
    if !should_run_bench(WORKLOAD) {
        return;
    }
    let mut daemon = Daemon::new();
    #[cfg(windows)]
    fs::copy(
        std::env::current_exe().unwrap(),
        daemon.root.path().join("bh.exe"),
    )
    .unwrap();
    let socket = daemon.start();
    let counters = Counters::default();
    let client = DaemonClient::new(Arc::new(CountingTransport {
        socket: socket.clone(),
        counters: counters.clone(),
        observer: Mutex::default(),
    }));
    let wake = Arc::new(Wake::default());
    let notify = wake.clone();
    let bridge = TerminalBridge::new(client.clone(), Arc::new(move || notify.notify())).unwrap();
    let mut bench = Bench {
        daemon: &daemon,
        health: Health::start(&client),
        client,
        bridge,
        wake,
        counters,
        sessions: vec![],
        stops: vec![],
        sender: None,
    };
    let results = [
        bench.quiet(),
        bench.burst(),
        bench.contended("w3", false),
        bench.contended("w4", true),
    ];
    bench.health.finish();
    drop(bench);
    socket.shutdown(true).unwrap();
    daemon.stopped();
    for (i, result) in results.iter().enumerate() {
        println!(
            "workload={WORKLOAD} platform={} arch={} grid=80x24 window=W{} errors=0 {result}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            i + 1
        );
    }
}
