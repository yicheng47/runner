mod actions;
#[cfg(test)]
mod all_hosts_tests;
mod bridge;
pub(crate) mod feed;
mod library;
pub(crate) mod model;
mod pairing;
mod picker;
mod project;
pub(crate) mod route_controls;
mod start_chat;
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod transport;
mod usage;
mod workspace;

use crate::*;
use gpui::{svg, FontWeight};
use model::{computer_rows, state, Access, Command};
use runner_app::ui::ButtonVariant;
use runner_core::remote::{Computer, PairedDevice, RemoteStatus, RemoteTrust, RouteKind};

pub(crate) use actions::StagedShellPlacement;
pub(crate) use model::{Connection, LinkQuality};
pub(crate) use pairing::PairDialog;
pub(crate) use picker::{
    computer_glyph, AllHostsPickerState, SwitchAllHostsEntry, SwitchComputerEntry,
};
pub(crate) use usage::usage_snapshot;
pub(crate) use workspace::{sidebar_nodes, Item as RemoteItem, RemoteWindow};

#[derive(Clone)]
struct PendingRemoteArchive {
    token: u64,
    computer: String,
    sessions: Vec<String>,
    missions: Vec<String>,
}

pub(crate) struct RemoteClient {
    pub(crate) ui: ClientUi,
    workspace: Option<RemoteWindow>,
    next_archive_token: u64,
    pending_archives: Vec<PendingRemoteArchive>,
    observed_reset_epoch: u64,
    app_store: Entity<AppStore>,
    root_focus: FocusHandle,
    usage_popover: Option<usage::UsageWatch>,
    _subscriptions: [Subscription; 2],
}

