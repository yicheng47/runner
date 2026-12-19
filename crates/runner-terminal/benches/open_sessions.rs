use std::sync::{Arc, Mutex};
use std::time::Instant;

use runner_core::protocol::terminal::{
    TerminalAttachment, TerminalFrame, TerminalMetadata, TerminalSnapshot, TerminalSubscription,
};
use runner_core::protocol::{
    ClientError, DaemonClient, EventSubscription, Request, Response, Transport,
};
use runner_terminal::input_state::InputObservation;
use runner_terminal::terminal::{
    ClipboardTarget, HostResult, ModelOptions, TerminalHost, TerminalMirror, TerminalModel,
};

const WORKLOAD: &str = "open_sessions";
const SESSIONS: usize = 25;
const COLS: u16 = 120;
const ROWS: u16 = 40;
const HISTORY_LINES: usize = 2_000;
const FEED_ROUNDS: u64 = 20;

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

struct BenchHost;

impl TerminalHost for BenchHost {
    fn write_input(&self, _: &str, _: &[u8]) -> HostResult<()> {
        Ok(())
    }

    fn write_reply(&self, _: &str, _: &[u8]) -> HostResult<()> {
        Ok(())
    }

    fn report_input_state(&self, _: &str, _: InputObservation) {}

    fn set_live_title(&self, _: &str, _: &str) -> HostResult<()> {
        Ok(())
    }

    fn resize(&self, _: &str, _: u16, _: u16) -> HostResult<()> {
        Ok(())
    }

    fn is_local_host(&self, _: &str) -> bool {
        true
    }

    fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
}

type SharedFrameSink = Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>;

struct BenchQueue {
    sink: Mutex<Option<SharedFrameSink>>,
}

struct BenchFrames {
    queue: Arc<BenchQueue>,
}

impl TerminalSubscription for BenchFrames {
    fn recv(&mut self) -> Result<TerminalFrame, ClientError> {
        Err(ClientError::msg("push-only bench frames"))
    }

    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        let queue = Arc::clone(&self.queue);
        Arc::new(move || {
            if let Some(sink) = queue.sink.lock().unwrap().take() {
                let _ = sink(None);
            }
        })
    }

    fn install_sink(&mut self, sink: runner_core::protocol::terminal::FrameSink) -> bool {
        *self.queue.sink.lock().unwrap() = Some(Arc::from(sink));
        true
    }
}

struct BenchTransport {
    snapshot: Mutex<Option<TerminalSnapshot>>,
    frames: Mutex<Option<BenchFrames>>,
}

impl Transport for BenchTransport {
    fn call(&self, _: Request) -> Result<Response, ClientError> {
        Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
    }

    fn subscribe(&self) -> Box<dyn EventSubscription> {
        unreachable!()
    }

    fn attach(&self, _: &str) -> Result<TerminalAttachment, ClientError> {
        Ok(TerminalAttachment {
            subscriber_id: 1,
            snapshot: self.snapshot.lock().unwrap().take().unwrap(),
            frames: Box::new(self.frames.lock().unwrap().take().unwrap()),
        })
    }
}

#[cfg(target_os = "macos")]
fn process_rss_kib_and_threads() -> (Option<u64>, Option<u64>) {
    let pid = std::process::id().to_string();
    let rss = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&kib| kib > 0);
    let threads = std::process::Command::new("ps")
        .args(["-M", "-p", &pid])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.lines().count().checked_sub(1))
        .filter(|&count| count > 0)
        .map(|count| count as u64);
    (rss, threads)
}

#[cfg(target_os = "linux")]
fn process_rss_kib_and_threads() -> (Option<u64>, Option<u64>) {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return (None, None);
    };
    let mut rss = None;
    let mut threads = None;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|&kib| kib > 0);
        } else if let Some(rest) = line.strip_prefix("Threads:") {
            threads = rest.trim().parse::<u64>().ok().filter(|&count| count > 0);
        }
    }
    (rss, threads)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn process_rss_kib_and_threads() -> (Option<u64>, Option<u64>) {
    (None, None)
}

