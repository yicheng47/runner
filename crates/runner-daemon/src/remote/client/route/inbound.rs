use super::{commands::closed_writer_outcome, *};

pub(super) enum InboundAction {
    Continue,
    Outcome(SessionOutcome),
}

pub(super) fn handle_writer_exit(
    result: std::result::Result<
        std::result::Result<WriterExit, RouteError>,
        tokio::task::JoinError,
    >,
    handle: &Handle,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    writer_close: &WriterCloseHandle,
    applied_sleep_gen: u64,
) -> SessionOutcome {
    match result {
        Ok(Ok(WriterExit::SleepClosed { generation, .. })) => {
            if generation == 0 && handle.cancel.is_cancelled() {
                return SessionOutcome::Lost(RouteError::protocol("Remote channel closed"));
            }
            SessionOutcome::Power(*power_rx.borrow_and_update())
        }
        Ok(Ok(WriterExit::ChannelClosed)) => closed_writer_outcome(
            power_rx,
            writer_close,
            applied_sleep_gen,
            "Remote route closed",
        ),
        Ok(Err(err)) => {
            let snap = *power_rx.borrow_and_update();
            if writer_close.sleep_gen() > applied_sleep_gen
                || snap.sleeping
                || snap.last_sleep_gen > applied_sleep_gen
            {
                SessionOutcome::Power(snap)
            } else {
                SessionOutcome::Lost(err)
            }
        }
        Err(_) => closed_writer_outcome(
            power_rx,
            writer_close,
            applied_sleep_gen,
            "Remote route writer stopped",
        ),
    }
}