impl RemoteClient {
    pub(crate) fn new(
        app_store: Entity<AppStore>,
        root_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) -> Self {
        let clients = app_store.read(cx).remote_clients.clone();
        let observed_reset_epoch = clients.read(cx).reset_epoch();
        let subscription = cx.observe_in(&clients, window, |root, clients, window, cx| {
            let reset_epoch = clients.read(cx).reset_epoch();
            if reset_epoch != root.remote_client.observed_reset_epoch {
                root.remote_client.observed_reset_epoch = reset_epoch;
                root.remote_client
                    .close_computer_route_page(Some(window), cx);
                root.remote_client.clear_computer_menus(cx);
                if root.remote_client.ui.pair.take().is_some() {
                    root.remote_client.ui.pair_generation += 1;
                }
                root.remote_client.ui.picker_open = false;
                root.remote_client.ui.picker_signed_in = false;
                if root.remote_client.is_active() {
                    root.return_to_this_computer(window, cx);
                }
            }
            let forgotten = root.remote_client.workspace.as_ref().is_some_and(|remote| {
                clients.read(cx).connection(&remote.computer.id) == Connection::Forgotten
            });
            root.remote_client.prune_computer_route_page(cx);
            root.remote_client.prune_stale_computer_menus(cx);
            root.reconcile_all_hosts_availability(window, cx);
            root.sync_all_hosts_follows(cx);
            root.sync_remote_state(cx);
            if root.all_hosts_mode {
                root.sidebar.update(cx, |_, cx| cx.notify());
                root.sync_sidebar_shortcut_rows(cx);
                if let Some(region) = root.render_regions.get("sidebar") {
                    region.update(cx, |_, cx| cx.notify());
                }
            }
            if root.route == crate::surfaces::AppRoute::Settings && forgotten {
                root.return_to_this_computer(window, cx);
            }
        });
        let latency_subscription =
            cx.subscribe(&clients, |root, _, update: &model::LatencyUpdate, cx| {
                let viewing = root
                    .remote_client
                    .workspace
                    .as_ref()
                    .is_some_and(|remote| remote.computer.id == update.computer);
                let viewing_settings = root.route == crate::surfaces::AppRoute::Settings
                    && root.settings_page.pane
                        == crate::surfaces::settings::page::SettingsPane::Remote
                    && root
                        .remote_client
                        .ui
                        .computer_page
                        .as_ref()
                        .is_some_and(|page| page.computer_id == update.computer);
                let viewing_sidebar_settings = root.route == crate::surfaces::AppRoute::Settings
                    && root.settings_page.pane
                        == crate::surfaces::settings::page::SettingsPane::Sidebar
                    && root.settings_page.sidebar.editing
                        == crate::app_settings::PresetKind::AllHosts;
                if root.all_hosts_mode && update.quality_changed {
                    root.sidebar.update(cx, |_, cx| cx.notify());
                    if let Some(region) = root.render_regions.get("sidebar") {
                        region.update(cx, |_, cx| cx.notify());
                    }
                }
                if root.all_hosts_mode
                    && root
                        .command_palette
                        .read(cx)
                        .is_open_in(crate::surfaces::command_palette::PaletteScope::SwitchComputer)
                {
                    root.sync_palette_context(cx);
                }
                if (viewing && (update.quality_changed || root.remote_client.ui.picker_open))
                    || (root.all_hosts_mode && root.remote_client.ui.picker_open)
                    || viewing_settings
                    || viewing_sidebar_settings
                {
                    cx.notify();
                }
            });
        Self {
            ui: ClientUi::new(cx),
            workspace: None,
            next_archive_token: 0,
            pending_archives: Vec::new(),
            observed_reset_epoch,
            usage_popover: None,
            app_store,
            root_focus,
            _subscriptions: [subscription, latency_subscription],
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.workspace.is_some()
    }
    pub(crate) fn is_local(&self) -> bool {
        !self.is_active()
    }
    pub(crate) fn workspace_has_only_relay_route(&self) -> bool {
        self.workspace.as_ref().is_some_and(|remote| {
            remote.computer.lan_endpoint.is_none() && remote.computer.tailscale_endpoint.is_none()
        })
    }
    pub(crate) fn active_computer_name(&self) -> Option<&str> {
        self.workspace
            .as_ref()
            .map(|remote| remote.computer.name.as_str())
            .filter(|name| !name.is_empty())
    }
    #[cfg(test)]
    pub(crate) fn workspace(&self) -> Option<&RemoteWindow> {
        self.workspace.as_ref()
    }
    #[cfg(test)]
    pub(crate) fn workspace_mut(&mut self) -> Option<&mut RemoteWindow> {
        self.workspace.as_mut()
    }
    pub(crate) fn disconnect(&mut self) {
        self.workspace = None;
        self.pending_archives.clear();
        self.usage_popover = None;
    }

    pub(crate) fn has_pending_archive(
        &self,
        sessions: &[String],
        missions: &[String],
        cx: &App,
    ) -> bool {
        let Some(remote) = self.workspace.as_ref() else {
            return false;
        };
        self.has_pending_archive_for(&remote.computer.id, sessions, missions, cx)
    }

    pub(crate) fn has_pending_archive_for(
        &self,
        computer: &str,
        sessions: &[String],
        missions: &[String],
        cx: &App,
    ) -> bool {
        let active_sidebar = self
            .workspace
            .as_ref()
            .filter(|remote| remote.computer.id == computer)
            .map(|remote| remote.sidebar.read(cx));
        sessions.iter().any(|id| {
            active_sidebar.is_some_and(|sidebar| sidebar.session_archiving(id))
                || self.pending_archives.iter().any(|entry| {
                    entry.computer == computer && entry.sessions.iter().any(|item| item == id)
                })
        }) || missions.iter().any(|id| {
            active_sidebar.is_some_and(|sidebar| sidebar.mission_archiving(id))
                || self.pending_archives.iter().any(|entry| {
                    entry.computer == computer && entry.missions.iter().any(|item| item == id)
                })
        })
    }

    pub(crate) fn begin_pending_archive(
        &mut self,
        sessions: &[String],
        missions: &[String],
        cx: &mut Context<NativeRoot>,
    ) -> Option<u64> {
        let computer = self.workspace.as_ref()?.computer.id.clone();
        self.begin_pending_archive_for(&computer, sessions, missions, cx)
    }

    pub(crate) fn begin_pending_archive_for(
        &mut self,
        computer: &str,
        sessions: &[String],
        missions: &[String],
        cx: &mut Context<NativeRoot>,
    ) -> Option<u64> {
        if (sessions.is_empty() && missions.is_empty())
            || self.has_pending_archive_for(computer, sessions, missions, cx)
        {
            return None;
        }
        let newly_marked_missions = match self
            .workspace
            .as_ref()
            .filter(|remote| remote.computer.id == computer)
        {
            Some(remote) => {
                let sidebar = remote.sidebar.read(cx);
                missions
                    .iter()
                    .filter(|id| !sidebar.mission_archiving(id))
                    .cloned()
                    .collect::<Vec<_>>()
            }
            None => missions.to_vec(),
        };
        let token = self.next_archive_token;
        self.next_archive_token = self.next_archive_token.wrapping_add(1);
        self.pending_archives.push(PendingRemoteArchive {
            token,
            computer: computer.to_owned(),
            sessions: sessions.to_vec(),
            missions: newly_marked_missions.clone(),
        });
        if let Some(remote) = self
            .workspace
            .as_ref()
            .filter(|remote| remote.computer.id == computer)
        {
            remote.sidebar.update(cx, |sidebar, cx| {
                sidebar.begin_archiving(sessions, &newly_marked_missions, cx);
            });
        }
        Some(token)
    }

    pub(crate) fn pending_archive_sets(
        &self,
    ) -> HashMap<String, (HashSet<String>, HashSet<String>)> {
        let mut sets: HashMap<String, (HashSet<String>, HashSet<String>)> = HashMap::new();
        for entry in &self.pending_archives {
            let (sessions, missions) = sets.entry(entry.computer.clone()).or_default();
            sessions.extend(entry.sessions.iter().cloned());
            missions.extend(entry.missions.iter().cloned());
        }
        sets
    }

    pub(crate) fn pending_archive_computers(&self) -> Vec<String> {
        let mut computers = Vec::new();
        for entry in &self.pending_archives {
            if !computers.contains(&entry.computer) {
                computers.push(entry.computer.clone());
            }
        }
        computers
    }

    pub(crate) fn finish_pending_archive(&mut self, token: u64, cx: &mut Context<NativeRoot>) {
        let Some(pos) = self
            .pending_archives
            .iter()
            .position(|entry| entry.token == token)
        else {
            return;
        };
        let removed = self.pending_archives.remove(pos);
        let clear_sessions = removed
            .sessions
            .into_iter()
            .filter(|id| {
                !self.pending_archives.iter().any(|entry| {
                    entry.computer == removed.computer
                        && entry.sessions.iter().any(|item| item == id)
                })
            })
            .collect::<Vec<_>>();
        let clear_missions = removed
            .missions
            .into_iter()
            .filter(|id| {
                !self.pending_archives.iter().any(|entry| {
                    entry.computer == removed.computer
                        && entry.missions.iter().any(|item| item == id)
                })
            })
            .collect::<Vec<_>>();
        if let Some(remote) = self
            .workspace
            .as_ref()
            .filter(|remote| remote.computer.id == removed.computer)
        {
            remote.sidebar.update(cx, |sidebar, cx| {
                sidebar.end_archiving(&clear_sessions, &clear_missions, cx);
            });
        }
    }

    pub(crate) fn clear_pending_archives_for(
        &mut self,
        computer: &str,
        cx: &mut Context<NativeRoot>,
    ) {
        let mut clear_sessions = Vec::new();
        let mut clear_missions = Vec::new();
        self.pending_archives.retain(|entry| {
            if entry.computer == computer {
                clear_sessions.extend(entry.sessions.iter().cloned());
                clear_missions.extend(entry.missions.iter().cloned());
                false
            } else {
                true
            }
        });
        if clear_sessions.is_empty() && clear_missions.is_empty() {
            return;
        }
        if let Some(remote) = self
            .workspace
            .as_ref()
            .filter(|remote| remote.computer.id == computer)
        {
            remote.sidebar.update(cx, |sidebar, cx| {
                sidebar.end_archiving(&clear_sessions, &clear_missions, cx);
            });
        }
    }

    fn restore_pending_archive_marks(
        &self,
        computer: &str,
        sidebar: &Entity<Sidebar>,
        cx: &mut Context<NativeRoot>,
    ) {
        let mut sessions = Vec::new();
        let mut missions = Vec::new();
        for entry in &self.pending_archives {
            if entry.computer == computer {
                sessions.extend(entry.sessions.iter().cloned());
                missions.extend(entry.missions.iter().cloned());
            }
        }
        if sessions.is_empty() && missions.is_empty() {
            return;
        }
        sidebar.update(cx, |sidebar, cx| {
            sidebar.begin_archiving(&sessions, &missions, cx);
        });
    }
    pub(crate) fn client(&self, cx: &App) -> crate::surfaces::front_page::FrontPageClient {
        self.workspace
            .as_ref()
            .map(|remote| remote.front_page.clone())
            .unwrap_or_else(|| {
                crate::surfaces::front_page::FrontPageClient::local(self.core(cx).clone())
            })
    }
    fn core<'a>(&self, cx: &'a App) -> &'a DaemonClient {
        &self.app_store.read(cx).client
    }
    fn settings<'a>(&self, cx: &'a App) -> &'a AppSettings {
        &self.app_store.read(cx).settings
    }
    fn terminal_style(&self, cx: &App) -> crate::terminal::element::TerminalStyle {
        let mut style = crate::surfaces::app_shell::terminal_style_for(self.settings(cx), cx);
        if let Some(palette) = self.remote_terminal_palette(cx) {
            style.palette = palette;
        }
        style
    }
}

#[derive(Default)]
pub(crate) struct RemoteSelection {
    fingerprint: String,
    active: Option<RemoteItem>,
    layouts: HashMap<String, PaneLayout>,
    pub(crate) mission_state: Option<crate::surfaces::mission_workspace::RemoteMissionSnapshot>,
}

pub(crate) struct CachedComputerMenu {
    pub(crate) menu: Entity<PopoverMenu>,
    menu_key: String,
    computer_id: Option<String>,
    incoming_target: Option<String>,
}

pub(crate) struct ClientUi {
    pub(crate) picker_open: bool,
    pub(crate) picker_signed_in: bool,
    pub(crate) picker_focus: FocusHandle,
    pub(crate) host_focus: FocusHandle,
    pub(crate) anchor: Option<Bounds<Pixels>>,
    pub(crate) footer_left: Option<Pixels>,
    pub(crate) pair: Option<PairDialog>,
    pub(crate) computer_page: Option<route_controls::ComputerRoutePage>,
    pub(crate) route_controls_generation: u64,
    pub(crate) hovered_peer: Option<String>,
    menus: std::cell::RefCell<HashMap<String, CachedComputerMenu>>,
    pub(crate) pair_generation: u64,
    pub(crate) epoch: u64,
    pub(crate) selections: HashMap<String, RemoteSelection>,
}
impl ClientUi {
    pub(crate) fn new(cx: &mut Context<NativeRoot>) -> Self {
        Self {
            picker_focus: cx.focus_handle(),
            host_focus: cx.focus_handle(),
            picker_open: false,
            picker_signed_in: false,
            anchor: None,
            footer_left: None,
            pair: None,
            computer_page: None,
            route_controls_generation: 0,
            hovered_peer: None,
            menus: Default::default(),
            pair_generation: 0,
            epoch: 0,
            selections: HashMap::new(),
        }
    }
}

