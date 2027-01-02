use super::dispatch::{Dispatcher, Input};
use super::*;
use crate::model::{Role, Slot, SlotWithRole};
use chrono::Utc;
use runner_core::event_log::EventLog;
use runner_core::model::{EventDraft, SignalType};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

type InjectHook = Box<dyn FnMut(&str, &[u8]) + Send>;
type ResubmitHook = Box<dyn FnMut(&str) + Send>;

#[derive(Default)]
struct FakeState {
    readiness: HashMap<String, DeliveryReadiness>,
    reserved: HashMap<String, u64>,
    pushes: Vec<(String, Vec<u8>)>,
    blocked: Vec<Option<DeliveryHold>>,
    draft_action: Option<DraftAction>,
    fail_write: bool,
    busy: usize,
    input: String,
    sticky: bool,
    unknown: bool,
    moved: bool,
    unsent: bool,
    held: bool,
    revision: u64,
    turn_started: u64,
    prompted: bool,
    extra_rows: usize,
    on_reserve: Option<(Weak<Router>, InboxUpdate)>,
    confirmed: usize,
    rechecks: usize,
    recheck_releases: bool,
    clock: Option<Instant>,
    write_delay: Duration,
    fail_resubmit: bool,
    on_inject: Option<InjectHook>,
    on_resubmit: Option<ResubmitHook>,
}
#[derive(Default)]
struct Fake(Mutex<FakeState>);
impl StdinInjector for Fake {
    fn delivery_readiness(&self, session: &str) -> DeliveryReadiness {
        let state = self.0.lock().unwrap();
        let readiness = state
            .readiness
            .get(session)
            .copied()
            .unwrap_or(DeliveryReadiness::Ready { idle: true });
        if state.reserved.contains_key(session) {
            DeliveryReadiness::InFlight
        } else if state.unsent
            && matches!(
                readiness,
                DeliveryReadiness::Ready { .. } | DeliveryReadiness::Working
            )
        {
            DeliveryReadiness::Unsent
        } else {
            readiness
        }
    }
    fn reserve_delivery(&self, session: &str) -> Result<DeliveryReservation> {
        if matches!(
            self.delivery_readiness(session),
            DeliveryReadiness::Ready { .. } | DeliveryReadiness::Working
        ) {
            self.reserve(session);
            Ok(DeliveryReservation::Ready(1))
        } else {
            Ok(DeliveryReservation::Unavailable)
        }
    }
    fn inject_reserved(&self, session: &str, token: u64, bytes: &[u8]) -> Result<bool> {
        let mut hook = self.0.lock().unwrap().on_inject.take();
        if let Some(ref mut hook) = hook {
            hook(session, bytes);
        }
        let mut state = self.0.lock().unwrap();
        if hook.is_some() && state.on_inject.is_none() {
            state.on_inject = hook;
        }
        if state.reserved.get(session) != Some(&token) {
            return Ok(false);
        }
        if state.fail_write {
            return Ok(false);
        }
        state.pushes.push((session.into(), bytes.to_vec()));
        if bytes == b"\r" {
            if !state.sticky {
                state.input.clear();
            }
        } else {
            state.input = String::from_utf8_lossy(bytes).into_owned();
            let delay = state.write_delay;
            if let Some(clock) = state.clock.as_mut() {
                *clock += delay;
            }
        }
        Ok(true)
    }
    fn finish_delivery(&self, session: &str, _: u64) {
        self.0.lock().unwrap().reserved.remove(session);
    }
    fn delivery_snapshot(&self, _: &str) -> Option<DeliverySnapshot> {
        let state = self.0.lock().unwrap();
        Some(DeliverySnapshot {
            rows: if state.unknown {
                vec![]
            } else {
                let mut rows = vec!["output".into(), format!("› {}", state.input)];
                if state.moved {
                    rows.swap(0, 1);
                }
                rows.extend(std::iter::repeat_n(String::new(), state.extra_rows));
                rows
            },
            generation: 1,
            input_revision: (state.revision, 0, 0),
            turn_started: state.turn_started,
            prompted: state.prompted,
            runtime: "fake".into(),
            unsent: state.unsent || state.readiness.get("W") == Some(&DeliveryReadiness::Unsent),
            held: state.held,
        })
    }
    fn resubmit(
        &self,
        session: &str,
        snapshot: &DeliverySnapshot,
        probe: &runner_terminal::delivery_probe::InputProbe,
    ) -> Result<bool> {
        let mut hook = self.0.lock().unwrap().on_resubmit.take();
        if let Some(ref mut hook) = hook {
            hook(session);
        }
        let mut restore = self.0.lock().unwrap();
        if hook.is_some() && restore.on_resubmit.is_none() {
            restore.on_resubmit = hook;
        }
        let fail = restore.fail_resubmit;
        drop(restore);
        if fail {
            return Ok(false);
        }
        let current = self.delivery_snapshot(session).unwrap();
        if current.input_revision != snapshot.input_revision
            || (probe.state(&current.rows) != runner_terminal::delivery_probe::ProbeState::Present
                && !current.unsent)
        {
            return Ok(false);
        }
        let mut state = self.0.lock().unwrap();
        state.pushes.push((session.into(), b"\r".to_vec()));
        if !state.sticky {
            state.input.clear();
        }
        Ok(true)
    }
    fn synthesize_wake_busy(&self, _: &str, _: EventDraft) -> Result<()> {
        self.0.lock().unwrap().busy += 1;
        Ok(())
    }
    fn confirm_delivery(&self, _: &str, snapshot: &DeliverySnapshot) {
        let mut state = self.0.lock().unwrap();
        state.confirmed += 1;
        if snapshot.input_revision == (state.revision, 0, 0) {
            state.unsent = false;
        }
    }
    fn recheck_composer(&self, session: &str) {
        let mut state = self.0.lock().unwrap();
        state.rechecks += 1;
        if state.recheck_releases {
            state
                .readiness
                .insert(session.into(), DeliveryReadiness::Ready { idle: true });
        }
    }
    fn register_delivery_listener(&self, _: &str, _: Weak<dyn SessionDeliveryListener>) {}
    fn report_readiness(&self, session: &str) -> DeliveryReadiness {
        match self.delivery_readiness(session) {
            DeliveryReadiness::Working => DeliveryReadiness::Ready { idle: false },
            readiness => readiness,
        }
    }
    fn reserve_report(&self, session: &str) -> Result<Option<u64>> {
        if self.report_readiness(session) != (DeliveryReadiness::Ready { idle: true }) {
            return Ok(None);
        }
        self.0.lock().unwrap().reserved.insert(session.into(), 1);
        Ok(Some(1))
    }
    fn synthesize_report_busy(&self, _: &str) {
        self.0.lock().unwrap().busy += 1;
    }
    fn now(&self) -> Instant {
        self.0.lock().unwrap().clock.unwrap_or_else(Instant::now)
    }

    fn delivery_blocked(&self, _: &str, _: bool, hold: Option<DeliveryHold>) {
        self.0.lock().unwrap().blocked.push(hold);
    }

    fn draft_action(&self, _: &str, _: DeliveryPolicy) -> DraftAction {
        let state = self.0.lock().unwrap();
        state
            .draft_action
            .unwrap_or(DraftAction::Offer(DeliveryInput {
                generation: 1,
                ticket: 0,
                revision: state.revision,
                controller: 0,
            }))
    }

    fn reserve_now(
        &self,
        id: &str,
        policy: DeliveryPolicy,
        input: DeliveryInput,
    ) -> Option<(u64, bool)> {
        if self.delivery_readiness(id) != DeliveryReadiness::Drafting
            || self.draft_action(id, policy) != DraftAction::Offer(input)
        {
            return None;
        }
        self.reserve(id);
        Some((1, false))
    }
}

impl Fake {
    fn reserve(&self, session: &str) {
        let change = {
            let mut state = self.0.lock().unwrap();
            state.reserved.insert(session.into(), 1);
            state.on_reserve.take()
        };
        if let Some((router, update)) = change {
            let router = router.upgrade().unwrap();
            router.update_inbox(&update);
            router.backlogs_projected();
        }
    }

    fn action(&self) -> String {
        let DeliveryReason::InferredDraft { action } = self.hold().unwrap().reason else {
            panic!("expected an actionable draft")
        };
        action
    }

    fn hold(&self) -> Option<DeliveryHold> {
        self.0.lock().unwrap().blocked.last().cloned().flatten()
    }
}

struct Fixture {
    router: Arc<Router>,
    port: Arc<Fake>,
    dispatcher: Dispatcher,
    latest: u128,
    now: Instant,
    _dir: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let port = Arc::new(Fake::default());
        let now = Instant::now();
        let router = Router::new(
            "mission".into(),
            None,
            "crew".into(),
            &[
                slot_with_role("lead", true),
                slot_with_role("worker", false),
            ],
            None,
            Arc::new(EventLog::open(dir.path()).unwrap()),
            port.clone(),
        )
        .unwrap();
        router.register_sessions(&[("lead".into(), "L".into()), ("worker".into(), "W".into())]);
        port.0.lock().unwrap().clock = Some(now);
        Self {
            router,
            port,
            dispatcher: Dispatcher::new(now),
            latest: 0,
            now,
            _dir: dir,
        }
    }
    fn tick(&mut self, input: Option<Input>) -> Option<Instant> {
        self.dispatcher.advance(&self.router, input, self.now)
    }
    fn backlog(&mut self, count: usize) {
        self.backlog_for("worker", count);
    }
    fn backlog_for(&mut self, handle: &str, count: usize) {
        self.latest += u128::from(count > 0);
        self.router.state.lock().unwrap().backlogs.insert(
            handle.into(),
            Backlog {
                unread: count,
                last_id: ulid::Ulid::from(self.latest).to_string(),
            },
        );
        self.tick(Some(Input::Backlog {
            handle: handle.into(),
            initial_backlog: false,
        }));
    }
    fn project_backlog(&mut self, count: usize) {
        self.latest += u128::from(count > 0);
        self.stage("worker", self.latest, count);
        self.router.backlogs_projected();
    }
    fn inbox_update(handle: &str, last: u128, unread_count: usize) -> InboxUpdate {
        InboxUpdate {
            mission_id: "mission".into(),
            role_handle: handle.into(),
            last_id: Some(ulid::Ulid::from(last).to_string()),
            watermark: None,
            unread_count,
        }
    }
    fn stage(&self, handle: &str, last: u128, count: usize) {
        self.router
            .update_inbox(&Self::inbox_update(handle, last, count));
    }
    fn change_on_reserve(&self, last: u128, count: usize) {
        self.port.0.lock().unwrap().on_reserve = Some((
            Arc::downgrade(&self.router),
            Self::inbox_update("worker", last, count),
        ));
    }
    fn read_through(&self, handle: &str, id: u128, unread_count: usize) {
        self.router.update_watermark(&WatermarkUpdate {
            mission_id: "mission".into(),
            role_handle: handle.into(),
            watermark: ulid::Ulid::from(id).to_string(),
            unread_count,
        });
    }
    fn caught_up(&mut self) {
        self.router.backlogs_projected();
        self.router.dispatch_at(&mut self.dispatcher, self.now);
    }
    fn assert_through(&self, handle: &str, id: Option<u128>) {
        assert_eq!(
            self.dispatcher.notified_through(handle),
            id.map(|n| ulid::Ulid::from(n).to_string()).as_deref()
        );
    }
    fn session(&mut self, event: SessionDeliveryEvent) {
        self.tick(Some(Input::Session {
            session_id: "W".into(),
            event,
        }));
    }
    fn after(&mut self, duration: Duration) {
        self.now += duration;
        self.port.0.lock().unwrap().clock = Some(self.now);
        self.tick(None);
    }
    fn readiness(&self, readiness: DeliveryReadiness) {
        self.port
            .0
            .lock()
            .unwrap()
            .readiness
            .insert("W".into(), readiness);
    }
    fn notices(&self) -> usize {
        self.writes()
            .iter()
            .filter(|text| text.as_str() != "\r")
            .count()
    }
    fn warnings(&self) -> Vec<String> {
        self.router
            .log
            .read_from(0)
            .unwrap()
            .into_iter()
            .filter(|entry| {
                entry.event.signal_type.as_ref().map(SignalType::as_str) == Some("mission_warning")
            })
            .map(|entry| entry.event.payload["message"].as_str().unwrap().to_owned())
            .collect()
    }
    fn click(&mut self, action: &str) {
        self.tick(Some(Input::DeliverNow {
            session_id: "W".into(),
            action: action.into(),
        }));
    }

    fn block_reason(&self) -> Option<DeliveryReason> {
        Some(self.port.hold()?.reason)
    }
    fn writes(&self) -> Vec<String> {
        self.port
            .0
            .lock()
            .unwrap()
            .pushes
            .iter()
            .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
            .collect()
    }
    fn route(&self, draft: EventDraft) -> runner_core::model::Event {
        let event = self.router.log.append(draft).unwrap();
        let offset = self
            .router
            .log
            .read_from(0)
            .unwrap()
            .last()
            .unwrap()
            .next_offset;
        self.router.handle_event(&event, offset);
        event
    }
    fn signal(
        &self,
        from: &str,
        ty: &str,
        payload: serde_json::Value,
    ) -> runner_core::model::Event {
        self.route(EventDraft::signal(
            None,
            "mission",
            from,
            SignalType::new(ty),
            payload,
        ))
    }
}

fn role(handle: &str, runtime: &str) -> Role {
    Role {
        id: format!("rid-{handle}"),
        handle: handle.into(),
        display_name: handle.to_uppercase(),
        runtime: runtime.into(),
        command: "/bin/sh".into(),
        args: vec![],
        working_dir: None,
        system_prompt: Some(format!("brief for {handle}")),
        env: HashMap::new(),
        model: None,
        effort: None,
        codex_speed: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

fn slot_with_role(handle: &str, lead: bool) -> SlotWithRole {
    let role = role(handle, "claude-code");
    SlotWithRole {
        slot: Slot {
            id: format!("slot-{handle}"),
            crew_id: "crew-1".into(),
            role_id: role.id.clone(),
            slot_handle: handle.into(),
            position: 0,
            lead,
            runtime_override: None,
            model_override: None,
            effort_override: None,
            codex_speed_override: None,
            added_at: Utc::now(),
        },
        role,
    }
}

#[test]
fn attempts_use_current_backlog_and_submit_at_the_deadline() {
    let mut f = Fixture::new();
    f.backlog(1);
    assert_eq!(f.writes().len(), 1);
    f.backlog(3);
    f.after(SUBMIT_DELAY - Duration::from_millis(1));
    assert_eq!(f.writes().len(), 1);
    f.after(Duration::from_millis(1));
    assert_eq!(f.writes()[1], "\r");
    f.after(dispatch::CONFIRM_WINDOW);
    f.after(SUBMIT_DELAY);
    assert!(f.writes()[2].contains("3 new messages"));
}

#[test]
fn the_enter_delay_starts_when_the_notice_write_returns() {
    let mut f = Fixture::new();
    let write = Duration::from_millis(250);
    f.port.0.lock().unwrap().write_delay = write;
    f.backlog(1);
    assert_eq!(f.writes().len(), 1);
    f.after(write + SUBMIT_DELAY - Duration::from_millis(1));
    assert_eq!(f.writes().len(), 1);
    f.after(Duration::from_millis(1));
    assert_eq!(f.writes()[1], "\r");
}

#[test]
fn new_messages_wait_for_the_working_members_idle_transition() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Ready { idle: false });
    f.backlog(1);
    f.after(Duration::from_secs(10 * 60));
    assert!(f.writes().is_empty());
    f.backlog(2);
    assert!(f.writes().is_empty());
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(f.notices(), 1);
    assert!(f.writes()[0].contains("2 new messages"));
    f.after(SUBMIT_DELAY);
    assert_eq!(f.writes()[1], "\r");
}

