mod actions;
mod attach;
mod attachment_view;
pub(crate) mod attachments;
mod composer;
mod composer_model;
mod drawer;
mod events;
mod feed;
mod feed_model;
mod input;
#[cfg(test)]
mod launch_tests;
mod rail;
pub(crate) use rail::RemoteMissionFocusHandles;
mod remote;
pub(crate) use remote::RemoteMissionSnapshot;
#[cfg(test)]
mod remote_tests;
mod routing;
mod state;
mod terminal_pane;
#[cfg(test)]
mod tests;
mod view;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{div, px, rems, App, Bounds, Entity, Pixels, SharedString, WeakEntity, Window};
use runner_app::ui::{
    CopyValueButton, PopoverMenu, Scrollbar, ScrollbarMetrics, SessionControlKind, TextField,
};
use runner_core::protocol::model::{
    Event, EventKind, Mission, MissionStatus, SessionStatus, SlotWithRole,
};
use runner_core::protocol::session::SessionRow;
use runner_core::SignalKind;

use super::front_page::client::is_concurrent_resume_error;
use super::*;
use crate::surfaces::mission_workspace::composer_model::ComposerState;
use crate::surfaces::mission_workspace::feed_model::{message_text, FeedBlock};
use crate::surfaces::side_panel::PanelViewId;
use crate::ui::markdown::{FeedMarkdown, FeedSelection};
use crate::*;

