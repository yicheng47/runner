use super::*;
use crate::surfaces::mission_workspace::composer_model::ComposerPost;
use crate::surfaces::remote_client::{
    tests::{self as remote_test, Fake},
    RemoteItem,
};
use gpui::{TestAppContext, VisualTestContext};
use runner_core::companion::{FeedEntry, Overview};
use std::sync::Arc;

fn overview() -> Overview {
    serde_json::from_value(serde_json::json!({"projects":[],"tabs":[{"id":"remote-tab","project":null,"name":"Remote tab","pinned":false,"panes":{"session":null},"shells":[]}],"missions":[{"id":"remote-mission","project":null,"title":"Host mission","crew":"Duo","state":"running","pinned":false,"members":[{"handle":"coder","session":"member","lead":true}],"asks":[{"question":"q1","from":"coder","prompt":"Same prompt","choices":["yes","no"]},{"question":"q2","from":"coder","prompt":"Same prompt","choices":["yes","no"]}],"shells":[]}],"sessions":{"member":{"kind":"missionSlot","title":"Host member","runtime":"codex","cwd":"C:\\host\\work","status":"working","unread":false}}})).unwrap()
}

fn setup() -> (
    tempfile::TempDir,
    TestAppContext,
    gpui::WindowHandle<NativeRoot>,
    Entity<AppStore>,
    Arc<Fake>,
) {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
    remote_test::enable_missions(&fake);
    fake.set_overview(overview());
    let window = remote_test::add_window(&mut cx, &store, temp.path(), "remote-mission-tests");
    window
        .update(&mut cx, |root, window, cx| {
            remote_test::choose_host(root, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();
    (temp, cx, window, store, fake)
}

fn workspace(
    window: gpui::WindowHandle<NativeRoot>,
    cx: &TestAppContext,
) -> Entity<MissionWorkspace> {
    window
        .read_with(cx, |root, _| {
            root.remote_client.remote_mission_workspace().unwrap()
        })
        .unwrap()
}

fn entry(id: &str, kind: serde_json::Value) -> FeedEntry {
    let mut value = serde_json::json!({"id":id,"ts":"2026-10-24T05:00:00Z","from":"coder","to":[]});
    value
        .as_object_mut()
        .unwrap()
        .extend(kind.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

#[test]
fn mission_drawer_island_stacks_below_mission_with_full_height_rail() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);
    let mut data = overview();
    let mut shell = data.sessions["member"].clone();
    shell.kind = runner_core::companion::SessionKind::Shell;
    shell.runtime = None;
    data.sessions.insert("shell".into(), shell);
    data.missions[0].shells = vec!["shell".into()];
    fake.set_overview(data);
    cx.run_until_parked();
    workspace.update(&mut cx, |workspace, cx| {
        workspace.layout.drawer.set_open(true);
        cx.notify();
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(1000.)));
    for zoom in [1., 1.3] {
        for collapsed in [false, true] {
            for rail_open in [true, false] {
                window
                    .update(&mut visual, |root, window, cx| {
                        root.set_zoom(zoom, window, cx);
                        root.set_sidebar_collapsed(collapsed, false, cx);
                        root.sidebar_visibility = SidebarVisibilityTransition::new(!collapsed);
                        workspace.update(cx, |workspace, cx| {
                            workspace.set_rail_open(rail_open, cx);
                            workspace.rail_visibility = SidebarVisibilityTransition::new(rail_open);
                            cx.notify();
                        });
                        cx.notify();
                    })
                    .unwrap();
                visual.run_until_parked();
                let area = visual.debug_bounds("APP_CONTENT_COLUMN").unwrap();
                let mission = visual.debug_bounds("MISSION_ISLAND").unwrap();
                let drawer = visual.debug_bounds("MISSION_TERMINAL_DRAWER").unwrap();
                assert_eq!(mission.left(), area.left());
                assert_eq!(mission.top(), area.top());
                let drawer_island = visual.debug_bounds("MISSION_DRAWER_ISLAND").unwrap();
                let row_gutter = visual.debug_bounds("MISSION_DRAWER_GUTTER").unwrap();
                let drawer_header = visual.debug_bounds("DRAWER_HEADER").unwrap();
                assert_eq!(drawer_island.bottom(), area.bottom());
                assert!(
                    (drawer_island.top()
                        - mission.bottom()
                        - px(runner_app::ui::work_card::ISLAND_GAP * zoom))
                    .abs()
                        < px(0.5)
                );
                assert_eq!(row_gutter.top(), mission.bottom());
                assert_eq!(row_gutter.bottom(), drawer_island.top());
                assert!((drawer_island.size.height - px(280. * zoom)).abs() < px(0.5));
                assert!(
                    (drawer_header.size.height
                        - px(crate::surfaces::panes::TERMINAL_DRAWER_HEADER_HEIGHT * zoom))
                    .abs()
                        < px(0.5)
                );
                assert!(
                    drawer.left() > drawer_island.left() && drawer.right() < drawer_island.right()
                );
                assert!(drawer.bottom() < drawer_island.bottom());
                for fraction in [0.01, 0.5, 0.99] {
                    assert!(row_gutter.contains(&gpui::point(
                        row_gutter.center().x,
                        row_gutter.top() + row_gutter.size.height * fraction
                    )));
                }
                visual.update(|window, cx| {
                    workspace.update(cx, |workspace, cx| workspace.drawer_focus.focus(window, cx))
                });
                visual.run_until_parked();
                let inner_radius = visual.update(|window, _| {
                    runner_app::ui::work_card::island_inner_corner_radius(window)
                });
                assert_eq!(
                    crate::theme_snapshot::recorded_bottom_corners("MISSION_DRAWER_TERMINAL_BODY"),
                    Some((Some(inner_radius.into()), Some(inner_radius.into())))
                );
                let (focus_border, rest_border) = visual.update(|window, _| {
                    (
                        runner_app::ui::work_card::island_border_color(true, window),
                        runner_app::ui::work_card::island_border_color(false, window),
                    )
                });
                crate::theme_snapshot::assert_border(
                    &mut visual,
                    "MISSION_DRAWER_ISLAND",
                    focus_border,
                );
                crate::theme_snapshot::assert_border(&mut visual, "MISSION_ISLAND", rest_border);
                visual.update(|window, cx| {
                    workspace.update(cx, |workspace, cx| workspace.root_focus.focus(window, cx))
                });
                visual.run_until_parked();
                crate::theme_snapshot::assert_border(&mut visual, "MISSION_ISLAND", focus_border);
                crate::theme_snapshot::assert_border(
                    &mut visual,
                    "MISSION_DRAWER_ISLAND",
                    rest_border,
                );
                if collapsed {
                    assert!(
                        (area.left() - px(runner_app::ui::work_card::ISLAND_MARGIN * zoom)).abs()
                            < px(0.5)
                    );
                } else {
                    let sidebar = visual.debug_bounds("APP_SIDEBAR").unwrap();
                    let gutter = visual.debug_bounds("SIDEBAR_RESIZE_GUTTER").unwrap();
                    assert!(
                        (area.left()
                            - sidebar.right()
                            - px(runner_app::ui::work_card::ISLAND_GAP * zoom))
                        .abs()
                            < px(0.5)
                    );
                    assert!((gutter.center().x - area.left()).abs() <= px(0.5));
                    assert!((gutter.size.width - px(6. * zoom)).abs() < px(0.5));
                }
                if rail_open {
                    let rail = visual.debug_bounds("MISSION_RAIL").unwrap();
                    let gutter = visual.debug_bounds("MISSION_RAIL_GUTTER").unwrap();
                    assert!(
                        (rail.left()
                            - mission.right()
                            - px(runner_app::ui::work_card::ISLAND_GAP * zoom))
                        .abs()
                            < px(0.5)
                    );
                    assert_eq!(rail.right(), area.right());
                    assert_eq!((rail.top(), rail.bottom()), (area.top(), area.bottom()));
                    assert!((gutter.center().x - rail.left()).abs() < px(0.5));
                    assert!((gutter.size.width - px(6. * zoom)).abs() < px(0.5));
                } else {
                    assert_eq!(mission.right(), area.right());
                    assert!(visual.debug_bounds("MISSION_RAIL_GUTTER").is_none());
                }
            }
        }
        for (height, expected_rows) in [(120., 4), (280., 12), (600., 30)] {
            workspace.update(&mut visual, |workspace, cx| {
                workspace.layout.drawer.set_height(height);
                cx.notify();
            });
            visual.run_until_parked();
            let island = visual.debug_bounds("MISSION_DRAWER_ISLAND").unwrap();
            assert!((island.size.height - px(height * zoom)).abs() < px(0.5));
            let rows = visual.update(|window, cx| {
                workspace
                    .read(cx)
                    .estimated_mission_drawer_terminal_size_for_height(height, window, cx)
                    .1
            });
            assert_eq!(rows, expected_rows, "drawer height={height}, zoom={zoom}");
        }
        workspace.update(&mut visual, |workspace, cx| {
            workspace.layout.drawer.set_height(280.);
            cx.notify();
        });
    }
    workspace.update(&mut visual, |workspace, cx| {
        workspace.layout.drawer.set_open(false);
        cx.notify();
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("MISSION_DRAWER_ISLAND").is_none());
    let area = visual.debug_bounds("APP_CONTENT_COLUMN").unwrap();
    assert_eq!(
        visual.debug_bounds("MISSION_ISLAND").unwrap().bottom(),
        area.bottom()
    );
    workspace.update(&mut visual, |workspace, cx| {
        workspace.layout.drawer.set_open(true);
        cx.notify();
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("MISSION_DRAWER_ISLAND").is_some());
    assert_eq!(
        workspace.read_with(&visual, |workspace, _| workspace.layout.drawer.height()),
        280.
    );
}

#[test]
fn remote_mission_uses_shared_sections_without_local_rows_or_private_metadata() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, store, fake) = setup();
    let workspace = workspace(window, &cx);
    workspace.read_with(&cx, |workspace, cx| {
        assert!(workspace.mission.is_none());
        assert!(workspace.sessions.is_empty());
        assert!(workspace.roster.is_empty());
        assert!(workspace.attached.is_empty());
        assert_eq!(workspace.mission_view().unwrap().title, "Host mission");
        assert_eq!(workspace.members()[0].session.id, "member");
        assert_eq!(workspace.mission_composer_roster()[0].handle, "coder");
        assert!(workspace.settings(cx).last_mission_terminal_ids.is_empty());
        assert_eq!(
            workspace.composer_input.read(cx).placeholder(),
            "Message everyone — @handle to address one"
        );
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    for selector in [
        "MISSION_HEADER",
        "MISSION_TABS",
        "MISSION_RAIL",
        "MISSION_FEED",
        "MISSION_RAIL_ADD_ROLE",
        "MISSION_CARD_REMOVE member",
    ] {
        assert!(visual.debug_bounds(selector).is_some(), "{selector}");
    }
    for selector in ["MISSION_CARD_KEY member", "MISSION_META_STARTED"] {
        assert!(visual.debug_bounds(selector).is_none(), "{selector}");
    }
    assert_eq!(fake.request_count("follow"), 1);
    assert_eq!(fake.request_count("feed"), 1);
    let local_calls = fake.local_call_count();
    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.select_mission_session("member", window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.local_call_count(), local_calls);
    store.read_with(&cx, |store, _| {
        assert!(!store
            .settings
            .last_mission_terminal_ids
            .contains_key("remote-mission"))
    });
    let mut pushed = overview();
    pushed.missions[0].members[0].session = "replacement".into();
    let old = pushed.sessions.remove("member").unwrap();
    pushed.sessions.insert("replacement".into(), old);
    fake.set_overview(pushed);
    cx.run_until_parked();
    workspace.read_with(&cx, |workspace, _| {
        assert_eq!(
            workspace.active_tab,
            MissionTab::Session("replacement".into())
        );
        assert_eq!(workspace.open_tabs, ["replacement"]);
        assert_eq!(workspace.members()[0].handle, "coder");
    });
    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();
    workspace.read_with(&cx, |workspace, _| {
        assert_eq!(
            workspace.active_tab,
            MissionTab::Session("replacement".into())
        )
    });
}

#[test]
fn selecting_a_crashed_remote_member_acknowledges_it_without_acknowledging_the_feed() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
    fake.set_features(&[
        "overview",
        "feed",
        "follow",
        "unfollow",
        "markViewed",
        "resume",
        "restart",
    ]);
    let mut data = overview();
    data.sessions.get_mut("member").unwrap().status.status = runner_core::companion::Status::Error;
    fake.set_overview(data);
    cx.run_until_parked();
    let window = remote_test::add_window(&mut cx, &store, temp.path(), "acknowledge-remote-member");
    window.update(&mut cx, remote_test::choose_host).unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();
    let workspace = workspace(window, &cx);
    workspace.read_with(&cx, |workspace, _| {
        assert_eq!(workspace.active_tab, MissionTab::Feed);
    });
    assert_eq!(fake.request_count("markViewed"), 0);

    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.select_mission_session("member", window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    let requests = remote_test::action_trace(&fake, "markViewed");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["session"], "member");

    fake.emit(
        "remote/session-status",
        serde_json::json!({"computer":"host","status":{"session":"member","status":"error","unread":false,"errorAcknowledged":true}}),
    );
    cx.run_until_parked();
    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.select_mission_feed(window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.select_mission_session("member", window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("markViewed"), 1);
    assert_eq!(fake.attach_count(), 0);
    assert_eq!(fake.request_count("resume"), 0);
    assert_eq!(fake.request_count("restart"), 0);
}

#[test]
fn remote_feed_is_shared_pages_opaque_cursors_and_releases_only_after_last_window() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, mut cx, first, store, fake) = setup();
    let ws1 = workspace(first, &cx);
    let feed = ws1.read_with(&cx, |workspace, _| {
        workspace
            .presentation
            .remote_for_test()
            .unwrap()
            .feed
            .clone()
            .unwrap()
    });
    fake.queue_result("feed", Ok(serde_json::json!({"entries":[entry("b",serde_json::json!({"kind":"message","text":"B"})),entry("a",serde_json::json!({"kind":"message","text":"A"}))],"before":"opaque-before"})));
    feed.update(&mut cx, |feed, cx| feed.refresh(cx));
    cx.run_until_parked();
    let follows = fake.request_count("follow");
    let second = remote_test::add_window(&mut cx, &store, temp.path(), "mission-second");
    second
        .update(&mut cx, |root, window, cx| {
            remote_test::choose_host(root, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    second
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();
    let ws2 = workspace(second, &cx);
    assert_eq!(
        ws2.read_with(&cx, |workspace, _| workspace
            .presentation
            .remote_for_test()
            .unwrap()
            .feed
            .clone()
            .unwrap()),
        feed
    );
    assert_eq!(fake.request_count("follow"), follows);
    let oversized = entry(
        "oversized",
        serde_json::json!({"kind":"signal","signal":"feedEntryTooLarge","payload":{"message":"This feed entry is too large to send. View it on the host."}}),
    );
    let unknown = entry(
        "unknown",
        serde_json::json!({"kind":"futureKind","content":"retained"}),
    );
    fake.emit("remote/feed", serde_json::json!({"computer":"other","feed":{"mission":"remote-mission","entries":[oversized.clone()]}}));
    fake.emit("remote/feed", serde_json::json!({"computer":"host","feed":{"mission":"remote-mission","entries":[oversized.clone(),oversized,unknown]}}));
    cx.run_until_parked();
    feed.read_with(&cx, |feed, _| {
        assert_eq!(
            feed.entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "oversized", "unknown"]
        )
    });
    fake.queue_result(
        "feed",
        Err(runner_core::protocol::ClientError::msg(
            "Older page refused",
        )),
    );
    feed.update(&mut cx, |feed, cx| feed.older(cx));
    cx.run_until_parked();
    feed.read_with(&cx, |feed, _| {
        assert!(feed.error.is_some());
        assert_eq!(feed.before.as_deref(), Some("opaque-before"));
    });
    fake.queue_result("feed", Ok(serde_json::json!({"entries":[entry("older",serde_json::json!({"kind":"message","text":"Older"}))],"before":null})));
    feed.update(&mut cx, |feed, cx| {
        feed.retry(cx);
    });
    cx.run_until_parked();
    assert_eq!(
        remote_test::action_trace(&fake, "feed").last().unwrap()["before"],
        "opaque-before"
    );
    feed.read_with(&cx, |feed, _| {
        assert_eq!(feed.entries.first().unwrap().id, "older")
    });
    ws1.read_with(&cx, |workspace, _| {
        assert!(workspace
            .feed_projection
            .events
            .iter()
            .any(|event| event.id == "oversized"));
        assert!(workspace
            .feed_projection
            .events
            .iter()
            .any(|event| event.id == "unknown"));
    });
    drop(feed);
    first
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("unfollow"), 0);
    second
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("unfollow"), 1);
}

#[test]
fn remote_answers_use_question_ids_and_posts_preserve_failed_drafts_without_synthetic_events() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);
    workspace.update(&mut cx, |workspace, cx| {
        workspace.answer_mission_question("q2".into(), "yes".into(), cx)
    });
    cx.run_until_parked();
    assert_eq!(
        remote_test::action_trace(&fake, "answer")[0]["question"],
        "q2"
    );
    workspace.read_with(&cx, |workspace, _| {
        assert!(workspace.feed_projection.resolved_asks.is_empty());
        assert!(workspace.feed_projection.events.is_empty());
        assert_eq!(workspace.pending_ask_choices.get("q2").unwrap(), "yes");
    });
    let mut pushed = overview();
    pushed.missions[0].asks.retain(|ask| ask.question != "q2");
    fake.set_overview(pushed);
    cx.run_until_parked();
    workspace.update(&mut cx, |workspace, cx| {
        workspace.answer_mission_question("q2".into(), "no".into(), cx)
    });
    cx.run_until_parked();
    assert_eq!(fake.request_count("answer"), 1);
    fake.emit("remote/feed",serde_json::json!({"computer":"host","feed":{"mission":"remote-mission","entries":[entry("response",serde_json::json!({"kind":"answer","from":"human","question":"q2","text":"yes","note":"Friday"}))]}}));
    cx.run_until_parked();
    workspace.read_with(&cx, |workspace, _| {
        assert_eq!(
            workspace.feed_projection.resolved_asks["q2"],
            runner_core::model::QuestionOutcome::Answered {
                choice: "yes".into(),
                note: Some("Friday".into())
            }
        )
    });
    fake.queue_result(
        "post",
        Err(runner_core::protocol::ClientError::msg("Post refused")),
    );
    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace
                    .composer_input
                    .update(cx, |input, cx| input.reset("Keep draft", cx));
                workspace.post_mission_composer(
                    ComposerPost {
                        text: "@coder Keep draft".into(),
                        to: Default::default(),
                    },
                    window,
                    cx,
                );
            })
        })
        .unwrap();
    cx.run_until_parked();
    workspace.read_with(&cx, |workspace, cx| {
        assert_eq!(workspace.composer_input.read(cx).text(), "Keep draft");
        assert_eq!(workspace.feed_projection.events.len(), 1);
    });
    window
        .read_with(&cx, |root, _| {
            assert!(root
                .toasts
                .active()
                .is_some_and(|toast| toast.tone == crate::toast::ToastTone::Error));
        })
        .unwrap();
    assert_eq!(
        remote_test::action_trace(&fake, "post")[0]["to"],
        serde_json::json!(["coder"])
    );
    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.post_mission_composer(
                    ComposerPost {
                        text: "Keep draft".into(),
                        to: runner_core::Recipients::new(vec!["coder".into()]),
                    },
                    window,
                    cx,
                )
            })
        })
        .unwrap();
    cx.run_until_parked();
    workspace.read_with(&cx, |workspace, cx| {
        assert_eq!(workspace.composer_input.read(cx).text(), "");
        assert_eq!(workspace.feed_projection.events.len(), 1);
    });
}

#[test]
fn lifecycle_shortcuts_ignore_a_focused_mission_drawer_shell() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for status in [
        runner_core::companion::Status::Working,
        runner_core::companion::Status::Stopped,
    ] {
        let (_temp, mut cx, window, _, fake) = setup();
        cx.update(|cx| {
            crate::keymap::install_bindings(
                cx,
                &crate::keymap::KeymapOverrides::new(),
                crate::keymap::TerminalCtrlKeys::RunnerFirst,
                false,
            )
        });
        let workspace = workspace(window, &cx);
        let mut data = overview();
        data.sessions.get_mut("member").unwrap().status.status = status;
        let mut shell = data.sessions["member"].clone();
        shell.kind = runner_core::companion::SessionKind::Shell;
        shell.status.status = runner_core::companion::Status::Working;
        shell.runtime = None;
        data.sessions.insert("shell".into(), shell);
        data.missions[0].shells = vec!["shell".into()];
        fake.set_overview(data);
        cx.run_until_parked();
        window
            .update(&mut cx, |_, window, cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.select_mission_session("member", window, cx);
                    workspace.layout.drawer.set_open(true);
                    cx.notify();
                })
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();
        window
            .update(&mut visual, |_, window, cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.drawer_focus.focus(window, cx);
                    assert!(workspace.drawer_focused(window, cx));
                    assert_eq!(workspace.active_tab, MissionTab::Session("member".into()));
                })
            })
            .unwrap();
        visual.simulate_keystrokes(&crate::keymap::platform_default("shift-cmd-x"));
        visual.simulate_keystrokes(&crate::keymap::platform_default("shift-cmd-r"));
        visual.run_until_parked();
        assert_eq!(fake.request_count("stop"), 0);
        assert_eq!(fake.request_count("resume"), 0);
    }
}

#[test]
fn remote_mission_shell_retry_keeps_successful_start_and_waits_for_drawer_push() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);
    fake.queue_result(
        "layout",
        Err(runner_core::protocol::ClientError::msg("Placement refused")),
    );
    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.add_terminal_drawer_shell(window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    workspace.read_with(&cx, |workspace, _| {
        assert!(workspace.layout.drawer.shells().is_empty());
        assert_eq!(
            workspace
                .presentation
                .remote_for_test()
                .unwrap()
                .shell_started
                .lock()
                .unwrap()
                .as_deref(),
            Some("started-session")
        );
    });
    window
        .read_with(&cx, |root, _| {
            let toast = root
                .toasts
                .active()
                .expect("shell placement refusal should emit an error toast");
            assert_eq!(toast.tone, crate::toast::ToastTone::Error);
            assert!(toast.message.contains("Placement refused"));
            assert_eq!(
                toast.action,
                Some(crate::toast::ToastAction::retry_mission_shell(
                    "host".into(),
                    "remote-mission".into(),
                    "started-session".into(),
                ))
            );
        })
        .unwrap();
    let start = &remote_test::action_trace(&fake, "startShell")[0];
    assert_eq!(start["cwd"], "C:\\host\\work");
    assert!(start["project"].is_null());
    assert!(start["cols"].as_u64().unwrap() >= 20);
    assert!(start["rows"].as_u64().unwrap() >= 8);
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(800.)));
    visual.run_until_parked();
    let retry_button = visual
        .debug_bounds("TOAST_ACTION")
        .expect("mission shell failure toast must render inline Retry button");
    visual.simulate_click(retry_button.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert_eq!(fake.request_count("startShell"), 1);
    assert_eq!(fake.request_count("layout"), 2);
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
    let layout = &remote_test::action_trace(&fake, "layout")[1];
    assert_eq!(layout["target"]["kind"], "mission");
    assert_eq!(layout["shells"], serde_json::json!(["started-session"]));
    assert!(layout["panes"]["session"].is_null());
    workspace.read_with(&visual, |workspace, _| {
        assert!(workspace.layout.drawer.shells().is_empty())
    });
    let mut pushed = overview();
    pushed.missions[0].shells.push("started-session".into());
    let mut shell = pushed.sessions["member"].clone();
    shell.kind = runner_core::companion::SessionKind::Shell;
    pushed.sessions.insert("started-session".into(), shell);
    fake.set_overview(pushed);
    visual.run_until_parked();
    workspace.read_with(&visual, |workspace, _| {
        assert_eq!(workspace.layout.drawer.shells(), &["started-session"]);
        assert!(workspace.layout.drawer.open());
        assert!(workspace
            .presentation
            .remote_for_test()
            .unwrap()
            .drawer_expected
            .is_none());
    });
    visual.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.request_close_terminal_drawer_shell("started-session", window, cx)
        })
    });
    window
        .update(&mut visual, |root, _, _| {
            assert!(root.panes.close_confirm.is_none());
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(fake.request_count("close"), 1);
    workspace.read_with(&visual, |workspace, _| {
        assert_eq!(workspace.layout.drawer.shells(), &["started-session"]);
        assert!(workspace
            .presentation
            .remote_for_test()
            .unwrap()
            .drawer_expected
            .is_some());
    });
    fake.set_overview(overview());
    visual.run_until_parked();
    workspace.read_with(&visual, |workspace, _| {
        assert!(workspace.layout.drawer.shells().is_empty());
        assert!(!workspace.layout.drawer.open());
        assert!(workspace
            .presentation
            .remote_for_test()
            .unwrap()
            .drawer_expected
            .is_none());
    });
}

#[test]
fn stale_mission_shell_retry_toast_is_invalidated_and_never_starts_a_second_shell() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(800.)));
    visual.run_until_parked();

    fake.queue_result(
        "layout",
        Err(runner_core::protocol::ClientError::msg("Placement refused")),
    );
    visual.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.add_terminal_drawer_shell(window, cx);
        });
    });
    visual.run_until_parked();
    assert_eq!(fake.request_count("startShell"), 1);
    assert_eq!(fake.request_count("layout"), 1);
    assert!(visual.debug_bounds("TOAST_ACTION").is_some());

    // Retrying through the drawer + succeeds and immediately invalidates the Retry toast.
    visual.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.add_terminal_drawer_shell(window, cx);
        });
    });
    visual.run_until_parked();
    assert_eq!(fake.request_count("startShell"), 1);
    assert_eq!(fake.request_count("layout"), 2);
    assert!(
        visual.debug_bounds("GLOBAL_TOAST").is_none(),
        "successful drawer + retry must dismiss the obsolete mission shell Retry toast"
    );

    // Host overview push clears drawer_expected.
    let mut pushed = overview();
    pushed.missions[0].shells.push("started-session".into());
    let mut shell = pushed.sessions["member"].clone();
    shell.kind = runner_core::companion::SessionKind::Shell;
    pushed.sessions.insert("started-session".into(), shell);
    fake.set_overview(pushed);
    visual.run_until_parked();
    workspace.read_with(&visual, |workspace, _| {
        assert!(workspace
            .presentation
            .remote_for_test()
            .unwrap()
            .drawer_expected
            .is_none());
    });

    // Even if a stale RetryMissionShell toast is mounted after placement cleared, render hides
    // its Retry button and invoking it directly must NEVER start a second shell.
    window
        .update(&mut visual, |root, _, cx| {
            root.show_mission_shell_error(
                "host".into(),
                "remote-mission".into(),
                "started-session".into(),
                "Stale mission shell error",
                cx,
            );
        })
        .unwrap();
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("TOAST_ACTION").is_none(),
        "stale RetryMissionShell must not render an actionable Retry button"
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.invoke_toast_action(
                crate::toast::ToastActionKind::RetryMissionShell {
                    computer_id: "host".into(),
                    mission_id: "remote-mission".into(),
                    session_id: "started-session".into(),
                },
                window,
                cx,
            );
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        fake.request_count("startShell"),
        1,
        "stale mission Retry toast must never start a second shell"
    );
    assert_eq!(
        fake.request_count("layout"),
        2,
        "stale mission Retry toast must not resend layout after placement cleared"
    );
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
}

