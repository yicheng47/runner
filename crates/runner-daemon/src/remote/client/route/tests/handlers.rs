use super::*;
use runner_core::attachments::RemoteUploadError;

fn dummy_computer() -> Computer {
    Computer {
        id: "host".into(),
        fingerprint: "host".into(),
        name: "host".into(),
        online: true,
        paired: true,
        relay_host_id: Some("2".into()),
        ..Default::default()
    }
}

fn lan_target(addr: &str) -> DialTarget {
    DialTarget::Lan(DirectEndpoint {
        address: addr.into(),
        port: 41920,
    })
}

fn spawn_parked_probe(
    parent: &CancellationToken,
) -> (probes::HigherRouteProbes, CancellationToken) {
    let probe_cancel = parent.child_token();
    let child = probe_cancel.clone();
    let task = tokio::spawn(async move {
        child.cancelled().await;
        None
    });
    let in_flight = InFlightHigherProbe {
        cancel: probe_cancel.clone(),
        task: Some(task),
    };
    let probes = probes::HigherRouteProbes::new(
        Some(in_flight),
        vec![lan_target("192.168.1.50")],
        parent,
        &RelayCooldown::default(),
        &Clock::default(),
    );
    assert!(probes.has_task());
    (probes, probe_cancel)
}

fn drain_decrypted_messages(session: &mut Session, host: &mut Records) -> Vec<c::ClientMessage> {
    let mut decoded = Vec::new();
    while let Some(frame) = session.frame().unwrap() {
        let Message::Binary(bytes) = frame.message else {
            panic!("expected encrypted binary frame");
        };
        if let Some(data) = host.receive(&bytes).unwrap() {
            decoded.push(serde_json::from_slice(&data).unwrap());
            host.handled();
        }
    }
    decoded
}

fn make_input(handle: &Handle, generation: u64, target: &str, bytes: &[u8]) -> Input {
    let permit = handle
        .budget
        .clone()
        .try_acquire_many_owned(bytes.len() as u32)
        .unwrap();
    Input {
        generation,
        target: target.into(),
        bytes: bytes.to_vec(),
        queued: Instant::now(),
        delivered: true,
        events: handle.events.clone(),
        computer: "host".into(),
        _permit: permit,
    }
}

fn attach_controlled_terminal(
    terminals: &mut terminal::Terminals,
    session: &mut Session,
    handle: &Handle,
    target: &str,
) -> TerminalAttachment {
    let (reply_tx, mut reply_rx) = oneshot::channel();
    terminals
        .attach(
            RemoteTerminal {
                computer: "host".into(),
                session: target.into(),
                cols: 80,
                rows: 24,
                cell_width: 8,
                cell_height: 16,
                take_control: true,
                passive: false,
            },
            reply_tx,
            session,
            handle,
        )
        .unwrap();
    let msgs = drain_outgoing(session);
    let attach_id = msgs
        .iter()
        .find_map(|msg| match msg {
            c::ClientMessage::Attach(req) => Some(req.id),
            _ => None,
        })
        .expect("attach request queued");
    terminals
        .attach_result(
            attach_id,
            &serde_json::json!({"controller": "you", "cols": 80, "rows": 24}),
            session,
            handle,
        )
        .unwrap();
    complete_snapshot_on(
        terminals,
        session,
        handle,
        target,
        1,
        80,
        24,
        b"prompt> ",
        c::Controller::You,
    );
    reply_rx.try_recv().unwrap().unwrap()
}