pub(crate) fn label(key: &str, computer: &str) -> String {
    crate::i18n::tf(key, &[("computer", computer.into())])
}
fn icon(path: &'static str, color: gpui::Hsla) -> gpui::Svg {
    svg()
        .path(path)
        .size(rems(14. / 16.))
        .flex_none()
        .text_color(color)
}
fn status_label(computer: &Computer, connected: bool) -> String {
    if computer.is_self {
        return crate::i18n::text("client.access_self").into();
    }
    if connected {
        return crate::i18n::text("client.connected_here").into();
    }
    if computer.online {
        return crate::i18n::text("client.online").into();
    }
    computer
        .last_seen_at
        .as_ref()
        .map(|last| crate::i18n::tf("client.offline_seen", &[("time", seen_time(last))]))
        .unwrap_or_else(|| crate::i18n::text("client.offline").into())
}

fn device_status(device: &PairedDevice, connected: bool) -> String {
    if connected {
        return crate::i18n::text("client.connected_here").into();
    }
    let time = runner_app::text_util::format_relative_time(device.last_seen_at, chrono::Utc::now());
    crate::i18n::tf("client.offline_seen", &[("time", time)])
}

fn seen_time(value: &str) -> String {
    let Ok(time) = chrono::DateTime::parse_from_rfc3339(value) else {
        return value.into();
    };
    runner_app::text_util::format_relative_time(
        time.with_timezone(&chrono::Utc),
        chrono::Utc::now(),
    )
}

pub(crate) fn short_route_text(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Lan => crate::i18n::text("remote.lan_short"),
        RouteKind::Tailscale => crate::i18n::text("remote.route_tailscale"),
        RouteKind::Relay => crate::i18n::text("remote.relay_short"),
    }
}

pub(crate) fn route_icon_path(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Lan => "wifi.svg",
        RouteKind::Tailscale => "network.svg",
        RouteKind::Relay => "cloud.svg",
    }
}

fn route_pill_tint(state: LinkState, outgoing: Option<RouteKind>) -> Option<gpui::Hsla> {
    match (state, outgoing) {
        (LinkState::Active, Some(_)) | (_, Some(RouteKind::Lan)) => Some(theme::accent()),
        (_, Some(RouteKind::Tailscale)) => Some(theme::info()),
        _ => None,
    }
}

fn row_warning_diagnostic(
    computer: &Computer,
    active_route: Option<RouteKind>,
) -> Option<(RouteKind, &runner_core::remote::DirectRouteDiagnostic)> {
    let policy = computer.route_override.as_ref();
    let order = match policy {
        Some(p) if !p.use_default && !p.order.is_empty() => RouteKind::normalize_priority(&p.order),
        _ => RouteKind::default_priority(),
    };
    let disabled = policy.map(|p| p.disabled.as_slice()).unwrap_or(&[]);
    for route in order {
        if route == RouteKind::Relay || disabled.contains(&route) || active_route == Some(route) {
            continue;
        }
        let (endpoint, diagnostic) = match route {
            RouteKind::Lan => (&computer.lan_endpoint, computer.lan_diagnostic.as_ref()),
            RouteKind::Tailscale => (
                &computer.tailscale_endpoint,
                computer.tailscale_diagnostic.as_ref(),
            ),
            RouteKind::Relay => continue,
        };
        if endpoint.is_some() {
            if let Some(diag) = diagnostic.filter(|d| d.manual_or_explicit) {
                return Some((route, diag));
            }
        }
    }
    None
}

fn primary_display_route(computer: &Computer) -> RouteKind {
    let policy = computer.route_override.as_ref();
    let order = match policy {
        Some(p) if !p.use_default && !p.order.is_empty() => RouteKind::normalize_priority(&p.order),
        _ => RouteKind::default_priority(),
    };
    let disabled = policy.map(|p| p.disabled.as_slice()).unwrap_or(&[]);
    for route in order {
        if disabled.contains(&route) {
            continue;
        }
        let configured = match route {
            RouteKind::Lan => computer.lan_endpoint.is_some(),
            RouteKind::Tailscale => computer.tailscale_endpoint.is_some(),
            RouteKind::Relay => computer.relay_host_id.is_some(),
        };
        if configured {
            return route;
        }
    }
    RouteKind::Relay
}

