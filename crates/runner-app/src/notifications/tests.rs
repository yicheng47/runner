use super::*;
use runner_core::protocol::status::{Activity, HumanInteraction, TurnOutcome};

fn wait(reason: WaitReason, id: &str) -> AgentStatus {
    AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: runner_core::protocol::status::AgentObservation {
            interactions: vec![HumanInteraction {
                id: id.into(),
                reason,
                owners: Vec::new(),
                since: 1,
            }],
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn status_edges_baseline_new_sessions_repeats_and_priority() {
    let empty = BTreeMap::new();
    for reason in [
        WaitReason::Approval,
        WaitReason::Answer,
        WaitReason::Unknown,
    ] {
        let next = BTreeMap::from([("chat".into(), wait(reason, "first"))]);
        assert!(detect_status_triggers(None, &next, &BTreeSet::new()).is_empty());
        assert_eq!(
            detect_status_triggers(Some(&empty), &next, &BTreeSet::new()),
            [("chat".into(), Reason::Input(reason))]
        );
        assert!(detect_status_triggers(Some(&next), &next, &BTreeSet::new()).is_empty());
        let newer = BTreeMap::from([("chat".into(), wait(reason, "second"))]);
        assert_eq!(
            detect_status_triggers(Some(&next), &newer, &BTreeSet::new()),
            [("chat".into(), Reason::Input(reason))]
        );
    }
    let cases = [
        (
            AgentStatus {
                unread_since: Some(1),
                ..Default::default()
            },
            Reason::Finished,
        ),
        (
            AgentStatus {
                failed_since: Some(1),
                unread_since: Some(1),
                ..Default::default()
            },
            Reason::Failed,
        ),
        (
            AgentStatus {
                lifecycle: Lifecycle::Error,
                exit_code: Some(2),
                failed_since: Some(1),
                unread_since: Some(1),
                ..Default::default()
            },
            Reason::Error(Some(2)),
        ),
    ];
    for (status, reason) in cases {
        let next = BTreeMap::from([("chat".into(), status)]);
        assert_eq!(
            detect_status_triggers(Some(&empty), &next, &BTreeSet::new()),
            [("chat".into(), reason)]
        );
        assert!(detect_status_triggers(Some(&next), &next, &BTreeSet::new()).is_empty());
    }
    let mut priority = wait(WaitReason::Approval, "new");
    priority.lifecycle = Lifecycle::Error;
    priority.failed_since = Some(1);
    priority.unread_since = Some(1);
    assert_eq!(
        detect_status_triggers(
            Some(&empty),
            &BTreeMap::from([("chat".into(), priority)]),
            &BTreeSet::new()
        ),
        [("chat".into(), Reason::Input(WaitReason::Approval))]
    );
}

#[test]
fn content_matches_each_direct_chat_trigger() {
    for (reason, text) in [
        (Reason::Input(WaitReason::Approval), "Approval needed"),
        (Reason::Input(WaitReason::Answer), "Answer needed"),
        (Reason::Input(WaitReason::Unknown), "Needs you"),
        (Reason::Finished, "Finished"),
        (Reason::Failed, "Response failed"),
        (Reason::Error(Some(9)), "Error · exit code 9"),
        (Reason::Error(None), "Error"),
    ] {
        let content = notification_content("chat", "Fix the test".into(), Some("runner"), reason);
        assert_eq!(content.tag.as_ref(), "chat");
        assert_eq!(content.title.as_ref(), "Fix the test");
        assert_eq!(content.body.as_ref(), format!("{text} · runner"));
        assert!(content.actions.is_empty());
        assert_eq!(
            notification_content("chat", "Title".into(), None, reason)
                .body
                .as_ref(),
            text
        );
    }
}

#[test]
fn switches_and_visibility_include_every_pane_of_the_active_tab() {
    let mut settings = NotificationSettings::default();
    settings.chats.input = false;
    settings.chats.finished = false;
    settings.chats.failed = false;
    for reason in [
        Reason::Input(WaitReason::Approval),
        Reason::Input(WaitReason::Answer),
        Reason::Input(WaitReason::Unknown),
        Reason::Finished,
        Reason::Failed,
        Reason::Error(None),
    ] {
        assert!(!reason.enabled(&settings, false));
    }
    let visible = Visible {
        chats: vec!["focused".into(), "unfocused".into()],
        ..Default::default()
    };
    assert!(target_visible(&Target::Chat("unfocused".into()), &visible));
    assert!(!target_visible(
        &Target::Chat("another-tab".into()),
        &visible
    ));
    assert!(!target_visible(
        &Target::Chat("focused".into()),
        &Visible::default()
    ));
}

#[test]
fn every_withdrawal_rule() {
    let settings = NotificationSettings::default();
    for (reason, status) in [
        (
            Reason::Input(WaitReason::Approval),
            wait(WaitReason::Approval, "wait"),
        ),
        (
            Reason::Finished,
            AgentStatus {
                unread_since: Some(1),
                ..Default::default()
            },
        ),
        (
            Reason::Failed,
            AgentStatus {
                failed_since: Some(1),
                ..Default::default()
            },
        ),
        (
            Reason::Error(None),
            AgentStatus {
                lifecycle: Lifecycle::Error,
                ..Default::default()
            },
        ),
    ] {
        let posted = BTreeMap::from([(
            "chat".into(),
            Posted {
                target: Target::Chat("chat".into()),
                reason,
            },
        )]);
        let statuses = BTreeMap::from([("chat".into(), status)]);
        assert!(stale_tags(
            &posted,
            &statuses,
            &BTreeMap::new(),
            &settings,
            &Visible::default(),
            |_| true
        )
        .is_empty());
        assert_eq!(
            stale_tags(
                &posted,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &settings,
                &Visible::default(),
                |_| true
            ),
            ["chat"]
        );
        assert_eq!(
            stale_tags(
                &posted,
                &BTreeMap::from([("chat".into(), AgentStatus::default())]),
                &BTreeMap::new(),
                &settings,
                &Visible::default(),
                |_| true
            ),
            ["chat"]
        );
        assert_eq!(
            stale_tags(
                &posted,
                &statuses,
                &BTreeMap::new(),
                &settings,
                &Visible::default(),
                |_| { false }
            ),
            ["chat"]
        );
        assert_eq!(
            stale_tags(
                &posted,
                &statuses,
                &BTreeMap::new(),
                &settings,
                &Visible {
                    chats: vec!["chat".into()],
                    ..Default::default()
                },
                |_| true
            ),
            ["chat"]
        );
        let off = NotificationSettings {
            chats: crate::app_settings::ChatNotifications {
                input: false,
                finished: false,
                failed: false,
            },
            ..Default::default()
        };
        assert_eq!(
            stale_tags(
                &posted,
                &statuses,
                &BTreeMap::new(),
                &off,
                &Visible::default(),
                |_| true
            ),
            ["chat"]
        );
    }
}

#[cfg(unix)]
#[test]
fn controller_posts_once_replaces_clears_archives_switches_and_quits() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
    });
    assert!(cx.shown_system_notifications().is_empty());
    let change = |cx: &mut gpui::TestAppContext, state: AgentStatus| {
        store.update(cx, |store, cx| {
            store
                .session_statuses
                .insert("direct-agent".into(), state.clone());
            store.session_statuses.insert("busy-shell".into(), state);
            store.revisions.activity += 1;
            cx.notify();
        });
        cx.update(|_| ());
    };
    change(&mut cx, wait(WaitReason::Approval, "first"));
    assert_eq!(cx.shown_system_notifications().len(), 1);
    change(&mut cx, wait(WaitReason::Approval, "first"));
    assert_eq!(cx.shown_system_notifications().len(), 1);
    change(&mut cx, wait(WaitReason::Answer, "second"));
    assert_eq!(cx.shown_system_notifications().len(), 2);
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    change(&mut cx, AgentStatus::default());
    cx.update(|_| ());
    assert!(cx.delivered_system_notifications().is_empty());
    change(&mut cx, wait(WaitReason::Unknown, "third"));
    store.update(&mut cx, |store, cx| {
        store.settings.notifications.chats.input = false;
        store.revisions.settings += 1;
        cx.notify();
    });
    cx.update(|_| ());
    assert!(cx.delivered_system_notifications().is_empty());
    change(&mut cx, wait(WaitReason::Unknown, "fourth"));
    assert_eq!(cx.shown_system_notifications().len(), 3);
    store.update(&mut cx, |store, cx| {
        store.settings.notifications.chats.input = true;
        store.revisions.settings += 1;
        cx.notify();
    });
    change(&mut cx, wait(WaitReason::Unknown, "fifth"));
    let dismissals = cx.update(dismiss_all);
    cx.foreground_executor().block_test(dismissals);
    cx.update(|_| ());
    assert!(cx.delivered_system_notifications().is_empty());
    change(&mut cx, wait(WaitReason::Unknown, "sixth"));
    store.update(&mut cx, |store, cx| {
        store.session_details.remove("direct-agent");
        store.revisions.sessions += 1;
        cx.notify();
    });
    cx.update(|_| ());
    assert!(cx.delivered_system_notifications().is_empty());
}

