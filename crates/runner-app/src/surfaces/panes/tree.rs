use super::*;

impl NativeRoot {
    /// Split menus and pane sizes are keyed by tab *and* pane, because a pane
    /// id such as `p1` exists in every tab; drop everything the active tab
    /// does not have so a switch cannot inherit the other tab's measurement
    /// or leave its menu hanging open.
    pub(super) fn prune_pane_state(&mut self, layout: &PaneLayout) {
        let panes = layout
            .root
            .leaves()
            .into_iter()
            .map(|leaf| leaf.id.as_str())
            .collect::<HashSet<_>>();
        let tab_id = layout.id.as_str();
        let region_keys = panes
            .iter()
            .map(|pane| format!("pane:{tab_id}:{pane}"))
            .collect::<HashSet<_>>();
        self.render_regions
            .retain(|key, _| !key.starts_with("pane:") || region_keys.contains(key));
        self.panes
            .rendered_statuses
            .retain(|id, _| panes.contains(id.as_str()));
        let empty_panes = layout
            .root
            .leaves()
            .into_iter()
            .filter(|leaf| leaf.is_empty())
            .map(|leaf| leaf.id.as_str())
            .collect::<HashSet<_>>();
        self.panes.retain_split_menus_for_tab(tab_id, &panes);
        self.panes
            .split_source_cwd
            .retain(|key, _| key.tab_id == tab_id && empty_panes.contains(key.pane_id.as_str()));
        self.front_page_pane_bounds_mut()
            .retain(|key, _| key.tab_id == tab_id && panes.contains(key.pane_id.as_str()));
    }

    pub(super) fn close_and_drop_split_menu(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(menu) = self.panes.split_menus.remove(&SplitMenuKey {
            surface: SplitMenuSurface::Pane,
            tab_id: tab_id.to_owned(),
            pane_id: pane_id.to_owned(),
        }) {
            menu.update(cx, |menu, menu_cx| {
                if menu.is_open() {
                    menu.close(menu_cx);
                }
            });
        }
    }

