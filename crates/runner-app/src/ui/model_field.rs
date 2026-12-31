use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    canvas, div, point, px, rems, svg, Bounds, Context, Entity, KeyDownEvent, MouseButton, Pixels,
    Render, ScrollHandle, Subscription, Window, WindowId,
};
use runner_core::protocol::runtime::RuntimeCatalogOption;

use crate::theme;
use crate::ui::app_zoom;
use crate::ui::field::TextField;
use crate::ui::menu::{DismissHandler, MenuKey};
use crate::ui::scrollbar::Scrollbar;
use crate::ui::select::{
    option_menu, option_menu_fit_width, OptionMenuStyle, SelectAction, SelectOption, SelectState,
};

/// What the override dot takes at the text's right: the dot and the gaps
/// either side of it.
const MARKER_WIDTH: f32 = 14.;

pub struct ModelField {
    input: Entity<TextField>,
    suggestions: Vec<SelectOption>,
    state: SelectState,
    /// Active filter query while the user is typing; `None` shows the full
    /// catalog so opening a saved choice still lets the user browse alternatives.
    filter_query: Option<String>,
    observed_text: String,
    input_focused: bool,
    focus_window: Option<WindowId>,
    anchor_bounds: Option<Bounds<Pixels>>,
    disabled: bool,
    /// An amber dot inside the field's right edge: the value overrides
    /// another's.
    marker: bool,
    menu_scroll: ScrollHandle,
    menu_scrollbar: Entity<Scrollbar>,
    _input_subscription: Subscription,
    _focus_subscriptions: Vec<Subscription>,
}

impl ModelField {
    pub fn new(
        input: Entity<TextField>,
        suggestions: &[RuntimeCatalogOption],
        cx: &mut Context<Self>,
    ) -> Self {
        let suggestions = model_options(suggestions);
        let observed_text = input.read(cx).text().to_owned();
        input.update(cx, |input, input_cx| {
            input.set_placeholder(crate::i18n::message("word.default"), input_cx);
            input.set_placeholder_as_value(true, input_cx);
            input.set_hover_border(true, input_cx);
            input.set_disabled_cursor_not_allowed(true, input_cx);
            input.set_right_padding(if suggestions.is_empty() { 10. } else { 32. }, input_cx);
        });
        let menu_scroll = ScrollHandle::new();
        let owner = cx.entity_id();
        let menu_scrollbar = cx.new(|_| Scrollbar::app(menu_scroll.clone(), owner));
        let input_subscription = cx.observe(&input, Self::on_input_changed);
        Self {
            input,
            suggestions,
            state: SelectState::default(),
            filter_query: None,
            observed_text,
            input_focused: false,
            focus_window: None,
            anchor_bounds: None,
            disabled: false,
            marker: false,
            menu_scroll,
            menu_scrollbar,
            _input_subscription: input_subscription,
            _focus_subscriptions: Vec::new(),
        }
    }

    pub fn input(&self) -> Entity<TextField> {
        self.input.clone()
    }

    fn relocalize_suggestions(&mut self) {
        for option in &mut self.suggestions {
            option.relocalize();
        }
    }

