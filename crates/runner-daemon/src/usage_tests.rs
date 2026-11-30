use super::*;
#[cfg(unix)]
use crate::runtimes::{
    claude_code::usage::read_claude_credentials_with, codex::usage::fetch_codex_with_timeout,
};
use crate::runtimes::{
    claude_code::usage::{
        claude_response, keychain_account, keychain_error_reason, parse_claude, parse_credentials,
        read_claude_credentials_file,
    },
    codex::usage::parse_codex,
};
use chrono::TimeDelta;

const SCHEDULE_INTERVAL: Duration = Duration::from_secs(15 * 60);

fn schedule_wait(last: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Duration {
    schedule_wait_with_interval(last, now, SCHEDULE_INTERVAL)
}

fn refresh_due(last: Option<DateTime<Utc>>, reason: RefreshReason, now: DateTime<Utc>) -> bool {
    refresh_due_with_interval(last, reason, now, SCHEDULE_INTERVAL)
}

#[test]
fn managed_clients_pause_and_resume_polling_at_zero() {
    use std::sync::atomic::Ordering;
    let core = crate::test_support::test_core();
    // Keep an existing discovery pass in flight so this test starts no probes.
    core.runtime_discovery.write().unwrap().checking = true;
    core.usage.discovery_started.store(true, Ordering::Release);
    core.usage.manage_client_lifetime(false);
    assert!(!core.usage.polling_enabled.load(Ordering::Acquire));
    core.usage.client_connected(core.clone());
    core.usage.client_connected(core.clone());
    assert!(core.usage.polling_enabled.load(Ordering::Acquire));
    core.usage.client_disconnected();
    assert!(core.usage.polling_enabled.load(Ordering::Acquire));
    core.usage.client_disconnected();
    assert!(!core.usage.polling_enabled.load(Ordering::Acquire));
    core.usage.client_connected(core.clone());
    assert!(core.usage.polling_enabled.load(Ordering::Acquire));
    core.usage.client_disconnected();
    assert!(!core.usage.polling_enabled.load(Ordering::Acquire));
}

#[test]
fn http_client_accepts_captured_socks_proxy() {
    let mut env = LoginShellEnv::default();
    env.vars
        .insert("ALL_PROXY".into(), "socks5h://127.0.0.1:1080".into());
    http_client(&env).expect("a captured SOCKS proxy should build without a network request");
}

struct SingleHttpListener {
    addr: std::net::SocketAddr,
    rx: std::sync::mpsc::Receiver<String>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl SingleHttpListener {
    fn start(status_line: &'static str) -> Self {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            if stop_flag.load(Ordering::Acquire) {
                return;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request_line = String::from_utf8_lossy(&buf[..n])
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned();
            let _ = tx.send(request_line);
            let response =
                format!("HTTP/1.1 {status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        });
        Self {
            addr,
            rx,
            stop,
            handle: Some(handle),
        }
    }

    fn recv_request_line(&self) -> String {
        self.rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected request at test HTTP listener within 2s")
    }
}

impl Drop for SingleHttpListener {
    fn drop(&mut self) {
        use std::net::TcpStream;
        use std::sync::atomic::Ordering;

        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            if !handle.is_finished() {
                let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
            }
            let _ = handle.join();
        }
    }
}

#[test]
fn http_client_prefers_login_shell_proxy_over_process_env_and_trims_empty_values() {
    use std::io::ErrorKind;
    use std::net::TcpListener;

    let unused_origin = TcpListener::bind("127.0.0.1:0").unwrap();
    unused_origin.set_nonblocking(true).unwrap();
    let origin_addr = unused_origin.local_addr().unwrap();

    let unused_proc_proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    unused_proc_proxy.set_nonblocking(true).unwrap();
    let proc_proxy_url = format!("http://{}", unused_proc_proxy.local_addr().unwrap());

    let shell_proxy = SingleHttpListener::start("204 No Content");
    let mut env = LoginShellEnv::default();
    // Uppercase blank entry must be ignored in favor of lowercase login-shell value.
    env.vars.insert("HTTP_PROXY".into(), "   ".into());
    env.vars.insert(
        "http_proxy".into(),
        format!("  http://{}  ", shell_proxy.addr),
    );

    let client = http_client_builder_with(
        &env,
        Duration::from_secs(2),
        &|key| (key == "HTTP_PROXY").then(|| proc_proxy_url.clone()),
        false,
    )
    .unwrap()
    .build()
    .unwrap();
    let resp = client
        .get(format!("http://{origin_addr}/ping"))
        .send()
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::NO_CONTENT);
    assert_eq!(
        shell_proxy.recv_request_line(),
        format!("GET http://{origin_addr}/ping HTTP/1.1")
    );
    assert_eq!(
        unused_proc_proxy.accept().unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    assert_eq!(
        unused_origin.accept().unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
}

#[test]
fn http_client_falls_back_to_process_proxy_env_when_login_shell_vars_are_empty() {
    use std::io::ErrorKind;
    use std::net::TcpListener;

    let empty_env = LoginShellEnv::default();

    // HTTP traffic falls back to process HTTP_PROXY (trimming whitespace and ignoring empty vars),
    // including for no-redirect clients used by telemetry.
    let unused_origin = TcpListener::bind("127.0.0.1:0").unwrap();
    unused_origin.set_nonblocking(true).unwrap();
    let origin_addr = unused_origin.local_addr().unwrap();
    let http_proxy = SingleHttpListener::start("204 No Content");
    let http_proxy_addr = http_proxy.addr;

    let client = http_client_builder_with(
        &empty_env,
        Duration::from_secs(2),
        &|key| match key {
            "HTTP_PROXY" => Some("   ".into()),
            "http_proxy" => Some(format!("  http://{http_proxy_addr}  ")),
            _ => None,
        },
        false,
    )
    .unwrap()
    .redirect(reqwest::redirect::Policy::none())
    .build()
    .unwrap();
    let resp = client
        .post(format!("http://{origin_addr}/api/heartbeat"))
        .send()
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::NO_CONTENT);
    assert_eq!(
        http_proxy.recv_request_line(),
        format!("POST http://{origin_addr}/api/heartbeat HTTP/1.1")
    );
    assert_eq!(
        unused_origin.accept().unwrap_err().kind(),
        ErrorKind::WouldBlock
    );

    // HTTPS traffic falls back to process HTTPS_PROXY via CONNECT tunnel.
    let https_proxy = SingleHttpListener::start("502 Bad Gateway");
    let https_proxy_addr = https_proxy.addr;
    let https_client = http_client_builder_with(
        &empty_env,
        Duration::from_secs(2),
        &|key| (key == "HTTPS_PROXY").then(|| format!("http://{https_proxy_addr}")),
        false,
    )
    .unwrap()
    .redirect(reqwest::redirect::Policy::none())
    .build()
    .unwrap();
    assert!(https_client
        .post("https://runnersh.example.invalid/api/heartbeat")
        .send()
        .is_err());
    let connect_line = https_proxy.recv_request_line();
    assert!(
        connect_line.starts_with("CONNECT runnersh.example.invalid:443 "),
        "expected CONNECT via process HTTPS_PROXY, got: {connect_line}"
    );
}

#[test]
fn http_client_applies_all_proxy_and_no_proxy_bypass() {
    use std::io::ErrorKind;
    use std::net::TcpListener;

    let empty_env = LoginShellEnv::default();

    // Case 1: ALL_PROXY handles HTTP when HTTP_PROXY is absent/blank.
    let unused_origin = TcpListener::bind("127.0.0.1:0").unwrap();
    unused_origin.set_nonblocking(true).unwrap();
    let origin_addr = unused_origin.local_addr().unwrap();
    let all_proxy = SingleHttpListener::start("204 No Content");
    let all_proxy_addr = all_proxy.addr;
    let client = http_client_builder_with(
        &empty_env,
        Duration::from_secs(2),
        &|key| match key {
            "HTTP_PROXY" => Some(" ".into()),
            "ALL_PROXY" => Some(format!("http://{all_proxy_addr}")),
            _ => None,
        },
        false,
    )
    .unwrap()
    .build()
    .unwrap();
    let resp = client
        .get(format!("http://{origin_addr}/via-all"))
        .send()
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::NO_CONTENT);
    assert_eq!(
        all_proxy.recv_request_line(),
        format!("GET http://{origin_addr}/via-all HTTP/1.1")
    );
    assert_eq!(
        unused_origin.accept().unwrap_err().kind(),
        ErrorKind::WouldBlock
    );

    // Case 2: ALL_PROXY tunnels HTTPS via CONNECT.
    let connect_proxy = SingleHttpListener::start("502 Bad Gateway");
    let connect_proxy_addr = connect_proxy.addr;
    let https_client = http_client_builder_with(
        &empty_env,
        Duration::from_secs(2),
        &|key| (key == "all_proxy").then(|| format!("http://{connect_proxy_addr}")),
        false,
    )
    .unwrap()
    .build()
    .unwrap();
    assert!(https_client
        .get("https://api.example.invalid/v1/usage")
        .send()
        .is_err());
    let connect_line = connect_proxy.recv_request_line();
    assert!(
        connect_line.starts_with("CONNECT api.example.invalid:443 "),
        "expected CONNECT via all_proxy, got: {connect_line}"
    );

    // Case 3: NO_PROXY bypasses ALL_PROXY and reaches the origin directly.
    let unused_proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    unused_proxy.set_nonblocking(true).unwrap();
    let unused_proxy_url = format!("http://{}", unused_proxy.local_addr().unwrap());
    let direct_origin = SingleHttpListener::start("204 No Content");
    let bypass_client = http_client_builder_with(
        &empty_env,
        Duration::from_secs(2),
        &|key| match key {
            "ALL_PROXY" => Some(unused_proxy_url.clone()),
            "NO_PROXY" => Some(" 127.0.0.1,localhost ".into()),
            _ => None,
        },
        false,
    )
    .unwrap()
    .build()
    .unwrap();
    let resp = bypass_client
        .get(format!("http://{}/direct", direct_origin.addr))
        .send()
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::NO_CONTENT);
    assert_eq!(direct_origin.recv_request_line(), "GET /direct HTTP/1.1");
    assert_eq!(
        unused_proxy.accept().unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
}

#[test]
fn http_client_preserves_default_system_proxy_when_no_overrides_exist() {
    use std::process::Command;

    const CHILD_FLAG: &str = "RUNNER_USAGE_SYSTEM_PROXY_TEST_CHILD";
    const DIRECT_ORIGIN_VAR: &str = "RUNNER_USAGE_SYSTEM_PROXY_DIRECT_ORIGIN";
    const PROXIED_TARGET_URL: &str = "http://system-proxy-check.example.invalid/via-default-proxy";

    if std::env::var_os(CHILD_FLAG).is_some() {
        let direct_origin = std::env::var(DIRECT_ORIGIN_VAR).unwrap();
        let empty_env = LoginShellEnv::default();

        // With empty LoginShellEnv and no explicit overrides from process_var,
        // allow_system_proxy=true leaves reqwest's default proxy resolution intact
        // (which reads the child process's HTTP_PROXY as part of its system proxy lookup).
        let system_client =
            http_client_builder_with(&empty_env, Duration::from_secs(2), &|_| None, true)
                .unwrap()
                .build()
                .unwrap();
        let proxied = system_client.get(PROXIED_TARGET_URL).send().unwrap();
        assert_eq!(proxied.status(), reqwest::StatusCode::NO_CONTENT);

        // Contrast: allow_system_proxy=false explicitly calls .no_proxy() and goes direct.
        let direct_client =
            http_client_builder_with(&empty_env, Duration::from_secs(2), &|_| None, false)
                .unwrap()
                .build()
                .unwrap();
        let direct = direct_client
            .get(format!("http://{direct_origin}/direct"))
            .send()
            .unwrap();
        assert_eq!(direct.status(), reqwest::StatusCode::NO_CONTENT);
        return;
    }

    let proxy = SingleHttpListener::start("204 No Content");
    let direct_origin = SingleHttpListener::start("204 No Content");

    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "usage::tests::http_client_preserves_default_system_proxy_when_no_overrides_exist",
            "--nocapture",
        ])
        .env(CHILD_FLAG, "1")
        .env(DIRECT_ORIGIN_VAR, direct_origin.addr.to_string());
    for var in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
        // reqwest ignores HTTP_PROXY when REQUEST_METHOD is set (CGI guard).
        "REQUEST_METHOD",
    ] {
        command.env_remove(var);
    }
    // Setting an explicit empty NO_PROXY overrides Windows Internet Settings
    // ProxyOverride (which reqwest consults when NO_PROXY is unset).
    command
        .env("NO_PROXY", "")
        .env("HTTP_PROXY", format!("http://{}", proxy.addr));

    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "child process failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        proxy.recv_request_line(),
        format!("GET {PROXIED_TARGET_URL} HTTP/1.1")
    );
    assert_eq!(direct_origin.recv_request_line(), "GET /direct HTTP/1.1");
}