#[test]
fn a_working_members_wait_is_a_logged_hold_that_never_warns() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Ready { idle: false });
    assert_eq!(f.dispatcher.hold_reason("worker"), None);
    f.backlog(1);
    assert_eq!(
        f.dispatcher.hold_reason("worker"),
        Some(DeliveryReadiness::Ready { idle: false })
    );
    f.after(Duration::from_secs(10 * 60));
    f.after(Duration::from_secs(10 * 60));
    assert!(f.writes().is_empty());
    assert!(
        f.warnings().is_empty(),
        "a long turn is not a stall: {:?}",
        f.warnings()
    );
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(f.notices(), 1);
    assert_eq!(f.dispatcher.hold_reason("worker"), None);
}

#[test]
fn a_busy_nothing_confirms_warns_once_after_the_backoff_and_delivers_on_release() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Unconfirmed);
    f.backlog(1);
    assert_eq!(
        f.dispatcher.hold_reason("worker"),
        Some(DeliveryReadiness::Unconfirmed)
    );
    f.after(Duration::from_secs(119));
    assert!(f.warnings().is_empty());
    f.after(Duration::from_secs(1));
    f.after(Duration::from_secs(300));
    assert_eq!(
        f.warnings(),
        ["delivery to @worker is held: it shows busy but its agent has not reported a turn"]
    );
    assert!(f.writes().is_empty());
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(f.notices(), 1);
    assert_eq!(f.warnings().len(), 1);
    assert_eq!(f.dispatcher.hold_reason("worker"), None);
}

#[test]
fn a_busy_that_the_agent_confirms_in_time_does_not_warn() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Unconfirmed);
    f.backlog(1);
    f.after(Duration::from_secs(100));
    f.readiness(DeliveryReadiness::Ready { idle: false });
    f.backlog(1);
    f.after(Duration::from_secs(10 * 60));
    assert!(f.warnings().is_empty(), "{:?}", f.warnings());
    assert_eq!(
        f.dispatcher.hold_reason("worker"),
        Some(DeliveryReadiness::Ready { idle: false })
    );
}

#[test]
fn a_working_mid_turn_member_gets_each_new_message_at_once_but_no_redelivery() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Working);
    f.backlog(1);
    assert_eq!(f.notices(), 1);
    assert!(f.writes()[0].contains("1 new messages"));
    f.after(SUBMIT_DELAY);
    assert_eq!(f.writes()[1], "\r");
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.port.0.lock().unwrap().busy, 1);
    f.after(Duration::from_secs(10 * 60));
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(
        f.writes().len(),
        2,
        "an unread backlog is not retyped mid-turn"
    );
    assert_eq!(f.dispatcher.hold_reason("worker"), None);
    assert!(f.warnings().is_empty(), "{:?}", f.warnings());
    f.backlog(2);
    assert_eq!(f.notices(), 2);
    assert!(f.writes().last().unwrap().contains("2 new messages"));
}

#[test]
fn confirmation_and_unsent_detection_hold_for_a_working_target() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Working);
    f.backlog(1);
    f.after(SUBMIT_DELAY);
    assert_eq!(f.port.0.lock().unwrap().busy, 0);
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(
        f.port.0.lock().unwrap().busy,
        1,
        "a cleared composer confirms the notice"
    );

    let mut f = Fixture::new();
    f.port.0.lock().unwrap().sticky = true;
    f.readiness(DeliveryReadiness::Working);
    f.backlog(1);
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.writes().len(), 3, "one more Enter for an ignored one");
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));
    assert_eq!(f.port.0.lock().unwrap().busy, 0);
    f.backlog(2);
    f.after(Duration::from_secs(10 * 60));
    assert_eq!(f.notices(), 1, "a leftover notice is never retyped over");
    assert!(f.warnings().is_empty(), "a mid-turn retry is not a stall");
}

#[test]
fn an_unverified_mid_turn_notice_is_resubmitted_at_idle_without_stacking_text() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Working);
    f.port.0.lock().unwrap().sticky = true;
    f.backlog(1);
    f.after(SUBMIT_DELAY);
    f.port.0.lock().unwrap().unknown = true;
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(
        f.writes().len(),
        2,
        "unknown input gets no immediate extra Enter"
    );
    f.port.0.lock().unwrap().unknown = false;
    f.readiness(DeliveryReadiness::Unsent);
    f.backlog(2);
    f.after(Duration::from_secs(60));
    assert_eq!(f.writes().len(), 2, "the leftover holds the new message");
    f.port.0.lock().unwrap().sticky = false;
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(f.writes()[2..], ["\r"]);
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.port.0.lock().unwrap().confirmed, 1);
    assert_eq!(f.notices(), 1);
    assert_eq!(f.block_reason(), None);
    assert!(f.warnings().is_empty());
}

#[test]
fn a_mid_turn_leftover_starts_its_warning_backoff_only_at_the_next_idle() {
    for event in [
        SessionDeliveryEvent::Idle,
        SessionDeliveryEvent::SilenceIdle,
    ] {
        let mut f = Fixture::new();
        f.readiness(DeliveryReadiness::Working);
        f.port.0.lock().unwrap().sticky = true;
        f.backlog(1);
        f.after(SUBMIT_DELAY);
        f.after(dispatch::CONFIRM_WINDOW);
        f.after(dispatch::CONFIRM_WINDOW);
        f.readiness(DeliveryReadiness::Unsent);
        // Cursor input prevents resubmission but leaves ownership of the notice intact.
        f.port.0.lock().unwrap().revision += 1;
        f.backlog(2);
        for _ in 0..3 {
            f.after(Duration::from_secs(10 * 60));
            assert!(f.warnings().is_empty(), "{event:?}");
        }
        assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));
        assert_eq!(f.notices(), 1);
        f.session(event);
        f.after(Duration::from_secs(119));
        assert!(f.warnings().is_empty(), "{event:?}");
        f.after(Duration::from_secs(1));
        assert_eq!(
            f.warnings(),
            ["delivery to @worker is held: its inbox notice is still unsubmitted in its terminal"],
            "{event:?}"
        );
        f.session(event);
        f.after(Duration::from_secs(300));
        assert_eq!(f.warnings().len(), 1, "{event:?}: warn once per hold");
    }
}

#[test]
fn unread_mail_after_an_unverified_mid_turn_attempt_gets_confirmed_idle_delivery() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Working);
    f.backlog(1);
    f.after(SUBMIT_DELAY);
    f.port.0.lock().unwrap().unknown = true;
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.port.0.lock().unwrap().confirmed, 0);
    f.after(Duration::from_secs(120));
    assert_eq!(
        f.notices(),
        1,
        "an old backlog is not retyped while working"
    );
    f.port.0.lock().unwrap().unknown = false;
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(f.notices(), 2);
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.port.0.lock().unwrap().confirmed, 1);
    assert!(f.warnings().is_empty());
}

#[test]
fn cursor_input_keeps_a_seen_notice_paused_past_the_draft_cap_without_enter() {
    let mut f = Fixture::new();
    leave_unsent_notice(&mut f, Leftover::UnsubmittedThenMoved);
    let writes = f.writes();
    f.port.0.lock().unwrap().revision += 1;
    f.backlog(2);
    f.after(Duration::from_secs(11 * 60));
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(f.writes(), writes);
    assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));
}

#[test]
fn an_ack_cancels_a_held_notification() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Drafting);
    f.backlog(2);
    f.backlog(0);
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::InputCleared);
    f.after(Duration::from_secs(120));
    assert!(f.writes().is_empty());
}

#[test]
fn all_readiness_holds_release_on_the_matching_session_event() {
    for (readiness, event) in [
        (DeliveryReadiness::Pending, SessionDeliveryEvent::Respawned),
        (
            DeliveryReadiness::Starting,
            SessionDeliveryEvent::StartupReady,
        ),
        (
            DeliveryReadiness::Drafting,
            SessionDeliveryEvent::InputCleared,
        ),
        (
            DeliveryReadiness::RecentlyTyping(Duration::from_secs(2)),
            SessionDeliveryEvent::InputCleared,
        ),
        (
            DeliveryReadiness::NeedsYou,
            SessionDeliveryEvent::InputCleared,
        ),
        (
            DeliveryReadiness::InFlight,
            SessionDeliveryEvent::DeliveryFinished,
        ),
        (
            DeliveryReadiness::Unavailable,
            SessionDeliveryEvent::Respawned,
        ),
    ] {
        let mut f = Fixture::new();
        f.readiness(readiness);
        f.backlog(1);
        assert!(f.writes().is_empty(), "{readiness:?}");
        f.readiness(DeliveryReadiness::Ready { idle: true });
        f.session(event);
        f.after(Duration::from_secs(2));
        assert_eq!(
            f.writes()
                .iter()
                .filter(|text| text.as_str() != "\r")
                .count(),
            1,
            "{readiness:?}"
        );
    }
}

#[test]
fn deliver_now_attempts_one_inbox_notice_without_acknowledging_the_backlog() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Drafting);
    f.backlog(2);
    assert_eq!(f.port.hold().unwrap().count, 2);
    let action = f.port.action();
    f.click(&action);
    f.click(&action);
    let line = "[inbox] 2 new messages — run `runner msg read` to view.";
    assert_eq!(f.writes(), [line]);
    assert!(f.port.hold().is_none());
    f.after(SUBMIT_DELAY);
    assert_eq!(f.writes(), [line, "\r"]);
    assert_eq!(f.router.state.lock().unwrap().backlogs["worker"].unread, 2);
    assert_eq!(f.port.0.lock().unwrap().confirmed, 0);
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.port.0.lock().unwrap().confirmed, 1);
    f.after(SUBMIT_DELAY);
    f.backlog(3);
    assert_ne!(f.port.action(), action);
    f.click(&action);
    assert_eq!(f.writes(), [line, "\r"]);
}

#[test]
fn deliver_now_rechecks_a_refused_click_when_typing_grace_ends() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Drafting);
    f.backlog(1);
    let action = f.port.action();
    let delay = Duration::from_millis(320);
    f.readiness(DeliveryReadiness::RecentlyTyping(delay));
    let deadline = f.tick(Some(Input::DeliverNow {
        session_id: "W".into(),
        action,
    }));
    assert_eq!(deadline, Some(f.now + delay));
    assert!(f.port.hold().is_none());
    f.readiness(DeliveryReadiness::Drafting);
    f.after(delay);
    assert!(f.port.hold().is_some());
    assert!(f.writes().is_empty());
}

#[test]
fn a_prompt_after_reading_the_inbox_keeps_only_the_unsubmitted_warning() {
    let mut f = Fixture::new();
    leave_unsent_notice(&mut f, Leftover::Unsubmitted);
    f.readiness(DeliveryReadiness::NeedsYou);
    f.backlog(0);
    assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));
    assert_eq!(f.port.hold().unwrap().count, 0);
    f.backlog(1);
    assert_eq!(f.block_reason(), Some(DeliveryReason::NeedsYou));
}

#[test]
fn deliver_now_rejects_a_replaced_projected_or_acknowledged_inbox_and_new_input() {
    for race in [
        "replaced",
        "replaced_on_reserve",
        "projecting",
        "ack",
        "input",
        "failed",
        "prompt",
        "native",
    ] {
        let mut f = Fixture::new();
        f.readiness(DeliveryReadiness::Drafting);
        f.backlog(1);
        let action = f.port.action();
        match race {
            "replaced" => {
                f.project_backlog(0);
                f.project_backlog(1);
            }
            "projecting" => f.router.update_inbox(&InboxUpdate {
                mission_id: "mission".into(),
                role_handle: "worker".into(),
                unread_count: 0,
                last_id: None,
                watermark: None,
            }),
            "replaced_on_reserve" => f.change_on_reserve(2, 1),
            "ack" => f.change_on_reserve(1, 0),
            "input" => f.port.0.lock().unwrap().revision += 1,
            "failed" => f.port.0.lock().unwrap().fail_write = true,
            "prompt" => f.readiness(DeliveryReadiness::NeedsYou),
            "native" => f.port.0.lock().unwrap().draft_action = Some(DraftAction::Native),
            _ => unreachable!(),
        }
        f.click(&action);
        f.port.0.lock().unwrap().fail_write = false;
        f.after(Duration::from_secs(40));
        f.click(&action);
        assert!(f.writes().is_empty(), "{race}");
        assert!(f.port.0.lock().unwrap().reserved.is_empty(), "{race}");
    }
}

#[test]
fn input_clear_grace_is_rechecked_when_the_person_types_again() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Drafting);
    f.backlog(1);
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::InputCleared);
    f.after(Duration::from_millis(499));
    assert!(f.writes().is_empty());
    f.readiness(DeliveryReadiness::Drafting);
    f.after(Duration::from_millis(1));
    assert!(f.writes().is_empty());
    assert!(f.port.hold().is_some());
}

#[test]
fn confirmed_unread_mail_stays_quiet_for_a_day_until_a_new_message_arrives() {
    for readiness in [
        DeliveryReadiness::Ready { idle: true },
        DeliveryReadiness::Working,
        DeliveryReadiness::Drafting,
    ] {
        let mut f = Fixture::new();
        f.readiness(readiness);
        f.backlog(1);
        if readiness == DeliveryReadiness::Drafting {
            f.click(&f.port.action());
        }
        f.after(SUBMIT_DELAY);
        f.after(dispatch::CONFIRM_WINDOW);
        f.assert_through("worker", Some(1));
        f.readiness(DeliveryReadiness::Ready { idle: true });
        for _ in 0..24 * 60 * 2 {
            f.after(Duration::from_secs(30));
            f.session(SessionDeliveryEvent::Idle);
        }
        f.readiness(DeliveryReadiness::Drafting);
        f.after(Duration::from_secs(120));
        f.after(Duration::from_secs(120));
        assert_eq!(f.notices(), 1);
        assert_eq!(f.writes()[1..], ["\r"]);
        assert_eq!(f.port.0.lock().unwrap().busy, 1);
        assert_eq!(f.router.state.lock().unwrap().backlogs["worker"].unread, 1);
        assert_eq!(f.dispatcher.hold_reason("worker"), None);
        assert_eq!(f.port.hold(), None);
        assert!(f.warnings().is_empty());

        f.readiness(DeliveryReadiness::Ready { idle: true });
        f.backlog(2);
        f.after(SUBMIT_DELAY);
        f.after(dispatch::CONFIRM_WINDOW);
        f.after(Duration::from_secs(120));
        assert!(f.writes()[2].contains("2 new messages"));
        assert_eq!(f.writes()[3..], ["\r"]);
        f.assert_through("worker", Some(2));
    }
}

#[test]
fn confirming_a_covers_only_a_even_if_b_arrived_before_confirmation() {
    for read_b in [false, true] {
        let mut f = Fixture::new();
        f.backlog(1);
        f.after(SUBMIT_DELAY);
        f.backlog(2);
        if read_b {
            f.read_through("worker", 2, 0);
            f.caught_up();
        }
        f.after(dispatch::CONFIRM_WINDOW);
        f.assert_through("worker", Some(1));
        assert_eq!(f.writes().len(), 2);
        f.after(SUBMIT_DELAY);
        if !read_b {
            assert!(f.writes()[2].contains("2 new messages"));
            f.after(SUBMIT_DELAY);
            f.after(dispatch::CONFIRM_WINDOW);
            f.assert_through("worker", Some(2));
            f.read_through("worker", 1, 1);
            f.caught_up();
            let state = f.router.state.lock().unwrap();
            assert_eq!(state.backlogs["worker"].unread, 1);
            assert_eq!(
                state.backlogs["worker"].last_id,
                ulid::Ulid::from(2u128).to_string()
            );
        }
        f.after(Duration::from_secs(300));
        f.session(SessionDeliveryEvent::Idle);
        let expected = if read_b { 1 } else { 2 };
        assert_eq!(f.notices(), expected);
        assert_eq!(f.writes().len(), expected * 2);
        assert_eq!(f.port.0.lock().unwrap().busy, expected);
    }
}

