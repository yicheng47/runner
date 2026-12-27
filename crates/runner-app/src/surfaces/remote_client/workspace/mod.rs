mod layout;
mod render;
mod sync;

pub(crate) use layout::*;
#[cfg(test)]
pub(crate) use render::status_banner;

use super::*;

use runner_app::ui::button::spinner;

use runner_core::companion::{Overview, SidebarNode, SidebarNodeKind, Status};

use runner_core::remote::RemoteTerminal;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use std::sync::Mutex;

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Item {
    Launcher,
    RoleDetail(String),
    CrewDetail(String),
    Tab(String),
    Mission(String),
}

pub(super) type TerminalLabel = (
    String,
    Option<std::path::PathBuf>,
    runner_terminal::terminal::TerminalControl,
    Option<String>,
);

pub(super) fn terminal_label(terminal: &TerminalMirror) -> TerminalLabel {
    (
        terminal.title(),
        terminal.live_cwd(),
        terminal.control(),
        terminal.live_title(),
    )
}

pub(super) struct PendingRemoteAttach {
    pub(super) token: Arc<()>,
    pub(super) transport: Arc<transport::RemoteTransport>,
}

pub(super) struct RemotePane {
    _lifetime: transport::AttachmentLifetime,
    pub(super) transport: Arc<transport::RemoteTransport>,
    pub(super) attachment: AttachedChat,
    pub(super) last_label: TerminalLabel,
    pub(super) occupied_epoch: Arc<AtomicU64>,
    pub(super) auto_taken_epoch: u64,
    pub(in crate::surfaces::remote_client) control_failed: bool,
    pub(super) auto_taken: bool,
    pub(super) was_secondary: bool,
    pub(super) active_upload_batch: Option<u64>,
    pub(super) _focus_subscriptions: Vec<Subscription>,
}

pub(crate) struct RemoteWindow {
    pub(crate) computer: Computer,
    pub(crate) front_page: crate::surfaces::front_page::FrontPageClient,
    pub(crate) sidebar: Entity<Sidebar>,
    pub(crate) mission_workspace: Entity<MissionWorkspace>,
    pub(crate) sidebar_collapsed: bool,
    pub(crate) sidebar_width: f32,
    _follow: Option<model::Follow>,
    _usage: super::usage::UsageWatch,
    pub(crate) active: Option<Item>,
    pub(crate) layouts: HashMap<String, PaneLayout>,
    chat_panel_open_by_tab: HashMap<String, bool>,
    chat_panel_modes: HashMap<String, crate::surfaces::side_panel::PanelSelection>,
    panel_chat_by_tab: HashMap<String, String>,
    pub(crate) overview_revision: u64,
    pub(super) last_overview: Option<runner_core::companion::Overview>,
    pub(super) cached_visible_sessions: HashSet<String>,
    pub(crate) resize_draft: Option<PaneLayout>,
    pub(crate) resizing_split: Option<String>,
    pub(crate) drawer_resizing: bool,
    pub(crate) pane_bounds: HashMap<PaneKey, gpui::Size<Pixels>>,
    pub(crate) layout_hints: HashMap<String, PaneLayout>,
    // Archive can push an empty pane before the collapsed tree arrives.
    pub(crate) closing_layouts: HashMap<String, PaneLayout>,
    pub(crate) actions_pending: HashSet<String>,
    pub(crate) sync_viewed_epochs: HashMap<String, u64>,
    pub(crate) shell_placement: super::actions::ShellPlacement,
    pub(crate) catalog: Option<runner_core::companion::Catalog>,
    pub(crate) library_catalog: Option<runner_core::companion::Catalog>,
    pub(crate) library_request: u64,
    pub(crate) library_target: Option<crate::surfaces::front_page::FrontPageTarget>,
    pub(crate) role_surfaces: crate::surfaces::roles::RoleSurfaces,
    pub(crate) crew_surfaces: crate::surfaces::crews::CrewSurfaces,
    catalog_target: Option<crate::surfaces::front_page::FrontPageTarget>,
    pub(crate) catalog_synced_project_ids: Option<Vec<String>>,
    pub(crate) delete_project: Option<crate::surfaces::root::ProjectDeleteConfirm>,
    pub(crate) delete_project_busy: bool,
    pub(crate) delete_project_keep_members: bool,
    pub(crate) delete_project_force: bool,
    pub(crate) delete_project_error: Option<String>,
    pub(crate) navigation_generation: u64,
    pub(crate) activate_session: Option<String>,
    pub(crate) activate_placement: Option<(String, Option<String>)>,
    pub(super) activate_shell_focus: Option<crate::surfaces::front_page::actions::ShellFocus>,
    pub(crate) reopen_sessions: HashSet<String>,
    pub(in crate::surfaces::remote_client) opened_tabs: HashSet<String>,
    pub(in crate::surfaces::remote_client) opened_missions: HashSet<String>,
    pub(in crate::surfaces::remote_client) take_sessions: HashSet<String>,
    pub(crate) activate_tab: Option<String>,
    pub(crate) activate_mission: Option<String>,
    /// Tabs in the order they were shown, the most recent last.
    pub(crate) viewed_tabs: Vec<String>,
    pub(crate) landed_at: Option<std::time::Instant>,
    pub(crate) form_generation: u64,
    pub(super) terminals: HashMap<String, RemotePane>,
    pub(super) secondaries: HashSet<String>,
    pub(super) mission_secondary: bool,
    pub(super) mission_primary_label: Option<String>,
    pub(super) reported_subjects: Vec<runner_core::protocol::window::Subject>,
    pub(crate) window_handle: gpui::AnyWindowHandle,
    pub(crate) dropped_terminal_focuses: Vec<FocusHandle>,
    recovery: HashSet<String>,
    terminal_epoch: u64,
    pair_epoch: u64,
    attachment_generation: u64,
    pub(super) pending: HashMap<String, PendingRemoteAttach>,
    pub(super) pending_takes:
        HashMap<String, Option<runner_app::terminal_resize::TerminalGridSize>>,
    pub(super) sizes: HashMap<String, runner_app::terminal_resize::TerminalGridSize>,
    errors: HashSet<String>,
    connected: Arc<AtomicBool>,
    pub(super) connection: Connection,
    epoch: u64,
    wake: futures::channel::mpsc::UnboundedSender<String>,
    _wake_task: gpui::Task<()>,
    pub(super) pending_title_sessions: std::collections::BTreeSet<String>,
    pub(super) title_cooldown_active: bool,
    pub(super) title_cooldown_task: Option<gpui::Task<()>>,
}