#[tokio::test(start_paused = true)]
async fn cancel_before_and_after_dispatch_enforces_single_terminal_outcome_and_no_replay() {
    let (mut session, handle, mut host) = session_with_host_records().await;
    session
        .features
        .insert(c::POST_ATTACHMENTS_FEATURE.to_owned());

    // 1. Generic Request where caller timeout wins Dispatch::Unsent before Session::frame() runs:
    //    no bytes reach the host and a later host Result is ignored.
    let guard = RequestGuard::new(&c::ClientMessage::Action(Box::new(
        c::ActionRequest::Rename {
            id: 1,
            target: c::ActionTarget {
                kind: c::ActionKind::Tab,
                id: "t1".into(),
            },
            name: "aborted".into(),
        },
    )));
    let dispatch = guard.dispatch.clone();
    let (reply_tx, mut reply_rx) = oneshot::channel();
    assert!(session.admit_request(
        c::ClientMessage::Action(Box::new(c::ActionRequest::Rename {
            id: 1,
            target: c::ActionTarget {
                kind: c::ActionKind::Tab,
                id: "t1".into(),
            },
            name: "aborted".into(),
        })),
        reply_tx,
        guard,
    ));
    assert_eq!(*dispatch.get_or_init(|| Dispatch::Unsent), Dispatch::Unsent);
    assert!(drain_decrypted_messages(&mut session, &mut host).is_empty());
    assert_eq!(*session.outgoing_bytes_tx.borrow(), 0);
    assert_eq!(
        reply_rx.try_recv().unwrap().unwrap_err().message,
        "Remote request timed out"
    );
    assert!(!session.has_pending(1));
    assert!(session
        .result(
            c::ResultMessage {
                id: 1,
                result: serde_json::json!(true),
            },
            &mut HashSet::new(),
        )
        .is_none());

    // 2. UploadRequest cancelled before Session::frame() resolves once with Cancelled and sends 0 bytes.
    let cancel_upload = CancellationToken::new();
    let (admit_tx, admit_rx) = oneshot::channel();
    assert!(session.upload_request(
        c::ClientMessage::UploadStart(c::UploadStartRequest {
            id: 2,
            name: "a.png".into(),
            size: 10,
            media_type: None,
            terminal_session: None,
        }),
        Instant::now() + Duration::from_secs(30),
        cancel_upload.clone(),
        None,
        admit_tx,
    ));
    let UploadAdmit::Admitted(mut upload_rx) = admit_rx.await.unwrap() else {
        panic!("expected upload admitted");
    };
    cancel_upload.cancel();
    assert!(drain_decrypted_messages(&mut session, &mut host).is_empty());
    assert_eq!(
        upload_rx.try_recv().unwrap().unwrap_err().upload_error,
        Some(Box::new(RemoteUploadError::Cancelled))
    );
    assert!(!session.has_pending(2));

    // 3. CommitTerminalPaste aborted before dispatch via COMMIT_ABORTED sends 0 bytes.
    let state_pre = Arc::new(AtomicU8::new(COMMIT_PENDING));
    let (commit_tx, mut commit_rx) = oneshot::channel();
    assert!(session.commit_terminal_paste(
        "s1".into(),
        vec!["u1".into()],
        3,
        Instant::now() + Duration::from_secs(30),
        CancellationToken::new(),
        state_pre.clone(),
        commit_tx,
    ));
    state_pre.store(COMMIT_ABORTED, Ordering::Release);
    assert!(drain_decrypted_messages(&mut session, &mut host).is_empty());
    assert!(matches!(
        commit_rx.try_recv().unwrap(),
        CommitReply::PreDispatch(RemoteUploadError::Cancelled)
    ));
    assert_eq!(state_pre.load(Ordering::Acquire), COMMIT_ABORTED);

    // 4. CommitMissionPost cancelled AFTER dispatch stays dispatched, fails as PostDispatchLost
    //    on disconnect (no automatic replay), and subsequent replies/expiries are no-ops.
    let cancel_post = CancellationToken::new();
    let state_post = Arc::new(AtomicU8::new(COMMIT_PENDING));
    let (post_tx, mut post_rx) = oneshot::channel();
    assert!(session.commit_mission_post(
        "m1".into(),
        vec![],
        "hi".into(),
        vec!["u2".into()],
        4,
        Instant::now() + Duration::from_secs(30),
        cancel_post.clone(),
        state_post.clone(),
        post_tx,
    ));
    let emitted = drain_decrypted_messages(&mut session, &mut host);
    assert_eq!(emitted.len(), 1);
    assert!(matches!(emitted[0], c::ClientMessage::Post(_)));
    assert_eq!(state_post.load(Ordering::Acquire), COMMIT_DISPATCHED);
    cancel_post.cancel();
    session.fail_pending("disconnected");
    assert!(matches!(
        post_rx.try_recv().unwrap(),
        CommitReply::PostDispatchLost
    ));
    // Subsequent duplicate host reply or expiry cannot produce a second outcome.
    assert!(session
        .result(
            c::ResultMessage {
                id: 4,
                result: serde_json::json!({"ok": true}),
            },
            &mut HashSet::new(),
        )
        .is_none());
    session.expire(
        &mut terminal::Terminals::default(),
        &handle,
        Instant::now() + Duration::from_secs(60),
    );
    assert!(!session.has_pending_replies());
}

