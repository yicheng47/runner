mod actions;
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
use runner_core::remote::{
    Computer, DeviceKind, PairedDevice, RemoteStatus, RemoteTrust, RouteKind,
};

pub(crate) use model::{Connection, LinkQuality};
pub(crate) use pairing::PairDialog;
pub(crate) use picker::SwitchComputerEntry;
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
        let subscription = cx.observe_in(&clients, window, |root, clients, window, cx| {
            let forgotten = root.remote_client.workspace.as_ref().is_some_and(|remote| {
                clients.read(cx).connection(&remote.computer.id) == Connection::Forgotten
            });
            root.sync_remote_state(cx);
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
                if viewing && (update.quality_changed || root.remote_client.ui.picker_open) {
                    cx.notify();
                }
            });
        Self {
            ui: ClientUi::new(cx),
            workspace: None,
            next_archive_token: 0,
            pending_archives: Vec::new(),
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
        let computer = &remote.computer.id;
        let sidebar = remote.sidebar.read(cx);
        sessions.iter().any(|id| {
            sidebar.session_archiving(id)
                || self.pending_archives.iter().any(|entry| {
                    entry.computer == *computer && entry.sessions.iter().any(|item| item == id)
                })
        }) || missions.iter().any(|id| {
            self.pending_archives.iter().any(|entry| {
                entry.computer == *computer && entry.missions.iter().any(|item| item == id)
            })
        })
    }

    pub(crate) fn begin_pending_archive(
        &mut self,
        sessions: &[String],
        missions: &[String],
        cx: &mut Context<NativeRoot>,
    ) -> Option<u64> {
        if sessions.is_empty() || self.has_pending_archive(sessions, missions, cx) {
            return None;
        }
        let remote = self.workspace.as_mut()?;
        let computer = remote.computer.id.clone();
        let newly_marked_missions = {
            let sidebar = remote.sidebar.read(cx);
            missions
                .iter()
                .filter(|id| !sidebar.mission_archiving(id))
                .cloned()
                .collect::<Vec<_>>()
        };
        let token = self.next_archive_token;
        self.next_archive_token = self.next_archive_token.wrapping_add(1);
        self.pending_archives.push(PendingRemoteArchive {
            token,
            computer,
            sessions: sessions.to_vec(),
            missions: newly_marked_missions.clone(),
        });
        remote.sidebar.update(cx, |sidebar, cx| {
            sidebar.begin_archiving(sessions, &newly_marked_missions, cx);
        });
        Some(token)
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
    active: Option<RemoteItem>,
    layouts: HashMap<String, PaneLayout>,
}

pub(crate) struct ClientUi {
    pub(crate) picker_open: bool,
    pub(crate) picker_signed_in: bool,
    pub(crate) picker_focus: FocusHandle,
    pub(crate) host_focus: FocusHandle,
    pub(crate) anchor: Option<Bounds<Pixels>>,
    pub(crate) footer_left: Option<Pixels>,
    pub(crate) pair: Option<PairDialog>,
    pub(crate) routes_popover: Option<route_controls::ComputerRoutesPopover>,
    pub(crate) route_controls_generation: u64,
    menus: std::cell::RefCell<HashMap<String, Entity<PopoverMenu>>>,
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
            routes_popover: None,
            route_controls_generation: 0,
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

fn short_route_text(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Lan => crate::i18n::text("remote.lan_short"),
        RouteKind::Tailscale => crate::i18n::text("remote.route_tailscale"),
        RouteKind::Relay => crate::i18n::text("remote.relay_short"),
    }
}

fn route_icon_path(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Lan => "wifi.svg",
        RouteKind::Tailscale => "network.svg",
        RouteKind::Relay => "cloud.svg",
    }
}

