use super::*;
use crate::surfaces::remote_client::RemoteItem;
use runner_core::companion::Catalog;
use runner_core::protocol::crew::CrewListItem;
use runner_core::protocol::model::SlotWithRole;

pub(super) const SHIFT_ENTER: &str = "⇧↵";

/// The view to return to when leaving the launcher page.
#[derive(Clone)]
pub(crate) enum LauncherOrigin {
    Local {
        route: AppRoute,
        tab: Option<String>,
    },
    Remote {
        computer_id: Option<String>,
        item: Option<RemoteItem>,
    },
}

#[derive(Clone)]
pub(super) struct MissionRequest {
    crew: String,
    title: String,
    goal: Option<String>,
    project: Option<String>,
    cwd: Option<String>,
    worktree: Option<runner_core::protocol::worktree::WorktreeSpec>,
}

pub(super) fn local_crews(crews: &[CrewListItem]) -> Vec<CrewEntry> {
    crews
        .iter()
        .map(|item| CrewEntry {
            id: item.crew.id.clone(),
            name: item.crew.name.clone(),
            handles: item
                .members
                .iter()
                .map(|member| member.slot_handle.clone())
                .collect(),
            roles: usize::try_from(item.role_count).unwrap_or_default(),
            slots: None,
        })
        .collect()
}

pub(super) fn host_crews(catalog: &Catalog) -> Vec<CrewEntry> {
    catalog
        .crews
        .iter()
        .map(|crew| CrewEntry {
            id: crew.id.clone(),
            name: crew.name.clone(),
            handles: crew.slots.iter().map(|slot| slot.handle.clone()).collect(),
            roles: crew.slots.len(),
            slots: Some(
                crew.slots
                    .iter()
                    .map(|slot| {
                        let role = catalog.roles.iter().find(|role| role.id == slot.role);
                        SlotLine {
                            handle: slot.handle.clone(),
                            role: role.map(|role| role.name.clone()).unwrap_or_default(),
                            // The catalog does not export slot overrides.
                            setup: String::new(),
                        }
                    })
                    .collect(),
            ),
        })
        .collect()
}

fn slot_line(member: &SlotWithRole, runtimes: &[RuntimeChoice]) -> SlotLine {
    let setup = crate::surfaces::crews::slot_setup(member);
    SlotLine {
        handle: member.slot.slot_handle.clone(),
        role: member.role.display_name.clone(),
        setup: setup_text(
            setup
                .model
                .or_else(|| Some(runtime_display_name(runtimes, &setup.runtime))),
            setup.effort,
        ),
    }
}