#[tokio::test(start_paused = true)]
async fn keypress_before_paste_drains_current_generation_input_into_fifo_and_skips_stale() {
    let harness = RouteHarness::new(true).await;
    let (mut session, handle, mut host) = session_with_host_records().await;
    handle.generation.store(5, Ordering::Release);
    let mut terminals = terminal::Terminals::default();
    let _attachment = attach_controlled_terminal(&mut terminals, &mut session, &handle, "s1");

    let (input_tx, mut inputs) = mpsc::unbounded_channel();
    input_tx
        .send(make_input(&handle, 4, "s1", b"stale"))
        .unwrap();
    input_tx.send(make_input(&handle, 5, "s1", b"k1")).unwrap();
    input_tx.send(make_input(&handle, 5, "s1", b"k2")).unwrap();

    let (mut probes, probe_cancel) = spawn_parked_probe(&handle.cancel);
    let mut followers = HashSet::new();

    // A stale-generation paste commit is rejected without draining current inputs or cancelling probe.
    let stale_state = Arc::new(AtomicU8::new(COMMIT_PENDING));
    let (stale_tx, stale_rx) = oneshot::channel();
    assert!(commands::handle_session_command(
        QueuedCommand {
            command: Command::CommitTerminalPaste {
                generation: 4,
                session: "s1".into(),
                uploads: vec!["u0".into()],
                request_id: 200,
                deadline: Instant::now() + Duration::from_secs(30),
                cancel: CancellationToken::new(),
                commit_state: stale_state,
                reply: stale_tx,
            },
            admitted_sleep_gen: 0,
        },
        0,
        &mut session,
        &mut terminals,
        &mut followers,
        &mut inputs,
        &mut probes,
        &harness.client,
        &handle,
    )
    .await
    .is_none());
    assert!(matches!(
        stale_rx.await.unwrap(),
        CommitReply::PreDispatch(RemoteUploadError::Disconnected)
    ));
    assert!(!probe_cancel.is_cancelled());
    assert!(probes.has_task());

    // Current-generation paste drains accepted current-generation inputs first and cancels probe.
    let live_state = Arc::new(AtomicU8::new(COMMIT_PENDING));
    let (live_tx, _live_rx) = oneshot::channel();
    assert!(commands::handle_session_command(
        QueuedCommand {
            command: Command::CommitTerminalPaste {
                generation: 5,
                session: "s1".into(),
                uploads: vec!["u1".into()],
                request_id: 201,
                deadline: Instant::now() + Duration::from_secs(30),
                cancel: CancellationToken::new(),
                commit_state: live_state,
                reply: live_tx,
            },
            admitted_sleep_gen: 0,
        },
        0,
        &mut session,
        &mut terminals,
        &mut followers,
        &mut inputs,
        &mut probes,
        &harness.client,
        &handle,
    )
    .await
    .is_none());
    assert!(probe_cancel.is_cancelled());
    assert!(!probes.has_task());
    assert_eq!(probes.next_deadline(), Some(Instant::now()));

    let emitted = drain_decrypted_messages(&mut session, &mut host);
    assert_eq!(emitted.len(), 3);
    assert!(matches!(
        &emitted[0],
        c::ClientMessage::Input(inp) if inp.session == "s1" && inp.data.0 == b"k1"
    ));
    assert!(matches!(
        &emitted[1],
        c::ClientMessage::Input(inp) if inp.session == "s1" && inp.data.0 == b"k2"
    ));
    assert!(matches!(
        &emitted[2],
        c::ClientMessage::TerminalPasteUploads(p) if p.id == 201 && p.uploads == ["u1"]
    ));
}

