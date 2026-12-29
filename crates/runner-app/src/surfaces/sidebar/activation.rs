use super::*;
use crate::surfaces::*;
use crate::*;

impl NativeRoot {
    pub(crate) fn reveal_started_scope(&mut self, scope: &ProjectScope, cx: &mut Context<Self>) {
        if self.all_hosts_mode {
            let collapse_key = self
                .remote_client
                .computer_id()
                .map(str::to_owned)
                .unwrap_or_else(|| crate::surfaces::sidebar::LOCAL_HOST_COLLAPSE_KEY.to_owned());
            self.sidebar.update(cx, |sidebar, cx| {
                sidebar.update_app_settings(cx, true, |settings| {
                    settings.sidebar_collapsed_hosts.remove(&collapse_key)
                });
                cx.notify();
            });
        }
        let project = scope.project_id().map(str::to_owned);
        self.active_host_sidebar().update(cx, |sidebar, cx| {
            sidebar.update_app_settings(cx, true, |settings| {
                if let Some(project) = project {
                    settings.sidebar_projects_open = true;
                    settings.sidebar_collapsed_projects.remove(&project);
                } else {
                    settings.sidebar_chats_open = true;
                }
                true
            });
            cx.notify();
        });
    }

    pub(crate) fn reveal_started_chat(
        &mut self,
        role_key: Option<String>,
        scope: &ProjectScope,
        cx: &mut Context<Self>,
    ) {
        let Some(role_key) = role_key else {
            self.reveal_started_scope(scope, cx);
            return;
        };
        let view = self.front_page_sidebar().read(cx).active_session_view(cx);
        if !view.shows_roles_section() && view.preset == crate::app_settings::PresetKind::Projects {
            self.reveal_started_scope(scope, cx);
            return;
        }
        self.front_page_sidebar().update(cx, |sidebar, cx| {
            sidebar.update_app_settings(cx, true, |settings| {
                if view.shows_roles_section() {
                    settings.sidebar_collapsed_active_groups.remove("roles");
                    settings.sidebar_collapsed_roles.remove(&role_key);
                } else {
                    settings.sidebar_collapsed_active_groups.remove("sessions");
                }
                true
            });
            cx.notify();
        });
    }

    #[cfg(test)]
    pub(crate) fn tab_label(&self, layout: &PaneLayout, cx: &App) -> String {
        self.tab_label_source(layout, cx).resolve().to_string()
    }

    pub(crate) fn tab_label_source(&self, layout: &PaneLayout, cx: &App) -> crate::i18n::Text {
        if self.remote_client.is_active() {
            let sessions = layout
                .session_ids()
                .iter()
                .filter_map(|id| self.front_page_session(id, cx))
                .collect::<Vec<_>>();
            return super::elements::tab_label_source(layout, &sessions, |_| None);
        }
        let store = self.app_store.read(cx);
        let sessions = layout
            .session_ids()
            .into_iter()
            .filter_map(|id| store.sessions.iter().find(|entry| entry.session_id == id))
            .map(SessionDisplay::local)
            .collect::<Vec<_>>();
        let project_name = layout
            .is_app_only()
            .then(|| {
                let node = store.nodes.iter().find(|node| node.id == layout.id)?;
                let project_id = node_project_id(&store.nodes, node)?;
                store
                    .projects
                    .iter()
                    .find(|project| project.id == project_id)
                    .map(|project| project.name.as_str())
            })
            .flatten();
        super::elements::tab_label_source_with_project(layout, &sessions, project_name, |id| {
            self.attached_title(id, cx)
        })
    }

    pub(crate) fn prune_sidebar_collapse_state(&mut self, cx: &mut Context<Self>) {
        let project_ids = self
            .app_store
            .read(cx)
            .projects
            .iter()
            .map(|project| project.id.clone())
            .collect::<std::collections::HashSet<_>>();
        self.app_store.update(cx, |store, store_cx| {
            store.update_settings(
                |settings| {
                    let previous = settings.sidebar_collapsed_projects.len();
                    settings
                        .sidebar_collapsed_projects
                        .retain(|id| project_ids.contains(id));
                    previous != settings.sidebar_collapsed_projects.len()
                },
                true,
                store_cx,
            );
        });
    }

    pub(crate) fn prune_store_dependent_window_state(&mut self, cx: &mut Context<Self>) {
        let sessions = &self.app_store.read(cx).sessions;
        let visible = sessions
            .iter()
            .map(|session| session.session_id.clone())
            .collect::<std::collections::HashSet<_>>();
        self.attached.retain(|id, _| visible.contains(id));
        let direct_visible = sessions
            .iter()
            .map(|session| session.session_id.as_str())
            .collect::<std::collections::HashSet<_>>();
        self.panes
            .retain_action_menus(|id| direct_visible.contains(id));
        self.chat_lifecycle
            .retain_exit_codes(|id| direct_visible.contains(id));
    }

