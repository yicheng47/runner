use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use crate::error::{Error, Result};
use crate::model::{PromptDeliverySnapshot, PromptLayout, Runtime};
use crate::router::prompt::{
    compose_direct_fallback_first_turn, compose_direct_first_turn, compose_member_first_turn,
    compose_member_native_first_turn, compose_member_native_instructions, nonblank_instruction,
};
use crate::runtimes::codex::config_read::{
    self, CodexConfigReadCache, CodexConfigReadRequest, CODEX_CONFIG_READ_TIMEOUT,
};
use crate::runtimes::custom_flags::{
    find_prompt_flag_conflict, PromptConflict, PromptConflictKind, PromptConflictSource,
};
use crate::runtimes::{RuntimeAdapter, SystemPromptTransport};

#[cfg(test)]
pub(crate) type CodexConfigReadHook = std::sync::Arc<
    dyn Fn(&CodexConfigReadRequest<'_>) -> std::result::Result<String, String> + Send + Sync,
>;

pub(crate) fn ensure_direct_first_turn_fits(handle: Option<&str>, body: &str) -> Result<()> {
    let max = crate::router::runtime::FIRST_TURN_ARGV_MAX_BYTES;
    if body.len() > max {
        let who = match handle.map(str::trim).filter(|h| !h.is_empty()) {
            Some(handle) => format!(" for role `{handle}`"),
            None => String::new(),
        };
        return Err(Error::msg(format!(
            "composed first-turn prompt{who} is {} bytes; exceeds the {} KB runtime argv ceiling. Trim the role system prompt or initial message.",
            body.len(),
            max / 1024,
        )));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) enum PromptDeliveryRequest<'a> {
    DirectFresh {
        handle: Option<&'a str>,
        role_instructions: Option<&'a str>,
        initial_prompt: Option<&'a str>,
    },
    MemberFresh {
        handle: &'a str,
        role_instructions: Option<&'a str>,
        crew_addendum: Option<&'a str>,
        mission_goal: Option<&'a str>,
    },
    DirectResume {
        handle: Option<&'a str>,
        previous_snapshot: &'a PromptDeliverySnapshot,
        role_instructions: Option<&'a str>,
        resuming: bool,
        explicit_fresh: bool,
    },
    MemberResume {
        handle: &'a str,
        previous_snapshot: &'a PromptDeliverySnapshot,
        role_instructions: Option<&'a str>,
        crew_addendum: Option<&'a str>,
        mission_goal: Option<&'a str>,
        resuming: bool,
    },
    DirectFork {
        source_snapshot: &'a PromptDeliverySnapshot,
        role_instructions: Option<&'a str>,
    },
}

impl PromptDeliveryRequest<'_> {
    pub(crate) fn may_probe_codex_config(&self) -> bool {
        match self {
            Self::DirectFresh {
                role_instructions, ..
            } => nonblank_instruction(*role_instructions).is_some(),
            Self::MemberFresh { .. } => true,
            Self::DirectResume {
                role_instructions,
                resuming,
                explicit_fresh,
                ..
            } => {
                (*explicit_fresh || !*resuming)
                    && nonblank_instruction(*role_instructions).is_some()
            }
            Self::MemberResume { resuming, .. } => !*resuming,
            Self::DirectFork { .. } => false,
        }
    }
}

pub(crate) struct PromptDeliveryContext<'a> {
    pub(crate) runtime_key: &'a str,
    pub(crate) command: &'a str,
    pub(crate) cwd: Option<&'a Path>,
    pub(crate) custom_flags: &'a [String],
    pub(crate) role_args: &'a [String],
    pub(crate) env: &'a BTreeMap<String, String>,
    pub(crate) path_env: &'a str,
    pub(crate) shim_dir: Option<&'a Path>,
    pub(crate) codex_cache: Option<&'a mut CodexConfigReadCache>,
    pub(crate) warned: Option<&'a mut HashSet<String>>,
    pub(crate) windows: bool,
    #[cfg(any(windows, test))]
    pub(crate) windows_shim: Option<&'a crate::session::launch::WindowsNodeShim>,
    #[cfg(test)]
    pub(crate) codex_config_reader: Option<&'a CodexConfigReadHook>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PromptDeliveryPlan {
    pub(crate) snapshot: PromptDeliverySnapshot,
    pub(crate) native_body: Option<String>,
    pub(crate) needs_prompt_file: bool,
    pub(crate) first_turn: Option<String>,
    pub(crate) warning: Option<String>,
}

