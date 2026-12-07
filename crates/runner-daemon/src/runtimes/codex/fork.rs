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
    system_prompt_body: Option<&str>,
    timeout: Duration,
) -> Result<String> {
    let sessions_root = codex_fork_sessions_root(spec)?;
    let mut extra_args = Vec::new();
    if spec
        .env
        .get(crate::runtimes::REMOTE_PLUGIN_ENV)
        .is_some_and(|value| value == "false")
    {
        extra_args.push("-c".into());
        extra_args.push("features.remote_plugin=false".into());
    }
    let has_inline_instructions = system_prompt_body.is_some_and(|body| !body.trim().is_empty());
    if let Some(body) = system_prompt_body.filter(|body| !body.trim().is_empty()) {
        extra_args.extend(super::developer_instructions_args(body));
    }
    materialize_with_extra_args(
        spec,
        plan,
        sessions_root,
        &extra_args,
        has_inline_instructions,
        timeout,
    )
}

pub(crate) fn materialize_in(
    spec: &SpawnSpec,
    plan: &router::runtime::ForkPlan,
    sessions_root: PathBuf,
    timeout: Duration,
) -> Result<String> {
    materialize_with_extra_args(spec, plan, sessions_root, &[], false, timeout)
}

#[cfg(any(windows, test))]
pub(crate) fn prepare_windows_fork_command(
    program: &str,
    args: Vec<String>,
    env: &mut std::collections::BTreeMap<String, String>,
    shim: Option<crate::session::launch::WindowsNodeShim>,
    inherited_node_path: Option<&str>,
    has_inline_instructions: bool,
) -> Result<(String, Vec<String>)> {
    if let Some(shim) = shim {
        let mut full_args = shim.prefix_args;
        full_args.extend(args);
        if let Some(prefix) = shim.node_path_prefix.as_deref() {
            crate::session::launch::merge_windows_node_path(env, prefix, inherited_node_path);
        }
        crate::session::launch::windows_command_fits(&shim.node, &full_args, false).map_err(
            |reason| {
                Error::msg(format!(
                    "Cannot fork this conversation because the headless fork command cannot fit Windows's command-line limit: {reason}"
                ))
            },
        )?;
        return Ok((shim.node, full_args));
    }
    if crate::session::launch::is_windows_batch(program) {
        if has_inline_instructions {
            return Err(Error::msg(
                "Cannot fork this conversation with inline native instructions through an opaque Windows batch wrapper (.cmd/.bat).",
            ));
        }
        crate::session::launch::windows_command_fits(program, &args, true).map_err(|reason| {
            Error::msg(format!(
                "Cannot fork this conversation because the headless fork command cannot fit Windows's batch limit: {reason}"
            ))
        })?;
        return Ok((program.to_owned(), args));
    }
    crate::session::launch::windows_command_fits(program, &args, false).map_err(|reason| {
        Error::msg(format!(
            "Cannot fork this conversation because the headless fork command cannot fit Windows's command-line limit: {reason}"
        ))
    })?;
    Ok((program.to_owned(), args))
}

fn materialize_with_extra_args(
    spec: &SpawnSpec,
    plan: &router::runtime::ForkPlan,
    sessions_root: PathBuf,
    extra_args: &[String],
    has_inline_instructions: bool,
    timeout: Duration,
) -> Result<String> {
    let router::runtime::ForkPlan::Headless { args, source_key } = plan else {
        return Err(Error::msg(
            "direct fork plan cannot run as a headless materializer",
        ));
    };
    let mut args = args.clone();
    if !extra_args.is_empty() {
        let insert_at = args.len().saturating_sub(1);
        args.splice(insert_at..insert_at, extra_args.iter().cloned());
    }
    let inherited_path = std::env::var("PATH").ok();
    let home = runner_core::app_paths::home_dir();
    let path = crate::session::launch::compose_path(
        spec.shim_dir.as_deref(),
        spec.bundled_bin_dir.as_deref(),
        spec.shell_path.as_deref(),
        home.as_deref(),
        inherited_path.as_deref(),
    );
    let mut env = spec.env.clone();
    super::normalize_codex_home_env(&mut env, cfg!(windows));
    #[cfg(windows)]
    let (program, args) = {
        let shim = if crate::session::launch::is_windows_batch(&spec.command) {
            crate::session::launch::resolve_windows_node_shim(
                &spec.command,
                spec.cwd.as_deref(),
                &path,
            )
        } else {
            None
        };
        let inherited_node_path = std::env::var("NODE_PATH").ok();
        prepare_windows_fork_command(
            &spec.command,
            args,
            &mut env,
            shim,
            inherited_node_path.as_deref(),
            has_inline_instructions,
        )?
    };
    #[cfg(not(windows))]
    let (program, args) = {
        let _ = has_inline_instructions;
        (spec.command.clone(), args)
    };
    let mut command = Command::new(&program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = spec.cwd.as_deref() {
        command.current_dir(cwd);
    }
    for (name, value) in &env {
        if crate::session::launch::is_reserved_env_name_with_fold(name, cfg!(windows)) {
            continue;
        }
        if !crate::session::launch::is_valid_env_name(name) {
            return Err(Error::msg(format!(
                "invalid env var name {name:?}: must match [A-Za-z_][A-Za-z0-9_]*"
            )));
        }
        command.env(name, value);
    }
    command.env("PATH", path);
    if let Some((cols, rows)) = spec.initial_size {
        command.env("COLUMNS", cols.to_string());
        command.env("LINES", rows.to_string());
    }
    crate::session::process::prepare_headless_fork(&mut command);

    let mut child = command
        .spawn()
        .map_err(|error| Error::msg(format!("fork materialization spawn: {error}")))?;
    #[cfg(windows)]
    let process_tree =
        crate::session::process::ProcessTree::adopt(child.id()).map_err(|error| {
            let _ = child.kill();
            let _ = child.wait();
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

    run_thread_started_headless_fork(
        child,
        stdout,
        stderr,
        sessions_root,
        source_key,
        timeout,
        #[cfg(windows)]
        process_tree,
    )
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
    super::capture_sessions_root(&spec.env, spec.cwd.as_deref())
        .ok_or_else(|| Error::msg("fork materialization cannot resolve Codex sessions root"))
}
