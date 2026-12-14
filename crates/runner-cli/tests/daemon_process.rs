use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(windows)]
use runner_core::app_paths::IpcEndpoint;
use runner_core::daemon_process::{self, Launch, NativePaths};
use runner_core::protocol::socket::{ConnectError, SocketTransport};
use runner_core::protocol::terminal::TerminalFrame;
use runner_core::protocol::wire::Hello;
use runner_core::protocol::{DaemonClient, ProjectScope};

#[cfg(target_os = "linux")]
#[test]
fn fresh_headless_daemon_installs_real_shim_and_starts_shell_without_shell_env() {
    let mut daemon = Daemon::new();
    let source = daemon
        .launch
        .source
        .parent()
        .unwrap()
        .join(runner_core::cli_install::AGENT_SOURCE_BIN_NAME);
    std::fs::copy(&daemon.launch.source, source).unwrap();
    assert!(!daemon.launch.paths.app_data_dir.join("bin/runner").exists());

    daemon.child = Some(
        daemon
            .command()
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", daemon.launch.paths.home_dir.as_ref().unwrap())
            .spawn()
            .unwrap(),
    );
    let transport = daemon.connect();
    let client = DaemonClient::new(transport.clone());
    let installed = daemon.launch.paths.app_data_dir.join("bin/runner");
    assert_eq!(
        daemon_process::executable_hash(&installed).unwrap(),
        daemon.hash
    );
    let shim_dir = runner_daemon::cli_install::install_session_runner_shim(
        &daemon.launch.paths.app_data_dir,
        None,
        "headless-fixture",
        "worker",
        &daemon.root.path().join("events.ndjson"),
        None,
    )
    .unwrap();
    let result = Command::new(shim_dir.join("runner"))
        .arg("--version")
        .env_remove(runner_core::protocol::SESSION_CLI_ENV)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let shell = daemon.shell(&client);
    assert!(!shell.id.is_empty());
    transport.shutdown(true).unwrap();
    daemon.stopped();
}

#[test]
fn persistent_hook_reporter_delivers_to_real_isolated_daemon() {
    use runner_core::protocol::hook;
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Write};

    let mut daemon = Daemon::new();
    let transport = daemon.start();
    let client = DaemonClient::new(transport);
    let routing = daemon.root.path().join("routing.txt");
    #[cfg(windows)]
    let (command, args) = {
        let script = daemon.root.path().join("fixture.cmd");
        std::fs::write(&script, "@echo off\r\n(\r\necho %RUNNER_HOOK_GENERATION%\r\necho %RUNNER_HOOK_ENDPOINT%\r\necho %RUNNER_HOOK_SESSION%\r\n)>\"%FIXTURE_ROUTE%\"\r\nping -n 61 127.0.0.1 >nul\r\n").unwrap();
        (
            r"C:\Windows\System32\cmd.exe".to_owned(),
            vec!["/d".to_owned(), "/c".into(), "fixture.cmd".into()],
        )
    };
    #[cfg(unix)]
    let (command, args) = {
        let script = daemon.root.path().join("fixture.sh");
        std::fs::write(&script, "printf '%s\\n' \"$RUNNER_HOOK_GENERATION\" \"$RUNNER_HOOK_ENDPOINT\" \"$RUNNER_HOOK_SESSION\" > \"$FIXTURE_ROUTE\"\nsleep 60\n").unwrap();
        (
            "/bin/sh".to_owned(),
            vec![script.to_string_lossy().into_owned()],
        )
    };
    let role = client.role_create(serde_json::from_value(json!({
        "handle":"hook-fixture", "display_name":"Hook fixture", "runtime":"codex", "command":command, "args":args,
        "env":{"FIXTURE_ROUTE":routing},
    })).unwrap()).unwrap();
    let spawned = client
        .session_start_direct(
            role.id,
            None,
            None,
            None,
            ProjectScope::Root,
            Some(daemon.root.path().to_string_lossy().into()),
            Some(80),
            Some(24),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let fields = loop {
        let fields = std::fs::read_to_string(&routing)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if fields.len() == 3 {
            break fields;
        }
        assert!(
            Instant::now() < deadline,
            "fixture did not publish routing: {:?}",
            client.session_get_with_status(&spawned.id)
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(fields[1], daemon.launch.daemon_endpoint.0.to_string_lossy());
    assert_eq!(fields[2], spawned.id);
    let mut adapter = Command::new(env!("CARGO_BIN_EXE_runner-agent-cli"))
        .args(["hook", "serve"])
        .env(hook::GENERATION_ENV, &fields[0])
        .env(hook::ENDPOINT_ENV, &fields[1])
        .env(hook::SESSION_ENV, &fields[2])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let adapter_pid = adapter.id();
    #[cfg(windows)]
    let job = {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        assert!(
            !handle.is_null(),
            "create fixture process accounting job: {}",
            std::io::Error::last_os_error()
        );
        let job = unsafe { OwnedHandle::from_raw_handle(handle) };
        assert_ne!(
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), adapter.as_raw_handle()) },
            0
        );
        job
    };
    let mut input = adapter.stdin.take().unwrap();
    let output = BufReader::new(adapter.stdout.take().unwrap());
    let (replies, received) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in output.lines() {
            if replies.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let mut call = |request: Value| {
        let started = Instant::now();
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let line = received
            .recv_timeout(Duration::from_secs(3))
            .expect("hook adapter response timeout");
        let elapsed = started.elapsed();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], request["id"]);
        (reply, elapsed)
    };
    let (initialized, _) = call(
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}),
    );
    assert_eq!(initialized["result"]["serverInfo"]["name"], "runner-hooks");
    let pool =
        runner_daemon::db::open_pool(&daemon.launch.paths.app_data_dir.join("runner.db")).unwrap();
    let mut timings = Vec::new();
    for number in 1..=100 {
        let key = format!("11111111-1111-4111-8111-{number:012}");
        let (reply, elapsed) = call(
            json!({"jsonrpc":"2.0","id":number,"method":"tools/call","params":{
                "name":"report", "_meta":{"threadId":key},
                "arguments":{"hook_event_name":"UserPromptSubmit","session_id":key,"turn_id":format!("turn-{number}"),"transcript_path":null},
            }}),
        );
        assert_eq!(reply["result"]["content"][0]["text"], "{}");
        assert_eq!(reply["result"]["isError"], false);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let row = runner_daemon::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
                .unwrap()
                .unwrap();
            if row.agent_session_key.as_deref() == Some(key.as_str()) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "report {number} was not consumed"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        timings.push(elapsed.as_secs_f64() * 1000.0);
        assert_eq!(adapter.id(), adapter_pid);
    }
    timings.sort_by(f64::total_cmp);
    eprintln!("797 native stdio -> daemon: accepted=100 adapters=1 median_ms={:.3} p95_ms={:.3} max_ms={:.3}", timings[49], timings[94], timings[99]);
    drop(input);
    let result = adapter.wait_with_output().unwrap();
    reader.join().unwrap();
    assert!(result.status.success());
    assert!(result.stderr.is_empty());
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicAccountingInformation, QueryInformationJobObject,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        };
        let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        assert_ne!(
            unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    std::mem::size_of_val(&accounting) as u32,
                    std::ptr::null_mut(),
                )
            },
            0
        );
        assert_eq!(
            accounting.TotalProcesses, 1,
            "no shell or reporter child may start during hook calls"
        );
        eprintln!(
            "797 Windows job accounting: total_processes={} for 100 accepted calls",
            accounting.TotalProcesses
        );
    }
    client.session_stop(&spawned.id).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let late = hook::HookReport {
        bridge_unavailable: false,
        version: hook::VERSION,
        runtime: runner_core::protocol::Runtime::Codex,
        session_id: spawned.id,
        generation: fields[0].clone(),
        event: "Stop".into(),
        payload: json!({"session_id":"root","turn_id":"old"}),
        caller_thread_id: Some("root".into()),
    };
    assert!(rt
        .block_on(runner_cli::hook::deliver(
            std::path::Path::new(&fields[1]),
            late
        ))
        .is_err());
}

