use std::rc::Rc;

use super::elements::{
    sidebar_row_label, sidebar_row_shell, sidebar_row_trailing_slot, tab_shortcut_pill,
};
use super::rows_render::GroupHead;
use super::*;
use crate::surfaces::sidebar::logic::{AttentionState, DropKind};
use runner_app::ui::agent_status::StatusRollup;
use runner_core::protocol::model::Runtime;
use runner_core::protocol::status::{AgentStatus, Lifecycle};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum ActiveGroup {
    /// Tabs (chats, splits and terminals) in creation order.
    Sessions,
    /// Standalone missions in creation order.
    Missions,
}

/// An Active section drop target (#1588).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ActiveDrop {
    PinEmpty {
        node_id: String,
        unlink_mission_id: Option<String>,
    },
    Unpin {
        node_id: String,
        group: ActiveGroup,
    },
    Unlink {
        node_id: String,
        mission_id: String,
        chat_title: String,
    },
}

impl ActiveDrop {
    pub(super) fn dragged_id(&self) -> &str {
        match self {
            Self::PinEmpty { node_id, .. }
            | Self::Unpin { node_id, .. }
            | Self::Unlink { node_id, .. } => node_id,
        }
    }
}

pub(super) fn active_group_for_row(row: &SidebarRow) -> ActiveGroup {
    match row {
        SidebarRow::Tab { .. } => ActiveGroup::Sessions,
        SidebarRow::Mission { .. } => ActiveGroup::Missions,
    }
}

#[derive(Clone)]
pub(super) struct ActiveSidebarRow {
    pub(super) source: SidebarRow,
    group: ActiveGroup,
    rollup: StatusRollup,
}

pub(super) type ActiveGroupItem = super::roles::ProjectedItem<ActiveSidebarRow>;

pub(super) struct ActiveProjection {
    pub(super) pinned: Vec<ActiveGroupItem>,
    pub(super) roles: Vec<super::roles::ProjectedRoleGroup<ActiveSidebarRow>>,
    pub(super) sessions: Vec<ActiveGroupItem>,
    pub(super) missions: Vec<ActiveGroupItem>,
}

impl ActiveProjection {
    pub(super) fn is_empty(&self) -> bool {
        self.pinned.is_empty()
            && self.roles.is_empty()
            && self.sessions.is_empty()
            && self.missions.is_empty()
    }

    pub(super) fn items(&self, group: ActiveGroup) -> &[ActiveGroupItem] {
        match group {
            ActiveGroup::Sessions => &self.sessions,
            ActiveGroup::Missions => &self.missions,
        }
    }

    fn rows(&self) -> impl Iterator<Item = &ActiveSidebarRow> {
        self.pinned
            .iter()
            .chain(
                self.roles
                    .iter()
                    .flat_map(|group| group.visible_items.iter()),
            )
            .chain(self.sessions.iter())
            .chain(self.missions.iter())
            .flat_map(|item| std::iter::once(&item.head).chain(item.missions.iter()))
    }

    pub(super) fn all_sources(&self) -> Vec<SidebarRow> {
        self.rows().map(|row| row.source.clone()).collect()
    }

    #[cfg(test)]
    pub(super) fn flatten_rows(&self) -> Vec<ActiveSidebarRow> {
        self.rows().cloned().collect()
    }
}

struct ActiveItemContext<'a> {
    pinned_section: bool,
    in_pinned_section: bool,
    in_role_group: bool,
    visible_pinned: &'a Rc<[String]>,
}

struct ActiveRowDrag {
    pinned_section: bool,
    in_pinned_section: bool,
    in_role_group: bool,
    is_linked_mission: bool,
    visible_pinned: Rc<[String]>,
    after_group: bool,
}

impl ActiveGroup {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::Missions => "missions",
        }
    }
}

impl ActiveSidebarRow {
    pub(super) fn group(&self) -> ActiveGroup {
        self.group
    }

    #[cfg(test)]
    pub(super) fn title_and_icon(
        &self,
        live_title: impl Fn(&str) -> Option<String>,
    ) -> (String, ChatIcon) {
        self.title_and_icon_in(live_title, false)
    }

    pub(super) fn title_and_icon_in(
        &self,
        live_title: impl Fn(&str) -> Option<String>,
        in_role_group: bool,
    ) -> (String, ChatIcon) {
        match &self.source {
            SidebarRow::Tab {
                layout, members, ..
            } => {
                let pane_count = layout.root.leaves().len();
                let single_identity = (pane_count == 1)
                    .then(|| members.first().map(|member| &member.identity))
                    .flatten();
                (
                    super::elements::tab_label_live(layout, members, live_title),
                    super::menus::sidebar_tab_icon(pane_count, single_identity, in_role_group),
                )
            }
            SidebarRow::Mission { summary, .. } => {
                (summary.mission.title.clone(), ChatIcon::mission())
            }
        }
    }

    fn apply_rollup_target(&self, mut row: SidebarShortcutRow) -> SidebarShortcutRow {
        if let (SidebarActivationTarget::Tab { session_id, .. }, Some(target)) =
            (&mut row.target, self.rollup.target())
        {
            *session_id = target.to_owned();
        }
        row
    }

    pub(super) fn shortcut_row_with_index(
        &self,
        index: &SidebarProjectionIndex,
    ) -> SidebarShortcutRow {
        self.apply_rollup_target(self.source.shortcut_row_with_index(index))
    }

    #[cfg(test)]
    pub(super) fn shortcut_row(&self, nodes: &[impl SidebarNodeRef]) -> SidebarShortcutRow {
        self.apply_rollup_target(self.source.shortcut_row(nodes))
    }
}

fn active_session_status(session: &SessionDisplay, status: Option<&AgentStatus>) -> AgentStatus {
    let mut status = status.cloned().unwrap_or(AgentStatus {
        lifecycle: Lifecycle::Running,
        ..Default::default()
    });
    match session.status {
        SessionStatus::Running => {}
        SessionStatus::Stopped => status.lifecycle = Lifecycle::Stopped,
        SessionStatus::Crashed => status.lifecycle = Lifecycle::Error,
    }
    status
}

fn sort_active_rows(rows: &mut [ActiveSidebarRow]) {
    rows.sort_by_cached_key(|row| {
        let node = row.source.node();
        (
            row.group(),
            node.created_at
                .as_deref()
                .and_then(|created| chrono::DateTime::parse_from_rfc3339(created).ok()),
            node.id.clone(),
        )
    });
}

#[cfg(test)]
pub(super) fn active_location(
    project: Option<&runner_core::protocol::project::ProjectRow>,
    cwd: Option<&str>,
    home: Option<&str>,
) -> String {
    active_location_with_checkout(project, cwd, None, home)
}

#[cfg(test)]
pub(super) fn active_location_with_checkout(
    project: Option<&runner_core::protocol::project::ProjectRow>,
    cwd: Option<&str>,
    checkout: Option<&runner_core::protocol::worktree::WorktreeCheckout>,
    home: Option<&str>,
) -> String {
    let pane = super::location::PaneLocationInput {
        label: "",
        cwd,
        checkout,
    };
    super::location::resolve_row_location(
        project,
        &[pane],
        home,
        super::location::LocationMode::Local,
    )
    .active_line
}

pub(super) fn active_section_drop_outline(key: &'static str, collapsed: bool) -> gpui::Div {
    div()
        .debug_selector(move || format!("ACTIVE_SECTION_OUTLINE {key}"))
        .absolute()
        .top(rems(-2. / 16.))
        .bottom(if collapsed {
            rems(2. / 16.)
        } else {
            rems(-4. / 16.)
        })
        .left(rems(8. / 16.))
        .right(rems(8. / 16.))
        .rounded(if collapsed {
            rems(6. / 16.)
        } else {
            rems(8. / 16.)
        })
        .border_1()
        .border_color(theme::accent())
        .bg(theme::with_alpha(theme::accent(), 0.06))
}

impl Sidebar {
    pub(super) fn resolved_active_projection(
        &self,
        view: &crate::app_settings::SidebarView,
        cx: &App,
    ) -> ActiveProjection {
        let index = self.projection_index(cx);
        self.resolved_active_projection_with_index(view, &index, cx)
    }

