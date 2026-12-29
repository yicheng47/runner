use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "common/daemon.rs"]
mod daemon_fixture;

use daemon_fixture::Daemon;
use runner_core::daemon_process;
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
                TerminalFrame::GraphicsSync { .. }
                | TerminalFrame::Graphics { .. }
                | TerminalFrame::RawStaticGraphics { .. } => panic!("unexpected graphics frame"),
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

#[test]
fn typed_input_echo_and_draft_hold_over_socket_and_managed_transport() {
    use runner_core::protocol::managed::ManagedTransport;
    use runner_core::protocol::session::{
        SessionCaller, SessionOpError, SessionSendArgs, SessionSendPayload,
    };
    use runner_core::protocol::terminal::{InputEvent, InputKind};
    use serde_json::json;

    let mut daemon = Daemon::new();
    let socket = daemon.start();
    let managed = ManagedTransport::connect(daemon.launch.clone(), daemon.hash.clone()).unwrap();
    let client = socket.client();
    // A local line editor with a Codex prompt. Wait for attachment before drawing it.
    #[cfg(unix)]
    let (command, args) = {
        let script = daemon.root.path().join("editor.sh");
        std::fs::write(
            &script,
            "read start\nprintf '\\033]7501;state=idle:app=codex\\007> '\nread draft\n",
        )
        .unwrap();
        ("/bin/sh", vec!["editor.sh"])
    };
    #[cfg(windows)]
    let (command, args) = {
        std::fs::write(
            daemon.root.path().join("editor.cmd"),
            "@echo off\r\nset /p start=\r\nset /p \"draft=> \"\r\n",
        )
        .unwrap();
        (
            r"C:\Windows\System32\cmd.exe",
            vec!["/d", "/c", "editor.cmd"],
        )
    };
    let role = client.role_create(serde_json::from_value(json!({
        "handle":"editor", "display_name":"Editor", "runtime":"codex", "command":command, "args":args, "env":{},
    })).unwrap()).unwrap();
    let mut ids = Vec::new();
    for transport in [client.clone(), managed.client()] {
        let id = transport
            .session_start_direct(
                role.id.clone(),
                None,
                None,
                None,
                ProjectScope::Root,
                Some(daemon.root.path().to_string_lossy().into_owned()),
                Some(80),
                Some(24),
            )
            .unwrap()
            .id;
        let mut terminal = transport.attach(&id).unwrap();
        transport.input(&id, b"start\r").unwrap();
        output_until(&mut terminal.frames, b">");
        let before = transport.terminal_input_reset_guard(&id).unwrap();
        transport
            .typed_input(
                &id,
                InputEvent::Key {
                    kind: InputKind::Content { text: "k".into() },
                },
                b"k",
            )
            .unwrap();
        output_until(&mut terminal.frames, b"k");
        assert_eq!(
            transport.terminal_input_reset_guard(&id).unwrap(),
            before + 1
        );
        transport
            .typed_input(
                &id,
                InputEvent::Paste {
                    text: "paste".into(),
                },
                b"paste",
            )
            .unwrap();
        output_until(&mut terminal.frames, b"paste");
        assert_eq!(
            transport.terminal_input_reset_guard(&id).unwrap(),
            before + 2
        );
        ids.push(id);
    }
    for id in ids {
        let caller = SessionCaller::Operator { session_id: None };
        let target = client
            .session_resolve_live(caller.clone(), &id)
            .unwrap()
            .unwrap();
        // The Windows fixture has no idle OSC, so allow the 10 s startup grace and its next poll.
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut backoff = Duration::from_millis(1);
        loop {
            let result = client
                .session_send(SessionSendArgs {
                    caller: caller.clone(),
                    session_id: id.clone(),
                    started_at: target.started_at,
                    payload: SessionSendPayload::Text("blocked".into()),
                })
                .unwrap();
            match result {
                Err(SessionOpError::Refused(reason)) if reason.contains("unsent draft") => break,
                Err(SessionOpError::Refused(reason)) => {
                    assert!(
                        Instant::now() < deadline,
                        "draft refusal deadline: {reason}, {:?}",
                        client.session_get_with_status(&id)
                    );
                    std::thread::sleep(backoff);
                    backoff = (backoff * 2).min(Duration::from_millis(100));
                }
                other => panic!("expected draft refusal, got {other:?}"),
            }
        }
    }
    managed.disconnect();
    socket.shutdown(true).unwrap();
    daemon.stopped();
}