struct Daemon {
    root: tempfile::TempDir,
    launch: Launch,
    child: Option<Child>,
    hash: String,
    _guard: std::sync::MutexGuard<'static, ()>,
}
impl Daemon {
    fn new() -> Self {
        // Plain cargo test shares a process; nextest limits these fixtures across processes.
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let source = PathBuf::from(env!("CARGO_BIN_EXE_runner-agent-cli"));
        let daemon = bin.join(runner_core::cli_install::DAEMON_DEST_BIN_NAME);
        std::fs::copy(&source, &daemon).unwrap();
        let cli = bin.join(runner_core::cli_install::AGENT_DEST_BIN_NAME);
        std::fs::copy(&source, &cli).unwrap();
        #[cfg(windows)]
        for name in ["conpty.dll", "OpenConsole.exe"] {
            let companion = source.parent().unwrap().join(name);
            if companion.exists() {
                std::fs::copy(companion, bin.join(name)).unwrap();
            }
        }
        let home = root.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let paths = NativePaths {
            home_dir: Some(home),
            app_data_dir: root.path().join("data"),
            log_dir: root.path().join("logs"),
        };
        std::fs::create_dir_all(&paths.app_data_dir).unwrap();
        let mut launch = Launch::new(paths, cli, false);
        launch.isolated = true;
        #[cfg(windows)]
        {
            let key = root.path().file_name().unwrap().to_string_lossy();
            launch.daemon_endpoint =
                IpcEndpoint(PathBuf::from(format!(r"\\.\pipe\runnerd-test-{key}")));
            launch.mcp_endpoint =
                IpcEndpoint(PathBuf::from(format!(r"\\.\pipe\runner-mcp-test-{key}")));
        }
        let hash = daemon_process::executable_hash(&daemon).unwrap();
        Self {
            root,
            launch,
            child: None,
            hash,
            _guard: guard,
        }
    }
    fn command(&self) -> Command {
        self.command_at(
            &self
                .launch
                .source
                .parent()
                .unwrap()
                .join(runner_core::cli_install::DAEMON_DEST_BIN_NAME),
        )
    }
    fn command_at(&self, exe: &std::path::Path) -> Command {
        let mut cmd = Command::new(exe);
        cmd.arg("--app-data-dir")
            .arg(&self.launch.paths.app_data_dir)
            .arg("--log-dir")
            .arg(&self.launch.paths.log_dir)
            .arg("--home-dir")
            .arg(self.launch.paths.home_dir.as_ref().unwrap())
            .arg("--endpoint")
            .arg(&self.launch.daemon_endpoint.0)
            .arg("--mcp-endpoint")
            .arg(&self.launch.mcp_endpoint.0)
            .arg("--isolated")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(self.root.path().join("stderr.log")).unwrap());
        #[cfg(unix)]
        cmd.env("SHELL", "/bin/sh");
        #[cfg(windows)]
        cmd.env(
            "SHELL",
            std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into()),
        );
        cmd
    }
    fn start(&mut self) -> Arc<SocketTransport> {
        self.child = Some(self.command().spawn().unwrap());
        self.connect()
    }
    fn connect(&self) -> Arc<SocketTransport> {
        let deadline = Instant::now() + daemon_process::DAEMON_START_TIMEOUT;
        loop {
            match SocketTransport::connect(&self.launch.daemon_endpoint, self.hello(&self.hash)) {
                Ok(client) => return client,
                Err(ConnectError::NotRunning) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!(
                    "daemon connect: {error}; {}",
                    std::fs::read_to_string(self.root.path().join("stderr.log"))
                        .unwrap_or_default()
                ),
            }
        }
    }
    fn hello(&self, hash: &str) -> Hello {
        Hello {
            exe_sha256: hash.into(),
            client: "test".into(),
        }
    }
    fn stopped(&mut self) {
        let deadline = Instant::now() + daemon_process::DAEMON_STOP_TIMEOUT;
        while self
            .child
            .as_mut()
            .is_some_and(|child| child.try_wait().unwrap().is_none())
        {
            assert!(Instant::now() < deadline, "runnerd failed to exit");
            std::thread::sleep(Duration::from_millis(20));
        }
        daemon_process::wait_unlocked(&self.launch.paths.app_data_dir, Duration::from_secs(1))
            .unwrap();
        #[cfg(unix)]
        {
            assert!(!self.launch.daemon_endpoint.0.exists());
            assert!(!self.launch.mcp_endpoint.0.exists());
        }
    }
    fn shell(&self, client: &DaemonClient) -> runner_core::protocol::SpawnedSession {
        let mut spawned = client
            .session_start_shell_in(
                ProjectScope::Root,
                Some(self.root.path().to_string_lossy().into()),
                Some(80),
                Some(24),
                None,
            )
            .unwrap();
        let pool = runner_daemon::db::open_pool(&self.launch.paths.app_data_dir.join("runner.db"))
            .unwrap();
        spawned.pid = runner_daemon::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
            .unwrap()
            .unwrap()
            .pid
            .map(|pid| pid as u32);
        spawned
    }
}
impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(client) = SocketTransport::connect(&self.launch.daemon_endpoint, self.hello("")) {
            let _ = client.shutdown(true);
            let _ = daemon_process::wait_unlocked(
                &self.launch.paths.app_data_dir,
                daemon_process::DAEMON_STOP_TIMEOUT,
            );
        }
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn output_until(
    frames: &mut Box<dyn runner_core::protocol::terminal::TerminalSubscription>,
    marker: &[u8],
) -> Vec<u8> {
    struct Closed;
    impl runner_core::protocol::terminal::TerminalSubscription for Closed {
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn recv(&mut self) -> Result<TerminalFrame, runner_core::protocol::ClientError> {
            Err(runner_core::protocol::ClientError::msg(
                "test subscription moved",
            ))
        }
    }
    let mut incoming = std::mem::replace(frames, Box::new(Closed));
    let marker = marker.to_vec();
    let (done, result) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut output = Vec::new();
        loop {
            match incoming.recv().unwrap() {
                TerminalFrame::Output { bytes, .. } => output.extend_from_slice(&bytes),
                TerminalFrame::Resized { .. } => (),
                TerminalFrame::GraphicsSync { .. } => panic!("unexpected graphics fence"),
                TerminalFrame::Resync => panic!("unexpected lag"),
            }
            if output.windows(marker.len()).any(|chunk| chunk == marker) {
                let _ = done.send((output, incoming));
                return;
            }
        }
    });
    let (output, incoming) = result
        .recv_timeout(Duration::from_secs(10))
        .expect("terminal output deadline");
    *frames = incoming;
    output
}

#[test]
fn handshake_mismatch_lock_and_idle_lifetime() {
    let mut daemon = Daemon::new();
    let socket = daemon.start();
    assert!(socket.welcome.pid > 0);
    assert!(matches!(
        SocketTransport::connect(&daemon.launch.daemon_endpoint, daemon.hello("different")),
        Err(ConnectError::Mismatch(_))
    ));
    let mut second = daemon.command().spawn().unwrap();
    assert!(second.wait().unwrap().success());
    let shell = daemon.shell(&socket.client());
    socket.client().session_close(&shell.id).unwrap();
    drop(socket);
    std::thread::sleep(Duration::from_millis(150));
    assert!(daemon.child.as_mut().unwrap().try_wait().unwrap().is_none());
    let client = daemon.connect();
    client.shutdown(true).unwrap();
    daemon.stopped();
}

#[test]
fn shell_echo_two_clients_and_identical_reattach_snapshot() {
    let mut daemon = Daemon::new();
    let socket = daemon.start();
    let client = socket.client();
    let shell = daemon.shell(&client);
    let other = daemon.connect();
    let deadline = Instant::now() + Duration::from_secs(10);
    let (mut a, mut b) = loop {
        let a = client.attach(&shell.id).unwrap();
        let b = other.client().attach(&shell.id).unwrap();
        assert!(
            b.snapshot.seq >= a.snapshot.seq,
            "terminal sequence regressed"
        );
        if a.snapshot.seq == b.snapshot.seq {
            break (a, b);
        }
        assert!(Instant::now() < deadline, "shell startup did not settle");
        std::thread::sleep(Duration::from_millis(10));
    };
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| output_until(&mut a.frames, b"SOCKET_ECHO_645"));
        let second = scope.spawn(|| output_until(&mut b.frames, b"SOCKET_ECHO_645"));
        client
            .input(&shell.id, b"echo SOCKET_ECHO_645\r\n")
            .unwrap();
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!(first, second);
    let mut expected = client.attach(&shell.id).unwrap().snapshot;
    drop((a, b, client, socket));
    let deadline = Instant::now() + Duration::from_secs(10);
    let reattached = loop {
        let snapshot = daemon
            .connect()
            .client()
            .attach(&shell.id)
            .unwrap()
            .snapshot;
        assert!(snapshot.seq >= expected.seq, "terminal sequence regressed");
        if snapshot.seq == expected.seq {
            break snapshot;
        }
        assert!(Instant::now() < deadline, "shell output did not settle");
        std::thread::sleep(Duration::from_millis(10));
        expected = other.client().attach(&shell.id).unwrap().snapshot;
    };
    assert_eq!(expected.seq, reattached.seq);
    assert_eq!(expected.bytes, reattached.bytes);
    assert_eq!(
        (
            expected.cols,
            expected.rows,
            expected.unfinished_len,
            expected.preceding_char
        ),
        (
            reattached.cols,
            reattached.rows,
            reattached.unfinished_len,
            reattached.preceding_char
        )
    );
    other.shutdown(true).unwrap();
    daemon.stopped();
    assert!(!process_exists(shell.pid.unwrap()));
}

#[test]
fn killed_daemon_closes_child_and_next_start_demotes_rows() {
    let mut daemon = Daemon::new();
    let socket = daemon.start();
    let client = socket.client();
    let shell = daemon.shell(&client);
    daemon.child.as_mut().unwrap().kill().unwrap();
    daemon.child.as_mut().unwrap().wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_exists(shell.pid.unwrap()) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!process_exists(shell.pid.unwrap()), "daemon child survived");
    assert!(client.role_list().is_err());
    let replacement = daemon.start();
    assert!(replacement.client().session_live_ids().unwrap().is_empty());
    replacement.shutdown(true).unwrap();
    daemon.stopped();
}

