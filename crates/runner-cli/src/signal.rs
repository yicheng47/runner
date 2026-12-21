use runner_core::event_log::EventLog;
use runner_core::model::{is_reserved_signal_sender, EventDraft, SignalKind};

use crate::{env, roster};

pub fn append(env: &env::MissionEnv, payload: serde_json::Value) -> i32 {
    if is_reserved_signal_sender(&env.handle) {
        eprintln!("runner ask: reserved sender @{}", env.handle);
        return 1;
    }
    let Some(roster) = roster::load(&env.event_log) else {
        eprintln!("runner ask: roster sidecar missing or unreadable");
        return 1;
    };
    if !roster.iter().any(|member| member.handle == env.handle) {
        eprintln!("runner ask: sender is not on the mission roster");
        return 1;
    }
    let Some(mission_dir) = env.event_log.parent() else {
        eprintln!(
            "runner: RUNNER_EVENT_LOG has no parent directory: {}",
            env.event_log.display()
        );
        return 2;
    };
    let log = match EventLog::open(mission_dir) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("runner: failed to open event log: {e}");
            return 1;
        }
    };

    let draft = EventDraft::signal(
        env.crew_id.as_deref(),
        &env.mission_id,
        &env.handle,
        SignalKind::Ask,
        payload,
    );
    match log.append(draft) {
        Ok(_ev) => 0,
        Err(e) => {
            eprintln!("runner: append failed: {e}");
            1
        }
    }
}
