use std::rc::Rc;

use gpui::{
    canvas, div, px, rems, svg, AnyElement, KeyDownEvent, MouseButton, ScrollHandle, SharedString,
    Subscription,
};
use runner_app::theme;
use runner_app::ui::menu::popup_layer_right_aligned;
use runner_app::ui::tooltip::tooltip_view;

use super::*;
use crate::app_settings::PresetKind;
use crate::surfaces::remote_client::model::LinkQuality;
use crate::surfaces::remote_client::{computer_glyph, short_route_text, RemoteItem};
use crate::surfaces::sidebar::all_hosts::{
    classify_remote_host, dot_color_for_quality, local_host_label_and_icon, AllHostsKey,
    HostAvailability,
};

const HOST_PICKER_SEARCH_THRESHOLD: usize = 5;
const HOST_PICKER_WIDTH: f32 = 280.;
const HOST_PICKER_VISIBLE_ROWS: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LauncherHostOption {
    pub(super) key: AllHostsKey,
    pub(super) name: String,
    pub(super) icon: &'static str,
    pub(super) quality: LinkQuality,
    pub(super) detail: String,
    pub(super) current: bool,
}

pub(super) struct LauncherHostPicker {
    pub(super) filter_field: Option<Entity<TextField>>,
    pub(super) list_focus: FocusHandle,
    pub(super) query: String,
    pub(super) highlighted: usize,
    pub(super) scroll: ScrollHandle,
    pub(super) return_focus: FocusHandle,
    _observe: Option<Subscription>,
}

impl LauncherHostPicker {
    pub(super) fn is_search_composing(&self, cx: &App) -> bool {
        self.filter_field
            .as_ref()
            .is_some_and(|field| field.read(cx).is_composing())
    }
}

impl ChatLauncher {
    pub(super) fn shows_host_picker(&self, cx: &App) -> bool {
        if !self.default_page || self.pane.is_some() {
            return false;
        }
        let Some(root) = self.root.upgrade() else {
            return false;
        };
        if !root.read(cx).is_all_hosts_sidebar_active(cx) {
            return false;
        }
        self.online_host_options(cx).len() >= 2
    }

    pub(super) fn sync_host_picker_visibility(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shows_host_picker(cx) {
            return;
        }
        if self.host_picker.is_some() {
            self.close_host_picker(window, cx);
        } else if self.host_focus.is_focused(window) {
            self.focus(window, cx);
            self.reveal_stop_in_column(LauncherStop::PrimaryField);
            cx.notify();
        }
    }

    pub(super) fn online_host_options(&self, cx: &App) -> Vec<LauncherHostOption> {
        let store = self.store.read(cx);
        let clients = store.remote_clients.read(cx);
        let signed_in = store.remote_signed_in() || clients.is_signed_in();
        let scope = store
            .settings
            .sidebar
            .view(PresetKind::AllHosts)
            .hosts
            .clone();
        let current_remote_id = self.client.target.computer_id();

        let (local_name, local_icon) = local_host_label_and_icon();
        let mut options = vec![LauncherHostOption {
            key: AllHostsKey::Local,
            name: local_name,
            icon: local_icon,
            quality: LinkQuality::Good,
            detail: crate::i18n::text("client.this_computer").to_owned(),
            current: current_remote_id.is_none(),
        }];

        let mut remotes = Vec::new();
        for computer in clients.all_hosts_sidebar_computers() {
            if !scope.includes(&computer.id) {
                continue;
            }
            let is_current = current_remote_id == Some(computer.id.as_str());
            let HostAvailability::Online(quality) =
                classify_remote_host(computer, clients, signed_in)
            else {
                continue;
            };
            let route = clients.active_route(&computer.id).or(computer.active_route);
            let latency = clients
                .latency(&computer.id)
                .or_else(|| computer.active_rtt_ms.map(u64::from));
            let detail = match (route, latency) {
                (Some(route), Some(ms)) => crate::i18n::tf(
                    "sidebar_settings.host_route_latency",
                    &[
                        ("route", short_route_text(route).to_owned()),
                        ("ms", ms.to_string()),
                    ],
                ),
                (Some(route), None) => short_route_text(route).to_owned(),
                (None, _) => crate::i18n::text("client.online").to_owned(),
            };
            remotes.push(LauncherHostOption {
                key: AllHostsKey::Remote(computer.id.clone()),
                name: computer.name.clone(),
                icon: computer_glyph(computer),
                quality,
                detail,
                current: is_current,
            });
        }
        options.extend(remotes);
        options
    }