impl Drop for RemoteWindow {
    fn drop(&mut self) {
        self.connected.store(false, Ordering::Release);
    }
}

impl RemoteWindow {
    pub(super) fn tab_held_elsewhere(&self, tab_id: &str) -> bool {
        use runner_core::protocol::terminal::TerminalController;
        self.layouts.get(tab_id).is_some_and(|layout| {
            layout.all_session_ids().iter().any(|id| {
                self.terminals.get(id).is_some_and(|pane| {
                    matches!(
                        pane.attachment.terminal.control().controller,
                        TerminalController::Browser { .. } | TerminalController::HostDesktop
                    )
                })
            })
        })
    }

    pub(super) fn mission_held_elsewhere(&self, session_ids: &[String]) -> bool {
        use runner_core::protocol::terminal::TerminalController;
        session_ids.iter().any(|id| {
            self.terminals.get(id).is_some_and(|pane| {
                matches!(
                    pane.attachment.terminal.control().controller,
                    TerminalController::Browser { .. } | TerminalController::HostDesktop
                )
            })
        })
    }

    pub(super) fn prune_opened_tabs(&mut self) {
        let active_tab = match self.active.as_ref() {
            Some(Item::Tab(tab_id)) => Some(tab_id.as_str()),
            _ => None,
        };
        self.opened_tabs.retain(|tab_id| {
            active_tab == Some(tab_id.as_str())
                || self.layouts.get(tab_id).is_some_and(|layout| {
                    layout.all_session_ids().iter().any(|id| {
                        self.terminals.contains_key(id)
                            || self.pending.contains_key(id)
                            || self.recovery.contains(id)
                    })
                })
        });
        let active_mission = match self.active.as_ref() {
            Some(Item::Mission(mission_id)) => Some(mission_id.as_str()),
            _ => None,
        };
        self.opened_missions
            .retain(|mission_id| active_mission == Some(mission_id.as_str()));
    }

    pub(super) fn visible_session_ids(
        &self,
        route: &AppRoute,
        panes: &crate::surfaces::panes::PaneState,
        cx: &App,
    ) -> Vec<String> {
        if *route == AppRoute::Settings {
            return Vec::new();
        }
        let mut visible = Vec::new();
        match self.active.as_ref() {
            Some(Item::Tab(tab_id)) => {
                let layout = self
                    .resize_draft
                    .as_ref()
                    .filter(|layout| &layout.id == tab_id)
                    .or_else(|| self.layouts.get(tab_id));
                if let Some(layout) = layout {
                    if let Some(leaf) = panes.maximized_leaf(layout) {
                        if let Some(id) = leaf.session_id.as_ref() {
                            visible.push(id.clone());
                        }
                    } else {
                        for id in layout.session_ids() {
                            if !visible.contains(&id) {
                                visible.push(id);
                            }
                        }
                    }
                    if layout.drawer_open() {
                        if let Some(id) = layout.active_drawer_shell() {
                            if !visible.iter().any(|existing| existing == id) {
                                visible.push(id.to_owned());
                            }
                        }
                    }
                }
            }
            Some(Item::Mission(_)) => {
                let ws = self.mission_workspace.read(cx);
                if !ws.rail_effectively_maximized(cx) {
                    for id in ws.remote_visible_sessions() {
                        if !visible.contains(&id) {
                            visible.push(id);
                        }
                    }
                }
            }
            None | Some(Item::Launcher | Item::RoleDetail(_) | Item::CrewDetail(_)) => {}
        }
        visible
    }

    pub(super) fn clear_hidden_live_titles(
        &mut self,
        visible: &[String],
        overview: Option<&Overview>,
    ) -> HashSet<String> {
        self.cached_visible_sessions = visible.iter().cloned().collect();
        let mut cleared_shells = HashSet::new();
        for (id, pane) in &mut self.terminals {
            if visible.iter().any(|shown| shown == id) {
                continue;
            }
            if pane.attachment.terminal.live_title().is_some() {
                pane.attachment.terminal.clear_live_title();
                pane.last_label.3 = None;
                let unpinned_shell =
                    overview
                        .and_then(|o| o.sessions.get(id))
                        .is_some_and(|session| {
                            session.kind == runner_core::companion::SessionKind::Shell
                                && !session
                                    .title_pinned
                                    .unwrap_or(session.default_title.is_none())
                        });
                if unpinned_shell {
                    cleared_shells.insert(id.clone());
                }
            }
        }
        cleared_shells
    }

    fn visible_sessions(&self, _overview: &Overview, cx: &App) -> Vec<String> {
        match self.active.as_ref() {
            Some(Item::Mission(_)) => self.mission_workspace.read(cx).remote_visible_sessions(),
            Some(Item::Tab(id)) => self
                .layouts
                .get(id)
                .map(|layout| {
                    let mut ids = layout.session_ids();
                    if layout.drawer_open() {
                        if let Some(id) = layout.active_drawer_shell() {
                            ids.push(id.into());
                        }
                    }
                    ids
                })
                .unwrap_or_default(),
            None | Some(Item::Launcher | Item::RoleDetail(_) | Item::CrewDetail(_)) => Vec::new(),
        }
    }

    /// Running chats in open tabs and the active mission keep their attachment
    /// while hidden and connected, so switching back (or switching mission
    /// members / visiting Feed) preserves group control and needs no re-attach.
    fn open_sessions(&self, overview: &Overview, cx: &App) -> HashSet<String> {
        let mut sessions: HashSet<String> = self
            .layouts
            .values()
            .flat_map(PaneLayout::all_session_ids)
            .filter(|id| {
                overview.sessions.get(id).is_some_and(|session| {
                    !matches!(
                        session.status.status.effective(),
                        Status::Stopped | Status::Error
                    )
                })
            })
            .collect();
        if matches!(self.active, Some(Item::Mission(_))) {
            for id in self
                .mission_workspace
                .read(cx)
                .remote_all_control_sessions(cx)
            {
                if overview.sessions.get(&id).is_some_and(|session| {
                    !matches!(
                        session.status.status.effective(),
                        Status::Stopped | Status::Error
                    )
                }) {
                    sessions.insert(id);
                }
            }
        }
        sessions
    }
}

