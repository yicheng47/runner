use super::logic::crew_missions;
use super::logic::crew_summary;
use super::logic::crew_table_columns;
use super::logic::last_mission_label;
use super::logic::mission_duration;
use super::logic::missions_footer;
use super::logic::missions_header;
use super::logic::move_item;
use super::logic::picture_cells;
use super::logic::runtime_counts;
use super::logic::short_date;
use super::logic::slot_command_summary;
use super::logic::slot_runtime_options;
use super::logic::slot_setup;
use super::logic::suggest_slot_handle;
use super::logic::validate_slot_handle;
use super::logic::CrewColumn;
use super::logic::PictureCell;
use super::*;
use crate::surfaces::profile_page::PROFILE_COLUMN_WIDTH;
use chrono::{TimeZone, Utc};
use runner_daemon::model::{CodexSpeed, Mission, MissionStatus, Role, Runtime, Slot};
use runner_daemon::ops::crew::CrewMemberPreview;
use runner_daemon::ops::mission::MissionSummary;

fn slot_with_role(
    runtime_override: Option<&str>,
    model_override: Option<&str>,
    effort_override: Option<&str>,
) -> SlotWithRole {
    let now = Utc::now();
    SlotWithRole {
        slot: Slot {
            id: "slot".into(),
            crew_id: "crew".into(),
            role_id: "role".into(),
            slot_handle: "coder".into(),
            position: 0,
            lead: true,
            runtime_override: runtime_override.map(str::to_owned),
            model_override: model_override.map(str::to_owned),
            effort_override: effort_override.map(str::to_owned),
            codex_speed_override: None,
            added_at: now,
        },
        role: Role {
            id: "role".into(),
            handle: "coder".into(),
            display_name: "Coder".into(),
            runtime: "codex".into(),
            command: "codex".into(),
            args: vec!["--quiet".into()],
            working_dir: None,
            system_prompt: None,
            env: Default::default(),
            model: None,
            effort: None,
            codex_speed: None,
            created_at: now,
            updated_at: now,
        },
    }
}

fn mission(
    id: &str,
    crew_id: &str,
    status: MissionStatus,
    started: chrono::DateTime<Utc>,
    minutes: Option<i64>,
) -> Mission {
    Mission {
        id: id.into(),
        crew_id: Some(crew_id.into()),
        project_id: None,
        title: format!("Mission {id}"),
        status,
        goal_override: None,
        cwd: None,
        started_at: started,
        stopped_at: minutes.map(|minutes| started + chrono::Duration::minutes(minutes)),
        pinned_at: None,
        archived_at: None,
        linked_chat: None,
    }
}

fn summary(mission: Mission) -> MissionSummary {
    MissionSummary {
        session_statuses: Vec::new(),
        mission,
        crew_name: Some("crew".into()),
        pending_ask_count: 0,
        any_session_live: false,
        all_sessions_live: false,
        activity: None,
        phase: None,
    }
}

fn live(mut summary: MissionSummary) -> MissionSummary {
    summary.any_session_live = true;
    summary
}

#[test]
fn slot_handle_validation_matches_the_shipped_contract() {
    for valid in ["", "a", "0", "coder-2", "coder_2", &"a".repeat(32)] {
        assert_eq!(validate_slot_handle(valid), None, "{valid}");
    }
    for invalid in ["Coder", "-coder", "_coder", "coder!", &"a".repeat(33)] {
        assert!(validate_slot_handle(invalid).is_some(), "{invalid}");
    }
}

#[test]
fn slot_handle_suggestions_take_the_first_available_suffix() {
    let taken = HashSet::from([
        "coder".to_owned(),
        "coder-2".to_owned(),
        "coder-3".to_owned(),
    ]);

    assert_eq!(suggest_slot_handle("reviewer", &taken), "reviewer");
    assert_eq!(suggest_slot_handle("coder", &taken), "coder-4");
}

#[test]
fn slot_command_summary_applies_runtime_and_model_effort_layers() {
    assert_eq!(
        slot_command_summary(&slot_with_role(None, None, None)),
        "codex --quiet"
    );
    assert_eq!(
        slot_command_summary(&slot_with_role(Some("codex"), Some("gpt-5"), Some("high"))),
        "codex --quiet (model gpt-5 · effort high)"
    );
    assert_eq!(
        slot_command_summary(&slot_with_role(Some("claude-code"), None, None)),
        "claude (runtime defaults)"
    );
    assert_eq!(
        slot_command_summary(&slot_with_role(
            Some("claude-code"),
            Some("opus"),
            Some("max")
        )),
        "claude (runtime defaults · model opus · effort max)"
    );
}

#[test]
fn move_item_reorders_slots_in_both_directions() {
    assert_eq!(move_item(&["a", "b", "c", "d"], 1, 3), ["a", "c", "d", "b"]);
    assert_eq!(move_item(&["a", "b", "c", "d"], 3, 1), ["a", "d", "b", "c"]);
}

#[test]
fn move_item_ignores_same_or_invalid_positions() {
    assert_eq!(move_item(&[1, 2, 3], 1, 1), [1, 2, 3]);
    assert_eq!(move_item(&[1, 2, 3], 8, 1), [1, 2, 3]);
    assert_eq!(move_item(&[1, 2, 3], 1, 8), [1, 2, 3]);
}

#[test]
fn the_crew_picture_lays_out_one_to_five_slots() {
    let tile = 100.;
    let gap = 5.;
    let half = 47.5;
    let cell = |left: f32, top: f32, size: f32| PictureCell { left, top, size };
    assert!(picture_cells(0, tile).is_empty(), "nothing for no slots");
    assert_eq!(picture_cells(1, tile), [cell(0., 0., tile)]);
    let middle = (tile - half) / 2.;
    assert_eq!(
        picture_cells(2, tile),
        [cell(0., middle, half), cell(half + gap, middle, half)],
        "two sit side by side, centred vertically"
    );
    assert_eq!(
        picture_cells(3, tile),
        [
            cell(0., 0., half),
            cell(half + gap, 0., half),
            cell(middle, half + gap, half),
        ],
        "three are two over one, the third centred"
    );
    let grid = [
        cell(0., 0., half),
        cell(half + gap, 0., half),
        cell(0., half + gap, half),
        cell(half + gap, half + gap, half),
    ];
    assert_eq!(picture_cells(4, tile), grid);
    assert_eq!(
        picture_cells(5, tile),
        grid,
        "five show the first four in a grid"
    );
    for cells in (1..=5).map(|slots| picture_cells(slots, 25.)) {
        for cell in cells {
            assert!(cell.left + cell.size <= 25. + f32::EPSILON);
            assert!(cell.top + cell.size <= 25. + f32::EPSILON);
        }
    }
}

#[test]
fn slot_setup_marks_what_the_slot_overrides() {
    let mut slot = slot_with_role(None, None, None);
    slot.role.model = Some("opus[1m]".into());
    slot.role.effort = Some("xhigh".into());
    let setup = slot_setup(&slot);
    assert_eq!(setup.runtime, "codex");
    assert_eq!(setup.model.as_deref(), Some("opus[1m]"));
    assert_eq!(setup.effort.as_deref(), Some("xhigh"));
    assert!(!setup.overrides_any(), "inherited values are not overrides");

    slot.role.codex_speed = Some(CodexSpeed::Fast);
    let setup = slot_setup(&slot);
    assert_eq!(setup.speed, Some(CodexSpeed::Fast));
    assert!(!setup.speed_overridden);
    slot.slot.codex_speed_override = Some(CodexSpeed::Standard);
    let setup = slot_setup(&slot);
    assert_eq!(setup.speed, Some(CodexSpeed::Standard));
    assert!(setup.speed_overridden && setup.overrides_any());

    slot.slot.effort_override = Some("high".into());
    let setup = slot_setup(&slot);
    assert_eq!(setup.effort.as_deref(), Some("high"));
    assert!(setup.effort_overridden && !setup.model_overridden);

    let mut other = slot_with_role(Some("claude-code"), None, None);
    other.role.model = Some("gpt-5".into());
    let setup = slot_setup(&other);
    assert!(setup.runtime_overridden);
    assert_eq!(
        (setup.model, setup.effort),
        (None, None),
        "another runtime starts from its own defaults, not the role's"
    );

    let mut pinned = slot_with_role(Some("codex"), None, None);
    pinned.role.model = Some("opus[1m]".into());
    let setup = slot_setup(&pinned);
    assert!(
        setup.runtime_overridden && setup.overrides_any(),
        "a pin to the role's own runtime still pins the slot"
    );
    assert!(setup.own_runtime);
    assert_eq!(
        setup.model.as_deref(),
        Some("opus[1m]"),
        "a pin to the role's runtime keeps the role's model"
    );
}

#[test]
fn the_runtime_select_leads_with_the_roles_default() {
    let options = slot_runtime_options(&[], "codex", "claude-code");
    assert_eq!(options[0].value, "", "the blank choice pins nothing");
    assert_eq!(options[0].label.as_ref(), "Role default (Codex)");
    assert_eq!(
        options[0]
            .leading
            .as_ref()
            .map(runner_app::ui::SelectLeading::key),
        Some("runtime:codex")
    );
}

#[test]
fn add_slot_runtime_options_attach_harness_marks_including_inherited_role_runtime() {
    let mut codex = RuntimeCatalogEntry::for_runtime(Runtime::Codex).unwrap();
    codex.available = true;
    let mut claude = RuntimeCatalogEntry::for_runtime(Runtime::ClaudeCode).unwrap();
    claude.available = true;
    let runtimes = [codex, claude];

    let without_role = super::logic::add_slot_runtime_options(&runtimes, None);
    assert_eq!(
        without_role
            .iter()
            .map(|option| (
                option.value.as_str(),
                option
                    .leading
                    .as_ref()
                    .map(runner_app::ui::SelectLeading::key)
            ))
            .collect::<Vec<_>>(),
        [
            ("", None),
            ("codex", Some("runtime:codex")),
            ("claude-code", Some("runtime:claude-code")),
        ]
    );
    assert!(without_role
        .iter()
        .all(|option| option.description.is_some()));

    let mut role = slot_with_role(None, None, None).role;
    role.runtime = "claude-code".into();
    let role_with_activity = runner_core::protocol::role::RoleWithActivity {
        activity: runner_core::protocol::role::RoleActivity {
            role_id: role.id.clone(),
            active_sessions: 0,
            active_missions: 0,
            crew_count: 0,
            last_started_at: None,
            direct_session_id: None,
        },
        role,
    };
    let with_role = super::logic::add_slot_runtime_options(&runtimes, Some(&role_with_activity));
    assert_eq!(
        with_role[0]
            .leading
            .as_ref()
            .map(runner_app::ui::SelectLeading::key),
        Some("runtime:claude-code")
    );
}

