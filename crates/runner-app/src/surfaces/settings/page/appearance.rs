use super::*;

pub(super) fn missions_settings_pane(default_crew: Entity<StyledSelect>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_5()
        .debug_selector(|| "SETTINGS_MISSIONS_PANE".into())
        .child(PaneHeader::new(crate::i18n::text("ui.missions"), ""))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(rems(14. / 16.))
                .child(
                    div()
                        .debug_selector(|| "SETTINGS_MISSIONS_DEFAULTS_HEADING".into())
                        .text_size(theme::text_heading())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(crate::i18n::text("ui.defaults")),
                )
                .child(
                    div()
                        .debug_selector(|| "SETTINGS_MISSIONS_CARD".into())
                        .child(SettingsCard::new(vec![SettingsRow::new(
                            crate::i18n::text("ui.default_crew"),
                            div()
                                .debug_selector(|| "SETTINGS_DEFAULT_CREW".into())
                                .child(default_crew),
                        )
                        .subtitle(crate::i18n::text(
                            "ui.pre_selected_when_starting_a_new_mission",
                        ))
                        .into_any_element()])),
                ),
        )
        .into_any_element()
}

impl NativeRoot {
    pub(super) fn render_missions_settings(&self, _cx: &mut Context<Self>) -> AnyElement {
        missions_settings_pane(self.settings_page.default_crew.clone())
    }

    pub(super) fn render_appearance_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let (light_app_theme, dark_app_theme, zoom) = {
            let settings = self.settings(cx);
            (
                settings.light_app_theme,
                settings.dark_app_theme,
                settings.app_zoom,
            )
        };
        let active_is_light = theme::active_variant().is_light();
        let root = cx.entity();
        let light_cards: Vec<_> = theme::LightTheme::ALL
            .into_iter()
            .zip(self.settings_page.light_theme_focus.iter().cloned())
            .map(|(choice, focus)| {
                let root = root.clone();
                ThemeGalleryCard {
                    variant: choice.variant(),
                    key: choice.key(),
                    label: choice.label(),
                    selected: choice == light_app_theme,
                    mode_tag: "LIGHT",
                    focus,
                    on_select: Rc::new(move |cx| {
                        root.update(cx, |this, cx| this.set_light_theme(choice, cx));
                    }),
                }
            })
            .collect();
        let dark_cards: Vec<_> = theme::DarkTheme::ALL
            .into_iter()
            .zip(self.settings_page.dark_theme_focus.iter().cloned())
            .map(|(choice, focus)| {
                let root = root.clone();
                ThemeGalleryCard {
                    variant: choice.variant(),
                    key: choice.key(),
                    label: choice.label(),
                    selected: choice == dark_app_theme,
                    mode_tag: "DARK",
                    focus,
                    on_select: Rc::new(move |cx| {
                        root.update(cx, |this, cx| this.set_dark_theme(choice, cx));
                    }),
                }
            })
            .collect();

