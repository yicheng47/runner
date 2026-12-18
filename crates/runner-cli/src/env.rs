// Resolve the `RUNNER_*` env vars that locate the caller in the
// coordination bus. Crew provenance is optional. Mission sessions set the other three (see
// `SessionManager::spawn`); agent direct chats set only RUNNER_HANDLE,
// while terminals and ordinary shells set none. Anything else is a bug.
//
// We don't read any other env. PATH manipulation, signal handling, etc.
// are out of scope — the parent process owns those.

use runner_core::wsl_paths::{CREW_ID_ENV, EVENT_LOG_ENV, HANDLE_ENV, MISSION_ID_ENV};
use std::path::PathBuf;

const VAR_CREW: &str = CREW_ID_ENV;
const VAR_MISSION: &str = MISSION_ID_ENV;
const VAR_HANDLE: &str = HANDLE_ENV;
const VAR_LOG: &str = EVENT_LOG_ENV;

/// Per-process env after presence resolution.
pub enum BusContext {
    /// Mission, handle and log present — proceed normally.
    Mission(MissionEnv),
    /// None set, or only a direct-chat handle set — off the mission bus.
    OffBus,
    /// Some-but-not-all set — the parent process is buggy. Bail with a
    /// pointer at the missing names.
    Partial { missing: Vec<&'static str> },
}

#[derive(Clone, Debug)]
pub struct MissionEnv {
    pub crew_id: Option<String>,
    pub mission_id: String,
    pub handle: String,
    pub event_log: PathBuf,
}

/// The calling agent session's ID (#748). Every agent session has one;
/// terminals and ordinary shells do not.
pub fn session_id() -> Option<String> {
    std::env::var(runner_core::protocol::SESSION_ID_ENV)
        .ok()
        .filter(|id| !id.is_empty())
}

pub fn resolve() -> BusContext {
    resolve_from(|name| std::env::var(name).ok())
}

/// Test-friendly variant. Production goes through `resolve()`; tests
/// inject their own lookup so they don't have to mutate the live env.
pub fn resolve_from<F: Fn(&str) -> Option<String>>(get: F) -> BusContext {
    let raw_crew = get(VAR_CREW);
    let raw_mission = get(VAR_MISSION);
    let raw_handle = get(VAR_HANDLE);
    let raw_log = get(VAR_LOG);
    let non_blank = |value: Option<String>| value.filter(|v| !v.trim().is_empty());

    if raw_crew.is_none() && raw_mission.is_none() && raw_log.is_none() {
        return BusContext::OffBus;
    }

    match (
        non_blank(raw_crew),
        non_blank(raw_mission),
        non_blank(raw_handle),
        non_blank(raw_log),
    ) {
        (crew_id, Some(mission_id), Some(handle), Some(event_log)) => {
            BusContext::Mission(MissionEnv {
                crew_id,
                mission_id,
                handle,
                event_log: PathBuf::from(event_log),
            })
        }
        (_, mission, handle, log) => {
            let missing = [
                (VAR_MISSION, mission.is_none()),
                (VAR_HANDLE, handle.is_none()),
                (VAR_LOG, log.is_none()),
            ]
            .into_iter()
            .filter_map(|(name, missing)| missing.then_some(name))
            .collect();
            BusContext::Partial { missing }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(map: HashMap<&'static str, &'static str>) -> impl Fn(&str) -> Option<String> {
        move |name| map.get(name).map(|s| s.to_string())
    }

    #[test]
    fn all_four_present_resolves_mission() {
        let map = HashMap::from([
            (VAR_CREW, "c"),
            (VAR_MISSION, "m"),
            (VAR_HANDLE, "impl"),
            (VAR_LOG, "/tmp/events.ndjson"),
        ]);
        let BusContext::Mission(env) = resolve_from(lookup(map)) else {
            panic!("expected Mission");
        };
        assert_eq!(env.crew_id.as_deref(), Some("c"));
        assert_eq!(env.mission_id, "m");
        assert_eq!(env.handle, "impl");
        assert_eq!(env.event_log, PathBuf::from("/tmp/events.ndjson"));
    }

    #[test]
    fn a_mission_without_a_crew_is_on_bus() {
        let map = HashMap::from([
            (VAR_MISSION, "m"),
            (VAR_HANDLE, "worker"),
            (VAR_LOG, "/tmp/events.ndjson"),
        ]);
        let BusContext::Mission(env) = resolve_from(lookup(map)) else {
            panic!("expected mission");
        };
        assert!(env.crew_id.is_none());
    }

    #[test]
    fn none_set_is_off_bus() {
        let map = HashMap::new();
        assert!(matches!(resolve_from(lookup(map)), BusContext::OffBus));
    }

    #[test]
    fn direct_chat_handle_only_is_off_bus() {
        let map = HashMap::from([(VAR_HANDLE, "coder")]);
        assert!(matches!(resolve_from(lookup(map)), BusContext::OffBus));
    }

    #[test]
    fn partial_set_lists_missing_vars() {
        let map = HashMap::from([(VAR_CREW, "c"), (VAR_MISSION, "m")]);
        let BusContext::Partial { missing } = resolve_from(lookup(map)) else {
            panic!("expected Partial");
        };
        assert!(missing.contains(&VAR_HANDLE));
        assert!(missing.contains(&VAR_LOG));
        assert_eq!(missing.len(), 2);
    }

    #[test]
    fn blank_mission_env_var_is_partial() {
        let map = HashMap::from([(VAR_MISSION, "  ")]);
        let BusContext::Partial { missing } = resolve_from(lookup(map)) else {
            panic!("expected Partial");
        };
        assert!(missing.contains(&VAR_MISSION));
    }

    #[test]
    fn wsl_forwarded_env_keys_cover_every_cli_and_hook_env_var() {
        let forwarded = runner_core::wsl_paths::wsl_forwarded_env_keys();
        for key in [
            VAR_CREW,
            VAR_MISSION,
            VAR_HANDLE,
            VAR_LOG,
            runner_core::wsl_paths::MISSION_CWD_ENV,
            runner_core::protocol::SESSION_ID_ENV,
            runner_core::protocol::hook::ENDPOINT_ENV,
            runner_core::protocol::hook::SESSION_ENV,
            runner_core::protocol::hook::GENERATION_ENV,
            runner_core::protocol::hook::EXECUTABLE_ENV,
            runner_core::wsl_paths::RUNNER_WSL_DISTRO_ENV,
            runner_core::wsl_paths::RUNNER_WSL_PWD_ENV,
        ] {
            assert!(
                forwarded.contains(&key),
                "WSLENV forwarded keys missing {key}"
            );
        }
        assert!(
            !forwarded.contains(&runner_core::protocol::SESSION_CLI_ENV),
            "RUNNER_SESSION_CLI must never be forwarded across WSL interop (#1149)"
        );
    }
}
