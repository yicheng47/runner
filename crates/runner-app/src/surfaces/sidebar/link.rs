//! A chat and its linked missions as one sidebar group (#748): which rows
//! group together, the collapsed summary, the drop zones on a chat row and
//! the Link to chat picker's list.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{prelude::*, relative, rems, AnyElement, Context, SharedString};
use runner_core::protocol::model::Runtime;
use runner_core::protocol::MissionPhase;

use super::projection_index::SidebarProjectionIndex;
use super::{MissionSummary, SessionDisplay, Sidebar, SidebarRow};
use crate::surfaces::sidebar::logic::{AttentionState, DropKind};
use crate::theme;

/// The label a drop carries when it would change a mission's link: same-project
/// link, cross-project move-and-link (#1588), or unlinking from its current chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DropHint {
    Link(String),
    MoveAndLinkProject(String),
    MoveAndLinkRecents,
    Unlink(String),
}

/// The missions each tab row heads, by node id, in their node order.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct LinkGroups {
    by_tab: HashMap<String, Vec<String>>,
    head_of: HashMap<String, String>,
}

impl LinkGroups {
    /// A mission joins the group of the tab that holds its linked chat. A mission
    /// whose chat is archived, or in no tab, stays a flat row.
    pub(super) fn of(rows: &[SidebarRow]) -> Self {
        Self::of_rows(rows.iter())
    }

    pub(super) fn of_rows<'a>(rows: impl IntoIterator<Item = &'a SidebarRow>) -> Self {
        let mut tab_of_session = HashMap::new();
        let mut mission_rows = Vec::new();
        for row in rows {
            match row {
                SidebarRow::Tab { node, members, .. } => {
                    for member in members {
                        if is_agent_chat(member) {
                            tab_of_session.insert(member.session_id.as_str(), node.id.as_str());
                        }
                    }
                }
                SidebarRow::Mission { node, summary, .. } => {
                    if let Some(chat) = summary
                        .mission
                        .linked_chat
                        .as_ref()
                        .filter(|chat| !chat.archived && summary.mission.archived_at.is_none())
                    {
                        mission_rows.push((chat.session_id.as_str(), node));
                    }
                }
            }
        }
        let mut missions = mission_rows
            .into_iter()
            .filter_map(|(session_id, node)| tab_of_session.get(session_id).map(|tab| (*tab, node)))
            .collect::<Vec<_>>();
        missions.sort_by_key(|(_, node)| (node.position, node.id.clone()));
        let mut groups = Self::default();
        for (tab, node) in missions {
            groups
                .by_tab
                .entry(tab.to_owned())
                .or_default()
                .push(node.id.clone());
            groups.head_of.insert(node.id.clone(), tab.to_owned());
        }
        groups
    }

    pub(super) fn missions(&self, tab_node_id: &str) -> &[String] {
        self.by_tab
            .get(tab_node_id)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub(super) fn head(&self, mission_node_id: &str) -> Option<&str> {
        self.head_of.get(mission_node_id).map(String::as_str)
    }
}

/// Partitions filtered candidate rows into `(pinned_rows, section_rows)` while
/// keeping linked chat/mission groups atomic under both Pinned and status
/// filters. Pinned rows are returned in canonical pin order; callers apply
/// their own section ordering to `section_rows`.
pub(super) fn partition_linked_candidates<T>(
    candidates: Vec<(bool, T)>,
    pinned_section: bool,
    is_pin_excluded_head: impl Fn(&str) -> bool,
    source_of: impl Fn(&T) -> &SidebarRow,
) -> (Vec<T>, Vec<T>) {
    let groups = LinkGroups::of_rows(candidates.iter().map(|(_, row)| source_of(row)));
    let mut pinned_ids = std::collections::HashSet::new();
    if pinned_section {
        for (_, row) in &candidates {
            let node = source_of(row).node();
            if node.pinned_position.is_some() {
                let id = node.id.as_str();
                let head = groups.head(id).unwrap_or(id);
                if is_pin_excluded_head(head) {
                    continue;
                }
                pinned_ids.insert(head.to_owned());
            }
        }
        let pinned_heads: Vec<String> = pinned_ids.iter().cloned().collect();
        for head in pinned_heads {
            for mission_id in groups.missions(&head) {
                pinned_ids.insert(mission_id.clone());
            }
        }
    }
    let mut shown: std::collections::HashSet<String> = candidates
        .iter()
        .filter(|(matched, row)| *matched && !pinned_ids.contains(&source_of(row).node().id))
        .map(|(_, row)| source_of(row).node().id.clone())
        .collect();
    let heads: Vec<String> = shown
        .iter()
        .filter_map(|id| groups.head(id).map(str::to_owned))
        .filter(|head| !pinned_ids.contains(head))
        .collect();
    shown.extend(heads);
    for (_, row) in &candidates {
        let id = &source_of(row).node().id;
        if !pinned_ids.contains(id) && groups.head(id).is_some_and(|head| shown.contains(head)) {
            shown.insert(id.clone());
        }
    }
    let mut pinned_rows = Vec::new();
    let mut section_rows = Vec::new();
    for (_, row) in candidates {
        let id = &source_of(&row).node().id;
        if pinned_ids.contains(id) {
            pinned_rows.push(row);
        } else if shown.contains(id) {
            section_rows.push(row);
        }
    }
    pinned_rows.sort_by_cached_key(|row| {
        let node = source_of(row).node();
        (
            node.pinned_position.unwrap_or(i64::MAX),
            node.position,
            node.id.clone(),
        )
    });
    (pinned_rows, section_rows)
}

pub(super) fn is_agent_chat(member: &SessionDisplay) -> bool {
    !Runtime::parse(&member.identity.runtime).is_some_and(Runtime::is_shell)
        && member.archived_at.is_none()
}

/// A mission row's trailing status from the daemon's state: Working, Needs
/// you, Failed, Interrupted, or the unread dot once Settled or Ended. An Ended
/// mission otherwise looks like any stopped mission row (Jason, 2026-11-03).
pub(super) fn phase_attention(phase: MissionPhase, unread: bool) -> AttentionState {
    match phase {
        MissionPhase::NeedsYou => AttentionState::NeedsYou,
        MissionPhase::Failed => AttentionState::Error,
        MissionPhase::Interrupted => AttentionState::Interrupted,
        MissionPhase::Working | MissionPhase::Unknown => AttentionState::Working,
        MissionPhase::Settled | MissionPhase::Ended if unread => AttentionState::Unread,
        MissionPhase::Settled | MissionPhase::Ended => AttentionState::None,
    }
}

/// The trailing element for a phase.
pub(super) fn phase_indicator(phase: MissionPhase, unread: bool) -> AnyElement {
    mission_attention_indicator(phase_attention(phase, unread))
}

