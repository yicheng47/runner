use super::*;
use crate::model::SessionStatus;
use crate::ops::mission::{start, MissionLinkInput, MissionStart};
use crate::ops::project::ProjectScope;
use crate::session::runtime::SessionActivityState;
use crate::test_support::{insert_session_row, test_core_in, test_session_row};
use runner_core::model::{EventDraft, SignalType};

fn member(lifecycle: Lifecycle) -> Member {
    Member {
        lifecycle,
        ..Member::default()
    }
}

fn running(members: Vec<Member>) -> PhaseInput {
    PhaseInput {
        running: true,
        members,
        pending_asks: 0,
        spawning: false,
        delivering: false,
    }
}

#[test]
fn the_first_state_that_applies_wins() {
    use MissionPhase::*;
    let idle = Member {
        idle: true,
        ..member(Lifecycle::Running)
    };
    let working = member(Lifecycle::Running);
    let waiting = Member {
        needs_you: true,
        ..idle
    };
    let failed = Member {
        failed: true,
        ..idle
    };
    let crashed = member(Lifecycle::Error);
    let stopped = member(Lifecycle::Stopped);
    let interrupted = Member {
        interrupted: true,
        ..idle
    };
    let settled = Some(SETTLE_WINDOW);
    let cases = [
        (running(vec![waiting, interrupted]), settled, NeedsYou),
        (running(vec![failed, interrupted]), settled, Failed),
        (running(vec![interrupted, working]), settled, Interrupted),
        (running(vec![interrupted, idle]), settled, Interrupted),
        (
            running(vec![
                Member {
                    lifecycle: Lifecycle::Stopped,
                    ..interrupted
                },
                idle,
            ]),
            settled,
            Settled,
        ),
        (
            PhaseInput {
                running: false,
                ..running(vec![interrupted])
            },
            settled,
            Ended,
        ),
        (running(vec![waiting, crashed, working]), settled, NeedsYou),
        (
            PhaseInput {
                pending_asks: 1,
                ..running(vec![failed])
            },
            settled,
            NeedsYou,
        ),
        (running(vec![crashed, working]), settled, Failed),
        (running(vec![crashed, idle]), settled, Failed),
        (running(vec![failed, working]), settled, Failed),
        (running(vec![working, idle]), settled, Working),
        (running(vec![member(Lifecycle::Starting)]), settled, Working),
        (
            PhaseInput {
                spawning: true,
                ..running(vec![])
            },
            settled,
            Working,
        ),
        (
            PhaseInput {
                delivering: true,
                ..running(vec![idle, idle])
            },
            settled,
            Working,
        ),
        (
            PhaseInput {
                delivering: true,
                ..running(vec![stopped, stopped])
            },
            settled,
            Ended,
        ),
        (
            PhaseInput {
                delivering: true,
                pending_asks: 1,
                ..running(vec![idle])
            },
            settled,
            NeedsYou,
        ),
        (
            PhaseInput {
                delivering: true,
                ..running(vec![waiting, idle])
            },
            settled,
            NeedsYou,
        ),
        (
            PhaseInput {
                delivering: true,
                ..running(vec![crashed, idle])
            },
            settled,
            Failed,
        ),
        (
            PhaseInput {
                delivering: true,
                ..running(vec![failed, idle])
            },
            settled,
            Failed,
        ),
        (
            PhaseInput {
                delivering: true,
                ..running(vec![interrupted, idle])
            },
            settled,
            Interrupted,
        ),
        (
            running(vec![idle, idle]),
            Some(SETTLE_WINDOW - Duration::from_millis(1)),
            Working,
        ),
        (running(vec![idle, stopped]), settled, Settled),
        (running(vec![]), settled, Settled),
        (running(vec![stopped, stopped]), settled, Ended),
        (running(vec![crashed]), settled, Ended),
        (running(vec![crashed, stopped]), settled, Ended),
        (
            PhaseInput {
                running: false,
                ..running(vec![waiting])
            },
            settled,
            Ended,
        ),
    ];
    for (input, idle_for, phase) in cases {
        assert_eq!(derive(&input, idle_for), phase, "{input:?}");
    }
    assert!(quiet(&running(vec![idle])));
    assert!(!quiet(&running(vec![working])));
    assert!(!quiet(&running(vec![stopped])));
    assert!(
        !quiet(&running(vec![interrupted, idle])),
        "an interrupted mission cannot settle"
    );
}

#[test]
fn unavailable_activity_is_no_evidence_that_a_member_is_idle() {
    use runner_core::protocol::status::AgentObservation;
    let status = |activity| AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: AgentObservation {
            activity,
            ..Default::default()
        },
        ..Default::default()
    };
    let unknown = running(vec![Member::from(&status(Activity::Unavailable))]);
    assert!(!quiet(&unknown));
    assert_eq!(derive(&unknown, Some(Duration::MAX)), MissionPhase::Working);
    for activity in [Activity::Idle, Activity::Ready] {
        assert!(quiet(&running(vec![Member::from(&status(activity))])));
    }
    assert!(!quiet(&running(vec![Member::from(&status(
        Activity::Working
    ))])));
}

#[test]
fn a_report_is_a_one_line_pointer() {
    let mission = Mission {
        id: "01M6DD9".into(),
        crew_id: None,
        project_id: None,
        title: "1025 — Remote\\nchat  switch".replace("\\n", "\n"),
        status: MissionStatus::Running,
        goal_override: None,
        cwd: None,
        started_at: chrono::Utc::now(),
        stopped_at: None,
        pinned_at: None,
        archived_at: None,
        linked_chat: None,
    };
    assert_eq!(
            line(&mission, MissionPhase::NeedsYou, ReportKind::State).unwrap(),
            "[runner] Mission 01M6DD9 \"1025 — Remote chat switch\" needs you. Read it with runner mission show 01M6DD9."
        );
    assert!(line(&mission, MissionPhase::Settled, ReportKind::State)
        .unwrap()
        .contains("\" settled. Read it"));
    assert!(line(&mission, MissionPhase::Failed, ReportKind::State)
        .unwrap()
        .contains("\" failed. Read it"));
    assert_eq!(
        line(&mission, MissionPhase::Working, ReportKind::State),
        None
    );
    assert_eq!(line(&mission, MissionPhase::Ended, ReportKind::State), None);
    assert!(line(&mission, MissionPhase::Ended, ReportKind::Crashed)
        .unwrap()
        .contains("\" failed. Read it"));
    assert_eq!(
            line(&mission, MissionPhase::Interrupted, ReportKind::State).unwrap(),
            "[runner] Mission 01M6DD9 \"1025 — Remote chat switch\" was interrupted by a Runner restart. Read it with runner mission show 01M6DD9."
        );
    assert!(
        line(&mission, MissionPhase::Interrupted, ReportKind::Linked)
            .unwrap()
            .contains("linked to this chat; it was interrupted by a Runner restart. Read it")
    );
    assert_eq!(
            line(&mission, MissionPhase::Working, ReportKind::Linked).unwrap(),
            "[runner] Mission 01M6DD9 \"1025 — Remote chat switch\" is now linked to this chat; it is working. Read it with runner mission show 01M6DD9."
        );
}