#[cfg(unix)]
#[test]
fn click_activates_the_window_tab_and_pane_and_view_changes_defer() {
    use gpui::{SystemNotificationResponse, VisualTestContext};
    use runner_app::pane_layout::{PaneLayout, TabSet};
    use runner_core::protocol::node::{NodeRow, NodeType};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let rows = ["direct-agent", "busy-shell"].map(|id| NodeRow {
        id: if id == "direct-agent" {
            "01ARZ3NDEKTSV4RRFFQ69G5FAV"
        } else {
            "01ARZ3NDEKTSV4RRFFQ69G5FAW"
        }
        .into(),
        parent_id: None,
        position: 0,
        node_type: NodeType::Tab,
        name: None,
        ref_id: None,
        layout: Some(PaneLayout::single(Some(id), &[]).serialize().unwrap()),
        pinned_position: None,
        last_completed_at: None,
        last_viewed_at: None,
        created_at: String::new(),
    });
    let client = store.read_with(&cx, |store, _| store.client.clone());
    for row in &rows {
        client
            .node_tab_upsert(runner_core::protocol::node::NodeTabUpsertInput {
                id: row.id.clone(),
                parent_id: None,
                name: String::new(),
                layout: row.layout.clone().unwrap(),
            })
            .unwrap();
    }
    store.update(&mut cx, |store, _| store.nodes = rows.to_vec());
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
    });
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "main".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.tabs = TabSet::from_rows(&rows);
        root.tabs.activate(&rows[1].id);
        root.route = AppRoute::Chat;
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.update(|window, _| window.activate_window());
    cx.run_until_parked();
    visual.deactivate_window();
    cx.run_until_parked();
    cx.update(|cx| {
        store.update(cx, |store, cx| {
            store
                .session_statuses
                .insert("direct-agent".into(), wait(WaitReason::Approval, "new"));
            store.revisions.activity += 1;
            cx.notify();
        })
    });
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "direct-agent".into(),
        action_id: None,
    });
    cx.run_until_parked();
    host.read_with(&cx, |root, _| {
        assert_eq!(root.route, AppRoute::Chat);
        assert_eq!(root.tabs.active_tab_id(), Some(rows[0].id.as_str()));
        assert_eq!(
            root.tabs.active().unwrap().focused_session_id(),
            Some("direct-agent")
        );
    })
    .unwrap();
    cx.update(|_| ());
    assert!(cx.delivered_system_notifications().is_empty());
    host.update(&mut visual, |root, _, cx| root.report_current_subjects(cx))
        .unwrap();
    cx.update(|_| ());
    assert!(cx.delivered_system_notifications().is_empty());
    host.update(&mut visual, |root, _, _| {
        root.tabs.activate(&rows[1].id);
    })
    .unwrap();
    let secondary = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "secondary".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.tabs = TabSet::from_rows(&rows);
        root.tabs.activate(&rows[0].id);
        root.route = AppRoute::Chat;
        root
    });
    visual.update(|window, _| window.activate_window());
    cx.run_until_parked();
    visual.deactivate_window();
    cx.run_until_parked();
    cx.update(|cx| {
        store.update(cx, |store, cx| {
            store.session_statuses.insert(
                "direct-agent".into(),
                wait(WaitReason::Approval, "second-window"),
            );
            store.revisions.activity += 1;
            cx.notify();
        })
    });
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "direct-agent".into(),
        action_id: None,
    });
    cx.run_until_parked();
    secondary
        .read_with(&cx, |root, _| {
            assert_eq!(root.tabs.active_tab_id(), Some(rows[0].id.as_str()))
        })
        .unwrap();
    host.read_with(&cx, |root, _| {
        assert_eq!(root.tabs.active_tab_id(), Some(rows[1].id.as_str()))
    })
    .unwrap();
    assert_eq!(
        cx.read(|cx| cx.active_window().unwrap().window_id()),
        secondary.window_id()
    );
}

#[test]
fn mission_idle_edges_switches_content_visibility_and_withdrawal() {
    let slots = BTreeSet::from(["slot".into()]);
    let mut working = AgentStatus::default();
    working.observation.activity = Activity::Working;
    let mut finished = working.clone();
    finished.observation.activity = Activity::Idle;
    finished.observation.outcome = Some(TurnOutcome::Completed);
    finished.unread_since = Some(1);
    assert!(detect_status_triggers(
        Some(&BTreeMap::from([("slot".into(), working)])),
        &BTreeMap::from([("slot".into(), finished)]),
        &slots
    )
    .is_empty());
    let busy = BTreeMap::from([("mission".into(), Some(MissionActivityState::Busy))]);
    let idle = BTreeMap::from([("mission".into(), Some(MissionActivityState::Idle))]);
    assert_eq!(detect_mission_idle(&busy, &idle), ["mission"]);
    assert!(detect_mission_idle(&idle, &idle).is_empty());
    assert!(detect_mission_idle(&BTreeMap::new(), &idle).is_empty());
    assert!(detect_mission_idle(&BTreeMap::from([("mission".into(), None)]), &idle).is_empty());
    assert!(detect_mission_idle(&busy, &busy).is_empty());
    assert!(detect_mission_idle(&busy, &BTreeMap::from([("mission".into(), None)])).is_empty());
    let mut settings = NotificationSettings::default();
    for reason in [
        Reason::Input(WaitReason::Approval),
        Reason::Failed,
        Reason::Error(None),
        Reason::Question,
        Reason::MissionIdle,
        Reason::Finished,
    ] {
        assert!(!reason.enabled(&settings, true));
    }
    settings.missions.idle = true;
    assert!(Reason::MissionIdle.enabled(&settings, true));
    assert!(!Reason::Finished.enabled(&settings, true));
    settings.missions.input = false;
    settings.missions.failed = false;
    settings.missions.question = false;
    settings.missions.idle = false;
    for reason in [
        Reason::Input(WaitReason::Answer),
        Reason::Input(WaitReason::Unknown),
        Reason::Failed,
        Reason::Error(None),
        Reason::Question,
        Reason::MissionIdle,
    ] {
        assert!(!reason.enabled(&settings, true));
    }
    for reason in [
        Reason::Input(WaitReason::Approval),
        Reason::Input(WaitReason::Answer),
        Reason::Input(WaitReason::Unknown),
        Reason::Failed,
        Reason::Error(Some(3)),
    ] {
        let content = mission_content("slot", "coder", "Ship Runner", reason);
        assert_eq!(content.title.as_ref(), "@coder · Ship Runner");
        assert_eq!(content.body.as_ref(), reason.label());
        assert!(content.actions.is_empty());
    }
    let content = mission_idle_content("mission", "Ship Runner");
    assert_eq!(content.tag.as_ref(), "mission:mission:idle");
    assert_eq!(content.title.as_ref(), "Ship Runner");
    assert_eq!(content.body.as_ref(), "Every crew member is idle");
    assert!(content.actions.is_empty());
    assert_eq!(
        question_content("question:q", Some("lead"), "Ship Runner", "Ship now?")
            .title
            .as_ref(),
        "@lead asked you · Ship Runner"
    );
    assert_eq!(
        question_content("question:q", None, "Ship Runner", "Ship now?")
            .title
            .as_ref(),
        "A crew member asked you · Ship Runner"
    );
    assert_eq!(
        question_content("question:q", None, "Ship Runner", "Ship now?")
            .body
            .as_ref(),
        "Ship now?"
    );
    let target = Target::MissionIdle {
        mission: "mission".into(),
    };
    let visible = Visible {
        app_active: true,
        mission: Some(("mission".into(), MissionTab::Session("slot".into()))),
        ..Default::default()
    };
    assert!(target_visible(&target, &visible));
    let posted = BTreeMap::from([(
        "mission:mission:idle".into(),
        Posted {
            target,
            reason: Reason::MissionIdle,
        },
    )]);
    settings.missions.idle = true;
    assert!(stale_tags(
        &posted,
        &BTreeMap::new(),
        &idle,
        &settings,
        &Visible::default(),
        |_| true
    )
    .is_empty());
    for missions in [
        busy,
        BTreeMap::new(),
        BTreeMap::from([("mission".into(), None)]),
    ] {
        assert_eq!(
            stale_tags(
                &posted,
                &BTreeMap::new(),
                &missions,
                &settings,
                &Visible::default(),
                |_| true
            ),
            ["mission:mission:idle"]
        );
    }
    assert_eq!(
        stale_tags(
            &posted,
            &BTreeMap::new(),
            &idle,
            &settings,
            &visible,
            |_| true
        ),
        ["mission:mission:idle"]
    );
    assert_eq!(
        stale_tags(
            &posted,
            &BTreeMap::new(),
            &idle,
            &settings,
            &Visible::default(),
            |_| false
        ),
        ["mission:mission:idle"]
    );
    settings.missions.idle = false;
    assert_eq!(
        stale_tags(
            &posted,
            &BTreeMap::new(),
            &idle,
            &settings,
            &Visible::default(),
            |_| true
        ),
        ["mission:mission:idle"]
    );
}

