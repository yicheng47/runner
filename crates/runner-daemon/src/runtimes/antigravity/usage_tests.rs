use super::*;
use chrono::DateTime;
#[cfg(unix)]
use std::thread;
#[cfg(unix)]
use std::time::Instant;

#[test]
fn parses_dual_pools_ordered_five_hours_before_week() {
    let payload = serde_json::json!({
        "command": {
            "name": "usage",
            "data": {
                "groups": [
                    {
                        "name": "Gemini Models",
                        "buckets": [
                            {"window": "weekly", "remaining_fraction": 0.52, "reset_time": "2026-11-18T00:00:00Z"},
                            {"window": "5h", "remaining_fraction": 0.82, "reset_time": "2026-11-13T18:00:00Z"}
                        ]
                    },
                    {
                        "name": "Claude and GPT models",
                        "buckets": [
                            {"window": "weekly", "remaining_fraction": 0.18, "reset_time": 1770000000},
                            {"window": "5h", "remaining_fraction": 0.65, "reset_time": "2026-11-13T16:00:00Z"}
                        ]
                    }
                ]
            }
        },
        "status": "SUCCESS"
    });
    let windows = parse_antigravity(&payload).unwrap();
    assert_eq!(windows.len(), 4);
    assert_eq!(windows[0].name, "Gemini Models · 5 hours used");
    assert!((windows[0].used_percent - 18.0).abs() < 1e-6);
    assert_eq!(
        windows[0].resets_at,
        DateTime::parse_from_rfc3339("2026-11-13T18:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc)
            .into()
    );
    assert_eq!(windows[1].name, "Gemini Models · Week used");
    assert!((windows[1].used_percent - 48.0).abs() < 1e-6);
    assert_eq!(windows[2].name, "Claude and GPT models · 5 hours used");
    assert!((windows[2].used_percent - 35.0).abs() < 1e-6);
    assert_eq!(windows[3].name, "Claude and GPT models · Week used");
    assert!((windows[3].used_percent - 82.0).abs() < 1e-6);
    assert_eq!(
        windows[3].resets_at,
        DateTime::from_timestamp(1770000000, 0)
    );
}

#[test]
fn rejects_invalid_or_signed_out_usage_json() {
    assert_eq!(
        parse_antigravity(&serde_json::json!({"command": {"name": "other"}, "status": "SUCCESS"})),
        Err(UnavailableReason::InvalidResponse)
    );
    assert_eq!(
        parse_antigravity(
            &serde_json::json!({"command": {"name": "usage"}, "status": "FAILED", "error": "Not authenticated; run agy login"})
        ),
        Err(UnavailableReason::SignIn)
    );
    assert_eq!(
        parse_antigravity(
            &serde_json::json!({"command": {"name": "usage", "data": {"groups": []}}, "status": "SUCCESS"})
        ),
        Err(UnavailableReason::InvalidResponse)
    );
    assert_eq!(
        parse_antigravity(&serde_json::json!({
            "command": {"name": "usage", "data": {"groups": [{"name": "Gemini Models", "buckets": [{"window": "weekly", "remaining_fraction": 1.5}]}]}},
            "status": "SUCCESS"
        })),
        Err(UnavailableReason::InvalidResponse)
    );
    assert_eq!(
        parse_antigravity_output(b"not json at all"),
        Err(UnavailableReason::InvalidResponse)
    );
    // CLI output strictly uses snake_case fields (`remaining_fraction` / `reset_time`),
    // never camelCase aliases (`remainingFraction` / `resetTime`).
    assert_eq!(
        parse_antigravity(&serde_json::json!({
            "command": {"name": "usage", "data": {"groups": [{"name": "Gemini Models", "buckets": [{"window": "5h", "remainingFraction": 0.5, "resetTime": "2026-11-18T00:00:00Z"}]}]}},
            "status": "SUCCESS"
        })),
        Err(UnavailableReason::InvalidResponse)
    );
}

#[test]
fn extracts_json_after_leading_log_line() {
    let raw = b"Update available\n{\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[{\"name\":\"Gemini Models\",\"buckets\":[{\"window\":\"weekly\",\"remaining_fraction\":0.25}]}]}},\"status\":\"SUCCESS\"}\n";
    let windows = parse_antigravity_output(raw).unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].name, "Gemini Models · Week used");
    assert!((windows[0].used_percent - 75.0).abs() < 1e-6);
}

#[test]
fn split_windows_drive_home_handles_drive_verbatim_and_unc_paths() {
    use std::path::Path;

    assert_eq!(
        cli_probe::split_windows_drive_home(Path::new(r"C:\Users\tester\AppData\Local\Temp\home")),
        (
            Some("C:".into()),
            r"\Users\tester\AppData\Local\Temp\home".into()
        )
    );
    assert_eq!(
        cli_probe::split_windows_drive_home(Path::new(r"d:/a/_temp/probe/home")),
        (Some("D:".into()), r"\a\_temp\probe\home".into())
    );
    assert_eq!(
        cli_probe::split_windows_drive_home(Path::new(r"\\?\C:\Temp\probe\home")),
        (Some("C:".into()), r"\Temp\probe\home".into())
    );
    assert_eq!(
        cli_probe::split_windows_drive_home(Path::new(r"\\server\share\probe\home")),
        (None, r"\\server\share\probe\home".into())
    );
}

#[test]
fn has_stored_credential_checks_token_files_and_antigravity_gemini_dir() {
    let dir = tempfile::tempdir().unwrap();
    let home_dir = dir.path().join("home");
    let custom_dir = dir.path().join("custom-gemini");
    std::fs::create_dir_all(home_dir.join(".gemini").join("antigravity-cli")).unwrap();
    std::fs::create_dir_all(&custom_dir).unwrap();

    let mut env = LoginShellEnv::default();
    env.vars.insert(
        "USERPROFILE".into(),
        home_dir.to_string_lossy().into_owned(),
    );
    env.vars
        .insert("HOME".into(), home_dir.to_string_lossy().into_owned());
    assert!(!has_stored_credential(&env));

    // Malformed or empty token files must not claim SignedIn.
    let home_token = home_dir
        .join(".gemini")
        .join("antigravity-cli")
        .join("antigravity-oauth-token");
    std::fs::write(&home_token, "{broken").unwrap();
    assert!(!has_stored_credential(&env));
    std::fs::write(
        &home_token,
        r#"{"token":{"access_token":"","refresh_token":""}}"#,
    )
    .unwrap();
    assert!(!has_stored_credential(&env));

    // Valid token file under HOME/.gemini/antigravity-cli is recognized.
    std::fs::write(
        &home_token,
        r#"{"token":{"access_token":"tok-home","refresh_token":"ref-home"}}"#,
    )
    .unwrap();
    assert!(has_stored_credential(&env));

    // Explicit ANTIGRAVITY_GEMINI_DIR overrides HOME and must not leak HOME tokens.
    env.vars.insert(
        "ANTIGRAVITY_GEMINI_DIR".into(),
        custom_dir.to_string_lossy().into_owned(),
    );
    assert!(!has_stored_credential(&env));

    let custom_cli_dir = custom_dir.join("antigravity-cli");
    std::fs::create_dir_all(&custom_cli_dir).unwrap();
    std::fs::write(
        custom_cli_dir.join("antigravity-oauth-token"),
        r#"{"token":{"access_token":"tok-custom","refresh_token":"ref-custom"}}"#,
    )
    .unwrap();
    assert!(has_stored_credential(&env));
}

#[test]
fn official_windows_version_parser_requires_unambiguous_single_line_semver() {
    for (raw, expected) in [
        ("1.6.4\r\n", Some("1.6.4")),
        ("1.5.28\n", Some("1.5.28")),
        ("v1.6.7\n", Some("1.6.7")),
        ("V1.6.7", Some("1.6.7")),
        ("agy 1.6.4\n", Some("1.6.4")),
        ("agy.EXE 1.6.7\r\n", Some("1.6.7")),
        ("antigravity 1.6.4", Some("1.6.4")),
        ("antigravity-cli version 1.6.4\n", Some("1.6.4")),
        ("\r\n  1.6.4  \r\n", Some("1.6.4")),
        ("Update available: 1.6.7\n1.5.27\n", None),
        ("Update available: 1.6.7\nunknown\n", None),
        ("Update available: 1.6.7\n", None),
        ("1.6.7 1.5.27\n", None),
        ("1.6.4\n1.6.7\n", None),
        ("foo 1.6.7\n", None),
        ("agy 1.6.7 extra\n", None),
        ("unknown\n", None),
        ("", None),
        ("   \r\n", None),
    ] {
        assert_eq!(
            cli_probe::parse_official_windows_version(raw.as_bytes()).as_deref(),
            expected,
            "raw={raw:?}"
        );
    }
    // Unix/WSL version parser stays unchanged.
    assert_eq!(
        crate::runtime_status::versions::parse_version(b"Update available: 1.6.7\n1.5.27\n")
            .as_deref(),
        Some("1.6.7")
    );
}

#[test]
fn official_subcommands_policy_gates_versions_preflight_and_errors() {
    use std::cell::RefCell;
    use std::process::Command;

    const USAGE_OK: &[u8] = br#"{"command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0.52,"reset_time":"2026-11-18T00:00:00Z"},{"window":"5h","remaining_fraction":0.82,"reset_time":"2026-11-13T18:00:00Z"}]},{"name":"Claude and GPT models","buckets":[{"window":"weekly","remaining_fraction":0.18},{"window":"5h","remaining_fraction":0.65}]}]}},"status":"SUCCESS"}"#;

    let cmd_args = |cmd: &Command| -> (bool, Vec<String>) {
        let auth_check = cmd.get_envs().any(|(k, v)| {
            k == "AGY_CLI_CDE_AUTH_ACTION" && v.and_then(|s| s.to_str()) == Some("check")
        });
        let args = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        (auth_check, args)
    };
    let build = |auth_check: bool| {
        let mut cmd = Command::new("agy");
        if auth_check {
            cmd.env("AGY_CLI_CDE_AUTH_ACTION", "check");
        }
        cmd
    };

    // 1. Supported versions (`1.5.28`, `1.6.4`, `1.6.7`) invoke `--version`, `login --status`,
    //    then `usage --json` — never `-p /usage` or bare CDE check.
    for version in ["1.5.28", "1.6.4", "1.6.7"] {
        let calls = RefCell::new(Vec::new());
        let reading = cli_probe::fetch_with_runner(
            build,
            Duration::from_secs(4),
            Duration::from_secs(15),
            cli_probe::ProbeMode::OfficialSubcommands,
            || true,
            |cmd, _| {
                let recorded = cmd_args(&cmd);
                calls.borrow_mut().push(recorded.clone());
                match recorded {
                    (false, ref args) if args == &["--version"] => Ok(cli_probe::ProbeOutput {
                        exit_code: Some(0),
                        success: true,
                        stdout: format!("{version}\n").into_bytes(),
                        stderr: Vec::new(),
                    }),
                    (false, ref args) if args == &["login", "--status"] => {
                        Ok(cli_probe::ProbeOutput {
                            exit_code: Some(0),
                            success: true,
                            stdout: b"Signed in as user@example.com (Google OAuth).\n".to_vec(),
                            stderr: Vec::new(),
                        })
                    }
                    (false, ref args) if args == &["usage", "--json"] => {
                        Ok(cli_probe::ProbeOutput {
                            exit_code: Some(0),
                            success: true,
                            stdout: USAGE_OK.to_vec(),
                            stderr: Vec::new(),
                        })
                    }
                    other => panic!("unexpected command for {version}: {other:?}"),
                }
            },
        )
        .unwrap();
        assert_eq!(reading.windows.len(), 4);
        assert_eq!(reading.windows[0].name, "Gemini Models · 5 hours used");
        assert_eq!(
            calls.borrow().as_slice(),
            &[
                (false, vec!["--version".into()]),
                (false, vec!["login".into(), "--status".into()]),
                (false, vec!["usage".into(), "--json".into()]),
            ]
        );
    }

    // 2. Older versions (`< 1.5.28`), banners/multi-line/ambiguous versions,
    //    and unknown/failing versions fail closed after `--version`.
    for (stdout, success) in [
        ("1.5.8\n", true),
        ("1.5.22\n", true),
        ("1.5.27\n", true),
        ("1.5.28-rc.1\n", true),
        ("Update available: 1.6.7\n1.5.27\n", true),
        ("Update available: 1.6.7\nunknown\n", true),
        ("Update available: 1.6.7\n", true),
        ("1.6.7 1.5.27\n", true),
        ("unknown\n", true),
        ("", true),
        ("1.6.4\n", false),
    ] {
        let calls = RefCell::new(Vec::new());
        let res = cli_probe::fetch_with_runner(
            build,
            Duration::from_secs(4),
            Duration::from_secs(15),
            cli_probe::ProbeMode::OfficialSubcommands,
            || true,
            |cmd, _| {
                let recorded = cmd_args(&cmd);
                calls.borrow_mut().push(recorded.clone());
                assert_eq!(recorded, (false, vec!["--version".into()]));
                Ok(cli_probe::ProbeOutput {
                    exit_code: Some(if success { 0 } else { 1 }),
                    success,
                    stdout: stdout.as_bytes().to_vec(),
                    stderr: Vec::new(),
                })
            },
        );
        assert_eq!(
            res,
            Err(UnavailableReason::AntigravityNoAnswer),
            "stdout={stdout:?} success={success}"
        );
        assert_eq!(
            calls.borrow().as_slice(),
            &[(false, vec!["--version".into()])]
        );
    }

    // 3. Confirmed auth failures in `login --status` map to SignIn without running `usage --json`.
    for stderr in [
        "Error: not signed in; run 'agy login' to sign in\n",
        "Error: not signed in (saved credentials are expired or revoked); run 'agy login' to sign in\n",
        "Error: not signed in (unrecognized saved credential format); run 'agy login' to sign in\n",
        "Error: failed to load saved credentials: failed to unmarshal token: unexpected end of JSON input\n",
        "Error: keyringAuth: saved token invalid: corrupt blob\n",
    ] {
        let calls = RefCell::new(Vec::new());
        let res = cli_probe::fetch_with_runner(
            build,
            Duration::from_secs(4),
            Duration::from_secs(15),
            cli_probe::ProbeMode::OfficialSubcommands,
            || true,
            |cmd, _| {
                let recorded = cmd_args(&cmd);
                calls.borrow_mut().push(recorded.clone());
                match recorded.1.as_slice() {
                    [a] if a == "--version" => Ok(cli_probe::ProbeOutput {
                        exit_code: Some(0),
                        success: true,
                        stdout: b"1.6.4\n".to_vec(),
                        stderr: Vec::new(),
                    }),
                    [a, b] if a == "login" && b == "--status" => Ok(cli_probe::ProbeOutput {
                        exit_code: Some(1),
                        success: false,
                        stdout: Vec::new(),
                        stderr: stderr.as_bytes().to_vec(),
                    }),
                    other => panic!("must not invoke usage after failed preflight: {other:?}"),
                }
            },
        );
        assert_eq!(res, Err(UnavailableReason::SignIn), "stderr={stderr:?}");
        assert_eq!(
            calls.borrow().as_slice(),
            &[
                (false, vec!["--version".into()]),
                (false, vec!["login".into(), "--status".into()]),
            ]
        );
    }

    // 4. Transient/proxy/ambiguous `login --status` errors (even with exit 1
    //    or HTTP 407 "Proxy Authentication Required") fail closed as
    //    `AntigravityNoAnswer` to preserve LKG and never invoke `usage --json`.
    for (exit_code, stderr) in [
        (
            Some(1),
            "Error: could not verify saved credentials: Post \"https://oauth2.googleapis.com/token\": proxyconnect tcp: dial tcp 127.0.0.1:1: connection refused\n",
        ),
        (
            Some(1),
            "Error: could not verify saved credentials: Post \"https://oauth2.googleapis.com/token\": proxyconnect tcp: Proxy Authentication Required\n",
        ),
        (Some(1), "Error: 407 Proxy Authentication Required\n"),
        (Some(1), ""),
        (Some(1), "Error: unknown flag: --status\n"),
        (Some(1), "Error: failed to initialize token storage: access denied\n"),
        (Some(2), "Error: unexpected failure\n"),
    ] {
        let calls = RefCell::new(Vec::new());
        let res = cli_probe::fetch_with_runner(
            build,
            Duration::from_secs(4),
            Duration::from_secs(15),
            cli_probe::ProbeMode::OfficialSubcommands,
            || true,
            |cmd, _| {
                let recorded = cmd_args(&cmd);
                calls.borrow_mut().push(recorded.clone());
                match recorded.1.as_slice() {
                    [a] if a == "--version" => Ok(cli_probe::ProbeOutput {
                        exit_code: Some(0),
                        success: true,
                        stdout: b"1.6.4\n".to_vec(),
                        stderr: Vec::new(),
                    }),
                    [a, b] if a == "login" && b == "--status" => Ok(cli_probe::ProbeOutput {
                        exit_code,
                        success: false,
                        stdout: Vec::new(),
                        stderr: stderr.as_bytes().to_vec(),
                    }),
                    other => panic!("must not invoke usage after ambiguous preflight: {other:?}"),
                }
            },
        );
        assert_eq!(
            res,
            Err(UnavailableReason::AntigravityNoAnswer),
            "exit={exit_code:?} stderr={stderr:?}"
        );
        assert_eq!(
            calls.borrow().as_slice(),
            &[
                (false, vec!["--version".into()]),
                (false, vec!["login".into(), "--status".into()]),
            ]
        );
    }

    // 5. Defensive: contradictory exit 0 from `login --status` that reports
    //    sign-out or a transient verification/proxy error fails closed without
    //    invoking `usage --json`.
    for (stdout, stderr, expected) in [
        ("Not signed in.\n", "", UnavailableReason::SignIn),
        (
            "",
            "Error: could not verify saved credentials: dial tcp: timeout\n",
            UnavailableReason::AntigravityNoAnswer,
        ),
        (
            "Error: Proxy Authentication Required\n",
            "",
            UnavailableReason::AntigravityNoAnswer,
        ),
    ] {
        let res = cli_probe::fetch_with_runner(
            build,
            Duration::from_secs(4),
            Duration::from_secs(15),
            cli_probe::ProbeMode::OfficialSubcommands,
            || true,
            |cmd, _| match cmd_args(&cmd).1.as_slice() {
                [a] if a == "--version" => Ok(cli_probe::ProbeOutput {
                    exit_code: Some(0),
                    success: true,
                    stdout: b"1.6.4\n".to_vec(),
                    stderr: Vec::new(),
                }),
                [a, b] if a == "login" && b == "--status" => Ok(cli_probe::ProbeOutput {
                    exit_code: Some(0),
                    success: true,
                    stdout: stdout.as_bytes().to_vec(),
                    stderr: stderr.as_bytes().to_vec(),
                }),
                other => panic!("must not run usage on contradictory exit-0 preflight: {other:?}"),
            },
        );
        assert_eq!(res, Err(expected), "stdout={stdout:?} stderr={stderr:?}");
    }

    // 6. Loss of sign-in between preflight and `usage --json` maps to SignIn;
    //    transient network/proxy errors (including HTTP 407 Proxy Authentication
    //    Required) map to AntigravityNoAnswer; malformed JSON maps to InvalidResponse.
    for (usage_success, stdout, stderr, expected) in [
        (
            false,
            "",
            "Error: Please sign in to view account usage. Launch the CLI without arguments to sign in.\n",
            UnavailableReason::SignIn,
        ),
        (
            false,
            "",
            "Error: retrieving quota summary: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist\": dial tcp: timeout\n",
            UnavailableReason::AntigravityNoAnswer,
        ),
        (
            false,
            "",
            "Error: retrieving quota summary: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist\": proxyconnect tcp: Proxy Authentication Required\n",
            UnavailableReason::AntigravityNoAnswer,
        ),
        (
            true,
            r#"{"command":{"name":"usage"},"status":"FAILED","error":"Proxy Authentication Required"}"#,
            "",
            UnavailableReason::AntigravityNoAnswer,
        ),
        (true, "{broken json", "", UnavailableReason::InvalidResponse),
        (
            true,
            r#"{"command":{"name":"usage","data":{"groups":[]}},"status":"SUCCESS"}"#,
            "",
            UnavailableReason::InvalidResponse,
        ),
    ] {
        let res = cli_probe::fetch_with_runner(
            build,
            Duration::from_secs(4),
            Duration::from_secs(15),
            cli_probe::ProbeMode::OfficialSubcommands,
            || true,
            |cmd, _| match cmd_args(&cmd).1.as_slice() {
                [a] if a == "--version" => Ok(cli_probe::ProbeOutput {
                    exit_code: Some(0),
                    success: true,
                    stdout: b"1.6.4\n".to_vec(),
                    stderr: Vec::new(),
                }),
                [a, b] if a == "login" && b == "--status" => Ok(cli_probe::ProbeOutput {
                    exit_code: Some(0),
                    success: true,
                    stdout: b"Signed in.\n".to_vec(),
                    stderr: Vec::new(),
                }),
                [a, b] if a == "usage" && b == "--json" => Ok(cli_probe::ProbeOutput {
                    exit_code: Some(if usage_success { 0 } else { 1 }),
                    success: usage_success,
                    stdout: stdout.as_bytes().to_vec(),
                    stderr: stderr.as_bytes().to_vec(),
                }),
                other => panic!("unexpected command: {other:?}"),
            },
        );
        assert_eq!(res, Err(expected));
    }
}

