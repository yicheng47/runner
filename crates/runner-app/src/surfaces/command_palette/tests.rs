use super::catalog::*;
use super::*;
use crate::app_settings::{
    AppSettings, TERMINAL_FONT_SIZE_DEFAULT, TERMINAL_FONT_SIZE_MAX, TERMINAL_FONT_SIZE_MIN,
};
use crate::surfaces::settings::page::NAV_GROUPS;
use crate::theme::{DarkTheme, LightTheme, ThemeIntent, ThemeVariant};
use runner_core::protocol::command::{RunnerCommandState, RunnerCommandStatus};
use runner_core::protocol::crew::CrewListItem;
use runner_core::protocol::mission::MissionSummary;
use runner_core::protocol::model::{Crew, Mission, MissionStatus, Role, SessionStatus};
use runner_core::protocol::project::ProjectRow;
use runner_core::protocol::session::DirectSessionEntry;

fn sample_item(
    group: PaletteGroup,
    id: &str,
    label: &str,
    search_text: &str,
    order: usize,
) -> PaletteItem {
    PaletteItem {
        group,
        leading: PaletteLeading::Icon(ChatIcon::generic("search.svg")),
        live: false,
        id: id.into(),
        recent_key: id.into(),
        label: label.into(),
        context: None,
        shortcut: None,
        is_pill: false,
        is_checked: false,
        extras: PaletteRowExtras::default(),
        destination: PaletteDestination::SettingsPage(SettingsPane::General),
        search_text: search_text.to_lowercase(),
        order,
    }
}

fn sample_chat(id: &str, runtime: &str, title: Option<&str>) -> DirectSessionEntry {
    DirectSessionEntry {
        claude_account: None,
        session_id: id.into(),
        project_id: None,
        role_id: Some("role".into()),
        handle: Some("coder".into()),
        agent_runtime: runtime.into(),
        agent_command: runtime.into(),
        agent_model: None,
        agent_effort: None,
        display_name: "Codex".into(),
        status: SessionStatus::Running,
        title: title.map(str::to_owned),
        live_title: None,
        cwd: Some("/Users/jason/repos/runner".into()),
        execution_target: Default::default(),
        started_at: None,
        stopped_at: None,
        resumable: true,
        native_fork: true,
        forkable: false,
        agent_session_key: None,
        pinned: false,
        archived_at: None,
    }
}

fn sample_mission(id: &str, title: &str, crew_name: Option<&str>) -> MissionSummary {
    let now = chrono::Utc::now();
    MissionSummary {
        session_statuses: Vec::new(),
        mission: Mission {
            id: id.into(),
            crew_id: Some("crew-1".into()),
            project_id: None,
            title: title.into(),
            status: MissionStatus::Running,
            goal_override: None,
            cwd: None,
            started_at: now,
            stopped_at: None,
            pinned_at: None,
            archived_at: None,
            linked_chat: None,
        },
        crew_name: crew_name.map(str::to_owned),
        pending_ask_count: 0,
        any_session_live: true,
        all_sessions_live: true,
        activity: None,
        phase: None,
    }
}

fn sample_role(id: &str, handle: &str, display_name: &str) -> Role {
    let now = chrono::Utc::now();
    Role {
        id: id.into(),
        handle: handle.into(),
        display_name: display_name.into(),
        runtime: "codex".into(),
        command: "codex".into(),
        args: Vec::new(),
        working_dir: None,
        system_prompt: None,
        env: std::collections::HashMap::new(),
        model: None,
        effort: None,
        codex_speed: None,
        created_at: now,
        updated_at: now,
    }
}

fn sample_crew(id: &str, name: &str) -> CrewListItem {
    let now = chrono::Utc::now();
    CrewListItem {
        crew: Crew {
            id: id.into(),
            name: name.into(),
            system_prompt_addendum: None,
            created_at: now,
            updated_at: now,
        },
        role_count: 2,
        members: Vec::new(),
    }
}

fn root_items_for(
    settings: &AppSettings,
    active_scopes: ActiveScopes,
    active_variant: ThemeVariant,
    command_status: Option<&RunnerCommandStatus>,
    update_visible: bool,
    update_version: Option<&str>,
) -> Vec<PaletteItem> {
    root_command_items(&RootCatalogContext {
        settings,
        active_scopes,
        active_variant,
        command_status,
        update_visible,
        update_version: update_version.map(str::to_owned),
        remote_client: None,
        right_sidebar: crate::surfaces::side_panel::RightSidebarAvailability {
            toggle: active_scopes.mission || settings.files_view || settings.changes_view,
            toggle_is_files_pane: false,
            show_files: settings.files_view,
            show_changes: settings.changes_view,
            show_sessions: active_scopes.mission,
            search_files: settings.files_view,
        },
        pin_state: Some(false),
        shown_computer: "MacBook Pro".into(),
        this_computer: "MacBook Pro".into(),
        this_computer_glyph: "laptop.svg",
        reconnect_computer: None,
    })
}

fn flat_ids(visible: &VisiblePalette) -> Vec<&str> {
    visible
        .groups
        .iter()
        .flat_map(|group| group.items.iter().map(|item| item.id.as_str()))
        .collect()
}

#[test]
fn empty_query_groups_kinds_preserves_order_and_deduplicates_recents() {
    let items = vec![
        sample_item(PaletteGroup::Crews, "crew-1", "Crew 1", "crew 1", 0),
        sample_item(
            PaletteGroup::Missions,
            "mission-2",
            "Mission 2",
            "mission 2",
            1,
        ),
        sample_item(PaletteGroup::Chats, "chat-1", "Chat 1", "chat 1", 0),
        sample_item(
            PaletteGroup::Missions,
            "mission-1",
            "Mission 1",
            "mission 1",
            0,
        ),
        sample_item(PaletteGroup::Roles, "role-1", "@coder", "coder", 0),
    ];

    let visible = build_visible_palette(&items, "", &[]);
    assert_eq!(
        visible
            .groups
            .iter()
            .map(|group| group.group)
            .collect::<Vec<_>>(),
        [
            PaletteGroup::Missions,
            PaletteGroup::Chats,
            PaletteGroup::Roles,
            PaletteGroup::Crews
        ]
    );
    assert_eq!(
        flat_ids(&visible),
        ["mission-1", "mission-2", "chat-1", "role-1", "crew-1"]
    );

    // Recents appear first (up to 5), silently drop unresolved entries, and are not duplicated.
    let recents = vec![
        "missing-id".to_owned(),
        "chat-1".to_owned(),
        "mission-2".to_owned(),
    ];
    let with_recents = build_visible_palette(&items, "", &recents);
    assert_eq!(with_recents.groups[0].group, PaletteGroup::Recents);
    assert_eq!(
        with_recents.groups[0]
            .items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["chat-1", "mission-2"]
    );
    assert_eq!(
        flat_ids(&with_recents),
        ["chat-1", "mission-2", "mission-1", "role-1", "crew-1"]
    );
}

#[test]
fn recents_list_displays_at_most_five_resolved_items() {
    let items: Vec<_> = (0..8)
        .map(|i| {
            sample_item(
                PaletteGroup::Commands,
                &format!("cmd-{i}"),
                &format!("Command {i}"),
                &format!("command {i}"),
                i,
            )
        })
        .collect();
    let recents = vec![
        "gone-1".to_owned(),
        "cmd-7".to_owned(),
        "cmd-5".to_owned(),
        "gone-2".to_owned(),
        "cmd-3".to_owned(),
        "cmd-2".to_owned(),
        "cmd-1".to_owned(),
        "cmd-0".to_owned(),
    ];
    let visible = build_visible_palette(&items, "", &recents);
    assert_eq!(visible.groups[0].group, PaletteGroup::Recents);
    assert_eq!(visible.groups[0].items.len(), 5);
    assert_eq!(
        visible.groups[0]
            .items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["cmd-7", "cmd-5", "cmd-3", "cmd-2", "cmd-1"]
    );
    // The 6th recent ("cmd-0") stays in COMMANDS since it wasn't promoted into RECENTS.
    assert!(visible.groups[1]
        .items
        .iter()
        .any(|item| item.id == "cmd-0"));
}

#[test]
fn word_substring_matching_and_group_match_tier_ordering() {
    let items = vec![
        // Missions comes before Chats by default, but matches only in other text (crew/context).
        sample_item(
            PaletteGroup::Missions,
            "m-context",
            "Release prep",
            "release prep split-team",
            0,
        ),
        // Roles matches inside a title word (TitleContains).
        sample_item(
            PaletteGroup::Roles,
            "r-contains",
            "Unsplitter",
            "unsplitter",
            0,
        ),
        // Chats matches a title word prefix (TitleWordPrefix).
        sample_item(
            PaletteGroup::Chats,
            "c-prefix",
            "Split view drag fix",
            "split view drag fix runner",
            0,
        ),
    ];

    let visible = build_visible_palette(&items, "  SPLIT ", &[]);
    assert_eq!(
        visible
            .groups
            .iter()
            .map(|group| group.group)
            .collect::<Vec<_>>(),
        [
            PaletteGroup::Chats,
            PaletteGroup::Roles,
            PaletteGroup::Missions
        ]
    );
    assert_eq!(flat_ids(&visible), ["c-prefix", "r-contains", "m-context"]);

    // Every whitespace-separated word must match (no fuzzy subsequence matching).
    let multi = build_visible_palette(&items, "split runner", &[]);
    assert_eq!(flat_ids(&multi), ["c-prefix"]);
    assert!(build_visible_palette(&items, "splt", &[]).is_empty());
}

#[test]
fn root_catalog_lists_every_non_system_keymap_entry_with_live_rebound_shortcuts() {
    let mut settings = AppSettings::default();
    let custom_combo = keymap::KeyCombo {
        meta: true,
        ctrl: false,
        alt: true,
        shift: false,
        code: "KeyZ".into(),
        label: None,
        shift_optional: false,
    };
    settings
        .keymap_overrides
        .insert("split-pane-right".into(), Some(custom_combo.clone()));
    settings.keymap_overrides.insert("zoom-in".into(), None);

    let all_scopes = ActiveScopes {
        chat_split: true,
        mission: true,
        terminal: true,
    };
    let not_installed = RunnerCommandStatus::not_installed();
    let items = root_items_for(
        &settings,
        all_scopes,
        ThemeVariant::Carbon,
        Some(&not_installed),
        true,
        Some("0.21.1"),
    );

    // Every non-system, non-tab, non-palette, local-available keymap entry must be present at Root.
    for entry in keymap::entries() {
        let excluded = keymap::is_tab_selection_entry(entry)
            || matches!(
                entry.id,
                "command-palette"
                    | "commands"
                    | "system-close-window"
                    | "return-to-this-computer"
                    | "reconnect-computer"
            );
        let found = items.iter().find(|item| item.id == entry.id);
        if excluded {
            assert!(
                found.is_none(),
                "excluded keymap entry leaked: {}",
                entry.id
            );
        } else {
            let item = found.unwrap_or_else(|| panic!("missing keymap entry: {}", entry.id));
            let expected_shortcut = keymap::effective_binding(entry.id, &settings.keymap_overrides)
                .map(|combo| keymap::format_combo(&combo));
            assert_eq!(item.shortcut, expected_shortcut, "{}", entry.id);
        }
    }

    // Rebound shortcut updates live and unbound shortcut clears the pill.
    let split_right = items
        .iter()
        .find(|item| item.id == "split-pane-right")
        .unwrap();
    assert_eq!(
        split_right.shortcut.as_deref(),
        Some(keymap::format_combo(&custom_combo).as_str())
    );
    let zoom_in = items.iter().find(|item| item.id == "zoom-in").unwrap();
    assert_eq!(zoom_in.shortcut, None);
    assert_eq!(zoom_in.context.as_deref(), Some("100%"));

    // Verify all 47 max-visible local entries on macOS (46 on Windows/Linux without window material).
    let expected_count = if cfg!(target_os = "macos") { 47 } else { 46 };
    assert_eq!(items.len(), expected_count);
    assert!(items.iter().any(|item| item.id == "new-project"));

    // Show update carries its version context.
    let show_update = items.iter().find(|item| item.id == "show-update").unwrap();
    assert_eq!(show_update.context.as_deref(), Some("0.21.1"));

    // Pill commands carry is_pill=true; Search carries the live command-palette shortcut on all platforms.
    for pill_id in ["search", "switch-computer", "switch-theme", "settings"] {
        let pill = items.iter().find(|item| item.id == pill_id).unwrap();
        assert!(pill.is_pill, "{pill_id}");
    }
    let search_pill = items.iter().find(|item| item.id == "search").unwrap();
    assert_eq!(
        search_pill.shortcut,
        keymap::effective_binding("command-palette", &settings.keymap_overrides)
            .map(|combo| keymap::format_combo(&combo))
    );
}

#[test]
fn conflicting_saved_overrides_hide_yielded_search_shortcut_in_root_catalog() {
    let search_default = keymap::entry("command-palette")
        .unwrap()
        .default
        .clone()
        .unwrap();
    let commands_default = keymap::entry("commands").unwrap().default.clone().unwrap();
    let search_label = keymap::format_combo(&search_default);
    let commands_label = keymap::format_combo(&commands_default);
    let all_scopes = ActiveScopes {
        chat_split: true,
        mission: true,
        terminal: true,
    };

    // New tab owns Command palette's default: Root shows it on New tab and leaves Search blank.
    let mut settings = AppSettings::default();
    settings
        .keymap_overrides
        .insert("new-chat".into(), Some(search_default));
    let items = root_items_for(
        &settings,
        all_scopes,
        ThemeVariant::Carbon,
        None,
        true,
        None,
    );
    let new_tab = items.iter().find(|item| item.id == "new-chat").unwrap();
    let search = items.iter().find(|item| item.id == "search").unwrap();
    assert_eq!(new_tab.shortcut.as_deref(), Some(search_label.as_str()));
    assert_eq!(search.shortcut, None);

    // Command palette moved to Ctrl+K while New tab owns Commands' default.
    let custom_search = keymap::KeyCombo {
        meta: false,
        ctrl: true,
        alt: false,
        shift: false,
        code: "KeyK".into(),
        label: None,
        shift_optional: false,
    };
    let custom_label = keymap::format_combo(&custom_search);
    let mut settings = AppSettings::default();
    settings
        .keymap_overrides
        .insert("command-palette".into(), Some(custom_search));
    settings
        .keymap_overrides
        .insert("new-chat".into(), Some(commands_default));
    let items = root_items_for(
        &settings,
        all_scopes,
        ThemeVariant::Carbon,
        None,
        true,
        None,
    );
    let new_tab = items.iter().find(|item| item.id == "new-chat").unwrap();
    let search = items.iter().find(|item| item.id == "search").unwrap();
    assert_eq!(new_tab.shortcut.as_deref(), Some(commands_label.as_str()));
    assert_eq!(search.shortcut.as_deref(), Some(custom_label.as_str()));
}