#[cfg(unix)]
#[test]
fn controller_handles_slots_and_live_question_events() {
    use runner_core::protocol::model::{EventKind, SignalType};
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.settings.notifications.missions = crate::app_settings::MissionNotifications {
            question: true,
            input: true,
            idle: true,
            failed: true,
        };
    });
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
    });
    let change = |cx: &mut gpui::TestAppContext, state: AgentStatus| {
        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store
                    .session_statuses
                    .insert("mission-agent".into(), state.clone());
                store.session_statuses.insert("mission-shell".into(), state);
                store.revisions.activity += 1;
                cx.notify();
            })
        })
    };
    change(&mut cx, wait(WaitReason::Approval, "slot-wait"));
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert_eq!(
        cx.delivered_system_notifications()[0].title.as_ref(),
        "@agent · Test"
    );
    let working = AgentStatus {
        observation: runner_core::protocol::status::AgentObservation {
            activity: Activity::Working,
            ..Default::default()
        },
        ..Default::default()
    };
    let finished = AgentStatus {
        observation: runner_core::protocol::status::AgentObservation {
            activity: Activity::Idle,
            outcome: Some(TurnOutcome::Completed),
            ..Default::default()
        },
        ..Default::default()
    };
    change(&mut cx, working.clone());
    assert!(cx.delivered_system_notifications().is_empty());
    change(&mut cx, finished.clone());
    assert_eq!(cx.shown_system_notifications().len(), 1);
    change(&mut cx, working.clone());
    change(&mut cx, finished);
    assert!(cx.delivered_system_notifications().is_empty());
    change(&mut cx, working);
    let events = store.read_with(&cx, |store, _| store.test_core.events.clone());
    let event = |id: &str, kind: &str, payload| Event {
        id: id.into(),
        ts: chrono::Utc::now(),
        crew_id: Some("test-crew".into()),
        mission_id: "test-mission".into(),
        kind: EventKind::Signal,
        from: "lead".into(),
        to: Default::default(),
        signal_type: Some(SignalType::new(kind)),
        payload,
    };
    let emit = |cx: &gpui::TestAppContext, event: Event| {
        events.emit(
            "event/appended",
            &serde_json::json!({"mission_id":"test-mission", "event":event, "next_offset":1}),
        );
        cx.run_until_parked();
    };
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    for sender in ["router", "runner", "stale"] {
        emit(&cx, logged_question(&core, sender));
        assert!(cx.delivered_system_notifications().is_empty());
    }
    let ask = logged_question(&core, "agent");
    let id = ask.id.clone();
    emit(&cx, ask);
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert_eq!(
        cx.delivered_system_notifications()[0].title.as_ref(),
        "@agent asked you · Test"
    );
    assert_eq!(
        cx.delivered_system_notifications()[0].tag.as_ref(),
        format!("question:{id}")
    );
    let dir =
        runner_core::event_log::mission_dir(&core.app_data_dir, Some("test-crew"), "test-mission");
    let log = runner_core::EventLog::open(&dir).unwrap();
    let signal = |from: &str, kind: &str, payload| {
        log.append(runner_core::EventDraft::signal(
            Some("test-crew"),
            "test-mission",
            from,
            kind,
            payload,
        ))
        .unwrap()
    };
    emit(
        &cx,
        signal(
            "human",
            "dismiss_question",
            serde_json::json!({"question_id":id}),
        ),
    );
    assert!(cx.delivered_system_notifications().is_empty());
    let reopened = signal(
        "human",
        "reopen_question",
        serde_json::json!({"question_id":id}),
    );
    let shown = cx.shown_system_notifications().len();
    emit(&cx, reopened.clone());
    emit(&cx, reopened);
    assert_eq!(cx.shown_system_notifications().len(), shown + 1);
    assert_eq!(
        cx.delivered_system_notifications()[0].title.as_ref(),
        "@agent asked you · Test"
    );
    let mut other = event(
        "foreign",
        "dismiss_question",
        serde_json::json!({"question_id":id}),
    );
    other.mission_id = "another-mission".into();
    other.from = "human".into();
    emit(&cx, other);
    emit(
        &cx,
        signal(
            "stale",
            "withdraw_question",
            serde_json::json!({"question_id":id,"reason":"obsolete"}),
        ),
    );
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    let replacement = signal(
        "agent",
        "ask",
        serde_json::json!({"replaces":id,"reason":"changed","prompt":"Now?"}),
    );
    let id = replacement.id.clone();
    emit(&cx, replacement);
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert_eq!(
        cx.delivered_system_notifications()[0].tag.as_ref(),
        format!("question:{id}")
    );
    emit(
        &cx,
        signal(
            "agent",
            "withdraw_question",
            serde_json::json!({"question_id":id,"reason":"done"}),
        ),
    );
    assert!(cx.delivered_system_notifications().is_empty());
    let ask = logged_question(&core, "agent");
    let id = ask.id.clone();
    emit(&cx, ask);
    let mut response = event("answer", "respond", serde_json::json!({"question_id":id}));
    emit(&cx, response.clone());
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    response.from = "human".into();
    emit(&cx, response);
    assert!(cx.delivered_system_notifications().is_empty());
    emit(&cx, logged_question(&core, "agent"));
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    let dismissals = cx.update(dismiss_all);
    cx.foreground_executor().block_test(dismissals);
    assert!(cx.delivered_system_notifications().is_empty());
    cx.update(|cx| {
        store.update(cx, |store, cx| {
            store.settings.notifications.missions.question = false;
            store.revisions.settings += 1;
            cx.notify();
        })
    });
    emit(
        &cx,
        event("off", "ask", serde_json::json!({"prompt":"Muted?"})),
    );
    assert!(cx.delivered_system_notifications().is_empty());
}