fn row_warning_diagnostic<'a>(
    computer: &'a Computer,
    active_route: Option<RouteKind>,
    global_priority: &[RouteKind],
) -> Option<(RouteKind, &'a runner_core::remote::DirectRouteDiagnostic)> {
    let policy = computer.route_override.as_ref();
    let order = match policy {
        Some(p) if !p.use_default && !p.order.is_empty() => RouteKind::normalize_priority(&p.order),
        _ => RouteKind::normalize_priority(global_priority),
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

fn primary_display_route(computer: &Computer, global_priority: &[RouteKind]) -> RouteKind {
    let policy = computer.route_override.as_ref();
    let order = match policy {
        Some(p) if !p.use_default && !p.order.is_empty() => RouteKind::normalize_priority(&p.order),
        _ => RouteKind::normalize_priority(global_priority),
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

#[derive(Clone, Copy)]
enum ComputerMenuAction {
    PairPin,
    UsePairingLink,
    Routes,
    Revoke,
    Forget,
}

impl RemoteClient {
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
        let incoming = devices
            .iter()
            .map(|device| device.fingerprint.clone())
            .collect::<Vec<_>>();
        let outgoing = computer.filter(|c| c.paired).cloned();
        let signed_in = self.app_store.read(cx).remote_signed_in();
        let unpaired_relay = if in_settings && signed_in {
            computer
                .filter(|c| !c.is_self && !c.paired && c.relay_host_id.is_some())
                .cloned()
        } else {
            None
        };
        if incoming.is_empty() && outgoing.is_none() && unpaired_relay.is_none() {
            return None;
        }
        let key = computer
            .map(|c| c.id.clone())
            .unwrap_or_else(|| incoming.join("-"));
        let menu_key = format!(
            "computer-menu-{}-{key}",
            if in_settings { "settings" } else { "picker" }
        );
        let owner = cx.weak_entity();
        let fingerprint = computer
            .map(|c| c.fingerprint.clone())
            .filter(|fp| !fp.is_empty())
            .or_else(|| incoming.first().cloned())
            .filter(|_| in_settings || computer.is_none());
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
        if let Some(fp) = &fingerprint {
            items.push(
                UiMenuItem::new(crate::i18n::message("remote.fingerprint"))
                    .description(fp.clone())
                    .header(),
            );
            actions.push(None);
        }
        let mut had_section = false;
        if unpaired_relay.is_some() {
            if !incoming.is_empty() {
                items.push(
                    UiMenuItem::new(crate::i18n::message("client.pair_with_pin"))
                        .icon("key-round.svg")
                        .separator_before(fingerprint.is_some()),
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
                        .separator_before(fingerprint.is_some()),
                );
                actions.push(Some(ComputerMenuAction::UsePairingLink));
            }
            had_section = true;
        }
        if in_settings && outgoing.is_some() {
            let route_state = crate::i18n::text(if is_custom_routes {
                "remote.routes_custom"
            } else {
                "remote.routes_default"
            });
            items.push(
                UiMenuItem::new(crate::i18n::message("remote.routes_menu"))
                    .icon("route.svg")
                    .shortcut(format!("{route_state} ▸"))
                    .separator_before(fingerprint.is_some() || had_section),
            );
            actions.push(Some(ComputerMenuAction::Routes));
            had_section = true;
        }
        if !incoming.is_empty() {
            items.push(
                UiMenuItem::new(crate::i18n::message(if in_settings {
                    "remote.revoke_incoming"
                } else {
                    "remote.revoke"
                }))
                .icon("shield-x.svg")
                .separator_before(had_section || fingerprint.is_some()),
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
                .separator_before(had_section && incoming.is_empty()),
            );
            actions.push(Some(ComputerMenuAction::Forget));
        }
        let cache_key = format!(
            "{menu_key}-{}-{}-{}-{}-{}-{}-{}",
            incoming.join("-"),
            outgoing.is_some(),
            unpaired_relay.is_some(),
            is_custom_routes,
            lan_ep_key,
            ts_ep_key,
            fingerprint.as_deref().unwrap_or("")
        );
        let selector_id = outgoing
            .as_ref()
            .map(|c| c.id.clone())
            .unwrap_or_else(|| key.clone());
        Some(
            self.ui
                .menus
                .borrow_mut()
                .entry(cache_key)
                .or_insert_with(|| {
                    cx.new(|cx| {
                        let menu_weak = cx.weak_entity();
                        let menu = PopoverMenu::new(
                            menu_key,
                            cx.focus_handle(),
                            items,
                            Rc::new(move |index, window, cx| {
                                let Some(action) = actions.get(index).copied().flatten() else {
                                    return;
                                };
                                if matches!(action, ComputerMenuAction::Routes) {
                                    if let Some(target) = outgoing.clone() {
                                        let owner = owner.clone();
                                        let menu_weak = menu_weak.clone();
                                        window.defer(cx, move |window, cx| {
                                            let anchor = menu_weak
                                                .read_with(cx, |menu: &PopoverMenu, _| {
                                                    menu.anchor_bounds()
                                                })
                                                .ok()
                                                .flatten();
                                            let _ = owner.update(cx, |root, cx| {
                                                let latest = state(&root.app_store, cx)
                                                    .read(cx)
                                                    .computers
                                                    .iter()
                                                    .find(|row| row.id == target.id)
                                                    .cloned()
                                                    .unwrap_or_else(|| target.clone());
                                                let status = root
                                                    .app_store
                                                    .read(cx)
                                                    .remote_status
                                                    .clone()
                                                    .unwrap_or_default();
                                                root.remote_client.open_computer_routes_popover(
                                                    &latest, &status, anchor, window, cx,
                                                );
                                            });
                                        });
                                    }
                                    return;
                                }
                                let _ = owner.update(cx, |root, cx| match action {
                                    ComputerMenuAction::Routes => unreachable!(),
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
                                        let client = root.core(cx).clone();
                                        let fingerprints = incoming.clone();
                                        let store = root.app_store.clone();
                                        let task = cx.background_spawn(async move {
                                            for fingerprint in fingerprints {
                                                client.remote_revoke_device(fingerprint)?;
                                            }
                                            client.remote_trust()
                                        });
                                        cx.spawn(async move |weak, cx| {
                                            let result = task.await;
                                            let _ = weak.update(cx, |root, cx| match result {
                                                Ok(trust) => store.update(cx, |store, cx| {
                                                    store.remote_trust = Some(trust);
                                                    cx.notify();
                                                }),
                                                Err(_) => root.show_toast(
                                                    crate::i18n::text("client.action_failed"),
                                                    crate::toast::ToastTone::Error,
                                                    cx,
                                                ),
                                            });
                                        })
                                        .detach();
                                    }
                                    ComputerMenuAction::Forget => {
                                        if let Some(computer) = &outgoing {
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
                        .trigger_size(IconButtonSize::Sm);
                        let _ = selector_id;
                        if fingerprint.is_some() || in_settings {
                            menu.min_width(px(250.))
                        } else {
                            menu
                        }
                    })
                })
                .clone(),
        )
    }

    pub(crate) fn render_computers(
        &self,
        trust: &RemoteTrust,
        status: &RemoteStatus,
        default_order_bar: AnyElement,
        cx: &mut Context<NativeRoot>,
    ) -> AnyElement {
        let clients = state(&self.app_store, cx);
        let mut computers = clients.read(cx).computers.clone();
        if !computers.iter().any(|computer| computer.is_self) {
            let signed_in = crate::surfaces::settings::remote::account::signed_in(status);
            let mut this = model::this_computer(status, signed_in);
            if !signed_in {
                let host = runner_core::remote::HostInfo::current();
                if host.hostname != "unknown" {
                    this.name = host.hostname;
                }
            }
            computers.insert(0, this);
        }
        let rows = computer_rows(&computers, trust);
        let count = rows.len();
        let mut table = div()
            .flex()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .overflow_hidden()
            .child(default_order_bar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .text_size(theme::text_meta())
                    .text_color(theme::faint())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(crate::i18n::text("remote.device")),
                    )
                    .child(
                        div()
                            .w(rems(108. / 16.))
                            .child(crate::i18n::text("client.status")),
                    )
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_ROUTE_COLUMN_HEADER".into())
                            .w(rems(232. / 16.))
                            .child(crate::i18n::text("remote.route")),
                    )
                    .child(
                        div()
                            .w(rems(132. / 16.))
                            .child(crate::i18n::text("client.access")),
                    )
                    .child(div().w(rems(36. / 16.))),
            );
        for row in rows {
            let device = row.computer.is_none().then(|| row.devices[0]);
            let name = row
                .computer
                .map(|c| c.name.clone())
                .unwrap_or_else(|| model::device_title(row.devices[0]).to_owned());
            let connected_incoming = row.devices.iter().any(|d| d.connected);
            let clients_read = clients.read(cx);
            let active_outgoing_route = row.computer.and_then(|c| {
                if matches!(
                    clients_read.tracked_connection(&c.id),
                    Some(conn) if conn != Connection::Connected
                ) {
                    return None;
                }
                clients_read.active_route(&c.id).or(c.active_route)
            });
            let active_rtt = row.computer.and_then(|c| {
                if matches!(
                    clients_read.tracked_connection(&c.id),
                    Some(conn) if conn != Connection::Connected
                ) {
                    return None;
                }
                let live_route = clients_read.active_route(&c.id);
                if live_route.is_some() && live_route != c.active_route {
                    return clients_read.latency(&c.id);
                }
                clients_read
                    .latency(&c.id)
                    .or(c.active_rtt_ms.map(u64::from))
            });
            let incoming_route = row
                .devices
                .iter()
                .find(|d| d.connected)
                .and_then(|d| d.connected_route);
            let connected = connected_incoming || active_outgoing_route.is_some();
            let signed_in = crate::surfaces::settings::remote::account::signed_in(status);
            let relay_pin_target = row
                .computer
                .filter(|c| !c.is_self && !c.paired && signed_in && c.relay_host_id.is_some());
            let menu = self.computer_menu(row.computer, &row.devices, true, cx);
            let mut action = div().w(rems(36. / 16.)).flex_none().flex().justify_end();
            if let Some(computer) = row.computer.filter(|c| {
                !c.is_self
                    && !c.paired
                    && row.access == Access::Unpaired
                    && relay_pin_target.is_none()
            }) {
                let computer = computer.clone();
                let root = cx.weak_entity();
                action = action.child(
                    Button::new(
                        SharedString::from(format!("pair-{}", computer.id)),
                        crate::i18n::text("client.pair"),
                    )
                    .size(ButtonSize::Sm)
                    .debug_selector("COMPUTER_PAIR_ACTION")
                    .on_press(move |window, cx| {
                        let _ = root.update(cx, |root, cx| {
                            root.remote_client.open_computer_pair(
                                computer.clone(),
                                pairing::Purpose::PairOnly,
                                window,
                                cx,
                            )
                        });
                    }),
                );
            } else if let Some(menu) = menu {
                action = action.child(
                    div()
                        .when(row.computer.is_some(), |el| {
                            el.debug_selector(|| "REMOTE_COMPUTER_MENU_TRIGGER".into())
                        })
                        .child(menu),
                );
            }
            let status_text = row
                .computer
                .map(|c| {
                    if !c.is_self && !c.paired && c.online && row.access == Access::Unpaired {
                        crate::i18n::text("client.online_not_paired").into()
                    } else {
                        status_label(c, connected)
                    }
                })
                .unwrap_or_else(|| device_status(row.devices[0], connected_incoming));
            let route_cell: AnyElement = if row.access == Access::This {
                div()
                    .w(rems(232. / 16.))
                    .text_color(theme::faint())
                    .child(crate::i18n::text("client.access_self"))
                    .into_any_element()
            } else if let Some(computer) = row.computer.filter(|c| c.paired) {
                let pill_route = active_outgoing_route
                    .unwrap_or_else(|| primary_display_route(computer, &status.route_priority));
                let is_active_direct = matches!(
                    active_outgoing_route,
                    Some(RouteKind::Lan | RouteKind::Tailscale)
                );
                let is_connected_row = active_outgoing_route.is_some();
                let warning =
                    row_warning_diagnostic(computer, active_outgoing_route, &status.route_priority);
                let relay_only =
                    computer.lan_endpoint.is_none() && computer.tailscale_endpoint.is_none();

                let pill_bounds = Rc::new(std::cell::Cell::new(None));
                let pill_bounds_paint = pill_bounds.clone();
                let pill_owner = cx.weak_entity();
                let pill_computer = computer.clone();
                let pill_id = SharedString::from(format!("route-pill-{}", computer.id));
                let pill_button = div()
                    .id(pill_id)
                    .debug_selector(|| "REMOTE_COMPUTER_ROUTE_PILL".into())
                    .relative()
                    .flex_none()
                    .cursor_pointer()
                    .rounded(rems(6. / 16.))
                    .px(rems(7. / 16.))
                    .py(rems(3. / 16.))
                    .border_1()
                    .border_color(if is_active_direct {
                        theme::with_alpha(theme::accent(), 0.4)
                    } else {
                        theme::border()
                    })
                    .bg(if is_active_direct {
                        theme::with_alpha(theme::accent(), 0.14)
                    } else {
                        theme::raised()
                    })
                    .text_color(if is_active_direct {
                        theme::accent()
                    } else if is_connected_row {
                        theme::text()
                    } else {
                        theme::muted()
                    })
                    .hover(move |el| {
                        if is_active_direct {
                            el.bg(theme::with_alpha(theme::accent(), 0.22))
                                .border_color(theme::with_alpha(theme::accent(), 0.6))
                        } else {
                            el.border_color(theme::border_strong())
                                .text_color(theme::text())
                        }
                    })
                    .flex()
                    .items_center()
                    .gap(rems(4. / 16.))
                    .text_size(theme::text_micro())
                    .font_weight(FontWeight::MEDIUM)
                    .on_click(move |_, window, cx| {
                        let anchor = pill_bounds.get();
                        let target = pill_computer.clone();
                        let _ = pill_owner.update(cx, |root, cx| {
                            let latest = state(&root.app_store, cx)
                                .read(cx)
                                .computers
                                .iter()
                                .find(|row| row.id == target.id)
                                .cloned()
                                .unwrap_or(target);
                            let status = root
                                .app_store
                                .read(cx)
                                .remote_status
                                .clone()
                                .unwrap_or_default();
                            root.remote_client
                                .open_computer_routes_popover(&latest, &status, anchor, window, cx);
                        });
                    })
                    .child(
                        svg()
                            .path(route_icon_path(pill_route))
                            .size(rems(11. / 16.))
                            .flex_none()
                            .text_color(if is_active_direct {
                                theme::accent()
                            } else {
                                theme::muted()
                            }),
                    )
                    .child(short_route_text(pill_route))
                    .child(
                        svg()
                            .path("chevron-down.svg")
                            .size(rems(10. / 16.))
                            .flex_none()
                            .text_color(if is_active_direct {
                                theme::accent()
                            } else {
                                theme::faint()
                            }),
                    )
                    .child(
                        gpui::canvas(
                            |_, _, _| {},
                            move |bounds, _, _, _| {
                                pill_bounds_paint.set(Some(bounds));
                            },
                        )
                        .absolute()
                        .inset_0(),
                    );

                let warning_pill = warning.map(|(failed_route, diag)| {
                    let warn_bounds = Rc::new(std::cell::Cell::new(None));
                    let warn_bounds_paint = warn_bounds.clone();
                    let warn_owner = cx.weak_entity();
                    let warn_computer = computer.clone();
                    let warn_id = SharedString::from(format!("route-warn-{}", computer.id));
                    div()
                        .id(warn_id)
                        .debug_selector(|| "REMOTE_COMPUTER_ROUTE_WARNING".into())
                        .relative()
                        .flex_none()
                        .cursor_pointer()
                        .rounded(rems(6. / 16.))
                        .px(rems(7. / 16.))
                        .py(rems(3. / 16.))
                        .border_1()
                        .border_color(theme::surface_border(theme::warning()))
                        .bg(theme::surface_bg(theme::warning()))
                        .text_color(theme::warning())
                        .hover(|el| el.border_color(theme::warning()))
                        .flex()
                        .items_center()
                        .gap(rems(4. / 16.))
                        .text_size(theme::text_micro())
                        .font_weight(FontWeight::MEDIUM)
                        .on_click(move |_, window, cx| {
                            let anchor = warn_bounds.get();
                            let target = warn_computer.clone();
                            let _ = warn_owner.update(cx, |root, cx| {
                                let latest = state(&root.app_store, cx)
                                    .read(cx)
                                    .computers
                                    .iter()
                                    .find(|row| row.id == target.id)
                                    .cloned()
                                    .unwrap_or(target);
                                let status = root
                                    .app_store
                                    .read(cx)
                                    .remote_status
                                    .clone()
                                    .unwrap_or_default();
                                root.remote_client.open_computer_routes_popover(
                                    &latest, &status, anchor, window, cx,
                                );
                            });
                        })
                        .child(
                            svg()
                                .path("triangle-alert.svg")
                                .size(rems(11. / 16.))
                                .flex_none()
                                .text_color(theme::warning()),
                        )
                        .child(warning_badge_label(failed_route, diag.kind))
                        .child(
                            gpui::canvas(
                                |_, _, _| {},
                                move |bounds, _, _, _| {
                                    warn_bounds_paint.set(Some(bounds));
                                },
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .into_any_element()
                });

                let add_direct_pill = (warning_pill.is_none() && relay_only).then(|| {
                    let add_bounds = Rc::new(std::cell::Cell::new(None));
                    let add_bounds_paint = add_bounds.clone();
                    let add_owner = cx.weak_entity();
                    let add_computer = computer.clone();
                    let add_id = SharedString::from(format!("route-add-direct-{}", computer.id));
                    div()
                        .id(add_id)
                        .debug_selector(|| "REMOTE_COMPUTER_ADD_DIRECT".into())
                        .relative()
                        .flex_none()
                        .cursor_pointer()
                        .rounded(rems(6. / 16.))
                        .px(rems(7. / 16.))
                        .py(rems(3. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(gpui::transparent_black())
                        .text_color(theme::muted())
                        .hover(|el| {
                            el.bg(theme::raised())
                                .border_color(theme::border_strong())
                                .text_color(theme::text())
                        })
                        .text_size(theme::text_micro())
                        .font_weight(FontWeight::MEDIUM)
                        .on_click(move |_, window, cx| {
                            let anchor = add_bounds.get();
                            let target = add_computer.clone();
                            let _ = add_owner.update(cx, |root, cx| {
                                let latest = state(&root.app_store, cx)
                                    .read(cx)
                                    .computers
                                    .iter()
                                    .find(|row| row.id == target.id)
                                    .cloned()
                                    .unwrap_or(target);
                                let status = root
                                    .app_store
                                    .read(cx)
                                    .remote_status
                                    .clone()
                                    .unwrap_or_default();
                                root.remote_client.open_computer_routes_popover(
                                    &latest, &status, anchor, window, cx,
                                );
                            });
                        })
                        .child(crate::i18n::text("remote.add_lan_ts"))
                        .child(
                            gpui::canvas(
                                |_, _, _| {},
                                move |bounds, _, _, _| {
                                    add_bounds_paint.set(Some(bounds));
                                },
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .into_any_element()
                });

                div()
                    .debug_selector(|| "REMOTE_COMPUTER_ROUTE".into())
                    .w(rems(232. / 16.))
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(rems(6. / 16.))
                    .min_w_0()
                    .child(pill_button)
                    .children(active_rtt.filter(|_| is_connected_row).map(|ms| {
                        div()
                            .flex_none()
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .child(format!("{ms} ms"))
                    }))
                    .children(warning_pill)
                    .children(add_direct_pill)
                    .into_any_element()
            } else if row.computer.is_none() || incoming_route.is_some() {
                let route_label = short_route_text(incoming_route.unwrap_or(RouteKind::Relay));
                div()
                    .debug_selector(|| "REMOTE_COMPUTER_ROUTE".into())
                    .w(rems(232. / 16.))
                    .text_size(theme::text_meta())
                    .text_color(theme::faint())
                    .truncate()
                    .child(crate::i18n::tf(
                        "remote.route_incoming_text",
                        &[("route", route_label.to_owned())],
                    ))
                    .into_any_element()
            } else if let Some(computer) = row.computer {
                let available: Vec<&str> = computer
                    .available_routes
                    .iter()
                    .map(|r| short_route_text(*r))
                    .filter(|s| !s.is_empty())
                    .collect();
                let label = if available.is_empty() {
                    crate::i18n::text("client.access_self").to_owned()
                } else {
                    available.join(" · ")
                };
                div()
                    .debug_selector(|| "REMOTE_COMPUTER_ROUTE".into())
                    .w(rems(232. / 16.))
                    .text_size(theme::text_meta())
                    .text_color(theme::faint())
                    .truncate()
                    .child(label)
                    .into_any_element()
            } else {
                div()
                    .w(rems(232. / 16.))
                    .text_color(theme::faint())
                    .child(crate::i18n::text("client.access_self"))
                    .into_any_element()
            };

            table = table.child(
                div()
                    .debug_selector(|| "REMOTE_COMPUTER_ROW".into())
                    .when(row.computer.is_none(), |row| {
                        row.debug_selector(|| "REMOTE_DEVICE_ROW".into())
                    })
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(theme::border())
                    .text_size(theme::text_body())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                icon(
                                    device.map_or("monitor.svg", model::device_icon),
                                    theme::muted(),
                                )
                                .when(
                                    device.is_some_and(|d| d.kind == DeviceKind::Phone),
                                    |icon| icon.debug_selector(|| "REMOTE_PHONE_ICON".into()),
                                ),
                            )
                            .child(div().truncate().child(name))
                            .children((row.access == Access::This).then(|| {
                                div()
                                    .rounded_full()
                                    .bg(theme::raised())
                                    .px_1()
                                    .text_size(theme::text_micro())
                                    .text_color(theme::muted())
                                    .child(crate::i18n::text("client.this_computer"))
                            })),
                    )
                    .child(
                        div()
                            .w(rems(108. / 16.))
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_color(if connected {
                                theme::accent()
                            } else {
                                theme::muted()
                            })
                            .children((row.access != Access::This).then(|| {
                                div()
                                    .when(connected, |dot| {
                                        dot.debug_selector(|| "REMOTE_CONNECTED_NOW".into())
                                    })
                                    .size(rems(6. / 16.))
                                    .rounded_full()
                                    .bg(if connected || row.computer.is_some_and(|c| c.online) {
                                        theme::accent()
                                    } else {
                                        theme::faint()
                                    })
                            }))
                            .child(div().truncate().child(status_text)),
                    )
                    .child(route_cell)
                    .child(div().w(rems(132. / 16.)).text_size(theme::text_ui()).child(
                        if let Some(computer) =
                            relay_pin_target.filter(|_| row.access == Access::Unpaired)
                        {
                            let computer = computer.clone();
                            let root = cx.weak_entity();
                            div()
                                .id(SharedString::from(format!("pair-pin-{}", computer.id)))
                                .debug_selector(|| "COMPUTER_PAIR_ACTION".into())
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(rems(6. / 16.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::accent())
                                .hover(|el| el.underline())
                                .on_click(move |_, window, cx| {
                                    let _ = root.update(cx, |root, cx| {
                                        root.remote_client.open_computer_pair(
                                            computer.clone(),
                                            pairing::Purpose::PairOnly,
                                            window,
                                            cx,
                                        )
                                    });
                                })
                                .child(
                                    svg()
                                        .path("key-round.svg")
                                        .size(rems(13. / 16.))
                                        .flex_none()
                                        .text_color(theme::accent()),
                                )
                                .child(crate::i18n::text("client.pair_with_pin"))
                                .into_any_element()
                        } else {
                            render_access_label(
                                row.access,
                                if row.access == Access::Unpaired || row.access == Access::This {
                                    theme::faint()
                                } else {
                                    theme::text()
                                },
                            )
                        },
                    ))
                    .child(action),
            );
        }
        table = table.child(
            div()
                .border_t_1()
                .border_color(theme::border())
                .px_4()
                .py_3()
                .flex()
                .items_start()
                .gap_2()
                .text_size(theme::text_meta())
                .text_color(theme::faint())
                .child(
                    svg()
                        .path("info.svg")
                        .size(rems(13. / 16.))
                        .flex_none()
                        .mt(rems(2. / 16.))
                        .text_color(theme::faint()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(crate::i18n::text("remote.table_footer")),
                ),
        );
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
                        Button::new("add-computer", crate::i18n::text("client.add_computer"))
                            .debug_selector("REMOTE_ADD_COMPUTER")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Sm)
                            .icon("plus.svg")
                            .on_press({
                                let root = cx.weak_entity();
                                move |window, cx| {
                                    let _ = root.update(cx, |root, cx| {
                                        root.remote_client.open_add_computer(
                                            pairing::Purpose::PairOnly,
                                            window,
                                            cx,
                                        )
                                    });
                                }
                            }),
                    )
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
            .child(
                div()
                    .debug_selector(|| "REMOTE_ACCESS_LEGEND".into())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_4()
                    .text_size(theme::text_meta())
                    .children(
                        [Access::Incoming, Access::Outgoing, Access::Both]
                            .map(|access| render_access_label(access, theme::muted())),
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

fn render_access_label(access: Access, text_color: gpui::Hsla) -> AnyElement {
    let full = crate::i18n::text(access.key());
    for arrow in ["↙", "↗", "⇄"] {
        if let Some(rest) = full.strip_prefix(arrow) {
            let label = rest.trim_start();
            return div()
                .flex()
                .items_center()
                .gap(rems(5. / 16.))
                .min_w_0()
                .child(
                    div()
                        .flex_none()
                        .text_color(theme::accent())
                        .font_weight(FontWeight::MEDIUM)
                        .child(arrow),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(text_color)
                        .child(label),
                )
                .into_any_element();
        }
    }
    div()
        .truncate()
        .text_color(text_color)
        .child(full)
        .into_any_element()
}
