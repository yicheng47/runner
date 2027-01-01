use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    anchored, canvas, deferred, div, point, px, rems, svg, Anchor, AnchoredPositionMode,
    AnyElement, App, Bounds, Context, ElementId, Entity, FocusHandle, FontWeight, KeyDownEvent,
    MouseButton, Pixels, Render, ScrollHandle, SharedString, Window,
};

use crate::theme;
use crate::ui::app_zoom;
use crate::ui::button::{ButtonVariant, IconButton, IconButtonSize};
use crate::ui::scrollbar::Scrollbar;
use crate::ui::tooltip::tooltip_view;

pub type MenuHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;
/// Opens an item's submenu beside the item's row, whose bounds it is given.
pub type SubmenuHandler = Rc<dyn Fn(usize, Bounds<Pixels>, &mut Window, &mut App)>;
pub type DismissHandler = Rc<dyn Fn(&mut Window, &mut App)>;
pub type OpenChangedHandler = Rc<dyn Fn(bool, &mut App)>;
pub type AnchorBoundsHandler = Rc<dyn Fn(&mut App)>;
pub type HeaderRenderer = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// Text shown in place of a popover's icon trigger, followed by a chevron.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuTriggerLabel {
    pub text: SharedString,
    pub color: gpui::Hsla,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MenuItem {
    pub label: SharedString,
    label_source: crate::i18n::Text,
    description_source: Option<crate::i18n::Text>,
    tooltip_source: Option<crate::i18n::Text>,
    pub description: Option<SharedString>,
    pub icon: Option<SharedString>,
    pub badge: Option<SharedString>,
    pub shortcut: Option<SharedString>,
    pub tooltip: Option<SharedString>,
    pub destructive: bool,
    pub accent: bool,
    pub disabled: bool,
    pub separator_before: bool,
    /// Opens a submenu beside the row instead of acting and closing the menu.
    pub submenu: bool,
    header: bool,
}

impl MenuItem {
    fn relocalize(&mut self) {
        self.label = self.label_source.resolve();
        if let Some(source) = &self.description_source {
            self.description = Some(source.resolve());
        }
        if let Some(source) = &self.tooltip_source {
            self.tooltip = Some(source.resolve());
        }
    }

    pub fn new(label: impl Into<crate::i18n::Text>) -> Self {
        let label_source = label.into();
        Self {
            label: label_source.resolve(),
            label_source,
            description_source: None,
            tooltip_source: None,
            description: None,
            icon: None,
            badge: None,
            shortcut: None,
            tooltip: None,
            destructive: false,
            accent: false,
            disabled: false,
            separator_before: false,
            submenu: false,
            header: false,
        }
    }

    pub fn description(mut self, description: impl Into<crate::i18n::Text>) -> Self {
        let source = description.into();
        self.description = Some(source.resolve());
        self.description_source = Some(source);
        self
    }

    pub fn icon(mut self, icon: impl Into<SharedString>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Small amber pill badge shown beside the label (e.g. uncommitted review count).
    pub fn badge(mut self, badge: impl Into<SharedString>) -> Self {
        self.badge = Some(badge.into());
        self
    }

    pub fn shortcut(mut self, shortcut: impl Into<SharedString>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }

    /// Hover copy for the row — the only way a disabled item can say why.
    pub fn tooltip(mut self, tooltip: impl Into<crate::i18n::Text>) -> Self {
        let source = tooltip.into();
        self.tooltip = Some(source.resolve());
        self.tooltip_source = Some(source);
        self
    }

    pub fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = destructive;
        self
    }

