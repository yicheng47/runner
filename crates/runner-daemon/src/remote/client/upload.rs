use std::collections::VecDeque;
use std::io::Read;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use runner_core::attachments::{
    validate_upload_batch, AttachmentSource, RemoteUploadError, ValidatedUploadFile,
    UPLOAD_CHUNK_SIZE,
};
use runner_core::companion as c;
use runner_core::protocol::socket::REMOTE_UPLOAD_BATCH_TIMEOUT;
use runner_core::protocol::ClientError;
use runner_core::remote::RemoteMissionUploadProgress;
use tokio::sync::oneshot;
use tokio::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

use super::route::{
    self, CommitReply, UploadAdmit, UploadRouteSession, COMMIT_ABORTED, COMMIT_DISPATCHED,
    COMMIT_PENDING,
};
use super::Client;
use crate::companion::uploads as host_uploads;

pub(super) const UPLOAD_OUTGOING_HEADROOM: usize = 256 * 1024;
pub(super) const MAX_IN_FLIGHT_CHUNKS: usize = 4;
pub(super) const UPLOAD_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CANCEL_CLEANUP_CAP: Duration = Duration::from_secs(2);
const UPLOAD_PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug)]
pub(super) struct UploadProgress {
    pub completed_items: usize,
    pub total_items: usize,
    pub sent_bytes: u64,
    pub total_bytes: u64,
}

pub(super) struct UploadedBatch {
    pub upload_ids: Vec<String>,
    pub total_items: usize,
    pub total_bytes: u64,
    pub route_session: UploadRouteSession,
}

struct ReservedFile {
    upload_id: String,
    chunk_size: usize,
    file: ValidatedUploadFile,
}

struct InFlightChunk {
    rx: oneshot::Receiver<runner_core::protocol::ClientResult<serde_json::Value>>,
    deadline: Instant,
    bytes: u64,
    completes_item: bool,
}

fn map_client_error(err: &ClientError) -> RemoteUploadError {
    if let Some(upload) = err.upload_error() {
        return upload.clone();
    }
    map_host_message(None, &err.message)
}

fn map_host_message(code: Option<&c::ErrorCode>, message: &str) -> RemoteUploadError {
    if let Some(c::ErrorCode::NotRunning) = code {
        return RemoteUploadError::TerminalNotRunning;
    }
    match message {
        host_uploads::ERR_HOST_BUSY => RemoteUploadError::HostBusy,
        host_uploads::ERR_CONTROL_LOST => RemoteUploadError::ControlLost,
        host_uploads::ERR_NOT_ATTACHED => RemoteUploadError::TerminalNotAttached,
        host_uploads::ERR_TERMINAL_NOT_RUNNING => RemoteUploadError::TerminalNotRunning,
        host_uploads::ERR_UPLOAD_TIMED_OUT => RemoteUploadError::TimedOut,
        host_uploads::ERR_UPLOAD_CANCELLED => RemoteUploadError::Cancelled,
        "Remote request timed out" => RemoteUploadError::TimedOut,
        msg if msg == route::UPLOAD_UNSUPPORTED_ERROR
            || msg == runner_core::remote::POST_ATTACHMENTS_UNSUPPORTED_ERROR =>
        {
            RemoteUploadError::HostUpdateRequired
        }
        msg if msg.contains("Remote route")
            || msg.contains("Remote channel")
            || msg.contains("sleeping") =>
        {
            RemoteUploadError::Disconnected
        }
        other => RemoteUploadError::Failed {
            detail: other.to_owned(),
        },
    }
}

fn remaining_time(batch_deadline: Instant) -> std::result::Result<Duration, RemoteUploadError> {
    let now = Instant::now();
    if now >= batch_deadline {
        Err(RemoteUploadError::TimedOut)
    } else {
        Ok(batch_deadline.saturating_duration_since(now))
    }
}

async fn wait_optional_cancel(token: Option<&CancellationToken>) {
    match token {
        Some(token) => token.cancelled().await,
        None => std::future::pending().await,
    }
}

fn check_abort(
    cancel: &CancellationToken,
    control_cancel: Option<&CancellationToken>,
    session_closed: &CancellationToken,
    route: &route::Handle,
    generation: u64,
    batch_deadline: Instant,
) -> std::result::Result<(), RemoteUploadError> {
    if cancel.is_cancelled() {
        return Err(RemoteUploadError::Cancelled);
    }
    if session_closed.is_cancelled()
        || route.generation() != generation
        || !route.ready.load(Ordering::Acquire)
    {
        return Err(RemoteUploadError::Disconnected);
    }
    if control_cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(RemoteUploadError::ControlLost);
    }
    remaining_time(batch_deadline).map(|_| ())
}

struct BatchCancelGuard {
    token: CancellationToken,
    bridge: tokio::task::JoinHandle<()>,
    disarmed: bool,
}

impl BatchCancelGuard {
    fn new(cancel: &CancellationToken, control_cancel: Option<CancellationToken>) -> Self {
        let token = cancel.child_token();
        let forward = token.clone();
        let bridge = tokio::spawn(async move {
            if let Some(ctrl) = control_cancel {
                ctrl.cancelled().await;
                forward.cancel();
            }
        });
        Self {
            token,
            bridge,
            disarmed: false,
        }
    }