struct Fixture {
    _dir: tempfile::TempDir,
    core: AppCore,
    crew: String,
    now: Instant,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let core = test_core_in(dir.path().to_path_buf());
        let conn = core.db.get().unwrap();
        for chat in ["chat", "other"] {
            let mut row = test_session_row(chat, SessionStatus::Running);
            row.agent_runtime = Some("codex".into());
            insert_session_row(&conn, &row).unwrap();
        }
        let crew = crate::ops::crew::create(
            &conn,
            crate::ops::crew::CreateCrewInput {
                name: "Crew".into(),
                ..Default::default()
            },
        )
        .unwrap()
        .id;
        crate::test_support::insert_test_role(&conn, "role", "worker", "codex", "codex");
        crate::test_support::insert_test_slot(&conn, "slot", &crew, "role", "worker", 0, false);
        drop(conn);
        Self {
            _dir: dir,
            core,
            crew,
            now: Instant::now(),
        }
    }

    /// A mission started from `chat` with one running, idle member.
    fn mission(&self, chat: Option<&str>, no_report: bool) -> Mission {
        let mission = self.mission_without_status(chat, no_report);
        self.activity(&mission, SessionActivityState::Idle);
        mission
    }

    /// The same, before the member reports any activity.
    fn mission_without_status(&self, chat: Option<&str>, no_report: bool) -> Mission {
        let mission = start(
            &mut self.core.db.get().unwrap(),
            &self.core.app_data_dir,
            MissionStart {
                crew_id: Some(self.crew.clone()),
                scope: ProjectScope::Root,
                title: "Reported".into(),
                goal_override: None,
                cwd: Some("/tmp".into()),
                worktree: None,
                started_by_session_id: chat.map(str::to_owned),
                no_report,
            },
        )
        .unwrap()
        .mission;
        let mut member =
            test_session_row(&format!("{}-member", mission.id), SessionStatus::Running);
        member.agent_runtime = Some("codex".into());
        member.mission_id = Some(mission.id.clone());
        member.role_id = Some("role".into());
        member.slot_id = Some("slot".into());
        insert_session_row(&self.core.db.get().unwrap(), &member).unwrap();
        mission
    }

    fn activity(&self, mission: &Mission, state: SessionActivityState) {
        self.core
            .sessions
            .test_running_activity(&format!("{}-member", mission.id), state);
    }

    fn crash(&self, mission: &Mission) {
        self.core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET status = 'crashed' WHERE mission_id = ?1",
                [&mission.id],
            )
            .unwrap();
    }

    /// Re-read the states `seconds` after the fixture's start.
    fn at(&self, seconds: u64) {
        let now = self.now + Duration::from_secs(seconds);
        self.core.reports.refresh_now();
        crate::session::clock::at(now, 0, || {
            self.core.reports.tick(&self.core, now, None);
        });
    }

    /// Advance the service `ms` after the fixture's start without asking for a refresh.
    fn tick_ms(&self, ms: u64) -> Option<Instant> {
        let now = self.now + Duration::from_millis(ms);
        crate::session::clock::at(now, 0, || self.core.reports.tick(&self.core, now, None))
    }

    fn ask(&self, mission: &Mission) {
        let log = runner_core::EventLog::open(&runner_core::event_log::mission_dir(
            &self.core.app_data_dir,
            Some(&self.crew),
            &mission.id,
        ))
        .unwrap();
        log.append(EventDraft::signal(
            Some(&self.crew),
            &mission.id,
            "worker",
            runner_core::SignalKind::Ask,
            serde_json::json!({"prompt": "Ship?"}),
        ))
        .unwrap();
    }

    fn link(&self, mission: &Mission, chat: &str, caller: Option<&str>) {
        crate::ops::mission::link::mission_link(
            &self.core,
            MissionLinkInput {
                mission_id: mission.id.clone(),
                session_id: chat.into(),
                no_report: false,
                caller_session_id: caller.map(str::to_owned),
            },
        )
        .unwrap();
    }

    fn pending(&self, chat: &str) -> Vec<(String, ReportKind)> {
        self.core.reports.pending(chat)
    }

    fn log(&self, mission: &Mission) -> runner_core::EventLog {
        runner_core::EventLog::open(&runner_core::event_log::mission_dir(
            &self.core.app_data_dir,
            Some(&self.crew),
            &mission.id,
        ))
        .unwrap()
    }

    /// The member reports a turn starting or ending, as its forwarder would.
    fn status(&self, mission: &Mission, state: &str, source: &str) {
        self.status_with(
            mission,
            serde_json::json!({"state": state, "source": source}),
        );
    }

    /// The member waits for an approval, which its forwarder publishes as busy.
    fn waits_for_approval(&self, mission: &Mission) {
        self.status_with(
            mission,
            serde_json::json!({"state": "busy", "source": "hook", "status": {
                "lifecycle": "running",
                "observation": {"activity": "idle", "source": "hook", "outcome": null,
                    "interactions": [{"id": "w", "reason": "approval", "owners": [], "since": 0}]},
                "exit_code": null, "error_since": null, "unread_since": null,
            }}),
        );
    }

    fn status_with(&self, mission: &Mission, payload: serde_json::Value) {
        self.status_from(mission, "worker", payload);
    }

    fn status_from(&self, mission: &Mission, handle: &str, payload: serde_json::Value) {
        self.log(mission)
            .append(EventDraft::signal(
                Some(&self.crew),
                &mission.id,
                handle,
                SignalType::new("session_status"),
                payload,
            ))
            .unwrap();
        if let Some(router) = self.core.routers.get(&mission.id) {
            let (entries, _) = self.log(mission).read_from_lossy(0).unwrap();
            let last = entries.last().unwrap();
            router.handle_event(&last.event, last.next_offset);
        }
    }

    fn marks(&self, mission: &Mission) -> usize {
        let (entries, _) = self.log(mission).read_from_lossy(0).unwrap();
        entries
            .iter()
            .filter(|entry| {
                entry.event.signal_type.as_ref().map(SignalType::as_str)
                    == Some(runner_core::SignalKind::SessionInterrupted.as_str())
            })
            .count()
    }

    /// runnerd stops: every running member is stamped for launch resume and killed.
    fn quit(&self) {
        self.core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET status = 'stopped', resume_on_launch = 1,
                            stopped_at = ?1
                      WHERE mission_id IS NOT NULL AND status = 'running'",
                [chrono::Utc::now().to_rfc3339()],
            )
            .unwrap();
    }

    /// The next runnerd boots: it marks interrupted members, mounts the routers and
    /// starts reporting, before launch resume brings the members back.
    fn boot(&self, missions: &[&Mission]) {
        *self.core.reports.tracking.lock().unwrap() = Tracking::default();
        *self.core.reports.delivery.lock().unwrap() = Delivery::default();
        let restarts = crate::ops::mission::interrupt::mark_on_boot(&self.core).unwrap();
        self.core.reports.restarted(restarts);
        for mission in missions {
            self.core.routers.unregister(&mission.id);
            self.core.buses.unmount(&mission.id);
            crate::daemon::block_on(crate::ops::mission::ensure_mission_router_mounted(
                &self.core,
                &mission.id,
            ))
            .unwrap();
        }
    }

    /// A fixture whose crew has a second slot, `helper`.
    fn two_members() -> Self {
        let f = Self::new();
        crate::test_support::insert_test_slot(
            &f.core.db.get().unwrap(),
            "slot-2",
            &f.crew,
            "role",
            "helper",
            1,
            false,
        );
        f
    }

    /// The mission's `helper` member, running and idle.
    fn helper(&self, mission: &Mission) -> String {
        let helper = format!("{}-helper", mission.id);
        let mut row = test_session_row(&helper, SessionStatus::Running);
        row.agent_runtime = Some("codex".into());
        row.mission_id = Some(mission.id.clone());
        row.role_id = Some("role".into());
        row.slot_id = Some("slot-2".into());
        insert_session_row(&self.core.db.get().unwrap(), &row).unwrap();
        self.idle(&helper);
        helper
    }

    fn idle(&self, session: &str) {
        self.core
            .sessions
            .test_running_activity(session, SessionActivityState::Idle);
    }

    /// Launch resume brings one member back; it is Resuming until its agent is up.
    fn resume_one(&self, session: &str) {
        self.core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET status = 'running', resume_on_launch = 0,
                            stopped_at = NULL
                      WHERE id = ?1",
                [session],
            )
            .unwrap();
        self.core.sessions.test_resuming(session);
    }

    fn resume(&self, missions: &[&Mission]) {
        self.core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET status = 'running', resume_on_launch = 0,
                            stopped_at = NULL
                      WHERE mission_id IS NOT NULL",
                [],
            )
            .unwrap();
        for mission in missions {
            self.activity(mission, SessionActivityState::Idle);
        }
    }
}

#[test]
fn a_restart_mid_turn_reports_interrupted_once_and_never_settles() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.status(&mission, "busy", "hook");
    f.quit();
    f.boot(&[&mission]);
    assert_eq!(f.marks(&mission), 1);
    f.at(0);
    assert_eq!(f.core.reports.phase(&mission.id), Some(MissionPhase::Ended));
    assert!(f.pending("chat").is_empty());

    f.resume(&[&mission]);
    f.at(1);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Interrupted)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
    f.at(40);
    f.at(120);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Interrupted)
    );
    assert_eq!(f.pending("chat").len(), 1, "no Settled report");
    let summary = crate::daemon::block_on(crate::ops::mission::mission_list_summary_impl(
        &f.core, None,
    ))
    .unwrap();
    assert!(summary[0].session_statuses[0].1.interrupted_since.is_some());
    let shown = crate::ops::mission::feed::mission_status(&f.core, &mission.id).unwrap();
    assert_eq!(shown.phase, Some(MissionPhase::Interrupted));
    assert!(shown.interrupted_at.is_some());
    assert_eq!(
        shown.latest_session_status_by_handle["worker"].state,
        "interrupted"
    );

    f.quit();
    f.boot(&[&mission]);
    assert_eq!(f.marks(&mission), 1, "a second restart adds no second mark");
    f.at(200);
    f.resume(&[&mission]);
    f.at(201);
    f.at(300);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Interrupted)
    );
    assert!(f.pending("chat").is_empty(), "nor a second report");

    f.status(&mission, "busy", "input-submit");
    f.at(301);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.status(&mission, "idle", "hook");
    f.at(302);
    f.at(340);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
}