#[test]
fn slot_runtime_select_restores_role_and_override_in_selector_order() {
    let page = crew_page_harness("slot-runtime-order");
    let mut runtimes = runner_daemon::ops::runtime::runtime_catalog(&page.core)
        .unwrap()
        .into_iter()
        .filter(|entry| !matches!(entry.name, Runtime::Codex | Runtime::Pi))
        .map(|mut entry| {
            entry.available = true;
            entry
        })
        .collect();

    crate::surfaces::roles::logic::ensure_runtime_present(
        &crate::test_support::client(&page.core),
        &mut runtimes,
        "codex",
    );
    crate::surfaces::roles::logic::ensure_runtime_present(
        &crate::test_support::client(&page.core),
        &mut runtimes,
        "pi",
    );
    let options = slot_runtime_options(&runtimes, "codex", "pi");
    assert_eq!(
        options
            .iter()
            .map(|option| (
                option.value.as_str(),
                option
                    .leading
                    .as_ref()
                    .map(runner_app::ui::SelectLeading::key)
            ))
            .collect::<Vec<_>>(),
        [
            ("", Some("runtime:codex")),
            ("codex", Some("runtime:codex")),
            ("claude-code", Some("runtime:claude-code")),
            ("antigravity", Some("runtime:antigravity")),
            ("pi", Some("runtime:pi")),
            ("copilot", Some("runtime:copilot")),
            ("trae", Some("runtime:trae")),
            ("cursor", Some("runtime:cursor")),
            ("grok", Some("runtime:grok")),
            ("opencode", Some("runtime:opencode")),
            ("omp", Some("runtime:omp")),
        ]
    );
}

#[test]
fn list_cells_count_runtimes_in_slot_order_and_summarize_the_crew() {
    let member = |handle: &str, runtime: &str, lead: bool| CrewMemberPreview {
        slot_handle: handle.into(),
        role_handle: handle.into(),
        runtime: runtime.into(),
        lead,
    };
    assert_eq!(
        runtime_counts(&[
            member("lead", "claude-code", true),
            member("coder", "codex", false),
            member("impl", "claude-code", false),
            member("notes", "pi", false),
        ]),
        [
            ("claude-code".to_owned(), 2),
            ("codex".to_owned(), 1),
            ("pi".to_owned(), 1)
        ]
    );
    assert_eq!(crew_summary(5), "5 slots");
    assert_eq!(crew_summary(1), "1 slot");
    assert_eq!(crew_summary(0), "No slots yet");
}

#[test]
fn the_last_mission_cell_reads_running_latest_or_a_dash() {
    let now = Utc.with_ymd_and_hms(2026, 9, 26, 12, 0, 0).unwrap();
    let early = Utc.with_ymd_and_hms(2026, 9, 18, 16, 2, 0).unwrap();
    let late = Utc.with_ymd_and_hms(2026, 9, 23, 9, 40, 0).unwrap();
    let done = summary(mission(
        "a",
        "crew",
        MissionStatus::Completed,
        early,
        Some(30),
    ));
    let latest = summary(mission("b", "crew", MissionStatus::Aborted, late, Some(9)));
    let running = live(summary(mission(
        "c",
        "crew",
        MissionStatus::Running,
        early,
        None,
    )));

    assert_eq!(last_mission_label(&[], &now), ("—".into(), false));
    assert_eq!(
        last_mission_label(&[&done, &latest], &now),
        ("Sep 23, 09:40".into(), false)
    );
    assert_eq!(
        last_mission_label(&[&done, &latest, &running], &now),
        ("1 mission running".into(), true)
    );
    let second = live(summary(mission(
        "d",
        "crew",
        MissionStatus::Running,
        late,
        None,
    )));
    assert_eq!(
        last_mission_label(&[&running, &second], &now).0,
        "2 missions running"
    );

    let paused = summary(mission("e", "crew", MissionStatus::Running, late, None));
    assert_eq!(
        last_mission_label(&[&done, &paused], &now),
        ("Sep 23, 09:40".into(), false),
        "a running mission with no live session is paused, not running"
    );
    assert_eq!(
        last_mission_label(&[&running, &paused], &now),
        ("1 mission running".into(), true)
    );
}

#[test]
fn narrow_crew_tables_drop_missions_then_runtimes_then_last_mission() {
    let all = [
        CrewColumn::Runtimes,
        CrewColumn::Missions,
        CrewColumn::LastMission,
    ];
    assert_eq!(crew_table_columns(1040.), all);
    assert_eq!(
        crew_table_columns(720.),
        [CrewColumn::Runtimes, CrewColumn::LastMission]
    );
    assert_eq!(crew_table_columns(560.), [CrewColumn::LastMission]);
    assert!(crew_table_columns(336.).is_empty());
}

#[test]
fn the_missions_card_counts_this_crews_missions_newest_first() {
    let day = |day: u32| Utc.with_ymd_and_hms(2026, 9, day, 10, 0, 0).unwrap();
    let missions = vec![
        summary(mission(
            "old",
            "crew",
            MissionStatus::Completed,
            day(2),
            Some(72),
        )),
        summary(mission(
            "new",
            "crew",
            MissionStatus::Aborted,
            day(9),
            Some(18),
        )),
        live(summary(mission(
            "other",
            "elsewhere",
            MissionStatus::Running,
            day(5),
            None,
        ))),
        summary(mission(
            "paused",
            "elsewhere",
            MissionStatus::Running,
            day(4),
            None,
        )),
        summary(mission(
            "mid",
            "crew",
            MissionStatus::Completed,
            day(5),
            Some(123),
        )),
    ];
    let crew = crew_missions(&missions, "crew");
    assert_eq!(
        crew.iter()
            .map(|summary| summary.mission.id.as_str())
            .collect::<Vec<_>>(),
        ["new", "mid", "old"]
    );
    assert_eq!(missions_header(&crew), "3 run · none live");
    assert_eq!(
        missions_header(&crew_missions(&missions, "elsewhere")),
        "2 run · 1 live"
    );
    assert!(crew_missions(&missions, "never-ran").is_empty());

    assert_eq!(mission_duration(&crew[0].mission, day(20)), "18m");
    assert_eq!(mission_duration(&crew[1].mission, day(20)), "2h 03m");
    assert_eq!(mission_duration(&crew[2].mission, day(20)), "1h 12m");
    assert_eq!(short_date(&day(9), &day(20)), "Sep 9");
    let last_year = Utc.with_ymd_and_hms(2025, 12, 30, 9, 0, 0).unwrap();
    assert_eq!(short_date(&last_year, &day(20)), "Dec 30, 2025");

    assert_eq!(
        missions_footer(4, false),
        None,
        "four or fewer need no footer"
    );
    assert_eq!(
        missions_footer(14, false).as_deref(),
        Some("Show all 14 missions")
    );
    assert_eq!(missions_footer(14, true).as_deref(), Some("Show less"));
}

struct CrewPageHarness {
    visual: gpui::VisualTestContext,
    host: gpui::WindowHandle<crate::NativeRoot>,
    core: crate::AppCore,
    store: gpui::Entity<crate::AppStore>,
    _cx: gpui::TestAppContext,
    _temp: tempfile::TempDir,
    _theme: crate::theme_snapshot::ThemeGuard,
}

fn crew_page_harness(label: &str) -> CrewPageHarness {
    use crate::theme_snapshot::ThemeGuard;
    use crate::*;
    use gpui::{px, size, TestAppContext, VisualTestContext};
    use runner_daemon::{db, session, shell_path};
    use std::sync::{Arc, RwLock};

    let theme = ThemeGuard::new();
    theme::set_active_variant(theme::ThemeVariant::Carbon);
    let temp = tempfile::tempdir().unwrap();
    let pool = Arc::new(db::open_fixture_pool(&temp.path().join("runner.db")).unwrap());
    let runtime_shell_env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let runtime_discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        pool.clone(),
        temp.path().to_owned(),
        session::SessionManager::new(
            runtime_shell_env.clone(),
            runtime_discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        runtime_shell_env,
        runtime_discovery,
    );
    let mut cx = TestAppContext::single();
    let store = cx.new(|cx| {
        AppStore::new(
            core.clone(),
            None,
            None,
            temp.path().join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    });
    cx.update(|cx| {
        cx.set_global(crate::GlobalAppStore(store.clone()));
        cx.set_global(crate::WindowLayoutCheckpoint::default());
        #[cfg(target_os = "macos")]
        let updater = cx.new(|cx| crate::Updater::new(false, cx));
        #[cfg(any(windows, target_os = "linux"))]
        let updater = cx.new(|cx| crate::Updater::new(false, temp.path().join("updates"), cx));
        cx.set_global(crate::GlobalUpdater(updater));
    });
    let label = label.to_owned();
    let window_store = store.clone();
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            label,
            temp.path().join("logs"),
            None,
            None,
            window_store,
            window,
            cx,
        )
    });
    let visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    CrewPageHarness {
        visual,
        host,
        core,
        store,
        _cx: cx,
        _temp: temp,
        _theme: theme,
    }
}

impl CrewPageHarness {
    fn role(&self, handle: &str, runtime: Runtime) -> Role {
        runner_daemon::ops::role::role_create(
            &self.core,
            runner_daemon::ops::role::CreateRoleInput {
                handle: handle.into(),
                display_name: format!("Role {handle}"),
                runtime,
                command: runtime.to_string(),
                args: Vec::new(),
                working_dir: None,
                system_prompt: Some(format!("You are {handle}.\n\nShip it.")),
                env: Default::default(),
                model: Some("opus".into()),
                effort: Some("high".into()),
                codex_speed: None,
                permission_mode: runner_daemon::router::runtime::PermissionMode::Default,
            },
        )
        .unwrap()
    }

