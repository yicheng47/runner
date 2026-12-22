// Event envelope and supporting types, shared between the app and the CLI.
//
// SQLite row types (Crew, Runner, Mission, Session) live in the app — the CLI
// never touches the DB. Only the on-the-wire Event shape lives here.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub type Timestamp = DateTime<Utc>;
pub type Ulid = String;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SignalType(pub String);

impl SignalType {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn kind(&self) -> Option<SignalKind> {
        SignalKind::from_name(&self.0)
    }

    pub fn is_session_status(&self) -> bool {
        self.kind() == Some(SignalKind::SessionStatus)
    }
}

impl From<SignalKind> for SignalType {
    fn from(kind: SignalKind) -> Self {
        Self::new(kind.as_str())
    }
}

impl From<&str> for SignalType {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for SignalType {
    fn from(s: String) -> Self {
        Self(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignalKind {
    MissionStart,
    MissionStopped,
    MissionReopened,
    RoleJoined,
    RoleRemoved,
    SlotRestarted,
    Ask,
    Respond,
    DismissQuestion,
    ReopenQuestion,
    WithdrawQuestion,
    SessionStatus,
    SessionInterrupted,
    InboxRead,
    MissionWarning,
}

impl SignalKind {
    pub const ALL: &'static [Self] = &[
        Self::MissionStart,
        Self::MissionStopped,
        Self::MissionReopened,
        Self::RoleJoined,
        Self::RoleRemoved,
        Self::SlotRestarted,
        Self::Ask,
        Self::Respond,
        Self::DismissQuestion,
        Self::ReopenQuestion,
        Self::WithdrawQuestion,
        Self::SessionStatus,
        Self::SessionInterrupted,
        Self::InboxRead,
        Self::MissionWarning,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MissionStart => "mission_start",
            Self::MissionStopped => "mission_stopped",
            Self::MissionReopened => "mission_reopened",
            Self::RoleJoined => "role_joined",
            Self::RoleRemoved => "role_removed",
            Self::SlotRestarted => "slot_restarted",
            Self::Ask => "ask",
            Self::Respond => "respond",
            Self::DismissQuestion => "dismiss_question",
            Self::ReopenQuestion => "reopen_question",
            Self::WithdrawQuestion => "withdraw_question",
            Self::SessionStatus => "session_status",
            Self::SessionInterrupted => "session_interrupted",
            Self::InboxRead => "inbox_read",
            Self::MissionWarning => "mission_warning",
        }
    }

    pub fn is_question(self) -> bool {
        matches!(
            self,
            Self::Ask
                | Self::Respond
                | Self::DismissQuestion
                | Self::ReopenQuestion
                | Self::WithdrawQuestion
        )
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| k.as_str() == s)
    }
}

pub fn is_reserved_signal_sender(handle: &str) -> bool {
    matches!(handle, "" | "human" | "system" | "router" | "runner")
}

pub fn format_respond_text(choice: &str, note: Option<&str>) -> String {
    match note.map(str::trim).filter(|note| !note.is_empty()) {
        Some(note) => format!("{choice} — {note}"),
        None => choice.to_owned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum QuestionOutcome {
    Answered {
        choice: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    Dismissed,
    Withdrawn {
        reason: String,
    },
    Replaced {
        replacement: String,
        reason: String,
    },
}

#[derive(Clone)]
pub struct Question {
    pub ask: Event,
    pub outcome: Option<QuestionOutcome>,
}

#[derive(Default)]
pub struct Questions {
    active: ActiveAskers,
    pub by_id: std::collections::BTreeMap<String, Question>,
}

impl Questions {
    pub fn at_start<'a>(
        events: impl IntoIterator<Item = &'a Event>,
        roster: impl IntoIterator<Item = String>,
    ) -> Self {
        Self {
            active: ActiveAskers::at_start(events, roster),
            ..Default::default()
        }
    }

    pub fn pending_ids(&self) -> impl Iterator<Item = &str> {
        self.by_id
            .iter()
            .filter(|(_, q)| q.outcome.is_none())
            .map(|(id, _)| id.as_str())
    }

    pub fn validate(
        &self,
        kind: SignalKind,
        from: &str,
        payload: &serde_json::Value,
    ) -> Result<(), &'static str> {
        use SignalKind::*;
        match kind {
            Ask | WithdrawQuestion if self.active.accepts(from) => {}
            Respond | DismissQuestion | ReopenQuestion if from == "human" => {}
            _ => return Err("invalid question sender"),
        }
        if kind == Ask && payload.get("replaces").is_none() {
            return Ok(());
        }
        let key = if kind == Ask {
            "replaces"
        } else {
            "question_id"
        };
        let id = payload[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("missing question ID")?;
        let question = self.by_id.get(id);
        if kind == ReopenQuestion {
            return match question.map(|q| &q.outcome) {
                Some(Some(QuestionOutcome::Dismissed)) => Ok(()),
                _ => Err("question is not dismissed"),
            };
        }
        let question = question
            .filter(|q| q.outcome.is_none())
            .ok_or("question is not pending")?;
        if matches!(kind, Ask | WithdrawQuestion) {
            if question.ask.from != from {
                return Err("only the asker may withdraw or replace this question");
            }
            if payload["reason"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty())
            {
                return Err("a nonempty reason is required");
            }
        }
        Ok(())
    }

    /// Apply in log order. Only accepted question events return a question.
    pub fn apply(&mut self, event: &Event) -> Option<&Question> {
        self.active.apply(event);
        let kind = event.signal_kind().filter(|k| k.is_question())?;
        let payload = &event.payload;
        self.validate(kind, &event.from, payload).ok()?;
        let reason = || {
            payload["reason"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        if kind == SignalKind::Ask {
            if self.by_id.contains_key(&event.id) {
                return None;
            }
            if let Some(id) = payload["replaces"].as_str() {
                self.by_id.get_mut(id)?.outcome = Some(QuestionOutcome::Replaced {
                    replacement: event.id.clone(),
                    reason: reason(),
                });
            }
            return Some(
                self.by_id
                    .entry(event.id.clone())
                    .or_insert_with(|| Question {
                        ask: event.clone(),
                        outcome: None,
                    }),
            );
        }
        let q = self.by_id.get_mut(payload["question_id"].as_str()?)?;
        q.outcome = match kind {
            SignalKind::Respond => Some(QuestionOutcome::Answered {
                choice: payload["choice"].as_str().unwrap_or_default().to_owned(),
                note: payload["note"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            }),
            SignalKind::DismissQuestion => Some(QuestionOutcome::Dismissed),
            SignalKind::ReopenQuestion => None,
            SignalKind::WithdrawQuestion => Some(QuestionOutcome::Withdrawn { reason: reason() }),
            _ => unreachable!(),
        };
        Some(q)
    }
}

#[derive(Default)]
pub struct ActiveAskers(HashSet<String>);

impl ActiveAskers {
    pub fn at_start<'a>(
        events: impl IntoIterator<Item = &'a Event>,
        roster: impl IntoIterator<Item = String>,
    ) -> Self {
        let mut active: HashSet<_> = roster.into_iter().collect();
        let mut joined = HashSet::new();
        // Handles are never reused. Undo all removals before excluding later joins.
        for event in events {
            if let Some((kind, handle)) = event.membership_change() {
                if kind == SignalKind::RoleJoined {
                    joined.insert(handle);
                } else {
                    active.insert(handle.to_owned());
                }
            }
        }
        active.retain(|handle| !joined.contains(handle.as_str()));
        Self(active)
    }

    pub fn apply(&mut self, event: &Event) {
        if let Some((kind, handle)) = event.membership_change() {
            if kind == SignalKind::RoleJoined {
                self.0.insert(handle.to_owned());
            } else {
                self.0.remove(handle);
            }
        }
    }

    pub fn accepts(&self, handle: &str) -> bool {
        !is_reserved_signal_sender(handle) && self.0.contains(handle)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventKind {
    Signal,
    Message,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schemars", schemars(with = "Option<RecipientsWire>"))]
pub struct Recipients(Vec<String>);

#[derive(Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(untagged)]
enum RecipientsWire {
    One(String),
    Several(Vec<String>),
}

impl Recipients {
    pub fn new(handles: Vec<String>) -> Self {
        let mut unique = Vec::new();
        for handle in handles {
            if !unique.contains(&handle) {
                unique.push(handle);
            }
        }
        Self(unique)
    }

    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Option<String>> for Recipients {
    fn from(handle: Option<String>) -> Self {
        Self(handle.into_iter().collect())
    }
}

impl Serialize for Recipients {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0.as_slice() {
            [] => serializer.serialize_none(),
            [handle] => serializer.serialize_str(handle),
            handles => handles.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Recipients {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Option::<RecipientsWire>::deserialize(deserializer)? {
            None => Self::default(),
            Some(RecipientsWire::One(handle)) => Self::new(vec![handle]),
            Some(RecipientsWire::Several(handles)) => Self::new(handles),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub id: Ulid,
    pub ts: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew_id: Option<String>,
    pub mission_id: String,
    pub kind: EventKind,
    pub from: String,
    #[serde(default)]
    pub to: Recipients,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub signal_type: Option<SignalType>,
    #[serde(default)]
    pub payload: serde_json::Value,
}

impl Event {
    pub fn signal_kind(&self) -> Option<SignalKind> {
        if self.kind != EventKind::Signal {
            return None;
        }
        self.signal_type.as_ref()?.kind()
    }

    fn membership_change(&self) -> Option<(SignalKind, &str)> {
        match self.signal_kind()? {
            kind @ (SignalKind::RoleJoined | SignalKind::RoleRemoved) if self.from == "human" => {
                Some((kind, self.payload["handle"].as_str()?))
            }
            _ => None,
        }
    }

    pub fn recipients(&self) -> &[String] {
        self.to.as_slice()
    }

    pub fn addresses(&self, handle: &str) -> bool {
        self.kind == EventKind::Message
            && handle != "human"
            && self.from != handle
            && (self.recipients().is_empty()
                || self.recipients().iter().any(|target| target == handle))
    }
}

/// All of `Event`'s fields except `id` and `ts`. `EventLog::append` takes a
/// draft and assigns `id` + `ts` inside the flock so cross-process appends
/// stay monotonic.
#[derive(Debug, Clone)]
pub struct EventDraft {
    pub crew_id: Option<String>,
    pub mission_id: String,
    pub kind: EventKind,
    pub from: String,
    pub to: Recipients,
    pub signal_type: Option<SignalType>,
    pub payload: serde_json::Value,
}

impl EventDraft {
    pub fn signal(
        crew_id: Option<&str>,
        mission_id: impl Into<String>,
        from: impl Into<String>,
        signal_type: impl Into<SignalType>,
        payload: serde_json::Value,
    ) -> Self {
        Self {
            crew_id: crew_id.map(str::to_owned),
            mission_id: mission_id.into(),
            kind: EventKind::Signal,
            from: from.into(),
            to: Default::default(),
            signal_type: Some(signal_type.into()),
            payload,
        }
    }

    pub fn message(
        crew_id: Option<&str>,
        mission_id: impl Into<String>,
        from: impl Into<String>,
        to: Option<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            crew_id: crew_id.map(str::to_owned),
            mission_id: mission_id.into(),
            kind: EventKind::Message,
            from: from.into(),
            to: to.into(),
            signal_type: None,
            payload: serde_json::json!({ "text": text.into() }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_is_atomic_and_only_the_asker_can_retire_a_question() {
        use serde_json::json;
        let mut questions = Questions::at_start([], ["qa".into(), "lead".into()]);
        let event = |id: &str, from: &str, kind: SignalKind, payload| Event {
            id: id.into(),
            from: from.into(),
            kind: EventKind::Signal,
            signal_type: Some(kind.into()),
            crew_id: None,
            mission_id: "m".into(),
            ts: Utc::now(),
            to: Default::default(),
            payload,
        };
        questions
            .apply(&event(
                "a",
                "qa",
                SignalKind::Ask,
                json!({"on_behalf_of":"lead"}),
            ))
            .unwrap();
        for (id, from, old, reason) in [
            ("b", "qa", json!(null), "x"),
            ("b", "qa", json!(3), "x"),
            ("b", "qa", json!("missing"), "x"),
            ("a", "qa", json!("a"), "x"),
            ("b", "lead", json!("a"), "x"),
            ("b", "qa", json!("a"), "  "),
        ] {
            assert!(questions
                .apply(&event(
                    id,
                    from,
                    SignalKind::Ask,
                    json!({"replaces":old,"reason":reason})
                ))
                .is_none());
            assert_eq!(questions.pending_ids().collect::<Vec<_>>(), ["a"]);
        }
        let withdraw = |from| {
            event(
                "w",
                from,
                SignalKind::WithdrawQuestion,
                json!({"question_id":"b","reason":" done "}),
            )
        };
        questions
            .apply(&event(
                "b",
                "qa",
                SignalKind::Ask,
                json!({"replaces":"a","reason":" revised "}),
            ))
            .unwrap();
        assert_eq!(questions.pending_ids().collect::<Vec<_>>(), ["b"]);
        assert_eq!(
            serde_json::to_value(&questions.by_id["a"].outcome).unwrap(),
            json!({"kind":"replaced","replacement":"b","reason":"revised"})
        );
        assert!(questions.apply(&withdraw("lead")).is_none());
        assert!(questions.apply(&withdraw("qa")).is_some());
        assert!(questions.apply(&withdraw("qa")).is_none());
        assert_eq!(questions.pending_ids().count(), 0);
    }

    #[test]
    fn signal_event_roundtrips_as_documented_envelope() {
        let json = serde_json::json!({
            "id": "01HG3K1YRG7RQ3N9ABCDEFGHJK",
            "ts": "2026-04-21T12:34:56.123Z",
            "crew_id": "01HGCREW",
            "mission_id": "01HGMSN",
            "kind": "signal",
            "from": "coder",
            "to": null,
            "type": "ask_lead",
            "payload": { "question": "?", "context": "..." }
        });

        let evt: Event = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(evt.kind, EventKind::Signal);
        assert_eq!(evt.signal_type.as_ref().unwrap().as_str(), "ask_lead");
        assert!(evt.recipients().is_empty());

        let back = serde_json::to_value(&evt).unwrap();
        assert_eq!(back, json);
    }

    #[test]
    fn signal_kinds_and_unknown_envelopes() {
        assert_eq!(SignalKind::ALL.len(), 15);
        for &kind in SignalKind::ALL {
            assert_eq!(SignalType::from(kind).kind(), Some(kind));
        }
        for name in [
            "mission_goal",
            "human_said",
            "ask_lead",
            "runner_status",
            "ask_human",
            "human_question",
            "human_response",
            "future",
        ] {
            let event: Event = serde_json::from_value(serde_json::json!({
                "id":"1", "ts": Utc::now(), "mission_id":"m", "kind":"signal", "from":"coder", "type":name
            })).unwrap();
            assert_eq!(event.signal_kind(), None);
            assert_eq!(event.signal_type.unwrap().as_str(), name);
        }
        assert!(!SignalType::new("runner_status").is_session_status());
        assert!(SignalType::new("session_status").is_session_status());
    }

    #[test]
    fn reserved_senders_and_answer_text() {
        for handle in ["", "human", "system", "router", "runner"] {
            assert!(is_reserved_signal_sender(handle));
        }
        assert!(!is_reserved_signal_sender("coder"));
        assert_eq!(format_respond_text("yes", None), "yes");
        assert_eq!(format_respond_text("yes", Some("  ")), "yes");
        assert_eq!(
            format_respond_text("yes", Some("  Friday  ")),
            "yes — Friday"
        );
    }

    #[test]
    fn message_event_omits_type_when_serialized() {
        let evt = Event {
            id: "01HGMSG".into(),
            ts: Utc::now(),
            crew_id: Some("c".into()),
            mission_id: "m".into(),
            kind: EventKind::Message,
            from: "lead".into(),
            to: Some("impl".into()).into(),
            signal_type: None,
            payload: serde_json::json!({ "text": "hi" }),
        };
        let v = serde_json::to_value(&evt).unwrap();
        assert!(v.get("type").is_none(), "messages must omit `type`");
        assert_eq!(v["to"], "impl");
    }
}

#[cfg(test)]
mod recipients_tests {
    use super::*;

    #[test]
    fn legacy_single_and_broadcast_lines_roundtrip_and_arrays_address_all_targets() {
        for value in [
            serde_json::json!(null),
            serde_json::json!("qa"),
            serde_json::json!(["qa", "coder"]),
        ] {
            let event_json = serde_json::json!({"id":"01HG3K1YRG7RQ3N9ABCDEFGHJK","ts":"2026-04-21T12:34:56.123Z","mission_id":"m","kind":"message","from":"reviewer","to":value,"payload":{"text":"hello"}});
            let event: Event = serde_json::from_value(event_json.clone()).unwrap();
            assert_eq!(serde_json::to_value(&event).unwrap(), event_json);
            assert!(event.addresses("qa"));
            assert!(!event.addresses("reviewer"));
            assert!(!event.addresses("human"));
            assert_eq!(
                event.addresses("coder"),
                value.is_null() || value.is_array()
            );
        }
        let legacy: Event = serde_json::from_value(serde_json::json!({"id":"old","ts":"2026-04-21T12:34:56Z","mission_id":"m","kind":"message","from":"qa","payload":{"text":"omitted to"}})).unwrap();
        assert!(legacy.addresses("coder"));
        let recipients: Recipients =
            serde_json::from_value(serde_json::json!(["qa", "qa"])).unwrap();
        assert_eq!(serde_json::to_value(recipients).unwrap(), "qa");
    }
}
