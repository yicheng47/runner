use super::elements::{
    sidebar_icon, sidebar_row_label, sidebar_row_shell, sidebar_row_trailing_slot,
    tab_shortcut_pill,
};
use super::rows_render::GroupHead;
use super::*;
use crate::surfaces::sidebar::logic::AttentionState;
use runner_app::ui::agent_status::StatusRollup;
use runner_core::protocol::model::Runtime;
use runner_core::protocol::status::{Activity, AgentStatus, Lifecycle, ObservationSource};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum ActiveGroup {
    /// Chats and missions together, in creation order (#748).
    Agents,
    Terminals,
}

#[derive(Clone)]
pub(super) struct ActiveSidebarRow {
    pub(super) source: SidebarRow,
    group: ActiveGroup,
    rollup: StatusRollup,
}

pub(super) struct ActiveProjection {
    pub(super) pinned: Vec<ActiveSidebarRow>,
    pub(super) rows: Vec<ActiveSidebarRow>,
}

impl ActiveGroup {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Terminals => "terminals",
        }
    }
}

impl ActiveSidebarRow {
    pub(super) fn group(&self) -> ActiveGroup {
        self.group
    }

    pub(super) fn title_and_icon(
        &self,
        live_title: impl Fn(&str) -> Option<String>,
    ) -> (String, ChatIcon) {
        match &self.source {
            SidebarRow::Tab {
                layout, members, ..
            } => {
                let pane_count = layout.root.leaves().len();
                let single_runtime = (pane_count == 1)
                    .then(|| members.first().map(|member| member.agent_runtime.as_str()))
                    .flatten();
                (
                    super::elements::tab_label_live(layout, members, live_title),
                    super::menus::sidebar_tab_icon(pane_count, single_runtime),
                )
            }
            SidebarRow::Mission { summary, .. } => {
                (summary.mission.title.clone(), ChatIcon::mission())
            }
        }
    }

    pub(super) fn shortcut_row(&self, nodes: &[impl Clone + Into<NodeRow>]) -> SidebarShortcutRow {
        let mut row = self.source.shortcut_row(nodes);
        if let (SidebarActivationTarget::Tab { session_id, .. }, Some(target)) =
            (&mut row.target, self.rollup.target())
        {
            *session_id = target.to_owned();
        }
        row
    }
}