#[cfg(all(windows, debug_assertions))]
fn clean_windows_cli_command(exe: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(exe);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("RUNNER_") {
            cmd.env_remove(key);
        }
    }
    cmd.env_remove("MISSION_CWD");
    cmd
}

#[cfg(all(windows, debug_assertions))]
#[test]
fn windows_cli_rejects_invalid_dev_data_dir_loudly_without_touching_default_profile() {
    let cli = env!("CARGO_BIN_EXE_runner-agent-cli");
    let isolated_appdata = tempfile::tempdir().unwrap();
    let nonce = ulid::Ulid::new();
    let guard_daemon_pipe = format!(r"\\.\pipe\runner-test-invalid-guard-{nonce}");
    let guard_mcp_pipe = format!(r"\\.\pipe\runner-test-invalid-mcp-{nonce}");
    for bad in ["", "   ", r"relative\profile", r"\\server\share\profile"] {
        for args in [
            &["status"][..],
            &["daemon", "status"][..],
            &["daemon", "stop"][..],
        ] {
            let output = clean_windows_cli_command(cli)
                .args(args)
                .env("APPDATA", isolated_appdata.path())
                .env("RUNNER_TEST_DAEMON_ENDPOINT", &guard_daemon_pipe)
                .env("RUNNER_TEST_MCP_ENDPOINT", &guard_mcp_pipe)
                .env(runner_core::app_paths::DEV_DATA_DIR_ENV, bad)
                .output()
                .unwrap();
            assert!(
                !output.status.success(),
                "args={args:?} bad={bad:?} unexpectedly succeeded: stdout={}",
                String::from_utf8_lossy(&output.stdout)
            );
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains(runner_core::app_paths::DEV_DATA_DIR_ENV),
                "args={args:?} bad={bad:?} missing var name in stderr: {stderr}"
            );
        }
    }
}