        div()
            .debug_selector(|| "SETTINGS_APPEARANCE_PANE".into())
            .flex()
            .flex_col()
            .gap_6()
            .child(PaneHeader::new(
                crate::i18n::text("ui.appearance"),
                crate::i18n::text("appearance.caption"),
            ))
            .child(SettingsCard::new({
                let rows = vec![SettingsRow::new(
                    crate::i18n::text("appearance.mode"),
                    self.render_theme_segmented(cx),
                )
                .subtitle(crate::i18n::text("appearance.mode_description"))
                .into_any_element()];
                #[cfg(target_os = "macos")]
                let rows = {
                    let mut rows = rows;
                    rows.push(SettingsRow::new(crate::i18n::text("ui.window_material"), self.render_material_segmented(cx))
                        .subtitle(crate::i18n::text("ui.glass_adds_depth_to_the_sidebar_and_window_chrome"))
                        .into_any_element());
                    rows
                };
                rows
            }))
            .child(theme_gallery_section(
                crate::i18n::text("appearance.light_mode_theme"),
                "appearance.used_while_light",
                ThemeGallerySelectors {
                    section: "SETTINGS_LIGHT_THEME_GALLERY",
                    strip_id: "settings-light-theme-strip",
                    strip: "SETTINGS_LIGHT_THEME_STRIP",
                    title: "SETTINGS_LIGHT_THEME_TITLE",
                    active_pill: "SETTINGS_LIGHT_THEME_ACTIVE_PILL",
                    meta: "SETTINGS_LIGHT_THEME_META",
                    step_prev_id: "settings-light-theme-step-prev",
                    step_prev: "SETTINGS_LIGHT_THEME_STEP_PREV",
                    step_next_id: "settings-light-theme-step-next",
                    step_next: "SETTINGS_LIGHT_THEME_STEP_NEXT",
                    fade_left: "SETTINGS_LIGHT_THEME_FADE_LEFT",
                    fade_right: "SETTINGS_LIGHT_THEME_FADE_RIGHT",
                },
                active_is_light,
                &self.settings_page.light_theme_scroll,
                &self.settings_page.light_theme_pending_scroll,
                root.clone(),
                zoom,
                light_cards,
            ))
            .child(theme_gallery_section(
                crate::i18n::text("appearance.dark_mode_theme"),
                "appearance.used_while_dark",
                ThemeGallerySelectors {
                    section: "SETTINGS_DARK_THEME_GALLERY",
                    strip_id: "settings-dark-theme-strip",
                    strip: "SETTINGS_DARK_THEME_STRIP",
                    title: "SETTINGS_DARK_THEME_TITLE",
                    active_pill: "SETTINGS_DARK_THEME_ACTIVE_PILL",
                    meta: "SETTINGS_DARK_THEME_META",
                    step_prev_id: "settings-dark-theme-step-prev",
                    step_prev: "SETTINGS_DARK_THEME_STEP_PREV",
                    step_next_id: "settings-dark-theme-step-next",
                    step_next: "SETTINGS_DARK_THEME_STEP_NEXT",
                    fade_left: "SETTINGS_DARK_THEME_FADE_LEFT",
                    fade_right: "SETTINGS_DARK_THEME_FADE_RIGHT",
                },
                !active_is_light,
                &self.settings_page.dark_theme_scroll,
                &self.settings_page.dark_theme_pending_scroll,
                root,
                zoom,
                dark_cards,
            ))
            .child(self.render_interface_font_settings(cx))
            .when(cfg!(target_os = "macos"), |page| page.child(
                div().text_size(theme::text_ui()).text_color(theme::muted())
                    .child(crate::i18n::text("ui.runner_follows_macos_reduce_transparency_when_enabled_glass_uses_the_solid_appearance")),
            ))
            .into_any_element()
    }

    pub(super) fn render_interface_font_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = cx;
            div().into_any_element()
        }
        #[cfg(target_os = "macos")]
        {
            self.render_interface_font_settings_macos(cx)
        }
    }

    #[cfg(target_os = "macos")]
    fn render_interface_font_settings_macos(&self, cx: &mut Context<Self>) -> AnyElement {
        let (size, smoothing, catalog) = {
            let settings = self.settings(cx);
            let catalog = crate::terminal::fonts::FontFamilyCache::loaded(cx)
                .and_then(|families| families.ui_catalog.as_ref());
            let chinese_fallback = crate::ui_fonts::falls_back(settings, catalog, true);
            let chinese_face_fallback = face_falls_back(settings, catalog, true);
            let english_fallback = crate::ui_fonts::falls_back(settings, catalog, false);
            let english_face_fallback = face_falls_back(settings, catalog, false);
            (
                settings.ui_font_size,
                settings.ui_font_smoothing,
                (
                    chinese_fallback,
                    chinese_face_fallback,
                    english_fallback,
                    english_face_fallback,
                ),
            )
        };
        let (chinese_fallback, chinese_face_fallback, english_fallback, english_face_fallback) =
            catalog;
        let root = cx.entity();
        let size_stepper = {
            let (down, up) = (root.clone(), root.clone());
            Stepper::new(
                "settings-ui-font-size",
                72.,
                stepper_value(format!("{size:.1}"), Some("pt")),
                Rc::new(move |_, cx| {
                    down.update(cx, |this, cx| {
                        this.set_ui_font_size(size - crate::ui_fonts::SIZE_STEP, cx)
                    });
                }),
                Rc::new(move |_, cx| {
                    up.update(cx, |this, cx| {
                        this.set_ui_font_size(size + crate::ui_fonts::SIZE_STEP, cx)
                    });
                }),
            )
            .decrement_disabled(size <= crate::ui_fonts::MIN_SIZE)
            .increment_disabled(size >= crate::ui_fonts::MAX_SIZE)
        };
        let smoothing_root = root.clone();
        let smoothing_toggle = div()
            .debug_selector(|| "SETTINGS_UI_FONT_SMOOTHING".into())
            .child(
                Toggle::new("settings-ui-font-smoothing", smoothing).on_change(
                    move |enabled, _, cx| {
                        smoothing_root.update(cx, |this, cx| {
                            this.set_ui_font_smoothing(enabled, cx);
                        });
                    },
                ),
            );
        let reset_root = root;
        let reset = div()
            .debug_selector(|| "SETTINGS_UI_FONT_RESET".into())
            .child(
                Button::new(
                    "settings-ui-font-reset",
                    crate::i18n::text("appearance.reset_interface_fonts"),
                )
                .icon("rotate-ccw.svg")
                .size(ButtonSize::Sm)
                .on_press(move |_, cx| {
                    reset_root.update(cx, |this, cx| {
                        this.settings_page.appearance_confirm.open();
                        cx.notify();
                    });
                }),
            );

        let chinese_family_row = SettingsRow::new(
            crate::i18n::text("appearance.chinese_font"),
            div()
                .debug_selector(|| "SETTINGS_UI_FONT_CHINESE_FAMILY".into())
                .child(self.settings_page.ui_font_chinese_family.clone()),
        )
        .subtitle(if chinese_fallback {
            crate::i18n::text("appearance.font_unavailable")
        } else {
            crate::i18n::text("appearance.chinese_font_description")
        });
        let chinese_face_row = SettingsRow::new(
            crate::i18n::text("appearance.chinese_style"),
            div()
                .debug_selector(|| "SETTINGS_UI_FONT_CHINESE_FACE".into())
                .child(self.settings_page.ui_font_chinese_face.clone()),
        );
        let chinese_face_row = if chinese_face_fallback {
            chinese_face_row.subtitle(crate::i18n::text("appearance.font_unavailable"))
        } else {
            chinese_face_row
        };
        let english_family_row = SettingsRow::new(
            crate::i18n::text("appearance.english_font"),
            div()
                .debug_selector(|| "SETTINGS_UI_FONT_ENGLISH_FAMILY".into())
                .child(self.settings_page.ui_font_english_family.clone()),
        )
        .subtitle(if english_fallback {
            crate::i18n::text("appearance.font_unavailable")
        } else {
            crate::i18n::text("appearance.english_font_description")
        });
        let english_face_row = SettingsRow::new(
            crate::i18n::text("appearance.english_style"),
            div()
                .debug_selector(|| "SETTINGS_UI_FONT_ENGLISH_FACE".into())
                .child(self.settings_page.ui_font_english_face.clone()),
        );
        let english_face_row = if english_face_fallback {
            english_face_row.subtitle(crate::i18n::text("appearance.font_unavailable"))
        } else {
            english_face_row
        };
        let size_control = div()
            .flex()
            .items_center()
            .gap(rems(6. / 16.))
            .child(
                div()
                    .w(rems(64. / 16.))
                    .debug_selector(|| "SETTINGS_UI_FONT_SIZE".into())
                    .child(self.settings_page.ui_font_size_input.clone()),
            )
            .child(size_stepper)
            .into_any_element();
        let size_row = SettingsRow::new(
            crate::i18n::text("appearance.interface_font_size"),
            ranged_stepper(
                format!(
                    "{}–{}",
                    crate::ui_fonts::MIN_SIZE,
                    crate::ui_fonts::MAX_SIZE
                ),
                size_control,
            ),
        )
        .subtitle(crate::i18n::text(
            "appearance.interface_font_size_description",
        ));
        let smoothing_row = SettingsRow::new(
            crate::i18n::text("appearance.font_smoothing"),
            smoothing_toggle,
        )
        .subtitle(crate::i18n::text("appearance.font_smoothing_description"));

        div()
            .flex()
            .flex_col()
            .gap(rems(10. / 16.))
            .child(settings_section(
                crate::i18n::text("appearance.interface_font"),
                "SETTINGS_INTERFACE_FONT",
                false,
                vec![
                    chinese_family_row.into_any_element(),
                    chinese_face_row.into_any_element(),
                    english_family_row.into_any_element(),
                    english_face_row.into_any_element(),
                    size_row.into_any_element(),
                    smoothing_row.into_any_element(),
                ],
            ))
            .child(div().flex().justify_end().child(reset))
            .into_any_element()
    }

    #[cfg(target_os = "macos")]
    pub(super) fn render_material_segmented(&self, cx: &mut Context<Self>) -> AnyElement {
        use runner_app::appearance::WindowMaterial;
        let selected = self.settings(cx).window_material;
        SegmentedControl::new(
            [
                (
                    WindowMaterial::Glass,
                    "glass",
                    crate::i18n::text("ui.glass"),
                    "SETTINGS_WINDOW_MATERIAL_GLASS",
                ),
                (
                    WindowMaterial::Solid,
                    "solid",
                    crate::i18n::text("ui.solid"),
                    "SETTINGS_WINDOW_MATERIAL_SOLID",
                ),
            ]
            .into_iter()
            .map(|(material, key, label, selector)| {
                let root = cx.entity();
                SegmentOption::new(
                    format!("settings-material-{key}"),
                    label,
                    material == selected,
                    move |_, cx| {
                        root.update(cx, |this, cx| this.set_window_material(material, cx));
                    },
                )
                .debug_selector(selector)
            }),
        )
        .debug_selector("SETTINGS_WINDOW_MATERIAL")
        .into_any_element()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn set_window_material(
        &self,
        material: runner_app::appearance::WindowMaterial,
        cx: &mut Context<Self>,
    ) {
        self.update_app_settings(cx, true, |settings| {
            if settings.window_material == material {
                return false;
            }
            settings.window_material = material;
            true
        });
        runner_app::appearance::configure(material, cx);
        cx.refresh_windows();
    }

    pub(super) fn render_theme_segmented(&self, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.settings(cx).app_theme;
        SegmentedControl::new(
            [
                (
                    ThemeIntent::Auto,
                    "auto",
                    crate::i18n::text("ui.auto"),
                    "monitor.svg",
                    "SETTINGS_THEME_MODE_AUTO",
                ),
                (
                    ThemeIntent::Light,
                    "light",
                    crate::i18n::text("ui.light"),
                    "sun.svg",
                    "SETTINGS_THEME_MODE_LIGHT",
                ),
                (
                    ThemeIntent::Dark,
                    "dark",
                    crate::i18n::text("ui.dark"),
                    "moon.svg",
                    "SETTINGS_THEME_MODE_DARK",
                ),
            ]
            .into_iter()
            .map(|(intent, key, label, icon, selector)| {
                let root = cx.entity();
                SegmentOption::new(
                    format!("settings-theme-{key}"),
                    label,
                    intent == selected,
                    move |_, cx| {
                        root.update(cx, |this, root_cx| this.set_theme_intent(intent, root_cx));
                    },
                )
                .icon(icon)
                .debug_selector(selector)
            }),
        )
        .debug_selector("SETTINGS_THEME_MODE")
        .into_any_element()
    }

    pub(super) fn render_terminal_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = self.settings(cx);
        let size = settings
            .terminal_font_size
            .clamp(TERMINAL_FONT_SIZE_MIN, TERMINAL_FONT_SIZE_MAX);
        let line_height = normalize_terminal_line_height(settings.terminal_line_height);
        let cursor_blink = settings.terminal_cursor_blink;
        let copy_on_select = settings.terminal_copy_on_select;
        let root = cx.entity();
        let size_stepper = {
            let (down, up) = (root.clone(), root.clone());
            Stepper::new(
                "settings-terminal-font-size",
                64.,
                stepper_value(size.to_string(), Some("px")),
                Rc::new(move |_, cx| {
                    down.update(cx, |this, cx| {
                        this.set_terminal_font_size(size.saturating_sub(1), cx)
                    });
                }),
                Rc::new(move |_, cx| {
                    up.update(cx, |this, cx| {
                        this.set_terminal_font_size(size.saturating_add(1), cx)
                    });
                }),
            )
            .decrement_disabled(size == TERMINAL_FONT_SIZE_MIN)
            .increment_disabled(size == TERMINAL_FONT_SIZE_MAX)
        };
        let line_height_stepper = {
            let (down, up) = (root.clone(), root.clone());
            Stepper::new(
                "settings-terminal-line-height",
                64.,
                stepper_value(format!("{line_height:.1}"), None),
                Rc::new(move |_, cx| {
                    down.update(cx, |this, cx| {
                        this.set_terminal_line_height(line_height - 0.1, cx)
                    });
                }),
                Rc::new(move |_, cx| {
                    up.update(cx, |this, cx| {
                        this.set_terminal_line_height(line_height + 0.1, cx)
                    });
                }),
            )
            .decrement_disabled(line_height <= TERMINAL_LINE_HEIGHT_MIN)
            .increment_disabled(line_height >= TERMINAL_LINE_HEIGHT_MAX)
        };
        let toggle = |id: &'static str, on: bool, set: fn(&mut Self, bool, &mut Context<Self>)| {
            let root = root.clone();
            Toggle::new(id, on)
                .on_change(move |enabled, _, cx| {
                    root.update(cx, |this, cx| set(this, enabled, cx));
                })
                .into_any_element()
        };

        let text = settings_section(
            crate::i18n::text("terminal.section_text"),
            "SETTINGS_TERMINAL_TEXT",
            false,
            vec![
                SettingsRow::new(
                    crate::i18n::text("ui.font_family"),
                    div()
                        .debug_selector(|| "SETTINGS_TERMINAL_FONT".into())
                        .child(self.settings_page.terminal_font.clone()),
                )
                .subtitle(crate::i18n::text(
                    "ui.typeface_used_by_the_embedded_terminal",
                ))
                .into_any_element(),
                SettingsRow::new(
                    crate::i18n::text("terminal.chinese_fallback_font"),
                    div()
                        .debug_selector(|| "SETTINGS_TERMINAL_CJK_FONT".into())
                        .child(self.settings_page.terminal_cjk_font.clone()),
                )
                .subtitle(crate::i18n::text(
                    "terminal.chinese_fallback_font_description",
                ))
                .into_any_element(),
                SettingsRow::new(
                    crate::i18n::text("ui.font_size"),
                    ranged_stepper(
                        format!("{TERMINAL_FONT_SIZE_MIN}–{TERMINAL_FONT_SIZE_MAX}"),
                        size_stepper,
                    ),
                )
                .subtitle(crate::i18n::text("ui.glyph_size_for_the_embedded_terminal"))
                .into_any_element(),
                SettingsRow::new(
                    crate::i18n::text("terminal.line_height"),
                    ranged_stepper(
                        format!("{TERMINAL_LINE_HEIGHT_MIN:.1}–{TERMINAL_LINE_HEIGHT_MAX:.1}"),
                        line_height_stepper,
                    ),
                )
                .subtitle(crate::i18n::text("terminal.line_height_description"))
                .into_any_element(),
            ],
        );
        let cursor = settings_section(
            crate::i18n::text("terminal.section_cursor"),
            "SETTINGS_TERMINAL_CURSOR",
            false,
            vec![
                SettingsRow::new(
                    crate::i18n::text("ui.cursor_style"),
                    self.settings_page.terminal_cursor.clone(),
                )
                .subtitle(crate::i18n::text(
                    "ui.block_underline_or_bar_affects_the_prompt_caret_only",
                ))
                .into_any_element(),
                SettingsRow::new(
                    crate::i18n::text("terminal.blink_cursor"),
                    toggle(
                        "settings-terminal-cursor-blink",
                        cursor_blink,
                        Self::set_terminal_cursor_blink,
                    ),
                )
                .subtitle(crate::i18n::text("terminal.blink_cursor_description"))
                .into_any_element(),
            ],
        );
        #[cfg(target_os = "macos")]
        let keyboard = Some(settings_section(
            crate::i18n::text("terminal.section_keyboard"),
            "SETTINGS_TERMINAL_KEYBOARD",
            true,
            vec![SettingsRow::new(
                crate::i18n::text("terminal.option_as_meta"),
                div()
                    .debug_selector(|| "SETTINGS_OPTION_AS_META".into())
                    .child(self.settings_page.option_as_meta.clone()),
            )
            .subtitle(crate::i18n::text("terminal.option_as_meta_description"))
            .into_any_element()],
        ));
        #[cfg(not(target_os = "macos"))]
        let keyboard: Option<AnyElement> = None;
        let scrollback = settings_section(
            crate::i18n::text("terminal.section_scrollback_and_selection"),
            "SETTINGS_TERMINAL_SCROLLBACK",
            false,
            vec![
                SettingsRow::new(
                    crate::i18n::text("terminal.scrollback"),
                    self.settings_page.terminal_scrollback.clone(),
                )
                .subtitle(crate::i18n::text("terminal.scrollback_description"))
                .into_any_element(),
                SettingsRow::new(
                    crate::i18n::text("terminal.copy_on_select"),
                    toggle(
                        "settings-terminal-copy-on-select",
                        copy_on_select,
                        Self::set_terminal_copy_on_select,
                    ),
                )
                .subtitle(crate::i18n::text("terminal.copy_on_select_description"))
                .into_any_element(),
            ],
        );

        div()
            .flex()
            .flex_col()
            .gap_6()
            .debug_selector(|| "SETTINGS_TERMINAL_PANE".into())
            .child(PaneHeader::new(
                crate::i18n::text("ui.terminal"),
                crate::i18n::text(
                    "ui.text_cursor_keyboard_and_scrollback_for_the_embedded_terminal_terminal_colours_c",
                ),
            ))
            .child(text)
            .child(cursor)
            .children(keyboard)
            .child(scrollback)
            .into_any_element()
    }
}