fn warning_badge_label(
    route: RouteKind,
    kind: runner_core::remote::DirectProbeFailureKind,
) -> String {
    let key = match kind {
        runner_core::remote::DirectProbeFailureKind::TimedOut => "remote.badge_timed_out",
        runner_core::remote::DirectProbeFailureKind::ConnectionRefused => "remote.badge_refused",
        runner_core::remote::DirectProbeFailureKind::HostMismatch => "remote.badge_mismatch",
        runner_core::remote::DirectProbeFailureKind::Unreachable => "remote.badge_unreachable",
    };
    crate::i18n::tf(key, &[("route", short_route_text(route).to_owned())])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkState {
    Active,
    Degraded,
    Reconnecting,
    Revoked,
    Online,
    Unpaired,
    TurnedOff,
    Offline,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PeerLink {
    pub route: RouteKind,
    pub state: LinkState,
    pub access: Access,
    pub outgoing_rtt: Option<u64>,
    pub warning: Option<(RouteKind, runner_core::remote::DirectProbeFailureKind)>,
    pub outgoing: Option<RouteKind>,
    pub turned_off: bool,
    pub incoming_allowed: bool,
}

impl PeerLink {
    pub fn graph_rtt(self) -> Option<u64> {
        self.outgoing_rtt
            .filter(|_| self.outgoing == Some(self.route))
    }

    pub fn connected(self) -> bool {
        matches!(self.state, LinkState::Active | LinkState::Degraded)
    }

    pub fn attention(self) -> bool {
        matches!(
            self.state,
            LinkState::Degraded | LinkState::Reconnecting | LinkState::Revoked
        )
    }

    #[cfg(test)]
    pub(crate) fn resolve_for_test(
        row: &model::ComputerRow,
        _priority: &[RouteKind],
        clients: &model::ClientState,
    ) -> Self {
        Self::resolve(row, clients)
    }

    fn resolve(row: &model::ComputerRow, clients: &model::ClientState) -> Self {
        let computer = row.computer;
        let tracked = computer.and_then(|c| clients.tracked_connection(&c.id));
        let revoked = tracked == Some(Connection::Revoked)
            || computer.is_some_and(|c| clients.changed_identities.contains(&c.id));
        let incoming_allowed = !row.devices.is_empty();
        let turned_off = !revoked && computer.is_some_and(|c| c.paired && c.is_turned_off())
            || (!revoked && tracked == Some(Connection::TurnedOff));
        let outgoing = if turned_off {
            None
        } else {
            computer.and_then(|c| {
                if tracked.is_some_and(|state| state != Connection::Connected) {
                    return None;
                }
                clients.active_route(&c.id).or(c.active_route)
            })
        };
        let incoming = row.devices.iter().find(|device| device.connected);
        let incoming_route = incoming.and_then(|device| device.connected_route);
        // A single card represents both directions. Never attach an outbound relay RTT to an inbound direct link.
        let route = outgoing
            .filter(|r| *r != RouteKind::Relay)
            .or(incoming_route)
            .or(outgoing)
            .unwrap_or_else(|| {
                computer.map_or(RouteKind::Relay, |c| {
                    if turned_off {
                        if c.lan_endpoint.is_some() {
                            RouteKind::Lan
                        } else if c.tailscale_endpoint.is_some() {
                            RouteKind::Tailscale
                        } else {
                            RouteKind::Relay
                        }
                    } else if c.online && c.relay_host_id.is_some() {
                        RouteKind::Relay
                    } else {
                        primary_display_route(c)
                    }
                })
            });
        let outgoing_rtt = computer.filter(|_| outgoing.is_some()).and_then(|c| {
            clients.latency(&c.id).or_else(|| {
                (c.active_route == outgoing)
                    .then_some(c.active_rtt_ms)
                    .flatten()
                    .map(u64::from)
            })
        });
        let warning = if turned_off {
            None
        } else {
            computer.filter(|c| c.paired).and_then(|c| {
                row_warning_diagnostic(c, outgoing).map(|(failed, diag)| (failed, diag.kind))
            })
        };
        let quality = computer
            .filter(|_| outgoing.is_some())
            .map_or(LinkQuality::Good, |c| clients.link_quality(&c.id));
        let access = if turned_off && incoming.is_some() {
            Access::Incoming
        } else {
            row.access
        };
        let state = if revoked {
            LinkState::Revoked
        } else if turned_off && incoming.is_none() {
            LinkState::TurnedOff
        } else if !turned_off && tracked == Some(Connection::Reconnecting) {
            LinkState::Reconnecting
        } else if outgoing.is_some() || incoming.is_some() {
            if warning.is_some()
                || outgoing_rtt.map_or(quality, |ms| quality.after(ms)) != LinkQuality::Good
            {
                LinkState::Degraded
            } else {
                LinkState::Active
            }
        } else if computer.is_some_and(|c| c.online) {
            if row.access == Access::Unpaired {
                LinkState::Unpaired
            } else {
                LinkState::Online
            }
        } else {
            LinkState::Offline
        };
        Self {
            route,
            state,
            access,
            outgoing_rtt,
            warning,
            outgoing,
            turned_off,
            incoming_allowed,
        }
    }
}

pub(crate) struct SettingsPeer<'a> {
    pub row: model::ComputerRow<'a>,
    pub link: PeerLink,
    pub anchor: gpui::ScrollAnchor,
}

impl SettingsPeer<'_> {
    pub fn name(&self) -> &str {
        self.row
            .computer
            .map(|c| c.name.as_str())
            .unwrap_or_else(|| model::device_title(self.row.devices[0]))
    }

    pub fn icon(&self) -> &'static str {
        self.row
            .devices
            .first()
            .map_or("monitor.svg", |device| model::device_icon(device))
    }

    pub fn key(&self) -> &str {
        self.row
            .computer
            .map(|c| c.id.as_str())
            .unwrap_or_else(|| self.row.devices[0].fingerprint.as_str())
    }

    pub fn paired_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        if let Some(device) = self.row.devices.first() {
            return Some(device.paired_at);
        }
        self.row
            .computer
            .and_then(|c| c.paired_at.as_deref())
            .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
            .map(|dt| dt.with_timezone(&chrono::Utc))
    }

    pub fn last_seen(&self) -> Option<String> {
        self.row
            .computer
            .and_then(|c| c.last_seen_at.as_deref())
            .map(seen_time)
            .or_else(|| {
                self.row.devices.first().map(|d| {
                    runner_app::text_util::format_relative_time(d.last_seen_at, chrono::Utc::now())
                })
            })
    }
}

fn peer_status_rank(state: LinkState) -> u8 {
    match state {
        LinkState::Active | LinkState::Degraded => 0,
        LinkState::Online | LinkState::Unpaired | LinkState::Reconnecting | LinkState::Revoked => 1,
        LinkState::Offline | LinkState::TurnedOff => 2,
    }
}

fn format_inline_paired_time(at: chrono::DateTime<chrono::Utc>) -> String {
    let local = at
        .with_timezone(&chrono::Local)
        .format(crate::i18n::text("date.recent"))
        .to_string();
    crate::i18n::tf("remote.paired_at", &[("time", local)])
}

pub(crate) fn settings_peers<'a>(
    computers: &'a [Computer],
    trust: &'a RemoteTrust,
    device_matches: &std::collections::HashMap<String, String>,
    clients: &model::ClientState,
    scroll: &gpui::ScrollHandle,
) -> Vec<SettingsPeer<'a>> {
    let mut peers: Vec<SettingsPeer<'a>> = computer_rows(computers, trust, device_matches)
        .into_iter()
        .filter(|row| row.access != Access::This)
        .map(|row| SettingsPeer {
            link: PeerLink::resolve(&row, clients),
            row,
            anchor: gpui::ScrollAnchor::for_handle(scroll.clone()),
        })
        .collect();
    peers.sort_by(|a, b| {
        peer_status_rank(a.link.state)
            .cmp(&peer_status_rank(b.link.state))
            .then_with(|| a.name().to_lowercase().cmp(&b.name().to_lowercase()))
            .then_with(|| b.paired_at().cmp(&a.paired_at()))
            .then_with(|| a.key().cmp(b.key()))
    });
    peers
}

pub(super) fn revoke_error_toast(
    error: &runner_core::protocol::ClientError,
    trust_refreshed: bool,
) -> String {
    if error.message.to_ascii_lowercase().contains("timed out") {
        if trust_refreshed {
            crate::i18n::text("remote.revoke_timeout_refreshed").to_string()
        } else {
            crate::i18n::text("remote.revoke_timeout_refresh_failed").to_string()
        }
    } else if !error.message.trim().is_empty() {
        error.message.clone()
    } else {
        crate::i18n::text("client.action_failed").to_string()
    }
}

pub(super) fn spawn_guarded_trust_and_matches_refresh(
    store: Entity<crate::app_store::AppStore>,
    client: DaemonClient,
    cx: &mut Context<NativeRoot>,
) {
    let token = store.read(cx).begin_remote_matches_fetch();
    let task = cx.background_spawn(async move {
        (
            client.remote_trust().ok(),
            client.remote_device_matches().ok(),
        )
    });
    cx.spawn(async move |weak, cx| {
        let (trust, matches) = task.await;
        let _ = weak.update(cx, |_root, cx| {
            store.update(cx, |store, cx| {
                store.apply_guarded_remote_refresh(token, trust, matches);
                cx.notify();
            });
        });
    })
    .detach();
}

