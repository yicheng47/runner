use super::*;

impl SessionManager {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn capture_prompt_marker(
        runtime_key: &str,
        session_id: &str,
        first_turn: Option<String>,
    ) -> (Option<String>, Option<String>) {
        crate::runtimes::for_key(runtime_key).capture_prompt(session_id, first_turn)
    }

    pub(super) fn capture_prompt_marker_for(
        &self,
        runtime_key: &str,
        session_id: &str,
        first_turn: Option<String>,
    ) -> (Option<String>, Option<String>) {
        self.runtime_adapter(runtime_key)
            .capture_prompt(session_id, first_turn)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_runtime_capture_baseline(
        &self,
        role: &Role,
        session_id: &str,
        cwd: Option<&str>,
        initial_key: Option<&str>,
        fresh: bool,
        pool: &DbPool,
        target: Option<&crate::runtimes::RuntimeTargetContext>,
    ) -> crate::runtimes::PreparedRuntimeCapture {
        self.runtime_adapter(&role.runtime)
            .prepare_capture_baseline(crate::runtimes::PrepareCaptureContext {
                #[cfg(test)]
                manager: self,
                session_id,
                role_args: &role.args,
                role_env: &role.env,
                cwd,
                initial_key,
                fresh,
                pool,
                target,
            })
    }

    pub(super) fn bind_prepared_runtime_capture(
        &self,
        role: &Role,
        prepared: &mut crate::runtimes::PreparedRuntimeCapture,
        session_id: &str,
        app_data_dir: &Path,
        row_started_at: &str,
        initial_key: Option<String>,
    ) {
        self.runtime_adapter(&role.runtime).bind_prepared_capture(
            prepared,
            self,
            session_id,
            app_data_dir,
            row_started_at,
            initial_key,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_prepared_runtime_capture(
        self: &Arc<Self>,
        role: &Role,
        prepared: crate::runtimes::PreparedRuntimeCapture,
        session_id: &str,
        mission_id: Option<String>,
        cwd: Option<String>,
        initial_key: Option<String>,
        app_data_dir: &Path,
        row_started_at: &str,
        stop: Arc<AtomicBool>,
        pool: &Arc<DbPool>,
        events: &Arc<dyn SessionEvents>,
        target: Option<crate::runtimes::RuntimeTargetContext>,
    ) {
        self.runtime_adapter(&role.runtime).start_prepared_capture(
            prepared,
            crate::runtimes::CaptureContext {
                manager: Arc::downgrade(self),
                session_id: session_id.to_owned(),
                mission_id,
                role_args: role.args.clone(),
                role_env: role.env.clone(),
                cwd,
                initial_key,
                app_data_dir: app_data_dir.to_path_buf(),
                row_started_at: row_started_at.to_owned(),
                stop,
                pool: Arc::clone(pool),
                events: Arc::clone(events),
                target,
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_runtime_capture(
        self: &Arc<Self>,
        role: &Role,
        session_id: &str,
        mission_id: Option<String>,
        cwd: Option<String>,
        initial_key: Option<String>,
        app_data_dir: &Path,
        row_started_at: &str,
        stop: Arc<AtomicBool>,
        pool: &Arc<DbPool>,
        events: &Arc<dyn SessionEvents>,
        target: Option<crate::runtimes::RuntimeTargetContext>,
    ) {
        self.runtime_adapter(&role.runtime)
            .start_capture(crate::runtimes::CaptureContext {
                manager: Arc::downgrade(self),
                session_id: session_id.to_owned(),
                mission_id,
                role_args: role.args.clone(),
                role_env: role.env.clone(),
                cwd,
                initial_key,
                app_data_dir: app_data_dir.to_path_buf(),
                row_started_at: row_started_at.to_owned(),
                stop,
                pool: Arc::clone(pool),
                events: Arc::clone(events),
                target,
            });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_pending_first_turn(
        &self,
        role: &Role,
        plan: &router::runtime::ResumePlan,
        first_turn: Option<&str>,
        first_turn_delivered_via_argv: bool,
        force_paste: bool,
        windows_batch_fallback: bool,
        deadline: Instant,
    ) -> Option<PendingFirstTurn> {
        let adapter = self.runtime_adapter(&role.runtime);
        let generic_paste = force_paste
            || adapter.delivers_first_turn_via_paste()
            || adapter.capabilities().generic_baseline;
        let should_paste = force_paste
            || adapter.delivers_first_turn_via_paste()
            || windows_batch_fallback
            || (cfg!(windows) && crate::session::launch::is_windows_batch(&role.command));
        if first_turn_delivered_via_argv
            || !Runtime::parse(role.runtime.as_str()).is_some_and(|runtime| !runtime.is_shell())
            || plan.resuming
            || !should_paste
        {
            return None;
        }
        let body = first_turn.filter(|body| !body.trim().is_empty())?;
        let body = adapter.first_turn_text(body);
        let uses_authoritative_turn_start = adapter.status_hooks().is_some()
            || adapter.startup_delivery_waits_for_program_status(true);
        Some(PendingFirstTurn {
            body,
            deadline,
            readiness: Default::default(),
            uses_authoritative_turn_start,
            generic_paste,
            start_revision: (0, 0),
            in_flight: false,
        })
    }
}

impl SessionManager {
    pub(super) fn rollout_capture_context(
        &self,
        session_id: &str,
    ) -> Option<RolloutCaptureContext> {
        let state = self.session_state(session_id)?;
        let state = state.lock().unwrap();
        state
            .handle
            .as_ref()
            .and_then(|handle| handle.rollout_capture.clone())
    }

    pub(super) fn spawn_rollout_capture_if_unkeyed(
        &self,
        session_id: &str,
        ctx: &RolloutCaptureContext,
    ) {
        let Ok(conn) = ctx.pool.get() else { return };
        let should_capture = conn
            .query_row(
                "SELECT agent_session_key IS NULL
                   FROM sessions
                  WHERE id = ?1
                    AND started_at = ?2",
                params![session_id, ctx.row_started_at],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false);
        drop(conn);
        if !should_capture {
            return;
        }
        self.runtime_adapter(&ctx.runtime).start_rollout_capture(
            crate::runtimes::RolloutCaptureRequest {
                manager: ctx.manager.clone(),
                session_id: session_id.to_string(),
                mission_id: ctx.mission_id.clone(),
                sessions_root: ctx.sessions_root.clone(),
                row_cwd: ctx.row_cwd.clone(),
                rollout_cwd: ctx.rollout_cwd.clone(),
                started_at: ctx.started_at,
                expected_row_started_at: ctx.row_started_at.clone(),
                spawn_pid: ctx.spawn_pid,
                prompt_marker: ctx.prompt_marker.clone(),
                pool: Arc::clone(&ctx.pool),
                events: Arc::clone(&ctx.events),
            },
        );
    }
}