#[test]
fn mission_lifecycle_waits_for_pushes_and_navigation_discards_late_errors() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for push_before_result in [true, false] {
        let (_temp, mut cx, window, _, fake) = setup();
        let workspace = workspace(window, &cx);
        let mut stopped = overview();
        stopped.sessions.get_mut("member").unwrap().status.status =
            runner_core::companion::Status::Stopped;
        let pushed = stopped.clone();
        window
            .update(&mut cx, |root, window, cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.open_stop_all_confirm(window, cx);
                    assert!(workspace.stop_all_confirm);
                    workspace.stop_all_confirm = false;
                    workspace.stop_open_mission(window, cx);
                    assert_eq!(
                        workspace.members()[0].session.status,
                        SessionStatus::Running
                    );
                });
                if push_before_result {
                    let clients = root.app_store.read(cx).remote_clients.clone();
                    clients.update(cx, |clients, cx| {
                        clients.overviews.insert("host".into(), pushed);
                        cx.notify();
                    });
                    root.sync_remote_state(cx);
                }
            })
            .unwrap();
        cx.run_until_parked();
        if !push_before_result {
            workspace.read_with(&cx, |workspace, _| {
                assert_eq!(
                    workspace.members()[0].session.status,
                    SessionStatus::Running
                )
            });
            fake.set_overview(stopped);
            cx.run_until_parked();
        }
        workspace.read_with(&cx, |workspace, _| {
            assert_eq!(
                workspace.members()[0].session.status,
                SessionStatus::Stopped
            )
        });
        window
            .update(&mut cx, |_, window, cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.resume_open_mission(window, cx)
                })
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(fake.request_count("resumeMission"), 1);
        workspace.read_with(&cx, |workspace, _| {
            assert_eq!(
                workspace.members()[0].session.status,
                SessionStatus::Stopped
            )
        });
        fake.set_overview(overview());
        cx.run_until_parked();
        fake.queue_result(
            "stop",
            Err(runner_core::protocol::ClientError::msg(
                "Old target failure",
            )),
        );
        window
            .update(&mut cx, |root, window, cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.act_on_slot("member", SessionControlKind::Stop, window, cx)
                });
                root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(fake.request_count("stop"), 1);
        window
            .read_with(&cx, |root, _| {
                assert!(!root
                    .toasts
                    .active()
                    .is_some_and(|toast| toast.message.contains("Old target failure")));
            })
            .unwrap();
    }
}

#[test]
fn reconnect_refreshes_shared_feed_and_preserves_older_history_without_replaying_posts() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);
    let feed = workspace.read_with(&cx, |workspace, _| {
        workspace
            .presentation
            .remote_for_test()
            .unwrap()
            .feed
            .clone()
            .unwrap()
    });
    fake.queue_result("feed", Ok(serde_json::json!({"entries":[entry("older",serde_json::json!({"kind":"message","text":"Older"}))],"before":"old-cursor"})));
    feed.update(&mut cx, |feed, cx| feed.refresh(cx));
    cx.run_until_parked();
    let before = fake.request_count("follow");
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"disconnected","error":"closed"}),
    );
    cx.run_until_parked();
    fake.queue_result("feed", Ok(serde_json::json!({"entries":[entry("new",serde_json::json!({"kind":"message","text":"New"}))],"before":"new-cursor"})));
    fake.queue_result("feed", Ok(serde_json::json!({"entries":[entry("gap",serde_json::json!({"kind":"message","text":"While disconnected"})),entry("older",serde_json::json!({"kind":"message","text":"Older"}))],"before":"overlap-cursor"})));
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected"}),
    );
    cx.run_until_parked();
    feed.read_with(&cx, |feed, _| {
        assert_eq!(
            feed.entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["older", "gap", "new"]
        );
        assert_eq!(feed.before.as_deref(), Some("old-cursor"));
    });
    assert_eq!(
        remote_test::action_trace(&fake, "feed").last().unwrap()["before"],
        "new-cursor"
    );
    assert_eq!(fake.request_count("follow"), before + 1);
    assert_eq!(fake.request_count("post"), 0);
    assert_eq!(fake.request_count("answer"), 0);
    window
        .update(&mut cx, |root, window, cx| {
            root.return_to_this_computer(window, cx)
        })
        .unwrap();
    drop(feed);
    cx.run_until_parked();
    workspace.read_with(&cx, |workspace, _| {
        assert!(!workspace.active);
        assert!(workspace
            .presentation
            .remote_for_test()
            .unwrap()
            .feed
            .is_none());
    });
}

#[test]
fn absent_mission_capabilities_hide_controls_and_refuse_dispatch_at_the_boundary() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, store, fake) = setup();
    let workspace = workspace(window, &cx);
    let target = workspace.read_with(&cx, |workspace, _| workspace.client.target.clone());
    let access = crate::surfaces::front_page::RemoteAccess::new(target);
    access.set_features(vec!["feed".into(), "follow".into(), "unfollow".into()]);
    let client = store.read_with(&cx, |store, _| store.client.clone());
    workspace.update(&mut cx, |workspace, cx| {
        workspace.client = crate::surfaces::front_page::FrontPageClient::remote(client, access);
        cx.notify();
    });
    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.request_slot_action("member", SessionControlKind::Restart, window, cx);
                assert!(workspace.restart_confirm.is_none());
                workspace.open_stop_all_confirm(window, cx);
                assert!(!workspace.stop_all_confirm);
                workspace.resume_open_mission(window, cx);
                workspace.archive_open_mission(window, cx);
                workspace.add_terminal_drawer_shell(window, cx);
                workspace.answer_mission_question("q1".into(), "yes".into(), cx);
                workspace.post_mission_composer(
                    ComposerPost {
                        text: "Message".into(),
                        to: Default::default(),
                    },
                    window,
                    cx,
                );
            })
        })
        .unwrap();
    cx.run_until_parked();
    for kind in [
        "restart",
        "stopMission",
        "resumeMission",
        "archive",
        "startShell",
        "layout",
        "answer",
        "post",
    ] {
        assert_eq!(fake.request_count(kind), 0, "{kind}");
    }
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    assert!(visual
        .debug_bounds("MISSION_CARD_CONTROLS member")
        .is_none());
}

#[test]
fn stopped_host_missions_keep_the_feed_read_only_and_hide_slot_controls() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);
    let mut stopped = overview();
    stopped.missions[0].state = runner_core::companion::MissionState::Stopped;
    stopped.sessions.get_mut("member").unwrap().status.status =
        runner_core::companion::Status::Stopped;
    fake.set_overview(stopped);
    cx.run_until_parked();
    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.act_on_slot("member", SessionControlKind::Resume, window, cx)
            })
        })
        .unwrap();
    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.stop_open_mission(window, cx);
                workspace.resume_open_mission(window, cx);
                workspace.post_mission_composer(
                    ComposerPost {
                        text: "Stale composer".into(),
                        to: Default::default(),
                    },
                    window,
                    cx,
                );
            })
        })
        .unwrap();
    cx.run_until_parked();
    for kind in ["stopMission", "resumeMission", "post"] {
        assert_eq!(fake.request_count(kind), 0, "{kind}");
    }
    assert_eq!(fake.request_count("resume"), 0);
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    assert!(visual
        .debug_bounds("MISSION_CARD_CONTROLS member")
        .is_none());
    assert!(visual.debug_bounds("MISSION_FEED").is_some());
}

#[test]
fn pushed_roster_and_shell_order_preserve_client_tab_order_focus_and_drawer_presentation() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);
    let mut pushed = overview();
    pushed.missions[0]
        .members
        .push(runner_core::companion::Member {
            handle: "second".into(),
            session: "second-id".into(),
            lead: false,
        });
    let session = pushed.sessions["member"].clone();
    pushed.sessions.insert("second-id".into(), session.clone());
    for id in ["shell-a", "shell-b"] {
        let mut shell = session.clone();
        shell.kind = runner_core::companion::SessionKind::Shell;
        pushed.sessions.insert(id.into(), shell);
    }
    pushed.missions[0].shells = vec!["shell-a".into(), "shell-b".into()];
    fake.set_overview(pushed.clone());
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.close_mission_session_tab("member", window, cx);
            workspace.select_mission_session("member", window, cx);
            workspace.toggle_terminal_drawer(window, cx);
            workspace.activate_terminal_drawer_shell("shell-a", window, cx);
            workspace.layout.drawer.set_height(219.);
        })
    });
    visual.run_until_parked();
    workspace.read_with(&visual, |workspace, _| {
        assert_eq!(workspace.open_tabs, ["second-id", "member"])
    });
    pushed.missions[0].shells = vec!["shell-b".into(), "shell-a".into()];
    fake.set_overview(pushed);
    visual.run_until_parked();
    workspace.read_with(&visual, |workspace, _| {
        assert_eq!(workspace.open_tabs, ["second-id", "member"]);
        assert_eq!(workspace.layout.drawer.shells(), &["shell-b", "shell-a"]);
        assert_eq!(workspace.layout.drawer.active_shell(), Some("shell-a"));
        assert!(workspace.layout.drawer.open());
        assert_eq!(workspace.layout.drawer.height(), 219.);
    });
    assert_eq!(fake.request_count("layout"), 0);
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx)
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    visual.run_until_parked();
    workspace.read_with(&visual, |workspace, _| {
        assert_eq!(workspace.open_tabs, ["second-id", "member"])
    });
}

#[test]
fn deferred_remote_focus_does_not_steal_rename_focus_and_global_zoom_keeps_target_geometry() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, cx, window, store, _fake) = setup();
    let workspace = workspace(window, &cx);
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.select_mission_session("member", window, cx)
        })
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.focus_active_mission_terminal(window, cx);
            workspace.configure_mission_action_menu(cx);
            workspace.handle_mission_menu_action(1, window, cx);
        })
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        let workspace = workspace.read(cx);
        assert!(workspace
            .rename_modal
            .as_ref()
            .unwrap()
            .input
            .read(cx)
            .focus_handle()
            .is_focused(window));
    });
    let local_width = store.read_with(&visual, |store, _| store.settings.mission_rail_width);
    visual.update(|_, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.set_remote_sidebar_width(341., cx);
            workspace.set_rail_open(false, cx);
            workspace.update_app_settings(cx, false, |settings| {
                settings.mission_rail_width = 333.;
                true
            });
        })
    });
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.app_zoom = 1.2;
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    workspace.read_with(&visual, |workspace, cx| {
        assert_eq!(workspace.settings(cx).app_zoom, 1.2);
        assert_eq!(workspace.settings(cx).sidebar_width, 341.);
        assert_eq!(workspace.settings(cx).mission_rail_width, 333.);
        assert!(!workspace.rail_is_open(cx));
    });
    store.read_with(&visual, |store, _| {
        assert_eq!(store.settings.mission_rail_width, local_width)
    });
}

#[test]
fn pending_mission_rename_is_dismissed_on_connection_generation_change_without_replay() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, store, fake) = setup();
    let workspace = workspace(window, &cx);
    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.configure_mission_action_menu(cx);
                workspace.handle_mission_menu_action(1, window, cx);
                workspace
                    .rename_modal
                    .as_ref()
                    .unwrap()
                    .input
                    .update(cx, |input, cx| input.reset("Renamed host mission", cx));
                workspace.submit_mission_rename(window, cx);
            });
        })
        .unwrap();
    for _ in 0..1000 {
        if fake.request_count("rename") == 1 {
            break;
        }
        assert!(cx.executor().tick());
    }
    assert_eq!(fake.request_count("rename"), 1);
    let generation = workspace.read_with(&cx, |workspace, _| {
        assert!(workspace.rename_modal.as_ref().unwrap().submitting);
        workspace.generation
    });
    window
        .update(&mut cx, |root, _, cx| {
            let clients = store.read(cx).remote_clients.clone();
            clients.update(cx, |clients, cx| {
                clients.connections.insert(
                    "host".into(),
                    crate::surfaces::remote_client::model::Connection::Reconnecting,
                );
                clients.invalidate_capabilities("host");
                cx.notify();
            });
            root.sync_remote_state(cx);
        })
        .unwrap();
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected"}),
    );
    cx.run_until_parked();
    workspace.update(&mut cx, |workspace, cx| {
        assert!(workspace.generation > generation);
        assert!(workspace.rename_modal.is_none());
        assert!(workspace.render_mission_overlays(cx).is_empty());
    });
    window
        .read_with(&cx, |root, _| {
            assert!(root.toasts.active().is_none());
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, cx| assert!(workspace.read(cx).root_focus.is_focused(window)));
    assert_eq!(fake.request_count("rename"), 1);
}

#[test]
fn mission_dialogs_do_not_survive_navigation_or_host_removal() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for removed in [false, true] {
        for dialog in ["rename", "stop", "restart"] {
            let (_temp, mut cx, window, store, fake) = setup();
            let workspace = workspace(window, &cx);
            window
                .update(&mut cx, |_, window, cx| {
                    workspace.update(cx, |workspace, cx| {
                        match dialog {
                            "rename" => {
                                workspace.configure_mission_action_menu(cx);
                                workspace.handle_mission_menu_action(1, window, cx);
                            }
                            "stop" => workspace.open_stop_all_confirm(window, cx),
                            _ => workspace.request_slot_action(
                                "member",
                                SessionControlKind::Restart,
                                window,
                                cx,
                            ),
                        }
                        assert!(
                            workspace.rename_modal.is_some()
                                || workspace.stop_all_confirm
                                || workspace.restart_confirm.is_some()
                        );
                    });
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(&mut cx, |root, _, cx| {
                    if removed {
                        let mut pushed = overview();
                        pushed.missions.clear();
                        store
                            .read(cx)
                            .remote_clients
                            .clone()
                            .update(cx, |clients, cx| {
                                clients.overviews.insert("host".into(), pushed);
                                cx.notify();
                            });
                        root.sync_remote_state(cx);
                    } else {
                        root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx);
                    }
                })
                .unwrap();
            cx.run_until_parked();
            workspace.update(&mut cx, |workspace, cx| {
                assert!(!workspace.active);
                assert!(workspace.rename_modal.is_none());
                assert!(!workspace.stop_all_confirm);
                assert!(workspace.restart_confirm.is_none());
                assert!(workspace.render_mission_overlays(cx).is_empty());
            });
            window
                .update(&mut cx, |root, window, cx| {
                    assert!(root.launchers.any_search_focused(window, cx))
                })
                .unwrap();
            for kind in ["rename", "stopMission", "restart"] {
                assert_eq!(fake.request_count(kind), 0);
            }
        }
    }
}

#[test]
fn failed_feed_catch_up_retries_to_the_contiguous_boundary_despite_tail_appends() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for append_during_refresh in [true, false] {
        let (_temp, mut cx, window, _, fake) = setup();
        let workspace = workspace(window, &cx);
        let feed = workspace.read_with(&cx, |workspace, _| {
            workspace
                .presentation
                .remote_for_test()
                .unwrap()
                .feed
                .clone()
                .unwrap()
        });
        let message = |id: &str| entry(id, serde_json::json!({"kind":"message","text":id}));
        fake.queue_result(
            "feed",
            Ok(serde_json::json!({"entries":[message("a")],"before":null})),
        );
        feed.update(&mut cx, |feed, cx| feed.refresh(cx));
        cx.run_until_parked();
        fake.queue_result(
            "feed",
            Ok(serde_json::json!({"entries":[message("c")],"before":"failed-gap"})),
        );
        fake.queue_result(
            "feed",
            Err(runner_core::protocol::ClientError::msg(
                "Intermediate page failed",
            )),
        );
        feed.update(&mut cx, |feed, cx| feed.refresh(cx));
        if !append_during_refresh {
            cx.run_until_parked();
        }
        fake.emit("remote/feed", serde_json::json!({"computer":"host","feed":{"mission":"remote-mission","entries":[message("d")]}}));
        cx.run_until_parked();
        feed.read_with(&cx, |feed, _| {
            assert!(feed.error.is_some());
            assert_eq!(
                feed.entries
                    .iter()
                    .map(|entry| entry.id.as_str())
                    .collect::<Vec<_>>(),
                ["a", "d"]
            );
        });
        fake.queue_result(
            "feed",
            Ok(serde_json::json!({"entries":[message("d"),message("c")],"before":"retry-gap"})),
        );
        fake.queue_result(
            "feed",
            Ok(serde_json::json!({"entries":[message("b"),message("a")],"before":null})),
        );
        feed.update(&mut cx, |feed, cx| feed.retry(cx));
        cx.run_until_parked();
        feed.read_with(&cx, |feed, _| {
            assert!(feed.error.is_none());
            assert_eq!(
                feed.entries
                    .iter()
                    .map(|entry| entry.id.as_str())
                    .collect::<Vec<_>>(),
                ["a", "b", "c", "d"]
            );
            assert!(feed.before.is_none());
        });
        assert_eq!(
            remote_test::action_trace(&fake, "feed").last().unwrap()["before"],
            "retry-gap"
        );
        assert_eq!(fake.request_count("post"), 0);
        assert_eq!(fake.request_count("answer"), 0);
    }
}

#[test]
fn older_pagination_cannot_clear_a_failed_catch_up_and_recovers_after_the_gap_is_bridged() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for older_fails in [false, true] {
        let (_temp, mut cx, window, _, fake) = setup();
        let workspace = workspace(window, &cx);
        let feed = workspace.read_with(&cx, |workspace, _| {
            workspace
                .presentation
                .remote_for_test()
                .unwrap()
                .feed
                .clone()
                .unwrap()
        });
        let message = |id: &str| entry(id, serde_json::json!({"kind":"message","text":id}));
        fake.queue_result(
            "feed",
            Ok(serde_json::json!({"entries":[message("a")],"before":"old-cursor"})),
        );
        feed.update(&mut cx, |feed, cx| feed.refresh(cx));
        cx.run_until_parked();
        fake.queue_result(
            "feed",
            Ok(serde_json::json!({"entries":[message("c")],"before":"failed-gap"})),
        );
        fake.queue_result(
            "feed",
            Err(runner_core::protocol::ClientError::msg(
                "Catch-up page failed",
            )),
        );
        feed.update(&mut cx, |feed, cx| feed.refresh(cx));
        fake.emit("remote/feed", serde_json::json!({"computer":"host","feed":{"mission":"remote-mission","entries":[message("d")]}}));
        cx.run_until_parked();
        let requests = fake.request_count("feed");
        let error = feed.read_with(&cx, |feed, _| {
            assert!(!feed.can_load_older());
            feed.error.clone().unwrap()
        });
        feed.update(&mut cx, |feed, cx| feed.older(cx));
        cx.run_until_parked();
        assert_eq!(fake.request_count("feed"), requests);
        feed.read_with(&cx, |feed, _| {
            assert_eq!(feed.error.as_deref(), Some(error.as_str()));
            assert_eq!(feed.before.as_deref(), Some("old-cursor"));
        });
        fake.queue_result(
            "feed",
            Ok(serde_json::json!({"entries":[message("d"),message("c")],"before":"retry-gap"})),
        );
        fake.queue_result("feed", Ok(serde_json::json!({"entries":[message("b"),message("a")],"before":"overlap-cursor"})));
        fake.queue_result(
            "feed",
            if older_fails {
                Err(runner_core::protocol::ClientError::msg("Older page failed"))
            } else {
                Ok(serde_json::json!({"entries":[message("z")],"before":null}))
            },
        );
        feed.update(&mut cx, |feed, cx| feed.retry(cx));
        cx.run_until_parked();
        assert_eq!(fake.request_count("feed"), requests + 2);
        assert_eq!(
            remote_test::action_trace(&fake, "feed").last().unwrap()["before"],
            "retry-gap"
        );
        feed.read_with(&cx, |feed, _| {
            assert!(feed.error.is_none());
            assert!(feed.can_load_older());
            assert_eq!(feed.before.as_deref(), Some("old-cursor"));
            assert_eq!(
                feed.entries
                    .iter()
                    .map(|entry| entry.id.as_str())
                    .collect::<Vec<_>>(),
                ["a", "b", "c", "d"]
            );
        });
        feed.update(&mut cx, |feed, cx| feed.older(cx));
        cx.run_until_parked();
        assert_eq!(
            remote_test::action_trace(&fake, "feed").last().unwrap()["before"],
            "old-cursor"
        );
        if older_fails {
            feed.read_with(&cx, |feed, _| {
                assert!(feed.error.is_some());
                assert_eq!(feed.before.as_deref(), Some("old-cursor"));
            });
            fake.queue_result(
                "feed",
                Ok(serde_json::json!({"entries":[message("z")],"before":null})),
            );
            feed.update(&mut cx, |feed, cx| feed.retry(cx));
            cx.run_until_parked();
            assert_eq!(
                remote_test::action_trace(&fake, "feed").last().unwrap()["before"],
                "old-cursor"
            );
        }
        feed.read_with(&cx, |feed, _| {
            assert!(feed.error.is_none());
            assert!(!feed.can_load_older());
            assert!(feed.before.is_none());
            assert_eq!(
                feed.entries
                    .iter()
                    .map(|entry| entry.id.as_str())
                    .collect::<Vec<_>>(),
                ["z", "a", "b", "c", "d"]
            );
        });
        assert_eq!(fake.request_count("post"), 0);
        assert_eq!(fake.request_count("answer"), 0);
    }
}

#[test]
fn existing_mission_shells_have_no_exited_lifecycle_actions() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for features in [
        vec![],
        vec!["resume"],
        vec!["close"],
        vec!["resume", "close"],
    ] {
        let (_temp, mut cx, window, store, fake) = setup();
        let workspace = workspace(window, &cx);
        fake.set_features(&features);
        window
            .update(&mut cx, |root, _, cx| {
                store
                    .read(cx)
                    .remote_clients
                    .clone()
                    .update(cx, |clients, cx| {
                        clients.invalidate_capabilities("host");
                        cx.notify();
                    });
                root.sync_remote_state(cx);
            })
            .unwrap();
        cx.run_until_parked();
        let mut pushed = overview();
        let mut shell = pushed.sessions["member"].clone();
        shell.kind = runner_core::companion::SessionKind::Shell;
        shell.status.status = runner_core::companion::Status::Stopped;
        pushed.sessions.insert("shell".into(), shell);
        pushed.missions[0].shells = vec!["shell".into()];
        fake.set_overview(pushed);
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        let header = visual.debug_bounds("MISSION_HEADER_ROW").unwrap();
        visual.simulate_click(
            gpui::point(header.right() - px(20.), header.center().y),
            Default::default(),
        );
        visual.run_until_parked();
        workspace.read_with(&visual, |workspace, _| {
            assert!(workspace.layout.drawer.open())
        });
        assert!(visual.debug_bounds("SESSION_ENDED_ACTIONS").is_none());
        for action in ["resume", "close", "startShell", "layout"] {
            assert_eq!(fake.request_count(action), 0);
        }
    }
}

#[test]
fn remote_mission_panes_use_the_host_palette() {
    let (_temp, cx, window, _, fake) = setup();
    let mut data = overview();
    data.terminal_palette = Some(
        runner_terminal::terminal::palette_to_wire(runner_terminal::palette::ROSE_PINE_DAWN).into(),
    );
    fake.set_overview(data);
    cx.run_until_parked();
    let palette =
        workspace(window, &cx).read_with(&cx, |workspace, cx| workspace.terminal_style(cx).palette);
    assert_eq!(palette, runner_terminal::palette::ROSE_PINE_DAWN);
}

#[test]
fn the_remote_header_reads_and_toggles_a_linked_missions_group_pin() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, _store, fake) = setup();
    let mut data = overview();
    data.tabs[0].panes = runner_core::companion::Pane::Leaf {
        session: Some("chat".into()),
    };
    data.tabs[0].pinned = true;
    data.missions[0].linked_chat = Some(runner_core::companion::LinkedChat {
        session_id: "chat".into(),
        title: "Chat".into(),
        archived: false,
        reports: true,
    });
    let chat = data.sessions["member"].clone();
    data.sessions.insert("chat".into(), chat);
    fake.set_overview(data.clone());
    cx.run_until_parked();
    let workspace = workspace(window, &cx);
    let pinned = |cx: &mut TestAppContext| {
        workspace.read_with(cx, |workspace, cx| {
            workspace.mission_pinned(&workspace.mission_view().unwrap(), cx)
        })
    };
    assert!(pinned(&mut cx), "the group's tab is pinned");

    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.toggle_pin_for_test(window, cx)
            })
        })
        .unwrap();
    for _ in 0..1000 {
        if fake.request_count("pin") == 1 {
            break;
        }
        assert!(cx.executor().tick());
    }
    let pins = remote_test::action_trace(&fake, "pin");
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0]["pinned"], false, "the header offers Unpin");

    data.tabs[0].pinned = false;
    fake.set_overview(data);
    cx.run_until_parked();
    assert!(!pinned(&mut cx), "the header follows the host's group pin");
}

