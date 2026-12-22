use std::collections::{BTreeMap, BTreeSet};

use futures::future::Shared;
use futures::{FutureExt, StreamExt};

use gpui::{App, AppContext, Context, Entity, Global, Subscription, SystemNotification, Task};
use runner_app::ui::agent_status::{StatusKind, StatusPresentation};
use runner_core::protocol::mission::MissionActivityState;
use runner_core::protocol::model::Event;
use runner_core::protocol::status::{AgentStatus, Lifecycle, WaitReason};
use runner_core::{Runtime, SignalKind};

use crate::surfaces::mission_workspace::MissionTab;

use crate::app_settings::NotificationSettings;
use crate::app_store::{AppStore, StoreRevisions};
use crate::{global_app_store, AppRoute, NativeRoot};

mod permission;
#[cfg(not(target_os = "linux"))]
pub(crate) use permission::settings_url;
pub(crate) use permission::Permission;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    Input(WaitReason),
    Error(Option<i32>),
    Failed,
    Finished,
    Question,
    MissionIdle,
}

impl Reason {
    fn label(self) -> String {
        let kind = match self {
            Self::Input(WaitReason::Approval) => StatusKind::Approval,
            Self::Input(WaitReason::Answer) => StatusKind::Answer,
            Self::Input(WaitReason::Unknown) => StatusKind::NeedsYou,
            Self::Error(code) => {
                return code.map_or_else(
                    || crate::i18n::text("ui.error").into(),
                    |code| {
                        crate::i18n::tf("format.error_exit_code", &[("code", (code).to_string())])
                    },
                )
            }
            Self::Failed => StatusKind::ResponseFailed,
            Self::Finished => return crate::i18n::text("ui.finished").into(),
            Self::Question => return crate::i18n::text("ui.asked_you").into(),
            Self::MissionIdle => return crate::i18n::text("ui.every_crew_member_is_idle").into(),
        };
        StatusPresentation {
            message: None,
            program_status: false,
            background_tasks: 0,
            interrupted_since: None,
            kind,
            estimated: false,
            exit_code: None,
            outcome: None,
            waiting_since: None,
            detail: None,
        }
        .label()
        .into()
    }