/// A mission's state glyph: a mission that needs you shows the status UI's
/// raised hand, where a chat shows its alert.
pub(super) fn mission_attention_indicator(attention: AttentionState) -> AnyElement {
    if attention != AttentionState::NeedsYou {
        return super::elements::attention_indicator(attention);
    }
    gpui::div()
        .size(gpui::rems(12. / 16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            gpui::svg()
                .path("hand.svg")
                .size(gpui::px(12.))
                .text_color(theme::warning()),
        )
        .into_any_element()
}

/// The order a collapsed group names its most urgent state in.
const URGENCY: [MissionPhase; 6] = [
    MissionPhase::NeedsYou,
    MissionPhase::Failed,
    MissionPhase::Interrupted,
    MissionPhase::Working,
    MissionPhase::Settled,
    MissionPhase::Ended,
];

fn linked_group_attention_rank(state: AttentionState) -> u8 {
    match state {
        AttentionState::NeedsYou => 6,
        AttentionState::Error => 5,
        AttentionState::Interrupted => 4,
        AttentionState::Working => 3,
        AttentionState::Unread => 2,
        AttentionState::Unavailable => 1,
        AttentionState::None => 0,
    }
}

/// Chooses the more urgent indicator for a collapsed linked group, matching
/// `URGENCY` (`NeedsYou` before `Error`/`Failed`).
pub(super) fn linked_group_urgent_attention(
    a: AttentionState,
    b: AttentionState,
) -> AttentionState {
    if linked_group_attention_rank(b) > linked_group_attention_rank(a) {
        b
    } else {
        a
    }
}

/// The most urgent state among a group's missions, with how many are in it.
pub(super) fn most_urgent(phases: &[Option<MissionPhase>]) -> Option<(MissionPhase, usize)> {
    URGENCY.into_iter().find_map(|urgent| {
        let count = phases
            .iter()
            .filter(|phase| **phase == Some(urgent))
            .count();
        (count > 0).then_some((urgent, count))
    })
}

/// "2 missions · 1 needs you", the collapsed group's second line.
pub(super) fn collapsed_summary(phases: &[Option<MissionPhase>]) -> String {
    let missions = crate::i18n::tn("count.missions", phases.len());
    match most_urgent(phases) {
        Some((phase, count)) => format!(
            "{missions} · {}",
            crate::i18n::tf(
                match phase {
                    MissionPhase::NeedsYou => "format.link_group_needs_you",
                    MissionPhase::Failed => "format.link_group_failed",
                    MissionPhase::Interrupted => "format.link_group_interrupted",
                    MissionPhase::Working | MissionPhase::Unknown => "format.link_group_working",
                    MissionPhase::Settled => "format.link_group_settled",
                    MissionPhase::Ended => "format.link_group_ended",
                },
                &[("count", count.to_string())],
            )
        ),
        None => missions,
    }
}

/// Where a dragged mission is over a chat row: its top and bottom quarters
/// keep the reorder markers, its middle half links.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChatRowZone {
    Before,
    Link,
    After,
}

pub(super) fn chat_row_zone(y: f32, top: f32, height: f32) -> ChatRowZone {
    let offset = (y - top) / height.max(1.);
    if offset < 0.25 {
        ChatRowZone::Before
    } else if offset > 0.75 {
        ChatRowZone::After
    } else {
        ChatRowZone::Link
    }
}

/// One agent chat the picker can offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatChoice {
    pub(crate) session_id: String,
    pub(crate) title: String,
    pub(crate) identity: crate::chat_icon::ChatIdentity,
    /// When the chat last did anything, for the recency hint and order.
    pub(crate) active_at: Option<i64>,
    pub(crate) missions: usize,
}

impl ChatChoice {
    pub(crate) fn icon(&self) -> crate::chat_icon::ChatIcon {
        self.identity.icon()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PickerEntry {
    Heading(&'static str),
    Chat(ChatChoice),
}

/// How many recently active chats the picker lists before anything is typed.
const RECENT_CHATS: usize = 5;

/// The picker's list: with nothing typed, the chats that already have linked
/// missions and then the most recently active others; typed text searches
/// every chat by title.
pub(crate) fn picker_entries(chats: &[ChatChoice], query: &str) -> Vec<PickerEntry> {
    let query = query.trim().to_lowercase();
    if !query.is_empty() {
        return chats
            .iter()
            .filter(|chat| chat.title.to_lowercase().contains(&query))
            .cloned()
            .map(PickerEntry::Chat)
            .collect();
    }
    let by_recency = |chats: &mut Vec<&ChatChoice>| {
        chats.sort_by(|a, b| b.active_at.cmp(&a.active_at).then(a.title.cmp(&b.title)))
    };
    let mut linked = chats.iter().filter(|chat| chat.missions > 0).collect();
    by_recency(&mut linked);
    let mut recent = chats.iter().filter(|chat| chat.missions == 0).collect();
    by_recency(&mut recent);
    let mut entries = Vec::new();
    if !linked.is_empty() {
        entries.push(PickerEntry::Heading("heading.with_missions"));
        entries.extend(linked.into_iter().cloned().map(PickerEntry::Chat));
    }
    if !recent.is_empty() {
        entries.push(PickerEntry::Heading("heading.recent"));
        entries.extend(
            recent
                .into_iter()
                .take(RECENT_CHATS)
                .cloned()
                .map(PickerEntry::Chat),
        );
    }
    entries
}

/// How a reorder drop changes a mission's link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LinkChange {
    /// Into another group: link to that tab's chat.
    Link(String),
    /// Out of its group among the scope's own rows: unlink.
    Unlink,
}

/// A drop between a group's rows links the mission to the group's chat, a
/// grouped mission dropped among the scope's own rows leaves its chat, and a
/// move within its own group keeps the link.
pub(super) fn link_change(target_group: Option<&str>, head: Option<&str>) -> Option<LinkChange> {
    match (target_group, head) {
        (Some(tab), head) if head != Some(tab) => Some(LinkChange::Link(tab.to_owned())),
        (None, Some(_)) => Some(LinkChange::Unlink),
        _ => None,
    }
}

/// How a deferred `move_item` positions the mission inside its destination
/// scope when resolved from current sidebar state at pick or commit time (#1588).
#[derive(Clone, Debug)]
pub(super) enum PendingPlacement {
    /// Direct drop onto a chat tab: preserve current destination order and
    /// place the mission into its destination scope.
    ScopeEnd,
    /// Between-row drop inside a linked group (`PendingMove::target_tab_node_id`):
    /// preserve the relative slot against live group members at execution time.
    GroupAnchor {
        before_mission_node: Option<String>,
        after_mission_node: Option<String>,
        fallback_index: usize,
    },
}

/// A drop that defers resolving `move_item` until execution time (immediately
/// for single-chat drops, or when the user picks a chat in a multi-chat tab's
/// picker), and is discarded if the picker is cancelled.
#[derive(Clone, Debug)]
pub(super) struct PendingMove {
    pub(super) mission_node_id: String,
    pub(super) target_tab_node_id: String,
    pub(super) target_parent_id: Option<String>,
    pub(super) placement: PendingPlacement,
}

impl PendingMove {
    pub(super) fn group_anchor(
        mission_node_id: String,
        target_parent_id: Option<String>,
        target_tab_node_id: String,
        visible_group: &[String],
        requested_index: usize,
    ) -> Self {
        let others = visible_group
            .iter()
            .filter(|id| id.as_str() != mission_node_id)
            .collect::<Vec<_>>();
        let clamped = requested_index.min(others.len());
        let before_mission_node = others.get(clamped).map(|id| (*id).clone());
        let after_mission_node = clamped
            .checked_sub(1)
            .and_then(|index| others.get(index))
            .map(|id| (*id).clone());
        Self {
            mission_node_id,
            target_tab_node_id,
            target_parent_id,
            placement: PendingPlacement::GroupAnchor {
                before_mission_node,
                after_mission_node,
                fallback_index: clamped,
            },
        }
    }
}

/// Concrete move/link steps resolved from live sidebar state right before
/// writing to the daemon or remote companion (#1588).
#[derive(Clone)]
pub(super) struct ResolvedMove {
    pub(super) node: super::NodeRow,
    pub(super) project: Option<super::NodeRow>,
    pub(super) pre_link_order: Option<Vec<super::NodeRow>>,
    pub(super) post_link_order: Option<Vec<super::NodeRow>>,
}

/// Where the picker opens: beside its menu row as a submenu, or at the pointer
/// after a drop.
#[derive(Clone, Copy, Debug)]
pub(crate) enum PickerAnchor {
    Pointer,
    Row(gpui::Bounds<gpui::Pixels>),
}

/// When a chat last did anything: its tab's last finished turn or visit, else
/// its process's start or stop.
pub(super) fn chat_active_at(
    entry: &runner_core::protocol::DirectSessionEntry,
    nodes: &[runner_core::protocol::node::NodeRow],
) -> Option<i64> {
    let tab = nodes.iter().find(|node| {
        super::PaneLayout::from_node_row(node)
            .is_ok_and(|layout| layout.session_ids().contains(&entry.session_id))
    });
    let stamp = |text: &Option<String>| {
        text.as_deref()
            .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
            .map(|at| at.timestamp_millis())
    };
    [
        tab.and_then(|tab| stamp(&tab.last_completed_at)),
        tab.and_then(|tab| stamp(&tab.last_viewed_at)),
        entry.started_at.map(|at| at.timestamp_millis()),
        entry.stopped_at.map(|at| at.timestamp_millis()),
    ]
    .into_iter()
    .flatten()
    .max()
}

/// A dragged mission held over the middle of a chat's tab row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LinkDrop {
    pub(super) mission_node: String,
    pub(super) tab_node: String,
    /// The tab's agent chats as (session, title).
    pub(super) chats: Vec<(String, String)>,
}

fn collect_pane_sessions(pane: &runner_core::companion::Pane, out: &mut Vec<String>) {
    match pane {
        runner_core::companion::Pane::Leaf {
            session: Some(session),
        } => out.push(session.clone()),
        runner_core::companion::Pane::Leaf { session: None }
        | runner_core::companion::Pane::Unknown(_) => {}
        runner_core::companion::Pane::Split { a, b, .. } => {
            collect_pane_sessions(a, out);
            collect_pane_sessions(b, out);
        }
    }
}

impl super::Sidebar {
    /// The agent chats a mission in `project_id` can link to: unarchived direct
    /// chats in the same project, or in none. `only` narrows them to a tab's.
    pub(crate) fn chat_choices(
        &self,
        project_id: Option<&str>,
        only: Option<&[String]>,
        cx: &gpui::App,
    ) -> Vec<ChatChoice> {
        if self.front_page.is_remote() {
            let Some(overview) = self.remote_overview_ref(cx) else {
                return Vec::new();
            };
            let mut missions = HashMap::<&str, usize>::new();
            for mission in &overview.missions {
                if let Some(chat) = &mission.linked_chat {
                    *missions.entry(chat.session_id.as_str()).or_default() += 1;
                }
            }
            let mut session_ids = Vec::new();
            for tab in &overview.tabs {
                if tab.project.as_deref() == project_id {
                    collect_pane_sessions(&tab.panes, &mut session_ids);
                }
            }
            let mut seen = std::collections::HashSet::new();
            return session_ids
                .into_iter()
                .filter(|session_id| {
                    seen.insert(session_id.clone())
                        && only.is_none_or(|only| only.contains(session_id))
                })
                .filter_map(|session_id| {
                    let session = overview.sessions.get(&session_id)?;
                    if session.kind != runner_core::companion::SessionKind::Chat {
                        return None;
                    }
                    let display = SessionDisplay::remote(&session_id, session, false, false, false);
                    Some(ChatChoice {
                        title: display.label(self.live_title(&session_id, cx).as_deref()),
                        identity: display.identity,
                        active_at: None,
                        missions: missions
                            .get(session_id.as_str())
                            .copied()
                            .unwrap_or_default(),
                        session_id,
                    })
                })
                .collect();
        }
        let store = self.app_store.read(cx);
        let mut missions = HashMap::<&str, usize>::new();
        for summary in &store.missions {
            if let Some(chat) = summary
                .mission
                .linked_chat
                .as_ref()
                .filter(|_| summary.mission.archived_at.is_none())
            {
                *missions.entry(chat.session_id.as_str()).or_default() += 1;
            }
        }
        store
            .sessions
            .iter()
            .filter(|entry| {
                entry.archived_at.is_none()
                    && !Runtime::parse(&entry.agent_runtime).is_some_and(Runtime::is_shell)
                    && entry.project_id.as_deref() == project_id
                    && only.is_none_or(|only| only.contains(&entry.session_id))
            })
            .map(|entry| ChatChoice {
                session_id: entry.session_id.clone(),
                title: super::session_label_live(
                    entry,
                    self.live_title(&entry.session_id, cx).as_deref(),
                ),
                identity: crate::chat_icon::ChatIdentity::direct(entry),
                active_at: chat_active_at(entry, &store.nodes),
                missions: missions
                    .get(entry.session_id.as_str())
                    .copied()
                    .unwrap_or_default(),
            })
            .collect()
    }