pub(crate) fn spawn_revoke_incoming_device(
    store: Entity<crate::app_store::AppStore>,
    client: DaemonClient,
    computer_id: Option<&str>,
    target_fp: String,
    page_gen: Option<u64>,
    cx: &mut Context<NativeRoot>,
) -> bool {
    if !verify_revoke_target(store.read(cx), computer_id, &target_fp) {
        spawn_guarded_trust_and_matches_refresh(store, client, cx);
        return false;
    }
    #[cfg(test)]
    let revoke_reply_gate = store.update(cx, |store, _| store.revoke_reply_gate.take());
    store.update(cx, |store, cx| {
        store.clear_remote_device_match_for_device(&target_fp);
        cx.notify();
    });
    let token = store.read(cx).begin_remote_matches_fetch();
    let task = cx.background_spawn(async move {
        match client.remote_revoke_device_with_coverage(target_fp) {
            Ok(result) => {
                let matches = client.remote_device_matches().ok();
                Ok((result, matches))
            }
            Err(error) => {
                let trust = client.remote_trust().ok();
                let matches = client.remote_device_matches().ok();
                Err((error, trust, matches))
            }
        }
    });
    cx.spawn(async move |weak, cx| {
        let result = task.await;
        #[cfg(test)]
        let _gate_ack = if let Some(gate) = revoke_reply_gate {
            Some(gate.wait().await)
        } else {
            None
        };
        let _ = weak.update(cx, |root, cx| {
            if let Some(page_gen) = page_gen {
                if let Some(page) = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_mut()
                    .filter(|p| p.generation == page_gen)
                {
                    page.revoking_incoming = false;
                }
            }
            match result {
                Ok((revoked, matches)) => {
                    let installation_blocked = revoked.installation_blocked;
                    store.update(cx, |store, cx| {
                        store.apply_guarded_remote_refresh(token, Some(revoked.trust), matches);
                        cx.notify();
                    });
                    if !installation_blocked {
                        root.show_toast(
                            crate::i18n::text("remote.revoke_key_only_notice"),
                            crate::toast::ToastTone::Info,
                            cx,
                        );
                    }
                }
                Err((error, trust, matches)) => {
                    let trust_refreshed = trust.is_some();
                    store.update(cx, |store, cx| {
                        store.apply_guarded_remote_refresh(token, trust, matches);
                        cx.notify();
                    });
                    root.show_toast(
                        revoke_error_toast(&error, trust_refreshed),
                        crate::toast::ToastTone::Error,
                        cx,
                    );
                }
            }
            cx.notify();
        });
    })
    .detach();
    true
}

pub(super) fn verify_revoke_target(
    store: &crate::app_store::AppStore,
    computer_id: Option<&str>,
    fingerprint: &str,
) -> bool {
    let trust_unique = store.remote_trust.as_ref().is_some_and(|trust| {
        trust
            .devices
            .iter()
            .filter(|device| device.fingerprint == fingerprint)
            .count()
            == 1
    });
    if !trust_unique {
        return false;
    }
    if let Some(computer_id) = computer_id {
        store
            .remote_device_matches
            .get(computer_id)
            .map(String::as_str)
            == Some(fingerprint)
            && store
                .remote_device_matches
                .values()
                .filter(|fp| fp.as_str() == fingerprint)
                .count()
                == 1
    } else {
        !store
            .remote_device_matches
            .values()
            .any(|fp| fp == fingerprint)
    }
}

#[derive(Clone, Copy)]
enum ComputerMenuAction {
    PairPin,
    UsePairingLink,
    Revoke,
    Forget,
}

impl RemoteClient {
    pub(crate) fn clear_computer_menus(&mut self, cx: &mut Context<NativeRoot>) {
        let menus: Vec<Entity<PopoverMenu>> = self
            .ui
            .menus
            .borrow_mut()
            .drain()
            .map(|(_, entry)| entry.menu)
            .collect();
        let mut closed_any = false;
        for menu in menus {
            if menu.read(cx).is_open() {
                menu.update(cx, |menu, cx| menu.close(cx));
                closed_any = true;
            }
        }
        if closed_any {
            cx.notify();
        }
    }

