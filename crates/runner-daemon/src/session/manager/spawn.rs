use super::*;

#[cfg(all(test, target_os = "macos"))]
pub(super) use super::spawn_spec::ensure_utf8_locale;
#[cfg(test)]
pub(super) use super::spawn_spec::{agent_env, apply_launch_env};

pub(super) struct PreparedProcess {
    pub spec: SpawnSpec,
    // WSL staging may replace the executable in the spec with wsl.exe.
    pub command: String,
    pub prompt_file: Option<crate::session::system_prompt::PromptFile>,
    pub wsl_deadline: Option<Instant>,
    pub wsl_staging_guard: Option<spawn_spec::WslStagingGuard>,
}

pub(super) struct AgentAttachment {
    pub role: Role,
    pub role_id: Option<String>,
    pub mission_id: Option<String>,
    pub startup: Option<startup::StartupDelivery>,
    pub pending_first_turn: Option<PendingFirstTurn>,
    pub rollout_capture: Option<RolloutCaptureContext>,
    pub arm_completion: bool,
    pub resume_check: Option<output::ConversationCheck>,
    pub emit_ctx: Option<ForwarderEmitCtx>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InitialActivity {
    None,
    Direct(StatusSource),
    Mission(StatusSource),
}

pub(super) struct PublishedProcess {
    pub session_id: String,
    pub initial_size: Option<(u16, u16)>,
    pub initial_cell_size: Option<(u16, u16)>,
    pub rt_session: RuntimeSession,
    pub output: OutputStream,
    pub prompt_file: Option<crate::session::system_prompt::PromptFile>,
}

pub(super) struct StartedProcess {
    pub session_id: String,
    pub initial_size: (u16, u16),
    pub rt_session: RuntimeSession,
    pub output: OutputStream,
    pub spawn_pid: Option<i32>,
    pub initial_cell_size: Option<(u16, u16)>,
    pub prompt_file: Option<crate::session::system_prompt::PromptFile>,
    pub capture_isolated: bool,
}

impl StartedProcess {
    pub(super) fn into_published(self) -> PublishedProcess {
        PublishedProcess {
            session_id: self.session_id,
            initial_size: Some(self.initial_size),
            initial_cell_size: self.initial_cell_size,
            rt_session: self.rt_session,
            output: self.output,
            prompt_file: self.prompt_file,
        }
    }
}

pub(super) fn delete_session_row(pool: &DbPool, session_id: &str) -> Result<()> {
    let mut conn = pool.get()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    crate::ops::session::delete_rows(&tx, &[session_id.to_owned()])?;
    tx.commit()?;
    Ok(())
}

impl SessionManager {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn publish_process(
        self: &Arc<Self>,
        process: PublishedProcess,
        started_at: String,
        initial_activity: InitialActivity,
        notice: Option<&[u8]>,
        mut agent: Option<AgentAttachment>,
        automatic_resume: bool,
        pool: &Arc<DbPool>,
        events: &Arc<dyn SessionEvents>,
    ) {
        let PublishedProcess {
            session_id,
            rt_session,
            output,
            initial_size,
            initial_cell_size,
            prompt_file,
        } = process;
        let mission_id = agent.as_mut().and_then(|a| a.mission_id.take());
        let role_id = agent.as_mut().and_then(|a| a.role_id.take());
        let emit_activity = role_id.is_some();
        let emit_ctx = agent.as_mut().and_then(|a| a.emit_ctx.take());
        self.install_handle(
            &session_id,
            SessionHandle {
                startup: agent.as_mut().and_then(|a| a.startup.take()),
                pending_first_turn: agent.as_mut().and_then(|a| a.pending_first_turn.take()),
                id: session_id.clone(),
                mission_id: mission_id.clone(),
                role_id,
                runtime_session: rt_session.clone(),
                rollout_capture: agent.as_mut().and_then(|a| a.rollout_capture.take()),
                forwarder: None,
                input: Default::default(),
                stop: output.stop_flag(),
                system_prompt_path: prompt_file
                    .and_then(crate::session::system_prompt::PromptFile::into_path),
                started_at: None,
            },
            emit_ctx.clone(),
            initial_size,
            initial_cell_size,
            pool,
            events,
        );
        if agent.as_ref().is_some_and(|a| a.arm_completion) {
            self.arm_completion(&session_id);
        }
        if let Some(notice) = notice {
            self.ingest_output_chunk(&session_id, mission_id.as_deref(), notice, events.as_ref());
        }
        match initial_activity {
            InitialActivity::None => {}
            InitialActivity::Direct(source) => {
                debug_assert!(mission_id.is_none());
                self.publish_direct_activity(
                    &session_id,
                    SessionActivityState::Busy,
                    source,
                    events.as_ref(),
                );
            }
            InitialActivity::Mission(source) => {
                debug_assert!(mission_id.is_some());
                self.publish_mission_activity(
                    &session_id,
                    SessionActivityState::Busy,
                    source,
                    events.as_ref(),
                );
            }
        }
        let resume_check = agent.as_mut().and_then(|a| a.resume_check.take());
        let forwarder = self.start_forwarder_thread_with_launch_resume(
            session_id.clone(),
            started_at,
            mission_id,
            rt_session,
            output,
            Arc::clone(pool),
            Arc::clone(events),
            agent.map(|a| a.role),
            resume_check,
            automatic_resume,
            emit_activity,
            emit_ctx,
        );
        self.install_forwarder(&session_id, forwarder);
    }