#[test]
fn another_members_turn_during_a_staggered_resume_does_not_report_an_old_interruption_again() {
    let f = Fixture::two_members();
    let mission = f.mission(Some("chat"), false);
    let helper = f.helper(&mission);
    f.status(&mission, "busy", "hook");
    f.status_from(
        &mission,
        "helper",
        serde_json::json!({"state": "idle", "source": "hook"}),
    );
    f.quit();
    f.boot(&[&mission]);
    f.resume(&[&mission]);
    f.at(0);
    assert_eq!(f.pending("chat").len(), 1);

    f.quit();
    f.boot(&[&mission]);
    assert_eq!(f.marks(&mission), 1);
    f.at(100);
    f.resume_one(&helper);
    f.idle(&helper);
    f.status_from(
        &mission,
        "helper",
        serde_json::json!({"state": "busy", "source": "input-submit"}),
    );
    f.core
        .sessions
        .test_running_activity(&helper, SessionActivityState::Busy);
    f.at(101);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    let worker = format!("{}-member", mission.id);
    f.resume_one(&worker);
    f.idle(&worker);
    f.at(102);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Interrupted)
    );
    assert!(
        f.pending("chat").is_empty(),
        "the worker never ran a turn, so its interruption is old news"
    );
}

#[test]
fn a_settled_mission_stays_settled_while_its_members_resume_one_at_a_time() {
    let f = Fixture::two_members();
    let mission = f.mission(Some("chat"), false);
    let helper = f.helper(&mission);
    let worker = format!("{}-member", mission.id);
    f.status(&mission, "idle", "hook");
    f.status_from(
        &mission,
        "helper",
        serde_json::json!({"state": "idle", "source": "hook"}),
    );
    f.core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE sessions SET status = 'stopped', resume_on_launch = 1, stopped_at = ?1
                  WHERE mission_id = ?2",
            [
                (chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc3339(),
                mission.id.clone(),
            ],
        )
        .unwrap();
    f.boot(&[&mission]);
    f.at(0);
    f.resume_one(&worker);
    f.idle(&worker);
    f.at(1);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    f.resume_one(&helper);
    f.at(2);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working),
        "a member still resuming keeps it Working"
    );
    f.idle(&helper);
    f.at(3);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    f.at(60);
    f.at(120);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert!(f.pending("chat").is_empty(), "nobody ran a turn");
}

#[test]
fn a_baseline_that_already_sees_the_interruption_still_reports_it() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.status(&mission, "busy", "hook");
    f.quit();
    f.boot(&[&mission]);
    f.resume(&[&mission]);
    f.at(0);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Interrupted)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
}

#[test]
fn a_restart_of_an_idle_or_settled_mission_marks_and_reports_nothing() {
    let f = Fixture::new();
    let settled = f.mission(Some("chat"), false);
    let idle = f.mission(Some("other"), false);
    f.status(&settled, "idle", "hook");
    f.status(&idle, "busy", "hook");
    f.status(&idle, "idle", "hook");
    let stop = |mission: &Mission, after: i64| {
        f.core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET status = 'stopped', resume_on_launch = 1, stopped_at = ?1
                      WHERE mission_id = ?2",
                [
                    (chrono::Utc::now() + chrono::Duration::seconds(after)).to_rfc3339(),
                    mission.id.clone(),
                ],
            )
            .unwrap();
    };
    stop(&settled, 60);
    stop(&idle, 0);
    f.boot(&[&settled, &idle]);
    assert_eq!(f.marks(&settled) + f.marks(&idle), 0);
    f.at(0);
    f.resume(&[&settled, &idle]);
    f.at(1);
    assert_eq!(
        f.core.reports.phase(&settled.id),
        Some(MissionPhase::Settled),
        "a mission settled before the restart is Settled again once its members resume"
    );
    assert_eq!(f.core.reports.phase(&idle.id), Some(MissionPhase::Working));
    f.at(40);
    for mission in [&settled, &idle] {
        assert_eq!(
            f.core.reports.phase(&mission.id),
            Some(MissionPhase::Settled)
        );
    }
    assert!(
        f.pending("chat").is_empty(),
        "a mission settled before the restart stays quiet"
    );
    assert_eq!(
        f.pending("other").len(),
        1,
        "one that had not settled yet settles as before"
    );
}

#[test]
fn a_member_waiting_for_input_is_not_interrupted_and_its_wait_is_no_new_turn() {
    let f = Fixture::new();
    let waiting = f.mission(Some("chat"), false);
    f.waits_for_approval(&waiting);
    f.quit();
    f.boot(&[&waiting]);
    assert_eq!(f.marks(&waiting), 0, "waiting on input is not a lost turn");

    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.status(&mission, "busy", "hook");
    f.quit();
    f.boot(&[&mission]);
    f.resume(&[&mission]);
    f.waits_for_approval(&mission);
    let (entries, _) = f.log(&mission).read_from_lossy(0).unwrap();
    assert!(
        crate::router::Interruptions::from_entries(&entries)
            .get("worker")
            .is_some(),
        "a wait after resume does not clear the mark"
    );
}

#[test]
fn a_new_turn_after_the_restart_of_a_settled_mission_still_reports_settled() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.status(&mission, "idle", "hook");
    f.core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE sessions SET status = 'stopped', resume_on_launch = 1, stopped_at = ?1
                  WHERE mission_id = ?2",
            [
                (chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc3339(),
                mission.id.clone(),
            ],
        )
        .unwrap();
    f.boot(&[&mission]);
    f.at(0);
    f.resume(&[&mission]);
    f.at(1);
    f.status(&mission, "busy", "input-submit");
    f.activity(&mission, SessionActivityState::Busy);
    f.at(5);
    f.status(&mission, "idle", "hook");
    f.activity(&mission, SessionActivityState::Idle);
    f.at(6);
    f.at(40);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(
        f.pending("chat"),
        [(mission.id.clone(), ReportKind::State)],
        "the new turn's completion is news"
    );
}

#[test]
fn stopping_the_mission_clears_its_marks_but_a_failed_stop_keeps_them() {
    let interrupted_fixture = || {
        let f = Fixture::new();
        let mission = f.mission(Some("chat"), false);
        f.status(&mission, "busy", "hook");
        f.quit();
        f.boot(&[&mission]);
        f.resume(&[&mission]);
        (f, mission)
    };
    let interrupted = |f: &Fixture, mission: &Mission| {
        let (entries, _) = f.log(mission).read_from_lossy(0).unwrap();
        crate::router::Interruptions::from_entries(&entries)
            .get("worker")
            .is_some()
    };

    let (f, mission) = interrupted_fixture();
    let member = format!("{}-member", mission.id);
    f.core.sessions.test_attach_live(&member, &mission.id);
    assert!(crate::ops::session::session_kill(&f.core, &member).is_err());
    assert!(
        crate::daemon::block_on(crate::ops::mission::mission_stop_impl(
            &f.core,
            mission.id.clone()
        ))
        .is_err()
    );
    assert!(
        interrupted(&f, &mission),
        "a member a stop failed to end keeps its mark"
    );

    let (f, mission) = interrupted_fixture();
    crate::daemon::block_on(crate::ops::mission::mission_stop_impl(
        &f.core,
        mission.id.clone(),
    ))
    .unwrap();
    assert!(
        !interrupted(&f, &mission),
        "Stop all clears it, so Resume all does not bring it back"
    );
}

#[test]
fn stopping_an_interrupted_member_clears_its_mark() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.status(&mission, "busy", "hook");
    f.quit();
    f.boot(&[&mission]);
    f.resume(&[&mission]);
    f.status(&mission, "busy", "spawn");
    f.at(0);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Interrupted),
        "starting a process is not a turn"
    );
    crate::ops::session::session_kill(&f.core, &format!("{}-member", mission.id)).unwrap();
    let (entries, _) = f.log(&mission).read_from_lossy(0).unwrap();
    assert!(crate::router::Interruptions::from_entries(&entries)
        .get("worker")
        .is_none());
}

#[test]
fn working_again_drops_a_queued_settlement_even_before_the_chat_can_receive_it() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.at(0);
    f.at(31);
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
    f.activity(&mission, SessionActivityState::Busy);
    f.at(32);
    assert!(f.pending("chat").is_empty());
}

#[test]
fn dismissed_questions_drop_linked_reports_and_reopen_restores_attention() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.activity(&mission, SessionActivityState::Busy);
    f.at(0);
    f.ask(&mission);
    f.at(1);
    let snapshot = || crate::ops::mission::feed::mission_status(&f.core, &mission.id).unwrap();
    let id = snapshot().pending_asks[0].question_id.clone();
    for (time, kind, dismissed) in [
        (2, "dismiss_question", true),
        (3, "reopen_question", false),
        (4, "dismiss_question", true),
    ] {
        assert_eq!(f.pending("chat").len(), usize::from(dismissed));
        crate::daemon::block_on(crate::ops::mission::mission_signal_impl(
            &f.core,
            runner_core::protocol::PostSignalInput {
                mission_id: mission.id.clone(),
                from: None,
                signal_type: kind.into(),
                payload: serde_json::json!({"question_id":id}),
            },
        ))
        .unwrap();
        let status = snapshot();
        if dismissed {
            assert_eq!(status.phase, Some(MissionPhase::Working));
            let source = LineSource {
                core: &f.core,
                phases: HashMap::from([(mission.id.clone(), MissionPhase::NeedsYou)]),
            };
            assert_eq!(
                source.line("chat", &mission.id, ReportKind::State),
                Line::Drop(DropReason::StateChanged(MissionPhase::Working))
            );
            assert!(matches!(
                source.line("chat", &mission.id, ReportKind::Linked),
                Line::Send(line) if line.contains("is working")
            ));
        } else {
            assert_eq!(status.phase, Some(MissionPhase::NeedsYou));
        }
        f.at(time);
        assert_eq!(status.pending_ask_count, usize::from(!dismissed));
        assert_eq!(status.dismissed_asks.len(), usize::from(dismissed));
        let list = if dismissed {
            &status.dismissed_asks
        } else {
            &status.pending_asks
        };
        assert_eq!(list[0].question_id, id);
        assert_eq!(
            f.core.reports.phase(&mission.id),
            Some(if dismissed {
                MissionPhase::Working
            } else {
                MissionPhase::NeedsYou
            })
        );
        assert_eq!(f.pending("chat").len(), usize::from(!dismissed));
    }
}