#[cfg(all(windows, debug_assertions))]
#[test]
fn windows_cli_private_dev_data_dir_scopes_status_and_daemon_lifecycle() {
    let temp = tempfile::tempdir().unwrap();
    let profile_dir = temp.path().join("Private-Profile-A");
    let source = PathBuf::from(env!("CARGO_BIN_EXE_runner-agent-cli"));
    runner_core::cli_install::install_from_source(&profile_dir, &source).unwrap();
    let installed_cli = profile_dir
        .join("bin")
        .join(runner_core::cli_install::AGENT_DEST_BIN_NAME);
    let installed_daemon = profile_dir
        .join("bin")
        .join(runner_core::cli_install::DAEMON_DEST_BIN_NAME);

    // Start an isolated `runnerd.exe` on the exact scoped pipes derived for
    // `RUNNER_DEV_DATA_DIR` so background usage/telemetry/Tailscale probes stay
    // disabled while the CLI and scrubbed mission shim resolve the pipes solely
    // from `RUNNER_DEV_DATA_DIR`.
    let isolated_home = temp.path().join("home");
    std::fs::create_dir_all(&isolated_home).unwrap();
    let instance_id = runner_core::app_paths::windows_instance_identifier(true, Some(&profile_dir));
    let suffix = instance_id
        .strip_prefix("com.wycstudios.runner-dev-")
        .unwrap();
    let expected_daemon_pipe = format!(r"\\.\pipe\com.wycstudios.runnerd-dev-{suffix}");
    let expected_mcp_pipe = format!(r"\\.\pipe\com.wycstudios.runner-dev-{suffix}");
    let child = clean_windows_cli_command(&installed_daemon)
        .arg("--app-data-dir")
        .arg(&profile_dir)
        .arg("--log-dir")
        .arg(profile_dir.join("logs"))
        .arg("--home-dir")
        .arg(&isolated_home)
        .arg("--endpoint")
        .arg(&expected_daemon_pipe)
        .arg("--mcp-endpoint")
        .arg(&expected_mcp_pipe)
        .arg("--isolated")
        .env(runner_core::app_paths::DEV_DATA_DIR_ENV, &profile_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();

    // Only terminate our own spawned child on panic/failure; never run an
    // unconditional `daemon stop` in Drop that could touch another endpoint.
    struct ChildGuard(Option<std::process::Child>);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                if child.try_wait().ok().flatten().is_none() {
                    let _ = child.kill();
                }
                let _ = child.wait();
            }
        }
    }
    let mut guard = ChildGuard(Some(child));

    // Wait for the private daemon to answer `daemon status --json` via a
    // case/separator variant of `RUNNER_DEV_DATA_DIR`.
    let variant = format!(
        "{}/",
        profile_dir
            .to_string_lossy()
            .replace('\\', "/")
            .to_lowercase()
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let daemon_status: serde_json::Value = loop {
        let out = clean_windows_cli_command(&installed_cli)
            .args(["daemon", "status", "--json"])
            .env(runner_core::app_paths::DEV_DATA_DIR_ENV, &variant)
            .output()
            .unwrap();
        if out.status.success() {
            break serde_json::from_slice(&out.stdout).unwrap();
        }
        assert!(
            guard.0.as_mut().unwrap().try_wait().unwrap().is_none(),
            "private runnerd exited unexpectedly; stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            Instant::now() < deadline,
            "private runnerd did not answer daemon status; stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(daemon_status["running"], serde_json::Value::Bool(true));
    assert_eq!(
        daemon_status["pid"].as_u64(),
        Some(u64::from(guard.0.as_ref().unwrap().id()))
    );

    let status_out = clean_windows_cli_command(&installed_cli)
        .args(["status", "--json"])
        .env(runner_core::app_paths::DEV_DATA_DIR_ENV, &profile_dir)
        .output()
        .unwrap();
    assert!(
        status_out.status.success(),
        "status failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&status_out.stdout),
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status: serde_json::Value = serde_json::from_slice(&status_out.stdout).unwrap();
    let socket = status["socket"].as_str().unwrap();
    assert!(
        socket.starts_with(r"\\.\pipe\com.wycstudios.runnerd-dev-"),
        "expected scoped dev pipe, got {socket}"
    );
    assert_eq!(
        PathBuf::from(status["sidecar"].as_str().unwrap()),
        installed_cli
    );
    assert_eq!(status["sidecar_present"], serde_json::Value::Bool(true));

    // A mission slot exe shim carrying baked `RUNNER_DEV_DATA_DIR` must still reach
    // this exact private daemon when invoked from a scrubbed child environment.
    let shim_dir = profile_dir.join("missions/m1/shims/coder/bin");
    std::fs::create_dir_all(&shim_dir).unwrap();
    let event_log = profile_dir.join("missions/m1/events.ndjson");
    runner_daemon::cli_install::install_exe_shim(
        &shim_dir,
        &runner_core::cli_install::SessionShimConfig {
            runner: installed_cli.clone(),
            env: std::collections::BTreeMap::from([
                ("RUNNER_MISSION_ID".to_owned(), Some("m1".to_owned())),
                ("RUNNER_HANDLE".to_owned(), Some("coder".to_owned())),
                (
                    "RUNNER_EVENT_LOG".to_owned(),
                    Some(event_log.to_string_lossy().into_owned()),
                ),
                (
                    runner_core::app_paths::DEV_DATA_DIR_ENV.to_owned(),
                    Some(variant.clone()),
                ),
                (runner_core::protocol::SESSION_CLI_ENV.to_owned(), None),
            ]),
        },
    )
    .unwrap();
    let shim_exe = shim_dir.join(runner_core::cli_install::AGENT_DEST_BIN_NAME);
    let scrubbed_out = clean_windows_cli_command(&shim_exe)
        .args(["status", "--json"])
        .output()
        .unwrap();
    assert!(
        scrubbed_out.status.success(),
        "scrubbed mission shim status failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&scrubbed_out.stdout),
        String::from_utf8_lossy(&scrubbed_out.stderr)
    );
    let scrubbed_status: serde_json::Value = serde_json::from_slice(&scrubbed_out.stdout).unwrap();
    assert_eq!(scrubbed_status["socket"].as_str(), Some(socket));
    assert!(runner_core::app_paths::same_lexical_checkout_path(
        std::path::Path::new(scrubbed_status["sidecar"].as_str().unwrap()),
        &installed_cli
    ));
    assert_eq!(
        scrubbed_status["sidecar_present"],
        serde_json::Value::Bool(true)
    );

    let stop_out = clean_windows_cli_command(&installed_cli)
        .args(["daemon", "stop", "--json"])
        .env(runner_core::app_paths::DEV_DATA_DIR_ENV, &profile_dir)
        .output()
        .unwrap();
    assert!(
        stop_out.status.success(),
        "daemon stop failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&stop_out.stdout),
        String::from_utf8_lossy(&stop_out.stderr)
    );
    // Keep the handle inside `guard` until exit is confirmed so a timeout panic still kills it.
    let exit_deadline = Instant::now() + Duration::from_secs(10);
    while guard.0.as_mut().unwrap().try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < exit_deadline,
            "private runnerd did not exit after daemon stop"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = guard.0.take();
    assert!(profile_dir.join("runner.db").is_file());
    assert!(profile_dir.join("logs").join("runnerd.log").is_file());
}