pub(super) fn handle_installation_proof_identity(
    identity_res: Option<(remote::HostKey, u64)>,
    session: &mut Session,
    handshake_context: &channel::HandshakeContext,
    client: &Client,
    handle: &Handle,
) {
    if let Some((host_key, identity_gen)) = identity_res {
        if handle.cancel.is_cancelled() || !client.is_installation_identity_current(identity_gen) {
            #[cfg(test)]
            client.notify_installation_proof_finished(Err(
                "installation proof cancelled or stale identity generation".into(),
            ));
            return;
        }
        match channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &host_key.private,
                fixed_ephemeral: None,
            },
            handshake_context,
        ) {
            Ok((initiator, proof_bytes)) => {
                let id = handle.next_id();
                let message = c::ClientMessage::InstallationProof(c::InstallationProofRequest {
                    id,
                    proof: c::ProofBytes(proof_bytes),
                });
                if session.queue_installation_proof(
                    id,
                    message,
                    initiator,
                    identity_gen,
                    Instant::now() + INSTALLATION_PROOF_REPLY_TIMEOUT,
                ) {
                    #[cfg(test)]
                    client.notify_installation_proof_sent(id);
                } else {
                    #[cfg(test)]
                    client.notify_installation_proof_finished(Err(
                        "installation proof queue full".into()
                    ));
                }
            }
            Err(err) => {
                log::debug!("remote route: skipping installation proof ({err:?})");
                #[cfg(test)]
                client.notify_installation_proof_finished(Err(format!("{err:?}")));
            }
        }
    } else {
        #[cfg(test)]
        client.notify_installation_proof_finished(Err("installation identity unavailable".into()));
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_incoming_frame(
    message: Option<std::result::Result<Message, tokio_tungstenite::tungstenite::Error>>,
    session: &mut Session,
    terminals: &mut terminal::Terminals,
    followers: &HashSet<u64>,
    feeds: &mut HashSet<String>,
    clipboards: &mut Clipboards,
    probe: &mut Probe,
    last_received: &mut Instant,
    last_use: &mut Instant,
    active_route_kind: RouteKind,
    client: &Client,
    computer: &Computer,
    handle: &Handle,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    writer_close: &WriterCloseHandle,
    applied_sleep_gen: u64,
) -> InboundAction {
    let power_interrupted = || {
        let snap = *power_rx.borrow();
        writer_close.sleep_gen() > applied_sleep_gen
            || snap.sleeping
            || snap.last_sleep_gen > applied_sleep_gen
    };
    let bytes = match message {
        Some(Ok(Message::Binary(bytes))) => {
            *last_received = Instant::now();
            probe.clear_deadline();
            if let Some(reason) = rejection(&bytes) {
                if active_route_kind != RouteKind::Relay {
                    return InboundAction::Outcome(SessionOutcome::Lost(RouteError::transport(
                        direct_route_unavailable(active_route_kind),
                    )));
                }
                return InboundAction::Outcome(SessionOutcome::Lost(RouteError::protocol(
                    format!("Remote channel: {reason}."),
                )));
            }
            bytes
        }
        Some(Ok(Message::Close(frame))) => {
            if power_interrupted() {
                return InboundAction::Outcome(SessionOutcome::Power(
                    *power_rx.borrow_and_update(),
                ));
            }
            return InboundAction::Outcome(SessionOutcome::Lost(close_error(
                frame.map(|f| f.code.into()).unwrap_or(1006),
            )));
        }
        Some(Ok(Message::Pong(_))) => {
            *last_received = Instant::now();
            probe.clear_deadline();
            #[cfg(test)]
            handle
                .pongs_handled_tx
                .send_modify(|n| *n = n.saturating_add(1));
            return InboundAction::Continue;
        }
        Some(Ok(_)) => {
            *last_received = Instant::now();
            probe.clear_deadline();
            return InboundAction::Continue;
        }
        _ => {
            if power_interrupted() {
                return InboundAction::Outcome(SessionOutcome::Power(
                    *power_rx.borrow_and_update(),
                ));
            }
            return InboundAction::Outcome(SessionOutcome::Lost(RouteError::transport(
                "Remote route closed",
            )));
        }
    };
    while let Ok((target, sent)) = session.writer.sent.try_recv() {
        session.echo.input(&target, sent);
    }
    let received = match session.records.receive(&bytes) {
        Ok(received) => received,
        Err(err) => {
            return InboundAction::Outcome(SessionOutcome::Lost(
                if active_route_kind != RouteKind::Relay {
                    RouteError::transport(direct_route_unavailable(active_route_kind))
                } else {
                    bad_handshake(err).into()
                },
            ));
        }
    };
    if let Some(bytes) = received {
        let message: c::HostMessage = match serde_json::from_slice(&bytes) {
            Ok(message) => message,
            Err(_) => {
                return InboundAction::Outcome(SessionOutcome::Lost(RouteError::protocol(
                    "Invalid companion message",
                )));
            }
        };
        if let InboundAction::Outcome(outcome) = handle_host_message(
            message,
            session,
            terminals,
            followers,
            feeds,
            clipboards,
            last_use,
            active_route_kind,
            client,
            computer,
            handle,
        ) {
            return InboundAction::Outcome(outcome);
        }
        session.records.handled();
    }
    InboundAction::Continue
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_host_message(
    message: c::HostMessage,
    session: &mut Session,
    terminals: &mut terminal::Terminals,
    followers: &HashSet<u64>,
    feeds: &mut HashSet<String>,
    clipboards: &mut Clipboards,
    last_use: &mut Instant,
    active_route_kind: RouteKind,
    client: &Client,
    computer: &Computer,
    handle: &Handle,
) -> InboundAction {
    match message {
        c::HostMessage::Result(result) => {
            if let Some(proof_outcome) = session.take_proof_result(result.id, &result.result) {
                match proof_outcome {
                    Ok(()) => {
                        log::debug!("remote route: verified installation proof reply");
                        #[cfg(test)]
                        client.notify_installation_proof_finished(Ok(()));
                    }
                    Err(err) => {
                        log::debug!(
                            "remote route: ignoring invalid installation proof reply ({err})"
                        );
                        #[cfg(test)]
                        client.notify_installation_proof_finished(Err(err));
                    }
                }
            } else {
                if session.awaiting_reply(result.id) {
                    *last_use = Instant::now();
                }
                if let Err(err) =
                    terminals.attach_result(result.id, &result.result, session, handle)
                {
                    return InboundAction::Outcome(SessionOutcome::Lost(err.into()));
                }
                if let Some(overview) = session.result(result, feeds) {
                    if !followers.is_empty() {
                        client.0.events.emit(
                            "remote/overview",
                            &serde_json::json!({"computer":computer.id,"overview":overview}),
                        );
                    }
                }
            }
        }
        c::HostMessage::Error(error) => {
            if let Some(id) = error.id {
                if session.take_proof_error(id) {
                    log::debug!(
                        "remote route: optional installation proof declined ({:?})",
                        error.code
                    );
                    #[cfg(test)]
                    client.notify_installation_proof_finished(Err(format!(
                        "host error: {:?}",
                        error.code
                    )));
                } else {
                    session.refused(id, &error);
                    terminals.refused(
                        id,
                        "The remote computer refused terminal attachment.",
                        error.code == c::ErrorCode::NotRunning,
                        handle,
                    );
                }
            } else {
                return InboundAction::Outcome(SessionOutcome::Lost(RouteError::protocol(
                    "The remote computer refused the channel.",
                )));
            }
        }
        c::HostMessage::FeedAppended(feed) => {
            client.0.events.emit(
                "remote/feed",
                &serde_json::json!({"computer":computer.id,"feed":feed}),
            );
        }
        c::HostMessage::Overview(overview) => {
            if !followers.is_empty() {
                client.0.events.emit(
                    "remote/overview",
                    &serde_json::json!({"computer":computer.id,"overview":overview}),
                );
            }
        }
        c::HostMessage::Status(status) => {
            if !followers.is_empty() {
                client.0.events.emit(
                    "remote/session-status",
                    &serde_json::json!({"computer":computer.id,"status":status}),
                );
            }
        }
        c::HostMessage::Clipboard(push) => {
            if let Some(push) = clipboards.receive(push) {
                clipboard(client, &computer.id, push);
            }
        }
        c::HostMessage::Pong(pong) => {
            if let Some(ms) = session.latency.pong(pong.id, Instant::now()) {
                session.ping_ms = Some(ms);
                handle.set_active_rtt_ms(Some(ms.min(u32::MAX as u64) as u32));
                latency(
                    client,
                    &computer.id,
                    Some(ms),
                    session.echo.median(),
                    active_route_kind,
                );
                #[cfg(test)]
                handle
                    .companion_pongs_tx
                    .send_modify(|n| *n = n.saturating_add(1));
            }
        }
        c::HostMessage::Closing(closing) => match closing.reason.effective() {
            c::ClosingReason::Paused => return InboundAction::Outcome(SessionOutcome::Paused),
            c::ClosingReason::RouteDisabled => {
                return InboundAction::Outcome(SessionOutcome::RouteDisabled);
            }
            _ => {}
        },
        message => {
            if let c::HostMessage::Output(output) = &message {
                session.echo.output(&output.session, Instant::now());
            }
            if let Err(err) = terminals.message(message, session, handle) {
                return InboundAction::Outcome(SessionOutcome::Lost(err.into()));
            }
        }
    }
    InboundAction::Continue
}
