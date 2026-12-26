//! All Hosts multi-host sidebar projection and rendering (#1665).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::{
    div, prelude::*, px, rems, svg, AnyElement, App, Context, FontWeight, MouseButton, SharedString,
};
use runner_app::ui::agent_status::StatusRollup;
use runner_app::ui::{IconButton, IconButtonSize};
use runner_core::companion::{MissionState, Overview, SidebarNodeKind, Status};
use runner_core::protocol::model::Runtime;
use runner_core::protocol::project::ProjectRow;
use runner_core::protocol::status::{AgentStatus, Lifecycle};
use runner_core::remote::Computer;

use super::elements::{
    sidebar_row_label, sidebar_row_shell, sidebar_row_trailing_slot, tab_shortcut_pill,
};
use super::location::{
    resolve_row_location_with_resolver, LocationMode, PaneLocationInput, RowLocation,
};
use super::rows_render::GroupHead;
use super::*;
use crate::app_settings::{PresetKind, SidebarView};
use crate::surfaces::front_page::model::{reconcile_tab, MissionFields};
use crate::surfaces::remote_client::computer_glyph;
use crate::surfaces::remote_client::model::{agent_status, ClientState, Connection, LinkQuality};
use crate::surfaces::remote_client::RemoteItem;
use crate::surfaces::sidebar::logic::{
    AttentionState, DropKind, SidebarActivationTarget, SidebarShortcutRow, VisibleSidebarRow,
};