    /// The split menu for one pane. The header and an identity line differ
    /// only in trigger size, so each keeps its own entity rather than
    /// resizing a shared one when a tab is split or collapsed.
    pub(super) fn split_menu(
        &mut self,
        surface: SplitMenuSurface,
        tab_id: &str,
        pane_id: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Entity<PopoverMenu> {
        let key = PaneKey::new(tab_id, pane_id);
        let menu = self
            .panes
            .split_menus
            .entry(SplitMenuKey {
                surface,
                tab_id: key.tab_id.clone(),
                pane_id: key.pane_id.clone(),
            })
            .or_insert_with(|| {
                let id = SharedString::from(format!("split-menu-{}-{pane_id}", surface.key()));
                let open_root = cx.weak_entity();
                let bounds_root = cx.weak_entity();
                cx.new(move |menu_cx| {
                    let menu = PopoverMenu::new(
                        id,
                        menu_cx.focus_handle(),
                        Vec::new(),
                        Rc::new(|_, _, _| {}),
                        menu_cx,
                    )
                    .min_width(px(196.))
                    .trigger_icon("columns-2.svg")
                    .without_trigger_tooltip()
                    .on_open_changed(move |open, cx| {
                        let _ = open_root.update(cx, |this, cx| {
                            this.note_first_time_tip_menu_open_changed(open, cx);
                        });
                    })
                    .on_anchor_bounds_changed(move |cx| {
                        let _ = bounds_root.update(cx, |this, cx| {
                            if this.first_time_tip_needs_anchor_update(cx) {
                                cx.notify();
                            }
                        });
                    });
                    match surface {
                        SplitMenuSurface::Pane => menu.trigger_size(IconButtonSize::Sm),
                    }
                })
            })
            .clone();
        let settings = self.settings(cx);
        let zoom = settings.app_zoom;
        let overrides = settings.keymap_overrides.clone();
        let mut files_enabled = settings.files_view;
        let mut changes_enabled = settings.changes_view;
        let remote = self.remote_client.is_active();
        let remote_layout_locked = self.remote_tab_layout_locked(tab_id, cx);
        let supports_start_shell = self.front_page_client(cx).supports(&["startShell"]);
        let layout = self
            .front_page_layout()
            .filter(|layout| layout.id == tab_id);
        let empty_leaf =
            layout.is_some_and(|layout| layout.leaf(pane_id).is_some_and(PaneLeaf::is_empty));
        let (known_is_git, review_count) = if empty_leaf && !remote {
            if let Some((l_files, l_changes, l_git, l_count)) =
                self.launcher_split_menu_state(&key, cx)
            {
                files_enabled = l_files;
                changes_enabled = l_changes;
                (l_git, l_count)
            } else {
                (
                    layout.and_then(|layout| {
                        self.pane_source_is_git(layout, pane_id, Some(window), cx)
                    }),
                    layout.and_then(|layout| self.pane_review_count(layout, pane_id, window, cx)),
                )
            }
        } else {
            (
                layout
                    .and_then(|layout| self.pane_source_is_git(layout, pane_id, Some(window), cx)),
                layout.and_then(|layout| self.pane_review_count(layout, pane_id, window, cx)),
            )
        };
        let source_is_files = layout
            .is_some_and(|layout| layout.leaf(pane_id).and_then(PaneLeaf::files_app).is_some());
        let (items, actions) = split_menu_items_and_actions(
            self.split_pane_bounds(tab_id, pane_id, window, cx),
            zoom,
            &overrides,
            SplitMenuOptions {
                remote,
                remote_layout_locked,
                supports_start_shell,
                files_enabled,
                changes_enabled,
                source_is_files,
                known_is_git,
                review_count,
            },
        );
        let root = cx.entity();
        let target_tab = tab_id.to_owned();
        let target_pane = pane_id.to_owned();
        let highlighted = surface == SplitMenuSurface::Pane
            && self.split_button_highlighted_for_tip(tab_id, pane_id);
        menu.update(cx, |menu, menu_cx| {
            menu.set_trigger_highlighted(highlighted, menu_cx);
            menu.set_items_and_handler(
                items,
                Rc::new(move |index, window, cx| {
                    let Some(action) = actions.get(index).copied() else {
                        return;
                    };
                    let tab_id = target_tab.clone();
                    let pane_id = target_pane.clone();
                    root.update(cx, |this, cx| match action {
                        SplitMenuAction::SplitRight => {
                            this.split_pane(&pane_id, SplitOrientation::Row, window, cx);
                        }
                        SplitMenuAction::SplitDown => {
                            this.split_pane(&pane_id, SplitOrientation::Column, window, cx);
                        }
                        SplitMenuAction::Files | SplitMenuAction::Changes => {
                            let intent = if action == SplitMenuAction::Files {
                                PeerFilesIntent::ShowFiles
                            } else {
                                PeerFilesIntent::ShowChanges {
                                    force_uncommitted: false,
                                }
                            };
                            let layout = this
                                .tabs
                                .tabs()
                                .iter()
                                .find(|layout| layout.id == tab_id)
                                .cloned();
                            let is_empty = layout
                                .as_ref()
                                .and_then(|layout| layout.leaf(&pane_id))
                                .is_some_and(PaneLeaf::is_empty);
                            let origin = if is_empty {
                                let pane_key = PaneKey::new(&tab_id, &pane_id);
                                if start_surface_visible(layout.as_ref()) {
                                    let (project_id, cwd) =
                                        this.launcher_files_target(Some(&pane_key), cx);
                                    PeerFilesOrigin::NewTabLauncher {
                                        empty_tab_id: Some(tab_id),
                                        project_id,
                                        cwd,
                                    }
                                } else {
                                    PeerFilesOrigin::SplitLauncher {
                                        tab_id,
                                        pane_id,
                                        cwd: this.launcher_files_cwd(Some(&pane_key), cx),
                                    }
                                }
                            } else {
                                PeerFilesOrigin::TabPane {
                                    tab_id,
                                    source_pane_id: pane_id,
                                    from_click: true,
                                    from_split_menu: true,
                                }
                            };
                            this.open_peer_files(origin, intent, window, cx);
                        }
                        SplitMenuAction::Terminal => {
                            this.split_pane_terminal(&pane_id, window, cx);
                        }
                    });
                }),
                menu_cx,
            );
        });
        menu
    }

    /// The size a split of `pane_id` is judged against. A maximized pane is
    /// measured filling the tab, but it splits in its restored place, so its
    /// share of the split layout is what counts.
    pub(crate) fn split_pane_bounds(
        &self,
        tab_id: &str,
        pane_id: &str,
        window: &Window,
        cx: &App,
    ) -> Option<Size<Pixels>> {
        let measured = self
            .front_page_pane_bounds()
            .get(&PaneKey::new(tab_id, pane_id))
            .copied()?;
        let Some(layout) = self
            .front_page_layout()
            .filter(|layout| layout.id == tab_id)
            .filter(|layout| self.panes.is_pane_maximized(layout, pane_id))
        else {
            return Some(measured);
        };
        Some(restored_pane_size(
            measured,
            layout,
            pane_id,
            self.settings(cx).app_zoom,
            runner_app::ui::work_card::island_hairline(window),
        ))
    }

    pub(crate) fn render_pane_node(
        &mut self,
        node: &PaneNode,
        layout: &PaneLayout,
        transition: Option<&ActivePaneTransition>,
        allow_resize: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_card_pane_node(node, layout, transition, allow_resize, window, cx)
    }

    pub(super) fn render_card_pane_node(
        &mut self,
        node: &PaneNode,
        layout: &PaneLayout,
        transition: Option<&ActivePaneTransition>,
        allow_resize: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let inner = match node {
            PaneNode::Leaf(leaf) => {
                let incoming_target_size = transition.and_then(|active| match &active.kind {
                    PaneTransitionKind::Split {
                        incoming_pane_id,
                        incoming_target_size,
                        ..
                    } if incoming_pane_id == &leaf.id => *incoming_target_size,
                    _ => None,
                });
                let key = format!("pane:{}:{}", layout.id, leaf.id);
                let leaf = leaf.clone();
                let layout = layout.clone();
                self.cached_region(
                    key,
                    gpui::StyleRefinement::default().size_full(),
                    move |root, window, cx| {
                        root.render_pane(
                            &leaf,
                            &layout,
                            allow_resize,
                            incoming_target_size,
                            window,
                            cx,
                        )
                    },
                    cx,
                )
            }
            PaneNode::Split(split) => {
                #[cfg(test)]
                crate::render_counts::count_render(&format!("split:{}", split.id), cx);
                let a = self.render_card_pane_node(
                    &split.a,
                    layout,
                    transition,
                    allow_resize,
                    window,
                    cx,
                );
                let b = self.render_card_pane_node(
                    &split.b,
                    layout,
                    transition,
                    allow_resize,
                    window,
                    cx,
                );
                let split_bloom = transition.and_then(|active| match &active.kind {
                    PaneTransitionKind::Split {
                        split_id,
                        target_sizes,
                        ..
                    } if split_id == &split.id => Some((
                        split_animated_shares(*target_sizes, active.progress),
                        split_animated_gutter(active.progress),
                        split_bloom_scale(active.progress),
                        split_bloom_opacity(active.raw_progress),
                        active.progress,
                    )),
                    _ => None,
                });
                let split_id = split.id.clone();
                let orientation = split.orientation;
                let zoom = self.settings(cx).app_zoom;
                let drag = SplitResizeDrag {
                    split_id: split.id.clone(),
                    orientation,
                };
                let layout_editable = self.front_page_client(cx).supports(&["layout"])
                    && !self.remote_tab_layout_locked(&layout.id, cx);
                let gutter = resize_strip(
                    "pane-gutter",
                    match orientation {
                        SplitOrientation::Row => ResizeAxis::Columns,
                        SplitOrientation::Column => ResizeAxis::Rows,
                    },
                    self.front_page_resizing_split() == Some(split.id.as_str()),
                    runner_app::ui::work_card::ISLAND_GAP,
                    zoom,
                    None,
                    false,
                )
                .id(SharedString::from(format!("gutter-{}", split.id)))
                .when(layout_editable, |gutter| {
                    gutter.on_drag(drag, |drag: &SplitResizeDrag, _, _, cx: &mut App| {
                        cx.new(|_| drag.clone())
                    })
                })
                .when(!layout_editable, |gutter| {
                    let locked = self.remote_tab_layout_locked(&layout.id, cx);
                    gutter.cursor(CursorStyle::Arrow).when(locked, |gutter| {
                        gutter.tooltip(|_, cx| {
                            runner_app::ui::tooltip::tooltip_view(
                                crate::i18n::t("ui.remote_mixed_tab_layout_locked"),
                                cx,
                            )
                        })
                    })
                });
                let content = match split_bloom {
                    Some((anim_sizes, anim_gutter, scale, opacity, progress)) => {
                        let anim_first = anim_sizes[0] / 100.;
                        let anim_second = anim_sizes[1] / 100.;
                        let anim_gutter_px = anim_gutter * zoom;
                        let a_wrap = div()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .when(orientation == SplitOrientation::Row, |pane| {
                                pane.flex_basis(px(0.)).flex_grow(anim_first).h_full()
                            })
                            .when(orientation == SplitOrientation::Column, |pane| {
                                pane.flex_basis(px(0.)).flex_grow(anim_first).w_full()
                            })
                            .child(a);
                        let b_spacer = div()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .when(orientation == SplitOrientation::Row, |pane| {
                                pane.flex_basis(px(0.)).flex_grow(anim_second).h_full()
                            })
                            .when(orientation == SplitOrientation::Column, |pane| {
                                pane.flex_basis(px(0.)).flex_grow(anim_second).w_full()
                            });
                        let base_gutter = match orientation {
                            SplitOrientation::Row => {
                                div().w(px(anim_gutter_px)).h_full().flex_none()
                            }
                            SplitOrientation::Column => {
                                div().h(px(anim_gutter_px)).w_full().flex_none()
                            }
                        };
                        let base_layer = div()
                            .size_full()
                            .flex()
                            .when(orientation == SplitOrientation::Column, |container| {
                                container.flex_col()
                            })
                            .child(a_wrap)
                            .child(base_gutter)
                            .child(b_spacer);

                        let first = split.sizes[0] / 100.;
                        let second = split.sizes[1] / 100.;
                        let a_spacer = div()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .when(orientation == SplitOrientation::Row, |pane| {
                                pane.flex_basis(px(0.)).flex_grow(first).h_full()
                            })
                            .when(orientation == SplitOrientation::Column, |pane| {
                                pane.flex_basis(px(0.)).flex_grow(first).w_full()
                            });
                        let shadow_alpha = ((1. - progress) * 0.55).clamp(0., 0.55);
                        let b_slot = div()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .when(orientation == SplitOrientation::Row, |pane| {
                                pane.flex_basis(px(0.)).flex_grow(second).h_full()
                            })
                            .when(orientation == SplitOrientation::Column, |pane| {
                                pane.flex_basis(px(0.)).flex_grow(second).w_full()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .flex_none()
                                    .occlude()
                                    .w(gpui::relative(scale))
                                    .h(gpui::relative(scale))
                                    .min_w(px(0.))
                                    .min_h(px(0.))
                                    .rounded(rems(
                                        runner_app::ui::work_card::ISLAND_CORNER_RADIUS / 16.,
                                    ))
                                    .opacity(opacity)
                                    .when(shadow_alpha > 0.01, |card| {
                                        card.shadow(vec![gpui::BoxShadow {
                                            color: gpui::hsla(0., 0., 0., shadow_alpha),
                                            offset: gpui::point(px(0.), px(8. * zoom)),
                                            blur_radius: px(24. * zoom),
                                            spread_radius: px(0.),
                                            inset: false,
                                        }])
                                    })
                                    .child(b),
                            );
                        let bloom_layer = div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .when(orientation == SplitOrientation::Column, |container| {
                                container.flex_col()
                            })
                            .child(a_spacer)
                            .child(gutter.occlude())
                            .child(b_slot);
                        div()
                            .relative()
                            .size_full()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .child(base_layer)
                            .child(bloom_layer)
                    }
                    None => {
                        let first = split.sizes[0] / 100.;
                        let second = split.sizes[1] / 100.;
                        let a_wrap = div()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .when(orientation == SplitOrientation::Row, |pane| {
                                pane.flex_basis(px(0.)).flex_grow(first).h_full()
                            })
                            .when(orientation == SplitOrientation::Column, |pane| {
                                pane.flex_basis(px(0.)).flex_grow(first).w_full()
                            })
                            .child(a);
                        let b_wrap = div()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .when(orientation == SplitOrientation::Row, |pane| {
                                pane.flex_basis(px(0.)).flex_grow(second).h_full()
                            })
                            .when(orientation == SplitOrientation::Column, |pane| {
                                pane.flex_basis(px(0.)).flex_grow(second).w_full()
                            })
                            .child(b);
                        div()
                            .size_full()
                            .flex()
                            .when(orientation == SplitOrientation::Column, |container| {
                                container.flex_col()
                            })
                            .child(a_wrap)
                            .child(gutter)
                            .child(b_wrap)
                    }
                };
                let split_element = content
                    .id(SharedString::from(format!("split-{}", split.id)))
                    .on_drag_move::<SplitResizeDrag>(cx.listener(
                        move |this, event: &DragMoveEvent<SplitResizeDrag>, _, cx| {
                            let drag = event.drag(cx);
                            if drag.split_id == split_id {
                                this.resize_split(&split_id, drag.orientation, event, cx);
                            }
                        },
                    ))
                    .on_drop(cx.listener(|this, _: &SplitResizeDrag, _, cx| {
                        this.finish_split_resize(cx);
                    }))
                    .into_any_element();
                #[cfg(test)]
                let split_element = crate::render_counts::probe_layout(
                    format!("split:{}", split.id),
                    split_element,
                );
                split_element
            }
        };

        let Some(ActivePaneTransition {
            progress,
            kind:
                PaneTransitionKind::Close {
                    anchor_node_id,
                    orientation,
                    closing_side,
                    initial_closing_size,
                    ghost,
                },
            ..
        }) = transition
        else {
            return inner;
        };
        if !anchor_node_id.matches(node) {
            return inner;
        }
        let orientation = *orientation;
        let zoom = self.settings(cx).app_zoom;
        let (surviving_pct, closing_pct) = close_animated_shares(*initial_closing_size, *progress);
        let surviving_grow = surviving_pct / 100.;
        let closing_grow = closing_pct / 100.;
        let gutter_px = close_animated_gutter(*progress, zoom);
        let surviving_wrap = div()
            .min_w(px(0.))
            .min_h(px(0.))
            .when(orientation == SplitOrientation::Row, |pane| {
                pane.flex_basis(px(0.)).flex_grow(surviving_grow).h_full()
            })
            .when(orientation == SplitOrientation::Column, |pane| {
                pane.flex_basis(px(0.)).flex_grow(surviving_grow).w_full()
            })
            .child(inner);
        let closing_spacer = div()
            .min_w(px(0.))
            .min_h(px(0.))
            .when(orientation == SplitOrientation::Row, |pane| {
                pane.flex_basis(px(0.)).flex_grow(closing_grow).h_full()
            })
            .when(orientation == SplitOrientation::Column, |pane| {
                pane.flex_basis(px(0.)).flex_grow(closing_grow).w_full()
            });
        let gutter = match orientation {
            SplitOrientation::Row => div().w(px(gutter_px)).h_full().flex_none(),
            SplitOrientation::Column => div().h(px(gutter_px)).w_full().flex_none(),
        };
        let base_layer = div()
            .size_full()
            .flex()
            .when(orientation == SplitOrientation::Column, |container| {
                container.flex_col()
            });
        let base_layer = match closing_side {
            SplitChildSide::First => base_layer
                .child(closing_spacer)
                .child(gutter)
                .child(surviving_wrap),
            SplitChildSide::Second => base_layer
                .child(surviving_wrap)
                .child(gutter)
                .child(closing_spacer),
        };

        // Layer 1 overlay: strictly non-interactive (no `.id()`, no `.occlude()`,
        // no mouse/key listeners) so clicks and focus pass straight through to
        // the expanding surviving subtree in Layer 0 while the ghost shrinks
        // symmetrically around its fixed pre-close midpoint.
        let fixed_closing_pct = initial_closing_size.clamp(0., 100.);
        let fixed_surviving_grow = (100. - fixed_closing_pct) / 100.;
        let fixed_closing_grow = fixed_closing_pct / 100.;
        let fixed_gutter_px = runner_app::ui::work_card::ISLAND_GAP * zoom;
        let ghost_scale = close_ghost_scale(*progress);
        let ghost_opacity = close_ghost_opacity(*progress);
        let shadow_alpha = ((1. - *progress) * 0.40).clamp(0., 0.40);
        let fixed_surviving_spacer = div()
            .min_w(px(0.))
            .min_h(px(0.))
            .when(orientation == SplitOrientation::Row, |pane| {
                pane.flex_basis(px(0.))
                    .flex_grow(fixed_surviving_grow)
                    .h_full()
            })
            .when(orientation == SplitOrientation::Column, |pane| {
                pane.flex_basis(px(0.))
                    .flex_grow(fixed_surviving_grow)
                    .w_full()
            });
        let fixed_gutter = match orientation {
            SplitOrientation::Row => div().w(px(fixed_gutter_px)).h_full().flex_none(),
            SplitOrientation::Column => div().h(px(fixed_gutter_px)).w_full().flex_none(),
        };
        let ghost_slot = div()
            .min_w(px(0.))
            .min_h(px(0.))
            .when(orientation == SplitOrientation::Row, |pane| {
                pane.flex_basis(px(0.))
                    .flex_grow(fixed_closing_grow)
                    .h_full()
            })
            .when(orientation == SplitOrientation::Column, |pane| {
                pane.flex_basis(px(0.))
                    .flex_grow(fixed_closing_grow)
                    .w_full()
            })
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex_none()
                    .w(gpui::relative(ghost_scale))
                    .h(gpui::relative(ghost_scale))
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .rounded(rems(runner_app::ui::work_card::ISLAND_CORNER_RADIUS / 16.))
                    .opacity(ghost_opacity)
                    .when(shadow_alpha > 0.01, |card| {
                        card.shadow(vec![gpui::BoxShadow {
                            color: gpui::hsla(0., 0., 0., shadow_alpha),
                            offset: gpui::point(px(0.), px(8. * zoom)),
                            blur_radius: px(24. * zoom),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                    })
                    .child(self.render_closing_pane_ghost(ghost, window)),
            );
        let ghost_layer = div()
            .absolute()
            .inset_0()
            .flex()
            .when(orientation == SplitOrientation::Column, |container| {
                container.flex_col()
            });
        let ghost_layer = match closing_side {
            SplitChildSide::First => ghost_layer
                .child(ghost_slot)
                .child(fixed_gutter)
                .child(fixed_surviving_spacer),
            SplitChildSide::Second => ghost_layer
                .child(fixed_surviving_spacer)
                .child(fixed_gutter)
                .child(ghost_slot),
        };
        div()
            .relative()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .child(base_layer)
            .child(ghost_layer)
            .into_any_element()
    }

    fn render_closing_pane_ghost(&self, ghost: &ClosingPaneGhost, window: &Window) -> AnyElement {
        let icon_color = ghost.icon.color(theme::faint(), ghost.live);
        let inner_radius = runner_app::ui::work_card::island_inner_corner_radius(window);
        let header = div()
            .flex_none()
            .h(rems(PANE_HEADER_HEIGHT / 16.))
            .pl(rems(12. / 16.))
            .pr(rems(8. / 16.))
            .flex()
            .items_center()
            .gap_2()
            .child(ghost.icon.render(rems(15. / 16.), icon_color, ghost.live))
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .truncate()
                    .text_size(theme::text_ui())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::muted())
                    .child(ghost.label.clone()),
            );
        let body = div()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .rounded_b(inner_radius)
            .when(ghost.body_bg != ghost.shell_bg, |body| {
                body.bg(ghost.body_bg)
            });
        let interior = match ghost.target_size {
            Some(target_size) => div()
                .flex_none()
                .w(target_size.width)
                .h(target_size.height)
                .flex()
                .flex_col()
                .child(header)
                .child(body),
            None => div()
                .size_full()
                .min_w(px(0.))
                .min_h(px(0.))
                .flex()
                .flex_col()
                .child(header)
                .child(body),
        };
        div()
            .debug_selector(|| "CLOSING_PANE_GHOST".into())
            .relative()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(rems(runner_app::ui::work_card::ISLAND_CORNER_RADIUS / 16.))
            .border(runner_app::ui::work_card::island_hairline(window))
            .border_color(runner_app::ui::work_card::island_border_color(
                false, window,
            ))
            .bg(ghost.shell_bg)
            .child(interior)
            .into_any_element()
    }

    pub(crate) fn capture_closing_pane_ghost(
        &self,
        layout: &PaneLayout,
        pane_id: &str,
        cx: &App,
    ) -> Option<ClosingPaneGhost> {
        let leaf = layout
            .root
            .leaves()
            .into_iter()
            .find(|leaf| leaf.id == pane_id)?;
        if let Some(files) = leaf.files_app() {
            let target_size = self
                .front_page_pane_bounds()
                .get(&PaneKey::new(&layout.id, pane_id))
                .copied();
            return Some(ClosingPaneGhost {
                icon: ChatIcon::generic("files.svg"),
                live: false,
                label: crate::surfaces::files::picker::folder_name(&files.root),
                shell_bg: theme::bg(),
                body_bg: theme::bg(),
                target_size,
            });
        }
        let entry = leaf
            .session_id
            .as_deref()
            .and_then(|session_id| self.front_page_session(session_id, cx));
        let icon = pane_identity_icon(entry.as_ref().map(|entry| &entry.identity));
        let live = entry
            .as_ref()
            .is_some_and(|entry| entry.status == SessionStatus::Running);
        let label = entry
            .as_ref()
            .map(|entry| entry.label(self.attached_title(&entry.session_id, cx).as_deref()))
            .unwrap_or_else(|| crate::i18n::text("launcher.new").into());
        let palette = self.terminal_style(cx).palette;
        let shell_bg =
            pane_island_background(leaf.session_id.is_some(), &palette, theme::active_variant());
        let body_bg = if leaf.session_id.is_some() {
            crate::terminal::element::to_hsla(palette.background, 1.)
        } else {
            theme::bg()
        };
        let target_size = self
            .front_page_pane_bounds()
            .get(&PaneKey::new(&layout.id, pane_id))
            .copied();
        Some(ClosingPaneGhost {
            icon,
            live,
            label,
            shell_bg,
            body_bg,
            target_size,
        })
    }

    pub(crate) fn prepare_close_transition(
        &self,
        layout: &PaneLayout,
        pane_id: &str,
        saved_ghost: Option<ClosingPaneGhost>,
        cx: &App,
    ) -> Option<PaneTransitionKind> {
        if layout.root.leaves().len() <= 1 || self.panes.is_pane_maximized(layout, pane_id) {
            return None;
        }
        let ghost = saved_ghost.or_else(|| self.capture_closing_pane_ghost(layout, pane_id, cx))?;
        close_transition_from_layout(layout, pane_id, ghost)
    }

    pub(crate) fn start_pane_transition(
        &mut self,
        tab_id: String,
        kind: PaneTransitionKind,
        cx: &App,
    ) {
        self.panes.start_transition(
            tab_id,
            kind,
            cx.background_executor().now(),
            crate::platform_ui::reduce_motion(cx),
        );
    }

    pub(crate) fn reconcile_pane_transition_after_layout_change(
        &mut self,
        previous_active: Option<&PaneLayout>,
        cx: &App,
    ) {
        let Some(current) = self.front_page_layout().cloned() else {
            self.panes.clear_transition();
            return;
        };
        if previous_active.is_some_and(|prev| prev.id != current.id) {
            if self
                .panes
                .transition
                .as_ref()
                .is_some_and(|transition| transition.tab_id != current.id)
            {
                self.panes.transition = None;
            }
            if self
                .panes
                .pending_transition
                .as_ref()
                .is_some_and(|pending| pending.tab_id() != current.id)
            {
                self.panes.pending_transition_token = None;
                self.panes.pending_transition = None;
            }
        }
        let pending_token = self.panes.pending_transition_token.take();
        if let Some(pending) = self.panes.pending_transition.take() {
            let zoom = self.settings(cx).app_zoom;
            let remote_active = self.remote_client.is_active();
            let mut keep_pending = None;
            match pending {
                PendingPaneTransition::Split {
                    tab_id,
                    source_pane_id,
                    source_session_id,
                    orientation,
                    mut kind,
                } => {
                    if tab_id == current.id {
                        if let Some(prev) = previous_active.filter(|prev| prev.id == current.id) {
                            if !same_node_topology(&prev.root, &current.root) {
                                if let Some((split_id, incoming_pane_id, target_sizes)) =
                                    find_matching_split(
                                        &prev.root,
                                        &current.root,
                                        &source_pane_id,
                                        source_session_id.as_deref(),
                                        orientation,
                                    )
                                {
                                    let hairline = self.panes.island_hairline();
                                    project_split_pane_bounds(
                                        self.front_page_pane_bounds_mut(),
                                        &tab_id,
                                        &source_pane_id,
                                        &incoming_pane_id,
                                        orientation,
                                        target_sizes,
                                        zoom,
                                        hairline,
                                    );
                                    let projected_incoming = self
                                        .front_page_pane_bounds()
                                        .get(&PaneKey::new(&tab_id, &incoming_pane_id))
                                        .copied();
                                    if let PaneTransitionKind::Split {
                                        split_id: ref mut planned_split,
                                        incoming_pane_id: ref mut planned_incoming,
                                        orientation: ref mut planned_orientation,
                                        target_sizes: ref mut planned_sizes,
                                        incoming_target_size: ref mut planned_target_size,
                                    } = kind
                                    {
                                        *planned_split = split_id;
                                        *planned_incoming = incoming_pane_id.clone();
                                        *planned_orientation = orientation;
                                        *planned_sizes = target_sizes;
                                        *planned_target_size =
                                            projected_incoming.or(*planned_target_size);
                                    }
                                    if !self.panes.is_maximized(&current)
                                        && kind.is_valid_for(&current.root)
                                    {
                                        self.start_pane_transition(tab_id, kind, cx);
                                    }
                                }
                                // Otherwise a superseding topology edit changed a different branch
                                // or axis; discard this pending split rather than animating or
                                // reinserting it.
                            } else if !remote_active || self.remote_client.layout_pending(&tab_id) {
                                keep_pending = Some(PendingPaneTransition::Split {
                                    tab_id,
                                    source_pane_id,
                                    source_session_id,
                                    orientation,
                                    kind,
                                });
                            }
                        }
                    } else if !remote_active || self.remote_client.layout_pending(&tab_id) {
                        keep_pending = Some(PendingPaneTransition::Split {
                            tab_id,
                            source_pane_id,
                            source_session_id,
                            orientation,
                            kind,
                        });
                    }
                }
                PendingPaneTransition::Close {
                    tab_id,
                    closing_pane_id,
                    mut kind,
                } => {
                    if tab_id == current.id {
                        if let Some(prev) = previous_active.filter(|prev| prev.id == current.id) {
                            if !same_node_topology(&prev.root, &current.root) {
                                if let Some(anchor_node_id) = find_matching_close_anchor(
                                    &prev.root,
                                    &current.root,
                                    &closing_pane_id,
                                ) {
                                    let suppressed_by_maximize = self.panes.is_maximized(&current)
                                        || self.panes.is_pane_maximized(prev, &closing_pane_id);
                                    if let Some(parent) =
                                        find_leaf_parent(&prev.root, &closing_pane_id)
                                    {
                                        if let PaneTransitionKind::Close {
                                            anchor_node_id: planned_anchor,
                                            orientation,
                                            closing_side,
                                            initial_closing_size,
                                            ..
                                        } = &mut kind
                                        {
                                            *planned_anchor = anchor_node_id;
                                            *orientation = parent.orientation;
                                            *closing_side = parent.side;
                                            *initial_closing_size =
                                                close_initial_share(parent.sizes, parent.side);
                                        }
                                    }
                                    let hairline = self.panes.island_hairline();
                                    project_close_pane_bounds(
                                        self.front_page_pane_bounds_mut(),
                                        prev,
                                        &closing_pane_id,
                                        zoom,
                                        hairline,
                                    );
                                    if !suppressed_by_maximize && kind.is_valid_for(&current.root) {
                                        self.start_pane_transition(tab_id, kind, cx);
                                    }
                                }
                                // Otherwise a superseding topology edit changed another branch;
                                // discard the stale pending close.
                            } else if !remote_active
                                || self.remote_client.pane_close_pending(&tab_id)
                                || self.remote_client.layout_pending(&tab_id)
                            {
                                keep_pending = Some(PendingPaneTransition::Close {
                                    tab_id,
                                    closing_pane_id,
                                    kind,
                                });
                            }
                        } else if !tree_contains_leaf(&current.root, &closing_pane_id) {
                            if !self.panes.is_maximized(&current)
                                && kind.is_valid_for(&current.root)
                            {
                                self.start_pane_transition(tab_id, kind, cx);
                            }
                        } else if !remote_active
                            || self.remote_client.pane_close_pending(&tab_id)
                            || self.remote_client.layout_pending(&tab_id)
                        {
                            keep_pending = Some(PendingPaneTransition::Close {
                                tab_id,
                                closing_pane_id,
                                kind,
                            });
                        }
                    } else if !remote_active
                        || self.remote_client.pane_close_pending(&tab_id)
                        || self.remote_client.layout_pending(&tab_id)
                    {
                        keep_pending = Some(PendingPaneTransition::Close {
                            tab_id,
                            closing_pane_id,
                            kind,
                        });
                    }
                }
            }
            if let Some(pending) = keep_pending {
                self.panes.pending_transition_token = pending_token;
                self.panes.pending_transition = Some(pending);
            }
        }
        if self.panes.transition.as_ref().is_some_and(|transition| {
            transition.tab_id != current.id
                || !transition.kind.is_valid_for(&current.root)
                || self.panes.is_maximized(&current)
        }) {
            self.panes.transition = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn finish_pane_transition(&mut self, cx: &mut Context<Self>) {
        if self.panes.clear_transition() {
            cx.notify();
        }
    }

    /// The title's chat menu (S2 Title `▾` Info popover + actions for chat panes;
    /// lightweight action menu for shell panes, or `None` when a shell pane has
    /// no actions).
    pub(super) fn pane_title_menu(
        &mut self,
        entry: &SessionDisplay,
        tab_id: &str,
        label: SharedString,
        color: gpui::Hsla,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PopoverMenu>> {
        let session_id = &entry.session_id;
        let is_chat = entry.identity.runtime != "shell";
        let secondary = self.cached_chat_secondary_state(session_id).secondary;
        let sidebar = self.active_host_sidebar();
        let pinned = match self
            .front_page_layout()
            .filter(|layout| layout.id == tab_id)
        {
            Some(layout) => sidebar.read(cx).tab_pinned_for_layout(layout, cx),
            None => sidebar.read(cx).tab_pinned(tab_id, cx),
        };
        let client = self.front_page_client(cx);
        let actions = pane_menu_actions(
            &entry.identity.runtime,
            secondary,
            pinned.is_some(),
            |features| client.supports(features),
        );
        if actions.is_empty() && !is_chat {
            return None;
        }
        let menu = self
            .panes
            .action_menus
            .entry(session_id.to_owned())
            .or_insert_with(|| {
                let root = cx.entity();
                let open_root = cx.weak_entity();
                let target = session_id.to_owned();
                cx.new(move |menu_cx| {
                    let action_root = root.clone();
                    let action_target = target.clone();
                    PopoverMenu::new(
                        SharedString::from(format!("pane-title-{target}")),
                        menu_cx.focus_handle(),
                        Vec::new(),
                        Rc::new(move |index, window, cx| {
                            let session_id = action_target.clone();
                            action_root.update(cx, |this, cx| {
                                this.activate_pane_menu_action(&session_id, index, window, cx)
                            });
                        }),
                        menu_cx,
                    )
                    .min_width(px(if is_chat { 320. } else { 196. }))
                    .single_line_labels()
                    .on_open_changed(move |open, cx| {
                        let _ = open_root.update(cx, |this, cx| {
                            this.note_first_time_tip_menu_open_changed(open, cx);
                        });
                    })
                    .on_trigger_press({
                        let root = root.clone();
                        let target = target.clone();
                        move |window, cx| {
                            root.update(cx, |this, cx| {
                                this.focus_session_pane(&target, window, cx)
                            });
                        }
                    })
                    .on_trigger_double_click(move |window, cx| {
                        root.update(cx, |this, cx| {
                            this.begin_session_pane_rename(&target, window, cx)
                        });
                    })
                })
            })
            .clone();
        let fork = if let Some(local) = entry.local.as_ref() {
            header_fork_state(Some(local), secondary)
        } else if !entry.native_fork {
            HeaderForkState::Disabled(None)
        } else if !entry.forkable {
            HeaderForkState::Disabled(Some(crate::i18n::text("ui.no_session_key_captured_yet")))
        } else {
            HeaderForkState::Enabled
        };
        let pending = self.chat_lifecycle.is_fork_pending(session_id);
        let items = pane_menu_items(
            &actions,
            pinned.unwrap_or(false),
            disabled,
            pending || !matches!(fork, HeaderForkState::Enabled),
            match fork {
                HeaderForkState::Disabled(reason) => reason,
                HeaderForkState::Enabled | HeaderForkState::Hidden => None,
            },
        );
        let header_renderer = is_chat.then(|| {
            let root = cx.weak_entity();
            let menu_weak = menu.downgrade();
            let sid = session_id.to_owned();
            Rc::new(move |_: &mut Window, cx: &mut App| {
                let menu_weak = menu_weak.clone();
                let sid = sid.clone();
                root.update(cx, |this, cx| {
                    this.render_pane_info_card_for_session(&sid, menu_weak, cx)
                })
                .unwrap_or_else(|_| div().into_any_element())
            }) as runner_app::ui::menu::HeaderRenderer
        });
        menu.update(cx, |menu, menu_cx| {
            menu.set_min_width(px(if is_chat { 320. } else { 196. }), menu_cx);
            menu.set_header_renderer(header_renderer, menu_cx);
            menu.set_items(items, menu_cx);
            menu.set_trigger_label(
                runner_app::ui::MenuTriggerLabel { text: label, color },
                menu_cx,
            );
        });
        Some(menu)
    }

    fn activate_pane_menu_action(
        &mut self,
        session_id: &str,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.front_page_session(session_id, cx) else {
            return;
        };
        let Some(layout) = self
            .front_page_layout()
            .filter(|layout| layout.session_ids().iter().any(|id| id == session_id))
            .cloned()
        else {
            return;
        };
        let tab_id = layout.id.clone();
        let secondary = self.cached_chat_secondary_state(session_id).secondary;
        let pinned = self
            .active_host_sidebar()
            .read(cx)
            .tab_pinned_for_layout(&layout, cx);
        let client = self.front_page_client(cx);
        let actions = pane_menu_actions(
            &entry.identity.runtime,
            secondary,
            pinned.is_some(),
            |features| client.supports(features),
        );
        match actions.get(index) {
            Some(PaneMenuAction::Rename) => self.begin_session_pane_rename(session_id, window, cx),
            Some(PaneMenuAction::Fork) => self.fork_chat(session_id, window, cx),
            Some(PaneMenuAction::Pin) => {
                // A remote pin updates this root again, so it runs after this update ends.
                let pinned = pinned.unwrap_or(false);
                let sidebar = self.active_host_sidebar();
                window.defer(cx, move |window, cx| {
                    sidebar.update(cx, |sidebar, sidebar_cx| {
                        sidebar.toggle_tab_pin(tab_id, pinned, window, sidebar_cx)
                    });
                });
            }
            Some(PaneMenuAction::Archive) => {
                if self.tab_close_guarded() {
                    return;
                }
                let Some(pane_id) = self.front_page_layout().and_then(|layout| {
                    layout
                        .root
                        .leaves()
                        .into_iter()
                        .find(|leaf| leaf.session_id.as_deref() == Some(session_id))
                        .map(|leaf| leaf.id.clone())
                }) else {
                    return;
                };
                self.request_close_chat_pane(&pane_id, session_id, window, cx);
            }
            None => {}
        }
    }

    /// Selects the pane showing `session_id` in the active tab, as a click
    /// anywhere else on that pane does.
    fn focus_session_pane(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane_id) = self.front_page_layout().and_then(|layout| {
            layout
                .root
                .leaves()
                .into_iter()
                .find(|leaf| leaf.session_id.as_deref() == Some(session_id))
                .map(|leaf| leaf.id.clone())
        }) else {
            return;
        };
        self.side_panel.maximized = false;
        self.focus_terminal(&pane_id, session_id, window, cx);
    }

    fn begin_session_pane_rename(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cached_chat_secondary_state(session_id).secondary {
            return;
        }
        let Some(entry) = self.front_page_session(session_id, cx) else {
            return;
        };
        self.begin_pane_rename(
            entry.session_id.clone(),
            entry.title.clone().unwrap_or_default(),
            entry.default_label(),
            window,
            cx,
        );
    }

    pub(super) fn activate_primary_pane_action(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session_lifecycle_disabled(session_id, cx)
            || self.chat_secondary_state(session_id, cx).secondary
        {
            return;
        }
        let Some(status) = self
            .front_page_session(session_id, cx)
            .map(|entry| entry.status)
        else {
            return;
        };
        if status == SessionStatus::Running {
            self.stop_chat(session_id, window, cx);
        } else {
            self.resume_chats(vec![session_id.to_owned()], window, cx);
        }
    }
}