#[cfg(unix)]
#[test]
fn sigterm_stamps_resume_and_replaced_socket_stops_daemon() {
    let mut daemon = Daemon::new();
    let socket = daemon.start();
    let shell = daemon.shell(&socket.client());
    unsafe {
        libc::kill(socket.welcome.pid as i32, libc::SIGTERM);
    }
    daemon.stopped();
    assert!(!process_exists(shell.pid.unwrap()));
    let pool =
        runner_daemon::db::open_pool(&daemon.launch.paths.app_data_dir.join("runner.db")).unwrap();
    let conn = pool.get().unwrap();
    assert!(
        runner_daemon::repo::session::get_row(&conn, &shell.id)
            .unwrap()
            .unwrap()
            .resume_on_launch
    );
    conn.execute("UPDATE sessions SET resume_on_launch=0", [])
        .unwrap();
    drop(conn);
    drop(pool);
    let _socket = daemon.start();
    std::fs::remove_file(&daemon.launch.daemon_endpoint.0).unwrap();
    let replacement =
        std::os::unix::net::UnixListener::bind(&daemon.launch.daemon_endpoint.0).unwrap();
    // The replacement belongs to this test; runnerd must leave it alone.
    let deadline = Instant::now() + Duration::from_secs(8);
    while daemon.child.as_mut().unwrap().try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(daemon.launch.daemon_endpoint.0.exists());
    drop(replacement);
}

#[test]
fn exited_daemon_reports_status_and_log_path() {
    for cli in [false, true] {
        let daemon = Daemon::new();
        std::fs::write(
            daemon.launch.paths.app_data_dir.join("runner.db"),
            b"not sqlite",
        )
        .unwrap();
        let start = Instant::now();
        let error = if cli {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(runner_cli::client::SocketClient::connect_or_start(
                &daemon.launch,
                false,
            ))
            .err()
            .expect("invalid database must fail startup")
            .to_string()
        } else {
            daemon
                .launch
                .connect_or_spawn(&daemon.hash)
                .err()
                .expect("invalid database must fail startup")
                .to_string()
        };
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "invalid database startup took {:?}",
            start.elapsed()
        );
        assert!(error.contains("exited during startup"), "{error}");
        #[cfg(unix)]
        assert!(error.contains("exit status: 1"), "{error}");
        #[cfg(windows)]
        assert!(error.contains("exit code: 1"), "{error}");
        assert!(
            error.contains(
                &daemon
                    .launch
                    .paths
                    .log_dir
                    .join("runnerd.log")
                    .display()
                    .to_string()
            ),
            "{error}"
        );
    }
}

#[cfg(unix)]
#[test]
fn app_and_cli_allow_daemon_start_past_ten_seconds() {
    use std::os::unix::fs::PermissionsExt;
    for cli in [false, true] {
        let daemon = Daemon::new();
        let bin = daemon.launch.source.parent().unwrap();
        let executable = bin.join(runner_core::cli_install::DAEMON_DEST_BIN_NAME);
        std::fs::create_dir(bin.join("slow")).unwrap();
        std::fs::rename(&executable, bin.join("slow/runnerd")).unwrap();
        std::fs::write(
            &executable,
            "#!/bin/sh\nsleep 11\nexec \"${0%/*}/slow/runnerd\" \"$@\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = Instant::now();
        if cli {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let client = rt
                .block_on(runner_cli::client::SocketClient::connect_or_start(
                    &daemon.launch,
                    false,
                ))
                .unwrap();
            assert_eq!(client.endpoint(), &daemon.launch.daemon_endpoint);
        } else {
            let client = daemon.launch.connect_or_spawn(&daemon.hash).unwrap();
            assert!(client.welcome.pid > 0);
        }
        assert!(started.elapsed() > Duration::from_secs(10));
        let socket = daemon.connect();
        socket.shutdown(true).unwrap();
        daemon_process::wait_unlocked(
            &daemon.launch.paths.app_data_dir,
            daemon_process::DAEMON_STOP_TIMEOUT,
        )
        .unwrap();
    }
}

#[test]
fn cli_starts_only_on_not_running_and_never_from_ssh() {
    let daemon = Daemon::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        assert!(matches!(
            runner_cli::client::SocketClient::connect_or_start(&daemon.launch, true).await,
            Err(runner_cli::client::ClientError::NotRunning)
        ));
        let client = runner_cli::client::SocketClient::connect_or_start(&daemon.launch, false)
            .await
            .unwrap();
        assert_eq!(client.endpoint(), &daemon.launch.daemon_endpoint);
        drop(client);
    });
    let socket = daemon.connect();
    socket.shutdown(true).unwrap();
    daemon_process::wait_unlocked(
        &daemon.launch.paths.app_data_dir,
        daemon_process::DAEMON_STOP_TIMEOUT,
    )
    .unwrap();
}

#[test]
fn concurrent_app_starters_and_cli_share_one_daemon() {
    let daemon = Daemon::new();
    let mut app = daemon.launch.clone();
    app.app = true;
    let hash = daemon.hash.clone();
    let first = app.clone();
    let second = app.clone();
    let hash_b = hash.clone();
    let a = std::thread::spawn(move || first.connect_or_spawn(&hash).unwrap());
    let b = std::thread::spawn(move || second.connect_or_spawn(&hash_b).unwrap());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let cli = rt
        .block_on(runner_cli::client::SocketClient::connect_or_start(
            &daemon.launch,
            false,
        ))
        .unwrap();
    let a = a.join().unwrap();
    let b = b.join().unwrap();
    assert_eq!(a.welcome.pid, b.welcome.pid);
    assert_eq!(a.welcome.pid, daemon.connect().welcome.pid);
    drop(cli);
    a.shutdown(true).unwrap();
    daemon_process::wait_unlocked(
        &daemon.launch.paths.app_data_dir,
        daemon_process::DAEMON_STOP_TIMEOUT,
    )
    .unwrap();
}

#[cfg(unix)]
#[test]
fn cat_echo_and_da1_reply_once_with_zero_and_two_mirrors() {
    use runner_terminal::terminal::TerminalBridge;
    let mut daemon = Daemon::new();
    let socket = daemon.start();
    let client = socket.client();
    let other = daemon.connect();
    let a = TerminalBridge::new(client.clone(), Arc::new(|| {})).unwrap();
    let b = TerminalBridge::new(other.client(), Arc::new(|| {})).unwrap();
    let expected_da1 = b"\x1b[?6;22c";
    for mirrors in [0, 2] {
        let shell = daemon.shell(&client);
        let reply = daemon.root.path().join(format!("da1-{mirrors}"));
        let mut held = Vec::new();
        if mirrors == 2 {
            held.push(a.attach(&shell.id).unwrap());
            held.push(b.attach(&shell.id).unwrap());
        }
        let path = reply.to_str().unwrap().replace('\'', "'\\''");
        std::fs::write(
            daemon.root.path().join(format!("da1-{mirrors}.sh")),
            format!(
                "stty raw -echo; printf '\\033[c'; dd bs=1 count={} 2>/dev/null >'{path}'; \
                 stty min 0 time 3; dd bs=1 count=100 2>/dev/null >>'{path}'; \
                 stty min 1 time 0; printf '\\r\\nDA_READY\\r\\n'; exec cat\n",
                expected_da1.len(),
            ),
        )
        .unwrap();
        let mut frames = client.attach(&shell.id).unwrap().frames;
        // Source the script by name because a line editor can echo a frame per typed byte.
        client
            .input(&shell.id, format!(". ./da1-{mirrors}.sh\n").as_bytes())
            .unwrap();
        output_until(&mut frames, b"\r\nDA_READY\r\n");
        assert_eq!(std::fs::read(reply).unwrap(), expected_da1);
        client.input(&shell.id, b"CAT_SOCKET_ECHO").unwrap();
        output_until(&mut frames, b"CAT_SOCKET_ECHO");
        client.session_close(&shell.id).unwrap();
        drop(held);
    }
    socket.shutdown(true).unwrap();
    daemon.stopped();
}

