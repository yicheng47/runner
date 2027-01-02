use super::*;

pub(super) struct HigherRouteProbes {
    higher_targets: Vec<DialTarget>,
    next_probe: Option<Instant>,
    next_backoff_idx: usize,
    cancel: CancellationToken,
    task: Option<tokio::task::JoinHandle<Option<Box<InitialRoute>>>>,
}

impl HigherRouteProbes {
    pub(super) fn new(
        pending_higher: Option<InFlightHigherProbe>,
        higher_targets: Vec<DialTarget>,
        parent_cancel: &CancellationToken,
        relay_cooldown: &RelayCooldown,
        clock: &Clock,
    ) -> Self {
        let (next_probe, next_backoff_idx, cancel, task) =
            match (pending_higher, !higher_targets.is_empty()) {
                (Some(in_flight), true) => {
                    let (cancel_tok, task) = in_flight.take();
                    (None, 0usize, cancel_tok, task)
                }
                (dropped_probe, has_higher) => {
                    drop(dropped_probe);
                    let (next, next_idx) = if has_higher {
                        let (delay, next_idx) = higher_probe_delay(&higher_targets, 0, || {
                            relay_cooldown.remaining(clock.now())
                        });
                        (Some(Instant::now() + delay), next_idx)
                    } else {
                        (None, 1usize)
                    };
                    (next, next_idx, parent_cancel.child_token(), None)
                }
            };
        Self {
            higher_targets,
            next_probe,
            next_backoff_idx,
            cancel,
            task,
        }
    }

    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.next_probe
    }

    pub(super) fn has_task(&self) -> bool {
        self.task.is_some()
    }

    pub(super) fn task_mut(
        &mut self,
    ) -> Option<&mut tokio::task::JoinHandle<Option<Box<InitialRoute>>>> {
        self.task.as_mut()
    }

    pub(super) fn cancel_and_reset(&mut self, parent: &CancellationToken) -> bool {
        if let Some(task) = self.task.take() {
            self.cancel.cancel();
            task.abort();
            self.cancel = parent.child_token();
            true
        } else {
            false
        }
    }

    /// Never park an in-flight or unread speculative candidate across a pending write or
    /// claim-derived Viewport (a parked direct socket can miss its idle heartbeat before
    /// the protected reply settles).
    pub(super) fn cancel_for_pending_write(&mut self, parent: &CancellationToken) -> bool {
        if self.cancel_and_reset(parent) {
            self.next_probe = Some(Instant::now());
            true
        } else {
            false
        }
    }

    pub(super) fn on_network_refresh(&mut self, parent: &CancellationToken) {
        if !self.higher_targets.is_empty() {
            self.cancel_and_reset(parent);
            self.next_backoff_idx = 0;
            self.next_probe = Some(Instant::now());
        }
    }

    fn replace_and_reschedule_now(
        &mut self,
        next_higher: Vec<DialTarget>,
        parent: &CancellationToken,
    ) {
        self.higher_targets = next_higher;
        self.cancel_and_reset(parent);
        if self.higher_targets.is_empty() {
            self.next_probe = None;
        } else {
            self.next_backoff_idx = 0;
            self.next_probe = Some(Instant::now());
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn on_status_changed(
        &mut self,
        changed: std::result::Result<(), watch::error::RecvError>,
        status: &mut watch::Receiver<RemoteStatus>,
        active_route_kind: RouteKind,
        active_target: &DialTarget,
        relay_account_lost: impl Fn(&RemoteStatus) -> bool,
        last_status_identity: &mut (String, Option<String>, bool),
        client: &Client,
        fingerprint: &str,
        relay_fallback: Option<(&str, &str)>,
        handle: &Handle,
    ) -> Option<SessionOutcome> {
        let current = status.borrow_and_update().clone();
        if changed.is_err() {
            return Some(SessionOutcome::Lost(RouteError::protocol(
                "Remote account changed",
            )));
        }
        if active_route_kind == RouteKind::Relay {
            if relay_account_lost(&current) {
                let (_, higher) = client
                    .higher_route_targets(fingerprint, relay_fallback, active_target)
                    .await;
                if !higher.is_empty() {
                    return Some(SessionOutcome::RouteDisabled);
                }
                return Some(SessionOutcome::Lost(RouteError::protocol(
                    "Remote account changed",
                )));
            }
        } else {
            let next_identity = status_identity(&current);
            if next_identity != *last_status_identity {
                *last_status_identity = next_identity;
                let (active_allowed, next_higher) = client
                    .higher_route_targets(fingerprint, relay_fallback, active_target)
                    .await;
                if !active_allowed {
                    return Some(SessionOutcome::RouteDisabled);
                }
                if targets_changed(&next_higher, &self.higher_targets) {
                    self.replace_and_reschedule_now(next_higher, &handle.cancel);
                }
            }
        }
        None
    }

    pub(super) async fn on_route_priority_changed(
        &mut self,
        route_priority: &mut watch::Receiver<Vec<RouteKind>>,
        client: &Client,
        fingerprint: &str,
        relay_fallback: Option<(&str, &str)>,
        active_target: &DialTarget,
        handle: &Handle,
    ) -> Option<SessionOutcome> {
        let _ = route_priority.borrow_and_update();
        let (active_allowed, next_higher) = client
            .higher_route_targets(fingerprint, relay_fallback, active_target)
            .await;
        if !active_allowed {
            return Some(SessionOutcome::RouteDisabled);
        }
        self.replace_and_reschedule_now(next_higher, &handle.cancel);
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn on_policy_epoch_changed(
        &mut self,
        policy_epoch: &mut watch::Receiver<u64>,
        last_user_policy_epoch: &mut u64,
        client: &Client,
        fingerprint: &str,
        relay_fallback: Option<(&str, &str)>,
        active_target: &DialTarget,
        relay_cooldown: &RelayCooldown,
        handle: &Handle,
    ) -> Option<SessionOutcome> {
        let _ = policy_epoch.borrow_and_update();
        if client.is_computer_turned_off(fingerprint).await {
            return Some(SessionOutcome::TurnedOff);
        }
        let (active_allowed, next_higher) = client
            .higher_route_targets(fingerprint, relay_fallback, active_target)
            .await;
        if !active_allowed {
            return Some(SessionOutcome::RouteDisabled);
        }
        let cur_user_epoch = handle.user_policy_epoch();
        let user_changed = cur_user_epoch != *last_user_policy_epoch;
        *last_user_policy_epoch = cur_user_epoch;
        let higher_changed = targets_changed(&next_higher, &self.higher_targets);
        if user_changed {
            self.replace_and_reschedule_now(next_higher, &handle.cancel);
        } else if higher_changed {
            self.higher_targets = next_higher;
            self.cancel_and_reset(&handle.cancel);
            if self.higher_targets.is_empty() {
                self.next_probe = None;
            } else if self.next_probe.is_none() {
                let (delay, next_idx) = higher_probe_delay(&self.higher_targets, 0, || {
                    relay_cooldown.remaining(client.0.clock.now())
                });
                self.next_probe = Some(Instant::now() + delay);
                self.next_backoff_idx = next_idx;
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn start_scheduled_probe(
        &mut self,
        client: &Client,
        computer: &Computer,
        relay_fallback: Option<(&str, &str)>,
        active_route_kind: RouteKind,
        active_target: &DialTarget,
        relay_account_lost: impl Fn(&RemoteStatus) -> bool,
        last_user_policy_epoch: &mut u64,
        status: &watch::Receiver<RemoteStatus>,
        route_priority: &mut watch::Receiver<Vec<RouteKind>>,
        policy_epoch: &mut watch::Receiver<u64>,
        liveness_net: &watch::Receiver<u64>,
        network: &watch::Receiver<u64>,
        power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
        wake_released_rx: &watch::Receiver<u64>,
        relay_cooldown: &RelayCooldown,
        handle: &Handle,
        defer_power: bool,
        applied_sleep_gen: u64,
        admitted_sleep_gen: u64,
    ) -> Option<SessionOutcome> {
        self.next_probe = None;
        // Recheck current route policy even if its watch arm has not run yet.
        let cur_user_epoch = handle.user_policy_epoch();
        let policy_changed = route_priority.has_changed().unwrap_or(false)
            || cur_user_epoch != *last_user_policy_epoch;
        *last_user_policy_epoch = cur_user_epoch;
        let _ = route_priority.borrow_and_update();
        let _ = policy_epoch.borrow_and_update();
        let (active_allowed, fresh_higher) = client
            .higher_route_targets(&computer.fingerprint, relay_fallback, active_target)
            .await;
        if handle.cancel.is_cancelled() {
            return Some(SessionOutcome::Lost(RouteError::protocol(
                "Remote channel closed",
            )));
        }
        if !defer_power {
            let snap = *power_rx.borrow_and_update();
            if snap.sleeping || snap.last_sleep_gen > applied_sleep_gen {
                return Some(SessionOutcome::Power(snap));
            }
        }
        if client.is_computer_turned_off(&computer.fingerprint).await {
            return Some(SessionOutcome::TurnedOff);
        }
        if !active_allowed {
            if active_route_kind == RouteKind::Relay
                && fresh_higher.is_empty()
                && relay_account_lost(&status.borrow())
            {
                return Some(SessionOutcome::Lost(RouteError::protocol(
                    "Remote account changed",
                )));
            }
            return Some(SessionOutcome::RouteDisabled);
        }
        self.higher_targets = fresh_higher;
        if policy_changed {
            self.next_backoff_idx = 0;
        }
        if liveness_net.has_changed().unwrap_or(false)
            || network.has_changed().unwrap_or(false)
            || route_priority.has_changed().unwrap_or(false)
            || policy_epoch.has_changed().unwrap_or(false)
        {
            if !self.higher_targets.is_empty() {
                self.next_probe = Some(Instant::now());
            }
            return None;
        }
        match select_higher_probe_plan(
            &self.higher_targets,
            || relay_cooldown.remaining(client.0.clock.now()),
            self.next_backoff_idx,
        ) {
            Some(HigherProbePlan::WaitCooldown(rem)) => {
                self.next_probe = Some(Instant::now() + rem);
            }
            Some(HigherProbePlan::Probe {
                targets: probe_targets,
                next_retry_s,
            }) => {
                self.cancel = handle.cancel.child_token();
                self.task = Some(spawn_higher_route_probe(
                    client.clone(),
                    computer.fingerprint.clone(),
                    computer.name.clone(),
                    probe_targets,
                    next_retry_s,
                    relay_cooldown.clone(),
                    self.cancel.clone(),
                    power_rx.clone(),
                    wake_released_rx.clone(),
                    admitted_sleep_gen,
                ));
            }
            None => {}
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn finish_probe(
        &mut self,
        probed: std::result::Result<Option<Box<InitialRoute>>, tokio::task::JoinError>,
        client: &Client,
        fingerprint: &str,
        relay_fallback: Option<(&str, &str)>,
        active_target: &DialTarget,
        route_priority: &watch::Receiver<Vec<RouteKind>>,
        policy_epoch: &watch::Receiver<u64>,
        relay_cooldown: &RelayCooldown,
    ) -> Option<SessionOutcome> {
        self.task = None;
        if let Ok(Some(mut new_route)) = probed {
            let prio_before = route_priority.borrow().clone();
            let epoch_before = *policy_epoch.borrow();
            let (_, current_higher) = client
                .higher_route_targets(fingerprint, relay_fallback, active_target)
                .await;
            #[cfg(test)]
            {
                let gate = client
                    .0
                    .hooks
                    .probe_recheck_gate
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(gate) = gate {
                    gate.wait().await;
                }
            }
            let changed_during_recheck =
                *route_priority.borrow() != prio_before || *policy_epoch.borrow() != epoch_before;
            if client.is_computer_turned_off(fingerprint).await {
                let _ = new_route
                    .writer
                    .close(
                        CloseCode::Normal,
                        Instant::now() + Duration::from_millis(500),
                    )
                    .await;
                drop(new_route);
                return Some(SessionOutcome::TurnedOff);
            }
            if should_accept_probed_route(
                changed_during_recheck,
                &current_higher,
                &new_route.target,
            ) {
                return Some(SessionOutcome::Switched(new_route));
            }
            let _ = new_route
                .writer
                .close(
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(500),
                )
                .await;
            drop(new_route);
            #[cfg(test)]
            if let Some(notify) = client
                .0
                .hooks
                .probe_recheck_rejected
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                notify.notify_waiters();
            }
        }
        if !self.higher_targets.is_empty() {
            let (delay, next_idx) =
                higher_probe_delay(&self.higher_targets, self.next_backoff_idx, || {
                    relay_cooldown.remaining(client.0.clock.now())
                });
            self.next_backoff_idx = next_idx;
            self.next_probe = Some(Instant::now() + delay);
        }
        None
    }
}

impl Drop for HigherRouteProbes {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