#[test]
fn parses_recorded_answers_by_duration_and_scope() {
    let codex = serde_json::json!({"rateLimits":{"primary":{"usedPercent":27,"windowDurationMins":10080,"resetsAt":1770000000},"secondary":{"usedPercent":4,"windowDurationMins":300,"resetsAt":1770000000},"credits":{"balance":"1250.75","hasCredits":true,"unlimited":false}}});
    let parsed = parse_codex(&codex).unwrap();
    assert_eq!(parsed.credits.unwrap().balance.as_deref(), Some("1250.75"));
    let windows = parsed.windows;
    assert_eq!(windows[0].name, "5 hours");
    assert_eq!(windows[1].name, "Week");
    let claude = serde_json::json!({"five_hour":{"utilization":4,"resets_at":"2026-09-23T12:00:00Z"},"seven_day":{"utilization":27},"limits":[{"kind":"weekly_scoped","percent":55,"scope":null},{"kind":"weekly_scoped","percent":80,"scope":{"model":{"display_name":"Fable"}}}]});
    let windows = parse_claude(&claude).unwrap();
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[2].name, "Fable · week");
    assert_eq!(windows[2].used_percent, 80.);
}

#[test]
fn missing_fields_and_unknown_duration() {
    let answer = serde_json::json!({"rateLimits":{"primary":{"usedPercent":14,"windowDurationMins":60},"secondary":{"windowDurationMins":300}}});
    assert_eq!(parse_codex(&answer).unwrap().windows[0].name, "60 min");
    assert_eq!(
        parse_codex(&serde_json::json!({"rateLimits":{"primary":{}}})),
        Err(UnavailableReason::InvalidResponse)
    );
    assert_eq!(
        parse_claude(&serde_json::json!({"five_hour":{}})),
        Err(UnavailableReason::InvalidResponse)
    );
}

