// Mission state and reports to the linked chat (#748). The daemon derives
// one state per mission from its members' statuses and pending questions,
// so reports reach the chat while the app is closed and every client reads
// the same state. Entering Needs you, Failed, Interrupted or Settled queues a
// report for the linked chat; `router::report` delivers it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use runner_core::protocol::status::{Activity, AgentStatus, Lifecycle};

use runner_core::protocol::session::SessionRow;
use runner_core::protocol::MissionPhase;

use crate::model::{Mission, MissionStatus, Runtime, SessionStatus};
use crate::router::report::{DropReason, Line, ReportDispatcher, ReportKind, ReportSource};
use crate::router::{DeliveryActivity, Router, SessionDeliveryEvent, SessionDeliveryListener};
use crate::{repo, AppCore};

/// How long every member stays idle, with nothing pending, before a mission settles.
pub const SETTLE_WINDOW: Duration = Duration::from_secs(5);
/// Status events can arrive in bursts; the state is re-read at most this often.
const REFRESH_INTERVAL: Duration = Duration::from_millis(250);
/// A missed event still reaches the state within this long.
const HEARTBEAT: Duration = Duration::from_secs(30);
/// A failed read is retried after this long.
const REFRESH_BACKOFF: Duration = Duration::from_secs(5);

/// One member's status, as the state derivation reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Member {
    pub lifecycle: Lifecycle,
    /// The member reports Idle or Ready. Unavailable activity is no evidence of idleness.
    pub idle: bool,
    pub needs_you: bool,
    pub failed: bool,
    /// Mid-turn when runnerd stopped, and no turn since (#1187).
    pub interrupted: bool,
    /// Ended its turn with background work it will wake from still pending (#1183).
    pub background: bool,
}