#[test]
fn right_sidebar_and_pin_commands_follow_availability_settings_and_capability() {
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let mut settings = AppSettings::default();
        let make_root = |settings: &AppSettings,
                         mission: bool,
                         right_sidebar: crate::surfaces::side_panel::RightSidebarAvailability,
                         pin_state: Option<bool>| {
            root_command_items(&RootCatalogContext {
                settings,
                active_scopes: ActiveScopes {
                    chat_split: false,
                    mission,
                    terminal: false,
                },
                active_variant: ThemeVariant::Carbon,
                command_status: None,
                update_visible: false,
                update_version: None,
                remote_client: None,
                right_sidebar,
                pin_state,
                shown_computer: "MacBook Pro".into(),
                this_computer: "MacBook Pro".into(),
                this_computer_glyph: "laptop.svg",
                reconnect_computer: None,
            })
        };

        let full_chat = crate::surfaces::side_panel::RightSidebarAvailability {
            toggle: true,
            toggle_is_files_pane: true,
            show_files: true,
            show_changes: true,
            show_sessions: false,
            search_files: true,
        };
        let chat_items = make_root(&settings, false, full_chat, Some(false));
        let right_chat = build_visible_palette(&chat_items, "right", &[]);
        let right_chat_ids = flat_ids(&right_chat);
        for id in [
            "toggle-right-sidebar",
            "show-files",
            "show-changes",
            "search-files",
        ] {
            assert!(
                right_chat_ids.contains(&id),
                "query `right` should list {id}: {right_chat_ids:?}"
            );
            let item = chat_items.iter().find(|item| item.id == id).unwrap();
            if id == "toggle-right-sidebar" {
                assert_eq!(item.label, "Toggle Files pane");
                assert_eq!(
                    item.shortcut, None,
                    "live Toggle Files pane must omit shortcut hint"
                );
            } else {
                assert!(item.shortcut.is_some(), "{id} should carry its shortcut");
            }
        }
        assert!(
            !chat_items.iter().any(|item| item.id == "show-sessions"),
            "Show Sessions must be omitted outside missions"
        );

        // Even with a custom override on toggle-right-sidebar, live tabs omit the shortcut hint
        // while missions and archived chats display the effective override.
        let mut custom_settings = settings.clone();
        let custom_combo = crate::keymap::KeyCombo {
            meta: false,
            ctrl: false,
            alt: true,
            shift: true,
            code: "KeyR".into(),
            label: None,
            shift_optional: false,
        };
        let custom_label = crate::keymap::format_combo(&custom_combo);
        custom_settings
            .keymap_overrides
            .insert("toggle-right-sidebar".into(), Some(custom_combo));
        let custom_chat_items = make_root(&custom_settings, false, full_chat, Some(false));
        let custom_chat_toggle = custom_chat_items
            .iter()
            .find(|item| item.id == "toggle-right-sidebar")
            .unwrap();
        assert_eq!(custom_chat_toggle.label, "Toggle Files pane");
        assert_eq!(custom_chat_toggle.shortcut, None);

        let full_mission = crate::surfaces::side_panel::RightSidebarAvailability {
            toggle: true,
            toggle_is_files_pane: false,
            show_files: true,
            show_changes: true,
            show_sessions: true,
            search_files: true,
        };
        let mission_items = make_root(&settings, true, full_mission, Some(true));
        let mission_toggle = mission_items
            .iter()
            .find(|item| item.id == "toggle-right-sidebar")
            .unwrap();
        assert_eq!(mission_toggle.label, "Toggle right sidebar");
        assert_eq!(
            mission_toggle.shortcut,
            crate::keymap::shortcut_hint("toggle-right-sidebar", &settings.keymap_overrides)
        );
        let custom_mission_items = make_root(&custom_settings, true, full_mission, Some(true));
        let custom_mission_toggle = custom_mission_items
            .iter()
            .find(|item| item.id == "toggle-right-sidebar")
            .unwrap();
        assert_eq!(custom_mission_toggle.label, "Toggle right sidebar");
        assert_eq!(
            custom_mission_toggle.shortcut.as_deref(),
            Some(custom_label.as_str())
        );
        let archived_chat = crate::surfaces::side_panel::RightSidebarAvailability {
            toggle: true,
            toggle_is_files_pane: false,
            show_files: true,
            show_changes: true,
            show_sessions: false,
            search_files: true,
        };
        let archived_items = make_root(&custom_settings, false, archived_chat, None);
        let archived_toggle = archived_items
            .iter()
            .find(|item| item.id == "toggle-right-sidebar")
            .unwrap();
        assert_eq!(archived_toggle.label, "Toggle right sidebar");
        assert_eq!(
            archived_toggle.shortcut.as_deref(),
            Some(custom_label.as_str())
        );
        let right_mission = build_visible_palette(&mission_items, "right", &[]);
        assert!(flat_ids(&right_mission).contains(&"show-sessions"));

        // Pin tab label/icon follow state, and None hides the command.
        let pin_item = chat_items.iter().find(|item| item.id == "pin-tab").unwrap();
        assert_eq!(pin_item.label, "Pin tab");
        assert!(matches!(
            &pin_item.leading,
            PaletteLeading::Icon(icon) if icon.asset_path() == "pin.svg"
        ));
        let unpin_item = mission_items
            .iter()
            .find(|item| item.id == "pin-tab")
            .unwrap();
        assert_eq!(unpin_item.label, "Unpin tab");
        assert!(matches!(
            &unpin_item.leading,
            PaletteLeading::Icon(icon) if icon.asset_path() == "pin-off.svg"
        ));
        let no_pin = make_root(&settings, false, full_chat, None);
        assert!(!no_pin.iter().any(|item| item.id == "pin-tab"));

        // Hiding when all tools are unavailable (e.g. both Files and Changes off on chat).
        settings.files_view = false;
        settings.changes_view = false;
        let off = make_root(
            &settings,
            true,
            crate::surfaces::side_panel::RightSidebarAvailability::default(),
            Some(false),
        );
        for id in [
            "toggle-right-sidebar",
            "show-files",
            "show-changes",
            "show-sessions",
            "search-files",
        ] {
            assert!(!off.iter().any(|item| item.id == id), "{id} leaked");
        }

        // Only Sessions remaining in a mission when Files & Changes are off.
        let sessions_only = make_root(
            &settings,
            true,
            crate::surfaces::side_panel::RightSidebarAvailability {
                toggle: true,
                toggle_is_files_pane: false,
                show_files: false,
                show_changes: false,
                show_sessions: true,
                search_files: false,
            },
            Some(false),
        );
        assert!(sessions_only
            .iter()
            .any(|item| item.id == "toggle-right-sidebar"));
        assert!(sessions_only.iter().any(|item| item.id == "show-sessions"));
        assert!(!sessions_only.iter().any(|item| item.id == "show-files"));
        assert!(!sessions_only.iter().any(|item| item.id == "show-changes"));
        assert!(!sessions_only.iter().any(|item| item.id == "search-files"));
    });
}

#[test]
fn switch_computer_catalog_orders_computers_marks_status_and_handles_signed_out() {
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        use crate::surfaces::remote_client::{SwitchAllHostsEntry, SwitchComputerEntry};
        use runner_core::remote::Computer;

        let self_entry = SwitchComputerEntry {
            computer: Computer {
                id: "self".into(),
                name: "Jason's MacBook Pro".into(),
                is_self: true,
                online: true,
                ..Default::default()
            },
            current: false,
            viewing: false,
            detail: "This computer".into(),
            offline: false,
            unpaired: false,
            attention: false,
            glyph: "laptop.svg",
        };
        let studio = SwitchComputerEntry {
            computer: Computer {
                id: "studio".into(),
                name: "Mac Studio".into(),
                online: true,
                paired: true,
                ..Default::default()
            },
            current: true,
            viewing: false,
            detail: "Online · 42 ms · relay".into(),
            offline: false,
            unpaired: false,
            attention: false,
            glyph: "monitor.svg",
        };
        let linux_box = SwitchComputerEntry {
            computer: Computer {
                id: "linux".into(),
                name: "Linux Box".into(),
                online: false,
                paired: true,
                ..Default::default()
            },
            current: false,
            viewing: false,
            detail: "Offline · seen 2 h ago".into(),
            offline: true,
            unpaired: false,
            attention: false,
            glyph: "server.svg",
        };
        let win_pc = SwitchComputerEntry {
            computer: Computer {
                id: "win".into(),
                name: "Windows PC".into(),
                online: true,
                paired: false,
                ..Default::default()
            },
            current: false,
            viewing: false,
            detail: "Online · Not paired".into(),
            offline: false,
            unpaired: true,
            attention: true,
            glyph: "monitor.svg",
        };

        let items = switch_computer_items(
            true,
            None,
            &[
                self_entry.clone(),
                studio.clone(),
                linux_box.clone(),
                win_pc.clone(),
            ],
        );
        assert_eq!(items.len(), 5);
        assert_eq!(
            items
                .iter()
                .map(|item| (item.group, item.label.as_str()))
                .collect::<Vec<_>>(),
            [
                (PaletteGroup::Computers, "Jason's MacBook Pro"),
                (PaletteGroup::Computers, "Mac Studio"),
                (PaletteGroup::Computers, "Linux Box"),
                (PaletteGroup::Computers, "Windows PC"),
                (
                    PaletteGroup::SwitchComputerSettings,
                    "Remote access settings"
                ),
            ]
        );
        assert!(matches!(items[0].leading, PaletteLeading::Icon(_)));
        assert_eq!(items[0].context.as_deref(), Some("This computer"));
        assert!(!items[0].is_checked);
        assert!(items[0].extras.active_hint.is_some());

        assert!(items[1].is_checked);
        assert!(matches!(
            items[1].leading,
            PaletteLeading::AccentIcon("monitor.svg")
        ));
        assert_eq!(items[1].context.as_deref(), Some("Online · 42 ms · relay"));
        assert!(!items[1].extras.dimmed);
        assert!(!items[1].extras.is_locked);
        assert!(items[1].extras.active_hint.is_some());

        assert!(items[2].extras.dimmed);
        assert_eq!(items[2].context.as_deref(), Some("Offline · seen 2 h ago"));
        assert_eq!(items[2].extras.active_hint, None);

        assert!(items[3].extras.is_locked);
        assert!(items[3].extras.has_attention);
        assert_eq!(items[3].context.as_deref(), Some("Online · Not paired"));
        assert!(items[3].extras.active_hint.is_some());

        assert_eq!(
            items[4].destination,
            PaletteDestination::OpenThisComputerSettings(SettingsPane::Remote)
        );
        assert_eq!(items[4].extras.active_hint, None);

        // All Hosts active: All Hosts sits at top with AccentIcon, check, subtitle, no new-window
        // hint; focused remote computer carries `· Viewing` in context and retains new-window hint.
        let mut studio_viewing = studio;
        studio_viewing.current = false;
        studio_viewing.viewing = true;
        studio_viewing.detail = "3 ms · LAN".into();
        let all_hosts_items = switch_computer_items(
            true,
            Some(&SwitchAllHostsEntry {
                active: true,
                online_count: 3,
            }),
            &[self_entry.clone(), studio_viewing, linux_box, win_pc],
        );
        assert_eq!(all_hosts_items.len(), 6);
        assert_eq!(all_hosts_items[0].id, "all-hosts");
        assert_eq!(all_hosts_items[0].label, "All Hosts");
        assert_eq!(
            all_hosts_items[0].context.as_deref(),
            Some("3 online · multi-host sidebar")
        );
        assert!(all_hosts_items[0].is_checked);
        assert!(matches!(
            all_hosts_items[0].leading,
            PaletteLeading::AccentIcon("layers.svg")
        ));
        assert_eq!(all_hosts_items[0].extras.active_hint, None);
        assert_eq!(
            all_hosts_items[0].destination,
            PaletteDestination::SelectAllHosts
        );
        assert!(!all_hosts_items[1].is_checked);
        assert!(!all_hosts_items[2].is_checked);
        assert!(matches!(
            all_hosts_items[2].leading,
            PaletteLeading::Icon(_)
        ));
        assert_eq!(
            all_hosts_items[2].context.as_deref(),
            Some("3 ms · LAN · Viewing")
        );
        assert!(all_hosts_items[2].extras.active_hint.is_some());

        // Signed out: this computer + Remote access settings (LAN needs no account).
        let mut local_only = self_entry;
        local_only.current = true;
        let signed_out = switch_computer_items(false, None, &[local_only]);
        assert_eq!(signed_out.len(), 2);
        assert_eq!(signed_out[0].group, PaletteGroup::Computers);
        assert!(signed_out[0].is_checked);
        assert!(matches!(
            signed_out[0].leading,
            PaletteLeading::AccentIcon("laptop.svg")
        ));
        assert_eq!(signed_out[1].group, PaletteGroup::SwitchComputerSettings);
        assert_eq!(signed_out[1].label, "Remote access settings");
        assert_eq!(
            signed_out[1].destination,
            PaletteDestination::OpenThisComputerSettings(SettingsPane::Remote)
        );
    });
}

#[test]
fn root_catalog_gates_scoped_commands_by_captured_focus_context() {
    let settings = AppSettings::default();

    let none = root_items_for(
        &settings,
        ActiveScopes::default(),
        ThemeVariant::Carbon,
        None,
        false,
        None,
    );
    for scoped in [
        "pane-previous",
        "pane-next",
        "toggle-terminal-drawer",
        "mission-tab-previous",
        "mission-tab-next",
        "show-sessions",
        "find-in-terminal",
    ] {
        assert!(!none.iter().any(|item| item.id == scoped), "{scoped}");
    }

    let split = root_items_for(
        &settings,
        ActiveScopes {
            chat_split: true,
            mission: false,
            terminal: false,
        },
        ThemeVariant::Carbon,
        None,
        false,
        None,
    );
    assert!(split.iter().any(|item| item.id == "pane-previous"));
    assert!(split.iter().any(|item| item.id == "pane-next"));
    assert!(!split.iter().any(|item| item.id == "toggle-terminal-drawer"));
    assert!(!split.iter().any(|item| item.id == "find-in-terminal"));

    let mission = root_items_for(
        &settings,
        ActiveScopes {
            chat_split: false,
            mission: true,
            terminal: false,
        },
        ThemeVariant::Carbon,
        None,
        false,
        None,
    );
    assert!(mission
        .iter()
        .any(|item| item.id == "toggle-terminal-drawer"));
    assert!(mission.iter().any(|item| item.id == "mission-tab-previous"));
    assert!(mission.iter().any(|item| item.id == "mission-tab-next"));
    assert!(mission.iter().any(|item| item.id == "show-sessions"));
    assert!(!mission.iter().any(|item| item.id == "pane-previous"));

    let terminal = root_items_for(
        &settings,
        ActiveScopes {
            chat_split: false,
            mission: false,
            terminal: true,
        },
        ThemeVariant::Carbon,
        None,
        false,
        None,
    );
    assert!(terminal.iter().any(|item| item.id == "find-in-terminal"));
    assert!(!terminal.iter().any(|item| item.id == "pane-previous"));
    assert!(!terminal.iter().any(|item| item.id == "mission-tab-next"));
}