    fn visible_suggestions(&self) -> Vec<SelectOption> {
        let query = self
            .filter_query
            .as_deref()
            .map(|query| query.trim().to_lowercase())
            .unwrap_or_default();
        self.suggestions
            .iter()
            .filter(|option| matches_query(option, &query))
            .cloned()
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn visible_suggestion_values(&self) -> Vec<String> {
        self.visible_suggestions()
            .into_iter()
            .map(|option| option.value)
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn is_open(&self) -> bool {
        self.state.is_open()
    }

    pub fn set_suggestions(
        &mut self,
        suggestions: &[RuntimeCatalogOption],
        cx: &mut Context<Self>,
    ) {
        let next = model_options(suggestions);
        if self.suggestions == next {
            self.sync_padding(cx);
            return;
        }
        self.relocalize_suggestions();
        let previous_highlighted = self.state.is_open().then(|| {
            let visible = self.visible_suggestions();
            let index = self.state.highlighted();
            (index, visible.get(index).map(|option| option.value.clone()))
        });
        self.suggestions = next;
        self.relocalize_suggestions();
        self.sync_padding(cx);
        if self.suggestions.is_empty() {
            self.state.close();
            cx.notify();
            return;
        }
        let visible = self.visible_suggestions();
        if let Some((prev_index, prev_value)) = previous_highlighted {
            if visible.is_empty() {
                self.state.close();
            } else {
                let next_index = prev_value
                    .as_deref()
                    .and_then(|value| visible.iter().position(|option| option.value == value))
                    .or_else(|| {
                        let current = self.input.read(cx).text();
                        visible.iter().position(|option| option.value == current)
                    })
                    .unwrap_or_else(|| prev_index.min(visible.len() - 1));
                self.state.open(&visible, next_index);
                self.menu_scroll.scroll_to_item(self.state.highlighted());
            }
        } else if !self.disabled
            && self.input_focused
            && self.filter_query.is_some()
            && !visible.is_empty()
        {
            let selected = self.selected_index_in(&visible, cx);
            self.state.open(&visible, selected);
            self.menu_scroll.set_offset(point(px(0.), px(0.)));
            self.menu_scroll.scroll_to_item(self.state.highlighted());
        }
        cx.notify();
    }

    /// Shows or hides the override dot, keeping the text clear of it.
    pub fn set_marker(&mut self, marker: bool, cx: &mut Context<Self>) {
        if self.marker != marker {
            self.marker = marker;
            self.sync_padding(cx);
            cx.notify();
        }
    }

    /// The width the chevron takes at the right edge, or the plain padding.
    fn edge_width(&self) -> f32 {
        if self.suggestions.is_empty() {
            10.
        } else {
            32.
        }
    }

    fn sync_padding(&self, cx: &mut Context<Self>) {
        let padding = self.edge_width() + if self.marker { MARKER_WIDTH } else { 0. };
        self.input.update(cx, |input, input_cx| {
            input.set_right_padding(padding, input_cx)
        });
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.disabled = disabled;
        if disabled {
            self.filter_query = None;
            self.state.close();
        }
        self.input
            .update(cx, |input, input_cx| input.set_disabled(disabled, input_cx));
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.filter_query = None;
        self.state.close();
        cx.notify();
    }

    fn selected_index_in(&self, visible: &[SelectOption], cx: &Context<Self>) -> usize {
        let value = self.input.read(cx).text();
        visible
            .iter()
            .position(|option| option.value == value)
            .unwrap_or(0)
    }

    fn on_input_changed(&mut self, input: Entity<TextField>, cx: &mut Context<Self>) {
        let (text, edited, composing) = {
            let input = input.read(cx);
            (
                input.text().to_owned(),
                input.edited(),
                input.is_composing(),
            )
        };
        if composing || text == self.observed_text {
            return;
        }
        self.observed_text = text.clone();
        if self.disabled {
            self.filter_query = None;
            self.state.close();
            cx.notify();
            return;
        }
        if !edited {
            self.filter_query = None;
            if self.state.is_open() {
                self.relocalize_suggestions();
                let visible = self.visible_suggestions();
                if visible.is_empty() {
                    self.state.close();
                } else {
                    let selected = self.selected_index_in(&visible, cx);
                    self.state.open(&visible, selected);
                    self.menu_scroll.scroll_to_item(self.state.highlighted());
                }
            }
            cx.notify();
            return;
        }
        if !self.state.is_open() && !self.input_focused {
            self.filter_query = None;
            cx.notify();
            return;
        }
        self.relocalize_suggestions();
        self.filter_query = Some(text);
        let visible = self.visible_suggestions();
        if visible.is_empty() {
            self.state.close();
        } else {
            let selected = self.selected_index_in(&visible, cx);
            self.state.open(&visible, selected);
            self.menu_scroll.set_offset(point(px(0.), px(0.)));
            self.menu_scroll.scroll_to_item(self.state.highlighted());
        }
        cx.notify();
    }

    fn open_unfiltered(&mut self, cx: &mut Context<Self>) {
        if self.disabled || self.suggestions.is_empty() {
            return;
        }
        self.relocalize_suggestions();
        self.filter_query = None;
        let visible = self.visible_suggestions();
        let selected = self.selected_index_in(&visible, cx);
        self.state.open(&visible, selected);
        self.menu_scroll.scroll_to_item(self.state.highlighted());
        cx.notify();
    }

    fn open_if_closed(&mut self, was_focused: bool, cx: &mut Context<Self>) {
        if !self.state.is_open() && (self.filter_query.is_none() || !was_focused) {
            self.open_unfiltered(cx);
        }
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.disabled || self.suggestions.is_empty() {
            return;
        }
        if self.state.is_open() {
            self.close(cx);
        } else {
            self.open_unfiltered(cx);
        }
    }

    fn choose_value(&mut self, value: String, cx: &mut Context<Self>) {
        self.observed_text = value.clone();
        self.filter_query = None;
        self.input
            .update(cx, |input, input_cx| input.reset(value, input_cx));
        self.state.close();
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || self.input.read(cx).is_composing() {
            return;
        }
        if event.keystroke.key == "tab" {
            if self.state.is_open() || self.filter_query.is_some() {
                self.close(cx);
            }
            return;
        }
        // Consume the first Escape while the menu is open or an unmatched filter
        // is still active so dismissing filtering never cancels the surrounding form.
        if event.keystroke.key == "escape" && (self.state.is_open() || self.filter_query.is_some())
        {
            cx.stop_propagation();
            self.close(cx);
            return;
        }
        let key = match event.keystroke.key.as_str() {
            "up" => Some(MenuKey::Up),
            "down" => Some(MenuKey::Down),
            "home" if self.state.is_open() => Some(MenuKey::Home),
            "end" if self.state.is_open() => Some(MenuKey::End),
            "enter" if !self.suggestions.is_empty() => Some(MenuKey::Enter),
            _ => None,
        };
        let Some(key) = key else { return };
        cx.stop_propagation();
        self.relocalize_suggestions();
        let visible = self.visible_suggestions();
        if visible.is_empty() {
            return;
        }
        let selected = self.selected_index_in(&visible, cx);
        match self.state.handle_key(key, &visible, selected) {
            SelectAction::Changed(visible_index) => {
                if let Some(option) = visible.get(visible_index) {
                    self.choose_value(option.value.clone(), cx);
                }
            }
            SelectAction::Closed => {
                self.filter_query = None;
                cx.notify();
            }
            SelectAction::None => {
                if self.state.is_open() {
                    self.menu_scroll.scroll_to_item(self.state.highlighted());
                }
                cx.notify();
            }
        }
    }

    fn menu_content(
        &mut self,
        visible: &[SelectOption],
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.state.is_open() || visible.is_empty() {
            return None;
        }
        let values: Vec<String> = visible.iter().map(|option| option.value.clone()).collect();
        let current = self.input.read(cx).text().to_owned();
        let highlighted = self.state.highlighted().min(visible.len() - 1);
        let field_entity = cx.weak_entity();
        let menu = option_menu(
            visible,
            &current,
            highlighted,
            OptionMenuStyle::default(),
            &self.menu_scroll,
            self.menu_scrollbar.clone(),
            Rc::new(move |index, _, cx| {
                if let Some(value) = values.get(index).cloned() {
                    let _ = field_entity.update(cx, |field, cx| field.choose_value(value, cx));
                }
            }),
        );
        Some(menu)
    }
}

impl Render for ModelField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.relocalize_suggestions();
        let focus_handle = self.input.read(cx).focus_handle();
        let was_focused = self.input_focused;
        let focused = focus_handle.is_focused(window);
        self.input_focused = focused;
        if was_focused && !focused {
            self.filter_query = None;
            self.state.close();
        }
        let window_id = window.window_handle().window_id();
        if self.focus_window != Some(window_id) {
            self.focus_window = Some(window_id);
            let blur_focus = focus_handle.clone();
            self._focus_subscriptions = vec![
                cx.on_focus(&focus_handle, window, |field, window, cx| {
                    field.input_focused = true;
                    cx.defer_in(window, |_, _, cx| cx.notify());
                }),
                cx.on_blur(&focus_handle, window, move |field, window, cx| {
                    // Window deactivation emits on_blur while the input still
                    // holds the window's focus; preserve the open filter and
                    // highlight until focus actually leaves the field.
                    if blur_focus.is_focused(window) {
                        return;
                    }
                    field.input_focused = false;
                    field.filter_query = None;
                    if field.state.is_open() {
                        field.state.close();
                        cx.defer_in(window, |_, _, cx| cx.notify());
                    }
                }),
            ];
        }
        let visible = if self.state.is_open() {
            self.visible_suggestions()
        } else {
            Vec::new()
        };
        let open = !visible.is_empty();
        let has_suggestions = !self.suggestions.is_empty();
        let entity = cx.entity();
        let input_click_entity = entity.clone();
        let chevron_entity = entity.clone();
        let input_focus = focus_handle.clone();
        let chevron_focus = focus_handle;
        let disabled = self.disabled;
        let mut root = div()
            .id("model-field")
            .relative()
            .w_full()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                div()
                    .w_full()
                    .capture_any_mouse_down(move |event, window, cx| {
                        if disabled || event.button != MouseButton::Left {
                            return;
                        }
                        let was_focused = input_focus.is_focused(window);
                        input_focus.focus(window, cx);
                        input_click_entity.update(cx, |field, cx| {
                            field.input_focused = true;
                            field.open_if_closed(was_focused, cx);
                        });
                    })
                    .child(self.input.clone()),
            )
            .when(self.marker, |field| {
                field.child(
                    div()
                        .debug_selector(|| "MODEL_FIELD_MARK".into())
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(rems((self.edge_width() + 4.) / 16.))
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .flex_none()
                                .size(rems(6. / 16.))
                                .rounded_full()
                                .bg(theme::warning()),
                        ),
                )
            })
            .when(has_suggestions, |field| {
                field.child(
                    div()
                        .when(cfg!(test), |toggle| {
                            toggle.debug_selector(|| "MODEL_FIELD_TOGGLE".into())
                        })
                        .absolute()
                        .right(rems(2. / 16.))
                        .top(rems(2. / 16.))
                        .size(rems(32. / 16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme::faint())
                        .occlude()
                        .when(!self.disabled, |toggle| {
                            toggle.cursor_pointer().on_mouse_down(
                                MouseButton::Left,
                                move |_, window, cx| {
                                    cx.stop_propagation();
                                    chevron_focus.focus(window, cx);
                                    chevron_entity.update(cx, |field, cx| {
                                        field.input_focused = true;
                                        field.toggle(cx);
                                    });
                                },
                            )
                        })
                        .child(
                            svg()
                                .flex_none()
                                .path(if open {
                                    "chevron-up.svg"
                                } else {
                                    "chevron-down.svg"
                                })
                                .size(rems(14. / 16.))
                                .text_color(theme::faint()),
                        ),
                )
            })
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, _, cx| {
                        entity.update(cx, |field, _| field.anchor_bounds = Some(bounds));
                    },
                )
                .absolute()
                .inset_0(),
            );

        if let (true, Some(anchor)) = (open, self.anchor_bounds) {
            if let Some(menu) = self.menu_content(&visible, cx) {
                let dismiss_entity: Entity<Self> = cx.entity();
                let dismiss: DismissHandler = Rc::new(move |_, cx| {
                    dismiss_entity.update(cx, |field, cx| field.close(cx));
                });
                let width = option_menu_fit_width(anchor.size.width, app_zoom(window));
                root = root.child(crate::ui::menu::popup_layer_sized(
                    anchor, window, width, menu, dismiss,
                ));
            }
        }
        root
    }
}

