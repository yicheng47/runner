use super::*;
use crate::app_settings::{HostScope, PresetKind, SidebarView, StatusFlags};
use crate::surfaces::remote_client::model::{Connection, LinkQuality};
use crate::surfaces::sidebar::all_hosts::{
    classify_remote_host, local_host_label_and_icon, HostAvailability,
};
use crate::surfaces::sidebar::{
    AttentionState, SidebarPreviewData, SidebarPreviewHostSection, SidebarPreviewMission,
    SidebarPreviewRoleGroup, SidebarPreviewRow,
};
use gpui::{Bounds, DragMoveEvent, MouseButton};
use runner_app::ui::menu::popup_layer;
use runner_app::ui::RoleAvatar;

pub(super) const SIDEBAR_SETTINGS_CONTENT_MAX_WIDTH: f32 = 960.;
const LIVE_PREVIEW_WIDTH: f32 = 240.;
const SIDEBAR_SETTINGS_SPLIT_MIN_WIDTH: f32 = 660.;

pub(crate) struct SidebarSettingsState {
    pub(crate) editing: PresetKind,
    pub(crate) dragged: Option<PresetKind>,
    pub(crate) drop_target: Option<(PresetKind, bool)>,
    pub(crate) status_menu_open: bool,
    pub(crate) status_menu_anchor: Option<Bounds<Pixels>>,
    pub(crate) status_menu_focus: FocusHandle,
    pub(crate) hosts_menu_open: bool,
    pub(crate) hosts_menu_anchor: Option<Bounds<Pixels>>,
    pub(crate) hosts_menu_focus: FocusHandle,
}

impl SidebarSettingsState {
    pub(crate) fn new(editing: PresetKind, cx: &mut Context<NativeRoot>) -> Self {
        Self {
            editing,
            dragged: None,
            drop_target: None,
            status_menu_open: false,
            status_menu_anchor: None,
            status_menu_focus: cx.focus_handle(),
            hosts_menu_open: false,
            hosts_menu_anchor: None,
            hosts_menu_focus: cx.focus_handle(),
        }
    }

    pub(crate) fn clear_drag(&mut self) -> bool {
        self.dragged.take().is_some() | self.drop_target.take().is_some()
    }

    pub(crate) fn close_status_menu(&mut self) -> bool {
        std::mem::replace(&mut self.status_menu_open, false)
    }

    pub(crate) fn close_hosts_menu(&mut self) -> bool {
        std::mem::replace(&mut self.hosts_menu_open, false)
    }

    pub(crate) fn close_menus(&mut self) -> bool {
        self.close_status_menu() | self.close_hosts_menu()
    }
}

#[derive(Clone)]
struct SidebarViewDrag {
    preset: PresetKind,
    label: &'static str,
    icon: &'static str,
}

impl Render for SidebarViewDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(rems(10. / 16.))
            .py(rems(6. / 16.))
            .rounded_sm()
            .border_1()
            .border_color(theme::chrome_selected_border())
            .bg(theme::panel())
            .when(!theme::is_glass(), |ghost| ghost.shadow_lg())
            .flex()
            .items_center()
            .gap_2()
            .text_size(theme::text_ui())
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::text())
            .child(
                svg()
                    .path(self.icon)
                    .size(rems(14. / 16.))
                    .text_color(theme::accent()),
            )
            .child(self.label)
    }
}

