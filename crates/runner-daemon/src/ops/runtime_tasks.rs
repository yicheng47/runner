use std::sync::Arc;
use std::time::{Duration, Instant};

use runner_core::protocol::{Runtime, RuntimeTaskKind, RuntimeUpdateState, RuntimeUpdateTask};

use crate::error::{Error, Result};
use crate::AppCore;

#[derive(Default)]
pub(crate) struct UpdateTasks {
    pub(crate) tasks: Vec<RuntimeUpdateTask>,
    all_finished: Option<Instant>,
    #[cfg(test)]
    monitor_barrier: Option<Arc<std::sync::Barrier>>,
}

impl UpdateTasks {
    fn changed(&mut self) {
        self.all_finished = if !self.tasks.is_empty()
            && self
                .tasks
                .iter()
                .all(|task| task.state == RuntimeUpdateState::Succeeded)
        {
            self.all_finished.or_else(|| Some(Instant::now()))
        } else {
            None
        };
    }

    fn clear_due(&self, now: Instant) -> bool {
        self.all_finished
            .is_some_and(|at| now.saturating_duration_since(at) >= Duration::from_secs(5))
    }
}

pub fn list(core: &AppCore) -> Vec<RuntimeUpdateTask> {
    list_from_sessions(&core.sessions)
}

fn list_from_sessions(sessions: &crate::session::SessionManager) -> Vec<RuntimeUpdateTask> {
    sessions
        .runtime_updates
        .lock()
        .unwrap()
        .tasks
        .iter()
        .filter(|task| task.state != RuntimeUpdateState::Stopping)
        .cloned()
        .collect()
}

fn publish(core: &AppCore) {
    publish_parts(&core.sessions, &core.events);
}

fn publish_parts(sessions: &crate::session::SessionManager, events: &crate::events::EventChannel) {
    events.emit("runtime/task-changed", &list_from_sessions(sessions));
}

#[cfg(any(test, feature = "test-support"))]
pub fn seed_test_task(core: &AppCore, task: RuntimeUpdateTask) {
    let mut updates = core.sessions.runtime_updates.lock().unwrap();
    updates
        .tasks
        .retain(|existing| existing.runtime != task.runtime);
    updates.tasks.push(task);
    updates.changed();
    drop(updates);
    publish(core);
}

pub fn start(core: &AppCore, runtime: Runtime) -> Result<RuntimeUpdateTask> {
    start_task(core, runtime, RuntimeTaskKind::Update)
}

pub fn start_install(core: &AppCore, runtime: Runtime) -> Result<RuntimeUpdateTask> {
    start_task(core, runtime, RuntimeTaskKind::Install)
}

