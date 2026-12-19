use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    canvas, div, px, rems, svg, AnyElement, Bounds, Context, CursorStyle, FocusHandle, FontWeight,
    KeyDownEvent, MouseButton, Pixels, ScrollEvent, SharedString, Window,
};
use runner_app::ui::menu::popup_layer;
use runner_app::ui::{RoleAvatar, Tooltip};

use super::sidebar::sidebar_divider;
use crate::app_settings::SidebarSelection;
use crate::surfaces::crews::{crew_picture, CrewListRow};
use crate::surfaces::remote_client::RemoteItem;
use crate::surfaces::roles::logic::runtime_display_name;
use crate::surfaces::roles::RoleListRow;
use crate::surfaces::template_import::logic::SAMPLE_CREWS_URL;
use crate::{theme, AppRoute, NativeRoot};

const LOAD_MORE_THRESHOLD: f32 = 120.;

fn team_sidebar_within_load_more_threshold(scroll: &gpui::ScrollHandle, zoom: f32) -> bool {
    if f32::from(scroll.bounds().size.height) <= 0. {
        return false;
    }
    let max_y = f32::from(scroll.max_offset().y).max(0.);
    let scrolled_y = (-f32::from(scroll.offset().y)).max(0.);
    max_y - scrolled_y <= LOAD_MORE_THRESHOLD * zoom
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TeamSidebarKind {
    Crews,
    Roles,
}

impl TeamSidebarKind {
    pub(crate) fn from_selection(selection: SidebarSelection) -> Option<Self> {
        match selection {
            SidebarSelection::Crews => Some(Self::Crews),
            SidebarSelection::Roles => Some(Self::Roles),
            SidebarSelection::View(_) => None,
        }
    }
}

pub(crate) struct SidebarTeamAddMenuState {
    pub(crate) open: bool,
    pub(crate) anchor: Option<Bounds<Pixels>>,
    pub(crate) focus: FocusHandle,
    pub(crate) previous_focus: Option<FocusHandle>,
}

impl SidebarTeamAddMenuState {
    pub(crate) fn new(cx: &mut Context<NativeRoot>) -> Self {
        Self {
            open: false,
            anchor: None,
            focus: cx.focus_handle(),
            previous_focus: None,
        }
    }

    pub(crate) fn close(
        &mut self,
        fallback: &FocusHandle,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        self.open = false;
        let previous = self.previous_focus.take();
        if self.focus.is_focused(window) || window.focused(cx).is_none() {
            if let Some(previous) = previous.filter(|handle| *handle != self.focus) {
                previous.focus(window, cx);
            } else {
                fallback.focus(window, cx);
            }
        }
    }

    pub(crate) fn close_without_focus(&mut self) {
        self.open = false;
        self.previous_focus = None;
    }
}

pub(crate) fn format_role_sidebar_meta(
    runtime: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> String {
    let mut parts = vec![runtime_display_name(runtime).to_owned()];
    if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) {
        parts.push(model.to_owned());
    }
    if let Some(effort) = effort.map(str::trim).filter(|e| !e.is_empty()) {
        parts.push(effort.to_owned());
    }
    parts.join(" · ")
}

impl NativeRoot {
    pub(crate) fn switch_to_sidebar_team_view(
        &mut self,
        selection: SidebarSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.front_page_sidebar_collapsed() {
            self.set_sidebar_collapsed(false, true, cx);
        }
        self.select_sidebar_view(selection, window, cx);
    }

    pub(crate) fn ensure_sidebar_team_loaded(
        &mut self,
        selection: SidebarSelection,
        cx: &mut Context<Self>,
    ) {
        match selection {
            SidebarSelection::Crews => {
                if self.remote_client.is_active() {
                    if !self.crew_page_surfaces().list.loaded {
                        self.remote_client.load_crew_page(cx);
                    }
                    self.remote_client.refresh_remote_library(cx);
                } else {
                    self.load_local_crew_page(cx);
                }
            }
            SidebarSelection::Roles => {
                if self.remote_client.is_active() {
                    if !self.role_page_surfaces().list.loaded {
                        self.remote_client.load_role_page(cx);
                    }
                    self.remote_client.refresh_remote_library(cx);
                } else {
                    self.load_local_role_page(cx);
                }
            }
            SidebarSelection::View(_) => {}
        }
    }

    pub(super) fn toggle_sidebar_team_add_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active() {
            return;
        }
        if self.sidebar_team_add_menu.open {
            self.sidebar_team_add_menu
                .close(&self.root_focus, window, cx);
            cx.notify();
            return;
        }
        let previous_focus = if self.sidebar_switcher.focus.is_focused(window) {
            self.sidebar_switcher.previous_focus.take()
        } else {
            window.focused(cx)
        };
        self.sidebar_switcher.close_without_focus();
        self.usage.close();
        self.update_popover.close_without_focus();
        self.sidebar_team_add_menu.previous_focus = previous_focus;
        self.sidebar_team_add_menu.open = true;
        self.sidebar_team_add_menu.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn render_sidebar_team_view(
        &mut self,
        kind: TeamSidebarKind,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let zoom = self.settings(cx).app_zoom;
        let remote = self.remote_client.is_active();
        let remote_host = self.remote_client.active_host_name().map(str::to_owned);
        let search = match kind {
            TeamSidebarKind::Crews => self.crew_page_surfaces().search.clone(),
            TeamSidebarKind::Roles => self.role_page_surfaces().search.clone(),
        };
        let input = search.read(cx).input();
        let query_text = input.read(cx).text().to_owned();
        let input_focused = input.read(cx).focus_handle().is_focused(window);
        let add_open = self.sidebar_team_add_menu.open;
        let add_anchor_root = cx.entity();
        let clear_search = search.clone();
        let escape_search = search.clone();

        let filter_box = div()
            .id(match kind {
                TeamSidebarKind::Crews => "sidebar-crews-filter",
                TeamSidebarKind::Roles => "sidebar-roles-filter",
            })
            .key_context("SidebarTeamFilter")
            .when(cfg!(test), |el| {
                el.debug_selector(|| "SIDEBAR_TEAM_FILTER".into())
            })
            .min_w(px(0.))
            .flex_1()
            .h(px(26. * zoom))
            .px(px(7. * zoom))
            .rounded_md()
            .border_1()
            .border_color(if input_focused {
                theme::accent()
            } else {
                theme::chrome_selected_border()
            })
            .bg(theme::chrome_selected())
            .flex()
            .items_center()
            .gap(px(5. * zoom))
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape"
                    && !escape_search.read(cx).input().read(cx).text().is_empty()
                {
                    cx.stop_propagation();
                    escape_search.update(cx, |s, cx| s.set_value("", cx));
                }
            })
            .child(
                svg()
                    .path("search.svg")
                    .size(px(12. * zoom))
                    .flex_none()
                    .text_color(if input_focused || !query_text.is_empty() {
                        theme::accent()
                    } else {
                        theme::faint()
                    }),
            )
            .child(div().min_w(px(0.)).flex_1().child(input))
            .children((!query_text.is_empty()).then(|| {
                div()
                    .id("sidebar-team-filter-clear")
                    .group("sidebar-team-filter-clear")
                    .when(cfg!(test), |el| {
                        el.debug_selector(|| "SIDEBAR_TEAM_FILTER_CLEAR".into())
                    })
                    .flex_none()
                    .size(px(18. * zoom))
                    .rounded_sm()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(theme::faint())
                    .hover(|b| b.bg(theme::chrome_hover()).text_color(theme::text()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        clear_search.update(cx, |s, cx| s.set_value("", cx));
                    })
                    .child(team_clear_filter_icon(zoom))
            }));

        let add_button = (!remote).then(|| {
            let tooltip = crate::i18n::text(match kind {
                TeamSidebarKind::Crews => "sidebar_team.add_crew_or_import",
                TeamSidebarKind::Roles => "sidebar_team.add_role_or_import",
            });
            let button = div()
                .id("sidebar-team-add")
                .group("sidebar-team-add")
                .when(cfg!(test), |el| {
                    el.debug_selector(|| "SIDEBAR_TEAM_ADD".into())
                })
                .tab_index(0)
                .relative()
                .flex_none()
                .size(px(24. * zoom))
                .rounded_sm()
                .border_1()
                .border_color(if add_open {
                    theme::chrome_selected_border()
                } else {
                    gpui::transparent_black()
                })
                .when(add_open, |b| b.bg(theme::chrome_selected()))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(if add_open {
                    theme::text()
                } else {
                    theme::muted()
                })
                .hover(|b| {
                    b.border_color(theme::chrome_selected_border())
                        .bg(theme::chrome_hover())
                        .text_color(theme::text())
                })
                .focus_visible(|b| {
                    b.border_color(theme::chrome_selected_border())
                        .bg(theme::chrome_hover())
                        .text_color(theme::text())
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_sidebar_team_add_menu(window, cx);
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        this.toggle_sidebar_team_add_menu(window, cx);
                    }
                }))
                .child(team_add_icon(add_open, zoom))
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, _, cx| {
                            add_anchor_root.update(cx, |this, _| {
                                this.sidebar_team_add_menu.anchor = Some(bounds);
                            });
                        },
                    )
                    .absolute()
                    .inset_0(),
                );
            if add_open {
                button.into_any_element()
            } else {
                Tooltip::new("sidebar-team-add-tooltip", tooltip, button).into_any_element()
            }
        });

        let remote_strip = remote.then(|| {
            let host = remote_host.unwrap_or_default();
            div()
                .when(cfg!(test), |el| {
                    el.debug_selector(|| "SIDEBAR_TEAM_REMOTE_STRIP".into())
                })
                .mx(px(12. * zoom))
                .mt(px(6. * zoom))
                .px(px(7. * zoom))
                .py(px(5. * zoom))
                .rounded_md()
                .border_1()
                .border_color(theme::with_alpha(theme::accent(), 0.45))
                .bg(theme::with_alpha(theme::accent(), 0.08))
                .flex()
                .items_center()
                .gap(px(6. * zoom))
                .child(
                    svg()
                        .path("monitor.svg")
                        .size(px(12. * zoom))
                        .flex_none()
                        .text_color(theme::accent()),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(theme::text_meta())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::accent())
                        .child(crate::i18n::tf(
                            "sidebar_team.remote_read_only",
                            &[("host", host)],
                        )),
                )
        });

        let (scroll_handle, scrollbar, list_body) = match kind {
            TeamSidebarKind::Crews => (
                self.crew_page_surfaces().scroll.clone(),
                self.crew_page_surfaces().scrollbar.clone(),
                self.render_sidebar_crews_body(zoom, cx),
            ),
            TeamSidebarKind::Roles => (
                self.role_page_surfaces().scroll.clone(),
                self.role_page_surfaces().scrollbar.clone(),
                self.render_sidebar_roles_body(zoom, cx),
            ),
        };

        div()
            .when(cfg!(test), |el| {
                el.debug_selector(move || match kind {
                    TeamSidebarKind::Crews => "SIDEBAR_CREWS_VIEW".into(),
                    TeamSidebarKind::Roles => "SIDEBAR_ROLES_VIEW".into(),
                })
            })
            .min_h(px(0.))
            .flex_1()
            .flex()
            .flex_col()
            .overflow_hidden()
            .children(remote_strip)
            .child(
                div()
                    .flex_none()
                    .pl(px(12. * zoom))
                    .pr(px(6. * zoom))
                    .py(px(5. * zoom))
                    .flex()
                    .items_center()
                    .gap(px(4. * zoom))
                    .child(filter_box)
                    .children(add_button),
            )
            .child(div().flex_none().px_3().child(sidebar_divider()))
            .child(
                div()
                    .relative()
                    .min_h(px(0.))
                    .flex_1()
                    .child(
                        div()
                            .id(match kind {
                                TeamSidebarKind::Crews => "sidebar-crews-scroll",
                                TeamSidebarKind::Roles => "sidebar-roles-scroll",
                            })
                            .when(cfg!(test), |el| {
                                el.debug_selector(|| "SIDEBAR_TEAM_SCROLL".into())
                            })
                            .size_full()
                            .overflow_y_scroll()
                            .scrollbar_width(px(0.))
                            .track_scroll(&scroll_handle)
                            .on_scroll(cx.listener(move |this, _event: &ScrollEvent, _, cx| {
                                this.auto_load_more_sidebar_team_if_within_threshold(kind, cx);
                            }))
                            .px(px(12. * zoom))
                            .py(px(6. * zoom))
                            .flex()
                            .flex_col()
                            .gap(px(2. * zoom))
                            .child(list_body),
                    )
                    .child(scrollbar),
            )
            .into_any_element()
    }

    pub(crate) fn load_more_sidebar_team(&mut self, kind: TeamSidebarKind, cx: &mut Context<Self>) {
        match kind {
            TeamSidebarKind::Crews => self.load_more_crews(cx),
            TeamSidebarKind::Roles => self.load_more_roles(cx),
        }
    }

    fn can_auto_load_sidebar_team(&self, kind: TeamSidebarKind, cx: &gpui::App) -> bool {
        if TeamSidebarKind::from_selection(self.front_page_sidebar().read(cx).sidebar_selection(cx))
            != Some(kind)
        {
            return false;
        }
        if !self.remote_client.is_active() && self.app_store.read(cx).daemon_disconnected {
            return false;
        }
        match kind {
            TeamSidebarKind::Crews => {
                let surfaces = self.crew_page_surfaces();
                surfaces.measured_items_revision.get() == Some(surfaces.list.items_revision())
                    && surfaces.list.has_more()
                    && !surfaces.list.loading
                    && surfaces.list.error.is_none()
            }
            TeamSidebarKind::Roles => {
                let surfaces = self.role_page_surfaces();
                surfaces.measured_items_revision.get() == Some(surfaces.list.items_revision())
                    && surfaces.list.has_more()
                    && !surfaces.list.loading
                    && surfaces.list.error.is_none()
            }
        }
    }

    fn should_auto_load_more_sidebar_team(&self, kind: TeamSidebarKind, cx: &gpui::App) -> bool {
        if !self.can_auto_load_sidebar_team(kind, cx) {
            return false;
        }
        let scroll = match kind {
            TeamSidebarKind::Crews => &self.crew_page_surfaces().scroll,
            TeamSidebarKind::Roles => &self.role_page_surfaces().scroll,
        };
        team_sidebar_within_load_more_threshold(scroll, self.settings(cx).app_zoom)
    }

    fn auto_load_more_sidebar_team_if_within_threshold(
        &mut self,
        kind: TeamSidebarKind,
        cx: &mut Context<Self>,
    ) {
        if self.should_auto_load_more_sidebar_team(kind, cx) {
            self.load_more_sidebar_team(kind, cx);
        }
    }

    fn mark_sidebar_team_items_measured(&self, kind: TeamSidebarKind, rendered_revision: u64) {
        match kind {
            TeamSidebarKind::Crews => {
                let surfaces = self.crew_page_surfaces();
                if surfaces.list.items_revision() == rendered_revision {
                    surfaces
                        .measured_items_revision
                        .set(Some(rendered_revision));
                }
            }
            TeamSidebarKind::Roles => {
                let surfaces = self.role_page_surfaces();
                if surfaces.list.items_revision() == rendered_revision {
                    surfaces
                        .measured_items_revision
                        .set(Some(rendered_revision));
                }
            }
        }
    }

    fn render_sidebar_crews_body(&self, zoom: f32, cx: &Context<Self>) -> AnyElement {
        let remote = self.remote_client.is_active();
        let surfaces = self.crew_page_surfaces();
        let list = &surfaces.list;
        let disconnected = !remote && self.app_store.read(cx).daemon_disconnected;

        if (!list.loaded && (list.loading || disconnected)) && list.error.is_none() {
            return self.render_team_loading_row(zoom);
        }
        if list.items.is_empty() {
            if let Some(error) = list.error.clone().filter(|_| !disconnected) {
                return self.render_team_error_card(
                    TeamSidebarKind::Crews,
                    error,
                    remote,
                    false,
                    zoom,
                    cx,
                );
            }
        }
        if list.loaded && list.items.is_empty() {
            if list.searching() {
                return self.render_team_no_matches_card(
                    TeamSidebarKind::Crews,
                    &list.debounced_query,
                    zoom,
                    cx,
                );
            }
            return self.render_team_empty_card(TeamSidebarKind::Crews, remote, zoom, cx);
        }

        let active_crew_id = if remote {
            match self.remote_client.active_item() {
                Some(RemoteItem::CrewDetail(id)) => Some(id.as_str()),
                _ => None,
            }
        } else {
            match &self.route {
                AppRoute::CrewEditor(id) => Some(id.as_str()),
                _ => None,
            }
        };

        let mut container = div().flex().flex_col().gap(px(2. * zoom));
        if let Some(error) = list.error.clone().filter(|_| !disconnected) {
            container = container.child(self.render_team_error_card(
                TeamSidebarKind::Crews,
                error,
                remote,
                !remote && list.retry_load_more(),
                zoom,
                cx,
            ));
        }
        for row in &list.items {
            let id = row.id().to_owned();
            let name = row.name().to_owned();
            let handles = row.handles();
            let subtitle = if handles.is_empty() {
                crate::i18n::text("sidebar_team.no_slots").to_owned()
            } else {
                handles.join(" · ")
            };
            let selected = active_crew_id == Some(id.as_str());
            let local_item = match row {
                CrewListRow::Local(item) => Some(item.clone()),
                CrewListRow::Remote { .. } => None,
            };
            let open_id = id.clone();
            let key_id = id.clone();
            let selector_id = id.clone();
            let row_el = div()
                .id(SharedString::from(format!("sidebar-crew-row-{id}")))
                .when(cfg!(test), |el| {
                    el.debug_selector(move || format!("SIDEBAR_CREW_ROW:{selector_id}"))
                })
                .tab_index(0)
                .w_full()
                .px(px(7. * zoom))
                .py(px(6. * zoom))
                .rounded_md()
                .border_1()
                .border_color(if selected {
                    theme::chrome_selected_border()
                } else {
                    gpui::transparent_black()
                })
                .when(selected, |el| el.bg(theme::chrome_selected()))
                .cursor_pointer()
                .hover(|el| {
                    if selected {
                        el
                    } else {
                        el.bg(theme::chrome_hover())
                    }
                })
                .focus_visible(|el| el.bg(theme::chrome_hover()))
                .flex()
                .items_center()
                .gap(px(8. * zoom))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if remote {
                        this.open_remote_crew_detail(open_id.clone(), window, cx);
                    } else {
                        this.open_crew_editor(open_id.clone(), window, cx);
                    }
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        if remote {
                            this.open_remote_crew_detail(key_id.clone(), window, cx);
                        } else {
                            this.open_crew_editor(key_id.clone(), window, cx);
                        }
                    }
                }))
                .when_some(local_item, |el, item| {
                    el.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_crew_sidebar_menu(item.clone(), event.position, window, cx);
                        }),
                    )
                })
                .child(
                    div()
                        .w(rems(24. / 16.))
                        .flex_none()
                        .child(crew_picture(&handles, 24.)),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(1. * zoom))
                        .child(
                            div()
                                .truncate()
                                .text_size(theme::text_ui())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::text())
                                .child(name),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(theme::text_meta())
                                .text_color(theme::faint())
                                .child(subtitle),
                        ),
                );
            container = container.child(row_el);
        }
        if list.has_more() && list.error.is_none() {
            container =
                container.child(self.render_team_load_more_row(TeamSidebarKind::Crews, zoom, cx));
        }
        container.into_any_element()
    }

    fn render_sidebar_roles_body(&self, zoom: f32, cx: &Context<Self>) -> AnyElement {
        let remote = self.remote_client.is_active();
        let surfaces = self.role_page_surfaces();
        let list = &surfaces.list;
        let disconnected = !remote && self.app_store.read(cx).daemon_disconnected;

        if (!list.loaded && (list.loading || disconnected)) && list.error.is_none() {
            return self.render_team_loading_row(zoom);
        }
        if list.items.is_empty() {
            if let Some(error) = list.error.clone().filter(|_| !disconnected) {
                return self.render_team_error_card(
                    TeamSidebarKind::Roles,
                    error,
                    remote,
                    false,
                    zoom,
                    cx,
                );
            }
        }
        if list.loaded && list.items.is_empty() {
            if list.searching() {
                return self.render_team_no_matches_card(
                    TeamSidebarKind::Roles,
                    &list.debounced_query,
                    zoom,
                    cx,
                );
            }
            return self.render_team_empty_card(TeamSidebarKind::Roles, remote, zoom, cx);
        }

        let active_role_key = if remote {
            match self.remote_client.active_item() {
                Some(RemoteItem::RoleDetail(id)) => Some(id.as_str()),
                _ => None,
            }
        } else {
            match &self.route {
                AppRoute::RoleDetail(handle) => Some(handle.as_str()),
                _ => None,
            }
        };

        let mut container = div().flex().flex_col().gap(px(2. * zoom));
        if let Some(error) = list.error.clone().filter(|_| !disconnected) {
            container = container.child(self.render_team_error_card(
                TeamSidebarKind::Roles,
                error,
                remote,
                !remote && list.retry_load_more(),
                zoom,
                cx,
            ));
        }
        for row in &list.items {
            let (id, handle, display_name, meta, local_item) = match row {
                RoleListRow::Local(item) => (
                    item.role.id.clone(),
                    item.role.handle.clone(),
                    if item.role.display_name.trim().is_empty() {
                        item.role.handle.clone()
                    } else {
                        item.role.display_name.clone()
                    },
                    format_role_sidebar_meta(
                        &item.role.runtime,
                        item.role.model.as_deref(),
                        item.role.effort.as_deref(),
                    ),
                    Some(item.as_ref().clone()),
                ),
                RoleListRow::Remote { role, .. } => (
                    role.id.clone(),
                    role.handle.clone(),
                    if role.name.trim().is_empty() {
                        role.handle.clone()
                    } else {
                        role.name.clone()
                    },
                    format_role_sidebar_meta(
                        &role.runtime,
                        role.model.as_deref(),
                        role.effort.as_deref(),
                    ),
                    None,
                ),
            };
            let selected = if remote {
                active_role_key == Some(id.as_str())
            } else {
                active_role_key == Some(handle.as_str())
            };
            let open_key = if remote { id.clone() } else { handle.clone() };
            let key_open = open_key.clone();
            let selector_id = id.clone();
            let row_el = div()
                .id(SharedString::from(format!("sidebar-role-row-{id}")))
                .when(cfg!(test), |el| {
                    el.debug_selector(move || format!("SIDEBAR_ROLE_ROW:{selector_id}"))
                })
                .tab_index(0)
                .w_full()
                .px(px(7. * zoom))
                .py(px(6. * zoom))
                .rounded_md()
                .border_1()
                .border_color(if selected {
                    theme::chrome_selected_border()
                } else {
                    gpui::transparent_black()
                })
                .when(selected, |el| el.bg(theme::chrome_selected()))
                .cursor_pointer()
                .hover(|el| {
                    if selected {
                        el
                    } else {
                        el.bg(theme::chrome_hover())
                    }
                })
                .focus_visible(|el| el.bg(theme::chrome_hover()))
                .flex()
                .items_center()
                .gap(px(8. * zoom))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if remote {
                        this.open_remote_role_detail(open_key.clone(), window, cx);
                    } else {
                        this.open_role_detail(open_key.clone(), window, cx);
                    }
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        if remote {
                            this.open_remote_role_detail(key_open.clone(), window, cx);
                        } else {
                            this.open_role_detail(key_open.clone(), window, cx);
                        }
                    }
                }))
                .when_some(local_item, |el, item| {
                    el.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_role_menu(item.clone(), event.position, window, cx);
                        }),
                    )
                })
                .child(RoleAvatar::new(handle, 24.))
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(1. * zoom))
                        .child(
                            div()
                                .truncate()
                                .text_size(theme::text_ui())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::text())
                                .child(display_name),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(theme::text_meta())
                                .text_color(theme::faint())
                                .child(meta),
                        ),
                );
            container = container.child(row_el);
        }
        if list.has_more() && list.error.is_none() {
            container =
                container.child(self.render_team_load_more_row(TeamSidebarKind::Roles, zoom, cx));
        }
        container.into_any_element()
    }

    fn render_team_loading_row(&self, zoom: f32) -> AnyElement {
        div()
            .px(px(8. * zoom))
            .py(px(12. * zoom))
            .text_size(theme::text_ui())
            .text_color(theme::faint())
            .child(crate::i18n::text("ui.loading"))
            .into_any_element()
    }

    fn render_team_error_card(
        &self,
        kind: TeamSidebarKind,
        error: String,
        remote: bool,
        retry_load_more: bool,
        zoom: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .when(cfg!(test), |el| {
                el.debug_selector(|| "SIDEBAR_TEAM_ERROR".into())
            })
            .mx(px(2. * zoom))
            .mt(px(4. * zoom))
            .p(px(10. * zoom))
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .flex()
            .flex_col()
            .gap(px(8. * zoom))
            .child(
                div()
                    .text_size(theme::text_meta())
                    .text_color(theme::danger())
                    .child(error),
            )
            .child(
                div()
                    .id("sidebar-team-retry")
                    .when(cfg!(test), |el| {
                        el.debug_selector(|| "SIDEBAR_TEAM_RETRY".into())
                    })
                    .cursor_pointer()
                    .text_size(theme::text_meta())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::accent())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if remote {
                            this.remote_client.refresh_remote_library(cx);
                        } else if retry_load_more {
                            this.load_more_sidebar_team(kind, cx);
                        } else {
                            match kind {
                                TeamSidebarKind::Crews => this.load_local_crew_page(cx),
                                TeamSidebarKind::Roles => this.load_local_role_page(cx),
                            }
                        }
                    }))
                    .child(crate::i18n::text(if remote {
                        "client.refresh_library"
                    } else {
                        "ui.retry"
                    })),
            )
            .into_any_element()
    }

    fn render_team_empty_card(
        &self,
        kind: TeamSidebarKind,
        remote: bool,
        zoom: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (title, desc) = match (kind, remote) {
            (TeamSidebarKind::Crews, false) => (
                crate::i18n::text("ui.no_crews_yet"),
                crate::i18n::text("sidebar_team.crews_empty_desc"),
            ),
            (TeamSidebarKind::Crews, true) => (
                crate::i18n::text("ui.no_crews_yet"),
                crate::i18n::text("client.crews_read_only"),
            ),
            (TeamSidebarKind::Roles, false) => (
                crate::i18n::text("ui.no_roles_yet"),
                crate::i18n::text("sidebar_team.roles_empty_desc"),
            ),
            (TeamSidebarKind::Roles, true) => (
                crate::i18n::text("ui.no_roles_yet"),
                crate::i18n::text("client.roles_read_only"),
            ),
        };
        let new_label = crate::i18n::text(match kind {
            TeamSidebarKind::Crews => "ui.new_crew_inline_action",
            TeamSidebarKind::Roles => "ui.new_role_inline_action",
        });
        div()
            .when(cfg!(test), |el| {
                el.debug_selector(|| "SIDEBAR_TEAM_EMPTY".into())
            })
            .mx(px(2. * zoom))
            .mt(px(4. * zoom))
            .p(px(12. * zoom))
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .flex()
            .flex_col()
            .gap(px(8. * zoom))
            .child(
                div()
                    .text_size(theme::text_ui())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(title),
            )
            .child(
                div()
                    .text_size(theme::text_meta())
                    .text_color(theme::muted())
                    .child(desc),
            )
            .when(remote, |card| {
                card.child(
                    div()
                        .id("sidebar-team-empty-refresh")
                        .when(cfg!(test), |el| {
                            el.debug_selector(|| "SIDEBAR_TEAM_RETRY".into())
                        })
                        .cursor_pointer()
                        .text_size(theme::text_meta())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::accent())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.remote_client.refresh_remote_library(cx);
                        }))
                        .child(crate::i18n::text("client.refresh_library")),
                )
            })
            .when(!remote, |card| {
                card.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6. * zoom))
                        .child(
                            div()
                                .id("sidebar-team-empty-new")
                                .when(cfg!(test), |el| {
                                    el.debug_selector(|| "SIDEBAR_TEAM_EMPTY_NEW".into())
                                })
                                .px(px(8. * zoom))
                                .py(px(4. * zoom))
                                .rounded_sm()
                                .border_1()
                                .border_color(theme::with_alpha(theme::accent(), 0.45))
                                .bg(theme::with_alpha(theme::accent(), 0.14))
                                .cursor_pointer()
                                .hover(|b| b.bg(theme::with_alpha(theme::accent(), 0.22)))
                                .text_size(theme::text_meta())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::accent())
                                .on_click(cx.listener(move |this, _, window, cx| match kind {
                                    TeamSidebarKind::Crews => this.open_create_crew(window, cx),
                                    TeamSidebarKind::Roles => this.open_create_role(window, cx),
                                }))
                                .child(new_label),
                        )
                        .child(
                            div()
                                .id("sidebar-team-empty-import")
                                .when(cfg!(test), |el| {
                                    el.debug_selector(|| "SIDEBAR_TEAM_EMPTY_IMPORT".into())
                                })
                                .px(px(8. * zoom))
                                .py(px(4. * zoom))
                                .rounded_sm()
                                .border_1()
                                .border_color(theme::border_strong())
                                .bg(theme::bg())
                                .cursor_pointer()
                                .hover(|b| b.bg(theme::chrome_hover()))
                                .flex()
                                .items_center()
                                .gap(px(4. * zoom))
                                .text_size(theme::text_meta())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::text())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_template_import_modal(window, cx);
                                }))
                                .child(
                                    svg()
                                        .path("download.svg")
                                        .size(px(11. * zoom))
                                        .text_color(theme::muted()),
                                )
                                .child(crate::i18n::text("template.import_action")),
                        ),
                )
                .when(kind == TeamSidebarKind::Crews, |card| {
                    card.child(
                        div()
                            .id("sidebar-team-empty-samples")
                            .group("sidebar-team-empty-samples")
                            .when(cfg!(test), |el| {
                                el.debug_selector(|| "SIDEBAR_TEAM_EMPTY_SAMPLES".into())
                            })
                            .flex()
                            .items_center()
                            .gap(px(4. * zoom))
                            .cursor(CursorStyle::PointingHand)
                            .text_size(theme::text_meta())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::muted())
                            .hover(|el| el.text_color(theme::accent()))
                            .on_click(|_, _, cx| cx.open_url(SAMPLE_CREWS_URL))
                            .child(crate::i18n::text("template.browse_samples"))
                            .child(team_samples_external_icon(zoom)),
                    )
                })
            })
            .into_any_element()
    }

    fn render_team_no_matches_card(
        &self,
        kind: TeamSidebarKind,
        query: &str,
        zoom: f32,
        _cx: &Context<Self>,
    ) -> AnyElement {
        let message = crate::i18n::tf(
            match kind {
                TeamSidebarKind::Crews => "format.no_crews_match",
                TeamSidebarKind::Roles => "format.no_roles_match",
            },
            &[("query", query.to_owned())],
        );
        let search = match kind {
            TeamSidebarKind::Crews => self.crew_page_surfaces().search.clone(),
            TeamSidebarKind::Roles => self.role_page_surfaces().search.clone(),
        };
        div()
            .when(cfg!(test), |el| {
                el.debug_selector(|| "SIDEBAR_TEAM_NO_MATCHES".into())
            })
            .mx(px(2. * zoom))
            .mt(px(4. * zoom))
            .p(px(12. * zoom))
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .flex()
            .flex_col()
            .gap(px(6. * zoom))
            .child(
                div()
                    .text_size(theme::text_ui())
                    .text_color(theme::muted())
                    .child(message),
            )
            .child(
                div()
                    .id("sidebar-team-clear-search")
                    .when(cfg!(test), |el| {
                        el.debug_selector(|| "SIDEBAR_TEAM_CLEAR_SEARCH".into())
                    })
                    .cursor_pointer()
                    .text_size(theme::text_meta())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::accent())
                    .on_click(move |_, _, cx| {
                        search.update(cx, |s, cx| s.set_value("", cx));
                    })
                    .child(crate::i18n::text("ui.clear_search")),
            )
            .into_any_element()
    }

    fn render_team_load_more_row(
        &self,
        kind: TeamSidebarKind,
        zoom: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (loaded, total, loading, rendered_revision) = match kind {
            TeamSidebarKind::Crews => {
                let list = &self.crew_page_surfaces().list;
                (
                    list.items.len(),
                    list.filtered_count,
                    list.loading,
                    list.items_revision(),
                )
            }
            TeamSidebarKind::Roles => {
                let list = &self.role_page_surfaces().list;
                (
                    list.items.len(),
                    list.filtered_count,
                    list.loading,
                    list.items_revision(),
                )
            }
        };
        let owner = cx.entity();
        div()
            .id(match kind {
                TeamSidebarKind::Crews => "sidebar-crews-load-more",
                TeamSidebarKind::Roles => "sidebar-roles-load-more",
            })
            .when(cfg!(test), |el| {
                el.debug_selector(|| "SIDEBAR_TEAM_LOAD_MORE".into())
            })
            .relative()
            .w_full()
            .py(px(8. * zoom))
            .rounded_sm()
            .when(!loading, |el| {
                el.group("sidebar-team-load-more")
                    .cursor_pointer()
                    .text_color(theme::muted())
                    .hover(|el| el.bg(theme::chrome_hover()).text_color(theme::text()))
            })
            .when(loading, |el| el.text_color(theme::faint()))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6. * zoom))
            .text_size(theme::text_meta())
            .when(!loading, |el| {
                el.on_click(cx.listener(move |this, _, _, cx| {
                    this.load_more_sidebar_team(kind, cx);
                }))
            })
            .child(team_load_more_icon(loading, zoom))
            .child(
                div()
                    .when(cfg!(test), |el| {
                        el.debug_selector(move || {
                            if loading {
                                "SIDEBAR_TEAM_LOAD_MORE_LOADING".into()
                            } else {
                                "SIDEBAR_TEAM_LOAD_MORE_IDLE".into()
                            }
                        })
                    })
                    .child(team_load_more_label(loading, loaded, total)),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, cx| {
                        let should_load = {
                            let root = owner.read(cx);
                            root.mark_sidebar_team_items_measured(kind, rendered_revision);
                            root.should_auto_load_more_sidebar_team(kind, cx)
                        };
                        if should_load {
                            let owner = owner.clone();
                            window.defer(cx, move |_, cx| {
                                owner.update(cx, |this, cx| {
                                    this.auto_load_more_sidebar_team_if_within_threshold(kind, cx);
                                });
                            });
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    pub(super) fn render_sidebar_team_add_menu(
        &self,
        kind: Option<TeamSidebarKind>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let kind = kind?;
        if !self.sidebar_team_add_menu.open || self.remote_client.is_active() {
            return None;
        }
        let anchor = self.sidebar_team_add_menu.anchor?;
        let zoom = self.settings(cx).app_zoom;
        type AddMenuHandler = Rc<dyn Fn(&mut NativeRoot, &mut Window, &mut Context<NativeRoot>)>;
        let menu_item = |id: &'static str,
                         selector: &'static str,
                         icon: &'static str,
                         accent_icon: bool,
                         label: &'static str,
                         on_click: AddMenuHandler| {
            div()
                .id(id)
                .when(cfg!(test), |el| el.debug_selector(move || selector.into()))
                .w_full()
                .px(rems(8. / 16.))
                .py(rems(6. / 16.))
                .rounded_sm()
                .cursor_pointer()
                .hover(|r| r.bg(theme::with_alpha(theme::surface_selected(), 0.6)))
                .flex()
                .items_center()
                .gap(rems(8. / 16.))
                .text_size(theme::text_ui())
                .text_color(theme::text())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.sidebar_team_add_menu.close_without_focus();
                    on_click(this, window, cx);
                    cx.notify();
                }))
                .child(
                    svg()
                        .path(icon)
                        .size(rems(13. / 16.))
                        .flex_none()
                        .text_color(if accent_icon {
                            theme::accent()
                        } else {
                            theme::muted()
                        }),
                )
                .child(label)
        };
        let mut menu = div()
            .id("sidebar-team-add-menu")
            .when(cfg!(test), |el| {
                el.debug_selector(|| "SIDEBAR_TEAM_ADD_MENU".into())
            })
            .track_focus(&self.sidebar_team_add_menu.focus)
            .w_full()
            .p(rems(6. / 16.))
            .flex()
            .flex_col()
            .gap(rems(2. / 16.))
            .rounded_md()
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::panel())
            .when(!theme::is_glass(), |m| m.shadow_lg())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.sidebar_team_add_menu
                        .close(&this.root_focus, window, cx);
                    cx.notify();
                }
            }))
            .child(menu_item(
                "sidebar-team-add-new",
                "SIDEBAR_TEAM_ADD_NEW",
                "plus.svg",
                true,
                crate::i18n::text(match kind {
                    TeamSidebarKind::Crews => "ui.new_crew",
                    TeamSidebarKind::Roles => "ui.new_role",
                }),
                Rc::new(move |this, window, cx| match kind {
                    TeamSidebarKind::Crews => this.open_create_crew(window, cx),
                    TeamSidebarKind::Roles => this.open_create_role(window, cx),
                }),
            ))
            .child(menu_item(
                "sidebar-team-add-import",
                "SIDEBAR_TEAM_ADD_IMPORT",
                "download.svg",
                false,
                crate::i18n::text("sidebar_team.import_template"),
                Rc::new(|this, window, cx| this.open_template_import_modal(window, cx)),
            ));
        if kind == TeamSidebarKind::Crews {
            menu = menu
                .child(div().my(rems(4. / 16.)).h(px(1.)).bg(theme::border()))
                .child(menu_item(
                    "sidebar-team-add-samples",
                    "SIDEBAR_TEAM_ADD_SAMPLES",
                    "external-link.svg",
                    false,
                    crate::i18n::text("template.browse_samples"),
                    Rc::new(|_, _, cx| cx.open_url(SAMPLE_CREWS_URL)),
                ));
        }
        let owner = cx.entity();
        Some(popup_layer(
            anchor,
            window,
            px(196. * zoom),
            menu.into_any_element(),
            Rc::new(move |window, cx| {
                owner.update(cx, |this, cx| {
                    this.sidebar_team_add_menu
                        .close(&this.root_focus, window, cx);
                    cx.notify();
                });
            }),
        ))
    }
}