#[test]
fn mismatch_restart_waits_for_lock_and_installs_new_sidecar() {
    use std::io::{Seek, SeekFrom, Write};
    let mut daemon = Daemon::new();
    // Trailing bytes change the hash without changing the executable image.
    for path in [
        daemon.launch.source.clone(),
        daemon
            .launch
            .source
            .parent()
            .unwrap()
            .join(runner_core::cli_install::DAEMON_DEST_BIN_NAME),
    ] {
        std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(b"645-oldbin")
            .unwrap();
    }
    daemon.hash = daemon_process::executable_hash(&daemon.launch.source).unwrap();
    // Like an app-started daemon, the old one runs from the file it is replaced by.
    let installed = daemon
        .launch
        .paths
        .app_data_dir
        .join("bin")
        .join(runner_core::cli_install::DAEMON_DEST_BIN_NAME);
    std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
    std::fs::copy(
        daemon
            .launch
            .source
            .parent()
            .unwrap()
            .join(runner_core::cli_install::DAEMON_DEST_BIN_NAME),
        &installed,
    )
    .unwrap();
    daemon.child = Some(daemon.command_at(&installed).spawn().unwrap());
    let old = daemon.connect();
    let original_pid = old.welcome.pid;
    let mut source = std::fs::OpenOptions::new()
        .write(true)
        .open(&daemon.launch.source)
        .unwrap();
    source.seek(SeekFrom::End(-10)).unwrap();
    source.write_all(b"645-newbin").unwrap();
    source
        .set_times(
            std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1)),
        )
        .unwrap();
    drop(source);
    let hash = daemon_process::executable_hash(&daemon.launch.source).unwrap();
    assert_ne!(hash, daemon.hash);
    let mut app = daemon.launch.clone();
    app.app = true;
    let replacement = app.connect_or_spawn(&hash).unwrap();
    assert_ne!(replacement.welcome.pid, original_pid);
    assert_eq!(replacement.welcome.exe_sha256, hash);
    assert_eq!(daemon_process::executable_hash(&installed).unwrap(), hash);
    #[cfg(windows)]
    assert!(
        !installed.with_extension("exe.old").exists(),
        "the old runnerd was moved aside instead of awaited"
    );
    replacement.shutdown(true).unwrap();
    daemon.stopped();
}

fn other_build(daemon: &Daemon) -> (PathBuf, String) {
    use std::io::Write;
    let dir = daemon.root.path().join("other");
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join(runner_core::cli_install::DAEMON_DEST_BIN_NAME);
    std::fs::copy(
        daemon
            .launch
            .source
            .parent()
            .unwrap()
            .join(runner_core::cli_install::DAEMON_DEST_BIN_NAME),
        &exe,
    )
    .unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&exe)
        .unwrap()
        .write_all(b"1116-other")
        .unwrap();
    let hash = daemon_process::executable_hash(&exe).unwrap();
    (exe, hash)
}

fn connect_app(daemon: &Daemon, hash: &str) -> Arc<SocketTransport> {
    let deadline = Instant::now() + daemon_process::DAEMON_START_TIMEOUT;
    loop {
        match SocketTransport::connect(
            &daemon.launch.daemon_endpoint,
            Hello {
                exe_sha256: hash.into(),
                client: "app".into(),
            },
        ) {
            Ok(client) => return client,
            Err(ConnectError::NotRunning) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(error) => panic!("other app connect: {error}"),
        }
    }
}

#[test]
fn mismatched_app_keeps_a_daemon_another_app_is_connected_to() {
    let mut daemon = Daemon::new();
    let (other, other_hash) = other_build(&daemon);
    daemon.child = Some(daemon.command_at(&other).spawn().unwrap());
    let other_app = connect_app(&daemon, &other_hash);
    let other_pid = other_app.welcome.pid;
    let mut app = daemon.launch.clone();
    app.app = true;
    let started = Instant::now();
    match app.connect_or_spawn(&daemon.hash) {
        Err(ConnectError::InUse(welcome)) => {
            assert_eq!(welcome.pid, other_pid);
            assert_eq!(welcome.app_clients, 1);
        }
        result => panic!(
            "the other app's daemon was not kept: {:?}",
            result.map(|client| client.welcome.pid)
        ),
    }
    assert!(started.elapsed() >= daemon_process::IN_USE_GRACE);
    assert!(other_app.client().role_list().is_ok());
    // An app that quits during the grace period, as an updater's relaunch can race it, is replaced.
    let quitting = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(other_app);
    });
    let replacement = app.connect_or_spawn(&daemon.hash).unwrap();
    quitting.join().unwrap();
    assert_ne!(replacement.welcome.pid, other_pid);
    assert_eq!(replacement.welcome.exe_sha256, daemon.hash);
    replacement.shutdown(true).unwrap();
    daemon.stopped();
}

#[test]
fn takeover_refuses_an_app_admitted_after_a_zero_count_probe() {
    let mut daemon = Daemon::new();
    let (other, other_hash) = other_build(&daemon);
    daemon.child = Some(daemon.command_at(&other).spawn().unwrap());
    let deadline = Instant::now() + daemon_process::DAEMON_START_TIMEOUT;
    let probe = loop {
        match SocketTransport::connect(&daemon.launch.daemon_endpoint, daemon.hello(&daemon.hash)) {
            Err(ConnectError::Mismatch(welcome)) => break welcome,
            Err(ConnectError::NotRunning) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            result => panic!("probe: {:?}", result.map(|client| client.welcome.pid)),
        }
    };
    assert_eq!(probe.app_clients, 0);
    let other_app = connect_app(&daemon, &other_hash);
    let mut app = daemon.launch.clone();
    app.app = true;
    let refused = app
        .take_over()
        .unwrap()
        .expect("an app admitted after the probe must keep its daemon");
    assert_eq!(refused.pid, other_app.welcome.pid);
    assert_eq!(refused.app_clients, 1);
    assert!(other_app.client().role_list().is_ok());
    drop(other_app);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.take_over().unwrap().is_some() {
        assert!(
            Instant::now() < deadline,
            "takeover still refused after the app left"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    daemon.stopped();
}

#[test]
fn managed_app_pauses_instead_of_replacing_another_apps_daemon() {
    use runner_core::protocol::managed::{ManagedTransport, IN_USE_NOTICE};
    let mut daemon = Daemon::new();
    let mut launch = daemon.launch.clone();
    launch.app = true;
    let managed = ManagedTransport::connect(launch, daemon.hash.clone()).unwrap();
    let mut events = managed.client().subscribe();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let data = daemon.launch.paths.app_data_dir.clone();
    // Holding the start lock lets the other build start before this app recovers.
    let starter = daemon_process::startup_lock(&data).unwrap();
    let stop = SocketTransport::connect(&daemon.launch.daemon_endpoint, daemon.hello("")).unwrap();
    stop.shutdown(true).unwrap();
    daemon_process::wait_unlocked(&data, daemon_process::DAEMON_STOP_TIMEOUT).unwrap();
    drop(stop);
    let (other, other_hash) = other_build(&daemon);
    daemon.child = Some(daemon.command_at(&other).spawn().unwrap());
    let other_app = connect_app(&daemon, &other_hash);
    let other_pid = other_app.welcome.pid;
    drop(starter);
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let event = events.recv().await.unwrap();
                assert_ne!(event.name, "daemon/reconnected");
                if event.name == "daemon/disconnected" && event.payload["in_use"] == true {
                    break;
                }
            }
        })
        .await
        .expect("an app meeting another app's daemon must pause with the in-use notice");
    });
    assert_eq!(
        managed.client().role_list().unwrap_err().message,
        IN_USE_NOTICE
    );
    assert!(other_app.client().role_list().is_ok());
    assert!(managed
        .client()
        .reconnect()
        .unwrap_err()
        .message
        .contains("Another Runner build"));
    assert!(other_app.client().role_list().is_ok());
    drop(other_app);
    managed.client().reconnect().unwrap();
    assert!(managed.client().role_list().is_ok());
    assert_ne!(daemon.connect().welcome.pid, other_pid);
    managed.shutdown().unwrap();
    daemon.stopped();
}