#[cfg(unix)]
#[test]
fn foreground_chat_clears_retired_questions_without_posting_replacements() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.settings.notifications.missions.question = true;
        store.test_core.clone()
    });
    let controller = cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
        cx.global::<GlobalNotifications>().0.clone()
    });
    let first = logged_question(&core, "agent");
    let second = logged_question(&core, "agent");
    controller.update(&mut cx, |this, cx| {
        this.event(first.clone(), cx);
        this.event(second.clone(), cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 2);
    let shown = cx.shown_system_notifications().len();
    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "main".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Chat;
        root
    });
    window
        .update(&mut cx, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    let active = cx.update(visible);
    assert!(active.app_active && active.mission.is_none());
    assert_eq!(cx.delivered_system_notifications().len(), 2);
    let dir =
        runner_core::event_log::mission_dir(&core.app_data_dir, Some("test-crew"), "test-mission");
    let log = runner_core::EventLog::open(&dir).unwrap();
    for (kind, payload, remaining) in [
        (
            "withdraw_question",
            serde_json::json!({"question_id":first.id,"reason":"done"}),
            1,
        ),
        (
            "ask",
            serde_json::json!({"replaces":second.id,"prompt":"Instead?","reason":"changed"}),
            0,
        ),
    ] {
        let event = log
            .append(runner_core::EventDraft::signal(
                Some("test-crew"),
                "test-mission",
                "agent",
                kind,
                payload,
            ))
            .unwrap();
        controller.update(&mut cx, |this, cx| {
            this.event(event, cx);
            assert!(this.checking_questions.is_empty());
        });
        cx.run_until_parked();
        assert_eq!(cx.delivered_system_notifications().len(), remaining);
        assert_eq!(cx.shown_system_notifications().len(), shown);
    }
    window
        .update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
}

#[cfg(unix)]
#[test]
fn questions_wait_for_mission_metadata_and_responses_cancel_pending_posts() {
    use runner_core::protocol::model::{EventKind, SignalType};
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.settings.notifications.missions = crate::app_settings::MissionNotifications {
            question: true,
            input: true,
            idle: true,
            failed: true,
        };
    });
    let missions = store.read_with(&cx, |store, _| store.missions.clone());
    store.update(&mut cx, |store, _| store.missions.clear());
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let cancelled = logged_question(&core, "agent");
    let pending = logged_question(&core, "agent");
    let checking = logged_question(&core, "agent");
    cx.update(|cx| {
        let controller = cx.global::<GlobalNotifications>().0.clone();
        controller.update(cx, |this, cx| {
            this.event(cancelled.clone(), cx);
            let respond = |id: &str| Event {
                id: format!("answer-{id}"),
                ts: chrono::Utc::now(),
                crew_id: Some("test-crew".into()),
                mission_id: "test-mission".into(),
                kind: EventKind::Signal,
                from: "human".into(),
                to: Default::default(),
                signal_type: Some(SignalType::new("respond")),
                payload: serde_json::json!({"question_id":id}),
            };
            let mut reopen = respond(&cancelled.id);
            reopen.id = "reopen".into();
            reopen.signal_type = Some(SignalType::new("reopen_question"));
            this.event(reopen, cx);
            assert!(this.pending_questions.contains_key("reopen"));
            this.event(respond(&cancelled.id), cx);
            assert!(this.pending_questions.is_empty());
            this.event(pending.clone(), cx);
            store.update(cx, |store, _| store.missions = missions.clone());
            this.event(checking.clone(), cx);
            assert!(this.checking_questions.contains_key(&checking.id));
            this.event(respond(&checking.id), cx);
        });
    });
    assert!(cx.delivered_system_notifications().is_empty());
    cx.update(|cx| {
        store.update(cx, |store, cx| {
            store.missions = missions;
            store.revisions.missions += 1;
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert_eq!(
        cx.delivered_system_notifications()[0].tag.as_ref(),
        format!("question:{}", pending.id)
    );
    cx.update(|cx| {
        store.update(cx, |store, cx| {
            store.settings.notifications.missions.question = false;
            store.revisions.settings += 1;
            cx.notify();
        })
    });
    assert!(cx.delivered_system_notifications().is_empty());
}

#[cfg(unix)]
#[test]
fn controller_accepts_an_empty_loaded_store_as_the_baseline() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    assert!(store.read_with(&cx, |store, _| store.session_statuses.is_empty()));
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
    });
    cx.update(|cx| {
        store.update(cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            store.session_statuses.insert(
                "direct-agent".into(),
                wait(WaitReason::Approval, "first-session"),
            );
            store.revisions.activity += 1;
            cx.notify();
        })
    });
    assert_eq!(cx.shown_system_notifications().len(), 1);
    assert_eq!(
        cx.shown_system_notifications()[0].tag.as_ref(),
        "direct-agent"
    );
    cx.update(|cx| {
        store.update(cx, |store, cx| {
            store.revisions.activity += 1;
            cx.notify();
        })
    });
    assert_eq!(cx.shown_system_notifications().len(), 1);
}

#[cfg(unix)]
#[test]
fn foreground_routes_suppress_all_kinds_without_background_replay() {
    use gpui::VisualTestContext;

    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.settings.notifications.missions = crate::app_settings::MissionNotifications {
            question: true,
            input: true,
            idle: true,
            failed: true,
        };
    });
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
    });
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "main".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let secondary = cx.add_window(|window, cx| {
        NativeRoot::new(
            "secondary".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(secondary.into(), &cx);
    visual.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let change = |cx: &mut gpui::TestAppContext, state: AgentStatus, activity| {
        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store
                    .session_statuses
                    .insert("direct-agent".into(), state.clone());
                store.session_statuses.insert("mission-agent".into(), state);
                store.missions[0].activity = Some(activity);
                store.revisions.activity += 1;
                cx.notify();
            })
        });
    };
    let question = |cx: &mut gpui::TestAppContext| {
        let ask = store.read_with(cx, |store, _| logged_question(&store.test_core, "agent"));
        let tag = format!("question:{}", ask.id);
        cx.update(|cx| {
            let controller = cx.global::<GlobalNotifications>().0.clone();
            controller.update(cx, |this, cx| this.event(ask, cx));
        });
        cx.run_until_parked();
        tag
    };
    for (index, route) in [
        AppRoute::Chat,
        AppRoute::Settings,
        AppRoute::Mission("other".into()),
    ]
    .into_iter()
    .enumerate()
    {
        secondary
            .update(&mut visual, |root, _, _| root.route = route)
            .unwrap();
        change(&mut cx, AgentStatus::default(), MissionActivityState::Busy);
        change(
            &mut cx,
            wait(WaitReason::Approval, &format!("foreground-{index}")),
            MissionActivityState::Idle,
        );
        question(&mut cx);
        change(
            &mut cx,
            AgentStatus {
                lifecycle: Lifecycle::Error,
                ..Default::default()
            },
            MissionActivityState::Idle,
        );
        change(
            &mut cx,
            AgentStatus {
                failed_since: Some(1),
                ..Default::default()
            },
            MissionActivityState::Idle,
        );
        change(
            &mut cx,
            AgentStatus {
                unread_since: Some(1),
                ..Default::default()
            },
            MissionActivityState::Idle,
        );
    }
    assert!(cx.shown_system_notifications().is_empty());
    assert_eq!(
        cx.read(|cx| cx.active_window().unwrap().window_id()),
        secondary.window_id()
    );
    host.read_with(&cx, |root, _| assert_eq!(root.route, AppRoute::Chat))
        .unwrap();
    visual.deactivate_window();
    cx.run_until_parked();
    cx.update(view_changed);
    assert!(cx.shown_system_notifications().is_empty());
    change(&mut cx, AgentStatus::default(), MissionActivityState::Busy);
    change(
        &mut cx,
        wait(WaitReason::Answer, "fresh-background"),
        MissionActivityState::Idle,
    );
    let tag = question(&mut cx);
    let tags = cx
        .delivered_system_notifications()
        .into_iter()
        .map(|n| n.tag.to_string())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        tags,
        BTreeSet::from([
            "direct-agent".into(),
            "mission-agent".into(),
            "mission:test-mission:idle".into(),
            tag,
        ])
    );
}