    /// Runs a PTY that is not a session: no `sessions` row, no mission or
    /// role, no busy/idle inference. Clients attach to its terminal by id;
    /// it never reaches the chat surface, the sidebar, the archive,
    /// relaunch or any session list. Input, resize and kill work by id like
    /// any live session until the process exits.
    pub fn spawn_unlisted(
        self: &Arc<Self>,
        mut spec: SpawnSpec,
        pool: &DbPool,
        events: Arc<dyn SessionEvents>,
    ) -> Result<std::sync::mpsc::Receiver<Option<i32>>> {
        let session_id = spec.session_id.clone();
        let initial_size = spec.initial_size;
        if spec.initial_cell_size.is_none() {
            spec.initial_cell_size = self.last_desktop_cell_size();
        }
        let initial_cell_size = spec.initial_cell_size;
        let spawning = self.shutdown.read().unwrap();
        if *spawning {
            return Err(Error::msg("runnerd is stopping"));
        }
        let (rt_session, output) = self.spawn_runtime(spec)?;
        let stop = output.stop_flag();
        self.install_handle(
            &session_id,
            SessionHandle {
                startup: None,
                pending_first_turn: None,
                id: session_id.clone(),
                mission_id: None,
                role_id: None,
                runtime_session: rt_session.clone(),
                rollout_capture: None,
                forwarder: None,
                input: Default::default(),
                stop: Arc::clone(&stop),
                system_prompt_path: None,
                started_at: None,
            },
            None,
            initial_size,
            initial_cell_size,
            pool,
            &events,
        );
        let (completed, completion) = std::sync::mpsc::channel();
        let manager = Arc::clone(self);
        let forwarder_id = session_id.clone();
        let forwarder = thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match output.recv_timeout(Duration::from_millis(500)) {
                    Ok(RuntimeOutput::Stream(bytes)) => manager.ingest_output_for_launch(
                        &forwarder_id,
                        None,
                        &bytes,
                        events.as_ref(),
                        Some(&stop),
                    ),
                    Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            let exit_code = manager
                .runtime
                .status(&rt_session)
                .ok()
                .flatten()
                .and_then(|status| status.exit_code);
            let _ = manager.runtime.stop(&rt_session);
            manager.take_killed(&forwarder_id);
            let _ = manager.forget_runtime_handle(&forwarder_id, &rt_session);
            // Finished update tasks keep their terminal until dismissed.
            let retained = manager
                .runtime_updates
                .lock()
                .unwrap()
                .tasks
                .iter()
                .any(|task| task.id == forwarder_id);
            if !retained {
                manager.sessions.lock().unwrap().remove(&forwarder_id);
            }
            events.exit(&ExitEvent {
                session_id: forwarder_id,
                mission_id: None,
                exit_code,
                success: exit_code == Some(0),
            });
            let _ = completed.send(exit_code);
        });
        self.install_forwarder(&session_id, forwarder);
        Ok(completion)
    }
}
