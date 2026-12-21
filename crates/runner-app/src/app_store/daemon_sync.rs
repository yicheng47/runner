use std::collections::HashSet;

use gpui::{AppContext as _, Context, EntityId, Task};
use runner_core::protocol::model::Runtime;

use super::AppStore;
use crate::app_settings::AppSettings;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum UsageSyncStep {
    Checked,
    Sidebar,
    Enabled,
}

fn desired_usage_runtimes(settings: &AppSettings) -> (Vec<Runtime>, Vec<Runtime>, Vec<Runtime>) {
    let enabled = settings.enabled_runtimes();
    let sidebar = settings.usage.sidebar_runtimes();
    let checked = settings
        .model_runtimes()
        .into_iter()
        .filter(|runtime| {
            settings
                .usage
                .checks(*runtime, settings.notifications.usage.near_limit)
        })
        .collect();
    (checked, sidebar, enabled)
}

/// Single app-wide serialized writer for `usage_set_checked`, `usage_set_sidebar`,
/// and `usage_set_enabled`.
///
/// Owned by `AppStore` (not individual windows) so closing a window cannot leave an
/// orphan publisher racing another window, and never dropped on disconnect so a running
/// RPC finishes before any post-reconnect publish begins.
#[derive(Default)]
pub(crate) struct UsageSyncCoordinator {
    pub(crate) confirmed_checked: Option<Vec<Runtime>>,
    pub(crate) confirmed_sidebar: Option<Vec<Runtime>>,
    pub(crate) confirmed_enabled: Option<Vec<Runtime>>,
    pub(crate) in_flight: bool,
    connection_epoch: u64,
    disconnected: bool,
    last_restart_revision: u64,
    pub(crate) task: Option<Task<()>>,
    #[cfg(test)]
    pub(crate) sync_gates: std::collections::VecDeque<crate::test_support::StagedReplyGate>,
}

/// Single app-wide serialized writer for the daemon's global `mission_grid_hint_set`.
///
/// Persistent across mission switches, route changes, and window closes so an earlier
/// mission's delayed RPC cannot overwrite a newer mission's size. Per-workspace change
/// detection suppresses unchanged background windows while still retrying failed
/// publishes and re-publishing across reconnects or eligibility changes.
#[derive(Default)]
pub(crate) struct GridHintCoordinator {
    pub(crate) confirmed: Option<(u16, u16)>,
    pub(crate) queued: Option<(EntityId, (u16, u16))>,
    in_flight_value: Option<(u16, u16)>,
    in_flight_epoch: u64,
    in_flight_publishers: Vec<EntityId>,
    pub(crate) in_flight: bool,
    connection_epoch: u64,
    disconnected: bool,
    last_restart_revision: u64,
    failed_publishers: HashSet<EntityId>,
    pub(crate) task: Option<Task<()>>,
    #[cfg(test)]
    pub(crate) gates: std::collections::VecDeque<crate::test_support::StagedReplyGate>,
}

impl AppStore {
    pub(crate) fn mark_daemon_disconnected_sync(&mut self) {
        self.usage_sync.disconnected = true;
        self.grid_hint.disconnected = true;
        self.invalidate_daemon_sync_coordinators();
    }

    pub(crate) fn mark_daemon_reconnected_sync(&mut self) {
        self.usage_sync.disconnected = false;
        self.grid_hint.disconnected = false;
        self.invalidate_daemon_sync_coordinators();
    }

    pub(crate) fn invalidate_daemon_sync_coordinators(&mut self) {
        self.launch_epoch
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.invalidate_usage_sync();
        self.invalidate_grid_hint_sync();
    }

    fn invalidate_usage_sync(&mut self) {
        self.usage_sync.confirmed_checked = None;
        self.usage_sync.confirmed_sidebar = None;
        self.usage_sync.confirmed_enabled = None;
        self.usage_sync.connection_epoch = self.usage_sync.connection_epoch.wrapping_add(1);
    }

