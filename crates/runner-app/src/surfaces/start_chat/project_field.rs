//! The launcher's project picker: the project new work is filed under, kept
//! in step with its start folder.

use gpui::prelude::*;
use gpui::{div, px, rems, svg, App, Entity};
use runner_app::ui::{SelectHandler, SelectLeading, SelectOption, StyledSelect};
use runner_core::companion::Catalog;
use runner_core::protocol::project::{deepest_folder_of, ProjectRow, ProjectScope};

use crate::theme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectChoice {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) path: Option<String>,
}

impl ProjectChoice {
    pub(crate) fn local(projects: &[ProjectRow]) -> Vec<Self> {
        projects
            .iter()
            .map(|project| Self {
                id: project.id.clone(),
                name: project.name.clone(),
                path: project.cwd.clone(),
            })
            .collect()
    }

    pub(crate) fn host(catalog: &Catalog) -> Vec<Self> {
        catalog
            .projects
            .iter()
            .map(|project| Self {
                id: project.id.clone(),
                name: project.name.clone(),
                path: project.path.clone(),
            })
            .collect()
    }
}

pub(crate) struct ProjectField {
    choices: Vec<ProjectChoice>,
    /// Paths on this computer, compared as they exist; a remote computer's
    /// are compared as written.
    local: bool,
    chosen: Option<String>,
    committed_directory: String,
    /// A pane's chat files with its tab, and a project's + files with it.
    locked: bool,
    select: Entity<StyledSelect>,
}

impl ProjectField {
    pub(crate) fn new(
        id: &'static str,
        choices: Vec<ProjectChoice>,
        local: bool,
        chosen: Option<String>,
        locked: bool,
        on_change: SelectHandler,
        cx: &mut App,
    ) -> Self {
        let chosen = chosen.filter(|id| choices.iter().any(|choice| &choice.id == id));
        let options = project_options(&choices, local);
        let value = chosen.clone().unwrap_or_default();
        let select = cx.new(|select_cx| {
            StyledSelect::new(
                id,
                select_cx.focus_handle(),
                value,
                options,
                on_change,
                select_cx,
            )
            .full_width(true)
            .min_menu_width(px(280.))
            .searchable(
                crate::i18n::message("projects.filter_placeholder"),
                select_cx,
            )
            .search_picker_style(true)
            .search_empty_message_key("projects.no_matches")
            .search_footer(
                crate::i18n::message("projects.picker_footer_keys"),
                crate::i18n::message("projects.picker_footer_scope"),
            )
            .disabled(locked)
        });
        let committed_directory = chosen
            .as_ref()
            .and_then(|id| choices.iter().find(|choice| &choice.id == id))
            .and_then(|choice| choice.path.clone())
            .unwrap_or_default();
        Self {
            choices,
            local,
            chosen,
            committed_directory,
            locked,
            select,
        }
    }

    pub(crate) fn select(&self) -> Entity<StyledSelect> {
        self.select.clone()
    }

    pub(crate) fn set_locked(&mut self, locked: bool, cx: &mut App) {
        self.locked = locked;
        self.select
            .update(cx, |select, cx| select.set_disabled(locked, cx));
    }

    pub(crate) fn scope(&self) -> ProjectScope {
        ProjectScope::or_root(self.chosen.clone())
    }

    pub(crate) fn choice(&self, id: &str) -> Option<&ProjectChoice> {
        self.choices.iter().find(|choice| choice.id == id)
    }

    pub(crate) fn chosen(&self) -> Option<&ProjectChoice> {
        let id = self.chosen.as_deref()?;
        self.choice(id)
    }

    /// The menu chose `id`, empty for No project. Returns the folder the
    /// choice starts in: the project's folder when bound, or `directory` for
    /// No project and unbound projects (callers pass the current directory for
    /// unbound projects so selecting one keeps the current working directory).
    pub(crate) fn choose(&mut self, id: &str, directory: &str) -> Option<String> {
        if self.locked {
            return None;
        }
        self.chosen = (!id.is_empty()).then(|| id.to_owned());
        let start = self
            .chosen()
            .and_then(|project| project.path.as_deref())
            .unwrap_or(directory)
            .trim()
            .to_owned();
        self.committed_directory = start.clone();
        Some(start)
    }

