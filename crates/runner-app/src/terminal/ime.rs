use std::ops::Range;
use std::sync::Arc;

use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, Entity, EntityInputHandler,
    InputHandler, Keystroke, Modifiers, Pixels, Point, TextInputConfiguration, UTF16Selection,
    Window,
};
use runner_terminal::mappings::InputKind;
use runner_terminal::terminal::TerminalMirror;
use serde::{Deserialize, Serialize};

use crate::text_util;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OptionAsMeta {
    Both,
    Left,
    Right,
    Off,
    #[default]
    #[serde(other)]
    Automatic,
}

impl OptionAsMeta {
    pub const ALL: [Self; 5] = [
        Self::Automatic,
        Self::Both,
        Self::Left,
        Self::Right,
        Self::Off,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Both => "both",
            Self::Left => "left",
            Self::Right => "right",
            Self::Off => "off",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Automatic => "terminal.option_meta_automatic",
            Self::Both => "terminal.option_meta_both",
            Self::Left => "terminal.option_meta_left",
            Self::Right => "terminal.option_meta_right",
            Self::Off => "terminal.option_meta_off",
        }
    }

    pub fn description_key(self) -> &'static str {
        match self {
            Self::Automatic => "terminal.option_meta_automatic_description",
            Self::Both => "terminal.option_meta_both_description",
            Self::Left => "terminal.option_meta_left_description",
            Self::Right => "terminal.option_meta_right_description",
            Self::Off => "terminal.option_meta_off_description",
        }
    }

    pub fn is_meta(self, cx: &App) -> bool {
        #[cfg(target_os = "macos")]
        {
            let flags = if matches!(self, Self::Left | Self::Right) {
                current_option_flags()
            } else {
                0
            };
            self.for_layout(cx.keyboard_layout().id(), flags)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = cx;
            true
        }
    }

    #[cfg(any(target_os = "macos", test))]
    fn for_layout(self, layout_id: &str, flags: usize) -> bool {
        match self {
            Self::Automatic => matches!(
                layout_id,
                "com.apple.keylayout.US"
                    | "com.apple.keylayout.USInternational"
                    | "com.apple.keylayout.USInternational-PC"
                    | "com.apple.keylayout.ABC"
            ),
            Self::Both => true,
            Self::Left => flags & NX_DEVICELALTKEYMASK != 0,
            Self::Right => flags & NX_DEVICERALTKEYMASK != 0,
            Self::Off => false,
        }
    }
}

#[cfg(any(target_os = "macos", test))]
const NX_DEVICELALTKEYMASK: usize = 0x20;
#[cfg(any(target_os = "macos", test))]
const NX_DEVICERALTKEYMASK: usize = 0x40;