    fn invalidate_grid_hint_sync(&mut self) {
        self.grid_hint.confirmed = None;
        self.grid_hint.queued = None;
        self.grid_hint.failed_publishers.clear();
        self.grid_hint.connection_epoch = self.grid_hint.connection_epoch.wrapping_add(1);
    }

    pub(crate) fn sync_usage_to_daemon(&mut self, cx: &mut Context<Self>) {
        if self.daemon_disconnected {
            if !self.usage_sync.disconnected {
                self.usage_sync.disconnected = true;
                self.invalidate_usage_sync();
            }
            return;
        }
        if self.usage_sync.disconnected {
            self.usage_sync.disconnected = false;
            self.invalidate_usage_sync();
        }
        if self.revisions.restart != self.usage_sync.last_restart_revision {
            self.usage_sync.last_restart_revision = self.revisions.restart;
            self.invalidate_usage_sync();
        }
        let (desired_checked, desired_sidebar, desired_enabled) =
            desired_usage_runtimes(&self.settings);
        let needs_checked = self.usage_sync.confirmed_checked.as_ref() != Some(&desired_checked);
        let needs_sidebar = self.usage_sync.confirmed_sidebar.as_ref() != Some(&desired_sidebar);
        let needs_enabled = self.usage_sync.confirmed_enabled.as_ref() != Some(&desired_enabled);
        if !self.usage_sync.in_flight && (needs_checked || needs_sidebar || needs_enabled) {
            self.start_usage_sync_loop(cx);
        }
    }