    /// The working directory was committed: a directory inside a project
    /// chooses it, the deepest when projects nest. Returns whether the
    /// choice changed.
    pub(crate) fn follow(&mut self, directory: &str, cx: &mut App) -> bool {
        let directory = directory.trim();
        if self.committed_directory == directory {
            return false;
        }
        self.committed_directory = directory.to_owned();
        if self.locked || directory.is_empty() {
            return false;
        }
        let bound: Vec<&ProjectChoice> = self
            .choices
            .iter()
            .filter(|choice| choice.path.is_some())
            .collect();
        let Some(index) = deepest_folder_of(
            bound.iter().map(|choice| choice.path.as_deref().unwrap()),
            directory,
            self.local,
        ) else {
            return false;
        };
        let id = bound[index].id.clone();
        if self.chosen.as_ref() == Some(&id) {
            return false;
        }
        self.select.update(cx, |select, select_cx| {
            select.set_value(id.clone(), select_cx)
        });
        self.chosen = Some(id);
        true
    }

    pub(crate) fn picked(&mut self, directory: &str, cx: &mut App) {
        self.committed_directory.clear();
        self.follow(directory, cx);
    }

    pub(crate) fn follow_external_repo(
        &mut self,
        main_checkout: &str,
        directory: &str,
        cx: &mut App,
    ) {
        if self.locked || directory.trim().is_empty() || main_checkout.trim().is_empty() {
            return;
        }
        if deepest_folder_of(
            self.choices
                .iter()
                .filter_map(|choice| choice.path.as_deref()),
            directory.trim(),
            self.local,
        )
        .is_some()
        {
            return;
        }
        self.committed_directory.clear();
        self.follow(main_checkout, cx);
    }

    /// A remote computer's projects arrive after the launcher opens.
    pub(crate) fn set_choices(&mut self, choices: Vec<ProjectChoice>, cx: &mut App) {
        if self.choices == choices {
            return;
        }
        if self
            .chosen
            .as_ref()
            .is_some_and(|id| !choices.iter().any(|choice| &choice.id == id))
        {
            self.chosen = None;
        }
        let options = project_options(&choices, self.local);
        let value = self.chosen.clone().unwrap_or_default();
        self.choices = choices;
        self.committed_directory.clear();
        self.select.update(cx, |select, select_cx| {
            select.set_options(options, select_cx);
            select.set_value(value, select_cx);
        });
    }
}

fn display_project_path(path: &str, local: bool) -> String {
    if !local {
        return path.to_owned();
    }
    let Some(home) = runner_core::app_paths::home_dir() else {
        return path.to_owned();
    };
    let home = home.to_string_lossy();
    let home = home.trim_end_matches(['/', '\\']);
    if home.is_empty() {
        return path.to_owned();
    }
    if path == home {
        "~".to_owned()
    } else if let Some(rest) = path.strip_prefix(home) {
        if rest.starts_with('/') || rest.starts_with('\\') {
            format!("~{rest}")
        } else {
            path.to_owned()
        }
    } else {
        path.to_owned()
    }
}

fn project_options(choices: &[ProjectChoice], local: bool) -> Vec<SelectOption> {
    std::iter::once(
        SelectOption::new("", crate::i18n::message("ui.no_project"))
            .description(crate::i18n::message("projects.no_project_desc"))
            .mono_description(false)
            .leading(icon_leading("clock.svg")),
    )
    .chain(choices.iter().enumerate().map(|(index, choice)| {
        let mut option = SelectOption::new(choice.id.clone(), choice.name.clone())
            .separator_before(index == 0)
            .leading(icon_leading("folder.svg"));
        if let Some(path) = &choice.path {
            let display = display_project_path(path, local);
            let search = if display == *path {
                path.clone()
            } else {
                format!("{path}\n{display}")
            };
            option = option
                .description(display)
                .mono_description(true)
                .search_text(search);
        } else {
            option = option
                .description(crate::i18n::message("projects.no_default_directory"))
                .mono_description(false);
        }
        option
    }))
    .collect()
}