    /// A crew whose slots fill in order from `handles`, the first leading.
    fn crew(&self, name: &str, conventions: Option<&str>, handles: &[&str]) -> String {
        let crew = runner_daemon::ops::crew::crew_create(
            &self.core,
            runner_daemon::ops::crew::CreateCrewInput {
                name: name.into(),
                system_prompt_addendum: conventions.map(str::to_owned),
            },
        )
        .unwrap();
        for handle in handles {
            let role = runner_daemon::ops::role::role_get_by_handle(&self.core, handle)
                .unwrap_or_else(|_| self.role(handle, Runtime::Codex));
            runner_daemon::ops::slot::slot_create(
                &self.core,
                runner_daemon::ops::slot::CreateSlotInput {
                    crew_id: crew.id.clone(),
                    role_id: role.id,
                    slot_handle: (*handle).into(),
                    runtime_override: None,
                    model_override: None,
                },
            )
            .unwrap();
        }
        crew.id
    }

    fn open_crew(&mut self, crew_id: &str) {
        let crew_id = crew_id.to_owned();
        self.host
            .update(&mut self.visual, |root, window, cx| {
                root.open_crew_editor(crew_id, window, cx)
            })
            .unwrap();
        self.visual.run_until_parked();
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self
            .visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not on screen"));
        self.visual
            .simulate_click(bounds.center(), gpui::Modifiers::default());
        self.visual.run_until_parked();
    }

    fn read<T>(&mut self, read: impl FnOnce(&crate::NativeRoot) -> T) -> T {
        self.host
            .update(&mut self.visual, |root, _, _| read(root))
            .unwrap()
    }

    fn update<T>(
        &mut self,
        update: impl FnOnce(&mut crate::NativeRoot, &mut Window, &mut Context<crate::NativeRoot>) -> T,
    ) -> T {
        let result = self.host.update(&mut self.visual, update).unwrap();
        self.visual.run_until_parked();
        result
    }

    fn slots(&self, crew_id: &str) -> Vec<SlotWithRole> {
        runner_daemon::ops::slot::slot_list(&self.core, crew_id).unwrap()
    }

    fn popup_slot(&mut self) -> Option<String> {
        self.read(|root| {
            root.crew_surfaces
                .editor
                .popup
                .as_ref()
                .map(|popup| popup.slot_id.clone())
        })
    }
}

#[test]
fn crew_page_columns_split_wide_and_stack_at_the_minimum_width() {
    use gpui::{px, size};

    let mut page = crew_page_harness("crew-page-layout");
    let crew = page.crew(
        "Peer coding crew",
        Some(&"This crew works as a two-person coding loop.\n\n".repeat(30)),
        &["lead", "implementer", "coder-codex", "reviewer", "notes"],
    );
    page.open_crew(&crew);
    // 640 wide is the smallest window Runner restores to.
    for width in [640., 900., 1100., 1440.] {
        page.visual.simulate_resize(size(px(width), px(900.)));
        page.visual.run_until_parked();
        let scroll = page.visual.debug_bounds("CREW_EDITOR_SCROLL").unwrap();
        let container = page.visual.debug_bounds("CREW_EDITOR_CONTAINER").unwrap();
        let header = page.visual.debug_bounds("CREW_EDITOR_HEADER").unwrap();
        let profile = page.visual.debug_bounds("CREW_PAGE_PROFILE").unwrap();
        let cards = page.visual.debug_bounds("CREW_PAGE_CARDS").unwrap();
        let left_slack = container.left() - scroll.left();
        let right_slack = scroll.right() - container.right();
        assert!(
            (left_slack - right_slack).abs() <= px(1.),
            "{width}: container is off-centre, slack {left_slack:?} vs {right_slack:?}"
        );
        for (name, bounds) in [("profile", profile), ("cards", cards)] {
            assert!(
                bounds.left() >= header.left() - px(1.)
                    && bounds.right() <= header.right() + px(1.),
                "{width}: {name} {bounds:?} leaves the page {header:?}"
            );
        }
        if width >= 1100. {
            assert!(
                profile.right() + px(1.) < cards.left(),
                "{width}: the cards should sit beside the profile, {profile:?} vs {cards:?}"
            );
            assert_eq!(profile.top(), cards.top(), "{width}: columns share a top");
        }
        let actions = page.visual.debug_bounds("CREW_PAGE_ACTIONS").unwrap();
        assert!(
            actions.size.width <= px(PROFILE_COLUMN_WIDTH + 1.),
            "{width}: Start mission and Edit keep the column's width: {actions:?}"
        );
        if width >= 1100. {
            assert!(
                (profile.size.width - px(PROFILE_COLUMN_WIDTH)).abs() <= px(1.),
                "{width}: the profile keeps its fixed column beside the cards: {profile:?}"
            );
        }
        if width <= 640. {
            assert!(
                cards.top() >= profile.bottom(),
                "{width}: the cards should wrap under the profile, {profile:?} vs {cards:?}"
            );
        }
        if cards.top() >= profile.bottom() {
            let row = page.visual.debug_bounds("CREW_SLOT_ROW").unwrap();
            assert!(
                (profile.size.width - cards.size.width).abs() <= px(1.),
                "{width}: a stacked profile spans the page like the cards: {profile:?} vs {cards:?}"
            );
            assert!(
                (row.right() - profile.right()).abs() <= px(1.),
                "{width}: a stacked slot row spans the page: {row:?} in {profile:?}"
            );
        }
    }
    assert!(page.visual.debug_bounds("CREW_SLOT_LEGEND").is_none());
}

#[test]
fn clicking_a_slot_opens_its_popup_and_esc_or_a_click_outside_closes_it() {
    use gpui::{point, px};

    let mut page = crew_page_harness("crew-slot-popup");
    let crew = page.crew("Pair", None, &["lead", "reviewer"]);
    page.open_crew(&crew);
    let lead = page.slots(&crew)[0].slot.id.clone();
    let row = page.visual.debug_bounds("CREW_SLOT_ROW").unwrap();
    page.click("CREW_SLOT_ROW");
    assert_eq!(page.popup_slot(), Some(lead.clone()));
    let popup = page.visual.debug_bounds("CREW_SLOT_POPUP").unwrap();
    assert!(
        popup.left() >= row.right(),
        "the popup opens beside its row: {popup:?} vs {row:?}"
    );

    page.visual.simulate_keystrokes("escape");
    page.visual.run_until_parked();
    assert_eq!(page.popup_slot(), None, "Esc closes the popup");

    page.click("CREW_SLOT_ROW");
    assert_eq!(page.popup_slot(), Some(lead));
    page.visual
        .simulate_click(point(px(1400.), px(880.)), gpui::Modifiers::default());
    page.visual.run_until_parked();
    assert_eq!(page.popup_slot(), None, "a click outside closes the popup");
}

#[test]
fn an_override_saves_to_the_slot_only_and_reset_restores_the_role() {
    let mut page = crew_page_harness("crew-slot-override");
    let crew = page.crew("Pair", None, &["lead", "reviewer"]);
    page.open_crew(&crew);
    page.click("CREW_SLOT_ROW");
    page.click("CREW_SLOT_EDIT_OVERRIDES");
    let (model, effort) = page.read(|root| {
        let form = root
            .crew_surfaces
            .editor
            .popup
            .as_ref()
            .unwrap()
            .edit
            .as_ref()
            .unwrap();
        (form.model.clone(), form.effort.clone())
    });
    assert_eq!(effort, "", "an unset effort inherits");
    page.update(|_, _, cx| model.update(cx, |input, cx| input.set_text("sonnet", cx)));
    page.click("CREW_SLOT_OVERRIDE_SAVE");

    let slot = page.slots(&crew)[0].clone();
    assert_eq!(slot.slot.model_override.as_deref(), Some("sonnet"));
    assert_eq!(slot.slot.runtime_override, None);
    assert_eq!(slot.slot.effort_override, None);
    let role = runner_daemon::ops::role::role_get_by_handle(&page.core, "lead").unwrap();
    assert_eq!(
        role.model.as_deref(),
        Some("opus"),
        "the role never changes"
    );
    assert!(
        page.read(|root| root
            .crew_surfaces
            .editor
            .popup
            .as_ref()
            .unwrap()
            .edit
            .is_none()),
        "saving returns the popup to its summary"
    );
    assert!(page.visual.debug_bounds("CREW_SLOT_LEGEND").is_some());

    page.click("CREW_SLOT_EDIT_OVERRIDES");
    page.click("SLOT_RESET_MODEL");
    page.click("CREW_SLOT_OVERRIDE_SAVE");
    let slot = page.slots(&crew)[0].clone();
    assert_eq!(
        slot.slot.model_override, None,
        "Reset restores the role's model"
    );
    assert_eq!(
        runner_daemon::ops::role::role_get_by_handle(&page.core, "lead")
            .unwrap()
            .model
            .as_deref(),
        Some("opus")
    );
}

#[test]
fn codex_slot_speed_edit_shows_credit_note_saves_and_resets() {
    let mut page = crew_page_harness("crew-slot-speed");
    let crew = page.crew("Speed", None, &["coder"]);
    page.open_crew(&crew);
    page.click("CREW_SLOT_ROW");
    page.click("CREW_SLOT_EDIT_OVERRIDES");
    assert!(page.visual.debug_bounds("CREW_SLOT_SPEED_EDIT").is_some());
    page.click("CREW_SLOT_SPEED_EDIT");
    page.click("STYLED_SELECT_OPTION_2");
    assert!(page.visual.debug_bounds("CREW_SLOT_SPEED_NOTE").is_some());
    page.click("CREW_SLOT_OVERRIDE_SAVE");
    assert_eq!(
        page.slots(&crew)[0].slot.codex_speed_override,
        Some(CodexSpeed::Fast)
    );
    assert!(page.visual.debug_bounds("CREW_SLOT_SPEED_ROW").is_some());
    assert_eq!(
        runner_daemon::ops::role::role_get_by_handle(&page.core, "coder")
            .unwrap()
            .codex_speed,
        None
    );
    assert!(page.visual.debug_bounds("CREW_SLOT_SPEED_VIEW").is_some());
    assert!(page
        .visual
        .debug_bounds("CREW_SLOT_SPEED_VIEW_NOTE")
        .is_some());

    page.click("CREW_SLOT_EDIT_OVERRIDES");
    page.click("SLOT_RESET_SPEED");
    page.click("CREW_SLOT_OVERRIDE_SAVE");
    assert_eq!(page.slots(&crew)[0].slot.codex_speed_override, None);
    assert_eq!(
        page.read(|root| root.crew_surfaces.editor.slots[0].slot.codex_speed_override),
        None
    );

    page.click("CREW_SLOT_EDIT_OVERRIDES");
    page.update(|root, _, cx| root.select_slot_override_speed("fast", cx));
    page.update(|root, _, cx| root.select_slot_override_runtime("claude-code".into(), cx));
    assert_eq!(
        page.read(|root| root
            .crew_surfaces
            .editor
            .popup
            .as_ref()
            .unwrap()
            .edit
            .as_ref()
            .unwrap()
            .speed),
        None
    );
    page.click("CREW_SLOT_OVERRIDE_SAVE");
    assert_eq!(page.slots(&crew)[0].slot.codex_speed_override, None);
}