#[test]
fn managed_connection_caps_automatic_restarts_and_allows_explicit_retry() {
    use runner_core::protocol::managed::ManagedTransport;
    let daemon = Daemon::new();
    let managed = ManagedTransport::connect(daemon.launch.clone(), daemon.hash.clone()).unwrap();
    let session = daemon.shell(&managed.client());
    for restart in 0..4 {
        let old = daemon.connect();
        let pid = old.welcome.pid;
        #[cfg(unix)]
        unsafe {
            libc::kill(pid as i32, libc::SIGKILL);
        }
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::{
                OpenProcess, TerminateProcess, PROCESS_TERMINATE,
            };
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
            assert!(!process.is_null());
            assert_ne!(TerminateProcess(process, 1), 0);
            CloseHandle(process);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        if restart < 2 {
            loop {
                if let Ok(new) = SocketTransport::connect(
                    &daemon.launch.daemon_endpoint,
                    daemon.hello(&daemon.hash),
                ) {
                    if new.welcome.pid != pid && managed.client().role_list().is_ok() {
                        break;
                    }
                }
                assert!(Instant::now() < deadline, "managed reconnect timed out");
                std::thread::sleep(Duration::from_millis(20));
            }
        } else {
            while !old.is_closed() {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            }
            loop {
                if managed.client().role_list().is_err_and(|error| {
                    error.message == runner_core::protocol::managed::RESTART_LIMIT_NOTICE
                }) {
                    break;
                }
                assert!(Instant::now() < deadline, "managed cap timed out");
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(managed
                .client()
                .session_resume(&session.id, None, None, false)
                .is_err());
            assert!(matches!(
                SocketTransport::connect(
                    &daemon.launch.daemon_endpoint,
                    daemon.hello(&daemon.hash)
                ),
                Err(ConnectError::NotRunning)
            ));
            managed.client().reconnect().unwrap();
            assert!(managed.client().role_list().is_ok());
            assert!(
                managed.client().session_live_ids().unwrap().is_empty(),
                "Try again must not resume sessions"
            );
            assert!(
                managed
                    .client()
                    .session_resume(&session.id, Some(80), Some(24), false)
                    .is_err(),
                "crashed shells must be closed before explicit recovery"
            );
            let fresh = daemon.shell(&managed.client());
            assert_ne!(fresh.id, session.id);
            assert_eq!(
                managed.client().session_live_ids().unwrap().as_slice(),
                std::slice::from_ref(&fresh.id)
            );
        }
    }
    managed.shutdown().unwrap();
}

#[test]
fn failed_automatic_replacement_waits_for_explicit_retry() {
    use runner_core::protocol::managed::{ManagedTransport, RESTART_LIMIT_NOTICE};
    let daemon = Daemon::new();
    let managed = ManagedTransport::connect(daemon.launch.clone(), daemon.hash.clone()).unwrap();
    let session = daemon.shell(&managed.client());
    let mut events = managed.client().subscribe();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let unavailable = daemon.root.path().join("unavailable-cli");
    std::fs::rename(&daemon.launch.source, &unavailable).unwrap();
    let old = daemon.connect();
    #[cfg(unix)]
    unsafe {
        assert_eq!(libc::kill(old.welcome.pid as i32, libc::SIGKILL), 0);
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, TerminateProcess, PROCESS_TERMINATE,
        };
        let process = OpenProcess(PROCESS_TERMINATE, 0, old.welcome.pid);
        assert!(!process.is_null());
        assert_ne!(TerminateProcess(process, 1), 0);
        CloseHandle(process);
    }
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let event = events.recv().await.unwrap();
                assert_ne!(event.name, "daemon/reconnected");
                if event.name == "daemon/disconnected" && event.payload["restart_limit"] == true {
                    break;
                }
            }
        })
        .await
        .expect("failed automatic replacement must offer deliberate recovery");
    });
    assert_eq!(
        managed.client().role_list().unwrap_err().message,
        RESTART_LIMIT_NOTICE
    );
    assert!(managed
        .client()
        .session_resume(&session.id, None, None, false)
        .is_err());
    assert!(matches!(
        SocketTransport::connect(&daemon.launch.daemon_endpoint, daemon.hello(&daemon.hash)),
        Err(ConnectError::NotRunning)
    ));
    assert!(managed.client().reconnect().is_err());
    assert_eq!(
        managed.client().role_list().unwrap_err().message,
        RESTART_LIMIT_NOTICE
    );
    std::fs::rename(&unavailable, &daemon.launch.source).unwrap();
    managed.client().reconnect().unwrap();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while events.recv().await.unwrap().name != "daemon/reconnected" {}
        })
        .await
        .unwrap();
    });
    assert!(managed.client().role_list().is_ok());
    assert!(managed.client().session_live_ids().unwrap().is_empty());
    assert!(
        managed
            .client()
            .session_resume(&session.id, Some(80), Some(24), false)
            .is_err(),
        "crashed shells must be closed before explicit recovery"
    );
    let fresh = daemon.shell(&managed.client());
    assert_ne!(fresh.id, session.id);
    assert_eq!(
        managed.client().session_live_ids().unwrap().as_slice(),
        std::slice::from_ref(&fresh.id)
    );
    managed.shutdown().unwrap();
}

#[test]
fn same_daemon_socket_drops_preserve_sessions_and_pause_at_transport_limit() {
    use runner_core::protocol::managed::{
        ManagedTestPolicy, ManagedTransport, TRANSPORT_LIMIT_NOTICE,
    };
    let daemon = Daemon::new();
    let managed = ManagedTransport::connect_with_policy_for_test(
        daemon.launch.clone(),
        daemon.hash.clone(),
        ManagedTestPolicy {
            backoff_3rd: Duration::ZERO,
            backoff_4th: Duration::ZERO,
            ..Default::default()
        },
    )
    .unwrap();
    let initial_pid = managed.active_pid_for_test();
    let session = daemon.shell(&managed.client());
    let mut events = managed.client().subscribe();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();

    // Drops 1..=4 against a still-live daemon recover automatically with same_daemon=true
    // without tripping RESTART_LIMIT_NOTICE or stopping running sessions.
    for drop_num in 1..=4 {
        managed.drop_active_socket_for_test();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let event = events.recv().await.unwrap();
                    if event.name == "daemon/disconnected" {
                        assert_ne!(
                            event.payload["restart_limit"], true,
                            "drop {drop_num} against live daemon must not trip restart_limit"
                        );
                        assert_ne!(
                            event.payload["transport_limit"], true,
                            "drop {drop_num} must not trip transport_limit before 5th drop"
                        );
                    }
                    if event.name == "daemon/reconnected" {
                        assert_eq!(
                            event.payload["same_daemon"], true,
                            "drop {drop_num} must report same_daemon=true"
                        );
                        break;
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("drop {drop_num} auto-reconnect timed out"));
        });
        assert_eq!(managed.active_pid_for_test(), initial_pid);
        assert_eq!(
            managed.client().session_live_ids().unwrap().as_slice(),
            std::slice::from_ref(&session.id)
        );
    }

    // 5th drop within the 60 s window pauses with transport_limit and TRANSPORT_LIMIT_NOTICE
    // while runnerd and its live shell stay untouched.
    managed.drop_active_socket_for_test();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let event = events.recv().await.unwrap();
                assert_ne!(
                    event.name, "daemon/reconnected",
                    "5th same-daemon drop must pause instead of auto-reconnecting"
                );
                if event.name == "daemon/disconnected" {
                    assert_ne!(event.payload["restart_limit"], true);
                    if event.payload["transport_limit"] == true {
                        break;
                    }
                }
            }
        })
        .await
        .expect("5th same-daemon drop must emit transport_limit");
    });
    assert_eq!(
        managed.client().role_list().unwrap_err().message,
        TRANSPORT_LIMIT_NOTICE
    );
    let direct = daemon.connect();
    assert_eq!(direct.welcome.pid, initial_pid);
    assert_eq!(
        direct.client().session_live_ids().unwrap().as_slice(),
        std::slice::from_ref(&session.id)
    );
    drop(direct);

    // Explicit Try again recovers to the same live daemon with same_daemon=true and
    // resets the same-daemon drop window without arming crash probation.
    managed.client().reconnect().unwrap();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let event = events.recv().await.unwrap();
                if event.name == "daemon/reconnected" {
                    assert_eq!(event.payload["same_daemon"], true);
                    break;
                }
            }
        })
        .await
        .expect("manual reconnect after transport_limit must emit daemon/reconnected");
    });
    assert_eq!(managed.active_pid_for_test(), initial_pid);
    assert_eq!(
        managed.client().session_live_ids().unwrap().as_slice(),
        std::slice::from_ref(&session.id)
    );

    // A subsequent drop after recovering from transport_limit auto-recovers again.
    managed.drop_active_socket_for_test();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let event = events.recv().await.unwrap();
                if event.name == "daemon/reconnected" {
                    assert_eq!(event.payload["same_daemon"], true);
                    break;
                }
            }
        })
        .await
        .expect("post-recovery same-daemon drop must auto-reconnect");
    });
    assert_eq!(managed.active_pid_for_test(), initial_pid);
    managed.shutdown().unwrap();
}

#[test]
fn manual_retry_probation_expires_after_restart_window() {
    use runner_core::protocol::managed::{
        ManagedTestPolicy, ManagedTransport, RESTART_LIMIT_NOTICE,
    };
    use std::sync::atomic::{AtomicU64, Ordering};

    let kill_pid = |pid: u32| {
        #[cfg(unix)]
        unsafe {
            assert_eq!(libc::kill(pid as i32, libc::SIGKILL), 0);
        }
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::{
                OpenProcess, TerminateProcess, PROCESS_TERMINATE,
            };
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
            assert!(!process.is_null());
            assert_ne!(TerminateProcess(process, 1), 0);
            CloseHandle(process);
        }
    };

    let daemon = Daemon::new();
    let base = Instant::now();
    let offset_secs = Arc::new(AtomicU64::new(0));
    let clock_offset = Arc::clone(&offset_secs);
    let managed = ManagedTransport::connect_with_policy_for_test(
        daemon.launch.clone(),
        daemon.hash.clone(),
        ManagedTestPolicy {
            now: Arc::new(move || base + Duration::from_secs(clock_offset.load(Ordering::Acquire))),
            ..Default::default()
        },
    )
    .unwrap();
    let mut events = managed.client().subscribe();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();

    // Two real crashes auto-recover; the 3rd trips RESTART_LIMIT_NOTICE.
    for crash in 1..=2 {
        let old_pid = managed.active_pid_for_test();
        kill_pid(old_pid);
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    let event = events.recv().await.unwrap();
                    if event.name == "daemon/reconnected" {
                        assert_eq!(
                            event.payload["same_daemon"], false,
                            "real crash {crash} must report same_daemon=false"
                        );
                        break;
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("real crash {crash} auto-recovery timed out"));
        });
        assert_ne!(managed.active_pid_for_test(), old_pid);
    }

    let capped_pid = managed.active_pid_for_test();
    kill_pid(capped_pid);
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let event = events.recv().await.unwrap();
                assert_ne!(event.name, "daemon/reconnected");
                if event.name == "daemon/disconnected" && event.payload["restart_limit"] == true {
                    break;
                }
            }
        })
        .await
        .expect("3rd real crash must trip restart_limit");
    });
    assert_eq!(
        managed.client().role_list().unwrap_err().message,
        RESTART_LIMIT_NOTICE
    );

    // Explicit Try again recovers and arms manual_retry_at at t=0.
    managed.client().reconnect().unwrap();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let event = events.recv().await.unwrap();
                if event.name == "daemon/reconnected" {
                    assert_eq!(event.payload["same_daemon"], false);
                    break;
                }
            }
        })
        .await
        .expect("manual reconnect must emit daemon/reconnected");
    });
    let recovered_pid = managed.active_pid_for_test();
    assert_ne!(recovered_pid, capped_pid);

    // Advance clock past the 300 s restart window: manual_retry_at must expire so
    // a later real crash gets normal automatic recovery instead of immediate re-cap.
    offset_secs.store(301, Ordering::Release);
    kill_pid(recovered_pid);
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let event = events.recv().await.unwrap();
                if event.name == "daemon/disconnected" {
                    assert_ne!(
                        event.payload["restart_limit"], true,
                        "crash after 300 s probation expiry must not immediately re-cap"
                    );
                }
                if event.name == "daemon/reconnected" {
                    assert_eq!(event.payload["same_daemon"], false);
                    break;
                }
            }
        })
        .await
        .expect("post-window real crash must auto-recover");
    });
    assert_ne!(managed.active_pid_for_test(), recovered_pid);
    assert!(managed.client().role_list().is_ok());
    managed.shutdown().unwrap();
}