    pub(super) fn open_link_picker(
        &mut self,
        mission_id: String,
        only: Option<Vec<String>>,
        pending: Option<PendingMove>,
        anchor: PickerAnchor,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let mission_info = if self.front_page.is_remote() {
            self.remote_overview_ref(cx).and_then(|overview| {
                let mission = overview.missions.iter().find(|m| m.id == mission_id)?;
                Some((
                    mission.project.clone(),
                    mission
                        .linked_chat
                        .as_ref()
                        .map(|chat| chat.session_id.clone()),
                ))
            })
        } else {
            self.app_store
                .read(cx)
                .missions
                .iter()
                .find(|summary| summary.mission.id == mission_id)
                .map(|summary| {
                    (
                        summary.mission.project_id.clone(),
                        summary
                            .mission
                            .linked_chat
                            .as_ref()
                            .map(|chat| chat.session_id.clone()),
                    )
                })
        };
        let Some((mission_project_id, linked_session_id)) = mission_info else {
            return;
        };
        // Cross-project drops onto a multi-chat tab list the target tab's project chats (#1588).
        let project_id = if let Some(pending) = &pending {
            pending.target_parent_id.as_deref().and_then(|parent_id| {
                self.source_nodes(cx)
                    .into_iter()
                    .find(|node| node.id == parent_id)
                    .and_then(|node| node.ref_id)
            })
        } else {
            mission_project_id
        };
        let chats = self.chat_choices(project_id.as_deref(), only.as_deref(), cx);
        let scope = project_id
            .as_deref()
            .and_then(|id| {
                self.source_projects(cx)
                    .into_iter()
                    .find(|project| project.id == id)
                    .map(|project| project.name)
            })
            .unwrap_or_else(|| crate::i18n::text("ui.recents_scope").to_owned());
        let (anchor, beside) = match anchor {
            PickerAnchor::Pointer => (
                gpui::Bounds::new(
                    window.mouse_position(),
                    gpui::size(gpui::px(0.), gpui::px(0.)),
                ),
                false,
            ),
            PickerAnchor::Row(bounds) => (bounds, true),
        };
        let root = cx.entity();
        // As a submenu, Escape returns to the menu it came from.
        let back_root = root.clone();
        let on_back: Option<runner_app::ui::menu::DismissHandler> = beside.then(|| {
            std::rc::Rc::new(move |window: &mut gpui::Window, cx: &mut gpui::App| {
                back_root.update(cx, |this, cx| {
                    this.close_link_picker(cx);
                    if let Some(menu) = &this.context_menu {
                        let focus = menu.read(cx).focus_handle();
                        focus.focus(window, cx);
                    }
                });
            }) as runner_app::ui::menu::DismissHandler
        });
        let pick_root = root.clone();
        let pick_mission = mission_id.clone();
        let picker = cx.new(move |picker_cx| {
            super::link_picker::LinkPicker::new(
                anchor,
                beside,
                on_back,
                scope,
                linked_session_id,
                chats,
                std::rc::Rc::new(move |session, window, cx| {
                    pick_root.update(cx, |this, cx| {
                        this.close_link_picker(cx);
                        this.close_context_menu(window, cx);
                        if let Some(pending) = &pending {
                            match this.resolve_pending_move(pending, cx) {
                                Ok(resolved) => {
                                    this.execute_resolved_link_move(
                                        resolved,
                                        pick_mission.clone(),
                                        session,
                                        cx,
                                    );
                                }
                                Err(error) => {
                                    this.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
                                    this.report_error(error, cx);
                                }
                            }
                            return;
                        }
                        if this.front_page.is_remote() {
                            if let Some(shell) = this.shell.upgrade() {
                                let pick_mission = pick_mission.clone();
                                shell.update(cx, |root, cx| {
                                    root.remote_client.remote_action(
                                        format!("mission:{pick_mission}"),
                                        &["linkMission"],
                                        move |client| {
                                            client.link_mission(pick_mission, session)?;
                                            Ok(Default::default())
                                        },
                                        cx,
                                    );
                                });
                            }
                            return;
                        }
                        this.link_mission_to(pick_mission.clone(), session, cx);
                    });
                }),
                std::rc::Rc::new(move |window, cx| {
                    root.update(cx, |this, cx| {
                        this.close_link_picker(cx);
                        this.close_context_menu(window, cx);
                    });
                }),
                picker_cx,
            )
        });
        let focus = picker.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        self.link_picker = Some(picker);
        self.schedule_shell_notify(cx);
        cx.notify();
    }