#[test]
fn a_transition_queues_one_report_and_a_later_one_replaces_it() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);

    f.at(0);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(f.pending("chat").is_empty());

    f.at(31);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
    f.at(32);
    assert_eq!(f.pending("chat").len(), 1, "a state reports once");

    f.ask(&mission);
    f.at(33);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::NeedsYou)
    );
    assert_eq!(
        f.pending("chat"),
        [(mission.id.clone(), ReportKind::State)],
        "the newer state replaces the report still waiting"
    );
    let summary = crate::daemon::block_on(crate::ops::mission::mission_list_summary_impl(
        &f.core, None,
    ))
    .unwrap();
    assert_eq!(summary[0].phase, Some(MissionPhase::NeedsYou));
}

#[test]
fn background_work_holds_the_settle_until_the_woken_turn_ends() {
    use crate::session::state::agent::AgentEvent;
    let waiting = Member {
        idle: true,
        background: true,
        ..member(Lifecycle::Running)
    };
    assert!(!quiet(&running(vec![waiting])));
    assert_eq!(
        derive(&running(vec![waiting]), Some(Duration::MAX)),
        MissionPhase::Working
    );

    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let turn = |events| {
        f.core.sessions.test_agent_event(
            &format!("{}-member", mission.id),
            AgentEvent::Batch {
                runtime: Runtime::ClaudeCode,
                events,
            },
        )
    };
    let stop = |pending| {
        vec![
            AgentEvent::TurnEnded {
                outcome: runner_core::protocol::status::TurnOutcome::Completed,
            },
            AgentEvent::BackgroundWork { pending },
        ]
    };
    f.at(0);
    turn(vec![AgentEvent::TurnStarted]);
    f.at(1);
    turn(stop(true));
    f.at(2);
    for at in [40, 80] {
        f.at(at);
        assert_eq!(
            f.core.reports.phase(&mission.id),
            Some(MissionPhase::Working)
        );
    }
    assert!(f.pending("chat").is_empty());

    turn(vec![AgentEvent::TurnStarted]);
    f.at(90);
    turn(stop(false));
    f.at(95);
    f.at(99);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(f.pending("chat").is_empty());
    f.at(100);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
}

#[test]
fn a_lone_member_crashing_reports_failed_once_and_ends_the_mission() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.at(0);
    f.at(31);
    f.core.reports.unlinked(&mission.id);

    f.crash(&mission);
    f.at(32);
    assert_eq!(f.core.reports.phase(&mission.id), Some(MissionPhase::Ended));
    assert_eq!(
        f.pending("chat"),
        [(mission.id.clone(), ReportKind::Crashed)],
        "a crash is reported even when it leaves no member running"
    );
    f.at(33);
    f.at(64);
    assert_eq!(f.pending("chat").len(), 1, "one report per crash");
}

#[test]
fn the_first_reading_after_a_daemon_starts_is_silent() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.ask(&mission);
    f.at(0);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::NeedsYou)
    );
    assert!(f.pending("chat").is_empty());
}

#[test]
fn a_member_without_idle_evidence_restarts_the_settle_clock() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.at(0);
    f.activity(&mission, SessionActivityState::Busy);
    f.at(20);
    f.activity(&mission, SessionActivityState::Idle);
    f.at(25);
    f.at(29);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(f.pending("chat").is_empty());
    f.at(30);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.pending("chat").len(), 1);

    let unknown = Fixture::new();
    let quiet = unknown.mission_without_status(Some("chat"), false);
    unknown.at(0);
    unknown.at(120);
    assert_eq!(
        unknown.core.reports.phase(&quiet.id),
        Some(MissionPhase::Working),
        "a running member with no activity evidence never settles"
    );
}

#[test]
fn an_overdue_settle_waits_for_the_throttle_instead_of_spinning() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.at(0);
    f.core.reports.refresh_now();
    f.tick_ms(4_900);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );

    let deadline = f.tick_ms(5_000).unwrap();
    assert_eq!(deadline, f.now + Duration::from_millis(5_150));
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert_eq!(
        f.tick_ms(5_100),
        Some(deadline),
        "the deadline holds until it can act"
    );
    f.tick_ms(5_150);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
}

#[test]
fn a_mission_that_cannot_be_read_keeps_its_state_without_settling() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.at(0);
    let roster =
        runner_core::event_log::mission_dir(&f.core.app_data_dir, Some(&f.crew), &mission.id)
            .join("roster.json");
    std::fs::write(roster, r#"{"slots": 5}"#).unwrap();

    f.at(31);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(f.pending("chat").is_empty());
    let now = f.now + Duration::from_secs(31);
    assert!(
        f.tick_ms(31_000).is_none_or(|deadline| deadline > now),
        "no deadline the thread cannot act on"
    );
}

#[test]
fn a_failed_refresh_backs_off() {
    let start = Instant::now();
    let tracking = Tracking {
        refresh_due: true,
        last_refresh: Some(start),
        backoff_until: Some(start + REFRESH_BACKOFF),
        ..Tracking::default()
    };
    assert_eq!(
        tracking.refresh_deadline(start + Duration::from_secs(1)),
        Some(start + REFRESH_BACKOFF)
    );
    let idle = Tracking {
        missions: HashMap::from([(
            "m".to_owned(),
            Tracked {
                phase: MissionPhase::Working,
                quiet_since: Some(start),
                crashed: Default::default(),
                delivery_seq: 0,
                post_delivery: false,
            },
        )]),
        last_refresh: Some(start + SETTLE_WINDOW - Duration::from_millis(100)),
        ..Tracking::default()
    };
    assert_eq!(
        idle.refresh_deadline(start + SETTLE_WINDOW),
        Some(start + SETTLE_WINDOW + Duration::from_millis(150))
    );
}

#[test]
fn no_report_and_unlinked_missions_queue_nothing() {
    let f = Fixture::new();
    let quiet = f.mission(Some("chat"), true);
    let unlinked = f.mission(None, false);
    f.at(0);
    f.at(31);
    assert_eq!(f.core.reports.phase(&quiet.id), Some(MissionPhase::Settled));
    assert_eq!(
        f.core.reports.phase(&unlinked.id),
        Some(MissionPhase::Settled)
    );
    assert!(f.pending("chat").is_empty());
}

#[test]
fn linking_by_hand_reports_once_unless_the_chat_linked_it_itself() {
    let f = Fixture::new();
    let mission = f.mission(None, false);
    f.at(0);

    f.link(&mission, "chat", Some("chat"));
    assert!(
        f.pending("chat").is_empty(),
        "the chat's own agent ran the command"
    );

    f.link(&mission, "other", None);
    assert_eq!(
        f.pending("other"),
        [(mission.id.clone(), ReportKind::Linked)]
    );
    f.link(&mission, "other", None);
    assert_eq!(
        f.pending("other").len(),
        1,
        "relinking the same chat adds nothing"
    );

    f.link(&mission, "chat", Some("other"));
    assert!(
        f.pending("other").is_empty(),
        "moving the link drops the old chat's report"
    );
    assert_eq!(
        f.pending("chat"),
        [(mission.id.clone(), ReportKind::Linked)]
    );

    crate::ops::mission::link::mission_unlink(&f.core, &mission.id).unwrap();
    assert!(
        f.pending("chat").is_empty(),
        "unlinking drops a waiting report"
    );
}

#[test]
fn an_archived_chat_receives_nothing() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    f.at(0);
    f.at(31);
    assert_eq!(f.pending("chat").len(), 1);

    let conn = f.core.db.get().unwrap();
    conn.execute(
        "UPDATE sessions SET status = 'stopped' WHERE id = 'chat'",
        [],
    )
    .unwrap();
    repo::session::archive(&conn, "chat", chrono::Utc::now()).unwrap();
    drop(conn);
    f.at(32);
    assert!(f.pending("chat").is_empty());
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
}