#[test]
fn codex_credit_snapshots_include_credits_only_and_unknown_balances() {
    for (balance, has_credits, unlimited) in [
        (Some("1250"), true, false),
        (Some("1250.750012345678901234"), true, false),
        (Some("0"), false, false),
        (None, false, false),
        (Some("1250"), false, true),
        (None, true, false),
    ] {
        let credits = UsageCredits {
            balance: balance.map(str::to_owned),
            has_credits,
            unlimited,
        };
        let parsed = parse_codex(&serde_json::json!({"rateLimits": {"credits": credits}})).unwrap();
        assert!(parsed.windows.is_empty());
        assert_eq!(parsed.credits, Some(credits));
    }
    let missing_balance = parse_codex(
        &serde_json::json!({"rateLimits": {"credits": {"hasCredits": true, "unlimited": false}}}),
    )
    .unwrap();
    assert_eq!(missing_balance.credits.unwrap().balance, None);
    for credits in [Value::Null, serde_json::json!({"balance": "invalid"})] {
        assert_eq!(
            parse_codex(&serde_json::json!({"rateLimits": {"credits": credits}})),
            Err(UnavailableReason::InvalidResponse)
        );
    }
    for credits in [None, Some(Value::Null)] {
        let mut limits =
            serde_json::json!({"primary": {"usedPercent": 27, "windowDurationMins": 10080}});
        if let Some(credits) = credits {
            limits["credits"] = credits;
        }
        let parsed = parse_codex(&serde_json::json!({"rateLimits": limits})).unwrap();
        assert_eq!(parsed.windows.len(), 1);
        assert_eq!(parsed.credits, None);
    }
}

