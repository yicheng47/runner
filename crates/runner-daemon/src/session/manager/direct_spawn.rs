use super::*;
use crate::model::CodexSpeed;

/// Options for spawning a direct session (role-backed or runtime-direct
/// chat) through [`SessionManager::spawn_direct`].
#[derive(Debug, Default, Clone)]
pub struct DirectLaunch {
    /// Chat-level engine override (feature 41): `None` uses the role's own
    /// runtime unchanged; a differing registry runtime spawns that engine with
    /// registry command / default args while the role's persona fields carry
    /// over.
    pub runtime_override: Option<String>,
    pub model_override: Option<String>,
    pub effort_override: Option<String>,
    pub speed_override: Option<CodexSpeed>,
    pub project_id: Option<String>,
    pub cwd: Option<String>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    /// Composed persona body for a role-backed direct chat (no worker
    /// preamble).
    pub first_turn: Option<String>,
    /// Optional first user turn sent once the direct session starts.
    pub initial_prompt: Option<String>,
    /// True for role-free runtime-direct chat launches: leaves
    /// `sessions.role_id` null, skips role-activity emission, and uses the
    /// synthetic `Role` as-is.
    pub runtime_direct: bool,
    /// Concrete execution target (`Native` or `Wsl2 { distro, user }`, #988).
    pub execution_target: runner_core::wsl_paths::ExecutionTarget,
    /// Shared absolute launch deadline propagated from the `ops/` entry point (#988 SF-10).
    pub wsl_deadline: Option<std::time::Instant>,
}

impl SessionManager {
    /// Spawn a "direct chat" PTY: a session with **no parent mission**.
    /// Schema-supported since C5.5a (`sessions.mission_id` is nullable);
    /// C8.5 surfaces it as the "Chat now" affordance on the Role Detail page.
    ///
    /// Differences vs. the mission-flavored `spawn`:
    ///   - No `RUNNER_MISSION_ID`, `RUNNER_EVENT_LOG`, or
    ///     `RUNNER_CREW_ID` env vars. The bundled `runner` CLI is also
    ///     deliberately NOT on PATH for direct chats: direct sessions
    ///     have no event log or crew/mission identity for the local
    ///     `runner msg`, and `runner ask` paths. Direct
    ///     chats are off-bus.
    ///   - `cwd` lives on the session row directly, since there's no
    ///     mission to inherit it from.
    ///   - The session does not show up in `kill_all_for_mission` for any
    ///     mission_id, so a `mission_stop` on some unrelated crew never
    ///     yanks the user's open chat.
    pub fn spawn_direct(
        self: &Arc<Self>,
        role: &Role,
        launch: DirectLaunch,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
    ) -> Result<SpawnedSession> {
        self.spawn_direct_after_insert(role, launch, app_data_dir, pool, events, || {})
    }

