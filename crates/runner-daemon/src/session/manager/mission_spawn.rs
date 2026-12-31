use super::*;

impl SessionManager {
    /// Sync part of a mission-slot spawn: validates inputs, composes
    /// the `SpawnSpec`, generates the session id, and INSERTs the
    /// `sessions` row. Returns a `PendingMissionSpawn` that
    /// `complete_mission_session_spawn` consumes (after the gate
    /// sleep) to actually bring the PTY up.
    ///
    /// Split out of the original monolithic `spawn` so
    /// `ops::mission::mission_start` can finish row inserts +
    /// router/bus mount synchronously and return to the GPUI task
    /// in ~milliseconds, then drive the slow PTY-spawn phase in a
    /// background task. Without the split, the modal Start button
    /// blocks ~1500ms per claude-code worker (gate cost) before the
    /// workspace loads. See issue #171.
    #[allow(clippy::too_many_arguments)]
    pub fn register_mission_session(
        self: &Arc<Self>,
        mission: &Mission,
        role: &Role,
        slot: &crate::model::Slot,
        app_data_dir: &Path,
        events_log_path: PathBuf,
        pool: Arc<DbPool>,
        system_prompt: Option<String>,
        first_turn: Option<String>,
        initial_size: Option<(u16, u16)>,
        size_source: &'static str,
    ) -> Result<PendingMissionSpawn> {
        let effective_runtime = slot
            .runtime_override
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(role.runtime.as_str());
        let delivery = if system_prompt.is_some() {
            crate::model::PromptDelivery::NativeFile
        } else if crate::runtimes::for_key(effective_runtime)
            .prompt_channels()
            .system_prompt
        {
            crate::model::PromptDelivery::FirstTurn
        } else {
            crate::model::PromptDelivery::Legacy
        };
        self.register_mission_session_with_plan(
            mission,
            role,
            slot,
            app_data_dir,
            events_log_path,
            pool,
            spawn_spec::MemberPromptPlan {
                delivery,
                system_prompt,
                first_turn,
                conflict: None,
                launch_options: None,
                shell_env: None,
                execution_target: runner_core::wsl_paths::ExecutionTarget::Native,
                wsl_deadline: None,
            },
            initial_size,
            size_source,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn register_mission_session_with_plan(
        self: &Arc<Self>,
        mission: &Mission,
        role: &Role,
        slot: &crate::model::Slot,
        app_data_dir: &Path,
        events_log_path: PathBuf,
        pool: Arc<DbPool>,
        prompt_plan: spawn_spec::MemberPromptPlan,
        initial_size: Option<(u16, u16)>,
        size_source: &'static str,
    ) -> Result<PendingMissionSpawn> {
        let initial_size = Some(initial_size.unwrap_or(DEFAULT_PTY_SIZE));
        let spawn_spec::MemberPromptPlan {
            delivery,
            system_prompt,
            first_turn,
            conflict,
            launch_options,
            shell_env,
            execution_target,
            wsl_deadline: caller_wsl_deadline,
        } = prompt_plan;

        // Slot-level runtime override (feature 41): the effective
        // runtime is `slot.runtime_override ?? role.runtime`. On a
        // differing override the spawn uses registry command, default
        // args, model, and effort; persona fields carry over. Slot
        // model/effort overrides apply last.
        let effective = resolve_runtime_override(
            role,
            slot.runtime_override.as_deref(),
            slot.model_override.as_deref(),
            slot.effort_override.as_deref(),
        )?;
        let mut role = effective.unwrap_or_else(|| role.clone());
        let adapter = self.runtime_adapter(&role.runtime);
        if adapter.capabilities().codex_speed {
            role.codex_speed = slot.codex_speed_override.or(role.codex_speed);
        }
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
        launch_definition.prompt_delivery = delivery;
        launch_definition.native_member_instructions = (delivery
            == crate::model::PromptDelivery::NativeFile)
            .then(|| system_prompt.clone())
            .flatten();
        role.args = adapter.permissions().apply_mission(&role.args);
        let mut role = self.resolve_role_executable_for_target(
            &role,
            &pool,
            &execution_target,
            wsl_env.as_ref(),
            wsl_deadline,
        )?;
        let launch_options =
            launch_options.unwrap_or_else(|| Self::runtime_launch_options(&pool, &role.runtime));
        let shell_env = shell_env.unwrap_or_else(|| {
            self.shell_env
                .read()
                .expect("runtime shell environment lock poisoned")
                .clone()
        });
        if !execution_target.is_wsl() {
            if let Some(accounts) = adapter.accounts() {
                accounts.prepare_spawn(
                    &pool,
                    &mut role,
                    &shell_env.vars,
                    &mut launch_definition,
                    true,
                )?;
            }
        }

        // Working directory: mission cwd if set, else role override, else
        // inherit parent's. The mission-level cwd is what the operator typed
        // into the Start-mission modal and the modal's helper text promises
        // it wins ("Each role's PTY starts in this directory"). Capture the
        // resolved cwd so we can persist it on the session row — `resume`
        // reads it back to spawn the same dir on respawn, which matters for
        // claude-code (its conversation files are keyed under
        // `~/.claude/projects/<encoded-cwd>/<uuid>.jsonl`; resuming with a
        // different cwd makes `--resume` fail).
        let resolved_cwd = spawn_spec::resolve_spawn_cwd_for_target(
            &execution_target,
            mission.cwd.as_deref(),
            role.working_dir.as_deref(),
            wsl_env.as_ref().map(|e| e.linux_home.as_str()),
        );
        let wsl_verified = match (wsl_deadline, resolved_cwd.as_deref()) {
            (Some(deadline), Some(host_cwd)) => {
                self.verify_wsl_launch_prereqs(&execution_target, app_data_dir, host_cwd, deadline)?
            }
            _ => None,
        };

        let shim_dir = (!execution_target.is_wsl())
            .then(|| {
                crate::cli_install::install_session_runner_shim(
                    app_data_dir,
                    mission.crew_id.as_deref(),
                    &mission.id,
                    &slot.slot_handle,
                    &events_log_path,
                    mission.cwd.as_deref(),
                )
                .inspect_err(|error| log::warn!("install session runner shim: {error}"))
                .ok()
            })
            .flatten();
        let bundled_bin_dir = (!execution_target.is_wsl()).then(|| app_data_dir.join("bin"));

        let mut mission_env: BTreeMap<String, String> = BTreeMap::new();
        if let Some(crew_id) = &mission.crew_id {
            mission_env.insert("RUNNER_CREW_ID".into(), crew_id.clone());
        }
        mission_env.insert("RUNNER_MISSION_ID".into(), mission.id.clone());
        // RUNNER_HANDLE is the slot's in-mission identity, not the
        // role template's handle.
        mission_env.insert("RUNNER_HANDLE".into(), slot.slot_handle.clone());
        mission_env.insert(
            "RUNNER_EVENT_LOG".into(),
            events_log_path.to_string_lossy().to_string(),
        );
        if let Some(wd) = mission.cwd.as_deref() {
            mission_env.insert("MISSION_CWD".into(), wd.to_string());
        }

        let session_id = ulid::Ulid::new().to_string();
        let wsl_generation = ulid::Ulid::new().to_string();
        let wsl_staging_guard = Self::wsl_staging_guard(
            &execution_target,
            wsl_env.as_ref(),
            app_data_dir,
            &session_id,
            Some(&wsl_generation),
        );
        if let Some(conflict) = conflict.as_ref() {
            crate::runtimes::custom_flags::warn_prompt_fallback(
                &role.runtime,
                &session_id,
                conflict,
            );
        }
        // Agent-native session resume: this is a *fresh* session row, so
        // there's no prior key to inherit. The runtime adapter still
        // self-assigns a UUID/file when supported so a future
        // `SessionManager::resume` can hand it back.
        let plan = adapter.resume_plan_in(&crate::runtimes::ResumeContext {
            app_data_dir,
            session_id: &session_id,
            prior_key: None,
        });
        let prompt_channels = adapter.prompt_channels();
        let file_system_prompt = (!prompt_channels.system_prompt_inline)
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
        let mut spec = self.base_spawn_spec_for_target(
            session_id.clone(),
            &role,
            resolved_cwd.clone(),
            true,
            shim_dir,
            bundled_bin_dir,
            initial_size,
            mission_env,
            Some(shell_env),
            wsl_env.as_ref(),
        );
        let wsl_target = self.build_wsl_target_context(
            &execution_target,
            wsl_env.as_ref(),
            Some((app_data_dir, &session_id, Some(&wsl_generation))),
            resolved_cwd.as_deref().map(Path::new),
            wsl_deadline,
        )?;
        spec.execution_target = execution_target.clone();
        spec.wsl_target = wsl_target;
        let mission_bus_dir = runner_core::event_log::path::mission_dir(
            app_data_dir,
            mission.crew_id.as_deref(),
            &mission.id,
        );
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
            Some(&mission_bus_dir),
            Some(&pool),
            &launch_options,
        )?;
        let first_turn_delivered_via_argv = apply_args.delivered_via_argv;
        let force_paste_first_turn = apply_args.inline_system_prompt_folded;
        let windows_batch_fallback = apply_args.windows_batch_fallback;
        let effective_first_turn = apply_args.paste_first_turn.or(first_turn);
        if !execution_target.is_wsl() {
            if let Some(accounts) = adapter.accounts() {
                accounts.apply_spawn_spec(&pool, &launch_definition, &role, &mut spec)?;
            }
        }

        // Insert the row first (status=running with no runtime_*
        // metadata yet) so a fast-failing runtime spawn doesn't leave
        // a half-row. We update with runtime metadata once the
        // runtime hands them back.
        let started_at_dt = Utc::now();
        let started_at = started_at_dt.to_rfc3339();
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
                row.mission_id = Some(mission.id.clone());
                row.project_id = mission.project_id.clone();
                row.role_id = Some(role.id.clone());
                row.slot_id = Some(slot.id.clone());
                row.cwd = resolved_cwd.clone();
                row.started_at = Some(started_at_dt);
                row.agent_session_key = effect.key.clone();
                row.last_cols = initial_size.map(|(cols, _)| cols);
                row.last_rows = initial_size.map(|(_, rows)| rows);
                // Record the spawned engine so the session keeps its
                // identity and its resume engine even if the slot's
                // override or the role template's runtime is edited later.
                row.agent_runtime = Some(role.runtime.clone());
                row.agent_command = Some(role.command.clone());
                row.launch_definition = Some(launch_definition.clone());
                crate::repo::session::insert(&conn, &row)?;
                Ok(true)
            },
        )?;

