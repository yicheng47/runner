use std::collections::{BTreeMap, HashMap, HashSet};

use runner_core::companion::Ask;
use runner_core::model::{Event, EventKind, QuestionOutcome, SignalKind};
use runner_core::protocol::session::SessionActivityState;
use runner_core::protocol::status::AgentStatus;

#[cfg(test)]
use super::feed_model::ASK_PROJECTION_BLOCKS_SCANNED;
use super::feed_model::{append_feed_block, group_feed_blocks, project_asks, FeedBlock};

#[cfg(test)]
thread_local! {
    pub(crate) static STATUS_PROJECTION_EVENTS_SCANNED: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
    pub(crate) static STATUS_INCREMENTAL_UPDATES: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
    pub(crate) static FULL_PROJECTION_REBUILDS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FeedRow {
    Block(usize),
    Message {
        group: usize,
        event: usize,
        part: usize,
    },
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ProjectionWorkCounts {
    /// Historical events scanned by `project_session_statuses`.
    pub(crate) status_history_events_scanned: usize,
    /// Historical feed blocks scanned by `project_asks`.
    pub(crate) ask_history_blocks_scanned: usize,
    /// Incoming single-event status updates applied incrementally.
    pub(crate) status_incremental_events: usize,
    /// Number of full batch projection rebuilds executed.
    pub(crate) full_rebuilds: usize,
}

#[cfg(test)]
pub(crate) fn reset_projection_work_counts() {
    STATUS_PROJECTION_EVENTS_SCANNED.with(|count| count.set(0));
    ASK_PROJECTION_BLOCKS_SCANNED.with(|count| count.set(0));
    STATUS_INCREMENTAL_UPDATES.with(|count| count.set(0));
    FULL_PROJECTION_REBUILDS.with(|count| count.set(0));
}

#[cfg(test)]
pub(crate) fn projection_work_counts() -> ProjectionWorkCounts {
    ProjectionWorkCounts {
        status_history_events_scanned: STATUS_PROJECTION_EVENTS_SCANNED.with(|count| count.get()),
        ask_history_blocks_scanned: ASK_PROJECTION_BLOCKS_SCANNED.with(|count| count.get()),
        status_incremental_events: STATUS_INCREMENTAL_UPDATES.with(|count| count.get()),
        full_rebuilds: FULL_PROJECTION_REBUILDS.with(|count| count.get()),
    }
}

#[derive(Default)]
pub(super) struct FeedProjection {
    pub(super) events: Vec<Event>,
    /// Real incoming log event IDs only (never synthetic goal IDs).
    pub(super) event_ids: HashSet<String>,
    /// Synthetic goal IDs (`"{start_id}:goal"`) retained separately for Markdown
    /// cache retention and feed selection validation.
    pub(super) goal_ids: HashSet<String>,
    pub(super) session_statuses: BTreeMap<String, SessionActivityState>,
    pub(super) session_observations: BTreeMap<String, AgentStatus>,
    pub(super) feed_blocks: Vec<FeedBlock>,
    pub(super) feed_rows: Vec<FeedRow>,
    pub(super) feed_block_starts: Vec<usize>,
    pub(super) askers_by_question: HashMap<String, String>,
    pub(super) resolved_asks: HashMap<String, QuestionOutcome>,
}

impl FeedProjection {
    pub(super) fn reset(&mut self) {
        self.events.clear();
        self.event_ids.clear();
        self.goal_ids.clear();
        self.session_statuses.clear();
        self.session_observations.clear();
        self.feed_blocks.clear();
        self.feed_rows.clear();
        self.feed_block_starts.clear();
        self.askers_by_question.clear();
        self.resolved_asks.clear();
    }

    /// Whether a real incoming log event ID is already present.
    pub(super) fn contains_event_id(&self, id: &str) -> bool {
        self.event_ids.contains(id)
    }

    /// Whether `id` belongs to any real event or current synthetic goal block
    /// for Markdown caching and feed selection validity.
    pub(super) fn contains_rendered_id(&self, id: &str) -> bool {
        self.event_ids.contains(id) || self.goal_ids.contains(id)
    }

    pub(super) fn row_key(&self, index: usize) -> Option<(&str, usize)> {
        match *self.feed_rows.get(index)? {
            FeedRow::Block(group) => Some((self.feed_blocks[group].id(), 0)),
            FeedRow::Message { group, event, part } => match &self.feed_blocks[group] {
                FeedBlock::MessageGroup { events, .. } => Some((&events[event].id, part)),
                _ => unreachable!(),
            },
        }
    }

    /// Replace the event list verbatim (preserving remote host order and same-ID edits).
    pub(super) fn replace_events(&mut self, events: Vec<Event>) {
        self.events = events;
    }

    /// Merge local replayed events with existing local events, deduplicating by real ID
    /// and sorting in ascending ID order.
    pub(super) fn merge_local_events(&mut self, incoming: Vec<Event>, prefer_incoming: bool) {
        let mut merged = Vec::with_capacity(self.events.len() + incoming.len());
        let mut seen = HashSet::new();
        let (first, second) = if prefer_incoming {
            (incoming, std::mem::take(&mut self.events))
        } else {
            (std::mem::take(&mut self.events), incoming)
        };
        for event in first.into_iter().chain(second) {
            if seen.insert(event.id.clone()) {
                merged.push(event);
            }
        }
        merged.sort_by(|a, b| a.id.cmp(&b.id));
        self.events = merged;
    }

    pub(super) fn can_fast_path_local_append(&self, event: &Event) -> bool {
        let at_tail = self.events.last().is_none_or(|tail| tail.id < event.id);
        at_tail
            && !event.signal_kind().is_some_and(SignalKind::is_question)
            && !matches!(
                event.signal_kind(),
                Some(SignalKind::MissionStart | SignalKind::RoleJoined | SignalKind::RoleRemoved)
            )
    }

    pub(super) fn insert_local_event(&mut self, event: Event) {
        self.event_ids.insert(event.id.clone());
        let index = self
            .events
            .partition_point(|existing| existing.id < event.id);
        self.events.insert(index, event);
    }

    /// Incrementally append an eligible local in-order tail event without scanning
    /// historical events or feed blocks for status or asks. Returns `Some(old_rows)`
    /// when visible feed rows were appended.
    pub(super) fn append_local_fast_path(
        &mut self,
        event: Event,
        mut message_row_count: impl FnMut(&Event) -> usize,
    ) -> Option<usize> {
        debug_assert!(self.can_fast_path_local_append(&event));
        self.event_ids.insert(event.id.clone());
        let old_rows = self.feed_rows.len();
        let old_blocks = self.feed_blocks.len();
        let spliced_from = if let Some(index) = append_feed_block(&mut self.feed_blocks, &event) {
            let first_event = if index < old_blocks {
                match &self.feed_blocks[index] {
                    FeedBlock::MessageGroup { events, .. } => events.len() - 1,
                    _ => unreachable!(),
                }
            } else {
                self.feed_block_starts.push(old_rows);
                0
            };
            self.append_rows_for_block(index, first_event, &mut message_row_count);
            Some(old_rows)
        } else {
            if event.signal_kind() == Some(SignalKind::SessionStatus) {
                #[cfg(test)]
                STATUS_INCREMENTAL_UPDATES.with(|count| count.set(count.get() + 1));
                apply_session_status_event(
                    &event,
                    &mut self.session_statuses,
                    &mut self.session_observations,
                );
            }
            None
        };
        self.events.push(event);
        spliced_from
    }

    /// Perform a full batch recomputation of all derived projections from `self.events`.
    /// Returns every question ID whose resolved outcome changed across the union of old
    /// and new outcome keys (including dismissed -> reopened).
    pub(super) fn rebuild(
        &mut self,
        roster: impl IntoIterator<Item = String>,
        remote_generic: Option<&HashSet<String>>,
        remote_asks: &[Ask],
        goal: Option<&str>,
        mut message_row_count: impl FnMut(&Event) -> usize,
    ) -> Vec<String> {
        #[cfg(test)]
        FULL_PROJECTION_REBUILDS.with(|count| count.set(count.get() + 1));
        self.event_ids = self.events.iter().map(|event| event.id.clone()).collect();
        self.feed_blocks = group_feed_blocks(&self.events, roster, remote_generic, goal);
        self.goal_ids = self
            .feed_blocks
            .iter()
            .filter_map(|block| match block {
                FeedBlock::Goal { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect();
        append_pending_remote_asks(&mut self.feed_blocks, remote_asks);
        self.feed_rows.clear();
        self.feed_block_starts.clear();
        for group in 0..self.feed_blocks.len() {
            self.feed_block_starts.push(self.feed_rows.len());
            self.append_rows_for_block(group, 0, &mut message_row_count);
        }
        let (statuses, observations) = project_session_statuses(&self.events);
        self.session_statuses = statuses;
        self.session_observations = observations;

        let mut asks = project_asks(&self.feed_blocks);
        for ask in remote_asks {
            if ask.from != "router" {
                asks.askers_by_question
                    .entry(ask.question.clone())
                    .or_insert_with(|| ask.from.clone());
            }
        }
        let mut changed_resolved_asks = Vec::new();
        for (question_id, old_outcome) in &self.resolved_asks {
            if asks.resolved_asks.get(question_id) != Some(old_outcome) {
                changed_resolved_asks.push(question_id.clone());
            }
        }
        for question_id in asks.resolved_asks.keys() {
            if !self.resolved_asks.contains_key(question_id) {
                changed_resolved_asks.push(question_id.clone());
            }
        }
        self.askers_by_question = asks.askers_by_question;
        self.resolved_asks = asks.resolved_asks;
        changed_resolved_asks
    }

    fn append_rows_for_block(
        &mut self,
        group: usize,
        first_event: usize,
        message_row_count: &mut impl FnMut(&Event) -> usize,
    ) {
        match &self.feed_blocks[group] {
            FeedBlock::MessageGroup { events, .. } => {
                for (event, item) in events.iter().enumerate().skip(first_event) {
                    let count = message_row_count(item);
                    self.feed_rows
                        .extend((0..count).map(|part| FeedRow::Message { group, event, part }));
                }
            }
            _ => self.feed_rows.push(FeedRow::Block(group)),
        }
    }

    #[cfg(test)]
    pub(super) fn fresh_batch(
        events: &[Event],
        roster: impl IntoIterator<Item = String>,
        remote_generic: Option<&HashSet<String>>,
        remote_asks: &[Ask],
        goal: Option<&str>,
        message_row_count: impl FnMut(&Event) -> usize,
    ) -> Self {
        let mut projection = Self::default();
        projection.replace_events(events.to_vec());
        projection.rebuild(roster, remote_generic, remote_asks, goal, message_row_count);
        projection
    }
}

pub(super) fn append_pending_remote_asks(blocks: &mut Vec<FeedBlock>, asks: &[Ask]) {
    for ask in asks {
        // Feed updates can arrive before the overview drops a retired question.
        let represented = blocks.iter().any(|block| match block {
            FeedBlock::AskCard {
                question_id, event, ..
            } => question_id == &ask.question || event.payload["replaces"] == ask.question,
            FeedBlock::MessageGroup { events, .. } => events.iter().any(|event| {
                event.signal_kind() == Some(SignalKind::Respond)
                    && event.payload["question_id"] == ask.question
            }),
            _ => false,
        });
        if !represented {
            blocks.push(FeedBlock::PendingAsk(
                crate::surfaces::front_page::model::MissionQuestionDisplay {
                    id: ask.question.clone(),
                    markdown_id: ask.question.clone(),
                    asker: if ask.from == "router" {
                        "?".into()
                    } else {
                        ask.from.clone()
                    },
                    prompt: ask.prompt.clone(),
                    choices: ask
                        .choices
                        .clone()
                        .filter(|choices| !choices.is_empty())
                        .unwrap_or_else(|| vec!["yes".into(), "no".into()]),
                    chain: crate::i18n::text("ui.you").into(),
                    time: None,
                },
            ));
        }
    }
}

/// Apply one `session_status` event to its sender's activity and observation maps.
/// Activity (`state`) and hook-era observation (`status`) are parsed independently,
/// retaining prior valid values if either field is missing or malformed.
pub(super) fn apply_session_status_event(
    event: &Event,
    statuses: &mut BTreeMap<String, SessionActivityState>,
    observations: &mut BTreeMap<String, AgentStatus>,
) {
    if event.kind != EventKind::Signal
        || !event
            .signal_type
            .as_ref()
            .is_some_and(|kind| kind.is_session_status())
    {
        return;
    }
    if let Some(status) = event
        .payload
        .get("status")
        .and_then(|value| serde_json::from_value(value.clone()).ok())
    {
        observations.insert(event.from.clone(), status);
    }
    let state = match event
        .payload
        .get("state")
        .and_then(serde_json::Value::as_str)
    {
        Some("busy") => Some(SessionActivityState::Busy),
        Some("idle") => Some(SessionActivityState::Idle),
        _ => None,
    };
    if let Some(state) = state {
        statuses.insert(event.from.clone(), state);
    }
}

/// Latest `session_status` row per handle: the busy/idle state and, when the
/// row carries one, the full hook-era status.
pub(super) fn project_session_statuses(
    events: &[Event],
) -> (
    BTreeMap<String, SessionActivityState>,
    BTreeMap<String, AgentStatus>,
) {
    let mut statuses = BTreeMap::new();
    let mut observations = BTreeMap::new();
    for event in events {
        #[cfg(test)]
        STATUS_PROJECTION_EVENTS_SCANNED.with(|count| count.set(count.get() + 1));
        apply_session_status_event(event, &mut statuses, &mut observations);
    }
    (statuses, observations)
}

#[cfg(test)]
mod tests {
    use super::*;
    use runner_core::protocol::status::{Activity, AgentObservation, Lifecycle, ObservationSource};
    use runner_core::SignalType;

    fn make_event(
        id: &str,
        seconds: i64,
        from: &str,
        kind: EventKind,
        signal: Option<&str>,
        payload: serde_json::Value,
    ) -> Event {
        Event {
            id: id.into(),
            ts: chrono::DateTime::from_timestamp(1_700_000_000 + seconds, 0).unwrap(),
            crew_id: Some("crew".into()),
            mission_id: "mission".into(),
            kind,
            from: from.into(),
            to: Default::default(),
            signal_type: signal.map(SignalType::new),
            payload,
        }
    }

    fn observation(activity: Activity, unread_since: Option<i64>) -> AgentStatus {
        AgentStatus {
            lifecycle: Lifecycle::Running,
            unread_since,
            observation: AgentObservation {
                activity,
                source: ObservationSource::Hook,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn assert_matches_batch(
        projection: &FeedProjection,
        expected_events: &[Event],
        roster: &[&str],
        goal: Option<&str>,
        row_count: impl FnMut(&Event) -> usize,
    ) {
        let fresh = FeedProjection::fresh_batch(
            expected_events,
            roster.iter().map(|s| (*s).to_owned()),
            None,
            &[],
            goal,
            row_count,
        );
        let actual_ids: Vec<&str> = projection.events.iter().map(|e| e.id.as_str()).collect();
        let fresh_ids: Vec<&str> = fresh.events.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(actual_ids, fresh_ids);
        assert_eq!(projection.event_ids, fresh.event_ids);
        assert_eq!(projection.goal_ids, fresh.goal_ids);
        assert_eq!(
            format!("{:?}", projection.feed_blocks),
            format!("{:?}", fresh.feed_blocks)
        );
        let actual_keys: Vec<_> = (0..projection.feed_rows.len())
            .map(|i| projection.row_key(i))
            .collect();
        let fresh_keys: Vec<_> = (0..fresh.feed_rows.len())
            .map(|i| fresh.row_key(i))
            .collect();
        assert_eq!(actual_keys, fresh_keys);
        assert_eq!(projection.feed_block_starts, fresh.feed_block_starts);
        assert_eq!(projection.session_statuses, fresh.session_statuses);
        assert_eq!(projection.session_observations, fresh.session_observations);
        assert_eq!(projection.askers_by_question, fresh.askers_by_question);
        assert_eq!(projection.resolved_asks, fresh.resolved_asks);
    }

    #[test]
    fn tail_session_status_parses_activity_and_observation_independently_per_sender() {
        let mut projection = FeedProjection::default();
        let obs_a = observation(Activity::Working, Some(10));
        let obs_b = observation(Activity::Idle, Some(20));
        let obs_rev = observation(Activity::Working, None);

        let steps = vec![
            (
                make_event(
                    "0001",
                    1,
                    "coder",
                    EventKind::Signal,
                    Some("session_status"),
                    serde_json::json!({ "state": "busy", "status": obs_a }),
                ),
                Some(SessionActivityState::Busy),
                Some(obs_a.clone()),
            ),
            (
                make_event(
                    "0002",
                    2,
                    "reviewer",
                    EventKind::Signal,
                    Some("session_status"),
                    serde_json::json!({ "state": "idle", "status": obs_rev }),
                ),
                Some(SessionActivityState::Busy),
                Some(obs_a.clone()),
            ),
            // Malformed observation retains prior valid observation while updating activity.
            (
                make_event(
                    "0003",
                    3,
                    "coder",
                    EventKind::Signal,
                    Some("session_status"),
                    serde_json::json!({ "state": "idle", "status": "not-an-agent-status" }),
                ),
                Some(SessionActivityState::Idle),
                Some(obs_a.clone()),
            ),
            // Malformed activity retains prior valid activity while updating observation.
            (
                make_event(
                    "0004",
                    4,
                    "coder",
                    EventKind::Signal,
                    Some("session_status"),
                    serde_json::json!({ "state": "bogus", "status": obs_b }),
                ),
                Some(SessionActivityState::Idle),
                Some(obs_b.clone()),
            ),
            // Missing both fields retains both prior valid values.
            (
                make_event(
                    "0005",
                    5,
                    "coder",
                    EventKind::Signal,
                    Some("session_status"),
                    serde_json::json!({}),
                ),
                Some(SessionActivityState::Idle),
                Some(obs_b.clone()),
            ),
            // Legacy runner_status never alters status or observation maps.
            (
                make_event(
                    "0006",
                    6,
                    "coder",
                    EventKind::Signal,
                    Some("runner_status"),
                    serde_json::json!({ "state": "busy", "status": obs_a }),
                ),
                Some(SessionActivityState::Idle),
                Some(obs_b.clone()),
            ),
        ];

        let mut expected = Vec::new();
        for (event, expected_coder_state, expected_coder_obs) in steps {
            reset_projection_work_counts();
            assert!(projection.can_fast_path_local_append(&event));
            expected.push(event.clone());
            projection.append_local_fast_path(event, |_| 1);
            let counts = projection_work_counts();
            assert_eq!(counts.status_history_events_scanned, 0);
            assert_eq!(counts.ask_history_blocks_scanned, 0);
            assert_eq!(counts.full_rebuilds, 0);
            assert_eq!(
                projection.session_statuses.get("coder"),
                expected_coder_state.as_ref()
            );
            assert_eq!(
                projection.session_observations.get("coder"),
                expected_coder_obs.as_ref()
            );
            assert_matches_batch(&projection, &expected, &["coder", "reviewer"], None, |_| 1);
        }

        assert_eq!(
            projection.session_statuses.get("reviewer"),
            Some(&SessionActivityState::Idle)
        );
        assert_eq!(
            projection.session_observations.get("reviewer"),
            Some(&obs_rev)
        );
    }

    #[test]
    fn reset_clears_both_activity_and_observations_and_goal_ids_stay_separate_from_log_ids() {
        let mut projection = FeedProjection::default();
        let mut expected = Vec::new();
        let start = make_event(
            "0001",
            1,
            "system",
            EventKind::Signal,
            Some("mission_start"),
            serde_json::json!({}),
        );
        expected.push(start.clone());
        projection.insert_local_event(start);
        projection.rebuild(["coder".into()], None, &[], Some("Ship it"), |_| 1);

        assert!(projection.contains_event_id("0001"));
        assert!(!projection.contains_event_id("0001:goal"));
        assert!(projection.contains_rendered_id("0001:goal"));

        // A real log event whose ID collides with the synthetic goal ID is not dropped as a duplicate.
        let colliding = make_event(
            "0001:goal",
            2,
            "coder",
            EventKind::Message,
            None,
            serde_json::json!({ "text": "hello" }),
        );
        assert!(!projection.contains_event_id(&colliding.id));
        assert!(projection.can_fast_path_local_append(&colliding));
        expected.push(colliding.clone());
        projection.append_local_fast_path(colliding, |_| 1);
        assert!(projection.contains_event_id("0001:goal"));
        assert_matches_batch(&projection, &expected, &["coder"], Some("Ship it"), |_| 1);

        let status = make_event(
            "0002",
            3,
            "coder",
            EventKind::Signal,
            Some("session_status"),
            serde_json::json!({
                "state": "busy",
                "status": observation(Activity::Working, Some(7)),
            }),
        );
        expected.push(status.clone());
        projection.append_local_fast_path(status, |_| 1);
        assert!(!projection.session_statuses.is_empty());
        assert!(!projection.session_observations.is_empty());

        projection.reset();
        assert!(projection.events.is_empty());
        assert!(projection.event_ids.is_empty());
        assert!(projection.goal_ids.is_empty());
        assert!(projection.session_statuses.is_empty());
        assert!(projection.session_observations.is_empty());
        assert!(projection.feed_blocks.is_empty());
        assert!(projection.feed_rows.is_empty());
        assert!(projection.feed_block_starts.is_empty());
        assert!(projection.askers_by_question.is_empty());
        assert!(projection.resolved_asks.is_empty());
    }

    #[test]
    fn rebuild_reports_changed_outcomes_across_key_union_including_dismiss_then_reopen() {
        let mut projection = FeedProjection::default();
        let mut expected = Vec::new();
        let roster = ["coder".to_owned()];

        let ask = make_event(
            "0001",
            1,
            "coder",
            EventKind::Signal,
            Some("ask"),
            serde_json::json!({ "prompt": "Proceed?", "choices": ["yes", "no"] }),
        );
        expected.push(ask.clone());
        projection.insert_local_event(ask);
        let changed = projection.rebuild(roster.clone(), None, &[], None, |_| 1);
        assert!(changed.is_empty());

        let dismiss = make_event(
            "0002",
            2,
            "human",
            EventKind::Signal,
            Some("dismiss_question"),
            serde_json::json!({ "question_id": "0001" }),
        );
        expected.push(dismiss.clone());
        projection.insert_local_event(dismiss);
        let changed = projection.rebuild(roster.clone(), None, &[], None, |_| 1);
        assert_eq!(changed, vec!["0001".to_owned()]);
        assert_eq!(
            projection.resolved_asks.get("0001"),
            Some(&QuestionOutcome::Dismissed)
        );

        let reopen = make_event(
            "0003",
            3,
            "human",
            EventKind::Signal,
            Some("reopen_question"),
            serde_json::json!({ "question_id": "0001" }),
        );
        expected.push(reopen.clone());
        projection.insert_local_event(reopen);
        let changed = projection.rebuild(roster.clone(), None, &[], None, |_| 1);
        assert_eq!(changed, vec!["0001".to_owned()]);
        assert!(!projection.resolved_asks.contains_key("0001"));

        // Rebuilding with unchanged outcomes reports no changed ask IDs.
        let changed = projection.rebuild(roster, None, &[], None, |_| 1);
        assert!(changed.is_empty());
        assert_matches_batch(&projection, &expected, &["coder"], None, |_| 1);
    }
}
