use crate::*;

mod init;
mod store;

#[derive(Clone)]
pub(crate) struct GlobalNativePaths(pub(crate) NativePaths);

impl Global for GlobalNativePaths {}

pub(crate) const INITIAL_COLS: u16 = 100;

pub(crate) const INITIAL_ROWS: u16 = 30;

pub(crate) const PANE_HEADER_HEIGHT: f32 = 34.;

pub(crate) const WINDOW_STATE_SAVE_DELAY_MS: u64 = 300;

/// How long after landing on a tab a close does nothing. Terminal tabs close
/// with no prompt and cannot be restored, so a double ⌘W must not take the tab
/// the first press landed on.
pub(crate) const TAB_LANDING_CLOSE_GUARD: Duration = Duration::from_millis(500);

pub(crate) struct AttachedChat {
    pub(crate) terminal: Arc<TerminalMirror>,
    pub(crate) _terminal_view: TerminalView,
    pub(crate) terminal_interaction: Entity<TerminalInteraction>,
    pub(crate) terminal_scrollbar: Entity<Scrollbar>,
    pub(crate) terminal_input: Entity<TerminalInput>,
    pub(crate) _terminal_input_subscription: Subscription,
    pub(crate) _terminal_focus_subscription: Option<Subscription>,
    pub(crate) terminal_focus: FocusHandle,
    pub(crate) terminal_find: Entity<crate::terminal::TerminalFind>,
}

#[derive(Clone)]
pub(crate) struct SplitResizeDrag {
    pub(crate) split_id: String,
    pub(crate) orientation: SplitOrientation,
}

#[derive(Clone)]
pub(crate) struct PaneDrag {
    pub(crate) tab_id: String,
    pub(crate) pane_id: String,
    pub(crate) label: String,
    pub(crate) icon: ChatIcon,
    pub(crate) live: bool,
}

impl Render for PaneDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(rems(220. / 16.))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(rems(6. / 16.))
            .bg(theme::panel())
            .border_1()
            .border_color(theme::border())
            .shadow_lg()
            .text_size(theme::text_ui())
            .text_color(theme::text())
            .child(self.icon.render(
                rems(12. / 16.),
                self.icon.color(theme::text(), self.live),
                self.live,
            ))
            .child(div().min_w(px(0.)).truncate().child(self.label.clone()))
    }
}

#[derive(Clone)]
pub(crate) struct DrawerResizeDrag;

impl Render for DrawerResizeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(1.)).h(px(1.))
    }
}

impl Render for SplitResizeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(1.)).h(px(1.))
    }
}

pub(crate) struct SidebarVisibilityTransition {
    pub(crate) start: f32,
    pub(crate) target: f32,
    pub(crate) started_at: Option<Instant>,
}

