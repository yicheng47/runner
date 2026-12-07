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
pub(super) fn apply_launch_env_map(
    env: &mut BTreeMap<String, String>,
    entries: BTreeMap<String, String>,
    fold_case: bool,
) {
    for (name, value) in entries {
        if fold_case && name.eq_ignore_ascii_case("OPENCODE_CONFIG_CONTENT") {
            env.retain(|existing, _| !existing.eq_ignore_ascii_case("OPENCODE_CONFIG_CONTENT"));
            env.insert("OPENCODE_CONFIG_CONTENT".into(), value);
        } else if fold_case && name.eq_ignore_ascii_case("CODEX_HOME") {
            env.retain(|existing, _| !existing.eq_ignore_ascii_case("CODEX_HOME"));
            env.insert("CODEX_HOME".into(), value);
        } else {
            if fold_case {
                env.retain(|existing, _| !existing.eq_ignore_ascii_case(&name));
            }
            env.insert(name, value);
        }
    }
}

pub(crate) fn agent_env_with_fold(
    shell_vars: BTreeMap<String, String>,
    role_env: &HashMap<String, String>,
    extra_env: BTreeMap<String, String>,
    runtime_key: &str,
    fold_case: bool,
) -> BTreeMap<String, String> {
    let mut env = shell_vars;
    #[cfg(test)]
    {
        env.remove(crate::runtime_status::TEST_ISOLATE_PATH_ENV);
        env.remove(crate::runtime_status::TEST_FALLBACK_PATH_ENV);
    }
    if fold_case {
        crate::runtimes::opencode::config::normalize_opencode_config_env(&mut env, true);
        crate::runtimes::codex::normalize_codex_home_env(&mut env, true);
    }
    let mut role_entries: Vec<(&String, &String)> = role_env.iter().collect();
    role_entries.sort_by_key(|(a, _)| *a);
    for (k, v) in role_entries {
        if fold_case && k.eq_ignore_ascii_case("OPENCODE_CONFIG_CONTENT") {
            env.retain(|existing, _| !existing.eq_ignore_ascii_case("OPENCODE_CONFIG_CONTENT"));
            env.insert("OPENCODE_CONFIG_CONTENT".into(), v.clone());
        } else if fold_case && k.eq_ignore_ascii_case("CODEX_HOME") {
            env.retain(|existing, _| !existing.eq_ignore_ascii_case("CODEX_HOME"));
            env.insert("CODEX_HOME".into(), v.clone());
        } else {
            env.insert(k.clone(), v.clone());
        }
    }
    env.insert("TERM".into(), "xterm-256color".into());
    env.insert("COLORTERM".into(), "truecolor".into());
    if extra_env.contains_key("RUNNER_MISSION_ID") && !extra_env.contains_key("RUNNER_CREW_ID") {
        env.remove("RUNNER_CREW_ID");
    }
    for (k, v) in extra_env {
        if fold_case && k.eq_ignore_ascii_case("OPENCODE_CONFIG_CONTENT") {
            env.retain(|existing, _| !existing.eq_ignore_ascii_case("OPENCODE_CONFIG_CONTENT"));
            env.insert("OPENCODE_CONFIG_CONTENT".into(), v);
        } else if fold_case && k.eq_ignore_ascii_case("CODEX_HOME") {
            env.retain(|existing, _| !existing.eq_ignore_ascii_case("CODEX_HOME"));
            env.insert("CODEX_HOME".into(), v);
        } else {
            env.insert(k, v);
        }
    }
    apply_launch_env(
        &mut env,
        crate::runtimes::for_key(runtime_key).launch_env(),
        fold_case,
    );
    #[cfg(target_os = "macos")]
    {
        let process_has_locale = LOCALE_VARS
            .iter()
            .any(|var| std::env::var_os(var).is_some());
        ensure_utf8_locale(&mut env, process_has_locale);
    }
    env
}