fn start_task(
    core: &AppCore,
    runtime: Runtime,
    kind: RuntimeTaskKind,
) -> Result<RuntimeUpdateTask> {
    let status = super::runtime::runtime_status_list(core)?
        .runtimes
        .into_iter()
        .find(|entry| entry.name == runtime)
        .ok_or_else(|| Error::msg("unknown runtime"))?;
    let mut updates = core.sessions.runtime_updates.lock().unwrap();
    if let Some(task) = updates
        .tasks
        .iter()
        .find(|task| task.runtime == runtime && task.state.active())
    {
        return Ok(task.clone());
    }
    let spec = match kind {
        RuntimeTaskKind::Update => {
            super::runtime::runtime_update_spawn_spec(core, runtime, (80, 24))?
        }
        RuntimeTaskKind::Install => {
            super::runtime::runtime_install_spawn_spec(core, runtime, (80, 24))?
        }
    };
    let id = spec.session_id.clone();
    let events: Arc<dyn crate::session::manager::SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal(&id, (80, 24), &core.db, &events)?;
    let old_ids: Vec<_> = updates
        .tasks
        .iter()
        .filter(|task| task.runtime == runtime)
        .map(|task| task.id.clone())
        .collect();
    updates.tasks.retain(|task| task.runtime != runtime);
    for id in old_ids {
        core.sessions.discard_unlisted_terminal(&id);
    }
    let task = RuntimeUpdateTask {
        install_command: (kind == RuntimeTaskKind::Install)
            .then_some(status.install_command)
            .flatten(),
        id: id.clone(),
        runtime,
        kind,
        from_version: match kind {
            RuntimeTaskKind::Update => status.installed_version,
            RuntimeTaskKind::Install => None,
        },
        to_version: match kind {
            RuntimeTaskKind::Update => status.available_version,
            RuntimeTaskKind::Install => None,
        },
        state: RuntimeUpdateState::Running,
        step: match kind {
            RuntimeTaskKind::Update => "Starting update…".into(),
            RuntimeTaskKind::Install => "Starting install…".into(),
        },
        message: None,
        exit_code: None,
        installed_version: None,
        running_sessions: 0,
    };
    updates.tasks.push(task.clone());
    updates.changed();
    #[cfg(test)]
    let monitor_barrier = updates.monitor_barrier.clone();
    let spawned = super::runtime::runtime_update_start(core, spec, events);
    drop(updates);
    if let Ok(mut discovery) = core.runtime_discovery.write() {
        discovery.pending_install_recovery.remove(&runtime);
    }
    publish(core);
    let completed = match spawned {
        Ok(completed) => completed,
        Err(error) => {
            finish(core, &id, None, Some(error.to_string()));
            return Ok(list(core)
                .into_iter()
                .find(|task| task.id == id)
                .unwrap_or(task));
        }
    };
    let core = core.clone();
    std::thread::spawn(move || {
        #[cfg(test)]
        if let Some(barrier) = monitor_barrier {
            barrier.wait();
        }
        let mut last_sequence = 0;
        let mut last_output = Instant::now();
        loop {
            match completed.try_recv() {
                Ok(code) => {
                    finish(&core, &id, code, None);
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    finish(
                        &core,
                        &id,
                        None,
                        Some("The update process ended without a result.".into()),
                    );
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            if let Ok(model) = core.sessions.terminal_model(&id) {
                let sequence = core.sessions.terminal_output_sequence(&id);
                if sequence != last_sequence {
                    last_sequence = sequence;
                    last_output = Instant::now();
                }
                let rows = model.input_rows();
                let column = model.cursor_point().column.0;
                let step = rows
                    .iter()
                    .rev()
                    .find(|row| !row.trim().is_empty())
                    .map(|row| row.trim().to_owned())
                    .unwrap_or_default();
                let waiting = may_need_input(last_output.elapsed(), column, || {
                    core.sessions.terminal_input_hint(&id)
                });
                let mut updates = core.sessions.runtime_updates.lock().unwrap();
                let Some(task) = updates.tasks.iter_mut().find(|task| task.id == id) else {
                    return;
                };
                if task.state != RuntimeUpdateState::Stopping {
                    let state = if waiting {
                        RuntimeUpdateState::MayNeedInput
                    } else {
                        RuntimeUpdateState::Running
                    };
                    let changed = task.state != state || task.step != step;
                    task.state = state;
                    task.step = step;
                    drop(updates);
                    if changed {
                        publish(&core);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    Ok(task)
}

pub fn stop(core: &AppCore, id: &str) -> Result<()> {
    {
        let mut updates = core.sessions.runtime_updates.lock().unwrap();
        let task = updates
            .tasks
            .iter_mut()
            .find(|task| task.id == id)
            .ok_or_else(|| Error::msg("update task not found"))?;
        if !matches!(
            task.state,
            RuntimeUpdateState::Running | RuntimeUpdateState::MayNeedInput
        ) {
            return Ok(());
        }
        task.state = RuntimeUpdateState::Stopping;
        updates.changed();
    }
    publish(core);
    if let Err(error) = core.sessions.kill(id) {
        let mut updates = core.sessions.runtime_updates.lock().unwrap();
        if let Some(task) = updates.tasks.iter_mut().find(|task| task.id == id) {
            task.state = RuntimeUpdateState::Running;
            task.step = format!("Could not stop update: {error}");
        }
        drop(updates);
        publish(core);
        return Err(error);
    }
    Ok(())
}

const COPILOT_INSTALL_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

fn install_probe_timeout(runtime: Runtime) -> Duration {
    // Copilot extracts its package on first launch, even for --version.
    if runtime == Runtime::Copilot {
        COPILOT_INSTALL_PROBE_TIMEOUT
    } else {
        crate::runtime_status::versions::PROBE_TIMEOUT
    }
}

fn missing_command_message(runtime: Runtime) -> Option<String> {
    let command = crate::runtimes::adapter(runtime).catalog()?.command;
    Some(format!(
        "The installer finished, but {command} was not found."
    ))
}

pub(crate) fn is_recoverable_missing_command_install(task: &RuntimeUpdateTask) -> bool {
    task.kind == RuntimeTaskKind::Install
        && task.state == RuntimeUpdateState::Failed
        && task.exit_code == Some(0)
        && task.installed_version.is_none()
        && task.message.as_deref() == missing_command_message(task.runtime).as_deref()
}

pub(crate) fn recoverable_missing_command_installs(core: &AppCore) -> Vec<(Runtime, String)> {
    core.sessions
        .runtime_updates
        .lock()
        .unwrap()
        .tasks
        .iter()
        .filter(|task| is_recoverable_missing_command_install(task))
        .map(|task| (task.runtime, task.id.clone()))
        .collect()
}

fn dismiss_matching(
    sessions: &Arc<crate::session::SessionManager>,
    events: &crate::events::EventChannel,
    id: &str,
    reject_active: bool,
    predicate: impl FnOnce(&RuntimeUpdateTask) -> bool,
) -> Result<bool> {
    let mut updates = sessions.runtime_updates.lock().unwrap();
    let Some(index) = updates.tasks.iter().position(|task| task.id == id) else {
        return Ok(false);
    };
    if updates.tasks[index].state.active() {
        return if reject_active {
            Err(Error::msg("stop a running update before dismissing it"))
        } else {
            Ok(false)
        };
    }
    if !predicate(&updates.tasks[index]) {
        return Ok(false);
    }
    updates.tasks.remove(index);
    updates.changed();
    drop(updates);
    sessions.discard_unlisted_terminal(id);
    publish_parts(sessions, events);
    schedule_clear_parts(Arc::clone(sessions), events.clone());
    Ok(true)
}

pub(crate) fn retire_recovered_install(
    sessions: &Arc<crate::session::SessionManager>,
    db: &crate::db::DbPool,
    events: &crate::events::EventChannel,
    runtime: Runtime,
    expected_task_id: &str,
    verified_version: &str,
) -> bool {
    let Some(definition) = crate::runtimes::adapter(runtime).catalog() else {
        return false;
    };
    if crate::runtime_status::versions::below_minimum(
        Some(verified_version),
        definition.min_version,
    ) || crate::runtime_status::is_withheld_version(&definition, Some(verified_version))
    {
        return false;
    }
    if cfg!(windows) && runner_core::wsl_paths::wsl_v1_supported(runtime) {
        let Ok(prefs) = crate::db::runtime_execution_preferences(db) else {
            return false;
        };
        if prefs.get(runtime.key()).copied()
            == Some(runner_core::wsl_paths::ExecutionPreference::Wsl2)
        {
            return false;
        }
    }
    let Ok(overrides) = crate::db::runtime_overrides(db) else {
        return false;
    };
    if let Some(override_path) = overrides.get(runtime.key()) {
        if runner_core::protocol::runtime_paths::validate_executable_path(std::path::Path::new(
            override_path,
        ))
        .is_err()
        {
            return false;
        }
    }
    dismiss_matching(sessions, events, expected_task_id, false, |task| {
        task.runtime == runtime && is_recoverable_missing_command_install(task)
    })
    .unwrap_or(false)
}

pub fn dismiss(core: &AppCore, id: &str) -> Result<()> {
    dismiss_matching(&core.sessions, &core.events, id, true, |_| true)?;
    Ok(())
}

fn probe_install(core: &AppCore, runtime: Runtime) -> Option<String> {
    #[cfg(windows)]
    {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(resolver) = core
            .runtime_discovery
            .read()
            .ok()
            .and_then(|state| state.test_env_resolver.clone())
        {
            return probe_windows_install(core, runtime, move || resolver.resolve());
        }
        #[cfg(any(test, feature = "test-support"))]
        if crate::runtime_status::is_path_isolated(&core.runtime_shell_env) {
            return crate::runtime_status::versions::probe_now_with_timeout(
                runtime,
                &core.db,
                &core.runtime_shell_env,
                &core.runtime_discovery,
                &core.events,
                install_probe_timeout(runtime),
            );
        }
        probe_windows_install(core, runtime, crate::shell_path::resolve_login_shell_env)
    }
    #[cfg(not(windows))]
    crate::runtime_status::versions::probe_now_with_timeout(
        runtime,
        &core.db,
        &core.runtime_shell_env,
        &core.runtime_discovery,
        &core.events,
        install_probe_timeout(runtime),
    )
}

#[cfg(windows)]
fn probe_windows_install(
    core: &AppCore,
    runtime: Runtime,
    resolve_env: impl FnOnce() -> crate::shell_path::DiscoveryResult,
) -> Option<String> {
    probe_windows_install_with(core, runtime, resolve_env, |command, env, timeout| {
        crate::runtime_status::versions::probe_resolved(
            runtime,
            command,
            env,
            &core.runtime_discovery,
            &core.events,
            timeout,
        )
    })
}

#[cfg(windows)]
fn probe_windows_install_with(
    core: &AppCore,
    runtime: Runtime,
    resolve_env: impl FnOnce() -> crate::shell_path::DiscoveryResult,
    probe: impl FnOnce(String, &crate::runtime_status::SharedShellEnv, Duration) -> Option<String>,
) -> Option<String> {
    use crate::runtime_status::versions;

    let timeout = install_probe_timeout(runtime);
    // WinGet can add the executable directory to the registry after runnerd started.
    // Keep the new snapshot local until normal post-install discovery publishes it.
    let fresh = resolve_env();
    if fresh.outcome.is_success() {
        let env = Arc::new(std::sync::RwLock::new(fresh.env));
        if let Some(command) =
            versions::installed_command(runtime, &core.db, &env, &core.runtime_discovery)
        {
            return probe(command, &env, timeout);
        }
    }
    let command = versions::installed_command(
        runtime,
        &core.db,
        &core.runtime_shell_env,
        &core.runtime_discovery,
    )?;
    probe(command, &core.runtime_shell_env, timeout)
}

fn finish(core: &AppCore, id: &str, code: Option<i32>, error: Option<String>) {
    let (runtime, kind) = {
        let mut updates = core.sessions.runtime_updates.lock().unwrap();
        let Some(task) = updates.tasks.iter_mut().find(|task| task.id == id) else {
            return;
        };
        if task.state != RuntimeUpdateState::Stopping {
            task.state = RuntimeUpdateState::Verifying;
        }
        (task.runtime, task.kind)
    };
    publish(core);
    let final_line = core.sessions.terminal_model(id).ok().and_then(|model| {
        model
            .input_rows()
            .into_iter()
            .rev()
            .find(|row| !row.trim().is_empty())
    });
    let stopping_now = core
        .sessions
        .runtime_updates
        .lock()
        .unwrap()
        .tasks
        .iter()
        .find(|task| task.id == id)
        .is_some_and(|task| task.state == RuntimeUpdateState::Stopping);
    let install = kind == RuntimeTaskKind::Install;
    let clean_exit = code == Some(0) && error.is_none();
    let installed = if install && (stopping_now || !clean_exit) {
        None
    } else if install {
        probe_install(core, runtime)
    } else {
        super::runtime::runtime_probe_version(core, runtime)
    };
    let works = !stopping_now
        || install
        || installed.is_some()
        || crate::runtime_status::versions::starts_now(
            runtime,
            &core.db,
            &core.runtime_shell_env,
            &core.runtime_discovery,
        );
    let mut error = error;
    if install && !stopping_now && clean_exit {
        let definition = crate::runtimes::adapter(runtime).catalog().unwrap();
        if let Some(version) = &installed {
            if let Some(minimum) = definition.min_version.filter(|min| {
                runner_core::protocol::runtime_metadata::version_below(Some(version), Some(min))
            }) {
                error = Some(format!(
                    "{} {version} is too old. Runner needs {minimum} or newer.",
                    definition.display_name
                ));
            }
        } else {
            error = missing_command_message(runtime);
        }
    }
    let running = super::session::live_session_counts(core)
        .ok()
        .and_then(|counts| counts.get(&runtime).copied())
        .unwrap_or(0);
    let mut updates = core.sessions.runtime_updates.lock().unwrap();
    let Some(task) = updates.tasks.iter_mut().find(|task| task.id == id) else {
        return;
    };
    if let Some(line) = final_line {
        task.step = line.trim().to_owned();
    }
    let stopping = task.state == RuntimeUpdateState::Stopping;
    let emit_runtime_changed = !stopping && code == Some(0) && error.is_none();
    if stopping && works {
        updates.tasks.retain(|task| task.id != id);
        core.sessions.discard_unlisted_terminal(id);
    } else {
        task.state = if stopping {
            RuntimeUpdateState::BrokenAfterStop
        } else if emit_runtime_changed {
            RuntimeUpdateState::Succeeded
        } else {
            RuntimeUpdateState::Failed
        };
        task.installed_version = installed;
        task.running_sessions = running;
        task.exit_code = code;
        task.message = error.or_else(|| match task.state {
            RuntimeUpdateState::Failed => Some(format!(
                "{} {}",
                code.map_or_else(
                    || match kind {
                        RuntimeTaskKind::Update => "The update ended without an exit code.".into(),
                        RuntimeTaskKind::Install => {
                            "The install ended without an exit code.".into()
                        }
                    },
                    |code| format!("Exited with code {code}.")
                ),
                task.step
            )),
            RuntimeUpdateState::BrokenAfterStop => Some(format!(
                "{} doesn't start after the update was stopped. Reinstall puts the latest version in place.",
                runtime.display_name()
            )),
            _ => None,
        });
    }
    updates.changed();
    drop(updates);
    if emit_runtime_changed {
        core.events.emit("runtime/changed", &());
        if install {
            if let Err(error) = crate::runtime_status::refresh_background_discovery_for_core(
                core,
                vec![runtime],
                true,
            ) {
                log::warn!("post-install discovery failed: {error}");
            }
        } else {
            crate::runtime_status::models::request(
                &core.db,
                &core.runtime_shell_env,
                &core.runtime_discovery,
                &core.events,
                &[runtime],
                true,
            );
        }
        if runtime == Runtime::ClaudeCode {
            crate::runtimes::claude_code::accounts::refresh(core);
        }
    }
    publish(core);
    schedule_clear(core);
}

fn schedule_clear(core: &AppCore) {
    schedule_clear_parts(Arc::clone(&core.sessions), core.events.clone());
}

fn schedule_clear_parts(
    sessions: Arc<crate::session::SessionManager>,
    events: crate::events::EventChannel,
) {
    if sessions
        .runtime_updates
        .lock()
        .unwrap()
        .all_finished
        .is_none()
    {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        let mut updates = sessions.runtime_updates.lock().unwrap();
        if !updates.clear_due(Instant::now()) {
            return;
        }
        let ids: Vec<_> = updates.tasks.drain(..).map(|task| task.id).collect();
        updates.all_finished = None;
        drop(updates);
        for id in ids {
            sessions.discard_unlisted_terminal(&id);
        }
        publish_parts(&sessions, &events);
    });
}

fn may_need_input(quiet: Duration, cursor_column: usize, mode_hint: impl FnOnce() -> bool) -> bool {
    quiet >= Duration::from_secs(2) && (cursor_column > 0 || mode_hint())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(state: RuntimeUpdateState) -> RuntimeUpdateTask {
        RuntimeUpdateTask {
            install_command: None,
            id: "update".into(),
            runtime: Runtime::Codex,
            kind: RuntimeTaskKind::Update,
            from_version: Some("0.166.0".into()),
            to_version: Some("0.167.0".into()),
            state,
            step: String::new(),
            message: None,
            exit_code: None,
            installed_version: None,
            running_sessions: 0,
        }
    }

    #[test]
    fn clearing_waits_for_every_task_to_succeed_and_the_full_five_seconds() {
        let now = Instant::now();
        let mut updates = UpdateTasks {
            tasks: vec![task(RuntimeUpdateState::Succeeded)],
            all_finished: None,
            ..Default::default()
        };
        updates.changed();
        let at = updates.all_finished.unwrap();
        assert!(!updates.clear_due(at + Duration::from_millis(4999)));
        assert!(updates.clear_due(at + Duration::from_secs(5)));
        for state in [
            RuntimeUpdateState::Running,
            RuntimeUpdateState::MayNeedInput,
            RuntimeUpdateState::Failed,
            RuntimeUpdateState::BrokenAfterStop,
        ] {
            updates.tasks.push(task(state));
            updates.changed();
            assert!(!updates.clear_due(now + Duration::from_secs(60)));
            updates.tasks.pop();
        }
        updates.changed();
        assert!(updates.all_finished.unwrap() >= at);
    }

    #[test]
    fn input_guess_requires_quiet_even_in_raw_mode() {
        assert!(!may_need_input(Duration::from_millis(1999), 10, || true));
        assert!(!may_need_input(Duration::from_millis(100), 0, || true));
        assert!(!may_need_input(Duration::from_secs(2), 0, || false));
        assert!(may_need_input(Duration::from_secs(2), 10, || false));
        assert!(may_need_input(Duration::from_secs(2), 0, || true));
    }

    #[cfg(unix)]
    fn fixture(script: &str) -> (tempfile::TempDir, AppCore) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("codex");
        std::fs::write(&executable, script).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut core = crate::test_support::test_core_in(dir.path().into());
        crate::test_support::isolate_runtime_path(&core, None);
        core.sessions = crate::session::SessionManager::new(
            core.runtime_shell_env.clone(),
            core.runtime_discovery.clone(),
            Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
        );
        crate::db::set_runtime_override(&core.db, "codex", Some(executable.to_str().unwrap()))
            .unwrap();
        (dir, core)
    }

    #[cfg(unix)]
    fn await_task(core: &AppCore, expected: RuntimeUpdateState) -> RuntimeUpdateTask {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(task) = list(core).into_iter().find(|task| task.state == expected) {
                return task;
            }
            assert!(
                Instant::now() < until,
                "expected {expected:?}, got {:?}",
                list(core)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    #[test]
    fn duplicate_join_input_success_and_finished_output_are_daemon_owned() {
        let (_dir, core) = fixture("#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'codex-cli 0.167.0'; exit; fi\nprintf 'Password: '\nread answer\necho installed\n");
        let first = start(&core, Runtime::Codex).unwrap();
        let joined = start(&core, Runtime::Codex).unwrap();
        assert_eq!(first.id, joined.id);
        assert_eq!(list(&core).len(), 1);
        await_task(&core, RuntimeUpdateState::MayNeedInput);
        core.sessions.desktop_input(&first.id, b"answer\r").unwrap();
        let result = await_task(&core, RuntimeUpdateState::Succeeded);
        assert_eq!(result.installed_version.as_deref(), Some("0.167.0"));
        assert!(
            core.sessions.attach_terminal(&first.id).is_ok(),
            "finished tasks retain their output terminal"
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        while !list(&core).is_empty() {
            assert!(Instant::now() < deadline, "successful tasks did not clear");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(core.sessions.terminal_model(&first.id).is_err());
        core.sessions.drain_terminal_workers();
    }

    #[cfg(unix)]
    #[test]
    fn failure_stays_until_retry_or_dismissal() {
        let (_dir, core) = fixture("#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'codex-cli 0.166.0'; exit; fi\necho 'permission denied'\nexit 243\n");
        let first = start(&core, Runtime::Codex).unwrap();
        let failed = await_task(&core, RuntimeUpdateState::Failed);
        assert_eq!(failed.exit_code, Some(243));
        assert!(failed.message.as_deref().unwrap().contains("243"));
        assert!(core.sessions.attach_terminal(&first.id).is_ok());
        let retry = start(&core, Runtime::Codex).unwrap();
        assert_ne!(retry.id, first.id);
        assert!(core.sessions.terminal_model(&first.id).is_err());
        await_task(&core, RuntimeUpdateState::Failed);
        dismiss(&core, &retry.id).unwrap();
        core.sessions.drain_terminal_workers();
    }

    #[cfg(unix)]
    #[test]
    fn stopping_reprobes_and_retains_only_a_broken_executable() {
        for broken in [false, true] {
            let (dir, core) = fixture("#!/bin/sh\nPATH=\"/usr/bin:/bin${PATH:+:$PATH}\"\nif [ \"$1\" = --version ]; then echo 'codex-cli 0.166.0'; exit; fi\nprintf 'Installing…'\nsleep 60\n");
            let task = start(&core, Runtime::Codex).unwrap();
            if broken {
                std::fs::write(dir.path().join("codex"), "#!/bin/sh\nexit 1\n").unwrap();
            }
            stop(&core, &task.id).unwrap();
            if broken {
                await_task(&core, RuntimeUpdateState::BrokenAfterStop);
                dismiss(&core, &task.id).unwrap();
            } else {
                let until = Instant::now() + Duration::from_secs(10);
                while core
                    .sessions
                    .runtime_updates
                    .lock()
                    .unwrap()
                    .tasks
                    .iter()
                    .any(|entry| entry.id == task.id)
                {
                    assert!(Instant::now() < until);
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            core.sessions.drain_terminal_workers();
        }
    }
    #[cfg(unix)]
    #[test]
    fn dismissing_a_non_task_cannot_discard_a_live_chat() {
        let (dir, core) = fixture("#!/bin/sh\necho 'codex-cli 0.167.0'\n");
        let mut role =
            crate::session::manager::runtime_direct_role("shell", Some("/bin/sh"), None, None)
                .unwrap();
        role.args = vec!["-c".into(), "read -r line".into()];
        let session = core
            .sessions
            .spawn_direct(
                &role,
                crate::session::manager::DirectLaunch {
                    cwd: dir.path().to_str().map(str::to_owned),
                    runtime_direct: true,
                    ..Default::default()
                },
                dir.path(),
                core.db.clone(),
                Arc::new(core.session_events()),
            )
            .unwrap();
        assert!(core.sessions.session_live(&session.id));
        assert!(core.sessions.terminal_model(&session.id).is_ok());
        let client = crate::daemon::InProcessTransport::client(core.clone());
        client.runtime_task_dismiss(&session.id).unwrap();
        assert!(core.sessions.session_live(&session.id));
        assert!(core.sessions.attach_terminal(&session.id).is_ok());
        core.sessions.kill(&session.id).unwrap();
        core.sessions.drain_terminal_workers();
    }

    #[cfg(unix)]
    #[test]
    fn completion_survives_forced_broadcast_lag_and_allows_retry_and_clear() {
        let (_dir, core) =
            fixture("#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'codex-cli 0.167.0'; fi\n");
        let barrier = Arc::new(std::sync::Barrier::new(2));
        core.sessions
            .runtime_updates
            .lock()
            .unwrap()
            .monitor_barrier = Some(barrier.clone());
        let mut events = core.events.subscribe();
        let task = start(&core, Runtime::Codex).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Ok(event) = events.try_recv() {
                if event.name == "session/exit" && event.payload["session_id"] == task.id {
                    break;
                }
            }
            assert!(Instant::now() < deadline, "update process never exited");
            std::thread::sleep(Duration::from_millis(10));
        }
        for index in 0..20_000 {
            core.events.emit("test/flood", &index);
        }
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
        ));
        core.sessions
            .runtime_updates
            .lock()
            .unwrap()
            .monitor_barrier = None;
        barrier.wait();
        await_task(&core, RuntimeUpdateState::Succeeded);
        let retry = start(&core, Runtime::Codex).unwrap();
        assert_ne!(retry.id, task.id);
        await_task(&core, RuntimeUpdateState::Succeeded);
        let deadline = Instant::now() + Duration::from_secs(15);
        while !list(&core).is_empty() {
            assert!(
                Instant::now() < deadline,
                "completed update did not clear after retry"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(core.sessions.terminal_model(&retry.id).is_err());
        core.sessions.drain_terminal_workers();
    }

    #[cfg(unix)]
    fn install_fixture(curl_script: &str) -> (tempfile::TempDir, AppCore) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let curl = dir.path().join("curl");
        std::fs::write(&curl, curl_script).unwrap();
        std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
        for cmd in ["bash", "sh", "cat", "chmod", "stty", "dd", "sleep"] {
            std::os::unix::fs::symlink(format!("/bin/{cmd}"), dir.path().join(cmd)).unwrap();
        }
        let mut core = crate::test_support::test_core_in(dir.path().into());
        core.sessions = crate::session::SessionManager::new(
            core.runtime_shell_env.clone(),
            core.runtime_discovery.clone(),
            Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
        );
        crate::test_support::isolate_runtime_path(&core, Some(dir.path()));
        (dir, core)
    }

    #[cfg(unix)]
    #[test]
    fn install_task_reprobes_and_emits_runtime_changed_on_success() {
        let (_dir, core) = install_fixture(
            r#"#!/bin/sh
echo "bin='${0%/*}'"
cat <<'SCRIPT'
[ ! -t 1 ] || exit 16
[ "$PATH" = "$bin" ] || exit 17
[ -z "$RUNNER_INSTALL_PATH" ] || exit 18
printf '#!/bin/sh\necho 9.9.9\n' > "$bin/pi"
chmod 755 "$bin/pi"
SCRIPT
"#,
        );
        core.runtime_discovery.write().unwrap().checking = true;
        let mut events = core.events.subscribe();
        let started = start_install(&core, Runtime::Pi).unwrap();
        assert_eq!(started.kind, RuntimeTaskKind::Install);
        assert!(started.from_version.is_none());

        let finished = await_task(&core, RuntimeUpdateState::Succeeded);
        assert_eq!(finished.kind, RuntimeTaskKind::Install);
        assert_eq!(finished.installed_version.as_deref(), Some("9.9.9"));

        let mut saw_runtime_changed = false;
        while let Ok(evt) = events.try_recv() {
            if evt.name == "runtime/changed" {
                saw_runtime_changed = true;
            }
        }
        assert!(
            saw_runtime_changed,
            "successful install must emit runtime/changed"
        );

        assert!(core.runtime_discovery.read().unwrap().checking);
        core.runtime_discovery.write().unwrap().checking = false;
        let status = crate::ops::runtime::runtime_status_list(&core).unwrap();
        let pi = status
            .runtimes
            .iter()
            .find(|r| r.name == Runtime::Pi)
            .unwrap();
        assert_eq!(
            pi.state,
            runner_core::protocol::runtime::RuntimeRowState::Detected
        );
        assert_eq!(pi.installed_version.as_deref(), Some("9.9.9"));
        core.sessions.drain_terminal_workers();
    }

    #[cfg(unix)]
    #[test]
    fn install_task_failure_retries_and_stopped_install_clears_without_broken_state() {
        let (dir, core) = install_fixture("#!/bin/sh\necho 'permission denied' >&2\nexit 1\n");
        let failed_start = start_install(&core, Runtime::Pi).unwrap();
        let failed = await_task(&core, RuntimeUpdateState::Failed);
        assert_eq!(failed.id, failed_start.id);
        assert_eq!(failed.kind, RuntimeTaskKind::Install);

        assert_eq!(failed.exit_code, Some(1));
        std::fs::write(dir.path().join("curl"), "#!/bin/sh\nexec sleep 30\n").unwrap();
        let retried = start_install(&core, Runtime::Pi).unwrap();
        assert_ne!(retried.id, failed.id);
        stop(&core, &retried.id).unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if list(&core).is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "stopped install task must clear without BrokenAfterStop, got {:?}",
                list(&core)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        core.sessions.drain_terminal_workers();
    }

    #[test]
    fn install_probe_timeout_gives_copilot_thirty_seconds_and_others_five() {
        assert_eq!(
            install_probe_timeout(Runtime::Copilot),
            Duration::from_secs(30)
        );
        for runtime in Runtime::ALL {
            if runtime != Runtime::Copilot {
                assert_eq!(
                    install_probe_timeout(runtime),
                    crate::runtime_status::versions::PROBE_TIMEOUT,
                    "{runtime}"
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_install_probes_a_new_user_path_before_background_discovery() {
        use crate::shell_path::{DiscoveryOutcome, DiscoveryResult};
        let dir = tempfile::tempdir().unwrap();
        let core = crate::test_support::test_core_in(dir.path().into());
        let bin = dir.path().join("new user path");
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(bin.join("copilot.cmd"), "@echo off\r\necho 1.0.125\r\n").unwrap();
        let runtime = Runtime::Copilot;
        assert_eq!(
            super::super::runtime::runtime_probe_version(&core, runtime),
            None
        );
        let fresh = || DiscoveryResult {
            shell: None,
            env: crate::test_support::isolated_shell_env(Some(&bin)),
            duration_ms: 0,
            outcome: DiscoveryOutcome::WindowsRegistry,
        };
        assert_eq!(
            probe_windows_install(&core, runtime, fresh).as_deref(),
            Some("1.0.125")
        );
        assert!(core.runtime_shell_env.read().unwrap().path.is_none());
        assert_eq!(
            probe_windows_install(&core, runtime, || DiscoveryResult {
                env: crate::test_support::isolated_shell_env(None),
                ..fresh()
            }),
            None
        );
        assert_eq!(
            probe_windows_install(&core, runtime, || DiscoveryResult {
                outcome: DiscoveryOutcome::WindowsRegistryError,
                ..fresh()
            }),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_install_probe_keeps_timeout_policy_and_precedence_including_cached_fallback() {
        use crate::shell_path::{DiscoveryOutcome, DiscoveryResult};
        let dir = tempfile::tempdir().unwrap();
        let cached_dir = dir.path().join("cached");
        let fresh_dir = dir.path().join("fresh");
        let override_dir = dir.path().join("override");
        for path in [&cached_dir, &fresh_dir, &override_dir] {
            std::fs::create_dir(path).unwrap();
        }
        let cached_copilot = cached_dir.join("copilot.cmd");
        let fresh_copilot = fresh_dir.join("copilot.cmd");
        let override_copilot = override_dir.join("copilot-custom.cmd");
        let cached_codex = cached_dir.join("codex.cmd");
        let fresh_codex = fresh_dir.join("codex.cmd");
        for file in [
            &cached_copilot,
            &fresh_copilot,
            &override_copilot,
            &cached_codex,
            &fresh_codex,
        ] {
            std::fs::write(file, "@echo off\r\necho 1.0.125\r\n").unwrap();
        }

        let core = crate::test_support::test_core_in(dir.path().into());
        crate::test_support::isolate_runtime_path(&core, Some(&cached_dir));

        let assert_path_eq = |actual: &str, expected: &std::path::Path| {
            assert!(
                actual.eq_ignore_ascii_case(&expected.display().to_string()),
                "expected {expected:?}, got {actual:?}"
            );
        };

        // 1. Fresh registry PATH beats cached PATH and passes 30s for Copilot, 5s for others.
        let mut seen = None;
        let fresh = || DiscoveryResult {
            shell: None,
            env: crate::test_support::isolated_shell_env(Some(&fresh_dir)),
            duration_ms: 0,
            outcome: DiscoveryOutcome::WindowsRegistry,
        };
        let result =
            probe_windows_install_with(&core, Runtime::Copilot, fresh, |cmd, env, timeout| {
                seen = Some((cmd, env.read().unwrap().path.clone(), timeout));
                Some("1.0.125".into())
            });
        assert_eq!(result.as_deref(), Some("1.0.125"));
        let (cmd, env_path, timeout) = seen.unwrap();
        assert_path_eq(&cmd, &fresh_copilot);
        assert_eq!(env_path.as_deref(), Some(fresh_dir.to_str().unwrap()));
        assert_eq!(timeout, Duration::from_secs(30));
        assert_eq!(
            core.runtime_shell_env.read().unwrap().path.as_deref(),
            Some(cached_dir.to_str().unwrap())
        );

        let mut seen_codex = None;
        probe_windows_install_with(&core, Runtime::Codex, fresh, |cmd, _, timeout| {
            seen_codex = Some((cmd, timeout));
            Some("0.170.0".into())
        });
        let (cmd, timeout) = seen_codex.unwrap();
        assert_path_eq(&cmd, &fresh_codex);
        assert_eq!(timeout, crate::runtime_status::versions::PROBE_TIMEOUT);

        // 2. Fallback to cached PATH on WindowsRegistryError keeps the 30s Copilot timeout.
        let mut seen_reg_err = None;
        probe_windows_install_with(
            &core,
            Runtime::Copilot,
            || DiscoveryResult {
                outcome: DiscoveryOutcome::WindowsRegistryError,
                ..fresh()
            },
            |cmd, env, timeout| {
                seen_reg_err = Some((cmd, env.read().unwrap().path.clone(), timeout));
                Some("1.0.125".into())
            },
        );
        let (cmd, env_path, timeout) = seen_reg_err.unwrap();
        assert_path_eq(&cmd, &cached_copilot);
        assert_eq!(env_path.as_deref(), Some(cached_dir.to_str().unwrap()));
        assert_eq!(timeout, Duration::from_secs(30));

        // 3. Fallback to cached PATH when fresh registry PATH lacks the command also keeps 30s.
        let mut seen_missing_fresh = None;
        probe_windows_install_with(
            &core,
            Runtime::Copilot,
            || DiscoveryResult {
                env: crate::test_support::isolated_shell_env(None),
                ..fresh()
            },
            |cmd, env, timeout| {
                seen_missing_fresh = Some((cmd, env.read().unwrap().path.clone(), timeout));
                Some("1.0.125".into())
            },
        );
        let (cmd, env_path, timeout) = seen_missing_fresh.unwrap();
        assert_path_eq(&cmd, &cached_copilot);
        assert_eq!(env_path.as_deref(), Some(cached_dir.to_str().unwrap()));
        assert_eq!(timeout, Duration::from_secs(30));

        // 4. Cached fallback for non-Copilot keeps the 5s timeout.
        let mut seen_codex_fallback = None;
        probe_windows_install_with(
            &core,
            Runtime::Codex,
            || DiscoveryResult {
                outcome: DiscoveryOutcome::WindowsRegistryError,
                ..fresh()
            },
            |cmd, _, timeout| {
                seen_codex_fallback = Some((cmd, timeout));
                Some("0.170.0".into())
            },
        );
        let (cmd, timeout) = seen_codex_fallback.unwrap();
        assert_path_eq(&cmd, &cached_codex);
        assert_eq!(timeout, crate::runtime_status::versions::PROBE_TIMEOUT);

        // 5. Explicit DB override retains precedence over fresh registry PATH.
        crate::db::set_runtime_override(
            &core.db,
            Runtime::Copilot.key(),
            Some(override_copilot.to_str().unwrap()),
        )
        .unwrap();
        let mut seen_override = None;
        probe_windows_install_with(&core, Runtime::Copilot, fresh, |cmd, _, timeout| {
            seen_override = Some((cmd, timeout));
            Some("1.0.125".into())
        });
        let (cmd, timeout) = seen_override.unwrap();
        assert_path_eq(&cmd, &override_copilot);
        assert_eq!(timeout, Duration::from_secs(30));
    }

    fn write_version_fixture(
        dir: &std::path::Path,
        command: &str,
        version_line: Option<&str>,
        exit: i32,
    ) {
        #[cfg(windows)]
        {
            let path = dir.join(format!("{command}.cmd"));
            let mut script = String::from("@echo off\r\n");
            if let Some(line) = version_line {
                script.push_str(&format!("echo {line}\r\n"));
            }
            script.push_str(&format!("exit /b {exit}\r\n"));
            std::fs::write(path, script).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join(command);
            let mut script = String::from("#!/bin/sh\n");
            if let Some(line) = version_line {
                script.push_str(&format!("echo '{line}'\n"));
            }
            script.push_str(&format!("exit {exit}\n"));
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn insert_running_task(core: &AppCore, id: &str, runtime: Runtime, kind: RuntimeTaskKind) {
        let events: Arc<dyn crate::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
            .unwrap();
        let mut updates = core.sessions.runtime_updates.lock().unwrap();
        updates.tasks.retain(|existing| existing.runtime != runtime);
        updates.tasks.push(RuntimeUpdateTask {
            install_command: None,
            id: id.into(),
            runtime,
            kind,
            from_version: None,
            to_version: None,
            state: RuntimeUpdateState::Running,
            step: String::new(),
            message: None,
            exit_code: None,
            installed_version: None,
            running_sessions: 0,
        });
        updates.changed();
    }

    fn wait_for_probe_settled(
        core: &AppCore,
        events: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
        runtime: Runtime,
        before_seq: u64,
    ) -> Vec<crate::events::AppEvent> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut captured = Vec::new();
        loop {
            while let Ok(evt) = events.try_recv() {
                captured.push(evt);
            }
            let (checking, active_probe, settled_seq) = {
                let state = core.runtime_discovery.read().unwrap();
                (
                    state.checking,
                    state.versions.has_active_probe(runtime)
                        || state.versions.has_in_flight_async(runtime),
                    state.probe_settled_seq(runtime),
                )
            };
            if !checking && !active_probe && settled_seq > before_seq {
                while let Ok(evt) = events.try_recv() {
                    captured.push(evt);
                }
                return captured;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for probe settle for {runtime}: checking={checking} active_probe={active_probe} settled_seq={settled_seq} before_seq={before_seq}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_install_finish_verifies_new_path_refreshes_discovery_and_fills_starter_slots() {
        use crate::shell_path::{DiscoveryOutcome, DiscoveryResult};
        use runner_core::protocol::onboarding::CreateStarterCrewArgs;

        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("GitHubCopilotCLI");
        std::fs::create_dir(&bin).unwrap();
        let core = crate::test_support::test_core_in(dir.path().into());
        crate::test_support::isolate_runtime_path(&core, None);

        let registry_path = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
        {
            let registry_path = Arc::clone(&registry_path);
            core.runtime_discovery
                .write()
                .unwrap()
                .set_test_env_resolver(move || DiscoveryResult {
                    shell: None,
                    env: crate::test_support::isolated_shell_env(
                        registry_path.lock().unwrap().as_deref(),
                    ),
                    duration_ms: 0,
                    outcome: DiscoveryOutcome::WindowsRegistry,
                });
        }

        let copilot_only = CreateStarterCrewArgs {
            default_runtime: None,
            enabled_runtimes: Some(vec![Runtime::Copilot]),
        };
        let initial_proposal =
            crate::ops::onboarding::starter_crew_proposal(&core, copilot_only.clone()).unwrap();
        assert!(initial_proposal.slots.is_empty());

        // Simulate WinGet deploying copilot.cmd and adding its directory to the registry PATH.
        write_version_fixture(&bin, "copilot", Some("GitHub Copilot CLI 1.0.125."), 0);
        *registry_path.lock().unwrap() = Some(bin.clone());

        insert_running_task(
            &core,
            "install-copilot-win",
            Runtime::Copilot,
            RuntimeTaskKind::Install,
        );
        let mut events = core.events.subscribe();
        finish(&core, "install-copilot-win", Some(0), None);

        let finished = list(&core)
            .into_iter()
            .find(|task| task.id == "install-copilot-win")
            .unwrap();
        assert_eq!(finished.state, RuntimeUpdateState::Succeeded);
        assert_eq!(finished.installed_version.as_deref(), Some("1.0.125"));

        // Post-install background discovery must update shell_env, verify Copilot, and fill both starter slots without Recheck.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            while events.try_recv().is_ok() {}
            let status = crate::ops::runtime::runtime_status_list(&core).unwrap();
            let copilot = status
                .runtimes
                .iter()
                .find(|entry| entry.name == Runtime::Copilot)
                .unwrap();
            if !status.shell.checking
                && copilot.state == runner_core::protocol::runtime::RuntimeRowState::Detected
                && copilot.installed_version.as_deref() == Some("1.0.125")
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "post-install discovery did not publish Copilot 1.0.125: checking={} state={:?} version={:?}",
                status.shell.checking,
                copilot.state,
                copilot.installed_version
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(
            core.runtime_shell_env.read().unwrap().path.as_deref(),
            Some(bin.to_str().unwrap())
        );
        let proposal = crate::ops::onboarding::starter_crew_proposal(&core, copilot_only).unwrap();
        assert_eq!(proposal.slots.len(), 2);
        assert_eq!(proposal.slots[0].runtime, Runtime::Copilot);
        assert_eq!(proposal.slots[1].runtime, Runtime::Copilot);
        core.sessions.drain_terminal_workers();
    }

    #[cfg(windows)]
    #[test]
    fn windows_install_finish_coalesces_discovery_when_older_worker_sampled_old_path() {
        use crate::shell_path::{DiscoveryOutcome, DiscoveryResult};
        use runner_core::protocol::onboarding::CreateStarterCrewArgs;

        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("GitHubCopilotCLI");
        std::fs::create_dir(&bin).unwrap();
        let core = crate::test_support::test_core_in(dir.path().into());
        crate::test_support::isolate_runtime_path(&core, None);

        let registry_path = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
        let (old_sampled_tx, old_sampled_rx) = std::sync::mpsc::channel();
        let (old_release_tx, old_release_rx) = std::sync::mpsc::channel();
        let old_gate = Arc::new(std::sync::Mutex::new(Some((
            old_sampled_tx,
            old_release_rx,
        ))));
        {
            let registry_path = Arc::clone(&registry_path);
            let old_gate = Arc::clone(&old_gate);
            core.runtime_discovery
                .write()
                .unwrap()
                .set_test_env_resolver(move || {
                    // Sample the PATH at entry, then pause only the first (stale) worker.
                    let sampled = registry_path.lock().unwrap().clone();
                    let gate = old_gate.lock().unwrap().take();
                    if let Some((sampled_tx, release_rx)) = gate {
                        let _ = sampled_tx.send(());
                        let _ = release_rx.recv();
                    }
                    DiscoveryResult {
                        shell: None,
                        env: crate::test_support::isolated_shell_env(sampled.as_deref()),
                        duration_ms: 0,
                        outcome: DiscoveryOutcome::WindowsRegistry,
                    }
                });
        }

        // Start an older discovery worker requesting Pi models that samples the empty PATH
        // and pauses while checking == true.
        crate::ops::runtime::runtime_refresh(&core, &[Runtime::Pi]).unwrap();
        old_sampled_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("older discovery worker must sample old PATH first");
        assert!(core.runtime_discovery.read().unwrap().checking);

        // WinGet installs Copilot and updates the registry PATH while the older worker is still checking.
        // Place a Pi shim in the same PATH to verify the coalesced follow-up preserves the earlier
        // worker's requested `model_runtimes` (`Runtime::Pi`).
        write_version_fixture(&bin, "copilot", Some("GitHub Copilot CLI 1.0.125."), 0);
        std::fs::write(
            bin.join("pi.cmd"),
            "@echo off\r\nif \"%~1\"==\"--version\" (\r\n  echo 1.5.0\r\n  exit /b 0\r\n)\r\nif \"%~1\"==\"--offline\" (\r\n  echo provider model\r\n  echo deepseek deepseek-chat\r\n  exit /b 0\r\n)\r\nexit /b 1\r\n",
        )
        .unwrap();
        *registry_path.lock().unwrap() = Some(bin.clone());

        let before_seq = core
            .runtime_discovery
            .read()
            .unwrap()
            .probe_settled_seq(Runtime::Copilot);
        insert_running_task(
            &core,
            "install-copilot-behind-checking",
            Runtime::Copilot,
            RuntimeTaskKind::Install,
        );
        let mut events = core.events.subscribe();
        finish(&core, "install-copilot-behind-checking", Some(0), None);
        let finished = list(&core)
            .into_iter()
            .find(|task| task.id == "install-copilot-behind-checking")
            .unwrap();
        assert_eq!(finished.state, RuntimeUpdateState::Succeeded);
        assert_eq!(finished.installed_version.as_deref(), Some("1.0.125"));

        // Release the older worker (which returns the stale empty PATH); the coalesced follow-up must run next.
        old_release_tx.send(()).unwrap();
        wait_for_probe_settled(&core, &mut events, Runtime::Copilot, before_seq);

        assert_eq!(
            core.runtime_shell_env.read().unwrap().path.as_deref(),
            Some(bin.to_str().unwrap())
        );
        let status = crate::ops::runtime::runtime_status_list(&core).unwrap();
        let copilot = status
            .runtimes
            .iter()
            .find(|entry| entry.name == Runtime::Copilot)
            .unwrap();
        assert_eq!(
            copilot.state,
            runner_core::protocol::runtime::RuntimeRowState::Detected
        );
        assert_eq!(copilot.installed_version.as_deref(), Some("1.0.125"));

        let copilot_only = CreateStarterCrewArgs {
            default_runtime: None,
            enabled_runtimes: Some(vec![Runtime::Copilot]),
        };
        let proposal = crate::ops::onboarding::starter_crew_proposal(&core, copilot_only).unwrap();
        assert_eq!(proposal.slots.len(), 2);
        assert_eq!(proposal.slots[0].runtime, Runtime::Copilot);
        assert_eq!(proposal.slots[1].runtime, Runtime::Copilot);

        // Verify the coalesced follow-up preserved `Runtime::Pi` from the older refresh's
        // `model_runtimes` and populated its model catalog.
        let model_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let catalog = crate::ops::runtime::runtime_catalog(&core).unwrap();
            let pi_has_model = catalog
                .iter()
                .find(|entry| entry.name == Runtime::Pi)
                .is_some_and(|entry| {
                    entry
                        .models
                        .iter()
                        .any(|option| option.value == "deepseek/deepseek-chat")
                });
            if pi_has_model {
                break;
            }
            assert!(
                Instant::now() < model_deadline,
                "coalesced post-install discovery dropped Runtime::Pi model refresh"
            );
            while events.try_recv().is_ok() {}
            std::thread::sleep(Duration::from_millis(10));
        }
        core.sessions.drain_terminal_workers();
    }

    #[test]
    fn recheck_retires_only_matching_missing_command_install_after_version_verification() {
        use crate::shell_path::{DiscoveryOutcome, DiscoveryResult};
        use runner_core::protocol::onboarding::CreateStarterCrewArgs;

        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let core = crate::test_support::test_core_in(dir.path().into());
        crate::test_support::isolate_runtime_path(&core, None);

        let resolver_state = Arc::new(std::sync::Mutex::new((
            DiscoveryOutcome::Ok,
            None::<std::path::PathBuf>,
        )));
        let pause_gate = Arc::new(std::sync::Mutex::new(
            None::<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
        ));
        {
            let resolver_state = Arc::clone(&resolver_state);
            let pause_gate = Arc::clone(&pause_gate);
            core.runtime_discovery
                .write()
                .unwrap()
                .set_test_env_resolver(move || {
                    let gate = pause_gate.lock().unwrap().take();
                    if let Some((entered, release)) = gate {
                        let _ = entered.send(());
                        let _ = release.recv();
                    }
                    let (outcome, path) = resolver_state.lock().unwrap().clone();
                    DiscoveryResult {
                        shell: None,
                        env: crate::test_support::isolated_shell_env(path.as_deref()),
                        duration_ms: 0,
                        outcome,
                    }
                });
        }

        let copilot_only = CreateStarterCrewArgs {
            default_runtime: None,
            enabled_runtimes: Some(vec![Runtime::Copilot]),
        };

        // 1. Clean exit with missing command produces the recoverable failure.
        insert_running_task(
            &core,
            "install-t1",
            Runtime::Copilot,
            RuntimeTaskKind::Install,
        );
        finish(&core, "install-t1", Some(0), None);
        let failed = list(&core);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].id, "install-t1");
        assert_eq!(failed[0].state, RuntimeUpdateState::Failed);
        assert_eq!(failed[0].exit_code, Some(0));
        assert!(failed[0].installed_version.is_none());
        assert!(core.sessions.terminal_model("install-t1").is_ok());

        // 2. Detection alone (executable present, --version exits nonzero) must NOT retire T1 or fill starter slots.
        write_version_fixture(&bin, "copilot", None, 1);
        *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, Some(bin.clone()));
        let before_seq = core
            .runtime_discovery
            .read()
            .unwrap()
            .probe_settled_seq(Runtime::Copilot);
        let mut events = core.events.subscribe();
        crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
        wait_for_probe_settled(&core, &mut events, Runtime::Copilot, before_seq);
        let status = crate::ops::runtime::runtime_status_list(&core).unwrap();
        let copilot = status
            .runtimes
            .iter()
            .find(|entry| entry.name == Runtime::Copilot)
            .unwrap();
        assert_eq!(
            copilot.state,
            runner_core::protocol::runtime::RuntimeRowState::Detected
        );
        assert!(copilot.installed_version.is_none());
        assert_eq!(list(&core).len(), 1);
        assert_eq!(list(&core)[0].id, "install-t1");
        assert!(
            crate::ops::onboarding::starter_crew_proposal(&core, copilot_only.clone())
                .unwrap()
                .slots
                .is_empty()
        );

        // 3. Valid supported version on Recheck retires T1 via dismiss (no synthetic Succeeded),
        // discards its terminal, emits task-changed before runtime/changed, and fills starter slots.
        write_version_fixture(&bin, "copilot", Some("GitHub Copilot CLI 1.0.125."), 0);
        let before_seq = core
            .runtime_discovery
            .read()
            .unwrap()
            .probe_settled_seq(Runtime::Copilot);
        let mut events = core.events.subscribe();
        crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
        let captured = wait_for_probe_settled(&core, &mut events, Runtime::Copilot, before_seq);
        assert!(list(&core).is_empty(), "stale failure must be retired");
        assert!(
            core.sessions.terminal_model("install-t1").is_err(),
            "retired task must discard its unlisted terminal"
        );
        let task_events: Vec<(usize, Vec<RuntimeUpdateTask>)> = captured
            .iter()
            .enumerate()
            .filter(|(_, evt)| evt.name == "runtime/task-changed")
            .map(|(idx, evt)| (idx, serde_json::from_value(evt.payload.clone()).unwrap()))
            .collect();
        assert!(
            task_events.iter().all(|(_, tasks)| !tasks
                .iter()
                .any(|t| t.state == RuntimeUpdateState::Succeeded)),
            "recovery must not emit a synthetic Succeeded task: {task_events:?}"
        );
        let retired_idx = task_events
            .iter()
            .find_map(|(idx, tasks)| tasks.is_empty().then_some(*idx))
            .expect("expected runtime/task-changed clearing retired task");
        let last_runtime_changed_idx = captured
            .iter()
            .enumerate()
            .rev()
            .find_map(|(idx, evt)| (evt.name == "runtime/changed").then_some(idx))
            .expect("expected runtime/changed after probe");
        assert!(
            retired_idx < last_runtime_changed_idx,
            "runtime/task-changed ({retired_idx}) must precede final runtime/changed ({last_runtime_changed_idx})"
        );
        let proposal =
            crate::ops::onboarding::starter_crew_proposal(&core, copilot_only.clone()).unwrap();
        assert_eq!(proposal.slots.len(), 2);
        assert_eq!(proposal.slots[0].runtime, Runtime::Copilot);
        assert_eq!(proposal.slots[1].runtime, Runtime::Copilot);

        // 4. Stale Recheck armed for an older task must NEVER clear a newer attempt.
        *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, None);
        crate::test_support::isolate_runtime_path(&core, None);
        insert_running_task(
            &core,
            "install-old",
            Runtime::Copilot,
            RuntimeTaskKind::Install,
        );
        finish(&core, "install-old", Some(0), None);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *pause_gate.lock().unwrap() = Some((entered_tx, release_rx));
        *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, Some(bin.clone()));
        let before_seq = core
            .runtime_discovery
            .read()
            .unwrap()
            .probe_settled_seq(Runtime::Copilot);
        let mut events = core.events.subscribe();
        crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        // While Recheck #1 is paused, a newer Retry attempt fails with a new task ID.
        *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, None);
        insert_running_task(
            &core,
            "install-new",
            Runtime::Copilot,
            RuntimeTaskKind::Install,
        );
        finish(&core, "install-new", Some(0), None);
        *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, Some(bin.clone()));
        release_tx.send(()).unwrap();
        wait_for_probe_settled(&core, &mut events, Runtime::Copilot, before_seq);
        let tasks_after_stale = list(&core);
        assert_eq!(tasks_after_stale.len(), 1);
        assert_eq!(
            tasks_after_stale[0].id, "install-new",
            "stale discovery armed for install-old must not retire install-new"
        );

        // A fresh Recheck AFTER install-new failed DOES retire install-new, even if a
        // trailing `request_probes(..., force = true)` from an older discovery sees an
        // empty PATH while the newer Recheck's resolver is still paused.
        crate::test_support::isolate_runtime_path(&core, None);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *pause_gate.lock().unwrap() = Some((entered_tx, release_rx));
        let before_seq = core
            .runtime_discovery
            .read()
            .unwrap()
            .probe_settled_seq(Runtime::Copilot);
        let mut events = core.events.subscribe();
        crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        crate::runtime_status::versions::request_probes(
            &core.db,
            &core.runtime_shell_env,
            &core.runtime_discovery,
            &core.events,
            &[Runtime::Copilot],
            true,
        );
        release_tx.send(()).unwrap();
        wait_for_probe_settled(&core, &mut events, Runtime::Copilot, before_seq);
        assert!(
            list(&core).is_empty(),
            "trailing forced missing lookup must not strip a newer paused Recheck's pending recovery"
        );

        // 5. Failed discovery (e.g. Timeout / WindowsRegistryError) must not retire a stale failure.
        crate::test_support::isolate_runtime_path(&core, None);
        *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, None);
        insert_running_task(
            &core,
            "install-reg-err",
            Runtime::Copilot,
            RuntimeTaskKind::Install,
        );
        finish(&core, "install-reg-err", Some(0), None);
        crate::test_support::isolate_runtime_path(&core, Some(&bin));
        *resolver_state.lock().unwrap() =
            (DiscoveryOutcome::WindowsRegistryError, Some(bin.clone()));
        let before_seq = core
            .runtime_discovery
            .read()
            .unwrap()
            .probe_settled_seq(Runtime::Copilot);
        let mut events = core.events.subscribe();
        crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
        wait_for_probe_settled(&core, &mut events, Runtime::Copilot, before_seq);
        assert_eq!(list(&core).len(), 1);
        assert_eq!(list(&core)[0].id, "install-reg-err");
        dismiss(&core, "install-reg-err").unwrap();

        // 6. Genuine failures (nonzero exit, actual error, Update failure, active task) stay failed across Recheck.
        *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, Some(bin.clone()));
        for (id, kind, code, err) in [
            ("fail-nonzero", RuntimeTaskKind::Install, Some(23), None),
            (
                "fail-actual-err",
                RuntimeTaskKind::Install,
                Some(0),
                Some("actual installer error".to_string()),
            ),
            (
                "fail-no-code",
                RuntimeTaskKind::Install,
                None,
                Some("spawn failed".to_string()),
            ),
            (
                "fail-update",
                RuntimeTaskKind::Update,
                Some(0),
                Some("update failed".to_string()),
            ),
        ] {
            insert_running_task(&core, id, Runtime::Copilot, kind);
            finish(&core, id, code, err);
            let before_seq = core
                .runtime_discovery
                .read()
                .unwrap()
                .probe_settled_seq(Runtime::Copilot);
            let mut events = core.events.subscribe();
            crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
            wait_for_probe_settled(&core, &mut events, Runtime::Copilot, before_seq);
            assert_eq!(
                list(&core)
                    .iter()
                    .map(|t| t.id.as_str())
                    .collect::<Vec<_>>(),
                vec![id],
                "non-recoverable task {id} must stay failed"
            );
            if kind == RuntimeTaskKind::Install {
                assert!(
                    crate::ops::onboarding::starter_crew_proposal(&core, copilot_only.clone())
                        .unwrap()
                        .slots
                        .is_empty(),
                    "failed native install {id} must keep starter crew empty"
                );
            }
            dismiss(&core, id).unwrap();
        }

        // Active install task stays active across Recheck.
        insert_running_task(
            &core,
            "active-install",
            Runtime::Copilot,
            RuntimeTaskKind::Install,
        );
        let before_seq = core
            .runtime_discovery
            .read()
            .unwrap()
            .probe_settled_seq(Runtime::Copilot);
        let mut events = core.events.subscribe();
        crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
        wait_for_probe_settled(&core, &mut events, Runtime::Copilot, before_seq);
        assert_eq!(list(&core)[0].id, "active-install");
        assert_eq!(list(&core)[0].state, RuntimeUpdateState::Running);
        core.sessions.runtime_updates.lock().unwrap().tasks.clear();
        core.sessions.discard_unlisted_terminal("active-install");

        // 7. Unsupported (below-minimum) versions stay failed in both directions:
        //    (a) missing-command failure + Recheck finds OpenCode 1.2.3 (< 2.1.0)
        //    (b) task already recorded installed_version = Some("1.2.3") + Recheck finds 2.1.0.
        write_version_fixture(&bin, "opencode", Some("1.2.3"), 0);
        crate::test_support::isolate_runtime_path(&core, None);
        *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, None);
        insert_running_task(
            &core,
            "opencode-missing",
            Runtime::OpenCode,
            RuntimeTaskKind::Install,
        );
        finish(&core, "opencode-missing", Some(0), None);
        *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, Some(bin.clone()));
        let before_seq = core
            .runtime_discovery
            .read()
            .unwrap()
            .probe_settled_seq(Runtime::OpenCode);
        let mut events = core.events.subscribe();
        crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
        wait_for_probe_settled(&core, &mut events, Runtime::OpenCode, before_seq);
        assert_eq!(list(&core)[0].id, "opencode-missing");
        dismiss(&core, "opencode-missing").unwrap();

        insert_running_task(
            &core,
            "opencode-too-old",
            Runtime::OpenCode,
            RuntimeTaskKind::Install,
        );
        finish(&core, "opencode-too-old", Some(0), None);
        assert_eq!(list(&core)[0].installed_version.as_deref(), Some("1.2.3"));
        write_version_fixture(&bin, "opencode", Some("2.1.0"), 0);
        let before_seq = core
            .runtime_discovery
            .read()
            .unwrap()
            .probe_settled_seq(Runtime::OpenCode);
        let mut events = core.events.subscribe();
        crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
        wait_for_probe_settled(&core, &mut events, Runtime::OpenCode, before_seq);
        assert_eq!(
            list(&core)[0].id,
            "opencode-too-old",
            "failed install with recorded unsupported version must not be retired"
        );
        dismiss(&core, "opencode-too-old").unwrap();

        // 8. Supported OpenCode Recheck with real model_runtimes where `models::request`
        //    runs `ensure_probed` and supersedes the async probe (both completion orders).
        //    Use an isolated core per order so a background model-query worker from one
        //    iteration can never consume the next iteration's sync probe gate.
        for sync_finishes_first in [true, false] {
            let iter_dir = tempfile::tempdir().unwrap();
            let iter_bin = iter_dir.path().join("bin");
            std::fs::create_dir(&iter_bin).unwrap();
            write_version_fixture(&iter_bin, "opencode", Some("2.1.0"), 0);
            let iter_core = crate::test_support::test_core_in(iter_dir.path().into());
            crate::test_support::isolate_runtime_path(&iter_core, None);

            let iter_resolver_path = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
            {
                let iter_resolver_path = Arc::clone(&iter_resolver_path);
                iter_core
                    .runtime_discovery
                    .write()
                    .unwrap()
                    .set_test_env_resolver(move || {
                        let path = iter_resolver_path.lock().unwrap().clone();
                        DiscoveryResult {
                            shell: None,
                            env: crate::test_support::isolated_shell_env(path.as_deref()),
                            duration_ms: 0,
                            outcome: DiscoveryOutcome::Ok,
                        }
                    });
            }

            let task_id = if sync_finishes_first {
                "opencode-sync-first"
            } else {
                "opencode-async-first"
            };
            insert_running_task(
                &iter_core,
                task_id,
                Runtime::OpenCode,
                RuntimeTaskKind::Install,
            );
            finish(&iter_core, task_id, Some(0), None);
            assert_eq!(list(&iter_core)[0].id, task_id);

            let (async_entered_tx, async_entered_rx) = std::sync::mpsc::channel();
            let (async_release_tx, async_release_rx) = std::sync::mpsc::channel();
            let async_gate = Arc::new(std::sync::Mutex::new(Some((
                async_entered_tx,
                async_release_rx,
            ))));
            iter_core
                .runtime_discovery
                .write()
                .unwrap()
                .set_test_after_async_probe_command(Some(move |rt: Runtime, _: &str| {
                    if rt == Runtime::OpenCode {
                        let next = async_gate.lock().unwrap().take();
                        if let Some((tx, rx)) = next {
                            let _ = tx.send(());
                            let _ = rx.recv();
                        }
                    }
                }));

            let sync_gate_channels = if sync_finishes_first {
                None
            } else {
                let (sync_entered_tx, sync_entered_rx) = std::sync::mpsc::channel();
                let (sync_release_tx, sync_release_rx) = std::sync::mpsc::channel();
                let sync_gate = Arc::new(std::sync::Mutex::new(Some((
                    sync_entered_tx,
                    sync_release_rx,
                ))));
                iter_core
                    .runtime_discovery
                    .write()
                    .unwrap()
                    .set_test_after_sync_probe_command(Some(move |rt: Runtime, _: &str| {
                        if rt == Runtime::OpenCode {
                            let next = sync_gate.lock().unwrap().take();
                            if let Some((tx, rx)) = next {
                                let _ = tx.send(());
                                let _ = rx.recv();
                            }
                        }
                    }));
                Some((sync_entered_rx, sync_release_tx))
            };

            *iter_resolver_path.lock().unwrap() = Some(iter_bin.clone());
            let before_seq = iter_core
                .runtime_discovery
                .read()
                .unwrap()
                .probe_settled_seq(Runtime::OpenCode);
            let mut events = iter_core.events.subscribe();
            crate::ops::runtime::runtime_refresh(&iter_core, &[Runtime::OpenCode]).unwrap();
            async_entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("gated OpenCode async probe must be reached");

            if let Some((sync_entered_rx, sync_release_tx)) = sync_gate_channels {
                // Async probe is held before committing, so `models::request` -> `ensure_probed`
                // deterministically supersedes it and enters the sync probe gate.
                sync_entered_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("gated OpenCode sync probe must be reached");
                // Release the superseded async probe first while the sync probe is still held.
                async_release_tx.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(10);
                while iter_core
                    .runtime_discovery
                    .read()
                    .unwrap()
                    .has_in_flight_version_probe(Runtime::OpenCode)
                {
                    assert!(
                        Instant::now() < deadline,
                        "superseded async probe should finish while sync probe is held"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                // Task must wait for the winning sync probe to commit, then retire once released.
                assert_eq!(list(&iter_core)[0].id, task_id);
                sync_release_tx.send(()).unwrap();
                wait_for_probe_settled(&iter_core, &mut events, Runtime::OpenCode, before_seq);
            } else {
                // Wait for sync probe + detached reconcile to retire the task BEFORE releasing async probe.
                let deadline = Instant::now() + Duration::from_secs(10);
                while !list(&iter_core).is_empty()
                    || iter_core
                        .runtime_discovery
                        .read()
                        .unwrap()
                        .probe_settled_seq(Runtime::OpenCode)
                        <= before_seq
                {
                    assert!(
                        Instant::now() < deadline,
                        "sync probe must retire {task_id} even while superseded async probe is still held"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                async_release_tx.send(()).unwrap();
                let async_deadline = Instant::now() + Duration::from_secs(10);
                while iter_core
                    .runtime_discovery
                    .read()
                    .unwrap()
                    .has_in_flight_version_probe(Runtime::OpenCode)
                {
                    assert!(
                        Instant::now() < async_deadline,
                        "superseded async probe should finish after release"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
            }

            assert!(
                list(&iter_core).is_empty(),
                "OpenCode overlap ({task_id}) must retire stale failure"
            );
            let opencode_only = CreateStarterCrewArgs {
                default_runtime: None,
                enabled_runtimes: Some(vec![Runtime::OpenCode]),
            };
            let proposal =
                crate::ops::onboarding::starter_crew_proposal(&iter_core, opencode_only).unwrap();
            assert_eq!(proposal.slots.len(), 2);
            assert_eq!(proposal.slots[0].runtime, Runtime::OpenCode);
            iter_core.sessions.drain_terminal_workers();
        }

        // 9. Replacing or removing the binary mid-probe must NOT retire the failed task or discard its terminal.
        for remove_binary in [true, false] {
            write_version_fixture(&bin, "copilot", Some("GitHub Copilot CLI 1.0.125."), 0);
            crate::test_support::isolate_runtime_path(&core, None);
            *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, None);
            let task_id = if remove_binary {
                "install-removed-mid-probe"
            } else {
                "install-replaced-mid-probe"
            };
            insert_running_task(&core, task_id, Runtime::Copilot, RuntimeTaskKind::Install);
            finish(&core, task_id, Some(0), None);
            assert!(core.sessions.terminal_model(task_id).is_ok());

            let mutated = Arc::new(std::sync::atomic::AtomicBool::new(false));
            {
                let mutated = Arc::clone(&mutated);
                core.runtime_discovery
                    .write()
                    .unwrap()
                    .set_test_after_async_probe_command(Some(move |rt, command: &str| {
                        if rt == Runtime::Copilot
                            && !mutated.swap(true, std::sync::atomic::Ordering::AcqRel)
                        {
                            if remove_binary {
                                std::fs::remove_file(command).unwrap();
                            } else {
                                // Overwrite with different-length content to guarantee a new fingerprint.
                                #[cfg(windows)]
                                std::fs::write(
                                    command,
                                    "@echo off\r\nrem replaced mid-probe with broken binary\r\nexit /b 1\r\n",
                                )
                                .unwrap();
                                #[cfg(unix)]
                                {
                                    use std::os::unix::fs::PermissionsExt;
                                    std::fs::write(
                                        command,
                                        "#!/bin/sh\n# replaced mid-probe with broken binary\nexit 1\n",
                                    )
                                    .unwrap();
                                    std::fs::set_permissions(
                                        command,
                                        std::fs::Permissions::from_mode(0o755),
                                    )
                                    .unwrap();
                                }
                            }
                        }
                    }));
            }

            *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, Some(bin.clone()));
            let before_seq = core
                .runtime_discovery
                .read()
                .unwrap()
                .probe_settled_seq(Runtime::Copilot);
            let mut events = core.events.subscribe();
            crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
            wait_for_probe_settled(&core, &mut events, Runtime::Copilot, before_seq);
            core.runtime_discovery
                .write()
                .unwrap()
                .set_test_after_async_probe_command(None::<fn(Runtime, &str)>);

            assert!(mutated.load(std::sync::atomic::Ordering::Acquire));
            assert_eq!(
                list(&core)
                    .iter()
                    .map(|t| t.id.as_str())
                    .collect::<Vec<_>>(),
                vec![task_id],
                "stale executable ({task_id}) must not retire failed install"
            );
            assert!(
                core.sessions.terminal_model(task_id).is_ok(),
                "unretired task {task_id} must keep its output terminal"
            );
            dismiss(&core, task_id).unwrap();
        }

        // 10. On Windows, WSL2-configured runtimes stay isolated from native install recovery.
        #[cfg(windows)]
        {
            write_version_fixture(&bin, "codex", Some("codex-cli 0.170.0"), 0);
            crate::test_support::isolate_runtime_path(&core, None);
            *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, None);
            insert_running_task(
                &core,
                "codex-native-missing",
                Runtime::Codex,
                RuntimeTaskKind::Install,
            );
            finish(&core, "codex-native-missing", Some(0), None);

            crate::db::set_runtime_execution_preference(
                &core.db,
                Runtime::Codex,
                runner_core::wsl_paths::ExecutionPreference::Wsl2,
            )
            .unwrap();
            *resolver_state.lock().unwrap() = (DiscoveryOutcome::Ok, Some(bin.clone()));
            let before_seq = core
                .runtime_discovery
                .read()
                .unwrap()
                .probe_settled_seq(Runtime::Codex);
            let mut events = core.events.subscribe();
            crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
            wait_for_probe_settled(&core, &mut events, Runtime::Codex, before_seq);
            assert_eq!(
                list(&core)[0].id,
                "codex-native-missing",
                "WSL2-configured runtime must stay isolated from native install recovery"
            );

            crate::db::set_runtime_execution_preference(
                &core.db,
                Runtime::Codex,
                runner_core::wsl_paths::ExecutionPreference::Native,
            )
            .unwrap();
            let before_seq = core
                .runtime_discovery
                .read()
                .unwrap()
                .probe_settled_seq(Runtime::Codex);
            let mut events = core.events.subscribe();
            crate::ops::runtime::runtime_refresh(&core, &[]).unwrap();
            wait_for_probe_settled(&core, &mut events, Runtime::Codex, before_seq);
            assert!(list(&core).is_empty());
        }

        core.sessions.drain_terminal_workers();
    }

    #[test]
    fn install_task_rejects_missing_tools_and_manual_agents() {
        let empty_dir = tempfile::tempdir().unwrap();
        let core = crate::test_support::test_core();
        crate::test_support::isolate_runtime_path(&core, Some(empty_dir.path()));
        for runtime in [Runtime::Trae, Runtime::Omp] {
            let error = start_install(&core, runtime).unwrap_err();
            assert!(error.to_string().contains("manual"));
        }
        let (runtime, tool) = if cfg!(windows) {
            (Runtime::OpenCode, "npm")
        } else {
            (Runtime::ClaudeCode, "curl")
        };
        let row = super::super::runtime::runtime_status_list(&core)
            .unwrap()
            .runtimes
            .into_iter()
            .find(|r| r.name == runtime)
            .unwrap();
        assert!(row.install_command.is_some());
        assert!(!row.can_install);
        assert_eq!(row.install_missing_tool.as_deref(), Some(tool));
        let error = start_install(&core, runtime).unwrap_err();
        assert!(error.to_string().contains(tool), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn install_task_propagates_all_pipeline_failures_and_rejects_missing_binary() {
        for (script, code) in [
            ("exit 22", 22),
            ("echo 'exit 42'", 42),
            ("echo 'exit 0'", 0),
        ] {
            let (_dir, core) = install_fixture(&format!("#!/bin/sh\n{script}\n"));
            let task = start_install(&core, Runtime::Pi).unwrap();
            assert_eq!(
                task.install_command.as_deref(),
                Some("curl -fsSL https://pi.dev/install.sh | sh")
            );
            let failed = await_task(&core, RuntimeUpdateState::Failed);
            assert_eq!(failed.exit_code, Some(code));
            if code == 0 {
                assert_eq!(
                    failed.message.as_deref(),
                    Some("The installer finished, but pi was not found.")
                );
            }
            core.sessions.drain_terminal_workers();
        }
        let (dir, core) = install_fixture("#!/bin/sh\nexit 0\n");
        std::fs::remove_file(dir.path().join("cat")).unwrap();
        std::os::unix::fs::symlink("/usr/bin/false", dir.path().join("cat")).unwrap();
        start_install(&core, Runtime::Pi).unwrap();
        let failed = await_task(&core, RuntimeUpdateState::Failed);
        assert_ne!(failed.exit_code, Some(0));
        core.sessions.drain_terminal_workers();
    }

    #[cfg(unix)]
    #[test]
    fn install_task_requires_a_supported_version_and_clean_exit() {
        use std::os::unix::fs::PermissionsExt;
        for (exit, probe, version) in [(22, 0, "9.9.9"), (0, 1, "9.9.9"), (0, 0, "1.2.3")] {
            let (dir, core) = install_fixture(&format!("#!/bin/sh\nexit {exit}\n"));
            std::os::unix::fs::symlink("/usr/bin/tar", dir.path().join("tar")).unwrap();
            let binary = dir.path().join("opencode");
            std::fs::write(
                &binary,
                format!("#!/bin/sh\necho {version}\nexit {probe}\n"),
            )
            .unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
            start_install(&core, Runtime::OpenCode).unwrap();
            let failed = await_task(&core, RuntimeUpdateState::Failed);
            assert_eq!(failed.exit_code, Some(exit));
            if version == "1.2.3" {
                assert!(failed.message.as_deref().unwrap().contains("2.1.0"));
            }
            core.sessions.drain_terminal_workers();
        }
    }

    #[cfg(unix)]
    #[test]
    fn install_task_recognizes_single_key_menu_and_password_at_column_zero() {
        for mode in ["-icanon", "-echo"] {
            let (_dir, core) = install_fixture(&format!(
                r#"#!/bin/sh
cat <<'SCRIPT'
stty {mode} < /dev/tty || exit 4
echo Question
dd bs=1 count=1 </dev/tty >/dev/null 2>&1
exit 31
SCRIPT
"#
            ));
            let task = start_install(&core, Runtime::Pi).unwrap();
            let waiting = await_task(&core, RuntimeUpdateState::MayNeedInput);
            assert_eq!(waiting.step, "Question");
            assert_eq!(
                core.sessions
                    .terminal_model(&task.id)
                    .unwrap()
                    .cursor_point()
                    .column
                    .0,
                0
            );
            core.sessions.desktop_input(&task.id, b"n\r").unwrap();
            assert_eq!(
                await_task(&core, RuntimeUpdateState::Failed).exit_code,
                Some(31)
            );
            core.sessions.drain_terminal_workers();
        }
    }

    #[cfg(unix)]
    #[test]
    fn antigravity_update_task_runs_agy_update_without_disable_auto_update_and_reprobes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let version_file = dir.path().join("agy-version");
        std::fs::write(&version_file, "1.5.27\n").unwrap();
        let agy = dir.path().join("agy");
        std::fs::write(
            &agy,
            format!(
                "#!/bin/sh\nPATH=\"/usr/bin:/bin${{PATH:+:$PATH}}\"\nif [ \"$1\" = \"--version\" ]; then\n  cat \"{}\"\n  exit 0\nfi\nif [ \"$1\" = \"update\" ]; then\n  if [ -n \"$AGY_CLI_DISABLE_AUTO_UPDATE\" ]; then\n    echo 'AGY_CLI_DISABLE_AUTO_UPDATE must not be set' >&2\n    exit 9\n  fi\n  printf '1.5.28\\n' > \"{}\"\n  echo 'Updated to 1.5.28'\n  exit 0\nfi\nexit 2\n",
                version_file.display(),
                version_file.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut core = crate::test_support::test_core_in(dir.path().into());
        crate::test_support::isolate_runtime_path(&core, None);
        core.runtime_shell_env
            .write()
            .unwrap()
            .vars
            .insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into());
        core.sessions = crate::session::SessionManager::new(
            core.runtime_shell_env.clone(),
            core.runtime_discovery.clone(),
            Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
        );
        crate::db::set_runtime_override(&core.db, "antigravity", Some(agy.to_str().unwrap()))
            .unwrap();
        assert_eq!(
            crate::ops::runtime::runtime_probe_version(&core, Runtime::Antigravity).as_deref(),
            Some("1.5.27")
        );
        let before = crate::ops::runtime::runtime_status_list(&core)
            .unwrap()
            .runtimes
            .into_iter()
            .find(|r| r.name == Runtime::Antigravity)
            .unwrap();
        assert!(before.below_minimum);

        let started = start(&core, Runtime::Antigravity).unwrap();
        assert_eq!(started.kind, RuntimeTaskKind::Update);
        assert_eq!(started.from_version.as_deref(), Some("1.5.27"));

        let finished = await_task(&core, RuntimeUpdateState::Succeeded);
        assert_eq!(finished.installed_version.as_deref(), Some("1.5.28"));

        let after = crate::ops::runtime::runtime_status_list(&core)
            .unwrap()
            .runtimes
            .into_iter()
            .find(|r| r.name == Runtime::Antigravity)
            .unwrap();
        assert_eq!(after.installed_version.as_deref(), Some("1.5.28"));
        assert!(!after.below_minimum);
        core.sessions.drain_terminal_workers();
    }
}