#[cfg(unix)]
#[test]
fn chat_finished_defaults_on_and_reenabling_does_not_replay() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
    });
    let change = |cx: &mut gpui::TestAppContext, unread| {
        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.session_statuses.insert(
                    "direct-agent".into(),
                    AgentStatus {
                        unread_since: unread,
                        ..Default::default()
                    },
                );
                store.revisions.activity += 1;
                cx.notify();
            })
        });
    };
    change(&mut cx, Some(1));
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert_eq!(
        cx.delivered_system_notifications()[0].body.as_ref(),
        "Finished"
    );
    cx.update(|cx| {
        store.update(cx, |store, cx| {
            store.settings.notifications.chats.finished = false;
            store.revisions.settings += 1;
            cx.notify();
        })
    });
    assert!(cx.delivered_system_notifications().is_empty());
    change(&mut cx, None);
    change(&mut cx, Some(2));
    assert_eq!(cx.shown_system_notifications().len(), 1);
    assert!(cx.delivered_system_notifications().is_empty());
    cx.update(|cx| {
        store.update(cx, |store, cx| {
            store.settings.notifications.chats.finished = true;
            store.revisions.settings += 1;
            cx.notify();
        })
    });
    change(&mut cx, Some(2));
    assert_eq!(cx.shown_system_notifications().len(), 1);
    assert!(cx.delivered_system_notifications().is_empty());
    change(&mut cx, None);
    change(&mut cx, Some(3));
    assert_eq!(cx.shown_system_notifications().len(), 2);
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert_eq!(
        cx.delivered_system_notifications()[0].body.as_ref(),
        "Finished"
    );
}

#[cfg(unix)]
#[test]
fn mission_switches_are_independent_and_reenabling_never_replays() {
    use crate::app_settings::MissionNotifications;

    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.missions[0].activity = Some(MissionActivityState::Idle);
    });
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
    });
    let change = |cx: &mut gpui::TestAppContext, state: AgentStatus, activity| {
        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.session_statuses.insert("mission-agent".into(), state);
                store.missions[0].activity = activity;
                store.revisions.activity += 1;
                cx.notify();
            })
        });
    };
    let settings = |cx: &mut gpui::TestAppContext, choices| {
        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.settings.notifications.missions = choices;
                store.revisions.settings += 1;
                cx.notify();
            })
        });
    };
    let question = |cx: &mut gpui::TestAppContext| {
        let ask = store.read_with(cx, |store, _| logged_question(&store.test_core, "agent"));
        let tag = format!("question:{}", ask.id);
        cx.update(|cx| {
            let controller = cx.global::<GlobalNotifications>().0.clone();
            controller.update(cx, |this, cx| this.event(ask, cx));
        });
        cx.run_until_parked();
        tag
    };
    change(
        &mut cx,
        AgentStatus::default(),
        Some(MissionActivityState::Busy),
    );
    change(
        &mut cx,
        wait(WaitReason::Approval, "muted"),
        Some(MissionActivityState::Idle),
    );
    question(&mut cx);
    change(
        &mut cx,
        AgentStatus {
            lifecycle: Lifecycle::Error,
            ..Default::default()
        },
        Some(MissionActivityState::Idle),
    );
    change(
        &mut cx,
        AgentStatus {
            failed_since: Some(1),
            ..Default::default()
        },
        Some(MissionActivityState::Idle),
    );
    assert!(cx.shown_system_notifications().is_empty());
    for kind in ["input", "question", "idle", "failed"] {
        change(
            &mut cx,
            AgentStatus::default(),
            Some(MissionActivityState::Busy),
        );
        let choices = MissionNotifications {
            question: kind == "question",
            input: kind == "input",
            idle: kind == "idle",
            failed: kind == "failed",
        };
        settings(&mut cx, choices.clone());
        let before = cx.shown_system_notifications().len();
        let state = if kind == "failed" {
            AgentStatus {
                lifecycle: Lifecycle::Error,
                ..Default::default()
            }
        } else {
            wait(WaitReason::Answer, kind)
        };
        change(&mut cx, state.clone(), Some(MissionActivityState::Idle));
        let tag = question(&mut cx);
        assert_eq!(cx.shown_system_notifications().len(), before + 1);
        let notification = &cx.delivered_system_notifications()[0];
        let expected_tag = match kind {
            "question" => &tag,
            "idle" => "mission:test-mission:idle",
            _ => "mission-agent",
        };
        assert_eq!(notification.tag.as_ref(), expected_tag);
        settings(&mut cx, MissionNotifications::default());
        assert!(cx.delivered_system_notifications().is_empty());
        question(&mut cx);
        settings(&mut cx, choices);
        change(&mut cx, state, Some(MissionActivityState::Idle));
        assert_eq!(cx.shown_system_notifications().len(), before + 1);
        assert!(cx.delivered_system_notifications().is_empty());
        settings(&mut cx, MissionNotifications::default());
    }
    settings(
        &mut cx,
        MissionNotifications {
            failed: true,
            ..Default::default()
        },
    );
    change(
        &mut cx,
        AgentStatus::default(),
        Some(MissionActivityState::Busy),
    );
    change(
        &mut cx,
        AgentStatus {
            failed_since: Some(2),
            ..Default::default()
        },
        Some(MissionActivityState::Busy),
    );
    assert_eq!(
        cx.delivered_system_notifications()[0].body.as_ref(),
        "Response failed"
    );
    settings(
        &mut cx,
        MissionNotifications {
            idle: true,
            ..Default::default()
        },
    );
    assert!(cx.delivered_system_notifications().is_empty());
    change(&mut cx, AgentStatus::default(), None);
    change(
        &mut cx,
        AgentStatus::default(),
        Some(MissionActivityState::Idle),
    );
    assert!(cx.delivered_system_notifications().is_empty());
    change(
        &mut cx,
        AgentStatus::default(),
        Some(MissionActivityState::Busy),
    );
    change(
        &mut cx,
        AgentStatus::default(),
        Some(MissionActivityState::Idle),
    );
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    let before = cx.shown_system_notifications().len();
    change(
        &mut cx,
        AgentStatus::default(),
        Some(MissionActivityState::Idle),
    );
    assert_eq!(cx.shown_system_notifications().len(), before);
    change(
        &mut cx,
        AgentStatus::default(),
        Some(MissionActivityState::Busy),
    );
    assert!(cx.delivered_system_notifications().is_empty());
    settings(
        &mut cx,
        MissionNotifications {
            input: true,
            question: true,
            idle: true,
            failed: false,
        },
    );
    change(
        &mut cx,
        wait(WaitReason::Approval, "three-kinds"),
        Some(MissionActivityState::Idle),
    );
    question(&mut cx);
    assert_eq!(cx.delivered_system_notifications().len(), 3);
    settings(
        &mut cx,
        MissionNotifications {
            question: true,
            idle: true,
            ..Default::default()
        },
    );
    assert_eq!(cx.delivered_system_notifications().len(), 2);
    settings(
        &mut cx,
        MissionNotifications {
            idle: true,
            ..Default::default()
        },
    );
    assert_eq!(
        cx.delivered_system_notifications()[0].tag.as_ref(),
        "mission:test-mission:idle"
    );
    settings(&mut cx, MissionNotifications::default());
    assert!(cx.delivered_system_notifications().is_empty());
}

