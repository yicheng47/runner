use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use runner_core::model::{EventDraft, SignalType};
use runner_terminal::delivery_probe::{InputProbe, ProbeState};

use super::{
    Backlog, DeliveryPolicy, DeliveryReadiness, DeliveryReservation, DeliverySnapshot, Indicator,
    Router, SessionDeliveryEvent, SUBMIT_DELAY,
};

const REDELIVERY_INTERVAL: Duration = Duration::from_secs(30);
const REDELIVERY_BACKOFF: Duration = Duration::from_secs(120);
pub(crate) const CONFIRM_WINDOW: Duration = Duration::from_millis(1500);
const INPUT_CLEAR_GRACE: Duration = Duration::from_millis(500);

pub(crate) enum Input {
    Backlog {
        handle: String,
        initial_backlog: bool,
    },
    Session {
        session_id: String,
        event: SessionDeliveryEvent,
    },
    DeliverNow {
        session_id: String,
        action: String,
    },
    RosterChanged,
    Stop,
}

/// Snapshot of active inbox delivery state for a mission's router.
/// `active` is true while any member has an attempt or blocking delivery write in flight;
/// `seq` advances monotonically whenever the last active delivery ends or is cancelled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DeliveryActivity {
    pub active: bool,
    pub seq: u64,
}

const DELIVERY_COUNT_BITS: u32 = 16;
const DELIVERY_COUNT_MASK: u64 = (1 << DELIVERY_COUNT_BITS) - 1;

#[derive(Default)]
pub(super) struct DeliveryTracker {
    state: AtomicU64,
    listener: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl DeliveryTracker {
    pub(super) fn snapshot(&self) -> DeliveryActivity {
        let raw = self.state.load(Ordering::Acquire);
        DeliveryActivity {
            active: (raw & DELIVERY_COUNT_MASK) != 0,
            seq: raw >> DELIVERY_COUNT_BITS,
        }
    }

    pub(super) fn set_listener(&self, listener: impl Fn() + Send + Sync + 'static) {
        *self.listener.lock().unwrap() = Some(Arc::new(listener));
    }

    pub(super) fn begin(self: &Arc<Self>) -> ActiveDelivery {
        let mut current = self.state.load(Ordering::Acquire);
        let transitioned = loop {
            let count = current & DELIVERY_COUNT_MASK;
            assert!(
                count < DELIVERY_COUNT_MASK,
                "active delivery count overflow"
            );
            let next = (current & !DELIVERY_COUNT_MASK) | (count + 1);
            match self.state.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break count == 0,
                Err(actual) => current = actual,
            }
        };
        if transitioned {
            self.notify();
        }
        ActiveDelivery {
            tracker: Arc::clone(self),
        }
    }

    fn end(&self) {
        let mut current = self.state.load(Ordering::Acquire);
        let transitioned = loop {
            let count = current & DELIVERY_COUNT_MASK;
            debug_assert!(count > 0, "active delivery count underflow");
            if count == 0 {
                return;
            }
            let next_count = count - 1;
            let seq = current >> DELIVERY_COUNT_BITS;
            let next_seq = if next_count == 0 {
                seq.wrapping_add(1)
            } else {
                seq
            };
            let next = (next_seq << DELIVERY_COUNT_BITS) | next_count;
            match self.state.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break next_count == 0,
                Err(actual) => current = actual,
            }
        };
        if transitioned {
            self.notify();
        }
    }

    fn notify(&self) {
        let listener = self.listener.lock().unwrap().clone();
        if let Some(listener) = listener {
            listener();
        }
    }
}

pub(super) struct ActiveDelivery {
    tracker: Arc<DeliveryTracker>,
}

impl Drop for ActiveDelivery {
    fn drop(&mut self) {
        self.tracker.end();
    }
}

struct Attempt {
    through: String,
    token: u64,
    deadline: Instant,
    snapshot: Option<DeliverySnapshot>,
    probe: InputProbe,
    enter: Enter,
    _delivery: ActiveDelivery,
}

#[derive(PartialEq, Eq)]
enum Enter {
    Pending,
    Failed,
    Sent,
    Retried,
}

