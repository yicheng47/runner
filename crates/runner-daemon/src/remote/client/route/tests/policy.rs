use super::*;

fn feature_set(features: &[&str]) -> HashSet<String> {
    features.iter().map(|s| (*s).to_owned()).collect()
}

fn lan_target(host: &str, port: u16) -> DialTarget {
    DialTarget::Lan(DirectEndpoint {
        address: host.into(),
        port,
    })
}

fn tailscale_target(host: &str, port: u16) -> DialTarget {
    DialTarget::Tailscale(DirectEndpoint {
        address: host.into(),
        port,
    })
}

fn relay_target(origin: &str, self_host: &str, target_host: &str) -> DialTarget {
    DialTarget::Relay {
        context: Context {
            origin: origin.into(),
            host_id: self_host.into(),
            name: "host".into(),
            credential: Secret("token".into()),
        },
        host_id: target_host.into(),
    }
}

#[test]
fn required_feature_error_covers_version_combinations_and_field_precedence() {
    let worktree_spec = Some(runner_core::protocol::WorktreeSpec {
        branch: "feat/policy".into(),
        base: None,
    });

    // WorktreeRemove requires BOTH worktreeArchivePreview and worktreeRemove.
    let remove_msg = c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeRemove {
        id: 1,
        main_checkout: "/repo".into(),
        path: "/repo/.worktrees/x".into(),
        branch: Some("feat/x".into()),
        commit: None,
    }));
    assert_eq!(
        required_worktree_features(&remove_msg),
        &["worktreeArchivePreview", "worktreeRemove"]
    );
    assert_eq!(
        required_feature_error(&remove_msg, &feature_set(&["worktreeRemove"])),
        Some(WORKTREE_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(&remove_msg, &feature_set(&["worktreeArchivePreview"])),
        Some(WORKTREE_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(
            &remove_msg,
            &feature_set(&["worktreeArchivePreview", "worktreeRemove"])
        ),
        None
    );

    // Resume / ResumeMission with restore_in_main require both base action and worktreeRestore.
    let resume_main = c::ClientMessage::Action(Box::new(c::ActionRequest::Resume {
        id: 2,
        session: "s1".into(),
        cols: 80,
        rows: 24,
        restore_in_main: true,
    }));
    let resume_mission_main = c::ClientMessage::Action(Box::new(c::ActionRequest::ResumeMission {
        id: 3,
        mission: "m1".into(),
        cols: 80,
        rows: 24,
        restore_in_main: true,
    }));
    assert_eq!(
        required_feature_error(&resume_main, &feature_set(&["worktreeRestore"])),
        Some(WORKTREE_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(&resume_main, &feature_set(&["resume", "worktreeRestore"])),
        None
    );
    assert_eq!(
        required_feature_error(&resume_mission_main, &feature_set(&["worktreeRestore"])),
        Some(WORKTREE_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(
            &resume_mission_main,
            &feature_set(&["resumeMission", "worktreeRestore"])
        ),
        None
    );

    // StartShell with worktree + create_tab checks worktree first, then create_tab.
    let shell_both = c::ClientMessage::Action(Box::new(c::ActionRequest::StartShell {
        id: 4,
        project: None,
        cwd: Some("/repo".into()),
        worktree: worktree_spec.clone(),
        create_tab: true,
        cols: 80,
        rows: 24,
    }));
    assert_eq!(
        required_feature_error(&shell_both, &feature_set(&["startShell"])),
        Some(WORKTREE_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(&shell_both, &feature_set(&["startShell", "worktreeStart"])),
        Some(CREATE_TAB_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(
            &shell_both,
            &feature_set(&["startShell", "worktreeStart", c::CREATE_TAB_FEATURE])
        ),
        None
    );

    // StartChat with all three extension fields enforces precedence: worktree -> prompt -> create_tab.
    let chat_all = c::ClientMessage::Action(Box::new(c::ActionRequest::StartChat {
        id: 5,
        role: Some("r1".into()),
        runtime: None,
        model: None,
        effort: None,
        speed: None,
        project: None,
        cwd: Some("/repo".into()),
        worktree: worktree_spec,
        initial_prompt: Some("hello".into()),
        create_tab: true,
        cols: 80,
        rows: 24,
    }));
    assert_eq!(
        required_feature_error(&chat_all, &feature_set(&["startChat"])),
        Some(WORKTREE_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(&chat_all, &feature_set(&["startChat", "worktreeStart"])),
        Some(START_CHAT_PROMPT_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(
            &chat_all,
            &feature_set(&["startChat", "worktreeStart", c::START_CHAT_PROMPT_FEATURE])
        ),
        Some(CREATE_TAB_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(
            &chat_all,
            &feature_set(&[
                "startChat",
                "worktreeStart",
                c::START_CHAT_PROMPT_FEATURE,
                c::CREATE_TAB_FEATURE,
            ])
        ),
        None
    );

    // Feed include_all gate.
    let feed_plain = c::ClientMessage::Feed(c::FeedRequest {
        id: 6,
        mission: "m1".into(),
        before: None,
        limit: 10,
        include_all: false,
    });
    let feed_all = c::ClientMessage::Feed(c::FeedRequest {
        id: 7,
        mission: "m1".into(),
        before: None,
        limit: 10,
        include_all: true,
    });
    assert_eq!(required_feature_error(&feed_plain, &feature_set(&[])), None);
    assert_eq!(
        required_feature_error(&feed_all, &feature_set(&["feed"])),
        Some(runner_core::remote::FEED_INCLUDE_ALL_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(&feed_all, &feature_set(&[c::FEED_INCLUDE_ALL_FEATURE])),
        Some(runner_core::remote::FEED_INCLUDE_ALL_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(
            &feed_all,
            &feature_set(&["feed", c::FEED_INCLUDE_ALL_FEATURE])
        ),
        None
    );

    // Answer note gate.
    let answer_plain = c::ClientMessage::Answer(c::AnswerRequest {
        id: 8,
        mission: "m1".into(),
        question: "q1".into(),
        text: "yes".into(),
        note: None,
    });
    let answer_note = c::ClientMessage::Answer(c::AnswerRequest {
        id: 9,
        mission: "m1".into(),
        question: "q1".into(),
        text: "yes".into(),
        note: Some("why".into()),
    });
    assert_eq!(
        required_feature_error(&answer_plain, &feature_set(&[])),
        None
    );
    assert_eq!(
        required_feature_error(&answer_note, &feature_set(&["answer"])),
        Some(runner_core::remote::ANSWER_NOTE_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(&answer_note, &feature_set(&[c::ANSWER_NOTE_FEATURE])),
        Some(runner_core::remote::ANSWER_NOTE_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(
            &answer_note,
            &feature_set(&["answer", c::ANSWER_NOTE_FEATURE])
        ),
        None
    );

    // Upload, paste, post attachments, attachment fetch, and installation proof gates.
    let upload_start = c::ClientMessage::UploadStart(c::UploadStartRequest {
        id: 10,
        name: "a.png".into(),
        size: 4,
        media_type: None,
        terminal_session: None,
    });
    let upload_chunk = c::ClientMessage::UploadChunk(c::UploadChunkRequest {
        id: 11,
        upload_id: "u1".into(),
        offset: 0,
        data: c::TerminalBytes(vec![1, 2]),
    });
    let upload_cancel = c::ClientMessage::UploadCancel(c::UploadCancelRequest {
        id: 12,
        upload_id: "u1".into(),
    });
    for msg in [&upload_start, &upload_chunk, &upload_cancel] {
        assert_eq!(
            required_feature_error(msg, &feature_set(&[])),
            Some(UPLOAD_UNSUPPORTED_ERROR)
        );
        assert_eq!(
            required_feature_error(msg, &feature_set(&[c::UPLOAD_FEATURE])),
            None
        );
    }

    let paste = c::ClientMessage::TerminalPasteUploads(c::TerminalPasteUploadsRequest {
        id: 13,
        session: "s1".into(),
        uploads: vec!["u1".into()],
    });
    assert_eq!(
        required_feature_error(&paste, &feature_set(&[c::UPLOAD_FEATURE])),
        Some(UPLOAD_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(&paste, &feature_set(&[c::TERMINAL_PASTE_UPLOADS_FEATURE])),
        Some(UPLOAD_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(
            &paste,
            &feature_set(&[c::UPLOAD_FEATURE, c::TERMINAL_PASTE_UPLOADS_FEATURE])
        ),
        None
    );

    let post_plain = c::ClientMessage::Post(c::PostRequest {
        id: 14,
        mission: "m1".into(),
        to: vec![],
        text: "hi".into(),
        uploads: vec![],
    });
    let post_attach = c::ClientMessage::Post(c::PostRequest {
        id: 15,
        mission: "m1".into(),
        to: vec![],
        text: "hi".into(),
        uploads: vec!["u1".into()],
    });
    assert_eq!(required_feature_error(&post_plain, &feature_set(&[])), None);
    assert_eq!(
        required_feature_error(&post_attach, &feature_set(&[c::UPLOAD_FEATURE])),
        Some(runner_core::remote::POST_ATTACHMENTS_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(&post_attach, &feature_set(&[c::POST_ATTACHMENTS_FEATURE])),
        Some(runner_core::remote::POST_ATTACHMENTS_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(
            &post_attach,
            &feature_set(&[c::UPLOAD_FEATURE, c::POST_ATTACHMENTS_FEATURE])
        ),
        None
    );

    let fetch = c::ClientMessage::AttachmentFetch(c::AttachmentFetchRequest {
        id: 16,
        mission: "m1".into(),
        event_id: "ev1".into(),
        index: 0,
        variant: c::AttachmentFetchVariant::Original,
        offset: 0,
        max_bytes: Some(1024),
    });
    assert_eq!(
        required_feature_error(&fetch, &feature_set(&[c::UPLOAD_FEATURE])),
        Some(runner_core::remote::POST_ATTACHMENTS_UNSUPPORTED_ERROR)
    );
    assert_eq!(
        required_feature_error(&fetch, &feature_set(&[c::POST_ATTACHMENTS_FEATURE])),
        None
    );

    let proof = c::ClientMessage::InstallationProof(c::InstallationProofRequest {
        id: 17,
        proof: c::ProofBytes([0; channel::INSTALLATION_PROOF_REQUEST_LEN]),
    });
    assert!(required_feature_error(&proof, &feature_set(&[])).is_some());
    assert_eq!(
        required_feature_error(&proof, &feature_set(&[c::INSTALLATION_PROOF_FEATURE])),
        None
    );
}

#[test]
fn route_upgrade_delay_covers_uploads_claims_and_switch_deferral() {
    let viewport = c::ClientMessage::Viewport(c::ViewportRequest {
        id: 1,
        session: "s1".into(),
        cols: 80,
        rows: 24,
        cell_width: None,
        cell_height: None,
    });
    assert!(!delays_route_upgrade(&viewport));
    assert!(delays_route_upgrade_for_claim(&viewport));

    let upload_messages = [
        c::ClientMessage::UploadStart(c::UploadStartRequest {
            id: 2,
            name: "a.png".into(),
            size: 10,
            media_type: None,
            terminal_session: None,
        }),
        c::ClientMessage::UploadChunk(c::UploadChunkRequest {
            id: 3,
            upload_id: "u1".into(),
            offset: 0,
            data: c::TerminalBytes(vec![1]),
        }),
        c::ClientMessage::UploadCancel(c::UploadCancelRequest {
            id: 4,
            upload_id: "u1".into(),
        }),
        c::ClientMessage::TerminalPasteUploads(c::TerminalPasteUploadsRequest {
            id: 5,
            session: "s1".into(),
            uploads: vec!["u1".into()],
        }),
    ];
    for msg in &upload_messages {
        assert!(delays_route_upgrade(msg));
        assert!(delays_route_upgrade_for_claim(msg));
    }

    assert!(!should_defer_higher_switch(false, false, false));
    assert!(should_defer_higher_switch(true, false, false));
    assert!(should_defer_higher_switch(false, true, false));
    assert!(should_defer_higher_switch(false, false, true));
}

#[test]
fn select_dial_plan_partitions_direct_relay_skip_and_cooldown_choices() {
    let lan = lan_target("192.168.1.10", 41920);
    let ts = tailscale_target("100.64.0.10", 41920);
    let relay = relay_target("https://relay.example", "1", "2");

    // Preferred directs + relay + trailing directs.
    match select_dial_plan(vec![lan.clone(), relay.clone(), ts.clone()], None, None) {
        DialPlanChoice::Ready(part) => {
            assert!(part.has_direct_in_plan);
            assert_eq!(part.preferred_directs.len(), 1);
            assert!(part.preferred_directs[0].same_target(&lan));
            assert!(part.relay.as_ref().unwrap().same_target(&relay));
            assert_eq!(part.trailing_directs.len(), 1);
            assert!(part.trailing_directs[0].same_target(&ts));
        }
        DialPlanChoice::Empty(_) => panic!("expected ready partition"),
    }

    // Relay first puts all directs in trailing_directs.
    match select_dial_plan(vec![relay.clone(), lan.clone(), ts.clone()], None, None) {
        DialPlanChoice::Ready(part) => {
            assert!(part.has_direct_in_plan);
            assert!(part.preferred_directs.is_empty());
            assert!(part.relay.as_ref().unwrap().same_target(&relay));
            assert_eq!(part.trailing_directs.len(), 2);
            assert!(part.trailing_directs[0].same_target(&lan));
            assert!(part.trailing_directs[1].same_target(&ts));
        }
        DialPlanChoice::Empty(_) => panic!("expected ready partition"),
    }

    // Skipping a route removes it when another route exists, but keeps it when it is the only one.
    match select_dial_plan(vec![lan.clone(), relay.clone()], Some(RouteKind::Lan), None) {
        DialPlanChoice::Ready(part) => {
            assert!(part.has_direct_in_plan);
            assert!(part.preferred_directs.is_empty());
            assert!(part.relay.as_ref().unwrap().same_target(&relay));
            assert!(part.trailing_directs.is_empty());
        }
        DialPlanChoice::Empty(_) => panic!("expected relay after skipping LAN"),
    }
    match select_dial_plan(vec![lan.clone()], Some(RouteKind::Lan), None) {
        DialPlanChoice::Ready(part) => {
            assert!(part.has_direct_in_plan);
            assert_eq!(part.preferred_directs.len(), 1);
            assert!(part.preferred_directs[0].same_target(&lan));
            assert!(part.relay.is_none());
        }
        DialPlanChoice::Empty(_) => panic!("sole route must not be stripped by skip_route"),
    }

    // Relay cooldown strips relay while preserving direct targets.
    match select_dial_plan(
        vec![lan.clone(), relay.clone()],
        None,
        Some(Duration::from_secs(45)),
    ) {
        DialPlanChoice::Ready(part) => {
            assert!(part.has_direct_in_plan);
            assert_eq!(part.preferred_directs.len(), 1);
            assert!(part.preferred_directs[0].same_target(&lan));
            assert!(part.relay.is_none());
            assert!(part.trailing_directs.is_empty());
        }
        DialPlanChoice::Empty(_) => panic!("direct route must survive relay cooldown"),
    }

    // Relay-only plan under cooldown propagates retry-after with has_direct = false.
    match select_dial_plan(vec![relay.clone()], None, Some(Duration::from_secs(45))) {
        DialPlanChoice::Empty(err) => {
            assert_eq!(err.after, Some(Duration::from_secs(45)));
            assert!(!err.has_direct);
            assert!(!err.fatal);
        }
        DialPlanChoice::Ready(_) => panic!("expected empty cooldown failure"),
    }

    // Direct skipped + relay on cooldown keeps has_direct = true and clears retry-after.
    match select_dial_plan(
        vec![lan.clone(), relay.clone()],
        Some(RouteKind::Lan),
        Some(Duration::from_secs(45)),
    ) {
        DialPlanChoice::Empty(err) => {
            assert_eq!(err.after, None);
            assert!(err.has_direct);
            assert!(!err.fatal);
        }
        DialPlanChoice::Ready(_) => panic!("expected empty cooldown failure"),
    }

    // Empty plan without cooldown reports offline.
    match select_dial_plan(Vec::new(), None, None) {
        DialPlanChoice::Empty(err) => {
            assert_eq!(err.message, "This computer is offline.");
            assert_eq!(err.after, None);
            assert!(!err.has_direct);
        }
        DialPlanChoice::Ready(_) => panic!("expected offline failure"),
    }
}

#[test]
fn race_winner_higher_targets_probes_and_failure_normalization_preserve_priority() {
    // Head-start only activates when at least one direct target races a relay target.
    assert!(should_start_relay_with_head_start(1, true));
    assert!(!should_start_relay_with_head_start(0, true));
    assert!(!should_start_relay_with_head_start(2, false));

    // Lowest index wins concurrent direct/relay race; higher tasks stay alive, lower cancel.
    let winner = select_best_connected(vec![(usize::MAX, "relay"), (1, "tailscale"), (0, "lan")]);
    assert_eq!(winner, Some((0, "lan")));

    let tasks = HashMap::from([
        (0usize, "lan"),
        (1, "ts"),
        (2, "extra"),
        (usize::MAX, "relay"),
    ]);
    let (higher, mut lower) = split_higher_tasks(tasks, 1);
    assert_eq!(higher.len(), 1);
    assert_eq!(higher.get(&0), Some(&"lan"));
    lower.sort_unstable();
    assert_eq!(lower, vec!["extra", "relay", "ts"]);

    // Relay failure stops race early only when no direct dials are still pending.
    assert!(!relay_failure_stops_race(true, 1));
    assert!(relay_failure_stops_race(true, 0));
    assert!(!relay_failure_stops_race(false, 0));

    // Close outcome merging prioritizes TimedOut > Sent > AlreadyClosed > None.
    assert_eq!(
        merge_close_outcome(
            Some(liveness::CloseOutcome::AlreadyClosed),
            Some(liveness::CloseOutcome::Sent)
        ),
        Some(liveness::CloseOutcome::Sent)
    );
    assert_eq!(
        merge_close_outcome(
            Some(liveness::CloseOutcome::Sent),
            Some(liveness::CloseOutcome::TimedOut)
        ),
        Some(liveness::CloseOutcome::TimedOut)
    );
    assert_eq!(
        merge_close_outcome(None, Some(liveness::CloseOutcome::AlreadyClosed)),
        Some(liveness::CloseOutcome::AlreadyClosed)
    );

    // Higher-route target selection & probe backoff/cooldown clamping.
    let lan = lan_target("192.168.1.10", 41920);
    let ts = tailscale_target("100.64.0.10", 41920);
    let relay = relay_target("https://relay.example", "1", "2");
    let (allowed, higher) =
        higher_route_targets_for_plan(vec![lan.clone(), ts.clone(), relay.clone()], &ts);
    assert!(allowed);
    assert_eq!(higher.len(), 1);
    assert!(higher[0].same_target(&lan));

    let (allowed, higher) = higher_route_targets_for_plan(vec![lan.clone()], &relay);
    assert!(!allowed);
    assert_eq!(higher.len(), 1);
    assert!(higher[0].same_target(&lan));

    // Relay cooldown clamps probe delay only when ALL higher targets are relay, and stays lazy
    // whenever any direct target is present.
    let (delay, next_idx) = higher_probe_delay(std::slice::from_ref(&relay), 0, || {
        Some(Duration::from_secs(90))
    });
    assert_eq!(delay, Duration::from_secs(90));
    assert_eq!(next_idx, 1);

    let (delay, next_idx) = higher_probe_delay(&[lan.clone(), relay.clone()], 0, || {
        panic!("relay cooldown must not be queried when direct targets are present")
    });
    assert_eq!(delay, HIGHER_ROUTE_PROBE_BACKOFF[0]);
    assert_eq!(next_idx, 1);

    let (delay, next_idx) = higher_probe_delay(std::slice::from_ref(&lan), 2, || {
        panic!("relay cooldown must not be queried for direct-only targets")
    });
    assert_eq!(delay, HIGHER_ROUTE_PROBE_BACKOFF[2]);
    assert_eq!(next_idx, 2);

    // Probe plan filters relay under cooldown, falls back to WaitCooldown if none remain,
    // and avoids querying cooldown when no relay target is present.
    match select_higher_probe_plan(
        &[lan.clone(), relay.clone()],
        || Some(Duration::from_secs(40)),
        1,
    ) {
        Some(HigherProbePlan::Probe {
            targets,
            next_retry_s,
        }) => {
            assert_eq!(targets.len(), 1);
            assert!(targets[0].same_target(&lan));
            assert_eq!(next_retry_s, HIGHER_ROUTE_PROBE_BACKOFF[1].as_secs());
        }
        _ => panic!("expected direct-only probe plan"),
    }
    match select_higher_probe_plan(
        std::slice::from_ref(&lan),
        || panic!("relay cooldown must not be queried for direct-only probe plan"),
        0,
    ) {
        Some(HigherProbePlan::Probe {
            targets,
            next_retry_s,
        }) => {
            assert_eq!(targets.len(), 1);
            assert!(targets[0].same_target(&lan));
            assert_eq!(next_retry_s, HIGHER_ROUTE_PROBE_BACKOFF[0].as_secs());
        }
        _ => panic!("expected direct-only probe plan"),
    }
    match select_higher_probe_plan(
        std::slice::from_ref(&relay),
        || Some(Duration::from_secs(40)),
        0,
    ) {
        Some(HigherProbePlan::WaitCooldown(rem)) => assert_eq!(rem, Duration::from_secs(40)),
        _ => panic!("expected WaitCooldown when only relay is higher during cooldown"),
    }
    assert!(select_higher_probe_plan(&[], || None, 0).is_none());

    // Probed route acceptance requires no mid-recheck policy change and target still higher.
    assert!(should_accept_probed_route(
        false,
        std::slice::from_ref(&lan),
        &lan
    ));
    assert!(!should_accept_probed_route(
        true,
        std::slice::from_ref(&lan),
        &lan
    ));
    assert!(!should_accept_probed_route(
        false,
        std::slice::from_ref(&lan),
        &ts
    ));

    // Initial refresh relay fallback skips same target, cooldown, or account mismatch.
    let relay_new = relay_target("https://relay.example", "1", "3");
    assert!(select_initial_refresh_relay_target(
        vec![lan.clone(), relay.clone()],
        Some(&relay),
        true,
        false
    )
    .is_none());
    assert!(select_initial_refresh_relay_target(
        vec![lan.clone(), relay_new.clone()],
        Some(&relay),
        false,
        false
    )
    .is_none());
    assert!(select_initial_refresh_relay_target(
        vec![lan.clone(), relay_new.clone()],
        Some(&relay),
        true,
        true
    )
    .is_none());
    assert!(select_initial_refresh_relay_target(
        vec![lan.clone(), relay_new.clone()],
        Some(&relay),
        true,
        false
    )
    .unwrap()
    .same_target(&relay_new));

    // Failure normalization clears retry-after and non-stop_plan fatal when direct routes exist.
    let mut direct_fail = ConnectFailure::from("unknownDevice");
    direct_fail.stop_plan = false;
    direct_fail.after = Some(Duration::from_secs(30));
    direct_fail.relay_after = Some(Duration::from_secs(30));
    let normalized = finalize_connect_failure(
        Some(direct_fail),
        true,
        Some(Duration::from_secs(60)),
        Some(Box::new(relay.clone())),
    );
    assert!(!normalized.fatal);
    assert_eq!(normalized.after, None);
    assert_eq!(normalized.relay_after, None);
    assert!(normalized.has_direct);
    assert!(normalized.attempted_relay.unwrap().same_target(&relay));

    // Relay-only failure preserves fresh_relay_after when failure.after is absent.
    let relay_only = finalize_connect_failure(
        Some(ConnectFailure::from("rate limited")),
        false,
        Some(Duration::from_secs(60)),
        None,
    );
    assert_eq!(relay_only.after, Some(Duration::from_secs(60)));
    assert!(!relay_only.has_direct);
    assert!(respect_retry_after_on_backoff(
        relay_only.after,
        relay_only.has_direct
    ));
    assert!(!respect_retry_after_on_backoff(
        Some(Duration::from_secs(60)),
        true
    ));
}

#[test]
fn direct_error_sanitization_classification_and_reconnect_grace_are_deterministic() {
    assert_eq!(
        direct_timeout_for(&lan_target("192.168.1.2", 41920)),
        Some(DIRECT_LAN_TIMEOUT)
    );
    assert_eq!(
        direct_timeout_for(&tailscale_target("100.64.0.2", 41920)),
        Some(DIRECT_TAILSCALE_TIMEOUT)
    );
    assert_eq!(
        direct_timeout_for(&relay_target("https://r", "1", "2")),
        None
    );

    // Direct lost errors neutralize fatal revocation/handshake strings unless cancelled or relay.
    let sanitized = sanitize_direct_lost_error(
        RouteKind::Lan,
        false,
        RouteError::protocol("Remote channel: unknownDevice."),
    );
    assert!(sanitized.transport);
    assert_eq!(sanitized.message, direct_route_unavailable(RouteKind::Lan));

    let relay_err = sanitize_direct_lost_error(
        RouteKind::Relay,
        false,
        RouteError::protocol("Remote channel: unknownDevice."),
    );
    assert!(!relay_err.transport);
    assert_eq!(relay_err.message, "Remote channel: unknownDevice.");

    let cancelled_err = sanitize_direct_lost_error(
        RouteKind::Tailscale,
        true,
        RouteError::protocol("Remote channel: unknownDevice."),
    );
    assert_eq!(cancelled_err.message, "Remote channel: unknownDevice.");

    // Reconnect grace rules.
    assert!(reconnect_grace_exhausted(
        false, false, false, 1, None, None
    ));
    assert!(!reconnect_grace_exhausted(
        true,
        false,
        false,
        1,
        Some(Duration::from_secs(5)),
        None
    ));
    assert!(reconnect_grace_exhausted(
        true,
        false,
        false,
        RECONNECT_GRACE_ATTEMPTS,
        Some(Duration::from_secs(1)),
        None
    ));
    assert!(reconnect_grace_exhausted(
        true,
        false,
        false,
        1,
        Some(Duration::from_secs(10)),
        Some(Duration::from_secs(5)),
    ));
    assert!(reconnect_grace_exhausted(
        true,
        false,
        true,
        1,
        Some(Duration::from_secs(1)),
        None
    ));
}
