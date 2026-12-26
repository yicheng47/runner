//! Settings → Panes → Files: standalone Enable Files switch, independent
//! File tree and Changes view switches, plus Tree and Viewer options shared
//! across peer Files panes and Mission / archived rails (board `fSpSu` at
//! `fe8a79f`: `akGO2` enabled, `X4Vb4` switch, `GIn9S` off).

use super::*;

use gpui::Div;

use crate::app_settings::{DiffViewMode, MarkdownOpenAs, TerminalFontFamily};
use crate::file_icons::{self, IconSet};

pub(super) fn file_icon_options() -> Vec<SelectOption> {
    IconSet::ALL
        .into_iter()
        .map(|set| {
            SelectOption::new(set.key(), set.label())
                .leading(SelectLeading::new(
                    format!("icons-{}", set.key()),
                    move |_| icon_samples(set),
                ))
                .without_description()
        })
        .collect()
}

/// A plain folder, a Rust file and a Markdown file in `set`, as the tree
/// draws them; names a theme gives a special icon, such as `src` or
/// `README.md`, would not show the set's ordinary ones.
fn icon_samples(set: IconSet) -> AnyElement {
    let dark = !theme::active_variant().is_light();
    let samples = [
        (
            file_icons::folder_icon(set, dark, "unnamed-folder", false),
            true,
        ),
        (file_icons::file_icon(set, dark, "main.rs"), false),
        (file_icons::file_icon(set, dark, "notes.md"), false),
    ];
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.))
        .children(samples.into_iter().map(|(icon, folder)| {
            match icon {
                Some(icon) if icon.monochrome => svg()
                    .flex_none()
                    .size(px(14.))
                    .path(icon.path)
                    .text_color(theme::muted())
                    .into_any_element(),
                Some(icon) => gpui::img(gpui::ImageSource::Resource(gpui::Resource::Embedded(
                    icon.path,
                )))
                .flex_none()
                .size(px(14.))
                .into_any_element(),
                None => svg()
                    .flex_none()
                    .size(px(14.))
                    .path(if folder {
                        "folder.svg"
                    } else {
                        "file-text.svg"
                    })
                    .text_color(theme::muted())
                    .into_any_element(),
            }
        }))
        .into_any_element()
}

/// Same as terminal, then the terminal's Bundled and Installed lists, with
/// a saved font that is not installed kept at the end.
pub(super) fn files_font_options(
    family: Option<&TerminalFontFamily>,
    cx: &App,
) -> Vec<SelectOption> {
    let mut options = vec![SelectOption::new(
        "",
        crate::i18n::message("side_panel.same_as_terminal"),
    )];
    options.extend(terminal_font_options(
        family.unwrap_or(&TerminalFontFamily::default()),
        cx,
    ));
    options
}

pub(super) fn files_font_value(family: Option<&TerminalFontFamily>) -> String {
    family.map_or_else(String::new, |family| family.family().to_owned())
}

pub(super) fn markdown_open_as_options() -> Vec<SelectOption> {
    MarkdownOpenAs::ALL
        .into_iter()
        .map(|mode| {
            SelectOption::new(
                mode.key(),
                crate::i18n::message(match mode {
                    MarkdownOpenAs::Rendered => "side_panel.rendered",
                    MarkdownOpenAs::Source => "side_panel.source",
                }),
            )
        })
        .collect()
}

fn section_heading(label: &'static str, selector: &'static str) -> Div {
    div()
        .debug_selector(move || selector.into())
        .text_size(theme::text_heading())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text())
        .child(crate::i18n::text(label))
}

/// Names `element` for tests, recording its fill for the theme snapshots.
pub(super) fn snapshot(id: &'static str, element: Div) -> Div {
    #[cfg(test)]
    let element = crate::theme_snapshot::record_fill(id, element);
    element.debug_selector(move || id.into())
}

fn page_note(text: impl Into<SharedString>) -> Div {
    div()
        .px_1()
        .text_size(theme::text_ui())
        .text_color(theme::faint())
        .child(text.into())
}