fn team_load_more_label(loading: bool, loaded: usize, total: usize) -> String {
    let key = if loading {
        "sidebar_team.loading_more"
    } else {
        "sidebar_team.load_more"
    };
    crate::i18n::tf(
        key,
        &[("loaded", loaded.to_string()), ("total", total.to_string())],
    )
}

fn team_load_more_icon(loading: bool, zoom: f32) -> gpui::Svg {
    if loading {
        svg()
            .path("loader-circle.svg")
            .size(px(12. * zoom))
            .flex_none()
            .text_color(theme::faint())
    } else {
        svg()
            .path("chevron-down.svg")
            .size(px(12. * zoom))
            .flex_none()
            .text_color(theme::muted())
            .group_hover("sidebar-team-load-more", |icon| {
                icon.text_color(theme::text())
            })
    }
}

fn team_add_icon(active: bool, zoom: f32) -> gpui::Svg {
    svg()
        .path("plus.svg")
        .size(px(13. * zoom))
        .text_color(if active {
            theme::text()
        } else {
            theme::muted()
        })
        .group_hover("sidebar-team-add", |icon| icon.text_color(theme::text()))
}

fn team_clear_filter_icon(zoom: f32) -> gpui::Svg {
    svg()
        .path("close.svg")
        .size(px(11. * zoom))
        .text_color(theme::faint())
        .group_hover("sidebar-team-filter-clear", |icon| {
            icon.text_color(theme::text())
        })
}

