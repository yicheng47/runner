use super::*;

pub(super) enum Wake {
    Step(Input, Option<oneshot::Sender<Result<Reply, String>>>),
    IdentityRequest(ClientIdentityRequest),
    SocketLost(transport::Failure),
    PowerChanged,
    PairingWindowChanged,
    DirectStatusChanged,
    DirectAccepted(Box<direct_listener::AcceptedDirect>),
    DirectChannel(channels::Event),
    Probe,
    Trust(Box<channels::Completion>),
    TrustReceipt(Box<channels::SaveReceipt>),
    Channel(channels::Event),
    Continue,
    Closed,
}

pub(super) enum WakeDispatch {
    Continue,
    Exit,
    Step(Input, Option<oneshot::Sender<Result<Reply, String>>>),
}

pub(super) enum StepPowerAction {
    Proceed,
    Skip,
    Exit,
}

#[derive(Debug)]
pub(super) enum RelayCloseAction {
    PowerInterrupted,
    SocketLost(transport::Failure),
    FailureStep(transport::Failure),
}

pub(super) fn power_interrupted(
    socket_sleep_gen: Option<u64>,
    snap: liveness::PowerSnapshot,
    applied_sleep_gen: u64,
) -> bool {
    socket_sleep_gen.is_some_and(|g| g > applied_sleep_gen)
        || snap.sleeping
        || snap.last_sleep_gen > applied_sleep_gen
}

