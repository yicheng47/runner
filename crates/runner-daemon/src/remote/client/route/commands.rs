use super::{probes::HigherRouteProbes, *};

pub(super) enum WriterStep {
    Sent,
    Idle,
    Outcome(SessionOutcome),
}

pub(super) fn closed_writer_outcome(
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    writer_close: &WriterCloseHandle,
    applied_sleep_gen: u64,
    message: &'static str,
) -> SessionOutcome {
    let snap = *power_rx.borrow_and_update();
    if writer_close.sleep_gen() > applied_sleep_gen
        || snap.sleeping
        || snap.last_sleep_gen > applied_sleep_gen
    {
        SessionOutcome::Power(snap)
    } else {
        SessionOutcome::Lost(RouteError::transport(message))
    }
}

/// Emit at most one ordered frame on the single writer permit:
/// 1. Sleep fence check on `writer_close.sleep_gen()`.
/// 2. Pending refresh probe WebSocket ping.
/// 3. Coalesced terminal viewport (only when idle + credit available).
/// 4. Latest stream priority hint.
/// 5. Next framed encrypted record from `session.frame()`.
#[allow(clippy::too_many_arguments)]
pub(super) fn send_next_writer_frame(
    permit: mpsc::Permit<'_, Frame>,
    session: &mut Session,
    probe: &mut Probe,
    handle: &Handle,
    client: &Client,
    computer: &Computer,
    terminals: &mut terminal::Terminals,
    commands: &mpsc::Receiver<QueuedCommand>,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    writer_close: &WriterCloseHandle,
    applied_sleep_gen: u64,
) -> WriterStep {
    if writer_close.sleep_gen() > applied_sleep_gen {
        return WriterStep::Outcome(SessionOutcome::Power(*power_rx.borrow_and_update()));
    }
    if probe.take_ping() {
        permit.send(Frame {
            message: Message::Ping(Vec::new().into()),
            completion: None,
        });
        return WriterStep::Sent;
    }
    if let Err(err) = session.viewport(handle, terminals, commands) {
        return WriterStep::Outcome(SessionOutcome::Lost(err.into()));
    }
    session.queue_stream_priority(
        handle,
        client,
        &computer.fingerprint,
        computer.relay_host_id.as_deref(),
        &computer.relay_host_aliases,
    );
    match session.frame() {
        Ok(Some(frame)) => {
            permit.send(frame);
            WriterStep::Sent
        }
        Ok(None) => WriterStep::Idle,
        Err(err) => WriterStep::Outcome(SessionOutcome::Lost(err.into())),
    }
}

