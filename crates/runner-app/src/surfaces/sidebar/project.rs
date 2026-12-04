use super::*;
use crate::surfaces::*;
use crate::*;
use runner_app::ui::{ButtonVariant, ConfirmDialog};

fn project_delete_body(tabs: usize, missions: usize) -> String {
    let items = match (tabs, missions) {
        (t, 0) => crate::i18n::tn("projects.count_tabs", t),
        (0, m) => crate::i18n::tn("projects.count_missions", m),
        (t, m) => crate::i18n::tf(
            "projects.count_tabs_and_missions",
            &[
                ("tabs", crate::i18n::tn("projects.count_tabs", t)),
                ("missions", crate::i18n::tn("projects.count_missions", m)),
            ],
        ),
    };
    crate::i18n::tf("projects.delete_body", &[("items", items)])
}

impl NativeRoot {
    pub(crate) fn open_new_project_inline(
        &mut self,
        from_palette: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.front_page_sidebar().read(cx).can_create_project() {
            return;
        }
        if self.settings(cx).sidebar_collapsed {
            self.update_app_settings(cx, true, |settings| {
                if !settings.sidebar_collapsed {
                    return false;
                }
                settings.sidebar_collapsed = false;
                true
            });
        }
        let sidebar = self.front_page_sidebar();
        sidebar.update(cx, |sidebar, sidebar_cx| {
            sidebar.start_create_project(from_palette, window, sidebar_cx);
        });
        cx.notify();
    }

    pub(crate) fn open_delete_project_confirm(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_delete_confirm = Some(crate::surfaces::root::ProjectDeleteConfirm::new(
            project_id, window, cx,
        ));
        cx.notify();
    }

    pub(crate) fn delete_empty_project(&mut self, project_id: String, cx: &mut Context<Self>) {
        let client = self.front_page_client(cx);
        if !client.supports(&["deleteProject"]) {
            return;
        }
        let remote_target = client.is_remote();
        if remote_target && !client.supports(&["keepProjectMembers"]) {
            return;
        }
        if remote_target {
            let deleting_id = project_id.clone();
            self.remote_client.remote_action(
                format!("deleteProject:{deleting_id}"),
                &["deleteProject", "keepProjectMembers"],
                move |client| {
                    client.delete_project(project_id, false, true)?;
                    Ok(Default::default())
                },
                cx,
            );
            self.remote_client.refresh_remote_catalog(cx);
            return;
        }
        let deleting_project_id = project_id.clone();
        let operation = move || client.delete_project(project_id, false, true);
        cx.spawn(async move |weak, cx| {
            let result = operation();
            let _ = weak.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.error = Some(error.to_string().into());
                } else {
                    this.sidebar.update(cx, |sidebar, sidebar_cx| {
                        if sidebar.active_project_id.as_deref()
                            == Some(deleting_project_id.as_str())
                        {
                            sidebar.set_active_project(None, sidebar_cx);
                        }
                    });
                }
                this.refresh_store(StoreRefreshKind::All, cx);
            });
        })
        .detach();
    }

    fn confirm_delete_project(
        &mut self,
        keep_members: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.front_page_client(cx);
        if !client.supports(&["deleteProject"]) {
            return;
        }
        let remote_target = client.is_remote();
        let supports_keep = !remote_target || client.supports(&["keepProjectMembers"]);
        let keep_members = keep_members && supports_keep;
        let (project_id, force) = if remote_target {
            let Some(prepared) = self.remote_client.prepare_delete_project(keep_members) else {
                return;
            };
            // On hosts with the 3-action popup, choosing "Archive tabs" explicitly
            // confirms stopping and archiving all member tabs and missions.
            let force = if keep_members {
                false
            } else if supports_keep {
                true
            } else {
                prepared.1
            };
            (prepared.0, force)
        } else {
            let Some(project) = self
                .project_delete_confirm
                .as_ref()
                .map(|confirm| confirm.project_id.clone())
            else {
                return;
            };
            if self.project_delete_busy {
                return;
            }
            (project, !keep_members)
        };
        let mut left_active_chat = false;
        if !remote_target {
            if !keep_members {
                let deleting_active_chat = self
                    .tabs
                    .active_tab_id()
                    .and_then(|tab_id| {
                        self.app_store
                            .read(cx)
                            .nodes
                            .iter()
                            .find(|node| node.id == tab_id)
                    })
                    .and_then(|node| node_project_id(&self.app_store.read(cx).nodes, node))
                    .as_deref()
                    == Some(project_id.as_str());
                if deleting_active_chat {
                    left_active_chat = true;
                    self.set_route(AppRoute::Launcher, cx);
                    window.focus(&self.root_focus, cx);
                }
            }
            self.project_delete_busy = true;
            self.project_delete_keep_members = keep_members;
        }
        let epoch = self.remote_client.ui.epoch;
        let guard = client.clone();
        let id = project_id.clone();
        let deleting_project_id = project_id.clone();
        let operation = move || client.delete_project(project_id, force, keep_members);
        if remote_target {
            let work = cx.background_spawn(async move { operation() });
            cx.spawn_in(window, async move |weak, cx| {
                let result = work.await;
                let _ = weak.update_in(cx, |root, window, cx| {
                    let succeeded = result.is_ok();
                    root.remote_client
                        .complete_delete_project(&guard, epoch, &id, result, window, cx);
                    if succeeded {
                        root.remote_client.refresh_remote_catalog(cx);
                    }
                });
            })
            .detach();
            cx.notify();
        } else {
            cx.spawn_in(window, async move |weak, cx| {
                let result = operation();
                let _ = weak.update_in(cx, |this, window, cx| {
                    this.project_delete_busy = false;
                    this.project_delete_keep_members = false;
                    if let Err(error) = result {
                        this.error = Some(error.to_string().into());
                    } else {
                        if let Some(confirm) = this.project_delete_confirm.take() {
                            if !left_active_chat {
                                confirm.restore_focus(window, cx);
                            }
                        }
                        this.sidebar.update(cx, |sidebar, sidebar_cx| {
                            if sidebar.active_project_id.as_deref()
                                == Some(deleting_project_id.as_str())
                            {
                                sidebar.set_active_project(None, sidebar_cx);
                            }
                        });
                    }
                    this.refresh_store(StoreRefreshKind::All, cx);
                });
            })
            .detach();
        }
    }
}

