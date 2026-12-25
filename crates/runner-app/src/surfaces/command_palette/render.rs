use gpui::prelude::*;
use gpui::{
    div, point, px, rems, rgb, svg, AnyElement, BoxShadow, Context, FontWeight, MouseButton,
    Render, SharedString, Window,
};

use super::catalog::{PaletteGroup, PaletteItem, PaletteLeading, PaletteScope};
use super::CommandPaletteState;
use crate::theme;

impl Render for CommandPaletteState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }

        let visible = self.visible_palette(cx);
        let total = visible.len();
        if total > 0 && self.active_index >= total {
            self.active_index = 0;
        }

        let list = if visible.is_empty() {
            self.render_empty_state()
        } else {
            let mut children: Vec<AnyElement> = Vec::with_capacity(visible.groups.len() + total);
            let mut row_index = 0usize;
            for group in &visible.groups {
                let heading = group.group.heading();
                let group_key = group.group.key();
                children.push(
                    div()
                        .when(cfg!(test), |el| {
                            el.debug_selector(move || format!("PALETTE_GROUP_{group_key}"))
                        })
                        .w_full()
                        .pt(rems(8. / 16.))
                        .pr(rems(10. / 16.))
                        .pb(rems(4. / 16.))
                        .pl(rems(10. / 16.))
                        .font_family(theme::UI_MONOSPACE_FONT)
                        .text_size(theme::text_caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::faint())
                        .child(heading)
                        .into_any_element(),
                );
                for (item_idx, item) in group.items.iter().enumerate() {
                    let index = row_index;
                    let active = index == self.active_index;
                    children.push(self.render_row(group_key, index, item, active, cx));
                    if item_idx == 0 && group.has_all_hosts_divider() {
                        children.push(
                            div()
                                .when(cfg!(test), |el| {
                                    el.debug_selector(|| "PALETTE_ALL_HOSTS_DIVIDER".into())
                                })
                                .mx(rems(6. / 16.))
                                .my(rems(2. / 16.))
                                .h(px(1.))
                                .flex_none()
                                .bg(theme::border())
                                .into_any_element(),
                        );
                    }
                    row_index += 1;
                }
            }

            div()
                .id("command-palette-list")
                .max_h(rems(420. / 16.))
                .flex()
                .flex_col()
                .gap(rems(2. / 16.))
                .overflow_y_scroll()
                .track_scroll(&self.list_scroll)
                .p(rems(8. / 16.))
                .children(children)
                .into_any_element()
        };

        let field_leading = match self.scope.pill() {
            Some((icon, label_key)) => div()
                .id("command-palette-scope-pill")
                .debug_selector(|| "COMMAND_PALETTE_PILL".into())
                .flex_none()
                .flex()
                .items_center()
                .gap(rems(6. / 16.))
                .rounded_full()
                .bg(theme::raised())
                .border_1()
                .border_color(theme::border_strong())
                .pt(rems(3. / 16.))
                .pr(rems(7. / 16.))
                .pb(rems(3. / 16.))
                .pl(rems(9. / 16.))
                .child(
                    svg()
                        .path(icon)
                        .size(rems(12. / 16.))
                        .flex_none()
                        .text_color(theme::muted()),
                )
                .child(
                    div()
                        .text_size(theme::text_ui())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(crate::i18n::text(label_key)),
                )
                .child(
                    div()
                        .id("command-palette-pill-dismiss")
                        .debug_selector(|| "COMMAND_PALETTE_PILL_DISMISS".into())
                        .group("command-palette-pill-dismiss")
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .rounded_full()
                        .capture_any_mouse_down(|_, window, _| window.prevent_default())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| this.pop_to_root(window, cx)))
                        .child(
                            svg()
                                .flex_none()
                                .path("close.svg")
                                .size(rems(11. / 16.))
                                .text_color(theme::faint())
                                .group_hover("command-palette-pill-dismiss", |icon| {
                                    icon.text_color(theme::text())
                                }),
                        ),
                )
                .into_any_element(),
            None => svg()
                .when(cfg!(test), |el| {
                    el.debug_selector(|| "COMMAND_PALETTE_ROOT_GLYPH".into())
                })
                .path("command-search.svg")
                .size(rems(14. / 16.))
                .flex_none()
                .text_color(theme::faint())
                .into_any_element(),
        };

        let field_py = if self.scope == PaletteScope::Root {
            rems(1.)
        } else {
            rems(14. / 16.)
        };

        div()
            .key_context("CommandPalette")
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(f32::from(window.viewport_size().height) * 0.14))
            .bg(gpui::rgba(0x0000008c))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.dismiss(window, cx)),
            )
            .child(
                div()
                    .debug_selector(|| "COMMAND_PALETTE_CARD".into())
                    .w_full()
                    .max_w(rems(640. / 16.))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(rems(12. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .shadow(vec![BoxShadow {
                        color: gpui::rgba(0x00000099).into(),
                        offset: point(px(0.), px(14.)),
                        blur_radius: px(40.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(rems(10. / 16.))
                            .border_b_1()
                            .border_color(theme::border())
                            .px(rems(18. / 16.))
                            .py(field_py)
                            .child(field_leading)
                            .child(div().min_w(px(0.)).flex_1().child(self.input.clone()))
                            .child(
                                div()
                                    .flex_none()
                                    .rounded(rems(4. / 16.))
                                    .bg(theme::bg())
                                    .px(rems(6. / 16.))
                                    .py(px(1.))
                                    .text_size(theme::text_caption())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::faint())
                                    .child("esc"),
                            ),
                    )
                    .child(list),
            )
            .map(crate::platform_ui::window_scrim)
            .into_any_element()
    }
}

impl CommandPaletteState {
    fn render_row(
        &self,
        group_key: &'static str,
        index: usize,
        item: &PaletteItem,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let hover_palette = cx.entity();
        let click_palette = hover_palette.clone();
        let row_id = item.id.clone();

        let leading = match &item.leading {
            PaletteLeading::Icon(icon) => icon.render(
                rems(14. / 16.),
                icon.color(
                    if item.extras.dimmed {
                        theme::faint()
                    } else {
                        theme::muted()
                    },
                    item.live,
                ),
                item.live,
            ),
            PaletteLeading::AccentIcon(path) => svg()
                .path(*path)
                .size(rems(14. / 16.))
                .flex_none()
                .text_color(theme::accent())
                .into_any_element(),
            PaletteLeading::ThemeSwatch(variant) => {
                let colors = theme::colors_for(*variant);
                div()
                    .flex_none()
                    .size(rems(14. / 16.))
                    .rounded(rems(4. / 16.))
                    .border_1()
                    .border_color(theme::border_strong())
                    .bg(rgb(colors.bg))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(rems(6. / 16.))
                            .rounded_full()
                            .bg(rgb(colors.accent)),
                    )
                    .into_any_element()
            }
        };

        let is_computer_row =
            self.scope == PaletteScope::SwitchComputer && item.group == PaletteGroup::Computers;
        let leading = if is_computer_row {
            let tile_bg = if item.is_checked {
                theme::with_alpha(theme::accent(), 0.14)
            } else {
                theme::raised()
            };
            #[cfg(test)]
            let tile_id = item.id.clone();
            div()
                .flex_none()
                .size(rems(28. / 16.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(rems(6. / 16.))
                .bg(tile_bg)
                .when(active && !item.is_checked, |tile| {
                    tile.border_1().border_color(theme::border())
                })
                .map(|tile| {
                    #[cfg(test)]
                    let tile = if tile_id == "all-hosts" {
                        crate::theme_snapshot::record_fill("PALETTE_ALL_HOSTS_TILE", tile)
                    } else if item.is_checked {
                        crate::theme_snapshot::record_fill("PALETTE_CHECKED_COMPUTER_TILE", tile)
                    } else {
                        crate::theme_snapshot::record_fill("PALETTE_UNCHECKED_COMPUTER_TILE", tile)
                    };
                    tile
                })
                .child(leading)
                .into_any_element()
        } else {
            leading
        };

        let active_hint = active.then(|| item.extras.active_hint.clone()).flatten();
        let has_trailing = item.shortcut.is_some()
            || active_hint.is_some()
            || item.is_pill
            || item.is_checked
            || item.extras.is_locked
            || item.extras.has_attention;
        let trailing = has_trailing.then(|| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(rems(6. / 16.))
                .children(active_hint.map(|hint| {
                    div()
                        .when(cfg!(test), |el| {
                            el.debug_selector(|| "PALETTE_NEW_WINDOW_HINT".into())
                        })
                        .flex_none()
                        .rounded(rems(4. / 16.))
                        .bg(theme::bg())
                        .px(rems(6. / 16.))
                        .py(rems(2. / 16.))
                        .text_size(theme::text_meta())
                        .text_color(theme::faint())
                        .child(hint)
                }))
                .children(item.shortcut.clone().map(|shortcut| {
                    div()
                        .flex_none()
                        .rounded(rems(4. / 16.))
                        .bg(theme::bg())
                        .px(rems(6. / 16.))
                        .py(rems(2. / 16.))
                        .text_size(theme::text_meta())
                        .text_color(theme::faint())
                        .child(shortcut)
                }))
                .when(item.is_pill, |el| {
                    el.child(
                        svg()
                            .path("chevron-right.svg")
                            .size(rems(12. / 16.))
                            .flex_none()
                            .text_color(theme::faint()),
                    )
                })
                .when(item.extras.has_attention, |el| {
                    el.child(
                        div()
                            .when(cfg!(test), |dot| {
                                dot.debug_selector(|| "PALETTE_COMPUTER_ATTENTION".into())
                            })
                            .flex_none()
                            .size(rems(7. / 16.))
                            .rounded_full()
                            .bg(theme::accent()),
                    )
                })
                .when(item.extras.is_locked, |el| {
                    el.child(
                        svg()
                            .when(cfg!(test), |lock| {
                                lock.debug_selector(|| "PALETTE_COMPUTER_LOCK".into())
                            })
                            .path("lock.svg")
                            .size(rems(13. / 16.))
                            .flex_none()
                            .text_color(theme::faint()),
                    )
                })
                .when(item.is_checked, |el| {
                    el.child(
                        svg()
                            .when(cfg!(test), |check| {
                                check.debug_selector(|| "PALETTE_ROW_CHECK".into())
                            })
                            .path("check.svg")
                            .size(rems(13. / 16.))
                            .flex_none()
                            .text_color(theme::accent()),
                    )
                })
        });

        div()
            .id(SharedString::from(format!(
                "command-palette-{group_key}-{}",
                item.id
            )))
            .when(cfg!(test), |el| {
                el.debug_selector(move || format!("PALETTE_ROW_{row_id}"))
            })
            .w_full()
            .h(if is_computer_row {
                rems(36. / 16.)
            } else {
                rems(32. / 16.)
            })
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap(rems(12. / 16.))
            .rounded(rems(6. / 16.))
            .px(rems(10. / 16.))
            .cursor_pointer()
            .when(active, |row| row.bg(theme::raised()))
            .when(!active, |row| {
                row.hover(|row| row.bg(palette_alpha(theme::raised(), 0.6)))
            })
            .on_hover(move |hovered, _, cx| {
                if *hovered {
                    hover_palette.update(cx, |palette, palette_cx| {
                        palette.set_active(index, palette_cx)
                    });
                }
            })
            .on_click(move |event: &gpui::ClickEvent, window, cx| {
                click_palette.update(cx, |palette, palette_cx| {
                    palette.select(index, event.modifiers().shift, window, palette_cx)
                });
            })
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(rems(10. / 16.))
                    .child(leading)
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(theme::text_body())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if item.extras.dimmed {
                                theme::faint()
                            } else {
                                theme::text()
                            })
                            .child(item.label.clone()),
                    )
                    .children(item.context.clone().map(|context| {
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(theme::text_ui())
                            .text_color(theme::faint())
                            .child(context)
                    })),
            )
            .children(trailing)
            .into_any_element()
    }

    fn render_empty_state(&self) -> AnyElement {
        if self.scope == PaletteScope::Search {
            let trimmed = self.query.trim();
            let title = if trimmed.is_empty() {
                crate::i18n::text("palette.empty.no_places").to_owned()
            } else {
                crate::i18n::tf(
                    "palette.empty.no_places_match",
                    &[("query", trimmed.to_owned())],
                )
            };
            return div()
                .debug_selector(|| "PALETTE_SEARCH_EMPTY_HINT".into())
                .w_full()
                .px(rems(1.))
                .py(rems(36. / 16.))
                .flex()
                .flex_col()
                .items_center()
                .gap(rems(8. / 16.))
                .child(
                    div()
                        .text_size(theme::text_body())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::muted())
                        .child(title),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(rems(6. / 16.))
                        .text_size(theme::text_ui())
                        .text_color(theme::faint())
                        .child(crate::i18n::text("palette.empty.hint_prefix"))
                        .child(
                            div()
                                .rounded(rems(4. / 16.))
                                .border_1()
                                .border_color(theme::border())
                                .bg(theme::bg())
                                .px(rems(6. / 16.))
                                .py(px(1.))
                                .text_size(theme::text_meta())
                                .text_color(theme::muted())
                                .child(crate::i18n::text("palette.empty.hint_key")),
                        )
                        .child(crate::i18n::text("palette.empty.hint_suffix")),
                )
                .into_any_element();
        }

        div()
            .px_3()
            .py_6()
            .text_center()
            .text_size(theme::text_ui())
            .text_color(theme::faint())
            .child(crate::i18n::text("ui.no_matches"))
            .into_any_element()
    }
}

fn palette_alpha(mut color: gpui::Hsla, alpha: f32) -> gpui::Hsla {
    color.a = alpha;
    color
}