    fn enabled(self, settings: &NotificationSettings, mission: bool) -> bool {
        match (mission, self) {
            (_, Self::MissionIdle) => settings.missions.idle,
            (_, Self::Question) => settings.missions.question,
            (false, Self::Input(_)) => settings.chats.input,
            (false, Self::Finished) => settings.chats.finished,
            (false, Self::Error(_) | Self::Failed) => settings.chats.failed,
            (true, Self::Input(_)) => settings.missions.input,
            (true, Self::Finished) => false,
            (true, Self::Error(_) | Self::Failed) => settings.missions.failed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Chat(String),
    Slot { mission: String, session: String },
    Question { mission: String },
    MissionIdle { mission: String },
}

#[derive(Clone)]
struct Posted {
    target: Target,
    reason: Reason,
}

#[derive(Default)]
struct Visible {
    app_active: bool,
    chats: Vec<String>,
    mission: Option<(String, MissionTab)>,
}

fn target_visible(target: &Target, visible: &Visible) -> bool {
    match target {
        Target::Chat(id) => visible.chats.contains(id),
        Target::Slot { mission, session } => visible
            .mission
            .as_ref()
            .is_some_and(|(id, tab)| id == mission && tab == &MissionTab::Session(session.clone())),
        Target::MissionIdle { mission } => visible
            .mission
            .as_ref()
            .is_some_and(|(id, _)| id == mission),
        Target::Question { mission } => visible
            .mission
            .as_ref()
            .is_some_and(|(id, tab)| id == mission && tab == &MissionTab::Feed),
    }
}

fn detect_status_triggers(
    previous: Option<&BTreeMap<String, AgentStatus>>,
    next: &BTreeMap<String, AgentStatus>,
    mission_sessions: &BTreeSet<String>,
) -> Vec<(String, Reason)> {
    let Some(previous) = previous else {
        return Vec::new();
    };
    next.iter()
        .filter_map(|(id, status)| {
            let default = AgentStatus::default();
            let old = previous.get(id).unwrap_or(&default);
            let wait = status.observation.interactions.iter().find(|wait| {
                !old.observation
                    .interactions
                    .iter()
                    .any(|old| old.id == wait.id)
            });
            let reason = if let Some(wait) = wait {
                Reason::Input(wait.reason)
            } else if status.lifecycle == Lifecycle::Error && old.lifecycle != Lifecycle::Error {
                Reason::Error(status.exit_code)
            } else if status.failed_since.is_some() && old.failed_since.is_none() {
                Reason::Failed
            } else if !mission_sessions.contains(id)
                && status.unread_since.is_some()
                && old.unread_since.is_none()
            {
                Reason::Finished
            } else {
                return None;
            };
            Some((id.clone(), reason))
        })
        .collect()
}

fn notification_content(
    tag: &str,
    title: String,
    project: Option<&str>,
    reason: Reason,
) -> SystemNotification {
    let label = reason.label();
    SystemNotification {
        tag: tag.to_owned().into(),
        title: title.into(),
        body: project
            .map_or(label.clone(), |project| format!("{label} · {project}"))
            .into(),
        actions: Vec::new(),
    }
}

fn mission_content(tag: &str, handle: &str, mission: &str, reason: Reason) -> SystemNotification {
    SystemNotification {
        tag: tag.to_owned().into(),
        title: format!("@{handle} · {mission}").into(),
        body: reason.label().into(),
        actions: Vec::new(),
    }
}

fn question_content(
    tag: &str,
    asker: Option<&str>,
    mission: &str,
    prompt: &str,
) -> SystemNotification {
    SystemNotification {
        tag: tag.to_owned().into(),
        title: asker
            .map_or_else(
                || {
                    crate::i18n::tf(
                        "format.a_crew_member_asked_you",
                        &[("mission", (mission).to_string())],
                    )
                },
                |asker| {
                    crate::i18n::tf(
                        "format.asked_you",
                        &[
                            ("asker", (asker).to_string()),
                            ("mission", (mission).to_string()),
                        ],
                    )
                },
            )
            .into(),
        body: prompt.to_owned().into(),
        actions: Vec::new(),
    }
}

fn status_snapshot(store: &AppStore) -> BTreeMap<String, AgentStatus> {
    let mut statuses = BTreeMap::new();
    for mission in &store.missions {
        statuses.extend(mission.session_statuses.iter().cloned());
    }
    statuses.extend(
        store
            .session_statuses
            .iter()
            .map(|(id, status)| (id.clone(), status.clone())),
    );
    statuses.retain(|id, _| session_target(store, id).is_some());
    statuses
}

fn mission_snapshot(store: &AppStore) -> BTreeMap<String, Option<MissionActivityState>> {
    store
        .missions
        .iter()
        .filter(|summary| summary.mission.archived_at.is_none())
        .map(|summary| (summary.mission.id.clone(), summary.activity))
        .collect()
}

fn detect_mission_idle(
    previous: &BTreeMap<String, Option<MissionActivityState>>,
    next: &BTreeMap<String, Option<MissionActivityState>>,
) -> Vec<String> {
    next.iter()
        .filter(|(id, activity)| {
            **activity == Some(MissionActivityState::Idle)
                && previous.get(*id) == Some(&Some(MissionActivityState::Busy))
        })
        .map(|(id, _)| id.clone())
        .collect()
}

fn mission_idle_content(mission: &str, title: &str) -> SystemNotification {
    SystemNotification {
        tag: format!("mission:{mission}:idle").into(),
        title: title.to_owned().into(),
        body: Reason::MissionIdle.label().into(),
        actions: Vec::new(),
    }
}

fn session_target(store: &AppStore, id: &str) -> Option<Target> {
    if store
        .session_details
        .get(id)
        .is_some_and(|entry| entry.archived_at.is_none())
    {
        return Some(Target::Chat(id.into()));
    }
    store
        .missions
        .iter()
        .find(|mission| {
            mission.mission.archived_at.is_none()
                && mission
                    .session_statuses
                    .iter()
                    .any(|(session, _)| session == id)
        })
        .map(|mission| Target::Slot {
            mission: mission.mission.id.clone(),
            session: id.into(),
        })
}

fn stale_tags(
    posted: &BTreeMap<String, Posted>,
    statuses: &BTreeMap<String, AgentStatus>,
    missions: &BTreeMap<String, Option<MissionActivityState>>,
    settings: &NotificationSettings,
    visible: &Visible,
    exists: impl Fn(&Target) -> bool,
) -> Vec<String> {
    posted
        .iter()
        .filter_map(|(tag, posted)| {
            let id = match &posted.target {
                Target::Chat(id) => Some(id),
                Target::Slot { session, .. } => Some(session),
                Target::Question { .. } | Target::MissionIdle { .. } => None,
            };
            let holds = if let Target::MissionIdle { mission } = &posted.target {
                missions.get(mission) == Some(&Some(MissionActivityState::Idle))
            } else {
                id.is_none_or(|id| {
                    statuses.get(id).is_some_and(|status| match posted.reason {
                        Reason::Input(_) => !status.observation.interactions.is_empty(),
                        Reason::Finished => status.unread_since.is_some(),
                        Reason::Failed => status.failed_since.is_some(),
                        Reason::Error(_) => status.lifecycle == Lifecycle::Error,
                        Reason::Question | Reason::MissionIdle => true,
                    })
                })
            };
            (!exists(&posted.target)
                || !holds
                || !posted
                    .reason
                    .enabled(settings, !matches!(posted.target, Target::Chat(_)))
                || target_visible(&posted.target, visible))
            .then(|| tag.clone())
        })
        .collect()
}

fn visible(cx: &mut App) -> Visible {
    for window in cx.windows() {
        let Some(window) = window.downcast::<NativeRoot>() else {
            continue;
        };
        if let Ok(Some(visible)) = window.update(cx, |root, window, cx| {
            (window.is_window_active() && window.visibility() == gpui::WindowVisibility::Visible)
                .then(|| Visible {
                    app_active: root.remote_client.is_local(),
                    chats: if root.remote_client.is_local() && root.route == AppRoute::Chat {
                        root.tabs
                            .active()
                            .map(|tab| tab.session_ids())
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    },
                    mission: match &root.route {
                        AppRoute::Mission(id) if root.remote_client.is_local() => root
                            .mission_workspace
                            .read(cx)
                            .notification_tab(id)
                            .map(|tab| (id.clone(), tab.clone())),
                        _ => None,
                    },
                })
        }) {
            return visible;
        }
    }
    Visible::default()
}

#[derive(Default)]
struct UsageAlerts {
    sent: Vec<crate::app_settings::UsageAlertPeriod>,
}
impl UsageAlerts {
    fn collect(
        &mut self,
        snapshot: &runner_core::protocol::UsageSnapshot,
        active: &str,
        settings: &crate::app_settings::AppSettings,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<SystemNotification> {
        const RESET_TOLERANCE_SECONDS: i64 = 60;
        self.sent.retain(|period| {
            period
                .resets_at
                .is_none_or(|reset| reset + RESET_TOLERANCE_SECONDS > now.timestamp())
        });
        if !settings.notifications.usage.near_limit {
            return Vec::new();
        }
        let mut notifications = Vec::new();
        for runtime in [Runtime::Codex, Runtime::ClaudeCode, Runtime::Antigravity] {
            if !settings.model_runtimes().contains(&runtime) {
                continue;
            }
            let Some(usage) = snapshot.get(runtime) else {
                continue;
            };
            for window in &usage.windows {
                let account = if runtime == Runtime::ClaudeCode {
                    active
                } else {
                    ""
                };
                let same_window = |period: &crate::app_settings::UsageAlertPeriod| {
                    period.runtime == runtime
                        && period.account == account
                        && period.window == window.name
                };
                if window.used_percent < f64::from(settings.notifications.usage.threshold) {
                    self.sent
                        .retain(|period| !same_window(period) || period.resets_at.is_some());
                    continue;
                }
                if (!settings.usage.five_hour
                    && crate::surfaces::app_shell::is_five_hour(&window.name))
                    || window.resets_at.is_some_and(|reset| reset <= now)
                {
                    continue;
                }
                let reset = window.resets_at.map(|reset| reset.timestamp());
                if let Some(previous) = self.sent.iter_mut().find(|period| same_window(period)) {
                    match (previous.resets_at, reset) {
                        (Some(previous), Some(next))
                            if next > previous + RESET_TOLERANCE_SECONDS => {}
                        (None, Some(next)) => {
                            previous.resets_at = Some(next);
                            continue;
                        }
                        _ => continue,
                    }
                    previous.resets_at = reset;
                } else {
                    self.sent.push(crate::app_settings::UsageAlertPeriod {
                        runtime,
                        account: account.into(),
                        window: window.name.clone(),
                        resets_at: reset,
                    });
                }
                notifications.push(SystemNotification {
                    tag: format!(
                        "usage:{}:{account}:{}:{}",
                        runtime.key(),
                        window.name,
                        reset.unwrap_or_default()
                    )
                    .into(),
                    title: crate::i18n::text("usage.near_limit").into(),
                    body: crate::i18n::tf(
                        "usage.alert_body",
                        &[
                            ("agent", runtime.display_name().to_owned()),
                            (
                                "window",
                                crate::surfaces::app_shell::usage_window_name(&window.name),
                            ),
                            ("percent", format!("{:.0}", window.used_percent)),
                        ],
                    )
                    .into(),
                    actions: Vec::new(),
                });
            }
        }
        notifications
    }
}

struct NotificationController {
    store: Entity<AppStore>,
    usage_alerts: UsageAlerts,
    revisions: StoreRevisions,
    previous: Option<BTreeMap<String, AgentStatus>>,
    previous_missions: BTreeMap<String, Option<MissionActivityState>>,
    posted: BTreeMap<String, Posted>,
    next_dismissal: u64,
    pending_dismissals: BTreeMap<u64, Shared<Task<()>>>,
    checking_questions: BTreeMap<String, (String, String)>,
    pending_questions: BTreeMap<String, Event>,
    permission: Permission,
    permission_refresh_in_flight: bool,
    permission_refresh_queued: bool,
    _subscription: Subscription,
    _pairing_subscription: Subscription,
    _listener: Task<()>,
    _events: Task<()>,
}

struct GlobalNotifications(Entity<NotificationController>);
impl Global for GlobalNotifications {}

fn pairing_content(pairing: &crate::app_store::RemotePairing) -> SystemNotification {
    SystemNotification {
        tag: format!("remote-paired:{}", pairing.fingerprint).into(),
        title: crate::i18n::tf("remote.paired_title", &[("name", pairing.name.clone())]).into(),
        body: crate::i18n::tf("remote.paired_body", &[("name", pairing.name.clone())]).into(),
        actions: Vec::new(),
    }
}

impl NotificationController {
    fn request_permission_refresh(&mut self, cx: &mut Context<Self>) {
        self.request_permission_refresh_with(permission::query, cx);
    }

    fn request_permission_refresh_with(
        &mut self,
        query: impl Fn(&gpui::BackgroundExecutor) -> futures::channel::oneshot::Receiver<Permission>
            + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.permission_refresh_in_flight {
            self.permission_refresh_queued = true;
            return;
        }
        self.permission_refresh_in_flight = true;
        let mut answer = query(cx.background_executor());
        cx.spawn(async move |this, cx| loop {
            let permission = answer.await.ok();
            let next = this.update(cx, |this, cx| {
                if let Some(permission) = permission {
                    if this.permission != permission {
                        this.permission = permission;
                        cx.refresh_windows();
                    }
                }
                if std::mem::take(&mut this.permission_refresh_queued) {
                    Some(query(cx.background_executor()))
                } else {
                    this.permission_refresh_in_flight = false;
                    None
                }
            });
            match next {
                Ok(Some(receiver)) => answer = receiver,
                _ => break,
            }
        })
        .detach();
    }

    fn track_dismissal(&mut self, task: Task<()>, cx: &mut Context<Self>) {
        let task = task.shared();
        let seq = self.next_dismissal;
        self.next_dismissal = self.next_dismissal.wrapping_add(1);
        self.pending_dismissals.insert(seq, task.clone());
        cx.spawn(async move |this, cx| {
            task.await;
            let _ = this.update(cx, |this, _| {
                this.pending_dismissals.remove(&seq);
            });
        })
        .detach();
    }

    fn dismiss(&mut self, tag: &str, cx: &mut Context<Self>) {
        let task = cx.dismiss_system_notification(tag);
        self.track_dismissal(task, cx);
    }

    fn paired(&mut self, pairing: &crate::app_store::RemotePairing, cx: &mut Context<Self>) {
        let notification = pairing_content(pairing);
        #[cfg(target_os = "linux")]
        let system_notification = true;
        #[cfg(not(target_os = "linux"))]
        let system_notification = self.permission == Permission::Allowed;
        if system_notification {
            cx.show_system_notification(notification);
        }
        // Linux cannot report delivery permission, so keep the pairing visible in-app too.
        if !system_notification || cfg!(target_os = "linux") {
            let window = cx
                .active_window()
                .and_then(|window| window.downcast::<NativeRoot>())
                .or_else(|| {
                    cx.windows()
                        .into_iter()
                        .find_map(|window| window.downcast::<NativeRoot>())
                });
            if let Some(window) = window {
                let _ = window.update(cx, |root, _, cx| {
                    root.show_remote_pairing_toast(
                        crate::i18n::messagef(
                            "remote.paired_body",
                            &[("name", pairing.name.clone())],
                        ),
                        cx,
                    );
                });
            }
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        let system_notification = true;
        #[cfg(not(target_os = "linux"))]
        let system_notification = self.permission == Permission::Allowed;
        let sent = {
            let store = self.store.read(cx);
            if system_notification {
                let previous = self.usage_alerts.sent.clone();
                for notification in self.usage_alerts.collect(
                    &store.usage,
                    &store.claude_accounts.active_id,
                    &store.settings,
                    chrono::Utc::now(),
                ) {
                    cx.show_system_notification(notification);
                }
                (self.usage_alerts.sent != previous).then(|| self.usage_alerts.sent.clone())
            } else {
                None
            }
        };
        if let Some(sent) = sent {
            let store = self.store.clone();
            cx.defer(move |cx| {
                store.update(cx, |store, cx| {
                    store.update_settings(
                        |settings| {
                            settings.notifications.usage.alerted = sent;
                            true
                        },
                        true,
                        cx,
                    );
                });
            });
        }
        let store = self.store.read(cx);
        let revisions = store.revisions;
        if self.revisions == revisions {
            return;
        }
        let statuses_changed = self.revisions.activity != revisions.activity
            || self.revisions.missions != revisions.missions;
        let relevant = statuses_changed
            || self.revisions.sessions != revisions.sessions
            || self.revisions.settings != revisions.settings;
        self.revisions = revisions;
        if !relevant {
            return;
        }
        let (triggers, idle_missions) = if statuses_changed {
            let next = status_snapshot(store);
            let mission_sessions = store
                .missions
                .iter()
                .flat_map(|mission| mission.session_statuses.iter().map(|(id, _)| id.clone()))
                .collect();
            let triggers = detect_status_triggers(self.previous.as_ref(), &next, &mission_sessions);
            self.previous = Some(next);
            let missions = mission_snapshot(store);
            let idle_missions = detect_mission_idle(&self.previous_missions, &missions);
            self.previous_missions = missions;
            (triggers, idle_missions)
        } else {
            (Vec::new(), Vec::new())
        };
        let visible = visible(cx);
        self.withdraw(&visible, cx);
        for (id, reason) in triggers {
            let store = self.store.read(cx);
            let Some(target) = session_target(store, &id) else {
                continue;
            };
            if visible.app_active
                || !reason.enabled(
                    &store.settings.notifications,
                    !matches!(target, Target::Chat(_)),
                )
            {
                continue;
            }
            let notification = match &target {
                Target::Chat(_) => {
                    let entry = &store.session_details[&id];
                    if Runtime::parse(&entry.agent_runtime).is_some_and(Runtime::is_shell) {
                        continue;
                    }
                    let title = crate::surfaces::session_label_live(
                        entry,
                        store
                            .bridge
                            .session(&id)
                            .map(|terminal| terminal.title())
                            .as_deref(),
                    );
                    let project = entry
                        .project_id
                        .as_ref()
                        .and_then(|id| store.projects.iter().find(|project| &project.id == id))
                        .map(|project| project.name.as_str());
                    notification_content(&id, title, project, reason)
                }
                Target::Slot { mission, .. } => {
                    let Ok(rows) = store.client.session_list(mission) else {
                        continue;
                    };
                    let Some(row) = rows.iter().find(|row| row.session.id == id) else {
                        continue;
                    };
                    if Runtime::parse(&row.runtime).is_some_and(Runtime::is_shell) {
                        continue;
                    }
                    let title = &store
                        .missions
                        .iter()
                        .find(|summary| &summary.mission.id == mission)
                        .unwrap()
                        .mission
                        .title;
                    mission_content(&id, &row.handle, title, reason)
                }
                Target::Question { .. } | Target::MissionIdle { .. } => continue,
            };
            cx.show_system_notification(notification);
            self.posted.insert(id, Posted { target, reason });
        }
        for mission_id in idle_missions {
            let store = self.store.read(cx);
            if visible.app_active
                || !Reason::MissionIdle.enabled(&store.settings.notifications, true)
            {
                continue;
            }
            let mission = &store
                .missions
                .iter()
                .find(|summary| summary.mission.id == mission_id)
                .unwrap()
                .mission;
            let notification = mission_idle_content(&mission_id, &mission.title);
            self.posted.insert(
                notification.tag.to_string(),
                Posted {
                    target: Target::MissionIdle {
                        mission: mission_id,
                    },
                    reason: Reason::MissionIdle,
                },
            );
            cx.show_system_notification(notification);
        }
        for event in std::mem::take(&mut self.pending_questions).into_values() {
            self.event(event, cx);
        }
    }

    fn withdraw(&mut self, visible: &Visible, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        if visible.app_active || !Reason::Question.enabled(&store.settings.notifications, true) {
            self.pending_questions.clear();
            self.checking_questions.clear();
        } else {
            self.checking_questions.retain(|_, (mission, _)| {
                store
                    .missions
                    .iter()
                    .any(|row| row.mission.id == *mission && row.mission.archived_at.is_none())
            });
        }
        let stale = stale_tags(
            &self.posted,
            &status_snapshot(store),
            &mission_snapshot(store),
            &store.settings.notifications,
            visible,
            |target| target_exists(store, target),
        );
        for tag in stale {
            self.dismiss(&tag, cx);
            self.posted.remove(&tag);
        }
    }

    fn clear_question(&mut self, mission_id: &str, id: &str, cx: &mut Context<Self>) {
        self.pending_questions.retain(|_, event| {
            event.mission_id != mission_id
                || (event.id != id && event.payload["question_id"].as_str() != Some(id))
        });
        if self
            .checking_questions
            .get(id)
            .is_some_and(|(mission, _)| mission == mission_id)
        {
            self.checking_questions.remove(id);
        }
        let tag = format!("question:{id}");
        if self.posted.get(&tag).is_some_and(|posted| {
            matches!(&posted.target, Target::Question { mission } if mission == mission_id)
        }) {
            self.posted.remove(&tag);
            self.dismiss(&tag, cx);
        }
    }

    fn event(&mut self, event: Event, cx: &mut Context<Self>) {
        let target = event.payload["question_id"].as_str();
        let (id, retired) = match event.signal_kind() {
            Some(SignalKind::Respond | SignalKind::DismissQuestion) if event.from == "human" => {
                if let Some(id) = target {
                    self.clear_question(&event.mission_id, id, cx);
                }
                return;
            }
            Some(SignalKind::ReopenQuestion) if event.from == "human" => (target, None),
            Some(SignalKind::Ask)
                if !runner_core::model::is_reserved_signal_sender(&event.from) =>
            {
                (Some(event.id.as_str()), event.payload["replaces"].as_str())
            }
            Some(SignalKind::WithdrawQuestion)
                if !runner_core::model::is_reserved_signal_sender(&event.from) =>
            {
                (Some(event.id.as_str()), target)
            }
            _ => return,
        };
        let Some(id) = id.map(str::to_owned) else {
            return;
        };
        let retired = retired.map(str::to_owned);
        // Foreground events can retire an earlier notification even outside the Feed.
        let notify =
            !visible(cx).app_active && event.signal_kind() != Some(SignalKind::WithdrawQuestion);
        if !notify && retired.is_none() {
            return;
        }
        let store = self.store.read(cx);
        if !Reason::Question.enabled(&store.settings.notifications, true) {
            return;
        }
        let Some(mission) = store
            .missions
            .iter()
            .find(|row| row.mission.id == event.mission_id)
        else {
            if notify {
                self.pending_questions.insert(event.id.clone(), event);
            }
            return;
        };
        let tag = format!("question:{id}");
        if mission.mission.archived_at.is_some()
            || (retired.is_none()
                && (self.posted.contains_key(&tag) || self.checking_questions.contains_key(&id)))
        {
            return;
        }
        if notify {
            self.checking_questions
                .insert(id.clone(), (event.mission_id.clone(), event.id.clone()));
        }
        let client = store.client.clone();
        let mission_id = event.mission_id.clone();
        let check = cx.background_spawn(async move { client.mission_status(&mission_id) });
        cx.spawn(async move |weak, cx| {
            let status = check.await;
            let _ = weak.update(cx, |this, cx| {
                let current = notify
                    && this
                        .checking_questions
                        .get(&id)
                        .is_some_and(|(_, token)| *token == event.id);
                if current {
                    this.checking_questions.remove(&id);
                }
                let Ok(status) = status else { return };
                let pending =
                    |id: &str| status.pending_asks.iter().find(|ask| ask.question_id == id);
                if let Some(old) = retired {
                    if pending(&old).is_none() {
                        this.clear_question(&event.mission_id, &old, cx);
                    }
                }
                if !current {
                    return;
                }
                let Some(ask) = pending(&id) else { return };
                if status.mission.archived_at.is_some()
                    || visible(cx).app_active
                    || this.posted.contains_key(&tag)
                {
                    return;
                }
                let store = this.store.read(cx);
                let target = Target::Question {
                    mission: event.mission_id,
                };
                if !target_exists(store, &target)
                    || !Reason::Question.enabled(&store.settings.notifications, true)
                {
                    return;
                }
                cx.show_system_notification(question_content(
                    &tag,
                    Some(&ask.asker),
                    &status.mission.title,
                    &ask.prompt,
                ));
                this.posted.insert(
                    tag,
                    Posted {
                        target,
                        reason: Reason::Question,
                    },
                );
            });
        })
        .detach();
    }
}

pub(crate) fn install(cx: &mut App) {
    let store = global_app_store(cx);
    let mut events = store.read(cx).client.subscribe();
    let controller = cx.new(|cx: &mut Context<NotificationController>| {
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let listener = cx.background_spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) if event.name == "event/appended" => {
                        let Ok(event) =
                            serde_json::from_value::<Event>(event.payload["event"].clone())
                        else {
                            continue;
                        };
                        if event.signal_kind().is_some_and(SignalKind::is_question)
                            && tx.unbounded_send(event).is_err()
                        {
                            break;
                        }
                    }
                    Ok(_) | Err(runner_core::protocol::EventError::Lagged(_)) => {}
                    Err(runner_core::protocol::EventError::Closed) => break,
                }
            }
        });
        let event_task = cx.spawn(async move |weak, cx| {
            while let Some(event) = rx.next().await {
                if weak.update(cx, |this, cx| this.event(event, cx)).is_err() {
                    break;
                }
            }
        });
        let snapshot = store.read(cx);
        let statuses = status_snapshot(snapshot);
        NotificationController {
            revisions: snapshot.revisions,
            usage_alerts: UsageAlerts {
                sent: snapshot.settings.notifications.usage.alerted.clone(),
            },
            previous: Some(statuses),
            previous_missions: mission_snapshot(snapshot),
            posted: BTreeMap::new(),
            next_dismissal: 0,
            pending_dismissals: BTreeMap::new(),
            checking_questions: BTreeMap::new(),
            pending_questions: BTreeMap::new(),
            permission: Permission::Unknown,
            permission_refresh_in_flight: false,
            permission_refresh_queued: false,
            _subscription: cx.observe(&store, |this, _, cx| this.refresh(cx)),
            _pairing_subscription: cx.subscribe(
                &store,
                |this, _, pairing: &crate::app_store::RemotePairing, cx| this.paired(pairing, cx),
            ),
            _listener: listener,
            _events: event_task,
            store,
        }
    });
    cx.set_global(GlobalNotifications(controller));
    refresh_permission(cx);
    request_permission(cx);
    cx.on_system_notification_response(|response, cx| open(response.tag.as_ref(), cx));
}

