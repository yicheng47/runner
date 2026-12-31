use std::collections::{HashMap, HashSet};

use crate::surfaces::front_page::{FrontPageClient, FrontPageTarget, RemoteAccess};
use futures::{channel::mpsc, future::BoxFuture, FutureExt, StreamExt};
use gpui::{AppContext, Context, Entity};
use runner_core::{
    companion::{NeedsYouReason, Overview, SessionStatus, Status, StatusPush},
    protocol::{ClientEvent, DaemonClient, EventError},
    remote::{Computer, DeviceKind, PairedDevice, RemoteStatus, RemoteTrust, RouteKind},
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

pub(crate) fn agent_status(status: &SessionStatus) -> runner_core::protocol::AgentStatus {
    use runner_core::protocol::{
        Activity, AgentObservation, AgentStatus, HumanInteraction, Lifecycle, WaitReason,
    };
    // The overview has flags without timestamps; equal markers retain host pane order in rollups.
    let marker = i64::MAX;
    let kind = status.status.effective();
    AgentStatus {
        startup_error: status.startup_error.clone(),
        codex_workspace_error: status.codex_workspace_error.clone(),
        lifecycle: match kind {
            Status::Starting => Lifecycle::Starting,
            Status::Stopped => Lifecycle::Stopped,
            Status::Error => Lifecycle::Error,
            _ => Lifecycle::Running,
        },
        observation: AgentObservation {
            activity: match kind {
                Status::Working => Activity::Working,
                Status::NeedsYou | Status::Idle => Activity::Idle,
                _ => Activity::Unavailable,
            },
            interactions: (kind == Status::NeedsYou)
                .then(|| HumanInteraction {
                    id: String::new(),
                    reason: match status.reason {
                        Some(NeedsYouReason::Approval) => WaitReason::Approval,
                        Some(NeedsYouReason::Answer) => WaitReason::Answer,
                        _ => WaitReason::Unknown,
                    },
                    owners: Vec::new(),
                    since: marker,
                })
                .into_iter()
                .collect(),
            ..Default::default()
        },
        error_since: (kind == Status::Error && !status.error_acknowledged).then_some(marker),
        unread_since: status.unread.then_some(marker),
        interrupted_since: status.interrupted_since,
        ..Default::default()
    }
}

pub(crate) fn this_computer(status: &RemoteStatus, show_host_name: bool) -> Computer {
    Computer {
        id: status.fingerprint.clone().unwrap_or_default(),
        fingerprint: status.fingerprint.clone().unwrap_or_default(),
        relay_host_id: status.host_id.clone(),
        name: status
            .host_name
            .as_ref()
            .filter(|_| show_host_name)
            .cloned()
            .unwrap_or_else(|| crate::i18n::text("client.this_computer").into()),
        is_self: true,
        ..Default::default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Connection {
    #[default]
    Opening,
    Connected,
    Reconnecting,
    Paused,
    TurnedOff,
    Offline,
    Unreachable,
    Revoked,
    Forgotten,
}

/// How a connected link's round trip colours the host button and popup: amber from 200 ms, red
/// from 500 ms. Each colour holds until the reading drops below a lower margin, 180 ms and
/// 450 ms, so a link hovering at a boundary does not flicker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LinkQuality {
    #[default]
    Good,
    Slow,
    Poor,
}

impl LinkQuality {
    pub(crate) fn after(self, ms: u64) -> Self {
        match ms {
            500.. => Self::Poor,
            450..=499 if self == Self::Poor => Self::Poor,
            200.. => Self::Slow,
            180..=199 if self != Self::Good => Self::Slow,
            _ => Self::Good,
        }
    }
}

impl Connection {
    pub(crate) fn failure(error: &str) -> Self {
        if error == runner_core::remote::OUTGOING_TURNED_OFF_ERROR
            || error.contains("routes are turned off")
        {
            Self::TurnedOff
        } else if [
            "unknownDevice",
            "pinLocked",
            "pinned",
            "badHandshake",
            "Pair with",
            "identity does not match",
        ]
        .iter()
        .any(|reason| error.contains(reason))
        {
            Self::Revoked
        } else {
            Self::Unreachable
        }
    }
}

pub(crate) enum Command {
    Refresh,
    UsageWatch(String, bool, bool),
    Acquire(String),
    Release(String),
    Retry(String),
    Forget(String),
    Reconnected,
    Paired(String),
}

pub(super) enum Update {
    UsageWatch(String, bool, bool),
    Access(u64, bool),
    Computers(u64, Result<Vec<Computer>, ()>),
    LoadStarted(String, u64),
    Overview(String, u64, Overview),
    Connection(String, u64, Connection),
    Event(ClientEvent),
    Forgotten(String, bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LatencyUpdate {
    pub(crate) computer: String,
    pub(crate) quality_changed: bool,
}

impl gpui::EventEmitter<LatencyUpdate> for ClientState {}

pub(super) enum ApplyOutcome {
    StateChanged,
    LatencyChanged(LatencyUpdate),
    Unchanged,
}

pub(crate) struct Follow {
    computer: String,
    commands: mpsc::UnboundedSender<Command>,
}

struct LoadRevision {
    generation: u64,
    data: u64,
    connection: u64,
}
impl Drop for Follow {
    fn drop(&mut self) {
        let _ = self
            .commands
            .unbounded_send(Command::Release(self.computer.clone()));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostWorktreeEntry {
    pub(crate) checkout: runner_core::protocol::worktree::WorktreeCheckout,
    pub(crate) auto_base: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct HostWorktreeCache {
    revision: u64,
    sessions: HashMap<String, HostWorktreeEntry>,
    missions: HashMap<String, HostWorktreeEntry>,
    by_cwd: HashMap<String, HostWorktreeEntry>,
}

pub(crate) fn host_path_leaf(path: &str) -> Option<&str> {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
}

pub(crate) fn looks_like_windows_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') || path.contains('\\')
}

pub(crate) fn normalize_remote_host_path(path: &str) -> String {
    let windows = looks_like_windows_path(path);
    if !windows {
        let mut parts: Vec<&str> = Vec::new();
        let absolute = path.starts_with('/');
        for part in path.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    if !matches!(parts.last(), None | Some(&"..")) {
                        parts.pop();
                    } else if !absolute {
                        parts.push("..");
                    }
                }
                _ => parts.push(part),
            }
        }
        if absolute {
            format!("/{}", parts.join("/"))
        } else if parts.is_empty() {
            ".".to_owned()
        } else {
            parts.join("/")
        }
    } else {
        let converted = path.replace('\\', "/");
        let trimmed = converted.strip_prefix("//?/").unwrap_or(&converted);
        let unc = trimmed.starts_with("//");
        let rest = trimmed.trim_start_matches('/');
        let mut segments = rest.split('/');
        let first = segments.next().unwrap_or_default();
        let has_drive = first.len() == 2
            && first.as_bytes()[0].is_ascii_alphabetic()
            && first.as_bytes()[1] == b':';
        let mut out: Vec<String> = Vec::new();
        let drive_prefix = if has_drive {
            Some(first.to_ascii_lowercase())
        } else {
            if !first.is_empty() && first != "." {
                out.push(first.to_ascii_lowercase());
            }
            None
        };
        for part in segments {
            match part {
                "" | "." => {}
                ".." => {
                    if !out.is_empty() && out.last().map(String::as_str) != Some("..") {
                        out.pop();
                    }
                }
                _ => out.push(part.to_ascii_lowercase()),
            }
        }
        if let Some(drive) = drive_prefix {
            if out.is_empty() {
                format!("{drive}/")
            } else {
                format!("{drive}/{}", out.join("/"))
            }
        } else if unc {
            format!("//{}", out.join("/"))
        } else if trimmed.starts_with('/') {
            format!("/{}", out.join("/"))
        } else if out.is_empty() {
            ".".to_owned()
        } else {
            out.join("/")
        }
    }
}

pub(crate) fn is_phone_computer(computer: &Computer) -> bool {
    matches!(
        computer.info.platform.trim().to_ascii_lowercase().as_str(),
        "ios" | "android"
    )
}

pub(crate) struct ClientState {
    pub(crate) computers: Vec<Computer>,
    pub(crate) computers_loaded: bool,
    pub(crate) overviews: HashMap<String, Overview>,
    pub(crate) overview_revisions: HashMap<String, u64>,
    pub(crate) host_worktrees: HashMap<String, HostWorktreeCache>,
    data_revisions: HashMap<String, u64>,
    status_epochs: HashMap<(String, String), u64>,
    connection_revisions: HashMap<String, u64>,
    loads: HashMap<String, LoadRevision>,
    reconcile_generation: u64,
    pub(crate) connections: HashMap<String, Connection>,
    active_routes: HashMap<String, RouteKind>,
    channel_generations: HashMap<String, u64>,
    latencies: HashMap<String, u64>,
    link_qualities: HashMap<String, LinkQuality>,
    pub(super) usage: HashMap<String, runner_core::companion::Usage>,
    pub(super) usage_polling: HashMap<String, super::usage::UsagePolling>,
    pub(crate) changed_identities: HashSet<String>,
    pub(crate) directory_error: bool,
    pub(crate) loading: bool,
    pub(crate) action_failed: bool,
    pub(crate) terminal_epoch: u64,
    pub(super) client: DaemonClient,
    pub(super) mission_feeds: HashMap<(String, String, String), super::feed::SharedMissionFeed>,
    pub(super) capabilities: HashMap<String, Arc<RemoteAccess>>,
    pub(crate) upload_guards: Arc<super::transport::RemoteUploadGuards>,
    capability_generation: u64,
    pub(super) pair_epochs: HashMap<String, u64>,
    signed_in: Option<bool>,
    computers_epoch: Arc<AtomicU64>,
    reset_epoch: u64,
    attention_follows: HashMap<String, Follow>,
    pub(super) commands: mpsc::UnboundedSender<Command>,
    _tasks: Vec<gpui::Task<()>>,
}

impl ClientState {
    pub(crate) fn new(
        client: DaemonClient,
        store: gpui::WeakEntity<crate::AppStore>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (commands, requests) = mpsc::unbounded();
        let (updates, mut responses) = mpsc::unbounded();
        let computers_epoch = Arc::new(AtomicU64::new(0));
        let event_updates = updates.clone();
        let mut events = client.subscribe();
        let reconnect = commands.clone();
        let event_task = cx.background_spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) if event.name == "daemon/reconnected" => {
                        if event_updates.unbounded_send(Update::Event(event)).is_err() {
                            break;
                        }
                        let _ = reconnect.unbounded_send(Command::Reconnected);
                    }
                    Ok(event)
                        if matches!(
                            event.name.as_str(),
                            "remote/overview"
                                | "remote/session-status"
                                | "remote/connection"
                                | "remote/latency"
                                | "remote/route-diagnostic"
                                | "remote/status"
                                | "daemon/disconnected"
                        ) =>
                    {
                        if event_updates.unbounded_send(Update::Event(event)).is_err() {
                            break;
                        }
                    }
                    Err(EventError::Lagged(_)) => {
                        let _ = reconnect.unbounded_send(Command::Reconnected);
                    }
                    Ok(_) => {}
                    Err(EventError::Closed) => break,
                }
            }
        });
        let executor = cx.background_executor().clone();
        let command_task = cx.background_spawn(run_commands_with_epoch(
            client.clone(),
            requests,
            updates,
            computers_epoch.clone(),
            move |job| {
                executor.spawn(job).detach();
            },
        ));
        let response_task = cx.spawn(async move |weak, cx| {
            while let Some(update) = responses.next().await {
                if weak
                    .update(cx, |state, cx| {
                        if let Update::Computers(epoch, Ok(computers)) = &update {
                            if *epoch >= state.computers_epoch.load(Ordering::Acquire) {
                                let _ = store.update(cx, |store, cx| {
                                    store.prune_remote_device_matches_for_computers(computers);
                                    if state.signed_in == Some(true)
                                        && computers
                                            .iter()
                                            .any(|c| c.is_self || c.relay_host_id.is_some())
                                    {
                                        store.update_settings(
                                            |settings| settings.migrate_remote_computers(computers),
                                            true,
                                            cx,
                                        );
                                    }
                                });
                            }
                        }
                        match state.apply(update) {
                            ApplyOutcome::StateChanged => {
                                state.poll_usage(cx);
                                cx.notify();
                            }
                            ApplyOutcome::LatencyChanged(update) => {
                                cx.emit(update);
                            }
                            ApplyOutcome::Unchanged => {}
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let usage_task = cx.spawn(async move |weak, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            if weak.update(cx, |state, cx| state.poll_usage(cx)).is_err() {
                break;
            }
        });
        Self {
            computers: Vec::new(),
            computers_loaded: false,
            overviews: HashMap::new(),
            status_epochs: HashMap::new(),
            overview_revisions: HashMap::new(),
            host_worktrees: HashMap::new(),
            data_revisions: HashMap::new(),
            connection_revisions: HashMap::new(),
            loads: HashMap::new(),
            reconcile_generation: 0,
            connections: HashMap::new(),
            active_routes: HashMap::new(),
            channel_generations: HashMap::new(),
            latencies: HashMap::new(),
            link_qualities: HashMap::new(),
            usage: HashMap::new(),
            usage_polling: HashMap::new(),
            changed_identities: HashSet::new(),
            directory_error: false,
            loading: false,
            action_failed: false,
            terminal_epoch: 0,
            client,
            mission_feeds: HashMap::new(),
            capabilities: HashMap::new(),
            upload_guards: Arc::default(),
            capability_generation: 0,
            pair_epochs: HashMap::new(),
            signed_in: None,
            computers_epoch,
            reset_epoch: 0,
            attention_follows: HashMap::new(),
            commands,
            _tasks: vec![event_task, command_task, response_task, usage_task],
        }
    }

    pub(super) fn pairing_target(&self, computer: &Computer) -> Option<&Computer> {
        self.computers
            .iter()
            .find(|row| row.id == computer.id)
            .or_else(|| {
                let relay_id = computer.relay_host_id.as_ref()?;
                self.computers
                    .iter()
                    .find(|row| row.relay_host_id.as_ref() == Some(relay_id))
            })
    }

    pub(crate) fn invalidate_capabilities(&mut self, computer: &str) {
        if let Some(access) = self.capabilities.remove(computer) {
            access.invalidate();
        }
    }

    pub(crate) fn front_page_access(
        &mut self,
        computer: &Computer,
        cx: &mut Context<Self>,
    ) -> Arc<RemoteAccess> {
        if !computer.paired {
            self.invalidate_capabilities(&computer.id);
        }
        if let Some(access) = self.capabilities.get(&computer.id) {
            if matches!(&access.target, FrontPageTarget::Remote { fingerprint, .. } if fingerprint == &computer.fingerprint)
            {
                return access.clone();
            }
        }
        self.invalidate_capabilities(&computer.id);
        self.capability_generation = self.capability_generation.wrapping_add(1);
        let access = RemoteAccess::new(FrontPageTarget::Remote {
            computer: computer.id.clone(),
            fingerprint: computer.fingerprint.clone(),
            generation: self.capability_generation,
        });
        self.capabilities
            .insert(computer.id.clone(), access.clone());
        if computer.paired && self.connection(&computer.id) == Connection::Connected {
            let client = FrontPageClient::remote(self.client.clone(), access.clone());
            let access_for_result = access.clone();
            let task = cx.background_spawn(async move { client.discover() });
            cx.spawn(async move |weak, cx| {
                let result = task.await;
                if result.is_err() {
                    access_for_result.mark_discovery_failed();
                }
                let _ = weak.update(cx, |state, cx| {
                    if result.is_ok() {
                        state.poll_usage(cx);
                    }
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.invalidate_capabilities(&computer.id);
        }
        access
    }

    pub(crate) fn upsert_computer_if_epoch(
        &mut self,
        expected_reset_epoch: u64,
        updated: Computer,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.reset_epoch != expected_reset_epoch {
            return false;
        }
        self.upsert_computer(updated, cx);
        true
    }

    pub(crate) fn upsert_computer(&mut self, updated: Computer, cx: &mut Context<Self>) {
        self.computers_loaded = true;
        let id = updated.id.clone();
        let turned_off = updated.is_turned_off();
        if let Some(row) = self.computers.iter_mut().find(|c| c.id == id) {
            *row = updated;
        } else {
            self.computers.push(updated);
            self.computers.sort_by_key(|computer| !computer.is_self);
        }
        let current = self.connection(&id);
        if turned_off && !matches!(current, Connection::Forgotten | Connection::Revoked) {
            self.invalidate_capabilities(&id);
            self.active_routes.remove(&id);
            self.channel_generations.remove(&id);
            self.latencies.remove(&id);
            self.link_qualities.remove(&id);
            self.connections.insert(id.clone(), Connection::TurnedOff);
            if let Some(row) = self.computers.iter_mut().find(|c| c.id == id) {
                row.active_route = None;
                row.active_rtt_ms = None;
            }
        } else if !turned_off && current == Connection::TurnedOff {
            self.connections.remove(&id);
        }
        self.sync_remote_worktrees();
        self.sync_attention_follows();
        cx.notify();
    }

    pub(crate) fn send(&self, command: Command) {
        let _ = self.commands.unbounded_send(command);
    }
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.loading {
            self.loading = true;
            self.send(Command::Refresh);
            cx.notify();
        }
    }

    pub(crate) fn reset_epoch(&self) -> u64 {
        self.reset_epoch
    }

    #[cfg(test)]
    pub(crate) fn apply_computers_for_test(
        &mut self,
        epoch: u64,
        computers: Result<Vec<Computer>, ()>,
    ) -> bool {
        !matches!(
            self.apply(Update::Computers(epoch, computers)),
            ApplyOutcome::Unchanged
        )
    }

    pub(crate) fn clear_for_reset(&mut self, cx: &mut Context<Self>) {
        self.computers_epoch.fetch_add(1, Ordering::AcqRel);
        self.reset_epoch = self.reset_epoch.wrapping_add(1);
        for access in self.capabilities.values() {
            access.invalidate();
        }
        self.computers.clear();
        self.computers_loaded = true;
        self.overviews.clear();
        self.overview_revisions.clear();
        self.host_worktrees.clear();
        self.data_revisions.clear();
        self.status_epochs.clear();
        self.connection_revisions.clear();
        self.loads.clear();
        self.connections.clear();
        self.active_routes.clear();
        self.channel_generations.clear();
        self.latencies.clear();
        self.link_qualities.clear();
        self.usage.clear();
        self.usage_polling.clear();
        self.changed_identities.clear();
        self.capabilities.clear();
        self.directory_error = false;
        self.loading = false;
        self.action_failed = false;
        self.signed_in = Some(false);
        self.sync_remote_worktrees();
        self.sync_attention_follows();
        cx.notify();
    }
    pub(crate) fn follow(&self, computer: String) -> Follow {
        self.send(Command::Acquire(computer.clone()));
        Follow {
            computer,
            commands: self.commands.clone(),
        }
    }
    pub(crate) fn connection(&self, computer: &str) -> Connection {
        self.connections.get(computer).copied().unwrap_or_default()
    }
    pub(crate) fn tracked_connection(&self, computer: &str) -> Option<Connection> {
        self.connections.get(computer).copied()
    }
    pub(crate) fn active_route(&self, computer: &str) -> Option<RouteKind> {
        self.active_routes.get(computer).copied()
    }
    pub(crate) fn latency(&self, computer: &str) -> Option<u64> {
        self.latencies.get(computer).copied()
    }
    pub(crate) fn link_quality(&self, computer: &str) -> LinkQuality {
        self.link_qualities
            .get(computer)
            .copied()
            .unwrap_or_default()
    }
    pub(crate) fn lacks_ping(&self, computer: &str) -> bool {
        self.capabilities
            .get(computer)
            .is_some_and(|access| access.lacks("ping"))
    }

    pub(crate) fn remote_access(&self, computer: &str) -> Option<Arc<RemoteAccess>> {
        self.capabilities.get(computer).cloned()
    }

    pub(crate) fn remote_host_allows_features(&self, computer: &str, required: &[&str]) -> bool {
        match self.capabilities.get(computer) {
            Some(access) if access.features_discovered() => access.supports(required),
            Some(access) => access.valid(),
            None => true,
        }
    }

    pub(crate) fn is_signed_in(&self) -> bool {
        self.signed_in == Some(true)
    }

    pub(crate) fn is_all_hosts_paired_computer(&self, computer: &Computer) -> bool {
        if computer.is_self
            || is_phone_computer(computer)
            || self.connection(&computer.id) == Connection::Forgotten
        {
            return false;
        }
        computer.paired
            || self.connection(&computer.id) == Connection::Revoked
            || self.changed_identities.contains(&computer.id)
    }

    pub(crate) fn has_paired_computers(&self) -> bool {
        self.computers
            .iter()
            .any(|computer| self.is_all_hosts_paired_computer(computer))
    }

    pub(crate) fn all_hosts_settings_computers(&self) -> Vec<&Computer> {
        let mut computers: Vec<&Computer> = self
            .computers
            .iter()
            .filter(|computer| self.is_all_hosts_paired_computer(computer))
            .collect();
        computers.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        computers
    }

    pub(crate) fn all_hosts_sidebar_computers(&self) -> Vec<&Computer> {
        self.all_hosts_settings_computers()
            .into_iter()
            .filter(|computer| {
                !computer.is_turned_off() && self.connection(&computer.id) != Connection::TurnedOff
            })
            .collect()
    }

    pub(crate) fn all_hosts_follow_targets(
        &self,
        signed_in: bool,
        scope: &crate::app_settings::HostScope,
    ) -> HashSet<String> {
        self.all_hosts_sidebar_computers()
            .into_iter()
            .filter(|computer| {
                let dialable = signed_in
                    || computer.lan_endpoint.is_some()
                    || computer.tailscale_endpoint.is_some();
                dialable
                    && computer.paired
                    && !self.changed_identities.contains(&computer.id)
                    && !matches!(
                        self.tracked_connection(&computer.id),
                        Some(Connection::Revoked | Connection::Forgotten | Connection::TurnedOff)
                    )
                    && scope.includes(&computer.id)
            })
            .map(|computer| computer.id.clone())
            .collect()
    }
    pub(super) fn apply(&mut self, update: Update) -> ApplyOutcome {
        if let Update::Event(event) = &update {
            if event.name == "remote/latency" {
                return self.apply_latency_event(event);
            }
        }
        match update {
            Update::UsageWatch(computer, popover, acquire) => {
                self.update_usage_watch(computer, popover, acquire)
            }
            Update::Access(epoch, enabled) => {
                if epoch < self.computers_epoch.load(Ordering::Acquire) {
                    return ApplyOutcome::Unchanged;
                }
                self.signed_in = Some(enabled);
            }
            Update::Computers(epoch, result) => {
                if epoch < self.computers_epoch.load(Ordering::Acquire) {
                    return ApplyOutcome::Unchanged;
                }
                self.loading = false;
                self.directory_error = result.is_err();
                if let Ok(mut computers) = result {
                    self.computers_loaded = true;
                    if self.signed_in == Some(false) {
                        computers.retain(|computer| !computer.is_self && computer.paired);
                        for computer in &mut computers {
                            computer.relay_host_id = None;
                            computer.relay_host_aliases.clear();
                            computer
                                .available_routes
                                .retain(|route| *route != RouteKind::Relay);
                            if computer.lan_endpoint.is_none()
                                && computer.tailscale_endpoint.is_none()
                            {
                                computer.online = false;
                                computer.active_route = None;
                                computer.active_rtt_ms = None;
                            }
                        }
                    }
                    for computer in &mut computers {
                        if computer.is_turned_off() {
                            computer.active_route = None;
                            computer.active_rtt_ms = None;
                            self.active_routes.remove(&computer.id);
                            self.latencies.remove(&computer.id);
                            self.link_qualities.remove(&computer.id);
                            if !matches!(
                                self.connection(&computer.id),
                                Connection::Forgotten | Connection::Revoked
                            ) {
                                self.connections
                                    .insert(computer.id.clone(), Connection::TurnedOff);
                            }
                        } else if self.connection(&computer.id) == Connection::TurnedOff {
                            self.connections.remove(&computer.id);
                        }
                        if let Some(route) = computer.active_route {
                            self.active_routes.insert(computer.id.clone(), route);
                        } else if self.connection(&computer.id) != Connection::Connected {
                            self.active_routes.remove(&computer.id);
                        }
                        if self.connection(&computer.id) == Connection::Forgotten {
                            computer.paired = false;
                        }
                        let previous = self
                            .pairing_target(computer)
                            .filter(|old| old.fingerprint != computer.fingerprint)
                            .map(|old| old.id.clone());
                        if let Some(previous) = previous
                            .filter(|_| self.connection(&computer.id) != Connection::Forgotten)
                        {
                            self.invalidate_capabilities(&previous);
                            self.loads.remove(&previous);
                            self.overviews.remove(&previous);
                            self.connections.insert(previous, Connection::Revoked);
                            if !computer.paired {
                                self.changed_identities.insert(computer.id.clone());
                                self.connections
                                    .insert(computer.id.clone(), Connection::Revoked);
                            }
                        } else if !computer.online
                            && self.connection(&computer.id) == Connection::Reconnecting
                        {
                            *self
                                .connection_revisions
                                .entry(computer.id.clone())
                                .or_default() += 1;
                            self.connections
                                .insert(computer.id.clone(), Connection::Offline);
                        }
                    }
                    computers.sort_by_key(|computer| !computer.is_self);
                    self.computers = computers;
                }
            }
            Update::LoadStarted(computer, generation) => {
                let data = self
                    .data_revisions
                    .get(&computer)
                    .copied()
                    .unwrap_or_default();
                let connection = self
                    .connection_revisions
                    .get(&computer)
                    .copied()
                    .unwrap_or_default();
                self.loads.insert(
                    computer,
                    LoadRevision {
                        generation,
                        data,
                        connection,
                    },
                );
            }
            Update::Overview(computer, generation, overview) => {
                if !self.load_data_is_current(&computer, generation) {
                    return ApplyOutcome::StateChanged;
                }
                if self.connection(&computer) != Connection::Forgotten {
                    *self.overview_revisions.entry(computer.clone()).or_default() += 1;
                    self.record_overview_status_epochs(&computer, &overview);
                    self.overviews.insert(computer, overview);
                }
            }
            Update::Connection(computer, generation, connection) => {
                if !self.load_connection_is_current(&computer, generation) {
                    return ApplyOutcome::StateChanged;
                }
                if connection != Connection::Connected {
                    self.invalidate_capabilities(&computer);
                    self.active_routes.remove(&computer);
                    self.channel_generations.remove(&computer);
                    if let Some(row) = self.computers.iter_mut().find(|row| row.id == computer) {
                        row.active_route = None;
                        row.active_rtt_ms = None;
                    }
                }
                let current = self.connection(&computer);
                if current != Connection::Forgotten
                    && current != Connection::TurnedOff
                    && (connection != Connection::Connected || current != Connection::Revoked)
                    && !(matches!(current, Connection::Paused | Connection::Offline)
                        && matches!(
                            connection,
                            Connection::Unreachable | Connection::Reconnecting
                        ))
                {
                    if connection == Connection::Connected && current != Connection::Connected {
                        if let Some(polling) = self.usage_polling.get_mut(&computer) {
                            polling.reconnected();
                        }
                    }
                    self.connections.insert(computer, connection);
                }
            }
            Update::Event(event) => self.apply_event(event),
            Update::Forgotten(computer, success) => {
                self.action_failed = !success;
                if success {
                    self.computers_loaded = true;
                    self.usage.remove(&computer);
                    self.loads.remove(&computer);
                    self.active_routes.remove(&computer);
                    self.channel_generations.remove(&computer);
                    self.invalidate_capabilities(&computer);
                    self.connections
                        .insert(computer.clone(), Connection::Forgotten);
                    self.overviews.remove(&computer);
                    self.changed_identities.remove(&computer);
                    if let Some(row) = self.computers.iter_mut().find(|row| row.id == computer) {
                        row.paired = false;
                        row.active_route = None;
                        row.active_rtt_ms = None;
                        row.lan_diagnostic = None;
                        row.tailscale_diagnostic = None;
                    }
                }
            }
        }
        let connections = &self.connections;
        self.link_qualities
            .retain(|computer, _| connections.get(computer) == Some(&Connection::Connected));
        self.latencies
            .retain(|computer, _| connections.get(computer) == Some(&Connection::Connected));
        self.sync_remote_worktrees();
        self.sync_attention_follows();
        ApplyOutcome::StateChanged
    }

    fn apply_latency_event(&mut self, event: &ClientEvent) -> ApplyOutcome {
        let Some(computer) = event
            .payload
            .get("computer")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
        else {
            return ApplyOutcome::Unchanged;
        };
        if self.connection(&computer) != Connection::Connected {
            return ApplyOutcome::Unchanged;
        }
        let Some(ms) = event.payload["ms"].as_u64() else {
            return ApplyOutcome::Unchanged;
        };
        let parsed_route = parse_route(event.payload.get("route").and_then(|v| v.as_str()));
        let route_changed = parsed_route
            .is_some_and(|route| self.active_routes.insert(computer.clone(), route) != Some(route));
        let was = if route_changed {
            LinkQuality::Good
        } else {
            self.link_quality(&computer)
        };
        let quality = was.after(ms);
        self.link_qualities.insert(computer.clone(), quality);
        let quality_changed = quality != was;
        let latency_changed = self.latencies.insert(computer.clone(), ms) != Some(ms);
        if let Some(row) = self.computers.iter_mut().find(|row| row.id == computer) {
            if let Some(route) = parsed_route {
                row.active_route = Some(route);
            }
            row.active_rtt_ms = Some(ms.min(u32::MAX as u64) as u32);
        }
        if route_changed {
            ApplyOutcome::StateChanged
        } else if quality_changed || latency_changed {
            ApplyOutcome::LatencyChanged(LatencyUpdate {
                computer,
                quality_changed,
            })
        } else {
            ApplyOutcome::Unchanged
        }
    }

    pub(crate) fn remote_session_checkout(
        &self,
        computer: &str,
        session_id: &str,
        cwd: Option<&str>,
    ) -> Option<&HostWorktreeEntry> {
        if self.connection(computer) != Connection::Connected {
            return None;
        }
        let cache = self.host_worktrees.get(computer)?;
        cache.sessions.get(session_id).or_else(|| {
            let cwd = cwd.map(str::trim).filter(|c| !c.is_empty())?;
            cache.by_cwd.get(&normalize_remote_host_path(cwd))
        })
    }

    pub(crate) fn remote_mission_checkout(
        &self,
        computer: &str,
        mission_id: &str,
        cwd: Option<&str>,
    ) -> Option<&HostWorktreeEntry> {
        if self.connection(computer) != Connection::Connected {
            return None;
        }
        let cache = self.host_worktrees.get(computer)?;
        cache.missions.get(mission_id).or_else(|| {
            let cwd = cwd.map(str::trim).filter(|c| !c.is_empty())?;
            cache.by_cwd.get(&normalize_remote_host_path(cwd))
        })
    }

    fn sync_remote_worktrees(&mut self) {
        self.host_worktrees.retain(|computer, _| {
            self.connections.get(computer) == Some(&Connection::Connected)
                && self.overviews.contains_key(computer)
        });
        for (computer, overview) in &self.overviews {
            if self.connections.get(computer) != Some(&Connection::Connected) {
                continue;
            }
            let revision = self.overview_revisions.get(computer).copied().unwrap_or(0);
            if self
                .host_worktrees
                .get(computer)
                .is_some_and(|cache| cache.revision == revision)
            {
                continue;
            }
            let mut cache = HostWorktreeCache {
                revision,
                sessions: HashMap::new(),
                missions: HashMap::new(),
                by_cwd: HashMap::new(),
            };
            for (id, session) in &overview.sessions {
                if let Some((checkout, auto_base)) =
                    session.checkout.as_ref().and_then(|c| c.to_protocol())
                {
                    let entry = HostWorktreeEntry {
                        checkout,
                        auto_base,
                    };
                    if let Some(cwd) = session
                        .cwd
                        .as_deref()
                        .map(str::trim)
                        .filter(|c| !c.is_empty())
                    {
                        cache
                            .by_cwd
                            .insert(normalize_remote_host_path(cwd), entry.clone());
                    }
                    cache.sessions.insert(id.clone(), entry);
                }
            }
            for mission in &overview.missions {
                if let Some((checkout, auto_base)) =
                    mission.checkout.as_ref().and_then(|c| c.to_protocol())
                {
                    let entry = HostWorktreeEntry {
                        checkout,
                        auto_base,
                    };
                    if let Some(cwd) = mission
                        .cwd
                        .as_deref()
                        .map(str::trim)
                        .filter(|c| !c.is_empty())
                    {
                        cache
                            .by_cwd
                            .entry(normalize_remote_host_path(cwd))
                            .or_insert_with(|| entry.clone());
                    }
                    cache.missions.insert(mission.id.clone(), entry);
                }
            }
            self.host_worktrees.insert(computer.clone(), cache);
        }
    }
    fn load_data_is_current(&self, computer: &str, generation: u64) -> bool {
        self.loads.get(computer).is_some_and(|load| {
            load.generation == generation
                && load.data
                    == self
                        .data_revisions
                        .get(computer)
                        .copied()
                        .unwrap_or_default()
        })
    }
    fn load_connection_is_current(&self, computer: &str, generation: u64) -> bool {
        self.loads.get(computer).is_some_and(|load| {
            load.generation == generation
                && load.connection
                    == self
                        .connection_revisions
                        .get(computer)
                        .copied()
                        .unwrap_or_default()
        })
    }
    fn sync_attention_follows(&mut self) {
        let desired = self
            .computers
            .iter()
            .filter(|computer| {
                let reachable = self.signed_in == Some(true)
                    || computer.lan_endpoint.is_some()
                    || computer.tailscale_endpoint.is_some();
                reachable
                    && !computer.is_self
                    && computer.online
                    && computer.paired
                    && !computer.is_turned_off()
                    && !self.changed_identities.contains(&computer.id)
                    && !matches!(
                        self.connection(&computer.id),
                        Connection::Revoked | Connection::Forgotten | Connection::TurnedOff
                    )
            })
            .map(|computer| computer.id.clone())
            .collect::<HashSet<_>>();
        self.attention_follows.retain(|id, _| desired.contains(id));
        for id in desired {
            if !self.attention_follows.contains_key(&id) {
                self.attention_follows.insert(id.clone(), self.follow(id));
            }
        }
    }

    pub(crate) fn is_attention_followed(&self, computer: &str) -> bool {
        self.attention_follows.contains_key(computer)
    }

    pub(crate) fn needs_attention(&self, computer: &str) -> bool {
        self.attention_follows.contains_key(computer)
            && self.connection(computer) == Connection::Connected
            && self.overviews.get(computer).is_some_and(|overview| {
                overview
                    .sessions
                    .values()
                    .any(|session| session.status.status.effective() == Status::NeedsYou)
                    || overview
                        .missions
                        .iter()
                        .any(|mission| !mission.asks.is_empty())
            })
    }

    pub(crate) fn apply_event(&mut self, event: ClientEvent) {
        if matches!(
            event.name.as_str(),
            "daemon/disconnected" | "daemon/reconnected"
        ) {
            self.active_routes.clear();
            self.channel_generations.clear();
            self.latencies.clear();
            self.link_qualities.clear();
            self.loads.clear();
            for (_, access) in self.capabilities.drain() {
                access.invalidate();
            }
            self.terminal_epoch = self.terminal_epoch.wrapping_add(1);
            for connection in self.connections.values_mut() {
                if !matches!(
                    *connection,
                    Connection::Forgotten
                        | Connection::Paused
                        | Connection::Offline
                        | Connection::TurnedOff
                ) {
                    *connection = Connection::Reconnecting;
                }
            }
            self.sync_remote_worktrees();
            return;
        }
        if event.name == "remote/status" {
            if let Ok(status) =
                serde_json::from_value::<runner_core::remote::RemoteStatus>(event.payload.clone())
            {
                let signed_in = crate::surfaces::settings::remote::account::signed_in(&status);
                let was_signed_in = self.signed_in;
                self.signed_in = Some(signed_in);
                if signed_in && was_signed_in != Some(true) {
                    self.send(Command::Refresh);
                }
                if !signed_in {
                    let keep_live_ids: HashSet<String> = self
                        .computers
                        .iter()
                        .filter(|c| {
                            !c.is_self
                                && c.paired
                                && (c.lan_endpoint.is_some() || c.tailscale_endpoint.is_some())
                        })
                        .map(|c| c.id.clone())
                        .collect();
                    self.loads.retain(|id, _| keep_live_ids.contains(id));
                    for (id, access) in &self.capabilities {
                        if !keep_live_ids.contains(id) {
                            access.invalidate();
                        }
                    }
                    self.capabilities.retain(|id, _| keep_live_ids.contains(id));
                    self.channel_generations
                        .retain(|id, _| keep_live_ids.contains(id));
                    self.computers.retain(|c| !c.is_self && c.paired);
                    for computer in &mut self.computers {
                        computer.relay_host_id = None;
                        computer.relay_host_aliases.clear();
                        computer
                            .available_routes
                            .retain(|route| *route != RouteKind::Relay);
                        if !keep_live_ids.contains(&computer.id) {
                            computer.online = false;
                            computer.active_route = None;
                            computer.active_rtt_ms = None;
                        }
                    }
                    self.overviews.retain(|id, _| keep_live_ids.contains(id));
                    self.active_routes
                        .retain(|id, _| keep_live_ids.contains(id));
                    for (id, connection) in &mut self.connections {
                        if !matches!(*connection, Connection::Forgotten | Connection::TurnedOff)
                            && !keep_live_ids.contains(id)
                        {
                            *connection = Connection::Unreachable;
                        }
                    }
                }
            }
            self.sync_remote_worktrees();
            return;
        }
        let Some(computer) = event
            .payload
            .get("computer")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
        else {
            return;
        };
        if self.connection(&computer) == Connection::Forgotten {
            return;
        }
        match event.name.as_str() {
            "remote/overview" => {
                if let Ok(overview) = serde_json::from_value(event.payload["overview"].clone()) {
                    *self.data_revisions.entry(computer.clone()).or_default() += 1;
                    *self.overview_revisions.entry(computer.clone()).or_default() += 1;
                    self.record_overview_status_epochs(&computer, &overview);
                    self.overviews.insert(computer, overview);
                }
            }
            "remote/session-status" => {
                if let Ok(status) =
                    serde_json::from_value::<StatusPush>(event.payload["status"].clone())
                {
                    *self.data_revisions.entry(computer.clone()).or_default() += 1;
                    // Advance on every authoritative session update so passive sync can emit
                    // a fresh `markViewed` whenever a newer unread status push arrives.
                    *self
                        .status_epochs
                        .entry((computer.clone(), status.session.clone()))
                        .or_default() += 1;
                    if let Some(session) = self
                        .overviews
                        .get_mut(&computer)
                        .and_then(|overview| overview.sessions.get_mut(&status.session))
                    {
                        session.status = status.status;
                    }
                }
            }
            "remote/connection" => {
                *self
                    .connection_revisions
                    .entry(computer.clone())
                    .or_default() += 1;
                let error = event.payload["error"].as_str().unwrap_or_default();
                let state = match event.payload["state"].as_str() {
                    Some("connected") => Connection::Connected,
                    Some("turned_off") => Connection::TurnedOff,
                    Some("reconnecting") if Connection::failure(error) != Connection::Revoked => {
                        Connection::Reconnecting
                    }
                    Some("paused") if Connection::failure(error) != Connection::Revoked => {
                        Connection::Paused
                    }
                    Some("offline") if Connection::failure(error) != Connection::Revoked => {
                        Connection::Offline
                    }
                    _ => Connection::failure(error),
                };
                let current = self.connection(&computer);
                let state = if matches!(
                    state,
                    Connection::Unreachable | Connection::Offline | Connection::Paused
                ) && current == Connection::Revoked
                {
                    Connection::Revoked
                } else if current == Connection::TurnedOff
                    && matches!(
                        state,
                        Connection::Reconnecting | Connection::Offline | Connection::Unreachable
                    )
                {
                    Connection::TurnedOff
                } else if current == Connection::Paused
                    && matches!(
                        state,
                        Connection::Reconnecting | Connection::Offline | Connection::Unreachable
                    )
                {
                    Connection::Paused
                } else if current == Connection::Offline && state == Connection::Reconnecting {
                    Connection::Offline
                } else {
                    state
                };
                if state != Connection::Connected {
                    self.invalidate_capabilities(&computer);
                    self.active_routes.remove(&computer);
                    self.channel_generations.remove(&computer);
                    self.latencies.remove(&computer);
                    self.link_qualities.remove(&computer);
                    if let Some(row) = self.computers.iter_mut().find(|row| row.id == computer) {
                        row.active_route = None;
                        row.active_rtt_ms = None;
                    }
                } else {
                    let next_route =
                        parse_route(event.payload.get("route").and_then(|v| v.as_str()));
                    let previous_route = self.active_routes.get(&computer).copied();
                    let next_generation = event.payload.get("generation").and_then(|v| v.as_u64());
                    let previous_generation = self.channel_generations.get(&computer).copied();
                    let explicit_replaced = event
                        .payload
                        .get("replaced")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let generation_changed = next_generation.is_some_and(|next_gen| {
                        previous_generation.is_some_and(|prev| prev != next_gen)
                    });
                    let route_changed = previous_route.is_some()
                        && next_route.is_some()
                        && previous_route != next_route;
                    let replaced_channel = current == Connection::Connected
                        && (explicit_replaced || generation_changed || route_changed);
                    if let Some(next_gen) = next_generation {
                        self.channel_generations.insert(computer.clone(), next_gen);
                    }
                    let switched = previous_route != next_route
                        || current != Connection::Connected
                        || replaced_channel;
                    if replaced_channel {
                        self.invalidate_capabilities(&computer);
                    }
                    if switched {
                        self.latencies.remove(&computer);
                        self.link_qualities.remove(&computer);
                    }
                    if let Some(route) = next_route {
                        self.active_routes.insert(computer.clone(), route);
                    } else if current != Connection::Connected {
                        self.active_routes.remove(&computer);
                    }
                    if let Some(row) = self.computers.iter_mut().find(|row| row.id == computer) {
                        row.online = true;
                        if let Some(route) = next_route {
                            row.active_route = Some(route);
                            match route {
                                RouteKind::Lan => row.lan_diagnostic = None,
                                RouteKind::Tailscale => row.tailscale_diagnostic = None,
                                RouteKind::Relay => {}
                            }
                        } else if current != Connection::Connected {
                            row.active_route = None;
                        }
                        if switched {
                            row.active_rtt_ms = None;
                        }
                    }
                    if current != Connection::Connected || replaced_channel {
                        if let Some(polling) = self.usage_polling.get_mut(&computer) {
                            polling.reconnected();
                        }
                    }
                }
                self.connections.insert(computer.clone(), state);
                if state == Connection::Revoked {
                    if let Some(row) = self.computers.iter_mut().find(|row| row.id == computer) {
                        row.paired = false;
                        row.active_route = None;
                        row.active_rtt_ms = None;
                        row.lan_diagnostic = None;
                        row.tailscale_diagnostic = None;
                    }
                }
            }
            "remote/route-diagnostic" => {
                let route = parse_route(event.payload.get("route").and_then(|v| v.as_str()));
                let diagnostic: Option<runner_core::remote::DirectRouteDiagnostic> =
                    serde_json::from_value(event.payload["diagnostic"].clone())
                        .ok()
                        .flatten();
                if let (Some(route), Some(row)) = (
                    route,
                    self.computers.iter_mut().find(|row| row.id == computer),
                ) {
                    match route {
                        RouteKind::Lan => row.lan_diagnostic = diagnostic,
                        RouteKind::Tailscale => row.tailscale_diagnostic = diagnostic,
                        RouteKind::Relay => {}
                    }
                }
            }
            "remote/latency" => {
                let _ = self.apply_latency_event(&event);
                return;
            }
            _ => {}
        }
        self.sync_remote_worktrees();
    }

    pub(crate) fn session_needs_viewed_ack(status: &SessionStatus) -> bool {
        status.unread || (status.status == Status::Error && !status.error_acknowledged)
    }

    pub(crate) fn session_status_epoch(&self, computer: &str, session: &str) -> u64 {
        self.status_epochs
            .get(&(computer.to_owned(), session.to_owned()))
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn begin_reconcile_load(&mut self, computer: &str) -> u64 {
        self.reconcile_generation = self.reconcile_generation.wrapping_add(1).max(1);
        let generation = (1u64 << 63) | self.reconcile_generation;
        let data = self
            .data_revisions
            .get(computer)
            .copied()
            .unwrap_or_default();
        let connection = self
            .connection_revisions
            .get(computer)
            .copied()
            .unwrap_or_default();
        self.loads.insert(
            computer.to_owned(),
            LoadRevision {
                generation,
                data,
                connection,
            },
        );
        generation
    }

    pub(crate) fn reconcile_session_overview(
        &mut self,
        computer: &str,
        generation: u64,
        session: &str,
        overview_start_epoch: u64,
        overview: Overview,
        cx: &mut Context<Self>,
    ) {
        if self.connection(computer) == Connection::Forgotten {
            return;
        }
        if self.load_data_is_current(computer, generation) {
            *self.data_revisions.entry(computer.to_owned()).or_default() += 1;
            *self
                .overview_revisions
                .entry(computer.to_owned())
                .or_default() += 1;
            self.record_overview_status_epochs(computer, &overview);
            self.overviews.insert(computer.to_owned(), overview);
            self.sync_remote_worktrees();
            cx.notify();
            return;
        }
        // Another session push or newer load invalidated the whole-overview revision. Still
        // reconcile this session if nothing touched it after its overview request started.
        if self.session_status_epoch(computer, session) != overview_start_epoch {
            return;
        }
        let Some(fresh_status) = overview
            .sessions
            .get(session)
            .map(|entry| entry.status.clone())
        else {
            return;
        };
        if let Some(existing) = self
            .overviews
            .get_mut(computer)
            .and_then(|current| current.sessions.get_mut(session))
        {
            existing.status = fresh_status;
            *self.data_revisions.entry(computer.to_owned()).or_default() += 1;
            *self
                .status_epochs
                .entry((computer.to_owned(), session.to_owned()))
                .or_default() += 1;
            cx.notify();
        }
    }

    pub(crate) fn apply_refreshed_overview(
        &mut self,
        computer: &str,
        generation: u64,
        overview: Overview,
        cx: &mut Context<Self>,
    ) {
        if self.connection(computer) == Connection::Forgotten
            || !self.load_data_is_current(computer, generation)
        {
            return;
        }
        *self.data_revisions.entry(computer.to_owned()).or_default() += 1;
        *self
            .overview_revisions
            .entry(computer.to_owned())
            .or_default() += 1;
        self.record_overview_status_epochs(computer, &overview);
        self.overviews.insert(computer.to_owned(), overview);
        self.sync_remote_worktrees();
        cx.notify();
    }

    fn record_overview_status_epochs(&mut self, computer: &str, overview: &Overview) {
        for session_id in overview.sessions.keys() {
            *self
                .status_epochs
                .entry((computer.to_owned(), session_id.clone()))
                .or_default() += 1;
        }
    }
}

enum ComputerCommand {
    Acquire,
    Release,
    Retry,
    Reconnected,
    Forget,
}

#[cfg(test)]
pub(super) async fn run_commands(
    client: DaemonClient,
    requests: mpsc::UnboundedReceiver<Command>,
    updates: mpsc::UnboundedSender<Update>,
    spawn: impl FnMut(BoxFuture<'static, ()>),
) {
    run_commands_with_epoch(
        client,
        requests,
        updates,
        Arc::new(AtomicU64::new(0)),
        spawn,
    )
    .await;
}

pub(super) async fn run_commands_with_epoch(
    client: DaemonClient,
    mut requests: mpsc::UnboundedReceiver<Command>,
    updates: mpsc::UnboundedSender<Update>,
    computers_epoch: Arc<AtomicU64>,
    mut spawn: impl FnMut(BoxFuture<'static, ()>),
) {
    let (directory, mut refreshes) = mpsc::unbounded::<()>();
    let directory_client = client.clone();
    let directory_updates = updates.clone();
    spawn(
        async move {
            while refreshes.next().await.is_some() {
                let epoch = computers_epoch.load(Ordering::Acquire);
                let computers = match directory_client.remote_status() {
                    Ok(status) => {
                        let enabled =
                            crate::surfaces::settings::remote::account::signed_in(&status);
                        let _ = directory_updates.unbounded_send(Update::Access(epoch, enabled));
                        directory_client.remote_computers().map_err(|_| ())
                    }
                    Err(_) => Err(()),
                };
                let _ = directory_updates.unbounded_send(Update::Computers(epoch, computers));
            }
        }
        .boxed(),
    );
    let mut workers = HashMap::<String, mpsc::UnboundedSender<ComputerCommand>>::new();
    while let Some(command) = requests.next().await {
        let (computer, command) = match command {
            Command::UsageWatch(computer, popover, acquire) => {
                let _ = updates.unbounded_send(Update::UsageWatch(computer, popover, acquire));
                continue;
            }
            Command::Refresh => {
                let _ = directory.unbounded_send(());
                continue;
            }
            Command::Reconnected => {
                for worker in workers.values() {
                    let _ = worker.unbounded_send(ComputerCommand::Reconnected);
                }
                let _ = directory.unbounded_send(());
                continue;
            }
            Command::Acquire(id) => (id, ComputerCommand::Acquire),
            Command::Release(id) => (id, ComputerCommand::Release),
            Command::Retry(id) => (id, ComputerCommand::Retry),
            Command::Forget(id) => (id, ComputerCommand::Forget),
            Command::Paired(id) => (id, ComputerCommand::Reconnected),
        };
        let worker = workers.entry(computer.clone()).or_insert_with(|| {
            let (tx, rx) = mpsc::unbounded();
            spawn(
                computer_requests(
                    client.clone(),
                    computer,
                    rx,
                    updates.clone(),
                    directory.clone(),
                )
                .boxed(),
            );
            tx
        });
        let _ = worker.unbounded_send(command);
    }
}

async fn computer_requests(
    client: DaemonClient,
    computer: String,
    mut requests: mpsc::UnboundedReceiver<ComputerCommand>,
    updates: mpsc::UnboundedSender<Update>,
    directory: mpsc::UnboundedSender<()>,
) {
    let mut follows = 0;
    let mut generation = 0;
    while let Some(command) = requests.next().await {
        match command {
            ComputerCommand::Acquire => {
                follows += 1;
                if follows == 1 {
                    load(&client, &computer, &updates, &mut generation);
                }
            }
            ComputerCommand::Release => {
                follows -= 1;
                if follows == 0 {
                    let _ = client.remote_follow(computer.clone(), false);
                }
            }
            ComputerCommand::Retry => load(&client, &computer, &updates, &mut generation),
            ComputerCommand::Reconnected if follows > 0 => {
                load(&client, &computer, &updates, &mut generation)
            }
            ComputerCommand::Reconnected => {}
            ComputerCommand::Forget => {
                let success = client.remote_forget(computer.clone()).is_ok();
                let _ = updates.unbounded_send(Update::Forgotten(computer.clone(), success));
                let _ = directory.unbounded_send(());
            }
        }
    }
    if follows > 0 {
        let _ = client.remote_follow(computer, false);
    }
}

pub(super) fn load(
    client: &DaemonClient,
    computer: &str,
    updates: &mpsc::UnboundedSender<Update>,
    generation: &mut u64,
) {
    *generation += 1;
    let generation = *generation;
    let _ = updates.unbounded_send(Update::LoadStarted(computer.into(), generation));
    if let Err(error) = client.remote_follow(computer.into(), true) {
        let _ = updates.unbounded_send(Update::Connection(
            computer.into(),
            generation,
            Connection::failure(&error.message),
        ));
        return;
    }
    match client.remote_overview(computer.into()) {
        Ok(overview) => {
            let _ =
                updates.unbounded_send(Update::Overview(computer.into(), generation, overview.0));
            let _ = updates.unbounded_send(Update::Connection(
                computer.into(),
                generation,
                Connection::Connected,
            ));
        }
        Err(error) => {
            let connection = if error
                .message
                .contains("suspended while this computer is sleeping")
            {
                Connection::Reconnecting
            } else {
                Connection::failure(&error.message)
            };
            let _ =
                updates.unbounded_send(Update::Connection(computer.into(), generation, connection));
        }
    }
}

#[cfg(test)]
pub(crate) fn device_name(name: &str) -> &str {
    let mut end = name.len().min(64);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

/// A paired device outside the account's computers is named by what it called itself when it paired.
pub(crate) fn device_title(device: &PairedDevice) -> &str {
    if device.name.is_empty() {
        &device.fingerprint
    } else {
        &device.name
    }
}

pub(crate) fn device_icon(device: &PairedDevice) -> &'static str {
    match device.kind {
        DeviceKind::Phone => "smartphone.svg",
        DeviceKind::Computer | DeviceKind::Unknown => "monitor.svg",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    This,
    Incoming,
    Outgoing,
    Both,
    Unpaired,
}
impl Access {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::This => "client.access_self",
            Self::Incoming => "remote.access_incoming_short",
            Self::Outgoing => "remote.access_outgoing_short",
            Self::Both => "remote.access_both_short",
            Self::Unpaired => "client.access_none",
        }
    }
}

pub(crate) struct ComputerRow<'a> {
    pub(crate) computer: Option<&'a Computer>,
    pub(crate) devices: Vec<&'a PairedDevice>,
    pub(crate) access: Access,
}
pub(crate) fn incoming_devices<'a>(
    computer: &Computer,
    computers: &[Computer],
    trust: &'a RemoteTrust,
    device_matches: &HashMap<String, String>,
) -> Vec<&'a PairedDevice> {
    if computer.is_self || !computer.paired {
        return Vec::new();
    }
    if computers
        .iter()
        .filter(|c| !c.is_self && c.paired && c.id == computer.id)
        .count()
        != 1
    {
        return Vec::new();
    }
    let Some(fingerprint) = device_matches.get(&computer.id) else {
        return Vec::new();
    };
    let matching_computers = computers
        .iter()
        .filter(|c| {
            !c.is_self
                && c.paired
                && device_matches.get(&c.id).map(String::as_str) == Some(fingerprint.as_str())
        })
        .count();
    if matching_computers != 1 {
        return Vec::new();
    }
    let devices: Vec<_> = trust
        .devices
        .iter()
        .filter(|device| device.fingerprint == *fingerprint)
        .collect();
    if devices.len() == 1 {
        devices
    } else {
        Vec::new()
    }
}

pub(crate) fn computer_rows<'a>(
    computers: &'a [Computer],
    trust: &'a RemoteTrust,
    device_matches: &HashMap<String, String>,
) -> Vec<ComputerRow<'a>> {
    let mut matched = HashSet::new();
    let mut rows = Vec::new();
    for computer in computers
        .iter()
        .filter(|c| c.is_self)
        .chain(computers.iter().filter(|c| !c.is_self))
    {
        let devices = incoming_devices(computer, computers, trust, device_matches);
        for device in &devices {
            matched.insert(&device.fingerprint);
        }
        let access = if computer.is_self {
            Access::This
        } else {
            match (!devices.is_empty(), computer.paired) {
                (true, true) => Access::Both,
                (true, false) => Access::Incoming,
                (false, true) => Access::Outgoing,
                (false, false) => Access::Unpaired,
            }
        };
        rows.push(ComputerRow {
            computer: Some(computer),
            devices,
            access,
        });
    }
    rows.extend(
        trust
            .devices
            .iter()
            .filter(|device| !matched.contains(&device.fingerprint))
            .map(|device| ComputerRow {
                computer: None,
                devices: vec![device],
                access: Access::Incoming,
            }),
    );
    rows
}

fn parse_route(value: Option<&str>) -> Option<RouteKind> {
    match value {
        Some("lan") => Some(RouteKind::Lan),
        Some("tailscale") => Some(RouteKind::Tailscale),
        Some("relay") => Some(RouteKind::Relay),
        _ => None,
    }
}

pub(crate) fn state(store: &Entity<crate::AppStore>, cx: &gpui::App) -> Entity<ClientState> {
    store.read(cx).remote_clients.clone()
}
