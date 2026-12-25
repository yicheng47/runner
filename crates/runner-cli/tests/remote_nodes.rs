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
        core.remote = runner_daemon::remote::spawn_loopback_for_test(
            app_data_dir.clone(),
            core.events.clone(),
            Some(host_name.to_owned()),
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

    fn cli(&self, cwd: &Path, args: &[&str], inside_mission: Option<&Path>) -> Output {
        let mut cmd = Command::new(&self.cli_bin);
        apply_isolated_home_env(&mut cmd, &self.home);
        cmd.current_dir(cwd)
            .args(args)
            .env("PATH", &self.path_env)
            .env("NO_COLOR", "1")
            .env("SSH_CONNECTION", "test")
            .env("RUNNER_TEST_DAEMON_ENDPOINT", &self.endpoint.0)
            .env("RUNNER_TEST_MCP_ENDPOINT", &self.mcp_endpoint.0)
            .stdin(Stdio::null());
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
        cmd.output().unwrap()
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

        client.shutdown().await;
        host.shutdown().await;

        assert!(
            expected_home.join(".codex/config.toml").is_file(),
            "expected codex trust writes to land inside isolated sandbox home {}",
            expected_home.display()
        );
    });
}
