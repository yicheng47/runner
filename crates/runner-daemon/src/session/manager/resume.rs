use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LaunchResumeTimestamps {
    pub(crate) started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub(crate) stopped_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct LaunchResumeOptions<'a> {
    pub(crate) permit: Option<&'a LaunchResumePermit>,
    pub(crate) wsl_deadline: Option<std::time::Instant>,
    pub(crate) launch_deadline: Option<std::time::Instant>,
    pub(crate) expected_timestamps: Option<LaunchResumeTimestamps>,
    pub(crate) require_launch_claim: bool,
    pub(crate) automatic_resume: bool,
}

impl LaunchResumeOptions<'_> {
    pub(super) fn requires_eligibility_recheck(self) -> bool {
        self.automatic_resume || self.require_launch_claim || self.expected_timestamps.is_some()
    }
}

// Held through handle and forwarder installation. Drop in reverse acquisition order.
pub(super) struct ResumePublication<'a> {
    shutdown: std::sync::RwLockReadGuard<'a, bool>,
    _session: KeyedLockGuard<'a>,
    _mission: Option<KeyedLockGuard<'a>>,
}

impl SessionManager {
    /// Respawn a PTY for an existing direct-chat session row, reusing
    /// its id and (when present) its `agent_session_key`. The row is
    /// updated in place: status flips back to running, pid/started_at
    /// are refreshed, stopped_at clears, and the agent key is rewritten
    /// (claude-code preserves the prior UUID; codex would persist a
    /// captured key once the capture path lands).
    ///
    /// Works for both direct-chat rows (mission_id IS NULL) and
    /// mission-scoped rows. For mission rows the env block additionally
    /// stamps `RUNNER_HANDLE = slot.slot_handle`, `RUNNER_CREW_ID`,
    /// and `RUNNER_MISSION_ID` so a resumed worker keeps its in-mission
    /// identity. The mission's Router must already be mounted (via
    /// `mission_start` originally, or `mission_attach` after restart)
    /// for stdin pushes to land — resume itself doesn't touch the
    /// router; the slot_handle → session_id mapping is unchanged.
    ///
    /// Refused for:
    ///   - rows that don't exist
    ///   - rows already running (caller should attach, not resume)
    ///   - archived rows (un-archive first)
    #[allow(clippy::too_many_arguments)]
    pub fn resume(
        self: &Arc<Self>,
        session_id: &str,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
    ) -> Result<SpawnedSession> {
        self.resume_with_fresh_fallback(
            session_id,
            cols,
            rows,
            app_data_dir,
            pool,
            events,
            true,
            false,
            LaunchResumeOptions::default(),
        )
    }

    /// Launch-time resume shares the normal resume path but refuses the
    /// manual flow's fresh fallback when the prior conversation is gone.
    #[allow(clippy::too_many_arguments)]
    pub fn resume_on_launch(
        self: &Arc<Self>,
        session_id: &str,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
    ) -> Result<SpawnedSession> {
        self.resume_on_launch_with_options(
            session_id,
            cols,
            rows,
            app_data_dir,
            pool,
            events,
            LaunchResumeOptions {
                automatic_resume: true,
                ..Default::default()
            },
        )
    }

