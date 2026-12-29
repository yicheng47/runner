use super::core::{failed, DaemonCore, Failure, Result};
#[cfg(not(test))]
use super::uploads::move_or_copy_private_file;
use super::uploads::{sanitize_upload_filename, sync_staged_file};
use runner_core::{
    attachments::{self, Attachment, AttachmentError},
    companion::*,
    model::{Event, EventKind, Questions, SignalKind},
    protocol as p,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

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

const MAX_FEED_ATTACHMENT_NAME_BYTES: usize = 240;

fn cap_feed_attachment_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = cleaned.trim();
    let name = if trimmed.is_empty() { "file" } else { trimmed };
    if name.len() <= MAX_FEED_ATTACHMENT_NAME_BYTES {
        return name.to_owned();
    }
    if let Some(dot) = name.rfind('.') {
        let stem = &name[..dot];
        let ext = &name[dot + 1..];
        if !stem.is_empty()
            && !ext.is_empty()
            && ext.len() <= 16
            && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            let suffix = format!(".{ext}");
            let budget = MAX_FEED_ATTACHMENT_NAME_BYTES.saturating_sub(suffix.len());
            let mut end = budget.min(stem.len());
            while end > 0 && !stem.is_char_boundary(end) {
                end -= 1;
            }
            if end > 0 {
                return format!("{}{suffix}", &stem[..end]);
            }
        }
    }
    let mut end = MAX_FEED_ATTACHMENT_NAME_BYTES.min(name.len());
    while end > 0 && !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_owned()
}

fn project_feed_attachments(
    payload: &serde_json::Value,
    mission_dir: Option<&Path>,
) -> Vec<FeedAttachment> {
    attachments::items(payload)
        .enumerate()
        .map(|(index, item)| {
            let resolved = mission_dir.and_then(|dir| item.path(dir));
            let meta = resolved
                .as_ref()
                .and_then(|p| std::fs::metadata(p).ok())
                .filter(|m| m.is_file());
            let missing = meta.is_none();
            match item {
                Attachment::Image {
                    name,
                    media_type,
                    bytes,
                    width,
                    height,
                    ..
                } => FeedAttachment {
                    index: index as u32,
                    kind: FeedAttachmentKind::Image,
                    name: cap_feed_attachment_name(&name),
                    bytes: Some(bytes),
                    media_type: Some(media_type),
                    width: Some(width),
                    height: Some(height),
                    missing,
                },
                Attachment::File { name, bytes, .. } => FeedAttachment {
                    index: index as u32,
                    kind: FeedAttachmentKind::File,
                    name: cap_feed_attachment_name(&name),
                    bytes: bytes.or_else(|| meta.as_ref().map(|m| m.len())),
                    media_type: None,
                    width: None,
                    height: None,
                    missing,
                },
            }
        })
        .collect()
}