#[test]
fn palette_offers_exactly_one_command_install_action_by_state() {
    let settings = AppSettings::default();
    let not_installed = RunnerCommandStatus::not_installed();
    let items = root_items_for(
        &settings,
        ActiveScopes::default(),
        ThemeVariant::Carbon,
        Some(&not_installed),
        false,
        None,
    );
    assert!(items.iter().any(|item| {
        item.label == "Install runner CLI"
            && item.destination == PaletteDestination::InstallRunnerCommand
    }));
    assert!(!items
        .iter()
        .any(|item| item.destination == PaletteDestination::UninstallRunnerCommand));

    let installed = RunnerCommandStatus {
        state: RunnerCommandState::Installed,
        path: Some("/tmp/runner".into()),
        shadowed_by: None,
    };
    let items = root_items_for(
        &settings,
        ActiveScopes::default(),
        ThemeVariant::Carbon,
        Some(&installed),
        false,
        None,
    );
    assert!(items.iter().any(|item| {
        item.label == "Uninstall runner CLI"
            && item.destination == PaletteDestination::UninstallRunnerCommand
    }));
    assert!(!items
        .iter()
        .any(|item| item.destination == PaletteDestination::InstallRunnerCommand));

    let foreign = RunnerCommandStatus {
        state: RunnerCommandState::Foreign,
        path: Some("/tmp/runner".into()),
        shadowed_by: None,
    };
    let items = root_items_for(
        &settings,
        ActiveScopes::default(),
        ThemeVariant::Carbon,
        Some(&foreign),
        false,
        None,
    );
    assert!(!items.iter().any(|item| matches!(
        item.destination,
        PaletteDestination::InstallRunnerCommand | PaletteDestination::UninstallRunnerCommand
    )));
}

#[test]
fn search_pill_is_strictly_places_only_and_preserves_runtime_icons_and_context() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let project = ProjectRow {
        id: "proj-1".into(),
        name: "runner".into(),
        cwd: Some("/Users/jason/repos/runner".into()),
        position: 0,
        created_at: "2026-12-02T00:00:00Z".into(),
    };
    let mission = sample_mission("m-1", "Ship 0.21", Some("codex duo"));
    let role = sample_role("r-1", "coder", "Implementer");
    let crew = sample_crew("c-1", "neon trio");
    let mut chat = sample_chat("s-1", "codex", Some("Renamed chat"));
    chat.project_id = Some("proj-1".into());

    let items = local_search_items(
        std::slice::from_ref(&mission),
        std::slice::from_ref(&chat),
        std::slice::from_ref(&role),
        std::slice::from_ref(&crew),
        std::slice::from_ref(&project),
    );
    assert_eq!(items.len(), 4);
    assert!(items.iter().all(|item| matches!(
        item.group,
        PaletteGroup::Missions
            | PaletteGroup::Chats
            | PaletteGroup::Terminals
            | PaletteGroup::Roles
            | PaletteGroup::Crews
    )));
    assert_eq!(
        items
            .iter()
            .find(|i| i.id == "m-1")
            .unwrap()
            .context
            .as_deref(),
        Some("codex duo")
    );
    assert_eq!(
        items
            .iter()
            .find(|i| i.id == "s-1")
            .unwrap()
            .context
            .as_deref(),
        Some("runner")
    );
    assert_eq!(
        items
            .iter()
            .find(|i| i.id == "r-1")
            .unwrap()
            .context
            .as_deref(),
        Some("Implementer")
    );

    // Zero command matches inside [Search].
    assert!(build_visible_palette(&items, "zoom", &[]).is_empty());

    // Role chats display their role avatar and preserve liveness.
    for status in [
        SessionStatus::Running,
        SessionStatus::Stopped,
        SessionStatus::Crashed,
    ] {
        chat.status = status;
        let items = local_search_items(&[], std::slice::from_ref(&chat), &[], &[], &[]);
        let result = &items[0];
        let PaletteLeading::Icon(icon) = &result.leading else {
            panic!("expected icon");
        };
        assert_eq!(icon.role_avatar_seed(), Some("coder"));
        assert_eq!(result.live, status == SessionStatus::Running);
    }

    // Deleted/missing role (role_id set without a handle) falls back to the runtime mark.
    let mut orphaned_role_chat = chat.clone();
    orphaned_role_chat.handle = None;
    let items = local_search_items(
        &[],
        std::slice::from_ref(&orphaned_role_chat),
        &[],
        &[],
        &[],
    );
    let PaletteLeading::Icon(icon) = &items[0].leading else {
        panic!("expected icon");
    };
    assert_eq!(icon.role_avatar_seed(), None);
    assert_eq!(icon.asset_path(), "openai.svg");

    // Plain chats keep provider marks and liveness matching session state.
    chat.role_id = None;
    chat.handle = None;
    for (runtime, path) in [
        ("claude-code", "claude.svg"),
        ("codex", "openai.svg"),
        ("trae", "trae.svg"),
        ("copilot", "copilot.svg"),
        ("pi", "pi.svg"),
        ("antigravity", "antigravity-icon.png"),
        ("shell", "square-terminal.svg"),
        ("unknown", "message-square.svg"),
    ] {
        chat.agent_runtime = runtime.into();
        for status in [
            SessionStatus::Running,
            SessionStatus::Stopped,
            SessionStatus::Crashed,
        ] {
            chat.status = status;
            let items = local_search_items(&[], std::slice::from_ref(&chat), &[], &[], &[]);
            let result = &items[0];
            assert_eq!(
                result.group,
                if runtime == "shell" {
                    PaletteGroup::Terminals
                } else {
                    PaletteGroup::Chats
                }
            );
            let PaletteLeading::Icon(icon) = &result.leading else {
                panic!("expected icon");
            };
            assert_eq!(icon.role_avatar_seed(), None);
            assert_eq!(icon.asset_path(), path);
            assert_eq!(result.live, status == SessionStatus::Running);
        }
    }
}

#[test]
fn switch_theme_catalog_lists_all_twelve_themes_grouped_dark_then_light() {
    let settings = AppSettings::default();
    let items = switch_theme_items(
        &settings,
        ThemeVariant::Carbon,
        Some(ThemeVariant::CatppuccinMocha),
    );
    assert_eq!(items.len(), 12);
    let visible = build_visible_palette(&items, "", &[]);
    assert_eq!(
        visible
            .groups
            .iter()
            .map(|group| (group.group, group.items.len()))
            .collect::<Vec<_>>(),
        [
            (PaletteGroup::DarkThemes, 6),
            (PaletteGroup::LightThemes, 6)
        ]
    );
    assert!(visible.groups[0].items[0].is_checked);
    assert_eq!(
        visible.groups[0].items[0].context.as_deref(),
        Some("Active")
    );
    assert_eq!(visible.groups[0].items[1].label, "Catppuccin Mocha");
    assert_eq!(
        visible.groups[0].items[1].context.as_deref(),
        Some("Previewing · Enter to apply, Esc to revert")
    );
    assert_eq!(
        visible.groups[1].items[0].context.as_deref(),
        Some("Saved light theme")
    );
}

#[test]
fn settings_catalog_lists_all_pages_in_nav_groups_order() {
    let items = settings_items(Some("0.21.1"));
    let expected_panes: Vec<SettingsPane> = NAV_GROUPS
        .iter()
        .flat_map(|(_, panes)| panes.iter().copied())
        .collect();
    assert_eq!(items.len(), 15);
    assert!(items.iter().all(|item| item.id != "settings-missions"));
    let actual_panes: Vec<SettingsPane> = items
        .iter()
        .map(|item| match item.destination {
            PaletteDestination::SettingsPage(pane) => pane,
            _ => panic!("expected SettingsPage"),
        })
        .collect();
    assert_eq!(actual_panes, expected_panes);
    let updates = items
        .iter()
        .find(|item| item.destination == PaletteDestination::SettingsPage(SettingsPane::Updates))
        .unwrap();
    assert!(updates.context.as_deref().unwrap().contains("0.21.1"));

    // English Files settings lives under Panes and matches its controls.
    let files_item = items
        .iter()
        .find(|item| item.destination == PaletteDestination::SettingsPage(SettingsPane::Files))
        .expect("Files settings item");
    assert_eq!(files_item.group, PaletteGroup::SettingsPanes);
    assert_eq!(files_item.group.heading(), "PANES");
    for query in [
        "panes",
        "enable files",
        "file tree",
        "changes",
        "markdown",
        "file icons",
        "diff layout",
    ] {
        let matches = build_visible_palette(&items, query, &[]);
        assert!(
            matches
                .groups
                .iter()
                .flat_map(|group| &group.items)
                .any(|item| item.destination
                    == PaletteDestination::SettingsPage(SettingsPane::Files)),
            "Settings palette query {query:?} should find Panes → Files"
        );
    }
    i18n::testing::with_locale(i18n::Locale::SimplifiedChinese, || {
        let zh_items = settings_items(None);
        let zh_files = zh_items
            .iter()
            .find(|item| item.destination == PaletteDestination::SettingsPage(SettingsPane::Files))
            .expect("zh Files settings item");
        assert_eq!(zh_files.group, PaletteGroup::SettingsPanes);
        assert_eq!(zh_files.group.heading(), "窗格");
        for query in ["窗格", "启用文件", "panes"] {
            let matches = build_visible_palette(&zh_items, query, &[]);
            assert!(
                matches
                    .groups
                    .iter()
                    .flat_map(|group| &group.items)
                    .any(|item| item.destination
                        == PaletteDestination::SettingsPage(SettingsPane::Files)),
                "zh Settings palette query {query:?} should find 窗格 → 文件"
            );
        }
    });
    assert!(build_visible_palette(&items, "hidden files", &[]).is_empty());
    assert!(build_visible_palette(&items, "wrap", &[]).is_empty());
}

#[test]
fn search_matches_literal_at_handles_and_theme_status_contexts_stably_during_preview() {
    // Roles and untitled handled chats both match literal "@handle" as well as bare "handle".
    let mut untitled_role_chat = sample_chat("chat-role", "codex", None);
    untitled_role_chat.handle = Some("coder".into());
    untitled_role_chat.cwd = Some("/tmp/runner".into());
    let role = sample_role("role-1", "coder", "Principal Engineer");
    let places = local_search_items(&[], &[untitled_role_chat], &[role], &[], &[]);
    for query in ["@coder", "coder"] {
        let visible = build_visible_palette(&places, query, &[]);
        assert_eq!(flat_ids(&visible), ["chat-role", "role-1"], "{query}");
    }

    // Switch theme searches static Active / Saved dark / Saved light status in English & zh-hans.
    let settings = AppSettings::default();
    for locale in [i18n::Locale::English, i18n::Locale::SimplifiedChinese] {
        i18n::testing::with_locale(locale, || {
            let items = switch_theme_items(
                &settings,
                ThemeVariant::Carbon,
                Some(ThemeVariant::RunnerLight),
            );
            for active_query in ["active", i18n::text("palette.theme.active")] {
                let matched = build_visible_palette(&items, active_query, &[]);
                assert_eq!(flat_ids(&matched), ["theme-carbon"], "{active_query}");
            }
            for saved_query in [
                "saved",
                "saved light",
                i18n::text("palette.theme.saved_light"),
            ] {
                let matched = build_visible_palette(&items, saved_query, &[]);
                assert_eq!(flat_ids(&matched), ["theme-runner-light"], "{saved_query}");
            }
            // Transient preview label does not destabilize filtering when arrowing across themes.
            assert!(build_visible_palette(&items, "previewing", &[]).is_empty());
        });
    }

    // End-to-end live preview stability: typing "saved" inside [Switch theme] matches Runner Light,
    // previews it live (changing displayed context to Previewing), and keeps it matched & selected.
    use crate::surfaces::start_chat::tests::modal_harness;
    use crate::surfaces::start_chat::ChatMode;
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let palette = harness.read_root(|root, _| root.command_palette.clone());
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.set_theme_intent(ThemeIntent::Dark, cx);
        root.set_dark_theme(DarkTheme::Runner, cx);
        root.set_light_theme(LightTheme::RunnerLight, cx);
        root.sync_theme(window, cx);
    });
    harness.visual.run_until_parked();
    harness.visual.update(|window, cx| {
        palette.update(cx, |palette, cx| {
            palette.open(window, cx);
            palette.push_scope(PaletteScope::SwitchTheme, window, cx);
        });
    });
    harness.visual.run_until_parked();
    harness.visual.simulate_input("saved");
    harness.visual.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::RunnerLight);
    palette.read_with(&harness.visual, |palette, cx| {
        let visible = palette.visible_palette(cx);
        assert_eq!(flat_ids(&visible), ["theme-runner-light"]);
        assert_eq!(palette.active_index, 0);
        assert_eq!(
            visible.get(0).unwrap().context.as_deref(),
            Some(i18n::text("palette.theme.previewing"))
        );
    });
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::Carbon);
}

#[test]
fn chat_label_and_search_match_the_shipped_composition() {
    assert_eq!(chat_label(Some("coder"), "Codex", None), "@coder");
    assert_eq!(
        chat_label(Some("coder"), "Codex", Some("Release prep")),
        "Release prep"
    );
    assert_eq!(chat_label(None, "Shell", None), "Shell");
    assert_eq!(
        chat_search_text(
            Some("Coder"),
            "Codex",
            Some("Release Prep"),
            Some("/Users/Jason/Runner"),
            Some("runner"),
        ),
        "coder release prep /users/jason/runner runner"
    );
}

#[test]
fn shell_sessions_are_terminal_palette_items_not_chats() {
    assert_eq!(session_palette_group("shell"), PaletteGroup::Terminals);
    assert_eq!(session_palette_group("codex"), PaletteGroup::Chats);
}

#[test]
fn palette_switch_sidebar_view_is_translated_searchable_and_executes() {
    let settings = AppSettings::default();
    for locale in [i18n::Locale::English, i18n::Locale::SimplifiedChinese] {
        i18n::testing::with_locale(locale, || {
            let items = root_items_for(
                &settings,
                ActiveScopes::default(),
                ThemeVariant::Carbon,
                None,
                false,
                None,
            );
            for query in [
                "switch sidebar view",
                i18n::text("keymap.switch-sidebar-view.title"),
            ] {
                let visible = build_visible_palette(&items, query, &[]);
                assert_eq!(visible.len(), 1);
                let matched = visible.get(0).unwrap();
                assert_eq!(
                    matched.destination,
                    PaletteDestination::KeymapAction(KeymapCommand::SwitchSidebarView)
                );
                assert_eq!(
                    matched.label,
                    i18n::text("keymap.switch-sidebar-view.title")
                );
            }
        });
    }

    use crate::surfaces::start_chat::tests::modal_harness;
    use crate::surfaces::start_chat::ChatMode;
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let palette = harness.read_root(|root, _| root.command_palette.clone());
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.set_sidebar_collapsed(true, true, cx);
        root.root_focus.focus(window, cx);
    });
    harness.visual.update(|window, cx| {
        palette.update(cx, |palette, cx| {
            palette.open(window, cx);
            palette.query = "switch sidebar view".into();
            palette.select(0, false, window, cx);
        });
    });
    harness.visual.run_until_parked();
    harness.read_root(|root, cx| {
        assert!(!root.front_page_sidebar_collapsed());
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::Active)
        );
    });
}

