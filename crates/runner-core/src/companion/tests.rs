use std::collections::BTreeSet;

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

use super::*;
use crate::protocol::{
    Activity, AgentObservation, AgentStatus, HumanInteraction, Lifecycle, WaitReason,
};

const CLIENT_FIXTURES: &[&str] = &[
    "role",
    "crew",
    "create_role",
    "update_role",
    "delete_role",
    "create_crew",
    "update_crew",
    "delete_crew",
    "add_slot",
    "update_slot",
    "remove_slot",
    "reorder_slots",
    "set_lead",
    "hello",
    "layout_split",
    "start_chat_role",
    "catalog",
    "runtime_task_start",
    "runtime_task",
    "usage",
    "folders",
    "start_chat",
    "start_shell",
    "stop",
    "mark_viewed",
    "resume",
    "restart",
    "fork",
    "close",
    "rename",
    "archive",
    "layout",
    "pin",
    "move",
    "reorder_pinned",
    "create_project",
    "update_project",
    "delete_project",
    "start_mission",
    "stop_mission",
    "resume_mission",
    "link_mission",
    "unlink_mission",
    "add_mission_role",
    "remove_mission_role",
    "overview_request",
    "feed_request",
    "feed_request_include_all",
    "follow",
    "unfollow",
    "answer",
    "answer_note",
    "post",
    "post_everyone",
    "post_uploads",
    "attach",
    "attach_if_free",
    "attach_resume",
    "attach_graphics",
    "attach_graphics_none",
    "input",
    "take_control",
    "viewport",
    "detach",
    "stream_priority",
    "ping",
    "upload_start",
    "upload_start_unbound",
    "upload_chunk",
    "upload_cancel",
    "terminal_paste_uploads",
    "attachment_fetch",
    "installation_proof",
    "v1_without_later_fields",
    "unknown_request",
    "unknown_control",
];
const HOST_FIXTURES: &[&str] = &[
    "result_role",
    "result_crew",
    "welcome",
    "result_catalog",
    "result_usage",
    "result_folders",
    "result_session",
    "result_mission",
    "result_mission_role",
    "result_resume_mission",
    "result_layout",
    "result_project",
    "result_delete_project",
    "result_empty",
    "result_attach_resumed",
    "result_upload_start",
    "result_terminal_paste_uploads",
    "result_attachment_fetch",
    "result_installation_proof",
    "result_overview",
    "result_feed",
    "result_feed_include_all",
    "result_feed_start",
    "error_not_found",
    "error_bad_request",
    "error_bad_request_body",
    "error_unknown_request",
    "error_not_running",
    "error_failed",
    "error_version_gate",
    "unsupported_version",
    "overview_push",
    "overview_without_sidebar",
    "unknown_sidebar_kind",
    "status",
    "feed_appended",
    "feed_appended_attachments",
    "feed_entry_too_large",
    "snapshot",
    "snapshot_final",
    "snapshot_rep",
    "snapshot_rep_unfinished",
    "snapshot_graphics",
    "output",
    "graphics_image",
    "graphics_image_chunk_start",
    "graphics_image_chunk_end",
    "graphics_place",
    "graphics_delete",
    "resized",
    "resized_desktop",
    "resized_browser",
    "resized_none",
    "closed",
    "closed_stopped",
    "closed_archived",
    "closed_unknown",
    "closing_paused",
    "pong",
    "unknown_status",
    "unknown_reason",
    "unknown_push",
    "unknown_push_string_id",
    "unknown_controller",
    "unknown_closed_reason",
    "unknown_closing_reason",
    "unknown_error_code",
    "unknown_overview_enums",
    "unknown_pane",
    "unknown_feed_kind",
];

const CLIENT_COMPAT_FIXTURES: &[(&str, &str)] = &[
    ("unknown_field", "hello"),
    ("unknown_field_start_chat", "start_chat"),
    ("start_chat_minimal", "start_chat"),
];
const HOST_COMPAT_FIXTURES: &[(&str, &str)] = &[
    ("unknown_field_status_id", "status"),
    ("unknown_fields_resized_you", "resized"),
    ("unknown_fields_resized_desktop", "resized_desktop"),
    ("unknown_fields_resized_browser", "resized_browser"),
    ("unknown_fields_resized_none", "resized_none"),
];

fn fixtures_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/companion/fixtures")
}

fn fixture(name: &str) -> Value {
    serde_json::from_slice(&std::fs::read(fixtures_dir().join(format!("{name}.json"))).unwrap())
        .unwrap()
}