fn active_session_status(
    session: &SessionDisplay,
    status: Option<&AgentStatus>,
    activity: Option<&SessionActivityState>,
) -> AgentStatus {
    let mut status = status.cloned().unwrap_or(AgentStatus {
        lifecycle: Lifecycle::Running,
        ..Default::default()
    });
    match session.status {
        SessionStatus::Running => {}
        SessionStatus::Stopped => status.lifecycle = Lifecycle::Stopped,
        SessionStatus::Crashed => status.lifecycle = Lifecycle::Error,
    }
    if Runtime::parse(&session.agent_runtime).is_some_and(Runtime::is_shell)
        && status.observation.program_status.is_none()
    {
        status.observation.activity = if activity == Some(&SessionActivityState::Busy) {
            Activity::Working
        } else {
            Activity::Idle
        };
        status.observation.source = ObservationSource::Baseline;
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

impl Sidebar {
    pub(super) fn resolved_active_projection(
        &self,
        view: &crate::app_settings::SidebarView,
        cx: &App,
    ) -> ActiveProjection {
        let Some(shell) = self.shell.upgrade() else {
            return ActiveProjection {
                pinned: Vec::new(),
                rows: Vec::new(),
            };
        };
        let shell = shell.read(cx);
        self.resolved_active_projection_for_tabs(&shell.tabs, view, cx)
    }

    #[cfg(test)]
    pub(super) fn resolved_active_rows(&self, cx: &App) -> Vec<ActiveSidebarRow> {
        let view = self
            .settings(cx)
            .sidebar
            .view(crate::app_settings::PresetKind::Active);
        let projection = self.resolved_active_projection(&view, cx);
        projection
            .pinned
            .into_iter()
            .chain(projection.rows)
            .collect()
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
        let projection = self.resolved_active_projection_for_tabs(tabs, &view, cx);
        projection
            .pinned
            .into_iter()
            .chain(projection.rows)
            .collect()
    }

    pub(super) fn resolved_active_projection_for_tabs(
        &self,
        tabs: &TabSet,
        view: &crate::app_settings::SidebarView,
        cx: &App,
    ) -> ActiveProjection {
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
        for source in self.resolved_sidebar_rows_for_tabs(tabs, cx) {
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
                    let is_shell = |session: &SessionDisplay| {
                        Runtime::parse(&session.agent_runtime).is_some_and(Runtime::is_shell)
                    };
                    let terminals_only = members.iter().all(|session| is_shell(session));
                    let entries = members
                        .iter()
                        .filter_map(|session| {
                            let mut status = active_session_status(
                                session,
                                self.session_status(&session.session_id, cx).as_ref(),
                                if self.front_page.is_remote() {
                                    None
                                } else {
                                    store.session_activity.get(&session.session_id)
                                },
                            );
                            if !terminals_only
                                && is_shell(session)
                                && status.observation.program_status.is_none()
                                && !super::rows::status_has_mandatory_attention(session, &status)
                            {
                                return None;
                            }
                            if self.archiving_sessions.contains(&session.session_id) {
                                super::rows::mark_archiving_status(&mut status);
                            }
                            Some((session.session_id.clone(), status))
                        })
                        .collect();
                    let archiving = members
                        .iter()
                        .any(|session| self.archiving_sessions.contains(&session.session_id));
                    (
                        if terminals_only {
                            ActiveGroup::Terminals
                        } else {
                            ActiveGroup::Agents
                        },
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
                        ActiveGroup::Agents,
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
        let sources = candidates
            .iter()
            .map(|(_, row)| row.source.clone())
            .collect::<Vec<_>>();
        let groups = super::link::LinkGroups::of(&sources);
        let mut pinned_ids = HashSet::new();
        if view.pinned_section {
            for (_, row) in &candidates {
                if row.source.node().pinned_position.is_some() {
                    let id = row.source.node().id.clone();
                    if let Some(head) = groups.head(&id) {
                        pinned_ids.insert(head.to_owned());
                    } else {
                        pinned_ids.insert(id);
                    }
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
        ActiveProjection { pinned, rows }
    }

    pub(super) fn render_active_groups(
        &self,
        projection: ActiveProjection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut list = div().flex().flex_col();
        if projection.pinned.is_empty() && projection.rows.is_empty() {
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
        if !projection.pinned.is_empty() {
            let sources = projection
                .pinned
                .iter()
                .map(|row| row.source.clone())
                .collect::<Vec<_>>();
            let link_groups = super::link::LinkGroups::of(&sources);
            let members = projection
                .pinned
                .iter()
                .filter(|row| link_groups.head(&row.source.node().id).is_none())
                .collect::<Vec<_>>();
            if !members.is_empty() {
                list = list.child(self.render_active_section(
                    "pinned",
                    "heading.pinned",
                    &members,
                    &projection.pinned,
                    &link_groups,
                    true,
                    cx,
                ));
            }
        }
        let sources = projection
            .rows
            .iter()
            .map(|row| row.source.clone())
            .collect::<Vec<_>>();
        let link_groups = super::link::LinkGroups::of(&sources);
        for (group, label) in [
            (ActiveGroup::Agents, "heading.agents"),
            (ActiveGroup::Terminals, "heading.terminals"),
        ] {
            let members = projection
                .rows
                .iter()
                .filter(|row| row.group() == group)
                .filter(|row| link_groups.head(&row.source.node().id).is_none())
                .collect::<Vec<_>>();
            if members.is_empty() {
                continue;
            }
            list = list.child(self.render_active_section(
                group.key(),
                label,
                &members,
                &projection.rows,
                &link_groups,
                false,
                cx,
            ));
        }
        list.into_any_element()
    }

    fn is_renaming_row(&self, source: &SidebarRow) -> bool {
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
        members: &[&ActiveSidebarRow],
        section_rows: &[ActiveSidebarRow],
        link_groups: &super::link::LinkGroups,
        in_pinned_section: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let collapsed = self
            .settings(cx)
            .sidebar_collapsed_active_groups
            .contains(key);
        div()
            .flex_none()
            .flex()
            .flex_col()
            .mb_5()
            .child(
                div().px_5().pb(rems(6. / 16.)).flex().items_center().child(
                    div()
                        .id(SharedString::from(format!("toggle-active-{key}")))
                        .debug_selector(move || format!("ACTIVE_GROUP_TOGGLE {key}"))
                        .group("sidebar-active-group-toggle")
                        .min_w(px(0.))
                        .flex()
                        .items_center()
                        .gap(rems(6. / 16.))
                        .cursor_pointer()
                        .text_size(theme::text_caption())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme::faint())
                        .hover(|header| header.text_color(theme::muted()))
                        .child(crate::i18n::text(label))
                        .child(members.len().to_string())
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
                ),
            )
            .children((!collapsed).then(|| {
                div()
                    .px_3()
                    .pt(rems(2. / 16.))
                    .flex()
                    .flex_col()
                    .gap(rems(2. / 16.))
                    .children(members.iter().copied().map(|row| {
                        let head_id = row.source.node().id.clone();
                        let head_renaming = self.is_renaming_row(&row.source);
                        let head_pinned = !head_renaming
                            && (row.source.node().pinned_position.is_some() || in_pinned_section);
                        let missions = link_groups
                            .missions(&head_id)
                            .iter()
                            .filter_map(|id| {
                                section_rows.iter().find(|row| &row.source.node().id == id)
                            })
                            .collect::<Vec<_>>();
                        if missions.is_empty() {
                            return self.render_active_row(
                                row,
                                self.tab_index_by_node.get(&head_id).copied(),
                                head_renaming,
                                head_pinned,
                                GroupHead::default(),
                                None,
                                cx,
                            );
                        }
                        // One collapse state per group, shared with Projects.
                        let collapsed = self
                            .settings(cx)
                            .sidebar_collapsed_link_groups
                            .contains(&head_id);
                        let state =
                            self.group_state(missions.iter().filter_map(|row| match &row.source {
                                SidebarRow::Mission { summary, .. } => Some(summary),
                                SidebarRow::Tab { .. } => None,
                            }));
                        let head = self.render_active_row(
                            row,
                            self.tab_index_by_node.get(&head_id).copied(),
                            head_renaming,
                            head_pinned,
                            GroupHead {
                                attention: collapsed.then_some(state.attention),
                                summary: collapsed
                                    .then(|| state.summary(&head_id, theme::text_meta())),
                                in_group: true,
                                ..GroupHead::default()
                            },
                            None,
                            cx,
                        );
                        let selected = self.tab_selected(&head_id, cx)
                            || missions.iter().any(|row| {
                                matches!(&row.source, SidebarRow::Mission { summary, .. }
                                    if self.mission_selected(&summary.mission.id, cx))
                            });
                        let missions = if collapsed {
                            Vec::new()
                        } else {
                            let last = missions.len().saturating_sub(1);
                            missions
                                .into_iter()
                                .enumerate()
                                .map(|(position, row)| {
                                    self.render_active_row(
                                        row,
                                        self.tab_index_by_node.get(&row.source.node().id).copied(),
                                        self.is_renaming_row(&row.source),
                                        false,
                                        GroupHead::default(),
                                        Some(super::link::MissionShape::active(
                                            head_pinned,
                                            position == last,
                                        )),
                                        cx,
                                    )
                                })
                                .collect()
                        };
                        super::link::active_link_group(
                            &head_id,
                            head,
                            self.link_group_toggle(&head_id, collapsed, true, cx),
                            missions,
                            selected,
                            head_pinned,
                        )
                    }))
            }))
            .into_any_element()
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
        group: GroupHead,
        shape: Option<super::link::MissionShape>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shortcut = row.shortcut_row(&self.source_nodes(cx));
        let active = match &shortcut.target {
            SidebarActivationTarget::Tab { tab_id, .. } => self.tab_selected(tab_id, cx),
            SidebarActivationTarget::Mission { mission_id, .. } => {
                self.mission_selected(mission_id, cx)
            }
        };
        let (label, icon) = row.title_and_icon(|id| self.live_title(id, cx));
        let location = match &row.source {
            SidebarRow::Tab { node, members, .. } => self.tab_location(node, members, cx),
            SidebarRow::Mission { node, summary, .. } => {
                self.mission_location(node, summary, None, cx)
            }
        };
        let live = row.source.is_live();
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
        let tooltip = (!collapsed_head)
            .then(|| location.tooltip.clone())
            .flatten();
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
                .child(super::elements::sidebar_mark(
                    row_id,
                    sidebar_icon(icon, live),
                ))
        } else {
            super::elements::sidebar_mark(row_id, sidebar_icon(icon, live))
        };
        sidebar_row_shell(
            SharedString::from(format!("active-{}", shortcut.node_id)),
            active || renaming,
            false,
            bordered,
        )
        .when_some(tooltip, |row, tip| {
            row.tooltip(move |_, cx| runner_app::ui::tooltip::tooltip_view(tip.clone(), cx))
        })
        .gap_2()
        .rounded(rems(6. / 16.))
        .when(group.in_group, |row| {
            super::link::active_head_shape(row, collapsed_head)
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
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_active_menu(&menu_row, event.position, window, cx);
                }),
            )
        })
        .into_any_element()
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
        let all = self.resolved_sidebar_rows_for_tabs(tabs, cx);
        if all.is_empty() {
            return None;
        }
        let nodes = self.source_nodes(cx);
        let projects = self.source_projects(cx);
        let project_name_by_node: HashMap<&str, String> = nodes
            .iter()
            .filter(|node| node.node_type == NodeType::Project)
            .filter_map(|node| {
                let project = projects
                    .iter()
                    .find(|project| node.ref_id.as_deref() == Some(project.id.as_str()))?;
                Some((node.id.as_str(), project.name.clone()))
            })
            .collect();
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
        let to_mission = |row: &SidebarRow| -> Option<SidebarPreviewMission> {
            let SidebarRow::Mission { summary, .. } = row else {
                return None;
            };
            Some(SidebarPreviewMission {
                id: row.node().id.clone(),
                title: summary.mission.title.clone(),
                live: summary.mission.running && summary.any_session_live,
                attention: row_attention(row),
            })
        };
        let to_row = |row: &SidebarRow,
                      pinned: bool,
                      subtitle: Option<String>,
                      missions: Vec<SidebarPreviewMission>| {
            let (title, icon) = match row {
                SidebarRow::Tab {
                    layout, members, ..
                } => {
                    let pane_count = layout.root.leaves().len();
                    let single_runtime = (pane_count == 1)
                        .then(|| members.first().map(|member| member.agent_runtime.as_str()))
                        .flatten();
                    (
                        super::elements::tab_label_live(layout, members, &live_title),
                        super::menus::sidebar_tab_icon(pane_count, single_runtime),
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
                attention: row_attention(row),
                missions,
            }
        };

        match view.preset {
            crate::app_settings::PresetKind::Projects => {
                let projected = self.project_projects_rows(all, view, cx);
                let groups = super::link::LinkGroups::of(&projected);
                let by_id: HashMap<&str, &SidebarRow> = projected
                    .iter()
                    .map(|row| (row.node().id.as_str(), row))
                    .collect();
                let tree =
                    super::logic::SidebarTree::from_local_with_pinned(&nodes, view.pinned_section);
                let build = |node_id: &str| -> Option<SidebarPreviewRow> {
                    if groups.head(node_id).is_some() {
                        return None;
                    }
                    let row = by_id.get(node_id).copied()?;
                    let missions = groups
                        .missions(node_id)
                        .iter()
                        .filter_map(|id| by_id.get(id.as_str()).copied().and_then(to_mission))
                        .collect();
                    let pinned = row.node().pinned_position.is_some();
                    Some(to_row(row, pinned, None, missions))
                };
                let pinned = tree
                    .pinned
                    .iter()
                    .filter_map(|node| build(&node.id))
                    .collect();
                let mut project_groups = Vec::new();
                for project_node in &tree.projects {
                    let Some(name) = project_name_by_node.get(project_node.id.as_str()).cloned()
                    else {
                        continue;
                    };
                    let children: Vec<SidebarPreviewRow> = tree
                        .children(Some(&project_node.id))
                        .filter_map(|child| build(&child.id))
                        .collect();
                    project_groups.push((project_node.id.clone(), name, children));
                }
                let recents = tree
                    .children(None)
                    .filter_map(|child| build(&child.id))
                    .collect();
                Some(SidebarPreviewData::Projects {
                    pinned,
                    projects: project_groups,
                    recents,
                })
            }
            crate::app_settings::PresetKind::Active | crate::app_settings::PresetKind::AllHosts => {
                let projection = self.resolved_active_projection_for_tabs(tabs, view, cx);
                let build_list = |rows: &[ActiveSidebarRow],
                                  group_filter: Option<ActiveGroup>,
                                  mark_pinned: bool|
                 -> Vec<SidebarPreviewRow> {
                    let sources: Vec<SidebarRow> =
                        rows.iter().map(|row| row.source.clone()).collect();
                    let groups = super::link::LinkGroups::of(&sources);
                    let by_id: HashMap<&str, &SidebarRow> = rows
                        .iter()
                        .map(|row| (row.source.node().id.as_str(), &row.source))
                        .collect();
                    rows.iter()
                        .filter(|row| {
                            group_filter.is_none_or(|g| row.group() == g)
                                && groups.head(&row.source.node().id).is_none()
                        })
                        .map(|row| {
                            let node_id = &row.source.node().id;
                            let subtitle = row
                                .source
                                .node()
                                .parent_id
                                .as_deref()
                                .and_then(|parent| project_name_by_node.get(parent).cloned());
                            let missions = groups
                                .missions(node_id)
                                .iter()
                                .filter_map(|id| {
                                    by_id.get(id.as_str()).copied().and_then(to_mission)
                                })
                                .collect();
                            let pinned = mark_pinned || row.source.node().pinned_position.is_some();
                            to_row(&row.source, pinned, subtitle, missions)
                        })
                        .collect()
                };
                Some(SidebarPreviewData::Active {
                    pinned: build_list(&projection.pinned, None, true),
                    agents: build_list(&projection.rows, Some(ActiveGroup::Agents), false),
                    terminals: build_list(&projection.rows, Some(ActiveGroup::Terminals), false),
                })
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct SidebarPreviewMission {
    pub(crate) id: String,
    pub(crate) title: String,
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
    pub(crate) attention: AttentionState,
    pub(crate) missions: Vec<SidebarPreviewMission>,
}

pub(crate) enum SidebarPreviewData {
    Projects {
        pinned: Vec<SidebarPreviewRow>,
        projects: Vec<(String, String, Vec<SidebarPreviewRow>)>,
        recents: Vec<SidebarPreviewRow>,
    },
    Active {
        pinned: Vec<SidebarPreviewRow>,
        agents: Vec<SidebarPreviewRow>,
        terminals: Vec<SidebarPreviewRow>,
    },
}