#[test]
fn palette_new_chat_starts_in_recents_with_no_project() {
    use crate::surfaces::start_chat::tests::{modal_harness, project_fixture};
    use crate::surfaces::start_chat::ChatMode;
    use runner_core::protocol::project::ProjectScope;

    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let projects = project_fixture(&mut harness);
    let project = projects[0].id.clone();
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.open_sidebar_chat_modal(ProjectScope::Project(project.clone()), window, cx);
    });
    let palette = harness.read_root(|root, cx| {
        let target = root.front_page_client(cx).target;
        assert_eq!(
            root.launchers.page_project(&target, cx),
            Some(project.clone())
        );
        root.command_palette.clone()
    });
    harness.visual.update(|window, cx| {
        palette.update(cx, |palette, cx| {
            palette.open(window, cx);
            palette.query = "New chat".into();
            assert_eq!(
                palette.visible_palette(cx).get(0).unwrap().destination,
                PaletteDestination::KeymapAction(KeymapCommand::NewTab)
            );
            palette.select(0, false, window, cx);
        });
    });
    harness.visual.run_until_parked();
    harness.act(|root, _, cx| {
        assert_eq!(root.route, crate::surfaces::AppRoute::Launcher);
        let target = root.front_page_client(cx).target;
        assert_eq!(root.launchers.page_project(&target, cx), None);
        assert_eq!(root.active_project_id(cx), None);
    });
}

#[test]
fn palette_entry_points_esc_backspace_pill_dismiss_and_focus_restore() {
    use crate::surfaces::start_chat::tests::modal_harness;
    use crate::surfaces::start_chat::ChatMode;

    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let palette = harness.read_root(|root, _| root.command_palette.clone());
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.set_route(AppRoute::RoleDetail("role".into()), cx);
        window.activate_window();
        root.root_focus.focus(window, cx);
    });
    harness.visual.run_until_parked();
    harness.act(|root, window, _| {
        assert!(root.root_focus.is_focused(window));
    });

    // 1. Clicking the sidebar button opens [Search] directly; one Esc dismisses and restores focus.
    let sidebar_btn = harness.visual.debug_bounds("SIDEBAR_SEARCH").unwrap();
    harness
        .visual
        .simulate_click(sidebar_btn.center(), gpui::Modifiers::default());
    harness.visual.run_until_parked();
    palette.read_with(&harness.visual, |palette, _| {
        assert!(palette.is_open());
        assert_eq!(palette.scope(), PaletteScope::Search);
        assert!(palette.direct_entry);
    });
    assert!(harness
        .visual
        .debug_bounds("COMMAND_PALETTE_PILL")
        .is_some());
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    assert!(!palette.read_with(&harness.visual, |palette, _| palette.is_open()));
    harness.act(|root, window, _| {
        assert!(root.root_focus.is_focused(window));
    });

    // 2. Typing a command inside [Search] renders the Backspace empty-state hint; Backspace on
    // non-empty input deletes a character without popping; Backspace on empty input pops to Root.
    harness
        .visual
        .simulate_click(sidebar_btn.center(), gpui::Modifiers::default());
    harness.visual.run_until_parked();
    harness.visual.simulate_input("zoom");
    harness.visual.run_until_parked();
    assert!(harness
        .visual
        .debug_bounds("PALETTE_SEARCH_EMPTY_HINT")
        .is_some());
    harness.visual.simulate_keystrokes("backspace");
    harness.visual.run_until_parked();
    palette.read_with(&harness.visual, |palette, _| {
        assert_eq!(palette.scope(), PaletteScope::Search);
        assert_eq!(palette.query, "zoo");
    });
    harness
        .visual
        .simulate_keystrokes("backspace backspace backspace");
    harness.visual.run_until_parked();
    palette.read_with(&harness.visual, |palette, _| {
        assert_eq!(palette.scope(), PaletteScope::Search);
        assert_eq!(palette.query, "");
    });
    harness.visual.simulate_keystrokes("backspace");
    harness.visual.run_until_parked();
    palette.read_with(&harness.visual, |palette, _| {
        assert!(palette.is_open());
        assert_eq!(palette.scope(), PaletteScope::Root);
        assert!(!palette.direct_entry);
    });
    assert!(harness
        .visual
        .debug_bounds("COMMAND_PALETTE_ROOT_GLYPH")
        .is_some());

    // 3. Pushing [Search] from Root makes Esc step back to Root, and second Esc dismiss.
    harness.visual.simulate_input("Search");
    harness.visual.run_until_parked();
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    palette.read_with(&harness.visual, |palette, _| {
        assert_eq!(palette.scope(), PaletteScope::Search);
        assert!(!palette.direct_entry);
    });
    // Clicking × on the pill pops back to Root while keeping focus inside the input.
    let pill_dismiss = harness
        .visual
        .debug_bounds("COMMAND_PALETTE_PILL_DISMISS")
        .unwrap();
    harness
        .visual
        .simulate_click(pill_dismiss.center(), gpui::Modifiers::default());
    harness.visual.run_until_parked();
    palette.read_with(&harness.visual, |palette, _| {
        assert!(palette.is_open());
        assert_eq!(palette.scope(), PaletteScope::Root);
    });
    // Push [Search] again, verify first Esc returns to Root, second Esc closes.
    harness.visual.simulate_input("Search");
    harness.visual.run_until_parked();
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    assert_eq!(
        palette.read_with(&harness.visual, |palette, _| palette.scope()),
        PaletteScope::Search
    );
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    palette.read_with(&harness.visual, |palette, _| {
        assert!(palette.is_open());
        assert_eq!(palette.scope(), PaletteScope::Root);
    });
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    assert!(!palette.read_with(&harness.visual, |palette, _| palette.is_open()));

    // 4. Platform shortcut opens Search directly on all platforms.
    harness.visual.update(|_, cx| {
        crate::keymap::install_bindings(
            cx,
            &crate::keymap::KeymapOverrides::new(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });
    harness.act(|root, window, cx| root.root_focus.focus(window, cx));
    harness.visual.run_until_parked();
    harness
        .visual
        .simulate_keystrokes(&crate::keymap::platform_default("cmd-k"));
    harness.visual.run_until_parked();
    palette.read_with(&harness.visual, |palette, _| {
        assert!(palette.is_open());
        assert_eq!(palette.scope(), PaletteScope::Search);
        assert!(palette.direct_entry);
    });
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    assert!(!palette.read_with(&harness.visual, |palette, _| palette.is_open()));

    // 5. Shift+Cmd+P (macOS) / Ctrl+Shift+P (Windows/Linux) opens Root directly.
    harness.act(|root, window, cx| root.root_focus.focus(window, cx));
    harness.visual.run_until_parked();
    harness
        .visual
        .simulate_keystrokes(&crate::keymap::platform_default("shift-cmd-p"));
    harness.visual.run_until_parked();
    palette.read_with(&harness.visual, |palette, _| {
        assert!(palette.is_open());
        assert_eq!(palette.scope(), PaletteScope::Root);
    });
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    assert!(!palette.read_with(&harness.visual, |palette, _| palette.is_open()));
}

#[test]
fn switch_theme_pill_previews_live_reverts_on_esc_and_backspace_and_persists_on_enter() {
    use crate::surfaces::start_chat::tests::modal_harness;
    use crate::surfaces::start_chat::ChatMode;

    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let palette = harness.read_root(|root, _| root.command_palette.clone());
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.set_theme_intent(ThemeIntent::Dark, cx);
        root.set_dark_theme(DarkTheme::Runner, cx);
        root.sync_theme(window, cx);
    });
    harness.visual.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::Carbon);

    // Open Root -> push [Switch theme]. Active theme (Runner) is selected with no preview flash.
    harness.visual.update(|window, cx| {
        palette.update(cx, |palette, cx| palette.open(window, cx));
    });
    harness.visual.run_until_parked();
    harness.visual.simulate_input("Switch theme");
    harness.visual.run_until_parked();
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    palette.read_with(&harness.visual, |palette, _| {
        assert_eq!(palette.scope(), PaletteScope::SwitchTheme);
        assert_eq!(palette.active_index, 0);
    });
    assert_eq!(theme::active_variant(), ThemeVariant::Carbon);

    // Arrow down -> live preview Catppuccin Mocha without mutating saved AppSettings.
    harness.visual.simulate_keystrokes("down");
    harness.visual.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::CatppuccinMocha);
    harness.read_root(|root, cx| {
        assert_eq!(root.settings(cx).dark_app_theme, DarkTheme::Runner);
        assert_eq!(
            root.app_store.read(cx).theme_preview(),
            Some(ThemeVariant::CatppuccinMocha)
        );
    });

    // Escape reverts preview and steps back to Root.
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::Carbon);
    palette.read_with(&harness.visual, |palette, _| {
        assert!(palette.is_open());
        assert_eq!(palette.scope(), PaletteScope::Root);
    });

    // Re-enter [Switch theme], arrow down, then Backspace on empty input -> reverts to Root.
    harness.visual.simulate_input("Switch theme");
    harness.visual.run_until_parked();
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    harness.visual.simulate_keystrokes("down down");
    harness.visual.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::RosePineMoon);
    harness.visual.simulate_keystrokes("backspace");
    harness.visual.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::Carbon);
    assert_eq!(
        palette.read_with(&harness.visual, |palette, _| palette.scope()),
        PaletteScope::Root
    );

    // Re-enter [Switch theme], arrow down, then click pill × -> reverts preview and pops to Root.
    harness.visual.simulate_input("Switch theme");
    harness.visual.run_until_parked();
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    harness.visual.simulate_keystrokes("down");
    harness.visual.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::CatppuccinMocha);
    let pill_dismiss = harness
        .visual
        .debug_bounds("COMMAND_PALETTE_PILL_DISMISS")
        .unwrap();
    harness
        .visual
        .simulate_click(pill_dismiss.center(), gpui::Modifiers::default());
    harness.visual.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::Carbon);
    palette.read_with(&harness.visual, |palette, _| {
        assert!(palette.is_open());
        assert_eq!(palette.scope(), PaletteScope::Root);
    });

    // Re-enter [Switch theme], filter to a Light theme ("Catppuccin Latte"), Enter persists both
    // light_app_theme AND switches ThemeIntent to Light!
    harness.visual.simulate_input("Switch theme");
    harness.visual.run_until_parked();
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    harness.visual.simulate_input("Catppuccin Latte");
    harness.visual.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::CatppuccinLatte);
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    assert!(!palette.read_with(&harness.visual, |palette, _| palette.is_open()));
    assert_eq!(theme::active_variant(), ThemeVariant::CatppuccinLatte);
    harness.read_root(|root, cx| {
        assert_eq!(root.settings(cx).app_theme, ThemeIntent::Light);
        assert_eq!(
            root.settings(cx).light_app_theme,
            LightTheme::CatppuccinLatte
        );
        assert_eq!(root.app_store.read(cx).theme_preview(), None);
        assert_eq!(
            root.settings(cx)
                .palette_recent_commands
                .first()
                .map(String::as_str),
            Some("switch-theme")
        );
    });
}

#[test]
fn settings_pill_opens_every_settings_page() {
    use crate::surfaces::start_chat::tests::modal_harness;
    use crate::surfaces::start_chat::ChatMode;

    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let palette = harness.read_root(|root, _| root.command_palette.clone());
    harness.act(|root, _, _| root.start_chat_modal = None);

    let all_panes: Vec<SettingsPane> = NAV_GROUPS
        .iter()
        .flat_map(|(_, panes)| panes.iter().copied())
        .collect();
    assert_eq!(all_panes.len(), 15);

    for (index, expected_pane) in all_panes.into_iter().enumerate() {
        harness.act(|root, window, cx| {
            if root.route == AppRoute::Settings {
                root.leave_settings(window, cx);
            }
        });
        harness.visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                palette.open(window, cx);
                palette.push_scope(PaletteScope::Settings, window, cx);
                palette.select(index, false, window, cx);
            });
        });
        harness.visual.run_until_parked();
        harness.read_root(|root, _| {
            assert_eq!(root.route, AppRoute::Settings, "{expected_pane:?}");
            assert_eq!(root.settings_page.pane, expected_pane);
        });
    }
}

#[test]
fn root_commands_update_zoom_terminal_font_size_and_appearance_settings() {
    use crate::surfaces::start_chat::tests::modal_harness;
    use crate::surfaces::start_chat::ChatMode;

    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let palette = harness.read_root(|root, _| root.command_palette.clone());
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.root_focus.focus(window, cx);
    });
    harness.visual.run_until_parked();

    let run_root_cmd = |harness: &mut crate::surfaces::start_chat::tests::ModalHarness,
                        query: &str| {
        harness.visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                palette.open(window, cx);
                palette.query = query.into();
                palette.select(0, false, window, cx);
            });
        });
        harness.visual.run_until_parked();
    };

    // Zoom in / Zoom out / Reset zoom via captured-focus GPUI action dispatch.
    run_root_cmd(&mut harness, "Zoom in");
    harness.read_root(|root, cx| assert!(root.settings(cx).app_zoom > 1.0));
    run_root_cmd(&mut harness, "Zoom out");
    harness.read_root(|root, cx| assert_eq!(root.settings(cx).app_zoom, 1.0));
    run_root_cmd(&mut harness, "Zoom in");
    run_root_cmd(&mut harness, "Reset zoom");
    harness.read_root(|root, cx| assert_eq!(root.settings(cx).app_zoom, 1.0));

    // Terminal font size steppers + bounds clamping + reset.
    run_root_cmd(&mut harness, "Increase terminal font size");
    harness.read_root(|root, cx| {
        assert_eq!(
            root.settings(cx).terminal_font_size,
            TERMINAL_FONT_SIZE_DEFAULT + 1
        )
    });
    run_root_cmd(&mut harness, "Decrease terminal font size");
    harness.read_root(|root, cx| {
        assert_eq!(
            root.settings(cx).terminal_font_size,
            TERMINAL_FONT_SIZE_DEFAULT
        )
    });
    harness.act(|root, _, cx| root.set_terminal_font_size(TERMINAL_FONT_SIZE_MAX, cx));
    run_root_cmd(&mut harness, "Increase terminal font size");
    harness.read_root(|root, cx| {
        assert_eq!(root.settings(cx).terminal_font_size, TERMINAL_FONT_SIZE_MAX)
    });
    harness.act(|root, _, cx| root.set_terminal_font_size(TERMINAL_FONT_SIZE_MIN, cx));
    run_root_cmd(&mut harness, "Decrease terminal font size");
    harness.read_root(|root, cx| {
        assert_eq!(root.settings(cx).terminal_font_size, TERMINAL_FONT_SIZE_MIN)
    });
    run_root_cmd(&mut harness, "Reset terminal font size");
    harness.read_root(|root, cx| {
        assert_eq!(
            root.settings(cx).terminal_font_size,
            TERMINAL_FONT_SIZE_DEFAULT
        )
    });

    // Appearance mode toggles & macOS window material.
    run_root_cmd(&mut harness, "Switch to light mode");
    harness.read_root(|root, cx| assert_eq!(root.settings(cx).app_theme, ThemeIntent::Light));
    run_root_cmd(&mut harness, "Toggle light / dark mode");
    harness.read_root(|root, cx| assert_eq!(root.settings(cx).app_theme, ThemeIntent::Dark));
    run_root_cmd(&mut harness, "Use system mode");
    harness.read_root(|root, cx| assert_eq!(root.settings(cx).app_theme, ThemeIntent::Auto));

    #[cfg(target_os = "macos")]
    {
        let before = harness.read_root(|root, cx| root.settings(cx).window_material);
        run_root_cmd(&mut harness, "Toggle window material");
        let after = harness.read_root(|root, cx| root.settings(cx).window_material);
        assert_ne!(before, after);
    }
}