fn decode<T: DeserializeOwned>(name: &str) -> T {
    serde_json::from_value(fixture(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn round_trip<T: DeserializeOwned + Serialize>(name: &str) {
    let value: T = decode(name);
    assert_eq!(
        serde_json::to_value(value).unwrap(),
        fixture(name),
        "{name}"
    );
}

#[test]
fn overview_sidebar_nodes_are_optional_and_preserve_order_metadata() {
    let HostMessage::Overview(old) = decode("overview_without_sidebar") else {
        panic!("overview expected")
    };
    assert!(old.sidebar.is_none());
    let current: Overview =
        serde_json::from_value(fixture("result_overview")["result"].clone()).unwrap();
    let nodes = current.sidebar.unwrap();
    assert_eq!(nodes.len(), 3);
    assert_eq!(nodes[0].kind, SidebarNodeKind::Project);
    assert_eq!(
        nodes[1].parent.as_deref(),
        Some("01KZ0000000000000000000000")
    );
    assert_eq!(nodes[1].position, 1);
    assert_eq!(nodes[2].pinned_position, Some(0));
    let HostMessage::Overview(future) = decode("unknown_sidebar_kind") else {
        panic!("overview expected")
    };
    assert_eq!(
        future.sidebar.unwrap()[3].kind,
        SidebarNodeKind::Unrecognized("futureKind".into())
    );
}

#[test]
fn overview_terminal_palette_is_optional() {
    let HostMessage::Overview(old) = decode("overview_without_sidebar") else {
        panic!("overview expected")
    };
    assert!(old.terminal_palette.is_none());
    let HostMessage::Overview(current) = decode("overview_push") else {
        panic!("overview expected")
    };
    let palette = current.terminal_palette.unwrap();
    assert_eq!(palette.cursor_accent, [30, 30, 30]);
    assert_eq!(palette.ansi[15], [255, 255, 255]);
}

#[test]
fn golden_messages_round_trip_and_compatibility_files_decode_to_known_fields() {
    for name in CLIENT_FIXTURES {
        round_trip::<ClientMessage>(name);
    }
    for name in HOST_FIXTURES {
        round_trip::<HostMessage>(name);
    }
    for (name, known) in CLIENT_COMPAT_FIXTURES {
        assert_eq!(
            decode::<ClientMessage>(name),
            decode::<ClientMessage>(known),
            "{name}"
        );
        assert_eq!(
            serde_json::to_value(decode::<ClientMessage>(name)).unwrap(),
            fixture(known)
        );
    }
    for (name, known) in HOST_COMPAT_FIXTURES {
        assert_eq!(
            decode::<HostMessage>(name),
            decode::<HostMessage>(known),
            "{name}"
        );
        assert_eq!(
            serde_json::to_value(decode::<HostMessage>(name)).unwrap(),
            fixture(known)
        );
    }
    let listed: BTreeSet<_> = CLIENT_FIXTURES
        .iter()
        .copied()
        .chain(HOST_FIXTURES.iter().copied())
        .chain(
            CLIENT_COMPAT_FIXTURES
                .iter()
                .chain(HOST_COMPAT_FIXTURES)
                .map(|(name, _)| *name),
        )
        .map(|s| format!("{s}.json"))
        .collect();
    let present: BTreeSet<_> = std::fs::read_dir(fixtures_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(listed, present, "Every golden must be tested.");
}

#[test]
fn client_bytes_decoder_matches_serde_on_all_golden_requests() {
    for name in CLIENT_FIXTURES
        .iter()
        .copied()
        .chain(CLIENT_COMPAT_FIXTURES.iter().map(|(name, _)| *name))
    {
        let bytes = serde_json::to_vec(&fixture(name)).unwrap();
        let message = ClientMessage::decode(&bytes).unwrap();
        assert_eq!(message, decode::<ClientMessage>(name), "{name}");
    }
}

#[test]
fn malformed_request_decode_preserves_a_readable_id_in_its_error() {
    let bytes = br#"{"type":"attach","id":7,"session":"s"}"#;
    let error = ClientMessage::decode(bytes).unwrap_err();
    assert_eq!(error.id, Some(7));
    assert_eq!(error.code, ErrorCode::BadRequest);
    assert!(serde_json::from_slice::<ClientMessage>(bytes)
        .unwrap_err()
        .to_string()
        .contains(&error.message));
    assert_eq!(
        serde_json::to_value(HostMessage::Error(*error)).unwrap(),
        fixture("error_bad_request_body")
    );

    for value in [json!({"id":7}), json!({"type":false,"id":7})] {
        let error = ClientMessage::decode(&serde_json::to_vec(&value).unwrap()).unwrap_err();
        assert_eq!(error.id, Some(7));
        assert_eq!(error.code, ErrorCode::BadRequest);
    }
}

#[test]
fn bad_request_messages_identify_missing_fields_in_each_request_body() {
    for (fixture_name, field) in [
        ("hello", "versions"),
        ("feed_request", "limit"),
        ("follow", "mission"),
        ("unfollow", "mission"),
        ("answer", "question"),
        ("post", "to"),
        ("attach", "cols"),
        ("input", "data"),
        ("take_control", "rows"),
        ("viewport", "session"),
        ("detach", "session"),
    ] {
        let mut value = fixture(fixture_name);
        value.as_object_mut().unwrap().remove(field);
        let error = ClientMessage::decode(&serde_json::to_vec(&value).unwrap()).unwrap_err();
        assert_eq!(error.code, ErrorCode::BadRequest);
        assert_eq!(
            error.message,
            format!(
                "{}: missing field {field}.",
                value["type"].as_str().unwrap()
            )
        );
    }
}

#[test]
fn bad_request_messages_explain_mistyped_fields_without_echoing_client_values() {
    let private = "private terminal data".repeat(10_000);
    for (fixture_name, field, value, expected) in [
        (
            "hello",
            "versions",
            json!([private]),
            "an array of unsigned 32-bit integers",
        ),
        (
            "attach",
            "cols",
            json!(private),
            "an unsigned 16-bit integer",
        ),
        (
            "attach",
            "history",
            json!(-1),
            "an unsigned 32-bit integer or null",
        ),
        (
            "feed_request",
            "before",
            json!({"secret":private}),
            "a string or null",
        ),
        ("post", "to", json!([false]), "an array of strings"),
        ("answer", "text", json!([private]), "a string"),
        ("input", "data", json!(private), "standard padded base64"),
    ] {
        let mut body = fixture(fixture_name);
        body[field] = value;
        let error = ClientMessage::decode(&serde_json::to_vec(&body).unwrap()).unwrap_err();
        assert_eq!(error.code, ErrorCode::BadRequest);
        assert_eq!(error.id, body.get("id").and_then(Value::as_u64));
        assert_eq!(
            error.message,
            format!(
                "{}: field {field} must be {expected}.",
                body["type"].as_str().unwrap()
            )
        );
        assert!(error.message.len() <= 120);
        assert!(!error.message.contains("private"));
    }
}

#[test]
fn malformed_request_without_a_readable_id_has_an_uncorrelated_error() {
    for bytes in [
        &br#"{"type":"attach","session":"s"}"#[..],
        &br#"{"type":"attach","id":"not-a-number"}"#[..],
        &br#"["overview",1]"#[..],
        &b"null"[..],
        &b"{"[..],
    ] {
        let error = ClientMessage::decode(bytes).unwrap_err();
        assert_eq!(error.id, None);
        assert_eq!(error.code, ErrorCode::BadRequest);
    }
}

#[test]
fn push_dispatch_ignores_unknown_id_fields_while_replies_validate_theirs() {
    let HostMessage::Unknown(push) = decode("unknown_push_string_id") else {
        panic!()
    };
    assert_eq!(push.push_type, "notice");
    assert_eq!(push.extensions["id"], json!("01ME9000000000000000000000"));
    let HostMessage::Status(push) = decode("unknown_field_status_id") else {
        panic!()
    };
    assert_eq!(push.status.status, Status::NeedsYou);
    for value in [
        json!({"type":"result","id":"not-a-number","result":null}),
        json!({"type":"error","id":"not-a-number","code":"failed","message":"Failed."}),
    ] {
        assert!(serde_json::from_value::<HostMessage>(value).is_err());
    }
}

#[test]
fn session_cwd_is_nullable_and_defaults_when_missing() {
    let value = fixture("overview_push")["sessions"]["01M90000000000000000000000"].clone();
    let session: Session = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(session.cwd, None);
    let mut missing = value.clone();
    missing.as_object_mut().unwrap().remove("cwd");
    let session: Session = serde_json::from_value(missing).unwrap();
    assert_eq!(session.cwd, None);
    assert_eq!(serde_json::to_value(session).unwrap(), value);
    let HostMessage::Overview(overview) = decode("overview_push") else {
        panic!()
    };
    assert_eq!(
        overview.sessions["01M60000000000000000000000"]
            .cwd
            .as_deref(),
        Some("/Users/me/runner")
    );
}

#[test]
fn a_mission_carries_its_linked_chat_and_phase_and_older_hosts_send_neither() {
    let HostMessage::Overview(overview) = decode("overview_push") else {
        panic!()
    };
    assert_eq!(
        overview.missions[0].linked_chat,
        Some(LinkedChat {
            session_id: "01M60000000000000000000000".into(),
            title: "Fix the feed".into(),
            archived: false,
            reports: true,
        })
    );
    assert_eq!(overview.missions[0].phase, Some(MissionPhase::NeedsYou));
    let HostMessage::Result(result) = decode("result_overview") else {
        panic!()
    };
    let older: Overview = serde_json::from_value(result.result).unwrap();
    assert_eq!(older.missions[0].linked_chat, None);
    assert_eq!(older.missions[0].phase, None);
}

#[test]
fn result_payloads_decode_as_the_request_specific_types() {
    let HostMessage::Result(result) = decode("result_overview") else {
        panic!()
    };
    let overview: Overview = serde_json::from_value(result.result.clone()).unwrap();
    assert_eq!(serde_json::to_value(&overview).unwrap(), result.result);
    assert!(matches!(overview.tabs[0].panes, Pane::Split { .. }));
    assert_eq!(overview.missions[0].asks[1].choices, None);
    for name in ["result_feed", "result_feed_start"] {
        let HostMessage::Result(result) = decode(name) else {
            panic!()
        };
        let page: FeedPage = serde_json::from_value(result.result.clone()).unwrap();
        assert_eq!(serde_json::to_value(page).unwrap(), result.result);
    }
    let HostMessage::FeedAppended(feed) = decode("feed_appended") else {
        panic!()
    };
    assert!(matches!(
        feed.entries[0].content,
        FeedContent::Message { .. }
    ));
    assert!(matches!(feed.entries[1].content, FeedContent::Ask { .. }));
    assert!(matches!(
        feed.entries[3].content,
        FeedContent::Answer { .. }
    ));
    assert!(matches!(
        feed.entries[4].content,
        FeedContent::Signal { .. }
    ));
}

#[test]
fn unknown_fields_do_not_change_the_known_fields() {
    let ClientMessage::Hello(hello) = decode("unknown_field") else {
        panic!()
    };
    let ClientMessage::Hello(known) = decode("hello") else {
        panic!()
    };
    assert_eq!(hello, known);
}

#[test]
fn an_older_v1_message_defaults_a_later_field() {
    // This test-only next revision proves the addition rule without inventing a shipped v1 field.
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FutureHello {
        #[serde(flatten)]
        hello: Hello,
        #[serde(default)]
        future_capability: bool,
    }
    let future: FutureHello = decode("v1_without_later_fields");
    assert_eq!(future.hello.versions, [VERSION]);
    assert!(!future.future_capability);
}

#[test]
fn unknown_requests_keep_the_id_and_produce_the_golden_error() {
    let ClientMessage::Unknown(request) = decode("unknown_request") else {
        panic!()
    };
    assert_eq!(request.id, 24);
    assert_eq!(request.request_type, "futureRequest");
    assert_eq!(
        serde_json::to_value(request.response()).unwrap(),
        fixture("error_unknown_request")
    );
}

#[test]
fn malformed_known_messages_do_not_become_unknown() {
    for value in [
        json!({"type":"attach","id":1}),
        json!({"type":"input","id":2,"session":"s","data":"not base64"}),
        json!({"type":"futureRequest"}),
        json!({"type":"futureRequest","id":"12"}),
        json!({"type":"feed","id":12,"mission":"m","limit":-1}),
        json!([]),
        json!(["overview", 1]),
        json!(["hello", null]),
    ] {
        assert!(
            serde_json::from_value::<ClientMessage>(value.clone()).is_err(),
            "{value}"
        );
    }
    assert!(serde_json::from_value::<HostMessage>(json!({"type":"snapshot"})).is_err());
    for value in [json!(["status", null]), json!(["welcome", null])] {
        assert!(
            serde_json::from_value::<HostMessage>(value.clone()).is_err(),
            "{value}"
        );
    }
}

#[test]
fn known_controllers_ignore_unknown_fields() {
    for (name, known) in &HOST_COMPAT_FIXTURES[1..] {
        let HostMessage::Resized(resized) = decode(name) else {
            panic!()
        };
        assert!(!matches!(resized.controller, Controller::Unknown(_)));
        assert_eq!(resized.controller.effective(), resized.controller);
        assert_eq!(
            serde_json::to_value(HostMessage::Resized(resized)).unwrap(),
            fixture(known)
        );
    }
}

#[test]
fn unknown_push_and_each_enum_use_the_documented_fallback() {
    assert!(matches!(
        decode::<HostMessage>("unknown_push"),
        HostMessage::Unknown(_)
    ));
    let HostMessage::Status(status) = decode("unknown_status") else {
        panic!()
    };
    assert!(matches!(status.status.status, Status::Unrecognized(_)));
    assert_eq!(status.status.status.effective(), Status::Idle);
    let HostMessage::Status(status) = decode("unknown_reason") else {
        panic!()
    };
    assert_eq!(
        status.status.reason.unwrap().effective(),
        NeedsYouReason::Unknown
    );
    let ClientMessage::Attach(attach) = decode("unknown_control") else {
        panic!()
    };
    assert_eq!(attach.control.effective(), ControlMode::IfFree);
    let HostMessage::Resized(resized) = decode("unknown_controller") else {
        panic!()
    };
    assert_eq!(resized.controller.effective(), Controller::None);
    let HostMessage::Closed(closed) = decode("unknown_closed_reason") else {
        panic!()
    };
    assert_eq!(closed.reason.effective(), ClosedReason::Unknown);
    let HostMessage::Closing(closing) = decode("unknown_closing_reason") else {
        panic!()
    };
    assert_eq!(
        closing.reason,
        ClosingReason::Unrecognized("hostRestarting".into())
    );
    assert_eq!(closing.reason.effective(), ClosingReason::Unknown);
    let HostMessage::Error(error) = decode("unknown_error_code") else {
        panic!()
    };
    assert_eq!(error.code.effective(), ErrorCode::Failed);
    assert_eq!(error.message, "A future host error.");
    let HostMessage::Overview(overview) = decode("unknown_overview_enums") else {
        panic!()
    };
    assert_eq!(
        overview.missions[0].state.effective(),
        MissionState::Stopped
    );
    assert_eq!(
        overview.sessions["01M60000000000000000000000"]
            .kind
            .effective(),
        SessionKind::Chat
    );
    let Pane::Split { split, .. } = &overview.tabs[0].panes else {
        panic!()
    };
    assert_eq!(split.effective(), SplitDirection::Row);
    let HostMessage::Overview(overview) = decode("unknown_pane") else {
        panic!()
    };
    assert!(matches!(overview.tabs[0].panes, Pane::Unknown(_)));
    assert!(matches!(
        overview.tabs[0].panes.effective(),
        Pane::Leaf { session: None, .. }
    ));
    let HostMessage::FeedAppended(feed) = decode("unknown_feed_kind") else {
        panic!()
    };
    assert!(matches!(feed.entries[0].content, FeedContent::Unknown(_)));
}

#[test]
fn highest_common_version_is_selected_independent_of_offer_order() {
    let host = VersionRange { min: 1, max: 3 };
    assert_eq!(host.negotiate(&[2, 3, 4]).unwrap(), 3);
    assert_eq!(host.negotiate(&[3, 1, 2]).unwrap(), 3);
    assert_eq!(host.negotiate(&[0, 1, 5, 1]).unwrap(), 1);
    for offered in [&[0, 4][..], &[]] {
        let error = host.negotiate(offered).unwrap_err();
        assert_eq!(error.code, ErrorCode::UnsupportedVersion);
        assert_eq!(error.id, None);
        assert_eq!(error.versions, Some(host));
    }
    let mismatch = VersionRange {
        min: 1,
        max: VERSION,
    }
    .negotiate(&[2])
    .unwrap_err();
    assert_eq!(
        serde_json::to_value(HostMessage::Error(*mismatch)).unwrap(),
        fixture("unsupported_version")
    );
}

#[test]
fn terminal_chunk_boundaries_and_base64_are_stable() {
    assert_eq!(MAX_MESSAGE_SIZE, 1_048_576);
    assert_eq!(TERMINAL_CHUNK_SIZE, 32_768);
    assert_eq!(terminal_chunks(&[]).count(), 0);
    let exact = vec![0xff; TERMINAL_CHUNK_SIZE];
    assert_eq!(terminal_chunks(&exact).collect::<Vec<_>>(), [&exact[..]]);
    let over = vec![0xff; TERMINAL_CHUNK_SIZE + 1];
    let chunks: Vec<_> = terminal_chunks(&over).collect();
    assert_eq!(
        chunks.iter().map(|chunk| chunk.len()).collect::<Vec<_>>(),
        [TERMINAL_CHUNK_SIZE, 1]
    );
    assert_eq!(chunks.concat(), over);
    let bytes = TerminalBytes(vec![0, 255, 251, 10]);
    assert_eq!(serde_json::to_value(&bytes).unwrap(), json!("AP/7Cg=="));
    assert_eq!(
        serde_json::from_value::<TerminalBytes>(json!("AP/7Cg==")).unwrap(),
        bytes
    );
    for bad in ["AP_7Cg==", "AP/7Cg", "!"] {
        assert!(serde_json::from_value::<TerminalBytes>(json!(bad)).is_err());
    }
}

#[test]
fn terminal_history_and_viewport_defaults() {
    let mut missing_history = fixture("attach_if_free");
    missing_history.as_object_mut().unwrap().remove("history");
    let ClientMessage::Attach(older) = serde_json::from_value(missing_history).unwrap() else {
        panic!()
    };
    assert_eq!(older.history_lines(), 1_000);
    let ClientMessage::Attach(attach) = decode("attach_if_free") else {
        panic!()
    };
    assert_eq!(attach.history_lines(), 1_000);
    let ClientMessage::Attach(attach) = decode("attach") else {
        panic!()
    };
    assert_eq!(attach.history_lines(), 100);
    assert_eq!(attach.clamped_size(), (100, 30));
    assert_eq!(
        AttachRequest {
            cols: 1,
            rows: 1,
            ..attach
        }
        .clamped_size(),
        (20, 8)
    );
    let request = ViewportRequest {
        id: 1,
        session: "s".into(),
        cols: 1,
        rows: 1,
        cell_width: None,
        cell_height: None,
    };
    assert_eq!(request.clamped_size(), (20, 8));
    assert_eq!(
        ViewportRequest {
            cols: 100,
            rows: 30,
            ..request
        }
        .clamped_size(),
        (100, 30)
    );
}

fn agent(lifecycle: Lifecycle, activity: Activity, reason: Option<WaitReason>) -> AgentStatus {
    AgentStatus {
        lifecycle,
        observation: AgentObservation {
            activity,
            interactions: reason
                .into_iter()
                .map(|reason| HumanInteraction {
                    id: "q".into(),
                    reason,
                    owners: vec![],
                    since: 1,
                })
                .collect(),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn status_needs_you_precedes_activity_and_preserves_reason() {
    for (reason, expected) in [
        (WaitReason::Approval, NeedsYouReason::Approval),
        (WaitReason::Answer, NeedsYouReason::Answer),
        (WaitReason::Unknown, NeedsYouReason::Unknown),
    ] {
        let status =
            SessionStatus::from(&agent(Lifecycle::Running, Activity::Working, Some(reason)));
        assert_eq!(status.status, Status::NeedsYou);
        assert_eq!(status.reason, Some(expected));
    }
}

#[test]
fn status_working() {
    let status = SessionStatus::from(&agent(Lifecycle::Running, Activity::Working, None));
    assert_eq!(status.status, Status::Working);
    assert_eq!(status.reason, None);
}

#[test]
fn status_idle_including_shell_and_unavailable_observations() {
    for activity in [Activity::Idle, Activity::Ready, Activity::Unavailable] {
        let status = SessionStatus::from(&agent(Lifecycle::Running, activity, None));
        assert_eq!(status.status, Status::Idle);
        assert_eq!(status.reason, None);
    }
}

#[test]
fn status_carries_an_interrupted_members_mark_for_idle_members_only() {
    let mut interrupted = agent(Lifecycle::Running, Activity::Idle, None);
    interrupted.interrupted_since = Some(5);
    let status = SessionStatus::from(&interrupted);
    assert_eq!(status.status, Status::Idle);
    assert_eq!(status.interrupted_since, Some(5));
    let wire = serde_json::to_value(&status).unwrap();
    assert_eq!(wire["interruptedSince"], 5);
    assert_eq!(
        serde_json::from_value::<SessionStatus>(wire).unwrap(),
        status
    );
    interrupted.observation.activity = Activity::Working;
    assert_eq!(SessionStatus::from(&interrupted).interrupted_since, None);
    let older_host: SessionStatus = serde_json::from_value(
        serde_json::json!({"status": "idle", "reason": null, "unread": false}),
    )
    .unwrap();
    assert_eq!(older_host.interrupted_since, None);
}

#[test]
fn status_starting_and_resuming_precede_interactions() {
    for lifecycle in [Lifecycle::Starting, Lifecycle::Resuming] {
        let status = SessionStatus::from(&agent(
            lifecycle,
            Activity::Working,
            Some(WaitReason::Approval),
        ));
        assert_eq!(status.status, Status::Starting);
        assert_eq!(status.reason, None);
    }
}

#[test]
fn status_stopped_precedes_stale_interactions() {
    let status = SessionStatus::from(&agent(
        Lifecycle::Stopped,
        Activity::Working,
        Some(WaitReason::Approval),
    ));
    assert_eq!(status.status, Status::Stopped);
    assert_eq!(status.reason, None);
}

#[test]
fn status_error_precedes_stale_interactions() {
    let status = SessionStatus::from(&agent(
        Lifecycle::Error,
        Activity::Working,
        Some(WaitReason::Approval),
    ));
    assert_eq!(status.status, Status::Error);
    assert_eq!(status.reason, None);
}

#[test]
fn status_unread_is_independent_of_the_flattened_status() {
    let mut value = agent(Lifecycle::Running, Activity::Idle, None);
    assert!(!SessionStatus::from(&value).unread);
    value.unread_since = Some(1);
    assert!(SessionStatus::from(&value).unread);
}

#[test]
fn status_preserves_error_acknowledgement_without_changing_lifecycle() {
    let mut value = agent(Lifecycle::Error, Activity::Unavailable, None);
    value.error_since = Some(100);
    let pending = SessionStatus::from(&value);
    assert!(!pending.error_acknowledged);
    assert_eq!(pending.status, Status::Error);
    value.error_since = None;
    let acknowledged = SessionStatus::from(&value);
    assert!(acknowledged.error_acknowledged);
    assert_eq!(acknowledged.status, Status::Error);
    let wire = serde_json::to_value(&acknowledged).unwrap();
    assert_eq!(wire["errorAcknowledged"], true);
    assert_eq!(
        serde_json::from_value::<SessionStatus>(wire).unwrap(),
        acknowledged
    );
}

#[test]
fn legacy_error_status_still_needs_attention() {
    let wire = json!({"status":"error", "reason":null, "unread":false});
    let status: SessionStatus = serde_json::from_value(wire.clone()).unwrap();
    assert!(!status.error_acknowledged);
    assert_eq!(serde_json::to_value(status).unwrap(), wire);
}

#[test]
fn browser_sizes_clamp_both_axes_to_the_approved_bounds() {
    for (cols, rows, expected) in [
        (0, 0, (20, 8)),
        (80, 24, (80, 24)),
        (u16::MAX, u16::MAX, (512, 256)),
        (10, u16::MAX, (20, 256)),
        (u16::MAX, 1, (512, 8)),
    ] {
        let attach = AttachRequest {
            id: 1,
            session: "test".into(),
            cols,
            rows,
            cell_width: None,
            cell_height: None,
            control: ControlMode::Take,
            history: None,
            resume: None,
            graphics: None,
        };
        let viewport = ViewportRequest {
            id: 2,
            session: "test".into(),
            cols,
            rows,
            cell_width: None,
            cell_height: None,
        };
        assert_eq!(attach.clamped_size(), expected);
        assert_eq!(viewport.clamped_size(), expected);
    }
}

#[test]
fn cell_size_fields_round_trip_clamp_and_decode_when_absent() {
    for name in ["attach", "take_control", "viewport"] {
        let mut without = fixture(name);
        without.as_object_mut().unwrap().remove("cellWidth");
        without.as_object_mut().unwrap().remove("cellHeight");
        let message = ClientMessage::decode(&serde_json::to_vec(&without).unwrap()).unwrap();
        match message {
            ClientMessage::Attach(request) => {
                assert_eq!(request.cell_width, None);
                assert_eq!(request.cell_height, None);
                assert_eq!(request.clamped_cell_size(), (0, 0));
            }
            ClientMessage::TakeControl(request) | ClientMessage::Viewport(request) => {
                assert_eq!(request.cell_width, None);
                assert_eq!(request.cell_height, None);
                assert_eq!(request.clamped_cell_size(), (0, 0));
            }
            _ => panic!("unexpected variant for {name}"),
        }
        let mut bad = fixture(name);
        bad["cellWidth"] = json!("private-cell-canary");
        let error = ClientMessage::decode(&serde_json::to_vec(&bad).unwrap()).unwrap_err();
        assert_eq!(error.code, ErrorCode::BadRequest);
        assert!(!error.message.contains("private-cell-canary"));
        assert!(error.message.contains("field cellWidth must be"));
    }

    for name in ["snapshot", "resized"] {
        let mut without = fixture(name);
        without.as_object_mut().unwrap().remove("cellWidth");
        without.as_object_mut().unwrap().remove("cellHeight");
        let message: HostMessage = serde_json::from_value(without).unwrap();
        match message {
            HostMessage::Snapshot(snapshot) => {
                assert_eq!((snapshot.cell_width, snapshot.cell_height), (0, 0));
            }
            HostMessage::Resized(resized) => {
                assert_eq!((resized.cell_width, resized.cell_height), (0, 0));
            }
            _ => panic!("unexpected variant for {name}"),
        }
    }

    for (w, h, expected) in [
        (None, None, (0, 0)),
        (Some(0), Some(32), (0, 0)),
        (Some(16), Some(0), (0, 0)),
        (Some(16), Some(32), (16, 32)),
        (Some(2000), Some(5000), (1024, 1024)),
    ] {
        let req = ViewportRequest {
            id: 1,
            session: "s".into(),
            cols: 80,
            rows: 24,
            cell_width: w,
            cell_height: h,
        };
        assert_eq!(req.clamped_cell_size(), expected);
    }
}

#[test]
fn snapshot_continuation_defaults_and_validation() {
    let mut value = fixture("snapshot_rep_unfinished");
    let snapshot: Snapshot = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(snapshot.preceding_char, Some('c'));
    assert_eq!(snapshot.unfinished_len, 3);
    value.as_object_mut().unwrap().remove("precedingChar");
    value.as_object_mut().unwrap().remove("unfinishedLen");
    let snapshot: Snapshot = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(snapshot.preceding_char, None);
    assert_eq!(snapshot.unfinished_len, 0);
    value["precedingChar"] = json!("two");
    assert!(serde_json::from_value::<Snapshot>(value.clone()).is_err());
    value["precedingChar"] = json!(null);
    value["unfinishedLen"] = json!(-1);
    assert!(serde_json::from_value::<Snapshot>(value).is_err());
}

#[test]
fn action_fields_are_required_when_load_bearing_and_debug_keeps_bodies_private() {
    for name in [
        "start_chat",
        "start_shell",
        "resume",
        "restart",
        "fork",
        "start_mission",
        "resume_mission",
        "add_mission_role",
    ] {
        for field in ["cols", "rows"] {
            let mut value = fixture(name);
            value.as_object_mut().unwrap().remove(field);
            let error = ClientMessage::decode(&serde_json::to_vec(&value).unwrap()).unwrap_err();
            assert_eq!(error.id, Some(42));
            assert_eq!(error.code, ErrorCode::BadRequest);
            assert!(error.message.contains(&format!("missing field {field}.")));
        }
    }
    for value in [
        json!({"type":"post","id":7,"mission":"m","to":[],"text":"private-body-canary"}),
        json!({"type":"futureSettings","id":8,"credential":"private-body-canary"}),
    ] {
        let message = ClientMessage::decode(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(!format!("{message:?}").contains("private-body-canary"));
    }
    let result = HostMessage::Result(ResultMessage {
        id: 7,
        result: json!({"text":"private-body-canary"}),
    });
    assert!(!format!("{result:?}").contains("private-body-canary"));
    let response = crate::protocol::Response::remote_request(Ok(crate::remote::RemoteResult {
        result: json!({"text":"private-body-canary"}),
        features: vec![],
        supports_remote_session_launch: true,
        supports_remote_mission_extensions: true,
    }));
    assert!(!format!("{response:?}").contains("private-body-canary"));
}

#[test]
fn catalog_and_folder_results_have_their_own_wire_types() {
    let catalog: Catalog =
        serde_json::from_value(fixture("result_catalog")["result"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(catalog).unwrap(),
        fixture("result_catalog")["result"]
    );
    let folders: FolderPage =
        serde_json::from_value(fixture("result_folders")["result"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(folders).unwrap(),
        fixture("result_folders")["result"]
    );
    for name in CLIENT_FIXTURES {
        let value = fixture(name);
        if ActionRequest::NAMES.contains(&value["type"].as_str().unwrap()) {
            let mut future = value.clone();
            future["futureField"] = json!({"new":true});
            assert_eq!(
                serde_json::to_value(
                    ClientMessage::decode(&serde_json::to_vec(&future).unwrap()).unwrap()
                )
                .unwrap(),
                value
            );
        }
    }
    let mut invalid = fixture("layout_split");
    invalid["panes"]["sizes"] = json!([1]);
    assert!(ClientMessage::decode(&serde_json::to_vec(&invalid).unwrap()).is_err());
}

#[test]
fn role_and_crew_wire_fields_and_privacy() {
    let role: RoleRecord =
        serde_json::from_value(fixture("result_role")["result"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(role).unwrap(),
        fixture("result_role")["result"]
    );
    let crew: CrewRecord =
        serde_json::from_value(fixture("result_crew")["result"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(crew).unwrap(),
        fixture("result_crew")["result"]
    );
    let future: RolePermissionMode = serde_json::from_value(json!("futureMode")).unwrap();
    assert_eq!(future.effective(), RolePermissionMode::Default);
    assert_eq!(serde_json::to_value(future).unwrap(), json!("futureMode"));
    for name in [
        "role",
        "crew",
        "create_role",
        "update_role",
        "delete_role",
        "create_crew",
        "update_crew",
        "delete_crew",
        "add_slot",
        "update_slot",
        "remove_slot",
        "reorder_slots",
    ] {
        let body = fixture(name);
        let message = ClientMessage::decode(&serde_json::to_vec(&body).unwrap()).unwrap();
        let ClientMessage::Action(mut action) = message else {
            panic!("{name}")
        };
        assert_eq!(action.id(), 42);
        action.set_id(17);
        assert_eq!(action.id(), 17);
        for field in body
            .as_object()
            .unwrap()
            .keys()
            .filter(|key| !matches!(key.as_str(), "id" | "type"))
        {
            let mut invalid = body.clone();
            invalid[field] = json!({"private-body-canary": true});
            let error = ClientMessage::decode(&serde_json::to_vec(&invalid).unwrap()).unwrap_err();
            assert_eq!(error.code, ErrorCode::BadRequest, "{name}.{field}");
            assert!(
                error.message.contains(&format!("field {field} must be")),
                "{}",
                error.message
            );
            assert!(!error.message.contains("private-body-canary"));
            let mut missing = body.clone();
            missing.as_object_mut().unwrap().remove(field);
            if let Err(error) = ClientMessage::decode(&serde_json::to_vec(&missing).unwrap()) {
                assert_eq!(error.code, ErrorCode::BadRequest);
                assert!(
                    error.message.contains(&format!("missing field {field}.")),
                    "{}",
                    error.message
                );
            } else {
                // Nullable fields may be omitted; all other fields are required.
                assert!(
                    matches!(
                        field.as_str(),
                        "command"
                            | "workingDir"
                            | "systemPrompt"
                            | "model"
                            | "effort"
                            | "speed"
                            | "permissionMode"
                            | "conventions"
                    ) || (field == "runtime" && matches!(name, "add_slot" | "update_slot"))
                );
            }
        }
    }
    let mut body = fixture("create_role");
    body["systemPrompt"] = json!("private-body-canary");
    let request = ClientMessage::decode(&serde_json::to_vec(&body).unwrap()).unwrap();
    assert!(!format!("{request:?}").contains("private-body-canary"));
    let ClientMessage::Action(action) = request else {
        panic!("action expected")
    };
    assert!(!format!("{action:?}").contains("private-body-canary"));
}

#[test]
fn retired_set_lead_request_is_unknown_but_retains_its_id() {
    let ClientMessage::Unknown(request) = decode("set_lead") else {
        panic!("retired action must be unknown")
    };
    assert_eq!(request.id, 42);
    assert_eq!(
        serde_json::to_value(request.response()).unwrap()["code"],
        "unknownRequest"
    );
}

#[test]
fn usage_result_has_a_sanitized_wire_type() {
    let usage: Usage = serde_json::from_value(fixture("result_usage")["result"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(usage).unwrap(),
        fixture("result_usage")["result"]
    );
}

#[test]
fn an_unknown_usage_error_preserves_the_reply_and_other_agents() {
    let mut result = fixture("result_usage")["result"].clone();
    result["agents"][1]["error"] = json!("futureReason");
    let usage: Usage = serde_json::from_value(result.clone()).unwrap();
    assert_eq!(
        usage.agents[0].value.as_ref().unwrap().windows[0].used_percent,
        41.
    );
    let reason = usage.agents[1].error.as_ref().unwrap();
    assert_eq!(
        reason,
        &UsageUnavailableReason::Unrecognized("futureReason".into())
    );
    assert_eq!(reason.effective(), UsageUnavailableReason::InvalidResponse);
    assert_eq!(serde_json::to_value(usage).unwrap(), result);
}

#[test]
fn usage_credits_round_trip_over_companion_transport() {
    let mut result = fixture("result_usage")["result"].clone();
    let credits =
        json!({"balance": "1250.750012345678901234", "hasCredits": true, "unlimited": false});
    result["agents"][0]["value"]["credits"] = credits;
    let usage: Usage = serde_json::from_value(result.clone()).unwrap();
    let value = usage.agents[0].value.clone().unwrap();
    let internal: crate::protocol::usage::AgentUsage = value.clone().into();
    assert_eq!(
        internal.credits.as_ref().unwrap().balance.as_deref(),
        Some("1250.750012345678901234")
    );
    assert_eq!(UsageValue::from(internal), value);
    assert_eq!(serde_json::to_value(usage).unwrap(), result);
}

#[test]
fn usage_conversions_preserve_values_and_known_errors() {
    let usage: Usage = serde_json::from_value(fixture("result_usage")["result"].clone()).unwrap();
    let value = usage.agents[0].value.clone().unwrap();
    let internal: crate::protocol::usage::AgentUsage = value.clone().into();
    assert_eq!(UsageValue::from(internal), value);
    for reason in [
        UsageUnavailableReason::SignIn,
        UsageUnavailableReason::KeychainDenied,
        UsageUnavailableReason::KeychainUnavailable,
        UsageUnavailableReason::ClaudeUnreachable,
        UsageUnavailableReason::CodexNoAnswer,
        UsageUnavailableReason::AntigravityNoAnswer,
        UsageUnavailableReason::InvalidResponse,
    ] {
        let internal: crate::protocol::usage::UnavailableReason = reason.clone().into();
        assert_eq!(UsageUnavailableReason::from(internal), reason);
    }
    assert_eq!(
        crate::protocol::usage::UnavailableReason::from(UsageUnavailableReason::Unrecognized(
            "futureReason".into()
        )),
        crate::protocol::usage::UnavailableReason::InvalidResponse
    );
}

#[test]
fn update_recovery_wire_preserves_versions_and_startup_errors() {
    let HostMessage::Error(error) = decode("error_version_gate") else {
        panic!()
    };
    let gate = error.version_gate.unwrap();
    assert_eq!(gate.runtime, crate::protocol::Runtime::Codex);
    assert_eq!(gate.installed_version, "0.147.0");
    assert_eq!(gate.min_version, "0.149.0");
    let agent = AgentStatus {
        lifecycle: Lifecycle::Stopped,
        startup_error: Some(crate::protocol::StartupError {
            message: "This Codex does not support Runner's hook type.".into(),
            runtime: crate::protocol::Runtime::Codex,
            output: "Error loading config.toml: unknown variant mcp_tool".into(),
        }),
        ..Default::default()
    };
    let status = SessionStatus::from(&agent);
    let value = serde_json::to_value(&status).unwrap();
    let decoded: SessionStatus = serde_json::from_value(value).unwrap();
    assert_eq!(decoded.startup_error, agent.startup_error);
    assert_eq!(decoded.status, Status::Stopped);
    let old: SessionStatus = serde_json::from_value(json!({
        "status":"stopped", "reason":null, "unread":false
    }))
    .unwrap();
    assert!(old.startup_error.is_none());
    assert!(old.codex_workspace_error.is_none());
    assert!(serde_json::to_value(old)
        .unwrap()
        .get("codexWorkspaceError")
        .is_none());
}

#[test]
fn codex_workspace_failure_is_separate_from_update_recovery() {
    let agent = AgentStatus {
        lifecycle: Lifecycle::Error,
        codex_workspace_error: Some(crate::protocol::CodexWorkspaceError {
            started_at: "2026-12-30T01:02:03Z".into(),
            diagnostic:
                "Error: account/read failed: workspace routing discovery failed (code -32603)"
                    .into(),
        }),
        ..Default::default()
    };
    let wire = serde_json::to_value(SessionStatus::from(&agent)).unwrap();
    assert!(wire.get("startupError").is_none());
    let decoded: SessionStatus = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded.status, Status::Error);
    assert_eq!(decoded.codex_workspace_error, agent.codex_workspace_error);
}

#[test]
fn archive_action_wire_keeps_default_shape_and_accepts_optional_with_missions() {
    let default_req = ActionRequest::Archive {
        id: 7,
        target: ActionTarget {
            kind: ActionKind::Session,
            id: "chat-1".into(),
        },
        with_missions: false,
    };
    let default_json = serde_json::to_value(&default_req).unwrap();
    assert!(
        default_json.get("withMissions").is_none(),
        "default archive wire shape omits withMissions for older hosts"
    );
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&default_json).unwrap()).unwrap(),
        ClientMessage::Action(Box::new(default_req))
    );

    let with_missions_req = ActionRequest::Archive {
        id: 8,
        target: ActionTarget {
            kind: ActionKind::Session,
            id: "chat-1".into(),
        },
        with_missions: true,
    };
    let with_missions_json = serde_json::to_value(&with_missions_req).unwrap();
    assert_eq!(with_missions_json["withMissions"], true);
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&with_missions_json).unwrap()).unwrap(),
        ClientMessage::Action(Box::new(with_missions_req))
    );

    let bad = ClientMessage::decode(
        &serde_json::to_vec(&json!({
            "type": "archive",
            "id": 9,
            "target": { "kind": "session", "id": "chat-1" },
            "withMissions": "yes"
        }))
        .unwrap(),
    )
    .unwrap_err();
    assert!(
        bad.message.contains("field withMissions must be a boolean"),
        "{}",
        bad.message
    );
}

#[test]
fn mission_link_actions_validate_fields_and_preserve_id_mapping() {
    assert!(ActionRequest::NAMES.contains(&"linkMission"));
    assert!(ActionRequest::NAMES.contains(&"unlinkMission"));
    for name in ["link_mission", "unlink_mission"] {
        let body = fixture(name);
        let message = ClientMessage::decode(&serde_json::to_vec(&body).unwrap()).unwrap();
        let ClientMessage::Action(mut action) = message else {
            panic!("{name}")
        };
        assert_eq!(action.id(), 42);
        action.set_id(99);
        assert_eq!(action.id(), 99);
        assert!(!format!("{action:?}").contains("mission-a"));
        for field in body
            .as_object()
            .unwrap()
            .keys()
            .filter(|key| !matches!(key.as_str(), "id" | "type"))
        {
            let mut invalid = body.clone();
            invalid[field] = json!({"private-body-canary": true});
            let error = ClientMessage::decode(&serde_json::to_vec(&invalid).unwrap()).unwrap_err();
            assert_eq!(error.code, ErrorCode::BadRequest, "{name}.{field}");
            assert_eq!(
                error.message,
                format!(
                    "{}: field {field} must be a string.",
                    body["type"].as_str().unwrap()
                )
            );
            assert!(!error.message.contains("private-body-canary"));

            let mut missing = body.clone();
            missing.as_object_mut().unwrap().remove(field);
            let error = ClientMessage::decode(&serde_json::to_vec(&missing).unwrap()).unwrap_err();
            assert_eq!(error.code, ErrorCode::BadRequest, "{name}.{field}");
            assert_eq!(
                error.message,
                format!("{}: missing field {field}.", body["type"].as_str().unwrap())
            );
        }
    }
}

#[test]
fn overview_checkout_round_trips_older_omission_and_forward_unknowns() {
    use crate::protocol::files::WorktreeKind;
    use crate::protocol::worktree::{MissingWorktreeBranchState, WorktreeCheckout};
    use std::path::PathBuf;

    let cases = [
        (
            WorktreeCheckout::Git {
                top: PathBuf::from("/Users/dev/repo"),
                main_checkout: PathBuf::from("/Users/dev/repo"),
                kind: WorktreeKind::Main,
                managed: false,
                branch: Some("main".into()),
                commit: Some("abc1234".into()),
                missing: false,
                missing_branch: None,
                candidate_branches: Vec::new(),
            },
            None,
        ),
        (
            WorktreeCheckout::Git {
                top: PathBuf::from(r"C:\Users\dev\repo\.worktrees\feat-win"),
                main_checkout: PathBuf::from(r"C:\Users\dev\repo"),
                kind: WorktreeKind::Linked,
                managed: true,
                branch: Some("feat/win".into()),
                commit: Some("deadbee".into()),
                missing: false,
                missing_branch: None,
                candidate_branches: Vec::new(),
            },
            Some("origin/main".to_owned()),
        ),
        (
            WorktreeCheckout::Git {
                top: PathBuf::from("/Users/dev/repo/.worktrees/feat-ambig"),
                main_checkout: PathBuf::from("/Users/dev/repo"),
                kind: WorktreeKind::Linked,
                managed: true,
                branch: None,
                commit: None,
                missing: true,
                missing_branch: Some(MissingWorktreeBranchState::Ambiguous),
                candidate_branches: vec!["feat/a".into(), "feat-a".into()],
            },
            None,
        ),
        (WorktreeCheckout::Plain { missing: false }, None),
    ];

    for (proto, auto_base) in cases {
        let wire = Checkout::from_protocol(&proto, auto_base.clone());
        let json = serde_json::to_value(&wire).unwrap();
        let decoded: Checkout = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, wire);
        assert_eq!(decoded.to_protocol(), Some((proto, auto_base)));
    }

    // Older hosts omitting checkout & Mission.cwd decode cleanly with None.
    let old_session: Session = serde_json::from_value(json!({
        "kind": "chat",
        "title": "Old",
        "runtime": "codex",
        "cwd": "/Users/dev/repo",
        "status": "idle",
        "reason": null,
        "unread": false
    }))
    .unwrap();
    assert_eq!(old_session.checkout, None);

    let old_mission: Mission = serde_json::from_value(json!({
        "id": "m1",
        "project": null,
        "title": "Old mission",
        "crew": "Duo",
        "state": "running",
        "pinned": false,
        "members": [],
        "asks": [],
        "shells": []
    }))
    .unwrap();
    assert_eq!(old_mission.cwd, None);
    assert_eq!(old_mission.checkout, None);

    // Unknown status / enum values degrade gracefully without breaking Overview decode.
    let future_unknown_status: Checkout = serde_json::from_value(json!({
        "status": "futureWorkspace",
        "futureField": 42
    }))
    .unwrap();
    assert!(matches!(future_unknown_status, Checkout::Unknown(_)));
    assert_eq!(future_unknown_status.to_protocol(), None);
    assert_eq!(
        serde_json::to_value(&future_unknown_status).unwrap(),
        json!({"status": "futureWorkspace", "futureField": 42})
    );

    let future_unknown_kind: Checkout = serde_json::from_value(json!({
        "status": "git",
        "top": "/tmp/x",
        "mainCheckout": "/tmp/x",
        "kind": "futureKind",
        "managed": false,
        "missingBranch": "futureBranchState"
    }))
    .unwrap();
    assert_eq!(future_unknown_kind.to_protocol(), None);
}

#[test]
fn overview_session_model_and_effort_round_trip_and_default_when_omitted() {
    let old: Session = serde_json::from_value(json!({
        "kind": "agent",
        "title": "Coder",
        "runtime": "codex",
        "cwd": "/tmp",
        "status": "idle",
        "reason": null,
        "unread": false
    }))
    .unwrap();
    assert_eq!(old.model, None);
    assert_eq!(old.effort, None);
    let old_wire = serde_json::to_value(&old).unwrap();
    assert!(old_wire.get("model").is_none());
    assert!(old_wire.get("effort").is_none());

    let mut full = old;
    full.model = Some("gpt-6-astra".into());
    full.effort = Some("xhigh".into());
    let wire = serde_json::to_value(&full).unwrap();
    assert_eq!(wire["model"], "gpt-6-astra");
    assert_eq!(wire["effort"], "xhigh");
    let decoded: Session = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded, full);
}

#[test]
fn mission_role_actions_validate_fields_optional_omission_and_privacy() {
    assert!(ActionRequest::NAMES.contains(&"addMissionRole"));
    assert!(ActionRequest::NAMES.contains(&"removeMissionRole"));

    // Minimal addMissionRole omits all optional fields and decodes cleanly.
    let minimal = json!({
        "type": "addMissionRole",
        "id": 42,
        "mission": "mission-a",
        "role": "role-reviewer",
        "cols": 120,
        "rows": 40
    });
    let ClientMessage::Action(action) =
        ClientMessage::decode(&serde_json::to_vec(&minimal).unwrap()).unwrap()
    else {
        panic!("addMissionRole expected");
    };
    assert_eq!(
        *action,
        ActionRequest::AddMissionRole {
            id: 42,
            mission: "mission-a".into(),
            role: "role-reviewer".into(),
            handle: None,
            runtime: None,
            model: None,
            effort: None,
            speed: None,
            task: None,
            cols: 120,
            rows: 40,
        }
    );

    for name in ["add_mission_role", "remove_mission_role"] {
        let body = fixture(name);
        let message = ClientMessage::decode(&serde_json::to_vec(&body).unwrap()).unwrap();
        let ClientMessage::Action(mut action) = message else {
            panic!("{name}")
        };
        assert_eq!(action.id(), 42);
        action.set_id(99);
        assert_eq!(action.id(), 99);
        let debug = format!("{action:?}");
        assert!(!debug.contains("mission-a"));
        assert!(!debug.contains("Review the changes"));

        for field in body
            .as_object()
            .unwrap()
            .keys()
            .filter(|key| !matches!(key.as_str(), "id" | "type"))
        {
            let mut invalid = body.clone();
            invalid[field] = json!({"private-body-canary": true});
            let error = ClientMessage::decode(&serde_json::to_vec(&invalid).unwrap()).unwrap_err();
            assert_eq!(error.code, ErrorCode::BadRequest, "{name}.{field}");
            assert!(
                error.message.contains(&format!("field {field} must be")),
                "{name}.{field}: {}",
                error.message
            );
            assert!(!error.message.contains("private-body-canary"));

            let mut missing = body.clone();
            missing.as_object_mut().unwrap().remove(field);
            if let Err(error) = ClientMessage::decode(&serde_json::to_vec(&missing).unwrap()) {
                assert_eq!(error.code, ErrorCode::BadRequest, "{name}.{field}");
                assert_eq!(
                    error.message,
                    format!("{}: missing field {field}.", body["type"].as_str().unwrap())
                );
                assert!(
                    matches!(field.as_str(), "mission" | "role" | "cols" | "rows")
                        || (name == "remove_mission_role" && field == "handle"),
                    "unexpected required field {name}.{field}"
                );
            } else {
                assert!(
                    name == "add_mission_role"
                        && matches!(
                            field.as_str(),
                            "handle" | "runtime" | "model" | "effort" | "speed" | "task"
                        ),
                    "required field should not omit cleanly: {name}.{field}"
                );
            }
        }
    }
}

#[test]
fn overview_mission_removed_handles_round_trips_and_defaults_when_omitted() {
    let old: Mission = serde_json::from_value(json!({
        "id": "m1",
        "project": null,
        "title": "Old mission",
        "crew": "Duo",
        "state": "running",
        "pinned": false,
        "members": [],
        "asks": [],
        "shells": []
    }))
    .unwrap();
    assert!(old.removed_handles.is_empty());
    let old_wire = serde_json::to_value(&old).unwrap();
    assert!(
        old_wire.get("removedHandles").is_none(),
        "empty removedHandles must be omitted for backward compatibility"
    );

    let mut with_removed = old;
    with_removed.removed_handles = vec!["qa".into(), "reviewer".into()];
    let wire = serde_json::to_value(&with_removed).unwrap();
    assert_eq!(wire["removedHandles"], json!(["qa", "reviewer"]));
    let decoded: Mission = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded, with_removed);
}

#[test]
fn lightweight_project_actions_and_catalog_path_compat() {
    assert!(ActionRequest::NAMES.contains(&"createProject"));
    assert!(ActionRequest::NAMES.contains(&"updateProject"));
    assert!(ActionRequest::NAMES.contains(&"deleteProject"));

    for raw in [
        json!({"type": "createProject", "id": 1, "name": "Research"}),
        json!({"type": "createProject", "id": 1, "name": "Research", "path": null}),
    ] {
        let ClientMessage::Action(action) =
            ClientMessage::decode(&serde_json::to_vec(&raw).unwrap()).unwrap()
        else {
            panic!("createProject expected");
        };
        assert_eq!(
            *action,
            ActionRequest::CreateProject {
                id: 1,
                name: "Research".into(),
                path: None,
            }
        );
    }

    let update_clear = json!({
        "type": "updateProject",
        "id": 2,
        "project": "p1",
        "name": "Research",
        "path": null
    });
    let ClientMessage::Action(action) =
        ClientMessage::decode(&serde_json::to_vec(&update_clear).unwrap()).unwrap()
    else {
        panic!("updateProject expected");
    };
    assert_eq!(
        *action,
        ActionRequest::UpdateProject {
            id: 2,
            project: "p1".into(),
            name: Some("Research".into()),
            path: Some(None),
        }
    );

    // Partial update: omitted `path` preserves existing host path (`path: None`),
    // while omitted `name` preserves existing host name (`name: None`).
    let update_name_only = json!({
        "type": "updateProject",
        "id": 21,
        "project": "p1",
        "name": "Renamed"
    });
    let ClientMessage::Action(action) =
        ClientMessage::decode(&serde_json::to_vec(&update_name_only).unwrap()).unwrap()
    else {
        panic!("updateProject expected");
    };
    assert_eq!(
        *action,
        ActionRequest::UpdateProject {
            id: 21,
            project: "p1".into(),
            name: Some("Renamed".into()),
            path: None,
        }
    );
    let encoded_name_only = serde_json::to_value(&*action).unwrap();
    assert!(encoded_name_only.get("path").is_none());

    let update_path_only = json!({
        "type": "updateProject",
        "id": 22,
        "project": "p1",
        "path": "/tmp/bound"
    });
    let ClientMessage::Action(action) =
        ClientMessage::decode(&serde_json::to_vec(&update_path_only).unwrap()).unwrap()
    else {
        panic!("updateProject expected");
    };
    assert_eq!(
        *action,
        ActionRequest::UpdateProject {
            id: 22,
            project: "p1".into(),
            name: None,
            path: Some(Some("/tmp/bound".into())),
        }
    );

    let delete_keep = json!({
        "type": "deleteProject",
        "id": 3,
        "project": "p1",
        "force": false,
        "keepMembers": true
    });
    let ClientMessage::Action(action) =
        ClientMessage::decode(&serde_json::to_vec(&delete_keep).unwrap()).unwrap()
    else {
        panic!("deleteProject expected");
    };
    assert_eq!(
        *action,
        ActionRequest::DeleteProject {
            id: 3,
            project: "p1".into(),
            force: false,
            keep_members: true,
        }
    );
    assert_eq!(serde_json::to_value(&*action).unwrap()["keepMembers"], true);

    for raw in [
        json!({"id": "p1", "name": "Research", "path": null}),
        json!({"id": "p1", "name": "Research"}),
        json!({"id": "p1", "name": "Research", "path": ""}),
        json!({"id": "p1", "name": "Research", "path": "   "}),
    ] {
        let project: CatalogProject = serde_json::from_value(raw).unwrap();
        assert_eq!(project.path, None);
    }
    let bound: CatalogProject = serde_json::from_value(json!({
        "id": "p2",
        "name": "Runner",
        "path": "/tmp/runner"
    }))
    .unwrap();
    assert_eq!(bound.path.as_deref(), Some("/tmp/runner"));

    // Mixed bound/unbound catalog round-trips cleanly in both peer directions:
    // modern host -> legacy desktop client (which requires `path: String`) AND
    // legacy host -> modern desktop client.
    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct LegacyCatalogProject {
        id: String,
        name: String,
        path: String,
    }
    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct LegacyCatalog {
        projects: Vec<LegacyCatalogProject>,
    }

    let modern_projects = vec![
        CatalogProject {
            id: "p1".into(),
            name: "Runner".into(),
            path: Some("/tmp/runner".into()),
        },
        CatalogProject {
            id: "p2".into(),
            name: "Research".into(),
            path: None,
        },
    ];
    let modern_wire = serde_json::to_value(json!({ "projects": modern_projects })).unwrap();
    assert_eq!(modern_wire["projects"][0]["path"], json!("/tmp/runner"));
    assert_eq!(modern_wire["projects"][1]["path"], json!(""));
    let decoded_by_legacy: LegacyCatalog = serde_json::from_value(modern_wire.clone()).unwrap();
    assert_eq!(
        decoded_by_legacy.projects,
        vec![
            LegacyCatalogProject {
                id: "p1".into(),
                name: "Runner".into(),
                path: "/tmp/runner".into(),
            },
            LegacyCatalogProject {
                id: "p2".into(),
                name: "Research".into(),
                path: String::new(),
            },
        ]
    );
    let decoded_by_modern: Vec<CatalogProject> =
        serde_json::from_value(modern_wire["projects"].clone()).unwrap();
    assert_eq!(decoded_by_modern, modern_projects);

    let legacy_wire = serde_json::to_value(&decoded_by_legacy).unwrap();
    let modern_from_legacy: Vec<CatalogProject> =
        serde_json::from_value(legacy_wire["projects"].clone()).unwrap();
    assert_eq!(modern_from_legacy, modern_projects);
}

#[test]
fn overview_session_role_handle_round_trips_and_defaults_when_omitted() {
    let old: Session = serde_json::from_value(json!({
        "kind": "chat",
        "title": "Renamed chat",
        "runtime": "codex",
        "cwd": "/tmp",
        "status": "idle",
        "reason": null,
        "unread": false
    }))
    .unwrap();
    assert_eq!(old.role_handle, None);
    let old_wire = serde_json::to_value(&old).unwrap();
    assert!(old_wire.get("roleHandle").is_none());

    let mut role_chat = old;
    role_chat.role_handle = Some("architect".into());
    let wire = serde_json::to_value(&role_chat).unwrap();
    assert_eq!(wire["roleHandle"], "architect");
    let decoded: Session = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded, role_chat);
}

#[test]
fn usage_agent_sidebar_and_catalog_runtime_enabled_default_to_true_and_round_trip_false() {
    let HostMessage::Result(result) = decode("result_usage") else {
        panic!("usage result expected")
    };
    let mut usage: Usage = serde_json::from_value(result.result.clone()).unwrap();
    assert!(usage.agents.iter().all(|agent| agent.sidebar));
    assert_eq!(serde_json::to_value(&usage).unwrap(), result.result);
    assert!(result.result["agents"][0].get("sidebar").is_none());

    usage.agents[0].sidebar = false;
    let wire = serde_json::to_value(&usage).unwrap();
    assert_eq!(wire["agents"][0]["sidebar"], json!(false));
    assert!(wire["agents"][1].get("sidebar").is_none());
    let decoded: Usage = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded, usage);
    assert!(!decoded.agents[0].sidebar);
    assert!(decoded.agents[1].sidebar);

    let HostMessage::Result(result) = decode("result_catalog") else {
        panic!("catalog result expected")
    };
    let mut catalog: Catalog = serde_json::from_value(result.result.clone()).unwrap();
    assert!(catalog.runtimes.iter().all(|runtime| runtime.enabled));
    assert_eq!(serde_json::to_value(&catalog).unwrap(), result.result);
    assert!(result.result["runtimes"][0].get("enabled").is_none());

    catalog.runtimes[0].enabled = false;
    let wire = serde_json::to_value(&catalog).unwrap();
    assert_eq!(wire["runtimes"][0]["enabled"], json!(false));
    let decoded: Catalog = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded, catalog);
    assert!(!decoded.runtimes[0].enabled);
}