pub(crate) const LOCAL_HOST_COLLAPSE_KEY: &str = "__this_computer__";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RemoteAllHostsDrop {
    ReorderPinned {
        computer_id: String,
        dragged_id: String,
        target_index: usize,
        visible_pinned: Vec<String>,
        unlink_mission_id: Option<String>,
        needs_pin: bool,
    },
    Link {
        computer_id: String,
        mission_node_id: String,
        tab_node_id: String,
        chats: Vec<(String, String)>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AllHostsKey {
    Local,
    Remote(String),
}

impl AllHostsKey {
    pub(crate) fn collapse_key(&self) -> String {
        match self {
            Self::Local => LOCAL_HOST_COLLAPSE_KEY.to_owned(),
            Self::Remote(id) => id.clone(),
        }
    }

    pub(crate) fn row_key(&self, node_id: &str) -> String {
        match self {
            Self::Local => format!("local:{node_id}"),
            Self::Remote(id) => format!("remote:{id}:{node_id}"),
        }
    }

    pub(crate) fn link_collapse_key(&self, head_id: &str) -> String {
        match self {
            Self::Local => head_id.to_owned(),
            Self::Remote(id) => format!("remote:{id}:{head_id}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnavailableHostState {
    Connecting,
    Reconnecting,
    Offline,
    PairAgain,
}

impl UnavailableHostState {
    fn sort_rank(self) -> u8 {
        match self {
            Self::Connecting => 0,
            Self::Reconnecting => 1,
            Self::Offline => 2,
            Self::PairAgain => 3,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Connecting => crate::i18n::text("all_hosts.status_connecting"),
            Self::Reconnecting => crate::i18n::text("all_hosts.status_reconnecting"),
            Self::Offline => crate::i18n::text("client.offline"),
            Self::PairAgain => crate::i18n::text("client.pair_again"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostAvailability {
    Online(LinkQuality),
    Unavailable(UnavailableHostState),
}

impl HostAvailability {
    pub(crate) fn is_online(self) -> bool {
        matches!(self, Self::Online(_))
    }

    pub(crate) fn quality(self) -> LinkQuality {
        match self {
            Self::Online(quality) => quality,
            Self::Unavailable(_) => LinkQuality::Good,
        }
    }
}

#[derive(Clone)]
pub(crate) struct AllHostsRow {
    pub(crate) host: AllHostsKey,
    pub(crate) host_name: String,
    pub(crate) row_key: String,
    pub(super) source: SidebarRow,
    pub(crate) rollup: StatusRollup,
    pub(crate) location: RowLocation,
    pub(crate) is_shell_tab: bool,
    pub(crate) is_mission: bool,
    pub(crate) project_id: Option<String>,
}

impl AllHostsRow {
    pub(crate) fn title_and_icon(
        &self,
        live_title: impl Fn(&str) -> Option<String>,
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
                    super::menus::sidebar_tab_icon(pane_count, single_identity, false),
                )
            }
            SidebarRow::Mission { summary, .. } => {
                (summary.mission.title.clone(), ChatIcon::mission())
            }
        }
    }

    pub(crate) fn effective_attention(&self) -> AttentionState {
        self.source
            .attention()
            .max(super::rows::status_attention(self.rollup.priority_value()))
    }

    pub(crate) fn shortcut_row(&self) -> SidebarShortcutRow {
        let target = match (&self.host, &self.source) {
            (
                AllHostsKey::Local,
                SidebarRow::Tab {
                    node,
                    layout,
                    members,
                    ..
                },
            ) => {
                let mut session_id = super::elements::sidebar_tab_target(layout, members)
                    .map(|target| target.session_id.clone())
                    .unwrap_or_default();
                if let Some(target) = self.rollup.target() {
                    session_id = target.to_owned();
                }
                SidebarActivationTarget::Tab {
                    tab_id: node.id.clone(),
                    session_id,
                }
            }
            (AllHostsKey::Local, SidebarRow::Mission { summary, .. }) => {
                SidebarActivationTarget::Mission {
                    mission_id: summary.mission.id.clone(),
                    project_id: self.project_id.clone(),
                }
            }
            (
                AllHostsKey::Remote(computer_id),
                SidebarRow::Tab {
                    node,
                    layout,
                    members,
                    ..
                },
            ) => {
                let mut session_id = super::elements::sidebar_tab_target(layout, members)
                    .map(|target| target.session_id.clone())
                    .unwrap_or_default();
                if let Some(target) = self.rollup.target() {
                    session_id = target.to_owned();
                }
                SidebarActivationTarget::RemoteTab {
                    computer_id: computer_id.clone(),
                    tab_id: node.id.clone(),
                    session_id,
                }
            }
            (AllHostsKey::Remote(computer_id), SidebarRow::Mission { summary, .. }) => {
                SidebarActivationTarget::RemoteMission {
                    computer_id: computer_id.clone(),
                    mission_id: summary.mission.id.clone(),
                }
            }
        };
        SidebarShortcutRow {
            node_id: self.row_key.clone(),
            target,
        }
    }
}

#[derive(Clone)]
pub(crate) struct AllHostsGroupItem {
    pub(crate) head: AllHostsRow,
    pub(crate) missions: Vec<AllHostsRow>,
}

#[derive(Clone)]
pub(crate) struct AllHostsSection {
    pub(crate) key: AllHostsKey,
    pub(crate) name: String,
    pub(crate) icon: &'static str,
    pub(crate) computer: Option<Computer>,
    pub(crate) availability: HostAvailability,
    pub(crate) items: Vec<AllHostsGroupItem>,
    pub(crate) urgent_rollup: Option<AttentionState>,
}

pub(crate) struct AllHostsProjection {
    pub(crate) pinned: Vec<AllHostsGroupItem>,
    pub(crate) online_hosts: Vec<AllHostsSection>,
    pub(crate) unavailable_hosts: Vec<AllHostsSection>,
}

impl AllHostsProjection {
    pub(crate) fn all_online_idle(&self) -> bool {
        self.pinned.is_empty() && self.online_hosts.iter().all(|host| host.items.is_empty())
    }
}

pub(crate) fn local_host_label_and_icon() -> (String, &'static str) {
    #[cfg(target_os = "macos")]
    {
        (
            crate::i18n::text("all_hosts.this_mac").to_owned(),
            "laptop.svg",
        )
    }
    #[cfg(target_os = "windows")]
    {
        (
            crate::i18n::text("all_hosts.this_pc").to_owned(),
            "monitor.svg",
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        (
            crate::i18n::text("client.this_computer").to_owned(),
            "monitor.svg",
        )
    }
}

pub(crate) fn classify_remote_host(
    computer: &Computer,
    clients: &ClientState,
    signed_in: bool,
) -> HostAvailability {
    let conn = clients.tracked_connection(&computer.id);
    if conn == Some(Connection::Revoked) || clients.changed_identities.contains(&computer.id) {
        return HostAvailability::Unavailable(UnavailableHostState::PairAgain);
    }
    if conn == Some(Connection::Connected) && clients.overviews.contains_key(&computer.id) {
        return HostAvailability::Online(clients.link_quality(&computer.id));
    }
    match conn {
        Some(Connection::Opening) => {
            HostAvailability::Unavailable(UnavailableHostState::Connecting)
        }
        Some(Connection::Connected) => {
            HostAvailability::Unavailable(UnavailableHostState::Connecting)
        }
        Some(Connection::Reconnecting) => {
            HostAvailability::Unavailable(UnavailableHostState::Reconnecting)
        }
        Some(Connection::Offline | Connection::Unreachable | Connection::Paused) => {
            HostAvailability::Unavailable(UnavailableHostState::Offline)
        }
        None if (signed_in && computer.online)
            || computer.lan_endpoint.is_some()
            || computer.tailscale_endpoint.is_some() =>
        {
            HostAvailability::Unavailable(UnavailableHostState::Connecting)
        }
        _ => HostAvailability::Unavailable(UnavailableHostState::Offline),
    }
}

pub(crate) fn dot_color_for_quality(quality: LinkQuality) -> gpui::Hsla {
    match quality {
        LinkQuality::Good => theme::accent(),
        LinkQuality::Slow => theme::warning(),
        LinkQuality::Poor => theme::danger(),
    }
}

fn urgent_rollup_for_items(items: &[AllHostsGroupItem]) -> Option<AttentionState> {
    let mut urgent: Option<AttentionState> = None;
    for item in items {
        for row in std::iter::once(&item.head).chain(item.missions.iter()) {
            let state = row.effective_attention();
            match state {
                AttentionState::Error => return Some(AttentionState::Error),
                AttentionState::NeedsYou => urgent = Some(AttentionState::NeedsYou),
                _ => {}
            }
        }
    }
    urgent
}

fn sort_all_hosts_rows(rows: &mut [AllHostsRow]) {
    rows.sort_by_cached_key(|row| {
        let node = row.source.node();
        (
            row.is_shell_tab,
            row.is_mission,
            node.created_at
                .as_deref()
                .and_then(|created| chrono::DateTime::parse_from_rfc3339(created).ok()),
            node.position,
            node.id.clone(),
        )
    });
}

fn group_host_rows(rows: Vec<AllHostsRow>) -> Vec<AllHostsGroupItem> {
    let groups = super::link::LinkGroups::of_rows(rows.iter().map(|row| &row.source));
    let by_id: HashMap<&str, &AllHostsRow> = rows
        .iter()
        .map(|row| (row.source.node().id.as_str(), row))
        .collect();
    rows.iter()
        .filter(|row| groups.head(&row.source.node().id).is_none())
        .map(|head| {
            let missions = groups
                .missions(&head.source.node().id)
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).copied().cloned())
                .collect();
            AllHostsGroupItem {
                head: head.clone(),
                missions,
            }
        })
        .collect()
}

fn partition_host_candidates(
    candidates: Vec<(bool, AllHostsRow)>,
    pinned_section: bool,
) -> (Vec<AllHostsGroupItem>, Vec<AllHostsGroupItem>) {
    let groups = super::link::LinkGroups::of_rows(candidates.iter().map(|(_, row)| &row.source));
    let mut pinned_ids = HashSet::new();
    if pinned_section {
        for (_, row) in &candidates {
            if row.source.node().pinned_position.is_some() {
                let id = row.source.node().id.as_str();
                let head = groups.head(id).unwrap_or(id);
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
    let mut shown: HashSet<String> = candidates
        .iter()
        .filter(|(matched, row)| *matched && !pinned_ids.contains(&row.source.node().id))
        .map(|(_, row)| row.source.node().id.clone())
        .collect();
    let heads: Vec<String> = shown
        .iter()
        .filter_map(|id| groups.head(id).map(str::to_owned))
        .filter(|head| !pinned_ids.contains(head))
        .collect();
    shown.extend(heads);
    for (_, row) in &candidates {
        let id = &row.source.node().id;
        if !pinned_ids.contains(id) && groups.head(id).is_some_and(|head| shown.contains(head)) {
            shown.insert(id.clone());
        }
    }
    let mut pinned_rows = Vec::new();
    let mut section_rows = Vec::new();
    for (_, row) in candidates {
        let id = &row.source.node().id;
        if pinned_ids.contains(id) {
            pinned_rows.push(row);
        } else if shown.contains(id) {
            section_rows.push(row);
        }
    }
    pinned_rows.sort_by_cached_key(|row| {
        let node = row.source.node();
        (
            node.pinned_position.unwrap_or(i64::MAX),
            node.position,
            node.id.clone(),
        )
    });
    sort_all_hosts_rows(&mut section_rows);
    (group_host_rows(pinned_rows), group_host_rows(section_rows))
}

fn session_status_for_local(session: &SessionDisplay, status: Option<&AgentStatus>) -> AgentStatus {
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

#[derive(Clone, Default)]
pub(crate) struct ActiveRemoteHostSnapshot {
    pub(crate) computer_id: String,
    pub(crate) archiving_sessions: HashSet<String>,
    pub(crate) archiving_missions: HashSet<String>,
    pub(crate) layouts: HashMap<String, PaneLayout>,
    pub(crate) project_paths: HashMap<String, Option<String>>,
    pub(crate) live_titles: HashMap<String, String>,
}

#[derive(Clone, Default)]
pub(crate) struct AllHostsWindowSnapshot {
    pub(crate) active_remote: Option<ActiveRemoteHostSnapshot>,
    pub(crate) local_live_titles: HashMap<String, String>,
}

impl AllHostsWindowSnapshot {
    pub(crate) fn local_live_title(&self, session_id: &str) -> Option<String> {
        self.local_live_titles.get(session_id).cloned()
    }

    pub(crate) fn active_remote_for(&self, computer_id: &str) -> Option<&ActiveRemoteHostSnapshot> {
        self.active_remote
            .as_ref()
            .filter(|remote| remote.computer_id == computer_id)
    }

    pub(crate) fn live_title_for_host(
        &self,
        host: &AllHostsKey,
        session_id: &str,
    ) -> Option<String> {
        match host {
            AllHostsKey::Local => self.local_live_title(session_id),
            AllHostsKey::Remote(computer_id) => self
                .active_remote_for(computer_id)
                .and_then(|remote| remote.live_titles.get(session_id))
                .cloned(),
        }
    }
}

#[derive(Default)]
struct AllHostsSelection {
    local_active_tab_id: Option<String>,
    local_active_mission_id: Option<String>,
    remote_computer_id: Option<String>,
    remote_active_item: Option<RemoteItem>,
}

impl AllHostsSelection {
    fn from_root(shell: &NativeRoot) -> Self {
        if shell.remote_client.is_active() {
            Self {
                local_active_tab_id: None,
                local_active_mission_id: None,
                remote_computer_id: shell.remote_client.computer_id().map(str::to_owned),
                remote_active_item: shell.remote_client.active_item().cloned(),
            }
        } else {
            Self {
                local_active_tab_id: matches!(shell.route, AppRoute::Chat)
                    .then(|| shell.tabs.active_tab_id().map(str::to_owned))
                    .flatten(),
                local_active_mission_id: match &shell.route {
                    AppRoute::Mission(id) => Some(id.clone()),
                    _ => None,
                },
                remote_computer_id: None,
                remote_active_item: None,
            }
        }
    }

    fn matches(&self, row: &AllHostsRow) -> bool {
        match (&row.host, &row.source) {
            (AllHostsKey::Local, SidebarRow::Tab { node, .. }) => {
                self.local_active_tab_id.as_deref() == Some(node.id.as_str())
            }
            (AllHostsKey::Local, SidebarRow::Mission { summary, .. }) => {
                self.local_active_mission_id.as_deref() == Some(summary.mission.id.as_str())
            }
            (AllHostsKey::Remote(computer_id), SidebarRow::Tab { node, .. }) => {
                self.remote_computer_id.as_deref() == Some(computer_id.as_str())
                    && matches!(
                        self.remote_active_item.as_ref(),
                        Some(RemoteItem::Tab(id)) if id == &node.id
                    )
            }
            (AllHostsKey::Remote(computer_id), SidebarRow::Mission { summary, .. }) => {
                self.remote_computer_id.as_deref() == Some(computer_id.as_str())
                    && matches!(
                        self.remote_active_item.as_ref(),
                        Some(RemoteItem::Mission(id)) if id == &summary.mission.id
                    )
            }
        }
    }
}

struct AllHostsRenderCtx<'a> {
    snapshot: &'a AllHostsWindowSnapshot,
    selection: &'a AllHostsSelection,
    index: &'a SidebarProjectionIndex,
}

impl Sidebar {
    #[cfg(test)]
    pub(crate) fn resolved_all_hosts_projection_for_tabs(
        &self,
        tabs: &TabSet,
        view: &SidebarView,
        cx: &App,
    ) -> AllHostsProjection {
        let index = self.projection_index(cx);
        self.build_all_hosts_projection_with_index(tabs, view, None, |_| None, &index, cx)
    }

    pub(super) fn build_all_hosts_projection_with_index(
        &self,
        tabs: &TabSet,
        view: &SidebarView,
        active_remote_info: Option<&ActiveRemoteHostSnapshot>,
        live_title: impl Fn(&str) -> Option<String>,
        local_index: &SidebarProjectionIndex,
        cx: &App,
    ) -> AllHostsProjection {
        #[cfg(test)]
        super::projection_index::metrics::record_all_hosts_projection_build();
        let store = self.app_store.read(cx);
        let clients = store.remote_clients.read(cx);
        let signed_in = store.remote_signed_in() || clients.is_signed_in();

        let (local_name, local_icon) = local_host_label_and_icon();
        let local_candidates = self.build_local_all_hosts_candidates(
            tabs,
            &local_name,
            view,
            local_index,
            live_title,
            cx,
        );
        let (mut all_pinned, local_items) =
            partition_host_candidates(local_candidates, view.pinned_section);
        let local_urgent = urgent_rollup_for_items(&local_items);
        let mut online_hosts = vec![AllHostsSection {
            key: AllHostsKey::Local,
            name: local_name,
            icon: local_icon,
            computer: None,
            availability: HostAvailability::Online(LinkQuality::Good),
            items: local_items,
            urgent_rollup: local_urgent,
        }];
        let mut unavailable_hosts = Vec::new();

        for computer in clients.all_hosts_sidebar_computers() {
            if !view.hosts.includes(&computer.id) {
                continue;
            }
            let availability = classify_remote_host(computer, clients, signed_in);
            let icon = computer_glyph(computer);
            match availability {
                HostAvailability::Online(quality) => {
                    let Some(overview) = clients.overviews.get(&computer.id) else {
                        unavailable_hosts.push(AllHostsSection {
                            key: AllHostsKey::Remote(computer.id.clone()),
                            name: computer.name.clone(),
                            icon,
                            computer: Some(computer.clone()),
                            availability: HostAvailability::Unavailable(
                                UnavailableHostState::Connecting,
                            ),
                            items: Vec::new(),
                            urgent_rollup: None,
                        });
                        continue;
                    };
                    let active_for_host =
                        active_remote_info.filter(|remote| remote.computer_id == computer.id);
                    let candidates = self.build_remote_all_hosts_candidates(
                        computer,
                        overview,
                        clients,
                        view,
                        active_for_host,
                        cx,
                    );
                    let (pinned, items) =
                        partition_host_candidates(candidates, view.pinned_section);
                    all_pinned.extend(pinned);
                    let urgent = urgent_rollup_for_items(&items);
                    online_hosts.push(AllHostsSection {
                        key: AllHostsKey::Remote(computer.id.clone()),
                        name: computer.name.clone(),
                        icon,
                        computer: Some(computer.clone()),
                        availability: HostAvailability::Online(quality),
                        items,
                        urgent_rollup: urgent,
                    });
                }
                HostAvailability::Unavailable(state) => {
                    unavailable_hosts.push(AllHostsSection {
                        key: AllHostsKey::Remote(computer.id.clone()),
                        name: computer.name.clone(),
                        icon,
                        computer: Some(computer.clone()),
                        availability: HostAvailability::Unavailable(state),
                        items: Vec::new(),
                        urgent_rollup: None,
                    });
                }
            }
        }

        unavailable_hosts.sort_by(|a, b| {
            let rank = |avail: HostAvailability| match avail {
                HostAvailability::Unavailable(state) => state.sort_rank(),
                HostAvailability::Online(_) => u8::MAX,
            };
            rank(a.availability)
                .cmp(&rank(b.availability))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.key.collapse_key().cmp(&b.key.collapse_key()))
        });

        AllHostsProjection {
            pinned: all_pinned,
            online_hosts,
            unavailable_hosts,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_local_all_hosts_candidates(
        &self,
        tabs: &TabSet,
        local_name: &str,
        view: &SidebarView,
        index: &SidebarProjectionIndex,
        live_title: impl Fn(&str) -> Option<String>,
        cx: &App,
    ) -> Vec<(bool, AllHostsRow)> {
        let store = self.app_store.read(cx);
        let all_rows = self.resolved_sidebar_rows_for_tabs(tabs, cx);
        let mission_members: HashSet<&str> = store
            .missions
            .iter()
            .flat_map(|summary| summary.session_statuses.iter().map(|(id, _)| id.as_str()))
            .collect();
        let mut candidates = Vec::new();
        for source in all_rows {
            let (
                rollup,
                live,
                archiving,
                mandatory,
                is_shell_tab,
                is_mission,
                location,
                project_id,
            ) = match &source {
                SidebarRow::Tab { node, members, .. } => {
                    let filtered: Vec<&SessionDisplay> = members
                        .iter()
                        .filter(|s| {
                            s.archived_at.is_none()
                                && !mission_members.contains(s.session_id.as_str())
                        })
                        .collect();
                    if filtered.is_empty() {
                        continue;
                    }
                    let mandatory = self.tab_has_mandatory_attention(filtered.iter().copied(), cx);
                    #[cfg(test)]
                    super::projection_index::metrics::record_tab_status_scan();
                    let is_shell = |s: &SessionDisplay| {
                        Runtime::parse(&s.identity.runtime).is_some_and(Runtime::is_shell)
                    };
                    let all_shells = filtered.iter().all(|s| is_shell(s));
                    let entries = filtered
                        .iter()
                        .filter_map(|session| {
                            let mut status = session_status_for_local(
                                session,
                                store.session_statuses.get(&session.session_id),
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
                    let archiving = filtered
                        .iter()
                        .any(|s| self.archiving_sessions.contains(&s.session_id));
                    let live = filtered.iter().any(|s| s.status == SessionStatus::Running);
                    let location =
                        self.tab_location_with_live_title_in(node, members, &live_title, index, cx);
                    let project_id = index.node_project_id(node).map(str::to_owned);
                    (
                        StatusRollup { entries },
                        live,
                        archiving,
                        mandatory,
                        all_shells,
                        false,
                        location,
                        project_id,
                    )
                }
                SidebarRow::Mission { node, summary, .. } => {
                    if summary.mission.archived_at.is_some() {
                        continue;
                    }
                    let rollup = self.mission_status_rollup(summary);
                    let live = summary.mission.running && summary.any_session_live;
                    let archiving = self.archiving_missions.contains(&summary.mission.id);
                    let location = self.mission_location_in(node, summary, None, index, cx);
                    let project_id = index
                        .node_project_id(node)
                        .map(str::to_owned)
                        .or_else(|| summary.mission.project_id.clone());
                    (
                        rollup, live, archiving, false, false, true, location, project_id,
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
            let row_key = AllHostsKey::Local.row_key(&source.node().id);
            candidates.push((
                matched,
                AllHostsRow {
                    host: AllHostsKey::Local,
                    host_name: local_name.to_owned(),
                    row_key,
                    source,
                    rollup,
                    location,
                    is_shell_tab,
                    is_mission,
                    project_id,
                },
            ));
        }
        candidates
    }

    #[allow(clippy::too_many_arguments)]
    fn build_remote_all_hosts_candidates(
        &self,
        computer: &Computer,
        overview: &Overview,
        clients: &ClientState,
        view: &SidebarView,
        active_remote: Option<&ActiveRemoteHostSnapshot>,
        cx: &App,
    ) -> Vec<(bool, AllHostsRow)> {
        let store = self.app_store.read(cx);
        let empty_set = HashSet::new();
        let archiving_sessions = active_remote.map_or(&empty_set, |r| &r.archiving_sessions);
        let archiving_missions = active_remote.map_or(&empty_set, |r| &r.archiving_missions);
        let active_layouts = active_remote.map(|r| &r.layouts);
        let project_paths = active_remote.map(|r| &r.project_paths);

        let layouts: HashMap<String, PaneLayout> = overview
            .tabs
            .iter()
            .map(|tab| {
                let layout = active_layouts
                    .and_then(|l| l.get(&tab.id).cloned())
                    .unwrap_or_else(|| reconcile_tab(tab, None, None));
                (tab.id.clone(), layout)
            })
            .collect();

        let pinned_sessions: HashSet<String> = overview
            .tabs
            .iter()
            .filter(|tab| tab.pinned)
            .filter_map(|tab| layouts.get(&tab.id))
            .flat_map(|layout| layout.session_ids())
            .collect();

        let sessions: HashMap<String, SessionDisplay> = overview
            .sessions
            .iter()
            .map(|(id, session)| {
                (
                    id.clone(),
                    SessionDisplay::remote(id, session, pinned_sessions.contains(id), false, true),
                )
            })
            .collect();

        let projects_by_id: HashMap<&str, ProjectRow> = overview
            .projects
            .iter()
            .map(|project| {
                let cwd = project_paths
                    .and_then(|paths| paths.get(&project.id))
                    .cloned()
                    .flatten();
                (
                    project.id.as_str(),
                    ProjectRow {
                        id: project.id.clone(),
                        name: project.name.clone(),
                        cwd,
                        position: 0,
                        created_at: String::new(),
                    },
                )
            })
            .collect();

        #[cfg(test)]
        if overview.sidebar.is_some() {
            super::projection_index::metrics::record_remote_sidebar_nodes_copy();
        }
        let raw_nodes = crate::surfaces::remote_client::sidebar_nodes(overview);
        #[cfg(test)]
        super::projection_index::metrics::record_lookup_visits(raw_nodes.len());
        let project_nodes: HashMap<&str, &str> = raw_nodes
            .iter()
            .filter(|node| node.kind.effective() == SidebarNodeKind::Project)
            .map(|node| (node.id.as_str(), node.id.as_str()))
            .collect();

        let missions_by_id: HashMap<&str, &runner_core::companion::Mission> = overview
            .missions
            .iter()
            .map(|m| (m.id.as_str(), m))
            .collect();
        let mission_members: HashSet<&str> = overview
            .missions
            .iter()
            .flat_map(|m| m.members.iter().map(|member| member.session.as_str()))
            .collect();

        let host_key = AllHostsKey::Remote(computer.id.clone());
        let mut candidates = Vec::new();

        for raw_node in &raw_nodes {
            let kind = raw_node.kind.effective();
            if kind == SidebarNodeKind::Project {
                continue;
            }
            let node = NodeRow::from(raw_node.clone());
            let parent_project_id = node
                .parent_id
                .as_deref()
                .and_then(|pid| project_nodes.get(pid).copied());

            match kind {
                SidebarNodeKind::Tab => {
                    let Some(layout) = layouts.get(&node.id).cloned() else {
                        continue;
                    };
                    let members: Vec<SessionDisplay> = layout
                        .session_ids()
                        .iter()
                        .filter_map(|id| sessions.get(id).cloned())
                        .filter(|s| {
                            s.archived_at.is_none()
                                && !mission_members.contains(s.session_id.as_str())
                        })
                        .collect();
                    if members.is_empty() {
                        continue;
                    }
                    let is_shell = |s: &SessionDisplay| {
                        Runtime::parse(&s.identity.runtime).is_some_and(Runtime::is_shell)
                    };
                    let all_shells = members.iter().all(is_shell);
                    #[cfg(test)]
                    super::projection_index::metrics::record_tab_status_scan();
                    let mut mandatory = false;
                    let entries: Vec<(String, AgentStatus)> = members
                        .iter()
                        .filter_map(|member| {
                            let mut status = overview
                                .sessions
                                .get(&member.session_id)
                                .map(|s| agent_status(&s.status))
                                .unwrap_or(AgentStatus {
                                    lifecycle: Lifecycle::Running,
                                    ..Default::default()
                                });
                            match member.status {
                                SessionStatus::Running => {}
                                SessionStatus::Stopped => status.lifecycle = Lifecycle::Stopped,
                                SessionStatus::Crashed => status.lifecycle = Lifecycle::Error,
                            }
                            if super::rows::status_has_mandatory_attention(member, &status) {
                                mandatory = true;
                            }
                            let archiving = archiving_sessions.contains(&member.session_id);
                            if is_shell(member) {
                                if !archiving
                                    && !super::rows::status_has_mandatory_attention(member, &status)
                                {
                                    return None;
                                }
                                status = super::rows::shell_rollup_status(status);
                            }
                            if archiving {
                                super::rows::mark_archiving_status(&mut status);
                            }
                            Some((member.session_id.clone(), status))
                        })
                        .collect();
                    let rollup = StatusRollup { entries };
                    let archiving = members
                        .iter()
                        .any(|m| archiving_sessions.contains(&m.session_id));
                    let live = members.iter().any(|m| m.status == SessionStatus::Running);
                    let attention =
                        super::rows::status_attention(rollup.priority_value()).max(if archiving {
                            AttentionState::Working
                        } else {
                            AttentionState::None
                        });
                    let interrupted = attention == AttentionState::Interrupted
                        || rollup
                            .entries
                            .iter()
                            .any(|(_, s)| s.interrupted_since.is_some());
                    let matched = mandatory
                        || super::logic::row_matches_status(
                            live,
                            attention,
                            interrupted,
                            archiving,
                            view.statuses,
                        );
                    let fallback_project = members.iter().find_map(|m| m.project_id.as_deref());
                    let project_id = parent_project_id.or(fallback_project);
                    let project = project_id.and_then(|id| projects_by_id.get(id));
                    let pane_labels: Vec<String> = members
                        .iter()
                        .map(|m| {
                            let live = active_remote
                                .and_then(|remote| remote.live_titles.get(&m.session_id))
                                .map(String::as_str);
                            m.label(live)
                        })
                        .collect();
                    let panes: Vec<PaneLocationInput<'_>> = members
                        .iter()
                        .zip(pane_labels.iter())
                        .map(|(member, label)| {
                            let checkout = clients
                                .remote_session_checkout(
                                    &computer.id,
                                    &member.session_id,
                                    member.cwd.as_deref(),
                                )
                                .map(|entry| &entry.checkout);
                            PaneLocationInput {
                                label: label.as_str(),
                                cwd: member.cwd.as_deref(),
                                checkout,
                            }
                        })
                        .collect();
                    let location = resolve_row_location_with_resolver(
                        project,
                        &panes,
                        None,
                        LocationMode::RemoteOnline,
                        |path| store.resolve_cached_checkout_path(path),
                    );
                    let row_key = host_key.row_key(&node.id);
                    let project_id = project_id.map(str::to_owned);
                    let source = SidebarRow::Tab {
                        node,
                        layout,
                        members,
                        attention,
                    };
                    candidates.push((
                        matched,
                        AllHostsRow {
                            host: host_key.clone(),
                            host_name: computer.name.clone(),
                            row_key,
                            source,
                            rollup,
                            location,
                            is_shell_tab: all_shells,
                            is_mission: false,
                            project_id,
                        },
                    ));
                }
                SidebarNodeKind::Mission => {
                    let Some(mission) = missions_by_id.get(node.id.as_str()).copied() else {
                        continue;
                    };
                    let mut statuses: Vec<(String, AgentStatus)> = mission
                        .members
                        .iter()
                        .filter_map(|member| {
                            overview
                                .sessions
                                .get(&member.session)
                                .filter(|s| s.kind != runner_core::companion::SessionKind::Shell)
                                .map(|s| (member.session.clone(), agent_status(&s.status)))
                        })
                        .collect();
                    let any_live = mission.members.iter().any(|member| {
                        overview.sessions.get(&member.session).is_some_and(|s| {
                            !matches!(s.status.status.effective(), Status::Stopped | Status::Error)
                        })
                    });
                    if mission.state == MissionState::Running && !any_live {
                        for (_, status) in &mut statuses {
                            status.unread_since = None;
                        }
                    }
                    if !mission.asks.is_empty() {
                        statuses.push((
                            String::new(),
                            agent_status(&runner_core::companion::SessionStatus {
                                startup_error: None,
                                status: Status::NeedsYou,
                                reason: Some(runner_core::companion::NeedsYouReason::Answer),
                                unread: false,
                                error_acknowledged: false,
                                interrupted_since: None,
                            }),
                        ));
                    }
                    let summary = MissionSummary {
                        mission: MissionFields {
                            id: mission.id.clone(),
                            title: mission.title.clone(),
                            running: mission.state == MissionState::Running,
                            project_id: mission.project.clone(),
                            cwd: mission.cwd.clone(),
                            archived_at: None,
                            linked_chat: mission.linked_chat.clone().map(|chat| {
                                runner_core::protocol::LinkedChat {
                                    session_id: chat.session_id,
                                    title: chat.title,
                                    archived: chat.archived,
                                    reports: chat.reports,
                                }
                            }),
                        },
                        any_session_live: any_live,
                        session_statuses: statuses,
                        phase: mission.phase.as_ref().and_then(|phase| phase.protocol()),
                    };
                    let archiving = archiving_missions.contains(&mission.id);
                    let rollup =
                        super::rows::mission_status_rollup_with_archiving(&summary, archiving);
                    let live = summary.mission.running && summary.any_session_live;
                    let attention =
                        super::link::mission_attention_with_archiving(&summary, archiving)
                            .max(super::rows::status_attention(rollup.priority_value()));
                    let interrupted = attention == AttentionState::Interrupted
                        || rollup
                            .entries
                            .iter()
                            .any(|(_, s)| s.interrupted_since.is_some());
                    let matched = super::logic::row_matches_status(
                        live,
                        attention,
                        interrupted,
                        archiving,
                        view.statuses,
                    );
                    let project_id = parent_project_id.or(summary.mission.project_id.as_deref());
                    let project = project_id.and_then(|id| projects_by_id.get(id));
                    let checkout = clients
                        .remote_mission_checkout(
                            &computer.id,
                            &summary.mission.id,
                            summary.mission.cwd.as_deref(),
                        )
                        .map(|entry| &entry.checkout);
                    let pane = PaneLocationInput {
                        label: summary.mission.title.as_str(),
                        cwd: summary.mission.cwd.as_deref(),
                        checkout,
                    };
                    let location = resolve_row_location_with_resolver(
                        project,
                        &[pane],
                        None,
                        LocationMode::RemoteOnline,
                        |path| store.resolve_cached_checkout_path(path),
                    );
                    let row_key = host_key.row_key(&node.id);
                    let project_id = project_id.map(str::to_owned);
                    let source = SidebarRow::Mission {
                        node,
                        summary,
                        attention,
                    };
                    candidates.push((
                        matched,
                        AllHostsRow {
                            host: host_key.clone(),
                            host_name: computer.name.clone(),
                            row_key,
                            source,
                            rollup,
                            location,
                            is_shell_tab: false,
                            is_mission: true,
                            project_id,
                        },
                    ));
                }
                _ => {}
            }
        }
        candidates
    }

    pub(super) fn apply_all_hosts_shortcut_rows(
        &mut self,
        projection: &AllHostsProjection,
        cx: &App,
    ) {
        let numbered_shortcut_rows = Self::numbered_all_hosts_rows(projection, self.settings(cx));
        self.tab_index_by_node = numbered_shortcut_rows
            .iter()
            .map(|row| (row.node_id.clone(), row.index))
            .collect();
        self.numbered_shortcut_rows = numbered_shortcut_rows;
    }

    fn numbered_all_hosts_rows(
        projection: &AllHostsProjection,
        settings: &crate::app_settings::AppSettings,
    ) -> Vec<NumberedSidebarRow> {
        let collapsed_links = &settings.sidebar_collapsed_link_groups;
        let collapsed_hosts = &settings.sidebar_collapsed_hosts;
        let collapsed_active = &settings.sidebar_collapsed_active_groups;
        let mut walk = Vec::with_capacity(9);
        let push_items = |walk: &mut Vec<VisibleSidebarRow>, items: &[AllHostsGroupItem]| {
            for item in items {
                if walk.len() >= 9 {
                    return;
                }
                #[cfg(test)]
                super::projection_index::metrics::record_shortcut_row_walked();
                walk.push(VisibleSidebarRow::Activatable(item.head.shortcut_row()));
                let link_key = item
                    .head
                    .host
                    .link_collapse_key(&item.head.source.node().id);
                if collapsed_links.contains(&link_key) {
                    continue;
                }
                for child in &item.missions {
                    if walk.len() >= 9 {
                        return;
                    }
                    #[cfg(test)]
                    super::projection_index::metrics::record_shortcut_row_walked();
                    walk.push(VisibleSidebarRow::Activatable(child.shortcut_row()));
                }
            }
        };
        if !projection.pinned.is_empty() && !collapsed_active.contains("pinned") {
            push_items(&mut walk, &projection.pinned);
        }
        for host in &projection.online_hosts {
            if walk.len() >= 9 {
                break;
            }
            if host.items.is_empty() || collapsed_hosts.contains(&host.key.collapse_key()) {
                continue;
            }
            push_items(&mut walk, &host.items);
        }
        super::logic::numbered_sidebar_rows(walk)
    }

    pub(super) fn launcher_target_host_for(
        &self,
        shell: &NativeRoot,
        cx: &App,
    ) -> Option<AllHostsKey> {
        if !shell.launcher_page_visible() || shell.launcher_is_empty_state() {
            return None;
        }
        if self.active_session_preset(cx) != PresetKind::AllHosts {
            return None;
        }
        let host = match shell.remote_client.computer_id() {
            Some(computer_id) => AllHostsKey::Remote(computer_id.to_owned()),
            None => AllHostsKey::Local,
        };
        let collapsed = self
            .settings(cx)
            .sidebar_collapsed_hosts
            .contains(&host.collapse_key());
        (!collapsed).then_some(host)
    }

    fn toggle_all_hosts_collapse(&mut self, key: String, cx: &mut Context<Self>) {
        self.update_app_settings(cx, true, move |settings| {
            if !settings.sidebar_collapsed_hosts.remove(&key) {
                settings.sidebar_collapsed_hosts.insert(key);
            }
            true
        });
        if let Some(shell) = self.shell.upgrade() {
            cx.defer(move |cx| {
                shell.update(cx, |root, cx| {
                    root.sync_sidebar_shortcut_rows(cx);
                });
            });
        }
        cx.notify();
    }

    pub(super) fn render_all_hosts_view(
        &mut self,
        tabs: Option<&TabSet>,
        view: &SidebarView,
        index: &SidebarProjectionIndex,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (snapshot, launcher_host, selection, projection) =
            if let Some(shell) = self.shell.upgrade() {
                let shell_ref = shell.read(cx);
                let snapshot = shell_ref.all_hosts_window_snapshot(cx);
                let launcher_host = self.launcher_target_host_for(shell_ref, cx);
                let selection = AllHostsSelection::from_root(shell_ref);
                let active_tabs = tabs.unwrap_or(&shell_ref.tabs);
                let projection = self.build_all_hosts_projection_with_index(
                    active_tabs,
                    view,
                    snapshot.active_remote.as_ref(),
                    |id| snapshot.local_live_title(id),
                    index,
                    cx,
                );
                (snapshot, launcher_host, selection, projection)
            } else {
                let snapshot = AllHostsWindowSnapshot::default();
                let default_tabs = TabSet::default();
                let active_tabs = tabs.unwrap_or(&default_tabs);
                let projection = self.build_all_hosts_projection_with_index(
                    active_tabs,
                    view,
                    None,
                    |_| None,
                    index,
                    cx,
                );
                (snapshot, None, AllHostsSelection::default(), projection)
            };
        self.apply_all_hosts_shortcut_rows(&projection, cx);
        let render_ctx = AllHostsRenderCtx {
            snapshot: &snapshot,
            selection: &selection,
            index,
        };

        let mut list = div()
            .debug_selector(|| "ALL_HOSTS_LIST".into())
            .w_full()
            .min_w(px(0.))
            .flex_1()
            .flex()
            .flex_col();

        if !projection.pinned.is_empty() {
            list = list.child(self.render_all_hosts_pinned_section(
                &projection.pinned,
                &render_ctx,
                cx,
            ));
        }

        let online_count = projection.online_hosts.len();
        for host in &projection.online_hosts {
            let show_launcher = launcher_host.as_ref() == Some(&host.key);
            list = list.child(self.render_all_hosts_online_section(
                host,
                show_launcher,
                &render_ctx,
                cx,
            ));
        }

        if !projection.unavailable_hosts.is_empty() {
            list = list
                .child(
                    div()
                        .debug_selector(|| "ALL_HOSTS_UNAVAILABLE_DIVIDER".into())
                        .px_3()
                        .py(rems(6. / 16.))
                        .child(div().w_full().h(px(1.)).bg(theme::border())),
                )
                .children(
                    projection
                        .unavailable_hosts
                        .iter()
                        .map(|host| self.render_all_hosts_unavailable_header(host, cx)),
                );
        }

        if projection.all_online_idle() && launcher_host.is_none() {
            list = list.child(
                div()
                    .debug_selector(|| "ALL_HOSTS_ALL_IDLE".into())
                    .w_full()
                    .min_w(px(0.))
                    .flex_1()
                    .px_5()
                    .py_6()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .debug_selector(|| "ALL_HOSTS_ALL_IDLE_TEXT".into())
                            .w_full()
                            .min_w(px(0.))
                            .text_center()
                            .text_size(theme::text_meta())
                            .text_color(theme::faint())
                            .child(crate::i18n::tn("all_hosts.all_idle", online_count)),
                    ),
            );
        }

        list.into_any_element()
    }

    fn render_all_hosts_pinned_section(
        &self,
        items: &[AllHostsGroupItem],
        render_ctx: &AllHostsRenderCtx<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let collapsed = self
            .settings(cx)
            .sidebar_collapsed_active_groups
            .contains("pinned");
        let mut pinned_by_host: HashMap<AllHostsKey, Vec<String>> = HashMap::new();
        for item in items {
            pinned_by_host
                .entry(item.head.host.clone())
                .or_default()
                .push(item.head.source.node().id.clone());
        }
        let pinned_visible_by_host: HashMap<AllHostsKey, Rc<[String]>> = pinned_by_host
            .into_iter()
            .map(|(host, ids)| (host, Rc::from(ids)))
            .collect();
        let empty_pinned: Rc<[String]> = Rc::from([]);
        let urgent = collapsed.then(|| urgent_rollup_for_items(items)).flatten();
        div()
            .debug_selector(|| "ALL_HOSTS_PINNED_SECTION".into())
            .flex_none()
            .flex()
            .flex_col()
            .mb_4()
            .child(self.render_active_section_header(
                "pinned",
                "heading.pinned",
                None,
                collapsed,
                false,
                false,
                urgent.map(render_host_urgent_glyph),
                cx,
            ))
            .children((!collapsed).then(|| {
                div()
                    .relative()
                    .px_3()
                    .pt(rems(2. / 16.))
                    .flex()
                    .flex_col()
                    .gap(rems(2. / 16.))
                    .children(items.iter().map(|item| {
                        let visible = pinned_visible_by_host
                            .get(&item.head.host)
                            .unwrap_or(&empty_pinned);
                        self.render_all_hosts_group_item(item, true, visible, render_ctx, cx)
                    }))
            }))
            .into_any_element()
    }

    fn render_all_hosts_online_section(
        &self,
        host: &AllHostsSection,
        show_launcher: bool,
        render_ctx: &AllHostsRenderCtx<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let collapse_key = host.key.collapse_key();
        let debug_key = collapse_key.clone();
        let is_zero = host.items.is_empty() && !show_launcher;
        let collapsed = is_zero
            || self
                .settings(cx)
                .sidebar_collapsed_hosts
                .contains(&collapse_key);
        let count = host.items.len();
        let quality = host.availability.quality();
        let dot_color = dot_color_for_quality(quality);

        let urgent_badge = (collapsed && !is_zero)
            .then_some(host.urgent_rollup)
            .flatten()
            .map(|state| {
                div()
                    .debug_selector({
                        let key = collapse_key.clone();
                        move || format!("ALL_HOSTS_URGENT:{key}:{state:?}")
                    })
                    .flex_none()
                    .child(render_host_urgent_glyph(state))
            });

        let status_dot = div()
            .debug_selector({
                let key = collapse_key.clone();
                move || format!("ALL_HOSTS_DOT:{key}:{quality:?}")
            })
            .flex_none()
            .size(rems(5.5 / 16.))
            .rounded_full()
            .bg(dot_color);

        let toggle_key = collapse_key.clone();
        let menu_host_key = host.key.clone();
        let menu_computer = host.computer.clone();
        let menu_name = host.name.clone();
        let header = div()
            .id(SharedString::from(format!(
                "all-hosts-header-{collapse_key}"
            )))
            .debug_selector({
                let key = collapse_key.clone();
                move || format!("ALL_HOSTS_HEADER:{key}")
            })
            .w_full()
            .h(rems(26. / 16.))
            .pl_5()
            .pr_3()
            .rounded_sm()
            .flex()
            .items_center()
            .justify_between()
            .gap(rems(6. / 16.))
            .hover(|el| el.bg(theme::chrome_hover()))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_all_hosts_header_menu(
                        &menu_host_key,
                        &menu_name,
                        menu_computer.as_ref(),
                        true,
                        event.position,
                        window,
                        cx,
                    );
                }),
            )
            .child(
                div()
                    .id(SharedString::from(format!(
                        "all-hosts-toggle-{collapse_key}"
                    )))
                    .debug_selector({
                        let key = collapse_key.clone();
                        move || format!("ALL_HOSTS_TOGGLE:{key}")
                    })
                    .min_w(px(0.))
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(rems(5. / 16.))
                    .when(!is_zero, |el| el.cursor_pointer())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_zero {
                            return;
                        }
                        this.toggle_all_hosts_collapse(toggle_key.clone(), cx);
                    }))
                    .child(
                        svg()
                            .path(host.icon)
                            .size(rems(12. / 16.))
                            .flex_none()
                            .text_color(theme::muted()),
                    )
                    .child(
                        div()
                            .debug_selector({
                                let key = collapse_key.clone();
                                move || format!("ALL_HOSTS_NAME:{key}")
                            })
                            .min_w(px(0.))
                            .flex_shrink(1.)
                            .truncate()
                            .text_size(theme::text_meta())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(host.name.clone()),
                    )
                    .child(status_dot)
                    .child(
                        div()
                            .debug_selector({
                                let key = collapse_key.clone();
                                move || format!("ALL_HOSTS_COUNT:{key}:{count}")
                            })
                            .flex_none()
                            .text_size(theme::text_meta())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::faint())
                            .child(count.to_string()),
                    )
                    .child(
                        svg()
                            .debug_selector({
                                let key = collapse_key.clone();
                                move || format!("ALL_HOSTS_CHEVRON:{key}")
                            })
                            .path(if collapsed {
                                "chevron-right.svg"
                            } else {
                                "chevron-down.svg"
                            })
                            .size(rems(10. / 16.))
                            .flex_none()
                            .text_color(theme::faint()),
                    ),
            )
            .children(urgent_badge);

        let empty_pinned: Rc<[String]> = Rc::from([]);
        div()
            .debug_selector(move || format!("ALL_HOSTS_SECTION:{debug_key}"))
            .flex_none()
            .flex()
            .flex_col()
            .pb(if collapsed {
                rems(4. / 16.)
            } else {
                rems(12. / 16.)
            })
            .child(header)
            .children((!collapsed).then(|| {
                div()
                    .px_3()
                    .pt(rems(2. / 16.))
                    .flex()
                    .flex_col()
                    .gap(rems(2. / 16.))
                    .children(show_launcher.then(|| self.launcher_row(cx)))
                    .children(host.items.iter().map(|item| {
                        self.render_all_hosts_group_item(item, false, &empty_pinned, render_ctx, cx)
                    }))
            }))
            .into_any_element()
    }

    fn render_all_hosts_unavailable_header(
        &self,
        host: &AllHostsSection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let HostAvailability::Unavailable(state) = host.availability else {
            return div().into_any_element();
        };
        let collapse_key = host.key.collapse_key();
        let status_color = match state {
            UnavailableHostState::Connecting | UnavailableHostState::Offline => theme::faint(),
            UnavailableHostState::Reconnecting => theme::warning(),
            UnavailableHostState::PairAgain => theme::danger(),
        };
        let status_mark = match state {
            UnavailableHostState::Connecting => Some(
                svg()
                    .path("loader-circle.svg")
                    .size(rems(11. / 16.))
                    .flex_none()
                    .text_color(theme::faint())
                    .into_any_element(),
            ),
            UnavailableHostState::Reconnecting => Some(
                svg()
                    .path("loader-circle.svg")
                    .size(rems(11. / 16.))
                    .flex_none()
                    .text_color(theme::warning())
                    .into_any_element(),
            ),
            UnavailableHostState::Offline => None,
            UnavailableHostState::PairAgain => Some(
                svg()
                    .path("circle-alert.svg")
                    .size(rems(11. / 16.))
                    .flex_none()
                    .text_color(theme::danger())
                    .into_any_element(),
            ),
        };
        let offline_dot = (state == UnavailableHostState::Offline).then(|| {
            let key = collapse_key.clone();
            div()
                .debug_selector(move || format!("ALL_HOSTS_DOT:{key}:Offline"))
                .flex_none()
                .size(rems(5.5 / 16.))
                .rounded_full()
                .bg(theme::faint())
        });
        let menu_host_key = host.key.clone();
        let menu_computer = host.computer.clone();
        let menu_name = host.name.clone();
        let pair_computer = (state == UnavailableHostState::PairAgain)
            .then(|| host.computer.clone())
            .flatten();

        div()
            .id(SharedString::from(format!(
                "all-hosts-unavailable-{collapse_key}"
            )))
            .debug_selector({
                let key = collapse_key.clone();
                move || format!("ALL_HOSTS_UNAVAILABLE:{key}:{state:?}")
            })
            .w_full()
            .h(rems(26. / 16.))
            .pl_5()
            .pr_3()
            .flex()
            .items_center()
            .justify_between()
            .gap(rems(6. / 16.))
            .when(pair_computer.is_some(), |el| {
                el.cursor_pointer()
                    .rounded_sm()
                    .hover(|el| el.bg(theme::chrome_hover()))
            })
            .when_some(pair_computer, |el, computer| {
                el.on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(shell) = this.shell.upgrade() {
                        let computer = computer.clone();
                        window.defer(cx, move |window, cx| {
                            shell.update(cx, |root, cx| {
                                root.open_pair_again_from_all_hosts(computer, window, cx);
                            });
                        });
                    }
                }))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_all_hosts_header_menu(
                        &menu_host_key,
                        &menu_name,
                        menu_computer.as_ref(),
                        false,
                        event.position,
                        window,
                        cx,
                    );
                }),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(rems(5. / 16.))
                    .child(
                        svg()
                            .path(host.icon)
                            .size(rems(12. / 16.))
                            .flex_none()
                            .text_color(theme::faint()),
                    )
                    .child(
                        div()
                            .debug_selector({
                                let key = collapse_key.clone();
                                move || format!("ALL_HOSTS_NAME:{key}")
                            })
                            .min_w(px(0.))
                            .flex_shrink(1.)
                            .truncate()
                            .text_size(theme::text_meta())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::faint())
                            .child(host.name.clone()),
                    )
                    .children(offline_dot)
                    .child(
                        svg()
                            .debug_selector({
                                let key = collapse_key.clone();
                                move || format!("ALL_HOSTS_CHEVRON:{key}")
                            })
                            .path("chevron-right.svg")
                            .size(rems(10. / 16.))
                            .flex_none()
                            .text_color(theme::faint()),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(rems(5. / 16.))
                    .children(status_mark)
                    .child(
                        div()
                            .text_size(theme::text_caption())
                            .text_color(status_color)
                            .child(state.label()),
                    ),
            )
            .into_any_element()
    }

    fn render_all_hosts_group_item(
        &self,
        item: &AllHostsGroupItem,
        in_pinned_section: bool,
        host_pinned_visible: &Rc<[String]>,
        render_ctx: &AllHostsRenderCtx<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let head = &item.head;
        let head_node_id = head.source.node().id.clone();
        let head_pinned = in_pinned_section || head.source.node().pinned_position.is_some();
        if item.missions.is_empty() {
            return self.render_all_hosts_row(
                head,
                head_pinned,
                in_pinned_section,
                GroupHead::default(),
                None,
                host_pinned_visible,
                render_ctx,
                cx,
            );
        }
        let collapse_key = head.host.link_collapse_key(&head_node_id);
        let group_collapsed = self
            .settings(cx)
            .sidebar_collapsed_link_groups
            .contains(&collapse_key);
        let state = self.group_state(item.missions.iter().filter_map(|row| match &row.source {
            SidebarRow::Mission { summary, .. } => Some(summary),
            SidebarRow::Tab { .. } => None,
        }));
        let head_attention = head.effective_attention();
        let head_el = self.render_all_hosts_row(
            head,
            head_pinned,
            in_pinned_section,
            GroupHead {
                attention: group_collapsed.then_some(super::link::linked_group_urgent_attention(
                    state.attention,
                    head_attention,
                )),
                links: None,
                summary: group_collapsed.then(|| state.summary(&head.row_key, theme::text_meta())),
                in_group: true,
                flush: true,
            },
            None,
            host_pinned_visible,
            render_ctx,
            cx,
        );
        let selected = render_ctx.selection.matches(head)
            || item
                .missions
                .iter()
                .any(|mission| render_ctx.selection.matches(mission));
        let missions = if group_collapsed {
            Vec::new()
        } else {
            let last = item.missions.len().saturating_sub(1);
            item.missions
                .iter()
                .enumerate()
                .map(|(position, mission)| {
                    let shape = super::link::MissionShape::active(head_pinned, position == last);
                    self.render_all_hosts_row(
                        mission,
                        false,
                        in_pinned_section,
                        GroupHead::default(),
                        Some(shape),
                        host_pinned_visible,
                        render_ctx,
                        cx,
                    )
                })
                .collect()
        };
        let toggle = self.link_group_toggle(&collapse_key, group_collapsed, true, cx);
        super::link::active_link_group(
            &head.row_key,
            head_el,
            toggle,
            missions,
            selected,
            head_pinned,
            true,
            None,
            self.hairline,
        )
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_all_hosts_row(
        &self,
        row: &AllHostsRow,
        show_pin: bool,
        in_pinned_section: bool,
        group: GroupHead,
        shape: Option<super::link::MissionShape>,
        host_pinned_visible: &Rc<[String]>,
        render_ctx: &AllHostsRenderCtx<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        #[cfg(test)]
        super::projection_index::metrics::record_rendered_row();
        let shortcut = row.shortcut_row();
        let active = render_ctx.selection.matches(row);
        let renaming = row.host == AllHostsKey::Local && self.is_renaming_row(&row.source);
        let (label, icon) =
            row.title_and_icon(|id| render_ctx.snapshot.live_title_for_host(&row.host, id));
        let live = row.source.is_live();
        let index = self.tab_index_by_node.get(&row.row_key).copied();
        let row_id = SharedString::from(format!("all-hosts-row-{}", row.row_key));
        let collapsed_head = group.summary.is_some();
        let tooltip = (!collapsed_head)
            .then(|| row.location.tooltip.clone())
            .flatten();
        let second_line = match group.summary {
            Some(summary) => summary,
            None => super::location::render_active_location_line(&row.row_key, &row.location),
        };
        let show_host_tag = in_pinned_section && shape.is_none() && row.host != AllHostsKey::Local;
        let host_tag = show_host_tag.then(|| {
            let tag_key = row.row_key.clone();
            div()
                .debug_selector(move || format!("ALL_HOSTS_PINNED_TAG:{tag_key}"))
                .flex_shrink(1.)
                .min_w(rems(28. / 16.))
                .max_w(rems(52. / 16.))
                .px(rems(4. / 16.))
                .py(rems(1. / 16.))
                .rounded(rems(3. / 16.))
                .bg(theme::raised())
                .truncate()
                .text_size(theme::text_caption())
                .text_color(theme::faint())
                .child(row.host_name.clone())
        });

        let drag_label = label.clone();
        let title_el = if renaming {
            let rename_key = row.row_key.clone();
            div()
                .debug_selector(move || format!("ALL_HOSTS_RENAME:{rename_key}"))
                .min_w(px(0.))
                .child(self.rename.as_ref().unwrap().input.clone())
                .into_any_element()
        } else {
            sidebar_row_label(label, active, false).into_any_element()
        };

        let trailing: Option<gpui::Div> = if let Some((index, hint)) =
            self.visible_tab_shortcut(index, cx)
        {
            Some(sidebar_row_trailing_slot().child(tab_shortcut_pill(index, hint, active)))
        } else if !renaming && self.hovered_row.as_deref() == Some(row.row_key.as_str()) {
            let owner = cx.entity();
            let menu_row = row.clone();
            Some(
                sidebar_row_trailing_slot().child(
                    IconButton::new(
                        SharedString::from(format!("all-hosts-actions-{}", row.row_key)),
                        "more-horizontal.svg",
                    )
                    .size(IconButtonSize::Xs)
                    .stop_click_propagation(true)
                    .tooltip(crate::i18n::text("ui.more_actions"))
                    .on_press(move |window, cx| {
                        owner.update(cx, |this, cx| {
                            this.open_all_hosts_row_menu(
                                &menu_row,
                                window.mouse_position(),
                                window,
                                cx,
                            )
                        });
                    }),
                ),
            )
        } else if let Some(attention) = group.attention {
            Some(
                sidebar_row_trailing_slot().child(super::rows_render::group_state_glyph(
                    &row.row_key,
                    attention,
                )),
            )
        } else if let SidebarRow::Mission { summary, .. } = &row.source {
            let archiving = match &row.host {
                AllHostsKey::Local => self.archiving_missions.contains(&summary.mission.id),
                AllHostsKey::Remote(computer_id) => render_ctx
                    .snapshot
                    .active_remote_for(computer_id)
                    .is_some_and(|remote| remote.archiving_missions.contains(&summary.mission.id)),
            };
            Some(
                sidebar_row_trailing_slot().child(self.render_mission_attention_with_archiving(
                    summary,
                    &row.row_key,
                    archiving,
                    cx,
                )),
            )
        } else if !show_host_tag || row.rollup.priority_value() > 0 {
            Some(
                sidebar_row_trailing_slot().child(row.rollup.render_pane_with_elapsed(
                    SharedString::from(format!("all-hosts-status-{}", row.row_key)),
                    row.host == AllHostsKey::Local,
                )),
            )
        } else {
            None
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
                .child(super::elements::sidebar_mark(row_id.clone(), &icon, live))
        } else {
            super::elements::sidebar_mark(row_id.clone(), &icon, live)
        };

        let hover_id = row.row_key.clone();
        let target = shortcut.target;
        let menu_row = row.clone();
        let title_key = row.row_key.clone();

        let base = sidebar_row_shell(row_id, active || renaming, false, bordered, self.hairline)
            .when_some(tooltip, |el, tip| {
                el.tooltip(move |_, cx| runner_app::ui::tooltip::tooltip_view(tip.clone(), cx))
            })
            .when(!show_host_tag, |el| el.gap_2())
            .when(group.in_group, |el| {
                super::link::head_shape(el, collapsed_head, group.flush)
            })
            .when_some(shape, |el, shape| shape.apply(el))
            .when(!live, |el| el.text_color(theme::faint()))
            .map(|el| {
                #[cfg(test)]
                let el = if show_pin && !live {
                    crate::theme_snapshot::note_text("SIDEBAR_STOPPED_PINNED_ROW", el)
                } else {
                    el
                };
                el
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
                    .child(if let Some(tag) = host_tag {
                        div()
                            .min_w(px(0.))
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(rems(4. / 16.))
                            .child(
                                div()
                                    .debug_selector(move || format!("ALL_HOSTS_TITLE:{title_key}"))
                                    .flex_1()
                                    .min_w(rems(56. / 16.))
                                    .flex()
                                    .overflow_hidden()
                                    .child(title_el),
                            )
                            .child(tag)
                            .into_any_element()
                    } else {
                        div()
                            .debug_selector(move || format!("ALL_HOSTS_TITLE:{title_key}"))
                            .min_w(px(0.))
                            .child(title_el)
                            .into_any_element()
                    })
                    .child(second_line),
            )
            .children(trailing)
            .when(renaming, |el| {
                el.on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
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
            .when(!renaming, |el| {
                el.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_row_hovered(&hover_id, *hovered, cx)
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.activate_all_hosts_target(target.clone(), window, cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_all_hosts_row_menu(&menu_row, event.position, window, cx);
                    }),
                )
            })
            .into_any_element();

        // Cross-host drag-and-drop is disallowed. Preserve same-host PINNED
        // reordering and same-host mission linking for both local and remote hosts.
        if renaming {
            return base;
        }
        let row_host_opt: Option<String> = match &row.host {
            AllHostsKey::Local => None,
            AllHostsKey::Remote(computer_id) => Some(computer_id.clone()),
        };
        let node_id = row.source.node().id.clone();
        let is_mission = matches!(row.source, SidebarRow::Mission { .. });
        let link_chats: Vec<(String, String)> = match &row.source {
            SidebarRow::Tab { members, .. } => members
                .iter()
                .filter(|member| super::link::is_agent_chat(member))
                .map(|member| {
                    (
                        member.session_id.clone(),
                        member.label(
                            render_ctx
                                .snapshot
                                .live_title_for_host(&row.host, &member.session_id)
                                .as_deref(),
                        ),
                    )
                })
                .collect(),
            SidebarRow::Mission { .. } => Vec::new(),
        };
        let accepts_pinned_reorder = in_pinned_section && shape.is_none();
        let accepts_link = !link_chats.is_empty();
        let pinned_section_on = self.active_session_view(cx).pinned_section;
        let can_drag = accepts_pinned_reorder || is_mission || pinned_section_on;
        if !can_drag && !accepts_pinned_reorder && !accepts_link {
            return base;
        }
        let drag_payload = SidebarNodeDrag::for_host(
            node_id.clone(),
            row_host_opt.clone(),
            drag_label.clone(),
            Some((icon, live)),
        );
        let drag_root = cx.entity();
        let hovered_id = node_id.clone();
        let visible_pinned = Rc::clone(host_pinned_visible);
        let marker_key = match &row.host {
            AllHostsKey::Local => node_id.clone(),
            AllHostsKey::Remote(_) => row.row_key.clone(),
        };
        let link_marker = format!("link:{marker_key}");
        let link_active = self.drop_marker.as_deref() == Some(link_marker.as_str());
        let link_label = link_active.then(|| match &row.source {
            SidebarRow::Tab { .. } => match link_chats.as_slice() {
                [(_, title)] => title.clone(),
                _ => drag_label.clone(),
            },
            SidebarRow::Mission { .. } => drag_label.clone(),
        });
        let marker_before = format!("pinned:{marker_key}:false");
        let marker_after = format!("pinned:{marker_key}:true");
        let clear_before = marker_before.clone();
        let clear_after = marker_after.clone();
        let clear_link = link_marker.clone();
        let active_before =
            accepts_pinned_reorder && self.drop_marker.as_deref() == Some(marker_before.as_str());
        let active_after =
            accepts_pinned_reorder && self.drop_marker.as_deref() == Some(marker_after.as_str());
        let mut wrapper = crate::platform_ui::sidebar_row_wrapper(SharedString::from(format!(
            "all-hosts-drag-{}",
            row.row_key
        )))
        .relative()
        .child(base);
        if can_drag {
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
        if accepts_pinned_reorder || accepts_link {
            let move_host_opt = row_host_opt.clone();
            let drop_host_opt = row_host_opt.clone();
            let move_marker_key = marker_key.clone();
            let move_link_marker = link_marker.clone();
            wrapper = wrapper
                .on_drag_move::<SidebarNodeDrag>(cx.listener(
                    move |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                        let drag = event.drag(cx);
                        let dragged = drag.node_id.clone();
                        if drag.host != move_host_opt
                            || !event.bounds.contains(&event.event.position)
                        {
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
                        match &move_host_opt {
                            None => {
                                if accepts_pinned_reorder {
                                    let mut after =
                                        event.event.position.y > event.bounds.center().y;
                                    if !link_chats.is_empty() && this.is_mission_node(&dragged, cx)
                                    {
                                        match super::link::chat_row_zone(
                                            f32::from(event.event.position.y),
                                            f32::from(event.bounds.top()),
                                            f32::from(event.bounds.size.height),
                                        ) {
                                            super::link::ChatRowZone::Link => {
                                                if this.can_link_drop(
                                                    &dragged,
                                                    &hovered_id,
                                                    &link_chats,
                                                    cx,
                                                ) {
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
                                        format!("pinned:{move_marker_key}:{after}"),
                                        None,
                                        cx,
                                    );
                                } else if accepts_link
                                    && this.can_link_drop(&dragged, &hovered_id, &link_chats, cx)
                                {
                                    this.set_link_drop(
                                        super::link::LinkDrop {
                                            mission_node: dragged,
                                            tab_node: hovered_id.clone(),
                                            chats: link_chats.clone(),
                                        },
                                        cx,
                                    );
                                }
                            }
                            Some(computer_id) => {
                                if accepts_pinned_reorder {
                                    let mut after =
                                        event.event.position.y > event.bounds.center().y;
                                    if !link_chats.is_empty()
                                        && this.remote_is_mission_node(computer_id, &dragged, cx)
                                    {
                                        match super::link::chat_row_zone(
                                            f32::from(event.event.position.y),
                                            f32::from(event.bounds.top()),
                                            f32::from(event.bounds.size.height),
                                        ) {
                                            super::link::ChatRowZone::Link => {
                                                if this.remote_can_link_drop(
                                                    computer_id,
                                                    &dragged,
                                                    &hovered_id,
                                                    &link_chats,
                                                    cx,
                                                ) {
                                                    this.set_remote_all_hosts_link_drop(
                                                        computer_id,
                                                        &dragged,
                                                        &hovered_id,
                                                        &link_chats,
                                                        move_link_marker.clone(),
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
                                    this.update_remote_all_hosts_pinned_drop(
                                        computer_id,
                                        &dragged,
                                        &visible_pinned,
                                        &hovered_id,
                                        after,
                                        format!("pinned:{move_marker_key}:{after}"),
                                        cx,
                                    );
                                } else if accepts_link
                                    && this.remote_can_link_drop(
                                        computer_id,
                                        &dragged,
                                        &hovered_id,
                                        &link_chats,
                                        cx,
                                    )
                                {
                                    this.set_remote_all_hosts_link_drop(
                                        computer_id,
                                        &dragged,
                                        &hovered_id,
                                        &link_chats,
                                        move_link_marker.clone(),
                                        cx,
                                    );
                                }
                            }
                        }
                    },
                ))
                .on_drop(
                    cx.listener(move |this, drag: &SidebarNodeDrag, window, cx| {
                        if drag.host != drop_host_opt {
                            this.clear_sidebar_drag("cross-host-drop-rejected", cx);
                            return;
                        }
                        match &drop_host_opt {
                            None => this.commit_sidebar_drop(&drag.node_id, window, cx),
                            Some(computer_id) => {
                                this.commit_remote_all_hosts_drop(
                                    computer_id,
                                    &drag.node_id,
                                    window,
                                    cx,
                                );
                            }
                        }
                    }),
                );
        }
        if let Some(link_label) = link_label {
            let hint = match &row.host {
                AllHostsKey::Local => self
                    .link_drop
                    .as_ref()
                    .map(|drop| {
                        self.link_drop_hint_with_index(
                            &drop.mission_node,
                            &drop.tab_node,
                            link_label.clone(),
                            render_ctx.index,
                            cx,
                        )
                    })
                    .unwrap_or_else(|| super::link::DropHint::Link(link_label)),
                AllHostsKey::Remote(computer_id) => self
                    .remote_all_hosts_drop
                    .as_ref()
                    .and_then(|drop| match drop {
                        RemoteAllHostsDrop::Link {
                            computer_id: drop_host,
                            mission_node_id,
                            tab_node_id,
                            ..
                        } if drop_host == computer_id => Some(self.remote_link_drop_hint(
                            computer_id,
                            mission_node_id,
                            tab_node_id,
                            link_label.clone(),
                            cx,
                        )),
                        _ => None,
                    })
                    .unwrap_or(super::link::DropHint::Link(link_label)),
            };
            wrapper = wrapper.child(super::rows_render::link_drop_overlay(&node_id, &hint, true));
        } else if active_before || active_after {
            wrapper = wrapper.children(super::rows_render::drop_line(
                self.drop_hint.as_ref(),
                active_after,
            ));
        }
        wrapper.into_any_element()
    }

    fn remote_is_mission_node(&self, computer_id: &str, node_id: &str, cx: &App) -> bool {
        let clients = self.app_store.read(cx).remote_clients.read(cx);
        clients.overviews.get(computer_id).is_some_and(|overview| {
            crate::surfaces::remote_client::sidebar_nodes(overview)
                .iter()
                .any(|node| node.id == node_id && node.kind.effective() == SidebarNodeKind::Mission)
        })
    }

    fn remote_can_link_drop(
        &self,
        computer_id: &str,
        dragged_id: &str,
        tab_node_id: &str,
        chats: &[(String, String)],
        cx: &App,
    ) -> bool {
        if chats.is_empty() {
            return false;
        }
        let clients = self.app_store.read(cx).remote_clients.read(cx);
        let Some(overview) = clients.overviews.get(computer_id) else {
            return false;
        };
        let nodes = crate::surfaces::remote_client::sidebar_nodes(overview);
        let find = |id: &str| nodes.iter().find(|node| node.id == id);
        let (Some(mission_node), Some(tab_node)) = (find(dragged_id), find(tab_node_id)) else {
            return false;
        };
        if mission_node.kind.effective() != SidebarNodeKind::Mission
            || tab_node.kind.effective() != SidebarNodeKind::Tab
        {
            return false;
        }
        let required: &[&str] = if mission_node.parent != tab_node.parent {
            &["move", "linkMission"]
        } else {
            &["linkMission"]
        };
        if !clients.remote_host_allows_features(computer_id, required) {
            return false;
        }
        let already_linked =
            |session_id: &str| chats.iter().any(|(session, _)| session == session_id);
        overview
            .missions
            .iter()
            .find(|mission| mission.id == mission_node.id)
            .is_some_and(|mission| {
                !mission
                    .linked_chat
                    .as_ref()
                    .is_some_and(|linked| already_linked(&linked.session_id))
            })
    }

    fn remote_link_drop_hint(
        &self,
        computer_id: &str,
        mission_node_id: &str,
        tab_node_id: &str,
        chat_label: String,
        cx: &App,
    ) -> super::link::DropHint {
        let clients = self.app_store.read(cx).remote_clients.read(cx);
        let Some(overview) = clients.overviews.get(computer_id) else {
            return super::link::DropHint::Link(chat_label);
        };
        let nodes = crate::surfaces::remote_client::sidebar_nodes(overview);
        let find_parent = |target_id: &str| -> Option<String> {
            nodes
                .iter()
                .find(|node| node.id == target_id)
                .and_then(|node| node.parent.clone())
        };
        let mission_parent = find_parent(mission_node_id);
        let tab_parent = find_parent(tab_node_id);
        if mission_parent == tab_parent {
            super::link::DropHint::Link(chat_label)
        } else if let Some(project) = tab_parent.as_deref().and_then(|pid| {
            overview
                .projects
                .iter()
                .find(|project| project.id == pid)
                .map(|project| project.name.clone())
        }) {
            super::link::DropHint::MoveAndLinkProject(project)
        } else {
            super::link::DropHint::MoveAndLinkRecents
        }
    }

    fn set_remote_all_hosts_link_drop(
        &mut self,
        computer_id: &str,
        dragged_id: &str,
        tab_node_id: &str,
        chats: &[(String, String)],
        marker: String,
        cx: &mut Context<Self>,
    ) {
        if chats.is_empty() {
            return;
        }
        let drop = RemoteAllHostsDrop::Link {
            computer_id: computer_id.to_owned(),
            mission_node_id: dragged_id.to_owned(),
            tab_node_id: tab_node_id.to_owned(),
            chats: chats.to_vec(),
        };
        let marker = Some(marker);
        if self.remote_all_hosts_drop.as_ref() == Some(&drop) && self.drop_marker == marker {
            return;
        }
        self.dragged_id = Some(dragged_id.to_owned());
        self.drop_target = None;
        self.link_drop = None;
        self.active_drop = None;
        self.drop_marker = marker;
        self.remote_all_hosts_drop = Some(drop);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn update_remote_all_hosts_pinned_drop(
        &mut self,
        computer_id: &str,
        dragged_id: &str,
        visible_pinned: &[String],
        hovered_id: &str,
        after: bool,
        marker: String,
        cx: &mut Context<Self>,
    ) {
        let clients = self.app_store.read(cx).remote_clients.read(cx);
        let Some(overview) = clients.overviews.get(computer_id) else {
            self.clear_drop_target(dragged_id, cx);
            return;
        };
        let nodes: Vec<NodeRow> = crate::surfaces::remote_client::sidebar_nodes(overview)
            .into_iter()
            .map(NodeRow::from)
            .collect();
        let Some(dragged) = nodes.iter().find(|node| node.id == dragged_id) else {
            self.clear_drop_target(dragged_id, cx);
            return;
        };
        if dragged.node_type == runner_core::protocol::node::NodeType::Project {
            self.clear_drop_target(dragged_id, cx);
            return;
        }
        let unlink_mission_id = (dragged.node_type
            == runner_core::protocol::node::NodeType::Mission)
            .then(|| {
                overview
                    .missions
                    .iter()
                    .find(|mission| mission.id == dragged.id)
                    .and_then(|mission| {
                        let linked = mission.linked_chat.as_ref().filter(|chat| !chat.archived)?;
                        let in_tab = overview.tabs.iter().any(|tab| {
                            reconcile_tab(tab, None, None)
                                .session_ids()
                                .iter()
                                .any(|id| id == &linked.session_id)
                        });
                        in_tab.then(|| mission.id.clone())
                    })
            })
            .flatten();
        let needs_pin = dragged.pinned_position.is_none();
        let required: &[&str] = if unlink_mission_id.is_some() {
            &["unlinkMission", "pin", "reorderPinned"]
        } else if needs_pin {
            &["pin", "reorderPinned"]
        } else {
            &["reorderPinned"]
        };
        if !clients.remote_host_allows_features(computer_id, required) {
            self.clear_drop_target(dragged_id, cx);
            return;
        }
        let mut drop_nodes = nodes;
        if needs_pin {
            if let Some(item) = drop_nodes.iter_mut().find(|node| node.id == dragged_id) {
                item.pinned_position.get_or_insert(i64::MAX);
            }
        }
        let Some(target) = super::logic::list_drop_target_with_pinned(
            &drop_nodes,
            DropKind::Pinned,
            None,
            visible_pinned,
            dragged_id,
            hovered_id,
            after,
            true,
        ) else {
            self.clear_drop_target(dragged_id, cx);
            return;
        };
        let drop = RemoteAllHostsDrop::ReorderPinned {
            computer_id: computer_id.to_owned(),
            dragged_id: dragged_id.to_owned(),
            target_index: target.index,
            visible_pinned: visible_pinned.to_vec(),
            unlink_mission_id,
            needs_pin,
        };
        let marker = Some(marker);
        if self.remote_all_hosts_drop.as_ref() == Some(&drop) && self.drop_marker == marker {
            return;
        }
        self.dragged_id = Some(dragged_id.to_owned());
        self.drop_target = None;
        self.link_drop = None;
        self.active_drop = None;
        self.drop_marker = marker;
        self.remote_all_hosts_drop = Some(drop);
        cx.notify();
    }

    fn commit_remote_all_hosts_drop(
        &mut self,
        computer_id: &str,
        dragged_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drop) = self.remote_all_hosts_drop.take() else {
            self.clear_sidebar_drag("remote-all-hosts-drop-missing", cx);
            return;
        };
        let Some(shell) = self.shell.upgrade() else {
            self.clear_sidebar_drag("remote-all-hosts-drop-no-shell", cx);
            return;
        };
        let overview = self
            .app_store
            .read(cx)
            .remote_clients
            .read(cx)
            .overviews
            .get(computer_id)
            .cloned();
        let Some(overview) = overview else {
            self.clear_sidebar_drag("remote-all-hosts-drop-no-overview", cx);
            return;
        };
        let mut nodes: Vec<NodeRow> = crate::surfaces::remote_client::sidebar_nodes(&overview)
            .into_iter()
            .map(NodeRow::from)
            .collect();
        match drop {
            RemoteAllHostsDrop::ReorderPinned {
                computer_id: drop_host,
                dragged_id: drop_dragged,
                target_index,
                mut visible_pinned,
                unlink_mission_id,
                needs_pin,
            } if drop_host == computer_id && drop_dragged == dragged_id => {
                let pin_node = needs_pin
                    .then(|| nodes.iter().find(|node| node.id == dragged_id).cloned())
                    .flatten();
                if needs_pin {
                    if let Some(item) = nodes.iter_mut().find(|node| node.id == dragged_id) {
                        item.pinned_position.get_or_insert(i64::MAX);
                    }
                    if !visible_pinned.iter().any(|id| id == dragged_id) {
                        visible_pinned.push(dragged_id.to_owned());
                    }
                }
                let ordered_ids = super::logic::ordered_pinned_node_ids_after_drop(
                    &nodes,
                    &visible_pinned,
                    dragged_id,
                    target_index,
                );
                let order: Vec<NodeRow> = ordered_ids
                    .into_iter()
                    .filter_map(|id| nodes.iter().find(|node| node.id == id).cloned())
                    .collect();
                shell.update(cx, |root, cx| {
                    root.reorder_remote_pinned_from_all_hosts(
                        drop_host,
                        unlink_mission_id,
                        pin_node,
                        order,
                        cx,
                    );
                });
            }
            RemoteAllHostsDrop::Link {
                computer_id: drop_host,
                mission_node_id,
                tab_node_id,
                chats,
            } if drop_host == computer_id && mission_node_id == dragged_id => {
                match chats.as_slice() {
                    [(session_id, _)] => {
                        let expected_parent = nodes
                            .iter()
                            .find(|node| node.id == tab_node_id)
                            .and_then(|node| node.parent_id.clone());
                        self.dispatch_remote_all_hosts_link(
                            drop_host,
                            mission_node_id,
                            tab_node_id,
                            expected_parent,
                            session_id.clone(),
                            cx,
                        );
                    }
                    multi if multi.len() > 1 => {
                        self.open_remote_all_hosts_link_picker(
                            drop_host,
                            mission_node_id,
                            tab_node_id,
                            chats,
                            &overview,
                            window,
                            cx,
                        );
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        self.clear_sidebar_drag("remote-all-hosts-drop", cx);
    }

    fn dispatch_remote_all_hosts_link(
        &self,
        computer_id: String,
        mission_node_id: String,
        tab_node_id: String,
        expected_parent: Option<String>,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let report_remote_error = |message: String, cx: &mut Context<Self>| {
            let computer_id = computer_id.clone();
            shell.update(cx, |root, cx| {
                root.show_remote_action_error(computer_id, "sidebar".into(), message, None, cx);
                cx.notify();
            });
        };
        let overview = self
            .app_store
            .read(cx)
            .remote_clients
            .read(cx)
            .overviews
            .get(&computer_id)
            .cloned();
        let Some(overview) = overview else {
            report_remote_error(
                crate::i18n::text("ui.target_tab_moved_or_unavailable").to_owned(),
                cx,
            );
            return;
        };
        let nodes: Vec<NodeRow> = crate::surfaces::remote_client::sidebar_nodes(&overview)
            .into_iter()
            .map(NodeRow::from)
            .collect();
        let Some(mission_node) = nodes
            .iter()
            .find(|node| {
                node.id == mission_node_id
                    && node.node_type == runner_core::protocol::node::NodeType::Mission
            })
            .cloned()
        else {
            report_remote_error(crate::i18n::text("ui.mission_unavailable").to_owned(), cx);
            return;
        };
        let tab_has_session = overview.tabs.iter().any(|tab| {
            tab.id == tab_node_id
                && reconcile_tab(tab, None, None)
                    .session_ids()
                    .iter()
                    .any(|id| id == &session_id)
        }) && overview
            .sessions
            .get(&session_id)
            .is_some_and(|session| session.kind != runner_core::companion::SessionKind::Shell);
        let Some(tab_node) = nodes
            .iter()
            .find(|node| {
                node.id == tab_node_id
                    && node.node_type == runner_core::protocol::node::NodeType::Tab
            })
            .filter(|node| node.parent_id == expected_parent && tab_has_session)
            .cloned()
        else {
            report_remote_error(
                crate::i18n::text("ui.target_tab_moved_or_unavailable").to_owned(),
                cx,
            );
            return;
        };
        let cross_project = mission_node.parent_id != tab_node.parent_id;
        let (target_project, move_order) = if cross_project {
            let project = match tab_node.parent_id.as_deref() {
                Some(pid) => {
                    let Some(project) = nodes
                        .iter()
                        .find(|node| {
                            node.id == pid
                                && node.node_type == runner_core::protocol::node::NodeType::Project
                        })
                        .cloned()
                    else {
                        report_remote_error(
                            crate::i18n::text("ui.project_unavailable").to_owned(),
                            cx,
                        );
                        return;
                    };
                    Some(project)
                }
                None => None,
            };
            // Keep original nodes intact so a pinned mission is excluded from the
            // unpinned destination order required by `node::move_node` (#1588).
            let ordered_ids = super::logic::complete_unpinned_scope_order(
                &nodes,
                tab_node.parent_id.as_deref(),
                &mission_node.id,
                std::slice::from_ref(&mission_node.id),
            );
            let order: Vec<NodeRow> = ordered_ids
                .into_iter()
                .filter_map(|id| nodes.iter().find(|node| node.id == id).cloned())
                .collect();
            (project, Some(order))
        } else {
            (None, None)
        };
        shell.update(cx, |root, cx| {
            root.link_remote_mission_from_all_hosts(
                computer_id,
                mission_node,
                target_project,
                move_order,
                session_id,
                cx,
            );
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn open_remote_all_hosts_link_picker(
        &mut self,
        computer_id: String,
        mission_node_id: String,
        tab_node_id: String,
        chats: Vec<(String, String)>,
        overview: &Overview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let nodes = crate::surfaces::remote_client::sidebar_nodes(overview);
        let expected_parent = nodes
            .iter()
            .find(|node| node.id == tab_node_id)
            .and_then(|node| node.parent.clone());
        let scope = expected_parent
            .as_deref()
            .and_then(|pid| {
                overview
                    .projects
                    .iter()
                    .find(|project| project.id == pid)
                    .map(|project| project.name.clone())
            })
            .unwrap_or_else(|| crate::i18n::text("heading.recents").to_owned());
        let linked_session_id = overview
            .missions
            .iter()
            .find(|mission| mission.id == mission_node_id)
            .and_then(|mission| mission.linked_chat.as_ref())
            .filter(|chat| !chat.archived)
            .map(|chat| chat.session_id.clone());
        let choices: Vec<super::link::ChatChoice> = chats
            .into_iter()
            .filter_map(|(session_id, title)| {
                let session = overview.sessions.get(&session_id)?;
                let identity =
                    SessionDisplay::remote(&session_id, session, false, false, true).identity;
                let missions = overview
                    .missions
                    .iter()
                    .filter(|mission| {
                        mission
                            .linked_chat
                            .as_ref()
                            .is_some_and(|chat| !chat.archived && chat.session_id == session_id)
                    })
                    .count();
                Some(super::link::ChatChoice {
                    session_id,
                    title,
                    identity,
                    active_at: None,
                    missions,
                })
            })
            .collect();
        if choices.is_empty() {
            return;
        }
        let anchor = gpui::Bounds::new(
            window.mouse_position(),
            gpui::size(gpui::px(0.), gpui::px(0.)),
        );
        let root = cx.entity();
        let pick_root = root.clone();
        let picker = cx.new(move |picker_cx| {
            super::link_picker::LinkPicker::new(
                anchor,
                false,
                None,
                scope,
                linked_session_id,
                choices,
                std::rc::Rc::new(move |session_id, window, cx| {
                    let computer_id = computer_id.clone();
                    let mission_node_id = mission_node_id.clone();
                    let tab_node_id = tab_node_id.clone();
                    let expected_parent = expected_parent.clone();
                    pick_root.update(cx, |this, cx| {
                        this.close_link_picker(cx);
                        this.close_context_menu(window, cx);
                        this.dispatch_remote_all_hosts_link(
                            computer_id,
                            mission_node_id,
                            tab_node_id,
                            expected_parent,
                            session_id,
                            cx,
                        );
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

    fn remote_mission_menu_pinned(
        &self,
        computer_id: &str,
        node: &NodeRow,
        summary: &MissionSummary,
        cx: &App,
    ) -> bool {
        let Some(linked) = summary
            .mission
            .linked_chat
            .as_ref()
            .filter(|chat| !chat.archived && summary.mission.archived_at.is_none())
        else {
            return node.pinned_position.is_some();
        };
        let clients = self.app_store.read(cx).remote_clients.read(cx);
        let Some(overview) = clients.overviews.get(computer_id) else {
            return node.pinned_position.is_some();
        };
        if overview
            .sessions
            .get(&linked.session_id)
            .is_some_and(|session| session.kind == runner_core::companion::SessionKind::Shell)
        {
            return node.pinned_position.is_some();
        }
        let Some(head_tab) = overview.tabs.iter().find(|tab| {
            reconcile_tab(tab, None, None)
                .session_ids()
                .iter()
                .any(|id| id == &linked.session_id)
        }) else {
            return node.pinned_position.is_some();
        };
        if let Some(sidebar) = overview.sidebar.as_ref() {
            if let Some(head_node) = sidebar.iter().find(|item| item.id == head_tab.id) {
                return head_node.pinned_position.is_some();
            }
        }
        head_tab.pinned
    }

    pub(super) fn activate_all_hosts_target(
        &mut self,
        target: SidebarActivationTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            shell.update(cx, |root, cx| match target {
                SidebarActivationTarget::Tab { tab_id, session_id } => {
                    root.open_local_tab_from_all_hosts(&tab_id, &session_id, window, cx);
                }
                SidebarActivationTarget::Mission {
                    mission_id,
                    project_id,
                } => {
                    root.open_local_mission_from_all_hosts(mission_id, project_id, window, cx);
                }
                SidebarActivationTarget::RemoteTab {
                    computer_id,
                    tab_id,
                    session_id,
                } => {
                    root.open_remote_tab_from_all_hosts(
                        &computer_id,
                        tab_id,
                        session_id,
                        window,
                        cx,
                    );
                }
                SidebarActivationTarget::RemoteMission {
                    computer_id,
                    mission_id,
                } => {
                    root.open_remote_mission_from_all_hosts(&computer_id, mission_id, window, cx);
                }
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn open_all_hosts_header_menu(
        &mut self,
        host_key: &AllHostsKey,
        host_name: &str,
        computer: Option<&Computer>,
        is_online: bool,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut entries = Vec::new();
        match host_key {
            AllHostsKey::Local => {
                entries.push((
                    UiMenuItem::new(crate::i18n::message("ui.new_tab"))
                        .icon("message-square-plus.svg"),
                    SidebarMenuAction::AllHostsNewTab(AllHostsKey::Local),
                ));
                let sidebar_settings = &self.settings(cx).sidebar;
                if sidebar_settings.is_preset_enabled_for(PresetKind::Projects, false) {
                    entries.push((
                        UiMenuItem::new(crate::i18n::tf(
                            "all_hosts.switch_to_view",
                            &[("view", PresetKind::Projects.label().to_owned())],
                        ))
                        .icon(PresetKind::Projects.icon())
                        .separator_before(true),
                        SidebarMenuAction::AllHostsSwitchLocalView(PresetKind::Projects),
                    ));
                }
                if sidebar_settings.is_preset_enabled_for(PresetKind::Active, false) {
                    entries.push((
                        UiMenuItem::new(crate::i18n::tf(
                            "all_hosts.switch_to_view",
                            &[("view", PresetKind::Active.label().to_owned())],
                        ))
                        .icon(PresetKind::Active.icon())
                        .separator_before(entries.len() == 1),
                        SidebarMenuAction::AllHostsSwitchLocalView(PresetKind::Active),
                    ));
                }
            }
            AllHostsKey::Remote(computer_id) => {
                if computer.is_none() {
                    return;
                }
                if is_online {
                    entries.push((
                        UiMenuItem::new(crate::i18n::tf(
                            "all_hosts.new_tab_on",
                            &[("host", host_name.to_owned())],
                        ))
                        .icon("message-square-plus.svg"),
                        SidebarMenuAction::AllHostsNewTab(AllHostsKey::Remote(computer_id.clone())),
                    ));
                }
                entries.push((
                    UiMenuItem::new(crate::i18n::tf(
                        "all_hosts.switch_window_to",
                        &[("host", host_name.to_owned())],
                    ))
                    .icon("monitor.svg"),
                    SidebarMenuAction::AllHostsSwitchWindow(computer_id.clone()),
                ));
                entries.push((
                    UiMenuItem::new(crate::i18n::message("client.open_window"))
                        .icon("app-window.svg"),
                    SidebarMenuAction::AllHostsOpenNewWindow(computer_id.clone()),
                ));
                entries.push((
                    UiMenuItem::new(crate::i18n::message("all_hosts.routes_and_settings"))
                        .icon("sliders-horizontal.svg")
                        .separator_before(true),
                    SidebarMenuAction::AllHostsRoutesSettings(computer_id.clone()),
                ));
                entries.push((
                    UiMenuItem::new(crate::i18n::message("all_hosts.hide_from_all_hosts"))
                        .icon("eye-off.svg"),
                    SidebarMenuAction::AllHostsHideHost(computer_id.clone()),
                ));
            }
        }
        self.open_sidebar_context_menu(position, entries, window, cx);
    }

    fn open_all_hosts_row_menu(
        &mut self,
        row: &AllHostsRow,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &row.host {
            AllHostsKey::Local => match &row.source {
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
            },
            AllHostsKey::Remote(computer_id) => {
                let node = row.source.node().clone();
                let pinned = match &row.source {
                    SidebarRow::Mission { summary, .. } => {
                        self.remote_mission_menu_pinned(computer_id, &node, summary, cx)
                    }
                    SidebarRow::Tab { .. } => node.pinned_position.is_some(),
                };
                let target = row.shortcut_row().target;
                let computer = self
                    .app_store
                    .read(cx)
                    .remote_clients
                    .read(cx)
                    .computers
                    .iter()
                    .find(|c| c.id == *computer_id)
                    .cloned();
                let mut entries = vec![
                    (
                        UiMenuItem::new(crate::i18n::message("ui.open")).icon("app-window.svg"),
                        SidebarMenuAction::AllHostsOpenRemoteRow {
                            computer_id: computer_id.clone(),
                            target,
                        },
                    ),
                    (
                        UiMenuItem::new(crate::i18n::message(if pinned {
                            "ui.unpin"
                        } else {
                            "ui.pin"
                        }))
                        .icon(if pinned {
                            "pin-off.svg"
                        } else {
                            "pin.svg"
                        }),
                        SidebarMenuAction::AllHostsToggleRemotePin {
                            computer_id: computer_id.clone(),
                            node,
                            pinned,
                        },
                    ),
                ];
                if computer.is_some() {
                    entries.push((
                        UiMenuItem::new(crate::i18n::tf(
                            "all_hosts.switch_window_to",
                            &[("host", row.host_name.clone())],
                        ))
                        .icon("monitor.svg")
                        .separator_before(true),
                        SidebarMenuAction::AllHostsSwitchWindow(computer_id.clone()),
                    ));
                }
                self.open_sidebar_context_menu(position, entries, window, cx);
            }
        }
    }

    pub(super) fn preview_all_hosts_for_tabs(
        &self,
        tabs: &TabSet,
        view: &SidebarView,
        live_title: impl Fn(&str) -> Option<String>,
        cx: &App,
    ) -> Option<SidebarPreviewData> {
        let store = self.app_store.read(cx);
        let clients = store.remote_clients.read(cx);
        let has_paired = clients.has_paired_computers();
        let index = self.projection_index(cx);
        let projection =
            self.build_all_hosts_projection_with_index(tabs, view, None, &live_title, &index, cx);
        let has_any_remote =
            projection.online_hosts.len() > 1 || !projection.unavailable_hosts.is_empty();
        let has_any_rows = !projection.pinned.is_empty()
            || projection.online_hosts.iter().any(|h| !h.items.is_empty());
        if !has_paired && !has_any_remote && !has_any_rows {
            return None;
        }
        let to_mission = |row: &AllHostsRow| -> Option<SidebarPreviewMission> {
            let SidebarRow::Mission { summary, .. } = &row.source else {
                return None;
            };
            let subtitle =
                (!row.location.active_line.is_empty()).then(|| row.location.active_line.clone());
            Some(SidebarPreviewMission {
                id: row.row_key.clone(),
                title: summary.mission.title.clone(),
                subtitle,
                live: summary.mission.running && summary.any_session_live,
                attention: row.effective_attention(),
            })
        };
        let to_row = |item: &AllHostsGroupItem, in_pinned: bool| -> SidebarPreviewRow {
            let head = &item.head;
            let (title, icon) = head.title_and_icon(|id| {
                if head.host == AllHostsKey::Local {
                    live_title(id)
                } else {
                    None
                }
            });
            let subtitle =
                (!head.location.active_line.is_empty()).then(|| head.location.active_line.clone());
            let missions = item.missions.iter().filter_map(to_mission).collect();
            let host_tag =
                (in_pinned && head.host != AllHostsKey::Local).then(|| head.host_name.clone());
            SidebarPreviewRow {
                id: head.row_key.clone(),
                title,
                subtitle,
                icon,
                live: head.source.is_live(),
                pinned: in_pinned || head.source.node().pinned_position.is_some(),
                host_tag,
                attention: head.effective_attention(),
                missions,
            }
        };

        let pinned = projection
            .pinned
            .iter()
            .map(|item| to_row(item, true))
            .collect();
        let online_hosts = projection
            .online_hosts
            .iter()
            .map(|host| SidebarPreviewHostSection {
                key: host.key.collapse_key(),
                name: host.name.clone(),
                icon: host.icon,
                status_label: None,
                is_offline: false,
                quality: host.availability.quality(),
                rows: host.items.iter().map(|item| to_row(item, false)).collect(),
            })
            .collect();
        let unavailable_hosts = projection
            .unavailable_hosts
            .iter()
            .map(|host| SidebarPreviewHostSection {
                key: host.key.collapse_key(),
                name: host.name.clone(),
                icon: host.icon,
                status_label: match host.availability {
                    HostAvailability::Unavailable(state) => Some(state.label().to_owned()),
                    HostAvailability::Online(_) => None,
                },
                is_offline: matches!(
                    host.availability,
                    HostAvailability::Unavailable(UnavailableHostState::Offline)
                ),
                quality: LinkQuality::Good,
                rows: Vec::new(),
            })
            .collect();

        Some(SidebarPreviewData::AllHosts {
            pinned,
            online_hosts,
            unavailable_hosts,
        })
    }
}

fn render_host_urgent_glyph(state: AttentionState) -> AnyElement {
    let (path, color) = match state {
        AttentionState::Error => ("circle-alert.svg", theme::danger()),
        AttentionState::NeedsYou => ("hand.svg", theme::warning()),
        _ => return div().into_any_element(),
    };
    svg()
        .path(path)
        .size(rems(11. / 16.))
        .flex_none()
        .text_color(color)
        .into_any_element()
}