#[test]
fn palette_dispatches_scoped_split_pane_actions_to_captured_focus() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        let conn = store.test_core.db.get().unwrap();
        let layout = crate::PaneLayout::single(Some("direct-agent"), &[]);
        runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
            .unwrap();
        let nodes = runner_daemon::repo::node::list(&conn).unwrap();
        drop(conn);
        store.nodes = nodes;
    });
    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "palette-split-dispatch".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate_session("direct-agent"));
        root.route = AppRoute::Chat;
        root.sync_active_chat_detail(cx);
        root
    });
    let palette = window
        .read_with(&cx, |root, _| root.command_palette.clone())
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
    window
        .update(&mut visual, |root, window, cx| {
            window.activate_window();
            root.root_focus.focus(window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    // Before splitting, ChatSplit commands are gated out; run "Split right" via Root palette.
    visual.update(|window, cx| {
        palette.update(cx, |palette, cx| {
            palette.open(window, cx);
            assert!(!palette.contains_item("pane-previous"));
            assert!(!palette.contains_item("pane-next"));
            palette.query = "Split right".into();
            assert_eq!(
                palette.visible_palette(cx).get(0).unwrap().id,
                "split-pane-right"
            );
            palette.select(0, false, window, cx);
        });
    });
    visual.run_until_parked();

    let (first_pane, second_pane) = window
        .read_with(&visual, |root, _| {
            let layout = root.tabs.active().unwrap();
            let leaves = layout.root.leaves();
            assert_eq!(leaves.len(), 2);
            (leaves[0].id.clone(), leaves[1].id.clone())
        })
        .unwrap();

    // Focus the second pane inside the split tab (ChatSplit context is now active) and run
    // "Previous chat pane" via the palette.
    window
        .update(&mut visual, |root, window, cx| {
            root.focus_pane(&second_pane, cx);
            root.chat_focus.focus(window, cx);
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();

    visual.update(|window, cx| {
        palette.update(cx, |palette, cx| {
            palette.open(window, cx);
            assert!(palette.contains_item("pane-previous"));
            assert!(palette.contains_item("pane-next"));
            palette.query = "Previous chat pane".into();
            assert_eq!(
                palette.visible_palette(cx).get(0).unwrap().id,
                "pane-previous"
            );
            palette.select(0, false, window, cx);
        });
    });
    visual.run_until_parked();

    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.tabs.active().unwrap().focused_pane_id, first_pane);
        })
        .unwrap();
}

#[test]
fn theme_preview_is_owned_per_palette_and_clears_when_previewing_window_closes() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        store.update_settings(
            |settings| {
                settings.app_theme = ThemeIntent::Dark;
                settings.dark_app_theme = DarkTheme::Runner;
                true
            },
            false,
            cx,
        );
    });

    let window_a = cx.add_window(|window, cx| {
        NativeRoot::new(
            "palette-preview-a".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let window_b = cx.add_window(|window, cx| {
        NativeRoot::new(
            "palette-preview-b".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let palette_a = window_a
        .read_with(&cx, |root, _| root.command_palette.clone())
        .unwrap();
    let palette_b = window_b
        .read_with(&cx, |root, _| root.command_palette.clone())
        .unwrap();
    let mut visual_a = gpui::VisualTestContext::from_window(window_a.into(), &cx);
    let mut visual_b = gpui::VisualTestContext::from_window(window_b.into(), &cx);
    visual_a.run_until_parked();
    visual_b.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::Carbon);

    // Window A previews Catppuccin Mocha inside [Switch theme].
    visual_a.update(|window, cx| {
        palette_a.update(cx, |palette, cx| {
            palette.open(window, cx);
            palette.push_scope(PaletteScope::SwitchTheme, window, cx);
        });
    });
    visual_a.run_until_parked();
    visual_a.simulate_keystrokes("down");
    visual_a.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::CatppuccinMocha);
    assert_eq!(
        store.read_with(&cx, |store, _| store.theme_preview()),
        Some(ThemeVariant::CatppuccinMocha)
    );

    // Window B opens an ordinary [Search] palette and dismisses with Esc; Window A's preview stays.
    visual_b.update(|window, cx| {
        palette_b.update(cx, |palette, cx| palette.open_search_direct(window, cx));
    });
    visual_b.run_until_parked();
    visual_b.simulate_keystrokes("escape");
    visual_b.run_until_parked();
    assert!(!palette_b.read_with(&visual_b, |palette, _| palette.is_open()));
    assert_eq!(
        store.read_with(&cx, |store, _| store.theme_preview()),
        Some(ThemeVariant::CatppuccinMocha)
    );
    assert_eq!(theme::active_variant(), ThemeVariant::CatppuccinMocha);

    // Closing Window A via native close teardown clears its preview and restores persisted theme.
    window_a
        .update(&mut visual_a, |root, window, cx| {
            root.prepare_window_close(window, cx);
        })
        .unwrap();
    visual_a.run_until_parked();
    assert_eq!(store.read_with(&cx, |store, _| store.theme_preview()), None);
    assert_eq!(theme::active_variant(), ThemeVariant::Carbon);

    // Surviving Window B re-syncs to the persisted Carbon theme.
    window_b
        .update(&mut visual_b, |root, window, cx| {
            root.sync_theme(window, cx);
        })
        .unwrap();
    assert_eq!(theme::active_variant(), ThemeVariant::Carbon);
}

#[test]
fn switch_theme_apply_resolves_live_persisted_mode_after_interleaved_window_edit() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        store.update_settings(
            |settings| {
                settings.app_theme = ThemeIntent::Dark;
                settings.dark_app_theme = DarkTheme::Runner;
                settings.light_app_theme = LightTheme::RunnerLight;
                true
            },
            false,
            cx,
        );
    });

    let window_a = cx.add_window(|window, cx| {
        NativeRoot::new(
            "palette-apply-a".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let window_b = cx.add_window(|window, cx| {
        NativeRoot::new(
            "palette-apply-b".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let palette_a = window_a
        .read_with(&cx, |root, _| root.command_palette.clone())
        .unwrap();
    let palette_b = window_b
        .read_with(&cx, |root, _| root.command_palette.clone())
        .unwrap();
    let mut visual_a = gpui::VisualTestContext::from_window(window_a.into(), &cx);
    let mut visual_b = gpui::VisualTestContext::from_window(window_b.into(), &cx);
    visual_a.run_until_parked();
    visual_b.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::Carbon);

    // 1. Window A opens [Switch theme] while persisted mode is Dark.
    visual_a.update(|window, cx| {
        palette_a.update(cx, |palette, cx| {
            palette.open(window, cx);
            palette.push_scope(PaletteScope::SwitchTheme, window, cx);
        });
    });
    visual_a.run_until_parked();

    // 2. While A's picker stays open, Window B switches persisted mode to Light via Root.
    visual_b.update(|window, cx| {
        palette_b.update(cx, |palette, cx| {
            palette.open(window, cx);
            palette.query = "Switch to light mode".into();
            palette.select(0, false, window, cx);
        });
    });
    visual_b.run_until_parked();
    assert_eq!(
        store.read_with(&cx, |store, _| store.settings.app_theme),
        ThemeIntent::Light
    );

    // 3. Return to Window A, highlight Catppuccin Mocha (a dark theme), and press Enter.
    // Apply time must inspect the live persisted mode (Light) and flip ThemeIntent to Dark.
    visual_a.simulate_keystrokes("down");
    visual_a.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::CatppuccinMocha);
    visual_a.simulate_keystrokes("enter");
    visual_a.run_until_parked();

    assert!(!palette_a.read_with(&visual_a, |palette, _| palette.is_open()));
    assert_eq!(theme::active_variant(), ThemeVariant::CatppuccinMocha);
    store.read_with(&cx, |store, _| {
        assert_eq!(store.settings.app_theme, ThemeIntent::Dark);
        assert_eq!(store.settings.dark_app_theme, DarkTheme::CatppuccinMocha);
        assert_eq!(store.theme_preview(), None);
    });

    // 4. Same-mode Auto keeps ThemeIntent::Auto while updating the matching polarity's saved theme.
    let system_is_light = window_a
        .update(&mut visual_a, |_, window, _| {
            matches!(
                window.appearance(),
                gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight
            )
        })
        .unwrap();
    store.update(&mut visual_a, |store, cx| {
        store.update_settings(
            |settings| {
                settings.app_theme = ThemeIntent::Auto;
                true
            },
            false,
            cx,
        );
    });
    visual_a.update(|window, cx| {
        palette_a.update(cx, |palette, cx| {
            palette.open(window, cx);
            palette.push_scope(PaletteScope::SwitchTheme, window, cx);
        });
    });
    visual_a.run_until_parked();
    let same_mode_query = if system_is_light {
        "Tokyo Night Day"
    } else {
        "Tokyo Night"
    };
    visual_a.simulate_input(same_mode_query);
    visual_a.run_until_parked();
    visual_a.simulate_keystrokes("enter");
    visual_a.run_until_parked();

    store.read_with(&cx, |store, _| {
        assert_eq!(store.settings.app_theme, ThemeIntent::Auto);
        if system_is_light {
            assert_eq!(store.settings.light_app_theme, LightTheme::TokyoNightDay);
            assert_eq!(theme::active_variant(), ThemeVariant::TokyoNightDay);
        } else {
            assert_eq!(store.settings.dark_app_theme, DarkTheme::TokyoNight);
            assert_eq!(theme::active_variant(), ThemeVariant::TokyoNight);
        }
    });
}

#[cfg(all(test, debug_assertions))]
mod localization_tests {
    use super::*;

    #[test]
    fn palette_refresh_preserves_drafts_and_destination_and_clamps_a_query_with_no_matches() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        i18n::testing::with_locale(i18n::Locale::English, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = gpui::TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let window = cx.add_window(|window, cx| {
                NativeRoot::new(
                    "palette-locale".into(),
                    temp.path().join("logs"),
                    None,
                    None,
                    store,
                    window,
                    cx,
                )
            });
            let palette = window
                .read_with(&cx, |root, _| root.command_palette.clone())
                .unwrap();
            palette.update(&mut cx, |palette, cx| {
                palette.locale_changed(cx);
                assert_eq!(
                    palette
                        .visible_palette(cx)
                        .get(0)
                        .map(|item| item.id.as_str()),
                    Some("search")
                );
                palette.query = "preferences".into();
                assert_eq!(palette.visible_palette(cx).get(0).unwrap().id, "settings");
                palette.query.clear();
            });
            i18n::set_active_locale(i18n::Locale::SimplifiedChinese);
            palette.update(&mut cx, |palette, cx| {
                palette.locale_changed(cx);
                palette.query = "preferences".into();
                assert_eq!(palette.visible_palette(cx).get(0).unwrap().id, "settings");
                palette.query = "新建".into();
                palette.active_index = 2;
                palette
                    .input
                    .update(cx, |field, cx| field.set_text("新建", cx));
                assert_eq!(
                    palette.visible_palette(cx).get(2).unwrap().id,
                    "new-mission"
                );
            });
            i18n::set_active_locale(i18n::Locale::English);
            palette.update(&mut cx, |palette, cx| {
                palette.locale_changed(cx);
                assert_eq!(palette.query, "新建");
                assert_eq!(palette.input.read(cx).text(), "新建");
                assert!(palette.visible_palette(cx).is_empty());
                assert_eq!(palette.active_index, 0);
                palette.query.clear();
                palette.input.update(cx, |field, cx| field.reset("", cx));
                palette.active_index = palette
                    .visible_palette(cx)
                    .position(|item| item.id == "new-mission")
                    .unwrap();
            });
            i18n::set_active_locale(i18n::Locale::SimplifiedChinese);
            palette.update(&mut cx, |palette, cx| {
                palette.locale_changed(cx);
                assert_eq!(
                    palette
                        .visible_palette(cx)
                        .get(palette.active_index)
                        .unwrap()
                        .id,
                    "new-mission"
                );
                assert_eq!(palette.input.read(cx).text(), "");
            });
        });
    }

    #[test]
    fn translated_commands_search_by_label_description_and_original_aliases() {
        let settings = AppSettings::default();
        i18n::testing::with_locale(i18n::Locale::SimplifiedChinese, || {
            let items = root_items_for(
                &settings,
                ActiveScopes::default(),
                ThemeVariant::Carbon,
                None,
                false,
                None,
            );
            assert_eq!(
                build_visible_palette(&items, "新建标签页", &[])
                    .get(0)
                    .unwrap()
                    .id,
                "new-chat"
            );
            assert_eq!(
                build_visible_palette(&items, "新建对话", &[])
                    .get(0)
                    .unwrap()
                    .id,
                "new-chat"
            );
            assert_eq!(
                build_visible_palette(&items, "new tab", &[])
                    .get(0)
                    .unwrap()
                    .id,
                "new-chat"
            );
            assert_eq!(
                build_visible_palette(&items, "当前空窗格", &[])
                    .get(0)
                    .unwrap()
                    .id,
                "new-terminal"
            );
            assert_eq!(
                build_visible_palette(&items, "new chat", &[])
                    .get(0)
                    .unwrap()
                    .id,
                "new-chat"
            );
            assert_eq!(
                build_visible_palette(&items, "shell", &[])
                    .get(0)
                    .unwrap()
                    .id,
                "new-terminal"
            );
            assert_eq!(
                items
                    .iter()
                    .find(|item| item.id == "open-settings")
                    .unwrap()
                    .label,
                "打开设置"
            );
            // Localized Settings pill still matches English page names.
            let pages = settings_items(None);
            assert_eq!(
                build_visible_palette(&pages, "updates", &[])
                    .get(0)
                    .unwrap()
                    .destination,
                PaletteDestination::SettingsPage(SettingsPane::Updates)
            );
            assert_eq!(PaletteGroup::Missions.heading(), "任务");
        });
    }
}

#[cfg(test)]
mod remote_isolation_tests {
    use super::*;
    use crate::surfaces::remote_client::tests::{
        add_window, choose_host, enable_front_page, fixture,
    };
    use gpui::TestAppContext;

    #[test]
    fn palette_new_terminal_uses_a_shell_pane_or_tab_and_never_a_chat_drawer() {
        use crate::surfaces::remote_client::tests::{action_trace, overview};
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for empty_pane in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            enable_front_page(&fake);
            let mut data = overview();
            if empty_pane {
                data.tabs[0].panes = runner_core::companion::Pane::Split {
                    split: runner_core::companion::SplitDirection::Row,
                    sizes: [0.5, 0.5],
                    a: Box::new(runner_core::companion::Pane::Leaf {
                        session: Some("s".into()),
                    }),
                    b: Box::new(runner_core::companion::Pane::Leaf { session: None }),
                };
            }
            fake.set_overview(data);
            let window = add_window(&mut cx, &store, temp.path(), "palette-shell-pane");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            if empty_pane {
                window
                    .update(&mut cx, |root, _, _| {
                        let layout = root.front_page_layout_mut().unwrap();
                        let empty = layout.root.leaves()[1].id.clone();
                        layout.focus_pane(&empty);
                    })
                    .unwrap();
            }
            let palette = window
                .read_with(&cx, |root, _| root.command_palette.clone())
                .unwrap();
            let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
            visual.update(|window, cx| {
                palette.update(cx, |palette, cx| {
                    palette.open(window, cx);
                    palette.query = "New terminal".into();
                    assert_eq!(
                        palette.visible_palette(cx).get(0).unwrap().id,
                        "new-terminal"
                    );
                    palette.select(0, false, window, cx);
                });
            });
            visual.run_until_parked();
            assert_eq!(action_trace(&fake, "startShell").len(), 1);
            let layouts = action_trace(&fake, "layout");
            assert_eq!(layouts.len(), 1);
            assert_eq!(layouts[0]["shells"], serde_json::json!([]));
            assert_eq!(layouts[0]["target"]["kind"], "tab");
            if empty_pane {
                assert_eq!(layouts[0]["target"]["id"], "remote-tab");
                assert_eq!(layouts[0]["panes"]["b"]["session"], "started-session");
                assert_eq!(layouts[0]["panes"]["a"]["session"], "s");
            } else {
                assert_ne!(layouts[0]["target"]["id"], "remote-tab");
                assert_eq!(layouts[0]["panes"]["session"], "started-session");
            }
        }
    }

    #[test]
    fn remote_palette_return_navigates_mission_and_chat_without_reentering_the_palette() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        cx.update(|cx| {
            crate::keymap::install_bindings(
                cx,
                &crate::keymap::KeymapOverrides::new(),
                crate::keymap::TerminalCtrlKeys::RunnerFirst,
                false,
            )
        });
        let (store, fake, _) = fixture(&mut cx, temp.path());
        crate::surfaces::remote_client::tests::enable_missions(&fake);
        let window = add_window(&mut cx, &store, temp.path(), "palette-remote-navigation");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let palette = window
            .read_with(&cx, |root, _| root.command_palette.clone())
            .unwrap();
        let saved_route = window.read_with(&cx, |root, _| root.route.clone()).unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
        window
            .update(&mut visual, |root, window, cx| {
                window.activate_window();
                root.root_focus.focus(window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        let local_calls = fake.local_call_count();
        for (query, expected) in [
            (
                "Remote mission",
                crate::surfaces::remote_client::RemoteItem::Mission("remote-mission".into()),
            ),
            (
                "Remote session",
                crate::surfaces::remote_client::RemoteItem::Tab("remote-tab".into()),
            ),
        ] {
            window
                .update(&mut visual, |root, window, cx| {
                    root.root_focus.focus(window, cx);
                })
                .unwrap();
            let search_btn = visual.debug_bounds("SIDEBAR_SEARCH").unwrap();
            visual.simulate_click(search_btn.center(), Default::default());
            visual.run_until_parked();
            palette.update(&mut visual, |palette, cx| {
                assert!(palette.open);
                assert_eq!(palette.scope, PaletteScope::Search);
                palette
                    .input
                    .update(cx, |input, cx| input.set_text(query, cx));
            });
            visual.run_until_parked();
            palette.read_with(&visual, |palette, cx| {
                assert_eq!(palette.visible_palette(cx).len(), 1);
            });
            visual.simulate_keystrokes("enter");
            visual.run_until_parked();
            window
                .read_with(&visual, |root, _| {
                    assert_eq!(root.remote_client.workspace().unwrap().computer.id, "host");
                    assert!(
                        root.remote_client.workspace().unwrap().active.as_ref() == Some(&expected),
                        "{query}"
                    );
                    assert_eq!(root.route, saved_route);
                })
                .unwrap();
            assert!(!palette.read_with(&visual, |palette, _| palette.open));
        }
        assert_eq!(fake.local_call_count(), local_calls);
    }

    #[test]
    fn queued_remote_palette_navigation_is_cancelled_by_target_change_or_reopen() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for cancel in ["target", "reopen", "generation"] {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, clients) = fixture(&mut cx, temp.path());
            crate::surfaces::remote_client::tests::enable_missions(&fake);
            let window = add_window(&mut cx, &store, temp.path(), "palette-stale-navigation");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            let (shell, palette, saved_route) = window
                .update(&mut cx, |root, _, cx| {
                    (
                        cx.entity(),
                        root.command_palette.clone(),
                        root.route.clone(),
                    )
                })
                .unwrap();
            let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
            visual.update(|window, cx| {
                palette.update(cx, |palette, cx| {
                    palette.open_search_direct(window, cx);
                    palette.query = "Remote mission".into();
                    assert_eq!(palette.visible_palette(cx).len(), 1);
                    palette.select(0, false, window, cx);
                });
                match cancel {
                    "target" => {
                        shell.update(cx, |root, cx| root.return_to_this_computer(window, cx))
                    }
                    "reopen" => palette.update(cx, |palette, cx| palette.open(window, cx)),
                    _ => clients.update(cx, |clients, _| clients.invalidate_capabilities("host")),
                }
            });
            visual.run_until_parked();
            window
                .read_with(&visual, |root, cx| {
                    assert_eq!(root.route, saved_route);
                    assert!(root.mission_workspace.read(cx).mission_id.is_none());
                    if cancel == "target" {
                        assert!(root.remote_client.is_local());
                    } else {
                        assert!(
                            root.remote_client.workspace().unwrap().active
                                == Some(crate::surfaces::remote_client::RemoteItem::Tab(
                                    "remote-tab".into()
                                ))
                        );
                    }
                })
                .unwrap();
            assert_eq!(
                palette.read_with(&visual, |palette, _| palette.open),
                cancel == "reopen"
            );
        }
    }

    #[test]
    fn local_palette_destination_keeps_its_synchronous_dispatch() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, _, _) = fixture(&mut cx, temp.path());
        let window = add_window(&mut cx, &store, temp.path(), "palette-local-dispatch");
        let (shell, palette) = window
            .update(&mut cx, |root, _, cx| {
                (cx.entity(), root.command_palette.clone())
            })
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                palette.open(window, cx);
                palette.push_scope(PaletteScope::Settings, window, cx);
                palette.query = "Updates".into();
                assert_eq!(palette.visible_palette(cx).len(), 1);
                palette.select(0, false, window, cx);
            });
            assert_eq!(shell.read(cx).route, AppRoute::Settings);
            assert_eq!(shell.read(cx).settings_page.pane, SettingsPane::Updates);
        });
        visual.run_until_parked();
        assert!(!palette.read_with(&visual, |palette, _| palette.open));
    }

    #[test]
    fn disappeared_remote_chat_keeps_the_palette_query_and_focus_for_retry() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        crate::surfaces::remote_client::tests::enable_missions(&fake);
        let window = add_window(&mut cx, &store, temp.path(), "palette-missing-chat");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let (shell, palette) = window
            .update(&mut cx, |root, _, cx| {
                (cx.entity(), root.command_palette.clone())
            })
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                palette.open_search_direct(window, cx);
                palette.query = "Remote session".into();
                palette
                    .input
                    .update(cx, |input, cx| input.set_text("Remote session", cx));
                assert_eq!(palette.visible_palette(cx).len(), 1);
                palette.select(0, false, window, cx);
            });
            clients.update(cx, |clients, cx| {
                let overview = clients.overviews.get_mut("host").unwrap();
                overview.sessions.remove("s");
                overview.tabs.clear();
                cx.notify();
            });
            shell.update(cx, |shell, cx| shell.sync_remote_state(cx));
        });
        visual.run_until_parked();
        visual.update(|window, cx| {
            let palette = palette.read(cx);
            assert!(palette.open);
            assert_eq!(palette.query, "Remote session");
            assert_eq!(palette.input.read(cx).text(), "Remote session");
            assert!(palette.input.read(cx).focus_handle().is_focused(window));
        });
        window
            .read_with(&visual, |root, _| assert!(root.remote_client.is_active()))
            .unwrap();
    }

    #[test]
    fn missing_remote_overview_never_exposes_local_items_or_installs_the_cli() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let window = add_window(&mut cx, &store, temp.path(), "palette-isolation");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let palette = window
            .read_with(&cx, |root, _| root.command_palette.clone())
            .unwrap();
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client
                    .refresh_remote_palette(&root.command_palette, cx);
                palette.update(cx, |palette, cx| palette.open_search_direct(window, cx));
            })
            .unwrap();
        assert!(palette.read_with(&cx, |palette, _| !palette.items.is_empty()));
        clients.update(&mut cx, |clients, _| {
            clients.overviews.remove("host");
        });
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client
                    .refresh_remote_palette(&root.command_palette, cx);
                palette.update(cx, |palette, cx| {
                    assert!(palette.remote_data.is_some());
                    assert!(palette.items.is_empty());
                    palette.dismiss(window, cx);
                    palette.open_search_direct(window, cx);
                    assert!(palette.items.is_empty());
                });
            })
            .unwrap();
        let local_calls = fake.local_call_count();
        window
            .update(&mut cx, |root, _, cx| {
                root.install_runner_command(cx);
                root.uninstall_runner_command(cx);
            })
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                // A callback retained from the local target must also be refused.
                palette.remote_data = None;
                palette.scope = PaletteScope::Root;
                let not_installed = RunnerCommandStatus::not_installed();
                palette.items = root_items_for(
                    &AppSettings::default(),
                    ActiveScopes::default(),
                    ThemeVariant::Carbon,
                    Some(&not_installed),
                    false,
                    None,
                );
                let index = palette
                    .visible_palette(cx)
                    .position(|item| item.destination == PaletteDestination::InstallRunnerCommand)
                    .unwrap();
                palette.select(index, false, window, cx);
            });
        });
        visual.run_until_parked();
        assert_eq!(fake.local_call_count(), local_calls);
        window
            .read_with(&visual, |root, _| {
                assert!(root.remote_client.is_active());
            })
            .unwrap();
    }

    #[test]
    fn remote_recents_isolate_colliding_ids_across_hosts_and_local_and_resolve_remote_root_commands(
    ) {
        use runner_core::remote::Computer;

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        crate::surfaces::remote_client::tests::enable_missions(&fake);

        let host_b = Computer {
            id: "host-b".into(),
            name: "Workstation".into(),
            online: true,
            paired: true,
            fingerprint: "host-b-key".into(),
            ..Default::default()
        };
        fake.add_computer(host_b.clone());
        clients.update(&mut cx, |state, _| {
            state.computers.push(host_b.clone());
        });

        let overview_for =
            |chat_title: &str, mission_title: &str| -> runner_core::companion::Overview {
                serde_json::from_value(serde_json::json!({
                    "projects": [{"id": "p", "name": "Shared Project"}],
                    "tabs": [{
                        "id": "shared-tab",
                        "project": "p",
                        "name": chat_title,
                        "pinned": false,
                        "panes": {"session": "shared-chat"},
                        "shells": []
                    }],
                    "missions": [{
                        "id": "shared-mission",
                        "title": mission_title,
                        "project": null,
                        "crew": "Duo",
                        "state": "running",
                        "pinned": false,
                        "members": [],
                        "asks": [],
                        "shells": []
                    }],
                    "sessions": {
                        "shared-chat": {
                            "kind": "chat",
                            "title": chat_title,
                            "runtime": "codex",
                            "status": "idle",
                            "unread": false
                        }
                    }
                }))
                .unwrap()
            };
        let host_a_overview = overview_for("Host A Chat", "Host A Mission");
        let host_b_overview = overview_for("Host B Chat", "Host B Mission");

        // Seed colliding local place IDs in store.sessions and store.missions.
        store.update(&mut cx, |store, _| {
            let mut local_chat = sample_chat("shared-chat", "codex", Some("Local Chat"));
            local_chat.cwd = Some("/tmp/local".into());
            store.sessions = vec![local_chat];
            store.missions = vec![sample_mission(
                "shared-mission",
                "Local Mission",
                Some("Local Duo"),
            )];
        });

        let window = add_window(&mut cx, &store, temp.path(), "palette-remote-recents");
        let palette = window
            .read_with(&cx, |root, _| root.command_palette.clone())
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);

        let wait_host_overview =
            |visual: &mut gpui::VisualTestContext, host_id: &str, expected_chat_title: &str| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    visual.run_until_parked();
                    let ready =
                        window
                            .read_with(visual, |root, cx| {
                                let on_host = root
                                    .remote_client
                                    .workspace()
                                    .is_some_and(|ws| ws.computer.id == host_id);
                                let has_overview =
                                    clients.read(cx).overviews.get(host_id).is_some_and(
                                        |overview| {
                                            overview.sessions.get("shared-chat").is_some_and(
                                                |session| session.title == expected_chat_title,
                                            )
                                        },
                                    );
                                on_host && has_overview
                            })
                            .unwrap();
                    if ready {
                        break;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "timed out waiting for {host_id} overview"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            };

        // 1. Switch to host A ("host"), select "Host A Chat" ("shared-chat") from [Search].
        fake.set_overview(host_a_overview.clone());
        window.update(&mut visual, choose_host).unwrap();
        wait_host_overview(&mut visual, "host", "Host A Chat");
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_search(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                palette.query = "Host A Chat".into();
                assert_eq!(palette.visible_palette(cx).len(), 1);
                palette.select(0, false, window, cx);
            });
        });
        visual.run_until_parked();

        // Reopen [Search] on host A -> RECENTS contains Host A Chat only.
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_search(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                let visible = palette.visible_palette(cx);
                assert_eq!(visible.groups[0].group, PaletteGroup::Recents);
                assert_eq!(visible.groups[0].items.len(), 1);
                assert_eq!(visible.groups[0].items[0].id, "shared-chat");
                assert_eq!(visible.groups[0].items[0].label, "Host A Chat");
                palette.dismiss(window, cx);
            });
        });

        // 2. Switch to host B ("host-b") with colliding IDs -> NO RECENTS yet!
        fake.set_computer_overview("host-b", host_b_overview.clone());
        window
            .update(&mut visual, |root, window, cx| {
                crate::surfaces::remote_client::tests::choose_computer_for_test(
                    host_b.clone(),
                    root,
                    window,
                    cx,
                );
            })
            .unwrap();
        wait_host_overview(&mut visual, "host-b", "Host B Chat");
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_search(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                let visible = palette.visible_palette(cx);
                assert_ne!(visible.groups[0].group, PaletteGroup::Recents);
                palette.query = "Host B Mission".into();
                assert_eq!(palette.visible_palette(cx).len(), 1);
                palette.select(0, false, window, cx);
            });
        });
        visual.run_until_parked();

        // Host B [Search] now shows only Host B Mission in RECENTS.
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_search(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                let visible = palette.visible_palette(cx);
                assert_eq!(visible.groups[0].group, PaletteGroup::Recents);
                assert_eq!(visible.groups[0].items.len(), 1);
                assert_eq!(visible.groups[0].items[0].id, "shared-mission");
                assert_eq!(visible.groups[0].items[0].label, "Host B Mission");
                palette.dismiss(window, cx);
            });
        });

        // 3. Run a Root command on host B ("Toggle left sidebar") and seed a local-only recent command
        // ("open-settings"): remote Root resolves "toggle-sidebar" in RECENTS and skips "open-settings".
        store.update(&mut visual, |store, cx| {
            store.update_settings(
                |settings| {
                    crate::app_settings::record_palette_recent(
                        &mut settings.palette_recent_commands,
                        "open-settings",
                    )
                },
                false,
                cx,
            );
        });
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_root(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                palette.query = "Toggle left sidebar".into();
                assert_eq!(
                    palette.visible_palette(cx).get(0).unwrap().id,
                    "toggle-sidebar"
                );
                palette.select(0, false, window, cx);
            });
        });
        visual.run_until_parked();
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_root(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                let visible = palette.visible_palette(cx);
                assert_eq!(visible.groups[0].group, PaletteGroup::Recents);
                assert_eq!(
                    visible.groups[0]
                        .items
                        .iter()
                        .map(|item| item.id.as_str())
                        .collect::<Vec<_>>(),
                    ["toggle-sidebar"]
                );
                palette.dismiss(window, cx);
            });
        });

        // 4. Return to local: local [Search] still has NO RECENTS (isolated from host A & host B),
        // while local Root resolves BOTH "toggle-sidebar" and "open-settings" in RECENTS.
        window
            .update(&mut visual, |root, window, cx| {
                root.return_to_this_computer(window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_search(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                let visible = palette.visible_palette(cx);
                assert_ne!(visible.groups[0].group, PaletteGroup::Recents);
                palette.dismiss(window, cx);
            });
        });
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_root(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                let visible = palette.visible_palette(cx);
                assert_eq!(visible.groups[0].group, PaletteGroup::Recents);
                assert_eq!(
                    visible.groups[0]
                        .items
                        .iter()
                        .map(|item| item.id.as_str())
                        .collect::<Vec<_>>(),
                    ["toggle-sidebar", "open-settings"]
                );
                palette.dismiss(window, cx);
            });
        });

        // 5. Switch back to host A -> host A's RECENTS still has only Host A Chat (not Host B Mission).
        fake.set_overview(host_a_overview);
        window.update(&mut visual, choose_host).unwrap();
        wait_host_overview(&mut visual, "host", "Host A Chat");
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_search(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                let visible = palette.visible_palette(cx);
                assert_eq!(visible.groups[0].group, PaletteGroup::Recents);
                assert_eq!(visible.groups[0].items.len(), 1);
                assert_eq!(visible.groups[0].items[0].id, "shared-chat");
                assert_eq!(visible.groups[0].items[0].label, "Host A Chat");
                palette.dismiss(window, cx);
            });
        });
    }

    #[test]
    fn switch_computer_scope_switches_windows_handles_unpaired_offline_and_remote_computer_group() {
        use runner_core::remote::Computer;

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);

        let unpaired_online = Computer {
            id: "unpaired-online".into(),
            name: "Unpaired Online".into(),
            online: true,
            paired: false,
            fingerprint: "unpaired-online-key".into(),
            ..Default::default()
        };
        let unpaired_offline = Computer {
            id: "unpaired-offline".into(),
            name: "Unpaired Offline".into(),
            online: false,
            paired: false,
            fingerprint: "unpaired-offline-key".into(),
            ..Default::default()
        };
        let paired_offline = Computer {
            id: "paired-offline".into(),
            name: "Paired Offline".into(),
            online: false,
            paired: true,
            fingerprint: "paired-offline-key".into(),
            relay_host_id: Some("43".into()),
            ..Default::default()
        };
        fake.add_computer(unpaired_online.clone());
        fake.add_computer(unpaired_offline.clone());
        fake.add_computer(paired_offline.clone());
        clients.update(&mut cx, |clients, cx| {
            clients.computers.push(unpaired_online.clone());
            clients.computers.push(unpaired_offline.clone());
            clients.computers.push(paired_offline.clone());
            cx.notify();
        });

        let window = add_window(&mut cx, &store, temp.path(), "palette-switch-computer");
        let palette = window
            .read_with(&cx, |root, _| root.command_palette.clone())
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);

        // 1. Works with the left sidebar collapsed; checked computer selected initially; Esc closes directly.
        window
            .update(&mut visual, |root, window, cx| {
                root.set_sidebar_collapsed(true, false, cx);
                root.show_command_palette_switch_computer(window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                assert!(palette.open);
                assert_eq!(palette.scope, PaletteScope::SwitchComputer);
                assert!(palette.direct_entry);
                let visible = palette.visible_palette(cx);
                let active = visible.get(palette.active_index).unwrap();
                assert!(active.is_checked);
                assert_eq!(active.label, "Laptop");
                palette.on_input_key_down(
                    &gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("escape").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
                assert!(!palette.open);
            });
        });

        // 2. Opening from root via `Switch computer…`: local root has no COMPUTER group;
        //    Esc pops back to Root, second Esc closes.
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_root(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                let visible = palette.visible_palette(cx);
                assert!(!visible
                    .groups
                    .iter()
                    .any(|group| group.group == PaletteGroup::Computer));
                let idx = visible
                    .position(|item| item.id == "switch-computer")
                    .expect("Switch computer pill in root COMMANDS");
                let switch_item = visible.get(idx).unwrap();
                assert!(switch_item.is_pill);
                assert_eq!(switch_item.context.as_deref(), Some("Laptop"));
                palette.select(idx, false, window, cx);
                assert!(palette.open);
                assert_eq!(palette.scope, PaletteScope::SwitchComputer);
                assert!(!palette.direct_entry);
                palette.on_input_key_down(
                    &gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("escape").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
                assert!(palette.open);
                assert_eq!(palette.scope, PaletteScope::Root);
                palette.on_input_key_down(
                    &gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("escape").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
                assert!(!palette.open);
            });
        });

        // 3. Return on paired remote computer switches this window; remote root shows COMPUTER group
        //    with Return to this computer (and Reconnect ONLY while reconnecting/unreachable).
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_switch_computer(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                let idx = palette
                    .visible_palette(cx)
                    .position(|item| item.label == "Studio")
                    .unwrap();
                palette.select(idx, false, window, cx);
            });
        });
        visual.run_until_parked();
        window
            .read_with(&visual, |root, _| {
                assert!(root.remote_client.is_active());
                assert_eq!(root.remote_client.workspace().unwrap().computer.id, "host");
            })
            .unwrap();

        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_root(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                let visible = palette.visible_palette(cx);
                let computer_group = visible
                    .groups
                    .iter()
                    .find(|group| group.group == PaletteGroup::Computer)
                    .expect("COMPUTER group in remote root palette");
                assert_eq!(
                    computer_group
                        .items
                        .iter()
                        .map(|item| item.id.as_str())
                        .collect::<Vec<_>>(),
                    ["return-to-this-computer"]
                );
                assert_eq!(computer_group.items[0].context.as_deref(), Some("Laptop"));
                palette.dismiss(window, cx);
            });
        });

        // Drop the connection to Unreachable and invalidate remote capabilities:
        // Reconnect appears and works, AND Return to this computer still works while disconnected!
        clients.update(&mut visual, |clients, cx| {
            clients.connections.insert(
                "host".into(),
                crate::surfaces::remote_client::Connection::Unreachable,
            );
            clients.invalidate_capabilities("host");
            cx.notify();
        });
        window
            .update(&mut visual, |root, _, cx| root.sync_remote_state(cx))
            .unwrap();
        visual.run_until_parked();
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_root(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                let visible = palette.visible_palette(cx);
                let computer_group = visible
                    .groups
                    .iter()
                    .find(|group| group.group == PaletteGroup::Computer)
                    .unwrap();
                assert_eq!(
                    computer_group
                        .items
                        .iter()
                        .map(|item| item.id.as_str())
                        .collect::<Vec<_>>(),
                    ["return-to-this-computer", "reconnect-computer"]
                );
                assert_eq!(
                    computer_group.items[1].context.as_deref(),
                    Some("Studio is unreachable")
                );
                let reconnect_idx = visible
                    .position(|item| item.id == "reconnect-computer")
                    .unwrap();
                palette.select(reconnect_idx, false, window, cx);
            });
        });
        visual.run_until_parked();
        assert!(matches!(
            clients.read_with(&visual, |clients, _| clients
                .connections
                .get("host")
                .copied()),
            Some(
                crate::surfaces::remote_client::Connection::Opening
                    | crate::surfaces::remote_client::Connection::Connected
            )
        ));

        // Return to this computer from disconnected remote window switches back to local.
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_root(window, cx);
            })
            .unwrap();
        visual.update(|window, cx| {
            palette.update(cx, |palette, cx| {
                let idx = palette
                    .visible_palette(cx)
                    .position(|item| item.id == "return-to-this-computer")
                    .unwrap();
                palette.select(idx, false, window, cx);
            });
        });
        visual.run_until_parked();
        window
            .read_with(&visual, |root, _| assert!(root.remote_client.is_local()))
            .unwrap();

        // 4. Real Shift+Enter opens the paired online remote computer in a new window
        //    showing that host, while keeping this window local.
        let before_ids: std::collections::HashSet<_> = visual
            .windows()
            .into_iter()
            .map(|handle| handle.window_id())
            .collect();
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_switch_computer(window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        visual.update(|_, cx| {
            palette.update(cx, |palette, cx| {
                let idx = palette
                    .visible_palette(cx)
                    .position(|item| item.label == "Studio")
                    .unwrap();
                palette.active_index = idx;
                cx.notify();
            });
        });
        visual.run_until_parked();
        visual.simulate_keystrokes("shift-enter");
        visual.run_until_parked();
        let new_windows: Vec<_> = visual
            .windows()
            .into_iter()
            .filter(|handle| !before_ids.contains(&handle.window_id()))
            .collect();
        assert_eq!(new_windows.len(), 1);
        let opened = new_windows[0]
            .downcast::<crate::NativeRoot>()
            .expect("new window is NativeRoot");
        opened
            .read_with(&visual, |root, _| {
                assert!(root.remote_client.is_active());
                assert_eq!(
                    root.remote_client
                        .workspace()
                        .map(|ws| ws.computer.id.as_str()),
                    Some("host")
                );
            })
            .unwrap();
        window
            .read_with(&visual, |root, _| assert!(root.remote_client.is_local()))
            .unwrap();

        // 5. Unpaired online opens Pair dialog with PIN; unpaired offline and paired offline
        //    (both Return and Shift+Enter) open the offline dialog without PIN and do not navigate.
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_switch_computer(window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        visual.update(|_, cx| {
            palette.update(cx, |palette, cx| {
                palette.active_index = palette
                    .visible_palette(cx)
                    .position(|item| item.label == "Unpaired Online")
                    .unwrap();
                cx.notify();
            });
        });
        visual.run_until_parked();
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();
        assert!(visual.debug_bounds("COMPUTER_PAIR_DIALOG").is_some());
        assert!(visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_some());

        // 5. Offline computers without a direct route (unpaired or paired relay-only) open the
        // offline dialog on both Enter and Shift+Enter without opening a new window or leaving
        // this computer.
        for (label, keystroke) in [
            ("Unpaired Offline", "enter"),
            ("Unpaired Offline", "shift-enter"),
            ("Paired Offline", "enter"),
            ("Paired Offline", "shift-enter"),
        ] {
            let windows_count = visual.windows().len();
            window
                .update(&mut visual, |root, window, cx| {
                    root.remote_client.ui.pair = None;
                    root.show_command_palette_switch_computer(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            visual.update(|_, cx| {
                palette.update(cx, |palette, cx| {
                    palette.active_index = palette
                        .visible_palette(cx)
                        .position(|item| item.label == label)
                        .unwrap();
                    cx.notify();
                });
            });
            visual.run_until_parked();
            visual.simulate_keystrokes(keystroke);
            visual.run_until_parked();
            assert!(
                visual.debug_bounds("COMPUTER_PAIR_DIALOG").is_some(),
                "{label} ({keystroke}) should open the offline dialog"
            );
            assert!(
                visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_none(),
                "{label} ({keystroke}) offline dialog should have no pairing link input"
            );
            assert_eq!(
                visual.windows().len(),
                windows_count,
                "{label} ({keystroke}) must not open a new window"
            );
            window
                .read_with(&visual, |root, _| {
                    assert!(
                        root.remote_client.is_local(),
                        "{label} ({keystroke}) must keep this window local"
                    );
                })
                .unwrap();
        }
    }
}

#[test]
fn signed_out_switch_computer_dials_cold_lan_peer_and_hides_relay_only_peer_after_refresh() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let (store, fake, clients) =
        crate::surfaces::remote_client::tests::fixture(&mut cx, temp.path());
    let lan_peer = runner_core::remote::Computer {
        id: "1111 2222 3333 4444 5555".into(),
        fingerprint: "1111 2222 3333 4444 5555".into(),
        name: "LAN Studio".into(),
        online: false,
        paired: true,
        lan_endpoint: Some(runner_core::remote::DirectEndpoint {
            address: "192.168.1.42".into(),
            port: 41920,
        }),
        available_routes: vec![runner_core::remote::RouteKind::Lan],
        ..Default::default()
    };
    let relay_only_peer = runner_core::remote::Computer {
        id: "6666 7777 8888 9999 aaaa".into(),
        fingerprint: "6666 7777 8888 9999 aaaa".into(),
        name: "Relay Only".into(),
        online: false,
        paired: true,
        relay_host_id: None,
        lan_endpoint: None,
        tailscale_endpoint: None,
        ..Default::default()
    };
    *fake.computers.lock().unwrap() = vec![lan_peer.clone(), relay_only_peer.clone()];
    store.update(&mut cx, |store, cx| {
        store.remote_status = Some(runner_core::remote::RemoteStatus::default());
        cx.notify();
    });
    fake.emit(
        "remote/status",
        serde_json::to_value(runner_core::remote::RemoteStatus::default()).unwrap(),
    );
    clients.update(&mut cx, |clients, cx| clients.refresh(cx));
    cx.run_until_parked();

    let window = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "signed-out-switch",
    );
    cx.simulate_window_resize(window.into(), size(px(1200.), px(900.)));
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    let palette = window
        .read_with(&visual, |root, _| root.command_palette.clone())
        .unwrap();

    // 1. Both on cold start and after refresh, Switch computer excludes relay-only peers while
    //    ClientState::computers still retains them so Settings can manage/forget them.
    for round in 0..2 {
        if round == 1 {
            clients.update(&mut visual, |clients, cx| clients.refresh(cx));
            visual.run_until_parked();
        }
        window
            .update(&mut visual, |root, window, cx| {
                root.show_command_palette_switch_computer(window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        let labels: Vec<String> = visual.read(|cx| {
            palette
                .read(cx)
                .visible_palette(cx)
                .groups
                .into_iter()
                .flat_map(|group| group.items.into_iter())
                .map(|item| item.label)
                .collect()
        });
        assert!(
            labels.iter().any(|l| l == "LAN Studio"),
            "round {round}: signed-out Switch computer must include paired LAN peer: {labels:?}"
        );
        assert!(
            !labels.iter().any(|l| l == "Relay Only"),
            "round {round}: signed-out Switch computer must hide relay-only peer: {labels:?}"
        );
        assert!(
            clients.read_with(&visual, |c, _| c
                .computers
                .iter()
                .any(|row| row.id == relay_only_peer.id)),
            "round {round}: ClientState::computers must retain saved relay-only peer for Settings"
        );
    }

    // 2. Selecting the cold paired LAN peer (online=false) dials it via choose_computer.
    visual.update(|_, cx| {
        palette.update(cx, |palette, cx| {
            palette.active_index = palette
                .visible_palette(cx)
                .position(|item| item.label == "LAN Studio")
                .unwrap();
            cx.notify();
        });
    });
    visual.run_until_parked();
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("COMPUTER_PAIR_DIALOG").is_none(),
        "cold paired LAN peer must dial instead of opening the offline pairing dialog"
    );
    window
        .read_with(&visual, |root, _| {
            assert_eq!(
                root.remote_client
                    .workspace()
                    .map(|ws| ws.computer.id.as_str()),
                Some(lan_peer.id.as_str())
            );
        })
        .unwrap();
}

#[test]
fn remote_search_uses_role_avatar_for_renamed_role_chats_and_runtime_for_older_hosts() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let overview: runner_core::companion::Overview = serde_json::from_value(serde_json::json!({
        "projects": [{"id": "p1", "name": "runner"}],
        "tabs": [
            {"id": "tab-role", "project": "p1", "name": "Renamed design thread", "pinned": false, "panes": {"session": "s-role"}, "shells": []},
            {"id": "tab-legacy", "project": "p1", "name": "Legacy host chat", "pinned": false, "panes": {"session": "s-legacy"}, "shells": []},
            {"id": "tab-role-shell", "project": "p1", "name": "Ops shell", "pinned": false, "panes": {"session": "s-role-shell"}, "shells": []},
            {"id": "tab-shell", "project": "p1", "name": "Shell", "pinned": false, "panes": {"session": "s-shell"}, "shells": []}
        ],
        "missions": [],
        "sessions": {
            "s-role": {
                "kind": "chat",
                "title": "Renamed design thread",
                "runtime": "claude-code",
                "roleHandle": "architect",
                "status": "idle",
                "unread": false
            },
            "s-legacy": {
                "kind": "chat",
                "title": "Legacy host chat",
                "runtime": "codex",
                "status": "stopped",
                "unread": false
            },
            "s-role-shell": {
                "kind": "shell",
                "title": "Ops shell",
                "roleHandle": "shell-ops",
                "status": "idle",
                "unread": false
            },
            "s-shell": {
                "kind": "shell",
                "title": "Shell",
                "status": "idle",
                "unread": false
            }
        }
    }))
    .unwrap();

    let items = remote_search_items(&overview);
    let role_item = items.iter().find(|item| item.id == "s-role").unwrap();
    assert_eq!(role_item.label, "Renamed design thread");
    assert!(role_item.live);
    let PaletteLeading::Icon(role_icon) = &role_item.leading else {
        panic!("expected role chat icon");
    };
    assert_eq!(role_icon.role_avatar_seed(), Some("architect"));

    let legacy_item = items.iter().find(|item| item.id == "s-legacy").unwrap();
    assert_eq!(legacy_item.label, "Legacy host chat");
    assert!(!legacy_item.live);
    let PaletteLeading::Icon(legacy_icon) = &legacy_item.leading else {
        panic!("expected legacy chat icon");
    };
    assert_eq!(legacy_icon.role_avatar_seed(), None);
    assert_eq!(legacy_icon.asset_path(), "openai.svg");

    let role_shell_item = items.iter().find(|item| item.id == "s-role-shell").unwrap();
    assert_eq!(role_shell_item.group, PaletteGroup::Terminals);
    let PaletteLeading::Icon(role_shell_icon) = &role_shell_item.leading else {
        panic!("expected role shell icon");
    };
    assert_eq!(role_shell_icon.role_avatar_seed(), Some("shell-ops"));

    let shell_item = items.iter().find(|item| item.id == "s-shell").unwrap();
    assert_eq!(shell_item.group, PaletteGroup::Terminals);
    let PaletteLeading::Icon(shell_icon) = &shell_item.leading else {
        panic!("expected shell icon");
    };
    assert_eq!(shell_icon.role_avatar_seed(), None);
    assert_eq!(shell_icon.asset_path(), "square-terminal.svg");
}

#[test]
fn switch_computer_palette_all_hosts_parity_across_all_three_modes() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use crate::surfaces::remote_client::tests::{add_window, enable_front_page, fixture};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let (store, fake, clients) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let window = add_window(&mut cx, &store, temp.path(), "palette-all-hosts-parity");
    let palette = window
        .read_with(&cx, |root, _| root.command_palette.clone())
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();

    // 1. Local mode: All Hosts sits at index 0 above a 1 px divider before This Mac, with 28×28
    //    icon tiles ($raised on All Hosts, $accent-soft on checked Laptop) and no new-window hint.
    window
        .update(&mut visual, |root, window, cx| {
            root.show_command_palette_switch_computer(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let all_hosts_row = visual
        .debug_bounds("PALETTE_ROW_all-hosts")
        .expect("All Hosts row in ⌘⇧H");
    let all_hosts_divider = visual
        .debug_bounds("PALETTE_ALL_HOSTS_DIVIDER")
        .expect("1 px divider between All Hosts and This Mac in ⌘⇧H");
    let self_row = visual
        .debug_bounds("PALETTE_ROW_computer-self")
        .expect("This Mac row in ⌘⇧H");
    assert_eq!(all_hosts_divider.size.height, gpui::px(1.));
    assert!(all_hosts_row.bottom() <= all_hosts_divider.top());
    assert!(all_hosts_divider.bottom() <= self_row.top());
    let all_hosts_tile = visual
        .debug_bounds("PALETTE_ALL_HOSTS_TILE")
        .expect("28×28 All Hosts tile");
    let checked_tile = visual
        .debug_bounds("PALETTE_CHECKED_COMPUTER_TILE")
        .expect("28×28 checked computer tile");
    assert_eq!(
        all_hosts_tile.size,
        gpui::size(gpui::px(28.), gpui::px(28.))
    );
    assert_eq!(checked_tile.size, gpui::size(gpui::px(28.), gpui::px(28.)));
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "PALETTE_ALL_HOSTS_TILE",
        Some(theme::raised()),
    );
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "PALETTE_CHECKED_COMPUTER_TILE",
        Some(theme::with_alpha(theme::accent(), 0.14)),
    );
    visual.update(|window, cx| {
        palette.update(cx, |palette, cx| {
            let visible = palette.visible_palette(cx);
            assert_eq!(visible.scroll_child_index(0), 1);
            assert_eq!(visible.scroll_child_index(1), 3);
            assert_eq!(visible.scroll_child_index(2), 4);
            let all_hosts = visible.get(0).expect("All Hosts at index 0");
            assert_eq!(all_hosts.id, "all-hosts");
            assert!(!all_hosts.is_checked);
            assert_eq!(all_hosts.extras.active_hint, None);
            assert_eq!(all_hosts.destination, PaletteDestination::SelectAllHosts);
            let active = visible.get(palette.active_index).unwrap();
            assert!(active.is_checked);
            assert_eq!(active.label, "Laptop");
            palette.select(0, false, window, cx);
        });
    });
    visual.run_until_parked();
    window
        .read_with(&visual, |root, cx| {
            assert!(root.all_hosts_mode);
            assert!(root.remote_client.is_local());
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::AllHosts)
            );
        })
        .unwrap();

    // 2. All Hosts (local pane focused): root palette Switch computer context is "All Hosts";
    //    ⌘⇧H focuses index 0 (All Hosts ✓, no PALETTE_NEW_WINDOW_HINT) and appends `· Viewing` to Laptop.
    window
        .update(&mut visual, |root, window, cx| {
            root.show_command_palette_root(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    visual.update(|window, cx| {
        palette.update(cx, |palette, cx| {
            let visible = palette.visible_palette(cx);
            let idx = visible
                .position(|item| item.id == "switch-computer")
                .unwrap();
            assert_eq!(
                visible.get(idx).unwrap().context.as_deref(),
                Some("All Hosts")
            );
            palette.dismiss(window, cx);
        });
    });
    visual.run_until_parked();

    window
        .update(&mut visual, |root, window, cx| {
            root.show_command_palette_switch_computer(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("PALETTE_NEW_WINDOW_HINT").is_none(),
        "active All Hosts row must not show Shift+Enter New window hint"
    );
    assert!(visual.debug_bounds("PALETTE_ALL_HOSTS_DIVIDER").is_some());
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "PALETTE_ALL_HOSTS_TILE",
        Some(theme::with_alpha(theme::accent(), 0.14)),
    );
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "PALETTE_UNCHECKED_COMPUTER_TILE",
        Some(theme::raised()),
    );
    visual.update(|window, cx| {
        palette.update(cx, |palette, cx| {
            assert_eq!(palette.active_index, 0);
            let visible = palette.visible_palette(cx);
            assert!(visible.get(0).unwrap().is_checked);
            let laptop = visible
                .get(visible.position(|item| item.label == "Laptop").unwrap())
                .unwrap();
            assert!(!laptop.is_checked);
            assert!(
                laptop
                    .context
                    .as_deref()
                    .is_some_and(|ctx| ctx.ends_with(" · Viewing")),
                "focused local host context should carry ` · Viewing`, got {:?}",
                laptop.context
            );
            palette.dismiss(window, cx);
        });
    });
    visual.run_until_parked();

    // 3. All Hosts (remote Studio tab focused): root palette context stays "All Hosts";
    //    ⌘⇧H focuses All Hosts ✓, Studio carries ` · Viewing` and shows PALETTE_NEW_WINDOW_HINT
    //    when highlighted, and selecting Studio exits All Hosts to single-host Remote connect.
    let tab_id = clients.read_with(&visual, |clients, _| {
        clients
            .overviews
            .get("host")
            .and_then(|ov| ov.tabs.first().map(|tab| tab.id.clone()))
            .unwrap()
    });
    let session_id = clients.read_with(&visual, |clients, _| {
        clients
            .overviews
            .get("host")
            .and_then(|ov| ov.sessions.keys().next().cloned())
            .unwrap()
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.open_remote_tab_from_all_hosts("host", tab_id.clone(), session_id, window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    window
        .update(&mut visual, |root, window, cx| {
            root.show_command_palette_root(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    visual.update(|window, cx| {
        palette.update(cx, |palette, cx| {
            let visible = palette.visible_palette(cx);
            let idx = visible
                .position(|item| item.id == "switch-computer")
                .unwrap();
            assert_eq!(
                visible.get(idx).unwrap().context.as_deref(),
                Some("All Hosts"),
                "root palette shown_computer must report All Hosts even when a remote pane is focused"
            );
            palette.dismiss(window, cx);
        });
    });
    visual.run_until_parked();

    window
        .update(&mut visual, |root, window, cx| {
            root.show_command_palette_switch_computer(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let studio_idx = visual.update(|_, cx| {
        palette.update(cx, |palette, cx| {
            assert_eq!(palette.active_index, 0);
            let visible = palette.visible_palette(cx);
            let idx = visible.position(|item| item.label == "Studio").unwrap();
            let studio = visible.get(idx).unwrap();
            assert!(!studio.is_checked);
            assert!(
                studio
                    .context
                    .as_deref()
                    .is_some_and(|ctx| ctx.ends_with(" · Viewing")),
                "focused remote host context should carry ` · Viewing`, got {:?}",
                studio.context
            );
            palette.set_active(idx, cx);
            idx
        })
    });
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("PALETTE_NEW_WINDOW_HINT").is_some(),
        "reachable remote peer in All Hosts must show Shift+Enter New window hint"
    );
    visual.update(|window, cx| {
        palette.update(cx, |palette, cx| {
            palette.select(studio_idx, false, window, cx);
        });
    });
    visual.run_until_parked();
    window
        .read_with(&visual, |root, cx| {
            assert!(!root.all_hosts_mode);
            assert_eq!(root.remote_client.computer_id(), Some("host"));
            assert_eq!(
                root.settings(cx).sidebar.current,
                SidebarSelection::View(PresetKind::AllHosts)
            );
        })
        .unwrap();

    // 4. Remote connect (even while disconnected/unreachable): ⌘⇧H focuses Studio ✓,
    //    and selecting All Hosts at index 0 returns to All Hosts keeping Studio open.
    clients.update(&mut visual, |clients, cx| {
        clients.connections.insert(
            "host".into(),
            crate::surfaces::remote_client::Connection::Unreachable,
        );
        clients.invalidate_capabilities("host");
        cx.notify();
    });
    window
        .update(&mut visual, |root, _, cx| root.sync_remote_state(cx))
        .unwrap();
    visual.run_until_parked();

    window
        .update(&mut visual, |root, window, cx| {
            root.show_command_palette_switch_computer(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("PALETTE_ALL_HOSTS_DIVIDER").is_some());
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "PALETTE_ALL_HOSTS_TILE",
        Some(theme::raised()),
    );
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "PALETTE_CHECKED_COMPUTER_TILE",
        Some(theme::with_alpha(theme::accent(), 0.14)),
    );
    visual.update(|_, cx| {
        palette.read_with(cx, |palette, cx| {
            let visible = palette.visible_palette(cx);
            let active = visible.get(palette.active_index).unwrap();
            assert_eq!(active.label, "Studio");
            assert!(active.is_checked);
            assert_eq!(visible.get(0).unwrap().id, "all-hosts");
            assert!(!visible.get(0).unwrap().is_checked);
        });
    });
    // Filtering out All Hosts omits the divider cleanly.
    visual.simulate_input("studio");
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("PALETTE_ALL_HOSTS_DIVIDER").is_none(),
        "filtering out All Hosts must omit the divider"
    );
    visual.update(|_, cx| {
        palette.update(cx, |palette, cx| {
            palette.input.update(cx, |input, cx| input.reset("", cx));
        });
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("PALETTE_ALL_HOSTS_DIVIDER").is_some());
    visual.update(|window, cx| {
        palette.update(cx, |palette, cx| {
            palette.select(0, false, window, cx);
        });
    });
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.all_hosts_mode,
                "selecting All Hosts from ⌘⇧H must work even when the remote host is unreachable"
            );
            assert_eq!(root.remote_client.computer_id(), Some("host"));
        })
        .unwrap();
}
