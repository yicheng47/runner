use super::*;

// A startup paint can go quiet before the first answer. Give output-only runtimes
// a separate startup grace, then require the normal idle window after their last byte.
const STARTUP_OUTPUT_GRACE: Duration = Duration::from_secs(10);
// Release a pending first turn that never shows any start signal so a member
// cannot stay silently held in Starting forever.
pub(super) const FIRST_TURN_START_DEADLINE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StartupTimeoutReason {
    FirstTurnDeadline,
    WindowsPaste(Duration),
}

impl StartupTimeoutReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::FirstTurnDeadline => "first_turn_deadline",
            Self::WindowsPaste(_) => "windows_paste_timeout",
        }
    }

    fn warning_secs(self) -> u64 {
        match self {
            Self::FirstTurnDeadline => FIRST_TURN_START_DEADLINE.as_secs(),
            Self::WindowsPaste(timeout) => timeout.as_secs().max(1),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TimedOutStartup {
    pub(super) runtime: String,
    pub(super) reports_only: bool,
    pub(super) seen_program_status: bool,
    pub(super) seen_hook: bool,
    pub(super) seen_first_output: bool,
    pub(super) reason: StartupTimeoutReason,
}

pub(super) struct StartupDelivery {
    pub(super) runtime: String,
    /// A direct chat's gate holds only reports to it (#748); it has no inbox.
    pub(super) reports_only: bool,
    trust_cleared: bool,
    hooks: bool,
    waits_for_program_status: bool,
    status_hooks_enabled: bool,
    program_status: bool,
    seen_program_status: bool,
    seen_hook: bool,
    seen_hook_turn: bool,
    seen_working: bool,
    seen_outcome: bool,
    pending_turn: bool,
    started: Instant,
    first_output: Option<Instant>,
    // Anchors the 60s first-turn deadline window so waiting >60s on a folder-trust
    // prompt never triggers an immediate timeout against stale pre-trust output.
    first_turn_deadline_start: Option<Instant>,
    last_output: Option<Instant>,
    working: bool,
    active_working: bool,
}

impl StartupDelivery {
    #[cfg(test)]
    pub(super) fn new(runtime: &str, pending_turn: bool, now: Instant) -> Self {
        Self::new_with_adapter(
            runtime,
            crate::runtimes::for_key(runtime),
            pending_turn,
            now,
        )
    }

    pub(super) fn new_with_adapter(
        runtime: &str,
        adapter: &dyn crate::runtimes::RuntimeAdapter,
        pending_turn: bool,
        now: Instant,
    ) -> Self {
        let hooks = adapter.startup_delivery_uses_hooks(pending_turn);
        let waits_for_program_status =
            adapter.startup_delivery_waits_for_program_status(pending_turn);
        Self {
            runtime: runtime.to_owned(),
            reports_only: false,
            trust_cleared: true,
            hooks,
            waits_for_program_status,
            status_hooks_enabled: true,
            program_status: false,
            seen_program_status: false,
            seen_hook: false,
            seen_hook_turn: false,
            seen_working: false,
            seen_outcome: false,
            pending_turn,
            started: now,
            first_output: None,
            first_turn_deadline_start: None,
            last_output: None,
            working: false,
            active_working: false,
        }
    }

    /// A direct agent chat's gate after a spawn: a report waits until the agent is
    /// ready, as a slot's notice does, so it never lands before the agent reads its
    /// input or in a quiet startup screen such as a folder-trust prompt.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn for_reports(runtime: &str, pending_turn: bool, now: Instant) -> Self {
        Self::for_reports_with_adapter(
            runtime,
            crate::runtimes::for_key(runtime),
            pending_turn,
            now,
        )
    }

    pub(super) fn for_reports_with_adapter(
        runtime: &str,
        adapter: &dyn crate::runtimes::RuntimeAdapter,
        pending_turn: bool,
        now: Instant,
    ) -> Self {
        Self {
            reports_only: true,
            trust_cleared: false,
            ..Self::new_with_adapter(runtime, adapter, pending_turn, now)
        }
    }

    /// The same gate for a start that meets no folder-trust screen: a conversation
    /// actually resumed or forked, in a folder trusted when it first ran, or a fresh
    /// start whose runtime has already decided the folder's trust. A runtime that
    /// sends no startup hook there opens it once startup output settles (unless a
    /// first turn is pending); from the agent's first hook, the hooks decide, first
    /// turn included.
    pub(super) fn for_trusted_reports(runtime: &str, pending_turn: bool, now: Instant) -> Self {
        Self::for_trusted_reports_with_adapter(
            runtime,
            crate::runtimes::for_key(runtime),
            pending_turn,
            now,
        )
    }

    pub(super) fn for_trusted_reports_with_adapter(
        runtime: &str,
        adapter: &dyn crate::runtimes::RuntimeAdapter,
        pending_turn: bool,
        now: Instant,
    ) -> Self {
        let gate = Self::for_reports_with_adapter(runtime, adapter, pending_turn, now);
        let reopen_signal = adapter.startup_hook_on_reopen();
        Self {
            trust_cleared: true,
            hooks: gate.hooks && (pending_turn || reopen_signal),
            waits_for_program_status: gate.waits_for_program_status
                && (pending_turn || reopen_signal),
            ..gate
        }
    }

    pub(super) fn with_status_hooks(mut self, enabled: bool) -> Self {
        self.status_hooks_enabled = enabled;
        self.hooks &= enabled;
        self
    }

    pub(super) fn status_hooks_enabled(&self) -> bool {
        self.status_hooks_enabled
    }

    pub(super) fn pending_turn(&self) -> bool {
        self.pending_turn
    }

    pub(super) fn bridge_failed(&mut self) {
        self.hooks = false;
        self.waits_for_program_status = false;
        self.program_status = false;
        self.working = false;
        self.active_working = false;
    }

    fn clear_trust(&mut self) {
        if !self.trust_cleared {
            self.trust_cleared = true;
            self.first_turn_deadline_start = None;
        }
    }

    pub(super) fn program_session_started(&mut self) {
        self.seen_hook = true;
        self.clear_trust();
        if !self.pending_turn {
            self.waits_for_program_status = false;
        }
    }

    pub(super) fn program_turn_confirmed(&mut self) {
        self.seen_hook = true;
        self.seen_hook_turn = true;
        self.clear_trust();
    }

    pub(super) fn record_program_status_received(&mut self) {
        self.seen_program_status = true;
    }

    pub(super) fn program_turn_finished(&mut self) -> bool {
        self.seen_hook = true;
        self.clear_trust();
        if !self.hooks && !self.program_status && !self.working {
            self.waits_for_program_status = false;
            return true;
        }
        false
    }

    pub(super) fn program_root_session_finished(&mut self) -> bool {
        self.seen_hook = true;
        self.clear_trust();
        if !self.hooks && !self.active_working {
            self.waits_for_program_status = false;
            return true;
        }
        false
    }

    pub(super) fn identity_bridge_unavailable(&mut self) {
        if self.trust_cleared {
            self.waits_for_program_status = false;
        }
    }

    pub(super) fn outcome_source_unavailable(&mut self) {
        if self.trust_cleared {
            self.waits_for_program_status = false;
        }
    }

    pub(super) fn observation(
        &mut self,
        observation: &super::super::status::AgentObservation,
    ) -> bool {
        if observation.outcome.is_some() {
            self.seen_outcome = true;
        }
        if observation.source == ObservationSource::Hook {
            self.seen_hook = true;
            if !observation.needs_you() {
                self.clear_trust();
            }
            if self.reports_only {
                self.hooks = true;
            }
            if observation.activity == Activity::Working {
                self.seen_working = true;
            }
            self.active_working = observation.activity == Activity::Working;
            self.working = self.active_working || observation.needs_you();
            return self.hooks
                && !self.working
                && matches!(observation.activity, Activity::Idle | Activity::Ready)
                && (!self.pending_turn || observation.outcome.is_some());
        }
        if !self.hooks
            && (observation.program_status.is_some()
                || matches!(
                    observation.outcome,
                    Some(
                        super::super::status::TurnOutcome::Interrupted
                            | super::super::status::TurnOutcome::Failed
                    )
                ))
        {
            if observation.program_status.is_some() {
                self.program_status = true;
                self.seen_program_status = true;
            }
            if !observation.needs_you() {
                self.clear_trust();
            }
            if observation.activity == Activity::Working {
                self.seen_working = true;
            }
            self.active_working = observation.activity == Activity::Working;
            self.working = self.active_working || observation.needs_you();
            return !self.working
                && observation.activity == Activity::Idle
                && (!self.pending_turn || observation.outcome.is_some() || self.seen_working);
        }
        if self.program_status {
            self.program_status = false;
            self.working = false;
            self.active_working = false;
        }
        false
    }

    pub(super) fn restart_deadline(&mut self) {
        self.first_turn_deadline_start = None;
    }

    pub(super) fn output(&mut self, bytes: &[u8], now: Instant) {
        if !bytes.is_empty() {
            self.first_output.get_or_insert(now);
            if self.trust_cleared {
                self.first_turn_deadline_start.get_or_insert(now);
            }
            self.last_output = Some(now);
        }
    }

    pub(super) fn output_settled(&self, now: Instant) -> bool {
        !self.hooks
            && !self.waits_for_program_status
            && !self.program_status
            && !self.working
            && self.first_output.is_some_and(|first| {
                now.duration_since(first.max(self.started)) >= STARTUP_OUTPUT_GRACE
            })
            && self.last_output.is_some_and(|last| {
                now.duration_since(last) >= super::super::pty_runtime::DEFAULT_IDLE_THRESHOLD
            })
    }

    fn first_turn_started(&self) -> bool {
        self.seen_working || self.seen_hook_turn || self.seen_outcome
    }

    pub(super) fn first_turn_timed_out(&mut self, now: Instant) -> bool {
        if !self.trust_cleared || !self.pending_turn || self.first_turn_started() {
            return false;
        }
        if self.first_output.is_none() {
            return false;
        }
        let deadline_start = *self.first_turn_deadline_start.get_or_insert(now);
        now.saturating_duration_since(deadline_start) >= FIRST_TURN_START_DEADLINE
    }

    fn timed_out_info(&self, reason: StartupTimeoutReason) -> TimedOutStartup {
        TimedOutStartup {
            runtime: self.runtime.clone(),
            reports_only: self.reports_only,
            seen_program_status: self.seen_program_status,
            seen_hook: self.seen_hook,
            seen_first_output: self.first_output.is_some(),
            reason,
        }
    }
}

impl SessionManager {
    pub(super) fn startup_output(
        &self,
        session_id: &str,
        launch: &Arc<AtomicBool>,
        bytes: &[u8],
        now: Instant,
    ) {
        let Some(session) = self.session_state(session_id) else {
            return;
        };
        let mut session = session.lock().unwrap();
        if let Some(handle) = session
            .handle
            .as_mut()
            .filter(|handle| Arc::ptr_eq(launch, &handle.stop))
        {
            if let Some(startup) = handle.startup.as_mut() {
                startup.output(bytes, now);
            }
        }
    }

    pub(super) fn release_settled_startup(
        &self,
        session_id: &str,
        launch: &Arc<AtomicBool>,
        now: Instant,
    ) {
        let Some(session) = self.session_state(session_id) else {
            return;
        };
        let (ready, timed_out, sink) = {
            let mut session = session.lock().unwrap();
            if session.killed
                || launch.load(Ordering::Acquire)
                || session.codex_input.blocks_input()
            {
                return;
            }
            let Some(handle) = session
                .handle
                .as_mut()
                .filter(|handle| Arc::ptr_eq(launch, &handle.stop))
            else {
                return;
            };
            let outcome = if let Some(startup) = handle.startup.as_mut() {
                if startup.output_settled(now) {
                    Some(None)
                } else if startup.first_turn_timed_out(now) {
                    Some(Some(
                        startup.timed_out_info(StartupTimeoutReason::FirstTurnDeadline),
                    ))
                } else {
                    None
                }
            } else {
                None
            };
            match outcome {
                Some(timed_out) => {
                    handle.startup = None;
                    #[cfg(test)]
                    if let Some(info) = timed_out.as_ref() {
                        session.last_startup_timeout = Some(info.clone());
                    }
                    let sink = timed_out
                        .as_ref()
                        .filter(|info| !info.reports_only)
                        .and_then(|_| session.mission_status_sink.clone());
                    (true, timed_out, sink)
                }
                None => (false, None, None),
            }
        };
        if let Some(info) = timed_out {
            Self::report_stalled_first_turn(session_id, &info, sink.as_ref());
        }
        if ready {
            self.notify_delivery_event(session_id, router::SessionDeliveryEvent::StartupReady);
        }
    }

    pub(super) fn release_stalled_first_turn(
        &self,
        session_id: &str,
        launch: &Arc<AtomicBool>,
        reason: StartupTimeoutReason,
    ) -> bool {
        let Some(session) = self.session_state(session_id) else {
            return false;
        };
        let (timed_out, sink) = {
            let mut session = session.lock().unwrap();
            if session.killed
                || launch.load(Ordering::Acquire)
                || session.codex_input.blocks_input()
            {
                return false;
            }
            let Some(handle) = session
                .handle
                .as_mut()
                .filter(|handle| Arc::ptr_eq(launch, &handle.stop))
            else {
                return false;
            };
            let Some(startup) = handle.startup.as_ref().filter(|startup| {
                startup.trust_cleared && startup.pending_turn && !startup.first_turn_started()
            }) else {
                return false;
            };
            let info = startup.timed_out_info(reason);
            handle.startup = None;
            #[cfg(test)]
            {
                session.last_startup_timeout = Some(info.clone());
            }
            let sink = (!info.reports_only)
                .then(|| session.mission_status_sink.clone())
                .flatten();
            (Some(info), sink)
        };
        if let Some(info) = timed_out {
            Self::report_stalled_first_turn(session_id, &info, sink.as_ref());
            self.notify_delivery_event(session_id, router::SessionDeliveryEvent::StartupReady);
            return true;
        }
        false
    }

    #[cfg(test)]
    pub(super) fn last_startup_timeout(&self, session_id: &str) -> Option<TimedOutStartup> {
        self.session_state(session_id)
            .and_then(|session| session.lock().unwrap().last_startup_timeout.clone())
    }

    fn report_stalled_first_turn(
        session_id: &str,
        info: &TimedOutStartup,
        sink: Option<&ForwarderEmitCtx>,
    ) {
        log::warn!(
            "startup first-turn gate timed out: session={session_id} runtime={} reason={} program_status={} hook={} first_output={}",
            info.runtime,
            info.reason.as_str(),
            info.seen_program_status,
            info.seen_hook,
            info.seen_first_output,
        );
        if let Some(sink) = sink {
            sink.append_mission_warning(format!(
                "@{}'s first turn was not confirmed within {}s; Runner is delivering its messages anyway. Check its terminal.",
                sink.handle,
                info.reason.warning_secs(),
            ));
        }
    }
}
