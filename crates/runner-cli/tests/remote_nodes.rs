use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use runner_core::app_paths::{normalize_checkout_path, same_checkout_path, IpcEndpoint};
use runner_core::daemon_process::NativePaths;
use runner_core::protocol::socket::{ConnectError, SocketTransport};
use runner_core::protocol::wire::Hello;
use runner_core::remote::{HostInfo, LanListenerStatus, RouteKind};
use serde_json::Value;

const ISOLATED_CHILD_ENV: &str = "RUNNER_REMOTE_NODES_ISOLATED_CHILD";
const EXPECTED_SANDBOX_HOME_ENV: &str = "RUNNER_REMOTE_NODES_SANDBOX_HOME";

fn apply_isolated_home_env(cmd: &mut Command, home: &Path) {
    cmd.env("HOME", home)
        .env("USERPROFILE", home)
        .env("APPDATA", home.join("AppData/Roaming"))
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("CODEX_HOME", home.join(".codex"))
        .env("CLAUDE_CONFIG_DIR", home.join(".claude"))
        .env("COPILOT_HOME", home.join(".copilot"))
        .env("OPENCODE_CONFIG_DIR", home.join(".config/opencode"))
        .env("PI_CODING_AGENT_DIR", home.join(".pi/agent"))
        .env("ANTIGRAVITY_GEMINI_DIR", home.join(".gemini/antigravity"))
        .env("GEMINI_CLI_HOME", home.join(".gemini"));
}

struct TestDaemonNode {
    _root: tempfile::TempDir,
    root_canon: PathBuf,
    home: PathBuf,
    endpoint: IpcEndpoint,
    mcp_endpoint: IpcEndpoint,
    cli_bin: PathBuf,
    path_env: String,
    core: runner_daemon::AppCore,
    _companion_core: Arc<runner_daemon::AppCore>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    server_task: Option<tokio::task::JoinHandle<()>>,
}

impl TestDaemonNode {
    async fn start(label: &str, host_name: &str) -> Self {
        Self::start_with_features(label, host_name, None).await
    }