impl PromptDeliveryPlan {
    #[cfg(any(windows, test))]
    pub(crate) fn is_fresh_native(&self, resuming: bool) -> bool {
        !resuming
            && self.snapshot.layout == Some(PromptLayout::Native)
            && self.native_body.is_some()
    }
}

pub(crate) fn preview_prompt_conflict(
    runtime: Runtime,
    custom_flags: &[String],
    env: &BTreeMap<String, String>,
    windows: bool,
) -> Option<PromptConflict> {
    if !crate::runtimes::adapter(runtime)
        .prompt_channels()
        .is_native()
    {
        return None;
    }
    if let Some(conflict) =
        find_prompt_flag_conflict(runtime, custom_flags, PromptConflictSource::CustomFlags)
    {
        return Some(conflict);
    }
    if runtime == Runtime::OpenCode {
        if let Err(detail) = crate::runtimes::opencode::config::validate_config_env(env, windows) {
            return Some(PromptConflict {
                runtime,
                source: PromptConflictSource::OpenCodeEnv,
                kind: PromptConflictKind::OpenCodeInvalidConfig,
                option: "OPENCODE_CONFIG_CONTENT".into(),
                detail: Some(detail),
            });
        }
    }
    None
}

pub(crate) fn preview_fallback_reason(
    runtime: Runtime,
    command: Option<&str>,
    custom_flags: &[String],
    env: &BTreeMap<String, String>,
    path_env: &str,
    windows: bool,
) -> Option<String> {
    if custom_flags.iter().any(|word| word == "--") {
        return Some(format!(
            "{} contains `--`, which would turn Runner's managed options into positional arguments and block launch.",
            PromptConflictSource::CustomFlags.label(),
        ));
    }
    let adapter = crate::runtimes::adapter(runtime);
    let channels = adapter.prompt_channels();
    if !channels.is_native() {
        return None;
    }
    if let Some(conflict) = preview_prompt_conflict(runtime, custom_flags, env, windows) {
        return Some(conflict.preview_warning());
    }
    if windows && channels.transport.is_inline() {
        #[cfg(any(windows, test))]
        if let Some(_cmd) = command.filter(|cmd| crate::session::launch::is_windows_batch(cmd)) {
            #[cfg(windows)]
            let resolved_shim =
                crate::session::launch::resolve_windows_node_shim(_cmd, None, path_env);
            #[cfg(not(windows))]
            let resolved_shim: Option<crate::session::launch::WindowsNodeShim> = None;
            let _ = path_env;
            if resolved_shim.is_none() {
                return Some(format!(
                    "{} is configured through a Windows batch wrapper (.cmd/.bat) that cannot safely carry inline native role instructions; Runner will deliver role instructions in the first message instead.",
                    runtime.display_name(),
                ));
            }
        }
        #[cfg(not(any(windows, test)))]
        let _ = (command, path_env);
    }
    None
}

