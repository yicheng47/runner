use super::*;

fn rename(id: u64, name: &str) -> c::ClientMessage {
    c::ClientMessage::Action(Box::new(c::ActionRequest::Rename {
        id,
        target: c::ActionTarget {
            kind: c::ActionKind::Tab,
            id: "tab".into(),
        },
        name: name.into(),
    }))
}

fn drain_renames(session: &mut Session, host: &mut Records) -> Vec<String> {
    let mut applied = Vec::new();
    while let Some(frame) = session.frame().unwrap() {
        let Message::Binary(bytes) = frame.message else {
            panic!()
        };
        if let Some(data) = host.receive(&bytes).unwrap() {
            let c::ClientMessage::Action(action) = serde_json::from_slice(&data).unwrap() else {
                panic!()
            };
            let c::ActionRequest::Rename { name, .. } = *action else {
                panic!()
            };
            applied.push(name);
            host.handled();
        }
    }
    applied
}

#[tokio::test(start_paused = true)]
async fn expired_rename_never_reaches_host_when_credit_returns() {
    let (mut session, handle, mut host) = session_with_host_records().await;
    session
        .records
        .queue(vec![0; channel::INITIAL_CREDIT])
        .unwrap();
    while let Some(frame) = session.records.next_frame().unwrap() {
        if host.receive(&frame).unwrap().is_some() {
            host.handled();
        }
    }
    assert_eq!(session.records.send_credit(), 0);
    assert!(!session.records.sending());
    let (tx, rx) = oneshot::channel();
    assert!(session.request(rename(1, "expired"), tx));
    assert!(session.frame().unwrap().is_none());
    assert!(!session.records.sending());
    assert_eq!(
        session.queued,
        serde_json::to_vec(&rename(1, "expired")).unwrap().len()
    );
    assert_eq!(*session.outgoing_bytes_tx.borrow(), session.queued);
    tokio::time::advance(Duration::from_secs(30)).await;
    session.expire(&mut terminal::Terminals::default(), &handle, Instant::now());
    assert_eq!(
        rx.await.unwrap().unwrap_err().message,
        "Remote request timed out"
    );

    assert_eq!(session.queued, 0);
    assert_eq!(*session.outgoing_bytes_tx.borrow(), 0);
    let (tx, survivor) = oneshot::channel();
    assert!(session.request(rename(2, "survivor"), tx));
    while let Some(credit) = host.next_frame().unwrap() {
        assert!(session.records.receive(&credit).unwrap().is_none());
    }
    assert_eq!(drain_renames(&mut session, &mut host), ["survivor"]);
    session.result(
        c::ResultMessage {
            id: 2,
            result: true.into(),
        },
        &mut HashSet::new(),
    );
    assert_eq!(survivor.await.unwrap().unwrap(), true);
    assert!(!session.has_pending_replies());
    assert_eq!(*session.outgoing_bytes_tx.borrow(), 0);
}

