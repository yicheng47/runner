use std::collections::HashSet;
use std::rc::Rc;

use super::FrontPageClient;
use crate::*;
use gpui::{canvas, KeyDownEvent};
use runner_app::ui::{
    menu::{popup_layer, popup_layer_right_aligned},
    ButtonVariant, TextField,
};
use runner_core::companion::{Catalog, FolderPage};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FolderChoice {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) project: bool,
}

pub(crate) fn choices(catalog: &Catalog) -> Vec<FolderChoice> {
    let mut seen = HashSet::new();
    catalog
        .projects
        .iter()
        .filter_map(|project| {
            let path = project.path.as_ref()?;
            Some(FolderChoice {
                name: project.name.clone(),
                path: path.clone(),
                project: true,
            })
        })
        .chain(catalog.recent_folders.iter().map(|path| {
            FolderChoice {
                name: path
                    .rsplit(['/', '\\'])
                    .find(|s| !s.is_empty())
                    .unwrap_or(path)
                    .into(),
                path: path.clone(),
                project: false,
            }
        }))
        .filter(|choice| seen.insert(choice.path.clone()))
        .collect()
}

pub(crate) fn child_path(parent: &str, child: &str, platform: &str) -> String {
    let separator = if platform.eq_ignore_ascii_case("windows") {
        '\\'
    } else {
        '/'
    };
    format!(
        "{}{}{}",
        parent,
        if parent.ends_with(separator) {
            String::new()
        } else {
            separator.to_string()
        },
        child
    )
}

pub(crate) struct FolderPicker {
    client: FrontPageClient,
    computer: String,
    platform: String,
    input: Entity<TextField>,
    choices: Vec<FolderChoice>,
    pub(crate) open: bool,
    anchor: Option<Bounds<Pixels>>,
    popup_width: Option<Pixels>,
    align_right: bool,
    focus: FocusHandle,
    browsing: bool,
    requested: Option<String>,
    page: Option<FolderPage>,
    parent: Option<String>,
    drives: Vec<String>,
    drive_list: bool,
    selected: usize,
    return_focus: Option<FocusHandle>,
    loading: bool,
    failed: bool,
    generation: u64,
    pub(crate) path_error: Option<String>,
}

pub(crate) struct FolderChosen;

impl gpui::EventEmitter<FolderChosen> for FolderPicker {}