#[test]
fn mission_slot_runtime_menu_selection_does_not_reenter_the_select() {
    let mut page = crew_page_harness("crew-slot-runtime-menu");
    let crew = page.crew("Runtime", None, &["coder"]);
    page.open_crew(&crew);
    page.click("CREW_SLOT_ROW");
    page.click("CREW_SLOT_EDIT_OVERRIDES");
    page.click("CREW_SLOT_RUNTIME_EDIT");
    page.click("STYLED_SELECT_OPTION_1");
    assert!(page.read(|root| root
        .crew_surfaces
        .editor
        .popup
        .as_ref()
        .unwrap()
        .edit
        .as_ref()
        .unwrap()
        .runtime
        .is_some()));
}

#[test]
fn non_codex_slot_override_hides_speed() {
    let mut page = crew_page_harness("crew-slot-no-speed");
    page.role("claude", Runtime::ClaudeCode);
    let crew = page.crew("Claude", None, &["claude"]);
    page.open_crew(&crew);
    page.click("CREW_SLOT_ROW");
    page.click("CREW_SLOT_EDIT_OVERRIDES");
    assert!(page.visual.debug_bounds("CREW_SLOT_SPEED_EDIT").is_none());
}

#[test]
fn antigravity_slot_override_follows_effective_model_efforts() {
    let mut page = crew_page_harness("crew-slot-antigravity-efforts");
    let blank_role = page.role("agy-blank", Runtime::Antigravity);
    runner_daemon::ops::role::role_update(
        &page.core,
        &blank_role.id,
        runner_daemon::ops::role::UpdateRoleInput {
            model: Some(None),
            effort: Some(None),
            ..Default::default()
        },
    )
    .unwrap();
    let hydrogen_role = page.role("agy-hydrogen", Runtime::Antigravity);
    runner_daemon::ops::role::role_update(
        &page.core,
        &hydrogen_role.id,
        runner_daemon::ops::role::UpdateRoleInput {
            model: Some(Some("gemini-4-hydrogen".into())),
            effort: Some(Some("high".into())),
            ..Default::default()
        },
    )
    .unwrap();
    let crew = page.crew("AgyPair", None, &["agy-blank", "agy-hydrogen"]);
    page.open_crew(&crew);

    // Slot inheriting a blank Antigravity role model disables effort override until a model is set.
    let slots = page.slots(&crew);
    let blank_slot = slots[0].slot.id.clone();
    let hydrogen_slot = slots[1].slot.id.clone();
    page.update(|root, window, cx| {
        root.toggle_slot_popup(blank_slot, gpui::Bounds::default(), window, cx)
    });
    page.update(|_, _, cx| cx.notify());
    page.click("CREW_SLOT_EDIT_OVERRIDES");
    let (model, blank_disabled) = page
        .host
        .update(&mut page.visual, |root, _, cx| {
            let form = root
                .crew_surfaces
                .editor
                .popup
                .as_ref()
                .unwrap()
                .edit
                .as_ref()
                .unwrap();
            (
                form.model.clone(),
                form.effort_select.read(cx).is_disabled(),
            )
        })
        .unwrap();
    assert!(blank_disabled);

    page.update(|_, _, cx| model.update(cx, |input, cx| input.set_text("gemini-4-hydrogen", cx)));
    page.visual.run_until_parked();
    let with_model_disabled = page
        .host
        .update(&mut page.visual, |root, _, cx| {
            root.crew_surfaces
                .editor
                .popup
                .as_ref()
                .unwrap()
                .edit
                .as_ref()
                .unwrap()
                .effort_select
                .read(cx)
                .is_disabled()
        })
        .unwrap();
    assert!(!with_model_disabled);

    // Selecting xhigh on gemini-4-hydrogen and switching to a model that drops or disables
    // it clears form.effort and updates disabled state and saved slot_override.
    for (target_model, expected_disabled) in [
        ("gemini-4-carbon", false),
        ("gemini-4-hydrogen-low", true),
        ("gemini-pro-orchestrator", true),
        ("", true),
    ] {
        page.update(|_, _, cx| {
            model.update(cx, |input, cx| input.set_text("gemini-4-hydrogen", cx))
        });
        page.visual.run_until_parked();
        page.click("STYLED_SELECT_slot-override-effort");
        page.click("STYLED_SELECT_OPTION_4");
        assert_eq!(
            page.read(|root| root
                .crew_surfaces
                .editor
                .popup
                .as_ref()
                .unwrap()
                .edit
                .as_ref()
                .unwrap()
                .effort
                .clone()),
            "xhigh"
        );
        page.update(|_, _, cx| model.update(cx, |input, cx| input.set_text(target_model, cx)));
        page.visual.run_until_parked();
        let (effort, selected, disabled) = page
            .host
            .update(&mut page.visual, |root, _, cx| {
                let form = root
                    .crew_surfaces
                    .editor
                    .popup
                    .as_ref()
                    .unwrap()
                    .edit
                    .as_ref()
                    .unwrap();
                (
                    form.effort.clone(),
                    form.effort_select
                        .read(cx)
                        .selected()
                        .unwrap()
                        .value
                        .clone(),
                    form.effort_select.read(cx).is_disabled(),
                )
            })
            .unwrap();
        assert_eq!(effort, "", "target={target_model}");
        assert_eq!(selected, "", "target={target_model}");
        assert_eq!(disabled, expected_disabled, "target={target_model}");
    }

    page.click("CREW_SLOT_OVERRIDE_SAVE");
    let saved_blank = page.slots(&crew)[0].clone();
    assert_eq!(saved_blank.slot.model_override, None);
    assert_eq!(saved_blank.slot.effort_override, None);

    // Save gemini-4-carbon with high override, then verify xhigh on inherited hydrogen clears
    // cleanly if reset via model override.
    page.update(|root, window, cx| {
        root.toggle_slot_popup(hydrogen_slot.clone(), gpui::Bounds::default(), window, cx)
    });
    page.update(|_, _, cx| cx.notify());
    page.click("CREW_SLOT_EDIT_OVERRIDES");
    let inherited_disabled = page
        .host
        .update(&mut page.visual, |root, _, cx| {
            root.crew_surfaces
                .editor
                .popup
                .as_ref()
                .unwrap()
                .edit
                .as_ref()
                .unwrap()
                .effort_select
                .read(cx)
                .is_disabled()
        })
        .unwrap();
    assert!(!inherited_disabled);
    page.click("STYLED_SELECT_slot-override-effort");
    page.click("STYLED_SELECT_OPTION_4");
    page.click("CREW_SLOT_OVERRIDE_SAVE");
    let saved_inherited = page.slots(&crew)[1].clone();
    assert_eq!(saved_inherited.slot.model_override, None);
    assert_eq!(
        saved_inherited.slot.effort_override.as_deref(),
        Some("xhigh")
    );
}

#[test]
fn popup_has_no_lead_action_and_remove_targets_its_slot() {
    use gpui::Bounds;

    let mut page = crew_page_harness("crew-slot-actions");
    let crew = page.crew("Pair", None, &["lead", "reviewer"]);
    page.open_crew(&crew);
    let reviewer = page.slots(&crew)[1].slot.id.clone();
    let open = reviewer.clone();
    page.update(|root, window, cx| root.toggle_slot_popup(open, Bounds::default(), window, cx));
    // The row measures itself as it draws; one more frame puts the popup beside it.
    page.update(|_, _, cx| cx.notify());
    assert!(page.visual.debug_bounds("CREW_SLOT_SET_LEAD").is_none());
    page.click("CREW_SLOT_REMOVE");
    assert_eq!(page.popup_slot(), None);
    assert_eq!(
        page.read(|root| {
            root.crew_surfaces
                .slot_remove_confirm
                .as_ref()
                .map(|confirm| confirm.slot.slot.id.clone())
        }),
        Some(reviewer),
        "Remove asks first"
    );
}

#[test]
fn reorder_still_saves_through_slot_reorder() {
    let mut page = crew_page_harness("crew-slot-reorder");
    let crew = page.crew("Trio", None, &["lead", "coder", "reviewer"]);
    page.open_crew(&crew);
    let lead = page.slots(&crew)[0].slot.id.clone();
    page.update(|root, _, cx| root.commit_slot_reorder(&lead, 2, cx));
    let order = page
        .slots(&crew)
        .into_iter()
        .map(|slot| slot.slot.slot_handle)
        .collect::<Vec<_>>();
    assert_eq!(order, ["coder", "reviewer", "lead"]);
    assert!(page.slots(&crew).iter().all(|slot| !slot.slot.lead));
}

#[test]
fn edit_in_place_saves_name_and_conventions_together_and_cancel_discards() {
    let mut page = crew_page_harness("crew-edit-in-place");
    let crew = page.crew("Pair", Some("Old conventions."), &["lead"]);
    page.open_crew(&crew);
    page.click("CREW_EDIT");
    assert!(page.visual.debug_bounds("CREW_EDIT_IN_PLACE").is_some());
    assert!(page.visual.debug_bounds("CREW_EDITING_TAG").is_some());
    assert!(page
        .visual
        .debug_bounds("CREW_CONVENTIONS_EDITOR")
        .is_some());
    assert!(page.visual.debug_bounds("CREW_EDIT_DIRTY").is_none());
    let clean_slot = page.visual.debug_bounds("CREW_SLOT_ROW").unwrap();
    let (name, conventions) = page.read(|root| {
        let form = root.crew_surfaces.editor.edit.as_ref().unwrap();
        (form.name.clone(), form.conventions.clone())
    });
    page.update(|_, _, cx| {
        name.update(cx, |input, cx| input.set_text("Release crew", cx));
        conventions.update(cx, |input, cx| {
            input.set_text("## Branch\n\nOne branch.", cx)
        });
    });
    assert!(page.visual.debug_bounds("CREW_EDIT_DIRTY").is_some());
    assert_eq!(
        page.visual.debug_bounds("CREW_SLOT_ROW").unwrap().top(),
        clean_slot.top(),
        "the unsaved note appears in reserved space; the slots below never move"
    );
    page.click("CREW_EDIT_SAVE");
    let saved = runner_daemon::ops::crew::crew_get(&page.core, &crew).unwrap();
    assert_eq!(saved.name, "Release crew");
    assert_eq!(
        saved.system_prompt_addendum.as_deref(),
        Some("## Branch\n\nOne branch.")
    );
    assert!(page.read(|root| root.crew_surfaces.editor.edit.is_none()));

    page.click("CREW_EDIT");
    let name = page.read(|root| {
        root.crew_surfaces
            .editor
            .edit
            .as_ref()
            .unwrap()
            .name
            .clone()
    });
    page.update(|_, _, cx| name.update(cx, |input, cx| input.set_text("Draft", cx)));
    page.click("CREW_EDIT_CANCEL");
    assert!(page.read(|root| root.crew_surfaces.editor.edit.is_none()));
    assert_eq!(
        runner_daemon::ops::crew::crew_get(&page.core, &crew)
            .unwrap()
            .name,
        "Release crew",
        "Cancel writes nothing"
    );
}

