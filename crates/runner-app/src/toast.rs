use std::time::Instant;

pub const DEFAULT_TOAST_DURATION_MS: u64 = 4_000;
pub const ERROR_TOAST_DURATION_MS: u64 = 6_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToastTone {
    #[default]
    Info,
    Success,
    Error,
    Restart,
    Warning,
}

impl ToastTone {
    pub fn icon(self) -> &'static str {
        match self {
            Self::Info => "info.svg",
            Self::Success => "circle-check.svg",
            Self::Error => "circle-x.svg",
            Self::Warning => "triangle-alert.svg",
            Self::Restart => "rotate-cw.svg",
        }
    }

    pub const fn default_duration_ms(self) -> u64 {
        match self {
            Self::Info | Self::Success | Self::Restart => DEFAULT_TOAST_DURATION_MS,
            Self::Error | Self::Warning => ERROR_TOAST_DURATION_MS,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastOwner {
    RemoteAction {
        computer_id: String,
        action_key: String,
    },
    RemoteInput {
        computer_id: String,
        session_id: String,
    },
    RemoteControl {
        computer_id: String,
        session_id: String,
    },
    RemoteUploadProgress {
        computer_id: String,
        session_id: String,
        batch_id: u64,
    },
    RemoteUploadWait {
        computer_id: String,
        session_id: String,
        batch_id: u64,
    },
    MissionAction {
        computer_id: Option<String>,
        mission_id: String,
    },
    MissionShell {
        computer_id: String,
        mission_id: String,
        session_id: String,
    },
}

impl ToastOwner {
    pub fn is_remote(&self) -> bool {
        matches!(
            self,
            Self::RemoteAction { .. }
                | Self::RemoteInput { .. }
                | Self::RemoteControl { .. }
                | Self::RemoteUploadProgress { .. }
                | Self::RemoteUploadWait { .. }
                | Self::MissionAction {
                    computer_id: Some(_),
                    ..
                }
                | Self::MissionShell { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastActionKind {
    OpenRemote,
    RetryRemoteShell {
        computer_id: String,
        session_id: String,
        tab_id: String,
    },
    RetryMissionShell {
        computer_id: String,
        mission_id: String,
        session_id: String,
    },
    RetryRemoteControl {
        computer_id: String,
        session_id: String,
    },
    RevealFile {
        path: std::path::PathBuf,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastAction {
    pub label: String,
    source: runner_app::i18n::Text,
    pub kind: ToastActionKind,
}

impl ToastAction {
    pub fn new(label: impl Into<runner_app::i18n::Text>, kind: ToastActionKind) -> Self {
        let source = label.into();
        Self {
            label: source.resolve().to_string(),
            source,
            kind,
        }
    }

    pub fn open_remote() -> Self {
        Self::new(
            runner_app::i18n::message("remote.open_remote"),
            ToastActionKind::OpenRemote,
        )
    }

    pub fn retry_remote_shell(computer_id: String, session_id: String, tab_id: String) -> Self {
        Self::new(
            runner_app::i18n::message("ui.retry"),
            ToastActionKind::RetryRemoteShell {
                computer_id,
                session_id,
                tab_id,
            },
        )
    }

    pub fn retry_mission_shell(
        computer_id: String,
        mission_id: String,
        session_id: String,
    ) -> Self {
        Self::new(
            runner_app::i18n::message("ui.retry"),
            ToastActionKind::RetryMissionShell {
                computer_id,
                mission_id,
                session_id,
            },
        )
    }

    pub fn retry_remote_control(computer_id: String, session_id: String) -> Self {
        Self::new(
            runner_app::i18n::message("ui.retry"),
            ToastActionKind::RetryRemoteControl {
                computer_id,
                session_id,
            },
        )
    }

    pub fn reveal_file(path: std::path::PathBuf) -> Self {
        let key = if cfg!(target_os = "macos") {
            "ui.reveal_in_finder"
        } else if cfg!(windows) {
            "ui.show_in_explorer"
        } else {
            "ui.open_containing_folder"
        };
        Self::new(
            runner_app::i18n::message(key),
            ToastActionKind::RevealFile { path },
        )
    }

    pub fn relocalize(&mut self) {
        self.label = self.source.resolve().to_string();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub id: u64,
    pub message: String,
    source: runner_app::i18n::Text,
    pub tone: ToastTone,
    pub duration_ms: Option<u64>,
    pub single_line: bool,
    pub icon: Option<&'static str>,
    pub action: Option<ToastAction>,
    pub owner: Option<ToastOwner>,
}

#[derive(Debug, Default)]
pub struct ToastHost {
    active: Option<Toast>,
    next_id: u64,
    timer_generation: u64,
    hovered: bool,
    remaining_ms: Option<u64>,
    timer_started_at: Option<Instant>,
}

impl ToastHost {
    pub fn active(&self) -> Option<&Toast> {
        self.active.as_ref()
    }

    #[cfg(test)]
    pub fn is_hovered(&self) -> bool {
        self.hovered
    }

    #[cfg(test)]
    pub fn remaining_ms(&self) -> Option<u64> {
        self.remaining_ms
    }

    #[cfg(test)]
    pub fn show(&mut self, message: impl Into<runner_app::i18n::Text>, tone: ToastTone) -> u64 {
        self.replace(message, tone, Some(tone.default_duration_ms()), None, None)
            .0
    }

    #[cfg(test)]
    pub fn show_with_action(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        tone: ToastTone,
        action: ToastAction,
    ) -> u64 {
        self.replace(
            message,
            tone,
            Some(tone.default_duration_ms().max(ERROR_TOAST_DURATION_MS)),
            Some(action),
            None,
        )
        .0
    }

    #[cfg(test)]
    pub fn show_with_duration(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        tone: ToastTone,
        duration_ms: Option<u64>,
    ) -> u64 {
        self.replace(message, tone, duration_ms, None, None).0
    }

    pub fn replace(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        tone: ToastTone,
        duration_ms: Option<u64>,
        action: Option<ToastAction>,
        owner: Option<ToastOwner>,
    ) -> (u64, Option<Toast>) {
        let source = message.into();
        self.next_id += 1;
        self.timer_generation += 1;
        let id = self.next_id;
        self.hovered = false;
        self.remaining_ms = duration_ms;
        self.timer_started_at = None;
        let replaced = self.active.replace(Toast {
            id,
            message: source.resolve().to_string(),
            source,
            tone,
            duration_ms,
            single_line: false,
            icon: None,
            action,
            owner,
        });
        (id, replaced)
    }

    pub fn arm_timer(&mut self, now: Instant) -> Option<(u64, u64, u64)> {
        if self.hovered {
            return None;
        }
        let toast = self.active.as_ref()?;
        let delay_ms = self.remaining_ms?;
        self.timer_generation += 1;
        self.timer_started_at = Some(now);
        Some((toast.id, self.timer_generation, delay_ms))
    }

    pub fn pause(&mut self, now: Instant) -> bool {
        if self.active.is_none() || self.hovered {
            return false;
        }
        self.hovered = true;
        self.timer_generation += 1;
        if let (Some(remaining), Some(started)) = (self.remaining_ms, self.timer_started_at.take())
        {
            let elapsed = now.saturating_duration_since(started).as_millis() as u64;
            self.remaining_ms = Some(remaining.saturating_sub(elapsed).max(1));
        }
        true
    }

    pub fn resume(&mut self, now: Instant) -> Option<(u64, u64, u64)> {
        if self.active.is_none() || !self.hovered {
            return None;
        }
        self.hovered = false;
        self.arm_timer(now)
    }

    pub fn relocalize(&mut self) {
        if let Some(toast) = &mut self.active {
            toast.message = toast.source.resolve().to_string();
            if let Some(action) = &mut toast.action {
                action.relocalize();
            }
        }
    }

    pub fn make_single_line(&mut self) {
        if let Some(toast) = &mut self.active {
            toast.single_line = true;
        }
    }

    pub fn set_icon(&mut self, icon: &'static str) {
        if let Some(toast) = &mut self.active {
            toast.icon = Some(icon);
        }
    }

    pub fn pin_lock_warning(&mut self) {
        if let Some(toast) = &mut self.active {
            toast.icon = Some("lock.svg");
            toast.duration_ms = None;
            self.remaining_ms = None;
            self.timer_started_at = None;
            self.timer_generation += 1;
        }
    }

    pub fn dismiss(&mut self) -> Option<Toast> {
        self.hovered = false;
        self.remaining_ms = None;
        self.timer_started_at = None;
        self.timer_generation += 1;
        self.active.take()
    }

    #[cfg(test)]
    pub fn expire(&mut self, id: u64) -> bool {
        if self.active.as_ref().is_some_and(|toast| toast.id == id) && !self.hovered {
            self.dismiss();
            true
        } else {
            false
        }
    }

    pub fn expire_generation(&mut self, id: u64, generation: u64) -> Option<Toast> {
        if self.active.as_ref().is_some_and(|toast| toast.id == id)
            && self.timer_generation == generation
            && !self.hovered
        {
            self.dismiss()
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn info_success_restart_use_4s_and_error_warning_use_6s() {
        let mut host = ToastHost::default();
        for tone in [ToastTone::Info, ToastTone::Success, ToastTone::Restart] {
            host.show("Notice", tone);
            let toast = host.active().unwrap();
            assert_eq!(
                toast.duration_ms,
                Some(DEFAULT_TOAST_DURATION_MS),
                "{tone:?}"
            );
            assert_eq!(DEFAULT_TOAST_DURATION_MS, 4_000);
        }
        for tone in [ToastTone::Error, ToastTone::Warning] {
            host.show("Problem", tone);
            let toast = host.active().unwrap();
            assert_eq!(toast.duration_ms, Some(ERROR_TOAST_DURATION_MS), "{tone:?}");
            assert_eq!(ERROR_TOAST_DURATION_MS, 6_000);
        }
    }

    #[test]
    fn a_new_toast_replaces_the_current_one() {
        let mut host = ToastHost::default();
        let stale = host.show("First", ToastTone::Info);
        let current = host.show_with_duration("Second", ToastTone::Error, None);
        assert_ne!(stale, current);
        assert_eq!(host.active().unwrap().message, "Second");
        assert!(!host.expire(stale));
        assert_eq!(host.active().unwrap().id, current);
    }

    #[test]
    fn toast_can_expire_or_be_dismissed() {
        let mut host = ToastHost::default();
        let id = host.show("Info", ToastTone::Info);
        assert!(host.expire(id));
        assert!(host.active().is_none());

        host.show_with_duration("Persistent", ToastTone::Error, None);
        host.dismiss();
        assert!(host.active().is_none());
    }

    #[test]
    fn hover_pause_invalidates_stale_timers_and_resumes_remaining_time() {
        let mut host = ToastHost::default();
        let start = Instant::now();
        let id = host.show("Failure", ToastTone::Error);
        let (armed_id, gen1, delay1) = host.arm_timer(start).unwrap();
        assert_eq!((armed_id, delay1), (id, 6_000));

        assert!(host.pause(start + Duration::from_millis(2_500)));
        assert!(host.is_hovered());
        assert_eq!(host.remaining_ms(), Some(3_500));
        // Stale timer generation cannot expire while hovered or after resume.
        assert!(host.expire_generation(id, gen1).is_none());
        assert!(!host.expire(id));
        assert!(host.active().is_some());

        let (resumed_id, gen2, delay2) = host.resume(start + Duration::from_secs(10)).unwrap();
        assert_eq!(resumed_id, id);
        assert_ne!(gen2, gen1);
        assert_eq!(delay2, 3_500);
        assert!(host.expire_generation(id, gen1).is_none());
        assert!(host.expire_generation(id, gen2).is_some());
        assert!(host.active().is_none());
    }

    #[test]
    fn pin_lock_warning_is_persistent_and_remote_pairing_carries_6s_action() {
        let mut host = ToastHost::default();
        host.show("PIN locked", ToastTone::Warning);
        host.pin_lock_warning();
        let toast = host.active().unwrap();
        assert_eq!(toast.icon, Some("lock.svg"));
        assert_eq!(toast.duration_ms, None);
        assert!(host.arm_timer(Instant::now()).is_none());

        host.show_with_action("Paired", ToastTone::Success, ToastAction::open_remote());
        host.set_icon("monitor.svg");
        let toast = host.active().unwrap();
        assert_eq!(toast.icon, Some("monitor.svg"));
        assert_eq!(toast.duration_ms, Some(ERROR_TOAST_DURATION_MS));
        assert_eq!(toast.action, Some(ToastAction::open_remote()));
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    #[test]
    fn restart_icon_preserves_other_tones() {
        let mut host = ToastHost::default();
        let message = runner_app::lifecycle::restart_message(3, "0.13.1").unwrap();
        host.show(message, ToastTone::Restart);
        let toast = host.active().unwrap();
        assert_eq!(toast.tone.icon(), "rotate-cw.svg");
        assert_eq!(toast.message, "Restarted 3 sessions in Runner 0.13.1");
        assert_eq!(ToastTone::Info.icon(), "info.svg");
        assert_eq!(ToastTone::Success.icon(), "circle-check.svg");
        assert_eq!(ToastTone::Error.icon(), "circle-x.svg");
    }
}

#[cfg(all(test, debug_assertions))]
mod localization_tests {
    use super::*;
    use runner_app::i18n::{testing::with_locale, Locale};

    #[test]
    fn existing_toast_relocalizes_while_literal_backend_text_is_preserved() {
        with_locale(Locale::English, || {
            let mut host = ToastHost::default();
            let id = host.show(
                runner_app::lifecycle::restart_message(2, "0.16.3").unwrap(),
                ToastTone::Restart,
            );
            with_locale(Locale::SimplifiedChinese, || {
                host.relocalize();
                assert_eq!(
                    host.active().unwrap().message,
                    "已在 Runner 0.16.3 中重启 2 个会话"
                );
                assert_eq!(host.active().unwrap().id, id);
                host.show("backend {count} 用户", ToastTone::Error);
                host.relocalize();
                assert_eq!(host.active().unwrap().message, "backend {count} 用户");
            });
        });
    }
}