    /// Resolve a deferred move from live sidebar/daemon node state right before
    /// execution so intervening reorders or insertions in another window are
    /// preserved and between-row group anchors stay intact (#1588).
    pub(super) fn resolve_pending_move(
        &self,
        pending: &PendingMove,
        cx: &gpui::App,
    ) -> Result<ResolvedMove, String> {
        let fresh_nodes: Vec<super::NodeRow> = if self.front_page.is_remote() {
            self.source_nodes(cx)
        } else {
            self.front_page
                .local_daemon()
                .node_list()
                .map_err(|error| error.to_string())?
                .into_iter()
                .map(Into::into)
                .collect()
        };
        let node = fresh_nodes
            .iter()
            .find(|node| node.id == pending.mission_node_id)
            .cloned()
            .ok_or_else(|| crate::i18n::text("ui.mission_unavailable").to_owned())?;
        let target_tab = fresh_nodes
            .iter()
            .find(|item| {
                item.id == pending.target_tab_node_id
                    && item.node_type == runner_core::protocol::node::NodeType::Tab
            })
            .ok_or_else(|| crate::i18n::text("ui.target_tab_moved_or_unavailable").to_owned())?;
        if target_tab.parent_id != pending.target_parent_id {
            return Err(crate::i18n::text("ui.target_tab_moved_or_unavailable").to_owned());
        }
        let project = match pending.target_parent_id.as_deref() {
            Some(parent_id) => Some(
                fresh_nodes
                    .iter()
                    .find(|item| {
                        item.id == parent_id
                            && item.node_type == runner_core::protocol::node::NodeType::Project
                    })
                    .cloned()
                    .ok_or_else(|| crate::i18n::text("ui.project_unavailable").to_owned())?,
            ),
            None => None,
        };
        let target_parent = pending.target_parent_id.as_deref();
        let cross_project = node.parent_id.as_deref() != target_parent;
        let was_pinned = node.pinned_position.is_some();
        let mut unpinned_nodes = fresh_nodes.clone();
        if let Some(item) = unpinned_nodes.iter_mut().find(|item| item.id == node.id) {
            item.pinned_position = None;
        }
        let ordered = |ids: Vec<String>| {
            ids.into_iter()
                .filter_map(|id| fresh_nodes.iter().find(|item| item.id == id).cloned())
                .collect::<Vec<_>>()
        };

        let (pre_link_order, post_link_order) = match &pending.placement {
            PendingPlacement::ScopeEnd => {
                if !cross_project {
                    (None, None)
                } else {
                    let order = ordered(super::logic::complete_unpinned_scope_order(
                        &fresh_nodes,
                        target_parent,
                        &node.id,
                        std::slice::from_ref(&node.id),
                    ));
                    (Some(order), None)
                }
            }
            PendingPlacement::GroupAnchor {
                before_mission_node,
                after_mission_node,
                fallback_index,
            } => {
                let rows = self.sidebar_rows_for_drag(cx);
                let groups = LinkGroups::of(&rows);
                let mut current_group = groups
                    .missions(&pending.target_tab_node_id)
                    .iter()
                    .filter(|id| id.as_str() != node.id)
                    .filter_map(|id| {
                        fresh_nodes
                            .iter()
                            .find(|item| {
                                item.id == *id && item.parent_id.as_deref() == target_parent
                            })
                            .map(|item| (item.position, item.id.clone()))
                    })
                    .collect::<Vec<_>>();
                current_group.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                let current_group = current_group
                    .into_iter()
                    .map(|(_, id)| id)
                    .collect::<Vec<_>>();
                let insert_index = before_mission_node
                    .as_deref()
                    .and_then(|before| current_group.iter().position(|id| id == before))
                    .or_else(|| {
                        after_mission_node
                            .as_deref()
                            .and_then(|after| current_group.iter().position(|id| id == after))
                            .map(|pos| pos + 1)
                    })
                    .unwrap_or_else(|| (*fallback_index).min(current_group.len()));
                let visible_with_dragged = super::logic::ordered_visible_node_ids_after_drop(
                    &current_group,
                    &node.id,
                    insert_index,
                );
                let positioned = ordered(super::logic::complete_unpinned_scope_order(
                    &unpinned_nodes,
                    target_parent,
                    &node.id,
                    &visible_with_dragged,
                ));
                match (cross_project, was_pinned) {
                    // Cross-project pinned mission: move to the target project first while
                    // keeping target's unpinned order, link (which atomically clears the pin),
                    // then position the now-unpinned mission at the requested group slot.
                    (true, true) => {
                        let pre = ordered(super::logic::complete_unpinned_scope_order(
                            &fresh_nodes,
                            target_parent,
                            &node.id,
                            &[],
                        ));
                        (Some(pre), Some(positioned))
                    }
                    (true, false) => (Some(positioned), None),
                    (false, _) => (None, Some(positioned)),
                }
            }
        };

        Ok(ResolvedMove {
            node,
            project,
            pre_link_order,
            post_link_order,
        })
    }

