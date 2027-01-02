use super::input_writer::{WriteFailure, Written};
use super::*;
use crate::session::pty_runtime::interrupt_key;
pub(crate) use crate::session::state::LocalInputClass;
use crate::session::state::{AgentInputReadiness, InputCheckpoint, CTRL_C_INTERRUPT};
use runner_core::protocol::session::{
    text_has_control_whitespace, validate_raw_input, validate_text_input, ParsedKey,
    SessionOpError, SessionWriteOutcome, SessionWriteOutput,
};
use runner_core::protocol::terminal::{InputEvent, InputKind};
use rusqlite::OptionalExtension;

pub(crate) enum CliWriteKind {
    Text(String),
    Raw(Vec<u8>),
    Key(ParsedKey),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WriteAdmissionRevisions {
    pub(crate) layout_rev: Option<u64>,
    pub(crate) expected_controller_rev: Option<u64>,
}

// Match alacritty's read budget while bounding a single terminal-lock hold.
const MAX_OUTPUT_BURST: usize = 1024 * 1024;
const STARTUP_ERROR_WINDOW: Duration = Duration::from_secs(10);
const EARLY_RESUME_EXIT: Duration = Duration::from_secs(3);

/// Reports whether a resumed conversation still exists, as the runtime's
/// conversation probe sees it; `None` when the runtime cannot tell.
pub(super) type ConversationCheck = Box<dyn FnOnce() -> Option<bool> + Send>;

/// A session with an account origin checks that folder through the adapter's
/// accounts hook; every other chat asks its runtime adapter directly.
#[cfg(test)]
pub(super) fn conversation_exists(
    adapter: &dyn crate::runtimes::RuntimeAdapter,
    account_origin: Option<&Path>,
    cwd: Option<&str>,
    env: &HashMap<String, String>,
    app_data_dir: Option<&Path>,
    key: &str,
) -> Option<bool> {
    conversation_exists_for_target(adapter, account_origin, cwd, env, app_data_dir, key, None)
}

pub(super) fn conversation_exists_for_target(
    adapter: &dyn crate::runtimes::RuntimeAdapter,
    account_origin: Option<&Path>,
    cwd: Option<&str>,
    env: &HashMap<String, String>,
    app_data_dir: Option<&Path>,
    key: &str,
    target: Option<&crate::runtimes::RuntimeTargetContext>,
) -> Option<bool> {
    #[cfg(windows)]
    if let Some(distro) = target.and_then(crate::runtimes::RuntimeTargetContext::wsl_distro) {
        // Never touch `\\wsl.localhost\<distro>\…` when the distro is stopped
        // (e.g. during `early_resume_exit` after `wsl --terminate`), which would
        // cold-boot the distro or misclassify P9NP errors as missing history (#988).
        if !crate::wsl::WslService::is_distro_running_static(distro) {
            return None;
        }
    }
    if !target.is_some_and(crate::runtimes::RuntimeTargetContext::is_wsl) {
        if let (Some(accounts), Some(origin)) = (adapter.accounts(), account_origin) {
            return accounts.conversation_exists_in(origin, cwd, key);
        }
    }
    adapter.conversation_exists(
        key,
        &crate::runtimes::ProbeContext {
            cwd,
            role_env: env,
            app_data_dir,
            target,
        },
    )
}

// `log::set_logger` is once per process and a remote test owns it.
#[cfg(test)]
thread_local! {
    pub(super) static MISSING_CONVERSATION_WARNINGS: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A Resume starting fresh otherwise looks like a success in `runnerd.log`.
pub(super) fn warn_missing_conversation(session_id: &str, key: &str, folder: Option<&Path>) {
    let folder = folder.map_or_else(
        || "the runtime's default folder".to_owned(),
        |folder| folder.display().to_string(),
    );
    let message =
        format!("session {session_id} starts fresh: conversation {key} was not found in {folder}");
    log::warn!("{message}");
    #[cfg(test)]
    MISSING_CONVERSATION_WARNINGS.with_borrow_mut(|warnings| warnings.push(message));
}

pub(super) fn early_resume_exit_warning(
    session_id: &str,
    runtime: &str,
    elapsed: Duration,
    exit_code: Option<i32>,
    conversation: Option<bool>,
    startup_tail: &[u8],
) -> String {
    const MAX_LOG_BYTES: usize = 1024;
    let output = crate::runtimes::custom_flags::strip_ansi(&String::from_utf8_lossy(startup_tail));
    let output = output.replace(char::is_control, " ");
    let output = output.trim();
    let start = output.ceil_char_boundary(output.len().saturating_sub(MAX_LOG_BYTES));
    let conversation = match conversation {
        Some(false) => "missing, clearing its key",
        Some(true) => "present, keeping its key",
        None => "unverified, keeping its key",
    };
    format!(
        "resume of {session_id} ({runtime}) exited after {} ms with exit code {}; conversation {conversation}; output tail={}",
        elapsed.as_millis(),
        exit_code.map_or_else(|| "unavailable".to_owned(), |code| code.to_string()),
        &output[start..],
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RuntimeStatusOutcome {
    Exited(i32),
    StillAlive,
    Unavailable,
    MissingSession,
    QueryError,
}

fn automatic_resume_exit_reason(
    was_killed: bool,
    shutting_down: bool,
    windows_session_end: bool,
    resume_failed: bool,
    wsl_distro_stopped: bool,
    classified_reason: Option<&'static str>,
    status_outcome: RuntimeStatusOutcome,
) -> &'static str {
    if windows_session_end {
        "windows_session_end"
    } else if was_killed {
        if shutting_down {
            "daemon_shutdown"
        } else {
            "stopped"
        }
    } else if shutting_down {
        "daemon_shutdown"
    } else if resume_failed {
        "missing_conversation"
    } else if wsl_distro_stopped {
        "wsl_distro_stopped"
    } else if let Some(reason) = classified_reason {
        reason
    } else {
        match status_outcome {
            RuntimeStatusOutcome::Exited(0) => "clean_exit",
            RuntimeStatusOutcome::Exited(_) => "nonzero_exit",
            RuntimeStatusOutcome::StillAlive => "stream_closed_while_alive",
            RuntimeStatusOutcome::Unavailable => "exit_status_unavailable",
            RuntimeStatusOutcome::MissingSession => "runtime_session_missing",
            RuntimeStatusOutcome::QueryError => "status_query_error",
        }
    }
}

pub(super) fn automatic_resume_exit_log(
    session_id: &str,
    runtime: &str,
    final_status: crate::model::SessionStatus,
    elapsed: Duration,
    exit_code: Option<i32>,
    reason: &str,
) -> String {
    let status = match final_status {
        crate::model::SessionStatus::Running => "running",
        crate::model::SessionStatus::Stopped => "stopped",
        crate::model::SessionStatus::Crashed => "crashed",
    };
    format!(
        "resume-on-launch exit: session={session_id} runtime={runtime} status={status} elapsed_ms={} exit_code={} reason={reason}",
        elapsed.as_millis(),
        exit_code.map_or_else(|| "unavailable".to_owned(), |code| code.to_string()),
    )
}

pub(crate) fn classify_local_input(bytes: &[u8]) -> Option<LocalInputClass> {
    if bytes.is_empty() {
        return None;
    }
    if bytes == b"\r" || interrupt_key(bytes) == Some(CTRL_C_INTERRUPT) {
        return Some(LocalInputClass::ClearPending);
    }
    if bytes == b"\x16" || bytes.starts_with(b"\x1b[200~") {
        return Some(LocalInputClass::SetPending);
    }
    if bytes.starts_with(b"\x1b") {
        return Some(LocalInputClass::ActivityOnly);
    }
    if bytes
        .iter()
        .any(|byte| matches!(byte, 0x20..=0x7e | 0x80..=0xff))
    {
        Some(LocalInputClass::SetPending)
    } else {
        Some(LocalInputClass::ActivityOnly)
    }
}

#[cfg(test)]
pub(super) fn update_local_input_state(
    state: &mut SessionState,
    input_class: Option<LocalInputClass>,
    now: Instant,
) -> bool {
    state
        .model
        .apply(
            SessionEvent::DraftInput(input_class),
            crate::session::state::Now {
                monotonic: now,
                wall_millis: 0,
            },
        )
        .input_cleared
}

impl SessionManager {
    /// Target-aware variant of [`Self::probe_env`]: seeds WSL2 probes from the
    /// distro's captured Linux login-shell env instead of host Windows `shell_env`
    /// so Windows `CODEX_HOME`/`CLAUDE_CONFIG_DIR` never corrupt Linux path lookups (#988).
    pub(super) fn probe_env_for_target(
        &self,
        adapter: &dyn crate::runtimes::RuntimeAdapter,
        role_env: &HashMap<String, String>,
        wsl_env: Option<&crate::wsl::WslSessionEnv>,
    ) -> HashMap<String, String> {
        if let Some(wsl_env) = wsl_env {
            let mut env: HashMap<String, String> = if adapter.probe_uses_shell_env() {
                wsl_env
                    .env
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            } else {
                HashMap::new()
            };
            env.extend(role_env.clone());
            return env;
        }
        self.probe_env(adapter, role_env)
    }

    /// The environment a runtime's conversation probe reads, matching the
    /// one its agent was spawned with.
    pub(super) fn probe_env(
        &self,
        adapter: &dyn crate::runtimes::RuntimeAdapter,
        role_env: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        if !adapter.probe_uses_shell_env() {
            return role_env.clone();
        }
        let mut env: HashMap<String, String> = self
            .shell_env
            .read()
            .expect("runtime shell environment lock poisoned")
            .vars
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        env.extend(role_env.clone());
        env
    }

    /// Forwarder thread shared by `spawn`, `spawn_direct`, and `resume`.
    /// Drains the runtime's `OutputStream` into the terminal sink,
    /// then on channel close queries the runtime for the
    /// final exit code, flips the DB row, emits `session/exit`, and
    /// clears the live handle. `kill` joins this handle so
    /// `mission_stop` gets the no-lying-about-termination contract.
    // The thread genuinely needs every one of these — session_id /
    // mission_id for event payloads, runtime_session for status
    // queries, output for the input stream, pool for the DB row
    // update, events for emitter dispatch, role for the
    // post-reap activity recompute, emit_ctx for the synthetic
    // session_status events the forwarder appends to the mission's
    // event log (issue #124). Bundling into a Context struct just
    // moves the same arity to the call site without buying clarity.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_forwarder_thread(
        self: &Arc<Self>,
        session_id: String,
        row_started_at: String,
        mission_id: Option<String>,
        rt_session: RuntimeSession,
        output: OutputStream,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        role: impl Into<Option<Role>>,
        resume_check: Option<ConversationCheck>,
        emit_activity: bool,
        emit_ctx: Option<ForwarderEmitCtx>,
    ) -> thread::JoinHandle<()> {
        self.start_forwarder_thread_with_launch_resume(
            session_id,
            row_started_at,
            mission_id,
            rt_session,
            output,
            pool,
            events,
            role,
            resume_check,
            false,
            emit_activity,
            emit_ctx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_forwarder_thread_with_launch_resume(
        self: &Arc<Self>,
        session_id: String,
        row_started_at: String,
        mission_id: Option<String>,
        rt_session: RuntimeSession,
        output: OutputStream,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        role: impl Into<Option<Role>>,
        resume_check: Option<ConversationCheck>,
        automatic_resume: bool,
        emit_activity: bool,
        emit_ctx: Option<ForwarderEmitCtx>,
    ) -> thread::JoinHandle<()> {
        // Only a terminal pane or drawer runs without a role.
        let role = role.into();
        // Native program status can start a turn without a forwarder AgentEvent.
        let codex_start_turn = (mission_id.is_none()
            && role
                .as_ref()
                .is_some_and(|role| role.runtime == Runtime::Codex.key()))
        .then(|| {
            self.session_state(&session_id)
                .map_or(0, |state| state.lock().unwrap().turn_started)
        });
        let manager_t: Arc<SessionManager> = Arc::clone(self);
        let started_at = std::time::Instant::now();
        // Capture the cancellation flag before moving `output` into
        // the thread. `kill` flips this flag so the consumer
        // breaks out within ~500ms even if the reader/EOF
        // disconnect path stalls.
        let stop = output.stop_flag();
        thread::spawn(move || {
            // Drain PTY output until the runtime closes the channel
            // OR `kill` flips the stop flag. Stream chunks flow to
            // the terminal sink. StatusTransition is routed
            // into either the mission event log or a direct-chat
            // live status event so the UI sees busy/idle flips.
            //
            // Failure bookkeeping for `session_status` emission lives
            // here on the consumer's stack — single-threaded access,
            // no atomics. `drop_streak` resets on each successful
            // append; `drop_total` is a lifetime counter logged at
            // recovery.
            let mut drop_streak: u64 = 0;
            let mut drop_total: u64 = 0;
            let mut pending = None;
            let mut startup_tail = Vec::new();
            let mut turn_started = false;
            let runtime = role
                .as_ref()
                .map_or(Runtime::Shell.key(), |role| role.runtime.as_str());
            let mut first_turn_pending = role.is_some();
            loop {
                if stop.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                if role.is_some() {
                    manager_t.expire_submit_busy(&session_id, &stop, events.as_ref());
                    manager_t.release_settled_startup(
                        &session_id,
                        &stop,
                        super::super::clock::now(),
                    );
                }
                // recv_timeout also drives the first-turn deadline when output is silent.
                if first_turn_pending {
                    first_turn_pending = manager_t.deliver_pending_first_turn(&session_id, &[]);
                }
                let next = pending
                    .take()
                    .map(Ok)
                    .unwrap_or_else(|| output.recv_timeout(Duration::from_millis(500)));
                let terminal = match &next {
                    Ok(RuntimeOutput::TerminalEvent(event)) => Some(*event),
                    _ => None,
                };
                let next = next.map(|output| match output {
                    RuntimeOutput::TerminalEvent(event) => RuntimeOutput::StatusTransition {
                        state: event.state(),
                        source: crate::session::state::StatusSource::Forwarder,
                    },
                    other => other,
                });
                match next {
                    Ok(RuntimeOutput::TerminalEvent(_)) => unreachable!(),
                    Ok(RuntimeOutput::Stream(mut bytes)) => {
                        while bytes.len() < MAX_OUTPUT_BURST {
                            let next = output.try_recv();
                            match next {
                                Ok(RuntimeOutput::Stream(next))
                                    if bytes.len() + next.len() <= MAX_OUTPUT_BURST =>
                                {
                                    bytes.extend(next);
                                }
                                Ok(next) => {
                                    pending = Some(next);
                                    break;
                                }
                                Err(_) => break,
                            }
                        }
                        if role.is_some() {
                            if started_at.elapsed() < STARTUP_ERROR_WINDOW {
                                startup_tail.extend_from_slice(&bytes);
                                if startup_tail.len() > 8192 {
                                    startup_tail.drain(..startup_tail.len() - 8192);
                                }
                            }
                            manager_t.startup_output(
                                &session_id,
                                &stop,
                                &bytes,
                                super::super::clock::now(),
                            );
                        }
                        manager_t.ingest_output_for_launch(
                            &session_id,
                            mission_id.as_deref(),
                            &bytes,
                            events.as_ref(),
                            Some(&stop),
                        );
                        if first_turn_pending {
                            first_turn_pending =
                                manager_t.deliver_pending_first_turn(&session_id, &bytes);
                        }
                    }
                    Ok(RuntimeOutput::AgentEvent {
                        event,
                        feedback: reply,
                    }) => {
                        turn_started |= has_started_turn(&event);
                        let feedback = manager_t.publish_model_event_for_launch(
                            &session_id,
                            SessionEvent::Agent { event, live: true },
                            Some(&stop),
                            events.as_ref(),
                        );
                        if let Some(reply) = reply {
                            let _ = reply.send(feedback);
                        }
                    }
                    Ok(RuntimeOutput::ConversationStart(key)) => {
                        let result = (|| -> Result<()> {
                            let mut mission = None;
                            let mut replaced_key = false;
                            let updated = manager_t.report_key(
                                &session_id,
                                PersistKey {
                                    key: (!key.is_empty()).then_some(key),
                                    generation: row_started_at.clone(),
                                    origin: KeyOrigin::Rekeyed,
                                },
                                |effect| {
                                    let conn = pool.get()?;
                                    let Some(row) =
                                        crate::repo::session::get_row(&conn, &session_id)?
                                    else {
                                        return Ok(false);
                                    };
                                    mission = row.mission_id;
                                    if row.agent_session_key == effect.key {
                                        return Ok(false);
                                    }
                                    replaced_key = row.agent_session_key.is_some();
                                    Self::write_key_effect(&conn, &session_id, effect)
                                },
                            )?;
                            if updated {
                                if replaced_key {
                                    manager_t.publish_model_event_for_launch(
                                        &session_id,
                                        SessionEvent::Agent {
                                            event: crate::session::state::agent::AgentEvent::ProgramSessionStarted {
                                                conversation_changed: true,
                                                compacted: false,
                                            },
                                            live: true,
                                        },
                                        Some(&stop),
                                        events.as_ref(),
                                    );
                                }
                                events.updated(&SessionUpdatedEvent {
                                    session_id: session_id.clone(),
                                    mission_id: mission,
                                });
                            }
                            Ok(())
                        })();
                        if let Err(error) = result {
                            log::warn!("rekey agent session {session_id}: {error}");
                        }
                    }
                    Ok(RuntimeOutput::StatusBridgeFailed) => {
                        manager_t.publish_model_event_for_launch(
                            &session_id,
                            SessionEvent::BridgeFailed { live: true },
                            Some(&stop),
                            events.as_ref(),
                        );
                    }
                    Ok(RuntimeOutput::StatusTransition { state, source }) => {
                        if let Some(ctx) = emit_ctx.as_ref() {
                            let changed = if let Some(event) = terminal {
                                manager_t.note_terminal_event(&session_id, event)
                            } else {
                                manager_t.note_forwarder_transition(&session_id, state, source)
                            };
                            if !changed {
                                continue;
                            }
                            events.status(&SessionActivityEvent {
                                session_id: session_id.clone(),
                                state,
                                source,
                                status: manager_t.agent_status(&session_id),
                                program_done: false,
                                program_idle_completed: false,
                            });
                            let outcome = ctx.try_append_session_status(
                                state,
                                source,
                                &manager_t.agent_status(&session_id),
                            );
                            match outcome {
                                AppendOutcome::Ok => {
                                    if drop_streak > 0 {
                                        log::info!(
                                            "session_status emit recovered for {session_id} \
                                             after {drop_streak} dropped events \
                                             ({drop_total} total this session)",
                                        );
                                    }
                                    drop_streak = 0;
                                }
                                AppendOutcome::Contended | AppendOutcome::Failed => {
                                    drop_streak += 1;
                                    drop_total += 1;
                                    if drop_streak_is_loggable(drop_streak) {
                                        log::error!(
                                            "session_status emit failing for {session_id}; \
                                             {drop_streak} events dropped in a row \
                                             ({drop_total} total this session)",
                                        );
                                    }
                                }
                            }
                        } else {
                            if let Some(event) = terminal {
                                manager_t.publish_direct_terminal_event(
                                    &session_id,
                                    event,
                                    events.as_ref(),
                                );
                            } else {
                                manager_t.publish_direct_activity(
                                    &session_id,
                                    state,
                                    source,
                                    events.as_ref(),
                                );
                            }
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }

            // Channel closed — query the runtime for the final child
            // status to recover an exit code. `Ok(None)` means the
            // runtime session is gone; we still need to flip the DB
            // row, just without an exit code.
            let (status_outcome, exit_code) = match manager_t.runtime.status(&rt_session) {
                Ok(Some(status)) => match status.exit_code {
                    Some(code) => (RuntimeStatusOutcome::Exited(code), Some(code)),
                    None if status.alive => (RuntimeStatusOutcome::StillAlive, None),
                    None => (RuntimeStatusOutcome::Unavailable, None),
                },
                Ok(None) => (RuntimeStatusOutcome::MissingSession, None),
                Err(_) => (RuntimeStatusOutcome::QueryError, None),
            };
            let success = exit_code == Some(0);

            // Best-effort: tear down the PTY child now that the
            // output channel closed. Skipped if `kill` already did it.
            let _ = manager_t.runtime.stop(&rt_session);

            let was_killed = manager_t.take_killed_for_generation(&session_id, &stop);
            let shutting_down = manager_t.is_shutting_down();
            manager_t.remove_handle_system_prompt(&session_id, &stop);
            #[cfg(test)]
            let elapsed = started_at.elapsed() + manager_t.forwarder_elapsed_offset();
            #[cfg(not(test))]
            let elapsed = started_at.elapsed();
            let early_resume_exit =
                resume_check.is_some() && !success && !was_killed && elapsed < EARLY_RESUME_EXIT;
            #[cfg(windows)]
            let mut session_end = manager_t.session_end.exit();
            #[cfg(windows)]
            let windows_session_end = session_end.preserve_key();
            #[cfg(not(windows))]
            let windows_session_end = false;
            let early_resume_exit = early_resume_exit && !windows_session_end;
            // An early exit alone does not prove the runtime rejected the
            // conversation, so only a probe that finds it gone drops the key.
            let conversation = if early_resume_exit {
                resume_check.and_then(|check| check())
            } else {
                None
            };
            let resume_failed = early_resume_exit && conversation == Some(false);
            if early_resume_exit {
                let warning = early_resume_exit_warning(
                    &session_id,
                    runtime,
                    elapsed,
                    exit_code,
                    conversation,
                    &startup_tail,
                );
                log::warn!("{warning}");
                #[cfg(test)]
                manager_t.record_early_resume_exit_warning(warning);
            }
            let final_status = if success || was_killed {
                crate::model::SessionStatus::Stopped
            } else {
                crate::model::SessionStatus::Crashed
            };
            let mut checkout_failed = false;
            let mut closed_shell = false;
            let mut reconcile = |clear_key: bool| -> Result<bool> {
                let mut conn = pool.get().inspect_err(|_| {
                    checkout_failed = true;
                })?;
                #[cfg(windows)]
                {
                    session_end.snapshot = crate::repo::session::get_row(&conn, &session_id)?;
                }
                let changed = if clear_key {
                    crate::repo::session::set_crashed_clearing_key(&conn, &session_id, Utc::now())?
                } else {
                    crate::repo::session::set_exit_status(
                        &conn,
                        &session_id,
                        final_status,
                        Utc::now(),
                    )?
                };
                if Runtime::parse(runtime).is_some_and(Runtime::is_shell) && mission_id.is_none() {
                    let resume: bool = conn
                        .query_row(
                            "SELECT resume_on_launch != 0 FROM sessions WHERE id = ?1",
                            [&session_id],
                            |row| row.get(0),
                        )
                        .optional()?
                        .unwrap_or(false);
                    #[cfg(windows)]
                    let resume = resume || session_end.preserve_key();
                    if !resume {
                        crate::ops::session::close_shell_row(&mut conn, &session_id)?;
                        closed_shell = true;
                    }
                }
                Ok(changed > 0)
            };
            let result = if resume_failed {
                manager_t.report_key(
                    &session_id,
                    PersistKey {
                        key: None,
                        generation: row_started_at.clone(),
                        origin: KeyOrigin::Assigned,
                    },
                    |_| reconcile(true),
                )
            } else {
                reconcile(false)
            };
            if let Err(error) = result {
                if checkout_failed {
                    log::warn!("session exit reconciliation pool checkout failed for {session_id}: {error}");
                } else {
                    log::warn!("session exit reconciliation failed for {session_id}: {error}");
                }
            }
            #[cfg(windows)]
            let wsl_crashed_distro = (final_status == crate::model::SessionStatus::Crashed)
                .then(|| {
                    session_end
                        .snapshot
                        .as_ref()
                        .and_then(|row| match row.execution_target() {
                            runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, .. } => {
                                Some(distro)
                            }
                            runner_core::wsl_paths::ExecutionTarget::Native => None,
                        })
                })
                .flatten();
            // Drop `session_end` BEFORE running any `wsl.exe` check so Windows
            // shutdown exit guards never block waiting on a slow WSL probe (#988).
            #[cfg(windows)]
            drop(session_end);
            #[cfg(windows)]
            let mut wsl_distro_stopped = false;
            #[cfg(not(windows))]
            let wsl_distro_stopped = false;
            #[cfg(windows)]
            if let Some(distro) = wsl_crashed_distro
                && manager_t.wsl().is_distro_confirmed_stopped(&distro)
            {
                wsl_distro_stopped = true;
                // Distro confirmed absent from a successful running-list check:
                // drop stale warm envs, record confirmed stop, invalidate cached
                // WSL status, and notify the UI so recovery copy reflects the
                // confirmed stop rather than an ordinary crash (#988 SF-8).
                manager_t.wsl().forget_distro_env(&distro);
                manager_t.wsl().mark_distro_confirmed_stopped(&distro);
                manager_t.wsl().invalidate_status_snapshot_cache();
                manager_t.wsl().emit_runtime_changed();
            }
            if resume_failed {
                events.warning(&WarningEvent {
                    session_id: session_id.clone(),
                    mission_id: mission_id.clone(),
                    kind: "resume_failed".into(),
                    message: format!(
                        "Could not resume the previous {} conversation; the next launch will start fresh.",
                        runtime
                    ),
                });
            } else if early_resume_exit {
                events.warning(&WarningEvent {
                    session_id: session_id.clone(),
                    mission_id: mission_id.clone(),
                    kind: "resume_exited".into(),
                    message: format!(
                        "The {} agent exited while resuming its conversation; Resume will try it again.",
                        runtime
                    ),
                });
            }
            if let Some(role) = role.as_ref().filter(|_| emit_activity) {
                emit_role_activity(&pool, role, events.as_ref());
            }
            manager_t.record_exit_status(
                &session_id,
                exit_code,
                final_status == crate::model::SessionStatus::Crashed,
            );
            let mut runtime_probe_cleared = false;
            let mut classified_reason: Option<&'static str> = None;
            if role.is_some()
                && exit_code.is_some_and(|code| code != 0)
                && !was_killed
                && elapsed < STARTUP_ERROR_WINDOW
                && !turn_started
            {
                let output = String::from_utf8_lossy(&startup_tail);
                let adapter = manager_t.runtime_adapter(runtime);
                if let Some(before) = codex_start_turn
                    && let Some(diagnostic) =
                        crate::runtimes::codex::workspace_connection_error(&output)
                    && let Some(state) = manager_t.session_state(&session_id)
                {
                    let mut state = state.lock().unwrap();
                    if state.turn_started == before {
                        classified_reason = Some("codex_workspace_error");
                        state.model.apply(
                            SessionEvent::CodexWorkspaceError(
                                runner_core::protocol::CodexWorkspaceError {
                                    started_at: row_started_at,
                                    diagnostic,
                                },
                            ),
                            super::super::clock::state_now(),
                        );
                    }
                } else if let Some(error) = adapter.classify_startup_error(&output) {
                    classified_reason = Some("startup_error");
                    if adapter.catalog().is_some_and(|catalog| {
                        crate::runtime_status::withholds_below_minimum(&catalog)
                    }) {
                        runtime_probe_cleared =
                            manager_t
                                .discovery_state
                                .write()
                                .is_ok_and(|mut discovery| {
                                    discovery.versions.clear_runtime_probe(error.runtime)
                                });
                    }
                    if let Some(state) = manager_t.session_state(&session_id) {
                        state.lock().unwrap().model.apply(
                            SessionEvent::StartupError(error),
                            super::super::clock::state_now(),
                        );
                    }
                }
            }
            if runtime_probe_cleared {
                if let Some(events) = manager_t.runtime_events.read().unwrap().as_ref() {
                    events.emit("runtime/changed", &());
                }
            }
            if automatic_resume {
                let reason = automatic_resume_exit_reason(
                    was_killed,
                    shutting_down,
                    windows_session_end,
                    resume_failed,
                    wsl_distro_stopped,
                    classified_reason,
                    status_outcome,
                );
                let message = automatic_resume_exit_log(
                    &session_id,
                    runtime,
                    final_status,
                    elapsed,
                    exit_code,
                    reason,
                );
                if final_status == crate::model::SessionStatus::Crashed {
                    log::warn!("{message}");
                } else {
                    log::info!("{message}");
                }
                #[cfg(test)]
                manager_t.record_automatic_resume_exit_log(message);
            }
            events.exit(&ExitEvent {
                session_id: session_id.clone(),
                mission_id: mission_id.clone(),
                exit_code,
                success,
            });
            let _ = manager_t.forget_runtime_handle_for_generation(
                &session_id,
                &rt_session,
                Some(&stop),
            );
            if closed_shell {
                manager_t.remove_session_uploads(&session_id);
                manager_t.forget_session_state(&session_id);
            }
        })
    }

    pub(super) fn deliver_pending_first_turn(
        self: &Arc<Self>,
        session_id: &str,
        bytes: &[u8],
    ) -> bool {
        struct FirstTurnFlightGuard {
            manager: Arc<SessionManager>,
            session_id: String,
            stop: Arc<AtomicBool>,
        }

        impl Drop for FirstTurnFlightGuard {
            fn drop(&mut self) {
                let cleared = self
                    .manager
                    .session_state(&self.session_id)
                    .is_some_and(|session| {
                        let mut state = session.lock().unwrap();
                        let Some(handle) = state
                            .handle
                            .as_mut()
                            .filter(|h| Arc::ptr_eq(&h.stop, &self.stop))
                        else {
                            return false;
                        };
                        handle.pending_first_turn.take().is_some()
                    });
                if cleared {
                    self.manager.notify_delivery_event(
                        &self.session_id,
                        router::SessionDeliveryEvent::StartupReady,
                    );
                }
            }
        }

        let Some(state) = self.session_state(session_id) else {
            return false;
        };
        let gate = state.lock().unwrap().delivery_gate.clone();
        let mut cancelled = false;
        let launch = {
            let delivery = gate.state.lock().unwrap();
            let mut state = state.lock().unwrap();
            if state.killed {
                return false;
            }
            let needs_you = state.model.status().observation.needs_you();
            let codex_blocked = state.codex_input.blocks_input()
                || (state.model.is_codex()
                    && needs_you
                    && state.model.status().observation.program_status.is_some());
            let codex_revision = state.codex_input.revision;
            let Some(handle) = state.handle.as_mut() else {
                return false;
            };
            let Some(pending) = handle.pending_first_turn.as_mut() else {
                return false;
            };
            if pending.in_flight {
                return false;
            }
            let seen = pending.readiness.observe(bytes);
            if codex_blocked {
                return true;
            }
            if pending.generic_paste
                && ((delivery.generation, delivery.next_ticket) != pending.start_revision
                    || needs_you)
            {
                handle.pending_first_turn = None;
                cancelled = true;
                None
            } else {
                let ready = seen.into_iter().any(|seen| seen);
                let timed_out = Instant::now() >= pending.deadline;
                if !ready && !timed_out {
                    return true;
                }
                pending.in_flight = true;
                Some((
                    std::mem::take(&mut pending.body),
                    pending.uses_authoritative_turn_start,
                    pending.generic_paste,
                    pending.start_revision,
                    codex_revision,
                    seen[0],
                    !ready && timed_out,
                    Arc::clone(&handle.stop),
                ))
            }
        };
        if cancelled {
            self.notify_delivery_event(session_id, router::SessionDeliveryEvent::StartupReady);
            return false;
        }
        let Some((
            raw_body,
            uses_authoritative_turn_start,
            generic_paste,
            start_revision,
            codex_revision,
            bracketed,
            timed_out,
            stop,
        )) = launch
        else {
            return false;
        };
        if timed_out {
            log::warn!(
                "no TUI readiness signal for {session_id}; delivering first turn after timeout"
            );
        }
        let payload = if bracketed {
            format!("\x1b[200~{raw_body}\x1b[201~")
        } else {
            raw_body.clone()
        };
        let (mgr, id) = (Arc::clone(self), session_id.to_owned());
        let flight_guard = FirstTurnFlightGuard {
            manager: Arc::clone(self),
            session_id: session_id.to_owned(),
            stop: Arc::clone(&stop),
        };
        // The Enter delay and retry loop must not stall terminal output or hold the session lock.
        #[cfg(test)]
        let worker_guard = self.track_pending_first_turn_worker();
        thread::spawn(move || {
            let _flight = flight_guard;
            #[cfg(test)]
            let _guard = worker_guard;
            if let Err(err) = mgr.deliver_pending_first_turn_loop(
                &id,
                payload.as_bytes(),
                &raw_body,
                uses_authoritative_turn_start,
                generic_paste,
                start_revision,
                codex_revision,
                &stop,
            ) {
                log::warn!("first-turn delivery failed for {id}: {err}");
            }
        });
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn deliver_pending_first_turn_loop(
        &self,
        session_id: &str,
        payload: &[u8],
        raw_body: &str,
        uses_authoritative_turn_start: bool,
        generic_paste: bool,
        start_revision: (u64, u64),
        codex_revision: u64,
        stop: &Arc<AtomicBool>,
    ) -> Result<()> {
        let Some(session) = self.session_state(session_id) else {
            return Ok(());
        };
        let gate = session.lock().unwrap().delivery_gate.clone();
        let live = |s: &SessionState| {
            !stop.load(Ordering::Relaxed)
                && s.codex_input.revision == codex_revision
                && !s.codex_input.blocks_input()
                && !s.killed
                && s.handle
                    .as_ref()
                    .is_some_and(|h| Arc::ptr_eq(&h.stop, stop))
        };
        // Queue the initial paste under the same gate/state snapshot as `start_ticket` so
        // concurrent human input cannot interleave ahead of it, then wait outside both locks.
        let (input, paste, start, mut probe) = {
            let d = gate.state.lock().unwrap();
            let s = session.lock().unwrap();
            let Some(h) = live(&s).then(|| s.handle.as_ref()).flatten() else {
                return Ok(());
            };
            if generic_paste
                && ((d.generation, d.next_ticket) != start_revision
                    || s.model.status().observation.needs_you())
            {
                return Ok(());
            }
            let before_rows = s
                .terminal
                .as_ref()
                .map(|terminal| terminal.input_rows())
                .unwrap_or_default();
            let probe = (!before_rows.is_empty())
                .then(|| runner_terminal::delivery_probe::InputProbe::new(before_rows, raw_body));
            let input = self.input_writer(h);
            let paste = input.push(payload)?;
            (
                input,
                paste,
                (d.generation, d.next_ticket, s.turn_started),
                probe,
            )
        };
        self.report_overdue(session_id, paste.wait()?);

        #[cfg(test)]
        let (delay, retry, timeout) = *self.pending_first_turn_timing.lock().unwrap();
        #[cfg(not(test))]
        let (delay, retry, timeout) = (
            Duration::from_millis(300),
            Duration::from_millis(1500),
            Duration::from_secs(30),
        );
        let started = Instant::now();
        let (deadline, mut next_tick, mut armed_once) = (started + timeout, started + delay, false);
        let mut enter_baseline_busy_seq: Option<u64> = None;
        loop {
            let mut d = gate.state.lock().unwrap();
            while !stop.load(Ordering::Relaxed)
                && (d.generation, d.next_ticket) == (start.0, start.1)
            {
                match next_tick.checked_duration_since(Instant::now()) {
                    Some(rem) if !rem.is_zero() => d = gate.ready.wait_timeout(d, rem).unwrap().0,
                    _ => break,
                }
            }
            let (write, armed) = {
                let mut s = session.lock().unwrap();
                if (d.generation, d.next_ticket, s.turn_started) != start || !live(&s) {
                    return Ok(());
                }
                if generic_paste && s.model.status().observation.needs_you() {
                    return Ok(());
                }
                let baseline_confirmed = armed_once
                    && !uses_authoritative_turn_start
                    && s.model.status().observation.program_status.is_none()
                    && (enter_baseline_busy_seq
                        .is_some_and(|seq| s.model.baseline_busy_seq() != seq)
                        || probe.as_ref().is_some_and(|probe| {
                            s.terminal.as_ref().is_some_and(|terminal| {
                                probe.state(&terminal.input_rows())
                                    == runner_terminal::delivery_probe::ProbeState::Cleared
                            })
                        }));
                if baseline_confirmed {
                    return Ok(());
                }
                if Instant::now() >= deadline {
                    drop((s, d));
                    #[cfg(test)]
                    self.pending_first_turn_timeout_warnings
                        .lock()
                        .unwrap()
                        .push(session_id.to_owned());
                    if !self.release_stalled_first_turn(
                        session_id,
                        stop,
                        startup::StartupTimeoutReason::WindowsPaste(timeout),
                    ) {
                        log::warn!(
                            "first-turn submission for {session_id} not confirmed within {}s",
                            timeout.as_secs()
                        );
                    }
                    return Ok(());
                }
                if !armed_once && !s.model.status().observation.needs_you() {
                    if let (Some(probe), Some(terminal)) = (probe.as_mut(), s.terminal.as_ref()) {
                        probe.locate(&terminal.input_rows());
                    }
                    enter_baseline_busy_seq = Some(s.model.baseline_busy_seq());
                }
                let write = (!s.model.status().observation.needs_you())
                    .then(|| input.push(b"\r"))
                    .transpose()?;
                let armed = (write.is_some() && !armed_once).then(|| {
                    let prev = s.model.input_checkpoint();
                    s.model.apply(
                        SessionEvent::ArmCompletion,
                        crate::session::clock::state_now(),
                    );
                    (prev, s.model.input_checkpoint())
                });
                (write, armed)
            };
            drop(d);
            if let Some(write) = write {
                let written = write.wait().inspect_err(|_| {
                    if let Some((prev, after)) = armed {
                        Self::roll_back_input(&session, prev, after);
                    }
                })?;
                self.report_overdue(session_id, written);
                if !armed_once {
                    armed_once = true;
                    self.capture_codex_session_key(session_id);
                }
            }
            next_tick = (Instant::now() + retry).min(deadline);
        }
    }

    /// Write raw bytes to the session's stdin. Used for keystroke
    /// passthrough from the GPUI terminal — small chunks, no embedded
    /// newlines. Routed through `runtime.send_bytes` so each byte
    /// lands without bracketed-paste markers.
    ///
    /// Multi-line prompt blocks (the system_prompt injection on
    /// fresh spawn) should go through `inject_paste` instead so the
    /// agent's TUI sees them as one paste rather than 50
    /// keystrokes that might trigger an early submit on the first
    /// `\n`.
    pub fn inject_stdin(&self, session_id: &str, bytes: &[u8]) -> Result<()> {
        let written = self.live_input_writer(session_id)?.push(bytes)?.wait()?;
        self.report_overdue(session_id, written);
        if bytes == b"\r" {
            self.capture_codex_session_key(session_id);
        }
        Ok(())
    }

    /// A terminal's reply to a query from its program. A released terminal's late reply is
    /// dropped, so it cannot reach a terminal installed after it.
    pub(super) fn inject_reply(
        &self,
        session_id: &str,
        terminal: &Arc<runner_terminal::terminal::TerminalModel>,
        bytes: &[u8],
    ) -> Result<()> {
        let write = {
            let state = self
                .session_state(session_id)
                .ok_or_else(|| Error::msg(format!("session not found: {session_id}")))?;
            let state = state.lock().unwrap();
            if !state
                .terminal
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, terminal))
            {
                return Err(Error::msg(format!("terminal released: {session_id}")));
            }
            let handle = state
                .handle
                .as_ref()
                .ok_or_else(|| Error::msg(format!("session not found: {session_id}")))?;
            self.input_writer(handle).push(bytes)?
        };
        let written = write.wait()?;
        self.report_overdue(session_id, written);
        Ok(())
    }

    /// An overdue write stands, so its caller carries on as if it were written, but the person
    /// learns that the session stopped reading its input.
    pub(super) fn report_overdue(&self, session_id: &str, written: Written) {
        let Written::Overdue(message) = written else {
            return;
        };
        if let Some(events) = self.runtime_events.read().unwrap().as_ref() {
            events.emit(
                "session/input-error",
                &serde_json::json!({ "session_id": session_id, "message": message }),
            );
        }
    }

    fn live_input_writer(&self, session_id: &str) -> Result<Arc<input_writer::InputWriter>> {
        let state = self
            .session_state(session_id)
            .ok_or_else(|| Error::msg(format!("session not found: {session_id}")))?;
        let state = state.lock().unwrap();
        state
            .handle
            .as_ref()
            .map(|handle| self.input_writer(handle))
            .ok_or_else(|| Error::msg(format!("session not found: {session_id}")))
    }

    /// Undo what a dropped input changed in the model and no later event has changed since.
    fn roll_back_input(
        session: &Mutex<SessionState>,
        before: InputCheckpoint,
        after: InputCheckpoint,
    ) {
        session.lock().unwrap().model.apply(
            SessionEvent::InputWriteFailed {
                before: Box::new(before),
                after: Box::new(after),
            },
            crate::session::clock::state_now(),
        );
    }

    /// Return whether a live PTY has handed control to a foreground process
    /// other than its spawned shell. Unknown or stopped sessions are safe to
    /// close without a foreground-process confirmation.
    pub fn has_foreground_process(&self, session_id: &str) -> Result<bool> {
        let Ok(rt_session) = self.live_runtime_session(session_id) else {
            return Ok(false);
        };
        Ok(self
            .runtime
            .has_foreground_process(&rt_session)?
            .unwrap_or(false))
    }

    pub fn inject_reserved(&self, session_id: &str, token: u64, bytes: &[u8]) -> Result<bool> {
        let Some(session) = self.session_state(session_id) else {
            return Ok(false);
        };
        let gate = session.lock().unwrap().delivery_gate.clone();
        let delivery = gate.state.lock().unwrap();
        let mut session = session.lock().unwrap();
        if !delivery.in_flight
            || delivery.generation != token
            || delivery.codex_revision != session.codex_input.revision
            || session.codex_input.blocks_input()
            || session.model.status().observation.needs_you()
        {
            return Ok(false);
        }
        let Some(input) = session
            .handle
            .as_ref()
            .map(|handle| self.input_writer(handle))
        else {
            return Ok(false);
        };
        if bytes != b"\r" {
            session.delivery_line = std::str::from_utf8(bytes).ok().map(str::to_owned);
            session.delivery_prompted = false;
        }
        if let Some(terminal) = &session.terminal {
            if bytes == b"\r" {
                terminal.track_delivery_submit();
            } else if let Ok(text) = std::str::from_utf8(bytes) {
                terminal.track_delivery_input(text);
            }
        }
        let write = input.push(bytes);
        drop(session);
        drop(delivery);
        let written = write?.wait()?;
        self.report_overdue(session_id, written);
        if bytes == b"\r" {
            self.capture_codex_session_key(session_id);
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn cli_write_checked_with_hooks(
        &self,
        session_id: &str,
        expected_started_at: DateTime<Utc>,
        revisions: WriteAdmissionRevisions,
        kind: CliWriteKind,
        events: &dyn SessionEvents,
        before_admission: impl FnOnce(),
        before_final_push: impl FnOnce(),
    ) -> std::result::Result<SessionWriteOutput, SessionOpError> {
        // Validate input upfront before touching any session locks.
        match &kind {
            CliWriteKind::Text(text) => {
                validate_text_input(text).map_err(SessionOpError::Usage)?;
            }
            CliWriteKind::Raw(bytes) => {
                validate_raw_input(bytes).map_err(SessionOpError::Usage)?;
            }
            CliWriteKind::Key(_) => {}
        }

        let Some(session) = self.session_state(session_id) else {
            return Err(SessionOpError::Refused(format!(
                "session {session_id} is no longer live"
            )));
        };

        before_admission();

        // Canonical lock order:
        // terminal_control -> delivery_gate.state -> session -> ModelActor -> pending_desktop_input -> InputWriter.state.
        let control = self.terminal_control.lock().unwrap();
        let gate = session.lock().unwrap().delivery_gate.clone();
        let mut delivery = gate.state.lock().unwrap();
        let mut state = session.lock().unwrap();

        if let Some(expected_layout_rev) = revisions.layout_rev {
            if self.control_group_revision.load(Ordering::Acquire) != expected_layout_rev {
                return Err(SessionOpError::Refused(
                    "session scope or layout changed before admission".into(),
                ));
            }
        }
        if state.killed || state.resuming || state.pending_spawn {
            return Err(SessionOpError::Refused(format!(
                "session {session_id} is stopping or restarting"
            )));
        }
        let Some(handle) = state.handle.as_ref() else {
            return Err(SessionOpError::Refused(format!(
                "session {session_id} is no longer live"
            )));
        };
        if handle.stop.load(Ordering::Acquire) {
            return Err(SessionOpError::Refused(format!(
                "session {session_id} is stopping"
            )));
        }
        if handle.started_at != Some(expected_started_at) {
            return Err(SessionOpError::Refused(format!(
                "session {session_id} was restarted since target resolution"
            )));
        }
        if state.controller != terminal::Controller::Desktop {
            return Err(SessionOpError::Refused(
                "session is not under local desktop control".into(),
            ));
        }
        if revisions
            .expected_controller_rev
            .is_some_and(|expected| expected != state.controller_revision)
        {
            return Err(SessionOpError::Refused(
                "session control changed before admission".into(),
            ));
        }
        if control.compositions.contains_key(session_id) {
            return Err(SessionOpError::Refused(
                "session has active input composition".into(),
            ));
        }
        if delivery.in_flight || delivery.next_ticket != delivery.next_served {
            return Err(SessionOpError::Refused(
                "session has conflicting input or delivery in flight".into(),
            ));
        }
        if self.has_pending_desktop_input(session_id)
            || state
                .terminal_input
                .as_ref()
                .is_some_and(terminal::TerminalInput::has_pending)
        {
            return Err(SessionOpError::Refused(
                "session has desktop input in flight".into(),
            ));
        }
        let Some(terminal) = state.terminal.clone() else {
            return Err(SessionOpError::Refused(format!(
                "terminal model is unavailable for session {session_id}"
            )));
        };
        let Some(snap) = terminal.try_input_snapshot() else {
            return Err(SessionOpError::Refused(format!(
                "terminal model is stopped for session {session_id}"
            )));
        };
        if snap.observation.composing {
            return Err(SessionOpError::Refused(
                "session has active input composition".into(),
            ));
        }

        let is_shell = state.is_shell_runtime || state.model.is_shell();
        if !is_shell {
            if handle.startup.is_some() || handle.pending_first_turn.is_some() {
                return Err(SessionOpError::Refused("agent is still starting up".into()));
            }
            if state.codex_input.blocks_input() || state.model.status().observation.needs_you() {
                return Err(SessionOpError::Refused(
                    "agent is waiting for human interaction in its terminal".into(),
                ));
            }
            let now = crate::session::clock::now();
            if state
                .model
                .has_recent_local_input(now, Some(snap.observation))
            {
                return Err(SessionOpError::Refused(
                    "recent terminal typing is still settling; try again after typing stops".into(),
                ));
            }
            if state.model.unsent_notice()
                || snap.unsent_notice
                || snap.observation.state == runner_terminal::input_state::InputState::Unsent
            {
                return Err(SessionOpError::Refused(
                    "an unsubmitted inbox notice or report occupies the composer".into(),
                ));
            }
            match state.model.agent_input_readiness() {
                AgentInputReadiness::Idle => match &kind {
                    CliWriteKind::Text(_) | CliWriteKind::Raw(_) => {
                        if state.model.has_detected_draft(Some(snap.observation)) {
                            return Err(SessionOpError::Refused(
                                "the agent has an unsent draft; inspect the composer before sending a key".into(),
                            ));
                        }
                    }
                    CliWriteKind::Key(_) => {}
                },
                AgentInputReadiness::Working => match &kind {
                    CliWriteKind::Key(parsed) if parsed.is_working_agent_allowed() => {}
                    CliWriteKind::Key(_) => {
                        return Err(SessionOpError::Refused(
                            "agent is working; only Ctrl+C or Escape is allowed during an active turn".into(),
                        ));
                    }
                    CliWriteKind::Text(_) | CliWriteKind::Raw(_) => {
                        return Err(SessionOpError::Refused(
                            "agent is working; wait for it to become idle before sending input"
                                .into(),
                        ));
                    }
                },
                AgentInputReadiness::Unknown => {
                    return Err(SessionOpError::Refused(
                        "agent readiness is unknown; inspect the session before sending input"
                            .into(),
                    ));
                }
            }
        }

        let (bytes, cli_input, input_class, submitted, cancel) = match kind {
            CliWriteKind::Text(text) => {
                let bracketed = snap
                    .mode
                    .contains(runner_terminal::TerminalModeFlags::BRACKETED_PASTE);
                if !bracketed && text_has_control_whitespace(&text) {
                    return Err(SessionOpError::Refused(
                        "bracketed paste mode is off; text containing tab, CR, or LF is refused (use send-key or --raw --stdin)".into(),
                    ));
                }
                let bytes = runner_terminal::mappings::encode_paste(&text, bracketed);
                (
                    bytes,
                    runner_terminal::terminal::CliInput::Event(InputEvent::Paste { text }),
                    Some(LocalInputClass::SetPending),
                    false,
                    false,
                )
            }
            CliWriteKind::Raw(bytes) => {
                // Classify raw payloads strictly on raw bytes (never decode UTF-8 or synthesize
                // replacement text or submissions), preserving exact writer bytes and printable
                // ASCII/Unicode draft tracking via byte-compared screen probes.
                let has_printable_or_high_byte = |slice: &[u8]| {
                    slice
                        .iter()
                        .any(|&b| matches!(b, 0x20..=0x7e | 0x80..=0xff))
                };

                let (cli_input, input_class, cancel) =
                    if interrupt_key(&bytes) == Some(CTRL_C_INTERRUPT) {
                        (
                            runner_terminal::terminal::CliInput::Event(InputEvent::Key {
                                kind: InputKind::Cancel,
                            }),
                            Some(LocalInputClass::ClearPending),
                            true,
                        )
                    } else {
                        let may_leave_draft = if bytes.starts_with(b"\x1b[200~")
                            && bytes.ends_with(b"\x1b[201~")
                            && bytes.len() >= 12
                        {
                            has_printable_or_high_byte(&bytes[6..bytes.len() - 6])
                        } else {
                            !bytes.starts_with(b"\x1b")
                                && !bytes.iter().any(|&b| matches!(b, 0x00 | 0x1b | b'\r'))
                                && has_printable_or_high_byte(&bytes)
                        };
                        let class = if may_leave_draft {
                            LocalInputClass::SetPending
                        } else {
                            LocalInputClass::ActivityOnly
                        };
                        (
                            runner_terminal::terminal::CliInput::RawBytes(bytes.clone()),
                            Some(class),
                            interrupt_key(&bytes).is_some(),
                        )
                    };
                (bytes, cli_input, input_class, false, cancel)
            }
            CliWriteKind::Key(parsed) => {
                let key_char = parsed.key_char();
                let Some(bytes) = runner_terminal::mappings::encode_key(
                    &parsed.key,
                    parsed.ctrl,
                    parsed.alt,
                    parsed.shift,
                    key_char.as_deref(),
                    snap.mode,
                ) else {
                    return Err(SessionOpError::Usage("unsupported key combination".into()));
                };
                let key_kind = runner_terminal::mappings::classify_key(
                    snap.mode,
                    &parsed.key,
                    parsed.ctrl,
                    parsed.alt,
                    parsed.shift,
                    key_char.as_deref(),
                );
                let submitted = matches!(key_kind, InputKind::Submit);
                let cancel =
                    matches!(key_kind, InputKind::Cancel) || interrupt_key(&bytes).is_some();
                let input_class = match &key_kind {
                    InputKind::Submit | InputKind::Cancel => Some(LocalInputClass::ClearPending),
                    InputKind::Content { .. } => Some(LocalInputClass::SetPending),
                    InputKind::Edit | InputKind::Navigate => Some(LocalInputClass::ActivityOnly),
                };
                (
                    bytes,
                    runner_terminal::terminal::CliInput::Event(InputEvent::Key { kind: key_kind }),
                    input_class,
                    submitted,
                    cancel,
                )
            }
        };

        before_final_push();

        let input = self.input_writer(handle);
        let bytes_written = bytes.len();
        // Serialize the final pending-desktop-input check with `push_when_idle` so a
        // connection reader registering a desktop frame after `try_input_snapshot`
        // cannot be overtaken by this CLI write.
        let write = {
            let pending_desktop = self.pending_desktop_input.lock().unwrap();
            if pending_desktop.get(session_id).copied().unwrap_or(0) > 0
                || state
                    .terminal_input
                    .as_ref()
                    .is_some_and(terminal::TerminalInput::has_pending)
            {
                return Err(SessionOpError::Refused(
                    "session has desktop input in flight".into(),
                ));
            }
            match input.push_when_idle(&bytes) {
                Ok(Some(write)) => write,
                Ok(None) => {
                    return Err(SessionOpError::Refused(
                        "session has another input write in progress".into(),
                    ));
                }
                Err(error) => {
                    return Err(SessionOpError::Refused(error.to_string()));
                }
            }
        };

        // Admitted: claim a delivery-gate ticket so router delivery, resubmit, and
        // desktop input cannot interleave while this write waits on the PTY.
        let generation = delivery.generation;
        delivery.next_ticket = delivery.next_ticket.wrapping_add(1);

        let previous = state.model.input_checkpoint();
        let mission_status_sink = state.mission_status_sink.clone();
        let mission_scoped = handle.mission_id.is_some();
        let effects = state.model.apply(
            SessionEvent::Input {
                class: input_class,
                submitted,
                cancel,
            },
            crate::session::clock::state_now(),
        );
        let transition = effects
            .publication
            .map(|(act_state, source)| SessionActivityEvent {
                session_id: session_id.to_string(),
                state: act_state,
                source,
                status: state.model.status().clone(),
                program_done: false,
                program_idle_completed: false,
            });
        let input_cleared = effects
            .input_cleared
            .then_some(router::SessionDeliveryEvent::ReadinessChanged);
        let applied = state.model.input_checkpoint();

        // Record in TerminalModel before dropping `state` so input observation is ordered
        // ahead of PTY echo fed by `ingest_output_for_launch`, without persisting to fixture files.
        let (recorded_observation, cli_rollback) = match terminal.record_cli_input(cli_input) {
            Some((obs, rollback)) => (obs, Some(rollback)),
            None => (None, None),
        };

        drop(state);
        drop(delivery);
        drop(control);

        let result = match write.wait_checked() {
            Ok(Written::Done) => Ok(SessionWriteOutput {
                session_id: session_id.to_owned(),
                outcome: SessionWriteOutcome::Written,
                bytes_written,
            }),
            Ok(Written::Overdue(_)) => Err(SessionOpError::Unknown(
                "the PTY write timed out; input may still arrive; inspect the session before retrying"
                    .into(),
            )),
            Err(WriteFailure::NotStarted(error)) => Err(SessionOpError::Refused(error.to_string())),
            Err(WriteFailure::Uncertain(_)) => Err(SessionOpError::Unknown(
                "the session write failed after admission; delivery is uncertain; inspect the session before retrying"
                    .into(),
            )),
        };

        let not_started = matches!(result, Err(SessionOpError::Refused(_)));
        let mut delivery = gate.state.lock().unwrap();
        let current = delivery.generation == generation;
        let still_live = current && {
            let s = session.lock().unwrap();
            !s.killed && s.handle.is_some()
        };
        if not_started {
            if current {
                Self::roll_back_input(&session, previous, applied);
            }
            if let Some(rollback) = cli_rollback {
                terminal.rollback_cli_input(rollback);
            }
        }
        if current {
            delivery.next_served = delivery.next_served.wrapping_add(1);
            delivery.skip_cancelled_tickets();
        }
        let input_queue_drained = current && delivery.next_served == delivery.next_ticket;
        let publish_effects = !not_started && still_live;
        let successful_clear = publish_effects && input_cleared.is_some();
        gate.ready.notify_all();
        drop(delivery);

        if input_queue_drained && !successful_clear {
            self.notify_delivery_event(session_id, router::SessionDeliveryEvent::InputQueueDrained);
        }

        if publish_effects {
            terminal.publish_input(recorded_observation);
            if submitted {
                self.capture_codex_session_key(session_id);
            }
            if let Some(event) = input_cleared {
                self.notify_delivery_event(session_id, event);
            }
            if let Some(transition) = transition.as_ref() {
                if let Some(sink) = mission_status_sink.as_ref() {
                    events.status(transition);
                    if let Err(error) = sink.append_session_status(
                        SessionActivityState::Busy,
                        StatusSource::InputSubmit,
                        &self.agent_status(session_id),
                    ) {
                        log::error!(
                            "append input-submit session_status failed for {session_id}: {error}"
                        );
                    }
                } else if !mission_scoped {
                    events.status(transition);
                }
            }
        }

        result
    }

    pub fn inject_direct_stdin(
        &self,
        session_id: &str,
        bytes: &[u8],
        events: &dyn SessionEvents,
    ) -> Result<()> {
        self.inject_direct_stdin_with_wait_timeout(
            session_id,
            bytes,
            events,
            DIRECT_INPUT_GATE_TIMEOUT,
            None,
        )
    }

    /// Input from the session's terminal input worker, on that worker's thread. Input from a
    /// worker the session has since retired is refused, so it cannot reach a later handle.
    pub(super) fn inject_terminal_input(
        &self,
        session_id: &str,
        bytes: &[u8],
        events: &dyn SessionEvents,
    ) -> Result<()> {
        self.inject_direct_stdin_with_wait_timeout(
            session_id,
            bytes,
            events,
            DIRECT_INPUT_GATE_TIMEOUT,
            Some(thread::current().id()),
        )
    }

    pub(super) fn inject_direct_stdin_with_wait_timeout(
        &self,
        session_id: &str,
        bytes: &[u8],
        events: &dyn SessionEvents,
        wait_timeout: Duration,
        worker: Option<thread::ThreadId>,
    ) -> Result<()> {
        let submitted = bytes == b"\r";
        let input_class = classify_local_input(bytes);
        let session = self
            .session_state(session_id)
            .ok_or_else(|| Error::msg(format!("session not found: {session_id}")))?;
        let gate = session.lock().unwrap().delivery_gate.clone();
        let mut delivery = gate.state.lock().unwrap();
        let generation = delivery.generation;
        let ticket = delivery.next_ticket;
        delivery.next_ticket = delivery.next_ticket.wrapping_add(1);
        let deadline = Instant::now() + wait_timeout;
        while delivery.generation == generation
            && (delivery.in_flight || delivery.next_served != ticket)
        {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                delivery.cancelled_tickets.insert(ticket);
                delivery.skip_cancelled_tickets();
                gate.ready.notify_all();
                return Err(Error::DirectInputTimeout {
                    session_id: session_id.to_string(),
                    timeout_ms: wait_timeout.as_millis() as u64,
                });
            }
            let (next, wait) = gate.ready.wait_timeout(delivery, remaining).unwrap();
            delivery = next;
            if wait.timed_out()
                && delivery.generation == generation
                && (delivery.in_flight || delivery.next_served != ticket)
            {
                delivery.cancelled_tickets.insert(ticket);
                delivery.skip_cancelled_tickets();
                gate.ready.notify_all();
                return Err(Error::DirectInputTimeout {
                    session_id: session_id.to_string(),
                    timeout_ms: wait_timeout.as_millis() as u64,
                });
            }
        }
        if delivery.generation != generation {
            return Err(Error::msg(format!(
                "session changed while input was queued: {session_id}"
            )));
        }

        let queued = (|| {
            let mut session = session.lock().unwrap();
            if worker.is_some_and(|worker| {
                session
                    .terminal_input_worker
                    .as_ref()
                    .is_none_or(|current| current.thread().id() != worker)
            }) {
                return Err(Error::msg(format!("terminal input closed: {session_id}")));
            }
            let input = session
                .handle
                .as_ref()
                .map(|handle| self.input_writer(handle))
                .ok_or_else(|| Error::msg(format!("session not found: {session_id}")))?;
            let previous = session.model.input_checkpoint();
            let mission_status_sink = session.mission_status_sink.clone();
            let mission_scoped = session
                .handle
                .as_ref()
                .is_some_and(|handle| handle.mission_id.is_some());
            let effects = session.model.apply(
                SessionEvent::Input {
                    class: input_class,
                    submitted,
                    cancel: interrupt_key(bytes).is_some(),
                },
                crate::session::clock::state_now(),
            );
            let transition = effects
                .publication
                .map(|(state, source)| SessionActivityEvent {
                    session_id: session_id.to_string(),
                    state,
                    source,
                    status: session.model.status().clone(),
                    program_done: false,
                    program_idle_completed: false,
                });
            let input_cleared = effects
                .input_cleared
                .then_some(router::SessionDeliveryEvent::ReadinessChanged);
            let applied = session.model.input_checkpoint();
            let write = match input.push(bytes) {
                Ok(write) => write,
                Err(error) => {
                    session.model.apply(
                        SessionEvent::InputWriteFailed {
                            before: Box::new(previous),
                            after: Box::new(applied),
                        },
                        crate::session::clock::state_now(),
                    );
                    return Err(error);
                }
            };
            Ok((
                write,
                previous,
                applied,
                (
                    transition,
                    mission_status_sink,
                    mission_scoped,
                    input_cleared,
                ),
            ))
        })();
        // The ticket stays unserved until the write settles, so delivery still sees this input
        // pending, but nothing holds the gate or the session while the bytes are written.
        drop(delivery);
        let mut dropped = None;
        let outcome = queued.and_then(|(write, previous, applied, effects)| match write.wait() {
            Ok(Written::Done) => Ok(effects),
            // The bytes arrive once the agent reads again, so the input stands.
            Ok(Written::Overdue(message)) => {
                events.input_error(session_id, &message);
                Ok(effects)
            }
            Err(error) => {
                dropped = Some((previous, applied));
                Err(error)
            }
        });

        let mut delivery = gate.state.lock().unwrap();
        let current = delivery.generation == generation;
        // A stopped or replaced process has a model the input never touched.
        if let Some((previous, applied)) = dropped.filter(|_| current) {
            Self::roll_back_input(&session, previous, applied);
        }
        if current {
            delivery.next_served = delivery.next_served.wrapping_add(1);
            delivery.skip_cancelled_tickets();
        }
        let input_queue_drained = current && delivery.next_served == delivery.next_ticket;
        let successful_clear = outcome
            .as_ref()
            .is_ok_and(|(_, _, _, input_cleared)| input_cleared.is_some());
        gate.ready.notify_all();
        drop(delivery);
        if input_queue_drained && !successful_clear {
            self.notify_delivery_event(session_id, router::SessionDeliveryEvent::InputQueueDrained);
        }
        let (transition, mission_status_sink, mission_scoped, input_cleared) = outcome?;
        if submitted {
            self.capture_codex_session_key(session_id);
        }
        if let Some(event) = input_cleared {
            self.notify_delivery_event(session_id, event);
        }
        if let Some(transition) = transition.as_ref() {
            if let Some(sink) = mission_status_sink.as_ref() {
                events.status(transition);
                if let Err(error) = sink.append_session_status(
                    SessionActivityState::Busy,
                    StatusSource::InputSubmit,
                    &self.agent_status(session_id),
                ) {
                    log::error!(
                        "append input-submit session_status failed for {session_id}: {error}"
                    );
                }
            } else if !mission_scoped {
                events.status(transition);
            }
        }
        Ok(())
    }

    fn capture_codex_session_key(&self, session_id: &str) {
        if let Some(ctx) = self.rollout_capture_context(session_id) {
            self.spawn_rollout_capture_if_unkeyed(session_id, &ctx);
        }
    }

    /// Paste a multi-line prompt block into the session, then submit
    /// with Enter. This preserves the old runtime paste behavior:
    /// write the payload bytes unchanged, then send Enter.
    ///
    /// Sleeps 120ms between paste and Enter. Without this gap,
    /// Claude Code v2.1.x's input editor sometimes leaves pasted
    /// content sitting in the input box unsubmitted. `cfg(test)`
    /// keeps the same constant — fake runtimes complete instantly so
    /// the wait is harmless.
    pub fn inject_paste(&self, session_id: &str, payload: &[u8]) -> Result<()> {
        // One writer for both halves, so the Enter cannot reach a process started after the paste.
        let input = self.live_input_writer(session_id)?;
        let written = input.push(payload)?.wait()?;
        self.report_overdue(session_id, written);
        std::thread::sleep(std::time::Duration::from_millis(120));
        let session = self
            .session_state(session_id)
            .ok_or_else(|| Error::msg(format!("session not found: {session_id}")))?;
        let (write, previous, armed) = {
            let mut state = session.lock().unwrap();
            let write = input.push(b"\r")?;
            let previous = state.model.input_checkpoint();
            state.model.apply(
                SessionEvent::ArmCompletion,
                crate::session::clock::state_now(),
            );
            (write, previous, state.model.input_checkpoint())
        };
        match write.wait() {
            Ok(written) => self.report_overdue(session_id, written),
            Err(error) => {
                Self::roll_back_input(&session, previous, armed);
                return Err(error);
            }
        }
        self.capture_codex_session_key(session_id);
        Ok(())
    }

    /// Resize the session's pane. The frontend calls this after the GPUI
    /// terminal fits its container — without it, claude-code stays at
    /// the spawn-time grid regardless of how big the visible grid
    /// is.
    pub fn resize(&self, session_id: &str, cols: u16, rows: u16, pool: &Arc<DbPool>) -> Result<()> {
        self.resize_with_cell_size(session_id, cols, rows, 0, 0, pool)
    }

    pub fn resize_with_cell_size(
        &self,
        session_id: &str,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        pool: &Arc<DbPool>,
    ) -> Result<()> {
        let mut control = self.terminal_control.lock().unwrap();
        self.resize_controlled(
            session_id,
            cols,
            rows,
            cell_width,
            cell_height,
            pool,
            terminal::ResizeControl::Desktop,
            &mut control,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resize_controlled(
        &self,
        session_id: &str,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        pool: &Arc<DbPool>,
        control: terminal::ResizeControl,
        control_state: &mut terminal::ControlState,
    ) -> Result<()> {
        let incoming_cell =
            runner_core::protocol::terminal::normalize_cell_size(cell_width, cell_height);
        if matches!(
            control,
            terminal::ResizeControl::Desktop
                | terminal::ResizeControl::TakeBack
                | terminal::ResizeControl::ReclaimIfFree
        ) {
            if let Some(cell) = incoming_cell {
                self.remember_desktop_cell_size(cell);
            }
        }
        let state = self.session_state_or_insert(session_id);
        let settle_ms = self
            .resize_settle_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        let (settle_generation, resize_result, controller_changed) = {
            let mut session = state.lock().unwrap();
            let previous_controller = session.controller.clone();
            let previous_size = session
                .terminal
                .as_ref()
                .map(|model| model.size())
                .or(session.last_requested_size);
            let previous_cell = session
                .terminal
                .as_ref()
                .map(|model| model.cell_size())
                .filter(|cell| cell.is_known())
                .map(|cell| (cell.width, cell.height))
                .or(session.last_requested_cell_size);
            let effective_cell = incoming_cell.or(previous_cell);
            let applied = control.apply(&mut session.controller);
            control_state.record_session_controller(session_id, &session.controller);
            let grid_size_changed = previous_size != Some((cols, rows));
            let cell_size_changed = effective_cell != previous_cell;
            let size_changed = grid_size_changed || cell_size_changed;
            let controller_changed = session.controller != previous_controller;
            log::debug!(
                "resize request: session={session_id} {} -> {cols}x{rows} \
                 cell={:?} -> {:?} size_changed={size_changed} controller={:?} -> {:?} applied={applied}",
                previous_size.map_or_else(|| "none".into(), |(c, r)| format!("{c}x{r}")),
                previous_cell,
                effective_cell,
                previous_controller.wire(),
                session.controller.wire(),
            );
            // ConPTY repaints on any resize, and agents reprint their whole
            // history when it does, so a request that changes nothing must not
            // reach the runtime or the attached mirrors.
            if !applied || !(size_changed || controller_changed) {
                return Ok(());
            }

            let mut ioctl_count = 0;
            // On Windows, a change of cell size alone updates runnerd and the mirrors
            // without resizing ConPTY, which repaints on any resize.
            let skip_conpty_cell_only = cfg!(windows) && !grid_size_changed && cell_size_changed;
            if !(session.killed || session.resuming || skip_conpty_cell_only) {
                if let Some(rt_session) = session
                    .handle
                    .as_ref()
                    .map(|handle| handle.runtime_session.clone())
                {
                    ioctl_count = 1;
                    let (pixel_width, pixel_height) =
                        super::super::runtime::pty_pixel_size(cols, rows, effective_cell);
                    if let Err(error) =
                        self.runtime
                            .resize(&rt_session, cols, rows, pixel_width, pixel_height)
                    {
                        session.controller = previous_controller;
                        control_state.record_session_controller(session_id, &session.controller);
                        return Err(error.into());
                    }
                }
            }

            if controller_changed {
                session.controller_revision = session.controller_revision.wrapping_add(1);
            }
            let controller = session.controller.wire();
            let (out_cell_w, out_cell_h) = effective_cell.unwrap_or((0, 0));
            if let Some(model) = &session.terminal {
                model.resize_with_cell_size(cols, rows, out_cell_w, out_cell_h);
            }
            session.output_seq += 1;
            let seq = session.output_seq;
            Self::push_plain_frame(
                &mut session,
                runner_core::protocol::terminal::TerminalFrame::Resized {
                    seq,
                    cols,
                    rows,
                    cell_width: out_cell_w,
                    cell_height: out_cell_h,
                    controller,
                },
            );
            session.last_requested_size = Some((cols, rows));
            session.last_requested_cell_size = effective_cell;
            session.last_requested_size_dirty = true;
            let stamp = session.bump_resize_stamp();
            let resize_result: Result<()> = Ok(());

            let settle_generation = match session.pending_resize.as_mut() {
                Some(pending) => {
                    pending.stamp = stamp;
                    pending.cols = cols;
                    pending.rows = rows;
                    pending.deadline = Instant::now() + Duration::from_millis(settle_ms);
                    pending.suppressed += 1;
                    pending.ioctl_count += ioctl_count;
                    std::mem::take(&mut pending.deferred_during_lifecycle)
                        .then_some(pending.generation)
                }
                None => {
                    let generation = self
                        .resize_generation
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                        .wrapping_add(1);
                    session.pending_resize = Some(PendingResize {
                        generation,
                        stamp,
                        cols,
                        rows,
                        deadline: Instant::now() + Duration::from_millis(settle_ms),
                        suppressed: 0,
                        ioctl_count,
                        deferred_during_lifecycle: false,
                        pool: Arc::clone(pool),
                    });
                    Some(generation)
                }
            };
            (settle_generation, resize_result, controller_changed)
        };
        if controller_changed {
            self.notify_delivery_event(session_id, router::SessionDeliveryEvent::IndicatorChanged);
        }
        if let Some(generation) = settle_generation {
            Self::spawn_settle_worker(session_id.to_owned(), Arc::clone(&state), generation);
        }
        resize_result
    }

    fn spawn_settle_worker(session_id: String, state: Arc<Mutex<SessionState>>, generation: u64) {
        thread::spawn(move || loop {
            let wait = {
                let state = state.lock().unwrap();
                let Some(pending) = state
                    .pending_resize
                    .as_ref()
                    .filter(|pending| pending.generation == generation)
                else {
                    return;
                };
                pending.deadline.saturating_duration_since(Instant::now())
            };
            if !wait.is_zero() {
                thread::sleep(wait);
                continue;
            }
            Self::settle_pending_resize(&session_id, &state, Some(generation));
            return;
        });
    }

    pub(super) fn rearm_deferred_resize_after_rollback(
        session_id: &str,
        state: &Arc<Mutex<SessionState>>,
    ) {
        let generation = {
            let mut state_guard = state.lock().unwrap();
            if state_guard.killed || state_guard.resuming {
                return;
            }
            state_guard
                .pending_resize
                .as_mut()
                .filter(|pending| pending.deferred_during_lifecycle)
                .map(|pending| {
                    pending.deferred_during_lifecycle = false;
                    pending.generation
                })
        };
        if let Some(generation) = generation {
            Self::spawn_settle_worker(session_id.to_owned(), Arc::clone(state), generation);
        }
    }

    fn settle_pending_resize(
        session_id: &str,
        state: &Arc<Mutex<SessionState>>,
        expected_generation: Option<u64>,
    ) {
        let (pending, work) = {
            let mut state_guard = state.lock().unwrap();
            if expected_generation.is_some_and(|generation| {
                state_guard
                    .pending_resize
                    .as_ref()
                    .is_none_or(|pending| pending.generation != generation)
            }) {
                return;
            }
            if state_guard.killed || state_guard.resuming {
                if let Some(pending) = state_guard.pending_resize.as_mut() {
                    pending.deferred_during_lifecycle = true;
                    log::info!(
                        "cols-gate settle deferred: session={session_id} {}x{} ({} coalesced) — \
                         kill/resume in flight",
                        pending.cols,
                        pending.rows,
                        pending.suppressed,
                    );
                }
                return;
            }
            let Some(pending) = state_guard.pending_resize.take() else {
                return;
            };
            let work = state_guard.prepare_resize_persist(
                state,
                pending.cols,
                pending.rows,
                pending.stamp,
            );
            (pending, work)
        };

        let pool = Arc::clone(&pending.pool);
        let persisted = work.run(|cols, rows, is_current| match pool.get() {
            Ok(conn) => {
                if !is_current() {
                    return false;
                }
                match crate::repo::session::update_last_size(&conn, session_id, cols, rows) {
                    Ok(0) => {
                        log::warn!("resize persistence found no session row: session={session_id}");
                        false
                    }
                    Ok(_) => true,
                    Err(error) => {
                        log::warn!(
                            "resize persistence failed: session={session_id} {cols}x{rows}: {error}",
                        );
                        false
                    }
                }
            }
            Err(error) => {
                log::warn!(
                    "resize persistence pool checkout failed: session={session_id} \
                     {cols}x{rows}: {error}",
                );
                false
            }
        });

        log::debug!(
            "resize trace: session={session_id} pushes={} immediate_ioctls={} \
             settle_ioctls=0 total_ioctls={} persisted={persisted}",
            pending.suppressed + 1,
            pending.ioctl_count,
            pending.ioctl_count,
        );
    }

    #[cfg(test)]
    pub(crate) fn settle_pending_resize_now(&self, session_id: &str) {
        if let Some(state) = self.session_state(session_id) {
            Self::settle_pending_resize(session_id, &state, None);
        }
    }

    #[cfg(test)]
    pub(crate) fn settle_pending_resize_generation_now(&self, session_id: &str, generation: u64) {
        if let Some(state) = self.session_state(session_id) {
            Self::settle_pending_resize(session_id, &state, Some(generation));
        }
    }

    pub fn forget_session_state(&self, session_id: &str) {
        let workers = {
            let _control = self.terminal_control.lock().unwrap();
            self.control_group_revision.fetch_add(1, Ordering::AcqRel);
            let Some(state) = self.raw_session_state(session_id) else {
                return;
            };
            let mut state = state.lock().unwrap();
            if state.handle.is_some() {
                return;
            }
            let workers = state.release_terminal();
            state.output_seq = 0;
            state.last_requested_size = None;
            state.last_requested_cell_size = None;
            state.last_requested_size_dirty = false;
            state.bump_resize_stamp();
            state.pending_resize = None;
            workers
        };
        // A terminal can install while these finish: a retired input worker's input and a
        // released terminal's replies are refused.
        for worker in workers {
            let _ = worker.join();
        }
        self.prune_empty_session_state(session_id);
    }

    pub(crate) fn ingest_output_chunk(
        &self,
        session_id: &str,
        mission_id: Option<&str>,
        bytes: &[u8],
        events: &dyn SessionEvents,
    ) {
        self.ingest_output_for_launch(session_id, mission_id, bytes, events, None);
    }

    pub(super) fn ingest_output_for_launch(
        &self,
        session_id: &str,
        mission_id: Option<&str>,
        bytes: &[u8],
        events: &dyn SessionEvents,
        launch: Option<&Arc<AtomicBool>>,
    ) {
        use runner_core::protocol::terminal::TerminalFrame;
        let _ = mission_id;
        let session = self.session_state_or_insert(session_id);
        let (model, observation, program_statuses, launch, dialog, warning) = {
            let mut state = session.lock().unwrap();
            if launch.is_some_and(|launch| {
                launch.load(Ordering::Acquire)
                    || state
                        .handle
                        .as_ref()
                        .is_some_and(|handle| !Arc::ptr_eq(launch, &handle.stop))
            }) {
                return;
            }
            state
                .model
                .apply(SessionEvent::Output, crate::session::clock::state_now());
            let model = state.terminal.clone();
            let observation = if let Some(model) = model.as_ref() {
                #[cfg(all(unix, feature = "test-support"))]
                runner_core::protocol::terminal::graphics_bench::mark(
                    "ingest",
                    state.output_seq + 1,
                );
                match model.scan_output_for_graphics(bytes) {
                    None => {
                        state.output_seq += 1;
                        let seq = state.output_seq;
                        if !state.subscribers.is_empty() {
                            Self::push_plain_frame(
                                &mut state,
                                runner_core::protocol::terminal::TerminalFrame::Output {
                                    seq,
                                    bytes: bytes.to_vec().into(),
                                },
                            );
                        }
                        model.feed_output(seq, bytes)
                    }
                    Some(items) => {
                        let generation = state.graphics_generation;
                        let mut remaining = items.into_iter();
                        let mut latest = None;
                        while remaining.len() != 0 {
                            let first_seq = state.output_seq + 1;
                            let owner = state.graphics_owner;
                            let has_remote_graphics = state.has_remote_graphics_subscribers();
                            let (observation, batch) = model.feed_graphics_items_with_remote(
                                first_seq,
                                remaining,
                                owner,
                                has_remote_graphics,
                            );
                            latest = observation.or(latest);
                            state.route_graphics_output(
                                first_seq,
                                batch.owner,
                                batch.text,
                                batch.remote,
                            );
                            remaining = batch.remaining;
                            let Some(report) = batch.fence else { break };
                            let Some(rx) = state.arm_graphics_fence(report) else {
                                continue;
                            };

                            // Detach and replacement must be able to drop the sender while we wait.
                            drop(state);
                            let ack = rx.recv_timeout(Duration::from_millis(200)).ok();
                            state = session.lock().unwrap();
                            if state.graphics_generation != generation
                                || launch.is_some_and(|launch| {
                                    launch.load(Ordering::Acquire)
                                        || state
                                            .handle
                                            .as_ref()
                                            .is_some_and(|h| !Arc::ptr_eq(&h.stop, launch))
                                })
                            {
                                return;
                            }
                            state.graphics_fence = None;
                            if let Some(ack) =
                                ack.filter(|ack| state.graphics_owner == Some(ack.subscriber_id))
                            {
                                latest = state.apply_graphics_ack(model, ack, report).or(latest);
                            }
                        }
                        latest
                    }
                }
            } else {
                state.output_seq += 1;
                let seq = state.output_seq;
                if !state.subscribers.is_empty() {
                    Self::push_plain_frame(
                        &mut state,
                        runner_core::protocol::terminal::TerminalFrame::Output {
                            seq,
                            bytes: bytes.to_vec().into(),
                        },
                    );
                }
                None
            };
            if model
                .as_ref()
                .is_some_and(|model| model.take_resync_needed())
            {
                Self::push_plain_frame(&mut state, TerminalFrame::Resync);
            }
            let mut program_statuses = model
                .as_ref()
                .map(|model| model.take_program_statuses())
                .unwrap_or_default();
            let launch = state.handle.as_ref().map(|handle| handle.stop.clone());
            let mut dialog = None;
            let mut warning = None;
            if let Some(terminal) = model
                .as_ref()
                .filter(|_| launch.is_some() && state.model.is_codex())
            {
                // Install the hold before releasing the same lock that admits
                // writes, even when publication wakes a pending router attempt.
                let before = state.codex_input.wait();
                let was_locked = state.codex_input.writer_locked();
                terminal.with_active_lines(|lines| {
                    state.codex_input.observe(&mut program_statuses, lines)
                });
                let after = state.codex_input.wait();
                if before != after {
                    dialog = Some(after);
                }
                if !was_locked && state.codex_input.writer_locked() {
                    warning = state.mission_status_sink.clone();
                }
            }
            (
                model,
                observation,
                program_statuses,
                launch,
                dialog,
                warning,
            )
        };
        if let Some(reason) = dialog {
            self.publish_model_event_for_launch(
                session_id,
                SessionEvent::CodexDialog { reason, live: true },
                launch.as_ref(),
                events,
            );
        }
        if let Some(sink) = warning {
            sink.append_mission_warning(format!(
                "@{}'s Codex conversation is open in another app. Delivery is paused. Check the conversation in the terminal before closing the other writer or restarting this member.",
                sink.handle,
            ));
        }
        if let Some(model) = model {
            model.publish_input(observation);
        }
        if let Some(launch) = launch {
            for (subseq, (seq, update)) in program_statuses.into_iter().enumerate() {
                self.publish_model_event_for_launch(
                    session_id,
                    SessionEvent::ProgramStatus {
                        seq,
                        subseq,
                        update: Box::new(update),
                        live: true,
                    },
                    Some(&launch),
                    events,
                );
            }
        }
    }

    #[cfg(test)]
    pub(super) fn record_output(
        &self,
        session_id: &str,
        mission_id: Option<&str>,
        bytes: &[u8],
    ) -> OutputEvent {
        let state = self.session_state_or_insert(session_id);
        let mut state = state.lock().unwrap();
        state.output_seq += 1;
        let seq = state.output_seq;

        OutputEvent {
            session_id: session_id.into(),
            mission_id: mission_id.map(str::to_string),
            seq,
            bytes: bytes.to_vec(),
        }
    }
}

fn has_started_turn(event: &crate::session::state::agent::AgentEvent) -> bool {
    use crate::session::state::agent::AgentEvent;
    match event {
        AgentEvent::TurnStarted
        | AgentEvent::ProgramTurnConfirmed { .. }
        | AgentEvent::ProgramTurnFinished
        | AgentEvent::ProgramSessionFinished { .. }
        | AgentEvent::ProgramTurnOutcome { .. }
        | AgentEvent::ProgramSessionOutcome { .. }
        | AgentEvent::Working { .. }
        | AgentEvent::TurnEnded { .. } => true,
        AgentEvent::Batch { events, .. } => events.iter().any(has_started_turn),
        _ => false,
    }
}