#[test]
fn rejected_token_and_read_only_credentials() {
    assert_eq!(keychain_account(Some("jason.wang-1")), "jason.wang-1");
    assert_eq!(keychain_account(Some("bad account")), "claude-code-user");
    assert_eq!(keychain_account(None), "claude-code-user");
    assert_eq!(
        keychain_error_reason(Some(44), b""),
        UnavailableReason::SignIn
    );
    assert_eq!(
        keychain_error_reason(Some(128), b""),
        UnavailableReason::KeychainDenied
    );
    assert_eq!(
        keychain_error_reason(Some(51), b""),
        UnavailableReason::KeychainDenied
    );
    assert_eq!(
        keychain_error_reason(Some(1), b"User canceled the request"),
        UnavailableReason::KeychainDenied
    );
    assert_eq!(
        keychain_error_reason(Some(1), b"unexpected error"),
        UnavailableReason::KeychainUnavailable
    );
    assert_eq!(
        claude_response(401, &Value::Null),
        Err(UnavailableReason::SignIn)
    );
    assert_eq!(
        claude_response(503, &Value::Null),
        Err(UnavailableReason::ClaudeUnreachable)
    );
    assert_eq!(
        parse_credentials(br#"{"claudeAiOauth":{"accessToken":"secret"}}"#).unwrap(),
        "secret"
    );
    assert_eq!(
        parse_credentials(br#"{"claudeAiOauth":{}}"#),
        Err(UnavailableReason::SignIn)
    );
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(".credentials.json");
    std::fs::write(&path, br#"{"claudeAiOauth":{"accessToken":"secret"}}"#).unwrap();
    let before = read_claude_credentials_file(&path).unwrap();
    parse_credentials(&before).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn keychain_command_reads_only_and_times_out() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let command = temp.path().join("fake-security");
    std::fs::write(
            &command,
            b"#!/bin/sh\n[ \"$#\" -eq 6 ] && [ \"$1\" = find-generic-password ] && [ \"$2\" = -s ] && [ \"$3\" = 'Claude Code-credentials' ] && [ \"$4\" = -a ] && [ \"$5\" = jason ] && [ \"$6\" = -w ] || exit 2\nprintf '{\"claudeAiOauth\":{\"accessToken\":\"fixture-token\"}}\\n'\n",
        )
        .unwrap();
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o700)).unwrap();
    let credentials =
        read_claude_credentials_with(&command, "jason", Duration::from_secs(10)).unwrap();
    assert_eq!(parse_credentials(&credentials).unwrap(), "fixture-token");

    std::fs::write(&command, b"#!/bin/sh\nexit 44\n").unwrap();
    assert_eq!(
        read_claude_credentials_with(&command, "jason", Duration::from_secs(10)),
        Err(UnavailableReason::SignIn)
    );
    std::fs::write(&command, b"#!/bin/sh\nprintf 'User canceled' >&2\nexit 1\n").unwrap();
    assert_eq!(
        read_claude_credentials_with(&command, "jason", Duration::from_secs(10)),
        Err(UnavailableReason::KeychainDenied)
    );
    std::fs::write(&command, b"#!/bin/sh\nexit 51\n").unwrap();
    assert_eq!(
        read_claude_credentials_with(&command, "jason", Duration::from_secs(10)),
        Err(UnavailableReason::KeychainDenied)
    );
    std::fs::write(
            &command,
            b"#!/bin/sh\ndd if=/dev/zero bs=70000 count=1 2>/dev/null\ndd if=/dev/zero bs=70000 count=1 1>&2 2>/dev/null\n",
        )
        .unwrap();
    assert_eq!(
        read_claude_credentials_with(&command, "jason", Duration::from_secs(10))
            .unwrap()
            .len(),
        70000
    );
    std::fs::write(&command, b"#!/bin/sh\nexec sleep 1\n").unwrap();
    assert_eq!(
        read_claude_credentials_with(&command, "jason", Duration::from_millis(10)),
        Err(UnavailableReason::KeychainUnavailable)
    );
}

#[cfg(unix)]
#[test]
fn codex_rpc_handshake_and_timeout() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("fake-codex");
    let marker = temp.path().join("terminated");
    let script = format!("#!/bin/sh\ntrap 'printf term > {} ; exit 0' TERM\nread line\nprintf '%s\\n' '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{}}}}'\nread line\nread line\nprintf '%s\\n' '{{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{{\"rateLimits\":{{\"primary\":{{\"usedPercent\":23,\"windowDurationMins\":300}}}}}}}}'\nwhile :; do sleep 1; done\n", marker.display());
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let windows = fetch_codex_with_timeout(
        path.to_str().unwrap(),
        &LoginShellEnv::default(),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(windows.windows[0].used_percent, 23.);
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "term");
    std::fs::write(&path, b"#!/bin/sh\nread line\nexec sleep 1\n").unwrap();
    assert_eq!(
        fetch_codex_with_timeout(
            path.to_str().unwrap(),
            &LoginShellEnv::default(),
            Duration::from_millis(10)
        ),
        Err(UnavailableReason::CodexNoAnswer)
    );
}

