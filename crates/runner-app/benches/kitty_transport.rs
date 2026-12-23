const WORKLOAD: &str = "kitty_transport";

fn should_run_bench(args: &[String], name: &str) -> bool {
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !should_run_bench(&args, WORKLOAD) {
        return;
    }
    println!(
        "workload={WORKLOAD} platform={} arch={} status=unsupported reason=\"two-process unix socket and shared-memory Kitty benchmark requires unix\"",
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
}

#[cfg(unix)]
fn main() {
    use std::collections::{HashMap, HashSet};
    use std::io::{Read as _, Write as _};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Condvar, Mutex, RwLock};
    use std::time::{Duration, Instant};

    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use runner_app::bench_support::KittyBenchWindow;
    use runner_core::app_paths::IpcEndpoint;
    use runner_core::protocol::socket::SocketTransport;
    use runner_core::protocol::terminal::{graphics_bench as bench, TerminalFrame};
    use runner_core::protocol::wire;
    use runner_daemon::session::runtime::{
        OutputStream, RuntimeOutput, RuntimeResult, RuntimeSession, SessionRuntime, SessionStatus,
        SpawnSpec,
    };
    use runner_daemon::{db, event_bus, events, router, session, shell_path, windows, AppCore};
    use runner_terminal::kitty::transport::{
        current_process_metrics, shm_consumed, write_shm_object,
    };
    use runner_terminal::terminal::TerminalMirror;

    const LOGICAL_WIDTH: f32 = 824.0;
    const LOGICAL_HEIGHT: f32 = 600.0;
    const SCALE_FACTOR: f32 = 2.0;
    const CHILD_TIMEOUT: Duration = Duration::from_secs(90);

    #[derive(Default)]
    struct RecordingRuntime {
        outputs: Mutex<HashMap<String, std::sync::mpsc::Sender<RuntimeOutput>>>,
    }

    impl SessionRuntime for RecordingRuntime {
        fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
            let (tx, rx) = std::sync::mpsc::channel();
            self.outputs
                .lock()
                .unwrap()
                .insert(spec.session_id.clone(), tx);
            Ok((
                RuntimeSession {
                    runtime: "recording".into(),
                    session_id: spec.session_id,
                },
                OutputStream::new(rx, Arc::new(AtomicBool::new(false))),
            ))
        }

        fn stop(&self, session: &RuntimeSession) -> RuntimeResult<()> {
            self.outputs.lock().unwrap().remove(&session.session_id);
            Ok(())
        }

        fn send_bytes(&self, _: &RuntimeSession, _: &[u8]) -> RuntimeResult<()> {
            Ok(())
        }

        fn send_key(&self, _: &RuntimeSession, _: &str) -> RuntimeResult<()> {
            Ok(())
        }

        fn resize(&self, _: &RuntimeSession, _: u16, _: u16, _: u16, _: u16) -> RuntimeResult<()> {
            Ok(())
        }

        fn status(&self, _: &RuntimeSession) -> RuntimeResult<Option<SessionStatus>> {
            Ok(Some(SessionStatus {
                alive: true,
                ..Default::default()
            }))
        }
    }

    struct BenchCore {
        core: AppCore,
        runtime: Arc<RecordingRuntime>,
    }

    impl Drop for BenchCore {
        fn drop(&mut self) {
            let ids: Vec<String> = self
                .runtime
                .outputs
                .lock()
                .unwrap()
                .keys()
                .cloned()
                .collect();
            let _ = self.core.sessions.kill_many(&ids);
            self.core.sessions.drain_terminal_workers();
        }
    }

    fn build_core(root: &Path, runtime: Arc<RecordingRuntime>) -> BenchCore {
        let app_data_dir = root.join("app-data");
        std::fs::create_dir_all(&app_data_dir).unwrap();
        let pool = Arc::new(db::open_fixture_pool(&app_data_dir.join("runner.db")).unwrap());
        let runtime_shell_env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
        let runtime_discovery =
            Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
        let events = events::EventChannel::new();
        let sessions = session::SessionManager::new(
            Arc::clone(&runtime_shell_env),
            Arc::clone(&runtime_discovery),
            Arc::clone(&runtime) as Arc<dyn SessionRuntime>,
        );
        sessions.set_runtime_events(events.clone());
        let uploads = Arc::new(runner_daemon::companion::uploads::UploadStore::new(
            &app_data_dir,
        ));
        let core = AppCore {
            files: Arc::new(runner_daemon::files::FilesService::new(
                runtime_shell_env.clone(),
                events.clone(),
            )),
            uploads,
            remote: Default::default(),
            db: pool,
            app_data_dir,
            sessions,
            runtime_shell_env,
            runtime_discovery,
            wsl: Arc::new(runner_daemon::wsl::WslService::new()),
            usage: Arc::new(runner_daemon::usage::UsageService::without_fetch()),
            telemetry: Arc::new(runner_daemon::telemetry::TelemetryService::without_network()),
            claude_accounts: Arc::new(
                runner_daemon::runtimes::claude_code::accounts::AccountService::without_authentication(
                ),
            ),
            buses: event_bus::BusRegistry::new(),
            routers: router::RouterRegistry::new(),
            mission_roster_locks: Default::default(),
            mission_question_locks: Default::default(),
            mission_grid_hint: Arc::new(Mutex::new(None)),
            windows: Arc::new(windows::WindowRegistry::new()),
            events,
            session_event_observer: Default::default(),
            reports: Default::default(),
            app_version: "0.0.0-bench".into(),
        };
        BenchCore { core, runtime }
    }

    fn probe_role(core: &AppCore) -> runner_daemon::model::Role {
        runner_daemon::ops::role::create(
            &core.db.get().unwrap(),
            runner_daemon::ops::role::CreateRoleInput {
                handle: "kitty-bench-probe".into(),
                display_name: "Kitty bench probe".into(),
                runtime: runner_daemon::model::Runtime::Trae,
                command: "probe".into(),
                args: Vec::new(),
                working_dir: None,
                system_prompt: None,
                env: HashMap::from([
                    (
                        "TRAE_HOME".into(),
                        core.app_data_dir
                            .join("trae-home")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    (
                        "TRAECLI_HOME".into(),
                        core.app_data_dir
                            .join("trae-home/cli")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                ]),
                model: None,
                effort: None,
                codex_speed: None,
                permission_mode: runner_daemon::router::runtime::PermissionMode::Auto,
            },
        )
        .unwrap()
    }

    struct ChildGuard {
        child: Option<Child>,
        stdout_reader: Option<std::thread::JoinHandle<String>>,
        stderr_reader: Option<std::thread::JoinHandle<String>>,
    }

    impl ChildGuard {
        fn spawn(mut cmd: Command) -> Self {
            let mut child = cmd
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let stdout = child.stdout.take().unwrap();
            let stderr = child.stderr.take().unwrap();
            let stdout_reader = std::thread::spawn(move || {
                let mut buf = String::new();
                let mut reader = stdout;
                let _ = reader.read_to_string(&mut buf);
                buf
            });
            let stderr_reader = std::thread::spawn(move || {
                let mut buf = String::new();
                let mut reader = stderr;
                let _ = reader.read_to_string(&mut buf);
                buf
            });
            Self {
                child: Some(child),
                stdout_reader: Some(stdout_reader),
                stderr_reader: Some(stderr_reader),
            }
        }

        fn wait_with_timeout(
            mut self,
            timeout: Duration,
            label: &str,
        ) -> (ExitStatus, String, String) {
            let deadline = Instant::now() + timeout;
            let status = loop {
                if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
                    break status;
                }
                if Instant::now() >= deadline {
                    let _ = self.child.as_mut().unwrap().kill();
                    let _ = self.child.as_mut().unwrap().wait();
                    let stdout = self
                        .stdout_reader
                        .take()
                        .and_then(|h| h.join().ok())
                        .unwrap_or_default();
                    let stderr = self
                        .stderr_reader
                        .take()
                        .and_then(|h| h.join().ok())
                        .unwrap_or_default();
                    panic!("{label} timed out after {timeout:?}:\nstdout:\n{stdout}\nstderr:\n{stderr}");
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            self.child = None;
            let stdout = self
                .stdout_reader
                .take()
                .and_then(|h| h.join().ok())
                .unwrap_or_default();
            let stderr = self
                .stderr_reader
                .take()
                .and_then(|h| h.join().ok())
                .unwrap_or_default();
            (status, stdout, stderr)
        }
    }

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(child) = self.child.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
            if let Some(h) = self.stdout_reader.take() {
                let _ = h.join();
            }
            if let Some(h) = self.stderr_reader.take() {
                let _ = h.join();
            }
        }
    }

    fn arg_value(args: &[String], flag: &str) -> Option<String> {
        args.windows(2)
            .find_map(|pair| (pair[0] == flag).then(|| pair[1].clone()))
    }

    fn fmt_rss_mib(bytes: u64) -> String {
        if bytes == 0 {
            "unavailable".to_owned()
        } else {
            format!("{:.2}", bytes as f64 / (1024.0 * 1024.0))
        }
    }

    fn fmt_opt_mib(bytes: Option<u64>) -> String {
        bytes
            .filter(|&b| b > 0)
            .map(|b| format!("{:.2}", b as f64 / (1024.0 * 1024.0)))
            .unwrap_or_else(|| "unavailable".to_owned())
    }

    fn fmt_disk_delta(before: Option<u64>, after: Option<u64>) -> String {
        match (before, after) {
            (Some(b), Some(a)) => a.saturating_sub(b).to_string(),
            _ => "unavailable".to_owned(),
        }
    }

    fn parse_kv(line: &str, key: &str) -> String {
        line.split_whitespace()
            .find_map(|tok| tok.strip_prefix(&format!("{key}=")))
            .unwrap_or_else(|| panic!("missing key {key} in {line:?}"))
            .to_owned()
    }

    fn report(dir: &Path, hz: usize) {
        let mut samples = Vec::new();
        for path in ["daemon.json", "app.json"] {
            samples.extend(
                serde_json::from_slice::<Vec<bench::Sample>>(
                    &std::fs::read(dir.join(path)).unwrap(),
                )
                .unwrap(),
            );
        }
        let stage = |key: &str| {
            samples
                .iter()
                .filter(move |(s, _, _)| s == key)
                .map(|(_, v, t)| (*v, *t))
                .collect::<Vec<_>>()
        };
        let table = |key| stage(key).into_iter().collect::<HashMap<_, _>>();
        let (producer, ingest, route, socket, mirror, prepare, prepared) = (
            table("producer"),
            table("ingest"),
            table("route"),
            table("socket"),
            table("mirror"),
            table("prepare"),
            table("prepared"),
        );
        let mut paints = HashMap::new();
        for (generation, ns) in stage("paint") {
            paints.entry(generation).or_insert(ns);
        }
        let warmup = if hz == 30 { 0 } else { hz as u64 };
        let mut timings = [const { Vec::new() }; 9];
        let markers = table("marker");
        let mut steady = 0;
        let mut final_delay = None;
        for ((seq, _), (generation, published)) in
            stage("prepare").into_iter().zip(stage("publish"))
        {
            let Some(&frame) = markers.get(&seq) else {
                continue;
            };
            if frame < warmup {
                continue;
            }
            let Some(&paint) = paints.get(&generation) else {
                continue;
            };
            let ts = [
                producer[&frame],
                ingest[&seq],
                route[&seq],
                socket[&seq],
                mirror[&seq],
                prepare[&seq],
                prepared[&seq],
                published,
                paint,
            ];
            for (times, window) in timings.iter_mut().zip(ts.windows(2)) {
                times.push(window[1].checked_sub(window[0]).unwrap());
            }
            timings[8].push(paint - ts[0]);
            steady += 1;
            if frame as usize == producer.len() - 1 {
                final_delay = Some(paint - ts[0]);
            }
        }
        assert!(final_delay.is_some(), "final generation never painted");
        let depth = |name| stage(name).iter().map(|s| s.0).max().unwrap_or_default();
        let files = stage("file");
        let resyncs = stage("resync").len();
        let decodes = stage("decode").len();
        println!(
            "BENCH_TRACE hz={hz} warmup={warmup} steady_paints={steady} final_ms={:.3} preparations={decodes} per_paint={:.3} daemon_q={} mailbox_q={} resyncs={resyncs} files={} file_bytes={}",
            final_delay.unwrap() as f64 / 1e6,
            decodes as f64 / paints.len() as f64,
            depth("daemon_queue"),
            depth("mailbox"),
            files.len(),
            files.iter().map(|s| s.0).sum::<u64>()
        );
        assert_eq!(resyncs, 0);
        assert!(files.is_empty());
        for (name, mut stage_samples) in [
            "ingest",
            "route",
            "socket",
            "mirror_queue",
            "mirror_vt",
            "texture",
            "publish",
            "paint",
            "total",
        ]
        .into_iter()
        .zip(timings)
        {
            stage_samples.sort_unstable();
            let pct =
                |p: usize| stage_samples[(stage_samples.len() * p).div_ceil(100) - 1] as f64 / 1e6;
            println!(
                "BENCH_STAGE {name} samples={} unit=ms p50_ms={:.3} p95_ms={:.3}",
                stage_samples.len(),
                pct(50),
                pct(95),
            );
        }
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(role) = arg_value(&args, "--child-role") {
        let dir = PathBuf::from(arg_value(&args, "--dir").expect("missing --dir"));
        let mode_str = arg_value(&args, "--mode").expect("missing --mode");
        let hz: usize = arg_value(&args, "--hz")
            .expect("missing --hz")
            .parse()
            .unwrap();
        let subs: usize = arg_value(&args, "--subs")
            .expect("missing --subs")
            .parse()
            .unwrap();
        let (width, height, warmup, frames) = if hz == 30 {
            (1648, 1200, 0, 90)
        } else {
            (1600, 1080, hz, 10 * hz)
        };
        let total = warmup + frames;
        let frame_bytes = width * height * 4;
        let cadence = Duration::from_secs_f64(1.0 / hz as f64);

        match role.as_str() {
            "daemon" => {
                let runtime = Arc::new(RecordingRuntime::default());
                let core = build_core(&dir, Arc::clone(&runtime));
                let role = probe_role(&core.core);
                let spawned = core
                    .core
                    .sessions
                    .spawn_direct(
                        &role,
                        runner_daemon::session::DirectLaunch {
                            cwd: Some(dir.to_str().unwrap().into()),
                            cols: Some(80),
                            rows: Some(24),
                            ..Default::default()
                        },
                        &core.core.app_data_dir,
                        Arc::clone(&core.core.db),
                        Arc::new(core.core.session_events()),
                    )
                    .unwrap();

                let mut paths = Vec::with_capacity(2);
                for idx in 0..if hz == 30 { 2u8 } else { 0 } {
                    let path = dir.join(format!("bench_src_{idx}.raw"));
                    let mut pixels = vec![0x40u8.wrapping_add(idx * 0x55); frame_bytes];
                    pixels[0] = idx;
                    pixels[3] = 255;
                    let mut file = std::fs::File::create(&path).unwrap();
                    file.write_all(&pixels).unwrap();
                    file.sync_all().unwrap();
                    paths.push(path);
                }

                let sock_path = dir.join("bench.sock");
                let endpoint = IpcEndpoint(sock_path.clone());
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
                let server_core = core.core.clone();
                let server_task = rt.spawn(async move {
                    let _ = runner_daemon::daemon::server::serve_for_bench(
                        server_core,
                        endpoint,
                        shutdown_rx,
                    )
                    .await;
                });

                let bind_deadline = Instant::now() + Duration::from_secs(10);
                while !sock_path.exists() {
                    assert!(
                        Instant::now() < bind_deadline,
                        "bench daemon socket did not bind"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                let ready = serde_json::json!({
                    "session_id": spawned.id,
                    "socket_path": sock_path.to_string_lossy(),
                });
                let ready_tmp = dir.join("ready.json.tmp");
                std::fs::write(&ready_tmp, ready.to_string()).unwrap();
                std::fs::rename(&ready_tmp, dir.join("ready.json")).unwrap();

                let app_ready_path = dir.join("app_ready.json");
                let sub_deadline = Instant::now() + Duration::from_secs(30);
                while !app_ready_path.exists() {
                    assert!(Instant::now() < sub_deadline, "app bench child not ready");
                    std::thread::sleep(Duration::from_millis(5));
                }
                let app_ready: serde_json::Value =
                    serde_json::from_str(&std::fs::read_to_string(&app_ready_path).unwrap())
                        .unwrap();
                let grid_cols = app_ready["cols"].as_u64().unwrap() as u16;
                let grid_rows = app_ready["rows"].as_u64().unwrap() as u16;
                let mut pixels = vec![255u8; frame_bytes];
                let tx = runtime.outputs.lock().unwrap()[&spawned.id].clone();
                bench::start();
                let before = current_process_metrics();
                let stream_start = Instant::now();
                let mut shm_names = Vec::new();
                for frame in 0..total {
                    let target = stream_start + cadence * frame as u32;
                    if let Some(wait) = target.checked_duration_since(Instant::now()) {
                        std::thread::sleep(wait);
                    }
                    let (medium, encoded) = if hz == 30 {
                        (
                            'f',
                            STANDARD.encode(paths[frame % 2].as_os_str().as_encoded_bytes()),
                        )
                    } else {
                        pixels[..2].copy_from_slice(&(frame as u16).to_le_bytes());
                        let name = write_shm_object(&pixels).unwrap();
                        let encoded = STANDARD.encode(&name);
                        shm_names.push(name);
                        ('s', encoded)
                    };
                    let cmd = format!(
                        "\x1b[?2026h\x1b[HK{frame:05}\x1b[H\x1b_Ga=T,i=1,t={medium},f=32,s={width},v={height},c={grid_cols},r={grid_rows},C=1,q=2;{encoded}\x1b\\\x1b[?2026l"
                    );
                    bench::mark("producer", frame as u64);
                    tx.send(RuntimeOutput::Stream(cmd.into_bytes())).unwrap();
                }
                tx.send(RuntimeOutput::Stream(
                    format!("\x1b[{grid_rows};1HKITTY_BENCH_DONE").into_bytes(),
                ))
                .unwrap();

                let done_path = dir.join("app_done");
                let done_deadline = Instant::now() + Duration::from_secs(60);
                while !done_path.exists() {
                    assert!(Instant::now() < done_deadline, "app bench child timed out");
                    std::thread::sleep(Duration::from_millis(10));
                }

                let after = current_process_metrics();
                bench::finish(&dir.join("daemon.json"));
                assert!(!core.core.app_data_dir.join("kitty-relay").exists());
                for name in shm_names {
                    assert!(shm_consumed(&name));
                }
                let _ = shutdown_tx.send(());
                let _ = rt.block_on(server_task);

                let cpu_ms = (after.cpu_ms - before.cpu_ms).max(0.0);
                let logical_payload_bytes = total * frame_bytes;
                println!(
                    "BENCH_DAEMON hz={hz} mode={mode_str} subs={subs} grid={grid_cols}x{grid_rows} cpu_ms={cpu_ms:.2} rss_mib={} phys_mib={} disk_written_bytes={} logical_payload_bytes={logical_payload_bytes}",
                    fmt_rss_mib(after.max_rss_bytes),
                    fmt_opt_mib(after.phys_footprint_bytes),
                    fmt_disk_delta(before.disk_bytes_written, after.disk_bytes_written),
                );
            }
            "app" => {
                let ready: serde_json::Value =
                    serde_json::from_str(&std::fs::read_to_string(dir.join("ready.json")).unwrap())
                        .unwrap();
                let session_id = ready["session_id"].as_str().unwrap().to_owned();
                let sock_path = PathBuf::from(ready["socket_path"].as_str().unwrap());

                let transport = SocketTransport::connect(
                    &IpcEndpoint(sock_path),
                    wire::Hello {
                        exe_sha256: "bench".into(),
                        client: "bench-app".into(),
                    },
                )
                .unwrap();
                let client = transport.client();

                let wake = Arc::new((Mutex::new(0u64), Condvar::new()));
                let wake_clone = Arc::clone(&wake);
                let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                    let (lock, cvar) = &*wake_clone;
                    let mut tick = lock.lock().unwrap();
                    *tick = tick.wrapping_add(1);
                    cvar.notify_all();
                });
                let mirror =
                    TerminalMirror::attach(client.clone(), session_id.clone(), waker).unwrap();
                let mut window = KittyBenchWindow::new(
                    Arc::clone(&mirror),
                    LOGICAL_WIDTH,
                    LOGICAL_HEIGHT,
                    SCALE_FACTOR,
                );
                let lease = mirror.view();

                let resize_deadline = Instant::now() + Duration::from_secs(10);
                while !(mirror.cell_size().is_known() && mirror.size() != (80, 24)) {
                    assert!(
                        Instant::now() < resize_deadline,
                        "full-pane resize did not propagate: size={:?} cell={:?}",
                        mirror.size(),
                        mirror.cell_size(),
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                let (grid_cols, grid_rows) = mirror.size();
                let cell = mirror.cell_size();
                let baseline_seq = mirror.output_activity().last_seq;

                let text = (subs == 2).then(|| {
                    let mut sub = client.attach(&session_id).unwrap();
                    assert!(!sub.snapshot.graphics_owner);
                    sub.snapshot.collect_bytes().unwrap();
                    std::thread::spawn(move || {
                        let mut expected = 0;
                        loop {
                            match sub.frames.recv().unwrap() {
                                TerminalFrame::Output { bytes, .. } => {
                                    assert!(!bytes.windows(3).any(|b| b == b"\x1b_G"));
                                    let text = std::str::from_utf8(&bytes).unwrap();
                                    for marker in text.split("\x1b[HK").skip(1) {
                                        assert_eq!(marker[..5].parse::<usize>().unwrap(), expected);
                                        expected += 1;
                                    }
                                    if text.contains("KITTY_BENCH_DONE") {
                                        assert_eq!(expected, total);
                                        break;
                                    }
                                }
                                TerminalFrame::Resized { .. } => {}
                                _ => panic!("unexpected text subscriber frame"),
                            }
                        }
                    })
                });

                bench::start();
                let app_ready = serde_json::json!({
                    "cols": grid_cols,
                    "rows": grid_rows,
                });
                let app_ready_tmp = dir.join("app_ready.json.tmp");
                std::fs::write(&app_ready_tmp, app_ready.to_string()).unwrap();
                std::fs::rename(&app_ready_tmp, dir.join("app_ready.json")).unwrap();

                let before = current_process_metrics();
                let mut wall_start: Option<Instant> = None;
                let mut started = false;
                let mut last_sampled_seq = baseline_seq;
                let mut last_sampled_gen: Option<u64> = None;
                let mut last_paint_at = Instant::now();
                let mut painted_unique_gens: HashSet<u64> = HashSet::new();
                let mut paint_passes = 0usize;
                let mut exact_new_paints = 0usize;
                let mut repeated_frames = 0usize;
                let mut fallback_frames = 0usize;
                let mut blank_frames = 0usize;

                let deadline = Instant::now() + Duration::from_secs(60);
                loop {
                    let tick = *wake.0.lock().unwrap();
                    let now = Instant::now();
                    let seq = mirror.output_activity().last_seq;
                    let snap = mirror.published_viewport_snapshot();
                    let cur_gen = snap
                        .image_placements()
                        .iter()
                        .find(|p| p.image_id == 1)
                        .map(|p| p.image_generation);
                    if !started && seq > baseline_seq {
                        started = true;
                        wall_start.get_or_insert(now);
                        last_paint_at = now;
                    }
                    let done_text = snap
                        .view()
                        .visible_lines()
                        .iter()
                        .any(|line| line.contains("KITTY_BENCH_DONE"));
                    let should_sample = started
                        && (seq != last_sampled_seq
                            || cur_gen != last_sampled_gen
                            || now.saturating_duration_since(last_paint_at) >= cadence);
                    if should_sample {
                        let painted = window.paint_image_samples(1);
                        paint_passes += 1;
                        if painted.is_empty() {
                            blank_frames += 1;
                        } else if painted.iter().any(|&(_, is_fb)| is_fb) {
                            fallback_frames += 1;
                        } else {
                            let mut any_new = false;
                            for &(g, _) in &painted {
                                if painted_unique_gens.insert(g) {
                                    any_new = true;
                                }
                            }
                            if any_new {
                                exact_new_paints += 1;
                            } else {
                                repeated_frames += 1;
                            }
                        }
                        last_sampled_seq = seq;
                        last_sampled_gen = cur_gen;
                        last_paint_at = Instant::now();
                    }
                    if done_text {
                        break;
                    }
                    let remaining = deadline
                        .checked_duration_since(Instant::now())
                        .expect("app bench child timed out waiting for KITTY_BENCH_DONE");
                    let guard = wake.0.lock().unwrap();
                    if *guard == tick {
                        let _ = wake
                            .1
                            .wait_timeout(guard, remaining.min(Duration::from_millis(5)))
                            .unwrap();
                    }
                }

                let wall_s = wall_start
                    .map(|start| start.elapsed().as_secs_f64())
                    .unwrap_or(0.0)
                    .max(1e-6);
                let after = current_process_metrics();
                bench::finish(&dir.join("app.json"));
                if let Some(text) = text {
                    text.join().unwrap();
                }
                let final_pixels = mirror.kitty_image_pixels(1).unwrap();
                if hz != 30 {
                    assert_eq!(&final_pixels.data[..2], &((total - 1) as u16).to_le_bytes());
                }
                drop(lease);
                window.run_until_parked();
                std::fs::write(dir.join("app_done"), b"ok").unwrap();

                let min_distinct_painted = painted_unique_gens.len();
                let missed_frames = total.saturating_sub(min_distinct_painted);
                let fps = min_distinct_painted as f64 / wall_s;
                let cpu_ms = (after.cpu_ms - before.cpu_ms).max(0.0);
                println!(
                    "BENCH_APP hz={hz} mode={mode_str} pane_px={}x{} cell_px={}x{} grid={grid_cols}x{grid_rows} wall_s={wall_s:.3} fps={fps:.2} paint_passes={paint_passes} exact_new_paints={exact_new_paints} distinct_painted_gens={min_distinct_painted} blank_frames={blank_frames} fallback_frames={fallback_frames} repeated_frames={repeated_frames} missed_frames={missed_frames} cpu_ms={cpu_ms:.2} rss_mib={} phys_mib={} disk_written_bytes={}",
                    (LOGICAL_WIDTH * SCALE_FACTOR) as u32,
                    (LOGICAL_HEIGHT * SCALE_FACTOR) as u32,
                    cell.width,
                    cell.height,
                    fmt_rss_mib(after.max_rss_bytes),
                    fmt_opt_mib(after.phys_footprint_bytes),
                    fmt_disk_delta(before.disk_bytes_written, after.disk_bytes_written),
                );
            }
            other => panic!("unknown --child-role: {other}"),
        }
        return;
    }

    if !should_run_bench(&args, WORKLOAD) {
        return;
    }

    let exe = std::env::current_exe().unwrap();
    let scenarios = [
        (
            "file", 1usize, 30usize, 1648usize, 1200usize, 0usize, 90usize,
        ),
        ("file", 2, 30, 1648, 1200, 0, 90),
        ("shm", 1, 60, 1600, 1080, 60, 600),
        ("shm", 1, 120, 1600, 1080, 120, 1200),
    ];

    println!(
        "workload={WORKLOAD} platform={} arch={} scenarios={} pane_logical={}x{} scale={SCALE_FACTOR:.1} errors=0",
        std::env::consts::OS,
        std::env::consts::ARCH,
        scenarios.len(),
        LOGICAL_WIDTH as u32,
        LOGICAL_HEIGHT as u32,
    );

    for (mode, subs, hz, width, height, warmup, frames) in scenarios {
        let temp = tempfile::tempdir().unwrap();
        let dir: &Path = temp.path();

        let mut daemon_cmd = Command::new(&exe);
        daemon_cmd.args([
            "--child-role",
            "daemon",
            "--dir",
            dir.to_str().unwrap(),
            "--mode",
            mode,
            "--hz",
            &hz.to_string(),
            "--subs",
            &subs.to_string(),
        ]);
        let daemon = ChildGuard::spawn(daemon_cmd);

        let ready_path = dir.join("ready.json");
        let ready_deadline = Instant::now() + Duration::from_secs(30);
        while !ready_path.exists() {
            assert!(
                Instant::now() < ready_deadline,
                "daemon child did not write ready.json for {mode}/{subs}/{hz}Hz"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let mut app_cmd = Command::new(&exe);
        app_cmd.args([
            "--child-role",
            "app",
            "--dir",
            dir.to_str().unwrap(),
            "--mode",
            mode,
            "--hz",
            &hz.to_string(),
            "--subs",
            &subs.to_string(),
        ]);
        let app = ChildGuard::spawn(app_cmd);

        let (app_status, app_stdout, app_stderr) = app.wait_with_timeout(
            CHILD_TIMEOUT,
            &format!("kitty app child {mode}/{subs}/{hz}Hz"),
        );
        let (daemon_status, daemon_stdout, daemon_stderr) = daemon.wait_with_timeout(
            CHILD_TIMEOUT,
            &format!("kitty daemon child {mode}/{subs}/{hz}Hz"),
        );

        assert!(
            app_status.success(),
            "app child failed for {mode}/{subs}/{hz}Hz:\nstdout:\n{app_stdout}\nstderr:\n{app_stderr}"
        );
        assert!(
            daemon_status.success(),
            "daemon child failed for {mode}/{subs}/{hz}Hz:\nstdout:\n{daemon_stdout}\nstderr:\n{daemon_stderr}"
        );
        let daemon_line = daemon_stdout
            .lines()
            .find(|l| l.starts_with("BENCH_DAEMON "))
            .unwrap_or_else(|| panic!("missing BENCH_DAEMON line:\n{daemon_stdout}"));
        let app_line = app_stdout
            .lines()
            .find(|l| l.starts_with("BENCH_APP "))
            .unwrap_or_else(|| panic!("missing BENCH_APP line:\n{app_stdout}"));
        println!(
            "workload={WORKLOAD}_scenario platform={} arch={} mode={mode} subs={subs} hz={hz} frame_px={width}x{height} warmup={warmup} samples={frames} errors=0",
            std::env::consts::OS,
            std::env::consts::ARCH,
        );
        println!("{daemon_line}");
        println!("{app_line}");
        let blank_frames: usize = parse_kv(app_line, "blank_frames").parse().unwrap();
        let fallback_frames: usize = parse_kv(app_line, "fallback_frames").parse().unwrap();
        let distinct_painted_gens: usize =
            parse_kv(app_line, "distinct_painted_gens").parse().unwrap();
        assert_eq!(blank_frames, 0, "expected 0 blank frames for {mode}/{subs}");
        assert_eq!(
            fallback_frames, 0,
            "expected 0 fallback frames for {mode}/{subs}"
        );
        if hz == 30 {
            assert_eq!(distinct_painted_gens, 90, "30 Hz control must paint 90/90");
        }
        report(dir, hz);
    }
}