    pub(crate) fn prune_stale_computer_menus(&mut self, cx: &mut Context<NativeRoot>) {
        if self.ui.menus.borrow().is_empty() {
            return;
        }
        let store = self.app_store.read(cx);
        let trust = store.remote_trust.as_ref();
        let device_matches = &store.remote_device_matches;
        let clients_entity = store.remote_clients.clone();
        let computers = &clients_entity.read(cx).computers;

        let stale_keys: Vec<String> = self
            .ui
            .menus
            .borrow()
            .iter()
            .filter_map(|(cache_key, entry)| {
                let still_valid = match (&entry.computer_id, &entry.incoming_target) {
                    (Some(cid), expected_incoming) => {
                        let computer = computers.iter().find(|c| c.id == *cid);
                        let current_incoming = computer.and_then(|c| {
                            let devices = trust.map_or_else(Vec::new, |trust| {
                                model::incoming_devices(c, computers, trust, device_matches)
                            });
                            (devices.len() == 1).then(|| devices[0].fingerprint.clone())
                        });
                        let target_valid = expected_incoming
                            .as_deref()
                            .is_none_or(|fp| verify_revoke_target(store, Some(cid), fp));
                        computer.is_some() && current_incoming == *expected_incoming && target_valid
                    }
                    (None, Some(fp)) => verify_revoke_target(store, None, fp),
                    (None, None) => false,
                };
                (!still_valid).then(|| cache_key.clone())
            })
            .collect();

        if stale_keys.is_empty() {
            return;
        }
        let mut closed_any = false;
        for key in stale_keys {
            if let Some(entry) = self.ui.menus.borrow_mut().remove(&key) {
                if entry.menu.read(cx).is_open() {
                    entry.menu.update(cx, |menu, cx| menu.close(cx));
                    closed_any = true;
                }
            }
        }
        if closed_any {
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn cached_computer_menus(&self) -> Vec<(String, Entity<PopoverMenu>)> {
        self.ui
            .menus
            .borrow()
            .iter()
            .map(|(k, entry)| (k.clone(), entry.menu.clone()))
            .collect()
    }

    pub(crate) fn refresh_computers(&self, cx: &mut Context<NativeRoot>) {
        state(&self.app_store, cx).update(cx, |state, cx| state.refresh(cx));
    }
    fn computer_menu(
        &self,
        computer: Option<&Computer>,
        devices: &[&PairedDevice],
        in_settings: bool,
        cx: &mut Context<NativeRoot>,
    ) -> Option<Entity<PopoverMenu>> {
        let incoming_target = (devices.len() == 1).then(|| devices[0].fingerprint.clone());
        let outgoing = computer.filter(|c| c.paired).cloned();
        let signed_in = self.app_store.read(cx).remote_signed_in();
        let unpaired_relay = if in_settings && signed_in {
            computer
                .filter(|c| !c.is_self && !c.paired && c.relay_host_id.is_some())
                .cloned()
        } else {
            None
        };
        if incoming_target.is_none() && outgoing.is_none() && unpaired_relay.is_none() {
            return None;
        }
        let key = computer
            .map(|c| c.id.clone())
            .or_else(|| incoming_target.clone())
            .unwrap_or_default();
        let menu_key = format!(
            "computer-menu-{}-{key}",
            if in_settings { "settings" } else { "picker" }
        );
        let owner = cx.weak_entity();
        let header_fingerprint: Option<(&'static str, String)> = if let Some(fp) = &incoming_target
        {
            Some(("remote.incoming_fingerprint", fp.clone()))
        } else if in_settings {
            computer
                .map(|c| c.fingerprint.clone())
                .filter(|fp| !fp.is_empty())
                .map(|fp| ("remote.computer_fingerprint", fp))
        } else {
            None
        };
        let is_custom_routes = outgoing
            .as_ref()
            .and_then(|c| c.route_override.as_ref())
            .is_some_and(|p| !p.is_default());
        let lan_ep_key = outgoing
            .as_ref()
            .and_then(|c| c.lan_endpoint.as_ref())
            .map(|ep| format!("{}:{}", ep.address, ep.port))
            .unwrap_or_default();
        let ts_ep_key = outgoing
            .as_ref()
            .and_then(|c| c.tailscale_endpoint.as_ref())
            .map(|ep| format!("{}:{}", ep.address, ep.port))
            .unwrap_or_default();

        let mut items = Vec::new();
        let mut actions: Vec<Option<ComputerMenuAction>> = Vec::new();
        if let Some((label_key, fp)) = &header_fingerprint {
            items.push(
                UiMenuItem::new(crate::i18n::message(label_key))
                    .description(fp.clone())
                    .header(),
            );
            actions.push(None);
        }
        let mut had_section = false;
        if unpaired_relay.is_some() {
            if incoming_target.is_some() {
                items.push(
                    UiMenuItem::new(crate::i18n::message("client.pair_with_pin"))
                        .icon("key-round.svg")
                        .separator_before(header_fingerprint.is_some()),
                );
                actions.push(Some(ComputerMenuAction::PairPin));
                items.push(
                    UiMenuItem::new(crate::i18n::message("client.use_pairing_link_menu"))
                        .icon("link-2.svg"),
                );
                actions.push(Some(ComputerMenuAction::UsePairingLink));
            } else {
                items.push(
                    UiMenuItem::new(crate::i18n::message("client.use_pairing_link_menu"))
                        .icon("link-2.svg")
                        .separator_before(header_fingerprint.is_some()),
                );
                actions.push(Some(ComputerMenuAction::UsePairingLink));
            }
            had_section = true;
        }
        if incoming_target.is_some() {
            items.push(
                UiMenuItem::new(crate::i18n::message(if in_settings {
                    "remote.revoke_incoming"
                } else {
                    "remote.revoke"
                }))
                .icon("shield-x.svg")
                .separator_before(had_section || header_fingerprint.is_some()),
            );
            actions.push(Some(ComputerMenuAction::Revoke));
        }
        if outgoing.is_some() {
            items.push(
                UiMenuItem::new(crate::i18n::message(if in_settings {
                    "remote.forget_computer"
                } else {
                    "client.forget"
                }))
                .icon("unplug.svg")
                .destructive(in_settings)
                .separator_before(had_section && incoming_target.is_none()),
            );
            actions.push(Some(ComputerMenuAction::Forget));
        }
        let cache_key = format!(
            "{menu_key}-{}-{}-{}-{}-{}-{}-{}-{}",
            incoming_target.as_deref().unwrap_or(""),
            outgoing.is_some(),
            unpaired_relay.is_some(),
            is_custom_routes,
            lan_ep_key,
            ts_ep_key,
            header_fingerprint.as_ref().map(|(k, _)| *k).unwrap_or(""),
            header_fingerprint
                .as_ref()
                .map(|(_, fp)| fp.as_str())
                .unwrap_or("")
        );
        let cached_computer_id = computer.map(|c| c.id.clone());
        let cached_incoming_target = incoming_target.clone();
        let target_computer_id = outgoing.as_ref().map(|c| c.id.clone());

        if let Some(existing) = self.ui.menus.borrow().get(&cache_key) {
            return Some(existing.menu.clone());
        }
        let superseded: Vec<Entity<PopoverMenu>> = {
            let mut menus = self.ui.menus.borrow_mut();
            let old_keys: Vec<String> = menus
                .iter()
                .filter(|(k, entry)| *k != &cache_key && entry.menu_key == menu_key)
                .map(|(k, _)| k.clone())
                .collect();
            old_keys
                .into_iter()
                .filter_map(|k| menus.remove(&k).map(|entry| entry.menu))
                .collect()
        };
        for old_menu in superseded {
            if old_menu.read(cx).is_open() {
                old_menu.update(cx, |menu, cx| menu.close(cx));
            }
        }
        let created = cx.new(|cx| {
            let mut menu = PopoverMenu::new(
                menu_key.clone(),
                cx.focus_handle(),
                items,
                Rc::new(move |index, window, cx| {
                    let Some(action) = actions.get(index).copied().flatten() else {
                        return;
                    };
                    let _ = owner.update(cx, |root, cx| match action {
                        ComputerMenuAction::PairPin => {
                            if let Some(target) = &unpaired_relay {
                                root.remote_client.open_computer_pin_pair(
                                    target.clone(),
                                    pairing::Purpose::PairOnly,
                                    window,
                                    cx,
                                );
                            }
                        }
                        ComputerMenuAction::UsePairingLink => {
                            if let Some(target) = &unpaired_relay {
                                root.remote_client.open_computer_explicit_link_pair(
                                    target.clone(),
                                    pairing::Purpose::PairOnly,
                                    window,
                                    cx,
                                );
                            }
                        }
                        ComputerMenuAction::Revoke => {
                            let Some(target_fp) = incoming_target.clone() else {
                                return;
                            };
                            let store = root.app_store.clone();
                            let client = root.core(cx).clone();
                            let _ = spawn_revoke_incoming_device(
                                store,
                                client,
                                target_computer_id.as_deref(),
                                target_fp,
                                None,
                                cx,
                            );
                        }
                        ComputerMenuAction::Forget => {
                            if let Some(computer) = &outgoing {
                                root.app_store.update(cx, |store, cx| {
                                    store.clear_remote_device_match_for_computer(&computer.id);
                                    cx.notify();
                                });
                                state(&root.app_store, cx)
                                    .read(cx)
                                    .send(Command::Forget(computer.id.clone()));
                            }
                        }
                    });
                }),
                cx,
            )
            .trigger_icon("more-horizontal.svg")
            .trigger_tooltip(crate::i18n::message("ui.more_actions"))
            .trigger_size(IconButtonSize::Sm)
            .highlight_trigger_when_open(true);
            if in_settings {
                menu = menu.align_right();
            }
            if header_fingerprint.is_some() || in_settings {
                menu = menu.min_width(px(250.));
            }
            menu
        });
        self.ui.menus.borrow_mut().insert(
            cache_key,
            CachedComputerMenu {
                menu: created.clone(),
                menu_key,
                computer_id: cached_computer_id,
                incoming_target: cached_incoming_target,
            },
        );
        Some(created)
    }

    pub(crate) fn peer_surface(
        &self,
        peer: &SettingsPeer,
        id: &'static str,
        cx: &Context<NativeRoot>,
    ) -> gpui::Stateful<gpui::Div> {
        let key = peer.key().to_owned();
        let highlighted = self.ui.hovered_peer.as_ref() == Some(&key);
        div()
            .id(SharedString::from(format!("{id}-{key}")))
            .when(highlighted, |el| el.bg(theme::surface_selected()))
            .on_hover(cx.listener(move |root, hovered: &bool, _, cx| {
                let current = &mut root.remote_client.ui.hovered_peer;
                if *hovered {
                    *current = Some(key.clone());
                } else if current.as_ref() == Some(&key) {
                    *current = None;
                } else {
                    return;
                }
                cx.notify();
            }))
    }

    pub(crate) fn settings_add_computer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.open_add_computer(pairing::Purpose::PairOnly, window, cx);
    }

    pub(crate) fn peer_action(
        peer: &SettingsPeer,
        pair: bool,
        cx: &Context<NativeRoot>,
    ) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
        Self::peer_action_with_route(peer, pair, None, cx)
    }

    pub(crate) fn peer_action_with_route(
        peer: &SettingsPeer,
        pair: bool,
        expand_route: Option<RouteKind>,
        cx: &Context<NativeRoot>,
    ) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
        let id = peer.row.computer.map(|c| c.id.clone());
        let incoming = peer.row.devices.first().map(|d| d.fingerprint.clone());
        cx.listener(move |root, event: &gpui::ClickEvent, window, cx| {
            let anchor = Bounds::new(event.position(), Default::default());
            if let Some(computer) = id
                .as_ref()
                .and_then(|id| root.remote_client.current_computer_snapshot(id, cx))
            {
                if pair {
                    root.remote_client.open_computer_pair(
                        computer,
                        pairing::Purpose::PairOnly,
                        window,
                        cx,
                    );
                    return;
                }
                if computer.paired {
                    let status = root
                        .app_store
                        .read(cx)
                        .remote_status
                        .clone()
                        .unwrap_or_default();
                    root.remote_client.open_computer_route_page(
                        &computer,
                        &status,
                        expand_route,
                        window,
                        cx,
                    );
                    root.reset_settings_scroll(cx);
                    return;
                }
            }
            if let Some(fingerprint) = &incoming {
                root.open_incoming_routes(fingerprint.clone(), anchor, window, cx);
            }
        })
    }