    pub fn accent(mut self, accent: bool) -> Self {
        self.accent = accent;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn separator_before(mut self, separator_before: bool) -> Self {
        self.separator_before = separator_before;
        self
    }

    /// The item opens a submenu: a chevron marks it, and choosing it keeps the
    /// menu open while the submenu shows beside it.
    pub fn submenu(mut self) -> Self {
        self.submenu = true;
        self
    }

    /// A read-only block: the small label above its description, which is set in the monospace
    /// font. It is never highlighted, activated or counted by keyboard navigation.
    pub fn header(mut self) -> Self {
        self.header = true;
        self.disabled = true;
        self
    }

    pub fn is_header(&self) -> bool {
        self.header
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuKey {
    Up,
    Down,
    Home,
    End,
    Enter,
    Escape,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuAction {
    None,
    Activate(usize),
    Close,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MenuState {
    pub open: bool,
    pub highlighted: usize,
}

impl MenuState {
    pub fn open(&mut self, items: &[MenuItem], preferred: usize) {
        self.open = true;
        self.highlighted = enabled_at_or_after(items, preferred)
            .or_else(|| enabled_at_or_before(items, preferred))
            .unwrap_or(0);
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn handle_key(&mut self, key: MenuKey, items: &[MenuItem]) -> MenuAction {
        if !self.open {
            match key {
                MenuKey::Enter | MenuKey::Down => self.open(items, 0),
                MenuKey::Up => self.open(items, items.len().saturating_sub(1)),
                _ => {}
            }
            return MenuAction::None;
        }
        match key {
            MenuKey::Up => {
                self.highlighted =
                    previous_enabled(items, self.highlighted).unwrap_or(self.highlighted);
                MenuAction::None
            }
            MenuKey::Down => {
                self.highlighted =
                    next_enabled(items, self.highlighted).unwrap_or(self.highlighted);
                MenuAction::None
            }
            MenuKey::Home => {
                self.highlighted = enabled_at_or_after(items, 0).unwrap_or(self.highlighted);
                MenuAction::None
            }
            MenuKey::End => {
                self.highlighted = enabled_at_or_before(items, items.len().saturating_sub(1))
                    .unwrap_or(self.highlighted);
                MenuAction::None
            }
            MenuKey::Enter => {
                let index = self.highlighted;
                if items.get(index).is_some_and(|item| !item.disabled) {
                    self.close();
                    MenuAction::Activate(index)
                } else {
                    MenuAction::None
                }
            }
            MenuKey::Escape => {
                self.close();
                MenuAction::Close
            }
        }
    }
}

fn enabled_at_or_after(items: &[MenuItem], index: usize) -> Option<usize> {
    items
        .iter()
        .enumerate()
        .skip(index.min(items.len()))
        .find_map(|(index, item)| (!item.disabled).then_some(index))
}

fn enabled_at_or_before(items: &[MenuItem], index: usize) -> Option<usize> {
    items
        .iter()
        .enumerate()
        .take(index.saturating_add(1))
        .rev()
        .find_map(|(index, item)| (!item.disabled).then_some(index))
}

fn next_enabled(items: &[MenuItem], current: usize) -> Option<usize> {
    enabled_at_or_after(items, current.saturating_add(1)).or_else(|| enabled_at_or_after(items, 0))
}

fn previous_enabled(items: &[MenuItem], current: usize) -> Option<usize> {
    current
        .checked_sub(1)
        .and_then(|index| enabled_at_or_before(items, index))
        .or_else(|| enabled_at_or_before(items, items.len().saturating_sub(1)))
}

/// How wide a popup is: a fixed width, or its content's width between two bounds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PopupWidth {
    Fixed(Pixels),
    Fit { min: Pixels, max: Pixels },
}

pub fn popup_layer(
    anchor: Bounds<Pixels>,
    window: &Window,
    width: Pixels,
    menu: AnyElement,
    on_dismiss: DismissHandler,
) -> AnyElement {
    popup_layer_sized(anchor, window, PopupWidth::Fixed(width), menu, on_dismiss)
}

pub fn popup_layer_sized(
    anchor: Bounds<Pixels>,
    window: &Window,
    width: PopupWidth,
    menu: AnyElement,
    on_dismiss: DismissHandler,
) -> AnyElement {
    popup_layer_positioned(anchor, window, width, anchor.left(), menu, on_dismiss)
}

pub fn popup_layer_right_aligned(
    anchor: Bounds<Pixels>,
    window: &Window,
    width: Pixels,
    menu: AnyElement,
    on_dismiss: DismissHandler,
) -> AnyElement {
    popup_layer_positioned(
        anchor,
        window,
        PopupWidth::Fixed(width),
        anchor.right() - width,
        menu,
        on_dismiss,
    )
}

pub fn popup_layer_positioned(
    anchor: Bounds<Pixels>,
    window: &Window,
    width: PopupWidth,
    left: Pixels,
    menu: AnyElement,
    on_dismiss: DismissHandler,
) -> AnyElement {
    let viewport = window.viewport_size();
    let zoom = app_zoom(window);
    let gap = px(4. * zoom);
    let edge = px(8. * zoom);
    let dismiss = Rc::clone(&on_dismiss);
    let dismiss_right = Rc::clone(&on_dismiss);
    let widest = viewport.width - edge * 2.;
    let (min_width, max_width) = match width {
        PopupWidth::Fixed(width) => (width.min(widest), width.min(widest)),
        PopupWidth::Fit { min, max } => (min.min(widest), max.min(widest)),
    };
    deferred(
        div()
            .child(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .w(viewport.width)
                        .h(viewport.height)
                        // A press on the trigger itself is the trigger's to
                        // handle: dismissing here too would close on mouse-down
                        // and let the trigger's click reopen on mouse-up.
                        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                            if anchor.contains(&event.position) {
                                return;
                            }
                            dismiss(window, cx);
                        })
                        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                            dismiss_right(window, cx);
                        }),
                ),
            )
            // Below the anchor, or above it only when the measured menu does
            // not fit below and does above: gpui's default `SwitchAnchor` fit
            // flips the corner and drops the offset, which moves the menu from
            // `gap` under the anchor to `gap` over it. The row spans the
            // viewport so the switch never acts sideways; its spacer shrinks
            // instead, keeping a menu near the right edge `edge` inside.
            .child(
                anchored()
                    .position(point(px(0.), anchor.top() - gap))
                    .offset(point(px(0.), anchor.size.height + gap * 2.))
                    .position_mode(AnchoredPositionMode::Window)
                    .child(
                        div()
                            .w(viewport.width)
                            .px(edge)
                            .flex()
                            .child(div().w((left - edge).max(px(0.))))
                            .child(
                                div()
                                    .flex_none()
                                    .map(|popup| match width {
                                        PopupWidth::Fixed(_) => popup.w(min_width),
                                        PopupWidth::Fit { .. } => {
                                            popup.min_w(min_width).max_w(max_width)
                                        }
                                    })
                                    .occlude()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_mouse_down(MouseButton::Right, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_scroll(|_, _, cx| cx.stop_propagation())
                                    .child(menu),
                            ),
                    ),
            ),
    )
    .with_priority(8)
    .into_any_element()
}

pub struct PopoverMenu {
    id: ElementId,
    focus_handle: FocusHandle,
    items: Vec<MenuItem>,
    state: MenuState,
    anchor_bounds: Option<Bounds<Pixels>>,
    min_width: Pixels,
    max_height: Option<Pixels>,
    single_line_labels: bool,
    align_right: bool,
    trigger_size: IconButtonSize,
    trigger_icon: SharedString,
    trigger_tooltip: Option<crate::i18n::Text>,
    trigger_label: Option<MenuTriggerLabel>,
    trigger_highlighted: bool,
    highlight_trigger_when_open: bool,
    header_renderer: Option<HeaderRenderer>,
    on_trigger_press: Option<DismissHandler>,
    on_trigger_double_click: Option<DismissHandler>,
    on_open_changed: Option<OpenChangedHandler>,
    on_anchor_bounds_changed: Option<AnchorBoundsHandler>,
    return_focus: Option<FocusHandle>,
    menu_scroll: ScrollHandle,
    menu_scrollbar: Entity<Scrollbar>,
    on_activate: MenuHandler,
}

impl PopoverMenu {
    pub fn new(
        id: impl Into<ElementId>,
        focus_handle: FocusHandle,
        items: Vec<MenuItem>,
        on_activate: MenuHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let menu_scroll = ScrollHandle::new();
        let owner = cx.entity_id();
        let menu_scrollbar = cx.new(|_| Scrollbar::app(menu_scroll.clone(), owner));
        Self {
            id: id.into(),
            focus_handle,
            items,
            state: MenuState::default(),
            anchor_bounds: None,
            min_width: px(160.),
            max_height: None,
            single_line_labels: false,
            align_right: false,
            trigger_size: IconButtonSize::Md,
            trigger_icon: "more-horizontal.svg".into(),
            trigger_tooltip: Some(crate::i18n::message("ui.more_actions")),
            trigger_label: None,
            trigger_highlighted: false,
            highlight_trigger_when_open: false,
            header_renderer: None,
            on_trigger_press: None,
            on_trigger_double_click: None,
            on_open_changed: None,
            on_anchor_bounds_changed: None,
            return_focus: None,
            menu_scroll,
            menu_scrollbar,
            on_activate,
        }
    }

    pub fn min_width(mut self, min_width: Pixels) -> Self {
        self.min_width = min_width;
        self
    }

    pub fn set_min_width(&mut self, min_width: Pixels, cx: &mut Context<Self>) {
        if self.min_width != min_width {
            self.min_width = min_width;
            cx.notify();
        }
    }

    pub fn max_height(mut self, max_height: Pixels) -> Self {
        self.max_height = Some(max_height);
        self
    }

    pub fn set_header_renderer(
        &mut self,
        renderer: Option<HeaderRenderer>,
        cx: &mut Context<Self>,
    ) {
        let had = self.header_renderer.is_some();
        let has = renderer.is_some();
        let was_open = self.state.open;
        self.header_renderer = renderer;
        if self.items.is_empty() && !has {
            self.state.close();
        }
        self.notify_open_changed_if_needed(was_open, cx);
        // Parents install the header while rendering. Replacing the same open
        // header must not invalidate its parent again on the next frame.
        if had != has {
            cx.notify();
        }
    }

    fn notify_open_changed_if_needed(&self, was_open: bool, cx: &mut Context<Self>) {
        if self.state.open != was_open
            && let Some(on_open_changed) = self.on_open_changed.clone()
        {
            let open = self.state.open;
            cx.defer(move |cx| {
                on_open_changed(open, cx);
            });
        }
    }

    pub fn on_open_changed(mut self, handler: impl Fn(bool, &mut App) + 'static) -> Self {
        self.on_open_changed = Some(Rc::new(handler));
        self
    }

    pub fn on_anchor_bounds_changed(mut self, handler: impl Fn(&mut App) + 'static) -> Self {
        self.on_anchor_bounds_changed = Some(Rc::new(handler));
        self
    }