impl From<&AgentStatus> for Member {
    fn from(status: &AgentStatus) -> Self {
        Self {
            lifecycle: status.lifecycle,
            idle: matches!(
                status.observation.activity,
                Activity::Idle | Activity::Ready
            ),
            needs_you: status.observation.needs_you(),
            failed: status.failed_since.is_some(),
            interrupted: status.interrupted_since.is_some(),
            background: status.observation.background,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PhaseInput {
    pub running: bool,
    pub members: Vec<Member>,
    pub pending_asks: usize,
    pub spawning: bool,
    pub delivering: bool,
}

/// The mission's state, the first that applies winning. `idle_for` is how long
/// every member has been idle with nothing pending, when that is so.
pub(crate) fn derive(input: &PhaseInput, idle_for: Option<Duration>) -> MissionPhase {
    if !input.running {
        return MissionPhase::Ended;
    }
    let live = |member: &&Member| {
        matches!(
            member.lifecycle,
            Lifecycle::Starting | Lifecycle::Resuming | Lifecycle::Running
        )
    };
    // Every member exited, cleanly or not: the mission ended until it is resumed or archived.
    if !input.members.is_empty()
        && !input.spawning
        && !input.members.iter().any(|member| live(&member))
    {
        return MissionPhase::Ended;
    }
    if input.pending_asks > 0 || input.members.iter().filter(live).any(|m| m.needs_you) {
        return MissionPhase::NeedsYou;
    }
    let crashed = input
        .members
        .iter()
        .any(|member| member.lifecycle == Lifecycle::Error);
    if crashed || input.members.iter().filter(live).any(|m| m.failed) {
        return MissionPhase::Failed;
    }
    if input.members.iter().filter(live).any(|m| m.interrupted) {
        return MissionPhase::Interrupted;
    }
    if input.spawning
        || input.delivering
        || input
            .members
            .iter()
            .filter(live)
            .any(|m| !m.idle || m.background || m.lifecycle != Lifecycle::Running)
    {
        return MissionPhase::Working;
    }
    if idle_for.is_some_and(|idle| idle >= SETTLE_WINDOW) {
        MissionPhase::Settled
    } else {
        MissionPhase::Working
    }
}

/// Whether the settle clock runs: the mission would settle given time.
pub(crate) fn quiet(input: &PhaseInput) -> bool {
    derive(input, Some(Duration::MAX)) == MissionPhase::Settled
}

pub(crate) fn phase_input(
    core: &AppCore,
    mission: &Mission,
    sessions: &[SessionRow],
    statuses: &BTreeMap<String, AgentStatus>,
    pending_asks: usize,
) -> PhaseInput {
    let delivering = core
        .routers
        .get(&mission.id)
        .is_some_and(|router| router.delivery_activity().active);
    phase_input_with_delivery(core, mission, sessions, statuses, pending_asks, delivering)
}

fn phase_input_with_delivery(
    core: &AppCore,
    mission: &Mission,
    sessions: &[SessionRow],
    statuses: &BTreeMap<String, AgentStatus>,
    pending_asks: usize,
    delivering: bool,
) -> PhaseInput {
    PhaseInput {
        running: mission.status == MissionStatus::Running && mission.archived_at.is_none(),
        members: members(sessions, statuses)
            .map(|(_, member)| member)
            .collect(),
        pending_asks,
        spawning: core.sessions.has_pending_mission_spawns(&mission.id),
        delivering,
    }
}

/// The mission's members, its non-shell roster sessions, with their statuses.
fn members<'a>(
    sessions: &'a [SessionRow],
    statuses: &'a BTreeMap<String, AgentStatus>,
) -> impl Iterator<Item = (&'a str, Member)> + 'a {
    sessions
        .iter()
        .filter(|row| !Runtime::parse(&row.runtime).is_some_and(Runtime::is_shell))
        .map(|row| {
            let member = statuses
                .get(&row.session.id)
                .map(Member::from)
                .unwrap_or(Member {
                    lifecycle: match row.session.status {
                        SessionStatus::Running => Lifecycle::Running,
                        SessionStatus::Stopped => Lifecycle::Stopped,
                        SessionStatus::Crashed => Lifecycle::Error,
                    },
                    ..Member::default()
                });
            (row.session.id.as_str(), member)
        })
}

/// The mission's pending questions: the live router's when it is mounted,
/// else a scan of its log.
fn pending_asks(core: &AppCore, mission: &Mission, router: Option<&Router>) -> usize {
    match router {
        Some(router) => router.pending_ask_count(),
        None => super::count_pending_asks_from_log(&runner_core::event_log::mission_dir(
            &core.app_data_dir,
            mission.crew_id.as_deref(),
            &mission.id,
        )),
    }
}

/// What a restart left a running mission, for its first report after boot (#1187).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Restart {
    /// A member was marked interrupted at this boot: report it once, even at the baseline.
    Interrupted,
    /// A member is still interrupted from an earlier restart, which its chat has heard.
    StillInterrupted,
    /// The mission had settled before the restart, and its chat has heard so. A turn
    /// any member starts after this log offset makes its next Settled news again.
    Settled(u64),
}

#[derive(Clone)]
struct Tracked {
    phase: MissionPhase,
    quiet_since: Option<Instant>,
    /// Members that crashed. A new one is reported even when it leaves the mission Ended.
    crashed: std::collections::BTreeSet<String>,
    /// Last observed router delivery completion sequence.
    delivery_seq: u64,
    /// A delivery ran while this mission was non-settled, so `Restart::Settled` must not
    /// backdate the fresh settle window before the mission settles.
    post_delivery: bool,
}

struct ReadState {
    mission: Mission,
    tracked: Tracked,
    read_delivery: DeliveryActivity,
    router: Option<Arc<Router>>,
}

/// The derived states. Never held across database or session-manager work,
/// so a request holding a connection can read a state at any time.
#[derive(Default)]
struct Tracking {
    missions: HashMap<String, Tracked>,
    /// The first refresh records each mission's state without reporting it.
    baselined: bool,
    /// Missions launch resume brings back, until their first reported state.
    restarts: HashMap<String, Restart>,
    refresh_due: bool,
    last_refresh: Option<Instant>,
    /// After a failed read, no refresh before this.
    backoff_until: Option<Instant>,
}

impl Tracking {
    /// The earliest a refresh may run: throttled after the last one, and backed off after a
    /// failed one.
    fn next_refresh(&self, now: Instant) -> Instant {
        [
            Some(now),
            self.last_refresh.map(|last| last + REFRESH_INTERVAL),
            self.backoff_until,
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(now)
    }

    /// The earliest settle deadline among working missions whose members are all idle.
    fn settle(&self) -> Option<Instant> {
        self.missions
            .values()
            .filter(|tracked| tracked.phase == MissionPhase::Working)
            .filter_map(|tracked| tracked.quiet_since)
            .map(|since| since + SETTLE_WINDOW)
            .min()
    }

    /// When the service next needs to re-read the states. An overdue settle waits for the
    /// throttle and backoff, so the thread never spins on a deadline it cannot act on.
    fn refresh_deadline(&self, now: Instant) -> Option<Instant> {
        let wanted = if self.refresh_due {
            Some(now)
        } else {
            self.settle()
        };
        wanted.map(|wanted| wanted.max(self.next_refresh(now)))
    }
}

#[derive(Default)]
struct Delivery {
    dispatcher: ReportDispatcher,
    listening: std::collections::HashSet<String>,
}

enum Wake {
    DeliverNow(String, String),
    Refresh,
    Session(String, SessionDeliveryEvent),
}

/// The daemon's mission states and the reports they send to linked chats.
/// Lock order: `delivery`, then `tracking`. A caller holding a database
/// connection may take `tracking` but must not take `delivery`.
#[derive(Default)]
pub struct Reports {
    tracking: Mutex<Tracking>,
    delivery: Mutex<Delivery>,
    wake: Mutex<Option<mpsc::Sender<Wake>>>,
}

impl SessionDeliveryListener for Reports {
    fn session_delivery_event(&self, session_id: &str, event: SessionDeliveryEvent) {
        self.send(Wake::Session(session_id.to_owned(), event));
    }
}

impl Reports {
    pub(crate) fn deliver_now(&self, session_id: String, action: String) {
        self.send(Wake::DeliverNow(session_id, action));
    }

    /// Wake the refresh path directly after a router's delivery activity transitions on or off.
    /// Never takes `delivery`, preserving the `delivery` → `tracking` lock order.
    pub(crate) fn wake_refresh(&self) {
        self.tracking.lock().unwrap().refresh_due = true;
        self.send(Wake::Refresh);
    }

    fn send(&self, wake: Wake) {
        if let Some(tx) = self.wake.lock().unwrap().as_ref() {
            let _ = tx.send(wake);
        }
    }

    /// The tracked state, once the service has read the mission.
    pub fn phase(&self, mission_id: &str) -> Option<MissionPhase> {
        self.tracking
            .lock()
            .unwrap()
            .missions
            .get(mission_id)
            .map(|tracked| tracked.phase)
    }

    // The log can move ahead of the throttled reports tick in either direction.
    pub(super) fn snapshot_phase(
        &self,
        id: &str,
        pending: usize,
        input: impl FnOnce() -> PhaseInput,
    ) -> MissionPhase {
        match self.phase(id) {
            Some(phase) if pending == 0 && phase != MissionPhase::NeedsYou => phase,
            _ => derive(&input(), None),
        }
    }

    /// Someone other than the chat's own agent linked the mission: the chat
    /// gets one report of the mission's current state. The caller holds no
    /// database connection.
    pub fn linked(&self, chat: &str, mission: &str) {
        let mut delivery = self.delivery.lock().unwrap();
        delivery.dispatcher.drop_mission(mission);
        delivery.dispatcher.queue(chat, mission, ReportKind::Linked);
        drop(delivery);
        self.send(Wake::Refresh);
    }

    /// The link was removed or moved: a report still waiting for the old chat
    /// is dropped. The caller holds no database connection.
    pub fn unlinked(&self, mission: &str) {
        self.delivery
            .lock()
            .unwrap()
            .dispatcher
            .drop_mission(mission);
        self.send(Wake::Refresh);
    }

    /// Boot recorded what the restart left each resumed mission. Set before the service starts.
    pub(crate) fn restarted(&self, restarts: HashMap<String, Restart>) {
        self.tracking.lock().unwrap().restarts = restarts;
    }

    #[cfg(test)]
    pub(crate) fn pending(&self, chat: &str) -> Vec<(String, ReportKind)> {
        self.delivery.lock().unwrap().dispatcher.pending(chat)
    }

    #[cfg(test)]
    pub(crate) fn queue_calls(&self) -> u64 {
        self.delivery.lock().unwrap().dispatcher.queue_calls()
    }

    #[cfg(test)]
    pub(crate) fn drain_reports(&self, mission: &str) {
        self.delivery
            .lock()
            .unwrap()
            .dispatcher
            .drop_mission(mission);
    }

    #[cfg(test)]
    fn refresh_now(&self) {
        self.tracking.lock().unwrap().refresh_due = true;
    }

    /// Start the service's thread, woken by the core's events and the linked
    /// chats' delivery events.
    pub fn start(core: AppCore) {
        let (tx, rx) = mpsc::channel();
        *core.reports.wake.lock().unwrap() = Some(tx.clone());
        let mut events = core.events.subscribe();
        std::thread::Builder::new()
            .name("mission-report-events".into())
            .spawn(move || loop {
                use tokio::sync::broadcast::error::RecvError;
                match events.blocking_recv() {
                    Ok(event) if !relevant(event.name) => continue,
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return,
                }
                if tx.send(Wake::Refresh).is_err() {
                    return;
                }
            })
            .expect("start mission report events");
        std::thread::Builder::new()
            .name("mission-reports".into())
            .spawn(move || {
                let mut deadline = Some(crate::session::clock::now());
                loop {
                    let timeout = deadline
                        .map(|deadline| {
                            deadline.saturating_duration_since(crate::session::clock::now())
                        })
                        .unwrap_or(HEARTBEAT)
                        .min(HEARTBEAT);
                    let mut request = match rx.recv_timeout(timeout) {
                        Ok(wake) => core.reports.wake_with(&core, wake),
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            core.reports.tracking.lock().unwrap().refresh_due = true;
                            None
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    };
                    while request.is_none() {
                        let Ok(wake) = rx.try_recv() else { break };
                        request = core.reports.wake_with(&core, wake);
                    }
                    deadline = core
                        .reports
                        .tick(&core, crate::session::clock::now(), request);
                }
            })
            .expect("start mission reports");
    }

    fn wake_with(&self, core: &AppCore, wake: Wake) -> Option<(String, String)> {
        match wake {
            Wake::DeliverNow(id, action) => return Some((id, action)),
            Wake::Refresh => self.tracking.lock().unwrap().refresh_due = true,
            Wake::Session(chat, event) => self.delivery.lock().unwrap().dispatcher.session_event(
                core.sessions.as_ref(),
                &chat,
                event,
            ),
        }
        None
    }

    /// Re-read the states when due, queue reports for transitions, and advance
    /// delivery. Returns when it next needs to run.
    fn tick(
        &self,
        core: &AppCore,
        now: Instant,
        mut request: Option<(String, String)>,
    ) -> Option<Instant> {
        let previous = {
            let mut tracking = self.tracking.lock().unwrap();
            (request.is_some()
                || tracking
                    .refresh_deadline(now)
                    .is_some_and(|deadline| deadline <= now))
            .then(|| {
                tracking.refresh_due = false;
                tracking.last_refresh = Some(now);
                (
                    tracking.missions.clone(),
                    tracking.baselined,
                    tracking.restarts.clone(),
                )
            })
        };
        if let Some((previous, baselined, restarts)) = previous {
            match read_states(core, &previous, &restarts, now) {
                Ok(states) => self.apply(core, previous, baselined, &restarts, states, now),
                Err(error) => {
                    request = None;
                    log::warn!("mission state refresh failed: {error}");
                    let mut tracking = self.tracking.lock().unwrap();
                    tracking.refresh_due = true;
                    tracking.backoff_until = Some(now + REFRESH_BACKOFF);
                }
            }
        }

        let mut delivery = self.delivery.lock().unwrap();
        let listener: Weak<dyn SessionDeliveryListener> = Arc::downgrade(&core.reports) as _;
        let chats: Vec<String> = delivery.dispatcher.chats().map(str::to_owned).collect();
        for chat in chats {
            if delivery.listening.insert(chat.clone()) {
                core.sessions
                    .register_delivery_listener(&chat, listener.clone());
            }
        }
        let tracking = self.tracking.lock().unwrap();
        let phases = tracking
            .missions
            .iter()
            .map(|(id, tracked)| (id.clone(), tracked.phase))
            .collect();
        let refresh = tracking.refresh_deadline(now);
        drop(tracking);
        let source = LineSource { core, phases };
        let delivery_deadline = delivery.dispatcher.advance(
            core.sessions.as_ref(),
            &source,
            now,
            request
                .as_ref()
                .map(|(id, action)| (id.as_str(), action.as_str())),
        );
        [delivery_deadline, refresh].into_iter().flatten().min()
    }

    /// Record the new states, queue a report for each transition into a
    /// reported state, and announce the changes. After a restart, a mission's
    /// first reported state is reported only when it is news (#1187).
    fn apply(
        &self,
        core: &AppCore,
        previous: HashMap<String, Tracked>,
        baselined: bool,
        restarts: &HashMap<String, Restart>,
        mut states: Vec<ReadState>,
        now: Instant,
    ) {
        let mut changed = Vec::new();
        let mut reports = Vec::new();
        let mut consumed_restarts = Vec::new();
        for state in &states {
            let mission = &state.mission;
            let tracked = &state.tracked;
            let before = previous.get(&mission.id);
            let phase_changed = before.map(|before| before.phase) != Some(tracked.phase);
            if phase_changed {
                changed.push(mission.id.clone());
            }
            let restart = restarts.get(&mission.id).copied();
            let first_reading = !(baselined || before.is_some());
            if first_reading
                && !(restart == Some(Restart::Interrupted)
                    && tracked.phase == MissionPhase::Interrupted)
            {
                continue;
            }
            // A crash is reported even when it leaves no member running and the mission Ended.
            let crashed = !first_reading
                && tracked
                    .crashed
                    .iter()
                    .any(|id| !before.is_some_and(|before| before.crashed.contains(id)));
            let kind = if crashed {
                ReportKind::Crashed
            } else if phase_changed && tracked.phase.reported() {
                if let Some(restart) = restart {
                    let carried = match (restart, tracked.phase) {
                        (Restart::StillInterrupted, MissionPhase::Interrupted) => true,
                        (Restart::Settled(offset), MissionPhase::Settled) => {
                            !super::interrupt::turn_since(core, mission, offset)
                        }
                        _ => false,
                    };
                    // A settled mission keeps its carry until a member works, so members
                    // resuming one at a time cannot make its quiet look like news.
                    if !(carried && matches!(restart, Restart::Settled(_))) {
                        consumed_restarts.push(mission.id.clone());
                    }
                    if carried {
                        continue;
                    }
                }
                ReportKind::State
            } else {
                continue;
            };
            if let Some(chat) = mission
                .linked_chat
                .as_ref()
                .filter(|chat| chat.reports && !chat.archived)
            {
                reports.push((
                    chat.session_id.clone(),
                    mission.id.clone(),
                    tracked.phase,
                    kind,
                ));
            }
        }
        // Resolve any router mounted since `read_states` before taking `tracking`, so the
        // pre-commit check under `tracking` stays lock-free.
        for state in &mut states {
            let new_settled = state.tracked.phase == MissionPhase::Settled
                && previous.get(&state.mission.id).map(|b| b.phase) != Some(MissionPhase::Settled);
            if new_settled && state.router.is_none() {
                state.router = core.routers.get(&state.mission.id);
            }
        }
        let gone: Vec<String> = previous
            .keys()
            .filter(|id| !states.iter().any(|state| &state.mission.id == *id))
            .cloned()
            .collect();
        {
            let mut tracking = self.tracking.lock().unwrap();
            let mut vetoed = std::collections::HashSet::new();
            let mut vetoed_unchanged = std::collections::HashSet::new();
            for state in &mut states {
                let before_phase = previous.get(&state.mission.id).map(|b| b.phase);
                if state.tracked.phase == MissionPhase::Settled
                    && before_phase != Some(MissionPhase::Settled)
                {
                    let latest = state
                        .router
                        .as_ref()
                        .map(|router| router.delivery_activity())
                        .unwrap_or_default();
                    if latest.active || latest.seq != state.read_delivery.seq {
                        // Sample the clock after observing the moved sequence so a slow refresh
                        // cannot backdate the fresh post-delivery quiet window to tick start.
                        let observed_at = now.max(crate::session::clock::now());
                        state.tracked.phase = MissionPhase::Working;
                        state.tracked.quiet_since = (!latest.active).then_some(observed_at);
                        state.tracked.delivery_seq = latest.seq;
                        state.tracked.post_delivery = true;
                        vetoed.insert(state.mission.id.clone());
                        if before_phase == Some(MissionPhase::Working) {
                            vetoed_unchanged.insert(state.mission.id.clone());
                        }
                    }
                }
            }
            if !vetoed.is_empty() {
                changed.retain(|id| !vetoed_unchanged.contains(id));
                reports.retain(|(_, id, _, _)| !vetoed.contains(id));
                consumed_restarts.retain(|id| !vetoed.contains(id));
            }
            tracking.missions = states
                .into_iter()
                .map(|state| (state.mission.id, state.tracked))
                .collect();
            tracking.baselined = true;
            tracking.backoff_until = None;
            for id in consumed_restarts.iter().chain(&gone) {
                tracking.restarts.remove(id);
            }
        }
        for (chat, mission, phase, kind) in &reports {
            log::info!("mission {mission} is {phase:?}; reporting {kind:?} to chat {chat}");
        }
        {
            let mut delivery = self.delivery.lock().unwrap();
            for id in &gone {
                delivery.dispatcher.drop_mission(id);
            }
            for (chat, mission, _, kind) in reports {
                delivery.dispatcher.queue(&chat, &mission, kind);
            }
        }
        for mission_id in changed {
            core.events.emit(
                "mission/changed",
                &serde_json::json!({ "mission_id": mission_id }),
            );
        }
    }
}

/// Every unarchived mission's state, read without holding the service's locks.
fn read_states(
    core: &AppCore,
    previous: &HashMap<String, Tracked>,
    restarts: &HashMap<String, Restart>,
    now: Instant,
) -> crate::error::Result<Vec<ReadState>> {
    let statuses = crate::ops::session::session_status_snapshot(core)?;
    let mission_rows = {
        let conn = core.db.get()?;
        repo::mission::list(&conn, None)?
            .into_iter()
            .map(|mission| {
                let sessions =
                    crate::ops::session::list_for_mission(&conn, &core.app_data_dir, &mission.id);
                (mission, sessions)
            })
            .collect::<Vec<_>>()
    };
    let mut states = Vec::new();
    for (mission, sessions) in mission_rows {
        let sessions = match sessions {
            Ok(sessions) => sessions,
            Err(error) => {
                // Keep the last state, but a mission that cannot be read does not settle.
                log::warn!("mission {} state unavailable: {error}", mission.id);
                if let Some(tracked) = previous.get(&mission.id) {
                    let quiet_since = None;
                    let tracked = Tracked {
                        quiet_since,
                        ..tracked.clone()
                    };
                    states.push(ReadState {
                        mission,
                        tracked,
                        read_delivery: DeliveryActivity::default(),
                        router: None,
                    });
                }
                continue;
            }
        };
        let router = core.routers.get(&mission.id);
        let delivery = router
            .as_ref()
            .map(|router| router.delivery_activity())
            .unwrap_or_default();
        let asks = pending_asks(core, &mission, router.as_deref());
        let before = previous.get(&mission.id);
        let already_settled = before.is_some_and(|tracked| tracked.phase == MissionPhase::Settled);
        let base_input =
            phase_input_with_delivery(core, &mission, &sessions, &statuses, asks, false);
        let members_quiet = quiet(&base_input);
        let (phase, quiet_since, post_delivery) = if already_settled && members_quiet {
            (
                MissionPhase::Settled,
                before.and_then(|tracked| tracked.quiet_since),
                false,
            )
        } else {
            let input = PhaseInput {
                delivering: delivery.active,
                ..base_input
            };
            let delivery_moved = delivery.seq != before.map_or(0, |tracked| tracked.delivery_seq);
            let post_delivery = delivery.active
                || delivery_moved
                || before.is_some_and(|tracked| tracked.post_delivery);
            let quiet_since = quiet(&input).then(|| {
                if delivery_moved {
                    // Sample after reading the moved sequence so DB/log latency before this read
                    // never shortens the fresh five-second post-delivery window.
                    now.max(crate::session::clock::now())
                } else {
                    before
                        .and_then(|tracked| tracked.quiet_since)
                        .unwrap_or_else(|| {
                            if post_delivery {
                                now
                            } else {
                                match restarts.get(&mission.id) {
                                    // Settled before the restart and nobody has worked since: it stays Settled.
                                    Some(Restart::Settled(offset))
                                        if !super::interrupt::turn_since(
                                            core, &mission, *offset,
                                        ) =>
                                    {
                                        now.checked_sub(SETTLE_WINDOW).unwrap_or(now)
                                    }
                                    _ => now,
                                }
                            }
                        })
                }
            });
            let phase = derive(
                &input,
                quiet_since.map(|since| now.saturating_duration_since(since)),
            );
            (
                phase,
                quiet_since,
                post_delivery && phase != MissionPhase::Settled,
            )
        };
        let crashed = members(&sessions, &statuses)
            .filter(|(_, member)| member.lifecycle == Lifecycle::Error)
            .map(|(id, _)| id.to_owned())
            .collect();
        states.push(ReadState {
            mission,
            tracked: Tracked {
                phase,
                quiet_since,
                crashed,
                delivery_seq: delivery.seq,
                post_delivery,
            },
            read_delivery: delivery,
            router,
        });
    }
    Ok(states)
}

fn relevant(name: &str) -> bool {
    matches!(
        name,
        "session/status"
            | "session/exit"
            | "session/spawned"
            | "session/archived"
            | "session/updated"
            | "event/appended"
            | "mission/changed"
    )
}

struct LineSource<'a> {
    core: &'a AppCore,
    phases: HashMap<String, MissionPhase>,
}

impl ReportSource for LineSource<'_> {
    fn line(&self, chat: &str, mission: &str, kind: ReportKind) -> Line {
        let Ok(conn) = self.core.db.get() else {
            return Line::Wait;
        };
        let mission = match repo::mission::get(&conn, mission) {
            Ok(Some(mission)) => mission,
            Ok(None) => return Line::Drop(DropReason::MissionMissing),
            Err(_) => return Line::Wait,
        };
        if mission.archived_at.is_some() {
            return Line::Drop(DropReason::MissionArchived);
        }
        let linked = mission
            .linked_chat
            .as_ref()
            .filter(|linked| linked.session_id == chat && linked.reports && !linked.archived);
        if linked.is_none() {
            return Line::Drop(DropReason::Unlinked);
        }
        let Some(mut phase) = self.phases.get(&mission.id).copied() else {
            return Line::Wait;
        };
        if phase == MissionPhase::NeedsYou && kind != ReportKind::Crashed {
            drop(conn);
            let Ok(status) = super::feed::mission_status(self.core, &mission.id) else {
                return Line::Wait;
            };
            if let Some(current) = status.phase.filter(|p| *p != phase) {
                if kind == ReportKind::State {
                    return Line::Drop(DropReason::StateChanged(current));
                }
                phase = current;
            }
        }
        line(&mission, phase, kind).map_or(Line::Drop(DropReason::StateChanged(phase)), Line::Send)
    }

    fn chat_open(&self, chat: &str) -> bool {
        let Ok(conn) = self.core.db.get() else {
            return true;
        };
        match repo::session::get_direct(&conn, chat) {
            Ok(Some(chat)) => chat.row.archived_at.is_none(),
            Ok(None) => false,
            Err(_) => true,
        }
    }
}

const INTERRUPTED: &str = "was interrupted by a Runner restart";

/// The one-line pointer a report types into the chat. It carries no mission
/// content beyond the title.
pub(crate) fn line(mission: &Mission, phase: MissionPhase, kind: ReportKind) -> Option<String> {
    let what = match (kind, phase) {
        (ReportKind::Crashed, _) => "failed".to_owned(),
        (ReportKind::State, MissionPhase::NeedsYou) => "needs you".to_owned(),
        (ReportKind::State, MissionPhase::Failed) => "failed".to_owned(),
        (ReportKind::State, MissionPhase::Interrupted) => INTERRUPTED.to_owned(),
        (ReportKind::State, MissionPhase::Settled) => "settled".to_owned(),
        (
            ReportKind::State,
            MissionPhase::Working | MissionPhase::Ended | MissionPhase::Unknown,
        ) => return None,
        (ReportKind::Linked, phase) => format!(
            "is now linked to this chat; it {}",
            match phase {
                MissionPhase::NeedsYou => "needs you",
                MissionPhase::Failed => "failed",
                MissionPhase::Interrupted => INTERRUPTED,
                MissionPhase::Working | MissionPhase::Unknown => "is working",
                MissionPhase::Settled => "settled",
                MissionPhase::Ended => "ended",
            }
        ),
    };
    let title = mission
        .title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Some(format!(
        "[runner] Mission {id} \"{title}\" {what}. Read it with runner mission show {id}.",
        id = mission.id
    ))
}

#[cfg(test)]
mod tests;