#[cfg(unix)]
fn write_script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).unwrap();
    path
}

#[cfg(unix)]
#[test]
fn signed_out_gate_never_invokes_usage_probe() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("invocations.log");
    let script = write_script(
        dir.path(),
        "agy",
        &format!(
            r#"echo "auth=$AGY_CLI_CDE_AUTH_ACTION auto=$AGY_CLI_DISABLE_AUTO_UPDATE args=$*" >> "{log}"
if [ "$1" = "--version" ]; then
  echo "1.5.8"
  exit 0
fi
if [ "$AGY_CLI_CDE_AUTH_ACTION" = "check" ] && [ "$#" -eq 0 ]; then
  exit 1
fi
exit 99
"#,
            log = log.display()
        ),
    );
    let env = LoginShellEnv::default();
    let result = fetch_antigravity_with_timeouts(
        script.to_str().unwrap(),
        &env,
        Duration::from_secs(10),
        Duration::from_secs(10),
    );
    assert_eq!(result, Err(UnavailableReason::SignIn));
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        recorded.lines().collect::<Vec<_>>(),
        [
            "auth= auto=true args=--version",
            "auth=check auto=true args=",
        ]
    );
}

#[cfg(unix)]
#[test]
fn preflight_timeout_kills_process_and_never_invokes_usage_probe() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("invocations.log");
    let script = write_script(
        dir.path(),
        "agy",
        &format!(
            r#"if [ "$1" = "warmup" ]; then exit 0; fi
if [ "$1" = "--version" ]; then
  echo "1.5.8"
  exit 0
fi
echo "call args=$#" >> "{log}"
sleep 5
"#,
            log = log.display()
        ),
    );
    // Let macOS complete initial executable inspection before starting the tight timer.
    assert!(std::process::Command::new(&script)
        .arg("warmup")
        .status()
        .unwrap()
        .success());
    let env = LoginShellEnv::default();
    let result = fetch_antigravity_with_timeouts(
        script.to_str().unwrap(),
        &env,
        Duration::from_millis(300),
        Duration::from_secs(10),
    );
    assert_eq!(result, Err(UnavailableReason::AntigravityNoAnswer));
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert_eq!(recorded.lines().collect::<Vec<_>>(), ["call args=0"]);
}

#[cfg(unix)]
fn wait_until_process_exits(pid: i32, max_wait: Duration) -> bool {
    let deadline = Instant::now() + max_wait;
    loop {
        if !crate::session::process::process_exists(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn signed_in_gate_detaches_tty_and_parses_pools() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("invocations.log");
    let script = write_script(
        dir.path(),
        "agy",
        &format!(
            r#"if ( : < /dev/tty ) 2>/dev/null; then tty=yes; else tty=no; fi
if [ ! -e /dev/fd/0 ]; then stdin_char=missing; elif [ -c /dev/fd/0 ]; then stdin_char=yes; else stdin_char=no; fi
echo "auth=$AGY_CLI_CDE_AUTH_ACTION tty=$tty stdin_char=$stdin_char args=$*" >> "{log}"
if [ "$1" = "--version" ]; then
  echo "1.5.8"
  exit 0
fi
if [ "$AGY_CLI_CDE_AUTH_ACTION" = "check" ] && [ "$#" -eq 0 ]; then
  echo "Already authenticated as user@example.com."
  exit 0
fi
if [ "$1" = "-p" ] && [ "$2" = "/usage" ]; then
  printf '%s\n' '{{"command":{{"name":"usage","data":{{"groups":[{{"name":"Gemini Models","buckets":[{{"window":"weekly","remaining_fraction":0.52}},{{"window":"5h","remaining_fraction":0.82}}]}},{{"name":"Claude and GPT models","buckets":[{{"window":"weekly","remaining_fraction":0.18}},{{"window":"5h","remaining_fraction":0.65}}]}}]}}}},"status":"SUCCESS"}}'
  exit 0
fi
exit 2
"#,
            log = log.display()
        ),
    );
    let env = LoginShellEnv::default();
    let reading = fetch_antigravity_with_timeouts(
        script.to_str().unwrap(),
        &env,
        Duration::from_secs(10),
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(reading.windows.len(), 4);
    assert_eq!(reading.windows[0].name, "Gemini Models · 5 hours used");
    assert!((reading.windows[3].used_percent - 82.0).abs() < 1e-6);
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        recorded.lines().collect::<Vec<_>>(),
        [
            "auth= tty=no stdin_char=no args=--version",
            "auth=check tty=no stdin_char=no args=",
            "auth= tty=no stdin_char=no args=-p /usage --output-format json",
        ]
    );
}

#[cfg(unix)]
#[test]
fn usage_timeout_maps_to_no_answer() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("invocations.log");
    let script = write_script(
        dir.path(),
        "agy",
        &format!(
            r#"if [ "$1" = "warmup" ]; then exit 0; fi
if [ "$1" = "--version" ]; then
  echo "1.5.8"
  exit 0
fi
if [ "$AGY_CLI_CDE_AUTH_ACTION" = "check" ]; then
  echo "check" >> "{log}"
  exit 0
fi
echo "usage" >> "{log}"
sleep 5
"#,
            log = log.display()
        ),
    );
    // Let macOS complete initial executable inspection before the tight usage timer.
    assert!(std::process::Command::new(&script)
        .arg("warmup")
        .status()
        .unwrap()
        .success());
    let env = LoginShellEnv::default();
    let result = fetch_antigravity_with_timeouts(
        script.to_str().unwrap(),
        &env,
        Duration::from_secs(10),
        Duration::from_millis(200),
    );
    assert_eq!(result, Err(UnavailableReason::AntigravityNoAnswer));
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert_eq!(recorded.lines().collect::<Vec<_>>(), ["check", "usage"]);
}

#[cfg(unix)]
#[test]
fn usage_auth_error_after_check_maps_to_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "agy",
        r#"if [ "$1" = "--version" ]; then
  echo "1.5.8"
  exit 0
fi
if [ "$AGY_CLI_CDE_AUTH_ACTION" = "check" ]; then
  exit 0
fi
echo "Session expired, please run agy login" >&2
exit 1
"#,
    );
    let env = LoginShellEnv::default();
    let result = fetch_antigravity_with_timeouts(
        script.to_str().unwrap(),
        &env,
        Duration::from_secs(10),
        Duration::from_secs(10),
    );
    assert_eq!(result, Err(UnavailableReason::SignIn));
}

#[cfg(unix)]
#[test]
fn usage_timeout_bounds_pipe_holding_descendant_and_kills_it() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("descendant.pid");
    let script = write_script(
        dir.path(),
        "agy",
        &format!(
            r#"if [ "$1" = "warmup" ]; then exit 0; fi
if [ "$1" = "--version" ]; then
  echo "1.5.8"
  exit 0
fi
if [ "$AGY_CLI_CDE_AUTH_ACTION" = "check" ]; then
  exit 0
fi
sleep 600 &
echo "$!" > "{pid_file}"
exit 0
"#,
            pid_file = pid_file.display()
        ),
    );
    assert!(std::process::Command::new(&script)
        .arg("warmup")
        .status()
        .unwrap()
        .success());
    let env = LoginShellEnv::default();
    let started = Instant::now();
    let result = fetch_antigravity_with_timeouts(
        script.to_str().unwrap(),
        &env,
        Duration::from_secs(10),
        Duration::from_millis(200),
    );
    assert_eq!(result, Err(UnavailableReason::AntigravityNoAnswer));
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "pipe timeout exceeded bounded deadline: {:?}",
        started.elapsed()
    );
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        wait_until_process_exits(pid, Duration::from_secs(2)),
        "pipe-holding descendant {pid} was not killed"
    );
}

#[cfg(unix)]
#[test]
fn normal_exit_cleans_up_detached_descendant() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("descendant.pid");
    let script = write_script(
        dir.path(),
        "agy",
        &format!(
            r#"if [ "$1" = "warmup" ]; then exit 0; fi
if [ "$1" = "--version" ]; then
  echo "1.5.8"
  exit 0
fi
if [ "$AGY_CLI_CDE_AUTH_ACTION" = "check" ]; then
  exit 0
fi
sleep 600 </dev/null >/dev/null 2>&1 &
echo "$!" > "{pid_file}"
printf '%s\n' '{{"command":{{"name":"usage","data":{{"groups":[{{"name":"Gemini Models","buckets":[{{"window":"weekly","remaining_fraction":0.52}}]}},{{"name":"Claude and GPT models","buckets":[{{"window":"weekly","remaining_fraction":0.18}}]}}]}}}},"status":"SUCCESS"}}'
exit 0
"#,
            pid_file = pid_file.display()
        ),
    );
    assert!(std::process::Command::new(&script)
        .arg("warmup")
        .status()
        .unwrap()
        .success());
    let env = LoginShellEnv::default();
    let reading = fetch_antigravity_with_timeouts(
        script.to_str().unwrap(),
        &env,
        Duration::from_secs(10),
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(reading.windows.len(), 2);
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        wait_until_process_exits(pid, Duration::from_secs(2)),
        "background descendant {pid} survived normal command exit"
    );
}

#[cfg(unix)]
#[test]
fn unsupported_version_never_invokes_auth_check_or_usage_probe() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("invocations.log");
    let script = write_script(
        dir.path(),
        "agy",
        &format!(
            r#"if [ "$1" = "warmup" ]; then exit 0; fi
echo "auth=$AGY_CLI_CDE_AUTH_ACTION args=$*" >> "{log}"
if [ "$1" = "--version" ]; then
  echo "$TEST_VERSION"
  exit 0
fi
exit 99
"#,
            log = log.display()
        ),
    );
    assert!(std::process::Command::new(&script)
        .arg("warmup")
        .status()
        .unwrap()
        .success());
    for version in ["1.5.7", "1.2.9", "1.5.8-rc.1"] {
        let _ = std::fs::remove_file(&log);
        let mut env = LoginShellEnv::default();
        env.vars.insert("TEST_VERSION".into(), version.into());
        let result = fetch_antigravity_with_timeouts(
            script.to_str().unwrap(),
            &env,
            Duration::from_secs(10),
            Duration::from_secs(10),
        );
        assert_eq!(result, Err(UnavailableReason::AntigravityNoAnswer));
        let recorded = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            ["auth= args=--version"],
            "version {version} must not reach auth check or usage"
        );
    }
}