#[test]
fn clicking_the_remote_linked_chat_opens_its_tab() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, cx, window, _store, fake) = setup();
    let mut data = overview();
    data.tabs[0].panes = runner_core::companion::Pane::Leaf {
        session: Some("chat".into()),
    };
    data.missions[0].linked_chat = Some(runner_core::companion::LinkedChat {
        session_id: "chat".into(),
        title: "Chat".into(),
        archived: false,
        reports: true,
    });
    let chat = data.sessions["member"].clone();
    data.sessions.insert("chat".into(), chat);
    fake.set_overview(data);
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    let chip = visual
        .debug_bounds("MISSION_LINKED_CHAT")
        .expect("the header shows the linked chat");
    visual.simulate_click(chip.center(), Default::default());
    visual.run_until_parked();

    window
        .read_with(&visual, |root, _| {
            assert!(
                root.remote_client.active_item() == Some(&RemoteItem::Tab("remote-tab".into())),
                "the linked chat's tab is selected"
            );
        })
        .unwrap();
}

#[test]
fn remote_zero_role_mission_does_not_flash_no_roles_or_no_events_before_feed_loads() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for capable in [true, false] {
        for with_events in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
            remote_test::enable_missions(&fake);
            if !capable {
                fake.without_features(&["addMissionRole"]);
            }
            let mut data = overview();
            data.missions[0].members.clear();
            data.missions[0].asks.clear();
            data.sessions.clear();
            fake.set_overview(data.clone());
            let window =
                remote_test::add_window(&mut cx, &store, temp.path(), "remote-empty-roles");
            window
                .update(&mut cx, |root, window, cx| {
                    remote_test::choose_host(root, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            if with_events {
                fake.queue_result(
                    "feed",
                    Ok(serde_json::json!({
                        "entries": [entry("e1", serde_json::json!({"kind":"message","text":"Mission started"}))],
                        "before": null
                    })),
                );
            }
            window
                .update(&mut cx, |root, _, cx| {
                    root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
                })
                .unwrap();
            let workspace = workspace(window, &cx);
            let feed = workspace.read_with(&cx, |workspace, _| {
                assert!(!workspace.loading);
                assert_eq!(workspace.feed_item_count(), 1);
                assert_eq!(workspace.feed_empty_panel_min_height.get(), px(0.));
                workspace
                    .presentation
                    .remote_for_test()
                    .unwrap()
                    .feed
                    .clone()
                    .unwrap()
            });
            feed.read_with(&cx, |feed, _| {
                assert!(feed.loading);
                assert!(!feed.history_loaded);
            });
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.update(|window, _| window.refresh());
            feed.read_with(&visual, |feed, _| {
                assert!(feed.loading);
                assert!(!feed.history_loaded);
            });
            assert!(visual.debug_bounds("MISSION_FEED").is_some());
            assert!(visual.debug_bounds("MISSION_NO_ROLES").is_none());
            assert!(visual.debug_bounds("MISSION_NO_EVENTS").is_none());
            assert!(visual.debug_bounds("MISSION_RAIL_NO_ROLES").is_some());
            assert_eq!(
                visual.debug_bounds("MISSION_RAIL_ADD_ROLE").is_some(),
                capable
            );
            workspace.read_with(&visual, |workspace, _| {
                assert_eq!(workspace.feed_item_count(), 1);
                assert_eq!(workspace.feed_empty_panel_min_height.get(), px(0.));
            });

            visual.run_until_parked();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
            feed.read_with(&visual, |feed, _| {
                assert!(!feed.loading);
                assert!(feed.history_loaded);
            });
            assert_eq!(visual.debug_bounds("MISSION_NO_ROLES").is_some(), capable);
            assert!(visual.debug_bounds("MISSION_RAIL_NO_ROLES").is_some());
            assert_eq!(
                visual.debug_bounds("MISSION_RAIL_ADD_ROLE").is_some(),
                capable
            );
            let initial_no_roles_bounds = visual.debug_bounds("MISSION_NO_ROLES");
            let initial_min_height = workspace.read_with(&visual, |workspace, _| {
                assert_eq!(workspace.feed_item_count(), if capable { 2 } else { 1 });
                if !capable {
                    assert_eq!(workspace.feed_empty_panel_min_height.get(), px(0.));
                }
                workspace.feed_empty_panel_min_height.get()
            });
            let initial_no_events_bounds = if with_events {
                assert!(visual.debug_bounds("MISSION_NO_EVENTS").is_none());
                assert!(visual.debug_bounds("MISSION_MESSAGE_GROUP e1").is_some());
                None
            } else {
                let bounds = visual.debug_bounds("MISSION_NO_EVENTS");
                assert!(bounds.is_some());
                bounds
            };

            for _ in 0..3 {
                fake.set_overview(data.clone());
                visual.run_until_parked();
                visual.update(|window, _| window.refresh());
                assert_eq!(
                    visual.debug_bounds("MISSION_NO_ROLES"),
                    initial_no_roles_bounds
                );
                assert!(visual.debug_bounds("MISSION_RAIL_NO_ROLES").is_some());
                assert_eq!(
                    visual.debug_bounds("MISSION_RAIL_ADD_ROLE").is_some(),
                    capable
                );
                workspace.read_with(&visual, |workspace, _| {
                    assert_eq!(
                        workspace.feed_empty_panel_min_height.get(),
                        initial_min_height
                    );
                });
                if with_events {
                    assert!(visual.debug_bounds("MISSION_NO_EVENTS").is_none());
                    assert!(visual.debug_bounds("MISSION_MESSAGE_GROUP e1").is_some());
                } else {
                    assert_eq!(
                        visual.debug_bounds("MISSION_NO_EVENTS"),
                        initial_no_events_bounds
                    );
                }
            }
        }
    }
}

#[test]
fn remote_zero_role_mission_hides_no_events_when_initial_feed_load_fails() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
    remote_test::enable_missions(&fake);
    let mut data = overview();
    data.missions[0].members.clear();
    data.missions[0].asks.clear();
    data.sessions.clear();
    fake.set_overview(data);
    let window = remote_test::add_window(&mut cx, &store, temp.path(), "remote-feed-error");
    window
        .update(&mut cx, |root, window, cx| {
            remote_test::choose_host(root, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    fake.queue_result(
        "feed",
        Err(runner_core::protocol::ClientError::msg("Feed unavailable")),
    );
    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();
    let workspace = workspace(window, &visual);
    workspace.read_with(&visual, |workspace, cx| {
        let feed = workspace
            .presentation
            .remote_for_test()
            .unwrap()
            .feed
            .as_ref()
            .unwrap()
            .read(cx);
        assert!(!feed.loading);
        assert!(!feed.history_loaded);
        assert!(feed.error.is_some());
    });
    assert!(visual.debug_bounds("MISSION_FEED").is_some());
    assert!(visual.debug_bounds("MISSION_NO_ROLES").is_none());
    assert!(visual.debug_bounds("MISSION_NO_EVENTS").is_none());
}

fn push_member(
    data: &mut Overview,
    mission_idx: usize,
    handle: &str,
    session_id: &str,
    status: runner_core::companion::Status,
) {
    data.missions[mission_idx]
        .members
        .push(runner_core::companion::Member {
            handle: handle.into(),
            session: session_id.into(),
            lead: false,
        });
    let mut session = data.sessions["member"].clone();
    session.status.status = status;
    data.sessions.insert(session_id.into(), session);
}

#[test]
fn member_added_while_viewing_another_tab_or_mission_gets_a_tab_on_return() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);
    let mut data = overview();
    let mut second_mission = data.missions[0].clone();
    second_mission.id = "second-mission".into();
    second_mission.title = "Second mission".into();
    second_mission.members = vec![runner_core::companion::Member {
        handle: "lead".into(),
        session: "other-member".into(),
        lead: true,
    }];
    second_mission.asks.clear();
    data.missions.push(second_mission);
    data.sessions
        .insert("other-member".into(), data.sessions["member"].clone());
    fake.set_overview(data.clone());
    cx.run_until_parked();

    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();

    push_member(
        &mut data,
        0,
        "extra-writer",
        "extra",
        runner_core::companion::Status::Working,
    );
    fake.set_overview(data.clone());
    cx.run_until_parked();

    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    workspace.read_with(&visual, |workspace, _| {
        assert_eq!(workspace.open_tabs, ["member", "extra"]);
        let members: Vec<String> = workspace
            .members()
            .into_iter()
            .map(|member| member.handle)
            .collect();
        assert_eq!(members, ["coder", "extra-writer"]);
        let roster: Vec<String> = workspace
            .mission_composer_roster()
            .into_iter()
            .map(|entry| entry.handle)
            .collect();
        assert_eq!(roster, ["coder", "extra-writer"]);
    });
    for selector in [
        "MISSION_TAB member",
        "MISSION_TAB extra",
        "MISSION_CARD member",
        "MISSION_CARD extra",
    ] {
        assert!(visual.debug_bounds(selector).is_some(), "{selector}");
    }

    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("second-mission".into()), cx)
        })
        .unwrap();
    visual.run_until_parked();

    push_member(
        &mut data,
        0,
        "third",
        "third-id",
        runner_core::companion::Status::Working,
    );
    fake.set_overview(data);
    visual.run_until_parked();

    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    visual.run_until_parked();

    workspace.read_with(&visual, |workspace, _| {
        assert_eq!(workspace.open_tabs, ["member", "extra", "third-id"]);
        let roster: Vec<String> = workspace
            .mission_composer_roster()
            .into_iter()
            .map(|entry| entry.handle)
            .collect();
        assert_eq!(roster, ["coder", "extra-writer", "third"]);
    });
    for selector in ["MISSION_TAB third-id", "MISSION_CARD third-id"] {
        assert!(visual.debug_bounds(selector).is_some(), "{selector}");
    }
}

#[test]
fn member_added_while_mission_is_stopped_gets_tab_when_reopened() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);

    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();

    let mut stopped = overview();
    stopped.missions[0].state = runner_core::companion::MissionState::Stopped;
    stopped.sessions.get_mut("member").unwrap().status.status =
        runner_core::companion::Status::Stopped;
    push_member(
        &mut stopped,
        0,
        "extra-writer",
        "extra",
        runner_core::companion::Status::Stopped,
    );
    fake.set_overview(stopped);
    cx.run_until_parked();

    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    workspace.read_with(&visual, |workspace, _| {
        assert_eq!(workspace.open_tabs, ["member", "extra"]);
        let roster: Vec<String> = workspace
            .mission_composer_roster()
            .into_iter()
            .map(|entry| entry.handle)
            .collect();
        assert_eq!(roster, ["coder", "extra-writer"]);
    });
    for selector in [
        "MISSION_TAB member",
        "MISSION_TAB extra",
        "MISSION_CARD member",
        "MISSION_CARD extra",
    ] {
        assert!(visual.debug_bounds(selector).is_some(), "{selector}");
    }
}

#[test]
fn closed_tab_stays_closed_while_added_member_gets_tab_and_presentation_holds() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);
    let mut pushed = overview();
    push_member(
        &mut pushed,
        0,
        "second",
        "second-id",
        runner_core::companion::Status::Working,
    );
    let mut shell = pushed.sessions["member"].clone();
    shell.kind = runner_core::companion::SessionKind::Shell;
    for id in ["shell-a", "shell-b"] {
        pushed.sessions.insert(id.into(), shell.clone());
    }
    pushed.missions[0].shells = vec!["shell-a".into(), "shell-b".into()];
    fake.set_overview(pushed.clone());
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.select_mission_session("second-id", window, cx);
            workspace.close_mission_session_tab("member", window, cx);
            workspace.toggle_terminal_drawer(window, cx);
            workspace.activate_terminal_drawer_shell("shell-a", window, cx);
            workspace.layout.drawer.set_height(219.);
        })
    });
    visual.run_until_parked();

    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx)
        })
        .unwrap();
    visual.run_until_parked();

    push_member(
        &mut pushed,
        0,
        "extra-writer",
        "extra",
        runner_core::companion::Status::Working,
    );
    fake.set_overview(pushed.clone());
    visual.run_until_parked();

    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    visual.run_until_parked();

    workspace.read_with(&visual, |workspace, _| {
        assert_eq!(workspace.open_tabs, ["second-id", "extra"]);
        assert_eq!(
            workspace.active_tab,
            MissionTab::Session("second-id".into())
        );
        assert_eq!(
            workspace.presentation.selected_handle().map(String::as_str),
            Some("second")
        );
        assert!(workspace.layout.drawer.open());
        assert_eq!(workspace.layout.drawer.active_shell(), Some("shell-a"));
        assert_eq!(workspace.layout.drawer.height(), 219.);
        let roster: Vec<String> = workspace
            .mission_composer_roster()
            .into_iter()
            .map(|entry| entry.handle)
            .collect();
        assert_eq!(roster, ["coder", "second", "extra-writer"]);
    });
    assert!(visual.debug_bounds("MISSION_TAB member").is_none());
    for selector in [
        "MISSION_TAB second-id",
        "MISSION_TAB extra",
        "MISSION_CARD member",
        "MISSION_CARD second-id",
        "MISSION_CARD extra",
    ] {
        assert!(visual.debug_bounds(selector).is_some(), "{selector}");
    }

    pushed.missions[0].state = runner_core::companion::MissionState::Stopped;
    for member in &mut pushed.missions[0].members {
        pushed
            .sessions
            .get_mut(&member.session)
            .unwrap()
            .status
            .status = runner_core::companion::Status::Stopped;
    }
    fake.set_overview(pushed.clone());
    visual.run_until_parked();

    pushed.missions[0].state = runner_core::companion::MissionState::Running;
    for (member, next_id) in pushed.missions[0].members.iter_mut().zip([
        "coder-resumed",
        "second-resumed",
        "extra-resumed",
    ]) {
        let mut session = pushed.sessions.remove(&member.session).unwrap();
        session.status.status = runner_core::companion::Status::Working;
        member.session = next_id.into();
        pushed.sessions.insert(next_id.into(), session);
    }
    fake.set_overview(pushed);
    visual.run_until_parked();

    workspace.read_with(&visual, |workspace, _| {
        assert_eq!(workspace.open_tabs, ["second-resumed", "extra-resumed"]);
        assert_eq!(
            workspace.active_tab,
            MissionTab::Session("second-resumed".into())
        );
        assert_eq!(
            workspace.presentation.selected_handle().map(String::as_str),
            Some("second")
        );
        assert!(workspace.layout.drawer.open());
        assert_eq!(workspace.layout.drawer.active_shell(), Some("shell-a"));
        assert_eq!(workspace.layout.drawer.height(), 219.);
    });
}

#[test]
fn member_removed_while_away_loses_tab_and_active_tab_falls_back() {
    let (_temp, mut cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);
    let mut data = overview();
    push_member(
        &mut data,
        0,
        "second",
        "second-id",
        runner_core::companion::Status::Working,
    );
    push_member(
        &mut data,
        0,
        "third",
        "third-id",
        runner_core::companion::Status::Working,
    );
    fake.set_overview(data.clone());
    cx.run_until_parked();

    window
        .update(&mut cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.select_mission_session("second-id", window, cx);
                workspace.close_mission_session_tab("third-id", window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();

    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();

    data.missions[0]
        .members
        .retain(|member| member.handle != "second");
    data.sessions.remove("second-id");
    fake.set_overview(data.clone());
    cx.run_until_parked();

    push_member(
        &mut data,
        0,
        "extra-writer",
        "extra",
        runner_core::companion::Status::Working,
    );
    fake.set_overview(data);
    cx.run_until_parked();

    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();

    workspace.read_with(&cx, |workspace, _| {
        assert_eq!(workspace.open_tabs, ["member", "extra"]);
        assert_eq!(workspace.active_tab, MissionTab::Feed);
        assert_eq!(workspace.presentation.selected_handle(), None);
    });
}

#[test]
fn saved_presentation_survives_same_host_reconnect_and_receives_added_members() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, cx, window, store, fake) = setup();
    let workspace = workspace(window, &cx);
    let mut pushed = overview();
    push_member(
        &mut pushed,
        0,
        "second",
        "second-id",
        runner_core::companion::Status::Working,
    );
    let mut shell = pushed.sessions["member"].clone();
    shell.kind = runner_core::companion::SessionKind::Shell;
    pushed.sessions.insert("shell-a".into(), shell);
    pushed.missions[0].shells = vec!["shell-a".into()];
    fake.set_overview(pushed.clone());
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.select_mission_session("second-id", window, cx);
            workspace.close_mission_session_tab("member", window, cx);
            workspace.toggle_terminal_drawer(window, cx);
            workspace.activate_terminal_drawer_shell("shell-a", window, cx);
            workspace.layout.drawer.set_height(219.);
            workspace
                .rail_surfaces
                .select(crate::surfaces::side_panel::PanelViewId::Files);
        })
    });
    visual.run_until_parked();

    let (target_before, generation_before, rail_before) = workspace.read_with(&visual, |w, _| {
        (
            w.client.target.clone(),
            w.generation,
            w.rail_surfaces.selection,
        )
    });

    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx)
        })
        .unwrap();
    visual.run_until_parked();

    window
        .update(&mut visual, |root, _, cx| {
            let clients = store.read(cx).remote_clients.clone();
            clients.update(cx, |clients, cx| {
                clients.connections.insert(
                    "host".into(),
                    crate::surfaces::remote_client::model::Connection::Reconnecting,
                );
                clients.invalidate_capabilities("host");
                cx.notify();
            });
            root.sync_remote_state(cx);
        })
        .unwrap();
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected"}),
    );
    visual.run_until_parked();

    push_member(
        &mut pushed,
        0,
        "extra-writer",
        "extra",
        runner_core::companion::Status::Working,
    );
    fake.set_overview(pushed);
    visual.run_until_parked();

    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    visual.run_until_parked();

    workspace.read_with(&visual, |workspace, _| {
        assert_ne!(workspace.client.target, target_before);
        assert!(workspace.generation > generation_before);
        assert_eq!(workspace.open_tabs, ["second-id", "extra"]);
        assert_eq!(
            workspace.active_tab,
            MissionTab::Session("second-id".into())
        );
        assert_eq!(
            workspace.presentation.selected_handle().map(String::as_str),
            Some("second")
        );
        assert!(workspace.layout.drawer.open());
        assert_eq!(workspace.layout.drawer.active_shell(), Some("shell-a"));
        assert_eq!(workspace.layout.drawer.height(), 219.);
        assert_eq!(workspace.rail_surfaces.selection, rail_before);
    });
}

#[test]
fn remote_mission_rail_branch_row_tracks_online_checkout_and_hides_offline() {
    use runner_core::companion::{Checkout, CheckoutKind};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, cx, window, _store, fake) = setup();
    let workspace = workspace(window, &cx);
    let mut pushed = overview();
    pushed.missions[0].cwd = Some(r"C:\remote-host\repo\.worktrees\feat-rail".into());
    pushed.missions[0].checkout = Some(Checkout::Git {
        top: r"C:\remote-host\repo\.worktrees\feat-rail".into(),
        main_checkout: r"C:\remote-host\repo".into(),
        kind: CheckoutKind::Linked,
        managed: true,
        branch: Some("feat/rail".into()),
        commit: Some("abc1234".into()),
        missing: false,
        missing_branch: None,
        candidate_branches: Vec::new(),
        auto_base: Some("origin/main".into()),
    });
    fake.set_overview(pushed.clone());
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_mission_info_popover(window, cx);
            cx.notify();
        });
    });
    visual.run_until_parked();

    assert!(
        visual.debug_bounds("MISSION_META_BRANCH").is_some(),
        "remote linked worktree mission should show Info branch row while online"
    );

    // Dropping remote connection must hide the Info branch row instead of showing stale branch info.
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "reconnecting"}),
    );
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("MISSION_META_BRANCH").is_none(),
        "offline remote mission must hide Info branch row"
    );

    // Reconnecting restores it.
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "connected"}),
    );
    fake.emit(
        "remote/overview",
        serde_json::json!({"computer": "host", "overview": pushed}),
    );
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("MISSION_META_BRANCH").is_some(),
        "reconnected remote mission should restore Info branch row"
    );
}

fn wait_remote_mission(
    visual: &mut VisualTestContext,
    what: &str,
    mut ready: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        visual.run_until_parked();
        if ready(visual) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::yield_now();
    }
}

fn overview_with_shells(shells: &[&str]) -> Overview {
    let mut data = overview();
    for &id in shells {
        let mut shell = data.sessions["member"].clone();
        shell.kind = runner_core::companion::SessionKind::Shell;
        shell.runtime = None;
        shell.title = id.into();
        data.sessions.insert(id.into(), shell);
    }
    data.missions[0].shells = shells.iter().map(|id| (*id).to_owned()).collect();
    data
}

#[test]
fn remote_mission_drawer_cmd_w_closes_shells_and_restores_focus() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for on_session_tab in [false, true] {
        for push_before_result in [false, true] {
            let (_temp, cx, window, _store, fake) = setup();
            let workspace = workspace(window, &cx);
            fake.set_overview(overview_with_shells(&["shell-1", "shell-2", "shell-3"]));
            cx.run_until_parked();

            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.simulate_resize(gpui::size(px(1600.), px(900.)));

            // Focus non-final middle shell shell-2 so closing it must select predecessor shell-1
            // (matching TerminalDrawer::remove) rather than jumping to shell-3.
            let focus_root = window
                .update(&mut visual, |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        if on_session_tab {
                            ws.select_mission_session("member", window, cx);
                        } else {
                            ws.select_mission_feed(window, cx);
                        }
                        ws.layout.drawer.set_open(true);
                        ws.activate_terminal_drawer_shell("shell-2", window, cx);
                        ws.root_focus.clone()
                    })
                })
                .unwrap();

            wait_remote_mission(
                &mut visual,
                "shell-2 attached and focused before first Cmd+W",
                |v| {
                    let shell_focused = window
                        .read_with(v, |root, cx| {
                            root.remote_client
                                .remote_terminal_interactive("shell-2", cx)
                                .then(|| root.remote_client.remote_terminal_focus("shell-2"))
                                .flatten()
                        })
                        .unwrap()
                        .is_some_and(|focus| v.update(|w, _| focus.is_focused(w)));
                    let member_ready = !on_session_tab
                        || window
                            .read_with(v, |root, cx| {
                                root.remote_client.remote_terminal_interactive("member", cx)
                            })
                            .unwrap();
                    let drawer_flags = v.update(|w, cx| {
                        workspace.read_with(cx, |ws, cx| {
                            ws.drawer_focused(w, cx) && ws.drawer_was_focused
                        })
                    });
                    shell_focused && member_ready && drawer_flags
                },
            );

            // First Cmd+W closes non-final active shell-2 -> moves focus to predecessor shell-1.
            let after_first = overview_with_shells(&["shell-1", "shell-3"]);
            if push_before_result {
                window
                    .update(&mut visual, |root, window, cx| {
                        crate::surfaces::windowing::close_tab(root, window, cx);
                        let clients = root.app_store.read(cx).remote_clients.clone();
                        clients.update(cx, |clients, cx| {
                            clients.overviews.insert("host".into(), after_first.clone());
                            cx.notify();
                        });
                        root.sync_remote_state(cx);
                    })
                    .unwrap();
            } else {
                window
                    .update(&mut visual, crate::surfaces::windowing::close_tab)
                    .unwrap();
                wait_remote_mission(
                    &mut visual,
                    "first close RPC reply applied on UI with drawer_expected set",
                    |v| {
                        fake.request_count("close") == 1
                            && workspace.read_with(v, |ws, _| {
                                ws.presentation
                                    .remote_for_test()
                                    .unwrap()
                                    .drawer_expected
                                    .is_some()
                            })
                    },
                );
                workspace.read_with(&visual, |ws, _| {
                    assert_eq!(
                        ws.layout.drawer.shells(),
                        &["shell-1", "shell-2", "shell-3"]
                    );
                });
                // A second Cmd+W before the host overview arrives must not fire a duplicate close.
                window
                    .update(&mut visual, crate::surfaces::windowing::close_tab)
                    .unwrap();
                visual.run_until_parked();
                assert_eq!(fake.request_count("close"), 1);
                fake.set_overview(after_first);
            }

            wait_remote_mission(
                &mut visual,
                "shell-2 closed and predecessor shell-1 attached and focused",
                |v| {
                    let close_sent = fake.request_count("close") == 1;
                    let drawer_ok = workspace.read_with(v, |ws, _| {
                        ws.layout.drawer.open()
                            && ws.layout.drawer.shells() == ["shell-1", "shell-3"]
                            && ws.layout.drawer.active_shell() == Some("shell-1")
                            && ws.drawer_was_focused
                            && ws
                                .presentation
                                .remote_for_test()
                                .unwrap()
                                .drawer_expected
                                .is_none()
                    });
                    let shell_1_focused = window
                        .read_with(v, |root, cx| {
                            root.remote_client
                                .remote_terminal_interactive("shell-1", cx)
                                .then(|| root.remote_client.remote_terminal_focus("shell-1"))
                                .flatten()
                        })
                        .unwrap()
                        .is_some_and(|focus| v.update(|w, _| focus.is_focused(w)));
                    close_sent && drawer_ok && shell_1_focused
                },
            );
            assert_eq!(
                remote_test::action_trace(&fake, "close")[0]["session"],
                "shell-2"
            );

            fake.input.lock().unwrap().clear();
            visual.simulate_keystrokes("x");
            visual.run_until_parked();
            assert_eq!(
                fake.input.lock().unwrap().as_slice(),
                &[("remote:host:shell-1".into(), b"x".to_vec())]
            );

            // Second Cmd+W closes index-0 shell-1 -> moves focus to remaining shell-3.
            let after_second = overview_with_shells(&["shell-3"]);
            if push_before_result {
                window
                    .update(&mut visual, |root, window, cx| {
                        crate::surfaces::windowing::close_tab(root, window, cx);
                        let clients = root.app_store.read(cx).remote_clients.clone();
                        clients.update(cx, |clients, cx| {
                            clients
                                .overviews
                                .insert("host".into(), after_second.clone());
                            cx.notify();
                        });
                        root.sync_remote_state(cx);
                    })
                    .unwrap();
            } else {
                window
                    .update(&mut visual, crate::surfaces::windowing::close_tab)
                    .unwrap();
                wait_remote_mission(
                    &mut visual,
                    "second close RPC reply applied on UI with drawer_expected set",
                    |v| {
                        fake.request_count("close") == 2
                            && workspace.read_with(v, |ws, _| {
                                ws.presentation
                                    .remote_for_test()
                                    .unwrap()
                                    .drawer_expected
                                    .is_some()
                            })
                    },
                );
                fake.set_overview(after_second);
            }

            wait_remote_mission(
                &mut visual,
                "shell-1 closed and shell-3 attached and focused",
                |v| {
                    let close_sent = fake.request_count("close") == 2;
                    let drawer_ok = workspace.read_with(v, |ws, _| {
                        ws.layout.drawer.open()
                            && ws.layout.drawer.shells() == ["shell-3"]
                            && ws.layout.drawer.active_shell() == Some("shell-3")
                            && ws.drawer_was_focused
                            && ws
                                .presentation
                                .remote_for_test()
                                .unwrap()
                                .drawer_expected
                                .is_none()
                    });
                    let shell_3_focused = window
                        .read_with(v, |root, cx| {
                            root.remote_client
                                .remote_terminal_interactive("shell-3", cx)
                                .then(|| root.remote_client.remote_terminal_focus("shell-3"))
                                .flatten()
                        })
                        .unwrap()
                        .is_some_and(|focus| v.update(|w, _| focus.is_focused(w)));
                    close_sent && drawer_ok && shell_3_focused
                },
            );
            assert_eq!(
                remote_test::action_trace(&fake, "close")[1]["session"],
                "shell-1"
            );

            fake.input.lock().unwrap().clear();
            visual.simulate_keystrokes("y");
            visual.run_until_parked();
            assert_eq!(
                fake.input.lock().unwrap().as_slice(),
                &[("remote:host:shell-3".into(), b"y".to_vec())]
            );

            // Third Cmd+W closes last shell-3, hides drawer, clears drawer_was_focused, and
            // returns focus to the remote mission (member terminal or Feed root_focus).
            let after_third = overview_with_shells(&[]);
            if push_before_result {
                window
                    .update(&mut visual, |root, window, cx| {
                        crate::surfaces::windowing::close_tab(root, window, cx);
                        let clients = root.app_store.read(cx).remote_clients.clone();
                        clients.update(cx, |clients, cx| {
                            clients.overviews.insert("host".into(), after_third.clone());
                            cx.notify();
                        });
                        root.sync_remote_state(cx);
                    })
                    .unwrap();
            } else {
                window
                    .update(&mut visual, crate::surfaces::windowing::close_tab)
                    .unwrap();
                wait_remote_mission(
                    &mut visual,
                    "third close RPC reply applied on UI with drawer_expected set",
                    |v| {
                        fake.request_count("close") == 3
                            && workspace.read_with(v, |ws, _| {
                                ws.presentation
                                    .remote_for_test()
                                    .unwrap()
                                    .drawer_expected
                                    .is_some()
                            })
                    },
                );
                fake.set_overview(after_third);
            }

            wait_remote_mission(
                &mut visual,
                "last shell closed, drawer hidden, focus restored to remote mission",
                |v| {
                    let close_sent = fake.request_count("close") == 3;
                    let drawer_ok = workspace.read_with(v, |ws, _| {
                        !ws.layout.drawer.open()
                            && ws.layout.drawer.shells().is_empty()
                            && !ws.drawer_was_focused
                            && ws
                                .presentation
                                .remote_for_test()
                                .unwrap()
                                .drawer_expected
                                .is_none()
                    });
                    let focus_ok = if on_session_tab {
                        window
                            .read_with(v, |root, _| {
                                root.remote_client.remote_terminal_focus("member")
                            })
                            .unwrap()
                            .is_some_and(|focus| v.update(|w, _| focus.is_focused(w)))
                    } else {
                        v.update(|w, _| focus_root.is_focused(w))
                    };
                    close_sent && drawer_ok && focus_ok
                },
            );
            assert_eq!(
                remote_test::action_trace(&fake, "close")[2]["session"],
                "shell-3"
            );

            if on_session_tab {
                fake.input.lock().unwrap().clear();
                visual.simulate_keystrokes("m");
                visual.run_until_parked();
                assert_eq!(
                    fake.input.lock().unwrap().as_slice(),
                    &[("remote:host:member".into(), b"m".to_vec())]
                );
            }

            window
                .update(&mut visual, |_, window, _| window.remove_window())
                .unwrap();
        }
    }
}