#[derive(Clone, Debug)]
pub(crate) struct ChatRestoreFallback {
    pub(crate) offer_id: u64,
    pub(crate) target: crate::surfaces::front_page::FrontPageTarget,
    pub(crate) pane_id: String,
    pub(crate) session_id: String,
    pub(crate) prompt: crate::surfaces::worktree_restore::RestoreFallbackPrompt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CloseTarget {
    ChatDrawer,
    MissionDrawer,
    Pane,
    Tab,
    None,
}

pub(crate) fn close_target(
    route: &AppRoute,
    leaves: usize,
    chat_drawer_focused: bool,
    mission_drawer_focused: bool,
) -> CloseTarget {
    if *route == AppRoute::Chat && chat_drawer_focused {
        CloseTarget::ChatDrawer
    } else if matches!(route, AppRoute::Mission(_)) && mission_drawer_focused {
        CloseTarget::MissionDrawer
    } else if *route == AppRoute::Chat && leaves > 1 {
        CloseTarget::Pane
    } else if *route == AppRoute::Chat && leaves == 1 {
        CloseTarget::Tab
    } else {
        CloseTarget::None
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum RuntimeLocation {
    Chat(String),
    Mission(String),
    Entity(AppRoute),
}

pub(crate) const RUNTIME_NAVIGATION_HISTORY_LIMIT: usize = 64;

pub(crate) struct WindowNavigationState {
    pub(crate) tab_landed_at: Option<Instant>,
    pub(crate) settings_return_route: AppRoute,
    pub(crate) settings_return_remote_drawer_shell: Option<String>,
    pub(crate) chat_restore_fallback: Option<ChatRestoreFallback>,
    restore_fallback_seq: u64,
    pub(crate) runtime_navigation_history: Vec<RuntimeLocation>,
    pub(crate) runtime_navigation_index: Option<usize>,
}

impl WindowNavigationState {
    pub(crate) fn new(initial_route: AppRoute, active_session_id: Option<String>) -> Self {
        let runtime_navigation_history = match &initial_route {
            AppRoute::Chat => active_session_id
                .map(|session_id| vec![RuntimeLocation::Chat(session_id)])
                .unwrap_or_default(),
            AppRoute::Mission(mission_id) => vec![RuntimeLocation::Mission(mission_id.clone())],
            AppRoute::NewRole
            | AppRoute::RoleDetail(_)
            | AppRoute::NewCrew
            | AppRoute::CrewEditor(_) => vec![RuntimeLocation::Entity(initial_route.clone())],
            _ => Vec::new(),
        };
        let runtime_navigation_index = (!runtime_navigation_history.is_empty()).then_some(0);
        Self {
            tab_landed_at: None,
            settings_return_route: initial_route,
            settings_return_remote_drawer_shell: None,
            chat_restore_fallback: None,
            restore_fallback_seq: 0,
            runtime_navigation_history,
            runtime_navigation_index,
        }
    }

    pub(crate) fn record_location(&mut self, location: RuntimeLocation) {
        if self
            .runtime_navigation_index
            .and_then(|index| self.runtime_navigation_history.get(index))
            == Some(&location)
        {
            return;
        }
        let keep = self.runtime_navigation_index.map_or(0, |index| index + 1);
        self.runtime_navigation_history.truncate(keep);
        self.runtime_navigation_history.push(location);
        if self.runtime_navigation_history.len() > RUNTIME_NAVIGATION_HISTORY_LIMIT {
            let excess = self.runtime_navigation_history.len() - RUNTIME_NAVIGATION_HISTORY_LIMIT;
            self.runtime_navigation_history.drain(..excess);
        }
        self.runtime_navigation_index = self.runtime_navigation_history.len().checked_sub(1);
    }

    pub(crate) fn page_navigation_state(&self, disabled: bool) -> (bool, bool) {
        let can_go_back = !disabled && self.runtime_navigation_index.is_some_and(|index| index > 0);
        let can_go_forward = !disabled
            && self
                .runtime_navigation_index
                .is_some_and(|index| index + 1 < self.runtime_navigation_history.len());
        (can_go_back, can_go_forward)
    }

    pub(crate) fn viewed_history(&self) -> &[RuntimeLocation] {
        let viewed = self.runtime_navigation_index.map_or(0, |index| index + 1);
        let end = viewed.min(self.runtime_navigation_history.len());
        &self.runtime_navigation_history[..end]
    }

    pub(crate) fn enter_settings(
        &mut self,
        return_route: AppRoute,
        remote_drawer_shell: Option<String>,
    ) {
        self.settings_return_route = return_route;
        self.settings_return_remote_drawer_shell = remote_drawer_shell;
    }

    pub(crate) fn set_restore_fallback(
        &mut self,
        target: crate::surfaces::front_page::FrontPageTarget,
        pane_id: String,
        session_id: String,
        prompt: crate::surfaces::worktree_restore::RestoreFallbackPrompt,
    ) {
        self.restore_fallback_seq = self.restore_fallback_seq.wrapping_add(1);
        self.chat_restore_fallback = Some(ChatRestoreFallback {
            offer_id: self.restore_fallback_seq,
            target,
            pane_id,
            session_id,
            prompt,
        });
    }

    pub(crate) fn clear_restore_fallback_for_session(&mut self, session_id: &str) {
        self.chat_restore_fallback
            .take_if(|fallback| fallback.session_id == session_id);
    }

    pub(crate) fn clear_local_restore_fallback_for_session(&mut self, session_id: &str) {
        self.chat_restore_fallback.take_if(|fallback| {
            fallback.target == crate::surfaces::front_page::FrontPageTarget::Local
                && fallback.session_id == session_id
        });
    }

    pub(crate) fn dismiss_restore_fallback_offer(&mut self, offer_id: u64) -> bool {
        self.chat_restore_fallback
            .take_if(|fallback| fallback.offer_id == offer_id)
            .is_some()
    }

    pub(crate) fn take_matching_restore_fallback(
        &mut self,
        offer_id: u64,
        target: &crate::surfaces::front_page::FrontPageTarget,
        pane_id: &str,
        session_id: &str,
    ) -> Option<ChatRestoreFallback> {
        self.chat_restore_fallback.take_if(|fallback| {
            fallback.offer_id == offer_id
                && &fallback.target == target
                && fallback.pane_id == pane_id
                && fallback.session_id == session_id
        })
    }
}

impl SidebarVisibilityTransition {
    pub(crate) fn new(visible: bool) -> Self {
        Self::at(if visible { 1. } else { 0. })
    }

    pub(crate) fn at(value: f32) -> Self {
        Self {
            start: value,
            target: value,
            started_at: None,
        }
    }

    pub(crate) fn animate_to(
        &mut self,
        target: f32,
        now: Instant,
        duration: Duration,
    ) -> (f32, bool) {
        let current = self.value_at(now, duration);
        if self.target != target {
            self.start = current;
            self.target = target;
            self.started_at = Some(now);
        }
        let Some(started_at) = self.started_at else {
            return (self.target, false);
        };
        if now.saturating_duration_since(started_at) >= duration {
            self.start = self.target;
            self.started_at = None;
            return (self.target, false);
        }
        (self.value_at(now, duration), true)
    }

    pub(crate) fn value_at(&self, now: Instant, duration: Duration) -> f32 {
        let Some(started_at) = self.started_at else {
            return self.target;
        };
        let delta = (now.saturating_duration_since(started_at).as_secs_f32()
            / duration.as_secs_f32())
        .clamp(0., 1.);
        self.start + (self.target - self.start) * gpui::ease_in_out(delta)
    }
}

#[derive(Clone)]
pub(crate) struct ProjectDeleteConfirm {
    pub(crate) project_id: String,
    pub(crate) focus: FocusHandle,
    pub(crate) return_focus: Option<FocusHandle>,
}

impl ProjectDeleteConfirm {
    pub(crate) fn new(project_id: String, window: &mut Window, cx: &mut App) -> Self {
        let return_focus = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            project_id,
            focus,
            return_focus,
        }
    }

    pub(crate) fn restore_focus(self, window: &mut Window, cx: &mut App) {
        if let Some(focus) = self.return_focus {
            focus.focus(window, cx);
        }
    }
}

pub(crate) struct NativeRoot {
    pub(crate) composition: Entity<surfaces::render_cache::ShellComposition>,
    pub(crate) remote_client: surfaces::remote_client::RemoteClient,
    pub(crate) render_regions: HashMap<String, Entity<surfaces::render_cache::CachedRegion<Self>>>,
    pub(crate) window_label: String,
    pub(crate) last_window_title_host: Option<String>,
    pub(crate) log_dir: PathBuf,
    pub(crate) closing: bool,
    pub(crate) window_active: bool,
    pub(crate) last_remote_visibility: Option<crate::app_store::RemoteVisibilityUpdate>,
    pub(crate) app_store: Entity<AppStore>,
    pub(crate) store_revisions: StoreRevisions,
    pub(crate) terminal_title_revisions: HashMap<String, u64>,
    pub(crate) tabs: TabSet,
    pub(crate) attached: HashMap<String, AttachedChat>,
    pub(crate) root_focus: FocusHandle,
    pub(crate) chat_focus: FocusHandle,
    pub(crate) drawer_focus: FocusHandle,
    pub(crate) sidebar: Entity<Sidebar>,
    pub(crate) launchers: surfaces::start_chat::launcher::LauncherState,
    pub(crate) start_chat_modal: Option<StartChatModal>,
    pub(crate) template_import_modal: Option<surfaces::template_import::TemplateImportModal>,
    pub(crate) template_import_generation: u64,
    #[cfg(test)]
    pub(crate) template_import_in_flight: usize,
    pub(crate) project_delete_confirm: Option<ProjectDeleteConfirm>,
    pub(crate) project_delete_busy: bool,
    pub(crate) project_delete_keep_members: bool,
    pub(crate) chat_lifecycle: surfaces::chat::ChatLifecycleState,
    pub(crate) last_chat_attach_error: Option<String>,
    pub(crate) daemon_retrying: bool,
    pub(crate) chat_warning: Option<String>,
    pub(crate) active_chat_detail: Option<DirectSessionEntry>,
    pub(crate) archived_chat_detail: Option<DirectSessionEntry>,
    pub(crate) session_key_copy: Entity<CopyValueButton>,
    pub(crate) archived_session_key_copy: Entity<CopyValueButton>,
    pub(crate) archived_title_menu: Option<(String, Entity<PopoverMenu>)>,
    pub(crate) panes: surfaces::panes::PaneState,
    pub(crate) peer_files: surfaces::panes::PeerFilesManager,
    pub(crate) first_time_tips: crate::first_time_tips::FirstTimeTipState,
    pub(crate) pending_remote_archive_previews: HashMap<String, u64>,
    pub(crate) remote_archive_preview_seq: u64,
    #[cfg(test)]
    pub(crate) archive_check_gates:
        std::collections::VecDeque<crate::test_support::StagedReplyGate>,
    #[cfg(test)]
    pub(crate) remote_archive_preview_gates:
        std::collections::VecDeque<crate::test_support::StagedReplyGate>,
    pub(crate) runtime_changed_generation: u64,
    pub(crate) runtime_changed_task: Option<gpui::Task<()>>,
    #[cfg(test)]
    pub(crate) runtime_changed_gates:
        Arc<std::sync::Mutex<std::collections::VecDeque<crate::test_support::StagedReplyGate>>>,
    pub(crate) update_popover: surfaces::update_ui::UpdatePopoverState,
    pub(crate) quit_dialog: Option<Entity<surfaces::quit_dialog::QuitDialog>>,
    pub(crate) agent_tasks: surfaces::background_tasks::BackgroundTasks,
    pub(crate) agent_update: Option<Entity<surfaces::agent_update::AgentUpdateDialog>>,
    pub(crate) setup: surfaces::start_chat::setup::SetupState,
    pub(crate) last_focused_role_id: Option<String>,
    pub(crate) drawer_resizing: bool,
    pub(crate) sidebar_resizing: bool,
    pub(crate) chat_secondaries: HashMap<String, String>,
    pub(crate) error: Option<crate::i18n::Text>,
    pub(crate) settings_page: SettingsState,
    pub(crate) route: AppRoute,
    pub(crate) navigation: WindowNavigationState,
    pub(crate) usage: surfaces::app_shell::UsageState,
    /// Enabled agents with an update dot the sidebar Settings gear.
    pub(crate) agent_updates: Vec<runner_core::protocol::model::Runtime>,
    pub(crate) sidebar_collapsed: bool,
    pub(crate) sidebar_visibility: SidebarVisibilityTransition,
    pub(crate) side_panel: surfaces::side_panel::SidePanelState,
    pub(crate) command_palette: Entity<CommandPaletteState>,
    pub(crate) sidebar_preview: surfaces::app_shell::SidebarPreviewState,
    pub(crate) sidebar_switcher: surfaces::app_shell::SidebarSwitcherState,
    pub(crate) sidebar_team_add_menu: surfaces::app_shell::SidebarTeamAddMenuState,
    pub(crate) last_local_sidebar_selection: crate::app_settings::SidebarSelection,
    pub(crate) all_hosts_mode: bool,
    pub(crate) all_hosts_follows: HashMap<String, surfaces::remote_client::model::Follow>,
    pub(crate) titlebar_drag_armed: bool,
    pub(crate) window_state: window_state::WindowState,
    pub(crate) window_state_save_generation: u64,
    pub(crate) toasts: ToastHost,
    pub(crate) toast_timer: Option<gpui::Task<()>>,
    pub(crate) role_surfaces: RoleSurfaces,
    pub(crate) crew_surfaces: CrewSurfaces,
    pub(crate) mission_workspace: Entity<MissionWorkspace>,
    pub(crate) _appearance_subscription: Option<Subscription>,
    pub(crate) _activation_subscription: Option<Subscription>,
    pub(crate) _visibility_subscription: Option<Subscription>,
    pub(crate) _bounds_subscription: Option<Subscription>,
    pub(crate) _shortcut_keystroke_interceptor: Option<Subscription>,
    pub(crate) _updater_subscription: Subscription,
    pub(crate) _store_subscription: Subscription,
    pub(crate) _remote_pairing_subscription: Subscription,
    pub(crate) _focus_map_tasks: Option<[gpui::Task<()>; 2]>,
    pub(crate) _event_tasks: [gpui::Task<()>; 4],
}

impl NativeRoot {
    /// The `OSC 0/2` title the session's program is reporting, for surfaces
    /// that label a session by what it says it is doing (#587).
    pub(crate) fn attached_title(&self, session_id: &str, cx: &App) -> Option<String> {
        if self.remote_client.is_active() {
            return self.remote_client.attached_title(session_id);
        }
        self.local_attached_title(session_id, cx)
    }

    pub(crate) fn local_attached_title(&self, session_id: &str, cx: &App) -> Option<String> {
        self.app_store
            .read(cx)
            .bridge
            .session(session_id)
            .map(|terminal| terminal.title())
            .or_else(|| {
                self.attached
                    .get(session_id)
                    .map(|chat| chat.terminal.title())
            })
    }

    /// Every attached session's reported title, for surfaces that must tell a
    /// title change apart from ordinary terminal output: a wake fires on every
    /// burst of bytes, and only a few of those carry new words.
    pub(crate) fn attached_titles(&self, cx: &App) -> HashMap<String, String> {
        if self.remote_client.is_active() {
            return self.remote_client.attached_titles();
        }
        self.local_attached_titles(cx)
    }

    pub(crate) fn local_attached_titles(&self, cx: &App) -> HashMap<String, String> {
        self.attached
            .iter()
            .map(|(id, chat)| (id.clone(), chat.terminal.title()))
            .chain(self.app_store.read(cx).bridge.titles())
            .collect()
    }

    pub(crate) fn request_model_catalog(&self, runtime: &str, cx: &Context<Self>) {
        if let Some(runtime) = runner_core::protocol::model::Runtime::parse(runtime)
            .filter(|runtime| self.settings(cx).model_runtimes().contains(runtime))
        {
            let core = self.core(cx).clone();
            cx.background_spawn(async move {
                let _ = core.runtime_request_models(&[runtime]);
            })
            .detach();
        }
    }

    pub(crate) fn core<'a>(&self, cx: &'a App) -> &'a DaemonClient {
        &self.app_store.read(cx).client
    }