pub(super) const THEME_CARD_WIDTH: f32 = 144.;
pub(super) const THEME_CARD_GAP: f32 = 8.;
const THEME_GALLERY_PAD_X: f32 = 12.;
const THEME_GALLERY_FADE_WIDTH: f32 = 28.;

struct ThemeGalleryCard {
    variant: theme::ThemeVariant,
    key: &'static str,
    label: &'static str,
    selected: bool,
    mode_tag: &'static str,
    focus: FocusHandle,
    on_select: Rc<dyn Fn(&mut gpui::App)>,
}

struct ThemeGallerySelectors {
    section: &'static str,
    strip_id: &'static str,
    strip: &'static str,
    title: &'static str,
    active_pill: &'static str,
    meta: &'static str,
    step_prev_id: &'static str,
    step_prev: &'static str,
    step_next_id: &'static str,
    step_next: &'static str,
    fade_left: &'static str,
    fade_right: &'static str,
}

pub(super) fn scroll_theme_card_into_view(
    scroll: &ScrollHandle,
    index: usize,
    count: usize,
    zoom: f32,
) -> bool {
    let viewport = scroll.bounds();
    if viewport.size.width <= px(0.) {
        return false;
    }
    let max_x = scroll.max_offset().x;
    let current_x = scroll.offset().x;
    if max_x <= px(0.5) {
        if current_x != px(0.) {
            scroll.set_offset(gpui::point(px(0.), px(0.)));
            return true;
        }
        return false;
    }
    let Some(card) = scroll.bounds_for_item(index) else {
        return false;
    };
    let pad_x = px(THEME_GALLERY_PAD_X * zoom);
    let half_spare = ((viewport.size.width - card.size.width) / 2.).max(px(0.));
    let fade_clearance = px(THEME_GALLERY_FADE_WIDTH * zoom)
        .min(half_spare)
        .max(pad_x.min(half_spare));
    let visible_left = card.left() + current_x;
    let visible_right = card.right() + current_x;
    let next_x = if index == 0 && visible_left < viewport.left() + pad_x {
        px(0.)
    } else if index + 1 == count && visible_right > viewport.right() - pad_x {
        -max_x
    } else if visible_left < viewport.left() + fade_clearance {
        (viewport.left() + fade_clearance - card.left()).clamp(-max_x, px(0.))
    } else if visible_right > viewport.right() - fade_clearance {
        (viewport.right() - fade_clearance - card.right()).clamp(-max_x, px(0.))
    } else {
        return false;
    };
    if (next_x - current_x).abs() <= px(0.5) {
        return false;
    }
    scroll.set_offset(gpui::point(next_x, px(0.)));
    true
}