#[test]
fn attach_resume_field_is_optional_validated_and_round_trips() {
    let ClientMessage::Attach(without) = decode("attach_if_free") else {
        panic!("attach expected")
    };
    assert_eq!(without.resume, None);
    assert!(serde_json::to_value(ClientMessage::Attach(without))
        .unwrap()
        .get("resume")
        .is_none());

    let ClientMessage::Attach(with_resume) = decode("attach_resume") else {
        panic!("attach expected")
    };
    assert_eq!(with_resume.resume, Some(42));
    assert_eq!(
        serde_json::to_value(ClientMessage::Attach(with_resume)).unwrap(),
        fixture("attach_resume")
    );

    let mut null_resume = fixture("attach_resume");
    null_resume["resume"] = json!(null);
    let ClientMessage::Attach(decoded) =
        ClientMessage::decode(&serde_json::to_vec(&null_resume).unwrap()).unwrap()
    else {
        panic!("attach expected")
    };
    assert_eq!(decoded.resume, None);

    for bad in [json!(-1), json!("42"), json!(true)] {
        let mut invalid = fixture("attach_resume");
        invalid["resume"] = bad;
        let error = ClientMessage::decode(&serde_json::to_vec(&invalid).unwrap()).unwrap_err();
        assert_eq!(error.id, Some(19));
        assert_eq!(error.code, ErrorCode::BadRequest);
        assert!(error.message.contains("field resume must be"), "{error:?}");
    }

    let HostMessage::Result(resumed) = decode("result_attach_resumed") else {
        panic!("result expected")
    };
    assert_eq!(resumed.id, 19);
    assert_eq!(resumed.result, json!({"resumed": true}));
}