#[test]
fn the_missions_card_shows_four_expands_in_place_and_collapses_for_another_crew() {
    let mut page = crew_page_harness("crew-missions-card");
    let crew = page.crew("Release crew", None, &["lead"]);
    let other = page.crew("Other crew", None, &["reviewer"]);
    let missions = (1..=6)
        .map(|day| {
            summary(mission(
                &format!("m{day}"),
                &crew,
                MissionStatus::Completed,
                Utc.with_ymd_and_hms(2026, 9, day, 10, 0, 0).unwrap(),
                Some(20),
            ))
        })
        .collect::<Vec<_>>();
    let store = page.store.clone();
    page.update(|_, _, cx| store.update(cx, |store, _| store.missions = missions));
    page.open_crew(&crew);
    assert!(!page.read(|root| root.crew_surfaces.editor.missions_expanded));
    let collapsed = page.visual.debug_bounds("CREW_MISSION_ROWS").unwrap();
    page.click("CREW_MISSIONS_TOGGLE");
    assert!(page.read(|root| root.crew_surfaces.editor.missions_expanded));
    let expanded = page.visual.debug_bounds("CREW_MISSION_ROWS").unwrap();
    let row = collapsed.size.height / 4.;
    assert!(
        (expanded.size.height - row * 6.).abs() <= gpui::px(2.),
        "six rows expanded from four: {collapsed:?} vs {expanded:?}"
    );
    page.click("CREW_MISSIONS_TOGGLE");
    assert!(!page.read(|root| root.crew_surfaces.editor.missions_expanded));

    page.click("CREW_MISSIONS_TOGGLE");
    page.open_crew(&other);
    page.open_crew(&crew);
    assert!(
        !page.read(|root| root.crew_surfaces.editor.missions_expanded),
        "the card collapses whenever a crew opens"
    );
}

#[test]
fn crews_sidebar_view_filters_pages_shows_menus_and_breadcrumb_switches_back() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use crate::surfaces::AppRoute;
    use gpui::{px, size};

    let mut page = crew_page_harness("crews-sidebar-view");
    let mut created_ids = Vec::new();
    for index in 0..12 {
        created_ids.push(page.crew(
            &format!("Crew {index:02}"),
            None,
            &[&format!("coder-{index}"), &format!("reviewer-{index}")],
        ));
    }
    // Use a short viewport first so page 1 genuinely overflows past LOAD_MORE_THRESHOLD and stays
    // paged until scrolled into threshold, then widen to a tall viewport for menus and search.
    page.visual.simulate_resize(size(px(1100.), px(340.)));
    let initial_route = page.read(|root| root.route.clone());
    page.update(|root, window, cx| {
        root.set_sidebar_collapsed(false, false, cx);
        root.select_sidebar_view(SidebarSelection::Crews, window, cx);
    });
    page.visual.run_until_parked();

    // Switching sidebar to Crews does not change the open main route.
    assert_eq!(page.read(|root| root.route.clone()), initial_route);
    assert!(page.visual.debug_bounds("SIDEBAR_CREWS_VIEW").is_some());
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_ADD").is_some());
    let total = page.read(|root| root.crew_surfaces.list.total_count);
    assert!(total >= 12);
    assert_eq!(
        page.read(|root| root.crew_surfaces.list.items.len()),
        runner_app::ui::list::DEFAULT_PAGE_SIZE
    );
    let max_y = page.read(|root| f32::from(root.crew_surfaces.scroll.max_offset().y));
    assert!(
        max_y > 120.,
        "short viewport must overflow past LOAD_MORE_THRESHOLD, got {max_y}"
    );
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_some());
    assert!(page
        .visual
        .debug_bounds("SIDEBAR_TEAM_LOAD_MORE_IDLE")
        .is_some());
    assert!(page
        .visual
        .debug_bounds("SIDEBAR_TEAM_LOAD_MORE_LOADING")
        .is_none());

    // Scrolling into the bottom threshold appends the second page.
    let scroll_bounds = page.visual.debug_bounds("SIDEBAR_TEAM_SCROLL").unwrap();
    page.visual.simulate_event(gpui::ScrollEvent {
        position: scroll_bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-max_y))),
        ..Default::default()
    });
    page.visual.run_until_parked();
    assert_eq!(page.read(|root| root.crew_surfaces.list.items.len()), total);
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_none());

    page.visual.simulate_resize(size(px(1100.), px(900.)));
    page.visual.run_until_parked();

    // + menu offers New crew, Import template…, and Browse sample crews.
    page.click("SIDEBAR_TEAM_ADD");
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_ADD_MENU").is_some());
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_ADD_NEW").is_some());
    assert!(page
        .visual
        .debug_bounds("SIDEBAR_TEAM_ADD_IMPORT")
        .is_some());
    assert!(page
        .visual
        .debug_bounds("SIDEBAR_TEAM_ADD_SAMPLES")
        .is_some());
    page.visual.simulate_keystrokes("escape");
    page.visual.run_until_parked();
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_ADD_MENU").is_none());

    // Debounced filtering narrows to matching crews, and zero-match offers Clear search.
    page.update(|root, _, cx| {
        root.crew_surfaces
            .search
            .update(cx, |search, cx| search.set_value("Crew 05", cx));
    });
    page._cx
        .background_executor
        .advance_clock(std::time::Duration::from_millis(
            crate::list_controls::LIST_QUERY_DEBOUNCE_MS,
        ));
    page.visual.run_until_parked();
    assert_eq!(page.read(|root| root.crew_surfaces.list.items.len()), 1);

    page.update(|root, _, cx| {
        root.crew_surfaces
            .search
            .update(cx, |search, cx| search.set_value("no-such-crew-xyz", cx));
    });
    page._cx
        .background_executor
        .advance_clock(std::time::Duration::from_millis(
            crate::list_controls::LIST_QUERY_DEBOUNCE_MS,
        ));
    page.visual.run_until_parked();
    assert!(page
        .visual
        .debug_bounds("SIDEBAR_TEAM_NO_MATCHES")
        .is_some());
    page.click("SIDEBAR_TEAM_CLEAR_SEARCH");
    page._cx
        .background_executor
        .advance_clock(std::time::Duration::from_millis(
            crate::list_controls::LIST_QUERY_DEBOUNCE_MS,
        ));
    page.visual.run_until_parked();
    assert!(page
        .visual
        .debug_bounds("SIDEBAR_TEAM_NO_MATCHES")
        .is_none());
    assert_eq!(
        page.read(|root| root.crew_surfaces.list.items.len()),
        total,
        "clearing search in a tall viewport must auto-load all remaining pages"
    );

    // Right-clicking a crew row opens its context menu (Start mission, Export template…, Delete crew).
    let target_id = page.read(|root| root.crew_surfaces.list.items[0].id().to_owned());
    let row_sel: &'static str = Box::leak(format!("SIDEBAR_CREW_ROW:{target_id}").into_boxed_str());
    let row_bounds = page.visual.debug_bounds(row_sel).unwrap();
    page.visual.simulate_mouse_down(
        row_bounds.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    page.visual.run_until_parked();
    assert!(page.read(|root| root.crew_surfaces.context_menu.is_some()));
    page.visual.simulate_keystrokes("escape");
    page.visual.run_until_parked();
    assert!(page.read(|root| root.crew_surfaces.context_menu.is_none()));

    // Selecting a crew row opens CrewEditor unchanged; switching sidebar away and clicking the
    // Crews breadcrumb switches the sidebar back to Crews (and expands if collapsed).
    page.click(row_sel);
    assert_eq!(
        page.read(|root| root.route.clone()),
        AppRoute::CrewEditor(target_id)
    );
    page.update(|root, window, cx| {
        root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
        root.set_sidebar_collapsed(true, false, cx);
    });
    page.visual.run_until_parked();
    let crumb_click = page.read(|root| root.front_page_sidebar_collapsed());
    assert!(crumb_click);
    page.host
        .update(&mut page.visual, |root, window, cx| {
            root.switch_to_sidebar_team_view(SidebarSelection::Crews, window, cx);
        })
        .unwrap();
    page.visual.run_until_parked();
    assert!(!page.read(|root| root.front_page_sidebar_collapsed()));
    assert_eq!(
        page.host
            .read_with(&page.visual, |root, cx| root
                .front_page_sidebar()
                .read(cx)
                .sidebar_selection(cx))
            .unwrap(),
        SidebarSelection::Crews
    );
}

#[test]
fn a_same_runtime_pin_shows_as_an_override_survives_an_edit_and_resets() {
    let mut page = crew_page_harness("crew-slot-pin");
    let crew = page.crew("Solo", None, &[]);
    let role = page.role("pin-coder", Runtime::Codex);
    runner_daemon::ops::slot::slot_create(
        &page.core,
        runner_daemon::ops::slot::CreateSlotInput {
            crew_id: crew.clone(),
            role_id: role.id,
            slot_handle: "pin-coder".into(),
            runtime_override: Some(Runtime::Codex),
            model_override: None,
        },
    )
    .unwrap();
    page.open_crew(&crew);
    assert!(
        page.visual.debug_bounds("CREW_SLOT_LEGEND").is_some(),
        "the pin reads as an override"
    );
    page.click("CREW_SLOT_ROW");
    page.click("CREW_SLOT_EDIT_OVERRIDES");
    assert!(page.visual.debug_bounds("SLOT_RESET_RUNTIME").is_some());
    page.click("CREW_SLOT_OVERRIDE_SAVE");
    assert_eq!(
        page.slots(&crew)[0].slot.runtime_override.as_deref(),
        Some("codex"),
        "saving without touching the runtime keeps the pin"
    );

    page.click("CREW_SLOT_EDIT_OVERRIDES");
    page.click("SLOT_RESET_RUNTIME");
    page.click("CREW_SLOT_OVERRIDE_SAVE");
    assert_eq!(
        page.slots(&crew)[0].slot.runtime_override,
        None,
        "Reset clears the pin"
    );
}

