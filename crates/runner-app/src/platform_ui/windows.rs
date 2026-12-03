use std::sync::LazyLock;

use gpui::{div, prelude::FluentBuilder, px, Div, ParentElement, Styled, Window};

pub(crate) use super::desktop::*;

// Windows 10 draws the window's 1px frame border in the nonclient area, and the hidden
// titlebar leaves none along the top edge; Windows 11 draws the border over the whole window.
static WINDOWS_10: LazyLock<bool> = LazyLock::new(|| {
    use winreg::{enums::HKEY_LOCAL_MACHINE, RegKey};
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        .and_then(|key| key.get_value::<String, _>("CurrentBuildNumber"))
        .ok()
        .and_then(|build| build.parse::<u32>().ok())
        .is_some_and(|build| build < 22000)
});

// The native side borders blend with the desktop behind the window, not with the caption bar,
// so the line is an opaque gray sampled from them rather than a tint of the theme.
pub(super) fn top_frame_border(titlebar: Div, window: &Window) -> Div {
    titlebar.when(
        *WINDOWS_10 && !window.is_maximized() && !window.is_fullscreen(),
        |titlebar| {
            titlebar.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(1. / window.scale_factor()))
                    .bg(gpui::rgb(0x6c6c6d)),
            )
        },
    )
}