#[test]
fn a_batch_can_replace_a_with_b_at_the_same_count_in_either_order() {
    for read_first in [true, false] {
        let mut f = Fixture::new();
        f.backlog(1);
        f.after(SUBMIT_DELAY);
        f.after(dispatch::CONFIRM_WINDOW);
        f.after(SUBMIT_DELAY);
        if read_first {
            f.read_through("worker", 1, 0);
            f.stage("worker", 2, 1);
        } else {
            f.stage("worker", 2, 2);
            f.read_through("worker", 1, 1);
        }
        f.after(Duration::from_secs(120));
        assert_eq!(f.writes().len(), 2);
        f.caught_up();
        assert!(f.writes()[2].contains("1 new messages"));
        f.after(SUBMIT_DELAY);
        f.after(dispatch::CONFIRM_WINDOW);
        f.assert_through("worker", Some(2));
        f.after(Duration::from_secs(120));
        assert_eq!(f.writes()[3..], ["\r"]);
    }
}

#[test]
fn a_broadcast_has_independent_read_and_notification_progress() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Drafting);
    f.stage("worker", 1, 1);
    f.stage("lead", 1, 1);
    f.caught_up();
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    f.assert_through("lead", Some(1));
    f.assert_through("worker", None);
    f.read_through("lead", 1, 0);
    f.caught_up();
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::Idle);
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    f.after(Duration::from_secs(300));
    f.assert_through("worker", Some(1));
    let state = f.router.state.lock().unwrap();
    assert_eq!(state.backlogs["lead"].unread, 0);
    assert_eq!(state.backlogs["worker"].unread, 1);
    let port = f.port.0.lock().unwrap();
    assert_eq!(
        port.pushes
            .iter()
            .map(|(session, _)| session.as_str())
            .collect::<Vec<_>>(),
        ["L", "L", "W", "W"]
    );
    assert_eq!(port.confirmed, 2);
}

#[test]
fn a_failed_notice_write_leaves_the_batch_due() {
    let mut f = Fixture::new();
    f.port.0.lock().unwrap().fail_write = true;
    f.backlog(1);
    f.assert_through("worker", None);
    assert!(f.writes().is_empty());
    f.port.0.lock().unwrap().fail_write = false;
    f.after(Duration::from_secs(30));
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    f.assert_through("worker", Some(1));
    f.after(Duration::from_secs(120));
    assert_eq!(f.writes()[1..], ["\r"]);
}

#[test]
fn clearing_a_notice_after_a_failed_enter_is_not_confirmation() {
    let mut f = Fixture::new();
    f.backlog(1);
    f.port.0.lock().unwrap().fail_write = true;
    f.after(SUBMIT_DELAY);
    {
        let mut state = f.port.0.lock().unwrap();
        state.fail_write = false;
        state.input.clear();
    }
    f.after(dispatch::CONFIRM_WINDOW);
    f.assert_through("worker", None);
    assert_eq!(f.port.0.lock().unwrap().busy, 0);
    f.after(Duration::from_secs(120));
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    f.assert_through("worker", Some(1));
    assert_eq!(f.notices(), 2);
    assert_eq!(f.writes()[2..], ["\r"]);
}

#[test]
fn a_late_prompt_after_a_clear_credits_the_original_notice_before_retry() {
    for prompted in [true, false] {
        let mut f = Fixture::new();
        f.backlog(1);
        f.after(SUBMIT_DELAY);
        f.port.0.lock().unwrap().revision += 1;
        f.after(dispatch::CONFIRM_WINDOW);
        f.assert_through("worker", None);
        assert_eq!(f.port.hold(), None);
        {
            let mut state = f.port.0.lock().unwrap();
            state.turn_started += 1;
            state.prompted = prompted;
        }
        f.after(Duration::from_secs(120));
        f.session(SessionDeliveryEvent::Idle);
        f.assert_through("worker", prompted.then_some(1));
        assert_eq!(f.writes().len(), if prompted { 2 } else { 3 });
    }
}

#[test]
fn a_read_before_the_guarded_retry_leaves_the_line_but_stops_enter() {
    let mut f = Fixture::new();
    f.port.0.lock().unwrap().sticky = true;
    f.backlog(1);
    f.after(SUBMIT_DELAY);
    f.read_through("worker", 1, 0);
    f.caught_up();
    f.after(dispatch::CONFIRM_WINDOW);
    f.after(Duration::from_secs(120));
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(f.writes()[1..], ["\r"]);
    assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));
    assert_eq!(f.port.hold().unwrap().count, 0);
    assert!(f.warnings().is_empty());
    f.assert_through("worker", None);
}

#[test]
fn only_a_new_process_gets_a_fresh_notice_for_confirmed_unread_mail() {
    for replace_session in [false, true] {
        let mut f = Fixture::new();
        f.backlog(1);
        f.after(SUBMIT_DELAY);
        f.after(dispatch::CONFIRM_WINDOW);
        f.router.register_sessions(&[("worker".into(), "W".into())]);
        f.router.dispatch_at(&mut f.dispatcher, f.now);
        f.after(Duration::from_secs(120));
        f.assert_through("worker", Some(1));
        assert_eq!(f.writes().len(), 2);

        if replace_session {
            f.router
                .register_sessions(&[("worker".into(), "W2".into())]);
            f.router.dispatch_at(&mut f.dispatcher, f.now);
        } else {
            f.readiness(DeliveryReadiness::Unavailable);
            f.session(SessionDeliveryEvent::Exited);
            f.assert_through("worker", None);
            f.readiness(DeliveryReadiness::Ready { idle: true });
            f.session(SessionDeliveryEvent::Respawned);
        }
        f.assert_through("worker", None);
        f.after(SUBMIT_DELAY);
        f.after(dispatch::CONFIRM_WINDOW);
        f.assert_through("worker", Some(1));
        f.after(Duration::from_secs(300));
        assert_eq!(f.notices(), 2);
        assert_eq!(f.writes().len(), 4);
        assert_eq!(f.port.0.lock().unwrap().confirmed, 2);
    }
}

#[test]
fn a_late_prompt_from_an_exited_process_cannot_cover_its_replacements_mail() {
    let mut f = Fixture::new();
    f.backlog(1);
    f.after(SUBMIT_DELAY);
    f.readiness(DeliveryReadiness::Unavailable);
    f.session(SessionDeliveryEvent::Exited);
    {
        let mut state = f.port.0.lock().unwrap();
        state.turn_started += 1;
        state.prompted = true;
    }
    f.after(dispatch::CONFIRM_WINDOW);
    f.assert_through("worker", None);
    assert_eq!(f.port.0.lock().unwrap().busy, 0);
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::Respawned);
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    f.assert_through("worker", Some(1));
    assert_eq!(f.writes().len(), 4);
    assert_eq!(f.port.0.lock().unwrap().busy, 1);
}

#[test]
fn unverified_redelivery_is_idle_only_and_obeys_backoff_even_on_idle_events() {
    let mut f = Fixture::new();
    f.backlog(1);
    f.after(SUBMIT_DELAY);
    f.port.0.lock().unwrap().unknown = true;
    f.after(dispatch::CONFIRM_WINDOW);
    f.assert_through("worker", None);
    f.after(SUBMIT_DELAY);
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(f.writes().len(), 2);
    f.readiness(DeliveryReadiness::Ready { idle: false });
    f.after(Duration::from_secs(120));
    assert_eq!(f.writes().len(), 2);
    f.port.0.lock().unwrap().unknown = false;
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(f.writes().len(), 3);
    f.after(SUBMIT_DELAY);
    f.session(SessionDeliveryEvent::Idle);
    f.after(dispatch::CONFIRM_WINDOW);
    f.assert_through("worker", Some(1));
    assert_eq!(f.writes().len(), 4);
}

#[test]
fn exit_keeps_backlog_and_respawn_attempts_again_and_removal_clears_backoff() {
    let mut f = Fixture::new();
    f.backlog(1);
    f.readiness(DeliveryReadiness::Unavailable);
    f.session(SessionDeliveryEvent::Exited);
    assert_eq!(f.router.state.lock().unwrap().backlogs["worker"].unread, 1);
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::Respawned);
    assert_eq!(f.writes().len(), 2);
    f.router.remove_roster_member("worker");
    f.tick(Some(Input::RosterChanged));
    assert!(f.port.0.lock().unwrap().reserved.is_empty());
}

#[test]
fn a_stopped_subscriber_does_not_repeat_its_queued_warning_on_remount() {
    for project_backlog_later in [false, true] {
        let mut f = Fixture::new();
        f.readiness(DeliveryReadiness::Unavailable);
        f.router
            .log
            .append(EventDraft::message(
                None,
                "mission",
                "human",
                Some("worker".into()),
                "historical message",
            ))
            .unwrap();
        f.router
            .warn("delivery to @worker queued until the session resumes");
        let before = f.router.log.read_from(0).unwrap();
        f.router.reconstruct_from_log().unwrap();
        if project_backlog_later {
            f.tick(Some(Input::RosterChanged));
        }
        f.project_backlog(1);
        f.tick(Some(Input::RosterChanged));
        f.router.dispatch_at(&mut f.dispatcher, f.now);
        f.after(Duration::from_secs(120));
        assert_eq!(f.router.log.read_from(0).unwrap().len(), before.len());
        assert!(f.writes().is_empty());

        f.route(EventDraft::message(
            None,
            "mission",
            "human",
            Some("worker".into()),
            "another message while stopped",
        ));
        f.project_backlog(2);
        f.router.dispatch_at(&mut f.dispatcher, f.now);
        assert_eq!(f.router.log.read_from(0).unwrap().len(), before.len() + 1);

        f.readiness(DeliveryReadiness::Pending);
        f.session(SessionDeliveryEvent::Respawned);
        f.readiness(DeliveryReadiness::Ready { idle: true });
        f.session(SessionDeliveryEvent::StartupReady);
        assert_eq!(f.router.log.read_from(0).unwrap().len(), before.len() + 1);
        assert_eq!(f.writes().len(), 1);
    }
}

#[test]
fn a_stopped_subscriber_mounted_empty_warns_when_its_first_message_arrives() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Unavailable);
    f.router.reconstruct_from_log().unwrap();
    f.project_backlog(0);
    f.tick(Some(Input::RosterChanged));
    assert!(f.router.log.read_from(0).unwrap().is_empty());

    f.route(EventDraft::message(
        None,
        "mission",
        "human",
        Some("worker".into()),
        "first message after restart",
    ));
    f.project_backlog(1);
    f.router.dispatch_at(&mut f.dispatcher, f.now);
    f.route(EventDraft::message(
        None,
        "mission",
        "human",
        Some("worker".into()),
        "second message after restart",
    ));
    f.project_backlog(2);
    f.router.dispatch_at(&mut f.dispatcher, f.now);
    f.after(Duration::from_secs(120));
    let entries = f.router.log.read_from(0).unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(
        entries[1]
            .event
            .signal_type
            .as_ref()
            .map(SignalType::as_str),
        Some("mission_warning")
    );
    assert_eq!(
        entries[1].event.payload["message"],
        "delivery to @worker queued until the session resumes"
    );
    assert!(f.writes().is_empty());
}

#[test]
fn an_exit_with_a_backlog_warns_once_per_stop_on_a_live_router() {
    let mut f = Fixture::new();
    f.backlog(1);
    for expected in [1, 2] {
        f.readiness(DeliveryReadiness::Unavailable);
        f.session(SessionDeliveryEvent::Exited);
        f.backlog(2);
        f.after(Duration::from_secs(120));
        let entries = f.router.log.read_from(0).unwrap();
        assert_eq!(entries.len(), expected);
        assert!(entries.iter().all(|entry| {
            entry.event.signal_type.as_ref().map(SignalType::as_str) == Some("mission_warning")
                && entry.event.payload["message"]
                    == "delivery to @worker queued until the session resumes"
        }));
        f.readiness(DeliveryReadiness::Ready { idle: true });
        f.session(SessionDeliveryEvent::Respawned);
    }
}

#[test]
fn stop_releases_the_gate_and_clears_the_pill() {
    let mut f = Fixture::new();
    f.backlog(1);
    assert_eq!(f.tick(Some(Input::Stop)), None);
    assert!(f.port.0.lock().unwrap().reserved.is_empty());
}

#[test]
fn cursor_is_an_offset_not_an_event_id_and_reconstruction_skips_history() {
    let f = Fixture::new();
    let mut event = f
        .router
        .log
        .append(EventDraft::signal(
            None,
            "mission",
            "worker",
            SignalType::new("ask"),
            serde_json::json!({"prompt":"first"}),
        ))
        .unwrap();
    event.id = "ZZZ".into();
    f.router.handle_event(&event, 100);
    event.id = "AAA".into();
    f.router.handle_event(&event, 200);
    assert_eq!(f.router.pending_ask_count(), 2);
    f.router.handle_event(&event, 200);
    assert_eq!(f.router.pending_ask_count(), 2);
    f.router.reconstruct_from_log().unwrap();
    let count = f.router.pending_ask_count();
    for entry in f.router.log.read_from(0).unwrap() {
        f.router.handle_event(&entry.event, entry.next_offset);
    }
    assert_eq!(f.router.pending_ask_count(), count);
}

#[test]
fn registry_mount_and_unmount_joins_the_driver() {
    let f = Fixture::new();
    let registry = RouterRegistry::new();
    registry.register("mission".into(), f.router.clone());
    assert!(registry.get("mission").is_some());
    registry.unregister("mission");
    assert!(registry.get("mission").is_none());
}

#[test]
fn slot_restart_records_the_signal_before_notices_to_the_right_members() {
    for (has_lead, handle, recipients) in [
        (true, "worker", vec!["lead", "reviewer"]),
        (true, "lead", vec!["worker", "reviewer"]),
        (false, "worker", vec!["lead", "reviewer"]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let port = Arc::new(Fake::default());
        let router = Router::new(
            "mission".into(),
            None,
            "crew".into(),
            &[
                slot_with_role("lead", has_lead),
                slot_with_role("worker", false),
                slot_with_role("reviewer", false),
            ],
            None,
            Arc::new(EventLog::open(dir.path()).unwrap()),
            port,
        )
        .unwrap();
        router
            .record_slot_restart(handle, "restarted-session", Some("prior-key"))
            .unwrap();
        let entries = router.log.read_from(0).unwrap();
        assert_eq!(entries.len(), recipients.len() + 1);
        let signal = &entries[0].event;
        assert_eq!(signal.kind, EventKind::Signal);
        assert_eq!(signal.from, "human");
        assert_eq!(
            signal.signal_type.as_ref().map(SignalType::as_str),
            Some("slot_restarted")
        );
        assert_eq!(
            signal.payload,
            serde_json::json!({"handle": handle, "session_id": "restarted-session", "prior_agent_session_key": "prior-key"})
        );
        for (entry, recipient) in entries[1..].iter().zip(recipients) {
            assert_eq!(entry.event.kind, EventKind::Message);
            assert_eq!(entry.event.from, "runner");
            assert_eq!(
                entry.event.recipients().first().map(String::as_str),
                Some(recipient)
            );
            assert_eq!(entry.event.payload["text"], format!("@{handle} was restarted by the human and starts over with only its brief. Nothing it was told in this mission survives; re-send the task, branch, and anything else it needs."));
        }
    }
}

#[test]
fn reconstruction_skips_malformed_lines_and_places_its_cursor_after_them() {
    use std::io::Write;

    let f = Fixture::new();
    let ask = f
        .router
        .log
        .append(EventDraft::signal(
            None,
            "mission",
            "worker",
            SignalType::new("ask"),
            serde_json::json!({"prompt":"continue?"}),
        ))
        .unwrap();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(f.router.log.path())
        .unwrap();
    file.write_all(b"malformed middle line\n").unwrap();
    f.router
        .log
        .append(EventDraft::signal(
            None,
            "mission",
            "worker",
            SignalKind::InboxRead,
            serde_json::json!({}),
        ))
        .unwrap();
    let question = ask;
    file.write_all(b"malformed trailing line\n").unwrap();
    let end = f.router.log.size().unwrap();

    f.router.reconstruct_from_log().unwrap();
    assert_eq!(f.router.state.lock().unwrap().cursor, end);
    assert_eq!(f.router.pending_ask_count(), 1);
    let (entries, skipped) = f.router.log.read_from_lossy(0).unwrap();
    assert_eq!(skipped.len(), 2);
    for entry in entries {
        f.router.handle_event(&entry.event, entry.next_offset);
    }
    assert_eq!(f.router.log.size().unwrap(), end);
    let response = f
        .router
        .log
        .append(EventDraft::signal(
            None,
            "mission",
            "human",
            SignalType::new("respond"),
            serde_json::json!({"question_id":question.id,"choice":"yes"}),
        ))
        .unwrap();
    f.router
        .handle_event(&response, f.router.log.size().unwrap());
    let entries = f.router.log.read_from_lossy(end).unwrap().0;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].event.kind, EventKind::Message);
    assert_eq!(
        entries[1].event.recipients().first().map(String::as_str),
        Some("worker")
    );
    assert_eq!(entries[1].event.payload["question_id"], question.id);
    assert_eq!(f.router.pending_ask_count(), 0);
}