    fn filtered_host_options(&self, query: &str, cx: &App) -> Vec<LauncherHostOption> {
        let options = self.online_host_options(cx);
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return options;
        }
        options
            .into_iter()
            .filter(|option| {
                option.name.to_lowercase().contains(&needle)
                    || option.detail.to_lowercase().contains(&needle)
            })
            .collect()
    }

    fn current_host_chip_info(&self, cx: &App) -> (String, &'static str, gpui::Hsla) {
        let Some(computer_id) = self.client.target.computer_id() else {
            let (name, icon) = local_host_label_and_icon();
            return (name, icon, dot_color_for_quality(LinkQuality::Good));
        };
        let store = self.store.read(cx);
        let clients = store.remote_clients.read(cx);
        let signed_in = store.remote_signed_in() || clients.is_signed_in();
        if let Some(computer) = clients.computers.iter().find(|c| c.id == computer_id) {
            let dot = match classify_remote_host(computer, clients, signed_in) {
                HostAvailability::Online(quality) => dot_color_for_quality(quality),
                HostAvailability::Unavailable(_) => theme::faint(),
            };
            return (computer.name.clone(), computer_glyph(computer), dot);
        }
        let (name, icon) = local_host_label_and_icon();
        (name, icon, theme::faint())
    }

    pub(super) fn close_host_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.host_picker.take() {
            picker.return_focus.focus(window, cx);
            self.reveal_stop_in_column(LauncherStop::PrimaryField);
            cx.notify();
        }
    }

    pub(super) fn toggle_host_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.is_some() || !self.shows_host_picker(cx) {
            return;
        }
        if self.host_picker.is_some() {
            self.close_host_picker(window, cx);
            return;
        }
        if self.project.select().read(cx).is_open() {
            self.project
                .select()
                .update(cx, |select, cx| select.close(cx));
        }
        self.checkout_picker = None;
        if let Some(wt) = &mut self.new_worktree {
            wt.base_picker = None;
        }
        if let Some(picker) = self.folder_picker.clone()
            && picker.read(cx).open
        {
            picker.update(cx, |picker, cx| picker.close(cx));
        }

        let options = self.online_host_options(cx);
        let highlighted = options
            .iter()
            .position(|option| option.current)
            .unwrap_or(0);
        let return_focus = self.field().read(cx).focus_handle();
        let list_focus = cx.focus_handle();
        let (filter_field, observe) = if options.len() >= HOST_PICKER_SEARCH_THRESHOLD {
            let placeholder = crate::i18n::tf(
                "launcher.filter_online_computers",
                &[("count", options.len().to_string())],
            );
            let entity = cx.weak_entity();
            let field = cx.new(move |field_cx| {
                let mut field = TextField::new(
                    field_cx.focus_handle(),
                    "",
                    crate::i18n::Text::from(placeholder),
                    false,
                )
                .text_size(theme::text_ui())
                .key_interceptor(Rc::new(move |event, window, cx| {
                    entity
                        .update(cx, |this, cx| this.on_host_picker_key(event, window, cx))
                        .unwrap_or(false)
                }));
                field.set_bare(true, field_cx);
                field
            });
            let observe = cx.observe(&field, |this, field, cx| {
                let query = field.read(cx).text().to_owned();
                if let Some(picker) = &mut this.host_picker
                    && picker.query != query
                {
                    picker.query = query;
                    picker.highlighted = 0;
                    picker.scroll.set_offset(gpui::Point::default());
                    cx.notify();
                }
            });
            field.read(cx).focus_handle().focus(window, cx);
            (Some(field), Some(observe))
        } else {
            list_focus.focus(window, cx);
            (None, None)
        };

        let scroll = ScrollHandle::new();
        scroll.scroll_to_item(highlighted);
        self.host_picker = Some(LauncherHostPicker {
            filter_field,
            list_focus,
            query: String::new(),
            highlighted,
            scroll,
            return_focus,
            _observe: observe,
        });
        cx.notify();
    }

    pub(super) fn on_host_picker_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = event.keystroke.modifiers;
        if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
            return false;
        }
        let query = match &self.host_picker {
            Some(picker) => picker.query.clone(),
            None => return false,
        };
        let filtered = self.filtered_host_options(&query, cx);
        let max_index = filtered.len().saturating_sub(1);
        match event.keystroke.key.as_str() {
            "down" => {
                if let Some(picker) = &mut self.host_picker {
                    if !filtered.is_empty() {
                        picker.highlighted = (picker.highlighted + 1).min(max_index);
                        picker.scroll.scroll_to_item(picker.highlighted);
                    }
                }
                cx.notify();
                true
            }
            "up" => {
                if let Some(picker) = &mut self.host_picker {
                    picker.highlighted = picker.highlighted.saturating_sub(1).min(max_index);
                    picker.scroll.scroll_to_item(picker.highlighted);
                }
                cx.notify();
                true
            }
            "escape" => {
                self.close_host_picker(window, cx);
                true
            }
            "enter" => {
                let highlighted = self
                    .host_picker
                    .as_ref()
                    .map_or(0, |picker| picker.highlighted.min(max_index));
                if let Some(option) = filtered.get(highlighted) {
                    self.pick_host(option.key.clone(), window, cx);
                } else {
                    self.close_host_picker(window, cx);
                }
                true
            }
            _ => false,
        }
    }

    fn pick_host(&mut self, host: AllHostsKey, window: &mut Window, cx: &mut Context<Self>) {
        let same_host = match (&host, self.client.target.computer_id()) {
            (AllHostsKey::Local, None) => true,
            (AllHostsKey::Remote(id), Some(current)) => id == current,
            _ => false,
        };
        if same_host {
            self.close_host_picker(window, cx);
            return;
        }
        self.host_picker = None;
        let step = self.step.clone();
        let goal_draft = self.goal.read(cx).text().to_owned();
        let origin = self.origin.clone();
        let Some(root) = self.root.upgrade() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            root.update(cx, |root, cx| {
                root.switch_all_hosts_launcher_host(host, step, goal_draft, origin, window, cx);
            });
        });
        cx.notify();
    }

    pub(super) fn enforce_step_support(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.client.is_remote() && !self.client.features_discovered() {
            return;
        }
        let next = match &self.step {
            Step::Crews | Step::Goal(_) if !self.offers_missions() => Some(Step::Start),
            Step::Goal(None) if !self.offers_empty_missions() => Some(Step::Crews),
            _ => None,
        };
        let Some(next) = next else {
            return;
        };
        self.step = next.clone();
        self.slots = None;
        self.reset_list_scroll();
        let placeholder = match next {
            Step::Crews => "launcher.search_crews",
            _ => "launcher.search",
        };
        self.last_query_text.clear();
        self.query.update(cx, |query, cx| {
            query.reset("", cx);
            query.set_placeholder(crate::i18n::message(placeholder), cx);
        });
        if let Some(window) = window {
            self.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn render_host_chip(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.shows_host_picker(cx) {
            return None;
        }
        let (name, icon, dot_color) = self.current_host_chip_info(cx);
        let focused = self.host_focus.is_focused(window);
        let open = self.host_picker.is_some();
        let active = focused || open;
        let anchor = self.host_anchor.clone();
        let icon_color = if active {
            theme::accent()
        } else {
            theme::muted()
        };
        let chevron_color = if active {
            theme::accent()
        } else {
            theme::faint()
        };

        Some(
            div()
                .id("launcher-host-chip")
                .debug_selector(|| "LAUNCHER_HOST_CHIP".into())
                .track_focus(&self.host_focus)
                .tab_index(0)
                .tab_stop(true)
                .relative()
                .flex_none()
                .h(rems(24. / 16.))
                .max_w(rems(130. / 16.))
                .px(rems(7. / 16.))
                .flex()
                .items_center()
                .gap(rems(5. / 16.))
                .rounded(rems(6. / 16.))
                .border_1()
                .border_color(if active {
                    theme::accent()
                } else {
                    theme::border_strong()
                })
                .bg(if active {
                    launcher_focus_wash()
                } else {
                    theme::raised()
                })
                .cursor_pointer()
                .hover(move |el| {
                    el.bg(if active {
                        theme::with_alpha(theme::accent(), 0.2)
                    } else {
                        theme::surface_selected()
                    })
                })
                .tooltip(|_, cx| tooltip_view(crate::i18n::text("launcher.host_tooltip"), cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let modifiers = event.keystroke.modifiers;
                    if modifiers.platform
                        || modifiers.control
                        || modifiers.alt
                        || modifiers.function
                    {
                        return;
                    }
                    if matches!(
                        event.keystroke.key.as_str(),
                        "enter" | "space" | "down" | "up"
                    ) {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.toggle_host_picker(window, cx);
                    }
                }))
                .on_click(cx.listener(|this, event, window, cx| {
                    cx.stop_propagation();
                    if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                        return;
                    }
                    this.toggle_host_picker(window, cx);
                }))
                .child(
                    svg()
                        .flex_none()
                        .path(icon)
                        .size(rems(11.5 / 16.))
                        .text_color(icon_color),
                )
                .child(
                    div()
                        .debug_selector(|| "LAUNCHER_HOST_CHIP_LABEL".into())
                        .min_w(px(0.))
                        .flex_shrink(1.)
                        .truncate()
                        .text_size(rems(11.5 / 16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(name),
                )
                .child(
                    div()
                        .flex_none()
                        .size(rems(5. / 16.))
                        .rounded_full()
                        .bg(dot_color),
                )
                .child(
                    svg()
                        .flex_none()
                        .path("chevron-down.svg")
                        .size(rems(10. / 16.))
                        .text_color(chevron_color),
                )
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, _, _| {
                            anchor.set(bounds);
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_host_picker(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let picker = self.host_picker.as_ref()?;
        if !self.shows_host_picker(cx) {
            return None;
        }
        let filtered = self.filtered_host_options(&picker.query, cx);
        let highlighted = picker.highlighted.min(filtered.len().saturating_sub(1));
        let remaining = filtered.len().saturating_sub(HOST_PICKER_VISIBLE_ROWS);

        let filter_row = picker.filter_field.as_ref().map(|field| {
            div()
                .debug_selector(|| "LAUNCHER_HOST_FILTER".into())
                .w_full()
                .h(rems(28. / 16.))
                .px(rems(8. / 16.))
                .flex()
                .items_center()
                .gap(rems(6. / 16.))
                .rounded(rems(6. / 16.))
                .border_1()
                .border_color(theme::accent())
                .bg(theme::bg())
                .child(
                    svg()
                        .flex_none()
                        .path("search.svg")
                        .size(rems(12. / 16.))
                        .text_color(theme::muted()),
                )
                .child(div().flex_1().min_w(px(0.)).child(field.clone()))
        });

        let rows: Vec<AnyElement> = if filtered.is_empty() {
            vec![div()
                .px_2()
                .py_3()
                .text_center()
                .text_size(theme::text_meta())
                .text_color(theme::faint())
                .child(crate::i18n::text("launcher.no_matching_computers"))
                .into_any_element()]
        } else {
            filtered
                .iter()
                .enumerate()
                .map(|(index, option)| {
                    let key = option.key.clone();
                    let collapse_key = key.collapse_key();
                    let is_highlighted = index == highlighted;
                    let dot_color = dot_color_for_quality(option.quality);
                    div()
                        .id(SharedString::from(format!(
                            "launcher-host-option-{collapse_key}"
                        )))
                        .debug_selector(move || format!("LAUNCHER_HOST_OPTION:{collapse_key}"))
                        .w_full()
                        .px(rems(8. / 16.))
                        .py(rems(5. / 16.))
                        .rounded(rems(6. / 16.))
                        .flex()
                        .items_center()
                        .gap(rems(8. / 16.))
                        .cursor_pointer()
                        .when(is_highlighted, |el| el.bg(theme::surface_selected()))
                        .hover(|el| el.bg(theme::surface_selected()))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.pick_host(key.clone(), window, cx);
                        }))
                        .child(
                            svg()
                                .flex_none()
                                .path(option.icon)
                                .size(rems(12. / 16.))
                                .text_color(if option.current {
                                    theme::text()
                                } else {
                                    theme::muted()
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(rems(1. / 16.))
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .flex()
                                        .items_center()
                                        .gap(rems(5. / 16.))
                                        .child(
                                            div()
                                                .min_w(px(0.))
                                                .flex_shrink(1.)
                                                .truncate()
                                                .text_size(rems(11.5 / 16.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme::text())
                                                .child(option.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .size(rems(5. / 16.))
                                                .rounded_full()
                                                .bg(dot_color),
                                        ),
                                )
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_size(theme::text_caption())
                                        .text_color(theme::faint())
                                        .child(option.detail.clone()),
                                ),
                        )
                        .children(option.current.then(|| {
                            svg()
                                .flex_none()
                                .path("check.svg")
                                .size(rems(12. / 16.))
                                .text_color(theme::accent())
                        }))
                        .into_any_element()
                })
                .collect()
        };

        let content = div()
            .id("launcher-host-picker")
            .debug_selector(|| "LAUNCHER_HOST_PICKER".into())
            .when(picker.filter_field.is_none(), |el| {
                el.track_focus(&picker.list_focus).on_key_down(cx.listener(
                    |this, event: &KeyDownEvent, window, cx| {
                        if this.on_host_picker_key(event, window, cx) {
                            cx.stop_propagation();
                            window.prevent_default();
                        }
                    },
                ))
            })
            .w_full()
            .p(rems(6. / 16.))
            .rounded(rems(8. / 16.))
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::panel())
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(rems(4. / 16.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(filter_row)
            .child(
                div()
                    .id("launcher-host-picker-list")
                    .max_h(rems(220. / 16.))
                    .overflow_y_scroll()
                    .track_scroll(&picker.scroll)
                    .flex()
                    .flex_col()
                    .gap(rems(2. / 16.))
                    .children(rows),
            )
            .child(div().h(px(1.)).bg(theme::chrome_border()))
            .child(
                div()
                    .px(rems(8. / 16.))
                    .py(rems(3. / 16.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(theme::text_caption())
                            .text_color(theme::faint())
                            .child(crate::i18n::text("launcher.host_picker_hint")),
                    )
                    .children((remaining > 0).then(|| {
                        div()
                            .debug_selector(|| "LAUNCHER_HOST_PICKER_MORE".into())
                            .flex_none()
                            .text_size(theme::text_caption())
                            .text_color(theme::faint())
                            .child(crate::i18n::tf(
                                "launcher.host_picker_more",
                                &[("count", remaining.to_string())],
                            ))
                    })),
            )
            .into_any_element();

        let owner = cx.entity();
        let width = rems(HOST_PICKER_WIDTH / 16.).to_pixels(window.rem_size());
        Some(popup_layer_right_aligned(
            self.host_anchor.get(),
            window,
            width,
            content,
            Rc::new(move |window, cx| {
                owner.update(cx, |this, cx| this.close_host_picker(window, cx));
            }),
        ))
    }
}

impl NativeRoot {
    pub(crate) fn switch_all_hosts_launcher_host(
        &mut self,
        host: AllHostsKey,
        step: Step,
        goal_draft: String,
        origin: Option<LauncherOrigin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current_target = self.front_page_client(cx).target;
        if self.create_modal_open()
            || self
                .launchers
                .start_pending(&current_target, self.front_page_layout(), cx)
            || self.launchers.host_page_start_pending(&host, cx)
        {
            return;
        }

        let collapse_key = host.collapse_key();
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.update_app_settings(cx, true, |settings| {
                settings.sidebar_collapsed_hosts.remove(&collapse_key)
            });
        });

        let preserved_origin = origin.or_else(|| {
            if self.launcher_page_visible() {
                let target = self.front_page_client(cx).target;
                self.launchers.page_origin(&target, true, cx)
            } else if self.remote_client.is_active() {
                Some(LauncherOrigin::Remote {
                    computer_id: self.remote_client.computer_id().map(str::to_owned),
                    item: self.remote_client.active_item().cloned(),
                })
            } else {
                Some(LauncherOrigin::Local {
                    route: self.route.clone(),
                    tab: self.tabs.active_tab_id().map(str::to_owned),
                })
            }
        });

        match host {
            AllHostsKey::Local => {
                if self.remote_client.is_active() {
                    self.return_to_this_computer_inner(true, window, cx);
                }
                self.setup.open = false;
                self.set_route(AppRoute::Launcher, cx);
            }
            AllHostsKey::Remote(computer_id) => {
                let Some(computer) = self
                    .app_store
                    .read(cx)
                    .remote_clients
                    .read(cx)
                    .computers
                    .iter()
                    .find(|c| c.id == computer_id)
                    .cloned()
                else {
                    return;
                };
                if self.remote_client.computer_id() != Some(computer_id.as_str()) {
                    self.visit_computer_inner(
                        computer,
                        Some(RemoteItem::Launcher),
                        true,
                        window,
                        cx,
                    );
                }
                self.select_remote_item(RemoteItem::Launcher, cx);
            }
        }

        let target = self.front_page_client(cx).target;
        self.launchers.reset_page(&target, cx);
        self.front_page_sidebar()
            .update(cx, |sidebar, cx| sidebar.set_active_project(None, cx));

        let next_step = match step {
            Step::Start => Step::Start,
            Step::Roles(_) => Step::Roles(None),
            Step::Crews => Step::Crews,
            Step::Goal(Some(_)) => Step::Crews,
            Step::Goal(None) => Step::Goal(None),
        };

        let launcher = self.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, cx| {
            if !goal_draft.is_empty() {
                launcher
                    .goal
                    .update(cx, |field, cx| field.reset(goal_draft, cx));
            }
            launcher.open_on_page(preserved_origin, None, false, next_step, window, cx);
            launcher.enforce_step_support(Some(window), cx);
        });
        self.sync_remote_all_hosts_chrome(cx);
        self.sidebar.update(cx, |_, cx| cx.notify());
        cx.notify();
    }
}