    pub(super) fn resolved_active_projection_with_index(
        &self,
        view: &crate::app_settings::SidebarView,
        index: &SidebarProjectionIndex,
        cx: &App,
    ) -> ActiveProjection {
        let Some(shell) = self.shell.upgrade() else {
            return ActiveProjection {
                pinned: Vec::new(),
                roles: Vec::new(),
                sessions: Vec::new(),
                missions: Vec::new(),
            };
        };
        let shell = shell.read(cx);
        self.resolved_active_projection_for_tabs_with_index(&shell.tabs, view, index, cx)
    }

    #[cfg(test)]
    pub(super) fn resolved_active_rows(&self, cx: &App) -> Vec<ActiveSidebarRow> {
        let view = self
            .settings(cx)
            .sidebar
            .view(crate::app_settings::PresetKind::Active);
        self.resolved_active_projection(&view, cx).flatten_rows()
    }

    #[cfg(test)]
    pub(super) fn resolved_active_rows_for_tabs(
        &self,
        tabs: &TabSet,
        cx: &App,
    ) -> Vec<ActiveSidebarRow> {
        let view = self
            .settings(cx)
            .sidebar
            .view(crate::app_settings::PresetKind::Active);
        self.resolved_active_projection_for_tabs(tabs, &view, cx)
            .flatten_rows()
    }

    pub(super) fn resolved_active_projection_for_tabs(
        &self,
        tabs: &TabSet,
        view: &crate::app_settings::SidebarView,
        cx: &App,
    ) -> ActiveProjection {
        let index = self.projection_index(cx);
        self.resolved_active_projection_for_tabs_with_index(tabs, view, &index, cx)
    }

    pub(super) fn resolved_active_projection_for_tabs_with_index(
        &self,
        tabs: &TabSet,
        view: &crate::app_settings::SidebarView,
        index: &SidebarProjectionIndex,
        cx: &App,
    ) -> ActiveProjection {
        let all_rows = self.resolved_sidebar_rows_for_tabs(tabs, cx);
        self.resolved_active_projection_from_rows(all_rows, view, index, cx)
    }

    pub(super) fn resolved_active_projection_from_rows(
        &self,
        all_rows: Vec<SidebarRow>,
        view: &crate::app_settings::SidebarView,
        index: &SidebarProjectionIndex,
        cx: &App,
    ) -> ActiveProjection {
        #[cfg(test)]
        super::projection_index::metrics::record_active_projection_build();
        let store = self.app_store.read(cx);
        let mission_members = if self.front_page.is_remote() {
            HashSet::new()
        } else {
            store
                .missions
                .iter()
                .flat_map(|summary| summary.session_statuses.iter().map(|(id, _)| id.as_str()))
                .collect::<HashSet<_>>()
        };
        let mut candidates = Vec::new();
        for source in all_rows {
            let (group, rollup, live, archiving, mandatory) = match &source {
                SidebarRow::Tab { members, .. } => {
                    let members = members
                        .iter()
                        .filter(|session| {
                            session.archived_at.is_none()
                                && !mission_members.contains(session.session_id.as_str())
                        })
                        .collect::<Vec<_>>();
                    if members.is_empty() {
                        continue;
                    }
                    let mandatory = self.tab_has_mandatory_attention(members.iter().copied(), cx);
                    #[cfg(test)]
                    super::projection_index::metrics::record_tab_status_scan();
                    let is_shell = |session: &SessionDisplay| {
                        Runtime::parse(&session.identity.runtime).is_some_and(Runtime::is_shell)
                    };
                    let entries = members
                        .iter()
                        .filter_map(|session| {
                            let mut status = active_session_status(
                                session,
                                self.session_status(&session.session_id, cx).as_ref(),
                            );
                            let archiving = self.archiving_sessions.contains(&session.session_id);
                            if is_shell(session) {
                                if !archiving
                                    && !super::rows::status_has_mandatory_attention(
                                        session, &status,
                                    )
                                {
                                    return None;
                                }
                                status = super::rows::shell_rollup_status(status);
                            }
                            if archiving {
                                super::rows::mark_archiving_status(&mut status);
                            }
                            Some((session.session_id.clone(), status))
                        })
                        .collect();
                    let archiving = members
                        .iter()
                        .any(|session| self.archiving_sessions.contains(&session.session_id));
                    (
                        ActiveGroup::Sessions,
                        StatusRollup { entries },
                        members
                            .iter()
                            .any(|session| session.status == SessionStatus::Running),
                        archiving,
                        mandatory,
                    )
                }
                SidebarRow::Mission { summary, .. } => {
                    if summary.mission.archived_at.is_some() {
                        continue;
                    }
                    (
                        ActiveGroup::Missions,
                        self.mission_status_rollup(summary),
                        summary.mission.running && summary.any_session_live,
                        self.archiving_missions.contains(&summary.mission.id),
                        false,
                    )
                }
            };
            let attention = match &source {
                SidebarRow::Mission { summary, .. } => self
                    .mission_attention(summary)
                    .max(super::rows::status_attention(rollup.priority_value())),
                SidebarRow::Tab { .. } => super::rows::status_attention(rollup.priority_value()),
            };
            let interrupted = attention == AttentionState::Interrupted
                || rollup
                    .entries
                    .iter()
                    .any(|(_, status)| status.interrupted_since.is_some());
            let matched = mandatory
                || super::logic::row_matches_status(
                    live,
                    attention,
                    interrupted,
                    archiving,
                    view.statuses,
                );
            candidates.push((
                matched,
                ActiveSidebarRow {
                    source,
                    group,
                    rollup,
                },
            ));
        }
        // A chat heads its linked group while it or any of its missions matches,
        // and a shown group keeps every linked mission, Ended included, until it
        // is archived. When the Pinned section is on, every pinned item and its
        // linked group render only under PINNED and never repeat below.
        let groups =
            super::link::LinkGroups::of_rows(candidates.iter().map(|(_, row)| &row.source));
        let roles_grouped = view.shows_roles_section();
        let grouped_role_heads: HashSet<&str> = if roles_grouped {
            candidates
                .iter()
                .filter_map(|(_, row)| {
                    self.role_identity_for_row_in(&row.source, index)
                        .map(|_| row.source.node().id.as_str())
                })
                .collect()
        } else {
            HashSet::new()
        };
        let mut pinned_ids = HashSet::new();
        if view.pinned_section {
            for (_, row) in &candidates {
                if row.source.node().pinned_position.is_some() {
                    let id = row.source.node().id.as_str();
                    let head = groups.head(id).unwrap_or(id);
                    if grouped_role_heads.contains(head) {
                        continue;
                    }
                    pinned_ids.insert(head.to_owned());
                }
            }
            let pinned_heads = pinned_ids.iter().cloned().collect::<Vec<_>>();
            for head in pinned_heads {
                for mission_id in groups.missions(&head) {
                    pinned_ids.insert(mission_id.clone());
                }
            }
        }
        let mut shown = candidates
            .iter()
            .filter(|(matched, row)| *matched && !pinned_ids.contains(&row.source.node().id))
            .map(|(_, row)| row.source.node().id.clone())
            .collect::<HashSet<_>>();
        let heads = shown
            .iter()
            .filter_map(|id| groups.head(id).map(str::to_owned))
            .filter(|head| !pinned_ids.contains(head))
            .collect::<Vec<_>>();
        shown.extend(heads);
        for (_, row) in &candidates {
            let id = &row.source.node().id;
            if !pinned_ids.contains(id) && groups.head(id).is_some_and(|head| shown.contains(head))
            {
                shown.insert(id.clone());
            }
        }
        let mut pinned = Vec::new();
        let mut rows = Vec::new();
        for (_, row) in candidates {
            let id = &row.source.node().id;
            if pinned_ids.contains(id) {
                pinned.push(row);
            } else if shown.contains(id) {
                rows.push(row);
            }
        }
        pinned.sort_by_cached_key(|row| {
            let node = row.source.node();
            (
                node.pinned_position.unwrap_or(i64::MAX),
                node.position,
                node.id.clone(),
            )
        });
        sort_active_rows(&mut rows);

        let group_items = |section_rows: &[ActiveSidebarRow],
                           section_groups: &super::link::LinkGroups,
                           by_id: &HashMap<&str, &ActiveSidebarRow>,
                           group_filter: Option<ActiveGroup>|
         -> Vec<ActiveGroupItem> {
            section_rows
                .iter()
                .filter(|row| {
                    group_filter.is_none_or(|g| row.group() == g)
                        && section_groups.head(&row.source.node().id).is_none()
                })
                .map(|head| {
                    let missions = section_groups
                        .missions(&head.source.node().id)
                        .iter()
                        .filter_map(|id| {
                            #[cfg(test)]
                            super::projection_index::metrics::record_lookup_visit();
                            by_id.get(id.as_str()).copied().cloned()
                        })
                        .collect();
                    ActiveGroupItem {
                        head: head.clone(),
                        missions,
                    }
                })
                .collect()
        };

        let pinned_groups = super::link::LinkGroups::of_rows(pinned.iter().map(|row| &row.source));
        let pinned_by_id: HashMap<&str, &ActiveSidebarRow> = pinned
            .iter()
            .map(|row| (row.source.node().id.as_str(), row))
            .collect();
        let pinned = group_items(&pinned, &pinned_groups, &pinned_by_id, None);

        let rows_groups = super::link::LinkGroups::of_rows(rows.iter().map(|row| &row.source));
        let rows_by_id: HashMap<&str, &ActiveSidebarRow> = rows
            .iter()
            .map(|row| (row.source.node().id.as_str(), row))
            .collect();
        let raw_sessions = group_items(
            &rows,
            &rows_groups,
            &rows_by_id,
            Some(ActiveGroup::Sessions),
        );
        let super::roles::PartitionedRoles {
            roles,
            remaining: sessions,
        } = self.partition_role_groups_in(raw_sessions, view, |row| &row.source, index, cx);
        let missions = group_items(
            &rows,
            &rows_groups,
            &rows_by_id,
            Some(ActiveGroup::Missions),
        );
        ActiveProjection {
            pinned,
            roles,
            sessions,
            missions,
        }
    }

