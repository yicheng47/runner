use std::time::Duration;

use chrono::{TimeZone, Utc};
use gpui::prelude::*;
use gpui::{
    div, px, rems, svg, AnyElement, App, ElementId, FontWeight, SharedString, Task, Window,
};
use runner_core::protocol::status::{
    Activity, AgentStatus, Lifecycle, ObservationSource, TurnOutcome, WaitReason, WorkDetail,
};

use crate::{
    theme,
    ui::{button::spinner, tooltip::Tooltip},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Starting,
    Resuming,
    Working,
    Idle,
    /// Mid-turn when runnerd stopped; shown in place of Idle until its next turn (#1187).
    Interrupted,
    Approval,
    Answer,
    NeedsYou,
    Stopped,
    Error,
    ResponseFailed,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPresentation {
    pub kind: StatusKind,
    pub estimated: bool,
    pub exit_code: Option<i32>,
    pub outcome: Option<TurnOutcome>,
    pub waiting_since: Option<i64>,
    pub detail: Option<WorkDetail>,
    pub message: Option<SharedString>,
    pub program_status: bool,
    pub background_tasks: usize,
    /// When runnerd stopped, for an interrupted mission member.
    pub interrupted_since: Option<i64>,
}

struct ShortStatusLabel {
    base: &'static str,
    detail: Option<String>,
}

impl ShortStatusLabel {
    #[cfg(test)]
    fn text(&self) -> String {
        self.detail.as_ref().map_or_else(
            || self.base.into(),
            |detail| format!("{} · {detail}", self.base),
        )
    }
}

impl StatusPresentation {
    pub fn new(status: &AgentStatus) -> Self {
        let observation = &status.observation;
        let kind = match status.lifecycle {
            Lifecycle::Starting => StatusKind::Starting,
            Lifecycle::Resuming => StatusKind::Resuming,
            Lifecycle::Stopped => StatusKind::Stopped,
            Lifecycle::Error => StatusKind::Error,
            Lifecycle::Running => {
                if let Some(wait) = observation.interactions.first() {
                    match wait.reason {
                        WaitReason::Approval => StatusKind::Approval,
                        WaitReason::Answer => StatusKind::Answer,
                        WaitReason::Unknown => StatusKind::NeedsYou,
                    }
                } else if observation.outcome == Some(TurnOutcome::Failed) {
                    StatusKind::ResponseFailed
                } else {
                    match observation.activity {
                        Activity::Working => StatusKind::Working,
                        _ if status.interrupted_since.is_some() => StatusKind::Interrupted,
                        Activity::Ready | Activity::Idle => StatusKind::Idle,
                        Activity::Unavailable => StatusKind::Unavailable,
                    }
                }
            }
        };
        Self {
            kind,
            estimated: observation.source == ObservationSource::Baseline
                && observation.program_status.is_none()
                && observation.outcome.is_none()
                && matches!(kind, StatusKind::Working | StatusKind::Idle),
            exit_code: status.exit_code,
            outcome: observation.outcome,
            waiting_since: observation.interactions.first().map(|wait| wait.since),
            detail: observation.detail,
            message: observation
                .program_status
                .as_ref()
                .and_then(|evidence| evidence.message.clone())
                .map(Into::into),
            program_status: observation.program_status.is_some(),
            background_tasks: observation
                .program_status
                .as_ref()
                .map_or(0, |evidence| evidence.background_tasks),
            interrupted_since: status
                .interrupted_since
                .filter(|_| kind == StatusKind::Interrupted),
        }
    }

    pub fn label(&self) -> &'static str {
        match self.kind {
            StatusKind::Starting => crate::i18n::text("ui.starting_status"),
            StatusKind::Resuming => crate::i18n::text("ui.resuming_status"),
            StatusKind::Working => crate::i18n::text("ui.working"),
            StatusKind::Idle => crate::i18n::text("ui.idle"),
            StatusKind::Interrupted => crate::i18n::text("ui.interrupted"),
            StatusKind::Approval => crate::i18n::text("ui.approval_needed"),
            StatusKind::Answer => crate::i18n::text("ui.answer_needed"),
            StatusKind::NeedsYou => crate::i18n::text("ui.needs_you"),
            StatusKind::Stopped => crate::i18n::text("ui.stopped"),
            StatusKind::Error => crate::i18n::text("ui.error"),
            StatusKind::ResponseFailed => crate::i18n::text("ui.response_failed"),
            StatusKind::Unavailable => crate::i18n::text("ui.status_unavailable"),
        }
    }

    pub fn needs_you(&self) -> bool {
        matches!(
            self.kind,
            StatusKind::Approval | StatusKind::Answer | StatusKind::NeedsYou
        )
    }

    pub fn is_error(&self) -> bool {
        matches!(self.kind, StatusKind::Error | StatusKind::ResponseFailed)
    }

    /// Shown in the warning colour: it waits on you, or its turn was lost to a restart.
    fn warns(&self) -> bool {
        self.needs_you() || self.kind == StatusKind::Interrupted
    }

    pub fn tooltip(&self) -> String {
        self.tooltip_at(Utc::now().timestamp_millis())
    }

    fn tooltip_at(&self, now: i64) -> String {
        if self.estimated {
            return crate::i18n::tf(
                "format.estimated_from_terminal_activity",
                &[("status", (self.label()).to_string())],
            );
        }
        let tooltip = if let Some(message) = self.message.as_ref().filter(|_| self.needs_you()) {
            format!("{} · {message}", self.label())
        } else {
            match self.kind {
                StatusKind::Approval => {
                    crate::i18n::text("ui.waiting_for_you_to_approve_a_command_or_plan").into()
                }
                StatusKind::Answer => crate::i18n::text("ui.waiting_for_your_answer").into(),
                StatusKind::NeedsYou => {
                    crate::i18n::text("ui.waiting_for_your_input_in_the_terminal").into()
                }
                StatusKind::Unavailable => {
                    crate::i18n::text("ui.status_unavailable_agent_is_still_connected").into()
                }
                StatusKind::ResponseFailed => {
                    crate::i18n::text("ui.response_failed_agent_is_still_connected").into()
                }
                StatusKind::Error => self.exit_code.map_or_else(
                    || crate::i18n::text("ui.process_exited_unexpectedly").into(),
                    |code| {
                        crate::i18n::tf(
                            "format.process_exited_code",
                            &[("code", (code).to_string())],
                        )
                    },
                ),
                StatusKind::Idle if self.outcome == Some(TurnOutcome::Interrupted) => {
                    crate::i18n::text("ui.idle_last_response_interrupted").into()
                }
                StatusKind::Interrupted => crate::i18n::tf(
                    "format.interrupted_by_a_runner_restart",
                    &[(
                        "time",
                        self.interrupted_since
                            .and_then(|at| chrono::Local.timestamp_millis_opt(at).single())
                            .map_or_else(|| "?".into(), |at| at.format("%-I:%M %p").to_string()),
                    )],
                ),
                StatusKind::Working => self.detail.map_or_else(
                    || crate::i18n::text("ui.working").into(),
                    |detail| {
                        crate::i18n::tf(
                            "format.working",
                            &[("detail", (work_detail_label(detail)).to_string())],
                        )
                    },
                ),
                _ => self.label().into(),
            }
        };
        if matches!(
            self.kind,
            StatusKind::Approval | StatusKind::Answer | StatusKind::NeedsYou
        ) {
            if let Some(since) = self.waiting_since {
                return format!("{tooltip} · {}", format_elapsed(now.saturating_sub(since)));
            }
        }
        if matches!(self.kind, StatusKind::Working | StatusKind::Idle) {
            if let Some(bg) = background_tasks_label(self.background_tasks) {
                return format!("{tooltip} · {bg}");
            }
        }
        tooltip
    }

    fn short_label_at(&self, now: i64) -> ShortStatusLabel {
        let detail = if self.needs_you() && self.message.is_some() {
            self.message.as_ref().map(ToString::to_string)
        } else if self.estimated {
            None
        } else if self.kind == StatusKind::Working {
            self.detail
                .map(|detail| work_detail_label(detail).into())
                .or_else(|| background_tasks_label(self.background_tasks))
        } else if self.kind == StatusKind::Idle && self.outcome == Some(TurnOutcome::Interrupted) {
            Some(crate::i18n::text("ui.interrupted").into())
        } else if self.kind == StatusKind::Idle {
            background_tasks_label(self.background_tasks)
        } else if matches!(
            self.kind,
            StatusKind::Approval | StatusKind::Answer | StatusKind::NeedsYou
        ) {
            self.waiting_since.and_then(|since| {
                let elapsed = now.saturating_sub(since);
                (elapsed >= 60_000).then(|| format_elapsed(elapsed))
            })
        } else {
            None
        };
        ShortStatusLabel {
            base: self.label(),
            detail,
        }
    }

    pub fn island_label_width(&self, window: &Window) -> f32 {
        island_text_label_width(self.label(), window)
    }

    pub fn split_status_base_width(window: &Window) -> f32 {
        let zoom = f32::from(window.rem_size()) / 16.;
        (SPLIT_STATUS_SLOT_WIDTH * zoom)
            .max(island_text_label_width(
                crate::i18n::text("ui.idle"),
                window,
            ))
            .max(island_text_label_width(
                crate::i18n::text("ui.working"),
                window,
            ))
            .max(island_text_label_width(
                crate::i18n::text("ui.stopped"),
                window,
            ))
    }

    pub fn split_status_slot_width(&self, window: &Window) -> f32 {
        Self::split_status_base_width(window).max(self.island_label_width(window))
    }

    pub fn has_island_detail(&self) -> bool {
        self.short_label_at(Utc::now().timestamp_millis())
            .detail
            .is_some()
    }

    pub fn shows_detail(&self, width: f32) -> bool {
        let can_have_detail = self.kind == StatusKind::Working
            || self.needs_you()
            || (self.kind == StatusKind::Idle
                && (self.outcome == Some(TurnOutcome::Interrupted) || self.background_tasks > 0));
        can_have_detail && width >= if self.needs_you() { 400. } else { 560. }
    }

    #[cfg(test)]
    fn visible_short_label_at(&self, width: f32, now: i64) -> Option<String> {
        if !self.shows_label(width) {
            return None;
        }
        let mut label = self.short_label_at(now);
        if !self.shows_detail(width) {
            label.detail = None;
        }
        Some(label.text())
    }

    pub fn shows_label(&self, width: f32) -> bool {
        width
            >= if self.needs_you() || self.is_error() {
                320.
            } else {
                480.
            }
    }
}