impl RemoteClient {
    /// Changes whenever the host connection is reset or lost: a re-pair, a
    /// host daemon restart, a dropped or restored connection.
    pub(crate) fn connection_marker(&self) -> Option<(u64, bool)> {
        self.workspace.as_ref().map(|remote| {
            (
                remote.attachment_generation,
                remote.connection == Connection::Connected,
            )
        })
    }

    pub(crate) fn remote_input_error_visible(&self, address: &str, cx: &App) -> bool {
        let Some((computer, session)) = runner_core::remote::terminal_target(address) else {
            return false;
        };
        let clients = state(&self.app_store, cx);
        let Some(remote) = self.workspace.as_ref().filter(|remote| {
            remote.computer.id == computer && remote.terminals.contains_key(session)
        }) else {
            return false;
        };
        clients
            .read(cx)
            .overviews
            .get(computer)
            .is_some_and(|overview| {
                remote
                    .visible_sessions(overview, cx)
                    .iter()
                    .any(|id| id == session)
            })
    }

    pub(crate) fn shows_remote_terminal(&self, address: &str, cx: &App) -> bool {
        let Some((computer, session)) = runner_core::remote::terminal_target(address) else {
            return false;
        };
        self.workspace.as_ref().is_some_and(|remote| {
            remote.computer.id == computer
                && state(&self.app_store, cx)
                    .read(cx)
                    .overviews
                    .get(computer)
                    .is_some_and(|overview| {
                        remote
                            .visible_sessions(overview, cx)
                            .iter()
                            .any(|id| id == session)
                    })
        })
    }

    pub(crate) fn can_retry_remote_control(
        &self,
        computer_id: &str,
        session_id: &str,
        cx: &App,
    ) -> bool {
        let Some(remote) = self.workspace.as_ref().filter(|remote| {
            remote.computer.id == computer_id && remote.connection == Connection::Connected
        }) else {
            return false;
        };
        let Some(pane) = remote.terminals.get(session_id) else {
            return false;
        };
        if pane.attachment.terminal.control().desktop() {
            return false;
        }
        state(&self.app_store, cx)
            .read(cx)
            .overviews
            .get(computer_id)
            .is_some_and(|overview| {
                remote
                    .visible_sessions(overview, cx)
                    .iter()
                    .any(|id| id == session_id)
            })
    }

    pub(crate) fn remote_terminal_interactive(&self, id: &str, cx: &App) -> bool {
        self.workspace.as_ref().is_some_and(|remote| {
            remote.connection == Connection::Connected
                && remote.terminals.get(id).is_some_and(|pane| {
                    !pane.transport.is_passive() && pane.attachment.terminal.control().desktop()
                })
                && self
                    .app_store
                    .read(cx)
                    .remote_clients
                    .read(cx)
                    .overviews
                    .get(&remote.computer.id)
                    .and_then(|overview| overview.sessions.get(id))
                    .is_some_and(|session| {
                        !matches!(
                            session.status.status.effective(),
                            Status::Stopped | Status::Error
                        )
                    })
        })
    }

    pub(crate) fn remote_terminal_size(&self, id: &str) -> Option<(u16, u16)> {
        let remote = self.workspace.as_ref()?;
        remote
            .terminals
            .get(id)
            .map(|pane| pane.attachment.terminal.size())
            .or_else(|| remote.sizes.get(id).map(|size| (size.cols, size.rows)))
    }

    pub(crate) fn remote_terminal_palette(
        &self,
        cx: &App,
    ) -> Option<runner_terminal::palette::TerminalPalette> {
        let remote = self.workspace.as_ref()?;
        state(&self.app_store, cx)
            .read(cx)
            .overviews
            .get(&remote.computer.id)?
            .terminal_palette
            .clone()
            .map(|palette| runner_terminal::terminal::palette_from_wire(palette.into()))
    }

    pub(crate) fn configure_remote_terminals(&self, cx: &App) {
        let Some(remote) = self.workspace.as_ref() else {
            return;
        };
        for pane in remote.terminals.values() {
            app_settings::configure_terminal(&pane.attachment.terminal, self.settings(cx));
        }
    }

    pub(crate) fn remote_terminal_failed(&self, id: &str) -> bool {
        self.workspace
            .as_ref()
            .is_some_and(|remote| remote.errors.contains(id))
    }

    pub(crate) fn focus_remote_terminal(
        &self,
        id: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if let Some(pane) = self
            .workspace
            .as_ref()
            .and_then(|remote| remote.terminals.get(id))
        {
            pane.attachment.terminal_focus.focus(window, cx);
            true
        } else {
            false
        }
    }

    pub(crate) fn remote_terminal_focus(&self, id: &str) -> Option<FocusHandle> {
        self.workspace
            .as_ref()
            .and_then(|remote| remote.terminals.get(id))
            .map(|pane| pane.attachment.terminal_focus.clone())
    }