#[test]
fn closing_message_keeps_version_one_and_older_clients_decode_it_as_unknown_push() {
    assert_eq!(VERSION, 1);
    let HostMessage::Closing(paused) = decode("closing_paused") else {
        panic!("closing expected");
    };
    assert_eq!(paused.reason, ClosingReason::Paused);
    assert_eq!(paused.reason.effective(), ClosingReason::Paused);

    // Older clients that do not recognize `"closing"` fall through to `HostMessage::Unknown(UnknownPush)`.
    let older: UnknownPush = decode("closing_paused");
    assert_eq!(older.push_type, "closing");
    assert_eq!(older.extensions.get("reason"), Some(&json!("paused")));

    let route_disabled: HostMessage =
        serde_json::from_str(r#"{"type":"closing","reason":"routeDisabled"}"#).unwrap();
    let HostMessage::Closing(route_disabled) = route_disabled else {
        panic!("closing expected");
    };
    assert_eq!(route_disabled.reason, ClosingReason::RouteDisabled);
    assert_eq!(
        route_disabled.reason.effective(),
        ClosingReason::RouteDisabled
    );
    assert_eq!(
        serde_json::to_value(HostMessage::Closing(route_disabled)).unwrap(),
        json!({"type": "closing", "reason": "routeDisabled"})
    );
}

#[test]
fn welcome_advertises_optional_direct_endpoints_without_breaking_v1() {
    let base: HostMessage = decode("welcome");
    let HostMessage::Welcome(welcome) = base else {
        panic!("welcome expected");
    };
    assert_eq!(welcome.version, VERSION);
    assert_eq!(welcome.lan, None);
    assert_eq!(welcome.tailscale, None);
    let encoded_base = serde_json::to_value(HostMessage::Welcome(welcome.clone())).unwrap();
    assert!(encoded_base.get("lan").is_none());
    assert!(encoded_base.get("tailscale").is_none());

    let mut with_endpoints = welcome;
    with_endpoints.lan = Some(crate::remote::DirectEndpoint {
        address: "192.168.1.42".into(),
        port: 41920,
    });
    with_endpoints.tailscale = Some(crate::remote::DirectEndpoint {
        address: "mac.tail1a2b.ts.net".into(),
        port: 41920,
    });
    let encoded = serde_json::to_value(HostMessage::Welcome(with_endpoints.clone())).unwrap();
    assert_eq!(
        encoded.get("lan"),
        Some(&json!({"address": "192.168.1.42", "port": 41920}))
    );
    assert_eq!(
        encoded.get("tailscale"),
        Some(&json!({"address": "mac.tail1a2b.ts.net", "port": 41920}))
    );
    let decoded: HostMessage = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, HostMessage::Welcome(with_endpoints));
}