#[test]
fn disconnect_overlapping_backoff_reprobe_stops_without_reconnecting_or_spawning() {
    use runner_core::protocol::managed::{ManagedTestPolicy, ManagedTransport};
    use std::sync::Mutex;

    // Case 1: quit overlaps a backoff re-probe whose handshake succeeds against the
    // live daemon. Must NOT install the new socket or emit `daemon/reconnected`.
    {
        let daemon = Daemon::new();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let entered_tx = Mutex::new(Some(entered_tx));
        let release_rx = Mutex::new(release_rx);
        let managed = ManagedTransport::connect_with_policy_for_test(
            daemon.launch.clone(),
            daemon.hash.clone(),
            ManagedTestPolicy {
                backoff_3rd: Duration::ZERO,
                backoff_4th: Duration::ZERO,
                before_reprobe: Some(Arc::new(move || {
                    if let Some(tx) = entered_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let _ = release_rx.lock().unwrap().recv();
                })),
                ..Default::default()
            },
        )
        .unwrap();
        let mut events = managed.client().subscribe();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();

        for drop_num in 1..=2 {
            managed.drop_active_socket_for_test();
            runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        let event = events.recv().await.unwrap();
                        if event.name == "daemon/reconnected" {
                            break;
                        }
                    }
                })
                .await
                .unwrap_or_else(|_| panic!("drop {drop_num} auto-reconnect timed out"));
            });
        }
        let gen_before_drop3 = managed.connection_generation();
        managed.drop_active_socket_for_test();
        entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("3rd drop must enter backoff re-probe gate");

        managed.disconnect();
        release_tx.send(()).unwrap();
        assert!(
            managed.wait_reconnect_exit_for_test(Duration::from_secs(10)),
            "reconnect thread must exit after disconnect during live re-probe"
        );
        assert_eq!(
            managed.connection_generation(),
            gen_before_drop3,
            "disconnect during re-probe must not install the newly probed socket"
        );
        drop(managed);
        runtime.block_on(async {
            while let Ok(event) = events.recv().await {
                assert_ne!(
                    event.name, "daemon/reconnected",
                    "disconnect during re-probe must not emit daemon/reconnected"
                );
            }
        });
        let stop = daemon.connect();
        stop.shutdown(true).unwrap();
        daemon_process::wait_unlocked(
            &daemon.launch.paths.app_data_dir,
            daemon_process::DAEMON_STOP_TIMEOUT,
        )
        .unwrap();
        drop(stop);
    }

    // Case 2: quit overlaps a backoff re-probe whose handshake fails because runnerd
    // exited. Must NOT fall through to `connect_or_spawn_with_restart` and spawn a replacement.
    {
        let daemon = Daemon::new();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let entered_tx = Mutex::new(Some(entered_tx));
        let release_rx = Mutex::new(release_rx);
        let managed = ManagedTransport::connect_with_policy_for_test(
            daemon.launch.clone(),
            daemon.hash.clone(),
            ManagedTestPolicy {
                backoff_3rd: Duration::ZERO,
                backoff_4th: Duration::ZERO,
                before_reprobe: Some(Arc::new(move || {
                    if let Some(tx) = entered_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let _ = release_rx.lock().unwrap().recv();
                })),
                ..Default::default()
            },
        )
        .unwrap();
        let mut events = managed.client().subscribe();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();

        for drop_num in 1..=2 {
            managed.drop_active_socket_for_test();
            runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        let event = events.recv().await.unwrap();
                        if event.name == "daemon/reconnected" {
                            break;
                        }
                    }
                })
                .await
                .unwrap_or_else(|_| panic!("drop {drop_num} auto-reconnect timed out"));
            });
        }
        managed.drop_active_socket_for_test();
        entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("3rd drop must enter backoff re-probe gate");

        // Stop the live daemon while the reconnect thread is paused at the re-probe gate,
        // then disconnect the client so the failed re-probe sees `stopping == true`.
        let stop =
            SocketTransport::connect(&daemon.launch.daemon_endpoint, daemon.hello("")).unwrap();
        stop.shutdown(true).unwrap();
        daemon_process::wait_unlocked(
            &daemon.launch.paths.app_data_dir,
            daemon_process::DAEMON_STOP_TIMEOUT,
        )
        .unwrap();
        drop(stop);

        managed.disconnect();
        release_tx.send(()).unwrap();
        assert!(
            managed.wait_reconnect_exit_for_test(Duration::from_secs(10)),
            "reconnect thread must exit after disconnect during failed re-probe"
        );
        assert!(
            matches!(
                SocketTransport::connect(
                    &daemon.launch.daemon_endpoint,
                    daemon.hello(&daemon.hash)
                ),
                Err(ConnectError::NotRunning)
            ),
            "quitting client must not spawn a replacement daemon after failed re-probe"
        );
        drop(managed);
        runtime.block_on(async {
            while let Ok(event) = events.recv().await {
                assert_ne!(event.name, "daemon/reconnected");
                assert_ne!(event.payload["restart_limit"], true);
            }
        });
    }
}

#[test]
fn slow_sqlite_request_does_not_block_another_request() {
    let mut daemon = Daemon::new();
    let socket = daemon.start();
    let pool =
        runner_daemon::db::open_pool(&daemon.launch.paths.app_data_dir.join("runner.db")).unwrap();
    let conn = pool.get().unwrap();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let client = socket.client();
    let slow = std::thread::spawn(move || client.session_rename("missing", Some("title".into())));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!slow.is_finished());
    let start = Instant::now();
    assert!(socket.client().window_snapshot().unwrap().is_empty());
    assert!(start.elapsed() < Duration::from_millis(500));
    conn.execute_batch("ROLLBACK").unwrap();
    assert!(slow
        .join()
        .unwrap()
        .unwrap_err()
        .message
        .contains("session not found"));
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let client = socket.client();
    let slow_window =
        std::thread::spawn(move || client.node_mark_viewed("slow", "missing", Vec::new(), None));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!slow_window.is_finished());
    let start = Instant::now();
    socket.client().window_register("fast").unwrap();
    assert!(start.elapsed() < Duration::from_millis(500));
    conn.execute_batch("ROLLBACK").unwrap();
    assert!(slow_window.join().unwrap().unwrap().is_none());
    socket.shutdown(true).unwrap();
    daemon.stopped();
}

#[cfg(unix)]
fn process_exists(pid: u32) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}
#[cfg(windows)]
fn process_exists(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let mut code = 0;
        let alive = GetExitCodeProcess(process, &mut code) != 0 && code == 259;
        CloseHandle(process);
        alive
    }
}