    pub(crate) fn settings<'a>(&self, cx: &'a App) -> &'a AppSettings {
        &self.app_store.read(cx).settings
    }

    pub(crate) fn remote_signed_in(&self, cx: &App) -> bool {
        let store = self.app_store.read(cx);
        store.remote_signed_in() || store.remote_clients.read(cx).is_signed_in()
    }

    pub(crate) fn has_paired_computers(&self, cx: &App) -> bool {
        self.app_store
            .read(cx)
            .remote_clients
            .read(cx)
            .has_paired_computers()
    }

    pub(crate) fn is_single_host_remote(&self) -> bool {
        self.remote_client.is_active() && !self.all_hosts_mode
    }

    pub(crate) fn all_hosts_available(&self, cx: &App) -> bool {
        self.has_paired_computers(cx)
            && self
                .settings(cx)
                .sidebar
                .is_preset_enabled_for(crate::app_settings::PresetKind::AllHosts, true)
    }

    pub(crate) fn all_hosts_online_count(&self, cx: &App) -> usize {
        let signed_in = self.remote_signed_in(cx);
        let scope = &self
            .settings(cx)
            .sidebar
            .view(crate::app_settings::PresetKind::AllHosts)
            .hosts;
        let clients = self.app_store.read(cx).remote_clients.read(cx);
        let remote_online = clients
            .all_hosts_sidebar_computers()
            .into_iter()
            .filter(|computer| {
                scope.includes(&computer.id)
                    && crate::surfaces::sidebar::all_hosts::classify_remote_host(
                        computer, clients, signed_in,
                    )
                    .is_online()
            })
            .count();
        1 + remote_online
    }

    pub(crate) fn all_hosts_picker_state(
        &self,
        cx: &App,
    ) -> crate::surfaces::remote_client::AllHostsPickerState {
        let available = self.all_hosts_available(cx);
        let online_count = if available {
            self.all_hosts_online_count(cx)
        } else {
            1
        };
        crate::surfaces::remote_client::AllHostsPickerState {
            active: self.all_hosts_mode,
            available,
            online_count,
            followed: self.all_hosts_follows.keys().cloned().collect(),
        }
    }

    pub(crate) fn is_all_hosts_sidebar_active(&self, cx: &App) -> bool {
        !self.closing
            && self.all_hosts_mode
            && self.route != AppRoute::Settings
            && self.sidebar.read(cx).sidebar_selection(cx)
                == crate::app_settings::SidebarSelection::View(
                    crate::app_settings::PresetKind::AllHosts,
                )
            && self.has_paired_computers(cx)
            && self
                .settings(cx)
                .sidebar
                .is_preset_enabled_for(crate::app_settings::PresetKind::AllHosts, true)
    }

    pub(crate) fn sync_all_hosts_follows(&mut self, cx: &mut Context<Self>) {
        let wants_follows = !self.closing
            && self.has_paired_computers(cx)
            && (self.is_all_hosts_sidebar_active(cx)
                || (self.route == AppRoute::Settings
                    && self.settings_page.pane
                        == crate::surfaces::settings::page::SettingsPane::Sidebar
                    && self.settings_page.sidebar.editing
                        == crate::app_settings::PresetKind::AllHosts));
        if !wants_follows {
            self.all_hosts_follows.clear();
            if !self.all_hosts_mode {
                let active_cid = self.remote_client.computer_id().map(str::to_owned);
                self.pending_remote_archive_previews.retain(|key, _| {
                    let Some(rest) = key.strip_prefix("remote:") else {
                        return true;
                    };
                    let Some((cid, _)) = rest.split_once(':') else {
                        return true;
                    };
                    active_cid.as_deref() == Some(cid)
                });
            }
            self.reconcile_remote_archive_confirm(cx);
            return;
        }
        let signed_in = self.remote_signed_in(cx);
        let scope = self
            .settings(cx)
            .sidebar
            .view(crate::app_settings::PresetKind::AllHosts)
            .hosts;
        let clients = self.app_store.read(cx).remote_clients.clone();
        let desired = clients.read(cx).all_hosts_follow_targets(signed_in, &scope);
        self.all_hosts_follows.retain(|id, _| desired.contains(id));
        for id in desired {
            self.all_hosts_follows
                .entry(id)
                .or_insert_with_key(|id| clients.read(cx).follow(id.clone()));
        }
    }

    pub(crate) fn reconcile_all_hosts_availability(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clients = self.app_store.read(cx).remote_clients.clone();
        let has_paired = self.has_paired_computers(cx);
        let loaded = clients.read(cx).computers_loaded;
        if has_paired {
            if !self.all_hosts_mode
                && self.remote_client.is_local()
                && self.settings(cx).sidebar.current
                    == crate::app_settings::SidebarSelection::View(
                        crate::app_settings::PresetKind::AllHosts,
                    )
                && self
                    .settings(cx)
                    .sidebar
                    .is_preset_enabled_for(crate::app_settings::PresetKind::AllHosts, true)
            {
                self.all_hosts_mode = true;
            }
            return;
        }
        let mut changed = false;
        if self.all_hosts_mode {
            self.all_hosts_mode = false;
            if self.is_single_host_remote() && self.update_popover.open {
                self.close_update_popover(window, cx);
            }
            changed = true;
        }
        if !self.all_hosts_follows.is_empty() {
            self.all_hosts_follows.clear();
        }
        self.reconcile_remote_archive_confirm(cx);
        if loaded {
            let reconciled = self.update_app_settings(cx, true, |settings| {
                settings.sidebar.reconcile_availability(false)
            });
            changed |= reconciled;
        }
        if self.settings_page.sidebar.editing == crate::app_settings::PresetKind::AllHosts {
            self.settings_page.sidebar.editing = crate::app_settings::PresetKind::Projects;
            self.settings_page.sidebar.close_menus();
            changed = true;
        }
        if changed {
            self.sync_remote_all_hosts_chrome(cx);
            self.sync_sidebar_shortcut_rows(cx);
            cx.notify();
        }
    }

    pub(crate) fn sync_remote_all_hosts_chrome(&self, cx: &mut Context<Self>) {
        if let Some(workspace) = self.remote_client.mission_workspace_entity() {
            let prefix = self
                .all_hosts_mode
                .then(|| self.remote_client.active_host_name().map(str::to_owned))
                .flatten();
            workspace.update(cx, |workspace, cx| {
                workspace.set_remote_host_prefix(prefix, cx);
            });
        }
        if let Some(sidebar) = self.remote_client.sidebar() {
            let override_on = self.all_hosts_mode;
            sidebar.update(cx, |sidebar, cx| {
                sidebar.set_all_hosts_override(override_on, cx);
            });
        }
    }

    pub(crate) fn refresh_sessions(&self, cx: &mut Context<Self>) {
        self.app_store
            .update(cx, |store, store_cx| store.refresh_sessions(store_cx));
    }

    pub(crate) fn refresh_store(&self, refresh: StoreRefreshKind, cx: &mut Context<Self>) {
        self.app_store
            .update(cx, |store, store_cx| store.refresh(refresh, store_cx));
    }

    pub(crate) fn reload_tabs(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.app_store
            .update(cx, |store, store_cx| store.refresh_nodes(store_cx))?;
        self.apply_tab_rows(cx);
        Ok(())
    }

    pub(crate) fn replace_tab_rows(
        &mut self,
        rows: &[runner_core::protocol::node::NodeRow],
        cx: &mut App,
    ) {
        let frozen = self.app_store.read(cx).tab_writes.visible_rows(rows);
        let rows = frozen.as_ref();
        let previous_active = self.tabs.active().cloned();
        let had_active = previous_active.is_some();
        let closed = self
            .panes
            .take_pending_tab_close_if(|close| !rows.iter().any(|row| row.id == close.tab_id));
        let landing =
            closed.is_some_and(|close| self.tabs.active_tab_id() == Some(close.tab_id.as_str()));
        self.tabs.replace_rows(rows);
        self.side_panel
            .retain_tabs(|id| rows.iter().any(|row| row.id == id));
        self.peer_files.prune_for_tabs(self.tabs.tabs(), cx);
        if landing {
            self.land_on_recent_tab(cx);
        }
        if self.remote_client.is_local() {
            if self.route == AppRoute::Chat {
                self.reconcile_pane_transition_after_layout_change(previous_active.as_ref(), cx);
            } else {
                self.panes.clear_transition();
            }
        }
        if had_active
            && self.tabs.active().is_none()
            && self.route != AppRoute::Launcher
            && self.remote_client.is_local()
        {
            self.launchers
                .reset_page(&self.front_page_client(cx).target, cx);
        }
    }

    /// Moves off a tab that closed, or a mission that was archived, to the
    /// last viewed tab. With no tab left, the launcher shows.
    pub(crate) fn land_on_recent_tab(&mut self, cx: &App) {
        match self.recently_viewed_tab_id(cx) {
            Some(tab) => {
                self.tabs.activate(&tab);
                self.navigation.tab_landed_at = Some(Instant::now());
            }
            None => self.tabs.clear_active(),
        }
    }

    pub(crate) fn apply_tab_rows(&mut self, cx: &mut Context<Self>) {
        let nodes = self.app_store.read(cx).nodes.clone();
        self.replace_tab_rows(&nodes, cx);
        self.sync_active_project_from_active_tab(cx);
        self.prune_sidebar_collapse_state(cx);
    }

    pub(crate) fn session_entry<'a>(
        &self,
        session_id: &str,
        cx: &'a App,
    ) -> Option<&'a DirectSessionEntry> {
        self.app_store
            .read(cx)
            .sessions
            .iter()
            .find(|entry| entry.session_id == session_id)
    }
}