pub(crate) fn plan_prompt_delivery(
    request: &PromptDeliveryRequest<'_>,
    ctx: &mut PromptDeliveryContext<'_>,
) -> Result<PromptDeliveryPlan> {
    let adapter = crate::runtimes::for_key(ctx.runtime_key);
    let runtime = Runtime::parse(ctx.runtime_key);
    match request {
        PromptDeliveryRequest::DirectFresh {
            handle,
            role_instructions,
            initial_prompt,
        } => plan_direct_fresh(
            adapter,
            runtime,
            *handle,
            *role_instructions,
            *initial_prompt,
            false,
            false,
            ctx,
        ),
        PromptDeliveryRequest::MemberFresh {
            handle,
            role_instructions,
            crew_addendum,
            mission_goal,
        } => plan_member_fresh(
            adapter,
            runtime,
            handle,
            *role_instructions,
            *crew_addendum,
            *mission_goal,
            ctx,
        ),
        PromptDeliveryRequest::DirectResume {
            handle,
            previous_snapshot,
            role_instructions,
            resuming,
            explicit_fresh,
        } => {
            if *explicit_fresh || !*resuming {
                let prior_was_native = previous_snapshot.layout == Some(PromptLayout::Native);
                plan_direct_fresh(
                    adapter,
                    runtime,
                    *handle,
                    *role_instructions,
                    None,
                    !*explicit_fresh,
                    prior_was_native,
                    ctx,
                )
            } else {
                plan_direct_pinned(adapter, runtime, previous_snapshot, *role_instructions, ctx)
            }
        }
        PromptDeliveryRequest::MemberResume {
            handle,
            previous_snapshot,
            role_instructions,
            crew_addendum,
            mission_goal,
            resuming,
        } => {
            if !*resuming {
                plan_member_fresh(
                    adapter,
                    runtime,
                    handle,
                    *role_instructions,
                    *crew_addendum,
                    *mission_goal,
                    ctx,
                )
            } else {
                plan_member_pinned(
                    adapter,
                    runtime,
                    previous_snapshot,
                    *role_instructions,
                    *crew_addendum,
                    *mission_goal,
                    ctx,
                )
            }
        }
        PromptDeliveryRequest::DirectFork {
            source_snapshot,
            role_instructions,
        } => plan_direct_pinned(adapter, runtime, source_snapshot, *role_instructions, ctx),
    }
}