#[cfg(unix)]
#[test]
fn joined_mission_slot_uses_current_handle_and_counts_in_idle_projection() {
    use runner_core::{EventDraft, EventLog, SignalType};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let log = EventLog::open(&runner_core::event_log::mission_dir(
        &core.app_data_dir,
        Some("test-crew"),
        "test-mission",
    ))
    .unwrap();
    for handle in ["agent", "shell"] {
        log.append(EventDraft::signal(
            Some("test-crew"),
            "test-mission",
            handle,
            SignalType::new("session_status"),
            serde_json::json!({"state":"idle"}),
        ))
        .unwrap();
    }
    store.update(&mut cx, |store, _| {
        store.settings.notifications.missions.input = true;
        store.settings.notifications.missions.idle = true;
        store.missions = store.client.mission_list_summary_impl(None).unwrap();
        assert_eq!(store.missions[0].activity, Some(MissionActivityState::Idle));
    });
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
    });
    assert!(cx.shown_system_notifications().is_empty());
    core.db.get().unwrap().execute_batch(
        "INSERT INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
         VALUES ('joined-role', 'buddy', 'Buddy', 'codex', 'codex', '2026-10-13T00:00:00Z', '2026-10-13T00:00:00Z');
         INSERT INTO slots (id, crew_id, role_id, slot_handle, position, lead, added_at)
         VALUES ('joined-slot', 'test-crew', 'joined-role', 'buddy', 3, 0, '2026-10-13T00:00:00Z');
         INSERT INTO sessions (id, role_id, slot_id, mission_id, status, agent_runtime, agent_command)
         VALUES ('joined-agent', 'joined-role', 'joined-slot', 'test-mission', 'running', 'codex', 'codex');"
    ).unwrap();
    {
        let conn = core.db.get().unwrap();
        let mission = runner_daemon::ops::mission::get(&conn, "test-mission").unwrap();
        let mut roster =
            runner_daemon::ops::mission::roster::load(&conn, &core.app_data_dir, &mission)
                .unwrap()
                .file;
        let joined = runner_daemon::repo::slot::get(&conn, "joined-slot")
            .unwrap()
            .unwrap();
        roster
            .slots
            .push(runner_core::mission_roster::RosterSlot::from(&joined));
        runner_daemon::ops::mission::roster::write(
            &runner_core::event_log::mission_dir(
                &core.app_data_dir,
                Some("test-crew"),
                "test-mission",
            ),
            &roster,
        )
        .unwrap();
    }
    cx.update(|cx| {
        store.update(cx, |store, cx| {
            store.missions = store.client.mission_list_summary_impl(None).unwrap();
            assert_eq!(store.missions[0].activity, Some(MissionActivityState::Busy));
            store.session_statuses.insert(
                "joined-agent".into(),
                wait(WaitReason::Approval, "joined-wait"),
            );
            store.revisions.missions += 1;
            cx.notify();
        })
    });
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert_eq!(
        cx.delivered_system_notifications()[0].tag.as_ref(),
        "joined-agent"
    );
    assert_eq!(
        cx.delivered_system_notifications()[0].title.as_ref(),
        "@buddy · Test"
    );
    log.append(EventDraft::signal(
        Some("test-crew"),
        "test-mission",
        "buddy",
        SignalType::new("session_status"),
        serde_json::json!({"state":"idle"}),
    ))
    .unwrap();
    let refresh = |cx: &mut gpui::TestAppContext| {
        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.missions = store.client.mission_list_summary_impl(None).unwrap();
                assert_eq!(store.missions[0].activity, Some(MissionActivityState::Idle));
                store.session_statuses.insert(
                    "joined-agent".into(),
                    AgentStatus {
                        unread_since: Some(1),
                        ..Default::default()
                    },
                );
                store.revisions.missions += 1;
                cx.notify();
            })
        });
    };
    refresh(&mut cx);
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert_eq!(
        cx.delivered_system_notifications()[0].tag.as_ref(),
        "mission:test-mission:idle"
    );
    assert_eq!(cx.shown_system_notifications().len(), 2);
    refresh(&mut cx);
    assert_eq!(cx.shown_system_notifications().len(), 2);
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn pairing_notification_and_toast_open_remote_access_once_per_event() {
    use crate::app_store::RemotePairing;
    use gpui::{SystemNotificationResponse, VisualTestContext};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
    });
    let window = cx.add_window(|window, cx| {
        NativeRoot::new(
            "pairing-test".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let controller = cx.update(|cx| cx.global::<GlobalNotifications>().0.clone());
    let pairing = RemotePairing {
        name: "MacBook Air".into(),
        fingerprint: "device-fingerprint".into(),
        consumed_window: false,
    };
    cx.run_until_parked();
    controller.update(&mut cx, |controller, _| {
        controller.permission = Permission::Allowed
    });
    store.update(&mut cx, |_, cx| cx.emit(pairing.clone()));
    cx.run_until_parked();
    let notices = cx.shown_system_notifications();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].title.as_ref(), "MacBook Air paired");
    assert_eq!(
        notices[0].body.as_ref(),
        "MacBook Air can now reach this computer."
    );
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: notices[0].tag.clone(),
        action_id: None,
    });
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            assert_eq!(root.route, AppRoute::Settings);
            assert_eq!(
                root.settings_page.pane,
                crate::surfaces::SettingsPane::Remote
            );
        })
        .unwrap();
    controller.update(&mut cx, |controller, _| {
        controller.permission = Permission::Denied
    });
    window
        .update(&mut cx, |root, _, _| root.route = AppRoute::Chat)
        .unwrap();
    store.update(&mut cx, |_, cx| cx.emit(pairing.clone()));
    cx.run_until_parked();
    assert_eq!(cx.shown_system_notifications().len(), 1);
    window
        .read_with(&cx, |root, _| {
            let toast = root.toasts.active().unwrap();
            assert_eq!(toast.message, "MacBook Air can now reach this computer.");
            assert_eq!(toast.action, Some(crate::toast::ToastAction::open_remote()));
        })
        .unwrap();
    let bounds = visual.debug_bounds("REMOTE_TOAST_ACTION").unwrap();
    visual.simulate_click(bounds.center(), gpui::Modifiers::default());
    window
        .read_with(&cx, |root, _| {
            assert_eq!(root.route, AppRoute::Settings);
            assert_eq!(
                root.settings_page.pane,
                crate::surfaces::SettingsPane::Remote
            );
            assert!(root.toasts.active().is_none());
        })
        .unwrap();
    store.update(&mut cx, |_, cx| cx.emit(pairing));
    cx.run_until_parked();
    assert_eq!(cx.shown_system_notifications().len(), 1);
    controller.update(&mut cx, |controller, _| {
        controller.permission = Permission::Allowed
    });
    store.update(&mut cx, |_, cx| {
        cx.emit(RemotePairing {
            name: "MacBook Air".into(),
            fingerprint: "device-fingerprint".into(),
            consumed_window: true,
        })
    });
    cx.run_until_parked();
    assert_eq!(
        cx.shown_system_notifications().len(),
        2,
        "pairing again after unknownDevice is a new notification"
    );
}

#[cfg(debug_assertions)]
#[test]
fn pairing_copy_is_localized_in_both_languages() {
    use runner_app::i18n::{testing::with_locale, Locale};
    let pairing = crate::app_store::RemotePairing {
        name: "MacBook Air".into(),
        fingerprint: "fingerprint".into(),
        consumed_window: false,
    };
    with_locale(Locale::English, || {
        assert_eq!(
            pairing_content(&pairing).title.as_ref(),
            "MacBook Air paired"
        )
    });
    with_locale(Locale::SimplifiedChinese, || {
        let notification = pairing_content(&pairing);
        assert_eq!(notification.title.as_ref(), "MacBook Air 已配对");
        assert_eq!(
            notification.body.as_ref(),
            "MacBook Air 现在可以访问这台电脑。"
        );
    });
}

#[cfg(target_os = "linux")]
#[test]
fn linux_pairing_uses_desktop_delivery_and_an_actionable_toast_with_unknown_permission() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
    });
    let window = cx.add_window(|window, cx| {
        NativeRoot::new(
            "pairing-linux".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| permission(cx)), Permission::Unknown);
    store.update(&mut cx, |_, cx| {
        cx.emit(crate::app_store::RemotePairing {
            name: "Linux host".into(),
            fingerprint: "fixture-fingerprint".into(),
            consumed_window: false,
        })
    });
    cx.run_until_parked();
    assert_eq!(cx.shown_system_notifications().len(), 1);
    window
        .read_with(&cx, |root, _| {
            let toast = root.toasts.active().unwrap();
            assert_eq!(toast.message, "Linux host can now reach this computer.");
            assert_eq!(toast.action, Some(crate::toast::ToastAction::open_remote()));
        })
        .unwrap();
    let bounds = visual.debug_bounds("REMOTE_TOAST_ACTION").unwrap();
    visual.simulate_click(bounds.center(), gpui::Modifiers::default());
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.route, AppRoute::Settings);
            assert_eq!(
                root.settings_page.pane,
                crate::surfaces::SettingsPane::Remote
            );
            assert!(root.toasts.active().is_none());
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(cx.shown_system_notifications().len(), 1);
}

