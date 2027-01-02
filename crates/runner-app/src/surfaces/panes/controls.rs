use super::*;

/// Width in logical pt reserved for `action_count` 24 pt Sm layout buttons
/// separated by 4 pt gaps, so hiding unfocused layout actions never shifts
/// sibling header elements.
pub(super) fn trailing_actions_width(action_count: usize) -> f32 {
    if action_count == 0 {
        0.
    } else {
        action_count as f32 * 24. + (action_count - 1) as f32 * 4.
    }
}

/// Capabilities and focus state for the trailing layout controls
/// (Split, Maximize/Restore, Close) shared by session and peer Files headers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PaneLayoutCapabilities {
    pub(super) grouped: bool,
    pub(super) focused: bool,
    pub(super) maximized: bool,
    pub(super) split_supported: bool,
    pub(super) close_supported: bool,
}

impl PaneLayoutCapabilities {
    pub(super) fn show_actions(self) -> bool {
        !self.grouped || self.focused
    }

    pub(super) fn action_count(self) -> usize {
        usize::from(self.split_supported)
            + usize::from(self.grouped)
            + usize::from(self.close_supported)
    }

    pub(super) fn reserved_width(self) -> f32 {
        trailing_actions_width(self.action_count())
    }
}

/// Explicit drag-grip configuration supplied by each pane owner.
pub(super) struct PaneDragGripOptions {
    pub(super) draggable: bool,
    pub(super) locked: bool,
    pub(super) drag: PaneDrag,
}

pub(super) fn maximize_pane_tooltip(
    maximized: bool,
    overrides: &keymap::KeymapOverrides,
) -> String {
    let label = crate::i18n::text(if maximized {
        "ui.restore_split"
    } else {
        "ui.maximize_pane"
    });
    keymap::effective_binding("toggle-maximize-pane", overrides).map_or_else(
        || label.to_owned(),
        |combo| format!("{label} · {}", keymap::format_combo(&combo)),
    )
}

pub(super) fn pane_needs_macos_inset(
    layout: &PaneLayout,
    pane_id: &str,
    maximized: bool,
    sidebar_collapsed: bool,
) -> bool {
    (maximized
        || layout
            .root
            .leaves()
            .first()
            .is_some_and(|leaf| leaf.id == pane_id))
        && sidebar_collapsed
        && cfg!(target_os = "macos")
}

pub(super) fn drop_side(pane: Bounds<Pixels>, pointer: Point<Pixels>) -> DropSide {
    [
        (DropSide::Left, (pointer.x - pane.left()) / pane.size.width),
        (DropSide::Up, (pointer.y - pane.top()) / pane.size.height),
        (
            DropSide::Right,
            (pane.right() - pointer.x) / pane.size.width,
        ),
        (
            DropSide::Down,
            (pane.bottom() - pointer.y) / pane.size.height,
        ),
    ]
    .into_iter()
    .min_by(|(_, a), (_, b)| a.total_cmp(b))
    .expect("the four sides are a non-empty array")
    .0
}

pub(super) fn drop_preview(mut pane: Bounds<Pixels>, side: DropSide) -> Bounds<Pixels> {
    match side {
        DropSide::Left | DropSide::Right => {
            pane.size.width /= 2.;
            if side == DropSide::Right {
                pane.origin.x += pane.size.width;
            }
        }
        DropSide::Up | DropSide::Down => {
            pane.size.height /= 2.;
            if side == DropSide::Down {
                pane.origin.y += pane.size.height;
            }
        }
    }
    pane
}

pub(crate) fn drop_allowed(pane: Option<Size<Pixels>>, side: DropSide, zoom: f32) -> bool {
    split_allowed(pane, side.orientation(), zoom)
}

/// Evaluates a `PaneDrag` pointer move against one target pane.
///
/// Returns `None` when the pointer is outside `bounds` and `drop_key` was not
/// the active target, so sibling panes do not clobber another pane's preview.
/// Returns `Some(next)` when `PaneState::drop_target` should be updated.
pub(super) fn resolve_pane_drop_target(
    drag: &PaneDrag,
    drop_key: &PaneKey,
    bounds: Bounds<Pixels>,
    position: Point<Pixels>,
    zoom: f32,
    was_drop_target: bool,
) -> Option<Option<(PaneKey, DropSide)>> {
    if bounds.contains(&position) {
        let side = drop_side(bounds, position);
        let next = (drag.tab_id == drop_key.tab_id
            && drag.pane_id != drop_key.pane_id
            && drop_allowed(Some(bounds.size), side, zoom))
        .then(|| (drop_key.clone(), side));
        Some(next)
    } else if was_drop_target {
        Some(None)
    } else {
        None
    }
}