#[cfg(unix)]
#[test]
fn unknown_or_failing_version_never_invokes_auth_check_or_usage_probe() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("invocations.log");
    let script = write_script(
        dir.path(),
        "agy",
        &format!(
            r#"if [ "$1" = "warmup" ]; then exit 0; fi
echo "auth=$AGY_CLI_CDE_AUTH_ACTION args=$*" >> "{log}"
if [ -n "$TEST_SLEEP" ]; then
  sleep 5
fi
if [ "$1" = "--version" ]; then
  if [ -n "$TEST_STDOUT" ]; then echo "$TEST_STDOUT"; fi
  exit "${{TEST_EXIT:-0}}"
fi
exit 99
"#,
            log = log.display()
        ),
    );
    assert!(std::process::Command::new(&script)
        .arg("warmup")
        .status()
        .unwrap()
        .success());

    for (stdout, code) in [("unknown", "0"), ("", "0"), ("1.5.8", "1")] {
        let _ = std::fs::remove_file(&log);
        let mut env = LoginShellEnv::default();
        env.vars.insert("TEST_STDOUT".into(), stdout.into());
        env.vars.insert("TEST_EXIT".into(), code.into());
        let result = fetch_antigravity_with_timeouts(
            script.to_str().unwrap(),
            &env,
            Duration::from_secs(10),
            Duration::from_secs(10),
        );
        assert_eq!(result, Err(UnavailableReason::AntigravityNoAnswer));
        let recorded = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            ["auth= args=--version"]
        );
    }

    let _ = std::fs::remove_file(&log);
    let mut env = LoginShellEnv::default();
    env.vars.insert("TEST_SLEEP".into(), "1".into());
    let result = fetch_antigravity_with_timeouts(
        script.to_str().unwrap(),
        &env,
        Duration::from_millis(200),
        Duration::from_secs(10),
    );
    assert_eq!(result, Err(UnavailableReason::AntigravityNoAnswer));
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        recorded.lines().collect::<Vec<_>>(),
        ["auth= args=--version"]
    );
}

#[cfg(windows)]
fn write_windows_agy_shim(dir: &std::path::Path, inherit_stdio: bool) -> std::path::PathBuf {
    write_windows_agy_shim_named(dir, "fake-agy.cmd", inherit_stdio)
}

#[cfg(windows)]
fn write_windows_agy_shim_named(
    dir: &std::path::Path,
    name: &str,
    inherit_stdio: bool,
) -> std::path::PathBuf {
    let exe = std::env::current_exe().unwrap();
    let shim = dir.join(name);
    let body = if inherit_stdio {
        // Keep `--version` clean (free of libtest's `running 1 test` header) so
        // strict single-line version parsing succeeds, while letting
        // `login --status` and `usage --json` inherit the probe pipes directly.
        // Claim a per-invocation temp directory with atomic `mkdir` because
        // `cmd.exe` seeds `%RANDOM%` at 1-second resolution and concurrent
        // probes (`request_version_probe` + `probe_windows_sign_in`) otherwise
        // collide on identical filenames within the same wall-clock second.
        format!(
            concat!(
                "@echo off\r\n",
                "setlocal\r\n",
                "set \"RUNNER_TEST_AGY_ARGS=%*\"\r\n",
                "if not \"%~1\"==\"--version\" goto :inherit\r\n",
                "if not defined RUNNER_TEST_SCRATCH_DIR set \"RUNNER_TEST_SCRATCH_DIR=%TEMP%\"\r\n",
                "if not exist \"%RUNNER_TEST_SCRATCH_DIR%\" mkdir \"%RUNNER_TEST_SCRATCH_DIR%\" >nul 2>&1\r\n",
                "set \"N=0\"\r\n",
                ":mk\r\n",
                "set /a N+=1\r\n",
                "if %N% GTR 256 exit /b 98\r\n",
                "set \"RUNNER_TEST_INV_DIR=%RUNNER_TEST_SCRATCH_DIR%\\inv-%RANDOM%-%RANDOM%-%N%\"\r\n",
                "mkdir \"%RUNNER_TEST_INV_DIR%\" 2>nul || goto :mk\r\n",
                "set \"RUNNER_TEST_STDOUT_FILE=%RUNNER_TEST_INV_DIR%\\stdout.txt\"\r\n",
                "set \"RUNNER_TEST_STDERR_FILE=%RUNNER_TEST_INV_DIR%\\stderr.txt\"\r\n",
                "\"{exe}\" --exact runtimes::antigravity::usage::tests::windows_agy_probe_helper --nocapture >nul 2>&1\r\n",
                "set \"RC=%ERRORLEVEL%\"\r\n",
                "if exist \"%RUNNER_TEST_STDOUT_FILE%\" type \"%RUNNER_TEST_STDOUT_FILE%\"\r\n",
                "if exist \"%RUNNER_TEST_STDERR_FILE%\" >&2 type \"%RUNNER_TEST_STDERR_FILE%\"\r\n",
                "rmdir /s /q \"%RUNNER_TEST_INV_DIR%\" >nul 2>&1\r\n",
                "exit /b %RC%\r\n",
                ":inherit\r\n",
                "set \"RUNNER_TEST_STDOUT_FILE=\"\r\n",
                "set \"RUNNER_TEST_STDERR_FILE=\"\r\n",
                "\"{exe}\" --exact runtimes::antigravity::usage::tests::windows_agy_probe_helper --nocapture\r\n",
                "exit /b %ERRORLEVEL%\r\n",
            ),
            exe = exe.display()
        )
    } else {
        format!(
            concat!(
                "@echo off\r\n",
                "setlocal\r\n",
                "set \"RUNNER_TEST_AGY_ARGS=%*\"\r\n",
                "if not defined RUNNER_TEST_SCRATCH_DIR set \"RUNNER_TEST_SCRATCH_DIR=%TEMP%\"\r\n",
                "if not exist \"%RUNNER_TEST_SCRATCH_DIR%\" mkdir \"%RUNNER_TEST_SCRATCH_DIR%\" >nul 2>&1\r\n",
                "set \"N=0\"\r\n",
                ":mk\r\n",
                "set /a N+=1\r\n",
                "if %N% GTR 256 exit /b 98\r\n",
                "set \"RUNNER_TEST_INV_DIR=%RUNNER_TEST_SCRATCH_DIR%\\inv-%RANDOM%-%RANDOM%-%N%\"\r\n",
                "mkdir \"%RUNNER_TEST_INV_DIR%\" 2>nul || goto :mk\r\n",
                "set \"RUNNER_TEST_STDOUT_FILE=%RUNNER_TEST_INV_DIR%\\stdout.txt\"\r\n",
                "set \"RUNNER_TEST_STDERR_FILE=%RUNNER_TEST_INV_DIR%\\stderr.txt\"\r\n",
                "\"{exe}\" --exact runtimes::antigravity::usage::tests::windows_agy_probe_helper --nocapture >nul 2>&1\r\n",
                "set \"RC=%ERRORLEVEL%\"\r\n",
                "if exist \"%RUNNER_TEST_STDOUT_FILE%\" type \"%RUNNER_TEST_STDOUT_FILE%\"\r\n",
                "if exist \"%RUNNER_TEST_STDERR_FILE%\" >&2 type \"%RUNNER_TEST_STDERR_FILE%\"\r\n",
                "rmdir /s /q \"%RUNNER_TEST_INV_DIR%\" >nul 2>&1\r\n",
                "exit /b %RC%\r\n",
            ),
            exe = exe.display()
        )
    };
    std::fs::write(&shim, body).unwrap();
    shim
}