#[test]
fn worktree_actions_optional_fields_and_errors_round_trip_with_legacy_compatibility() {
    for name in [
        "worktreeCheckout",
        "worktreeList",
        "worktreeBranches",
        "worktreeCheck",
        "worktreeArchivePreview",
        "worktreeRemove",
    ] {
        assert!(
            ActionRequest::NAMES.contains(&name),
            "missing ActionRequest::NAMES entry {name}"
        );
    }
    assert!(!ActionRequest::NAMES.contains(&"worktreeStart"));
    assert!(!ActionRequest::NAMES.contains(&"worktreeRestore"));

    // Legacy payloads without worktree / restoreInMain decode cleanly, and default serialization omits them.
    for (fixture_name, expected_omitted_field) in [
        ("start_chat", "worktree"),
        ("start_shell", "worktree"),
        ("start_mission", "worktree"),
        ("resume", "restoreInMain"),
        ("resume_mission", "restoreInMain"),
    ] {
        let raw = fixture(fixture_name);
        let decoded = ClientMessage::decode(&serde_json::to_vec(&raw).unwrap()).unwrap();
        let encoded = serde_json::to_value(&decoded).unwrap();
        assert!(
            encoded.get(expected_omitted_field).is_none(),
            "{fixture_name} must omit default {expected_omitted_field}: {encoded}"
        );
    }

    // New payloads with worktree and restoreInMain round-trip cleanly.
    let start_chat = ActionRequest::StartChat {
        id: 50,
        role: Some("r1".into()),
        runtime: None,
        model: None,
        effort: None,
        speed: None,
        project: None,
        cwd: Some(r"C:\Users\dev\repo".into()),
        worktree: Some(crate::protocol::WorktreeSpec {
            branch: "feat/remote".into(),
            base: Some("origin/main".into()),
        }),
        initial_prompt: None,
        create_tab: false,
        cols: 80,
        rows: 24,
    };
    let wire = serde_json::to_value(&start_chat).unwrap();
    assert_eq!(
        wire["worktree"],
        json!({"branch": "feat/remote", "base": "origin/main"})
    );
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&wire).unwrap()).unwrap(),
        ClientMessage::Action(Box::new(start_chat))
    );

    let start_shell = ActionRequest::StartShell {
        id: 51,
        project: None,
        cwd: Some("/repo".into()),
        worktree: Some(crate::protocol::WorktreeSpec {
            branch: "feat/sh".into(),
            base: None,
        }),
        create_tab: false,
        cols: 100,
        rows: 30,
    };
    let wire = serde_json::to_value(&start_shell).unwrap();
    assert_eq!(wire["worktree"], json!({"branch": "feat/sh"}));
    assert!(wire["worktree"].get("base").is_none());
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&wire).unwrap()).unwrap(),
        ClientMessage::Action(Box::new(start_shell))
    );

    let start_mission = ActionRequest::StartMission {
        id: 52,
        crew: Some("crew-1".into()),
        project: None,
        title: "Remote WT".into(),
        goal: Some("Ship it".into()),
        cwd: Some("/repo".into()),
        worktree: Some(crate::protocol::WorktreeSpec {
            branch: "feat/m".into(),
            base: None,
        }),
        cols: 80,
        rows: 24,
    };
    let wire = serde_json::to_value(&start_mission).unwrap();
    assert_eq!(wire["worktree"], json!({"branch": "feat/m"}));
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&wire).unwrap()).unwrap(),
        ClientMessage::Action(Box::new(start_mission))
    );

    let resume = ActionRequest::Resume {
        id: 53,
        session: "s1".into(),
        cols: 80,
        rows: 24,
        restore_in_main: true,
    };
    let wire = serde_json::to_value(&resume).unwrap();
    assert_eq!(wire["restoreInMain"], json!(true));
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&wire).unwrap()).unwrap(),
        ClientMessage::Action(Box::new(resume))
    );

    let resume_mission = ActionRequest::ResumeMission {
        id: 54,
        mission: "m1".into(),
        cols: 80,
        rows: 24,
        restore_in_main: true,
    };
    let wire = serde_json::to_value(&resume_mission).unwrap();
    assert_eq!(wire["restoreInMain"], json!(true));
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&wire).unwrap()).unwrap(),
        ClientMessage::Action(Box::new(resume_mission))
    );

    // Invalid field shapes report BadRequest with specific field diagnostics.
    let bad_worktree = json!({
        "type": "startChat",
        "id": 55,
        "role": "r1",
        "runtime": null,
        "model": null,
        "effort": null,
        "speed": null,
        "project": null,
        "cwd": "/repo",
        "worktree": "feat/bad",
        "cols": 80,
        "rows": 24
    });
    let err = ClientMessage::decode(&serde_json::to_vec(&bad_worktree).unwrap()).unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
    assert!(err.message.contains("field worktree"), "{err:?}");

    let bad_restore = json!({
        "type": "resume",
        "id": 56,
        "session": "s1",
        "cols": 80,
        "rows": 24,
        "restoreInMain": "yes"
    });
    let err = ClientMessage::decode(&serde_json::to_vec(&bad_restore).unwrap()).unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
    assert!(err.message.contains("field restoreInMain"), "{err:?}");

    // New actions round-trip cleanly.
    let actions = vec![
        ActionRequest::WorktreeCheckout {
            id: 60,
            cwd: r"C:\Users\dev\repo\apps\web".into(),
            project: Some("proj-1".into()),
        },
        ActionRequest::WorktreeList {
            id: 61,
            cwd: r"C:\Users\dev\repo".into(),
        },
        ActionRequest::WorktreeBranches {
            id: 62,
            cwd: "/repo".into(),
        },
        ActionRequest::WorktreeCheck {
            id: 63,
            cwd: "/repo".into(),
            branch: "feat/login".into(),
            base: Some("origin/main".into()),
        },
        ActionRequest::WorktreeArchivePreview {
            id: 64,
            sessions: vec![
                WorktreeArchiveSessionTarget {
                    id: "s1".into(),
                    with_missions: true,
                },
                WorktreeArchiveSessionTarget {
                    id: "s2".into(),
                    with_missions: false,
                },
            ],
            missions: vec!["m1".into()],
        },
        ActionRequest::WorktreeRemove {
            id: 65,
            main_checkout: r"C:\Users\dev\repo".into(),
            path: r"C:\Users\dev\repo\.worktrees\feat-login".into(),
            branch: Some("feat/login".into()),
            commit: None,
        },
    ];
    for action in actions {
        let wire = serde_json::to_value(&action).unwrap();
        let decoded = ClientMessage::decode(&serde_json::to_vec(&wire).unwrap()).unwrap();
        assert_eq!(decoded, ClientMessage::Action(Box::new(action)));
    }

    // Archive preview omits false withMissions on individual targets and accepts omitted lists.
    let preview_minimal = json!({"type": "worktreeArchivePreview", "id": 66});
    let ClientMessage::Action(decoded_preview) =
        ClientMessage::decode(&serde_json::to_vec(&preview_minimal).unwrap()).unwrap()
    else {
        panic!("action expected")
    };
    assert_eq!(
        *decoded_preview,
        ActionRequest::WorktreeArchivePreview {
            id: 66,
            sessions: vec![],
            missions: vec![],
        }
    );

    // Result shapes round-trip cleanly, including Windows paths and unknown future variants.
    let list = WorktreeListResult {
        main_checkout: r"C:\Users\dev\repo".into(),
        entries: vec![WorktreeListEntry {
            path: r"C:\Users\dev\repo\.worktrees\feat-win".into(),
            kind: CheckoutKind::Linked,
            managed: true,
            branch: Some("feat/win".into()),
            commit: Some("abc1234".into()),
            locked: false,
            prunable: false,
            uncommitted: Some(2),
            occupants: vec![
                WorktreeOccupant {
                    kind: WorktreeOccupantKind::Chat,
                    handle: None,
                },
                WorktreeOccupant {
                    kind: WorktreeOccupantKind::MissionSlot,
                    handle: Some("coder".into()),
                },
            ],
            launch_cwd: r"C:\Users\dev\repo\.worktrees\feat-win\apps\web".into(),
        }],
    };
    let list_json = serde_json::to_value(&list).unwrap();
    assert_eq!(list_json["entries"][0]["occupants"][0]["kind"], "chat");
    assert!(list_json["entries"][0]["occupants"][0]
        .get("handle")
        .is_none());
    assert_eq!(
        list_json["entries"][0]["occupants"][1],
        json!({"kind": "missionSlot", "handle": "coder"})
    );
    assert_eq!(
        serde_json::from_value::<WorktreeListResult>(list_json).unwrap(),
        list
    );

    for check in [
        WorktreeCheckResult::NewBranch {
            base: "origin/main".into(),
            path: r"C:\Users\dev\repo\.worktrees\feat-x".into(),
        },
        WorktreeCheckResult::ExistingBranch {
            commit: "deadbee".into(),
            path: "/repo/.worktrees/feat-x".into(),
        },
        WorktreeCheckResult::AlreadyCheckedOut {
            path: "/repo/.worktrees/feat-x".into(),
        },
        WorktreeCheckResult::Invalid {
            reason: "Invalid branch name.".into(),
        },
    ] {
        let v = serde_json::to_value(&check).unwrap();
        assert_eq!(
            serde_json::from_value::<WorktreeCheckResult>(v).unwrap(),
            check
        );
    }
    let unknown_check: WorktreeCheckResult =
        serde_json::from_value(json!({"status": "futureVariant", "x": 1})).unwrap();
    assert!(matches!(unknown_check, WorktreeCheckResult::Unknown(_)));

    // Typed WorktreeError on ErrorMessage & ClientError round-trips for all 9 kinds + future kind.
    use crate::protocol::{ClientError, WorktreeError, WorktreeErrorKind};
    for wt_err in [
        WorktreeError::branch_gone(),
        WorktreeError::branch_ambiguous(vec!["feat/a-b".into(), "feat/a/b".into()]),
        WorktreeError::recreate_failed(),
        WorktreeError::checkout_reappeared(),
        WorktreeError::sibling_busy(),
        WorktreeError::invalid_input(),
        WorktreeError::occupied(),
        WorktreeError::dirty(),
        WorktreeError::stale_target(),
    ] {
        let msg = HostMessage::Error(ErrorMessage {
            version_gate: None,
            worktree_error: Some(wt_err.clone()),
            id: Some(70),
            code: ErrorCode::Failed,
            message: wt_err.safe_message(),
            versions: None,
        });
        let encoded = serde_json::to_value(&msg).unwrap();
        if wt_err.kind == WorktreeErrorKind::BranchAmbiguous {
            assert_eq!(
                encoded["worktreeError"]["candidateBranches"],
                json!(["feat/a-b", "feat/a/b"])
            );
        } else {
            assert!(encoded["worktreeError"].get("candidateBranches").is_none());
        }
        let decoded: HostMessage = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, msg);

        let client_err = ClientError {
            message: wt_err.safe_message(),
            version_gate: None,
            worktree_error: Some(Box::new(wt_err.clone())),
            upload_error: None,
            remote_dispatch: None,
            wsl_settings_hint: false,
        };
        let encoded_ce = serde_json::to_value(&client_err).unwrap();
        assert_eq!(
            serde_json::from_value::<ClientError>(encoded_ce).unwrap(),
            client_err
        );
    }

    let future_err: HostMessage = serde_json::from_value(json!({
        "type": "error",
        "id": 71,
        "code": "failed",
        "message": "Future failure",
        "worktreeError": { "kind": "futureKind" }
    }))
    .unwrap();
    let HostMessage::Error(future_err) = future_err else {
        panic!("error expected")
    };
    assert_eq!(
        future_err.worktree_error.unwrap().kind,
        WorktreeErrorKind::Unrecognized("futureKind".into())
    );
}