pub(crate) fn permission(cx: &App) -> Permission {
    cx.try_global::<GlobalNotifications>()
        .map_or(Permission::Unknown, |global| global.0.read(cx).permission)
}

/// Asks the system again, since the user can change the permission in
/// System Settings at any time. Called when a Runner window comes to the
/// front, and after the launch request is answered.
pub(crate) fn refresh_permission(cx: &mut App) {
    let Some(controller) = cx
        .try_global::<GlobalNotifications>()
        .map(|global| global.0.clone())
    else {
        return;
    };
    controller.update(cx, |this, cx| this.request_permission_refresh(cx));
}

fn request_permission(cx: &mut App) {
    let answered = permission::request();
    cx.spawn(async move |cx| {
        if answered.await.is_ok() {
            cx.update(refresh_permission);
        }
    })
    .detach();
}

pub(crate) fn view_changed(cx: &mut App) {
    cx.defer(|cx| {
        let Some(controller) = cx
            .try_global::<GlobalNotifications>()
            .map(|global| global.0.clone())
        else {
            return;
        };
        let visible = visible(cx);
        controller.update(cx, |this, cx| this.withdraw(&visible, cx));
    });
}

/// Enqueues dismissal for every posted notification synchronously and returns
/// a future that resolves once those dismissals and any earlier in-flight
/// withdrawals have completed.
pub(crate) fn dismiss_all(cx: &mut App) -> impl std::future::Future<Output = ()> + 'static + use<> {
    let mut tasks = Vec::new();
    if let Some(controller) = cx
        .try_global::<GlobalNotifications>()
        .map(|global| global.0.clone())
    {
        controller.update(cx, |this, cx| {
            this.pending_questions.clear();
            this.checking_questions.clear();
            tasks.extend(std::mem::take(&mut this.pending_dismissals).into_values());
            for (tag, _) in std::mem::take(&mut this.posted) {
                tasks.push(cx.dismiss_system_notification(&tag).shared());
            }
        });
    }
    async move {
        futures::future::join_all(tasks).await;
    }
}