fn step_theme_gallery(scroll: &ScrollHandle, forward: bool, zoom: f32) -> bool {
    let max_x = scroll.max_offset().x;
    if max_x <= px(0.5) {
        return false;
    }
    let current_x = scroll.offset().x.clamp(-max_x, px(0.));
    let stride = px((THEME_CARD_WIDTH + THEME_CARD_GAP) * zoom);
    let snap = stride * 0.35;
    let next_x = if forward {
        let candidate = (current_x - stride).max(-max_x);
        if (candidate - -max_x).abs() <= snap {
            -max_x
        } else {
            candidate
        }
    } else {
        let candidate = (current_x + stride).min(px(0.));
        if candidate.abs() <= snap {
            px(0.)
        } else {
            candidate
        }
    };
    if (next_x - current_x).abs() <= px(0.5) {
        return false;
    }
    scroll.set_offset(gpui::point(next_x, px(0.)));
    true
}

fn theme_gallery_step_button(
    id: &'static str,
    selector: &'static str,
    icon: &'static str,
    enabled: bool,
    on_step: impl Fn(&mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .group(id)
        .debug_selector(move || selector.into())
        .size(rems(22. / 16.))
        .flex_none()
        .rounded(rems(6. / 16.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::panel())
        .flex()
        .items_center()
        .justify_center()
        .when(!enabled, |button| button.opacity(0.4))
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(|button| {
                    button
                        .border_color(theme::border_strong())
                        .bg(theme::surface_selected())
                })
                .on_click(move |_, _, cx| on_step(cx))
        })
        .child(
            svg()
                .path(icon)
                .size(rems(12. / 16.))
                .text_color(if enabled {
                    theme::muted()
                } else {
                    theme::faint()
                })
                .when(enabled, |icon| {
                    icon.group_hover(id, |icon| icon.text_color(theme::text()))
                }),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn theme_gallery_section(
    heading: &'static str,
    meta_key: &'static str,
    selectors: ThemeGallerySelectors,
    in_use: bool,
    scroll: &ScrollHandle,
    pending_scroll: &Rc<std::cell::Cell<Option<usize>>>,
    root: Entity<NativeRoot>,
    zoom: f32,
    cards: Vec<ThemeGalleryCard>,
) -> AnyElement {
    let card_count = cards.len();
    let card_elements: Vec<_> = cards.into_iter().map(theme_gallery_card).collect();
    let rendered_max = scroll.max_offset().x;
    let overflowing = rendered_max > px(0.5);
    let rendered_offset = scroll.offset().x.clamp(-rendered_max, px(0.));
    let can_prev = overflowing && rendered_offset < px(-0.5);
    let can_next = overflowing && -rendered_offset < rendered_max - px(0.5);

    let title = div()
        .text_size(theme::text_body())
        .font_weight(if in_use {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(if in_use {
            theme::text()
        } else {
            theme::muted()
        })
        .child(heading);
    #[cfg(test)]
    let title = crate::theme_snapshot::record_text(selectors.title, title);
    #[cfg(not(test))]
    let title = title.debug_selector(move || selectors.title.into());

    let active_pill = in_use.then(|| {
        let pill = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(rems(4. / 16.))
            .px(rems(8. / 16.))
            .py(rems(2. / 16.))
            .rounded_full()
            .bg(theme::with_alpha(theme::accent(), 0.12))
            .child(
                div()
                    .size(rems(6. / 16.))
                    .flex_none()
                    .rounded_full()
                    .bg(theme::accent()),
            )
            .child(
                div()
                    .text_size(theme::text_meta())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::accent())
                    .child(crate::i18n::text("appearance.active_now")),
            );
        super::side_panel::snapshot(selectors.active_pill, pill)
    });

    let step_controls = overflowing.then(|| {
        let prev_scroll = scroll.clone();
        let prev_root = root.clone();
        let next_scroll = scroll.clone();
        let next_root = root.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(rems(4. / 16.))
            .child(theme_gallery_step_button(
                selectors.step_prev_id,
                selectors.step_prev,
                "chevron-left.svg",
                can_prev,
                move |cx| {
                    if step_theme_gallery(&prev_scroll, false, zoom) {
                        prev_root.update(cx, |_, cx| cx.notify());
                    }
                },
            ))
            .child(theme_gallery_step_button(
                selectors.step_next_id,
                selectors.step_next,
                "chevron-right.svg",
                can_next,
                move |cx| {
                    if step_theme_gallery(&next_scroll, true, zoom) {
                        next_root.update(cx, |_, cx| cx.notify());
                    }
                },
            ))
    });

    let fade = |left: bool, selector: &'static str| {
        let bg = theme::panel();
        div()
            .debug_selector(move || selector.into())
            .absolute()
            .top_0()
            .bottom_0()
            .w(rems(THEME_GALLERY_FADE_WIDTH / 16.))
            .when(left, |el| el.left_0())
            .when(!left, |el| el.right_0())
            .bg(gpui::linear_gradient(
                if left { 90. } else { 270. },
                gpui::linear_color_stop(bg, 0.),
                gpui::linear_color_stop(theme::with_alpha(bg, 0.), 1.),
            ))
    };

    // Re-sync overflow fades, step buttons, and any deferred initial scroll once the strip's
    // prepaint updates `max_offset` and `child_bounds` (e.g. on mount or resize).
    let sync_scroll = scroll.clone();
    let sync_pending = pending_scroll.clone();
    let sync_root = root.downgrade();
    let sync_canvas = gpui::canvas(
        move |_bounds, window, cx| {
            let mut needs_notify = false;
            if let Some(target_index) = sync_pending.take()
                && scroll_theme_card_into_view(&sync_scroll, target_index, card_count, zoom)
            {
                needs_notify = true;
            }
            let actual_max = sync_scroll.max_offset().x;
            let actual_offset = sync_scroll.offset().x.clamp(-actual_max, px(0.));
            if (actual_max - rendered_max).abs() > px(0.5)
                || (actual_offset - rendered_offset).abs() > px(0.5)
            {
                needs_notify = true;
            }
            if needs_notify {
                let weak = sync_root.clone();
                window.defer(cx, move |_, cx| {
                    let _ = weak.update(cx, |_, cx| cx.notify());
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_0();

    div()
        .debug_selector(move || selectors.section.into())
        .flex()
        .flex_col()
        .gap(rems(10. / 16.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(rems(8. / 16.))
                        .child(title)
                        .children(active_pill),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(rems(8. / 16.))
                        .child(
                            div()
                                .debug_selector(move || selectors.meta.into())
                                .text_size(theme::text_ui())
                                .text_color(theme::faint())
                                .child(crate::i18n::text(meta_key)),
                        )
                        .children(step_controls),
                ),
        )
        .child(
            div()
                .relative()
                .w_full()
                .overflow_hidden()
                .rounded(rems(12. / 16.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel())
                .child(
                    div()
                        .id(selectors.strip_id)
                        .debug_selector(move || selectors.strip.into())
                        .w_full()
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .scrollbar_width(px(0.))
                        .track_scroll(scroll)
                        .pt(rems(1.))
                        .px(rems(THEME_GALLERY_PAD_X / 16.))
                        .pb(rems(14. / 16.))
                        .flex()
                        .items_start()
                        .gap(rems(THEME_CARD_GAP / 16.))
                        .children(card_elements),
                )
                .child(sync_canvas)
                .when(can_prev, |el| el.child(fade(true, selectors.fade_left)))
                .when(can_next, |el| el.child(fade(false, selectors.fade_right))),
        )
        .into_any_element()
}

fn is_plain_activation_key(event: &KeyDownEvent) -> bool {
    let modifiers = event.keystroke.modifiers;
    !event.is_held
        && !(modifiers.control || modifiers.platform || modifiers.alt || modifiers.function)
        && matches!(event.keystroke.key.as_str(), "enter" | "space")
}

// Paint opaque panel inside the card and as a 2 px separation halo inside the outer focus ring so
// focus stays visibly distinct from the selected preview's 2 px accent border and never floods the
// footer text.
pub(super) fn theme_card_focus_style(style: gpui::StyleRefinement) -> gpui::StyleRefinement {
    style
        .rounded(rems(8. / 16.))
        .bg(theme::panel())
        .shadow(focus_ring_with_offset(
            theme::panel(),
            theme::accent(),
            px(2.),
            px(2.),
        ))
}

fn theme_gallery_card(card: ThemeGalleryCard) -> AnyElement {
    let preview_colors = theme::colors_for(card.variant);
    let palette = card.variant.terminal_palette();
    let tokens = preview_tokens(card.variant, palette);
    let key = card.key;
    let mode_tag = card.mode_tag;
    let (preview_selector, terminal_selector) = theme_card_selectors(card.variant);
    let on_click = card.on_select.clone();
    let on_key = card.on_select;

    div()
        .id(SharedString::from(format!(
            "appearance-{}-theme-{key}",
            mode_tag.to_ascii_lowercase()
        )))
        .debug_selector(move || format!("APPEARANCE_{mode_tag}_THEME_{key}"))
        .track_focus(&card.focus)
        .w(rems(THEME_CARD_WIDTH / 16.))
        .flex_none()
        .flex()
        .flex_col()
        .gap(rems(7. / 16.))
        .cursor_pointer()
        .focus_visible(theme_card_focus_style)
        .on_click(move |event, _, cx| {
            if !event.is_keyboard() {
                on_click(cx);
            }
        })
        .on_key_down(move |event: &KeyDownEvent, _, cx| {
            if is_plain_activation_key(event) {
                cx.stop_propagation();
                on_key(cx);
            }
        })
        .child(super::side_panel::snapshot(
            preview_selector,
            div()
                .w_full()
                .h(rems(86. / 16.))
                .rounded(rems(8. / 16.))
                .overflow_hidden()
                .bg(gpui::rgb(preview_colors.bg))
                .when(card.selected, |preview| {
                    preview.border_2().border_color(theme::accent())
                })
                .when(!card.selected, |preview| {
                    preview.border_1().border_color(theme::border())
                })
                .flex()
                .child(
                    div()
                        .w(rems(28. / 16.))
                        .h_full()
                        .flex_shrink_0()
                        .bg(gpui::rgb(preview_colors.sidebar))
                        .py(rems(10. / 16.))
                        .px(rems(5. / 16.))
                        .flex()
                        .flex_col()
                        .gap(rems(5. / 16.))
                        .child(preview_bar(14., 3., preview_colors.fg_3))
                        .child(
                            div()
                                .w_full()
                                .h(rems(8. / 16.))
                                .rounded(rems(2. / 16.))
                                .bg(gpui::rgb(preview_colors.sidebar_selected)),
                        )
                        .child(preview_bar(16., 3., preview_colors.fg_3))
                        .child(preview_bar(11., 3., preview_colors.fg_3)),
                )
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .min_w(px(0.))
                        .p(rems(6. / 16.))
                        .flex()
                        .flex_col()
                        .gap(rems(5. / 16.))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(preview_bar(24., 3., preview_colors.fg))
                                .child(
                                    div()
                                        .w(rems(13. / 16.))
                                        .h(rems(5. / 16.))
                                        .rounded(rems(3. / 16.))
                                        .bg(gpui::rgb(preview_colors.accent)),
                                ),
                        )
                        .child(super::side_panel::snapshot(
                            terminal_selector,
                            div()
                                .w_full()
                                .flex_1()
                                .min_h(px(0.))
                                .p(rems(6. / 16.))
                                .rounded(rems(4. / 16.))
                                .bg(palette_rgb(palette.background))
                                .flex()
                                .flex_col()
                                .justify_between()
                                .child(preview_code_row([
                                    (6., tokens.green),
                                    (26., palette_rgb(palette.foreground)),
                                ]))
                                .child(preview_code_row([(36., tokens.comment)]))
                                .child(preview_code_row([
                                    (12., tokens.blue),
                                    (10., tokens.yellow),
                                    (14., palette_rgb(palette.foreground)),
                                ]))
                                .child(preview_code_row([
                                    (10., tokens.red),
                                    (18., tokens.magenta),
                                ])),
                        )),
                ),
        ))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(rems(4. / 16.))
                .child(
                    div()
                        .debug_selector(move || format!("APPEARANCE_THEME_LABEL_{key}"))
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(theme::text_ui())
                        .font_weight(if card.selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if card.selected {
                            theme::text()
                        } else {
                            theme::muted()
                        })
                        .child(card.label),
                )
                .when(card.selected, |row| {
                    row.child(
                        svg()
                            .debug_selector(move || format!("APPEARANCE_THEME_CHECK_{key}"))
                            .path("check.svg")
                            .size(rems(13. / 16.))
                            .flex_shrink_0()
                            .text_color(theme::accent()),
                    )
                }),
        )
        .into_any_element()
}

struct PreviewTokens {
    green: gpui::Rgba,
    comment: gpui::Rgba,
    blue: gpui::Rgba,
    yellow: gpui::Rgba,
    red: gpui::Rgba,
    magenta: gpui::Rgba,
}

const fn theme_card_selectors(variant: theme::ThemeVariant) -> (&'static str, &'static str) {
    match variant {
        theme::ThemeVariant::RunnerLight => (
            "APPEARANCE_THEME_PREVIEW_runner-light",
            "APPEARANCE_THEME_TERMINAL_runner-light",
        ),
        theme::ThemeVariant::CatppuccinLatte => (
            "APPEARANCE_THEME_PREVIEW_catppuccin-latte",
            "APPEARANCE_THEME_TERMINAL_catppuccin-latte",
        ),
        theme::ThemeVariant::RosePineDawn => (
            "APPEARANCE_THEME_PREVIEW_rose-pine-dawn",
            "APPEARANCE_THEME_TERMINAL_rose-pine-dawn",
        ),
        theme::ThemeVariant::TokyoNightDay => (
            "APPEARANCE_THEME_PREVIEW_tokyo-night-day",
            "APPEARANCE_THEME_TERMINAL_tokyo-night-day",
        ),
        theme::ThemeVariant::GruvboxLight => (
            "APPEARANCE_THEME_PREVIEW_gruvbox-light",
            "APPEARANCE_THEME_TERMINAL_gruvbox-light",
        ),
        theme::ThemeVariant::SolarizedLight => (
            "APPEARANCE_THEME_PREVIEW_solarized-light",
            "APPEARANCE_THEME_TERMINAL_solarized-light",
        ),
        theme::ThemeVariant::Carbon => (
            "APPEARANCE_THEME_PREVIEW_carbon",
            "APPEARANCE_THEME_TERMINAL_carbon",
        ),
        theme::ThemeVariant::CatppuccinMocha => (
            "APPEARANCE_THEME_PREVIEW_catppuccin-mocha",
            "APPEARANCE_THEME_TERMINAL_catppuccin-mocha",
        ),
        theme::ThemeVariant::RosePineMoon => (
            "APPEARANCE_THEME_PREVIEW_rose-pine-moon",
            "APPEARANCE_THEME_TERMINAL_rose-pine-moon",
        ),
        theme::ThemeVariant::TokyoNight => (
            "APPEARANCE_THEME_PREVIEW_tokyo-night",
            "APPEARANCE_THEME_TERMINAL_tokyo-night",
        ),
        theme::ThemeVariant::GruvboxDark => (
            "APPEARANCE_THEME_PREVIEW_gruvbox-dark",
            "APPEARANCE_THEME_TERMINAL_gruvbox-dark",
        ),
        theme::ThemeVariant::SolarizedDark => (
            "APPEARANCE_THEME_PREVIEW_solarized-dark",
            "APPEARANCE_THEME_TERMINAL_solarized-dark",
        ),
    }
}

fn preview_tokens(
    variant: theme::ThemeVariant,
    palette: runner_terminal::palette::TerminalPalette,
) -> PreviewTokens {
    // Gruvbox keeps muted earth tones on ANSI 1..5 and its vivid accents on ANSI 9..13.
    let [red, green, yellow, blue, magenta] = match variant {
        theme::ThemeVariant::GruvboxLight | theme::ThemeVariant::GruvboxDark => [
            palette.ansi[9],
            palette.ansi[10],
            palette.ansi[11],
            palette.ansi[12],
            palette.ansi[13],
        ],
        _ => [
            palette.ansi[1],
            palette.ansi[2],
            palette.ansi[3],
            palette.ansi[4],
            palette.ansi[5],
        ],
    };
    PreviewTokens {
        green: palette_rgb(green),
        comment: palette_rgb(palette.ansi[8]),
        blue: palette_rgb(blue),
        yellow: palette_rgb(yellow),
        red: palette_rgb(red),
        magenta: palette_rgb(magenta),
    }
}

fn palette_rgb(rgb: runner_terminal::palette::Rgb) -> gpui::Rgba {
    gpui::rgb(u32::from(rgb.r) << 16 | u32::from(rgb.g) << 8 | u32::from(rgb.b))
}

fn preview_bar(width_px: f32, height_px: f32, color: u32) -> gpui::Div {
    div()
        .w(rems(width_px / 16.))
        .h(rems(height_px / 16.))
        .rounded(rems((height_px / 2.) / 16.))
        .bg(gpui::rgb(color))
}

fn preview_code_row<const N: usize>(bars: [(f32, gpui::Rgba); N]) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(rems(3. / 16.))
        .children(bars.into_iter().map(|(width_px, color)| {
            div()
                .w(rems(width_px / 16.))
                .h(rems(3. / 16.))
                .rounded(rems(1.5 / 16.))
                .bg(color)
        }))
}

fn stepper_value(value: String, unit: Option<&'static str>) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(rems(3. / 16.))
        .font_family(theme::UI_MONOSPACE_FONT)
        .child(
            div()
                .text_size(theme::text_ui())
                .font_weight(FontWeight::MEDIUM)
                .child(value),
        )
        .children(unit.map(|unit| {
            div()
                .text_size(theme::text_caption())
                .text_color(theme::faint())
                .child(unit)
        }))
        .into_any_element()
}

/// A section label, with a platform tag when the section exists on one
/// platform only, above its own card.
pub(super) fn settings_section(
    label: &'static str,
    selector: &'static str,
    macos_only: bool,
    rows: Vec<AnyElement>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(rems(8. / 16.))
        .debug_selector(move || selector.into())
        .child(
            div()
                .flex()
                .items_center()
                .gap(rems(8. / 16.))
                .text_size(theme::text_body())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::muted())
                .child(label)
                .when(macos_only, |heading| {
                    heading.child(
                        div()
                            .px(rems(7. / 16.))
                            .py(rems(2. / 16.))
                            .rounded(rems(5. / 16.))
                            .border_1()
                            .border_color(theme::border())
                            .text_size(theme::text_caption())
                            .font_weight(FontWeight::NORMAL)
                            .child("macOS"),
                    )
                }),
        )
        .child(SettingsCard::new(rows))
        .into_any_element()
}

/// A stepper with its range shown to its left, as `8–32`.
fn ranged_stepper(range: String, control: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(rems(10. / 16.))
        .child(
            div()
                .text_size(theme::text_meta())
                .text_color(theme::faint())
                .child(range),
        )
        .child(control)
        .into_any_element()
}

/// The presets, plus a saved value that is not one of them so the select can
/// still show it.
pub(super) fn terminal_scrollback_options(saved: usize) -> Vec<SelectOption> {
    let mut values = TERMINAL_SCROLLBACK_PRESETS.to_vec();
    if !values.contains(&saved) {
        values.push(saved);
        values.sort_unstable();
    }
    values
        .into_iter()
        .map(|lines| {
            SelectOption::new(
                lines.to_string(),
                crate::i18n::messagef(
                    "terminal.scrollback_lines",
                    &[("lines", grouped_thousands(lines))],
                ),
            )
        })
        .collect()
}

fn grouped_thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

pub(super) fn terminal_cursor_value(value: TerminalCursorStyle) -> &'static str {
    match value {
        TerminalCursorStyle::Block => "block",
        TerminalCursorStyle::Underline => "underline",
        TerminalCursorStyle::Bar => "bar",
    }
}

pub(super) fn parse_terminal_cursor(value: &str) -> Option<TerminalCursorStyle> {
    match value {
        "block" => Some(TerminalCursorStyle::Block),
        "underline" => Some(TerminalCursorStyle::Underline),
        "bar" => Some(TerminalCursorStyle::Bar),
        _ => None,
    }
}