#[test]
fn optional_feed_goal_and_answer_note() {
    for value in [None, Some("Only on Friday".to_string())] {
        let page = FeedPage {
            goal: value.clone(),
            entries: vec![],
            before: None,
        };
        let answer = FeedContent::Answer {
            question: "q".into(),
            text: "yes".into(),
            note: value.clone(),
        };
        let wire = serde_json::to_value(&page).unwrap();
        assert_eq!(wire.get("goal").is_some(), value.is_some());
        assert_eq!(serde_json::from_value::<FeedPage>(wire).unwrap(), page);
        let wire = serde_json::to_value(&answer).unwrap();
        assert_eq!(wire.get("note").is_some(), value.is_some());
        assert_eq!(serde_json::from_value::<FeedContent>(wire).unwrap(), answer);
    }
}

#[test]
fn question_actions_and_feed_additions_round_trip() {
    for name in ["dismissQuestion", "reopenQuestion"] {
        let wire = serde_json::json!({"type":name,"id":2,"mission":"m","question":"q"});
        let mut request: ActionRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(request.id(), 2);
        assert_eq!(serde_json::to_value(&request).unwrap(), wire);
        request.set_id(5);
        assert_eq!(request.id(), 5);
        assert!(matches!(
            ClientMessage::decode(&serde_json::to_vec(&wire).unwrap()).unwrap(),
            ClientMessage::Action(_)
        ));
    }
    for wire in [
        serde_json::json!({"kind":"ask","question":"a","prompt":"A","choices":null}),
        serde_json::json!({"kind":"ask","question":"b","prompt":"B","choices":["yes"],"replaces":"a","reason":"new","outcome":{"kind":"answered","choice":"yes","note":"later"}}),
        serde_json::json!({"kind":"questionUpdate","question":"a","status":"reopened"}),
        serde_json::json!({"kind":"questionUpdate","question":"a","status":"withdrawn","asker":"qa","prompt":"Go?","reason":"done"}),
    ] {
        let content: FeedContent = serde_json::from_value(wire.clone()).unwrap();
        assert!(!matches!(content, FeedContent::Unknown(_)));
        assert_eq!(serde_json::to_value(content).unwrap(), wire);
    }
}

#[test]
fn crewless_start_mission_wire_compatibility_and_validation() {
    assert!(!ActionRequest::NAMES.contains(&CREWLESS_MISSION_START_FEATURE));

    let legacy_raw = fixture("start_mission");
    assert_eq!(legacy_raw["crew"], json!("crew-a"));
    let legacy_decoded = ClientMessage::decode(&serde_json::to_vec(&legacy_raw).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(&legacy_decoded).unwrap(), legacy_raw);

    let crewless = ActionRequest::StartMission {
        id: 91,
        crew: None,
        project: Some("proj-1".into()),
        title: "Crewless".into(),
        goal: Some("Ad-hoc task".into()),
        cwd: Some("/repo".into()),
        worktree: None,
        cols: 120,
        rows: 40,
    };
    let wire = serde_json::to_value(&crewless).unwrap();
    assert!(wire.get("crew").is_none(), "None crew should be omitted");
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&wire).unwrap()).unwrap(),
        ClientMessage::Action(Box::new(crewless.clone()))
    );

    let mut with_null = wire.clone();
    with_null["crew"] = Value::Null;
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&with_null).unwrap()).unwrap(),
        ClientMessage::Action(Box::new(crewless))
    );

    for bad_crew in [json!(123), json!(true), json!([]), json!({})] {
        let mut invalid = wire.clone();
        invalid["crew"] = bad_crew;
        let err = ClientMessage::decode(&serde_json::to_vec(&invalid).unwrap()).unwrap_err();
        assert_eq!(err.id, Some(91));
        assert_eq!(err.code, ErrorCode::BadRequest);
        assert!(
            err.message.contains("field crew must be a string or null."),
            "{err:?}"
        );
    }
}

#[test]
fn upload_messages_validate_fields_and_full_chunk_fits_max_message_size() {
    for (bad, expected_id, expected_substring) in [
        (
            json!({"type": "uploadStart", "id": 1, "name": 123, "size": 10}),
            Some(1),
            "field name must be a string",
        ),
        (
            json!({"type": "uploadStart", "id": 2, "name": "a.png", "size": -1}),
            Some(2),
            "field size must be an unsigned 64-bit integer",
        ),
        (
            json!({"type": "uploadStart", "id": 3, "name": "a.png", "size": 10, "mediaType": 42}),
            Some(3),
            "field mediaType must be a string or null",
        ),
        (
            json!({"type": "uploadStart", "id": 4, "name": "a.png", "size": 10, "terminalSession": true}),
            Some(4),
            "field terminalSession must be a string or null",
        ),
        (
            json!({"type": "uploadChunk", "id": 5, "uploadId": "u1", "offset": "0", "data": "AA=="}),
            Some(5),
            "field offset must be an unsigned 64-bit integer",
        ),
        (
            json!({"type": "uploadChunk", "id": 6, "uploadId": "u1", "offset": 0, "data": "not*base64"}),
            Some(6),
            "field data must be standard padded base64",
        ),
        (
            json!({"type": "uploadCancel", "id": 7, "uploadId": 99}),
            Some(7),
            "field uploadId must be a string",
        ),
        (
            json!({"type": "terminalPasteUploads", "id": 8, "session": "s1", "uploads": "u1"}),
            Some(8),
            "field uploads must be an array of strings",
        ),
        (
            json!({"type": "terminalPasteUploads", "id": 9, "uploads": ["u1"]}),
            Some(9),
            "missing field session",
        ),
    ] {
        let err = ClientMessage::decode(&serde_json::to_vec(&bad).unwrap()).unwrap_err();
        assert_eq!(err.id, expected_id, "{bad}");
        assert_eq!(err.code, ErrorCode::BadRequest, "{bad}");
        assert!(
            err.message.contains(expected_substring),
            "got {:?} for {bad}",
            err.message
        );
    }

    let full_chunk = ClientMessage::UploadChunk(UploadChunkRequest {
        id: 100,
        upload_id: "01JABCDEF00000000000000099".into(),
        offset: 10 * 1024 * 1024 - crate::attachments::UPLOAD_CHUNK_SIZE as u64,
        data: TerminalBytes(vec![0xAB; crate::attachments::UPLOAD_CHUNK_SIZE]),
    });
    let encoded = serde_json::to_vec(&full_chunk).unwrap();
    assert!(
        encoded.len() < MAX_MESSAGE_SIZE,
        "encoded chunk {} must fit MAX_MESSAGE_SIZE ({MAX_MESSAGE_SIZE})",
        encoded.len()
    );
    assert!(
        encoded.len() < 96 * 1024,
        "64 KiB chunk should be ~85.4 KiB, got {}",
        encoded.len()
    );
    assert_eq!(ClientMessage::decode(&encoded).unwrap(), full_chunk);
    // Chunk debug must never leak raw bytes.
    let debug = format!("{:?}", full_chunk);
    assert!(!debug.contains("171"));
}