#[test]
fn usage_alerts_deduplicate_each_account_window_and_reset_and_hide_five_hours() {
    let now = chrono::Utc::now();
    let reset = now + chrono::TimeDelta::hours(5);
    let usage = |percent, reset| runner_core::protocol::AgentUsage {
        credits: None,
        windows: vec![
            runner_core::protocol::UsageWindow {
                name: "Week".into(),
                used_percent: percent,
                resets_at: Some(reset),
            },
            runner_core::protocol::UsageWindow {
                name: "5 hours".into(),
                used_percent: percent,
                resets_at: Some(reset),
            },
        ],
        updated_at: now,
    };
    let mut snapshot = runner_core::protocol::UsageSnapshot::default();
    snapshot.runtimes.insert(
        Runtime::ClaudeCode,
        runner_core::protocol::RuntimeUsage {
            value: Some(usage(79., reset)),
            error: None,
        },
    );
    let mut settings = crate::app_settings::AppSettings::default();
    let mut alerts = UsageAlerts::default();
    assert!(alerts
        .collect(&snapshot, "active", &settings, now)
        .is_empty());
    snapshot
        .runtimes
        .get_mut(&Runtime::ClaudeCode)
        .unwrap()
        .value = Some(usage(80., reset));
    settings.usage.five_hour = false;
    let first = alerts.collect(&snapshot, "active", &settings, now);
    assert_eq!(first.len(), 1);
    assert!(first[0].tag.contains("active:Week"));
    assert!(alerts
        .collect(&snapshot, "active", &settings, now)
        .is_empty());
    settings.usage.five_hour = true;
    assert_eq!(alerts.collect(&snapshot, "active", &settings, now).len(), 1);
    assert_eq!(
        alerts
            .collect(&snapshot, "other-active", &settings, now)
            .len(),
        2
    );
    assert!(alerts
        .collect(&snapshot, "other-active", &settings, now)
        .is_empty());
    snapshot
        .runtimes
        .get_mut(&Runtime::ClaudeCode)
        .unwrap()
        .value = Some(usage(90., reset + chrono::TimeDelta::days(7)));
    assert_eq!(alerts.collect(&snapshot, "active", &settings, now).len(), 2);
    settings.notifications.usage.near_limit = false;
    assert!(alerts
        .collect(&snapshot, "third-active", &settings, now)
        .is_empty());
}

#[test]
fn usage_alert_periods_survive_restart_tolerate_reset_jitter_and_prune_expired() {
    let now = chrono::Utc::now();
    let reset = now + chrono::TimeDelta::days(7);
    let mut settings = crate::app_settings::AppSettings::default();
    let snapshot = |percent, reset| {
        let mut snapshot = runner_core::protocol::UsageSnapshot::default();
        snapshot.runtimes.insert(
            Runtime::Codex,
            runner_core::protocol::RuntimeUsage {
                value: Some(runner_core::protocol::AgentUsage {
                    credits: None,
                    windows: vec![runner_core::protocol::UsageWindow {
                        name: "Week".into(),
                        used_percent: percent,
                        resets_at: reset,
                    }],
                    updated_at: now,
                }),
                error: None,
            },
        );
        snapshot
    };
    let mut alerts = UsageAlerts::default();
    assert_eq!(
        alerts
            .collect(&snapshot(81., Some(reset)), "", &settings, now)
            .len(),
        1
    );
    settings.notifications.usage.alerted = alerts.sent;
    let saved = serde_json::to_string(&settings).unwrap();
    let restored: crate::app_settings::AppSettings = serde_json::from_str(&saved).unwrap();
    let mut alerts = UsageAlerts {
        sent: restored.notifications.usage.alerted.clone(),
    };
    for delta in [
        chrono::TimeDelta::milliseconds(200),
        chrono::TimeDelta::seconds(30),
    ] {
        assert!(alerts
            .collect(&snapshot(85., Some(reset + delta)), "", &restored, now)
            .is_empty());
    }
    assert!(alerts
        .collect(
            &snapshot(85., Some(reset + chrono::TimeDelta::seconds(30))),
            "",
            &restored,
            reset + chrono::TimeDelta::seconds(5)
        )
        .is_empty());
    assert_eq!(
        alerts
            .collect(
                &snapshot(85., Some(reset + chrono::TimeDelta::days(7))),
                "",
                &restored,
                now
            )
            .len(),
        1
    );
    assert_eq!(alerts.sent.len(), 1);
    assert!(alerts
        .collect(
            &snapshot(0., None),
            "",
            &restored,
            reset + chrono::TimeDelta::days(8)
        )
        .is_empty());
    assert!(alerts.sent.is_empty());
    assert_eq!(
        alerts
            .collect(&snapshot(85., None), "", &restored, now)
            .len(),
        1
    );
    assert!(alerts
        .collect(&snapshot(86., None), "", &restored, now)
        .is_empty());
    assert!(alerts
        .collect(&snapshot(0., None), "", &restored, now)
        .is_empty());
    assert_eq!(
        alerts
            .collect(&snapshot(85., None), "", &restored, now)
            .len(),
        1
    );
}

#[test]
fn credit_balances_never_generate_percentage_alerts() {
    use runner_core::protocol::{
        AgentUsage, RuntimeUsage, UsageCredits, UsageSnapshot, UsageWindow,
    };
    let now = chrono::Utc::now();
    for (balance, unlimited) in [("0", false), ("1250.75", false), ("1000000", true)] {
        let mut snapshot = UsageSnapshot::default();
        snapshot.runtimes.insert(
            Runtime::Codex,
            RuntimeUsage {
                value: Some(AgentUsage {
                    windows: vec![],
                    credits: Some(UsageCredits {
                        balance: Some(balance.into()),
                        has_credits: true,
                        unlimited,
                    }),
                    updated_at: now,
                }),
                error: None,
            },
        );
        let settings = crate::app_settings::AppSettings::default();
        let mut alerts = UsageAlerts::default();
        assert!(alerts.collect(&snapshot, "", &settings, now).is_empty());
        snapshot
            .runtimes
            .get_mut(&Runtime::Codex)
            .unwrap()
            .value
            .as_mut()
            .unwrap()
            .windows
            .push(UsageWindow {
                name: "Week".into(),
                used_percent: 81.,
                resets_at: None,
            });
        assert_eq!(alerts.collect(&snapshot, "", &settings, now).len(), 1);
    }
}