#[test]
fn line_source_reports_drop_reasons() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let source = |phase: MissionPhase| LineSource {
        core: &f.core,
        phases: HashMap::from([(mission.id.clone(), phase)]),
    };

    assert_eq!(
        source(MissionPhase::Working).line("chat", &mission.id, ReportKind::State),
        Line::Drop(DropReason::StateChanged(MissionPhase::Working))
    );
    assert_eq!(
        source(MissionPhase::Settled).line("other-chat", &mission.id, ReportKind::State),
        Line::Drop(DropReason::Unlinked)
    );
    assert_eq!(
        source(MissionPhase::Settled).line("chat", "missing-mission", ReportKind::State),
        Line::Drop(DropReason::MissionMissing)
    );

    let conn = f.core.db.get().unwrap();
    repo::mission::complete_and_archive_if_running(&conn, &mission.id, chrono::Utc::now()).unwrap();
    drop(conn);
    assert_eq!(
        source(MissionPhase::Settled).line("chat", &mission.id, ReportKind::State),
        Line::Drop(DropReason::MissionArchived)
    );
}

#[derive(Default)]
struct ControlledInjectorState {
    readiness: HashMap<String, crate::router::DeliveryReadiness>,
    reserved: HashMap<String, u64>,
    input: HashMap<String, String>,
    sticky: bool,
    fail_write: bool,
    fail_resubmit: bool,
    clock: Option<Instant>,
    on_write: Option<Box<dyn FnOnce() + Send>>,
    on_resubmit: Option<Box<dyn FnOnce() + Send>>,
}

#[derive(Default)]
struct ControlledInjector(Mutex<ControlledInjectorState>);

impl crate::router::StdinInjector for ControlledInjector {
    fn delivery_readiness(&self, session_id: &str) -> crate::router::DeliveryReadiness {
        let state = self.0.lock().unwrap();
        if state.reserved.contains_key(session_id) {
            return crate::router::DeliveryReadiness::InFlight;
        }
        state
            .readiness
            .get(session_id)
            .copied()
            .unwrap_or(crate::router::DeliveryReadiness::Ready { idle: true })
    }

    fn reserve_delivery(
        &self,
        session_id: &str,
    ) -> crate::error::Result<crate::router::DeliveryReservation> {
        if matches!(
            self.delivery_readiness(session_id),
            crate::router::DeliveryReadiness::Ready { .. }
                | crate::router::DeliveryReadiness::Working
        ) {
            self.0.lock().unwrap().reserved.insert(session_id.into(), 1);
            Ok(crate::router::DeliveryReservation::Ready(1))
        } else {
            Ok(crate::router::DeliveryReservation::Unavailable)
        }
    }

    fn draft_action(
        &self,
        _: &str,
        _: crate::router::DeliveryPolicy,
    ) -> crate::router::DraftAction {
        crate::router::DraftAction::Native
    }

    fn reserve_now(
        &self,
        _: &str,
        _: crate::router::DeliveryPolicy,
        _: crate::router::DeliveryInput,
    ) -> Option<(u64, bool)> {
        None
    }

    fn delivery_blocked(
        &self,
        _: &str,
        _: bool,
        _: Option<runner_core::protocol::terminal::DeliveryHold>,
    ) {
    }

    fn inject_reserved(
        &self,
        session_id: &str,
        token: u64,
        bytes: &[u8],
    ) -> crate::error::Result<bool> {
        let hook = if bytes != b"\r" {
            self.0.lock().unwrap().on_write.take()
        } else {
            None
        };
        if let Some(hook) = hook {
            hook();
        }
        let mut state = self.0.lock().unwrap();
        if state.reserved.get(session_id) != Some(&token) || state.fail_write {
            return Ok(false);
        }
        if bytes == b"\r" {
            if !state.sticky {
                state.input.remove(session_id);
            }
        } else {
            state.input.insert(
                session_id.into(),
                String::from_utf8_lossy(bytes).into_owned(),
            );
        }
        Ok(true)
    }

    fn finish_delivery(&self, session_id: &str, _: u64) {
        self.0.lock().unwrap().reserved.remove(session_id);
    }

    fn delivery_snapshot(&self, session_id: &str) -> Option<crate::router::DeliverySnapshot> {
        let state = self.0.lock().unwrap();
        let line = state.input.get(session_id).cloned().unwrap_or_default();
        Some(crate::router::DeliverySnapshot {
            rows: vec!["output".into(), format!("› {line}")],
            generation: 1,
            input_revision: (0, 0, 0),
            turn_started: 0,
            prompted: false,
            runtime: "fake".into(),
            unsent: !line.is_empty(),
            held: false,
        })
    }

    fn resubmit(
        &self,
        session_id: &str,
        snapshot: &crate::router::DeliverySnapshot,
        probe: &runner_terminal::delivery_probe::InputProbe,
    ) -> crate::error::Result<bool> {
        let hook = self.0.lock().unwrap().on_resubmit.take();
        if let Some(hook) = hook {
            hook();
        }
        if self.0.lock().unwrap().fail_resubmit {
            return Ok(false);
        }
        let current = self.delivery_snapshot(session_id).unwrap();
        if current.input_revision != snapshot.input_revision
            || (probe.state(&current.rows) != runner_terminal::delivery_probe::ProbeState::Present
                && !current.unsent)
        {
            return Ok(false);
        }
        let mut state = self.0.lock().unwrap();
        if !state.sticky {
            state.input.remove(session_id);
        }
        Ok(true)
    }

    fn synthesize_wake_busy(&self, _: &str, _: EventDraft) -> crate::error::Result<()> {
        Ok(())
    }

    fn confirm_delivery(&self, _: &str, _: &crate::router::DeliverySnapshot) {}

    fn recheck_composer(&self, _: &str) {}

    fn register_delivery_listener(&self, _: &str, _: Weak<dyn SessionDeliveryListener>) {}

    fn report_readiness(&self, session_id: &str) -> crate::router::DeliveryReadiness {
        self.delivery_readiness(session_id)
    }

    fn reserve_report(&self, _: &str) -> crate::error::Result<Option<u64>> {
        Ok(None)
    }

    fn synthesize_report_busy(&self, _: &str) {}

    fn now(&self) -> Instant {
        self.0.lock().unwrap().clock.unwrap_or_else(Instant::now)
    }
}

struct DeliveryHarness {
    router: Arc<Router>,
    injector: Arc<ControlledInjector>,
    dispatcher: crate::router::dispatch::Dispatcher,
    latest: u128,
}

impl DeliveryHarness {
    fn mount(f: &Fixture, mission: &Mission, members: &[(&str, String)]) -> Self {
        let injector = Arc::new(ControlledInjector::default());
        injector.0.lock().unwrap().clock = Some(f.now);
        let roster = crate::ops::mission::roster::load(
            &f.core.db.get().unwrap(),
            &f.core.app_data_dir,
            mission,
        )
        .unwrap()
        .slots;
        let router = Router::new(
            mission.id.clone(),
            mission.crew_id.clone(),
            "Crew".into(),
            &roster,
            None,
            Arc::new(f.log(mission)),
            Arc::clone(&injector) as Arc<dyn crate::router::StdinInjector>,
        )
        .unwrap();
        let reports = Arc::downgrade(&f.core.reports);
        router.set_delivery_activity_listener(move || {
            if let Some(reports) = reports.upgrade() {
                reports.wake_refresh();
            }
        });
        let pairs: Vec<(String, String)> = members
            .iter()
            .map(|(handle, sid)| ((*handle).to_owned(), sid.clone()))
            .collect();
        router.register_sessions(&pairs);
        f.core
            .routers
            .insert_without_driver(mission.id.clone(), Arc::clone(&router));
        let mut dispatcher = crate::router::dispatch::Dispatcher::new(f.now);
        router.dispatch_at(&mut dispatcher, f.now);
        Self {
            router,
            injector,
            dispatcher,
            latest: 0,
        }
    }

    fn backlog(&mut self, f: &Fixture, handle: &str, unread: usize, ms: u64) {
        use crate::event_bus::{BusEmitter, InboxUpdate};
        let now = f.now + Duration::from_millis(ms);
        self.injector.0.lock().unwrap().clock = Some(now);
        self.latest += u128::from(unread > 0);
        let sub = crate::router::RouterSubscriber(Arc::clone(&self.router));
        sub.inbox_updated(&InboxUpdate {
            mission_id: "mission".into(),
            role_handle: handle.into(),
            last_id: Some(ulid::Ulid::from(self.latest).to_string()),
            watermark: None,
            unread_count: unread,
        });
        sub.caught_up();
        self.router.dispatch_at(&mut self.dispatcher, now);
    }

    fn advance(&mut self, f: &Fixture, ms: u64) {
        let now = f.now + Duration::from_millis(ms);
        self.injector.0.lock().unwrap().clock = Some(now);
        self.router.dispatch_at(&mut self.dispatcher, now);
    }

    fn cancel_attempt(&mut self, f: &Fixture, session_id: &str, ms: u64) {
        self.injector.0.lock().unwrap().readiness.insert(
            session_id.into(),
            crate::router::DeliveryReadiness::Unavailable,
        );
        self.session_event(f, session_id, SessionDeliveryEvent::Exited, ms);
        self.injector.0.lock().unwrap().readiness.insert(
            session_id.into(),
            crate::router::DeliveryReadiness::Ready { idle: true },
        );
    }