    /// Execute a resolved move/link sequence locally or over the companion
    /// channel (#1588). Cross-project moves run before `link_mission` to
    /// satisfy the daemon's same-project invariant; same-project moves run
    /// after `link_mission` so a rejected link leaves order untouched.
    pub(super) fn execute_resolved_link_move(
        &mut self,
        resolved: ResolvedMove,
        mission_id: String,
        session_id: String,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.front_page.is_remote() {
            if let Some(shell) = self.shell.upgrade() {
                let needs_move =
                    resolved.pre_link_order.is_some() || resolved.post_link_order.is_some();
                shell.update(cx, |root, cx| {
                    if !needs_move {
                        root.remote_client.remote_action(
                            format!("mission:{mission_id}"),
                            &["linkMission"],
                            move |client| {
                                client.link_mission(mission_id, session_id)?;
                                Ok(Default::default())
                            },
                            cx,
                        );
                    } else {
                        let features: &[&str] = if resolved.pre_link_order.is_some() {
                            &["move", "linkMission"]
                        } else {
                            &["linkMission", "move"]
                        };
                        root.remote_client.remote_action(
                            "sidebar-order".into(),
                            features,
                            move |client| {
                                if let Some(pre) = &resolved.pre_link_order {
                                    client.move_item(
                                        &resolved.node,
                                        resolved.project.as_ref(),
                                        pre,
                                    )?;
                                }
                                client.link_mission(mission_id, session_id)?;
                                if let Some(post) = &resolved.post_link_order {
                                    client.move_item(
                                        &resolved.node,
                                        resolved.project.as_ref(),
                                        post,
                                    )?;
                                }
                                Ok(Default::default())
                            },
                            cx,
                        );
                    }
                });
            }
            return;
        }
        if let Some(pre) = &resolved.pre_link_order {
            match self
                .front_page
                .move_item(&resolved.node, resolved.project.as_ref(), pre)
            {
                Ok(nodes) => {
                    if let Some(nodes) = nodes {
                        if let Some(shell) = self.shell.upgrade() {
                            shell.update(cx, |shell, cx| shell.replace_tab_rows(&nodes, cx));
                        }
                        self.app_store
                            .update(cx, |store, store_cx| store.replace_nodes(nodes, store_cx));
                    }
                }
                Err(error) => {
                    self.report_error(error.to_string(), cx);
                    return;
                }
            }
            if let Err(error) = self.front_page.link_mission(mission_id, session_id) {
                self.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
                self.report_error(error.to_string(), cx);
                return;
            }
            if let Some(post) = &resolved.post_link_order {
                match self
                    .front_page
                    .move_item(&resolved.node, resolved.project.as_ref(), post)
                {
                    Ok(nodes) => {
                        if let Some(nodes) = nodes {
                            if let Some(shell) = self.shell.upgrade() {
                                shell.update(cx, |shell, cx| shell.replace_tab_rows(&nodes, cx));
                            }
                            self.app_store
                                .update(cx, |store, store_cx| store.replace_nodes(nodes, store_cx));
                        }
                        self.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
                    }
                    Err(error) => {
                        self.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
                        self.report_error(error.to_string(), cx);
                    }
                }
            } else {
                self.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
            }
            return;
        }
        // Same-project link: a rejected link leaves the mission where it was.
        if self.link_mission_to(mission_id, session_id, cx) {
            if let Some(post) = &resolved.post_link_order {
                match self
                    .front_page
                    .move_item(&resolved.node, resolved.project.as_ref(), post)
                {
                    Ok(nodes) => {
                        if let Some(nodes) = nodes {
                            if let Some(shell) = self.shell.upgrade() {
                                shell.update(cx, |shell, cx| shell.replace_tab_rows(&nodes, cx));
                            }
                            self.app_store
                                .update(cx, |store, store_cx| store.replace_nodes(nodes, store_cx));
                        }
                        self.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
                    }
                    Err(error) => {
                        self.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
                        self.report_error(error.to_string(), cx);
                    }
                }
            }
        }
    }

    pub(super) fn close_context_menu(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if let Some(menu) = self.context_menu.take() {
            menu.update(cx, |menu, cx| menu.close(window, cx));
            self.schedule_shell_notify(cx);
        }
    }

    pub(super) fn close_link_picker(&mut self, cx: &mut gpui::Context<Self>) {
        if self.link_picker.take().is_some() {
            self.schedule_shell_notify(cx);
            cx.notify();
        }
    }

    pub(crate) fn link_picker(&self) -> Option<gpui::Entity<super::link_picker::LinkPicker>> {
        self.link_picker.clone()
    }

    pub(super) fn link_mission_to(
        &mut self,
        mission_id: String,
        session_id: String,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        if self.front_page.is_remote() {
            if let Some(shell) = self.shell.upgrade() {
                let key = format!("mission:{mission_id}");
                shell.update(cx, |root, cx| {
                    root.remote_client.remote_action(
                        key,
                        &["linkMission"],
                        move |client| {
                            client.link_mission(mission_id, session_id)?;
                            Ok(Default::default())
                        },
                        cx,
                    );
                });
            }
            return false;
        }
        match self.front_page.link_mission(mission_id, session_id) {
            Ok(_) => {
                self.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
                true
            }
            Err(error) => {
                self.report_error(error.to_string(), cx);
                false
            }
        }
    }

    pub(super) fn unlink_mission(&mut self, mission_id: String, cx: &mut gpui::Context<Self>) {
        if self.front_page.is_remote() {
            if let Some(shell) = self.shell.upgrade() {
                let key = format!("mission:{mission_id}");
                shell.update(cx, |root, cx| {
                    root.remote_client.remote_action(
                        key,
                        &["unlinkMission"],
                        move |client| {
                            client.unlink_mission(mission_id)?;
                            Ok(Default::default())
                        },
                        cx,
                    );
                });
            }
            return;
        }
        match self.front_page.unlink_mission(mission_id) {
            Ok(_) => self.refresh_store(crate::app_store::StoreRefreshKind::All, cx),
            Err(error) => self.report_error(error.to_string(), cx),
        }
    }
}

pub(super) fn mission_unread_for_summary(summary: &MissionSummary) -> bool {
    super::rows::mission_status_rollup_with_archiving(summary, false)
        .entries
        .iter()
        .any(|(_, status)| status.unread_since.is_some())
}

pub(super) fn mission_attention_with_archiving(
    summary: &MissionSummary,
    archiving: bool,
) -> AttentionState {
    let attention = match summary.phase {
        Some(phase) => phase_attention(phase, mission_unread_for_summary(summary)),
        None => super::rows::status_attention(
            super::rows::mission_status_rollup_with_archiving(summary, archiving).priority_value(),
        ),
    };
    if archiving {
        attention.max(AttentionState::Working)
    } else {
        attention
    }
}

impl Sidebar {
    /// Whether a mission has output the person has not read.
    pub(super) fn mission_unread(&self, summary: &MissionSummary) -> bool {
        mission_unread_for_summary(summary)
    }

    /// The mission's attention from the daemon's state; an older daemon's
    /// missions fall back to their members' statuses.
    pub(super) fn mission_attention(&self, summary: &MissionSummary) -> AttentionState {
        let archiving = self.archiving_missions.contains(&summary.mission.id);
        mission_attention_with_archiving(summary, archiving)
    }

    /// A mission row's trailing status: its state, with a click focusing the
    /// member that needs attention.
    pub(super) fn render_mission_attention(
        &self,
        summary: &MissionSummary,
        node_id: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let archiving = self.archiving_missions.contains(&summary.mission.id);
        self.render_mission_attention_with_archiving(summary, node_id, archiving, cx)
    }

