use std::cell::Cell;
use std::rc::Rc;

use gpui::{canvas, svg, Bounds, FontWeight, KeyDownEvent, PathPromptOptions, Subscription};
use runner_app::ui::tooltip::tooltip_view;
use runner_app::ui::TextField;

use super::*;
use crate::surfaces::front_page::folder_picker::{self, FolderPicker};
use crate::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ProjectEditorMode {
    Create,
    Edit {
        project_id: String,
        original_name: String,
        original_cwd: Option<String>,
    },
}

pub(crate) struct SidebarProjectEditor {
    mode: ProjectEditorMode,
    name: Entity<TextField>,
    cwd: Option<String>,
    /// Whether `cwd` reflects known host metadata (always `true` for Create and
    /// local Edit; `false` on remote Edit while awaiting catalog metadata for a
    /// project absent from the cached catalog).
    cwd_known: bool,
    /// Only set when the user explicitly picks or clears a directory in this
    /// editor session, so name-only edits send `ProjectCwdUpdate::Keep`.
    cwd_dirty: bool,
    resolving_cwd: bool,
    needs_reveal: Rc<Cell<bool>>,
    auto_fill_name: bool,
    last_auto_filled_name: Option<String>,
    container_focus: FocusHandle,
    browse_focus: FocusHandle,
    clear_focus: FocusHandle,
    browse_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    browsing: bool,
    pending: bool,
    error: Option<String>,
    remote_picker: Option<Entity<FolderPicker>>,
    _remote_picker_sub: Option<Subscription>,
    _name_sub: Subscription,
    _focus_sub: Subscription,
}

impl SidebarProjectEditor {
    fn is_untouched(&self, cx: &App) -> bool {
        let name = self.name.read(cx).text().trim();
        match &self.mode {
            ProjectEditorMode::Create => name.is_empty() && self.cwd.is_none(),
            ProjectEditorMode::Edit {
                original_name,
                original_cwd,
                ..
            } => name == original_name.trim() && (!self.cwd_dirty || self.cwd == *original_cwd),
        }
    }
}

pub(super) fn project_basename(path: &str) -> String {
    path.trim()
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or_default()
        .to_owned()
}

pub(super) fn compact_project_path_for_budget(
    path: &str,
    home: Option<&str>,
    max_chars: usize,
) -> String {
    let candidates = runner_app::ui::field::compact_path_candidates(path, home);
    let last = candidates
        .last()
        .cloned()
        .unwrap_or_else(|| path.to_owned());
    candidates
        .into_iter()
        .find(|candidate| candidate.chars().count() <= max_chars)
        .unwrap_or(last)
}

pub(super) fn project_editor_clear_icon(pending: bool) -> gpui::Svg {
    svg()
        .flex_none()
        .path("close.svg")
        .size(rems(10. / 16.))
        .text_color(theme::muted())
        .when(!pending, |icon| {
            icon.group_hover("project-clear-btn", |el| el.text_color(theme::text()))
        })
}

impl Sidebar {
    pub(crate) fn can_create_project(&self) -> bool {
        !self.front_page.is_remote()
            || self
                .front_page
                .supports(&["createProject", "optionalProjectPath"])
            || self.front_page.supports(&["folders", "createProject"])
    }

    pub(crate) fn has_project_editor(&self) -> bool {
        self.project_editor.is_some()
    }

    pub(crate) fn is_creating_project(&self) -> bool {
        self.project_editor
            .as_ref()
            .is_some_and(|editor| matches!(editor.mode, ProjectEditorMode::Create))
    }

    pub(crate) fn is_editing_project(&self, project_id: &str) -> bool {
        self.project_editor.as_ref().is_some_and(|editor| {
            matches!(&editor.mode, ProjectEditorMode::Edit { project_id: id, .. } if id == project_id)
        })
    }

    pub(crate) fn project_folder_picker(&self) -> Option<Entity<FolderPicker>> {
        self.project_editor
            .as_ref()
            .and_then(|editor| editor.remote_picker.clone())
    }

    #[cfg(test)]
    pub(crate) fn project_editor_cwd(&self) -> Option<Option<&str>> {
        self.project_editor
            .as_ref()
            .map(|editor| editor.cwd.as_deref())
    }