#[test]
fn the_popups_text_actions_answer_enter_and_space() {
    use crate::surfaces::AppRoute;
    use gpui::Bounds;

    let mut page = crew_page_harness("crew-slot-keys");
    let crew = page.crew("Pair", None, &["lead", "reviewer"]);
    page.open_crew(&crew);
    let slots = page.slots(&crew);
    let (lead, reviewer) = (slots[0].slot.id.clone(), slots[1].slot.id.clone());
    let open = |page: &mut CrewPageHarness, slot_id: &str| {
        let slot_id = slot_id.to_owned();
        page.update(|root, window, cx| {
            root.toggle_slot_popup(slot_id, Bounds::default(), window, cx)
        });
        // The row measures itself as it draws; one more frame puts the popup beside it.
        page.update(|_, _, cx| cx.notify());
    };
    let press = |page: &mut CrewPageHarness, focus: fn(&SlotPopup) -> FocusHandle, key: &str| {
        page.update(|root, window, cx| {
            focus(root.crew_surfaces.editor.popup.as_ref().unwrap()).focus(window, cx)
        });
        page.visual.simulate_keystrokes(key);
        page.visual.run_until_parked();
    };

    open(&mut page, &reviewer);
    press(&mut page, |popup| popup.remove_focus.clone(), "enter");
    assert_eq!(
        page.read(|root| {
            root.crew_surfaces
                .slot_remove_confirm
                .as_ref()
                .map(|confirm| confirm.slot.slot.id.clone())
        }),
        Some(reviewer),
        "Enter on Remove asks to remove the slot"
    );
    page.update(|root, _, _| root.crew_surfaces.slot_remove_confirm = None);

    open(&mut page, &lead);
    page.click("CREW_SLOT_EDIT_OVERRIDES");
    let model = page.read(|root| {
        let popup = root.crew_surfaces.editor.popup.as_ref().unwrap();
        popup.edit.as_ref().unwrap().model.clone()
    });
    page.update(|_, _, cx| model.update(cx, |input, cx| input.set_text("sonnet", cx)));
    press(
        &mut page,
        |popup| popup.edit.as_ref().unwrap().reset_focus[1].clone(),
        "space",
    );
    assert_eq!(
        page.update(|_, _, cx| model.read(cx).text().to_owned()),
        "",
        "Space on Reset clears the model override"
    );

    page.update(|root, _, cx| {
        root.crew_surfaces.editor.popup.as_mut().unwrap().edit = None;
        cx.notify();
    });
    press(&mut page, |popup| popup.open_role_focus.clone(), "enter");
    assert_eq!(
        page.read(|root| root.route.clone()),
        AppRoute::RoleDetail("lead".into()),
        "Enter on Open role opens the role"
    );
}

#[test]
fn the_edit_popup_fits_the_minimum_window_and_its_footer_stays_reachable() {
    use gpui::{px, size};

    let mut page = crew_page_harness("crew-slot-popup-min");
    let crew = page.crew("Pair", None, &["lead", "reviewer"]);
    page.open_crew(&crew);
    // Runner's smallest window.
    page.visual.simulate_resize(size(px(640.), px(480.)));
    page.visual.run_until_parked();
    page.click("CREW_SLOT_ROW");
    page.click("CREW_SLOT_EDIT_OVERRIDES");
    let model = page.read(|root| {
        let popup = root.crew_surfaces.editor.popup.as_ref().unwrap();
        popup.edit.as_ref().unwrap().model.clone()
    });
    // A different runtime adds its note, the tallest setup the popup shows.
    page.update(|root, _, cx| root.select_slot_override_runtime("claude-code".into(), cx));
    page.update(|_, _, cx| model.update(cx, |input, cx| input.set_text("sonnet", cx)));
    let popup = page.visual.debug_bounds("CREW_SLOT_POPUP").unwrap();
    let body = page.visual.debug_bounds("CREW_SLOT_POPUP_BODY").unwrap();
    let save = page.visual.debug_bounds("CREW_SLOT_OVERRIDE_SAVE").unwrap();
    assert!(
        popup.top() >= px(0.) && popup.bottom() <= px(480.),
        "the popup stays inside the window: {popup:?}"
    );
    assert!(
        save.top() >= popup.top() && save.bottom() <= popup.bottom(),
        "Save stays on screen: {save:?} in {popup:?}"
    );
    assert!(
        body.size.height < popup.size.height,
        "the setup scrolls between the header and footer: {body:?} in {popup:?}"
    );
    page.click("CREW_SLOT_OVERRIDE_SAVE");
    let slot = page.slots(&crew)[0].clone();
    assert_eq!(slot.slot.runtime_override.as_deref(), Some("claude-code"));
    assert_eq!(slot.slot.model_override.as_deref(), Some("sonnet"));
}

#[test]
fn a_lowercased_handle_undoes_to_before_the_keystroke_and_redoes() {
    let mut page = crew_page_harness("crew-add-slot-undo");
    let crew = page.crew("Pair", None, &["lead", "reviewer"]);
    page.open_crew(&crew);
    page.update(|root, window, cx| root.open_add_slot(window, cx));
    let handle = page.read(|root| {
        root.crew_surfaces
            .add_slot
            .as_ref()
            .unwrap()
            .slot_handle
            .clone()
    });
    let text =
        |page: &mut CrewPageHarness| page.update(|_, _, cx| handle.read(cx).text().to_owned());
    let suggested = text(&mut page);
    page.update(|_, window, cx| handle.read(cx).focus_handle().focus(window, cx));

    page.visual.simulate_input("A");
    page.visual.run_until_parked();
    assert_eq!(text(&mut page), format!("{suggested}a"));

    let (undo, redo) = if cfg!(any(windows, target_os = "linux")) {
        ("ctrl-z", "ctrl-y")
    } else {
        ("cmd-z", "cmd-shift-z")
    };
    page.visual.simulate_keystrokes(undo);
    page.visual.run_until_parked();
    assert_eq!(
        text(&mut page),
        suggested,
        "one undo takes back the keystroke"
    );
    page.visual.simulate_keystrokes(redo);
    page.visual.run_until_parked();
    assert_eq!(text(&mut page), format!("{suggested}a"));
}

#[test]
fn new_crew_entry_points_use_a_page_and_cancel_returns_to_previous_route() {
    use crate::app_settings::SidebarSelection;
    use crate::surfaces::AppRoute;
    for via_empty in [false, true] {
        let mut page = crew_page_harness("new-crew-entry");
        let initial_route = page.read(|root| root.route.clone());
        page.update(|root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Crews, window, cx)
        });
        let count = runner_daemon::ops::crew::crew_list(&page.core, 1, 20, "")
            .unwrap()
            .total_count;
        if via_empty {
            page.update(|root, _, cx| {
                let list = &mut root.crew_surfaces.list;
                list.items.clear();
                list.total_count = 0;
                list.filtered_count = 0;
                cx.notify();
            });
            page.click("SIDEBAR_TEAM_EMPTY_NEW");
        } else {
            page.click("SIDEBAR_TEAM_ADD");
            page.click("SIDEBAR_TEAM_ADD_NEW");
        }
        assert_eq!(page.read(|root| root.route.clone()), AppRoute::NewCrew);
        for selector in [
            "CREW_NEW_TAG",
            "EMPTY_PROFILE_TILE",
            "CREW_EDIT_IN_PLACE",
            "CREW_CONVENTIONS_CARD",
        ] {
            assert!(
                page.visual.debug_bounds(selector).is_some(),
                "missing {selector}"
            );
        }
        assert!(page.visual.debug_bounds("CREW_MISSIONS_CARD").is_none());
        assert!(page.visual.debug_bounds("CREW_DETAILS").is_none());
        assert!(page.visual.debug_bounds("CREW_EDIT_DIRTY").is_none());
        page.update(|root, window, cx| {
            assert!(root.render_crew_overlays(window, cx).is_empty());
            root.open_add_slot(window, cx);
            assert!(root.crew_surfaces.add_slot.is_none());
        });
        page.click("CREW_EDIT_SAVE");
        assert_eq!(
            runner_daemon::ops::crew::crew_list(&page.core, 1, 20, "")
                .unwrap()
                .total_count,
            count
        );
        page.click("CREW_EDIT_CANCEL");
        assert_eq!(page.read(|root| root.route.clone()), initial_route);
    }
}

#[test]
fn new_crew_saves_conventions_opens_view_mode_and_allows_slots() {
    use crate::surfaces::AppRoute;
    let mut page = crew_page_harness("new-crew-submit");
    page.role("new-crew-coder", Runtime::Codex);
    page.update(|root, window, cx| {
        root.open_create_crew(window, cx);
        let form = root.crew_surfaces.create.as_ref().unwrap();
        form.name.update(cx, |input, cx| input.set_text("Pair", cx));
        form.conventions.update(cx, |input, cx| {
            input.set_text("# Reviews\n\nUse the feed.", cx)
        });
    });
    page.click("CREW_EDIT_SAVE");
    let item = runner_daemon::ops::crew::crew_list(&page.core, 1, 20, "")
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.crew.name == "Pair")
        .unwrap();
    let crew = runner_daemon::ops::crew::crew_get(&page.core, &item.crew.id).unwrap();
    assert_eq!(
        crew.system_prompt_addendum.as_deref(),
        Some("# Reviews\n\nUse the feed.")
    );
    assert_eq!(
        page.read(|root| root.route.clone()),
        AppRoute::CrewEditor(crew.id.clone())
    );
    assert!(page.read(
        |root| root.crew_surfaces.create.is_none() && root.crew_surfaces.editor.edit.is_none()
    ));
    page.update(|root, window, cx| root.open_add_slot(window, cx));
    assert!(page.read(|root| root.crew_surfaces.add_slot.is_some()));
}

