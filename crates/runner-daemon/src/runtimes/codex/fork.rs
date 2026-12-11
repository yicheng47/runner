use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::router;
use crate::session::runtime::SpawnSpec;

const FORK_MATERIALIZE_POLL: Duration = Duration::from_millis(25);
const CODEX_FORK_ROLLOUT_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn materialize(
    spec: &SpawnSpec,
    plan: &router::runtime::ForkPlan,
    timeout: Duration,
) -> Result<String> {
    let sessions_root = codex_fork_sessions_root(spec)?;
    let extra_args: &[&str] = if spec
        .env
        .get(crate::runtimes::REMOTE_PLUGIN_ENV)
        .is_some_and(|value| value == "false")
    {
        &["-c", "features.remote_plugin=false"]
    } else {
        &[]
    };
    materialize_with_extra_args(spec, plan, sessions_root, extra_args, timeout)
}

pub(crate) fn materialize_in(
    spec: &SpawnSpec,
    plan: &router::runtime::ForkPlan,
    sessions_root: PathBuf,
    timeout: Duration,
) -> Result<String> {
    materialize_with_extra_args(spec, plan, sessions_root, &[], timeout)
}

fn materialize_with_extra_args(
    spec: &SpawnSpec,
    plan: &router::runtime::ForkPlan,
    sessions_root: PathBuf,
    extra_args: &[&str],
    timeout: Duration,
) -> Result<String> {
    let router::runtime::ForkPlan::Headless { args, source_key } = plan else {
        return Err(Error::msg(
            "direct fork plan cannot run as a headless materializer",
        ));
    };
    let mut args = args.clone();
    args.extend(extra_args.iter().map(|arg| (*arg).to_owned()));

    let mut staged_fork_bootstrap: Option<PathBuf> = None;
    let mut command =
        if let (runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, user }, Some(wsl)) =
            (&spec.execution_target, spec.wsl_target.as_ref())
        {
            let linux_cwd = wsl
                .target_cwd
                .as_deref()
                .ok_or_else(|| Error::msg("fork materialization missing WSL2 Linux cwd"))?;
            let (linux_session_dir, unc_session_dir) = wsl
                .target_session_dir
                .as_deref()
                .zip(wsl.host_session_dir.as_deref())
                .ok_or_else(|| {
                    Error::msg("fork materialization missing WSL2 session staging dir")
                })?;
            std::fs::create_dir_all(unc_session_dir).map_err(|error| {
                Error::msg(format!("fork materialization stage WSL dir: {error}"))
            })?;
            let mut linux_extra_env = std::collections::BTreeMap::new();
            for (name, value) in &spec.env {
                if crate::session::launch::is_reserved_env_name(name) {
                    continue;
                }
                if !crate::session::launch::is_valid_env_name(name) {
                    return Err(Error::msg(format!(
                        "invalid env var name {name:?}: must match [A-Za-z_][A-Za-z0-9_]*"
                    )));
                }
                if matches!(
                    name.as_str(),
                    "CODEX_HOME"
                        | "OPENAI_API_KEY"
                        | "OPENAI_BASE_URL"
                        | "HTTP_PROXY"
                        | "HTTPS_PROXY"
                        | "ALL_PROXY"
                        | "NO_PROXY"
                        | "http_proxy"
                        | "https_proxy"
                        | "all_proxy"
                        | "no_proxy"
                ) || name.starts_with("RUNNER_")
                {
                    linux_extra_env.insert(name.clone(), value.clone());
                }
            }
            let script = crate::wsl::render_codex_fork_bootstrap(
                distro,
                &wsl.captured_env,
                &linux_extra_env,
                &spec.command,
                &args,
            );
            let script_unc = unc_session_dir.join("fork-bootstrap.sh");
            let script_linux = format!("{linux_session_dir}/fork-bootstrap.sh");
            std::fs::write(&script_unc, script.as_bytes()).map_err(|error| {
                Error::msg(format!("fork materialization write WSL bootstrap: {error}"))
            })?;
            staged_fork_bootstrap = Some(script_unc);
            let mut cmd = Command::new("wsl.exe");
            cmd.args([
                "-d",
                distro.as_str(),
                "-u",
                user.as_str(),
                "--cd",
                linux_cwd,
                "--",
                "/bin/sh",
                &script_linux,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
            cmd
        } else {
            let inherited_path = std::env::var("PATH").ok();
            let home = runner_core::app_paths::home_dir();
            let path = crate::session::launch::compose_path(
                spec.shim_dir.as_deref(),
                spec.bundled_bin_dir.as_deref(),
                spec.shell_path.as_deref(),
                home.as_deref(),
                inherited_path.as_deref(),
            );
            let mut command = Command::new(&spec.command);
            command
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .env("PATH", path);
            if let Some(cwd) = spec.cwd.as_deref() {
                command.current_dir(cwd);
            }
            for (name, value) in &spec.env {
                if crate::session::launch::is_reserved_env_name(name) {
                    continue;
                }
                if !crate::session::launch::is_valid_env_name(name) {
                    return Err(Error::msg(format!(
                        "invalid env var name {name:?}: must match [A-Za-z_][A-Za-z0-9_]*"
                    )));
                }
                command.env(name, value);
            }
            if let Some((cols, rows)) = spec.initial_size {
                command.env("COLUMNS", cols.to_string());
                command.env("LINES", rows.to_string());
            }
            command
        };
    crate::session::process::prepare_headless_fork(&mut command);

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            if let Some(script_unc) = staged_fork_bootstrap.as_deref() {
                let _ = std::fs::remove_file(script_unc);
            }
            return Err(Error::msg(format!("fork materialization spawn: {error}")));
        }
    };
    #[cfg(windows)]
    let process_tree =
        crate::session::process::ProcessTree::adopt(child.id()).map_err(|error| {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(script_unc) = staged_fork_bootstrap.as_deref() {
                let _ = std::fs::remove_file(script_unc);
            }
            Error::msg(format!("fork materialization adopt process tree: {error}"))
        })?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::msg("fork materialization stdout unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error::msg("fork materialization stderr unavailable"))?;

    let outcome = run_thread_started_headless_fork(
        child,
        stdout,
        stderr,
        sessions_root,
        source_key,
        timeout,
        #[cfg(windows)]
        process_tree,
    );
    if let Some(script_unc) = staged_fork_bootstrap.as_deref() {
        let _ = std::fs::remove_file(script_unc);
    }
    outcome
}