    fn start_usage_sync_loop(&mut self, cx: &mut Context<Self>) {
        self.usage_sync.in_flight = true;
        let initial_epoch = self.usage_sync.connection_epoch;
        let initial_settings_rev = self.revisions.settings;
        self.usage_sync.task = Some(cx.spawn(async move |weak, cx| {
            // Scoped to this drain so a transient RPC error cannot tight-loop here,
            // while a later independent store update still retries the failed field.
            let mut attempted_checked_for: Option<Vec<Runtime>> = None;
            let mut attempted_sidebar_for: Option<Vec<Runtime>> = None;
            let mut attempted_enabled_for: Option<Vec<Runtime>> = None;
            let mut last_drain_epoch = initial_epoch;
            let mut last_drain_settings_rev = initial_settings_rev;
            loop {
                let next = weak
                    .update(cx, |this, _| {
                        if this.daemon_disconnected {
                            if !this.usage_sync.disconnected {
                                this.usage_sync.disconnected = true;
                                this.invalidate_usage_sync();
                            }
                            this.usage_sync.in_flight = false;
                            this.usage_sync.task = None;
                            return None;
                        }
                        if this.usage_sync.disconnected {
                            this.usage_sync.disconnected = false;
                            this.invalidate_usage_sync();
                        }
                        if this.revisions.restart != this.usage_sync.last_restart_revision {
                            this.usage_sync.last_restart_revision = this.revisions.restart;
                            this.invalidate_usage_sync();
                        }
                        let epoch = this.usage_sync.connection_epoch;
                        let settings_rev = this.revisions.settings;
                        if epoch != last_drain_epoch || settings_rev != last_drain_settings_rev {
                            last_drain_epoch = epoch;
                            last_drain_settings_rev = settings_rev;
                            attempted_checked_for = None;
                            attempted_sidebar_for = None;
                            attempted_enabled_for = None;
                        }
                        let (desired_checked, desired_sidebar, desired_enabled) =
                            desired_usage_runtimes(&this.settings);
                        let step_and_target = if this.usage_sync.confirmed_checked.as_ref()
                            != Some(&desired_checked)
                            && attempted_checked_for.as_ref() != Some(&desired_checked)
                        {
                            Some((UsageSyncStep::Checked, desired_checked))
                        } else if this.usage_sync.confirmed_sidebar.as_ref()
                            != Some(&desired_sidebar)
                            && attempted_sidebar_for.as_ref() != Some(&desired_sidebar)
                        {
                            Some((UsageSyncStep::Sidebar, desired_sidebar))
                        } else if this.usage_sync.confirmed_enabled.as_ref()
                            != Some(&desired_enabled)
                            && attempted_enabled_for.as_ref() != Some(&desired_enabled)
                        {
                            Some((UsageSyncStep::Enabled, desired_enabled))
                        } else {
                            None
                        };
                        let Some((step, target)) = step_and_target else {
                            this.usage_sync.in_flight = false;
                            this.usage_sync.task = None;
                            return None;
                        };
                        #[cfg(test)]
                        let gate = this.usage_sync.sync_gates.pop_front();
                        Some((
                            this.client.clone(),
                            step,
                            target,
                            epoch,
                            settings_rev,
                            #[cfg(test)]
                            gate,
                        ))
                    })
                    .ok()
                    .flatten();
                #[cfg(test)]
                let Some((client, step, target, epoch, settings_rev, gate)) = next
                else {
                    break;
                };
                #[cfg(not(test))]
                let Some((client, step, target, epoch, settings_rev)) = next
                else {
                    break;
                };
                let send_target = target.clone();
                let outcome = cx
                    .background_spawn(async move {
                        #[cfg(test)]
                        let _ack = match gate {
                            Some(gate) => Some(gate.wait().await),
                            None => None,
                        };
                        match step {
                            UsageSyncStep::Checked => client
                                .usage_set_checked(send_target.clone())
                                .ok()
                                .map(|()| (send_target, false)),
                            UsageSyncStep::Sidebar => client
                                .usage_set_sidebar(send_target.clone())
                                .ok()
                                .map(|()| (send_target, false)),
                            UsageSyncStep::Enabled => client
                                .usage_set_enabled(send_target.clone())
                                .ok()
                                .map(|changed| (send_target, changed)),
                        }
                    })
                    .await;
                let alive = weak
                    .update(cx, |this, cx| {
                        if this.usage_sync.connection_epoch == epoch {
                            let same_settings = this.revisions.settings == settings_rev;
                            match step {
                                UsageSyncStep::Checked => {
                                    if same_settings {
                                        attempted_checked_for = Some(target);
                                    }
                                    this.usage_sync.confirmed_checked = outcome.map(|(r, _)| r);
                                }
                                UsageSyncStep::Sidebar => {
                                    if same_settings {
                                        attempted_sidebar_for = Some(target);
                                    }
                                    this.usage_sync.confirmed_sidebar = outcome.map(|(r, _)| r);
                                }
                                UsageSyncStep::Enabled => {
                                    if same_settings {
                                        attempted_enabled_for = Some(target);
                                    }
                                    match outcome {
                                        Some((r, changed)) => {
                                            this.usage_sync.confirmed_enabled = Some(r);
                                            if changed {
                                                this.revisions.activity =
                                                    this.revisions.activity.wrapping_add(1);
                                                cx.notify();
                                            }
                                        }
                                        None => {
                                            this.usage_sync.confirmed_enabled = None;
                                        }
                                    }
                                }
                            }
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    pub(crate) fn sync_mission_grid_hint_for_workspace(
        &mut self,
        publisher: EntityId,
        cols: u16,
        rows: u16,
        last_sent: Option<((u16, u16), u64)>,
        cx: &mut Context<Self>,
    ) -> Option<((u16, u16), u64)> {
        if self.daemon_disconnected {
            if !self.grid_hint.disconnected {
                self.grid_hint.disconnected = true;
                self.invalidate_grid_hint_sync();
            }
            return None;
        }
        if self.grid_hint.disconnected {
            self.grid_hint.disconnected = false;
            self.invalidate_grid_hint_sync();
        }
        if self.revisions.restart != self.grid_hint.last_restart_revision {
            self.grid_hint.last_restart_revision = self.revisions.restart;
            self.invalidate_grid_hint_sync();
        }
        let epoch = self.grid_hint.connection_epoch;
        let target = (cols, rows);
        let needs_retry = self.grid_hint.failed_publishers.contains(&publisher);
        if !needs_retry && last_sent == Some((target, epoch)) {
            return last_sent;
        }
        // Any accepted measurement supersedes earlier failed-publish retries,
        // even while this newer write is still queued or in flight.
        self.grid_hint.failed_publishers.clear();
        let already_confirmed =
            !self.grid_hint.in_flight && self.grid_hint.confirmed == Some(target);
        let already_in_flight = self.grid_hint.in_flight
            && self.grid_hint.queued.is_none()
            && self.grid_hint.in_flight_value == Some(target)
            && self.grid_hint.in_flight_epoch == epoch;
        if already_in_flight {
            if !self.grid_hint.in_flight_publishers.contains(&publisher) {
                self.grid_hint.in_flight_publishers.push(publisher);
            }
        } else if !already_confirmed {
            self.grid_hint.queued = Some((publisher, target));
            if !self.grid_hint.in_flight {
                self.start_grid_hint_loop(cx);
            }
        }
        Some((target, epoch))
    }

    fn start_grid_hint_loop(&mut self, cx: &mut Context<Self>) {
        self.grid_hint.in_flight = true;
        self.grid_hint.task = Some(cx.spawn(async move |weak, cx| loop {
            let next = weak
                .update(cx, |this, _| {
                    if this.daemon_disconnected {
                        if !this.grid_hint.disconnected {
                            this.grid_hint.disconnected = true;
                            this.invalidate_grid_hint_sync();
                        }
                        this.grid_hint.in_flight = false;
                        this.grid_hint.in_flight_value = None;
                        this.grid_hint.in_flight_publishers.clear();
                        this.grid_hint.task = None;
                        return None;
                    }
                    if this.grid_hint.disconnected {
                        this.grid_hint.disconnected = false;
                        this.invalidate_grid_hint_sync();
                    }
                    if this.revisions.restart != this.grid_hint.last_restart_revision {
                        this.grid_hint.last_restart_revision = this.revisions.restart;
                        this.invalidate_grid_hint_sync();
                    }
                    let Some((publisher, (cols, rows))) = this.grid_hint.queued.take() else {
                        this.grid_hint.in_flight = false;
                        this.grid_hint.in_flight_value = None;
                        this.grid_hint.in_flight_publishers.clear();
                        this.grid_hint.task = None;
                        return None;
                    };
                    if this.grid_hint.confirmed == Some((cols, rows)) {
                        this.grid_hint.in_flight = false;
                        this.grid_hint.in_flight_value = None;
                        this.grid_hint.in_flight_publishers.clear();
                        this.grid_hint.task = None;
                        return None;
                    }
                    let epoch = this.grid_hint.connection_epoch;
                    this.grid_hint.in_flight_value = Some((cols, rows));
                    this.grid_hint.in_flight_epoch = epoch;
                    this.grid_hint.in_flight_publishers.clear();
                    this.grid_hint.in_flight_publishers.push(publisher);
                    #[cfg(test)]
                    let gate = this.grid_hint.gates.pop_front();
                    Some((
                        this.client.clone(),
                        cols,
                        rows,
                        epoch,
                        #[cfg(test)]
                        gate,
                    ))
                })
                .ok()
                .flatten();
            #[cfg(test)]
            let Some((client, cols, rows, epoch, gate)) = next
            else {
                break;
            };
            #[cfg(not(test))]
            let Some((client, cols, rows, epoch)) = next
            else {
                break;
            };
            let ok = cx
                .background_spawn(async move {
                    #[cfg(test)]
                    let _ack = match gate {
                        Some(gate) => Some(gate.wait().await),
                        None => None,
                    };
                    client.mission_grid_hint_set(cols, rows).is_ok()
                })
                .await;
            let alive = weak
                .update(cx, |this, _| {
                    let publishers = std::mem::take(&mut this.grid_hint.in_flight_publishers);
                    this.grid_hint.in_flight_value = None;
                    if this.grid_hint.connection_epoch == epoch {
                        if ok {
                            this.grid_hint.confirmed = Some((cols, rows));
                            this.grid_hint.failed_publishers.clear();
                        } else {
                            this.grid_hint.confirmed = None;
                            if this.grid_hint.queued.is_none() {
                                this.grid_hint.failed_publishers.extend(publishers);
                            }
                        }
                    }
                })
                .is_ok();
            if !alive {
                break;
            }
        }));
    }
}
