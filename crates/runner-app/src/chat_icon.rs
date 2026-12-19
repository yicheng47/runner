use gpui::prelude::*;
use gpui::{div, img, rems, svg, AbsoluteLength, AnyElement, DefiniteLength, Hsla, SharedString};
use runner_core::companion::{Session as RemoteSession, SessionKind as RemoteSessionKind};
use runner_core::protocol::model::Runtime;
use runner_core::protocol::session::DirectSessionEntry;

use crate::assets::color_mark_source;
use crate::theme;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ChatIdentity {
    pub(crate) runtime: String,
    pub(crate) role_handle: Option<String>,
}

impl ChatIdentity {
    pub(crate) fn direct(entry: &DirectSessionEntry) -> Self {
        let role_handle = entry
            .role_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .and(entry.handle.as_deref())
            .map(str::trim)
            .filter(|handle| !handle.is_empty())
            .map(str::to_owned);
        Self {
            runtime: entry.agent_runtime.clone(),
            role_handle,
        }
    }

    pub(crate) fn remote(session: &RemoteSession) -> Self {
        let runtime = if session.kind == RemoteSessionKind::Shell {
            "shell".to_owned()
        } else {
            session.runtime.clone().unwrap_or_default()
        };
        let role_handle = (session.kind != RemoteSessionKind::Agent)
            .then_some(session.role_handle.as_deref())
            .flatten()
            .map(str::trim)
            .filter(|handle| !handle.is_empty())
            .map(str::to_owned);
        Self {
            runtime,
            role_handle,
        }
    }