impl NativeRoot {
    pub(crate) fn render_sidebar_overlays(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut overlays = Vec::new();
        let sidebar = self.front_page_sidebar();
        if let Some(menu) = &sidebar.read(cx).context_menu {
            overlays.push(menu.clone().into_any_element());
        }
        if let Some(picker) = sidebar.read(cx).link_picker() {
            overlays.push(picker.into_any_element());
        }
        if let Some(picker) = sidebar.read(cx).project_folder_picker() {
            overlays.push(picker.into_any_element());
        }
        let deletion = if self.remote_client.is_active() {
            self.remote_client.project_deletion(cx)
        } else {
            self.project_delete_confirm.as_ref().and_then(|confirm| {
                self.app_store
                    .read(cx)
                    .projects
                    .iter()
                    .find(|project| project.id == confirm.project_id)
                    .map(|project| {
                        (
                            project.id.clone(),
                            project.name.clone(),
                            confirm.focus.clone(),
                            self.project_delete_busy,
                            self.project_delete_keep_members,
                        )
                    })
            })
        };
        if let Some((project_id, project_name, dialog_focus, busy, busy_keep)) = deletion {
            let client = self.front_page_client(cx);
            let supports_keep = !client.is_remote() || client.supports(&["keepProjectMembers"]);
            let cancel_root = cx.entity();
            let cancel_handler: runner_app::ui::PressHandler = Rc::new(move |window, cx| {
                cancel_root.update(cx, |this, cx| {
                    if this.remote_client.is_active() {
                        this.remote_client.cancel_delete_project(window, cx);
                    } else if !this.project_delete_busy {
                        if let Some(confirm) = this.project_delete_confirm.take() {
                            confirm.restore_focus(window, cx);
                        }
                        cx.notify();
                    }
                });
            });
            if supports_keep {
                let base_body = match sidebar.read(cx).project_member_counts(&project_id, cx) {
                    Some((tabs, missions)) if tabs + missions > 0 => {
                        project_delete_body(tabs, missions)
                    }
                    _ => crate::i18n::text("projects.delete_body_unknown").to_owned(),
                };
                let body = self
                    .remote_client
                    .project_deletion_error()
                    .map(|error| format!("{base_body}\n{error}"))
                    .unwrap_or(base_body);
                let keep_root = cx.entity();
                let archive_root = cx.entity();
                overlays.push(
                    ConfirmDialog::new(
                        crate::i18n::tf("projects.delete_title", &[("project", project_name)]),
                        body,
                        crate::i18n::text("projects.keep_in_recents"),
                        crate::i18n::text("projects.keeping_in_recents"),
                        busy && busy_keep,
                        Rc::new(move |window, cx| {
                            keep_root.update(cx, |this, cx| {
                                this.confirm_delete_project(true, window, cx)
                            });
                        }),
                        cancel_handler,
                    )
                    .focus_handle(dialog_focus)
                    .icon("trash.svg")
                    .icon_color(theme::muted())
                    .variant(ButtonVariant::Primary)
                    .secondary_action(
                        "confirm-archive-tabs",
                        crate::i18n::text("projects.archive_tabs"),
                        crate::i18n::text("ui.archiving"),
                        ButtonVariant::Danger,
                        busy && !busy_keep,
                        Rc::new(move |window, cx| {
                            archive_root.update(cx, |this, cx| {
                                this.confirm_delete_project(false, window, cx)
                            });
                        }),
                    )
                    .into_any_element(),
                );
            } else {
                let confirm_root = cx.entity();
                let base_body = crate::i18n::text(
                    "ui.deleting_this_project_archives_every_chat_and_mission_inside_it_running_ones_are_stopped_f",
                );
                let body = self
                    .remote_client
                    .project_deletion_error()
                    .map(|error| format!("{base_body}\n{error}"))
                    .unwrap_or_else(|| base_body.to_owned());
                overlays.push(
                    ConfirmDialog::new(
                        crate::i18n::tf("format.delete_project", &[("project", project_name)]),
                        body,
                        crate::i18n::text("ui.delete_project"),
                        crate::i18n::text("ui.archiving"),
                        busy,
                        Rc::new(move |window, cx| {
                            confirm_root.update(cx, |this, cx| {
                                this.confirm_delete_project(false, window, cx)
                            });
                        }),
                        cancel_handler,
                    )
                    .focus_handle(dialog_focus)
                    .into_any_element(),
                );
            }
        }
        overlays
    }
}
