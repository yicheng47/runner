use runner_core::model::{Event, EventDraft};

use super::Router;
use crate::error::Result;

pub(super) fn append_answer(router: &Router, event: &Event, ask: &Event) -> Result<()> {
    let prompt: String = ask.payload["prompt"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(80)
        .collect();
    let choice = event.payload["choice"].as_str().unwrap_or_default();
    let answer = runner_core::model::format_respond_text(choice, event.payload["note"].as_str());
    let text = format!("Answer to \"{prompt}\": {answer}");
    let mut draft = EventDraft::message(
        router.crew_id.as_deref(),
        &router.mission_id,
        "human",
        Some(ask.from.clone()),
        text,
    );
    draft.payload["question_id"] = event.payload["question_id"].clone();
    draft.payload["source_event"] = event.id.clone().into();
    router.log.append(draft)?;
    Ok(())
}

pub(super) fn message_nudge(router: &Router, event: &Event) {
    let handles = {
        let state = router.state.lock().unwrap();
        state
            .session_by_handle
            .keys()
            .filter(|handle| event.addresses(handle))
            .cloned()
            .collect::<Vec<_>>()
    };
    router
        .state
        .lock()
        .unwrap()
        .changed_backlogs
        .extend(handles);
}