    #[cfg(test)]
    pub(crate) fn project_editor_name(&self, cx: &App) -> Option<String> {
        self.project_editor
            .as_ref()
            .map(|editor| editor.name.read(cx).text().to_owned())
    }

    #[cfg(test)]
    pub(crate) fn project_editor_focus_handles(
        &self,
        cx: &App,
    ) -> Option<(FocusHandle, FocusHandle, FocusHandle)> {
        self.project_editor.as_ref().map(|editor| {
            (
                editor.name.read(cx).focus_handle(),
                editor.browse_focus.clone(),
                editor.clear_focus.clone(),
            )
        })
    }

    #[cfg(test)]
    pub(crate) fn test_apply_project_editor_dir(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_project_editor_dir(path, window, cx);
    }

    fn project_editor_requires_path(&self) -> bool {
        self.front_page.is_remote()
            && !self.front_page.supports(&["optionalProjectPath"])
            && self.is_creating_project()
    }

    fn project_editor_can_browse(&self) -> bool {
        !self.front_page.is_remote() || self.front_page.supports(&["folders"])
    }

    pub(crate) fn start_create_project(
        &mut self,
        from_palette: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_create_project() {
            return;
        }
        self.rename = None;
        self._rename_focus_subscription = None;
        self.context_menu = None;
        if from_palette {
            self.update_app_settings(cx, true, |settings| {
                let mut changed = !settings.sidebar_projects_open;
                if let Some(view) = settings
                    .sidebar
                    .view_mut(crate::app_settings::PresetKind::Projects)
                {
                    if !view.enabled {
                        view.enabled = true;
                        changed = true;
                    }
                }
                let projects_selection = crate::app_settings::SidebarSelection::View(
                    crate::app_settings::PresetKind::Projects,
                );
                if settings.sidebar.current != projects_selection {
                    settings.sidebar.current = projects_selection;
                    changed = true;
                }
                if settings.sidebar.last_view != crate::app_settings::PresetKind::Projects {
                    settings.sidebar.last_view = crate::app_settings::PresetKind::Projects;
                    changed = true;
                }
                settings.sidebar.normalize();
                settings.sidebar_projects_open = true;
                changed
            });
        } else {
            self.update_app_settings(cx, true, |settings| {
                let changed = !settings.sidebar_projects_open;
                settings.sidebar_projects_open = true;
                changed
            });
        }
        self.open_project_editor(
            ProjectEditorMode::Create,
            String::new(),
            None,
            true,
            false,
            window,
            cx,
        );
    }