#[cfg(target_os = "macos")]
fn current_option_flags() -> usize {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    // GPUI dispatches key-down synchronously, while AppKit still owns this event.
    let main_thread = MainThreadMarker::new().expect("terminal keys run on the main thread");
    NSApplication::sharedApplication(main_thread)
        .currentEvent()
        .map_or(0, |event| event.modifierFlags().bits())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalKeyRoute {
    AppShortcut,
    Ime,
    Raw,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacOsEditingKey {
    pub bytes: &'static [u8],
    pub kind: InputKind,
}

pub fn macos_editing_key(keystroke: &Keystroke) -> Option<MacOsEditingKey> {
    if !cfg!(target_os = "macos") || keystroke.modifiers != Modifiers::command() {
        return None;
    }
    match keystroke.key.as_str() {
        "left" => Some(MacOsEditingKey {
            bytes: b"\x01",
            kind: InputKind::Navigate,
        }),
        "right" => Some(MacOsEditingKey {
            bytes: b"\x05",
            kind: InputKind::Navigate,
        }),
        "backspace" => Some(MacOsEditingKey {
            bytes: b"\x15",
            kind: InputKind::Edit,
        }),
        _ => None,
    }
}

pub fn terminal_key_route(
    composing: bool,
    keystroke: &Keystroke,
    option_is_meta: bool,
) -> TerminalKeyRoute {
    let modifiers = keystroke.modifiers;
    let printable = keystroke
        .key_char
        .as_deref()
        .is_some_and(|text| !text.is_empty() && text.chars().all(|c| !c.is_control()));
    if !composing && macos_editing_key(keystroke).is_some() {
        TerminalKeyRoute::Raw
    } else if modifiers.platform {
        TerminalKeyRoute::AppShortcut
    } else if composing {
        TerminalKeyRoute::Ime
    } else if modifiers.control
        || modifiers.function
        || is_raw_terminal_key(&keystroke.key)
        || (modifiers.alt && (option_is_meta || !printable))
    {
        TerminalKeyRoute::Raw
    } else {
        TerminalKeyRoute::Ime
    }
}

pub fn swallows_option_copy(keystroke: &Keystroke, option_is_meta: bool) -> bool {
    let modifiers = keystroke.modifiers;
    option_is_meta
        && modifiers.alt
        && !modifiers.platform
        && !modifiers.control
        && (keystroke.key.eq_ignore_ascii_case("c")
            || keystroke.key == "ç"
            || keystroke.key_char.as_deref() == Some("ç"))
}

// macOS layouts type U+00A0 for Option+Space, which a shell reads as part of a word.
fn typed_text(text: &str) -> &str {
    if text == "\u{a0}" {
        " "
    } else {
        text
    }
}

fn is_raw_terminal_key(key: &str) -> bool {
    matches!(
        key,
        "enter"
            | "backspace"
            | "tab"
            | "escape"
            | "up"
            | "down"
            | "right"
            | "left"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
            | "insert"
            | "delete"
            | "f1"
            | "f2"
            | "f3"
            | "f4"
            | "f5"
            | "f6"
            | "f7"
            | "f8"
            | "f9"
            | "f10"
            | "f11"
            | "f12"
            | "f13"
            | "f14"
            | "f15"
            | "f16"
            | "f17"
            | "f18"
            | "f19"
            | "f20"
    )
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TerminalComposition {
    marked_text: String,
    selected_range: Range<usize>,
}

impl TerminalComposition {
    pub fn marked_text(&self) -> Option<&str> {
        (!self.marked_text.is_empty()).then_some(self.marked_text.as_str())
    }

    pub fn selected_range(&self) -> &Range<usize> {
        &self.selected_range
    }

    pub fn marked_range_utf16(&self) -> Option<Range<usize>> {
        self.marked_text()
            .map(|text| 0..text.encode_utf16().count())
    }

    pub fn replace_and_mark(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range| text_util::range_from_utf16(&self.marked_text, range))
            .unwrap_or(0..self.marked_text.len());
        self.marked_text.replace_range(range.clone(), new_text);
        if self.marked_text.is_empty() {
            self.clear();
            return;
        }
        self.selected_range =
            text_util::marked_selection(range.start, new_text, new_selected_range_utf16.as_ref());
    }

    pub fn clear(&mut self) {
        self.marked_text.clear();
        self.selected_range = 0..0;
    }

    fn selected_range_utf16(&self) -> Range<usize> {
        text_util::range_to_utf16(&self.marked_text, &self.selected_range)
    }

    fn text_for_range_utf16(&self, range_utf16: &Range<usize>) -> Option<(String, Range<usize>)> {
        self.marked_text().map(|text| {
            let range = text_util::range_from_utf16(text, range_utf16);
            let adjusted = text_util::range_to_utf16(text, &range);
            (text[range].to_owned(), adjusted)
        })
    }
}

pub struct TerminalInput {
    session: Arc<TerminalMirror>,
    composition: TerminalComposition,
    write_result: Option<Result<(), String>>,
}

impl TerminalInput {
    pub fn new(session: Arc<TerminalMirror>) -> Self {
        Self {
            session,
            composition: TerminalComposition::default(),
            write_result: None,
        }
    }

    pub fn marked_text(&self) -> Option<&str> {
        self.composition.marked_text()
    }

    pub fn is_composing(&self) -> bool {
        self.marked_text().is_some()
    }

    pub fn cancel_composition(&mut self) -> bool {
        if !self.is_composing() {
            return false;
        }
        self.composition.clear();
        self.session.set_composing(false);
        true
    }

    pub fn replace_and_mark_text(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
    ) {
        if !self.session.control().desktop() {
            self.cancel_composition();
            return;
        }
        let was_composing = self.is_composing();
        self.composition
            .replace_and_mark(range_utf16, new_text, new_selected_range_utf16);
        let is_composing = self.is_composing();
        if was_composing || is_composing {
            self.session.set_composing(is_composing);
            self.session.scroll_to_bottom();
        }
    }

    pub fn take_write_result(&mut self) -> Option<Result<(), String>> {
        self.write_result.take()
    }

    pub fn apple_press_and_hold_enabled(&self) -> bool {
        false
    }

    pub fn commit_text(&mut self, text: &str) -> runner_core::protocol::ClientResult<()> {
        self.cancel_composition();
        if !self.session.control().desktop() {
            return Ok(());
        }
        if text.is_empty() {
            return Ok(());
        }
        self.session.send_text(text)?;
        self.session.scroll_to_bottom();
        Ok(())
    }

    fn commit_marked_text(&mut self) -> runner_core::protocol::ClientResult<()> {
        let text = self.marked_text().unwrap_or_default().to_owned();
        self.commit_text(&text)
    }

    fn record_write_result(&mut self, result: runner_core::protocol::ClientResult<()>) {
        self.write_result = Some(result.map_err(|error| error.to_string()));
    }
}

impl EntityInputHandler for TerminalInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let (text, adjusted) = self.composition.text_for_range_utf16(&range_utf16)?;
        adjusted_range.replace(adjusted);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.composition.selected_range_utf16(),
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.composition.marked_range_utf16()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self.commit_marked_text();
        self.record_write_result(result);
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self.commit_text(typed_text(new_text));
        self.record_write_result(result);
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_and_mark_text(range_utf16, new_text, new_selected_range_utf16);
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        cursor_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(cursor_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _position: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// Bridges [`TerminalInput`] to gpui's [`InputHandler`] so macOS key repeats
/// are delivered instead of AppKit's press-and-hold accent picker.
pub struct TerminalInputHandler(ElementInputHandler<TerminalInput>);

impl TerminalInputHandler {
    pub fn new(bounds: Bounds<Pixels>, input: Entity<TerminalInput>) -> Self {
        Self(ElementInputHandler::new(bounds, input))
    }
}

impl InputHandler for TerminalInputHandler {
    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        self.0
            .selected_text_range(ignore_disabled_input, window, cx)
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.0.marked_text_range(window, cx)
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        self.0
            .text_for_range(range_utf16, adjusted_range, window, cx)
    }

    fn replace_text_in_range(
        &mut self,
        replacement_range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .replace_text_in_range(replacement_range, text, window, cx)
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .replace_and_mark_text_in_range(range_utf16, new_text, new_selected_range, window, cx)
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        self.0.unmark_text(window, cx)
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut App) {
        self.0.paste(item, window, cx)
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.0.bounds_for_range(range_utf16, window, cx)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        self.0.character_index_for_point(point, window, cx)
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.set_selected_text_range(range_utf16, window, cx)
    }

    fn element_bounds(&mut self, window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
        self.0.element_bounds(window, cx)
    }

    fn text_length_utf16(&mut self, window: &mut Window, cx: &mut App) -> Option<usize> {
        self.0.text_length_utf16(window, cx)
    }

    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }

    fn accepts_text_input(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.0.accepts_text_input(window, cx)
    }

    fn text_input_editable_range(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Range<usize>> {
        self.0.text_input_editable_range(window, cx)
    }

    fn prefers_ime_for_printable_keys(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.0.prefers_ime_for_printable_keys(window, cx)
    }

    fn text_input_configuration(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> TextInputConfiguration {
        self.0.text_input_configuration(window, cx)
    }
}

/// Cancels an active terminal composition when focus leaves the terminal pane.
///
/// Clears Runner's marked text before cancelling any active native Windows IME
/// composition, and only cancels the native composition while `window` still
/// owns OS keyboard focus so an inactive window never cancels composition in
/// another window sharing the UI thread.
pub(crate) fn cancel_composition_on_focus_out(
    input: &Entity<TerminalInput>,
    window: &mut Window,
    cx: &mut App,
) {
    let cancelled = input.update(cx, |input, input_cx| {
        if input.cancel_composition() {
            input_cx.notify();
            true
        } else {
            false
        }
    });
    if cancelled {
        cancel_native_composition_for_window(window);
        window.invalidate_character_coordinates();
    }
}

fn cancel_native_composition_for_window(window: &Window) {
    #[cfg(any(windows, test))]
    {
        if !window.is_window_active() {
            return;
        }
        #[cfg(all(test, windows))]
        if !notify_native_cancel_test_hook(window.window_handle().window_id()) {
            cancel_windows_ime_composition(window);
        }
        #[cfg(all(test, not(windows)))]
        let _ = notify_native_cancel_test_hook(window.window_handle().window_id());
        #[cfg(all(not(test), windows))]
        cancel_windows_ime_composition(window);
    }
    #[cfg(not(any(windows, test)))]
    let _ = window;
}

#[cfg(test)]
type NativeCancelTestHook = Box<dyn FnMut(gpui::WindowId)>;

#[cfg(test)]
std::thread_local! {
    static NATIVE_CANCEL_TEST_HOOK: std::cell::RefCell<Option<NativeCancelTestHook>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) struct NativeCancelTestHookGuard {
    previous: Option<NativeCancelTestHook>,
}

#[cfg(test)]
impl Drop for NativeCancelTestHookGuard {
    fn drop(&mut self) {
        NATIVE_CANCEL_TEST_HOOK.with(|slot| {
            *slot.borrow_mut() = self.previous.take();
        });
    }
}

#[cfg(test)]
pub(crate) fn install_native_cancel_test_hook(
    hook: impl FnMut(gpui::WindowId) + 'static,
) -> NativeCancelTestHookGuard {
    let previous = NATIVE_CANCEL_TEST_HOOK.with(|slot| slot.borrow_mut().replace(Box::new(hook)));
    NativeCancelTestHookGuard { previous }
}

#[cfg(test)]
fn notify_native_cancel_test_hook(window_id: gpui::WindowId) -> bool {
    NATIVE_CANCEL_TEST_HOOK.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(hook) = guard.as_mut() {
            hook(window_id);
            true
        } else {
            false
        }
    })
}

#[cfg(any(windows, test))]
fn cancel_ime_for_focused_hwnd<H: Copy + Eq, C: Copy>(
    hwnd: H,
    is_valid: impl FnOnce(H) -> bool,
    focused_hwnd: impl FnOnce() -> H,
    get_context: impl FnOnce(H) -> Option<C>,
    notify_cancel: impl FnOnce(C) -> bool,
    release_context: impl FnOnce(H, C),
) -> bool {
    if !is_valid(hwnd) || focused_hwnd() != hwnd {
        return false;
    }
    let Some(himc) = get_context(hwnd) else {
        return false;
    };
    struct ContextGuard<H: Copy, C: Copy, F: FnOnce(H, C)> {
        hwnd: H,
        himc: C,
        release: Option<F>,
    }
    impl<H: Copy, C: Copy, F: FnOnce(H, C)> Drop for ContextGuard<H, C, F> {
        fn drop(&mut self) {
            if let Some(release) = self.release.take() {
                release(self.hwnd, self.himc);
            }
        }
    }
    let guard = ContextGuard {
        hwnd,
        himc,
        release: Some(release_context),
    };
    notify_cancel(guard.himc)
}

#[cfg(windows)]
fn cancel_windows_ime_for_hwnd(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::Input::Ime::{
        ImmGetContext, ImmNotifyIME, ImmReleaseContext, CPS_CANCEL, NI_COMPOSITIONSTR,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;

    cancel_ime_for_focused_hwnd(
        hwnd,
        |hwnd| !hwnd.is_invalid(),
        // SAFETY: `GetFocus` has no preconditions and returns the current
        // thread's focused window (or null if none).
        || unsafe { GetFocus() },
        |hwnd| {
            // SAFETY: `hwnd` matches `GetFocus()` on this UI thread.
            let himc = unsafe { ImmGetContext(hwnd) };
            (!himc.is_invalid()).then_some(himc)
        },
        |himc| {
            // SAFETY: `himc` stays owned by `ContextGuard` until after
            // `ImmNotifyIME` returns.
            unsafe { ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_CANCEL, 0).as_bool() }
        },
        |hwnd, himc| {
            // SAFETY: Balances the matching `ImmGetContext(hwnd)` call.
            unsafe {
                let _ = ImmReleaseContext(hwnd, himc);
            }
        },
    )
}

#[cfg(windows)]
fn cancel_windows_ime_composition(window: &Window) {
    use raw_window_handle::RawWindowHandle;
    use windows::Win32::Foundation::HWND;

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(win32.hwnd.get() as *mut std::ffi::c_void);
    let _ = cancel_windows_ime_for_hwnd(hwnd);
}

#[cfg(test)]
mod tests {
    use super::{
        cancel_ime_for_focused_hwnd, macos_editing_key, swallows_option_copy, terminal_key_route,
        typed_text, MacOsEditingKey, OptionAsMeta, TerminalInput, TerminalInputHandler,
        TerminalKeyRoute,
    };
    use gpui::{px, size, AppContext as _, Bounds, InputHandler as _, Keystroke, TestAppContext};
    use runner_terminal::mappings::InputKind;

    #[test]
    fn automatic_uses_meta_only_for_us_and_abc_layouts() {
        for layout in ["US", "USInternational", "USInternational-PC", "ABC"] {
            let mut key = Keystroke::parse("alt-b").unwrap();
            key.key_char = Some("∫".into());
            assert_eq!(
                terminal_key_route(
                    false,
                    &key,
                    OptionAsMeta::Automatic
                        .for_layout(&format!("com.apple.keylayout.{layout}"), 0x20),
                ),
                TerminalKeyRoute::Raw,
                "{layout}",
            );
        }
        for layout in ["German", "Spanish", "SwissGerman", "ABC-QWERTZ", "unknown"] {
            assert!(
                !OptionAsMeta::Automatic.for_layout(&format!("com.apple.keylayout.{layout}"), 0x20)
            );
        }
    }

    #[test]
    fn german_option_characters_follow_the_mode_and_option_side() {
        for (mode, flags, expected) in [
            (OptionAsMeta::Automatic, 0x20, TerminalKeyRoute::Ime),
            (OptionAsMeta::Off, 0x20, TerminalKeyRoute::Ime),
            (OptionAsMeta::Both, 0x20, TerminalKeyRoute::Raw),
            (OptionAsMeta::Left, 0x20, TerminalKeyRoute::Raw),
            (OptionAsMeta::Left, 0x40, TerminalKeyRoute::Ime),
            (OptionAsMeta::Right, 0x20, TerminalKeyRoute::Ime),
            (OptionAsMeta::Right, 0x40, TerminalKeyRoute::Raw),
            (OptionAsMeta::Left, 0x60, TerminalKeyRoute::Raw),
            (OptionAsMeta::Right, 0x60, TerminalKeyRoute::Raw),
        ] {
            for (chord, text) in [
                ("alt-l", "@"),
                ("alt-5", "["),
                ("alt-6", "]"),
                ("alt-7", "|"),
                ("alt-/", "\\"),
                ("alt-n", "˜"),
            ] {
                let mut key = Keystroke::parse(chord).unwrap();
                key.key_char = Some(text.into());
                assert_eq!(
                    terminal_key_route(
                        false,
                        &key,
                        mode.for_layout("com.apple.keylayout.German", flags)
                    ),
                    expected,
                    "{mode:?} flags={flags:#x} {chord}",
                );
            }
        }
    }

    #[test]
    fn option_non_text_chords_remain_raw_in_every_mode() {
        for mode in OptionAsMeta::ALL {
            for (chord, text) in [
                ("alt-enter", Some("\n")),
                ("alt-backspace", None),
                ("alt-left", None),
                ("alt-right", None),
                ("alt-f1", None),
                ("ctrl-alt-l", Some("@")),
                ("alt-l", Some("\u{7f}")),
                ("alt-l", Some("@\n")),
                ("alt-l", Some("")),
            ] {
                let mut key = Keystroke::parse(chord).unwrap();
                key.key_char = text.map(str::to_owned);
                assert_eq!(
                    terminal_key_route(
                        false,
                        &key,
                        mode.for_layout("com.apple.keylayout.German", 0x40)
                    ),
                    TerminalKeyRoute::Raw,
                    "{mode:?} {chord} {text:?}",
                );
            }
        }
    }

    #[test]
    fn option_copy_never_reaches_the_terminal_while_option_is_meta() {
        for (chord, text, meta, swallowed) in [
            ("alt-c", "ç", true, true),
            ("alt-ç", "ç", true, true),
            ("cmd-alt-c", "ç", true, false),
            ("ctrl-alt-c", "ç", true, false),
            ("alt-v", "√", true, false),
            ("alt-c", "ç", false, false),
        ] {
            let mut key = Keystroke::parse(chord).unwrap();
            key.key_char = Some(text.into());
            assert_eq!(
                swallows_option_copy(&key, meta),
                swallowed,
                "{chord} meta={meta}"
            );
        }
    }

    #[test]
    fn option_space_types_a_plain_space() {
        assert_eq!(typed_text("\u{a0}"), " ");
        assert_eq!(typed_text("@"), "@");
        assert_eq!(typed_text("a\u{a0}b"), "a\u{a0}b");
    }

    #[test]
    fn macos_editing_keys_map_exact_chords_only() {
        for (chord, expected) in [
            (
                "cmd-left",
                MacOsEditingKey {
                    bytes: b"\x01",
                    kind: InputKind::Navigate,
                },
            ),
            (
                "cmd-right",
                MacOsEditingKey {
                    bytes: b"\x05",
                    kind: InputKind::Navigate,
                },
            ),
            (
                "cmd-backspace",
                MacOsEditingKey {
                    bytes: b"\x15",
                    kind: InputKind::Edit,
                },
            ),
        ] {
            let key = Keystroke::parse(chord).unwrap();
            assert_eq!(
                macos_editing_key(&key),
                cfg!(target_os = "macos").then_some(expected),
                "{chord}",
            );
        }
        for chord in [
            "shift-cmd-left",
            "alt-cmd-left",
            "ctrl-cmd-left",
            "fn-cmd-left",
            "shift-cmd-right",
            "shift-cmd-backspace",
            "cmd-delete",
            "cmd-a",
            "cmd-e",
            "cmd-u",
            "left",
            "ctrl-left",
        ] {
            assert_eq!(
                macos_editing_key(&Keystroke::parse(chord).unwrap()),
                None,
                "{chord}"
            );
        }
    }

    #[gpui::test]
    fn terminal_input_disables_apple_press_and_hold_and_only_observes_active_ime(
        cx: &mut TestAppContext,
    ) {
        use runner_core::protocol::terminal::{
            InputEvent, InputKind, TerminalAttachment, TerminalController, TerminalFrame,
            TerminalSnapshot, TerminalSubscription,
        };
        use runner_core::protocol::{
            ClientError, DaemonClient, EventSubscription, Request, Response, Transport,
        };
        use runner_terminal::terminal::TerminalMirror;
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct Stub {
            observations: Mutex<Vec<InputEvent>>,
            typed: Mutex<Vec<(InputEvent, Vec<u8>)>>,
        }
        struct Closed;
        impl TerminalSubscription for Closed {
            fn recv(&mut self) -> Result<TerminalFrame, ClientError> {
                Err(ClientError::msg("closed"))
            }
            fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
                Arc::new(|| {})
            }
        }
        impl Transport for Stub {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                match request {
                    Request::terminal_observe_input { input, .. } => {
                        let mut observations = self.observations.lock().unwrap();
                        observations.push(input);
                        if observations.len() == 1 {
                            return Err(ClientError::msg("first preedit refused"));
                        }
                        Ok(Response::terminal_observe_input(Ok(())))
                    }
                    Request::terminal_metadata { .. } => {
                        Ok(Response::terminal_metadata(Ok(Default::default())))
                    }
                    _ => Err(ClientError::msg("unexpected")),
                }
            }
            fn typed_input(
                &self,
                _: &str,
                input: InputEvent,
                bytes: &[u8],
            ) -> Result<(), ClientError> {
                self.typed.lock().unwrap().push((input, bytes.to_vec()));
                Ok(())
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                unreachable!()
            }
            fn attach(&self, _: &str) -> Result<TerminalAttachment, ClientError> {
                Ok(TerminalAttachment {
                    subscriber_id: 1,
                    snapshot: TerminalSnapshot {
                        graphics_owner: false,
                        remote_graphics: false,
                        seq: 0,
                        activity: None,
                        format: Default::default(),
                        unavailable: false,
                        cols: 10,
                        rows: 2,
                        cell_width: 0,
                        cell_height: 0,
                        title_stack: Vec::new(),
                        controller: TerminalController::Desktop,
                        bytes: Vec::new(),
                        stream: None,
                        unfinished_len: 0,
                        preceding_char: None,
                    },
                    frames: Box::new(Closed),
                })
            }
            fn input(&self, _: &str, _: &[u8]) -> Result<(), ClientError> {
                Ok(())
            }
        }

        let host = Arc::new(Stub::default());
        let terminal = TerminalMirror::attach(
            DaemonClient::new(host.clone()),
            "ime".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        let window = cx.add_window(|_, _| gpui::Empty);
        window
            .update(cx, |_, window, cx| {
                let input = cx.new(|_| TerminalInput::new(terminal));
                assert!(!input.read(cx).apple_press_and_hold_enabled());
                let mut handler = TerminalInputHandler::new(
                    Bounds::new(Default::default(), size(px(10.), px(10.))),
                    input.clone(),
                );
                assert!(!handler.apple_press_and_hold_enabled());
                assert!(handler.prefers_ime_for_printable_keys(window, cx));
                for text in ["a", "b", "文"] {
                    handler.replace_text_in_range(None, text, window, cx);
                }
                handler.unmark_text(window, cx);
                handler.replace_and_mark_text_in_range(None, "", None, window, cx);
                assert!(host.observations.lock().unwrap().is_empty());
                assert_eq!(
                    *host.typed.lock().unwrap(),
                    ["a", "b", "文"].map(|text| (
                        InputEvent::Key {
                            kind: InputKind::Content { text: text.into() }
                        },
                        text.as_bytes().to_vec(),
                    ))
                );
                handler.replace_and_mark_text_in_range(None, "n", None, window, cx);
                handler.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
                assert_eq!(handler.marked_text_range(window, cx), Some(0..2));
                handler.unmark_text(window, cx);
                assert_eq!(handler.marked_text_range(window, cx), None);
                handler.replace_and_mark_text_in_range(None, "x", None, window, cx);
                assert!(input.update(cx, |input, _| input.cancel_composition()));
                handler.replace_and_mark_text_in_range(None, "y", None, window, cx);
                handler.replace_and_mark_text_in_range(None, "", None, window, cx);
                assert_eq!(
                    *host.observations.lock().unwrap(),
                    [true, true, false, true, false, true, false]
                        .map(|composing| InputEvent::Composing { composing })
                );
                assert_eq!(host.typed.lock().unwrap()[3].1, b"ni");
            })
            .unwrap();
    }

    #[gpui::test]
    fn spurious_empty_preedit_preserves_scrollback_and_selection_while_real_ime_still_scrolls(
        cx: &mut TestAppContext,
    ) {
        use runner_core::protocol::terminal::{
            InputEvent, TerminalAttachment, TerminalController, TerminalFrame, TerminalSnapshot,
            TerminalSubscription,
        };
        use runner_core::protocol::{
            ClientError, DaemonClient, EventSubscription, Request, Response, Transport,
        };
        use runner_terminal::terminal::TerminalMirror;
        use runner_terminal::{Column, GridPoint, Line, SelectionKind, Side};
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct Stub {
            observations: Mutex<Vec<InputEvent>>,
            typed: Mutex<Vec<Vec<u8>>>,
        }
        struct Closed;
        impl TerminalSubscription for Closed {
            fn recv(&mut self) -> Result<TerminalFrame, ClientError> {
                Err(ClientError::msg("closed"))
            }
            fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
                Arc::new(|| {})
            }
        }
        impl Transport for Stub {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                match request {
                    Request::terminal_observe_input { input, .. } => {
                        self.observations.lock().unwrap().push(input);
                        Ok(Response::terminal_observe_input(Ok(())))
                    }
                    Request::terminal_metadata { .. } => {
                        Ok(Response::terminal_metadata(Ok(Default::default())))
                    }
                    _ => Err(ClientError::msg("unexpected")),
                }
            }
            fn typed_input(&self, _: &str, _: InputEvent, bytes: &[u8]) -> Result<(), ClientError> {
                self.typed.lock().unwrap().push(bytes.to_vec());
                Ok(())
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                unreachable!()
            }
            fn attach(&self, _: &str) -> Result<TerminalAttachment, ClientError> {
                Ok(TerminalAttachment {
                    subscriber_id: 1,
                    snapshot: TerminalSnapshot {
                        graphics_owner: false,
                        remote_graphics: false,
                        seq: 0,
                        activity: None,
                        format: Default::default(),
                        unavailable: false,
                        cols: 10,
                        rows: 2,
                        cell_width: 0,
                        cell_height: 0,
                        title_stack: Vec::new(),
                        controller: TerminalController::Desktop,
                        bytes: b"line1\r\nline2\r\nline3\r\nline4".to_vec(),
                        stream: None,
                        unfinished_len: 0,
                        preceding_char: None,
                    },
                    frames: Box::new(Closed),
                })
            }
            fn input(&self, _: &str, bytes: &[u8]) -> Result<(), ClientError> {
                self.typed.lock().unwrap().push(bytes.to_vec());
                Ok(())
            }
        }

        let host = Arc::new(Stub::default());
        let terminal = TerminalMirror::attach(
            DaemonClient::new(host.clone()),
            "ime-scrollback".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        let window = cx.add_window(|_, _| gpui::Empty);
        window
            .update(cx, |_, window, cx| {
                let input = cx.new(|_| TerminalInput::new(terminal.clone()));
                let mut handler = TerminalInputHandler::new(
                    Bounds::new(Default::default(), size(px(10.), px(10.))),
                    input.clone(),
                );

                terminal.scroll_local(2);
                assert_eq!(terminal.scroll_state().display_offset, 2);
                terminal.start_selection(
                    SelectionKind::Simple,
                    GridPoint::new(Line(-2), Column(0)),
                    Side::Left,
                );
                terminal.update_selection(GridPoint::new(Line(-2), Column(4)), Side::Right);
                assert_eq!(terminal.selection_text().as_deref(), Some("line1"));

                // Spurious empty preedit, empty commit, and empty unmark with no active composition
                // must keep the scrolled viewport and selection anchored and write no PTY bytes.
                handler.replace_and_mark_text_in_range(None, "", None, window, cx);
                assert_eq!(terminal.scroll_state().display_offset, 2);
                assert_eq!(terminal.selection_text().as_deref(), Some("line1"));
                assert_eq!(handler.marked_text_range(window, cx), None);
                assert!(host.observations.lock().unwrap().is_empty());
                assert!(host.typed.lock().unwrap().is_empty());

                handler.replace_text_in_range(None, "", window, cx);
                handler.unmark_text(window, cx);
                assert_eq!(terminal.scroll_state().display_offset, 2);
                assert_eq!(terminal.selection_text().as_deref(), Some("line1"));
                assert!(host.observations.lock().unwrap().is_empty());
                assert!(host.typed.lock().unwrap().is_empty());

                // Genuine composition start still scrolls back to the live prompt.
                handler.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
                assert_eq!(handler.marked_text_range(window, cx), Some(0..1));
                assert_eq!(terminal.scroll_state().display_offset, 0);
                assert!(host.typed.lock().unwrap().is_empty());

                // Composition update keeps preedit active at the bottom.
                handler.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
                assert_eq!(handler.marked_text_range(window, cx), Some(0..2));
                assert_eq!(terminal.scroll_state().display_offset, 0);

                // Cancelling an active composition clears preedit and preserves base scroll-to-bottom.
                terminal.scroll_local(2);
                assert_eq!(terminal.scroll_state().display_offset, 2);
                handler.replace_and_mark_text_in_range(None, "", None, window, cx);
                assert_eq!(handler.marked_text_range(window, cx), None);
                assert_eq!(terminal.scroll_state().display_offset, 0);
                assert!(host.typed.lock().unwrap().is_empty());

                // A follow-up empty preedit after composition is already inactive stays anchored.
                terminal.scroll_local(2);
                assert_eq!(terminal.scroll_state().display_offset, 2);
                handler.replace_and_mark_text_in_range(None, "", None, window, cx);
                assert_eq!(handler.marked_text_range(window, cx), None);
                assert_eq!(terminal.scroll_state().display_offset, 2);
                assert!(host.typed.lock().unwrap().is_empty());

                // Genuine composition followed by commit sends bytes and returns to the bottom.
                handler.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
                assert_eq!(terminal.scroll_state().display_offset, 0);
                handler.replace_text_in_range(None, "你", window, cx);
                assert_eq!(handler.marked_text_range(window, cx), None);
                assert_eq!(terminal.scroll_state().display_offset, 0);

                // Ordinary committed text from scrollback sends bytes and scrolls to bottom.
                terminal.scroll_local(2);
                assert_eq!(terminal.scroll_state().display_offset, 2);
                handler.replace_text_in_range(None, "a", window, cx);
                assert_eq!(terminal.scroll_state().display_offset, 0);

                assert_eq!(
                    *host.observations.lock().unwrap(),
                    [true, true, false, true, false]
                        .map(|composing| InputEvent::Composing { composing })
                );
                assert_eq!(
                    *host.typed.lock().unwrap(),
                    vec!["你".as_bytes().to_vec(), b"a".to_vec()]
                );
            })
            .unwrap();
    }

    #[test]
    fn windows_ime_cancel_requires_valid_focused_hwnd_and_always_releases_context() {
        use std::cell::RefCell;

        #[derive(Debug, PartialEq, Eq)]
        enum Event {
            GetContext(usize),
            NotifyCancel(usize),
            SyncImeCallback,
            ReleaseContext(usize, usize),
        }

        let run = |hwnd: usize,
                   focused_hwnd: usize,
                   himc: Option<usize>,
                   notify_result: bool,
                   trigger_sync_callback: bool,
                   panic_in_notify: bool| {
            let events = RefCell::new(Vec::new());
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                cancel_ime_for_focused_hwnd(
                    hwnd,
                    |h| h != 0,
                    || focused_hwnd,
                    |h| {
                        events.borrow_mut().push(Event::GetContext(h));
                        himc
                    },
                    |ctx| {
                        events.borrow_mut().push(Event::NotifyCancel(ctx));
                        if trigger_sync_callback {
                            events.borrow_mut().push(Event::SyncImeCallback);
                        }
                        if panic_in_notify {
                            panic!("simulated unwind during ImmNotifyIME");
                        }
                        notify_result
                    },
                    |h, ctx| {
                        events.borrow_mut().push(Event::ReleaseContext(h, ctx));
                    },
                )
            }));
            (result, events.into_inner())
        };

        // Focused valid HWND cancels native composition and releases HIMC after synchronous IME callbacks.
        let (result, events) = run(0x1001, 0x1001, Some(0x2002), true, true, false);
        assert!(result.unwrap());
        assert_eq!(
            events,
            vec![
                Event::GetContext(0x1001),
                Event::NotifyCancel(0x2002),
                Event::SyncImeCallback,
                Event::ReleaseContext(0x1001, 0x2002),
            ]
        );

        // Context is still released when ImmNotifyIME reports false.
        let (result, events) = run(0x1001, 0x1001, Some(0x2002), false, false, false);
        assert!(!result.unwrap());
        assert_eq!(
            events,
            vec![
                Event::GetContext(0x1001),
                Event::NotifyCancel(0x2002),
                Event::ReleaseContext(0x1001, 0x2002),
            ]
        );

        // RAII guard still releases HIMC if a synchronous callback unwinds.
        let (result, events) = run(0x1001, 0x1001, Some(0x2002), true, false, true);
        assert!(result.is_err());
        assert_eq!(
            events,
            vec![
                Event::GetContext(0x1001),
                Event::NotifyCancel(0x2002),
                Event::ReleaseContext(0x1001, 0x2002),
            ]
        );

        // Another window holding thread focus (GetFocus() != hwnd) never touches HIMC.
        let (result, events) = run(0x1001, 0x9999, Some(0x2002), true, false, false);
        assert!(!result.unwrap());
        assert!(events.is_empty());

        // Invalid/null HWND never matches null GetFocus() and never touches HIMC.
        let (result, events) = run(0, 0, Some(0x2002), true, false, false);
        assert!(!result.unwrap());
        assert!(events.is_empty());

        // Missing HIMC skips notify and release cleanly.
        let (result, events) = run(0x1001, 0x1001, None, true, false, false);
        assert!(!result.unwrap());
        assert_eq!(events, vec![Event::GetContext(0x1001)]);
    }

    #[cfg(windows)]
    #[test]
    fn win32_ime_cancel_safely_ignores_invalid_and_unfocused_hwnds() {
        use super::cancel_windows_ime_for_hwnd;
        use windows::Win32::Foundation::HWND;

        assert!(!cancel_windows_ime_for_hwnd(HWND(std::ptr::null_mut())));
        assert!(!cancel_windows_ime_for_hwnd(HWND(
            usize::MAX as *mut std::ffi::c_void
        )));
    }
}
