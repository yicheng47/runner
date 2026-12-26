use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{App, Bounds, Global, Pixels, Task, WindowId};

/// Quiet delay after an eligible pane is ready (or after recent user input)
/// before probing and presenting a first-time tip.
pub(crate) const QUIET_OPPORTUNITY_DELAY: Duration = Duration::from_millis(1_000);

/// Visible auto-dismiss duration for an anchored first-time tip, counting only
/// non-hovered visible time.
pub(crate) const VISIBLE_TIP_DURATION: Duration = Duration::from_millis(8_000);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum TipId {
    SplitFiles,
}

impl TipId {
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::SplitFiles => "split-files",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TipTarget {
    pub(crate) tab_id: String,
    pub(crate) pane_id: String,
    pub(crate) session_id: String,
    pub(crate) folder: PathBuf,
}

/// Process-wide ownership lease ensuring only one window presents a first-time
/// tip at a time.
#[derive(Default)]
pub(crate) struct FirstTimeTipCoordinator {
    active: Option<(WindowId, TipId)>,
}

impl Global for FirstTimeTipCoordinator {}

impl FirstTimeTipCoordinator {
    pub(crate) fn try_claim(window_id: WindowId, tip: TipId, cx: &mut App) -> bool {
        let state = cx.default_global::<Self>();
        match state.active {
            None => {
                state.active = Some((window_id, tip));
                true
            }
            Some((owner, active_tip)) => owner == window_id && active_tip == tip,
        }
    }

    pub(crate) fn release(window_id: WindowId, tip: Option<TipId>, cx: &mut App) -> bool {
        if !cx.has_global::<Self>() {
            return false;
        }
        let state = cx.global_mut::<Self>();
        if let Some((owner, active_tip)) = state.active {
            if owner == window_id && tip.is_none_or(|expected| expected == active_tip) {
                state.active = None;
                return true;
            }
        }
        false
    }

    pub(crate) fn is_blocked_for(window_id: WindowId, cx: &App) -> bool {
        cx.try_global::<Self>()
            .and_then(|state| state.active)
            .is_some_and(|(owner, _)| owner != window_id)
    }

