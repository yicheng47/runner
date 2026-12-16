use gpui::{CursorStyle, DragMoveEvent, MouseButton};

use super::*;
use crate::app_settings::TERMINAL_FALLBACK_FONTS_MAX;

pub(super) const TERMINAL_FALLBACK_FONTS_COLLAPSED_LIMIT: usize = 6;

#[derive(Default)]
pub(crate) struct TerminalFallbackFontsState {
    pub(crate) expanded: bool,
    pub(crate) dragged: Option<String>,
    pub(crate) drop_target: Option<(String, bool)>,
}

impl TerminalFallbackFontsState {
    pub(crate) fn clear_drag(&mut self) -> bool {
        self.dragged.take().is_some() | self.drop_target.take().is_some()
    }

    pub(crate) fn sync_count(&mut self, len: usize) {
        if len <= TERMINAL_FALLBACK_FONTS_COLLAPSED_LIMIT {
            self.expanded = false;
        }
    }
}

#[derive(Clone)]
struct TerminalFallbackFontDrag {
    family: String,
    priority: usize,
}

impl Render for TerminalFallbackFontDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "SETTINGS_TERMINAL_FALLBACK_DRAG_PREVIEW".into())
            .h(rems(34. / 16.))
            .px(rems(10. / 16.))
            .rounded(rems(7. / 16.))
            .border_1()
            .border_color(theme::accent())
            .bg(theme::panel())
            .when(!theme::is_glass(), |ghost| {
                ghost.shadow(vec![BoxShadow {
                    color: gpui::rgba(0x00000077).into(),
                    offset: gpui::point(px(0.), px(8.)),
                    blur_radius: px(20.),
                    spread_radius: px(0.),
                    inset: false,
                }])
            })
            .flex()
            .items_center()
            .gap(rems(8. / 16.))
            .child(
                svg()
                    .path("grip-vertical.svg")
                    .size(rems(14. / 16.))
                    .flex_none()
                    .text_color(theme::accent()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(rems(12. / 16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::accent())
                    .child(self.priority.to_string()),
            )
            .child(
                div()
                    .max_w(rems(220. / 16.))
                    .truncate()
                    .text_size(theme::text_body())
                    .text_color(theme::text())
                    .child(self.family.clone()),
            )
    }
}

/// Supported installed families available to append to the ordered fallback
/// list: excludes the active primary, already-added entries, dot-prefixed
/// families, bundled JetBrainsMono Nerd Font Mono, macOS PingFang* (#730),
/// and bundled in-memory Inter on macOS and Windows.
pub(super) fn terminal_fallback_add_options(
    primary: &TerminalFontFamily,
    selected: &[String],
    cx: &App,
) -> Vec<SelectOption> {
    use crate::terminal::fonts::FontFamilyCache;
    let Some(families) = FontFamilyCache::loaded(cx) else {
        return Vec::new();
    };
    let mut installed = families
        .all
        .iter()
        .filter(|name| {
            name.as_str() != primary.family()
                && !selected.iter().any(|existing| existing == name.as_str())
                && crate::app_settings::terminal_fallback_is_supported(name)
        })
        .map(|name| SelectOption::new(name, name.clone()))
        .collect::<Vec<_>>();
    installed.sort_by(|a, b| {
        a.label
            .to_lowercase()
            .cmp(&b.label.to_lowercase())
            .then_with(|| a.label.cmp(&b.label))
    });
    installed.dedup_by(|a, b| a.value == b.value);
    if let Some(first) = installed.first_mut() {
        *first = first.clone().section(crate::i18n::message("ui.installed"));
    }
    installed
}

pub(super) fn terminal_fallback_drop_index(
    order: &[String],
    dragged: &str,
    hovered: &str,
    after: bool,
) -> Option<usize> {
    if hovered == dragged {
        return None;
    }
    let from_index = order.iter().position(|family| family == dragged)?;
    let hovered_index = order.iter().position(|family| family == hovered)?;
    let target_index = order[..hovered_index + usize::from(after)]
        .iter()
        .filter(|family| family.as_str() != dragged)
        .count();
    (target_index != from_index).then_some(target_index)
}

impl NativeRoot {
    pub(super) fn add_terminal_fallback_font(&mut self, family: &str, cx: &mut Context<Self>) {
        let changed = self.update_app_settings(cx, true, |settings| {
            settings.add_terminal_fallback_font(family)
        });
        if !changed {
            return;
        }
        let len = self.settings(cx).terminal_fallback_font_families.len();
        if len > TERMINAL_FALLBACK_FONTS_COLLAPSED_LIMIT {
            self.settings_page.terminal_fallback_fonts.expanded = true;
        }
        cx.notify();
    }