    pub fn set_trigger_highlighted(&mut self, highlighted: bool, cx: &mut Context<Self>) {
        if self.trigger_highlighted != highlighted {
            self.trigger_highlighted = highlighted;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn is_trigger_highlighted(&self) -> bool {
        self.trigger_highlighted && !self.state.open
    }

    pub fn is_open(&self) -> bool {
        self.state.open
    }

    pub fn anchor_bounds(&self) -> Option<Bounds<Pixels>> {
        self.anchor_bounds
    }

    pub fn toggle_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() && self.header_renderer.is_none() {
            return;
        }
        if self.state.open {
            self.dismiss(window, cx);
        } else {
            let was_open = self.state.open;
            self.return_focus = window.focused(cx);
            self.state.open(&self.items, 0);
            self.focus_handle.focus(window, cx);
            self.notify_open_changed_if_needed(was_open, cx);
            cx.notify();
        }
    }

    pub fn single_line_labels(mut self) -> Self {
        self.single_line_labels = true;
        self
    }

    pub fn highlight_trigger_when_open(mut self, highlight: bool) -> Self {
        self.highlight_trigger_when_open = highlight;
        self
    }

    pub fn align_right(mut self) -> Self {
        self.align_right = true;
        self
    }

    pub fn trigger_size(mut self, trigger_size: IconButtonSize) -> Self {
        self.trigger_size = trigger_size;
        self
    }

    pub fn trigger_icon(mut self, trigger_icon: impl Into<SharedString>) -> Self {
        self.trigger_icon = trigger_icon.into();
        self
    }

    pub fn trigger_tooltip(mut self, trigger_tooltip: impl Into<crate::i18n::Text>) -> Self {
        self.trigger_tooltip = Some(trigger_tooltip.into());
        self
    }

    pub fn without_trigger_tooltip(mut self) -> Self {
        self.trigger_tooltip = None;
        self
    }

    /// A press on a text trigger runs `handler` first; the focus it leaves
    /// is where the menu returns focus when it closes.
    pub fn on_trigger_press(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_trigger_press = Some(Rc::new(handler));
        self
    }

    /// A double-click on a text trigger runs `handler` instead of opening
    /// the menu.
    pub fn on_trigger_double_click(
        mut self,
        handler: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_trigger_double_click = Some(Rc::new(handler));
        self
    }

    pub fn set_trigger_label(&mut self, label: MenuTriggerLabel, cx: &mut Context<Self>) {
        if self.trigger_label.as_ref() != Some(&label) {
            self.trigger_label = Some(label);
            cx.notify();
        }
    }

    pub fn set_items_and_handler(
        &mut self,
        items: Vec<MenuItem>,
        on_activate: MenuHandler,
        cx: &mut Context<Self>,
    ) {
        self.on_activate = on_activate;
        self.set_items(items, cx);
    }

    pub fn set_items(&mut self, items: Vec<MenuItem>, cx: &mut Context<Self>) {
        if self.items == items {
            return;
        }
        let was_open = self.state.open;
        self.items = items;
        if self.items.is_empty() && self.header_renderer.is_none() {
            self.state.close();
        } else if !self.items.is_empty() {
            self.state.highlighted = self.state.highlighted.min(self.items.len() - 1);
        }
        self.notify_open_changed_if_needed(was_open, cx);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        let was_open = self.state.open;
        self.state.close();
        self.notify_open_changed_if_needed(was_open, cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn trigger_icon_name(&self) -> &str {
        &self.trigger_icon
    }

    #[cfg(test)]
    pub fn header_entries(&self) -> Vec<(String, Option<String>)> {
        self.items
            .iter()
            .filter(|item| item.header)
            .map(|item| {
                (
                    item.label.to_string(),
                    item.description.as_ref().map(ToString::to_string),
                )
            })
            .collect()
    }

    /// The labels as of the last render, which is when they follow the language.
    #[cfg(test)]
    pub(crate) fn labels(&self) -> Vec<String> {
        self.items
            .iter()
            .map(|item| item.label.to_string())
            .collect()
    }

    #[cfg(test)]
    pub fn has_label(&self, label: &str) -> bool {
        self.items.iter().any(|item| item.label.as_ref() == label)
    }

    #[cfg(test)]
    pub fn badge_for_label(&self, label: &str) -> Option<&str> {
        self.items
            .iter()
            .find(|item| item.label.as_ref() == label)
            .and_then(|item| item.badge.as_deref())
    }

    #[cfg(test)]
    pub fn activate_label(
        &mut self,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self
            .items
            .iter()
            .position(|item| !item.disabled && !item.header && item.label.as_ref() == label)
        else {
            return false;
        };
        let was_open = self.state.open;
        self.state.close();
        self.notify_open_changed_if_needed(was_open, cx);
        self.restore_focus(window, cx);
        (self.on_activate)(index, window, cx);
        cx.notify();
        true
    }

    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_handle.is_focused(window) {
            if let Some(focus) = self.return_focus.take() {
                focus.focus(window, cx);
            }
        }
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restore_focus(window, cx);
        self.close(cx);
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() && self.header_renderer.is_none() {
            return;
        }
        let was_open = self.state.open;
        if self.state.open {
            self.restore_focus(window, cx);
            self.state.close();
        } else {
            self.state.open(&self.items, 0);
        }
        self.notify_open_changed_if_needed(was_open, cx);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = match event.keystroke.key.as_str() {
            "up" => Some(MenuKey::Up),
            "down" => Some(MenuKey::Down),
            "home" if self.state.open => Some(MenuKey::Home),
            "end" if self.state.open => Some(MenuKey::End),
            "enter" | "space" => Some(MenuKey::Enter),
            "escape" if self.state.open => Some(MenuKey::Escape),
            _ => None,
        };
        let Some(key) = key else { return };
        cx.stop_propagation();
        let was_open = self.state.open;
        match self.state.handle_key(key, &self.items) {
            MenuAction::Activate(index) => {
                self.restore_focus(window, cx);
                (self.on_activate)(index, window, cx);
            }
            MenuAction::Close => self.restore_focus(window, cx),
            MenuAction::None => {}
        }
        self.notify_open_changed_if_needed(was_open, cx);
        cx.notify();
    }
    fn menu_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.state.open {
            return None;
        }
        let header_el = self
            .header_renderer
            .clone()
            .map(|render| render(window, cx));
        let has_header = header_el.is_some();
        let has_items = !self.items.is_empty();
        let menu_entity = cx.weak_entity();
        let single_line_labels = self.single_line_labels;
        let rows = self
            .items
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, mut item)| {
                item.relocalize();
                if item.header {
                    return div().w_full().child(
                        div()
                            .w_full()
                            .px(rems(10. / 16.))
                            .py(rems(6. / 16.))
                            .flex()
                            .flex_col()
                            .gap(rems(2. / 16.))
                            .child(
                                div()
                                    .when(cfg!(test), |label| {
                                        label.debug_selector(move || {
                                            format!("POPOVER_LABEL_{index}")
                                        })
                                    })
                                    .text_size(theme::text_meta())
                                    .text_color(theme::faint())
                                    .child(item.label),
                            )
                            .children(item.description.map(|value| {
                                div()
                                    .when(cfg!(test), |value| {
                                        value.debug_selector(move || {
                                            format!("POPOVER_VALUE_{index}")
                                        })
                                    })
                                    .font_family(theme::UI_MONOSPACE_FONT)
                                    .text_size(rems(12. / 16.))
                                    .text_color(theme::text())
                                    .child(value)
                            })),
                    );
                }
                let active = self.state.highlighted == index;
                let click_entity = menu_entity.clone();
                let hover_entity = menu_entity.clone();
                let foreground = if item.destructive {
                    theme::danger()
                } else if item.disabled {
                    theme::faint()
                } else if item.accent {
                    theme::accent()
                } else {
                    theme::text()
                };
                let separator_before = item.separator_before;
                let row = div()
                    .id(("popover-item", index))
                    .when(cfg!(test), |row| {
                        row.debug_selector(move || format!("POPOVER_ITEM_{index}"))
                    })
                    .w_full()
                    .px(rems(10. / 16.))
                    .py(rems(if item.description.is_some() {
                        8. / 16.
                    } else {
                        6. / 16.
                    }))
                    .flex()
                    .items_center()
                    .gap(rems(10. / 16.))
                    .rounded(rems(4. / 16.))
                    .opacity(if item.disabled { 0.5 } else { 1. })
                    .when(active, |row| row.bg(theme::surface_selected()))
                    .when(!item.disabled, |row| {
                        row.cursor_pointer()
                            .hover(|row| row.bg(theme::surface_selected()))
                            .on_hover(move |hovered, _, cx| {
                                if *hovered {
                                    let _ = hover_entity.update(cx, |menu, cx| {
                                        if menu.state.highlighted != index {
                                            menu.state.highlighted = index;
                                            cx.notify();
                                        }
                                    });
                                }
                            })
                    })
                    .children(item.icon.map(|icon| {
                        svg()
                            .flex_none()
                            .path(icon)
                            .size(rems(14. / 16.))
                            .when(cfg!(test), |icon| {
                                icon.debug_selector(move || format!("POPOVER_ICON_{index}"))
                            })
                            .text_color(foreground)
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .when(cfg!(test), |label| {
                                        label.debug_selector(move || {
                                            format!("POPOVER_LABEL_{index}")
                                        })
                                    })
                                    .when(single_line_labels, |label| {
                                        label.truncate().line_height(rems(18. / 16.))
                                    })
                                    .text_size(theme::text_body())
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(foreground)
                                    .child(item.label),
                            )
                            .children(item.description.map(|description| {
                                div()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::faint())
                                    .child(description)
                            })),
                    )
                    .children(item.badge.map(|badge| {
                        div()
                            .flex_none()
                            .h(rems(1.))
                            .px(rems(5. / 16.))
                            .flex()
                            .items_center()
                            .rounded(rems(4. / 16.))
                            .bg(theme::with_alpha(theme::warning(), 0.14))
                            .border_1()
                            .border_color(theme::with_alpha(theme::warning(), 0.35))
                            .text_size(rems(10. / 16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::warning())
                            .child(badge)
                    }))
                    .children(item.shortcut.map(|shortcut| {
                        div()
                            .flex_none()
                            .text_size(theme::text_meta())
                            .text_color(theme::faint())
                            .child(shortcut)
                    }))
                    .when_some(item.tooltip, |row, tooltip| {
                        row.tooltip(move |_, cx| tooltip_view(tooltip.clone(), cx))
                    })
                    .when(!item.disabled, |row| {
                        row.on_click(move |_, window, cx| {
                            let _ = click_entity.update(cx, |menu, cx| {
                                let was_open = menu.state.open;
                                menu.state.close();
                                menu.notify_open_changed_if_needed(was_open, cx);
                                menu.restore_focus(window, cx);
                                (menu.on_activate)(index, window, cx);
                                cx.notify();
                            });
                        })
                    });
                div()
                    .w_full()
                    .when(separator_before, |wrapper| {
                        wrapper.child(
                            div().mx_1().pt(rems(3. / 16.)).pb_1().child(
                                div()
                                    .h(px(1.))
                                    .w_full()
                                    .bg(theme::with_alpha(theme::text(), 0.12)),
                            ),
                        )
                    })
                    .child(row)
            });
        let max_h = self.max_height.unwrap_or_else(|| {
            if has_header {
                let viewport_h = f32::from(window.viewport_size().height);
                px((viewport_h - 32.).clamp(280., 620.))
            } else {
                px(280. * app_zoom(window))
            }
        });
        let menu = div()
            .id("popover-menu-items")
            .relative()
            .max_h(max_h)
            .overflow_hidden()
            .rounded(rems(8. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::raised())
            .when(cfg!(test), |menu| {
                #[cfg(test)]
                return crate::theme_snapshot::record_fill("POPOVER_MENU_PANEL", menu);
                #[cfg(not(test))]
                menu
            })
            .shadow_2xl()
            .flex()
            .flex_col()
            .children(header_el)
            .when(has_header && has_items, |menu| {
                menu.child(div().h(px(1.)).w_full().flex_none().bg(theme::border()))
            })
            .when(has_items, |menu| {
                menu.child(
                    div()
                        .relative()
                        .flex_none()
                        .child(
                            div()
                                .id("popover-menu-scroll")
                                .max_h(if has_header {
                                    rems(220. / 16.)
                                } else {
                                    rems(280. / 16.)
                                })
                                .overflow_y_scroll()
                                .scrollbar_width(px(0.))
                                .track_scroll(&self.menu_scroll)
                                .flex()
                                .flex_col()
                                .gap(rems(1. / 16.))
                                .p(rems(6. / 16.))
                                .children(rows),
                        )
                        .child(self.menu_scrollbar.clone()),
                )
            })
            .into_any_element();
        Some(menu)
    }
}

impl gpui::Focusable for PopoverMenu {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PopoverMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for item in &mut self.items {
            item.relocalize();
        }
        let zoom = app_zoom(window);
        let entity = cx.entity();
        let click_entity = entity.clone();
        let labelled = self.trigger_label.is_some();
        let trigger = if let Some(label) = self.trigger_label.clone() {
            let mouse_focus = self.focus_handle.clone();
            let press = self.on_trigger_press.clone();
            let press_entity = entity.clone();
            let double_click = self.on_trigger_double_click.clone();
            div()
                .id("popover-trigger")
                .max_w_full()
                .h_full()
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap(rems(4. / 16.))
                .px(rems(6. / 16.))
                .rounded(rems(6. / 16.))
                .cursor_pointer()
                .when(self.state.open, |trigger| trigger.bg(theme::raised()))
                .hover(|trigger| trigger.bg(theme::raised()))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(theme::text_ui())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(label.color)
                        .child(label.text),
                )
                .child(
                    svg()
                        .flex_none()
                        .path("chevron-down.svg")
                        .size(rems(12. / 16.))
                        .text_color(theme::faint()),
                )
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    if let Some(press) = &press {
                        press(window, cx);
                        let focused = window.focused(cx);
                        press_entity.update(cx, |menu, _| {
                            if !menu.state.open {
                                menu.return_focus = focused;
                            }
                        });
                    }
                    mouse_focus.focus(window, cx);
                })
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    if let Some(double_click) =
                        double_click.as_ref().filter(|_| event.click_count() >= 2)
                    {
                        click_entity.update(cx, |menu, cx| menu.close(cx));
                        double_click(window, cx);
                        return;
                    }
                    click_entity.update(cx, |menu, cx| menu.toggle(window, cx));
                })
                .into_any_element()
        } else {
            let open_bg = self.highlight_trigger_when_open && self.state.open;
            let trigger = IconButton::new("popover-trigger", self.trigger_icon.clone())
                .variant(if open_bg {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Ghost
                })
                .size(self.trigger_size)
                .highlighted(self.trigger_highlighted && !open_bg)
                .focus_handle(self.focus_handle.clone())
                .keyboard_activation(false)
                .on_press(move |window, cx| {
                    click_entity.update(cx, |menu, cx| menu.toggle(window, cx));
                });
            match self.trigger_tooltip.clone() {
                Some(tooltip) => trigger.tooltip(tooltip.resolve()),
                None => trigger,
            }
            .into_any_element()
        };
        let capture = cx.entity();
        let mut root = div()
            .capture_any_mouse_down(move |_, window, cx| {
                let focus = window.focused(cx);
                capture.update(cx, |menu, _| {
                    if !menu.state.open {
                        menu.return_focus = focus;
                    }
                });
            })
            .id(self.id.clone())
            .when(cfg!(test), |trigger| {
                trigger.debug_selector(|| "POPOVER_TRIGGER".into())
            })
            .relative()
            .map(|root| {
                if labelled {
                    root.w_full()
                        .min_w(px(0.))
                        .h(rems(26. / 16.))
                        .flex()
                        .items_center()
                } else {
                    root.size(rems(self.trigger_size.button_size() / 16.))
                        .flex_none()
                }
            })
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(trigger)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, _, cx| {
                        entity.update(cx, |menu, cx| {
                            let prev = menu.anchor_bounds;
                            let was_missing = prev.is_none();
                            let moved = prev.is_some_and(|prev| {
                                (f32::from(prev.origin.x - bounds.origin.x)).abs() >= 0.5
                                    || (f32::from(prev.origin.y - bounds.origin.y)).abs() >= 0.5
                                    || (f32::from(prev.size.width - bounds.size.width)).abs() >= 0.5
                                    || (f32::from(prev.size.height - bounds.size.height)).abs()
                                        >= 0.5
                            });
                            menu.anchor_bounds = Some(bounds);
                            if was_missing && menu.state.open {
                                cx.notify();
                            }
                            if (was_missing || (menu.trigger_highlighted && moved))
                                && let Some(on_bounds) = menu.on_anchor_bounds_changed.clone()
                            {
                                cx.defer(move |cx| on_bounds(cx));
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );

        if let (true, Some(anchor)) = (self.state.open, self.anchor_bounds) {
            let menu = self.menu_content(window, cx).unwrap();
            let dismiss_entity: Entity<Self> = cx.entity();
            let dismiss: DismissHandler = Rc::new(move |window, cx| {
                dismiss_entity.update(cx, |menu, cx| menu.dismiss(window, cx));
            });
            let layer = if self.align_right {
                popup_layer_right_aligned(
                    anchor,
                    window,
                    anchor.size.width.max(self.min_width * zoom),
                    menu,
                    dismiss,
                )
            } else {
                popup_layer(
                    anchor,
                    window,
                    anchor.size.width.max(self.min_width * zoom),
                    menu,
                    dismiss,
                )
            };
            root = root.child(layer);
        }
        root
    }
}

pub struct ContextMenu {
    id: ElementId,
    focus_handle: FocusHandle,
    position: gpui::Point<Pixels>,
    anchor: Option<Bounds<Pixels>>,
    items: Vec<MenuItem>,
    state: MenuState,
    on_activate: MenuHandler,
    on_dismiss: DismissHandler,
    return_focus: Option<FocusHandle>,
    on_submenu: Option<SubmenuHandler>,
    row_bounds: Rc<std::cell::RefCell<std::collections::HashMap<usize, Bounds<Pixels>>>>,
}

impl ContextMenu {
    pub fn new(
        id: impl Into<ElementId>,
        focus_handle: FocusHandle,
        position: gpui::Point<Pixels>,
        items: Vec<MenuItem>,
        on_activate: MenuHandler,
        on_dismiss: DismissHandler,
    ) -> Self {
        let mut state = MenuState::default();
        state.open(&items, 0);
        Self {
            id: id.into(),
            focus_handle,
            position,
            anchor: None,
            items,
            state,
            on_activate,
            on_dismiss,
            return_focus: None,
            on_submenu: None,
            row_bounds: Default::default(),
        }
    }

    /// Handles the items marked `submenu`.
    pub fn on_submenu(mut self, handler: SubmenuHandler) -> Self {
        self.on_submenu = Some(handler);
        self
    }

    /// Opens under `anchor`, the button that opened the menu, the way a
    /// popover does, instead of at `position`.
    pub fn anchored_to(mut self, anchor: Bounds<Pixels>) -> Self {
        self.anchor = Some(anchor);
        self
    }

    pub fn return_focus(mut self, focus: Option<FocusHandle>) -> Self {
        self.return_focus = focus;
        self
    }

    pub fn anchor(&self) -> Option<Bounds<Pixels>> {
        self.anchor
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    pub fn replace_items(
        &mut self,
        items: Vec<MenuItem>,
        on_activate: MenuHandler,
        cx: &mut Context<Self>,
    ) {
        let preferred_label = self
            .items
            .get(self.state.highlighted)
            .filter(|item| !item.disabled)
            .map(|item| item.label.clone());
        let preferred = preferred_label
            .and_then(|label| {
                items
                    .iter()
                    .position(|item| !item.disabled && item.label == label)
            })
            .unwrap_or(0);
        self.items = items;
        self.on_activate = on_activate;
        if self.state.open {
            self.state.open(&self.items, preferred);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn items(&self) -> &[MenuItem] {
        &self.items
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.close();
        if self.focus_handle.is_focused(window) {
            if let Some(focus) = self.return_focus.take() {
                focus.focus(window, cx);
            }
        }
        cx.notify();
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
        (self.on_dismiss)(window, cx);
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.get(index).is_none_or(|item| item.disabled) {
            return;
        }
        if self.items[index].submenu {
            if let Some(handler) = self.on_submenu.clone() {
                self.state.highlighted = index;
                let bounds = self
                    .row_bounds
                    .borrow()
                    .get(&index)
                    .copied()
                    .unwrap_or_default();
                handler(index, bounds, window, cx);
                cx.notify();
                return;
            }
        }
        self.state.close();
        if self.focus_handle.is_focused(window) {
            if let Some(focus) = self.return_focus.take() {
                focus.focus(window, cx);
            }
        }
        (self.on_dismiss)(window, cx);
        (self.on_activate)(index, window, cx);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "right" {
            let index = self.state.highlighted;
            if self.items.get(index).is_some_and(|item| item.submenu) {
                cx.stop_propagation();
                self.activate(index, window, cx);
            }
            return;
        }
        let key = match event.keystroke.key.as_str() {
            "up" => Some(MenuKey::Up),
            "down" => Some(MenuKey::Down),
            "home" => Some(MenuKey::Home),
            "end" => Some(MenuKey::End),
            "enter" | "space" => Some(MenuKey::Enter),
            "escape" => Some(MenuKey::Escape),
            _ => None,
        };
        let Some(key) = key else { return };
        cx.stop_propagation();
        match self.state.handle_key(key, &self.items) {
            MenuAction::Activate(index) => self.activate(index, window, cx),
            MenuAction::Close => self.dismiss(window, cx),
            MenuAction::None => cx.notify(),
        }
    }
    fn menu_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.state.open {
            return None;
        }
        let width = context_menu_width(app_zoom(window));
        let entity = cx.weak_entity();
        let rows = self
            .items
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, mut item)| {
                item.relocalize();
                let active = self.state.highlighted == index;
                let click_entity = entity.clone();
                let hover_entity = entity.clone();
                let foreground = if item.destructive {
                    theme::danger()
                } else if item.disabled {
                    theme::faint()
                } else if item.accent {
                    theme::accent()
                } else {
                    theme::text()
                };
                let separator_before = item.separator_before;
                let submenu = item.submenu;
                let measured = Rc::clone(&self.row_bounds);
                let row = if item.header {
                    div()
                        .id(("context-menu-header", index))
                        .when(cfg!(test), |row| {
                            row.debug_selector(move || format!("CONTEXT_MENU_HEADER_{index}"))
                        })
                        .w_full()
                        .px(rems(10. / 16.))
                        .py(rems(5. / 16.))
                        .flex()
                        .items_center()
                        .gap(rems(6. / 16.))
                        .children(item.icon.map(|icon| {
                            svg()
                                .flex_none()
                                .path(icon)
                                .size(rems(12. / 16.))
                                .text_color(theme::muted())
                        }))
                        .child(if let Some(description) = item.description {
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::faint())
                                        .child(item.label),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .font_family(theme::UI_MONOSPACE_FONT)
                                        .text_size(theme::text_meta())
                                        .text_color(theme::muted())
                                        .child(description),
                                )
                        } else {
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .font_family(theme::UI_MONOSPACE_FONT)
                                .text_size(theme::text_meta())
                                .text_color(theme::muted())
                                .child(item.label)
                        })
                        .when_some(item.tooltip, |row, tooltip| {
                            row.tooltip(move |_, cx| tooltip_view(tooltip.clone(), cx))
                        })
                } else {
                    div()
                        .id(("context-menu-item", index))
                        .relative()
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    measured.borrow_mut().insert(index, bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .when(cfg!(test), |row| {
                            row.debug_selector(move || format!("CONTEXT_MENU_ITEM_{index}"))
                        })
                        .w_full()
                        .px(rems(10. / 16.))
                        .py(rems(if item.description.is_some() {
                            8. / 16.
                        } else {
                            6. / 16.
                        }))
                        .flex()
                        .items_center()
                        .gap(rems(10. / 16.))
                        .rounded(rems(4. / 16.))
                        .opacity(if item.disabled { 0.5 } else { 1. })
                        .when(active, |row| row.bg(theme::surface_selected()))
                        .when(!item.disabled, |row| {
                            row.cursor_pointer()
                                .hover(|row| row.bg(theme::surface_selected()))
                                .on_hover(move |hovered, _, cx| {
                                    if *hovered {
                                        let _ = hover_entity.update(cx, |menu, cx| {
                                            if menu.state.highlighted != index {
                                                menu.state.highlighted = index;
                                                cx.notify();
                                            }
                                        });
                                    }
                                })
                        })
                        .children(item.icon.map(|icon| {
                            svg()
                                .flex_none()
                                .path(icon)
                                .size(rems(14. / 16.))
                                .text_color(foreground)
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(theme::text_body())
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(foreground)
                                        .child(item.label),
                                )
                                .children(item.description.map(|description| {
                                    div()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::faint())
                                        .child(description)
                                })),
                        )
                        .children(item.badge.map(|badge| {
                            div()
                                .flex_none()
                                .h(rems(1.))
                                .px(rems(5. / 16.))
                                .flex()
                                .items_center()
                                .rounded(rems(4. / 16.))
                                .bg(theme::with_alpha(theme::warning(), 0.14))
                                .border_1()
                                .border_color(theme::with_alpha(theme::warning(), 0.35))
                                .text_size(rems(10. / 16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::warning())
                                .child(badge)
                        }))
                        .children(item.shortcut.map(|shortcut| {
                            div()
                                .flex_none()
                                .pl(rems(12. / 16.))
                                .text_size(theme::text_meta())
                                .text_color(theme::faint())
                                .child(shortcut)
                        }))
                        .when(submenu, |row| {
                            row.child(
                                svg()
                                    .flex_none()
                                    .path("chevron-right.svg")
                                    .size(rems(12. / 16.))
                                    .text_color(theme::faint()),
                            )
                        })
                        .when_some(item.tooltip, |row, tooltip| {
                            row.tooltip(move |_, cx| tooltip_view(tooltip.clone(), cx))
                        })
                        .when(!item.disabled, |row| {
                            row.on_click(move |_, window, cx| {
                                let _ = click_entity
                                    .update(cx, |menu, cx| menu.activate(index, window, cx));
                            })
                        })
                };
                div()
                    .w_full()
                    .when(separator_before, |wrapper| {
                        wrapper.child(
                            div().mx_1().pt(rems(3. / 16.)).pb_1().child(
                                div()
                                    .h(px(1.))
                                    .w_full()
                                    .bg(theme::with_alpha(theme::text(), 0.12)),
                            ),
                        )
                    })
                    .child(row)
            });
        let menu = div()
            .id(self.id.clone())
            .tab_index(0)
            .min_w(width.0)
            .max_w(width.1)
            .flex()
            .flex_col()
            .gap(rems(1. / 16.))
            .p(rems(6. / 16.))
            .rounded(rems(8. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::raised())
            .when(cfg!(test), |menu| {
                #[cfg(test)]
                return crate::theme_snapshot::record_fill("CONTEXT_MENU_PANEL", menu);
                #[cfg(not(test))]
                menu
            })
            .shadow_2xl()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .children(rows)
            .into_any_element();
        Some(menu)
    }
}

impl Render for ContextMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for item in &mut self.items {
            item.relocalize();
        }
        if !self.state.open {
            return div().into_any_element();
        }
        let (min, max) = context_menu_width(app_zoom(window));
        let menu = self.menu_content(window, cx).unwrap();
        let dismiss_entity = cx.entity();
        let dismiss: DismissHandler = Rc::new(move |window, cx| {
            dismiss_entity.update(cx, |menu, cx| menu.dismiss(window, cx));
        });
        let layer = match self.anchor {
            Some(anchor) => {
                popup_layer_sized(anchor, window, PopupWidth::Fit { min, max }, menu, dismiss)
            }
            None => context_menu_layer(self.position, window, min, menu, dismiss),
        };
        div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(layer)
            .into_any_element()
    }
}