#[cfg(unix)]
#[test]
#[ignore = "manual socket terminal latency and throughput gate"]
fn socket_terminal_benchmark() {
    use runner_terminal::terminal::{TerminalBridge, TerminalMirror};
    use std::io::Write;
    use std::sync::{Condvar, Mutex};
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
                assert!(!left.is_zero(), "benchmark timeout");
                let tick = self.tick.lock().unwrap();
                drop(
                    self.changed
                        .wait_timeout_while(tick, left, |tick| *tick == observed)
                        .unwrap(),
                );
            }
        }
    }
    fn contains(mirror: &TerminalMirror, marker: &str) -> bool {
        mirror
            .visible_lines()
            .iter()
            .any(|line| line.trim() == marker)
    }
    let mut daemon = Daemon::new();
    let socket = daemon.start();
    let client = socket.client();
    let wake = Arc::new(Wake::default());
    let notify = wake.clone();
    let bridge = TerminalBridge::new(client.clone(), Arc::new(move || notify.notify())).unwrap();
    let cat = |script: &str| {
        let shell = daemon.shell(&client);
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
    let mut samples = Vec::with_capacity(10_000);
    for i in 0..10_000 {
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
    const BYTES: usize = 50 * 1024 * 1024;
    let mut line = vec![b'x'; 79];
    line.push(b'\n');
    let block = line.repeat(8192);
    for _ in 0..BYTES / block.len() {
        burst_file.write_all(&block).unwrap();
    }
    burst_file.write_all(&block[..BYTES % block.len()]).unwrap();
    burst_file.flush().unwrap();
    let path = burst_file.path().to_str().unwrap().replace('\'', "'\\''");
    let burst=cat(&format!("stty raw -echo; printf 'BENCH_READY\\r\\n'; read start; cat '{path}'; printf '\\r\\nBENCH_DONE\\r\\n'; exec cat"));
    let burst_view = burst.view();
    let start = Instant::now();
    burst.write_user_bytes(b"\n").unwrap();
    wake.until(Duration::from_secs(180), || contains(&burst, "BENCH_DONE"));
    let elapsed = start.elapsed().as_secs_f64();
    println!("socket_terminal_benchmark platform={} samples={} echo_p50_ms={:.6} echo_p99_ms={:.6} burst_bytes={} burst_seconds={:.6} burst_mib_per_second={:.6}",std::env::consts::OS,samples.len(),samples[4999],samples[9899],BYTES,elapsed,50.0/elapsed);
    drop((echo_view, burst_view));
    client.session_close(echo.session_id()).unwrap();
    client.session_close(burst.session_id()).unwrap();
    socket.shutdown(true).unwrap();
    daemon.stopped();
}

#[test]
#[ignore = "manual main-thread socket round-trip inventory"]
fn socket_request_latencies() {
    use runner_core::protocol::{Request, Response, Transport};
    use serde_json::json;
    let mut daemon = Daemon::new();
    let socket = daemon.start();
    let home = daemon.launch.paths.home_dir.as_ref().unwrap();
    let inputs = json!({"home":home,"login_path":"","system_path":"","sidecar":daemon.launch.source,"local_bin":home.join("bin"),"system_bin":home.join("system-bin"),"system_bin_writable":false,"debug":true,"platform":if cfg!(windows) {"Windows"} else {"Unix"}});
    let fixtures = [
        (
            "agent_skill_install_root",
            json!({"root":home,"debug":false,"content":"missing"}),
        ),
        ("agent_skill_remove", json!({"home":home,"debug":false})),
        (
            "agent_skill_status_root",
            json!({"root":home,"debug":false,"expected":"missing"}),
        ),
        ("app_woke", json!({})),
        ("command_directory_writable", json!({"path":home})),
        (
            "command_install_default",
            json!({"inputs":inputs,"system":false}),
        ),
        ("command_status", json!({"inputs":inputs,"system":false})),
        ("crew_list_all", json!({})),
        ("file_link_environment", json!({})),
        ("mark_blurred", json!({"label":"missing"})),
        ("mark_direct_sessions_viewed", json!({"session_ids":[]})),
        ("mark_focused", json!({"label":"missing"})),
        (
            "mcp_client_status",
            json!({"client":"ClaudeCode","path":home,"binary":"missing"}),
        ),
        (
            "mcp_remove_runner_entry",
            json!({"client":"ClaudeCode","path":home,"binary":"missing"}),
        ),
        (
            "mcp_validate_edit",
            json!({"client":"ClaudeCode","name":"missing","text":"{}","also":[]}),
        ),
        ("mission_grid_hint_set", json!({"cols":80,"rows":24})),
        ("mission_list_summary_impl", json!({"crew_id":null})),
        (
            "mission_rename_impl",
            json!({"id":"missing","title":"missing"}),
        ),
        ("node_list", json!({})),
        (
            "node_mark_viewed",
            json!({"window_label":"missing","id":"missing","member_ids":[],"viewed_session_id":null}),
        ),
        (
            "node_mission_layout_set",
            json!({"node_id":"missing","layout":"{}"}),
        ),
        (
            "node_move",
            json!({"id":"missing","parent_id":null,"ordered_ids":[]}),
        ),
        ("node_rename", json!({"id":"missing","name":"missing"})),
        ("node_reorder_pinned", json!({"ordered_ids":[]})),
        ("node_set_pinned", json!({"id":"missing","pinned":false})),
        ("node_tab_delete", json!({"node_id":"missing"})),
        (
            "node_tab_upsert",
            json!({"input":{"id":"bench-tab","parent_id":null,"name":"Bench","layout":"{}"}}),
        ),
        ("project_create", json!({"name":"missing","cwd":home})),
        ("project_delete", json!({"id":"missing"})),
        ("project_list", json!({})),
        ("project_rename", json!({"id":"missing","name":"missing"})),
        (
            "report_subjects",
            json!({"label":"missing","subjects":[],"viewed_session_id":null}),
        ),
        ("role_list", json!({})),
        ("runtime_catalog", json!({})),
        ("runtime_check_updates", json!({"force":false})),
        ("runtime_refresh_models", json!({"runtimes":[]})),
        ("runtime_request_models", json!({"runtimes":[]})),
        ("runtime_status_list", json!({})),
        ("session_close", json!({"session_id":"missing"})),
        ("session_details", json!({})),
        ("session_get", json!({"session_id":"missing"})),
        ("session_list_recent_direct", json!({})),
        (
            "session_rename",
            json!({"session_id":"missing","title":null}),
        ),
        (
            "session_shell_has_foreground_process",
            json!({"session_id":"missing"}),
        ),
        (
            "session_start_direct_with_speed",
            json!({"role_id":"missing","runtime":null,"model":null,"effort":null,"speed":null,"scope":"Root","cwd":home,"cols":80,"rows":24}),
        ),
        (
            "session_start_runtime_with_speed",
            json!({"runtime":"invalid","scope":"Root","cwd":home,"cols":80,"rows":24,"model":null,"effort":null,"speed":null}),
        ),
        (
            "session_start_shell_in",
            json!({"scope":"Root","cwd":home,"cols":80,"rows":24}),
        ),
        ("session_status_snapshot", json!({})),
        (
            "session_take_resume_on_launch",
            json!({"session_id":"missing"}),
        ),
        ("unregister", json!({"label":"missing"})),
        ("usage_refresh", json!({"reason":"Button"})),
        ("usage_set_enabled", json!({"runtimes":[]})),
        ("window_register", json!({"label":"missing"})),
        (
            "window_set_mission",
            json!({"label":"missing","id":"missing","focused":false}),
        ),
    ];
    for (name, args) in fixtures {
        let mut samples = Vec::new();
        let mut errors = 0;
        for _ in 0..100 {
            let request: Request = serde_json::from_value(json!({name:args})).unwrap();
            let start = Instant::now();
            let response = socket.call(request).unwrap();
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
            if let Response::session_start_shell_in(Ok(shell)) = &response {
                socket.client().session_close(&shell.id).unwrap();
            }
            let result = serde_json::to_value(response).unwrap();
            if result
                .get(name)
                .and_then(|result| result.get("Err"))
                .is_some()
            {
                errors += 1;
            }
        }
        samples.sort_by(f64::total_cmp);
        println!(
            "request_latency name={name} samples=100 errors={errors} p50_ms={:.6} p99_ms={:.6}",
            samples[49], samples[98]
        );
    }
    socket.shutdown(true).unwrap();
    daemon.stopped();
}

#[test]
fn stopping_during_startup_preserves_every_resume_claim() {
    let mut daemon = Daemon::new();
    let socket = daemon.start();
    for _ in 0..12 {
        daemon.shell(&socket.client());
    }
    socket.shutdown(true).unwrap();
    daemon.stopped();
    drop(socket);
    for _ in 0..3 {
        let resumed = daemon.start();
        resumed.shutdown(true).unwrap();
        daemon.stopped();
        let pool =
            runner_daemon::db::open_pool(&daemon.launch.paths.app_data_dir.join("runner.db"))
                .unwrap();
        let pending: i64 = pool
            .get()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM sessions WHERE resume_on_launch != 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            pending, 12,
            "stopping during resume must preserve all claims"
        );
    }
}