    #[cfg(test)]
    pub(super) fn render_active_groups(
        &self,
        projection: ActiveProjection,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let index = self.projection_index(cx);
        let launcher = self.launcher_row_location_with_index(&index, cx);
        self.render_active_groups_with_index(projection, launcher.as_ref(), &index, window, cx)
    }

    pub(super) fn render_active_groups_with_index(
        &self,
        projection: ActiveProjection,
        launcher: Option<&super::view::LauncherRow>,
        index: &SidebarProjectionIndex,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut list = div().flex().flex_col();
        if projection.is_empty() {
            return list
                .child(
                    div()
                        .px_5()
                        .py_2()
                        .text_size(theme::text_body())
                        .text_color(theme::faint())
                        .child(crate::i18n::text("ui.nothing_active")),
                )
                .into_any_element();
        }
        let view = if self.active_session_preset(cx) == crate::app_settings::PresetKind::Projects {
            self.settings(cx)
                .sidebar
                .view(crate::app_settings::PresetKind::Active)
        } else {
            self.active_session_view(cx)
        };
        let pinned_section = view.pinned_section;
        let dragged_id = self.dragged_id.as_deref();
        let has_pinned = !projection.pinned.is_empty();

        if pinned_section && !has_pinned {
            if dragged_id.is_some_and(|id| self.empty_pin_drop(id, cx).is_some()) {
                list = list.child(self.render_active_drop_to_pin(cx));
            }
        } else if has_pinned {
            list = list.child(self.render_active_section(
                "pinned",
                "heading.pinned",
                None,
                &projection.pinned,
                true,
                pinned_section,
                index,
                cx,
            ));
        }
        if !projection.roles.is_empty() {
            list = list.child(self.render_roles_section(
                &projection.roles,
                launcher,
                |row| &row.source,
                |item, cx| self.render_active_role_item(item, pinned_section, index, cx),
                window,
                cx,
            ));
        }
        for (group, label) in [
            (ActiveGroup::Sessions, "heading.sessions"),
            (ActiveGroup::Missions, "heading.missions"),
        ] {
            let items = projection.items(group);
            if items.is_empty() {
                if dragged_id.is_some_and(|id| self.active_section_drop(id, group, cx).is_some()) {
                    list = list.child(self.render_active_empty_section_drop(group, label, cx));
                }
                continue;
            }
            list = list.child(self.render_active_section(
                group.key(),
                label,
                Some(group),
                items,
                false,
                pinned_section,
                index,
                cx,
            ));
        }
        list.into_any_element()
    }

    pub(super) fn render_active_drop_to_pin(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .px_3()
            .pb_3()
            .child(self.render_active_drop_to_pin_box(cx))
            .into_any_element()
    }