fn icon_leading(icon: &'static str) -> SelectLeading {
    SelectLeading::new(icon, move |size| {
        div()
            .flex_none()
            .size(rems(size / 16.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .path(icon)
                    .size(rems(size / 16.))
                    .text_color(theme::muted()),
            )
            .into_any_element()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices() -> Vec<ProjectChoice> {
        [
            ("parent", "yicheng47", "/repos/yicheng47"),
            ("runner", "runner", "/repos/yicheng47/runner"),
            ("web", "runner-web", "/repos/yicheng47/runner-web"),
            ("quill", "quill", "/repos/yicheng47/quill"),
        ]
        .into_iter()
        .map(|(id, name, path)| ProjectChoice {
            id: id.into(),
            name: name.into(),
            path: Some(path.into()),
        })
        .collect()
    }

    fn project_field(chosen: Option<&str>, locked: bool, cx: &mut App) -> ProjectField {
        ProjectField::new(
            "test-project",
            choices(),
            false,
            chosen.map(str::to_owned),
            locked,
            std::rc::Rc::new(|_, _, _| {}),
            cx,
        )
    }

    #[gpui::test]
    fn choosing_a_project_takes_its_folder(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut field = project_field(Some("runner"), false, cx);
            let worktree = "/repos/yicheng47/runner/.worktrees/feat-968";
            assert_eq!(
                field.choose("runner", worktree).as_deref(),
                Some("/repos/yicheng47/runner")
            );
            assert_eq!(
                field.choose("parent", "/repos/yicheng47/quill").as_deref(),
                Some("/repos/yicheng47")
            );
            assert_eq!(field.scope(), ProjectScope::Project("parent".into()));
            assert_eq!(
                field.choose("quill", worktree).as_deref(),
                Some("/repos/yicheng47/quill")
            );
            assert_eq!(
                field.choose("runner", "").as_deref(),
                Some("/repos/yicheng47/runner")
            );
            assert_eq!(field.choose("", "/home/me").as_deref(), Some("/home/me"));
            assert_eq!(field.scope(), ProjectScope::Root);
            assert_eq!(
                field.choose("web", "/repos/yicheng47/runner"),
                Some("/repos/yicheng47/runner-web".into())
            );
            assert_eq!(field.scope(), ProjectScope::Project("web".into()));
        });
    }

    #[gpui::test]
    fn an_explicit_menu_choice_survives_an_unchanged_directory_commit(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut field = project_field(Some("runner"), false, cx);
            let directory = "/repos/yicheng47/runner/.worktrees/feature";
            field.choose("", directory);
            assert!(!field.follow(directory, cx));
            assert_eq!(field.scope(), ProjectScope::Root);
            let folder = field.choose("parent", directory).unwrap();
            assert!(!field.follow(&folder, cx));
            assert_eq!(field.scope(), ProjectScope::Project("parent".into()));
            assert!(field.follow("/repos/yicheng47/runner/src", cx));
            assert_eq!(field.scope(), ProjectScope::Project("runner".into()));
            field.choose("", directory);
            field.picked(directory, cx);
            assert_eq!(field.scope(), ProjectScope::Project("runner".into()));
        });
    }

    #[gpui::test]
    fn a_locked_field_keeps_its_project_until_it_is_unlocked(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut field = project_field(Some("runner"), false, cx);
            assert!(!field.select.read(cx).is_disabled());
            field.set_locked(true, cx);
            assert!(field.select.read(cx).is_disabled());
            assert_eq!(field.choose("quill", ""), None);
            field.picked("/repos/yicheng47/quill/src", cx);
            assert!(!field.follow("/repos/yicheng47/runner-web", cx));
            assert_eq!(field.scope(), ProjectScope::Project("runner".into()));
            field.set_locked(false, cx);
            assert!(!field.select.read(cx).is_disabled());
            assert_eq!(
                field.choose("quill", "").as_deref(),
                Some("/repos/yicheng47/quill")
            );
            assert_eq!(field.scope(), ProjectScope::Project("quill".into()));
        });
    }

    #[gpui::test]
    fn a_committed_directory_chooses_the_deepest_project_holding_it(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut field = project_field(None, false, cx);
            assert!(field.follow("/repos/yicheng47/runner-web/src", cx));
            assert_eq!(field.scope(), ProjectScope::Project("web".into()));
            assert_eq!(field.select.read(cx).value(), "web");
            assert!(field.follow("/repos/yicheng47/runner/.worktrees/x", cx));
            assert_eq!(field.scope(), ProjectScope::Project("runner".into()));
            assert!(field.follow("/repos/yicheng47/notes", cx));
            assert_eq!(field.scope(), ProjectScope::Project("parent".into()));
            assert!(!field.follow("/tmp/scratch", cx));
            assert!(!field.follow("  ", cx));
            assert_eq!(field.scope(), ProjectScope::Project("parent".into()));
        });
    }

    #[gpui::test]
    fn a_locked_field_keeps_its_project(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut field = project_field(Some("runner"), true, cx);
            assert!(field.select.read(cx).is_disabled());
            assert!(!field.follow("/repos/yicheng47/quill", cx));
            assert_eq!(field.scope(), ProjectScope::Project("runner".into()));
        });
    }

    #[gpui::test]
    fn an_unknown_or_vanished_project_falls_back_to_no_project(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let field = project_field(Some("missing"), false, cx);
            assert_eq!(field.scope(), ProjectScope::Root);
            let mut field = project_field(Some("quill"), false, cx);
            field.set_choices(choices().into_iter().take(2).collect(), cx);
            assert_eq!(field.scope(), ProjectScope::Root);
            assert_eq!(field.select.read(cx).value(), "");
        });
    }

    #[gpui::test]
    fn unbound_project_options_show_no_default_directory_and_never_match_follow(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut mixed = choices();
            mixed.push(ProjectChoice {
                id: "research".into(),
                name: "Research".into(),
                path: None,
            });
            let options = project_options(&mixed, false);
            assert_eq!(options[0].value, "");
            assert_eq!(options[0].mono_description, Some(false));
            assert_eq!(options[0].search_text, None);
            assert_eq!(
                options[0].description.as_deref(),
                Some("Listed under Recents; uses default directory")
            );
            assert_eq!(options[1].value, "parent");
            assert_eq!(options[1].mono_description, Some(true));
            assert_eq!(options[1].search_text.as_deref(), Some("/repos/yicheng47"));
            assert!(options[1].separator_before);
            let unbound = options.last().unwrap();
            assert_eq!(unbound.value, "research");
            assert_eq!(unbound.description.as_deref(), Some("No default directory"));
            assert_eq!(unbound.mono_description, Some(false));
            assert_eq!(unbound.search_text, None);

            let mut field = ProjectField::new(
                "test-unbound-project",
                mixed,
                false,
                Some("runner".into()),
                false,
                std::rc::Rc::new(|_, _, _| {}),
                cx,
            );
            assert_eq!(
                field
                    .choose("research", "/repos/yicheng47/runner")
                    .as_deref(),
                Some("/repos/yicheng47/runner")
            );
            assert_eq!(field.scope(), ProjectScope::Project("research".into()));
            assert!(!field.follow("/repos/yicheng47/runner", cx));
            assert_eq!(field.scope(), ProjectScope::Project("research".into()));
            assert!(field.follow("/repos/yicheng47/quill/src", cx));
            assert_eq!(field.scope(), ProjectScope::Project("quill".into()));
        });
    }
}