        self.raw_session_state(&session_id)
            .expect("registered mission session")
            .lock()
            .unwrap()
            .pending_spawn = true;

        Ok(PendingMissionSpawn {
            pre_attachment: PreAttachmentState {
                manager: Arc::downgrade(self),
                session_id: session_id.clone(),
            },
            session_id,
            launch_definition,
            spec,
            mission: mission.clone(),
            role: role.clone(),
            slot_handle: slot.slot_handle.clone(),
            size_source,
            plan,
            first_turn_delivered_via_argv,
            force_paste_first_turn,
            windows_batch_fallback,
            first_turn: effective_first_turn,
            resolved_cwd,
            row_started_at: started_at,
            capture_prompt_marker,
            app_data_dir: app_data_dir.to_path_buf(),
            pool,
            system_prompt_file: prompt_file,
            execution_target,
            wsl_env,
            wsl_private_files,
            wsl_staging_guard,
            wsl_deadline,
            wsl_verified,
        })
    }

    /// Async/blocking part of a mission-slot spawn: takes the gate,
    /// forks the PTY, persists runtime metadata, installs the
    /// forwarder thread, schedules first-turn delivery. May block
    /// `CLAUDE_LAUNCH_GATE_GRACE` (1500ms) when other claude-code
    /// spawns are in flight.
    ///
    /// `cancel` is the per-mission abort flag from
    /// `register_pending_mission_cancel`. Checked twice: before the
    /// gate sleep (so a cancel that fires while the slot is still
    /// in the queue returns immediately) and after (so a cancel
    /// that fires during sleep still skips `runtime.spawn`). A
    /// cancelled spawn returns `Ok(CompleteSpawnOutcome::Cancelled)`
    /// — the caller marks the row stopped and continues. Pass a
    /// fresh `Arc::new(AtomicBool::new(false))` from the sync
    /// `SessionManager::spawn` wrapper where there's no batch to
    /// cancel against.
    ///
    /// Errors leave the session row in `running` status (with no
    /// `runtime_*` metadata) so the caller can decide whether to
    /// `DELETE` (legacy sync `spawn`) or mark `crashed` (async
    /// `mission_start` path).
    pub fn complete_mission_session_spawn(
        self: &Arc<Self>,
        pending: PendingMissionSpawn,
        events: Arc<dyn SessionEvents>,
        cancel: Arc<AtomicBool>,
    ) -> Result<CompleteSpawnOutcome> {
        let PendingMissionSpawn {
            session_id,
            launch_definition: _,
            pre_attachment: _pre_attachment,
            mut spec,
            mission,
            role,
            slot_handle,
            mut size_source,
            plan,
            first_turn_delivered_via_argv,
            force_paste_first_turn,
            windows_batch_fallback,
            first_turn,
            resolved_cwd,
            row_started_at,
            capture_prompt_marker,
            app_data_dir,
            pool,
            system_prompt_file,
            execution_target,
            wsl_env,
            wsl_private_files,
            mut wsl_staging_guard,
            wsl_deadline,
            wsl_verified,
        } = pending;

        // Pre-gate cancellation: a user who clicked Stop/Archive
        // while this slot was sitting in the spawn queue gets the
        // expected behavior — the queued slot never forks. Without
        // this, the slot would sleep through the gate and spawn into
        // a stopped mission.
        if cancel.load(Ordering::Acquire) {
            log::info!(
                "mission session spawn cancelled pre-gate: mission={} session={} role={}",
                mission.id,
                session_id,
                slot_handle,
            );
            return Ok(CompleteSpawnOutcome::Cancelled);
        }

        // Gate claude-code spawns so N parallel mission slots don't
        // race the OAuth refresh-token rotation. No-op for other
        // runtimes; zero-wait for the first claude through. See
        // `enter_launch_gate` + issue #171.
        self.enter_launch_gate(&session_id, &role.runtime);

        // Post-gate cancellation: covers a Stop that fires while we
        // were asleep in the gate. The wake-up still races with the
        // cancel — flagging it here means we observe it before the
        // expensive `runtime.spawn`. Also covers the case where
        // `role_delete` removed the row along with the role's other
        // sessions — surfaces the same way (we have no
        // row to attach a PTY to).
        if cancel.load(Ordering::Acquire) || !Self::session_row_exists(&pool, &session_id) {
            log::info!(
                "mission session spawn cancelled post-gate: mission={} session={} role={}",
                mission.id,
                session_id,
                slot_handle,
            );
            return Ok(CompleteSpawnOutcome::Cancelled);
        }

        let spawn_started_at_dt = Utc::now();
        let first_turn_deadline = self.pending_first_turn_deadline();
        // The row has been visible since registration. A measurement can
        // arrive before its trailing persistence settle, so manager memory
        // wins over the row and the registration hint.
        let latest_size = self
            .latest_requested_size(&session_id)
            .or_else(|| Self::persisted_size(&pool, &session_id));
        if let Some(latest_size) = latest_size {
            if spec.initial_size != Some(latest_size) {
                spec.initial_size = Some(latest_size);
                size_source = "latest-measured-size";
            }
        }
        let latest_cell = self
            .latest_requested_cell_size(&session_id)
            .or_else(|| self.last_desktop_cell_size());
        if latest_cell.is_some() {
            spec.initial_cell_size = latest_cell;
        }
        let initial_size = spec.initial_size;
        let initial_cell_size = spec.initial_cell_size;
        self.seed_runtime_project_trust_for_target(
            &session_id,
            &role.runtime,
            spec.cwd.as_deref(),
            role.env.get("COPILOT_HOME").map(String::as_str),
            crate::runtimes::claude_code::spawned_config_dir(&spec.env),
            None,
            &spec.env,
            spec.wsl_target.as_ref(),
        )?;
        let capture_root = match self
            .runtime_adapter(&role.runtime)
            .key_capture_for_spawn(&spec)
        {
            crate::runtimes::KeyCapture::RolloutScan { sessions_root } => sessions_root,
            _ => None,
        };
        let wsl_target_for_capture = spec.wsl_target.clone();
        // Stage WSL2 shim/bootstrap/interop BEFORE taking `shutdown.read()` so
        // `wsl.exe` / 9P I/O never blocks daemon shutdown (#988).
        if let Some(wsl_env) = wsl_env.as_ref() {
            let host_cwd = resolved_cwd.as_deref().ok_or_else(|| {
                Error::msg("mission session has no resolved working directory for WSL2 launch")
            })?;
            self.prepare_wsl_spawn_spec(
                &mut spec,
                &execution_target,
                wsl_env,
                &app_data_dir,
                host_cwd,
                &role.env,
                wsl_private_files,
                wsl_verified,
                wsl_deadline,
            )?;
        }
        // Recheck mission cancellation, row existence, and WSL deadline after
        // potentially slow WSL staging before acquiring shutdown lock or spawning (#988 SF-10).
        if cancel.load(Ordering::Acquire) || !Self::session_row_exists(&pool, &session_id) {
            return Ok(CompleteSpawnOutcome::Cancelled);
        }
        if self.wsl_deadline_expired(wsl_deadline) {
            return Err(Error::wsl(
                "WSL2 mission slot launch timed out before spawning.",
            ));
        }
        if self.is_shutting_down() {
            return Err(Error::msg("runnerd is stopping"));
        }
        let adapter = self.runtime_adapter(&role.runtime);
        let capture_isolated = adapter.prepare_capture(&app_data_dir, &session_id);
        if !capture_isolated && !adapter.disable_capture_args(&app_data_dir, &session_id, &mut spec)
        {
            return Err(Error::msg(format!(
                "cannot isolate {} launch log for {session_id} before spawning",
                role.runtime
            )));
        }
        if cancel.load(Ordering::Acquire) || !Self::session_row_exists(&pool, &session_id) {
            return Ok(CompleteSpawnOutcome::Cancelled);
        }
        if self.wsl_deadline_expired(wsl_deadline) {
            return Err(Error::wsl(
                "WSL2 mission slot launch timed out before spawning.",
            ));
        }
        let spawning = self.shutdown.read().unwrap();
        if *spawning {
            return Err(Error::msg("runnerd is stopping"));
        }
        let (rt_session, output) = match self.spawn_runtime(spec) {
            Ok(spawned) => {
                if let Some(guard) = wsl_staging_guard.as_mut() {
                    guard.disarm();
                }
                spawned
            }
            Err(error) => {
                return Err(Error::msg(format!("spawn {}: {error}", role.command)));
            }
        };

        // Post-spawn cancellation. Two triggers reach this branch:
        //   1. A `Stop`/`Archive` that fired while the
        //      runtime was mid-fork — `kill_all_for_mission` can't
        //      see the PTY yet (no `SessionHandle` in `sessions`
        //      until the insert below). Flagged by `cancel`.
        //   2. A `role_delete` that removed the row
        //      while runtime was mid-fork. Flagged by the row check.
        // Either way the PTY exists with no DB anchor; tear it down
        // before any further bookkeeping. The dropped output stream
        // triggers EOF in the reader thread and reaps the child.
        if cancel.load(Ordering::Acquire) || !Self::session_row_exists(&pool, &session_id) {
            log::info!(
                "mission session spawn cancelled post-runtime-spawn: \
                 mission={} session={} role={}",
                mission.id,
                session_id,
                slot_handle,
            );
            drop(spawning);
            self.reject_late_spawn(
                &session_id,
                Some(mission.id.clone()),
                Some(role.id.clone()),
                rt_session,
                output,
                None,
                system_prompt_file.and_then(crate::session::system_prompt::PromptFile::into_path),
                "cancelled",
            );
            return Ok(CompleteSpawnOutcome::Cancelled);
        }
        if self.wsl_deadline_expired(wsl_deadline) {
            // Release `shutdown.read()` before tearing down the late PTY and retain
            // the handle if `runtime.stop` fails. Leave the already-registered DB row
            // intact for the caller (`ops/mission.rs` / `ops/mission/roles.rs` mark it
            // Crashed; sync `SessionManager::spawn` deletes it) (#988 SF-10).
            drop(spawning);
            self.reject_late_spawn(
                &session_id,
                Some(mission.id.clone()),
                Some(role.id.clone()),
                rt_session,
                output,
                None,
                system_prompt_file.and_then(crate::session::system_prompt::PromptFile::into_path),
                "wsl-deadline",
            );
            return Err(Error::wsl(
                "WSL2 mission slot launch timed out while spawning.",
            ));
        }

        // The PTY exists and survived both cancellation windows — this
        // reports a fork that actually happened, not an attempt.
        if let Some((cols, rows)) = initial_size {
            log::info!(
                "mission slot fork: session={session_id} runtime={} \
                 size={cols}x{rows} source={size_source}",
                role.runtime,
            );
        }

        let spawn_pid = self.runtime_pid(&rt_session);

        // Persist the runtime-side identity for diagnostics and for
        // the current runtime session row.
        if let Ok(conn) = pool.get() {
            let _ =
                crate::repo::session::record_process(&conn, &session_id, spawn_pid, &role.command);
        }

        let rollout_capture = if plan.assigned_key.is_none() {
            capture_root.and_then(|sessions_root| {
                resolved_cwd.clone().map(|cwd| {
                    let rollout_cwd = wsl_target_for_capture
                        .as_ref()
                        .and_then(|t| t.target_cwd.clone())
                        .unwrap_or_else(|| cwd.clone());
                    RolloutCaptureContext {
                        runtime: role.runtime.clone(),
                        manager: Arc::downgrade(self),
                        mission_id: Some(mission.id.clone()),
                        sessions_root,
                        row_cwd: cwd,
                        rollout_cwd,
                        started_at: spawn_started_at_dt,
                        row_started_at: row_started_at.clone(),
                        spawn_pid,
                        prompt_marker: capture_prompt_marker.clone(),
                        pool: Arc::clone(&pool),
                        events: Arc::clone(&events),
                    }
                })
            })
        } else {
            None
        };

        let spawn_emit_ctx =
            open_mission_event_log(&app_data_dir, mission.crew_id.as_deref(), &mission.id).map(
                |event_log| ForwarderEmitCtx {
                    crew_id: mission.crew_id.clone(),
                    mission_id: mission.id.clone(),
                    handle: slot_handle.clone(),
                    event_log,
                },
            );
        let stop = output.stop_flag();
        if capture_isolated {
            self.start_runtime_capture(
                &role.runtime,
                &session_id,
                Some(mission.id.clone()),
                &app_data_dir,
                &row_started_at,
                Arc::clone(&stop),
                &pool,
                &events,
            );
        }
        let runtime_session_for_log = rt_session.session_id.clone();
        let pending_first_turn = self.build_pending_first_turn(
            &role,
            &plan,
            first_turn.as_deref(),
            first_turn_delivered_via_argv,
            force_paste_first_turn,
            windows_batch_fallback,
            first_turn_deadline,
        );
        self.install_handle(
            &session_id,
            SessionHandle {
                startup: Some(startup::StartupDelivery::new_with_adapter(
                    &role.runtime,
                    self.runtime_adapter(&role.runtime),
                    !plan.resuming && first_turn.is_some(),
                    super::super::clock::now(),
                )),
                pending_first_turn,
                id: session_id.clone(),
                mission_id: Some(mission.id.clone()),
                role_id: Some(role.id.clone()),
                runtime_session: rt_session.clone(),
                rollout_capture: rollout_capture.clone(),
                forwarder: None,
                input: Default::default(),
                stop,
                system_prompt_path: system_prompt_file
                    .and_then(crate::session::system_prompt::PromptFile::into_path),
                started_at: None,
            },
            spawn_emit_ctx.clone(),
            initial_size,
            initial_cell_size,
            &pool,
            &events,
        );
        if first_turn_delivered_via_argv {
            self.arm_completion(&session_id);
        }
        self.publish_mission_activity(
            &session_id,
            SessionActivityState::Busy,
            StatusSource::Spawn,
            events.as_ref(),
        );

        let forwarder = self.start_forwarder_thread(
            session_id.clone(),
            row_started_at,
            Some(mission.id.clone()),
            rt_session,
            output,
            Arc::clone(&pool),
            Arc::clone(&events),
            role.clone(),
            None,
            true,
            spawn_emit_ctx,
        );
        self.install_forwarder(&session_id, forwarder);

        if let Some(ctx) = rollout_capture.as_ref() {
            self.spawn_rollout_capture_if_unkeyed(&session_id, ctx);
        }

        emit_role_activity(&pool, &role, events.as_ref());
        log::info!(
            "session spawn: mission={} session={} role={} runtime_session={}",
            mission.id,
            session_id,
            slot_handle,
            runtime_session_for_log,
        );

        Ok(CompleteSpawnOutcome::Spawned)
    }

    /// Spawn one PTY child for `role` as part of `mission`. Persists a
    /// `sessions` row, starts the reader thread, and returns a summary for
    /// the frontend.
    ///
    /// `app_data_dir` is the root of `$APPDATA/role/` so we can prepend
    /// `<app_data_dir>/bin` onto the child's PATH — arch §5.3 Layer 2 and
    /// 0001-v0-mvp.md C9 both require the bundled `role` CLI to win over any
    /// system binary with the same name.
    /// `first_turn` is the composed first-user-turn body to deliver
    /// at spawn (team preamble, shared goal, conventions and brief).
    /// When the runtime accepts the
    /// positional `[PROMPT]` argv and the body fits
    /// `FIRST_TURN_ARGV_MAX_BYTES`, it lands as the trailing
    /// positional during process init. Pass `None` to skip
    /// first-turn delivery entirely, for tests that don't care about
    /// boot context.
    ///
    /// Synchronous, all-or-nothing wrapper: row insert + PTY spawn +
    /// reader thread happen on the calling thread. Rolls back the
    /// row if the runtime spawn fails. Used by tests and by the
    /// resume / direct-chat paths where the caller awaits a fully
    /// initialized session. Mission start uses the split form
    /// (`register_mission_session` + `complete_mission_session_spawn`)
    /// to keep the Start-mission RPC snappy.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        self: &Arc<Self>,
        mission: &Mission,
        role: &Role,
        slot: &crate::model::Slot,
        app_data_dir: &Path,
        events_log_path: PathBuf,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        first_turn: Option<String>,
    ) -> Result<SpawnedSession> {
        let (system_prompt, first_turn) = self
            .runtime_adapter(&role.runtime)
            .prompt_channels()
            .split(router::prompt::SessionPromptKind::Member, first_turn);
        self.spawn_with_prompt_channels(
            mission,
            role,
            slot,
            app_data_dir,
            events_log_path,
            pool,
            events,
            system_prompt,
            first_turn,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_with_prompt_channels(
        self: &Arc<Self>,
        mission: &Mission,
        role: &Role,
        slot: &crate::model::Slot,
        app_data_dir: &Path,
        events_log_path: PathBuf,
        pool: Arc<DbPool>,
        events: Arc<dyn SessionEvents>,
        system_prompt: Option<String>,
        first_turn: Option<String>,
    ) -> Result<SpawnedSession> {
        let pending = self.register_mission_session(
            mission,
            role,
            slot,
            app_data_dir,
            events_log_path,
            Arc::clone(&pool),
            system_prompt,
            first_turn,
            None,
            "DEFAULT_PTY_SIZE",
        )?;
        let session_id = pending.session_id.clone();
        let mission_id = pending.mission.id.clone();
        let role_id = pending.role.id.clone();
        let handle = pending.role.handle.clone();
        // No batch context in the sync wrapper, so cancellation is
        // never set externally — pass a fresh flag so the cancel
        // checks are a no-op for this path.
        let noop_cancel = Arc::new(AtomicBool::new(false));
        if let Err(e) = self.complete_mission_session_spawn(pending, events, noop_cancel) {
            // Match the historical sync-spawn contract: if the runtime
            // can't bring the PTY up, delete the half-row so retries
            // start from a clean slate. The async mission_start path
            // takes a softer line and marks the row crashed instead.
            let _ = delete_session_row(&pool, &session_id);
            return Err(e);
        }
        Ok(SpawnedSession {
            id: session_id,
            mission_id: Some(mission_id),
            role_id: Some(role_id),
            handle,
            // PTY child pid is populated lazily via runtime.status()
            // when the manager needs it; the SpawnedSession field is
            // informational and the frontend doesn't rely on it.
            pid: None,
        })
    }
}