impl Render for NativeRoot {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.composition.clone()
    }
}

#[cfg(test)]
mod native_root_tests {
    use super::*;
    #[cfg(unix)]
    use crate::surfaces::panes::PendingTabClose;
    use crate::surfaces::panes::{PendingPaneClose, TerminalCloseConfirm, TerminalCloseTarget};

    struct CloseConfirmKeyboardTest {
        background_focus: FocusHandle,
        confirm: Option<TerminalCloseConfirm>,
        confirmed: usize,
        cancelled: usize,
        background_keys: usize,
        busy: bool,
    }

    impl CloseConfirmKeyboardTest {
        fn dismiss(&mut self, confirmed: bool, window: &mut Window, cx: &mut Context<Self>) {
            self.confirm.take().unwrap().restore_focus(window, cx);
            if confirmed {
                self.confirmed += 1;
            } else {
                self.cancelled += 1;
            }
            cx.notify();
        }
    }

    impl Render for CloseConfirmKeyboardTest {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let dialog = self.confirm.as_ref().map(|confirm| {
                let root = cx.entity();
                let confirm_root = root.clone();
                ConfirmDialog::new(
                    "Archive chat?",
                    "Chat is still running.",
                    "Archive chat",
                    "Archiving…",
                    self.busy,
                    Rc::new(move |window, cx| {
                        confirm_root.update(cx, |this, cx| this.dismiss(true, window, cx));
                    }),
                    Rc::new(move |window, cx| {
                        root.update(cx, |this, cx| this.dismiss(false, window, cx));
                    }),
                )
                .focus_handle(confirm.focus.clone())
            });
            div()
                .size_full()
                .child(
                    div()
                        .track_focus(&self.background_focus)
                        .on_key_down(cx.listener(|this, _: &KeyDownEvent, _, cx| {
                            this.background_keys += 1;
                            cx.stop_propagation();
                        })),
                )
                .children(dialog)
        }
    }

    #[test]
    fn close_confirm_enter_submits_escape_cancels_and_restores_the_background_focus() {
        for (key, busy) in [
            ("enter", false),
            ("escape", false),
            ("enter", true),
            ("escape", true),
        ] {
            let mut cx = gpui::TestAppContext::single();
            let host = cx.add_window(|window, cx| {
                let background_focus = cx.focus_handle();
                background_focus.focus(window, cx);
                CloseConfirmKeyboardTest {
                    background_focus,
                    confirm: None,
                    confirmed: 0,
                    cancelled: 0,
                    background_keys: 0,
                    busy,
                }
            });
            cx.run_until_parked();
            host.update(&mut cx, |this, window, cx| {
                TerminalCloseConfirm::open(
                    &mut this.confirm,
                    TerminalCloseTarget::ArchiveChatPane {
                        session_id: "chat".into(),
                        close: PendingPaneClose {
                            tab_id: "tab".into(),
                            pane_id: "p1".into(),
                        },
                    },
                    window,
                    cx,
                );
                assert!(this.confirm.as_ref().unwrap().focus.is_focused(window));
                let original_focus = this.confirm.as_ref().unwrap().focus.clone();
                TerminalCloseConfirm::open(
                    &mut this.confirm,
                    TerminalCloseTarget::ArchiveChatPane {
                        session_id: "chat".into(),
                        close: PendingPaneClose {
                            tab_id: "tab".into(),
                            pane_id: "p1".into(),
                        },
                    },
                    window,
                    cx,
                );
                assert!(original_focus.is_focused(window));
                cx.notify();
            })
            .unwrap();
            cx.run_until_parked();
            let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
            visual.simulate_keystrokes(key);
            cx.run_until_parked();
            host.update(&mut cx, |this, window, _| {
                assert_eq!(this.confirmed, usize::from(!busy && key == "enter"));
                assert_eq!(this.cancelled, usize::from(!busy && key == "escape"));
                assert_eq!(this.background_keys, 0);
                assert_eq!(this.confirm.is_some(), busy);
                if !busy {
                    assert!(this.background_focus.is_focused(window));
                }
            })
            .unwrap();
            if !busy {
                visual.simulate_keystrokes("a");
                cx.run_until_parked();
                host.update(&mut cx, |this, _, _| assert_eq!(this.background_keys, 1))
                    .unwrap();
            }
        }
    }

    #[test]
    fn reopen_before_startup_ignores_missing_globals() {
        let cx = gpui::TestAppContext::single();
        cx.update(|cx| {
            handle_reopen(cx);
            assert!(cx.windows().is_empty());
        });
    }

    #[test]
    fn close_tab_hides_focused_drawers_then_closes_panes_or_tabs() {
        assert_eq!(
            close_target(&AppRoute::Chat, 2, true, false),
            CloseTarget::ChatDrawer
        );
        assert_eq!(
            close_target(&AppRoute::Mission("mission".into()), 0, false, true),
            CloseTarget::MissionDrawer
        );
        assert_eq!(
            close_target(&AppRoute::Mission("mission".into()), 0, false, false),
            CloseTarget::None
        );
        assert_eq!(
            close_target(&AppRoute::Chat, 2, false, false),
            CloseTarget::Pane
        );
        assert_eq!(
            close_target(&AppRoute::Chat, 1, false, false),
            CloseTarget::Tab
        );
        for route in [
            AppRoute::Chat,
            AppRoute::NewRole,
            AppRoute::RoleDetail("role".into()),
            AppRoute::NewCrew,
            AppRoute::CrewEditor("crew".into()),
            AppRoute::ArchivedChat,
            AppRoute::Settings,
        ] {
            assert_eq!(close_target(&route, 0, false, false), CloseTarget::None);
        }
        for route in [
            AppRoute::RoleDetail("role".into()),
            AppRoute::CrewEditor("crew".into()),
            AppRoute::Settings,
            AppRoute::ArchivedChat,
            AppRoute::Mission("mission".into()),
        ] {
            for leaves in [0, 1, 2] {
                assert_eq!(close_target(&route, leaves, true, false), CloseTarget::None);
            }
        }
    }

    fn tab_rows(ids: [&str; 3]) -> Vec<runner_core::protocol::node::NodeRow> {
        use runner_core::protocol::node::{NodeRow, NodeType};

        ids.map(|id| NodeRow {
            id: id.into(),
            parent_id: None,
            position: 0,
            node_type: NodeType::Tab,
            name: None,
            ref_id: None,
            layout: Some(PaneLayout::single(None, &[]).serialize().unwrap()),
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: String::new(),
        })
        .to_vec()
    }

    #[cfg(unix)]
    #[test]
    fn closing_the_active_tab_lands_once_its_row_is_gone_and_only_an_empty_window_clears() {
        let rows = tab_rows(["first", "middle", "last"]);
        let temp = tempfile::tempdir().unwrap();
        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "close-selection".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            for closing in ["first", "middle", "last"] {
                root.tabs = TabSet::from_rows(&rows);
                root.tabs.activate(closing);
                root.navigation.tab_landed_at = None;
                root.panes.pending_tab_close = Some(PendingTabClose {
                    tab_id: closing.into(),
                });
                root.replace_tab_rows(&rows, cx);
                assert_eq!(root.tabs.active_tab_id(), Some(closing));
                assert!(root.panes.pending_tab_close.is_some());
                assert!(root.navigation.tab_landed_at.is_none());

                let remaining = rows
                    .iter()
                    .filter(|row| row.id != closing)
                    .cloned()
                    .collect::<Vec<_>>();
                root.replace_tab_rows(&remaining, cx);
                assert_eq!(root.tabs.active_tab_id(), Some(remaining[0].id.as_str()));
                assert!(root.panes.pending_tab_close.is_none());
                assert!(root.navigation.tab_landed_at.is_some());
                root.replace_tab_rows(&remaining, cx);
                assert_eq!(root.tabs.active_tab_id(), Some(remaining[0].id.as_str()));
            }

            // With no tab left the launcher shows, and stays when one arrives.
            root.tabs = TabSet::from_rows(&rows[..1]);
            root.navigation.tab_landed_at = None;
            root.panes.pending_tab_close = Some(PendingTabClose {
                tab_id: "first".into(),
            });
            root.replace_tab_rows(&[], cx);
            assert!(root.tabs.active().is_none());
            assert!(root.navigation.tab_landed_at.is_none());
            root.replace_tab_rows(&rows, cx);
            assert!(root.tabs.active().is_none());

            // Closing a tab that is not on screen changes nothing.
            root.tabs = TabSet::from_rows(&rows);
            root.tabs.activate("middle");
            root.panes.pending_tab_close = Some(PendingTabClose {
                tab_id: "last".into(),
            });
            root.replace_tab_rows(&rows[..2], cx);
            assert_eq!(root.tabs.active_tab_id(), Some("middle"));
            assert!(root.navigation.tab_landed_at.is_none());
            root
        });
    }

    #[cfg(unix)]
    #[test]
    fn sidebar_node_results_and_store_reload_share_the_pending_close_rule() {
        use gpui::TestAppContext;

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let rows = tab_rows(["first", "second", "closing"]);
        let remaining = &rows[..2];
        for node_result_first in [false, true] {
            for activate_another in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
                cx.add_window(|window, cx| {
                    let mut root = NativeRoot::new(
                        "close-ordering".into(),
                        temp.path().join("logs"),
                        None,
                        None,
                        store.clone(),
                        window,
                        cx,
                    );
                    root.tabs = TabSet::from_rows(&rows);
                    root.tabs.activate("closing");
                    root.prepare_tab_close(&[], cx);
                    assert!(root.panes.pending_tab_close.is_some());
                    if activate_another {
                        root.tabs.activate("second");
                    }
                    if node_result_first {
                        root.replace_tab_rows(remaining, cx);
                    }
                    store.update(cx, |store, cx| store.replace_nodes(remaining.to_vec(), cx));
                    root.apply_tab_rows(cx);
                    if !node_result_first {
                        root.replace_tab_rows(remaining, cx);
                    }
                    assert!(root.panes.pending_tab_close.is_none());
                    let expected = if activate_another { "second" } else { "first" };
                    assert_eq!(root.tabs.active_tab_id(), Some(expected));
                    root.apply_tab_rows(cx);
                    assert_eq!(root.tabs.active_tab_id(), Some(expected));
                    root
                });
            }
        }
    }

    #[test]
    fn terminal_repaints_only_when_the_chat_surface_is_visible() {
        assert!(AppRoute::Chat.terminal_visible());
        for route in [
            AppRoute::NewRole,
            AppRoute::RoleDetail("role".into()),
            AppRoute::NewCrew,
            AppRoute::CrewEditor("crew".into()),
            AppRoute::Mission("mission".into()),
            AppRoute::ArchivedChat,
            AppRoute::Settings,
        ] {
            assert!(!route.terminal_visible());
        }
    }

    #[test]
    fn collapse_transition_eases_from_open_to_closed() {
        let start = Instant::now();
        let duration = Duration::from_millis(200);
        let mut transition = SidebarVisibilityTransition::new(true);

        assert_eq!(transition.animate_to(0., start, duration), (1., true));
        assert_eq!(
            transition.animate_to(0., start + Duration::from_millis(100), duration),
            (0.5, true)
        );
        assert_eq!(
            transition.animate_to(0., start + Duration::from_millis(200), duration),
            (0., false)
        );
    }

    #[test]
    fn reversing_transition_continues_from_the_current_width() {
        let start = Instant::now();
        let duration = Duration::from_millis(200);
        let midpoint = start + Duration::from_millis(100);
        let mut transition = SidebarVisibilityTransition::new(true);

        transition.animate_to(0., start, duration);
        assert_eq!(transition.animate_to(1., midpoint, duration), (0.5, true));
        assert_eq!(
            transition.animate_to(1., midpoint + Duration::from_millis(100), duration),
            (0.75, true)
        );
    }

    fn remote_chat_overview(tabs: &[(&str, &str, &str)]) -> runner_core::companion::Overview {
        let tab_rows: Vec<_> = tabs
            .iter()
            .map(|(tab_id, session_id, _)| {
                serde_json::json!({
                    "id": tab_id,
                    "project": null,
                    "name": tab_id,
                    "pinned": false,
                    "panes": {"session": session_id},
                    "shells": []
                })
            })
            .collect();
        let sessions: serde_json::Map<String, serde_json::Value> = tabs
            .iter()
            .map(|(_, session_id, cwd)| {
                (
                    (*session_id).to_owned(),
                    serde_json::json!({
                        "kind": "chat",
                        "title": session_id,
                        "runtime": "codex",
                        "cwd": cwd,
                        "status": "stopped",
                        "unread": false
                    }),
                )
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "projects": [],
            "tabs": tab_rows,
            "missions": [],
            "sessions": sessions
        }))
        .unwrap()
    }

    #[test]
    fn pending_restore_result_across_host_tab_and_route_switches_1954() {
        use crate::surfaces::remote_client::tests::{
            add_window, choose_host, enable_worktrees, fixture,
        };
        use crate::surfaces::remote_client::RemoteItem;
        use crate::surfaces::settings::page::SettingsPane;
        use gpui::{TestAppContext, VisualTestContext};
        use runner_core::protocol::WorktreeError;
        use runner_core::remote::Computer;

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, clients) = fixture(&mut cx, temp.path());
            enable_worktrees(&fake);

            let host_2 = Computer {
                id: "host-2".into(),
                name: "Mini".into(),
                online: true,
                paired: true,
                fingerprint: "1111 2222 3333 4444 5555".into(),
                relay_host_id: Some("99".into()),
                ..Default::default()
            };
            fake.add_computer(host_2.clone());
            fake.set_per_computer_overview(
                "host",
                remote_chat_overview(&[
                    ("tab-1", "s-1", "/tmp/repo/.worktrees/gone"),
                    ("tab-2", "s-2", "/tmp/repo"),
                ]),
            );
            fake.set_per_computer_overview(
                "host-2",
                remote_chat_overview(&[("tab-h2", "s-h2", "/tmp/repo2")]),
            );
            clients.update(&mut cx, |state, cx| state.refresh(cx));
            cx.run_until_parked();

            let win_1 = add_window(&mut cx, &store, temp.path(), "win-1");
            let win_2 = add_window(&mut cx, &store, temp.path(), "win-2");
            win_1.update(&mut cx, choose_host).unwrap();
            win_2.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            win_2
                .update(&mut cx, |root, _, cx| {
                    root.select_remote_item(RemoteItem::Tab("tab-2".into()), cx);
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(win_1.into(), &cx);
            visual.run_until_parked();
            let queue_branch_gone = || {
                fake.queue_result(
                    "resume",
                    Err(runner_core::protocol::client::ClientError {
                        worktree_error: Some(Box::new(WorktreeError::branch_gone())),
                        ..runner_core::protocol::client::ClientError::msg("raw host message")
                    }),
                );
            };

            // 1. Host switch while BranchGone resume is pending (host -> local and host -> host-2):
            //    delayed result is discarded and sibling win_2 stays isolated on `host`.
            for switch_to_host_2 in [false, true] {
                if !win_1
                    .read_with(&visual, |root, _| {
                        root.remote_client.computer_id() == Some("host")
                    })
                    .unwrap()
                {
                    win_1.update(&mut visual, choose_host).unwrap();
                    visual.run_until_parked();
                }
                let resumes_before = fake.request_count("resume");
                queue_branch_gone();
                let host_2_target = host_2.clone();
                win_1
                    .update(&mut visual, |root, window, cx| {
                        let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                        root.resume_chat(&pane_id, "s-1", window, cx);
                        if switch_to_host_2 {
                            root.visit_computer(host_2_target, window, cx);
                        } else {
                            root.return_to_this_computer(window, cx);
                        }
                    })
                    .unwrap();
                visual.run_until_parked();
                assert_eq!(fake.request_count("resume"), resumes_before + 1);
                win_1
                    .read_with(&visual, |root, _| {
                        let expected = switch_to_host_2.then_some("host-2");
                        assert_eq!(root.remote_client.computer_id(), expected);
                        assert!(root.navigation.chat_restore_fallback.is_none());
                    })
                    .unwrap();
                win_2
                    .read_with(&visual, |root, _| {
                        assert_eq!(root.remote_client.computer_id(), Some("host"));
                        assert!(root.navigation.chat_restore_fallback.is_none());
                    })
                    .unwrap();
            }

            // 2. Established offer on win_2 clears on host switch; replaying stale offer sends nothing.
            let resumes_before = fake.request_count("resume");
            queue_branch_gone();
            let pane_2 = win_2
                .update(&mut visual, |root, window, cx| {
                    let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.resume_chat(&pane_id, "s-2", window, cx);
                    pane_id
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("resume"), resumes_before + 1);
            let (stale_id, stale_target) = win_2
                .read_with(&visual, |root, _| {
                    let fb = root.navigation.chat_restore_fallback.as_ref().unwrap();
                    assert_eq!(fb.target.computer_id(), Some("host"));
                    (fb.offer_id, fb.target.clone())
                })
                .unwrap();
            let resumes_before = fake.request_count("resume");
            win_2
                .update(&mut visual, |root, window, cx| {
                    root.visit_computer(host_2.clone(), window, cx);
                    assert!(root.navigation.chat_restore_fallback.is_none());
                    root.confirm_chat_restore_in_main_offer(
                        stale_id,
                        stale_target,
                        pane_2,
                        "s-2".into(),
                        window,
                        cx,
                    );
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("resume"), resumes_before);

            // 3. Tab switch while BranchGone resume is pending on win_1:
            //    fallback stays scoped to tab-1 (hidden on tab-2, visible on return, guarded by offer_id).
            win_1.update(&mut visual, choose_host).unwrap();
            visual.run_until_parked();
            let resumes_before = fake.request_count("resume");
            queue_branch_gone();
            win_1
                .update(&mut visual, |root, window, cx| {
                    assert_eq!(root.front_page_layout().unwrap().id, "tab-1");
                    let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.resume_chat(&pane_id, "s-1", window, cx);
                    root.select_remote_item(RemoteItem::Tab("tab-2".into()), cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("resume"), resumes_before + 1);
            let offer_id = win_1
                .read_with(&visual, |root, _| {
                    assert_eq!(root.front_page_layout().unwrap().id, "tab-2");
                    let fb = root.navigation.chat_restore_fallback.as_ref().unwrap();
                    assert_eq!(fb.session_id, "s-1");
                    fb.offer_id
                })
                .unwrap();
            assert!(visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_none());
            win_1
                .update(&mut visual, |root, _, cx| {
                    root.select_remote_item(RemoteItem::Tab("tab-1".into()), cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert!(visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_some());
            win_1
                .update(&mut visual, |root, _, cx| {
                    root.dismiss_chat_restore_fallback_offer(offer_id.wrapping_add(1), cx);
                    assert!(root.navigation.chat_restore_fallback.is_some());
                    root.dismiss_chat_restore_fallback_offer(offer_id, cx);
                    assert!(root.navigation.chat_restore_fallback.is_none());
                })
                .unwrap();
            visual.run_until_parked();
            assert!(visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_none());

            // 4. Route switch Chat -> Settings while BranchGone resume is pending on win_1:
            //    stays on Settings, preserves return route, shows banner upon leave_settings, and
            //    clears remote drawer return shell + fallback on host switch without disturbing win_2.
            let resumes_before = fake.request_count("resume");
            queue_branch_gone();
            let prior_route = win_1
                .update(&mut visual, |root, window, cx| {
                    let prior_route = root.route.clone();
                    let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.resume_chat(&pane_id, "s-1", window, cx);
                    root.enter_settings_pane(SettingsPane::General, window, cx);
                    prior_route
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("resume"), resumes_before + 1);
            win_1
                .read_with(&visual, |root, _| {
                    assert_eq!(root.route, AppRoute::Settings);
                    assert_eq!(root.navigation.settings_return_route, prior_route);
                    assert_eq!(root.page_navigation_state(), (false, false));
                    assert_eq!(
                        root.navigation
                            .chat_restore_fallback
                            .as_ref()
                            .map(|fb| fb.session_id.as_str()),
                        Some("s-1")
                    );
                })
                .unwrap();
            assert!(visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_none());

            win_1
                .update(&mut visual, |root, window, cx| {
                    root.leave_settings(window, cx);
                    assert_eq!(root.route, prior_route);
                })
                .unwrap();
            visual.run_until_parked();
            assert!(visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_some());

            win_1
                .update(&mut visual, |root, window, cx| {
                    root.enter_settings_pane(SettingsPane::General, window, cx);
                    root.navigation.settings_return_remote_drawer_shell =
                        Some("drawer-shell-1".into());
                    root.return_to_this_computer(window, cx);
                    assert_eq!(root.route, AppRoute::Settings);
                    assert!(root
                        .navigation
                        .settings_return_remote_drawer_shell
                        .is_none());
                    assert!(root.navigation.chat_restore_fallback.is_none());
                })
                .unwrap();
            win_2
                .read_with(&visual, |root, _| {
                    assert_eq!(root.remote_client.computer_id(), Some("host-2"));
                    assert_ne!(root.route, AppRoute::Settings);
                })
                .unwrap();
        });
    }

    #[test]
    fn per_window_navigation_history_tab_landing_and_settings_return_isolate_windows_1954() {
        use crate::surfaces::remote_client::tests::{add_window, fixture};
        use crate::surfaces::settings::page::SettingsPane;
        use gpui::TestAppContext;

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, _, _) = fixture(&mut cx, temp.path());
        let mut rows = tab_rows(["first", "second", "closing"]);
        for (row, session_id) in rows.iter_mut().zip(["s-1", "s-2", "s-3"]) {
            row.layout = Some(
                PaneLayout::single(Some(session_id), &[])
                    .serialize()
                    .unwrap(),
            );
        }

        let win_a = add_window(&mut cx, &store, temp.path(), "local-win-a");
        let win_b = add_window(&mut cx, &store, temp.path(), "local-win-b");

        win_a
            .update(&mut cx, |root, _, _| {
                root.route = AppRoute::Chat;
                root.tabs = TabSet::from_rows(&rows);
                root.navigation.tab_landed_at = None;
                for tab in ["first", "second", "closing"] {
                    root.tabs.activate(tab);
                    root.record_current_runtime_location();
                }
                assert_eq!(root.page_navigation_state(), (true, false));
            })
            .unwrap();
        win_b
            .update(&mut cx, |root, _, _| {
                root.route = AppRoute::Chat;
                root.tabs = TabSet::from_rows(&rows);
                root.navigation.tab_landed_at = None;
                root.tabs.activate("first");
                assert_eq!(root.page_navigation_state(), (false, false));
                assert!(!root.tab_close_guarded());
            })
            .unwrap();

        win_a
            .update(&mut cx, |root, window, cx| {
                root.prepare_tab_close(&["s-3".to_owned()], cx);
                root.replace_tab_rows(&rows[..2], cx);
                assert_eq!(root.tabs.active_tab_id(), Some("second"));
                assert!(root.navigation.tab_landed_at.is_some());
                assert!(root.tab_close_guarded());

                root.open_create_role(window, cx);
                root.enter_settings_pane(SettingsPane::General, window, cx);
                assert_eq!(root.route, AppRoute::Settings);
                assert_eq!(root.navigation.settings_return_route, AppRoute::NewRole);
                assert_eq!(root.page_navigation_state(), (false, false));
                root.leave_settings(window, cx);
                assert_eq!(root.route, AppRoute::NewRole);
            })
            .unwrap();
        win_b
            .read_with(&cx, |root, _| {
                assert_eq!(root.tabs.active_tab_id(), Some("first"));
                assert!(root.navigation.tab_landed_at.is_none());
                assert!(!root.tab_close_guarded());
                assert_eq!(root.page_navigation_state(), (false, false));
                assert_eq!(root.route, AppRoute::Chat);
                assert_ne!(root.navigation.settings_return_route, AppRoute::NewRole);
            })
            .unwrap();
    }
}