    #[cfg(test)]
    pub(crate) fn active_owner(cx: &App) -> Option<(WindowId, TipId)> {
        cx.try_global::<Self>().and_then(|state| state.active)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum VisibleTipTimerAction {
    NoChange,
    Cancel,
    ExpireNow,
    Schedule { generation: u64, delay: Duration },
}

#[derive(Clone, Debug)]
pub(crate) struct VisibleTipTimer {
    remaining: Duration,
    running_since: Option<Instant>,
    hovered: bool,
    generation: u64,
}

impl VisibleTipTimer {
    pub(crate) fn new(duration: Duration) -> Self {
        Self {
            remaining: duration,
            running_since: None,
            hovered: false,
            generation: 0,
        }
    }

    pub(crate) fn start(&mut self, now: Instant) -> Option<(u64, Duration)> {
        if self.hovered || self.running_since.is_some() {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.running_since = Some(now);
        Some((self.generation, self.remaining))
    }

    pub(crate) fn set_hovered(&mut self, hovered: bool, now: Instant) -> VisibleTipTimerAction {
        if self.hovered == hovered {
            return VisibleTipTimerAction::NoChange;
        }
        self.hovered = hovered;
        if hovered {
            if let Some(started_at) = self.running_since.take() {
                self.remaining = self
                    .remaining
                    .saturating_sub(now.saturating_duration_since(started_at));
                self.generation = self.generation.wrapping_add(1);
            }
            VisibleTipTimerAction::Cancel
        } else {
            self.generation = self.generation.wrapping_add(1);
            if self.remaining.is_zero() {
                VisibleTipTimerAction::ExpireNow
            } else {
                self.running_since = Some(now);
                VisibleTipTimerAction::Schedule {
                    generation: self.generation,
                    delay: self.remaining,
                }
            }
        }
    }

    pub(crate) fn is_current(&self, generation: u64) -> bool {
        !self.hovered && self.running_since.is_some() && self.generation == generation
    }

    #[cfg(test)]
    pub(crate) fn is_hovered(&self) -> bool {
        self.hovered
    }

    #[cfg(test)]
    pub(crate) fn remaining_at(&self, now: Instant) -> Duration {
        match self.running_since {
            Some(started_at) if !self.hovered => self
                .remaining
                .saturating_sub(now.saturating_duration_since(started_at)),
            _ => self.remaining,
        }
    }
}

pub(crate) struct VisibleTipState {
    pub(crate) tip: TipId,
    pub(crate) instance_id: u64,
    pub(crate) target: TipTarget,
    pub(crate) painted: Rc<Cell<bool>>,
    pub(crate) recorded_seen: bool,
    pub(crate) card_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(crate) caret_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(crate) timer: VisibleTipTimer,
    pub(crate) timer_started: bool,
}

impl VisibleTipState {
    pub(crate) fn contains_point(&self, position: gpui::Point<Pixels>) -> bool {
        self.card_bounds
            .get()
            .is_some_and(|bounds| bounds.contains(&position))
            || self
                .caret_bounds
                .get()
                .is_some_and(|bounds| bounds.contains(&position))
    }
}

#[derive(Default)]
pub(crate) enum TipPhase {
    #[default]
    Idle,
    Scheduled {
        tip: TipId,
        generation: u64,
        target: TipTarget,
    },
    Probing {
        tip: TipId,
        generation: u64,
        target: TipTarget,
    },
    Visible(VisibleTipState),
}

#[derive(Default)]
pub(crate) struct FirstTimeTipState {
    pub(crate) window_id: Option<WindowId>,
    pub(crate) phase: TipPhase,
    pub(crate) next_generation: u64,
    pub(crate) next_instance_id: u64,
    pub(crate) last_user_activity_at: Option<Instant>,
    pub(crate) last_unavailable_target: Option<TipTarget>,
    pub(crate) schedule_task: Option<Task<()>>,
    pub(crate) probe_task: Option<Task<()>>,
    pub(crate) visible_timer_task: Option<Task<()>>,
    #[cfg(test)]
    pub(crate) probe_gates: std::collections::VecDeque<crate::test_support::StagedReplyGate>,
    #[cfg(test)]
    pub(crate) probe_count: usize,
}

impl FirstTimeTipState {
    pub(crate) fn new(window_id: WindowId) -> Self {
        Self {
            window_id: Some(window_id),
            ..Self::default()
        }
    }
    pub(crate) fn next_generation(&mut self) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1);
        self.next_generation
    }

    pub(crate) fn next_instance_id(&mut self) -> u64 {
        self.next_instance_id = self.next_instance_id.wrapping_add(1);
        self.next_instance_id
    }

    pub(crate) fn visible(&self) -> Option<&VisibleTipState> {
        match &self.phase {
            TipPhase::Visible(state) => Some(state),
            _ => None,
        }
    }

    pub(crate) fn visible_mut(&mut self) -> Option<&mut VisibleTipState> {
        match &mut self.phase {
            TipPhase::Visible(state) => Some(state),
            _ => None,
        }
    }

    pub(crate) fn cancel_tasks(&mut self) {
        self.schedule_task = None;
        self.probe_task = None;
        self.visible_timer_task = None;
    }

    pub(crate) fn remaining_quiet_delay(&self, now: Instant) -> Duration {
        match self.last_user_activity_at {
            Some(last) => {
                QUIET_OPPORTUNITY_DELAY.saturating_sub(now.saturating_duration_since(last))
            }
            None => Duration::ZERO,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_tip_timer_pauses_on_hover_and_resumes_remaining_time() {
        let t0 = Instant::now();
        let mut timer = VisibleTipTimer::new(VISIBLE_TIP_DURATION);
        let (gen1, delay1) = timer.start(t0).expect("initial start schedules countdown");
        assert_eq!(delay1, Duration::from_millis(8_000));
        assert!(timer.is_current(gen1));

        let t1 = t0 + Duration::from_millis(2_500);
        assert_eq!(timer.set_hovered(true, t1), VisibleTipTimerAction::Cancel);
        assert!(!timer.is_current(gen1));
        assert_eq!(
            timer.remaining_at(t1 + Duration::from_secs(30)),
            Duration::from_millis(5_500)
        );
        // Redundant hover is a no-op.
        assert_eq!(
            timer.set_hovered(true, t1 + Duration::from_secs(5)),
            VisibleTipTimerAction::NoChange
        );

        let t2 = t1 + Duration::from_secs(12);
        let VisibleTipTimerAction::Schedule {
            generation: gen2,
            delay: delay2,
        } = timer.set_hovered(false, t2)
        else {
            panic!("leaving hover must resume remaining countdown");
        };
        assert_ne!(gen1, gen2);
        assert_eq!(delay2, Duration::from_millis(5_500));
        assert!(!timer.is_current(gen1));
        assert!(timer.is_current(gen2));

        let t3 = t2 + Duration::from_millis(5_500);
        assert_eq!(timer.set_hovered(true, t3), VisibleTipTimerAction::Cancel);
        assert_eq!(timer.remaining_at(t3), Duration::ZERO);
        assert_eq!(
            timer.set_hovered(false, t3 + Duration::from_secs(1)),
            VisibleTipTimerAction::ExpireNow
        );
    }

    #[test]
    fn visible_tip_timer_stays_paused_if_hovered_before_start() {
        let t0 = Instant::now();
        let mut timer = VisibleTipTimer::new(VISIBLE_TIP_DURATION);
        assert_eq!(timer.set_hovered(true, t0), VisibleTipTimerAction::Cancel);
        assert_eq!(timer.start(t0 + Duration::from_millis(50)), None);
        assert_eq!(
            timer.remaining_at(t0 + Duration::from_secs(10)),
            VISIBLE_TIP_DURATION
        );

        let VisibleTipTimerAction::Schedule { delay, .. } =
            timer.set_hovered(false, t0 + Duration::from_secs(10))
        else {
            panic!("leaving hover must schedule full duration");
        };
        assert_eq!(delay, VISIBLE_TIP_DURATION);
    }

    #[test]
    fn coordinator_enforces_single_window_ownership_until_release() {
        let cx = gpui::TestAppContext::single();
        let w1 = WindowId::from(1u64);
        let w2 = WindowId::from(2u64);

        cx.update(|cx| {
            assert!(!FirstTimeTipCoordinator::is_blocked_for(w1, cx));
            assert!(FirstTimeTipCoordinator::try_claim(
                w1,
                TipId::SplitFiles,
                cx
            ));
            // Same owner reclaiming the same tip is idempotent.
            assert!(FirstTimeTipCoordinator::try_claim(
                w1,
                TipId::SplitFiles,
                cx
            ));
            // Another window is blocked and cannot claim.
            assert!(FirstTimeTipCoordinator::is_blocked_for(w2, cx));
            assert!(!FirstTimeTipCoordinator::is_blocked_for(w1, cx));
            assert!(!FirstTimeTipCoordinator::try_claim(
                w2,
                TipId::SplitFiles,
                cx
            ));
            // Wrong window cannot release w1's claim.
            assert!(!FirstTimeTipCoordinator::release(w2, None, cx));
            assert_eq!(
                FirstTimeTipCoordinator::active_owner(cx),
                Some((w1, TipId::SplitFiles))
            );
            // Owner release frees w2 to claim.
            assert!(FirstTimeTipCoordinator::release(
                w1,
                Some(TipId::SplitFiles),
                cx
            ));
            assert!(!FirstTimeTipCoordinator::release(w1, None, cx));
            assert_eq!(FirstTimeTipCoordinator::active_owner(cx), None);
            assert!(!FirstTimeTipCoordinator::is_blocked_for(w2, cx));
            assert!(FirstTimeTipCoordinator::try_claim(
                w2,
                TipId::SplitFiles,
                cx
            ));
        });
    }
}