fn matches_query(option: &SelectOption, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    option.value.to_lowercase().contains(query) || option.label.to_lowercase().contains(query)
}

fn model_options(options: &[RuntimeCatalogOption]) -> Vec<SelectOption> {
    options
        .iter()
        .map(|option| {
            let mut mapped = SelectOption::new(
                option.value.clone(),
                if option.value.is_empty() {
                    crate::i18n::message("word.default")
                } else {
                    option.label.clone().into()
                },
            );
            if let Some(description) = option
                .description
                .as_deref()
                .map(str::trim)
                .filter(|description| !description.is_empty())
            {
                mapped = mapped.description(if option.value.is_empty() {
                    crate::i18n::message("model.default_description")
                } else {
                    description.to_owned().into()
                });
            }
            mapped
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        point, px, EntityInputHandler, FocusHandle, KeyUpEvent, Keystroke, Modifiers,
        TestAppContext, VisualTestContext,
    };
    use std::cell::Cell;

    struct FieldHost {
        field: Entity<ModelField>,
        width: Pixels,
        host_focus: FocusHandle,
        other_focus: FocusHandle,
        enter_count: Rc<Cell<usize>>,
        escape_count: Rc<Cell<usize>>,
    }

    impl FieldHost {
        fn new(field: Entity<ModelField>, cx: &mut Context<Self>) -> Self {
            Self {
                field,
                width: px(272.),
                host_focus: cx.focus_handle(),
                other_focus: cx.focus_handle(),
                enter_count: Rc::new(Cell::new(0)),
                escape_count: Rc::new(Cell::new(0)),
            }
        }

        fn with_width(mut self, width: Pixels) -> Self {
            self.width = width;
            self
        }
    }

    impl Render for FieldHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let enter_count = Rc::clone(&self.enter_count);
            let escape_count = Rc::clone(&self.escape_count);
            div()
                .size_full()
                .p_4()
                .track_focus(&self.host_focus)
                .on_key_down(
                    move |event: &KeyDownEvent, _, _| match event.keystroke.key.as_str() {
                        "enter" => enter_count.set(enter_count.get() + 1),
                        "escape" => escape_count.set(escape_count.get() + 1),
                        _ => {}
                    },
                )
                .child(
                    div()
                        .debug_selector(|| "MODEL_FIELD_HOST".into())
                        .w(self.width)
                        .child(self.field.clone()),
                )
                .child(
                    div()
                        .id("other-focus-target")
                        .debug_selector(|| "MODEL_FIELD_OTHER".into())
                        .mt_4()
                        .h(px(24.))
                        .w(px(120.))
                        .track_focus(&self.other_focus)
                        .tab_index(0),
                )
        }
    }

    fn option(value: &str, label: &str, description: &str) -> RuntimeCatalogOption {
        RuntimeCatalogOption {
            value: value.into(),
            label: label.into(),
            description: Some(description.into()),
            supported_efforts: None,
        }
    }

    fn option_without_description(value: &str, label: &str) -> RuntimeCatalogOption {
        RuntimeCatalogOption {
            value: value.into(),
            label: label.into(),
            description: None,
            supported_efforts: None,
        }
    }

    fn option_with_description(
        value: &str,
        label: &str,
        description: Option<&str>,
    ) -> RuntimeCatalogOption {
        RuntimeCatalogOption {
            value: value.into(),
            label: label.into(),
            description: description.map(str::to_owned),
            supported_efforts: None,
        }
    }

    /// The override dot takes a slot at the text's right, so a long value
    /// ends before it instead of running underneath.
    #[test]
    fn the_override_marker_reserves_room_at_the_texts_right() {
        fn padding(input: &Entity<TextField>, cx: &VisualTestContext) -> f32 {
            input.read_with(cx, |input, _| input.text_right_padding())
        }
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, cx| {
            window.resize(gpui::size(px(1200.), px(900.)));
            let input = cx.new(|cx| TextField::new(cx.focus_handle(), "", "", true));
            let field = cx.new(|cx| ModelField::new(input, &[option("a", "A", "First")], cx));
            FieldHost::new(field, cx)
        });
        cx.run_until_parked();
        let field = window.read_with(&cx, |host, _| host.field.clone()).unwrap();
        let input = field.read_with(&cx, |field, _| field.input());
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        assert_eq!(padding(&input, &visual), 32.);

        field.update(&mut visual, |field, cx| field.set_marker(true, cx));
        visual.run_until_parked();
        assert_eq!(padding(&input, &visual), 32. + MARKER_WIDTH);
        let host = visual.debug_bounds("MODEL_FIELD_HOST").unwrap();
        let mark = visual.debug_bounds("MODEL_FIELD_MARK").unwrap();
        // The dot sits in the strip the padding reserves, left of the chevron.
        assert!(
            mark.left() >= host.right() - px(32. + MARKER_WIDTH),
            "{mark:?} in {host:?}"
        );
        assert!(
            mark.right() <= host.right() - px(32.),
            "{mark:?} in {host:?}"
        );

        field.update(&mut visual, |field, cx| field.set_suggestions(&[], cx));
        assert_eq!(padding(&input, &visual), 10. + MARKER_WIDTH);
        field.update(&mut visual, |field, cx| field.set_marker(false, cx));
        assert_eq!(padding(&input, &visual), 10.);
    }

    /// The model suggestions open the select's own menu: a centred check,
    /// a menu grown to its descriptions, and a scrollbar inside its frame.
    #[test]
    fn model_suggestions_share_the_select_menu() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, cx| {
            window.resize(gpui::size(px(1200.), px(900.)));
            let input = cx.new(|cx| TextField::new(cx.focus_handle(), "", "", true));
            let options = [
                option("", "default", "Use the agent's own default model."),
                option(
                    "opus",
                    "Opus 5.5",
                    "Most capable for ambitious, long-running work",
                ),
                option("fable", "Fable 5.1", "For your toughest challenges"),
                option("sonnet", "Sonnet 5", "Most efficient for everyday tasks"),
                option("haiku", "Haiku 4.5", "Fastest for quick answers"),
                option("opus-1m", "Opus 5.5 (1M)", "The long-context variant"),
            ];
            let field = cx.new(|cx| ModelField::new(input, &options, cx));
            FieldHost::new(field, cx)
        });
        cx.run_until_parked();
        let field = window.read_with(&cx, |host, _| host.field.clone()).unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();
        field.update(&mut visual, |field, cx| field.toggle(cx));
        visual.run_until_parked();

        let menu = visual.debug_bounds("STYLED_SELECT_MENU").unwrap();
        let row = visual.debug_bounds("STYLED_SELECT_OPTION_0").unwrap();
        let check = visual.debug_bounds("STYLED_SELECT_CHECK").unwrap();
        let track = visual.debug_bounds("STYLED_SELECT_SCROLLBAR").unwrap();
        assert!(
            (check.center().y - row.center().y).abs() <= px(1.),
            "the check is centred in its row: {check:?} {row:?}"
        );
        assert!(
            menu.size.width > px(272.),
            "the menu grows past the field to fit its descriptions: {menu:?}"
        );
        assert!(
            row.size.height < px(60.),
            "a described row stays on two lines: {row:?}"
        );
        assert!(
            track.top() >= menu.top() + px(4.) && track.bottom() <= menu.bottom() - px(4.),
            "the scrollbar's track sits inside the menu's padding: {track:?} in {menu:?}"
        );
        assert!(
            row.right() <= track.left() + px(0.5) && check.right() <= track.left(),
            "six models scroll, so the rows end at the scrollbar's lane: {row:?} {check:?} {track:?}"
        );
    }

    fn press_key(visual: &mut VisualTestContext, key: &str) {
        visual.simulate_keystrokes(key);
        let os = visual.read(|cx| cx.platform_info().os);
        visual.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse_with_os(key, os).unwrap(),
        });
        visual.run_until_parked();
    }

    fn assert_row_in_view(visual: &mut VisualTestContext, index: usize, context: &str) {
        let row = visual
            .debug_bounds(Box::leak(
                format!("STYLED_SELECT_OPTION_{index}").into_boxed_str(),
            ))
            .unwrap();
        let viewport = visual.debug_bounds("STYLED_SELECT_SCROLL").unwrap();
        assert!(
            row.top() >= viewport.top() - px(1.) && row.bottom() <= viewport.bottom() + px(1.),
            "{context}: row {index} {row:?} outside {viewport:?}"
        );
    }

    /// WS-CREATE-02: the keyboard highlight stays in view while it moves,
    /// and a reopened chooser scrolls to an offscreen selection.
    #[test]
    fn keyboard_navigation_keeps_the_highlighted_model_in_view() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, cx| {
            window.resize(gpui::size(px(1200.), px(900.)));
            let input = cx.new(|cx| TextField::new(cx.focus_handle(), "", "", true));
            input.read(cx).focus_handle().focus(window, cx);
            let options: Vec<_> = (0..20)
                .map(|index| {
                    option(
                        &format!("model-{index}"),
                        &format!("Model {index}"),
                        "A model",
                    )
                })
                .collect();
            let field = cx.new(|cx| ModelField::new(input, &options, cx));
            FieldHost::new(field, cx)
        });
        cx.run_until_parked();
        let field = window.read_with(&cx, |host, _| host.field.clone()).unwrap();
        let input = field.read_with(&cx, |field, _| field.input());
        let mut visual = VisualTestContext::from_window(window.into(), &cx);

        press_key(&mut visual, "enter");
        assert!(field.read_with(&visual, |field, _| field.state.is_open()));
        for step in 1..20 {
            press_key(&mut visual, "down");
            let highlighted = field.read_with(&visual, |field, _| field.state.highlighted());
            assert_eq!(highlighted, step);
            assert_row_in_view(&mut visual, highlighted, "down");
        }
        assert!(field.read_with(&visual, |field, _| field.menu_scroll.offset().y < px(0.)));

        press_key(&mut visual, "enter");
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "model-19"
        );
        assert!(!field.read_with(&visual, |field, _| field.state.is_open()));

        press_key(&mut visual, "enter");
        assert!(field.read_with(&visual, |field, _| field.state.is_open()));
        assert_row_in_view(&mut visual, 19, "reopen");
    }

    #[test]
    fn filtering_matches_value_or_label_in_catalog_order_and_clearing_restores_all() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, cx| {
            window.resize(gpui::size(px(1200.), px(900.)));
            let input = cx.new(|cx| TextField::new(cx.focus_handle(), "", "", true));
            input.read(cx).focus_handle().focus(window, cx);
            let options = [
                option("", "default", "Use the agent's own default model."),
                option(
                    "claude-opus-4-6",
                    "Opus 5.5",
                    "Most capable for ambitious, long-running work",
                ),
                option(
                    "claude-sonnet-4-6",
                    "Sonnet 5",
                    "Popular choice for everyday tasks",
                ),
                option("haiku", "Haiku 4.5", "Fastest for quick answers"),
                option("opus-1m", "Opus 5.5 (1M)", "The long-context variant"),
            ];
            let field = cx.new(|cx| ModelField::new(input, &options, cx));
            FieldHost::new(field, cx)
        });
        cx.run_until_parked();
        let field = window.read_with(&cx, |host, _| host.field.clone()).unwrap();
        let input = field.read_with(&cx, |field, _| field.input());
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();

        // Case-insensitive match on label/value in catalog order; description text ("Popular")
        // does not accidentally match "opu".
        visual.simulate_input("OPU");
        visual.run_until_parked();
        assert!(field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(
            field.read_with(&visual, |field, _| field.visible_suggestion_values()),
            vec!["claude-opus-4-6", "opus-1m"]
        );
        assert!(visual.debug_bounds("STYLED_SELECT_OPTION_0").is_some());
        assert!(visual.debug_bounds("STYLED_SELECT_OPTION_1").is_some());
        assert!(visual.debug_bounds("STYLED_SELECT_OPTION_2").is_none());

        // Match against raw model ID value even when the display label differs.
        input.update(&mut visual, |input, cx| input.set_text("claude-son", cx));
        visual.run_until_parked();
        assert_eq!(
            field.read_with(&visual, |field, _| field.visible_suggestion_values()),
            vec!["claude-sonnet-4-6"]
        );

        // Match against display label text that is not in the raw model ID value,
        // and confirm Enter commits the original model ID ("opus-1m").
        input.update(&mut visual, |input, cx| input.set_text("5.5 (1M)", cx));
        visual.run_until_parked();
        assert_eq!(
            field.read_with(&visual, |field, _| field.visible_suggestion_values()),
            vec!["opus-1m"]
        );
        press_key(&mut visual, "enter");
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "opus-1m"
        );
        assert!(!field.read_with(&visual, |field, _| field.is_open()));

        // Description-only text does not match.
        input.update(&mut visual, |input, cx| input.set_text("ambitious", cx));
        visual.run_until_parked();
        assert!(field
            .read_with(&visual, |field, _| field.visible_suggestion_values())
            .is_empty());
        assert!(!field.read_with(&visual, |field, _| field.is_open()));

        // Clearing back to empty restores every suggestion in catalog order.
        input.update(&mut visual, |input, cx| input.set_text("", cx));
        visual.run_until_parked();
        assert!(field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(
            field.read_with(&visual, |field, _| field.visible_suggestion_values()),
            vec![
                "",
                "claude-opus-4-6",
                "claude-sonnet-4-6",
                "haiku",
                "opus-1m"
            ]
        );
    }

    #[test]
    fn opening_saved_or_custom_choice_shows_full_catalog_without_replacing_text() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, cx| {
            window.resize(gpui::size(px(1200.), px(900.)));
            let input = cx.new(|cx| TextField::new(cx.focus_handle(), "opus-1m", "", true));
            let options = [
                option("", "default", "Use the agent's own default model."),
                option("opus", "Opus 5.5", "Most capable"),
                option("sonnet", "Sonnet 5", "Balanced"),
                option("opus-1m", "Opus 5.5 (1M)", "Long context"),
            ];
            let field = cx.new(|cx| ModelField::new(input, &options, cx));
            FieldHost::new(field, cx)
        });
        cx.run_until_parked();
        let field = window.read_with(&cx, |host, _| host.field.clone()).unwrap();
        let input = field.read_with(&cx, |field, _| field.input());
        let other_focus = window
            .read_with(&cx, |host, _| host.other_focus.clone())
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.update(|window, _| window.activate_window());
        visual.run_until_parked();
        let toggle = visual.debug_bounds("MODEL_FIELD_TOGGLE").unwrap();
        visual.simulate_click(toggle.center(), Modifiers::default());
        visual.run_until_parked();
        assert!(field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(
            field.read_with(&visual, |field, _| field.visible_suggestion_values()),
            vec!["", "opus", "sonnet", "opus-1m"]
        );
        assert_eq!(
            field.read_with(&visual, |field, _| field.state.highlighted()),
            3
        );
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "opus-1m"
        );

        // Clicking outside dismisses without altering the text.
        visual.simulate_click(point(px(600.), px(600.)), Modifiers::default());
        visual.run_until_parked();
        assert!(!field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "opus-1m"
        );

        // A saved custom model ID still opens the full list and survives blur/dismissal.
        input.update(&mut visual, |input, cx| {
            input.reset("custom/my-model-v2", cx)
        });
        visual.run_until_parked();
        visual.simulate_click(toggle.center(), Modifiers::default());
        visual.run_until_parked();
        assert!(field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(
            field.read_with(&visual, |field, _| field.visible_suggestion_values()),
            vec!["", "opus", "sonnet", "opus-1m"]
        );
        visual.update(|window, cx| other_focus.focus(window, cx));
        visual.run_until_parked();
        assert!(!field.read_with(&visual, |field, _| field.is_open()));
        assert!(visual.debug_bounds("STYLED_SELECT_MENU").is_none());
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "custom/my-model-v2"
        );
    }

    #[test]
    fn unmatched_query_keeps_free_text_and_never_selects_unrelated_option() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, cx| {
            window.resize(gpui::size(px(1200.), px(900.)));
            let input = cx.new(|cx| TextField::new(cx.focus_handle(), "", "", true));
            input.read(cx).focus_handle().focus(window, cx);
            let options = [
                option("", "default", "Use the agent's own default model."),
                option("opus", "Opus 5.5", "Most capable"),
                option("sonnet", "Sonnet 5", "Balanced"),
            ];
            let field = cx.new(|cx| ModelField::new(input, &options, cx));
            FieldHost::new(field, cx)
        });
        cx.run_until_parked();
        let field = window.read_with(&cx, |host, _| host.field.clone()).unwrap();
        let input = field.read_with(&cx, |field, _| field.input());
        let enter_count = window
            .read_with(&cx, |host, _| Rc::clone(&host.enter_count))
            .unwrap();
        let escape_count = window
            .read_with(&cx, |host, _| Rc::clone(&host.escape_count))
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();

        // Typing a matching prefix and then one more letter hides the menu while
        // keeping the filter active.
        visual.simulate_input("opu");
        visual.run_until_parked();
        assert!(field.read_with(&visual, |field, _| field.is_open()));
        visual.simulate_input("z");
        visual.run_until_parked();
        assert!(!field.read_with(&visual, |field, _| field.is_open()));
        assert!(visual.debug_bounds("STYLED_SELECT_MENU").is_none());

        for key in ["down", "up", "enter"] {
            press_key(&mut visual, key);
            assert_eq!(
                input.read_with(&visual, |input, _| input.text().to_owned()),
                "opuz",
                "key={key}"
            );
            assert!(!field.read_with(&visual, |field, _| field.is_open()));
        }
        assert_eq!(enter_count.get(), 0);

        // First Escape clears the active filter without discarding text or cancelling the form.
        press_key(&mut visual, "escape");
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "opuz"
        );
        assert!(!field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(escape_count.get(), 0);

        // A second Escape now bubbles normally to the surrounding host while keeping the text.
        press_key(&mut visual, "escape");
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "opuz"
        );
        assert_eq!(escape_count.get(), 1);

        // Backspacing to a matching prefix reopens the filtered suggestions immediately.
        press_key(&mut visual, "backspace");
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "opu"
        );
        assert!(field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(
            field.read_with(&visual, |field, _| field.visible_suggestion_values()),
            vec!["opus"]
        );
    }

    #[test]
    fn filtered_keyboard_and_mouse_selection_apply_original_value_without_submitting_form() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, cx| {
            window.resize(gpui::size(px(1200.), px(900.)));
            let input = cx.new(|cx| TextField::new(cx.focus_handle(), "", "", true));
            input.read(cx).focus_handle().focus(window, cx);
            let options: Vec<_> = (0..25)
                .map(|index| {
                    option(
                        &format!("provider/model-{index:02}"),
                        &format!("Model {index:02}"),
                        "Catalog option",
                    )
                })
                .collect();
            let field = cx.new(|cx| ModelField::new(input, &options, cx));
            FieldHost::new(field, cx)
        });
        cx.run_until_parked();
        let field = window.read_with(&cx, |host, _| host.field.clone()).unwrap();
        let input = field.read_with(&cx, |field, _| field.input());
        let enter_count = window
            .read_with(&cx, |host, _| Rc::clone(&host.enter_count))
            .unwrap();
        let escape_count = window
            .read_with(&cx, |host, _| Rc::clone(&host.escape_count))
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();

        // Filter a long list to 10 items (model-10..model-19), scroll to the end, and pick with Enter.
        visual.simulate_input("model-1");
        visual.run_until_parked();
        assert_eq!(
            field
                .read_with(&visual, |field, _| field.visible_suggestion_values())
                .len(),
            10
        );
        for step in 1..10 {
            press_key(&mut visual, "down");
            assert_eq!(
                field.read_with(&visual, |field, _| field.state.highlighted()),
                step
            );
            assert_row_in_view(&mut visual, step, "filtered down");
        }
        press_key(&mut visual, "enter");
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "provider/model-19"
        );
        assert!(!field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(
            enter_count.get(),
            0,
            "Enter choosing a match must not submit form"
        );

        // Filter to a match far down the original list and pick it with the mouse.
        input.update(&mut visual, |input, cx| input.set_text("model-24", cx));
        visual.run_until_parked();
        assert_eq!(
            field.read_with(&visual, |field, _| field.visible_suggestion_values()),
            vec!["provider/model-24"]
        );
        let row = visual.debug_bounds("STYLED_SELECT_OPTION_0").unwrap();
        visual.simulate_click(row.center(), Modifiers::default());
        visual.run_until_parked();
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "provider/model-24"
        );
        assert!(!field.read_with(&visual, |field, _| field.is_open()));

        // Escape dismisses the filtered menu without discarding typed text or bubbling Escape.
        input.update(&mut visual, |input, cx| input.set_text("model-2", cx));
        visual.run_until_parked();
        assert!(field.read_with(&visual, |field, _| field.is_open()));
        press_key(&mut visual, "escape");
        assert!(!field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "model-2"
        );
        assert_eq!(escape_count.get(), 0);

        // Composition guards stay intact: IME marked text ignores dropdown navigation keys,
        // and committing the text applies filtering cleanly.
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.reset("", cx);
                input.replace_and_mark_text_in_range(None, "model-23", None, window, cx);
            });
        });
        visual.run_until_parked();
        assert!(input.read_with(&visual, |input, _| input.is_composing()));
        assert!(!field.read_with(&visual, |field, _| field.is_open()));
        press_key(&mut visual, "enter");
        assert!(!field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "model-23"
        );
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.unmark_text(window, cx);
            });
        });
        visual.run_until_parked();
        assert!(field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(
            field.read_with(&visual, |field, _| field.visible_suggestion_values()),
            vec!["provider/model-23"]
        );
    }

    #[test]
    fn catalog_refresh_preserves_draft_filter_and_valid_selection() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, cx| {
            window.resize(gpui::size(px(1200.), px(900.)));
            let input = cx.new(|cx| TextField::new(cx.focus_handle(), "", "", true));
            input.read(cx).focus_handle().focus(window, cx);
            let options = [
                option("", "default", "Use the agent's own default model."),
                option("opus", "Opus 5.5", "Most capable"),
                option("sonnet", "Sonnet 5", "Balanced"),
                option("opus-1m", "Opus 5.5 (1M)", "Long context"),
            ];
            let field = cx.new(|cx| ModelField::new(input, &options, cx));
            FieldHost::new(field, cx)
        });
        cx.run_until_parked();
        let field = window.read_with(&cx, |host, _| host.field.clone()).unwrap();
        let input = field.read_with(&cx, |field, _| field.input());
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();

        // Filter to two matches and move highlight to the second ("opus-1m").
        visual.simulate_input("opu");
        visual.run_until_parked();
        press_key(&mut visual, "down");
        assert_eq!(
            field.read_with(&visual, |field, _| field.state.highlighted()),
            1
        );

        // Refresh inserts a new Opus option before "opus-1m": draft stays "opu" and
        // highlight follows "opus-1m" to its new filtered index (2).
        let reordered = [
            option("", "default", "Use the agent's own default model."),
            option("opus", "Opus 5.5", "Most capable"),
            option("opus-fast", "Opus 5.5 Fast", "Lower latency"),
            option("opus-1m", "Opus 5.5 (1M)", "Long context"),
        ];
        field.update(&mut visual, |field, cx| {
            field.set_suggestions(&reordered, cx)
        });
        visual.run_until_parked();
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "opu"
        );
        assert_eq!(
            field.read_with(&visual, |field, _| field.visible_suggestion_values()),
            vec!["opus", "opus-fast", "opus-1m"]
        );
        assert_eq!(
            field.read_with(&visual, |field, _| field.state.highlighted()),
            2
        );

        // Refresh removes "opus-1m" and shrinks to one match: highlight clamps to 0 and Enter chooses it.
        let shrunk = [
            option("", "default", "Use the agent's own default model."),
            option("opus", "Opus 5.5", "Most capable"),
        ];
        field.update(&mut visual, |field, cx| field.set_suggestions(&shrunk, cx));
        visual.run_until_parked();
        assert_eq!(
            field.read_with(&visual, |field, _| field.state.highlighted()),
            0
        );
        press_key(&mut visual, "enter");
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "opus"
        );

        // Dismissed menu stays closed on refresh and keeps user draft intact.
        input.update(&mut visual, |input, cx| input.set_text("opu", cx));
        visual.run_until_parked();
        press_key(&mut visual, "escape");
        assert!(!field.read_with(&visual, |field, _| field.is_open()));
        field.update(&mut visual, |field, cx| {
            field.set_suggestions(&reordered, cx)
        });
        visual.run_until_parked();
        assert!(!field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "opu"
        );

        // Typing while waiting for an async catalog opens matching rows once the catalog arrives.
        field.update(&mut visual, |field, cx| field.set_suggestions(&[], cx));
        input.update(&mut visual, |input, cx| input.set_text("deep", cx));
        visual.run_until_parked();
        assert!(!field.read_with(&visual, |field, _| field.is_open()));
        let pi_models = [
            option_without_description("anthropic/claude-sonnet-5", "anthropic/claude-sonnet-5"),
            option_without_description("deepseek/deepseek-flash", "deepseek/deepseek-flash"),
            option_without_description("deepseek/deepseek-v4-pro", "deepseek/deepseek-v4-pro"),
        ];
        field.update(&mut visual, |field, cx| {
            field.set_suggestions(&pi_models, cx)
        });
        visual.run_until_parked();
        assert!(field.read_with(&visual, |field, _| field.is_open()));
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "deep"
        );
        assert_eq!(
            field.read_with(&visual, |field, _| field.visible_suggestion_values()),
            vec!["deepseek/deepseek-flash", "deepseek/deepseek-v4-pro"]
        );
    }

    #[test]
    fn optional_descriptions_render_compact_rows_and_keep_menu_wide_for_ids() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, cx| {
            window.resize(gpui::size(px(1200.), px(900.)));
            let input = cx.new(|cx| TextField::new(cx.focus_handle(), "", "", true));
            input.read(cx).focus_handle().focus(window, cx);
            let options = [
                option("", "default", "Use the agent's own default model."),
                option("opus", "Opus 5.5", "Most capable"),
                option_with_description(
                    "deepseek/deepseek-flash",
                    "deepseek/deepseek-flash",
                    Some("   "),
                ),
                option_without_description(
                    "deepseek/deepseek-v4-pro-long-identifier",
                    "deepseek/deepseek-v4-pro-long-identifier",
                ),
            ];
            let field = cx.new(|cx| ModelField::new(input, &options, cx));
            // Half-column width matching Role Edit's Model field beside Effort.
            FieldHost::new(field, cx).with_width(px(128.))
        });
        cx.run_until_parked();
        let field = window.read_with(&cx, |host, _| host.field.clone()).unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();

        field.update(&mut visual, |field, cx| field.toggle(cx));
        visual.run_until_parked();

        let default_row = visual.debug_bounds("STYLED_SELECT_OPTION_0").unwrap();
        let described_row = visual.debug_bounds("STYLED_SELECT_OPTION_1").unwrap();
        let blank_desc_row = visual.debug_bounds("STYLED_SELECT_OPTION_2").unwrap();
        let no_desc_row = visual.debug_bounds("STYLED_SELECT_OPTION_3").unwrap();
        assert!(visual.debug_bounds("STYLED_SELECT_DESCRIPTION_0").is_some());
        assert!(visual.debug_bounds("STYLED_SELECT_DESCRIPTION_1").is_some());
        assert!(
            visual.debug_bounds("STYLED_SELECT_DESCRIPTION_2").is_none(),
            "whitespace-only description must not render a blank second line"
        );
        assert!(visual.debug_bounds("STYLED_SELECT_DESCRIPTION_3").is_none());
        assert!(
            blank_desc_row.size.height < described_row.size.height - px(8.),
            "compact single-line rows stay shorter than described rows: {blank_desc_row:?} vs {described_row:?}"
        );
        assert!(
            (blank_desc_row.size.height - no_desc_row.size.height).abs() <= px(1.),
            "blank and missing descriptions share identical single-line height"
        );
        assert!(default_row.size.height > blank_desc_row.size.height + px(8.));
        // Model rows stay text-only (no leading icon).
        for index in 0..4 {
            let selector =
                Box::leak(format!("STYLED_SELECT_OPTION_LEADING_{index}").into_boxed_str());
            assert!(
                visual.debug_bounds(selector).is_none(),
                "model row {index} must stay text-only"
            );
        }

        // Filtering removes every described row; the menu must still grow wider than the
        // 128px field so long descriptionless model IDs stay readable.
        visual.simulate_input("deep");
        visual.run_until_parked();
        assert_eq!(
            field.read_with(&visual, |field, _| field.visible_suggestion_values()),
            vec![
                "deepseek/deepseek-flash",
                "deepseek/deepseek-v4-pro-long-identifier",
            ]
        );
        let filtered_menu = visual.debug_bounds("STYLED_SELECT_MENU").unwrap();
        assert!(
            filtered_menu.size.width > px(200.),
            "filtered single-line model menu stays wide enough for readable IDs: {filtered_menu:?}"
        );
        assert!(visual.debug_bounds("STYLED_SELECT_DESCRIPTION_0").is_none());
        assert!(visual.debug_bounds("STYLED_SELECT_DESCRIPTION_1").is_none());
    }

    #[test]
    fn window_reactivation_preserves_filtered_menu_and_scroll_while_field_blur_dismisses() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, cx| {
            window.resize(gpui::size(px(1200.), px(900.)));
            let input = cx.new(|cx| TextField::new(cx.focus_handle(), "", "", true));
            input.read(cx).focus_handle().focus(window, cx);
            let mut options = vec![option("", "default", "Use the agent's own default model.")];
            options.push(option_without_description(
                "deepseek/deepseek-flash",
                "deepseek/deepseek-flash",
            ));
            for index in 1..=14 {
                let id = format!("minimax/MiniMax-{index:02}");
                options.push(option_without_description(&id, &id));
            }
            let field = cx.new(|cx| ModelField::new(input, &options, cx));
            FieldHost::new(field, cx)
        });
        cx.run_until_parked();
        let field = window.read_with(&cx, |host, _| host.field.clone()).unwrap();
        let input = field.read_with(&cx, |field, _| field.input());
        let other_focus = window
            .read_with(&cx, |host, _| host.other_focus.clone())
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.update(|window, _| window.activate_window());
        visual.run_until_parked();

        // Filter with "-" (excluding "default") and arrow down past the fold.
        visual.simulate_input("-");
        visual.run_until_parked();
        assert!(field.read_with(&visual, |field, _| field.is_open()));
        assert!(!field
            .read_with(&visual, |field, _| field.visible_suggestion_values())
            .iter()
            .any(String::is_empty));
        for step in 1..=8 {
            press_key(&mut visual, "down");
            assert_eq!(
                field.read_with(&visual, |field, _| field.state.highlighted()),
                step
            );
            assert_row_in_view(&mut visual, step, "before deactivation");
        }
        assert!(field.read_with(&visual, |field, _| field.menu_scroll.offset().y < px(0.)));

        // Deactivating and reactivating the window must not reset the open filter or highlight.
        visual.deactivate_window();
        visual.run_until_parked();
        visual.update(|window, _| window.activate_window());
        visual.run_until_parked();
        assert!(field.read_with(&visual, |field, _| field.is_open()));
        assert!(visual.debug_bounds("STYLED_SELECT_MENU").is_some());
        assert_eq!(
            field.read_with(&visual, |field, _| field.state.highlighted()),
            8
        );
        assert!(!field
            .read_with(&visual, |field, _| field.visible_suggestion_values())
            .iter()
            .any(String::is_empty));

        // Subsequent Down presses continue through the filtered list and Enter picks that row.
        press_key(&mut visual, "down");
        press_key(&mut visual, "down");
        assert_eq!(
            field.read_with(&visual, |field, _| field.state.highlighted()),
            10
        );
        assert_row_in_view(&mut visual, 10, "after reactivation");
        press_key(&mut visual, "enter");
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "minimax/MiniMax-10"
        );
        assert!(!field.read_with(&visual, |field, _| field.is_open()));

        // Moving focus to another control in the same window still dismisses without losing draft.
        input.update(&mut visual, |input, cx| input.set_text("-", cx));
        visual.run_until_parked();
        assert!(field.read_with(&visual, |field, _| field.is_open()));
        visual.update(|window, cx| other_focus.focus(window, cx));
        visual.run_until_parked();
        assert!(!field.read_with(&visual, |field, _| field.is_open()));
        assert!(visual.debug_bounds("STYLED_SELECT_MENU").is_none());
        assert_eq!(
            input.read_with(&visual, |input, _| input.text().to_owned()),
            "-"
        );
    }
}