pub(super) fn classify_relay_close(code: u16, is_power_interrupted: bool) -> RelayCloseAction {
    let retry = remote::close_action(code);
    let authoritative_stop = matches!(retry, remote::Retry::Stop(_));
    if !authoritative_stop && is_power_interrupted {
        RelayCloseAction::PowerInterrupted
    } else {
        let failure = transport::Failure {
            retry,
            message: format!("Remote connection closed ({code})."),
            code: "unknown".into(),
        };
        if code == 1006 {
            RelayCloseAction::SocketLost(failure)
        } else {
            RelayCloseAction::FailureStep(failure)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn should_accept_direct_connection(
    identity_ready: bool,
    direct_config: &direct_config::DirectConfig,
    route: remote::RouteKind,
    machine_sleeping: bool,
    power_sleeping: bool,
    binding_cancelled: bool,
    now: tokio::time::Instant,
    deadline: tokio::time::Instant,
) -> bool {
    let route_enabled = identity_ready
        && match route {
            remote::RouteKind::Lan => direct_config.lan_enabled,
            remote::RouteKind::Tailscale => direct_config.tailscale_enabled,
            remote::RouteKind::Relay => false,
        };
    route_enabled && !machine_sleeping && !power_sleeping && !binding_cancelled && now < deadline
}

pub(super) fn should_serve_identity_request(
    reply_closed: bool,
    now: tokio::time::Instant,
    deadline: tokio::time::Instant,
    machine_sleeping: bool,
    power_sleeping: bool,
) -> bool {
    !reply_closed && now < deadline && !machine_sleeping && !power_sleeping
}

pub(super) fn is_authoritative_stop_input(input: &Input) -> bool {
    matches!(input, Input::Failure(f) if matches!(f.retry, remote::Retry::Stop(_)))
}

pub(super) fn needs_power_reconcile(
    snap: liveness::PowerSnapshot,
    applied_gen: u64,
    applied_sleep_gen: u64,
    machine_sleeping: bool,
) -> bool {
    snap.generation != applied_gen
        || snap.last_sleep_gen > applied_sleep_gen
        || snap.sleeping != machine_sleeping
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StepInputClass {
    pub(super) is_shutdown: bool,
    pub(super) is_authoritative_stop: bool,
    pub(super) is_retry: bool,
    pub(super) is_deadline: bool,
    pub(super) is_transport: bool,
}

impl StepInputClass {
    pub(super) fn classify(input: &Input) -> Self {
        let is_shutdown = matches!(input, Input::Command(Command::Shutdown));
        let is_command = matches!(input, Input::Command(_));
        let is_authoritative_stop = is_authoritative_stop_input(input);
        let is_retry = matches!(input, Input::Command(Command::Retry));
        let is_deadline = matches!(input, Input::Deadline);
        let is_transport = !is_command && !is_authoritative_stop && !is_deadline;
        Self {
            is_shutdown,
            is_authoritative_stop,
            is_retry,
            is_deadline,
            is_transport,
        }
    }
}

pub(super) fn can_use_retry_fast_path(
    class: StepInputClass,
    machine_can_retry: bool,
    snap: liveness::PowerSnapshot,
    applied_gen: u64,
) -> bool {
    class.is_retry && machine_can_retry && !snap.sleeping && snap.generation != applied_gen
}

pub(super) fn should_retire_input_after_power_reconcile(
    class: StepInputClass,
    sleep_gen_before: u64,
    applied_sleep_gen: u64,
    machine_sleeping: bool,
    power_sleeping: bool,
) -> bool {
    let retired_transport = applied_sleep_gen > sleep_gen_before;
    (class.is_transport && (retired_transport || machine_sleeping || power_sleeping))
        || (class.is_deadline && retired_transport)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn classify_relay_frame(
    frame: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
    socket: &Option<Relay>,
    writer: &Option<mpsc::Sender<Write>>,
    socket_close_handle: &Option<WriterCloseHandle>,
    power_rx: &watch::Receiver<liveness::PowerSnapshot>,
    applied_sleep_gen: u64,
    identity_state: &IdentityState,
    machine: &mut Machine,
    channels: &mut Option<channels::Channels>,
    direct_channels: &Option<channels::Channels>,
    trust_writes: &Arc<channels::TrustWrites>,
    inbox: &Inbox,
    linger: &Arc<crate::companion::LingerStore>,
    endpoint_provider: &channels::DirectEndpointProvider,
    route_usage_cb: &channels::RouteUsageRecorder,
    events: &crate::events::EventChannel,
    status_tx: &Snapshots,
) -> Wake {
    let is_power_interrupted = || {
        power_interrupted(
            socket_close_handle
                .as_ref()
                .map(WriterCloseHandle::sleep_gen),
            *power_rx.borrow(),
            applied_sleep_gen,
        )
    };
    match frame {
        Some(Ok(Message::Text(text))) => {
            let mut failure = None;
            if text.len() <= remote::MAX_CONTROL_SIZE
                && matches!(machine.status.state, remote::RemoteState::Connected { .. })
            {
                match serde_json::from_str::<remote::Control>(&text) {
                    Ok(remote::Control::ChannelOpen { channel }) => {
                        if !matches!(identity_state, IdentityState::Ready) {
                            let frames = [
                                Message::Binary(
                                    runner_core::companion::channel::wrap(
                                        channel,
                                        &runner_core::companion::channel::Reject::NoPin.frame(),
                                    )
                                    .into(),
                                ),
                                channels::close_message(channel),
                            ];
                            failure = send_frames(socket, frames).err();
                        } else {
                            let writes = trust_writes.clone();
                            let routes = channels.get_or_insert_with(|| {
                                let mut pool = channels::Channels::new(
                                    writes,
                                    inbox.companion.clone(),
                                    linger.clone(),
                                );
                                #[cfg(any(test, feature = "test-support"))]
                                if let Some(features) = &inbox.test_features {
                                    pool.features = features.clone();
                                }
                                pool.set_endpoint_provider(endpoint_provider.clone());
                                pool.set_route_usage_recorder(Some(route_usage_cb.clone()));
                                pool
                            });
                            if let Err(reason) = routes.open(channel, machine) {
                                let frames = [
                                    Message::Binary(
                                        runner_core::companion::channel::wrap(
                                            channel,
                                            &reason.frame(),
                                        )
                                        .into(),
                                    ),
                                    channels::close_message(channel),
                                ];
                                failure = send_frames(socket, frames).err();
                            }
                        }
                    }
                    Ok(remote::Control::ChannelClosed { channel }) => {
                        if let Some(routes) = channels {
                            routes.closed(channel);
                        }
                    }
                    _ => {}
                }
            }
            match failure {
                Some(_) if is_power_interrupted() => Wake::PowerChanged,
                Some(failure) => Wake::SocketLost(failure),
                None => Wake::Step(Input::Text(text.to_string()), None),
            }
        }
        Some(Ok(Message::Close(frame))) => {
            let code = frame.map(|f| u16::from(f.code)).unwrap_or(1006);
            match classify_relay_close(code, is_power_interrupted()) {
                RelayCloseAction::PowerInterrupted => Wake::PowerChanged,
                RelayCloseAction::SocketLost(failure) => {
                    log::info!("remote close: {code}");
                    Wake::SocketLost(failure)
                }
                RelayCloseAction::FailureStep(failure) => {
                    log::info!("remote close: {code}");
                    Wake::Step(Input::Failure(failure), None)
                }
            }
        }
        Some(Ok(Message::Ping(_))) => {
            if let Some(writer) = writer {
                let _ = writer.try_send(Write::Flush);
            }
            Wake::Step(Input::Frame, None)
        }
        Some(Ok(Message::Pong(_))) => Wake::Step(Input::Frame, None),
        Some(Ok(Message::Binary(bytes))) => {
            let mut lost = None;
            if let (Some(routes), Some((id, frame))) =
                (channels, runner_core::companion::channel::unwrap(&bytes))
            {
                if !routes.feed(id, frame) {
                    channels::sync_devices(machine, Some(routes), direct_channels.as_ref());
                    publish(machine, events, status_tx);
                    if let Err(failure) = send_frames(socket, [channels::close_message(id)]) {
                        lost = Some(failure);
                    }
                }
            }
            match lost {
                Some(_) if is_power_interrupted() => Wake::PowerChanged,
                Some(failure) => Wake::SocketLost(failure),
                None => Wake::Step(Input::Frame, None),
            }
        }
        Some(Ok(_)) => Wake::Step(Input::Frame, None),
        _ => {
            if is_power_interrupted() {
                Wake::PowerChanged
            } else {
                Wake::SocketLost(transport::Failure::network())
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_wake(
    wake: Wake,
    machine: &mut Machine,
    identity_state: &mut IdentityState,
    direct_config: &direct_config::DirectConfig,
    socket: &mut Option<Relay>,
    channels: &mut Option<channels::Channels>,
    direct_channels: &mut Option<channels::Channels>,
    direct_status_rx: &watch::Receiver<direct_listener::DirectListenerStatus>,
    power_rx: &watch::Receiver<liveness::PowerSnapshot>,
    applied_sleep_gen: u64,
    host_gate: &HostSleepGate,
    client: &transport::HttpClient,
    store: &Arc<dyn SecretStore>,
    root: &std::path::Path,
    events: &crate::events::EventChannel,
    status_tx: &Snapshots,
    clock: &Clock,
    trust_writes: &Arc<channels::TrustWrites>,
    inbox: &Inbox,
    linger: &Arc<crate::companion::LingerStore>,
    endpoint_provider: &channels::DirectEndpointProvider,
    route_usage_cb: &channels::RouteUsageRecorder,
    cancel: &CancellationToken,
) -> Result<WakeDispatch, String> {
    match wake {
        Wake::Closed => {
            if let Some(routes) = direct_channels {
                routes.clear();
            }
            close_relay(
                socket,
                host_gate,
                None,
                tokio::time::Instant::now() + Duration::from_secs(1),
            )
            .await;
            Ok(WakeDispatch::Exit)
        }
        Wake::Continue | Wake::PowerChanged => {
            inbox.pairing_window.recheck_expiry();
            Ok(WakeDispatch::Continue)
        }
        Wake::PairingWindowChanged => {
            machine.status.pairing_window = inbox.pairing_window.status();
            publish(machine, events, status_tx);
            Ok(WakeDispatch::Continue)
        }
        Wake::DirectStatusChanged => {
            let next_direct = direct_status_rx.borrow().clone();
            let prev_window = machine.status.pairing_window.clone();
            let direct_changed = machine.status.lan != next_direct.lan
                || machine.status.tailscale != next_direct.tailscale;
            if direct_changed {
                machine.status.lan = next_direct.lan;
                machine.status.tailscale = next_direct.tailscale;
            }
            reconcile_pairing_window(
                machine,
                direct_config,
                &inbox.pairing_window,
                root,
                trust_writes,
            )
            .await
            .map_err(String::from)?;
            if direct_changed || machine.status.pairing_window != prev_window {
                publish(machine, events, status_tx);
            }
            Ok(WakeDispatch::Continue)
        }
        Wake::IdentityRequest(req) => {
            if !should_serve_identity_request(
                req.reply.is_closed(),
                tokio::time::Instant::now(),
                req.deadline,
                machine.sleeping,
                power_rx.borrow().sleeping,
            ) {
                return Ok(WakeDispatch::Continue);
            }
            let result = if let Some(identity) = &machine.identity {
                if identity_state.unavailable_error().is_some() {
                    None
                } else {
                    identity
                        .host_key()
                        .ok()
                        .map(|key| (key, machine.identity_generation))
                }
            } else {
                let ensure = ensure_host_identity(
                    machine,
                    identity_state,
                    store,
                    trust_writes,
                    #[cfg(test)]
                    &inbox.hooks,
                );
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        if let Some(routes) = direct_channels {
                            routes.clear();
                        }
                        close_relay(
                            socket,
                            host_gate,
                            None,
                            tokio::time::Instant::now() + Duration::from_secs(1),
                        )
                        .await;
                        return Ok(WakeDispatch::Exit);
                    }
                    res = ensure => res.ok().map(|key| (key, machine.identity_generation)),
                }
            };
            let _ = req.reply.send(result);
            Ok(WakeDispatch::Continue)
        }
        Wake::DirectAccepted(conn) => {
            let conn = *conn;
            if should_accept_direct_connection(
                matches!(identity_state, IdentityState::Ready),
                direct_config,
                conn.route,
                machine.sleeping,
                power_rx.borrow().sleeping,
                conn.binding_cancel.is_cancelled(),
                tokio::time::Instant::now(),
                conn.deadline,
            ) {
                let writes = trust_writes.clone();
                let routes = direct_channels.get_or_insert_with(|| {
                    let mut pool =
                        channels::Channels::new(writes, inbox.companion.clone(), linger.clone());
                    #[cfg(any(test, feature = "test-support"))]
                    if let Some(features) = &inbox.test_features {
                        pool.features = features.clone();
                    }
                    pool.set_endpoint_provider(endpoint_provider.clone());
                    pool.set_route_usage_recorder(Some(route_usage_cb.clone()));
                    pool
                });
                routes.open_direct(conn, machine);
            }
            Ok(WakeDispatch::Continue)
        }
        Wake::DirectChannel(event) => {
            let changed = !matches!(
                event,
                channels::Event::Send { .. } | channels::Event::InstallationProof { .. }
            );
            if let Some(routes) = direct_channels {
                let _ = routes.handle(event, machine, &inbox.pairing_window, root, clock, events);
            }
            if changed {
                channels::sync_devices(machine, channels.as_ref(), direct_channels.as_ref());
                machine.status.pairing_window = inbox.pairing_window.status();
                publish(machine, events, status_tx);
            }
            Ok(WakeDispatch::Continue)
        }
        Wake::SocketLost(failure) => {
            invalidate_socket(client, socket);
            Ok(WakeDispatch::Step(Input::Failure(failure), None))
        }
        Wake::Probe => {
            if machine.sleeping || power_rx.borrow().sleeping {
                return Ok(WakeDispatch::Continue);
            }
            log::info!("remote: network or proxy change detected; refreshing HTTP clients");
            client.refresh();
            Ok(WakeDispatch::Step(Input::Probe, None))
        }
        Wake::Trust(completion) => {
            let completion = *completion;
            let outcome = trust_writes.complete_in_pools(
                completion,
                channels.as_mut(),
                direct_channels.as_mut(),
                machine,
                &inbox.pairing_window,
                root,
                events,
            );
            channels::sync_devices(machine, channels.as_ref(), direct_channels.as_ref());
            machine.status.pairing_window = inbox.pairing_window.status();
            publish(machine, events, status_tx);
            if outcome.private_match_changed {
                emit_device_matches_changed(events, &inbox.match_revision);
            }
            Ok(WakeDispatch::Continue)
        }
        Wake::TrustReceipt(receipt) => {
            let receipt = *receipt;
            let outcome = trust_writes.reconcile_receipt(&receipt, machine);
            if outcome.changed {
                channels::sync_devices(machine, channels.as_ref(), direct_channels.as_ref());
                publish(machine, events, status_tx);
            }
            if outcome.private_match_changed {
                emit_device_matches_changed(events, &inbox.match_revision);
            }
            Ok(WakeDispatch::Continue)
        }
        Wake::Channel(event) => {
            let changed = !matches!(
                event,
                channels::Event::Send { .. } | channels::Event::InstallationProof { .. }
            );
            let output = channels.as_mut().unwrap().handle(
                event,
                machine,
                &inbox.pairing_window,
                root,
                clock,
                events,
            );
            if changed {
                channels::sync_devices(machine, channels.as_ref(), direct_channels.as_ref());
                machine.status.pairing_window = inbox.pairing_window.status();
                publish(machine, events, status_tx);
            }
            match output.map(|frame| send_frames(socket, [frame])) {
                Some(Err(f)) => {
                    if power_interrupted(
                        socket.as_ref().map(|s| s.close_handle.sleep_gen()),
                        *power_rx.borrow(),
                        applied_sleep_gen,
                    ) {
                        return Ok(WakeDispatch::Continue);
                    }
                    invalidate_socket(client, socket);
                    Ok(WakeDispatch::Step(Input::Failure(f), None))
                }
                _ => Ok(WakeDispatch::Continue),
            }
        }
        Wake::Step(input, reply) => Ok(WakeDispatch::Step(input, reply)),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn reconcile_step_power(
    class: StepInputClass,
    machine: &mut Machine,
    socket: &mut Option<Relay>,
    channels: &mut Option<channels::Channels>,
    direct_channels: &mut Option<channels::Channels>,
    linger: &crate::companion::LingerStore,
    pending_start: &mut Option<oneshot::Sender<Result<Reply, String>>>,
    applied_gen: &mut u64,
    applied_sleep_gen: &mut u64,
    last_clock: &mut Option<(chrono::DateTime<Utc>, tokio::time::Instant)>,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &mut watch::Receiver<u64>,
    host_gate: &HostSleepGate,
    client: &transport::HttpClient,
    store: &Arc<dyn SecretStore>,
    root: &std::path::Path,
    events: &crate::events::EventChannel,
    status_tx: &Snapshots,
    clock: &Clock,
    trust_writes: &Arc<channels::TrustWrites>,
    cancel: &CancellationToken,
    #[cfg(test)] hooks: &TestHooks,
) -> Result<StepPowerAction, String> {
    if class.is_shutdown || class.is_authoritative_stop {
        return Ok(StepPowerAction::Proceed);
    }
    let sleep_gen_before = *applied_sleep_gen;
    let initial_snap = *power_rx.borrow();
    if can_use_retry_fast_path(class, machine.can_retry(), initial_snap, *applied_gen) {
        #[cfg(test)]
        if let Some(gate) = TestHooks::take(&hooks.retry_before_release_wait_gate) {
            gate.wait().await;
        }
        let mut ready = *wake_released_rx.borrow_and_update() >= initial_snap.generation;
        loop {
            let cur = *power_rx.borrow_and_update();
            if cur.sleeping || cur.generation != initial_snap.generation || ready {
                break;
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    close_relay(
                        socket,
                        host_gate,
                        None,
                        tokio::time::Instant::now() + Duration::from_secs(1),
                    )
                    .await;
                    return Ok(StepPowerAction::Exit);
                }
                changed = power_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
                changed = wake_released_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    ready = *wake_released_rx.borrow_and_update() >= initial_snap.generation;
                }
            }
        }
        let cur = *power_rx.borrow_and_update();
        if !cur.sleeping && cur.generation == initial_snap.generation && ready {
            if cur.last_sleep_gen > *applied_sleep_gen {
                if !step_power_input(
                    Input::Sleep,
                    Some((cur.last_sleep_gen, cur.close_deadline())),
                    *applied_sleep_gen,
                    machine,
                    socket,
                    channels,
                    direct_channels,
                    linger,
                    power_rx,
                    wake_released_rx,
                    host_gate,
                    client,
                    store,
                    root,
                    events,
                    status_tx,
                    clock,
                    trust_writes,
                    cancel,
                    #[cfg(test)]
                    hooks,
                )
                .await?
                {
                    return Ok(StepPowerAction::Exit);
                }
                if socket.is_some() {
                    close_relay(
                        socket,
                        host_gate,
                        Some(cur.last_sleep_gen),
                        cur.close_deadline(),
                    )
                    .await;
                } else {
                    host_gate.clear_active(Some(cur.last_sleep_gen), None);
                }
                *applied_sleep_gen = cur.last_sleep_gen;
                resolve_pending_start(machine, pending_start);
            }
            if machine.can_retry() {
                *applied_gen = cur.generation;
                *applied_sleep_gen = cur.last_sleep_gen;
                *last_clock = None;
                machine.wake_for_manual_command();
            } else if !reconcile_power(
                machine,
                socket,
                channels,
                direct_channels,
                linger,
                applied_gen,
                applied_sleep_gen,
                last_clock,
                power_rx,
                wake_released_rx,
                host_gate,
                client,
                store,
                root,
                events,
                status_tx,
                clock,
                trust_writes,
                cancel,
                #[cfg(test)]
                hooks,
            )
            .await?
            {
                return Ok(StepPowerAction::Exit);
            } else {
                resolve_pending_start(machine, pending_start);
            }
        } else if !reconcile_power(
            machine,
            socket,
            channels,
            direct_channels,
            linger,
            applied_gen,
            applied_sleep_gen,
            last_clock,
            power_rx,
            wake_released_rx,
            host_gate,
            client,
            store,
            root,
            events,
            status_tx,
            clock,
            trust_writes,
            cancel,
            #[cfg(test)]
            hooks,
        )
        .await?
        {
            return Ok(StepPowerAction::Exit);
        } else {
            resolve_pending_start(machine, pending_start);
        }
    } else if needs_power_reconcile(
        *power_rx.borrow(),
        *applied_gen,
        *applied_sleep_gen,
        machine.sleeping,
    ) {
        if !reconcile_power(
            machine,
            socket,
            channels,
            direct_channels,
            linger,
            applied_gen,
            applied_sleep_gen,
            last_clock,
            power_rx,
            wake_released_rx,
            host_gate,
            client,
            store,
            root,
            events,
            status_tx,
            clock,
            trust_writes,
            cancel,
            #[cfg(test)]
            hooks,
        )
        .await?
        {
            return Ok(StepPowerAction::Exit);
        }
        resolve_pending_start(machine, pending_start);
    }

    if should_retire_input_after_power_reconcile(
        class,
        sleep_gen_before,
        *applied_sleep_gen,
        machine.sleeping,
        power_rx.borrow().sleeping,
    ) {
        Ok(StepPowerAction::Skip)
    } else {
        Ok(StepPowerAction::Proceed)
    }
}

pub(super) fn resolve_pending_start(
    machine: &Machine,
    pending_start: &mut Option<oneshot::Sender<Result<Reply, String>>>,
) {
    let waiting_for_code =
        matches!(machine.status.state, remote::RemoteState::Off) && machine.deadline.is_some();
    if !waiting_for_code {
        if let Some(pending) = pending_start.take() {
            let _ = pending.send(Ok(Reply::Status(Box::new(machine.status.clone()))));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn reconcile_power(
    machine: &mut Machine,
    socket: &mut Option<Relay>,
    channels: &mut Option<channels::Channels>,
    direct_channels: &mut Option<channels::Channels>,
    linger: &crate::companion::LingerStore,
    applied_gen: &mut u64,
    applied_sleep_gen: &mut u64,
    last_clock: &mut Option<(chrono::DateTime<Utc>, tokio::time::Instant)>,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &mut watch::Receiver<u64>,
    host_gate: &HostSleepGate,
    client: &transport::HttpClient,
    store: &Arc<dyn SecretStore>,
    root: &std::path::Path,
    events: &crate::events::EventChannel,
    status_tx: &Snapshots,
    clock: &Clock,
    trust_writes: &Arc<channels::TrustWrites>,
    cancel: &CancellationToken,
    #[cfg(test)] hooks: &TestHooks,
) -> Result<bool, String> {
    loop {
        let snap = *power_rx.borrow_and_update();
        if snap.sleeping {
            if *applied_gen != snap.generation
                || *applied_sleep_gen < snap.last_sleep_gen
                || !machine.sleeping
                || socket.is_some()
                || direct_channels.as_ref().is_some_and(|c| !c.is_empty())
            {
                if let Some(routes) = direct_channels.as_mut() {
                    routes.clear();
                }
                if !step_power_input(
                    Input::Sleep,
                    Some((snap.last_sleep_gen, snap.close_deadline())),
                    *applied_sleep_gen,
                    machine,
                    socket,
                    channels,
                    direct_channels,
                    linger,
                    power_rx,
                    wake_released_rx,
                    host_gate,
                    client,
                    store,
                    root,
                    events,
                    status_tx,
                    clock,
                    trust_writes,
                    cancel,
                    #[cfg(test)]
                    hooks,
                )
                .await?
                {
                    return Ok(false);
                }
                if socket.is_some() {
                    close_relay(
                        socket,
                        host_gate,
                        Some(snap.last_sleep_gen),
                        snap.close_deadline(),
                    )
                    .await;
                } else {
                    host_gate.clear_active(Some(snap.last_sleep_gen), None);
                }
                *applied_gen = snap.generation;
                *applied_sleep_gen = snap.last_sleep_gen;
                *last_clock = None;
                host_gate.mark_parked(snap.generation);
                continue;
            }
            host_gate.mark_parked(snap.generation);
            return Ok(true);
        } else if snap.generation != *applied_gen
            || snap.last_sleep_gen > *applied_sleep_gen
            || machine.sleeping
        {
            if *wake_released_rx.borrow_and_update() < snap.generation {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        if let Some(routes) = direct_channels.as_mut() {
                            routes.clear();
                        }
                        close_relay(
                            socket,
                            host_gate,
                            None,
                            tokio::time::Instant::now() + Duration::from_secs(1),
                        )
                        .await;
                        return Ok(false);
                    }
                    changed = power_rx.changed() => {
                        if changed.is_err() {
                            return Ok(true);
                        }
                        continue;
                    }
                    changed = wake_released_rx.changed() => {
                        if changed.is_err() {
                            return Ok(true);
                        }
                        continue;
                    }
                }
            }
            let current = *power_rx.borrow_and_update();
            if current.sleeping || current.generation != snap.generation {
                continue;
            }
            if snap.last_sleep_gen > *applied_sleep_gen {
                if let Some(routes) = direct_channels.as_mut() {
                    routes.clear();
                }
                if !step_power_input(
                    Input::Sleep,
                    Some((snap.last_sleep_gen, snap.close_deadline())),
                    *applied_sleep_gen,
                    machine,
                    socket,
                    channels,
                    direct_channels,
                    linger,
                    power_rx,
                    wake_released_rx,
                    host_gate,
                    client,
                    store,
                    root,
                    events,
                    status_tx,
                    clock,
                    trust_writes,
                    cancel,
                    #[cfg(test)]
                    hooks,
                )
                .await?
                {
                    return Ok(false);
                }
                if socket.is_some() {
                    close_relay(
                        socket,
                        host_gate,
                        Some(snap.last_sleep_gen),
                        snap.close_deadline(),
                    )
                    .await;
                } else {
                    host_gate.clear_active(Some(snap.last_sleep_gen), None);
                }
                *applied_sleep_gen = snap.last_sleep_gen;
            }
            if !step_power_input(
                Input::Wake,
                None,
                *applied_sleep_gen,
                machine,
                socket,
                channels,
                direct_channels,
                linger,
                power_rx,
                wake_released_rx,
                host_gate,
                client,
                store,
                root,
                events,
                status_tx,
                clock,
                trust_writes,
                cancel,
                #[cfg(test)]
                hooks,
            )
            .await?
            {
                return Ok(false);
            }
            *applied_gen = snap.generation;
            *applied_sleep_gen = snap.last_sleep_gen;
            *last_clock = None;
            continue;
        } else {
            return Ok(true);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn step_power_input(
    input: Input,
    sleep_close: Option<(u64, tokio::time::Instant)>,
    applied_sleep_gen: u64,
    machine: &mut Machine,
    socket: &mut Option<Relay>,
    channels: &mut Option<channels::Channels>,
    direct_channels: &mut Option<channels::Channels>,
    linger: &crate::companion::LingerStore,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &watch::Receiver<u64>,
    host_gate: &HostSleepGate,
    client: &transport::HttpClient,
    store: &Arc<dyn SecretStore>,
    root: &std::path::Path,
    events: &crate::events::EventChannel,
    status_tx: &Snapshots,
    clock: &Clock,
    trust_writes: &Arc<channels::TrustWrites>,
    cancel: &CancellationToken,
    #[cfg(test)] hooks: &TestHooks,
) -> Result<bool, String> {
    let effects = apply_input(machine, input, clock, root, trust_writes)
        .await
        .map_err(|error| match error {
            ApplyError::Command(error) => error,
            ApplyError::Persistence(error) => error.into(),
        })?;
    let _ = channels::transition(channels, linger, machine, &effects, None);
    let completed = tokio::select! {
        result = perform(
            machine,
            effects,
            socket,
            client,
            store,
            root,
            events,
            status_tx,
            clock,
            trust_writes,
            host_gate,
            power_rx,
            wake_released_rx,
            applied_sleep_gen,
            sleep_close,
            #[cfg(test)]
            hooks,
        ) => Some(result),
        _ = cancel.cancelled() => None,
    };
    match completed {
        Some(Ok(_)) => {}
        Some(Err(err)) => return Err(err.into()),
        None => {
            if let Some(routes) = direct_channels.as_mut() {
                routes.clear();
            }
            close_relay(
                socket,
                host_gate,
                sleep_close.map(|(g, _)| g),
                sleep_close
                    .map(|(_, d)| d)
                    .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(1)),
            )
            .await;
            return Ok(false);
        }
    }
    if socket.is_none() {
        *channels = None;
    }
    channels::sync_devices(machine, channels.as_ref(), direct_channels.as_ref());
    publish(machine, events, status_tx);
    Ok(true)
}

pub(super) async fn wait_for_rpc_fence(
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &watch::Receiver<u64>,
) -> Option<liveness::PowerSnapshot> {
    let mut released_rx = wake_released_rx.clone();
    loop {
        let snap = *power_rx.borrow_and_update();
        if snap.sleeping {
            return None;
        }
        if *released_rx.borrow_and_update() >= snap.generation {
            return Some(snap);
        }
        tokio::select! {
            biased;
            changed = power_rx.changed() => {
                if changed.is_err() {
                    return None;
                }
            }
            changed = released_rx.changed() => {
                if changed.is_err() {
                    return None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::OnceLock;
    use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;
    use tokio_tungstenite::tungstenite::protocol::Role;
    use tokio_tungstenite::WebSocketStream;

    struct HostWakeFixture {
        root: tempfile::TempDir,
        store: Arc<dyn SecretStore>,
        machine: Machine,
        identity_state: IdentityState,
        direct_config: direct_config::DirectConfig,
        socket: Option<Relay>,
        channels: Option<channels::Channels>,
        direct_channels: Option<channels::Channels>,
        direct_status_rx: watch::Receiver<direct_listener::DirectListenerStatus>,
        power_tx: watch::Sender<liveness::PowerSnapshot>,
        power_rx: watch::Receiver<liveness::PowerSnapshot>,
        host_gate: Arc<HostSleepGate>,
        client: transport::HttpClient,
        events: crate::events::EventChannel,
        status_tx: Snapshots,
        clock: Clock,
        trust_writes: Arc<channels::TrustWrites>,
        inbox: Arc<Inbox>,
        linger: Arc<crate::companion::LingerStore>,
        endpoint_provider: channels::DirectEndpointProvider,
        route_usage_cb: channels::RouteUsageRecorder,
        cancel: CancellationToken,
    }

    impl Drop for HostWakeFixture {
        fn drop(&mut self) {
            self.cancel.cancel();
        }
    }

    impl HostWakeFixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let store: Arc<dyn SecretStore> = Arc::new(store::MemoryStore::default());
            let clock = Clock::default();
            let (mut machine, _) = Machine::restore_with_sleep(None, None, clock.now(), false);
            let identity = Identity::load_or_create(store.as_ref()).unwrap();
            machine.set_identity(Some(identity));
            let events = crate::events::EventChannel::new();
            let match_revision = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let status_tx = Snapshots {
                status: watch::channel(machine.status.clone()).0,
                trust: watch::channel(machine.trust()).0,
                match_revision: match_revision.clone(),
            };
            let cancel = CancellationToken::new();
            let client = transport::HttpClient::new();
            let signal = Arc::new(liveness::Signal::default());
            let watcher = liveness::Watcher::new_with_signal(signal.clone(), false);
            let (power_tx, power_rx) = watch::channel(liveness::PowerSnapshot::awake());
            let (_, wake_released_rx) = watch::channel(0u64);
            let host_gate = HostSleepGate::new();
            let direct_gate = direct_listener::DirectSleepGate::new();
            let (direct_listener_handle, direct_accepted_rx) =
                direct_listener::spawn_with_providers(
                    direct_listener::ListenerTarget {
                        lan_enabled: false,
                        tailscale_enabled: false,
                        port: remote::DEFAULT_DIRECT_PORT,
                    },
                    signal.clone(),
                    wake_released_rx.clone(),
                    direct_gate,
                    cancel.clone(),
                    Arc::new(|| Ok(Vec::new())),
                    Arc::new(|| Ok(Vec::new())),
                    Arc::new(|| {
                        Box::pin(async { direct_listener::TailscaleCliProbe::Disconnected })
                    }),
                );
            let direct_status_rx = direct_listener_handle.subscribe_status();
            let endpoint_provider = direct_listener_handle.endpoint_provider();
            let window_clock = clock.clone();
            let pairing_window =
                pairing_window::PairingWindow::with_now(Arc::new(move || window_clock.now()));
            let trust_writes = Arc::new(channels::TrustWrites::default());
            if let Some(host_pub) = machine.host_public_key() {
                trust_writes.set_host_identity(machine.identity_generation, &host_pub);
            }
            let (_, cmd_rx) = mpsc::channel(8);
            let (_, id_rx) = mpsc::channel(8);
            let inbox = Arc::new(Inbox {
                commands: tokio::sync::Mutex::new(cmd_rx),
                identity_requests: tokio::sync::Mutex::new(id_rx),
                watcher: tokio::sync::Mutex::new(watcher),
                signal,
                wake_released_rx,
                host_gate: host_gate.clone(),
                pairing_window,
                direct_listener: direct_listener_handle,
                direct_accepted: tokio::sync::Mutex::new(direct_accepted_rx),
                priority_tx: watch::channel(remote::RouteKind::default_priority()).0,
                companion: Arc::new(OnceLock::new()),
                client: OnceLock::new(),
                route_usage_recorder: Arc::new(OnceLock::new()),
                trust_writes: trust_writes.clone(),
                identity_generation: Arc::new(std::sync::atomic::AtomicU64::new(
                    machine.identity_generation,
                )),
                match_revision,
                reset_gate: ResetGate::new(),
                actor_ready: Arc::new(std::sync::atomic::AtomicBool::new(true)),
                actor_ready_tx: watch::channel(true).0,
                test_host_name: None,
                test_features: None,
                hooks: TestHooks::default(),
            });
            let direct_config = direct_config::DirectConfig {
                lan_enabled: true,
                tailscale_enabled: false,
                ..Default::default()
            };
            Self {
                root,
                store,
                machine,
                identity_state: IdentityState::Ready,
                direct_config,
                socket: None,
                channels: None,
                direct_channels: None,
                direct_status_rx,
                power_tx,
                power_rx,
                host_gate,
                client,
                events,
                status_tx,
                clock,
                trust_writes,
                inbox,
                linger: crate::companion::LingerStore::new(),
                endpoint_provider,
                route_usage_cb: Arc::new(|_| {}),
                cancel,
            }
        }

        async fn dispatch(&mut self, wake: Wake, applied_sleep_gen: u64) -> WakeDispatch {
            handle_wake(
                wake,
                &mut self.machine,
                &mut self.identity_state,
                &self.direct_config,
                &mut self.socket,
                &mut self.channels,
                &mut self.direct_channels,
                &self.direct_status_rx,
                &self.power_rx,
                applied_sleep_gen,
                &self.host_gate,
                &self.client,
                &self.store,
                self.root.path(),
                &self.events,
                &self.status_tx,
                &self.clock,
                &self.trust_writes,
                &self.inbox,
                &self.linger,
                &self.endpoint_provider,
                &self.route_usage_cb,
                &self.cancel,
            )
            .await
            .unwrap()
        }
    }

    async fn make_direct_accept(
        route: remote::RouteKind,
        deadline: tokio::time::Instant,
        binding_cancel: CancellationToken,
    ) -> direct_listener::AcceptedDirect {
        let (server, _client) = tokio::io::duplex(1024);
        let stream = WebSocketStream::from_raw_socket(
            Box::new(server) as Box<dyn transport::Connection>,
            Role::Server,
            None,
        )
        .await;
        let limiter = Arc::new(direct_listener::IpLimiter::default());
        let (open_guard, handshake_guard) = limiter
            .try_acquire(IpAddr::V4(Ipv4Addr::LOCALHOST))
            .unwrap();
        direct_listener::AcceptedDirect {
            stream,
            route,
            deadline,
            binding_cancel,
            open_guard,
            handshake_guard,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stale_trust_completions_and_receipts_are_ignored_across_identity_generation() {
        let mut fx = HostWakeFixture::new();
        let device_key = remote::HostKey::generate().unwrap();
        let pub_b64 = remote::encode_key(&device_key.public);
        let now = fx.clock.now();
        fx.machine.trust.devices.push(remote::PairedDevice {
            public_key: pub_b64.clone(),
            name: "client".into(),
            kind: remote::DeviceKind::Computer,
            paired_at: now,
            last_seen_at: now,
            connected: false,
            connected_route: None,
            fingerprint: remote::fingerprint(&device_key.public),
        });
        publish(&fx.machine, &fx.events, &fx.status_tx);

        let mut routes = channels::Channels::new(
            fx.trust_writes.clone(),
            fx.inbox.companion.clone(),
            fx.linger.clone(),
        );
        routes.open(7, &fx.machine).unwrap();
        let instance = routes.entry_instance(7).expect("opened channel instance");
        fx.channels = Some(routes);

        let old_gen = fx.machine.identity_generation;
        fx.machine.advance_identity_generation();
        let new_gen = fx.machine.identity_generation;
        assert!(new_gen > old_gen);

        let rev_before = fx
            .inbox
            .match_revision
            .load(std::sync::atomic::Ordering::Acquire);

        // 1. Stale SaveReceipt (old identity generation) must NOT remove current device or bump match_revision.
        let stale_receipt = channels::SaveReceipt {
            host_generation: old_gen,
            revision: 10,
            wrote_disk: true,
            private_match_changed: true,
            durable_revoked_keys: BTreeSet::from([pub_b64.clone()]),
            updated_revocations: None,
            updated_bindings: None,
            updated_extra: None,
        };
        assert!(matches!(
            fx.dispatch(Wake::TrustReceipt(Box::new(stale_receipt.clone())), 0)
                .await,
            WakeDispatch::Continue
        ));
        assert_eq!(fx.machine.trust.devices.len(), 1);
        assert_eq!(
            fx.inbox
                .match_revision
                .load(std::sync::atomic::Ordering::Acquire),
            rev_before
        );

        // 2. Stale Completion (otherwise valid AuthorizedStep::Reply matching the open channel/instance)
        //    must be rejected with BadHandshake solely because host_generation != identity_generation,
        //    and its carried stale receipt must not apply.
        let (stale_completion, stale_rx) = channels::Completion::test_reply(
            7,
            instance,
            old_gen,
            vec![1, 2, 3],
            Some(stale_receipt),
        );
        assert!(matches!(
            fx.dispatch(Wake::Trust(Box::new(stale_completion)), 0)
                .await,
            WakeDispatch::Continue
        ));
        assert!(matches!(
            stale_rx.await.unwrap(),
            channels::Decision::Reject(runner_core::companion::channel::Reject::BadHandshake)
        ));
        assert_eq!(fx.machine.trust.devices.len(), 1);
        assert_eq!(
            fx.inbox
                .match_revision
                .load(std::sync::atomic::Ordering::Acquire),
            rev_before
        );

        // 3. Holding every other gate equal, the same Reply completion stamped with new_gen succeeds.
        let (current_completion, current_rx) =
            channels::Completion::test_reply(7, instance, new_gen, vec![1, 2, 3], None);
        assert!(matches!(
            fx.dispatch(Wake::Trust(Box::new(current_completion)), 0)
                .await,
            WakeDispatch::Continue
        ));
        assert!(matches!(
            current_rx.await.unwrap(),
            channels::Decision::Reply(payload) if payload == [1, 2, 3]
        ));

        // 4. Current-generation SaveReceipt applies durable revocation and bumps match_revision.
        let current_receipt = channels::SaveReceipt {
            host_generation: new_gen,
            revision: 11,
            wrote_disk: true,
            private_match_changed: true,
            durable_revoked_keys: BTreeSet::from([pub_b64]),
            updated_revocations: None,
            updated_bindings: None,
            updated_extra: None,
        };
        assert!(matches!(
            fx.dispatch(Wake::TrustReceipt(Box::new(current_receipt)), 0)
                .await,
            WakeDispatch::Continue
        ));
        assert!(fx.machine.trust.devices.is_empty());
        assert_eq!(
            fx.inbox
                .match_revision
                .load(std::sync::atomic::Ordering::Acquire),
            rev_before + 1
        );
    }

    #[tokio::test(start_paused = true)]
    async fn late_direct_accepts_and_identity_requests_enforce_cancellation_deadlines_and_sleep() {
        let mut fx = HostWakeFixture::new();
        let now = tokio::time::Instant::now();

        // Cancelled binding is rejected.
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let conn = make_direct_accept(
            remote::RouteKind::Lan,
            now + Duration::from_secs(5),
            cancelled,
        )
        .await;
        assert!(matches!(
            fx.dispatch(Wake::DirectAccepted(Box::new(conn)), 0).await,
            WakeDispatch::Continue
        ));
        assert!(fx.direct_channels.is_none());

        // Expired deadline (including exact boundary `now == deadline`) is rejected.
        let conn = make_direct_accept(remote::RouteKind::Lan, now, CancellationToken::new()).await;
        assert!(matches!(
            fx.dispatch(Wake::DirectAccepted(Box::new(conn)), 0).await,
            WakeDispatch::Continue
        ));
        assert!(fx.direct_channels.is_none());

        // Disabled route (Tailscale disabled in fixture) is rejected.
        let conn = make_direct_accept(
            remote::RouteKind::Tailscale,
            now + Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await;
        assert!(matches!(
            fx.dispatch(Wake::DirectAccepted(Box::new(conn)), 0).await,
            WakeDispatch::Continue
        ));
        assert!(fx.direct_channels.is_none());

        // Sleeping host rejects direct accepts and ignores identity requests.
        fx.machine.sleeping = true;
        let conn = make_direct_accept(
            remote::RouteKind::Lan,
            now + Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await;
        assert!(matches!(
            fx.dispatch(Wake::DirectAccepted(Box::new(conn)), 0).await,
            WakeDispatch::Continue
        ));
        assert!(fx.direct_channels.is_none());

        let (id_tx, mut id_rx) = oneshot::channel();
        assert!(matches!(
            fx.dispatch(
                Wake::IdentityRequest(ClientIdentityRequest {
                    deadline: now + Duration::from_secs(5),
                    reply: id_tx,
                }),
                0,
            )
            .await,
            WakeDispatch::Continue
        ));
        assert!(id_rx.try_recv().is_err());

        // Recovery identity state also rejects direct accepts even when awake.
        fx.machine.sleeping = false;
        fx.identity_state = IdentityState::Recovery("corrupt".into());
        let conn = make_direct_accept(
            remote::RouteKind::Lan,
            now + Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await;
        assert!(matches!(
            fx.dispatch(Wake::DirectAccepted(Box::new(conn)), 0).await,
            WakeDispatch::Continue
        ));
        assert!(fx.direct_channels.is_none());

        // Awake + Ready + enabled + uncancelled + future deadline opens direct channel and serves identity.
        fx.identity_state = IdentityState::Ready;
        let (id_tx, id_rx) = oneshot::channel();
        assert!(matches!(
            fx.dispatch(
                Wake::IdentityRequest(ClientIdentityRequest {
                    deadline: now + Duration::from_secs(5),
                    reply: id_tx,
                }),
                0,
            )
            .await,
            WakeDispatch::Continue
        ));
        let (_, served_gen) = id_rx.await.unwrap().expect("host identity served");
        assert_eq!(served_gen, fx.machine.identity_generation);

        let conn = make_direct_accept(
            remote::RouteKind::Lan,
            now + Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await;
        assert!(matches!(
            fx.dispatch(Wake::DirectAccepted(Box::new(conn)), 0).await,
            WakeDispatch::Continue
        ));
        assert!(fx
            .direct_channels
            .as_ref()
            .is_some_and(|routes| !routes.is_empty()));
    }

    #[tokio::test(start_paused = true)]
    async fn socket_close_vs_applied_sleep_gen_and_input_retirement_preserve_authoritative_stops() {
        let mut fx = HostWakeFixture::new();

        // 1. Socket close with sleep_gen > applied_sleep_gen is PowerChanged for transient close
        //    (1006 / 1001 / EOF) but NEVER swallows an authoritative stop code (4001 / 4003).
        let (close_tx, _close_rx) = oneshot::channel();
        let (done_tx, _) = watch::channel(None);
        let dummy_task = tokio::spawn(async {});
        let close_handle = WriterCloseHandle::new(close_tx, dummy_task.abort_handle(), done_tx);
        close_handle.trigger_close(
            Some(2),
            CloseCode::Away,
            tokio::time::Instant::now() + Duration::from_secs(1),
            None,
        );
        let close_handle_opt = Some(close_handle);

        assert!(power_interrupted(
            close_handle_opt.as_ref().map(WriterCloseHandle::sleep_gen),
            *fx.power_rx.borrow(),
            1,
        ));
        assert!(!power_interrupted(
            close_handle_opt.as_ref().map(WriterCloseHandle::sleep_gen),
            *fx.power_rx.borrow(),
            2,
        ));

        let transient_close = classify_relay_frame(
            Some(Ok(Message::Close(Some(CloseFrame {
                code: CloseCode::Abnormal,
                reason: "".into(),
            })))),
            &fx.socket,
            &None,
            &close_handle_opt,
            &fx.power_rx,
            1,
            &fx.identity_state,
            &mut fx.machine,
            &mut fx.channels,
            &fx.direct_channels,
            &fx.trust_writes,
            &fx.inbox,
            &fx.linger,
            &fx.endpoint_provider,
            &fx.route_usage_cb,
            &fx.events,
            &fx.status_tx,
        );
        assert!(matches!(transient_close, Wake::PowerChanged));

        // Authoritative stop codes (4001 = InUseElsewhere, 4003 = Removed -> Retry::Stop) survive power_interrupted.
        for stop_code in [4001u16, 4003u16] {
            let auth_stop = classify_relay_frame(
                Some(Ok(Message::Close(Some(CloseFrame {
                    code: CloseCode::Library(stop_code),
                    reason: "stopped".into(),
                })))),
                &fx.socket,
                &None,
                &close_handle_opt,
                &fx.power_rx,
                1,
                &fx.identity_state,
                &mut fx.machine,
                &mut fx.channels,
                &fx.direct_channels,
                &fx.trust_writes,
                &fx.inbox,
                &fx.linger,
                &fx.endpoint_provider,
                &fx.route_usage_cb,
                &fx.events,
                &fx.status_tx,
            );
            assert!(matches!(
                auth_stop,
                Wake::Step(Input::Failure(f), None) if matches!(f.retry, remote::Retry::Stop(_))
            ));
        }

        // When applied_sleep_gen catches up (2 == 2) and host is awake, 1006 is SocketLost
        // and non-1006 non-stop (e.g. 1011) is FailureStep.
        let lost = classify_relay_frame(
            Some(Ok(Message::Close(Some(CloseFrame {
                code: CloseCode::Abnormal,
                reason: "".into(),
            })))),
            &fx.socket,
            &None,
            &close_handle_opt,
            &fx.power_rx,
            2,
            &fx.identity_state,
            &mut fx.machine,
            &mut fx.channels,
            &fx.direct_channels,
            &fx.trust_writes,
            &fx.inbox,
            &fx.linger,
            &fx.endpoint_provider,
            &fx.route_usage_cb,
            &fx.events,
            &fx.status_tx,
        );
        assert!(matches!(lost, Wake::SocketLost(_)));

        assert!(matches!(
            classify_relay_close(1011, false),
            RelayCloseAction::FailureStep(_)
        ));
        assert!(matches!(
            classify_relay_close(1011, true),
            RelayCloseAction::PowerInterrupted
        ));

        // 2. Wake::Probe is suppressed while sleeping and refreshes HTTP client while awake.
        let mut sleeping_snap = liveness::PowerSnapshot::awake();
        sleeping_snap.sleeping = true;
        sleeping_snap.generation = 3;
        sleeping_snap.last_sleep_gen = 3;
        fx.power_tx.send_replace(sleeping_snap);
        let gen_before = fx.client.generation();
        assert!(matches!(
            fx.dispatch(Wake::Probe, 2).await,
            WakeDispatch::Continue
        ));
        assert_eq!(fx.client.generation(), gen_before);

        fx.power_tx.send_replace(liveness::PowerSnapshot::awake());
        assert!(matches!(
            fx.dispatch(Wake::Probe, 2).await,
            WakeDispatch::Step(Input::Probe, None)
        ));
        assert!(fx.client.generation() > gen_before);

        // 3. Pre-step retirement rules across sleep generation advancement.
        assert!(should_retire_input_after_power_reconcile(
            StepInputClass::classify(&Input::Frame),
            1,
            2,
            false,
            false
        ));
        assert!(should_retire_input_after_power_reconcile(
            StepInputClass::classify(&Input::Deadline),
            1,
            2,
            false,
            false
        ));
        assert!(!should_retire_input_after_power_reconcile(
            StepInputClass::classify(&Input::Command(Command::Retry)),
            1,
            2,
            false,
            false
        ));
        assert!(!should_retire_input_after_power_reconcile(
            StepInputClass::classify(&Input::Failure(transport::Failure {
                retry: remote::Retry::Stop(remote::StopReason::Removed),
                message: "removed".into(),
                code: "unknown".into(),
            })),
            1,
            2,
            false,
            false
        ));
    }
}
