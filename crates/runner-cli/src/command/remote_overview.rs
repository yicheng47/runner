use runner_core::companion::{self, ClientMessage, Overview, OverviewRequest};

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RemoteMemberBucket {
    Live,
    Stopped,
    Error,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RemoteMemberStatus {
    pub(super) bucket: RemoteMemberBucket,
    pub(super) session_status: &'static str,
    pub(super) mission_list_lifecycle: &'static str,
    pub(super) mission_show_status: &'static str,
}

impl RemoteMemberStatus {
    pub(super) const MISSING_MEMBER: Self = Self {
        bucket: RemoteMemberBucket::Stopped,
        session_status: "stopped",
        mission_list_lifecycle: "stopped",
        mission_show_status: "stopped",
    };

    pub(super) const fn is_live(self) -> bool {
        matches!(self.bucket, RemoteMemberBucket::Live)
    }
}

pub(super) fn interpret_remote_session_status(
    status: &companion::SessionStatus,
) -> RemoteMemberStatus {
    match &status.status {
        companion::Status::Starting => RemoteMemberStatus {
            bucket: RemoteMemberBucket::Live,
            session_status: "starting",
            mission_list_lifecycle: "running",
            mission_show_status: "running",
        },
        companion::Status::Idle => RemoteMemberStatus {
            bucket: RemoteMemberBucket::Live,
            session_status: "idle",
            mission_list_lifecycle: "running",
            mission_show_status: "running",
        },
        companion::Status::Working => RemoteMemberStatus {
            bucket: RemoteMemberBucket::Live,
            session_status: "working",
            mission_list_lifecycle: "running",
            mission_show_status: "running",
        },
        companion::Status::NeedsYou => RemoteMemberStatus {
            bucket: RemoteMemberBucket::Live,
            session_status: "needs_you",
            mission_list_lifecycle: "running",
            mission_show_status: "running",
        },
        companion::Status::Stopped => RemoteMemberStatus {
            bucket: RemoteMemberBucket::Stopped,
            session_status: "stopped",
            mission_list_lifecycle: "stopped",
            mission_show_status: "stopped",
        },
        companion::Status::Error => RemoteMemberStatus {
            bucket: RemoteMemberBucket::Error,
            session_status: "error",
            mission_list_lifecycle: "error",
            mission_show_status: "crashed",
        },
        companion::Status::Unrecognized(_) => RemoteMemberStatus {
            bucket: RemoteMemberBucket::Unknown,
            session_status: "unknown",
            mission_list_lifecycle: "unknown",
            mission_show_status: "unknown",
        },
    }
}

pub(super) struct RemoteOverviewWithCapabilities {
    pub(super) overview: Overview,
    pub(super) features: Vec<String>,
    pub(super) supports_remote_session_launch: bool,
    pub(super) supports_remote_mission_extensions: bool,
}

pub(super) async fn fetch_remote_overview_with_capabilities(
    client: &impl Caller,
    node: &NodeSummary,
) -> Result<RemoteOverviewWithCapabilities, CliError> {
    let remote = client
        .remote_request(&node.id, ClientMessage::Overview(OverviewRequest { id: 0 }))
        .await?;
    let overview: Overview = serde_json::from_value(remote.result).map_err(|error| CliError {
        code: 1,
        message: format!("invalid remote overview from {}: {error}", node.name),
    })?;
    Ok(RemoteOverviewWithCapabilities {
        overview,
        features: remote.features,
        supports_remote_session_launch: remote.supports_remote_session_launch,
        supports_remote_mission_extensions: remote.supports_remote_mission_extensions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use runner_core::companion::{
        self, ActionRequest, Catalog, CatalogProject, FeedPage, LinkedChat, Member, MissionState,
        Pane, Project, Session, SessionKind, SessionStatus, Status, Tab, ANSWER_NOTE_FEATURE,
        CREATE_TAB_FEATURE, FEED_INCLUDE_ALL_FEATURE,
    };
    use runner_core::remote::{RemoteResult, RouteKind};
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    fn studio_node() -> NodeSummary {
        NodeSummary {
            id: "a1b2 c3d4 e5f6 7890 abcd".into(),
            name: "Studio".into(),
            current: false,
            online: true,
            turned_off: false,
            platform: Some("macos".into()),
            arch: Some("arm64".into()),
            runner_version: Some("0.23.1".into()),
            active_route: Some(RouteKind::Lan),
            active_rtt_ms: Some(2),
            available_routes: vec![RouteKind::Lan],
        }
    }

    fn capability_overview() -> Overview {
        let mut sessions = BTreeMap::new();
        sessions.insert(
            "01S_CHAT".into(),
            Session {
                kind: SessionKind::Chat,
                title: "Chat".into(),
                runtime: Some("codex".into()),
                role_handle: None,
                model: None,
                effort: None,
                cwd: Some("/remote/runner".into()),
                status: SessionStatus {
                    startup_error: None,
                    codex_workspace_error: None,
                    status: Status::Idle,
                    reason: None,
                    unread: false,
                    error_acknowledged: false,
                    interrupted_since: None,
                },
                checkout: None,
                resumable: Some(true),
                title_pinned: None,
                default_title: None,
                execution_target: Default::default(),
            },
        );
        sessions.insert(
            "01S_MEMBER".into(),
            Session {
                kind: SessionKind::Agent,
                title: "coder".into(),
                runtime: Some("codex".into()),
                role_handle: Some("coder".into()),
                model: None,
                effort: None,
                cwd: Some("/remote/runner".into()),
                status: SessionStatus {
                    startup_error: None,
                    codex_workspace_error: None,
                    status: Status::Working,
                    reason: None,
                    unread: false,
                    error_acknowledged: false,
                    interrupted_since: None,
                },
                checkout: None,
                resumable: None,
                title_pinned: None,
                default_title: None,
                execution_target: Default::default(),
            },
        );

        Overview {
            projects: vec![Project {
                id: "proj-1".into(),
                name: "Runner".into(),
            }],
            tabs: vec![Tab {
                id: "tab-1".into(),
                project: Some("proj-1".into()),
                name: "Chat".into(),
                pinned: false,
                panes: Pane::Leaf {
                    session: Some("01S_CHAT".into()),
                },
                shells: vec![],
                has_local_files: false,
            }],
            missions: vec![companion::Mission {
                id: "01M10000000000000000000001".into(),
                project: Some("proj-1".into()),
                title: "Mission One".into(),
                crew: String::new(),
                state: MissionState::Running,
                pinned: false,
                members: vec![Member {
                    handle: "coder".into(),
                    session: "01S_MEMBER".into(),
                    lead: true,
                }],
                asks: vec![],
                shells: vec![],
                linked_chat: None,
                phase: None,
                cwd: Some("/remote/runner".into()),
                checkout: None,
                removed_handles: vec![],
            }],
            sessions,
            sidebar: None,
            terminal_palette: None,
        }
    }

    struct CapabilityTestCaller {
        overview_payload: Value,
        rpc_overview: Overview,
        features: Vec<String>,
        supports_remote_session_launch: bool,
        supports_remote_mission_extensions: bool,
        events: Mutex<Vec<String>>,
        requests: Mutex<Vec<ClientMessage>>,
    }

    impl CapabilityTestCaller {
        fn new(
            overview_payload: Value,
            rpc_overview: Overview,
            features: Vec<&str>,
            supports_remote_session_launch: bool,
            supports_remote_mission_extensions: bool,
        ) -> Self {
            Self {
                overview_payload,
                rpc_overview,
                features: features.into_iter().map(str::to_owned).collect(),
                supports_remote_session_launch,
                supports_remote_mission_extensions,
                events: Mutex::new(Vec::new()),
                requests: Mutex::new(Vec::new()),
            }
        }

        fn events(&self) -> Vec<String> {
            self.events.lock().unwrap().clone()
        }

        fn requests(&self) -> Vec<ClientMessage> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Caller for CapabilityTestCaller {
        async fn call(&self, name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            panic!("unexpected local call {name}");
        }

        async fn remote_overview(&self, _computer: &str) -> Result<Overview, CliError> {
            self.events.lock().unwrap().push("remote_overview".into());
            Ok(self.rpc_overview.clone())
        }

        async fn remote_request(
            &self,
            _computer: &str,
            request: ClientMessage,
        ) -> Result<RemoteResult, RemoteRequestError> {
            self.requests.lock().unwrap().push(request.clone());
            let result = match &request {
                ClientMessage::Overview(_) => {
                    self.events
                        .lock()
                        .unwrap()
                        .push("remote_request:Overview".into());
                    self.overview_payload.clone()
                }
                ClientMessage::Feed(_) => {
                    self.events
                        .lock()
                        .unwrap()
                        .push("remote_request:Feed".into());
                    serde_json::to_value(FeedPage {
                        goal: None,
                        entries: vec![],
                        before: None,
                    })
                    .unwrap()
                }
                ClientMessage::Answer(_) => {
                    self.events
                        .lock()
                        .unwrap()
                        .push("remote_request:Answer".into());
                    Value::Null
                }
                ClientMessage::Action(action) => match action.as_ref() {
                    ActionRequest::Catalog { .. } => {
                        self.events
                            .lock()
                            .unwrap()
                            .push("remote_request:Catalog".into());
                        serde_json::to_value(Catalog {
                            roles: vec![],
                            runtimes: vec![],
                            accounts: vec![],
                            active_account: String::new(),
                            crews: vec![],
                            projects: vec![CatalogProject {
                                id: "proj-1".into(),
                                name: "Runner".into(),
                                path: Some("/remote/runner".into()),
                            }],
                            recent_folders: vec![],
                        })
                        .unwrap()
                    }
                    ActionRequest::Fork { .. } => {
                        self.events
                            .lock()
                            .unwrap()
                            .push("remote_request:Fork".into());
                        json!({
                            "session": "01S_FORKED",
                            "tabId": "tab-forked",
                            "paneId": "pane-forked",
                        })
                    }
                    ActionRequest::LinkMission { .. } => {
                        self.events
                            .lock()
                            .unwrap()
                            .push("remote_request:LinkMission".into());
                        Value::Null
                    }
                    ActionRequest::Rename { .. } => {
                        self.events
                            .lock()
                            .unwrap()
                            .push("remote_request:Rename".into());
                        Value::Null
                    }
                    other => panic!("unexpected action {other:?}"),
                },
                other => panic!("unexpected client message {other:?}"),
            };
            Ok(RemoteResult {
                result,
                features: self.features.clone(),
                supports_remote_session_launch: self.supports_remote_session_launch,
                supports_remote_mission_extensions: self.supports_remote_mission_extensions,
            })
        }
    }

    #[tokio::test]
    async fn malformed_overview_is_rejected_identically_for_session_and_mission_commands() {
        let node = studio_node();
        let malformed = json!({"projects": "not-an-array"});
        let all_features = vec![
            "stop",
            "fork",
            CREATE_TAB_FEATURE,
            "linkMission",
            "feed",
            FEED_INCLUDE_ALL_FEATURE,
            "answer",
            ANSWER_NOTE_FEATURE,
            "rename",
        ];

        for cmd in [
            SessionCommand::Stop {
                session: "01S_CHAT".into(),
            },
            SessionCommand::Fork {
                session: "01S_CHAT".into(),
                title: None,
            },
        ] {
            let caller = CapabilityTestCaller::new(
                malformed.clone(),
                capability_overview(),
                all_features.clone(),
                true,
                true,
            );
            let err = run_remote_session_with_stdin(&caller, &node, &cmd, std::io::empty())
                .await
                .unwrap_err();
            assert_eq!(err.code, 1);
            assert!(
                err.message
                    .starts_with("invalid remote overview from Studio: "),
                "{}",
                err.message
            );
            assert_eq!(caller.events(), vec!["remote_request:Overview"]);
        }

        for cmd in [
            MissionCommand::Link {
                mission: "01M1".into(),
                chat: Some("01S_CHAT".into()),
                no_report: false,
            },
            MissionCommand::Feed {
                mission: Some("01M1".into()),
                watch: false,
                since: None,
                limit: None,
                oldest_first: false,
                types: None,
                from: None,
                all: false,
            },
            MissionCommand::Answer {
                mission: "01M1".into(),
                question_id: "q-1".into(),
                choice: "yes".into(),
                note: None,
                note_file: None,
            },
            MissionCommand::Rename {
                mission: "01M1".into(),
                title: "Renamed".into(),
            },
        ] {
            let caller = CapabilityTestCaller::new(
                malformed.clone(),
                capability_overview(),
                all_features.clone(),
                true,
                true,
            );
            let err = run_remote_mission_with_stdin(&caller, &node, &cmd, false, std::io::empty())
                .await
                .unwrap_err();
            assert_eq!(err.code, 1);
            assert!(
                err.message
                    .starts_with("invalid remote overview from Studio: "),
                "{}",
                err.message
            );
            assert_eq!(caller.events(), vec!["remote_request:Overview"]);
        }
    }

    #[tokio::test]
    async fn local_daemon_capability_flags_and_peer_features_remain_independent() {
        let node = studio_node();
        let overview = capability_overview();
        let overview_val = serde_json::to_value(&overview).unwrap();
        let all_features = vec![
            "fork",
            CREATE_TAB_FEATURE,
            "feed",
            FEED_INCLUDE_ALL_FEATURE,
            "answer",
            ANSWER_NOTE_FEATURE,
        ];

        // 1. Local session-launch disabled while mission extensions enabled:
        //    session fork fails locally with zero writes; mission feed --all and noted answer succeed.
        let fork_blocked = CapabilityTestCaller::new(
            overview_val.clone(),
            overview.clone(),
            all_features.clone(),
            false,
            true,
        );
        let err = run_remote_session_with_stdin(
            &fork_blocked,
            &node,
            &SessionCommand::Fork {
                session: "01S_CHAT".into(),
                title: None,
            },
            std::io::empty(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(
            err.message.contains("local Runner daemon"),
            "{}",
            err.message
        );
        assert_eq!(fork_blocked.events(), vec!["remote_request:Overview"]);

        let feed_allowed = CapabilityTestCaller::new(
            overview_val.clone(),
            overview.clone(),
            all_features.clone(),
            false,
            true,
        );
        run_remote_mission_with_stdin(
            &feed_allowed,
            &node,
            &MissionCommand::Feed {
                mission: Some("01M1".into()),
                watch: false,
                since: None,
                limit: None,
                oldest_first: false,
                types: None,
                from: None,
                all: true,
            },
            false,
            std::io::empty(),
        )
        .await
        .unwrap();
        assert_eq!(
            feed_allowed.events(),
            vec!["remote_request:Overview", "remote_request:Feed"]
        );
        assert!(matches!(
            &feed_allowed.requests()[1],
            ClientMessage::Feed(req) if req.include_all
        ));

        let answer_allowed = CapabilityTestCaller::new(
            overview_val.clone(),
            overview.clone(),
            all_features.clone(),
            false,
            true,
        );
        run_remote_mission_with_stdin(
            &answer_allowed,
            &node,
            &MissionCommand::Answer {
                mission: "01M1".into(),
                question_id: "q-1".into(),
                choice: "yes".into(),
                note: Some("dev only".into()),
                note_file: None,
            },
            false,
            std::io::empty(),
        )
        .await
        .unwrap();
        assert_eq!(
            answer_allowed.events(),
            vec!["remote_request:Overview", "remote_request:Answer"]
        );

        // 2. Local mission extensions disabled while session launch enabled:
        //    mission feed --all and noted answer fail locally with zero writes; session fork succeeds.
        for cmd in [
            MissionCommand::Feed {
                mission: Some("01M1".into()),
                watch: false,
                since: None,
                limit: None,
                oldest_first: false,
                types: None,
                from: None,
                all: true,
            },
            MissionCommand::Answer {
                mission: "01M1".into(),
                question_id: "q-1".into(),
                choice: "yes".into(),
                note: Some("dev only".into()),
                note_file: None,
            },
        ] {
            let caller = CapabilityTestCaller::new(
                overview_val.clone(),
                overview.clone(),
                all_features.clone(),
                true,
                false,
            );
            let err = run_remote_mission_with_stdin(&caller, &node, &cmd, false, std::io::empty())
                .await
                .unwrap_err();
            assert_eq!(err.code, 1);
            assert!(
                err.message.contains("This computer's Runner daemon"),
                "{}",
                err.message
            );
            assert_eq!(caller.events(), vec!["remote_request:Overview"]);
        }

        let fork_allowed = CapabilityTestCaller::new(
            overview_val.clone(),
            overview.clone(),
            all_features.clone(),
            true,
            false,
        );
        run_remote_session_with_stdin(
            &fork_allowed,
            &node,
            &SessionCommand::Fork {
                session: "01S_CHAT".into(),
                title: None,
            },
            std::io::empty(),
        )
        .await
        .unwrap();
        assert_eq!(
            fork_allowed.events(),
            vec!["remote_request:Overview", "remote_request:Fork"]
        );

        // 3. Both local flags enabled, peer missing individual features: fails with peer upgrade hint.
        let peer_no_create_tab = CapabilityTestCaller::new(
            overview_val.clone(),
            overview.clone(),
            vec![
                "fork",
                "feed",
                FEED_INCLUDE_ALL_FEATURE,
                "answer",
                ANSWER_NOTE_FEATURE,
            ],
            true,
            true,
        );
        let err = run_remote_session_with_stdin(
            &peer_no_create_tab,
            &node,
            &SessionCommand::Fork {
                session: "01S_CHAT".into(),
                title: None,
            },
            std::io::empty(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(
            err.message.contains("Studio") && err.message.contains(CREATE_TAB_FEATURE),
            "{}",
            err.message
        );
        assert_eq!(peer_no_create_tab.events(), vec!["remote_request:Overview"]);

        let peer_no_answer_note = CapabilityTestCaller::new(
            overview_val,
            overview,
            vec![
                "fork",
                CREATE_TAB_FEATURE,
                "feed",
                FEED_INCLUDE_ALL_FEATURE,
                "answer",
            ],
            true,
            true,
        );
        let err = run_remote_mission_with_stdin(
            &peer_no_answer_note,
            &node,
            &MissionCommand::Answer {
                mission: "01M1".into(),
                question_id: "q-1".into(),
                choice: "yes".into(),
                note: Some("dev only".into()),
                note_file: None,
            },
            false,
            std::io::empty(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(
            err.message.contains("Studio") && err.message.contains("answer note"),
            "{}",
            err.message
        );
        assert_eq!(
            peer_no_answer_note.events(),
            vec!["remote_request:Overview"]
        );
    }

    #[tokio::test]
    async fn read_and_post_write_refresh_callers_keep_remote_overview_rpc_and_request_counts() {
        let node = studio_node();
        let initial = capability_overview();
        let initial_val = serde_json::to_value(&initial).unwrap();

        // Session list/show and mission list/show stay on `client.remote_overview`.
        let session_reader =
            CapabilityTestCaller::new(initial_val.clone(), initial.clone(), vec![], true, true);
        run_remote_session_with_stdin(
            &session_reader,
            &node,
            &SessionCommand::List {
                live: false,
                kind: None,
                project: None,
                mission: None,
                tab: None,
                search: None,
                archived: false,
            },
            std::io::empty(),
        )
        .await
        .unwrap();
        run_remote_session_with_stdin(
            &session_reader,
            &node,
            &SessionCommand::Show {
                session: Some("01S_CHAT".into()),
            },
            std::io::empty(),
        )
        .await
        .unwrap();
        assert_eq!(
            session_reader.events(),
            vec!["remote_overview", "remote_overview"]
        );

        let mission_reader =
            CapabilityTestCaller::new(initial_val.clone(), initial.clone(), vec![], true, true);
        run_remote_mission(
            &mission_reader,
            &node,
            &MissionCommand::List {
                crew: None,
                linked_here: false,
            },
        )
        .await
        .unwrap();
        run_remote_mission(
            &mission_reader,
            &node,
            &MissionCommand::Show {
                mission: Some("01M1".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            mission_reader.events(),
            vec![
                "remote_overview",
                "remote_request:Catalog",
                "remote_overview",
                "remote_request:Catalog",
                "remote_request:Feed",
            ]
        );

        // Mutations that need preflight capabilities + post-write refresh keep exact 3-call sequence:
        // remote_request(Overview) -> remote_request(Action) -> remote_overview.
        let mut linked_overview = initial.clone();
        linked_overview.missions[0].linked_chat = Some(LinkedChat {
            session_id: "01S_CHAT".into(),
            title: "Chat".into(),
            archived: false,
            reports: true,
        });
        let link_caller = CapabilityTestCaller::new(
            initial_val.clone(),
            linked_overview,
            vec!["linkMission"],
            true,
            true,
        );
        run_remote_mission(
            &link_caller,
            &node,
            &MissionCommand::Link {
                mission: "01M1".into(),
                chat: Some("01S_CHAT".into()),
                no_report: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            link_caller.events(),
            vec![
                "remote_request:Overview",
                "remote_request:LinkMission",
                "remote_overview",
            ]
        );

        let mut renamed_overview = initial;
        renamed_overview.missions[0].title = "Renamed".into();
        let rename_caller =
            CapabilityTestCaller::new(initial_val, renamed_overview, vec!["rename"], true, true);
        run_remote_mission(
            &rename_caller,
            &node,
            &MissionCommand::Rename {
                mission: "01M1".into(),
                title: "Renamed".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            rename_caller.events(),
            vec![
                "remote_request:Overview",
                "remote_request:Rename",
                "remote_overview",
            ]
        );
    }
}