    pub(crate) fn dismiss_sidebar_transients(&mut self, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |sidebar, sidebar_cx| {
            sidebar.dismiss_transients(sidebar_cx)
        });
        if let Some(sidebar) = self.remote_client.sidebar() {
            sidebar.update(cx, |sidebar, sidebar_cx| {
                sidebar.dismiss_transients(sidebar_cx)
            });
        }
        self.project_delete_confirm = None;
        self.project_delete_busy = false;
        self.project_delete_keep_members = false;
        cx.notify();
    }

    pub(crate) fn sync_sidebar_window_activation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !window.is_window_active() {
            self.sidebar.update(cx, |sidebar, sidebar_cx| {
                sidebar.clear_shortcut_pills(sidebar_cx)
            });
            if let Some(sidebar) = self.remote_client.sidebar() {
                sidebar.update(cx, |sidebar, sidebar_cx| {
                    sidebar.clear_shortcut_pills(sidebar_cx)
                });
            }
        }
        self.sync_window_activation(window, cx);
    }

    pub(crate) fn all_hosts_window_snapshot(
        &self,
        cx: &App,
    ) -> crate::surfaces::sidebar::all_hosts::AllHostsWindowSnapshot {
        let active_remote = self.remote_client.computer_id().map(|computer_id| {
            let live_layouts = self
                .remote_client
                .layouts()
                .filter(|layouts| !layouts.is_empty());
            let (archiving_sessions, archiving_missions, layouts, project_paths) = self
                .remote_client
                .sidebar()
                .map(|remote_sidebar| {
                    let rs = remote_sidebar.read(cx);
                    let layouts = live_layouts.unwrap_or(&rs.remote_layouts).clone();
                    (
                        rs.archiving_sessions.clone(),
                        rs.archiving_missions.clone(),
                        layouts,
                        rs.remote_project_paths.clone(),
                    )
                })
                .unwrap_or_else(|| {
                    (
                        HashSet::new(),
                        HashSet::new(),
                        live_layouts.cloned().unwrap_or_default(),
                        HashMap::new(),
                    )
                });
            crate::surfaces::sidebar::all_hosts::ActiveRemoteHostSnapshot {
                computer_id: computer_id.to_owned(),
                archiving_sessions,
                archiving_missions,
                layouts,
                project_paths,
                live_titles: self.remote_client.attached_titles(),
            }
        });
        crate::surfaces::sidebar::all_hosts::AllHostsWindowSnapshot {
            active_remote,
            pending_remote_archives: self.remote_client.pending_archive_sets(),
            local_live_titles: self.local_attached_titles(cx),
        }
    }

    pub(crate) fn sync_sidebar_shortcut_rows(&mut self, cx: &mut Context<Self>) {
        if self.all_hosts_mode {
            let snapshot = self.all_hosts_window_snapshot(cx);
            let tabs = &self.tabs;
            self.sidebar.update(cx, |sidebar, sidebar_cx| {
                sidebar.refresh_shortcut_rows_with_all_hosts(tabs, Some(&snapshot), sidebar_cx)
            });
            return;
        }
        if let Some(sidebar) = self.remote_client.sidebar() {
            sidebar.update(cx, |sidebar, cx| {
                sidebar.refresh_shortcut_rows(&TabSet::default(), cx)
            });
            return;
        }

        let tabs = &self.tabs;
        self.sidebar.update(cx, |sidebar, sidebar_cx| {
            sidebar.refresh_shortcut_rows(tabs, sidebar_cx)
        });
    }

    pub(crate) fn mark_active_tab_viewed(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.window_active = window.is_window_active();
        if self.remote_client.is_active() {
            if window.is_window_active() {
                self.mark_remote_sessions_viewed_if_unobstructed(cx);
            }
            return;
        }
        if self.route != AppRoute::Chat {
            self.report_current_subjects(cx);
            return;
        }
        let Some(layout) = self.tabs.active() else {
            self.report_current_subjects(cx);
            return;
        };
        let tab_id = layout.id.clone();
        let member_ids = layout.all_session_ids();
        let viewed_session_id = layout.focused_session_id().map(str::to_owned);
        if !window.is_window_active() {
            self.report_current_subjects_and_focus(Some(false), None, cx);
            return;
        }
        if let Some(session_id) = viewed_session_id.as_deref() {
            self.app_store.update(cx, |store, cx| {
                store.record_chat_viewed(None, session_id, cx);
            });
        }
        self.enqueue_tab_viewed(tab_id, member_ids, viewed_session_id, cx);
    }

    pub(crate) fn sync_active_project_from_active_tab(&mut self, cx: &mut Context<Self>) {
        let active_project_id = self.active_tab_project_id(cx);
        self.active_host_sidebar()
            .update(cx, |sidebar, sidebar_cx| {
                sidebar.set_active_project(active_project_id, sidebar_cx)
            });
    }

    /// The project the active tab sits under, which every pane and drawer
    /// shell in it belongs to.
    pub(crate) fn active_tab_project_id(&self, cx: &App) -> Option<String> {
        if self.remote_client.is_active() {
            return self
                .front_page_layout()
                .and_then(|layout| layout.parent_id.clone());
        }
        let tab_id = self.tabs.active_tab_id()?;
        let nodes = &self.app_store.read(cx).nodes;
        let node = nodes.iter().find(|node| node.id == tab_id)?;
        node_project_id(nodes, node)
    }

    pub(crate) fn active_project_id(&self, cx: &App) -> Option<String> {
        self.active_host_sidebar()
            .read(cx)
            .active_project_id
            .clone()
    }

    pub(crate) fn sidebar_archiving_session(&self, session_id: &str, cx: &App) -> bool {
        self.active_host_sidebar()
            .read(cx)
            .archiving_sessions
            .contains(session_id)
    }

    pub(crate) fn sidebar_archiving_mission(&self, mission_id: &str, cx: &App) -> bool {
        self.active_host_sidebar()
            .read(cx)
            .archiving_missions
            .contains(mission_id)
    }

    pub(crate) fn set_sidebar_mission_archiving(
        &mut self,
        mission_id: String,
        archiving: bool,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.update(cx, |sidebar, sidebar_cx| {
            sidebar.set_mission_archiving(mission_id, archiving, sidebar_cx)
        });
    }

    pub(crate) fn clear_sidebar_drag(&mut self, path: &'static str, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |sidebar, sidebar_cx| {
            sidebar.clear_sidebar_drag(path, sidebar_cx)
        });
    }

    pub(crate) fn activate_sidebar_session(
        &mut self,
        tab_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active() {
            self.window_active = window.is_window_active();
            self.select_remote_item(
                crate::surfaces::remote_client::RemoteItem::Tab(tab_id.into()),
                cx,
            );
            if let Some(layout) = self.front_page_layout_mut() {
                layout.focus_session(session_id);
            }
            self.remote_client.sync_focused_layout_to_sidebar(cx);
            self.record_active_remote_tab_viewed(cx);
            self.focus_active_terminal(window, cx);
            return;
        }

        if !self.tabs.activate(tab_id) {
            return;
        }
        if !session_id.is_empty()
            && let Some(layout) = self.tabs.active_mut()
        {
            layout.focus_session(session_id);
        }
        self.set_route(AppRoute::Chat, cx);
        self.activate_tab(tab_id, window, cx);
    }

    pub(crate) fn open_chat_session(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.remote_client.is_active() {
            if let Some(tab) = self.remote_client.focus_session_layout(session_id) {
                self.select_remote_item(crate::surfaces::remote_client::RemoteItem::Tab(tab), cx);
                self.remote_client.sync_focused_layout_to_sidebar(cx);
                self.remote_client
                    .focus_remote_terminal(session_id, window, cx);
                return true;
            }
            return false;
        }

        let tab_id = self
            .tabs
            .tabs()
            .iter()
            .find(|layout| layout.session_ids().iter().any(|id| id == session_id))
            .map(|layout| layout.id.clone());
        let Some(tab_id) = tab_id else {
            let drawer_tab_id = self
                .tabs
                .tabs()
                .iter()
                .find(|layout| layout.drawer_shells().iter().any(|id| id == session_id))
                .map(|layout| layout.id.clone());
            let Some(tab_id) = drawer_tab_id else {
                return false;
            };
            if self.reject_pending_tab(&tab_id, cx) {
                return true;
            }
            if !self.tabs.activate(&tab_id) {
                return false;
            }
            if let Some(layout) = self.tabs.active_mut() {
                layout.activate_drawer_shell(session_id);
            }
            self.sync_active_project_from_active_tab(cx);
            self.set_route(AppRoute::Chat, cx);
            if window.is_window_active() {
                if let Some(chat_session_id) = self
                    .tabs
                    .active()
                    .and_then(|layout| layout.focused_session_id().map(str::to_owned))
                {
                    self.app_store.update(cx, |store, cx| {
                        store.record_chat_viewed(None, &chat_session_id, cx);
                    });
                }
            }
            match self
                .persist_active_tab(cx)
                .and_then(|_| self.ensure_active_tab_attached(window, cx))
            {
                Err(error) => {
                    self.show_chat_error(error.to_string(), cx);
                }
                _ => {
                    self.focus_drawer_terminal(session_id, window, cx);
                }
            }
            cx.notify();
            return true;
        };
        self.activate_sidebar_session(&tab_id, session_id, window, cx);
        true
    }
}