#[test]
fn disconnect_removes_owned_windows_and_preserves_other_clients() {
    use runner_core::protocol::window::Subject;
    let mut daemon = Daemon::new();
    let crashed = daemon.start();
    let survivor = daemon.connect();
    let client = crashed.client();
    client.window_register("crashed").unwrap();
    client
        .report_subjects(
            "crashed",
            vec![Subject::DirectChat("chat-1".into())],
            Some("chat-1"),
        )
        .unwrap();
    client.mark_focused("crashed").unwrap();
    client.window_register("replaced").unwrap();
    survivor.client().window_register("survivor").unwrap();
    survivor.client().window_register("replaced").unwrap();
    assert!(client.mark_focused("replaced").is_err());
    drop(client);
    drop(crashed);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let windows = survivor.client().window_snapshot().unwrap();
        if windows.len() == 2 {
            assert_eq!(
                windows
                    .iter()
                    .map(|entry| entry.label.as_str())
                    .collect::<Vec<_>>(),
                vec!["replaced", "survivor"]
            );
            assert!(windows
                .iter()
                .all(|entry| !entry.focused && entry.viewed_session_id.is_none()));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "disconnected window remains registered: {windows:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    survivor.shutdown(true).unwrap();
    daemon.stopped();
}

#[test]
fn managed_disconnect_keeps_sessions_and_stop_stamps_them() {
    use runner_core::protocol::managed::ManagedTransport;
    let daemon = Daemon::new();
    let managed = ManagedTransport::connect(daemon.launch.clone(), daemon.hash.clone()).unwrap();
    let session = daemon.shell(&managed.client());
    managed.disconnect();
    drop(managed);
    let reattached = daemon.connect();
    let client = reattached.client();
    assert!(client.session_live_ids().unwrap().contains(&session.id));
    assert!(client.attach(&session.id).is_ok());
    drop(reattached);
    let managed = ManagedTransport::connect(daemon.launch.clone(), daemon.hash.clone()).unwrap();
    managed.shutdown().unwrap();
    let pool =
        runner_daemon::db::open_pool(&daemon.launch.paths.app_data_dir.join("runner.db")).unwrap();
    let row = runner_daemon::repo::session::get_row(&pool.get().unwrap(), &session.id)
        .unwrap()
        .unwrap();
    assert!(row.resume_on_launch);
    assert_eq!(row.status, runner_daemon::model::SessionStatus::Stopped);
}

#[test]
fn mismatch_restart_reports_successful_resumes_even_to_late_subscribers() {
    use runner_core::protocol::managed::ManagedTransport;
    use std::io::Write;
    let mut daemon = Daemon::new();
    let old = daemon.start();
    let session = daemon.shell(&old.client());
    std::fs::OpenOptions::new()
        .append(true)
        .open(&daemon.launch.source)
        .unwrap()
        .write_all(b"runner-lifecycle-test-build")
        .unwrap();
    let new_hash = daemon_process::executable_hash(&daemon.launch.source).unwrap();
    assert_ne!(new_hash, daemon.hash);
    let mut launch = daemon.launch.clone();
    launch.app = true;
    let managed = ManagedTransport::connect(launch, new_hash.clone()).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut events = managed.client().subscribe();
    let count = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let event = events.recv().await.unwrap();
                if event.name == "daemon/restarted" {
                    break event.payload["count"].as_u64().unwrap();
                }
            }
        })
        .await
        .unwrap()
    });
    assert_eq!(count, 1);
    assert!(managed
        .client()
        .session_live_ids()
        .unwrap()
        .contains(&session.id));
    assert_eq!(
        SocketTransport::connect(&daemon.launch.daemon_endpoint, daemon.hello(&new_hash))
            .unwrap()
            .welcome
            .exe_sha256,
        new_hash
    );
    let mut late = managed.client().subscribe();
    let cached = runtime.block_on(late.recv()).unwrap();
    assert_eq!(cached.name, "daemon/restarted");
    assert_eq!(cached.payload["count"], 1);
    managed.shutdown().unwrap();
    daemon.stopped();
}

#[test]
fn older_app_sentinel_accepts_and_closes_without_serving_requests() {
    let mut daemon = Daemon::new();
    let socket = daemon.start();
    #[cfg(unix)]
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            use tokio::io::AsyncReadExt;
            let mut stream = tokio::net::UnixStream::connect(&daemon.launch.mcp_endpoint.0)
                .await
                .unwrap();
            let closed = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut [0]))
                .await
                .unwrap();
            assert_eq!(closed.unwrap(), 0);
        });
    }
    #[cfg(windows)]
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            use tokio::io::AsyncReadExt;
            use windows_sys::Win32::Foundation::ERROR_PIPE_NOT_CONNECTED;
            let mut stream = tokio::net::windows::named_pipe::ClientOptions::new()
                .open(&daemon.launch.mcp_endpoint.0)
                .unwrap();
            let closed = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut [0]))
                .await
                .unwrap();
            match closed {
                Ok(n) => assert_eq!(n, 0),
                Err(error) => assert!(
                    matches!(
                        error.kind(),
                        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::UnexpectedEof
                    ) || error.raw_os_error() == Some(ERROR_PIPE_NOT_CONNECTED as i32),
                    "unexpected sentinel read error: {error:?}"
                ),
            }
            assert!(runner_daemon::ipc::IpcListener::bind(&daemon.launch.mcp_endpoint).is_err());
        });
    }
    assert!(socket.client().role_list().is_ok());
    socket.shutdown(true).unwrap();
    daemon.stopped();
}

#[cfg(unix)]
#[test]
fn older_app_replacing_sentinel_stops_daemon_and_preserves_replacement() {
    let mut daemon = Daemon::new();
    let socket = daemon.start();
    std::fs::remove_file(&daemon.launch.mcp_endpoint.0).unwrap();
    let replacement =
        std::os::unix::net::UnixListener::bind(&daemon.launch.mcp_endpoint.0).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while daemon.child.as_mut().unwrap().try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "runnerd ignored the older app sentinel replacement"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(socket.client().role_list().is_err());
    assert!(!daemon.launch.daemon_endpoint.0.exists());
    assert!(daemon.launch.mcp_endpoint.0.exists());
    daemon_process::wait_unlocked(&daemon.launch.paths.app_data_dir, Duration::from_secs(1))
        .unwrap();
    drop(replacement);
}

#[cfg(unix)]
#[test]
fn undecodable_request_reports_protocol_skew_and_keeps_control_connection_alive() {
    use runner_core::protocol::wire::{self, Frame};
    let mut daemon = Daemon::new();
    let socket = daemon.start();
    let mut stream =
        std::os::unix::net::UnixStream::connect(&daemon.launch.daemon_endpoint.0).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    Frame::json(wire::HELLO, &daemon.hello(""))
        .unwrap()
        .write(&mut stream)
        .unwrap();
    assert_eq!(Frame::read(&mut stream).unwrap().kind, wire::WELCOME);
    Frame::json(
        wire::REQUEST,
        &serde_json::json!({"id": 42, "request": {"future_operation": {}}}),
    )
    .unwrap()
    .write(&mut stream)
    .unwrap();
    loop {
        let frame = Frame::read(&mut stream).unwrap();
        if frame.kind == wire::REQUEST_ERROR {
            let error: wire::RequestError = frame.decode().unwrap();
            assert_eq!(error.id, 42);
            assert_eq!(error.message, runner_cli::client::VERSION_SKEW_MESSAGE);
            break;
        }
    }
    assert!(socket.client().role_list().is_ok());
    Frame::json(
        wire::SHUTDOWN,
        &wire::Shutdown {
            stop_sessions: true,
            takeover: false,
        },
    )
    .unwrap()
    .write(&mut stream)
    .unwrap();
    daemon.stopped();
}

#[cfg(windows)]
#[test]
fn windows_spawned_daemon_delivers_ctrl_c_to_conpty_child() {
    use serde_json::json;

    let mut daemon = Daemon::new();
    // Spawn through `Launch::spawn` so `spawn_windows` applies
    // `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` just like production.
    daemon.child = Some(daemon.launch.spawn().unwrap());
    let transport = daemon.connect();
    let client = DaemonClient::new(transport.clone());

    let script = daemon.root.path().join("ctrl-c-ping.ps1");
    std::fs::write(
        &script,
        "& C:\\Windows\\System32\\ping.exe -n 30 127.0.0.1\r\n",
    )
    .unwrap();
    let role = client
        .role_create(
            serde_json::from_value(json!({
                "handle": "ctrl-c-ping",
                "display_name": "Ctrl+C Ping",
                "runtime": "codex",
                "command": r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                "args": ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script],
            }))
            .unwrap(),
        )
        .unwrap();
    let spawned = client
        .session_start_direct(
            role.id,
            None,
            None,
            None,
            ProjectScope::Root,
            Some(daemon.root.path().to_string_lossy().into()),
            Some(80),
            Some(24),
        )
        .unwrap();

    let mut attachment = client.attach(&spawned.id).unwrap();
    if !attachment
        .snapshot
        .bytes
        .windows(9)
        .any(|chunk| chunk == b"127.0.0.1")
    {
        output_until(&mut attachment.frames, b"127.0.0.1");
    }

    let interrupted_at = Instant::now();
    transport.client().input(&spawned.id, b"\x03").unwrap();

    let (closed_tx, closed_rx) = std::sync::mpsc::channel();
    let mut frames = attachment.frames;
    let reader = std::thread::spawn(move || {
        while frames.recv().is_ok() {}
        let _ = closed_tx.send(());
    });
    let exited = closed_rx.recv_timeout(Duration::from_secs(10)).is_ok();
    if !exited {
        let _ = client.session_close(&spawned.id);
    }
    reader.join().unwrap();
    assert!(
        exited,
        "ConPTY child in spawned runnerd ignored Ctrl+C for {:?}",
        interrupted_at.elapsed()
    );
    assert!(
        client.role_list().is_ok(),
        "runnerd stopped serving after interrupting ConPTY child"
    );

    transport.shutdown(true).unwrap();
    daemon.stopped();
}