    pub(super) fn render_mission_attention_with_archiving(
        &self,
        summary: &MissionSummary,
        node_id: &str,
        archiving: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rollup = super::rows::mission_status_rollup_with_archiving(summary, archiving);
        let id = SharedString::from(format!("attention-{node_id}"));
        let Some(phase) = summary.phase.filter(|_| !archiving) else {
            return self.render_rollup_attention(
                rollup,
                Some(node_id.to_owned()),
                archiving,
                false,
                id,
                cx,
            );
        };
        let target = rollup
            .target()
            .map(|session| (node_id.to_owned(), session.to_owned()));
        gpui::div()
            .id(id)
            .debug_selector({
                let id = node_id.to_owned();
                move || format!("MISSION_STATE {id} {phase:?}")
            })
            .flex_none()
            .cursor_pointer()
            .child(phase_indicator(phase, mission_unread_for_summary(summary)))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if let Some((node_id, session)) = &target {
                    this.focus_status_target(node_id, session.clone(), window, cx);
                }
            }))
            .into_any_element()
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_scope(
        &self,
        scope: Vec<SidebarRow>,
        rows: &[SidebarRow],
        groups: &LinkGroups,
        project_id: Option<String>,
        drop_kind: DropKind,
        parent_id: Option<String>,
        tab_index_by_node: &HashMap<String, u8>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let index = self.projection_index(cx);
        let by_id: HashMap<&str, &SidebarRow> = rows
            .iter()
            .map(|row| (row.node().id.as_str(), row))
            .collect();
        let items = scope
            .into_iter()
            .filter(|row| groups.head(&row.node().id).is_none())
            .map(|head| {
                let missions = groups
                    .missions(&head.node().id)
                    .iter()
                    .filter_map(|id| by_id.get(id.as_str()).copied().cloned())
                    .collect();
                super::roles::ProjectedItem { head, missions }
            })
            .collect();
        self.render_projected_scope(
            items,
            project_id,
            drop_kind,
            parent_id,
            tab_index_by_node,
            &index,
            cx,
        )
    }

    /// One scope's projected items, with each linked mission already grouped
    /// beneath its chat head.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_projected_scope(
        &self,
        items: Vec<super::roles::ProjectedItem<SidebarRow>>,
        project_id: Option<String>,
        drop_kind: DropKind,
        parent_id: Option<String>,
        tab_index_by_node: &HashMap<String, u8>,
        index: &SidebarProjectionIndex,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let visible: Rc<[String]> = items
            .iter()
            .map(|item| item.head.node().id.clone())
            .collect::<Vec<_>>()
            .into();
        items
            .into_iter()
            .map(|item| {
                let shortcut_index = tab_index_by_node.get(&item.head.node().id).copied();
                if item.missions.is_empty() {
                    self.render_sidebar_row_with_index(
                        item.head,
                        project_id.clone(),
                        shortcut_index,
                        drop_kind,
                        parent_id.clone(),
                        Rc::clone(&visible),
                        index,
                        cx,
                    )
                } else {
                    self.render_link_group(
                        item.head,
                        item.missions,
                        project_id.clone(),
                        shortcut_index,
                        drop_kind,
                        parent_id.clone(),
                        Rc::clone(&visible),
                        tab_index_by_node,
                        index,
                        cx,
                    )
                }
            })
            .collect()
    }

    /// What the current reorder line says: Link to the chat whose group it sits
    /// in, or Unlink from the chat a grouped mission would leave.
    #[cfg(test)]
    pub(super) fn drop_hint(
        &self,
        rows: &[SidebarRow],
        groups: &LinkGroups,
        cx: &gpui::App,
    ) -> Option<DropHint> {
        let index = self.projection_index(cx);
        self.drop_hint_with_index(rows, groups, &index, cx)
    }

    pub(super) fn drop_hint_with_index(
        &self,
        rows: &[SidebarRow],
        groups: &LinkGroups,
        index: &SidebarProjectionIndex,
        cx: &gpui::App,
    ) -> Option<DropHint> {
        let dragged = self.dragged_id.as_deref()?;
        let target = self.drop_target.as_ref()?;
        if target.kind == DropKind::Project {
            return None;
        }
        let summary = rows.iter().find_map(|row| match row {
            SidebarRow::Mission { node, summary, .. } if node.id == dragged => Some(summary),
            _ => None,
        })?;
        match link_change(target.group.as_deref(), groups.head(dragged))? {
            LinkChange::Link(tab) => rows.iter().find_map(|row| match row {
                SidebarRow::Tab {
                    node,
                    layout,
                    members,
                    ..
                } if node.id == tab => Some(self.link_drop_hint_with_index(
                    dragged,
                    &node.id,
                    self.tab_link_label(layout, members, cx),
                    index,
                    cx,
                )),
                _ => None,
            }),
            LinkChange::Unlink => summary
                .mission
                .linked_chat
                .as_ref()
                .map(|chat| DropHint::Unlink(chat.title.clone())),
        }
    }

    /// A chat's tab row heading its linked missions in one outline, with link
    /// lines from the chat to each mission; collapsed, one row naming the
    /// mission count and the most urgent state.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_link_group(
        &self,
        head: SidebarRow,
        missions: Vec<SidebarRow>,
        project_id: Option<String>,
        shortcut_index: Option<u8>,
        drop_kind: DropKind,
        parent_id: Option<String>,
        visible_ids: Rc<[String]>,
        tab_index_by_node: &HashMap<String, u8>,
        index: &SidebarProjectionIndex,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab_id = head.node().id.clone();
        let collapsed = self
            .settings(cx)
            .sidebar_collapsed_link_groups
            .contains(&tab_id);
        let state = self.group_state(missions.iter().filter_map(|row| match row {
            SidebarRow::Mission { summary, .. } => Some(summary),
            SidebarRow::Tab { .. } => None,
        }));
        // The line starts at the mark as drawn: a pinned row's pin pushes it right, but
        // its rename field shows no pin.
        let renaming = self.rename.as_ref().is_some_and(|rename| {
            rename
                .target
                .matches(runner_core::protocol::node::NodeType::Tab, &tab_id)
        });
        // Under PINNED there is no project rule to clear, so the group keeps no gutter.
        let flush = drop_kind == DropKind::Pinned;
        let shift = if flush { ACTIVE_HEAD_SHIFT } else { HEAD_SHIFT };
        let mark = shift + mark_x(head.node().pinned_position.is_some() && !renaming);
        let selected = self.tab_selected(&tab_id, cx)
            || missions.iter().any(|row| {
                matches!(row, SidebarRow::Mission { summary, .. }
                    if self.mission_selected(&summary.mission.id, cx))
            });
        let toggle = self.link_group_toggle(&tab_id, collapsed, flush, cx);
        let after_marker = format!(
            "{}:{tab_id}:true",
            super::rows_render::marker_prefix(drop_kind)
        );
        let head_attention = head.attention();
        let head = match head {
            SidebarRow::Tab {
                node,
                layout,
                members,
                attention,
                rollup,
            } => self.render_tab_row(
                node,
                layout,
                members,
                attention,
                rollup,
                shortcut_index,
                drop_kind,
                parent_id,
                visible_ids,
                super::rows_render::GroupHead {
                    attention: collapsed.then_some(linked_group_urgent_attention(
                        state.attention,
                        head_attention,
                    )),
                    links: (!collapsed).then_some(missions.len()),
                    summary: collapsed.then(|| state.summary(&tab_id, theme::text_caption())),
                    in_group: true,
                    flush,
                },
                index,
                cx,
            ),
            head => self.render_sidebar_row_with_index(
                head,
                project_id.clone(),
                shortcut_index,
                drop_kind,
                parent_id,
                visible_ids,
                index,
                cx,
            ),
        };
        // The head's box reaches the outline's inner edge; its own padding holds the chevron.
        let reach = if flush { 0. } else { ROW_REACH };
        let head_box = gpui::div().ml(rems(-reach / 16.)).child(head);
        let head_row = gpui::div()
            .relative()
            .child(head_box)
            .children((!collapsed).then(|| head_stub(&tab_id, mark)))
            .child(toggle);
        let mut group = gpui::div()
            .id(SharedString::from(format!("link-group-{tab_id}")))
            .debug_selector({
                let id = tab_id.clone();
                move || format!("LINK_GROUP {id}")
            })
            .relative()
            .flex()
            .flex_col()
            .gap(rems(GROUP_GAP / 16.))
            .when(!flush, |group| {
                group.ml(rems(-GUTTER / 16.)).pl(rems(GUTTER / 16.))
            })
            .pt(gpui::px(1.))
            .when(collapsed, |group| group.pb(gpui::px(1.)))
            .when(!collapsed, |group| group.pb(rems(2. / 16.)))
            .child(head_row);
        group = group_fill(group, selected);
        if collapsed {
            return group
                .child(group_outline(&tab_id, self.hairline))
                .into_any_element();
        }
        let group_ids: Rc<[String]> = missions
            .iter()
            .map(|row| row.node().id.clone())
            .collect::<Vec<_>>()
            .into();
        let last = missions.len().saturating_sub(1);
        for (position, row) in missions.into_iter().enumerate() {
            let SidebarRow::Mission {
                node,
                summary,
                attention,
            } = row
            else {
                continue;
            };
            let shortcut_index = tab_index_by_node.get(&node.id).copied();
            let mission_parent = node.parent_id.clone();
            let element = self.render_mission_row(
                node,
                summary,
                attention,
                project_id.clone(),
                shortcut_index,
                DropKind::Leaf,
                mission_parent,
                Rc::clone(&group_ids),
                Some((
                    tab_id.clone(),
                    if flush {
                        MissionShape::flush(mark, position == last)
                    } else {
                        MissionShape::projects(mark, position == last)
                    },
                )),
                index,
                cx,
            );
            group = group.child(linked_mission(
                element,
                &tab_id,
                position,
                mark,
                position == last,
                reach,
            ));
        }
        let line_after = (self.drop_marker.as_deref() == Some(after_marker.as_str()))
            .then(|| super::rows_render::drop_line(self.drop_hint.as_ref(), true));
        group
            .child(group_outline(&tab_id, self.hairline))
            .children(line_after.into_iter().flatten())
            .into_any_element()
    }
}