/// Rebuild the full Turn-1 fallback body from Runner's own inputs (never including
/// Codex's native `developer_instructions` config text) and validate against
/// `FIRST_TURN_ARGV_MAX_BYTES`.
#[cfg(any(windows, test))]
pub(crate) fn rebuild_fallback_first_turn(
    request: &PromptDeliveryRequest<'_>,
    adapter: &dyn RuntimeAdapter,
) -> Result<Option<String>> {
    match request {
        PromptDeliveryRequest::DirectFresh {
            handle,
            role_instructions,
            initial_prompt,
        } => {
            let body = compose_direct_fallback_first_turn(*role_instructions, *initial_prompt);
            if let Some(text) = body.as_deref() {
                ensure_direct_first_turn_fits(*handle, text)?;
            }
            Ok(body)
        }
        PromptDeliveryRequest::DirectResume {
            handle,
            previous_snapshot,
            role_instructions,
            explicit_fresh,
            ..
        } => {
            let prior_was_native = previous_snapshot.layout == Some(PromptLayout::Native);
            let body = if *explicit_fresh
                || prior_was_native
                || adapter.prompt_channels().resend_persona_on_fresh
            {
                compose_direct_first_turn(*role_instructions)
            } else {
                None
            };
            if let Some(text) = body.as_deref() {
                ensure_direct_first_turn_fits(*handle, text)?;
            }
            Ok(body)
        }
        PromptDeliveryRequest::MemberFresh {
            handle,
            role_instructions,
            crew_addendum,
            mission_goal,
        }
        | PromptDeliveryRequest::MemberResume {
            handle,
            role_instructions,
            crew_addendum,
            mission_goal,
            ..
        } => {
            let body = compose_member_first_turn(*role_instructions, *crew_addendum, *mission_goal);
            crate::ops::mission::ensure_first_turn_fits(handle, &body)?;
            Ok(Some(body))
        }
        PromptDeliveryRequest::DirectFork { .. } => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_direct_fresh(
    adapter: &dyn RuntimeAdapter,
    runtime: Option<Runtime>,
    handle: Option<&str>,
    role_instructions: Option<&str>,
    initial_prompt: Option<&str>,
    missing_history_fallback: bool,
    prior_was_native: bool,
    ctx: &mut PromptDeliveryContext<'_>,
) -> Result<PromptDeliveryPlan> {
    let role_body = nonblank_instruction(role_instructions);
    let user_turn = nonblank_instruction(initial_prompt);

    // Plain direct chats with no role instructions keep their existing command.
    let Some(role_text) = role_body else {
        if let Some(text) = user_turn {
            ensure_direct_first_turn_fits(handle, text)?;
        }
        return Ok(PromptDeliveryPlan {
            snapshot: PromptDeliverySnapshot::default(),
            native_body: None,
            needs_prompt_file: false,
            first_turn: user_turn.map(str::to_owned),
            warning: None,
        });
    };

    let channels = adapter.prompt_channels();
    if !channels.is_native() {
        let first_turn =
            if missing_history_fallback && !prior_was_native && !channels.resend_persona_on_fresh {
                user_turn.map(str::to_owned)
            } else {
                compose_direct_fallback_first_turn(Some(role_text), user_turn)
            };
        if let Some(text) = first_turn.as_deref() {
            ensure_direct_first_turn_fits(handle, text)?;
        }
        return Ok(PromptDeliveryPlan {
            snapshot: PromptDeliverySnapshot {
                layout: Some(PromptLayout::FirstTurn),
                member_instructions: None,
                codex_developer_prefix: None,
            },
            native_body: None,
            needs_prompt_file: false,
            first_turn,
            warning: None,
        });
    }

    match evaluate_fresh_native(adapter, runtime, role_text, ctx) {
        FreshNativeOutcome::Native {
            native_body,
            codex_developer_prefix,
        } => {
            if let Some(text) = user_turn {
                ensure_direct_first_turn_fits(handle, text)?;
            }
            Ok(PromptDeliveryPlan {
                snapshot: PromptDeliverySnapshot {
                    layout: Some(PromptLayout::Native),
                    member_instructions: None,
                    codex_developer_prefix,
                },
                native_body: Some(native_body),
                needs_prompt_file: channels.transport.uses_prompt_file(),
                first_turn: user_turn.map(str::to_owned),
                warning: None,
            })
        }
        FreshNativeOutcome::Fallback { warning } => {
            let first_turn = if missing_history_fallback
                && !prior_was_native
                && !channels.resend_persona_on_fresh
            {
                user_turn.map(str::to_owned)
            } else {
                compose_direct_fallback_first_turn(Some(role_text), user_turn)
            };
            if let Some(text) = first_turn.as_deref() {
                ensure_direct_first_turn_fits(handle, text)?;
            }
            Ok(PromptDeliveryPlan {
                snapshot: PromptDeliverySnapshot {
                    layout: Some(PromptLayout::FirstTurn),
                    member_instructions: None,
                    codex_developer_prefix: None,
                },
                native_body: None,
                needs_prompt_file: false,
                first_turn,
                warning: record_warning(warning, ctx.warned.as_deref_mut()),
            })
        }
    }
}

fn plan_member_fresh(
    adapter: &dyn RuntimeAdapter,
    runtime: Option<Runtime>,
    handle: &str,
    role_instructions: Option<&str>,
    crew_addendum: Option<&str>,
    mission_goal: Option<&str>,
    ctx: &mut PromptDeliveryContext<'_>,
) -> Result<PromptDeliveryPlan> {
    let channels = adapter.prompt_channels();
    if !channels.is_native() {
        let first_turn = compose_member_first_turn(role_instructions, crew_addendum, mission_goal);
        crate::ops::mission::ensure_first_turn_fits(handle, &first_turn)?;
        return Ok(PromptDeliveryPlan {
            snapshot: PromptDeliverySnapshot {
                layout: Some(PromptLayout::FirstTurn),
                member_instructions: None,
                codex_developer_prefix: None,
            },
            native_body: None,
            needs_prompt_file: false,
            first_turn: Some(first_turn),
            warning: None,
        });
    }

    let static_instructions = compose_member_native_instructions(role_instructions, crew_addendum);
    match evaluate_fresh_native(adapter, runtime, &static_instructions, ctx) {
        FreshNativeOutcome::Native {
            native_body,
            codex_developer_prefix,
        } => {
            let first_turn = compose_member_native_first_turn(mission_goal);
            crate::ops::mission::ensure_first_turn_fits(handle, &first_turn)?;
            Ok(PromptDeliveryPlan {
                snapshot: PromptDeliverySnapshot {
                    layout: Some(PromptLayout::Native),
                    member_instructions: Some(static_instructions),
                    codex_developer_prefix,
                },
                native_body: Some(native_body),
                needs_prompt_file: channels.transport.uses_prompt_file(),
                first_turn: Some(first_turn),
                warning: None,
            })
        }
        FreshNativeOutcome::Fallback { warning } => {
            let first_turn =
                compose_member_first_turn(role_instructions, crew_addendum, mission_goal);
            crate::ops::mission::ensure_first_turn_fits(handle, &first_turn)?;
            Ok(PromptDeliveryPlan {
                snapshot: PromptDeliverySnapshot {
                    layout: Some(PromptLayout::FirstTurn),
                    member_instructions: None,
                    codex_developer_prefix: None,
                },
                native_body: None,
                needs_prompt_file: false,
                first_turn: Some(first_turn),
                warning: record_warning(warning, ctx.warned.as_deref_mut()),
            })
        }
    }
}

fn plan_direct_pinned(
    adapter: &dyn RuntimeAdapter,
    runtime: Option<Runtime>,
    previous_snapshot: &PromptDeliverySnapshot,
    role_instructions: Option<&str>,
    ctx: &PromptDeliveryContext<'_>,
) -> Result<PromptDeliveryPlan> {
    match previous_snapshot.layout {
        Some(PromptLayout::FirstTurn) => Ok(PromptDeliveryPlan {
            snapshot: previous_snapshot.clone(),
            native_body: None,
            needs_prompt_file: false,
            first_turn: None,
            warning: None,
        }),
        None => {
            // Pre-feature direct chat: preserve base-commit behavior (only pi
            // re-passes its role prompt file on genuine resume/fork).
            let native_body = (runtime == Some(Runtime::Pi))
                .then(|| compose_direct_first_turn(role_instructions))
                .flatten();
            let needs_prompt_file = native_body.is_some();
            Ok(PromptDeliveryPlan {
                snapshot: previous_snapshot.clone(),
                native_body,
                needs_prompt_file,
                first_turn: None,
                warning: None,
            })
        }
        Some(PromptLayout::Native) => {
            let Some(role_text) = nonblank_instruction(role_instructions) else {
                return Ok(PromptDeliveryPlan {
                    snapshot: previous_snapshot.clone(),
                    native_body: None,
                    needs_prompt_file: false,
                    first_turn: None,
                    warning: None,
                });
            };
            validate_pinned_native(adapter, runtime, ctx)?;
            let channels = adapter.prompt_channels();
            let native_body = match channels.transport {
                SystemPromptTransport::CodexDeveloperInstructions => {
                    config_read::combine_developer_instructions(
                        previous_snapshot.codex_developer_prefix.as_deref(),
                        role_text,
                    )
                }
                _ => role_text.to_owned(),
            };
            Ok(PromptDeliveryPlan {
                snapshot: previous_snapshot.clone(),
                native_body: Some(native_body),
                needs_prompt_file: channels.transport.uses_prompt_file(),
                first_turn: None,
                warning: None,
            })
        }
    }
}

fn plan_member_pinned(
    adapter: &dyn RuntimeAdapter,
    runtime: Option<Runtime>,
    previous_snapshot: &PromptDeliverySnapshot,
    role_instructions: Option<&str>,
    crew_addendum: Option<&str>,
    mission_goal: Option<&str>,
    ctx: &PromptDeliveryContext<'_>,
) -> Result<PromptDeliveryPlan> {
    match previous_snapshot.layout {
        Some(PromptLayout::FirstTurn) => Ok(PromptDeliveryPlan {
            snapshot: previous_snapshot.clone(),
            native_body: None,
            needs_prompt_file: false,
            first_turn: None,
            warning: None,
        }),
        None => {
            // Pre-feature mission member: preserve base-commit behavior (only pi
            // passes the legacy full member body in its file on genuine resume).
            let native_body = (runtime == Some(Runtime::Pi))
                .then(|| compose_member_first_turn(role_instructions, crew_addendum, mission_goal));
            let needs_prompt_file = native_body.is_some();
            Ok(PromptDeliveryPlan {
                snapshot: previous_snapshot.clone(),
                native_body,
                needs_prompt_file,
                first_turn: None,
                warning: None,
            })
        }
        Some(PromptLayout::Native) => {
            validate_pinned_native(adapter, runtime, ctx)?;
            let channels = adapter.prompt_channels();
            let static_instructions = previous_snapshot
                .member_instructions
                .clone()
                .unwrap_or_else(|| {
                    compose_member_native_instructions(role_instructions, crew_addendum)
                });
            let native_body = match channels.transport {
                SystemPromptTransport::CodexDeveloperInstructions => {
                    config_read::combine_developer_instructions(
                        previous_snapshot.codex_developer_prefix.as_deref(),
                        &static_instructions,
                    )
                }
                _ => static_instructions,
            };
            Ok(PromptDeliveryPlan {
                snapshot: previous_snapshot.clone(),
                native_body: Some(native_body),
                needs_prompt_file: channels.transport.uses_prompt_file(),
                first_turn: None,
                warning: None,
            })
        }
    }
}

enum FreshNativeOutcome {
    Native {
        native_body: String,
        codex_developer_prefix: Option<String>,
    },
    Fallback {
        warning: String,
    },
}

fn find_any_conflict(runtime: Runtime, ctx: &PromptDeliveryContext<'_>) -> Option<PromptConflict> {
    find_prompt_flag_conflict(runtime, ctx.custom_flags, PromptConflictSource::CustomFlags)
        .or_else(|| {
            find_prompt_flag_conflict(runtime, ctx.role_args, PromptConflictSource::RoleArgs)
        })
        .or_else(|| {
            (runtime == Runtime::OpenCode)
                .then(|| {
                    crate::runtimes::opencode::config::validate_config_env(ctx.env, ctx.windows)
                        .err()
                        .map(|detail| PromptConflict {
                            runtime,
                            source: PromptConflictSource::OpenCodeEnv,
                            kind: PromptConflictKind::OpenCodeInvalidConfig,
                            option: "OPENCODE_CONFIG_CONTENT".into(),
                            detail: Some(detail),
                        })
                })
                .flatten()
        })
}

fn is_opaque_windows_batch(ctx: &PromptDeliveryContext<'_>) -> bool {
    if !ctx.windows {
        return false;
    }
    #[cfg(any(windows, test))]
    {
        crate::session::launch::is_windows_batch(ctx.command) && ctx.windows_shim.is_none()
    }
    #[cfg(not(any(windows, test)))]
    {
        false
    }
}

fn evaluate_fresh_native(
    adapter: &dyn RuntimeAdapter,
    runtime: Option<Runtime>,
    runner_instructions: &str,
    ctx: &mut PromptDeliveryContext<'_>,
) -> FreshNativeOutcome {
    let channels = adapter.prompt_channels();
    if let Some(rt) = runtime {
        if let Some(conflict) = find_any_conflict(rt, ctx) {
            return FreshNativeOutcome::Fallback {
                warning: conflict.fallback_warning(),
            };
        }
    }

    if channels.transport.is_inline() && is_opaque_windows_batch(ctx) {
        let name = match runtime {
            Some(rt) => rt.display_name(),
            None => ctx.runtime_key,
        };
        return FreshNativeOutcome::Fallback {
            warning: format!(
                "{name} is configured through a Windows batch wrapper (.cmd/.bat) that cannot safely carry inline native role instructions; delivering Runner's brief in the first message instead."
            ),
        };
    }

    match channels.transport {
        SystemPromptTransport::CodexDeveloperInstructions => {
            let request = CodexConfigReadRequest {
                command: ctx.command,
                cwd: ctx.cwd,
                env: ctx.env,
                path_env: ctx.path_env,
                shim_dir: ctx.shim_dir,
                custom_flags: ctx.custom_flags,
                role_args: ctx.role_args,
                timeout: CODEX_CONFIG_READ_TIMEOUT,
            };
            let read_result = match request.resolve_effective_cwd() {
                Err(reason) => Err(reason),
                Ok(_) => {
                    #[cfg(test)]
                    let hook = ctx.codex_config_reader;
                    let reader = |req: &CodexConfigReadRequest<'_>| {
                        #[cfg(test)]
                        if let Some(hook) = hook {
                            return hook(req);
                        }
                        config_read::read_developer_instructions(req)
                    };
                    match ctx.codex_cache.as_deref_mut() {
                        Some(cache) => cache.read_developer_instructions(&request, reader),
                        None => reader(&request),
                    }
                }
            };
            match read_result {
                Ok(prefix) => {
                    let native_body = config_read::combine_developer_instructions(
                        Some(&prefix),
                        runner_instructions,
                    );
                    FreshNativeOutcome::Native {
                        native_body,
                        codex_developer_prefix: Some(prefix),
                    }
                }
                Err(reason) => {
                    log::warn!(
                        "codex config/read failed ({reason}); falling back to first-turn role instructions"
                    );
                    FreshNativeOutcome::Fallback {
                        warning: format!(
                            "Could not read existing Codex configuration ({reason}); delivering Runner's brief in the first message instead."
                        ),
                    }
                }
            }
        }
        _ => FreshNativeOutcome::Native {
            native_body: runner_instructions.to_owned(),
            codex_developer_prefix: None,
        },
    }
}

fn validate_pinned_native(
    adapter: &dyn RuntimeAdapter,
    runtime: Option<Runtime>,
    ctx: &PromptDeliveryContext<'_>,
) -> Result<()> {
    let channels = adapter.prompt_channels();
    if !channels.is_native() {
        let name = match runtime {
            Some(rt) => rt.display_name(),
            None => ctx.runtime_key,
        };
        return Err(Error::msg(format!(
            "Cannot resume this {name} conversation because {name} does not support its pinned native role instruction transport."
        )));
    }
    if let Some(rt) = runtime {
        if let Some(conflict) = find_any_conflict(rt, ctx) {
            return Err(Error::msg(conflict.pinned_resume_error()));
        }
    }
    if channels.transport.is_inline() && is_opaque_windows_batch(ctx) {
        let name = match runtime {
            Some(rt) => rt.display_name(),
            None => ctx.runtime_key,
        };
        return Err(Error::msg(format!(
            "Cannot resume this {name} conversation because its native inline instructions cannot be passed through an opaque Windows batch wrapper (.cmd/.bat)."
        )));
    }
    Ok(())
}

fn record_warning(warning: String, warned: Option<&mut HashSet<String>>) -> Option<String> {
    match warned {
        Some(seen) => {
            if seen.insert(warning.clone()) {
                log::warn!("{warning}");
                Some(warning)
            } else {
                None
            }
        }
        None => {
            log::warn!("{warning}");
            Some(warning)
        }
    }
}
