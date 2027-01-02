use std::collections::{HashMap, HashSet};

use chrono::Duration;
use runner_core::model::{
    format_respond_text, Event, EventKind, QuestionOutcome, Questions, SignalKind,
};
#[cfg(test)]
use runner_core::SignalType;

#[derive(Clone, Debug)]
pub(crate) enum FeedBlock {
    Divider(Event),
    MessageGroup {
        author: String,
        events: Vec<Event>,
    },
    Signal(Event),
    AskCard {
        event: Event,
        question_id: String,
        outcome: Option<QuestionOutcome>,
    },
    Goal {
        id: String,
        ts: runner_core::Timestamp,
        text: String,
    },
    PendingAsk(crate::surfaces::front_page::model::MissionQuestionDisplay),
}

impl FeedBlock {
    pub(crate) fn id(&self) -> &str {
        match self {
            Self::PendingAsk(question) => &question.id,
            Self::MessageGroup { events, .. } => &events[0].id,
            Self::Divider(event) | Self::Signal(event) | Self::AskCard { event, .. } => &event.id,
            Self::Goal { id, .. } => id,
        }
    }
}

pub(crate) struct AskProjection {
    pub(crate) askers_by_question: HashMap<String, String>,
    pub(crate) resolved_asks: HashMap<String, QuestionOutcome>,
}