#[test]
fn refresh_clock_and_failed_fetch_keep_good_numbers() {
    let now = Utc::now();
    let started = Instant::now();
    assert_eq!(
        refresh_visible_remaining(started, started),
        Duration::from_millis(400)
    );
    assert_eq!(
        refresh_visible_remaining(started, started + Duration::from_millis(250)),
        Duration::from_millis(150)
    );
    assert_eq!(
        refresh_visible_remaining(started, started + Duration::from_millis(400)),
        Duration::ZERO
    );
    assert!(refresh_due(None, RefreshReason::Launch, now));
    assert!(!refresh_due(
        Some(now),
        RefreshReason::Schedule,
        now + TimeDelta::minutes(14)
    ));
    assert!(refresh_due(
        Some(now),
        RefreshReason::Schedule,
        now + TimeDelta::minutes(16)
    ));
    assert!(!refresh_due(
        Some(now),
        RefreshReason::Open,
        now + TimeDelta::minutes(4)
    ));
    assert!(refresh_due(
        Some(now),
        RefreshReason::Open,
        now + TimeDelta::minutes(6)
    ));
    assert!(refresh_due(Some(now), RefreshReason::Button, now));
    assert_eq!(
        schedule_wait(
            Some(now + TimeDelta::minutes(10)),
            now + TimeDelta::minutes(15)
        ),
        Duration::from_secs(10 * 60)
    );
    assert_eq!(
        schedule_wait(
            Some(now + TimeDelta::minutes(10)),
            now + TimeDelta::minutes(25)
        ),
        Duration::ZERO
    );
    let mut good = None;
    let mut error = None;
    apply_result(
        &mut good,
        &mut error,
        Ok(vec![UsageWindow {
            name: "Week".into(),
            used_percent: 30.,
            resets_at: None,
        }]
        .into()),
        now,
    );
    apply_result(
        &mut good,
        &mut error,
        Err(UnavailableReason::ClaudeUnreachable),
        now + TimeDelta::minutes(1),
    );
    assert_eq!(good.unwrap().updated_at, now);
    assert_eq!(error, Some(UnavailableReason::ClaudeUnreachable));
}