    fn cancel(&self) {
        self.token.cancel();
    }

    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for BatchCancelGuard {
    fn drop(&mut self) {
        self.bridge.abort();
        if !self.disarmed {
            self.token.cancel();
        }
    }
}

async fn cancel_known_uploads(
    route: &route::Handle,
    generation: u64,
    upload_ids: &[String],
    batch_deadline: Instant,
) {
    if upload_ids.is_empty()
        || route.generation() != generation
        || !route.ready.load(Ordering::Acquire)
    {
        return;
    }
    let now = Instant::now();
    let cleanup_deadline =
        (now < batch_deadline).then(|| (now + CANCEL_CLEANUP_CAP).min(batch_deadline));
    for upload_id in upload_ids {
        if route.generation() != generation || !route.ready.load(Ordering::Acquire) {
            break;
        }
        if route.try_send(route::Command::CancelUpload {
            generation,
            upload_id: upload_id.clone(),
        }) {
            continue;
        }
        let Some(deadline) = cleanup_deadline else {
            // Never wait past the batch deadline; best-effort try_send already ran.
            continue;
        };
        let budget = deadline.saturating_duration_since(Instant::now());
        if budget.is_zero() {
            continue;
        }
        let _ = tokio::time::timeout(
            budget,
            route.send(route::Command::CancelUpload {
                generation,
                upload_id: upload_id.clone(),
            }),
        )
        .await;
    }
}

async fn await_chunk_ack(
    chunk: InFlightChunk,
    cancel: &CancellationToken,
    control_cancel: Option<&CancellationToken>,
    session_closed: &CancellationToken,
    batch_deadline: Instant,
) -> std::result::Result<(u64, bool), RemoteUploadError> {
    let effective_deadline = chunk.deadline.min(batch_deadline);
    let bytes = chunk.bytes;
    let completes_item = chunk.completes_item;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(RemoteUploadError::Cancelled),
        _ = session_closed.cancelled() => Err(RemoteUploadError::Disconnected),
        _ = wait_optional_cancel(control_cancel) => Err(RemoteUploadError::ControlLost),
        _ = tokio::time::sleep_until(effective_deadline) => Err(RemoteUploadError::TimedOut),
        reply = chunk.rx => match reply {
            Ok(Ok(_)) => Ok((bytes, completes_item)),
            Ok(Err(err)) => Err(map_client_error(&err)),
            Err(_) => Err(RemoteUploadError::Disconnected),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_chunk_with_headroom(
    route: &route::Handle,
    generation: u64,
    upload_id: &str,
    offset: u64,
    data: Vec<u8>,
    completes_item: bool,
    route_session: &mut UploadRouteSession,
    cancel: &CancellationToken,
    request_cancel: &CancellationToken,
    batch_deadline: Instant,
    per_request_timeout: Duration,
) -> std::result::Result<InFlightChunk, RemoteUploadError> {
    let chunk_bytes = data.len() as u64;
    let encoded_estimate = data.len().div_ceil(3) * 4 + upload_id.len() + 96;
    let payload_data = c::TerminalBytes(data);
    check_abort(
        cancel,
        route_session.control_cancel.as_ref(),
        &route_session.session_closed,
        route,
        generation,
        batch_deadline,
    )?;
    let req_deadline = (Instant::now() + per_request_timeout).min(batch_deadline);

    loop {
        check_abort(
            cancel,
            route_session.control_cancel.as_ref(),
            &route_session.session_closed,
            route,
            generation,
            req_deadline,
        )?;
        let used = *route_session.outgoing_bytes.borrow_and_update();
        if used
            .saturating_add(encoded_estimate)
            .saturating_add(UPLOAD_OUTGOING_HEADROOM)
            > c::MAX_MESSAGE_SIZE
        {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(RemoteUploadError::Cancelled),
                _ = route_session.session_closed.cancelled() => {
                    return Err(RemoteUploadError::Disconnected);
                }
                _ = wait_optional_cancel(route_session.control_cancel.as_ref()) => {
                    return Err(RemoteUploadError::ControlLost);
                }
                _ = tokio::time::sleep_until(req_deadline) => {
                    return Err(RemoteUploadError::TimedOut);
                }
                changed = route_session.outgoing_bytes.changed() => {
                    if changed.is_err() {
                        return Err(RemoteUploadError::Disconnected);
                    }
                    continue;
                }
            }
        }

        let id = route.next_id();
        let message = c::ClientMessage::UploadChunk(c::UploadChunkRequest {
            id,
            upload_id: upload_id.to_owned(),
            offset,
            data: payload_data.clone(),
        });
        let (admit_tx, admit_rx) = oneshot::channel();
        let send_fut = route.send(route::Command::UploadRequest {
            generation,
            message,
            deadline: req_deadline,
            cancel: request_cancel.clone(),
            headroom_bytes: Some(UPLOAD_OUTGOING_HEADROOM),
            reply: admit_tx,
        });
        let send_res = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(RemoteUploadError::Cancelled),
            _ = route_session.session_closed.cancelled() => {
                return Err(RemoteUploadError::Disconnected);
            }
            _ = wait_optional_cancel(route_session.control_cancel.as_ref()) => {
                return Err(RemoteUploadError::ControlLost);
            }
            _ = tokio::time::sleep_until(req_deadline) => return Err(RemoteUploadError::TimedOut),
            res = send_fut => res,
        };
        if send_res.is_err() {
            return Err(RemoteUploadError::Disconnected);
        }

        let admit = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(RemoteUploadError::Cancelled),
            _ = route_session.session_closed.cancelled() => {
                return Err(RemoteUploadError::Disconnected);
            }
            _ = wait_optional_cancel(route_session.control_cancel.as_ref()) => {
                return Err(RemoteUploadError::ControlLost);
            }
            _ = tokio::time::sleep_until(req_deadline) => return Err(RemoteUploadError::TimedOut),
            admit = admit_rx => admit.map_err(|_| RemoteUploadError::Disconnected)?,
        };
        match admit {
            UploadAdmit::Admitted(rx) => {
                return Ok(InFlightChunk {
                    rx,
                    deadline: req_deadline,
                    bytes: chunk_bytes,
                    completes_item,
                });
            }
            UploadAdmit::Rejected(err) => return Err(map_client_error(&err)),
            UploadAdmit::RetryHeadroom => {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(RemoteUploadError::Cancelled),
                    _ = route_session.session_closed.cancelled() => {
                        return Err(RemoteUploadError::Disconnected);
                    }
                    _ = wait_optional_cancel(route_session.control_cancel.as_ref()) => {
                        return Err(RemoteUploadError::ControlLost);
                    }
                    _ = tokio::time::sleep_until(req_deadline) => {
                        return Err(RemoteUploadError::TimedOut);
                    }
                    changed = route_session.outgoing_bytes.changed() => {
                        if changed.is_err() {
                            return Err(RemoteUploadError::Disconnected);
                        }
                    }
                }
            }
        }
    }
}

