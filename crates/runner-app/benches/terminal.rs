const WORKLOAD: &str = "terminal";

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
        "workload={WORKLOAD} platform={} arch={} status=unsupported reason=\"in-process PTY shell benchmark requires unix\"",
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
}

#[cfg(unix)]
fn main() {
    use std::collections::HashMap;
    use std::io::Write as _;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use runner_daemon::daemon::boot::{boot_core, NativePaths};
    use runner_daemon::model::Role;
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
                let tick = self.tick.lock().unwrap();
                let observed = *tick;
                drop(tick);
                if ready() {
                    return;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(!remaining.is_zero(), "terminal benchmark timed out");
                let tick = self.tick.lock().unwrap();
                let (_tick, _) = self
                    .changed
                    .wait_timeout_while(tick, remaining, |tick| *tick == observed)
                    .unwrap();
            }
        }
    }

    struct SessionCleanup {
        core: runner_daemon::AppCore,
        sessions: Vec<String>,
    }

    impl Drop for SessionCleanup {
        fn drop(&mut self) {
            for id in &self.sessions {
                let _ = self.core.sessions.kill(id);
            }
            self.core.sessions.drain_terminal_workers();
        }
    }

    fn contains(terminal: &TerminalMirror, text: &str) -> bool {
        terminal.visible_lines().join("\n").contains(text)
    }

    fn spawn_cat(
        core: &runner_daemon::AppCore,
        bridge: &TerminalBridge,
        wake: &Wake,
        cleanup: &mut SessionCleanup,
        script: &str,
    ) -> Arc<TerminalMirror> {
        let role = Role {
            id: "runtime:shell".into(),
            handle: format!("bench-{}", core.sessions.live_session_ids().len()),
            display_name: "Terminal benchmark".into(),
            runtime: "shell".into(),
            command: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            working_dir: None,
            system_prompt: None,
            env: HashMap::new(),
            model: None,
            effort: None,
            codex_speed: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        let spawned = core
            .sessions
            .spawn_direct(
                &role,
                runner_daemon::session::DirectLaunch {
                    cols: Some(80),
                    rows: Some(24),
                    runtime_direct: true,
                    ..Default::default()
                },
                &core.app_data_dir,
                Arc::clone(&core.db),
                Arc::new(core.session_events()),
            )
            .unwrap();
        cleanup.sessions.push(spawned.id.clone());
        let terminal = bridge.attach(&spawned.id).unwrap();
        let view = terminal.view();
        wake.until(Duration::from_secs(10), || {
            contains(&terminal, "BENCH_READY")
        });
        drop(view);
        terminal
    }

    const ECHO_SAMPLES: usize = 10_000;
    const BURST_BYTES: usize = 50 * 1024 * 1024;

    let temp = tempfile::tempdir().unwrap();
    let core = boot_core(
        &NativePaths::new(temp.path().join("data"), temp.path().join("logs")),
        Vec::new(),
    )
    .unwrap();
    let mut cleanup = SessionCleanup {
        core: core.clone(),
        sessions: Vec::new(),
    };
    let wake = Arc::new(Wake::default());
    let notify = Arc::clone(&wake);
    let bridge = TerminalBridge::new(
        runner_daemon::daemon::InProcessTransport::client(core.clone()),
        Arc::new(move || notify.notify()),
    )
    .unwrap();

    let echo = spawn_cat(
        &core,
        &bridge,
        &wake,
        &mut cleanup,
        "stty raw -echo; printf 'BENCH_READY\r\n'; exec cat",
    );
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
        samples.push(start.elapsed().as_secs_f64() * 1_000.0);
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

    let mut burst_file = tempfile::NamedTempFile::new_in(temp.path()).unwrap();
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
    let burst = spawn_cat(
        &core,
        &bridge,
        &wake,
        &mut cleanup,
        &format!(
            "stty raw -echo; printf 'BENCH_READY\r\n'; read start; cat '{path}'; printf '\r\nBENCH_DONE\r\n'; exec cat"
        ),
    );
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
}