    pub(crate) fn visit_computer_with_item(
        &mut self,
        computer: Computer,
        initial_item: Option<Item>,
        sidebar_collapsed: bool,
        window_label: &str,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) -> bool {
        if let Some(remote) = self
            .workspace
            .as_mut()
            .filter(|remote| remote.computer.id == computer.id)
        {
            remote.computer = computer.clone();
            let picker_had_focus = self.ui.picker_focus.contains_focused(window, cx);
            self.ui.picker_open = false;
            if picker_had_focus || window.focused(cx).is_none() {
                self.root_focus.focus(window, cx);
            }
            if computer.is_turned_off() {
                remote.connection = Connection::TurnedOff;
                remote._follow = None;
                cx.notify();
                return false;
            }
            if !matches!(
                remote.connection,
                Connection::Unreachable | Connection::Revoked | Connection::Forgotten
            ) {
                if matches!(remote.connection, Connection::Paused | Connection::Offline) {
                    state(&self.app_store, cx)
                        .read(cx)
                        .send(Command::Retry(computer.id));
                }
                cx.notify();
                return false;
            }
            remote.terminals.clear();
            remote.pending.clear();
            remote.pending_takes.clear();
            remote.recovery.clear();
            remote.attachment_generation = remote.attachment_generation.wrapping_add(1);
            remote.errors.clear();
            state(&self.app_store, cx)
                .read(cx)
                .send(Command::Retry(computer.id));
            return false;
        }
        self.remember_remote_selection(cx);
        if let Some(remote) = &self.workspace {
            remote
                .mission_workspace
                .update(cx, |workspace, cx| workspace.release_window(cx));
        }
        self.ui.epoch += 1;
        let epoch = self.ui.epoch;
        let clients = state(&self.app_store, cx);
        let turned_off = computer.is_turned_off();
        let follow = (!turned_off).then(|| clients.read(cx).follow(computer.id.clone()));
        let usage = clients.read(cx).watch_usage(computer.id.clone(), false);
        let (wake, mut wakes) = futures::channel::mpsc::unbounded();
        let wake_task = cx.spawn(async move |weak, cx| {
            use futures::FutureExt as _;
            while let Some(address) = wakes.next().await {
                let mut changed = std::collections::BTreeSet::from([address]);
                let delay = cx
                    .background_executor()
                    .timer(std::time::Duration::from_millis(4))
                    .fuse();
                futures::pin_mut!(delay);
                loop {
                    futures::select_biased! {
                        _ = delay => break,
                        wake = wakes.next().fuse() => {
                            if let Some(address) = wake {
                                changed.insert(address);
                            } else {
                                break;
                            }
                        }
                    }
                }
                if weak
                    .update(cx, |root, cx| {
                        root.handle_remote_terminal_wakes(epoch, changed, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let pair_epoch = clients
            .read(cx)
            .pair_epochs
            .get(&computer.id)
            .copied()
            .unwrap_or_default();
        let access = clients.update(cx, |state, cx| state.front_page_access(&computer, cx));
        let front_page =
            crate::surfaces::front_page::FrontPageClient::remote(self.core(cx).clone(), access);
        let selection = self
            .ui
            .selections
            .remove(&computer.id)
            .filter(|selection| {
                selection.fingerprint == computer.fingerprint
                    && clients.read(cx).overviews.contains_key(&computer.id)
            })
            .unwrap_or_default();
        let initial_activate_tab = match &initial_item {
            Some(Item::Tab(id)) => Some(id.clone()),
            _ => None,
        };
        let initial_activate_mission = match &initial_item {
            Some(Item::Mission(id)) => Some(id.clone()),
            _ => None,
        };
        let initial_active = initial_item.or(selection.active);
        let shell = cx.weak_entity();
        let sidebar =
            cx.new(|sidebar_cx| Sidebar::new(shell, self.app_store.clone(), None, sidebar_cx));
        sidebar.update(cx, |sidebar, cx| {
            sidebar.set_front_page_target(front_page.clone(), cx)
        });
        self.restore_pending_archive_marks(&computer.id, &sidebar, cx);
        let shell = cx.weak_entity();
        let mission_state = selection.mission_state;
        let mission_workspace = cx.new(|workspace_cx| {
            let mut workspace = MissionWorkspace::new_remote(
                window_label.to_owned(),
                shell,
                self.app_store.clone(),
                front_page.clone(),
                window,
                workspace_cx,
            )
            .with_sidebar(sidebar.downgrade());
            if let Some(mission_state) = mission_state {
                workspace.restore_remote_state(mission_state);
            }
            workspace
        });
        self.workspace = Some(RemoteWindow {
            mission_workspace,
            sidebar,
            sidebar_collapsed,
            sidebar_width: self.settings(cx).sidebar_width,
            front_page,
            computer,
            _follow: follow,
            _usage: usage,
            active: initial_active,
            layouts: selection.layouts,
            chat_panel_open_by_tab: HashMap::new(),
            chat_panel_modes: HashMap::new(),
            panel_chat_by_tab: HashMap::new(),
            overview_revision: 0,
            last_overview: None,
            cached_visible_sessions: HashSet::new(),
            resize_draft: None,
            resizing_split: None,
            drawer_resizing: false,
            pane_bounds: HashMap::new(),
            layout_hints: HashMap::new(),
            actions_pending: HashSet::new(),
            sync_viewed_epochs: HashMap::new(),
            closing_layouts: HashMap::new(),
            shell_placement: Arc::new(Mutex::new(None)),
            catalog: None,
            library_catalog: None,
            library_request: 0,
            library_target: None,
            role_surfaces: crate::surfaces::roles::RoleSurfaces::new_remote(
                cx.entity(),
                self.settings(cx).roles_page_size,
                epoch,
                cx,
            ),
            crew_surfaces: crate::surfaces::crews::CrewSurfaces::new_remote(
                cx.entity(),
                self.settings(cx).crews_page_size,
                epoch,
                cx,
            ),
            catalog_target: None,
            catalog_synced_project_ids: None,
            delete_project: None,
            delete_project_busy: false,
            delete_project_keep_members: false,
            delete_project_force: false,
            delete_project_error: None,
            navigation_generation: 0,
            activate_session: None,
            activate_placement: None,
            activate_shell_focus: None,
            reopen_sessions: HashSet::new(),
            opened_tabs: HashSet::new(),
            opened_missions: HashSet::new(),
            take_sessions: HashSet::new(),
            activate_tab: initial_activate_tab,
            activate_mission: initial_activate_mission,
            viewed_tabs: Vec::new(),
            landed_at: None,
            form_generation: 0,
            terminals: HashMap::new(),
            secondaries: HashSet::new(),
            mission_secondary: false,
            mission_primary_label: None,
            reported_subjects: Vec::new(),
            window_handle: window.window_handle(),
            dropped_terminal_focuses: Vec::new(),
            recovery: HashSet::new(),
            terminal_epoch: clients.read(cx).terminal_epoch,
            pair_epoch,
            attachment_generation: 0,
            pending: HashMap::new(),
            pending_takes: HashMap::new(),
            sizes: HashMap::new(),
            errors: HashSet::new(),
            connected: Arc::new(AtomicBool::new(false)),
            connection: if turned_off {
                Connection::TurnedOff
            } else {
                Connection::Opening
            },
            epoch,
            wake,
            _wake_task: wake_task,
            pending_title_sessions: std::collections::BTreeSet::new(),
            title_cooldown_active: false,
            title_cooldown_task: None,
        });
        self.ui.picker_open = false;
        self.root_focus.focus(window, cx);
        cx.notify();
        true
    }

    pub(crate) fn return_to_this_computer(
        &mut self,
        focus_root: bool,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.remember_remote_selection(cx);
        if let Some(remote) = &self.workspace {
            remote
                .mission_workspace
                .update(cx, |workspace, cx| workspace.release_window(cx));
        }
        self.workspace = None;
        self.ui.picker_open = false;
        if focus_root {
            self.root_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn remember_remote_selection(&mut self, cx: &App) {
        if let Some(remote) = &self.workspace {
            self.ui.selections.insert(
                remote.computer.id.clone(),
                RemoteSelection {
                    fingerprint: remote.computer.fingerprint.clone(),
                    active: remote.active.clone(),
                    layouts: remote.layouts.clone(),
                    mission_state: remote.mission_workspace.read(cx).snapshot_remote_state(),
                },
            );
        }
    }

    pub(crate) fn remote_mission_workspace(&self) -> Option<Entity<MissionWorkspace>> {
        let remote = self.workspace.as_ref()?;
        matches!(
            remote.active,
            Some(crate::surfaces::remote_client::RemoteItem::Mission(_))
        )
        .then(|| remote.mission_workspace.clone())
    }

    pub(crate) fn mission_workspace_entity(&self) -> Option<Entity<MissionWorkspace>> {
        self.workspace
            .as_ref()
            .map(|remote| remote.mission_workspace.clone())
    }

    pub(crate) fn computer_id(&self) -> Option<&str> {
        self.workspace
            .as_ref()
            .map(|remote| remote.computer.id.as_str())
    }

    pub(crate) fn active_host_name(&self) -> Option<&str> {
        self.workspace
            .as_ref()
            .map(|remote| remote.computer.name.as_str())
    }

    pub(crate) fn active_host_identity(&self) -> Option<(String, String)> {
        self.workspace.as_ref().map(|remote| {
            (
                remote.computer.name.clone(),
                remote.computer.info.platform.clone(),
            )
        })
    }

    pub(crate) fn remote_catalog(&self) -> Option<&runner_core::companion::Catalog> {
        let remote = self.workspace.as_ref()?;
        remote.library_catalog.as_ref().or(remote.catalog.as_ref())
    }

    pub(crate) fn active_tab_layout(&self) -> Option<&PaneLayout> {
        let remote = self.workspace.as_ref()?;
        let Some(Item::Tab(id)) = remote.active.as_ref() else {
            return None;
        };
        remote.layouts.get(id)
    }

    pub(crate) fn active_group_upload_target(&self, cx: &App) -> Option<(String, Vec<String>)> {
        let remote = self.workspace.as_ref()?;
        let computer = remote.computer.id.clone();
        let overview = state(&self.app_store, cx)
            .read(cx)
            .overviews
            .get(&computer)
            .cloned();
        let mut sessions = Vec::new();
        let mut push_unique = |id: String| {
            if !sessions.contains(&id) {
                sessions.push(id);
            }
        };
        match remote.active.as_ref()? {
            Item::Tab(tab_id) => {
                if let Some(layout) = remote.layouts.get(tab_id) {
                    for id in layout.all_session_ids() {
                        push_unique(id);
                    }
                }
                if let Some(tab) = overview
                    .as_ref()
                    .and_then(|overview| overview.tabs.iter().find(|tab| &tab.id == tab_id))
                {
                    collect_overview_pane_sessions(&tab.panes, &mut push_unique);
                    for shell in &tab.shells {
                        push_unique(shell.clone());
                    }
                }
            }
            Item::Mission(mission_id) => {
                for id in remote
                    .mission_workspace
                    .read(cx)
                    .remote_all_control_sessions(cx)
                {
                    push_unique(id);
                }
                if let Some(mission) = overview.as_ref().and_then(|overview| {
                    overview
                        .missions
                        .iter()
                        .find(|mission| &mission.id == mission_id)
                }) {
                    for member in &mission.members {
                        push_unique(member.session.clone());
                    }
                    for shell in &mission.shells {
                        push_unique(shell.clone());
                    }
                }
            }
            _ => return None,
        }
        Some((computer, sessions))
    }

    pub(crate) fn current_subjects(&self) -> Vec<runner_core::protocol::window::Subject> {
        let Some(remote) = self.workspace.as_ref() else {
            return Vec::new();
        };
        let computer = remote.computer.id.clone();
        match remote.active.as_ref() {
            Some(Item::Tab(tab_id)) => remote
                .layouts
                .get(tab_id)
                .map(|layout| {
                    layout
                        .all_session_ids()
                        .into_iter()
                        .map(
                            |session| runner_core::protocol::window::Subject::RemoteChat {
                                computer: computer.clone(),
                                session,
                            },
                        )
                        .collect()
                })
                .unwrap_or_default(),
            Some(Item::Mission(mission_id)) => {
                vec![runner_core::protocol::window::Subject::RemoteMission {
                    computer,
                    mission: mission_id.clone(),
                }]
            }
            _ => Vec::new(),
        }
    }

    pub(crate) fn remote_visibility(
        &self,
        route: &AppRoute,
        panes: &crate::surfaces::panes::PaneState,
        window: &Window,
        cx: &App,
    ) -> crate::app_store::RemoteVisibilityUpdate {
        let Some(remote) = self.workspace.as_ref() else {
            return crate::app_store::RemoteVisibilityUpdate {
                computer: None,
                focused: None,
                visible: Vec::new(),
            };
        };
        let computer = Some(remote.computer.id.clone());
        let visible = remote.visible_session_ids(route, panes, cx);
        let focused = if window.is_window_active() {
            visible
                .iter()
                .find(|id| {
                    remote
                        .terminals
                        .get(id.as_str())
                        .is_some_and(|pane| pane.attachment.terminal_focus.is_focused(window))
                })
                .cloned()
        } else {
            None
        };
        crate::app_store::RemoteVisibilityUpdate {
            computer,
            focused,
            visible,
        }
    }

    pub(crate) fn clear_hidden_live_titles(
        &mut self,
        visible: &[String],
        cx: &App,
    ) -> HashSet<String> {
        let Some(computer_id) = self.workspace.as_ref().map(|r| r.computer.id.clone()) else {
            return HashSet::new();
        };
        let overview = state(&self.app_store, cx)
            .read(cx)
            .overviews
            .get(&computer_id)
            .cloned();
        self.workspace
            .as_mut()
            .map(|remote| remote.clear_hidden_live_titles(visible, overview.as_ref()))
            .unwrap_or_default()
    }

    pub(crate) fn active_remote_mission_subject(
        &self,
    ) -> Option<runner_core::protocol::window::Subject> {
        let remote = self.workspace.as_ref()?;
        let Some(Item::Mission(mission_id)) = remote.active.as_ref() else {
            return None;
        };
        Some(runner_core::protocol::window::Subject::RemoteMission {
            computer: remote.computer.id.clone(),
            mission: mission_id.clone(),
        })
    }

    pub(crate) fn set_secondaries(&mut self, secondaries: HashSet<String>) {
        if let Some(remote) = self.workspace.as_mut() {
            for id in &secondaries {
                remote.take_sessions.remove(id);
            }
            remote.secondaries = secondaries;
        }
    }

    pub(crate) fn set_mission_secondary(
        &mut self,
        secondary: bool,
        primary_label: Option<String>,
        cx: &mut Context<NativeRoot>,
    ) {
        if let Some(remote) = self.workspace.as_mut() {
            remote.mission_secondary = secondary;
            remote.mission_primary_label = primary_label.clone();
            let workspace = remote.mission_workspace.clone();
            workspace.update(cx, |ws, cx| {
                ws.set_remote_secondary(secondary, primary_label, cx)
            });
        }
    }

    pub(crate) fn sync_transport_passiveness(&mut self, cx: &mut Context<NativeRoot>) {
        let Some(remote) = self.workspace.as_mut() else {
            return;
        };
        let active_tab_ids: HashSet<String> = match remote.active.as_ref() {
            Some(Item::Tab(tab_id)) => remote
                .layouts
                .get(tab_id)
                .map(|layout| layout.all_session_ids().into_iter().collect())
                .unwrap_or_default(),
            _ => HashSet::new(),
        };
        let active_tab_secondary = active_tab_ids
            .iter()
            .any(|id| remote.secondaries.contains(id));
        let active_mission_ids: HashSet<String> = if matches!(remote.active, Some(Item::Mission(_)))
        {
            remote
                .mission_workspace
                .read(cx)
                .remote_all_control_sessions(cx)
                .into_iter()
                .collect()
        } else {
            HashSet::new()
        };
        let mut promoted = Vec::new();
        for (id, pane) in &mut remote.terminals {
            // Only sessions in the currently active, owned tab or mission may write;
            // retained hidden tabs/missions remain passive so navigating away from a
            // duplicate never promotes or resizes the primary window's terminal.
            let (is_active, is_secondary) = if active_tab_ids.contains(id) {
                (
                    true,
                    active_tab_secondary || remote.secondaries.contains(id),
                )
            } else if active_mission_ids.contains(id) {
                (true, remote.mission_secondary)
            } else {
                (false, pane.was_secondary)
            };
            let passive = !is_active || is_secondary;
            let was_secondary = pane.was_secondary;
            pane.was_secondary = is_secondary;
            let _ = pane.transport.set_passive(passive);
            if is_active && !is_secondary && was_secondary {
                pane.auto_taken = false;
                promoted.push(id.clone());
            }
            if passive {
                pane.attachment.terminal_input.update(cx, |input, _| {
                    input.cancel_composition();
                });
            }
        }
        for (id, pending) in &remote.pending {
            let (is_active, is_secondary) = if active_tab_ids.contains(id) {
                (
                    true,
                    active_tab_secondary || remote.secondaries.contains(id),
                )
            } else if active_mission_ids.contains(id) {
                (true, remote.mission_secondary)
            } else {
                (false, true)
            };
            let passive = !is_active || is_secondary;
            let _ = pending.transport.set_passive(passive);
            if passive {
                remote.pending_takes.remove(id);
            }
        }
        // A promoted window that inherits Desktop control from the closed/demoted
        // primary immediately pushes its own measured grid geometry so the host
        // refits without waiting for another resize event.
        if remote.connection == Connection::Connected {
            for id in promoted {
                let fallback = remote.sizes.get(&id).copied();
                if let Some(pane) = remote.terminals.get(&id) {
                    if !pane.transport.is_passive() && pane.attachment.terminal.control().desktop()
                    {
                        if let Some(size) = pane
                            .attachment
                            .terminal_interaction
                            .read(cx)
                            .pane_size
                            .or(fallback)
                        {
                            pane.attachment.terminal.resize(
                                size.cols,
                                size.rows,
                                size.cell_width,
                                size.cell_height,
                            );
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn single_pane_control_meta(
        &self,
        session_id: &str,
        cx: &App,
    ) -> Option<crate::terminal::control::ControlBarMeta> {
        let remote = self.workspace.as_ref()?;
        let pane = remote.terminals.get(session_id)?;
        let (cols, rows) = pane.attachment.terminal.size();
        let pane_size = pane
            .attachment
            .terminal_interaction
            .read(cx)
            .pane_size
            .or_else(|| remote.sizes.get(session_id).copied());
        Some(crate::terminal::control::ControlBarMeta::SinglePane {
            cols,
            rows,
            pane_cols: pane_size.map(|size| size.cols),
            pane_rows: pane_size.map(|size| size.rows),
        })
    }

    pub(crate) fn tab_control_bar_kind(
        &self,
        layout: &PaneLayout,
        is_secondary: bool,
        cx: &App,
    ) -> Option<crate::terminal::control::ControlBarKind> {
        let remote = self.workspace.as_ref()?;
        let overview = state(&self.app_store, cx)
            .read(cx)
            .overviews
            .get(&remote.computer.id)
            .cloned()?;
        let running_ids = layout
            .all_session_ids()
            .into_iter()
            .filter(|id| {
                overview.sessions.get(id).is_some_and(|session| {
                    !matches!(
                        session.status.status.effective(),
                        Status::Stopped | Status::Error
                    )
                })
            })
            .collect::<Vec<_>>();
        self.remote_group_control_bar_kind(&running_ids, is_secondary)
    }

    pub(crate) fn mission_control_bar_kind(
        &self,
        running_ids: &[String],
        is_secondary: bool,
        _cx: &App,
    ) -> Option<crate::terminal::control::ControlBarKind> {
        self.remote_group_control_bar_kind(running_ids, is_secondary)
    }

    fn remote_group_control_bar_kind(
        &self,
        running_ids: &[String],
        is_secondary: bool,
    ) -> Option<crate::terminal::control::ControlBarKind> {
        use crate::terminal::control::ControlBarKind;
        use runner_core::protocol::terminal::TerminalController;

        let remote = self.workspace.as_ref()?;
        if running_ids.is_empty() {
            return None;
        }
        let attached = running_ids
            .iter()
            .filter_map(|id| remote.terminals.get(id))
            .collect::<Vec<_>>();
        if matches!(
            remote.connection,
            Connection::Reconnecting | Connection::Paused | Connection::Offline
        ) && !attached.is_empty()
        {
            let (name, host_desktop) = attached
                .iter()
                .find_map(
                    |pane| match &pane.attachment.terminal.control().controller {
                        TerminalController::Browser { name, .. } => Some((name.clone(), false)),
                        TerminalController::HostDesktop => {
                            Some((remote.computer.name.clone(), true))
                        }
                        _ => None,
                    },
                )
                .unwrap_or_else(|| (remote.computer.name.clone(), true));
            return Some(ControlBarKind::Offline { name, host_desktop });
        }
        if let Some((name, host_desktop)) =
            attached.iter().find_map(
                |pane| match &pane.attachment.terminal.control().controller {
                    TerminalController::HostDesktop => Some((remote.computer.name.clone(), true)),
                    TerminalController::Browser { name, .. } => Some((name.clone(), false)),
                    TerminalController::Desktop | TerminalController::None => None,
                },
            )
        {
            return Some(ControlBarKind::Remote { name, host_desktop });
        }
        if is_secondary {
            return Some(ControlBarKind::LocalDuplicate);
        }
        None
    }

    pub(crate) fn update_reported_subjects(
        &mut self,
        subjects: &[runner_core::protocol::window::Subject],
    ) -> bool {
        let Some(remote) = self.workspace.as_mut() else {
            return false;
        };
        if remote.reported_subjects == subjects {
            return false;
        }
        remote.reported_subjects = subjects.to_vec();
        true
    }

    pub(crate) fn record_reported_subjects(
        &mut self,
        subjects: Vec<runner_core::protocol::window::Subject>,
    ) {
        if let Some(remote) = self.workspace.as_mut() {
            remote.reported_subjects = subjects;
        }
    }

    pub(crate) fn release_demoted_terminal_focus(
        &mut self,
        secondaries: &HashMap<String, String>,
        focused: &FocusHandle,
    ) -> bool {
        let Some(remote) = self.workspace.as_mut() else {
            return false;
        };
        let demoted = secondaries.keys().any(|id| {
            remote
                .terminals
                .get(id)
                .is_some_and(|pane| &pane.attachment.terminal_focus == focused)
        });
        if demoted && !remote.dropped_terminal_focuses.contains(focused) {
            remote.dropped_terminal_focuses.push(focused.clone());
        }
        demoted
    }

    pub(crate) fn allows_auto_terminal_focus(&self, focused: Option<&FocusHandle>) -> bool {
        if self.ui.picker_open || self.ui.pair.is_some() {
            return false;
        }
        let Some(remote) = self.workspace.as_ref() else {
            return false;
        };
        if remote.delete_project.is_some() {
            return false;
        }
        focused.is_none_or(|handle| remote.dropped_terminal_focuses.contains(handle))
    }

    pub(crate) fn focus_terminal_and_clear_dropped(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(remote) = self.workspace.as_mut() {
            if let Some(pane) = remote.terminals.get(session_id) {
                pane.attachment.terminal_focus.focus(window, cx);
                remote.dropped_terminal_focuses.clear();
            }
        }
    }

    pub(crate) fn attached_title(&self, session_id: &str) -> Option<String> {
        let remote = self.workspace.as_ref()?;
        if !remote.cached_visible_sessions.contains(session_id) {
            return None;
        }
        remote
            .terminals
            .get(session_id)?
            .attachment
            .terminal
            .live_title()
    }

    pub(crate) fn attached_titles(&self) -> HashMap<String, String> {
        self.workspace
            .as_ref()
            .map(|remote| {
                remote
                    .terminals
                    .iter()
                    .filter(|(id, _)| remote.cached_visible_sessions.contains(*id))
                    .filter_map(|(id, pane)| {
                        pane.attachment
                            .terminal
                            .live_title()
                            .map(|title| (id.clone(), title))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn is_unpinned_shell(&self, session_id: &str, cx: &App) -> bool {
        let Some(remote) = self.workspace.as_ref() else {
            return false;
        };
        let clients = state(&self.app_store, cx).read(cx);
        let Some(session) = clients
            .overviews
            .get(&remote.computer.id)
            .and_then(|overview| overview.sessions.get(session_id))
        else {
            return false;
        };
        session.kind == runner_core::companion::SessionKind::Shell
            && !session
                .title_pinned
                .unwrap_or(session.default_title.is_none())
    }
}

impl NativeRoot {
    pub(crate) fn notify_remote_title_regions(
        &mut self,
        changed_shells: &HashSet<String>,
        notify_sidebar: bool,
        cx: &mut Context<Self>,
    ) {
        if changed_shells.is_empty() {
            return;
        }
        let Some((sidebar, mission_workspace, active_layout)) =
            self.remote_client.workspace.as_ref().map(|remote| {
                (
                    remote.sidebar.clone(),
                    remote.mission_workspace.clone(),
                    match &remote.active {
                        Some(Item::Tab(id)) => remote.layouts.get(id).cloned(),
                        _ => None,
                    },
                )
            })
        else {
            return;
        };
        if notify_sidebar {
            sidebar.update(cx, |_, cx| cx.notify());
        }
        mission_workspace.update(cx, |workspace, cx| {
            workspace.notify_drawer_strip_titles(changed_shells, cx);
        });
        if self.route == AppRoute::Settings {
            return;
        }
        let mut regions_to_notify = Vec::new();
        if let Some(layout) = active_layout {
            for leaf in layout.root.leaves() {
                if leaf
                    .session_id
                    .as_deref()
                    .is_some_and(|id| changed_shells.contains(id))
                {
                    let key = format!("pane:{}:{}", layout.id, leaf.id);
                    if let Some(region) = self.render_regions.get(&key) {
                        regions_to_notify.push(region.clone());
                    }
                }
            }
        }
        if self.chat_panel_is_open(cx)
            && self
                .active_chat_detail
                .as_ref()
                .map(|detail| detail.session_id.as_str())
                .is_some_and(|followed| {
                    changed_shells.contains(followed)
                        && self.split_following_badge(followed, cx).is_some()
                })
            && let Some(region) = self.render_regions.get("side-panel")
        {
            regions_to_notify.push(region.clone());
        }
        for region in regions_to_notify {
            region.update(cx, |_, cx| cx.notify());
        }
    }

    fn publish_or_coalesce_remote_titles(
        &mut self,
        epoch: u64,
        sessions: std::collections::BTreeSet<String>,
        cx: &mut Context<Self>,
    ) {
        const TITLE_COALESCE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(120);
        let Some(remote) = self
            .remote_client
            .workspace
            .as_mut()
            .filter(|remote| remote.epoch == epoch)
        else {
            return;
        };
        if remote.title_cooldown_active {
            remote.pending_title_sessions.extend(sessions);
            return;
        }
        remote.title_cooldown_active = true;
        let immediate: HashSet<String> = sessions.into_iter().collect();
        self.notify_remote_title_regions(&immediate, true, cx);
        let task = cx.spawn(async move |weak, cx| loop {
            cx.background_executor()
                .timer(TITLE_COALESCE_INTERVAL)
                .await;
            let keep_waiting = weak
                .update(cx, |root, cx| {
                    let Some(remote) = root
                        .remote_client
                        .workspace
                        .as_mut()
                        .filter(|remote| remote.epoch == epoch)
                    else {
                        return false;
                    };
                    let pending = std::mem::take(&mut remote.pending_title_sessions);
                    if pending.is_empty() {
                        remote.title_cooldown_active = false;
                        remote.title_cooldown_task = None;
                        false
                    } else {
                        let flushed: HashSet<String> = pending.into_iter().collect();
                        root.notify_remote_title_regions(&flushed, true, cx);
                        true
                    }
                })
                .unwrap_or(false);
            if !keep_waiting {
                break;
            }
        });
        if let Some(remote) = self
            .remote_client
            .workspace
            .as_mut()
            .filter(|remote| remote.epoch == epoch)
        {
            remote.title_cooldown_task = Some(task);
        }
    }

    fn handle_remote_terminal_wakes(
        &mut self,
        epoch: u64,
        changed: std::collections::BTreeSet<String>,
        cx: &mut Context<Self>,
    ) {
        let Some((computer_id, visible_sessions)) = self
            .remote_client
            .workspace
            .as_ref()
            .filter(|remote| remote.epoch == epoch)
            .map(|remote| {
                (
                    remote.computer.id.clone(),
                    remote.visible_session_ids(&self.route, &self.panes, cx),
                )
            })
        else {
            return;
        };
        if let Some(remote) = self
            .remote_client
            .workspace
            .as_mut()
            .filter(|remote| remote.epoch == epoch)
        {
            remote.cached_visible_sessions = visible_sessions.iter().cloned().collect();
        }
        let mut structural_changed = false;
        let mut metadata_title_changed = false;
        let mut shell_titles_changed = std::collections::BTreeSet::new();
        let updates = self.app_store.read(cx).terminal_updates.clone();
        for address in changed {
            if let Some((computer, session)) = runner_core::remote::terminal_target(&address) {
                if computer == computer_id {
                    let is_visible = visible_sessions.iter().any(|shown| shown == session);
                    let unpinned_shell = self.remote_client.is_unpinned_shell(session, cx);
                    if let Some(pane) = self
                        .remote_client
                        .workspace
                        .as_mut()
                        .filter(|remote| remote.epoch == epoch)
                        .and_then(|remote| remote.terminals.get_mut(session))
                    {
                        if !is_visible {
                            // Clear any delayed pre-pause OSC 2 title arriving while hidden so
                            // fresh host Overview titles stay authoritative without a new push.
                            pane.attachment.terminal.clear_live_title();
                        }
                        let label = terminal_label(&pane.attachment.terminal);
                        let structural = pane.last_label.0 != label.0
                            || pane.last_label.1 != label.1
                            || pane.last_label.2 != label.2;
                        let vt_title_changed = pane.last_label.3 != label.3;
                        if structural || vt_title_changed {
                            if pane.last_label.0 != label.0 {
                                metadata_title_changed = true;
                            }
                            pane.last_label = label;
                            if structural {
                                structural_changed = true;
                            }
                            if vt_title_changed && unpinned_shell {
                                shell_titles_changed.insert(session.to_owned());
                            }
                        }
                    }
                }
            }
            updates.update(cx, |_, cx| cx.emit(address));
        }
        let auto_take_changed = self.remote_client.reconcile_auto_take(cx);
        if structural_changed || auto_take_changed {
            let Some(remote) = self
                .remote_client
                .workspace
                .as_mut()
                .filter(|remote| remote.epoch == epoch)
            else {
                return;
            };
            let pending_titles = std::mem::take(&mut remote.pending_title_sessions);
            let sidebar = (metadata_title_changed
                || !shell_titles_changed.is_empty()
                || !pending_titles.is_empty())
            .then(|| remote.sidebar.clone());
            let mission_workspace = remote.mission_workspace.clone();
            let mut drawer_titles: HashSet<String> = shell_titles_changed.into_iter().collect();
            drawer_titles.extend(pending_titles);
            if let Some(sidebar) = sidebar {
                sidebar.update(cx, |_, cx| cx.notify());
            }
            if !drawer_titles.is_empty() {
                mission_workspace.update(cx, |workspace, cx| {
                    workspace.notify_drawer_strip_titles(&drawer_titles, cx);
                });
            }
            cx.notify();
        } else if !shell_titles_changed.is_empty() {
            self.publish_or_coalesce_remote_titles(epoch, shell_titles_changed, cx);
        }
    }
}

fn collect_overview_pane_sessions(
    pane: &runner_core::companion::Pane,
    push: &mut impl FnMut(String),
) {
    match pane {
        runner_core::companion::Pane::Leaf {
            session: Some(session),
        } => push(session.clone()),
        runner_core::companion::Pane::Split { a, b, .. } => {
            collect_overview_pane_sessions(a, push);
            collect_overview_pane_sessions(b, push);
        }
        runner_core::companion::Pane::Leaf { session: None }
        | runner_core::companion::Pane::Unknown(_) => {}
    }
}