/// A notice whose attempt ended without confirmation and may still sit in the composer;
/// `seen` once the probe has found it there, `tracked` once the input tracker has.
struct Unsent {
    through: String,
    snapshot: DeliverySnapshot,
    probe: InputProbe,
    seen: bool,
    tracked: bool,
    // A clear can precede the runtime's prompt report. Keep the ID without holding the composer.
    released: bool,
}

struct Hold {
    reason: DeliveryReadiness,
    since: Instant,
    warned: bool,
}

#[derive(Default)]
struct Subscriber {
    session_id: String,
    notified_through: Option<String>,
    wanted: bool,
    attempt: Option<Attempt>,
    retry: Option<Instant>,
    last_attempt: Option<Instant>,
    warned: bool,
    indicator: Indicator,
    unsent: Option<Unsent>,
    pause_check: Option<Instant>,
    input_cleared: bool,
    nudged: bool,
    hold: Option<Hold>,
    mid_turn: bool,
}

pub(crate) struct Dispatcher {
    subscribers: HashMap<String, Subscriber>,
    redelivery: Instant,
    stopped: bool,
}

impl Dispatcher {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            subscribers: HashMap::new(),
            redelivery: now + REDELIVERY_INTERVAL,
            stopped: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn notified_through(&self, handle: &str) -> Option<&str> {
        self.subscribers.get(handle)?.notified_through.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn hold_reason(&self, handle: &str) -> Option<DeliveryReadiness> {
        self.subscribers
            .get(handle)?
            .hold
            .as_ref()
            .map(|hold| hold.reason)
    }

    /// All timing is driven by the caller's clock. Port calls never hold router state.
    pub(crate) fn advance(
        &mut self,
        router: &Router,
        input: Option<Input>,
        now: Instant,
    ) -> Option<Instant> {
        let (sessions, backlogs, revisions) = {
            let state = router.state.lock().unwrap();
            (
                state.session_by_handle.clone(),
                state.backlogs.clone(),
                state.backlog_revision.clone(),
            )
        };
        self.subscribers.retain(|handle, subscriber| {
            let Some(session_id) = sessions.get(handle) else {
                Self::clear(router, handle, subscriber);
                return false;
            };
            if session_id != &subscriber.session_id {
                Self::clear(router, handle, subscriber);
                *subscriber = Subscriber {
                    session_id: session_id.clone(),
                    wanted: true,
                    ..Default::default()
                };
            }
            true
        });
        for (handle, session_id) in sessions {
            // Wait for the backlog input so initial replay can seed the warning state.
            self.subscribers
                .entry(handle)
                .or_insert_with(|| Subscriber {
                    session_id,
                    ..Default::default()
                });
        }
        let mut reconcile = now >= self.redelivery;
        if reconcile {
            self.redelivery = now + REDELIVERY_INTERVAL;
        }
        let mut requested = None;
        match input {
            Some(Input::DeliverNow { session_id, action }) => {
                requested = Some((session_id, action))
            }
            Some(Input::Stop) => {
                self.stopped = true;
                for (handle, subscriber) in &mut self.subscribers {
                    Self::clear(router, handle, subscriber);
                }
                return None;
            }
            Some(Input::Backlog {
                handle,
                initial_backlog,
            }) => {
                if let Some(subscriber) = self.subscribers.get_mut(&handle) {
                    subscriber.wanted = subscriber.due(backlogs.get(&handle)).is_some();
                    if initial_backlog
                        && subscriber.wanted
                        && router.injector.delivery_readiness(&subscriber.session_id)
                            == DeliveryReadiness::Unavailable
                    {
                        subscriber.warned = true;
                    }
                }
            }
            Some(Input::Session { session_id, event }) => {
                for subscriber in self
                    .subscribers
                    .values_mut()
                    .filter(|s| s.session_id == session_id)
                {
                    if matches!(
                        event,
                        SessionDeliveryEvent::Idle | SessionDeliveryEvent::SilenceIdle
                    ) && std::mem::take(&mut subscriber.mid_turn)
                    {
                        if let Some(hold) = subscriber
                            .hold
                            .as_mut()
                            .filter(|hold| hold.reason == DeliveryReadiness::Unsent)
                        {
                            hold.since = now;
                        }
                    }
                    match event {
                        SessionDeliveryEvent::Idle => {
                            reconcile = true;
                            subscriber.nudged = true;
                        }
                        // Our own ignored Enter redraws the composer, which silence detection
                        // reports as a turn that ends two seconds later.
                        SessionDeliveryEvent::SilenceIdle => {
                            reconcile = true;
                            subscriber.nudged |= subscriber.last_attempt.is_none_or(|last| {
                                now.saturating_duration_since(last) >= REDELIVERY_INTERVAL
                            });
                        }
                        SessionDeliveryEvent::InputCleared => {
                            subscriber.input_cleared = true;
                            subscriber.retry = Some(now + INPUT_CLEAR_GRACE)
                        }
                        SessionDeliveryEvent::Exited | SessionDeliveryEvent::Respawned => {
                            subscriber.indicator.update(
                                router.injector.as_ref(),
                                &session_id,
                                0,
                                None,
                            );
                            let delivery = subscriber.attempt.take().map(|attempt| {
                                log::info!("router attempt outcome=Unverified mission={} session={session_id} runtime={} reason={event:?}", router.mission_id, attempt.snapshot.as_ref().map(|s| s.runtime.as_str()).unwrap_or("unknown"));
                                router.injector.finish_delivery(&session_id, attempt.token);
                                attempt._delivery
                            });
                            *subscriber = Subscriber {
                                session_id: session_id.clone(),
                                wanted: true,
                                ..Default::default()
                            };
                            drop(delivery);
                        }
                        SessionDeliveryEvent::ReadinessChanged => {
                            subscriber.retry = Some(now + INPUT_CLEAR_GRACE);
                            subscriber.nudged = true;
                        }
                        SessionDeliveryEvent::StartupReady
                        | SessionDeliveryEvent::InputQueueDrained => subscriber.retry = None,
                        SessionDeliveryEvent::DeliveryFinished
                        | SessionDeliveryEvent::IndicatorChanged => {}
                    }
                }
            }
            _ => {}
        }
        if self.stopped {
            return None;
        }
        for (handle, subscriber) in &mut self.subscribers {
            let backlog = backlogs.get(handle);
            let unread = backlog.map_or(0, |b| b.unread);
            if subscriber.retry.is_some_and(|deadline| now >= deadline) {
                subscriber.retry = None;
            }
            if let Some(mut attempt) = subscriber.attempt.take() {
                if now < attempt.deadline {
                    subscriber.attempt = Some(attempt);
                } else if attempt.enter == Enter::Pending {
                    if let Some(current) = router.injector.delivery_snapshot(&subscriber.session_id)
                    {
                        attempt.probe.locate(&current.rows);
                    }
                    let submitted = router.injector.inject_reserved(
                        &subscriber.session_id,
                        attempt.token,
                        b"\r",
                    );
                    router
                        .injector
                        .finish_delivery(&subscriber.session_id, attempt.token);
                    attempt.enter = if matches!(submitted, Ok(true)) {
                        Enter::Sent
                    } else {
                        Enter::Failed
                    };
                    attempt.deadline = now + CONFIRM_WINDOW;
                    if let Err(error) = submitted {
                        log::warn!(
                            "notification Enter failed session={}: {error}",
                            subscriber.session_id
                        );
                    }
                    subscriber.attempt = Some(attempt);
                } else {
                    let current = router.injector.delivery_snapshot(&subscriber.session_id);
                    let unchanged = attempt.snapshot.as_ref().zip(current.as_ref()).is_some_and(
                        |(before, current)| {
                            before.generation == current.generation
                                && before.input_revision == current.input_revision
                        },
                    );
                    let state = current
                        .as_ref()
                        .map(|current| attempt.probe.state(&current.rows))
                        .unwrap_or(ProbeState::Unknown);
                    // A moved composer reads as cleared to the probe while the tracker still holds our text.
                    let unsent = current.as_ref().is_some_and(|current| current.unsent);
                    let turn_started = attempt.snapshot.as_ref().zip(current.as_ref()).is_some_and(
                        |(before, current)| {
                            before.generation == current.generation
                                && current.turn_started != before.turn_started
                        },
                    );
                    let prompted =
                        turn_started && current.as_ref().is_some_and(|current| current.prompted);
                    let outcome = if prompted {
                        "Confirmed"
                    } else if !unchanged {
                        "Unverified"
                    } else if attempt.enter != Enter::Failed
                        && (turn_started || (state == ProbeState::Cleared && !unsent))
                    {
                        "Confirmed"
                    } else if (state == ProbeState::Present || unsent)
                        && attempt.enter != Enter::Retried
                        && subscriber.due(backlog).is_some()
                    {
                        let retried = attempt.snapshot.as_ref().is_some_and(|snapshot| {
                            matches!(
                                router.injector.resubmit(
                                    &subscriber.session_id,
                                    snapshot,
                                    &attempt.probe
                                ),
                                Ok(true)
                            )
                        });
                        if retried {
                            attempt.enter = Enter::Retried;
                            attempt.deadline = now + CONFIRM_WINDOW;
                            subscriber.attempt = Some(attempt);
                            continue;
                        }
                        let still_unchanged = attempt
                            .snapshot
                            .as_ref()
                            .zip(
                                router
                                    .injector
                                    .delivery_snapshot(&subscriber.session_id)
                                    .as_ref(),
                            )
                            .is_some_and(|(before, current)| {
                                before.generation == current.generation
                                    && before.input_revision == current.input_revision
                                    && (current.unsent
                                        || attempt.probe.state(&current.rows)
                                            == ProbeState::Present)
                            });
                        if still_unchanged {
                            "Unsubmitted"
                        } else {
                            "Unverified"
                        }
                    } else if state == ProbeState::Present || unsent {
                        "Unsubmitted"
                    } else {
                        "Unverified"
                    };
                    let runtime = current
                        .as_ref()
                        .or(attempt.snapshot.as_ref())
                        .map(|snapshot| snapshot.runtime.as_str())
                        .unwrap_or("unknown");
                    log::info!("router attempt outcome={outcome} mission={} session={} handle=@{handle} runtime={runtime}", router.mission_id, subscriber.session_id);
                    let delivery = attempt._delivery;
                    if outcome == "Confirmed" {
                        subscriber.notified_through = Some(attempt.through);
                        if let Some(snapshot) = &attempt.snapshot {
                            router
                                .injector
                                .confirm_delivery(&subscriber.session_id, snapshot);
                        }
                        let draft = EventDraft::signal(
                            router.crew_id.as_deref(),
                            &router.mission_id,
                            handle,
                            SignalType::new("session_status"),
                            serde_json::json!({"state":"busy"}),
                        );
                        if let Err(error) = router
                            .injector
                            .synthesize_wake_busy(&subscriber.session_id, draft)
                        {
                            log::warn!("publish confirmed delivery busy: {error}");
                        }
                        Self::hold(router, handle, subscriber, None, unread, now);
                    } else if let Some(snapshot) = attempt.snapshot {
                        subscriber.unsent = Some(Unsent {
                            through: attempt.through,
                            snapshot,
                            probe: attempt.probe,
                            seen: false,
                            released: false,
                            tracked: unsent || current.as_ref().is_some_and(|current| current.held),
                        });
                        subscriber.pause_check = Some(now + CONFIRM_WINDOW);
                        subscriber.nudged = false;
                    }
                    subscriber.retry = Some(now + SUBMIT_DELAY);
                    drop(delivery);
                }
            }
            let backoff_passed = subscriber
                .last_attempt
                .is_none_or(|last| now.saturating_duration_since(last) >= REDELIVERY_BACKOFF);
            if let Some(mut unsent) = subscriber.unsent.take() {
                let current = router.injector.delivery_snapshot(&subscriber.session_id);
                let own = current.as_ref().is_some_and(|current| {
                    current.generation == unsent.snapshot.generation
                        && current.input_revision == unsent.snapshot.input_revision
                });
                let state = current
                    .as_ref()
                    .map(|current| unsent.probe.state(&current.rows))
                    .unwrap_or(ProbeState::Unknown);
                let tracked = current.as_ref().is_some_and(|current| current.unsent);
                let started = current.as_ref().is_some_and(|current| {
                    current.generation == unsent.snapshot.generation
                        && current.turn_started != unsent.snapshot.turn_started
                });
                if !unsent.released && state == ProbeState::Present {
                    unsent.seen = true;
                    subscriber.input_cleared = false;
                }
                unsent.tracked |= tracked || current.as_ref().is_some_and(|current| current.held);
                let readiness = router.injector.delivery_readiness(&subscriber.session_id);
                // As for reports, a turn that reported the notice as its prompt, or whose notice
                // the tracker let go of, took it (#1225).
                let prompted = current.as_ref().is_some_and(|current| current.prompted);
                unsent.released |= (started && (prompted || (unsent.tracked && !tracked)))
                    || (state == ProbeState::Cleared && !tracked)
                    || (state == ProbeState::Unknown
                        && unsent.seen
                        && subscriber.input_cleared
                        && matches!(
                            readiness,
                            DeliveryReadiness::Ready { .. }
                                | DeliveryReadiness::Working
                                | DeliveryReadiness::Unconfirmed
                        ));
                if !unsent.released && (unsent.seen || tracked) {
                    // Typing again would stack a second notice on this one (#753).
                    let opportunity = subscriber.retry.is_none()
                        && (std::mem::take(&mut subscriber.nudged)
                            || (reconcile && backoff_passed));
                    if opportunity
                        && own
                        && subscriber.due(backlog).is_some()
                        && matches!(
                            readiness,
                            DeliveryReadiness::Ready { .. }
                                | DeliveryReadiness::Working
                                | DeliveryReadiness::Unconfirmed
                                | DeliveryReadiness::Unsent
                                | DeliveryReadiness::Drafting
                        )
                    {
                        if let Some(current) = current {
                            let delivery = router.begin_delivery();
                            match router.injector.resubmit(
                                &subscriber.session_id,
                                &current,
                                &unsent.probe,
                            ) {
                                Ok(true) => {
                                    log::info!("router resubmitted unsent notice mission={} session={} handle=@{handle}", router.mission_id, subscriber.session_id);
                                    subscriber.last_attempt = Some(now);
                                    subscriber.pause_check = None;
                                    subscriber.attempt = Some(Attempt {
                                        through: unsent.through,
                                        token: current.generation,
                                        deadline: now + CONFIRM_WINDOW,
                                        snapshot: Some(current),
                                        probe: unsent.probe,
                                        enter: Enter::Retried,
                                        _delivery: delivery,
                                    });
                                    continue;
                                }
                                Ok(false) => {}
                                Err(error) => log::warn!(
                                    "resubmit unsent notice failed session={}: {error}",
                                    subscriber.session_id
                                ),
                            }
                        }
                    }
                    subscriber.unsent = Some(unsent);
                    subscriber.pause_check = Some(now + CONFIRM_WINDOW);
                    Self::hold(
                        router,
                        handle,
                        subscriber,
                        subscriber.due(backlog).map(|_| DeliveryReadiness::Unsent),
                        unread,
                        now,
                    );
                    continue;
                }
                if started && prompted {
                    log::info!(
                        "router attempt outcome=ConfirmedLate mission={} session={} handle=@{handle} runtime={}",
                        router.mission_id, subscriber.session_id, unsent.snapshot.runtime
                    );
                    router
                        .injector
                        .confirm_delivery(&subscriber.session_id, &unsent.snapshot);
                    subscriber.notified_through = Some(unsent.through);
                } else if !unsent.released || unread > 0 {
                    subscriber.unsent = Some(unsent);
                }
                if subscriber.pause_check.take().is_some()
                    && subscriber
                        .hold
                        .as_ref()
                        .is_some_and(|hold| hold.reason == DeliveryReadiness::Unsent)
                {
                    Self::hold(router, handle, subscriber, None, unread, now);
                }
            }
            subscriber.nudged = false;
            if subscriber.due(backlog).is_none() {
                subscriber.wanted = false;
                Self::hold(router, handle, subscriber, None, 0, now);
                continue;
            }
            if let Some((_, action)) = requested
                .as_ref()
                .filter(|(id, _)| id == &subscriber.session_id)
            {
                let revision = revisions.get(handle).copied().unwrap_or_default();
                if let Some(input) = subscriber.indicator.take(action, revision) {
                    let policy = subscriber.policy();
                    if let Some((token, mid_turn)) =
                        router
                            .injector
                            .reserve_now(&subscriber.session_id, policy, input)
                    {
                        Self::start_notice(
                            router,
                            handle,
                            subscriber,
                            token,
                            mid_turn,
                            Some(revision),
                            now,
                        );
                    }
                }
                continue;
            }
            if reconcile && subscriber.attempt.is_none() && !subscriber.wanted && backoff_passed {
                match Self::readiness(router, subscriber, unread) {
                    DeliveryReadiness::Ready { idle } => {
                        subscriber.wanted = idle;
                        Self::hold(
                            router,
                            handle,
                            subscriber,
                            (!idle).then_some(DeliveryReadiness::Ready { idle }),
                            unread,
                            now,
                        );
                    }
                    DeliveryReadiness::Working => {
                        subscriber.wanted = false;
                        Self::hold(router, handle, subscriber, None, unread, now);
                    }
                    DeliveryReadiness::Unavailable => {}
                    readiness => {
                        Self::hold(router, handle, subscriber, Some(readiness), unread, now);
                    }
                }
            }
            if !subscriber.wanted
                || subscriber.attempt.is_some()
                || subscriber.retry.is_some_and(|deadline| now < deadline)
            {
                continue;
            }
            subscriber.retry = None;
            let readiness = Self::readiness(router, subscriber, unread);
            Self::hold(
                router,
                handle,
                subscriber,
                (!matches!(
                    readiness,
                    DeliveryReadiness::Ready { idle: true } | DeliveryReadiness::Working
                ))
                .then_some(readiness),
                unread,
                now,
            );
            match readiness {
                DeliveryReadiness::Ready { idle: true } | DeliveryReadiness::Working => {
                    if let Ok(DeliveryReservation::Ready(token)) =
                        router.injector.reserve_delivery(&subscriber.session_id)
                    {
                        Self::start_notice(
                            router,
                            handle,
                            subscriber,
                            token,
                            readiness == DeliveryReadiness::Working,
                            None,
                            now,
                        );
                    } else {
                        subscriber.retry = Some(now + REDELIVERY_INTERVAL);
                    }
                }
                DeliveryReadiness::RecentlyTyping(delay) => subscriber.retry = Some(now + delay),
                DeliveryReadiness::Unavailable if !subscriber.warned => {
                    subscriber.warned = true;
                    router.warn(format!(
                        "delivery to @{handle} queued until the session resumes"
                    ));
                }
                _ => {}
            }
        }
        let mut deadline = self.redelivery;
        for (handle, subscriber) in &mut self.subscribers {
            let unread = subscriber.due(backlogs.get(handle)).map_or(0, |b| b.unread);
            let port = router.injector.as_ref();
            let id = &subscriber.session_id;
            let resubmitting = subscriber
                .attempt
                .as_ref()
                .is_some_and(|attempt| attempt.enter == Enter::Retried)
                && subscriber
                    .indicator
                    .published
                    .as_ref()
                    .is_some_and(|hold| hold.reason == super::DeliveryReason::Unsubmitted);
            let paused = subscriber.pause_check.is_some() || resubmitting;
            if (subscriber.attempt.is_some() && !resubmitting)
                || (!paused
                    && (unread == 0
                        || subscriber.retry.is_some()
                        || (!subscriber.wanted && subscriber.hold.is_none())))
            {
                subscriber.indicator.update(port, id, 0, None);
                continue;
            }
            let mut readiness = port.delivery_readiness(id);
            if paused
                && (unread == 0 || readiness != DeliveryReadiness::NeedsYou)
                && !matches!(
                    readiness,
                    DeliveryReadiness::Unavailable
                        | DeliveryReadiness::Pending
                        | DeliveryReadiness::Starting
                )
            {
                readiness = DeliveryReadiness::Unsent;
            }
            if let Some(delay) = subscriber.indicator.refresh(
                port,
                id,
                subscriber.policy(),
                unread,
                revisions.get(handle).copied().unwrap_or_default(),
                readiness,
            ) {
                deadline = deadline.min(now + delay);
            }
        }
        Some(
            self.subscribers
                .values()
                .flat_map(|subscriber| {
                    subscriber
                        .retry
                        .into_iter()
                        .chain(subscriber.attempt.as_ref().map(|a| a.deadline))
                        .chain(subscriber.pause_check)
                })
                .fold(deadline, Instant::min),
        )
    }

    fn start_notice(
        router: &Router,
        handle: &str,
        subscriber: &mut Subscriber,
        token: u64,
        mid_turn: bool,
        requested_revision: Option<u64>,
        now: Instant,
    ) {
        let snapshot = router.injector.delivery_snapshot(&subscriber.session_id);
        let due = {
            let state = router.state.lock().unwrap();
            let due = subscriber.due(state.backlogs.get(handle));
            if due.is_none() {
                subscriber.wanted = false;
            }
            due.filter(|backlog| {
                state.session_by_handle.get(handle) == Some(&subscriber.session_id)
                    && requested_revision.is_none_or(|revision| {
                        state
                            .backlog_revision
                            .get(handle)
                            .copied()
                            .unwrap_or_default()
                            == revision
                            && !state.projecting_backlogs.contains_key(handle)
                            && !state.changed_backlogs.contains(handle)
                            && subscriber
                                .indicator
                                .published
                                .as_ref()
                                .is_some_and(|hold| hold.count == backlog.unread)
                    })
            })
            .cloned()
        };
        let Some(Backlog { unread, last_id }) = due else {
            router
                .injector
                .finish_delivery(&subscriber.session_id, token);
            return;
        };
        let body = format!("[inbox] {unread} new messages — run `runner msg read` to view.");
        let delivery = router.begin_delivery();
        match router
            .injector
            .inject_reserved(&subscriber.session_id, token, body.as_bytes())
        {
            Ok(true) => {
                subscriber.wanted = false;
                subscriber.unsent = None;
                subscriber.last_attempt = Some(now);
                subscriber.mid_turn = mid_turn;
                subscriber.attempt = Some(Attempt {
                    through: last_id,
                    token,
                    deadline: router.injector.now() + SUBMIT_DELAY,
                    probe: InputProbe::new(
                        snapshot
                            .as_ref()
                            .map(|s| s.rows.clone())
                            .unwrap_or_default(),
                        &body,
                    ),
                    snapshot,
                    enter: Enter::Pending,
                    _delivery: delivery,
                });
            }
            _ => {
                router
                    .injector
                    .finish_delivery(&subscriber.session_id, token);
                subscriber.retry = Some(now + REDELIVERY_INTERVAL);
            }
        }
    }

    /// An unsent notice or draft that no unconfirmed attempt of ours left behind is re-checked
    /// against the composer before it holds a member with unread messages.
    fn readiness(router: &Router, subscriber: &Subscriber, unread: usize) -> DeliveryReadiness {
        let readiness = router.injector.delivery_readiness(&subscriber.session_id);
        if !matches!(
            readiness,
            DeliveryReadiness::Unsent | DeliveryReadiness::Drafting
        ) || unread == 0
            || subscriber.unsent.as_ref().is_some_and(|u| !u.released)
            || subscriber.attempt.is_some()
        {
            return readiness;
        }
        router.injector.recheck_composer(&subscriber.session_id);
        router.injector.delivery_readiness(&subscriber.session_id)
    }

    /// Log each change of the reason delivery is held, and warn once a hold with unread messages
    /// outlasts the redelivery backoff. A working member is a hold that never warns.
    fn hold(
        router: &Router,
        handle: &str,
        subscriber: &mut Subscriber,
        reason: Option<DeliveryReadiness>,
        unread: usize,
        now: Instant,
    ) {
        let reason = reason.map(|reason| match reason {
            DeliveryReadiness::RecentlyTyping(_) => {
                DeliveryReadiness::RecentlyTyping(Duration::ZERO)
            }
            reason => reason,
        });
        if subscriber.hold.as_ref().map(|hold| hold.reason) != reason {
            if let Some(previous) = subscriber.hold.take() {
                log::info!(
                    "router delivery released session={} handle=@{handle} reason={:?}",
                    subscriber.session_id,
                    previous.reason
                );
            }
            if let Some(reason) = reason {
                log::info!(
                    "router delivery held session={} handle=@{handle} reason={reason:?}",
                    subscriber.session_id
                );
                subscriber.hold = Some(Hold {
                    reason,
                    since: now,
                    warned: false,
                });
            }
        }
        // An ignored mid-turn notice may wait for the turn to end before it can submit.
        let mid_turn = subscriber.mid_turn;
        let Some(hold) = subscriber.hold.as_mut().filter(|hold| {
            !(hold.warned || (hold.reason == DeliveryReadiness::Unsent && mid_turn))
                && unread > 0
                && now.saturating_duration_since(hold.since) >= REDELIVERY_BACKOFF
        }) else {
            return;
        };
        let words = match hold.reason {
            DeliveryReadiness::Unsent => "its inbox notice is still unsubmitted in its terminal",
            DeliveryReadiness::Drafting => "an unsent draft is in its terminal",
            DeliveryReadiness::NeedsYou => "it is waiting for a response to its prompt",
            DeliveryReadiness::RecentlyTyping(_) => "someone keeps typing in its terminal",
            DeliveryReadiness::InFlight => "earlier input to its terminal has not finished",
            DeliveryReadiness::Unconfirmed => "it shows busy but its agent has not reported a turn",
            // A working member's long turn is not a stall. An unavailable session has its own
            // queued warning, and a hooked first turn stays Starting until it ends.
            DeliveryReadiness::Ready { .. }
            | DeliveryReadiness::Working
            | DeliveryReadiness::Unavailable
            | DeliveryReadiness::Pending
            | DeliveryReadiness::Starting => return,
        };
        hold.warned = true;
        router.warn(format!("delivery to @{handle} is held: {words}"));
    }

    fn clear(router: &Router, handle: &str, subscriber: &mut Subscriber) {
        let delivery = subscriber.attempt.take().map(|attempt| {
            log::info!("router attempt outcome=Unverified mission={} session={} handle=@{handle} runtime={} reason=Unmounted", router.mission_id, subscriber.session_id, attempt.snapshot.as_ref().map(|s| s.runtime.as_str()).unwrap_or("unknown"));
            router
                .injector
                .finish_delivery(&subscriber.session_id, attempt.token);
            attempt._delivery
        });
        subscriber
            .indicator
            .update(router.injector.as_ref(), &subscriber.session_id, 0, None);
        drop(delivery);
    }
}

impl Subscriber {
    fn due<'a>(&self, backlog: Option<&'a Backlog>) -> Option<&'a Backlog> {
        backlog.filter(|b| {
            b.unread > 0
                && self
                    .notified_through
                    .as_ref()
                    .is_none_or(|id| b.last_id > *id)
        })
    }

    fn policy(&self) -> DeliveryPolicy {
        if self.wanted {
            DeliveryPolicy::NewInbox
        } else {
            DeliveryPolicy::IdleInbox
        }
    }
}

pub(super) struct Driver {
    tx: mpsc::Sender<Input>,
    thread: JoinHandle<()>,
}

impl Driver {
    pub(super) fn start(
        router: Weak<Router>,
        tx: mpsc::Sender<Input>,
        rx: mpsc::Receiver<Input>,
    ) -> Self {
        let thread = std::thread::Builder::new()
            .name("mission-dispatch".into())
            .spawn(move || {
                let mut dispatcher = Dispatcher::new(Instant::now());
                let mut input = Some(Input::RosterChanged);
                loop {
                    let Some(router) = router.upgrade() else {
                        return;
                    };
                    let deadline = dispatcher.advance(&router, input, Instant::now());
                    drop(router);
                    let Some(deadline) = deadline else {
                        return;
                    };
                    input =
                        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                            Ok(input) => Some(input),
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        };
                }
            })
            .expect("start mission dispatcher");
        Self { tx, thread }
    }
    pub(super) fn stop(self) {
        let _ = self.tx.send(Input::Stop);
        if self.thread.thread().id() != std::thread::current().id() {
            let _ = self.thread.join();
        }
    }
}