pub(crate) fn format_statuses_label(statuses: StatusFlags) -> String {
    if statuses.is_all() {
        return crate::i18n::text("sidebar_settings.status_all").to_owned();
    }
    let parts = [
        statuses
            .running
            .then(|| crate::i18n::text("sidebar_settings.status_running")),
        statuses
            .attention
            .then(|| crate::i18n::text("sidebar_settings.status_attention")),
        statuses
            .stopped
            .then(|| crate::i18n::text("sidebar_settings.status_stopped")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    if parts.is_empty() {
        crate::i18n::text("sidebar_settings.status_errors_only").to_owned()
    } else {
        parts.join(", ")
    }
}

pub(crate) fn view_summary_text_for(
    view: &SidebarView,
    online_hosts_count: usize,
    included_hosts_count: usize,
) -> String {
    if !view.enabled {
        return crate::i18n::text("sidebar_settings.hidden").to_owned();
    }
    let host = crate::i18n::text("sidebar_settings.current_host");
    let pinned = crate::i18n::text(if view.pinned_section {
        "sidebar_settings.pinned_on_top"
    } else {
        "sidebar_settings.no_pinned_section"
    });
    match view.preset {
        PresetKind::Projects if view.statuses.is_all() => format!(
            "{host} · {pinned} · {}",
            crate::i18n::text("sidebar_settings.full_project_tree")
        ),
        PresetKind::Projects => format!(
            "{host} · {pinned} · {} · {}",
            format_statuses_label(view.statuses),
            crate::i18n::text("sidebar_settings.group_project")
        ),
        PresetKind::Active => format!(
            "{host} · {pinned} · {} · {}",
            format_statuses_label(view.statuses),
            crate::i18n::text("sidebar_settings.group_type")
        ),
        PresetKind::AllHosts => {
            let scope =
                format_hosts_scope_label(&view.hosts, online_hosts_count, included_hosts_count);
            let mut parts = vec![scope];
            if view.pinned_section {
                parts.push(crate::i18n::text("sidebar_settings.pinned_on_top").to_owned());
            }
            parts.push(format_statuses_label(view.statuses));
            parts.push(crate::i18n::text("sidebar_settings.group_host").to_owned());
            parts.join(" · ")
        }
    }
}

pub(crate) fn format_hosts_scope_label(
    scope: &HostScope,
    online_hosts_count: usize,
    included_hosts_count: usize,
) -> String {
    match scope {
        HostScope::AllConnected => crate::i18n::tf(
            "sidebar_settings.hosts_all_connected",
            &[("count", online_hosts_count.to_string())],
        ),
        HostScope::Specific(_) => {
            crate::i18n::tn("sidebar_settings.hosts_count", included_hosts_count)
        }
    }
}

#[derive(Clone)]
struct SamplePreviewItem {
    row: SidebarPreviewRow,
    pinned_order: Option<i64>,
    is_mission: bool,
    role: Option<(&'static str, &'static str)>,
    project: Option<(&'static str, &'static str)>,
}

impl SamplePreviewItem {
    fn matches_status(&self, statuses: StatusFlags) -> bool {
        crate::surfaces::sidebar::row_matches_status(
            self.row.live,
            self.row.attention,
            false,
            false,
            statuses,
        ) || self.row.missions.iter().any(|m| {
            crate::surfaces::sidebar::row_matches_status(
                m.live,
                m.attention,
                false,
                false,
                statuses,
            )
        })
    }
}

fn sample_item(id: &str, title: &str, icon: ChatIcon) -> SamplePreviewItem {
    SamplePreviewItem {
        row: SidebarPreviewRow {
            id: id.into(),
            title: title.into(),
            subtitle: None,
            icon,
            live: false,
            pinned: false,
            host_tag: None,
            attention: AttentionState::None,
            missions: Vec::new(),
        },
        pinned_order: None,
        is_mission: false,
        role: None,
        project: None,
    }
}

fn sample_preview_data(view: &SidebarView) -> SidebarPreviewData {
    let roles_grouped = view.shows_roles_section();
    let mut frontman = sample_item(
        "sample-frontman",
        "Frontman",
        ChatIcon::for_runtime("claude-code"),
    );
    frontman.project = Some(("sample-proj-runner", "runner"));
    frontman.row.subtitle = Some("runner".into());
    frontman.row.live = true;
    frontman.row.pinned = true;
    frontman.pinned_order = Some(0);
    frontman.row.attention = AttentionState::Working;
    frontman.row.missions = vec![
        SidebarPreviewMission {
            id: "sample-m1".into(),
            title: "#1330 Sidebar spec".into(),
            subtitle: Some("runner".into()),
            live: true,
            attention: AttentionState::Working,
        },
        SidebarPreviewMission {
            id: "sample-m2".into(),
            title: "#1551 DPI grid".into(),
            subtitle: Some("runner · feat/1551".into()),
            live: true,
            attention: AttentionState::NeedsYou,
        },
    ];

    let mut release = sample_item(
        "sample-release",
        "Release v0.21",
        ChatIcon::for_runtime("claude-code"),
    );
    release.project = Some(("sample-proj-runner", "runner"));
    release.row.subtitle = Some("runner".into());
    release.row.pinned = true;
    release.pinned_order = Some(1);

    let mut rei = sample_item(
        "sample-rei",
        "Release notes",
        ChatIcon::for_runtime("codex"),
    );
    rei.project = Some(("sample-proj-runner", "runner"));
    rei.row.subtitle = Some("runner".into());
    if roles_grouped {
        rei.role = Some(("rei", "Rei"));
    } else {
        rei.row.icon = ChatIcon::for_role_avatar("rei");
    }
    rei.row.live = true;
    rei.row.attention = AttentionState::Working;

    let mut ship = sample_item(
        "sample-ship",
        "Ship checklist",
        ChatIcon::for_runtime("claude-code"),
    );
    ship.project = Some(("sample-proj-runner", "runner"));
    ship.row.subtitle = Some("runner".into());
    ship.pinned_order = Some(2);
    if roles_grouped {
        ship.role = Some(("rei", "Rei"));
        ship.row.pinned = false;
    } else {
        ship.row.icon = ChatIcon::for_role_avatar("rei");
        ship.row.pinned = true;
    }
    ship.row.live = true;
    ship.row.attention = AttentionState::Unread;

    let mut reviewer = sample_item(
        "sample-reviewer",
        "Route changes",
        ChatIcon::for_runtime("codex"),
    );
    reviewer.project = Some(("sample-proj-runner", "runner"));
    reviewer.row.subtitle = Some("runner".into());
    if roles_grouped {
        reviewer.role = Some(("reviewer", "Reviewer"));
    } else {
        reviewer.row.icon = ChatIcon::for_role_avatar("reviewer");
    }
    reviewer.row.live = true;
    reviewer.row.attention = AttentionState::Working;

    let mut epub = sample_item(
        "sample-epub",
        "EPUB import crash",
        ChatIcon::for_runtime("codex"),
    );
    epub.project = Some(("sample-proj-quill", "quill"));
    epub.row.subtitle = Some("quill".into());
    epub.row.attention = AttentionState::Unread;

    let mut windows = sample_item("sample-windows", "Windows shim unwrap", ChatIcon::mission());
    windows.project = Some(("sample-proj-runner", "runner"));
    windows.row.subtitle = Some("runner · fix/1365".into());
    windows.row.live = true;
    windows.row.attention = AttentionState::Working;
    windows.is_mission = true;

    let mut docs = sample_item("sample-docs", "Docs sweep", ChatIcon::for_runtime("codex"));
    docs.project = Some(("sample-proj-runner", "runner"));
    docs.row.subtitle = Some("runner".into());

    let mut nextest = sample_item(
        "sample-nextest",
        "cargo nextest",
        ChatIcon::for_runtime("shell"),
    );
    nextest.row.subtitle = Some("runner · feat/1330".into());
    nextest.row.live = true;
    nextest.row.attention = AttentionState::Working;

    let mut items = [
        frontman, release, rei, ship, reviewer, epub, windows, docs, nextest,
    ];
    if view.preset == PresetKind::Projects && !view.pinned_section {
        items.sort_by_key(|i| i.pinned_order.unwrap_or(i64::MAX));
    }
    let mut pinned = if view.pinned_section {
        let mut p: Vec<&SamplePreviewItem> = items
            .iter()
            .filter(|i| i.pinned_order.is_some() && !(roles_grouped && i.role.is_some()))
            .collect();
        p.sort_by_key(|i| i.pinned_order.unwrap_or(i64::MAX));
        p
    } else {
        Vec::new()
    };
    let pinned_ids: HashSet<&str> = pinned.iter().map(|i| i.row.id.as_str()).collect();
    let pinned_rows: Vec<SidebarPreviewRow> = pinned.drain(..).map(|i| i.row.clone()).collect();

    let mut role_groups: Vec<SidebarPreviewRoleGroup> = Vec::new();
    if roles_grouped {
        for item in &items {
            let Some((handle, label)) = item.role else {
                continue;
            };
            if !item.matches_status(view.statuses) {
                continue;
            }
            let mut child_row = item.row.clone();
            child_row.pinned = false;
            if let Some(group) = role_groups.iter_mut().find(|group| group.handle == handle) {
                group.chat_count += 1;
                group.visible_rows.push(child_row);
            } else {
                role_groups.push(SidebarPreviewRoleGroup {
                    key: handle.into(),
                    handle: handle.into(),
                    label: label.into(),
                    chat_count: 1,
                    visible_rows: vec![child_row],
                });
            }
        }
        role_groups.sort_by(|a, b| {
            a.handle
                .to_lowercase()
                .cmp(&b.handle.to_lowercase())
                .then_with(|| a.handle.cmp(&b.handle))
        });
    }

    match view.preset {
        PresetKind::Projects => {
            let mut projects: Vec<(String, String, Vec<SidebarPreviewRow>)> = Vec::new();
            let mut recents = Vec::new();
            for item in &items {
                if pinned_ids.contains(item.row.id.as_str()) || !item.matches_status(view.statuses)
                {
                    continue;
                }
                if let Some((pid, pname)) = item.project {
                    if let Some((_, _, list)) = projects.iter_mut().find(|(id, _, _)| id == pid) {
                        list.push(item.row.clone());
                    } else {
                        projects.push((pid.into(), pname.into(), vec![item.row.clone()]));
                    }
                } else {
                    recents.push(item.row.clone());
                }
            }
            SidebarPreviewData::Projects {
                pinned: pinned_rows,
                projects,
                recents,
            }
        }
        PresetKind::Active => {
            let sessions = items
                .iter()
                .filter(|i| {
                    !pinned_ids.contains(i.row.id.as_str())
                        && i.role.is_none()
                        && !i.is_mission
                        && i.matches_status(view.statuses)
                })
                .map(|i| i.row.clone())
                .collect();
            let missions = items
                .iter()
                .filter(|i| {
                    !pinned_ids.contains(i.row.id.as_str())
                        && i.is_mission
                        && i.matches_status(view.statuses)
                })
                .map(|i| i.row.clone())
                .collect();
            SidebarPreviewData::Active {
                pinned: pinned_rows,
                roles: role_groups,
                sessions,
                missions,
            }
        }
        PresetKind::AllHosts => {
            let (local_name, local_icon) = local_host_label_and_icon();
            let mut local_rows = Vec::new();
            let mut remote_rows = Vec::new();
            let mut remote_pinned = Vec::new();
            for item in &items {
                if item.row.id == "sample-frontman"
                    || item.row.id == "sample-epub"
                    || item.row.id == "sample-release"
                {
                    if !pinned_ids.contains(item.row.id.as_str())
                        && item.matches_status(view.statuses)
                    {
                        local_rows.push(item.row.clone());
                    }
                } else if item.row.id == "sample-windows" || item.row.id == "sample-nextest" {
                    let mut row = item.row.clone();
                    if view.pinned_section && item.row.id == "sample-windows" {
                        row.pinned = true;
                        row.host_tag = Some("Win PC".into());
                        remote_pinned.push(row);
                    } else if item.matches_status(view.statuses) {
                        remote_rows.push(row);
                    }
                }
            }
            let mut pinned_all = pinned_rows;
            pinned_all.extend(remote_pinned);
            SidebarPreviewData::AllHosts {
                pinned: pinned_all,
                online_hosts: vec![
                    SidebarPreviewHostSection {
                        key: crate::surfaces::sidebar::LOCAL_HOST_COLLAPSE_KEY.into(),
                        name: local_name,
                        icon: local_icon,
                        status_label: None,
                        is_offline: false,
                        quality: LinkQuality::Good,
                        rows: local_rows,
                    },
                    SidebarPreviewHostSection {
                        key: "sample-win-pc".into(),
                        name: "Win PC".into(),
                        icon: "monitor.svg",
                        status_label: None,
                        is_offline: false,
                        quality: LinkQuality::Good,
                        rows: remote_rows,
                    },
                    SidebarPreviewHostSection {
                        key: "sample-mac-studio".into(),
                        name: "Mac Studio".into(),
                        icon: "monitor.svg",
                        status_label: None,
                        is_offline: false,
                        quality: LinkQuality::Good,
                        rows: Vec::new(),
                    },
                ],
                unavailable_hosts: vec![SidebarPreviewHostSection {
                    key: "sample-linux-dev".into(),
                    name: "Linux Dev".into(),
                    icon: "server.svg",
                    status_label: Some(crate::i18n::text("client.offline").to_owned()),
                    is_offline: true,
                    quality: LinkQuality::Good,
                    rows: Vec::new(),
                }],
            }
        }
    }
}

impl NativeRoot {
    fn sidebar_shortcut_label(&self, cx: &App) -> Option<String> {
        keymap::effective_binding("switch-sidebar-view", &self.settings(cx).keymap_overrides)
            .map(|combo| keymap::format_combo(&combo))
    }

    pub(super) fn sidebar_subtitle_text(&self, cx: &App) -> String {
        match self.sidebar_shortcut_label(cx) {
            Some(shortcut) => {
                crate::i18n::tf("sidebar_settings.subtitle", &[("shortcut", shortcut)])
            }
            None => crate::i18n::text("sidebar_settings.subtitle_unbound").to_owned(),
        }
    }

    pub(super) fn sidebar_drag_hint_text(&self, cx: &App) -> String {
        match self.sidebar_shortcut_label(cx) {
            Some(shortcut) => {
                crate::i18n::tf("sidebar_settings.drag_hint", &[("shortcut", shortcut)])
            }
            None => crate::i18n::text("sidebar_settings.drag_hint_unbound").to_owned(),
        }
    }

    fn editing_sidebar_preset(&self, cx: &App) -> PresetKind {
        let has_paired = self.has_paired_computers(cx);
        if self.settings_page.sidebar.editing.available(has_paired) {
            self.settings_page.sidebar.editing
        } else {
            PresetKind::Projects
        }
    }

    fn all_hosts_settings_counts(&self, scope: &HostScope, cx: &App) -> (usize, usize) {
        let signed_in = self.remote_signed_in(cx);
        let clients = self.app_store.read(cx).remote_clients.read(cx);
        let mut online_hosts = 1usize; // This Mac / local computer
        let mut included_hosts = 1usize;
        for computer in clients.all_hosts_sidebar_computers() {
            let online = classify_remote_host(computer, clients, signed_in).is_online();
            if online {
                online_hosts += 1;
            }
            if scope.includes(&computer.id) {
                included_hosts += 1;
            }
        }
        (online_hosts, included_hosts)
    }

    fn sidebar_view_drop_index(
        &self,
        dragged: PresetKind,
        hovered: PresetKind,
        after: bool,
        cx: &App,
    ) -> Option<usize> {
        if hovered == dragged {
            return None;
        }
        let has_paired = self.has_paired_computers(cx);
        let order = self
            .settings(cx)
            .sidebar
            .available_views(has_paired)
            .map(|view| view.preset)
            .collect::<Vec<_>>();
        let from_index = order.iter().position(|preset| *preset == dragged)?;
        let hovered_index = order.iter().position(|preset| *preset == hovered)?;
        let target_index = order[..hovered_index + usize::from(after)]
            .iter()
            .filter(|preset| **preset != dragged)
            .count();
        (target_index != from_index).then_some(target_index)
    }

    fn commit_sidebar_view_drop(&mut self, dragged: PresetKind, cx: &mut Context<Self>) {
        let target = self.settings_page.sidebar.drop_target;
        self.settings_page.sidebar.clear_drag();
        let Some((hovered, after)) = target else {
            cx.notify();
            return;
        };
        let Some(target_index) = self.sidebar_view_drop_index(dragged, hovered, after, cx) else {
            cx.notify();
            return;
        };
        let has_paired = self.has_paired_computers(cx);
        self.update_app_settings(cx, true, |settings| {
            settings
                .sidebar
                .move_view_for(dragged, target_index, has_paired)
        });
        cx.notify();
    }

    pub(super) fn render_sidebar_settings_body(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let has_paired = self.has_paired_computers(cx);
        let sidebar = self.settings(cx).sidebar.clone();
        let views = sidebar
            .available_views(has_paired)
            .cloned()
            .collect::<Vec<_>>();
        let enabled_count = sidebar.enabled_count_for(has_paired);
        let editing_preset = self.editing_sidebar_preset(cx);
        let mut editing_view = sidebar.view(editing_preset);
        let all_hosts_view = sidebar.view(PresetKind::AllHosts);
        let (all_hosts_online_count, all_hosts_included_count) =
            self.all_hosts_settings_counts(&all_hosts_view.hosts, cx);
        let drag_hint = self.sidebar_drag_hint_text(cx);
        if !cx.has_active_drag() {
            self.settings_page.sidebar.clear_drag();
        }
        let dragged = self.settings_page.sidebar.dragged;
        let drop_target = self.settings_page.sidebar.drop_target;

        let view_rows = views
            .into_iter()
            .enumerate()
            .map(|(index, view)| {
                let preset = view.preset;
                let key = preset.key();
                let is_editing = preset == editing_preset;
                let can_disable = !view.enabled || enabled_count > 1;
                let drag = SidebarViewDrag {
                    preset,
                    label: preset.label(),
                    icon: preset.icon(),
                };
                let (drag_root, toggle_root) = (cx.entity(), cx.entity());
                let is_before = drop_target == Some((preset, false)) && dragged != Some(preset);
                let is_after = drop_target == Some((preset, true)) && dragged != Some(preset);
                let toggle = div()
                    .id(SharedString::from(format!(
                        "settings-sidebar-toggle-wrap-{key}"
                    )))
                    .debug_selector(move || format!("SETTINGS_SIDEBAR_TOGGLE:{key}"))
                    .flex_none()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        Toggle::new(
                            SharedString::from(format!("settings-sidebar-toggle-{key}")),
                            view.enabled,
                        )
                        .disabled(!can_disable)
                        .on_change(move |next, _, cx| {
                            toggle_root.update(cx, |this, cx| {
                                let has_paired = this.has_paired_computers(cx);
                                if this.update_app_settings(cx, true, |s| {
                                    s.sidebar.set_enabled_for(preset, next, has_paired)
                                }) {
                                    this.sync_all_hosts_follows(cx);
                                    cx.notify();
                                }
                            });
                        }),
                    );
                div()
                    .id(SharedString::from(format!("settings-sidebar-view-{key}")))
                    .debug_selector(move || format!("SETTINGS_SIDEBAR_VIEW:{key}"))
                    .relative()
                    .w_full()
                    .px(rems(14. / 16.))
                    .py(rems(12. / 16.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .cursor_pointer()
                    .when(index > 0, |r| r.border_t_1().border_color(theme::border()))
                    .when(is_editing, |r| {
                        r.bg(theme::with_alpha(theme::accent(), 0.08))
                    })
                    .when(!is_editing, |r| {
                        r.hover(|r| r.bg(theme::with_alpha(theme::surface_selected(), 0.6)))
                    })
                    .when(dragged == Some(preset), |r| r.opacity(0.45))
                    .when(is_before, |r| r.border_t_2().border_color(theme::accent()))
                    .when(is_after, |r| r.border_b_2().border_color(theme::accent()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings_page.sidebar.editing = preset;
                        this.settings_page.sidebar.close_menus();
                        this.sync_all_hosts_follows(cx);
                        cx.notify();
                    }))
                    .on_drag(drag, move |drag: &SidebarViewDrag, _, _, cx| {
                        drag_root.update(cx, |this, cx| {
                            this.settings_page.sidebar.dragged = Some(drag.preset);
                            this.settings_page.sidebar.drop_target = None;
                            this.settings_page.sidebar.close_menus();
                            cx.notify();
                        });
                        cx.new(|_| drag.clone())
                    })
                    .on_drag_move::<SidebarViewDrag>(cx.listener(
                        move |this, event: &DragMoveEvent<SidebarViewDrag>, _, cx| {
                            if !event.bounds.contains(&event.event.position) {
                                return;
                            }
                            let after = event.event.position.y > event.bounds.center().y;
                            let dragged = event.drag(cx).preset;
                            let target = this
                                .sidebar_view_drop_index(dragged, preset, after, cx)
                                .map(|_| (preset, after));
                            if this.settings_page.sidebar.drop_target != target {
                                this.settings_page.sidebar.drop_target = target;
                                cx.notify();
                            }
                        },
                    ))
                    .on_drop(cx.listener(|this, drag: &SidebarViewDrag, _, cx| {
                        this.commit_sidebar_view_drop(drag.preset, cx);
                    }))
                    .child(
                        svg()
                            .path("grip-vertical.svg")
                            .size(rems(14. / 16.))
                            .flex_none()
                            .text_color(theme::faint()),
                    )
                    .child(
                        svg()
                            .path(preset.icon())
                            .size(rems(14. / 16.))
                            .flex_none()
                            .text_color(if !view.enabled {
                                theme::faint()
                            } else if is_editing {
                                theme::accent()
                            } else {
                                theme::muted()
                            }),
                    )
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(rems(2. / 16.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(theme::text_title())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if view.enabled {
                                                theme::text()
                                            } else {
                                                theme::faint()
                                            })
                                            .child(preset.label()),
                                    )
                                    .children(is_editing.then(|| {
                                        div()
                                            .debug_selector(|| {
                                                format!("SETTINGS_SIDEBAR_EDITING:{key}")
                                            })
                                            .px(rems(6. / 16.))
                                            .py(rems(1. / 16.))
                                            .rounded_full()
                                            .bg(theme::with_alpha(theme::accent(), 0.16))
                                            .text_size(theme::text_caption())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme::accent())
                                            .child(crate::i18n::text("sidebar_settings.editing"))
                                    })),
                            )
                            .child(
                                div()
                                    .debug_selector(move || {
                                        format!("SETTINGS_SIDEBAR_SUMMARY:{key}")
                                    })
                                    .text_size(theme::text_ui())
                                    .text_color(theme::faint())
                                    .truncate()
                                    .child(view_summary_text_for(
                                        &view,
                                        all_hosts_online_count,
                                        all_hosts_included_count,
                                    )),
                            ),
                    )
                    .child(toggle)
                    .into_any_element()
            })
            .collect::<Vec<_>>();

        let pinned_subtitle = crate::i18n::text(match editing_preset {
            PresetKind::Projects => "sidebar_settings.pinned_projects_desc",
            PresetKind::Active => "sidebar_settings.pinned_active_desc",
            PresetKind::AllHosts => "sidebar_settings.pinned_all_hosts_desc",
        });
        let mut section_toggle =
            |id: &'static str, selector: &'static str, field: fn(&mut SidebarView) -> &mut bool| {
                let root = cx.entity();
                div().debug_selector(move || selector.into()).child(
                    Toggle::new(id, *field(&mut editing_view)).on_change(move |next, _, cx| {
                        root.update(cx, |this, cx| {
                            if this.update_app_settings(cx, true, |s| {
                                let Some(v) = s.sidebar.view_mut(editing_preset) else {
                                    return false;
                                };
                                std::mem::replace(field(v), next) != next
                            }) {
                                cx.notify();
                            }
                        });
                    }),
                )
            };
        let pinned_toggle = section_toggle(
            "settings-sidebar-pinned-section",
            "SETTINGS_SIDEBAR_PINNED_TOGGLE",
            |v| &mut v.pinned_section,
        );
        let roles_toggle = editing_preset.supports_roles_section().then(|| {
            section_toggle(
                "settings-sidebar-roles-section",
                "SETTINGS_SIDEBAR_ROLES_TOGGLE",
                |v| &mut v.roles_section,
            )
        });

        let status_open = self.settings_page.sidebar.status_menu_open;
        let status_anchor_root = cx.entity();
        let status_trigger = div()
            .id("settings-sidebar-status-trigger")
            .debug_selector(|| "SETTINGS_SIDEBAR_STATUS_TRIGGER".into())
            .relative()
            .min_w(px(156. * self.settings(cx).app_zoom))
            .h(rems(30. / 16.))
            .px(rems(10. / 16.))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .rounded_sm()
            .border_1()
            .border_color(if status_open {
                theme::accent()
            } else {
                theme::border_strong()
            })
            .bg(theme::bg())
            .map(|trigger| {
                #[cfg(test)]
                let trigger =
                    crate::theme_snapshot::note_fill("SETTINGS_SIDEBAR_STATUS_TRIGGER", trigger);
                trigger
            })
            .cursor_pointer()
            .hover(|b| b.bg(theme::chrome_hover()))
            .text_size(theme::text_ui())
            .text_color(theme::text())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| {
                this.settings_page.sidebar.close_hosts_menu();
                if !this.settings_page.sidebar.close_status_menu() {
                    this.settings_page.sidebar.status_menu_open = true;
                    this.settings_page
                        .sidebar
                        .status_menu_focus
                        .focus(window, cx);
                }
                cx.notify();
            }))
            .child(
                div()
                    .min_w(px(0.))
                    .truncate()
                    .child(format_statuses_label(editing_view.statuses)),
            )
            .child(
                svg()
                    .path("chevron-down.svg")
                    .size(rems(12. / 16.))
                    .flex_none()
                    .text_color(theme::muted()),
            )
            .child(
                gpui::canvas(
                    |_, _, _| {},
                    move |bounds, _, _, cx| {
                        status_anchor_root.update(cx, |this, _| {
                            this.settings_page.sidebar.status_menu_anchor = Some(bounds);
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );

        let hosts_trigger = (editing_preset == PresetKind::AllHosts).then(|| {
            let hosts_open = self.settings_page.sidebar.hosts_menu_open;
            let hosts_anchor_root = cx.entity();
            div()
                .id("settings-sidebar-hosts-trigger")
                .debug_selector(|| "SETTINGS_SIDEBAR_HOSTS_TRIGGER".into())
                .relative()
                .min_w(px(156. * self.settings(cx).app_zoom))
                .h(rems(30. / 16.))
                .px(rems(10. / 16.))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .rounded_sm()
                .border_1()
                .border_color(if hosts_open {
                    theme::accent()
                } else {
                    theme::border_strong()
                })
                .bg(theme::bg())
                .cursor_pointer()
                .hover(|b| b.bg(theme::chrome_hover()))
                .text_size(theme::text_ui())
                .text_color(theme::text())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.settings_page.sidebar.close_status_menu();
                    if !this.settings_page.sidebar.close_hosts_menu() {
                        this.settings_page.sidebar.hosts_menu_open = true;
                        this.settings_page
                            .sidebar
                            .hosts_menu_focus
                            .focus(window, cx);
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .child(format_hosts_scope_label(
                            &editing_view.hosts,
                            all_hosts_online_count,
                            all_hosts_included_count,
                        )),
                )
                .child(
                    svg()
                        .path("chevron-down.svg")
                        .size(rems(12. / 16.))
                        .flex_none()
                        .text_color(theme::muted()),
                )
                .child(
                    gpui::canvas(
                        |_, _, _| {},
                        move |bounds, _, _, cx| {
                            hosts_anchor_root.update(cx, |this, _| {
                                this.settings_page.sidebar.hosts_menu_anchor = Some(bounds);
                            });
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
        });

        let status_popup =
            self.render_sidebar_status_popup(editing_preset, &editing_view, window, cx);
        let hosts_popup = (editing_preset == PresetKind::AllHosts)
            .then(|| {
                self.render_sidebar_hosts_popup(&editing_view, all_hosts_online_count, window, cx)
            })
            .flatten();

        div()
            .flex()
            .flex_col()
            .gap_5()
            .debug_selector(|| "SETTINGS_SIDEBAR_PANE".into())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rems(10. / 16.))
                    .child(
                        div()
                            .text_size(theme::text_title())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(crate::i18n::text("sidebar_settings.views")),
                    )
                    .child(
                        div()
                            .debug_selector(|| "SETTINGS_SIDEBAR_VIEWS_CARD".into())
                            .rounded_lg()
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::panel())
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .on_drag_move::<SidebarViewDrag>(cx.listener(
                                |this, event: &DragMoveEvent<SidebarViewDrag>, _, cx| {
                                    if !event.bounds.contains(&event.event.position)
                                        && this.settings_page.sidebar.drop_target.take().is_some()
                                    {
                                        cx.notify();
                                    }
                                },
                            ))
                            .on_drop(cx.listener(|this, drag: &SidebarViewDrag, _, cx| {
                                this.commit_sidebar_view_drop(drag.preset, cx);
                            }))
                            .children(view_rows),
                    )
                    .child(
                        div()
                            .when(cfg!(test), |el| {
                                el.debug_selector(|| "SETTINGS_SIDEBAR_DRAG_HINT".into())
                            })
                            .text_size(theme::text_ui())
                            .text_color(theme::faint())
                            .child(drag_hint),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rems(10. / 16.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .debug_selector(|| "SETTINGS_SIDEBAR_EDIT_HEADING".into())
                                    .text_size(theme::text_title())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(crate::i18n::tf(
                                        "sidebar_settings.edit_view",
                                        &[("name", editing_preset.label().to_owned())],
                                    )),
                            )
                            .child(
                                div()
                                    .id("settings-sidebar-reset-defaults")
                                    .debug_selector(|| "SETTINGS_SIDEBAR_RESET_DEFAULTS".into())
                                    .px_2()
                                    .py_1()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .text_size(theme::text_ui())
                                    .text_color(theme::muted())
                                    .hover(|b| {
                                        b.bg(theme::with_alpha(theme::surface_selected(), 0.6))
                                            .text_color(theme::text())
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.update_app_settings(cx, true, |s| {
                                            s.sidebar.reset_view_defaults(editing_preset)
                                        }) {
                                            this.sync_all_hosts_follows(cx);
                                            cx.notify();
                                        }
                                    }))
                                    .child(crate::i18n::text("sidebar_settings.reset_defaults")),
                            ),
                    )
                    .child({
                        let mut rows = Vec::new();
                        if let Some(hosts_trigger) = hosts_trigger {
                            rows.push(
                                SettingsRow::new(
                                    crate::i18n::text("sidebar_settings.hosts"),
                                    hosts_trigger,
                                )
                                .subtitle(crate::i18n::text("sidebar_settings.hosts_desc"))
                                .into_any_element(),
                            );
                        }
                        rows.push(
                            SettingsRow::new(
                                crate::i18n::text("sidebar_settings.pinned_section"),
                                pinned_toggle,
                            )
                            .subtitle(pinned_subtitle)
                            .into_any_element(),
                        );
                        if let Some(roles_toggle) = roles_toggle {
                            rows.push(
                                SettingsRow::new(
                                    crate::i18n::text("sidebar_settings.roles_section"),
                                    roles_toggle,
                                )
                                .subtitle(crate::i18n::text("sidebar_settings.roles_active_desc"))
                                .into_any_element(),
                            );
                        }
                        rows.push(
                            SettingsRow::new(
                                crate::i18n::text("sidebar_settings.status"),
                                status_trigger,
                            )
                            .subtitle(crate::i18n::text("sidebar_settings.status_desc"))
                            .into_any_element(),
                        );
                        SettingsCard::new(rows)
                    }),
            )
            .children(status_popup)
            .children(hosts_popup)
            .into_any_element()
    }

    fn render_sidebar_hosts_popup(
        &self,
        editing_view: &SidebarView,
        online_hosts_count: usize,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.settings_page.sidebar.hosts_menu_open {
            return None;
        }
        let anchor = self.settings_page.sidebar.hosts_menu_anchor?;
        let zoom = self.settings(cx).app_zoom;
        let signed_in = self.remote_signed_in(cx);
        let clients = self.app_store.read(cx).remote_clients.read(cx);
        let settings_computers = clients.all_hosts_settings_computers();
        let eligible_ids: Vec<String> = clients
            .all_hosts_sidebar_computers()
            .into_iter()
            .map(|c| c.id.clone())
            .collect();
        let all_connected = matches!(editing_view.hosts, HostScope::AllConnected);
        let (local_name, _) = local_host_label_and_icon();

        let checkbox = |checked: bool, disabled: bool| {
            div()
                .size(rems(14. / 16.))
                .flex_none()
                .rounded(px(3.))
                .flex()
                .items_center()
                .justify_center()
                .border_1()
                .border_color(if checked && !disabled {
                    theme::accent()
                } else {
                    theme::border_strong()
                })
                .bg(if checked && !disabled {
                    theme::accent()
                } else if checked {
                    theme::with_alpha(theme::accent(), 0.45)
                } else {
                    theme::bg()
                })
                .children(checked.then(|| {
                    svg()
                        .path("check.svg")
                        .size(rems(10. / 16.))
                        .text_color(theme::accent_ink())
                }))
        };

        let host_rows = settings_computers
            .into_iter()
            .map(|computer| {
                let id = computer.id.clone();
                let name = computer.name.clone();
                let turned_off = computer.is_turned_off()
                    || clients.connection(&computer.id) == Connection::TurnedOff;
                if turned_off {
                    return div()
                        .id(SharedString::from(format!(
                            "settings-sidebar-host-off-{id}"
                        )))
                        .debug_selector({
                            let id = id.clone();
                            move || format!("SETTINGS_SIDEBAR_HOST_TURNED_OFF:{id}")
                        })
                        .w_full()
                        .px(rems(8. / 16.))
                        .py(rems(6. / 16.))
                        .flex()
                        .items_center()
                        .gap(rems(8. / 16.))
                        .opacity(0.55)
                        .text_size(theme::text_ui())
                        .text_color(theme::faint())
                        .child(checkbox(false, true))
                        .child(div().min_w(px(0.)).flex_1().truncate().child(name))
                        .child(
                            div()
                                .flex_none()
                                .text_size(theme::text_caption())
                                .text_color(theme::faint())
                                .child(crate::i18n::text("sidebar_settings.turned_off_hidden")),
                        )
                        .into_any_element();
                }
                let checked = editing_view.hosts.includes(&id);
                let avail = classify_remote_host(computer, clients, signed_in);
                let detail = match avail {
                    HostAvailability::Online(_) => {
                        let route = clients.active_route(&id).or(computer.active_route);
                        let latency = clients
                            .latency(&id)
                            .or_else(|| computer.active_rtt_ms.map(u64::from));
                        match (route, latency) {
                            (Some(route), Some(ms)) => crate::i18n::tf(
                                "sidebar_settings.host_route_latency",
                                &[
                                    (
                                        "route",
                                        crate::surfaces::remote_client::short_route_text(route)
                                            .to_owned(),
                                    ),
                                    ("ms", ms.to_string()),
                                ],
                            ),
                            (Some(route), None) => {
                                crate::surfaces::remote_client::short_route_text(route).to_owned()
                            }
                            (None, _) => crate::i18n::text("client.online").to_owned(),
                        }
                    }
                    HostAvailability::Unavailable(state) => state.label().to_owned(),
                };
                let toggle_id = id.clone();
                let eligible = eligible_ids.clone();
                div()
                    .id(SharedString::from(format!("settings-sidebar-host-{id}")))
                    .debug_selector(move || format!("SETTINGS_SIDEBAR_HOST_OPT:{id}"))
                    .w_full()
                    .px(rems(8. / 16.))
                    .py(rems(6. / 16.))
                    .flex()
                    .items_center()
                    .gap(rems(8. / 16.))
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|r| r.bg(theme::with_alpha(theme::surface_selected(), 0.6)))
                    .text_size(theme::text_ui())
                    .text_color(if checked {
                        theme::text()
                    } else {
                        theme::muted()
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.update_app_settings(cx, true, |s| {
                            let Some(v) = s.sidebar.view_mut(PresetKind::AllHosts) else {
                                return false;
                            };
                            v.hosts.toggle_host(&toggle_id, &eligible)
                        }) {
                            this.sync_all_hosts_follows(cx);
                            this.sync_sidebar_shortcut_rows(cx);
                            cx.notify();
                        }
                    }))
                    .child(checkbox(checked, false))
                    .child(div().min_w(px(0.)).flex_1().truncate().child(name))
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme::text_caption())
                            .text_color(theme::faint())
                            .child(detail),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();

        let menu = div()
            .id("settings-sidebar-hosts-menu")
            .debug_selector(|| "SETTINGS_SIDEBAR_HOSTS_MENU".into())
            .track_focus(&self.settings_page.sidebar.hosts_menu_focus)
            .w_full()
            .p(rems(6. / 16.))
            .flex()
            .flex_col()
            .gap(rems(2. / 16.))
            .rounded_md()
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::panel())
            .when(!theme::is_glass(), |menu| menu.shadow_lg())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.settings_page.sidebar.close_hosts_menu();
                    cx.notify();
                }
            }))
            .child(
                div()
                    .id("settings-sidebar-hosts-all")
                    .debug_selector(|| "SETTINGS_SIDEBAR_HOSTS_ALL".into())
                    .w_full()
                    .px(rems(8. / 16.))
                    .py(rems(6. / 16.))
                    .flex()
                    .items_center()
                    .gap(rems(8. / 16.))
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|r| r.bg(theme::with_alpha(theme::surface_selected(), 0.6)))
                    .text_size(theme::text_ui())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.update_app_settings(cx, true, |s| {
                            let Some(v) = s.sidebar.view_mut(PresetKind::AllHosts) else {
                                return false;
                            };
                            let next = if matches!(v.hosts, HostScope::AllConnected) {
                                HostScope::Specific(Vec::new())
                            } else {
                                HostScope::AllConnected
                            };
                            if v.hosts == next {
                                return false;
                            }
                            v.hosts = next;
                            true
                        }) {
                            this.sync_all_hosts_follows(cx);
                            this.sync_sidebar_shortcut_rows(cx);
                            cx.notify();
                        }
                    }))
                    .child(checkbox(all_connected, false))
                    .child(crate::i18n::tf(
                        "sidebar_settings.hosts_all_connected_online",
                        &[("count", online_hosts_count.to_string())],
                    )),
            )
            .child(div().my(rems(4. / 16.)).h(px(1.)).bg(theme::border()))
            .child(
                div()
                    .id("settings-sidebar-hosts-local")
                    .debug_selector(|| "SETTINGS_SIDEBAR_HOSTS_LOCAL".into())
                    .w_full()
                    .px(rems(8. / 16.))
                    .py(rems(6. / 16.))
                    .flex()
                    .items_center()
                    .gap(rems(8. / 16.))
                    .text_size(theme::text_ui())
                    .text_color(theme::muted())
                    .child(checkbox(true, true))
                    .child(div().min_w(px(0.)).flex_1().truncate().child(local_name))
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme::text_caption())
                            .text_color(theme::faint())
                            .child(crate::i18n::text("sidebar_settings.hosts_always_included")),
                    ),
            )
            .children(host_rows);

        let owner = cx.entity();
        Some(popup_layer(
            anchor,
            window,
            px(270. * zoom),
            menu.into_any_element(),
            Rc::new(move |_, cx| {
                owner.update(cx, |this, cx| {
                    this.settings_page.sidebar.close_hosts_menu();
                    cx.notify();
                });
            }),
        ))
    }

    fn render_sidebar_status_popup(
        &self,
        editing_preset: PresetKind,
        editing_view: &SidebarView,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.settings_page.sidebar.status_menu_open {
            return None;
        }
        let anchor = self.settings_page.sidebar.status_menu_anchor?;
        let zoom = self.settings(cx).app_zoom;
        let statuses = editing_view.statuses;
        let rows = [
            (
                "running",
                "sidebar_settings.status_running",
                statuses.running,
            ),
            (
                "attention",
                "sidebar_settings.status_attention",
                statuses.attention,
            ),
            (
                "stopped",
                "sidebar_settings.status_stopped",
                statuses.stopped,
            ),
        ];
        let menu = div()
            .id("settings-sidebar-status-menu")
            .debug_selector(|| "SETTINGS_SIDEBAR_STATUS_MENU".into())
            .track_focus(&self.settings_page.sidebar.status_menu_focus)
            .w_full()
            .p(rems(6. / 16.))
            .flex()
            .flex_col()
            .gap(rems(2. / 16.))
            .rounded_md()
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::panel())
            .when(!theme::is_glass(), |menu| menu.shadow_lg())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.settings_page.sidebar.close_status_menu();
                    cx.notify();
                }
            }))
            .children(rows.into_iter().map(|(key, i18n_key, checked)| {
                div()
                    .id(SharedString::from(format!("settings-sidebar-status-{key}")))
                    .debug_selector(move || format!("SETTINGS_SIDEBAR_STATUS_OPT:{key}"))
                    .w_full()
                    .px(rems(8. / 16.))
                    .py(rems(6. / 16.))
                    .flex()
                    .items_center()
                    .gap(rems(8. / 16.))
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|r| r.bg(theme::with_alpha(theme::surface_selected(), 0.6)))
                    .text_size(theme::text_ui())
                    .text_color(if checked {
                        theme::text()
                    } else {
                        theme::muted()
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.update_app_settings(cx, true, |s| {
                            let Some(v) = s.sidebar.view_mut(editing_preset) else {
                                return false;
                            };
                            match key {
                                "running" => v.statuses.running = !v.statuses.running,
                                "attention" => v.statuses.attention = !v.statuses.attention,
                                "stopped" => v.statuses.stopped = !v.statuses.stopped,
                                _ => return false,
                            }
                            true
                        }) {
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .size(rems(14. / 16.))
                            .flex_none()
                            .rounded(px(3.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_1()
                            .border_color(if checked {
                                theme::accent()
                            } else {
                                theme::border_strong()
                            })
                            .bg(if checked {
                                theme::accent()
                            } else {
                                theme::bg()
                            })
                            .map(|checkbox| {
                                #[cfg(test)]
                                let checkbox = if !checked {
                                    crate::theme_snapshot::note_fill(
                                        "SETTINGS_SIDEBAR_STATUS_CHECKBOX_UNCHECKED",
                                        checkbox,
                                    )
                                } else {
                                    checkbox
                                };
                                checkbox
                            })
                            .children(checked.then(|| {
                                svg()
                                    .path("check.svg")
                                    .size(rems(10. / 16.))
                                    .text_color(theme::accent_ink())
                            })),
                    )
                    .child(crate::i18n::text(i18n_key))
            }))
            .child(div().my(rems(4. / 16.)).h(px(1.)).bg(theme::border()))
            .child(
                div()
                    .px(rems(8. / 16.))
                    .py(rems(2. / 16.))
                    .text_size(theme::text_caption())
                    .text_color(theme::faint())
                    .child(crate::i18n::text("sidebar_settings.status_footnote")),
            );
        let owner = cx.entity();
        Some(popup_layer(
            anchor,
            window,
            px(210. * zoom),
            menu.into_any_element(),
            Rc::new(move |_, cx| {
                owner.update(cx, |this, cx| {
                    this.settings_page.sidebar.close_status_menu();
                    cx.notify();
                });
            }),
        ))
    }

    pub(super) fn render_sidebar_live_preview(&self, cx: &App) -> AnyElement {
        let zoom = self.settings(cx).app_zoom;
        let editing_preset = self.editing_sidebar_preset(cx);
        let view = self.settings(cx).sidebar.view(editing_preset);
        let data = self
            .sidebar
            .read(cx)
            .preview_for_tabs(&self.tabs, &view, |id| self.attached_title(id, cx), cx)
            .unwrap_or_else(|| sample_preview_data(&view));
        let body = render_preview_data(&data);
        div()
            .debug_selector(|| "SETTINGS_SIDEBAR_PREVIEW".into())
            .w(px(LIVE_PREVIEW_WIDTH * zoom))
            .flex_none()
            .flex()
            .flex_col()
            .gap(rems(8. / 16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(rems(6. / 16.))
                    .child(
                        div()
                            .size(rems(6. / 16.))
                            .rounded_full()
                            .bg(theme::accent()),
                    )
                    .child(
                        div()
                            .text_size(theme::text_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::faint())
                            .child(crate::i18n::text("sidebar_settings.live_preview")),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::sidebar())
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px(rems(10. / 16.))
                            .pt(rems(10. / 16.))
                            .pb(rems(6. / 16.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(rems(5. / 16.))
                                    .child(
                                        svg()
                                            .path(editing_preset.icon())
                                            .size(rems(13. / 16.))
                                            .text_color(theme::accent()),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme::text_ui())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text())
                                            .child(editing_preset.label()),
                                    )
                                    .child(
                                        svg()
                                            .path("chevron-down.svg")
                                            .size(rems(10. / 16.))
                                            .text_color(theme::faint()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(rems(6. / 16.))
                                    .child(
                                        svg()
                                            .path("command-search.svg")
                                            .size(rems(12. / 16.))
                                            .text_color(theme::faint()),
                                    )
                                    .child(
                                        svg()
                                            .path("square-plus.svg")
                                            .size(rems(12. / 16.))
                                            .text_color(theme::accent()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .px(rems(8. / 16.))
                            .pb(rems(10. / 16.))
                            .pt(rems(4. / 16.))
                            .min_h(px(260. * zoom))
                            .flex()
                            .flex_col()
                            .gap(rems(10. / 16.))
                            .child(body),
                    )
                    .child(
                        div()
                            .px(rems(10. / 16.))
                            .py(rems(8. / 16.))
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(rems(8. / 16.))
                            .child(
                                svg()
                                    .path("monitor.svg")
                                    .size(rems(12. / 16.))
                                    .text_color(theme::faint()),
                            )
                            .child(
                                svg()
                                    .path("settings.svg")
                                    .size(rems(12. / 16.))
                                    .text_color(theme::faint()),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_sidebar_settings_layout(
        &mut self,
        available_content_width: f32,
        horizontal_padding: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let zoom = self.settings(cx).app_zoom;
        let subtitle = self.sidebar_subtitle_text(cx);
        let header = PaneHeader::new(crate::i18n::text("ui.sidebar"), subtitle);
        let form = self.render_sidebar_settings_body(window, cx);
        let preview = self.render_sidebar_live_preview(cx);
        let titlebar_drag = self.render_settings_titlebar_drag_area(
            "settings-content-titlebar-drag",
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(rems(WORKSPACE_HEADER_HEIGHT / 16.))
                .debug_selector(|| "SETTINGS_TITLEBAR_DRAG".into()),
            cx,
        );
        if available_content_width < SIDEBAR_SETTINGS_SPLIT_MIN_WIDTH * zoom {
            let stacked = div()
                .flex()
                .flex_col()
                .gap_5()
                .child(header)
                .child(form)
                .child(preview)
                .into_any_element();
            return settings_content_column(
                titlebar_drag,
                Some(stacked),
                &self.settings_page.content_scroll,
                self.settings_page.content_scrollbar.clone(),
                zoom,
                horizontal_padding,
                SIDEBAR_SETTINGS_CONTENT_MAX_WIDTH,
            )
            .into_any_element();
        }
        div()
            .relative()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex_1()
            .flex()
            .flex_col()
            .children(titlebar_drag)
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h(px(0.))
                    .px(horizontal_padding)
                    .pt(rems(SETTINGS_CONTENT_TOP / 16.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(SIDEBAR_SETTINGS_CONTENT_MAX_WIDTH * zoom))
                            .min_h(px(0.))
                            .flex()
                            .flex_col()
                            .gap_5()
                            .child(header)
                            .child(
                                div()
                                    .min_h(px(0.))
                                    .flex_1()
                                    .flex()
                                    .items_start()
                                    .gap(px(28. * zoom))
                                    .child(
                                        div()
                                            .relative()
                                            .min_w(px(0.))
                                            .min_h(px(0.))
                                            .flex_1()
                                            .h_full()
                                            .child(
                                                div()
                                                    .id("settings-content-scroll")
                                                    .size_full()
                                                    .overflow_y_scroll()
                                                    .scrollbar_width(px(0.))
                                                    .track_scroll(
                                                        &self.settings_page.content_scroll,
                                                    )
                                                    .pb(rems(40. / 16.))
                                                    .child(form),
                                            )
                                            .child(self.settings_page.content_scrollbar.clone()),
                                    )
                                    .child(div().flex_none().pb(rems(20. / 16.)).child(preview)),
                            ),
                    ),
            )
            .into_any_element()
    }
}

fn render_preview_section_heading(
    key: &'static str,
    label: &'static str,
    count: Option<usize>,
) -> gpui::Div {
    div()
        .debug_selector(move || format!("SETTINGS_PREVIEW_SECTION:{key}"))
        .px(rems(4. / 16.))
        .pb(rems(2. / 16.))
        .flex()
        .items_center()
        .gap(rems(4. / 16.))
        .text_size(theme::text_caption())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::faint())
        .child(label)
        .children(count.map(|c| c.to_string()))
}

fn render_preview_attention(attention: AttentionState) -> Option<AnyElement> {
    let icon = |path, color| {
        svg()
            .path(path)
            .size(rems(10. / 16.))
            .flex_none()
            .text_color(color)
            .into_any_element()
    };
    let dot = |color| {
        div()
            .size(rems(6. / 16.))
            .rounded_full()
            .bg(color)
            .flex_none()
            .into_any_element()
    };
    match attention {
        AttentionState::Error => Some(icon("circle-alert.svg", theme::danger())),
        AttentionState::NeedsYou => Some(icon("hand.svg", theme::warning())),
        AttentionState::Interrupted => Some(icon("circle-pause.svg", theme::warning())),
        AttentionState::Working => Some(dot(theme::faint())),
        AttentionState::Unread => Some(dot(theme::accent())),
        AttentionState::Unavailable | AttentionState::None => None,
    }
}

fn render_preview_item(item: &SidebarPreviewRow, show_subtitle: bool) -> AnyElement {
    let id = item.id.clone();
    let pin_id = item.id.clone();
    let mark_id = item.id.clone();
    let title_id = item.id.clone();
    let row = div()
        .debug_selector(move || format!("SETTINGS_PREVIEW_ROW:{id}"))
        .px(rems(6. / 16.))
        .py(rems(4. / 16.))
        .rounded_sm()
        .flex()
        .items_center()
        .gap(rems(5. / 16.))
        .text_size(theme::text_meta())
        .text_color(if item.live {
            theme::text()
        } else {
            theme::faint()
        })
        .children(item.pinned.then(|| {
            div()
                .when(cfg!(test), |el| {
                    el.debug_selector(move || format!("SETTINGS_PREVIEW_PIN:{pin_id}"))
                })
                .flex()
                .flex_none()
                .child(
                    svg()
                        .path("pin.svg")
                        .size(rems(9. / 16.))
                        .flex_none()
                        .text_color(theme::faint()),
                )
        }))
        .child(
            div()
                .when(cfg!(test), |el| {
                    el.debug_selector(move || format!("SETTINGS_PREVIEW_MARK:{mark_id}"))
                })
                .flex()
                .flex_none()
                .child(item.icon.render(
                    rems(11. / 16.),
                    item.icon.color(theme::muted(), item.live),
                    item.live,
                )),
        )
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .when(cfg!(test), |el| {
                            el.debug_selector(move || format!("SETTINGS_PREVIEW_TITLE:{title_id}"))
                        })
                        .truncate()
                        .child(item.title.clone()),
                )
                .children(
                    show_subtitle
                        .then(|| item.subtitle.clone())
                        .flatten()
                        .map(|sub| {
                            let sub_id = item.id.clone();
                            div()
                                .when(cfg!(test), |el| {
                                    el.debug_selector(move || {
                                        format!("SETTINGS_PREVIEW_SUBTITLE:{sub_id}")
                                    })
                                })
                                .truncate()
                                .text_size(theme::text_caption())
                                .text_color(theme::faint())
                                .child(sub)
                        }),
                ),
        )
        .children(item.host_tag.as_ref().map(|tag| {
            let tag_id = item.id.clone();
            div()
                .when(cfg!(test), |el| {
                    el.debug_selector(move || format!("SETTINGS_PREVIEW_HOST_TAG:{tag_id}"))
                })
                .flex_none()
                .max_w(rems(56. / 16.))
                .px(rems(4. / 16.))
                .py(rems(1. / 16.))
                .rounded(rems(3. / 16.))
                .bg(theme::raised())
                .truncate()
                .text_size(theme::text_caption())
                .text_color(theme::faint())
                .child(tag.clone())
        }))
        .children(render_preview_attention(item.attention));
    if item.missions.is_empty() {
        return row.into_any_element();
    }
    div()
        .rounded_sm()
        .border_1()
        .border_color(theme::border())
        .flex()
        .flex_col()
        .child(row)
        .children(item.missions.iter().map(|m| {
            let mission_id = m.id.clone();
            div()
                .debug_selector(move || format!("SETTINGS_PREVIEW_ROW:{mission_id}"))
                .pl(rems(20. / 16.))
                .pr(rems(6. / 16.))
                .py(rems(3. / 16.))
                .flex()
                .items_center()
                .gap(rems(5. / 16.))
                .text_size(theme::text_caption())
                .text_color(if m.live {
                    theme::muted()
                } else {
                    theme::faint()
                })
                .child(ChatIcon::mission().render(
                    rems(10. / 16.),
                    theme::with_alpha(theme::text(), if m.live { 0.85 } else { 0.45 }),
                    m.live,
                ))
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(div().truncate().child(m.title.clone()))
                        .children(
                            show_subtitle
                                .then(|| m.subtitle.clone())
                                .flatten()
                                .map(|sub| {
                                    let sub_id = m.id.clone();
                                    div()
                                        .when(cfg!(test), |el| {
                                            el.debug_selector(move || {
                                                format!("SETTINGS_PREVIEW_SUBTITLE:{sub_id}")
                                            })
                                        })
                                        .truncate()
                                        .text_size(theme::text_caption())
                                        .text_color(theme::faint())
                                        .child(sub)
                                }),
                        ),
                )
                .children(render_preview_attention(m.attention))
        }))
        .into_any_element()
}

fn render_preview_list_section(
    key: &'static str,
    heading: &'static str,
    items: &[SidebarPreviewRow],
    limit: usize,
    show_count: bool,
    show_subtitle: bool,
) -> Option<gpui::Div> {
    if items.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap(rems(2. / 16.))
            .child(render_preview_section_heading(
                key,
                heading,
                show_count.then_some(items.len()),
            ))
            .children(
                items
                    .iter()
                    .take(limit)
                    .map(|item| render_preview_item(item, show_subtitle)),
            ),
    )
}

fn render_preview_role_group(role: &SidebarPreviewRoleGroup, show_subtitle: bool) -> gpui::Div {
    let key = role.key.clone();
    let avatar_key = role.key.clone();
    let chevron_key = role.key.clone();
    let count_key = role.key.clone();
    let count_label = crate::i18n::tn("count.chats", role.chat_count);
    let count_el = {
        #[cfg(test)]
        {
            let count_text_key = role.key.clone();
            let count_text = count_label.clone();
            div()
                .debug_selector(move || {
                    format!("SETTINGS_PREVIEW_ROLE_COUNT_TEXT:{count_text_key}:{count_text}")
                })
                .min_w(px(0.))
                .truncate()
                .child(count_label)
                .into_any_element()
        }
        #[cfg(not(test))]
        {
            count_label.into_any_element()
        }
    };
    div()
        .flex()
        .flex_col()
        .gap(rems(2. / 16.))
        .child(
            div()
                .when(cfg!(test), |el| {
                    el.debug_selector(move || format!("SETTINGS_PREVIEW_ROLE:{key}"))
                })
                .px(rems(6. / 16.))
                .py(rems(4. / 16.))
                .flex()
                .items_center()
                .gap(rems(5. / 16.))
                .child(
                    div()
                        .when(cfg!(test), |el| {
                            el.debug_selector(move || {
                                format!("SETTINGS_PREVIEW_ROLE_CHEVRON:{chevron_key}")
                            })
                        })
                        .flex_none()
                        .flex()
                        .child(
                            svg()
                                .path("chevron-down.svg")
                                .size(rems(11. / 16.))
                                .text_color(theme::muted()),
                        ),
                )
                .child(
                    div()
                        .when(cfg!(test), |el| {
                            el.debug_selector(move || {
                                format!("SETTINGS_PREVIEW_ROLE_AVATAR:{avatar_key}")
                            })
                        })
                        .flex_none()
                        .child(RoleAvatar::new(role.handle.clone(), 14.)),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .text_size(theme::text_meta())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text())
                                .child(role.label.clone()),
                        )
                        .child(
                            div()
                                .when(cfg!(test), |el| {
                                    el.debug_selector(move || {
                                        format!("SETTINGS_PREVIEW_ROLE_COUNT:{count_key}")
                                    })
                                })
                                .truncate()
                                .text_size(theme::text_caption())
                                .text_color(theme::faint())
                                .child(count_el),
                        ),
                ),
        )
        .child(
            div()
                .ml(rems(10. / 16.))
                .pl(rems(6. / 16.))
                .border_l_1()
                .border_color(theme::chrome_border())
                .flex()
                .flex_col()
                .gap(rems(2. / 16.))
                .children(
                    role.visible_rows
                        .iter()
                        .take(3)
                        .map(|i| render_preview_item(i, show_subtitle)),
                ),
        )
}

fn render_preview_pinned_section(
    items: &[SidebarPreviewRow],
    show_subtitle: bool,
) -> Option<gpui::Div> {
    if items.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap(rems(2. / 16.))
            .child(render_preview_section_heading(
                "pinned",
                crate::i18n::text("heading.pinned"),
                None,
            ))
            .children(
                items
                    .iter()
                    .take(4)
                    .map(|item| render_preview_item(item, show_subtitle)),
            ),
    )
}