    pub(super) fn render_active_drop_to_pin_box(&self, cx: &mut Context<Self>) -> AnyElement {
        let active = self.drop_marker.as_deref() == Some("active:pin");
        div()
            .id("active-drop-to-pin")
            .debug_selector(move || {
                if active {
                    "ACTIVE_DROP_TO_PIN_ACTIVE".into()
                } else {
                    "ACTIVE_DROP_TO_PIN".into()
                }
            })
            .w_full()
            .px(rems(10. / 16.))
            .py(rems(8. / 16.))
            .rounded(rems(7. / 16.))
            .border_1()
            .border_dashed()
            .border_color(theme::accent())
            .bg(theme::with_alpha(
                theme::accent(),
                if active { 0.14 } else { 0.07 },
            ))
            .flex()
            .items_center()
            .justify_center()
            .gap(rems(6. / 16.))
            .child(
                gpui::svg()
                    .flex_none()
                    .path("pin.svg")
                    .size(rems(11. / 16.))
                    .text_color(theme::accent()),
            )
            .child(
                div()
                    .text_size(theme::text_meta())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme::accent())
                    .child(crate::i18n::text("ui.drop_to_pin")),
            )
            .on_drag_move::<SidebarNodeDrag>(cx.listener(
                |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                    let dragged = event.drag(cx).node_id.clone();
                    if !event.bounds.contains(&event.event.position) {
                        if this.drop_marker.as_deref() == Some("active:pin") {
                            this.clear_drop_target(&dragged, cx);
                        }
                        return;
                    }
                    if let Some(drop) = this.empty_pin_drop(&dragged, cx) {
                        this.set_active_drop(&dragged, drop, "active:pin".into(), cx);
                    } else if this.drop_marker.as_deref() == Some("active:pin") {
                        this.clear_drop_target(&dragged, cx);
                    }
                },
            ))
            .on_drop(cx.listener(|this, drag: &SidebarNodeDrag, window, cx| {
                this.commit_sidebar_drop(&drag.node_id, window, cx);
            }))
            .into_any_element()
    }

    pub(super) fn active_section_header_pill(&self, key: &'static str) -> Option<AnyElement> {
        match self.active_drop.as_ref()? {
            ActiveDrop::PinEmpty { .. } => {
                let text = crate::i18n::text("ui.drop_to_pin").to_owned();
                let pill_label = text.clone();
                Some(
                    super::rows_render::drop_pill("pin.svg", text)
                        .flex_shrink_0()
                        .max_w(gpui::relative(0.80))
                        .debug_selector(move || format!("ACTIVE_SECTION_PILL {key} {pill_label}"))
                        .into_any_element(),
                )
            }
            ActiveDrop::Unpin { .. } => {
                let text = crate::i18n::text("ui.unpin").to_owned();
                let pill_label = text.clone();
                Some(
                    super::rows_render::drop_pill("pin-off.svg", text)
                        .flex_shrink_0()
                        .max_w(gpui::relative(0.80))
                        .debug_selector(move || format!("ACTIVE_SECTION_PILL {key} {pill_label}"))
                        .into_any_element(),
                )
            }
            ActiveDrop::Unlink { chat_title, .. } => {
                let text =
                    crate::i18n::tf("format.unlink_from_chat", &[("chat", chat_title.clone())]);
                let pill_label = text.clone();
                Some(
                    super::rows_render::drop_pill("link-2-off.svg", text)
                        .flex_shrink_0()
                        .max_w(gpui::relative(0.80))
                        .debug_selector(move || format!("ACTIVE_SECTION_PILL {key} {pill_label}"))
                        .into_any_element(),
                )
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_active_section_header(
        &self,
        key: &'static str,
        label: &'static str,
        count: Option<usize>,
        collapsed: bool,
        section_drop_active: bool,
        has_header_pill: bool,
        trailing: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .relative()
            .h(rems(24. / 16.))
            .pl_5()
            .when(has_header_pill, |header| {
                header.pr(rems(8. / 16.)).gap(rems(4. / 16.))
            })
            .when(!has_header_pill, |header| header.pr_3().gap_2())
            .pb(rems(6. / 16.))
            .flex()
            .items_center()
            .justify_between()
            .when(collapsed && section_drop_active, |header| {
                header.child(active_section_drop_outline(key, true))
            })
            .child(
                div()
                    .id(SharedString::from(format!("toggle-active-{key}")))
                    .debug_selector(move || format!("ACTIVE_GROUP_TOGGLE {key}"))
                    .group("sidebar-active-group-toggle")
                    .when(has_header_pill, |toggle| toggle.flex_1().overflow_hidden())
                    .when(!has_header_pill, |toggle| toggle.flex_none())
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap(rems(6. / 16.))
                    .cursor_pointer()
                    .text_size(theme::text_meta())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme::faint())
                    .hover(|header| header.text_color(theme::muted()))
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .child(crate::i18n::text(label)),
                    )
                    .when(!has_header_pill, |toggle| {
                        toggle
                            .when_some(count, |toggle, count| toggle.child(count.to_string()))
                            .child(
                                gpui::svg()
                                    .flex_none()
                                    .path(if collapsed {
                                        "chevron-right.svg"
                                    } else {
                                        "chevron-down.svg"
                                    })
                                    .size(rems(10. / 16.))
                                    .text_color(theme::faint())
                                    .group_hover("sidebar-active-group-toggle", |icon| {
                                        icon.text_color(theme::muted())
                                    }),
                            )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_app_settings(cx, true, |settings| {
                            if !settings.sidebar_collapsed_active_groups.remove(key) {
                                settings
                                    .sidebar_collapsed_active_groups
                                    .insert(key.to_owned());
                            }
                            true
                        });
                        cx.notify();
                    })),
            )
            .children(trailing)
            .into_any_element()
    }

    fn render_active_empty_section_drop(
        &self,
        group: ActiveGroup,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = group.key();
        let marker = format!("active:{key}");
        let active = self.drop_marker.as_deref() == Some(marker.as_str());
        let header_pill = active
            .then(|| self.active_section_header_pill(key))
            .flatten();
        let prompt = self
            .dragged_id
            .as_deref()
            .and_then(|id| self.active_section_drop(id, group, cx))
            .map(|drop| match drop {
                ActiveDrop::Unpin { .. } => {
                    ("pin-off.svg", crate::i18n::text("ui.unpin").to_owned())
                }
                ActiveDrop::Unlink { chat_title, .. } => (
                    "link-2-off.svg",
                    crate::i18n::tf("format.unlink_from_chat", &[("chat", chat_title)]),
                ),
                ActiveDrop::PinEmpty { .. } => {
                    ("pin.svg", crate::i18n::text("ui.drop_to_pin").to_owned())
                }
            });
        let set_marker = marker.clone();
        let clear_marker = marker;
        div()
            .id(SharedString::from(format!("active-empty-drop-{key}")))
            .debug_selector(move || format!("ACTIVE_EMPTY_SECTION_DROP {key}"))
            .flex_none()
            .flex()
            .flex_col()
            .pb_5()
            .on_drag_move::<SidebarNodeDrag>(cx.listener(
                move |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                    let dragged = event.drag(cx).node_id.clone();
                    if !event.bounds.contains(&event.event.position) {
                        if this.drop_marker.as_deref() == Some(clear_marker.as_str()) {
                            this.clear_drop_target(&dragged, cx);
                        }
                        return;
                    }
                    if let Some(drop) = this.active_section_drop(&dragged, group, cx) {
                        this.set_active_drop(&dragged, drop, set_marker.clone(), cx);
                    } else if this.drop_marker.as_deref() == Some(clear_marker.as_str()) {
                        this.clear_drop_target(&dragged, cx);
                    }
                },
            ))
            .on_drop(cx.listener(|this, drag: &SidebarNodeDrag, window, cx| {
                this.commit_sidebar_drop(&drag.node_id, window, cx);
            }))
            .child({
                let has_header_pill = header_pill.is_some();
                div()
                    .h(rems(24. / 16.))
                    .pl_5()
                    .when(has_header_pill, |header| {
                        header.pr(rems(8. / 16.)).gap(rems(4. / 16.))
                    })
                    .when(!has_header_pill, |header| header.pr_3().gap_2())
                    .pb(rems(6. / 16.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .when(has_header_pill, |heading| {
                                heading.flex_1().overflow_hidden()
                            })
                            .when(!has_header_pill, |heading| heading.flex_none())
                            .min_w(px(0.))
                            .flex()
                            .items_center()
                            .gap(rems(6. / 16.))
                            .text_size(theme::text_meta())
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme::faint())
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .child(crate::i18n::text(label)),
                            )
                            .when(!has_header_pill, |heading| heading.child("0")),
                    )
                    .children(header_pill)
            })
            .child(
                div().px_3().pt(rems(2. / 16.)).child(
                    div()
                        .when(active, |box_div| {
                            box_div.debug_selector(move || format!("ACTIVE_SECTION_OUTLINE {key}"))
                        })
                        .w_full()
                        .px(rems(10. / 16.))
                        .py(rems(8. / 16.))
                        .rounded(rems(7. / 16.))
                        .border_1()
                        .when(!active, |box_div| {
                            box_div
                                .border_dashed()
                                .border_color(theme::border_strong())
                                .bg(theme::with_alpha(theme::accent(), 0.03))
                        })
                        .when(active, |box_div| {
                            box_div
                                .border_color(theme::accent())
                                .bg(theme::with_alpha(theme::accent(), 0.06))
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(rems(6. / 16.))
                        .children(prompt.map(|(icon, text)| {
                            div()
                                .flex()
                                .items_center()
                                .gap(rems(6. / 16.))
                                .child(
                                    gpui::svg()
                                        .flex_none()
                                        .path(icon)
                                        .size(rems(11. / 16.))
                                        .text_color(if active {
                                            theme::accent()
                                        } else {
                                            theme::muted()
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(theme::text_meta())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(if active {
                                            theme::accent()
                                        } else {
                                            theme::muted()
                                        })
                                        .child(text),
                                )
                        })),
                ),
            )
            .into_any_element()
    }

    pub(super) fn is_renaming_row(&self, source: &SidebarRow) -> bool {
        self.rename.as_ref().is_some_and(|rename| match source {
            SidebarRow::Tab { node, .. } => rename.target.matches(NodeType::Tab, &node.id),
            SidebarRow::Mission { summary, .. } => rename
                .target
                .matches(NodeType::Mission, &summary.mission.id),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn render_active_section(
        &self,
        key: &'static str,
        label: &'static str,
        active_group: Option<ActiveGroup>,
        items: &[ActiveGroupItem],
        in_pinned_section: bool,
        pinned_section: bool,
        index: &SidebarProjectionIndex,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let collapsed = self
            .settings(cx)
            .sidebar_collapsed_active_groups
            .contains(key);
        let collapsed_pinned_marker = "end:pinned:collapsed";
        let section_marker = if in_pinned_section {
            collapsed_pinned_marker.to_owned()
        } else {
            format!("active:{key}")
        };
        let section_drop_active = if in_pinned_section {
            collapsed && self.drop_marker.as_deref() == Some(collapsed_pinned_marker)
        } else {
            self.drop_marker.as_deref() == Some(section_marker.as_str())
        };
        let header_pill = section_drop_active
            .then(|| {
                if in_pinned_section {
                    if let Some(hint) = self.drop_hint.as_ref() {
                        let (_, label) = super::rows_render::drop_hint_label(hint);
                        Some(
                            super::rows_render::drop_hint_pill(hint)
                                .flex_shrink_0()
                                .max_w(gpui::relative(0.80))
                                .debug_selector(move || {
                                    format!("ACTIVE_SECTION_PILL {key} {label}")
                                })
                                .into_any_element(),
                        )
                    } else {
                        let text = crate::i18n::text("ui.drop_to_pin").to_owned();
                        let pill_label = text.clone();
                        Some(
                            super::rows_render::drop_pill("pin.svg", text)
                                .flex_shrink_0()
                                .max_w(gpui::relative(0.80))
                                .debug_selector(move || {
                                    format!("ACTIVE_SECTION_PILL {key} {pill_label}")
                                })
                                .into_any_element(),
                        )
                    }
                } else {
                    self.active_section_header_pill(key)
                }
            })
            .flatten();
        let visible_pinned: Rc<[String]> = if in_pinned_section {
            items
                .iter()
                .map(|item| item.head.source.node().id.clone())
                .collect::<Vec<_>>()
                .into()
        } else {
            Rc::from([])
        };
        let mut section = div()
            .id(SharedString::from(format!("active-section-{key}")))
            .debug_selector(move || format!("ACTIVE_SECTION {key}"))
            .flex_none()
            .flex()
            .flex_col()
            .when(in_pinned_section, |section| section.mb_5())
            .when(!in_pinned_section, |section| section.pb_5());

        if let Some(group) = active_group {
            let set_marker = section_marker.clone();
            let clear_marker = section_marker.clone();
            section = section
                .on_drag_move::<SidebarNodeDrag>(cx.listener(
                    move |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                        let dragged = event.drag(cx).node_id.clone();
                        if !event.bounds.contains(&event.event.position) {
                            if this.drop_marker.as_deref() == Some(clear_marker.as_str()) {
                                this.clear_drop_target(&dragged, cx);
                            }
                            return;
                        }
                        if let Some(drop) = this.active_section_drop(&dragged, group, cx) {
                            this.set_active_drop(&dragged, drop, set_marker.clone(), cx);
                        } else if this.drop_marker.as_deref() == Some(clear_marker.as_str()) {
                            this.clear_drop_target(&dragged, cx);
                        }
                    },
                ))
                .on_drop(cx.listener(|this, drag: &SidebarNodeDrag, window, cx| {
                    this.commit_sidebar_drop(&drag.node_id, window, cx);
                }));
        } else if in_pinned_section && collapsed {
            if let Some(last_pinned) = visible_pinned.last().cloned() {
                let visible_pinned = Rc::clone(&visible_pinned);
                section = section
                    .on_drag_move::<SidebarNodeDrag>(cx.listener(
                        move |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                            let dragged = event.drag(cx).node_id.clone();
                            if !event.bounds.contains(&event.event.position) {
                                if this.drop_marker.as_deref() == Some(collapsed_pinned_marker) {
                                    this.clear_drop_target(&dragged, cx);
                                }
                                return;
                            }
                            this.update_row_drop_target(
                                &dragged,
                                DropKind::Pinned,
                                None,
                                &visible_pinned,
                                &last_pinned,
                                true,
                                collapsed_pinned_marker.to_owned(),
                                None,
                                cx,
                            );
                        },
                    ))
                    .on_drop(cx.listener(|this, drag: &SidebarNodeDrag, window, cx| {
                        this.commit_sidebar_drop(&drag.node_id, window, cx);
                    }));
            } else {
                section = section
                    .on_drag_move::<SidebarNodeDrag>(cx.listener(
                        move |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                            let dragged = event.drag(cx).node_id.clone();
                            if !event.bounds.contains(&event.event.position) {
                                if this.drop_marker.as_deref() == Some(collapsed_pinned_marker) {
                                    this.clear_drop_target(&dragged, cx);
                                }
                                return;
                            }
                            if let Some(drop) = this.empty_pin_drop(&dragged, cx) {
                                this.set_active_drop(
                                    &dragged,
                                    drop,
                                    collapsed_pinned_marker.to_owned(),
                                    cx,
                                );
                            } else if this.drop_marker.as_deref() == Some(collapsed_pinned_marker) {
                                this.clear_drop_target(&dragged, cx);
                            }
                        },
                    ))
                    .on_drop(cx.listener(|this, drag: &SidebarNodeDrag, window, cx| {
                        this.commit_sidebar_drop(&drag.node_id, window, cx);
                    }));
            }
        }

        let has_header_pill = header_pill.is_some();
        let trailing = header_pill.or_else(|| {
            collapsed.then(|| {
                let badge = self.render_status_attention(
                    items.iter().flat_map(|item| {
                        std::iter::once(&item.head.source)
                            .chain(item.missions.iter().map(|m| &m.source))
                    }),
                    SharedString::from(format!("active-{key}-section-attention")),
                    cx,
                );
                div()
                    .debug_selector(move || format!("ACTIVE_SECTION_ATTENTION:{key}"))
                    .flex_none()
                    .child(badge)
                    .into_any_element()
            })
        });
        section
            .child(self.render_active_section_header(
                key,
                label,
                (!in_pinned_section).then_some(items.len()),
                collapsed,
                section_drop_active,
                has_header_pill,
                trailing,
                cx,
            ))
            .children((!collapsed).then(|| {
                let mut body = div()
                    .relative()
                    .px_3()
                    .pt(rems(2. / 16.))
                    .flex()
                    .flex_col()
                    .gap(rems(2. / 16.))
                    .when(!in_pinned_section && section_drop_active, |body| {
                        body.child(active_section_drop_outline(key, false))
                    });
                if in_pinned_section {
                    body = body
                        .children(items.iter().map(|item| {
                            self.render_active_group_item(
                                item,
                                ActiveItemContext {
                                    pinned_section,
                                    in_pinned_section,
                                    in_role_group: false,
                                    visible_pinned: &visible_pinned,
                                },
                                index,
                                cx,
                            )
                        }))
                        .children(self.dragged_id.is_some().then(|| {
                            self.render_end_drop_divider(
                                DropKind::Pinned,
                                None,
                                visible_pinned,
                                px(0.).into(),
                                px(0.).into(),
                                cx,
                            )
                        }));
                } else {
                    body = body.children(items.iter().map(|item| {
                        self.render_active_group_item(
                            item,
                            ActiveItemContext {
                                pinned_section,
                                in_pinned_section,
                                in_role_group: false,
                                visible_pinned: &visible_pinned,
                            },
                            index,
                            cx,
                        )
                    }));
                }
                body
            }))
            .into_any_element()
    }

    fn render_active_role_item(
        &self,
        item: &ActiveGroupItem,
        pinned_section: bool,
        index: &SidebarProjectionIndex,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let empty_pinned: Rc<[String]> = Rc::from([]);
        self.render_active_group_item(
            item,
            ActiveItemContext {
                pinned_section,
                in_pinned_section: false,
                in_role_group: true,
                visible_pinned: &empty_pinned,
            },
            index,
            cx,
        )
    }

    fn render_active_group_item(
        &self,
        item: &ActiveGroupItem,
        ctx: ActiveItemContext<'_>,
        index: &SidebarProjectionIndex,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = &item.head;
        let head_id = row.source.node().id.clone();
        let head_renaming = self.is_renaming_row(&row.source);
        let head_pinned = !head_renaming
            && !ctx.in_role_group
            && (row.source.node().pinned_position.is_some() || ctx.in_pinned_section);
        let missions = &item.missions;
        if missions.is_empty() {
            return self.render_active_row(
                row,
                self.tab_index_by_node.get(&head_id).copied(),
                head_renaming,
                head_pinned,
                ctx.in_role_group,
                GroupHead::default(),
                None,
                ActiveRowDrag {
                    pinned_section: ctx.pinned_section,
                    in_pinned_section: ctx.in_pinned_section,
                    in_role_group: ctx.in_role_group,
                    is_linked_mission: false,
                    visible_pinned: Rc::clone(ctx.visible_pinned),
                    after_group: false,
                },
                index,
                cx,
            );
        }
        // One collapse state per group, shared with Workspace.
        let flush = !ctx.in_role_group;
        let group_collapsed = self
            .settings(cx)
            .sidebar_collapsed_link_groups
            .contains(&head_id);
        let state = self.group_state(missions.iter().filter_map(|row| match &row.source {
            SidebarRow::Mission { summary, .. } => Some(summary),
            SidebarRow::Tab { .. } => None,
        }));
        let after_group = ctx.in_pinned_section && !group_collapsed;
        let head_attention = row
            .source
            .attention()
            .max(super::rows::status_attention(row.rollup.priority_value()));
        let head = self.render_active_row(
            row,
            self.tab_index_by_node.get(&head_id).copied(),
            head_renaming,
            head_pinned,
            ctx.in_role_group,
            GroupHead {
                attention: group_collapsed.then_some(super::link::linked_group_urgent_attention(
                    state.attention,
                    head_attention,
                )),
                links: (ctx.in_role_group && !group_collapsed).then_some(missions.len()),
                summary: group_collapsed.then(|| state.summary(&head_id, theme::text_meta())),
                in_group: true,
                flush,
            },
            None,
            ActiveRowDrag {
                pinned_section: ctx.pinned_section,
                in_pinned_section: ctx.in_pinned_section,
                in_role_group: ctx.in_role_group,
                is_linked_mission: false,
                visible_pinned: Rc::clone(ctx.visible_pinned),
                after_group,
            },
            index,
            cx,
        );
        let selected = self.tab_selected(&head_id, cx)
            || missions.iter().any(|row| {
                matches!(&row.source, SidebarRow::Mission { summary, .. }
                    if self.mission_selected(&summary.mission.id, cx))
            });
        let own_mission_ids = missions
            .iter()
            .map(|row| row.source.node().id.clone())
            .collect::<Vec<_>>();
        let missions = if group_collapsed {
            Vec::new()
        } else {
            let empty_pinned: Rc<[String]> = Rc::from([]);
            let last = missions.len().saturating_sub(1);
            missions
                .iter()
                .enumerate()
                .map(|(position, row)| {
                    let shape = if flush {
                        super::link::MissionShape::active(head_pinned, position == last)
                    } else {
                        super::link::MissionShape::role_active(head_pinned, position == last)
                    };
                    self.render_active_row(
                        row,
                        self.tab_index_by_node.get(&row.source.node().id).copied(),
                        self.is_renaming_row(&row.source),
                        false,
                        false,
                        GroupHead::default(),
                        Some(shape),
                        ActiveRowDrag {
                            pinned_section: ctx.pinned_section,
                            in_pinned_section: ctx.in_pinned_section,
                            in_role_group: ctx.in_role_group,
                            is_linked_mission: true,
                            visible_pinned: Rc::clone(&empty_pinned),
                            after_group: false,
                        },
                        index,
                        cx,
                    )
                })
                .collect()
        };
        let after_marker = format!("pinned:{head_id}:true");
        let line_after = (after_group
            && self.drop_marker.as_deref() == Some(after_marker.as_str()))
        .then(|| super::rows_render::drop_line(self.drop_hint.as_ref(), true));
        let group_el = super::link::active_link_group(
            &head_id,
            head,
            self.link_group_toggle(&head_id, group_collapsed, flush, cx),
            missions,
            selected,
            head_pinned,
            flush,
            line_after,
            self.hairline,
        );
        if !ctx.in_pinned_section {
            group_el
                .on_drag_move::<SidebarNodeDrag>(cx.listener(
                    move |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                        if !event.bounds.contains(&event.event.position) {
                            return;
                        }
                        let dragged = event.drag(cx).node_id.clone();
                        if own_mission_ids.iter().any(|id| id == &dragged) {
                            this.clear_drop_target(&dragged, cx);
                        }
                    },
                ))
                .into_any_element()
        } else {
            group_el.into_any_element()
        }
    }

    fn open_active_menu(
        &mut self,
        row: &ActiveSidebarRow,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &row.source {
            SidebarRow::Tab {
                node,
                layout,
                members,
                ..
            } => self.open_tab_menu(
                node.clone(),
                layout.clone(),
                members.clone(),
                position,
                window,
                cx,
            ),
            SidebarRow::Mission { node, summary, .. } => {
                self.open_mission_menu(node.clone(), summary.clone(), position, window, cx)
            }
        }
    }

    /// `group`: set for the chat row heading a linked group, whose outline is its
    /// border; collapsed, its summary replaces the place line.
    #[allow(clippy::too_many_arguments)]
    fn render_active_row(
        &self,
        row: &ActiveSidebarRow,
        index: Option<u8>,
        renaming: bool,
        show_pin: bool,
        in_role_group: bool,
        group: GroupHead,
        shape: Option<super::link::MissionShape>,
        drag: ActiveRowDrag,
        projection_index: &SidebarProjectionIndex,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        #[cfg(test)]
        super::projection_index::metrics::record_rendered_row();
        let shortcut = row.shortcut_row_with_index(projection_index);
        let active = match &shortcut.target {
            SidebarActivationTarget::Tab { tab_id, .. } => self.tab_selected(tab_id, cx),
            SidebarActivationTarget::Mission { mission_id, .. } => {
                self.mission_selected(mission_id, cx)
            }
            SidebarActivationTarget::RemoteTab { .. }
            | SidebarActivationTarget::RemoteMission { .. } => false,
        };
        let (label, icon) = row.title_and_icon_in(|id| self.live_title(id, cx), in_role_group);
        let location = match &row.source {
            SidebarRow::Tab { node, members, .. } => {
                self.tab_location_in(node, members, projection_index, cx)
            }
            SidebarRow::Mission { node, summary, .. } => {
                self.mission_location_in(node, summary, None, projection_index, cx)
            }
        };
        let live = row.source.is_live();
        let drag_label = label.clone();
        let title = if renaming {
            div()
                .debug_selector(|| format!("ACTIVE_RENAME {}", shortcut.node_id))
                .min_w(px(0.))
                .child(self.rename.as_ref().unwrap().input.clone())
                .into_any_element()
        } else {
            sidebar_row_label(label, active, false).into_any_element()
        };
        let trailing = if let Some((index, hint)) = self.visible_tab_shortcut(index, cx) {
            sidebar_row_trailing_slot().child(tab_shortcut_pill(index, hint, active))
        } else if !renaming && self.hovered_row.as_deref() == Some(shortcut.node_id.as_str()) {
            let owner = cx.entity();
            let menu_row = row.clone();
            sidebar_row_trailing_slot().child(
                IconButton::new(
                    SharedString::from(format!("active-actions-{}", shortcut.node_id)),
                    "more-horizontal.svg",
                )
                .size(IconButtonSize::Xs)
                .stop_click_propagation(true)
                .tooltip(crate::i18n::text("ui.more_actions"))
                .on_press(move |window, cx| {
                    owner.update(cx, |this, cx| {
                        this.open_active_menu(&menu_row, window.mouse_position(), window, cx)
                    });
                }),
            )
        } else if let Some(attention) = group.attention {
            sidebar_row_trailing_slot().child(super::rows_render::group_state_glyph(
                &shortcut.node_id,
                attention,
            ))
        } else if let SidebarRow::Mission { summary, node, .. } = row.source.clone() {
            sidebar_row_trailing_slot().child(self.render_mission_attention(&summary, &node.id, cx))
        } else {
            sidebar_row_trailing_slot().child(row.rollup.render_pane_with_elapsed(
                SharedString::from(format!("active-status-{}", shortcut.node_id)),
                !self.front_page.is_remote(),
            ))
        };
        let hover_id = shortcut.node_id.clone();
        let target = shortcut.target;
        let menu_row = row.clone();
        let row_id = SharedString::from(format!("active-{}", shortcut.node_id));
        let collapsed_head = group.summary.is_some();
        let tooltip = if in_role_group {
            match &row.source {
                SidebarRow::Tab { node, members, .. } => {
                    self.role_chat_tooltip_in(node, members, &location, projection_index)
                }
                SidebarRow::Mission { .. } => (!collapsed_head)
                    .then(|| location.tooltip.clone())
                    .flatten(),
            }
        } else {
            (!collapsed_head)
                .then(|| location.tooltip.clone())
                .flatten()
        };
        let second_line = match group.summary {
            Some(summary) => summary,
            None => super::location::render_active_location_line(&shortcut.node_id, &location),
        };
        let bordered = !group.in_group && shape.is_none();
        let pin_id = row_id.clone();
        let leading = if show_pin {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(rems(6. / 16.))
                .child(
                    div()
                        .debug_selector(move || format!("SIDEBAR_PIN {pin_id}"))
                        .flex()
                        .flex_none()
                        .child(super::elements::pin_indicator()),
                )
                .child(super::elements::sidebar_mark(row_id, &icon, live))
        } else {
            super::elements::sidebar_mark(row_id, &icon, live)
        };
        let base = sidebar_row_shell(
            SharedString::from(format!("active-{}", shortcut.node_id)),
            active || renaming,
            false,
            bordered,
            self.hairline,
        )
        .when_some(tooltip, |row, tip| {
            row.tooltip(move |_, cx| runner_app::ui::tooltip::tooltip_view(tip.clone(), cx))
        })
        .gap_2()
        .when(group.in_group, |row| {
            super::link::head_shape(row, collapsed_head, group.flush)
        })
        .when_some(shape, |row, shape| shape.apply(row))
        .when(!live, |row| row.text_color(theme::faint()))
        .map(|row| {
            #[cfg(test)]
            let row = if show_pin && !live {
                crate::theme_snapshot::note_text("SIDEBAR_STOPPED_PINNED_ROW", row)
            } else {
                row
            };
            row
        })
        .text_size(theme::text_ui())
        .child(leading)
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .flex()
                .flex_col()
                .gap(rems(2. / 16.))
                .child(
                    div()
                        .debug_selector(|| format!("ACTIVE_TITLE {}", shortcut.node_id))
                        .child(title),
                )
                .child(second_line),
        )
        .children(
            group
                .links
                .map(|count| super::rows_render::link_count(&shortcut.node_id, count)),
        )
        .child(trailing)
        .when(renaming, |row| {
            row.on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => {
                        cx.stop_propagation();
                        this.submit_sidebar_rename(window, cx);
                    }
                    "escape" => {
                        cx.stop_propagation();
                        this.cancel_sidebar_rename(window, cx);
                    }
                    _ => {}
                }
            }))
        })
        .when(!renaming, |row| {
            row.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.set_row_hovered(&hover_id, *hovered, cx)
            }))
            .on_click(cx.listener(move |this, _, window, cx| match &target {
                SidebarActivationTarget::Tab { tab_id, session_id } => {
                    this.activate_sidebar_session(tab_id, session_id, window, cx)
                }
                SidebarActivationTarget::Mission {
                    mission_id,
                    project_id,
                } => {
                    this.active_project_id = project_id.clone();
                    this.open_mission(mission_id.clone(), window, cx);
                }
                SidebarActivationTarget::RemoteTab { .. }
                | SidebarActivationTarget::RemoteMission { .. } => {}
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_active_menu(&menu_row, event.position, window, cx);
                }),
            )
        })
        .into_any_element();
        if renaming {
            return base;
        }
        self.decorate_active_row(
            base,
            row,
            drag_label,
            (icon, live),
            drag,
            projection_index,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn decorate_active_row(
        &self,
        base: AnyElement,
        row: &ActiveSidebarRow,
        label: String,
        icon: (ChatIcon, bool),
        drag: ActiveRowDrag,
        projection_index: &SidebarProjectionIndex,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let node = row.source.node();
        let start_pending = self
            .shell
            .upgrade()
            .is_some_and(|root| root.read(cx).launcher_tab_pending(&node.id, cx));
        let can_drag = !start_pending
            && match &row.source {
                SidebarRow::Mission { .. } => {
                    self.front_page.supports(&["linkMission"])
                        || (drag.is_linked_mission && self.front_page.supports(&["unlinkMission"]))
                        || (drag.pinned_section
                            && if drag.in_pinned_section && !drag.is_linked_mission {
                                self.front_page.supports(&["pin"])
                                    || self.front_page.supports(&["reorderPinned"])
                            } else if drag.is_linked_mission {
                                self.front_page.supports(&["unlinkMission", "pin"])
                            } else {
                                self.front_page.supports(&["pin"])
                            })
                }
                SidebarRow::Tab { .. } => {
                    !drag.in_role_group
                        && drag.pinned_section
                        && if drag.in_pinned_section {
                            self.front_page.supports(&["pin"])
                                || self.front_page.supports(&["reorderPinned"])
                        } else {
                            self.front_page.supports(&["pin"])
                        }
                }
            };
        let link_chats = match &row.source {
            SidebarRow::Tab { members, .. } => self.tab_link_chats(members, cx),
            SidebarRow::Mission { .. } => Vec::new(),
        };
        let accepts_pinned_reorder = drag.in_pinned_section && !drag.is_linked_mission;
        let accepts_link = !link_chats.is_empty();
        if !can_drag && !accepts_pinned_reorder && !accepts_link {
            return base;
        }
        let dragged_here = node.node_type == NodeType::Mission
            && self.dragged_id.as_deref() == Some(node.id.as_str());
        let mut wrapper = crate::platform_ui::sidebar_row_wrapper(SharedString::from(format!(
            "active-drag-{}",
            node.id
        )))
        .relative()
        .when(dragged_here, |wrapper| wrapper.opacity(0.45))
        .child(base);

        let link_marker = format!("link:{}", node.id);
        let link_active = self.drop_marker.as_deref() == Some(link_marker.as_str());
        let link_label = link_active.then(|| match &row.source {
            SidebarRow::Tab { .. } => match link_chats.as_slice() {
                [(_, title)] => title.clone(),
                _ => label.clone(),
            },
            SidebarRow::Mission { .. } => label.clone(),
        });

        if can_drag {
            let drag_payload = SidebarNodeDrag::new(node.id.clone(), label, Some(icon));
            let drag_root = cx.entity();
            wrapper = wrapper.child(drag_payload.measure()).on_drag(
                drag_payload,
                move |drag: &SidebarNodeDrag, _, _, cx| {
                    drag_root.update(cx, |this, cx| {
                        this.start_sidebar_drag(drag.node_id.clone(), cx);
                    });
                    cx.new(|_| drag.clone())
                },
            );
        }

        let marker_before = format!("pinned:{}:false", node.id);
        let marker_after = format!("pinned:{}:true", node.id);
        if accepts_pinned_reorder {
            let hovered_id = node.id.clone();
            let visible_pinned = drag.visible_pinned;
            let clear_before = marker_before.clone();
            let clear_after = marker_after.clone();
            let clear_link = link_marker.clone();
            wrapper = wrapper.on_drag_move::<SidebarNodeDrag>(cx.listener(
                move |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                    let dragged = event.drag(cx).node_id.clone();
                    if !event.bounds.contains(&event.event.position) {
                        if matches!(
                            this.drop_marker.as_deref(),
                            Some(marker)
                                if marker == clear_before
                                    || marker == clear_after
                                    || marker == clear_link
                        ) {
                            this.clear_drop_target(&dragged, cx);
                        }
                        return;
                    }
                    let mut after = event.event.position.y > event.bounds.center().y;
                    if !link_chats.is_empty() && this.is_mission_node(&dragged, cx) {
                        match super::link::chat_row_zone(
                            f32::from(event.event.position.y),
                            f32::from(event.bounds.top()),
                            f32::from(event.bounds.size.height),
                        ) {
                            super::link::ChatRowZone::Link => {
                                if this.can_link_drop(&dragged, &hovered_id, &link_chats, cx) {
                                    this.set_link_drop(
                                        super::link::LinkDrop {
                                            mission_node: dragged,
                                            tab_node: hovered_id.clone(),
                                            chats: link_chats.clone(),
                                        },
                                        cx,
                                    );
                                } else {
                                    this.clear_drop_target(&dragged, cx);
                                }
                                return;
                            }
                            zone => after = zone == super::link::ChatRowZone::After,
                        }
                    }
                    this.update_row_drop_target(
                        &dragged,
                        DropKind::Pinned,
                        None,
                        &visible_pinned,
                        &hovered_id,
                        after,
                        format!("pinned:{hovered_id}:{after}"),
                        None,
                        cx,
                    );
                },
            ));
        } else if accepts_link {
            let hovered_id = node.id.clone();
            let clear_link = link_marker.clone();
            wrapper = wrapper.on_drag_move::<SidebarNodeDrag>(cx.listener(
                move |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                    let dragged = event.drag(cx).node_id.clone();
                    if !event.bounds.contains(&event.event.position) {
                        if this.drop_marker.as_deref() == Some(clear_link.as_str()) {
                            this.clear_drop_target(&dragged, cx);
                        }
                        return;
                    }
                    if this.can_link_drop(&dragged, &hovered_id, &link_chats, cx) {
                        this.set_link_drop(
                            super::link::LinkDrop {
                                mission_node: dragged,
                                tab_node: hovered_id.clone(),
                                chats: link_chats.clone(),
                            },
                            cx,
                        );
                    }
                },
            ));
        }

        wrapper = wrapper.on_drop(cx.listener(|this, drag: &SidebarNodeDrag, window, cx| {
            this.commit_sidebar_drop(&drag.node_id, window, cx);
        }));

        let active_before =
            accepts_pinned_reorder && self.drop_marker.as_deref() == Some(marker_before.as_str());
        let active_after = accepts_pinned_reorder
            && !drag.after_group
            && self.drop_marker.as_deref() == Some(marker_after.as_str());
        if let Some(link_label) = link_label {
            let hint = self
                .link_drop
                .as_ref()
                .map(|drop| {
                    self.link_drop_hint_with_index(
                        &drop.mission_node,
                        &drop.tab_node,
                        link_label.clone(),
                        projection_index,
                        cx,
                    )
                })
                .unwrap_or_else(|| super::link::DropHint::Link(link_label));
            wrapper = wrapper.child(super::rows_render::link_drop_overlay(&node.id, &hint, true));
        } else if active_before || active_after {
            wrapper = wrapper.children(super::rows_render::drop_line(
                self.drop_hint.as_ref(),
                active_after,
            ));
        }
        wrapper.into_any_element()
    }

    /// Projects the user's real workspace rows for the Settings → Sidebar live
    /// preview, reusing the exact production projection, link-group rules,
    /// project drag order, and Active creation order. Returns `None` only when
    /// the workspace has no tabs or missions yet (so Settings falls back to
    /// sample data).
    pub(crate) fn preview_for_tabs(
        &self,
        tabs: &TabSet,
        view: &crate::app_settings::SidebarView,
        live_title: impl Fn(&str) -> Option<String>,
        cx: &App,
    ) -> Option<SidebarPreviewData> {
        if view.preset == crate::app_settings::PresetKind::AllHosts {
            return self.preview_all_hosts_for_tabs(tabs, view, live_title, cx);
        }
        let all = self.resolved_sidebar_rows_for_tabs(tabs, cx);
        if all.is_empty() {
            return None;
        }
        let index = self.projection_index(cx);
        let active_subtitle = |row: &SidebarRow| -> Option<String> {
            let location = match row {
                SidebarRow::Tab { node, members, .. } => {
                    self.tab_location_with_live_title_in(node, members, &live_title, &index, cx)
                }
                SidebarRow::Mission { node, summary, .. } => {
                    self.mission_location_in(node, summary, None, &index, cx)
                }
            };
            (!location.active_line.is_empty()).then_some(location.active_line)
        };
        let row_attention = |row: &SidebarRow| match row {
            SidebarRow::Tab {
                members, attention, ..
            } => {
                let rollup = self.tab_status_rollup(members, cx);
                let mut effective =
                    (*attention).max(super::rows::status_attention(rollup.priority_value()));
                if self.tab_has_mandatory_attention(members.iter(), cx)
                    && !matches!(effective, AttentionState::Error | AttentionState::NeedsYou)
                {
                    effective = AttentionState::Error;
                }
                effective
            }
            SidebarRow::Mission {
                summary, attention, ..
            } => {
                let rollup = self.mission_status_rollup(summary);
                (*attention).max(super::rows::status_attention(rollup.priority_value()))
            }
        };
        let to_mission =
            |row: &SidebarRow, subtitle: Option<String>| -> Option<SidebarPreviewMission> {
                let SidebarRow::Mission { summary, .. } = row else {
                    return None;
                };
                Some(SidebarPreviewMission {
                    id: row.node().id.clone(),
                    title: summary.mission.title.clone(),
                    subtitle,
                    live: summary.mission.running && summary.any_session_live,
                    attention: row_attention(row),
                })
            };
        let to_row = |row: &SidebarRow,
                      pinned: bool,
                      subtitle: Option<String>,
                      missions: Vec<SidebarPreviewMission>,
                      in_role_group: bool| {
            let (title, icon) = match row {
                SidebarRow::Tab {
                    layout, members, ..
                } => {
                    let pane_count = layout.root.leaves().len();
                    let single_identity = (pane_count == 1)
                        .then(|| members.first().map(|member| &member.identity))
                        .flatten();
                    (
                        super::elements::tab_label_live(layout, members, &live_title),
                        super::menus::sidebar_tab_icon(pane_count, single_identity, in_role_group),
                    )
                }
                SidebarRow::Mission { summary, .. } => {
                    (summary.mission.title.clone(), ChatIcon::mission())
                }
            };
            SidebarPreviewRow {
                id: row.node().id.clone(),
                title,
                subtitle,
                icon,
                live: row.is_live(),
                pinned,
                host_tag: None,
                attention: row_attention(row),
                missions,
            }
        };

        match view.preset {
            crate::app_settings::PresetKind::Projects => {
                let projection =
                    self.resolved_workspace_projection_from_rows(all, view, &index, cx);
                let build_items = |items: &[super::roles::ProjectedItem<SidebarRow>],
                                   mark_pinned: bool|
                 -> Vec<SidebarPreviewRow> {
                    items
                        .iter()
                        .map(|item| {
                            let missions = item
                                .missions
                                .iter()
                                .filter_map(|child| to_mission(child, None))
                                .collect();
                            let pinned = mark_pinned || item.head.node().pinned_position.is_some();
                            to_row(&item.head, pinned, None, missions, false)
                        })
                        .collect()
                };
                let projects = projection
                    .projects
                    .iter()
                    .map(|group| {
                        (
                            group.node.id.clone(),
                            group.project.name.clone(),
                            build_items(&group.items, false),
                        )
                    })
                    .collect();
                Some(SidebarPreviewData::Projects {
                    pinned: build_items(&projection.pinned, true),
                    projects,
                    recents: build_items(&projection.recents, false),
                })
            }
            crate::app_settings::PresetKind::Active => {
                let projection = self.resolved_active_projection_from_rows(all, view, &index, cx);
                let build_list = |items: &[ActiveGroupItem],
                                  mark_pinned: bool,
                                  in_role_group: bool|
                 -> Vec<SidebarPreviewRow> {
                    items
                        .iter()
                        .map(|item| {
                            let subtitle = active_subtitle(&item.head.source);
                            let missions = item
                                .missions
                                .iter()
                                .filter_map(|child| {
                                    to_mission(&child.source, active_subtitle(&child.source))
                                })
                                .collect();
                            let pinned = !in_role_group
                                && (mark_pinned
                                    || item.head.source.node().pinned_position.is_some());
                            to_row(&item.head.source, pinned, subtitle, missions, in_role_group)
                        })
                        .collect()
                };
                let build_roles =
                    |groups: &[super::roles::ProjectedRoleGroup<ActiveSidebarRow>]| {
                        groups
                            .iter()
                            .map(|group| SidebarPreviewRoleGroup {
                                key: group.identity.key.clone(),
                                handle: group.identity.handle.clone(),
                                label: group.identity.label.clone(),
                                visible_rows: build_list(&group.visible_items, false, true),
                            })
                            .collect()
                    };
                let roles = build_roles(&projection.roles);
                Some(SidebarPreviewData::Active {
                    pinned: build_list(&projection.pinned, true, false),
                    roles,
                    sessions: build_list(&projection.sessions, false, false),
                    missions: build_list(&projection.missions, false, false),
                })
            }
            crate::app_settings::PresetKind::AllHosts => unreachable!("handled above"),
        }
    }
}