pub const SPLIT_STATUS_SLOT_WIDTH: f32 = 70.;

fn island_text_label_width(label: &'static str, window: &Window) -> f32 {
    let mut style = window.text_style();
    style.font_weight = FontWeight::MEDIUM;
    f32::from(
        window
            .text_system()
            .shape_line(
                label.into(),
                window.rem_size() * (12. / 16.),
                &[style.to_run(label.len())],
                None,
            )
            .width
            .ceil(),
    ) + f32::from(window.rem_size()) * (18. / 16.)
}

fn work_detail_label(detail: WorkDetail) -> &'static str {
    match detail {
        WorkDetail::UsingTools => crate::i18n::text("ui.using_tools"),
        WorkDetail::CompactingContext => crate::i18n::text("ui.compacting_context"),
    }
}

fn background_tasks_label(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some(crate::i18n::text("ui.background_task_one").into()),
        count => Some(crate::i18n::tf(
            "format.background_tasks",
            &[("count", count.to_string())],
        )),
    }
}

pub fn format_elapsed(ms: i64) -> String {
    let seconds = ms.max(0) / 1_000;
    if seconds < 60 {
        crate::i18n::tf("duration.seconds", &[("seconds", seconds.to_string())])
    } else if seconds < 3_600 {
        crate::i18n::tf(
            "duration.minutes",
            &[("minutes", (seconds / 60).to_string())],
        )
    } else {
        crate::i18n::tf(
            "format.h_m",
            &[
                ("hours", (seconds / 3_600).to_string()),
                ("minutes", (seconds % 3_600 / 60).to_string()),
            ],
        )
    }
}