    async fn start_with_features(
        label: &str,
        host_name: &str,
        features: Option<Vec<&'static str>>,
    ) -> Self {
        #[cfg(unix)]
        let root = tempfile::Builder::new()
            .prefix(&format!("1537-{label}-"))
            .tempdir_in("/tmp")
            .unwrap();
        #[cfg(windows)]
        let root = tempfile::Builder::new()
            .prefix(&format!("1537-{label}-"))
            .tempdir()
            .unwrap();
        let root_canon = root.path().canonicalize().unwrap();
        let bin = root_canon.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let source = PathBuf::from(env!("CARGO_BIN_EXE_runner-agent-cli"));
        let cli_bin = bin.join(runner_core::cli_install::AGENT_DEST_BIN_NAME);
        std::fs::hard_link(&source, &cli_bin)
            .or_else(|_| std::fs::copy(&source, &cli_bin).map(|_| ()))
            .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let stub = bin.join("codex");
            std::fs::write(&stub, "#!/bin/sh\nexec sleep 60\n").unwrap();
            let mut perms = std::fs::metadata(&stub).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&stub, perms).unwrap();
        }
        #[cfg(windows)]
        {
            let stub = bin.join("codex.cmd");
            std::fs::write(&stub, "@echo off\r\nping -n 61 127.0.0.1 >nul\r\n").unwrap();
        }

        let home = root_canon.join("home");
        std::fs::create_dir_all(&home).unwrap();
        #[cfg(target_os = "macos")]
        let app_data_dir = home.join("Library/Application Support/com.wycstudios.runner-dev");
        #[cfg(all(unix, not(target_os = "macos")))]
        let app_data_dir = home.join(".local/share/com.wycstudios.runner-dev");
        #[cfg(windows)]
        let app_data_dir = home.join("AppData/Roaming/com.wycstudios.runner-dev");
        std::fs::create_dir_all(&app_data_dir).unwrap();
        let paths = NativePaths {
            home_dir: Some(home.clone()),
            app_data_dir: app_data_dir.clone(),
            log_dir: root_canon.join("logs"),
        };

        let host_path = std::env::var("PATH").unwrap_or_default();
        let sep = if cfg!(windows) { ";" } else { ":" };
        let path_env = format!("{}{sep}{host_path}", bin.display());

        let mut core = runner_daemon::daemon::boot::boot_with_cli_setup(&paths, vec![]).unwrap();
        {
            let mut env_guard = core.runtime_shell_env.write().unwrap();
            env_guard.path = Some(path_env.clone());
            env_guard.vars.insert("PATH".into(), path_env.clone());
            env_guard
                .vars
                .insert("HOME".into(), home.display().to_string());
            env_guard
                .vars
                .insert("USERPROFILE".into(), home.display().to_string());
            env_guard.vars.insert(
                "APPDATA".into(),
                home.join("AppData/Roaming").display().to_string(),
            );
            env_guard.vars.insert(
                "LOCALAPPDATA".into(),
                home.join("AppData/Local").display().to_string(),
            );
            env_guard.vars.insert(
                "XDG_CONFIG_HOME".into(),
                home.join(".config").display().to_string(),
            );
            env_guard.vars.insert(
                "XDG_DATA_HOME".into(),
                home.join(".local/share").display().to_string(),
            );
            env_guard.vars.insert(
                "CODEX_HOME".into(),
                home.join(".codex").display().to_string(),
            );
            #[cfg(unix)]
            env_guard.vars.insert("SHELL".into(), "/bin/sh".into());
        }
        core.remote = runner_daemon::remote::spawn_loopback_for_test_with_features(
            app_data_dir.clone(),
            core.events.clone(),
            Some(host_name.to_owned()),
            features,
        );
        let companion_core = Arc::new(core.clone());
        core.remote
            .set_companion_core(Arc::new(runner_daemon::companion::core::DaemonCore::new(
                Arc::downgrade(&companion_core),
            )));

        #[cfg(unix)]
        let (endpoint, mcp_endpoint) = (
            IpcEndpoint(app_data_dir.join("runnerd.sock")),
            IpcEndpoint(app_data_dir.join("mcp.sock")),
        );
        #[cfg(windows)]
        let (endpoint, mcp_endpoint) = {
            let key = root.path().file_name().unwrap().to_string_lossy();
            (
                IpcEndpoint(PathBuf::from(format!(
                    r"\\.\pipe\runnerd-1537-{label}-{key}"
                ))),
                IpcEndpoint(PathBuf::from(format!(
                    r"\\.\pipe\runner-mcp-1537-{label}-{key}"
                ))),
            )
        };

        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
        let server_core = core.clone();
        let server_endpoint = endpoint.clone();
        let server_task = tokio::spawn(async move {
            let _ = runner_daemon::daemon::server::serve_for_bench(
                server_core,
                server_endpoint,
                shutdown_rx,
            )
            .await;
        });

        let wait_endpoint = endpoint.clone();
        tokio::task::spawn_blocking(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                match SocketTransport::connect(
                    &wait_endpoint,
                    Hello {
                        exe_sha256: String::new(),
                        client: "remote-nodes-test".into(),
                    },
                ) {
                    Ok(_) => break,
                    Err(ConnectError::NotRunning) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("test daemon failed to accept connections: {error}"),
                }
            }
        })
        .await
        .unwrap();

        Self {
            _root: root,
            root_canon,
            home,
            endpoint,
            mcp_endpoint,
            cli_bin,
            path_env,
            core,
            _companion_core: companion_core,
            shutdown_tx: Some(shutdown_tx),
            server_task: Some(server_task),
        }
    }

    async fn enable_loopback_lan(&self) {
        for _ in 0..10 {
            let port = {
                let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                probe.local_addr().unwrap().port()
            };
            let status = self.core.remote.set_lan(true, Some(port)).await.unwrap();
            match status.lan {
                LanListenerStatus::Listening {
                    ipv4, port: bound, ..
                } => {
                    assert_eq!(ipv4, "127.0.0.1");
                    assert_eq!(bound, port);
                    return;
                }
                LanListenerStatus::PortConflict { .. } => continue,
                other => panic!("unexpected loopback LAN listener status: {other:?}"),
            }
        }
        panic!("failed to bind loopback LAN listener after retries");
    }

    fn cli_with_stdin(
        &self,
        cwd: &Path,
        args: &[&str],
        inside_mission: Option<&Path>,
        stdin_bytes: Option<&[u8]>,
    ) -> Output {
        use std::io::Write as _;
        let mut cmd = Command::new(&self.cli_bin);
        apply_isolated_home_env(&mut cmd, &self.home);
        cmd.current_dir(cwd)
            .args(args)
            .env("PATH", &self.path_env)
            .env("NO_COLOR", "1")
            .env("SSH_CONNECTION", "test")
            .env("RUNNER_TEST_DAEMON_ENDPOINT", &self.endpoint.0)
            .env("RUNNER_TEST_MCP_ENDPOINT", &self.mcp_endpoint.0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if stdin_bytes.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        for var in [
            "RUNNER_CREW_ID",
            "RUNNER_MISSION_ID",
            "RUNNER_HANDLE",
            "RUNNER_EVENT_LOG",
            "RUNNER_SESSION_ID",
            "RUNNER_SESSION_CLI",
        ] {
            cmd.env_remove(var);
        }
        if let Some(event_log) = inside_mission {
            cmd.env("RUNNER_CREW_ID", "crew-local")
                .env("RUNNER_MISSION_ID", "01M00000000000000000000000")
                .env("RUNNER_HANDLE", "coder")
                .env("RUNNER_EVENT_LOG", event_log);
        }
        let mut child = cmd.spawn().unwrap();
        if let Some(bytes) = stdin_bytes {
            child.stdin.take().unwrap().write_all(bytes).unwrap();
        }
        child.wait_with_output().unwrap()
    }

    fn cli(&self, cwd: &Path, args: &[&str], inside_mission: Option<&Path>) -> Output {
        self.cli_with_stdin(cwd, args, inside_mission, None)
    }

    fn cli_ok(&self, cwd: &Path, args: &[&str]) -> String {
        let out = self.cli(cwd, args, None);
        assert!(
            out.status.success(),
            "runner {args:?} failed (code={:?}):\nstdout: {}\nstderr: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    async fn shutdown(mut self) {
        for session_id in self.core.sessions.live_session_ids() {
            let _ = runner_daemon::ops::session::session_stop(&self.core, &session_id);
        }
        self.core.remote.shutdown().await;
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.server_task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
        }
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Runner",
            "-c",
            "user.email=runner@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn remote_nodes_and_missions_end_to_end_over_encrypted_lan() {
    // On Windows non-debug builds, `runner_core::app_paths::daemon_endpoint` ignores
    // `RUNNER_TEST_DAEMON_ENDPOINT` and connects to the installed named pipe.
    if cfg!(all(windows, not(debug_assertions))) {
        return;
    }

    // Re-exec in a child process whose HOME / USERPROFILE / CODEX_HOME and other config
    // roots are isolated before either in-process `AppCore` daemon boots, so runtime trust
    // seeding (`codex_trust`) and config discovery never touch the user's real home.
    if std::env::var_os(ISOLATED_CHILD_ENV).is_none() {
        #[cfg(unix)]
        let sandbox_root = tempfile::Builder::new()
            .prefix("1537-sandbox-")
            .tempdir_in("/tmp")
            .unwrap();
        #[cfg(windows)]
        let sandbox_root = tempfile::Builder::new()
            .prefix("1537-sandbox-")
            .tempdir()
            .unwrap();
        let sandbox_home = sandbox_root.path().canonicalize().unwrap().join("home");
        for subdir in [
            "",
            ".config",
            ".config/opencode",
            ".local/share",
            ".local/state",
            ".cache",
            ".codex",
            ".claude",
            ".copilot",
            ".pi/agent",
            ".gemini/antigravity",
            "AppData/Roaming",
            "AppData/Local",
        ] {
            std::fs::create_dir_all(sandbox_home.join(subdir)).unwrap();
        }
        let exe = std::env::current_exe().unwrap();
        let mut cmd = Command::new(exe);
        cmd.args([
            "--exact",
            "remote_nodes_and_missions_end_to_end_over_encrypted_lan",
            "--nocapture",
        ])
        .env(ISOLATED_CHILD_ENV, "1")
        .env(EXPECTED_SANDBOX_HOME_ENV, &sandbox_home)
        .stdin(Stdio::null());
        apply_isolated_home_env(&mut cmd, &sandbox_home);
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "isolated remote_nodes child failed (code={:?}):\nstdout:\n{}\nstderr:\n{}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        return;
    }

    let expected_home = PathBuf::from(
        std::env::var_os(EXPECTED_SANDBOX_HOME_ENV)
            .expect("sandbox home env must be set in isolated child"),
    );
    let actual_home = runner_core::app_paths::home_dir()
        .expect("runner_core::app_paths::home_dir() must resolve in isolated child");
    assert!(
        same_checkout_path(&actual_home, &expected_home),
        "isolated child home_dir mismatch: actual={} expected={}",
        actual_home.display(),
        expected_home.display(),
    );

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let host = TestDaemonNode::start("host", "Studio Host").await;
        let client = TestDaemonNode::start("client", "Client Mac").await;

        // Seed host with a git repo, bound + pathless projects, roles, and a crew.
        let host_repo = host.root_canon.join("repo");
        std::fs::create_dir_all(&host_repo).unwrap();
        git(&host_repo, &["init", "-q", "-b", "main"]);
        git(&host_repo, &["config", "core.autocrlf", "false"]);
        std::fs::write(host_repo.join("README.md"), "hello remote\n").unwrap();
        git(&host_repo, &["add", "-A"]);
        git(&host_repo, &["commit", "-q", "-m", "init"]);

        host.cli_ok(&host_repo, &["project", "create", "Repo", "--path", "."]);
        host.cli_ok(&host_repo, &["project", "create", "Pathless"]);
        host.cli_ok(
            &host_repo,
            &["role", "create", "coder", "--runtime", "codex"],
        );
        host.cli_ok(
            &host_repo,
            &["role", "create", "reviewer", "--runtime", "codex"],
        );
        host.cli_ok(&host_repo, &["crew", "create", "Duo"]);
        host.cli_ok(&host_repo, &["crew", "add", "Duo", "coder", "--as", "impl"]);

        // Pair client -> host over encrypted direct LAN loopback using a real pairing link.
        host.enable_loopback_lan().await;
        let opened = host.core.remote.open_pairing_window().await.unwrap();
        assert!(opened.routes.contains(&RouteKind::Lan));
        let host_fp = opened.fingerprint.clone();
        let host_hex_prefix: String = host_fp
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .take(8)
            .collect();

        let paired = client.core.remote.pair_link(opened.link).await.unwrap();
        assert_eq!(paired.fingerprint, host_fp);

        // Wait until the client sees the paired host online over LAN.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let computers = client.core.remote.computers().await.unwrap();
            if computers
                .iter()
                .any(|c| c.fingerprint == host_fp && c.paired && c.online)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for paired host to come online: {computers:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let client_cwd = client.root_canon.clone();
        let expected_host_info = HostInfo::current();

        // 1. Node discovery: `node list`, `nodes`, `node -q`.
        let list_json: Value =
            serde_json::from_str(&client.cli_ok(&client_cwd, &["node", "list", "--json"])).unwrap();
        let nodes = list_json.as_array().unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0]["current"], true);
        assert_eq!(nodes[0]["name"], "Client Mac");
        assert_eq!(nodes[0]["platform"], expected_host_info.platform);
        assert_eq!(nodes[0]["arch"], expected_host_info.arch);
        assert_eq!(nodes[1]["current"], false);
        assert_eq!(nodes[1]["id"], host_fp);
        assert_eq!(nodes[1]["name"], "Studio Host");
        assert_eq!(nodes[1]["online"], true);
        assert_eq!(nodes[1]["active_route"], "lan");

        let nodes_alias = client.cli_ok(&client_cwd, &["nodes"]);
        assert!(
            nodes_alias.contains("Client Mac (current)"),
            "{nodes_alias}"
        );
        assert!(nodes_alias.contains("Studio Host"), "{nodes_alias}");
        assert!(nodes_alias.contains("LAN"), "{nodes_alias}");

        let quiet_nodes = client.cli_ok(&client_cwd, &["node", "-q"]);
        let quiet_lines: Vec<&str> = quiet_nodes.lines().collect();
        assert_eq!(quiet_lines.len(), 2);
        assert_eq!(quiet_lines[1], host_fp);

        // 2. Node inspect: `node show local` and `node show <remote>` (by name & hex prefix).
        let show_local: Value =
            serde_json::from_str(&client.cli_ok(&client_cwd, &["node", "show", "local", "--json"]))
                .unwrap();
        assert_eq!(show_local["node"]["current"], true);
        assert_eq!(show_local["node"]["name"], "Client Mac");

        let show_remote: Value = serde_json::from_str(
            &client.cli_ok(&client_cwd, &["node", "show", "Studio Host", "--json"]),
        )
        .unwrap();
        assert_eq!(show_remote["node"]["id"], host_fp);
        assert_eq!(show_remote["node"]["current"], false);
        assert!(show_remote["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "Repo"));
        assert!(show_remote["crews"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "Duo"));
        assert!(show_remote["roles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["handle"] == "reviewer"));
        assert!(!show_remote["runtimes"].as_array().unwrap().is_empty());

        let show_prefix_q = client
            .cli_ok(&client_cwd, &["node", "show", &host_hex_prefix, "-q"])
            .trim()
            .to_owned();
        assert_eq!(show_prefix_q, host_fp);

        // 3. Local passthrough via `--node local` and `--node <current-name>`.
        for target in ["local", "Client Mac"] {
            let local_missions: Value = serde_json::from_str(&client.cli_ok(
                &client_cwd,
                &["--node", target, "mission", "list", "--json"],
            ))
            .unwrap();
            assert_eq!(local_missions, Value::Array(vec![]));
            let local_sessions: Value = serde_json::from_str(&client.cli_ok(
                &client_cwd,
                &["--node", target, "session", "list", "--json"],
            ))
            .unwrap();
            assert_eq!(local_sessions, Value::Array(vec![]));
        }

        // 4. Remote crew mission start (`--node` before subcommand).
        let crew_started: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "start",
                "--crew",
                "Duo",
                "--project",
                "Repo",
                "--title",
                "Remote Crew Mission",
                "--goal",
                "Ship remote crew work",
                "--json",
            ],
        ))
        .unwrap();
        let crew_mission_id = crew_started["mission"]["id"].as_str().unwrap().to_owned();
        let crew_prefix = &crew_mission_id[..10];
        assert_eq!(crew_started["node"], host_fp);
        assert_eq!(crew_started["mission"]["crew_name"], "Duo");
        assert!(same_checkout_path(
            Path::new(crew_started["mission"]["cwd"].as_str().unwrap()),
            &normalize_checkout_path(&host_repo),
        ));

        // 5. Remote crewless + worktree mission start (`--node` after subcommand, hex prefix).
        let wt_started: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "mission",
                "start",
                "--node",
                &host_hex_prefix,
                "--project",
                "Repo",
                "--title",
                "Remote Crewless WT",
                "--goal",
                "Work in remote worktree",
                "--worktree",
                "feat/remote-wt",
                "--base",
                "main",
                "--json",
            ],
        ))
        .unwrap();
        let wt_mission_id = wt_started["mission"]["id"].as_str().unwrap().to_owned();
        let wt_prefix = &wt_mission_id[..10];
        assert_eq!(wt_started["mission"]["crew_id"], Value::Null);
        let expected_host_wt = normalize_checkout_path(&host_repo)
            .join(".worktrees")
            .join("feat-remote-wt");
        assert!(expected_host_wt.is_dir(), "host worktree must exist");
        assert!(
            !client_cwd.join(".worktrees").exists(),
            "client cwd must remain untouched"
        );
        assert!(same_checkout_path(
            Path::new(wt_started["mission"]["cwd"].as_str().unwrap()),
            &expected_host_wt,
        ));

        // 6. Remote `mission list` (all and `--crew Duo`).
        let all_remote: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &["--node", "Studio Host", "mission", "list", "--json"],
        ))
        .unwrap();
        assert_eq!(all_remote.as_array().unwrap().len(), 2);

        let duo_only: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "list",
                "--crew",
                "Duo",
                "--json",
            ],
        ))
        .unwrap();
        let duo_rows = duo_only.as_array().unwrap();
        assert_eq!(duo_rows.len(), 1);
        assert_eq!(duo_rows[0]["id"], crew_mission_id);

        // 7. Remote `mission show <prefix>` (including FeedPage goal).
        // Rename the saved `Duo` `impl` slot and re-add `reviewer` as `impl`: existing
        // mission members must never inherit a different role from the mutated saved crew.
        host.cli_ok(
            &host_repo,
            &["crew", "set", "Duo", "impl", "--as", "impl-old"],
        );
        host.cli_ok(
            &host_repo,
            &["crew", "add", "Duo", "reviewer", "--as", "impl"],
        );

        let shown: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "show",
                crew_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(shown["mission"]["id"], crew_mission_id);
        assert_eq!(shown["mission"]["goal_override"], "Ship remote crew work");
        assert_eq!(shown["crew"]["name"], "Duo");
        assert_eq!(shown["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(shown["sessions"][0]["mission_id"], crew_mission_id);
        assert_eq!(shown["sessions"][0]["handle"], "impl");
        assert_eq!(shown["sessions"][0]["role_handle"], Value::Null);
        let crew_session_obj = shown["sessions"][0].as_object().unwrap();
        assert!(crew_session_obj.contains_key("agent_model"));
        assert!(crew_session_obj.contains_key("agent_effort"));
        assert!(!crew_session_obj.contains_key("model"));
        assert!(!crew_session_obj.contains_key("effort"));

        let shown_crew_human = client.cli_ok(
            &client_cwd,
            &["--node", "Studio Host", "mission", "show", crew_prefix],
        );
        assert!(
            shown_crew_human.contains("impl    -"),
            "expected `-` when overview omits role_handle, got:\n{shown_crew_human}"
        );
        assert!(
            !shown_crew_human.contains("impl    reviewer"),
            "must not infer role from mutated current crew catalog:\n{shown_crew_human}"
        );

        // 8. Remote `mission add-role`, `mission show` (with differing handle/role), and `mission remove-role`.
        let added: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "add-role",
                wt_prefix,
                "reviewer",
                "--handle",
                "rev",
                "--task",
                "Review the remote diff",
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(added["mission_id"], wt_mission_id);
        assert_eq!(added["handle"], "rev");
        assert!(added["session_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty()));

        let shown_wt: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "show",
                wt_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(shown_wt["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(shown_wt["sessions"][0]["mission_id"], wt_mission_id);
        assert_eq!(shown_wt["sessions"][0]["handle"], "rev");
        // Real daemon overview omits `role_handle` for mission members; do not fabricate `handle` as role.
        assert_eq!(shown_wt["sessions"][0]["role_handle"], Value::Null);
        let wt_session_obj = shown_wt["sessions"][0].as_object().unwrap();
        assert!(wt_session_obj.contains_key("agent_model"));
        assert!(wt_session_obj.contains_key("agent_effort"));

        let shown_wt_human = client.cli_ok(
            &client_cwd,
            &["--node", "Studio Host", "mission", "show", wt_prefix],
        );
        assert!(
            shown_wt_human.contains("rev     -"),
            "expected `-` for unknown role on ad-hoc member, got:\n{shown_wt_human}"
        );
        assert!(
            !shown_wt_human.contains("rev     rev"),
            "must not fabricate handle as role:\n{shown_wt_human}"
        );

        let removed: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "remove-role",
                wt_prefix,
                "rev",
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(removed["mission_id"], wt_mission_id);
        assert_eq!(removed["handle"], "rev");

        // 8b. Remote `mission link` / relink / cross-project refusal / `mission unlink` over real LAN companion channel.
        let chat_a: Value = serde_json::from_str(&host.cli_ok(
            &host_repo,
            &["session", "start", "coder", "--project", "Repo", "--json"],
        ))
        .unwrap();
        let chat_a_id = chat_a["session_id"].as_str().unwrap().to_owned();
        let chat_a_prefix = &chat_a_id[..10];

        let chat_b: Value = serde_json::from_str(&host.cli_ok(
            &host_repo,
            &["session", "start", "coder", "--project", "Repo", "--json"],
        ))
        .unwrap();
        let chat_b_id = chat_b["session_id"].as_str().unwrap().to_owned();
        let chat_b_prefix = &chat_b_id[..10];

        let chat_other: Value = serde_json::from_str(&host.cli_ok(
            &host_repo,
            &[
                "session",
                "start",
                "coder",
                "--project",
                "Pathless",
                "--cwd",
                ".",
                "--json",
            ],
        ))
        .unwrap();
        let chat_other_id = chat_other["session_id"].as_str().unwrap().to_owned();
        let chat_other_prefix = &chat_other_id[..10];

        let stored_linked_chat = |mission_id: &str| {
            let conn = host.core.db.get().unwrap();
            runner_daemon::ops::mission::get(&conn, mission_id)
                .unwrap()
                .linked_chat
        };

        // Link to first chat in same project (`--node` before subcommand, `--json`).
        let linked_a: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "link",
                crew_prefix,
                "--chat",
                chat_a_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(linked_a["node"], host_fp);
        assert_eq!(linked_a["id"], crew_mission_id);
        assert_eq!(linked_a["title"], "Remote Crew Mission");
        assert_eq!(linked_a["linked_chat"]["session_id"], chat_a_id);
        assert_eq!(linked_a["linked_chat"]["archived"], false);
        assert_eq!(linked_a["linked_chat"]["reports"], true);
        let stored_a = stored_linked_chat(&crew_mission_id).expect("linked to chat_a");
        assert_eq!(stored_a.session_id, chat_a_id);
        assert!(stored_a.reports);
        let show_after_a: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "show",
                crew_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(
            show_after_a["mission"]["linked_chat"],
            linked_a["linked_chat"]
        );

        // Reject cross-project chat with exit 1 and preserve existing link to chat_a.
        let cross_out = client.cli(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "link",
                crew_prefix,
                "--chat",
                chat_other_prefix,
            ],
            None,
        );
        assert_eq!(
            cross_out.status.code(),
            Some(1),
            "cross-project link must exit 1; stdout={} stderr={}",
            String::from_utf8_lossy(&cross_out.stdout),
            String::from_utf8_lossy(&cross_out.stderr),
        );
        assert_eq!(
            stored_linked_chat(&crew_mission_id)
                .map(|c| c.session_id)
                .as_deref(),
            Some(chat_a_id.as_str()),
            "refused cross-project link must preserve existing link"
        );

        // Relink to second chat in same project (`--node` after subcommand, human output).
        let relink_human = client.cli_ok(
            &client_cwd,
            &[
                "mission",
                "link",
                crew_prefix,
                "--chat",
                chat_b_prefix,
                "--node",
                &host_hex_prefix,
            ],
        );
        assert!(relink_human.contains(&crew_mission_id), "{relink_human}");
        assert!(relink_human.contains(&chat_b_id), "{relink_human}");
        assert!(relink_human.contains("reports on"), "{relink_human}");
        let stored_b = stored_linked_chat(&crew_mission_id).expect("relinked to chat_b");
        assert_eq!(stored_b.session_id, chat_b_id);
        assert!(stored_b.reports);

        // Same-chat link with `-q` prints only the full mission ID and keeps chat_b linked.
        let same_q = client
            .cli_ok(
                &client_cwd,
                &[
                    "--node",
                    "Studio Host",
                    "mission",
                    "link",
                    crew_prefix,
                    "--chat",
                    chat_b_prefix,
                    "-q",
                ],
            )
            .trim()
            .to_owned();
        assert_eq!(same_q, crew_mission_id);
        assert_eq!(
            stored_linked_chat(&crew_mission_id).map(|c| (c.session_id, c.reports)),
            Some((chat_b_id.clone(), true))
        );

        // Unlink clears the stored link while keeping the mission running and unarchived.
        let unlinked: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "unlink",
                crew_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(unlinked["node"], host_fp);
        assert_eq!(unlinked["id"], crew_mission_id);
        assert_eq!(unlinked["linked_chat"], Value::Null);
        assert_eq!(stored_linked_chat(&crew_mission_id), None);
        let show_after_unlink: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "show",
                crew_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(show_after_unlink["mission"]["linked_chat"], Value::Null);
        assert_eq!(show_after_unlink["mission"]["status"], "running");

        // 8c. Remote `session` start, discovery, show, rename, pin/unpin, stop/resume, member restart,
        //     shell close, and archive [--with-missions] over real encrypted LAN companion channel.
        let client_prompt_file = client.root_canon.join("client-only-prompt.txt");
        let secret_prompt = "REMOTE-PROMPT-FROM-CLIENT-ONLY-FILE-1807";
        std::fs::write(&client_prompt_file, secret_prompt).unwrap();
        let host_only_dir = host.root_canon.join("host-only-shell-dir");
        std::fs::create_dir_all(&host_only_dir).unwrap();

        let started_chat_raw = client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "start",
                "coder",
                "--project",
                "Repo",
                "--prompt-file",
                client_prompt_file.to_str().unwrap(),
                "--json",
            ],
        );
        assert!(
            !started_chat_raw.contains(secret_prompt),
            "prompt must never echo in start output"
        );
        let started_chat: Value = serde_json::from_str(&started_chat_raw).unwrap();
        let remote_chat_id = started_chat["session_id"].as_str().unwrap().to_owned();
        let remote_chat_prefix = &remote_chat_id[..10];
        let remote_chat_tab_id = started_chat["tab_id"].as_str().unwrap().to_owned();
        assert_eq!(started_chat["node"], host_fp);
        assert_eq!(started_chat["kind"], "chat");
        assert!(started_chat["pane_id"].as_str().is_some());
        assert!(same_checkout_path(
            Path::new(started_chat["cwd"].as_str().unwrap()),
            &normalize_checkout_path(&host_repo),
        ));

        // Start a standalone shell in a host-only directory (Recents, no project).
        let started_shell: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "session",
                "start",
                "--shell",
                "--cwd",
                host_only_dir.to_str().unwrap(),
                "--node",
                &host_hex_prefix,
                "--json",
            ],
        ))
        .unwrap();
        let remote_shell_id = started_shell["session_id"].as_str().unwrap().to_owned();
        let remote_shell_prefix = &remote_shell_id[..10];
        let remote_shell_tab_id = started_shell["tab_id"].as_str().unwrap().to_owned();
        assert_eq!(started_shell["kind"], "shell");
        assert_eq!(started_shell["project_id"], Value::Null);
        assert!(started_shell["pane_id"].as_str().is_some());

        // Host-only effect check: client daemon has ZERO sessions or tabs created.
        let client_local_after_start: Value =
            serde_json::from_str(&client.cli_ok(&client_cwd, &["session", "list", "--json"]))
                .unwrap();
        assert_eq!(client_local_after_start, Value::Array(vec![]));

        // Discover the remote chat via `session list`, inspect via `session show`, and link crew mission.
        let repo_chats: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "list",
                "--kind",
                "chat",
                "--project",
                "Repo",
                "--json",
            ],
        ))
        .unwrap();
        assert!(repo_chats
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["session_id"] == remote_chat_id && row["tab_id"] == remote_chat_tab_id));

        let by_shell_tab: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "list",
                "--tab",
                &remote_shell_tab_id,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(by_shell_tab.as_array().unwrap().len(), 1);
        assert_eq!(by_shell_tab[0]["session_id"], remote_shell_id);

        let show_remote_chat_human = client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "show",
                remote_chat_prefix,
            ],
        );
        assert!(
            show_remote_chat_human.contains("HOST")
                && show_remote_chat_human.contains("Studio Host"),
            "{show_remote_chat_human}"
        );
        let show_remote_chat: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "show",
                remote_chat_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(show_remote_chat["node"], host_fp);
        assert_eq!(show_remote_chat["session_id"], remote_chat_id);
        assert_eq!(show_remote_chat["project_name"], "Repo");
        assert_eq!(show_remote_chat["tab_id"], remote_chat_tab_id);
        assert!(show_remote_chat.get("agent_session_key").is_none());

        // Rename, pin, unpin, stop, and resume the remote direct chat.
        let renamed: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "rename",
                remote_chat_prefix,
                "Remote Operator Chat",
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(renamed["session_id"], remote_chat_id);
        assert_eq!(renamed["title"], "Remote Operator Chat");

        let pinned: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "pin",
                remote_chat_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(pinned["pinned"], true);
        let shown_pinned: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "show",
                remote_chat_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(shown_pinned["title"], "Remote Operator Chat");
        assert_eq!(shown_pinned["pinned"], true);

        let unpinned: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "unpin",
                remote_chat_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(unpinned["pinned"], false);

        let stopped_chat: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "stop",
                remote_chat_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(stopped_chat["session_id"], remote_chat_id);

        let resumed_chat: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "resume",
                remote_chat_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(resumed_chat["session_id"], remote_chat_id);

        // Close the remote standalone shell via `session stop` and verify it disappears.
        let closed_shell: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "stop",
                remote_shell_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(closed_shell["session_id"], remote_shell_id);
        let list_after_shell_close: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &["--node", "Studio Host", "session", "list", "--json"],
        ))
        .unwrap();
        assert!(!list_after_shell_close
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["session_id"] == remote_shell_id));

        // Restart the crew mission's member session remotely.
        let crew_members: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "list",
                "--mission",
                crew_prefix,
                "--kind",
                "member",
                "--json",
            ],
        ))
        .unwrap();
        let member_id = crew_members[0]["session_id"].as_str().unwrap().to_owned();
        let member_prefix = &member_id[..10];
        let restarted_member: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "restart",
                member_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(restarted_member["session_id"], member_id);

        // Archive chat_a alone, then link a fresh mission to remote_chat_id and archive --with-missions.
        let arch_alone: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "archive",
                chat_a_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(arch_alone["session_id"], chat_a_id);
        assert!(arch_alone.get("archived_mission_ids").is_none());

        let linked_temp_mission: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "start",
                "--project",
                "Repo",
                "--title",
                "Linked For Archive",
                "--json",
            ],
        ))
        .unwrap();
        let linked_temp_id = linked_temp_mission["mission"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "link",
                &linked_temp_id,
                "--chat",
                &remote_chat_id,
            ],
        );
        let arch_with: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "session",
                "archive",
                remote_chat_prefix,
                "--with-missions",
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(arch_with["session_id"], remote_chat_id);
        assert_eq!(
            arch_with["archived_mission_ids"],
            serde_json::json!([linked_temp_id])
        );
        // Unrelated missions and worktrees remain intact!
        assert!(expected_host_wt.is_dir());

        // 8d. Remote mission feed, question lifecycle, and mission organization (#1806).
        // Seed a local mission on client to verify target isolation across every remote action.
        client.cli_ok(
            &client_cwd,
            &["role", "create", "coder", "--runtime", "codex"],
        );
        client.cli_ok(&client_cwd, &["crew", "create", "LocalCrew"]);
        client.cli_ok(&client_cwd, &["crew", "add", "LocalCrew", "coder"]);
        let local_started: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "mission",
                "start",
                "--crew",
                "LocalCrew",
                "--title",
                "Client Local Mission",
                "--cwd",
                client_cwd.to_str().unwrap(),
                "--json",
            ],
        ))
        .unwrap();
        let local_mission_id = local_started["mission"]["id"].as_str().unwrap().to_owned();

        // Seed host mission feed events: message with attachment, routine status, failed status,
        // inbox_read, and two asks from `impl`.
        let host_attachment = host.root_canon.join("private-host-report.txt");
        std::fs::write(&host_attachment, "host attachment contents").unwrap();
        let host_mission_row = {
            let conn = host.core.db.get().unwrap();
            runner_daemon::ops::mission::get(&conn, &crew_mission_id).unwrap()
        };
        let host_mission_dir = runner_core::event_log::mission_dir(
            &host.core.app_data_dir,
            host_mission_row.crew_id.as_deref(),
            &crew_mission_id,
        );
        let host_log = runner_core::event_log::EventLog::open(&host_mission_dir).unwrap();
        host_log
            .append(runner_core::model::EventDraft {
                crew_id: host_mission_row.crew_id.clone(),
                mission_id: crew_mission_id.clone(),
                kind: runner_core::model::EventKind::Message,
                from: "impl".into(),
                to: runner_core::Recipients::new(vec!["human".into()]),
                signal_type: None,
                payload: serde_json::json!({
                    "text": "Host report ready",
                    "attachments": [{
                        "kind": "file",
                        "name": "private-host-report.txt",
                        "path": host_attachment.to_string_lossy(),
                        "bytes": 24,
                    }],
                }),
            })
            .unwrap();
        host_log
            .append(runner_core::model::EventDraft::signal(
                host_mission_row.crew_id.as_deref(),
                &crew_mission_id,
                "impl",
                runner_core::SignalKind::SessionStatus,
                serde_json::json!({"state": "busy", "status": {"lifecycle": "running"}}),
            ))
            .unwrap();
        host_log
            .append(runner_core::model::EventDraft::signal(
                host_mission_row.crew_id.as_deref(),
                &crew_mission_id,
                "impl",
                runner_core::SignalKind::SessionStatus,
                serde_json::json!({"state": "idle", "status": {"lifecycle": "error"}}),
            ))
            .unwrap();
        host_log
            .append(runner_core::model::EventDraft::signal(
                host_mission_row.crew_id.as_deref(),
                &crew_mission_id,
                "impl",
                runner_core::SignalKind::InboxRead,
                serde_json::json!({"through_id": "01DUMMY"}),
            ))
            .unwrap();
        let ask1 = runner_daemon::ops::mission::mission_signal_impl(
            &host.core,
            runner_core::protocol::PostSignalInput {
                mission_id: crew_mission_id.clone(),
                from: Some("impl".into()),
                signal_type: runner_core::SignalKind::Ask.as_str().into(),
                payload: serde_json::json!({
                    "prompt": "Approve remote release?",
                    "choices": ["yes", "no"],
                }),
            },
        )
        .await
        .unwrap();
        let ask1_id = ask1.id.clone();

        // Feed checks: plain text hides routine status and inbox_read, retains failed status + attachment summary without host path, omits next_offset.
        let plain_feed_text = client.cli_ok(
            &client_cwd,
            &["--node", "Studio Host", "mission", "feed", crew_prefix],
        );
        assert!(
            plain_feed_text.contains("Host report ready [1 attachment]"),
            "{plain_feed_text}"
        );
        assert!(
            plain_feed_text.contains("Approve remote release?"),
            "{plain_feed_text}"
        );
        assert!(
            plain_feed_text.contains("session_status"),
            "failed session_status must stay visible:\n{plain_feed_text}"
        );
        assert!(
            !plain_feed_text.contains("inbox_read"),
            "inbox_read must stay hidden in plain output:\n{plain_feed_text}"
        );
        assert!(
            !plain_feed_text.contains("next_offset"),
            "unavailable log offset must be omitted:\n{plain_feed_text}"
        );
        assert!(
            !plain_feed_text.contains("private-host-report.txt")
                && !plain_feed_text.contains(&host_attachment.to_string_lossy().to_string()),
            "private attachment path/filename must not leak in plain feed:\n{plain_feed_text}"
        );

        let ask_only_json: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "feed",
                crew_prefix,
                "--types",
                "ask",
                "--from",
                "impl",
                "--json",
            ],
        ))
        .unwrap();
        assert!(ask_only_json.get("next_offset").is_none());
        let ask_events = ask_only_json["events"].as_array().unwrap();
        assert_eq!(ask_events.len(), 1);
        assert_eq!(ask_events[0]["event"]["id"], ask1_id);
        assert_eq!(
            ask_events[0]["event"]["payload"]["prompt"],
            "Approve remote release?"
        );

        let all_feed_json: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "feed",
                crew_prefix,
                "--all",
                "--json",
            ],
        ))
        .unwrap();
        let all_events = all_feed_json["events"].as_array().unwrap();
        assert!(all_events
            .iter()
            .any(|e| e["event"]["type"] == "inbox_read"));
        let msg_ev = all_events
            .iter()
            .find(|e| e["event"]["payload"]["text"] == "Host report ready")
            .unwrap();
        assert_eq!(
            msg_ev["event"]["payload"]["attachments"][0]["name"],
            "private-host-report.txt"
        );
        assert!(msg_ev["event"]["payload"]["attachments"][0]
            .get("path")
            .is_none());

        let zero_feed: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "feed",
                crew_prefix,
                "--limit",
                "0",
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(zero_feed["events"], serde_json::json!([]));

        let quiet_feed = client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "feed",
                crew_prefix,
                "--types",
                "ask",
                "-q",
            ],
        );
        assert_eq!(quiet_feed.trim(), ask1_id);

        // Dismiss -> verify host dismissed & no reply -> reopen -> answer with caller-side note file.
        let dismissed_q: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "dismiss-question",
                crew_prefix,
                &ask1_id,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(dismissed_q["question_id"], ask1_id);
        let status_after_dismiss =
            runner_daemon::ops::mission::feed::mission_status(&host.core, &crew_mission_id)
                .unwrap();
        assert!(status_after_dismiss.pending_asks.is_empty());
        assert_eq!(status_after_dismiss.dismissed_asks.len(), 1);
        assert_eq!(status_after_dismiss.dismissed_asks[0].question_id, ask1_id);

        let reopened_q = client
            .cli_ok(
                &client_cwd,
                &[
                    "--node",
                    "Studio Host",
                    "mission",
                    "reopen-question",
                    crew_prefix,
                    &ask1_id,
                    "-q",
                ],
            )
            .trim()
            .to_owned();
        assert_eq!(reopened_q, ask1_id);
        let status_after_reopen =
            runner_daemon::ops::mission::feed::mission_status(&host.core, &crew_mission_id)
                .unwrap();
        assert_eq!(status_after_reopen.pending_asks.len(), 1);
        assert_eq!(status_after_reopen.pending_asks[0].question_id, ask1_id);

        let client_note_file = client.root_canon.join("client-only-answer-note.txt");
        std::fs::write(&client_note_file, "  Use dev profile only.  \n").unwrap();
        let answered: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "answer",
                crew_prefix,
                &ask1_id,
                "yes",
                "--note-file",
                client_note_file.to_str().unwrap(),
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(answered["question_id"], ask1_id);
        assert_eq!(answered["choice"], "yes");
        assert_eq!(answered["note"], "Use dev profile only.");

        let status_after_answer =
            runner_daemon::ops::mission::feed::mission_status(&host.core, &crew_mission_id)
                .unwrap();
        assert!(status_after_answer.pending_asks.is_empty());

        // Second attempt to answer same question must fail with exit 1 and record no duplicate reply.
        let dup_out = client.cli(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "answer",
                crew_prefix,
                &ask1_id,
                "no",
            ],
            None,
        );
        assert_eq!(dup_out.status.code(), Some(1));

        // Wait for the host router's asynchronous inbox fanout to append the answer-copy message
        // to the host event log before issuing the single remote feed verification read.
        let copy_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (rows, _) = host_log.read_from_lossy(0).unwrap();
            if rows.iter().any(|entry| {
                entry.event.kind == runner_core::model::EventKind::Message
                    && entry
                        .event
                        .payload
                        .get("question_id")
                        .and_then(Value::as_str)
                        == Some(ask1_id.as_str())
            }) {
                break;
            }
            assert!(
                Instant::now() < copy_deadline,
                "timed out waiting for host router to append answer copy for {ask1_id}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let feed_after_answer: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "feed",
                crew_prefix,
                "--all",
                "--json",
            ],
        ))
        .unwrap();
        let respond_events: Vec<&Value> = feed_after_answer["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["event"]["type"] == "respond")
            .collect();
        assert_eq!(respond_events.len(), 1);
        assert_eq!(
            respond_events[0]["event"]["payload"]["question_id"],
            ask1_id
        );
        assert_eq!(respond_events[0]["event"]["payload"]["choice"], "yes");
        assert_eq!(
            respond_events[0]["event"]["payload"]["note"],
            "Use dev profile only."
        );
        let answer_copies: Vec<&Value> = feed_after_answer["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| {
                e["event"]["kind"] == "message" && e["event"]["payload"]["question_id"] == ask1_id
            })
            .collect();
        assert_eq!(answer_copies.len(), 1);
        assert_eq!(answer_copies[0]["event"]["to"], "impl");
        assert!(
            answer_copies[0]["event"]["payload"]["text"]
                .as_str()
                .is_some_and(|t| t.contains("Use dev profile only.")),
            "{:?}",
            answer_copies[0]
        );
        // Plain feed hides the answer copy while showing question ID, choices on ask, and question ID + choice + note on respond.
        let plain_after_answer = client.cli_ok(
            &client_cwd,
            &["--node", "Studio Host", "mission", "feed", crew_prefix],
        );
        assert!(
            plain_after_answer.contains(&format!(
                "question {ask1_id}: Approve remote release? [yes, no]"
            )),
            "{plain_after_answer}"
        );
        assert!(
            plain_after_answer
                .contains(&format!("question {ask1_id}: yes — Use dev profile only.")),
            "{plain_after_answer}"
        );
        assert!(
            !plain_after_answer.contains("Answer to \"Approve remote release?\""),
            "answer copy should be hidden in plain feed:\n{plain_after_answer}"
        );

        // Second ask answered via `--note-file -` (stdin).
        let ask2 = runner_daemon::ops::mission::mission_signal_impl(
            &host.core,
            runner_core::protocol::PostSignalInput {
                mission_id: crew_mission_id.clone(),
                from: Some("impl".into()),
                signal_type: runner_core::SignalKind::Ask.as_str().into(),
                payload: serde_json::json!({
                    "prompt": "Second check?",
                    "choices": ["go", "wait"],
                }),
            },
        )
        .await
        .unwrap();
        let stdin_answer_out = client.cli_with_stdin(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "answer",
                crew_prefix,
                &ask2.id,
                "go",
                "--note-file",
                "-",
                "--json",
            ],
            None,
            Some(b"  From caller stdin  \n"),
        );
        assert!(
            stdin_answer_out.status.success(),
            "stdin note answer failed: {}",
            String::from_utf8_lossy(&stdin_answer_out.stderr)
        );
        let stdin_answer: Value = serde_json::from_slice(&stdin_answer_out.stdout).unwrap();
        assert_eq!(stdin_answer["note"], "From caller stdin");

        // Mission organization: rename, pin, unpin, mixed-project move, pinned move, linked move, no-op move, unfile, ambiguous project.
        let archive_proj: Value = serde_json::from_str(&host.cli_ok(
            &host_repo,
            &["project", "create", "MixedDest", "--path", ".", "--json"],
        ))
        .unwrap();
        let archive_proj_id = archive_proj["id"].as_str().unwrap().to_owned();
        host.cli_ok(&host_repo, &["project", "create", "DupName"]);
        host.cli_ok(&host_repo, &["project", "create", "DupName"]);

        // Seed MixedDest with one chat tab and one mission so it is a mixed project.
        let dest_chat: Value = serde_json::from_str(&host.cli_ok(
            &host_repo,
            &[
                "session",
                "start",
                "coder",
                "--project",
                "MixedDest",
                "--json",
            ],
        ))
        .unwrap();
        let dest_chat_id = dest_chat["session_id"].as_str().unwrap().to_owned();
        let dest_mission: Value = serde_json::from_str(&host.cli_ok(
            &host_repo,
            &[
                "mission",
                "start",
                "--project",
                "MixedDest",
                "--title",
                "Existing Dest Mission",
                "--json",
            ],
        ))
        .unwrap();
        let dest_mission_id = dest_mission["mission"]["id"].as_str().unwrap().to_owned();

        let dest_unpinned_order = || -> Vec<(String, String)> {
            let conn = host.core.db.get().unwrap();
            let proj_node = runner_daemon::repo::node::find_by_ref(
                &conn,
                runner_daemon::repo::node::NodeType::Project,
                &archive_proj_id,
            )
            .unwrap()
            .unwrap();
            let mut rows: Vec<_> = runner_daemon::repo::node::list(&conn)
                .unwrap()
                .into_iter()
                .filter(|n| {
                    n.parent_id.as_deref() == Some(&proj_node.id) && n.pinned_position.is_none()
                })
                .collect();
            rows.sort_by_key(|n| n.position);
            rows.into_iter()
                .map(|n| (format!("{:?}", n.node_type), n.ref_id.unwrap_or(n.id)))
                .collect()
        };
        let dest_order_before = dest_unpinned_order();
        assert_eq!(dest_order_before.len(), 2);

        // Rename remote mission.
        let crew_cwd_before = host_mission_row.cwd.clone();
        let renamed_m: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "rename",
                crew_prefix,
                "Renamed Remote Mission",
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(renamed_m["title"], "Renamed Remote Mission");

        // Pin unlinked mission, move while pinned into MixedDest (preserving pin, cwd, and MixedDest unpinned order), then unpin.
        let pinned_m: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "pin",
                crew_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(pinned_m["pinned"], true);

        let moved_pinned: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "move",
                crew_prefix,
                "--project",
                "MixedDest",
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(moved_pinned["project_id"], archive_proj_id);
        assert_eq!(moved_pinned["pinned"], true);
        assert_eq!(moved_pinned["cwd"].as_str(), crew_cwd_before.as_deref());
        assert_eq!(
            dest_unpinned_order(),
            dest_order_before,
            "moving a pinned mission must leave destination unpinned order untouched"
        );

        let unpinned_m: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "unpin",
                crew_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(unpinned_m["pinned"], false);

        // Ambiguous project name exits 2 and leaves project untouched.
        let amb_proj_out = client.cli(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "move",
                crew_prefix,
                "--project",
                "DupName",
            ],
            None,
        );
        assert_eq!(amb_proj_out.status.code(), Some(2));
        {
            let conn = host.core.db.get().unwrap();
            assert_eq!(
                runner_daemon::ops::mission::get(&conn, &crew_mission_id)
                    .unwrap()
                    .project_id
                    .as_deref(),
                Some(archive_proj_id.as_str())
            );
        }

        // Link wt_mission_id (in Repo) to chat_b_id (in Repo):
        // - same-project move is a no-op (keeps link & order)
        // - pin/unpin pins/unpins the linked chat's tab
        // - cross-project move into MixedDest drops the link, preserves cwd, and appends after MixedDest's mixed rows
        // - unfile returns it to Recents while preserving cwd.
        client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "link",
                wt_prefix,
                "--chat",
                chat_b_prefix,
            ],
        );
        let noop_move: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "move",
                wt_prefix,
                "--project",
                "Repo",
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(noop_move["linked_chat"]["session_id"], chat_b_id);

        let linked_pin: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "pin",
                wt_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(linked_pin["pinned"], true);
        let linked_unpin: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "unpin",
                wt_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(linked_unpin["pinned"], false);

        let dest_order_before_wt = dest_unpinned_order();
        let moved_linked: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "move",
                wt_prefix,
                "--project",
                "MixedDest",
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(moved_linked["project_id"], archive_proj_id);
        assert_eq!(moved_linked["linked_chat"], Value::Null);
        assert!(same_checkout_path(
            Path::new(moved_linked["cwd"].as_str().unwrap()),
            &expected_host_wt,
        ));
        let dest_order_after_wt = dest_unpinned_order();
        assert_eq!(
            &dest_order_after_wt[..dest_order_before_wt.len()],
            dest_order_before_wt.as_slice(),
            "existing mixed rows must keep their exact relative order"
        );
        assert_eq!(
            dest_order_after_wt.last().unwrap().1,
            wt_mission_id,
            "moved unpinned mission must append at destination end"
        );

        let unfiled_wt: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "move",
                wt_prefix,
                "--unfile",
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(unfiled_wt["project_id"], Value::Null);
        assert!(same_checkout_path(
            Path::new(unfiled_wt["cwd"].as_str().unwrap()),
            &expected_host_wt,
        ));

        // Clean up extra host fixtures so section 9's archive/list assertions stay exact.
        host.cli_ok(&host_repo, &["mission", "archive", &dest_mission_id]);
        host.cli_ok(&host_repo, &["session", "archive", &dest_chat_id]);

        // Verify Client Mac's local mission stayed completely untouched!
        let local_after: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &["mission", "show", &local_mission_id, "--json"],
        ))
        .unwrap();
        assert_eq!(local_after["mission"]["title"], "Client Local Mission");
        assert_eq!(local_after["mission"]["project_id"], Value::Null);
        assert_eq!(local_after["mission"]["pinned_at"], Value::Null);
        client.cli_ok(&client_cwd, &["mission", "archive", &local_mission_id]);

        // 9. Remote lifecycle: `stop`, `resume`, and `archive`.
        let stopped: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "stop",
                crew_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(stopped["id"], crew_mission_id);
        assert_eq!(stopped["status"], "stopped");

        let resumed: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "resume",
                crew_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(resumed["id"], crew_mission_id);
        assert_eq!(resumed["status"], "running");

        let archived_crew: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &[
                "--node",
                "Studio Host",
                "mission",
                "archive",
                crew_prefix,
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(archived_crew["id"], crew_mission_id);
        assert_eq!(archived_crew["status"], "completed");

        let archived_wt_q = client
            .cli_ok(
                &client_cwd,
                &[
                    "--node",
                    "Studio Host",
                    "mission",
                    "archive",
                    wt_prefix,
                    "-q",
                ],
            )
            .trim()
            .to_owned();
        assert_eq!(archived_wt_q, wt_mission_id);

        let after_archive: Value = serde_json::from_str(&client.cli_ok(
            &client_cwd,
            &["--node", "Studio Host", "mission", "list", "--json"],
        ))
        .unwrap();
        assert_eq!(after_archive, Value::Array(vec![]));

        // 10. Guardrails via real binary: mission isolation, missing cwd/project, pathless project,
        // local-only flags, and unsupported commands all exit 2.
        let fake_log = client.root_canon.join("events.ndjson");
        std::fs::write(&fake_log, "").unwrap();
        assert_eq!(
            client
                .cli(
                    &client_cwd,
                    &["--node", "Studio Host", "mission", "list"],
                    Some(&fake_log),
                )
                .status
                .code(),
            Some(2)
        );
        assert_eq!(
            client
                .cli(
                    &client_cwd,
                    &["--node", "Studio Host", "session", "list"],
                    Some(&fake_log),
                )
                .status
                .code(),
            Some(2)
        );
        assert_eq!(
            client
                .cli(
                    &client_cwd,
                    &[
                        "--node",
                        "Studio Host",
                        "mission",
                        "link",
                        &crew_mission_id,
                        "--chat",
                        &chat_a_id,
                    ],
                    Some(&fake_log),
                )
                .status
                .code(),
            Some(2)
        );
        assert_eq!(
            client
                .cli(
                    &client_cwd,
                    &[
                        "--node",
                        "Studio Host",
                        "mission",
                        "unlink",
                        &crew_mission_id
                    ],
                    Some(&fake_log),
                )
                .status
                .code(),
            Some(2)
        );
        assert_eq!(
            client
                .cli(
                    &client_cwd,
                    &["node", "show", "Studio Host"],
                    Some(&fake_log)
                )
                .status
                .code(),
            Some(2)
        );
        assert!(client
            .cli(&client_cwd, &["node", "list"], Some(&fake_log))
            .status
            .success());
        assert!(client
            .cli(&client_cwd, &["node", "show", "local"], Some(&fake_log))
            .status
            .success());

        for bad_args in [
            vec![
                "--node",
                "Studio Host",
                "mission",
                "start",
                "--title",
                "No Dir",
            ],
            vec![
                "--node",
                "Studio Host",
                "mission",
                "start",
                "--project",
                "Pathless",
                "--title",
                "No Path",
            ],
            vec!["--node", "Studio Host", "mission", "list", "--linked-here"],
            vec![
                "--node",
                "Studio Host",
                "mission",
                "start",
                "--project",
                "Repo",
                "--title",
                "No Report",
                "--no-report",
            ],
            vec![
                "--node",
                "Studio Host",
                "mission",
                "add-role",
                &crew_mission_id,
                "reviewer",
                "--target",
                "native",
            ],
            vec!["--node", "Studio Host", "role", "list"],
            vec!["--node", "Studio Host", "session", "capture", "s1"],
            vec!["--node", "Studio Host", "session", "send", "s1", "hi"],
            vec![
                "--node",
                "Studio Host",
                "session",
                "send-key",
                "s1",
                "Enter",
            ],
            vec!["--node", "Studio Host", "session", "unarchive", "s1"],
            vec!["--node", "Studio Host", "session", "list", "--archived"],
            vec!["--node", "Studio Host", "session", "list", "--tab", "here"],
            vec!["--node", "Studio Host", "session", "show"],
            vec![
                "--node",
                "Studio Host",
                "session",
                "start",
                "coder",
                "--project",
                "Pathless",
            ],
            vec![
                "--node",
                "Studio Host",
                "session",
                "start",
                "coder",
                "--cwd",
                "/tmp",
                "--target",
                "native",
            ],
            vec!["--node", "Studio Host", "mission", "wait", "m1"],
            vec!["--node", "Studio Host", "mission", "link", &crew_mission_id],
            vec![
                "--node",
                "Studio Host",
                "mission",
                "link",
                &crew_mission_id,
                "--chat",
                &chat_a_id,
                "--no-report",
            ],
            vec![
                "--node",
                "Studio Host",
                "mission",
                "link",
                &crew_mission_id,
                "--chat",
                "  remote:host:s1 ",
            ],
            vec![
                "--node",
                "Studio Host",
                "mission",
                "feed",
                &crew_mission_id,
                "--watch",
            ],
            vec![
                "--node",
                "Studio Host",
                "mission",
                "feed",
                &crew_mission_id,
                "--follow",
            ],
            vec![
                "--node",
                "Studio Host",
                "mission",
                "feed",
                &crew_mission_id,
                "--since",
                "0",
            ],
            vec![
                "--node",
                "Studio Host",
                "mission",
                "feed",
                &crew_mission_id,
                "--oldest-first",
            ],
            vec![
                "--node",
                "Studio Host",
                "mission",
                "unarchive",
                &crew_mission_id,
            ],
        ] {
            let out = client.cli(&client_cwd, &bad_args, None);
            assert_eq!(
                out.status.code(),
                Some(2),
                "expected exit 2 for {bad_args:?}; stdout={} stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
        }

        assert!(
            host.home.join(".codex/config.toml").is_file(),
            "expected codex trust writes to land inside host's isolated CODEX_HOME {}",
            host.home.display()
        );
        assert!(
            !expected_home.join(".codex/config.toml").exists(),
            "expected host CODEX_HOME override to keep outer sandbox home {} untouched",
            expected_home.display()
        );

        client.shutdown().await;
        host.shutdown().await;
    });
}