    pub(crate) fn icon(&self) -> ChatIcon {
        match self.role_handle.as_deref() {
            Some(handle) => ChatIcon::for_role_avatar(handle.to_owned()),
            None => ChatIcon::for_runtime(&self.runtime),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ChatIcon {
    Asset {
        path: &'static str,
        tint: Option<Hsla>,
    },
    RoleAvatar(SharedString),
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
                ("omp", "omp.svg", theme::text()),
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

    fn direct_entry(
        runtime: &str,
        role_id: Option<&str>,
        handle: Option<&str>,
    ) -> DirectSessionEntry {
        DirectSessionEntry {
            claude_account: None,
            session_id: "s1".into(),
            project_id: None,
            role_id: role_id.map(str::to_owned),
            handle: handle.map(str::to_owned),
            agent_runtime: runtime.into(),
            agent_command: runtime.into(),
            agent_model: None,
            agent_effort: None,
            display_name: "Chat".into(),
            status: runner_core::protocol::model::SessionStatus::Running,
            title: None,
            live_title: None,
            cwd: None,
            execution_target: Default::default(),
            started_at: None,
            stopped_at: None,
            resumable: false,
            native_fork: false,
            forkable: false,
            agent_session_key: None,
            pinned: false,
            archived_at: None,
        }
    }

    fn remote_session(
        kind: &str,
        runtime: Option<&str>,
        role_handle: Option<&str>,
    ) -> RemoteSession {
        let mut value = serde_json::json!({
            "kind": kind,
            "title": "Chat",
            "status": "idle",
            "unread": false,
        });
        if let Some(runtime) = runtime {
            value["runtime"] = serde_json::json!(runtime);
        }
        if let Some(role_handle) = role_handle {
            value["roleHandle"] = serde_json::json!(role_handle);
        }
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn chat_identity_direct_normalizes_role_plain_orphaned_and_blank_entries() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();

        let role =
            ChatIdentity::direct(&direct_entry("codex", Some("role-1"), Some(" architect ")));
        assert_eq!(
            role,
            ChatIdentity {
                runtime: "codex".into(),
                role_handle: Some("architect".into()),
            }
        );
        assert_eq!(role.icon().role_avatar_seed(), Some("architect"));

        // Plain chat keeps runtime mark even if a test fixture carries a handle.
        let plain = ChatIdentity::direct(&direct_entry("claude-code", None, Some("architect")));
        assert_eq!(
            plain,
            ChatIdentity {
                runtime: "claude-code".into(),
                role_handle: None,
            }
        );
        assert_eq!(plain.icon().role_avatar_seed(), None);
        assert_eq!(plain.icon().asset_path(), "claude.svg");

        // Deleted/missing role (role_id set, handle missing or blank) falls back to runtime.
        let orphaned = ChatIdentity::direct(&direct_entry("codex", Some("role-deleted"), None));
        assert_eq!(orphaned.role_handle, None);
        assert_eq!(orphaned.icon().role_avatar_seed(), None);
        assert_eq!(orphaned.icon().asset_path(), "openai.svg");

        let blank_handle =
            ChatIdentity::direct(&direct_entry("codex", Some("role-1"), Some("   ")));
        assert_eq!(blank_handle.role_handle, None);
        assert_eq!(blank_handle.icon().role_avatar_seed(), None);
        assert_eq!(blank_handle.icon().asset_path(), "openai.svg");

        let blank_role_id =
            ChatIdentity::direct(&direct_entry("codex", Some("  "), Some("architect")));
        assert_eq!(blank_role_id.role_handle, None);
        assert_eq!(blank_role_id.icon().role_avatar_seed(), None);
        assert_eq!(blank_role_id.icon().asset_path(), "openai.svg");
    }

    #[test]
    fn chat_identity_remote_preserves_agent_shell_older_host_and_trimming_rules() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();

        let role_chat = ChatIdentity::remote(&remote_session(
            "chat",
            Some("claude-code"),
            Some(" architect "),
        ));
        assert_eq!(
            role_chat,
            ChatIdentity {
                runtime: "claude-code".into(),
                role_handle: Some("architect".into()),
            }
        );
        assert_eq!(role_chat.icon().role_avatar_seed(), Some("architect"));

        let blank_handle =
            ChatIdentity::remote(&remote_session("chat", Some("codex"), Some("   ")));
        assert_eq!(blank_handle.role_handle, None);
        assert_eq!(blank_handle.icon().asset_path(), "openai.svg");

        // Older host with no roleHandle field.
        let older_host = ChatIdentity::remote(&remote_session("chat", Some("codex"), None));
        assert_eq!(
            older_host,
            ChatIdentity {
                runtime: "codex".into(),
                role_handle: None,
            }
        );
        assert_eq!(older_host.icon().asset_path(), "openai.svg");

        // Mission Agent sessions never take a chat role avatar.
        let agent =
            ChatIdentity::remote(&remote_session("agent", Some("codex"), Some("architect")));
        assert_eq!(
            agent,
            ChatIdentity {
                runtime: "codex".into(),
                role_handle: None,
            }
        );
        assert_eq!(agent.icon().asset_path(), "openai.svg");

        // Shell kind forces runtime "shell" and still allows a legacy role-backed shell handle.
        let plain_shell = ChatIdentity::remote(&remote_session("shell", None, None));
        assert_eq!(
            plain_shell,
            ChatIdentity {
                runtime: "shell".into(),
                role_handle: None,
            }
        );
        assert_eq!(plain_shell.icon().asset_path(), "square-terminal.svg");

        let role_shell =
            ChatIdentity::remote(&remote_session("shell", Some("codex"), Some(" shell-ops ")));
        assert_eq!(
            role_shell,
            ChatIdentity {
                runtime: "shell".into(),
                role_handle: Some("shell-ops".into()),
            }
        );
        assert_eq!(role_shell.icon().role_avatar_seed(), Some("shell-ops"));

        // Missing runtime on a non-shell chat falls back to generic mark.
        let missing_runtime = ChatIdentity::remote(&remote_session("chat", None, None));
        assert_eq!(missing_runtime.runtime, "");
        assert_eq!(missing_runtime.icon().asset_path(), "message-square.svg");
    }

    #[test]
    fn chat_identity_icon_maps_role_handle_or_runtime() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();

        let with_role = ChatIdentity {
            runtime: "codex".into(),
            role_handle: Some("reviewer".into()),
        };
        assert_eq!(with_role.icon(), ChatIcon::for_role_avatar("reviewer"));

        for (runtime, path) in [
            ("codex", "openai.svg"),
            ("claude-code", "claude.svg"),
            ("shell", "square-terminal.svg"),
            ("unknown", "message-square.svg"),
            ("", "message-square.svg"),
        ] {
            let plain = ChatIdentity {
                runtime: runtime.into(),
                role_handle: None,
            };
            assert_eq!(plain.icon().role_avatar_seed(), None);
            assert_eq!(plain.icon().asset_path(), path);
        }
    }
}