/// A context menu is as wide as its widest row, between these bounds.
fn context_menu_width(zoom: f32) -> (Pixels, Pixels) {
    (px(160. * zoom), px(320. * zoom))
}

pub fn context_menu_layer(
    position: gpui::Point<Pixels>,
    window: &Window,
    width: Pixels,
    menu: AnyElement,
    on_dismiss: DismissHandler,
) -> AnyElement {
    let viewport = window.viewport_size();
    let zoom = app_zoom(window);
    let edge = px(4. * zoom);
    let left = position.x.min(viewport.width - width - edge).max(edge);
    let top = position.y.min(viewport.height - edge).max(edge);
    let dismiss_right = Rc::clone(&on_dismiss);
    deferred(
        div()
            .child(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .w(viewport.width)
                        .h(viewport.height)
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            on_dismiss(window, cx)
                        })
                        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                            dismiss_right(window, cx)
                        }),
                ),
            )
            .child(
                anchored()
                    .position(point(left, top))
                    .anchor(Anchor::TopLeft)
                    .position_mode(AnchoredPositionMode::Window)
                    .snap_to_window_with_margin(edge)
                    .child(menu),
            ),
    )
    .with_priority(8)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    struct PopupOcclusionHost {
        underlying_clicked: Rc<Cell<bool>>,
        popup_clicked: Rc<Cell<bool>>,
    }

    impl Render for PopupOcclusionHost {
        fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let underlying_clicked = Rc::clone(&self.underlying_clicked);
            let popup_clicked = Rc::clone(&self.popup_clicked);
            let anchor = Bounds {
                origin: point(px(20.), px(20.)),
                size: gpui::size(px(120.), px(30.)),
            };
            div()
                .size_full()
                .child(
                    div()
                        .absolute()
                        .left(px(20.))
                        .top(px(54.))
                        .w(px(120.))
                        .h(px(80.))
                        .capture_any_mouse_down(move |_, _, _| underlying_clicked.set(true)),
                )
                .child(popup_layer(
                    anchor,
                    window,
                    px(120.),
                    div()
                        .id("popup-occlusion-row")
                        .h(px(80.))
                        .on_click(move |_, _, _| popup_clicked.set(true))
                        .debug_selector(|| "POPUP_OCCLUSION_MENU".into())
                        .into_any_element(),
                    Rc::new(|_, _| {}),
                ))
        }
    }

    /// A 120 × 30 anchor `bottom` px above the window's bottom edge and
    /// `right` px in from its right edge, opening a 200 × 80 popup.
    struct PopupPlacementHost {
        bottom: Pixels,
        right: Pixels,
    }

    impl Render for PopupPlacementHost {
        fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let viewport = window.viewport_size();
            let anchor = Bounds {
                origin: point(
                    viewport.width - self.right - px(120.),
                    viewport.height - self.bottom - px(30.),
                ),
                size: gpui::size(px(120.), px(30.)),
            };
            div()
                .size_full()
                .relative()
                .debug_selector(|| "POPUP_PLACEMENT_ROOT".into())
                .child(
                    div()
                        .absolute()
                        .left(anchor.left())
                        .top(anchor.top())
                        .w(anchor.size.width)
                        .h(anchor.size.height)
                        .debug_selector(|| "POPUP_PLACEMENT_ANCHOR".into()),
                )
                .child(popup_layer(
                    anchor,
                    window,
                    px(200.),
                    div()
                        .h(px(80.))
                        .debug_selector(|| "POPUP_PLACEMENT_MENU".into())
                        .into_any_element(),
                    Rc::new(|_, _| {}),
                ))
        }
    }

    /// The window, anchor and popup bounds.
    fn popup_placement(bottom: f32, right: f32) -> [Bounds<Pixels>; 3] {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(move |_, _| PopupPlacementHost {
            bottom: px(bottom),
            right: px(right),
        });
        cx.run_until_parked();
        let mut window = VisualTestContext::from_window(window.into(), &cx);
        [
            "POPUP_PLACEMENT_ROOT",
            "POPUP_PLACEMENT_ANCHOR",
            "POPUP_PLACEMENT_MENU",
        ]
        .map(|selector| window.debug_bounds(selector).expect(selector))
    }

    fn items() -> Vec<MenuItem> {
        vec![
            MenuItem::new("Open"),
            MenuItem::new("Unavailable").disabled(true),
            MenuItem::new("Delete").destructive(true),
        ]
    }

    #[test]
    fn menus_stay_solid_in_parent_window_and_restore_focus_in_glass() {
        use crate::theme_snapshot::{assert_fill, ThemeGuard};

        let _theme = ThemeGuard::new();
        for variant in [
            theme::ThemeVariant::Carbon,
            theme::ThemeVariant::RunnerLight,
        ] {
            theme::set_active_variant(variant);
            for glass in [false, true] {
                theme::set_glass(glass);
                let mut cx = TestAppContext::single();
                let activated = Rc::new(Cell::new(None));
                let choice = activated.clone();
                let host = cx.add_window(|window, cx| {
                    let previous = cx.focus_handle();
                    let focus = cx.focus_handle();
                    focus.focus(window, cx);
                    ContextMenu::new(
                        "context-menu",
                        focus,
                        point(px(20.), px(20.)),
                        items(),
                        Rc::new(move |index, _, _| choice.set(Some(index))),
                        Rc::new(|_, _| {}),
                    )
                    .return_focus(Some(previous))
                });
                let previous = host
                    .read_with(&cx, |menu, _| menu.return_focus.clone().unwrap())
                    .unwrap();
                let mut visual = VisualTestContext::from_window(host.into(), &cx);
                visual.run_until_parked();
                assert_fill(&mut visual, "CONTEXT_MENU_PANEL", theme::colors().raised);
                visual.update(|_, cx| assert_eq!(cx.windows().len(), 1));
                let row = visual.debug_bounds("CONTEXT_MENU_ITEM_2").unwrap();
                visual.simulate_click(row.center(), Modifiers::default());
                visual.run_until_parked();
                assert_eq!(activated.get(), Some(2));
                assert!(!host.read_with(&visual, |menu, _| menu.state.open).unwrap());
                visual.update(|window, _| assert!(previous.is_focused(window)));

                let mut cx = TestAppContext::single();
                let activated = Rc::new(Cell::new(None));
                let choice = activated.clone();
                let host = cx.add_window(|window, cx| {
                    let previous = cx.focus_handle();
                    let focus = cx.focus_handle();
                    focus.focus(window, cx);
                    let mut menu = PopoverMenu::new(
                        "popover-menu",
                        focus,
                        items(),
                        Rc::new(move |index, _, _| choice.set(Some(index))),
                        cx,
                    );
                    menu.return_focus = Some(previous);
                    menu
                });
                let previous = host
                    .read_with(&cx, |menu, _| menu.return_focus.clone().unwrap())
                    .unwrap();
                let mut visual = VisualTestContext::from_window(host.into(), &cx);
                visual.run_until_parked();
                visual.simulate_keystrokes("down");
                visual.run_until_parked();
                assert_fill(&mut visual, "POPOVER_MENU_PANEL", theme::colors().raised);
                visual.update(|_, cx| assert_eq!(cx.windows().len(), 1));
                let row = visual.debug_bounds("POPOVER_ITEM_2").unwrap();
                visual.simulate_click(row.center(), Modifiers::default());
                visual.run_until_parked();
                assert_eq!(activated.get(), Some(2));
                assert!(!host.read_with(&visual, |menu, _| menu.state.open).unwrap());
                visual.update(|window, _| assert!(previous.is_focused(window)));
            }
        }
    }

    struct SingleLineMenuHost(Entity<PopoverMenu>);

    impl Render for SingleLineMenuHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .justify_end()
                .items_start()
                .p(px(24.))
                .line_height(rems(30. / 16.))
                .child(self.0.clone())
        }
    }

    #[test]
    fn single_line_account_menu_keeps_columns_aligned_without_scrolling() {
        for zoom in [1., 1.5] {
            for stop_label in [
                "Stop using Personal's settings",
                "Stop using an account with a very long name's settings",
            ] {
                let mut cx = TestAppContext::single();
                let host = cx.add_window(|window, cx| {
                    window.resize(gpui::size(px(800.), px(600.)));
                    window.set_rem_size(px(16. * zoom));
                    let focus = cx.focus_handle();
                    focus.focus(window, cx);
                    SingleLineMenuHost(cx.new(|cx| {
                        PopoverMenu::new(
                            "account-menu",
                            focus,
                            vec![
                                MenuItem::new("Make main").icon("star.svg"),
                                MenuItem::new(stop_label).icon("link.svg"),
                                MenuItem::new("Rename").icon("pencil.svg"),
                                MenuItem::new("Reveal in Finder").icon("folder.svg"),
                                MenuItem::new("Remove")
                                    .icon("trash.svg")
                                    .separator_before(true)
                                    .destructive(true)
                                    .disabled(true),
                            ],
                            Rc::new(|_, _, _| {}),
                            cx,
                        )
                        .min_width(px(280.))
                        .single_line_labels()
                        .align_right()
                    }))
                });
                let menu = host.read_with(&cx, |host, _| host.0.clone()).unwrap();
                let mut visual = VisualTestContext::from_window(host.into(), &cx);
                visual.run_until_parked();
                visual.simulate_keystrokes("down");
                visual.run_until_parked();
                let panel = visual.debug_bounds("POPOVER_MENU_PANEL").unwrap();
                let trigger = visual.debug_bounds("POPOVER_TRIGGER").unwrap();
                assert_eq!(panel.size.width, px(280. * zoom));
                assert_eq!(panel.right(), trigger.right());
                assert!(panel.size.height < px(200. * zoom));
                let rows = [
                    "POPOVER_ITEM_0",
                    "POPOVER_ITEM_1",
                    "POPOVER_ITEM_2",
                    "POPOVER_ITEM_3",
                    "POPOVER_ITEM_4",
                ]
                .map(|selector| visual.debug_bounds(selector).unwrap());
                let labels = [
                    "POPOVER_LABEL_0",
                    "POPOVER_LABEL_1",
                    "POPOVER_LABEL_2",
                    "POPOVER_LABEL_3",
                    "POPOVER_LABEL_4",
                ]
                .map(|selector| visual.debug_bounds(selector).unwrap());
                let icons = [
                    "POPOVER_ICON_0",
                    "POPOVER_ICON_1",
                    "POPOVER_ICON_2",
                    "POPOVER_ICON_3",
                    "POPOVER_ICON_4",
                ]
                .map(|selector| visual.debug_bounds(selector).unwrap());
                for index in 0..rows.len() {
                    assert_eq!(rows[index].size.height, px(30. * zoom));
                    assert_eq!(labels[index].size.height, px(18. * zoom));
                    assert_eq!(labels[index].left(), labels[0].left());
                    assert_eq!(icons[index].left(), icons[0].left());
                    assert!(
                        (f32::from(labels[index].center().y - icons[index].center().y)).abs() < 1.
                    );
                }
                for pair in rows[..4].windows(2) {
                    assert_eq!(pair[1].top() - pair[0].bottom(), px(zoom));
                }
                assert!(
                    menu.read_with(&visual, |menu, _| menu.menu_scroll.max_offset().y) < px(1.)
                );
            }
        }
    }

    #[test]
    fn context_menus_fit_their_widest_row() {
        let panel_width = |items: Vec<MenuItem>| {
            let mut cx = TestAppContext::single();
            let host = cx.add_window(|_, cx| {
                ContextMenu::new(
                    "context-menu",
                    cx.focus_handle(),
                    point(px(20.), px(20.)),
                    items,
                    Rc::new(|_, _, _| {}),
                    Rc::new(|_, _| {}),
                )
            });
            let mut visual = VisualTestContext::from_window(host.into(), &cx);
            visual.run_until_parked();
            visual
                .debug_bounds("CONTEXT_MENU_PANEL")
                .unwrap()
                .size
                .width
        };
        assert_eq!(panel_width(items()), px(160.));
        let shortcut = panel_width(vec![
            MenuItem::new("Pin"),
            MenuItem::new("Archive").shortcut("⌘W"),
        ]);
        let wider = panel_width(vec![
            MenuItem::new("Pin"),
            MenuItem::new("Archive this tab").shortcut("⌘W"),
        ]);
        assert!(shortcut >= px(160.) && wider > shortcut && wider < px(320.));
        let capped = panel_width(vec![MenuItem::new(
            "A label far too long for any context menu to show on one line",
        )]);
        assert_eq!(capped, px(320.));
    }

    #[test]
    fn popup_panel_blocks_capture_handlers_underneath_it() {
        let mut cx = TestAppContext::single();
        let underlying_clicked = Rc::new(Cell::new(false));
        let popup_clicked = Rc::new(Cell::new(false));
        let underlying_clicked_for_host = Rc::clone(&underlying_clicked);
        let popup_clicked_for_host = Rc::clone(&popup_clicked);
        let window = cx.add_window(move |_, _| PopupOcclusionHost {
            underlying_clicked: underlying_clicked_for_host,
            popup_clicked: popup_clicked_for_host,
        });
        cx.run_until_parked();
        let mut window = VisualTestContext::from_window(window.into(), &cx);
        let menu = window
            .debug_bounds("POPUP_OCCLUSION_MENU")
            .expect("popup menu bounds");

        window.simulate_click(menu.center(), Modifiers::default());
        window.run_until_parked();

        assert!(popup_clicked.get());
        assert!(!underlying_clicked.get());
    }

    #[test]
    fn popups_open_below_their_anchor_unless_only_above_fits() {
        // 100 px is room for the 80 px popup, though less than its 280 px cap.
        let [_, anchor, menu] = popup_placement(100., 200.);
        assert_eq!(menu.top(), anchor.bottom() + px(4.));
        assert_eq!(menu.left(), anchor.left());

        let [_, anchor, menu] = popup_placement(40., 200.);
        assert_eq!(menu.bottom(), anchor.top() - px(4.));
        assert_eq!(menu.left(), anchor.left());

        let [root, anchor, menu] = popup_placement(100., 20.);
        assert_eq!(menu.top(), anchor.bottom() + px(4.));
        assert_eq!(menu.left(), root.right() - px(8.) - px(200.));
    }

    #[test]
    fn keyboard_navigation_skips_disabled_items_and_wraps() {
        let items = items();
        let mut state = MenuState::default();
        state.open(&items, 0);
        assert_eq!(state.highlighted, 0);

        assert_eq!(state.handle_key(MenuKey::Down, &items), MenuAction::None);
        assert_eq!(state.highlighted, 2);
        state.handle_key(MenuKey::Down, &items);
        assert_eq!(state.highlighted, 0);
        state.handle_key(MenuKey::Up, &items);
        assert_eq!(state.highlighted, 2);
        assert_eq!(
            state.handle_key(MenuKey::Enter, &items),
            MenuAction::Activate(2)
        );
        assert!(!state.open);
    }

    #[test]
    fn a_header_is_never_highlighted_or_activated() {
        let items = vec![
            MenuItem::new("Fingerprint").description("ab cd").header(),
            MenuItem::new("Revoke").separator_before(true),
        ];
        let mut state = MenuState::default();
        assert_eq!(state.handle_key(MenuKey::Up, &items), MenuAction::None);
        assert_eq!(state.highlighted, 1);
        state.handle_key(MenuKey::Up, &items);
        assert_eq!(state.highlighted, 1);
        state.handle_key(MenuKey::Down, &items);
        assert_eq!(state.highlighted, 1);
        assert_eq!(
            state.handle_key(MenuKey::Enter, &items),
            MenuAction::Activate(1)
        );
    }

    #[test]
    fn escape_closes_without_activation() {
        let items = items();
        let mut state = MenuState::default();
        state.open(&items, 0);
        assert_eq!(state.handle_key(MenuKey::Escape, &items), MenuAction::Close);
        assert!(!state.open);
    }

    #[test]
    fn arrow_keys_open_at_the_nearest_edge() {
        let items = items();
        let mut state = MenuState::default();
        assert_eq!(state.handle_key(MenuKey::Up, &items), MenuAction::None);
        assert!(state.open);
        assert_eq!(state.highlighted, 2);

        state.close();
        assert_eq!(state.handle_key(MenuKey::Down, &items), MenuAction::None);
        assert_eq!(state.highlighted, 0);
    }

    #[test]
    fn enter_opens_before_it_activates() {
        let items = items();
        let mut state = MenuState::default();
        assert_eq!(state.handle_key(MenuKey::Enter, &items), MenuAction::None);
        assert!(state.open);
        assert_eq!(state.highlighted, 0);
        assert_eq!(
            state.handle_key(MenuKey::Enter, &items),
            MenuAction::Activate(0)
        );
    }
}