#[test]
fn an_unknown_respond_warns_without_appending_a_message() {
    let f = Fixture::new();
    f.signal(
        "human",
        "respond",
        serde_json::json!({"question_id":"unknown","choice":"yes"}),
    );
    let entries = f.router.log.read_from(0).unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries
        .iter()
        .all(|entry| entry.event.kind == EventKind::Signal));
    assert_eq!(
        entries[1]
            .event
            .signal_type
            .as_ref()
            .map(SignalType::as_str),
        Some("mission_warning")
    );
    assert_eq!(
        entries[1].event.payload["message"],
        "respond references unknown question_id unknown"
    );
    assert!(f.writes().is_empty());
}

#[test]
fn ask_creates_a_card_and_routes_its_response_to_the_recorded_asker() {
    let f = Fixture::new();
    let ask = f.signal(
        "worker",
        "ask",
        serde_json::json!({"prompt":"continue?","choices":["yes","no"],"on_behalf_of":"lead"}),
    );
    let entries = f.router.log.read_from(0).unwrap();
    assert_eq!(entries.len(), 1);
    let card = &entries[0].event;
    assert_eq!(card.id, ask.id);
    assert_eq!(card.signal_kind(), Some(SignalKind::Ask));
    assert_eq!(f.router.pending_ask_count(), 1);
    assert_eq!(
        f.router.state.lock().unwrap().questions.by_id[&card.id]
            .ask
            .from,
        "worker"
    );
    let response = f.signal(
        "human",
        "respond",
        serde_json::json!({"question_id":card.id,"choice":"yes"}),
    );
    let entries = f.router.log.read_from(0).unwrap();
    assert_eq!(entries.len(), 3);
    let answer = &entries[2].event;
    assert_eq!(answer.kind, EventKind::Message);
    assert_eq!(answer.from, "human");
    assert_eq!(
        answer.recipients().first().map(String::as_str),
        Some("worker")
    );
    assert_eq!(answer.payload["text"], "Answer to \"continue?\": yes");
    assert_eq!(answer.payload["question_id"], card.id);
    assert_eq!(answer.payload["source_event"], response.id);
    assert_eq!(f.router.pending_ask_count(), 0);
    assert!(f.writes().is_empty());
}

#[test]
fn confirmation_uses_runtime_turn_started_or_a_cleared_input() {
    for hook in [false, true] {
        let mut f = Fixture::new();
        f.port.0.lock().unwrap().sticky = hook;
        f.backlog(1);
        assert_eq!(f.port.0.lock().unwrap().busy, 0);
        f.after(SUBMIT_DELAY);
        assert_eq!(f.port.0.lock().unwrap().busy, 0);
        if hook {
            f.port.0.lock().unwrap().turn_started += 1;
        }
        f.after(dispatch::CONFIRM_WINDOW);
        assert_eq!(f.port.0.lock().unwrap().busy, 1);
        assert_eq!(
            f.writes()
                .iter()
                .filter(|text| text.as_str() == "\r")
                .count(),
            1
        );
    }
}

#[test]
fn unsubmitted_gets_one_more_enter_then_only_enters_until_the_rows_clear() {
    let mut f = Fixture::new();
    f.port.0.lock().unwrap().sticky = true;
    f.backlog(1);
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.writes().len(), 3);
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));
    f.backlog(2);
    f.after(Duration::from_secs(60));
    assert_eq!(f.writes().len(), 3, "the reconcile waits out the backoff");
    f.after(Duration::from_secs(60));
    assert_eq!(f.writes()[3..], ["\r"]);
    f.port.0.lock().unwrap().input.clear();
    f.session(SessionDeliveryEvent::InputCleared);
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.port.0.lock().unwrap().busy, 1);
    f.assert_through("worker", Some(1));
    f.after(SUBMIT_DELAY);
    assert!(f.writes().last().unwrap().contains("2 new messages"));
    f.port.0.lock().unwrap().sticky = false;
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    f.assert_through("worker", Some(2));
    f.after(Duration::from_secs(120));
    assert_eq!(f.writes()[5..], ["\r"]);
}

#[derive(Clone, Copy, Debug)]
enum Leftover {
    Unsubmitted,
    UnsubmittedThenMoved,
    MovedDuringConfirm,
    UnverifiedThenVisible,
    UnverifiedTrackerOnly,
}

fn leave_unsent_notice(f: &mut Fixture, leftover: Leftover) {
    f.port.0.lock().unwrap().sticky = true;
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.backlog(1);
    f.after(SUBMIT_DELAY);
    if matches!(
        leftover,
        Leftover::UnverifiedThenVisible | Leftover::UnverifiedTrackerOnly
    ) {
        f.port.0.lock().unwrap().unknown = true;
    }
    if matches!(leftover, Leftover::MovedDuringConfirm) {
        f.port.0.lock().unwrap().moved = true;
        f.readiness(DeliveryReadiness::Unsent);
    }
    f.after(dispatch::CONFIRM_WINDOW);
    f.after(dispatch::CONFIRM_WINDOW);
    match leftover {
        Leftover::Unsubmitted | Leftover::MovedDuringConfirm => assert_eq!(f.writes().len(), 3),
        Leftover::UnsubmittedThenMoved => {
            assert_eq!(f.writes().len(), 3);
            f.port.0.lock().unwrap().moved = true;
            f.readiness(DeliveryReadiness::Unsent);
        }
        Leftover::UnverifiedThenVisible => {
            assert_eq!(f.writes().len(), 2);
            f.port.0.lock().unwrap().unknown = false;
        }
        Leftover::UnverifiedTrackerOnly => {
            assert_eq!(f.writes().len(), 2);
            f.readiness(DeliveryReadiness::Unsent);
        }
    }
    f.tick(None);
    assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));
}

#[test]
fn a_leftover_notice_is_resubmitted_when_the_turn_ends_and_never_retyped() {
    for leftover in [
        Leftover::Unsubmitted,
        Leftover::UnsubmittedThenMoved,
        Leftover::MovedDuringConfirm,
        Leftover::UnverifiedThenVisible,
        Leftover::UnverifiedTrackerOnly,
    ] {
        let mut f = Fixture::new();
        leave_unsent_notice(&mut f, leftover);
        let enters = f.writes().len();
        f.backlog(2);
        f.after(Duration::from_secs(60));
        assert_eq!(f.writes().len(), enters, "{leftover:?}");
        assert_eq!(
            f.block_reason(),
            Some(DeliveryReason::Unsubmitted),
            "{leftover:?}"
        );
        f.port.0.lock().unwrap().sticky = false;
        if matches!(
            leftover,
            Leftover::Unsubmitted | Leftover::UnverifiedThenVisible
        ) {
            f.readiness(DeliveryReadiness::Ready { idle: true });
        }
        f.session(SessionDeliveryEvent::Idle);
        assert_eq!(f.writes()[enters..], ["\r"], "{leftover:?}");
        f.port.0.lock().unwrap().unknown = false;
        f.readiness(DeliveryReadiness::Ready { idle: false });
        f.after(dispatch::CONFIRM_WINDOW);
        assert_eq!(f.port.0.lock().unwrap().busy, 1, "{leftover:?}");
        assert_eq!(f.port.0.lock().unwrap().confirmed, 1, "{leftover:?}");
        assert_eq!(f.port.0.lock().unwrap().rechecks, 0, "{leftover:?}");
        assert_eq!(f.block_reason(), None, "{leftover:?}");
        assert_eq!(f.notices(), 1, "{leftover:?}");
        assert!(f.warnings().is_empty(), "{leftover:?}");
    }
}

#[test]
fn a_leftover_notice_is_resubmitted_by_the_reconcile_after_the_backoff() {
    for leftover in [
        Leftover::Unsubmitted,
        Leftover::UnsubmittedThenMoved,
        Leftover::MovedDuringConfirm,
        Leftover::UnverifiedThenVisible,
        Leftover::UnverifiedTrackerOnly,
    ] {
        let mut f = Fixture::new();
        leave_unsent_notice(&mut f, leftover);
        let enters = f.writes().len();
        f.after(Duration::from_secs(90));
        assert_eq!(f.writes().len(), enters, "{leftover:?}");
        f.after(Duration::from_secs(30));
        assert_eq!(f.writes()[enters..], ["\r"], "{leftover:?}");
        f.after(dispatch::CONFIRM_WINDOW);
        assert_eq!(f.port.0.lock().unwrap().busy, 0, "{leftover:?}");
        assert_eq!(
            f.warnings(),
            ["delivery to @worker is held: its inbox notice is still unsubmitted in its terminal"],
            "{leftover:?}"
        );
        f.after(Duration::from_secs(120));
        f.after(dispatch::CONFIRM_WINDOW);
        assert_eq!(f.writes()[enters..], ["\r", "\r"], "{leftover:?}");
        assert_eq!(f.port.0.lock().unwrap().busy, 0, "{leftover:?}");
        assert_eq!(f.notices(), 1, "{leftover:?}");
        assert_eq!(f.warnings().len(), 1, "one warning per hold");
    }
}

#[test]
fn silence_after_our_own_enter_cannot_drive_a_retry_loop() {
    let mut f = Fixture::new();
    leave_unsent_notice(&mut f, Leftover::Unsubmitted);
    let enters = f.writes().len();
    let mut redrawn = 0;
    for _ in 0..150 {
        // Each Enter redraws the composer, and silence detection goes idle two seconds later.
        let writes = f.writes().len();
        f.after(Duration::from_secs(2));
        if writes > redrawn {
            redrawn = writes;
            f.session(SessionDeliveryEvent::SilenceIdle);
        }
    }
    assert_eq!(f.writes()[enters..], ["\r", "\r"]);
    assert_eq!(f.notices(), 1);
    assert_eq!(f.warnings().len(), 1);
}

#[test]
fn a_reported_turn_end_soon_after_an_ignored_retry_presses_enter_at_once() {
    for (event, immediate) in [
        (SessionDeliveryEvent::Idle, true),
        (SessionDeliveryEvent::SilenceIdle, false),
    ] {
        let mut f = Fixture::new();
        leave_unsent_notice(&mut f, Leftover::Unsubmitted);
        f.session(SessionDeliveryEvent::ReadinessChanged);
        f.after(Duration::from_millis(500));
        assert_eq!(f.writes()[3..], ["\r"], "{event:?}");
        f.after(dispatch::CONFIRM_WINDOW);
        f.after(Duration::from_secs(5));
        f.session(event);
        assert_eq!(f.writes().len(), 4 + immediate as usize, "{event:?}");
        f.after(Duration::from_secs(150));
        assert_eq!(f.writes().len(), 5, "{event:?}");
        assert_eq!(f.notices(), 1, "{event:?}");
    }
}

#[test]
fn a_prompt_over_a_moved_leftover_keeps_it_for_an_enter_after_release() {
    let mut f = Fixture::new();
    leave_unsent_notice(&mut f, Leftover::UnsubmittedThenMoved);
    let enters = f.writes().len();
    f.port.0.lock().unwrap().unsent = true;
    f.readiness(DeliveryReadiness::NeedsYou);
    f.session(SessionDeliveryEvent::ReadinessChanged);
    f.backlog(2);
    f.after(Duration::from_secs(300));
    assert_eq!(f.writes().len(), enters);
    assert_eq!(f.block_reason(), Some(DeliveryReason::NeedsYou));
    f.port.0.lock().unwrap().unsent = false;
    f.readiness(DeliveryReadiness::Unsent);
    f.session(SessionDeliveryEvent::ReadinessChanged);
    f.after(Duration::from_millis(500));
    assert_eq!(f.writes()[enters..], ["\r"]);
    assert_eq!(f.notices(), 1);
}

#[test]
fn a_person_edit_stops_the_leftovers_enters_but_still_blocks_a_second_notice() {
    let mut f = Fixture::new();
    leave_unsent_notice(&mut f, Leftover::Unsubmitted);
    {
        let mut state = f.port.0.lock().unwrap();
        state.revision += 1;
        state.input.push_str(" and a note");
    }
    f.readiness(DeliveryReadiness::Drafting);
    f.backlog(2);
    f.after(SUBMIT_DELAY);
    f.session(SessionDeliveryEvent::Idle);
    f.after(Duration::from_secs(300));
    assert_eq!(f.writes().len(), 3);
    assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));
    assert_eq!(
        f.warnings(),
        ["delivery to @worker is held: its inbox notice is still unsubmitted in its terminal"]
    );
    f.port.0.lock().unwrap().input.clear();
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::InputCleared);
    f.after(Duration::from_millis(500));
    assert!(f.writes().last().unwrap().contains("2 new messages"));
}

#[test]
fn unsent_readiness_without_a_leftover_is_never_typed_over() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Unsent);
    f.backlog(1);
    f.session(SessionDeliveryEvent::Idle);
    f.after(Duration::from_secs(150));
    assert!(f.writes().is_empty());
    assert!(f.port.0.lock().unwrap().rechecks > 0);
    assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));
    assert_eq!(
        f.warnings(),
        ["delivery to @worker is held: its inbox notice is still unsubmitted in its terminal"]
    );
}

#[test]
fn a_stale_unsent_hold_without_a_leftover_is_delivered_once_rechecked() {
    for backlog_while_held in [true, false] {
        let mut f = Fixture::new();
        f.readiness(DeliveryReadiness::Unsent);
        f.port.0.lock().unwrap().recheck_releases = true;
        if backlog_while_held {
            f.backlog(1);
        } else {
            // The turn ends with nothing unread; the next message arrives while it idles.
            f.session(SessionDeliveryEvent::Idle);
            assert_eq!(f.port.0.lock().unwrap().rechecks, 0);
            f.backlog(1);
        }
        assert_eq!(f.port.0.lock().unwrap().rechecks, 1);
        assert_eq!(f.notices(), 1, "backlog_while_held={backlog_while_held}");
        assert_eq!(f.block_reason(), None);
        f.after(SUBMIT_DELAY);
        f.after(dispatch::CONFIRM_WINDOW);
        assert_eq!(f.port.0.lock().unwrap().confirmed, 1);
        assert!(f.warnings().is_empty());
    }
}

#[test]
fn a_stale_draft_hold_is_rechecked_like_an_unsent_one() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Drafting);
    f.backlog(1);
    assert_eq!(f.port.0.lock().unwrap().rechecks, 1);
    assert!(f.writes().is_empty(), "a real draft still holds the notice");

    f.port.0.lock().unwrap().recheck_releases = true;
    f.session(SessionDeliveryEvent::Idle);
    f.after(Duration::from_secs(60));
    assert_eq!(f.notices(), 1);
}