fn setup_text(model: Option<String>, effort: Option<String>) -> String {
    [model, effort]
        .into_iter()
        .flatten()
        .filter(|value| !value.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn crew_row(crew: &CrewEntry, label: Option<&str>) -> Row {
    let members = if crew.roles == 0 {
        crate::i18n::text("ui.no_roles_yet").to_owned()
    } else {
        crew.handles.join(", ")
    };
    Row {
        choice: Choice::Crew(crew.id.clone()),
        name: crew.name.clone(),
        detail: match label {
            Some(label) => format!("{label} · {members}"),
            None => members,
        },
        runtime: None,
        avatar: None,
        crew: Some(crew.handles.iter().cloned().map(Into::into).collect()),
        pinned: false,
        count_badge: None,
        unavailable: false,
        dimmed: crew.roles == 0,
        used_at: None,
        previously_used: false,
    }
}

impl Row {
    pub(super) fn pinned(choice: Choice, name: &str, detail: &str) -> Self {
        Self {
            choice,
            name: name.into(),
            detail: detail.into(),
            runtime: None,
            avatar: None,
            crew: None,
            pinned: true,
            count_badge: None,
            unavailable: false,
            dimmed: false,
            used_at: None,
            previously_used: false,
        }
    }
}

pub(crate) fn record_launcher_crew(directory: &Path, target: &FrontPageTarget, crew: String) {
    let _writer = RECENT_WRITER.lock().unwrap();
    let mut store = RecentStore::load(directory);
    store.record_crew(&computer_key(target), crew, chrono::Utc::now().timestamp());
    match store.save(directory) {
        Ok(()) => {
            RECENT_REVISION.fetch_add(1, std::sync::atomic::Ordering::Release);
        }
        Err(error) => tracing::warn!(%error, "could not save launcher history"),
    }
}

impl ChatLauncher {
    /// Whether this launcher starts missions: only a tab's own page can,
    /// since a mission takes the whole tab.
    pub(super) fn offers_missions(&self) -> bool {
        self.default_page && self.client.supports(&["catalog", "startMission"])
    }

    pub(super) fn offers_empty_missions(&self) -> bool {
        self.offers_missions() && !self.client.is_remote()
    }

    pub(super) fn crew_rows(&self, cx: &App) -> Vec<Row> {
        let recent = self.recents.crews(&computer_key(&self.client.target));
        let mut rows = model::ranked_crews(&self.crews, recent, self.query.read(cx).text())
            .into_iter()
            .map(|crew| crew_row(crew, None))
            .collect::<Vec<_>>();
        if self.offers_empty_missions() {
            rows.push(Row::pinned(
                Choice::EmptyMission,
                crate::i18n::text("launcher.empty_mission"),
                crate::i18n::text("launcher.empty_mission_detail"),
            ));
        }
        rows
    }

    pub(super) fn typed_crew_rows(&self, query: &str, _cx: &App) -> Vec<Row> {
        let recent = self.recents.crews(&computer_key(&self.client.target));
        model::ranked_crews(&self.crews, recent, query)
            .into_iter()
            .map(|crew| crew_row(crew, Some(crate::i18n::text("launcher.crew"))))
            .collect()
    }

    pub(crate) fn open_step(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        self.reset_list_scroll();
        self.column_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.error = None;
        self.error_wsl_hint = false;
        self.slots = None;
        self.role_preselect_overridden = false;
        self.role_preselect_missing = false;
        if !matches!(step, Step::Goal(_)) {
            let placeholder = match &step {
                Step::Crews => "launcher.search_crews",
                Step::Roles(_) => "launcher.search_roles",
                _ => "launcher.search",
            };
            self.last_query_text.clear();
            self.query.update(cx, |query, cx| {
                query.reset("", cx);
                query.set_placeholder(crate::i18n::message(placeholder), cx);
            });
        }
        if self.step.role_key() != step.role_key() {
            self.redraw_page_row(cx);
        }
        if self.step != step {
            self.nav_gen = self.nav_gen.wrapping_add(1);
        }
        self.step = step;
        self.settle_goal_crew(cx);
        self.apply_role_preselect(cx);
        self.focus(window, cx);
        cx.notify();
    }

    /// Shows the goal step's crew once its list is known: its slots, or the
    /// crew step when it has gone or has no roles.
    pub(super) fn settle_goal_crew(&mut self, cx: &mut Context<Self>) {
        let Step::Goal(Some(id)) = &self.step else {
            return;
        };
        if self.loading || self.slots.is_some() {
            return;
        }
        match self.crews.iter().find(|crew| &crew.id == id) {
            Some(crew) if crew.roles > 0 => match crew.slots.clone() {
                Some(slots) => self.slots = Some(slots),
                None => self.load_slots(id.clone(), cx),
            },
            _ => {
                self.step = Step::Crews;
                self.error = Some(crate::i18n::text("launcher.crew_unavailable").into());
                self.error_wsl_hint = false;
                self.query.update(cx, |query, cx| {
                    query.set_placeholder(crate::i18n::message("launcher.search_crews"), cx)
                });
            }
        }
        cx.notify();
    }

    fn load_slots(&mut self, id: String, cx: &mut Context<Self>) {
        let core = self.store.read(cx).client.clone();
        let task = cx.background_spawn(async move {
            let slots = core.slot_list(&id);
            (id, slots)
        });
        cx.spawn(async move |weak, cx| {
            let (id, result) = task.await;
            let _ = weak.update(cx, |this, cx| {
                if this.step != Step::Goal(Some(id)) {
                    return;
                }
                match result {
                    Ok(slots) => {
                        this.slots = Some(
                            slots
                                .iter()
                                .map(|member| slot_line(member, &this.runtimes))
                                .collect(),
                        )
                    }
                    Err(error) => {
                        this.error = Some(error.to_string());
                        this.error_wsl_hint = error.wsl_settings_hint;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn leave_crews(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_step(Step::Start, window, cx);
    }

    pub(super) fn leave_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        let origin = self.origin.take();
        let Some(root) = self.root.upgrade() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            root.update(cx, |root, cx| root.leave_launcher_page(origin, window, cx));
        });
    }

    pub(super) fn pick_crew(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(crew) = self.crews.iter().find(|crew| crew.id == id) else {
            return;
        };
        if crew.roles > 0 {
            return self.open_step(Step::Goal(Some(id)), window, cx);
        }
        let Some(root) = self.root.upgrade() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            root.update(cx, |root, cx| {
                if root.remote_client.is_active() {
                    root.open_remote_crew_detail(id, window, cx);
                } else {
                    root.open_crew_editor(id, window, cx);
                }
            });
        });
    }

    pub(super) fn start_mission(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Step::Goal(crew) = self.step.clone() else {
            return;
        };
        if self.pending.is_some()
            || self.loading
            || !self.new_worktree_allows_start()
            || !self.client.valid()
            || !self.client.supports(&["catalog", "startMission"])
            || (crew.is_none() && !self.offers_empty_missions())
        {
            return;
        }
        let crew_name = match &crew {
            Some(id) => match self.crews.iter().find(|entry| &entry.id == id) {
                Some(entry) if entry.roles > 0 => Some(entry.name.clone()),
                _ => return,
            },
            None => None,
        };
        let Some(root) = self.root.upgrade() else {
            return;
        };
        let goal = self.goal.read(cx).text().to_owned();
        let worktree = self.worktree_spec();
        let cwd = if worktree.is_some() {
            self.worktree_repo_cwd()
                .or_else(|| normalized_value(self.cwd.read(cx).text()))
        } else {
            normalized_value(self.cwd.read(cx).text())
        };
        let request = MissionRequest {
            crew: crew.unwrap_or_default(),
            title: model::mission_title(
                &goal,
                crew_name.as_deref(),
                chrono::Local::now().date_naive(),
            ),
            goal: normalized_value(&goal),
            project: self.scope().project_id().map(str::to_owned),
            cwd,
            worktree,
        };
        self.error = None;
        self.error_wsl_hint = false;
        self.nav_gen = self.nav_gen.wrapping_add(1);
        self.pending = Some(Choice::Mission);
        let launcher = cx.entity();
        window.defer(cx, move |window, cx| {
            root.update(cx, |root, cx| {
                root.launch_mission_from_launcher(launcher, request, false, window, cx)
            });
        });
        cx.notify();
    }

    fn chip(
        &self,
        id: &'static str,
        leading: AnyElement,
        label: String,
        on_remove: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .debug_selector(move || id.to_uppercase())
            .min_w(px(0.))
            .max_w_full()
            .flex_shrink(1.)
            .h(rems(22. / 16.))
            .pl(rems(6. / 16.))
            .pr(rems(4. / 16.))
            .flex()
            .items_center()
            .gap(rems(6. / 16.))
            .rounded(rems(5. / 16.))
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::raised())
            .child(div().flex_none().flex().items_center().child(leading))
            .child(
                div()
                    .min_w(px(0.))
                    .flex_shrink(1.)
                    .truncate()
                    .text_size(theme::text_ui())
                    .text_color(theme::text())
                    .child(label),
            )
            .child(
                div()
                    .id(id)
                    .flex_none()
                    .cursor_pointer()
                    .child(
                        svg()
                            .path("close.svg")
                            .size(rems(11. / 16.))
                            .text_color(theme::faint()),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| on_remove(this, window, cx))),
            )
            .into_any_element()
    }

    pub(super) fn render_mission_chip(&self, cx: &mut Context<Self>) -> AnyElement {
        self.chip(
            "launcher-mission-chip",
            svg()
                .path("users.svg")
                .size(rems(11. / 16.))
                .text_color(theme::muted())
                .into_any_element(),
            crate::i18n::text("launcher.mission").into(),
            |this, window, cx| this.leave_crews(window, cx),
            cx,
        )
    }

    pub(super) fn render_roles_chip(&self, cx: &mut Context<Self>) -> AnyElement {
        self.chip(
            "launcher-roles-chip",
            svg()
                .path("user.svg")
                .size(rems(11. / 16.))
                .text_color(theme::muted())
                .into_any_element(),
            crate::i18n::text("ui.roles").into(),
            |this, window, cx| this.leave_crews(window, cx),
            cx,
        )
    }

    pub(super) fn render_goal_field(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let crew = match &self.step {
            Step::Goal(Some(id)) => self.crews.iter().find(|crew| &crew.id == id),
            _ => None,
        };
        let leading = match crew {
            Some(crew) => crate::surfaces::crews::crew_picture(
                &crew
                    .handles
                    .iter()
                    .cloned()
                    .map(Into::into)
                    .collect::<Vec<_>>(),
                14.,
            ),
            None => svg()
                .path("plus.svg")
                .size(rems(12. / 16.))
                .text_color(theme::muted())
                .into_any_element(),
        };
        let label = crew.map_or_else(
            || crate::i18n::text("launcher.empty_mission").to_owned(),
            |crew| crew.name.clone(),
        );
        let host_chip = self.render_host_chip(window, cx);
        let focused = self.goal.read(cx).focus_handle().is_focused(window);
        div()
            .debug_selector(|| "LAUNCHER_GOAL".into())
            .flex_none()
            .flex()
            .flex_col()
            .gap(rems(8. / 16.))
            .pt(rems(8. / 16.))
            .pb(rems(10. / 16.))
            .px(rems(12. / 16.))
            .rounded(rems(8. / 16.))
            .border_1()
            .border_color(if focused {
                theme::accent()
            } else {
                theme::border()
            })
            .bg(theme::panel())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus(window, cx);
                    this.project.select().update(cx, |_, cx| cx.notify());
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w_full()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(rems(8. / 16.))
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_1()
                            .flex()
                            .items_center()
                            .child(self.chip(
                                "launcher-crew-chip",
                                leading,
                                label,
                                |this, window, cx| this.open_step(Step::Crews, window, cx),
                                cx,
                            )),
                    )
                    .child(match host_chip {
                        Some(chip) => chip,
                        None => div()
                            .flex_none()
                            .text_size(theme::text_meta())
                            .text_color(theme::faint())
                            .child(crate::i18n::text("launcher.goal_note"))
                            .into_any_element(),
                    }),
            )
            .child(self.goal.clone())
            .into_any_element()
    }

    pub(super) fn render_goal_body(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut body = Vec::new();
        if matches!(self.step, Step::Goal(Some(_))) {
            let card = div()
                .debug_selector(|| "LAUNCHER_SLOTS".into())
                .flex()
                .flex_col()
                .p(rems(4. / 16.))
                .rounded(rems(10. / 16.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel());
            body.push(match &self.slots {
                None => card
                    .child(div().p_3().child(crate::i18n::text("ui.loading")))
                    .into_any_element(),
                Some(slots) => card
                    .children(slots.iter().map(|slot| {
                        let handle = slot.handle.clone();
                        div()
                            .debug_selector(move || format!("LAUNCHER_SLOT {handle}"))
                            .h(rems(model::COMPACT_ROW / 16.))
                            .px(rems(10. / 16.))
                            .flex()
                            .items_center()
                            .gap(rems(8. / 16.))
                            .child(RoleAvatar::new(slot.handle.clone(), 20.))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(theme::text_body())
                                    .text_color(theme::text())
                                    .child(slot.handle.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_size(theme::text_ui())
                                    .text_color(theme::muted())
                                    .child(slot.role.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(rems(200. / 16.))
                                    .truncate()
                                    .font_family(theme::UI_MONOSPACE_FONT)
                                    .text_size(theme::text_meta())
                                    .text_color(theme::faint())
                                    .child(slot.setup.clone()),
                            )
                    }))
                    .into_any_element(),
            });
        }
        let starting = self.pending.is_some();
        let goal_hint = if self.shows_host_picker(cx) {
            format!(
                "{SHIFT_ENTER} {} · {}",
                crate::i18n::text("launcher.new_line"),
                crate::i18n::text("launcher.goal_shared_hint")
            )
        } else {
            format!("{SHIFT_ENTER} {}", crate::i18n::text("launcher.new_line"))
        };
        let launcher = cx.entity();
        body.push(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .debug_selector(|| "LAUNCHER_GOAL_HINT".into())
                        .flex_1()
                        .text_size(theme::text_meta())
                        .text_color(theme::faint())
                        .child(goal_hint),
                )
                .child(
                    Button::new(
                        "launcher-start-mission",
                        if starting {
                            crate::i18n::text("ui.starting")
                        } else {
                            crate::i18n::text("ui.start_mission")
                        },
                    )
                    .variant(ButtonVariant::Primary)
                    .size(runner_app::ui::ButtonSize::Compact)
                    .shortcut("↵")
                    .loading(starting)
                    .disabled(starting || self.loading || !self.new_worktree_allows_start())
                    .on_press(move |window, cx| {
                        launcher.update(cx, |launcher, cx| launcher.start_mission(window, cx))
                    }),
                )
                .into_any_element(),
        );
        body
    }
}

impl NativeRoot {
    pub(crate) fn open_role_chat_launcher(
        &mut self,
        role: Option<RolePreselect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.front_page_client(cx).target;
        if self.create_modal_open()
            || self
                .launchers
                .start_pending(&target, self.front_page_layout(), cx)
        {
            return;
        }
        let scope = ProjectScope::or_root(self.new_tab_project_id(cx));
        let step = Step::Roles(role);
        if let Some(key) = step.role_key() {
            self.front_page_sidebar()
                .update(cx, |sidebar, cx| sidebar.expand_role(key, cx));
        }
        let visible =
            self.launcher_page_visible() && !self.launchers.page_has_update_retry(&target, cx);
        if visible {
            if self.remote_client.is_active() {
                self.select_remote_item(RemoteItem::Launcher, cx);
            } else {
                self.set_route(AppRoute::Launcher, cx);
            }
            let previous = self.launchers.page(&target).cloned();
            let was_requested = previous
                .as_ref()
                .is_some_and(|page| page.read(cx).catalog_requested);
            let launcher = self.render_launcher(None, true, window, cx);
            let refresh_cached = was_requested && previous.as_ref() == Some(&launcher);
            let computer = self.remote_client.computer().cloned();
            launcher.update(cx, |launcher, cx| {
                launcher.release_page_lock(cx);
                launcher.open_step(step, window, cx);
                if refresh_cached {
                    launcher.refresh_host_catalog(computer, window, cx);
                }
            });
        } else {
            self.open_launcher_page(scope, step, false, window, cx);
        }
    }

    pub(crate) fn open_mission_launcher(
        &mut self,
        crew: Option<String>,
        scope: ProjectScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .front_page_client(cx)
            .supports(&["catalog", "startMission"])
        {
            return;
        }
        let step = crew.map_or(Step::Crews, |id| Step::Goal(Some(id)));
        if self.launcher_page_visible() {
            if self.remote_client.is_active() {
                self.select_remote_item(RemoteItem::Launcher, cx);
            } else {
                self.set_route(AppRoute::Launcher, cx);
            }
            let launcher = self.render_launcher(None, true, window, cx);
            launcher.update(cx, |launcher, cx| {
                launcher.release_page_lock(cx);
                launcher.open_step(step, window, cx);
            });
        } else {
            self.open_launcher_page(scope, step, false, window, cx);
        }
    }

    fn leave_local_launcher_fallback(
        &mut self,
        tab: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = tab
            .filter(|tab| self.tabs.tabs().iter().any(|layout| &layout.id == tab))
            .or_else(|| self.recently_viewed_tab_id(cx))
        {
            self.tabs.activate(&tab);
        } else {
            let target = self.front_page_client(cx).target;
            self.launchers.reset_page(&target, cx);
        }
        self.set_route(AppRoute::Chat, cx);
        self.sync_active_project_from_active_tab(cx);
        if let Err(error) = self.ensure_active_tab_attached(window, cx) {
            self.show_chat_error(error.to_string(), cx);
        }
        self.mark_active_tab_viewed(window, cx);
        self.focus_active_terminal(window, cx);
    }

    fn leave_remote_launcher_fallback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(fallback) = self.remote_client.fallback_remote_item(cx) {
            self.select_remote_item(fallback, cx);
        } else if self.all_hosts_mode {
            self.return_to_this_computer_inner(true, window, cx);
            self.leave_local_launcher_fallback(None, window, cx);
        } else {
            self.remote_client.clear_remote_launcher();
            self.sync_remote_state(cx);
        }
    }

    pub(crate) fn leave_launcher_page(
        &mut self,
        origin: Option<LauncherOrigin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin = origin.or_else(|| {
            (!self.remote_client.is_active() && !self.tabs.tabs().is_empty()).then_some(
                LauncherOrigin::Local {
                    route: AppRoute::Chat,
                    tab: None,
                },
            )
        });
        let Some(origin) = origin else {
            return;
        };
        match origin {
            LauncherOrigin::Local {
                route: AppRoute::Chat,
                tab,
            } => {
                if self.remote_client.is_active() {
                    if !self.all_hosts_mode {
                        self.leave_remote_launcher_fallback(window, cx);
                        cx.notify();
                        return;
                    }
                    self.return_to_this_computer_inner(true, window, cx);
                }
                self.leave_local_launcher_fallback(tab, window, cx);
            }
            LauncherOrigin::Local {
                route: AppRoute::Settings,
                ..
            } => {
                if self.remote_client.is_active() {
                    if !self.all_hosts_mode {
                        self.leave_remote_launcher_fallback(window, cx);
                        cx.notify();
                        return;
                    }
                    self.return_to_this_computer_inner(true, window, cx);
                }
                self.enter_settings_route(None, window, cx);
            }
            LauncherOrigin::Local { route, .. } => {
                if self.remote_client.is_active() {
                    if !self.all_hosts_mode {
                        self.leave_remote_launcher_fallback(window, cx);
                        cx.notify();
                        return;
                    }
                    self.return_to_this_computer_inner(true, window, cx);
                }
                self.open_page_route(route, window, cx);
            }
            LauncherOrigin::Remote {
                computer_id,
                item: Some(item),
            } => {
                let matches_active_remote = self.remote_client.is_active()
                    && computer_id
                        .as_deref()
                        .is_none_or(|id| self.remote_client.computer_id() == Some(id));
                if matches_active_remote {
                    self.select_remote_item(item, cx);
                } else if self.all_hosts_mode {
                    if let Some(computer) = computer_id.as_deref().and_then(|id| {
                        self.app_store
                            .read(cx)
                            .remote_clients
                            .read(cx)
                            .computers
                            .iter()
                            .find(|c| c.id == id && c.paired && !c.is_turned_off())
                            .cloned()
                    }) {
                        self.visit_computer_inner(computer, Some(item.clone()), true, window, cx);
                        self.select_remote_item(item, cx);
                    } else if self.remote_client.is_active() {
                        self.leave_remote_launcher_fallback(window, cx);
                    } else {
                        self.leave_local_launcher_fallback(None, window, cx);
                    }
                } else if self.remote_client.is_active() {
                    self.leave_remote_launcher_fallback(window, cx);
                } else {
                    self.leave_local_launcher_fallback(None, window, cx);
                }
            }
            LauncherOrigin::Remote {
                computer_id,
                item: None,
            } => {
                if self.remote_client.is_local() {
                    self.leave_local_launcher_fallback(None, window, cx);
                } else if computer_id
                    .as_deref()
                    .is_some_and(|id| self.remote_client.computer_id() != Some(id))
                {
                    self.leave_remote_launcher_fallback(window, cx);
                }
            }
        }
        cx.notify();
    }

    /// The most recently viewed tab that no other window has open, else the
    /// first such tab. Showing one that another window has open would give one
    /// of the two the duplicate-chat placeholder, so that is only for when
    /// every tab is open elsewhere, and then the most recent wins.
    pub(crate) fn recently_viewed_tab_id(&self, cx: &App) -> Option<String> {
        let tabs = self.tabs.tabs();
        let viewed = self.runtime_navigation_index.map_or(0, |index| index + 1);
        let recent = self
            .runtime_navigation_history
            .iter()
            .take(viewed)
            .rev()
            .filter_map(|location| match location {
                RuntimeLocation::Chat(session_id) => {
                    tabs.iter().find(|tab| tab.contains_session(session_id))
                }
                _ => None,
            })
            .chain(tabs);
        let others = self
            .core(cx)
            .window_snapshot()
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| entry.label != self.window_label)
            .collect::<Vec<_>>();
        let open_elsewhere = |tab: &PaneLayout| {
            tab.session_ids().into_iter().any(|session| {
                let subject = runner_core::protocol::window::Subject::DirectChat(session);
                others.iter().any(|entry| entry.subjects.contains(&subject))
            })
        };
        let free = recent.clone().find(|tab| !open_elsewhere(tab));
        free.or_else(|| recent.clone().next())
            .map(|tab| tab.id.clone())
    }

    pub(super) fn launch_mission_from_launcher(
        &mut self,
        launcher: Entity<ChatLauncher>,
        request: MissionRequest,
        background: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let release = |launcher: &Entity<ChatLauncher>, cx: &mut App| {
            launcher.update(cx, |launcher, cx| {
                launcher.pending = None;
                cx.notify();
            });
        };
        let client = launcher.read(cx).client.clone();
        if !client.valid()
            || (client.target != self.front_page_client(cx).target
                && (!background || client.is_remote()))
        {
            return release(&launcher, cx);
        }
        let remote_form = if client.is_remote() {
            match self.remote_client.begin_mission_form() {
                Some((form, navigation, generation)) if form.target == client.target => {
                    Some((navigation, generation))
                }
                _ => return release(&launcher, cx),
            }
        } else {
            None
        };
        let size = match self.remote_client.mission_workspace() {
            Some(workspace) => {
                let size = workspace
                    .read(cx)
                    .estimated_mission_terminal_size(window, cx);
                (size.0.max(20), size.1.max(8))
            }
            _ => self.estimated_mission_terminal_size(window, cx),
        };
        let directory = self.app_store.read(cx).app_data_dir.clone();
        let scope = ProjectScope::or_root(request.project.clone());
        let target = client.target.clone();
        let recent_target = target.clone();
        let retry_request = request.clone();
        let task = cx.background_spawn(async move {
            let crew = request.crew.clone();
            let result = client.start_mission(
                request.crew,
                request.title,
                request.goal,
                request.project,
                request.cwd,
                request.worktree,
                size,
            );
            let gate = result
                .as_ref()
                .err()
                .and_then(|error| error.version_gate.clone());
            let wsl_settings_hint = result
                .as_ref()
                .err()
                .is_some_and(|error| error.wsl_settings_hint);
            let result = result.map_err(|error| {
                if client.is_remote() {
                    crate::surfaces::worktree_restore::format_remote_worktree_error(&error)
                } else {
                    error.to_string()
                }
            });
            if result.is_ok() && !crew.is_empty() {
                record_launcher_crew(&directory, &recent_target, crew);
            }
            (result, gate, wsl_settings_hint)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let (result, gate, wsl_settings_hint) = task.await;
            let _ = weak.update_in(cx, |root, window, cx| {
                if let Some((navigation, form)) = remote_form {
                    if !root
                        .remote_client
                        .mission_form_current(&target, navigation, form)
                    {
                        return release(&launcher, cx);
                    }
                }
                match result {
                    Ok(mission) => {
                        let reveal = !background || root.update_launcher_visible(&launcher, cx);
                        if reveal && root.front_page_client(cx).target == target {
                            root.reveal_started_scope(&scope, cx);
                        }
                        root.launchers.remove(&launcher);
                        if !reveal {
                            if remote_form.is_none() {
                                root.refresh_store(StoreRefreshKind::All, cx);
                            }
                        } else if remote_form.is_some() {
                            root.remote_client.activate_mission(mission);
                            root.sync_remote_state(cx);
                        } else {
                            root.refresh_store(StoreRefreshKind::All, cx);
                            root.open_mission(mission, window, cx);
                        }
                    }
                    Err(error) => {
                        let folder_error = remote_form
                            .and_then(|_| root.remote_client.computer())
                            .map(|computer| computer.name.clone())
                            .filter(|_| error == "Choose an accessible folder on the host.");
                        launcher.update(cx, |launcher, cx| {
                            launcher.pending = None;
                            if let Some(gate) = gate {
                                launcher.nav_gen = launcher.nav_gen.wrapping_add(1);
                                launcher.update_retry = Some(UpdateRetry {
                                    runtime: gate.runtime,
                                    gate: Some(gate),
                                    action: UpdateAction::Mission(retry_request),
                                    requested: false,
                                    ready: false,
                                });
                            }
                            if let (Some(computer), Some(picker)) =
                                (folder_error, launcher.folder_picker.clone())
                            {
                                picker.update(cx, |picker, cx| {
                                    picker.path_error =
                                        Some(crate::surfaces::remote_client::label(
                                            "client.folder_invalid",
                                            &computer,
                                        ));
                                    cx.notify();
                                });
                            }
                            launcher.error = Some(error);
                            launcher.error_wsl_hint = wsl_settings_hint;
                            cx.notify();
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod remote_tests;