    fn peer_route(
        &self,
        peer: &SettingsPeer,
        status: &RemoteStatus,
        width: f32,
        has_paired_inline: bool,
        cx: &Context<NativeRoot>,
    ) -> AnyElement {
        let link = peer.link;
        let narrow = width < 560.;
        let compact = width < 460.;
        let mut controls = div()
            .debug_selector(|| "REMOTE_COMPUTER_ROUTE".into())
            .flex()
            .items_center()
            .justify_end()
            .gap(rems(7. / 16.))
            .text_size(theme::text_meta())
            .text_color(theme::muted());
        if link.access == Access::Unpaired || link.state == LinkState::Revoked {
            let pin = peer.row.computer.is_some_and(|c| c.relay_host_id.is_some())
                && crate::surfaces::settings::remote::account::signed_in(status);
            let label = if link.state == LinkState::Revoked {
                "remote.repair"
            } else if pin {
                "client.pair_with_pin"
            } else {
                "client.pair"
            };
            return controls
                .child(
                    div()
                        .id(SharedString::from(format!("pair-{}", peer.key())))
                        .debug_selector(|| "COMPUTER_PAIR_ACTION".into())
                        .cursor_pointer()
                        .rounded_md()
                        .px_2()
                        .py(rems(2. / 16.))
                        .border_1()
                        .border_color(theme::surface_border(theme::accent()))
                        .bg(theme::surface_bg(theme::accent()))
                        .text_color(theme::accent())
                        .hover(|el| el.border_color(theme::accent()))
                        .flex()
                        .items_center()
                        .gap_1()
                        .whitespace_nowrap()
                        .child(icon("key-round.svg", theme::accent()))
                        .child(crate::i18n::text(label))
                        .on_click(Self::peer_action(peer, true, cx)),
                )
                .into_any_element();
        }
        if link.state == LinkState::TurnedOff || (narrow && has_paired_inline) {
            return controls.into_any_element();
        }
        let Some(computer) = peer.row.computer.filter(|c| c.paired && !link.turned_off) else {
            if compact {
                return controls.into_any_element();
            }
            return controls
                .whitespace_nowrap()
                .when(link.state == LinkState::Active, |el| {
                    el.text_color(theme::accent())
                })
                .child(crate::i18n::tf(
                    "remote.route_incoming_text",
                    &[("route", short_route_text(link.route).to_owned())],
                ))
                .into_any_element();
        };
        let route = link
            .outgoing
            .unwrap_or_else(|| primary_display_route(computer));
        let tint = route_pill_tint(link.state, link.outgoing);
        let pill = |key: &str, expand: Option<RouteKind>| {
            let action = Self::peer_action_with_route(peer, false, expand, cx);
            div()
                .id(SharedString::from(format!("route-{key}-{}", computer.id)))
                .flex_none()
                .cursor_pointer()
                .rounded_md()
                .px(rems(7. / 16.))
                .py(rems(2. / 16.))
                .border_1()
                .border_color(theme::border())
                .flex()
                .items_center()
                .gap_1()
                .whitespace_nowrap()
                .font_weight(FontWeight::MEDIUM)
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    action(event, window, cx);
                })
        };
        if !narrow {
            if let Some((failed, kind)) = link.warning {
                controls = controls.child(
                    pill("warning", Some(failed))
                        .debug_selector(|| "REMOTE_COMPUTER_ROUTE_WARNING".into())
                        .border_color(theme::surface_border(theme::warning()))
                        .bg(theme::surface_bg(theme::warning()))
                        .text_color(theme::warning())
                        .hover(|el| el.border_color(theme::warning()))
                        .child(icon("triangle-alert.svg", theme::warning()))
                        .child(warning_badge_label(failed, kind)),
                );
            } else if computer.lan_endpoint.is_none() && computer.tailscale_endpoint.is_none() {
                controls = controls.child(
                    pill("add", None)
                        .debug_selector(|| "REMOTE_COMPUTER_ADD_DIRECT".into())
                        .hover(|el| el.bg(theme::raised()).text_color(theme::text()))
                        .child(crate::i18n::text("remote.add_lan_ts")),
                );
            }
        }
        let tone = tint.unwrap_or_else(theme::muted);
        let pill_computer_id = computer.id.clone();
        let route_pill = pill("pill", None)
            .debug_selector(|| "REMOTE_COMPUTER_ROUTE_PILL".into())
            .bg(tint.map_or_else(theme::raised, theme::surface_bg))
            .border_color(tint.map_or_else(theme::border, theme::surface_border))
            .text_color(tone)
            .hover(move |el| el.border_color(tone))
            .child(icon(route_icon_path(route), tone))
            .child(short_route_text(route))
            .when_some(link.outgoing_rtt, |el, ms| {
                el.child("·").child(
                    div()
                        .debug_selector(|| "REMOTE_COMPUTER_ROUTE_RTT".into())
                        .font_family(theme::SYSTEM_MONOSPACE_FONT)
                        .child(format!("{ms} ms")),
                )
            });
        controls
            .child(
                div()
                    .flex_none()
                    .when(cfg!(test), |el| {
                        el.debug_selector(move || {
                            format!("REMOTE_COMPUTER_ROUTE_PILL:{pill_computer_id}")
                        })
                    })
                    .child(route_pill),
            )
            .into_any_element()
    }

    pub(crate) fn render_computers(
        &self,
        peers: &[SettingsPeer],
        status: &RemoteStatus,
        width: f32,
        cx: &mut Context<NativeRoot>,
    ) -> AnyElement {
        let clients = state(&self.app_store, cx);
        let count = peers.len();
        let narrow = width < 560.;
        let compact = width < 460.;
        let row_gap = if narrow {
            rems(6. / 16.)
        } else {
            rems(8. / 16.)
        };
        let mut name_counts: HashMap<String, usize> = HashMap::new();
        for peer in peers {
            *name_counts
                .entry(peer.name().trim().to_lowercase())
                .or_default() += 1;
        }
        let mut table = div()
            .flex()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .overflow_hidden()
            .when(peers.is_empty(), |table| {
                table.child(
                    div()
                        .debug_selector(|| "REMOTE_DEVICES_EMPTY".into())
                        .px_4()
                        .py_5()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .text_size(theme::text_meta())
                        .text_color(theme::muted())
                        .child(icon("monitor.svg", theme::faint()).size(rems(15. / 16.)))
                        .child(
                            div()
                                .min_w_0()
                                .child(crate::i18n::text("remote.devices_empty")),
                        ),
                )
            });
        for (index, peer) in peers.iter().enumerate() {
            let row = &peer.row;
            let link = peer.link;
            let duplicate_name = name_counts
                .get(&peer.name().trim().to_lowercase())
                .copied()
                .unwrap_or(0)
                > 1;
            let paired_inline = duplicate_name
                .then(|| peer.paired_at().map(format_inline_paired_time))
                .flatten();
            let opens_page =
                row.computer.is_some_and(|c| c.paired) && link.state != LinkState::Revoked;
            let menu = (!opens_page)
                .then(|| self.computer_menu(row.computer, &row.devices, true, cx))
                .flatten();
            let color = match link.state {
                LinkState::Revoked => theme::danger(),
                LinkState::Reconnecting => theme::warning(),
                LinkState::Offline | LinkState::TurnedOff => theme::faint(),
                LinkState::Active => theme::accent(),
                _ if link.route == RouteKind::Tailscale => theme::info(),
                _ => theme::accent(),
            };
            let status_text = if link.turned_off {
                crate::i18n::text("remote.turned_off").into()
            } else {
                match link.state {
                    LinkState::Active | LinkState::Degraded => {
                        crate::i18n::text("remote.link_connected").into()
                    }
                    LinkState::Unpaired => crate::i18n::text("client.online_not_paired").into(),
                    LinkState::Online => crate::i18n::text("client.online").into(),
                    LinkState::Revoked => crate::i18n::text("remote.revoked").into(),
                    LinkState::Reconnecting => crate::i18n::text("remote.reconnecting").into(),
                    LinkState::TurnedOff => crate::i18n::text("remote.turned_off").into(),
                    LinkState::Offline if paired_inline.is_some() => {
                        crate::i18n::text("client.offline").into()
                    }
                    LinkState::Offline => row
                        .computer
                        .map(|c| status_label(c, false))
                        .unwrap_or_else(|| device_status(row.devices[0], false)),
                }
            };
            let access_detail = if narrow {
                None
            } else if link.state == LinkState::TurnedOff {
                link.incoming_allowed
                    .then(|| crate::i18n::text("remote.incoming_allowed"))
            } else if link.state == LinkState::Offline
                && row.access == Access::Incoming
                && paired_inline.is_some()
            {
                None
            } else if row.access != Access::Unpaired {
                Some(crate::i18n::text(link.access.key()))
            } else {
                None
            };
            let has_paired_inline = paired_inline.is_some();
            let show_status_text = !compact;
            let row_key = peer.key().to_owned();
            let paired_time_key = row_key.clone();
            table = table.child(
                self.peer_surface(peer, "REMOTE_ROW", cx)
                    .anchor_scroll(Some(peer.anchor.clone()))
                    .debug_selector(|| "REMOTE_COMPUTER_ROW".into())
                    .when(row.computer.is_none(), |row| {
                        row.debug_selector(|| "REMOTE_DEVICE_ROW".into())
                    })
                    .when(opens_page, |row| {
                        row.cursor_pointer()
                            .hover(|el| el.bg(theme::surface_selected()))
                            .on_click(Self::peer_action(peer, false, cx))
                    })
                    .flex()
                    .items_center()
                    .gap(row_gap)
                    .px_3()
                    .py(rems(9. / 16.))
                    .when(index > 0, |row| {
                        row.border_t_1().border_color(theme::border())
                    })
                    .text_size(theme::text_ui())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(row_gap)
                            .child(
                                div()
                                    .flex_none()
                                    .size(rems(26. / 16.))
                                    .rounded_md()
                                    .bg(theme::raised())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        icon(peer.icon(), theme::muted())
                                            .when(peer.icon() == "smartphone.svg", |el| {
                                                el.debug_selector(|| "REMOTE_PHONE_ICON".into())
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .when(cfg!(test), |el| {
                                        el.debug_selector(move || {
                                            format!("REMOTE_ROW_NAME:{row_key}")
                                        })
                                    })
                                    .min_w_0()
                                    .flex_shrink(1.)
                                    .truncate()
                                    .text_color(if link.state == LinkState::Offline {
                                        theme::muted()
                                    } else {
                                        theme::text()
                                    })
                                    .child(peer.name().to_owned()),
                            )
                            .child(if link.state == LinkState::TurnedOff {
                                icon("power.svg", theme::muted())
                                    .size(rems(12. / 16.))
                                    .into_any_element()
                            } else {
                                div()
                                    .flex_none()
                                    .size(rems(5. / 16.))
                                    .rounded_full()
                                    .bg(color)
                                    .when(link.connected(), |dot| {
                                        dot.debug_selector(|| "REMOTE_CONNECTED_NOW".into())
                                    })
                                    .into_any_element()
                            })
                            .when(show_status_text, |el| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .whitespace_nowrap()
                                        .text_size(theme::text_meta())
                                        .text_color(if link.connected() || link.attention() {
                                            color
                                        } else {
                                            theme::muted()
                                        })
                                        .child(status_text),
                                )
                            })
                            .when_some(access_detail, |el, access| {
                                el.child(
                                    div()
                                        .min_w_0()
                                        .flex_shrink(1.)
                                        .truncate()
                                        .text_color(theme::muted())
                                        .text_size(theme::text_meta())
                                        .child(format!("·  {access}")),
                                )
                            })
                            .when_some(paired_inline, |el, paired| {
                                let paired_text = if show_status_text || access_detail.is_some() {
                                    format!("·  {paired}")
                                } else {
                                    paired
                                };
                                el.child(
                                    div()
                                        .flex_none()
                                        .whitespace_nowrap()
                                        .debug_selector(|| "REMOTE_DEVICE_PAIRED_TIME".into())
                                        .text_color(theme::muted())
                                        .text_size(theme::text_meta())
                                        .child(
                                            div()
                                                .when(cfg!(test), |el| {
                                                    el.debug_selector(move || {
                                                        format!(
                                                            "REMOTE_ROW_PAIRED_TIME:{paired_time_key}"
                                                        )
                                                    })
                                                })
                                                .child(paired_text),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(row_gap)
                            .child(self.peer_route(peer, status, width, has_paired_inline, cx))
                            .when(opens_page, |el| {
                                el.child(
                                    div()
                                        .debug_selector(|| "REMOTE_COMPUTER_CHEVRON".into())
                                        .size(rems(26. / 16.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon("chevron-right.svg", theme::muted())),
                                )
                            })
                            .children(menu.map(|menu| {
                                div()
                                    .when(row.computer.is_some(), |el| {
                                        el.debug_selector(|| "REMOTE_COMPUTER_MENU_TRIGGER".into())
                                    })
                                    .size(rems(26. / 16.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(menu)
                            })),
                    ),
            );
        }
        div()
            .debug_selector(|| "REMOTE_DEVICES".into())
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(crate::surfaces::settings::page::settings_section_heading(
                        crate::i18n::text("remote.computers_heading"),
                    ))
                    .child(
                        div()
                            .rounded_full()
                            .bg(theme::raised())
                            .px_1()
                            .text_size(theme::text_micro())
                            .text_color(theme::muted())
                            .child(count.to_string()),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("refresh-computers", crate::i18n::text("ui.refresh"))
                            .debug_selector("REMOTE_COMPUTERS_REFRESH")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Sm)
                            .icon("refresh-cw.svg")
                            .loading(clients.read(cx).loading)
                            .on_press({
                                let root = cx.weak_entity();
                                move |_, cx| {
                                    let _ = root.update(cx, |root, cx| {
                                        root.remote_client.refresh_computers(cx)
                                    });
                                }
                            }),
                    ),
            )
            .when(clients.read(cx).action_failed, |body| {
                body.child(
                    div()
                        .text_size(theme::text_meta())
                        .text_color(theme::warning())
                        .child(crate::i18n::text("client.action_failed")),
                )
            })
            .when(clients.read(cx).directory_error, |body| {
                body.child(
                    div()
                        .debug_selector(|| "REMOTE_COMPUTERS_ERROR".into())
                        .text_size(theme::text_meta())
                        .text_color(theme::warning())
                        .child(crate::i18n::text("client.directory_failed")),
                )
            })
            .child(table)
            .into_any_element()
    }
}