/// Shared staged-upload driver for remote terminal pastes (#1215) and future
/// remote Mission Feed attachments (#1745). Validates every file on disk off the
/// route loop, reserves all slots atomically before streaming any chunks, and
/// streams up to 4 chunks in flight while preserving 256 KiB outgoing headroom.
#[allow(clippy::too_many_arguments)]
pub(super) async fn upload_files(
    client: &Client,
    route: &route::Handle,
    generation: u64,
    files: Vec<AttachmentSource>,
    terminal_session: Option<String>,
    required_features: &'static [&'static str],
    batch_deadline: Instant,
    cancel: CancellationToken,
    progress: Option<Arc<dyn Fn(UploadProgress) + Send + Sync>>,
) -> std::result::Result<UploadedBatch, RemoteUploadError> {
    #[cfg(test)]
    let per_request_timeout = client
        .0
        .hooks
        .upload_request_timeout_override
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or(UPLOAD_REQUEST_TIMEOUT);
    #[cfg(not(test))]
    let per_request_timeout = UPLOAD_REQUEST_TIMEOUT;
    #[cfg(not(test))]
    let _ = client;

    if cancel.is_cancelled() {
        return Err(RemoteUploadError::Cancelled);
    }
    remaining_time(batch_deadline)?;

    let (begin_tx, begin_rx) = oneshot::channel();
    let send_begin = route.send(route::Command::BeginUpload {
        generation,
        terminal_session: terminal_session.clone(),
        required_features,
        reply: begin_tx,
    });
    tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(RemoteUploadError::Cancelled),
        _ = tokio::time::sleep_until(batch_deadline) => return Err(RemoteUploadError::TimedOut),
        res = send_begin => {
            if res.is_err() {
                return Err(RemoteUploadError::Disconnected);
            }
        }
    }
    let mut route_session = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(RemoteUploadError::Cancelled),
        _ = tokio::time::sleep_until(batch_deadline) => return Err(RemoteUploadError::TimedOut),
        res = begin_rx => res.map_err(|_| RemoteUploadError::Disconnected)??,
    };

    let validate_task = tokio::task::spawn_blocking(move || validate_upload_batch(&files));
    let validated = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(RemoteUploadError::Cancelled),
        _ = route_session.session_closed.cancelled() => return Err(RemoteUploadError::Disconnected),
        _ = wait_optional_cancel(route_session.control_cancel.as_ref()) => {
            return Err(RemoteUploadError::ControlLost);
        }
        _ = tokio::time::sleep_until(batch_deadline) => return Err(RemoteUploadError::TimedOut),
        res = validate_task => res.map_err(|_| RemoteUploadError::Failed {
            detail: "File validation worker failed.".into(),
        })??,
    };

    // Reserve all files with `uploadStart` before streaming any chunks.
    let mut batch_cancel = BatchCancelGuard::new(&cancel, route_session.control_cancel.clone());
    let mut reserved: Vec<ReservedFile> = Vec::with_capacity(validated.len());
    for file in validated {
        if let Err(err) = check_abort(
            &cancel,
            route_session.control_cancel.as_ref(),
            &route_session.session_closed,
            route,
            generation,
            batch_deadline,
        ) {
            batch_cancel.cancel();
            let ids: Vec<String> = reserved.iter().map(|r| r.upload_id.clone()).collect();
            cancel_known_uploads(route, generation, &ids, batch_deadline).await;
            return Err(err);
        }
        let req_deadline = (Instant::now() + per_request_timeout).min(batch_deadline);
        let start_msg = c::ClientMessage::UploadStart(c::UploadStartRequest {
            id: route.next_id(),
            name: file.name.clone(),
            size: file.size,
            media_type: file.media_type.clone(),
            terminal_session: terminal_session.clone(),
        });
        let (admit_tx, admit_rx) = oneshot::channel();
        let start_res: std::result::Result<c::UploadStartResult, RemoteUploadError> = async {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(RemoteUploadError::Cancelled),
                _ = route_session.session_closed.cancelled() => {
                    return Err(RemoteUploadError::Disconnected);
                }
                _ = wait_optional_cancel(route_session.control_cancel.as_ref()) => {
                    return Err(RemoteUploadError::ControlLost);
                }
                _ = tokio::time::sleep_until(req_deadline) => {
                    return Err(RemoteUploadError::TimedOut);
                }
                res = route.send(route::Command::UploadRequest {
                    generation,
                    message: start_msg,
                    deadline: req_deadline,
                    cancel: batch_cancel.token.clone(),
                    headroom_bytes: None,
                    reply: admit_tx,
                }) => {
                    if res.is_err() {
                        return Err(RemoteUploadError::Disconnected);
                    }
                }
            }
            let admit = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(RemoteUploadError::Cancelled),
                _ = route_session.session_closed.cancelled() => {
                    return Err(RemoteUploadError::Disconnected);
                }
                _ = wait_optional_cancel(route_session.control_cancel.as_ref()) => {
                    return Err(RemoteUploadError::ControlLost);
                }
                _ = tokio::time::sleep_until(req_deadline) => {
                    return Err(RemoteUploadError::TimedOut);
                }
                res = admit_rx => res.map_err(|_| RemoteUploadError::Disconnected)?,
            };
            let reply_rx = match admit {
                UploadAdmit::Admitted(rx) => rx,
                UploadAdmit::Rejected(err) => return Err(map_client_error(&err)),
                UploadAdmit::RetryHeadroom => {
                    unreachable!("uploadStart does not require chunk headroom")
                }
            };
            let value = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(RemoteUploadError::Cancelled),
                _ = route_session.session_closed.cancelled() => {
                    return Err(RemoteUploadError::Disconnected);
                }
                _ = wait_optional_cancel(route_session.control_cancel.as_ref()) => {
                    return Err(RemoteUploadError::ControlLost);
                }
                _ = tokio::time::sleep_until(req_deadline) => {
                    return Err(RemoteUploadError::TimedOut);
                }
                res = reply_rx => match res {
                    Ok(Ok(val)) => val,
                    Ok(Err(err)) => return Err(map_client_error(&err)),
                    Err(_) => return Err(RemoteUploadError::Disconnected),
                }
            };
            serde_json::from_value(value).map_err(|_| RemoteUploadError::Failed {
                detail: "Invalid uploadStart reply from host.".into(),
            })
        }
        .await;

        match start_res {
            Ok(started) => {
                if started.chunk_size == 0 {
                    batch_cancel.cancel();
                    let mut ids: Vec<String> =
                        reserved.iter().map(|r| r.upload_id.clone()).collect();
                    ids.push(started.upload_id);
                    cancel_known_uploads(route, generation, &ids, batch_deadline).await;
                    return Err(RemoteUploadError::Failed {
                        detail: "Host returned an invalid upload chunk size.".into(),
                    });
                }
                reserved.push(ReservedFile {
                    upload_id: started.upload_id,
                    chunk_size: (started.chunk_size as usize).min(UPLOAD_CHUNK_SIZE),
                    file,
                });
            }
            Err(err) => {
                batch_cancel.cancel();
                let ids: Vec<String> = reserved.iter().map(|r| r.upload_id.clone()).collect();
                cancel_known_uploads(route, generation, &ids, batch_deadline).await;
                return Err(err);
            }
        }
    }

    let known_ids: Vec<String> = reserved.iter().map(|r| r.upload_id.clone()).collect();
    let total_items = reserved.len();
    let total_bytes: u64 = reserved.iter().map(|r| r.file.size).sum();
    let mut completed_items = 0usize;
    let mut sent_bytes = 0u64;
    let mut last_progress_emit: Option<Instant> = None;

    if let Some(cb) = &progress {
        cb(UploadProgress {
            completed_items: 0,
            total_items,
            sent_bytes: 0,
            total_bytes,
        });
        last_progress_emit = Some(Instant::now());
    }

    #[cfg(test)]
    {
        let gate = client
            .0
            .hooks
            .upload_after_start_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(gate) = gate {
            gate.wait().await;
        }
    }

    // Stream chunks across all reserved files, at most 4 chunks in flight per batch.
    let mut in_flight: VecDeque<InFlightChunk> = VecDeque::with_capacity(MAX_IN_FLIGHT_CHUNKS);
    let mut record_ack = |bytes: u64, completes_item: bool| {
        sent_bytes = sent_bytes.saturating_add(bytes);
        if completes_item {
            completed_items = (completed_items + 1).min(total_items);
        }
        if let Some(cb) = &progress {
            let now = Instant::now();
            let should_emit = completes_item
                || sent_bytes >= total_bytes
                || last_progress_emit.is_none_or(|prev| {
                    now.saturating_duration_since(prev) >= UPLOAD_PROGRESS_MIN_INTERVAL
                });
            if should_emit {
                last_progress_emit = Some(now);
                cb(UploadProgress {
                    completed_items,
                    total_items,
                    sent_bytes,
                    total_bytes,
                });
            }
        }
    };
    let stream_result: std::result::Result<(), RemoteUploadError> = async {
        for item in reserved {
            let file_name = item.file.name.clone();
            let file_size = item.file.size;
            let chunk_size = item.chunk_size;
            let upload_id = item.upload_id;
            let mut handle = Some(item.file.file);
            let mut offset = 0u64;

            if file_size == 0 {
                record_ack(0, true);
            }

            while offset < file_size {
                while in_flight.len() >= MAX_IN_FLIGHT_CHUNKS {
                    let front = in_flight.pop_front().unwrap();
                    let (ack_bytes, ack_done) = await_chunk_ack(
                        front,
                        &cancel,
                        route_session.control_cancel.as_ref(),
                        &route_session.session_closed,
                        batch_deadline,
                    )
                    .await?;
                    record_ack(ack_bytes, ack_done);
                }
                while let Some(front) = in_flight.front_mut() {
                    match front.rx.try_recv() {
                        Ok(Ok(_)) => {
                            let done = in_flight.pop_front().unwrap();
                            record_ack(done.bytes, done.completes_item);
                        }
                        Ok(Err(err)) => return Err(map_client_error(&err)),
                        Err(oneshot::error::TryRecvError::Closed) => {
                            return Err(RemoteUploadError::Disconnected);
                        }
                        Err(oneshot::error::TryRecvError::Empty) => break,
                    }
                }
                check_abort(
                    &cancel,
                    route_session.control_cancel.as_ref(),
                    &route_session.session_closed,
                    route,
                    generation,
                    batch_deadline,
                )?;

                let want = (file_size - offset).min(chunk_size as u64) as usize;
                let mut reader = handle.take().unwrap();
                let read_task = tokio::task::spawn_blocking(move || {
                    let mut buf = vec![0u8; want];
                    let mut total = 0usize;
                    while total < want {
                        match reader.read(&mut buf[total..]) {
                            Ok(0) => break,
                            Ok(n) => total += n,
                            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(err) => return Err((reader, err)),
                        }
                    }
                    buf.truncate(total);
                    Ok((reader, buf))
                });
                let read_out = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(RemoteUploadError::Cancelled),
                    _ = route_session.session_closed.cancelled() => {
                        return Err(RemoteUploadError::Disconnected);
                    }
                    _ = wait_optional_cancel(route_session.control_cancel.as_ref()) => {
                        return Err(RemoteUploadError::ControlLost);
                    }
                    _ = tokio::time::sleep_until(batch_deadline) => {
                        return Err(RemoteUploadError::TimedOut);
                    }
                    res = read_task => res.map_err(|_| RemoteUploadError::UnreadableFile {
                        name: file_name.clone(),
                    })?,
                };
                let (reader, buf) = match read_out {
                    Ok(pair) => pair,
                    Err(_) => {
                        return Err(RemoteUploadError::UnreadableFile { name: file_name });
                    }
                };
                handle = Some(reader);
                if buf.is_empty() {
                    return Err(RemoteUploadError::UnreadableFile { name: file_name });
                }
                let read_len = buf.len() as u64;
                let completes_item = offset + read_len >= file_size;
                let sent_chunk = send_chunk_with_headroom(
                    route,
                    generation,
                    &upload_id,
                    offset,
                    buf,
                    completes_item,
                    &mut route_session,
                    &cancel,
                    &batch_cancel.token,
                    batch_deadline,
                    per_request_timeout,
                )
                .await?;
                in_flight.push_back(sent_chunk);
                offset += read_len;

                #[cfg(test)]
                {
                    let gate = client
                        .0
                        .hooks
                        .upload_between_chunks_gate
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                }
            }

            // Confirm EOF matches declared size (file did not grow during upload).
            let mut reader = handle.take().unwrap();
            let eof_task = tokio::task::spawn_blocking(move || {
                let mut probe = [0u8; 1];
                reader.read(&mut probe)
            });
            let extra = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(RemoteUploadError::Cancelled),
                _ = route_session.session_closed.cancelled() => {
                    return Err(RemoteUploadError::Disconnected);
                }
                _ = wait_optional_cancel(route_session.control_cancel.as_ref()) => {
                    return Err(RemoteUploadError::ControlLost);
                }
                _ = tokio::time::sleep_until(batch_deadline) => {
                    return Err(RemoteUploadError::TimedOut);
                }
                res = eof_task => res.map_err(|_| RemoteUploadError::UnreadableFile {
                    name: file_name.clone(),
                })?,
            };
            match extra {
                Ok(0) => {}
                _ => return Err(RemoteUploadError::UnreadableFile { name: file_name }),
            }
        }

        while let Some(front) = in_flight.pop_front() {
            let (ack_bytes, ack_done) = await_chunk_ack(
                front,
                &cancel,
                route_session.control_cancel.as_ref(),
                &route_session.session_closed,
                batch_deadline,
            )
            .await?;
            record_ack(ack_bytes, ack_done);
        }
        Ok(())
    }
    .await;

    if let Err(err) = stream_result {
        batch_cancel.cancel();
        cancel_known_uploads(route, generation, &known_ids, batch_deadline).await;
        return Err(err);
    }

    batch_cancel.disarm();
    Ok(UploadedBatch {
        upload_ids: known_ids,
        total_items,
        total_bytes,
        route_session,
    })
}