pub(super) fn agent_env(
    shell_vars: BTreeMap<String, String>,
    role_env: &HashMap<String, String>,
    extra_env: BTreeMap<String, String>,
    runtime_key: &str,
) -> BTreeMap<String, String> {
    agent_env_with_fold(shell_vars, role_env, extra_env, runtime_key, cfg!(windows))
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
        let Some(definition) = crate::runtimes::for_key(&role.runtime).catalog() else {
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

    pub(super) fn enter_launch_gate(&self, session_id: &str, runtime_key: &str) {
        crate::runtimes::for_key(runtime_key).launch_gate(session_id, &self.launch_gate);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn seed_runtime_project_trust(
        &self,
        session_id: &str,
        runtime_key: &str,
        cwd: Option<&Path>,
        copilot_home: Option<&str>,
        claude_config_dir: Option<&str>,
        args: Option<&[String]>,
        env: &BTreeMap<String, String>,
    ) -> Result<bool> {
        let Some(cwd) = cwd else {
            return Ok(args.is_some_and(|args| {
                crate::runtimes::for_key(runtime_key).starts_trusted(None, args, env)
            }));
        };
        let (sid, rt, cwd_owned, ch, cc, args_owned, env_owned) = (
            session_id.to_owned(),
            runtime_key.to_owned(),
            cwd.to_path_buf(),
            copilot_home.map(str::to_owned),
            claude_config_dir.map(str::to_owned),
            args.map(<[String]>::to_vec),
            env.clone(),
        );
        match self.path_lookup().run(cwd, move |_| {
            let adapter = crate::runtimes::for_key(&rt);
            if let Err(e) = adapter.seed_trust(
                &sid,
                Some(&cwd_owned),
                ch.as_deref(),
                cc.as_deref(),
                &env_owned,
            ) {
                log::warn!(
                    "failed to seed {:?} project trust: session={sid} cwd={} error={e}",
                    Runtime::parse(&rt),
                    cwd_owned.display()
                );
            }
            Ok(args_owned
                .as_deref()
                .is_some_and(|args| adapter.starts_trusted(Some(&cwd_owned), args, &env_owned)))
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

    /// Build a `SpawnSpec` skeleton with the manager's stable inputs
    /// (shell PATH, role env after merging system vars). The
    /// runtime adapter argv (resume_plan + trailing_runtime_args)
    /// lives at the call site since it depends on a pre-resolved
    /// `agent_session_key`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn base_spawn_spec(
        &self,
        session_id: String,
        role: &Role,
        cwd: Option<String>,
        mission: bool,
        shim_dir: Option<PathBuf>,
        bundled_bin_dir: Option<PathBuf>,
        initial_size: Option<(u16, u16)>,
        extra_env: BTreeMap<String, String>,
    ) -> SpawnSpec {
        let shell_env = self
            .shell_env
            .read()
            .expect("runtime shell environment lock poisoned")
            .clone();
        let mut env = agent_env(shell_env.vars, &role.env, extra_env, &role.runtime);
        // Every agent session can address itself, so `runner mission start`
        // from a chat links the mission to it (#748). Terminals cannot be linked.
        if !Runtime::parse(&role.runtime).is_some_and(Runtime::is_shell) {
            env.insert(SESSION_ID_ENV.into(), session_id.clone());
        }
        // Login shells may put another build's `runner` ahead of these
        // directories; that `runner` hands the invocation back to this one (#1149).
        if let Some(cli) = shim_dir.as_ref().or(bundled_bin_dir.as_ref()) {
            env.insert(
                SESSION_CLI_ENV.into(),
                cli.join(runner_core::cli_install::AGENT_DEST_BIN_NAME)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        SpawnSpec {
            agent_runtime: Runtime::parse(&role.runtime),
            pending_turn: None,
            session_id,
            cwd: cwd.map(PathBuf::from),
            command: role.command.clone(),
            args: role.args.clone(),
            env,
            env_remove: Vec::new(),
            mission,
            shim_dir,
            bundled_bin_dir,
            shell_path: shell_env.path,
            initial_size,
            initial_cell_size: self.last_desktop_cell_size(),
        }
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
        }
    }
}

#[derive(Debug)]
pub(crate) struct PreparedPromptArgs {
    pub(super) snapshot: crate::model::PromptDeliverySnapshot,
    pub(super) prompt_artifact: Option<crate::session::system_prompt::PromptArtifact>,
    pub(super) first_turn: Option<String>,
    pub(super) capture_prompt_marker: Option<String>,
    pub(super) first_turn_delivered_via_argv: bool,
    pub(super) queue_first_turn_via_pty: bool,
}

impl SessionManager {
    /// Resolve prompt delivery, materialize any generation-scoped prompt file,
    /// compose runtime env and argv, and enforce Windows command-line and batch
    /// budgets before spawn.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_prompt_and_runtime_args(
        &self,
        spec: &mut SpawnSpec,
        role: &Role,
        plan: &router::runtime::ResumePlan,
        request: &prompt_delivery::PromptDeliveryRequest<'_>,
        app_data_dir: &Path,
        mission_bus_dir: Option<&Path>,
        marker_session_id: &str,
        pool: Option<&DbPool>,
        account_definition: Option<&crate::model::LaunchDefinition>,
        codex_cache: Option<&mut crate::runtimes::codex::config_read::CodexConfigReadCache>,
        warned: Option<&mut std::collections::HashSet<String>>,
    ) -> Result<PreparedPromptArgs> {
        let options = pool
            .and_then(|pool| crate::db::runtime_launch_options(pool).ok())
            .and_then(|options| options.get(&role.runtime).cloned())
            .unwrap_or_default();
        let effective_role = crate::runtimes::apply_launch_options(role, spec.mission, &options);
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
        let adapter = crate::runtimes::for_key(&role.runtime);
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

        let inherited_path = std::env::var("PATH").ok();
        let home = runner_core::app_paths::home_dir();
        let path_env = crate::session::launch::compose_path(
            spec.shim_dir.as_deref(),
            spec.bundled_bin_dir.as_deref(),
            spec.shell_path.as_deref(),
            home.as_deref(),
            inherited_path.as_deref(),
        );
        let custom_flags = crate::runtimes::custom_flags::parse_lossy(&options.custom_flags);
        if let Some(runtime) = Runtime::parse(&role.runtime) {
            crate::runtimes::custom_flags::reject_option_terminator(
                runtime,
                &custom_flags,
                &role.args,
            )?;
        }

        #[cfg(windows)]
        let windows_shim = crate::session::launch::is_windows_batch(&spec.command)
            .then(|| {
                crate::session::launch::resolve_windows_node_shim(
                    &spec.command,
                    spec.cwd.as_deref(),
                    &path_env,
                )
            })
            .flatten();
        #[cfg(all(not(windows), test))]
        let windows_shim: Option<crate::session::launch::WindowsNodeShim> = None;

        // Seed Codex project trust before running `codex app-server` `config/read`
        // so the prefix probe and the launched PTY observe the same project config layers.
        if Runtime::parse(&role.runtime) == Some(Runtime::Codex)
            && request.may_probe_codex_config()
            && spec.cwd.is_some()
            && !crate::runtimes::codex::overrides_trust_lookup(&custom_flags)
            && !crate::runtimes::codex::overrides_trust_lookup(&role.args)
        {
            self.seed_runtime_project_trust(
                &spec.session_id,
                &role.runtime,
                spec.cwd.as_deref(),
                None,
                None,
                None,
                &spec.env,
            )?;
        }

        #[cfg(test)]
        let codex_reader = self.codex_config_reader();

        let mut warned_ref = warned;
        let mut delivery_ctx = prompt_delivery::PromptDeliveryContext {
            runtime_key: &role.runtime,
            command: &spec.command,
            cwd: spec.cwd.as_deref(),
            custom_flags: &custom_flags,
            role_args: &role.args,
            env: &spec.env,
            path_env: &path_env,
            shim_dir: spec.shim_dir.as_deref(),
            codex_cache,
            warned: warned_ref.as_deref_mut(),
            windows: cfg!(windows),
            #[cfg(any(windows, test))]
            windows_shim: windows_shim.as_ref(),
            #[cfg(test)]
            codex_config_reader: codex_reader.as_ref(),
        };
        let delivery = prompt_delivery::plan_prompt_delivery(request, &mut delivery_ctx)?;

        adapter.prepare_capture(app_data_dir, &spec.session_id);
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

        let inherited_opencode_config =
            crate::runtimes::opencode::config::effective_config_raw(&spec.env, cfg!(windows));
        let inherited_node_path = {
            #[cfg(windows)]
            {
                std::env::var("NODE_PATH").ok()
            }
            #[cfg(not(windows))]
            {
                None::<String>
            }
        };

        let result = finalize_launch_args_for_platform(
            spec,
            role,
            adapter,
            &options,
            &custom_flags,
            plan,
            request,
            delivery,
            default_model.as_deref(),
            app_data_dir,
            mission_bus_dir,
            marker_session_id,
            pool.zip(account_definition),
            cfg!(windows),
            #[cfg(any(windows, test))]
            windows_shim.as_ref(),
            inherited_opencode_config.as_deref(),
            inherited_node_path.as_deref(),
            warned_ref,
        )?;

        if is_terminal_shell(role) && !spec.mission {
            crate::shell_integration::inject(spec, app_data_dir, |name| std::env::var(name).ok());
        }
        Ok(result)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_runtime_args(
        &self,
        spec: &mut SpawnSpec,
        role: &Role,
        plan: &router::runtime::ResumePlan,
        app_data_dir: &Path,
        system_prompt: Option<&str>,
        first_turn: Option<&str>,
        mission_bus_dir: Option<&Path>,
        pool: Option<&DbPool>,
    ) -> bool {
        let empty_snapshot = crate::model::PromptDeliverySnapshot::default();
        let request = if plan.resuming {
            prompt_delivery::PromptDeliveryRequest::DirectResume {
                handle: Some(&role.handle),
                previous_snapshot: &empty_snapshot,
                role_instructions: system_prompt,
                resuming: true,
                explicit_fresh: false,
            }
        } else {
            prompt_delivery::PromptDeliveryRequest::DirectFresh {
                handle: Some(&role.handle),
                role_instructions: system_prompt,
                initial_prompt: first_turn,
            }
        };
        let marker_id = spec.session_id.clone();
        self.prepare_prompt_and_runtime_args(
            spec,
            role,
            plan,
            &request,
            app_data_dir,
            mission_bus_dir,
            &marker_id,
            pool,
            None,
            None,
            None,
        )
        .expect("apply_runtime_args test helper")
        .first_turn_delivered_via_argv
    }

    /// Resolve the native system prompt body (without running `config/read`) for
    /// headless fork materialization (`codex exec fork`).
    pub(super) fn resolve_headless_fork_prompt(
        &self,
        spec: &SpawnSpec,
        role: &Role,
        source_snapshot: &crate::model::PromptDeliverySnapshot,
        pool: Option<&DbPool>,
    ) -> Result<Option<String>> {
        let options = pool
            .and_then(|pool| crate::db::runtime_launch_options(pool).ok())
            .and_then(|options| options.get(&role.runtime).cloned())
            .unwrap_or_default();
        let custom_flags = crate::runtimes::custom_flags::parse_lossy(&options.custom_flags);
        if let Some(runtime) = Runtime::parse(&role.runtime) {
            crate::runtimes::custom_flags::reject_option_terminator(
                runtime,
                &custom_flags,
                &role.args,
            )?;
        }
        let request = prompt_delivery::PromptDeliveryRequest::DirectFork {
            source_snapshot,
            role_instructions: role.system_prompt.as_deref(),
        };
        let inherited_path = std::env::var("PATH").ok();
        let home = runner_core::app_paths::home_dir();
        let path_env = crate::session::launch::compose_path(
            spec.shim_dir.as_deref(),
            spec.bundled_bin_dir.as_deref(),
            spec.shell_path.as_deref(),
            home.as_deref(),
            inherited_path.as_deref(),
        );
        #[cfg(windows)]
        let windows_shim = crate::session::launch::is_windows_batch(&spec.command)
            .then(|| {
                crate::session::launch::resolve_windows_node_shim(
                    &spec.command,
                    spec.cwd.as_deref(),
                    &path_env,
                )
            })
            .flatten();
        #[cfg(all(not(windows), test))]
        let windows_shim: Option<crate::session::launch::WindowsNodeShim> = None;

        let mut delivery_ctx = prompt_delivery::PromptDeliveryContext {
            runtime_key: &role.runtime,
            command: &spec.command,
            cwd: spec.cwd.as_deref(),
            custom_flags: &custom_flags,
            role_args: &role.args,
            env: &spec.env,
            path_env: &path_env,
            shim_dir: spec.shim_dir.as_deref(),
            codex_cache: None,
            warned: None,
            windows: cfg!(windows),
            #[cfg(any(windows, test))]
            windows_shim: windows_shim.as_ref(),
            #[cfg(test)]
            codex_config_reader: None,
        };
        let plan = prompt_delivery::plan_prompt_delivery(&request, &mut delivery_ctx)?;
        Ok(plan.native_body)
    }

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

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(any(windows, test)), allow(unused_mut, unused_variables))]
pub(crate) fn finalize_launch_args_for_platform(
    spec: &mut SpawnSpec,
    role: &Role,
    adapter: &dyn crate::runtimes::RuntimeAdapter,
    options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
    custom_flags: &[String],
    plan: &router::runtime::ResumePlan,
    request: &prompt_delivery::PromptDeliveryRequest<'_>,
    mut delivery: prompt_delivery::PromptDeliveryPlan,
    default_model: Option<&str>,
    app_data_dir: &Path,
    mission_bus_dir: Option<&Path>,
    marker_session_id: &str,
    account_apply: Option<(&DbPool, &crate::model::LaunchDefinition)>,
    windows: bool,
    #[cfg(any(windows, test))] windows_shim: Option<&crate::session::launch::WindowsNodeShim>,
    inherited_opencode_config: Option<&str>,
    inherited_node_path: Option<&str>,
    mut warned: Option<&mut std::collections::HashSet<String>>,
) -> Result<PreparedPromptArgs> {
    let mut prompt_artifact = if delivery.needs_prompt_file {
        delivery
            .native_body
            .as_deref()
            .map(|body| {
                crate::session::system_prompt::PromptArtifact::write(
                    app_data_dir,
                    &spec.session_id,
                    body,
                )
            })
            .transpose()?
    } else {
        None
    };

    let base_env = spec.env.clone();
    let role_args = spec.args.clone();

    let compose_attempt = |spec: &mut SpawnSpec,
                           native_body: Option<&str>,
                           prompt_path: Option<&str>,
                           first_turn: Option<&str>|
     -> Result<(Vec<String>, std::ops::Range<usize>, bool)> {
        spec.env = base_env.clone();
        let env_ctx = crate::runtimes::LaunchContext {
            default_model,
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
            system_prompt_body: native_body,
            system_prompt_path: prompt_path,
            first_turn,
        };
        let extra = adapter.launch_context_env(&env_ctx);
        apply_launch_env_map(&mut spec.env, extra, windows);

        let launch_ctx = crate::runtimes::LaunchContext {
            default_model,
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
            system_prompt_body: native_body,
            system_prompt_path: prompt_path,
            first_turn,
        };
        let (mut args, custom_range, delivered) = compose_args(
            adapter,
            custom_flags,
            &role_args,
            plan,
            mission_bus_dir,
            &launch_ctx,
        );
        if let (Some(accounts), Some((pool, definition))) = (adapter.accounts(), account_apply) {
            spec.args = args;
            accounts.apply_spawn_spec(pool, definition, role, spec)?;
            args = std::mem::take(&mut spec.args);
        }
        Ok((args, custom_range, delivered))
    };

    let (mut marked_first_turn, mut capture_prompt_marker) = SessionManager::capture_prompt_marker(
        &role.runtime,
        marker_session_id,
        delivery.first_turn.clone(),
    );

    let prompt_path_str = prompt_artifact
        .as_ref()
        .map(|artifact| artifact.path().to_string_lossy().into_owned());
    let (mut args, _, mut delivered_via_argv) = compose_attempt(
        spec,
        delivery.native_body.as_deref(),
        prompt_path_str.as_deref(),
        marked_first_turn.as_deref(),
    )?;
    let mut queue_first_turn_via_pty = false;

    #[cfg(not(any(windows, test)))]
    let _ = (
        windows,
        inherited_opencode_config,
        inherited_node_path,
        &mut warned,
    );

    #[cfg(any(windows, test))]
    if windows {
        use crate::session::launch;
        let is_batch = windows_shim.is_none() && launch::is_windows_batch(&spec.command);

        let check_budget =
            |candidate_args: &[String], command: &str| -> std::result::Result<(), String> {
                match windows_shim {
                    Some(shim) => {
                        let full = [shim.prefix_args.as_slice(), candidate_args].concat();
                        launch::windows_command_fits(&shim.node, &full, false)
                    }
                    None => launch::windows_command_fits(command, candidate_args, is_batch),
                }
            };

        // 1. Check OpenCode env limit on a surviving batch wrapper.
        if is_batch && Runtime::parse(&role.runtime) == Some(Runtime::OpenCode) {
            if let Err(reason) =
                launch::windows_batch_opencode_env_fits(&spec.env, inherited_opencode_config)
            {
                if delivery.is_fresh_native(plan.resuming) {
                    prompt_artifact = None;
                    let rebuilt = prompt_delivery::rebuild_fallback_first_turn(request, adapter)?;
                    let warning = if rebuilt.is_some() {
                        format!(
                            "OpenCode v2 environment cannot carry native role instructions through a Windows batch wrapper ({reason}); delivering Runner's brief in the first message instead."
                        )
                    } else {
                        format!(
                            "OpenCode v2 environment cannot carry native role instructions through a Windows batch wrapper ({reason}); falling back to non-native launch."
                        )
                    };
                    if warned
                        .as_deref_mut()
                        .is_none_or(|seen| seen.insert(warning.clone()))
                    {
                        log::warn!("{warning}");
                    }
                    delivery.snapshot = crate::model::PromptDeliverySnapshot {
                        layout: Some(crate::model::PromptLayout::FirstTurn),
                        member_instructions: None,
                        codex_developer_prefix: None,
                    };
                    delivery.native_body = None;
                    delivery.needs_prompt_file = false;
                    delivery.first_turn = rebuilt;
                    let (marked, marker) = SessionManager::capture_prompt_marker(
                        &role.runtime,
                        marker_session_id,
                        delivery.first_turn.clone(),
                    );
                    marked_first_turn = marked;
                    capture_prompt_marker = marker;
                    let (next_args, _, next_delivered) =
                        compose_attempt(spec, None, None, marked_first_turn.as_deref())?;
                    args = next_args;
                    delivered_via_argv = next_delivered;
                    if let Err(env_err) = launch::windows_batch_opencode_env_fits(
                        &spec.env,
                        inherited_opencode_config,
                    ) {
                        return Err(Error::msg(format!(
                            "Cannot launch OpenCode v2 through a Windows batch wrapper: {env_err}"
                        )));
                    }
                } else {
                    let action = if plan.resuming { "resume" } else { "launch" };
                    return Err(Error::msg(format!(
                        "Cannot {action} this OpenCode v2 conversation through a Windows batch wrapper: {reason}"
                    )));
                }
            }
        }

        // 2. Surviving batch wrappers always deliver first_turn via PTY after startup
        // readiness because cmd.exe cannot safely carry multiline argv prompts.
        if is_batch && delivered_via_argv {
            let prompt_path_str = prompt_artifact
                .as_ref()
                .map(|artifact| artifact.path().to_string_lossy().into_owned());
            let (base_args, _, _) = compose_attempt(
                spec,
                delivery.native_body.as_deref(),
                prompt_path_str.as_deref(),
                None,
            )?;
            check_budget(&base_args, &spec.command).map_err(|reason| {
                Error::msg(format!(
                    "Cannot launch {} through a Windows batch wrapper: {reason}",
                    role.command
                ))
            })?;
            args = base_args;
            delivered_via_argv = false;
            queue_first_turn_via_pty = marked_first_turn
                .as_deref()
                .is_some_and(|body| !body.trim().is_empty());
        } else if let Err(reason) = check_budget(&args, &spec.command) {
            if delivery.is_fresh_native(plan.resuming)
                && adapter.prompt_channels().transport.is_inline()
            {
                // Fresh inline native launch (Codex or Grok) exceeded Windows's
                // 30,000 UTF-16 budget: rebuild the full Turn-1 body from Runner's
                // inputs (excluding Codex's native developer prefix).
                let name = match Runtime::parse(&role.runtime) {
                    Some(rt) => rt.display_name(),
                    None => role.runtime.as_str(),
                };
                let rebuilt = prompt_delivery::rebuild_fallback_first_turn(request, adapter)?;
                let warning = if rebuilt.is_some() {
                    format!(
                        "{name} native role instructions exceed Windows's command-line limit ({reason}); delivering Runner's brief in the first message instead."
                    )
                } else {
                    format!(
                        "{name} native role instructions exceed Windows's command-line limit ({reason}); falling back to non-native launch."
                    )
                };
                if warned.is_none_or(|seen| seen.insert(warning.clone())) {
                    log::warn!("{warning}");
                }
                delivery.snapshot = crate::model::PromptDeliverySnapshot {
                    layout: Some(crate::model::PromptLayout::FirstTurn),
                    member_instructions: None,
                    codex_developer_prefix: None,
                };
                delivery.native_body = None;
                delivery.needs_prompt_file = false;
                delivery.first_turn = rebuilt;
                let (marked, marker) = SessionManager::capture_prompt_marker(
                    &role.runtime,
                    marker_session_id,
                    delivery.first_turn.clone(),
                );
                marked_first_turn = marked;
                capture_prompt_marker = marker;
                let (rebuilt_args, _, rebuilt_delivered) =
                    compose_attempt(spec, None, None, marked_first_turn.as_deref())?;
                if check_budget(&rebuilt_args, &spec.command).is_ok() {
                    args = rebuilt_args;
                    delivered_via_argv = rebuilt_delivered;
                } else if marked_first_turn
                    .as_deref()
                    .is_some_and(|body| !body.trim().is_empty())
                {
                    let (no_turn_args, _, _) = compose_attempt(spec, None, None, None)?;
                    check_budget(&no_turn_args, &spec.command).map_err(|base_reason| {
                        Error::msg(format!(
                            "Cannot launch {} because its command line exceeds Windows's limit even without the first message: {base_reason}",
                            role.command
                        ))
                    })?;
                    args = no_turn_args;
                    delivered_via_argv = false;
                    queue_first_turn_via_pty = true;
                } else {
                    return Err(Error::msg(format!(
                        "Cannot launch {} because its command line exceeds Windows's limit: {reason}",
                        role.command
                    )));
                }
            } else if plan.resuming
                && delivery.snapshot.layout == Some(crate::model::PromptLayout::Native)
            {
                let name = match Runtime::parse(&role.runtime) {
                    Some(rt) => rt.display_name(),
                    None => role.runtime.as_str(),
                };
                return Err(Error::msg(format!(
                    "Cannot resume this {name} conversation because its native command line exceeds Windows's command-line limit ({reason}). Shorten custom flags or paths and try again."
                )));
            } else if !plan.resuming
                && delivered_via_argv
                && marked_first_turn
                    .as_deref()
                    .is_some_and(|body| !body.trim().is_empty())
            {
                let prompt_path_str = prompt_artifact
                    .as_ref()
                    .map(|artifact| artifact.path().to_string_lossy().into_owned());
                let (no_turn_args, _, _) = compose_attempt(
                    spec,
                    delivery.native_body.as_deref(),
                    prompt_path_str.as_deref(),
                    None,
                )?;
                check_budget(&no_turn_args, &spec.command).map_err(|base_reason| {
                    Error::msg(format!(
                        "Cannot launch {} because its command line exceeds Windows's limit even without the first message: {base_reason}",
                        role.command
                    ))
                })?;
                args = no_turn_args;
                delivered_via_argv = false;
                queue_first_turn_via_pty = true;
            } else {
                let action = if plan.resuming { "resume" } else { "launch" };
                return Err(Error::msg(format!(
                    "Cannot {action} {} because its command line exceeds Windows's limit: {reason}",
                    role.command
                )));
            }
        }

        if let Some(shim) = windows_shim {
            spec.command = shim.node.clone();
            if let Some(prefix) = shim.node_path_prefix.as_deref() {
                launch::merge_windows_node_path(&mut spec.env, prefix, inherited_node_path);
            }
            args = [shim.prefix_args.clone(), args].concat();
        }
    }

    spec.pending_turn = adapter
        .status_hooks()
        .is_some_and(|hooks| hooks.tracks_pending_turn())
        .then_some(
            !plan.resuming
                && marked_first_turn
                    .as_deref()
                    .is_some_and(|body| !body.trim().is_empty()),
        );
    spec.args = args;

    Ok(PreparedPromptArgs {
        snapshot: delivery.snapshot,
        prompt_artifact,
        first_turn: marked_first_turn,
        capture_prompt_marker,
        first_turn_delivered_via_argv: delivered_via_argv,
        queue_first_turn_via_pty,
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
    args.extend(adapter.launch_role_args(role_args));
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
    pub(crate) command: Option<&'a str>,
    pub(crate) path_env: Option<&'a str>,
    pub(crate) windows: Option<bool>,
}

pub(crate) fn compose_preview_args(
    runtime: Runtime,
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
        command,
        path_env,
        windows,
    } = overrides;
    let adapter = crate::runtimes::adapter(runtime);
    let custom_flags = crate::runtimes::custom_flags::parse_lossy(&options.custom_flags);
    let effective_windows = windows.unwrap_or(cfg!(windows));
    let fallback_reason = prompt_delivery::preview_fallback_reason(
        runtime,
        command,
        &custom_flags,
        &env,
        path_env.unwrap_or(""),
        effective_windows,
    );
    let is_native_runtime = adapter.prompt_channels().is_native();
    let native_preview = is_native_runtime && fallback_reason.is_none();
    let preview_body = system_prompt.or_else(|| native_preview.then_some("<instructions>"));
    let preview_path =
        system_prompt.or_else(|| native_preview.then_some("<role instruction file>"));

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
        system_prompt: preview_body.map(str::to_owned),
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
    let mut plan = adapter.resume_plan(prior_key);
    if let Some(key) = &plan.assigned_key {
        for arg in &mut plan.args {
            if arg == key {
                *arg = "<session id>".into();
            }
        }
    }
    let first_turn = if mission {
        if native_preview {
            "<mission goal or kickoff>"
        } else {
            "<role prompt, crew notes and mission goal>"
        }
    } else if native_preview || runtime.is_shell() {
        "<first message>"
    } else {
        "<role prompt and first message>"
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
        system_prompt_body: preview_body,
        system_prompt_path: preview_path,
        first_turn: Some(first_turn),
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
    pub(crate) fn command_preview(
        &self,
        runtime: Runtime,
        command: &str,
        mission: bool,
        options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
        app_data_dir: &Path,
        env: BTreeMap<String, String>,
    ) -> runner_core::protocol::runtime::RuntimeCommandPreview {
        self.command_preview_for_platform(
            runtime,
            command,
            mission,
            options,
            app_data_dir,
            env,
            cfg!(windows),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn command_preview_for_platform(
        &self,
        runtime: Runtime,
        command: &str,
        mission: bool,
        options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
        app_data_dir: &Path,
        env: BTreeMap<String, String>,
        windows: bool,
    ) -> runner_core::protocol::runtime::RuntimeCommandPreview {
        let custom_flags = crate::runtimes::custom_flags::parse_lossy(&options.custom_flags);
        let shell_path = self
            .shell_env
            .read()
            .ok()
            .and_then(|shell| shell.path.clone());
        let inherited_path = std::env::var("PATH").ok();
        let home = runner_core::app_paths::home_dir();
        let path_env = crate::session::launch::compose_path(
            None,
            Some(&app_data_dir.join("bin")),
            shell_path.as_deref(),
            home.as_deref(),
            inherited_path.as_deref(),
        );
        let fallback_warning = prompt_delivery::preview_fallback_reason(
            runtime,
            Some(command),
            &custom_flags,
            &env,
            &path_env,
            windows,
        );
        let native_preview = crate::runtimes::adapter(runtime)
            .prompt_channels()
            .is_native()
            && fallback_warning.is_none();
        let (args, custom_range) = compose_preview_args(
            runtime,
            mission,
            options,
            app_data_dir,
            env,
            PreviewArgsOverrides {
                command: Some(command),
                path_env: Some(&path_env),
                windows: Some(windows),
                ..PreviewArgsOverrides::default()
            },
        );
        command_lines(
            runtime,
            command,
            &args,
            custom_range,
            mission,
            options,
            app_data_dir,
            native_preview,
            fallback_warning,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn command_lines(
    runtime: Runtime,
    command: &str,
    args: &[String],
    custom_range: std::ops::Range<usize>,
    mission: bool,
    options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
    app_data_dir: &Path,
    native_preview: bool,
    fallback_warning: Option<String>,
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
            let formatted = crate::runtimes::custom_flags::format_redacted_preview_args(
                runtime,
                &args[custom_range.clone()],
            );
            lines.push(RuntimeCommandLine {
                command: format!("  {formatted}"),
                note: Note::CustomFlags,
                option: None,
            });
            i = custom_range.end;
            continue;
        }
        let arg = &args[i];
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
            "--prompt",
            "--append-system-prompt-file",
            "--append-system-prompt",
            "--rules",
            "--",
        ]
        .contains(&arg.as_str());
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
        if code.contains("<mission folder>") {
            note = Note::MissionFiles;
        }
        if code.contains("<first message>")
            || code.contains("<role prompt and first message>")
            || code.contains("<role prompt,")
            || code.contains("<mission goal or kickoff>")
        {
            note = if mission {
                Note::FirstTurn
            } else {
                Note::FromChat
            };
        }
        if matches!(
            arg.as_str(),
            "--append-system-prompt-file" | "--append-system-prompt" | "--rules"
        ) {
            note = if mission {
                Note::AlwaysInMissions
            } else {
                Note::FromRole
            };
        }
        if arg == "-c"
            && tokens
                .get(1)
                .is_some_and(|val| val.starts_with("developer_instructions="))
        {
            code = "-c developer_instructions=<instructions>".into();
            note = if mission {
                Note::AlwaysInMissions
            } else {
                Note::FromRole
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
        if [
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
        if arg == "--settings" && runtime == Runtime::Antigravity {
            if let [_, settings] = crate::runtimes::antigravity::antigravity_settings_args(
                &[],
                Path::new("<Runner data>"),
            )
            .as_slice()
            {
                code = format!("--settings {settings}");
            }
            note = Note::NamesChat;
        } else if arg == "--settings" {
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
        if code.contains("hooks.")
            || code.contains("mcp_servers.runner_hooks")
            || code == "--enable hooks"
            || code == "--dangerously-bypass-hook-trust"
        {
            hooks.push(code);
            i += count;
            continue;
        }
        if arg == "-e" {
            note = if mission {
                Note::AlwaysInMissions
            } else {
                Note::Identity
            };
            option = None;
        } else if arg == "--plugin-dir" {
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
                line.command.contains("developer_instructions=")
                    || line.command.contains("<first message>")
                    || line.command.contains("<role prompt and first message>")
                    || line.command.contains("<role prompt,")
                    || line.command.contains("<mission goal or kickoff>")
            })
            .unwrap_or(lines.len());
        lines.splice(index..index, hook_lines);
    }
    if runtime == Runtime::OpenCode && native_preview {
        lines.insert(
            0,
            RuntimeCommandLine {
                command:
                    r#"OPENCODE_CONFIG_CONTENT={"instructions":["<role instruction file>"],…}"#
                        .into(),
                note: if mission {
                    Note::AlwaysInMissions
                } else {
                    Note::FromRole
                },
                option: None,
            },
        );
    }
    RuntimeCommandPreview {
        lines,
        custom_flags_warning: fallback_warning,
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
            system_prompt_body: None,
            system_prompt_path: None,
            first_turn: Some("<role prompt and first message>"),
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
                trae_text.contains(crate::runtimes::codex::CODEX_TERMINAL_TITLE),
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
                let legacy_snapshot = crate::model::PromptDeliverySnapshot::default();
                let request = if mission {
                    prompt_delivery::PromptDeliveryRequest::MemberFresh {
                        handle: &role.handle,
                        role_instructions: role.system_prompt.as_deref(),
                        crew_addendum: None,
                        mission_goal: Some("hello"),
                    }
                } else if resuming {
                    prompt_delivery::PromptDeliveryRequest::DirectResume {
                        handle: Some(&role.handle),
                        previous_snapshot: &legacy_snapshot,
                        role_instructions: role.system_prompt.as_deref(),
                        resuming: true,
                        explicit_fresh: false,
                    }
                } else {
                    prompt_delivery::PromptDeliveryRequest::DirectFresh {
                        handle: Some(&role.handle),
                        role_instructions: role.system_prompt.as_deref(),
                        initial_prompt: Some("hello"),
                    }
                };
                let sid = spec.session_id.clone();
                core.sessions
                    .prepare_prompt_and_runtime_args(
                        &mut spec,
                        &role,
                        &plan,
                        &request,
                        root.path(),
                        mission.then_some(root.path()),
                        &sid,
                        Some(&core.db),
                        None,
                        None,
                        None,
                    )
                    .unwrap();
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
                let source_snapshot = crate::model::PromptDeliverySnapshot::default();
                let request = prompt_delivery::PromptDeliveryRequest::DirectFork {
                    source_snapshot: &source_snapshot,
                    role_instructions: role.system_prompt.as_deref(),
                };
                let sid = spec.session_id.clone();
                core.sessions
                    .prepare_prompt_and_runtime_args(
                        &mut spec,
                        &role,
                        &fork_plan,
                        &request,
                        root.path(),
                        None,
                        &sid,
                        Some(&core.db),
                        None,
                        None,
                        None,
                    )
                    .unwrap();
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
            let request = if mission {
                prompt_delivery::PromptDeliveryRequest::MemberFresh {
                    handle: &role.handle,
                    role_instructions: None,
                    crew_addendum: None,
                    mission_goal: None,
                }
            } else {
                prompt_delivery::PromptDeliveryRequest::DirectFresh {
                    handle: Some(&role.handle),
                    role_instructions: None,
                    initial_prompt: None,
                }
            };
            let sid = spec.session_id.clone();
            core.sessions
                .prepare_prompt_and_runtime_args(
                    &mut spec,
                    &role,
                    &plan,
                    &request,
                    root.path(),
                    None,
                    &sid,
                    Some(&core.db),
                    None,
                    None,
                    None,
                )
                .unwrap();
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
                let request = if mission {
                    prompt_delivery::PromptDeliveryRequest::MemberFresh {
                        handle: &role.handle,
                        role_instructions: None,
                        crew_addendum: None,
                        mission_goal: None,
                    }
                } else {
                    prompt_delivery::PromptDeliveryRequest::DirectFresh {
                        handle: Some(&role.handle),
                        role_instructions: None,
                        initial_prompt: None,
                    }
                };
                let sid = spec.session_id.clone();
                core.sessions
                    .prepare_prompt_and_runtime_args(
                        &mut spec,
                        &role,
                        &plan,
                        &request,
                        root.path(),
                        None,
                        &sid,
                        Some(&core.db),
                        None,
                        None,
                        None,
                    )
                    .unwrap();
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
}