#[test]
fn remote_mission_drawer_cmd_w_respects_close_capability_empty_fallback_and_non_regressions() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();

    // 1. Host without "close" capability: Cmd+W in focused drawer shell sends no RPC and leaves
    //    the drawer open with its shell intact.
    {
        let (_temp, mut cx, window, store, fake) = setup();
        let workspace = workspace(window, &cx);
        fake.without_features(&["close"]);
        window
            .update(&mut cx, |root, _, cx| {
                store
                    .read(cx)
                    .remote_clients
                    .clone()
                    .update(cx, |clients, cx| {
                        clients.invalidate_capabilities("host");
                        cx.notify();
                    });
                root.sync_remote_state(cx);
            })
            .unwrap();
        fake.set_overview(overview_with_shells(&["shell-1"]));
        cx.run_until_parked();

        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(1600.), px(900.)));
        window
            .update(&mut visual, |_, window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.layout.drawer.set_open(true);
                    ws.activate_terminal_drawer_shell("shell-1", window, cx);
                })
            })
            .unwrap();
        wait_remote_mission(
            &mut visual,
            "shell-1 focused without close capability",
            |v| {
                window
                    .read_with(v, |root, _| {
                        root.remote_client.remote_terminal_focus("shell-1")
                    })
                    .unwrap()
                    .is_some_and(|focus| v.update(|w, _| focus.is_focused(w)))
            },
        );

        window
            .update(&mut visual, crate::surfaces::windowing::close_tab)
            .unwrap();
        visual.run_until_parked();
        assert_eq!(fake.request_count("close"), 0);
        workspace.read_with(&visual, |ws, _| {
            assert!(ws.layout.drawer.open());
            assert_eq!(ws.layout.drawer.shells(), &["shell-1"]);
            assert!(ws
                .presentation
                .remote_for_test()
                .unwrap()
                .drawer_expected
                .is_none());
        });
        window
            .update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
    }

    // 2. Empty open & focused drawer (active_shell() == None) falls back safely to hiding.
    {
        let (_temp, cx, window, _store, fake) = setup();
        let workspace = workspace(window, &cx);
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(1600.), px(900.)));
        visual.update(|window, _| window.activate_window());
        let focus_root = window
            .update(&mut visual, |_, window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.select_mission_feed(window, cx);
                    ws.layout.drawer.set_open(true);
                    ws.drawer_focus.focus(window, cx);
                    ws.root_focus.clone()
                })
            })
            .unwrap();
        wait_remote_mission(&mut visual, "empty remote drawer focused", |v| {
            v.update(|w, cx| {
                workspace.read_with(cx, |ws, cx| {
                    ws.drawer_focused(w, cx)
                        && ws.drawer_was_focused
                        && ws.layout.drawer.active_shell().is_none()
                })
            })
        });

        window
            .update(&mut visual, crate::surfaces::windowing::close_tab)
            .unwrap();
        wait_remote_mission(&mut visual, "empty remote drawer hidden", |v| {
            workspace.read_with(v, |ws, _| {
                !ws.layout.drawer.open() && !ws.drawer_was_focused
            }) && v.update(|w, _| focus_root.is_focused(w))
        });
        assert_eq!(fake.request_count("close"), 0);
        window
            .update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
    }

    // 3. Non-drawer Cmd+W still closes the active remote mission session tab, and hide/toggle keep
    //    both shells intact.
    {
        let (_temp, cx, window, _store, fake) = setup();
        let workspace = workspace(window, &cx);
        fake.set_overview(overview_with_shells(&["shell-1", "shell-2"]));
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(1600.), px(900.)));
        window
            .update(&mut visual, |_, window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.layout.drawer.set_open(true);
                    ws.select_mission_session("member", window, cx);
                })
            })
            .unwrap();
        wait_remote_mission(&mut visual, "member tab focused outside drawer", |v| {
            window
                .read_with(v, |root, _| {
                    root.remote_client.remote_terminal_focus("member")
                })
                .unwrap()
                .is_some_and(|focus| v.update(|w, _| focus.is_focused(w)))
        });

        window
            .update(&mut visual, crate::surfaces::windowing::close_tab)
            .unwrap();
        wait_remote_mission(&mut visual, "member tab closed to Feed", |v| {
            workspace.read_with(v, |ws, _| ws.active_tab == MissionTab::Feed)
        });
        assert_eq!(fake.request_count("close"), 0);
        workspace.read_with(&visual, |ws, _| {
            assert!(ws.layout.drawer.open());
            assert_eq!(ws.layout.drawer.shells(), &["shell-1", "shell-2"]);
        });

        // Hide button and toggle leave shells intact.
        window
            .update(&mut visual, |_, window, cx| {
                workspace.update(cx, |ws, cx| ws.hide_terminal_drawer(window, cx))
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(fake.request_count("close"), 0);
        workspace.read_with(&visual, |ws, _| {
            assert!(!ws.layout.drawer.open());
            assert_eq!(ws.layout.drawer.shells(), &["shell-1", "shell-2"]);
            assert!(!ws.drawer_was_focused);
        });
        visual.dispatch_action(crate::ToggleTerminalDrawer);
        visual.run_until_parked();
        workspace.read_with(&visual, |ws, _| {
            assert!(ws.layout.drawer.open());
            assert_eq!(ws.layout.drawer.shells(), &["shell-1", "shell-2"]);
        });
        assert_eq!(fake.request_count("close"), 0);

        // Dispatching ToggleSessionInfo (⌘I / Ctrl+Shift+I) on a remote mission opens and closes
        // the Mission Title ▾ Info popover cleanly.
        window
            .update(&mut visual, |root, window, cx| {
                root.root_focus.focus(window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        visual.dispatch_action(crate::ToggleSessionInfo);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while visual.debug_bounds("MISSION_META_ID").is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for remote mission S2 Info popover to open"
            );
            visual.run_until_parked();
        }
        visual.dispatch_action(crate::ToggleSessionInfo);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while visual.debug_bounds("MISSION_META_ID").is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for remote mission S2 Info popover to close"
            );
            visual.run_until_parked();
        }

        window
            .update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[test]
fn remote_mission_rail_shows_runtime_line_handles_older_hosts_and_hides_session_key() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, cx, window, _store, fake) = setup();
    let workspace = workspace(window, &cx);
    let data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [],
        "tabs": [],
        "missions": [{
            "id": "remote-mission",
            "project": null,
            "title": "Host mission",
            "crew": "Mixed",
            "state": "running",
            "pinned": false,
            "members": [
                {"handle": "reviewer", "session": "reviewer", "lead": false},
                {"handle": "legacy", "session": "legacy", "lead": false},
                {"handle": "shell", "session": "shell", "lead": false}
            ],
            "asks": [],
            "shells": []
        }],
        "sessions": {
            "reviewer": {
                "kind": "agent",
                "title": "Reviewer",
                "runtime": "codex",
                "model": "gpt-6-astra",
                "effort": "xhigh",
                "cwd": "/tmp/work",
                "status": "working",
                "unread": false
            },
            "legacy": {
                "kind": "agent",
                "title": "Legacy",
                "runtime": "claude-code",
                "cwd": "/tmp/work",
                "status": "idle",
                "unread": false
            },
            "shell": {
                "kind": "shell",
                "title": "Shell",
                "runtime": null,
                "cwd": "/tmp/work",
                "status": "idle",
                "unread": false
            }
        }
    }))
    .unwrap();
    fake.set_overview(data);
    cx.run_until_parked();

    workspace.read_with(&cx, |ws, _| {
        let members = ws.members();
        assert_eq!(
            rail::session_runtime_line(&members[0]).as_deref(),
            Some("Codex · gpt-6-astra · Extra high")
        );
        assert_eq!(
            rail::session_runtime_line(&members[1]).as_deref(),
            Some("Claude Code")
        );
        assert_eq!(rail::session_runtime_line(&members[2]), None);
    });

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(800.)));
    visual.run_until_parked();

    for id in ["reviewer", "legacy"] {
        let card = visual
            .debug_bounds(format!("MISSION_CARD {id}").leak())
            .unwrap();
        let avatar = visual
            .debug_bounds(format!("MISSION_CARD_AVATAR {id}").leak())
            .unwrap();
        let handle = visual
            .debug_bounds(format!("MISSION_CARD_HANDLE {id}").leak())
            .unwrap();
        let status = visual
            .debug_bounds(format!("MISSION_CARD_STATUS {id}").leak())
            .unwrap();
        let runtime = visual
            .debug_bounds(format!("MISSION_CARD_RUNTIME {id}").leak())
            .unwrap();
        let mark = visual
            .debug_bounds(format!("MISSION_CARD_RUNTIME_MARK {id}").leak())
            .unwrap();
        assert!(status.left() >= avatar.right(), "{id}");
        assert!(status.top() >= handle.bottom(), "{id}");
        assert!(runtime.top() >= status.bottom(), "{id}");
        assert!(runtime.right() <= card.right(), "{id}");
        assert_eq!(mark.size, gpui::size(px(12.), px(12.)), "{id}");
        assert!(
            visual
                .debug_bounds(format!("MISSION_CARD_KEY {id}").leak())
                .is_none(),
            "remote card must keep session_key hidden: {id}"
        );
    }
    assert!(visual.debug_bounds("MISSION_CARD shell").is_some());
    assert!(visual.debug_bounds("MISSION_CARD_STATUS shell").is_none());
    assert!(visual.debug_bounds("MISSION_CARD_RUNTIME shell").is_none());

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

fn rich_host_catalog() -> serde_json::Value {
    serde_json::json!({
        "roles": [
            {
                "id": "role-coder",
                "name": "Host Coder",
                "handle": "coder",
                "runtime": "codex",
                "model": "gpt-5.4",
                "effort": "high",
                "speed": null
            },
            {
                "id": "role-reviewer",
                "name": "Host Reviewer",
                "handle": "reviewer",
                "runtime": "claude-code",
                "model": "claude-opus-4-6",
                "effort": "medium",
                "speed": null
            }
        ],
        "runtimes": [
            {
                "name": "codex",
                "label": "Host Codex",
                "available": true,
                "nativeFork": true,
                "defaultModel": "gpt-5.4",
                "defaultEffort": "medium",
                "models": [
                    {"value": "gpt-5.4", "label": "gpt-5.4"},
                    {"value": "gpt-5.4-mini", "label": "gpt-5.4-mini"}
                ],
                "efforts": [
                    {"value": "low", "label": "Low"},
                    {"value": "medium", "label": "Medium"},
                    {"value": "high", "label": "High"}
                ],
                "speeds": ["standard", "fast"]
            },
            {
                "name": "claude-code",
                "label": "Host Claude",
                "available": true,
                "nativeFork": true,
                "defaultModel": "claude-opus-4-6",
                "defaultEffort": "medium",
                "models": [
                    {"value": "claude-opus-4-6", "label": "Claude Opus 4.6"}
                ],
                "efforts": [
                    {"value": "low", "label": "Low"},
                    {"value": "medium", "label": "Medium"},
                    {"value": "high", "label": "High"}
                ],
                "speeds": []
            }
        ],
        "accounts": [{"id": "host-account", "name": "Host account"}],
        "activeAccount": "host-account",
        "crews": [],
        "projects": [],
        "recentFolders": []
    })
}

fn wait_until(
    visual: &mut VisualTestContext,
    mut pred: impl FnMut(&mut VisualTestContext) -> bool,
    what: &str,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        visual.run_until_parked();
        if pred(visual) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::yield_now();
    }
}

#[test]
fn older_host_capability_gating_and_stopped_mission_hide_remote_role_controls() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for (omit, expect_add, expect_remove) in [
        (&["addMissionRole"][..], false, true),
        (&["catalog"][..], false, true),
        (&["removeMissionRole"][..], true, false),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
        remote_test::enable_missions(&fake);
        fake.without_features(omit);
        fake.set_overview(overview());
        let window = remote_test::add_window(&mut cx, &store, temp.path(), "remote-role-caps");
        window
            .update(&mut cx, |root, window, cx| {
                remote_test::choose_host(root, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |root, _, cx| {
                root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();
        let ws = workspace(window, &visual);
        assert_eq!(
            visual.debug_bounds("MISSION_RAIL_ADD_ROLE").is_some(),
            expect_add,
            "omit={omit:?}"
        );
        assert_eq!(
            visual.debug_bounds("MISSION_CARD_REMOVE member").is_some(),
            expect_remove,
            "omit={omit:?}"
        );
        window
            .update(&mut visual, |_, window, cx| {
                assert_eq!(
                    ws.read(cx).add_role_context(window, cx).is_some(),
                    expect_add,
                    "omit={omit:?}"
                );
                if !expect_remove {
                    ws.update(cx, |ws, cx| ws.request_remove_role("member", window, cx));
                    assert!(ws.read(cx).remove_confirm.is_none());
                }
            })
            .unwrap();
        // Stopped remote mission hides all role mutation controls even when host advertises them.
        let mut stopped = overview();
        stopped.missions[0].state = runner_core::companion::MissionState::Stopped;
        fake.set_overview(stopped);
        visual.run_until_parked();
        assert!(visual.debug_bounds("MISSION_RAIL_ADD_ROLE").is_none());
        assert!(visual.debug_bounds("MISSION_CARD_REMOVE member").is_none());
    }
}

#[test]
fn remote_add_role_modal_loads_catalog_validates_removed_handles_and_submits_with_overrides() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
    remote_test::enable_missions(&fake);
    let mut data = overview();
    data.missions[0].removed_handles = vec!["coder-2".into()];
    fake.set_overview(data.clone());
    let window = remote_test::add_window(&mut cx, &store, temp.path(), "remote-add-role");
    window
        .update(&mut cx, |root, window, cx| {
            remote_test::choose_host(root, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    fake.queue_result(
        "feed",
        Ok(serde_json::json!({
            "entries": [{
                "id": "e-rem-3",
                "ts": "2026-10-24T05:01:00Z",
                "from": "human",
                "to": [],
                "kind": "signal",
                "signal": "role_removed",
                "payload": {"handle": "coder-3"}
            }],
            "before": null
        })),
    );
    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();
    let ws = workspace(window, &visual);
    fake.queue_result("catalog", Ok(rich_host_catalog()));
    let local_calls_before = fake.local_call_count();

    window
        .update(&mut visual, |root, window, cx| {
            let context = ws.read(cx).add_role_context(window, cx).unwrap();
            root.open_add_role_modal(context, window, cx);
        })
        .unwrap();
    // Before background catalog completes, modal renders in loading state with controls disabled.
    visual.update(|window, _| window.refresh());
    window
        .read_with(&visual, |root, cx| {
            assert!(root.create_modal_open());
            assert!(root.add_role_loading_catalog_for_test());
            assert_eq!(
                root.add_role_placeholder_for_test(cx).as_deref(),
                Some("Loading…")
            );
            assert_eq!(
                root.add_role_controls_disabled_for_test(cx),
                Some((true, true, true))
            );
            assert!(!root.add_role_can_submit_for_test(cx));
        })
        .unwrap();
    assert!(visual.debug_bounds("ADD_ROLE_FORM").is_some());
    assert!(visual.debug_bounds("ADD_ROLE_EMPTY_ROLES").is_none());

    wait_until(
        &mut visual,
        |visual| {
            window
                .read_with(visual, |root, _| !root.add_role_loading_catalog_for_test())
                .unwrap()
        },
        "remote catalog load",
    );
    assert_eq!(
        fake.local_call_count(),
        local_calls_before,
        "remote Add Role modal must never call local daemon runtime_refresh_models"
    );
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(
                root.add_role_handle_for_test(cx).as_deref(),
                Some("coder-4"),
                "must skip active coder, Overview.removedHandles coder-2, and loaded role_removed coder-3"
            );
            assert_eq!(
                root.add_role_controls_disabled_for_test(cx),
                Some((false, false, false))
            );
            assert!(root.add_role_can_submit_for_test(cx));
        })
        .unwrap();

    for taken in ["coder", "coder-2", "coder-3"] {
        window
            .update(&mut visual, |root, _, cx| {
                root.set_add_role_handle_for_test(taken, cx);
                assert!(!root.add_role_can_submit_for_test(cx), "{taken}");
            })
            .unwrap();
    }
    window
        .update(&mut visual, |root, _, cx| {
            root.set_add_role_handle_for_test("coder-4", cx);
            root.set_add_role_overrides_for_test(
                None,
                Some("gpt-5.4-mini"),
                Some("low"),
                Some("fast"),
                cx,
            );
            root.set_add_role_task_for_test("Audit the patch", cx);
            assert!(root.add_role_can_submit_for_test(cx));
        })
        .unwrap();

    // First submit is rejected by the host (e.g. handle taken concurrently).
    fake.queue_result(
        "addMissionRole",
        Err(runner_core::protocol::ClientError::msg(
            "That handle is already in use in this mission.",
        )),
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.submit_add_role_for_test(window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        |visual| {
            window
                .read_with(visual, |root, _| root.add_role_error_for_test().is_some())
                .unwrap()
        },
        "rejected addMissionRole response",
    );
    window
        .read_with(&visual, |root, cx| {
            assert!(root.create_modal_open());
            assert_eq!(
                root.add_role_error_for_test().as_deref(),
                Some("That handle is already in use in this mission.")
            );
            assert_eq!(
                root.add_role_controls_disabled_for_test(cx),
                Some((false, false, false))
            );
        })
        .unwrap();
    assert!(visual.debug_bounds("ADD_ROLE_ERROR").is_some());
    assert!(visual.debug_bounds("INLINE_ALERT_DISMISS").is_some());
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "ADD_ROLE_ERROR",
        Some(runner_app::ui::Tone::Danger.surface_bg()),
    );
    crate::theme_snapshot::assert_border(
        &mut visual,
        "ADD_ROLE_ERROR",
        runner_app::ui::Tone::Danger.surface_border(),
    );
    assert_eq!(ws.read_with(&visual, |ws, _| ws.members().len()), 1);

    // Second submit succeeds: modal closes and wire request carries overrides, task and size.
    window
        .update(&mut visual, |root, window, cx| {
            root.set_add_role_handle_for_test("coder-5", cx);
            root.submit_add_role_for_test(window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        |visual| {
            window
                .read_with(visual, |root, _| !root.create_modal_open())
                .unwrap()
        },
        "successful addMissionRole close",
    );
    let requests = remote_test::action_trace(&fake, "addMissionRole");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1]["mission"], "remote-mission");
    assert_eq!(requests[1]["role"], "role-coder");
    assert_eq!(requests[1]["handle"], "coder-5");
    assert_eq!(requests[1]["model"], "gpt-5.4-mini");
    assert_eq!(requests[1]["effort"], "low");
    assert_eq!(requests[1]["speed"], "fast");
    assert_eq!(requests[1]["task"], "Audit the patch");
    assert!(requests[1]["cols"].as_u64().unwrap() >= 20);
    assert!(requests[1]["rows"].as_u64().unwrap() >= 8);

    // Pushed Overview adds the member card, auto-opens its tab and updates composer roster.
    push_member(
        &mut data,
        0,
        "coder-5",
        "added-member",
        runner_core::companion::Status::Working,
    );
    fake.set_overview(data);
    visual.run_until_parked();
    assert!(visual.debug_bounds("MISSION_CARD added-member").is_some());
    assert!(visual.debug_bounds("MISSION_TAB added-member").is_some());
    ws.read_with(&visual, |ws, _| {
        assert!(ws
            .mission_composer_roster()
            .iter()
            .any(|entry| entry.handle == "coder-5"));
    });
}

#[test]
fn remote_add_role_modal_handles_empty_catalog_and_catalog_failure_cleanly() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, cx, window, _, fake) = setup();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let ws = workspace(window, &visual);

    // Empty host catalog shows remote-specific hint and keeps Submit disabled.
    fake.queue_result(
        "catalog",
        Ok(serde_json::json!({
            "roles": [],
            "runtimes": [],
            "accounts": [],
            "activeAccount": "",
            "crews": [],
            "projects": [],
            "recentFolders": []
        })),
    );
    window
        .update(&mut visual, |root, window, cx| {
            let context = ws.read(cx).add_role_context(window, cx).unwrap();
            root.open_add_role_modal(context, window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        |visual| {
            window
                .read_with(visual, |root, _| !root.add_role_loading_catalog_for_test())
                .unwrap()
        },
        "empty catalog load",
    );
    visual.update(|window, _| window.refresh());
    assert!(visual.debug_bounds("ADD_ROLE_EMPTY_ROLES").is_some());
    assert!(visual.debug_bounds("ADD_ROLE_ERROR").is_none());
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.add_role_can_submit_for_test(cx));
        })
        .unwrap();
    // Verify both locales exist and carry the remote host-accurate wording.
    assert_eq!(
        crate::i18n::text_for(
            crate::i18n::Locale::English,
            "ui.no_roles_yet_on_this_computer_create_one_on_the_host_first"
        ),
        "No roles yet on this computer. Create one on the host first."
    );
    assert_eq!(
        crate::i18n::text_for(
            crate::i18n::Locale::SimplifiedChinese,
            "ui.no_roles_yet_on_this_computer_create_one_on_the_host_first"
        ),
        "该电脑暂无角色。请先在主机上创建。"
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.close_add_role_for_test(window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    // Failed catalog load displays InlineAlert, hides empty-roles warning, and lets Cancel close.
    fake.queue_result(
        "catalog",
        Err(runner_core::protocol::ClientError::msg(
            "Host catalog unreachable.",
        )),
    );
    window
        .update(&mut visual, |root, window, cx| {
            let context = ws.read(cx).add_role_context(window, cx).unwrap();
            root.open_add_role_modal(context, window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        |visual| {
            window
                .read_with(visual, |root, _| root.add_role_catalog_failed_for_test())
                .unwrap()
        },
        "failed catalog load",
    );
    visual.update(|window, _| window.refresh());
    assert!(visual.debug_bounds("ADD_ROLE_ERROR").is_some());
    assert!(visual.debug_bounds("ADD_ROLE_EMPTY_ROLES").is_none());
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(
                root.add_role_error_for_test().as_deref(),
                Some("Host catalog unreachable.")
            );
            assert_eq!(
                root.add_role_controls_disabled_for_test(cx),
                Some((true, true, true))
            );
            assert!(!root.add_role_can_submit_for_test(cx));
        })
        .unwrap();
    window
        .update(&mut visual, |root, window, cx| {
            root.close_add_role_for_test(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| assert!(!root.create_modal_open()))
        .unwrap();
}

#[test]
fn remote_add_role_modal_discards_stale_replies_and_closes_when_mission_stops() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, cx, window, _, fake) = setup();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let ws = workspace(window, &visual);

    struct StaleCatalogTransport(std::sync::atomic::AtomicUsize);
    impl runner_core::protocol::Transport for StaleCatalogTransport {
        fn call(
            &self,
            _: runner_core::protocol::Request,
        ) -> Result<runner_core::protocol::Response, runner_core::protocol::ClientError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(runner_core::protocol::Response::remote_request(Err(
                runner_core::protocol::ClientError::msg("stale catalog error"),
            )))
        }
        fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
            unreachable!()
        }
    }

    // 1. Close and reopen while the first catalog request is still in-flight: give modal #1 its
    // own failing transport so regardless of background task execution order, modal #1 always
    // receives the stale error and modal #2 always receives the fresh catalog cleanly.
    let stale_transport = Arc::new(StaleCatalogTransport(Default::default()));
    let catalog_before = fake.request_count("catalog");
    fake.queue_result("catalog", Ok(rich_host_catalog()));
    window
        .update(&mut visual, |root, window, cx| {
            let mut stale_context = ws.read(cx).add_role_context(window, cx).unwrap();
            let stale_access =
                crate::surfaces::front_page::RemoteAccess::new(stale_context.client.target.clone());
            stale_access.set_features(vec!["catalog".into(), "addMissionRole".into()]);
            stale_context.client = crate::surfaces::front_page::FrontPageClient::remote(
                runner_core::protocol::DaemonClient::new(stale_transport.clone()),
                stale_access,
            );
            root.open_add_role_modal(stale_context, window, cx);
            assert!(root.add_role_loading_catalog_for_test());
            root.close_add_role_for_test(window, cx);
            assert!(!root.create_modal_open());
            let fresh_context = ws.read(cx).add_role_context(window, cx).unwrap();
            root.open_add_role_modal(fresh_context, window, cx);
            assert!(root.add_role_loading_catalog_for_test());
        })
        .unwrap();
    wait_until(
        &mut visual,
        |visual| {
            stale_transport.0.load(std::sync::atomic::Ordering::SeqCst) == 1
                && fake.request_count("catalog") > catalog_before
                && window
                    .read_with(visual, |root, _| !root.add_role_loading_catalog_for_test())
                    .unwrap()
        },
        "both catalog replies settled",
    );
    window
        .read_with(&visual, |root, cx| {
            assert!(root.create_modal_open());
            assert_eq!(root.add_role_error_for_test(), None);
            assert!(!root.add_role_catalog_failed_for_test());
            assert_eq!(
                root.add_role_handle_for_test(cx).as_deref(),
                Some("coder-2")
            );
        })
        .unwrap();

    // 2. Mission stops while an open, non-submitting modal is active: modal closes automatically.
    let mut stopped = overview();
    stopped.missions[0].state = runner_core::companion::MissionState::Stopped;
    fake.set_overview(stopped);
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(
                !root.create_modal_open(),
                "non-submitting remote Add Role modal must close when mission stops"
            );
        })
        .unwrap();

    // 3. Mission restarts; open modal, then stop mission while catalog is loading -> closes cleanly.
    fake.set_overview(overview());
    visual.run_until_parked();
    fake.queue_result("catalog", Ok(rich_host_catalog()));
    window
        .update(&mut visual, |root, window, cx| {
            let context = ws.read(cx).add_role_context(window, cx).unwrap();
            root.open_add_role_modal(context, window, cx);
            assert!(root.add_role_loading_catalog_for_test());
        })
        .unwrap();
    let mut stopped = overview();
    stopped.missions[0].state = runner_core::companion::MissionState::Stopped;
    fake.set_overview(stopped);
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| assert!(!root.create_modal_open()))
        .unwrap();

    // 4. Mission restarts; submit addMissionRole, then immediately return to this computer while
    // the submit is still in-flight -> stale submit reply is discarded and modal stays closed.
    fake.set_overview(overview());
    visual.run_until_parked();
    fake.queue_result("catalog", Ok(rich_host_catalog()));
    window
        .update(&mut visual, |root, window, cx| {
            let context = ws.read(cx).add_role_context(window, cx).unwrap();
            root.open_add_role_modal(context, window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        |visual| {
            window
                .read_with(visual, |root, _| !root.add_role_loading_catalog_for_test())
                .unwrap()
        },
        "catalog load before submit",
    );
    let submits_before = fake.request_count("addMissionRole");
    fake.queue_result(
        "addMissionRole",
        Err(runner_core::protocol::ClientError::msg(
            "stale submit error",
        )),
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.submit_add_role_for_test(window, cx);
            root.return_to_this_computer(window, cx);
            assert!(!root.create_modal_open());
        })
        .unwrap();
    wait_until(
        &mut visual,
        |_| fake.request_count("addMissionRole") == submits_before + 1,
        "in-flight submit request completion",
    );
    window
        .read_with(&visual, |root, _| {
            assert!(!root.create_modal_open());
            assert_eq!(root.add_role_error_for_test(), None);
        })
        .unwrap();
}

