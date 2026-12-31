use super::*;

impl NativeRoot {
    pub(crate) fn new(
        window_label: String,
        log_dir: PathBuf,
        initial_route_path: Option<String>,
        initial_window_state: Option<window_state::WindowState>,
        app_store: Entity<AppStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let core = app_store.read(cx).client.clone();
        let settings = app_store.read(cx).settings.clone();
        let sessions = app_store.read(cx).sessions.clone();
        let nodes = app_store.read(cx).nodes.clone();
        let store_revisions = app_store.read(cx).revisions;
        let startup_error = app_store.read(cx).error.clone();

        let (chat_event_tx, mut chat_event_rx) =
            futures::channel::mpsc::unbounded::<runner_core::protocol::ClientEvent>();
        let mut chat_events = core.subscribe();
        let chat_events_task = cx.background_spawn(async move {
            loop {
                match chat_events.recv().await {
                    Ok(event)
                        if matches!(
                            event.name.as_str(),
                            "session/exit"
                                | "session/status"
                                | "session/spawned"
                                | "session/fork-started"
                                | "session/updated"
                                | "session/archived"
                                | "session/warning"
                                | "session/input-error"
                        ) =>
                    {
                        if chat_event_tx.unbounded_send(event).is_err() {
                            break;
                        }
                    }
                    Ok(_) | Err(runner_core::protocol::EventError::Lagged(_)) => {}
                    Err(runner_core::protocol::EventError::Closed) => break,
                }
            }
        });
        let chat_event_task = cx.spawn_in(window, async move |weak, cx| {
            while let Some(event) = chat_event_rx.next().await {
                if weak
                    .update_in(cx, |this, window, cx| {
                        if matches!(
                            event.name.as_str(),
                            "session/spawned" | "session/exit" | "session/archived"
                        ) {
                            this.refresh_agents_live_sessions(cx);
                        }
                        // Status is rendered from the store snapshot once it arrives.
                        let status = event.name == "session/status";
                        this.handle_chat_lifecycle_event(event, window, cx);
                        if !status {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });

        let (runtime_event_tx, mut runtime_event_rx) =
            futures::channel::mpsc::unbounded::<runner_core::protocol::ClientEvent>();
        let mut app_events = core.subscribe();
        let runtime_client = core.clone();
        let runtime_events_task = cx.background_spawn(async move {
            loop {
                match app_events.recv().await {
                    Ok(event)
                        if matches!(
                            event.name.as_str(),
                            "runtime/changed"
                                | "runtime/task-changed"
                                | "usage/updated"
                                | "claude_accounts/changed"
                        ) =>
                    {
                        if runtime_event_tx.unbounded_send(event).is_err() {
                            break;
                        }
                    }
                    Err(runner_core::protocol::EventError::Lagged(_)) => {
                        if let Ok(tasks) = runtime_client.runtime_task_list() {
                            let event = runner_core::protocol::ClientEvent {
                                name: "runtime/task-changed".into(),
                                payload: serde_json::to_value(tasks).unwrap(),
                            };
                            if runtime_event_tx.unbounded_send(event).is_err() {
                                break;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(runner_core::protocol::EventError::Closed) => break,
                }
            }
        });
        let runtime_event_task = cx.spawn_in(window, async move |weak, cx| {
            while let Some(event) = runtime_event_rx.next().await {
                let mut events = vec![event];
                while let Ok(pending) = runtime_event_rx.try_recv() {
                    events.push(pending);
                }
                let mut runtime_changed = false;
                if weak
                    .update_in(cx, |this, window, cx| {
                        for event in &events {
                            match event.name.as_str() {
                                "runtime/task-changed" => {
                                    if let Ok(tasks) =
                                        serde_json::from_value(event.payload.clone())
                                    {
                                        this.apply_agent_tasks(tasks, window, cx);
                                    }
                                }
                                "runtime/changed" => {
                                    runtime_changed = true;
                                }
                                _ => {}
                            }
                        }
                        if runtime_changed {
                            this.runtime_changed_generation =
                                this.runtime_changed_generation.wrapping_add(1);
                            let generation = this.runtime_changed_generation;
                            let client = this.core(cx).clone();
                            #[cfg(test)]
                            let gate = this.runtime_changed_gates.lock().unwrap().pop_front();
                            this.runtime_changed_task =
                                Some(cx.spawn_in(window, async move |weak, cx| {
                                    let (status, checking, catalog) = cx
                                        .background_spawn(async move {
                                            #[cfg(test)]
                                            let _ack = match gate {
                                                Some(gate) => Some(gate.wait().await),
                                                None => None,
                                            };
                                            let status = client
                                                .runtime_status_list()
                                                .map_err(|error| error.to_string());
                                            let checking = client
                                                .discovery_snapshot()
                                                .is_ok_and(|state| state.checking);
                                            let catalog = client
                                                .runtime_catalog()
                                                .map_err(|error| error.to_string());
                                            (status, checking, catalog)
                                        })
                                        .await;
                                    let _ = weak.update_in(cx, |this, _, cx| {
                                        if this.runtime_changed_generation != generation {
                                            return;
                                        }
                                        this.runtime_changed_task = None;
                                        let (selectable, _, selectable_error) =
                                            crate::surfaces::start_chat::selectable_runtimes_from_catalog(
                                                catalog.clone(),
                                                checking,
                                                this.settings(cx),
                                            );
                                        this.refresh_start_chat_runtimes_with(
                                            selectable,
                                            selectable_error,
                                            cx,
                                        );
                                        this.refresh_role_form_runtimes_with(
                                            &catalog, checking, cx,
                                        );
                                        this.refresh_add_slot_runtimes_with(&catalog, cx);
                                        this.refresh_slot_override_runtimes_with(
                                            &catalog, checking, cx,
                                        );
                                        this.refresh_agents_pane_with(
                                            status.clone(),
                                            catalog.clone(),
                                            cx,
                                        );
                                        let status = status.ok();
                                        let wsl_snapshot =
                                            status.as_ref().and_then(|s| s.wsl.clone());
                                        this.app_store.update(cx, |store, _| {
                                            store.set_wsl_status(wsl_snapshot);
                                        });
                                        if !this.remote_client.is_active() {
                                            this.setup.refresh_with(
                                                &this.app_store,
                                                status.clone(),
                                                catalog.unwrap_or_default(),
                                                cx,
                                            );
                                        }
                                        this.usage.claude_wsl = status.as_ref().is_some_and(|s| {
                                            s.uses_wsl(runner_core::Runtime::ClaudeCode)
                                        });
                                        this.usage.installed = status
                                            .as_ref()
                                            .map(
                                                crate::surfaces::app_shell::usage_installed_from_status,
                                            )
                                            .unwrap_or_default();
                                        this.agent_updates = status
                                            .as_ref()
                                            .map(
                                                crate::surfaces::app_shell::agents_with_updates_from_status,
                                            )
                                            .unwrap_or_default();
                                        let runtimes = status
                                            .map(|status| status.runtimes)
                                            .unwrap_or_default();
                                        let supported = runtimes
                                            .iter()
                                            .filter(|runtime| !runtime.below_minimum)
                                            .map(|runtime| runtime.name)
                                            .collect::<Vec<_>>();
                                        let verified_supported = runtimes
                                            .iter()
                                            .filter(|runtime| {
                                                runtime.installed_version.is_some()
                                                    && !runtime.below_minimum
                                            })
                                            .map(|runtime| runtime.name)
                                            .collect::<Vec<_>>();
                                        this.clear_unblocked_gates(
                                            &surfaces::front_page::FrontPageTarget::Local,
                                            &supported,
                                        );
                                        this.retire_obsolete_startup_errors(
                                            &surfaces::front_page::FrontPageTarget::Local,
                                            &verified_supported,
                                            cx,
                                        );
                                        this.agent_tasks.minimums = runtimes
                                            .into_iter()
                                            .filter(|runtime| runtime.below_minimum)
                                            .filter_map(|runtime| {
                                                Some((
                                                    runtime.name,
                                                    runner_core::protocol::RuntimeVersionGate {
                                                        runtime: runtime.name,
                                                        installed_version: runtime
                                                            .installed_version?,
                                                        min_version: runtime.min_version?,
                                                    },
                                                ))
                                            })
                                            .collect();
                                        cx.notify();
                                    });
                                }));
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });

        window.set_rem_size(px(16. * settings.app_zoom));
        let mut tabs = TabSet::from_rows(&nodes);
        let route_path = initial_route_path
            .as_deref()
            .unwrap_or_default()
            .trim_matches('/');
        let initial_route = if let Some(mission_id) = route_path
            .strip_prefix("missions/")
            .filter(|id| !id.is_empty())
        {
            AppRoute::Mission(mission_id.to_owned())
        } else if let Some(session_id) = route_path
            .strip_prefix("chats/")
            .filter(|id| !id.is_empty())
        {
            if tabs.activate_session(session_id) {
                AppRoute::Chat
            } else {
                AppRoute::Launcher
            }
        } else if let Some(handle) = route_path
            .strip_prefix("roles/")
            .or_else(|| route_path.strip_prefix("runners/"))
            .filter(|handle| !handle.is_empty())
        {
            AppRoute::RoleDetail(handle.to_owned())
        } else if let Some(crew_id) = route_path
            .strip_prefix("crews/")
            .filter(|crew_id| !crew_id.is_empty())
        {
            AppRoute::CrewEditor(crew_id.to_owned())
        } else if route_path == "chats" {
            AppRoute::Chat
        } else if route_path == "settings" {
            AppRoute::Settings
        } else if window_label == "main" {
            AppRoute::Chat
        } else {
            AppRoute::Launcher
        };

        let root_focus = cx.focus_handle();
        let chat_focus = cx.focus_handle();
        let drawer_focus = cx.focus_handle();
        let active_chat_detail = tabs
            .active()
            .and_then(PaneLayout::focused_session_id)
            .and_then(|session_id| {
                app_store
                    .read(cx)
                    .session_details
                    .get(session_id)
                    .cloned()
                    .or_else(|| core.session_get(session_id).ok().flatten())
            });
        let initial_session_key = active_chat_detail
            .as_ref()
            .and_then(|entry| entry.agent_session_key.clone());
        let session_key_copy = cx.new(|copy_cx| {
            CopyValueButton::new(
                copy_cx.focus_handle(),
                initial_session_key,
                crate::i18n::message("ui.copy_session_key"),
            )
        });
        let archived_session_key_copy = cx.new(|copy_cx| {
            CopyValueButton::new(
                copy_cx.focus_handle(),
                None,
                crate::i18n::message("ui.copy_session_key"),
            )
        });
        let last_focused_role_id = tabs
            .active()
            .and_then(PaneLayout::focused_session_id)
            .and_then(|session_id| sessions.iter().find(|entry| entry.session_id == session_id))
            .and_then(|entry| entry.role_id.clone());
        let active_project_id = tabs.active_tab_id().and_then(|tab_id| {
            let tab = nodes.iter().find(|node| node.id == tab_id)?;
            let parent_id = tab.parent_id.as_deref()?;
            nodes
                .iter()
                .find(|node| {
                    node.id == parent_id
                        && node.node_type == runner_core::protocol::node::NodeType::Project
                })
                .and_then(|node| node.ref_id.clone())
        });
        let sidebar_collapsed = settings.sidebar_collapsed;
        let sidebar_visibility = SidebarVisibilityTransition::new(!sidebar_collapsed);
        let role_surfaces = RoleSurfaces::new(cx.entity(), settings.roles_page_size, cx);
        let crew_surfaces = CrewSurfaces::new(cx.entity(), settings.crews_page_size, cx);
        let sidebar_shell = cx.entity().downgrade();
        let sidebar_store = app_store.clone();
        let sidebar = cx.new(move |sidebar_cx| {
            Sidebar::new(sidebar_shell, sidebar_store, active_project_id, sidebar_cx)
        });
        let mission_shell = cx.entity().downgrade();
        let mission_store = app_store.clone();
        let mission_window_label = window_label.clone();
        let mission_workspace = cx.new(|workspace_cx| {
            MissionWorkspace::new(
                mission_window_label,
                mission_shell,
                mission_store,
                window,
                workspace_cx,
            )
            .with_sidebar(sidebar.downgrade())
        });
        let palette_shell = cx.entity().downgrade();
        let palette_store = app_store.clone();
        let command_palette = cx.new(move |palette_cx| {
            CommandPaletteState::new(palette_shell, palette_store, palette_cx)
        });
        let settings_page = SettingsState::new(cx.entity(), &settings, window, cx);
        let runtime_navigation_history = match &initial_route {
            AppRoute::Chat => active_chat_detail
                .as_ref()
                .map(|session| vec![RuntimeLocation::Chat(session.session_id.clone())])
                .unwrap_or_default(),
            AppRoute::Mission(mission_id) => vec![RuntimeLocation::Mission(mission_id.clone())],
            AppRoute::NewRole
            | AppRoute::RoleDetail(_)
            | AppRoute::NewCrew
            | AppRoute::CrewEditor(_) => vec![RuntimeLocation::Entity(initial_route.clone())],
            _ => Vec::new(),
        };
        let runtime_navigation_index = (!runtime_navigation_history.is_empty()).then_some(0);
        let updater = global_updater(cx);
        let root_entity = cx.entity().downgrade();
        let composition = cx.new(|_| surfaces::render_cache::ShellComposition::new(root_entity));
        let remote_client = surfaces::remote_client::RemoteClient::new(
            app_store.clone(),
            root_focus.clone(),
            window,
            cx,
        );
        let initial_runtime_status = core.runtime_status_list().ok();
        let initial_wsl_status = initial_runtime_status.as_ref().and_then(|s| s.wsl.clone());
        app_store.update(cx, |store, _| {
            store.set_wsl_status(initial_wsl_status);
        });
        let claude_wsl = initial_runtime_status
            .as_ref()
            .is_some_and(|s| s.uses_wsl(runner_core::Runtime::ClaudeCode));
        let initial_usage_installed = initial_runtime_status
            .as_ref()
            .map(crate::surfaces::app_shell::usage_installed_from_status)
            .unwrap_or_default();
        let initial_agent_updates = initial_runtime_status
            .as_ref()
            .map(crate::surfaces::app_shell::agents_with_updates_from_status)
            .unwrap_or_default();
        let initial_minimums = initial_runtime_status
            .into_iter()
            .flat_map(|status| status.runtimes)
            .filter(|runtime| runtime.below_minimum)
            .filter_map(|runtime| {
                Some((
                    runtime.name,
                    runner_core::protocol::RuntimeVersionGate {
                        runtime: runtime.name,
                        installed_version: runtime.installed_version?,
                        min_version: runtime.min_version?,
                    },
                ))
            })
            .collect();

        let mut root = Self {
            remote_client,
            composition,
            render_regions: HashMap::new(),
            window_label: window_label.clone(),
            last_window_title_host: None,
            log_dir,
            closing: false,
            window_active: window.is_window_active(),
            last_remote_visibility: None,
            app_store: app_store.clone(),
            store_revisions,
            terminal_title_revisions: app_store.read(cx).terminal_title_revisions.clone(),
            tabs,
            attached: HashMap::new(),
            root_focus,
            chat_focus,
            drawer_focus,
            sidebar,
            launchers: surfaces::start_chat::launcher::LauncherState::default(),
            start_chat_modal: None,
            template_import_modal: None,
            template_import_generation: 0,
            #[cfg(test)]
            template_import_in_flight: 0,
            project_delete_confirm: None,
            project_delete_busy: false,
            project_delete_keep_members: false,
            chat_lifecycle: surfaces::chat::ChatLifecycleState::default(),
            last_chat_attach_error: None,
            chat_restore_fallback: None,
            restore_fallback_seq: 0,
            daemon_retrying: false,
            chat_warning: None,
            active_chat_detail,
            archived_chat_detail: None,
            session_key_copy,
            archived_session_key_copy,
            archived_title_menu: None,
            panes: surfaces::panes::PaneState::default(),
            peer_files: surfaces::panes::PeerFilesManager::with_window(window.window_handle()),
            pending_remote_archive_previews: HashMap::new(),
            remote_archive_preview_seq: 0,
            #[cfg(test)]
            archive_check_gates: std::collections::VecDeque::new(),
            #[cfg(test)]
            remote_archive_preview_gates: std::collections::VecDeque::new(),
            runtime_changed_generation: 0,
            runtime_changed_task: None,
            #[cfg(test)]
            runtime_changed_gates: Arc::new(std::sync::Mutex::new(
                std::collections::VecDeque::new(),
            )),
            tab_landed_at: None,
            update_popover: crate::surfaces::update_ui::UpdatePopoverState::new(cx),
            quit_dialog: None,
            agent_tasks: surfaces::background_tasks::BackgroundTasks {
                tasks: core.runtime_task_list().unwrap_or_default(),
                minimums: initial_minimums,
                ..Default::default()
            },
            setup: Default::default(),
            agent_update: None,
            last_focused_role_id,
            drawer_resizing: false,
            sidebar_resizing: false,
            chat_secondaries: HashMap::new(),
            error: startup_error,
            settings_page,
            route: initial_route.clone(),
            settings_return_route: initial_route,
            settings_return_remote_drawer_shell: None,
            usage: surfaces::app_shell::UsageState {
                claude_wsl,
                ..surfaces::app_shell::UsageState::new(initial_usage_installed)
            },
            agent_updates: initial_agent_updates,
            runtime_navigation_history,
            runtime_navigation_index,
            sidebar_collapsed,
            sidebar_visibility,
            side_panel: surfaces::side_panel::SidePanelState::new(
                app_store.read(cx).settings.chat_panel_width,
                cx,
            ),
            command_palette,
            sidebar_preview: surfaces::app_shell::SidebarPreviewState::default(),
            sidebar_switcher: surfaces::app_shell::SidebarSwitcherState::new(cx),
            sidebar_team_add_menu: surfaces::app_shell::SidebarTeamAddMenuState::new(cx),
            last_local_sidebar_selection: settings.sidebar.current,
            all_hosts_mode: false,
            all_hosts_follows: HashMap::new(),
            titlebar_drag_armed: false,
            window_state: initial_window_state
                .unwrap_or_else(|| window_state::snapshot(window, None)),
            window_state_save_generation: 0,
            toasts: ToastHost::default(),
            toast_timer: None,
            first_time_tips: crate::first_time_tips::FirstTimeTipState::new(
                window.window_handle().window_id(),
            ),
            role_surfaces,
            crew_surfaces,
            mission_workspace,
            _appearance_subscription: None,
            _activation_subscription: None,
            _visibility_subscription: None,
            _bounds_subscription: None,
            _shortcut_keystroke_interceptor: None,
            _updater_subscription: cx.observe_in(&updater, window, |root, _, window, cx| {
                root.handle_updater_change(window, cx);
            }),
            _remote_pairing_subscription: cx.subscribe(
                &app_store,
                |this, _, pairing: &app_store::RemotePairing, cx| {
                    if pairing.consumed_window {
                        this.note_remote_device_paired_for_dialog(cx);
                    }
                },
            ),
            _store_subscription: cx.observe_in(&app_store, window, |this, _, window, cx| {
                this.leave_other_computers_when_signed_out(window, cx);
                let check_attachments = this
                    .app_store
                    .read(cx)
                    .revisions
                    .attachment_inputs_changed(this.store_revisions);
                let prev_tab = (check_attachments
                    && this.route == AppRoute::Chat
                    && this.remote_client.is_local())
                .then(|| {
                    this.tabs
                        .active()
                        .map(|layout| (layout.id.clone(), layout.all_session_ids()))
                })
                .flatten();
                this.handle_app_store_update(window, cx);
                if !check_attachments {
                    return;
                }
                if this.route == AppRoute::Chat && this.remote_client.is_local() {
                    let next_tab = this
                        .tabs
                        .active()
                        .map(|layout| (layout.id.clone(), layout.all_session_ids()));
                    if next_tab != prev_tab {
                        if let Err(error) = this.ensure_active_tab_attached(window, cx) {
                            this.show_chat_error(error.to_string(), cx);
                        }
                        this.ensure_active_chat_detail(cx);
                        cx.notify();
                    } else if let Some((_, ids)) = next_tab.as_ref() {
                        #[cfg(test)]
                        crate::render_counts::count_render("scan:chat", cx);
                        let ready_unattached: Vec<String> = ids
                            .iter()
                            .filter(|id| {
                                #[cfg(test)]
                                crate::render_counts::count_render("visit:chat", cx);
                                this.session_entry(id, cx)
                                    .is_some_and(|entry| entry.status == SessionStatus::Running)
                                    && this.app_store.read(cx).bridge.session(id).is_some_and(
                                        |mirror| {
                                            (!this.chat_secondary_state(id, cx).secondary
                                                || !mirror.control().desktop())
                                                && this.attached.get(*id).is_none_or(|chat| {
                                                    chat.terminal.mirror_id() != mirror.mirror_id()
                                                })
                                        },
                                    )
                            })
                            .cloned()
                            .collect();
                        if !ready_unattached.is_empty() {
                            if let Err(error) =
                                this.attach_ready_active_tab_sessions(&ready_unattached, window, cx)
                            {
                                this.show_chat_error(error.to_string(), cx);
                            }
                            let focused_session = this.active_focused_session_id();
                            if focused_session
                                .as_deref()
                                .is_some_and(|id| ready_unattached.iter().any(|ready| ready == id))
                                && this.chat_focus.is_focused(window)
                            {
                                this.focus_active_terminal(window, cx);
                            } else if let Some(drawer_id) = this
                                .tabs
                                .active()
                                .and_then(|layout| layout.active_drawer_shell())
                                .map(str::to_owned)
                            {
                                if ready_unattached.iter().any(|ready| ready == &drawer_id)
                                    && this.drawer_focus.is_focused(window)
                                {
                                    this.focus_drawer_terminal(&drawer_id, window, cx);
                                }
                            }
                            cx.notify();
                        }
                    }
                } else if prev_tab.is_some() && this.remote_client.is_local() {
                    this.report_current_subjects(cx);
                }
            }),
            _focus_map_tasks: None,
            _event_tasks: [
                chat_events_task,
                chat_event_task,
                runtime_events_task,
                runtime_event_task,
            ],
        };
        root._appearance_subscription = Some(cx.observe_window_appearance(window, |_, _, cx| {
            cx.notify();
        }));
        root._bounds_subscription = Some(cx.observe_window_bounds(window, |this, window, cx| {
            platform_ui::sync_traffic_lights(window, this.settings(cx).app_zoom);
            this.schedule_window_state_checkpoint(window, cx);
            this.mission_workspace.update(cx, |workspace, cx| {
                workspace.schedule_mission_grid_hint(window, cx)
            });
            cx.notify();
        }));
        root._activation_subscription =
            Some(cx.observe_window_activation(window, |this, window, cx| {
                platform_ui::sync_traffic_lights(window, this.settings(cx).app_zoom);
                if window.is_window_active() {
                    platform_ui::sync_system_reduce_motion(cx);
                    this.app_store.update(cx, |store, cx| store.sync_locale(cx));
                }
                this.sync_sidebar_window_activation(window, cx)
            }));
        // Intercept keystrokes before GPUI dispatches key bindings so bound
        // chords (such as Cmd+D / Cmd+1) latch the sidebar shortcut pill state
        // without blocking action dispatch.
        let shortcut_window = window.window_handle();
        let shortcut_root = cx.weak_entity();
        root._shortcut_keystroke_interceptor =
            Some(cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() != shortcut_window || event.keystroke.is_modifier_key() {
                    return;
                }
                let _ = shortcut_root.update(cx, |this, cx| {
                    if !keymap::is_zoom_keystroke(
                        &event.keystroke,
                        &this.settings(cx).keymap_overrides,
                    ) {
                        this.note_first_time_tip_user_typing(cx);
                    }
                    let sidebar = this.front_page_sidebar();
                    sidebar.update(cx, |sidebar, sidebar_cx| {
                        sidebar.handle_shortcut_interaction(sidebar_cx);
                    });
                });
            }));
        let visibility_root = cx.weak_entity();
        root._visibility_subscription =
            Some(window.observe_window_visibility(move |visibility, _, cx| {
                if visibility == gpui::WindowVisibility::Visible {
                    crate::notifications::view_changed(cx);
                    let _ = visibility_root.update(cx, |_, cx| cx.notify());
                } else {
                    let _ = visibility_root.update(cx, |this, cx| {
                        this.dismiss_first_time_tip(cx);
                    });
                }
            }));
        platform_ui::sync_system_reduce_motion(cx);
        platform_ui::sync_traffic_lights(window, root.settings(cx).app_zoom);
        root.sync_theme(window, cx);
        root.app_store
            .update(cx, |store, _| store.open_window_queue(&root.window_label));
        // Subscribed before the window's first reports, so a runnerd that
        // reconnects after they fail still reaches the re-register.
        root.start_focus_map_listener(window, cx);
        match root.route.clone() {
            AppRoute::Mission(mission_id) => root.open_mission(mission_id, window, cx),
            AppRoute::NewRole => root.open_create_role(window, cx),
            AppRoute::NewCrew => root.open_create_crew(window, cx),
            AppRoute::RoleDetail(handle) => {
                root.load_role_detail(handle, cx);
                window.focus(&root.root_focus, cx);
            }
            AppRoute::CrewEditor(crew_id) => {
                root.load_crew_editor(crew_id, cx);
                window.focus(&root.root_focus, cx);
            }
            AppRoute::Settings => {
                root.enter_settings_pane(SettingsPane::General, window, cx);
                window.focus(&root.root_focus, cx);
            }
            AppRoute::Launcher => window.focus(&root.root_focus, cx),
            AppRoute::Chat | AppRoute::ArchivedChat => {}
        }
        root.reconcile_all_hosts_availability(window, cx);
        root.sync_all_hosts_follows(cx);
        let initial_sidebar = root.front_page_sidebar().read(cx).sidebar_selection(cx);
        root.ensure_sidebar_team_loaded(initial_sidebar, cx);
        root.sync_window_activation(window, cx);
        if root.route == AppRoute::Chat {
            if let Err(error) = root.ensure_active_tab_attached(window, cx) {
                root.error = Some(error.to_string().into());
            }
            root.focus_active_terminal(window, cx);
        }
        let release_window_id = window.window_handle().window_id();
        cx.on_release(move |this: &mut Self, cx| {
            this.release_first_time_tip(release_window_id, cx);
            this.peer_files.release_all(release_window_id, cx);
        })
        .detach();
        root
    }
}