    pub(super) fn remove_terminal_fallback_font(&mut self, family: &str, cx: &mut Context<Self>) {
        let changed = self.update_app_settings(cx, true, |settings| {
            settings.remove_terminal_fallback_font(family)
        });
        if !changed {
            return;
        }
        let len = self.settings(cx).terminal_fallback_font_families.len();
        self.settings_page.terminal_fallback_fonts.sync_count(len);
        self.settings_page.terminal_fallback_fonts.clear_drag();
        cx.notify();
    }

    fn commit_terminal_fallback_drop(&mut self, dragged: &str, cx: &mut Context<Self>) {
        let target = self
            .settings_page
            .terminal_fallback_fonts
            .drop_target
            .clone();
        self.settings_page.terminal_fallback_fonts.clear_drag();
        let Some((hovered, after)) = target else {
            cx.notify();
            return;
        };
        let target_index = terminal_fallback_drop_index(
            &self.settings(cx).terminal_fallback_font_families,
            dragged,
            &hovered,
            after,
        );
        let Some(target_index) = target_index else {
            cx.notify();
            return;
        };
        self.update_app_settings(cx, true, |settings| {
            settings.move_terminal_fallback_font(dragged, target_index)
        });
        cx.notify();
    }

    pub(super) fn render_terminal_fallback_row(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let families = self.settings(cx).terminal_fallback_font_families.clone();
        self.settings_page
            .terminal_fallback_fonts
            .sync_count(families.len());
        if !cx.has_active_drag() {
            self.settings_page.terminal_fallback_fonts.clear_drag();
        }
        let expanded = self.settings_page.terminal_fallback_fonts.expanded;
        let collapsed = families.len() > TERMINAL_FALLBACK_FONTS_COLLAPSED_LIMIT && !expanded;
        let visible_count = if collapsed {
            TERMINAL_FALLBACK_FONTS_COLLAPSED_LIMIT
        } else {
            families.len()
        };
        let dragged = self.settings_page.terminal_fallback_fonts.dragged.clone();
        let drop_target = self
            .settings_page
            .terminal_fallback_fonts
            .drop_target
            .clone();
        let loaded_fonts = crate::terminal::fonts::FontFamilyCache::loaded(cx);

        let description = if families.is_empty() {
            crate::i18n::text("terminal.fallback_fonts_empty_description")
        } else {
            crate::i18n::text("terminal.fallback_fonts_active_description")
        };

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(rems(24. / 16.))
            .px_4()
            .py_3()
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
                                    .text_size(theme::text_body())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::text())
                                    .child(crate::i18n::text("terminal.fallback_fonts")),
                            )
                            .children(
                                (families.len() > TERMINAL_FALLBACK_FONTS_COLLAPSED_LIMIT).then(
                                    || {
                                        div()
                                            .debug_selector(|| {
                                                "SETTINGS_TERMINAL_FALLBACK_COUNT".into()
                                            })
                                            .text_size(rems(12. / 16.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme::muted())
                                            .child(format!(
                                                "{} / {TERMINAL_FALLBACK_FONTS_MAX}",
                                                families.len()
                                            ))
                                    },
                                ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .child(description),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .debug_selector(|| "SETTINGS_TERMINAL_FALLBACK_ADD".into())
                    .child(self.settings_page.terminal_fallback_add.clone()),
            );

        let chips_section = (!families.is_empty()).then(|| {
            let mut chip_elements = families
                .iter()
                .take(visible_count)
                .enumerate()
                .map(|(index, family)| {
                    let priority = index + 1;
                    let family_owned = family.clone();
                    let drag = TerminalFallbackFontDrag {
                        family: family_owned.clone(),
                        priority,
                    };
                    let drag_root = cx.entity();
                    let hovered_family = family_owned.clone();
                    let remove_family = family_owned.clone();
                    let tooltip_family = SharedString::from(family_owned.clone());
                    let is_dragged = dragged.as_deref() == Some(family.as_str());
                    let is_before = !is_dragged
                        && drop_target
                            .as_ref()
                            .is_some_and(|(target, after)| target == family && !*after);
                    let is_after = !is_dragged
                        && drop_target
                            .as_ref()
                            .is_some_and(|(target, after)| target == family && *after);
                    let missing = loaded_fonts.is_some_and(|loaded| {
                        !loaded.all.iter().any(|name| name == family.as_str())
                    });

                    let remove_button = div()
                        .id(SharedString::from(format!(
                            "settings-terminal-fallback-remove-{index}"
                        )))
                        .debug_selector(move || {
                            format!("SETTINGS_TERMINAL_FALLBACK_REMOVE:{index}")
                        })
                        .size(rems(24. / 16.))
                        .flex_none()
                        .rounded(rems(5. / 16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|b| b.bg(theme::with_alpha(theme::surface_selected(), 0.7)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_terminal_fallback_font(&remove_family, cx);
                        }))
                        .child(
                            svg()
                                .path("close.svg")
                                .size(rems(14. / 16.))
                                .text_color(theme::muted()),
                        );

                    let chip = div()
                        .id(SharedString::from(format!(
                            "settings-terminal-fallback-chip-{index}"
                        )))
                        .debug_selector(move || format!("SETTINGS_TERMINAL_FALLBACK_CHIP:{index}"))
                        .relative()
                        .h(rems(34. / 16.))
                        .pl(rems(10. / 16.))
                        .pr(rems(5. / 16.))
                        .rounded(rems(7. / 16.))
                        .bg(theme::raised())
                        .flex()
                        .items_center()
                        .gap(rems(8. / 16.))
                        .cursor(CursorStyle::OpenHand)
                        .when(is_dragged, |chip| chip.opacity(0.4))
                        .on_drag(drag, move |drag: &TerminalFallbackFontDrag, _, _, cx| {
                            drag_root.update(cx, |this, cx| {
                                this.settings_page.terminal_fallback_fonts.dragged =
                                    Some(drag.family.clone());
                                this.settings_page.terminal_fallback_fonts.drop_target = None;
                                if this.settings(cx).terminal_fallback_font_families.len()
                                    > TERMINAL_FALLBACK_FONTS_COLLAPSED_LIMIT
                                {
                                    this.settings_page.terminal_fallback_fonts.expanded = true;
                                }
                                this.settings_page
                                    .terminal_fallback_add
                                    .update(cx, |select, cx| select.close(cx));
                                cx.notify();
                            });
                            cx.new(|_| drag.clone())
                        })
                        .on_drag_move::<TerminalFallbackFontDrag>(cx.listener(
                            move |this, event: &DragMoveEvent<TerminalFallbackFontDrag>, _, cx| {
                                if !event.bounds.contains(&event.event.position) {
                                    return;
                                }
                                let after = event.event.position.x > event.bounds.center().x;
                                let dragged = event.drag(cx).family.clone();
                                let target = terminal_fallback_drop_index(
                                    &this.settings(cx).terminal_fallback_font_families,
                                    &dragged,
                                    &hovered_family,
                                    after,
                                )
                                .map(|_| (hovered_family.clone(), after));
                                if this.settings_page.terminal_fallback_fonts.drop_target != target
                                {
                                    this.settings_page.terminal_fallback_fonts.drop_target = target;
                                    cx.notify();
                                }
                            },
                        ))
                        .on_drop(cx.listener(|this, drag: &TerminalFallbackFontDrag, _, cx| {
                            this.commit_terminal_fallback_drop(&drag.family, cx);
                        }))
                        .children(is_before.then(|| {
                            div()
                                .debug_selector(|| "SETTINGS_TERMINAL_FALLBACK_DROP_BEFORE".into())
                                .absolute()
                                .left(rems(-5. / 16.))
                                .top(rems(3. / 16.))
                                .w(px(2.))
                                .h(rems(28. / 16.))
                                .rounded(px(1.))
                                .bg(theme::accent())
                        }))
                        .children(is_after.then(|| {
                            div()
                                .debug_selector(|| "SETTINGS_TERMINAL_FALLBACK_DROP_AFTER".into())
                                .absolute()
                                .right(rems(-5. / 16.))
                                .top(rems(3. / 16.))
                                .w(px(2.))
                                .h(rems(28. / 16.))
                                .rounded(px(1.))
                                .bg(theme::accent())
                        }))
                        .child(
                            svg()
                                .path("grip-vertical.svg")
                                .size(rems(14. / 16.))
                                .flex_none()
                                .text_color(theme::muted()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(rems(12. / 16.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::muted())
                                .child(priority.to_string()),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "settings-terminal-fallback-name-{index}"
                                )))
                                .debug_selector(move || {
                                    format!("SETTINGS_TERMINAL_FALLBACK_NAME:{index}")
                                })
                                .max_w(rems(220. / 16.))
                                .min_w(px(0.))
                                .truncate()
                                .text_size(theme::text_body())
                                .text_color(theme::text())
                                .tooltip(move |_, cx| {
                                    runner_app::ui::tooltip::tooltip_view(
                                        tooltip_family.clone(),
                                        cx,
                                    )
                                })
                                .child(family_owned),
                        )
                        .children(missing.then(|| {
                            div()
                                .debug_selector(move || {
                                    format!("SETTINGS_TERMINAL_FALLBACK_MISSING:{index}")
                                })
                                .flex_none()
                                .text_size(rems(12. / 16.))
                                .text_color(theme::muted())
                                .child(crate::i18n::text("ui.not_installed"))
                        }))
                        .child(remove_button);

                    #[cfg(test)]
                    let chip = if index == 0 {
                        crate::theme_snapshot::note_fill("SETTINGS_TERMINAL_FALLBACK_CHIP:0", chip)
                    } else {
                        chip
                    };

                    chip.into_any_element()
                })
                .collect::<Vec<_>>();

            if collapsed {
                let hidden = families.len() - TERMINAL_FALLBACK_FONTS_COLLAPSED_LIMIT;
                chip_elements.push(
                    div()
                        .id("settings-terminal-fallback-more")
                        .debug_selector(|| "SETTINGS_TERMINAL_FALLBACK_MORE".into())
                        .h(rems(34. / 16.))
                        .px(rems(12. / 16.))
                        .rounded(rems(7. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .flex()
                        .items_center()
                        .gap(rems(5. / 16.))
                        .cursor_pointer()
                        .text_size(rems(12. / 16.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::muted())
                        .hover(|b| b.bg(theme::raised()).text_color(theme::text()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings_page.terminal_fallback_fonts.expanded = true;
                            cx.notify();
                        }))
                        .child(crate::i18n::tf(
                            "terminal.fallback_fonts_more",
                            &[("count", hidden.to_string())],
                        ))
                        .child(
                            svg()
                                .path("chevron-down.svg")
                                .size(rems(13. / 16.))
                                .flex_none()
                                .text_color(theme::muted()),
                        )
                        .into_any_element(),
                );
            } else if families.len() > TERMINAL_FALLBACK_FONTS_COLLAPSED_LIMIT {
                chip_elements.push(
                    div()
                        .id("settings-terminal-fallback-less")
                        .debug_selector(|| "SETTINGS_TERMINAL_FALLBACK_LESS".into())
                        .h(rems(34. / 16.))
                        .px(rems(12. / 16.))
                        .rounded(rems(7. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .flex()
                        .items_center()
                        .gap(rems(5. / 16.))
                        .cursor_pointer()
                        .text_size(rems(12. / 16.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::muted())
                        .hover(|b| b.bg(theme::raised()).text_color(theme::text()))
                        .on_drag_move::<TerminalFallbackFontDrag>(cx.listener(
                            |this, event: &DragMoveEvent<TerminalFallbackFontDrag>, _, cx| {
                                if event.bounds.contains(&event.event.position)
                                    && this
                                        .settings_page
                                        .terminal_fallback_fonts
                                        .drop_target
                                        .take()
                                        .is_some()
                                {
                                    cx.notify();
                                }
                            },
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings_page.terminal_fallback_fonts.expanded = false;
                            cx.notify();
                        }))
                        .child(crate::i18n::text("terminal.fallback_fonts_show_less"))
                        .child(
                            svg()
                                .path("chevron-up.svg")
                                .size(rems(13. / 16.))
                                .flex_none()
                                .text_color(theme::muted()),
                        )
                        .into_any_element(),
                );
            }

            div()
                .debug_selector(|| "SETTINGS_TERMINAL_FALLBACK_CHIPS".into())
                .w_full()
                .px_4()
                .pb_3()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(rems(8. / 16.))
                .on_drag_move::<TerminalFallbackFontDrag>(cx.listener(
                    |this, event: &DragMoveEvent<TerminalFallbackFontDrag>, _, cx| {
                        if !event.bounds.contains(&event.event.position)
                            && this
                                .settings_page
                                .terminal_fallback_fonts
                                .drop_target
                                .take()
                                .is_some()
                        {
                            cx.notify();
                        }
                    },
                ))
                .on_drop(cx.listener(|this, drag: &TerminalFallbackFontDrag, _, cx| {
                    this.commit_terminal_fallback_drop(&drag.family, cx);
                }))
                .children(chip_elements)
        });

        div()
            .debug_selector(|| "SETTINGS_TERMINAL_FALLBACK_FONTS".into())
            .flex()
            .flex_col()
            .child(header)
            .children(chips_section)
            .into_any_element()
    }
}