/// A group's missions summed up for its collapsed row.
pub(super) struct GroupState {
    phases: Vec<Option<MissionPhase>>,
    urgent: Option<MissionPhase>,
    /// The most urgent mission's indicator, shown on the collapsed chat row.
    pub(super) attention: AttentionState,
}

impl GroupState {
    /// "2 missions · 1 needs you", coloured by the most urgent state, at the size of
    /// the line it takes the place of.
    pub(super) fn summary(&self, tab_id: &str, size: gpui::Rems) -> AnyElement {
        let id = tab_id.to_owned();
        gpui::div()
            .debug_selector(move || format!("LINK_GROUP_SUMMARY {id}"))
            .min_w(gpui::px(0.))
            .truncate()
            .text_size(size)
            .text_color(match self.urgent {
                Some(MissionPhase::NeedsYou | MissionPhase::Interrupted) => theme::warning(),
                Some(MissionPhase::Failed) => theme::danger(),
                _ => theme::faint(),
            })
            .child(collapsed_summary(&self.phases))
            .into_any_element()
    }
}

impl Sidebar {
    pub(super) fn group_state<'a>(
        &self,
        missions: impl Iterator<Item = &'a MissionSummary>,
    ) -> GroupState {
        let missions = missions.collect::<Vec<_>>();
        let phases = missions
            .iter()
            .map(|summary| summary.phase)
            .collect::<Vec<_>>();
        let urgent = most_urgent(&phases).map(|(phase, _)| phase);
        let unread = missions.iter().any(|summary| self.mission_unread(summary));
        let phase_state = urgent
            .map(|phase| phase_attention(phase, unread))
            .unwrap_or_default();
        let attention = missions.iter().fold(phase_state, |acc, summary| {
            let child = linked_group_urgent_attention(
                self.mission_attention(summary),
                super::rows::status_attention(
                    self.mission_status_rollup(*summary).priority_value(),
                ),
            );
            linked_group_urgent_attention(acc, child)
        });
        GroupState {
            attention,
            phases,
            urgent,
        }
    }

    /// The chevron that collapses a group, 9 px inside the outline and at least 6 px
    /// before the chat row's first glyph, centred on the row. Projects and Active share
    /// one collapse state per group (Jason, 2026-11-03); Active's outline has no gutter.
    pub(super) fn link_group_toggle(
        &self,
        tab_id: &str,
        collapsed: bool,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let gutter = if active { 0. } else { GUTTER };
        let toggle_id = tab_id.to_owned();
        gpui::div()
            .id(SharedString::from(format!("link-group-toggle-{tab_id}")))
            .debug_selector({
                let id = tab_id.to_owned();
                move || format!("LINK_GROUP_TOGGLE {id}")
            })
            .absolute()
            .top_0()
            .bottom_0()
            .left(rems((CHEVRON_INSET - gutter + 1.) / 16.))
            .w(rems(CHEVRON / 16.))
            .flex()
            .items_center()
            .cursor_pointer()
            .child(
                gpui::svg()
                    .path(if collapsed {
                        "chevron-right.svg"
                    } else {
                        "chevron-down.svg"
                    })
                    .size(rems(CHEVRON / 16.))
                    .text_color(theme::faint()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let id = toggle_id.clone();
                this.update_app_settings(cx, true, move |settings| {
                    if !settings.sidebar_collapsed_link_groups.remove(&id) {
                        settings.sidebar_collapsed_link_groups.insert(id.clone());
                    }
                    true
                });
                cx.notify();
            }))
            .into_any_element()
    }
}

/// The Active view's linked group: the chat's row and its active missions in
/// one outline, joined by link lines, as in Projects; collapsed, the chat's row alone.
/// `flush` is `true` in top-level sections (`PINNED`, `SESSIONS`) and `false`
/// inside `ROLES`, where the outline reaches into the 8 px gap clear of the straight guide.
#[allow(clippy::too_many_arguments)]
pub(super) fn active_link_group(
    tab_id: &str,
    head: AnyElement,
    toggle: AnyElement,
    missions: Vec<AnyElement>,
    selected: bool,
    pinned: bool,
    flush: bool,
    line_after: Option<Vec<AnyElement>>,
    hairline: gpui::Pixels,
) -> gpui::Div {
    let shift = if flush { ACTIVE_HEAD_SHIFT } else { HEAD_SHIFT };
    let mark = shift + mark_x(pinned);
    let reach = if flush { 0. } else { ROW_REACH };
    let last = missions.len().saturating_sub(1);
    let collapsed = missions.is_empty();
    let head_box = if flush {
        head
    } else {
        gpui::div()
            .ml(rems(-reach / 16.))
            .child(head)
            .into_any_element()
    };
    group_fill(gpui::div(), selected)
        .debug_selector({
            let id = tab_id.to_owned();
            move || format!("ACTIVE_LINK_GROUP {id}")
        })
        .relative()
        .flex()
        .flex_col()
        .gap(rems(GROUP_GAP / 16.))
        .when(!flush, |group| {
            group.ml(rems(-GUTTER / 16.)).pl(rems(GUTTER / 16.))
        })
        .pt(gpui::px(1.))
        .when(collapsed, |group| group.pb(gpui::px(1.)))
        .when(!collapsed, |group| group.pb(rems(2. / 16.)))
        .child(
            gpui::div()
                .relative()
                .child(head_box)
                .children((!missions.is_empty()).then(|| head_stub(tab_id, mark)))
                .child(toggle),
        )
        .children(missions.into_iter().enumerate().map(|(index, mission)| {
            linked_mission(mission, tab_id, index, mark, index == last, reach)
        }))
        .child(group_outline(tab_id, hairline))
        .children(line_after.into_iter().flatten())
}

/// Sidebar geometry, in 1/16 rem: a row's border and padding put its mark's centre
/// here, and a pin glyph before the mark moves it right.
fn mark_x(pinned: bool) -> f32 {
    if pinned {
        33.
    } else {
        17.
    }
}

/// A mission's flag sits 20 px right of the chat's mark: its row's own border and
/// padding (11) take up the rest of this indent after the mark's centre (17).
const MISSION_INDENT_FROM_MARK: f32 = 3.;
/// A branch stops this short of the mission's flag.
const BRANCH_GAP: f32 = 3.;
const GROUP_GAP: f32 = 2.;
const CHEVRON: f32 = 10.;
/// How far a group's outline reaches left of its rows, for its chevron: inside a
/// project's padding, clear of the project's rule, and into the sidebar's own.
const GUTTER: f32 = 6.;
/// The chevron sits this far inside the outline's inner edge (Jason, 2026-11-03).
const CHEVRON_INSET: f32 = 9.;
/// And at least this far before the chat row's first glyph, pin or mark.
const CHEVRON_GAP: f32 = 6.;
/// How far a group's rows reach left of the scope's rows, to the outline's inner edge.
const ROW_REACH: f32 = GUTTER - 1.;
/// A group head's own left padding: the shift, a row's usual padding, and that reach.
const HEAD_PAD: f32 = HEAD_SHIFT + 10. + ROW_REACH;
/// A group head's corners follow the outline's inner edge.
const HEAD_RADIUS: f32 = 5.;