pub fn status_glyph(status: StatusPresentation, id: impl Into<ElementId>) -> AnyElement {
    let color = if status.warns() {
        theme::warning()
    } else if status.is_error() {
        theme::danger()
    } else {
        theme::muted()
    };
    let icon = match status.kind {
        StatusKind::Starting | StatusKind::Resuming | StatusKind::Working => {
            spinner(id, 12., color)
        }
        StatusKind::Idle => div()
            .size(rems(8. / 16.))
            .rounded_full()
            .border_1()
            .border_color(color)
            .into_any_element(),
        kind => svg()
            .path(match kind {
                StatusKind::Approval => "hand.svg",
                StatusKind::Answer => "message-circle.svg",
                StatusKind::NeedsYou => "triangle-alert.svg",
                StatusKind::Stopped => "square.svg",
                StatusKind::Interrupted => "circle-pause.svg",
                StatusKind::Error | StatusKind::ResponseFailed => "circle-alert.svg",
                _ => "circle-question-mark.svg",
            })
            .size(rems(12. / 16.))
            .text_color(color)
            .into_any_element(),
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(rems(1. / 16.))
        .child(
            div()
                .size(rems(12. / 16.))
                .flex()
                .items_center()
                .justify_center()
                .child(icon),
        )
        .into_any_element()
}

pub fn status_indicator(
    status: StatusPresentation,
    label: bool,
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    timed_status_indicator(
        status,
        label,
        true,
        None,
        id.into(),
        StatusIndicatorStyle::List,
        window,
        cx,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusIndicatorStyle {
    List,
    IslandHeader,
}

#[allow(clippy::too_many_arguments)]
fn timed_status_indicator(
    status: StatusPresentation,
    label: bool,
    detail: bool,
    slot_width: Option<gpui::Pixels>,
    id: ElementId,
    style: StatusIndicatorStyle,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if let Some(since) = status.waiting_since.filter(|_| status.needs_you()) {
        let refresh_id = (
            id.clone(),
            SharedString::from(format!("minute-refresh-{since}")),
        );
        let _ticker = window.use_keyed_state(refresh_id, cx, |_window, cx| {
            let refresh_task = cx.spawn(async move |weak, cx| loop {
                let elapsed = Utc::now().timestamp_millis().saturating_sub(since).max(0);
                let delay = 60_000 - elapsed.rem_euclid(60_000);
                cx.background_executor()
                    .timer(Duration::from_millis(delay as u64))
                    .await;
                if weak.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            });
            MinuteTicker {
                _refresh_task: refresh_task,
            }
        });
    }
    render_status_indicator(
        status,
        label,
        detail,
        slot_width,
        id,
        style,
        Utc::now().timestamp_millis(),
    )
}

struct MinuteTicker {
    _refresh_task: Task<()>,
}

fn island_status_indicator(
    status: StatusPresentation,
    label: bool,
    detail: bool,
    slot_width: Option<gpui::Pixels>,
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    timed_status_indicator(
        status,
        label,
        detail,
        slot_width,
        id.into(),
        StatusIndicatorStyle::IslandHeader,
        window,
        cx,
    )
}

fn render_status_indicator(
    status: StatusPresentation,
    label: bool,
    detail: bool,
    slot_width: Option<gpui::Pixels>,
    id: ElementId,
    style: StatusIndicatorStyle,
    now: i64,
) -> AnyElement {
    let island = style == StatusIndicatorStyle::IslandHeader;
    let color = if status.warns() {
        theme::warning()
    } else if status.is_error() {
        theme::danger()
    } else {
        theme::muted()
    };
    let short_label = status.short_label_at(now);
    let text_size = if island {
        theme::text_ui()
    } else {
        rems(11. / 16.)
    };
    let row = div()
        .flex_none()
        .flex()
        .when(!island, |row| row.w_full().min_w(px(0.)).overflow_hidden())
        .when_some(slot_width, |row, width| row.w(width).overflow_hidden())
        .when(slot_width.is_none() && island && detail, |row| {
            row.w(rems(if label { 180. } else { 16. } / 16.))
        })
        .items_center()
        .gap(rems(if island { 6. / 16. } else { 5. / 16. }))
        .when(island, |row| {
            row.debug_selector(|| "ISLAND_STATUS_INDICATOR".into())
        })
        .child(status_glyph(status.clone(), (id.clone(), "glyph")))
        .when(label, |row| {
            let label_el = div()
                .text_size(text_size)
                .when(island, |label| {
                    label
                        .font_weight(FontWeight::MEDIUM)
                        .debug_selector(|| "ISLAND_STATUS_LABEL".into())
                })
                .text_color(color);
            let label_el = if !island && short_label.detail.is_none() {
                label_el.min_w(px(0.)).flex_initial().truncate()
            } else {
                label_el.flex_none().whitespace_nowrap()
            };
            row.child(label_el.child(short_label.base))
        })
        .children(
            (label && (!island || detail))
                .then_some(short_label.detail)
                .flatten()
                .into_iter()
                .flat_map(|detail| {
                    let muted = move || {
                        div()
                            .flex_none()
                            .font_weight(FontWeight::NORMAL)
                            .text_size(text_size)
                            .text_color(theme::muted())
                            .whitespace_nowrap()
                    };
                    [
                        muted().child("·"),
                        muted()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .when(island, |detail| {
                                detail.debug_selector(|| "ISLAND_STATUS_DETAIL".into())
                            })
                            .child(detail),
                    ]
                }),
        );
    // Keep a tooltip whenever the indicator is glyph-only, or when a split
    // status slot omits detail/context from the visible label.
    if !label || (slot_width.is_some() && !detail && status.tooltip_at(now) != short_label.base) {
        status_tooltip(status, (id, "tooltip"), row)
    } else {
        row.into_any_element()
    }
}

fn status_tooltip(
    status: StatusPresentation,
    id: impl Into<ElementId>,
    child: impl IntoElement,
) -> AnyElement {
    status_tooltip_with_unread(status, false, id, child)
}

fn status_tooltip_with_unread(
    status: StatusPresentation,
    unread: bool,
    id: impl Into<ElementId>,
    child: impl IntoElement,
) -> AnyElement {
    if status.needs_you() && status.waiting_since.is_some() {
        Tooltip::refreshing(
            id,
            move || {
                SharedString::from(status_tooltip_text_at(
                    status.clone(),
                    unread,
                    Utc::now().timestamp_millis(),
                ))
            },
            Duration::from_secs(1),
            child,
        )
        .into_any_element()
    } else {
        Tooltip::new(
            id,
            status_tooltip_text_at(status, unread, Utc::now().timestamp_millis()),
            child,
        )
        .into_any_element()
    }
}

#[cfg(test)]
#[path = "agent_status_tests.rs"]
mod tests;

#[derive(Clone, Debug, Default)]
pub struct StatusRollup {
    pub entries: Vec<(String, AgentStatus)>,
}

impl StatusRollup {
    pub fn priority(status: &AgentStatus) -> u8 {
        if status.error_since.is_some() || status.failed_since.is_some() {
            5
        } else if status.lifecycle == Lifecycle::Running && status.observation.needs_you() {
            4
        } else if status.lifecycle == Lifecycle::Running
            && (status.observation.activity == Activity::Working
                || status.interrupted_since.is_some())
        {
            3
        } else if status.unread_since.is_some() {
            2
        } else if status.lifecycle == Lifecycle::Running
            && status.observation.activity == Activity::Unavailable
        {
            1
        } else {
            0
        }
    }

    pub fn target(&self) -> Option<&str> {
        self.dominant().map(|(id, _)| id.as_str())
    }

    fn dominant(&self) -> Option<&(String, AgentStatus)> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, (_, status))| Self::priority(status) > 0)
            .min_by_key(|(index, (_, status))| {
                (
                    std::cmp::Reverse(Self::priority(status)),
                    status
                        .error_since
                        .into_iter()
                        .chain(status.failed_since)
                        .min()
                        .or_else(|| {
                            status
                                .observation
                                .interactions
                                .first()
                                .map(|wait| wait.since)
                        })
                        .unwrap_or(i64::MAX),
                    *index,
                )
            })
            .map(|(_, entry)| entry)
    }

    pub fn priority_value(&self) -> u8 {
        self.dominant()
            .map_or(0, |(_, status)| Self::priority(status))
    }

    pub fn tooltip(&self) -> String {
        let mut counts = [0; 8];
        let mut estimated = 0;
        for (_, status) in &self.entries {
            counts[0] += usize::from(status.failed_since.is_some());
            counts[1] += usize::from(status.error_since.is_some());
            if status.lifecycle == Lifecycle::Running {
                for wait in &status.observation.interactions {
                    counts[match wait.reason {
                        WaitReason::Approval => 2,
                        WaitReason::Answer => 3,
                        WaitReason::Unknown => 4,
                    }] += 1;
                }
                counts[5] += usize::from(
                    status.observation.activity == Activity::Working
                        && !status.observation.needs_you(),
                );
                estimated += usize::from(
                    status.observation.activity == Activity::Working
                        && status.observation.source == ObservationSource::Baseline
                        && status.observation.program_status.is_none(),
                );
                counts[7] += usize::from(
                    status.observation.activity == Activity::Unavailable
                        && !status.observation.needs_you(),
                );
            }
            counts[6] += usize::from(status.unread_since.is_some());
        }
        let counts = counts
            .iter()
            .zip([
                "response failed",
                "error",
                "approval needed",
                "answer needed",
                "needs you",
                "working",
                "unread response",
                "status unavailable",
            ])
            .filter(|(count, _)| **count > 0)
            .map(|(count, label)| format!("{count} {label}"))
            .collect::<Vec<_>>()
            .join(" · ");
        if estimated > 0 {
            format!("{counts} · {estimated} estimated from terminal activity")
        } else {
            counts
        }
    }

    pub fn render(&self, id: impl Into<ElementId>) -> AnyElement {
        self.render_with_pane_tooltip(id.into(), false, true)
    }

    pub fn render_pane(&self, id: impl Into<ElementId>) -> AnyElement {
        self.render_pane_with_elapsed(id, true)
    }

    pub fn render_pane_with_elapsed(&self, id: impl Into<ElementId>, elapsed: bool) -> AnyElement {
        self.render_with_pane_tooltip(id.into(), true, elapsed)
    }

    fn render_with_pane_tooltip(
        &self,
        id: ElementId,
        pane_tooltip: bool,
        elapsed: bool,
    ) -> AnyElement {
        let Some((_, status)) = self.dominant() else {
            return div().into_any_element();
        };
        let glyph = if Self::priority(status) == 2 {
            div()
                .debug_selector(|| "STATUS_ROLLUP_UNREAD_DOT".into())
                .size(rems(6. / 16.))
                .rounded_full()
                .bg(theme::accent())
                .into_any_element()
        } else {
            status_glyph(rollup_presentation(status, elapsed), (id.clone(), "glyph"))
        };
        let indicator = div()
            .debug_selector({
                let label = if Self::priority(status) == 2 {
                    "Unread".into()
                } else {
                    format!("{:?}", rollup_presentation(status, elapsed).kind)
                };
                move || format!("STATUS_ROLLUP:{label}")
            })
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .min_w(rems(12. / 16.))
            .child(glyph);
        if pane_tooltip && pane_uses_status_tooltip(status) {
            status_tooltip_with_unread(
                rollup_presentation(status, elapsed),
                status.unread_since.is_some(),
                (id, "tooltip"),
                indicator,
            )
        } else {
            Tooltip::new((id, "tooltip"), self.tooltip(), indicator).into_any_element()
        }
    }
}