/// Drain any earlier accepted current-generation terminal input into the route's outgoing
/// FIFO before enqueueing `terminalPasteUploads`.
pub(super) fn drain_current_generation_inputs(
    inputs: &mut mpsc::UnboundedReceiver<Input>,
    session: &mut Session,
    handle: &Handle,
) {
    let current_gen = handle.generation();
    while let Ok(pending_input) = inputs.try_recv() {
        if pending_input.generation == current_gen {
            let _ = session.input(pending_input, handle);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_session_command(
    queued: QueuedCommand,
    admitted_sleep_gen: u64,
    session: &mut Session,
    terminals: &mut terminal::Terminals,
    followers: &mut HashSet<u64>,
    inputs: &mut mpsc::UnboundedReceiver<Input>,
    probes: &mut HigherRouteProbes,
    client: &Client,
    handle: &Handle,
) -> Option<SessionOutcome> {
    let stale_sleep = queued.admitted_sleep_gen < admitted_sleep_gen;
    match queued.command {
        Command::Request(..)
        | Command::Overview { .. }
        | Command::Claim { .. }
        | Command::Follow(..)
        | Command::Attach(..)
        | Command::Detach(..) => handle_control_command(
            queued.command,
            stale_sleep,
            session,
            terminals,
            followers,
            probes,
            client,
            handle,
        ),
        Command::BeginUpload { .. }
        | Command::UploadRequest { .. }
        | Command::AttachmentFetch { .. }
        | Command::CommitMissionPost { .. }
        | Command::CommitTerminalPaste { .. }
        | Command::CancelUpload { .. } => {
            handle_upload_command(
                queued.command,
                stale_sleep,
                session,
                terminals,
                inputs,
                probes,
                client,
                handle,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_control_command(
    command: Command,
    stale_sleep: bool,
    session: &mut Session,
    terminals: &mut terminal::Terminals,
    followers: &mut HashSet<u64>,
    probes: &mut HigherRouteProbes,
    client: &Client,
    handle: &Handle,
) -> Option<SessionOutcome> {
    #[cfg(not(test))]
    let _ = client;
    match command {
        Command::Request(message, reply, guard) => {
            terminals.viewport(&message);
            if stale_sleep {
                let _ = reply.send(Err(SLEEPING_ERROR.to_owned().into()));
            } else {
                if session.admit_request(message, reply, guard) {
                    probes.cancel_for_pending_write(&handle.cancel);
                }
                #[cfg(test)]
                if let Some(notify) = client
                    .0
                    .hooks
                    .request_sent
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                {
                    notify.notify_one();
                }
            }
        }
        Command::Overview { owner, reply } => {
            if stale_sleep {
                let _ = reply.send(Err(SLEEPING_ERROR.to_owned().into()));
            } else {
                let joined = session.explicit_overview(owner, handle.next_id(), reply);
                #[cfg(test)]
                {
                    let slot = if joined {
                        &client.0.hooks.shared_overview_joined
                    } else {
                        &client.0.hooks.explicit_overview_sent
                    };
                    if let Some(notify) = slot.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                        notify.notify_one();
                    }
                }
                let _ = joined;
            }
        }
        Command::Claim {
            session: target,
            cols,
            rows,
            cell_width,
            cell_height,
            reply,
        } => {
            if stale_sleep {
                let _ = reply.send(Err(SLEEPING_ERROR.to_owned().into()));
            } else {
                terminals.claim(
                    target,
                    cols,
                    rows,
                    cell_width,
                    cell_height,
                    reply,
                    session,
                    handle,
                );
            }
        }
        Command::Follow(owner, follow) => {
            if follow {
                if followers.insert(owner) {
                    if let Err(err) = session.overview(handle.next_id(), HashSet::from([owner])) {
                        return Some(SessionOutcome::Lost(err.into()));
                    }
                }
            } else {
                followers.remove(&owner);
                session.revoke_shareable_owner(owner);
            }
        }
        Command::Attach(config, reply) => {
            if stale_sleep {
                let _ = reply.send(Err(SLEEPING_ERROR.to_owned()));
            } else if let Err(err) = terminals.attach(config, reply, session, handle) {
                return Some(SessionOutcome::Lost(err.into()));
            }
        }
        Command::Detach(target, subscriber) => {
            if let Err(err) = terminals.detach(&target, subscriber, session, handle) {
                return Some(SessionOutcome::Lost(err.into()));
            }
        }
        _ => unreachable!("upload commands are dispatched to handle_upload_command"),
    }
    None
}

#[allow(clippy::too_many_arguments)]
async fn handle_upload_command(
    command: Command,
    stale_sleep: bool,
    session: &mut Session,
    terminals: &mut terminal::Terminals,
    inputs: &mut mpsc::UnboundedReceiver<Input>,
    probes: &mut HigherRouteProbes,
    client: &Client,
    handle: &Handle,
) -> Option<SessionOutcome> {
    #[cfg(not(test))]
    let _ = client;
    match command {
        Command::BeginUpload {
            generation,
            terminal_session,
            required_features,
            reply,
        } => {
            if stale_sleep || generation != handle.generation() {
                let _ = reply.send(Err(
                    runner_core::attachments::RemoteUploadError::Disconnected,
                ));
            } else if !supports_all_features(&session.features, required_features) {
                let _ = reply.send(Err(
                    runner_core::attachments::RemoteUploadError::HostUpdateRequired,
                ));
            } else {
                let control_watch = match terminal_session.as_deref() {
                    Some(sess) => terminals.watch_controlled_terminal(sess).map(Some),
                    None => Ok(None),
                };
                match control_watch {
                    Ok(control_cancel) => {
                        let guard = session.active_write();
                        probes.cancel_for_pending_write(&handle.cancel);
                        let _ = reply.send(Ok(UploadRouteSession {
                            _guard: guard,
                            outgoing_bytes: session.outgoing_bytes_tx.subscribe(),
                            control_cancel,
                            session_closed: session.session_closed.clone(),
                        }));
                    }
                    Err(err) => {
                        let _ = reply.send(Err(err));
                    }
                }
            }
        }
        Command::UploadRequest {
            generation,
            message,
            deadline,
            cancel,
            headroom_bytes,
            reply,
        } => {
            if stale_sleep || generation != handle.generation() {
                let _ = reply.send(UploadAdmit::Rejected(
                    runner_core::protocol::ClientError::upload(
                        runner_core::attachments::RemoteUploadError::Disconnected,
                    ),
                ));
            } else if session.upload_request(message, deadline, cancel, headroom_bytes, reply) {
                probes.cancel_for_pending_write(&handle.cancel);
            }
        }
        Command::AttachmentFetch {
            generation,
            request,
            deadline,
            cancel,
            headroom_bytes,
            reply,
        } => {
            if stale_sleep || generation != handle.generation() {
                let _ = reply.send(UploadAdmit::Rejected(
                    runner_core::protocol::ClientError::msg(
                        "Remote connection dropped during download.",
                    ),
                ));
            } else {
                session.upload_request_inner(
                    c::ClientMessage::AttachmentFetch(request),
                    deadline,
                    cancel,
                    headroom_bytes,
                    false,
                    reply,
                );
            }
        }
        Command::CommitMissionPost {
            generation,
            mission,
            to,
            text,
            uploads,
            request_id,
            deadline,
            cancel,
            commit_state,
            reply,
        } => {
            if stale_sleep || generation != handle.generation() {
                let _ = reply.send(CommitReply::PreDispatch(
                    runner_core::attachments::RemoteUploadError::Disconnected,
                ));
            } else if session.commit_mission_post(
                mission,
                to,
                text,
                uploads,
                request_id,
                deadline,
                cancel,
                commit_state,
                reply,
            ) {
                probes.cancel_for_pending_write(&handle.cancel);
            }
        }
        Command::CommitTerminalPaste {
            generation,
            session: target_session,
            uploads,
            request_id,
            deadline,
            cancel,
            commit_state,
            reply,
        } => {
            if stale_sleep || generation != handle.generation() {
                let _ = reply.send(CommitReply::PreDispatch(
                    runner_core::attachments::RemoteUploadError::Disconnected,
                ));
            } else if let Err(err) = terminals.check_controlled_terminal(&target_session) {
                let _ = reply.send(CommitReply::PreDispatch(err));
            } else {
                #[cfg(test)]
                {
                    let gate = client
                        .0
                        .hooks
                        .route_before_commit_drain_gate
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                }
                drain_current_generation_inputs(inputs, session, handle);
                if session.commit_terminal_paste(
                    target_session,
                    uploads,
                    request_id,
                    deadline,
                    cancel,
                    commit_state,
                    reply,
                ) {
                    probes.cancel_for_pending_write(&handle.cancel);
                }
            }
        }
        Command::CancelUpload {
            generation,
            upload_id,
        } => {
            if !stale_sleep
                && generation == handle.generation()
                && session.features.contains(c::UPLOAD_FEATURE)
            {
                session.purge_cancelled_outgoing();
                let _ = session.queue(c::ClientMessage::UploadCancel(c::UploadCancelRequest {
                    id: handle.next_id(),
                    upload_id,
                }));
            }
        }
        _ => unreachable!("control commands are dispatched to handle_control_command"),
    }
    None
}