#[test]
fn remote_mission_legacy_capability_fixture_verifies_feed_and_answer_note_independently_1806() {
    if cfg!(all(windows, not(debug_assertions))) {
        return;
    }

    if std::env::var_os(ISOLATED_CHILD_ENV).is_none() {
        #[cfg(unix)]
        let sandbox_root = tempfile::Builder::new()
            .prefix("1806-legacy-sandbox-")
            .tempdir_in("/tmp")
            .unwrap();
        #[cfg(windows)]
        let sandbox_root = tempfile::Builder::new()
            .prefix("1806-legacy-sandbox-")
            .tempdir()
            .unwrap();
        let sandbox_home = sandbox_root.path().canonicalize().unwrap().join("home");
        for subdir in [
            "",
            ".config",
            ".config/opencode",
            ".local/share",
            ".local/state",
            ".cache",
            ".codex",
            ".claude",
            ".copilot",
            ".pi/agent",
            ".gemini/antigravity",
            "AppData/Roaming",
            "AppData/Local",
        ] {
            std::fs::create_dir_all(sandbox_home.join(subdir)).unwrap();
        }
        let exe = std::env::current_exe().unwrap();
        let mut cmd = Command::new(exe);
        cmd.args([
            "--exact",
            "remote_mission_legacy_capability_fixture_verifies_feed_and_answer_note_independently_1806",
            "--nocapture",
        ])
        .env(ISOLATED_CHILD_ENV, "1")
        .env(EXPECTED_SANDBOX_HOME_ENV, &sandbox_home)
        .stdin(Stdio::null());
        apply_isolated_home_env(&mut cmd, &sandbox_home);
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "isolated legacy capability child failed (code={:?}):\nstdout:\n{}\nstderr:\n{}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        return;
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let without_feed_all: Vec<&'static str> = runner_daemon::companion::FEATURES
            .iter()
            .copied()
            .filter(|f| *f != runner_core::companion::FEED_INCLUDE_ALL_FEATURE)
            .collect();
        let without_answer_note: Vec<&'static str> = runner_daemon::companion::FEATURES
            .iter()
            .copied()
            .filter(|f| *f != runner_core::companion::ANSWER_NOTE_FEATURE)
            .collect();

        let feed_legacy =
            TestDaemonNode::start_with_features("fl", "Legacy Feed", Some(without_feed_all)).await;
        let note_legacy =
            TestDaemonNode::start_with_features("nl", "Legacy Note", Some(without_answer_note))
                .await;
        let client = TestDaemonNode::start("cl", "Client Mac").await;

        async fn setup_host_mission(host: &TestDaemonNode) -> (String, String) {
            let repo = host.root_canon.join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            host.cli_ok(&repo, &["role", "create", "coder", "--runtime", "codex"]);
            host.cli_ok(&repo, &["crew", "create", "Solo"]);
            host.cli_ok(&repo, &["crew", "add", "Solo", "coder"]);
            let started: Value = serde_json::from_str(&host.cli_ok(
                &repo,
                &[
                    "mission",
                    "start",
                    "--crew",
                    "Solo",
                    "--title",
                    "Legacy Target",
                    "--cwd",
                    repo.to_str().unwrap(),
                    "--json",
                ],
            ))
            .unwrap();
            let mid = started["mission"]["id"].as_str().unwrap().to_owned();
            let row = {
                let conn = host.core.db.get().unwrap();
                runner_daemon::ops::mission::get(&conn, &mid).unwrap()
            };
            let dir = runner_core::event_log::mission_dir(
                &host.core.app_data_dir,
                row.crew_id.as_deref(),
                &mid,
            );
            let log = runner_core::event_log::EventLog::open(&dir).unwrap();
            log.append(runner_core::model::EventDraft::message(
                row.crew_id.as_deref(),
                &mid,
                "coder",
                None,
                "Visible hello",
            ))
            .unwrap();
            log.append(runner_core::model::EventDraft::signal(
                row.crew_id.as_deref(),
                &mid,
                "coder",
                runner_core::SignalKind::InboxRead,
                serde_json::json!({"through_id": "01A"}),
            ))
            .unwrap();
            let ask = runner_daemon::ops::mission::mission_signal_impl(
                &host.core,
                runner_core::protocol::PostSignalInput {
                    mission_id: mid.clone(),
                    from: Some("coder".into()),
                    signal_type: runner_core::SignalKind::Ask.as_str().into(),
                    payload: serde_json::json!({"prompt": "Proceed?", "choices": ["yes", "no"]}),
                },
            )
            .await
            .unwrap();
            (mid, ask.id)
        }

        let (feed_mid, feed_qid) = setup_host_mission(&feed_legacy).await;
        let (note_mid, note_qid) = setup_host_mission(&note_legacy).await;

        for host in [&feed_legacy, &note_legacy] {
            host.enable_loopback_lan().await;
            let opened = host.core.remote.open_pairing_window().await.unwrap();
            let fp = opened.fingerprint.clone();
            client.core.remote.pair_link(opened.link).await.unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let computers = client.core.remote.computers().await.unwrap();
                if computers
                    .iter()
                    .any(|c| c.fingerprint == fp && c.paired && c.online)
                {
                    break;
                }
                assert!(Instant::now() < deadline, "timed out waiting for peer {fp}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        let cwd = client.root_canon.clone();

        // 1. Host lacking `feedIncludeAll` (but keeping `answerNote`):
        //    - Plain feed and `--from` succeed.
        //    - `--all`, unfiltered `--json`, `--types inbox_read`, `--types session_status` fail exit 1 with upgrade hint.
        //    - Noted `mission answer` STILL succeeds!
        let plain_legacy = client.cli_ok(
            &cwd,
            &["--node", "Legacy Feed", "mission", "feed", &feed_mid],
        );
        assert!(plain_legacy.contains("Visible hello"), "{plain_legacy}");
        assert!(plain_legacy.contains("Proceed?"), "{plain_legacy}");
        for bad_feed in [
            vec![
                "--node",
                "Legacy Feed",
                "mission",
                "feed",
                &feed_mid,
                "--all",
            ],
            vec![
                "--node",
                "Legacy Feed",
                "mission",
                "feed",
                &feed_mid,
                "--json",
            ],
            vec![
                "--node",
                "Legacy Feed",
                "mission",
                "feed",
                &feed_mid,
                "--types",
                "inbox_read",
            ],
            vec![
                "--node",
                "Legacy Feed",
                "mission",
                "feed",
                &feed_mid,
                "--types",
                "session_status",
            ],
        ] {
            let out = client.cli(&cwd, &bad_feed, None);
            assert_eq!(out.status.code(), Some(1), "{bad_feed:?}");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("newer Runner version"),
                "{bad_feed:?}: {stderr}"
            );
        }
        let noted_ok: Value = serde_json::from_str(&client.cli_ok(
            &cwd,
            &[
                "--node",
                "Legacy Feed",
                "mission",
                "answer",
                &feed_mid,
                &feed_qid,
                "yes",
                "--note",
                "Independent note support",
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(noted_ok["note"], "Independent note support");
        assert!(
            runner_daemon::ops::mission::feed::mission_status(&feed_legacy.core, &feed_mid)
                .unwrap()
                .pending_asks
                .is_empty()
        );

        // 2. Host lacking `answerNote` (but keeping `feedIncludeAll`):
        //    - `--all --json` STILL succeeds and returns `inbox_read`.
        //    - Noted `mission answer` is refused BEFORE dispatch (question stays pending on host!).
        //    - Unnoted `mission answer` STILL succeeds and resolves the question!
        let full_ok: Value = serde_json::from_str(&client.cli_ok(
            &cwd,
            &[
                "--node",
                "Legacy Note",
                "mission",
                "feed",
                &note_mid,
                "--all",
                "--json",
            ],
        ))
        .unwrap();
        assert!(full_ok["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["event"]["type"] == "inbox_read"));

        let noted_refused = client.cli(
            &cwd,
            &[
                "--node",
                "Legacy Note",
                "mission",
                "answer",
                &note_mid,
                &note_qid,
                "yes",
                "--note",
                "Must never drop condition",
            ],
            None,
        );
        assert_eq!(noted_refused.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&noted_refused.stderr).contains("no answer was sent"),
            "{}",
            String::from_utf8_lossy(&noted_refused.stderr)
        );
        assert_eq!(
            runner_daemon::ops::mission::feed::mission_status(&note_legacy.core, &note_mid)
                .unwrap()
                .pending_asks
                .len(),
            1,
            "question must remain pending after capability refusal"
        );

        let plain_answer: Value = serde_json::from_str(&client.cli_ok(
            &cwd,
            &[
                "--node",
                "Legacy Note",
                "mission",
                "answer",
                &note_mid,
                &note_qid,
                "yes",
                "--json",
            ],
        ))
        .unwrap();
        assert_eq!(plain_answer["choice"], "yes");
        assert!(plain_answer.get("note").is_none());
        assert!(
            runner_daemon::ops::mission::feed::mission_status(&note_legacy.core, &note_mid)
                .unwrap()
                .pending_asks
                .is_empty()
        );

        client.shutdown().await;
        feed_legacy.shutdown().await;
        note_legacy.shutdown().await;
    });
}