    fn session_event(
        &mut self,
        f: &Fixture,
        session_id: &str,
        event: SessionDeliveryEvent,
        ms: u64,
    ) {
        let now = f.now + Duration::from_millis(ms);
        self.injector.0.lock().unwrap().clock = Some(now);
        self.dispatcher.advance(
            &self.router,
            Some(crate::router::dispatch::Input::Session {
                session_id: session_id.into(),
                event,
            }),
            now,
        );
    }
}

fn drain_mission_changed(
    rx: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
) -> Vec<String> {
    let mut ids = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if event.name == "mission/changed" {
            if let Some(id) = event.payload["mission_id"].as_str() {
                ids.push(id.to_owned());
            }
        }
    }
    ids
}

#[test]
fn five_second_settle_boundary_settles_once_without_forcing_refresh() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let mut events = f.core.events.subscribe();

    f.at(0);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert_eq!(drain_mission_changed(&mut events), [mission.id.as_str()]);

    let deadline = f.tick_ms(4_999).unwrap();
    assert_eq!(deadline, f.now + Duration::from_secs(5));
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(f.pending("chat").is_empty());
    assert!(drain_mission_changed(&mut events).is_empty());

    f.tick_ms(5_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
    assert_eq!(f.core.reports.queue_calls(), 1);
    assert_eq!(drain_mission_changed(&mut events), [mission.id.as_str()]);

    // Subsequent refreshes emit no second report or mission/changed.
    f.core.reports.drain_reports(&mission.id);
    f.at(10);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert!(f.pending("chat").is_empty());
    assert_eq!(f.core.reports.queue_calls(), 1);
    assert!(drain_mission_changed(&mut events).is_empty());
}

#[test]
fn overlapping_deliveries_wake_reports_and_restart_five_second_clock_without_forcing_refresh() {
    let f = Fixture::two_members();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let helper = f.helper(&mission);
    let mut h = DeliveryHarness::mount(
        &f,
        &mission,
        &[("worker", worker.clone()), ("helper", helper.clone())],
    );

    let (wake_tx, wake_rx) = mpsc::channel();
    *f.core.reports.wake.lock().unwrap() = Some(wake_tx);
    let mut events = f.core.events.subscribe();

    f.at(0);
    let _ = drain_mission_changed(&mut events);
    assert!(wake_rx.try_recv().is_err());

    // Start delivery to worker 4 s into the countdown -> wakes Reports without forcing refresh.
    h.backlog(&f, "worker", 1, 4_000);
    assert!(matches!(wake_rx.try_recv(), Ok(Wake::Refresh)));
    assert_eq!(
        f.tick_ms(4_000),
        None,
        "active delivery clears quiet_since so no 5 s settle deadline remains"
    );
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(
        drain_mission_changed(&mut events).is_empty(),
        "no mission/changed when phase stays Working"
    );

    // Submit worker's Enter at 4_300 ms, then start overlapping delivery to helper at 4_500 ms.
    h.advance(&f, 4_300);
    h.backlog(&f, "helper", 1, 4_500);
    assert!(wake_rx.try_recv().is_err(), "already active; no extra wake");
    h.advance(&f, 4_800); // Helper's Enter; confirmation is due at 6_300 ms.
    assert_eq!(f.tick_ms(5_000), None);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(f.pending("chat").is_empty());

    // Worker confirms at 5_800 ms (4_300 + 1_500), leaving only helper active until 6_300 ms.
    h.advance(&f, 5_800);
    assert!(h.dispatcher.notified_through("worker").is_some());
    assert!(h.dispatcher.notified_through("helper").is_none());
    assert!(h.router.delivery_activity().active);
    assert!(wake_rx.try_recv().is_err());
    assert_eq!(f.tick_ms(5_800), None);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );

    // Cancel helper's delivery at 6_200 ms without any status event -> wakes Reports and starts fresh 5 s.
    h.cancel_attempt(&f, &helper, 6_200);
    assert!(!h.router.delivery_activity().active);
    assert!(matches!(wake_rx.try_recv(), Ok(Wake::Refresh)));
    assert_eq!(
        f.tick_ms(6_200),
        Some(f.now + Duration::from_millis(11_200))
    );
    assert!(drain_mission_changed(&mut events).is_empty());

    assert_eq!(
        f.tick_ms(11_199),
        Some(f.now + Duration::from_millis(11_200))
    );
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(f.pending("chat").is_empty());

    f.tick_ms(11_200);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
    assert_eq!(drain_mission_changed(&mut events), [mission.id.as_str()]);
}

#[test]
fn delayed_blocking_write_and_resubmit_cross_five_second_boundary_without_settling() {
    // Subcase 1: blocking notice write (`inject_reserved`) crosses the 5 s boundary then fails.
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);
    f.at(0);

    let core = f.core.clone();
    let mission_id = mission.id.clone();
    let now = f.now;
    let router = Arc::clone(&h.router);
    {
        let mut state = h.injector.0.lock().unwrap();
        state.fail_write = true;
        state.on_write = Some(Box::new(move || {
            assert!(router.delivery_activity().active);
            // Cross the 5 s boundary while the blocking write is still in flight.
            for ms in [4_000_u64, 5_000, 6_000] {
                let tick_now = now + Duration::from_millis(ms);
                crate::session::clock::at(tick_now, 0, || {
                    core.reports.tick(&core, tick_now, None);
                });
                assert_eq!(
                    core.reports.phase(&mission_id),
                    Some(MissionPhase::Working),
                    "must stay Working at {ms}ms during blocking write"
                );
                assert!(core.reports.pending("chat").is_empty());
            }
        }));
    }
    h.backlog(&f, "worker", 1, 4_000);
    assert!(!h.router.delivery_activity().active);
    assert_eq!(h.router.delivery_activity().seq, 1);

    // After the failed write returns at 6_000 ms, a fresh 5 s settle window starts.
    assert_eq!(
        f.tick_ms(6_000),
        Some(f.now + Duration::from_millis(11_000))
    );
    f.tick_ms(10_999);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(11_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );

    // Subcase 2: blocking leftover `resubmit` crosses the 5 s boundary then succeeds.
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);
    h.injector.0.lock().unwrap().sticky = true;
    f.at(0);

    // Leave an unsubmitted notice (attempt ends at 3_300 ms).
    h.backlog(&f, "worker", 1, 0);
    h.advance(&f, 300);
    h.advance(&f, 1_800);
    h.advance(&f, 3_300);
    assert!(!h.router.delivery_activity().active);
    // Start a fresh 5 s idle clock at 3_300 ms (settle deadline would be 8_300 ms).
    assert_eq!(f.tick_ms(3_300), Some(f.now + Duration::from_millis(8_300)));

    // Trigger leftover resubmit at 7_000 ms, blocking past the 8_300 ms settle deadline.
    let core = f.core.clone();
    let mission_id = mission.id.clone();
    let now = f.now;
    let router = Arc::clone(&h.router);
    {
        let mut state = h.injector.0.lock().unwrap();
        state.sticky = false;
        state.on_resubmit = Some(Box::new(move || {
            assert!(router.delivery_activity().active);
            for ms in [7_000_u64, 8_300, 9_000] {
                let tick_now = now + Duration::from_millis(ms);
                crate::session::clock::at(tick_now, 0, || {
                    core.reports.tick(&core, tick_now, None);
                });
                assert_eq!(
                    core.reports.phase(&mission_id),
                    Some(MissionPhase::Working),
                    "must stay Working at {ms}ms during blocking resubmit"
                );
                assert!(core.reports.pending("chat").is_empty());
            }
        }));
    }
    h.session_event(&f, &worker, SessionDeliveryEvent::Idle, 7_000);
    assert!(h.router.delivery_activity().active);
    // Confirmation ends at 7_000 + 1_500 = 8_500 ms (or 9_500 ms after blocking).
    h.advance(&f, 9_500);
    assert!(!h.router.delivery_activity().active);
    assert_eq!(
        f.tick_ms(9_500),
        Some(f.now + Duration::from_millis(14_500))
    );
    f.tick_ms(14_499);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(14_500);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
}

