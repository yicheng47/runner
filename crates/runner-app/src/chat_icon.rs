use gpui::prelude::*;
use gpui::{div, img, rems, svg, AbsoluteLength, AnyElement, DefiniteLength, Hsla, SharedString};
use runner_core::protocol::model::Runtime;
use runner_core::protocol::session::DirectSessionEntry;

use crate::assets::color_mark_source;
use crate::theme;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ChatIcon {
    Asset {
        path: &'static str,
        tint: Option<Hsla>,
    },
    RoleAvatar(SharedString),
}

/// Extract the avatar seed for a direct chat backed by an existing role.
/// Plain chats (`role_id: None`) and orphaned chats whose role is gone
/// (`handle: None` or blank) return `None` so callers fall back to the runtime icon.
pub(crate) fn role_avatar_seed_for_session<'a>(
    role_id: Option<&str>,
    handle: Option<&'a str>,
) -> Option<&'a str> {
    role_id.filter(|id| !id.trim().is_empty())?;
    handle.map(str::trim).filter(|handle| !handle.is_empty())
}

impl ChatIcon {
    #[cfg(test)]
    pub fn asset_path(&self) -> &'static str {
        match self {
            Self::Asset { path, .. } => path,
            Self::RoleAvatar(_) => "",
        }
    }

    #[cfg(test)]
    pub fn role_avatar_seed(&self) -> Option<&str> {
        match self {
            Self::RoleAvatar(seed) => Some(seed.as_ref()),
            Self::Asset { .. } => None,
        }
    }

    pub fn generic(path: &'static str) -> Self {
        Self::Asset { path, tint: None }
    }

    /// The app's own marks — mission, split, terminal — share the accent and
    /// so follow the same live-or-dim rule as a provider's mark.
    fn accented(path: &'static str) -> Self {
        Self::Asset {
            path,
            tint: Some(theme::accent()),
        }
    }

    pub fn mission() -> Self {
        Self::accented("flag.svg")
    }

    pub fn split() -> Self {
        Self::accented("columns-2.svg")
    }

    pub fn for_role_avatar(seed: impl Into<SharedString>) -> Self {
        Self::RoleAvatar(seed.into())
    }

    pub fn for_runtime(runtime: &str) -> Self {
        let Some(runtime) = Runtime::parse(runtime) else {
            return Self::generic("message-square.svg");
        };
        let ui = crate::runtime_ui::runtime_ui(runtime);
        Self::Asset {
            path: ui.icon,
            tint: Some(ui.tint),
        }
    }

    pub fn for_chat(runtime: &str, role_id: Option<&str>, handle: Option<&str>) -> Self {
        match role_avatar_seed_for_session(role_id, handle) {
            Some(seed) => Self::for_role_avatar(seed.to_owned()),
            None => Self::for_runtime(runtime),
        }
    }

    pub fn for_direct_session(entry: &DirectSessionEntry) -> Self {
        Self::for_chat(
            &entry.agent_runtime,
            entry.role_id.as_deref(),
            entry.handle.as_deref(),
        )
    }

    pub fn for_remote_session(runtime: &str, role_handle: Option<&str>) -> Self {
        match role_handle
            .map(str::trim)
            .filter(|handle| !handle.is_empty())
        {
            Some(handle) => Self::for_role_avatar(handle.to_owned()),
            None => Self::for_runtime(runtime),
        }
    }

    pub fn color(&self, fallback: Hsla, live: bool) -> Hsla {
        match self {
            Self::Asset { tint: None, .. } | Self::RoleAvatar(_) => fallback,
            Self::Asset {
                tint: Some(tint), ..
            } if live => *tint,
            Self::Asset { tint: Some(_), .. } => theme::with_alpha(theme::text(), 0.45),
        }
    }

    pub fn render(&self, size: impl Into<DefiniteLength>, color: Hsla, live: bool) -> AnyElement {
        let size = size.into();
        match self {
            Self::RoleAvatar(seed) => {
                let size_px = match size {
                    DefiniteLength::Absolute(AbsoluteLength::Rems(rems)) => rems.0 * 16.,
                    DefiniteLength::Absolute(AbsoluteLength::Pixels(px)) => f32::from(px),
                    DefiniteLength::Fraction(_) => 12.,
                };
                div()
                    .when(cfg!(test), |el| {
                        let seed = seed.clone();
                        el.debug_selector(move || format!("CHAT_ROLE_AVATAR:{seed}"))
                    })
                    .flex_none()
                    .when(!live, |el| el.opacity(0.45))
                    .child(crate::ui::RoleAvatar::new(seed.clone(), size_px))
                    .into_any_element()
            }
            Self::Asset { path, .. } => {
                if matches!(
                    *path,
                    "antigravity-icon.png" | "opencode-icon.png" | "pi.svg"
                ) {
                    img(color_mark_source(path))
                        .size(size)
                        .flex_none()
                        .opacity(if live { 1. } else { 0.45 })
                        .into_any_element()
                } else {
                    svg()
                        .path(*path)
                        .size(size)
                        .flex_none()
                        .text_color(color)
                        .into_any_element()
                }
            }
        }
    }
}