fn target_exists(store: &AppStore, target: &Target) -> bool {
    match target {
        Target::Chat(id) => store
            .session_details
            .get(id)
            .is_some_and(|entry| entry.archived_at.is_none()),
        Target::Slot { mission, session } => store.missions.iter().any(|summary| {
            &summary.mission.id == mission
                && summary.mission.archived_at.is_none()
                && summary.session_statuses.iter().any(|(id, _)| id == session)
        }),
        Target::Question { mission } | Target::MissionIdle { mission } => store
            .missions
            .iter()
            .any(|summary| &summary.mission.id == mission && summary.mission.archived_at.is_none()),
    }
}

fn local_windows(cx: &App) -> Vec<gpui::WindowHandle<NativeRoot>> {
    cx.windows()
        .into_iter()
        .filter_map(|window| window.downcast::<NativeRoot>())
        .filter(|window| {
            window
                .read(cx)
                .is_ok_and(|root| root.remote_client.is_local())
        })
        .collect()
}

fn most_recently_focused(
    windows: impl IntoIterator<Item = gpui::WindowHandle<NativeRoot>>,
    entries: &[runner_core::protocol::WindowEntry],
    active: Option<gpui::WindowHandle<NativeRoot>>,
    cx: &App,
) -> Option<gpui::WindowHandle<NativeRoot>> {
    windows
        .into_iter()
        .enumerate()
        .max_by_key(|(index, window)| {
            let focused_at = window
                .read(cx)
                .ok()
                .and_then(|root| {
                    entries
                        .iter()
                        .find(|entry| entry.label == root.window_label)
                })
                .map(|entry| entry.focused_at);
            (
                active == Some(*window),
                focused_at,
                std::cmp::Reverse(*index),
            )
        })
        .map(|(_, window)| window)
}