#[test]
fn remote_remove_role_confirms_handles_rejection_dismisses_on_disappear_and_updates_on_overview() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, cx, window, _, fake) = setup();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let ws = workspace(window, &visual);
    let mut data = overview();
    push_member(
        &mut data,
        0,
        "qa",
        "qa-member",
        runner_core::companion::Status::Working,
    );
    fake.set_overview(data.clone());
    visual.run_until_parked();

    // Activate member tab, open remove confirm, cancel -> no request.
    window
        .update(&mut visual, |_, window, cx| {
            ws.update(cx, |ws, cx| {
                ws.select_mission_session("member", window, cx);
                ws.request_remove_role("member", window, cx);
            });
        })
        .unwrap();
    visual.run_until_parked();
    ws.read_with(&visual, |ws, _| {
        assert_eq!(ws.active_tab, MissionTab::Session("member".into()));
        assert_eq!(ws.remove_confirm.as_deref(), Some("member"));
    });
    assert_eq!(fake.request_count("removeMissionRole"), 0);

    // If the member disappears remotely before confirm, dialog dismisses and resets focus.
    let mut without_member = data.clone();
    without_member.missions[0]
        .members
        .retain(|m| m.session != "member");
    without_member.sessions.remove("member");
    fake.set_overview(without_member);
    visual.run_until_parked();
    ws.read_with(&visual, |ws, _| {
        assert!(ws.remove_confirm.is_none());
        assert_eq!(ws.active_tab, MissionTab::Feed);
    });

    // Restore member, confirm removal with host rejection -> error banner, pending cleared, roster intact.
    fake.set_overview(data.clone());
    visual.run_until_parked();
    fake.queue_result(
        "removeMissionRole",
        Err(runner_core::protocol::ClientError::msg(
            "That role is being resumed or restarted; try again once it is up.",
        )),
    );
    window
        .update(&mut visual, |_, window, cx| {
            ws.update(cx, |ws, cx| {
                ws.select_mission_session("member", window, cx);
                ws.request_remove_role("member", window, cx);
                ws.remove_confirm = None;
                ws.remove_role("member", "coder", window, cx);
            });
        })
        .unwrap();
    wait_until(
        &mut visual,
        |visual| ws.read_with(visual, |ws, _| ws.slot_actions.is_empty()),
        "rejected removeMissionRole completion",
    );
    ws.read_with(&visual, |ws, _| {
        assert_eq!(ws.members().len(), 2);
    });
    window
        .read_with(&visual, |root, _| {
            assert!(root
                .toasts
                .active()
                .is_some_and(|toast| toast.tone == crate::toast::ToastTone::Error
                    && toast.message.contains("resumed or restarted")));
        })
        .unwrap();

    // Successful removal dispatches removeMissionRole; pushed Overview removes card, closes active tab to Feed, and records removedHandles.
    window
        .update(&mut visual, |root, window, cx| {
            root.dismiss_toast(cx);
            ws.update(cx, |ws, cx| {
                ws.remove_role("member", "coder", window, cx);
            });
        })
        .unwrap();
    wait_until(
        &mut visual,
        |visual| {
            fake.request_count("removeMissionRole") == 2
                && ws.read_with(visual, |ws, _| ws.slot_actions.is_empty())
        },
        "successful removeMissionRole completion",
    );
    let requests = remote_test::action_trace(&fake, "removeMissionRole");
    assert_eq!(requests[1]["mission"], "remote-mission");
    assert_eq!(requests[1]["handle"], "coder");

    let mut after_remove = data;
    after_remove.missions[0]
        .members
        .retain(|m| m.session != "member");
    after_remove.missions[0]
        .removed_handles
        .push("coder".into());
    after_remove.sessions.remove("member");
    fake.set_overview(after_remove);
    visual.run_until_parked();
    assert!(visual.debug_bounds("MISSION_CARD member").is_none());
    assert!(visual.debug_bounds("MISSION_TAB member").is_none());
    assert!(visual.debug_bounds("MISSION_CARD qa-member").is_some());
    ws.read_with(&visual, |ws, _| {
        assert_eq!(ws.active_tab, MissionTab::Feed);
        assert!(!ws
            .mission_composer_roster()
            .iter()
            .any(|entry| entry.handle == "coder"));
    });
    window
        .update(&mut visual, |_, window, cx| {
            let ctx = ws.read(cx).add_role_context(window, cx).unwrap();
            assert!(ctx.removed.contains("coder"));
        })
        .unwrap();
}

#[test]
fn remote_add_role_submit_rejection_dismisses_if_mission_stopped_or_vanished_in_flight() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, cx, window, _, fake) = setup();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let ws = workspace(window, &visual);

    // 1. Stopped Overview arrives while submit is in-flight; held rejection dismisses the modal
    // and restores focus to the mission workspace instead of re-enabling Submit over a stopped mission.
    fake.queue_result("catalog", Ok(rich_host_catalog()));
    window
        .update(&mut visual, |root, window, cx| {
            let context = ws.read(cx).add_role_context(window, cx).unwrap();
            root.open_add_role_modal(context, window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        |visual| {
            window
                .read_with(visual, |root, _| !root.add_role_loading_catalog_for_test())
                .unwrap()
        },
        "catalog load for stopped-in-flight case",
    );
    let (gate, handle) = crate::test_support::StagedReplyGate::pair();
    fake.queue_result(
        "addMissionRole",
        Err(runner_core::protocol::ClientError::msg(
            "The mission is not running.",
        )),
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.stage_add_role_submit_gate_for_test(gate);
            root.submit_add_role_for_test(window, cx);
        })
        .unwrap();
    wait_until(&mut visual, |_| handle.is_entered(), "submit reply staged");
    let mut stopped = overview();
    stopped.missions[0].state = runner_core::companion::MissionState::Stopped;
    fake.set_overview(stopped);
    visual.run_until_parked();
    ws.read_with(&visual, |ws, _| {
        assert_eq!(
            ws.mission_view().unwrap().status,
            runner_core::protocol::model::MissionStatus::Completed
        );
    });
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.create_modal_open(),
                "submitting modal waits for its in-flight reply before dismissing"
            );
        })
        .unwrap();
    let applied = handle.release();
    wait_until(
        &mut visual,
        |_| applied.is_applied(),
        "stopped-in-flight rejection applied",
    );
    window
        .update(&mut visual, |root, window, cx| {
            assert!(!root.create_modal_open());
            assert!(
                ws.read(cx).root_focus.is_focused(window)
                    || ws
                        .read(cx)
                        .composer_input
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)
            );
        })
        .unwrap();

    // 2. Mission vanishes from Overview while submit is in-flight (host switches active item to
    // remote-tab); held rejection dismisses the modal and restores focus instead of leaving it over the tab.
    fake.set_overview(overview());
    visual.run_until_parked();
    fake.queue_result("catalog", Ok(rich_host_catalog()));
    window
        .update(&mut visual, |root, window, cx| {
            let context = ws.read(cx).add_role_context(window, cx).unwrap();
            root.open_add_role_modal(context, window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        |visual| {
            window
                .read_with(visual, |root, _| !root.add_role_loading_catalog_for_test())
                .unwrap()
        },
        "catalog load for vanished-in-flight case",
    );
    let (gate, handle) = crate::test_support::StagedReplyGate::pair();
    fake.queue_result(
        "addMissionRole",
        Err(runner_core::protocol::ClientError::msg(
            "No mission has that id.",
        )),
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.stage_add_role_submit_gate_for_test(gate);
            root.submit_add_role_for_test(window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        |_| handle.is_entered(),
        "vanished submit reply staged",
    );
    let mut vanished = overview();
    vanished.missions.clear();
    vanished.sessions.clear();
    fake.set_overview(vanished);
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(matches!(
                root.remote_client.active_item(),
                Some(RemoteItem::Tab(id)) if id == "remote-tab"
            ));
            assert!(root.create_modal_open());
        })
        .unwrap();
    let applied = handle.release();
    wait_until(
        &mut visual,
        |_| applied.is_applied(),
        "vanished-in-flight rejection applied",
    );
    window
        .update(&mut visual, |root, window, cx| {
            assert!(!root.create_modal_open());
            assert!(window.focused(cx).is_some());
        })
        .unwrap();

    // 3. Same running mission rejects submit (e.g. handle taken) while Overview refreshes:
    // modal stays open with the inline error and re-enabled controls.
    fake.set_overview(overview());
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    fake.queue_result("catalog", Ok(rich_host_catalog()));
    window
        .update(&mut visual, |root, window, cx| {
            let context = ws.read(cx).add_role_context(window, cx).unwrap();
            root.open_add_role_modal(context, window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        |visual| {
            window
                .read_with(visual, |root, _| !root.add_role_loading_catalog_for_test())
                .unwrap()
        },
        "catalog load for running rejection case",
    );
    let (gate, handle) = crate::test_support::StagedReplyGate::pair();
    fake.queue_result(
        "addMissionRole",
        Err(runner_core::protocol::ClientError::msg(
            "That handle is already in use in this mission.",
        )),
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.stage_add_role_submit_gate_for_test(gate);
            root.submit_add_role_for_test(window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        |_| handle.is_entered(),
        "running rejection reply staged",
    );
    fake.set_overview(overview());
    visual.run_until_parked();
    let applied = handle.release();
    wait_until(
        &mut visual,
        |_| applied.is_applied(),
        "running rejection reply applied",
    );
    window
        .read_with(&visual, |root, cx| {
            assert!(root.create_modal_open());
            assert_eq!(
                root.add_role_error_for_test().as_deref(),
                Some("That handle is already in use in this mission.")
            );
            assert_eq!(
                root.add_role_controls_disabled_for_test(cx),
                Some((false, false, false))
            );
        })
        .unwrap();
}

#[test]
fn remote_mission_right_sidebar_shortcuts_return_focus_without_reborrowing_root() {
    let (_temp, cx, window, _store, fake) = setup();
    let ws = workspace(window, &cx);
    fake.set_overview(overview_with_shells(&["shell-1"]));
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(900.)));
    visual.update(|window, _| window.activate_window());

    // 1. Remote member terminal focused: real NativeRoot action dispatch of ShowSessions twice
    //    focuses the Sessions rail then returns focus to the remote member terminal without
    //    re-entrantly borrowing NativeRoot; ToggleRightSidebar collapses and returns focus too.
    window
        .update(&mut visual, |_, window, cx| {
            ws.update(cx, |ws, cx| {
                ws.select_mission_session("member", window, cx);
            })
        })
        .unwrap();
    wait_remote_mission(&mut visual, "remote member terminal focused", |v| {
        window
            .read_with(v, |root, _| {
                root.remote_client.remote_terminal_focus("member")
            })
            .unwrap()
            .is_some_and(|focus| v.update(|w, _| focus.is_focused(w)))
    });

    visual.dispatch_action(crate::ShowSessions);
    visual.run_until_parked();
    assert!(visual.update(|w, cx| {
        ws.read_with(cx, |ws, cx| {
            ws.rail_is_open(cx)
                && ws.rail_contains_focus(w, cx)
                && ws.rail_surfaces.selection.selected()
                    == Some(crate::surfaces::side_panel::PanelViewId::Sessions)
        })
    }));

    visual.dispatch_action(crate::ShowSessions);
    wait_remote_mission(
        &mut visual,
        "second ShowSessions returns focus to remote member terminal",
        |v| {
            ws.read_with(v, |ws, cx| ws.rail_is_open(cx))
                && window
                    .read_with(v, |root, _| {
                        root.remote_client.remote_terminal_focus("member")
                    })
                    .unwrap()
                    .is_some_and(|focus| v.update(|w, _| focus.is_focused(w)))
        },
    );

    // ToggleRightSidebar collapses (keeping member focus), reopens focused, and collapses back to member.
    visual.dispatch_action(crate::ToggleRightSidebar);
    visual.run_until_parked();
    assert!(!ws.read_with(&visual, |ws, cx| ws.rail_is_open(cx)));
    visual.dispatch_action(crate::ToggleRightSidebar);
    visual.run_until_parked();
    assert!(visual.update(|w, cx| {
        ws.read_with(cx, |ws, cx| {
            ws.rail_is_open(cx) && ws.rail_contains_focus(w, cx)
        })
    }));
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_remote_mission(
        &mut visual,
        "ToggleRightSidebar collapse returns focus to remote member terminal",
        |v| {
            !ws.read_with(v, |ws, cx| ws.rail_is_open(cx))
                && window
                    .read_with(v, |root, _| {
                        root.remote_client.remote_terminal_focus("member")
                    })
                    .unwrap()
                    .is_some_and(|focus| v.update(|w, _| focus.is_focused(w)))
        },
    );

    // 2. Remote drawer shell focused: ShowSessions twice opens & focuses Sessions then returns
    //    focus to the remote drawer shell; ToggleRightSidebar collapses and returns focus too.
    window
        .update(&mut visual, |_, window, cx| {
            ws.update(cx, |ws, cx| {
                ws.layout.drawer.set_open(true);
                ws.activate_terminal_drawer_shell("shell-1", window, cx);
            })
        })
        .unwrap();
    wait_remote_mission(&mut visual, "remote drawer shell-1 focused", |v| {
        window
            .read_with(v, |root, _| {
                root.remote_client.remote_terminal_focus("shell-1")
            })
            .unwrap()
            .is_some_and(|focus| v.update(|w, _| focus.is_focused(w)))
    });

    visual.dispatch_action(crate::ShowSessions);
    visual.run_until_parked();
    assert!(visual.update(|w, cx| {
        ws.read_with(cx, |ws, cx| {
            ws.rail_is_open(cx) && ws.rail_contains_focus(w, cx)
        })
    }));
    visual.dispatch_action(crate::ShowSessions);
    wait_remote_mission(
        &mut visual,
        "second ShowSessions returns focus to remote drawer shell-1",
        |v| {
            ws.read_with(v, |ws, cx| ws.rail_is_open(cx))
                && window
                    .read_with(v, |root, _| {
                        root.remote_client.remote_terminal_focus("shell-1")
                    })
                    .unwrap()
                    .is_some_and(|focus| v.update(|w, _| focus.is_focused(w)))
        },
    );

    visual.dispatch_action(crate::ShowSessions);
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_remote_mission(
        &mut visual,
        "ToggleRightSidebar collapse returns focus to remote drawer shell-1",
        |v| {
            !ws.read_with(v, |ws, cx| ws.rail_is_open(cx))
                && window
                    .read_with(v, |root, _| {
                        root.remote_client.remote_terminal_focus("shell-1")
                    })
                    .unwrap()
                    .is_some_and(|focus| v.update(|w, _| focus.is_focused(w)))
        },
    );

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_add_role_hides_host_disabled_runtimes_but_preserves_roles_own_runtime() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
    remote_test::enable_missions(&fake);
    fake.set_overview(overview());
    let window = remote_test::add_window(&mut cx, &store, temp.path(), "remote-add-role-disabled");
    window
        .update(&mut cx, |root, window, cx| {
            remote_test::choose_host(root, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();
    let ws = workspace(window, &visual);

    let mut catalog = rich_host_catalog();
    catalog["runtimes"][1]["enabled"] = serde_json::json!(false);
    catalog["runtimes"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "name": "copilot",
            "label": "GitHub Copilot CLI",
            "available": true,
            "enabled": false,
            "nativeFork": false,
            "defaultModel": null,
            "defaultEffort": null,
            "models": [],
            "efforts": [],
            "speeds": []
        }));
    fake.queue_result("catalog", Ok(catalog));

    window
        .update(&mut visual, |root, window, cx| {
            let context = ws.read(cx).add_role_context(window, cx).unwrap();
            root.open_add_role_modal(context, window, cx);
        })
        .unwrap();
    wait_until(
        &mut visual,
        |visual| {
            window
                .read_with(visual, |root, _| !root.add_role_loading_catalog_for_test())
                .unwrap()
        },
        "remote add-role catalog load",
    );

    // Role `role-coder` uses enabled `codex`: disabled `claude-code` and `copilot` are hidden.
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(
                root.add_role_runtime_options_for_test(cx),
                Some(vec!["codex".to_owned()])
            );
        })
        .unwrap();

    // Switching to `role-reviewer` (which uses host-disabled `claude-code`) keeps the role's
    // own runtime as its default choice while still omitting unrelated disabled `copilot`.
    window
        .update(&mut visual, |root, _, cx| {
            root.select_add_role_for_test("role-reviewer", cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .read_with(&visual, |root, cx| {
            assert_eq!(
                root.add_role_runtime_options_for_test(cx),
                Some(vec!["codex".to_owned(), "claude-code".to_owned()])
            );
            assert!(root.add_role_can_submit_for_test(cx));
        })
        .unwrap();

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn seamless_route_switch_refollows_open_mission_feed_and_catches_up_missed_entries_once() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);
    let feed = workspace.read_with(&cx, |workspace, _| {
        workspace
            .presentation
            .remote_for_test()
            .unwrap()
            .feed
            .clone()
            .unwrap()
    });
    let message = |id: &str| entry(id, serde_json::json!({"kind":"message","text":id}));

    // Seed initial connected state on LAN (generation 1) with entry "a".
    fake.queue_result(
        "feed",
        Ok(serde_json::json!({"entries":[message("a")],"before":null})),
    );
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected","route":"lan","generation":1}),
    );
    cx.run_until_parked();
    feed.update(&mut cx, |feed, cx| feed.refresh(cx));
    cx.run_until_parked();
    let follows_after_initial = fake.request_count("follow");
    let feeds_after_initial = fake.request_count("feed");
    feed.read_with(&cx, |feed, _| {
        assert_eq!(
            feed.entries
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            ["a"]
        );
    });

    // 1. Seamless LAN -> Relay switch (Connected -> Connected, replaced=true, generation=2):
    //    must invalidate capabilities, re-follow once, and catch up missed entry "b" without dupes.
    fake.queue_result(
        "feed",
        Ok(serde_json::json!({"entries":[message("b"), message("a")],"before":null})),
    );
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected","route":"relay","generation":2,"replaced":true}),
    );
    cx.run_until_parked();
    assert_eq!(
        fake.request_count("follow"),
        follows_after_initial + 1,
        "LAN->Relay seamless switch must re-follow open mission feed exactly once"
    );
    assert_eq!(
        fake.request_count("feed"),
        feeds_after_initial + 1,
        "LAN->Relay seamless switch must fetch missed history once"
    );
    feed.read_with(&cx, |feed, _| {
        assert_eq!(
            feed.entries
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
    });

    // Live append after LAN -> Relay switch arrives cleanly.
    fake.emit(
        "remote/feed",
        serde_json::json!({"computer":"host","feed":{"mission":"remote-mission","entries":[message("c")]}}),
    );
    cx.run_until_parked();
    feed.read_with(&cx, |feed, _| {
        assert_eq!(
            feed.entries
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
    });

    // 2. Seamless Relay -> LAN switch (generation=3, replaced=true) catches up "d" once.
    fake.queue_result(
        "feed",
        Ok(serde_json::json!({"entries":[message("d"), message("c")],"before":null})),
    );
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected","route":"lan","generation":3,"replaced":true}),
    );
    cx.run_until_parked();
    assert_eq!(
        fake.request_count("follow"),
        follows_after_initial + 2,
        "Relay->LAN seamless switch must re-follow open mission feed exactly once"
    );
    assert_eq!(
        fake.request_count("feed"),
        feeds_after_initial + 2,
        "Relay->LAN seamless switch must fetch missed history once"
    );
    feed.read_with(&cx, |feed, _| {
        assert_eq!(
            feed.entries
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c", "d"]
        );
    });

    // 3. Duplicate non-replacement connected event for the same generation=3 does NOT re-follow.
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer":"host","state":"connected","route":"lan","generation":3}),
    );
    cx.run_until_parked();
    assert_eq!(
        fake.request_count("follow"),
        follows_after_initial + 2,
        "same-generation connected event must not re-follow again"
    );
    assert_eq!(fake.request_count("feed"), feeds_after_initial + 2);
}