#[cfg(test)]
thread_local! {
    pub(crate) static ASK_PROJECTION_BLOCKS_SCANNED: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

pub(crate) fn project_asks(blocks: &[FeedBlock]) -> AskProjection {
    let mut askers_by_question = HashMap::new();
    let mut resolved_asks = HashMap::new();
    for block in blocks {
        #[cfg(test)]
        ASK_PROJECTION_BLOCKS_SCANNED.with(|count| count.set(count.get() + 1));
        match block {
            FeedBlock::AskCard {
                event,
                question_id,
                outcome,
            } => {
                if event.from != "router" {
                    askers_by_question.insert(question_id.clone(), event.from.clone());
                }
                if let Some(outcome) = outcome {
                    resolved_asks.insert(question_id.clone(), outcome.clone());
                }
            }
            FeedBlock::MessageGroup { events, .. } => {
                for event in events {
                    if event.signal_kind() == Some(SignalKind::Respond) && event.from == "human" {
                        if let Some(id) = event.payload["question_id"].as_str() {
                            resolved_asks
                                .entry(id.to_owned())
                                .or_insert_with(|| answer_outcome(event));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    AskProjection {
        askers_by_question,
        resolved_asks,
    }
}

fn is_message_like(event: &Event) -> bool {
    event.kind == EventKind::Message
        || (event.signal_kind() == Some(SignalKind::Respond) && event.from == "human")
}

fn grouping_route(event: &Event) -> String {
    if event.kind == EventKind::Message {
        format!("target:{}", event.recipients().join(","))
    } else {
        format!(
            "question:{}",
            event.payload["question_id"].as_str().unwrap_or_default()
        )
    }
}

fn can_join_group(author: &str, grouped: &[Event], event: &Event) -> bool {
    if author != event.from || grouped.is_empty() {
        return false;
    }
    let first = &grouped[0];
    if grouping_route(first) != grouping_route(event) {
        return false;
    }
    let gap = event.ts.signed_duration_since(
        grouped
            .last()
            .expect("non-empty message group checked above")
            .ts,
    );
    gap >= Duration::zero() && gap <= Duration::minutes(5)
}

fn answer_outcome(event: &Event) -> QuestionOutcome {
    QuestionOutcome::Answered {
        choice: event.payload["choice"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        note: event.payload["note"].as_str().map(str::to_owned),
    }
}

pub(crate) fn group_feed_blocks(
    events: &[Event],
    roster: impl IntoIterator<Item = String>,
    remote_generic: Option<&HashSet<String>>,
    goal: Option<&str>,
) -> Vec<FeedBlock> {
    let mut blocks = Vec::new();
    let mut local = remote_generic
        .is_none()
        .then(|| Questions::at_start(events, roster));
    let mut cards = HashMap::<&str, usize>::new();
    let mut partial = HashMap::new();
    for event in events {
        let kind = event.signal_kind();
        if remote_generic.is_some_and(|ids| ids.contains(&event.id)) {
            blocks.push(FeedBlock::Signal(event.clone()));
            continue;
        }
        if let Some(questions) = &mut local {
            let accepted = questions.apply(event).is_some();
            if kind.is_some_and(SignalKind::is_question) {
                if !accepted {
                    blocks.push(FeedBlock::Signal(event.clone()));
                } else if kind == Some(SignalKind::Ask) {
                    blocks.push(FeedBlock::AskCard {
                        event: event.clone(),
                        question_id: event.id.clone(),
                        outcome: None,
                    });
                }
                continue;
            }
        } else if let Some(kind) = kind.filter(|k| k.is_question()) {
            let Some(id) = event.payload["question_id"].as_str() else {
                blocks.push(FeedBlock::Signal(event.clone()));
                continue;
            };
            let reason = || {
                event.payload["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            };
            if kind == SignalKind::Ask {
                if let Some(old) = event.payload["replaces"]
                    .as_str()
                    .and_then(|id| cards.get(id))
                {
                    if let FeedBlock::AskCard { outcome, .. } = &mut blocks[*old] {
                        *outcome = Some(QuestionOutcome::Replaced {
                            replacement: id.into(),
                            reason: reason(),
                        });
                    }
                }
                cards.insert(id, blocks.len());
                blocks.push(FeedBlock::AskCard {
                    event: event.clone(),
                    question_id: id.into(),
                    outcome: serde_json::from_value(event.payload["outcome"].clone()).ok(),
                });
                continue;
            }
            let next = match kind {
                SignalKind::Respond if event.from == "human" => Some(answer_outcome(event)),
                SignalKind::DismissQuestion if event.from == "human" => {
                    Some(QuestionOutcome::Dismissed)
                }
                SignalKind::ReopenQuestion if event.from == "human" => None,
                SignalKind::WithdrawQuestion => {
                    Some(QuestionOutcome::Withdrawn { reason: reason() })
                }
                _ => {
                    blocks.push(FeedBlock::Signal(event.clone()));
                    continue;
                }
            };
            if let Some(FeedBlock::AskCard { outcome, .. }) = cards.get(id).map(|i| &mut blocks[*i])
            {
                *outcome = next;
            } else {
                partial.remove(id);
                if kind == SignalKind::Respond {
                    append_feed_block(&mut blocks, event);
                } else if next.is_some() {
                    let mut row = event.clone();
                    row.from = event.payload["asker"].as_str().unwrap_or("?").to_owned();
                    partial.insert(id, blocks.len());
                    blocks.push(FeedBlock::AskCard {
                        event: row,
                        question_id: id.into(),
                        outcome: next,
                    });
                }
            }
            continue;
        }
        append_feed_block(&mut blocks, event);
        if event.signal_kind() == Some(SignalKind::MissionStart) {
            if let Some(text) = goal.filter(|goal| !goal.trim().is_empty()) {
                blocks.push(FeedBlock::Goal {
                    id: format!("{}:goal", event.id),
                    ts: event.ts,
                    text: text.to_owned(),
                });
            }
        }
    }
    if let Some(mut local) = local {
        for block in &mut blocks {
            if let FeedBlock::AskCard {
                outcome,
                question_id,
                ..
            } = block
            {
                *outcome = local.by_id.remove(question_id).and_then(|q| q.outcome);
            }
        }
    } else {
        let mut index = 0;
        blocks.retain(|block| {
            let keep = match block {
                FeedBlock::AskCard {
                    question_id, event, ..
                } if event.signal_kind() != Some(SignalKind::Ask) => {
                    !cards.contains_key(question_id.as_str())
                        && partial.get(question_id.as_str()) == Some(&index)
                }
                _ => true,
            };
            index += 1;
            keep
        });
    }
    blocks
}

pub(crate) fn append_feed_block(blocks: &mut Vec<FeedBlock>, event: &Event) -> Option<usize> {
    if matches!(
        event.signal_kind(),
        Some(SignalKind::InboxRead | SignalKind::SessionStatus)
    ) || (event.kind == EventKind::Message && event.payload.get("question_id").is_some())
    {
        return None;
    }
    let tail = blocks.len().saturating_sub(1);
    if is_message_like(event) {
        if let Some(FeedBlock::MessageGroup { author, events }) = blocks.last_mut() {
            if can_join_group(author, events, event) {
                events.push(event.clone());
                return Some(tail);
            }
        }
        blocks.push(FeedBlock::MessageGroup {
            author: event.from.clone(),
            events: vec![event.clone()],
        });
        return Some(blocks.len() - 1);
    }
    match event.signal_kind() {
        Some(
            SignalKind::MissionStart
            | SignalKind::MissionStopped
            | SignalKind::MissionReopened
            | SignalKind::RoleJoined
            | SignalKind::RoleRemoved,
        ) => blocks.push(FeedBlock::Divider(event.clone())),
        _ => blocks.push(FeedBlock::Signal(event.clone())),
    }
    Some(blocks.len() - 1)
}

pub(crate) fn is_human_authored(event: &Event) -> bool {
    event.from == "human" && is_message_like(event)
}

pub(crate) fn message_text(event: &Event) -> String {
    if event.signal_kind() == Some(SignalKind::Respond) && event.from == "human" {
        return format_respond_text(
            event.payload["choice"].as_str().unwrap_or_default(),
            event.payload["note"].as_str(),
        );
    }
    event.payload["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn message_target(
    event: &Event,
    askers_by_question: &HashMap<String, String>,
) -> Option<String> {
    if event.kind == EventKind::Message {
        return (!event.recipients().is_empty()).then(|| event.recipients().join(", @"));
    }
    if event.signal_kind() == Some(SignalKind::Respond) && event.from == "human" {
        return askers_by_question
            .get(event.payload["question_id"].as_str()?)
            .cloned();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group_feed_blocks(events: &[Event]) -> Vec<FeedBlock> {
        super::group_feed_blocks(events, ["lead".into()], None, None)
    }

    fn event(id: &str, seconds: i64, from: &str, kind: EventKind, signal: Option<&str>) -> Event {
        Event {
            id: id.into(),
            ts: chrono::Utc::now() + Duration::seconds(seconds),
            crew_id: Some("crew".into()),
            mission_id: "mission".into(),
            kind,
            from: from.into(),
            to: Default::default(),
            signal_type: signal.map(SignalType::new),
            payload: serde_json::json!({ "text": id }),
        }
    }

    #[test]
    fn grouping_matches_the_chat_feed_contract() {
        let events = vec![
            event(
                "start",
                0,
                "system",
                EventKind::Signal,
                Some("mission_start"),
            ),
            event("a", 1, "coder", EventKind::Message, None),
            event("b", 299, "coder", EventKind::Message, None),
            event(
                "status",
                300,
                "coder",
                EventKind::Signal,
                Some("session_status"),
            ),
            event("signal", 301, "coder", EventKind::Signal, Some("ask_lead")),
            event("c", 302, "coder", EventKind::Message, None),
            event("goal", 303, "lead", EventKind::Signal, Some("mission_goal")),
            event("ask", 304, "lead", EventKind::Signal, Some("ask")),
        ];
        let blocks = group_feed_blocks(&events);
        assert_eq!(blocks.len(), 6);
        assert!(matches!(blocks[0], FeedBlock::Divider(_)));
        assert!(matches!(
            &blocks[1],
            FeedBlock::MessageGroup { events, .. } if events.len() == 2
        ));
        assert!(matches!(blocks[2], FeedBlock::Signal(_)));
        assert!(matches!(blocks[3], FeedBlock::MessageGroup { .. }));
        assert!(matches!(blocks[4], FeedBlock::Signal(_)));
        assert!(matches!(blocks[5], FeedBlock::AskCard { .. }));
    }

    #[test]
    fn mission_stop_and_reopen_are_dividers() {
        for kind in ["mission_stopped", "mission_reopened"] {
            let mut lifecycle = event("lifecycle", 2, "system", EventKind::Signal, Some(kind));
            lifecycle.payload = serde_json::json!({});
            let blocks = group_feed_blocks(&[
                event(
                    "start",
                    0,
                    "system",
                    EventKind::Signal,
                    Some("mission_start"),
                ),
                event("message", 1, "coder", EventKind::Message, None),
                lifecycle,
            ]);
            assert_eq!(blocks.len(), 3);
            assert!(matches!(blocks[0], FeedBlock::Divider(_)));
            assert!(matches!(blocks[1], FeedBlock::MessageGroup { .. }));
            assert!(matches!(
                &blocks[2],
                FeedBlock::Divider(event) if event.id == "lifecycle"
                    && event.signal_type.as_ref().map(SignalType::as_str) == Some(kind)
                    && event.payload == serde_json::json!({})
            ));
        }
    }

    #[test]
    fn several_recipients_render_in_messages() {
        let mut message = event("a", 0, "coder", EventKind::Message, None);
        message.to = runner_core::Recipients::new(vec!["reviewer".into(), "qa".into()]);
        assert_eq!(
            message_target(&message, &HashMap::new()).as_deref(),
            Some("reviewer, @qa")
        );
    }

    #[test]
    fn grouping_breaks_on_route_and_time_window() {
        let mut first = event("a", 0, "coder", EventKind::Message, None);
        first.to = Some("lead".into()).into();
        let mut route = event("b", 1, "coder", EventKind::Message, None);
        route.to = Some("reviewer".into()).into();
        let late = event("c", 302, "coder", EventKind::Message, None);
        assert_eq!(group_feed_blocks(&[first, route, late]).len(), 3);
    }
}

#[cfg(test)]
mod answer_delivery_tests {
    use super::*;
    use runner_core::model::EventDraft;
    fn envelope(draft: EventDraft, id: &str) -> Event {
        Event {
            id: id.into(),
            ts: chrono::Utc::now(),
            crew_id: draft.crew_id,
            mission_id: draft.mission_id,
            kind: draft.kind,
            from: draft.from,
            to: draft.to,
            signal_type: draft.signal_type,
            payload: draft.payload,
        }
    }
    #[test]
    fn local_asks_use_log_membership_and_event_ids_and_first_human_answer_wins() {
        let signal = |id, from: &str, ty: &str, payload| {
            envelope(EventDraft::signal(None, "m", from, ty, payload), id)
        };
        let ask = |id, from| {
            signal(
                id,
                from,
                "ask",
                serde_json::json!({"prompt":"continue?", "question_id":"fake"}),
            )
        };
        let answer = |id, from, choice: &str| {
            signal(
                id,
                from,
                "respond",
                serde_json::json!({"question_id":"q","choice":choice,"note":" Friday "}),
            )
        };
        let mut copy = envelope(
            EventDraft::message(None, "m", "human", None, "answer"),
            "copy",
        );
        copy.payload["question_id"] = "q".into();
        let events = [
            ask("early", "worker"),
            signal(
                "join",
                "human",
                "role_joined",
                serde_json::json!({"handle":"worker"}),
            ),
            ask("q", "worker"),
            signal(
                "remove",
                "human",
                "role_removed",
                serde_json::json!({"handle":"worker"}),
            ),
            ask("late", "worker"),
            ask("reserved", "router"),
            ask("unknown", "other"),
            answer("fake", "worker", "no"),
            answer("response", "human", "yes"),
            copy,
            answer("duplicate", "human", "no"),
        ];
        let blocks = group_feed_blocks(&events, ["router".into()], None, None);
        assert!(matches!(&blocks[2],FeedBlock::AskCard {question_id,..} if question_id=="q"));
        for index in [0, 4, 5, 6, 7] {
            assert!(matches!(blocks[index], FeedBlock::Signal(_)));
        }
        assert!(!is_message_like(&events[7]));
        assert!(!is_human_authored(&events[7]));
        assert!(is_human_authored(&events[8]));
        assert_eq!(blocks.len(), 9);
        let projection = project_asks(&blocks);
        assert_eq!(
            projection.resolved_asks["q"],
            QuestionOutcome::Answered {
                choice: "yes".into(),
                note: Some("Friday".into())
            }
        );
        assert!(matches!(&blocks[8],FeedBlock::Signal(e) if e.id=="duplicate"));
        assert!(!blocks
            .iter()
            .any(|block| matches!(block, FeedBlock::MessageGroup { .. })));
        assert_eq!(projection.askers_by_question.len(), 1);
        assert_eq!(
            message_target(&events[8], &projection.askers_by_question).as_deref(),
            Some("worker")
        );
        assert_eq!(message_text(&events[8]), "yes — Friday");
    }
}