#[test]
fn a_notice_the_transcript_keeps_stops_holding_once_its_turn_ran() {
    let mut f = Fixture::new();
    f.port.0.lock().unwrap().sticky = true;
    f.backlog(1);
    f.after(SUBMIT_DELAY);
    {
        let mut state = f.port.0.lock().unwrap();
        state.unsent = true;
        state.held = true;
        state.turn_started += 1;
        state.revision += 1;
    }
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.port.0.lock().unwrap().confirmed, 0, "unverified");
    f.tick(None);
    assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));

    f.port.0.lock().unwrap().unsent = false;
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(f.block_reason(), None);
}

#[test]
fn a_notice_the_tracker_let_go_of_before_the_check_does_not_hold() {
    let mut f = Fixture::new();
    f.port.0.lock().unwrap().sticky = true;
    f.backlog(1);
    f.after(SUBMIT_DELAY);
    {
        let mut state = f.port.0.lock().unwrap();
        state.held = true;
        state.turn_started += 1;
        state.revision += 1;
    }
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.port.0.lock().unwrap().confirmed, 0, "unverified");
    f.session(SessionDeliveryEvent::Idle);
    f.after(Duration::from_secs(60));
    assert_eq!(f.block_reason(), None);
}

#[test]
fn a_turn_does_not_take_a_notice_the_tracker_never_held() {
    for before_check in [false, true] {
        let mut f = Fixture::new();
        f.port.0.lock().unwrap().sticky = true;
        f.backlog(1);
        f.after(SUBMIT_DELAY);
        f.port.0.lock().unwrap().revision += 1;
        if before_check {
            f.port.0.lock().unwrap().turn_started += 1;
        }
        f.after(dispatch::CONFIRM_WINDOW);
        assert_eq!(f.port.0.lock().unwrap().confirmed, 0, "{before_check}");
        if !before_check {
            f.port.0.lock().unwrap().turn_started += 1;
        }
        f.session(SessionDeliveryEvent::Idle);
        f.after(Duration::from_secs(60));
        assert_eq!(
            f.block_reason(),
            Some(DeliveryReason::Unsubmitted),
            "{before_check}"
        );
        assert_eq!(f.notices(), 1, "{before_check}");
    }
}

#[test]
fn a_turn_reporting_the_notice_as_its_prompt_confirms_it_despite_a_key() {
    for prompted in [true, false] {
        let mut f = Fixture::new();
        f.backlog(1);
        f.after(SUBMIT_DELAY);
        {
            let mut state = f.port.0.lock().unwrap();
            state.unknown = true;
            state.revision += 1;
            state.turn_started += 1;
            state.prompted = prompted;
        }
        f.after(dispatch::CONFIRM_WINDOW);
        let state = f.port.0.lock().unwrap();
        assert_eq!(
            (state.confirmed, state.busy),
            if prompted { (1, 1) } else { (0, 0) },
            "prompted={prompted}"
        );
    }
}

#[test]
fn a_late_prompt_releases_the_tracked_notice_for_the_next_mid_turn_delivery() {
    let mut f = Fixture::new();
    leave_unsent_notice(&mut f, Leftover::UnverifiedThenVisible);
    f.readiness(DeliveryReadiness::Working);
    {
        let mut state = f.port.0.lock().unwrap();
        state.unsent = true;
        state.turn_started += 1;
        state.prompted = true;
        state.sticky = false;
    }
    assert_eq!(f.port.delivery_readiness("W"), DeliveryReadiness::Unsent);
    f.backlog(2);
    f.assert_through("worker", Some(1));
    assert_eq!(f.port.0.lock().unwrap().confirmed, 1);
    assert_eq!(f.port.0.lock().unwrap().busy, 0);
    assert_eq!(f.block_reason(), None);
    assert!(f.writes()[2].contains("2 new messages"));
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    f.assert_through("worker", Some(2));
    assert_eq!(f.writes()[3..], ["\r"]);
    assert_eq!(f.port.0.lock().unwrap().confirmed, 2);
}

#[test]
fn a_prompt_reported_after_the_check_releases_a_notice_the_tracker_never_held() {
    let mut f = Fixture::new();
    f.port.0.lock().unwrap().sticky = true;
    f.backlog(1);
    f.after(SUBMIT_DELAY);
    f.port.0.lock().unwrap().revision += 1;
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.port.0.lock().unwrap().confirmed, 0, "unverified");
    f.assert_through("worker", None);
    f.backlog(2);
    f.tick(None);
    assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));
    {
        let mut state = f.port.0.lock().unwrap();
        state.turn_started += 1;
        state.prompted = true;
    }
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(f.block_reason(), None);
    f.assert_through("worker", Some(1));
    f.after(SUBMIT_DELAY);
    assert!(f.writes()[2].contains("2 new messages"));
    f.port.0.lock().unwrap().sticky = false;
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    f.assert_through("worker", Some(2));
    f.after(Duration::from_secs(120));
    assert_eq!(f.writes()[3..], ["\r"]);
    assert_eq!(f.block_reason(), None);
}

#[test]
fn only_a_confirmed_attempt_ends_the_sessions_ownership_of_its_notice() {
    for sticky in [false, true] {
        let mut f = Fixture::new();
        f.port.0.lock().unwrap().sticky = sticky;
        f.backlog(1);
        f.after(SUBMIT_DELAY);
        f.after(dispatch::CONFIRM_WINDOW);
        f.after(dispatch::CONFIRM_WINDOW);
        assert_eq!(
            f.port.0.lock().unwrap().confirmed,
            usize::from(!sticky),
            "sticky={sticky}"
        );
    }
}

#[test]
fn a_first_turn_or_pending_start_holds_without_a_warning() {
    for readiness in [DeliveryReadiness::Starting, DeliveryReadiness::Pending] {
        let mut f = Fixture::new();
        f.readiness(readiness);
        f.backlog(1);
        f.after(Duration::from_secs(600));
        assert!(f.writes().is_empty(), "{readiness:?}");
        assert!(f.warnings().is_empty(), "{readiness:?}: {:?}", f.warnings());
    }
}

#[test]
fn a_hold_with_unread_messages_warns_once_after_the_backoff() {
    let mut f = Fixture::new();
    f.readiness(DeliveryReadiness::Drafting);
    f.backlog(1);
    f.after(Duration::from_secs(119));
    assert!(f.warnings().is_empty());
    f.after(Duration::from_secs(1));
    f.after(Duration::from_secs(300));
    assert_eq!(f.warnings().len(), 1);
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::InputCleared);
    f.after(Duration::from_millis(500));
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(f.port.0.lock().unwrap().busy, 1);
    f.readiness(DeliveryReadiness::NeedsYou);
    f.backlog(2);
    f.after(SUBMIT_DELAY);
    f.after(Duration::from_secs(120));
    assert_eq!(
        f.warnings(),
        [
            "delivery to @worker is held: an unsent draft is in its terminal",
            "delivery to @worker is held: it is waiting for a response to its prompt"
        ]
    );
}

#[test]
fn an_unknown_probe_or_local_input_is_unverified_and_never_gets_a_second_enter() {
    for local_input in [false, true] {
        let mut f = Fixture::new();
        {
            let mut state = f.port.0.lock().unwrap();
            state.sticky = true;
            state.unknown = !local_input;
        }
        f.backlog(1);
        f.after(SUBMIT_DELAY);
        if local_input {
            f.port.0.lock().unwrap().revision += 1;
        }
        f.after(dispatch::CONFIRM_WINDOW);
        assert_eq!(f.writes().len(), 2);
        assert_eq!(f.port.0.lock().unwrap().busy, 0);
    }
}

#[test]
fn live_and_reconstructed_asks_follow_membership_at_the_cursor() {
    let f = Fixture::new();
    let ask = f
        .router
        .log
        .append(EventDraft::signal(
            None,
            "mission",
            "worker",
            SignalKind::Ask,
            serde_json::json!({"prompt":"before removal"}),
        ))
        .unwrap();
    let cursor = f.router.log.size().unwrap();
    f.router.remove_roster_member("worker");
    f.router.handle_event(&ask, cursor);
    f.signal(
        "human",
        "role_removed",
        serde_json::json!({"handle":"worker"}),
    );
    f.signal("worker", "ask", serde_json::json!({}));
    f.signal(
        "worker",
        "role_joined",
        serde_json::json!({"handle":"unknown"}),
    );
    f.signal("unknown", "ask", serde_json::json!({}));
    f.signal("new", "ask", serde_json::json!({}));
    f.signal("human", "role_joined", serde_json::json!({"handle":"new"}));
    let joined = f.signal("new", "ask", serde_json::json!({}));
    for handle in ["router", "runner", "human", "system", ""] {
        f.signal("human", "role_joined", serde_json::json!({"handle":handle}));
        f.signal(handle, "ask", serde_json::json!({}));
    }
    f.signal(
        "lead",
        "respond",
        serde_json::json!({"question_id":ask.id,"delivery":"inbox"}),
    );
    for replay in [false, true] {
        if replay {
            f.router.reconstruct_from_log().unwrap();
        }
        let state = f.router.state.lock().unwrap();
        assert_eq!(state.questions.pending_ids().count(), 2);
        assert_eq!(state.questions.by_id[&ask.id].ask.from, "worker");
        assert_eq!(state.questions.by_id[&joined.id].ask.from, "new");
    }
    let entries = f.router.log.read_from(0).unwrap();
    assert_eq!(
        entries
            .iter()
            .filter(|row| row.event.signal_kind() == Some(SignalKind::MissionWarning))
            .count(),
        8
    );
    assert!(entries
        .iter()
        .all(|row| row.event.kind != EventKind::Message));
    assert_eq!(questions_from_log(&entries, []).pending_ids().count(), 2);
}

#[test]
fn a_replayed_ack_is_projected_before_any_notification_can_start() {
    let mut f = Fixture::new();
    f.stage("worker", 1, 1);
    f.session(SessionDeliveryEvent::Idle);
    assert!(f.writes().is_empty());
    f.read_through("worker", 1, 0);
    f.caught_up();
    f.after(Duration::from_secs(120));
    assert!(f.writes().is_empty());
}

#[test]
fn answers_are_durable_messages_to_the_asker_with_a_unicode_safe_prompt_excerpt() {
    let f = Fixture::new();
    let question = f.signal(
        "worker",
        "ask",
        serde_json::json!({"prompt":"中".repeat(90)}),
    );
    f.signal(
        "human",
        "respond",
        serde_json::json!({"question_id":question.id,"choice":"yes","delivery":"inbox"}),
    );
    let messages = f
        .router
        .log
        .read_from(0)
        .unwrap()
        .into_iter()
        .filter(|entry| entry.event.kind == EventKind::Message)
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].event.from, "human");
    assert_eq!(
        messages[0].event.recipients().first().map(String::as_str),
        Some("worker")
    );
    assert_eq!(messages[0].event.payload["question_id"], question.id);
    assert_eq!(
        messages[0].event.payload["text"],
        format!("Answer to \"{}\": yes", "中".repeat(80))
    );
    f.router.reconstruct_from_log().unwrap();
    assert_eq!(
        f.router
            .log
            .read_from(0)
            .unwrap()
            .iter()
            .filter(|entry| entry.event.kind == EventKind::Message)
            .count(),
        1
    );
    assert!(f.port.0.lock().unwrap().pushes.is_empty());
}

fn answered(payload: impl FnOnce(&str) -> serde_json::Value, recover: bool) -> String {
    let f = Fixture::new();
    let question = f
        .signal("worker", "ask", serde_json::json!({"prompt":"continue?"}))
        .id;
    let payload = payload(&question);
    if recover {
        f.router
            .log
            .append(EventDraft::signal(
                None,
                "mission",
                "human",
                SignalType::new("respond"),
                payload,
            ))
            .unwrap();
        f.router.reconstruct_from_log().unwrap();
        f.router.reconstruct_from_log().unwrap();
    } else {
        f.signal("human", "respond", payload);
    }
    let mut messages = f
        .router
        .log
        .read_from(0)
        .unwrap()
        .into_iter()
        .filter(|entry| entry.event.kind == EventKind::Message)
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 1);
    let answer = messages.remove(0).event;
    assert_eq!(
        answer.recipients().first().map(String::as_str),
        Some("worker")
    );
    assert_eq!(answer.payload["question_id"], question.as_str());
    assert_eq!(f.router.pending_ask_count(), 0);
    answer.payload["text"].as_str().unwrap().to_owned()
}

#[test]
fn an_answer_with_a_note_delivers_the_choice_and_the_note_in_one_message() {
    for recover in [false, true] {
        assert_eq!(
            answered(
                |id| serde_json::json!({"question_id":id,"choice":"yes","note":"Only on Friday","delivery":"inbox"}),
                recover,
            ),
            "Answer to \"continue?\": yes — Only on Friday",
            "recover={recover}"
        );
    }
}

#[test]
fn an_answer_without_a_usable_note_keeps_todays_text() {
    let unusable = [
        None,
        Some(serde_json::Value::Null),
        Some(serde_json::json!("")),
        Some(serde_json::json!(" \n\t ")),
        Some(serde_json::json!(7)),
        Some(serde_json::json!(true)),
        Some(serde_json::json!(["Only on Friday"])),
        Some(serde_json::json!({"text":"Only on Friday"})),
    ];
    for recover in [false, true] {
        for note in &unusable {
            let text = answered(
                |id| {
                    let mut payload =
                        serde_json::json!({"question_id":id,"choice":"yes","delivery":"inbox"});
                    if let Some(note) = note {
                        payload["note"] = note.clone();
                    }
                    payload
                },
                recover,
            );
            assert_eq!(
                text, "Answer to \"continue?\": yes",
                "recover={recover} note={note:?}"
            );
        }
    }
}

#[test]
fn question_lifecycle_matches_live_and_replay_after_removal() {
    use serde_json::json;
    let f = Fixture::new();
    let a = f.signal("worker", "ask", json!({"prompt":"A"}));
    let b = f.signal(
        "worker",
        "ask",
        json!({"prompt":"B","replaces":a.id,"reason":"better"}),
    );
    let c = f.signal("worker", "ask", json!({"prompt":"C"}));
    f.signal(
        "worker",
        "withdraw_question",
        json!({"question_id":c.id,"reason":"done"}),
    );
    f.signal("human", "role_removed", json!({"handle":"worker"}));
    for kind in ["ask", "withdraw_question"] {
        f.signal(
            "worker",
            kind,
            json!({"replaces":b.id,"question_id":b.id,"reason":"late"}),
        );
    }
    f.signal(
        "human",
        "respond",
        json!({"question_id":a.id,"choice":"no","delivery":"inbox"}),
    );
    let check = |expected: &[&str]| {
        for replay in [false, true] {
            if replay {
                f.router.reconstruct_from_log().unwrap();
            }
            let state = f.router.state.lock().unwrap();
            assert_eq!(state.questions.pending_ids().collect::<Vec<_>>(), expected);
        }
    };
    check(&[&b.id]);
    f.signal("human", "dismiss_question", json!({"question_id":b.id}));
    f.signal(
        "human",
        "respond",
        json!({"question_id":b.id,"choice":"no","delivery":"inbox"}),
    );
    check(&[]);
    f.signal("human", "reopen_question", json!({"question_id":b.id}));
    check(&[&b.id]);
    f.signal(
        "human",
        "respond",
        json!({"question_id":b.id,"choice":"yes","delivery":"inbox"}),
    );
    check(&[]);
    let entries = f.router.log.read_from(0).unwrap();
    let messages = entries
        .iter()
        .filter(|row| row.event.kind == EventKind::Message)
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].event.payload["question_id"], b.id);
    assert_eq!(messages[0].event.payload["text"], r#"Answer to "B": yes"#);
}

