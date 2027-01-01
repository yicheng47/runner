use super::*;

#[cfg(target_os = "macos")]
const LOCALE_VARS: [&str; 3] = ["LANG", "LC_ALL", "LC_CTYPE"];
use runner_core::protocol::{SESSION_CLI_ENV, SESSION_ID_ENV};

/// Dock-launched macOS GUI apps inherit no locale, so children run in the
/// POSIX C locale and macOS clipboard tools (claude's `pbpaste`)
/// decode UTF-8 as Mac Roman — CJK text arrives as mojibake (#461).
/// Mirror alacritty's minimal macOS fallback: set `LC_CTYPE=UTF-8`
/// only when no layer supplies a locale (a full `LANG` would also
/// switch tool message languages). Children inherit the app's own
/// process env on top of the spec, so a locale there counts too.
///
/// Compiled only on macOS (`#[cfg(target_os = "macos")]`): bare `UTF-8` is a
/// macOS/BSD locale name rejected by MSYS2/Cygwin newlib (forcing Git for
/// Windows `less` into ASCII `<XX>` escapes, #1433) and glibc on locale-free
/// Linux environments, whereas Windows Terminal leaves POSIX locale vars unset
/// so Git for Windows and MSYS2 default to `C.UTF-8`.
#[cfg(target_os = "macos")]
pub(super) fn ensure_utf8_locale(env: &mut BTreeMap<String, String>, process_has_locale: bool) {
    if process_has_locale || LOCALE_VARS.iter().any(|var| env.contains_key(*var)) {
        return;
    }
    env.insert("LC_CTYPE".into(), "UTF-8".into());
}

pub(super) fn apply_launch_env(
    env: &mut BTreeMap<String, String>,
    entries: &[(&str, &str)],
    fold_case: bool,
) {
    for &(name, value) in entries {
        if fold_case {
            // Windows env names are case-insensitive; a lowercase alias in a
            // BTreeMap sorts after the canonical uppercase key and would win
            // when portable-pty folds keys on spawn (#1422).
            env.retain(|existing, _| !existing.eq_ignore_ascii_case(name));
        }
        env.insert(name.into(), value.into());
    }
}

/// The environment an agent process starts from. Login-shell vars (the
/// captured configuration and proxy variables) are the bottom layer; a role row can override
/// any of them, being the most specific configuration surface. System vars
/// layer on top so the user can't accidentally shadow them — PATH comes from
/// the composed path and a role.env PATH is filtered by
/// `launch::is_reserved_env_name` — then `extra_env`, the runtime's quiet
/// flags (#475), and on macOS only a `LC_CTYPE=UTF-8` fallback when no layer
/// supplies a locale (Windows and Linux leave POSIX locale vars unset so Git
/// for Windows/MSYS2 default to `C.UTF-8` and glibc is never handed bare
/// `UTF-8`, #1433).
pub(crate) fn apply_launch_env_map(
    env: &mut BTreeMap<String, String>,
    entries: BTreeMap<String, String>,
    fold_case: bool,
) {
    for (name, value) in entries {
        if fold_case {
            env.retain(|existing, _| !existing.eq_ignore_ascii_case(&name));
        }
        env.insert(name, value);
    }
}

pub(super) fn agent_env(
    shell_vars: BTreeMap<String, String>,
    role_env: &HashMap<String, String>,
    extra_env: BTreeMap<String, String>,
    runtime_key: &str,
) -> BTreeMap<String, String> {
    agent_env_with_case(shell_vars, role_env, extra_env, runtime_key, cfg!(windows))
}

pub(crate) fn agent_env_with_case(
    shell_vars: BTreeMap<String, String>,
    role_env: &HashMap<String, String>,
    extra_env: BTreeMap<String, String>,
    runtime_key: &str,
    fold_case: bool,
) -> BTreeMap<String, String> {
    process_env(
        shell_vars,
        role_env,
        extra_env,
        crate::runtimes::for_key(runtime_key).launch_env(),
        fold_case,
    )
}