#[test]
fn pre_commit_delivery_vetoes_settled_and_rolls_back_events_reports_and_restarts() {
    // Case 1: delivery starts and stays active between `read_states` and `apply`.
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);

    // Record a Restart::Settled entry + a turn after offset 0 so `apply` tentatively
    // schedules `mission/changed`, a `State` report, AND `restarts` consumption.
    f.status(&mission, "busy", "input-submit");
    f.core
        .reports
        .restarted(HashMap::from([(mission.id.clone(), Restart::Settled(0))]));
    f.at(0);

    let mut events = f.core.events.subscribe();
    let (previous, baselined, restarts) = {
        let tracking = f.core.reports.tracking.lock().unwrap();
        (
            tracking.missions.clone(),
            tracking.baselined,
            tracking.restarts.clone(),
        )
    };
    let at_5s = f.now + Duration::from_secs(5);
    let states = read_states(&f.core, &previous, &restarts, at_5s).unwrap();
    assert_eq!(
        states
            .iter()
            .find(|s| s.mission.id == mission.id)
            .unwrap()
            .tracked
            .phase,
        MissionPhase::Settled,
        "stale read_states tentatively computed Settled"
    );

    // Delivery starts while the refresh is in flight before commit.
    h.backlog(&f, "worker", 1, 5_000);
    assert!(h.router.delivery_activity().active);

    f.core
        .reports
        .apply(&f.core, previous, baselined, &restarts, states, at_5s);

    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(
        drain_mission_changed(&mut events).is_empty(),
        "vetoed transition must discard tentative mission/changed"
    );
    assert!(f.pending("chat").is_empty());
    assert_eq!(
        f.core.reports.queue_calls(),
        0,
        "vetoed transition must discard tentative report"
    );
    assert!(
        f.core
            .reports
            .tracking
            .lock()
            .unwrap()
            .restarts
            .contains_key(&mission.id),
        "vetoed transition must not consume restarts entry"
    );

    // Finish delivery at 6_800 ms -> settles 5 s later at 11_800 ms with one report and consumes restart.
    h.advance(&f, 5_300);
    h.advance(&f, 6_800);
    assert!(!h.router.delivery_activity().active);
    f.tick_ms(6_800);
    f.tick_ms(11_799);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(11_800);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
    assert_eq!(f.core.reports.queue_calls(), 1);
    assert_eq!(drain_mission_changed(&mut events), [mission.id.as_str()]);
    assert!(!f
        .core
        .reports
        .tracking
        .lock()
        .unwrap()
        .restarts
        .contains_key(&mission.id));

    // Case 2: short delivery starts and cancels at t = 7_000 ms while a refresh that started at
    // t = 5_000 ms is in flight before commit -> veto starts a full 5 s window from 7_000 ms.
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);
    f.status(&mission, "busy", "input-submit");
    f.core
        .reports
        .restarted(HashMap::from([(mission.id.clone(), Restart::Settled(0))]));
    f.at(0);

    let mut events = f.core.events.subscribe();
    let (previous, baselined, restarts) = {
        let tracking = f.core.reports.tracking.lock().unwrap();
        (
            tracking.missions.clone(),
            tracking.baselined,
            tracking.restarts.clone(),
        )
    };
    let at_5s = f.now + Duration::from_secs(5);
    let at_7s = f.now + Duration::from_secs(7);
    let states = crate::session::clock::at(at_5s, 0, || {
        read_states(&f.core, &previous, &restarts, at_5s)
    })
    .unwrap();

    h.backlog(&f, "worker", 1, 6_000);
    h.cancel_attempt(&f, &worker, 7_000);
    assert_eq!(
        h.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 1,
        }
    );

    crate::session::clock::at(at_7s, 0, || {
        f.core
            .reports
            .apply(&f.core, previous, baselined, &restarts, states, at_5s);
    });

    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(drain_mission_changed(&mut events).is_empty());
    assert!(f.pending("chat").is_empty());
    assert_eq!(f.core.reports.queue_calls(), 0);
    assert!(f
        .core
        .reports
        .tracking
        .lock()
        .unwrap()
        .restarts
        .contains_key(&mission.id));

    // The follow-up wake refresh preserves quiet_since = 7_000 ms (full 5 s after cancel -> 12_000 ms).
    assert_eq!(
        f.tick_ms(7_250),
        Some(f.now + Duration::from_millis(12_000))
    );
    f.tick_ms(10_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working),
        "must not settle at tick-start + 5 s (10_000 ms)"
    );
    assert!(f.pending("chat").is_empty());
    f.tick_ms(11_999);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(12_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
}

#[test]
fn late_read_observing_completed_delivery_starts_full_five_second_window() {
    // Subcase 1: refresh starts at t = 5_000 ms, waits on DB/log work while a delivery completes
    // at t = 7_000 ms before `read_states` samples the router; settles at 12_000 ms, not 10_000 ms.
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);
    f.at(0);

    let (previous, baselined, restarts) = {
        let tracking = f.core.reports.tracking.lock().unwrap();
        (
            tracking.missions.clone(),
            tracking.baselined,
            tracking.restarts.clone(),
        )
    };
    h.backlog(&f, "worker", 1, 6_000);
    h.cancel_attempt(&f, &worker, 7_000);

    let at_5s = f.now + Duration::from_secs(5);
    let at_7s = f.now + Duration::from_secs(7);
    let states = crate::session::clock::at(at_7s, 0, || {
        read_states(&f.core, &previous, &restarts, at_5s)
    })
    .unwrap();
    crate::session::clock::at(at_7s, 0, || {
        f.core
            .reports
            .apply(&f.core, previous, baselined, &restarts, states, at_5s);
    });

    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert_eq!(
        f.tick_ms(7_250),
        Some(f.now + Duration::from_millis(12_000))
    );
    f.tick_ms(10_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(f.pending("chat").is_empty());
    f.tick_ms(11_999);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(12_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);

    // Subcase 2: a Working hook arriving at t = 11_000 ms (4 s after completion at 7_000 ms)
    // prevents settlement rather than settling prematurely at 10_000 ms.
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);
    f.at(0);

    let (previous, baselined, restarts) = {
        let tracking = f.core.reports.tracking.lock().unwrap();
        (
            tracking.missions.clone(),
            tracking.baselined,
            tracking.restarts.clone(),
        )
    };
    h.backlog(&f, "worker", 1, 6_000);
    h.cancel_attempt(&f, &worker, 7_000);

    let at_5s = f.now + Duration::from_secs(5);
    let at_7s = f.now + Duration::from_secs(7);
    let states = crate::session::clock::at(at_7s, 0, || {
        read_states(&f.core, &previous, &restarts, at_5s)
    })
    .unwrap();
    crate::session::clock::at(at_7s, 0, || {
        f.core
            .reports
            .apply(&f.core, previous, baselined, &restarts, states, at_5s);
    });

    assert_eq!(
        f.tick_ms(7_250),
        Some(f.now + Duration::from_millis(12_000))
    );
    f.tick_ms(10_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.activity(&mission, SessionActivityState::Busy);
    f.at(11);
    f.at(13);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(f.pending("chat").is_empty());

    f.activity(&mission, SessionActivityState::Idle);
    f.at(14);
    f.tick_ms(18_999);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(19_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.core.reports.queue_calls(), 1);
}

#[test]
fn short_cancelled_attempt_inside_refresh_throttle_and_backoff_restarts_five_second_clock() {
    // Subcase 1: inside REFRESH_INTERVAL (250 ms).
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);

    f.at(0);
    f.at(4); // last_refresh = 4_000 ms; next allowed refresh = 4_250 ms.

    // Delivery starts at 4_050 ms and cancels at 4_100 ms before the throttle expires.
    h.backlog(&f, "worker", 1, 4_050);
    h.cancel_attempt(&f, &worker, 4_100);
    assert_eq!(
        h.router.delivery_activity(),
        DeliveryActivity {
            active: false,
            seq: 1,
        }
    );

    assert_eq!(f.tick_ms(4_150), Some(f.now + Duration::from_millis(4_250)));
    // Throttle expires at 4_250 ms -> seq moved, resets quiet_since to 4_250 ms (settles at 9_250 ms).
    assert_eq!(f.tick_ms(4_250), Some(f.now + Duration::from_millis(9_250)));
    f.tick_ms(5_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(9_249);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(9_250);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );

    // Subcase 2: inside REFRESH_BACKOFF (5 s).
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);

    f.at(0);
    f.core.reports.tracking.lock().unwrap().backoff_until =
        Some(f.now + Duration::from_millis(6_000));
    h.backlog(&f, "worker", 1, 2_000);
    h.cancel_attempt(&f, &worker, 2_050);

    assert_eq!(f.tick_ms(5_500), Some(f.now + Duration::from_millis(6_000)));
    // Backoff expires at 6_000 ms (past the old 5_000 ms deadline), but seq moved -> fresh 5 s.
    assert_eq!(
        f.tick_ms(6_000),
        Some(f.now + Duration::from_millis(11_000))
    );
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(10_999);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(11_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
}