#[test]
fn restart_repairs_the_gap_between_a_person_signal_and_its_message_once() {
    let f = Fixture::new();
    let question = f.signal("worker", "ask", serde_json::json!({"prompt":"continue?"}));
    for choice in ["yes", "no"] {
        f.router.log.append(EventDraft::signal(None, "mission", "human", SignalKind::Respond,
            serde_json::json!({"question_id":question.id,"choice":choice,"note":" Friday ","delivery":"inbox"}))).unwrap();
    }
    f.router
        .log
        .append(EventDraft::signal(
            None,
            "mission",
            "human",
            SignalKind::RoleRemoved,
            serde_json::json!({"handle":"worker"}),
        ))
        .unwrap();
    f.router.remove_roster_member("worker");
    f.router.reconstruct_from_log().unwrap();
    f.router.reconstruct_from_log().unwrap();
    let entries = f.router.log.read_from(0).unwrap();
    let messages: Vec<_> = entries
        .iter()
        .filter(|row| row.event.kind == EventKind::Message)
        .collect();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].event.recipients(), &["worker"]);
    assert_eq!(
        messages[0].event.payload["text"],
        "Answer to \"continue?\": yes — Friday"
    );
    assert_eq!(f.router.pending_ask_count(), 0);
}

#[test]
fn legacy_typed_answer_and_human_said_logs_replay_without_new_messages() {
    let f = Fixture::new();
    f.router
        .log
        .append(EventDraft::signal(
            None,
            "mission",
            "human",
            SignalType::new("human_said"),
            serde_json::json!({"text":"old typed message"}),
        ))
        .unwrap();
    f.router
        .log
        .append(EventDraft::signal(
            None,
            "mission",
            "human",
            SignalType::new("human_response"),
            serde_json::json!({"question_id":"old","choice":"yes"}),
        ))
        .unwrap();
    f.router.reconstruct_from_log().unwrap();
    for entry in f.router.log.read_from(0).unwrap() {
        f.router.handle_event(&entry.event, entry.next_offset);
    }
    assert!(f
        .router
        .log
        .read_from(0)
        .unwrap()
        .iter()
        .all(|entry| entry.event.kind == EventKind::Signal));
}

#[test]
fn a_notice_captures_both_the_count_and_id_after_reservation() {
    let mut f = Fixture::new();
    f.change_on_reserve(2, 2);
    f.backlog(1);
    assert!(f.writes()[0].contains("2 new messages"));
    f.router.dispatch_at(&mut f.dispatcher, f.now);
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    f.assert_through("worker", Some(2));
    f.after(Duration::from_secs(120));
    assert_eq!(f.writes()[1..], ["\r"]);
}

#[test]
fn an_ack_during_reservation_cancels_the_attempt_before_typing() {
    let mut f = Fixture::new();
    f.change_on_reserve(1, 0);
    f.backlog(1);
    assert!(f.writes().is_empty());
    assert!(f.port.0.lock().unwrap().reserved.is_empty());
}

#[test]
fn a_resized_paused_input_resumes_on_input_cleared_without_interrupting_a_new_draft() {
    for new_draft in [false, true] {
        let mut f = Fixture::new();
        f.port.0.lock().unwrap().sticky = true;
        f.backlog(1);
        f.after(SUBMIT_DELAY);
        f.after(dispatch::CONFIRM_WINDOW);
        f.after(dispatch::CONFIRM_WINDOW);
        assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));
        {
            let mut state = f.port.0.lock().unwrap();
            state.extra_rows = 1;
            state.input.clear();
        }
        f.session(SessionDeliveryEvent::InputCleared);
        if new_draft {
            f.readiness(DeliveryReadiness::Drafting);
        }
        f.backlog(2);
        f.after(Duration::from_millis(500));
        if new_draft {
            assert_eq!(f.writes().len(), 3);
            f.readiness(DeliveryReadiness::Ready { idle: true });
            f.session(SessionDeliveryEvent::InputCleared);
            f.after(Duration::from_millis(500));
        }
        assert!(f.writes().last().unwrap().contains("2 new messages"));
        f.port.0.lock().unwrap().sticky = false;
        f.after(SUBMIT_DELAY);
        f.after(dispatch::CONFIRM_WINDOW);
        f.backlog(0);
        f.after(SUBMIT_DELAY);
        f.backlog(3);
        assert!(f.writes().last().unwrap().contains("3 new messages"));
    }
}

#[test]
fn approval_release_resubmits_but_never_retypes_an_unchanged_notification_even_after_resize() {
    for resized in [false, true] {
        let mut f = Fixture::new();
        f.port.0.lock().unwrap().sticky = true;
        f.backlog(1);
        f.after(SUBMIT_DELAY);
        f.after(dispatch::CONFIRM_WINDOW);
        f.after(dispatch::CONFIRM_WINDOW);
        if resized {
            f.port.0.lock().unwrap().extra_rows = 1;
        }
        f.readiness(DeliveryReadiness::NeedsYou);
        f.session(SessionDeliveryEvent::ReadinessChanged);
        f.backlog(2);
        f.after(Duration::from_millis(500));
        assert_eq!(f.writes().len(), 3, "resized={resized}");
        // After a resize only the tracker still recognizes the router's text.
        f.readiness(if resized {
            DeliveryReadiness::Unsent
        } else {
            DeliveryReadiness::Ready { idle: false }
        });
        f.session(SessionDeliveryEvent::ReadinessChanged);
        f.after(Duration::from_millis(500));
        assert_eq!(f.writes()[3..], ["\r"], "resized={resized}");
        f.after(dispatch::CONFIRM_WINDOW);
        f.after(Duration::from_secs(120));
        assert_eq!(f.notices(), 1, "resized={resized}");
        assert_eq!(f.block_reason(), Some(DeliveryReason::Unsubmitted));
        f.after(dispatch::CONFIRM_WINDOW);
        if !resized {
            f.session(SessionDeliveryEvent::InputCleared);
            f.after(Duration::from_millis(500));
            assert_eq!(f.notices(), 1, "a positive probe must retain the pause");
        }
        f.port.0.lock().unwrap().input.clear();
        f.readiness(DeliveryReadiness::Ready { idle: true });
        f.session(SessionDeliveryEvent::InputCleared);
        f.after(Duration::from_millis(500));
        assert!(f.writes().last().unwrap().contains("2 new messages"));
    }
}

#[test]
fn addressed_members_alone_receive_notifications_on_the_manual_clock() {
    for (targets, expected) in [
        (vec!["worker"], vec!["worker"]),
        (vec!["worker", "qa"], vec!["worker", "qa"]),
        (vec![], vec!["worker", "qa", "reviewer"]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let port = Arc::new(Fake::default());
        let handles = ["coder", "worker", "qa", "reviewer"];
        let router = Router::new(
            "mission".into(),
            None,
            "crew".into(),
            &handles.map(|handle| slot_with_role(handle, false)),
            None,
            Arc::new(EventLog::open(dir.path()).unwrap()),
            port.clone(),
        )
        .unwrap();
        router.register_sessions(&handles.map(|handle| (handle.to_owned(), handle.to_owned())));
        let mut draft = EventDraft::message(None, "mission", "coder", None, "please check");
        draft.to = runner_core::Recipients::new(targets.into_iter().map(str::to_owned).collect());
        let event = router.log.append(draft).unwrap();
        super::handlers::message_nudge(&router, &event);
        let notified = router.state.lock().unwrap().changed_backlogs.clone();
        assert_eq!(notified.len(), expected.len());
        assert!(expected.iter().all(|handle| notified.contains(*handle)));
        let now = Instant::now();
        let mut dispatcher = Dispatcher::new(now);
        for handle in &expected {
            router.update_inbox(&InboxUpdate {
                mission_id: "mission".into(),
                role_handle: (*handle).into(),
                last_id: Some(event.id.clone()),
                watermark: None,
                unread_count: 1,
            });
        }
        router.backlogs_projected();
        port.0.lock().unwrap().clock = Some(now);
        router.dispatch_at(&mut dispatcher, now);
        dispatcher.advance(&router, None, now + SUBMIT_DELAY);
        let state = port.0.lock().unwrap();
        let notifications = state
            .pushes
            .iter()
            .filter(|(_, bytes)| bytes != b"\r")
            .collect::<Vec<_>>();
        assert_eq!(notifications.len(), expected.len());
        assert!(notifications
            .iter()
            .all(|(handle, bytes)| expected.contains(&handle.as_str())
                && bytes == "[inbox] 1 new messages — run `runner msg read` to view.".as_bytes()));
    }
}

#[test]
fn delivery_activity_stays_continuously_active_across_attempt_and_never_locks_router() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut f = Fixture::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let seen_transitions = Arc::new(Mutex::new(Vec::<DeliveryActivity>::new()));
    let router_for_listener = Arc::downgrade(&f.router);
    let wakes_for_listener = Arc::clone(&wakes);
    let seen_for_listener = Arc::clone(&seen_transitions);
    f.router.set_delivery_activity_listener(move || {
        let router = router_for_listener.upgrade().unwrap();
        // Wake callbacks must observe the already-published state without holding router locks.
        assert!(
            router.state.try_lock().is_ok(),
            "router state lock must not be held during wake callback"
        );
        wakes_for_listener.fetch_add(1, Ordering::SeqCst);
        seen_for_listener
            .lock()
            .unwrap()
            .push(router.delivery_activity());
    });

    let inject_observations = Arc::new(Mutex::new(Vec::<(DeliveryActivity, usize, bool)>::new()));
    let router_for_inject = Arc::downgrade(&f.router);
    let wakes_for_inject = Arc::clone(&wakes);
    let obs_for_inject = Arc::clone(&inject_observations);
    f.port.0.lock().unwrap().on_inject = Some(Box::new(move |_session, _bytes| {
        let router = router_for_inject.upgrade().unwrap();
        let unlocked = router.state.try_lock().is_ok();
        obs_for_inject.lock().unwrap().push((
            router.delivery_activity(),
            wakes_for_inject.load(Ordering::SeqCst),
            unlocked,
        ));
    }));

    let resubmit_observations = Arc::new(Mutex::new(Vec::<(DeliveryActivity, usize, bool)>::new()));
    let router_for_resubmit = Arc::downgrade(&f.router);
    let wakes_for_resubmit = Arc::clone(&wakes);
    let obs_for_resubmit = Arc::clone(&resubmit_observations);
    f.port.0.lock().unwrap().on_resubmit = Some(Box::new(move |_session| {
        let router = router_for_resubmit.upgrade().unwrap();
        let unlocked = router.state.try_lock().is_ok();
        obs_for_resubmit.lock().unwrap().push((
            router.delivery_activity(),
            wakes_for_resubmit.load(Ordering::SeqCst),
            unlocked,
        ));
    }));

    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 0,
        }
    );

    // Sticky input forces the Enter + retry resubmit + second confirmation path.
    f.port.0.lock().unwrap().sticky = true;
    f.backlog(1);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: true,
            seq: 0,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    // Advance through SUBMIT_DELAY (Enter write) -> must stay continuously active with no extra wake.
    f.after(SUBMIT_DELAY);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: true,
            seq: 0,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    // Advance through first CONFIRM_WINDOW (triggers in-attempt resubmit) -> still continuously active.
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: true,
            seq: 0,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    // Allow second confirmation to clear -> attempt completes, clears active, advances seq, wakes once.
    f.port.0.lock().unwrap().sticky = false;
    f.port.0.lock().unwrap().input.clear();
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 1,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    assert_eq!(
        *seen_transitions.lock().unwrap(),
        [
            DeliveryActivity {
                active: true,
                seq: 0,
            },
            DeliveryActivity {
                active: false,
                seq: 1,
            },
        ]
    );
    assert_eq!(
        *inject_observations.lock().unwrap(),
        [
            (
                DeliveryActivity {
                    active: true,
                    seq: 0,
                },
                1,
                true,
            ),
            (
                DeliveryActivity {
                    active: true,
                    seq: 0,
                },
                1,
                true,
            ),
        ]
    );
    assert_eq!(
        *resubmit_observations.lock().unwrap(),
        [(
            DeliveryActivity {
                active: true,
                seq: 0,
            },
            1,
            true,
        )]
    );

    // Confirmed unread mail left behind does not keep delivery active.
    f.after(Duration::from_secs(300));
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 1,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
}

#[test]
fn delivery_activity_cleans_up_on_refused_write_and_leftover_resubmit() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut f = Fixture::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_for_listener = Arc::clone(&wakes);
    f.router.set_delivery_activity_listener(move || {
        wakes_for_listener.fetch_add(1, Ordering::SeqCst);
    });

    // Refused/failed notice write publishes active before inject_reserved, then cleans up.
    let active_in_write = Arc::new(Mutex::new(Vec::<DeliveryActivity>::new()));
    let router_for_write = Arc::downgrade(&f.router);
    let active_for_write = Arc::clone(&active_in_write);
    f.port.0.lock().unwrap().fail_write = true;
    f.port.0.lock().unwrap().on_inject = Some(Box::new(move |_, _| {
        active_for_write
            .lock()
            .unwrap()
            .push(router_for_write.upgrade().unwrap().delivery_activity());
    }));
    f.backlog(1);
    assert_eq!(
        *active_in_write.lock().unwrap(),
        [DeliveryActivity {
            active: true,
            seq: 0,
        }]
    );
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 1,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 2);

    // Now leave an unsubmitted leftover notice and verify:
    // 1. Waiting for a scheduled retry is NOT active.
    // 2. A refused leftover resubmit publishes active before resubmit and cleans up on refusal.
    // 3. A successful leftover resubmit stays continuously active through confirmation.
    {
        let mut state = f.port.0.lock().unwrap();
        state.fail_write = false;
        state.on_inject = None;
        state.sticky = true;
    }
    f.after(Duration::from_secs(30));
    f.after(SUBMIT_DELAY);
    f.after(dispatch::CONFIRM_WINDOW);
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 2,
        }
    );
    let wakes_before_resubmit = wakes.load(Ordering::SeqCst);

    // Pause check / backoff waiting does not activate delivery.
    f.after(Duration::from_secs(60));
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 2,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), wakes_before_resubmit);

    // Refused leftover resubmit: active during resubmit, cleared with seq+1 on refusal.
    let active_in_resubmit = Arc::new(Mutex::new(Vec::<DeliveryActivity>::new()));
    let router_for_resubmit = Arc::downgrade(&f.router);
    let active_for_resubmit = Arc::clone(&active_in_resubmit);
    {
        let mut state = f.port.0.lock().unwrap();
        state.fail_resubmit = true;
        state.on_resubmit = Some(Box::new(move |_| {
            active_for_resubmit
                .lock()
                .unwrap()
                .push(router_for_resubmit.upgrade().unwrap().delivery_activity());
        }));
    }
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(
        *active_in_resubmit.lock().unwrap(),
        [DeliveryActivity {
            active: true,
            seq: 2,
        }]
    );
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 3,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), wakes_before_resubmit + 2);

    // Successful leftover resubmit: active before resubmit, stays active continuously until confirmed.
    active_in_resubmit.lock().unwrap().clear();
    {
        let mut state = f.port.0.lock().unwrap();
        state.fail_resubmit = false;
        state.sticky = false;
    }
    let wakes_before_ok = wakes.load(Ordering::SeqCst);
    f.session(SessionDeliveryEvent::Idle);
    assert_eq!(
        *active_in_resubmit.lock().unwrap(),
        [DeliveryActivity {
            active: true,
            seq: 3,
        }]
    );
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: true,
            seq: 3,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), wakes_before_ok + 1);
    f.after(dispatch::CONFIRM_WINDOW);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 4,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), wakes_before_ok + 2);
}