    /// Launches a freshly materialized headless fork without allowing fresh
    /// fallback, while keeping user-initiated fork semantics (`automatic_resume = false`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resume_fork_with_deadline(
        self: &Arc<Self>,
        session_id: &str,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        wsl_deadline: Option<std::time::Instant>,
    ) -> Result<SpawnedSession> {
        self.resume_on_launch_with_options(
            session_id,
            cols,
            rows,
            app_data_dir,
            pool,
            events,
            LaunchResumeOptions {
                wsl_deadline,
                automatic_resume: false,
                ..Default::default()
            },
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resume_on_launch_with_permit(
        self: &Arc<Self>,
        session_id: &str,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        permit: Option<&LaunchResumePermit>,
        wsl_deadline: Option<std::time::Instant>,
    ) -> Result<SpawnedSession> {
        self.resume_on_launch_with_options(
            session_id,
            cols,
            rows,
            app_data_dir,
            pool,
            events,
            LaunchResumeOptions {
                permit,
                wsl_deadline,
                automatic_resume: true,
                ..Default::default()
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resume_on_launch_with_options(
        self: &Arc<Self>,
        session_id: &str,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        options: LaunchResumeOptions<'_>,
    ) -> Result<SpawnedSession> {
        self.resume_with_fresh_fallback(
            session_id,
            cols,
            rows,
            app_data_dir,
            pool,
            events,
            false,
            false,
            options,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn restart(
        self: &Arc<Self>,
        session_id: &str,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
    ) -> Result<SpawnedSession> {
        self.restart_with_deadline(session_id, cols, rows, app_data_dir, pool, events, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn restart_with_deadline(
        self: &Arc<Self>,
        session_id: &str,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        wsl_deadline: Option<std::time::Instant>,
    ) -> Result<SpawnedSession> {
        self.resume_with_fresh_fallback(
            session_id,
            cols,
            rows,
            app_data_dir,
            pool,
            events,
            true,
            true,
            LaunchResumeOptions {
                wsl_deadline,
                ..Default::default()
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn resume_with_fresh_fallback(
        self: &Arc<Self>,
        session_id: &str,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        allow_fresh_fallback: bool,
        fresh: bool,
        options: LaunchResumeOptions<'_>,
    ) -> Result<SpawnedSession> {
        let claim = self
            .try_claim_resume(session_id)
            .ok_or_else(|| Error::msg(format!("session {session_id} is already being resumed")))?;
        self.resume_claimed_with_options(
            claim,
            session_id,
            cols,
            rows,
            app_data_dir,
            pool,
            events,
            allow_fresh_fallback,
            fresh,
            options,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resume_claimed_with_deadline(
        self: &Arc<Self>,
        claim: ResumeClaim,
        session_id: &str,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        allow_fresh_fallback: bool,
        fresh: bool,
        explicit_wsl_deadline: Option<std::time::Instant>,
    ) -> Result<SpawnedSession> {
        self.resume_claimed_with_options(
            claim,
            session_id,
            cols,
            rows,
            app_data_dir,
            pool,
            events,
            allow_fresh_fallback,
            fresh,
            LaunchResumeOptions {
                wsl_deadline: explicit_wsl_deadline,
                ..Default::default()
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn resume_claimed_with_options(
        self: &Arc<Self>,
        _claim: ResumeClaim,
        session_id: &str,
        cols: Option<u16>,
        rows: Option<u16>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        allow_fresh_fallback: bool,
        fresh: bool,
        options: LaunchResumeOptions<'_>,
    ) -> Result<SpawnedSession> {
        let permit = options.permit;
        let explicit_wsl_deadline = options.wsl_deadline;
        let path_lookup_deadline = options.launch_deadline;
        self.check_resume_allowed(permit, options.launch_deadline)?;
        // Validate the row + collect everything we need under a single
        // short-lived connection. We deliberately don't hold the conn
        // across the spawn (which itself grabs a pool slot for the
        // status update).
        let snap = Self::verify_resume_eligibility(&pool, session_id, fresh, options)?;

        self.stop_retained_late_handles_for_session(session_id)?;

        // Caller-supplied size wins; else the row's persisted last size
        // (migration 0016); else the default. Resuming at the pane's
        // real width keeps full-frame TUIs from repainting at 80 cols.
        let (initial_size, size_source) = match (cols.zip(rows), snap.last_cols.zip(snap.last_rows))
        {
            (Some(size), _) => (size, "caller-supplied"),
            (None, Some(size)) => (size, "persisted-last-size"),
            (None, None) => (super::DEFAULT_PTY_SIZE, "DEFAULT_PTY_SIZE"),
        };

        if snap.is_terminal_shell() {
            return self.restore_terminal(
                &snap,
                initial_size,
                size_source,
                app_data_dir,
                pool,
                events,
                options,
            );
        }

        // Mission resume: pull the slot + mission so we can stamp the
        // in-mission env (RUNNER_HANDLE = slot_handle, RUNNER_CREW_ID,
        // RUNNER_MISSION_ID). Direct-chat rows skip this lookup —
        // their RUNNER_HANDLE is the role template's globally-unique
        // handle, no slot involved.
        struct MissionCtx {
            crew_id: Option<String>,
            mission_id: String,
            mission_cwd: Option<String>,
            mission_goal: Option<String>,
            slot_handle: String,
            roster: crate::ops::mission::roster::LoadedRoster,
        }
        let mission_ctx: Option<MissionCtx> = match (
            snap.mission_id.as_deref(),
            snap.slot_id.as_deref(),
        ) {
            (Some(mid), Some(sid)) => {
                let conn = pool.get()?;
                let mission = crate::ops::mission::get(&conn, mid)?;
                if mission.archived_at.is_some()
                    || mission.status != crate::model::MissionStatus::Running
                {
                    return Err(Error::msg("mission is not running"));
                }
                let roster = crate::ops::mission::roster::load(&conn, app_data_dir, &mission)?;
                let slot = &roster.slots.iter().find(|member| member.slot.id == sid)
                    .ok_or_else(|| {
                        let dir = runner_core::event_log::mission_dir(app_data_dir, mission.crew_id.as_deref(), &mission.id);
                        let removed = runner_core::EventLog::open(&dir).and_then(|log| log.read_from_lossy(0)).ok()
                            .and_then(|(entries, _)| entries.into_iter().find(|entry| {
                                let event = &entry.event;
                                event.from == "human"
                                    && event.signal_kind() == Some(runner_core::SignalKind::RoleRemoved)
                                    && event.payload["slot_id"] == sid
                            }));
                        match removed.and_then(|entry| entry.event.payload["handle"].as_str().map(str::to_owned)) {
                            Some(handle) => Error::msg(format!("@{handle} was removed from this mission")),
                            None => Error::msg(format!("slot {sid} referenced by session {session_id} is not in the mission roster")),
                        }
                    })?.slot;
                Some(MissionCtx {
                    crew_id: mission.crew_id,
                    mission_id: mission.id,
                    mission_cwd: mission.cwd,
                    mission_goal: mission.goal_override,
                    slot_handle: slot.slot_handle.clone(),
                    roster,
                })
            }
            _ => None,
        };

        let mut role = if fresh {
            let ctx = mission_ctx
                .as_ref()
                .ok_or_else(|| Error::msg("only mission slots can be restarted"))?;
            let member = ctx
                .roster
                .slots
                .iter()
                .find(|member| Some(&member.slot.id) == snap.slot_id.as_ref())
                .ok_or_else(|| Error::msg("mission slot is missing from roster"))?;
            let mut role = resolve_runtime_override(
                &member.role,
                member.slot.runtime_override.as_deref(),
                member.slot.model_override.as_deref(),
                member.slot.effort_override.as_deref(),
            )?
            .unwrap_or_else(|| member.role.clone());
            if self
                .runtime_adapter(&role.runtime)
                .capabilities()
                .codex_speed
            {
                role.codex_speed = member.slot.codex_speed_override.or(role.codex_speed);
            }
            role
        } else {
            let definition = snap.launch_definition.as_ref().ok_or_else(|| {
                Error::msg(format!("session {session_id} has no launch definition"))
            })?;
            let runtime = snap
                .agent_runtime
                .as_deref()
                .ok_or_else(|| Error::msg(format!("session {session_id} has no agent_runtime")))?;
            let identity = if let Some(role_id) = snap.role_id.as_deref() {
                crate::ops::role::get(&*pool.get()?, role_id)?
            } else {
                runtime_direct_role(runtime, Some(&definition.command), None, None)?
            };
            crate::session::launch_definition::to_role(definition, runtime, identity)
        };
        let execution_target = if fresh {
            let roster_target = mission_ctx.as_ref().and_then(|ctx| {
                ctx.roster
                    .file
                    .slots
                    .iter()
                    .find(|slot| Some(&slot.id) == snap.slot_id.as_ref())
                    .map(|slot| slot.execution_target.clone())
            });
            let snap_target = snap.execution_target();
            match roster_target {
                Some(target) if target.is_wsl() => target,
                _ if snap_target.is_wsl() => snap_target,
                Some(target) => target,
                None => snap_target,
            }
        } else {
            snap.execution_target()
        };
        // Revalidate the effective runtime against the v1 WSL2 allowlist BEFORE
        // booting/probing WSL, stopping the old PTY, or mutating the row (#988 SF-4).
        Self::validate_wsl_runtime_allowlist(&role.runtime, &execution_target)?;
        let wsl_deadline = explicit_wsl_deadline.or_else(|| {
            execution_target
                .is_wsl()
                .then(|| Instant::now() + runner_core::protocol::socket::WSL_LAUNCH_REQUEST_TIMEOUT)
        });
        let wsl_env = match wsl_deadline {
            Some(deadline) => {
                self.wsl()
                    .preflight_for_target_with_deadline(&pool, &execution_target, deadline)?
            }
            None => None,
        };
        let mut new_definition = fresh.then(|| {
            let mut def = crate::session::launch_definition::from_effective(&role);
            def.execution_target = execution_target.clone();
            def
        });
        if mission_ctx.is_some() {
            role.args = self
                .runtime_adapter(&role.runtime)
                .permissions()
                .apply_mission(&role.args);
        }
        role = self.resolve_role_executable_for_target(
            &role,
            &pool,
            &execution_target,
            wsl_env.as_ref(),
            wsl_deadline,
        )?;

        if snap.mission_id.is_none() {
            role.args = self
                .runtime_adapter(&role.runtime)
                .permissions()
                .strip(&role.args);
        }
        // Role-backed shells keep the role's prompt and mission behavior, but
        // still allow a fresh login and cwd fallback on launch.
        let role_shell = Runtime::parse(&role.runtime).is_some_and(Runtime::is_shell);

        let resolved_cwd_for_check = spawn_spec::resolve_spawn_cwd_for_target(
            &execution_target,
            snap.cwd.as_deref(),
            snap.role_id.as_ref().and(role.working_dir.as_deref()),
            wsl_env.as_ref().map(|e| e.linux_home.as_str()),
        );
        // Reject a missing working directory for non-shell chats and mission
        // slots before probing runtime transcripts so missing-dir errors are
        // never masked by missing-conversation errors.
        if !role_shell {
            if let Some(cwd) = resolved_cwd_for_check
                .as_deref()
                .filter(|cwd| !cwd.is_empty())
            {
                if !self.check_working_dir_with_deadline(Path::new(cwd), path_lookup_deadline)? {
                    return Err(Error::msg(format!(
                        "working directory does not exist: {cwd}"
                    )));
                }
            }
        }
        let adapter = self.runtime_adapter(&role.runtime);
        let missing = adapter.missing_conversation();
        let probe_env = self.probe_env_for_target(adapter, &role.env, wsl_env.as_ref());
        let accounts = (!execution_target.is_wsl())
            .then(|| adapter.accounts())
            .flatten();
        if let Some(accounts) = accounts {
            let shell_env = self.shell_env.read().unwrap().vars.clone();
            accounts.prepare_resume(
                &crate::runtimes::AccountResumeContext {
                    pool: &pool,
                    shell_env: &shell_env,
                    previous: snap.launch_definition.as_ref(),
                    prior_key: snap.agent_session_key.as_deref(),
                    cwd: resolved_cwd_for_check.as_deref(),
                    fresh,
                },
                &mut role,
                &mut new_definition,
            )?;
        }
        let origin_folder = accounts.and_then(|accounts| {
            new_definition
                .as_ref()
                .and_then(|definition| accounts.conversation_origin(definition))
        });
        let wsl_generation = ulid::Ulid::new().to_string();
        let wsl_staging_guard = Self::wsl_staging_guard(
            &execution_target,
            wsl_env.as_ref(),
            app_data_dir,
            session_id,
            Some(&wsl_generation),
        );
        let wsl_probe_target = self.build_wsl_target_context(
            &execution_target,
            wsl_env.as_ref(),
            Some((app_data_dir, session_id, Some(&wsl_generation))),
            resolved_cwd_for_check.as_deref().map(Path::new),
            wsl_deadline,
        )?;
        let recovery_env = probe_env.clone();
        let conversation_exists = {
            let origin_folder = origin_folder.clone();
            let cwd = resolved_cwd_for_check.clone();
            let app_data_dir = app_data_dir.to_path_buf();
            let wsl_probe_target = wsl_probe_target.clone();
            move |key: &str| {
                super::output::conversation_exists_for_target(
                    adapter,
                    origin_folder.as_deref(),
                    cwd.as_deref(),
                    &probe_env,
                    Some(app_data_dir.as_path()),
                    key,
                    wsl_probe_target.as_ref(),
                )
            }
        };
        let conversation_missing = snap
            .agent_session_key
            .as_deref()
            .is_some_and(|key| conversation_exists(key) == Some(false));
        let recovered_key = snap
            .agent_session_key
            .as_deref()
            .filter(|_| conversation_missing && !fresh)
            .and_then(|key| {
                let recovered = adapter.recover_conversation(
                    session_id,
                    key,
                    &crate::runtimes::ProbeContext {
                        cwd: resolved_cwd_for_check.as_deref(),
                        role_env: &recovery_env,
                        app_data_dir: Some(app_data_dir),
                        target: wsl_probe_target.as_ref(),
                    },
                )?;
                log::warn!(
                    "session {session_id} conversation {key} is missing; resuming its original conversation {recovered}"
                );
                Some(recovered)
            });
        let conversation_missing = conversation_missing && recovered_key.is_none();
        if conversation_missing && !allow_fresh_fallback && !missing.resume_on_launch {
            return Err(Error::msg(format!(
                "session {session_id} conversation is unavailable; resume it manually to start fresh"
            )));
        }
        if let Some(key) = snap
            .agent_session_key
            .as_deref()
            .filter(|_| conversation_missing && !fresh)
        {
            let folder = origin_folder.clone().or_else(|| {
                adapter.conversation_folder(&crate::runtimes::ProbeContext {
                    cwd: resolved_cwd_for_check.as_deref(),
                    role_env: &recovery_env,
                    app_data_dir: Some(app_data_dir),
                    target: wsl_probe_target.as_ref(),
                })
            });
            super::output::warn_missing_conversation(session_id, key, folder.as_deref());
        }
        let effective_prior_key = if fresh || (conversation_missing && !missing.reuse_key) {
            None
        } else {
            recovered_key
                .as_deref()
                .or(snap.agent_session_key.as_deref())
        };
        let mut plan = adapter.resume_plan_in(&crate::runtimes::ResumeContext {
            app_data_dir,
            session_id,
            prior_key: effective_prior_key,
        });
        if conversation_missing {
            plan.resuming = false;
        }
        if let Some(accounts) = accounts {
            accounts.apply_resume_plan(
                new_definition.as_mut(),
                &mut role,
                &mut plan,
                effective_prior_key,
                resolved_cwd_for_check.as_deref(),
            );
        }
        if !allow_fresh_fallback
            && !plan.resuming
            && !role_shell
            && !(missing.resume_on_launch && conversation_missing)
        {
            return Err(Error::msg(format!(
                "session {session_id} cannot resume its prior conversation; resume it manually to start fresh"
            )));
        }
        if mission_ctx.is_some() && adapter.permissions().strip_on_mission_resume && plan.resuming {
            // A restored Trae thread already supplies its approvals reviewer.
            // Adding permission_mode makes thread/resume reject the config.
            role.args = adapter.permissions().strip(&role.args);
        }

        // Shells are safe to relaunch at a fallback directory because a human
        // remains at the prompt, so resolve that fallback before portable-pty
        // can silently substitute HOME. Non-shell working directories were
        // already validated above.
        let (resolved_cwd, shell_cwd_notice) = if role_shell {
            let (cwd, notice) =
                self.shell_resume_cwd_with_deadline(&snap, &pool, path_lookup_deadline)?;
            (Some(cwd), notice)
        } else {
            (resolved_cwd_for_check, None)
        };

        // Refresh the per-slot role shim before composing PATH —
        // mission cwd may have been edited since the last spawn.
        let shim_dir = (!execution_target.is_wsl())
            .then(|| {
                mission_ctx.as_ref().and_then(|ctx| {
                    let event_log_path = runner_core::event_log::path::events_path(
                        app_data_dir,
                        ctx.crew_id.as_deref(),
                        &ctx.mission_id,
                    );
                    crate::cli_install::install_session_runner_shim(
                        app_data_dir,
                        ctx.crew_id.as_deref(),
                        &ctx.mission_id,
                        &ctx.slot_handle,
                        &event_log_path,
                        ctx.mission_cwd.as_deref(),
                    )
                    .ok()
                })
            })
            .flatten();
        let bundled_bin_dir = (!execution_target.is_wsl()).then(|| app_data_dir.join("bin"));

        // Mission resume stamps the slot's in-mission identity; direct
        // chat resume falls through to the template handle.
        let mut env_extra: BTreeMap<String, String> = BTreeMap::new();
        if let Some(ctx) = mission_ctx.as_ref() {
            if let Some(crew_id) = &ctx.crew_id {
                env_extra.insert("RUNNER_CREW_ID".into(), crew_id.clone());
            }
            env_extra.insert("RUNNER_MISSION_ID".into(), ctx.mission_id.clone());
            env_extra.insert("RUNNER_HANDLE".into(), ctx.slot_handle.clone());
            let event_log_path = runner_core::event_log::path::events_path(
                app_data_dir,
                ctx.crew_id.as_deref(),
                &ctx.mission_id,
            );
            env_extra.insert(
                "RUNNER_EVENT_LOG".into(),
                event_log_path.to_string_lossy().to_string(),
            );
            if let Some(wd) = ctx.mission_cwd.as_deref() {
                env_extra.insert("MISSION_CWD".into(), wd.to_string());
            }
        } else if !role_shell {
            env_extra.insert("RUNNER_HANDLE".into(), role.handle.clone());
        }

        let mut spec = self.base_spawn_spec_for_target(
            session_id.to_string(),
            &role,
            resolved_cwd.clone(),
            mission_ctx.is_some(),
            shim_dir,
            bundled_bin_dir,
            Some(initial_size),
            env_extra,
            None,
            wsl_env.as_ref(),
        );
        let mission_bus_dir = mission_ctx.as_ref().map(|ctx| {
            runner_core::event_log::path::mission_dir(
                app_data_dir,
                ctx.crew_id.as_deref(),
                &ctx.mission_id,
            )
        });
        let launch_options = Self::runtime_launch_options(&pool, &role.runtime);
        let custom_flags = crate::runtimes::custom_flags::parse_lossy(&launch_options.custom_flags);
        let (system_prompt, first_turn) = if fresh {
            let ctx = mission_ctx
                .as_ref()
                .ok_or_else(|| Error::msg("only mission slots can be restarted"))?;
            let planned = Self::plan_fresh_member_prompt_with_adapter(
                adapter,
                &role,
                &ctx.slot_handle,
                ctx.roster.file.crew_addendum.as_deref(),
                ctx.mission_goal.as_deref(),
                &custom_flags,
                &spec.env,
            )?;
            if let Some(conflict) = planned.conflict.as_ref() {
                crate::runtimes::custom_flags::warn_prompt_fallback(
                    &role.runtime,
                    session_id,
                    conflict,
                );
            }
            if let Some(definition) = new_definition.as_mut() {
                definition.prompt_delivery = planned.delivery;
                definition.native_member_instructions = (planned.delivery
                    == crate::model::PromptDelivery::NativeFile)
                    .then(|| planned.system_prompt.clone())
                    .flatten();
            }
            (planned.system_prompt, planned.first_turn)
        } else {
            let recorded = snap.launch_definition.as_ref().ok_or_else(|| {
                Error::msg(format!("session {session_id} has no launch definition"))
            })?;
            match recorded.prompt_delivery {
                crate::model::PromptDelivery::NativeFile => {
                    if let Some(ctx) = mission_ctx.as_ref() {
                        let instructions = recorded
                            .native_member_instructions
                            .clone()
                            .unwrap_or_else(|| {
                                router::prompt::compose_member_native_instructions(
                                    role.system_prompt.as_deref(),
                                    ctx.roster.file.crew_addendum.as_deref(),
                                )
                            });
                        if let Some(conflict) =
                            crate::runtimes::custom_flags::detect_prompt_conflict(
                                Runtime::parse(&role.runtime),
                                &custom_flags,
                                &role.args,
                                &spec.env,
                            )
                        {
                            return Err(
                                crate::runtimes::custom_flags::pinned_resume_conflict_error(
                                    session_id, &conflict,
                                ),
                            );
                        }
                        let first_turn = if plan.resuming {
                            None
                        } else {
                            let body = router::prompt::compose_member_native_first_turn(
                                ctx.mission_goal.as_deref(),
                            );
                            crate::ops::mission::ensure_first_turn_fits(&ctx.slot_handle, &body)?;
                            Some(body)
                        };
                        (Some(instructions), first_turn)
                    } else {
                        let instructions = router::prompt::compose_direct_first_turn(
                            role.system_prompt.as_deref(),
                        );
                        if instructions.is_some() {
                            if let Some(conflict) =
                                crate::runtimes::custom_flags::detect_prompt_conflict(
                                    Runtime::parse(&role.runtime),
                                    &custom_flags,
                                    &role.args,
                                    &spec.env,
                                )
                            {
                                return Err(
                                    crate::runtimes::custom_flags::pinned_resume_conflict_error(
                                        session_id, &conflict,
                                    ),
                                );
                            }
                        }
                        (instructions, None)
                    }
                }
                crate::model::PromptDelivery::Legacy if role.runtime == Runtime::Pi.key() => {
                    if let Some(ctx) = mission_ctx.as_ref() {
                        let body = router::prompt::compose_member_first_turn(
                            role.system_prompt.as_deref(),
                            ctx.roster.file.crew_addendum.as_deref(),
                            ctx.mission_goal.as_deref(),
                        );
                        if plan.resuming {
                            (Some(body), None)
                        } else {
                            crate::ops::mission::ensure_first_turn_fits(&ctx.slot_handle, &body)?;
                            (None, Some(body))
                        }
                    } else {
                        (
                            router::prompt::compose_direct_first_turn(
                                role.system_prompt.as_deref(),
                            ),
                            None,
                        )
                    }
                }
                crate::model::PromptDelivery::FirstTurn | crate::model::PromptDelivery::Legacy => {
                    if plan.resuming {
                        (None, None)
                    } else if let Some(ctx) = mission_ctx.as_ref() {
                        let body = router::prompt::compose_member_first_turn(
                            role.system_prompt.as_deref(),
                            ctx.roster.file.crew_addendum.as_deref(),
                            ctx.mission_goal.as_deref(),
                        );
                        crate::ops::mission::ensure_first_turn_fits(&ctx.slot_handle, &body)?;
                        (None, Some(body))
                    } else {
                        let body = adapter
                            .prompt_channels()
                            .resend_persona_on_fresh
                            .then(|| {
                                router::prompt::compose_direct_first_turn(
                                    role.system_prompt.as_deref(),
                                )
                            })
                            .flatten();
                        if let Some(body) = body.as_deref() {
                            spawn_spec::ensure_direct_first_turn_fits(body)?;
                        }
                        (None, body)
                    }
                }
            }
        };
        // A new marker prevents the reused row from capturing its previous rollout.
        let marker_id = ulid::Ulid::new().to_string();
        let (first_turn, capture_prompt_marker) =
            self.capture_prompt_marker_for(&role.runtime, &marker_id, first_turn);

        // Verify WSL2 interop, sidecar, and cwd translation once BEFORE stopping
        // the old PTY, seeding trust, or mutating the session row (#988 SF-2).
        let wsl_verified = if let Some(deadline) = wsl_deadline {
            let host_cwd = resolved_cwd.as_deref().ok_or_else(|| {
                Error::msg("resumed WSL2 session has no resolved working directory")
            })?;
            self.verify_wsl_launch_prereqs(&execution_target, app_data_dir, host_cwd, deadline)?
        } else {
            None
        };

        let mut wsl_private_files: Vec<String> = Vec::new();
        let file_system_prompt = (!adapter.prompt_channels().system_prompt_inline)
            .then_some(system_prompt.as_deref())
            .flatten();
        let (prompt_file, wsl_prompt_path) = if let Some(wsl_env) = wsl_env.as_ref() {
            let linux_path = file_system_prompt
                .map(|body| {
                    Self::stage_wsl_system_prompt(
                        &execution_target,
                        wsl_env,
                        app_data_dir,
                        session_id,
                        &wsl_generation,
                        body,
                        wsl_deadline,
                    )
                })
                .transpose()?;
            if let Some(ref p) = linux_path {
                wsl_private_files.push(p.clone());
            }
            (None, linux_path.map(PathBuf::from))
        } else {
            let file = file_system_prompt
                .map(|body| crate::session::system_prompt::write(app_data_dir, session_id, body))
                .transpose()?;
            (file, None)
        };
        let prompt_arg_path = wsl_prompt_path.as_deref().or_else(|| {
            prompt_file
                .as_ref()
                .and_then(crate::session::system_prompt::PromptFile::path)
        });
        let wsl_target = self.build_wsl_target_context(
            &execution_target,
            wsl_env.as_ref(),
            Some((app_data_dir, session_id, Some(&wsl_generation))),
            resolved_cwd.as_deref().map(Path::new),
            wsl_deadline,
        )?;
        spec.execution_target = execution_target.clone();
        spec.wsl_target = wsl_target.clone();
        let apply_args = self.apply_runtime_args_with_options_and_prompt(
            &mut spec,
            &role,
            &plan,
            app_data_dir,
            prompt_arg_path,
            system_prompt.as_deref(),
            first_turn.as_deref(),
            mission_bus_dir.as_deref(),
            Some(&pool),
            &launch_options,
        )?;
        let first_turn_delivered_via_argv = apply_args.delivered_via_argv;
        if let (Some(accounts), Some(definition)) = (accounts, new_definition.as_ref()) {
            accounts.apply_spawn_spec(&pool, definition, &role, &mut spec)?;
        }

        self.check_resume_allowed(permit, options.launch_deadline)?;

        // Seed project trust and prepare fallible WSL staging BEFORE killing the
        // old PTY or committing a fresh restart's new definition/key so any
        // rejected preflight/staging leaves the live slot and saved key intact (#988 SF-2).
        #[cfg(test)]
        self.run_resume_trust_hook(session_id);
        let starts_trusted = self.seed_runtime_project_trust_for_target_with_deadline(
            session_id,
            &role.runtime,
            spec.cwd.as_deref(),
            role.env.get("COPILOT_HOME").map(String::as_str),
            crate::runtimes::claude_code::spawned_config_dir(&spec.env),
            Some(&spec.args),
            &spec.env,
            spec.wsl_target.as_ref(),
            path_lookup_deadline,
        )?;
        let capture_root = match self
            .runtime_adapter(&role.runtime)
            .key_capture_for_spawn(&spec)
        {
            crate::runtimes::KeyCapture::RolloutScan { sessions_root } => sessions_root,
            _ => None,
        };
        let status_hooks_enabled = crate::runtimes::status_hooks_enabled(&spec.env);
        if let Some(wsl_env) = wsl_env.as_ref() {
            let host_cwd = resolved_cwd.as_deref().ok_or_else(|| {
                Error::msg("resumed WSL2 session has no resolved working directory")
            })?;
            self.prepare_wsl_spawn_spec(
                &mut spec,
                &execution_target,
                wsl_env,
                app_data_dir,
                host_cwd,
                &role.env,
                wsl_private_files,
                wsl_verified,
                wsl_deadline,
            )?;
        }

        // Recheck launch-resume revocation, shutdown, deadline, and eligibility after
        // potentially slow trust/WSL staging before touching the old PTY or DB (#988 SF-10).
        self.check_resume_allowed(permit, options.launch_deadline)?;
        if self.wsl_deadline_expired(wsl_deadline) {
            return Err(Error::wsl("WSL2 session resume timed out before spawning."));
        }
        if options.requires_eligibility_recheck() {
            Self::verify_resume_eligibility(&pool, session_id, fresh, options)?;
        }

        if fresh && matches!(snap.status, crate::model::SessionStatus::Running) {
            self.kill(session_id)?;
        }

        let resume_emit_ctx = mission_ctx.as_ref().and_then(|ctx| {
            open_mission_event_log(app_data_dir, ctx.crew_id.as_deref(), &ctx.mission_id).map(
                |event_log| ForwarderEmitCtx {
                    crew_id: ctx.crew_id.clone(),
                    mission_id: ctx.mission_id.clone(),
                    handle: ctx.slot_handle.clone(),
                    event_log,
                },
            )
        });

        let started_at_dt = Utc::now();
        let started_at = started_at_dt.to_rfc3339();
        let persist_running = || {
            self.report_key(
                session_id,
                PersistKey {
                    key: plan.assigned_key.clone(),
                    generation: started_at.clone(),
                    origin: KeyOrigin::Assigned,
                },
                |effect| {
                    let conn = pool.get()?;
                    if !fresh && options.requires_eligibility_recheck() {
                        Self::verify_resume_eligibility_in_conn(&conn, session_id, false, options)?;
                    }
                    let updated = crate::repo::session::resume_in_place(
                        &conn,
                        session_id,
                        started_at_dt,
                        effect.key.as_deref(),
                        !plan.resuming,
                        initial_size,
                        new_definition
                            .as_ref()
                            .map(|definition| (role.runtime.as_str(), definition)),
                    )?;
                    if updated == 0 {
                        return Err(Error::msg(format!(
                            "session {session_id} is no longer resumable"
                        )));
                    }
                    Ok(true)
                },
            )
            .map(drop)
        };
        // Defer the DB `running` transition until a spawned PTY is accepted for
        // resume/launch-resume so a blocked `spawn_runtime` that times out never
        // leaves a phantom `running` row. Fresh restarts still commit their new
        // launch definition and conversation key before spawning so a spawn
        // failure keeps the row consistent for retry.
        let defer_running_until_publish = !fresh;
        if !defer_running_until_publish {
            let resume_result = match self.run_unless_shutting_down(|| {
                if permit.is_some_and(LaunchResumePermit::is_revoked)
                    || self.deadline_expired(options.launch_deadline)
                {
                    return Err(Error::msg("launch resume timed out"));
                }
                persist_running()
            }) {
                Some(result) => result,
                None => Err(Error::msg("runnerd is stopping")),
            };
            resume_result?;
        }

        if !plan.resuming {
            self.enter_launch_gate(session_id, &role.runtime);
        }
        let spawn_started_at_dt = Utc::now();
        let first_turn_deadline = self.pending_first_turn_deadline();
        let (started, publication) = self.spawn_resumed_process(
            PreparedProcess {
                spec,
                command: role.command.clone(),
                prompt_file,
                wsl_deadline,
                wsl_staging_guard,
            },
            &snap,
            app_data_dir,
            &pool,
            &role.runtime,
            size_source,
            options,
            defer_running_until_publish.then_some(persist_running),
        )?;

        let rollout_capture = if plan.assigned_key.is_none() {
            capture_root.and_then(|sessions_root| {
                resolved_cwd.clone().map(|cwd| {
                    let rollout_cwd = wsl_target
                        .as_ref()
                        .and_then(|t| t.target_cwd.clone())
                        .unwrap_or_else(|| cwd.clone());
                    RolloutCaptureContext {
                        runtime: role.runtime.clone(),
                        manager: Arc::downgrade(self),
                        mission_id: snap.mission_id.clone(),
                        sessions_root,
                        row_cwd: cwd,
                        rollout_cwd,
                        started_at: spawn_started_at_dt,
                        row_started_at: started_at.clone(),
                        spawn_pid: started.spawn_pid,
                        prompt_marker: capture_prompt_marker.clone(),
                        pool: Arc::clone(&pool),
                        events: Arc::clone(&events),
                    }
                })
            })
        } else {
            None
        };

        let capture_stop = started.output.stop_flag();
        let capture_isolated = started.capture_isolated;
        let pending_first_turn = self.build_pending_first_turn(
            &role,
            &plan,
            apply_args.paste_first_turn.as_deref(),
            first_turn_delivered_via_argv,
            apply_args.inline_system_prompt_folded,
            apply_args.windows_batch_fallback,
            first_turn_deadline,
        );
        let resume_check = effective_prior_key.filter(|_| plan.resuming).map(|key| {
            let key = key.to_owned();
            Box::new(move || conversation_exists(&key)) as super::output::ConversationCheck
        });
        let initial_activity = if snap.mission_id.is_none() {
            InitialActivity::Direct(StatusSource::Resume)
        } else {
            InitialActivity::None
        };
        self.publish_process(
            started.into_published(),
            started_at.clone(),
            initial_activity,
            shell_cwd_notice.as_deref(),
            Some(AgentAttachment {
                role: role.clone(),
                // A slot's inbox, and a chat's reports (#748), wait until the agent is ready.
                startup: {
                    let pending_turn = !plan.resuming
                        && (first_turn.is_some() || apply_args.paste_first_turn.is_some());
                    let now = super::super::clock::now();
                    if snap.mission_id.is_some() {
                        Some(startup::StartupDelivery::new_with_adapter(
                            &role.runtime,
                            adapter,
                            pending_turn,
                            now,
                        ))
                    } else if role_shell {
                        None
                    } else {
                        // A resume that falls back to a fresh start can meet a trust prompt again,
                        // unless the runtime's config already records the folder as trusted.
                        let delivery = if plan.resuming || starts_trusted {
                            startup::StartupDelivery::for_trusted_reports_with_adapter(
                                &role.runtime,
                                adapter,
                                pending_turn,
                                now,
                            )
                        } else {
                            startup::StartupDelivery::for_reports_with_adapter(
                                &role.runtime,
                                adapter,
                                pending_turn,
                                now,
                            )
                        };
                        Some(delivery.with_status_hooks(status_hooks_enabled))
                    }
                },
                pending_first_turn,
                mission_id: snap.mission_id.clone(),
                role_id: snap.role_id.clone(),
                rollout_capture: rollout_capture.clone(),
                arm_completion: first_turn_delivered_via_argv,
                resume_check,
                emit_ctx: resume_emit_ctx,
            }),
            options.automatic_resume,
            &pool,
            &events,
        );
        drop(publication);

        if capture_isolated {
            self.start_runtime_capture(
                &role.runtime,
                session_id,
                snap.mission_id.clone(),
                app_data_dir,
                &started_at,
                capture_stop,
                &pool,
                &events,
            );
        }

        if let Some(ctx) = rollout_capture.as_ref() {
            self.spawn_rollout_capture_if_unkeyed(session_id, ctx);
        }

        if snap.role_id.is_some() {
            emit_role_activity(&pool, &role, events.as_ref());
        }

        // Return the slot's in-mission identity for mission rows so the
        // frontend (and the router, which keys on slot_handle) sees the
        // identity the resumed PTY actually stamps onto its events.
        let resumed_handle = mission_ctx
            .as_ref()
            .map(|c| c.slot_handle.clone())
            .unwrap_or_else(|| role.handle.clone());
        Ok(SpawnedSession {
            id: session_id.to_string(),
            mission_id: snap.mission_id.clone(),
            role_id: snap.role_id.clone(),
            handle: resumed_handle,
            pid: None,
        })
    }

    pub(super) fn check_resume_allowed(
        &self,
        permit: Option<&LaunchResumePermit>,
        launch_deadline: Option<Instant>,
    ) -> Result<()> {
        if self.is_shutting_down() {
            return Err(Error::msg("runnerd is stopping"));
        }
        if permit.is_some_and(LaunchResumePermit::is_revoked)
            || self.deadline_expired(launch_deadline)
        {
            return Err(Error::msg("launch resume timed out"));
        }
        Ok(())
    }

    pub(super) fn verify_resume_eligibility(
        pool: &DbPool,
        session_id: &str,
        fresh: bool,
        options: LaunchResumeOptions<'_>,
    ) -> Result<crate::repo::session::SessionRowDb> {
        let conn = pool.get()?;
        Self::verify_resume_eligibility_in_conn(&conn, session_id, fresh, options)
    }

    pub(super) fn verify_resume_eligibility_in_conn(
        conn: &rusqlite::Connection,
        session_id: &str,
        fresh: bool,
        options: LaunchResumeOptions<'_>,
    ) -> Result<crate::repo::session::SessionRowDb> {
        let row = crate::repo::session::get_row(conn, session_id)?
            .ok_or_else(|| Error::msg(format!("session not found: {session_id}")))?;
        if !fresh && matches!(row.status, crate::model::SessionStatus::Running) {
            return Err(Error::msg(format!(
                "session {session_id} is already running — attach instead"
            )));
        }
        if row.archived_at.is_some() {
            return Err(Error::msg(format!(
                "session {session_id} is archived — un-archive before resuming"
            )));
        }
        if fresh && (row.mission_id.is_none() || row.slot_id.is_none()) {
            return Err(Error::msg("only mission slots can be restarted"));
        }
        if let Some(mid) = row.mission_id.as_deref() {
            let mission_active = crate::repo::mission::get(conn, mid)?.is_some_and(|mission| {
                mission.archived_at.is_none()
                    && mission.status == crate::model::MissionStatus::Running
            });
            if !mission_active {
                return Err(Error::msg("mission is not running"));
            }
        }
        if options.require_launch_claim
            && !crate::repo::session::is_resume_on_launch_claimed(conn, session_id)?
        {
            return Err(Error::msg(format!(
                "session {session_id} launch claim was already settled"
            )));
        }
        if let Some(expected) = options.expected_timestamps {
            if row.started_at != expected.started_at || row.stopped_at != expected.stopped_at {
                return Err(Error::msg(format!(
                    "session {session_id} changed state before automatic resume"
                )));
            }
        }
        Ok(row)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_resumed_process(
        &self,
        process: PreparedProcess,
        snap: &crate::repo::session::SessionRowDb,
        app_data_dir: &Path,
        pool: &Arc<DbPool>,
        runtime: &str,
        size_source: &str,
        options: LaunchResumeOptions<'_>,
        publish_row: Option<impl FnOnce() -> Result<()>>,
    ) -> Result<(StartedProcess, ResumePublication<'_>)> {
        let PreparedProcess {
            mut spec,
            command,
            prompt_file,
            wsl_deadline,
            mut wsl_staging_guard,
        } = process;
        let permit = options.permit;
        let session_id = snap.id.as_str();
        let initial_size = spec
            .initial_size
            .expect("resume size resolved before spawn");
        let already_running = publish_row.is_none();
        let rollback_stopped = || {
            if already_running {
                if let Ok(conn) = pool.get() {
                    let _ = crate::repo::session::set_exit_status(
                        &conn,
                        session_id,
                        crate::model::SessionStatus::Stopped,
                        Utc::now(),
                    );
                }
            }
        };
        // Re-check cancellation, deadline, and DB eligibility after slow preflight
        // work (trust seeding, WSL staging, shell cwd lookup) BEFORE touching
        // capture logs or starting a PTY.
        if let Err(error) = self.check_resume_allowed(permit, options.launch_deadline) {
            rollback_stopped();
            return Err(error);
        }
        if self.wsl_deadline_expired(wsl_deadline) {
            rollback_stopped();
            return Err(Error::wsl("WSL2 session resume timed out before spawning."));
        }
        if !already_running && options.requires_eligibility_recheck() {
            Self::verify_resume_eligibility(pool, session_id, false, options)?;
        }
        if let Some(cell) = self
            .latest_requested_cell_size(session_id)
            .or_else(|| self.last_desktop_cell_size())
        {
            spec.initial_cell_size = Some(cell);
        }
        let initial_cell_size = spec.initial_cell_size;
        let adapter = self.runtime_adapter(runtime);
        let capture_isolated = adapter.prepare_capture(app_data_dir, session_id);
        if !capture_isolated && !adapter.disable_capture_args(app_data_dir, session_id, &mut spec) {
            rollback_stopped();
            return Err(Error::msg(format!(
                "cannot isolate {runtime} launch log for {session_id} before spawning"
            )));
        }
        if !already_running && options.requires_eligibility_recheck() {
            Self::verify_resume_eligibility(pool, session_id, false, options)?;
        }
        #[cfg(test)]
        self.run_before_resume_spawn_hook(session_id);
        // Re-check cancellation and deadlines AFTER blocking capture preparation
        // and final DB eligibility work immediately before `spawn_runtime` so
        // shutdown/revocation/expiry never forks a child merely to kill it.
        if let Err(error) = self.check_resume_allowed(permit, options.launch_deadline) {
            rollback_stopped();
            return Err(error);
        }
        if self.wsl_deadline_expired(wsl_deadline) {
            rollback_stopped();
            return Err(Error::wsl("WSL2 session resume timed out before spawning."));
        }
        let (rt_session, output) = match self.spawn_runtime(spec) {
            Ok(p) => {
                if let Some(guard) = wsl_staging_guard.as_mut() {
                    guard.disarm();
                }
                p
            }
            Err(e) => {
                // Roll the row back to stopped so the user can retry.
                rollback_stopped();
                return Err(Error::msg(format!("spawn {}: {e}", command)));
            }
        };

        // Short publication gate: acquire per-mission/session locks BEFORE the
        // global shutdown read lock so waiting on a slow mission archive never
        // holds off `begin_shutdown()`. Inside the gate only pure in-memory and
        // local Runner SQLite work runs (no external workspace or HOME I/O).
        let publication = ResumePublication {
            _mission: snap
                .mission_id
                .as_deref()
                .map(|mid| self.lock_mission_publish(mid)),
            _session: self.lock_publish(session_id),
            shutdown: self.shutdown.read().unwrap(),
        };
        let rejected = if *publication.shutdown {
            Some(("shutdown", Error::msg("runnerd is stopping")))
        } else if permit.is_some_and(LaunchResumePermit::is_revoked)
            || self.deadline_expired(options.launch_deadline)
        {
            Some(("timed-out", Error::msg("launch resume timed out")))
        } else if self.wsl_deadline_expired(wsl_deadline) {
            Some((
                "wsl-deadline",
                Error::wsl("WSL2 session resume timed out while spawning."),
            ))
        } else if permit.is_some_and(|permit| !permit.try_publish()) {
            Some(("timed-out", Error::msg("launch resume timed out")))
        } else if let Some(publish) = publish_row {
            publish().err().map(|error| ("ineligible", error))
        } else if let Some(mid) = snap.mission_id.as_deref() {
            let mission_active = pool
                .get()
                .ok()
                .and_then(|conn| crate::repo::mission::get(&conn, mid).ok().flatten())
                .is_some_and(|mission| {
                    mission.archived_at.is_none()
                        && mission.status == crate::model::MissionStatus::Running
                });
            (!mission_active).then(|| ("mission-archived", Error::msg("mission is not running")))
        } else {
            None
        };
        if let Some((reason, error)) = rejected {
            drop(publication);
            self.reject_late_spawn(
                session_id,
                snap.mission_id.clone(),
                snap.role_id.clone(),
                rt_session,
                output,
                already_running.then(|| Arc::clone(pool)),
                prompt_file.and_then(crate::session::system_prompt::PromptFile::into_path),
                reason,
            );
            return Err(error);
        }

        // The PTY exists — this line reports a fork that actually
        // happened, not an attempt. One per resume so a production log
        // shows the width every resumed session started at and where it
        // came from (#366).
        log::info!(
            "{} fork: session={session_id} runtime={} size={}x{} source={size_source}",
            if options.automatic_resume {
                "resume-on-launch"
            } else {
                "resume"
            },
            runtime,
            initial_size.0,
            initial_size.1,
        );

        let spawn_pid = self.runtime_pid(&rt_session);

        if let Ok(conn) = pool.get() {
            let _ = crate::repo::session::record_process(&conn, session_id, spawn_pid, &command);
        }

        Ok((
            StartedProcess {
                session_id: session_id.to_owned(),
                initial_size,
                rt_session,
                output,
                spawn_pid,
                initial_cell_size,
                prompt_file,
                capture_isolated,
            },
            publication,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn reject_late_spawn(
        &self,
        session_id: &str,
        mission_id: Option<String>,
        role_id: Option<String>,
        rt_session: RuntimeSession,
        output: super::super::runtime::OutputStream,
        rollback_pool: Option<Arc<DbPool>>,
        system_prompt_path: Option<PathBuf>,
        reason: &str,
    ) {
        // Keep `output` alive with its stop flag clear until `runtime.stop`
        // confirms exit so the Unix PTY reader cannot observe early stop/EOF
        // and block on `child.wait()` while holding `handle.child`.
        match self.runtime.stop(&rt_session) {
            Ok(()) => {
                output.stop_flag().store(true, Ordering::SeqCst);
                drop(output);
                if let Some(pool) = rollback_pool {
                    if let Ok(conn) = pool.get() {
                        let _ = crate::repo::session::set_exit_status(
                            &conn,
                            session_id,
                            crate::model::SessionStatus::Stopped,
                            Utc::now(),
                        );
                    }
                }
                if let Some(path) = system_prompt_path.as_deref() {
                    crate::session::system_prompt::remove_file(path);
                }
            }
            Err(error) => {
                log::warn!(
                    "failed to stop {reason} PTY for {session_id}: {error}; retaining handle for retry/teardown"
                );
                self.retain_unstopped_late_handle(UnstoppedLateHandle {
                    session_id: session_id.to_owned(),
                    mission_id,
                    role_id,
                    runtime_session: rt_session,
                    output,
                    rollback_pool,
                    system_prompt_path,
                });
            }
        }
    }
}