fn render_preview_roles_section(
    roles: &[SidebarPreviewRoleGroup],
    show_subtitle: bool,
) -> Option<gpui::Div> {
    if roles.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap(rems(3. / 16.))
            .child(render_preview_section_heading(
                "roles",
                crate::i18n::text("heading.roles"),
                None,
            ))
            .children(
                roles
                    .iter()
                    .take(3)
                    .map(|role| render_preview_role_group(role, show_subtitle)),
            ),
    )
}

fn render_preview_data(data: &SidebarPreviewData) -> AnyElement {
    match data {
        SidebarPreviewData::Active {
            pinned,
            roles,
            sessions,
            missions,
        } => {
            if pinned.is_empty() && roles.is_empty() && sessions.is_empty() && missions.is_empty() {
                return div()
                    .px(rems(6. / 16.))
                    .py(rems(4. / 16.))
                    .text_size(theme::text_meta())
                    .text_color(theme::faint())
                    .child(crate::i18n::text("ui.nothing_active"))
                    .into_any_element();
            }
            div()
                .flex()
                .flex_col()
                .gap(rems(8. / 16.))
                .children(render_preview_pinned_section(pinned, true))
                .children(render_preview_roles_section(roles, true))
                .children(render_preview_list_section(
                    "sessions",
                    crate::i18n::text("heading.sessions"),
                    sessions,
                    4,
                    true,
                    true,
                ))
                .children(render_preview_list_section(
                    "missions",
                    crate::i18n::text("heading.missions"),
                    missions,
                    3,
                    true,
                    true,
                ))
                .into_any_element()
        }
        SidebarPreviewData::AllHosts {
            pinned,
            online_hosts,
            unavailable_hosts,
        } => {
            let all_idle =
                pinned.is_empty() && online_hosts.iter().all(|host| host.rows.is_empty());
            let online_count = online_hosts.len();
            div()
                .flex()
                .flex_col()
                .gap(rems(6. / 16.))
                .children(render_preview_pinned_section(pinned, true))
                .children(online_hosts.iter().map(|host| {
                    let key = host.key.clone();
                    let dot_color = match host.quality {
                        LinkQuality::Good => theme::accent(),
                        LinkQuality::Slow => theme::warning(),
                        LinkQuality::Poor => theme::danger(),
                    };
                    let count = host.rows.len();
                    div()
                        .flex()
                        .flex_col()
                        .gap(rems(2. / 16.))
                        .child(
                            div()
                                .when(cfg!(test), |el| {
                                    el.debug_selector(move || {
                                        format!("SETTINGS_PREVIEW_HOST:{key}")
                                    })
                                })
                                .px(rems(4. / 16.))
                                .py(rems(2. / 16.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(rems(4. / 16.))
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .flex_1()
                                        .flex()
                                        .items_center()
                                        .gap(rems(4. / 16.))
                                        .child(
                                            svg()
                                                .path(host.icon)
                                                .size(rems(11. / 16.))
                                                .flex_none()
                                                .text_color(theme::muted()),
                                        )
                                        .child(
                                            div()
                                                .min_w(px(0.))
                                                .flex_shrink(1.)
                                                .truncate()
                                                .text_size(theme::text_meta())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme::text())
                                                .child(host.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .when(cfg!(test), |el| {
                                                    let key = host.key.clone();
                                                    el.debug_selector(move || {
                                                        format!("SETTINGS_PREVIEW_HOST_DOT:{key}")
                                                    })
                                                })
                                                .flex_none()
                                                .size(rems(5.5 / 16.))
                                                .rounded_full()
                                                .bg(dot_color),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_size(theme::text_meta())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme::faint())
                                                .child(count.to_string()),
                                        )
                                        .child(
                                            svg()
                                                .path(if count == 0 {
                                                    "chevron-right.svg"
                                                } else {
                                                    "chevron-down.svg"
                                                })
                                                .size(rems(9. / 16.))
                                                .flex_none()
                                                .text_color(theme::faint()),
                                        ),
                                ),
                        )
                        .children(
                            host.rows
                                .iter()
                                .take(3)
                                .map(|item| render_preview_item(item, true)),
                        )
                }))
                .when(!unavailable_hosts.is_empty(), |el| {
                    el.child(div().my(rems(2. / 16.)).h(px(1.)).bg(theme::border()))
                        .children(unavailable_hosts.iter().map(|host| {
                            let key = host.key.clone();
                            div()
                                .when(cfg!(test), |el| {
                                    el.debug_selector(move || {
                                        format!("SETTINGS_PREVIEW_HOST_OFFLINE:{key}")
                                    })
                                })
                                .px(rems(4. / 16.))
                                .py(rems(2. / 16.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(rems(4. / 16.))
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .flex_1()
                                        .flex()
                                        .items_center()
                                        .gap(rems(4. / 16.))
                                        .child(
                                            svg()
                                                .path(host.icon)
                                                .size(rems(11. / 16.))
                                                .flex_none()
                                                .text_color(theme::faint()),
                                        )
                                        .child(
                                            div()
                                                .min_w(px(0.))
                                                .flex_shrink(1.)
                                                .truncate()
                                                .text_size(theme::text_meta())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme::faint())
                                                .child(host.name.clone()),
                                        )
                                        .when(host.is_offline, |el| {
                                            let key = host.key.clone();
                                            el.child(
                                                div()
                                                    .when(cfg!(test), |el| {
                                                        el.debug_selector(move || {
                                                            format!(
                                                                "SETTINGS_PREVIEW_HOST_DOT:{key}"
                                                            )
                                                        })
                                                    })
                                                    .flex_none()
                                                    .size(rems(5.5 / 16.))
                                                    .rounded_full()
                                                    .bg(theme::faint()),
                                            )
                                        })
                                        .child(
                                            svg()
                                                .path("chevron-right.svg")
                                                .size(rems(9. / 16.))
                                                .flex_none()
                                                .text_color(theme::faint()),
                                        ),
                                )
                                .children(host.status_label.as_ref().map(|label| {
                                    div()
                                        .flex_none()
                                        .text_size(theme::text_caption())
                                        .text_color(theme::faint())
                                        .child(label.clone())
                                }))
                        }))
                })
                .when(all_idle, |el| {
                    el.child(
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .px(rems(6. / 16.))
                            .py(rems(6. / 16.))
                            .text_center()
                            .text_size(theme::text_caption())
                            .text_color(theme::faint())
                            .child(crate::i18n::tn("all_hosts.all_idle", online_count)),
                    )
                })
                .into_any_element()
        }
        SidebarPreviewData::Projects {
            pinned,
            projects,
            recents,
        } => div()
            .flex()
            .flex_col()
            .gap(rems(8. / 16.))
            .children(render_preview_pinned_section(pinned, false))
            .children((!projects.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap(rems(3. / 16.))
                    .child(render_preview_section_heading(
                        "projects",
                        crate::i18n::text("heading.projects"),
                        None,
                    ))
                    .children(projects.iter().take(3).map(
                        |(project_node_id, project, children)| {
                            let pid = project_node_id.clone();
                            div()
                                .flex()
                                .flex_col()
                                .gap(rems(2. / 16.))
                                .child(
                                    div()
                                        .when(cfg!(test), |el| {
                                            el.debug_selector(move || {
                                                format!("SETTINGS_PREVIEW_PROJECT:{pid}")
                                            })
                                        })
                                        .px(rems(6. / 16.))
                                        .py(rems(3. / 16.))
                                        .flex()
                                        .items_center()
                                        .gap(rems(5. / 16.))
                                        .text_size(theme::text_meta())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::muted())
                                        .child(
                                            svg()
                                                .path("folder-open.svg")
                                                .size(rems(11. / 16.))
                                                .flex_none()
                                                .text_color(theme::muted()),
                                        )
                                        .child(project.clone()),
                                )
                                .children((!children.is_empty()).then(|| {
                                    div()
                                        .ml(rems(10. / 16.))
                                        .pl(rems(6. / 16.))
                                        .border_l_1()
                                        .border_color(theme::chrome_border())
                                        .flex()
                                        .flex_col()
                                        .gap(rems(2. / 16.))
                                        .children(
                                            children
                                                .iter()
                                                .take(3)
                                                .map(|i| render_preview_item(i, false)),
                                        )
                                }))
                        },
                    ))
            }))
            .children(render_preview_list_section(
                "recents",
                crate::i18n::text("heading.recents"),
                recents,
                3,
                false,
                false,
            ))
            .into_any_element(),
    }
}