fn apply_notification_open(
    window: gpui::WindowHandle<NativeRoot>,
    is_remote_paired: bool,
    is_usage: bool,
    target: Option<Target>,
    cx: &mut App,
) {
    let _ = window.update(cx, |root, window, cx| {
        window.activate_window();
        if is_remote_paired {
            root.open_this_computer_settings(Some("remote"), window, cx);
            return;
        }
        if is_usage {
            root.open_this_computer_settings(Some("usage"), window, cx);
            return;
        }

        match target {
            Some(Target::Chat(id)) => {
                if !root.open_chat_session(&id, window, cx) {
                    match root.reload_tabs(cx) {
                        Ok(()) => {
                            root.open_chat_session(&id, window, cx);
                        }
                        Err(error) => root.show_chat_error(error.to_string(), cx),
                    }
                }
            }
            Some(Target::Slot { mission, session }) => {
                root.update_app_settings(cx, true, |settings| {
                    settings
                        .last_mission_terminal_ids
                        .insert(mission.clone(), session.clone());
                    true
                });
                root.open_mission(mission.clone(), window, cx);
                root.mission_workspace.update(cx, |workspace, cx| {
                    workspace.focus_status_session(&mission, &session, window, cx)
                });
            }
            Some(Target::Question { mission } | Target::MissionIdle { mission }) => {
                root.update_app_settings(cx, true, |settings| {
                    settings.last_mission_terminal_ids.remove(&mission);
                    true
                });
                root.open_mission(mission.clone(), window, cx);
                root.mission_workspace.update(cx, |workspace, cx| {
                    workspace.focus_feed(&mission, window, cx)
                });
            }
            None => {}
        }
    });
    cx.activate(true);
    view_changed(cx);
}