fn entry(
    event: Event,
    mission_dir: Option<&Path>,
    asks: &FeedQuestions,
    budget: usize,
    include_all: bool,
) -> Result<Option<(FeedEntry, usize)>> {
    let answer_copy =
        event.kind == EventKind::Message && event.payload.get("question_id").is_some();
    if !include_all
        && (matches!(
            event.signal_kind(),
            Some(SignalKind::SessionStatus | SignalKind::InboxRead)
        ) || answer_copy)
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
            attachments: project_feed_attachments(&event.payload, mission_dir),
            text: event
                .payload
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .into(),
            question: include_all
                .then(|| {
                    event
                        .payload
                        .get("question_id")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .flatten(),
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
        let mission_dir = if page.events.iter().any(|row| {
            row.event.kind == EventKind::Message
                && row.event.payload["attachments"]
                    .as_array()
                    .is_some_and(|arr| !arr.is_empty())
        }) {
            let conn = core.db.get().map_err(failed)?;
            let mission = crate::ops::mission::get(&conn, mission).map_err(failed)?;
            Some(runner_core::event_log::mission_dir(
                &core.app_data_dir,
                mission.crew_id.as_deref(),
                &mission.id,
            ))
        } else {
            None
        };
        let asks = if page
            .events
            .iter()
            .any(|row| row.event.signal_kind().is_some_and(SignalKind::is_question))
        {
            let (_, _, rows, roster) = feed_history(&core, mission)?;
            valid_asks(&rows, roster)
        } else {
            Default::default()
        };
        let mut entries = vec![];
        let mut bytes = 0;
        for row in page.events {
            if let Some((entry, size)) = entry(
                row.event,
                mission_dir.as_deref(),
                &asks,
                ENTRY_BUDGET,
                false,
            )? {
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
        let (mission, mission_dir, rows, roster) = feed_history(&core, &request.mission)?;
        let asks = valid_asks(&rows, roster);
        let goal = mission
            .goal_override
            .filter(|goal| request.before.is_none() && !goal.trim().is_empty());
        select_page(
            request,
            rows.into_iter().map(|row| row.event),
            Some(&mission_dir),
            &asks,
            goal,
        )
    }
}

fn feed_history(
    core: &crate::AppCore,
    id: &str,
) -> Result<(
    p::Mission,
    PathBuf,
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
    Ok((mission, path, rows, roster))
}

fn select_page(
    request: FeedRequest,
    events: impl IntoIterator<Item = Event>,
    mission_dir: Option<&Path>,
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
        if let Some((entry, size)) = entry(
            event,
            mission_dir,
            asks,
            page_entry_budget,
            request.include_all,
        )? {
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
        let note = match request.note {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(Failure(
                        ErrorCode::BadRequest,
                        "The answer note must not be blank.",
                        None,
                    ));
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };
        let mut payload =
            serde_json::json!({"question_id": request.question, "choice": request.text});
        if let Some(note) = note {
            payload["note"] = serde_json::Value::String(note);
        }
        crate::daemon::block_on(crate::ops::mission::mission_signal_impl(
            &core,
            p::PostSignalInput {
                mission_id: request.mission,
                from: None,
                signal_type: SignalKind::Respond.as_str().into(),
                payload,
            },
        ))
        .map_err(failed)?;
        Ok(())
    }
    pub(super) fn post_message(&self, channel: u64, request: PostRequest) -> Result<()> {
        let core = self.core()?;
        if request.uploads.is_empty() {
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
            return Ok(());
        }

        let claimed = core
            .uploads
            .claim_mission_batch(channel, &request.uploads)?;
        let mut created_files = Vec::new();
        let mut committed = false;

        let outcome: Result<()> = (|| {
            core.uploads.is_mission_batch_cancelled(claimed.batch_id)?;
            let (mission_dir, mut draft) = {
                let conn = core.db.get().map_err(failed)?;
                crate::ops::mission::prepare_post_message_for_remote_uploads(
                    &core.app_data_dir,
                    &conn,
                    &request.mission,
                    &request.to,
                    &request.text,
                )
                .map_err(|_| {
                    Failure(
                        ErrorCode::Failed,
                        "The host could not post to that mission.",
                        None,
                    )
                })?
            };

            let attachments_dir = mission_dir.join("attachments");
            std::fs::create_dir_all(&attachments_dir).map_err(|_| {
                Failure(
                    ErrorCode::Failed,
                    "The host could not prepare mission attachment storage.",
                    None,
                )
            })?;
            let managed = attachments::managed_dir(&mission_dir).ok_or(Failure(
                ErrorCode::Failed,
                "The host mission attachment directory is invalid.",
                None,
            ))?;

            let mut prepared_attachments = Vec::with_capacity(claimed.items.len());
            for (index, item) in claimed.items.iter().enumerate() {
                core.uploads.is_mission_batch_cancelled(claimed.batch_id)?;
                sync_staged_file(&item.part_path).map_err(|_| {
                    Failure(
                        ErrorCode::Failed,
                        "The host could not finalize the uploaded file.",
                        None,
                    )
                })?;
                let (decoded_image, magic) = attachments::inspect_staged_upload(
                    &item.part_path,
                    &item.name,
                    item.media_type.as_deref(),
                    item.size,
                )
                .map_err(|err| match err {
                    AttachmentError::Dimensions => Failure(
                        ErrorCode::BadRequest,
                        "Image dimensions are too large.",
                        None,
                    ),
                    AttachmentError::Size => Failure(
                        ErrorCode::BadRequest,
                        "Upload exceeds the 10 MiB file limit.",
                        None,
                    ),
                    AttachmentError::Invalid | AttachmentError::NotFile => {
                        Failure(ErrorCode::BadRequest, "Corrupt or unsupported image.", None)
                    }
                    AttachmentError::Relative | AttachmentError::Io(_) => Failure(
                        ErrorCode::Failed,
                        "The host could not validate the uploaded file.",
                        None,
                    ),
                })?;

                let file_id = ulid::Ulid::new();
                let (file_name, attachment) = if let Some(img) = decoded_image {
                    let file_name = format!("{file_id}.{}", img.extension);
                    let attachment = Attachment::Image {
                        name: item.name.clone(),
                        path: format!("attachments/{file_name}"),
                        media_type: img.media_type,
                        bytes: item.size,
                        width: img.width,
                        height: img.height,
                    };
                    (file_name, attachment)
                } else {
                    let safe_name =
                        sanitize_upload_filename(&item.name, item.media_type.as_deref(), &magic);
                    let file_name = format!("{file_id}-{safe_name}");
                    let attachment = Attachment::File {
                        name: item.name.clone(),
                        path: PathBuf::from(format!("attachments/{file_name}")),
                        bytes: Some(item.size),
                    };
                    (file_name, attachment)
                };

                let dest_path = managed.join(&file_name);
                #[cfg(test)]
                let move_res = crate::companion::uploads::move_or_copy_private_file_with_hooks(
                    &core.uploads,
                    &item.part_path,
                    &dest_path,
                );
                #[cfg(not(test))]
                let move_res = move_or_copy_private_file(&item.part_path, &dest_path);
                move_res.map_err(|_| {
                    Failure(
                        ErrorCode::Failed,
                        "The host could not store the uploaded attachment.",
                        None,
                    )
                })?;
                created_files.push(dest_path.clone());

                #[cfg(test)]
                if core
                    .uploads
                    .run_mission_after_prepare_hook(index, &dest_path)
                    .is_err()
                {
                    return Err(Failure(
                        ErrorCode::Failed,
                        "The host could not store the uploaded attachment.",
                        None,
                    ));
                }
                #[cfg(not(test))]
                let _ = index;

                prepared_attachments.push(attachment);
            }

            draft.payload["attachments"] =
                serde_json::to_value(&prepared_attachments).map_err(failed)?;
            core.uploads.begin_mission_commit(claimed.batch_id)?;
            let log = runner_core::event_log::EventLog::open(&mission_dir).map_err(failed)?;
            log.append_with_retention(draft, || {
                // Only mark committed inside the EventLog append lock; release staging
                // reservations and unlink remaining staging files outside the lock below.
                committed = true;
            })
            .map_err(failed)?;
            Ok(())
        })();

        if committed {
            core.uploads.finish_mission_commit(claimed.batch_id);
        } else {
            core.uploads
                .rollback_mission_batch(claimed.batch_id, &created_files);
        }
        outcome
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
        let old = entry(
            event.clone(),
            None,
            &Default::default(),
            ENTRY_BUDGET,
            false,
        )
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
            entry(event, None, &Default::default(), ENTRY_BUDGET, false)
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
    fn include_all_opt_in_retains_status_inbox_and_answer_copy_while_default_stays_filtered() {
        let now = chrono::Utc::now();
        let make = |id: &str, kind: EventKind, sig: Option<SignalKind>, payload| Event {
            id: id.into(),
            ts: now,
            crew_id: None,
            mission_id: "m".into(),
            kind,
            from: "qa".into(),
            to: Default::default(),
            signal_type: sig.map(Into::into),
            payload,
        };
        let events = vec![
            make(
                "01E00000000000000000000001",
                EventKind::Message,
                None,
                serde_json::json!({"text": "visible"}),
            ),
            make(
                "01E00000000000000000000002",
                EventKind::Signal,
                Some(SignalKind::SessionStatus),
                serde_json::json!({"state": "idle", "status": {"lifecycle": "error"}}),
            ),
            make(
                "01E00000000000000000000003",
                EventKind::Signal,
                Some(SignalKind::InboxRead),
                serde_json::json!({"through_id": "01E00000000000000000000001"}),
            ),
            make(
                "01E00000000000000000000004",
                EventKind::Message,
                None,
                serde_json::json!({
                    "text": "Answer to \"Ship?\": Yes",
                    "question_id": "01Q00000000000000000000001",
                }),
            ),
        ];

        let default_page = select_page(
            FeedRequest {
                id: 1,
                mission: "m".into(),
                before: None,
                limit: 50,
                include_all: false,
            },
            events.clone(),
            None,
            &Default::default(),
            None,
        )
        .unwrap();
        assert_eq!(default_page.entries.len(), 1);
        assert_eq!(default_page.entries[0].id, "01E00000000000000000000001");

        let full_page = select_page(
            FeedRequest {
                id: 2,
                mission: "m".into(),
                before: None,
                limit: 50,
                include_all: true,
            },
            events,
            None,
            &Default::default(),
            None,
        )
        .unwrap();
        assert_eq!(full_page.entries.len(), 4);
        assert_eq!(full_page.entries[0].id, "01E00000000000000000000004");
        assert!(matches!(
            &full_page.entries[0].content,
            FeedContent::Message {
                question: Some(qid),
                ..
            } if qid == "01Q00000000000000000000001"
        ));
        assert!(matches!(
            &full_page.entries[1].content,
            FeedContent::Signal { signal, .. } if signal == "inbox_read"
        ));
        assert!(matches!(
            &full_page.entries[2].content,
            FeedContent::Signal { signal, payload }
                if signal == "session_status"
                    && payload.pointer("/status/lifecycle").and_then(|v| v.as_str()) == Some("error")
        ));
        assert_eq!(full_page.entries[3].id, "01E00000000000000000000001");

        // Nonzero window boundary: with `limit = 3`, `include_all: true` counts the 3 newer
        // hidden events toward the window so the older visible event falls outside, while the
        // default companion projection (`include_all: false`) drops hidden events before paging
        // and still returns the older visible event.
        let bounded_full = select_page(
            FeedRequest {
                id: 3,
                mission: "m".into(),
                before: None,
                limit: 3,
                include_all: true,
            },
            vec![
                make(
                    "01E00000000000000000000001",
                    EventKind::Message,
                    None,
                    serde_json::json!({"text": "older visible"}),
                ),
                make(
                    "01E00000000000000000000002",
                    EventKind::Signal,
                    Some(SignalKind::SessionStatus),
                    serde_json::json!({"state": "busy", "status": {"lifecycle": "running"}}),
                ),
                make(
                    "01E00000000000000000000003",
                    EventKind::Signal,
                    Some(SignalKind::InboxRead),
                    serde_json::json!({"through_id": "01E00000000000000000000001"}),
                ),
                make(
                    "01E00000000000000000000004",
                    EventKind::Message,
                    None,
                    serde_json::json!({
                        "text": "Answer copy",
                        "question_id": "01Q00000000000000000000001",
                    }),
                ),
            ],
            None,
            &Default::default(),
            None,
        )
        .unwrap();
        let bounded_ids: Vec<&str> = bounded_full.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            bounded_ids,
            [
                "01E00000000000000000000004",
                "01E00000000000000000000003",
                "01E00000000000000000000002",
            ]
        );
        assert_eq!(
            bounded_full.before.as_deref(),
            Some("01E00000000000000000000002")
        );

        let bounded_default = select_page(
            FeedRequest {
                id: 4,
                mission: "m".into(),
                before: None,
                limit: 3,
                include_all: false,
            },
            vec![
                make(
                    "01E00000000000000000000001",
                    EventKind::Message,
                    None,
                    serde_json::json!({"text": "older visible"}),
                ),
                make(
                    "01E00000000000000000000002",
                    EventKind::Signal,
                    Some(SignalKind::SessionStatus),
                    serde_json::json!({"state": "busy", "status": {"lifecycle": "running"}}),
                ),
                make(
                    "01E00000000000000000000003",
                    EventKind::Signal,
                    Some(SignalKind::InboxRead),
                    serde_json::json!({"through_id": "01E00000000000000000000001"}),
                ),
                make(
                    "01E00000000000000000000004",
                    EventKind::Message,
                    None,
                    serde_json::json!({
                        "text": "Answer copy",
                        "question_id": "01Q00000000000000000000001",
                    }),
                ),
            ],
            None,
            &Default::default(),
            None,
        )
        .unwrap();
        assert_eq!(bounded_default.entries.len(), 1);
        assert_eq!(bounded_default.entries[0].id, "01E00000000000000000000001");
        assert_eq!(bounded_default.before, None);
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
                include_all: false,
            },
            events(),
            None,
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
                include_all: false,
            },
            events(),
            None,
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
