use crate::error::Result;
use crate::model::SessionStatus;
use crate::ops::{mission, session};
use runner_core::event_log::{self, LogEntry, SkipReport};
use runner_core::model::EventKind::Signal;
use runner_core::protocol::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
const DEFAULT_FEED_LIMIT: usize = 50;
const MAX_FEED_LIMIT: usize = 500;
const STATUS_WARNING_LIMIT: usize = 5;
#[derive(Clone, Default)]
struct EventProjection {
    latest_session_status_by_handle: BTreeMap<String, SessionStatusSnapshot>,
    pending_asks: BTreeMap<String, PendingAskSnapshot>,
    recent_warnings: Vec<MissionWarningSnapshot>,
    removed_handles: BTreeSet<String>,
}

impl EventProjection {
    fn from_entries(entries: &[LogEntry]) -> Self {
        let mut projection = Self::default();
        let mut ask_human_asker: HashMap<String, String> = HashMap::new();

        for entry in entries {
            let event = &entry.event;
            if !matches!(event.kind, Signal) {
                continue;
            }
            let Some(signal_type) = event.signal_type.as_ref() else {
                continue;
            };
            match signal_type.as_str() {
                "ask_human" => {
                    ask_human_asker.insert(event.id.clone(), event.from.clone());
                }
                "human_question" => {
                    let triggered_by = event.payload.get("triggered_by").and_then(|v| v.as_str());
                    let asker = triggered_by
                        .and_then(|ask_id| ask_human_asker.remove(ask_id))
                        .or_else(|| {
                            event
                                .payload
                                .get("on_behalf_of")
                                .and_then(|v| v.as_str())
                                .map(ToOwned::to_owned)
                        })
                        .unwrap_or_else(|| event.from.clone());
                    projection.pending_asks.insert(
                        event.id.clone(),
                        PendingAskSnapshot {
                            question_id: event.id.clone(),
                            asker,
                            prompt: event
                                .payload
                                .get("prompt")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            choices: event.payload.get("choices").cloned(),
                            on_behalf_of: event
                                .payload
                                .get("on_behalf_of")
                                .and_then(|v| v.as_str())
                                .map(ToOwned::to_owned),
                            event_id: event.id.clone(),
                            ts: event.ts,
                        },
                    );
                }
                "human_response" => {
                    if let Some(question_id) =
                        event.payload.get("question_id").and_then(|v| v.as_str())
                    {
                        projection.pending_asks.remove(question_id);
                    }
                }
                "session_status" | "runner_status" => {
                    if let Some(state) = event.payload.get("state").and_then(|v| v.as_str()) {
                        if matches!(state, "busy" | "idle") {
                            projection.latest_session_status_by_handle.insert(
                                event.from.clone(),
                                SessionStatusSnapshot {
                                    state: state.to_string(),
                                    event_id: event.id.clone(),
                                    ts: event.ts,
                                    source: event
                                        .payload
                                        .get("source")
                                        .and_then(|v| v.as_str())
                                        .map(ToOwned::to_owned),
                                },
                            );
                        }
                    }
                }
                "mission_warning" => {
                    projection.recent_warnings.push(MissionWarningSnapshot {
                        event_id: event.id.clone(),
                        ts: event.ts,
                        from: event.from.clone(),
                        message: event
                            .payload
                            .get("message")
                            .and_then(|v| v.as_str())
                            .map(ToOwned::to_owned),
                        payload: event.payload.clone(),
                    });
                    if projection.recent_warnings.len() > STATUS_WARNING_LIMIT {
                        projection.recent_warnings.remove(0);
                    }
                }
                "role_removed" if event.from == "human" => {
                    if let Some(handle) = event.payload.get("handle").and_then(|v| v.as_str()) {
                        projection.removed_handles.insert(handle.to_owned());
                    }
                }
                _ => {}
            }
        }

        projection
    }
}