fn run_thread_started_headless_fork(
    mut child: std::process::Child,
    stdout: std::process::ChildStdout,
    stderr: std::process::ChildStderr,
    sessions_root: PathBuf,
    source_key: &str,
    timeout: Duration,
    #[cfg(windows)] process_tree: crate::session::process::ProcessTree,
) -> Result<String> {
    let (key_tx, key_rx) = std::sync::mpsc::sync_channel(1);
    let stdout_reader = thread::spawn(move || {
        let mut stdout = BufReader::new(stdout);
        let _ = key_tx.send(read_thread_started_event(&mut stdout));
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
    });
    let stderr_reader = thread::spawn(move || {
        let mut stderr = stderr;
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });

    let deadline = Instant::now() + timeout;
    let mut key = None;
    let mut rollout_deadline = None;
    let mut child_status = None;
    let mut failed_status = None;
    let mut terminate = false;
    let result = loop {
        if key.is_none() {
            match key_rx.try_recv() {
                Ok(Ok(received)) => {
                    key = Some(received);
                    rollout_deadline = Some(std::cmp::min(
                        deadline,
                        Instant::now() + CODEX_FORK_ROLLOUT_TIMEOUT,
                    ));
                }
                Ok(Err(error)) => {
                    terminate = child_status.is_none();
                    break Err(error);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    terminate = child_status.is_none();
                    break Err(Error::msg(
                        "fork materialization stdout reader stopped before thread.started",
                    ));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        if child_status.is_none() {
            match child.try_wait() {
                Ok(Some(status)) => child_status = Some(status),
                Ok(None) => {}
                Err(error) => {
                    terminate = true;
                    break Err(Error::msg(format!(
                        "fork materialization wait failed: {error}"
                    )));
                }
            }
        }
        if child_status
            .as_ref()
            .is_some_and(|status| !status.success())
        {
            failed_status = child_status.take();
            break Err(Error::msg("fork materialization exited unsuccessfully"));
        }

        if let Some(key) = key.as_deref() {
            if super::capture::fork_rollout_is_ready(&sessions_root, key, source_key) {
                terminate = child_status.is_none();
                break Ok(key.to_string());
            }
            if rollout_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                terminate = child_status.is_none();
                break Err(Error::msg(format!(
                    "fork materialization rollout for thread {key} did not appear before the deadline"
                )));
            }
        }

        if Instant::now() >= deadline {
            terminate = child_status.is_none();
            break Err(Error::msg(format!(
                "fork materialization timed out after {} seconds",
                timeout.as_secs()
            )));
        }

        thread::sleep(FORK_MATERIALIZE_POLL);
    };

    if terminate {
        #[cfg(unix)]
        crate::session::process::kill_headless_fork(&mut child);
        #[cfg(windows)]
        crate::session::process::kill_headless_fork(&mut child, &process_tree);
    }
    // Close descendant pipe writers before joining readers, even if the launcher already exited.
    #[cfg(windows)]
    drop(process_tree);
    stdout_reader
        .join()
        .map_err(|_| Error::msg("fork materialization stdout reader panicked"))?;
    let stderr = stderr_reader
        .join()
        .map_err(|_| Error::msg("fork materialization stderr reader panicked"))?;
    if let Some(status) = failed_status {
        let stderr = String::from_utf8_lossy(&stderr);
        return Err(Error::msg(format!(
            "fork materialization exited with {status}: {}",
            stderr.trim()
        )));
    }
    result
}

fn read_thread_started_event(reader: &mut impl BufRead) -> Result<String> {
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| Error::msg(format!("fork materialization output: {error}")))?;
        if read == 0 {
            return Err(Error::msg(
                "fork materialization missing thread.started event",
            ));
        }
        if !line.trim().is_empty() {
            break;
        }
    }
    let event: serde_json::Value = serde_json::from_str(line.trim_end()).map_err(|error| {
        Error::msg(format!(
            "fork materialization first event is invalid JSON: {error}"
        ))
    })?;
    if event.get("type").and_then(serde_json::Value::as_str) != Some("thread.started") {
        return Err(Error::msg(
            "fork materialization first event is not thread.started",
        ));
    }
    let key = event
        .get("thread_id")
        .and_then(serde_json::Value::as_str)
        .filter(|key| uuid::Uuid::parse_str(key).is_ok())
        .ok_or_else(|| Error::msg("fork materialization thread.started has no valid thread_id"))?;
    Ok(key.to_string())
}

fn codex_fork_sessions_root(spec: &SpawnSpec) -> Result<PathBuf> {
    if let Some(wsl) = spec.wsl_target.as_ref().filter(|t| t.is_wsl()) {
        return super::codex_home_for_target(&spec.env, spec.cwd.as_deref(), Some(wsl))
            .map(|home| home.join("sessions"))
            .ok_or_else(|| {
                Error::msg("fork materialization cannot resolve WSL2 Codex sessions root")
            });
    }
    let codex_home = spec
        .env
        .get("CODEX_HOME")
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("CODEX_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| runner_core::app_paths::home_dir().map(|home| home.join(".codex")))
        .ok_or_else(|| Error::msg("fork materialization cannot resolve Codex sessions root"))?;
    let codex_home = if codex_home.is_absolute() {
        codex_home
    } else if let Some(cwd) = spec.cwd.as_deref() {
        cwd.join(codex_home)
    } else {
        std::env::current_dir()
            .map_err(|error| Error::msg(format!("fork materialization cwd: {error}")))?
            .join(codex_home)
    };
    Ok(codex_home.join("sessions"))
}