impl FolderPicker {
    pub(crate) fn new(
        client: FrontPageClient,
        computer: String,
        platform: String,
        input: Entity<TextField>,
        folder_choices: Vec<FolderChoice>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            client,
            computer,
            platform,
            input,
            choices: folder_choices,
            open: false,
            anchor: None,
            popup_width: None,
            align_right: false,
            focus: cx.focus_handle(),
            browsing: false,
            requested: None,
            page: None,
            parent: None,
            drives: Vec::new(),
            drive_list: false,
            selected: 0,
            return_focus: None,
            loading: false,
            failed: false,
            generation: 0,
            path_error: None,
        }
    }

    pub(crate) fn return_focus(&mut self, focus: Option<FocusHandle>) {
        self.return_focus = focus;
    }

    pub(crate) fn set_popup_width(&mut self, width: Pixels) {
        self.popup_width = Some(width);
    }

    pub(crate) fn set_align_right(&mut self, align_right: bool) {
        self.align_right = align_right;
    }

    pub(crate) fn set_anchor(&mut self, anchor: Bounds<Pixels>, cx: &mut Context<Self>) {
        self.anchor = Some(anchor);
        cx.notify();
    }

    pub(crate) fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.client.supports(&["folders"]) {
            return;
        }
        if self.open {
            self.dismiss(window, cx);
        } else {
            self.open = true;
            self.browsing = false;
            self.selected = 0;
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.client.supports(&["folders"]) {
            return;
        }
        self.open = true;
        self.browsing = true;
        self.focus.focus(window, cx);
        self.load(None, cx);
    }

    pub(crate) fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.loading = false;
        self.generation = self.generation.wrapping_add(1);
        cx.notify();
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(cx);
        self.return_focus
            .clone()
            .unwrap_or_else(|| self.input.read(cx).focus_handle())
            .focus(window, cx);
    }

    fn choose(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.client.valid() {
            self.dismiss(window, cx);
            return;
        }
        if self.browsing
            && (self.loading
                || self.failed
                || !self.page.as_ref().is_some_and(|page| page.path == path))
        {
            return;
        }
        self.input.update(cx, |input, cx| {
            input.reset(path, cx);
            input.set_validation(runner_app::ui::FieldValidation::Valid, cx);
        });
        self.path_error = None;
        self.dismiss(window, cx);
        cx.emit(FolderChosen);
    }

    fn load(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        if self.loading || !self.client.supports(&["folders"]) {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        if self.requested != path {
            self.parent = self
                .page
                .as_ref()
                .filter(|page| {
                    page.folders
                        .iter()
                        .any(|folder| Some(child_path(&page.path, folder, &self.platform)) == path)
                })
                .map(|page| page.path.clone());
        }
        self.browsing = true;
        self.drive_list = false;
        self.requested = path.clone();
        self.page = None;
        self.loading = true;
        self.failed = false;
        self.selected = 0;
        let client = self.client.clone();
        let work = cx.background_spawn(async move { client.folders(path) });
        cx.spawn(async move |weak, cx| {
            let result = work.await;
            let _ = weak.update(cx, |picker, cx| {
                if !picker.open || picker.generation != generation || !picker.client.valid() {
                    return;
                }
                picker.loading = false;
                match result {
                    Ok(page) => {
                        picker.requested = Some(page.path.clone());
                        picker.parent = page.parent.clone();
                        picker.drives = page.drives.clone();
                        picker.page = Some(page);
                    }
                    Err(_) => picker.failed = true,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn anchor(owner: Entity<Self>) -> AnyElement {
        canvas(
            move |bounds, _, cx| {
                let owner = owner.clone();
                cx.defer(move |cx| {
                    owner.update(cx, |picker, cx| {
                        if picker.anchor != Some(bounds) {
                            picker.anchor = Some(bounds);
                            cx.notify();
                        }
                    })
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FolderAction {
    Choices,
    Drives,
    Load(Option<String>),
    Choose(String),
}
impl FolderPicker {
    fn keyboard_actions(&self) -> Vec<FolderAction> {
        if self.loading {
            return vec![FolderAction::Choices];
        }
        if !self.browsing {
            return self
                .choices
                .iter()
                .map(|choice| FolderAction::Choose(choice.path.clone()))
                .chain([FolderAction::Load(None)])
                .collect();
        }
        let mut actions = vec![FolderAction::Choices];
        if self.drive_list {
            actions.extend(
                self.drives
                    .iter()
                    .map(|drive| FolderAction::Load(Some(drive.clone()))),
            );
            return actions;
        }
        actions.extend(self.parent_action());
        if self.failed {
            actions.push(FolderAction::Load(self.requested.clone()));
        }
        if let Some(page) = &self.page {
            actions.extend(page.folders.iter().map(|folder| {
                FolderAction::Load(Some(child_path(&page.path, folder, &self.platform)))
            }));
        }
        if !self.failed {
            if let Some(page) = &self.page {
                actions.push(FolderAction::Choose(page.path.clone()));
            }
        }
        actions
    }
    fn parent_action(&self) -> Option<FolderAction> {
        if self.drive_list {
            return None;
        }
        match &self.parent {
            Some(parent) => Some(FolderAction::Load(Some(parent.clone()))),
            None => (!self.drives.is_empty()).then_some(FolderAction::Drives),
        }
    }
    fn activate(&mut self, action: FolderAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading && action != FolderAction::Choices {
            return;
        }
        match action {
            FolderAction::Choices => {
                self.generation += 1;
                self.loading = false;
                self.browsing = false;
                self.drive_list = false;
                self.selected = 0;
                cx.notify();
            }
            FolderAction::Drives => {
                self.drive_list = true;
                self.selected = 0;
                cx.notify();
            }
            FolderAction::Load(path) => self.load(path, cx),
            FolderAction::Choose(path) => self.choose(path, window, cx),
        }
    }
}

impl FolderPicker {
    fn row(
        &self,
        id: String,
        label: String,
        detail: Option<String>,
        icon: &'static str,
        action: FolderAction,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let disabled = self.loading && action != FolderAction::Choices;
        let selected = self.keyboard_actions().get(self.selected) == Some(&action);
        let root = cx.entity();
        div()
            .id(SharedString::from(id.clone()))
            .debug_selector(move || format!("HOST_FOLDER_ROW:{id}"))
            .flex_none()
            .px_2()
            .py_1()
            .rounded_md()
            .flex()
            .items_center()
            .gap_2()
            .when(!disabled, |row| row.cursor_pointer())
            .when(disabled, |row| row.opacity(0.5))
            .when(selected, |row| row.bg(theme::raised()))
            .hover(|row| row.bg(theme::raised()))
            .child(
                gpui::svg()
                    .path(icon)
                    .size(rems(14. / 16.))
                    .flex_none()
                    .text_color(theme::muted()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().text_size(theme::text_ui()).child(label))
                    .children(detail.map(|detail| {
                        div()
                            .truncate()
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .child(detail)
                    })),
            )
            .on_click(move |_, window, cx| {
                root.update(cx, |picker, cx| picker.activate(action.clone(), window, cx))
            })
            .into_any_element()
    }
}

impl Render for FolderPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(anchor) = self.anchor.filter(|_| self.open && self.client.valid()) else {
            return div().into_any_element();
        };
        let mut rows = Vec::new();
        if self.browsing {
            rows.push(self.row(
                "choices".into(),
                crate::i18n::text("client.folder_choices").into(),
                None,
                "chevron-left.svg",
                FolderAction::Choices,
                cx,
            ));
            let path: SharedString = if self.drive_list {
                crate::i18n::text("client.folder_drives").into()
            } else {
                self.page
                    .as_ref()
                    .map(|page| page.path.as_str())
                    .or(self.requested.as_deref())
                    .unwrap_or_default()
                    .to_owned()
                    .into()
            };
            rows.push(
                div()
                    .px_2()
                    .py_1()
                    .text_size(theme::text_meta())
                    .text_color(theme::muted())
                    .child(path)
                    .into_any_element(),
            );
            if let Some(parent) = self.parent_action() {
                rows.push(self.row(
                    "parent".into(),
                    crate::i18n::text("client.folder_parent").into(),
                    None,
                    "arrow-up.svg",
                    parent,
                    cx,
                ));
            }
            if self.drive_list {
                for (index, drive) in self.drives.iter().enumerate() {
                    rows.push(self.row(
                        format!("drive-{index}"),
                        drive.clone(),
                        None,
                        "folder.svg",
                        FolderAction::Load(Some(drive.clone())),
                        cx,
                    ));
                }
            } else if self.loading {
                rows.push(
                    div()
                        .debug_selector(|| "HOST_FOLDER_LOADING".into())
                        .p_2()
                        .text_size(theme::text_ui())
                        .text_color(theme::muted())
                        .child(crate::i18n::text("client.folder_loading"))
                        .into_any_element(),
                );
            } else if self.failed {
                rows.push(
                    div()
                        .debug_selector(|| "HOST_FOLDER_FAILED".into())
                        .p_2()
                        .text_size(theme::text_ui())
                        .text_color(theme::danger())
                        .child(crate::surfaces::remote_client::label(
                            "client.folder_failed",
                            &self.computer,
                        ))
                        .into_any_element(),
                );
                rows.push(self.row(
                    "retry".into(),
                    crate::i18n::text("ui.retry").into(),
                    None,
                    "rotate-ccw.svg",
                    FolderAction::Load(self.requested.clone()),
                    cx,
                ));
            } else if let Some(page) = &self.page {
                if page.folders.is_empty() {
                    rows.push(
                        div()
                            .debug_selector(|| "HOST_FOLDER_EMPTY".into())
                            .p_2()
                            .text_size(theme::text_ui())
                            .text_color(theme::muted())
                            .child(crate::i18n::text("client.folder_empty"))
                            .into_any_element(),
                    );
                }
                for (index, folder) in page.folders.iter().enumerate() {
                    rows.push(self.row(
                        format!("child-{index}"),
                        folder.clone(),
                        None,
                        "folder.svg",
                        FolderAction::Load(Some(child_path(&page.path, folder, &self.platform))),
                        cx,
                    ));
                }
            }
        } else {
            for project in [true, false] {
                if !self.choices.iter().any(|choice| choice.project == project) {
                    continue;
                }
                rows.push(
                    div()
                        .px_2()
                        .pt_2()
                        .text_size(theme::text_meta())
                        .text_color(theme::faint())
                        .child(crate::i18n::text(if project {
                            "heading.projects"
                        } else {
                            "heading.recents"
                        }))
                        .into_any_element(),
                );
                for (index, choice) in self
                    .choices
                    .iter()
                    .enumerate()
                    .filter(|(_, choice)| choice.project == project)
                {
                    rows.push(self.row(
                        format!("choice-{index}"),
                        choice.name.clone(),
                        Some(choice.path.clone()),
                        "folder.svg",
                        FolderAction::Choose(choice.path.clone()),
                        cx,
                    ));
                }
            }
            rows.push(self.row(
                "browse".into(),
                crate::i18n::text("client.folder_browse").into(),
                None,
                "folder.svg",
                FolderAction::Load(None),
                cx,
            ));
        }
        let mut content = div()
            .debug_selector(|| "HOST_FOLDER_MENU".into())
            .track_focus(&self.focus)
            .key_context("HostFolders")
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .bg(theme::panel())
            .border_1()
            .border_color(theme::border())
            .rounded(rems(6. / 16.))
            .on_key_down(cx.listener(|picker, event: &KeyDownEvent, window, cx| {
                let modifiers = event.keystroke.modifiers;
                let plain_or_shift = !(modifiers.platform
                    || modifiers.control
                    || modifiers.alt
                    || modifiers.function);
                match event.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        picker.dismiss(window, cx);
                    }
                    "tab" if plain_or_shift => {
                        cx.stop_propagation();
                        picker.dismiss(window, cx);
                    }
                    "up" | "down" => {
                        cx.stop_propagation();
                        let count = picker.keyboard_actions().len();
                        if count > 0 {
                            picker.selected = if event.keystroke.key == "up" {
                                (picker.selected + count - 1) % count
                            } else {
                                (picker.selected + 1) % count
                            };
                            cx.notify();
                        }
                    }
                    "enter" | "space" if !event.is_held => {
                        cx.stop_propagation();
                        if let Some(action) =
                            picker.keyboard_actions().get(picker.selected).cloned()
                        {
                            picker.activate(action, window, cx);
                        }
                    }
                    _ => {}
                }
            }))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(theme::text_ui())
                    .text_color(theme::muted())
                    .child(crate::surfaces::remote_client::label(
                        "client.folders_on",
                        &self.computer,
                    )),
            )
            .child(
                div()
                    .id("host-folder-scroll")
                    .max_h(rems(280. / 16.))
                    .overflow_y_scroll()
                    .scrollbar_width(px(0.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(rows),
            );
        if self.browsing {
            let root = cx.entity();
            let path = self
                .page
                .as_ref()
                .filter(|_| !self.failed && !self.drive_list)
                .map(|page| page.path.clone());
            content = content.child(
                div().debug_selector(|| "HOST_FOLDER_USE".into()).child(
                    Button::new("host-folder-use", crate::i18n::text("client.folder_use"))
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Sm)
                        .disabled(self.loading || self.failed || path.is_none())
                        .on_press(move |window, cx| {
                            if let Some(path) = &path {
                                root.update(cx, |picker, cx| {
                                    picker.choose(path.clone(), window, cx)
                                });
                            }
                        }),
                ),
            );
        }
        let root = cx.entity();
        let popup = if self.align_right {
            popup_layer_right_aligned
        } else {
            popup_layer
        };
        popup(
            anchor,
            window,
            self.popup_width.unwrap_or(anchor.size.width),
            content.into_any_element(),
            Rc::new(move |window, cx| root.update(cx, |picker, cx| picker.dismiss(window, cx))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surfaces::remote_client::tests::{
        add_window, choose_host, enable_front_page, fixture,
    };
    use gpui::{TestAppContext, VisualTestContext};
    use runner_core::protocol::project::ProjectScope;

    struct PickerHost(Entity<FolderPicker>);
    impl Render for PickerHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }
    #[test]
    fn pending_listing_blocks_navigation_and_selection_but_back_discards_its_reply() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let window = add_window(&mut cx, &store, temp.path(), "pending-folders");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let picker = window
            .update(&mut cx, |root, _, cx| {
                let input = cx.new(|cx| TextField::new(cx.focus_handle(), "", "", true));
                let client = root.front_page_client(cx);
                cx.new(|cx| {
                    FolderPicker::new(
                        client,
                        "Host".into(),
                        "windows".into(),
                        input,
                        Vec::new(),
                        cx,
                    )
                })
            })
            .unwrap();
        picker.update(&mut cx, |picker, cx| {
            picker.set_anchor(
                Bounds {
                    origin: point(px(40.), px(40.)),
                    size: size(px(360.), px(32.)),
                },
                cx,
            )
        });
        let window = cx.add_window(|_, _| PickerHost(picker.clone()));
        window
            .update(&mut cx, |_, window, cx| {
                picker.update(cx, |picker, cx| {
                    picker.browse(window, cx);
                    assert!(picker.loading);
                    assert_eq!(picker.keyboard_actions().len(), 1);
                    assert!(picker.keyboard_actions()[0] == FolderAction::Choices);
                    picker.activate(FolderAction::Load(Some("other".into())), window, cx);
                    picker.choose("not-listed".into(), window, cx);
                    assert_eq!(picker.requested, None);
                    assert!(picker.input.read(cx).text().is_empty());
                    picker.activate(FolderAction::Choices, window, cx);
                    assert!(!picker.loading);
                    assert!(!picker.browsing);
                })
            })
            .unwrap();
        cx.run_until_parked();
        picker.read_with(&cx, |picker, _| {
            assert!(picker.page.is_none());
            assert!(!picker.browsing);
        });
        assert_eq!(fake.request_count("folders"), 1);
        fake.queue_result(
            "folders",
            Err(runner_core::protocol::ClientError::msg("cannot list")),
        );
        window
            .update(&mut cx, |_, window, cx| {
                picker.update(cx, |picker, cx| picker.browse(window, cx))
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |_, window, cx| {
                picker.update(cx, |picker, cx| {
                    assert!(picker.failed);
                    assert!(!picker
                        .keyboard_actions()
                        .iter()
                        .any(|action| matches!(action, FolderAction::Choose(_))));
                    picker.choose("unlisted-folder".into(), window, cx);
                    assert!(picker.open);
                    assert!(picker.input.read(cx).text().is_empty());
                })
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();
        let menu = visual.debug_bounds("HOST_FOLDER_MENU").unwrap();
        assert_eq!(
            menu.size.width,
            picker.read_with(&visual, |picker, _| picker.anchor.unwrap().size.width)
        );
        let use_folder = visual.debug_bounds("HOST_FOLDER_USE").unwrap();
        visual.simulate_click(use_folder.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("HOST_FOLDER_FAILED").is_some());
        assert_eq!(fake.request_count("folders"), 2);
        let retry = visual.debug_bounds("HOST_FOLDER_ROW:retry").unwrap();
        visual.simulate_click(retry.center(), Default::default());
        visual.run_until_parked();
        assert_eq!(fake.request_count("folders"), 3);
        window
            .update(&mut visual, |_, window, cx| {
                picker.update(cx, |picker, cx| {
                    assert!(picker.page.as_ref().unwrap().folders.is_empty());
                    let path = picker.page.as_ref().unwrap().path.clone();
                    assert!(picker
                        .keyboard_actions()
                        .contains(&FolderAction::Choose(path.clone())));
                    picker.choose(path.clone(), window, cx);
                    assert_eq!(picker.input.read(cx).text(), path);
                    assert!(!picker.open);
                })
            })
            .unwrap();
    }

    #[test]
    fn parent_of_a_windows_drive_root_lists_the_host_drives() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let window = add_window(&mut cx, &store, temp.path(), "drive-folders");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let picker = window
            .update(&mut cx, |root, _, cx| {
                let input = cx.new(|cx| TextField::new(cx.focus_handle(), "", "", true));
                let client = root.front_page_client(cx);
                cx.new(|cx| {
                    FolderPicker::new(client, "Host".into(), "windows".into(), input, vec![], cx)
                })
            })
            .unwrap();
        picker.update(&mut cx, |picker, cx| {
            picker.set_anchor(
                Bounds {
                    origin: point(px(40.), px(40.)),
                    size: size(px(360.), px(32.)),
                },
                cx,
            )
        });
        let drives = serde_json::json!(["C:\\", "D:\\"]);
        fake.queue_result(
            "folders",
            Ok(serde_json::json!({"path":"C:\\","parent":null,"folders":["Users"],"drives":drives})),
        );
        fake.queue_result(
            "folders",
            Ok(serde_json::json!({"path":"D:\\","parent":null,"folders":["Work"],"drives":drives})),
        );
        let window = cx.add_window(|_, _| PickerHost(picker.clone()));
        window
            .update(&mut cx, |_, window, cx| {
                picker.update(cx, |picker, cx| picker.browse(window, cx))
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();
        let actions = picker.read_with(&visual, |picker, _| picker.keyboard_actions());
        assert_eq!(actions[1], FolderAction::Drives);
        assert!(actions.contains(&FolderAction::Choose("C:\\".into())));

        let parent = visual.debug_bounds("HOST_FOLDER_ROW:parent").unwrap();
        visual.simulate_click(parent.center(), Default::default());
        visual.run_until_parked();
        assert_eq!(
            picker.read_with(&visual, |picker, _| picker.keyboard_actions()),
            [
                FolderAction::Choices,
                FolderAction::Load(Some("C:\\".into())),
                FolderAction::Load(Some("D:\\".into())),
            ]
        );
        assert!(visual.debug_bounds("HOST_FOLDER_ROW:parent").is_none());
        let use_folder = visual.debug_bounds("HOST_FOLDER_USE").unwrap();
        visual.simulate_click(use_folder.center(), Default::default());
        visual.run_until_parked();
        picker.read_with(&visual, |picker, cx| {
            assert!(picker.open);
            assert!(picker.input.read(cx).text().is_empty());
        });

        let d = visual.debug_bounds("HOST_FOLDER_ROW:drive-1").unwrap();
        visual.simulate_click(d.center(), Default::default());
        visual.run_until_parked();
        let requests = crate::surfaces::remote_client::tests::action_trace(&fake, "folders");
        assert_eq!(requests.last().unwrap()["path"], "D:\\");
        assert!(visual.debug_bounds("HOST_FOLDER_ROW:parent").is_some());
        let use_folder = visual.debug_bounds("HOST_FOLDER_USE").unwrap();
        visual.simulate_click(use_folder.center(), Default::default());
        visual.run_until_parked();
        picker.read_with(&visual, |picker, cx| {
            assert!(!picker.open);
            assert_eq!(picker.input.read(cx).text(), "D:\\");
        });
    }

    #[test]
    fn launcher_change_menu_has_a_readable_width_and_aligns_to_the_link_right_edge() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let window = add_window(&mut cx, &store, temp.path(), "launcher-menu-width");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |root, window, cx| {
                root.open_launcher_page(
                    ProjectScope::Root,
                    crate::surfaces::start_chat::launcher::Step::Start,
                    false,
                    window,
                    cx,
                );
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        for zoom in [1., 1.5] {
            window
                .update(&mut visual, |root, window, cx| {
                    root.set_zoom(zoom, window, cx)
                })
                .unwrap();
            visual.run_until_parked();
            let change = visual.debug_bounds("LAUNCHER_CHANGE").unwrap();
            visual.simulate_click(change.center(), Default::default());
            visual.run_until_parked();
            let menu = visual.debug_bounds("HOST_FOLDER_MENU").unwrap();
            assert_eq!(menu.size.width, px(320. * zoom));
            assert!((menu.right() - change.right()).abs() <= px(1.));
            visual.simulate_resize(size(px(400.), px(900.)));
            visual.run_until_parked();
            let menu = visual.debug_bounds("HOST_FOLDER_MENU").unwrap();
            let edge = px(8. * zoom);
            assert_eq!(menu.size.width, px(320. * zoom).min(px(400.) - edge * 2.));
            assert!(
                menu.left() >= px(0.) && menu.right() <= px(400.),
                "zoom {zoom}: {menu:?}"
            );
            visual.simulate_resize(size(px(1440.), px(900.)));
            visual.run_until_parked();
            let change = visual.debug_bounds("LAUNCHER_CHANGE").unwrap();
            visual.simulate_click(change.center(), Default::default());
            visual.run_until_parked();
            assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_none());
        }
    }

    #[test]
    fn new_project_menu_has_a_readable_width_independent_of_the_plus_anchor() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for zoom in [1., 1.5] {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            enable_front_page(&fake);
            store.update(&mut cx, |store, _| store.settings.app_zoom = zoom);
            let window = add_window(&mut cx, &store, temp.path(), "project-menu-width");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.run_until_parked();
            let plus = visual.debug_bounds("SIDEBAR_NEW_PROJECT").unwrap();
            visual.simulate_click(plus.center(), Default::default());
            visual.run_until_parked();
            let browse = visual
                .debug_bounds("SIDEBAR_PROJECT_EDITOR_BROWSE")
                .unwrap();
            visual.simulate_click(browse.center(), Default::default());
            visual.run_until_parked();
            let menu = visual.debug_bounds("HOST_FOLDER_MENU").unwrap();
            assert!(plus.size.width <= px(32. * zoom));
            assert_eq!(menu.size.width, px(320. * zoom));
            assert_eq!(menu.left(), browse.left());
            assert!(visual.debug_bounds("HOST_FOLDER_EMPTY").is_some());
            window
                .read_with(&visual, |root, cx| {
                    let picker = root
                        .front_page_sidebar()
                        .read(cx)
                        .project_folder_picker()
                        .unwrap();
                    let picker = picker.read(cx);
                    assert_eq!(picker.anchor.unwrap().size, browse.size);
                })
                .unwrap();
        }
    }
}