#[tokio::test(start_paused = true)]
async fn stale_generation_and_stale_sleep_reject_all_command_families() {
    let harness = RouteHarness::new(true).await;
    let (mut session, handle, _host) = session_with_host_records().await;
    handle.generation.store(3, Ordering::Release);
    let mut terminals = terminal::Terminals::default();
    let mut followers = HashSet::new();
    let (_input_tx, mut inputs) = mpsc::unbounded_channel();
    let (mut probes, probe_cancel) = spawn_parked_probe(&handle.cancel);

    // Stale sleep_gen (< admitted_sleep_gen = 2) rejects Request, Overview, Claim, Attach, BeginUpload,
    // UploadRequest, AttachmentFetch, CommitMissionPost, CommitTerminalPaste, CancelUpload.
    let (req_tx, req_rx) = oneshot::channel();
    let (ov_tx, ov_rx) = oneshot::channel();
    let (claim_tx, claim_rx) = oneshot::channel();
    let (att_tx, att_rx) = oneshot::channel();
    let (beg_tx, beg_rx) = oneshot::channel();
    let (up_tx, up_rx) = oneshot::channel();
    let (fetch_tx, fetch_rx) = oneshot::channel();
    let (post_tx, post_rx) = oneshot::channel();
    let (paste_tx, paste_rx) = oneshot::channel();

    let stale_sleep_commands = vec![
        Command::request(
            c::ClientMessage::Overview(c::OverviewRequest { id: 10 }),
            req_tx,
        ),
        Command::Overview {
            owner: None,
            reply: ov_tx,
        },
        Command::Claim {
            session: "s1".into(),
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
            reply: claim_tx,
        },
        Command::Attach(
            RemoteTerminal {
                computer: "host".into(),
                session: "s1".into(),
                cols: 80,
                rows: 24,
                cell_width: 8,
                cell_height: 16,
                take_control: true,
                passive: false,
            },
            att_tx,
        ),
        Command::BeginUpload {
            generation: 3,
            terminal_session: None,
            required_features: &[c::UPLOAD_FEATURE],
            reply: beg_tx,
        },
        Command::UploadRequest {
            generation: 3,
            message: c::ClientMessage::UploadStart(c::UploadStartRequest {
                id: 11,
                name: "x".into(),
                size: 1,
                media_type: None,
                terminal_session: None,
            }),
            deadline: Instant::now() + Duration::from_secs(30),
            cancel: CancellationToken::new(),
            headroom_bytes: None,
            reply: up_tx,
        },
        Command::AttachmentFetch {
            generation: 3,
            request: c::AttachmentFetchRequest {
                id: 12,
                mission: "m1".into(),
                event_id: "e1".into(),
                index: 0,
                variant: c::AttachmentFetchVariant::Original,
                offset: 0,
                max_bytes: Some(16),
            },
            deadline: Instant::now() + Duration::from_secs(30),
            cancel: CancellationToken::new(),
            headroom_bytes: None,
            reply: fetch_tx,
        },
        Command::CommitMissionPost {
            generation: 3,
            mission: "m1".into(),
            to: vec![],
            text: "hi".into(),
            uploads: vec!["u1".into()],
            request_id: 13,
            deadline: Instant::now() + Duration::from_secs(30),
            cancel: CancellationToken::new(),
            commit_state: Arc::new(AtomicU8::new(COMMIT_PENDING)),
            reply: post_tx,
        },
        Command::CommitTerminalPaste {
            generation: 3,
            session: "s1".into(),
            uploads: vec!["u1".into()],
            request_id: 14,
            deadline: Instant::now() + Duration::from_secs(30),
            cancel: CancellationToken::new(),
            commit_state: Arc::new(AtomicU8::new(COMMIT_PENDING)),
            reply: paste_tx,
        },
        Command::CancelUpload {
            generation: 3,
            upload_id: "u1".into(),
        },
    ];
    for command in stale_sleep_commands {
        assert!(commands::handle_session_command(
            QueuedCommand {
                command,
                admitted_sleep_gen: 1,
            },
            2,
            &mut session,
            &mut terminals,
            &mut followers,
            &mut inputs,
            &mut probes,
            &harness.client,
            &handle,
        )
        .await
        .is_none());
    }
    assert_eq!(req_rx.await.unwrap().unwrap_err().message, SLEEPING_ERROR);
    assert_eq!(ov_rx.await.unwrap().unwrap_err().message, SLEEPING_ERROR);
    assert_eq!(claim_rx.await.unwrap().unwrap_err().message, SLEEPING_ERROR);
    assert!(matches!(att_rx.await.unwrap(), Err(err) if err == SLEEPING_ERROR));
    assert!(matches!(
        beg_rx.await.unwrap(),
        Err(RemoteUploadError::Disconnected)
    ));
    assert!(matches!(
        up_rx.await.unwrap(),
        UploadAdmit::Rejected(err)
            if err.upload_error == Some(Box::new(RemoteUploadError::Disconnected))
    ));
    assert!(matches!(
        fetch_rx.await.unwrap(),
        UploadAdmit::Rejected(err) if err.message == "Remote connection dropped during download."
    ));
    assert!(matches!(
        post_rx.await.unwrap(),
        CommitReply::PreDispatch(RemoteUploadError::Disconnected)
    ));
    assert!(matches!(
        paste_rx.await.unwrap(),
        CommitReply::PreDispatch(RemoteUploadError::Disconnected)
    ));
    assert!(session.outgoing.is_empty());
    assert!(!probe_cancel.is_cancelled());

    // Local Follow/Detach still apply even when admitted_sleep_gen < conn_sleep_gen.
    assert!(commands::handle_session_command(
        QueuedCommand {
            command: Command::Follow(7, true),
            admitted_sleep_gen: 1,
        },
        2,
        &mut session,
        &mut terminals,
        &mut followers,
        &mut inputs,
        &mut probes,
        &harness.client,
        &handle,
    )
    .await
    .is_none());
    assert!(followers.contains(&7));

    // Stale generation (!= 3) with current sleep_gen rejects upload/fetch/commit/cancel.
    let (beg2_tx, beg2_rx) = oneshot::channel();
    let (up2_tx, up2_rx) = oneshot::channel();
    let (fetch2_tx, fetch2_rx) = oneshot::channel();
    let (post2_tx, post2_rx) = oneshot::channel();
    for command in [
        Command::BeginUpload {
            generation: 2,
            terminal_session: None,
            required_features: &[c::UPLOAD_FEATURE],
            reply: beg2_tx,
        },
        Command::UploadRequest {
            generation: 2,
            message: c::ClientMessage::UploadStart(c::UploadStartRequest {
                id: 21,
                name: "x".into(),
                size: 1,
                media_type: None,
                terminal_session: None,
            }),
            deadline: Instant::now() + Duration::from_secs(30),
            cancel: CancellationToken::new(),
            headroom_bytes: None,
            reply: up2_tx,
        },
        Command::AttachmentFetch {
            generation: 2,
            request: c::AttachmentFetchRequest {
                id: 22,
                mission: "m1".into(),
                event_id: "e1".into(),
                index: 0,
                variant: c::AttachmentFetchVariant::Original,
                offset: 0,
                max_bytes: Some(16),
            },
            deadline: Instant::now() + Duration::from_secs(30),
            cancel: CancellationToken::new(),
            headroom_bytes: None,
            reply: fetch2_tx,
        },
        Command::CommitMissionPost {
            generation: 2,
            mission: "m1".into(),
            to: vec![],
            text: "hi".into(),
            uploads: vec!["u1".into()],
            request_id: 23,
            deadline: Instant::now() + Duration::from_secs(30),
            cancel: CancellationToken::new(),
            commit_state: Arc::new(AtomicU8::new(COMMIT_PENDING)),
            reply: post2_tx,
        },
        Command::CancelUpload {
            generation: 2,
            upload_id: "u1".into(),
        },
    ] {
        assert!(commands::handle_session_command(
            QueuedCommand {
                command,
                admitted_sleep_gen: 2,
            },
            2,
            &mut session,
            &mut terminals,
            &mut followers,
            &mut inputs,
            &mut probes,
            &harness.client,
            &handle,
        )
        .await
        .is_none());
    }
    assert!(matches!(
        beg2_rx.await.unwrap(),
        Err(RemoteUploadError::Disconnected)
    ));
    assert!(matches!(
        up2_rx.await.unwrap(),
        UploadAdmit::Rejected(err)
            if err.upload_error == Some(Box::new(RemoteUploadError::Disconnected))
    ));
    assert!(matches!(
        fetch2_rx.await.unwrap(),
        UploadAdmit::Rejected(err) if err.message == "Remote connection dropped during download."
    ));
    assert!(matches!(
        post2_rx.await.unwrap(),
        CommitReply::PreDispatch(RemoteUploadError::Disconnected)
    ));
    assert!(!probe_cancel.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn upload_fifo_headroom_and_probe_cancellation_preserve_sibling_traffic() {
    let harness = RouteHarness::new(true).await;
    let (mut session, handle, mut host) = session_with_host_records().await;
    let mut terminals = terminal::Terminals::default();
    let mut followers = HashSet::new();
    let (_input_tx, mut inputs) = mpsc::unbounded_channel();
    let (mut probes, probe_cancel) = spawn_parked_probe(&handle.cancel);

    // Fill outgoing queue close enough to MAX_MESSAGE_SIZE that a chunk needing 256 KiB headroom
    // returns RetryHeadroom while leaving probe untouched and allowing sibling ping + input.
    let filler_len = c::MAX_MESSAGE_SIZE - 260 * 1024;
    session
        .queue(c::ClientMessage::Action(Box::new(
            c::ActionRequest::Rename {
                id: 1,
                target: c::ActionTarget {
                    kind: c::ActionKind::Tab,
                    id: "t".into(),
                },
                name: "x".repeat(filler_len),
            },
        )))
        .unwrap();

    let chunk_a = c::ClientMessage::UploadChunk(c::UploadChunkRequest {
        id: 2,
        upload_id: "u1".into(),
        offset: 0,
        data: c::TerminalBytes(vec![b'A'; 8 * 1024]),
    });
    let (tx1, rx1) = oneshot::channel();
    assert!(commands::handle_session_command(
        QueuedCommand {
            command: Command::UploadRequest {
                generation: handle.generation(),
                message: chunk_a.clone(),
                deadline: Instant::now() + Duration::from_secs(30),
                cancel: CancellationToken::new(),
                headroom_bytes: Some(256 * 1024),
                reply: tx1,
            },
            admitted_sleep_gen: 0,
        },
        0,
        &mut session,
        &mut terminals,
        &mut followers,
        &mut inputs,
        &mut probes,
        &harness.client,
        &handle,
    )
    .await
    .is_none());
    assert!(matches!(rx1.await.unwrap(), UploadAdmit::RetryHeadroom));
    assert!(!probe_cancel.is_cancelled());

    // Sibling ping and terminal input still fit inside the reserved 256 KiB headroom.
    session
        .queue(c::ClientMessage::Ping(c::PingRequest { id: 3 }))
        .unwrap();
    session
        .input(
            make_input(&handle, handle.generation(), "s1", b"hi"),
            &handle,
        )
        .unwrap();

    // Drain outgoing so headroom is restored; now two upload chunks admit in strict FIFO order
    // and cancel/reschedule the in-flight probe.
    let _ = drain_outgoing(&mut session);
    let chunk_b = c::ClientMessage::UploadChunk(c::UploadChunkRequest {
        id: 4,
        upload_id: "u1".into(),
        offset: 8 * 1024,
        data: c::TerminalBytes(vec![b'B'; 16]),
    });
    for msg in [chunk_a, chunk_b] {
        let (tx, rx) = oneshot::channel();
        assert!(commands::handle_session_command(
            QueuedCommand {
                command: Command::UploadRequest {
                    generation: handle.generation(),
                    message: msg,
                    deadline: Instant::now() + Duration::from_secs(30),
                    cancel: CancellationToken::new(),
                    headroom_bytes: Some(256 * 1024),
                    reply: tx,
                },
                admitted_sleep_gen: 0,
            },
            0,
            &mut session,
            &mut terminals,
            &mut followers,
            &mut inputs,
            &mut probes,
            &harness.client,
            &handle,
        )
        .await
        .is_none());
        assert!(matches!(rx.await.unwrap(), UploadAdmit::Admitted(_)));
    }
    assert!(probe_cancel.is_cancelled());
    assert_eq!(probes.next_deadline(), Some(Instant::now()));

    let emitted = drain_decrypted_messages(&mut session, &mut host);
    assert_eq!(emitted.len(), 2);
    assert!(matches!(
        &emitted[0],
        c::ClientMessage::UploadChunk(c) if c.id == 2 && c.offset == 0
    ));
    assert!(matches!(
        &emitted[1],
        c::ClientMessage::UploadChunk(c) if c.id == 4 && c.offset == 8 * 1024
    ));
}

#[tokio::test(start_paused = true)]
async fn writer_saturation_prioritizes_probe_ping_respects_sleep_fence_and_preserves_fifo() {
    let harness = RouteHarness::new(true).await;
    let (mut session, handle, mut host) = session_with_host_records().await;
    let computer = dummy_computer();
    let mut terminals = terminal::Terminals::default();
    let (_cmd_tx, commands) = mpsc::channel(4);
    let (_power_tx, mut power_rx) = watch::channel(liveness::PowerSnapshot::awake());
    let writer_close = session.writer.close_handle();

    let (r1_tx, _r1_rx) = oneshot::channel();
    let (r2_tx, _r2_rx) = oneshot::channel();
    assert!(session.request(
        c::ClientMessage::Action(Box::new(c::ActionRequest::Rename {
            id: 1,
            target: c::ActionTarget {
                kind: c::ActionKind::Tab,
                id: "t".into(),
            },
            name: "first".into(),
        })),
        r1_tx,
    ));
    assert!(session.request(
        c::ClientMessage::Action(Box::new(c::ActionRequest::Rename {
            id: 2,
            target: c::ActionTarget {
                kind: c::ActionKind::Tab,
                id: "t".into(),
            },
            name: "second".into(),
        })),
        r2_tx,
    ));

    let mut probe = Probe::default();
    probe.on_refresh(Instant::now(), Instant::now()).unwrap();

    // Capacity-1 writer channel models saturation: probe ping takes the first available slot,
    // followed by the queued requests in exact FIFO order.
    let (tx, mut rx) = mpsc::channel::<Frame>(1);
    let permit = tx.try_reserve().unwrap();
    assert!(matches!(
        commands::send_next_writer_frame(
            permit,
            &mut session,
            &mut probe,
            &handle,
            &harness.client,
            &computer,
            &mut terminals,
            &commands,
            &mut power_rx,
            &writer_close,
            0,
        ),
        commands::WriterStep::Sent
    ));
    // Channel is now saturated until consumer pops the ping.
    assert!(matches!(
        tx.try_reserve(),
        Err(mpsc::error::TrySendError::Full(_))
    ));
    assert!(matches!(rx.try_recv().unwrap().message, Message::Ping(_)));

    let mut renames = Vec::new();
    for _ in 0..2 {
        let permit = tx.try_reserve().unwrap();
        assert!(matches!(
            commands::send_next_writer_frame(
                permit,
                &mut session,
                &mut probe,
                &handle,
                &harness.client,
                &computer,
                &mut terminals,
                &commands,
                &mut power_rx,
                &writer_close,
                0,
            ),
            commands::WriterStep::Sent
        ));
        let Message::Binary(bytes) = rx.try_recv().unwrap().message else {
            panic!("expected encrypted binary frame");
        };
        let data = host.receive(&bytes).unwrap().unwrap();
        let c::ClientMessage::Action(action) = serde_json::from_slice(&data).unwrap() else {
            panic!("expected action");
        };
        let c::ActionRequest::Rename { name, .. } = *action else {
            panic!("expected rename");
        };
        renames.push(name);
        host.handled();
    }
    assert_eq!(renames, ["first", "second"]);

    // Once writer_close advances past applied_sleep_gen, send_next_writer_frame refuses to emit
    // and returns SessionOutcome::Power without consuming probe.
    probe.on_refresh(Instant::now(), Instant::now()).unwrap();
    writer_close.trigger_close(
        Some(1),
        CloseCode::Away,
        Instant::now() + Duration::from_secs(1),
        None,
    );
    let permit = tx.try_reserve().unwrap();
    assert!(matches!(
        commands::send_next_writer_frame(
            permit,
            &mut session,
            &mut probe,
            &handle,
            &harness.client,
            &computer,
            &mut terminals,
            &commands,
            &mut power_rx,
            &writer_close,
            0,
        ),
        commands::WriterStep::Outcome(SessionOutcome::Power(_))
    ));
    assert!(rx.try_recv().is_err());
    assert!(probe.take_ping());
}

#[tokio::test(start_paused = true)]
async fn inbound_frame_handles_power_close_closing_reasons_and_single_reply_outcome() {
    let harness = RouteHarness::new(true).await;
    let (mut session, handle, mut host) = session_with_host_records().await;
    let computer = dummy_computer();
    let mut terminals = terminal::Terminals::default();
    let followers = HashSet::from([1u64]);
    let mut feeds = HashSet::new();
    let mut clipboards = Clipboards::default();
    let mut probe = Probe::default();
    let mut last_received = Instant::now();
    let mut last_use = Instant::now();
    let (power_tx, mut power_rx) = watch::channel(liveness::PowerSnapshot::awake());
    let writer_close = session.writer.close_handle();

    // Send one read request so host reply is valid (not premature) and does not delay upgrades.
    let (reply_tx, mut reply_rx) = oneshot::channel();
    assert!(!session.request(
        c::ClientMessage::Action(Box::new(c::ActionRequest::Catalog { id: 42 })),
        reply_tx,
    ));
    assert!(session.has_pending(42));
    let _ = drain_decrypted_messages(&mut session, &mut host);

    // Encrypt two replies for the same id 42 (Result, then duplicate Error).
    let encrypt_host = |host: &mut Records, msg: &c::HostMessage| -> Vec<Vec<u8>> {
        host.queue(serde_json::to_vec(msg).unwrap()).unwrap();
        let mut out = Vec::new();
        while let Some(frame) = host.next_frame().unwrap() {
            out.push(frame);
        }
        out
    };
    let result_frames = encrypt_host(
        &mut host,
        &c::HostMessage::Result(c::ResultMessage {
            id: 42,
            result: serde_json::json!({"ok": true}),
        }),
    );
    let duplicate_err_frames = encrypt_host(
        &mut host,
        &c::HostMessage::Error(c::ErrorMessage {
            id: Some(42),
            code: c::ErrorCode::Failed,
            message: "duplicate".into(),
            worktree_error: None,
            version_gate: None,
            versions: None,
        }),
    );
    let credit_before = session.records.send_credit();
    for frame in result_frames.into_iter().chain(duplicate_err_frames) {
        assert!(matches!(
            inbound::handle_incoming_frame(
                Some(Ok(Message::Binary(frame.into()))),
                &mut session,
                &mut terminals,
                &followers,
                &mut feeds,
                &mut clipboards,
                &mut probe,
                &mut last_received,
                &mut last_use,
                RouteKind::Relay,
                &harness.client,
                &computer,
                &handle,
                &mut power_rx,
                &writer_close,
                0,
            ),
            inbound::InboundAction::Continue
        ));
    }
    assert_eq!(
        reply_rx.try_recv().unwrap().unwrap(),
        serde_json::json!({"ok": true})
    );
    assert!(!session.has_pending_replies());
    assert_eq!(session.records.send_credit(), credit_before);

    // Closing(RouteDisabled) returns SessionOutcome::RouteDisabled directly.
    let closing_frames = encrypt_host(
        &mut host,
        &c::HostMessage::Closing(c::Closing {
            reason: c::ClosingReason::RouteDisabled,
        }),
    );
    let mut saw_route_disabled = false;
    for frame in closing_frames {
        if let inbound::InboundAction::Outcome(SessionOutcome::RouteDisabled) =
            inbound::handle_incoming_frame(
                Some(Ok(Message::Binary(frame.into()))),
                &mut session,
                &mut terminals,
                &followers,
                &mut feeds,
                &mut clipboards,
                &mut probe,
                &mut last_received,
                &mut last_use,
                RouteKind::Lan,
                &harness.client,
                &computer,
                &handle,
                &mut power_rx,
                &writer_close,
                0,
            )
        {
            saw_route_disabled = true;
        }
    }
    assert!(saw_route_disabled);

    // WebSocket Close during sleep returns SessionOutcome::Power instead of Lost.
    let mut sleeping_snap = liveness::PowerSnapshot::awake();
    sleeping_snap.sleeping = true;
    sleeping_snap.generation = 1;
    sleeping_snap.last_sleep_gen = 1;
    power_tx.send_replace(sleeping_snap);
    assert!(matches!(
        inbound::handle_incoming_frame(
            Some(Ok(Message::Close(None))),
            &mut session,
            &mut terminals,
            &followers,
            &mut feeds,
            &mut clipboards,
            &mut probe,
            &mut last_received,
            &mut last_use,
            RouteKind::Relay,
            &harness.client,
            &computer,
            &handle,
            &mut power_rx,
            &writer_close,
            0,
        ),
        inbound::InboundAction::Outcome(SessionOutcome::Power(snap)) if snap.last_sleep_gen == 1
    ));
}

#[tokio::test(start_paused = true)]
async fn probe_handler_keeps_reads_non_cancelling_and_rechecks_policy_epochs() {
    let harness = RouteHarness::new(true).await;
    let (mut session, handle, _host) = session_with_host_records().await;
    session
        .features
        .insert(c::POST_ATTACHMENTS_FEATURE.to_owned());
    let mut terminals = terminal::Terminals::default();
    let mut followers = HashSet::new();
    let (_input_tx, mut inputs) = mpsc::unbounded_channel();
    let (mut probes, probe_cancel) = spawn_parked_probe(&handle.cancel);

    // Read Request and AttachmentFetch must NOT cancel an in-flight higher-route probe.
    let (read_tx, _read_rx) = oneshot::channel();
    let (fetch_tx, fetch_rx) = oneshot::channel();
    for cmd in [
        Command::request(
            c::ClientMessage::Action(Box::new(c::ActionRequest::Catalog { id: 1 })),
            read_tx,
        ),
        Command::AttachmentFetch {
            generation: handle.generation(),
            request: c::AttachmentFetchRequest {
                id: 2,
                mission: "m1".into(),
                event_id: "e1".into(),
                index: 0,
                variant: c::AttachmentFetchVariant::Original,
                offset: 0,
                max_bytes: Some(128),
            },
            deadline: Instant::now() + Duration::from_secs(30),
            cancel: CancellationToken::new(),
            headroom_bytes: None,
            reply: fetch_tx,
        },
    ] {
        assert!(commands::handle_session_command(
            QueuedCommand {
                command: cmd,
                admitted_sleep_gen: 0,
            },
            0,
            &mut session,
            &mut terminals,
            &mut followers,
            &mut inputs,
            &mut probes,
            &harness.client,
            &handle,
        )
        .await
        .is_none());
    }
    assert!(matches!(fetch_rx.await.unwrap(), UploadAdmit::Admitted(_)));
    assert!(!probe_cancel.is_cancelled());
    assert!(probes.has_task());

    // BeginUpload cancels the in-flight probe and reschedules for immediate retry once writes settle.
    let (beg_tx, beg_rx) = oneshot::channel();
    assert!(commands::handle_session_command(
        QueuedCommand {
            command: Command::BeginUpload {
                generation: handle.generation(),
                terminal_session: None,
                required_features: &[c::UPLOAD_FEATURE],
                reply: beg_tx,
            },
            admitted_sleep_gen: 0,
        },
        0,
        &mut session,
        &mut terminals,
        &mut followers,
        &mut inputs,
        &mut probes,
        &harness.client,
        &handle,
    )
    .await
    .is_none());
    let _upload_session = beg_rx.await.unwrap().unwrap();
    assert!(probe_cancel.is_cancelled());
    assert!(!probes.has_task());
    assert_eq!(probes.next_deadline(), Some(Instant::now()));

    // Seed directory with LAN + Relay so LAN ranks higher than active Relay.
    let keys = harness.client.keys().await.unwrap();
    let fp = keys.0.keys().next().unwrap().clone();
    {
        let mut cached = harness.client.cached().await;
        cached.local.update(
            "https://relay.invalid",
            &[Computer {
                id: fp.clone(),
                fingerprint: fp.clone(),
                name: "host".into(),
                online: true,
                paired: true,
                relay_host_id: Some("2".into()),
                ..Default::default()
            }],
            &keys,
        );
        cached
            .local
            .set_saved_endpoint(
                &fp,
                RouteKind::Lan,
                DirectEndpoint {
                    address: "192.168.1.50".into(),
                    port: 41920,
                },
            )
            .unwrap();
    }
    let active_target = DialTarget::Relay {
        context: Context {
            origin: "https://relay.invalid".into(),
            host_id: "1".into(),
            name: "client".into(),
            credential: Secret("token".into()),
        },
        host_id: "2".into(),
    };

    // Non-user policy epoch change with unchanged higher_targets keeps an existing in-flight probe alive.
    let (mut probes2, probe2_cancel) = spawn_parked_probe(&handle.cancel);
    let mut policy_epoch = handle.subscribe_policy_epoch();
    let mut last_user_epoch = handle.user_policy_epoch();
    handle.notify_relay_updated();
    assert!(probes2
        .on_policy_epoch_changed(
            &mut policy_epoch,
            &mut last_user_epoch,
            &harness.client,
            &fp,
            Some(("https://relay.invalid", "2")),
            &active_target,
            &RelayCooldown::default(),
            &handle,
        )
        .await
        .is_none());
    assert!(!probe2_cancel.is_cancelled());
    assert!(probes2.has_task());

    // User policy epoch change cancels the in-flight probe and reschedules immediate retry.
    handle.notify_policy_changed();
    assert!(probes2
        .on_policy_epoch_changed(
            &mut policy_epoch,
            &mut last_user_epoch,
            &harness.client,
            &fp,
            Some(("https://relay.invalid", "2")),
            &active_target,
            &RelayCooldown::default(),
            &handle,
        )
        .await
        .is_none());
    assert!(probe2_cancel.is_cancelled());
    assert!(!probes2.has_task());
    assert_eq!(probes2.next_deadline(), Some(Instant::now()));

    // Policy epoch change when computer is turned off returns SessionOutcome::TurnedOff immediately.
    {
        let mut cached = harness.client.cached().await;
        cached
            .local
            .set_route_override(
                &fp,
                ComputerRoutePolicy {
                    use_default: true,
                    order: RouteKind::default_priority(),
                    disabled: vec![RouteKind::Lan, RouteKind::Relay],
                    turned_off: true,
                },
            )
            .unwrap();
    }
    handle.notify_policy_changed();
    let outcome = probes2
        .on_policy_epoch_changed(
            &mut policy_epoch,
            &mut last_user_epoch,
            &harness.client,
            &fp,
            Some(("https://relay.invalid", "2")),
            &active_target,
            &RelayCooldown::default(),
            &handle,
        )
        .await;
    assert!(matches!(outcome, Some(SessionOutcome::TurnedOff)));
}