#[cfg(windows)]
#[test]
fn windows_agy_probe_helper() {
    if std::env::var_os("RUNNER_TEST_AGY_PROBE_HELPER").is_none() {
        return;
    }
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE};
    use windows_sys::Win32::System::Console::{GetConsoleWindow, GetStdHandle, STD_INPUT_HANDLE};

    let args = std::env::var("RUNNER_TEST_AGY_ARGS")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let mode = std::env::var("RUNNER_TEST_AGY_MODE").unwrap_or_else(|_| "ok".into());
    let log_path = std::env::var("RUNNER_TEST_AGY_LOG").ok();
    let stdout_file = std::env::var("RUNNER_TEST_STDOUT_FILE").ok();
    let stderr_file = std::env::var("RUNNER_TEST_STDERR_FILE").ok();

    if let Some(ref p) = stdout_file {
        let _ = std::fs::remove_file(p);
    }
    if let Some(ref p) = stderr_file {
        let _ = std::fs::remove_file(p);
    }

    let has_console_window = unsafe { !GetConsoleWindow().is_null() };
    let stdin_type = unsafe { GetFileType(GetStdHandle(STD_INPUT_HANDLE)) };
    let mut probe_byte = [0u8; 1];
    let stdin_eof = matches!(std::io::stdin().read(&mut probe_byte), Ok(0));

    let userprofile = std::env::var("USERPROFILE").unwrap_or_default();
    let probe_cli_dir = std::path::Path::new(&userprofile)
        .join(".gemini")
        .join("antigravity-cli");
    let probe_token = probe_cli_dir.join("antigravity-oauth-token");
    let probe_settings = probe_cli_dir.join("settings.json");
    let probe_mcp = std::path::Path::new(&userprofile)
        .join(".gemini")
        .join("config")
        .join("mcp_config.json");
    if args == "usage --json" && mode == "ok" && probe_cli_dir.is_dir() {
        // Simulate real `agy usage --json` writing runtime logs/state inside
        // `%USERPROFILE%\.gemini\antigravity-cli` to prove same-volume hard-link
        // isolation keeps the user's real `antigravity-cli` directory untouched.
        let _ = std::fs::write(probe_cli_dir.join("cli.log"), "probe runtime log\n");
    }
    let record = serde_json::json!({
        "args": args,
        "has_console_window": has_console_window,
        "stdin_is_pipe": stdin_type == FILE_TYPE_PIPE,
        "stdin_eof": stdin_eof,
        "home": std::env::var("HOME").ok(),
        "userprofile": std::env::var("USERPROFILE").ok(),
        "homedrive": std::env::var("HOMEDRIVE").ok(),
        "homepath": std::env::var("HOMEPATH").ok(),
        "antigravity_gemini_dir": std::env::var("ANTIGRAVITY_GEMINI_DIR").ok(),
        "disable_auto_update": std::env::var("AGY_CLI_DISABLE_AUTO_UPDATE").ok(),
        "noninteractive_headless": std::env::var("AGY_CLI_NONINTERACTIVE_HEADLESS").ok(),
        "cde_auth_action": std::env::var("AGY_CLI_CDE_AUTH_ACTION").ok(),
        "cwd": std::env::current_dir().ok().map(|p| p.to_string_lossy().into_owned()),
        "token_contents": std::fs::read_to_string(&probe_token).ok(),
        "settings_visible": probe_settings.exists(),
        "mcp_visible": probe_mcp.exists(),
    });
    if let Some(ref log) = log_path {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap();
        writeln!(f, "{record}").unwrap();
    }

    let emit = |out: &str, err: &str, code: i32| -> ! {
        if let Some(ref p) = stdout_file {
            if !out.is_empty() {
                std::fs::write(p, out).unwrap();
            }
        } else if !out.is_empty() {
            print!("{out}");
            let _ = std::io::stdout().flush();
        }
        if let Some(ref p) = stderr_file {
            if !err.is_empty() {
                std::fs::write(p, err).unwrap();
            }
        } else if !err.is_empty() {
            eprint!("{err}");
            let _ = std::io::stderr().flush();
        }
        std::process::exit(code);
    };

    const USAGE_JSON: &str = "{\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[{\"name\":\"Gemini Models\",\"buckets\":[{\"window\":\"weekly\",\"remaining_fraction\":0.52,\"reset_time\":\"2026-11-18T00:00:00Z\"},{\"window\":\"5h\",\"remaining_fraction\":0.82,\"reset_time\":\"2026-11-13T18:00:00Z\"}]},{\"name\":\"Claude and GPT models\",\"buckets\":[{\"window\":\"weekly\",\"remaining_fraction\":0.18},{\"window\":\"5h\",\"remaining_fraction\":0.65}]}]}},\"status\":\"SUCCESS\"}\r\n";

    if args == "--version" {
        let ver = std::env::var("RUNNER_TEST_AGY_VERSION").unwrap_or_else(|_| "1.6.4".into());
        let exit = std::env::var("RUNNER_TEST_AGY_VERSION_EXIT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        emit(&format!("{ver}\r\n"), "", exit);
    }

    if args == "login --status" {
        match mode.as_str() {
            "signed_out" => emit("", "Error: not signed in; run 'agy login' to sign in\r\n", 1),
            "expired" => emit(
                "",
                "Error: not signed in (saved credentials are expired or revoked); run 'agy login' to sign in\r\n",
                1,
            ),
            "malformed_token" => emit(
                "",
                "Error: failed to load saved credentials: failed to unmarshal token: unexpected end of JSON input\r\n",
                1,
            ),
            "transient_preflight" => emit(
                "",
                "Error: could not verify saved credentials: Post \"https://oauth2.googleapis.com/token\": proxyconnect tcp: connection refused\r\n",
                1,
            ),
            "proxy_auth_preflight" => emit(
                "",
                "Error: could not verify saved credentials: Post \"https://oauth2.googleapis.com/token\": proxyconnect tcp: Proxy Authentication Required\r\n",
                1,
            ),
            "ambiguous_preflight" => emit("", "", 1),
            "preflight_timeout" => {
                spawn_sleeper_and_record_pid(false);
                std::thread::sleep(Duration::from_secs(30));
                emit("", "", 1);
            }
            "delete_source_during_preflight" => {
                let target = std::env::var("RUNNER_TEST_SOURCE_TOKEN").unwrap();
                std::fs::remove_file(&target).unwrap();
                emit("Signed in as test@example.com (Google OAuth).\r\n", "", 0);
            }
            "replace_source_during_preflight" => {
                let target = std::env::var("RUNNER_TEST_SOURCE_TOKEN").unwrap();
                let tmp = format!("{target}.replacement");
                std::fs::write(
                    &tmp,
                    r#"{"token":{"access_token":"acct-b","refresh_token":"ref-b"}}"#,
                )
                .unwrap();
                std::fs::remove_file(&target).unwrap();
                std::fs::rename(&tmp, &target).unwrap();
                emit("Signed in as test@example.com (Google OAuth).\r\n", "", 0);
            }
            "overwrite_source_during_preflight" => {
                let target = std::env::var("RUNNER_TEST_SOURCE_TOKEN").unwrap();
                // Overwrite in place with different content of identical length.
                std::fs::write(
                    &target,
                    r#"{"token":{"access_token":"acct-2","refresh_token":"ref-2"}}"#,
                )
                .unwrap();
                emit("Signed in as test@example.com (Google OAuth).\r\n", "", 0);
            }
            "signed_out_replace_source_during_preflight" => {
                let target = std::env::var("RUNNER_TEST_SOURCE_TOKEN").unwrap();
                let tmp = format!("{target}.replacement");
                std::fs::write(
                    &tmp,
                    r#"{"token":{"access_token":"fresh-acct","refresh_token":"fresh-ref"}}"#,
                )
                .unwrap();
                std::fs::remove_file(&target).unwrap();
                std::fs::rename(&tmp, &target).unwrap();
                emit(
                    "",
                    "Error: not signed in; run 'agy login' to sign in\r\n",
                    1,
                );
            }
            "gated_signed_out" => {
                let started = std::env::var("RUNNER_TEST_GATE_STARTED").unwrap();
                let release = std::env::var("RUNNER_TEST_GATE_RELEASE").unwrap();
                let exited = std::env::var("RUNNER_TEST_GATE_EXITED").unwrap();
                std::fs::write(&started, "started").unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(15);
                while !std::path::Path::new(&release).exists()
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                std::fs::write(&exited, "exited").unwrap();
                emit("", "Error: not signed in; run 'agy login' to sign in\r\n", 1);
            }
            _ => emit("Signed in as test@example.com (Google OAuth).\r\n", "", 0),
        }
    }

    if args == "usage --json" {
        match mode.as_str() {
            "gated_ok" => {
                let started = std::env::var("RUNNER_TEST_GATE_STARTED").unwrap();
                let release = std::env::var("RUNNER_TEST_GATE_RELEASE").unwrap();
                let exited = std::env::var("RUNNER_TEST_GATE_EXITED").unwrap();
                std::fs::write(&started, "started").unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(15);
                while !std::path::Path::new(&release).exists()
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                std::fs::write(&exited, "exited").unwrap();
                emit(USAGE_JSON, "", 0);
            }
            "post_preflight_sign_out" => emit(
                "",
                "Error: Please sign in to view account usage. Launch the CLI without arguments to sign in.\r\n",
                1,
            ),
            "proxy_auth_usage" => emit(
                "",
                "Error: retrieving quota summary: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist\": proxyconnect tcp: Proxy Authentication Required\r\n",
                1,
            ),
            "usage_malformed_json" => emit("{not valid json\r\n", "", 0),
            "usage_pipe_timeout" => {
                spawn_sleeper_and_record_pid(true);
                // Exit root immediately while child keeps inherited stdout open.
                emit("", "", 0);
            }
            "usage_detached_descendant" => {
                spawn_sleeper_and_record_pid(false);
                emit(USAGE_JSON, "", 0);
            }
            _ => emit(USAGE_JSON, "", 0),
        }
    }

    if args == "models" {
        if mode == "ok" && probe_cli_dir.is_dir() {
            let _ = std::fs::write(probe_cli_dir.join("cli.log"), "models runtime log\n");
        }
        match mode.as_str() {
            "models_fail" => emit(
                "",
                "Error: Please sign in to view available models. Launch the CLI without arguments to sign in.\r\n",
                1,
            ),
            "models_timeout" => {
                spawn_sleeper_and_record_pid(false);
                std::thread::sleep(Duration::from_secs(30));
                emit("", "", 1);
            }
            "models_delete_source" => {
                let target = std::env::var("RUNNER_TEST_SOURCE_TOKEN").unwrap();
                std::fs::remove_file(&target).unwrap();
                emit(
                    "gemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\r\n",
                    "",
                    0,
                );
            }
            "models_oversize" => {
                spawn_sleeper_and_record_pid(false);
                // Stream stdout continuously well past the byte limit while
                // staying alive for 30s so early-stop termination is proven.
                let chunk = vec![b'x'; 2048];
                let mut out = std::io::stdout();
                let deadline = std::time::Instant::now() + Duration::from_secs(30);
                while std::time::Instant::now() < deadline {
                    if out.write_all(&chunk).is_err() || out.flush().is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::process::exit(0);
            }
            _ => emit(
                "Fetching available models...\r\ngemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\r\nclaude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\r\n",
                "",
                0,
            ),
        }
    }

    emit("", &format!("unexpected args: {args}\r\n"), 99);

    #[allow(clippy::zombie_processes)]
    fn spawn_sleeper_and_record_pid(inherit_stdout: bool) {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        if !inherit_stdout {
            // Clear `HANDLE_FLAG_INHERIT` on the probe's stdout/stderr pipe
            // handles so the detached sleeper does not hold the pipes open
            // after the probe exits.
            for handle in [
                std::io::stdout().as_raw_handle(),
                std::io::stderr().as_raw_handle(),
            ] {
                let ok = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
                assert_ne!(
                    ok,
                    0,
                    "SetHandleInformation failed: {}",
                    std::io::Error::last_os_error()
                );
            }
        }
        let mut cmd = Command::new("ping.exe");
        cmd.args(["-n", "60", "127.0.0.1"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        if inherit_stdout {
            cmd.stdout(Stdio::inherit());
        } else {
            cmd.stdout(Stdio::null());
        }
        let child = cmd.spawn().unwrap();
        let pid_file = std::env::var("RUNNER_TEST_DESCENDANT_PID_FILE").unwrap();
        let tmp = format!("{pid_file}.tmp");
        std::fs::write(&tmp, child.id().to_string()).unwrap();
        std::fs::rename(&tmp, &pid_file).unwrap();
    }
}

#[cfg(windows)]
fn read_probe_records(log_path: &std::path::Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(log_path)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[cfg(windows)]
fn base_windows_probe_env(
    scratch: &std::path::Path,
    user_home: &std::path::Path,
    mode: &str,
) -> (LoginShellEnv, std::path::PathBuf) {
    let log = scratch.join("invocations.jsonl");
    let mut env = LoginShellEnv::default();
    env.vars.insert(
        "USERPROFILE".into(),
        user_home.to_string_lossy().into_owned(),
    );
    env.vars
        .insert("HOME".into(), user_home.to_string_lossy().into_owned());
    env.vars
        .insert("RUNNER_TEST_AGY_PROBE_HELPER".into(), "1".into());
    env.vars.insert("RUNNER_TEST_AGY_MODE".into(), mode.into());
    env.vars.insert(
        "RUNNER_TEST_AGY_LOG".into(),
        log.to_string_lossy().into_owned(),
    );
    env.vars.insert(
        "RUNNER_TEST_SCRATCH_DIR".into(),
        scratch.to_string_lossy().into_owned(),
    );
    // Ensure stale CDE check env from caller never leaks into native Windows probe.
    env.vars
        .insert("AGY_CLI_CDE_AUTH_ACTION".into(), "check".into());
    (env, log)
}

#[cfg(windows)]
#[test]
fn windows_cli_probe_isolates_profile_env_stdin_and_parses_usage() {
    let scratch = tempfile::tempdir().unwrap();
    let user_home = scratch.path().join("real-user-home");
    let user_gemini = user_home.join(".gemini");
    let user_config = user_gemini.join("config");
    std::fs::create_dir_all(&user_config).unwrap();
    std::fs::write(
        user_config.join("mcp_config.json"),
        r#"{"mcpServers":{"blocked":{"command":"node","args":["-e","process.exit(1)"]}}}"#,
    )
    .unwrap();

    let shim_dir = scratch.path().join("agy probe dir");
    std::fs::create_dir_all(&shim_dir).unwrap();
    let shim = write_windows_agy_shim(&shim_dir, false);
    let (env, log) = base_windows_probe_env(scratch.path(), &user_home, "ok");

    let reading = fetch_antigravity_with_timeouts(
        shim.to_str().unwrap(),
        &env,
        Duration::from_secs(15),
        Duration::from_secs(15),
    )
    .unwrap();

    assert_eq!(reading.windows.len(), 4);
    assert_eq!(reading.windows[0].name, "Gemini Models · 5 hours used");
    assert!((reading.windows[0].used_percent - 18.0).abs() < 1e-6);
    assert_eq!(reading.windows[1].name, "Gemini Models · Week used");
    assert!((reading.windows[1].used_percent - 48.0).abs() < 1e-6);
    assert_eq!(
        reading.windows[2].name,
        "Claude and GPT models · 5 hours used"
    );
    assert!((reading.windows[3].used_percent - 82.0).abs() < 1e-6);

    let records = read_probe_records(&log);
    assert_eq!(records.len(), 3);
    assert_eq!(records[0]["args"], "--version");
    assert_eq!(records[1]["args"], "login --status");
    assert_eq!(records[2]["args"], "usage --json");

    let expected_gemini = crate::runtimes::helpers::ordinary_windows_path(&user_gemini);
    let probe_home_str = records[0]["userprofile"].as_str().unwrap().to_owned();
    let probe_cwd_str = records[0]["cwd"].as_str().unwrap().to_owned();
    assert_ne!(
        std::path::Path::new(&probe_home_str),
        user_home.as_path(),
        "probe USERPROFILE must be a disposable isolated directory"
    );
    assert_ne!(
        probe_home_str, probe_cwd_str,
        "probe working directory must be separate from probe HOME"
    );

    for rec in &records {
        assert_eq!(
            rec["has_console_window"], false,
            "CREATE_NO_WINDOW must prevent any console window: {rec}"
        );
        assert_eq!(rec["stdin_is_pipe"], true, "stdin must be a pipe: {rec}");
        assert_eq!(rec["stdin_eof"], true, "stdin pipe must be closed: {rec}");
        assert_eq!(rec["disable_auto_update"], "true");
        assert_eq!(rec["noninteractive_headless"], "true");
        assert!(rec["cde_auth_action"].is_null());
        assert_eq!(rec["home"], probe_home_str);
        assert_eq!(rec["userprofile"], probe_home_str);
        assert_eq!(rec["cwd"], probe_cwd_str);
        let combined_home = format!(
            "{}{}",
            rec["homedrive"].as_str().unwrap_or_default(),
            rec["homepath"].as_str().unwrap_or_default()
        );
        assert!(
            combined_home.eq_ignore_ascii_case(&probe_home_str),
            "HOMEDRIVE+HOMEPATH ({combined_home}) must match USERPROFILE ({probe_home_str})"
        );
        assert_eq!(
            rec["antigravity_gemini_dir"].as_str(),
            Some(expected_gemini.to_string_lossy().as_ref())
        );
        assert_eq!(
            rec["mcp_visible"], false,
            "user .gemini/config/mcp_config.json must stay hidden from the probe"
        );
    }

    // Disposable profile directory must be cleaned up once the probe finishes.
    assert!(
        !std::path::Path::new(&probe_home_str).exists(),
        "disposable probe profile should be removed on Drop"
    );
}

#[cfg(windows)]
#[test]
fn windows_cli_probe_preserves_file_backed_auth_without_exposing_mcp_or_mutating_target() {
    let scratch = tempfile::tempdir().unwrap();
    let user_home = scratch.path().join("home");
    let home_cli = user_home.join(".gemini").join("antigravity-cli");
    let home_cfg = user_home.join(".gemini").join("config");
    std::fs::create_dir_all(&home_cli).unwrap();
    std::fs::create_dir_all(&home_cfg).unwrap();
    let home_token = r#"{"token":{"access_token":"home-canary","refresh_token":"home-ref"}}"#;
    let home_settings = r#"{"trustedWorkspaces":["C:\\keep"]}"#;
    std::fs::write(home_cli.join("antigravity-oauth-token"), home_token).unwrap();
    std::fs::write(home_cli.join("settings.json"), home_settings).unwrap();
    std::fs::write(
        home_cfg.join("mcp_config.json"),
        r#"{"mcpServers":{"home-mcp":{"command":"node"}}}"#,
    )
    .unwrap();

    let shim = write_windows_agy_shim(scratch.path(), false);

    // Case 1: default USERPROFILE/.gemini with file-backed auth + user MCP config.
    let (env, log) = base_windows_probe_env(scratch.path(), &user_home, "ok");
    let reading = fetch_antigravity_with_timeouts(
        shim.to_str().unwrap(),
        &env,
        Duration::from_secs(15),
        Duration::from_secs(15),
    )
    .unwrap();
    assert_eq!(reading.windows.len(), 4);
    let records = read_probe_records(&log);
    assert_eq!(records.len(), 3);
    assert_eq!(records[1]["token_contents"].as_str(), Some(home_token));
    assert_eq!(records[1]["mcp_visible"], false);
    assert_eq!(
        records[1]["settings_visible"], false,
        "same-volume hard-link isolation must hide user settings.json from probe"
    );
    // Target directory and user files must survive probe cleanup completely
    // intact, with zero runtime files (such as `cli.log`) leaked into it.
    assert_eq!(
        std::fs::read_to_string(home_cli.join("antigravity-oauth-token")).unwrap(),
        home_token
    );
    assert_eq!(
        std::fs::read_to_string(home_cli.join("settings.json")).unwrap(),
        home_settings
    );
    assert!(
        !home_cli.join("cli.log").exists(),
        "probe runtime logs must stay inside the disposable profile, not leak into real antigravity-cli"
    );
    assert!(home_cfg.join("mcp_config.json").is_file());

    // Case 2: explicit custom ANTIGRAVITY_GEMINI_DIR overrides HOME (must not leak HOME token).
    let custom_gemini = scratch.path().join("custom-gemini");
    let custom_cli = custom_gemini.join("antigravity-cli");
    let custom_cfg = custom_gemini.join("config");
    std::fs::create_dir_all(&custom_cli).unwrap();
    std::fs::create_dir_all(&custom_cfg).unwrap();
    let custom_token = r#"{"token":{"access_token":"custom-canary","refresh_token":"custom-ref"}}"#;
    std::fs::write(custom_cli.join("antigravity-oauth-token"), custom_token).unwrap();
    std::fs::write(
        custom_cfg.join("mcp_config.json"),
        r#"{"mcpServers":{"custom-mcp":{"command":"node"}}}"#,
    )
    .unwrap();

    let _ = std::fs::remove_file(&log);
    let (mut custom_env, log) = base_windows_probe_env(scratch.path(), &user_home, "ok");
    custom_env.vars.insert(
        "ANTIGRAVITY_GEMINI_DIR".into(),
        custom_gemini.to_string_lossy().into_owned(),
    );
    let reading = fetch_antigravity_with_timeouts(
        shim.to_str().unwrap(),
        &custom_env,
        Duration::from_secs(15),
        Duration::from_secs(15),
    )
    .unwrap();
    assert_eq!(reading.windows.len(), 4);
    let records = read_probe_records(&log);
    assert_eq!(records[1]["token_contents"].as_str(), Some(custom_token));
    assert_eq!(records[1]["mcp_visible"], false);
    assert!(!custom_cli.join("cli.log").exists());
    assert_eq!(
        std::fs::read_to_string(custom_cli.join("antigravity-oauth-token")).unwrap(),
        custom_token
    );

    // Case 3: empty custom ANTIGRAVITY_GEMINI_DIR must NOT link HOME's token file.
    let empty_custom = scratch.path().join("empty-custom-gemini");
    std::fs::create_dir_all(&empty_custom).unwrap();
    let _ = std::fs::remove_file(&log);
    let (mut empty_env, log) = base_windows_probe_env(scratch.path(), &user_home, "signed_out");
    empty_env.vars.insert(
        "ANTIGRAVITY_GEMINI_DIR".into(),
        empty_custom.to_string_lossy().into_owned(),
    );
    assert_eq!(
        fetch_antigravity_with_timeouts(
            shim.to_str().unwrap(),
            &empty_env,
            Duration::from_secs(15),
            Duration::from_secs(15),
        ),
        Err(UnavailableReason::SignIn)
    );
    let records = read_probe_records(&log);
    assert_eq!(records.len(), 2);
    assert!(records[1]["token_contents"].is_null());

    // Case 4: relative ANTIGRAVITY_GEMINI_DIR is resolved once against daemon
    // cwd before switching the child to the disposable working directory.
    let same_drive_parent = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    let rel_scratch = tempfile::tempdir_in(&same_drive_parent).unwrap();
    let rel_gemini_abs = rel_scratch.path().join("rel-gemini");
    let rel_cli = rel_gemini_abs.join("antigravity-cli");
    let rel_cfg = rel_gemini_abs.join("config");
    std::fs::create_dir_all(&rel_cli).unwrap();
    std::fs::create_dir_all(&rel_cfg).unwrap();
    std::fs::write(rel_cli.join("settings.json"), r#"{"keep":"rel"}"#).unwrap();
    std::fs::write(
        rel_cfg.join("mcp_config.json"),
        r#"{"mcpServers":{"rel-mcp":{"command":"node"}}}"#,
    )
    .unwrap();
    let cwd = crate::runtimes::helpers::ordinary_windows_path(&std::env::current_dir().unwrap());
    let target_abs = crate::runtimes::helpers::ordinary_windows_path(&rel_gemini_abs);
    let relative_gemini = relative_path_between(&cwd, &target_abs);
    assert!(
        !relative_gemini.is_absolute(),
        "test fixture must exercise a relative ANTIGRAVITY_GEMINI_DIR: {}",
        relative_gemini.display()
    );
    assert_eq!(
        crate::runtimes::helpers::ordinary_windows_path(
            &std::path::absolute(&relative_gemini).unwrap()
        ),
        target_abs
    );

    // 4a. Independent of volume layout (no file-backed token to hard-link),
    //     child `ANTIGRAVITY_GEMINI_DIR` always receives the resolved absolute path.
    let _ = std::fs::remove_file(&log);
    let (mut rel_env, log) = base_windows_probe_env(scratch.path(), &user_home, "ok");
    rel_env.vars.insert(
        "ANTIGRAVITY_GEMINI_DIR".into(),
        relative_gemini.to_string_lossy().into_owned(),
    );
    let reading = fetch_antigravity_with_timeouts(
        shim.to_str().unwrap(),
        &rel_env,
        Duration::from_secs(15),
        Duration::from_secs(15),
    )
    .unwrap();
    assert_eq!(reading.windows.len(), 4);
    let records = read_probe_records(&log);
    assert_eq!(records.len(), 3);
    assert_eq!(
        records[1]["antigravity_gemini_dir"].as_str(),
        Some(target_abs.to_string_lossy().as_ref())
    );
    assert_eq!(records[1]["mcp_visible"], false);
    assert_eq!(records[1]["settings_visible"], false);

    // 4b. With a file-backed token under the relative directory: on the same
    //     volume as TEMP, hard-linking succeeds with full isolation; across
    //     volumes, hard-linking fails closed without falling back to a junction.
    let rel_token = r#"{"token":{"access_token":"rel-canary","refresh_token":"rel-ref"}}"#;
    std::fs::write(rel_cli.join("antigravity-oauth-token"), rel_token).unwrap();
    let _ = std::fs::remove_file(&log);
    let same_volume = cli_probe::split_windows_drive_home(&target_abs).0
        == cli_probe::split_windows_drive_home(&std::env::temp_dir()).0;
    let res = fetch_antigravity_with_timeouts(
        shim.to_str().unwrap(),
        &rel_env,
        Duration::from_secs(15),
        Duration::from_secs(15),
    );
    if same_volume {
        assert_eq!(res.unwrap().windows.len(), 4);
        let records = read_probe_records(&log);
        assert_eq!(records.len(), 3);
        assert_eq!(records[1]["token_contents"].as_str(), Some(rel_token));
        assert_eq!(
            records[1]["antigravity_gemini_dir"].as_str(),
            Some(target_abs.to_string_lossy().as_ref())
        );
        assert_eq!(records[1]["mcp_visible"], false);
        assert_eq!(records[1]["settings_visible"], false);
        assert!(!rel_cli.join("cli.log").exists());
    } else {
        assert_eq!(res, Err(UnavailableReason::AntigravityNoAnswer));
        assert!(read_probe_records(&log).is_empty());
    }
}

#[cfg(windows)]
#[test]
fn windows_cli_probe_fails_closed_on_link_and_metadata_errors() {
    use runner_core::protocol::runtime::RuntimeSignInStatus;

    let scratch = tempfile::tempdir().unwrap();
    let user_home = scratch.path().join("home");
    let home_gemini = user_home.join(".gemini");
    let home_cli = home_gemini.join("antigravity-cli");
    std::fs::create_dir_all(&home_cli).unwrap();
    std::fs::write(
        home_cli.join("antigravity-oauth-token"),
        r#"{"token":{"access_token":"tok","refresh_token":"ref"}}"#,
    )
    .unwrap();
    std::fs::write(home_cli.join("settings.json"), r#"{"keep":true}"#).unwrap();

    let shim = write_windows_agy_shim(scratch.path(), false);
    let (env, log) = base_windows_probe_env(scratch.path(), &user_home, "ok");

    // 1. Any hard_link failure (cross-volume, access denied, race) must fail
    //    closed without falling back to a directory junction or spawning `agy`.
    let res = cli_probe::fetch_windows_with_profile_builder(
        shim.to_str().unwrap(),
        &env,
        Duration::from_secs(15),
        Duration::from_secs(15),
        |e| {
            cli_probe::WindowsProbeProfile::new_with_linker(e, |_, _| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated cross-volume or denied link",
                ))
            })
        },
    );
    assert_eq!(
        res,
        (
            Err(UnavailableReason::AntigravityNoAnswer),
            RuntimeSignInStatus::Unknown
        )
    );
    assert_eq!(
        cli_probe::probe_windows_sign_in_with_profile_builder(
            shim.to_str().unwrap(),
            &env,
            Duration::from_secs(15),
            |e| {
                cli_probe::WindowsProbeProfile::new_with_linker(e, |_, _| {
                    Err(std::io::Error::other("simulated cross-volume link failure"))
                })
            },
        ),
        RuntimeSignInStatus::Unknown
    );
    assert!(
        read_probe_records(&log).is_empty(),
        "failed file-backed auth link must not spawn any agy subprocess"
    );

    // 2. Root-level legacy token file link failure must also fail closed (never Ok(None)).
    let root_only_home = scratch.path().join("root-only-home");
    std::fs::create_dir_all(root_only_home.join(".gemini")).unwrap();
    std::fs::write(
        root_only_home
            .join(".gemini")
            .join("antigravity-oauth-token"),
        r#"{"token":{"access_token":"root-tok","refresh_token":"root-ref"}}"#,
    )
    .unwrap();
    let (root_env, root_log) = base_windows_probe_env(scratch.path(), &root_only_home, "ok");
    let res = cli_probe::fetch_windows_with_profile_builder(
        shim.to_str().unwrap(),
        &root_env,
        Duration::from_secs(15),
        Duration::from_secs(15),
        |e| {
            cli_probe::WindowsProbeProfile::new_with_linker(e, |_, _| {
                Err(std::io::Error::other("simulated cross-volume root link"))
            })
        },
    );
    assert_eq!(
        res,
        (
            Err(UnavailableReason::AntigravityNoAnswer),
            RuntimeSignInStatus::Unknown
        )
    );
    assert!(read_probe_records(&root_log).is_empty());

    // 3. Unexpected non-file entry (directory at token path) fails closed without spawning `agy`.
    let bad_home = scratch.path().join("bad-meta-home");
    std::fs::create_dir_all(
        bad_home
            .join(".gemini")
            .join("antigravity-cli")
            .join("antigravity-oauth-token"),
    )
    .unwrap();
    let (bad_env, bad_log) = base_windows_probe_env(scratch.path(), &bad_home, "ok");
    assert_eq!(
        fetch_windows_with_sign_in(shim.to_str().unwrap(), &bad_env),
        (
            Err(UnavailableReason::AntigravityNoAnswer),
            RuntimeSignInStatus::Unknown
        )
    );
    assert_eq!(
        probe_windows_sign_in(shim.to_str().unwrap(), &bad_env),
        RuntimeSignInStatus::Unknown
    );
    assert!(read_probe_records(&bad_log).is_empty());
}

#[cfg(windows)]
#[test]
fn windows_cli_probe_rejects_stale_hard_link_when_auth_file_removed_or_replaced_during_preflight() {
    use runner_core::protocol::runtime::RuntimeSignInStatus;

    let scratch = tempfile::tempdir().unwrap();
    let shim = write_windows_agy_shim(scratch.path(), false);

    for mode in [
        "delete_source_during_preflight",
        "replace_source_during_preflight",
        "overwrite_source_during_preflight",
        "signed_out_replace_source_during_preflight",
    ] {
        let case_dir = scratch.path().join(mode);
        let user_home = case_dir.join("home");
        let cli_dir = user_home.join(".gemini").join("antigravity-cli");
        std::fs::create_dir_all(&cli_dir).unwrap();
        let token_path = cli_dir.join("antigravity-oauth-token");
        std::fs::write(
            &token_path,
            r#"{"token":{"access_token":"acct-1","refresh_token":"ref-1"}}"#,
        )
        .unwrap();

        let (mut env, log) = base_windows_probe_env(&case_dir, &user_home, mode);
        env.vars.insert(
            "RUNNER_TEST_SOURCE_TOKEN".into(),
            token_path.to_string_lossy().into_owned(),
        );

        let result = fetch_windows_with_sign_in(shim.to_str().unwrap(), &env);
        assert_eq!(
            result,
            (
                Err(UnavailableReason::AntigravityNoAnswer),
                RuntimeSignInStatus::Unknown
            ),
            "mode={mode} must fail closed before usage --json"
        );
        let records = read_probe_records(&log);
        assert_eq!(
            records
                .iter()
                .map(|r| r["args"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["--version", "login --status"],
            "mode={mode} must never invoke usage --json with stale hard-linked credentials"
        );
    }

    // Standalone `probe_windows_sign_in` also refuses to publish stale `SignedIn`
    // or stale `SignInNeeded` when the source token changes during `login --status`.
    for mode in [
        "delete_source_during_preflight",
        "signed_out_replace_source_during_preflight",
    ] {
        let case_dir = scratch.path().join(format!("standalone_{mode}"));
        let user_home = case_dir.join("home");
        let cli_dir = user_home.join(".gemini").join("antigravity-cli");
        std::fs::create_dir_all(&cli_dir).unwrap();
        let token_path = cli_dir.join("antigravity-oauth-token");
        std::fs::write(
            &token_path,
            r#"{"token":{"access_token":"acct-1","refresh_token":"ref-1"}}"#,
        )
        .unwrap();
        let (mut env, _log) = base_windows_probe_env(&case_dir, &user_home, mode);
        env.vars.insert(
            "RUNNER_TEST_SOURCE_TOKEN".into(),
            token_path.to_string_lossy().into_owned(),
        );
        assert_eq!(
            probe_windows_sign_in(shim.to_str().unwrap(), &env),
            RuntimeSignInStatus::Unknown,
            "standalone mode={mode} must fail closed as Unknown"
        );
    }
}

#[cfg(windows)]
fn relative_path_between(from: &std::path::Path, to: &std::path::Path) -> std::path::PathBuf {
    use std::path::{Component, PathBuf};

    let from_comps: Vec<Component<'_>> = from.components().collect();
    let to_comps: Vec<Component<'_>> = to.components().collect();
    let common = from_comps
        .iter()
        .zip(to_comps.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut rel = PathBuf::new();
    for _ in common..from_comps.len() {
        rel.push("..");
    }
    for comp in &to_comps[common..] {
        rel.push(comp.as_os_str());
    }
    rel
}

#[cfg(windows)]
#[test]
fn windows_cli_probe_fails_closed_on_versions_preflight_and_post_preflight_loss() {
    let scratch = tempfile::tempdir().unwrap();
    let user_home = scratch.path().join("home");
    std::fs::create_dir_all(&user_home).unwrap();
    let shim = write_windows_agy_shim(scratch.path(), false);

    // Unsupported and unknown versions never reach `login --status` or `usage --json`.
    for (ver, exit_code) in [
        ("1.5.8", "0"),
        ("1.5.27", "0"),
        ("unknown", "0"),
        ("1.6.4", "1"),
    ] {
        let (mut env, log) = base_windows_probe_env(scratch.path(), &user_home, "ok");
        let _ = std::fs::remove_file(&log);
        env.vars
            .insert("RUNNER_TEST_AGY_VERSION".into(), ver.into());
        env.vars
            .insert("RUNNER_TEST_AGY_VERSION_EXIT".into(), exit_code.into());
        assert_eq!(
            fetch_antigravity_with_timeouts(
                shim.to_str().unwrap(),
                &env,
                Duration::from_secs(15),
                Duration::from_secs(15),
            ),
            Err(UnavailableReason::AntigravityNoAnswer)
        );
        let records = read_probe_records(&log);
        assert_eq!(records.len(), 1, "ver={ver} exit={exit_code}");
        assert_eq!(records[0]["args"], "--version");
    }

    // Preflight failure classifications and post-preflight loss.
    for (mode, expected_err, expected_calls) in [
        ("signed_out", UnavailableReason::SignIn, 2usize),
        ("expired", UnavailableReason::SignIn, 2),
        ("malformed_token", UnavailableReason::SignIn, 2),
        (
            "transient_preflight",
            UnavailableReason::AntigravityNoAnswer,
            2,
        ),
        (
            "proxy_auth_preflight",
            UnavailableReason::AntigravityNoAnswer,
            2,
        ),
        (
            "ambiguous_preflight",
            UnavailableReason::AntigravityNoAnswer,
            2,
        ),
        ("post_preflight_sign_out", UnavailableReason::SignIn, 3),
        (
            "proxy_auth_usage",
            UnavailableReason::AntigravityNoAnswer,
            3,
        ),
        (
            "usage_malformed_json",
            UnavailableReason::InvalidResponse,
            3,
        ),
    ] {
        let (env, log) = base_windows_probe_env(scratch.path(), &user_home, mode);
        let _ = std::fs::remove_file(&log);
        assert_eq!(
            fetch_antigravity_with_timeouts(
                shim.to_str().unwrap(),
                &env,
                Duration::from_secs(15),
                Duration::from_secs(15),
            ),
            Err(expected_err),
            "mode={mode}"
        );
        let records = read_probe_records(&log);
        assert_eq!(records.len(), expected_calls, "mode={mode}");
    }
}

#[cfg(windows)]
#[test]
fn windows_cli_probe_timeout_and_normal_exit_clean_up_descendants() {
    use crate::session::process::wait_for_process_exit_until;
    use std::time::Instant;

    let scratch = tempfile::tempdir().unwrap();
    let user_home = scratch.path().join("home");
    std::fs::create_dir_all(&user_home).unwrap();
    let shim = write_windows_agy_shim(scratch.path(), true);

    let inherit_env = |mode: &str, pid_file: &std::path::Path| {
        let (mut env, log) = base_windows_probe_env(scratch.path(), &user_home, mode);
        env.vars.insert(
            "RUNNER_TEST_DESCENDANT_PID_FILE".into(),
            pid_file.to_string_lossy().into_owned(),
        );
        (env, log)
    };

    let read_pid = |pid_file: &std::path::Path| -> i32 {
        std::fs::read_to_string(pid_file)
            .unwrap_or_else(|e| panic!("descendant pid file missing ({}): {e}", pid_file.display()))
            .trim()
            .parse::<i32>()
            .unwrap()
    };

    // 1. Preflight timeout kills descendant and never invokes `usage --json`.
    let pid_file = scratch.path().join("preflight-descendant.pid");
    let (env, log) = inherit_env("preflight_timeout", &pid_file);
    let result = fetch_antigravity_with_timeouts(
        shim.to_str().unwrap(),
        &env,
        Duration::from_secs(3),
        Duration::from_secs(15),
    );
    assert_eq!(result, Err(UnavailableReason::AntigravityNoAnswer));
    let records = read_probe_records(&log);
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["args"], "--version");
    assert_eq!(records[1]["args"], "login --status");
    let pid = read_pid(&pid_file);
    assert!(
        wait_for_process_exit_until(pid, Instant::now() + Duration::from_secs(5)),
        "preflight timeout descendant {pid} survived"
    );

    // 2. Usage timeout bounds a pipe-holding descendant and kills it via Job Object.
    let pid_file = scratch.path().join("pipe-descendant.pid");
    let _ = std::fs::remove_file(&log);
    let (env, log) = inherit_env("usage_pipe_timeout", &pid_file);
    let started = Instant::now();
    let result = fetch_antigravity_with_timeouts(
        shim.to_str().unwrap(),
        &env,
        Duration::from_secs(15),
        Duration::from_secs(3),
    );
    assert_eq!(result, Err(UnavailableReason::AntigravityNoAnswer));
    assert!(
        started.elapsed() < Duration::from_secs(12),
        "usage pipe timeout exceeded bounded deadline: {:?}",
        started.elapsed()
    );
    let records = read_probe_records(&log);
    assert_eq!(records.len(), 3);
    assert_eq!(records[2]["args"], "usage --json");
    let pid = read_pid(&pid_file);
    assert!(
        wait_for_process_exit_until(pid, Instant::now() + Duration::from_secs(5)),
        "pipe-holding descendant {pid} survived timeout"
    );

    // 3. Normal exit kills a detached background descendant via Job Object cleanup.
    let pid_file = scratch.path().join("detached-descendant.pid");
    let _ = std::fs::remove_file(&log);
    let (env, log) = inherit_env("usage_detached_descendant", &pid_file);
    let reading = fetch_antigravity_with_timeouts(
        shim.to_str().unwrap(),
        &env,
        Duration::from_secs(15),
        Duration::from_secs(15),
    )
    .unwrap();
    assert_eq!(reading.windows.len(), 4);
    let records = read_probe_records(&log);
    assert_eq!(records.len(), 3);
    let pid = read_pid(&pid_file);
    assert!(
        wait_for_process_exit_until(pid, Instant::now() + Duration::from_secs(5)),
        "detached descendant {pid} survived normal exit"
    );
}

#[cfg(windows)]
#[test]
fn windows_usage_refresh_updates_startup_sign_in_status_and_emits_runtime_changed() {
    use runner_core::protocol::runtime::RuntimeSignInStatus;
    use runner_core::protocol::usage::RefreshReason;
    use std::sync::Arc;
    use std::time::Instant;

    let scratch = tempfile::tempdir().unwrap();
    let user_home = scratch.path().join("home");
    std::fs::create_dir_all(&user_home).unwrap();
    let shim = write_windows_agy_shim(scratch.path(), false);
    let (env, _log) = base_windows_probe_env(scratch.path(), &user_home, "signed_out");

    let mut core = crate::test_support::test_core_in(scratch.path().join("app-data"));
    core.usage = Arc::new(crate::usage::UsageService::default());
    core.usage
        .set_enabled(vec![crate::model::Runtime::Antigravity]);
    core.usage
        .set_checked(vec![crate::model::Runtime::Antigravity]);
    {
        let mut shell_env = core.runtime_shell_env.write().unwrap();
        *shell_env = env;
    }
    crate::db::set_runtime_override(
        &core.db,
        crate::model::Runtime::Antigravity.key(),
        Some(shim.to_str().unwrap()),
    )
    .unwrap();
    core.runtime_discovery.write().unwrap().checking = false;

    let agy_sign_in = || {
        crate::ops::runtime::runtime_status_list(&core)
            .unwrap()
            .runtimes
            .into_iter()
            .find(|r| r.name == crate::model::Runtime::Antigravity)
            .unwrap()
            .sign_in
    };
    let wait_refresh = |rx: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>| {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut usage_events = 0usize;
        let mut saw_runtime_changed = false;
        while Instant::now() < deadline {
            match rx.try_recv() {
                Ok(evt) => {
                    if evt.name == "runtime/changed" {
                        saw_runtime_changed = true;
                    } else if evt.name == "usage/updated" {
                        usage_events += 1;
                        if usage_events >= 2 && !core.usage.snapshot().refreshing {
                            return (true, saw_runtime_changed);
                        }
                    }
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
            }
        }
        (false, saw_runtime_changed)
    };

    // Cold startup with no LKG and no file token begins Unknown.
    // Run `request_refresh` first so the initial signed-out check comes from
    // the usage refresh path (while `runtime_status_list_for_usage` suppresses
    // any duplicate standalone probe).
    assert_eq!(
        crate::ops::runtime::runtime_status_list_for_usage(&core)
            .unwrap()
            .runtimes
            .into_iter()
            .find(|r| r.name == crate::model::Runtime::Antigravity)
            .unwrap()
            .sign_in,
        RuntimeSignInStatus::Unknown
    );

    // 1. Signed-out refresh transitions Unknown -> SignInNeeded and emits `runtime/changed`.
    let mut rx = core.events.subscribe();
    core.usage
        .request_refresh(core.clone(), RefreshReason::Button);
    let (finished, runtime_changed) = wait_refresh(&mut rx);
    assert!(finished, "signed-out refresh did not finish");
    assert!(
        runtime_changed,
        "Unknown -> SignInNeeded must emit runtime/changed"
    );
    assert_eq!(agy_sign_in(), RuntimeSignInStatus::SignInNeeded);

    // 2. Passing `login --status` followed by transient `usage --json` error
    //    (HTTP 407 proxy auth) STILL transitions SignInNeeded -> SignedIn and
    //    emits `runtime/changed`, while recording the quota error in usage.
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .insert("RUNNER_TEST_AGY_MODE".into(), "proxy_auth_usage".into());
    core.usage
        .request_refresh(core.clone(), RefreshReason::Button);
    let (finished, runtime_changed) = wait_refresh(&mut rx);
    assert!(
        finished,
        "passing-preflight / failing-usage refresh did not finish"
    );
    assert!(
        runtime_changed,
        "SignInNeeded -> SignedIn must emit runtime/changed even when usage --json fails transiently"
    );
    assert_eq!(agy_sign_in(), RuntimeSignInStatus::SignedIn);
    assert_eq!(
        core.usage
            .snapshot()
            .get(crate::model::Runtime::Antigravity),
        None
    );
    assert_eq!(
        core.usage
            .snapshot()
            .error(crate::model::Runtime::Antigravity),
        Some(UnavailableReason::AntigravityNoAnswer)
    );

    // 3. Subsequent full signed-in usage reading keeps SignedIn and emits no redundant `runtime/changed`.
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .insert("RUNNER_TEST_AGY_MODE".into(), "ok".into());
    core.usage
        .request_refresh(core.clone(), RefreshReason::Button);
    let (finished, runtime_changed) = wait_refresh(&mut rx);
    assert!(finished, "signed-in refresh did not finish");
    assert!(
        !runtime_changed,
        "unchanged SignedIn status must not emit redundant runtime/changed"
    );
    assert_eq!(agy_sign_in(), RuntimeSignInStatus::SignedIn);
    assert!(core
        .usage
        .snapshot()
        .get(crate::model::Runtime::Antigravity)
        .is_some());

    // 4. Subsequent confirmed sign-out with LKG present transitions SignedIn -> SignInNeeded
    //    and emits `runtime/changed` while preserving LKG on the usage snapshot.
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .insert("RUNNER_TEST_AGY_MODE".into(), "signed_out".into());
    core.usage
        .request_refresh(core.clone(), RefreshReason::Button);
    let (finished, runtime_changed) = wait_refresh(&mut rx);
    assert!(finished, "post-LKG sign-out refresh did not finish");
    assert!(
        runtime_changed,
        "SignedIn -> SignInNeeded with LKG present must emit runtime/changed"
    );
    assert_eq!(agy_sign_in(), RuntimeSignInStatus::SignInNeeded);
    assert!(
        core.usage
            .snapshot()
            .get(crate::model::Runtime::Antigravity)
            .is_some(),
        "LKG reading must remain preserved on native Windows"
    );

    // 5. Transient preflight failure after confirmed sign-out with LKG present
    //    must keep SignInNeeded (never flipping back to SignedIn via LKG) and
    //    emit no `runtime/changed`.
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .insert("RUNNER_TEST_AGY_MODE".into(), "proxy_auth_preflight".into());
    core.usage
        .request_refresh(core.clone(), RefreshReason::Button);
    let (finished, runtime_changed) = wait_refresh(&mut rx);
    assert!(
        finished,
        "transient preflight after sign-out did not finish"
    );
    assert!(
        !runtime_changed,
        "transient preflight after confirmed sign-out must not emit runtime/changed"
    );
    assert_eq!(
        agy_sign_in(),
        RuntimeSignInStatus::SignInNeeded,
        "retained LKG must not undo confirmed SignInNeeded on transient failure"
    );
    assert!(
        core.usage
            .snapshot()
            .get(crate::model::Runtime::Antigravity)
            .is_some(),
        "LKG reading must stay visible for display"
    );

    // 6. Explicit Setup recheck hitting a transient failure also keeps
    //    SignInNeeded without falling back to old LKG.
    while rx.try_recv().is_ok() {}
    core.usage.mark_antigravity_sign_in_recheck();
    assert_eq!(
        agy_sign_in(),
        RuntimeSignInStatus::SignInNeeded,
        "explicit recheck must keep SignInNeeded while probing, not fall back to LKG"
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    while core.usage.antigravity_sign_in_active_threads() > 0 {
        assert!(Instant::now() < deadline, "recheck probe did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(agy_sign_in(), RuntimeSignInStatus::SignInNeeded);
    assert!(
        rx.try_recv().is_err(),
        "transient recheck after SignInNeeded must emit no spurious runtime/changed"
    );

    // 7. Real sign-in recovery transitions SignInNeeded -> SignedIn and emits `runtime/changed`.
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .insert("RUNNER_TEST_AGY_MODE".into(), "ok".into());
    core.usage
        .request_refresh(core.clone(), RefreshReason::Button);
    let (finished, runtime_changed) = wait_refresh(&mut rx);
    assert!(finished, "recovery refresh did not finish");
    assert!(
        runtime_changed,
        "SignInNeeded -> SignedIn recovery must emit runtime/changed"
    );
    assert_eq!(agy_sign_in(), RuntimeSignInStatus::SignedIn);
}

#[cfg(windows)]
#[test]
fn windows_unchecked_startup_sign_in_probe_resolves_credential_manager_without_running_usage() {
    use runner_core::protocol::runtime::RuntimeSignInStatus;
    use std::sync::Arc;
    use std::time::Instant;

    let scratch = tempfile::tempdir().unwrap();
    let user_home = scratch.path().join("home");
    std::fs::create_dir_all(&user_home).unwrap();
    let shim = write_windows_agy_shim(scratch.path(), false);
    let (env, log) = base_windows_probe_env(scratch.path(), &user_home, "ok");

    let mut core = crate::test_support::test_core_in(scratch.path().join("app-data"));
    core.usage = Arc::new(crate::usage::UsageService::default());
    // Usage checking is disabled for Antigravity (e.g. sidebar off & near-limit off),
    // with no LKG and no file-backed token (Credential Manager-only sign-in).
    core.usage
        .set_enabled(vec![crate::model::Runtime::Antigravity]);
    core.usage.set_checked(Vec::new());
    {
        let mut shell_env = core.runtime_shell_env.write().unwrap();
        *shell_env = env;
    }
    crate::db::set_runtime_override(
        &core.db,
        crate::model::Runtime::Antigravity.key(),
        Some(shim.to_str().unwrap()),
    )
    .unwrap();
    core.runtime_discovery.write().unwrap().checking = false;

    let agy_sign_in = || {
        crate::ops::runtime::runtime_status_list(&core)
            .unwrap()
            .runtimes
            .into_iter()
            .find(|r| r.name == crate::model::Runtime::Antigravity)
            .unwrap()
            .sign_in
    };
    let wait_runtime_changed =
        |rx: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>| {
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                match rx.try_recv() {
                    Ok(evt) if evt.name == "runtime/changed" => return true,
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
                }
            }
            false
        };

    // 1. Initial status call returns Unknown and starts a one-shot background
    //    `agy --version` + `agy login --status` probe (never `usage --json`).
    let mut rx = core.events.subscribe();
    assert_eq!(agy_sign_in(), RuntimeSignInStatus::Unknown);
    assert!(
        wait_runtime_changed(&mut rx),
        "unchecked startup sign-in probe must emit runtime/changed on Unknown -> SignedIn"
    );
    assert_eq!(agy_sign_in(), RuntimeSignInStatus::SignedIn);
    assert_eq!(
        core.usage
            .snapshot()
            .get(crate::model::Runtime::Antigravity),
        None
    );
    assert_eq!(
        core.usage
            .snapshot()
            .error(crate::model::Runtime::Antigravity),
        None
    );
    let records = read_probe_records(&log);
    assert_eq!(
        records
            .iter()
            .map(|r| r["args"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["--version", "login --status"],
        "startup sign-in fallback must never invoke usage --json"
    );

    // 2. Repeated status reads use the cache and do not re-spawn `agy`.
    assert_eq!(agy_sign_in(), RuntimeSignInStatus::SignedIn);
    assert_eq!(read_probe_records(&log).len(), 2);

    // 3. Explicit forced re-probe (`request_antigravity_sign_in_probe(..., true)`,
    //    as invoked by `runtime_refresh`) bypasses the cache and reflects sign-out.
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .insert("RUNNER_TEST_AGY_MODE".into(), "signed_out".into());
    core.usage.request_antigravity_sign_in_probe(
        core.clone(),
        shim.to_str().unwrap().to_owned(),
        true,
    );
    assert!(
        wait_runtime_changed(&mut rx),
        "forced re-probe must emit runtime/changed on SignedIn -> SignInNeeded"
    );
    assert_eq!(agy_sign_in(), RuntimeSignInStatus::SignInNeeded);
    let records = read_probe_records(&log);
    assert_eq!(
        records
            .iter()
            .map(|r| r["args"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["--version", "login --status", "--version", "login --status"]
    );

    // 4. After invalidation, a transient preflight failure is cached as Unknown
    //    without retrying on subsequent status reads.
    core.usage.invalidate_antigravity_sign_in();
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .insert("RUNNER_TEST_AGY_MODE".into(), "transient_preflight".into());
    assert_eq!(agy_sign_in(), RuntimeSignInStatus::Unknown);
    let deadline = Instant::now() + Duration::from_secs(15);
    while core
        .usage
        .antigravity_sign_in_cached(shim.to_str().unwrap())
        .is_none()
    {
        assert!(
            Instant::now() < deadline,
            "transient sign-in probe did not cache Unknown"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        core.usage
            .antigravity_sign_in_cached(shim.to_str().unwrap()),
        Some(RuntimeSignInStatus::Unknown)
    );
    let count_after_error = read_probe_records(&log).len();
    assert_eq!(count_after_error, 6);
    assert_eq!(agy_sign_in(), RuntimeSignInStatus::Unknown);
    assert_eq!(
        read_probe_records(&log).len(),
        count_after_error,
        "cached Unknown must prevent retry loops on repeated status reads"
    );
}

#[cfg(windows)]
#[test]
fn windows_recheck_survives_delayed_discovery_and_rejects_stale_in_flight_probes() {
    use runner_core::protocol::runtime::{RuntimeRowState, RuntimeSignInStatus};
    use runner_core::protocol::usage::RefreshReason;
    use std::sync::Arc;
    use std::time::Instant;

    let scratch = tempfile::tempdir().unwrap();
    let user_home = scratch.path().join("home");
    let bin_dir = scratch.path().join("bin");
    let run_a = scratch.path().join("run-a");
    let run_b = scratch.path().join("run-b");
    let run_c = scratch.path().join("run-c");
    for d in [&user_home, &bin_dir, &run_a, &run_b, &run_c] {
        std::fs::create_dir_all(d).unwrap();
    }
    // Genuine PATH-detected `agy.cmd` (not an override!) so `runtime_refresh`
    // transitions it through `Checking -> Detected`.
    let _agy_cmd = write_windows_agy_shim_named(&bin_dir, "agy.cmd", false);
    let (env_initial, log_initial) = base_windows_probe_env(&run_a, &user_home, "ok");

    let mut core = crate::test_support::test_core_in(scratch.path().join("app-data"));
    core.usage = Arc::new(crate::usage::UsageService::default());
    core.usage
        .set_enabled(vec![crate::model::Runtime::Antigravity]);
    core.usage.set_checked(Vec::new());
    crate::test_support::isolate_runtime_path(&core, Some(&bin_dir));
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .extend(env_initial.vars);

    let agy_entry = || {
        crate::ops::runtime::runtime_status_list(&core)
            .unwrap()
            .runtimes
            .into_iter()
            .find(|r| r.name == crate::model::Runtime::Antigravity)
            .unwrap()
    };
    fn wait_until(desc: &str, mut pred: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !pred() {
            assert!(Instant::now() < deadline, "timed out waiting for {desc}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let wait_runtime_changed =
        |rx: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>| {
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                match rx.try_recv() {
                    Ok(evt) if evt.name == "runtime/changed" => return true,
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
                }
            }
            false
        };

    // 1. Cold startup on PATH-detected `agy.cmd` resolves Unknown -> SignedIn.
    let mut rx = core.events.subscribe();
    let initial = agy_entry();
    assert_eq!(initial.state, RuntimeRowState::Detected);
    assert_eq!(initial.sign_in, RuntimeSignInStatus::Unknown);
    assert!(wait_runtime_changed(&mut rx));
    assert_eq!(agy_entry().sign_in, RuntimeSignInStatus::SignedIn);

    // 2. Explicit recheck while discovery is still `Checking` must preserve
    //    `recheck_pending` across intermediate status reads and run a forced
    //    `login --status` probe once discovery completes (`Checking -> Detected`).
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .insert("RUNNER_TEST_AGY_MODE".into(), "signed_out".into());
    core.runtime_discovery.write().unwrap().checking = true;
    core.usage.mark_antigravity_sign_in_recheck();
    let while_checking = agy_entry();
    assert_eq!(while_checking.state, RuntimeRowState::Checking);
    assert_eq!(while_checking.sign_in, RuntimeSignInStatus::Unknown);
    assert_eq!(
        read_probe_records(&log_initial).len(),
        2,
        "must not spawn probe while PATH discovery is Checking"
    );

    // Finish discovery -> next `runtime_status_list` consumes `recheck_pending`
    // and resolves the new `SignInNeeded` state.
    core.runtime_discovery.write().unwrap().checking = false;
    while rx.try_recv().is_ok() {}
    let after_discovery = agy_entry();
    assert_eq!(after_discovery.state, RuntimeRowState::Detected);
    assert!(wait_runtime_changed(&mut rx));
    assert_eq!(agy_entry().sign_in, RuntimeSignInStatus::SignInNeeded);

    // 3. Real `runtime_refresh(&core, &[])` on PATH-detected `agy.cmd` with
    //    metering off refreshes `SignInNeeded -> SignedIn` across async discovery.
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .insert("RUNNER_TEST_AGY_MODE".into(), "ok".into());
    while rx.try_recv().is_ok() {}
    let _ = crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
    wait_until(
        "real runtime_refresh discovery + forced sign-in probe",
        || {
            let entry = agy_entry();
            entry.state == RuntimeRowState::Detected
                && entry.sign_in == RuntimeSignInStatus::SignedIn
        },
    );
    wait_until("active probe threads settled", || {
        core.usage.antigravity_sign_in_active_threads() == 0
    });

    // 4. Invalidation while a slow standalone probe is in flight must NOT drop
    //    the replacement probe, and late completion of the slow probe must NOT
    //    overwrite the newer cached verdict.
    let gate_started = scratch.path().join("gate-a.started");
    let gate_release = scratch.path().join("gate-a.release");
    let gate_exited = scratch.path().join("gate-a.exited");
    let (mut env_slow, _) = base_windows_probe_env(&run_a, &user_home, "gated_signed_out");
    env_slow.vars.insert(
        "RUNNER_TEST_GATE_STARTED".into(),
        gate_started.to_string_lossy().into_owned(),
    );
    env_slow.vars.insert(
        "RUNNER_TEST_GATE_RELEASE".into(),
        gate_release.to_string_lossy().into_owned(),
    );
    env_slow.vars.insert(
        "RUNNER_TEST_GATE_EXITED".into(),
        gate_exited.to_string_lossy().into_owned(),
    );
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .extend(env_slow.vars);
    core.usage.invalidate_antigravity_sign_in();
    assert_eq!(agy_entry().sign_in, RuntimeSignInStatus::Unknown);
    wait_until("slow probe A started", || gate_started.exists());

    // While slow probe A is still blocked, invalidate and switch to fast probe B (`ok`).
    let (env_fast, _) = base_windows_probe_env(&run_b, &user_home, "ok");
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .extend(env_fast.vars);
    core.usage.invalidate_antigravity_sign_in();
    while rx.try_recv().is_ok() {}
    assert_eq!(agy_entry().sign_in, RuntimeSignInStatus::Unknown);
    assert!(
        wait_runtime_changed(&mut rx),
        "replacement probe B must not be dropped while slow probe A is still running"
    );
    assert_eq!(agy_entry().sign_in, RuntimeSignInStatus::SignedIn);

    // Release slow probe A and wait until its background thread fully completes;
    // its stale `SignInNeeded` verdict must be rejected.
    std::fs::write(&gate_release, "go").unwrap();
    wait_until("slow probe A exited", || gate_exited.exists());
    wait_until("all standalone probe threads exited", || {
        core.usage.antigravity_sign_in_active_threads() == 0
    });
    assert_eq!(
        agy_entry().sign_in,
        RuntimeSignInStatus::SignedIn,
        "stale slow probe A must not overwrite replacement probe B"
    );

    // 5. A standalone probe already running when a usage refresh starts must
    //    not overwrite the usage refresh's newer `SignedIn` verdict.
    let gate2_started = scratch.path().join("gate-c.started");
    let gate2_release = scratch.path().join("gate-c.release");
    let gate2_exited = scratch.path().join("gate-c.exited");
    let (mut env_slow2, _) = base_windows_probe_env(&run_a, &user_home, "gated_signed_out");
    env_slow2.vars.insert(
        "RUNNER_TEST_GATE_STARTED".into(),
        gate2_started.to_string_lossy().into_owned(),
    );
    env_slow2.vars.insert(
        "RUNNER_TEST_GATE_RELEASE".into(),
        gate2_release.to_string_lossy().into_owned(),
    );
    env_slow2.vars.insert(
        "RUNNER_TEST_GATE_EXITED".into(),
        gate2_exited.to_string_lossy().into_owned(),
    );
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .extend(env_slow2.vars);
    core.usage.invalidate_antigravity_sign_in();
    assert_eq!(agy_entry().sign_in, RuntimeSignInStatus::Unknown);
    wait_until("slow standalone probe started", || gate2_started.exists());

    // Now start a usage refresh with fast signed-in env (`run_c`) without
    // invalidating first — simulating a usage refresh overtaking an in-flight
    // standalone probe.
    let (env_usage, _) = base_windows_probe_env(&run_c, &user_home, "ok");
    core.runtime_shell_env
        .write()
        .unwrap()
        .vars
        .extend(env_usage.vars);
    core.usage
        .set_checked(vec![crate::model::Runtime::Antigravity]);
    core.usage
        .request_refresh(core.clone(), RefreshReason::Button);
    wait_until("usage refresh finished with SignedIn", || {
        !core.usage.snapshot().refreshing
            && core
                .usage
                .snapshot()
                .get(crate::model::Runtime::Antigravity)
                .is_some()
    });
    assert_eq!(agy_entry().sign_in, RuntimeSignInStatus::SignedIn);

    // Release slow standalone probe and wait until its thread fully finishes;
    // its older sequence must be rejected.
    std::fs::write(&gate2_release, "go").unwrap();
    wait_until("slow standalone probe exited", || gate2_exited.exists());
    wait_until("slow standalone probe thread exited", || {
        core.usage.antigravity_sign_in_active_threads() == 0
    });
    assert_eq!(
        agy_entry().sign_in,
        RuntimeSignInStatus::SignedIn,
        "older standalone probe must not overwrite newer usage refresh sign-in verdict"
    );

    // 6. Changing override A -> B while A's `UsageService::fetch` is already
    //    in flight must NOT suppress B's standalone probe and must NOT let A's
    //    superseded reading overwrite snapshot/LKG or sign-in for B.
    let shim_a = write_windows_agy_shim_named(scratch.path(), "agy-a.cmd", false);
    let shim_b = write_windows_agy_shim_named(scratch.path(), "agy-b.cmd", false);
    let run_d = scratch.path().join("run-d");
    let run_e = scratch.path().join("run-e");
    std::fs::create_dir_all(&run_d).unwrap();
    std::fs::create_dir_all(&run_e).unwrap();

    let mut core2 = crate::test_support::test_core_in(scratch.path().join("app-data-2"));
    core2.usage = Arc::new(crate::usage::UsageService::default());
    core2
        .usage
        .set_enabled(vec![crate::model::Runtime::Antigravity]);
    core2
        .usage
        .set_checked(vec![crate::model::Runtime::Antigravity]);
    crate::test_support::isolate_runtime_path(&core2, None);
    crate::db::set_runtime_override(
        &core2.db,
        crate::model::Runtime::Antigravity.key(),
        Some(shim_a.to_str().unwrap()),
    )
    .unwrap();

    let gate3_started = scratch.path().join("gate-d.started");
    let gate3_release = scratch.path().join("gate-d.release");
    let gate3_exited = scratch.path().join("gate-d.exited");
    let (mut env_a, _) = base_windows_probe_env(&run_d, &user_home, "gated_ok");
    env_a.vars.insert(
        "RUNNER_TEST_GATE_STARTED".into(),
        gate3_started.to_string_lossy().into_owned(),
    );
    env_a.vars.insert(
        "RUNNER_TEST_GATE_RELEASE".into(),
        gate3_release.to_string_lossy().into_owned(),
    );
    env_a.vars.insert(
        "RUNNER_TEST_GATE_EXITED".into(),
        gate3_exited.to_string_lossy().into_owned(),
    );
    core2
        .runtime_shell_env
        .write()
        .unwrap()
        .vars
        .extend(env_a.vars);

    // Start usage fetch on override A (which will return `Ok(windows)` + `SignedIn` when released).
    core2
        .usage
        .request_refresh(core2.clone(), RefreshReason::Button);
    wait_until("override A usage fetch started", || gate3_started.exists());

    // While A's usage fetch is in flight, switch override to B (signed out).
    let (env_b, _) = base_windows_probe_env(&run_e, &user_home, "signed_out");
    core2
        .runtime_shell_env
        .write()
        .unwrap()
        .vars
        .extend(env_b.vars);
    let mut rx2 = core2.events.subscribe();
    crate::ops::runtime::runtime_set_override(
        &core2,
        crate::model::Runtime::Antigravity,
        shim_b.to_str().unwrap(),
    )
    .unwrap();
    // B's standalone probe must NOT be suppressed by A's in-flight refresh.
    wait_until("override B standalone probe resolved SignInNeeded", || {
        let _ = rx2.try_recv();
        crate::ops::runtime::runtime_status_list(&core2)
            .unwrap()
            .runtimes
            .into_iter()
            .find(|r| r.name == crate::model::Runtime::Antigravity)
            .unwrap()
            .sign_in
            == RuntimeSignInStatus::SignInNeeded
    });

    // Now release A's superseded usage fetch; it must NOT publish A's quota/LKG
    // or overwrite B's `SignInNeeded` verdict.
    std::fs::write(&gate3_release, "go").unwrap();
    wait_until("override A usage fetch exited", || {
        gate3_exited.exists() && !core2.usage.snapshot().refreshing
    });
    assert_eq!(
        core2
            .usage
            .snapshot()
            .get(crate::model::Runtime::Antigravity),
        None,
        "superseded override A fetch must not publish quota for override B"
    );
    assert_eq!(
        crate::db::usage_lkg(&core2.db).unwrap(),
        None,
        "superseded override A fetch must not persist LKG"
    );
    assert_eq!(
        crate::ops::runtime::runtime_status_list(&core2)
            .unwrap()
            .runtimes
            .into_iter()
            .find(|r| r.name == crate::model::Runtime::Antigravity)
            .unwrap()
            .sign_in,
        RuntimeSignInStatus::SignInNeeded,
        "superseded override A fetch must not overwrite override B sign-in"
    );
}

#[cfg(windows)]
#[test]
fn windows_models_query_isolates_profile_hides_mcp_and_fails_closed() {
    use crate::runtime_status::models::Reason;
    use crate::session::process::wait_for_process_exit_until;
    use std::time::Instant;

    let scratch = tempfile::tempdir().unwrap();
    let user_home = scratch.path().join("home");
    let home_cli = user_home.join(".gemini").join("antigravity-cli");
    let home_cfg = user_home.join(".gemini").join("config");
    std::fs::create_dir_all(&home_cli).unwrap();
    std::fs::create_dir_all(&home_cfg).unwrap();
    let token = r#"{"token":{"access_token":"models-tok","refresh_token":"models-ref"}}"#;
    let token_path = home_cli.join("antigravity-oauth-token");
    std::fs::write(&token_path, token).unwrap();
    std::fs::write(home_cli.join("settings.json"), r#"{"keep":"models"}"#).unwrap();
    std::fs::write(
        home_cfg.join("mcp_config.json"),
        r#"{"mcpServers":{"blocked":{"command":"node"}}}"#,
    )
    .unwrap();

    let shim = write_windows_agy_shim(scratch.path(), false);
    let (env, log) = base_windows_probe_env(scratch.path(), &user_home, "ok");

    // 1. Native Windows `agy models` runs in the isolated disposable profile
    //    (hiding MCP and settings, hard-linking only file-backed auth, zero
    //    runtime log leakage into real `antigravity-cli`) and parses models.
    let catalog = crate::runtimes::antigravity::models::query(shim.to_str().unwrap(), &env)
        .expect("isolated native Windows agy models should succeed");
    assert_eq!(catalog.models.len(), 2);
    assert_eq!(catalog.models[0].value, "gemini-4-hydrogen");
    assert_eq!(catalog.models[1].value, "claude-opus-5-5");
    let records = read_probe_records(&log);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["args"], "models");
    assert_eq!(records[0]["has_console_window"], false);
    assert_eq!(records[0]["stdin_is_pipe"], true);
    assert_eq!(records[0]["stdin_eof"], true);
    assert_eq!(records[0]["disable_auto_update"], "true");
    assert_eq!(records[0]["noninteractive_headless"], "true");
    assert_eq!(records[0]["mcp_visible"], false);
    assert_eq!(records[0]["settings_visible"], false);
    assert_eq!(records[0]["token_contents"].as_str(), Some(token));
    assert!(!home_cli.join("cli.log").exists());

    // 2. Link failure fails closed as QueryFailed without spawning `agy`.
    let _ = std::fs::remove_file(&log);
    let link_err = cli_probe::run_windows_isolated_models_with_profile_builder(
        shim.to_str().unwrap(),
        &env,
        Duration::from_secs(15),
        |e| {
            cli_probe::WindowsProbeProfile::new_with_linker(e, |_, _| {
                Err(std::io::Error::other("simulated link error"))
            })
        },
    );
    assert_eq!(link_err, Err(Reason::QueryFailed));
    assert!(read_probe_records(&log).is_empty());

    // 3. Isolated test PATH guard blocks bare `agy` when missing from PATH.
    let mut isolated_env = env.clone();
    isolated_env.path = Some(scratch.path().join("empty-bin").display().to_string());
    isolated_env.vars.insert(
        crate::runtime_status::TEST_ISOLATE_PATH_ENV.into(),
        "1".into(),
    );
    assert_eq!(
        crate::runtimes::antigravity::models::query("agy", &isolated_env),
        Err(Reason::QueryFailed)
    );

    // 4. Timeout maps to Reason::Timeout and cleans up descendants via Job Object.
    let pid_file = scratch.path().join("models-timeout.pid");
    let (mut timeout_env, _) = base_windows_probe_env(scratch.path(), &user_home, "models_timeout");
    timeout_env.vars.insert(
        "RUNNER_TEST_DESCENDANT_PID_FILE".into(),
        pid_file.to_string_lossy().into_owned(),
    );
    let inherit_shim = write_windows_agy_shim_named(scratch.path(), "models-inherit.cmd", true);
    assert_eq!(
        run_windows_isolated_models(
            inherit_shim.to_str().unwrap(),
            &timeout_env,
            Duration::from_secs(3),
        ),
        Err(Reason::Timeout)
    );
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        wait_for_process_exit_until(pid, Instant::now() + Duration::from_secs(5)),
        "models timeout descendant {pid} survived"
    );

    // 5. Oversized continuous writer stops early with Reason::InvalidOutput
    //    well before the timeout and terminates its descendant via Job Object.
    let oversize_pid_file = scratch.path().join("models-oversize.pid");
    let (mut oversize_env, _) =
        base_windows_probe_env(scratch.path(), &user_home, "models_oversize");
    oversize_env.vars.insert(
        "RUNNER_TEST_DESCENDANT_PID_FILE".into(),
        oversize_pid_file.to_string_lossy().into_owned(),
    );
    let started = Instant::now();
    assert_eq!(
        cli_probe::run_windows_isolated_models_with_limit(
            inherit_shim.to_str().unwrap(),
            &oversize_env,
            Duration::from_secs(15),
            1024,
            cli_probe::WindowsProbeProfile::new,
        ),
        Err(Reason::InvalidOutput)
    );
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "oversized models writer must stop early rather than waiting for timeout: {:?}",
        started.elapsed()
    );
    let oversize_pid: i32 = std::fs::read_to_string(&oversize_pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        wait_for_process_exit_until(oversize_pid, Instant::now() + Duration::from_secs(5)),
        "oversized models descendant {oversize_pid} survived early stop"
    );

    // 6. Removing source token mid-flight fails closed as QueryFailed.
    let (mut del_env, _) =
        base_windows_probe_env(scratch.path(), &user_home, "models_delete_source");
    del_env.vars.insert(
        "RUNNER_TEST_SOURCE_TOKEN".into(),
        token_path.to_string_lossy().into_owned(),
    );
    assert_eq!(
        crate::runtimes::antigravity::models::query(shim.to_str().unwrap(), &del_env),
        Err(Reason::QueryFailed)
    );
}

#[test]
fn login_status_subcommand_selection_by_version() {
    assert!(!cli_probe::uses_login_status_subcommand(None));
    assert!(!cli_probe::uses_login_status_subcommand(Some("1.5.8")));
    assert!(!cli_probe::uses_login_status_subcommand(Some("1.5.27")));
    assert!(!cli_probe::uses_login_status_subcommand(Some(
        "1.5.28-rc.1"
    )));
    assert!(cli_probe::uses_login_status_subcommand(Some("1.5.28")));
    assert!(cli_probe::uses_login_status_subcommand(Some("1.6.0")));
    assert!(cli_probe::uses_login_status_subcommand(Some("1.6.1")));
}

#[test]
fn wsl_cli_probe_stage_guards_stop_without_waking_and_distinguish_confirmed_sign_out() {
    use std::cell::RefCell;
    use std::process::Command;

    const USAGE_OK: &[u8] = br#"{"command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0.88},{"window":"5h","remaining_fraction":0.96}]},{"name":"Claude and GPT models","buckets":[{"window":"weekly","remaining_fraction":1.0},{"window":"5h","remaining_fraction":1.0}]}]}},"status":"SUCCESS"}"#;

    let cmd_args = |cmd: &Command| -> (bool, Vec<String>) {
        let auth_check = cmd.get_envs().any(|(k, v)| {
            k == "AGY_CLI_CDE_AUTH_ACTION" && v.and_then(|s| s.to_str()) == Some("check")
        });
        let args = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        (auth_check, args)
    };
    let build = |auth_check: bool| {
        let mut cmd = Command::new("agy");
        if auth_check {
            cmd.env("AGY_CLI_CDE_AUTH_ACTION", "check");
        }
        cmd
    };

    // 1. Distro already stopped before stage 1 (`--version`): zero commands spawned.
    let calls = RefCell::new(Vec::new());
    let res = cli_probe::fetch_with_runner(
        build,
        Duration::from_secs(4),
        Duration::from_secs(15),
        cli_probe::ProbeMode::WslHybrid,
        || false,
        |cmd, _| {
            calls.borrow_mut().push(cmd_args(&cmd));
            unreachable!("stopped distro must not spawn any probe command");
        },
    );
    assert_eq!(res, Err(UnavailableReason::AntigravityNoAnswer));
    assert!(calls.borrow().is_empty());

    // 2. Distro stops after `--version` succeeds: never spawns `login --status` or `/usage`.
    let running = RefCell::new(true);
    let calls = RefCell::new(Vec::new());
    let res = cli_probe::fetch_with_runner(
        build,
        Duration::from_secs(4),
        Duration::from_secs(15),
        cli_probe::ProbeMode::WslHybrid,
        || *running.borrow(),
        |cmd, _| {
            let recorded = cmd_args(&cmd);
            calls.borrow_mut().push(recorded.clone());
            assert_eq!(recorded, (false, vec!["--version".into()]));
            *running.borrow_mut() = false;
            Ok(cli_probe::ProbeOutput {
                exit_code: Some(0),
                success: true,
                stdout: b"1.6.1\n".to_vec(),
                stderr: Vec::new(),
            })
        },
    );
    assert_eq!(res, Err(UnavailableReason::AntigravityNoAnswer));
    assert_eq!(
        calls.borrow().as_slice(),
        &[(false, vec!["--version".into()])]
    );

    // 3. Distro stops DURING `login --status` (exit 1): maps to AntigravityNoAnswer (preserves LKG), never spawns `/usage`.
    let running = RefCell::new(true);
    let calls = RefCell::new(Vec::new());
    let res = cli_probe::fetch_with_runner(
        build,
        Duration::from_secs(4),
        Duration::from_secs(15),
        cli_probe::ProbeMode::WslHybrid,
        || *running.borrow(),
        |cmd, _| {
            let recorded = cmd_args(&cmd);
            calls.borrow_mut().push(recorded.clone());
            match recorded.1.as_slice() {
                [arg] if arg == "--version" => Ok(cli_probe::ProbeOutput {
                    exit_code: Some(0),
                    success: true,
                    stdout: b"1.6.1\n".to_vec(),
                    stderr: Vec::new(),
                }),
                [a, b] if a == "login" && b == "--status" => {
                    *running.borrow_mut() = false;
                    Ok(cli_probe::ProbeOutput {
                        exit_code: Some(1),
                        success: false,
                        stdout: Vec::new(),
                        stderr: Vec::new(),
                    })
                }
                other => panic!("unexpected stage after auth failure: {other:?}"),
            }
        },
    );
    assert_eq!(res, Err(UnavailableReason::AntigravityNoAnswer));
    assert_eq!(
        calls.borrow().as_slice(),
        &[
            (false, vec!["--version".into()]),
            (false, vec!["login".into(), "--status".into()]),
        ]
    );

    // 4. Distro stays running DURING `login --status` (exit 1): confirmed SignIn, never spawns `/usage`.
    let calls = RefCell::new(Vec::new());
    let res = cli_probe::fetch_with_runner(
        build,
        Duration::from_secs(4),
        Duration::from_secs(15),
        cli_probe::ProbeMode::WslHybrid,
        || true,
        |cmd, _| {
            let recorded = cmd_args(&cmd);
            calls.borrow_mut().push(recorded.clone());
            match recorded.1.as_slice() {
                [arg] if arg == "--version" => Ok(cli_probe::ProbeOutput {
                    exit_code: Some(0),
                    success: true,
                    stdout: b"1.6.1\n".to_vec(),
                    stderr: Vec::new(),
                }),
                [a, b] if a == "login" && b == "--status" => Ok(cli_probe::ProbeOutput {
                    exit_code: Some(1),
                    success: false,
                    stdout: Vec::new(),
                    stderr: b"Error: not signed in; run 'agy login' to sign in\n".to_vec(),
                }),
                other => panic!("unexpected stage after confirmed sign-out: {other:?}"),
            }
        },
    );
    assert_eq!(res, Err(UnavailableReason::SignIn));
    assert_eq!(
        calls.borrow().as_slice(),
        &[
            (false, vec!["--version".into()]),
            (false, vec!["login".into(), "--status".into()]),
        ]
    );

    // 5. Distro stops AFTER `login --status` succeeds: never spawns `/usage`.
    let running = RefCell::new(true);
    let calls = RefCell::new(Vec::new());
    let res = cli_probe::fetch_with_runner(
        build,
        Duration::from_secs(4),
        Duration::from_secs(15),
        cli_probe::ProbeMode::WslHybrid,
        || *running.borrow(),
        |cmd, _| {
            let recorded = cmd_args(&cmd);
            calls.borrow_mut().push(recorded.clone());
            match recorded.1.as_slice() {
                [arg] if arg == "--version" => Ok(cli_probe::ProbeOutput {
                    exit_code: Some(0),
                    success: true,
                    stdout: b"1.6.1\n".to_vec(),
                    stderr: Vec::new(),
                }),
                [a, b] if a == "login" && b == "--status" => {
                    *running.borrow_mut() = false;
                    Ok(cli_probe::ProbeOutput {
                        exit_code: Some(0),
                        success: true,
                        stdout: b"Signed in as user@example.com.\n".to_vec(),
                        stderr: Vec::new(),
                    })
                }
                other => panic!("stopped distro must not spawn /usage: {other:?}"),
            }
        },
    );
    assert_eq!(res, Err(UnavailableReason::AntigravityNoAnswer));
    assert_eq!(
        calls.borrow().as_slice(),
        &[
            (false, vec!["--version".into()]),
            (false, vec!["login".into(), "--status".into()]),
        ]
    );

    // 6. Distro stops DURING `/usage` with sign-in text: maps to AntigravityNoAnswer (preserves LKG).
    let running = RefCell::new(true);
    let res = cli_probe::fetch_with_runner(
        build,
        Duration::from_secs(4),
        Duration::from_secs(15),
        cli_probe::ProbeMode::WslHybrid,
        || *running.borrow(),
        |cmd, _| match cmd_args(&cmd).1.as_slice() {
            [arg] if arg == "--version" => Ok(cli_probe::ProbeOutput {
                exit_code: Some(0),
                success: true,
                stdout: b"1.6.1\n".to_vec(),
                stderr: Vec::new(),
            }),
            [a, b] if a == "login" && b == "--status" => Ok(cli_probe::ProbeOutput {
                exit_code: Some(0),
                success: true,
                stdout: b"Signed in.\n".to_vec(),
                stderr: Vec::new(),
            }),
            _ => {
                *running.borrow_mut() = false;
                Ok(cli_probe::ProbeOutput {
                    exit_code: Some(1),
                    success: false,
                    stdout: Vec::new(),
                    stderr: b"Not authenticated; run agy login\n".to_vec(),
                })
            }
        },
    );
    assert_eq!(res, Err(UnavailableReason::AntigravityNoAnswer));

    // 7. Running WSL distro `login --status` exit 1 with empty output preserves
    //    existing WSL2 `SignIn` classification so stale WSL usage clears.
    let res = cli_probe::fetch_with_runner(
        build,
        Duration::from_secs(4),
        Duration::from_secs(15),
        cli_probe::ProbeMode::WslHybrid,
        || true,
        |cmd, _| match cmd_args(&cmd).1.as_slice() {
            [arg] if arg == "--version" => Ok(cli_probe::ProbeOutput {
                exit_code: Some(0),
                success: true,
                stdout: b"1.6.1\n".to_vec(),
                stderr: Vec::new(),
            }),
            [a, b] if a == "login" && b == "--status" => Ok(cli_probe::ProbeOutput {
                exit_code: Some(1),
                success: false,
                stdout: Vec::new(),
                stderr: Vec::new(),
            }),
            other => panic!("unexpected stage after WSL exit-1 preflight: {other:?}"),
        },
    );
    assert_eq!(res, Err(UnavailableReason::SignIn));

    // 8. Native Unix policy (`LegacyCde`) keeps bare CDE check even on 1.6.1.
    let calls = RefCell::new(Vec::new());
    let reading = cli_probe::fetch_with_runner(
        build,
        Duration::from_secs(4),
        Duration::from_secs(15),
        cli_probe::ProbeMode::LegacyCde,
        || true,
        |cmd, _| {
            let recorded = cmd_args(&cmd);
            calls.borrow_mut().push(recorded.clone());
            match recorded {
                (false, ref args) if args == &["--version"] => Ok(cli_probe::ProbeOutput {
                    exit_code: Some(0),
                    success: true,
                    stdout: b"1.6.1\n".to_vec(),
                    stderr: Vec::new(),
                }),
                (true, ref args) if args.is_empty() => Ok(cli_probe::ProbeOutput {
                    exit_code: Some(0),
                    success: true,
                    stdout: b"Already authenticated.\n".to_vec(),
                    stderr: Vec::new(),
                }),
                (false, ref args) if args == &["-p", "/usage", "--output-format", "json"] => {
                    Ok(cli_probe::ProbeOutput {
                        exit_code: Some(0),
                        success: true,
                        stdout: USAGE_OK.to_vec(),
                        stderr: Vec::new(),
                    })
                }
                other => panic!("native Unix path must not invoke login --status: {other:?}"),
            }
        },
    )
    .unwrap();
    assert_eq!(reading.windows.len(), 4);
    assert_eq!(
        calls.borrow().as_slice(),
        &[
            (false, vec!["--version".into()]),
            (true, vec![]),
            (
                false,
                vec![
                    "-p".into(),
                    "/usage".into(),
                    "--output-format".into(),
                    "json".into()
                ]
            ),
        ]
    );
}

#[cfg(windows)]
#[test]
fn wsl_cli_probe_uses_login_status_for_1_5_28_plus_and_legacy_cde_check_for_older() {
    use std::process::{Command, Stdio};

    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("invocations.log");
    let usage_json = dir.path().join("usage.json");
    std::fs::write(
        &usage_json,
        r#"{"command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0.88},{"window":"5h","remaining_fraction":0.96}]},{"name":"Claude and GPT models","buckets":[{"window":"weekly","remaining_fraction":1.0},{"window":"5h","remaining_fraction":1.0}]}]}},"status":"SUCCESS"}"#,
    )
    .unwrap();
    let script = dir.path().join("fake-agy.cmd");
    std::fs::write(
        &script,
        concat!(
            "@echo off\r\n",
            ">> \"%~dp0invocations.log\" echo auth=%AGY_CLI_CDE_AUTH_ACTION% args=%*\r\n",
            "if \"%~1\"==\"--version\" (\r\n",
            "  echo %TEST_VERSION%\r\n",
            "  exit /b 0\r\n",
            ")\r\n",
            "if \"%AGY_CLI_CDE_AUTH_ACTION%\"==\"check\" (\r\n",
            "  exit /b %TEST_CDE_EXIT%\r\n",
            ")\r\n",
            "if \"%~1\"==\"login\" if \"%~2\"==\"--status\" (\r\n",
            "  if \"%TEST_LOGIN_EXIT%\"==\"1\" >&2 echo Error: not signed in; run agy login\r\n",
            "  exit /b %TEST_LOGIN_EXIT%\r\n",
            ")\r\n",
            "if \"%~1\"==\"-p\" if \"%~2\"==\"/usage\" (\r\n",
            "  type \"%~dp0usage.json\"\r\n",
            "  echo.\r\n",
            "  exit /b 0\r\n",
            ")\r\n",
            "exit /b 99\r\n",
        ),
    )
    .unwrap();

    let run_case = |version: &str, cde_exit: &str, login_exit: &str| {
        let _ = std::fs::remove_file(&log);
        let script = script.clone();
        let version = version.to_owned();
        let cde_exit = cde_exit.to_owned();
        let login_exit = login_exit.to_owned();
        fetch_wsl(
            move |auth_check| {
                let mut cmd = Command::new("cmd.exe");
                cmd.arg("/c")
                    .arg(&script)
                    .env_remove("AGY_CLI_CDE_AUTH_ACTION")
                    .env("TEST_VERSION", &version)
                    .env("TEST_CDE_EXIT", &cde_exit)
                    .env("TEST_LOGIN_EXIT", &login_exit)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                if auth_check {
                    cmd.env("AGY_CLI_CDE_AUTH_ACTION", "check");
                }
                cmd
            },
            || true,
        )
    };

    // 1. 1.6.1 signed in (legacy CDE check would exit 1, `login --status` exits 0).
    let reading = run_case("1.6.1", "1", "0").unwrap();
    assert_eq!(reading.windows.len(), 4);
    assert_eq!(reading.windows[0].name, "Gemini Models · 5 hours used");
    assert_eq!(
        std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>(),
        [
            "auth= args=--version",
            "auth= args=login --status",
            "auth= args=-p /usage --output-format json",
        ]
    );

    // 2. 1.6.1 signed out (`login --status` exits 1 -> SignIn, never invokes `/usage`).
    assert_eq!(run_case("1.6.1", "0", "1"), Err(UnavailableReason::SignIn));
    assert_eq!(
        std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>(),
        ["auth= args=--version", "auth= args=login --status"]
    );

    // 3. 1.6.1 non-auth error (`login --status` exits 2 -> AntigravityNoAnswer, never invokes `/usage`).
    assert_eq!(
        run_case("1.6.1", "0", "2"),
        Err(UnavailableReason::AntigravityNoAnswer)
    );
    assert_eq!(
        std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>(),
        ["auth= args=--version", "auth= args=login --status"]
    );

    // 4. 1.5.27 legacy build uses bare `AGY_CLI_CDE_AUTH_ACTION=check`, never `login --status`.
    let legacy = run_case("1.5.27", "0", "99").unwrap();
    assert_eq!(legacy.windows.len(), 4);
    assert_eq!(
        std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>(),
        [
            "auth= args=--version",
            "auth=check args=",
            "auth= args=-p /usage --output-format json",
        ]
    );
}