fn mission_feed_from_entries(
    mission_id: String,
    entries: Vec<LogEntry>,
    skipped: Vec<SkipReport>,
    order: MissionFeedOrder,
    limit: usize,
) -> MissionFeed {
    let (page_entries, consumed_skips): (Vec<&LogEntry>, Vec<&SkipReport>) = match order {
        MissionFeedOrder::OldestFirst => {
            let page_entries: Vec<&LogEntry> = entries.iter().take(limit).collect();
            let next_unreturned_entry = entries.get(limit);
            let consumed_skips: Vec<&SkipReport> = match next_unreturned_entry {
                Some(next) => skipped
                    .iter()
                    .filter(|skip| skip.offset < next.next_offset)
                    .collect(),
                None => skipped.iter().collect(),
            };
            (page_entries, consumed_skips)
        }
        MissionFeedOrder::NewestFirst => (
            entries.iter().rev().take(limit).collect(),
            skipped.iter().collect(),
        ),
    };
    let max_skip_next = consumed_skips
        .iter()
        .map(|skip| skip.next_offset)
        .max()
        .unwrap_or(0);
    let max_entry_next = page_entries
        .iter()
        .map(|entry| entry.next_offset)
        .max()
        .unwrap_or(0);
    let max_next = max_skip_next.max(max_entry_next);
    let next_offset = (max_next > 0).then_some(max_next);
    let events: Vec<MissionFeedEntry> = page_entries
        .into_iter()
        .map(|entry| MissionFeedEntry {
            next_offset: entry.next_offset,
            event: entry.event.clone(),
        })
        .collect();
    let skipped: Vec<SkippedEventLine> = consumed_skips
        .into_iter()
        .map(|skip| SkippedEventLine {
            offset: skip.offset,
            next_offset: skip.next_offset,
            error: skip.error.clone(),
        })
        .collect();

    MissionFeed {
        mission_id,
        events,
        next_offset,
        skipped,
    }
}

#[cfg(test)]
fn read_log_entries(
    app_data_dir: &std::path::Path,
    conn: &rusqlite::Connection,
    mission_id: &str,
    offset: u64,
) -> Result<(Mission, Vec<LogEntry>, Vec<SkipReport>)> {
    let mission = mission::get(conn, mission_id)?;
    let mission_dir = event_log::mission_dir(app_data_dir, mission.crew_id.as_deref(), mission_id);
    #[cfg(test)]
    super::note_log_open_stage(&mission_dir);
    let log = event_log::EventLog::open(&mission_dir)?;
    let (entries, skipped) = log.read_from_lossy(offset)?;
    Ok((mission, entries, skipped))
}