    pub(crate) fn start_edit_project(
        &mut self,
        project_id: String,
        name: String,
        cwd: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.front_page.is_remote() && !self.front_page.supports(&["updateProject"]) {
            return;
        }
        self.rename = None;
        self._rename_focus_subscription = None;
        self.context_menu = None;
        let (initial_cwd, cwd_known, should_fetch_catalog) = if self.front_page.is_remote() {
            let known = self.remote_project_paths.get(&project_id).cloned();
            let has_catalog = self.front_page.supports(&["catalog"]);
            match known {
                Some(path) => (path, true, has_catalog),
                None => (None, false, has_catalog),
            }
        } else {
            (cwd, true, false)
        };
        let mode = ProjectEditorMode::Edit {
            project_id: project_id.clone(),
            original_name: name.clone(),
            original_cwd: initial_cwd.clone(),
        };
        self.open_project_editor(
            mode,
            name,
            initial_cwd,
            cwd_known,
            should_fetch_catalog,
            window,
            cx,
        );
        if should_fetch_catalog {
            let client = self.front_page.clone();
            let guard = client.clone();
            let editor_name = self.project_editor.as_ref().map(|e| e.name.clone());
            let task = cx.background_spawn(async move { client.catalog() });
            cx.spawn_in(window, async move |weak, cx| {
                let result = task.await;
                let _ = weak.update_in(cx, |this, _, cx| {
                    if !guard.valid() || this.front_page.target != guard.target {
                        return;
                    }
                    if let Ok(catalog) = result {
                        let paths = catalog
                            .projects
                            .iter()
                            .map(|project| (project.id.clone(), project.path.clone()))
                            .collect::<HashMap<_, _>>();
                        this.remote_project_paths = paths;
                        this.remote_role_names = Self::remote_role_names_from_catalog(&catalog);
                        if let Some(shell) = this.shell.upgrade() {
                            let catalog_for_shell = catalog.clone();
                            shell.update(cx, |root, cx| {
                                root.remote_client.apply_fresh_catalog(
                                    &guard,
                                    catalog_for_shell,
                                    cx,
                                );
                            });
                        }
                        if let Some(editor) = this
                            .project_editor
                            .as_mut()
                            .filter(|editor| editor_name.as_ref() == Some(&editor.name))
                        {
                            if let Some(found) =
                                catalog.projects.iter().find(|p| p.id == project_id)
                            {
                                if !editor.cwd_dirty {
                                    editor.cwd = found.path.clone();
                                    if let ProjectEditorMode::Edit { original_cwd, .. } =
                                        &mut editor.mode
                                    {
                                        *original_cwd = found.path.clone();
                                    }
                                }
                                editor.cwd_known = true;
                            }
                            editor.resolving_cwd = false;
                        }
                    } else if let Some(editor) = this
                        .project_editor
                        .as_mut()
                        .filter(|editor| editor_name.as_ref() == Some(&editor.name))
                    {
                        editor.resolving_cwd = false;
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn open_project_editor(
        &mut self,
        mode: ProjectEditorMode,
        initial_name: String,
        initial_cwd: Option<String>,
        cwd_known: bool,
        resolving_cwd: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_edit = matches!(mode, ProjectEditorMode::Edit { .. });
        let name = cx.new(|input_cx| {
            let mut field = TextField::new(
                input_cx.focus_handle(),
                initial_name,
                crate::i18n::message("projects.name_placeholder"),
                false,
            )
            .text_size(theme::text_body());
            field.set_bare(true, input_cx);
            field.set_right_padding(0., input_cx);
            if is_edit {
                field.select_all(input_cx);
            }
            field
        });
        let name_focus = name.read(cx).focus_handle();
        let container_focus = cx.focus_handle();
        let browse_focus = cx.focus_handle();
        let clear_focus = cx.focus_handle();

        let name_sub = cx.observe(&name, |this, input, cx| {
            let Some(editor) = this.project_editor.as_mut() else {
                return;
            };
            if editor.name != input {
                return;
            }
            let current = input.read(cx).text();
            if current.trim().is_empty() {
                editor.auto_fill_name = true;
                editor.last_auto_filled_name = None;
            } else if editor.last_auto_filled_name.as_deref() != Some(current) {
                editor.auto_fill_name = false;
            }
            if editor.error.is_some() {
                editor.error = None;
            }
            cx.notify();
        });

        let focus_sub = cx.on_focus_out(&container_focus, window, |this, _, window, cx| {
            this.on_project_editor_focus_out(window, cx);
        });

        self.project_editor = Some(SidebarProjectEditor {
            mode,
            name,
            cwd: initial_cwd,
            cwd_known,
            cwd_dirty: false,
            resolving_cwd,
            needs_reveal: Rc::new(Cell::new(true)),
            auto_fill_name: !is_edit,
            last_auto_filled_name: None,
            container_focus,
            browse_focus,
            clear_focus,
            browse_bounds: Rc::new(Cell::new(None)),
            browsing: false,
            pending: false,
            error: None,
            remote_picker: None,
            _remote_picker_sub: None,
            _name_sub: name_sub,
            _focus_sub: focus_sub,
        });
        name_focus.focus(window, cx);
        self.schedule_shell_notify(cx);
        cx.notify();
    }

    fn on_project_editor_focus_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.project_editor.as_ref() else {
            return;
        };
        if editor.browsing || editor.pending {
            return;
        }
        let empty_name = editor.name.read(cx).text().trim().is_empty();
        let missing_required_path = self.project_editor_requires_path() && editor.cwd.is_none();
        if editor.is_untouched(cx) || empty_name || missing_required_path {
            self.cancel_project_editor(false, window, cx);
        } else {
            self.submit_project_editor(false, window, cx);
        }
    }

    pub(super) fn cancel_project_editor(
        &mut self,
        refocus_terminal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .project_editor
            .as_ref()
            .is_some_and(|editor| editor.pending)
        {
            return;
        }
        self.project_editor = None;
        self.schedule_shell_notify(cx);
        if refocus_terminal {
            self.focus_shell_terminal(window, cx);
        }
        cx.notify();
    }

    fn apply_project_editor_dir(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.project_editor.as_mut() else {
            return;
        };
        let path = path.trim().to_owned();
        if path.is_empty() {
            return;
        }
        editor.cwd = Some(path.clone());
        editor.cwd_known = true;
        editor.cwd_dirty = true;
        editor.error = None;
        let should_auto_fill =
            editor.auto_fill_name || editor.name.read(cx).text().trim().is_empty();
        if should_auto_fill {
            let basename = project_basename(&path);
            if !basename.is_empty() {
                editor.last_auto_filled_name = Some(basename.clone());
                editor.auto_fill_name = true;
                editor.name.update(cx, |field, field_cx| {
                    field.reset(basename, field_cx);
                });
            }
        }
        let name_focus = editor.name.read(cx).focus_handle();
        name_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn clear_project_editor_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.project_editor.as_mut() else {
            return;
        };
        if editor.pending {
            return;
        }
        editor.cwd = None;
        editor.cwd_known = true;
        editor.cwd_dirty = true;
        editor.error = None;
        let browse_focus = editor.browse_focus.clone();
        browse_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn browse_project_editor_dir(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.project_editor_can_browse() {
            return;
        }
        let Some(editor) = self.project_editor.as_mut() else {
            return;
        };
        if editor.pending {
            return;
        }
        if self.front_page.is_remote() {
            let Some(shell) = self.shell.upgrade() else {
                return;
            };
            let (computer_name, platform, choices, zoom) = {
                let shell = shell.read(cx);
                let Some((computer_name, platform)) = shell.remote_client.active_host_identity()
                else {
                    return;
                };
                let choices = shell
                    .remote_client
                    .remote_catalog()
                    .map(folder_picker::choices)
                    .unwrap_or_default();
                (
                    computer_name,
                    platform,
                    choices,
                    self.app_store.read(cx).settings.app_zoom,
                )
            };
            let Some(anchor) = editor.browse_bounds.get().or(self.project_anchor) else {
                return;
            };
            let client = self.front_page.clone();
            let picker_input = cx.new(|cx| TextField::new(cx.focus_handle(), "", "", false));
            let picker = cx.new(|cx| {
                FolderPicker::new(
                    client,
                    computer_name,
                    platform,
                    picker_input.clone(),
                    choices,
                    cx,
                )
            });
            let name_focus = editor.name.read(cx).focus_handle();
            let name_entity = editor.name.clone();
            let sub = cx.observe_in(&picker, window, move |this, picker, window, cx| {
                if picker.read(cx).open {
                    return;
                }
                let picked = picker_input.read(cx).text().trim().to_owned();
                if let Some(editor) = this.project_editor.as_mut() {
                    if editor.name != name_entity {
                        return;
                    }
                    editor.remote_picker = None;
                    editor._remote_picker_sub = None;
                    editor.browsing = false;
                }
                if !picked.is_empty() {
                    this.apply_project_editor_dir(picked, window, cx);
                } else {
                    name_focus.focus(window, cx);
                }
                this.schedule_shell_notify(cx);
                cx.notify();
            });
            editor.browsing = true;
            editor.remote_picker = Some(picker.clone());
            editor._remote_picker_sub = Some(sub);
            let popup_width = px(320. * zoom);
            let return_focus = editor.name.read(cx).focus_handle();
            picker.update(cx, |picker, cx| {
                picker.set_anchor(anchor, cx);
                picker.set_popup_width(popup_width);
                picker.return_focus(Some(return_focus));
                picker.browse(window, cx);
            });
            self.schedule_shell_notify(cx);
            cx.notify();
            return;
        }

        let name_entity = editor.name.clone();
        editor.browsing = true;
        let selected = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::i18n::text("ui.pick_a_project_directory").into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = selected
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            let _ = weak.update_in(cx, |this, window, cx| {
                let Some(editor) = this.project_editor.as_mut() else {
                    return;
                };
                if editor.name != name_entity {
                    return;
                }
                editor.browsing = false;
                match result {
                    Ok(Some(paths)) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.apply_project_editor_dir(
                                path.to_string_lossy().into_owned(),
                                window,
                                cx,
                            );
                            return;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => editor.error = Some(error),
                }
                let focus = editor.name.read(cx).focus_handle();
                focus.focus(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn submit_project_editor(
        &mut self,
        refocus_terminal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let requires_path = self.project_editor_requires_path();
        let Some(editor) = self.project_editor.as_ref() else {
            return;
        };
        if editor.pending || editor.name.read(cx).is_composing() {
            return;
        }
        let name = editor.name.read(cx).text().trim().to_owned();
        if name.is_empty() {
            return;
        }
        let cwd = editor.cwd.clone();
        let cwd_dirty = editor.cwd_dirty;
        if requires_path && cwd.is_none() {
            self.browse_project_editor_dir(window, cx);
            return;
        }
        enum EditorSubmission {
            Create {
                name: String,
                cwd: Option<String>,
            },
            Update {
                project_id: String,
                name: Option<String>,
                cwd: runner_core::protocol::project::ProjectCwdUpdate,
            },
        }
        let submission = match &editor.mode {
            ProjectEditorMode::Create => EditorSubmission::Create { name, cwd },
            ProjectEditorMode::Edit {
                project_id,
                original_name,
                original_cwd,
            } => {
                let name_patch = (name != original_name.trim()).then_some(name);
                let cwd_patch = if !cwd_dirty || cwd == *original_cwd {
                    runner_core::protocol::project::ProjectCwdUpdate::Keep
                } else if let Some(path) = cwd {
                    runner_core::protocol::project::ProjectCwdUpdate::Set(path)
                } else {
                    runner_core::protocol::project::ProjectCwdUpdate::Clear
                };
                if name_patch.is_none()
                    && cwd_patch == runner_core::protocol::project::ProjectCwdUpdate::Keep
                {
                    self.cancel_project_editor(refocus_terminal, window, cx);
                    return;
                }
                EditorSubmission::Update {
                    project_id: project_id.clone(),
                    name: name_patch,
                    cwd: cwd_patch,
                }
            }
        };

        let client = self.front_page.clone();
        if client.is_remote() {
            let name_entity = editor.name.clone();
            let guard = client.clone();
            self.project_editor.as_mut().unwrap().pending = true;
            self.project_editor.as_mut().unwrap().error = None;
            let work = cx.background_spawn(async move {
                match submission {
                    EditorSubmission::Create { name, cwd } => {
                        client.create_project(name, cwd).map(Some)
                    }
                    EditorSubmission::Update {
                        project_id,
                        name,
                        cwd,
                    } => client.update_project(project_id, name, cwd).map(|()| None),
                }
            });
            cx.spawn_in(window, async move |weak, cx| {
                let result = work.await;
                let _ = weak.update_in(cx, |this, window, cx| {
                    if !guard.valid()
                        || this.front_page.target != guard.target
                        || !this
                            .project_editor
                            .as_ref()
                            .is_some_and(|editor| editor.name == name_entity)
                    {
                        return;
                    }
                    match result {
                        Ok(created_id) => {
                            this.project_editor = None;
                            if let Some(project_id) = created_id {
                                this.set_active_project(Some(project_id), cx);
                            }
                            if let Some(shell) = this.shell.upgrade() {
                                shell.update(cx, |root, cx| {
                                    root.remote_client.refresh_remote_catalog(cx);
                                });
                            }
                            this.schedule_shell_notify(cx);
                            if refocus_terminal {
                                this.focus_shell_terminal(window, cx);
                            }
                        }
                        Err(error) => {
                            if let Some(editor) = this.project_editor.as_mut() {
                                editor.pending = false;
                                editor.error = Some(error.to_string());
                            }
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
            return;
        }

        let result = match submission {
            EditorSubmission::Create { name, cwd } => client.create_project(name, cwd).map(Some),
            EditorSubmission::Update {
                project_id,
                name,
                cwd,
            } => client.update_project(project_id, name, cwd).map(|()| None),
        };
        match result {
            Ok(created_id) => {
                self.project_editor = None;
                self.refresh_store(StoreRefreshKind::All, cx);
                if let Some(project_id) = created_id {
                    self.set_active_project(Some(project_id), cx);
                }
                self.schedule_shell_notify(cx);
                if refocus_terminal {
                    self.focus_shell_terminal(window, cx);
                }
            }
            Err(error) => {
                if let Some(editor) = self.project_editor.as_mut() {
                    editor.error = Some(error.to_string());
                }
            }
        }
        cx.notify();
    }

    fn on_project_editor_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.project_editor.as_ref() else {
            return;
        };
        if editor.browsing || editor.pending || editor.name.read(cx).is_composing() {
            return;
        }
        let name_focus = editor.name.read(cx).focus_handle();
        let browse_focus = editor.browse_focus.clone();
        let clear_focus = editor.clear_focus.clone();
        let has_cwd = editor.cwd.is_some();
        let can_browse = self.project_editor_can_browse();

        match event.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.cancel_project_editor(true, window, cx);
            }
            "tab" => {
                cx.stop_propagation();
                let mut ring = vec![name_focus.clone()];
                if can_browse {
                    ring.push(browse_focus.clone());
                }
                if has_cwd {
                    ring.push(clear_focus.clone());
                }
                if ring.len() > 1 {
                    let current = ring
                        .iter()
                        .position(|handle| handle.is_focused(window))
                        .unwrap_or(0);
                    let next = if event.keystroke.modifiers.shift {
                        (current + ring.len() - 1) % ring.len()
                    } else {
                        (current + 1) % ring.len()
                    };
                    ring[next].focus(window, cx);
                    cx.notify();
                }
            }
            "enter" => {
                cx.stop_propagation();
                if clear_focus.is_focused(window) && has_cwd {
                    self.clear_project_editor_dir(window, cx);
                } else if browse_focus.is_focused(window) {
                    self.browse_project_editor_dir(window, cx);
                } else {
                    self.submit_project_editor(true, window, cx);
                }
            }
            "space" => {
                if clear_focus.is_focused(window) && has_cwd {
                    cx.stop_propagation();
                    self.clear_project_editor_dir(window, cx);
                } else if browse_focus.is_focused(window) {
                    cx.stop_propagation();
                    self.browse_project_editor_dir(window, cx);
                }
            }
            _ => {}
        }
    }

    pub(super) fn render_project_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let editor = self.project_editor.as_ref().expect("project editor");
        let pending = editor.pending;
        let can_browse = self.project_editor_can_browse();
        let requires_path = self.project_editor_requires_path();
        let can_submit = !pending
            && !editor.name.read(cx).text().trim().is_empty()
            && (!requires_path || editor.cwd.is_some());
        let home = (!self.front_page.is_remote())
            .then(|| {
                self.app_store
                    .read(cx)
                    .home_dir
                    .as_deref()
                    .and_then(|path| path.to_str())
                    .map(str::to_owned)
            })
            .flatten();

        let name_row = div()
            .w_full()
            .min_w(px(0.))
            .flex()
            .items_center()
            .gap(rems(6. / 16.))
            .child(
                svg()
                    .path("folder.svg")
                    .size(rems(12. / 16.))
                    .flex_none()
                    .text_color(theme::accent()),
            )
            .child(div().flex_1().min_w(px(0.)).child(editor.name.clone()))
            .child(
                div()
                    .id("sidebar-project-editor-submit")
                    .flex_none()
                    .px(rems(2. / 16.))
                    .text_size(theme::text_meta())
                    .font_weight(FontWeight::NORMAL)
                    .text_color(theme::faint())
                    .when(can_submit, |hint| {
                        hint.cursor_pointer()
                            .hover(|el| el.text_color(theme::muted()))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_project_editor(true, window, cx);
                            }))
                    })
                    .child("↵"),
            );

        let bounds_cell = editor.browse_bounds.clone();
        let measure_bounds = canvas(
            move |bounds, _, _| bounds_cell.set(Some(bounds)),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();

        let dir_row: AnyElement = if !editor.cwd_known && editor.resolving_cwd {
            div()
                .relative()
                .w_full()
                .min_w(px(0.))
                .child(measure_bounds)
                .child(
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .px(rems(6. / 16.))
                        .py(rems(4. / 16.))
                        .rounded(rems(4. / 16.))
                        .bg(theme::panel())
                        .border_1()
                        .border_dashed()
                        .border_color(theme::sidebar_selected_border())
                        .flex()
                        .items_center()
                        .gap(rems(5. / 16.))
                        .child(
                            svg()
                                .path("folder-open.svg")
                                .size(rems(10. / 16.))
                                .flex_none()
                                .text_color(theme::muted()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(theme::text_meta())
                                .text_color(theme::muted())
                                .child(crate::i18n::text("ui.loading")),
                        ),
                )
                .into_any_element()
        } else {
            match &editor.cwd {
                None => div()
                    .relative()
                    .w_full()
                    .min_w(px(0.))
                    .child(measure_bounds)
                    .child(
                        div()
                            .id("sidebar-project-editor-browse")
                            .when(cfg!(test), |el| {
                                el.debug_selector(|| "SIDEBAR_PROJECT_EDITOR_BROWSE".into())
                            })
                            .track_focus(&editor.browse_focus)
                            .tab_index(0)
                            .tab_stop(can_browse && !pending)
                            .w_full()
                            .min_w(px(0.))
                            .px(rems(6. / 16.))
                            .py(rems(4. / 16.))
                            .rounded(rems(4. / 16.))
                            .bg(theme::panel())
                            .border_1()
                            .border_dashed()
                            .border_color(theme::sidebar_selected_border())
                            .focus_visible(|style| style.border_color(theme::accent()))
                            .flex()
                            .items_center()
                            .gap(rems(5. / 16.))
                            .group("project-browse-row")
                            .when(can_browse && !pending, |row| {
                                row.cursor_pointer()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.browse_project_editor_dir(window, cx);
                                    }))
                            })
                            .child(
                                svg()
                                    .path("folder-open.svg")
                                    .size(rems(10. / 16.))
                                    .flex_none()
                                    .text_color(theme::muted()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::muted())
                                    .child(if requires_path {
                                        crate::i18n::text("projects.directory_required")
                                    } else {
                                        crate::i18n::text("projects.directory_optional")
                                    }),
                            )
                            .when(can_browse, |row| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::muted())
                                        .group_hover("project-browse-row", |el| {
                                            el.text_color(theme::text())
                                        })
                                        .child(crate::i18n::text("projects.browse")),
                                )
                            }),
                    )
                    .into_any_element(),
                Some(path) => {
                    let zoom = self.settings(cx).app_zoom.max(0.5);
                    let row_width = editor
                        .browse_bounds
                        .get()
                        .map(|bounds| f32::from(bounds.size.width))
                        .filter(|width| *width > 0.)
                        .unwrap_or_else(|| (self.settings(cx).sidebar_width - 36.) * zoom);
                    let max_chars = ((row_width - 54. * zoom).max(60. * zoom) / (6.6 * zoom))
                        .floor()
                        .max(8.) as usize;
                    let compact = compact_project_path_for_budget(path, home.as_deref(), max_chars);
                    let full_path = path.clone();
                    div()
                        .relative()
                        .w_full()
                        .min_w(px(0.))
                        .child(measure_bounds)
                        .child(
                            div()
                                .w_full()
                                .min_w(px(0.))
                                .px(rems(6. / 16.))
                                .py(rems(4. / 16.))
                                .rounded(rems(4. / 16.))
                                .bg(theme::panel())
                                .border_1()
                                .border_color(theme::border())
                                .flex()
                                .items_center()
                                .gap(rems(5. / 16.))
                                .child(
                                    div()
                                        .id("sidebar-project-editor-browse")
                                        .when(cfg!(test), |el| {
                                            el.debug_selector(|| {
                                                "SIDEBAR_PROJECT_EDITOR_BROWSE".into()
                                            })
                                        })
                                        .track_focus(&editor.browse_focus)
                                        .tab_index(0)
                                        .tab_stop(can_browse && !pending)
                                        .flex_1()
                                        .min_w(px(0.))
                                        .rounded(rems(3. / 16.))
                                        .focus_visible(|style| {
                                            style.bg(theme::with_alpha(theme::accent(), 0.12))
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(rems(5. / 16.))
                                        .when(can_browse && !pending, |row| {
                                            row.cursor_pointer()
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.browse_project_editor_dir(window, cx);
                                                }))
                                        })
                                        .tooltip(move |_, cx| tooltip_view(full_path.clone(), cx))
                                        .child(
                                            svg()
                                                .path("folder-open.svg")
                                                .size(rems(10. / 16.))
                                                .flex_none()
                                                .text_color(theme::muted()),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .truncate()
                                                .font_family(theme::UI_MONOSPACE_FONT)
                                                .text_size(theme::text_meta())
                                                .text_color(theme::text())
                                                .child(compact),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("sidebar-project-editor-clear")
                                        .when(cfg!(test), |el| {
                                            el.debug_selector(|| {
                                                "SIDEBAR_PROJECT_EDITOR_CLEAR".into()
                                            })
                                        })
                                        .track_focus(&editor.clear_focus)
                                        .tab_index(0)
                                        .tab_stop(!pending)
                                        .flex_none()
                                        .size(rems(1.))
                                        .rounded(rems(3. / 16.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .group("project-clear-btn")
                                        .focus_visible(|style| {
                                            style.bg(theme::with_alpha(theme::accent(), 0.16))
                                        })
                                        .when(!pending, |btn| {
                                            btn.cursor_pointer()
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.clear_project_editor_dir(window, cx);
                                                }))
                                        })
                                        .tooltip(move |_, cx| {
                                            tooltip_view(
                                                crate::i18n::text("projects.clear_directory"),
                                                cx,
                                            )
                                        })
                                        .child(project_editor_clear_icon(pending)),
                                ),
                        )
                        .into_any_element()
                }
            }
        };

        let scroll_handle = self.scroll.clone();
        let needs_reveal = editor.needs_reveal.clone();
        let reveal_sidebar = cx.weak_entity();
        let reveal_probe = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                if !needs_reveal.get() {
                    return;
                }
                let viewport = scroll_handle.bounds();
                if viewport.size.height <= px(0.) || bounds.size.height <= px(0.) {
                    return;
                }
                needs_reveal.set(false);
                let margin = px(8.);
                let mut offset = scroll_handle.offset();
                let mut moved = false;
                if bounds.bottom() > viewport.bottom() - margin {
                    offset.y -= bounds.bottom() - (viewport.bottom() - margin);
                    moved = true;
                } else if bounds.top() < viewport.top() + margin {
                    offset.y += (viewport.top() + margin) - bounds.top();
                    moved = true;
                }
                if moved {
                    let min_y = -scroll_handle.max_offset().y;
                    offset.y = offset.y.clamp(min_y, px(0.));
                    scroll_handle.set_offset(offset);
                    let weak = reveal_sidebar.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = weak.update(cx, |_, cx| cx.notify());
                    });
                }
            },
        )
        .absolute()
        .inset_0();

        div()
            .id("sidebar-project-editor")
            .when(cfg!(test), |el| {
                el.debug_selector(|| "SIDEBAR_PROJECT_EDITOR".into())
            })
            .relative()
            .track_focus(&editor.container_focus)
            .w_full()
            .min_w(px(0.))
            .px(rems(6. / 16.))
            .py(rems(5. / 16.))
            .rounded(rems(6. / 16.))
            .bg(theme::sidebar_selected())
            .border_1()
            .border_color(theme::accent())
            .when(pending, |el| el.opacity(0.7))
            .flex()
            .flex_col()
            .gap(rems(4. / 16.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(Self::on_project_editor_key_down))
            .child(reveal_probe)
            .child(name_row)
            .child(dir_row)
            .children(editor.error.as_ref().map(|error| {
                div()
                    .w_full()
                    .min_w(px(0.))
                    .whitespace_normal()
                    .text_size(theme::text_meta())
                    .text_color(theme::danger())
                    .child(error.clone())
            }))
            .into_any_element()
    }
}
