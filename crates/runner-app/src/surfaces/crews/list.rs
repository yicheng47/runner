use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{div, px, rems, AnyElement, Context, FontWeight, SharedString, Window};
use runner_app::ui::{
    Button, ButtonSize, ButtonVariant, ContextMenu, MenuItem as UiMenuItem, RoleAvatar,
};
use runner_core::protocol::crew::CrewListItem;

use super::logic::crew_picture;
use super::*;
use crate::list_controls::LIST_QUERY_DEBOUNCE_MS;
use crate::surfaces::profile_page::{breadcrumb, page_container, ClickHandler};
use crate::surfaces::roles::logic::runtime_display_name;
use crate::surfaces::*;
use crate::*;

impl NativeRoot {
    pub(crate) fn open_crew_editor(
        &mut self,
        crew_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active() {
            return;
        }
        let editor = &mut self.crew_surfaces.editor;
        editor.conventions_expanded = false;
        editor.missions_expanded = false;
        editor.popup = None;
        self.enter_entity_route(AppRoute::CrewEditor(crew_id.clone()), window, cx);
        self.load_crew_editor(crew_id, cx);
    }

    pub(crate) fn set_crew_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.remote_client.is_active() {
            let list = &mut self.crew_page_surfaces_mut().list;
            let update = list.set_query(query);
            list.apply_debounced_query(update.generation);
            self.crew_page_surfaces()
                .scroll
                .set_offset(gpui::point(px(0.), px(0.)));
            self.load_crew_page(cx);
            return;
        }
        self.set_local_crew_query(query, cx);
    }

    pub(super) fn set_local_crew_query(&mut self, query: String, cx: &mut Context<Self>) {
        let update = self.crew_surfaces.list.set_query(query);
        if update.load_now {
            self.crew_surfaces
                .scroll
                .set_offset(gpui::point(px(0.), px(0.)));
            self.load_local_crew_page(cx);
        }
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(LIST_QUERY_DEBOUNCE_MS))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this
                    .crew_surfaces
                    .list
                    .apply_debounced_query(update.generation)
                {
                    this.crew_surfaces
                        .scroll
                        .set_offset(gpui::point(px(0.), px(0.)));
                    this.load_local_crew_page(cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn crew_page_surfaces(&self) -> &CrewSurfaces {
        self.remote_client
            .crew_surfaces()
            .unwrap_or(&self.crew_surfaces)
    }

    pub(crate) fn crew_page_surfaces_mut(&mut self) -> &mut CrewSurfaces {
        self.remote_client
            .crew_surfaces_mut()
            .unwrap_or(&mut self.crew_surfaces)
    }

    pub(crate) fn load_crew_page(&mut self, cx: &mut Context<Self>) {
        if self.remote_client.is_active() {
            self.remote_client.load_crew_page(cx);
            return;
        }
        self.load_local_crew_page(cx);
    }

    pub(crate) fn load_more_crews(&mut self, cx: &mut Context<Self>) {
        if self.remote_client.is_active() {
            self.remote_client.load_more_remote_crews(cx);
            return;
        }
        let Some(request) = self.crew_surfaces.list.begin_load_more() else {
            return;
        };
        self.spawn_local_crew_page_load(request, cx);
    }

    pub(crate) fn load_local_crew_page(&mut self, cx: &mut Context<Self>) {
        let request = self.crew_surfaces.list.begin_load_first_page();
        self.spawn_local_crew_page_load(request, cx);
    }

    fn spawn_local_crew_page_load(
        &mut self,
        request: crate::list_controls::ListRequest,
        cx: &mut Context<Self>,
    ) {
        let request_id = request.request_id;
        let page_number = request.page;
        let core = self.core(cx).clone();
        let task = cx.background_spawn(async move {
            core.crew_list(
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
                        this.crew_surfaces.list.apply_page(
                            request_id,
                            page_number,
                            runner_core::protocol::ListPage {
                                items: page.items.into_iter().map(CrewListRow::Local).collect(),
                                total_count: page.total_count,
                                filtered_count: page.filtered_count,
                            },
                        );
                    }
                    Err(error) => {
                        this.crew_surfaces.list.apply_error(request_id, error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn render_crew_surface(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.route {
            AppRoute::NewCrew | AppRoute::CrewEditor(_) => self.render_crew_editor(window, cx),
            _ => div().into_any_element(),
        }
    }

    pub(crate) fn render_remote_crew_detail(
        &mut self,
        crew_id: &str,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let catalog = self.remote_client.remote_catalog().cloned();
        let crew = catalog
            .as_ref()
            .and_then(|c| c.crews.iter().find(|crew| crew.id == crew_id))
            .cloned();
        let can_start = self
            .front_page_client(cx)
            .supports(&["catalog", "startMission"]);
        let back_root = cx.entity();
        let on_back: ClickHandler = Rc::new(move |window, cx| {
            back_root.update(cx, |this, cx| {
                this.switch_to_sidebar_team_view(
                    crate::app_settings::SidebarSelection::Crews,
                    window,
                    cx,
                )
            });
        });
        let title = crew
            .as_ref()
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "…".into());
        let body = if let (Some(catalog), Some(crew)) = (catalog, crew) {
            let handles: Vec<SharedString> = crew
                .slots
                .iter()
                .map(|slot| slot.handle.clone().into())
                .collect();
            let startable = can_start && !crew.slots.is_empty();
            let start_id = crew.id.clone();
            let start_root = cx.entity();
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
                                .child(crew_picture(&handles, 40.))
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap(rems(2. / 16.))
                                        .child(
                                            div()
                                                .text_size(theme::text_display())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme::text())
                                                .child(crew.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(theme::text_ui())
                                                .text_color(theme::muted())
                                                .child(crate::i18n::text("client.crews_read_only")),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(self.remote_client.render_library_refresh(cx))
                                .children(startable.then(|| {
                                    div()
                                        .when(cfg!(test), |el| {
                                            el.debug_selector(|| "REMOTE_CREW_START".into())
                                        })
                                        .child(
                                            Button::new(
                                                "remote-crew-start-mission",
                                                crate::i18n::text("ui.start_mission"),
                                            )
                                            .variant(ButtonVariant::Primary)
                                            .size(ButtonSize::Sm)
                                            .icon("play.svg")
                                            .on_press(
                                                move |window, cx| {
                                                    let id = start_id.clone();
                                                    start_root.update(cx, |this, cx| {
                                                        this.start_crew_mission(id, window, cx);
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
                        .children(crew.slots.iter().enumerate().map(|(index, slot)| {
                            let role = catalog.roles.iter().find(|r| r.id == slot.role);
                            let meta = role
                                .map(|r| {
                                    let mut parts = vec![
                                        format!("@{}", r.handle),
                                        runtime_display_name(&r.runtime).to_owned(),
                                    ];
                                    if let Some(model) =
                                        r.model.as_deref().filter(|m| !m.trim().is_empty())
                                    {
                                        parts.push(model.to_owned());
                                    }
                                    if let Some(effort) =
                                        r.effort.as_deref().filter(|e| !e.trim().is_empty())
                                    {
                                        parts.push(effort.to_owned());
                                    }
                                    parts.join(" · ")
                                })
                                .unwrap_or_default();
                            div()
                                .px_4()
                                .py_3()
                                .when(index > 0, |row| {
                                    row.border_t_1().border_color(theme::border())
                                })
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(RoleAvatar::new(slot.handle.clone(), 26.))
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap(rems(2. / 16.))
                                        .child(
                                            div()
                                                .font_family(theme::UI_MONOSPACE_FONT)
                                                .text_size(theme::text_body())
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme::text())
                                                .child(format!("@{}", slot.handle)),
                                        )
                                        .children((!meta.is_empty()).then(|| {
                                            div()
                                                .text_size(theme::text_meta())
                                                .text_color(theme::faint())
                                                .child(meta)
                                        })),
                                )
                        })),
                )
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
                        .child(crate::i18n::text("client.crews_read_only")),
                )
                .child(
                    div()
                        .text_size(theme::text_title())
                        .text_color(theme::muted())
                        .child(crate::i18n::text(
                            if self.crew_page_surfaces().list.loading {
                                "ui.loading"
                            } else {
                                "ui.crew_not_found"
                            },
                        )),
                )
                .into_any_element()
        };

        div()
            .id("remote-crew-detail-scroll")
            .when(cfg!(test), |el| {
                el.debug_selector(|| "REMOTE_CREW_DETAIL".into())
            })
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(
                page_container()
                    .child(breadcrumb(
                        "remote-crew-back",
                        crate::i18n::text("ui.crews"),
                        on_back,
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text())
                            .child(title),
                    ))
                    .child(body),
            )
            .into_any_element()
    }

    pub(crate) fn start_crew_mission(
        &mut self,
        crew_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_mission_launcher(
            Some(crew_id),
            runner_core::protocol::project::ProjectScope::or_root(self.active_project_id(cx)),
            window,
            cx,
        );
    }

    pub(crate) fn open_crew_sidebar_menu(
        &mut self,
        item: CrewListItem,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let startable = !item.members.is_empty();
        let actions = [
            CrewMenuAction::StartMission(item.crew.id.clone()),
            CrewMenuAction::Export {
                id: item.crew.id.clone(),
            },
            CrewMenuAction::Delete {
                id: item.crew.id,
                name: item.crew.name,
            },
        ];
        let items = vec![
            UiMenuItem::new(crate::i18n::message("ui.start_mission"))
                .icon("play.svg")
                .disabled(!startable),
            UiMenuItem::new(crate::i18n::message("sidebar_team.export_template"))
                .icon("upload.svg"),
            UiMenuItem::new(crate::i18n::message("ui.delete_crew"))
                .icon("trash.svg")
                .separator_before(true)
                .destructive(true),
        ];
        let root = cx.entity();
        let dismiss_root = root.clone();
        let return_focus = window.focused(cx);
        let menu = cx.new(move |menu_cx| {
            let action_root = root;
            ContextMenu::new(
                "crew-context-menu",
                menu_cx.focus_handle(),
                position,
                items,
                Rc::new(move |index, window, cx| {
                    if let Some(action) = actions.get(index).cloned() {
                        action_root.update(cx, |this, cx| {
                            this.handle_crew_menu_action(action, window, cx)
                        });
                    }
                }),
                Rc::new(move |_, cx| {
                    dismiss_root.update(cx, |this, cx| {
                        this.crew_surfaces.context_menu = None;
                        cx.notify();
                    });
                }),
            )
            .return_focus(return_focus)
        });
        let focus = menu.read(cx).focus_handle();
        self.crew_surfaces.context_menu = Some(menu);
        focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn open_crew_detail_menu(
        &mut self,
        id: String,
        name: String,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let actions = [
            CrewMenuAction::Export { id: id.clone() },
            CrewMenuAction::Delete { id, name },
        ];
        let items = vec![
            UiMenuItem::new(crate::i18n::message("template.export_action")).icon("upload.svg"),
            UiMenuItem::new(crate::i18n::message("template.delete_crew"))
                .icon("trash.svg")
                .separator_before(true)
                .destructive(true),
        ];
        let root = cx.entity();
        let dismiss_root = root.clone();
        let return_focus = window.focused(cx);
        let menu = cx.new(move |menu_cx| {
            let action_root = root;
            ContextMenu::new(
                "crew-detail-menu",
                menu_cx.focus_handle(),
                position,
                items,
                Rc::new(move |index, window, cx| {
                    if let Some(action) = actions.get(index).cloned() {
                        action_root.update(cx, |this, cx| {
                            this.handle_crew_menu_action(action, window, cx)
                        });
                    }
                }),
                Rc::new(move |_, cx| {
                    dismiss_root.update(cx, |this, cx| {
                        this.crew_surfaces.context_menu = None;
                        cx.notify();
                    });
                }),
            )
            .return_focus(return_focus)
        });
        let focus = menu.read(cx).focus_handle();
        self.crew_surfaces.context_menu = Some(menu);
        focus.focus(window, cx);
        cx.notify();
    }

    fn handle_crew_menu_action(
        &mut self,
        action: CrewMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            CrewMenuAction::StartMission(id) => self.start_crew_mission(id, window, cx),
            CrewMenuAction::Export { id } => self.export_crew_template(id, window, cx),
            CrewMenuAction::Delete { id, name } => {
                self.crew_surfaces.delete_confirm = Some(CrewDeleteConfirm { id, name });
                cx.notify();
            }
        }
    }
}

impl CrewSurfaces {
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
            .crews
            .iter()
            .filter(|crew| {
                query.is_empty()
                    || crew.name.to_lowercase().contains(&query)
                    || crew.slots.iter().any(|slot| {
                        slot.handle.to_lowercase().contains(&query)
                            || catalog
                                .roles
                                .iter()
                                .find(|role| role.id == slot.role)
                                .is_some_and(|role| role.handle.to_lowercase().contains(&query))
                    })
            })
            .map(|crew| CrewListRow::Remote { crew: crew.clone() })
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
                total_count: catalog.crews.len() as i64,
                filtered_count,
            },
        )
    }
}

#[cfg(test)]
mod project_tests {
    use crate::surfaces::start_chat::{
        tests::{modal_harness, project_fixture},
        ChatMode,
    };
    use runner_core::protocol::project::ProjectScope;

    #[test]
    fn crew_page_start_uses_the_active_project_or_recents() {
        let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
        let projects = project_fixture(&mut harness);
        for chosen in [Some(projects[0].id.clone()), None] {
            harness.act(|root, window, cx| {
                root.start_chat_modal = None;
                root.set_route(crate::surfaces::AppRoute::Chat, cx);
                root.front_page_sidebar().update(cx, |sidebar, cx| {
                    sidebar.test_set_active_project(chosen.clone(), cx)
                });
                root.start_crew_mission("crew".into(), window, cx);
                assert_eq!(root.route, crate::surfaces::AppRoute::Launcher);
                assert_eq!(
                    ProjectScope::or_root(root.active_project_id(cx)),
                    ProjectScope::or_root(chosen)
                );
                assert!(root.tabs.tabs().is_empty());
                assert!(root.launchers.any_mission_open(cx));
            });
        }
    }
}
