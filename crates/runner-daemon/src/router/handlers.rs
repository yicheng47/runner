use runner_core::model::{Event, EventDraft};

use super::{PendingAsk, Router};
use crate::error::Result;

pub(super) fn ask(router: &Router, event: &Event) {
    let mut state = router.state.lock().unwrap();
    if !state.active_askers.accepts(&event.from) {
        drop(state);
        router.warn(format!("ignoring ask from invalid sender @{}", event.from));
        return;
    }
    state
        .pending_asks
        .insert(event.id.clone(), PendingAsk::new(event));
}

pub(super) fn respond(router: &Router, event: &Event) {
    let Some(question_id) = event.payload["question_id"].as_str() else {
        router.warn("respond missing payload.question_id");
        return;
    };
    let Some(ask) = router.take_pending_ask(question_id) else {
        router.warn(format!(
            "respond references unknown question_id {question_id}"
        ));
        return;
    };
    if let Err(error) = append_answer(router, event, &ask) {
        router
            .state
            .lock()
            .unwrap()
            .pending_asks
            .insert(question_id.to_owned(), ask);
        router.warn(format!("respond message append failed: {error}"));
    }
}

pub(super) fn append_answer(router: &Router, event: &Event, ask: &PendingAsk) -> Result<()> {
    let prompt: String = ask.prompt.chars().take(80).collect();
    let choice = event.payload["choice"].as_str().unwrap_or_default();
    let answer = runner_core::model::format_respond_text(choice, event.payload["note"].as_str());
    let text = format!("Answer to \"{prompt}\": {answer}");
    let mut draft = EventDraft::message(
        router.crew_id.as_deref(),
        &router.mission_id,
        "human",
        Some(ask.asker.clone()),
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