#[test]
fn delivery_activity_handles_overlapping_members_removal_exit_and_stop() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut f = Fixture::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_for_listener = Arc::clone(&wakes);
    f.router.set_delivery_activity_listener(move || {
        wakes_for_listener.fetch_add(1, Ordering::SeqCst);
    });

    // Overlapping deliveries across worker and lead stay active until the last finishes.
    f.backlog_for("worker", 1);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: true,
            seq: 0,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    f.after(Duration::from_millis(100));
    f.backlog_for("lead", 1);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: true,
            seq: 0,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    // Advance to worker's Enter (300 ms), then lead's Enter (400 ms), then worker's Confirm (1800 ms).
    f.after(Duration::from_millis(200));
    f.after(Duration::from_millis(100));
    f.after(Duration::from_millis(1_400));
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: true,
            seq: 0,
        },
        "lead's attempt is still in flight"
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    // Finish lead at 1900 ms -> clears active and advances seq once.
    f.after(Duration::from_millis(100));
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 1,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 2);

    // Cancellation via session Exited (session becomes Unavailable) clears active and advances seq.
    f.after(SUBMIT_DELAY);
    f.backlog_for("worker", 2);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: true,
            seq: 1,
        }
    );
    f.readiness(DeliveryReadiness::Unavailable);
    f.session(SessionDeliveryEvent::Exited);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 2,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 4);
    f.readiness(DeliveryReadiness::Ready { idle: true });

    // Cancellation via member removal clears active and advances seq.
    f.backlog_for("worker", 3);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: true,
            seq: 2,
        }
    );
    f.router.remove_roster_member("worker");
    f.tick(Some(Input::RosterChanged));
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 3,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 6);

    // Cancellation via Input::Stop early return clears active and advances seq.
    f.backlog_for("lead", 2);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: true,
            seq: 3,
        }
    );
    assert_eq!(f.tick(Some(Input::Stop)), None);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 4,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 8);
}

#[test]
fn delivery_activity_excludes_draft_holds_and_scheduled_retries() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut f = Fixture::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_for_listener = Arc::clone(&wakes);
    f.router.set_delivery_activity_listener(move || {
        wakes_for_listener.fetch_add(1, Ordering::SeqCst);
    });

    for readiness in [
        DeliveryReadiness::Drafting,
        DeliveryReadiness::NeedsYou,
        DeliveryReadiness::RecentlyTyping(Duration::from_secs(2)),
        DeliveryReadiness::Ready { idle: false },
        DeliveryReadiness::Unconfirmed,
        DeliveryReadiness::Unavailable,
    ] {
        f.readiness(readiness);
        f.backlog(1);
        assert_eq!(
            f.router.delivery_activity(),
            DeliveryActivity {
                active: false,
                seq: 0,
            },
            "{readiness:?} must not count as active delivery"
        );
    }
    // InputCleared schedules a retry timer without starting an attempt yet.
    f.readiness(DeliveryReadiness::Ready { idle: true });
    f.session(SessionDeliveryEvent::InputCleared);
    assert_eq!(
        f.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 0,
        }
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
}

mod report {
    use super::super::report::{DropReason, Line, ReportDispatcher, ReportKind, ReportSource};
    use super::*;

    #[derive(Default)]
    struct Lines {
        closed: Mutex<bool>,
        stale: Mutex<Vec<String>>,
        unknown: Mutex<Vec<String>>,
    }
    impl ReportSource for Lines {
        fn line(&self, _: &str, mission: &str, kind: ReportKind) -> Line {
            if self.stale.lock().unwrap().iter().any(|m| m == mission) {
                Line::Drop(DropReason::StateChanged(
                    runner_core::protocol::MissionPhase::Working,
                ))
            } else if self.unknown.lock().unwrap().iter().any(|m| m == mission) {
                Line::Wait
            } else {
                Line::Send(format!("[runner] Mission {mission} {kind:?}"))
            }
        }
        fn chat_open(&self, _: &str) -> bool {
            !*self.closed.lock().unwrap()
        }
    }

    struct Reports {
        port: Fake,
        lines: Lines,
        dispatcher: ReportDispatcher,
        now: Instant,
    }
    impl Reports {
        fn new() -> Self {
            let now = Instant::now();
            let port = Fake::default();
            port.0.lock().unwrap().clock = Some(now);
            Self {
                port,
                lines: Lines::default(),
                dispatcher: ReportDispatcher::default(),
                now,
            }
        }
        fn tick(&mut self) -> Option<Instant> {
            self.dispatcher
                .advance(&self.port, &self.lines, self.now, None)
        }
        fn wait(&mut self, by: Duration) -> Option<Instant> {
            self.now += by;
            self.port.0.lock().unwrap().clock = Some(self.now);
            self.tick()
        }
        /// Type, press Enter and confirm one report.
        fn deliver(&mut self) {
            self.tick();
            self.wait(SUBMIT_DELAY);
            self.wait(super::super::dispatch::CONFIRM_WINDOW);
        }
        fn readiness(&self, readiness: DeliveryReadiness) {
            self.port
                .0
                .lock()
                .unwrap()
                .readiness
                .insert("C".into(), readiness);
        }
        fn typed(&self) -> Vec<String> {
            self.port
                .0
                .lock()
                .unwrap()
                .pushes
                .iter()
                .filter(|(_, bytes)| bytes != b"\r")
                .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
                .collect()
        }
        fn click(&mut self, action: &str) {
            self.dispatcher
                .advance(&self.port, &self.lines, self.now, Some(("C", action)));
        }

        fn enters(&self) -> usize {
            self.port
                .0
                .lock()
                .unwrap()
                .pushes
                .iter()
                .filter(|(_, bytes)| bytes == b"\r")
                .count()
        }
    }

    #[test]
    fn deliver_now_tracks_applicable_missions_and_writes_only_the_displayed_report() {
        let mut r = Reports::new();
        r.readiness(DeliveryReadiness::Drafting);
        r.dispatcher.queue("C", "m1", ReportKind::State);
        r.dispatcher.queue("C", "m2", ReportKind::Linked);
        r.tick();
        assert_eq!(r.port.hold().unwrap().count, 2);
        let action = r.port.action();
        r.dispatcher.queue("C", "m1", ReportKind::Crashed);
        r.click(&action);
        assert!(r.typed().is_empty());
        assert_eq!(r.port.hold().unwrap().count, 2);
        assert_ne!(r.port.action(), action);
        r.dispatcher.drop_mission("m2");
        r.tick();
        assert_eq!(r.port.hold().unwrap().count, 1);
        let action = r.port.action();
        r.click(&action);
        r.click(&action);
        assert_eq!(r.typed(), ["[runner] Mission m1 Crashed"]);
        assert_eq!(r.enters(), 0);
        assert!(r.port.hold().is_none());
        assert_eq!(r.dispatcher.pending("C").len(), 1);
        r.wait(SUBMIT_DELAY);
        assert_eq!(r.enters(), 1);
        assert_eq!(r.port.0.lock().unwrap().confirmed, 0);
        r.wait(super::super::dispatch::CONFIRM_WINDOW);
        assert_eq!(r.port.0.lock().unwrap().confirmed, 1);
        assert!(r.dispatcher.pending("C").is_empty());
        r.dispatcher.queue("C", "m1", ReportKind::State);
        r.tick();
        r.click(&action);
        assert_ne!(r.port.action(), action);
        assert_eq!(r.typed().len(), 1);
    }

    #[test]
    fn deliver_now_never_transfers_a_stale_or_failed_request() {
        for race in ["phase", "unlink", "replacement", "input", "prompt", "write"] {
            let mut r = Reports::new();
            r.readiness(DeliveryReadiness::Drafting);
            r.dispatcher.queue("C", "m1", ReportKind::State);
            r.dispatcher.queue("C", "m2", ReportKind::Linked);
            r.tick();
            let action = r.port.action();
            match race {
                "phase" => r.lines.stale.lock().unwrap().push("m1".into()),
                "unlink" => r.dispatcher.drop_mission("m1"),
                "replacement" => r.dispatcher.queue("C", "m1", ReportKind::State),
                "input" => r.port.0.lock().unwrap().revision += 1,
                "prompt" => r.readiness(DeliveryReadiness::NeedsYou),
                "write" => r.port.0.lock().unwrap().fail_write = true,
                _ => unreachable!(),
            }
            r.click(&action);
            r.port.0.lock().unwrap().fail_write = false;
            r.readiness(DeliveryReadiness::Drafting);
            r.wait(Duration::from_secs(60));
            r.click(&action);
            assert!(r.port.0.lock().unwrap().pushes.is_empty(), "{race}");
            assert!(r.port.0.lock().unwrap().reserved.is_empty());
            let count = if matches!(race, "phase" | "unlink") {
                1
            } else {
                2
            };
            assert_eq!(r.port.hold().unwrap().count, count);
        }
    }

    #[test]
    fn held_reports_clear_while_drafting_and_resume_with_a_fresh_target() {
        let mut r = Reports::new();
        r.readiness(DeliveryReadiness::Drafting);
        r.dispatcher.queue("C", "m1", ReportKind::State);
        r.tick();
        let action = r.port.action();
        r.readiness(DeliveryReadiness::Unavailable);
        r.dispatcher
            .session_event(&r.port, "C", SessionDeliveryEvent::Exited);
        r.tick();
        assert!(r.port.hold().is_none());
        r.readiness(DeliveryReadiness::Drafting);
        r.dispatcher
            .session_event(&r.port, "C", SessionDeliveryEvent::Respawned);
        r.tick();
        assert_ne!(r.port.action(), action);
        r.lines.stale.lock().unwrap().push("m1".into());
        r.tick();
        assert!(r.port.hold().is_none());
        assert!(r.dispatcher.pending("C").is_empty());
        assert!(r.typed().is_empty());
    }

    #[test]
    fn deliver_now_distinguishes_a_visible_leftover_from_an_unknown_probe() {
        for (visible, tracked) in [(false, false), (false, true), (true, false)] {
            let mut r = Reports::new();
            r.readiness(DeliveryReadiness::Drafting);
            r.port.0.lock().unwrap().sticky = true;
            r.dispatcher.queue("C", "m1", ReportKind::State);
            r.tick();
            let action = r.port.action();
            r.click(&action);
            r.port.0.lock().unwrap().unknown = !visible;
            r.port.0.lock().unwrap().unsent = tracked;
            r.wait(SUBMIT_DELAY);
            r.wait(super::super::dispatch::CONFIRM_WINDOW);
            r.wait(super::super::dispatch::CONFIRM_WINDOW);
            r.click(&action);
            assert_eq!(
                r.port.hold().map(|h| h.reason),
                (visible || tracked).then_some(DeliveryReason::Unsubmitted)
            );
            assert_eq!(r.typed().len(), 1);
            if visible {
                r.readiness(DeliveryReadiness::NeedsYou);
                r.tick();
                assert_eq!(r.port.hold().unwrap().reason, DeliveryReason::NeedsYou);
                r.dispatcher.drop_mission("m1");
                r.tick();
                assert_eq!(
                    r.port.hold(),
                    Some(DeliveryHold {
                        count: 0,
                        reason: DeliveryReason::Unsubmitted
                    })
                );
            }
        }
    }

    #[test]
    fn a_report_is_typed_submitted_and_confirmed_once() {
        let mut r = Reports::new();
        r.dispatcher.queue("C", "m1", ReportKind::State);

        assert_eq!(r.tick(), Some(r.now + SUBMIT_DELAY));
        assert_eq!(r.typed(), ["[runner] Mission m1 State"]);
        assert_eq!(r.enters(), 0, "Enter waits for SUBMIT_DELAY");
        r.wait(SUBMIT_DELAY);
        assert_eq!(r.enters(), 1);
        r.wait(super::super::dispatch::CONFIRM_WINDOW);

        let state = r.port.0.lock().unwrap();
        assert_eq!((state.confirmed, state.busy), (1, 1));
        drop(state);
        assert!(r.dispatcher.pending("C").is_empty());
        r.wait(Duration::from_secs(60));
        assert_eq!(r.typed().len(), 1);
    }

    #[test]
    fn a_reports_enter_delay_starts_when_its_write_returns() {
        let mut r = Reports::new();
        let write = Duration::from_millis(250);
        r.port.0.lock().unwrap().write_delay = write;
        r.dispatcher.queue("C", "m1", ReportKind::State);

        assert_eq!(r.tick(), Some(r.now + write + SUBMIT_DELAY));
        r.wait(write + SUBMIT_DELAY - Duration::from_millis(1));
        assert_eq!(r.enters(), 0);
        r.wait(Duration::from_millis(1));
        assert_eq!(r.enters(), 1);
    }

    #[test]
    fn a_report_waits_for_an_idle_chat_on_every_runtime() {
        let mut r = Reports::new();
        r.dispatcher.queue("C", "m1", ReportKind::State);
        for held in [
            DeliveryReadiness::Working,
            DeliveryReadiness::Ready { idle: false },
            DeliveryReadiness::Unconfirmed,
            DeliveryReadiness::Drafting,
            DeliveryReadiness::Unsent,
            DeliveryReadiness::NeedsYou,
            DeliveryReadiness::Starting,
            DeliveryReadiness::Unavailable,
        ] {
            r.readiness(held);
            r.wait(Duration::from_secs(3600));
            assert!(r.typed().is_empty(), "{held:?}");
        }
        r.readiness(DeliveryReadiness::RecentlyTyping(Duration::from_secs(2)));
        assert_eq!(r.wait(Duration::ZERO), Some(r.now + Duration::from_secs(2)));
        r.readiness(DeliveryReadiness::Ready { idle: true });
        r.wait(Duration::from_secs(2));
        assert_eq!(r.typed().len(), 1);
    }

    #[test]
    fn reports_go_one_at_a_time_oldest_first_and_a_later_change_replaces_one_waiting() {
        let mut r = Reports::new();
        r.dispatcher.queue("C", "m1", ReportKind::State);
        r.dispatcher.queue("C", "m2", ReportKind::Linked);
        r.dispatcher.queue("C", "m1", ReportKind::Linked);
        assert_eq!(
            r.dispatcher.pending("C"),
            [
                ("m1".to_owned(), ReportKind::Linked),
                ("m2".to_owned(), ReportKind::Linked)
            ]
        );

        r.deliver();
        assert_eq!(r.typed(), ["[runner] Mission m1 Linked"]);
        r.readiness(DeliveryReadiness::Ready { idle: false });
        r.wait(Duration::from_secs(60));
        assert_eq!(
            r.typed().len(),
            1,
            "the next report waits for the chat to be idle again"
        );
        r.readiness(DeliveryReadiness::Ready { idle: true });
        r.dispatcher
            .session_event(&r.port, "C", SessionDeliveryEvent::Idle);
        r.deliver();
        assert_eq!(
            r.typed(),
            ["[runner] Mission m1 Linked", "[runner] Mission m2 Linked"]
        );
        assert!(r.dispatcher.pending("C").is_empty());
    }

    #[test]
    fn an_unsubmitted_line_pauses_the_chat_until_it_is_cleared() {
        let mut r = Reports::new();
        r.port.0.lock().unwrap().sticky = true;
        r.dispatcher.queue("C", "m1", ReportKind::State);
        r.deliver();
        r.wait(super::super::dispatch::CONFIRM_WINDOW);
        assert_eq!(
            r.enters(),
            2,
            "one extra Enter, then the line is unsubmitted"
        );
        for _ in 0..5 {
            r.wait(Duration::from_secs(60));
        }
        assert_eq!(r.typed().len(), 1, "no second line stacks on the first");
        assert_eq!(r.dispatcher.pending("C").len(), 1);

        r.port.0.lock().unwrap().input.clear();
        r.wait(Duration::ZERO);
        assert_eq!(
            r.typed().len(),
            2,
            "cleared without a turn: the report is retried"
        );

        let mut sent = Reports::new();
        sent.port.0.lock().unwrap().sticky = true;
        sent.dispatcher.queue("C", "m1", ReportKind::State);
        sent.deliver();
        sent.wait(super::super::dispatch::CONFIRM_WINDOW);
        {
            let mut state = sent.port.0.lock().unwrap();
            state.input.clear();
            state.turn_started += 1;
        }
        sent.wait(Duration::ZERO);
        assert!(
            sent.dispatcher.pending("C").is_empty(),
            "the person sent the line: the chat has the report"
        );
        assert_eq!(sent.typed().len(), 1);
    }

    #[derive(Clone, Copy, Debug)]
    enum Leftover {
        UnverifiedThenVisible,
        UnverifiedTrackerOnly,
    }