pub(crate) fn open(tag: &str, cx: &mut App) {
    if crate::window_layout_checkpoints_suppressed(cx) {
        let tag = tag.to_owned();
        crate::run_after_startup_restore(cx, move |cx| open(&tag, cx));
        return;
    }
    let is_remote_paired = tag.starts_with("remote-paired:");
    let is_usage = tag.starts_with("usage:");
    let target = if is_remote_paired || is_usage {
        None
    } else {
        let store = global_app_store(cx).read(cx);
        cx.try_global::<GlobalNotifications>()
            .and_then(|global| global.0.read(cx).posted.get(tag))
            .map(|posted| posted.target.clone())
            .filter(|target| target_exists(store, target))
            .or_else(|| session_target(store, tag))
            .or_else(|| {
                tag.strip_prefix("mission:")
                    .and_then(|tag| tag.strip_suffix(":idle"))
                    .filter(|id| {
                        store.missions.iter().any(|summary| {
                            summary.mission.id == *id && summary.mission.archived_at.is_none()
                        })
                    })
                    .map(|id| Target::MissionIdle { mission: id.into() })
            })
    };

    if !is_remote_paired && !is_usage && target.is_none() {
        view_changed(cx);
        return;
    }

    let entries = global_app_store(cx).read(cx).window_entries.clone();
    let windows = local_windows(cx);
    let active_local = cx
        .active_window()
        .and_then(|window| window.downcast::<NativeRoot>())
        .filter(|window| {
            window
                .read(cx)
                .is_ok_and(|root| root.remote_client.is_local())
        });
    let displaying = target.as_ref().and_then(|target| {
        most_recently_focused(
            windows.iter().copied().filter(|window| {
                window.read(cx).is_ok_and(|root| match target {
                    Target::Chat(id) => {
                        root.route == AppRoute::Chat
                            && root
                                .tabs
                                .active()
                                .is_some_and(|tab| tab.session_ids().contains(id))
                    }
                    Target::Slot { mission, .. }
                    | Target::Question { mission }
                    | Target::MissionIdle { mission } => {
                        root.route == AppRoute::Mission(mission.clone())
                    }
                })
            }),
            &entries,
            active_local,
            cx,
        )
    });
    let holding = target.as_ref().and_then(|target| {
        most_recently_focused(
            windows.iter().copied().filter(|window| {
                window.read(cx).is_ok_and(|root| match target {
                    Target::Chat(id) => root
                        .tabs
                        .tabs()
                        .iter()
                        .any(|tab| tab.session_ids().contains(id)),
                    _ => false,
                })
            }),
            &entries,
            active_local,
            cx,
        )
    });
    let window = displaying
        .or(holding)
        .or_else(|| {
            matches!(target, Some(Target::Chat(_)))
                .then(|| {
                    windows.iter().copied().find(|window| {
                        window
                            .read(cx)
                            .is_ok_and(|root| root.window_label == "main")
                    })
                })
                .flatten()
        })
        .or(active_local)
        .or_else(|| most_recently_focused(windows, &entries, active_local, cx));
    if let Some(window) = window {
        apply_notification_open(window, is_remote_paired, is_usage, target, cx);
        return;
    }
    let open = crate::open_new_runner_window(None, cx);
    cx.spawn(async move |cx| match open.await {
        Ok(opened) => {
            cx.update(|cx| {
                apply_notification_open(opened.handle, is_remote_paired, is_usage, target, cx);
            });
        }
        Err(error) => {
            eprintln!("Runner notification window open failed: {error:#}");
            cx.update(|cx| {
                cx.activate(true);
                view_changed(cx);
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests;
#[cfg(all(test, unix))]
pub(crate) use tests::logged_question;
