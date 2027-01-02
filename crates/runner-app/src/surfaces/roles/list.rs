use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{div, px, rems, AnyElement, Context, FontWeight, Window};
use runner_app::ui::{Button, ButtonSize, ButtonVariant, RoleAvatar};

use super::logic::runtime_display_name;
use super::*;
use crate::list_controls::LIST_QUERY_DEBOUNCE_MS;
use crate::surfaces::profile_page::{breadcrumb, page_container, ClickHandler};
use crate::surfaces::*;
use crate::*;

impl NativeRoot {
    pub(crate) fn open_role_detail(
        &mut self,
        handle: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active() {
            return;
        }
        self.role_surfaces.prompt_expanded = false;
        self.enter_entity_route(AppRoute::RoleDetail(handle.clone()), window, cx);
        self.load_role_detail(handle, cx);
    }

    pub(crate) fn enter_entity_route(
        &mut self,
        route: AppRoute,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_sidebar_transients(cx);
        self.role_surfaces.context_menu = None;
        self.crew_surfaces.context_menu = None;
        self.set_route(route, cx);
        window.focus(&self.root_focus, cx);
        cx.notify();
    }

    pub(crate) fn set_role_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.remote_client.is_active() {
            let list = &mut self.role_page_surfaces_mut().list;
            let update = list.set_query(query);
            list.apply_debounced_query(update.generation);
            self.role_page_surfaces()
                .scroll
                .set_offset(gpui::point(px(0.), px(0.)));
            self.load_role_page(cx);
            return;
        }
        self.set_local_role_query(query, cx);
    }

    pub(super) fn set_local_role_query(&mut self, query: String, cx: &mut Context<Self>) {
        let update = self.role_surfaces.list.set_query(query);
        if update.load_now {
            self.role_surfaces
                .scroll
                .set_offset(gpui::point(px(0.), px(0.)));
            self.load_local_role_page(cx);
        }
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(LIST_QUERY_DEBOUNCE_MS))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this
                    .role_surfaces
                    .list
                    .apply_debounced_query(update.generation)
                {
                    this.role_surfaces
                        .scroll
                        .set_offset(gpui::point(px(0.), px(0.)));
                    this.load_local_role_page(cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn role_page_surfaces(&self) -> &RoleSurfaces {
        self.remote_client
            .role_surfaces()
            .unwrap_or(&self.role_surfaces)
    }

    pub(crate) fn role_page_surfaces_mut(&mut self) -> &mut RoleSurfaces {
        self.remote_client
            .role_surfaces_mut()
            .unwrap_or(&mut self.role_surfaces)
    }

    pub(crate) fn load_role_page(&mut self, cx: &mut Context<Self>) {
        if self.remote_client.is_active() {
            self.remote_client.load_role_page(cx);
            return;
        }
        self.load_local_role_page(cx);
    }

    pub(crate) fn load_more_roles(&mut self, cx: &mut Context<Self>) {
        if self.remote_client.is_active() {
            self.remote_client.load_more_remote_roles(cx);
            return;
        }
        let Some(request) = self.role_surfaces.list.begin_load_more() else {
            return;
        };
        self.spawn_local_role_page_load(request, cx);
    }

    pub(crate) fn load_local_role_page(&mut self, cx: &mut Context<Self>) {
        let request = self.role_surfaces.list.begin_load_first_page();
        self.spawn_local_role_page_load(request, cx);
    }

    fn spawn_local_role_page_load(
        &mut self,
        request: crate::list_controls::ListRequest,
        cx: &mut Context<Self>,
    ) {
        let request_id = request.request_id;
        let page_number = request.page;
        let core = self.core(cx).clone();
        let task = cx.background_spawn(async move {
            core.role_list_with_activity(
                request.page as i64,
                request.page_size as i64,
                &request.query,
            )
            .map_err(|error| error.to_string())
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |this, cx| {
                match result {
                    Ok(page) => {
                        this.role_surfaces.list.apply_page(
                            request_id,
                            page_number,
                            runner_core::protocol::ListPage {
                                items: page
                                    .items
                                    .into_iter()
                                    .map(|item| RoleListRow::Local(Box::new(item)))
                                    .collect(),
                                total_count: page.total_count,
                                filtered_count: page.filtered_count,
                            },
                        );
                    }
                    Err(error) => {
                        this.role_surfaces.list.apply_error(request_id, error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn load_role_detail(&mut self, handle: String, cx: &mut Context<Self>) {
        if self.role_surfaces.detail.handle == handle {
            let detail = &mut self.role_surfaces.detail;
            detail.loading = !detail.loaded;
            detail.error = None;
        } else {
            self.role_surfaces.detail = RoleDetailState {
                handle: handle.clone(),
                loading: true,
                ..Default::default()
            };
        }
        let core = self.core(cx).clone();
        let task = cx.background_spawn(async move {
            let requested = handle.clone();
            let result = (|| {
                let role = core.role_get_by_handle(&handle)?;
                let activity = core.role_activity(&role.id)?;
                let crews = core.role_crews_list(&role.id)?;
                Ok::<_, runner_core::protocol::ClientError>((role, activity, crews))
            })();
            result
                .map(|(role, activity, crews)| (requested.clone(), role, activity, crews))
                .map_err(|error| (requested, error.to_string()))
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |this, cx| {
                match result {
                    Ok((handle, role, activity, crews))
                        if matches!(
                            &this.route,
                            AppRoute::RoleDetail(active) if active == &handle
                        ) =>
                    {
                        this.role_surfaces.detail = RoleDetailState {
                            handle,
                            role: Some(role),
                            activity: Some(activity),
                            crews,
                            loaded: true,
                            loading: false,
                            error: None,
                        };
                    }
                    Ok(_) => {}
                    Err((handle, error))
                        if matches!(
                            &this.route,
                            AppRoute::RoleDetail(active) if active == &handle
                        ) =>
                    {
                        let detail = &mut this.role_surfaces.detail;
                        detail.loading = false;
                        if error.to_lowercase().contains("not found") {
                            detail.loaded = true;
                            detail.role = None;
                            detail.activity = None;
                            detail.crews.clear();
                        }
                        detail.error = Some(error);
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn render_entity_surface(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let route = if self.route == AppRoute::Settings {
            self.navigation.settings_return_route.clone()
        } else {
            self.route.clone()
        };
        if self.route == AppRoute::Settings || !matches!(route, AppRoute::Chat | AppRoute::Launcher)
        {
            self.peer_files.deactivate_except(None, None, cx);
            self.sync_window_badge_consumers(window, cx);
        }
        match route {
            AppRoute::Chat | AppRoute::Launcher => self.render_active_tab(window, cx),
            AppRoute::NewRole | AppRoute::RoleDetail(_) => self.render_role_detail(window, cx),
            AppRoute::NewCrew | AppRoute::CrewEditor(_) => self.render_crew_surface(window, cx),
            AppRoute::Mission(_) => self.mission_workspace.clone().into_any_element(),
            AppRoute::ArchivedChat => self.render_archived_chat(window, cx),
            AppRoute::Settings => self.render_active_tab(window, cx),
        }
    }

    pub(crate) fn render_remote_role_detail(
        &mut self,
        role_id: &str,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let catalog = self.remote_client.remote_catalog().cloned();
        let role = catalog
            .as_ref()
            .and_then(|c| c.roles.iter().find(|role| role.id == role_id))
            .cloned();
        let can_start = self
            .front_page_client(cx)
            .supports(&["catalog", "startChat"]);
        let pending = self.role_page_surfaces().chat_pending.as_deref() == Some(role_id);
        let back_root = cx.entity();
        let on_back: ClickHandler = Rc::new(move |window, cx| {
            back_root.update(cx, |this, cx| {
                this.switch_to_sidebar_team_view(
                    crate::app_settings::SidebarSelection::Roles,
                    window,
                    cx,
                )
            });
        });
        let crumb = role
            .as_ref()
            .map(|r| format!("@{}", r.handle))
            .unwrap_or_else(|| "…".into());

        let body = if let (Some(catalog), Some(role)) = (catalog, role) {
            let start_id = role.id.clone();
            let start_root = cx.entity();
            let crews: Vec<_> = catalog
                .crews
                .iter()
                .filter(|crew| crew.slots.iter().any(|slot| slot.role == role.id))
                .collect();
            let mut setup_rows: Vec<(&'static str, String)> = vec![(
                crate::i18n::text("ui.runtime"),
                runtime_display_name(&role.runtime).to_owned(),
            )];
            if let Some(model) = role.model.as_deref().filter(|m| !m.trim().is_empty()) {
                setup_rows.push((crate::i18n::text("ui.model"), model.to_owned()));
            }
            if let Some(effort) = role.effort.as_deref().filter(|e| !e.trim().is_empty()) {
                setup_rows.push((crate::i18n::text("ui.effort"), effort.to_owned()));
            }
            if let Some(speed) = role.speed.as_deref().filter(|s| !s.trim().is_empty()) {
                setup_rows.push((crate::i18n::text("ui.speed"), speed.to_owned()));
            }
            div()
                .flex()
                .flex_col()
                .gap_5()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .min_w(px(0.))
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(RoleAvatar::new(role.handle.clone(), 40.))
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap(rems(2. / 16.))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_size(theme::text_display())
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme::text())
                                                        .child(if role.name.trim().is_empty() {
                                                            role.handle.clone()
                                                        } else {
                                                            role.name.clone()
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(theme::UI_MONOSPACE_FONT)
                                                        .text_size(theme::text_ui())
                                                        .text_color(theme::faint())
                                                        .child(format!("@{}", role.handle)),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(theme::text_ui())
                                                .text_color(theme::muted())
                                                .child(crate::i18n::text("client.roles_read_only")),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(self.remote_client.render_library_refresh(cx))
                                .children(can_start.then(|| {
                                    div()
                                        .when(cfg!(test), |el| {
                                            el.debug_selector(|| "REMOTE_ROLE_CHAT".into())
                                        })
                                        .child(
                                            Button::new(
                                                "remote-role-start-chat",
                                                crate::i18n::text("ui.chat"),
                                            )
                                            .variant(ButtonVariant::Primary)
                                            .size(ButtonSize::Sm)
                                            .disabled(pending)
                                            .on_press(
                                                move |window, cx| {
                                                    let id = start_id.clone();
                                                    start_root.update(cx, |this, cx| {
                                                        this.open_remote_role_chat(id, window, cx);
                                                    });
                                                },
                                            ),
                                        )
                                })),
                        ),
                )
                .child(
                    div()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::panel())
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .children(setup_rows.into_iter().enumerate().map(|(index, (k, v))| {
                            div()
                                .px_4()
                                .py_3()
                                .when(index > 0, |row| {
                                    row.border_t_1().border_color(theme::border())
                                })
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .text_size(theme::text_ui())
                                        .text_color(theme::muted())
                                        .child(k),
                                )
                                .child(
                                    div()
                                        .text_size(theme::text_ui())
                                        .text_color(theme::text())
                                        .child(v),
                                )
                        })),
                )
                .children((!crews.is_empty()).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_size(theme::text_title())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text())
                                .child(crate::i18n::text("ui.crews")),
                        )
                        .child(
                            div()
                                .rounded_lg()
                                .border_1()
                                .border_color(theme::border())
                                .bg(theme::panel())
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .children(crews.into_iter().enumerate().map(|(index, crew)| {
                                    let crew_id = crew.id.clone();
                                    let crew_root = cx.entity();
                                    div()
                                        .id(gpui::SharedString::from(format!(
                                            "remote-role-crew-{}",
                                            crew.id
                                        )))
                                        .px_4()
                                        .py_3()
                                        .when(index > 0, |row| {
                                            row.border_t_1().border_color(theme::border())
                                        })
                                        .cursor_pointer()
                                        .hover(|row| {
                                            row.bg(theme::with_alpha(
                                                theme::surface_selected(),
                                                0.6,
                                            ))
                                        })
                                        .text_size(theme::text_ui())
                                        .text_color(theme::text())
                                        .on_click(move |_, window, cx| {
                                            let id = crew_id.clone();
                                            crew_root.update(cx, |this, cx| {
                                                this.open_remote_crew_detail(id, window, cx);
                                            });
                                        })
                                        .child(crew.name.clone())
                                })),
                        )
                }))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .text_size(theme::text_ui())
                        .text_color(theme::muted())
                        .child(crate::i18n::text("client.roles_read_only")),
                )
                .child(
                    div()
                        .text_size(theme::text_title())
                        .text_color(theme::muted())
                        .child(crate::i18n::text(
                            if self.role_page_surfaces().list.loading {
                                "ui.loading"
                            } else {
                                "client.role_unavailable"
                            },
                        )),
                )
                .into_any_element()
        };

        div()
            .id("remote-role-detail-scroll")
            .when(cfg!(test), |el| {
                el.debug_selector(|| "REMOTE_ROLE_DETAIL".into())
            })
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(
                page_container()
                    .child(breadcrumb(
                        "remote-role-back",
                        crate::i18n::text("ui.roles"),
                        on_back,
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .font_family(theme::UI_MONOSPACE_FONT)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text())
                            .child(crumb),
                    ))
                    .child(body),
            )
            .into_any_element()
    }
}

impl RoleSurfaces {
    pub(crate) fn load_remote_page(
        &mut self,
        catalog: &runner_core::companion::Catalog,
        _target: &crate::surfaces::front_page::FrontPageTarget,
        _window_epoch: u64,
        load_more: bool,
    ) -> bool {
        let request = if load_more {
            let Some(request) = self.list.begin_load_more() else {
                return false;
            };
            request
        } else {
            self.list.begin_load_first_page()
        };
        let query = request.query.trim().to_lowercase();
        let rows = catalog
            .roles
            .iter()
            .filter(|role| {
                query.is_empty()
                    || role.name.to_lowercase().contains(&query)
                    || role.handle.to_lowercase().contains(&query)
            })
            .map(|role| RoleListRow::Remote { role: role.clone() })
            .collect::<Vec<_>>();
        let filtered_count = rows.len() as i64;
        let items = rows
            .into_iter()
            .skip((request.page - 1) * request.page_size)
            .take(request.page_size)
            .collect();
        self.list.apply_page(
            request.request_id,
            request.page,
            runner_core::protocol::ListPage {
                items,
                total_count: catalog.roles.len() as i64,
                filtered_count,
            },
        )
    }
}