fn team_samples_external_icon(zoom: f32) -> gpui::Svg {
    svg()
        .path("external-link.svg")
        .size(px(11. * zoom))
        .text_color(theme::muted())
        .group_hover("sidebar-team-empty-samples", |icon| {
            icon.text_color(theme::accent())
        })
}

#[cfg(test)]
mod svg_paint_tests {
    use super::*;

    #[test]
    fn team_sidebar_svgs_have_explicit_paint_colors() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for variant in [
            theme::ThemeVariant::Carbon,
            theme::ThemeVariant::RunnerLight,
        ] {
            theme::set_active_variant(variant);
            assert_eq!(
                team_add_icon(false, 1.).style().text.color,
                Some(theme::muted())
            );
            assert_eq!(
                team_add_icon(true, 1.).style().text.color,
                Some(theme::text())
            );
            assert_eq!(
                team_clear_filter_icon(1.).style().text.color,
                Some(theme::faint())
            );
            assert_eq!(
                team_samples_external_icon(1.).style().text.color,
                Some(theme::muted())
            );
            assert_eq!(
                team_load_more_icon(true, 1.).style().text.color,
                Some(theme::faint())
            );
            assert_eq!(
                team_load_more_icon(false, 1.).style().text.color,
                Some(theme::muted())
            );
        }
    }

    #[test]
    fn team_load_more_copy_distinguishes_idle_from_in_flight_in_both_locales() {
        use crate::i18n::{testing::with_locale, Locale};

        with_locale(Locale::English, || {
            assert_eq!(team_load_more_label(false, 10, 12), "Load more · 10 of 12");
            assert_eq!(
                team_load_more_label(true, 10, 12),
                "Loading more · 10 of 12"
            );
        });
        with_locale(Locale::SimplifiedChinese, || {
            assert_eq!(team_load_more_label(false, 10, 12), "加载更多 · 10 / 12");
            assert_eq!(team_load_more_label(true, 10, 12), "正在加载更多 · 10 / 12");
        });
    }
}