fn fmt_opt_u64(value: Option<u64>) -> String {
    value
        .map(|v| v.to_string())
        .unwrap_or_else(|| "unavailable".to_owned())
}

fn fmt_delta_mib(after: Option<u64>, before: Option<u64>) -> String {
    match (after, before) {
        (Some(after), Some(before)) => {
            format!("{:.2}", after.saturating_sub(before) as f64 / 1024.0)
        }
        _ => "unavailable".to_owned(),
    }
}

fn main() {
    if !should_run_bench(WORKLOAD) {
        return;
    }

    let (base_rss, base_threads) = process_rss_kib_and_threads();
    let host: Arc<dyn TerminalHost> = Arc::new(BenchHost);
    let mut models = Vec::with_capacity(SESSIONS);
    let mut mirrors = Vec::with_capacity(SESSIONS);
    let mut queues = Vec::with_capacity(SESSIONS);

    for i in 0..SESSIONS {
        let id = format!("bench-{i:02}");
        let model = TerminalModel::new(
            Arc::clone(&host),
            id.clone(),
            COLS,
            ROWS,
            ModelOptions::default(),
        )
        .unwrap();
        let initial_snap = model.snapshot(0);
        let queue = Arc::new(BenchQueue {
            sink: Mutex::new(None),
        });
        let transport = Arc::new(BenchTransport {
            snapshot: Mutex::new(Some(initial_snap)),
            frames: Mutex::new(Some(BenchFrames {
                queue: Arc::clone(&queue),
            })),
        });
        let mirror =
            TerminalMirror::attach(DaemonClient::new(transport), id, Arc::new(|| {})).unwrap();
        models.push(model);
        mirrors.push(mirror);
        queues.push(queue);
    }
    let (idle_rss, idle_threads) = process_rss_kib_and_threads();

    // Feed 2,000 realistic colored lines into each model & mirror (hidden first).
    let mut payload = Vec::with_capacity(HISTORY_LINES * 96);
    for line in 0..HISTORY_LINES {
        payload.extend_from_slice(
            format!(
                "\x1b[32m[{line:04}]\x1b[0m \x1b[1mrunner\x1b[0m src/terminal/model.rs:{line} \x1b[36mstatus=working\x1b[0m\r\n"
            )
            .as_bytes(),
        );
    }
    for (model, mirror) in models.iter().zip(mirrors.iter()) {
        model.feed_output(1, &payload);
        mirror.test_feed(1, &payload);
    }
    let (populated_rss, populated_threads) = process_rss_kib_and_threads();

    // 1. Hidden mirrors (`viewers == 0`): lazy viewport publishing skips RenderState::update.
    let mut model_feed_us = Vec::with_capacity(SESSIONS * FEED_ROUNDS as usize);
    let mut hidden_mirror_feed_us = Vec::with_capacity(SESSIONS * FEED_ROUNDS as usize);
    for round in 0..FEED_ROUNDS {
        let seq = 2 + round;
        let line = format!("\x1b[33mhidden {round:02}\x1b[0m hello from hidden benchmark\r\n");
        for (model, mirror) in models.iter().zip(mirrors.iter()) {
            let t0 = Instant::now();
            model.feed_output(seq, line.as_bytes());
            model_feed_us.push(t0.elapsed().as_secs_f64() * 1e6);

            let t1 = Instant::now();
            mirror.test_feed(seq, line.as_bytes());
            hidden_mirror_feed_us.push(t1.elapsed().as_secs_f64() * 1e6);
        }
    }

    // 2. Visible mirrors (`viewers == 1`): publish ViewportSnapshot per output chunk + published-slot Arc::clone reads.
    let views: Vec<_> = mirrors.iter().map(|m| m.view()).collect();
    let mut visible_mirror_feed_us = Vec::with_capacity(SESSIONS * FEED_ROUNDS as usize);
    let mut paint_read_ns = Vec::with_capacity(SESSIONS * FEED_ROUNDS as usize * 2);
    for round in 0..FEED_ROUNDS {
        let seq = 30 + round;
        let line = format!("\x1b[33mvisible {round:02}\x1b[0m hello from visible benchmark\r\n");
        for mirror in &mirrors {
            let t1 = Instant::now();
            mirror.test_feed(seq, line.as_bytes());
            visible_mirror_feed_us.push(t1.elapsed().as_secs_f64() * 1e6);

            for _ in 0..2 {
                let t2 = Instant::now();
                let snap = mirror.viewport_snapshot();
                std::hint::black_box(snap.cols());
                paint_read_ns.push(t2.elapsed().as_secs_f64() * 1e9);
            }
        }
    }
    drop(views);

    let mut encode_us = Vec::with_capacity(SESSIONS);
    let mut decode_us = Vec::with_capacity(SESSIONS);
    let mut snap_sizes = Vec::with_capacity(SESSIONS);
    for model in &models {
        let t0 = Instant::now();
        let snap = model.snapshot(100);
        encode_us.push(t0.elapsed().as_secs_f64() * 1e6);
        snap_sizes.push(snap.bytes.len());

        let t1 = Instant::now();
        let decoded = runner_terminal::replay::Terminal::from_snapshot(&snap).unwrap();
        decode_us.push(t1.elapsed().as_secs_f64() * 1e6);
        std::hint::black_box(decoded.history_size());
    }

    let pct = |xs: &mut Vec<f64>, p: f64| {
        xs.sort_by(f64::total_cmp);
        let idx = ((xs.len() as f64 - 1.0) * p).round() as usize;
        xs[idx]
    };

    drop(mirrors);
    drop(queues);
    for model in &models {
        for worker in model.stop_workers() {
            worker.join().unwrap();
        }
    }
    drop(models);
    let (after_rss, after_threads) = process_rss_kib_and_threads();

    println!(
        "workload={WORKLOAD} platform={} arch={} sessions={SESSIONS} grid={COLS}x{ROWS} history_lines={HISTORY_LINES} feed_samples={} paint_read_samples={} snapshot_samples={} errors=0 \
         base_rss_kib={} base_threads={} \
         idle_rss_kib={} idle_delta_mib={} idle_threads={} \
         populated_rss_kib={} populated_delta_mib={} populated_threads={} \
         after_shutdown_rss_kib={} after_shutdown_threads={} \
         model_feed_p50_us={:.1} model_feed_p99_us={:.1} \
         hidden_mirror_feed_p50_us={:.1} hidden_mirror_feed_p99_us={:.1} \
         visible_mirror_feed_p50_us={:.1} visible_mirror_feed_p99_us={:.1} \
         paint_read_p50_ns={:.0} paint_read_p99_ns={:.0} \
         snap_bytes_avg={} snap_encode_p50_us={:.1} snap_decode_p50_us={:.1}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        model_feed_us.len(),
        paint_read_ns.len(),
        snap_sizes.len(),
        fmt_opt_u64(base_rss),
        fmt_opt_u64(base_threads),
        fmt_opt_u64(idle_rss),
        fmt_delta_mib(idle_rss, base_rss),
        fmt_opt_u64(idle_threads),
        fmt_opt_u64(populated_rss),
        fmt_delta_mib(populated_rss, base_rss),
        fmt_opt_u64(populated_threads),
        fmt_opt_u64(after_rss),
        fmt_opt_u64(after_threads),
        pct(&mut model_feed_us, 0.50),
        pct(&mut model_feed_us, 0.99),
        pct(&mut hidden_mirror_feed_us, 0.50),
        pct(&mut hidden_mirror_feed_us, 0.99),
        pct(&mut visible_mirror_feed_us, 0.50),
        pct(&mut visible_mirror_feed_us, 0.99),
        pct(&mut paint_read_ns, 0.50),
        pct(&mut paint_read_ns, 0.99),
        snap_sizes.iter().sum::<usize>() / snap_sizes.len().max(1),
        pct(&mut encode_us, 0.50),
        pct(&mut decode_us, 0.50),
    );
}