pub fn mission_feed(state: &crate::AppCore, args: MissionFeedArgs) -> Result<MissionFeed> {
    let mission_dir = {
        let conn = state.db.get()?;
        let mission = mission::get(&conn, &args.mission_id)?;
        event_log::mission_dir(
            &state.app_data_dir,
            mission.crew_id.as_deref(),
            &args.mission_id,
        )
    };
    #[cfg(test)]
    super::note_log_open_stage(&mission_dir);
    let log = event_log::EventLog::open(&mission_dir)?;
    let (entries, skipped) = log.read_from_lossy(args.since_offset.unwrap_or(0))?;
    drop(log);
    Ok(mission_feed_from_entries(
        args.mission_id,
        entries,
        skipped,
        args.order,
        args.limit.unwrap_or(DEFAULT_FEED_LIMIT).min(MAX_FEED_LIMIT),
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LogStamp {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    mode: u32,
    #[cfg(unix)]
    mtime: i64,
    #[cfg(unix)]
    mtime_nsec: i64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
    #[cfg(windows)]
    creation_time: u64,
    #[cfg(windows)]
    last_write_time: u64,
    #[cfg(windows)]
    file_attributes: u32,
}

impl LogStamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_file() || meta.permissions().readonly() {
            return None;
        }
        let modified = meta.modified().ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(Self {
                len: meta.len(),
                modified,
                dev: meta.dev(),
                ino: meta.ino(),
                mode: meta.mode(),
                mtime: meta.mtime(),
                mtime_nsec: meta.mtime_nsec(),
                ctime: meta.ctime(),
                ctime_nsec: meta.ctime_nsec(),
            })
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            Some(Self {
                len: meta.len(),
                modified,
                creation_time: meta.creation_time(),
                last_write_time: meta.last_write_time(),
                file_attributes: meta.file_attributes(),
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            Some(Self {
                len: meta.len(),
                modified,
            })
        }
    }
}

#[derive(Clone)]
struct DerivedLogStatus {
    projection: EventProjection,
    interrupted_marks: HashMap<String, (Timestamp, String)>,
    last_event_id: Option<String>,
    last_event_offset: Option<u64>,
    started_by: Option<MissionStarter>,
    skipped_event_count: usize,
}

impl DerivedLogStatus {
    fn from_read(entries: &[LogEntry], skipped: &[SkipReport]) -> Self {
        let projection = EventProjection::from_entries(entries);
        let interruptions = crate::router::Interruptions::from_entries(entries);
        let mut latest_interrupted_id: HashMap<String, String> = HashMap::new();
        for entry in entries {
            if entry.event.signal_type.as_ref().map(|ty| ty.as_str())
                == Some(crate::router::SESSION_INTERRUPTED)
            {
                latest_interrupted_id.insert(entry.event.from.clone(), entry.event.id.clone());
            }
        }
        let mut interrupted_marks = HashMap::new();
        for (handle, event_id) in latest_interrupted_id {
            if let Some(at) = interruptions.get(&handle) {
                interrupted_marks.insert(handle, (at, event_id));
            }
        }
        let last_event_id = entries.last().map(|entry| entry.event.id.clone());
        let last_event_offset = entries.last().map(|entry| entry.next_offset);
        let started_by = entries
            .iter()
            .find(|entry| {
                entry
                    .event
                    .signal_type
                    .as_ref()
                    .is_some_and(|ty| ty.as_str() == "mission_start")
            })
            .and_then(|entry| entry.event.payload.get("started_by"))
            .and_then(|starter| serde_json::from_value(starter.clone()).ok());
        Self {
            projection,
            interrupted_marks,
            last_event_id,
            last_event_offset,
            started_by,
            skipped_event_count: skipped.len(),
        }
    }
}

#[derive(Clone)]
struct CachedMissionLog {
    events_path: PathBuf,
    stamp: LogStamp,
    generation: u64,
    data: Arc<DerivedLogStatus>,
}

#[derive(Default)]
struct CacheState {
    next_generation: u64,
    latest_pruned_generation: u64,
    entries: HashMap<String, CachedMissionLog>,
}

#[cfg(test)]
type AfterReadHook = Box<dyn FnOnce(&str, &Path) + Send>;

#[derive(Default)]
pub(crate) struct MissionLogCache {
    state: Mutex<CacheState>,
    #[cfg(test)]
    after_read_hook: Mutex<Option<AfterReadHook>>,
}

impl MissionLogCache {
    pub(crate) fn begin_build(&self) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.next_generation = state.next_generation.saturating_add(1);
        state.next_generation
    }

    pub(crate) fn finish_build(&self, generation: u64, active: &HashSet<String>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if generation < state.latest_pruned_generation {
            return;
        }
        state.latest_pruned_generation = generation;
        state
            .entries
            .retain(|id, entry| active.contains(id) || entry.generation > generation);
    }

    fn remove_if_not_newer(&self, mission_id: &str, generation: u64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .entries
            .get(mission_id)
            .is_some_and(|entry| entry.generation <= generation)
        {
            state.entries.remove(mission_id);
        }
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, mission_id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .contains_key(mission_id)
    }

    #[cfg(test)]
    pub(crate) fn set_after_read_hook(&self, hook: impl FnOnce(&str, &Path) + Send + 'static) {
        *self
            .after_read_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
    }

    #[cfg(test)]
    fn maybe_run_after_read_hook(&self, mission_id: &str, events_path: &Path) {
        let hook = self
            .after_read_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(hook) = hook {
            hook(mission_id, events_path);
        }
    }
}

fn load_mission_db_state(
    state: &crate::AppCore,
    id: &str,
) -> Result<(Mission, Option<Crew>, Vec<SessionRow>)> {
    let conn = state.db.get()?;
    let mission = mission::get(&conn, id)?;
    let crew = mission
        .crew_id
        .as_deref()
        .map(|id| crate::repo::crew::get(&conn, id))
        .transpose()?
        .flatten();
    let sessions = session::list_for_mission(&conn, &state.app_data_dir, &mission.id)?;
    Ok((mission, crew, sessions))
}

fn build_mission_status(
    state: &crate::AppCore,
    mission: Mission,
    crew: Option<Crew>,
    sessions: Vec<SessionRow>,
    log: &DerivedLogStatus,
) -> MissionStatusSnapshot {
    let mut latest_session_status_by_handle =
        log.projection.latest_session_status_by_handle.clone();
    let mut interrupted_at = None;
    for row in sessions
        .iter()
        .filter(|row| row.session.status == SessionStatus::Running)
    {
        if let Some((at, event_id)) = log.interrupted_marks.get(&row.handle) {
            interrupted_at =
                Some(interrupted_at.map_or(*at, |earliest: Timestamp| earliest.min(*at)));
            latest_session_status_by_handle.insert(
                row.handle.clone(),
                SessionStatusSnapshot {
                    state: "interrupted".into(),
                    event_id: event_id.clone(),
                    ts: *at,
                    source: None,
                },
            );
        }
    }
    let live_session_count = sessions
        .iter()
        .filter(|s| matches!(s.session.status, SessionStatus::Running))
        .count();
    let stopped_session_count = sessions
        .iter()
        .filter(|s| matches!(s.session.status, SessionStatus::Stopped))
        .count();
    let crashed_session_count = sessions
        .iter()
        .filter(|s| matches!(s.session.status, SessionStatus::Crashed))
        .count();
    let phase = state.reports.phase(&mission.id).unwrap_or_else(|| {
        let statuses = crate::ops::session::session_status_snapshot(state).unwrap_or_default();
        super::report::derive(
            &super::report::phase_input(
                state,
                &mission,
                &sessions,
                &statuses,
                log.projection.pending_asks.len(),
            ),
            None,
        )
    });
    MissionStatusSnapshot {
        mission,
        phase: Some(phase),
        interrupted_at: interrupted_at.filter(|_| phase == MissionPhase::Interrupted),
        started_by: log.started_by.clone(),
        crew,
        sessions,
        latest_session_status_by_handle,
        pending_ask_count: log.projection.pending_asks.len(),
        pending_asks: log.projection.pending_asks.values().cloned().collect(),
        live_session_count,
        stopped_session_count,
        crashed_session_count,
        recent_warnings: log.projection.recent_warnings.clone(),
        last_event_id: log.last_event_id.clone(),
        last_event_offset: log.last_event_offset,
        skipped_event_count: log.skipped_event_count,
        removed_handles: log.projection.removed_handles.iter().cloned().collect(),
    }
}

pub fn mission_status(state: &crate::AppCore, id: &str) -> Result<MissionStatusSnapshot> {
    let (mission, crew, sessions) = load_mission_db_state(state, id)?;
    let mission_dir =
        event_log::mission_dir(&state.app_data_dir, mission.crew_id.as_deref(), &mission.id);
    #[cfg(test)]
    super::note_log_open_stage(&mission_dir);
    let log = event_log::EventLog::open(&mission_dir)?;
    let (entries, skipped) = log.read_from_lossy(0)?;
    drop(log);
    let derived = DerivedLogStatus::from_read(&entries, &skipped);
    Ok(build_mission_status(
        state, mission, crew, sessions, &derived,
    ))
}

#[cfg(test)]
pub(crate) fn mission_status_cached(
    state: &crate::AppCore,
    id: &str,
    cache: &MissionLogCache,
) -> Result<MissionStatusSnapshot> {
    mission_status_cached_inner(state, id, cache, None)
}

pub(crate) fn mission_status_cached_for_build(
    state: &crate::AppCore,
    id: &str,
    cache: &MissionLogCache,
    generation: u64,
) -> Result<MissionStatusSnapshot> {
    mission_status_cached_inner(state, id, cache, Some(generation))
}

fn mission_status_cached_inner(
    state: &crate::AppCore,
    id: &str,
    cache: &MissionLogCache,
    build_generation: Option<u64>,
) -> Result<MissionStatusSnapshot> {
    let (mission, crew, sessions) = load_mission_db_state(state, id)?;
    let mission_dir =
        event_log::mission_dir(&state.app_data_dir, mission.crew_id.as_deref(), &mission.id);
    let events_path = mission_dir.join(event_log::EVENTS_FILENAME);
    let stamp_before = LogStamp::of(&events_path);
    if mission.archived_at.is_none() {
        if let Some(stamp) = &stamp_before {
            let cached = {
                let mut guard = cache.state.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .entries
                    .get_mut(&mission.id)
                    .filter(|entry| entry.events_path == events_path && &entry.stamp == stamp)
                    .map(|entry| {
                        if let Some(generation) = build_generation {
                            entry.generation = entry.generation.max(generation);
                        }
                        entry.data.clone()
                    })
            };
            if let Some(data) = cached {
                return Ok(build_mission_status(state, mission, crew, sessions, &data));
            }
        }
    }
    let generation = build_generation.unwrap_or_else(|| cache.begin_build());
    #[cfg(test)]
    super::note_log_open_stage(&mission_dir);
    let read_result = (|| -> Result<DerivedLogStatus> {
        let log = event_log::EventLog::open(&mission_dir)?;
        let (entries, skipped) = log.read_from_lossy(0)?;
        drop(log);
        #[cfg(test)]
        cache.maybe_run_after_read_hook(&mission.id, &events_path);
        Ok(DerivedLogStatus::from_read(&entries, &skipped))
    })();
    let derived = match read_result {
        Ok(derived) => Arc::new(derived),
        Err(err) => {
            cache.remove_if_not_newer(&mission.id, generation);
            return Err(err);
        }
    };
    let stamp_after = LogStamp::of(&events_path);
    {
        let mut guard = cache.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry_is_newer = guard
            .entries
            .get(&mission.id)
            .is_some_and(|entry| entry.generation > generation);
        if mission.archived_at.is_some() {
            if !entry_is_newer {
                guard.entries.remove(&mission.id);
            }
        } else if let (Some(before), Some(after)) = (stamp_before, stamp_after) {
            if before == after {
                // Skip inserting when a newer overview build has already pruned or updated this
                // mission, so an overlapping slower build cannot revive an archived mission or
                // overwrite a fresher read.
                if generation >= guard.latest_pruned_generation && !entry_is_newer {
                    guard.entries.insert(
                        mission.id.clone(),
                        CachedMissionLog {
                            events_path,
                            stamp: after,
                            generation,
                            data: derived.clone(),
                        },
                    );
                }
            } else if !entry_is_newer
                && guard
                    .entries
                    .get(&mission.id)
                    .is_none_or(|entry| entry.events_path != events_path || entry.stamp != after)
            {
                // Leave the mission uncached when an append or replacement raced our read,
                // unless another thread already verified and cached the newer stamp.
                guard.entries.remove(&mission.id);
            }
        } else if !entry_is_newer {
            guard.entries.remove(&mission.id);
        }
    }
    Ok(build_mission_status(
        state, mission, crew, sessions, &derived,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use runner_core::event_log::EventLog;
    use runner_core::model::{EventDraft, SignalType};
    use rusqlite::params;
    use std::fs::OpenOptions;
    use std::io::Write;
    fn signal(from: &str, ty: &str, payload: serde_json::Value) -> EventDraft {
        EventDraft::signal(Some("crew"), "mission", from, SignalType::new(ty), payload)
    }

    #[test]
    fn event_projection_reads_legacy_runner_status_rows() {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::open(dir.path()).unwrap();
        log.append(signal(
            "coder",
            "runner_status",
            serde_json::json!({ "state": "busy" }),
        ))
        .unwrap();
        log.append(signal(
            "coder",
            "session_status",
            serde_json::json!({ "state": "idle" }),
        ))
        .unwrap();
        log.append(signal(
            "reviewer",
            "runner_status",
            serde_json::json!({ "state": "busy", "source": "forwarder" }),
        ))
        .unwrap();
        let (entries, _) = log.read_from_lossy(0).unwrap();

        let projection = EventProjection::from_entries(&entries);

        let coder = &projection.latest_session_status_by_handle["coder"];
        assert_eq!(coder.state, "idle");
        let reviewer = &projection.latest_session_status_by_handle["reviewer"];
        assert_eq!(reviewer.state, "busy");
        assert_eq!(reviewer.source.as_deref(), Some("forwarder"));
    }

    #[test]
    fn event_projection_tracks_status_pending_asks_and_warnings() {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::open(dir.path()).unwrap();
        log.append(signal(
            "coder",
            "session_status",
            serde_json::json!({ "state": "busy" }),
        ))
        .unwrap();
        log.append(signal(
            "coder",
            "session_status",
            serde_json::json!({ "state": "idle" }),
        ))
        .unwrap();
        let ask = log
            .append(signal(
                "reviewer",
                "ask_human",
                serde_json::json!({ "prompt": "ship?" }),
            ))
            .unwrap();
        let question = log
            .append(signal(
                "router",
                "human_question",
                serde_json::json!({
                    "triggered_by": ask.id,
                    "prompt": "ship?",
                    "choices": ["yes", "no"],
                    "on_behalf_of": "reviewer"
                }),
            ))
            .unwrap();
        log.append(signal(
            "router",
            "mission_warning",
            serde_json::json!({ "message": "careful" }),
        ))
        .unwrap();
        let (entries, _) = log.read_from_lossy(0).unwrap();

        let projection = EventProjection::from_entries(&entries);

        assert_eq!(
            projection
                .latest_session_status_by_handle
                .get("coder")
                .unwrap()
                .state,
            "idle"
        );
        assert_eq!(
            projection.pending_asks.get(&question.id).unwrap().asker,
            "reviewer"
        );
        assert_eq!(projection.recent_warnings.len(), 1);
        assert_eq!(
            projection.recent_warnings[0].message.as_deref(),
            Some("careful")
        );
    }

    #[test]
    fn event_projection_removes_answered_pending_asks() {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::open(dir.path()).unwrap();
        let ask = log
            .append(signal("reviewer", "ask_human", serde_json::json!({})))
            .unwrap();
        let question = log
            .append(signal(
                "router",
                "human_question",
                serde_json::json!({ "triggered_by": ask.id, "prompt": "ship?" }),
            ))
            .unwrap();
        log.append(signal(
            "human",
            "human_response",
            serde_json::json!({ "question_id": question.id, "choice": "yes" }),
        ))
        .unwrap();
        let (entries, _) = log.read_from_lossy(0).unwrap();

        let projection = EventProjection::from_entries(&entries);

        assert!(projection.pending_asks.is_empty());
    }

    #[test]
    fn mission_feed_oldest_first_matches_read_events_order() {
        let pool = crate::db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let app_data = tempfile::tempdir().unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES ('crew', 'Crew', ?1, ?1)",
            params![now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO missions (id, crew_id, title, status, started_at)
             VALUES ('mission', 'crew', 'Mission', 'running', ?1)",
            params![now],
        )
        .unwrap();
        let mission_dir = event_log::mission_dir(app_data.path(), Some("crew"), "mission");
        let log = EventLog::open(&mission_dir).unwrap();
        log.append(signal(
            "system",
            "mission_start",
            serde_json::json!({ "title": "Mission" }),
        ))
        .unwrap();
        log.append(signal(
            "human",
            "mission_goal",
            serde_json::json!({ "text": "ship" }),
        ))
        .unwrap();

        let expected_ids: Vec<String> = mission::read_events(app_data.path(), &conn, "mission")
            .unwrap()
            .into_iter()
            .map(|event| event.id)
            .collect();
        let (_mission, entries, skipped) =
            read_log_entries(app_data.path(), &conn, "mission", 0).unwrap();
        let feed = mission_feed_from_entries(
            "mission".into(),
            entries,
            skipped,
            MissionFeedOrder::OldestFirst,
            10,
        );
        let feed_ids: Vec<String> = feed
            .events
            .into_iter()
            .map(|entry| entry.event.id)
            .collect();

        assert_eq!(feed_ids, expected_ids);
    }

    #[test]
    fn mission_feed_oldest_first_limit_cursor_pages_without_skipping_events() {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::open(dir.path()).unwrap();
        let first = log
            .append(signal("system", "mission_start", serde_json::json!({})))
            .unwrap();
        let second = log
            .append(signal("human", "mission_goal", serde_json::json!({})))
            .unwrap();
        let third = log
            .append(signal(
                "coder",
                "session_status",
                serde_json::json!({ "state": "idle" }),
            ))
            .unwrap();
        let (entries, skipped) = log.read_from_lossy(0).unwrap();

        let feed = mission_feed_from_entries(
            "mission".into(),
            entries,
            skipped,
            MissionFeedOrder::OldestFirst,
            2,
        );

        let ids: Vec<String> = feed
            .events
            .iter()
            .map(|entry| entry.event.id.clone())
            .collect();
        assert_eq!(ids, vec![first.id, second.id]);
        assert_eq!(feed.next_offset, Some(feed.events[1].next_offset));

        let (next_entries, _) = log.read_from_lossy(feed.next_offset.unwrap()).unwrap();
        let next_ids: Vec<String> = next_entries
            .into_iter()
            .map(|entry| entry.event.id)
            .collect();
        assert_eq!(next_ids, vec![third.id]);
    }

    #[test]
    fn mission_feed_skip_only_advances_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::open(dir.path()).unwrap();
        OpenOptions::new()
            .append(true)
            .open(log.path())
            .unwrap()
            .write_all(b"{bad json}\n")
            .unwrap();
        let (entries, skipped) = log.read_from_lossy(0).unwrap();
        let expected_next = skipped[0].next_offset;

        let feed = mission_feed_from_entries(
            "mission".into(),
            entries,
            skipped,
            MissionFeedOrder::OldestFirst,
            10,
        );

        assert!(feed.events.is_empty());
        assert_eq!(feed.skipped.len(), 1);
        assert_eq!(feed.next_offset, Some(expected_next));
    }

    #[test]
    fn mission_feed_trailing_skip_advances_past_returned_event() {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::open(dir.path()).unwrap();
        log.append(signal("system", "mission_start", serde_json::json!({})))
            .unwrap();
        OpenOptions::new()
            .append(true)
            .open(log.path())
            .unwrap()
            .write_all(b"{bad json}\n")
            .unwrap();
        let (entries, skipped) = log.read_from_lossy(0).unwrap();
        let expected_next = skipped[0].next_offset;

        let feed = mission_feed_from_entries(
            "mission".into(),
            entries,
            skipped,
            MissionFeedOrder::OldestFirst,
            1,
        );

        assert_eq!(feed.events.len(), 1);
        assert_eq!(feed.skipped.len(), 1);
        assert!(expected_next > feed.events[0].next_offset);
        assert_eq!(feed.next_offset, Some(expected_next));
    }

    #[test]
    fn event_projection_collects_unique_human_removed_handles() {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::open(dir.path()).unwrap();
        log.append(signal(
            "human",
            "role_removed",
            serde_json::json!({ "handle": "reviewer" }),
        ))
        .unwrap();
        log.append(signal(
            "human",
            "role_removed",
            serde_json::json!({ "handle": "qa" }),
        ))
        .unwrap();
        log.append(signal(
            "human",
            "role_removed",
            serde_json::json!({ "handle": "reviewer" }),
        ))
        .unwrap();
        log.append(signal(
            "coder",
            "role_removed",
            serde_json::json!({ "handle": "spoofed" }),
        ))
        .unwrap();
        let (entries, _) = log.read_from_lossy(0).unwrap();

        let projection = EventProjection::from_entries(&entries);

        assert_eq!(
            projection.removed_handles.into_iter().collect::<Vec<_>>(),
            vec!["qa".to_owned(), "reviewer".to_owned()]
        );
    }

    #[test]
    fn log_stamp_declines_readonly_and_directory_paths() {
        let dir = tempfile::tempdir().unwrap();
        assert!(LogStamp::of(dir.path()).is_none());
        let file = dir.path().join("events.ndjson");
        std::fs::write(&file, b"{}\n").unwrap();
        assert!(LogStamp::of(&file).is_some());

        let mut perms = std::fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&file, perms).unwrap();
        assert!(
            LogStamp::of(&file).is_none(),
            "read-only event log must not be cached so open errors cannot be hidden"
        );

        let mut writable = std::fs::metadata(&file).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        writable.set_readonly(false);
        std::fs::set_permissions(&file, writable).unwrap();
        assert!(LogStamp::of(&file).is_some());
    }
}