pub(super) async fn paste_terminal_files(
    client: &Client,
    computer: String,
    session: String,
    files: Vec<AttachmentSource>,
    cancel: CancellationToken,
    started_at: Option<Instant>,
) -> std::result::Result<u32, RemoteUploadError> {
    #[cfg(test)]
    let batch_timeout = client
        .0
        .hooks
        .upload_batch_timeout_override
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or(REMOTE_UPLOAD_BATCH_TIMEOUT);
    #[cfg(not(test))]
    let batch_timeout = REMOTE_UPLOAD_BATCH_TIMEOUT;

    #[cfg(test)]
    let per_request_timeout = client
        .0
        .hooks
        .upload_request_timeout_override
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or(UPLOAD_REQUEST_TIMEOUT);
    #[cfg(not(test))]
    let per_request_timeout = UPLOAD_REQUEST_TIMEOUT;

    let batch_deadline = started_at.unwrap_or_else(Instant::now) + batch_timeout;
    if cancel.is_cancelled() {
        return Err(RemoteUploadError::Cancelled);
    }
    remaining_time(batch_deadline)?;

    // Require an already ready route; never reopen or dial for terminal paste uploads.
    let (route, generation) = {
        let route = client
            .active_route(&computer)
            .ok_or(RemoteUploadError::Disconnected)?;
        let generation = route.generation();
        if !route.ready.load(Ordering::Acquire) {
            return Err(RemoteUploadError::Disconnected);
        }
        let features = route.features.lock().unwrap();
        if !features.iter().any(|f| f == c::UPLOAD_FEATURE)
            || !features
                .iter()
                .any(|f| f == c::TERMINAL_PASTE_UPLOADS_FEATURE)
        {
            return Err(RemoteUploadError::HostUpdateRequired);
        }
        drop(features);
        (route, generation)
    };

    let uploaded = upload_files(
        client,
        &route,
        generation,
        files,
        Some(session.clone()),
        &[c::UPLOAD_FEATURE, c::TERMINAL_PASTE_UPLOADS_FEATURE],
        batch_deadline,
        cancel.clone(),
        None,
    )
    .await?;

    let UploadedBatch {
        upload_ids,
        route_session,
        ..
    } = uploaded;

    #[cfg(test)]
    {
        let gate = client
            .0
            .hooks
            .upload_before_commit_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(gate) = gate {
            gate.wait().await;
        }
    }

    if let Err(err) = check_abort(
        &cancel,
        route_session.control_cancel.as_ref(),
        &route_session.session_closed,
        &route,
        generation,
        batch_deadline,
    ) {
        cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
        return Err(err);
    }

    let wait_deadline = (Instant::now() + per_request_timeout).min(batch_deadline);
    let mut commit_guard = BatchCancelGuard::new(&cancel, route_session.control_cancel.clone());
    let commit_state = Arc::new(AtomicU8::new(COMMIT_PENDING));
    let (reply_tx, reply_rx) = oneshot::channel();
    let request_id = route.next_id();

    let send_res = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            commit_guard.cancel();
            cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
            return Err(RemoteUploadError::Cancelled);
        }
        _ = route_session.session_closed.cancelled() => {
            commit_guard.cancel();
            return Err(RemoteUploadError::Disconnected);
        }
        _ = wait_optional_cancel(route_session.control_cancel.as_ref()) => {
            commit_guard.cancel();
            cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
            return Err(RemoteUploadError::ControlLost);
        }
        _ = tokio::time::sleep_until(wait_deadline) => {
            commit_guard.cancel();
            cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
            return Err(RemoteUploadError::TimedOut);
        }
        res = route.send(route::Command::CommitTerminalPaste {
            generation,
            session,
            uploads: upload_ids.clone(),
            request_id,
            deadline: wait_deadline,
            cancel: commit_guard.token.clone(),
            commit_state: Arc::clone(&commit_state),
            reply: reply_tx,
        }) => res,
    };

    if send_res.is_err() {
        commit_guard.cancel();
        return Err(RemoteUploadError::Disconnected);
    }

    tokio::pin!(reply_rx);
    let mut control_cancelled = false;
    loop {
        tokio::select! {
            biased;
            reply = &mut reply_rx => break match reply {
                Ok(CommitReply::HostResult(Ok(value))) => {
                    commit_guard.disarm();
                    match serde_json::from_value::<c::TerminalPasteUploadsResult>(value) {
                        Ok(parsed) if parsed.count as usize == upload_ids.len() => {
                            return Ok(parsed.count);
                        }
                        _ => Err(RemoteUploadError::PasteUnconfirmed),
                    }
                }
                Ok(CommitReply::HostResult(Err(err))) => {
                    cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
                    Err(map_client_error(&err))
                }
                Ok(CommitReply::HostError { code, message }) => {
                    cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
                    Err(map_host_message(Some(&code), &message))
                }
                Ok(CommitReply::PreDispatch(err)) => {
                    cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
                    if matches!(err, RemoteUploadError::Cancelled)
                        && route_session
                            .control_cancel
                            .as_ref()
                            .is_some_and(CancellationToken::is_cancelled)
                        && !cancel.is_cancelled()
                    {
                        Err(RemoteUploadError::ControlLost)
                    } else {
                        Err(err)
                    }
                }
                Ok(CommitReply::PostDispatchLost) => Err(RemoteUploadError::PasteUnconfirmed),
                Err(_) => {
                    if commit_state.load(Ordering::Acquire) == COMMIT_DISPATCHED {
                        Err(RemoteUploadError::PasteUnconfirmed)
                    } else {
                        Err(RemoteUploadError::Disconnected)
                    }
                }
            },
            _ = cancel.cancelled() => {
                commit_guard.cancel();
                let claimed_abort = commit_state
                    .compare_exchange(
                        COMMIT_PENDING,
                        COMMIT_ABORTED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok();
                break if !claimed_abort
                    && commit_state.load(Ordering::Acquire) == COMMIT_DISPATCHED
                {
                    Err(RemoteUploadError::PasteUnconfirmed)
                } else {
                    cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
                    Err(RemoteUploadError::Cancelled)
                };
            }
            _ = route_session.session_closed.cancelled() => {
                commit_guard.cancel();
                let claimed_abort = commit_state
                    .compare_exchange(
                        COMMIT_PENDING,
                        COMMIT_ABORTED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok();
                break if !claimed_abort
                    && commit_state.load(Ordering::Acquire) == COMMIT_DISPATCHED
                {
                    Err(RemoteUploadError::PasteUnconfirmed)
                } else {
                    Err(RemoteUploadError::Disconnected)
                };
            }
            _ = wait_optional_cancel(route_session.control_cancel.as_ref()), if !control_cancelled => {
                // Cancel pre-dispatch queueing if still unsent; if already dispatched on a healthy
                // route, keep waiting for the host's authoritative reply instead of guessing.
                control_cancelled = true;
                commit_guard.cancel();
            }
            _ = tokio::time::sleep_until(wait_deadline) => {
                commit_guard.cancel();
                let claimed_abort = commit_state
                    .compare_exchange(
                        COMMIT_PENDING,
                        COMMIT_ABORTED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok();
                break if !claimed_abort
                    && commit_state.load(Ordering::Acquire) == COMMIT_DISPATCHED
                {
                    Err(RemoteUploadError::PasteUnconfirmed)
                } else {
                    cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
                    Err(RemoteUploadError::TimedOut)
                };
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn post_mission_attachments(
    client: &Client,
    computer: String,
    mission: String,
    to: Vec<String>,
    text: String,
    files: Vec<AttachmentSource>,
    op_id: String,
    ipc_cancel: CancellationToken,
    started_at: Option<Instant>,
) -> std::result::Result<(), RemoteUploadError> {
    #[cfg(test)]
    let batch_timeout = client
        .0
        .hooks
        .upload_batch_timeout_override
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or(REMOTE_UPLOAD_BATCH_TIMEOUT);
    #[cfg(not(test))]
    let batch_timeout = REMOTE_UPLOAD_BATCH_TIMEOUT;

    #[cfg(test)]
    let per_request_timeout = client
        .0
        .hooks
        .upload_request_timeout_override
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or(UPLOAD_REQUEST_TIMEOUT);
    #[cfg(not(test))]
    let per_request_timeout = UPLOAD_REQUEST_TIMEOUT;

    let batch_deadline = started_at.unwrap_or_else(Instant::now) + batch_timeout;
    let cancel = ipc_cancel.child_token();
    {
        client
            .0
            .active_mission_posts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(op_id.clone(), cancel.clone());
    }
    struct ActivePostGuard {
        client: Client,
        op_id: String,
    }
    impl Drop for ActivePostGuard {
        fn drop(&mut self) {
            self.client
                .0
                .active_mission_posts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.op_id);
        }
    }
    let _active_guard = ActivePostGuard {
        client: client.clone(),
        op_id: op_id.clone(),
    };

    if cancel.is_cancelled() {
        return Err(RemoteUploadError::Cancelled);
    }
    remaining_time(batch_deadline)?;

    let (route, generation) = {
        let route = client
            .active_route(&computer)
            .ok_or(RemoteUploadError::Disconnected)?;
        let generation = route.generation();
        if !route.ready.load(Ordering::Acquire) {
            return Err(RemoteUploadError::Disconnected);
        }
        let features = route.features.lock().unwrap();
        if !features.iter().any(|f| f == c::UPLOAD_FEATURE)
            || !features.iter().any(|f| f == c::POST_ATTACHMENTS_FEATURE)
        {
            return Err(RemoteUploadError::HostUpdateRequired);
        }
        drop(features);
        (route, generation)
    };

    let events = client.0.events.clone();
    let progress_op_id = op_id.clone();
    let progress_computer = computer.clone();
    let progress_mission = mission.clone();
    let progress_cb: Arc<dyn Fn(UploadProgress) + Send + Sync> = Arc::new(move |progress| {
        events.emit(
            "remote/mission-upload-progress",
            &RemoteMissionUploadProgress {
                op_id: progress_op_id.clone(),
                computer: progress_computer.clone(),
                mission: progress_mission.clone(),
                completed_items: progress.completed_items,
                total_items: progress.total_items,
                sent_bytes: progress.sent_bytes,
                total_bytes: progress.total_bytes,
                committing: false,
            },
        );
    });

    let uploaded = upload_files(
        client,
        &route,
        generation,
        files,
        None,
        &[c::UPLOAD_FEATURE, c::POST_ATTACHMENTS_FEATURE],
        batch_deadline,
        cancel.clone(),
        Some(progress_cb),
    )
    .await?;

    let UploadedBatch {
        upload_ids,
        total_items,
        total_bytes,
        route_session,
    } = uploaded;

    #[cfg(test)]
    {
        let gate = client
            .0
            .hooks
            .upload_before_commit_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(gate) = gate {
            gate.wait().await;
        }
    }

    if let Err(err) = check_abort(
        &cancel,
        None,
        &route_session.session_closed,
        &route,
        generation,
        batch_deadline,
    ) {
        cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
        return Err(err);
    }

    client.0.events.emit(
        "remote/mission-upload-progress",
        &RemoteMissionUploadProgress {
            op_id: op_id.clone(),
            computer,
            mission: mission.clone(),
            completed_items: total_items,
            total_items,
            sent_bytes: total_bytes,
            total_bytes,
            committing: true,
        },
    );

    let wait_deadline = (Instant::now() + per_request_timeout).min(batch_deadline);
    let mut commit_guard = BatchCancelGuard::new(&cancel, None);
    let commit_state = Arc::new(AtomicU8::new(COMMIT_PENDING));
    let (reply_tx, reply_rx) = oneshot::channel();
    let request_id = route.next_id();

    let send_res = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            commit_guard.cancel();
            cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
            return Err(RemoteUploadError::Cancelled);
        }
        _ = route_session.session_closed.cancelled() => {
            commit_guard.cancel();
            return Err(RemoteUploadError::Disconnected);
        }
        _ = tokio::time::sleep_until(wait_deadline) => {
            commit_guard.cancel();
            cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
            return Err(RemoteUploadError::TimedOut);
        }
        res = route.send(route::Command::CommitMissionPost {
            generation,
            mission,
            to,
            text,
            uploads: upload_ids.clone(),
            request_id,
            deadline: wait_deadline,
            cancel: commit_guard.token.clone(),
            commit_state: Arc::clone(&commit_state),
            reply: reply_tx,
        }) => res,
    };

    if send_res.is_err() {
        commit_guard.cancel();
        return Err(RemoteUploadError::Disconnected);
    }

    tokio::select! {
        biased;
        reply = reply_rx => match reply {
            Ok(CommitReply::HostResult(Ok(_))) => {
                commit_guard.disarm();
                Ok(())
            }
            Ok(CommitReply::HostResult(Err(err))) => {
                cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
                Err(map_client_error(&err))
            }
            Ok(CommitReply::HostError { code, message }) => {
                cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
                Err(map_host_message(Some(&code), &message))
            }
            Ok(CommitReply::PreDispatch(err)) => {
                cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
                Err(err)
            }
            Ok(CommitReply::PostDispatchLost) => Err(RemoteUploadError::PostUnconfirmed),
            Err(_) => {
                if commit_state.load(Ordering::Acquire) == COMMIT_DISPATCHED {
                    Err(RemoteUploadError::PostUnconfirmed)
                } else {
                    Err(RemoteUploadError::Disconnected)
                }
            }
        },
        _ = cancel.cancelled() => {
            commit_guard.cancel();
            let claimed_abort = commit_state
                .compare_exchange(
                    COMMIT_PENDING,
                    COMMIT_ABORTED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok();
            if !claimed_abort && commit_state.load(Ordering::Acquire) == COMMIT_DISPATCHED {
                Err(RemoteUploadError::PostUnconfirmed)
            } else {
                cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
                Err(RemoteUploadError::Cancelled)
            }
        }
        _ = route_session.session_closed.cancelled() => {
            commit_guard.cancel();
            let claimed_abort = commit_state
                .compare_exchange(
                    COMMIT_PENDING,
                    COMMIT_ABORTED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok();
            if !claimed_abort && commit_state.load(Ordering::Acquire) == COMMIT_DISPATCHED {
                Err(RemoteUploadError::PostUnconfirmed)
            } else {
                Err(RemoteUploadError::Disconnected)
            }
        }
        _ = tokio::time::sleep_until(wait_deadline) => {
            commit_guard.cancel();
            let claimed_abort = commit_state
                .compare_exchange(
                    COMMIT_PENDING,
                    COMMIT_ABORTED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok();
            if !claimed_abort && commit_state.load(Ordering::Acquire) == COMMIT_DISPATCHED {
                Err(RemoteUploadError::PostUnconfirmed)
            } else {
                cancel_known_uploads(&route, generation, &upload_ids, batch_deadline).await;
                Err(RemoteUploadError::TimedOut)
            }
        }
    }
}