const WORKSPACE_TABS_HEIGHT: f32 = 38.;
const MISSION_RAIL_TRANSITION_MS: u64 = 200;
const FEED_ROW_HEIGHT_HINT: f32 = 100.;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FeedRow {
    Block(usize),
    Message {
        group: usize,
        event: usize,
        part: usize,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum MissionTab {
    Feed,
    Session(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MissionTransitionKind {
    Starting,
    Resuming,
    Restarting,
}

#[derive(Clone, Copy)]
struct MissionTransition {
    kind: MissionTransitionKind,
    started_at: Instant,
    baseline_seq: u64,
    generation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SlotOverlayState {
    Archiving,
    Resuming,
    Starting,
    Stopped,
    None,
}

fn resolve_slot_overlay(
    archiving: bool,
    transition: Option<MissionTransitionKind>,
    status: SessionStatus,
) -> SlotOverlayState {
    if archiving {
        SlotOverlayState::Archiving
    } else if transition == Some(MissionTransitionKind::Resuming) {
        SlotOverlayState::Resuming
    } else if matches!(
        transition,
        Some(MissionTransitionKind::Starting | MissionTransitionKind::Restarting)
    ) {
        SlotOverlayState::Starting
    } else if status != SessionStatus::Running {
        SlotOverlayState::Stopped
    } else {
        SlotOverlayState::None
    }
}

fn transition_to_begin_on_spawn(
    existing: Option<MissionTransitionKind>,
) -> Option<MissionTransitionKind> {
    existing
        .is_none()
        .then_some(MissionTransitionKind::Starting)
}

fn mission_slot_actions_available(
    status: Option<MissionStatus>,
    archived: bool,
    secondary: bool,
) -> bool {
    status == Some(MissionStatus::Running) && !archived && !secondary
}

fn mission_divider_label(event: &Event) -> String {
    let kind = event.signal_kind();
    let time = format_event_time(event);
    match kind {
        Some(SignalKind::RoleJoined | SignalKind::RoleRemoved) => {
            let handle = event.payload["handle"].as_str().unwrap_or_default();
            let (verb, action) = if kind == Some(SignalKind::RoleJoined) {
                (
                    crate::i18n::text("word.joined"),
                    crate::i18n::text("word.added"),
                )
            } else {
                (
                    crate::i18n::text("word.left"),
                    crate::i18n::text("word.removed"),
                )
            };
            crate::i18n::tf(
                "format.by_you",
                &[
                    ("handle", (handle).to_string()),
                    ("verb", (verb).to_string()),
                    ("action", (action).to_string()),
                    ("time", (time).to_string()),
                ],
            )
        }
        Some(SignalKind::MissionReopened) => {
            crate::i18n::tf("format.mission_reopened", &[("time", time.to_string())])
        }
        Some(SignalKind::MissionStopped) => {
            crate::i18n::tf("format.mission_stopped", &[("time", (time).to_string())])
        }
        _ => crate::i18n::tf("format.mission_started", &[("time", (time).to_string())]),
    }
}

fn slot_resumability(
    member: &crate::surfaces::front_page::model::MissionMemberDisplay,
    catalog: &[runner_core::protocol::runtime::RuntimeCatalogEntry],
) -> crate::surfaces::front_page::model::SlotResumability {
    use crate::surfaces::front_page::model::SlotResumability;
    if member.unsupported_launch_definition_version.is_some()
        || member.resumability == SlotResumability::Unavailable
    {
        return SlotResumability::Unavailable;
    }
    if !crate::runtime_ui::catalog_capabilities(catalog, &member.runtime).supports_resume {
        return SlotResumability::Fresh;
    }
    member.resumability
}

fn stopped_slot_description(
    handle: &str,
    others: usize,
    resumability: crate::surfaces::front_page::model::SlotResumability,
) -> String {
    use crate::surfaces::front_page::model::SlotResumability;
    let others = if others == 1 {
        crate::i18n::text("ui.1_other_slot_is").into()
    } else {
        crate::i18n::tf(
            "format.other_slots_are",
            &[("others", (others).to_string())],
        )
    };
    let key = match resumability {
        SlotResumability::Saved => {
            "format.s_pty_is_closed_still_running_resume_continues_its_conversation_where_it_left"
        }
        SlotResumability::Fresh => {
            "format.s_pty_is_closed_still_running_resume_starts_fresh_with_brief"
        }
        SlotResumability::Unknown => {
            "format.s_pty_is_closed_still_running_resume_continues_or_starts_fresh_with_brief"
        }
        SlotResumability::Unavailable => "format.s_slot_uses_newer_launch_format_update_runner",
    };
    crate::i18n::tf(
        key,
        &[
            ("handle", (handle).to_string()),
            ("others", (others).to_string()),
        ],
    )
}

fn mission_paused_description(
    members: &[crate::surfaces::front_page::model::MissionMemberDisplay],
    catalog: &[runner_core::protocol::runtime::RuntimeCatalogEntry],
) -> &'static str {
    use crate::surfaces::front_page::model::SlotResumability;
    if members.is_empty() {
        return crate::i18n::text(
            "ui.all_slots_are_paused_resume_to_respawn_every_slot_and_pick_up_the_conversation_the_event_l",
        );
    }
    let mut saved = 0usize;
    let mut fresh = 0usize;
    let mut unknown = 0usize;
    let mut unavailable = 0usize;
    for member in members {
        match slot_resumability(member, catalog) {
            SlotResumability::Saved => saved += 1,
            SlotResumability::Fresh => fresh += 1,
            SlotResumability::Unknown => unknown += 1,
            SlotResumability::Unavailable => unavailable += 1,
        }
    }
    let key = if unavailable == members.len() {
        "ui.all_slots_use_newer_launch_format_update_runner"
    } else if unavailable > 0 {
        "ui.some_slots_use_newer_launch_format_update_runner"
    } else if unknown > 0 {
        "ui.all_slots_are_paused_resume_respawns_every_slot_the_event_log_is_preserved"
    } else if saved == members.len() {
        "ui.all_slots_are_paused_resume_to_respawn_every_slot_and_pick_up_the_conversation_the_event_l"
    } else if fresh == members.len() {
        "ui.all_slots_are_paused_resume_starts_fresh_processes_with_briefs_the_event_log_is_preserved"
    } else {
        "ui.all_slots_are_paused_resume_continues_saved_slots_and_starts_fresh_for_the_rest"
    };
    crate::i18n::text(key)
}

fn resumable_stopped_session_ids(
    members: &[crate::surfaces::front_page::model::MissionMemberDisplay],
) -> Vec<String> {
    members
        .iter()
        .filter(|session| {
            session.session.status != SessionStatus::Running
                && session.unsupported_launch_definition_version.is_none()
        })
        .map(|session| session.session.id.clone())
        .collect()
}

fn slot_controls(status: SessionStatus) -> [SessionControlKind; 2] {
    [
        if status == SessionStatus::Running {
            SessionControlKind::Stop
        } else {
            SessionControlKind::Resume
        },
        SessionControlKind::Restart,
    ]
}

fn focused_slot_action_target(
    active_tab: &MissionTab,
    status: Option<SessionStatus>,
    action: SessionControlKind,
) -> Option<&str> {
    let MissionTab::Session(session_id) = active_tab else {
        return None;
    };
    match (action, status) {
        (SessionControlKind::Stop, Some(SessionStatus::Running))
        | (SessionControlKind::Resume, Some(SessionStatus::Stopped | SessionStatus::Crashed)) => {
            Some(session_id)
        }
        _ => None,
    }
}

fn slot_control_title(action: SessionControlKind, overrides: &keymap::KeymapOverrides) -> String {
    let (label, binding) = match action {
        SessionControlKind::Stop => (crate::i18n::text("ui.stop"), Some("stop-session")),
        SessionControlKind::Resume => (crate::i18n::text("ui.resume"), Some("resume-session")),
        SessionControlKind::Restart => (crate::i18n::text("ui.restart"), None),
        SessionControlKind::Resuming => (crate::i18n::text("ui.resuming"), None),
        SessionControlKind::Back => (crate::i18n::text("ui.back_to_role"), None),
    };
    binding
        .and_then(|id| keymap::effective_binding(id, overrides))
        .map_or_else(
            || label.to_owned(),
            |combo| format!("{label} · {}", keymap::format_combo(&combo)),
        )
}

fn restart_confirm_body(handle: &str) -> String {
    crate::i18n::tf(
        "format.restart_slot_conversation",
        &[("handle", handle.to_owned())],
    )
}

fn stop_all_title(running_count: usize) -> String {
    if running_count == 1 {
        crate::i18n::text("ui.stop_the_running_slot").into()
    } else {
        crate::i18n::tf(
            "format.stop_all_running_slots",
            &[("running_count", (running_count).to_string())],
        )
    }
}

const STOP_ALL_BODY: &str =
    "ui.every_slot_s_pty_is_killed_and_whatever_turn_it_is_on_is_cut_off_the_mission_stays_open_ea";

/// The text of a signal the feed shows in its own words.
fn mission_signal_body(event: &Event) -> String {
    crate::i18n::tf(
        "format.runner_restarted_mid_turn",
        &[("handle", event.from.clone())],
    )
}

fn mission_signal_author(event: &Event) -> (&str, String) {
    match event.from.as_str() {
        "router" | "runner" => ("system", "system".into()),
        "human" if event.signal_kind() == Some(SignalKind::SlotRestarted) => {
            ("human", "you".into())
        }
        author => (author, format!("@{author}")),
    }
}

fn slot_restart_signal_summary(event: &Event) -> Option<String> {
    (event.signal_kind() == Some(SignalKind::SlotRestarted)).then(|| {
        crate::i18n::tf(
            "format.signal_slot_restarted_fresh_conversation_brief_re_sent",
            &[(
                "handle",
                (event
                    .payload
                    .get("handle")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("?"))
                .to_string(),
            )],
        )
    })
}

fn mission_drawer_available(archived: bool, secondary: bool) -> bool {
    !archived && !secondary
}

fn drawer_session_should_take_focus(layout: &MissionLayout, session_id: &str) -> bool {
    layout.drawer.open() && layout.drawer.active_shell() == Some(session_id)
}

#[derive(Clone)]
enum MissionMenuAction {
    Pin,
    Rename,
    StopAll,
    Archive,
}

pub(crate) struct MissionRenameModal {
    mission_id: String,
    original: String,
    input: Entity<TextField>,
    close_focus: FocusHandle,
    cancel_focus: FocusHandle,
    submit_focus: FocusHandle,
    submitting: bool,
    error: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct MissionRestoreFallback {
    pub(crate) offer_id: u64,
    pub(crate) target: super::front_page::FrontPageTarget,
    pub(crate) mission_id: String,
    pub(crate) slot_session_id: Option<String>,
    pub(crate) prompt: crate::surfaces::worktree_restore::RestoreFallbackPrompt,
}

pub(crate) struct MissionWorkspace {
    pub(super) render_regions: HashMap<String, Entity<super::render_cache::CachedRegion<Self>>>,
    client: super::front_page::FrontPageClient,
    presentation: remote::MissionPresentation,
    window_label: String,
    shell: WeakEntity<NativeRoot>,
    sidebar: Option<WeakEntity<super::sidebar::Sidebar>>,
    app_store: Entity<AppStore>,
    store_revisions: StoreRevisions,
    drawer_title_revisions: HashMap<String, u64>,
    rendered_slot_statuses: RefCell<HashMap<String, Option<runner_core::protocol::AgentStatus>>>,
    attached: HashMap<String, AttachedChat>,
    mission_node_id: Option<String>,
    layout: MissionLayout,
    drawer_focus: FocusHandle,
    drawer_was_focused: bool,
    _drawer_focus_subscriptions: Vec<gpui::Subscription>,
    drawer_close_focus_token: u64,
    drawer_close_focus_subscription: Option<gpui::Subscription>,
    #[cfg(test)]
    drawer_close_gates: std::collections::VecDeque<crate::test_support::StagedReplyGate>,
    drawer_resizing: bool,
    pending_drawer_resizes: usize,
    pending_drawer_selections: usize,
    drawer_selection_seq: u64,
    starting_drawer_shells: HashSet<String>,
    drawer_write: Option<futures::channel::oneshot::Receiver<()>>,
    closing_drawer_shells: HashSet<String>,
    drawer_exit_codes: HashMap<String, Option<i32>>,
    active: bool,
    sidebar_collapsed: bool,
    rail_visibility: SidebarVisibilityTransition,
    root_focus: FocusHandle,
    titlebar_drag_armed: bool,
    pub mission_id: Option<String>,
    generation: u64,
    refresh_generation: u64,
    event_resync_generation: u64,
    mission: Option<Mission>,
    sessions: Vec<SessionRow>,
    events: Vec<Event>,
    event_ids: HashSet<String>,
    session_statuses: BTreeMap<String, SessionActivityState>,
    session_observations: BTreeMap<String, runner_core::protocol::status::AgentStatus>,
    feed_blocks: Vec<FeedBlock>,
    feed_rows: Vec<FeedRow>,
    feed_block_starts: Vec<usize>,
    feed_markdown: RefCell<HashMap<String, Rc<FeedMarkdown>>>,
    feed_markdown_image_mode: Cell<crate::ui::markdown::CompactImageMode>,
    feed_local_images: Rc<RefCell<attachment_view::FeedLocalImages>>,
    #[cfg(test)]
    feed_block_builds: std::cell::Cell<usize>,
    feed_selection: Option<FeedSelection>,
    feed_selecting: bool,
    askers_by_question: HashMap<String, String>,
    resolved_asks: HashMap<String, runner_core::model::QuestionOutcome>,
    question_focus: RefCell<HashMap<String, gpui::FocusHandle>>,
    pending_ask_choices: HashMap<String, String>,
    submitting_asks: HashSet<String>,
    feed_list: gpui::ListState,
    feed_scrollbar: Entity<Scrollbar>,
    feed_scrollbar_metrics: Rc<Cell<ScrollbarMetrics>>,
    feed_measured_width: Option<Pixels>,
    feed_needs_height_hints: Cell<bool>,
    feed_vertical_padding: Pixels,
    feed_empty_panel_min_height: std::cell::Cell<Pixels>,
    feed_was_near_bottom: bool,
    feed_has_new_messages: bool,
    remote_feed_history_loaded: bool,
    roster: Vec<SlotWithRole>,
    composer: ComposerState,
    composer_input: Entity<TextField>,
    composer_was_focused: bool,
    _composer_focus_subscriptions: Vec<gpui::Subscription>,
    drafts: HashMap<String, ComposerState>,
    remove_attachment_focus: [FocusHandle; runner_core::attachments::MAX_ATTACHMENTS],
    attachment_tray_scroll: gpui::ScrollHandle,
    feed_attachments: attachment_view::FeedAttachments,
    composer_anchor: Option<Bounds<Pixels>>,
    _composer_subscription: Subscription,
    pub(crate) loading: bool,
    loading_overlay_visible: bool,
    last_render_attach_error: Option<String>,
    warning: Option<crate::i18n::Text>,
    pub(crate) restore_fallback: Option<MissionRestoreFallback>,
    pub(super) restore_fallback_seq: u64,
    active_tab: MissionTab,
    open_tabs: Vec<String>,
    last_measured_terminal_size: Option<CachedTerminalSize>,
    last_grid_hint: Option<((u16, u16), u64)>,
    grid_hint_pending: bool,
    transitions: HashMap<String, MissionTransition>,
    next_transition_generation: u64,
    slot_actions: HashSet<String>,
    slot_exit_codes: HashMap<String, Option<i32>>,
    stop_all_confirm: bool,
    restart_confirm: Option<String>,
    remove_confirm: Option<String>,
    stopping: bool,
    resuming: bool,
    archiving: bool,
    secondary: bool,
    primary_label: Option<String>,
    rail_surfaces: crate::surfaces::side_panel::PanelSurfaces,
    rail_open: Option<bool>,
    pub(crate) rail_maximized: bool,
    pub(crate) rail_focus: FocusHandle,
    rail_return_focus: Option<FocusHandle>,
    rail_pending_show_changes: u64,
    rail_switched: bool,
    rail_resizing: bool,
    rail_width_anim: SidebarVisibilityTransition,
    rail_width_mode: Option<(bool, bool)>,
    rail_sheet_anim: SidebarVisibilityTransition,
    rails_by_mission: HashMap<String, crate::surfaces::side_panel::SavedPanel>,
    rail_files: crate::surfaces::files::FilesPanel,
    action_menu: Entity<PopoverMenu>,
    menu_actions: Vec<MissionMenuAction>,
    /// The pin the header's menu offers to change, to redraw it when a
    /// linked mission's group is pinned elsewhere or switches pin-blocking views.
    menu_pinned: bool,
    menu_pin_blocked: bool,
    remote_host_prefix: Option<String>,
    pub(crate) rename_modal: Option<MissionRenameModal>,
    mission_id_copy: Entity<CopyValueButton>,
    mission_worktree_copy: Entity<CopyValueButton>,
    session_key_copies: HashMap<String, Entity<CopyValueButton>>,
    mark_viewed_in_flight: bool,
    pending_mark_viewed_session: Option<String>,
    mark_viewed_task: Option<gpui::Task<()>>,
    _store_subscription: Subscription,
}

#[derive(Clone)]
struct MissionLoadResult {
    mission: Mission,
    roster: Vec<SlotWithRole>,
    sessions: Vec<SessionRow>,
    events: Vec<Event>,
}

#[derive(Clone)]
struct MissionRailResizeDrag;

impl Render for MissionRailResizeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(1.)).h(px(1.))
    }
}

fn action_failure(
    action: impl Into<crate::i18n::Text>,
    error: impl AsRef<str>,
) -> crate::i18n::Text {
    let raw = error.as_ref();
    let detail = raw
        .split_once(": ")
        .filter(|(prefix, _)| {
            prefix
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
        })
        .map(|(_, detail)| detail)
        .unwrap_or(raw);
    crate::i18n::message_with(
        "format.couldn_t",
        &[("action", action.into()), ("detail", detail.into())],
    )
}

/// Session tabs truncate their handle down to this width before the strip
/// starts scrolling, so a crowded strip stays inside the content column.
const MISSION_TAB_MIN_WIDTH: f32 = 112.;

fn mission_tab(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(rems(28. / 16.))
        .flex_none()
        .px(rems(12. / 16.))
        .flex()
        .items_center()
        .rounded_md()
        .when(active, |tab| tab.bg(theme::panel()))
        .cursor_pointer()
        .text_size(theme::text_body())
        .text_color(if active {
            theme::text()
        } else {
            theme::muted()
        })
        .hover(|tab| tab.text_color(theme::text()))
        .child(label.into())
}

/// The permission mode a mission started with, read from the first
/// `mission_start` signal's payload (feature 527). Missions recorded
/// before the key existed have no section. Rendered as the spec's
/// human label: `bypass`, `auto`, or `role default`.
fn mission_permission_mode_label(events: &[Event]) -> Option<String> {
    events
        .iter()
        .find(|event| event.signal_kind() == Some(SignalKind::MissionStart))
        .and_then(|event| event.payload.get("permission_mode"))
        .and_then(serde_json::Value::as_str)
        .map(|mode| match mode {
            "role-default" | "runner-default" => {
                crate::i18n::text("ui.mission_role_default").to_owned()
            }
            "auto" => crate::i18n::text("permission.auto").into(),
            "bypass" => crate::i18n::text("permission.bypass").into(),
            _ => mode.replace('-', " "),
        })
}

fn format_event_time(event: &Event) -> String {
    event
        .ts
        .with_timezone(&chrono::Local)
        .format(crate::i18n::text("date.time"))
        .to_string()
}

fn mission_tab_in_direction(
    tabs: &[MissionTab],
    active: &MissionTab,
    direction: isize,
) -> Option<MissionTab> {
    if tabs.len() < 2 {
        return None;
    }
    let current = tabs.iter().position(|tab| tab == active);
    let next = current.map_or(0, |current| {
        (current as isize + direction).rem_euclid(tabs.len() as isize) as usize
    });
    Some(tabs[next].clone())
}

#[cfg(test)]
impl MissionWorkspace {
    pub(crate) fn test_composer_focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer_input.read(cx).focus_handle().clone()
    }

    pub(crate) fn test_composer_text(&self, cx: &App) -> String {
        self.composer_input.read(cx).text().to_owned()
    }

    pub(crate) fn test_composer_caret(&self, cx: &App) -> usize {
        self.composer_input.read(cx).caret_offset()
    }

    pub(crate) fn test_set_composer_caret(&self, offset: usize, cx: &mut Context<Self>) {
        self.composer_input
            .update(cx, |input, cx| input.set_caret(offset, cx));
    }

    pub(crate) fn test_select_mission_feed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select_mission_feed(window, cx);
    }

    pub(crate) fn test_open_rename_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_mission_rename(window, cx);
    }

    pub(crate) fn test_close_rename_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_mission_rename(window, cx);
    }

    pub(crate) fn test_rename_modal_focused(&self, window: &Window, cx: &App) -> bool {
        self.rename_modal
            .as_ref()
            .is_some_and(|modal| modal.input.read(cx).focus_handle().is_focused(window))
    }

    pub(crate) fn test_composer_focus_state(&self) -> (bool, bool, bool) {
        (
            self.composer_was_focused,
            self.drawer_was_focused,
            self.feed_composer_focusable(),
        )
    }

    pub(crate) fn test_composer_posting(&self) -> bool {
        self.composer.posting
    }

    pub(crate) fn test_post_current_mission_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.post_current_mission_composer(window, cx);
    }
}

impl Render for MissionWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::render_counts::count_render("mission-workspace", cx);
        let _turn = crate::stall_watchdog::enter_turn("mission_workspace.render");
        self.render_mission_workspace(window, cx)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CachedTerminalSize {
    measured: (u16, u16),
    layout_estimate: (u16, u16),
}

fn preferred_terminal_size(
    measured: Option<(u16, u16)>,
    cached: Option<CachedTerminalSize>,
    estimated: (u16, u16),
) -> (u16, u16) {
    measured
        .or_else(|| {
            cached
                .filter(|cached| cached.layout_estimate == estimated)
                .map(|cached| cached.measured)
        })
        .unwrap_or(estimated)
}