impl NativeRoot {
    fn render_enable_files_card(&self, settings: &AppSettings, cx: &mut Context<Self>) -> Div {
        let enabled = settings.files_pane_enabled();
        let subtitle = if enabled {
            "side_panel.enable_files_on_description"
        } else {
            "side_panel.enable_files_off_description"
        };
        let root = cx.entity();
        div()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(rems(12. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .map(|card| snapshot("SETTINGS_ENABLE_FILES_CARD", card))
            .child(
                div()
                    .debug_selector(|| "SETTINGS_ENABLE_FILES".into())
                    .child(
                        SettingsRow::new(
                            crate::i18n::text("side_panel.enable_files"),
                            div()
                                .flex_none()
                                .debug_selector(|| "SETTINGS_ENABLE_FILES_TOGGLE".into())
                                .child(Toggle::new("settings-enable-files", enabled).on_change(
                                    move |on, _, cx| {
                                        root.update(cx, |this, cx| {
                                            this.set_files_pane_enabled(on, cx);
                                        });
                                    },
                                )),
                        )
                        .subtitle(crate::i18n::text(subtitle)),
                    ),
            )
    }

    fn render_views_section(&self, settings: &AppSettings, cx: &mut Context<Self>) -> Div {
        let view_row = |id: &'static str,
                        title: &'static str,
                        description: &'static str,
                        on: bool,
                        apply: fn(&mut AppSettings, bool) -> bool,
                        cx: &mut Context<Self>| {
            let root = cx.entity();
            div()
                .debug_selector(move || id.to_uppercase().replace('-', "_"))
                .child(
                    SettingsRow::new(
                        crate::i18n::text(title),
                        div()
                            .flex_none()
                            .debug_selector(move || {
                                format!("{}_TOGGLE", id.to_uppercase().replace('-', "_"))
                            })
                            .child(Toggle::new(id, on).on_change(move |on, _, cx| {
                                root.update(cx, |this, cx| this.set_side_panel_view(cx, apply, on));
                            })),
                    )
                    .subtitle(crate::i18n::text(description)),
                )
                .into_any_element()
        };
        let files_row = view_row(
            "settings-files-view",
            "side_panel.file_tree",
            "side_panel.files_description",
            settings.files_view,
            AppSettings::set_files_view_enabled,
            cx,
        );
        let changes_row = view_row(
            "settings-changes-view",
            "ui.changes",
            "side_panel.changes_description",
            settings.changes_view,
            AppSettings::set_changes_view_enabled,
            cx,
        );
        let views_card = div()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(rems(12. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .map(|card| snapshot("SETTINGS_SIDE_PANEL_SURFACES", card))
            .child(files_row)
            .child(
                div()
                    .border_t_1()
                    .border_color(theme::border())
                    .child(changes_row),
            );

        div()
            .flex()
            .flex_col()
            .gap(rems(14. / 16.))
            .child(section_heading(
                "side_panel.surfaces",
                "SETTINGS_SIDE_PANEL_SURFACES_HEADING",
            ))
            .child(views_card)
    }

    pub(super) fn render_files_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = self.settings(cx).clone();
        let files_enabled = settings.files_pane_enabled();
        let enable_card = self.render_enable_files_card(&settings, cx);
        let footnote = page_note(crate::i18n::text("side_panel.open_in_note"))
            .debug_selector(|| "SETTINGS_FILES_OPEN_IN_NOTE".into());

        let enabled_sections = files_enabled.then(|| {
            let views_section = self.render_views_section(&settings, cx);
            let size = settings.files_font_size();
            let step = |delta: i32, cx: &mut Context<Self>| -> StepHandler {
                let root = cx.entity();
                Rc::new(move |_, cx| {
                    root.update(cx, |this, cx| {
                        // The size now, which another window may have changed
                        // since this page drew.
                        let size = this.settings(cx).files_font_size();
                        let size = (size as i32 + delta)
                            .clamp(TERMINAL_FONT_SIZE_MIN as i32, TERMINAL_FONT_SIZE_MAX as i32)
                            as u16;
                        this.set_files_font_size(size, cx);
                    })
                })
            };
            let stepper = Stepper::new(
                "settings-files-font-size",
                64.,
                div()
                    .flex()
                    .items_center()
                    .gap(rems(3. / 16.))
                    .font_family(theme::UI_MONOSPACE_FONT)
                    .child(
                        div()
                            .debug_selector(move || {
                                format!("SETTINGS_FILES_FONT_SIZE_VALUE {size}")
                            })
                            .text_size(theme::text_ui())
                            .font_weight(FontWeight::MEDIUM)
                            .child(size.to_string()),
                    )
                    .child(
                        div()
                            .text_size(theme::text_caption())
                            .text_color(theme::faint())
                            .child("px"),
                    ),
                step(-1, cx),
                step(1, cx),
            )
            .decrement_disabled(size <= TERMINAL_FONT_SIZE_MIN)
            .increment_disabled(size >= TERMINAL_FONT_SIZE_MAX);
            let size_control = div()
                .debug_selector(|| "SETTINGS_FILES_FONT_SIZE".into())
                .child(stepper);
            let diff_mode = settings.changes_diff_mode;
            let unified_root = cx.entity();
            let split_root = unified_root.clone();
            let diff_layout_control = SegmentedControl::new([
                SegmentOption::new(
                    "settings-files-diff-layout-unified",
                    crate::i18n::text("changes.unified"),
                    diff_mode == DiffViewMode::Unified,
                    move |_, cx| {
                        unified_root.update(cx, |this, cx| {
                            this.set_changes_diff_mode(DiffViewMode::Unified, cx);
                        });
                    },
                )
                .debug_selector("SETTINGS_FILES_DIFF_LAYOUT_UNIFIED"),
                SegmentOption::new(
                    "settings-files-diff-layout-split",
                    crate::i18n::text("changes.split"),
                    diff_mode == DiffViewMode::Split,
                    move |_, cx| {
                        split_root.update(cx, |this, cx| {
                            this.set_changes_diff_mode(DiffViewMode::Split, cx);
                        });
                    },
                )
                .debug_selector("SETTINGS_FILES_DIFF_LAYOUT_SPLIT"),
            ])
            .debug_selector("SETTINGS_FILES_DIFF_LAYOUT");

            let tree_section = div()
                .flex()
                .flex_col()
                .gap(rems(14. / 16.))
                .child(section_heading(
                    "side_panel.tree",
                    "SETTINGS_FILES_TREE_HEADING",
                ))
                .child(SettingsCard::new(vec![SettingsRow::new(
                    crate::i18n::text("side_panel.file_icons"),
                    div()
                        .debug_selector(|| "SETTINGS_FILE_ICONS".into())
                        .child(self.settings_page.file_icons.clone()),
                )
                .subtitle(crate::i18n::text("side_panel.file_icons_description"))
                .into_any_element()]));
            let viewer_section = div()
                .flex()
                .flex_col()
                .gap(rems(14. / 16.))
                .child(section_heading(
                    "side_panel.viewer",
                    "SETTINGS_FILES_VIEWER_HEADING",
                ))
                .child(SettingsCard::new(vec![
                    SettingsRow::new(
                        crate::i18n::text("side_panel.font"),
                        div()
                            .debug_selector(|| "SETTINGS_FILES_FONT".into())
                            .child(self.settings_page.files_font.clone()),
                    )
                    .subtitle(crate::i18n::text("side_panel.font_description"))
                    .into_any_element(),
                    SettingsRow::new(crate::i18n::text("side_panel.font_size"), size_control)
                        .subtitle(crate::i18n::text("side_panel.font_size_description"))
                        .into_any_element(),
                    SettingsRow::new(
                        crate::i18n::text("side_panel.markdown_open_as"),
                        div()
                            .debug_selector(|| "SETTINGS_MARKDOWN_OPEN_AS".into())
                            .child(self.settings_page.markdown_open_as.clone()),
                    )
                    .subtitle(crate::i18n::text("side_panel.markdown_open_as_description"))
                    .into_any_element(),
                    SettingsRow::new(
                        crate::i18n::text("side_panel.diff_layout"),
                        diff_layout_control,
                    )
                    .subtitle(crate::i18n::text("side_panel.diff_layout_description"))
                    .into_any_element(),
                ]));
            [views_section, tree_section, viewer_section]
        });

        div()
            .flex()
            .flex_col()
            .gap_5()
            .debug_selector(|| "SETTINGS_FILES_PANE".into())
            .child(PaneHeader::new(
                crate::i18n::text("ui.files"),
                crate::i18n::text("side_panel.files_page_description"),
            ))
            .child(enable_card)
            .when_some(enabled_sections, |pane, sections| pane.children(sections))
            .child(footnote)
            .into_any_element()
    }

    pub(crate) fn set_files_pane_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.update_app_settings(cx, true, |settings| {
            settings.set_files_pane_enabled(enabled)
        }) {
            cx.notify();
        }
    }

    fn set_side_panel_view(
        &mut self,
        cx: &mut Context<Self>,
        apply: fn(&mut AppSettings, bool) -> bool,
        on: bool,
    ) {
        if self.update_app_settings(cx, true, |settings| apply(settings, on)) {
            cx.notify();
        }
    }

    fn set_files_font_size(&mut self, size: u16, cx: &mut Context<Self>) {
        if self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.files_font_size, Some(size))
        }) {
            cx.notify();
        }
    }

    pub(crate) fn set_changes_diff_mode(&mut self, mode: DiffViewMode, cx: &mut Context<Self>) {
        if self.update_app_settings(cx, true, |settings| {
            update_if_changed(&mut settings.changes_diff_mode, mode)
        }) {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{testing::with_locale, Locale};
    use crate::theme::ThemeIntent;
    use crate::theme_snapshot::{assert_fill_color, ThemeGuard};
    use gpui::{size, Modifiers, TestAppContext, VisualTestContext, WindowHandle};

    struct Page {
        _temp: tempfile::TempDir,
        _cx: TestAppContext,
        store: Entity<crate::app_store::AppStore>,
        host: WindowHandle<NativeRoot>,
        visual: VisualTestContext,
    }

    impl Page {
        fn new(pane: SettingsPane, intent: ThemeIntent) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            store.update(&mut cx, |store, _| store.settings.app_theme = intent);
            let host = cx.add_window(|window, cx| {
                NativeRoot::new(
                    "side-panel-settings".into(),
                    temp.path().join("logs"),
                    None,
                    None,
                    store.clone(),
                    window,
                    cx,
                )
            });
            let mut visual = VisualTestContext::from_window(host.into(), &cx);
            visual.simulate_resize(size(px(1440.), px(900.)));
            host.update(&mut visual, |root, window, cx| {
                root.enter_settings_pane(pane, window, cx)
            })
            .unwrap();
            visual.run_until_parked();
            visual.refresh().unwrap();
            visual.run_until_parked();
            Self {
                _temp: temp,
                _cx: cx,
                store,
                host,
                visual,
            }
        }

        fn has(&mut self, selector: &'static str) -> bool {
            self.visual.debug_bounds(selector).is_some()
        }

        fn click(&mut self, selector: &'static str) {
            let bounds = self
                .visual
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing {selector}"));
            self.visual
                .simulate_click(bounds.center(), Modifiers::default());
            self.visual.run_until_parked();
        }

        fn settings(&mut self) -> AppSettings {
            self.store
                .read_with(&self.visual, |store, _| store.settings.clone())
        }

        fn nav_label(&mut self, pane: SettingsPane) -> String {
            self.host
                .read_with(&self.visual, |_, _| pane.label().to_owned())
                .unwrap()
        }
    }

    #[test]
    fn the_files_page_offers_workspace_tool_toggles_without_global_sidebar_switch() {
        let _theme = ThemeGuard::new();
        for locale in [Locale::English, Locale::SimplifiedChinese] {
            with_locale(locale, || {
                for intent in [ThemeIntent::Dark, ThemeIntent::Light] {
                    let mut page = Page::new(SettingsPane::Files, intent);
                    assert_eq!(
                        page.nav_label(SettingsPane::Files),
                        if locale == Locale::English {
                            "Files"
                        } else {
                            "文件"
                        }
                    );
                    for selector in [
                        "SETTINGS_FILES_PANE",
                        "SETTINGS_ENABLE_FILES_CARD",
                        "SETTINGS_ENABLE_FILES",
                        "SETTINGS_ENABLE_FILES_TOGGLE",
                        "SETTINGS_SIDE_PANEL_SURFACES_HEADING",
                        "SETTINGS_FILES_VIEW_TOGGLE",
                        "SETTINGS_CHANGES_VIEW_TOGGLE",
                        "SETTINGS_FILES_TREE_HEADING",
                        "SETTINGS_FILES_VIEWER_HEADING",
                        "SETTINGS_FILES_OPEN_IN_NOTE",
                    ] {
                        assert!(page.has(selector), "{selector}");
                    }
                    for absent in [
                        "SETTINGS_SHOW_SIDE_PANEL_TOGGLE",
                        "SETTINGS_SIDE_PANEL_PANE",
                        "SETTINGS_INFO_VIEW_TOGGLE",
                        "SETTINGS_INFO_VIEW_KEY",
                        "SETTINGS_FILES_VIEW_KEY",
                        "SETTINGS_CHANGES_VIEW_KEY",
                    ] {
                        assert!(!page.has(absent), "{absent} should be removed");
                    }
                    assert_fill_color(
                        &mut page.visual,
                        "SETTINGS_ENABLE_FILES_CARD",
                        Some(theme::panel()),
                    );
                    assert_fill_color(
                        &mut page.visual,
                        "SETTINGS_SIDE_PANEL_SURFACES",
                        Some(theme::panel()),
                    );

                    // 1. Turning off File tree leaves Changes-only active (still enabled).
                    page.click("SETTINGS_FILES_VIEW_TOGGLE");
                    assert!(!page.settings().files_view);
                    assert!(page.settings().changes_view);
                    assert!(page.settings().files_pane_enabled());
                    assert!(page.has("SETTINGS_SIDE_PANEL_SURFACES"));

                    // 2. Turning off the final view (Changes) reflects in Enable Files,
                    //    hides Views/Tree/Viewer, keeps Enable Files + footnote visible,
                    //    and remembers Changes-only for re-enable.
                    page.click("SETTINGS_CHANGES_VIEW_TOGGLE");
                    assert!(!page.settings().files_view && !page.settings().changes_view);
                    assert!(!page.settings().files_pane_enabled());
                    assert!(page.has("SETTINGS_ENABLE_FILES_TOGGLE"));
                    assert!(page.has("SETTINGS_FILES_OPEN_IN_NOTE"));
                    for hidden in [
                        "SETTINGS_SIDE_PANEL_SURFACES_HEADING",
                        "SETTINGS_SIDE_PANEL_SURFACES",
                        "SETTINGS_FILES_VIEW_TOGGLE",
                        "SETTINGS_CHANGES_VIEW_TOGGLE",
                        "SETTINGS_FILES_TREE_HEADING",
                        "SETTINGS_FILES_VIEWER_HEADING",
                    ] {
                        assert!(!page.has(hidden), "{hidden} should hide when Files is off");
                    }

                    // 3. Turning Enable Files back on restores Changes-only and reveals sections.
                    page.click("SETTINGS_ENABLE_FILES_TOGGLE");
                    assert!(!page.settings().files_view && page.settings().changes_view);
                    assert!(page.settings().files_pane_enabled());
                    assert!(page.has("SETTINGS_SIDE_PANEL_SURFACES"));
                    assert!(page.has("SETTINGS_FILES_TREE_HEADING"));
                    assert!(page.has("SETTINGS_FILES_VIEWER_HEADING"));

                    // 4. Master off/on round trip on File-tree-only preserves custom settings.
                    page.click("SETTINGS_FILES_VIEW_TOGGLE");
                    page.click("SETTINGS_CHANGES_VIEW_TOGGLE");
                    assert!(page.settings().files_view && !page.settings().changes_view);
                    page.click("SETTINGS_FILES_DIFF_LAYOUT_SPLIT");
                    page.host
                        .update(&mut page.visual, |root, _, cx| {
                            root.set_files_font_size(16, cx);
                        })
                        .unwrap();
                    page.visual.run_until_parked();
                    page.click("SETTINGS_ENABLE_FILES_TOGGLE");
                    assert!(!page.settings().files_pane_enabled());
                    assert!(!page.has("SETTINGS_FILES_VIEWER_HEADING"));
                    assert!(page.has("SETTINGS_FILES_OPEN_IN_NOTE"));
                    page.click("SETTINGS_ENABLE_FILES_TOGGLE");
                    let restored = page.settings();
                    assert!(restored.files_view && !restored.changes_view);
                    assert_eq!(restored.changes_diff_mode, DiffViewMode::Split);
                    assert_eq!(restored.files_font_size, Some(16));
                    assert_eq!(restored.files_disabled_views, None);

                    // 5. Turn both on, then verify default-to-both-on when disabled with no saved choice.
                    page.store.update(&mut page.visual, |store, cx| {
                        store.update_settings(
                            |s| {
                                s.files_view = false;
                                s.changes_view = false;
                                s.files_disabled_views = None;
                                true
                            },
                            false,
                            cx,
                        );
                    });
                    page.visual.run_until_parked();
                    assert!(!page.has("SETTINGS_SIDE_PANEL_SURFACES"));
                    page.click("SETTINGS_ENABLE_FILES_TOGGLE");
                    assert!(page.settings().files_view && page.settings().changes_view);
                }
            });
        }
    }

    #[test]
    fn the_files_page_sets_every_option_and_the_size_offers_no_reset() {
        let _theme = ThemeGuard::new();
        for locale in [Locale::English, Locale::SimplifiedChinese] {
            with_locale(locale, || {
                for intent in [ThemeIntent::Dark, ThemeIntent::Light] {
                    let mut page = Page::new(SettingsPane::Files, intent);
                    assert_eq!(
                        page.nav_label(SettingsPane::Files),
                        if locale == Locale::English {
                            "Files"
                        } else {
                            "文件"
                        }
                    );
                    for selector in [
                        "SETTINGS_FILES_PANE",
                        "SETTINGS_FILES_TREE_HEADING",
                        "SETTINGS_FILE_ICONS",
                        "SETTINGS_FILES_VIEWER_HEADING",
                        "SETTINGS_FILES_FONT",
                        "SETTINGS_MARKDOWN_OPEN_AS",
                        "SETTINGS_FILES_DIFF_LAYOUT",
                        "SETTINGS_FILES_DIFF_LAYOUT_UNIFIED",
                        "SETTINGS_FILES_DIFF_LAYOUT_SPLIT",
                    ] {
                        assert!(page.has(selector), "{selector}");
                    }
                    assert_eq!(page.settings().changes_diff_mode, DiffViewMode::Unified);
                    page.click("SETTINGS_FILES_DIFF_LAYOUT_SPLIT");
                    assert_eq!(page.settings().changes_diff_mode, DiffViewMode::Split);
                    page.click("SETTINGS_FILES_DIFF_LAYOUT_UNIFIED");
                    assert_eq!(page.settings().changes_diff_mode, DiffViewMode::Unified);
                    let icons = page.visual.debug_bounds("SETTINGS_FILE_ICONS").unwrap();
                    assert!(
                        icons.size.width >= px(199.),
                        "room for Catppuccin beside its samples: {icons:?}"
                    );

                    assert!(
                        !page.has("SETTINGS_FILES_SINGLE_CLICK_TOGGLE"),
                        "every open keeps its tab, with no setting"
                    );
                    assert!(
                        !page.has("SETTINGS_FILES_HIGHLIGHTING_TOGGLE"),
                        "code is always highlighted, with no setting"
                    );

                    page.host
                        .update(&mut page.visual, |root, _, cx| {
                            root.set_files_font_size(15, cx)
                        })
                        .unwrap();
                    page.visual.run_until_parked();
                    assert!(page.has("SETTINGS_FILES_FONT_SIZE_VALUE 15"));
                    assert_eq!(page.settings().files_font_size, Some(15));
                    assert!(
                        !page.has("SETTINGS_FILES_FONT_SIZE_RESET"),
                        "a changed size has no Reset to return to the terminal's"
                    );

                    for (selection, value) in [
                        (SettingsSelection::FileIcons, "material"),
                        (SettingsSelection::FilesFont, "Menlo"),
                        (SettingsSelection::MarkdownOpenAs, "source"),
                    ] {
                        page.host
                            .update(&mut page.visual, |root, window, cx| {
                                root.apply_settings_selection(selection, value, window, cx)
                            })
                            .unwrap();
                    }
                    let settings = page.settings();
                    assert_eq!(settings.file_icons, IconSet::Material);
                    assert_eq!(
                        settings.files_font_family,
                        Some(TerminalFontFamily::new("Menlo"))
                    );
                    assert_eq!(settings.markdown_open_as, MarkdownOpenAs::Source);
                    page.host
                        .update(&mut page.visual, |root, window, cx| {
                            root.apply_settings_selection(
                                SettingsSelection::FilesFont,
                                "",
                                window,
                                cx,
                            )
                        })
                        .unwrap();
                    assert_eq!(page.settings().files_font_family, None, "Same as terminal");
                }
            });
        }
    }

    #[test]
    fn the_files_page_in_another_window_follows_changes_made_here() {
        let _theme = ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let window = |name: &'static str, cx: &mut TestAppContext| {
            let store = store.clone();
            let logs = temp.path().join(name);
            let host = cx.add_window(move |window, cx| {
                NativeRoot::new(name.into(), logs, None, None, store, window, cx)
            });
            let visual = VisualTestContext::from_window(host.into(), cx);
            visual.simulate_resize(size(px(1440.), px(900.)));
            visual.run_until_parked();
            (host, visual)
        };
        let (here, mut here_visual) = window("here", &mut cx);
        let (there, mut there_visual) = window("there", &mut cx);
        there
            .update(&mut there_visual, |root, window, cx| {
                root.enter_settings_pane(SettingsPane::Files, window, cx)
            })
            .unwrap();
        there_visual.run_until_parked();
        assert!(there_visual.debug_bounds("SETTINGS_FILES_PANE").is_some());

        here.update(&mut here_visual, |root, window, cx| {
            for (selection, value) in [
                (SettingsSelection::FileIcons, "material"),
                (SettingsSelection::FilesFont, "Menlo"),
                (SettingsSelection::MarkdownOpenAs, "source"),
            ] {
                root.apply_settings_selection(selection, value, window, cx);
            }
            root.set_files_font_size(15, cx);
            root.set_changes_diff_mode(DiffViewMode::Split, cx);
        })
        .unwrap();
        here_visual.run_until_parked();
        there_visual.run_until_parked();
        assert_eq!(
            store.read_with(&there_visual, |store, _| store.settings.changes_diff_mode),
            DiffViewMode::Split
        );

        let values = there
            .read_with(&there_visual, |root, cx| {
                [
                    root.settings_page.file_icons.read(cx).value().to_owned(),
                    root.settings_page.files_font.read(cx).value().to_owned(),
                    root.settings_page
                        .markdown_open_as
                        .read(cx)
                        .value()
                        .to_owned(),
                ]
            })
            .unwrap();
        assert_eq!(values, ["material", "Menlo", "source"]);
        assert!(
            there_visual
                .debug_bounds("SETTINGS_FILES_FONT_SIZE_VALUE 15")
                .is_some(),
            "the visible page redraws with the size set elsewhere"
        );

        // A step there starts from the size set here, not the one it drew.
        here.update(&mut here_visual, |root, _, cx| {
            root.set_files_font_size(18, cx)
        })
        .unwrap();
        let stepper = there_visual
            .debug_bounds("SETTINGS_FILES_FONT_SIZE")
            .unwrap();
        there_visual.simulate_click(
            gpui::point(stepper.right() - px(6.), stepper.center().y),
            Modifiers::default(),
        );
        there_visual.run_until_parked();
        assert_eq!(
            store.read_with(&there_visual, |store, _| store.settings.files_font_size),
            Some(19)
        );
    }

    #[test]
    fn the_font_list_puts_same_as_terminal_first_and_keeps_a_missing_saved_font() {
        let cx = TestAppContext::single();
        cx.update(|cx| {
            let options = files_font_options(None, cx);
            assert_eq!(options[0].value, "");
            assert_eq!(options[1].value, crate::terminal::fonts::BUNDLED_FONT);
            let missing = TerminalFontFamily::new("Gone Mono");
            let options = files_font_options(Some(&missing), cx);
            assert!(options.iter().any(|option| option.value == "Gone Mono"));
            assert_eq!(files_font_value(Some(&missing)), "Gone Mono");
            assert_eq!(files_font_value(None), "");
        });
        // The samples are each set's ordinary folder and files.
        for set in IconSet::ALL {
            for dark in [false, true] {
                assert_eq!(
                    file_icons::folder_icon(set, dark, "unnamed-folder", false),
                    file_icons::folder_icon(set, dark, "another-plain-folder", false),
                    "{set:?}"
                );
                assert_eq!(
                    file_icons::file_icon(set, dark, "notes.md"),
                    file_icons::file_icon(set, dark, "other.md"),
                    "{set:?}"
                );
            }
        }
        assert_eq!(
            file_icon_options()
                .iter()
                .map(|option| option.value.as_str())
                .collect::<Vec<_>>(),
            ["catppuccin", "material", "minimal"]
        );
        assert_eq!(
            markdown_open_as_options()
                .iter()
                .map(|option| option.value.as_str())
                .collect::<Vec<_>>(),
            ["rendered", "source"]
        );
    }

    #[test]
    fn files_settings_search_terms_cover_panes_enable_views_tree_and_viewer() {
        for locale in [Locale::English, Locale::SimplifiedChinese] {
            with_locale(locale, || {
                let terms = SettingsPane::Files.search_terms();
                for key in [
                    "ui.panes",
                    "side_panel.enable_files",
                    "side_panel.surfaces",
                    "side_panel.file_tree",
                    "ui.files",
                    "ui.changes",
                    "side_panel.file_icons",
                    "side_panel.font",
                    "side_panel.font_size",
                    "side_panel.markdown_open_as",
                    "side_panel.diff_layout",
                    "changes.unified",
                    "changes.split",
                ] {
                    assert!(
                        terms.contains(&crate::i18n::text(key)),
                        "{locale:?} Files settings search terms missing {key}: {terms:?}"
                    );
                }
                let font_desc = crate::i18n::text("side_panel.font_description");
                if locale == Locale::English {
                    assert!(
                        font_desc.contains("diffs"),
                        "Viewer font description must mention diffs: {font_desc}"
                    );
                } else {
                    assert!(
                        font_desc.contains("差异"),
                        "Chinese Viewer font description must mention 差异: {font_desc}"
                    );
                }
            });
        }
    }
}