#[test]
fn stream_priority_validates_fields_ids_and_list_caps() {
    assert_eq!(TERMINAL_PRIORITY_FEATURE, "terminalPriority");
    assert_eq!(STREAM_PRIORITY_MAX_SESSIONS, 256);

    let mut message = ClientMessage::StreamPriority(StreamPriorityRequest {
        id: 42,
        focused: vec!["s-focused".into()],
        visible: vec!["s-focused".into(), "s-split".into()],
    });
    assert_eq!(message.id(), Some(42));
    message.set_id(99);
    assert_eq!(message.id(), Some(99));
    let encoded = serde_json::to_vec(&message).unwrap();
    assert_eq!(ClientMessage::decode(&encoded).unwrap(), message);

    // Exact 256-entry boundary succeeds.
    let max_list: Vec<String> = (0..STREAM_PRIORITY_MAX_SESSIONS)
        .map(|i| format!("s-{i}"))
        .collect();
    let max_msg = ClientMessage::StreamPriority(StreamPriorityRequest {
        id: 7,
        focused: max_list.clone(),
        visible: max_list.clone(),
    });
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&max_msg).unwrap()).unwrap(),
        max_msg
    );

    // Malformed fields and >256 entries fail with BadRequest preserving numeric id.
    let over_cap: Vec<String> = (0..=STREAM_PRIORITY_MAX_SESSIONS)
        .map(|i| format!("s-{i}"))
        .collect();
    for (bad, expected_id, expected_substring) in [
        (
            json!({"type": "streamPriority", "focused": [], "visible": []}),
            None,
            "numeric id",
        ),
        (
            json!({"type": "streamPriority", "id": "42", "focused": [], "visible": []}),
            None,
            "numeric id",
        ),
        (
            json!({"type": "streamPriority", "id": 1, "visible": []}),
            Some(1),
            "missing field focused",
        ),
        (
            json!({"type": "streamPriority", "id": 2, "focused": []}),
            Some(2),
            "missing field visible",
        ),
        (
            json!({"type": "streamPriority", "id": 3, "focused": "s1", "visible": []}),
            Some(3),
            "field focused must be an array of strings",
        ),
        (
            json!({"type": "streamPriority", "id": 4, "focused": [], "visible": [123]}),
            Some(4),
            "field visible must be an array of strings",
        ),
        (
            json!({"type": "streamPriority", "id": 5, "focused": over_cap, "visible": []}),
            Some(5),
            "at most 256 entries",
        ),
        (
            json!({"type": "streamPriority", "id": 6, "focused": [], "visible": over_cap}),
            Some(6),
            "at most 256 entries",
        ),
    ] {
        let err = ClientMessage::decode(&serde_json::to_vec(&bad).unwrap()).unwrap_err();
        assert_eq!(err.id, expected_id, "{bad}");
        assert_eq!(err.code, ErrorCode::BadRequest, "{bad}");
        assert!(
            err.message.contains(expected_substring),
            "got {:?} for {bad}",
            err.message
        );
    }
}

#[test]
fn remote_session_launch_fields_round_trip_omit_defaults_and_diagnose_invalid_types_1807() {
    for feature in [
        START_CHAT_PROMPT_FEATURE,
        CREATE_TAB_FEATURE,
        ARCHIVE_WITH_MISSIONS_FEATURE,
    ] {
        assert!(
            !ActionRequest::NAMES.contains(&feature),
            "capability flag {feature} is not an action request type"
        );
    }

    // Legacy payloads without initialPrompt/createTab decode cleanly and omit defaults on re-encode.
    for (fixture_name, omitted) in [
        ("start_chat", &["initialPrompt", "createTab"][..]),
        ("start_shell", &["createTab"][..]),
        ("fork", &["createTab"][..]),
    ] {
        let raw = fixture(fixture_name);
        let decoded = ClientMessage::decode(&serde_json::to_vec(&raw).unwrap()).unwrap();
        let encoded = serde_json::to_value(&decoded).unwrap();
        for field in omitted {
            assert!(
                encoded.get(*field).is_none(),
                "{fixture_name} must omit default {field}: {encoded}"
            );
        }
    }

    // StartChat with initialPrompt + createTab round-trips and redacts prompt in Debug.
    let start_chat = ActionRequest::StartChat {
        id: 71,
        role: Some("role-1".into()),
        runtime: None,
        model: Some("gpt-5".into()),
        effort: Some("high".into()),
        speed: Some("fast".into()),
        project: Some("proj-1".into()),
        cwd: Some(r"C:\repo\app".into()),
        worktree: None,
        initial_prompt: Some("SECRET-FIRST-TURN-TOKEN".into()),
        create_tab: true,
        cols: 120,
        rows: 40,
    };
    let debug_text = format!("{start_chat:?}");
    assert!(
        !debug_text.contains("SECRET-FIRST-TURN-TOKEN"),
        "Debug must not leak initialPrompt: {debug_text}"
    );
    let wire = serde_json::to_value(&start_chat).unwrap();
    assert_eq!(wire["initialPrompt"], "SECRET-FIRST-TURN-TOKEN");
    assert_eq!(wire["createTab"], true);
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&wire).unwrap()).unwrap(),
        ClientMessage::Action(Box::new(start_chat))
    );

    // Explicit `"initialPrompt": null` decodes cleanly as None and omits on re-serialization.
    let null_prompt = json!({
        "type": "startChat",
        "id": 72,
        "role": "role-1",
        "runtime": null,
        "model": null,
        "effort": null,
        "speed": null,
        "project": null,
        "cwd": "/repo",
        "initialPrompt": null,
        "createTab": false,
        "cols": 120,
        "rows": 40
    });
    let decoded_null = ClientMessage::decode(&serde_json::to_vec(&null_prompt).unwrap()).unwrap();
    let reencoded_null = serde_json::to_value(&decoded_null).unwrap();
    assert!(reencoded_null.get("initialPrompt").is_none());
    assert!(reencoded_null.get("createTab").is_none());

    // StartShell and Fork with createTab: true round-trip cleanly.
    let start_shell = ActionRequest::StartShell {
        id: 73,
        project: Some("proj-1".into()),
        cwd: Some("/repo".into()),
        worktree: None,
        create_tab: true,
        cols: 120,
        rows: 40,
    };
    let shell_wire = serde_json::to_value(&start_shell).unwrap();
    assert_eq!(shell_wire["createTab"], true);
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&shell_wire).unwrap()).unwrap(),
        ClientMessage::Action(Box::new(start_shell))
    );

    let fork = ActionRequest::Fork {
        id: 74,
        session: "s-1".into(),
        title: Some("Branch chat".into()),
        create_tab: true,
        cols: 120,
        rows: 40,
    };
    let fork_wire = serde_json::to_value(&fork).unwrap();
    assert_eq!(fork_wire["createTab"], true);
    assert_eq!(
        ClientMessage::decode(&serde_json::to_vec(&fork_wire).unwrap()).unwrap(),
        ClientMessage::Action(Box::new(fork))
    );

    // Replies with placement (non-null and null) and archivedMissions round-trip.
    for payload in [
        json!({"session": "s-new", "tabId": "tab-1", "paneId": "pane-1"}),
        json!({"session": "s-fast-shell", "tabId": null, "paneId": null}),
        json!({"archivedMissions": ["m-1", "m-2"]}),
    ] {
        let msg = HostMessage::Result(ResultMessage {
            id: 75,
            result: payload.clone(),
        });
        let raw = serde_json::to_vec(&msg).unwrap();
        let back: HostMessage = serde_json::from_slice(&raw).unwrap();
        assert_eq!(back, msg);
    }

    // Invalid field types return BadRequest naming the field and preserving request id.
    for (bad, expected_id, expected_substring) in [
        (
            json!({
                "type": "startChat",
                "id": 81,
                "role": "r1",
                "runtime": null,
                "model": null,
                "effort": null,
                "speed": null,
                "project": null,
                "cwd": "/repo",
                "initialPrompt": 123,
                "cols": 120,
                "rows": 40
            }),
            Some(81),
            "field initialPrompt must be a string or null",
        ),
        (
            json!({
                "type": "startChat",
                "id": 82,
                "role": "r1",
                "runtime": null,
                "model": null,
                "effort": null,
                "speed": null,
                "project": null,
                "cwd": "/repo",
                "createTab": "yes",
                "cols": 120,
                "rows": 40
            }),
            Some(82),
            "field createTab must be a boolean",
        ),
        (
            json!({
                "type": "startChat",
                "id": 83,
                "role": "r1",
                "runtime": null,
                "model": null,
                "effort": null,
                "speed": null,
                "project": null,
                "cwd": "/repo",
                "createTab": null,
                "cols": 120,
                "rows": 40
            }),
            Some(83),
            "field createTab must be a boolean",
        ),
        (
            json!({
                "type": "startShell",
                "id": 84,
                "project": null,
                "cwd": "/repo",
                "createTab": 1,
                "cols": 120,
                "rows": 40
            }),
            Some(84),
            "field createTab must be a boolean",
        ),
        (
            json!({
                "type": "startShell",
                "id": 85,
                "project": null,
                "cwd": "/repo",
                "createTab": null,
                "cols": 120,
                "rows": 40
            }),
            Some(85),
            "field createTab must be a boolean",
        ),
        (
            json!({
                "type": "fork",
                "id": 86,
                "session": "s-1",
                "title": null,
                "createTab": "true",
                "cols": 120,
                "rows": 40
            }),
            Some(86),
            "field createTab must be a boolean",
        ),
        (
            json!({
                "type": "fork",
                "id": 87,
                "session": "s-1",
                "title": null,
                "createTab": null,
                "cols": 120,
                "rows": 40
            }),
            Some(87),
            "field createTab must be a boolean",
        ),
    ] {
        let err = ClientMessage::decode(&serde_json::to_vec(&bad).unwrap()).unwrap_err();
        assert_eq!(err.id, expected_id, "{bad}");
        assert_eq!(err.code, ErrorCode::BadRequest, "{bad}");
        assert!(
            err.message.contains(expected_substring),
            "got {:?} for {bad}",
            err.message
        );
    }

    // RemoteResult local-daemon forwarding capability defaults to false for legacy payloads,
    // omits false on serialization, and round-trips true for current daemons.
    let legacy_remote: crate::remote::RemoteResult = serde_json::from_value(
        json!({"result": {"tabs": []}, "features": ["startChat", "createTab"]}),
    )
    .unwrap();
    assert!(!legacy_remote.supports_remote_session_launch);
    let legacy_val = serde_json::to_value(&legacy_remote).unwrap();
    assert!(legacy_val.get("supports_remote_session_launch").is_none());

    let current_remote = crate::remote::RemoteResult {
        result: json!({"tabs": []}),
        features: vec!["startChat".into(), CREATE_TAB_FEATURE.into()],
        supports_remote_session_launch: true,
        supports_remote_mission_extensions: true,
    };
    let current_val = serde_json::to_value(&current_remote).unwrap();
    assert_eq!(current_val["supports_remote_session_launch"], true);
    assert_eq!(current_val["supports_remote_mission_extensions"], true);
    let decoded_current: crate::remote::RemoteResult = serde_json::from_value(current_val).unwrap();
    assert!(decoded_current.supports_remote_session_launch);
    assert!(decoded_current.supports_remote_mission_extensions);
}