#[test]
fn crew_edit_tabs_through_actions_slots_and_conventions() {
    let mut page = crew_page_harness("crew-edit-tab-order");
    let crew = page.crew("Pair", Some("Review the diff."), &["lead", "reviewer"]);
    page.open_crew(&crew);
    page.click("CREW_EDIT");
    for index in 0..2 {
        page.visual.simulate_keystrokes("tab");
        page.update(|root, window, _| {
            let form = root.crew_surfaces.editor.edit.as_ref().unwrap();
            assert!(form.action_focus[index].is_focused(window));
        });
    }
    page.visual.simulate_keystrokes("tab");
    let add_slot_focus = page.update(|_, window, cx| window.focused(cx).unwrap());
    let mut slot_focus = Vec::new();
    for _ in 0..2 {
        page.visual.simulate_keystrokes("tab");
        slot_focus.push(page.update(|_, window, cx| window.focused(cx).unwrap()));
    }
    for index in 0..2 {
        page.visual.simulate_keystrokes("tab");
        page.update(|root, window, _| {
            let form = root.crew_surfaces.editor.edit.as_ref().unwrap();
            assert!(form.mode_focus[index].is_focused(window));
        });
    }
    page.visual.simulate_keystrokes("tab");
    page.update(|root, window, cx| {
        let form = root.crew_surfaces.editor.edit.as_ref().unwrap();
        assert!(form.conventions.read(cx).focus_handle().is_focused(window));
    });
    for (index, focus) in slot_focus.iter().enumerate() {
        page.update(|_, window, cx| focus.focus(window, cx));
        page.visual.simulate_keystrokes("enter");
        page.visual.run_until_parked();
        assert_eq!(
            page.popup_slot(),
            Some(page.slots(&crew)[index].slot.id.clone())
        );
        page.visual.simulate_keystrokes("escape");
        page.visual.run_until_parked();
    }
    page.update(|_, window, cx| add_slot_focus.focus(window, cx));
    page.visual.simulate_keystrokes("enter");
    page.visual.run_until_parked();
    assert!(page.read(|root| root.crew_surfaces.add_slot.is_some()));
}

#[test]
fn new_crew_tabs_skip_disabled_create_and_reach_the_breadcrumb() {
    let mut page = crew_page_harness("new-crew-breadcrumb-keyboard");
    page.update(|root, window, cx| root.open_create_crew(window, cx));
    page.visual.simulate_keystrokes("tab");
    page.update(|root, window, _| {
        assert!(root.crew_surfaces.create.as_ref().unwrap().action_focus[1].is_focused(window));
    });
    page.visual.simulate_keystrokes("shift-tab shift-tab enter");
    page.visual.run_until_parked();
    assert_eq!(
        page.host
            .read_with(&page.visual, |root, cx| root
                .front_page_sidebar()
                .read(cx)
                .sidebar_selection(cx))
            .unwrap(),
        crate::app_settings::SidebarSelection::Crews
    );
}

#[test]
fn add_slot_create_role_opens_its_page_and_cancel_returns_to_the_crew() {
    use crate::surfaces::AppRoute;
    let mut page = crew_page_harness("new-role-from-slot");
    let crew = page.crew("Pair", None, &["coder"]);
    page.open_crew(&crew);
    page.update(|root, window, cx| root.open_add_slot(window, cx));
    page.click("ADD_SLOT_CREATE_ROLE");
    assert_eq!(page.read(|root| root.route.clone()), AppRoute::NewRole);
    assert!(page.read(|root| root.crew_surfaces.add_slot.is_none()));
    page.click("ROLE_EDIT_CANCEL");
    assert_eq!(
        page.read(|root| root.route.clone()),
        AppRoute::CrewEditor(crew)
    );
}

#[test]
fn new_crew_layout_fits_the_minimum_window_in_both_themes() {
    let mut page = crew_page_harness("new-crew-small");
    page.update(|root, window, cx| root.open_create_crew(window, cx));
    page.visual
        .simulate_resize(gpui::size(gpui::px(640.), gpui::px(480.)));
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        page.update(|_, _, cx| cx.notify());
        let profile = page.visual.debug_bounds("CREW_PAGE_PROFILE").unwrap();
        let cards = page.visual.debug_bounds("CREW_PAGE_CARDS").unwrap();
        assert!(profile.right() <= gpui::px(640.));
        assert!(cards.right() <= gpui::px(640.));
        assert!(cards.top() >= profile.bottom());
    }
}

#[test]
fn new_crew_enter_is_ime_safe_and_conventions_enter_does_not_submit() {
    use gpui::EntityInputHandler;
    let mut page = crew_page_harness("new-crew-keyboard");
    page.update(|root, window, cx| root.open_create_crew(window, cx));
    page.update(|root, window, cx| {
        root.crew_surfaces
            .create
            .as_ref()
            .unwrap()
            .name
            .update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "Pair", Some(4..4), window, cx)
            });
    });
    page.visual.simulate_keystrokes("enter escape");
    page.visual.run_until_parked();
    assert!(page.read(|root| root.crew_surfaces.create.is_some()));
    page.update(|root, window, cx| {
        let form = root.crew_surfaces.create.as_ref().unwrap();
        form.name.update(cx, |input, cx| {
            input.replace_text_in_range(None, "Keyboard crew", window, cx)
        });
        form.conventions.read(cx).focus_handle().focus(window, cx);
    });
    page.visual.simulate_input("Conventions");
    page.visual.simulate_keystrokes("enter");
    page.visual.run_until_parked();
    assert!(page.read(|root| root.crew_surfaces.create.is_some()));
    page.update(|root, window, cx| {
        root.crew_surfaces
            .create
            .as_ref()
            .unwrap()
            .name
            .read(cx)
            .focus_handle()
            .focus(window, cx)
    });
    page.visual.simulate_keystrokes("enter");
    page.visual.run_until_parked();
    assert!(page.read(|root| matches!(root.route, crate::surfaces::AppRoute::CrewEditor(_))));
}

#[cfg(debug_assertions)]
#[test]
fn existing_crew_validation_follows_language_changes_without_resetting_drafts() {
    use crate::i18n::{testing::with_locale, Language, Locale};
    with_locale(Locale::English, || {
        let mut page = crew_page_harness("crew-validation-locale");
        page.update(|root, window, cx| {
            root.open_create_crew(window, cx);
            root.crew_surfaces
                .create
                .as_ref()
                .unwrap()
                .conventions
                .update(cx, |field, cx| field.set_text("literal {count} 草稿", cx));
            root.submit_create_crew(window, cx);
        });
        let (store, draft) = page.read(|root| {
            (
                root.app_store.clone(),
                root.crew_surfaces
                    .create
                    .as_ref()
                    .unwrap()
                    .conventions
                    .clone(),
            )
        });
        for (language, expected) in [
            (Language::SimplifiedChinese, "名称不能为空"),
            (Language::English, "Name is required"),
        ] {
            store.update(&mut page.visual, |store, cx| {
                store.update_settings(
                    |settings| {
                        settings.language = language;
                        true
                    },
                    false,
                    cx,
                )
            });
            page.visual.run_until_parked();
            page.host
                .read_with(&page.visual, |root, cx| {
                    let form = root.crew_surfaces.create.as_ref().unwrap();
                    assert_eq!(form.error.as_ref().unwrap().resolve(), expected);
                    assert_eq!(form.conventions.entity_id(), draft.entity_id());
                    assert_eq!(form.conventions.read(cx).text(), "literal {count} 草稿");
                })
                .unwrap();
        }
    });
}

