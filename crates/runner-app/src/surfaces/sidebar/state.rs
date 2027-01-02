use super::*;
use crate::*;
use gpui::WeakEntity;

impl Sidebar {
    pub(crate) fn new(
        shell: WeakEntity<NativeRoot>,
        app_store: Entity<AppStore>,
        active_project_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let scroll = ScrollHandle::new();
        let scroll_owner = cx.entity_id();
        let scrollbar = cx.new(|_| Scrollbar::sidebar(scroll.clone(), scroll_owner));
        let store_revisions = app_store.read(cx).revisions;
        app_store.update(cx, |store, cx| store.add_worktree_watch_consumer(cx));
        let watch_store = app_store.downgrade();
        cx.on_release(move |_, cx| {
            let _ = watch_store.update(cx, |store, cx| store.remove_worktree_watch_consumer(cx));
        })
        .detach();
        Self {
            front_page: crate::surfaces::front_page::FrontPageClient::local(
                app_store.read(cx).client.clone(),
            ),
            remote_settings: None,
            remote_sidebar_seed_pending: false,
            remote_layouts: HashMap::new(),
            remote_sessions: HashMap::new(),
            remote_project_paths: HashMap::new(),
            remote_role_names: HashMap::new(),
            remote_project_paths_refreshing: false,
            remote_selection: None,
            shell,
            app_store: app_store.clone(),
            store_revisions,
            scroll,
            scrollbar,
            context_menu: None,
            rename: None,
            project_editor: None,
            live_titles: HashMap::new(),
            archiving_sessions: HashSet::new(),
            archiving_missions: HashSet::new(),
            active_project_id,
            project_anchor: None,
            window_id: 0,
            dragged_id: None,
            drop_target: None,
            drop_marker: None,
            link_drop: None,
            active_drop: None,
            remote_all_hosts_drop: None,
            all_hosts_override: false,
            drop_hint: None,
            link_picker: None,
            hovered_row: None,
            hovered_link_toggle: None,
            hovered_role: None,
            shortcut_pills: logic::ShortcutPillState::Idle,
            shortcut_pill_timer: None,
            shortcut_pills_just_suppressed: false,
            consumed_link_toggle_mouse_down: None,
            numbered_shortcut_rows: Vec::new(),
            tab_index_by_node: HashMap::new(),
            role_action_focus: HashMap::new(),
            hairline: px(1.),
            _rename_focus_subscription: None,
            _store_subscription: cx.observe(&app_store, |this, _, cx| {
                this.handle_store_update(cx);
            }),
        }
    }

    pub(crate) fn set_all_hosts_override(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.all_hosts_override != active {
            self.all_hosts_override = active;
            cx.notify();
        }
    }

    pub(crate) fn has_open_transient(&self) -> bool {
        self.context_menu.is_some()
            || self.rename.is_some()
            || self.project_editor.is_some()
            || self.link_picker.is_some()
            || self.dragged_id.is_some()
    }

    pub(crate) fn ensure_single_host_view_ready(&mut self, cx: &mut Context<Self>) {
        if self.remote_settings.is_some() {
            self.update_app_settings(cx, false, |settings| {
                let before = settings.sidebar.clone();
                settings.sidebar.normalize();
                settings.sidebar.reconcile_availability(false);
                let mut changed = settings.sidebar != before;
                if settings.sidebar.current.is_team() {
                    let target = settings.sidebar.active_session_preset_for(false);
                    changed |= settings
                        .sidebar
                        .select_for(crate::app_settings::SidebarSelection::View(target), false);
                }
                changed
            });
        }
        cx.notify();
    }

    pub(crate) fn settings<'a>(&'a self, cx: &'a App) -> &'a AppSettings {
        self.remote_settings
            .as_ref()
            .unwrap_or(&self.app_store.read(cx).settings)
    }