fn rollup_presentation(status: &AgentStatus, elapsed: bool) -> StatusPresentation {
    let mut presentation = attention_presentation(status);
    if !elapsed {
        presentation.waiting_since = None;
    }
    presentation
}

fn attention_presentation(status: &AgentStatus) -> StatusPresentation {
    let mut presentation = StatusPresentation::new(status);
    if status.failed_since.is_some() {
        presentation.kind = StatusKind::ResponseFailed;
    }
    presentation
}

fn pane_uses_status_tooltip(status: &AgentStatus) -> bool {
    StatusRollup::priority(status) != 2
}

fn status_tooltip_text_at(status: StatusPresentation, unread: bool, now: i64) -> String {
    let tooltip = status.tooltip_at(now);
    if unread {
        format!("{tooltip} · 1 unread response")
    } else {
        tooltip
    }
}

#[cfg(test)]
mod rollup_tests {
    use super::*;
    use runner_core::protocol::status::{AgentObservation, HumanInteraction};

    #[test]
    fn an_interrupted_member_shows_its_pause_in_a_rollup() {
        let interrupted = AgentStatus {
            lifecycle: Lifecycle::Running,
            observation: AgentObservation {
                activity: Activity::Idle,
                source: ObservationSource::Hook,
                ..Default::default()
            },
            interrupted_since: Some(1),
            ..Default::default()
        };
        let rollup = StatusRollup {
            entries: vec![("member".into(), interrupted)],
        };
        assert_eq!(rollup.priority_value(), 3);
        assert_eq!(rollup.target(), Some("member"));
        assert_eq!(
            rollup_presentation(&rollup.entries[0].1, true).kind,
            StatusKind::Interrupted
        );
    }