/// A provider's mark: bare at text size, on a raised tile from a card row up.
pub(crate) fn runtime_mark(runtime: &str, size: f32) -> AnyElement {
    let icon = ChatIcon::for_runtime(runtime);
    let color = icon.color(theme::muted(), true);
    if size < 24. {
        return icon.render(rems(size / 16.), color, true);
    }
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(rems(size / 16.))
        .rounded(rems((size * 0.2).round() / 16.))
        .bg(theme::raised())
        .child(icon.render(rems(size / 2. / 16.), color, true))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_and_mission_marks_keep_their_tint_only_while_live() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for variant in [
            theme::ThemeVariant::Carbon,
            theme::ThemeVariant::RunnerLight,
        ] {
            theme::set_active_variant(variant);
            for (runtime, path, tint) in [
                ("claude-code", "claude.svg", gpui::rgb(0xd97757).into()),
                ("codex", "openai.svg", theme::text()),
                ("trae", "trae.svg", gpui::rgb(0x32f08c).into()),
                ("copilot", "copilot.svg", gpui::rgb(0x8534f3).into()),
                ("pi", "pi.svg", theme::text()),
                ("cursor", "cursor.svg", theme::text()),
                ("grok", "grok.svg", theme::text()),
                ("opencode", "opencode-icon.png", theme::text()),
                ("antigravity", "antigravity-icon.png", theme::text()),
            ] {
                let icon = ChatIcon::for_runtime(runtime);
                assert_eq!(icon.asset_path(), path);
                for fallback in [theme::accent(), theme::muted(), theme::faint()] {
                    assert_eq!(icon.color(fallback, true), tint);
                    assert_eq!(
                        icon.color(fallback, false),
                        theme::with_alpha(theme::text(), 0.45)
                    );
                }
            }

            for (icon, path) in [
                (ChatIcon::mission(), "flag.svg"),
                (ChatIcon::split(), "columns-2.svg"),
                (ChatIcon::for_runtime("shell"), "square-terminal.svg"),
            ] {
                assert_eq!(icon.asset_path(), path);
                for fallback in [theme::text(), theme::muted(), theme::faint()] {
                    assert_eq!(icon.color(fallback, true), theme::accent());
                    assert_eq!(
                        icon.color(fallback, false),
                        theme::with_alpha(theme::text(), 0.45)
                    );
                }
            }
        }
    }

    #[test]
    fn unknown_runtimes_preserve_the_surface_color() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for (runtime, path) in [
            ("unknown", "message-square.svg"),
            ("", "message-square.svg"),
        ] {
            let icon = ChatIcon::for_runtime(runtime);
            assert_eq!(icon.asset_path(), path);
            assert_eq!(icon.color(theme::accent(), true), theme::accent());
            assert_eq!(icon.color(theme::muted(), false), theme::muted());
        }
    }

    #[test]
    fn role_chats_use_role_avatar_and_missing_or_plain_chats_fall_back_to_runtime() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let role_chat = ChatIcon::for_chat("codex", Some("role-1"), Some("architect"));
        assert_eq!(role_chat.role_avatar_seed(), Some("architect"));

        // Plain chat keeps runtime mark even if a test fixture carries a handle.
        let plain = ChatIcon::for_chat("claude-code", None, Some("architect"));
        assert_eq!(plain.role_avatar_seed(), None);
        assert_eq!(plain.asset_path(), "claude.svg");

        // Deleted/missing role (role_id set, handle missing or blank) falls back to runtime.
        let deleted_role = ChatIcon::for_chat("codex", Some("role-deleted"), None);
        assert_eq!(deleted_role.role_avatar_seed(), None);
        assert_eq!(deleted_role.asset_path(), "openai.svg");

        let blank_handle = ChatIcon::for_chat("codex", Some("role-1"), Some("   "));
        assert_eq!(blank_handle.role_avatar_seed(), None);
        assert_eq!(blank_handle.asset_path(), "openai.svg");

        let blank_role_id = ChatIcon::for_chat("codex", Some("  "), Some("architect"));
        assert_eq!(blank_role_id.role_avatar_seed(), None);
        assert_eq!(blank_role_id.asset_path(), "openai.svg");
    }
}