/// A group head's row, renaming or not: the outline is its border, so it spans the
/// outline's inner width, holds the chevron in its own padding and follows its corners.
/// `flush`: a pinned group, which has no project rule to clear and so lies flush
/// with the pinned rows, as in Active (#1649).
pub(super) fn head_shape(
    row: gpui::Stateful<gpui::Div>,
    collapsed: bool,
    flush: bool,
) -> gpui::Stateful<gpui::Div> {
    if flush {
        return active_head_shape(row, collapsed);
    }
    shape_row(row, true, collapsed, HEAD_PAD, HEAD_RADIUS)
}

/// The same in Active, whose head row lies under the outline itself.
pub(super) fn active_head_shape(
    row: gpui::Stateful<gpui::Div>,
    collapsed: bool,
) -> gpui::Stateful<gpui::Div> {
    shape_row(
        row,
        true,
        collapsed,
        ACTIVE_HEAD_SHIFT + 10.,
        HEAD_RADIUS + 1.,
    )
}

/// A linked mission's row, renaming or not: like its head it spans the outline's
/// inner width with no border of its own, so the indent to its flag is its own padding.
/// Only the group's last row rounds, into the outline's bottom corners.
#[derive(Clone, Copy)]
pub(super) struct MissionShape {
    pad: f32,
    radius: f32,
    last: bool,
}

impl MissionShape {
    /// Under a chat whose mark is at `mark`.
    pub(super) fn projects(mark: f32, last: bool) -> Self {
        Self {
            pad: mark + MISSION_INDENT_FROM_MARK + 10. + ROW_REACH,
            radius: HEAD_RADIUS,
            last,
        }
    }

    /// The same in Active, whose rows lie under the outline itself.
    pub(super) fn active(pinned: bool, last: bool) -> Self {
        Self::flush(ACTIVE_HEAD_SHIFT + mark_x(pinned), last)
    }

    /// Under a chat in a guttered Active group (inside Roles' straight guide).
    pub(super) fn role_active(pinned: bool, last: bool) -> Self {
        Self::projects(HEAD_SHIFT + mark_x(pinned), last)
    }

    /// Under a chat whose mark is at `mark` in a group with no gutter.
    pub(super) fn flush(mark: f32, last: bool) -> Self {
        Self {
            pad: mark + MISSION_INDENT_FROM_MARK + 10.,
            radius: HEAD_RADIUS + 1.,
            last,
        }
    }

    pub(super) fn apply(self, row: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
        #[cfg(test)]
        let row = crate::theme_snapshot::note_border("LINKED_MISSION_ROW_STYLE", row);
        shape_row(row, false, self.last, self.pad, self.radius)
    }
}

fn shape_row(
    row: gpui::Stateful<gpui::Div>,
    round_top: bool,
    round_bottom: bool,
    pad: f32,
    radius: f32,
) -> gpui::Stateful<gpui::Div> {
    let corner = |round: bool| rems(if round { radius / 16. } else { 0. });
    row.pl(rems(pad / 16.))
        .rounded_tl(corner(round_top))
        .rounded_tr(corner(round_top))
        .rounded_bl(corner(round_bottom))
        .rounded_br(corner(round_bottom))
}
/// The chat row moves right to make that room, and its line and missions with it:
/// the outline's border, the inset, the chevron and the gap, less the 11 px a row's
/// own border and padding already leave before its first glyph.
const HEAD_SHIFT: f32 = 1. - GUTTER + CHEVRON_INSET + CHEVRON + CHEVRON_GAP - 11.;
/// Active's outline is the group's own edge, with no gutter.
const ACTIVE_HEAD_SHIFT: f32 = HEAD_SHIFT + GUTTER;

fn link_color() -> gpui::Hsla {
    theme::faint()
}

/// A group's card under its rows and inside its outline: one selection for the
/// whole group while the chat or one of its missions is selected (#1649).
fn group_fill<E: Styled>(group: E, selected: bool) -> E {
    let group = group.rounded(rems(6. / 16.)).bg(if selected {
        theme::chrome_selected()
    } else {
        theme::chrome_group()
    });
    #[cfg(test)]
    let group = crate::theme_snapshot::note_fill("LINK_GROUP_FILL_STYLE", group);
    group
}

/// The hairline around a group, over its rows so it never moves them.
fn group_outline(tab: &str, hairline: gpui::Pixels) -> impl IntoElement {
    let tab = tab.to_owned();
    let outline = gpui::div()
        .absolute()
        .inset_0()
        .rounded(rems(6. / 16.))
        .border(hairline)
        .border_color(theme::chrome_selected_border());
    #[cfg(test)]
    let outline = crate::theme_snapshot::record_border("LINK_GROUP_OUTLINE_STYLE", outline);
    outline.debug_selector(move || format!("LINK_GROUP_OUTLINE {tab}"))
}

/// The line from below the chat's mark to the bottom of its row, continued by
/// the first mission's line across the gap between them.
fn head_stub(tab: &str, mark: f32) -> impl IntoElement {
    let tab = tab.to_owned();
    gpui::div()
        .debug_selector(move || format!("LINK_STUB {tab}"))
        .absolute()
        .left(rems((mark - 0.5) / 16.))
        .top(relative(0.5))
        .bottom(rems(-GROUP_GAP / 16.))
        .w(gpui::px(1.))
        .flex()
        .flex_col()
        .child(gpui::div().flex_none().h(rems(8. / 16.)))
        .child(recorded_fill(
            "LINK_STUB_FILL",
            gpui::div().flex_1().bg(link_color()),
        ))
}

/// Tests read back a surface's fill by its name.
fn recorded_fill(id: &'static str, element: gpui::Div) -> gpui::Div {
    #[cfg(test)]
    return crate::theme_snapshot::record_fill(id, element);
    #[cfg(not(test))]
    {
        let _ = id;
        element
    }
}

/// One mission in its chat's group: its row reaches `reach` left to the outline, with
/// the line down past its flag and a branch ending before it, drawn over the row's
/// fill. The last mission's line curves into its branch.
fn linked_mission(
    row: AnyElement,
    tab: &str,
    index: usize,
    mark: f32,
    last: bool,
    reach: f32,
) -> impl IntoElement {
    let left = rems((mark - 0.5) / 16.);
    let branch = rems((MISSION_INDENT_FROM_MARK + 11. - BRANCH_GAP + 0.5) / 16.);
    let key = format!("{tab} {index}");
    let line = gpui::div()
        .absolute()
        .left(left)
        .top(rems(-GROUP_GAP / 16.))
        .border_color(link_color());
    gpui::div()
        .relative()
        .child(gpui::div().ml(rems(-reach / 16.)).child(row))
        .map(|wrapper| {
            if last {
                let key = key.clone();
                wrapper.child(
                    line.debug_selector(move || format!("LINK_BRANCH {key}"))
                        .bottom(relative(0.5))
                        .w(branch)
                        .border_l_1()
                        .border_b_1()
                        .rounded_bl(rems(6. / 16.)),
                )
            } else {
                let line_key = key.clone();
                wrapper
                    .child(
                        line.debug_selector(move || format!("LINK_LINE {line_key}"))
                            .bottom_0()
                            .border_l_1(),
                    )
                    .child(
                        gpui::div()
                            .debug_selector(move || format!("LINK_BRANCH {key}"))
                            .absolute()
                            .left(left)
                            .top(relative(0.5))
                            .w(branch)
                            .h(gpui::px(1.))
                            .bg(link_color()),
                    )
            }
        })
}