#[derive(Clone)]
pub(crate) struct SidebarPreviewMission {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) subtitle: Option<String>,
    pub(crate) live: bool,
    pub(crate) attention: AttentionState,
}

#[derive(Clone)]
pub(crate) struct SidebarPreviewRow {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) subtitle: Option<String>,
    pub(crate) icon: ChatIcon,
    pub(crate) live: bool,
    pub(crate) pinned: bool,
    pub(crate) host_tag: Option<String>,
    pub(crate) attention: AttentionState,
    pub(crate) missions: Vec<SidebarPreviewMission>,
}

#[derive(Clone)]
pub(crate) struct SidebarPreviewRoleGroup {
    pub(crate) key: String,
    pub(crate) handle: String,
    pub(crate) label: String,
    pub(crate) visible_rows: Vec<SidebarPreviewRow>,
}

#[derive(Clone)]
pub(crate) struct SidebarPreviewHostSection {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) icon: &'static str,
    pub(crate) status_label: Option<String>,
    pub(crate) is_offline: bool,
    pub(crate) quality: crate::surfaces::remote_client::LinkQuality,
    pub(crate) rows: Vec<SidebarPreviewRow>,
}

pub(crate) enum SidebarPreviewData {
    Projects {
        pinned: Vec<SidebarPreviewRow>,
        projects: Vec<(String, String, Vec<SidebarPreviewRow>)>,
        recents: Vec<SidebarPreviewRow>,
    },
    Active {
        pinned: Vec<SidebarPreviewRow>,
        roles: Vec<SidebarPreviewRoleGroup>,
        sessions: Vec<SidebarPreviewRow>,
        missions: Vec<SidebarPreviewRow>,
    },
    AllHosts {
        pinned: Vec<SidebarPreviewRow>,
        online_hosts: Vec<SidebarPreviewHostSection>,
        unavailable_hosts: Vec<SidebarPreviewHostSection>,
    },
}