    pub(crate) fn update_app_settings(
        &mut self,
        cx: &mut Context<Self>,
        persist: bool,
        update: impl FnOnce(&mut AppSettings) -> bool,
    ) -> bool {
        if let Some(settings) = self.remote_settings.as_mut() {
            let changed = update(settings);
            if changed {
                if persist && !self.remote_sidebar_seed_pending {
                    let view = crate::app_settings::RemoteSidebarSettings::from_settings(settings);
                    if let crate::surfaces::front_page::FrontPageTarget::Remote {
                        computer, ..
                    } = &self.front_page.target
                    {
                        let computer = computer.clone();
                        self.app_store.update(cx, |store, cx| {
                            store.update_settings(
                                |settings| {
                                    if settings.remote_sidebars.get(&computer) == Some(&view) {
                                        return false;
                                    }
                                    settings.remote_sidebars.insert(computer, view);
                                    true
                                },
                                true,
                                cx,
                            );
                        });
                    }
                }
                cx.notify();
            }
            return changed;
        }
        self.app_store.update(cx, |store, store_cx| {
            store.update_settings(update, persist, store_cx)
        })
    }

    pub(super) fn refresh_store(&self, refresh: StoreRefreshKind, cx: &mut Context<Self>) {
        if self.front_page.is_remote() {
            cx.notify();
            return;
        }
        self.app_store
            .update(cx, |store, store_cx| store.refresh(refresh, store_cx));
    }

    fn handle_store_update(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        crate::render_counts::count_render("wake:sidebar-store", cx);
        #[cfg(test)]
        if self.front_page.is_remote() {
            crate::render_counts::count_render("wake:remote-sidebar-store", cx);
        }
        let revisions = self.app_store.read(cx).revisions;
        let previous = self.store_revisions;
        self.store_revisions = revisions;
        if self.front_page.is_remote() {
            let mut redraw = revisions.locale != previous.locale
                || revisions.shell_settings != previous.shell_settings;
            if revisions.settings != previous.settings
                && let Some(remote) = self.remote_settings.as_mut()
            {
                let views = &self.app_store.read(cx).settings.sidebar.views;
                let mut reconciled = remote.sidebar.clone();
                reconciled.views.clone_from(views);
                reconciled.normalize();
                reconciled.reconcile_availability(false);
                if remote.sidebar != reconciled {
                    remote.sidebar = reconciled;
                    redraw = true;
                }
            }
            if redraw {
                cx.notify();
            }
            return;
        }
        let titles_changed =
            self.live_titles_changed(revisions.terminal_wake != previous.terminal_wake, cx);
        if revisions.nodes != previous.nodes
            || revisions.projects != previous.projects
            || revisions.missions != previous.missions
            || revisions.sessions != previous.sessions
            || revisions.roles != previous.roles
            || revisions.activity != previous.activity
            || revisions.settings != previous.settings
            || revisions.worktrees != previous.worktrees
            || titles_changed
        {
            cx.notify();
        }
    }

    /// Whether any attached session is reporting different words than the rail
    /// last drew. A terminal wake fires on every burst of output, so the rail
    /// must not repaint on the wake itself — only when a title really changed
    /// (#587).
    fn live_titles_changed(&mut self, woke: bool, cx: &App) -> bool {
        if !woke {
            return false;
        }
        let Some(shell) = self.shell.upgrade() else {
            return false;
        };
        let titles = shell.read(cx).attached_titles(cx);
        if titles == self.live_titles {
            return false;
        }
        self.live_titles = titles;
        true
    }

    pub(super) fn report_error(&self, error: String, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        cx.defer(move |cx| {
            shell.update(cx, |shell, shell_cx| {
                if let Some(computer_id) = shell.remote_client.computer_id().map(str::to_owned) {
                    shell.show_remote_action_error(
                        computer_id,
                        "sidebar".into(),
                        error,
                        None,
                        shell_cx,
                    );
                } else {
                    shell.error = Some(error.into());
                }
                shell_cx.notify();
            });
        });
    }

    pub(super) fn schedule_shell_notify(&self, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        cx.defer(move |cx| {
            shell.update(cx, |_, shell_cx| shell_cx.notify());
        });
    }

    pub(super) fn focus_shell_terminal(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            shell.update(cx, |shell, shell_cx| {
                shell.focus_active_terminal(window, shell_cx);
            });
        });
    }
}
