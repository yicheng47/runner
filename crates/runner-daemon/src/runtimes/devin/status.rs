use serde::Deserialize;

use crate::error::Result;
use crate::session::hook_feed::HookFeed;
use crate::session::state::agent::{AdapterFeedback, AgentEvent};

use super::hooks::EVENTS;

#[derive(Debug, Default, Deserialize)]
struct StatusReport {
    #[serde(default)]
    hook_event_name: String,
    session_id: Option<String>,
    prompt: Option<String>,
}

#[derive(Default)]
struct DevinParser {
    session_id: Option<String>,
    ended: bool,
}

impl DevinParser {
    fn same_session(&self, report: &StatusReport) -> bool {
        self.session_id.as_ref().is_none_or(|current| {
            report
                .session_id
                .as_ref()
                .is_none_or(|reported| current == reported)
        })
    }

    fn hook(&mut self, report: StatusReport) -> Option<AgentEvent> {
        if !EVENTS.contains(&report.hook_event_name.as_str()) {
            return None;
        }
        if report.hook_event_name == "SessionStart" {
            let next = report.session_id.filter(|id| !id.is_empty());
            let changed = next.as_ref().is_some_and(|next| {
                self.session_id
                    .as_ref()
                    .is_some_and(|current| current != next)
            });
            if let Some(id) = next {
                self.session_id = Some(id);
            }
            self.ended = false;
            return Some(AgentEvent::ProgramSessionStarted {
                conversation_changed: changed,
                compacted: false,
            });
        }
        if self.ended || !self.same_session(&report) {
            return None;
        }
        if self.session_id.is_none() {
            self.session_id = report.session_id.clone().filter(|id| !id.is_empty());
        }
        if report.hook_event_name == "UserPromptSubmit" {
            return Some(AgentEvent::ProgramTurnConfirmed {
                conversation_changed: false,
                prompt: report.prompt,
            });
        }
        if report.hook_event_name == "SessionEnd" {
            self.session_id = None;
            self.ended = true;
            return Some(AgentEvent::SessionEnded);
        }
        None
    }
}

pub(crate) struct DevinStatusWatcher {
    feed: HookFeed,
    parser: DevinParser,
}

impl DevinStatusWatcher {
    pub(crate) fn from_receiver(receiver: crate::session::hook_queue::HookReceiver) -> Self {
        Self {
            feed: HookFeed::from_receiver(receiver),
            parser: DevinParser::default(),
        }
    }
}

impl crate::session::hook_feed::HookWatcher for DevinStatusWatcher {
    fn drain_events(
        &mut self,
        _cancel: u8,
        emit: &mut dyn FnMut(AgentEvent) -> AdapterFeedback,
        session_start: &mut dyn FnMut(String),
    ) -> Result<()> {
        self.feed.drain(|report| {
            if let Ok(report) = serde_json::from_value::<StatusReport>(report) {
                if report.hook_event_name == "SessionStart" {
                    if let Some(id) = report.session_id.as_deref().filter(|id| !id.is_empty()) {
                        session_start(id.to_owned());
                    }
                }
                let hook = report.hook_event_name.clone();
                match self.parser.hook(report) {
                    Some(event) => {
                        emit(event);
                    }
                    None => log::debug!("dropped Devin hook {hook}"),
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::hook_feed::HookWatcher;
    use crate::session::hook_queue::TestHookRoute;

    #[test]
    fn captures_arbitrary_session_id_and_confirms_lifecycle() {
        let (hooks, receiver) = TestHookRoute::new(crate::model::Runtime::Devin, "current".into());
        let mut watcher = DevinStatusWatcher::from_receiver(receiver);
        hooks
            .admit_event(
                "SessionStart",
                serde_json::json!({"session_id":"devin-local-123"}),
            )
            .unwrap();
        hooks
            .admit_event(
                "UserPromptSubmit",
                serde_json::json!({"session_id":"devin-local-123","prompt_id":"p1","prompt":"hello"}),
            )
            .unwrap();
        hooks
            .admit_event(
                "SessionEnd",
                serde_json::json!({"session_id":"devin-local-123"}),
            )
            .unwrap();
        let mut keys = Vec::new();
        let mut events = Vec::new();
        watcher
            .drain_events(
                0,
                &mut |event| {
                    events.push(format!("{event:?}"));
                    Default::default()
                },
                &mut |key| keys.push(key),
            )
            .unwrap();
        assert_eq!(keys, ["devin-local-123"]);
        assert_eq!(events.len(), 3);
        assert!(events[0].starts_with("ProgramSessionStarted"));
        assert!(events[1].starts_with("ProgramTurnConfirmed"));
        assert_eq!(events[2], "SessionEnded");
    }

    #[test]
    fn session_end_clears_lifecycle_identity() {
        let (hooks, receiver) = TestHookRoute::new(crate::model::Runtime::Devin, "current".into());
        let mut watcher = DevinStatusWatcher::from_receiver(receiver);
        hooks
            .admit_event("SessionStart", serde_json::json!({"session_id":"one"}))
            .unwrap();
        hooks
            .admit_event("SessionEnd", serde_json::json!({"session_id":"one"}))
            .unwrap();
        hooks
            .admit_event(
                "UserPromptSubmit",
                serde_json::json!({"session_id":"one","prompt_id":"stale"}),
            )
            .unwrap();
        let mut events = 0;
        watcher
            .drain_events(
                0,
                &mut |_| {
                    events += 1;
                    Default::default()
                },
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(events, 2);
    }

    #[test]
    fn drops_reports_for_another_conversation() {
        let (hooks, receiver) = TestHookRoute::new(crate::model::Runtime::Devin, "current".into());
        let mut watcher = DevinStatusWatcher::from_receiver(receiver);
        hooks
            .admit_event("SessionStart", serde_json::json!({"session_id":"one"}))
            .unwrap();
        hooks
            .admit_event(
                "UserPromptSubmit",
                serde_json::json!({"session_id":"two","prompt_id":"p1","prompt":"wrong"}),
            )
            .unwrap();
        hooks
            .admit_event(
                "UserPromptSubmit",
                serde_json::json!({"session_id":"one","prompt_id":"p1","prompt":"right"}),
            )
            .unwrap();
        let mut events = 0;
        watcher
            .drain_events(
                0,
                &mut |_| {
                    events += 1;
                    Default::default()
                },
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(events, 2);
    }
}