    /// An attempt whose confirmation could not see the composer.
    fn leave_unverified_line(r: &mut Reports, leftover: Leftover) {
        r.port.0.lock().unwrap().sticky = true;
        r.dispatcher.queue("C", "m1", ReportKind::State);
        r.tick();
        r.wait(SUBMIT_DELAY);
        r.port.0.lock().unwrap().unknown = true;
        r.wait(super::super::dispatch::CONFIRM_WINDOW);
        assert_eq!(
            r.enters(),
            1,
            "{leftover:?}: no second Enter without seeing the line"
        );
        match leftover {
            Leftover::UnverifiedThenVisible => r.port.0.lock().unwrap().unknown = false,
            Leftover::UnverifiedTrackerOnly => r.port.0.lock().unwrap().unsent = true,
        }
    }

    #[test]
    fn an_unverified_line_that_is_still_there_is_never_typed_over() {
        for leftover in [
            Leftover::UnverifiedThenVisible,
            Leftover::UnverifiedTrackerOnly,
        ] {
            let mut r = Reports::new();
            leave_unverified_line(&mut r, leftover);
            r.dispatcher.queue("C", "m2", ReportKind::State);
            for _ in 0..5 {
                r.dispatcher
                    .session_event(&r.port, "C", SessionDeliveryEvent::Idle);
                r.wait(Duration::from_secs(60));
            }
            assert_eq!(r.typed().len(), 1, "{leftover:?}");
            assert_eq!(r.dispatcher.pending("C").len(), 2, "{leftover:?}");
            assert_eq!(r.port.0.lock().unwrap().rechecks, 0, "{leftover:?}");

            {
                let mut state = r.port.0.lock().unwrap();
                state.input.clear();
                state.unsent = false;
                state.unknown = false;
            }
            r.wait(Duration::ZERO);
            assert_eq!(
                r.typed(),
                ["[runner] Mission m1 State", "[runner] Mission m1 State"],
                "{leftover:?}: once the line is gone the report is retried"
            );
        }
    }

    #[test]
    fn an_unverified_line_whose_turn_starts_late_is_not_typed_again() {
        for (person_typed, prompted) in [(false, false), (true, false), (true, true)] {
            let mut r = Reports::new();
            r.dispatcher.queue("C", "m1", ReportKind::Linked);
            r.tick();
            r.wait(SUBMIT_DELAY);
            // A native Codex fork's first turn reports after the window (QA run 5).
            r.port.0.lock().unwrap().unknown = true;
            r.wait(super::super::dispatch::CONFIRM_WINDOW);
            assert_eq!(r.port.0.lock().unwrap().confirmed, 0, "unverified");
            // The composer shows the line gone and the chat busy before its turn is reported.
            r.port.0.lock().unwrap().unknown = false;
            r.readiness(DeliveryReadiness::Ready { idle: false });
            r.wait(super::super::dispatch::CONFIRM_WINDOW);
            assert_eq!(r.dispatcher.pending("C").len(), 1);
            {
                let mut state = r.port.0.lock().unwrap();
                state.turn_started += 1;
                state.prompted = prompted;
                if person_typed {
                    state.revision += 1;
                }
            }
            r.dispatcher
                .session_event(&r.port, "C", SessionDeliveryEvent::Idle);
            r.wait(Duration::from_secs(5));
            r.readiness(DeliveryReadiness::Ready { idle: true });
            r.dispatcher
                .session_event(&r.port, "C", SessionDeliveryEvent::Idle);
            r.wait(Duration::from_secs(5));
            if person_typed && !prompted {
                assert_eq!(
                    r.typed().len(),
                    2,
                    "after the person's own input the turn may be theirs: retried"
                );
            } else {
                assert_eq!(r.typed().len(), 1, "the line's own turn: not typed again");
                assert!(r.dispatcher.pending("C").is_empty());
                assert_eq!(r.port.0.lock().unwrap().confirmed, 1);
            }
        }
    }

    #[test]
    fn a_deferred_retry_keeps_the_late_turn_evidence() {
        let mut r = Reports::new();
        r.dispatcher.queue("C", "m1", ReportKind::Linked);
        r.tick();
        r.wait(SUBMIT_DELAY);
        r.port.0.lock().unwrap().unknown = true;
        r.wait(super::super::dispatch::CONFIRM_WINDOW);
        r.port.0.lock().unwrap().unknown = false;
        r.readiness(DeliveryReadiness::Ready { idle: false });
        r.wait(super::super::dispatch::CONFIRM_WINDOW);
        // A ready pass before the turn shows defers the retry without typing.
        r.lines.unknown.lock().unwrap().push("m1".into());
        r.readiness(DeliveryReadiness::Ready { idle: true });
        r.dispatcher
            .session_event(&r.port, "C", SessionDeliveryEvent::Idle);
        r.wait(Duration::ZERO);
        assert_eq!(r.typed().len(), 1);
        r.port.0.lock().unwrap().turn_started += 1;
        r.lines.unknown.lock().unwrap().clear();
        r.dispatcher
            .session_event(&r.port, "C", SessionDeliveryEvent::Idle);
        r.wait(Duration::from_secs(5));
        assert_eq!(r.typed().len(), 1, "not typed again after the deferral");
        assert!(r.dispatcher.pending("C").is_empty());
        assert_eq!(r.port.0.lock().unwrap().confirmed, 1);
    }

    #[test]
    fn a_stale_unsent_hold_without_a_leftover_is_delivered_once_rechecked() {
        let mut r = Reports::new();
        r.readiness(DeliveryReadiness::Unsent);
        r.port.0.lock().unwrap().recheck_releases = true;
        r.dispatcher.queue("C", "m1", ReportKind::State);

        r.tick();
        assert_eq!(r.port.0.lock().unwrap().rechecks, 1);
        assert_eq!(r.typed(), ["[runner] Mission m1 State"]);
        r.wait(SUBMIT_DELAY);
        r.wait(super::super::dispatch::CONFIRM_WINDOW);
        assert_eq!(r.port.0.lock().unwrap().confirmed, 1);
        assert!(r.dispatcher.pending("C").is_empty());
    }

    /// #1225: Claude Code keeps the submitted line as a transcript row at the composer's row,
    /// which reads as the line still sitting there.
    #[test]
    fn a_line_the_transcript_keeps_stops_holding_the_chat_once_its_turn_ran() {
        let mut r = Reports::new();
        r.port.0.lock().unwrap().sticky = true;
        r.dispatcher.queue("C", "m1", ReportKind::Linked);
        r.tick();
        r.wait(SUBMIT_DELAY);
        {
            let mut state = r.port.0.lock().unwrap();
            state.unsent = true;
            state.held = true;
            state.turn_started += 1;
            // A key the person pressed during the confirmation window.
            state.revision += 1;
        }
        r.wait(super::super::dispatch::CONFIRM_WINDOW);
        assert_eq!(r.port.0.lock().unwrap().confirmed, 0, "unverified");
        r.dispatcher.queue("C", "m1", ReportKind::State);
        r.wait(Duration::from_secs(60));
        assert_eq!(
            r.typed().len(),
            1,
            "held while the tracker still reads the row as the composer"
        );

        // The turn ends with the cursor back at the empty composer.
        r.port.0.lock().unwrap().unsent = false;
        r.dispatcher
            .session_event(&r.port, "C", SessionDeliveryEvent::Idle);
        r.port.0.lock().unwrap().sticky = false;
        r.deliver();
        assert_eq!(
            r.typed(),
            ["[runner] Mission m1 Linked", "[runner] Mission m1 State"]
        );
        assert!(r.dispatcher.pending("C").is_empty());
    }

    #[test]
    fn a_line_the_tracker_let_go_of_before_the_check_does_not_hold_the_chat() {
        let mut r = Reports::new();
        r.port.0.lock().unwrap().sticky = true;
        r.dispatcher.queue("C", "m1", ReportKind::Linked);
        r.tick();
        r.wait(SUBMIT_DELAY);
        {
            // The tracker held the line, then saw the empty composer before the check.
            let mut state = r.port.0.lock().unwrap();
            state.held = true;
            state.turn_started += 1;
            state.revision += 1;
        }
        r.wait(super::super::dispatch::CONFIRM_WINDOW);
        assert_eq!(r.port.0.lock().unwrap().confirmed, 0, "unverified");
        r.dispatcher.queue("C", "m1", ReportKind::State);
        r.port.0.lock().unwrap().sticky = false;
        r.dispatcher
            .session_event(&r.port, "C", SessionDeliveryEvent::Idle);
        r.wait(super::super::dispatch::CONFIRM_WINDOW);
        r.wait(SUBMIT_DELAY);
        r.wait(super::super::dispatch::CONFIRM_WINDOW);
        assert_eq!(
            r.typed(),
            ["[runner] Mission m1 Linked", "[runner] Mission m1 State"]
        );
        assert!(r.dispatcher.pending("C").is_empty());
    }

    #[test]
    fn a_turn_does_not_take_a_line_the_tracker_never_held() {
        // A turn that did not take the line, as from a scheduled wakeup, on either side of the
        // confirmation check.
        for before_check in [false, true] {
            let mut r = Reports::new();
            r.port.0.lock().unwrap().sticky = true;
            r.dispatcher.queue("C", "m1", ReportKind::State);
            r.tick();
            r.wait(SUBMIT_DELAY);
            r.port.0.lock().unwrap().revision += 1;
            if before_check {
                r.port.0.lock().unwrap().turn_started += 1;
            }
            r.wait(super::super::dispatch::CONFIRM_WINDOW);
            assert_eq!(r.port.0.lock().unwrap().confirmed, 0, "{before_check}");
            if !before_check {
                r.port.0.lock().unwrap().turn_started += 1;
            }
            r.dispatcher.queue("C", "m2", ReportKind::State);
            for _ in 0..3 {
                r.dispatcher
                    .session_event(&r.port, "C", SessionDeliveryEvent::Idle);
                r.wait(Duration::from_secs(60));
            }
            assert_eq!(r.typed().len(), 1, "nothing stacks on the line");
            assert_eq!(r.dispatcher.pending("C").len(), 2, "{before_check}");
        }
    }

    /// #1225 L2: a key in the window moved the input revision and neither the probe nor the
    /// tracker could place the line. Only a turn reporting the line as its prompt confirms it.
    #[test]
    fn a_turn_reporting_the_line_as_its_prompt_confirms_it_despite_a_key() {
        for prompted in [true, false] {
            let mut r = Reports::new();
            r.dispatcher.queue("C", "m1", ReportKind::Linked);
            r.tick();
            r.wait(SUBMIT_DELAY);
            {
                let mut state = r.port.0.lock().unwrap();
                state.unknown = true;
                state.revision += 1;
                state.turn_started += 1;
                state.prompted = prompted;
            }
            r.wait(super::super::dispatch::CONFIRM_WINDOW);
            assert_eq!(
                r.port.0.lock().unwrap().confirmed,
                usize::from(prompted),
                "prompted={prompted}"
            );
            if !prompted {
                assert_eq!(r.dispatcher.pending("C").len(), 1);
                continue;
            }
            assert!(r.dispatcher.pending("C").is_empty());
            {
                let mut state = r.port.0.lock().unwrap();
                state.unknown = false;
                state.prompted = false;
            }
            r.dispatcher
                .session_event(&r.port, "C", SessionDeliveryEvent::Idle);
            r.wait(Duration::from_secs(5));
            assert_eq!(r.typed().len(), 1, "not typed again");
            r.dispatcher.queue("C", "m1", ReportKind::State);
            r.deliver();
            assert_eq!(
                r.typed(),
                ["[runner] Mission m1 Linked", "[runner] Mission m1 State"]
            );
        }
    }

    #[test]
    fn a_prompt_reported_after_the_check_releases_a_line_the_tracker_never_held() {
        let mut r = Reports::new();
        r.port.0.lock().unwrap().sticky = true;
        r.dispatcher.queue("C", "m1", ReportKind::Linked);
        r.tick();
        r.wait(SUBMIT_DELAY);
        r.port.0.lock().unwrap().revision += 1;
        r.wait(super::super::dispatch::CONFIRM_WINDOW);
        assert_eq!(r.port.0.lock().unwrap().confirmed, 0, "unverified");
        {
            let mut state = r.port.0.lock().unwrap();
            state.turn_started += 1;
            state.prompted = true;
        }
        r.wait(super::super::dispatch::CONFIRM_WINDOW);
        assert!(r.dispatcher.pending("C").is_empty());
        assert_eq!(r.typed().len(), 1);
    }

    #[test]
    fn a_draft_hold_is_rechecked_and_released_once_the_composer_is_empty() {
        let mut r = Reports::new();
        r.readiness(DeliveryReadiness::Drafting);
        r.dispatcher.queue("C", "m1", ReportKind::State);
        r.tick();
        assert_eq!(r.port.0.lock().unwrap().rechecks, 1);
        r.dispatcher
            .session_event(&r.port, "C", SessionDeliveryEvent::Idle);
        r.wait(Duration::from_secs(60));
        assert!(r.typed().is_empty(), "a real draft still holds the report");
        assert_eq!(r.port.0.lock().unwrap().rechecks, 2);

        r.port.0.lock().unwrap().recheck_releases = true;
        r.dispatcher
            .session_event(&r.port, "C", SessionDeliveryEvent::Idle);
        r.deliver();
        assert_eq!(r.typed(), ["[runner] Mission m1 State"]);
        assert!(r.dispatcher.pending("C").is_empty());
    }

    #[test]
    fn a_stopped_chat_receives_its_report_when_it_resumes() {
        let mut r = Reports::new();
        r.readiness(DeliveryReadiness::Unavailable);
        r.dispatcher.queue("C", "m1", ReportKind::State);
        assert_eq!(r.tick(), None, "nothing to time while the chat is stopped");
        assert!(r.typed().is_empty());

        r.readiness(DeliveryReadiness::Ready { idle: true });
        r.dispatcher
            .session_event(&r.port, "C", SessionDeliveryEvent::Respawned);
        r.tick();
        assert_eq!(r.typed().len(), 1);
    }

    #[test]
    fn a_closed_chat_or_a_stale_report_sends_nothing() {
        let mut r = Reports::new();
        r.dispatcher.queue("C", "m1", ReportKind::State);
        r.tick();
        *r.lines.closed.lock().unwrap() = true;
        r.wait(SUBMIT_DELAY);
        assert!(r.dispatcher.pending("C").is_empty());
        assert_eq!(r.enters(), 0);
        assert!(
            r.port.0.lock().unwrap().reserved.is_empty(),
            "the input gate is released"
        );

        let mut stale = Reports::new();
        stale.lines.stale.lock().unwrap().push("m1".into());
        stale.dispatcher.queue("C", "m1", ReportKind::State);
        stale.dispatcher.queue("C", "m2", ReportKind::State);
        stale.tick();
        assert_eq!(stale.typed(), ["[runner] Mission m2 State"]);
        assert_eq!(
            stale.dispatcher.pending("C"),
            [("m2".to_owned(), ReportKind::State)]
        );

        let mut unknown = Reports::new();
        unknown.lines.unknown.lock().unwrap().push("m1".into());
        unknown.dispatcher.queue("C", "m1", ReportKind::Linked);
        assert_eq!(unknown.tick(), Some(unknown.now + Duration::from_secs(1)));
        assert!(unknown.typed().is_empty());
        assert_eq!(
            unknown.dispatcher.pending("C").len(),
            1,
            "a mission not read yet waits"
        );
        unknown.lines.unknown.lock().unwrap().clear();
        unknown.wait(Duration::from_secs(1));
        assert_eq!(unknown.typed(), ["[runner] Mission m1 Linked"]);

        assert_eq!(DropReason::MissionMissing.to_string(), "mission missing");
        assert_eq!(DropReason::MissionArchived.to_string(), "mission archived");
        assert_eq!(DropReason::Unlinked.to_string(), "unlinked");
        assert_eq!(
            DropReason::StateChanged(runner_core::protocol::MissionPhase::Working).to_string(),
            "state changed (Working)"
        );
    }
}