    fn working() -> AgentStatus {
        AgentStatus {
            lifecycle: Lifecycle::Running,
            observation: AgentObservation {
                activity: Activity::Working,
                source: ObservationSource::Hook,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn waiting(since: i64) -> AgentStatus {
        let mut status = working();
        status.observation.interactions.push(HumanInteraction {
            id: format!("wait-{since}"),
            reason: WaitReason::Approval,
            owners: vec![],
            since,
        });
        status
    }

    #[test]
    fn oldest_error_then_oldest_request_is_stable_and_counts_survive_priority() {
        let mut error = working();
        error.lifecycle = Lifecycle::Error;
        error.error_since = Some(30);
        let mut rollup = StatusRollup {
            entries: vec![
                ("newer".into(), waiting(20)),
                ("oldest".into(), waiting(10)),
                ("peer".into(), working()),
                ("error".into(), error),
            ],
        };
        assert_eq!(rollup.target(), Some("error"));
        assert_eq!(rollup.tooltip(), "1 error · 2 approval needed · 1 working");
        rollup.entries[3].1.error_since = None;
        for _ in 0..3 {
            assert_eq!(rollup.target(), Some("oldest"));
        }
        assert_eq!(rollup.entries[3].1.lifecycle, Lifecycle::Error);
        rollup.entries[0].1.observation.interactions[0].since = 10;
        assert_eq!(rollup.target(), Some("newer"));
    }

    #[test]
    fn response_failure_ranks_with_error_and_targets_the_oldest_attention() {
        let mut failed = working();
        failed.observation.activity = Activity::Ready;
        failed.observation.outcome = Some(TurnOutcome::Failed);
        failed.failed_since = Some(5);
        let mut error = working();
        error.lifecycle = Lifecycle::Error;
        error.error_since = Some(10);
        let rollup = &mut StatusRollup {
            entries: vec![
                ("wait".into(), waiting(1)),
                ("working".into(), working()),
                ("failed".into(), failed),
                ("error".into(), error),
            ],
        };
        assert_eq!(StatusRollup::priority(&rollup.entries[2].1), 5);
        assert_eq!(rollup.priority_value(), 5);
        assert_eq!(rollup.target(), Some("failed"));
        assert_eq!(
            rollup.tooltip(),
            "1 response failed · 1 error · 1 approval needed · 1 working"
        );

        rollup.entries[2].1.failed_since = Some(20);
        assert_eq!(rollup.target(), Some("error"));
        rollup.entries[2].1.failed_since = Some(10);
        assert_eq!(rollup.target(), Some("failed"));
    }

    #[test]
    fn interrupted_outcome_adds_no_rollup_attention() {
        let mut interrupted = working();
        interrupted.observation.activity = Activity::Ready;
        interrupted.observation.outcome = Some(TurnOutcome::Interrupted);
        let rollup = StatusRollup {
            entries: vec![("interrupted".into(), interrupted)],
        };
        assert_eq!(rollup.priority_value(), 0);
        assert_eq!(rollup.target(), None);
        assert_eq!(rollup.tooltip(), "");
    }

    #[test]
    fn single_pane_unread_dot_keeps_its_rollup_tooltip() {
        let mut unread = working();
        unread.observation.activity = Activity::Ready;
        unread.unread_since = Some(1);
        assert_eq!(StatusRollup::priority(&unread), 2);
        assert!(!pane_uses_status_tooltip(&unread));
        assert_eq!(
            StatusRollup {
                entries: vec![("unread".into(), unread.clone())],
            }
            .tooltip(),
            "1 unread response"
        );

        unread.observation.activity = Activity::Working;
        unread.observation.detail = Some(WorkDetail::UsingTools);
        assert_eq!(StatusRollup::priority(&unread), 3);
        assert!(pane_uses_status_tooltip(&unread));
        assert_eq!(
            status_tooltip_text_at(StatusPresentation::new(&unread), true, 0),
            "Working · Using tools · 1 unread response"
        );

        unread.observation.interactions.push(HumanInteraction {
            id: "approval".into(),
            reason: WaitReason::Approval,
            owners: vec![],
            since: 0,
        });
        assert_eq!(
            status_tooltip_text_at(StatusPresentation::new(&unread), true, 120_000),
            "Waiting for you to approve a command or plan · 2m · 1 unread response"
        );
    }

    #[test]
    fn new_work_masks_unread_without_deleting_it_and_estimated_idle_is_quiet() {
        let mut status = working();
        status.unread_since = Some(1);
        let mut rollup = StatusRollup {
            entries: vec![("response".into(), status)],
        };
        assert_eq!(rollup.priority_value(), 3);
        assert_eq!(rollup.tooltip(), "1 working · 1 unread response");
        rollup.entries[0].1.observation.activity = Activity::Ready;
        assert_eq!(rollup.priority_value(), 2);
        rollup.entries[0].1.unread_since = None;
        assert_eq!(rollup.priority_value(), 0);
        rollup.entries[0].1.observation.activity = Activity::Idle;
        rollup.entries[0].1.observation.source = ObservationSource::Baseline;
        assert_eq!(rollup.priority_value(), 0);
        rollup.entries[0].1.observation.activity = Activity::Unavailable;
        assert_eq!(rollup.priority_value(), 1);
    }
}

#[cfg(test)]
mod remote_elapsed_tests {
    use super::*;
    use runner_core::protocol::status::{AgentObservation, HumanInteraction};

    #[test]
    fn remote_single_pane_tooltips_keep_attention_without_inventing_elapsed_time() {
        let status = AgentStatus {
            lifecycle: Lifecycle::Running,
            observation: AgentObservation {
                activity: Activity::Working,
                source: ObservationSource::Hook,
                interactions: vec![HumanInteraction {
                    id: "remote".into(),
                    reason: WaitReason::Approval,
                    owners: vec![],
                    since: i64::MAX,
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let remote = rollup_presentation(&status, false);
        assert_eq!(remote.waiting_since, None);
        for unread in [false, true] {
            let tooltip = status_tooltip_text_at(remote.clone(), unread, 120_000);
            assert!(tooltip.contains("approve"));
            assert!(!tooltip.contains("0s"));
            assert_eq!(tooltip.contains("unread"), unread);
        }
        assert_eq!(
            rollup_presentation(&status, true).waiting_since,
            Some(i64::MAX)
        );
    }
}

#[cfg(test)]
std::thread_local! {
    static PANE_LIFECYCLE_ICON_COLOR: std::cell::Cell<Option<gpui::Hsla>> = const { std::cell::Cell::new(None) };
}

struct PaneLifecycleControlState {
    focus: gpui::FocusHandle,
    _subscriptions: Vec<gpui::Subscription>,
}

fn pane_lifecycle_tooltip(
    action: super::SessionControlKind,
    shortcut: Option<&str>,
) -> SharedString {
    let label = crate::i18n::text(if action == super::SessionControlKind::Stop {
        "ui.stop_chat"
    } else {
        "ui.resume_chat"
    });
    shortcut.map_or_else(
        || label.into(),
        |shortcut| format!("{label} {shortcut}").into(),
    )
}

pub fn pane_status(
    status: StatusPresentation,
    display: (bool, bool),
    id: SharedString,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let (label, detail) = display;
    pane_status_inner(status, label, detail, None, id, window, cx)
}

pub fn pane_status_in_slot(
    status: StatusPresentation,
    label: bool,
    slot_width: Option<gpui::Pixels>,
    id: SharedString,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    pane_status_inner(status, label, false, slot_width, id, window, cx)
}

fn pane_status_inner(
    status: StatusPresentation,
    label: bool,
    detail: bool,
    slot_width: Option<gpui::Pixels>,
    id: SharedString,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let row_id = id.clone();
    div()
        .id(id.clone())
        .debug_selector(move || format!("PANE_STATUS_ROW:{row_id}"))
        .ml_2()
        .flex_none()
        .flex()
        .items_center()
        .child(island_status_indicator(
            status,
            label,
            detail,
            slot_width,
            (ElementId::from(id), "indicator"),
            window,
            cx,
        ))
        .into_any_element()
}

pub fn pane_lifecycle_control(
    id: SharedString,
    action: super::SessionControlKind,
    shortcut: Option<String>,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let state = window.use_keyed_state(
        (ElementId::from(id.clone()), "control-state"),
        cx,
        |window, cx| {
            let focus = cx.focus_handle();
            let subscriptions = vec![
                cx.on_focus(&focus, window, |_, window, cx| {
                    cx.defer_in(window, |_, _, cx| cx.notify())
                }),
                cx.on_blur(&focus, window, |_, window, cx| {
                    cx.defer_in(window, |_, _, cx| cx.notify())
                }),
            ];
            PaneLifecycleControlState {
                focus,
                _subscriptions: subscriptions,
            }
        },
    );
    let focus = state.read(cx).focus.clone().tab_stop(true);
    let click_focus = focus.clone();
    let stop = action == super::SessionControlKind::Stop;
    let color = if stop {
        theme::danger()
    } else {
        theme::accent()
    };
    let on_press = std::rc::Rc::new(on_press);
    let key_press = on_press.clone();
    let button = div()
        .id((ElementId::from(id.clone()), "lifecycle"))
        .debug_selector(move || {
            if stop {
                "PANE_LIFECYCLE:Stop chat".into()
            } else {
                "PANE_LIFECYCLE:Resume chat".into()
            }
        })
        .track_focus(&focus)
        .tab_index(0)
        .tab_stop(true)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(rems(22. / 16.))
        .rounded(rems(6. / 16.))
        .border_1()
        .border_color(gpui::transparent_black())
        .text_color(if stop {
            theme::muted()
        } else {
            theme::accent()
        })
        .cursor_pointer()
        .hover(move |style| {
            style
                .bg(theme::with_alpha(color, if stop { 0.12 } else { 0.1 }))
                .border_color(theme::with_alpha(color, if stop { 0.35 } else { 0.4 }))
                .text_color(color)
        })
        .focus_visible(move |style| {
            style
                .bg(theme::with_alpha(color, if stop { 0.12 } else { 0.1 }))
                .border_color(theme::with_alpha(color, if stop { 0.35 } else { 0.4 }))
                .text_color(color)
        })
        .child(
            div()
                .flex_none()
                .size(rems(13. / 16.))
                .debug_selector(|| "PANE_LIFECYCLE_ICON".into())
                .child(
                    gpui::canvas(
                        |_, _, _| {},
                        move |bounds, _, window, cx| {
                            // Svg does not inherit text color; read the button’s hover/focus color during paint.
                            let color = window.text_style().color;
                            #[cfg(test)]
                            PANE_LIFECYCLE_ICON_COLOR.with(|painted| painted.set(Some(color)));
                            if let Err(error) = window.paint_svg(
                                bounds,
                                if stop { "square.svg" } else { "play.svg" }.into(),
                                None,
                                Default::default(),
                                color,
                                cx,
                            ) {
                                tracing::warn!(%error, "could not paint pane lifecycle icon");
                            }
                        },
                    )
                    .size_full(),
                ),
        )
        .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
            window.focus(&click_focus, cx);
            cx.stop_propagation();
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_press(window, cx);
        })
        .on_key_down(move |event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                key_press(window, cx);
            }
        });
    Tooltip::new(
        (ElementId::from(id), "tooltip"),
        pane_lifecycle_tooltip(action, shortcut.as_deref()),
        button,
    )
    .focus_handle(focus)
    .into_any_element()
}

/// The lifecycle button's place after the status, before the pane controls.
/// The slot keeps the button's width while there is no action, as during
/// Starting and Resuming, so the status does not move when the button appears.
pub fn pane_lifecycle_slot(control: Option<AnyElement>) -> AnyElement {
    div()
        .debug_selector(|| "PANE_LIFECYCLE_SLOT".into())
        .flex_none()
        .size(rems(22. / 16.))
        .children(control)
        .into_any_element()
}

#[cfg(test)]
mod pane_control_tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext, VisualTestContext};
    use std::{cell::Cell, rc::Rc};

    struct Harness {
        hits: Rc<Cell<usize>>,
        action: Option<super::super::SessionControlKind>,
        kind: StatusKind,
        width: f32,
        zoom: f32,
        details: bool,
    }
    impl Render for Harness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let hits = self.hits.clone();
            window.set_rem_size(px(16. * self.zoom));
            let mut status = StatusPresentation::new(&AgentStatus::default());
            status.kind = self.kind;
            status.estimated = false;
            if self.details {
                status.detail = Some(WorkDetail::CompactingContext);
                status.message = Some("Allow this command with a long detail? ".repeat(30).into());
            }
            div()
                .size_full()
                .flex()
                .items_start()
                .child(pane_status(
                    status,
                    (self.width >= 300., self.details),
                    "probe".into(),
                    window,
                    cx,
                ))
                .child(pane_lifecycle_slot(self.action.map(|action| {
                    pane_lifecycle_control(
                        "probe-lifecycle".into(),
                        action,
                        Some(crate::keymap::fixed_shortcut(
                            if action == super::super::SessionControlKind::Stop {
                                "shift-cmd-x"
                            } else {
                                "shift-cmd-r"
                            },
                        )),
                        move |_, _| hits.set(hits.get() + 1),
                        window,
                        cx,
                    )
                })))
        }
    }

    #[test]
    fn lifecycle_button_is_visible_and_status_remains_inert() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for (kind, action) in [
            (StatusKind::Idle, super::super::SessionControlKind::Stop),
            (StatusKind::Working, super::super::SessionControlKind::Stop),
            (
                StatusKind::Stopped,
                super::super::SessionControlKind::Resume,
            ),
        ] {
            let mut cx = TestAppContext::single();
            let hits = Rc::new(Cell::new(0));
            let host = cx.add_window(|_, _| Harness {
                hits: hits.clone(),
                action: Some(action),
                kind,
                width: 640.,
                zoom: 1.,
                details: false,
            });
            let mut visual = VisualTestContext::from_window(host.into(), &cx);
            let selector = if action == super::super::SessionControlKind::Stop {
                "PANE_LIFECYCLE:Stop chat"
            } else {
                "PANE_LIFECYCLE:Resume chat"
            };
            let button = visual.debug_bounds(selector).unwrap();
            let status = visual.debug_bounds("ISLAND_STATUS_INDICATOR").unwrap();
            visual.simulate_mouse_move(status.center(), None, Default::default());
            visual.simulate_click(status.center(), Default::default());
            assert_eq!(hits.get(), 0);
            assert_eq!(visual.debug_bounds("ISLAND_STATUS_INDICATOR"), Some(status));
            assert_eq!(visual.debug_bounds(selector), Some(button));
            visual.simulate_click(button.center(), Default::default());
            assert_eq!(hits.get(), 1);
            visual.simulate_mouse_move(gpui::point(px(800.), px(800.)), None, Default::default());
            host.update(&mut visual, |_, window, cx| window.focus_next(cx))
                .unwrap();
            visual.simulate_keystrokes("enter");
            assert_eq!(hits.get(), 2);
        }
    }

    #[test]
    fn lifecycle_button_keeps_design_geometry_in_narrow_panes() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for zoom in [1., 1.3] {
            for width in [640., 300.] {
                for action in [
                    super::super::SessionControlKind::Stop,
                    super::super::SessionControlKind::Resume,
                ] {
                    let mut cx = TestAppContext::single();
                    let host = cx.add_window(|_, _| Harness {
                        hits: Rc::new(Cell::new(0)),
                        action: Some(action),
                        kind: if action == super::super::SessionControlKind::Stop {
                            StatusKind::Idle
                        } else {
                            StatusKind::Stopped
                        },
                        width,
                        zoom,
                        details: false,
                    });
                    let mut visual = VisualTestContext::from_window(host.into(), &cx);
                    let button = visual
                        .debug_bounds(if action == super::super::SessionControlKind::Stop {
                            "PANE_LIFECYCLE:Stop chat"
                        } else {
                            "PANE_LIFECYCLE:Resume chat"
                        })
                        .unwrap();
                    let icon = visual.debug_bounds("PANE_LIFECYCLE_ICON").unwrap();
                    assert!((button.size.width - px(22. * zoom)).abs() < px(0.5));
                    assert!((button.size.height - px(22. * zoom)).abs() < px(0.5));
                    assert!((icon.size.width - px(13. * zoom)).abs() < px(0.5));
                    assert_eq!(
                        visual.debug_bounds("ISLAND_STATUS_LABEL").is_some(),
                        width >= 300.
                    );
                }
            }
        }
    }

    #[test]
    fn lifecycle_glyph_paints_the_button_color_at_rest_hover_and_keyboard_focus() {
        use super::super::SessionControlKind::{Resume, Stop};
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for zoom in [1., 1.3] {
            for action in [Stop, Resume] {
                PANE_LIFECYCLE_ICON_COLOR.with(|painted| painted.set(None));
                let mut cx = TestAppContext::single();
                let host = cx.add_window(|_, _| Harness {
                    hits: Rc::new(Cell::new(0)),
                    action: Some(action),
                    kind: if action == Stop {
                        StatusKind::Idle
                    } else {
                        StatusKind::Stopped
                    },
                    width: 640.,
                    zoom,
                    details: false,
                });
                let mut visual = VisualTestContext::from_window(host.into(), &cx);
                let button = visual
                    .debug_bounds(if action == Stop {
                        "PANE_LIFECYCLE:Stop chat"
                    } else {
                        "PANE_LIFECYCLE:Resume chat"
                    })
                    .unwrap();
                let rest = if action == Stop {
                    theme::muted()
                } else {
                    theme::accent()
                };
                let active = if action == Stop {
                    theme::danger()
                } else {
                    theme::accent()
                };
                PANE_LIFECYCLE_ICON_COLOR.with(|painted| assert_eq!(painted.get(), Some(rest)));
                visual.simulate_mouse_move(button.center(), None, Default::default());
                PANE_LIFECYCLE_ICON_COLOR.with(|painted| assert_eq!(painted.get(), Some(active)));
                visual.simulate_mouse_move(
                    gpui::point(px(800.), px(800.)),
                    None,
                    Default::default(),
                );
                PANE_LIFECYCLE_ICON_COLOR.with(|painted| assert_eq!(painted.get(), Some(rest)));
                host.update(&mut visual, |_, window, cx| window.focus_next(cx))
                    .unwrap();
                visual.simulate_keystrokes("right");
                PANE_LIFECYCLE_ICON_COLOR.with(|painted| assert_eq!(painted.get(), Some(active)));
                visual.simulate_mouse_move(
                    gpui::point(px(801.), px(801.)),
                    None,
                    Default::default(),
                );
                PANE_LIFECYCLE_ICON_COLOR.with(|painted| assert_eq!(painted.get(), Some(rest)));
            }
        }
    }

    #[test]
    fn lifecycle_tooltip_names_the_action_and_effective_shortcut() {
        use super::super::SessionControlKind::{Resume, Stop};
        assert_eq!(
            pane_lifecycle_tooltip(Stop, Some("⇧⌘X")).as_ref(),
            "Stop chat ⇧⌘X"
        );
        assert_eq!(
            pane_lifecycle_tooltip(Resume, Some("⇧⌘R")).as_ref(),
            "Resume chat ⇧⌘R"
        );
        assert_eq!(
            pane_lifecycle_tooltip(Stop, Some("F8")).as_ref(),
            "Stop chat F8"
        );
        assert_eq!(pane_lifecycle_tooltip(Resume, None).as_ref(), "Resume chat");
    }

    #[test]
    fn long_status_detail_stays_visible_beside_the_button() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for zoom in [1., 1.3] {
            for kind in [StatusKind::Approval, StatusKind::Working] {
                let mut cx = TestAppContext::single();
                let hits = Rc::new(Cell::new(0));
                let host = cx.add_window(|_, _| Harness {
                    hits: hits.clone(),
                    action: Some(super::super::SessionControlKind::Stop),
                    kind,
                    width: 640.,
                    zoom,
                    details: true,
                });
                let mut visual = VisualTestContext::from_window(host.into(), &cx);
                let detail = visual.debug_bounds("ISLAND_STATUS_DETAIL").unwrap();
                let button = visual.debug_bounds("PANE_LIFECYCLE:Stop chat").unwrap();
                visual.simulate_mouse_move(button.center(), None, Default::default());
                assert_eq!(visual.debug_bounds("ISLAND_STATUS_DETAIL"), Some(detail));
                visual.simulate_click(detail.center(), Default::default());
                assert_eq!(hits.get(), 0);
                visual.simulate_click(button.center(), Default::default());
                assert_eq!(hits.get(), 1);
            }
        }
    }

    fn label_width(visual: &mut VisualTestContext, text: &'static str, zoom: f32) -> gpui::Pixels {
        visual.update(|window, _| {
            let style = window.text_style();
            window
                .text_system()
                .shape_line(
                    text.into(),
                    px(12. * zoom),
                    &[style.to_run(text.len())],
                    None,
                )
                .width
                .ceil()
        })
    }

    #[test]
    fn every_island_rest_label_uses_12px_and_a_6px_glyph_gap() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for zoom in [1., 1.3] {
            for kind in [
                StatusKind::Starting,
                StatusKind::Resuming,
                StatusKind::Working,
                StatusKind::Idle,
                StatusKind::Approval,
                StatusKind::Answer,
                StatusKind::NeedsYou,
                StatusKind::Stopped,
                StatusKind::Error,
                StatusKind::ResponseFailed,
                StatusKind::Unavailable,
            ] {
                let mut cx = TestAppContext::single();
                let host = cx.add_window(|_, _| Harness {
                    hits: Rc::new(Cell::new(0)),
                    action: None,
                    kind,
                    width: 640.,
                    zoom,
                    details: false,
                });
                let mut visual = VisualTestContext::from_window(host.into(), &cx);
                visual.run_until_parked();
                let row = visual.debug_bounds("ISLAND_STATUS_INDICATOR").unwrap();
                let label = visual.debug_bounds("ISLAND_STATUS_LABEL").unwrap();
                let mut status = StatusPresentation::new(&AgentStatus::default());
                status.kind = kind;
                status.estimated = false;
                let width = label_width(&mut visual, status.label(), zoom);
                assert!(
                    (label.size.width - width).abs() < px(0.5),
                    "{kind:?}: {label:?}"
                );
                assert!((label.left() - row.left() - px(18. * zoom)).abs() < px(0.5));
            }
        }
    }

    #[test]
    fn transcript_interrupted_outcome_renders_interrupted_with_or_without_program_status() {
        use runner_core::protocol::status::{
            Activity, AgentObservation, AgentStatus, Lifecycle, ObservationSource,
            ProgramStatusEvidence, TurnOutcome,
        };
        for program_status in [
            Some(ProgramStatusEvidence {
                message: None,
                background_tasks: 0,
            }),
            None,
        ] {
            let status = AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: AgentObservation {
                    activity: Activity::Idle,
                    source: ObservationSource::Baseline,
                    outcome: Some(TurnOutcome::Interrupted),
                    program_status,
                    ..Default::default()
                },
                ..Default::default()
            };
            let presentation = StatusPresentation::new(&status);
            assert_eq!(presentation.kind, StatusKind::Idle);
            assert!(!presentation.estimated);
            assert_eq!(
                presentation.short_label_at(0).text(),
                format!(
                    "{} · {}",
                    crate::i18n::text("ui.idle"),
                    crate::i18n::text("ui.interrupted")
                )
            );
        }
    }

    #[test]
    fn background_tasks_add_detail_text_without_changing_root_status() {
        use runner_core::protocol::status::{
            Activity, AgentObservation, AgentStatus, Lifecycle, ObservationSource,
            ProgramStatusEvidence, TurnOutcome,
        };
        for (activity, outcome, count, expected_short, expected_tooltip) in [
            (
                Activity::Idle,
                Some(TurnOutcome::Completed),
                1,
                "Idle · 1 background task",
                "Idle · 1 background task",
            ),
            (
                Activity::Idle,
                None,
                2,
                "Idle · 2 background tasks",
                "Idle · 2 background tasks",
            ),
            (
                Activity::Working,
                None,
                2,
                "Working · 2 background tasks",
                "Working · 2 background tasks",
            ),
        ] {
            let status = AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: AgentObservation {
                    activity,
                    source: ObservationSource::Baseline,
                    outcome,
                    program_status: Some(ProgramStatusEvidence {
                        message: None,
                        background_tasks: count,
                    }),
                    ..Default::default()
                },
                ..Default::default()
            };
            let presentation = StatusPresentation::new(&status);
            assert_eq!(
                presentation.kind,
                if activity == Activity::Working {
                    StatusKind::Working
                } else {
                    StatusKind::Idle
                }
            );
            assert!(!presentation.estimated);
            assert_eq!(presentation.short_label_at(0).text(), expected_short);
            assert_eq!(presentation.tooltip_at(0), expected_tooltip);
            assert_eq!(
                presentation.visible_short_label_at(560., 0).as_deref(),
                Some(expected_short)
            );
            assert_eq!(
                presentation.visible_short_label_at(559., 0).as_deref(),
                Some(presentation.label())
            );
        }
    }

    #[test]
    fn split_status_slot_reserves_70pt_across_idle_working_and_stopped_and_keeps_lifecycle_put() {
        use crate::i18n::{testing::with_locale, Locale};
        use runner_core::protocol::status::{
            Activity, AgentObservation, AgentStatus, Lifecycle, ObservationSource,
            ProgramStatusEvidence, TurnOutcome, WorkDetail,
        };

        struct SlotHarness {
            status: StatusPresentation,
            action: Option<super::super::SessionControlKind>,
            zoom: f32,
        }
        impl Render for SlotHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                window.set_rem_size(px(16. * self.zoom));
                let slot_w = self.status.split_status_slot_width(window);
                div()
                    .size_full()
                    .flex()
                    .items_start()
                    .child(pane_status_in_slot(
                        self.status.clone(),
                        true,
                        Some(px(slot_w)),
                        "split-probe".into(),
                        window,
                        cx,
                    ))
                    .child(
                        div()
                            .flex_none()
                            .ml_1()
                            .child(pane_lifecycle_slot(self.action.map(|action| {
                                pane_lifecycle_control(
                                    "split-probe-lifecycle".into(),
                                    action,
                                    None,
                                    |_, _| {},
                                    window,
                                    cx,
                                )
                            }))),
                    )
            }
        }

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for locale in [Locale::English, Locale::SimplifiedChinese] {
            with_locale(locale, || {
                for zoom in [1., 1.3] {
                    let cases = [
                        (
                            AgentStatus {
                                lifecycle: Lifecycle::Running,
                                observation: AgentObservation {
                                    activity: Activity::Ready,
                                    source: ObservationSource::Hook,
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                            Some(super::super::SessionControlKind::Stop),
                        ),
                        (
                            AgentStatus {
                                lifecycle: Lifecycle::Running,
                                observation: AgentObservation {
                                    activity: Activity::Working,
                                    source: ObservationSource::Hook,
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                            Some(super::super::SessionControlKind::Stop),
                        ),
                        (
                            AgentStatus {
                                lifecycle: Lifecycle::Running,
                                observation: AgentObservation {
                                    activity: Activity::Working,
                                    source: ObservationSource::Hook,
                                    detail: Some(WorkDetail::UsingTools),
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                            Some(super::super::SessionControlKind::Stop),
                        ),
                        (
                            AgentStatus {
                                lifecycle: Lifecycle::Running,
                                observation: AgentObservation {
                                    activity: Activity::Working,
                                    source: ObservationSource::Hook,
                                    detail: Some(WorkDetail::CompactingContext),
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                            Some(super::super::SessionControlKind::Stop),
                        ),
                        (
                            AgentStatus {
                                lifecycle: Lifecycle::Running,
                                observation: AgentObservation {
                                    activity: Activity::Idle,
                                    source: ObservationSource::Hook,
                                    outcome: Some(TurnOutcome::Interrupted),
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                            Some(super::super::SessionControlKind::Stop),
                        ),
                        (
                            AgentStatus {
                                lifecycle: Lifecycle::Running,
                                observation: AgentObservation {
                                    activity: Activity::Idle,
                                    source: ObservationSource::Hook,
                                    program_status: Some(ProgramStatusEvidence {
                                        message: None,
                                        background_tasks: 2,
                                    }),
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                            Some(super::super::SessionControlKind::Stop),
                        ),
                        (
                            AgentStatus {
                                lifecycle: Lifecycle::Stopped,
                                ..Default::default()
                            },
                            Some(super::super::SessionControlKind::Resume),
                        ),
                    ];
                    let mut baseline_slot = None;
                    for (raw, action) in cases {
                        let status = StatusPresentation::new(&raw);
                        let mut cx = TestAppContext::single();
                        let host = cx.add_window(|_, _| SlotHarness {
                            status: status.clone(),
                            action,
                            zoom,
                        });
                        let mut visual = VisualTestContext::from_window(host.into(), &cx);
                        visual.run_until_parked();
                        let indicator = visual.debug_bounds("ISLAND_STATUS_INDICATOR").unwrap();
                        let lifecycle = visual.debug_bounds("PANE_LIFECYCLE_SLOT").unwrap();
                        assert!(
                            visual.debug_bounds("ISLAND_STATUS_DETAIL").is_none(),
                            "split status slot must not expand with inline detail"
                        );
                        assert!(
                            (indicator.size.width - px(SPLIT_STATUS_SLOT_WIDTH * zoom)).abs()
                                < px(0.5),
                            "{locale:?} zoom={zoom} {:?}: expected 70pt slot, got {indicator:?}",
                            status.kind
                        );
                        assert!(
                            (lifecycle.left() - indicator.right() - px(4. * zoom)).abs() < px(0.5),
                            "{locale:?} zoom={zoom} {:?}: expected 4pt gap, indicator={indicator:?}, lifecycle={lifecycle:?}",
                            status.kind
                        );
                        assert!(
                            (lifecycle.size.width - px(22. * zoom)).abs() < px(0.5)
                                && (lifecycle.size.height - px(22. * zoom)).abs() < px(0.5),
                            "{locale:?} zoom={zoom}: lifecycle={lifecycle:?}"
                        );
                        assert_eq!(
                            *baseline_slot.get_or_insert(lifecycle),
                            lifecycle,
                            "{locale:?} zoom={zoom} {:?}: lifecycle moved",
                            status.kind
                        );
                    }

                    // Longer status labels (e.g. Approval needed, Starting) grow past the 70pt floor
                    // instead of clipping while keeping the 4pt gap and 22pt lifecycle slot intact.
                    let mut approval = StatusPresentation::new(&AgentStatus::default());
                    approval.kind = StatusKind::Approval;
                    approval.estimated = false;
                    let mut cx = TestAppContext::single();
                    let host = cx.add_window(|_, _| SlotHarness {
                        status: approval.clone(),
                        action: Some(super::super::SessionControlKind::Stop),
                        zoom,
                    });
                    let mut visual = VisualTestContext::from_window(host.into(), &cx);
                    visual.run_until_parked();
                    let indicator = visual.debug_bounds("ISLAND_STATUS_INDICATOR").unwrap();
                    let label = visual.debug_bounds("ISLAND_STATUS_LABEL").unwrap();
                    let lifecycle = visual.debug_bounds("PANE_LIFECYCLE_SLOT").unwrap();
                    assert!(indicator.size.width >= px(SPLIT_STATUS_SLOT_WIDTH * zoom));
                    assert!(label.right() <= indicator.right() + px(0.5));
                    assert!((lifecycle.left() - indicator.right() - px(4. * zoom)).abs() < px(0.5));
                }
            });
        }
    }
}