#[test]
fn feed_include_all_and_answer_note_extensions_preserve_legacy_wire_compatibility() {
    // Legacy requests decode with opt-in extensions defaulted off and omit them on re-encode.
    let ClientMessage::Feed(legacy_feed) = decode("feed_request") else {
        panic!("expected feed");
    };
    assert!(!legacy_feed.include_all);
    let legacy_feed_val = serde_json::to_value(ClientMessage::Feed(legacy_feed)).unwrap();
    assert!(legacy_feed_val.get("includeAll").is_none());

    let ClientMessage::Answer(legacy_answer) = decode("answer") else {
        panic!("expected answer");
    };
    assert_eq!(legacy_answer.note, None);
    let legacy_answer_val = serde_json::to_value(ClientMessage::Answer(legacy_answer)).unwrap();
    assert!(legacy_answer_val.get("note").is_none());

    // Explicit `"includeAll": false` and `"note": null` decode as defaults and omit on re-encode.
    let explicit_false = ClientMessage::decode(
        br#"{"type":"feed","id":20,"mission":"m1","before":null,"limit":50,"includeAll":false}"#,
    )
    .unwrap();
    let ClientMessage::Feed(explicit_false_feed) = explicit_false else {
        panic!("expected feed");
    };
    assert!(!explicit_false_feed.include_all);
    assert!(
        serde_json::to_value(ClientMessage::Feed(explicit_false_feed))
            .unwrap()
            .get("includeAll")
            .is_none()
    );

    let explicit_null_note = ClientMessage::decode(
        br#"{"type":"answer","id":21,"mission":"m1","question":"q1","text":"Yes","note":null}"#,
    )
    .unwrap();
    let ClientMessage::Answer(explicit_null_answer) = explicit_null_note else {
        panic!("expected answer");
    };
    assert_eq!(explicit_null_answer.note, None);
    assert!(
        serde_json::to_value(ClientMessage::Answer(explicit_null_answer))
            .unwrap()
            .get("note")
            .is_none()
    );

    // New requests and feed entries round-trip with opt-in fields preserved.
    let ClientMessage::Feed(full_feed) = decode("feed_request_include_all") else {
        panic!("expected full feed");
    };
    assert!(full_feed.include_all);

    let ClientMessage::Answer(noted_answer) = decode("answer_note") else {
        panic!("expected noted answer");
    };
    assert_eq!(
        noted_answer.note.as_deref(),
        Some("Use the development profile only.")
    );

    let HostMessage::Result(res) = decode("result_feed_include_all") else {
        panic!("expected result");
    };
    let page: FeedPage = serde_json::from_value(res.result).unwrap();
    assert_eq!(page.entries.len(), 4);
    assert!(matches!(
        &page.entries[0].content,
        FeedContent::Signal { signal, .. } if signal == "inbox_read"
    ));
    assert!(matches!(
        &page.entries[1].content,
        FeedContent::Message {
            question: Some(q),
            ..
        } if q == "01MA0000000000000000000000"
    ));
    assert!(matches!(
        &page.entries[2].content,
        FeedContent::Answer {
            note: Some(note),
            text,
            ..
        } if note == "Use the development profile only." && text == "Yes"
    ));
    assert!(matches!(
        &page.entries[3].content,
        FeedContent::Signal { signal, .. } if signal == "session_status"
    ));

    // Legacy message entries decode with `question: None` and omit `"question"` on serialization.
    let HostMessage::Result(legacy_res) = decode("result_feed") else {
        panic!("expected result");
    };
    let legacy_page: FeedPage = serde_json::from_value(legacy_res.result).unwrap();
    let FeedContent::Message { question, .. } = &legacy_page.entries[4].content else {
        panic!("expected message");
    };
    assert_eq!(*question, None);
    assert!(serde_json::to_value(&legacy_page.entries[4])
        .unwrap()
        .get("question")
        .is_none());

    // Malformed opt-in fields are rejected with BadRequest and preserve the request id.
    for (bad, expected_id, expected_substring) in [
        (
            json!({
                "type": "feed",
                "id": 91,
                "mission": "m1",
                "before": null,
                "limit": 50,
                "includeAll": "true"
            }),
            Some(91),
            "field includeAll must be a boolean",
        ),
        (
            json!({
                "type": "feed",
                "id": 92,
                "mission": "m1",
                "before": null,
                "limit": 50,
                "includeAll": null
            }),
            Some(92),
            "field includeAll must be a boolean",
        ),
        (
            json!({
                "type": "answer",
                "id": 93,
                "mission": "m1",
                "question": "q1",
                "text": "Yes",
                "note": 42
            }),
            Some(93),
            "field note must be a string or null",
        ),
        (
            json!({
                "type": "answer",
                "id": 94,
                "mission": "m1",
                "question": "q1",
                "text": "Yes",
                "note": ["a"]
            }),
            Some(94),
            "field note must be a string or null",
        ),
    ] {
        let err = ClientMessage::decode(&serde_json::to_vec(&bad).unwrap()).unwrap_err();
        assert_eq!(err.id, expected_id, "{bad}");
        assert_eq!(err.code, ErrorCode::BadRequest, "{bad}");
        assert!(
            err.message.contains(expected_substring),
            "got {:?} for {bad}",
            err.message
        );
    }

    // Legacy RemoteResult omits `supports_remote_mission_extensions` and decodes as false.
    let legacy_remote: crate::remote::RemoteResult =
        serde_json::from_value(json!({"result": null, "features": ["feed", "answer"]})).unwrap();
    assert!(!legacy_remote.supports_remote_mission_extensions);
    assert!(serde_json::to_value(&legacy_remote)
        .unwrap()
        .get("supports_remote_mission_extensions")
        .is_none());
}

#[test]
fn post_uploads_and_attachment_fetch_decode_and_reject_malformed_fields() {
    let ClientMessage::Post(post) = decode("post_uploads") else {
        panic!("expected post");
    };
    assert_eq!(post.uploads.len(), 2);
    assert!(post.text.is_empty());

    let ClientMessage::Post(plain) = decode("post") else {
        panic!("expected plain post");
    };
    assert!(plain.uploads.is_empty());
    let plain_json = serde_json::to_value(ClientMessage::Post(plain)).unwrap();
    assert!(plain_json.get("uploads").is_none());

    let ClientMessage::AttachmentFetch(fetch) = decode("attachment_fetch") else {
        panic!("expected attachmentFetch");
    };
    assert_eq!(fetch.variant, AttachmentFetchVariant::Thumbnail);
    assert_eq!(fetch.max_bytes, Some(65536));

    let HostMessage::Result(res) = decode("result_attachment_fetch") else {
        panic!("expected result");
    };
    let parsed: AttachmentFetchResult = serde_json::from_value(res.result).unwrap();
    assert_eq!(parsed.total_bytes, 12);
    assert_eq!(parsed.data.0, b"hello world!");
    assert!(parsed.eof);
    assert_eq!(parsed.media_type.as_deref(), Some("image/jpeg"));
    assert!(!format!("{parsed:?}").contains("hello world!"));

    let HostMessage::FeedAppended(appended) = decode("feed_appended_attachments") else {
        panic!("expected feedAppended");
    };
    let FeedContent::Message {
        attachment_count,
        attachments,
        ..
    } = &appended.entries[0].content
    else {
        panic!("expected message");
    };
    assert_eq!(*attachment_count, 2);
    assert_eq!(attachments.len(), 2);
    assert_eq!(attachments[0].kind, FeedAttachmentKind::Image);
    assert_eq!(attachments[1].kind, FeedAttachmentKind::File);

    for (bad, expected_id) in [
        (
            json!({
                "type": "post",
                "id": 101,
                "mission": "m1",
                "to": [],
                "text": "",
                "uploads": "not-an-array"
            }),
            Some(101),
        ),
        (
            json!({
                "type": "attachmentFetch",
                "id": 102,
                "mission": "m1",
                "eventId": "e1",
                "index": 0,
                "variant": "invalid",
                "offset": 0
            }),
            Some(102),
        ),
        (
            json!({
                "type": "attachmentFetch",
                "id": 103,
                "mission": "m1",
                "eventId": "e1",
                "index": -1,
                "variant": "original",
                "offset": 0
            }),
            Some(103),
        ),
    ] {
        let err = ClientMessage::decode(&serde_json::to_vec(&bad).unwrap()).unwrap_err();
        assert_eq!(err.id, expected_id);
        assert_eq!(err.code, ErrorCode::BadRequest);
    }
}

#[test]
fn terminal_graphics_fixtures_negotiation_validation_and_redaction() {
    let ClientMessage::Attach(opt_in) = decode("attach_graphics") else {
        panic!("expected attach_graphics");
    };
    assert!(opt_in.wants_static_graphics());

    let ClientMessage::Attach(declined) = decode("attach_graphics_none") else {
        panic!("expected attach_graphics_none");
    };
    assert!(!declined.wants_static_graphics());

    let ClientMessage::Attach(legacy) = decode("attach") else {
        panic!("expected attach");
    };
    assert!(!legacy.wants_static_graphics());
    assert!(legacy.graphics.is_none());

    // Unknown future graphics mode string falls back safely to None on v1 hosts.
    let future_mode = json!({
        "type": "attach",
        "id": 41,
        "session": "s",
        "cols": 80,
        "rows": 24,
        "control": "ifFree",
        "history": null,
        "graphics": "futureAnimated"
    });
    let ClientMessage::Attach(future_attach) =
        ClientMessage::decode(&serde_json::to_vec(&future_mode).unwrap()).unwrap()
    else {
        panic!("expected attach");
    };
    assert!(!future_attach.wants_static_graphics());

    // Non-string graphics value returns badRequest preserving request id.
    let bad_graphics = json!({
        "type": "attach",
        "id": 42,
        "session": "s",
        "cols": 80,
        "rows": 24,
        "control": "ifFree",
        "history": null,
        "graphics": true
    });
    let err = ClientMessage::decode(&serde_json::to_vec(&bad_graphics).unwrap()).unwrap_err();
    assert_eq!(err.id, Some(42));
    assert_eq!(err.code, ErrorCode::BadRequest);

    // Snapshot without graphics omits the field for legacy parity; snapshot_graphics enables it.
    let HostMessage::Snapshot(plain_snap) = decode("snapshot") else {
        panic!("expected snapshot");
    };
    assert!(!plain_snap.graphics);
    assert!(serde_json::to_value(HostMessage::Snapshot(plain_snap))
        .unwrap()
        .get("graphics")
        .is_none());

    let HostMessage::Snapshot(gfx_snap) = decode("snapshot_graphics") else {
        panic!("expected snapshot_graphics");
    };
    assert!(gfx_snap.graphics);

    // Graphics image, chunked pair, place and delete fixtures round-trip and redact payload in Debug.
    let HostMessage::Graphics(image_msg) = decode("graphics_image") else {
        panic!("expected graphics_image");
    };
    assert_eq!(image_msg.screen, TerminalScreen::Primary);
    assert!(!format!("{image_msg:?}").contains("iVBORw0KGgo"));
    let TerminalGraphicsOp::Image {
        image_id,
        width,
        height,
        total_bytes,
        data,
        placement,
        more,
        ..
    } = &image_msg.op
    else {
        panic!("expected image op");
    };
    assert_eq!(
        (*image_id, *width, *height, *total_bytes, *more),
        (49408, 1, 1, 70, false)
    );
    assert_eq!(data.0.len(), 70);
    assert_eq!(
        placement.as_ref().map(|p| (p.columns, p.rows)),
        Some((6, 3))
    );

    let HostMessage::Graphics(part1) = decode("graphics_image_chunk_start") else {
        panic!("expected chunk start");
    };
    let HostMessage::Graphics(part2) = decode("graphics_image_chunk_end") else {
        panic!("expected chunk end");
    };
    let (
        TerminalGraphicsOp::Image {
            data: d1, more: m1, ..
        },
        TerminalGraphicsOp::Image {
            data: d2,
            more: m2,
            offset: o2,
            ..
        },
    ) = (&part1.op, &part2.op)
    else {
        panic!("expected chunked image ops");
    };
    assert!(*m1 && !*m2 && *o2 == 32);
    let mut joined = d1.0.clone();
    joined.extend_from_slice(&d2.0);
    assert_eq!(joined, data.0);

    let HostMessage::Graphics(place_msg) = decode("graphics_place") else {
        panic!("expected graphics_place");
    };
    assert!(matches!(
        place_msg.op,
        TerminalGraphicsOp::Place {
            image_id: 49408,
            ..
        }
    ));

    let HostMessage::Graphics(delete_msg) = decode("graphics_delete") else {
        panic!("expected graphics_delete");
    };
    assert!(matches!(
        delete_msg.op,
        TerminalGraphicsOp::Delete {
            selector: TerminalGraphicsDelete::ById {
                image_id: 49408,
                placement_id: 0,
            },
            free_data: true,
        }
    ));
}

#[test]
fn installation_proof_message_validation_and_redaction() {
    let ClientMessage::InstallationProof(mut req) = decode("installation_proof") else {
        panic!("expected installation_proof");
    };
    assert_eq!(req.id, 79);
    assert_eq!(req.proof.0.len(), channel::INSTALLATION_PROOF_REQUEST_LEN);
    let mut wrapped = ClientMessage::InstallationProof(req.clone());
    assert_eq!(wrapped.id(), Some(79));
    wrapped.set_id(88);
    assert_eq!(wrapped.id(), Some(88));
    req.id = 79;

    let HostMessage::Result(res_msg) = decode("result_installation_proof") else {
        panic!("expected result_installation_proof");
    };
    assert_eq!(res_msg.id, 79);
    let parsed_reply = InstallationProofResult::decode_value(&res_msg.result).unwrap();
    assert_eq!(
        parsed_reply.reply.0.len(),
        channel::INSTALLATION_PROOF_REPLY_LEN
    );

    // Debug output redacts proof and reply bytes completely.
    let raw_req_b64 = fixture("installation_proof")["proof"]
        .as_str()
        .unwrap()
        .to_owned();
    let raw_res_b64 = fixture("result_installation_proof")["result"]["reply"]
        .as_str()
        .unwrap()
        .to_owned();
    for debug in [
        format!("{req:?}"),
        format!("{:?}", req.proof),
        format!("{wrapped:?}"),
        format!("{parsed_reply:?}"),
        format!("{:?}", parsed_reply.reply),
        format!("{res_msg:?}"),
        format!("{:?}", HostMessage::Result(res_msg.clone())),
    ] {
        assert!(
            !debug.contains(&raw_req_b64),
            "leaked request proof: {debug}"
        );
        assert!(!debug.contains(&raw_res_b64), "leaked reply proof: {debug}");
    }

    // Invalid installationProof requests preserve numeric id and never echo proof bytes.
    let oversized = "A".repeat(4096);
    for (body, expected_id) in [
        (json!({"type": "installationProof", "id": 11}), Some(11)),
        (
            json!({"type": "installationProof", "id": 12, "proof": 12345}),
            Some(12),
        ),
        (
            json!({"type": "installationProof", "id": 13, "proof": "short"}),
            Some(13),
        ),
        (
            json!({"type": "installationProof", "id": 14, "proof": oversized}),
            Some(14),
        ),
        (
            json!({"type": "installationProof", "id": 15, "proof": "!".repeat(128)}),
            Some(15),
        ),
        (
            json!({"type": "installationProof", "proof": raw_req_b64}),
            None,
        ),
    ] {
        let err = ClientMessage::decode(&serde_json::to_vec(&body).unwrap()).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadRequest);
        assert_eq!(err.id, expected_id);
        assert!(err.message.len() <= 120);
        assert!(!err.message.contains("AAAA"));
        assert!(!err.message.contains("!!!!"));
    }

    // Invalid InstallationProofResult payloads fail explicitly.
    for bad in [
        json!({}),
        json!({"reply": 123}),
        json!({"reply": "short"}),
        json!({"reply": "A".repeat(65)}),
        json!({"reply": "!".repeat(64)}),
    ] {
        assert!(InstallationProofResult::decode_value(&bad).is_err());
    }
}