#[test]
fn remote_libraries_preserve_local_crew_query_and_pending_search() {
    use crate::app_settings::SidebarSelection;
    use crate::surfaces::remote_client::tests as remote;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let (store, fake, _) = remote::fixture(&mut cx, temp.path());
    remote::enable_front_page(&fake);
    let window = remote::add_window(&mut cx, &store, temp.path(), "saved-local-crew-list");
    window
        .update(&mut cx, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Crews, window, cx);
            root.crew_surfaces
                .search
                .update(cx, |search, cx| search.set_value("local-only-filter", cx));
            remote::choose_host(root, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(
            crate::list_controls::LIST_QUERY_DEBOUNCE_MS,
        ));
    cx.run_until_parked();
    fake.queue_result("catalog", Ok(remote::library_catalog(2)));
    window
        .update(&mut cx, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Crews, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let old_search = window
        .read_with(&cx, |root, _| {
            root.remote_client
                .workspace()
                .unwrap()
                .crew_surfaces
                .search
                .clone()
        })
        .unwrap();
    window
        .update(&mut cx, |root, _, cx| {
            root.set_crew_query("host-coder-1".into(), cx);
            root.load_local_crew_page(cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, window, cx| {
            root.return_to_this_computer(window, cx);
            old_search.update(cx, |search, cx| search.set_value("old-window-search", cx));
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, cx| {
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::Crews
            );
            assert_eq!(root.crew_surfaces.list.query, "local-only-filter");
            assert_eq!(root.crew_surfaces.list.debounced_query, "local-only-filter");
        })
        .unwrap();
    window.update(&mut cx, remote::choose_host).unwrap();
    cx.run_until_parked();
    fake.queue_result("catalog", Ok(remote::library_catalog(2)));
    window
        .update(&mut cx, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Crews, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    old_search.update(&mut cx, |search, cx| {
        search.set_value("another-old-window-search", cx)
    });
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            assert!(root
                .remote_client
                .workspace()
                .unwrap()
                .crew_surfaces
                .list
                .query
                .is_empty());
            assert_eq!(root.crew_surfaces.list.query, "local-only-filter");
        })
        .unwrap();
}

#[test]
fn crews_sidebar_auto_loads_tall_viewport_slight_overflow_and_keeps_long_list_paged() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use gpui::{point, px, size};

    let mut page = crew_page_harness("crews-sidebar-autoload");
    for index in 0..23 {
        page.crew(
            &format!("Auto Crew {index:02}"),
            None,
            &[&format!("coder-{index}"), &format!("reviewer-{index}")],
        );
    }

    // (a) Tall viewport (max_y == 0): auto-loads across all pages without manual scroll or click.
    page.visual.simulate_resize(size(px(1100.), px(1500.)));
    page.update(|root, window, cx| {
        root.set_sidebar_collapsed(false, false, cx);
        root.select_sidebar_view(SidebarSelection::Crews, window, cx);
    });
    let total = page.read(|root| root.crew_surfaces.list.total_count);
    assert!(total >= 23);
    assert_eq!(
        page.read(|root| f32::from(root.crew_surfaces.scroll.max_offset().y)),
        0.
    );
    assert_eq!(page.read(|root| root.crew_surfaces.list.items.len()), total);
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_none());

    // Switching sidebar views away and back re-runs page 1 and auto-loads all pages again.
    page.update(|root, window, cx| {
        root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
    });
    page.update(|root, window, cx| {
        root.select_sidebar_view(SidebarSelection::Crews, window, cx);
    });
    assert_eq!(page.read(|root| root.crew_surfaces.list.items.len()), total);
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_none());

    // Store-triggered page-1 refresh also auto-loads all remaining pages in a tall viewport.
    page.update(|root, _, cx| {
        root.load_local_crew_page(cx);
    });
    assert_eq!(page.read(|root| root.crew_surfaces.list.items.len()), total);
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_none());

    // (c) Short viewport where 10 rows overflow well past LOAD_MORE_THRESHOLD (120 px):
    // stays paged at page 1 with idle footer until scrolled within threshold.
    let short_h = 340.;
    page.visual.simulate_resize(size(px(1100.), px(short_h)));
    page.update(|root, _, cx| {
        root.crew_surfaces.scroll.set_offset(point(px(0.), px(0.)));
        root.load_local_crew_page(cx);
    });
    assert_eq!(
        page.read(|root| root.crew_surfaces.list.items.len()),
        runner_app::ui::list::DEFAULT_PAGE_SIZE
    );
    let short_max_y = page.read(|root| f32::from(root.crew_surfaces.scroll.max_offset().y));
    assert!(
        short_max_y > 160.,
        "expected overflow well past 120 px threshold, got {short_max_y}"
    );
    assert!(page
        .visual
        .debug_bounds("SIDEBAR_TEAM_LOAD_MORE_IDLE")
        .is_some());
    assert!(page
        .visual
        .debug_bounds("SIDEBAR_TEAM_LOAD_MORE_LOADING")
        .is_none());

    // Scrolling partway while still > 120 px from bottom does NOT trigger page 2.
    let scroll_bounds = page.visual.debug_bounds("SIDEBAR_TEAM_SCROLL").unwrap();
    let partial = (short_max_y - 140.).max(20.);
    page.visual.simulate_event(gpui::ScrollEvent {
        position: scroll_bounds.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-partial))),
        ..Default::default()
    });
    page.visual.run_until_parked();
    assert_eq!(
        page.read(|root| root.crew_surfaces.list.items.len()),
        runner_app::ui::list::DEFAULT_PAGE_SIZE
    );

    // Scrolling into threshold loads page 2, then stops at 20 while page 3 still overflows past 120 px.
    let into_threshold = short_max_y - partial - 80.;
    page.visual.simulate_event(gpui::ScrollEvent {
        position: scroll_bounds.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-into_threshold))),
        ..Default::default()
    });
    page.visual.run_until_parked();
    assert_eq!(
        page.read(|root| root.crew_surfaces.list.items.len()),
        runner_app::ui::list::DEFAULT_PAGE_SIZE * 2
    );
    assert!(page
        .visual
        .debug_bounds("SIDEBAR_TEAM_LOAD_MORE_IDLE")
        .is_some());

    // (b) Slight overflow (0 < max_y <= 120 px at scrolled_y == 0): auto-loads page 2 cleanly
    // and stops once page 2 pushes max_y past threshold.
    let slight_overflow_h = short_h + short_max_y - 60.;
    page.update(|root, _, cx| {
        root.crew_surfaces.scroll.set_offset(point(px(0.), px(0.)));
        root.load_local_crew_page(cx);
    });
    assert_eq!(
        page.read(|root| root.crew_surfaces.list.items.len()),
        runner_app::ui::list::DEFAULT_PAGE_SIZE
    );
    // Pause auto-load via begin_load_more() (pending page 2 in flight) so we can verify both the
    // exact slight-overflow geometry and the in-flight loading footer before releasing auto-load.
    page.update(|root, _, cx| {
        assert!(root.crew_surfaces.list.begin_load_more().is_some());
        cx.notify();
    });
    page.visual
        .simulate_resize(size(px(1100.), px(slight_overflow_h)));
    page.visual.run_until_parked();
    let slight_max_y = page.read(|root| f32::from(root.crew_surfaces.scroll.max_offset().y));
    let slight_scrolled_y =
        page.read(|root| (-f32::from(root.crew_surfaces.scroll.offset().y)).max(0.));
    assert!(
        slight_max_y > 0. && slight_max_y <= 120.,
        "expected slight overflow in (0, 120], got {slight_max_y}"
    );
    assert_eq!(slight_scrolled_y, 0.);
    assert!(page
        .visual
        .debug_bounds("SIDEBAR_TEAM_LOAD_MORE_LOADING")
        .is_some());
    assert!(page
        .visual
        .debug_bounds("SIDEBAR_TEAM_LOAD_MORE_IDLE")
        .is_none());

    page.update(|root, _, cx| {
        root.crew_surfaces.list.loading = false;
        cx.notify();
    });
    assert_eq!(
        page.read(|root| root.crew_surfaces.list.items.len()),
        runner_app::ui::list::DEFAULT_PAGE_SIZE * 2,
        "slight overflow at scrolled_y == 0 must auto-load page 2 and stop once 20 rows overflow past threshold"
    );
    assert!(page.read(|root| f32::from(root.crew_surfaces.scroll.max_offset().y)) > 120.);
    assert!(page
        .visual
        .debug_bounds("SIDEBAR_TEAM_LOAD_MORE_IDLE")
        .is_some());

    // Resizing the window tall enough to bring the footer inside threshold auto-loads page 3
    // without requiring a separate refresh or scroll gesture.
    page.visual.simulate_resize(size(px(1100.), px(1500.)));
    page.visual.run_until_parked();
    assert_eq!(page.read(|root| root.crew_surfaces.list.items.len()), total);
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_none());
}

#[test]
fn crews_sidebar_failed_page_two_and_empty_tail_stop_auto_load_without_looping() {
    use crate::app_settings::SidebarSelection;
    use gpui::{point, px, size};
    use runner_core::protocol::{ClientError, ListPage, Request, Response, Transport};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    struct CrewPageTransport {
        core: runner_daemon::daemon::InProcessTransport,
        fail_page_two: Arc<AtomicBool>,
        empty_page_two: Arc<AtomicBool>,
        page_one_calls: Arc<AtomicUsize>,
        page_two_calls: Arc<AtomicUsize>,
    }

    impl Transport for CrewPageTransport {
        fn call(&self, request: Request) -> Result<Response, ClientError> {
            if let Request::crew_list { page, .. } = &request {
                if *page == 1 {
                    self.page_one_calls.fetch_add(1, Ordering::AcqRel);
                } else if *page == 2 {
                    self.page_two_calls.fetch_add(1, Ordering::AcqRel);
                    if self.fail_page_two.load(Ordering::Acquire) {
                        return Err(ClientError::msg("simulated crew page 2 failure"));
                    }
                    if self.empty_page_two.load(Ordering::Acquire) {
                        return Ok(Response::crew_list(Ok(ListPage {
                            items: Vec::new(),
                            filtered_count: 15,
                            total_count: 15,
                        })));
                    }
                }
            }
            self.core.call(request)
        }

        fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
            self.core.subscribe()
        }
    }

    let mut page = crew_page_harness("crews-sidebar-error-stop");
    for index in 0..12 {
        page.crew(
            &format!("Err Crew {index:02}"),
            None,
            &[&format!("coder-{index}")],
        );
    }
    let fail_page_two = Arc::new(AtomicBool::new(true));
    let empty_page_two = Arc::new(AtomicBool::new(false));
    let page_one_calls = Arc::new(AtomicUsize::new(0));
    let page_two_calls = Arc::new(AtomicUsize::new(0));
    let transport = Arc::new(CrewPageTransport {
        core: runner_daemon::daemon::InProcessTransport(page.core.clone()),
        fail_page_two: fail_page_two.clone(),
        empty_page_two: empty_page_two.clone(),
        page_one_calls: page_one_calls.clone(),
        page_two_calls: page_two_calls.clone(),
    });
    page.update(|root, _, cx| {
        root.app_store.update(cx, |store, _| {
            store.client = runner_core::protocol::DaemonClient::new(transport);
        });
    });

    page.visual.simulate_resize(size(px(1100.), px(900.)));
    page.update(|root, window, cx| {
        root.set_sidebar_collapsed(false, false, cx);
        root.select_sidebar_view(SidebarSelection::Crews, window, cx);
    });

    let total = page.read(|root| root.crew_surfaces.list.total_count);
    assert!(total >= 12);
    assert_eq!(page_one_calls.load(Ordering::Acquire), 1);
    assert_eq!(
        page_two_calls.load(Ordering::Acquire),
        1,
        "tall viewport must attempt page 2 once and stop on error"
    );
    assert_eq!(
        page.read(|root| root.crew_surfaces.list.items.len()),
        runner_app::ui::list::DEFAULT_PAGE_SIZE
    );
    assert!(page.read(|root| root.crew_surfaces.list.retry_load_more()));
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_ERROR").is_some());
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_RETRY").is_some());
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_none());

    // Extra repaints and scroll events must not loop while an error is present.
    let scroll_bounds = page.visual.debug_bounds("SIDEBAR_TEAM_SCROLL").unwrap();
    page.update(|_, _, cx| cx.notify());
    page.visual.simulate_event(gpui::ScrollEvent {
        position: scroll_bounds.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-40.))),
        ..Default::default()
    });
    page.visual.run_until_parked();
    assert_eq!(page_two_calls.load(Ordering::Acquire), 1);

    // Retry re-requests page 2 (not page 1) and loads all remaining crews.
    fail_page_two.store(false, Ordering::Release);
    page.click("SIDEBAR_TEAM_RETRY");
    assert_eq!(page_one_calls.load(Ordering::Acquire), 1);
    assert_eq!(page_two_calls.load(Ordering::Acquire), 2);
    assert_eq!(page.read(|root| root.crew_surfaces.list.items.len()), total);
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_ERROR").is_none());
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_none());

    // Empty tail page sets exhausted and stops auto-load without looping.
    empty_page_two.store(true, Ordering::Release);
    page.update(|root, _, cx| {
        root.load_local_crew_page(cx);
    });
    assert_eq!(page_one_calls.load(Ordering::Acquire), 2);
    assert_eq!(page_two_calls.load(Ordering::Acquire), 3);
    assert!(!page.read(|root| root.crew_surfaces.list.has_more()));
    assert!(page.visual.debug_bounds("SIDEBAR_TEAM_LOAD_MORE").is_none());
    page.update(|_, _, cx| cx.notify());
    assert_eq!(page_two_calls.load(Ordering::Acquire), 3);
}