    pub(crate) fn spawn_direct_after_insert(
        self: &Arc<Self>,
        role: &Role,
        launch: DirectLaunch,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        after_row_insert: impl FnOnce(),
    ) -> Result<SpawnedSession> {
        let DirectLaunch {
            runtime_override,
            model_override,
            effort_override,
            speed_override,
            project_id,
            cwd,
            cols,
            rows,
            first_turn,
            initial_prompt,
            runtime_direct,
            execution_target,
            wsl_deadline: caller_wsl_deadline,
        } = launch;
        debug_assert!(
            !runtime_direct
                || (runtime_override.is_none()
                    && model_override.is_none()
                    && effort_override.is_none()
                    && speed_override.is_none()
                    && first_turn.is_none()),
            "runtime_direct launches carry overrides on the synthetic Role, not on DirectLaunch"
        );
        let (
            runtime_override,
            model_override,
            effort_override,
            speed_override,
            first_turn,
            persisted_role_id,
            emit_activity,
        ) = if runtime_direct {
            (None, None, None, None, None, None, false)
        } else {
            (
                runtime_override.as_deref(),
                model_override.as_deref(),
                effort_override.as_deref(),
                speed_override,
                first_turn,
                Some(role.id.as_str()),
                true,
            )
        };
        // Chat-level runtime override (feature 41) — same resolution
        // rule as mission spawns.
        let effective =
            resolve_runtime_override(role, runtime_override, model_override, effort_override)?;
        let mut role = effective.unwrap_or_else(|| role.clone());
        let adapter = self.runtime_adapter(&role.runtime);
        let speed_override = (adapter.capabilities().codex_speed)
            .then_some(speed_override)
            .flatten();
        role.codex_speed = speed_override.or(role.codex_speed);
        let wsl_deadline = caller_wsl_deadline.or_else(|| {
            execution_target
                .is_wsl()
                .then(|| Instant::now() + runner_core::protocol::socket::WSL_LAUNCH_REQUEST_TIMEOUT)
        });
        Self::validate_wsl_runtime_allowlist(&role.runtime, &execution_target)?;
        let wsl_env = match wsl_deadline {
            Some(deadline) => {
                self.wsl()
                    .preflight_for_target_with_deadline(&pool, &execution_target, deadline)?
            }
            None => None,
        };
        let mut launch_definition = crate::session::launch_definition::from_effective(&role);
        launch_definition.execution_target = execution_target.clone();
        let mut role = self.resolve_role_executable_for_target(
            &role,
            &pool,
            &execution_target,
            wsl_env.as_ref(),
            wsl_deadline,
        )?;
        role.args = adapter.permissions().strip(&role.args);

        if !execution_target.is_wsl() {
            if let Some(accounts) = adapter.accounts() {
                let shell_env = self.shell_env.read().unwrap().vars.clone();
                accounts.prepare_spawn(
                    &pool,
                    &mut role,
                    &shell_env,
                    &mut launch_definition,
                    false,
                )?;
            }
        }

        // Reject explicitly missing folders before portable-pty can substitute another cwd.
        let resolved_cwd = spawn_spec::resolve_spawn_cwd_for_target(
            &execution_target,
            cwd.as_deref(),
            role.working_dir.as_deref(),
            wsl_env.as_ref().map(|e| e.linux_home.as_str()),
        );
        let chat_cwd = self.check_direct_cwd(resolved_cwd.as_deref())?;
        // Verify interop, sidecar, and cwd translation once BEFORE inserting the
        // session row or seeding project trust (#988 SF-2).
        let wsl_verified = match wsl_deadline {
            Some(deadline) => {
                self.verify_wsl_launch_prereqs(&execution_target, app_data_dir, chat_cwd, deadline)?
            }
            None => None,
        };

        // Direct chats are off-bus: RUNNER_HANDLE is the role template's
        // own handle, no slot/mission env vars.
        let mut direct_env: BTreeMap<String, String> = BTreeMap::new();
        if !Runtime::parse(&role.runtime).is_some_and(Runtime::is_shell) {
            direct_env.insert("RUNNER_HANDLE".into(), role.handle.clone());
        }

        let initial_size = Some(cols.zip(rows).unwrap_or(DEFAULT_PTY_SIZE));

        let session_id = ulid::Ulid::new().to_string();
        // Agent-native session resume: `spawn_direct` always opens a *new*
        // chat. The runtime adapter self-assigns a fresh
        // `agent_session_key` (claude-code / SessionId / SessionFile) or leaves it NULL.
        let plan = adapter.resume_plan_in(&crate::runtimes::ResumeContext {
            app_data_dir,
            session_id: &session_id,
            prior_key: None,
        });
        let wsl_generation = ulid::Ulid::new().to_string();
        let wsl_staging_guard = Self::wsl_staging_guard(
            &execution_target,
            wsl_env.as_ref(),
            app_data_dir,
            &session_id,
            Some(&wsl_generation),
        );
        let _pre_attachment = PreAttachmentState {
            manager: Arc::downgrade(self),
            session_id: session_id.clone(),
        };
        let mut spec = self.base_spawn_spec_for_target(
            session_id.clone(),
            &role,
            resolved_cwd.clone(),
            false,
            None, // shim_dir — off-bus
            (!execution_target.is_wsl()).then(|| app_data_dir.join("bin")),
            initial_size,
            direct_env,
            None,
            wsl_env.as_ref(),
        );
        let wsl_target = self.build_wsl_target_context(
            &execution_target,
            wsl_env.as_ref(),
            Some((app_data_dir, &session_id, Some(&wsl_generation))),
            Some(Path::new(chat_cwd)),
            wsl_deadline,
        )?;
        spec.execution_target = execution_target.clone();
        spec.wsl_target = wsl_target.clone();
        let persona = router::prompt::nonblank(first_turn.as_deref()).map(str::to_string);
        let initial_prompt =
            router::prompt::nonblank(initial_prompt.as_deref()).map(str::to_string);
        let launch_options = Self::runtime_launch_options(&pool, &role.runtime);
        let custom_flags = crate::runtimes::custom_flags::parse_lossy(&launch_options.custom_flags);
        let channels = adapter.prompt_channels();
        let conflict = (channels.system_prompt && persona.is_some())
            .then(|| {
                crate::runtimes::custom_flags::detect_prompt_conflict(
                    Runtime::parse(&role.runtime),
                    &custom_flags,
                    &role.args,
                    &spec.env,
                )
            })
            .flatten();
        let effective_channels = if let Some(conflict) = conflict {
            crate::runtimes::custom_flags::warn_prompt_fallback(
                &role.runtime,
                &session_id,
                &conflict,
            );
            launch_definition.prompt_delivery = crate::model::PromptDelivery::FirstTurn;
            crate::runtimes::PromptChannels {
                system_prompt: false,
                ..channels
            }
        } else {
            if channels.system_prompt && persona.is_some() {
                launch_definition.prompt_delivery = crate::model::PromptDelivery::NativeFile;
            }
            channels
        };
        let (system_prompt, turn_persona) =
            effective_channels.split(crate::router::prompt::SessionPromptKind::Direct, persona);
        let first_turn = spawn_spec::combine_direct_first_turn(turn_persona, initial_prompt);
        if let Some(body) = first_turn.as_deref() {
            spawn_spec::ensure_direct_first_turn_fits(body)?;
        }
        let file_system_prompt = (!effective_channels.system_prompt_inline)
            .then_some(system_prompt.as_deref())
            .flatten();
        let mut wsl_private_files: Vec<String> = Vec::new();
        let (prompt_file, wsl_prompt_path) = if let Some(wsl_env) = wsl_env.as_ref() {
            let linux_path = file_system_prompt
                .map(|body| {
                    Self::stage_wsl_system_prompt(
                        &execution_target,
                        wsl_env,
                        app_data_dir,
                        &session_id,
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
                .map(|body| crate::session::system_prompt::write(app_data_dir, &session_id, body))
                .transpose()?;
            (file, None)
        };
        let (first_turn, capture_prompt_marker) =
            self.capture_prompt_marker_for(&role.runtime, &session_id, first_turn);
        let started_at_dt = Utc::now();
        let started_at = started_at_dt.to_rfc3339();

        let prompt_arg_path = wsl_prompt_path.as_deref().or_else(|| {
            prompt_file
                .as_ref()
                .and_then(crate::session::system_prompt::PromptFile::path)
        });
        let apply_args = self.apply_runtime_args_with_options_and_prompt(
            &mut spec,
            &role,
            &plan,
            app_data_dir,
            prompt_arg_path,
            system_prompt.as_deref(),
            first_turn.as_deref(),
            None,
            Some(&pool),
            &launch_options,
        )?;
        let first_turn_delivered_via_argv = apply_args.delivered_via_argv;
        if !execution_target.is_wsl() {
            if let Some(accounts) = adapter.accounts() {
                accounts.apply_spawn_spec(&pool, &launch_definition, &role, &mut spec)?;
            }
        }

        // Insert the row first so a fast-failing spawn doesn't leave
        // a half-row. Every chat carries its spawned engine on the row
        // via agent_runtime / agent_command: runtime-only chats have no
        // role template to rebuild from, and role-backed chats keep
        // their identity and resume engine even if the role template's
        // runtime is edited later.
        self.report_key(
            &session_id,
            PersistKey {
                key: plan.assigned_key.clone(),
                generation: started_at.clone(),
                origin: KeyOrigin::Assigned,
            },
            |effect| {
                let conn = pool.get()?;
                let mut row = crate::repo::session::SessionRowDb::new_running(session_id.clone());
                row.project_id = project_id;
                row.role_id = persisted_role_id.map(str::to_string);
                row.cwd = resolved_cwd.clone();
                row.started_at = Some(started_at_dt);
                row.agent_session_key = effect.key.clone();
                row.last_cols = initial_size.map(|(cols, _)| cols);
                row.last_rows = initial_size.map(|(_, rows)| rows);
                row.agent_runtime = Some(role.runtime.clone());
                row.agent_command = Some(role.command.clone());
                row.launch_definition = Some(launch_definition.clone());
                crate::repo::session::insert(&conn, &row)?;
                Ok(true)
            },
        )?;
        after_row_insert();

        // Same gate as the mission spawn path — direct chats are
        // also fresh claude-code spawns and proactively refresh the
        // OAuth token, so a rapid burst of new chats can race. See
        // `enter_launch_gate` + issue #171.
        self.enter_launch_gate(&session_id, &role.runtime);

        Self::check_direct_row(&pool, &session_id)?;
        let spawn_started_at_dt = Utc::now();
        let first_turn_deadline = self.pending_first_turn_deadline();
        let starts_trusted = match self.seed_runtime_project_trust_for_target(
            &session_id,
            &role.runtime,
            spec.cwd.as_deref(),
            role.env.get("COPILOT_HOME").map(String::as_str),
            crate::runtimes::claude_code::spawned_config_dir(&spec.env),
            Some(&spec.args),
            &spec.env,
            spec.wsl_target.as_ref(),
        ) {
            Ok(trusted) => trusted,
            Err(error) => {
                let _ = delete_session_row(&pool, &session_id);
                return Err(error);
            }
        };
        let capture_root = match self
            .runtime_adapter(&role.runtime)
            .key_capture_for_spawn(&spec)
        {
            crate::runtimes::KeyCapture::RolloutScan { sessions_root } => sessions_root,
            _ => None,
        };
        let status_hooks_enabled = crate::runtimes::status_hooks_enabled(&spec.env);
        // Stage WSL2 shim/bootstrap/interop BEFORE taking `shutdown.read()` so
        // `wsl.exe` / 9P I/O never blocks daemon shutdown (#988).
        if let Some(wsl_env) = wsl_env.as_ref() {
            if let Err(e) = self.prepare_wsl_spawn_spec(
                &mut spec,
                &execution_target,
                wsl_env,
                app_data_dir,
                chat_cwd,
                &role.env,
                wsl_private_files,
                wsl_verified,
                wsl_deadline,
            ) {
                let _ = delete_session_row(&pool, &session_id);
                return Err(e);
            }
        }
        let (started, _spawning) = self.spawn_direct_process(
            PreparedProcess {
                spec,
                command: role.command.clone(),
                prompt_file,
                wsl_deadline,
                wsl_staging_guard,
            },
            persisted_role_id,
            &role.runtime,
            app_data_dir,
            &pool,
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
                        mission_id: None,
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

        if started.capture_isolated {
            self.start_runtime_capture(
                &role.runtime,
                &session_id,
                None,
                app_data_dir,
                &started_at,
                started.output.stop_flag(),
                &pool,
                &events,
            );
        }
        let pending_first_turn = self.build_pending_first_turn(
            &role,
            &plan,
            apply_args.paste_first_turn.as_deref(),
            first_turn_delivered_via_argv,
            apply_args.inline_system_prompt_folded,
            apply_args.windows_batch_fallback,
            first_turn_deadline,
        );
        self.publish_process(
            started.into_published(),
            started_at,
            InitialActivity::Direct(StatusSource::Spawn),
            None,
            Some(AgentAttachment {
                role: role.clone(),
                // A report to the chat waits until the agent is ready (#748).
                startup: (!Runtime::parse(&role.runtime).is_some_and(Runtime::is_shell)).then(
                    || {
                        let has_first_turn =
                            first_turn.is_some() || apply_args.paste_first_turn.is_some();
                        if starts_trusted {
                            startup::StartupDelivery::for_trusted_reports_with_adapter(
                                &role.runtime,
                                adapter,
                                has_first_turn,
                                super::super::clock::now(),
                            )
                        } else {
                            startup::StartupDelivery::for_reports_with_adapter(
                                &role.runtime,
                                adapter,
                                has_first_turn,
                                super::super::clock::now(),
                            )
                        }
                        .with_status_hooks(status_hooks_enabled)
                    },
                ),
                pending_first_turn,
                mission_id: None,
                role_id: persisted_role_id.map(str::to_string),
                emit_ctx: None,
                resume_check: None,
                rollout_capture: rollout_capture.clone(),
                arm_completion: first_turn_delivered_via_argv,
            }),
            false,
            &pool,
            &events,
        );

        if let Some(ctx) = rollout_capture.as_ref() {
            self.spawn_rollout_capture_if_unkeyed(&session_id, ctx);
        }

        if emit_activity {
            emit_role_activity(&pool, &role, events.as_ref());
        }
        let missing_first_turn = Runtime::parse(role.runtime.as_str())
            .is_some_and(|runtime| !runtime.is_shell())
            && !plan.resuming
            && first_turn.is_some()
            && !first_turn_delivered_via_argv
            && !adapter.delivers_first_turn_via_paste()
            && !apply_args.inline_system_prompt_folded
            && !(cfg!(windows) && crate::session::launch::is_windows_batch(&role.command));
        if missing_first_turn {
            log::warn!(
                "first-turn argv not delivered for direct chat {session_id} (runtime {}); skipping post-spawn injection",
                role.runtime,
            );
        }

        Ok(SpawnedSession {
            id: session_id,
            mission_id: None,
            role_id: persisted_role_id.map(str::to_string),
            handle: role.handle.clone(),
            pid: None,
        })
    }

    pub(super) fn check_direct_cwd<'a>(&self, cwd: Option<&'a str>) -> Result<&'a str> {
        let Some(chat_cwd) = cwd else {
            return Err(Error::msg(
                "home directory is unavailable; select a working directory before starting a chat",
            ));
        };
        if !self.check_working_dir(std::path::Path::new(chat_cwd))? {
            return Err(Error::msg(format!(
                "working directory does not exist: {chat_cwd}"
            )));
        }
        Ok(chat_cwd)
    }

    pub(super) fn check_direct_row(pool: &DbPool, session_id: &str) -> Result<()> {
        // Post-gate row check: `role_delete` can remove the role's
        // sessions while we were asleep in the gate. The
        // session row is gone; spawning a PTY now would attach to
        // nothing.
        if !Self::session_row_exists(pool, session_id) {
            return Err(Error::msg(format!(
                "direct-chat session {session_id} row vanished before spawn — role deleted?"
            )));
        }

        Ok(())
    }

    pub(super) fn spawn_direct_process(
        &self,
        process: PreparedProcess,
        persisted_role_id: Option<&str>,
        runtime: &str,
        app_data_dir: &Path,
        pool: &DbPool,
    ) -> Result<(StartedProcess, std::sync::RwLockReadGuard<'_, bool>)> {
        let PreparedProcess {
            mut spec,
            command,
            prompt_file,
            wsl_deadline,
            mut wsl_staging_guard,
        } = process;
        let session_id = spec.session_id.clone();
        let initial_size = spec.initial_size.expect("direct spawn size is resolved");
        let initial_cell_size = spec.initial_cell_size;
        if self.wsl_deadline_expired(wsl_deadline) {
            let _ = delete_session_row(pool, &session_id);
            return Err(Error::wsl(
                "WSL2 direct chat launch timed out before spawning.",
            ));
        }
        if self.is_shutting_down() {
            let _ = delete_session_row(pool, &session_id);
            return Err(Error::msg("runnerd is stopping"));
        }
        let adapter = self.runtime_adapter(runtime);
        let capture_isolated = adapter.prepare_capture(app_data_dir, &session_id);
        if !capture_isolated && !adapter.disable_capture_args(app_data_dir, &session_id, &mut spec)
        {
            let _ = delete_session_row(pool, &session_id);
            return Err(Error::msg(format!(
                "cannot isolate {runtime} launch log for {session_id} before spawning"
            )));
        }
        if self.wsl_deadline_expired(wsl_deadline) {
            let _ = delete_session_row(pool, &session_id);
            return Err(Error::wsl(
                "WSL2 direct chat launch timed out before spawning.",
            ));
        }
        let spawning = self.shutdown.read().unwrap();
        if *spawning {
            drop(spawning);
            let _ = delete_session_row(pool, &session_id);
            return Err(Error::msg("runnerd is stopping"));
        }
        let (rt_session, output) = match self.spawn_runtime(spec) {
            Ok(p) => {
                if let Some(guard) = wsl_staging_guard.as_mut() {
                    guard.disarm();
                }
                p
            }
            Err(e) => {
                let _ = delete_session_row(pool, &session_id);
                return Err(Error::msg(format!("spawn {}: {e}", command)));
            }
        };

        // Post-spawn row check: `role_delete` can also fire while
        // `runtime.spawn` was mid-fork. The PTY is alive; tear it
        // down before we install a `SessionHandle` that points at a
        // row that no longer exists.
        if !Self::session_row_exists(pool, &session_id) {
            drop(spawning);
            self.reject_late_spawn(
                &session_id,
                None,
                persisted_role_id.map(str::to_string),
                rt_session,
                output,
                None,
                prompt_file.and_then(crate::session::system_prompt::PromptFile::into_path),
                "vanished-direct",
            );
            return Err(Error::msg(format!(
                "direct-chat session {session_id} row vanished mid-spawn — role deleted?"
            )));
        }
        if self.wsl_deadline_expired(wsl_deadline) {
            drop(spawning);
            self.reject_late_spawn(
                &session_id,
                None,
                persisted_role_id.map(str::to_string),
                rt_session,
                output,
                None,
                prompt_file.and_then(crate::session::system_prompt::PromptFile::into_path),
                "wsl-deadline",
            );
            let _ = delete_session_row(pool, &session_id);
            return Err(Error::wsl(
                "WSL2 direct chat launch timed out while spawning.",
            ));
        }

        let spawn_pid = self.runtime_pid(&rt_session);

        if let Ok(conn) = pool.get() {
            let _ = crate::repo::session::record_process(&conn, &session_id, spawn_pid, &command);
        }

        Ok((
            StartedProcess {
                session_id,
                initial_size,
                rt_session,
                output,
                spawn_pid,
                initial_cell_size,
                prompt_file,
                capture_isolated,
            },
            spawning,
        ))
    }
}