pub(super) fn process_env<'a>(
    shell_vars: BTreeMap<String, String>,
    overrides: impl IntoIterator<Item = (&'a String, &'a String)>,
    extra_env: BTreeMap<String, String>,
    launch_env: &[(&str, &str)],
    fold_case: bool,
) -> BTreeMap<String, String> {
    let mut env = shell_vars;
    #[cfg(test)]
    {
        env.remove(crate::runtime_status::TEST_ISOLATE_PATH_ENV);
        env.remove(crate::runtime_status::TEST_FALLBACK_PATH_ENV);
    }
    if fold_case {
        let mut winning_opencode_config: Option<(&String, &String)> = None;
        for (k, v) in overrides {
            if k.eq_ignore_ascii_case("OPENCODE_CONFIG_CONTENT") {
                // Preserve prior Windows BTreeMap iteration precedence where the
                // lexicographically last matching spelling reaches the child.
                if winning_opencode_config.is_none_or(|(best_k, _)| k > best_k) {
                    winning_opencode_config = Some((k, v));
                }
            } else {
                env.insert(k.clone(), v.clone());
            }
        }
        if let Some((k, v)) = winning_opencode_config {
            env.retain(|existing, _| !existing.eq_ignore_ascii_case("OPENCODE_CONFIG_CONTENT"));
            env.insert(k.clone(), v.clone());
        }
    } else {
        env.extend(overrides.into_iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    env.insert("TERM".into(), "xterm-256color".into());
    env.insert("COLORTERM".into(), "truecolor".into());
    if extra_env.contains_key("RUNNER_MISSION_ID") && !extra_env.contains_key("RUNNER_CREW_ID") {
        env.remove("RUNNER_CREW_ID");
    }
    env.extend(extra_env);
    apply_launch_env(&mut env, launch_env, fold_case);
    #[cfg(target_os = "macos")]
    {
        let process_has_locale = LOCALE_VARS
            .iter()
            .any(|var| std::env::var_os(var).is_some());
        ensure_utf8_locale(&mut env, process_has_locale);
    }
    env
}

pub(crate) fn ensure_direct_first_turn_fits(body: &str) -> Result<()> {
    let max = crate::router::runtime::FIRST_TURN_ARGV_MAX_BYTES;
    if body.len() > max {
        return Err(Error::msg(format!(
            "composed first-turn prompt is {} bytes; exceeds the {} KB runtime argv ceiling. Trim the role brief or initial message.",
            body.len(),
            max / 1024,
        )));
    }
    Ok(())
}

pub(crate) fn combine_direct_first_turn(
    persona: Option<String>,
    initial_prompt: Option<String>,
) -> Option<String> {
    match (persona, initial_prompt) {
        (Some(persona), Some(initial)) => Some(format!("{persona}\n\n{initial}")),
        (Some(persona), None) => Some(persona),
        (None, Some(initial)) => Some(initial),
        (None, None) => None,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct MemberPromptPlan {
    pub(crate) delivery: crate::model::PromptDelivery,
    pub(crate) system_prompt: Option<String>,
    pub(crate) first_turn: Option<String>,
    pub(crate) conflict: Option<crate::runtimes::custom_flags::PromptConflict>,
    pub(crate) launch_options: Option<runner_core::protocol::runtime::RuntimeLaunchOptions>,
    pub(crate) shell_env: Option<crate::shell_path::LoginShellEnv>,
    pub(crate) execution_target: runner_core::wsl_paths::ExecutionTarget,
    pub(crate) wsl_deadline: Option<std::time::Instant>,
}

/// RAII guard for a staged WSL2 incarnation directory. Drops without disarming
/// remove the staged dir (non-waking when the distro is stopped) so failed or
/// cancelled launches never leak plaintext env/prompt files (#988).
pub(super) struct WslStagingGuard {
    target: runner_core::wsl_paths::ExecutionTarget,
    dir: Option<PathBuf>,
}

impl WslStagingGuard {
    pub(super) fn disarm(&mut self) {
        self.dir = None;
    }
}

impl Drop for WslStagingGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.dir.take() {
            crate::session::pty_runtime::remove_wsl_staged_dir(&self.target, &dir);
        }
    }
}

impl SessionManager {
    pub(super) fn runtime_launch_options(
        pool: &DbPool,
        runtime: &str,
    ) -> runner_core::protocol::runtime::RuntimeLaunchOptions {
        crate::db::runtime_launch_options(pool)
            .ok()
            .and_then(|options| options.get(runtime).cloned())
            .unwrap_or_default()
    }

    pub(crate) fn plan_fresh_member_prompt(
        &self,
        pool: &DbPool,
        role: &Role,
        slot: &crate::model::Slot,
        crew_addendum: Option<&str>,
        mission_goal: Option<&str>,
    ) -> Result<MemberPromptPlan> {
        let mut effective = resolve_runtime_override(
            role,
            slot.runtime_override.as_deref(),
            slot.model_override.as_deref(),
            slot.effort_override.as_deref(),
        )?
        .unwrap_or_else(|| role.clone());
        let adapter = self.runtime_adapter(&effective.runtime);
        effective.args = adapter.permissions().apply_mission(&effective.args);
        let launch_options = Self::runtime_launch_options(pool, &effective.runtime);
        let custom_flags = crate::runtimes::custom_flags::parse_lossy(&launch_options.custom_flags);
        let shell_env = self
            .shell_env
            .read()
            .expect("runtime shell environment lock poisoned")
            .clone();
        let env = agent_env(
            shell_env.vars.clone(),
            &effective.env,
            BTreeMap::new(),
            &effective.runtime,
        );
        let mut plan = Self::plan_fresh_member_prompt_with_adapter(
            adapter,
            &effective,
            &slot.slot_handle,
            crew_addendum,
            mission_goal,
            &custom_flags,
            &env,
        )?;
        plan.launch_options = Some(launch_options);
        plan.shell_env = Some(shell_env);
        Ok(plan)
    }

    #[cfg(test)]
    pub(crate) fn plan_fresh_member_prompt_for_effective(
        effective_role: &Role,
        slot_handle: &str,
        crew_addendum: Option<&str>,
        mission_goal: Option<&str>,
        custom_flags: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<MemberPromptPlan> {
        let adapter = crate::runtimes::for_key(&effective_role.runtime);
        Self::plan_fresh_member_prompt_with_adapter(
            adapter,
            effective_role,
            slot_handle,
            crew_addendum,
            mission_goal,
            custom_flags,
            env,
        )
    }

    pub(crate) fn plan_fresh_member_prompt_with_adapter(
        adapter: &dyn crate::runtimes::RuntimeAdapter,
        effective_role: &Role,
        slot_handle: &str,
        crew_addendum: Option<&str>,
        mission_goal: Option<&str>,
        custom_flags: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<MemberPromptPlan> {
        let channels = adapter.prompt_channels();
        let conflict = channels
            .system_prompt
            .then(|| {
                crate::runtimes::custom_flags::detect_prompt_conflict(
                    Runtime::parse(&effective_role.runtime),
                    custom_flags,
                    &effective_role.args,
                    env,
                )
            })
            .flatten();
        let (delivery, effective_channels) = if conflict.is_some() {
            (
                crate::model::PromptDelivery::FirstTurn,
                crate::runtimes::PromptChannels {
                    system_prompt: false,
                    ..channels
                },
            )
        } else if channels.system_prompt {
            (crate::model::PromptDelivery::NativeFile, channels)
        } else {
            (crate::model::PromptDelivery::Legacy, channels)
        };
        let (system_prompt, first_turn) = effective_channels.member(
            effective_role.system_prompt.as_deref(),
            crew_addendum,
            mission_goal,
            false,
        );
        if let Some(body) = first_turn.as_deref() {
            crate::ops::mission::ensure_first_turn_fits(slot_handle, body)?;
        }
        Ok(MemberPromptPlan {
            delivery,
            system_prompt,
            first_turn,
            conflict,
            launch_options: None,
            shell_env: None,
            execution_target: runner_core::wsl_paths::ExecutionTarget::Native,
            wsl_deadline: None,
        })
    }
}

pub(super) struct ApplyRuntimeArgsResult {
    pub(super) delivered_via_argv: bool,
    pub(super) paste_first_turn: Option<String>,
    pub(super) inline_system_prompt_folded: bool,
    pub(super) windows_batch_fallback: bool,
}

fn append_private_dev_data_dir(
    wsl_forwarded_values: &mut BTreeMap<String, String>,
    private_dev_data_dir: Option<String>,
) {
    #[cfg(all(windows, debug_assertions))]
    if !wsl_forwarded_values.contains_key(runner_core::app_paths::DEV_DATA_DIR_ENV)
        && let Some(dev_data_dir) = private_dev_data_dir
    {
        wsl_forwarded_values.insert(
            runner_core::app_paths::DEV_DATA_DIR_ENV.to_owned(),
            dev_data_dir,
        );
    }
    #[cfg(not(all(windows, debug_assertions)))]
    let _ = (wsl_forwarded_values, private_dev_data_dir);
}

impl SessionManager {
    pub(super) fn spawn_runtime(
        &self,
        mut spec: SpawnSpec,
    ) -> super::super::runtime::RuntimeResult<(RuntimeSession, OutputStream)> {
        if spec
            .env
            .contains_key(runner_core::protocol::hook::GENERATION_ENV)
        {
            if let Some(endpoint) = self.hook_endpoint.read().unwrap().as_ref() {
                spec.env.insert(
                    runner_core::protocol::hook::ENDPOINT_ENV.into(),
                    endpoint.0.to_string_lossy().into_owned(),
                );
            }
        }
        self.runtime.spawn(spec)
    }

    pub(super) fn resolve_role_executable(&self, role: &Role, pool: &DbPool) -> Result<Role> {
        let Some(definition) = self.runtime_adapter(&role.runtime).catalog() else {
            return Ok(role.clone());
        };
        let runtime_events = self
            .runtime_events
            .read()
            .ok()
            .and_then(|events| events.clone());
        let mut resolved = role.clone();
        if role.command == definition.command {
            resolved.command = crate::runtime_status::effective_runtime_command_with_events(
                definition.name,
                pool,
                &self.shell_env,
                &self.discovery_state,
                runtime_events.as_ref(),
            )?
            .command;
        }
        if let Some(min_version) = definition.min_version {
            if let Some(installed) = crate::runtime_status::versions::ensure_probed(
                definition.name,
                &resolved.command,
                &self.shell_env,
                &self.discovery_state,
                runtime_events.as_ref(),
            ) {
                if crate::runtime_status::versions::below_minimum(
                    Some(installed.as_str()),
                    Some(min_version),
                ) {
                    return Err(runner_core::protocol::runtime::RuntimeVersionGate {
                        runtime: definition.name,
                        installed_version: installed,
                        min_version: min_version.into(),
                    }
                    .into());
                }
            }
        }
        Ok(resolved)
    }

    /// Validates that `role.runtime` is allowed on `target` before probing,
    /// booting, or mutating any session row (prevents community runtimes edited
    /// mid-mission from restarting inside WSL2, #988 SF-4).
    pub(super) fn validate_wsl_runtime_allowlist(
        runtime_key: &str,
        target: &runner_core::wsl_paths::ExecutionTarget,
    ) -> Result<()> {
        let runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, .. } = target else {
            return Ok(());
        };
        if !Runtime::parse(runtime_key).is_some_and(runner_core::wsl_paths::wsl_v1_supported) {
            return Err(Error::wsl(format!(
                "{runtime_key} does not support WSL2 execution yet (session is pinned to WSL2 distribution `{distro}`)."
            )));
        }
        Ok(())
    }

    pub(super) fn resolve_role_executable_for_target(
        &self,
        role: &Role,
        pool: &DbPool,
        target: &runner_core::wsl_paths::ExecutionTarget,
        wsl_env: Option<&crate::wsl::WslSessionEnv>,
        deadline: Option<std::time::Instant>,
    ) -> Result<Role> {
        let runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, .. } = target else {
            return self.resolve_role_executable(role, pool);
        };
        Self::validate_wsl_runtime_allowlist(&role.runtime, target)?;
        let Some(definition) = crate::runtimes::for_key(&role.runtime).catalog() else {
            return Ok(role.clone());
        };
        let Some(wsl_env) = wsl_env else {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` environment was not initialized before launch."
            )));
        };
        let probe_deadline =
            deadline.unwrap_or_else(|| std::time::Instant::now() + Duration::from_secs(12));
        // WSL2 bypasses Windows executable overrides and resolves inside the distro.
        // Validate BOTH default commands and explicit custom role commands (whether
        // bare names or `/…` paths) and enforce `min_version` on all of them.
        let mut resolved = role.clone();
        let probe = if role.command == definition.command {
            self.wsl().resolve_runtime_in_wsl_with_deadline(
                wsl_env,
                definition.name,
                probe_deadline,
            )?
        } else {
            self.wsl().resolve_command_in_wsl_with_deadline(
                wsl_env,
                definition.name,
                &role.command,
                probe_deadline,
            )?
        };
        if probe.below_minimum {
            if let (Some(installed), Some(min_version)) =
                (probe.installed_version, probe.min_version)
            {
                // Return a WSL2-specific error (NOT `RuntimeVersionGate`) so desktop
                // clients guide the user to upgrade inside WSL2 instead of starting
                // a host-Windows `runtime_task_start` job (#988).
                return Err(Error::wsl(format!(
                    "{} {installed} inside WSL2 ({distro}) is too old for Runner. Runner needs {min_version} or newer. Upgrade {} inside `{distro}`, then click Wake & refresh in Settings → Agents.",
                    definition.display_name, definition.display_name
                )));
            }
        }
        let Some(detected_path) = probe.detected_path else {
            if let Some(reason) = probe.error {
                return Err(Error::wsl(reason));
            }
            return Err(Error::wsl(format!(
                "{} ({}) was not found inside WSL2 distribution `{distro}`. Install it inside WSL2 and click Wake & refresh in Settings → Agents.",
                definition.display_name, role.command
            )));
        };
        resolved.command = detected_path;
        Ok(resolved)
    }

    /// Verifies WSL2 interop, bundled sidecar, and working-directory translation
    /// once before side effects (row mutation, old PTY stop, trust seeding, or
    /// headless fork materialization) (#988 SF-2).
    pub(super) fn verify_wsl_launch_prereqs(
        &self,
        target: &runner_core::wsl_paths::ExecutionTarget,
        app_data_dir: &Path,
        host_cwd: &str,
        deadline: std::time::Instant,
    ) -> Result<Option<(String, String)>> {
        let runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, user } = target else {
            return Ok(None);
        };
        let sidecar_windows = app_data_dir
            .join("bin")
            .join(runner_core::cli_install::AGENT_DEST_BIN_NAME);
        let sidecar_linux =
            self.wsl()
                .verify_interop_with_deadline(distro, user, &sidecar_windows, deadline)?;
        let linux_cwd = self
            .wsl()
            .host_to_linux_with_deadline(distro, host_cwd, deadline)?;
        Ok(Some((sidecar_linux, linux_cwd)))
    }

    /// Rewrites `spec` to spawn the agent inside WSL2 via ConPTY `wsl.exe` and
    /// `<linux_session_dir>/bootstrap.sh` (embedded POSIX-quoted `exec`,
    /// per-session `bin/runner` wrapper, `wsl-interop.env`, and `/proc/$$/stat`
    /// PGID capture, #988).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_wsl_spawn_spec(
        &self,
        spec: &mut SpawnSpec,
        target: &runner_core::wsl_paths::ExecutionTarget,
        wsl_env: &crate::wsl::WslSessionEnv,
        app_data_dir: &Path,
        host_cwd: &str,
        role_env: &HashMap<String, String>,
        mut private_files: Vec<String>,
        verified: Option<(String, String)>,
        deadline: Option<std::time::Instant>,
    ) -> Result<String> {
        let runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, user } = target else {
            return Ok(host_cwd.to_owned());
        };
        let stage_deadline = deadline.unwrap_or_else(|| {
            std::time::Instant::now() + runner_core::protocol::socket::WSL_LAUNCH_REQUEST_TIMEOUT
        });
        if std::time::Instant::now() >= stage_deadline {
            return Err(Error::wsl(
                "WSL2 launch timed out before staging the session.",
            ));
        }
        if spec
            .env
            .contains_key(runner_core::protocol::hook::GENERATION_ENV)
        {
            if let Some(endpoint) = self.hook_endpoint.read().unwrap().as_ref() {
                spec.env.insert(
                    runner_core::protocol::hook::ENDPOINT_ENV.into(),
                    endpoint.0.to_string_lossy().into_owned(),
                );
            }
        }
        let (sidecar_linux, linux_cwd) = match verified {
            Some(pair) => pair,
            None => {
                let sidecar_windows = app_data_dir
                    .join("bin")
                    .join(runner_core::cli_install::AGENT_DEST_BIN_NAME);
                let sidecar = self.wsl().verify_interop_with_deadline(
                    distro,
                    user,
                    &sidecar_windows,
                    stage_deadline,
                )?;
                let cwd =
                    self.wsl()
                        .host_to_linux_with_deadline(distro, host_cwd, stage_deadline)?;
                (sidecar, cwd)
            }
        };

        // Reuse the per-launch incarnation staging dir from `spec.wsl_target`
        // (matching `system-prompt.md` and `pi`'s `runner-status.ts`), or
        // allocate a fresh ULID incarnation directory if unset.
        let (session_dir_linux, session_dir_unc) = match spec.wsl_target.as_ref().and_then(|t| {
            t.target_session_dir
                .as_ref()
                .zip(t.host_session_dir.as_ref())
        }) {
            Some((linux, unc)) => (linux.clone(), unc.clone()),
            None => {
                let gen_id = ulid::Ulid::new().to_string();
                (
                    crate::wsl::session_incarnation_dir_linux(
                        &wsl_env.linux_home,
                        app_data_dir,
                        &spec.session_id,
                        &gen_id,
                    ),
                    crate::wsl::session_incarnation_dir_unc(
                        distro,
                        &wsl_env.linux_home,
                        app_data_dir,
                        &spec.session_id,
                        &gen_id,
                    ),
                )
            }
        };
        crate::wsl::ensure_private_staging_dir_with_deadline(
            distro,
            user,
            &session_dir_linux,
            stage_deadline,
        )?;
        // Stage pi's `runner-status.ts` here (keeping `Pi::launch_args()` pure)
        // only after `ensure_private_staging_dir` has secured the directory (#988 SF-12).
        if spec.agent_runtime == Some(Runtime::Pi)
            && crate::runtimes::status_hooks_enabled(&spec.env)
        {
            crate::runtimes::pi::pi_status::stage_wsl_extension(&session_dir_unc)?;
            private_files.push(format!("{session_dir_linux}/runner-status.ts"));
        }
        let bin_dir_unc = session_dir_unc.join("bin");
        std::fs::create_dir_all(&bin_dir_unc)?;

        // Translate `MISSION_CWD` to Linux path so WSL2 agents/tools reading
        // `$MISSION_CWD` see a valid Linux directory rather than a Windows/UNC path.
        let mut wsl_forwarded_values = BTreeMap::new();
        for key in runner_core::wsl_paths::wsl_forwarded_env_keys() {
            if let Some(val) = spec.env.get(*key) {
                let value = if *key == runner_core::wsl_paths::MISSION_CWD_ENV {
                    self.wsl()
                        .host_to_linux_with_deadline(distro, val, stage_deadline)
                        .unwrap_or_else(|_| val.clone())
                } else {
                    val.clone()
                };
                wsl_forwarded_values.insert((*key).to_owned(), value);
            }
        }
        let private_dev_data_dir = runner_core::app_paths::dev_data_dir_env_value()?;
        append_private_dev_data_dir(&mut wsl_forwarded_values, private_dev_data_dir);
        let shim_content = crate::wsl::render_runner_shim(
            &sidecar_linux,
            distro,
            &wsl_env.automount_root,
            &wsl_env.linux_home,
            &session_dir_linux,
            runner_core::wsl_paths::wsl_forwarded_env_keys(),
            &wsl_forwarded_values,
        );
        std::fs::write(bin_dir_unc.join("runner"), shim_content.as_bytes())?;

        // Reconcile the managed `runner` skill inside WSL if enabled on host.
        crate::wsl::WslService::reconcile_agent_skill_in_wsl(
            distro,
            &wsl_env.linux_home,
            app_data_dir,
            cfg!(debug_assertions),
        );

        // Build Linux-side extra_env from role env overrides, Runner vars, and runtime launch env.
        let mut linux_extra_env = BTreeMap::new();
        for (k, v) in role_env {
            linux_extra_env.insert(k.clone(), v.clone());
        }
        for (k, v) in &wsl_forwarded_values {
            linux_extra_env.insert(k.clone(), v.clone());
        }
        linux_extra_env.insert("TERM".into(), "xterm-256color".into());
        linux_extra_env.insert("COLORTERM".into(), "truecolor".into());
        let mut bootstrap_env_remove: Vec<String> = Vec::new();
        if let Some(rt) = spec.agent_runtime {
            let adapter = crate::runtimes::adapter(rt);
            for &(k, v) in adapter.launch_env_for_target(crate::runtimes::TargetOs::Linux) {
                if !role_env.contains_key(k) {
                    linux_extra_env.insert(k.to_owned(), v.to_owned());
                }
            }
            for &key in adapter.launch_env_remove_for_target(crate::runtimes::TargetOs::Linux) {
                if !role_env.contains_key(key) && !bootstrap_env_remove.iter().any(|k| k == key) {
                    bootstrap_env_remove.push(key.to_owned());
                }
            }
        }
        for key in &spec.env_remove {
            if !bootstrap_env_remove.iter().any(|k| k == key) {
                bootstrap_env_remove.push(key.clone());
            }
        }
        for key in &bootstrap_env_remove {
            linux_extra_env.remove(key);
        }

        let bootstrap = crate::wsl::render_bootstrap_script(&crate::wsl::BootstrapSpec {
            session_dir: session_dir_linux.clone(),
            distro: distro.clone(),
            automount_root: wsl_env.automount_root.clone(),
            linux_home: wsl_env.linux_home.clone(),
            captured_env: wsl_env.env.clone(),
            extra_env: linux_extra_env,
            env_remove: bootstrap_env_remove,
            private_files,
            program: spec.command.clone(),
            args: spec.args.clone(),
        });
        std::fs::write(session_dir_unc.join("bootstrap.sh"), bootstrap.as_bytes())?;

        spec.command = "wsl.exe".to_owned();
        spec.args = vec![
            "-d".into(),
            distro.clone(),
            "-u".into(),
            user.clone(),
            "--cd".into(),
            linux_cwd.clone(),
            "--exec".into(),
            "/bin/sh".into(),
            format!("{session_dir_linux}/bootstrap.sh"),
        ];
        // ConPTY must not run SetCurrentDirectoryW on a \\wsl.localhost UNC path,
        // and Windows `wsl.exe` must not inherit colon-separated Linux `shell_path`.
        spec.cwd = None;
        spec.shim_dir = None;
        spec.bundled_bin_dir = None;
        spec.shell_path = None;
        spec.execution_target = target.clone();
        spec.wsl_stop_meta = Some(crate::wsl::WslStopMeta {
            target: target.clone(),
            pgid_linux_path: format!("{session_dir_linux}/pgid"),
            session_dir_unc,
        });
        Ok(linux_cwd)
    }

    /// RAII guard that removes a staged WSL2 incarnation directory if launch
    /// fails, cancels, or hits daemon shutdown before `PtyRuntime::spawn`
    /// assumes ownership (#988).
    pub(super) fn wsl_staging_guard(
        target: &runner_core::wsl_paths::ExecutionTarget,
        wsl_env: Option<&crate::wsl::WslSessionEnv>,
        app_data_dir: &Path,
        session_id: &str,
        generation: Option<&str>,
    ) -> Option<WslStagingGuard> {
        let (
            runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, .. },
            Some(env),
            Some(generation),
        ) = (target, wsl_env, generation)
        else {
            return None;
        };
        let dir = crate::wsl::session_incarnation_dir_unc(
            distro,
            &env.linux_home,
            app_data_dir,
            session_id,
            generation,
        );
        Some(WslStagingGuard {
            target: target.clone(),
            dir: Some(dir),
        })
    }

    /// Writes a `#1602` file-backed role/system instruction file into the WSL2
    /// launch incarnation directory with LF line endings and returns its Linux path.
    pub(super) fn stage_wsl_system_prompt(
        target: &runner_core::wsl_paths::ExecutionTarget,
        wsl_env: &crate::wsl::WslSessionEnv,
        app_data_dir: &Path,
        session_id: &str,
        generation: &str,
        body: &str,
        deadline: Option<std::time::Instant>,
    ) -> Result<String> {
        let runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, user } = target else {
            return Err(Error::msg("stage_wsl_system_prompt requires Wsl2 target"));
        };
        let session_dir_linux = crate::wsl::session_incarnation_dir_linux(
            &wsl_env.linux_home,
            app_data_dir,
            session_id,
            generation,
        );
        let session_dir_unc = crate::wsl::session_incarnation_dir_unc(
            distro,
            &wsl_env.linux_home,
            app_data_dir,
            session_id,
            generation,
        );
        let stage_deadline =
            deadline.unwrap_or_else(|| std::time::Instant::now() + Duration::from_secs(5));
        crate::wsl::ensure_private_staging_dir_with_deadline(
            distro,
            user,
            &session_dir_linux,
            stage_deadline,
        )?;
        let normalized = body.replace("\r\n", "\n");
        std::fs::write(
            session_dir_unc.join("system-prompt.md"),
            normalized.as_bytes(),
        )?;
        Ok(format!("{session_dir_linux}/system-prompt.md"))
    }

    /// Builds the unified `RuntimeTargetContext` for a WSL2 launch/probe when
    /// `execution_target` is `Wsl2` and `wsl_env` was resolved during pre-flight.
    pub(super) fn build_wsl_target_context(
        &self,
        execution_target: &runner_core::wsl_paths::ExecutionTarget,
        wsl_env: Option<&crate::wsl::WslSessionEnv>,
        session_staging: Option<(&Path, &str, Option<&str>)>,
        host_cwd: Option<&Path>,
        deadline: Option<std::time::Instant>,
    ) -> Result<Option<crate::runtimes::RuntimeTargetContext>> {
        let (runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, .. }, Some(wsl_env)) =
            (execution_target, wsl_env)
        else {
            return Ok(None);
        };
        let target_cwd = match host_cwd {
            Some(cwd) => {
                let translate_deadline =
                    deadline.unwrap_or_else(|| std::time::Instant::now() + Duration::from_secs(5));
                Some(self.wsl().host_to_linux_with_deadline(
                    distro,
                    &cwd.to_string_lossy(),
                    translate_deadline,
                )?)
            }
            None => None,
        };
        Ok(crate::runtimes::RuntimeTargetContext::for_wsl_incarnation(
            execution_target,
            wsl_env,
            session_staging,
            host_cwd,
            target_cwd,
        ))
    }

    pub(super) fn enter_launch_gate(&self, session_id: &str, runtime_key: &str) {
        crate::runtimes::for_key(runtime_key).launch_gate(session_id, &self.launch_gate);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn seed_runtime_project_trust_for_target(
        &self,
        session_id: &str,
        runtime_key: &str,
        cwd: Option<&Path>,
        copilot_home: Option<&str>,
        claude_config_dir: Option<&str>,
        args: Option<&[String]>,
        env: &BTreeMap<String, String>,
        target: Option<&crate::runtimes::RuntimeTargetContext>,
    ) -> Result<bool> {
        self.seed_runtime_project_trust_for_target_with_deadline(
            session_id,
            runtime_key,
            cwd,
            copilot_home,
            claude_config_dir,
            args,
            env,
            target,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn seed_runtime_project_trust_for_target_with_deadline(
        &self,
        session_id: &str,
        runtime_key: &str,
        cwd: Option<&Path>,
        copilot_home: Option<&str>,
        claude_config_dir: Option<&str>,
        args: Option<&[String]>,
        env: &BTreeMap<String, String>,
        target: Option<&crate::runtimes::RuntimeTargetContext>,
        deadline: Option<Instant>,
    ) -> Result<bool> {
        let Some(cwd) = cwd else {
            return Ok(args.is_some_and(|args| {
                crate::runtimes::for_key(runtime_key)
                    .starts_trusted_for_target(None, args, env, target)
            }));
        };
        let (sid, rt, cwd_owned, ch, cc, args_owned, env_owned, target_owned) = (
            session_id.to_owned(),
            runtime_key.to_owned(),
            cwd.to_path_buf(),
            copilot_home.map(str::to_owned),
            claude_config_dir.map(str::to_owned),
            args.map(<[String]>::to_vec),
            env.clone(),
            target.cloned(),
        );
        match self
            .path_lookup()
            .run_with_deadline(cwd, deadline, move |_| {
                let adapter = crate::runtimes::for_key(&rt);
                if let Err(e) = adapter.seed_trust_for_target(
                    &sid,
                    Some(&cwd_owned),
                    ch.as_deref(),
                    cc.as_deref(),
                    &env_owned,
                    target_owned.as_ref(),
                ) {
                    log::warn!(
                        "failed to seed {:?} project trust: session={sid} cwd={} error={e}",
                        Runtime::parse(&rt),
                        cwd_owned.display()
                    );
                }
                Ok(args_owned.as_deref().is_some_and(|args| {
                    adapter.starts_trusted_for_target(
                        Some(&cwd_owned),
                        args,
                        &env_owned,
                        target_owned.as_ref(),
                    )
                }))
            }) {
            Ok(trusted) => Ok(trusted),
            Err(error) if error.is_path_unavailable() => Err(error),
            Err(error) => {
                log::warn!(
                    "failed to seed {:?} project trust: session={session_id} cwd={} error={error}",
                    Runtime::parse(runtime_key),
                    cwd.display()
                );
                Ok(false)
            }
        }
    }

    /// Like [`Self::base_spawn_spec_with_shell_env`], isolating WSL2 sessions
    /// from host Windows `shell_env.vars` (seeding from `wsl_env.env` with POSIX
    /// case-sensitivity and omitting Windows `RUNNER_SESSION_CLI` / `bundled_bin_dir`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn base_spawn_spec_for_target(
        &self,
        session_id: String,
        role: &Role,
        cwd: Option<String>,
        mission: bool,
        shim_dir: Option<PathBuf>,
        bundled_bin_dir: Option<PathBuf>,
        initial_size: Option<(u16, u16)>,
        extra_env: BTreeMap<String, String>,
        shell_env: Option<crate::shell_path::LoginShellEnv>,
        wsl_env: Option<&crate::wsl::WslSessionEnv>,
    ) -> SpawnSpec {
        if let Some(wsl_env) = wsl_env {
            let mut env = agent_env_with_case(
                wsl_env.env.clone(),
                &role.env,
                extra_env,
                &role.runtime,
                false,
            );
            if !Runtime::parse(&role.runtime).is_some_and(Runtime::is_shell) {
                env.insert(SESSION_ID_ENV.into(), session_id.clone());
            }
            return SpawnSpec {
                agent_runtime: Runtime::parse(&role.runtime),
                pending_turn: None,
                session_id,
                cwd: cwd.map(PathBuf::from),
                command: role.command.clone(),
                args: role.args.clone(),
                env,
                env_remove: Vec::new(),
                mission,
                shim_dir: None,
                bundled_bin_dir: None,
                shell_path: Some(wsl_env.path().to_owned()),
                initial_size,
                initial_cell_size: self.last_desktop_cell_size(),
                execution_target: runner_core::wsl_paths::ExecutionTarget::Native,
                wsl_stop_meta: None,
                wsl_target: None,
            };
        }
        let shell_env = shell_env.unwrap_or_else(|| {
            self.shell_env
                .read()
                .expect("runtime shell environment lock poisoned")
                .clone()
        });
        self.base_spawn_spec_with_shell_env(
            session_id,
            role,
            cwd,
            mission,
            shim_dir,
            bundled_bin_dir,
            initial_size,
            extra_env,
            shell_env,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn base_spawn_spec_with_shell_env(
        &self,
        session_id: String,
        role: &Role,
        cwd: Option<String>,
        mission: bool,
        shim_dir: Option<PathBuf>,
        bundled_bin_dir: Option<PathBuf>,
        initial_size: Option<(u16, u16)>,
        extra_env: BTreeMap<String, String>,
        shell_env: crate::shell_path::LoginShellEnv,
    ) -> SpawnSpec {
        let mut env = agent_env(shell_env.vars, &role.env, extra_env, &role.runtime);
        // Every agent session can address itself, so `runner mission start`
        // from a chat links the mission to it (#748). Terminals cannot be linked.
        if !Runtime::parse(&role.runtime).is_some_and(Runtime::is_shell) {
            env.insert(SESSION_ID_ENV.into(), session_id.clone());
        }
        let mut spec = self.native_process(SpawnSpec {
            agent_runtime: Runtime::parse(&role.runtime),
            session_id,
            cwd: cwd.map(PathBuf::from),
            command: role.command.clone(),
            args: role.args.clone(),
            env,
            mission,
            shim_dir,
            bundled_bin_dir,
            shell_path: shell_env.path,
            initial_size,
            ..Default::default()
        });
        for &name in crate::runtimes::for_key(&role.runtime).launch_env_remove() {
            if !role.env.contains_key(name) {
                spec.remove_env(name, cfg!(windows));
            }
        }
        spec
    }

    pub(super) fn native_process(&self, mut spec: SpawnSpec) -> SpawnSpec {
        // Login shells may put another build's `runner` ahead of these
        // directories; that `runner` hands the invocation back to this one (#1149).
        if let Some(cli) = spec.shim_dir.as_ref().or(spec.bundled_bin_dir.as_ref()) {
            spec.env.insert(
                SESSION_CLI_ENV.into(),
                cli.join(runner_core::cli_install::AGENT_DEST_BIN_NAME)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        spec.initial_cell_size = self.last_desktop_cell_size();
        spec
    }

    /// The PTY for a CLI's own update command (#533): the agent
    /// environment `base_spawn_spec` builds, without Runner's layers — no
    /// role env, mission variables, bundled CLI, hooks or #475 quiet flags.
    /// It has no `sessions` row; `spawn_unlisted` runs it.
    pub fn update_spawn_spec(
        &self,
        command: String,
        args: Vec<String>,
        cwd: Option<PathBuf>,
        initial_size: (u16, u16),
    ) -> SpawnSpec {
        let shell_env = self
            .shell_env
            .read()
            .expect("runtime shell environment lock poisoned")
            .clone();
        SpawnSpec {
            agent_runtime: None,
            pending_turn: None,
            session_id: ulid::Ulid::new().to_string(),
            cwd,
            command,
            args,
            env: agent_env(shell_env.vars, &HashMap::new(), BTreeMap::new(), ""),
            env_remove: Vec::new(),
            mission: false,
            shim_dir: None,
            bundled_bin_dir: None,
            shell_path: shell_env.path,
            initial_size: Some(initial_size),
            initial_cell_size: self.last_desktop_cell_size(),
            execution_target: runner_core::wsl_paths::ExecutionTarget::Native,
            wsl_stop_meta: None,
            wsl_target: None,
        }
    }

    /// Apply the runtime adapter's resume + trailing args to a
    /// `SpawnSpec`. Mirrors what the portable-pty `spawn` paths
    /// did inline; factored out so spawn / spawn_direct / resume
    /// can share the argv composition.
    ///
    /// `first_turn` is the composed first-user-turn body (member prompt for missions,
    /// persona for direct chats). When the runtime accepts the
    /// positional `[PROMPT]` argv and the body fits in
    /// `FIRST_TURN_ARGV_MAX_BYTES`, the body lands as the trailing
    /// positional. Returns whether the body was delivered via argv
    /// so the caller can warn if a supported runtime somehow missed
    /// the deterministic path.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_runtime_args(
        &self,
        spec: &mut SpawnSpec,
        role: &Role,
        plan: &router::runtime::ResumePlan,
        app_data_dir: &Path,
        system_prompt_path: Option<&Path>,
        first_turn: Option<&str>,
        mission_bus_dir: Option<&Path>,
        pool: Option<&DbPool>,
    ) -> bool {
        self.apply_runtime_args_with_prompt(
            spec,
            role,
            plan,
            app_data_dir,
            system_prompt_path,
            None,
            first_turn,
            mission_bus_dir,
            pool,
        )
        .map(|result| result.delivered_via_argv)
        .unwrap_or(false)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_runtime_args_with_options(
        &self,
        spec: &mut SpawnSpec,
        role: &Role,
        plan: &router::runtime::ResumePlan,
        app_data_dir: &Path,
        system_prompt_path: Option<&Path>,
        first_turn: Option<&str>,
        mission_bus_dir: Option<&Path>,
        pool: Option<&DbPool>,
        options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
    ) -> bool {
        self.apply_runtime_args_with_options_and_prompt(
            spec,
            role,
            plan,
            app_data_dir,
            system_prompt_path,
            None,
            first_turn,
            mission_bus_dir,
            pool,
            options,
        )
        .map(|result| result.delivered_via_argv)
        .unwrap_or(false)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_runtime_args_with_prompt(
        &self,
        spec: &mut SpawnSpec,
        role: &Role,
        plan: &router::runtime::ResumePlan,
        app_data_dir: &Path,
        system_prompt_path: Option<&Path>,
        system_prompt_body: Option<&str>,
        first_turn: Option<&str>,
        mission_bus_dir: Option<&Path>,
        pool: Option<&DbPool>,
    ) -> Result<ApplyRuntimeArgsResult> {
        let options = pool
            .map(|pool| Self::runtime_launch_options(pool, &role.runtime))
            .unwrap_or_default();
        self.apply_runtime_args_with_options_and_prompt(
            spec,
            role,
            plan,
            app_data_dir,
            system_prompt_path,
            system_prompt_body,
            first_turn,
            mission_bus_dir,
            pool,
            &options,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_runtime_args_with_options_and_prompt(
        &self,
        spec: &mut SpawnSpec,
        role: &Role,
        plan: &router::runtime::ResumePlan,
        app_data_dir: &Path,
        system_prompt_path: Option<&Path>,
        system_prompt_body: Option<&str>,
        first_turn: Option<&str>,
        mission_bus_dir: Option<&Path>,
        pool: Option<&DbPool>,
        options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
    ) -> Result<ApplyRuntimeArgsResult> {
        let effective_role = crate::runtimes::apply_launch_options(role, spec.mission, options);
        let role = &effective_role;
        spec.args.clone_from(&role.args);
        let supports_status_hooks = Runtime::parse(&role.runtime).is_some_and(|runtime| {
            runner_core::protocol::runtime::RuntimeLaunchOption::StatusHooks.supported(runtime)
        });
        if !spec.mission && supports_status_hooks && !options.status_hooks {
            spec.env
                .insert(crate::runtimes::STATUS_HOOKS_ENV.into(), "false".into());
        }
        if !options.remote_plugin_catalog {
            spec.env
                .insert(crate::runtimes::REMOTE_PLUGIN_ENV.into(), "false".into());
        }
        let adapter = self.runtime_adapter(&role.runtime);
        let env = crate::shell_path::LoginShellEnv {
            path: spec.shell_path.clone(),
            vars: spec.env.clone(),
        };
        let default_model = Runtime::parse(&role.runtime).and_then(|runtime| {
            self.discovery_state
                .read()
                .ok()?
                .models
                .catalog(
                    runtime,
                    &crate::runtime_status::models::source_with_main(
                        runtime,
                        &spec.command,
                        &env,
                        pool,
                    ),
                )?
                .default_model
                .clone()
        });
        spec.agent_runtime = Runtime::parse(&role.runtime);
        spec.pending_turn = adapter
            .status_hooks()
            .is_some_and(|hooks| hooks.tracks_pending_turn())
            .then_some(!plan.resuming && first_turn.is_some_and(|body| !body.trim().is_empty()));
        let inline_system_prompt_body = adapter
            .prompt_channels()
            .system_prompt_inline
            .then_some(system_prompt_body)
            .flatten();
        #[cfg(any(windows, test))]
        use crate::session::launch;
        #[cfg(any(windows, test))]
        let (windows_argv_guard, windows_shim, windows_batch_shim) =
            if spec.execution_target.is_wsl() {
                (false, None, false)
            } else {
                #[cfg(test)]
                let override_mode = self.windows_argv_test_mode();
                #[cfg(not(test))]
                let override_mode: Option<()> = None;
                let inline_fits_argv = inline_system_prompt_body
                    .is_none_or(|b| b.len() <= router::runtime::FIRST_TURN_ARGV_MAX_BYTES);
                let first_turn_fits_argv = plan.resuming
                    || first_turn
                        .is_none_or(|b| b.len() <= router::runtime::FIRST_TURN_ARGV_MAX_BYTES);
                #[cfg(test)]
                if let Some(mode) = override_mode {
                    match mode {
                        WindowsArgvTestMode::NativeExe => (true, None, false),
                        WindowsArgvTestMode::BatchShim => (true, None, true),
                        WindowsArgvTestMode::UnwrappedNodeShim(shim) => {
                            if inline_fits_argv && first_turn_fits_argv {
                                (true, Some(shim), false)
                            } else {
                                (true, None, true)
                            }
                        }
                    }
                } else {
                    #[cfg(windows)]
                    {
                        let shim = (launch::is_windows_batch(&spec.command)
                            && inline_fits_argv
                            && first_turn_fits_argv)
                            .then(|| launch::unwrap_windows_cmd_shim(spec))
                            .flatten();
                        let batch = shim.is_none() && launch::is_windows_batch(&spec.command);
                        (true, shim, batch)
                    }
                    #[cfg(not(windows))]
                    {
                        (false, None, false)
                    }
                }
                #[cfg(not(test))]
                {
                    let _ = override_mode;
                    let shim = (launch::is_windows_batch(&spec.command)
                        && inline_fits_argv
                        && first_turn_fits_argv)
                        .then(|| launch::unwrap_windows_cmd_shim(spec))
                        .flatten();
                    let batch = shim.is_none() && launch::is_windows_batch(&spec.command);
                    (true, shim, batch)
                }
            };
        #[cfg(not(any(windows, test)))]
        let windows_batch_shim = false;
        let inline_fell_back =
            adapter.inline_system_prompt_falls_back(inline_system_prompt_body, windows_batch_shim);
        let argv_system_prompt_body = (!inline_fell_back)
            .then_some(inline_system_prompt_body)
            .flatten();
        let argv_first_turn = if inline_fell_back || windows_batch_shim {
            None
        } else {
            first_turn
        };
        if let Some(hooks) = adapter.status_hooks().filter(|_| {
            options.status_hooks
                || spec.mission
                || matches!(
                    Runtime::parse(&role.runtime),
                    Some(
                        Runtime::Codex
                            | Runtime::ClaudeCode
                            | Runtime::Pi
                            | Runtime::Cursor
                            | Runtime::OpenCode
                            | Runtime::Copilot
                            | Runtime::Grok
                    )
                )
        }) {
            let env = hooks.env(&role.args, plan, app_data_dir, spec);
            spec.env.extend(env);
        }
        let system_prompt = system_prompt_path.map(|path| path.to_string_lossy());
        let target_ctx = spec.wsl_target.clone();
        let ctx_env = adapter.launch_context_env(&crate::runtimes::LaunchContext {
            default_model: default_model.as_deref(),
            env: &spec.env,
            cwd: spec.cwd.as_deref(),
            role_args: &role.args,
            app_data_dir,
            session_id: &spec.session_id,
            resuming: plan.resuming,
            mission: spec.mission,
            model: role.model.as_deref(),
            effort: role.effort.as_deref(),
            codex_speed: role.codex_speed,
            codex_tui_workspace: options.tui_workspace,
            system_prompt: system_prompt.as_deref(),
            system_prompt_body: argv_system_prompt_body,
            first_turn: argv_first_turn,
            windows_batch_shim,
            target: target_ctx.as_ref(),
        });
        apply_launch_env_map(
            &mut spec.env,
            ctx_env,
            !spec.execution_target.is_wsl() && cfg!(windows),
        );
        let custom_flags = crate::runtimes::custom_flags::parse_lossy(&options.custom_flags);
        let launch_ctx = crate::runtimes::LaunchContext {
            default_model: default_model.as_deref(),
            env: &spec.env,
            cwd: spec.cwd.as_deref(),
            role_args: &role.args,
            app_data_dir,
            session_id: &spec.session_id,
            resuming: plan.resuming,
            model: role.model.as_deref(),
            effort: role.effort.as_deref(),
            codex_speed: role.codex_speed,
            codex_tui_workspace: options.tui_workspace,
            system_prompt: system_prompt.as_deref(),
            system_prompt_body: argv_system_prompt_body,
            first_turn: argv_first_turn,
            mission: spec.mission,
            windows_batch_shim,
            target: target_ctx.as_ref(),
        };
        let compose = |ctx: &crate::runtimes::LaunchContext<'_>| {
            compose_args(
                adapter,
                &custom_flags,
                &spec.args,
                plan,
                mission_bus_dir,
                ctx,
            )
        };
        let (args, _, delivered_via_argv) = compose(&launch_ctx);
        #[cfg(any(windows, test))]
        let (args, delivered_via_argv, inline_fell_back, windows_batch_fallback) =
            if windows_argv_guard {
                match windows_shim {
                    Some(shim)
                        if launch::windows_command_line_utf16_len(
                            &shim.program,
                            shim.prefix_args.iter().chain(&args).map(String::as_str),
                        ) <= launch::WINDOWS_CREATE_PROCESS_ARGV_SAFE_LIMIT =>
                    {
                        spec.command = shim.program;
                        if let Some(p) = shim.node_path_prefix.as_deref() {
                            launch::merge_windows_node_path(
                                &mut spec.env,
                                p,
                                std::env::var("NODE_PATH").ok().as_deref(),
                            );
                        }
                        (
                            [shim.prefix_args, args].concat(),
                            delivered_via_argv,
                            inline_fell_back,
                            false,
                        )
                    }
                    Some(_)
                        if delivered_via_argv
                            || adapter.inline_system_prompt_falls_back(
                                inline_system_prompt_body,
                                true,
                            ) =>
                    {
                        let folded = adapter
                            .inline_system_prompt_falls_back(inline_system_prompt_body, true);
                        (
                            compose(&crate::runtimes::LaunchContext {
                                first_turn: None,
                                system_prompt_body: None,
                                windows_batch_shim: true,
                                ..launch_ctx
                            })
                            .0,
                            false,
                            folded,
                            true,
                        )
                    }
                    None if !windows_batch_shim
                        && argv_system_prompt_body.is_some_and(|b| !b.trim().is_empty())
                        && launch::windows_command_line_utf16_len(
                            &spec.command,
                            args.iter().map(String::as_str),
                        ) > launch::WINDOWS_CREATE_PROCESS_ARGV_SAFE_LIMIT =>
                    {
                        (
                            compose(&crate::runtimes::LaunchContext {
                                first_turn: None,
                                system_prompt_body: None,
                                windows_batch_shim: true,
                                ..launch_ctx
                            })
                            .0,
                            false,
                            true,
                            false,
                        )
                    }
                    _ => (
                        args,
                        delivered_via_argv,
                        inline_fell_back,
                        windows_batch_shim,
                    ),
                }
            } else {
                (
                    args,
                    delivered_via_argv,
                    inline_fell_back,
                    windows_batch_shim,
                )
            };
        #[cfg(not(any(windows, test)))]
        let windows_batch_fallback = false;
        if plan.resuming && inline_fell_back {
            return Err(Error::msg(format!(
                "cannot deliver inline system prompt on resume for {}: prompt exceeds argv limit or requires a Windows batch shim; shorten the role/crew prompt, use a native executable, or restart the session fresh",
                role.runtime
            )));
        }
        spec.args = args;
        let paste_first_turn = if delivered_via_argv || plan.resuming {
            None
        } else if inline_fell_back {
            inline_system_prompt_body
                .map(str::trim)
                .filter(|body| !body.is_empty())
                .map(|body| crate::runtimes::generic::fold_prompt(body, first_turn))
                .or_else(|| first_turn.map(str::to_owned))
        } else {
            first_turn.map(str::to_owned)
        };
        Ok(ApplyRuntimeArgsResult {
            delivered_via_argv,
            paste_first_turn,
            inline_system_prompt_folded: inline_fell_back,
            windows_batch_fallback,
        })
    }

    /// True iff the `sessions` row for `session_id` is still in the
    /// DB. False if the row was deleted out from under an in-flight
    /// spawn — most commonly `role_delete` removing the role's
    /// sessions, but also covers manual
    /// DB cleanup or any other path that drops the row while a
    /// gated spawn was asleep. Returns false on pool errors so the
    /// caller treats "can't tell" the same as "deleted" and bails
    /// out of the spawn — losing a session on a transient DB hiccup
    /// is preferable to leaving an orphan PTY attached to no row.
    pub(super) fn session_row_exists(pool: &DbPool, session_id: &str) -> bool {
        let Ok(conn) = pool.get() else { return false };
        crate::repo::session::exists(&conn, session_id).unwrap_or(false)
    }

    /// The row's persisted last size: the hint from registration until a
    /// frontend push lands, then whatever `resize` recorded.
    pub(super) fn persisted_size(pool: &DbPool, session_id: &str) -> Option<(u16, u16)> {
        let conn = pool.get().ok()?;
        let row = crate::repo::session::get_row(&conn, session_id).ok()??;
        row.last_cols.zip(row.last_rows)
    }

    pub(super) fn runtime_pid(&self, rt_session: &RuntimeSession) -> Option<i32> {
        self.runtime
            .status(rt_session)
            .ok()
            .flatten()
            .and_then(|status| status.pid)
    }
}

pub(super) fn resolve_spawn_cwd(
    explicit: Option<&str>,
    role_default: Option<&str>,
) -> Option<String> {
    [explicit, role_default]
        .into_iter()
        .flatten()
        .find(|cwd| !cwd.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| {
            runner_core::app_paths::home_dir()
                .and_then(|home| home.into_os_string().into_string().ok())
        })
}

pub(super) fn resolve_spawn_cwd_for_target(
    target: &runner_core::wsl_paths::ExecutionTarget,
    explicit: Option<&str>,
    role_default: Option<&str>,
    wsl_home: Option<&str>,
) -> Option<String> {
    if let Some(found) = [explicit, role_default]
        .into_iter()
        .flatten()
        .find(|cwd| !cwd.trim().is_empty())
    {
        return Some(found.to_owned());
    }
    if let (runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, .. }, Some(linux_home)) =
        (target, wsl_home)
    {
        return Some(runner_core::wsl_paths::linux_to_wsl_unc(distro, linux_home));
    }
    resolve_spawn_cwd(explicit, role_default)
}

/// Resolve the role config a spawn should actually use (feature 41).
/// Layering is role template, then runtime override, then model/effort
/// overrides. `None` means the role row applies unchanged; a runtime
/// override naming the role's own runtime is no override.
pub(crate) fn resolve_runtime_override(
    role: &Role,
    runtime_override: Option<&str>,
    model_override: Option<&str>,
    effort_override: Option<&str>,
) -> Result<Option<Role>> {
    let runtime_override = runtime_override
        .map(str::trim)
        .filter(|name| !name.is_empty() && *name != role.runtime.as_str());
    let model_override = model_override
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let effort_override = effort_override
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if runtime_override.is_none() && model_override.is_none() && effort_override.is_none() {
        return Ok(None);
    }
    let mut effective = role.clone();
    if let Some(name) = runtime_override {
        let def = crate::runtimes::for_key(name)
            .catalog()
            .ok_or_else(|| Error::msg(format!("unknown runtime: {name}")))?;
        effective.runtime = def.name.to_string();
        effective.command = def.command.to_string();
        effective.args = crate::runtimes::adapter(def.name)
            .permissions()
            .apply(&[], crate::ops::role::default_permission_mode());
        // A differing engine starts from its own defaults; the
        // role's model/effort belong to the original runtime.
        effective.model = None;
        effective.effort = None;
        effective.codex_speed = None;
    }
    if model_override.is_some() {
        effective.model = model_override.map(ToOwned::to_owned);
    }
    if effort_override.is_some() {
        effective.effort = effort_override.map(ToOwned::to_owned);
    }
    Ok(Some(effective))
}

pub(crate) fn runtime_direct_role(
    runtime: &str,
    command: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<Role> {
    let runtime = runtime.trim();
    if runtime.is_empty() {
        return Err(Error::msg("runtime is required"));
    }
    let registry = crate::runtimes::for_key(runtime).catalog();
    let command = command
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| registry.as_ref().map(|r| r.command))
        .ok_or_else(|| Error::msg(format!("unknown runtime: {runtime}")))?;
    let now = Utc::now();
    let args = if Runtime::parse(runtime).is_some_and(Runtime::is_shell) {
        crate::shell_path::shell_login_args(command)
    } else {
        crate::runtimes::for_key(runtime)
            .permissions()
            .apply(&[], crate::ops::role::default_permission_mode())
    };
    Ok(Role {
        id: format!("runtime:{runtime}"),
        handle: runtime.to_string(),
        display_name: registry
            .map(|r| r.display_name.to_string())
            .unwrap_or_else(|| runtime.to_string()),
        runtime: runtime.to_string(),
        command: command.to_string(),
        args,
        working_dir: None,
        system_prompt: None,
        env: HashMap::new(),
        model: model
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned),
        effort: effort
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned),
        codex_speed: None,
        created_at: now,
        updated_at: now,
    })
}

fn compose_args(
    adapter: &dyn crate::runtimes::RuntimeAdapter,
    custom_flags: &[String],
    role_args: &[String],
    plan: &router::runtime::ResumePlan,
    mission_dir: Option<&Path>,
    ctx: &crate::runtimes::LaunchContext<'_>,
) -> (Vec<String>, std::ops::Range<usize>, bool) {
    let mut args = Vec::new();
    if plan.prepend {
        args.extend(plan.args.iter().cloned());
    }
    let custom_start = args.len();
    args.extend(custom_flags.iter().cloned());
    let custom_end = args.len();
    args.extend(adapter.launch_role_args_for(role_args, ctx));
    if !plan.prepend {
        args.extend(plan.args.iter().cloned());
    }
    args.extend(adapter.mission_dir_args(mission_dir));
    args.extend(adapter.launch_args(ctx));
    (
        args,
        custom_start..custom_end,
        !adapter.first_turn_argv(ctx.first_turn).is_empty(),
    )
}

#[derive(Default)]
pub(crate) struct PreviewArgsOverrides<'a> {
    pub(crate) model: Option<&'a str>,
    pub(crate) effort: Option<&'a str>,
    pub(crate) prior_key: Option<&'a str>,
    pub(crate) codex_speed: Option<crate::model::CodexSpeed>,
    pub(crate) system_prompt: Option<&'a str>,
    pub(crate) target: Option<&'a crate::runtimes::RuntimeTargetContext>,
}

#[cfg(test)]
pub(crate) fn compose_preview_args(
    runtime: Runtime,
    mission: bool,
    options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
    app_data_dir: &Path,
    env: BTreeMap<String, String>,
    overrides: PreviewArgsOverrides<'_>,
) -> (Vec<String>, std::ops::Range<usize>) {
    compose_preview_args_for_adapter(
        runtime,
        crate::runtimes::adapter(runtime),
        mission,
        options,
        app_data_dir,
        env,
        overrides,
    )
}

pub(crate) fn compose_preview_args_for_adapter(
    runtime: Runtime,
    adapter: &dyn crate::runtimes::RuntimeAdapter,
    mission: bool,
    options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
    app_data_dir: &Path,
    mut env: BTreeMap<String, String>,
    overrides: PreviewArgsOverrides<'_>,
) -> (Vec<String>, std::ops::Range<usize>) {
    let PreviewArgsOverrides {
        model,
        effort,
        prior_key,
        codex_speed,
        system_prompt,
        target,
    } = overrides;
    let role = Role {
        id: String::new(),
        handle: String::new(),
        display_name: String::new(),
        runtime: runtime.key().into(),
        command: String::new(),
        args: if mission {
            adapter.permissions().mission_args()
        } else {
            Vec::new()
        },
        working_dir: None,
        system_prompt: system_prompt.map(str::to_owned),
        env: HashMap::new(),
        model: Some(model.unwrap_or("<model>").into()),
        effort: Some(effort.unwrap_or("<effort>").into()),
        codex_speed,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let role = crate::runtimes::apply_launch_options(&role, mission, options);
    if !mission
        && runner_core::protocol::runtime::RuntimeLaunchOption::StatusHooks.supported(runtime)
        && !options.status_hooks
    {
        env.insert(crate::runtimes::STATUS_HOOKS_ENV.into(), "false".into());
    }
    if !options.remote_plugin_catalog {
        env.insert(crate::runtimes::REMOTE_PLUGIN_ENV.into(), "false".into());
    }
    let mut plan = adapter.resume_plan_in(&crate::runtimes::ResumeContext {
        app_data_dir,
        session_id: "<session id>",
        prior_key,
    });
    if let Some(key) = &plan.assigned_key {
        for arg in &mut plan.args {
            if arg == key {
                *arg = "<session id>".into();
            } else if arg.contains(key) {
                *arg = arg.replace(key, "<session id>");
            }
        }
    }
    let custom_flags = crate::runtimes::custom_flags::parse_lossy(&options.custom_flags);
    let has_prompt_conflict = crate::runtimes::custom_flags::detect_prompt_conflict(
        Some(runtime),
        &custom_flags,
        &[],
        &env,
    )
    .is_some();
    let native_prompt = adapter.prompt_channels().system_prompt && !has_prompt_conflict;
    let system_prompt = if has_prompt_conflict {
        None
    } else {
        system_prompt.or_else(|| native_prompt.then_some("<role instruction file>"))
    };
    let first_turn = if mission {
        if native_prompt {
            "<mission goal or kickoff>"
        } else {
            "<role prompt, crew notes and mission goal>"
        }
    } else {
        "<first message>"
    };
    let ctx = crate::runtimes::LaunchContext {
        default_model: None,
        env: &env,
        cwd: None,
        role_args: &role.args,
        app_data_dir,
        session_id: "<session id>",
        resuming: prior_key.is_some(),
        mission,
        model: role.model.as_deref(),
        effort: role.effort.as_deref(),
        codex_speed,
        codex_tui_workspace: options.tui_workspace,
        system_prompt,
        system_prompt_body: adapter
            .prompt_channels()
            .system_prompt_inline
            .then_some(system_prompt)
            .flatten(),
        first_turn: Some(first_turn),
        windows_batch_shim: false,
        target,
    };
    let (args, custom_range, _) = compose_args(
        adapter,
        &custom_flags,
        &role.args,
        &plan,
        mission.then_some(Path::new("<mission folder>")),
        &ctx,
    );
    (args, custom_range)
}

impl SessionManager {
    #[cfg(test)]
    pub(crate) fn command_preview(
        &self,
        runtime: Runtime,
        command: &str,
        mission: bool,
        options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
        app_data_dir: &Path,
        env: BTreeMap<String, String>,
    ) -> runner_core::protocol::runtime::RuntimeCommandPreview {
        self.command_preview_for_target(runtime, command, mission, options, app_data_dir, env, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn command_preview_for_target(
        &self,
        runtime: Runtime,
        command: &str,
        mission: bool,
        options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
        app_data_dir: &Path,
        env: BTreeMap<String, String>,
        target: Option<&crate::runtimes::RuntimeTargetContext>,
    ) -> runner_core::protocol::runtime::RuntimeCommandPreview {
        self.command_preview_with_spec_and_target(
            runtime,
            crate::runtimes::adapter(runtime),
            runner_core::protocol::runtime_declarative::declarative_spec(runtime),
            command,
            mission,
            options,
            app_data_dir,
            env,
            target,
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn command_preview_with_spec(
        &self,
        runtime: Runtime,
        adapter: &dyn crate::runtimes::RuntimeAdapter,
        declarative: Option<&runner_core::protocol::runtime_declarative::DeclarativeRuntimeSpec>,
        command: &str,
        mission: bool,
        options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
        app_data_dir: &Path,
        env: BTreeMap<String, String>,
    ) -> runner_core::protocol::runtime::RuntimeCommandPreview {
        self.command_preview_with_spec_and_target(
            runtime,
            adapter,
            declarative,
            command,
            mission,
            options,
            app_data_dir,
            env,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn command_preview_with_spec_and_target(
        &self,
        runtime: Runtime,
        adapter: &dyn crate::runtimes::RuntimeAdapter,
        declarative: Option<&runner_core::protocol::runtime_declarative::DeclarativeRuntimeSpec>,
        command: &str,
        mission: bool,
        options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
        app_data_dir: &Path,
        env: BTreeMap<String, String>,
        target: Option<&crate::runtimes::RuntimeTargetContext>,
    ) -> runner_core::protocol::runtime::RuntimeCommandPreview {
        let system_prompt = (declarative.is_some()
            && adapter.prompt_channels().system_prompt_inline)
            .then_some("<system prompt>");
        let (args, custom_range) = compose_preview_args_for_adapter(
            runtime,
            adapter,
            mission,
            options,
            app_data_dir,
            env,
            PreviewArgsOverrides {
                system_prompt,
                target,
                ..Default::default()
            },
        );
        command_lines_with_spec(
            runtime,
            command,
            &args,
            custom_range,
            mission,
            options,
            app_data_dir,
            declarative,
            target,
        )
    }
}

fn flag_pair_takes_value(slice: &[&str], arg: &str, next: Option<&str>) -> bool {
    let Some(next) = next else {
        return false;
    };
    if next.starts_with('-') {
        return false;
    }
    slice
        .windows(2)
        .any(|pair| pair[0] == arg && pair[1] == next)
}

fn declarative_flag_takes_value(
    spec: &runner_core::protocol::runtime_declarative::DeclarativeRuntimeSpec,
    arg: &str,
    next: Option<&str>,
) -> bool {
    use runner_core::protocol::runtime_declarative::{
        FirstTurnDelivery, ResumeStrategy, SystemPromptDelivery,
    };
    spec.model_flag == Some(arg)
        || spec.effort_flag == Some(arg)
        || spec.mission_dir_flag == Some(arg)
        || matches!(spec.first_turn, FirstTurnDelivery::Flag(flag) if flag == arg)
        || matches!(
            spec.system_prompt,
            SystemPromptDelivery::FileFlag(flag) | SystemPromptDelivery::InlineFlag(flag)
                if flag == arg
        )
        || matches!(
            spec.resume,
            ResumeStrategy::SessionId { create_flag, resume_flag, .. }
                if create_flag == arg || resume_flag == arg
        )
        || matches!(spec.resume, ResumeStrategy::SessionFile { flag, .. } if flag == arg)
        || spec
            .permissions
            .strip_flags
            .iter()
            .any(|&(flag, takes_value)| takes_value && flag == arg)
        || spec
            .permissions
            .mission_bypass
            .is_some_and(|bypass| flag_pair_takes_value(bypass, arg, next))
        || flag_pair_takes_value(spec.default_args, arg, next)
}

fn declarative_is_mission_bypass_flag(
    spec: &runner_core::protocol::runtime_declarative::DeclarativeRuntimeSpec,
    arg: &str,
) -> bool {
    arg.starts_with('-')
        && spec
            .permissions
            .mission_bypass
            .is_some_and(|bypass| bypass.contains(&arg))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn command_lines_with_spec(
    runtime: Runtime,
    command: &str,
    args: &[String],
    custom_range: std::ops::Range<usize>,
    mission: bool,
    options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
    app_data_dir: &Path,
    declarative: Option<&runner_core::protocol::runtime_declarative::DeclarativeRuntimeSpec>,
    target: Option<&crate::runtimes::RuntimeTargetContext>,
) -> runner_core::protocol::runtime::RuntimeCommandPreview {
    use runner_core::protocol::runtime::{
        RuntimeCommandLine, RuntimeCommandNote as Note, RuntimeCommandPreview,
        RuntimeLaunchOption as OptionKey,
    };
    let mut lines = vec![RuntimeCommandLine {
        command: command.into(),
        note: Note::None,
        option: None,
    }];
    let mut i = 0;
    let mut hooks = Vec::new();
    while i < args.len() {
        if i == custom_range.start && !custom_range.is_empty() {
            let formatted =
                crate::runtimes::custom_flags::format_preview_args(&args[custom_range.clone()]);
            lines.push(RuntimeCommandLine {
                command: format!("  {formatted}"),
                note: Note::CustomFlags,
                option: None,
            });
            i = custom_range.end;
            continue;
        }
        let arg = &args[i];
        let next = args.get(i + 1).map(String::as_str);
        let takes_value = [
            "-c",
            "--config",
            "--ask-for-approval",
            "--sandbox",
            "--permission-mode",
            "--model",
            "-m",
            "--effort",
            "--thinking",
            "--reasoning-effort",
            "--add-dir",
            "--settings",
            "--enable",
            "-e",
            "--plugin-dir",
            "--log-file",
            "--session-id",
            "--append-system-prompt-file",
            "--append-system-prompt",
            "--prompt",
            "--",
        ]
        .contains(&arg.as_str())
            || declarative.is_some_and(|spec| declarative_flag_takes_value(spec, arg, next));
        let count = if takes_value && i + 1 < args.len() {
            2
        } else {
            1
        };
        let tokens = &args[i..i + count];
        let mut code = tokens.join(" ");
        let mut note = Note::Always;
        let mut option = None;
        if code.contains("<model>") || code.contains("<effort>") {
            note = if mission {
                Note::FromRole
            } else {
                Note::FromChat
            };
        }
        if code.contains("<system prompt>") {
            note = Note::FromRole;
        }
        if code.contains("<mission folder>") {
            note = Note::MissionFiles;
        }
        if code.contains("<role instruction file>") {
            note = Note::FromRole;
        }
        if code.contains("<first message>")
            || code.contains("<role prompt,")
            || code.contains("<mission goal or kickoff>")
        {
            code = code.trim_end().to_owned();
            note = if mission {
                Note::FirstTurn
            } else {
                Note::FromChat
            };
        }
        if code.contains("tui.terminal_title") {
            note = Note::NamesChat;
        }
        if code.contains("features.remote_plugin=false") {
            note = Note::CatalogOff;
            option = Some(OptionKey::RemotePluginCatalog);
        }
        if code.contains("features.tui_workspace=false") {
            note = Note::TuiWorkspaceOff;
            option = Some(OptionKey::TuiWorkspace);
        }
        if let Some(spec) = declarative {
            if mission && declarative_is_mission_bypass_flag(spec, arg) {
                note = Note::AlwaysInMissions;
                option = None;
            }
        } else if [
            "--ask-for-approval",
            "--sandbox",
            "--permission-mode",
            "--dangerously-skip-permissions",
        ]
        .contains(&arg.as_str())
        {
            note = if mission {
                Note::AlwaysInMissions
            } else if runtime == Runtime::Codex {
                Note::CodexBypass
            } else if runtime == Runtime::Antigravity {
                Note::AntigravityBypass
            } else {
                Note::ClaudeBypass
            };
            option = (!mission).then_some(OptionKey::Bypass);
        }
        if declarative.is_none() && arg == "--settings" && runtime == Runtime::Antigravity {
            if let [_, settings] =
                crate::runtimes::antigravity::antigravity_settings_args_for_target(
                    &[],
                    Path::new("<Runner data>"),
                    target,
                )
                .as_slice()
            {
                code = format!("--settings {settings}");
            }
            note = Note::NamesChat;
        } else if declarative.is_none() && arg == "--settings" {
            if let Some(value) = tokens
                .get(1)
                .and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok())
            {
                let events = value["hooks"].as_object().map_or(0, |hooks| hooks.len());
                code = format!("--settings {{\"tui\":\"fullscreen\",\"theme\":\"auto\",\"hooks\":{{…{events} events}}{}}}", if value["skipDangerousModePermissionPrompt"] == true { ",\"skipDangerousModePermissionPrompt\":true" } else { "" });
            }
            note = if mission {
                Note::AlwaysInMissions
            } else if options.bypass {
                Note::IdentityBypass
            } else {
                Note::Identity
            };
            option = (!mission && options.bypass).then_some(OptionKey::Bypass);
        }
        if declarative.is_none()
            && (code.contains("hooks.")
                || code.contains("mcp_servers.runner_hooks")
                || code == "--enable hooks"
                || code == "--dangerously-bypass-hook-trust")
        {
            hooks.push(code);
            i += count;
            continue;
        }
        if declarative.is_none() && arg == "-e" {
            note = if mission {
                Note::AlwaysInMissions
            } else {
                Note::Identity
            };
            option = None;
        } else if declarative.is_none() && arg == "--plugin-dir" {
            note = if mission {
                Note::AlwaysInMissions
            } else if options.status_hooks {
                Note::StatusHooks
            } else {
                Note::Identity
            };
            option = (!mission && options.status_hooks).then_some(OptionKey::StatusHooks);
        }
        code = code.replace(app_data_dir.to_string_lossy().as_ref(), "<Runner data>");
        if let Some(linux_app_data) = target
            .filter(|t| t.is_wsl())
            .and_then(|wsl| wsl.translate_host_path_to_target(app_data_dir))
        {
            code = code.replace(&linux_app_data, "<Runner data>");
        }
        let combine = lines.last().is_some_and(|line| {
            line.note != Note::CustomFlags
                && ((arg == "--sandbox" && line.command.contains("--ask-for-approval"))
                    || (code.contains("<effort>") && line.command.contains("<model>")))
        });
        if combine {
            let line = lines.last_mut().unwrap();
            line.command.push(' ');
            line.command.push_str(&code);
        } else {
            lines.push(RuntimeCommandLine {
                command: format!("  {code}"),
                note,
                option,
            });
        }
        i += count;
    }
    if !hooks.is_empty() {
        let count = hooks
            .iter()
            .filter(|line| line.starts_with("-c hooks."))
            .count();
        let note = Note::Identity;
        let option = None;
        let hook_lines = [
            RuntimeCommandLine {
                command: "  --enable hooks --dangerously-bypass-hook-trust".into(),
                note: note.clone(),
                option,
            },
            RuntimeCommandLine {
                command: format!(
                    "  -c mcp_servers.runner_hooks={{…}} -c hooks.<event>=[…] × {count}"
                ),
                note: note.clone(),
                option,
            },
        ];
        let index = lines
            .iter()
            .position(|line| {
                line.command.contains("<first message>")
                    || line.command.contains("<role prompt,")
                    || line.command.contains("<mission goal or kickoff>")
            })
            .unwrap_or(lines.len());
        lines.splice(index..index, hook_lines);
    }
    RuntimeCommandPreview {
        lines,
        custom_flags_warning: None,
    }
}

#[cfg(test)]
mod launch_preview_tests {
    use super::*;
    use runner_core::protocol::runtime::RuntimeLaunchOptions;

    #[test]
    fn preview_uses_composed_arguments_and_tracks_switches() {
        let core = crate::test_support::test_core();
        let root = tempfile::tempdir().unwrap();
        let options = RuntimeLaunchOptions {
            bypass: true,
            remote_plugin_catalog: false,
            tui_workspace: false,
            status_hooks: false,
            custom_flags: String::new(),
        };
        let preview = core.sessions.command_preview(
            Runtime::Codex,
            "codex",
            false,
            &options,
            root.path(),
            BTreeMap::new(),
        );
        let text = preview
            .lines
            .iter()
            .map(|line| line.command.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for value in [
            "--ask-for-approval never",
            "--sandbox danger-full-access",
            "--model <model>",
            "model_reasoning_effort=<effort>",
            crate::runtimes::codex::CODEX_TERMINAL_TITLE,
            "features.remote_plugin=false",
            "features.tui_workspace=false",
            "hooks.<event>=[…] × 2",
            "<first message>",
        ] {
            assert!(text.contains(value), "{value}: {text}");
        }
        let tui_workspace_line = preview
            .lines
            .iter()
            .find(|line| line.command.contains("features.tui_workspace=false"))
            .expect("Codex preview should include -c features.tui_workspace=false when off");
        assert_eq!(
            tui_workspace_line.note,
            runner_core::protocol::runtime::RuntimeCommandNote::TuiWorkspaceOff
        );
        assert_eq!(
            tui_workspace_line.option,
            Some(runner_core::protocol::runtime::RuntimeLaunchOption::TuiWorkspace)
        );
        for mission_flag in [false, true] {
            let enabled_preview = core.sessions.command_preview(
                Runtime::Codex,
                "codex",
                mission_flag,
                &RuntimeLaunchOptions {
                    tui_workspace: true,
                    ..Default::default()
                },
                root.path(),
                BTreeMap::new(),
            );
            assert!(
                enabled_preview.lines.iter().all(|line| !line
                    .command
                    .contains("features.tui_workspace=false")
                    && line.note
                        != runner_core::protocol::runtime::RuntimeCommandNote::TuiWorkspaceOff
                    && line.option
                        != Some(runner_core::protocol::runtime::RuntimeLaunchOption::TuiWorkspace)),
                "turning TUI workspace on should omit the flag (mission={mission_flag}): {:?}",
                enabled_preview.lines
            );
        }
        let mission = core.sessions.command_preview(
            Runtime::Codex,
            "codex",
            true,
            &options,
            root.path(),
            BTreeMap::new(),
        );
        assert!(mission
            .lines
            .iter()
            .all(|line| !line.command.contains("--add-dir")));
        let defaults = core.sessions.command_preview(
            Runtime::Codex,
            "codex",
            true,
            &RuntimeLaunchOptions {
                remote_plugin_catalog: false,
                ..Default::default()
            },
            root.path(),
            BTreeMap::new(),
        );
        assert_eq!(
            serde_json::to_value(mission).unwrap(),
            serde_json::to_value(defaults).unwrap()
        );
        let preview = core.sessions.command_preview(
            Runtime::Trae,
            "traecli",
            false,
            &RuntimeLaunchOptions::default(),
            root.path(),
            BTreeMap::new(),
        );
        let env = BTreeMap::new();
        let ctx = crate::runtimes::LaunchContext {
            default_model: None,
            env: &env,
            cwd: None,
            role_args: &[],
            app_data_dir: root.path(),
            session_id: "<session id>",
            resuming: false,
            mission: false,
            model: Some("<model>"),
            effort: Some("<effort>"),
            codex_speed: None,
            codex_tui_workspace: false,
            system_prompt: None,
            system_prompt_body: None,
            first_turn: Some("<first message>"),
            windows_batch_shim: false,
            target: None,
        };
        let adapter = crate::runtimes::adapter(Runtime::Trae);
        let (args, _, _) = compose_args(adapter, &[], &[], &adapter.resume_plan(None), None, &ctx);
        assert_eq!(
            preview.lines[1..]
                .iter()
                .map(|line| line.command.trim())
                .collect::<Vec<_>>()
                .join(" "),
            args.join(" ")
        );
        for mission_flag in [false, true] {
            let trae_preview = core.sessions.command_preview(
                Runtime::Trae,
                "traecli",
                mission_flag,
                &RuntimeLaunchOptions {
                    bypass: true,
                    remote_plugin_catalog: false,
                    tui_workspace: false,
                    status_hooks: false,
                    custom_flags: String::new(),
                },
                root.path(),
                BTreeMap::new(),
            );
            let trae_text = trae_preview
                .lines
                .iter()
                .map(|line| line.command.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                trae_text.contains("-c check_for_update_on_startup=false"),
                "{trae_text}"
            );
            assert!(
                trae_text.contains(crate::runtimes::trae::TRAE_TERMINAL_TITLE),
                "{trae_text}"
            );
            assert!(!trae_text.contains("hooks."), "{trae_text}");
            assert!(!trae_text.contains("features.remote_plugin"), "{trae_text}");
            assert!(!trae_text.contains("features.tui_workspace"), "{trae_text}");
            let title_line = trae_preview
                .lines
                .iter()
                .find(|line| line.command.contains("tui.terminal_title"))
                .unwrap();
            assert_eq!(
                title_line.note,
                runner_core::protocol::runtime::RuntimeCommandNote::NamesChat
            );
            assert_eq!(
                trae_text.contains("--add-dir <mission folder>"),
                mission_flag,
                "{trae_text}"
            );
            assert_eq!(
                trae_text.contains("--permission-mode bypass_permissions"),
                mission_flag,
                "{trae_text}"
            );
        }

        for mission in [false, true] {
            let agy_preview = core.sessions.command_preview(
                Runtime::Antigravity,
                "agy",
                mission,
                &RuntimeLaunchOptions::default(),
                root.path(),
                BTreeMap::new(),
            );
            let agy_text = agy_preview
                .lines
                .iter()
                .map(|line| line.command.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let normalized_agy = agy_text.replace('\\', "/");
            assert!(
                normalized_agy
                    .contains("--log-file <Runner data>/antigravity/logs/<session id>.log"),
                "{agy_text}"
            );
            assert!(
                !agy_text.contains("antigravity-hooks"),
                "legacy hooks workspace must not appear in preview: {agy_text}"
            );
            assert!(agy_preview.lines.iter().all(|line| {
                line.option
                    != Some(runner_core::protocol::runtime::RuntimeLaunchOption::StatusHooks)
                    && line.note != runner_core::protocol::runtime::RuntimeCommandNote::StatusHooks
            }));
            assert!(!agy_text.contains("--add-dir"), "{agy_text}");
            if mission {
                assert!(agy_text.contains("--dangerously-skip-permissions"));
            } else {
                assert!(!agy_text.contains("--dangerously-skip-permissions"));
            }
        }

        for mission in [false, true] {
            let agy_bypass = core.sessions.command_preview(
                Runtime::Antigravity,
                "agy",
                mission,
                &options,
                root.path(),
                BTreeMap::new(),
            );
            let bypass_line = agy_bypass
                .lines
                .iter()
                .find(|line| line.command.trim() == "--dangerously-skip-permissions")
                .expect("Antigravity preview should show --dangerously-skip-permissions when bypass is on");
            if mission {
                assert_eq!(
                    bypass_line.note,
                    runner_core::protocol::runtime::RuntimeCommandNote::AlwaysInMissions
                );
                assert_eq!(bypass_line.option, None);
            } else {
                assert_eq!(
                    bypass_line.note,
                    runner_core::protocol::runtime::RuntimeCommandNote::AntigravityBypass
                );
                assert_eq!(
                    bypass_line.option,
                    Some(runner_core::protocol::runtime::RuntimeLaunchOption::Bypass)
                );
            }
        }
    }

    #[test]
    fn antigravity_preview_shows_title_hook_settings_without_disturbing_claude() {
        use runner_core::protocol::runtime::RuntimeCommandNote;

        let core = crate::test_support::test_core();
        let root = tempfile::tempdir().unwrap();
        let app_data = root.path().join("Jason's Runner Data");
        std::fs::create_dir_all(&app_data).unwrap();

        for mission in [false, true] {
            let preview = core.sessions.command_preview(
                Runtime::Antigravity,
                "agy",
                mission,
                &RuntimeLaunchOptions::default(),
                &app_data,
                BTreeMap::new(),
            );
            let settings_line = preview
                .lines
                .iter()
                .find(|line| line.command.trim_start().starts_with("--settings "))
                .expect("Antigravity preview should show --settings");
            assert_eq!(settings_line.note, RuntimeCommandNote::NamesChat);
            assert_eq!(settings_line.option, None);
            assert!(!settings_line.command.contains("fullscreen"));
            assert!(settings_line.command.contains("<Runner data>"));
            assert!(!settings_line
                .command
                .contains(app_data.to_string_lossy().as_ref()));
            let json_str = settings_line
                .command
                .trim_start()
                .strip_prefix("--settings ")
                .unwrap();
            let parsed: serde_json::Value = serde_json::from_str(json_str).unwrap();
            assert_eq!(parsed["title"]["type"], "command");
            assert_eq!(parsed["title"]["enabled"], true);
            assert!(parsed["title"]["command"]
                .as_str()
                .unwrap()
                .contains("hook title"));
        }

        let claude = core.sessions.command_preview(
            Runtime::ClaudeCode,
            "claude",
            false,
            &RuntimeLaunchOptions {
                bypass: false,
                remote_plugin_catalog: true,
                tui_workspace: false,
                status_hooks: true,
                custom_flags: String::new(),
            },
            &app_data,
            BTreeMap::new(),
        );
        let claude_settings = claude
            .lines
            .iter()
            .find(|line| line.command.trim_start().starts_with("--settings "))
            .expect("Claude Code preview should show --settings");
        assert!(claude_settings.command.contains("\"tui\":\"fullscreen\""));
        assert_eq!(claude_settings.note, RuntimeCommandNote::Identity);
        assert_eq!(claude_settings.option, None);
    }

    #[test]
    fn custom_flags_preview_matches_composed_argv_and_is_absent_when_empty() {
        use runner_core::protocol::runtime::RuntimeCommandNote;

        let core = crate::test_support::test_core();
        let root = tempfile::tempdir().unwrap();
        let raw = r#"--search -c model_verbosity=high --add-dir "/tmp/runner qa/extra dir""#;
        let options = RuntimeLaunchOptions {
            custom_flags: raw.into(),
            ..Default::default()
        };

        for mission in [false, true] {
            let preview = core.sessions.command_preview(
                Runtime::Codex,
                "codex",
                mission,
                &options,
                root.path(),
                BTreeMap::new(),
            );
            assert_eq!(preview.lines[0].command, "codex");
            assert_eq!(preview.lines[1].note, RuntimeCommandNote::CustomFlags);
            assert_eq!(preview.lines[1].option, None);
            let parsed =
                crate::runtimes::custom_flags::parse_custom_flags(preview.lines[1].command.trim())
                    .unwrap();
            assert_eq!(
                parsed,
                vec![
                    "--search",
                    "-c",
                    "model_verbosity=high",
                    "--add-dir",
                    "/tmp/runner qa/extra dir",
                ]
            );
            assert_eq!(
                preview
                    .lines
                    .iter()
                    .filter(|l| l.note == RuntimeCommandNote::CustomFlags)
                    .count(),
                1
            );

            let empty_preview = core.sessions.command_preview(
                Runtime::Codex,
                "codex",
                mission,
                &RuntimeLaunchOptions::default(),
                root.path(),
                BTreeMap::new(),
            );
            assert!(empty_preview
                .lines
                .iter()
                .all(|l| l.note != RuntimeCommandNote::CustomFlags));
        }
    }

    #[test]
    fn apply_runtime_args_places_custom_flags_between_prepend_and_role_args_for_all_runtimes() {
        use crate::router::runtime::ForkPlan;

        let core = crate::test_support::test_core();
        let root = tempfile::tempdir().unwrap();

        for runtime in Runtime::ALL {
            if runtime == Runtime::Shell {
                continue;
            }
            crate::db::set_runtime_custom_flags(
                &core.db,
                runtime,
                r#"--custom-flag "with spaces""#,
            )
            .unwrap();
            let adapter = crate::runtimes::adapter(runtime);
            let prior = crate::runtimes::custom_flags::sample_prior_key(runtime);

            for (mission, resuming, plan) in [
                (false, false, adapter.resume_plan(None)),
                (false, true, adapter.resume_plan(Some(prior))),
                (true, false, adapter.resume_plan(None)),
            ] {
                let role = Role {
                    id: "r1".into(),
                    handle: "coder".into(),
                    display_name: "Coder".into(),
                    runtime: runtime.key().into(),
                    command: crate::runtimes::custom_flags::command_name(runtime).into(),
                    args: vec!["--role-marker".into()],
                    working_dir: None,
                    system_prompt: None,
                    env: HashMap::new(),
                    model: Some("test-model".into()),
                    effort: None,
                    codex_speed: None,
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                };
                let mut spec = crate::session::runtime::SpawnSpec {
                    session_id: "00000000-0000-0000-0000-000000000099".into(),
                    mission,
                    command: role.command.clone(),
                    args: role.args.clone(),
                    agent_runtime: Some(runtime),
                    ..Default::default()
                };
                core.sessions.apply_runtime_args(
                    &mut spec,
                    &role,
                    &plan,
                    root.path(),
                    None,
                    Some("hello"),
                    mission.then_some(root.path()),
                    Some(&core.db),
                );
                let flag_pos = spec
                    .args
                    .iter()
                    .position(|a| a == "--custom-flag")
                    .unwrap_or_else(|| panic!("{runtime} missing --custom-flag (resuming={resuming}, mission={mission}): {:?}", spec.args));
                assert_eq!(spec.args[flag_pos + 1], "with spaces");
                let role_pos = spec.args.iter().position(|a| a == "--role-marker").unwrap();
                assert!(
                    flag_pos + 1 < role_pos,
                    "{runtime}: custom flags must precede role args: {:?}",
                    spec.args
                );
                if plan.prepend && !plan.args.is_empty() {
                    assert_eq!(&spec.args[..plan.args.len()], plan.args.as_slice());
                    assert_eq!(flag_pos, plan.args.len());
                } else {
                    assert_eq!(flag_pos, 0);
                }
            }

            if let Some(ForkPlan::Direct(fork_plan)) = adapter.fork_plan(prior, "fork") {
                let role = Role {
                    id: "r1".into(),
                    handle: "coder".into(),
                    display_name: "Coder".into(),
                    runtime: runtime.key().into(),
                    command: crate::runtimes::custom_flags::command_name(runtime).into(),
                    args: vec!["--role-marker".into()],
                    working_dir: None,
                    system_prompt: None,
                    env: HashMap::new(),
                    model: None,
                    effort: None,
                    codex_speed: None,
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                };
                let mut spec = crate::session::runtime::SpawnSpec {
                    session_id: "00000000-0000-0000-0000-000000000099".into(),
                    mission: false,
                    command: role.command.clone(),
                    args: role.args.clone(),
                    agent_runtime: Some(runtime),
                    ..Default::default()
                };
                core.sessions.apply_runtime_args(
                    &mut spec,
                    &role,
                    &fork_plan,
                    root.path(),
                    None,
                    None,
                    None,
                    Some(&core.db),
                );
                let flag_pos = spec.args.iter().position(|a| a == "--custom-flag").unwrap();
                let role_pos = spec.args.iter().position(|a| a == "--role-marker").unwrap();
                assert!(flag_pos + 1 < role_pos);
                if fork_plan.prepend && !fork_plan.args.is_empty() {
                    assert_eq!(flag_pos, fork_plan.args.len());
                }
            }
        }
    }

    #[test]
    fn codex_preview_shows_identity_hooks_without_status_hooks_option_and_ignores_legacy_flag() {
        use runner_core::protocol::runtime::{RuntimeCommandNote, RuntimeLaunchOption};

        let core = crate::test_support::test_core();
        let root = tempfile::tempdir().unwrap();
        // Legacy DB row with status_hooks=false must neither disable Codex's identity hooks
        // nor emit STATUS_HOOKS_ENV=false on spawn specs.
        crate::db::set_runtime_launch_option(
            &core.db,
            Runtime::Codex,
            RuntimeLaunchOption::StatusHooks,
            false,
        )
        .unwrap();

        for mission in [false, true] {
            let preview = core.sessions.command_preview(
                Runtime::Codex,
                "codex",
                mission,
                &RuntimeLaunchOptions {
                    bypass: false,
                    remote_plugin_catalog: true,
                    tui_workspace: false,
                    status_hooks: false,
                    custom_flags: String::new(),
                },
                root.path(),
                BTreeMap::new(),
            );
            assert!(
                preview
                    .lines
                    .iter()
                    .all(|line| line.option != Some(RuntimeLaunchOption::StatusHooks)
                        && line.note != RuntimeCommandNote::StatusHooks),
                "Codex preview must not expose a StatusHooks option or note: {:?}",
                preview.lines
            );
            let identity_hook_line = preview
                .lines
                .iter()
                .find(|line| line.command.contains("hooks.<event>=[…] × 2"))
                .expect("Codex preview should collapse its 2 identity hooks");
            assert_eq!(identity_hook_line.note, RuntimeCommandNote::Identity);
            assert_eq!(identity_hook_line.option, None);

            let role = Role {
                id: "codex-role".into(),
                handle: "coder".into(),
                display_name: "Coder".into(),
                runtime: Runtime::Codex.key().into(),
                command: "codex".into(),
                args: Vec::new(),
                working_dir: None,
                system_prompt: None,
                env: HashMap::new(),
                model: None,
                effort: None,
                codex_speed: None,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let mut spec = crate::session::runtime::SpawnSpec {
                session_id: "00000000-0000-0000-0000-000000000042".into(),
                mission,
                command: role.command.clone(),
                args: Vec::new(),
                agent_runtime: Some(Runtime::Codex),
                ..Default::default()
            };
            let adapter = crate::runtimes::adapter(Runtime::Codex);
            let plan = adapter.resume_plan(None);
            core.sessions.apply_runtime_args(
                &mut spec,
                &role,
                &plan,
                root.path(),
                None,
                None,
                None,
                Some(&core.db),
            );
            assert!(
                !spec
                    .env
                    .contains_key(crate::runtimes::STATUS_HOOKS_ENV),
                "legacy codex status_hooks=false DB setting must not suppress Codex identity/transcript watcher"
            );
            let hooks: Vec<&String> = spec
                .args
                .iter()
                .filter(|arg| arg.starts_with("hooks."))
                .collect();
            assert_eq!(hooks.len(), 2, "{hooks:?}");
            assert!(hooks[0].starts_with("hooks.SessionStart="));
            assert!(hooks[1].starts_with("hooks.UserPromptSubmit="));
        }

        // Claude Code and pi likewise drop the StatusHooks option, show identity hooks
        // only, and ignore legacy status_hooks=false rows.
        for (runtime, command) in [(Runtime::ClaudeCode, "claude"), (Runtime::Pi, "pi")] {
            crate::db::set_runtime_launch_option(
                &core.db,
                runtime,
                RuntimeLaunchOption::StatusHooks,
                false,
            )
            .unwrap();
            for mission in [false, true] {
                let preview = core.sessions.command_preview(
                    runtime,
                    command,
                    mission,
                    &RuntimeLaunchOptions {
                        bypass: false,
                        remote_plugin_catalog: true,
                        tui_workspace: false,
                        status_hooks: false,
                        custom_flags: String::new(),
                    },
                    root.path(),
                    BTreeMap::new(),
                );
                assert!(
                    preview.lines.iter().all(|line| {
                        line.option != Some(RuntimeLaunchOption::StatusHooks)
                            && line.note != RuntimeCommandNote::StatusHooks
                    }),
                    "{runtime} preview must not expose a StatusHooks option or note: {:?}",
                    preview.lines
                );
                let role = Role {
                    id: format!("{runtime}-role"),
                    handle: "coder".into(),
                    display_name: "Coder".into(),
                    runtime: runtime.key().into(),
                    command: command.into(),
                    args: Vec::new(),
                    working_dir: None,
                    system_prompt: None,
                    env: HashMap::new(),
                    model: None,
                    effort: None,
                    codex_speed: None,
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                };
                let mut spec = crate::session::runtime::SpawnSpec {
                    session_id: "00000000-0000-0000-0000-000000000043".into(),
                    mission,
                    command: role.command.clone(),
                    args: Vec::new(),
                    agent_runtime: Some(runtime),
                    ..Default::default()
                };
                let adapter = crate::runtimes::adapter(runtime);
                let plan = adapter.resume_plan(None);
                core.sessions.apply_runtime_args(
                    &mut spec,
                    &role,
                    &plan,
                    root.path(),
                    None,
                    None,
                    None,
                    Some(&core.db),
                );
                assert!(
                    !spec.env.contains_key(crate::runtimes::STATUS_HOOKS_ENV),
                    "legacy {runtime} status_hooks=false DB row must not emit STATUS_HOOKS_ENV"
                );
                if runtime == Runtime::ClaudeCode {
                    let pair = spec
                        .args
                        .windows(2)
                        .find(|w| w[0] == "--settings")
                        .expect("Claude Code spawn must pass --settings");
                    let settings: serde_json::Value = serde_json::from_str(&pair[1]).unwrap();
                    let mut keys: Vec<_> = settings["hooks"]
                        .as_object()
                        .unwrap()
                        .keys()
                        .map(String::as_str)
                        .collect();
                    keys.sort_unstable();
                    assert_eq!(keys, ["SessionStart", "UserPromptSubmit"]);
                }
            }
        }
    }

    #[test]
    fn declarative_spec_command_lines_annotate_flags_for_chat_and_mission() {
        use runner_core::protocol::runtime::{RuntimeCommandNote as Note, RuntimeLaunchOptions};
        use runner_core::protocol::runtime_declarative::{
            DeclarativeRuntimeSpec, FirstTurnDelivery, Osc7501Policy, ResumeStrategy,
            SystemPromptDelivery,
        };
        use runner_core::protocol::runtime_metadata::Permissions;

        static PERMS: Permissions = Permissions::baseline(
            &[("--permission-mode", true)],
            Some(&["--permission-mode", "auto"]),
        );
        static SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
            runtime: Runtime::Cursor,
            display_name: "Demo CLI",
            command: "demo-cli",
            description: "Demo declarative CLI",
            install_url: "https://example.com/demo",
            default_enabled: false,
            default_args: &["--process-model", "in-process"],
            default_env: &[],
            strip_role_value_flags: &["--process-model"],
            first_turn: FirstTurnDelivery::Flag("-i"),
            system_prompt: SystemPromptDelivery::FileFlag("--append-system-prompt"),
            permissions: &PERMS,
            mission_dir_flag: Some("--add-dir"),
            model_flag: Some("--model"),
            effort_flag: Some("-e"),
            effort_lowercase: true,
            effort_needs_launch_model: false,
            static_models: &[],
            static_efforts: &[],
            resume: ResumeStrategy::SessionFile {
                flag: "--session",
                extension: "jsonl",
                prepend: false,
                reuse_missing_key: false,
            },
            skills_dirs: &[".agents/skills"],
            managed_skill_root: None,
            osc_7501: Osc7501Policy {
                root_app: None,
                idle_completes: false,
                cancel_interrupt: false,
                suppress_child_tasks: false,
            },
            title_decorations: &[],
            custom_flags_placeholder: "--verbose",
            icon: "terminal.svg",
            min_version: None,
            update_args: &[],
            installer: None,
            npm_package: None,
        };

        let core = crate::test_support::test_core();
        let adapter = crate::runtimes::generic::GenericAdapter(&SPEC);
        let root = tempfile::tempdir().unwrap();
        let options = RuntimeLaunchOptions {
            custom_flags: "--verbose".into(),
            ..Default::default()
        };

        let chat = core.sessions.command_preview_with_spec(
            SPEC.runtime,
            &adapter,
            Some(&SPEC),
            SPEC.command,
            false,
            &options,
            root.path(),
            BTreeMap::new(),
        );
        assert!(
            chat.lines.iter().any(|l| {
                l.command.contains("--process-model in-process") && l.note == Note::Always
            }),
            "{:?}",
            chat.lines
        );
        assert!(
            chat.lines.iter().any(|l| {
                l.command.contains("--model <model>")
                    && l.command.contains("-e <effort>")
                    && l.note == Note::FromChat
            }),
            "declarative `-e` effort flag must not be misclassified as Pi hook: {:?}",
            chat.lines
        );
        assert!(
            chat.lines.iter().any(|l| {
                l.command
                    .contains("--append-system-prompt <role instruction file>")
                    && l.note == Note::FromRole
            }),
            "{:?}",
            chat.lines
        );
        assert!(
            chat.lines
                .iter()
                .any(|l| { l.command.contains("-i <first message>") && l.note == Note::FromChat }),
            "{:?}",
            chat.lines
        );
        assert!(
            chat.lines.iter().any(|l| {
                l.command.contains("--session <Runner data>")
                    && l.command.contains("<session id>")
                    && l.note == Note::Always
            }),
            "{:?}",
            chat.lines
        );
        assert!(
            chat.lines
                .iter()
                .any(|l| l.command.contains("--verbose") && l.note == Note::CustomFlags),
            "{:?}",
            chat.lines
        );

        let mission = core.sessions.command_preview_with_spec(
            SPEC.runtime,
            &adapter,
            Some(&SPEC),
            SPEC.command,
            true,
            &options,
            root.path(),
            BTreeMap::new(),
        );
        assert!(
            mission.lines.iter().any(|l| {
                l.command.contains("--permission-mode auto") && l.note == Note::AlwaysInMissions
            }),
            "{:?}",
            mission.lines
        );
        assert!(
            mission.lines.iter().any(|l| {
                l.command.contains("--add-dir <mission folder>") && l.note == Note::MissionFiles
            }),
            "{:?}",
            mission.lines
        );
        assert!(
            mission
                .lines
                .iter()
                .any(|l| { l.command.contains("--model <model>") && l.note == Note::FromRole }),
            "{:?}",
            mission.lines
        );
        assert!(
            mission.lines.iter().any(|l| {
                l.command
                    .contains("--append-system-prompt <role instruction file>")
                    && l.note == Note::FromRole
            }),
            "{:?}",
            mission.lines
        );
        assert!(
            mission.lines.iter().any(|l| {
                l.command.contains("-i <mission goal or kickoff>") && l.note == Note::FirstTurn
            }),
            "{:?}",
            mission.lines
        );
    }

    #[test]
    fn omp_command_preview_matches_chat_and_mission_expectations() {
        use runner_core::protocol::runtime::{
            RuntimeCommandNote as Note, RuntimeLaunchOption, RuntimeLaunchOptions,
        };

        let core = crate::test_support::test_core();
        let root = tempfile::tempdir().unwrap();
        let options = RuntimeLaunchOptions {
            bypass: true,
            custom_flags: "--no-lsp".into(),
            ..Default::default()
        };

        let chat = core.sessions.command_preview(
            Runtime::Omp,
            "omp",
            false,
            &options,
            root.path(),
            BTreeMap::new(),
        );
        assert_eq!(chat.lines[0].command, "omp");
        assert!(
            chat.lines
                .iter()
                .any(|l| l.command.trim() == "--no-lsp" && l.note == Note::CustomFlags),
            "{:?}",
            chat.lines
        );
        assert!(
            chat.lines
                .iter()
                .any(|l| l.command.trim() == "--session-id <session id>" && l.note == Note::Always),
            "{:?}",
            chat.lines
        );
        assert!(
            chat.lines.iter().any(|l| {
                l.command.trim() == "--model <model> --thinking <effort>"
                    && l.note == Note::FromChat
            }),
            "{:?}",
            chat.lines
        );
        assert!(
            chat.lines.iter().any(|l| {
                l.command.trim() == "--append-system-prompt <role instruction file>"
                    && l.note == Note::FromRole
            }),
            "{:?}",
            chat.lines
        );
        assert!(
            chat.lines
                .iter()
                .any(|l| l.command.trim() == "-- <first message>" && l.note == Note::FromChat),
            "{:?}",
            chat.lines
        );
        assert!(
            !chat.lines.iter().any(|l| {
                l.command.contains("--yolo")
                    || l.command.contains("--add-dir")
                    || l.option == Some(RuntimeLaunchOption::StatusHooks)
                    || l.option == Some(RuntimeLaunchOption::Bypass)
            }),
            "omp chat preview must omit mission bypass, --add-dir, and switches: {:?}",
            chat.lines
        );

        let mission = core.sessions.command_preview(
            Runtime::Omp,
            "omp",
            true,
            &options,
            root.path(),
            BTreeMap::new(),
        );
        assert_eq!(mission.lines[0].command, "omp");
        assert!(
            mission
                .lines
                .iter()
                .any(|l| l.command.trim() == "--no-lsp" && l.note == Note::CustomFlags),
            "{:?}",
            mission.lines
        );
        assert!(
            mission
                .lines
                .iter()
                .any(|l| l.command.trim() == "--yolo" && l.note == Note::AlwaysInMissions),
            "{:?}",
            mission.lines
        );
        assert!(
            mission
                .lines
                .iter()
                .any(|l| l.command.trim() == "--session-id <session id>" && l.note == Note::Always),
            "{:?}",
            mission.lines
        );
        assert!(
            mission.lines.iter().any(|l| {
                l.command.trim() == "--add-dir <mission folder>" && l.note == Note::MissionFiles
            }),
            "{:?}",
            mission.lines
        );
        assert!(
            mission.lines.iter().any(|l| {
                l.command.trim() == "--model <model> --thinking <effort>"
                    && l.note == Note::FromRole
            }),
            "{:?}",
            mission.lines
        );
        assert!(
            mission.lines.iter().any(|l| {
                l.command.trim() == "--append-system-prompt <role instruction file>"
                    && l.note == Note::FromRole
            }),
            "{:?}",
            mission.lines
        );
        assert!(
            mission.lines.iter().any(|l| {
                l.command.trim() == "-- <mission goal or kickoff>" && l.note == Note::FirstTurn
            }),
            "{:?}",
            mission.lines
        );
    }

    #[test]
    fn append_private_dev_data_dir_preserves_verbatim_value_only_on_windows_debug() {
        let verbatim = "c:/Temp/Verbatim-Host/";
        let mut values = BTreeMap::new();
        append_private_dev_data_dir(&mut values, Some(verbatim.to_owned()));
        #[cfg(all(windows, debug_assertions))]
        assert_eq!(
            values
                .get(runner_core::app_paths::DEV_DATA_DIR_ENV)
                .map(String::as_str),
            Some(verbatim)
        );
        #[cfg(not(all(windows, debug_assertions)))]
        assert!(!values.contains_key(runner_core::app_paths::DEV_DATA_DIR_ENV));

        let mut empty = BTreeMap::new();
        append_private_dev_data_dir(&mut empty, None);
        assert!(!empty.contains_key(runner_core::app_paths::DEV_DATA_DIR_ENV));
    }

    #[cfg(all(windows, debug_assertions))]
    #[test]
    fn wsl_spawn_forwarding_bakes_verbatim_env_value_into_runner_shim() {
        const CHILD: &str = "RUNNER_TEST_WSL_VERBATIM_DEV_DIR";
        let verbatim = "c:/Temp/Runner-Verbatim-Host/";
        if std::env::var_os(CHILD).is_some() {
            let mut forwarded = BTreeMap::new();
            let raw = runner_core::app_paths::dev_data_dir_env_value().unwrap();
            append_private_dev_data_dir(&mut forwarded, raw);
            assert_eq!(
                forwarded
                    .get(runner_core::app_paths::DEV_DATA_DIR_ENV)
                    .map(String::as_str),
                Some(verbatim)
            );
            let shim = crate::wsl::render_runner_shim(
                "/mnt/c/Temp/Runner-Verbatim-Host/bin/runner.exe",
                "Ubuntu",
                "/mnt",
                "/home/alice",
                "/home/alice/.cache/runner-dev/sessions/s1/g1",
                runner_core::wsl_paths::wsl_forwarded_env_keys(),
                &forwarded,
            );
            assert!(
                shim.contains("export RUNNER_DEV_DATA_DIR='c:/Temp/Runner-Verbatim-Host/'"),
                "{shim}"
            );
            assert!(!shim.contains("RUNNER_DEV_DATA_DIR/p"));
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "session::manager::spawn_spec::launch_preview_tests::wsl_spawn_forwarding_bakes_verbatim_env_value_into_runner_shim",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env(runner_core::app_paths::DEV_DATA_DIR_ENV, verbatim)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "stdout={}\nstderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