#[test]
fn post_confirmation_hook_boundary_before_and_after_five_seconds() {
    // Subcase 1: Working observation just before +5 s prevents settlement.
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);

    f.at(0);
    h.backlog(&f, "worker", 1, 200);
    h.advance(&f, 500);
    h.advance(&f, 2_000); // Confirmed at 2_000 ms without changing AgentStatus.observation.activity.
    assert!(!h.router.delivery_activity().active);
    assert_eq!(f.tick_ms(2_000), Some(f.now + Duration::from_millis(7_000)));

    // Just before +5 s (6_999 ms), recipient reports Working.
    f.tick_ms(6_999);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.activity(&mission, SessionActivityState::Busy);
    f.core.reports.refresh_now();
    f.tick_ms(6_999);
    f.at(12);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert!(f.pending("chat").is_empty());

    // Recipient finishes turn at 15 s -> settles 5 s later at 20 s.
    f.activity(&mission, SessionActivityState::Idle);
    f.at(15);
    f.tick_ms(19_999);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(20_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.core.reports.queue_calls(), 1);

    // Subcase 2: first Working observation after +5 s follows settlement and starts a new cycle.
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);

    f.at(0);
    h.backlog(&f, "worker", 1, 200);
    h.advance(&f, 500);
    h.advance(&f, 2_000);
    f.tick_ms(2_000);
    f.tick_ms(7_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.core.reports.queue_calls(), 1);
    f.core.reports.drain_reports(&mission.id);

    // Working arrives after +5 s (7_250 ms, past REFRESH_INTERVAL) -> returns to Working, then settles once more at 15 s.
    f.activity(&mission, SessionActivityState::Busy);
    f.core.reports.refresh_now();
    f.tick_ms(7_250);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.activity(&mission, SessionActivityState::Idle);
    f.at(10);
    f.tick_ms(14_999);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(15_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
    assert_eq!(f.core.reports.queue_calls(), 2);
}

#[test]
fn settled_mission_ignores_active_delivery_and_failed_retry_until_real_turn() {
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);
    h.injector.0.lock().unwrap().sticky = true;

    // Initial unsubmitted attempt ends at 3_300 ms, then mission settles at 8_300 ms.
    f.at(0);
    h.backlog(&f, "worker", 1, 0);
    h.advance(&f, 300);
    h.advance(&f, 1_800);
    h.advance(&f, 3_300);
    f.tick_ms(3_300);
    f.tick_ms(8_300);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
    assert_eq!(f.core.reports.queue_calls(), 1);

    // Drain the first report so coalescing in `pending()` cannot mask a duplicate.
    f.core.reports.drain_reports(&mission.id);
    assert!(f.pending("chat").is_empty());

    let settled_quiet_since = f
        .core
        .reports
        .tracking
        .lock()
        .unwrap()
        .missions
        .get(&mission.id)
        .unwrap()
        .quiet_since;
    let mut events = f.core.events.subscribe();

    // Two-minute periodic retry starts a new active delivery on the already-Settled mission.
    // Reconciliation ticks every 30 s and retries after 120 s backoff (120_000 ms).
    h.advance(&f, 120_000);
    assert!(
        h.router.delivery_activity().active,
        "periodic retry must enter active delivery"
    );
    f.tick_ms(120_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(
        f.core
            .reports
            .tracking
            .lock()
            .unwrap()
            .missions
            .get(&mission.id)
            .unwrap()
            .quiet_since,
        settled_quiet_since,
        "quiet_since must be preserved during active retry on Settled mission"
    );
    assert!(f.pending("chat").is_empty());
    assert_eq!(f.core.reports.queue_calls(), 1);
    assert!(drain_mission_changed(&mut events).is_empty());

    // Periodic retry fails at 121_500 ms -> stays Settled, preserves quiet_since, queues nothing.
    h.advance(&f, 121_500);
    assert!(!h.router.delivery_activity().active);
    f.tick_ms(121_500);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(
        f.core
            .reports
            .tracking
            .lock()
            .unwrap()
            .missions
            .get(&mission.id)
            .unwrap()
            .quiet_since,
        settled_quiet_since
    );
    assert!(f.pending("chat").is_empty());
    assert_eq!(f.core.reports.queue_calls(), 1);
    assert!(drain_mission_changed(&mut events).is_empty());

    // Subsequent unchanged refreshes keep Settled and quiet_since unchanged.
    f.at(130);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(
        f.core
            .reports
            .tracking
            .lock()
            .unwrap()
            .missions
            .get(&mission.id)
            .unwrap()
            .quiet_since,
        settled_quiet_since
    );
    assert!(f.pending("chat").is_empty());
    assert_eq!(f.core.reports.queue_calls(), 1);
    assert!(drain_mission_changed(&mut events).is_empty());

    // A real turn returns the mission to Working and settles once afterward.
    f.activity(&mission, SessionActivityState::Busy);
    f.at(131);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    assert_eq!(drain_mission_changed(&mut events), [mission.id.as_str()]);

    f.activity(&mission, SessionActivityState::Idle);
    f.at(135);
    f.tick_ms(139_999);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(140_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(f.pending("chat"), [(mission.id.clone(), ReportKind::State)]);
    assert_eq!(f.core.reports.queue_calls(), 2);
}

#[test]
fn held_draft_and_confirmed_unread_mail_do_not_pin_working() {
    // Subcase 1: held draft does not pin Working.
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);
    h.injector
        .0
        .lock()
        .unwrap()
        .readiness
        .insert(worker.clone(), crate::router::DeliveryReadiness::Drafting);

    f.at(0);
    h.backlog(&f, "worker", 2, 1_000);
    assert!(!h.router.delivery_activity().active);
    f.tick_ms(4_999);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(5_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );

    // Subcase 2: confirmed unread mail does not pin Working.
    let f = Fixture::new();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let mut h = DeliveryHarness::mount(&f, &mission, &[("worker", worker.clone())]);

    f.at(0);
    h.backlog(&f, "worker", 2, 200);
    h.advance(&f, 500);
    h.advance(&f, 2_000); // Confirmed, but member never runs `runner msg read` (unread stays 2).
    assert!(!h.router.delivery_activity().active);
    f.tick_ms(2_000);
    h.advance(&f, 2_500);
    assert!(!h.router.delivery_activity().active);
    f.tick_ms(6_999);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(7_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
}

#[test]
fn restart_settled_uses_five_second_window_and_does_not_backdate_post_delivery() {
    // Subcase 1: restart recovery shares the 5 s SETTLE_WINDOW (4_999 ms -> Working, 5_000 ms -> Settled).
    let f = Fixture::new();
    let settled = f.mission(Some("chat"), false);
    let recent = f.mission(Some("other"), false);
    f.status(&settled, "idle", "hook");
    f.status(&recent, "idle", "hook");
    let stop = |mission: &Mission, after_ms: i64| {
        let last_ts = f
            .log(mission)
            .read_from_lossy(0)
            .unwrap()
            .0
            .last()
            .unwrap()
            .event
            .ts;
        f.core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET status = 'stopped', resume_on_launch = 1, stopped_at = ?1
                      WHERE mission_id = ?2",
                [
                    (last_ts + chrono::Duration::milliseconds(after_ms)).to_rfc3339(),
                    mission.id.clone(),
                ],
            )
            .unwrap();
    };
    stop(&settled, 5_000);
    stop(&recent, 4_999);
    f.boot(&[&settled, &recent]);
    f.at(0);
    f.resume(&[&settled, &recent]);
    f.at(1);
    assert_eq!(
        f.core.reports.phase(&settled.id),
        Some(MissionPhase::Settled)
    );
    assert_eq!(
        f.core.reports.phase(&recent.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(5_999);
    assert_eq!(
        f.core.reports.phase(&recent.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(6_000);
    assert_eq!(
        f.core.reports.phase(&recent.id),
        Some(MissionPhase::Settled)
    );
    assert!(f.pending("chat").is_empty());
    assert_eq!(f.pending("other").len(), 1);

    // Subcase 2: a delivery on a non-settled mission with Restart::Settled must not be backdated.
    let f = Fixture::two_members();
    let mission = f.mission(Some("chat"), false);
    let worker = format!("{}-member", mission.id);
    let helper = f.helper(&mission);
    f.status(&mission, "idle", "hook");
    f.status_from(
        &mission,
        "helper",
        serde_json::json!({"state": "idle", "source": "hook"}),
    );
    let offset = f
        .log(&mission)
        .read_from_lossy(0)
        .unwrap()
        .0
        .last()
        .map_or(0, |entry| entry.next_offset);
    f.core.reports.restarted(HashMap::from([(
        mission.id.clone(),
        Restart::Settled(offset),
    )]));
    let mut h = DeliveryHarness::mount(
        &f,
        &mission,
        &[("worker", worker.clone()), ("helper", helper.clone())],
    );

    // Baseline while helper is still resuming (non-settled Working).
    f.core.sessions.test_resuming(&helper);
    f.at(0);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );

    // A delivery runs and completes before helper finishes resuming.
    h.backlog(&f, "worker", 1, 1_000);
    f.tick_ms(1_000);
    h.cancel_attempt(&f, &worker, 1_200);
    f.tick_ms(1_200);

    // Helper finishes resuming at 2_000 ms -> Restart::Settled must NOT backdate quiet_since.
    f.idle(&helper);
    f.at(2);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working),
        "post-delivery window must not be backdated by Restart::Settled"
    );
    f.tick_ms(6_999);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Working)
    );
    f.tick_ms(7_000);
    assert_eq!(
        f.core.reports.phase(&mission.id),
        Some(MissionPhase::Settled)
    );
    assert!(
        f.pending("chat").is_empty(),
        "no turn ran, so Restart::Settled still stays silent on settle"
    );
}
