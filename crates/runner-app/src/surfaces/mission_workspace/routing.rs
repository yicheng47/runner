use gpui::prelude::*;
use gpui::{App, Window};

use crate::surfaces::*;
use crate::*;

impl NativeRoot {
    pub(crate) fn set_route(&mut self, route: AppRoute, cx: &mut Context<Self>) {
        self.set_route_with_focus(route, None, cx);
    }

    fn set_route_with_focus(
        &mut self,
        route: AppRoute,
        focus: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let _turn = crate::stall_watchdog::enter_turn("root.set_route");
        if self.remote_client.is_active() {
            match route {
                AppRoute::Mission(id) => {
                    self.select_remote_item(
                        crate::surfaces::remote_client::RemoteItem::Mission(id),
                        cx,
                    );
                }
                AppRoute::Settings if self.route != AppRoute::Settings => {
                    self.update_popover.close_without_focus();
                    self.panes.clear_transition();
                    self.route = AppRoute::Settings;
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        let route_changed = self.route != route;
        if route_changed {
            self.update_popover.close_without_focus();
        }
        let leaving_mission =
            matches!(self.route, AppRoute::Mission(_)) && !matches!(route, AppRoute::Mission(_));
        if !matches!(route, AppRoute::ArchivedChat | AppRoute::Settings) {
            self.archived_chat_detail = None;
        }
        self.drop_role_edit_for_route(&route);
        self.drop_crew_edit_for_route(&route);
        self.route = route;
        if route_changed {
            self.dismissed_duplicate_chats.clear();
        }
        if self.route != AppRoute::Chat {
            self.attached.clear();
            self.panes.clear_transition();
        }
        if !matches!(self.route, AppRoute::Chat | AppRoute::ArchivedChat) {
            self.side_panel.files.hide(cx);
        }
        self.report_current_subjects_and_focus(focus, None, cx);
        self.record_current_runtime_location();
        if route_changed {
            let sidebar = self.sidebar.clone();
            cx.defer(move |cx| {
                sidebar.update(cx, |_, sidebar_cx| sidebar_cx.notify());
            });
        }
        if leaving_mission {
            let workspace = self.mission_workspace.clone();
            cx.defer(move |cx| {
                workspace.update(cx, |workspace, workspace_cx| {
                    let still_active = workspace.shell.upgrade().is_some_and(|shell| {
                        matches!(
                            &shell.read(workspace_cx).route,
                            AppRoute::Mission(active)
                                if Some(active.as_str()) == workspace.mission_id.as_deref()
                        )
                    });
                    if !still_active {
                        workspace.rail_files.hide(workspace_cx);
                        workspace.active = false;
                        workspace.last_grid_hint = None;
                        workspace.attached.clear();
                        workspace_cx.notify();
                    }
                });
            });
        }
    }

    pub(crate) fn record_current_runtime_location(&mut self) {
        if self.remote_client.is_active() {
            return;
        }
        let location = match &self.route {
            AppRoute::Chat => self.active_focused_session_id().map(RuntimeLocation::Chat),
            AppRoute::Mission(mission_id) => Some(RuntimeLocation::Mission(mission_id.clone())),
            AppRoute::NewRole
            | AppRoute::RoleDetail(_)
            | AppRoute::NewCrew
            | AppRoute::CrewEditor(_) => Some(RuntimeLocation::Entity(self.route.clone())),
            _ => None,
        };
        let Some(location) = location else {
            return;
        };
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

    pub(crate) fn navigate_runtime_page(
        &mut self,
        direction: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active()
            || self.route == AppRoute::Settings
            || self.runtime_navigation_history.len() < 2
        {
            return;
        }
        let Some(index) = self.runtime_navigation_index else {
            return;
        };
        let mut candidate = index as isize + direction;
        while candidate >= 0 && (candidate as usize) < self.runtime_navigation_history.len() {
            let next_index = candidate as usize;
            let location = self.runtime_navigation_history[next_index].clone();
            let available = match &location {
                RuntimeLocation::Entity(_) => true,
                RuntimeLocation::Chat(session_id) => self
                    .app_store
                    .read(cx)
                    .sessions
                    .iter()
                    .any(|session| &session.session_id == session_id),
                RuntimeLocation::Mission(mission_id) => self
                    .app_store
                    .read(cx)
                    .missions
                    .iter()
                    .any(|mission| &mission.mission.id == mission_id),
            };
            if available {
                self.runtime_navigation_index = Some(next_index);
                let navigated = match location {
                    RuntimeLocation::Entity(route) => {
                        self.open_page_route(route, window, cx);
                        true
                    }
                    RuntimeLocation::Chat(session_id) => {
                        self.open_chat_session(&session_id, window, cx)
                    }
                    RuntimeLocation::Mission(mission_id) => {
                        self.open_mission(mission_id, window, cx);
                        true
                    }
                };
                if navigated {
                    return;
                }
                self.runtime_navigation_index = Some(index);
            }
            candidate += direction;
        }
    }

    pub(crate) fn open_page_route(
        &mut self,
        route: AppRoute,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match route {
            AppRoute::NewRole => self.open_create_role(window, cx),
            AppRoute::RoleDetail(handle) => self.open_role_detail(handle, window, cx),
            AppRoute::NewCrew => self.open_create_crew(window, cx),
            AppRoute::CrewEditor(id) => self.open_crew_editor(id, window, cx),
            AppRoute::Mission(id) => self.open_mission(id, window, cx),
            route => {
                self.set_route(route, cx);
                window.focus(&self.root_focus, cx);
                cx.notify();
            }
        }
    }

    pub(crate) fn open_mission(
        &mut self,
        mission_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active() {
            let item = crate::surfaces::remote_client::RemoteItem::Mission(mission_id);
            let switched = self.remote_client.active_item() != Some(&item);
            self.select_remote_item(item, cx);
            if switched && let Some(workspace) = self.remote_client.remote_mission_workspace() {
                workspace.update(cx, |workspace, cx| {
                    workspace.focus_active_mission_terminal(window, cx);
                });
            }
            return;
        }

        if matches!(&self.route, AppRoute::Mission(active) if active == &mission_id) {
            let workspace = self.mission_workspace.read(cx);
            if workspace.loading || workspace.mission.is_some() {
                self.report_current_subjects(cx);
                self.sync_subject_ownership(window, cx);
                return;
            }
        }
        self.dismiss_sidebar_transients(cx);
        self.set_route_with_focus(
            AppRoute::Mission(mission_id.clone()),
            Some(window.is_window_active()),
            cx,
        );
        let archiving = self.sidebar_archiving_mission(&mission_id, cx);
        let workspace = self.mission_workspace.clone();
        workspace.update(cx, |workspace, workspace_cx| {
            workspace.open_mission(mission_id.clone(), window, workspace_cx);
            workspace.set_archiving(&mission_id, archiving, workspace_cx);
        });
        cx.notify();
    }

    pub(crate) fn estimated_mission_terminal_size(&self, window: &Window, cx: &App) -> (u16, u16) {
        self.mission_workspace
            .read(cx)
            .estimated_mission_terminal_size(window, cx)
    }

    pub(crate) fn sync_mission_subject_ownership(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = matches!(self.route, AppRoute::Mission(_));
        let workspace = self.mission_workspace.clone();
        workspace.update(cx, |workspace, workspace_cx| {
            workspace.sync_mission_subject_ownership(active, window, workspace_cx)
        });
    }
}
