use super::core::{failed, DaemonCore, Failure, Result};
use runner_core::{
    companion::*,
    model::{Event, EventKind, Questions, SignalKind},
    protocol as p,
};
use std::collections::HashSet;

pub const MAX_BATCH_BYTES: usize = 64 * 1024;
// Leave room for the result/push envelope and cursor.
const ENTRY_BUDGET: usize = MAX_BATCH_BYTES - 1024;

pub struct Updates {
    pub entries: Vec<FeedEntry>,
    pub cursor: u64,
    pub more: bool,
}

#[derive(Default)]
struct FeedQuestions {
    questions: Questions,
    valid: HashSet<String>,
}

fn valid_asks(
    rows: &[runner_core::event_log::LogEntry],
    roster: Vec<crate::model::SlotWithRole>,
) -> FeedQuestions {
    let mut questions = Questions::at_start(
        rows.iter().map(|row| &row.event),
        roster.into_iter().map(|member| member.slot.slot_handle),
    );
    let mut valid = HashSet::new();
    for row in rows {
        let event = &row.event;
        if questions.apply(event).is_some() {
            valid.insert(event.id.clone());
        }
    }
    FeedQuestions { questions, valid }
}

fn entry(event: Event, asks: &FeedQuestions, budget: usize) -> Result<Option<(FeedEntry, usize)>> {
    if matches!(
        event.signal_kind(),
        Some(SignalKind::SessionStatus | SignalKind::InboxRead)
    ) || event.kind == EventKind::Message && event.payload.get("question_id").is_some()
    {
        return Ok(None);
    }
    let reason = || {
        event.payload["reason"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let content = match event.kind {
        EventKind::Message => FeedContent::Message {
            attachment_count: event.payload["attachments"].as_array().map_or(0, Vec::len),
            text: event
                .payload
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .into(),
        },
        EventKind::Signal => match event.signal_kind() {
            Some(SignalKind::Ask) if asks.valid.contains(&event.id) => FeedContent::Ask {
                question: event.id.clone(),
                prompt: event.payload["prompt"].as_str().unwrap_or_default().into(),
                choices: serde_json::from_value(event.payload["choices"].clone()).unwrap_or(None),
                replaces: event.payload["replaces"].as_str().map(str::to_owned),
                reason: event.payload["replaces"].as_str().and_then(|_| reason()),
                outcome: asks.questions.by_id[&event.id].outcome.clone(),
            },
            Some(
                kind @ (SignalKind::DismissQuestion
                | SignalKind::ReopenQuestion
                | SignalKind::WithdrawQuestion),
            ) if asks.valid.contains(&event.id) => {
                let question = event.payload["question_id"].as_str().unwrap();
                let original = &asks.questions.by_id[question].ask;
                FeedContent::QuestionUpdate {
                    question: question.to_owned(),
                    status: match kind {
                        SignalKind::DismissQuestion => QuestionUpdateStatus::Dismissed,
                        SignalKind::ReopenQuestion => QuestionUpdateStatus::Reopened,
                        _ => QuestionUpdateStatus::Withdrawn,
                    },
                    reason: if kind == SignalKind::WithdrawQuestion {
                        reason()
                    } else {
                        None
                    },
                    asker: Some(original.from.clone()),
                    prompt: original.payload["prompt"].as_str().map(str::to_owned),
                }
            }
            Some(SignalKind::Respond) if asks.valid.contains(&event.id) => FeedContent::Answer {
                note: event.payload["note"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                question: event.payload["question_id"]
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                text: event.payload["choice"].as_str().unwrap_or_default().into(),
            },
            _ => FeedContent::Signal {
                signal: event.signal_type.map(|s| s.0).unwrap_or_default(),
                payload: event.payload,
            },
        },
    };
    let mut entry = FeedEntry {
        id: event.id,
        ts: event.ts.to_rfc3339(),
        from: event.from,
        to: event.to.as_slice().to_vec(),
        content,
    };
    let mut size = serde_json::to_vec(&entry).map_err(failed)?.len() + 1;
    if size > budget {
        entry.from = "system".into();
        entry.to.clear();
        entry.content = FeedContent::Signal {
            signal: "feedEntryTooLarge".into(),
            payload: serde_json::json!({"message":"This feed entry is too large to send. View it on the host."}),
        };
        size = serde_json::to_vec(&entry).map_err(failed)?.len() + 1;
    }
    Ok(Some((entry, size)))
}
impl DaemonCore {
    pub(super) fn feed_cursor(&self, mission: &str) -> Result<u64> {
        Ok(
            crate::ops::mission::feed::mission_status(self.core()?.as_ref(), mission)
                .map_err(failed)?
                .last_event_offset
                .unwrap_or(0),
        )
    }
    pub(super) fn updates(&self, mission: &str, mut cursor: u64) -> Result<Updates> {
        let core = self.core()?;
        let page = crate::ops::mission::feed::mission_feed(
            &core,
            p::MissionFeedArgs {
                mission_id: mission.into(),
                since_offset: Some(cursor),
                limit: Some(500),
                order: p::MissionFeedOrder::OldestFirst,
            },
        )
        .map_err(failed)?;
        let more = page.events.len() == 500;
        let asks = if page
            .events
            .iter()
            .any(|row| row.event.signal_kind().is_some_and(SignalKind::is_question))
        {
            let (_, rows, roster) = feed_history(&core, mission)?;
            valid_asks(&rows, roster)
        } else {
            Default::default()
        };
        let mut entries = vec![];
        let mut bytes = 0;
        for row in page.events {
            if let Some((entry, size)) = entry(row.event, &asks, ENTRY_BUDGET)? {
                if bytes + size > ENTRY_BUDGET {
                    return Ok(Updates {
                        entries,
                        cursor,
                        more: true,
                    });
                }
                bytes += size;
                entries.push(entry);
            }
            cursor = row.next_offset;
        }
        Ok(Updates {
            entries,
            cursor: page.next_offset.unwrap_or(cursor),
            more,
        })
    }
    pub(super) fn feed_page(&self, request: FeedRequest) -> Result<FeedPage> {
        let core = self.core()?;
        let (mission, rows, roster) = feed_history(&core, &request.mission)?;
        let asks = valid_asks(&rows, roster);
        let goal = mission
            .goal_override
            .filter(|goal| request.before.is_none() && !goal.trim().is_empty());
        select_page(request, rows.into_iter().map(|row| row.event), &asks, goal)
    }
}

fn feed_history(
    core: &crate::AppCore,
    id: &str,
) -> Result<(
    p::Mission,
    Vec<runner_core::event_log::LogEntry>,
    Vec<crate::model::SlotWithRole>,
)> {
    let (mission, roster) = {
        let conn = core.db.get().map_err(failed)?;
        let mission = crate::ops::mission::get(&conn, id).map_err(failed)?;
        let roster = crate::ops::mission::roster::load(&conn, &core.app_data_dir, &mission)
            .map_err(failed)?;
        (mission, roster.slots)
    };
    let path =
        runner_core::event_log::mission_dir(&core.app_data_dir, mission.crew_id.as_deref(), id);
    let log = runner_core::event_log::EventLog::open(&path).map_err(failed)?;
    let (rows, _) = log.read_from_lossy(0).map_err(failed)?;
    Ok((mission, rows, roster))
}

fn select_page(
    request: FeedRequest,
    events: impl IntoIterator<Item = Event>,
    asks: &FeedQuestions,
    goal: Option<String>,
) -> Result<FeedPage> {
    let goal_bytes = match &goal {
        Some(text) => r#","goal":"#.len() + serde_json::to_vec(text).map_err(failed)?.len(),
        None => 0,
    };
    // Goals saved before the 8 KiB cap can leave too little room even for an oversized-entry marker.
    let (goal, page_entry_budget) = if goal_bytes > ENTRY_BUDGET - 1024 {
        (None, ENTRY_BUDGET)
    } else {
        (goal, ENTRY_BUDGET - goal_bytes)
    };
    let mut entries = std::collections::VecDeque::new();
    let mut bytes = 0;
    let mut older = false;
    let mut found = request.before.is_none();
    for event in events {
        if let Some((entry, size)) = entry(event, asks, page_entry_budget)? {
            if request.before.as_deref() == Some(&entry.id) {
                found = true;
                break;
            }
            bytes += size;
            entries.push_back((entry, size));
            while entries.len() > request.limit.clamp(1, 500) as usize || bytes > page_entry_budget
            {
                bytes -= entries.pop_front().unwrap().1;
                older = true;
            }
        }
    }
    if !found {
        return Err(Failure(
            ErrorCode::BadRequest,
            "The feed cursor is no longer available.",
            None,
        ));
    }
    let before = older.then(|| entries.front().unwrap().0.id.clone());
    Ok(FeedPage {
        goal,
        entries: entries.into_iter().rev().map(|(entry, _)| entry).collect(),
        before,
    })
}

impl DaemonCore {
    pub(super) fn answer_question(&self, request: AnswerRequest) -> Result<()> {
        let core = self.core()?;
        crate::daemon::block_on(crate::ops::mission::mission_signal_impl(
            &core,
            p::PostSignalInput {
                mission_id: request.mission,
                from: None,
                signal_type: SignalKind::Respond.as_str().into(),
                payload: serde_json::json!({"question_id":request.question,"choice":request.text}),
            },
        ))
        .map_err(failed)?;
        Ok(())
    }
    pub(super) fn post_message(&self, request: PostRequest) -> Result<()> {
        let core = self.core()?;
        crate::daemon::block_on(crate::ops::mission::mission_post_impl(
            &core,
            p::PostMessageInput {
                attachments: vec![],
                mission_id: request.mission,
                from: None,
                text: request.text,
                to: serde_json::from_value(serde_json::json!(request.to)).map_err(failed)?,
            },
        ))
        .map_err(failed)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn message_projection_contains_only_text_and_an_optional_count() {
        let mut event = Event {
            id: "id".into(),
            ts: chrono::Utc::now(),
            crew_id: None,
            mission_id: "m".into(),
            kind: EventKind::Message,
            from: "qa".into(),
            to: Default::default(),
            signal_type: None,
            payload: serde_json::json!({"text":""}),
        };
        let old = entry(event.clone(), &Default::default(), ENTRY_BUDGET)
            .unwrap()
            .unwrap()
            .0
            .content;
        let wire = serde_json::to_value(&old).unwrap();
        assert_eq!(wire, serde_json::json!({"kind":"message", "text":""}));
        assert_eq!(serde_json::from_value::<FeedContent>(wire).unwrap(), old);
        event.payload["attachments"] =
            serde_json::json!([{"path":"/host/foo","name":"foo"},{"path":"attachments/a.png"}]);
        let wire = serde_json::to_value(
            entry(event, &Default::default(), ENTRY_BUDGET)
                .unwrap()
                .unwrap()
                .0
                .content,
        )
        .unwrap();
        assert_eq!(
            wire,
            serde_json::json!({"kind":"message","text":"","attachmentCount":2})
        );
    }

    #[test]
    fn long_feed_pages_visit_each_event_once_and_stop_at_the_older_cursor() {
        let visited = std::cell::Cell::new(0);
        let events = || {
            (0..4000)
                .map(|index| Event {
                    id: format!("{index:026}"),
                    ts: chrono::Utc::now(),
                    crew_id: None,
                    mission_id: "m".into(),
                    kind: if index % 2 == 0 {
                        EventKind::Message
                    } else {
                        EventKind::Signal
                    },
                    from: "human".into(),
                    to: Default::default(),
                    signal_type: (index % 2 == 1).then(|| SignalKind::SessionStatus.into()),
                    payload: serde_json::json!({"text":"message", "state":"busy"}),
                })
                .inspect(|_| visited.set(visited.get() + 1))
        };
        let newest = select_page(
            FeedRequest {
                id: 1,
                mission: "m".into(),
                before: None,
                limit: 50,
            },
            events(),
            &Default::default(),
            None,
        )
        .unwrap();
        assert_eq!(visited.get(), 4000);
        assert_eq!(newest.entries.len(), 50);
        assert_eq!(newest.entries[0].id, format!("{:026}", 3998));
        assert_eq!(
            newest.before.as_deref(),
            Some(format!("{:026}", 3900).as_str())
        );
        visited.set(0);
        let older = select_page(
            FeedRequest {
                id: 2,
                mission: "m".into(),
                before: newest.before,
                limit: 50,
            },
            events(),
            &Default::default(),
            None,
        )
        .unwrap();
        assert_eq!(visited.get(), 3901);
        assert_eq!(older.entries.len(), 50);
        assert_eq!(older.entries[0].id, format!("{:026}", 3898));
        assert_eq!(older.entries[49].id, format!("{:026}", 3800));
    }
}
