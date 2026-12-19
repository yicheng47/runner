#[cfg(unix)]
#[path = "../tests/common/daemon.rs"]
mod daemon_fixture;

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

#[cfg(not(unix))]
fn main() {
    if !should_run_bench(WORKLOAD) {
        return;
    }
    println!(
        "workload={WORKLOAD} platform={} arch={} status=unsupported reason=\"unix socket shell benchmark requires unix\"",
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
}

#[cfg(unix)]
fn main() {
    use std::io::Write;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use daemon_fixture::Daemon;
    use runner_core::protocol::DaemonClient;
    use runner_terminal::terminal::{TerminalBridge, TerminalMirror};

    if !should_run_bench(WORKLOAD) {
        return;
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

        fn until(&self, timeout: Duration, ready: impl Fn() -> bool) {
            let deadline = Instant::now() + timeout;
            loop {
                let observed = *self.tick.lock().unwrap();
                if ready() {
                    return;
                }
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "socket_terminal benchmark timeout");
                let tick = self.tick.lock().unwrap();
                drop(
                    self.changed
                        .wait_timeout_while(tick, left, |tick| *tick == observed)
                        .unwrap(),
                );
            }
        }
    }

    struct SessionCleanup {
        client: DaemonClient,
        sessions: Vec<String>,
    }

    impl Drop for SessionCleanup {
        fn drop(&mut self) {
            for id in &self.sessions {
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

    const ECHO_SAMPLES: usize = 10_000;
    const BURST_BYTES: usize = 50 * 1024 * 1024;

    let mut daemon = Daemon::new();
    let socket = daemon.start();
    let client = socket.client();
    let mut cleanup = SessionCleanup {
        client: client.clone(),
        sessions: Vec::new(),
    };
    let wake = Arc::new(Wake::default());
    let notify = wake.clone();
    let bridge = TerminalBridge::new(client.clone(), Arc::new(move || notify.notify())).unwrap();
    let mut cat = |script: &str| {
        let shell = daemon.shell(&client);
        cleanup.sessions.push(shell.id.clone());
        let mirror = bridge.attach(&shell.id).unwrap();
        let view = mirror.view();
        client
            .input(&shell.id, format!("{script}\n").as_bytes())
            .unwrap();
        wake.until(Duration::from_secs(10), || contains(&mirror, "BENCH_READY"));
        drop(view);
        mirror
    };

    let echo = cat("stty raw -echo; printf 'BENCH_READY\\r\\n'; exec cat");
    let echo_view = echo.view();
    let mut samples = Vec::with_capacity(ECHO_SAMPLES);
    for i in 0..ECHO_SAMPLES {
        let character = char::from(b'A' + (i % 26) as u8);
        let before = echo.output_activity().last_seq;
        let start = Instant::now();
        echo.send_text(&character.to_string()).unwrap();
        wake.until(Duration::from_secs(5), || {
            echo.output_activity().last_seq > before
        });
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        echo.with_screen(|screen| {
            let view = screen.view();
            let mut point = view.raw_cursor_point();
            if !view.cursor_input_needs_wrap() {
                point.column.0 -= 1;
            }
            assert_eq!(view.cell(point).unwrap().c(), character, "cat echo {i}");
        });
    }
    samples.sort_by(f64::total_cmp);

    let mut burst_file = tempfile::NamedTempFile::new_in(daemon.root.path()).unwrap();
    let mut line = vec![b'x'; 79];
    line.push(b'\n');
    let block = line.repeat(8192);
    for _ in 0..BURST_BYTES / block.len() {
        burst_file.write_all(&block).unwrap();
    }
    burst_file
        .write_all(&block[..BURST_BYTES % block.len()])
        .unwrap();
    burst_file.flush().unwrap();
    let path = burst_file.path().to_str().unwrap().replace('\'', "'\\''");
    let burst = cat(&format!(
        "stty raw -echo; printf 'BENCH_READY\\r\\n'; read start; cat '{path}'; printf '\\r\\nBENCH_DONE\\r\\n'; exec cat"
    ));
    let burst_view = burst.view();
    let start = Instant::now();
    burst.write_user_bytes(b"\n").unwrap();
    wake.until(Duration::from_secs(180), || contains(&burst, "BENCH_DONE"));
    let elapsed = start.elapsed().as_secs_f64();

    println!(
        "workload={WORKLOAD} platform={} arch={} grid=80x24 samples={} errors=0 echo_unit=ms echo_p50_ms={:.6} echo_p99_ms={:.6} burst_bytes={BURST_BYTES} burst_seconds={:.6} burst_unit=mib_per_second burst_mib_per_second={:.6}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        samples.len(),
        samples[4999],
        samples[9899],
        elapsed,
        50.0 / elapsed,
    );

    drop((echo_view, burst_view));
    drop(cleanup);
    socket.shutdown(true).unwrap();
    daemon.stopped();
}