impl NativeRoot {
    pub(super) fn render_pane_drag_grip(
        &self,
        pane_id: &str,
        options: PaneDragGripOptions,
        on_mouse_down: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let PaneDragGripOptions {
            draggable,
            locked,
            drag,
        } = options;
        let selector_pane = pane_id.to_owned();
        let locked_pane = pane_id.to_owned();
        div()
            .id(SharedString::from(format!("pane-grip-{pane_id}")))
            .debug_selector(move || format!("PANE_DRAG_GRIP:{selector_pane}"))
            .flex_none()
            .mr(rems(4. / 16.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    on_mouse_down(this, window, cx);
                }),
            )
            .child(
                svg()
                    .path("grip-vertical.svg")
                    .size(rems(14. / 16.))
                    .text_color(theme::faint())
                    .group_hover("pane-header", |grip| grip.text_color(theme::muted()))
                    .hover(|grip| grip.text_color(theme::text())),
            )
            .when(draggable, |grip| {
                grip.cursor(CursorStyle::OpenHand)
                    .on_drag(drag, |drag: &PaneDrag, _, _, cx: &mut App| {
                        cx.new(|_| drag.clone())
                    })
            })
            .when(locked, |grip| {
                grip.when(cfg!(test), |el| {
                    el.debug_selector(move || format!("PANE_DRAG_GRIP_LOCKED:{locked_pane}"))
                })
                .opacity(0.4)
                .tooltip(|_, cx| {
                    runner_app::ui::tooltip::tooltip_view(
                        crate::i18n::t("ui.remote_mixed_tab_layout_locked"),
                        cx,
                    )
                })
            })
    }

    pub(super) fn render_pane_layout_controls(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        caps: PaneLayoutCapabilities,
        on_close: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !caps.show_actions() {
            self.close_and_drop_split_menu(tab_id, pane_id, cx);
            let reserved = caps.reserved_width();
            return (reserved > 0.)
                .then(|| div().flex_none().w(rems(reserved / 16.)).into_any_element());
        }

        let split_el = caps.split_supported.then(|| {
            let selector_pane = pane_id.to_owned();
            let menu = self.split_menu(SplitMenuSurface::Pane, tab_id, pane_id, window, cx);
            div()
                .flex_none()
                .when(cfg!(test), |el| {
                    el.debug_selector(move || format!("PANE_SPLIT:{selector_pane}"))
                })
                .child(menu)
        });

        let maximize_el = caps.grouped.then(|| {
            let root = cx.entity();
            let target = pane_id.to_owned();
            let selector_pane = pane_id.to_owned();
            let tooltip =
                maximize_pane_tooltip(caps.maximized, &self.settings(cx).keymap_overrides);
            div()
                .flex_none()
                .debug_selector(move || format!("PANE_MAXIMIZE:{selector_pane}"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    IconButton::new(
                        SharedString::from(format!("maximize-pane-{pane_id}")),
                        if caps.maximized {
                            "minimize-2.svg"
                        } else {
                            "maximize-2.svg"
                        },
                    )
                    .size(IconButtonSize::Sm)
                    .when(caps.maximized, |button| {
                        button.variant(ButtonVariant::Secondary)
                    })
                    .tooltip(tooltip)
                    .on_press(move |window, cx| {
                        root.update(cx, |this, cx| {
                            this.toggle_maximize_pane(&target, window, cx)
                        });
                    }),
                )
        });

        let close_el = caps.close_supported.then(|| {
            let close_root = cx.entity();
            let selector_pane = pane_id.to_owned();
            div()
                .debug_selector(move || format!("PANE_CLOSE:{selector_pane}"))
                .flex_none()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    IconButton::new(
                        SharedString::from(format!("close-pane-{pane_id}")),
                        "close.svg",
                    )
                    .size(IconButtonSize::Sm)
                    .tooltip(crate::i18n::text("ui.close_pane"))
                    .on_press(move |window, cx| {
                        close_root.update(cx, |this, cx| {
                            if this.tab_close_guarded() {
                                return;
                            }
                            on_close(this, window, cx);
                        });
                    }),
                )
        });

        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_end()
                .gap_1()
                .when(cfg!(test), |actions| {
                    actions.debug_selector(|| "PANE_HEADER_ACTIONS".into())
                })
                .children(split_el)
                .children(maximize_el)
                .children(close_el)
                .into_any_element(),
        )
    }

    pub(super) fn attach_pane_drop_target(
        &self,
        card: gpui::Stateful<Div>,
        drop_key: PaneKey,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let preview = self.panes.drop_preview_for(&drop_key);
        card.children(preview.map(|side| {
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    window.paint_quad(quad(
                        drop_preview(bounds, side),
                        px(0.),
                        theme::with_alpha(theme::accent(), 0.12),
                        px(1.),
                        theme::accent(),
                        BorderStyle::Solid,
                    ));
                },
            )
            .absolute()
            .inset_0()
        }))
        .on_drag_move::<PaneDrag>(cx.listener(
            move |this, event: &DragMoveEvent<PaneDrag>, _, cx| {
                let Some(next) = resolve_pane_drop_target(
                    event.drag(cx),
                    &drop_key,
                    event.bounds,
                    event.event.position,
                    this.settings(cx).app_zoom,
                    this.panes.is_drop_target(&drop_key),
                ) else {
                    return;
                };
                if this.panes.update_drop_target(next) {
                    cx.notify();
                }
            },
        ))
        .on_drop(cx.listener(|this, drag: &PaneDrag, window, cx| {
            this.apply_pane_drop(drag, window, cx);
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    fn sample_drag(tab_id: &str, pane_id: &str) -> PaneDrag {
        PaneDrag {
            tab_id: tab_id.into(),
            pane_id: pane_id.into(),
            label: "Sample".into(),
            icon: ChatIcon::generic("terminal.svg"),
            live: true,
        }
    }

    #[test]
    fn pane_layout_capabilities_matrix_single_split_focused_unfocused_and_reduced_caps() {
        let single_full = PaneLayoutCapabilities {
            grouped: false,
            focused: false,
            maximized: false,
            split_supported: true,
            close_supported: true,
        };
        assert!(single_full.show_actions());
        assert_eq!(single_full.action_count(), 2);
        assert_eq!(single_full.reserved_width(), 52.);

        let split_focused = PaneLayoutCapabilities {
            grouped: true,
            focused: true,
            maximized: false,
            split_supported: true,
            close_supported: true,
        };
        assert!(split_focused.show_actions());
        assert_eq!(split_focused.action_count(), 3);
        assert_eq!(split_focused.reserved_width(), 80.);

        let split_unfocused = PaneLayoutCapabilities {
            focused: false,
            ..split_focused
        };
        assert!(!split_unfocused.show_actions());
        assert_eq!(split_unfocused.action_count(), 3);
        assert_eq!(split_unfocused.reserved_width(), 80.);

        let split_no_layout = PaneLayoutCapabilities {
            grouped: true,
            focused: false,
            maximized: false,
            split_supported: false,
            close_supported: false,
        };
        assert!(!split_no_layout.show_actions());
        assert_eq!(split_no_layout.action_count(), 1);
        assert_eq!(split_no_layout.reserved_width(), 24.);

        let single_none = PaneLayoutCapabilities {
            grouped: false,
            focused: true,
            maximized: false,
            split_supported: false,
            close_supported: false,
        };
        assert!(single_none.show_actions());
        assert_eq!(single_none.action_count(), 0);
        assert_eq!(single_none.reserved_width(), 0.);
    }

    #[test]
    fn maximize_pane_tooltip_reflects_state_and_custom_binding() {
        let defaults = keymap::KeymapOverrides::new();
        let default_max = maximize_pane_tooltip(false, &defaults);
        let default_restore = maximize_pane_tooltip(true, &defaults);
        assert!(default_max.starts_with(crate::i18n::text("ui.maximize_pane")));
        assert!(default_restore.starts_with(crate::i18n::text("ui.restore_split")));
        assert!(default_max.contains(" · "));
        assert!(default_restore.contains(" · "));

        let mut unbound = keymap::KeymapOverrides::new();
        unbound.insert("toggle-maximize-pane".into(), None);
        assert_eq!(
            maximize_pane_tooltip(false, &unbound),
            crate::i18n::text("ui.maximize_pane")
        );
        assert_eq!(
            maximize_pane_tooltip(true, &unbound),
            crate::i18n::text("ui.restore_split")
        );

        let mut custom = keymap::KeymapOverrides::new();
        custom.insert(
            "toggle-maximize-pane".into(),
            Some(keymap::KeyCombo {
                meta: false,
                ctrl: true,
                alt: false,
                shift: true,
                code: "KeyM".into(),
                label: Some("M".into()),
                shift_optional: false,
            }),
        );
        let expected_combo = keymap::format_combo(
            &keymap::effective_binding("toggle-maximize-pane", &custom).unwrap(),
        );
        assert_eq!(
            maximize_pane_tooltip(false, &custom),
            format!(
                "{} · {expected_combo}",
                crate::i18n::text("ui.maximize_pane")
            )
        );
    }

    #[test]
    fn resolve_pane_drop_target_handles_valid_self_cross_tab_too_small_and_leave() {
        let wide = Bounds::new(point(px(100.), px(200.)), size(px(600.), px(400.)));
        let narrow = Bounds::new(point(px(100.), px(200.)), size(px(400.), px(400.)));
        let target = PaneKey::new("tab-a", "p2");
        let drag_p1 = sample_drag("tab-a", "p1");

        // Valid drop on each edge of a sufficiently large peer pane.
        assert_eq!(
            resolve_pane_drop_target(
                &drag_p1,
                &target,
                wide,
                point(px(120.), px(400.)),
                1.,
                false,
            ),
            Some(Some((target.clone(), DropSide::Left)))
        );
        assert_eq!(
            resolve_pane_drop_target(
                &drag_p1,
                &target,
                wide,
                point(px(680.), px(400.)),
                1.,
                false,
            ),
            Some(Some((target.clone(), DropSide::Right)))
        );
        assert_eq!(
            resolve_pane_drop_target(
                &drag_p1,
                &target,
                wide,
                point(px(400.), px(210.)),
                1.,
                false,
            ),
            Some(Some((target.clone(), DropSide::Up)))
        );
        assert_eq!(
            resolve_pane_drop_target(
                &drag_p1,
                &target,
                wide,
                point(px(400.), px(590.)),
                1.,
                false,
            ),
            Some(Some((target.clone(), DropSide::Down)))
        );

        // Self-drop and cross-tab drop inside bounds resolve to explicit clear (`Some(None)`).
        assert_eq!(
            resolve_pane_drop_target(
                &sample_drag("tab-a", "p2"),
                &target,
                wide,
                point(px(680.), px(400.)),
                1.,
                true,
            ),
            Some(None)
        );
        assert_eq!(
            resolve_pane_drop_target(
                &sample_drag("tab-b", "p1"),
                &target,
                wide,
                point(px(680.), px(400.)),
                1.,
                true,
            ),
            Some(None)
        );

        // Too narrow for horizontal split (`400 < 2 * 240`), but still tall enough for vertical.
        assert_eq!(
            resolve_pane_drop_target(
                &drag_p1,
                &target,
                narrow,
                point(px(480.), px(400.)),
                1.,
                false,
            ),
            Some(None)
        );
        assert_eq!(
            resolve_pane_drop_target(
                &drag_p1,
                &target,
                narrow,
                point(px(300.), px(590.)),
                1.,
                false,
            ),
            Some(Some((target.clone(), DropSide::Down)))
        );

        // Higher zoom tightens the floor (`600 < 2 * 240 * 1.5`).
        assert_eq!(
            resolve_pane_drop_target(
                &drag_p1,
                &target,
                wide,
                point(px(680.), px(400.)),
                1.5,
                false,
            ),
            Some(None)
        );

        // Leaving bounds clears target only when this pane was the active drop target.
        let outside = point(px(10.), px(10.));
        assert_eq!(
            resolve_pane_drop_target(&drag_p1, &target, wide, outside, 1., true),
            Some(None)
        );
        assert_eq!(
            resolve_pane_drop_target(&drag_p1, &target, wide, outside, 1., false),
            None
        );
    }

    #[test]
    fn pane_needs_macos_inset_targets_first_leaf_or_maximized_when_collapsed() {
        let mut layout = PaneLayout::single(Some("a"), &[]);
        let second = layout.split("p1", SplitOrientation::Row).unwrap();
        assert_eq!(
            pane_needs_macos_inset(&layout, "p1", false, true),
            cfg!(target_os = "macos")
        );
        assert!(!pane_needs_macos_inset(&layout, &second, false, true));
        assert_eq!(
            pane_needs_macos_inset(&layout, &second, true, true),
            cfg!(target_os = "macos")
        );
        assert!(!pane_needs_macos_inset(&layout, "p1", false, false));
        assert!(!pane_needs_macos_inset(&layout, &second, true, false));
    }
}