#[test]
fn mission_attachment_remote_count_and_local_input_rejection() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, mut cx, window, _, fake) = setup();
    cx.update(|cx| {
        crate::keymap::install_bindings(cx, &Default::default(), Default::default(), false)
    });
    let ws = workspace(window, &cx);
    let feed = ws.read_with(&cx, |workspace, _| {
        workspace
            .presentation
            .remote_for_test()
            .unwrap()
            .feed
            .clone()
            .unwrap()
    });
    let shot = entry(
        "shot",
        serde_json::json!({"kind":"message","text":"","attachmentCount":2}),
    );
    fake.queue_result("feed", Ok(serde_json::json!({"entries":[shot]})));
    feed.update(&mut cx, |feed, cx| feed.refresh(cx));
    cx.run_until_parked();
    window
        .update(&mut cx, |_, window, cx| {
            ws.update(cx, |workspace, cx| {
                let post = workspace
                    .feed_projection
                    .events
                    .iter()
                    .find(|event| event.id == "shot")
                    .unwrap();
                assert_eq!(
                    post.payload,
                    serde_json::json!({"text":"","attachment_count":2})
                );
                assert!(workspace.render_feed_attachments(post, cx).is_some());
                workspace
                    .composer_input
                    .update(cx, |input, cx| input.reset("keep", cx));
                workspace
                    .composer_input
                    .read(cx)
                    .focus_handle()
                    .focus(window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    crate::theme_snapshot::assert_text(&mut visual, "MISSION_HOST_PAPERCLIP", theme::muted());
    visual.write_to_clipboard(gpui::ClipboardItem::new_image(&gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        runner_core::attachments::test_png(),
    )));
    visual.dispatch_action(Paste);
    visual.run_until_parked();
    let assert_rejected = |visual: &VisualTestContext| {
        ws.read_with(visual, |workspace, cx| {
            assert_eq!(workspace.composer_input.read(cx).text(), "keep");
            assert!(workspace.composer.items.is_empty());
            assert_eq!(
                workspace.composer.errors,
                [workspace.remote_attach_update_message(cx)]
            );
        });
    };
    assert_rejected(&visual);
    ws.read_with(&visual, |workspace, _| {
        assert!(workspace
            .client
            .post(
                "remote-mission".into(),
                vec![],
                "do not send".into(),
                vec![runner_core::attachments::AttachmentSource::new(
                    "local.log".into(),
                    false
                )]
            )
            .is_err());
    });
    ws.update(&mut visual, |workspace, _| {
        workspace.composer.errors.clear()
    });
    let mut clipboard = gpui::ClipboardItem::new_string("local.log".into());
    clipboard
        .entries
        .push(gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
            [temp.path().join("local.log")].into_iter().collect(),
        )));
    visual.write_to_clipboard(clipboard);
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-v"));
    visual.run_until_parked();
    assert_rejected(&visual);
    ws.update(&mut visual, |workspace, cx| {
        workspace.composer.errors.clear();
        workspace.composer.posting = true;
        cx.notify();
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("MISSION_ATTACHMENT_DROP").is_none());
    ws.update(&mut visual, |workspace, cx| {
        workspace.composer.posting = false;
        cx.notify();
    });
    visual.run_until_parked();
    let feed = visual.debug_bounds("MISSION_FEED").unwrap();
    assert_eq!(visual.debug_bounds("MISSION_ATTACHMENT_DROP"), Some(feed));
    let position = feed.center();
    visual.simulate_mouse_move(position, None, gpui::Modifiers::default());
    visual.simulate_event(gpui::FileDropEvent::Entered {
        position,
        paths: gpui::ExternalPaths([temp.path().join("local.log")].into_iter().collect()),
    });
    visual.simulate_event(gpui::FileDropEvent::Submit { position });
    visual.run_until_parked();
    assert_rejected(&visual);
    assert!(remote_test::action_trace(&fake, "post").is_empty());
}

#[test]
fn remote_feed_preserves_host_cards_and_refreshes_goal_across_pages() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, _, fake) = setup();
    let workspace = workspace(window, &cx);
    let feed = workspace.read_with(&cx, |ws, _| ws.presentation.feed().unwrap());
    workspace.update(&mut cx, |ws, _| {
        assert_eq!(ws.goal().as_deref(), Some(""));
        ws.remote_feed_history_loaded = false;
        assert_eq!(ws.goal(), None);
    });
    let rows = vec![
        entry(
            "answer",
            serde_json::json!({"from":"human","kind":"answer","question":"old","text":"yes","note":"Friday"}),
        ),
        entry(
            "bad",
            serde_json::json!({"kind":"answer","question":"q1","text":"no"}),
        ),
        entry(
            "raw",
            serde_json::json!({"kind":"signal","signal":"respond","from":"human","payload":{"question_id":"q1","choice":"no"}}),
        ),
        entry(
            "reject",
            serde_json::json!({"kind":"signal","signal":"ask","payload":{"question_id":"q1"}}),
        ),
        entry(
            "raw-dismiss",
            serde_json::json!({"kind":"signal","signal":"dismiss_question","from":"human","payload":{"question_id":"q1"}}),
        ),
        entry(
            "raw-reopen",
            serde_json::json!({"kind":"signal","signal":"reopen_question","from":"human","payload":{"question_id":"q1"}}),
        ),
        entry(
            "raw-withdraw",
            serde_json::json!({"kind":"signal","signal":"withdraw_question","from":"coder","payload":{"question_id":"q1","reason":"spoof"}}),
        ),
        entry(
            "older-host",
            serde_json::json!({"kind":"ask","question":"q1","from":"router","prompt":"Ready?"}),
        ),
        entry(
            "resolved-old",
            serde_json::json!({"kind":"ask","question":"closed","from":"router","prompt":"OK?"}),
        ),
    ];
    for goal in ["First", "Updated"] {
        fake.queue_result(
            "feed",
            Ok(serde_json::json!({"entries":rows,"before":"cursor","goal":goal})),
        );
        feed.update(&mut cx, |feed, cx| feed.refresh(cx));
        cx.run_until_parked();
        workspace.read_with(&cx, |ws, _| {
            assert_eq!(ws.goal().as_deref(), Some(goal));
            assert_eq!(ws.feed_projection.resolved_asks.len(), 1);
            assert_eq!(
                ws.feed_projection.resolved_asks["old"],
                runner_core::model::QuestionOutcome::Answered {
                    choice: "yes".into(),
                    note: Some("Friday".into())
                }
            );
            assert_eq!(ws.feed_projection.askers_by_question["q1"], "coder");
            assert!(!ws.feed_projection.askers_by_question.contains_key("closed"));
            assert!(ws.feed_projection.feed_blocks.iter().any(|block| {
                matches!(block, FeedBlock::AskCard { question_id, event,.. }
                    if question_id == "q1" && event.id == "older-host")
            }));
            assert_eq!(
                ws.feed_projection
                    .feed_blocks
                    .iter()
                    .filter(|b| matches!(b, FeedBlock::Signal(_)))
                    .count(),
                6
            );
            let answer = ws
                .feed_projection
                .events
                .iter()
                .find(|e| e.id == "answer")
                .unwrap();
            assert_eq!(
                feed_model::message_target(answer, &ws.feed_projection.askers_by_question),
                None
            );
            assert_eq!(feed_model::message_text(answer), "yes — Friday");
            assert!(!ws
                .feed_projection
                .feed_blocks
                .iter()
                .any(|b| matches!(b, FeedBlock::Goal { .. })));
        });
    }
    fake.queue_result("feed",Ok(serde_json::json!({"entries":[
        entry("question",serde_json::json!({"kind":"ask","from":"reviewer","question":"old","prompt":"Ship?"})),
        entry("start",serde_json::json!({"kind":"signal","signal":"mission_start","from":"system","payload":{}}))
    ],"before":null})));
    feed.update(&mut cx, |feed, cx| feed.older(cx));
    cx.run_until_parked();
    workspace.read_with(&cx, |ws, _| {
        assert_eq!(ws.goal().as_deref(), Some("Updated"));
        assert!(matches!(
            &ws.feed_projection.feed_blocks[..2],
            [FeedBlock::Divider(_), FeedBlock::Goal { text, .. }] if text == "Updated"
        ));
        assert_eq!(
            ws.feed_projection
                .feed_blocks
                .iter()
                .filter(|block| matches!(block, FeedBlock::Goal { .. }))
                .count(),
            1
        );
        assert_eq!(ws.feed_projection.askers_by_question["old"], "reviewer");
    });
    window
        .update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_question_updates_fold_across_pages_without_duplicate_bubbles() {
    use runner_core::model::QuestionOutcome;
    use serde_json::json;
    let row = |id: &str, value| remote::remote_event("m", &entry(id, value)).unwrap();
    let ask = row(
        "q",
        json!({"kind":"ask","question":"q","prompt":"Go?","outcome":{"kind":"dismissed"}}),
    );
    let dismiss = row(
        "d",
        json!({"kind":"questionUpdate","from":"human","question":"q","asker":"coder","prompt":"Go?","status":"dismissed"}),
    );
    let reopen = row(
        "r",
        json!({"kind":"questionUpdate","from":"human","question":"q","status":"reopened"}),
    );
    let withdraw = row(
        "w",
        json!({"kind":"questionUpdate","question":"q","asker":"coder","prompt":"Go?","status":"withdrawn","reason":"done"}),
    );
    let replacement = row(
        "b",
        json!({"kind":"ask","question":"b","prompt":"Which?","replaces":"q","reason":"new"}),
    );
    let answer = row(
        "a",
        json!({"kind":"answer","from":"human","question":"b","text":"yes","note":"Now"}),
    );
    let project =
        |events: &[Event]| feed_model::group_feed_blocks(events, [], Some(&HashSet::new()), None);
    let partial = project(std::slice::from_ref(&dismiss));
    assert!(matches!(&partial[..], [FeedBlock::AskCard {
            question_id, event, outcome: Some(QuestionOutcome::Dismissed)
        }] if question_id == "q" && event.from == "coder" && event.payload["prompt"] == "Go?"));
    assert!(project(&[dismiss.clone(), reopen.clone()]).is_empty());
    assert!(
        matches!(&project(std::slice::from_ref(&withdraw))[..], [FeedBlock::AskCard {
            outcome: Some(QuestionOutcome::Withdrawn { reason }), ..
        }] if reason == "done")
    );
    assert!(matches!(
        &project(std::slice::from_ref(&answer))[..],
        [FeedBlock::MessageGroup { .. }]
    ));
    let events = [ask, dismiss, reopen, replacement, answer];
    for (count, expected) in [
        (1, Some(QuestionOutcome::Dismissed)),
        (2, Some(QuestionOutcome::Dismissed)),
        (3, None),
    ] {
        assert!(
            matches!(&project(&events[..count])[..], [FeedBlock::AskCard { event, outcome, .. }]
                if event.id == "q" && outcome == &expected)
        );
    }
    let blocks = project(&events);
    assert_eq!(blocks.len(), 2);
    let projection = feed_model::project_asks(&blocks);
    assert_eq!(
        projection.resolved_asks["q"],
        QuestionOutcome::Replaced {
            replacement: "b".into(),
            reason: "new".into()
        }
    );
    assert_eq!(
        projection.resolved_asks["b"],
        QuestionOutcome::Answered {
            choice: "yes".into(),
            note: Some("Now".into())
        }
    );
}

#[test]
fn remote_question_actions_require_host_support_and_exclude_concurrent_answers() {
    use feed::QuestionAction;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, store, fake) = setup();
    let workspace = workspace(window, &cx);
    let target = workspace.read_with(&cx, |ws, _| ws.client.target.clone());
    let access = crate::surfaces::front_page::RemoteAccess::new(target);
    let client = store.read_with(&cx, |store, _| store.client.clone());
    access.set_features(vec!["answer".into()]);
    workspace.update(&mut cx, |ws, cx| {
        ws.client = crate::surfaces::front_page::FrontPageClient::remote(client, access.clone());
        assert!(ws.remote_supports(&["answer"]));
        ws.submit_question("q1".into(), QuestionAction::Dismiss, cx);
        assert!(ws.submitting_asks.is_empty());
        access.set_features(vec![
            "answer".into(),
            "dismissQuestion".into(),
            "reopenQuestion".into(),
        ]);
        ws.submit_question("q1".into(), QuestionAction::Dismiss, cx);
        ws.answer_mission_question("q1".into(), "yes".into(), cx);
    });
    cx.run_until_parked();
    assert_eq!(fake.request_count("answer"), 0);
    assert_eq!(fake.request_count("dismissQuestion"), 1);
    assert_eq!(
        remote_test::action_trace(&fake, "dismissQuestion")[0]["question"],
        "q1"
    );
    let dismissed = entry(
        "d",
        serde_json::json!({
            "kind":"questionUpdate","question":"q1","from":"human",
            "status":"dismissed","asker":"coder","prompt":"Same prompt"
        }),
    );
    fake.emit(
        "remote/feed",
        serde_json::json!({
            "computer":"host","feed":{"mission":"remote-mission","entries":[dismissed]}
        }),
    );
    cx.run_until_parked();
    workspace.update(&mut cx, |ws, cx| {
        ws.submit_question("q1".into(), QuestionAction::Reopen, cx)
    });
    cx.run_until_parked();
    assert_eq!(fake.request_count("reopenQuestion"), 1);
    let answer = entry(
        "answer",
        serde_json::json!({
            "kind":"answer","question":"q2","from":"human","text":"yes"
        }),
    );
    fake.emit(
        "remote/feed",
        serde_json::json!({
            "computer":"host","feed":{"mission":"remote-mission","entries":[answer]}
        }),
    );
    cx.run_until_parked();
    workspace.read_with(&cx, |ws, _| {
        assert!(ws.feed_projection.resolved_asks.contains_key("q2"));
        assert!(!ws
            .feed_projection
            .feed_blocks
            .iter()
            .any(|block| matches!(block, FeedBlock::PendingAsk(q) if q.id == "q2")));
    });
    window
        .update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_mission_feed_never_reads_local_disk_or_fetches_remote_images() {
    use crate::ui::markdown::RemoteImageCache;

    let (_temp, cx, window, _store, fake) = setup();
    let ws = workspace(window, &cx);
    let msg = entry(
        "img-msg",
        serde_json::json!({
            "kind": "message",
            "text": "![HostShot](assets/shot.png)\n\n[![Remote](https://cdn.example/pic.png)](https://example.com/pic)\n"
        }),
    );
    fake.emit(
        "remote/feed",
        serde_json::json!({
            "computer": "host",
            "feed": { "mission": "remote-mission", "entries": [msg] }
        }),
    );
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();

    assert!(
        visual.debug_bounds("COMPACT_MD_IMAGE_CHIP").is_some(),
        "remote mission renders kFV8z chips for local and remote Markdown images"
    );
    assert!(
        visual.debug_bounds("COMPACT_MD_IMAGE").is_none(),
        "remote mission must never load local host images inline from disk"
    );
    ws.read_with(&visual, |ws, _| {
        assert_eq!(
            ws.feed_local_images.borrow().read_count,
            0,
            "remote mission must perform zero files_read disk reads"
        );
    });
    assert_eq!(
        visual.read(|cx| cx
            .try_global::<RemoteImageCache>()
            .map_or(0, |cache| cache.fetch_attempts())),
        0,
        "remote mission must perform zero remote HTTPS fetches"
    );
    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

fn setup_with_attachments() -> (
    tempfile::TempDir,
    TestAppContext,
    gpui::WindowHandle<NativeRoot>,
    Entity<AppStore>,
    Arc<Fake>,
) {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
    remote_test::enable_mission_attachments(&fake);
    fake.set_overview(overview());
    let window = remote_test::add_window(&mut cx, &store, temp.path(), "remote-mission-tests");
    window
        .update(&mut cx, |root, window, cx| {
            remote_test::choose_host(root, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
        })
        .unwrap();
    cx.run_until_parked();
    (temp, cx, window, store, fake)
}

#[test]
fn remote_mission_composer_attachments_limits_upload_progress_cancel_and_retry() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, cx, window, _, fake) = setup_with_attachments();
    cx.update(|cx| {
        crate::keymap::install_bindings(cx, &Default::default(), Default::default(), false)
    });
    let ws = workspace(window, &cx);

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1280.), px(900.)));
    visual.run_until_parked();

    ws.read_with(&visual, |ws, _| {
        assert!(ws.supports_remote_feed_send_attachments());
        assert!(ws.supports_remote_feed_view_attachments());
    });

    // 1. Native paste PNG screenshot + drag-drop file -> tray has image + "Copied to host" file chip.
    let log_path = temp.path().join("trace.log");
    std::fs::write(&log_path, b"log line 1\nlog line 2\n").unwrap();
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.composer_input.read(cx).focus_handle().focus(window, cx);
        });
    });
    visual.run_until_parked();
    visual.write_to_clipboard(gpui::ClipboardItem::new_image(&gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        runner_core::attachments::test_png_rgba(16, 12, [40, 120, 220, 255]),
    )));
    visual.dispatch_action(Paste);
    visual.run_until_parked();
    let wait_items = |visual: &mut VisualTestContext, expected: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while ws.read_with(visual, |ws, _| ws.composer.items.len()) != expected {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {expected} composer items"
            );
            visual.run_until_parked();
            std::thread::yield_now();
        }
    };
    wait_items(&mut visual, 1);

    // File list takes precedence over text when pasting copied files.
    let mut clipboard = gpui::ClipboardItem::new_string("should-not-paste-as-text".into());
    clipboard
        .entries
        .push(gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
            [log_path.clone()].into_iter().collect(),
        )));
    visual.write_to_clipboard(clipboard);
    visual.dispatch_action(Paste);
    wait_items(&mut visual, 2);

    let pasted_temp_path = ws.read_with(&visual, |ws, cx| {
        assert_eq!(ws.composer_input.read(cx).text(), "");
        assert!(ws.composer.errors.is_empty());
        assert!(ws.composer.items[0].source.require_image);
        assert_eq!(ws.composer.items[1].source.name, "trace.log");
        assert_eq!(ws.composer.items[1].bytes, 22);
        ws.composer.items[0].source.path.clone()
    });
    assert!(pasted_temp_path.is_file());
    assert!(visual.debug_bounds("MISSION_FILE_SUFFIX").is_some());

    // 2. Preflight rejections: directory, corrupt PNG, > 10 MiB file, 9 items -> named inline errors, 0 upload calls.
    let bad_png = temp.path().join("corrupt.png");
    std::fs::write(&bad_png, b"not png bytes").unwrap();
    let big_file = temp.path().join("oversize.bin");
    std::fs::File::create(&big_file)
        .unwrap()
        .set_len(runner_core::attachments::MAX_UPLOAD_FILE_BYTES + 1)
        .unwrap();
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.drop_attachments(
                &gpui::ExternalPaths(
                    [temp.path().to_path_buf(), bad_png.clone(), big_file.clone()]
                        .into_iter()
                        .collect(),
                ),
                window,
                cx,
            );
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| ws.composer.errors.len()) < 3 {
        assert!(
            std::time::Instant::now() < deadline,
            "expected 3 preflight rejection errors"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    ws.read_with(&visual, |ws, _| {
        assert_eq!(ws.composer.items.len(), 2);
        assert_eq!(ws.composer.errors.len(), 3);
    });
    assert!(fake.mission_upload_calls().is_empty());

    // 3. Inline upload progress hairline, Cancel replacing Send, and calm draft restore on cancel.
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.composer.errors.clear();
            ws.composer.targets = vec!["coder".into()];
            ws.composer_input
                .update(cx, |input, cx| input.reset("check logs", cx));
            let _ = window;
            cx.notify();
        });
    });
    let (entered_rx, release_tx) = fake.gate_mission_upload();
    fake.queue_mission_upload_result(Err(runner_core::protocol::ClientError::upload(
        runner_core::attachments::RemoteUploadError::Cancelled,
    )));
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.post_mission_composer(
                ComposerPost {
                    text: "check logs".into(),
                    to: runner_core::Recipients::new(vec!["coder".into()]),
                },
                window,
                cx,
            );
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while entered_rx.try_recv().is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "remote_mission_post_attachments must enter fake transport"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    let call0 = fake.mission_upload_calls()[0].clone();
    assert_eq!(call0.computer, "host");
    assert_eq!(call0.mission, "remote-mission");
    assert_eq!(call0.to, ["coder"]);
    assert_eq!(call0.text, "check logs");
    assert_eq!(call0.files.len(), 2);
    assert!(call0.files.iter().all(|(_, _, exists)| *exists));
    let op_id = call0.op_id;
    ws.read_with(&visual, |ws, _| {
        let upload = ws.composer.upload.as_ref().expect("active upload state");
        assert_eq!(upload.sent_bytes, 0);
        assert_eq!(upload.completed_items, 0);
        assert!(!upload.committing);
    });

    fake.emit(
        "remote/mission-upload-progress",
        serde_json::to_value(runner_core::remote::RemoteMissionUploadProgress {
            op_id: op_id.clone(),
            computer: "host".into(),
            mission: "remote-mission".into(),
            completed_items: 1,
            total_items: 2,
            sent_bytes: 512,
            total_bytes: 1024,
            committing: false,
        })
        .unwrap(),
    );
    visual.run_until_parked();

    ws.read_with(&visual, |ws, _| {
        let upload = ws.composer.upload.as_ref().expect("active upload state");
        assert_eq!(upload.sent_bytes, 512);
        assert_eq!(upload.total_bytes, 1024);
        assert_eq!(upload.completed_items, 1);
        assert_eq!(upload.total_items, 2);
        assert!(!upload.committing);
    });
    assert!(visual.debug_bounds("MISSION_UPLOAD_PROGRESS_BAR").is_some());
    assert!(visual.debug_bounds("MISSION_UPLOAD_STATUS").is_some());
    let cancel_bounds = visual
        .debug_bounds("MISSION_COMPOSER_CANCEL")
        .expect("Cancel button must replace Send while uploading");
    assert!(
        visual.debug_bounds("MISSION_FILE_REMOVE").is_none(),
        "tray remove buttons must be hidden/locked while uploading"
    );

    // Clicking Cancel requests remote_mission_post_cancel(op_id).
    visual.simulate_click(cancel_bounds.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while fake.mission_upload_cancels().is_empty() {
        assert!(std::time::Instant::now() < deadline, "cancel RPC must fire");
        visual.run_until_parked();
        std::thread::yield_now();
    }
    assert_eq!(fake.mission_upload_cancels()[0], op_id);
    release_tx.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| ws.composer.posting) {
        assert!(
            std::time::Instant::now() < deadline,
            "cancelled upload must finish"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    ws.read_with(&visual, |ws, cx| {
        assert!(ws.composer.upload.is_none());
        assert_eq!(ws.composer_input.read(cx).text(), "check logs");
        assert_eq!(ws.composer.targets, ["coder"]);
        assert_eq!(ws.composer.items.len(), 2);
        assert!(
            ws.composer.errors.is_empty(),
            "user cancel must restore editable draft calmly without error"
        );
    });
    assert!(
        pasted_temp_path.is_file(),
        "cancelled upload must retain pasted PNG for retry"
    );

    // 4. Failure (PostUnconfirmed) preserves full draft + shows inline error; 1-click retry succeeds and cleans temp PNG.
    fake.queue_mission_upload_result(Err(runner_core::protocol::ClientError::upload(
        runner_core::attachments::RemoteUploadError::PostUnconfirmed,
    )));
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.post_mission_composer(
                ComposerPost {
                    text: "check logs".into(),
                    to: runner_core::Recipients::new(vec!["coder".into()]),
                },
                window,
                cx,
            );
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| ws.composer.posting) {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    ws.read_with(&visual, |ws, cx| {
        assert_eq!(ws.composer_input.read(cx).text(), "check logs");
        assert_eq!(ws.composer.targets, ["coder"]);
        assert_eq!(ws.composer.items.len(), 2);
        assert_eq!(
            ws.composer.errors,
            [crate::i18n::text("mission.upload_post_unconfirmed")]
        );
    });

    // Draft survives switching away to remote tab and back (RemoteMissionSnapshot isolation).
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("remote-tab".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    let ws = workspace(window, &visual);
    ws.read_with(&visual, |ws, cx| {
        assert_eq!(ws.composer_input.read(cx).text(), "check logs");
        assert_eq!(ws.composer.targets, ["coder"]);
        assert_eq!(ws.composer.items.len(), 2);
    });

    // 1-click retry transitions to committing: true (which disables Cancel), then succeeds and cleans temp PNG.
    let (commit_in, commit_rel) = fake.gate_mission_upload();
    fake.queue_mission_upload_result(Ok(()));
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.post_mission_composer(
                ComposerPost {
                    text: "check logs".into(),
                    to: runner_core::Recipients::new(vec!["coder".into()]),
                },
                window,
                cx,
            );
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while commit_in.try_recv().is_err() {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    let commit_op_id = fake.mission_upload_calls().last().unwrap().op_id.clone();
    fake.emit(
        "remote/mission-upload-progress",
        serde_json::to_value(runner_core::remote::RemoteMissionUploadProgress {
            op_id: commit_op_id,
            computer: "host".into(),
            mission: "remote-mission".into(),
            completed_items: 2,
            total_items: 2,
            sent_bytes: 1024,
            total_bytes: 1024,
            committing: true,
        })
        .unwrap(),
    );
    visual.run_until_parked();
    ws.read_with(&visual, |ws, _| {
        let upload = ws
            .composer
            .upload
            .as_ref()
            .expect("committing upload state");
        assert!(upload.committing);
        assert_eq!(upload.completed_items, 2);
        assert_eq!(upload.sent_bytes, 1024);
    });
    let cancel_count_before = fake.mission_upload_cancels().len();
    let disabled_cancel = visual
        .debug_bounds("MISSION_COMPOSER_CANCEL")
        .expect("Cancel control stays visible but disabled during commit");
    visual.simulate_click(disabled_cancel.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        fake.mission_upload_cancels().len(),
        cancel_count_before,
        "clicking disabled Cancel while committing must not dispatch remote_mission_post_cancel"
    );
    commit_rel.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| ws.composer.posting) {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    ws.read_with(&visual, |ws, cx| {
        assert_eq!(ws.composer_input.read(cx).text(), "");
        assert!(ws.composer.items.is_empty());
        assert!(ws.composer.targets.is_empty());
        assert!(ws.composer.errors.is_empty());
    });
    assert!(
        !pasted_temp_path.exists(),
        "confirmed send must clean up private pasted PNG temp file"
    );
    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_mission_feed_thumbnails_viewer_save_missing_and_themes() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, cx, window, _, fake) = setup_with_attachments();
    cx.update(|cx| {
        crate::keymap::install_bindings(cx, &Default::default(), Default::default(), false)
    });

    let ws = workspace(window, &cx);
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1400.), px(960.)));
    visual.run_until_parked();

    // Prepare fake cached thumbnail and full-resolution original files on disk.
    let thumb_path = temp.path().join("thumb-0.png");
    let orig_path = temp.path().join("orig-0.png");
    let orig_bytes = runner_core::attachments::test_png_rgba(800, 400, [30, 180, 90, 255]);
    std::fs::write(
        &thumb_path,
        runner_core::attachments::test_png_rgba(240, 120, [30, 180, 90, 255]),
    )
    .unwrap();
    std::fs::write(&orig_path, &orig_bytes).unwrap();

    // Gate thumbnail 0 so we can observe reserved aspect ratio while loading; fail thumbnail 1 first.
    let (thumb0_in, thumb0_rel) =
        fake.gate_attachment_fetch(0, runner_core::remote::RemoteAttachmentVariant::Thumbnail);
    fake.queue_attachment_fetch_result(
        0,
        runner_core::remote::RemoteAttachmentVariant::Thumbnail,
        Ok(runner_core::remote::RemoteAttachmentFile {
            path: thumb_path.clone(),
            media_type: Some("image/png".into()),
            bytes: std::fs::metadata(&thumb_path).unwrap().len(),
        }),
    );
    fake.queue_attachment_fetch_result(
        1,
        runner_core::remote::RemoteAttachmentVariant::Thumbnail,
        Err(runner_core::protocol::ClientError::msg(
            "Transient thumbnail failure",
        )),
    );

    // Emit Feed entry with 2 visible images, 1 regular file, and 1 missing host file (no host paths!).
    let feed_msg = entry(
        "att-msg",
        serde_json::json!({
            "kind": "message",
            "text": "Review evidence",
            "attachmentCount": 4,
            "attachments": [
                {
                    "index": 0,
                    "kind": "image",
                    "name": "wide.png",
                    "bytes": orig_bytes.len(),
                    "mediaType": "image/png",
                    "width": 800,
                    "height": 400,
                    "missing": false
                },
                {
                    "index": 1,
                    "kind": "image",
                    "name": "square.png",
                    "bytes": 1200,
                    "mediaType": "image/png",
                    "width": 400,
                    "height": 400,
                    "missing": false
                },
                {
                    "index": 2,
                    "kind": "file",
                    "name": "report.log",
                    "bytes": 4096,
                    "missing": false
                },
                {
                    "index": 3,
                    "kind": "file",
                    "name": "deleted.log",
                    "bytes": 128,
                    "missing": true
                }
            ]
        }),
    );
    fake.emit(
        "remote/feed",
        serde_json::json!({
            "computer": "host",
            "feed": { "mission": "remote-mission", "entries": [feed_msg] }
        }),
    );
    visual.run_until_parked();

    // 1. Thumbnail 0 is loading with reserved aspect ratio 240x120; thumbnail 1 failed -> retry tile.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while thumb0_in.try_recv().is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "thumbnail 0 auto-fetch must start"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    let loading_bounds = visual
        .debug_bounds("MISSION_REMOTE_THUMB_LOADING 0")
        .expect("loading thumbnail 0 tile must render");
    assert!((loading_bounds.size.width - px(240.)).abs() < px(2.));
    assert!((loading_bounds.size.height - px(120.)).abs() < px(2.));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while visual
        .debug_bounds("MISSION_REMOTE_THUMB_RETRY 1")
        .is_none()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "failed thumbnail 1 must show retry tile"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }

    // Release thumbnail 0 -> ready tile appears; click retry on thumbnail 1 -> succeeds.
    thumb0_rel.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 0").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "thumbnail 0 must transition to ready"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }

    fake.queue_attachment_fetch_result(
        1,
        runner_core::remote::RemoteAttachmentVariant::Thumbnail,
        Ok(runner_core::remote::RemoteAttachmentFile {
            path: thumb_path.clone(),
            media_type: Some("image/png".into()),
            bytes: std::fs::metadata(&thumb_path).unwrap().len(),
        }),
    );
    let retry_bounds = visual.debug_bounds("MISSION_REMOTE_THUMB_RETRY 1").unwrap();
    visual.simulate_click(retry_bounds.center(), gpui::Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 1").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "retry must load thumbnail 1"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }

    // 2. Click thumbnail 0 -> opens full-size viewer with thumbnail first, loading indicator while original fetches,
    //    then upgrades seamlessly with Save image… (not Show in Finder) and saves atomically.
    let (orig_in, orig_rel) =
        fake.gate_attachment_fetch(0, runner_core::remote::RemoteAttachmentVariant::Original);
    fake.queue_attachment_fetch_result(
        0,
        runner_core::remote::RemoteAttachmentVariant::Original,
        Ok(runner_core::remote::RemoteAttachmentFile {
            path: orig_path.clone(),
            media_type: Some("image/png".into()),
            bytes: orig_bytes.len() as u64,
        }),
    );
    let img0_bounds = visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 0").unwrap();
    visual.simulate_click(img0_bounds.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while orig_in.try_recv().is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "viewer must fetch Original variant"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    let fetch_calls = fake.attachment_fetch_calls();
    assert!(fetch_calls.iter().any(|c| {
        c.computer == "host"
            && c.mission == "remote-mission"
            && c.event_id == "att-msg"
            && c.index == 0
            && c.variant == runner_core::remote::RemoteAttachmentVariant::Original
            && !c.op_id.is_empty()
    }));
    assert!(visual.debug_bounds("MISSION_ATTACHMENT_VIEWER 0").is_some());
    assert!(visual
        .debug_bounds("MISSION_VIEWER_LOADING_ORIGINAL")
        .is_some());
    assert!(visual.debug_bounds("MISSION_IMAGE_SAVE").is_some());

    orig_rel.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while visual
        .debug_bounds("MISSION_VIEWER_LOADING_ORIGINAL")
        .is_some()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "viewer must finish upgrading to original"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }

    // Save image… copies cached original via native save dialog and shows RevealFile toast.
    let saved_img_dest = temp.path().join("saved-wide.png");
    let saved_img_select = saved_img_dest.clone();
    let save_img_btn = visual.debug_bounds("MISSION_IMAGE_SAVE").unwrap();
    visual.simulate_click(save_img_btn.center(), gpui::Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !visual.did_prompt_for_new_path() {
        assert!(
            std::time::Instant::now() < deadline,
            "Save image… must prompt for path"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    visual.simulate_new_path_selection(move |_| Some(saved_img_select.clone()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !saved_img_dest.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "saved image must be written to disk"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    assert_eq!(std::fs::read(&saved_img_dest).unwrap(), orig_bytes);
    window
        .read_with(&visual, |root, _| {
            let toast = root
                .toasts
                .active()
                .expect("save image must show completion toast");
            assert_eq!(
                toast.action,
                Some(crate::toast::ToastAction::reveal_file(
                    saved_img_dest.clone()
                ))
            );
        })
        .unwrap();

    // Escape closes viewer cleanly.
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("MISSION_ATTACHMENT_VIEWER 0").is_none());

    // 3. Remote file Save chip -> native save dialog -> inline progress + cancel -> retry succeeds.
    let (save_in, save_rel) = fake.gate_attachment_save();
    fake.queue_attachment_save_result(Err(runner_core::protocol::ClientError::msg("Cancelled")));
    let file_save_bounds = visual
        .debug_bounds("MISSION_REMOTE_FILE_SAVE 2")
        .expect("remote file Save chip must render");
    visual.simulate_click(file_save_bounds.center(), gpui::Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !visual.did_prompt_for_new_path() {
        assert!(
            std::time::Instant::now() < deadline,
            "Save chip must prompt for path"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    let save_dest = temp.path().join("saved-report.log");
    let save_dest_select = save_dest.clone();
    visual.simulate_new_path_selection(move |_| Some(save_dest_select.clone()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while save_in.try_recv().is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "remote_mission_attachment_save must start"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    let save_call = fake.attachment_save_calls()[0].clone();
    assert_eq!(save_call.computer, "host");
    assert_eq!(save_call.mission, "remote-mission");
    assert_eq!(save_call.event_id, "att-msg");
    assert_eq!(save_call.index, 2);
    assert_eq!(save_call.dest_path, save_dest);
    let dl_op_id = save_call.op_id;
    let dl_key = super::attachment_view::RemoteAttachmentKey {
        computer: "host".into(),
        mission: "remote-mission".into(),
        event_id: "att-msg".into(),
        index: 2,
    };
    ws.read_with(&visual, |ws, _| {
        assert_eq!(
            ws.feed_attachments
                .remote_download_progress_for_test(&dl_key),
            Some((0, 4096))
        );
    });
    fake.emit(
        "remote/attachment-download-progress",
        serde_json::to_value(runner_core::remote::RemoteAttachmentDownloadProgress {
            op_id: dl_op_id.clone(),
            computer: "host".into(),
            mission: "remote-mission".into(),
            event_id: "att-msg".into(),
            index: 2,
            received_bytes: 2048,
            total_bytes: 4096,
        })
        .unwrap(),
    );
    visual.run_until_parked();
    ws.read_with(&visual, |ws, _| {
        assert_eq!(
            ws.feed_attachments
                .remote_download_progress_for_test(&dl_key),
            Some((2048, 4096))
        );
    });
    assert!(visual
        .debug_bounds("MISSION_REMOTE_FILE_DOWNLOADING 2")
        .is_some());
    let dl_cancel = visual
        .debug_bounds("MISSION_REMOTE_FILE_CANCEL")
        .expect("downloading file chip must render cancel ×");
    visual.simulate_click(dl_cancel.center(), gpui::Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while fake.attachment_cancels().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "download cancel RPC must fire"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    assert_eq!(fake.attachment_cancels()[0], dl_op_id);
    save_rel.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while visual.debug_bounds("MISSION_REMOTE_FILE_SAVE 2").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "cancelled download must restore Save chip"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }

    // 4. Verify both Dark and Runner Light themes render remote attachments cleanly.
    for variant in [
        runner_app::theme::ThemeVariant::Carbon,
        runner_app::theme::ThemeVariant::RunnerLight,
    ] {
        visual.update(|_, cx| {
            runner_app::theme::set_active_variant(variant);
            ws.update(cx, |_, cx| cx.notify());
        });
        visual.run_until_parked();
        assert!(visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 0").is_some());
        assert!(visual.debug_bounds("MISSION_REMOTE_FILE_SAVE 2").is_some());
    }

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_mission_attachment_post_survives_reconnect_parked_draft_and_host_switch() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, cx, window, store, fake) = setup_with_attachments();
    let mut two_missions = overview();
    let mut second = two_missions.missions[0].clone();
    second.id = "remote-mission-2".into();
    second.title = "Second mission".into();
    two_missions.missions.push(second);
    fake.set_overview(two_missions.clone());
    cx.run_until_parked();

    let ws = workspace(window, &cx);
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1280.), px(900.)));
    visual.run_until_parked();

    let note_path = temp.path().join("notes.txt");
    std::fs::write(&note_path, b"important trace").unwrap();

    // Case A: Connection invalidation / same-host reconnect during active attachment upload
    // keeps composer locked, rejects duplicate sends, and delivers PostUnconfirmed preserving draft.
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.drop_attachments(
                &gpui::ExternalPaths([note_path.clone()].into_iter().collect()),
                window,
                cx,
            );
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| ws.composer.items.len()) != 1 {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    visual.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.composer.targets = vec!["coder".into()];
            ws.composer_input
                .update(cx, |input, cx| input.reset("hold across reconnect", cx));
            cx.notify();
        });
    });

    let (in_a, rel_a) = fake.gate_mission_upload();
    fake.queue_mission_upload_result(Err(runner_core::protocol::ClientError::upload(
        runner_core::attachments::RemoteUploadError::PostUnconfirmed,
    )));
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.post_mission_composer(
                ComposerPost {
                    text: "hold across reconnect".into(),
                    to: runner_core::Recipients::new(vec!["coder".into()]),
                },
                window,
                cx,
            );
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while in_a.try_recv().is_err() {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }

    // Invalidate capabilities and push overview (triggers same-host target_changed).
    visual.update(|_, cx| {
        let clients = store.read(cx).remote_clients.clone();
        clients.update(cx, |clients, cx| {
            clients.invalidate_capabilities("host");
            cx.notify();
        });
    });
    fake.set_overview(two_missions.clone());
    visual.run_until_parked();

    ws.read_with(&visual, |ws, _| {
        assert!(
            ws.composer.posting && ws.composer.upload.is_some(),
            "same-host reconnect must keep active attachment upload locked"
        );
    });
    // Duplicate submission while locked must be ignored.
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.post_mission_composer(
                ComposerPost {
                    text: "hold across reconnect".into(),
                    to: runner_core::Recipients::new(vec!["coder".into()]),
                },
                window,
                cx,
            );
        });
    });
    visual.run_until_parked();
    assert_eq!(fake.mission_upload_calls().len(), 1);

    rel_a.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| ws.composer.posting) {
        assert!(
            std::time::Instant::now() < deadline,
            "upload completion after reconnect must not be dropped"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    ws.read_with(&visual, |ws, cx| {
        assert!(ws.composer.upload.is_none());
        assert_eq!(ws.composer_input.read(cx).text(), "hold across reconnect");
        assert_eq!(ws.composer.targets, ["coder"]);
        assert_eq!(ws.composer.items.len(), 1);
        assert_eq!(
            ws.composer.errors,
            [crate::i18n::text("mission.upload_post_unconfirmed")]
        );
    });

    // Case B: Parked mission draft + connection invalidation resolves cleanly on Ok(()).
    let (in_b, rel_b) = fake.gate_mission_upload();
    fake.queue_mission_upload_result(Ok(()));
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.post_mission_composer(
                ComposerPost {
                    text: "hold across reconnect".into(),
                    to: runner_core::Recipients::new(vec!["coder".into()]),
                },
                window,
                cx,
            );
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while in_b.try_recv().is_err() {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission-2".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    visual.update(|_, cx| {
        let clients = store.read(cx).remote_clients.clone();
        clients.update(cx, |clients, cx| {
            clients.invalidate_capabilities("host");
            cx.notify();
        });
    });
    fake.set_overview(two_missions.clone());
    visual.run_until_parked();
    rel_b.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| ws.drafts.contains_key("remote-mission")) {
        assert!(
            std::time::Instant::now() < deadline,
            "confirmed upload on parked draft must clear draft even after connection invalidation"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    window
        .update(&mut visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx);
        })
        .unwrap();
    visual.run_until_parked();
    ws.read_with(&visual, |ws, cx| {
        assert!(!ws.composer.posting);
        assert!(ws.composer.items.is_empty());
        assert_eq!(ws.composer_input.read(cx).text(), "");
    });

    // Case C: snapshot_remote_state / restore_remote_state across switching to local workspace and back:
    // (1) preparing = true is sanitized to false; (2) in-flight upload completing while on local workspace
    // updates the saved snapshot and restores cleanly with PostUnconfirmed and preserved draft.
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.drop_attachments(
                &gpui::ExternalPaths([note_path.clone()].into_iter().collect()),
                window,
                cx,
            );
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| ws.composer.items.len()) != 1 {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    visual.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.composer.preparing = true;
            ws.composer_input
                .update(cx, |input, cx| input.reset("switch host draft", cx));
            cx.notify();
        });
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.return_to_this_computer(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            remote_test::choose_host(root, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let ws = workspace(window, &visual);
    ws.read_with(&visual, |ws, cx| {
        assert!(
            !ws.composer.preparing,
            "restored snapshot must clear transient preparing flag"
        );
        assert_eq!(ws.composer_input.read(cx).text(), "switch host draft");
        assert_eq!(ws.composer.items.len(), 1);
    });

    let (in_c, rel_c) = fake.gate_mission_upload();
    fake.queue_mission_upload_result(Err(runner_core::protocol::ClientError::upload(
        runner_core::attachments::RemoteUploadError::PostUnconfirmed,
    )));
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.post_mission_composer(
                ComposerPost {
                    text: "switch host draft".into(),
                    to: Default::default(),
                },
                window,
                cx,
            );
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while in_c.try_recv().is_err() {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }

    // Leave host completely so MissionWorkspace is destroyed and state lives only in RemoteSelection.mission_state.
    window
        .update(&mut visual, |root, window, cx| {
            root.return_to_this_computer(window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    rel_c.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while window
        .read_with(&visual, |root, _| {
            root.remote_client
                .ui
                .selections
                .get("host")
                .and_then(|sel| sel.mission_state.as_ref())
                .and_then(|snap| snap.drafts.get("remote-mission"))
                .is_some_and(|draft| draft.posting)
        })
        .unwrap()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "saved RemoteMissionSnapshot must receive upload outcome while user is on another host"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }

    window
        .update(&mut visual, |root, window, cx| {
            remote_test::choose_host(root, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let ws = workspace(window, &visual);
    ws.read_with(&visual, |ws, cx| {
        assert!(!ws.composer.posting);
        assert!(ws.composer.upload.is_none());
        assert_eq!(ws.composer_input.read(cx).text(), "switch host draft");
        assert_eq!(ws.composer.items.len(), 1);
        assert_eq!(
            ws.composer.errors,
            [crate::i18n::text("mission.upload_post_unconfirmed")]
        );
    });

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_mission_thumbnails_bounded_reconnect_and_viewer_original_error() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, cx, window, store, fake) = setup_with_attachments();
    let ws = workspace(window, &cx);
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1400.), px(960.)));
    visual.run_until_parked();

    let thumb_path = temp.path().join("thumb-bounded.png");
    let orig_a_path = temp.path().join("orig-a.png");
    let orig_b_path = temp.path().join("orig-b.png");
    std::fs::write(
        &thumb_path,
        runner_core::attachments::test_png_rgba(120, 120, [20, 140, 220, 255]),
    )
    .unwrap();
    std::fs::write(
        &orig_a_path,
        runner_core::attachments::test_png_rgba(400, 400, [220, 40, 40, 255]),
    )
    .unwrap();
    std::fs::write(
        &orig_b_path,
        runner_core::attachments::test_png_rgba(400, 400, [40, 220, 80, 255]),
    )
    .unwrap();
    let thumb_len = std::fs::metadata(&thumb_path).unwrap().len();
    let orig_a_len = std::fs::metadata(&orig_a_path).unwrap().len();
    let orig_b_len = std::fs::metadata(&orig_b_path).unwrap().len();

    // Case A: 4 visible thumbnails dispatch at most 3 concurrent RPCs until a slot frees.
    let mut gates = Vec::new();
    for idx in 0..4u32 {
        gates.push(
            fake.gate_attachment_fetch(
                idx,
                runner_core::remote::RemoteAttachmentVariant::Thumbnail,
            ),
        );
        fake.queue_attachment_fetch_result(
            idx,
            runner_core::remote::RemoteAttachmentVariant::Thumbnail,
            Ok(runner_core::remote::RemoteAttachmentFile {
                path: thumb_path.clone(),
                media_type: Some("image/png".into()),
                bytes: thumb_len,
            }),
        );
    }

    let items: Vec<serde_json::Value> = (0..4)
        .map(|idx| {
            serde_json::json!({
                "index": idx,
                "kind": "image",
                "name": format!("img-{idx}.png"),
                "bytes": 1000,
                "mediaType": "image/png",
                "width": 200,
                "height": 200,
                "missing": false
            })
        })
        .collect();
    let msg = entry(
        "four-imgs",
        serde_json::json!({
            "kind": "message",
            "text": "gallery",
            "attachmentCount": 4,
            "attachments": items
        }),
    );
    fake.emit(
        "remote/feed",
        serde_json::json!({
            "computer": "host",
            "feed": { "mission": "remote-mission", "entries": [msg] }
        }),
    );
    visual.run_until_parked();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while fake.attachment_fetch_calls().len() < 3 {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    visual.run_until_parked();
    assert_eq!(
        fake.attachment_fetch_calls().len(),
        3,
        "client thumbnail dispatch must stay bounded at 3 concurrent fetches"
    );

    // Release thumbnail 0 -> slot frees -> 4th thumbnail starts automatically.
    gates[0].1.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 0").is_none()
        || fake.attachment_fetch_calls().len() < 4
    {
        assert!(
            std::time::Instant::now() < deadline,
            "completing one thumbnail must render it and dispatch the 4th queued thumbnail"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }

    // Case B: Same-mission reconnect cancels stale pending thumbnails (preserving ready thumbnail 0)
    // and re-fetches remaining visible thumbnails cleanly instead of stranding them in Loading.
    let pending_thumb_ops: Vec<String> = fake
        .attachment_fetch_calls()
        .into_iter()
        .filter(|call| {
            call.variant == runner_core::remote::RemoteAttachmentVariant::Thumbnail
                && call.index != 0
        })
        .map(|call| call.op_id)
        .collect();
    assert_eq!(pending_thumb_ops.len(), 3);
    for idx in 1..4u32 {
        fake.queue_attachment_fetch_result(
            idx,
            runner_core::remote::RemoteAttachmentVariant::Thumbnail,
            Ok(runner_core::remote::RemoteAttachmentFile {
                path: thumb_path.clone(),
                media_type: Some("image/png".into()),
                bytes: thumb_len,
            }),
        );
    }
    visual.update(|_, cx| {
        let clients = store.read(cx).remote_clients.clone();
        clients.update(cx, |clients, cx| {
            clients.invalidate_capabilities("host");
            cx.notify();
        });
    });
    fake.set_overview(overview());
    visual.run_until_parked();

    // Release old parked gates so old worker threads exit cleanly.
    for (_, rel) in gates.into_iter().skip(1) {
        let _ = rel.send(());
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 1").is_none()
        || visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 3").is_none()
        || !pending_thumb_ops
            .iter()
            .all(|op| fake.attachment_cancels().contains(op))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "reconnect must cancel obsolete thumbnail op_ids and finish fetching visible thumbnails"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    assert!(
        visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 0").is_some(),
        "ready thumbnail 0 must survive reconnect"
    );

    // Case C: Viewer A -> B -> A ignores stale op_id from first A (deterministically ordered),
    // displays MISSION_VIEWER_ORIGINAL_ERROR + Retry alongside the thumbnail canvas, and Retry upgrades.
    let (orig0_first_in, orig0_first_rel) =
        fake.gate_attachment_fetch(0, runner_core::remote::RemoteAttachmentVariant::Original);
    fake.queue_attachment_fetch_result(
        0,
        runner_core::remote::RemoteAttachmentVariant::Original,
        Ok(runner_core::remote::RemoteAttachmentFile {
            path: orig_a_path.clone(),
            media_type: Some("image/png".into()),
            bytes: orig_a_len,
        }),
    );
    fake.queue_attachment_fetch_result(
        1,
        runner_core::remote::RemoteAttachmentVariant::Original,
        Ok(runner_core::remote::RemoteAttachmentFile {
            path: orig_b_path.clone(),
            media_type: Some("image/png".into()),
            bytes: orig_b_len,
        }),
    );
    let (orig0_second_in, orig0_second_rel) =
        fake.gate_attachment_fetch(0, runner_core::remote::RemoteAttachmentVariant::Original);
    fake.queue_attachment_fetch_result(
        0,
        runner_core::remote::RemoteAttachmentVariant::Original,
        Err(runner_core::protocol::ClientError::msg(
            "Transient host read error",
        )),
    );

    let img0 = visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 0").unwrap();
    visual.simulate_click(img0.center(), gpui::Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while orig0_first_in.try_recv().is_err() {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }

    // Navigate viewer A (0) -> B (1) -> A (0) via right/left arrows.
    visual.simulate_keystrokes("right");
    visual.run_until_parked();
    visual.simulate_keystrokes("left");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while orig0_second_in.try_recv().is_err() {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    // Wait for B's callback (if not already completed) and ensure thumbnail canvas is installed for A
    // before testing stale A completion and active A error.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| {
        ws.feed_attachments.viewer_canvas_for_test().is_none()
            || ws.feed_attachments.viewer_original_callbacks_for_test() < 1
    }) {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }

    // Release STALE first A fetch (returns Ok(orig_a_path)) and wait deterministically for its GPUI callback.
    let callbacks_before_stale = ws.read_with(&visual, |ws, _| {
        ws.feed_attachments.viewer_original_callbacks_for_test()
    });
    orig0_first_rel.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| {
        ws.feed_attachments.viewer_original_callbacks_for_test() <= callbacks_before_stale
    }) {
        assert!(
            std::time::Instant::now() < deadline,
            "stale first A callback must run before asserting op_id rejection"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    ws.read_with(&visual, |ws, _| {
        assert!(
            ws.feed_attachments
                .viewer_original_path_for_test()
                .is_none(),
            "stale A -> B -> A original completion must be ignored by op_id check"
        );
    });
    assert!(visual
        .debug_bounds("MISSION_VIEWER_LOADING_ORIGINAL")
        .is_some());

    // Release active second A fetch (returns Err) -> shows MISSION_VIEWER_ORIGINAL_ERROR + Retry alongside thumbnail canvas.
    orig0_second_rel.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while visual
        .debug_bounds("MISSION_VIEWER_ORIGINAL_ERROR")
        .is_none()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "original fetch failure must surface visible error even when thumbnail canvas is present"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    ws.read_with(&visual, |ws, _| {
        assert!(ws.feed_attachments.viewer_canvas_for_test().is_some());
        assert!(ws
            .feed_attachments
            .viewer_original_path_for_test()
            .is_none());
    });

    // Click Retry -> succeeds and upgrades to full original.
    fake.queue_attachment_fetch_result(
        0,
        runner_core::remote::RemoteAttachmentVariant::Original,
        Ok(runner_core::remote::RemoteAttachmentFile {
            path: orig_a_path.clone(),
            media_type: Some("image/png".into()),
            bytes: orig_a_len,
        }),
    );
    let retry_btn = visual
        .debug_bounds("MISSION_VIEWER_ORIGINAL_RETRY")
        .expect("viewer original error must include inline Retry control");
    visual.simulate_click(retry_btn.center(), gpui::Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| {
        ws.feed_attachments.viewer_original_path_for_test() != Some(orig_a_path.clone())
    }) {
        assert!(
            std::time::Instant::now() < deadline,
            "viewer Retry must fetch and upgrade to full original"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    assert!(visual
        .debug_bounds("MISSION_VIEWER_ORIGINAL_ERROR")
        .is_none());

    // Case D: Reconnect while a full-size original fetch is in flight cancels it, surfaces
    // MISSION_VIEWER_ORIGINAL_ERROR + Retry (never stuck silently in Loading), and Retry upgrades cleanly.
    let (orig1_in, orig1_rel) =
        fake.gate_attachment_fetch(1, runner_core::remote::RemoteAttachmentVariant::Original);
    fake.queue_attachment_fetch_result(
        1,
        runner_core::remote::RemoteAttachmentVariant::Original,
        Ok(runner_core::remote::RemoteAttachmentFile {
            path: orig_b_path.clone(),
            media_type: Some("image/png".into()),
            bytes: orig_b_len,
        }),
    );
    visual.simulate_keystrokes("right");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while orig1_in.try_recv().is_err() {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    let reconnect_orig_op = fake
        .attachment_fetch_calls()
        .into_iter()
        .rev()
        .find(|call| {
            call.variant == runner_core::remote::RemoteAttachmentVariant::Original
                && call.index == 1
        })
        .expect("in-flight original fetch op_id")
        .op_id;
    visual.update(|_, cx| {
        let clients = store.read(cx).remote_clients.clone();
        clients.update(cx, |clients, cx| {
            clients.invalidate_capabilities("host");
            cx.notify();
        });
    });
    fake.set_overview(overview());
    visual.run_until_parked();
    orig1_rel.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while visual
        .debug_bounds("MISSION_VIEWER_ORIGINAL_ERROR")
        .is_none()
        || !fake.attachment_cancels().contains(&reconnect_orig_op)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "reconnect during full-size fetch must cancel the op and surface localized error + Retry"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    assert!(
        visual
            .debug_bounds("MISSION_VIEWER_LOADING_ORIGINAL")
            .is_none(),
        "viewer must not remain in Loading state after reconnect reset"
    );
    fake.queue_attachment_fetch_result(
        1,
        runner_core::remote::RemoteAttachmentVariant::Original,
        Ok(runner_core::remote::RemoteAttachmentFile {
            path: orig_b_path.clone(),
            media_type: Some("image/png".into()),
            bytes: orig_b_len,
        }),
    );
    let reconnect_retry = visual
        .debug_bounds("MISSION_VIEWER_ORIGINAL_RETRY")
        .expect("reconnect error must expose Retry control");
    visual.simulate_click(reconnect_retry.center(), gpui::Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| {
        ws.feed_attachments.viewer_original_path_for_test() != Some(orig_b_path.clone())
    }) {
        assert!(
            std::time::Instant::now() < deadline,
            "Retry after reconnect must fetch and upgrade to full original"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    assert!(visual
        .debug_bounds("MISSION_VIEWER_ORIGINAL_ERROR")
        .is_none());

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_mission_missing_state_refresh_and_localized_errors() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, cx, window, _, fake) = setup_with_attachments();
    let ws = workspace(window, &cx);
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1400.), px(960.)));
    visual.run_until_parked();

    let thumb_path = temp.path().join("thumb-live.png");
    std::fs::write(
        &thumb_path,
        runner_core::attachments::test_png_rgba(120, 120, [80, 160, 200, 255]),
    )
    .unwrap();
    fake.queue_attachment_fetch_result(
        0,
        runner_core::remote::RemoteAttachmentVariant::Thumbnail,
        Ok(runner_core::remote::RemoteAttachmentFile {
            path: thumb_path.clone(),
            media_type: Some("image/png".into()),
            bytes: std::fs::metadata(&thumb_path).unwrap().len(),
        }),
    );

    let feed = ws.read_with(&visual, |ws, _| {
        ws.presentation
            .remote_for_test()
            .unwrap()
            .feed
            .clone()
            .unwrap()
    });
    let initial = entry(
        "att-live",
        serde_json::json!({
            "kind": "message",
            "text": "will disappear",
            "attachmentCount": 2,
            "attachments": [
                {
                    "index": 0,
                    "kind": "image",
                    "name": "shot.png",
                    "bytes": 512,
                    "mediaType": "image/png",
                    "width": 120,
                    "height": 120,
                    "missing": false
                },
                {
                    "index": 1,
                    "kind": "file",
                    "name": "artifact.log",
                    "bytes": 256,
                    "missing": false
                }
            ]
        }),
    );
    fake.queue_result(
        "feed",
        Ok(serde_json::json!({ "entries": [initial], "before": null })),
    );
    feed.update(&mut visual, |feed, cx| feed.refresh(cx));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 0").is_none() {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    assert!(visual.debug_bounds("MISSION_REMOTE_FILE_SAVE 1").is_some());

    // Refresh with SAME event ID now missing: true -> flips tiles to missing, prunes thumb cache, no unread bump!
    ws.update(&mut visual, |ws, _| {
        ws.feed_has_new_messages = false;
    });
    let refreshed_missing = entry(
        "att-live",
        serde_json::json!({
            "kind": "message",
            "text": "will disappear",
            "attachmentCount": 2,
            "attachments": [
                {
                    "index": 0,
                    "kind": "image",
                    "name": "shot.png",
                    "bytes": 512,
                    "mediaType": "image/png",
                    "width": 120,
                    "height": 120,
                    "missing": true
                },
                {
                    "index": 1,
                    "kind": "file",
                    "name": "artifact.log",
                    "bytes": 256,
                    "missing": true
                }
            ]
        }),
    );
    fake.queue_result(
        "feed",
        Ok(serde_json::json!({ "entries": [refreshed_missing], "before": null })),
    );
    feed.update(&mut visual, |feed, cx| feed.refresh(cx));
    visual.run_until_parked();

    assert!(visual
        .debug_bounds("MISSION_REMOTE_IMAGE_MISSING 0")
        .is_some());
    assert!(visual
        .debug_bounds("MISSION_REMOTE_FILE_MISSING 1")
        .is_some());
    assert!(visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 0").is_none());
    assert!(visual.debug_bounds("MISSION_REMOTE_FILE_SAVE 1").is_none());
    let thumb_key = super::attachment_view::RemoteAttachmentKey {
        computer: "host".into(),
        mission: "remote-mission".into(),
        event_id: "att-live".into(),
        index: 0,
    };
    ws.read_with(&visual, |ws, _| {
        assert!(
            !ws.feed_attachments
                .remote_thumbnail_present_for_test(&thumb_key),
            "pruned missing image must drop stale cached thumbnail state"
        );
        assert!(
            !ws.feed_has_new_messages,
            "in-place metadata refresh must not bump unread state"
        );
    });

    // Save returning confirmed missing host error flips the file chip immediately to missing.
    let save_missing_msg = entry(
        "att-save-missing",
        serde_json::json!({
            "kind": "message",
            "text": "deleted before save",
            "attachmentCount": 1,
            "attachments": [
                {
                    "index": 0,
                    "kind": "file",
                    "name": "vanished.log",
                    "bytes": 128,
                    "missing": false
                }
            ]
        }),
    );
    fake.emit(
        "remote/feed",
        serde_json::json!({
            "computer": "host",
            "feed": { "mission": "remote-mission", "entries": [save_missing_msg] }
        }),
    );
    visual.run_until_parked();
    fake.queue_attachment_save_result(Err(runner_core::protocol::ClientError::msg(
        "Attachment file is missing on the host.",
    )));
    let save_btn = visual
        .debug_bounds("MISSION_REMOTE_FILE_SAVE 0")
        .expect("initial Save chip must render");
    visual.simulate_click(save_btn.center(), gpui::Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !visual.did_prompt_for_new_path() {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    let save_dest = temp.path().join("vanished.log");
    visual.simulate_new_path_selection(move |_| Some(save_dest.clone()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while visual
        .debug_bounds("MISSION_REMOTE_FILE_MISSING 0")
        .is_none()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "confirmed host-missing error on Save must flip chip to missing state"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }

    // An unrelated Feed append must NOT clear the confirmed missing state back to Save.
    let unrelated_msg = entry(
        "unrelated-followup",
        serde_json::json!({
            "kind": "message",
            "text": "unrelated follow-up message"
        }),
    );
    fake.emit(
        "remote/feed",
        serde_json::json!({
            "computer": "host",
            "feed": { "mission": "remote-mission", "entries": [unrelated_msg] }
        }),
    );
    visual.run_until_parked();
    assert!(
        visual
            .debug_bounds("MISSION_REMOTE_FILE_MISSING 0")
            .is_some(),
        "unrelated Feed append must preserve confirmed host-missing state"
    );
    assert!(
        visual.debug_bounds("MISSION_REMOTE_FILE_SAVE 0").is_none(),
        "unrelated Feed append must not restore Save for a confirmed missing attachment"
    );

    // An actual history reload with fresh host metadata missing: false restores Save.
    let restored_msg = entry(
        "att-save-missing",
        serde_json::json!({
            "kind": "message",
            "text": "deleted before save",
            "attachmentCount": 1,
            "attachments": [
                {
                    "index": 0,
                    "kind": "file",
                    "name": "vanished.log",
                    "bytes": 128,
                    "missing": false
                }
            ]
        }),
    );
    fake.queue_result(
        "feed",
        Ok(serde_json::json!({
            "entries": [restored_msg, refreshed_missing],
            "before": null
        })),
    );
    feed.update(&mut visual, |feed, cx| feed.refresh(cx));
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("MISSION_REMOTE_FILE_SAVE 0").is_some(),
        "actual history reload reporting missing: false must restore Save"
    );

    // Verify host error strings localize cleanly in both English and Simplified Chinese without leaking raw English.
    crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        for raw in [
            "Upload exceeds the 10 MiB file limit.",
            "Corrupt or unsupported image.",
            "Image dimensions are too large.",
            "Upload batch exceeds the 32 MiB limit.",
            "The host could not post to that mission.",
        ] {
            let formatted = super::attachments::format_remote_upload_error_with_host(
                &runner_core::attachments::RemoteUploadError::Failed {
                    detail: raw.to_owned(),
                },
                "Mac Studio",
            );
            assert_ne!(formatted, raw, "upload error must be localized in zh-hans");
            assert!(
                !formatted.starts_with("mission.") && !formatted.starts_with("client."),
                "missing translation key: {formatted}"
            );
        }
        for raw in [
            "File exceeds the 10 MiB remote transfer limit.",
            "Attachment file is missing on the host.",
            "Remote computer is disconnected.",
            "Attachment download timed out.",
        ] {
            let localized = super::attachment_view::localize_remote_attachment_error(raw);
            assert_ne!(
                localized, raw,
                "attachment transfer error must be localized in zh-hans"
            );
            assert!(
                !localized.starts_with("mission."),
                "missing translation key: {localized}"
            );
        }
    });

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_mission_file_chips_fit_subtitles_untruncated_in_both_themes_and_zooms() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, cx, window, _, fake) = setup_with_attachments();
    let ws = workspace(window, &cx);
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1400.), px(960.)));
    visual.run_until_parked();

    let shaped_meta_width = |visual: &mut VisualTestContext, label: &str| -> Pixels {
        visual.update(|window, _| {
            let style = window.text_style();
            let font_size = theme::text_meta().to_pixels(window.rem_size());
            window
                .text_system()
                .shape_line(
                    label.to_owned().into(),
                    font_size,
                    &[style.to_run(label.len())],
                    None,
                )
                .width
                .ceil()
        })
    };

    // 1. Composer tray chip ("7.0 MB · Copied to host" / "10.0 MB · Copied to host") with trailing remove ×.
    let big_log = temp.path().join("remote.log");
    std::fs::File::create(&big_log)
        .unwrap()
        .set_len(7 * 1024 * 1024)
        .unwrap();
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.drop_attachments(
                &gpui::ExternalPaths([big_log.clone()].into_iter().collect()),
                window,
                cx,
            );
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ws.read_with(&visual, |ws, _| ws.composer.items.len()) != 1 {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }

    for variant in [
        runner_app::theme::ThemeVariant::Carbon,
        runner_app::theme::ThemeVariant::RunnerLight,
    ] {
        for zoom in [1.0f32, 1.3f32] {
            window
                .update(&mut visual, |root, window, cx| {
                    runner_app::theme::set_active_variant(variant);
                    root.set_zoom(zoom, window, cx);
                    ws.update(cx, |_, cx| cx.notify());
                })
                .unwrap();
            visual.run_until_parked();
            let subtitle_bounds = visual
                .debug_bounds("MISSION_FILE_SUBTITLE")
                .expect("composer remote file chip subtitle must render");
            let remove_bounds = visual
                .debug_bounds("MISSION_FILE_REMOVE")
                .expect("composer remote file chip remove button must render");
            assert!(subtitle_bounds.right() <= remove_bounds.left());
            for expected in ["7.0 MB · Copied to host", "10.0 MB · Copied to host"] {
                let needed = shaped_meta_width(&mut visual, expected);
                assert!(
                    subtitle_bounds.size.width >= needed,
                    "composer chip subtitle ({:?}) too narrow for {expected:?} ({needed:?}) at variant={variant:?} zoom={zoom}",
                    subtitle_bounds.size.width
                );
            }
        }
    }

    // Clear composer item so MISSION_FILE_SUBTITLE uniquely targets the Feed downloading chip below.
    visual.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.composer.items.clear();
            cx.notify();
        });
    });
    visual.run_until_parked();

    // 2. Feed downloading chip ("Downloading… 11% (784 KB)" / "Downloading… 100% (10.0 MB)") with cancel ×.
    let feed_msg = entry(
        "dl-width-msg",
        serde_json::json!({
            "kind": "message",
            "text": "download width check",
            "attachmentCount": 1,
            "attachments": [
                {
                    "index": 0,
                    "kind": "file",
                    "name": "remote.log",
                    "bytes": 7 * 1024 * 1024,
                    "missing": false
                }
            ]
        }),
    );
    fake.emit(
        "remote/feed",
        serde_json::json!({
            "computer": "host",
            "feed": { "mission": "remote-mission", "entries": [feed_msg] }
        }),
    );
    visual.run_until_parked();

    let (save_in, save_rel) = fake.gate_attachment_save();
    fake.queue_attachment_save_result(Err(runner_core::protocol::ClientError::msg("Cancelled")));
    let save_btn = visual
        .debug_bounds("MISSION_REMOTE_FILE_SAVE 0")
        .expect("Save chip must render");
    visual.simulate_click(save_btn.center(), gpui::Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !visual.did_prompt_for_new_path() {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    let dest = temp.path().join("dl-width.log");
    visual.simulate_new_path_selection(move |_| Some(dest.clone()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while save_in.try_recv().is_err() {
        assert!(std::time::Instant::now() < deadline);
        visual.run_until_parked();
        std::thread::yield_now();
    }
    let dl_op_id = fake.attachment_save_calls().last().unwrap().op_id.clone();
    fake.emit(
        "remote/attachment-download-progress",
        serde_json::to_value(runner_core::remote::RemoteAttachmentDownloadProgress {
            op_id: dl_op_id,
            computer: "host".into(),
            mission: "remote-mission".into(),
            event_id: "dl-width-msg".into(),
            index: 0,
            received_bytes: 784 * 1024,
            total_bytes: 7 * 1024 * 1024,
        })
        .unwrap(),
    );
    visual.run_until_parked();

    for variant in [
        runner_app::theme::ThemeVariant::Carbon,
        runner_app::theme::ThemeVariant::RunnerLight,
    ] {
        for zoom in [1.0f32, 1.3f32] {
            window
                .update(&mut visual, |root, window, cx| {
                    runner_app::theme::set_active_variant(variant);
                    root.set_zoom(zoom, window, cx);
                    ws.update(cx, |_, cx| cx.notify());
                })
                .unwrap();
            visual.run_until_parked();
            let subtitle_bounds = visual
                .debug_bounds("MISSION_FILE_SUBTITLE")
                .expect("Feed downloading file chip subtitle must render");
            let cancel_bounds = visual
                .debug_bounds("MISSION_REMOTE_FILE_CANCEL")
                .expect("Feed downloading file chip cancel button must render");
            assert!(subtitle_bounds.right() <= cancel_bounds.left());
            for expected in ["Downloading… 11% (784 KB)", "Downloading… 100% (10.0 MB)"] {
                let needed = shaped_meta_width(&mut visual, expected);
                assert!(
                    subtitle_bounds.size.width >= needed,
                    "downloading chip subtitle ({:?}) too narrow for {expected:?} ({needed:?}) at variant={variant:?} zoom={zoom}",
                    subtitle_bounds.size.width
                );
            }
        }
    }
    let _ = save_rel.send(());

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_feed_projection_parity_covers_answers_before_older_pages_same_id_edits_reconnect_and_trailing_pending_cards(
) {
    use runner_core::model::QuestionOutcome;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, window, _, fake) = setup();
    let ws = workspace(window, &cx);
    let feed = ws.read_with(&cx, |ws, _| {
        ws.presentation
            .remote_for_test()
            .unwrap()
            .feed
            .clone()
            .unwrap()
    });
    let expected_remote_events = |entries: &[FeedEntry]| -> Vec<Event> {
        entries
            .iter()
            .filter_map(|item| remote::remote_event("remote-mission", item))
            .collect()
    };

    // 1. Initial page carries a remote answer before the older page containing its ask,
    // a host-rejected generic question signal, and an open ask card for q1 (leaving q2
    // as a trailing overview PendingAsk).
    let ans_old = entry(
        "ans-old",
        serde_json::json!({
            "ts": "2026-10-24T05:03:00Z",
            "kind": "answer",
            "from": "human",
            "question": "q-older",
            "text": "ship",
            "note": "Now"
        }),
    );
    let raw_ask = entry(
        "raw-ask",
        serde_json::json!({
            "ts": "2026-10-24T05:02:30Z",
            "kind": "signal",
            "signal": "ask",
            "from": "coder",
            "payload": { "question_id": "q1" }
        }),
    );
    let ask_edit = entry(
        "ask-edit",
        serde_json::json!({
            "ts": "2026-10-24T05:02:00Z",
            "kind": "ask",
            "from": "coder",
            "question": "q1",
            "prompt": "Original prompt"
        }),
    );
    let initial_page = vec![ans_old.clone(), raw_ask.clone(), ask_edit.clone()];
    fake.queue_result(
        "feed",
        Ok(serde_json::json!({
            "entries": initial_page,
            "before": "page-1",
            "goal": "Remote goal"
        })),
    );
    feed.update(&mut cx, |feed, cx| feed.refresh(cx));
    cx.run_until_parked();
    let expected_step_1 = expected_remote_events(&[ask_edit, raw_ask.clone(), ans_old.clone()]);
    ws.read_with(&cx, |ws, _| {
        super::tests::assert_feed_projection(ws, &expected_step_1);
        assert_eq!(
            ws.feed_projection.resolved_asks.get("q-older"),
            Some(&QuestionOutcome::Answered {
                choice: "ship".into(),
                note: Some("Now".into()),
            })
        );
        assert!(!ws
            .feed_projection
            .askers_by_question
            .contains_key("q-older"));
        // Host-rejected ask stays a generic Signal rather than turning into an AskCard.
        assert!(ws
            .feed_projection
            .feed_blocks
            .iter()
            .any(|b| matches!(b, FeedBlock::Signal(e) if e.id == "raw-ask")));
        assert!(matches!(
            ws.feed_projection.feed_blocks.last(),
            Some(FeedBlock::PendingAsk(q)) if q.id == "q2"
        ));
    });

    // 2. Two groupable messages arrive while q2 is a trailing overview PendingAsk.
    // Both must stay grouped in one MessageGroup ahead of the trailing PendingAsk,
    // preserving host order even when the second ID sorts before the first.
    let m1 = entry(
        "z-msg-1",
        serde_json::json!({
            "ts": "2026-10-24T05:04:00Z",
            "kind": "message",
            "from": "coder",
            "text": "First groupable line"
        }),
    );
    let m2 = entry(
        "a-msg-2",
        serde_json::json!({
            "ts": "2026-10-24T05:04:30Z",
            "kind": "message",
            "from": "coder",
            "text": "Second groupable line"
        }),
    );
    fake.emit(
        "remote/feed",
        serde_json::json!({
            "computer": "host",
            "feed": { "mission": "remote-mission", "entries": [m1.clone()] }
        }),
    );
    cx.run_until_parked();
    let mut expected_step_2a = expected_step_1;
    expected_step_2a.extend(expected_remote_events(std::slice::from_ref(&m1)));
    ws.read_with(&cx, |ws, _| {
        super::tests::assert_feed_projection(ws, &expected_step_2a);
    });
    fake.emit(
        "remote/feed",
        serde_json::json!({
            "computer": "host",
            "feed": { "mission": "remote-mission", "entries": [m2.clone()] }
        }),
    );
    cx.run_until_parked();
    let mut expected_step_2b = expected_step_2a;
    expected_step_2b.extend(expected_remote_events(std::slice::from_ref(&m2)));
    ws.read_with(&cx, |ws, _| {
        super::tests::assert_feed_projection(ws, &expected_step_2b);
        let len = ws.feed_projection.feed_blocks.len();
        assert!(matches!(
            &ws.feed_projection.feed_blocks[len - 2..],
            [
                FeedBlock::MessageGroup { events, .. },
                FeedBlock::PendingAsk(q2),
            ] if events.len() == 2
                && events[0].id == "z-msg-1"
                && events[1].id == "a-msg-2"
                && q2.id == "q2"
        ));
    });

    // 3. Same-ID edit on "z-msg-1" must never be discarded by local dedup and must
    // update blocks and Markdown row counts in place while preserving host order.
    let m1_edited = entry(
        "z-msg-1",
        serde_json::json!({
            "ts": "2026-10-24T05:04:00Z",
            "kind": "message",
            "from": "coder",
            "text": "Para 1\n\nPara 2\n\nPara 3\n\nPara 4\n\nPara 5"
        }),
    );
    fake.emit(
        "remote/feed",
        serde_json::json!({
            "computer": "host",
            "feed": { "mission": "remote-mission", "entries": [m1_edited.clone()] }
        }),
    );
    cx.run_until_parked();
    let mut expected_step_3 = expected_step_2b;
    expected_step_3[3] = remote::remote_event("remote-mission", &m1_edited).unwrap();
    ws.read_with(&cx, |ws, _| {
        super::tests::assert_feed_projection(ws, &expected_step_3);
        let msg_block = ws.feed_projection.feed_blocks.len() - 2;
        let start_row = ws.feed_projection.feed_block_starts[msg_block];
        assert_eq!(ws.feed_row_key(start_row), Some(("z-msg-1", 0)));
        assert_eq!(ws.feed_row_key(start_row + 1), Some(("z-msg-1", 1)));
        assert_eq!(ws.feed_row_key(start_row + 2), Some(("a-msg-2", 0)));
    });

    // 4. Older page arrives with the original ask for "q-older" and mission_start.
    let ask_old = entry(
        "ask-old",
        serde_json::json!({
            "ts": "2026-10-24T04:59:00Z",
            "kind": "ask",
            "from": "reviewer",
            "question": "q-older",
            "prompt": "Ship it?"
        }),
    );
    let start_0 = entry(
        "start-0",
        serde_json::json!({
            "ts": "2026-10-24T04:58:00Z",
            "kind": "signal",
            "signal": "mission_start",
            "from": "system",
            "payload": {}
        }),
    );
    fake.queue_result(
        "feed",
        Ok(serde_json::json!({
            "entries": [ask_old.clone(), start_0.clone()],
            "before": null
        })),
    );
    feed.update(&mut cx, |feed, cx| feed.older(cx));
    cx.run_until_parked();
    let mut expected_step_4 = expected_remote_events(&[start_0.clone(), ask_old.clone()]);
    expected_step_4.extend(expected_step_3);
    ws.read_with(&cx, |ws, _| {
        super::tests::assert_feed_projection(ws, &expected_step_4);
        assert_eq!(
            ws.feed_projection
                .askers_by_question
                .get("q-older")
                .map(String::as_str),
            Some("reviewer")
        );
        assert!(ws.feed_projection.feed_blocks.iter().any(|b| {
            matches!(
                b,
                FeedBlock::AskCard {
                    question_id,
                    outcome: Some(QuestionOutcome::Answered { choice, .. }),
                    ..
                } if question_id == "q-older" && choice == "ship"
            )
        }));
    });

    // 5. Reconnect / catch-up refresh edits "ask-edit" in place with a resolved outcome and
    // appends a new message while preserving prior host order and overlap.
    let after_reconnect = entry(
        "after-reconnect",
        serde_json::json!({
            "ts": "2026-10-24T05:05:00Z",
            "kind": "message",
            "from": "reviewer",
            "text": "Caught up after reconnect"
        }),
    );
    let ask_edit_dismissed = entry(
        "ask-edit",
        serde_json::json!({
            "ts": "2026-10-24T05:02:00Z",
            "kind": "ask",
            "from": "coder",
            "question": "q1",
            "prompt": "Edited prompt",
            "outcome": { "kind": "dismissed" }
        }),
    );
    fake.queue_result(
        "feed",
        Ok(serde_json::json!({
            "entries": [after_reconnect.clone(), ask_edit_dismissed.clone()],
            "before": "page-1",
            "goal": "Remote goal"
        })),
    );
    feed.update(&mut cx, |feed, cx| feed.refresh(cx));
    cx.run_until_parked();
    let expected_step_5 = expected_remote_events(&[
        start_0,
        ask_old,
        ask_edit_dismissed,
        after_reconnect,
        raw_ask,
        ans_old,
        m1_edited,
        m2,
    ]);
    ws.read_with(&cx, |ws, _| {
        super::tests::assert_feed_projection(ws, &expected_step_5);
        assert_eq!(
            ws.feed_projection.resolved_asks.get("q1"),
            Some(&QuestionOutcome::Dismissed)
        );
        assert!(ws
            .feed_projection
            .events
            .iter()
            .any(|e| e.id == "after-reconnect"));
        assert!(ws.feed_projection.feed_blocks.iter().any(|b| {
            matches!(
                b,
                FeedBlock::AskCard { question_id, event, outcome: Some(QuestionOutcome::Dismissed) }
                    if question_id == "q1" && event.payload["prompt"] == "Edited prompt"
            )
        }));
    });

    window
        .update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
}