#[tokio::test(start_paused = true)]
async fn reservation_and_wake_backlog_share_the_request_deadline() {
    let (mut session, mut handle, mut host) = session_with_host_records().await;
    let (tx, mut commands) = mpsc::channel(1);
    handle.tx = tx;
    let permit = handle.tx.reserve().await.unwrap();
    let mut blocked = Box::pin(handle.request(|id| rename(id, "blocked")));
    assert!(futures_util::poll!(&mut blocked).is_pending());
    tokio::time::advance(Duration::from_secs(30)).await;
    let (dispatch, error) = blocked.await.unwrap_err();
    assert_eq!(dispatch, Dispatch::Unsent);
    assert_eq!(error.message, "Remote request timed out");
    drop(permit);
    assert!(commands.is_empty());

    for wait in [19, 20] {
        let permit = handle.tx.reserve().await.unwrap();
        let mut call = Box::pin(handle.request(|id| rename(id, "wake")));
        assert!(futures_util::poll!(&mut call).is_pending());
        tokio::time::advance(Duration::from_secs(10)).await;
        drop(permit);
        assert!(futures_util::poll!(&mut call).is_pending());
        let mut pending = VecDeque::new();
        drain_park_commands_on_wake(
            &mut commands,
            &mut HashSet::new(),
            &mut HashSet::new(),
            &mut terminal::Terminals::default(),
            &mut pending,
            0,
        );
        assert_eq!(pending.len(), 1);
        tokio::time::advance(Duration::from_secs(wait)).await;
        let queued = next_command(&mut pending, &mut commands).await.unwrap();
        let Command::Request(message, reply, guard) = queued.command else {
            panic!()
        };
        // Do not poll the caller or fire the session expiry timer before admission or dispatch.
        assert!(!reply.is_closed());
        assert_eq!(session.admit_request(message, reply, guard), wait == 19);
        if wait == 19 {
            assert_eq!(session.deadline(), Instant::now() + Duration::from_secs(1));
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert!(drain_renames(&mut session, &mut host).is_empty());
        let (dispatch, error) = call.await.unwrap_err();
        assert_eq!(dispatch, Dispatch::Unsent);
        assert_eq!(error.message, "Remote request timed out");
        assert!(!session.has_pending_replies());
        assert_eq!(*session.outgoing_bytes_tx.borrow(), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn closed_callers_are_skipped_at_admission_and_before_encryption() {
    let (mut session, _, mut host) = session_with_host_records().await;
    let (tx, rx) = oneshot::channel();
    drop(rx);
    assert!(!session.request(rename(1, "closed"), tx));
    assert!(session.outgoing.is_empty());

    let (first, first_rx) = oneshot::channel();
    let (abandoned, abandoned_rx) = oneshot::channel();
    let (last, last_rx) = oneshot::channel();
    assert!(session.request(rename(2, "first"), first));
    assert!(session.request(rename(3, "abandoned"), abandoned));
    assert!(session.request(rename(4, "last"), last));
    drop(abandoned_rx);
    assert_eq!(drain_renames(&mut session, &mut host), ["first", "last"]);
    assert!(!session.has_pending(3));
    assert_eq!(*session.outgoing_bytes_tx.borrow(), 0);
    for (id, rx) in [(2, first_rx), (4, last_rx)] {
        session.result(
            c::ResultMessage {
                id,
                result: id.into(),
            },
            &mut HashSet::new(),
        );
        assert_eq!(rx.await.unwrap().unwrap(), id);
    }
    assert!(!session.has_pending_write());
}

#[tokio::test(start_paused = true)]
async fn paced_records_finish_after_timeout_but_the_next_expired_rename_is_never_sent() {
    let harness = RouteHarness::new(true).await;
    let mut events = harness.events.subscribe();
    harness.client.follow("2".into(), 1, true).await.unwrap();
    RouteHarness::wait_connection_state(&mut events, "connected").await;
    let route = harness.client.route("2").await.unwrap();
    let generation = route.generation();
    let mut pongs = route.companion_pongs_tx.subscribe();
    wait_at_least(&mut pongs, 1, "first companion pong").await;
    route.request(|id| rename(id, "before")).await.unwrap();
    let gate = &harness.service.gate;
    let mut blocked = gate.writes_blocked.subscribe();
    let mut frames = harness.service.binaries.subscribe();
    let initial = *frames.borrow_and_update();
    gate.block_writes.store(true, Ordering::Release);

    // Larger than the writer channel plus six paced frames. The route still owns a tail at expiry.
    let large = "x".repeat(1000 * 1024);
    let mut started = Box::pin(route.request(|id| rename(id, &large)));
    assert!(futures_util::poll!(&mut started).is_pending());
    wait_at_least(&mut blocked, 1, "blocked first record").await;
    let mut waiting = Box::pin(route.request(|id| rename(id, "expired")));
    assert!(futures_util::poll!(&mut waiting).is_pending());
    let mut after = Box::pin(route.request(|id| rename(id, "after")));
    for n in 1..=6 {
        if n == 5 {
            assert!(futures_util::poll!(&mut after).is_pending());
        }
        tokio::time::advance(Duration::from_secs(5)).await;
        gate.allow_one_write.store(true, Ordering::Release);
        gate.writer.wake();
        wait_at_least(&mut frames, initial + n, "paced record").await;
    }
    let (dispatch, err) = started.await.unwrap_err();
    assert_eq!(dispatch, Dispatch::PossiblyDispatched);
    assert_eq!(err.message, "Remote request timed out");
    let (dispatch, err) = waiting.await.unwrap_err();
    assert_eq!(dispatch, Dispatch::Unsent);
    assert_eq!(err.message, "Remote request timed out");
    assert_eq!(*harness.service.renames.lock().unwrap(), ["before"]);

    gate.block_writes.store(false, Ordering::Release);
    gate.writer.wake();
    after.await.unwrap();
    wait_at_least(&mut pongs, 2, "companion pong after drain").await;
    assert_eq!(route.generation(), generation);
    assert_eq!(harness.service.opens.load(Ordering::Acquire), 1);

    gate.block_reads.store(true, Ordering::Release);
    harness.http.refresh();
    RouteHarness::wait_connection_state(&mut events, "reconnecting").await;
    gate.block_reads.store(false, Ordering::Release);
    gate.reader.wake();
    RouteHarness::wait_connection_state(&mut events, "connected").await;
    assert!(route.generation() > generation);
    harness.client.overview("2".into()).await.unwrap();
    let applied = harness.service.renames.lock().unwrap();
    assert_eq!(applied.len(), 3);
    assert_eq!(applied[1], large);
    assert_eq!(applied[2], "after");
}

#[tokio::test(start_paused = true)]
async fn reply_lost_after_host_rename_is_uncertain_and_never_replayed() {
    let harness = RouteHarness::new(true).await;
    let mut events = harness.events.subscribe();
    harness.client.follow("2".into(), 1, true).await.unwrap();
    RouteHarness::wait_connection_state(&mut events, "connected").await;
    let route = harness.client.route("2").await.unwrap();
    let generation = route.generation();
    harness
        .service
        .lose_rename_reply
        .store(true, Ordering::Release);
    let (dispatch, _) = route.request(|id| rename(id, "applied")).await.unwrap_err();
    assert_eq!(dispatch, Dispatch::PossiblyDispatched);
    assert_eq!(*harness.service.renames.lock().unwrap(), ["applied"]);
    RouteHarness::wait_connection_state(&mut events, "connected").await;
    assert!(route.generation() > generation);
    route.request(|id| rename(id, "next")).await.unwrap();
    assert_eq!(
        *harness.service.renames.lock().unwrap(),
        ["applied", "next"]
    );
}

#[tokio::test(start_paused = true)]
async fn timeout_keeps_route_upgrade_blocked_until_the_writer_finishes_the_last_record() {
    let (mut session, handle, mut host) = session_with_host_records().await;
    let (reply, receive) = oneshot::channel();
    let message = rename(1, &"x".repeat(channel::MAX_RECORD_BODY));
    let len = serde_json::to_vec(&message).unwrap().len();
    assert!(session.request(message.clone(), reply));
    let first = session.frame().unwrap().unwrap();
    let Message::Binary(bytes) = first.message else {
        panic!()
    };
    assert!(host.receive(&bytes).unwrap().is_none());
    tokio::time::advance(Duration::from_secs(30)).await;
    session.expire(&mut terminal::Terminals::default(), &handle, Instant::now());
    assert_eq!(
        receive.await.unwrap().unwrap_err().message,
        "Remote request timed out"
    );
    assert_eq!(
        *session.outgoing_bytes_tx.borrow(),
        len - channel::MAX_RECORD_BODY
    );
    assert!(
        session.has_pending_write(),
        "upgrade could strand a partial message"
    );
    let last = session.frame().unwrap().unwrap();
    assert!(
        session.has_pending_write(),
        "upgrade could discard the final writer frame"
    );
    let Message::Binary(bytes) = &last.message else {
        panic!()
    };
    let data = host.receive(bytes).unwrap().unwrap();
    assert_eq!(
        serde_json::from_slice::<c::ClientMessage>(&data).unwrap(),
        message
    );
    drop(last);
    assert!(!session.has_pending_write());
    assert_eq!(*session.outgoing_bytes_tx.borrow(), 0);
}

#[tokio::test(start_paused = true)]
async fn late_host_success_and_refusal_lose_to_the_deadline_before_the_timer_runs() {
    let (mut session, _, mut host) = session_with_host_records().await;
    let (first, success) = oneshot::channel();
    let (second, refusal) = oneshot::channel();
    assert!(session.request(rename(1, "first"), first));
    assert!(session.request(rename(2, "second"), second));
    assert_eq!(drain_renames(&mut session, &mut host), ["first", "second"]);
    tokio::time::advance(Duration::from_secs(30)).await;
    let (last, mut survivor) = oneshot::channel();
    assert!(session.request(rename(3, "last"), last));
    let mut feeds = HashSet::new();
    answer(&mut session, &mut feeds, 1, false);
    answer(&mut session, &mut feeds, 2, true);
    for receive in [success, refusal] {
        let error = receive.await.unwrap().unwrap_err();
        assert_eq!(error.message, "Remote request timed out");
        assert!(error.remote_dispatch.is_none());
    }
    assert!(survivor.try_recv().is_err());
    assert_eq!(drain_renames(&mut session, &mut host), ["last"]);
    session.result(
        c::ResultMessage {
            id: 3,
            result: 3.into(),
        },
        &mut feeds,
    );
    assert_eq!(survivor.await.unwrap().unwrap(), 3);
    assert!(!session.has_pending_replies());
}

#[tokio::test(start_paused = true)]
async fn premature_reply_cannot_acknowledge_a_queued_write() {
    let (mut session, mut handle, mut host) = session_with_host_records().await;
    let (tx, mut commands) = mpsc::channel(1);
    handle.tx = tx;
    let mut call = Box::pin(handle.request(|id| rename(id, "never sent")));
    assert!(futures_util::poll!(&mut call).is_pending());
    let Command::Request(message, reply, guard) = commands.try_recv().unwrap().command else {
        panic!()
    };
    let id = message.id().unwrap();
    assert!(session.admit_request(message, reply, guard));
    session.result(
        c::ResultMessage {
            id,
            result: serde_json::Value::Null,
        },
        &mut HashSet::new(),
    );
    assert_eq!(session.queued, 0);
    assert_eq!(*session.outgoing_bytes_tx.borrow(), 0);
    assert_eq!(call.await.unwrap_err().0, Dispatch::Unsent);
    assert!(drain_renames(&mut session, &mut host).is_empty());
}

fn answer(session: &mut Session, feeds: &mut HashSet<String>, id: u64, refused: bool) {
    if refused {
        session.refused(
            id,
            &c::ErrorMessage {
                id: Some(id),
                code: c::ErrorCode::BadRequest,
                message: "untrusted".into(),
                worktree_error: None,
                version_gate: None,
                versions: None,
            },
        );
    } else {
        let reply = c::ResultMessage {
            id,
            result: serde_json::json!({"projects":[],"tabs":[],"missions":[],"sessions":{}}),
        };
        assert!(session.result(reply, feeds).is_none());
    }
}

#[tokio::test(start_paused = true)]
async fn premature_replies_cannot_change_feeds_or_leave_uploads_queued() {
    for refused in [false, true] {
        let (mut session, _, _) = session_with_host_records().await;
        let mut feeds = HashSet::new();
        let (reply, follow) = oneshot::channel();
        session.request(
            c::ClientMessage::Follow(c::MissionRequest {
                id: 1,
                mission: "mission".into(),
            }),
            reply,
        );
        answer(&mut session, &mut feeds, 1, refused);
        assert!(feeds.is_empty());
        assert_eq!(session.queued, 0);

        let (reply, overview) = oneshot::channel();
        assert!(!session.explicit_overview(None, 2, reply));
        answer(&mut session, &mut feeds, 2, refused);

        let (reply, admit) = oneshot::channel();
        assert!(session.upload_request(
            c::ClientMessage::UploadStart(c::UploadStartRequest {
                id: 3,
                name: "file".into(),
                size: 1,
                media_type: None,
                terminal_session: None,
            }),
            Instant::now() + Duration::from_secs(10),
            CancellationToken::new(),
            None,
            reply,
        ));
        let UploadAdmit::Admitted(upload) = admit.await.unwrap() else {
            panic!()
        };
        answer(&mut session, &mut feeds, 3, refused);
        for receive in [follow, overview, upload] {
            let error = receive.await.unwrap().unwrap_err();
            assert_eq!(error.message, replies::PREMATURE_REPLY);
            assert!(error.remote_dispatch.is_none());
        }
        assert_eq!(*session.outgoing_bytes_tx.borrow(), 0);
        assert!(!session.has_pending_replies());
        assert!(session.frame().unwrap().is_none());
    }
}

#[tokio::test(start_paused = true)]
async fn joined_overviews_reject_premature_and_late_replies_before_expiry_sweep() {
    for refused in [false, true] {
        for dispatched in [false, true] {
            let (mut session, _) = session().await;
            session.overview(1, HashSet::from([7])).unwrap();
            let (reply, receive) = oneshot::channel();
            assert!(session.explicit_overview(Some(7), 2, reply));
            if dispatched {
                assert!(session.frame().unwrap().is_some());
                tokio::time::advance(Duration::from_secs(30)).await;
            }
            answer(&mut session, &mut HashSet::new(), 1, refused);
            let error = receive.await.unwrap().unwrap_err();
            assert_eq!(
                error.message,
                if dispatched {
                    "Remote request timed out"
                } else {
                    replies::PREMATURE_REPLY
                }
            );
            assert!(session.overviews.is_empty());
            assert_eq!(*session.outgoing_bytes_tx.borrow(), 0);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn paste_commit_replies_cannot_dispatch_queued_pastes_or_defeat_the_deadline() {
    use runner_core::attachments::RemoteUploadError;
    for refused in [false, true] {
        for (dispatched, expired) in [(false, false), (false, true), (true, true)] {
            let (mut session, _, _) = session_with_host_records().await;
            let state = Arc::new(AtomicU8::new(COMMIT_PENDING));
            let (reply, receive) = oneshot::channel();
            assert!(session.commit_terminal_paste(
                "s1".into(),
                vec!["upload".into()],
                1,
                Instant::now() + Duration::from_secs(5),
                CancellationToken::new(),
                state.clone(),
                reply,
            ));
            if dispatched {
                assert!(session.frame().unwrap().is_some());
            }
            if expired {
                tokio::time::advance(Duration::from_secs(5)).await;
            }
            answer(&mut session, &mut HashSet::new(), 1, refused);
            match (dispatched, expired, receive.await.unwrap()) {
                (true, true, CommitReply::PostDispatchLost)
                | (false, true, CommitReply::PreDispatch(RemoteUploadError::TimedOut))
                | (false, false, CommitReply::PreDispatch(RemoteUploadError::Failed { .. })) => {}
                _ => panic!("unexpected paste outcome"),
            }
            assert_eq!(
                state.load(Ordering::Acquire),
                if dispatched {
                    COMMIT_DISPATCHED
                } else {
                    COMMIT_ABORTED
                }
            );
            assert_eq!(*session.outgoing_bytes_tx.borrow(), 0);
            assert!(session.frame().unwrap().is_none());
            assert!(!session.has_pending_replies());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn fail_pending_separates_dispatched_and_queued_writes() {
    let (mut session, mut handle, mut host) = session_with_host_records().await;
    let (tx, mut commands) = mpsc::channel(2);
    handle.tx = tx;
    let mut first = Box::pin(handle.request(|id| rename(id, "first")));
    let mut second = Box::pin(handle.request(|id| rename(id, "second")));
    assert!(futures_util::poll!(&mut first).is_pending());
    assert!(futures_util::poll!(&mut second).is_pending());
    for _ in 0..2 {
        let Command::Request(message, reply, guard) = commands.try_recv().unwrap().command else {
            panic!()
        };
        assert!(session.admit_request(message, reply, guard));
    }
    let Message::Binary(bytes) = session.frame().unwrap().unwrap().message else {
        panic!()
    };
    let received = host.receive(&bytes).unwrap().unwrap();
    let message: c::ClientMessage = serde_json::from_slice(&received).unwrap();
    assert_eq!(message, rename(message.id().unwrap(), "first"));
    session.fail_pending("disconnected");
    assert_eq!(first.await.unwrap_err().0, Dispatch::PossiblyDispatched);
    assert_eq!(second.await.unwrap_err().0, Dispatch::Unsent);
    assert!(drain_renames(&mut session, &mut host).is_empty());
    assert!(!session.has_pending_replies());
}