#[test]
fn usage_alerts_cover_antigravity_pools_hide_five_hours_and_deduplicate_by_reset() {
    use runner_core::protocol::{AgentUsage, RuntimeUsage, UsageSnapshot, UsageWindow};

    let now = chrono::Utc::now();
    let week_reset = now + chrono::TimeDelta::days(5);
    let five_hour_reset = now + chrono::TimeDelta::hours(4);
    let make_snapshot = |gemini_week, gemini_5h, claude_week, claude_5h, reset_week| {
        let mut snapshot = UsageSnapshot::default();
        snapshot.runtimes.insert(
            Runtime::Antigravity,
            RuntimeUsage {
                value: Some(AgentUsage {
                    credits: None,
                    windows: vec![
                        UsageWindow {
                            name: "Gemini Models · 5 hours used".into(),
                            used_percent: gemini_5h,
                            resets_at: Some(five_hour_reset),
                        },
                        UsageWindow {
                            name: "Gemini Models · Week used".into(),
                            used_percent: gemini_week,
                            resets_at: Some(reset_week),
                        },
                        UsageWindow {
                            name: "Claude and GPT models · 5 hours used".into(),
                            used_percent: claude_5h,
                            resets_at: Some(five_hour_reset),
                        },
                        UsageWindow {
                            name: "Claude and GPT models · Week used".into(),
                            used_percent: claude_week,
                            resets_at: Some(reset_week),
                        },
                    ],
                    updated_at: now,
                }),
                error: None,
            },
        );
        snapshot
    };

    let mut settings = crate::app_settings::AppSettings::default();
    settings.usage.five_hour = false;
    let mut alerts = UsageAlerts::default();

    let first_snap = make_snapshot(82., 90., 79., 85., week_reset);
    let weekly_only = alerts.collect(&first_snap, "active", &settings, now);
    assert_eq!(weekly_only.len(), 1);
    assert!(weekly_only[0].tag.contains("Gemini Models · Week used"));
    assert!(alerts
        .collect(&first_snap, "active", &settings, now)
        .is_empty());

    settings.usage.five_hour = true;
    let five_hour_alerts = alerts.collect(&first_snap, "active", &settings, now);
    assert_eq!(five_hour_alerts.len(), 2);
    assert!(alerts
        .collect(&first_snap, "active", &settings, now)
        .is_empty());

    let second_pool_snap = make_snapshot(82., 90., 88., 85., week_reset);
    let second_pool = alerts.collect(&second_pool_snap, "active", &settings, now);
    assert_eq!(second_pool.len(), 1);
    assert!(second_pool[0]
        .tag
        .contains("Claude and GPT models · Week used"));

    let new_period_snap =
        make_snapshot(82., 90., 88., 85., week_reset + chrono::TimeDelta::days(7));
    assert_eq!(
        alerts
            .collect(&new_period_snap, "active", &settings, now)
            .len(),
        2
    );
}

#[test]
fn dismiss_all_waits_for_in_flight_withdrawals_even_after_posted_is_empty() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    cx.update(|cx| {
        cx.set_global(crate::GlobalAppStore(store));
        install(cx);
    });
    let controller = cx.read(|cx| cx.global::<GlobalNotifications>().0.clone());

    // A normal withdrawal removes itself from pending_dismissals once complete.
    let (done_tx, done_rx) = futures::channel::oneshot::channel::<()>();
    controller.update(&mut cx, |this, cx| {
        let task = cx.foreground_executor().spawn(async move {
            let _ = done_rx.await;
        });
        this.track_dismissal(task, cx);
        assert_eq!(this.pending_dismissals.len(), 1);
    });
    done_tx.send(()).unwrap();
    cx.run_until_parked();
    controller.read_with(&cx, |this, _| {
        assert!(this.pending_dismissals.is_empty());
    });

    // A withdrawal still in flight at quit keeps dismiss_all pending even with posted empty.
    let (quit_tx, quit_rx) = futures::channel::oneshot::channel::<()>();
    controller.update(&mut cx, |this, cx| {
        assert!(this.posted.is_empty());
        let task = cx.foreground_executor().spawn(async move {
            let _ = quit_rx.await;
        });
        this.track_dismissal(task, cx);
    });
    let finished = Arc::new(AtomicBool::new(false));
    let finished_flag = Arc::clone(&finished);
    let dismissals = cx.update(dismiss_all);
    cx.foreground_executor()
        .spawn(async move {
            dismissals.await;
            finished_flag.store(true, Ordering::SeqCst);
        })
        .detach();
    cx.run_until_parked();
    assert!(
        !finished.load(Ordering::SeqCst),
        "dismiss_all must wait for an in-flight withdrawal before quit completes"
    );
    quit_tx.send(()).unwrap();
    cx.run_until_parked();
    assert!(finished.load(Ordering::SeqCst));
    controller.read_with(&cx, |this, _| {
        assert!(this.pending_dismissals.is_empty());
    });
}

#[test]
fn refresh_permission_coalesces_concurrent_queries_into_one_follow_up() {
    use std::sync::{Arc, Mutex};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    cx.update(|cx| {
        cx.set_global(crate::GlobalAppStore(store));
        install(cx);
    });
    cx.run_until_parked();
    let controller = cx.read(|cx| cx.global::<GlobalNotifications>().0.clone());

    let pending: Arc<Mutex<Vec<futures::channel::oneshot::Sender<Permission>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let make_query = {
        let pending = Arc::clone(&pending);
        move |_: &gpui::BackgroundExecutor| {
            let (tx, rx) = futures::channel::oneshot::channel();
            pending.lock().unwrap().push(tx);
            rx
        }
    };

    controller.update(&mut cx, |this, cx| {
        this.request_permission_refresh_with(make_query.clone(), cx);
        this.request_permission_refresh_with(make_query.clone(), cx);
        this.request_permission_refresh_with(make_query, cx);
        assert!(this.permission_refresh_in_flight);
        assert!(this.permission_refresh_queued);
    });
    assert_eq!(pending.lock().unwrap().len(), 1);

    #[cfg(any(target_os = "macos", windows))]
    let (first_answer, second_answer) = (Permission::Denied, Permission::Allowed);
    #[cfg(not(any(target_os = "macos", windows)))]
    let (first_answer, second_answer) = (Permission::Unknown, Permission::Unknown);

    pending
        .lock()
        .unwrap()
        .remove(0)
        .send(first_answer)
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.read(permission), first_answer);
    assert_eq!(
        pending.lock().unwrap().len(),
        1,
        "overlapping refresh requests should coalesce into one follow-up query"
    );
    controller.read_with(&cx, |this, _| {
        assert!(this.permission_refresh_in_flight);
        assert!(!this.permission_refresh_queued);
    });

    pending
        .lock()
        .unwrap()
        .remove(0)
        .send(second_answer)
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.read(permission), second_answer);
    assert!(pending.lock().unwrap().is_empty());
    controller.read_with(&cx, |this, _| {
        assert!(!this.permission_refresh_in_flight);
        assert!(!this.permission_refresh_queued);
    });
}

#[test]
fn minimized_active_window_defers_notification_withdrawal_until_visible() {
    use runner_app::pane_layout::{PaneLayout, TabSet};
    use runner_core::protocol::node::{NodeRow, NodeType};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let row = NodeRow {
        id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
        parent_id: None,
        position: 0,
        node_type: NodeType::Tab,
        name: None,
        ref_id: None,
        layout: Some(
            PaneLayout::single(Some("direct-agent"), &[])
                .serialize()
                .unwrap(),
        ),
        pinned_position: None,
        last_completed_at: None,
        last_viewed_at: None,
        created_at: String::new(),
    };
    store.update(&mut cx, |store, _| store.nodes = vec![row.clone()]);
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        install(cx);
    });

    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "main".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.tabs = TabSet::from_rows(std::slice::from_ref(&row));
        root.tabs.activate(&row.id);
        root.route = AppRoute::Chat;
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.activate_window());
    cx.run_until_parked();

    // Mimic Windows `WM_ACTIVATE(WA_ACTIVE, fMinimized != 0)`: active window
    // whose OS visibility is still `Hidden` (minimized).
    visual.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    cx.run_until_parked();
    assert!(!cx.update(visible).app_active);

    cx.update(|cx| {
        store.update(cx, |store, cx| {
            store
                .session_statuses
                .insert("direct-agent".into(), wait(WaitReason::Approval, "new"));
            store.revisions.activity += 1;
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);

    cx.update(view_changed);
    cx.run_until_parked();
    assert_eq!(
        cx.delivered_system_notifications().len(),
        1,
        "minimized active window must not withdraw notifications before becoming visible"
    );

    visual.simulate_visibility_change(gpui::WindowVisibility::Visible);
    cx.run_until_parked();
    assert!(
        cx.delivered_system_notifications().is_empty(),
        "restoring window visibility should withdraw notifications for the visible chat"
    );
}

#[cfg(unix)]
pub(crate) fn logged_question(core: &runner_daemon::AppCore, sender: &str) -> Event {
    let dir =
        runner_core::event_log::mission_dir(&core.app_data_dir, Some("test-crew"), "test-mission");
    runner_core::EventLog::open(&dir)
        .unwrap()
        .append(runner_core::EventDraft::signal(
            Some("test-crew"),
            "test-mission",
            sender,
            runner_core::SignalKind::Ask,
            serde_json::json!({"prompt":"Ship?"}),
        ))
        .unwrap()
}
