#[test]
fn saved_local_only_and_legacy_remote_keys_are_ignored_and_dropped() {
    for key in ["localOnly", "remoteAccessEnabled", "remote_access_enabled"] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        std::fs::write(
            &path,
            serde_json::json!({(key):true,"appZoom":1.2}).to_string(),
        )
        .unwrap();
        let settings = super::AppSettings::load(&path).unwrap();
        assert_eq!(settings.app_zoom, 1.2);
        settings.save(&path).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(saved.get(key).is_none());
    }
}

use super::*;

#[test]
fn remote_sidebars_default_for_older_settings_and_partial_views() {
    let old: AppSettings = serde_json::from_str(r#"{"sidebarProjectsOpen":false}"#).unwrap();
    assert!(old.remote_sidebars.is_empty());
    assert!(!old.sidebar_projects_open);
    let partial: AppSettings =
        serde_json::from_str(r#"{"remoteSidebars":{"host":{"activeOnly":true}}}"#).unwrap();
    assert_eq!(
        partial.remote_sidebars["host"],
        RemoteSidebarSettings {
            current: SidebarSelection::View(PresetKind::Active),
            last_view: PresetKind::Active,
            ..Default::default()
        }
    );
}

#[test]
fn language_defaults_migrates_and_persists_intent() {
    use runner_app::i18n::{Language, Locale};
    let old: AppSettings = serde_json::from_str(r#"{"appZoom":1.2}"#).unwrap();
    assert_eq!(old.language, Language::System);
    assert_eq!(old.app_zoom, 1.2);
    let unknown: AppSettings = serde_json::from_str(r#"{"language":"future"}"#).unwrap();
    assert_eq!(unknown.language, Language::System);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    for (intent, saved) in [
        (Language::System, "system"),
        (Language::English, "en"),
        (Language::SimplifiedChinese, "zh-hans"),
    ] {
        let settings = AppSettings {
            language: intent,
            ..old.clone()
        };
        settings.save(&path).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["language"], saved);
        assert_eq!(AppSettings::load(&path).unwrap(), settings);
    }
    assert_eq!(
        Language::System.resolve(Some("zh-Hans")),
        Locale::SimplifiedChinese
    );
    assert_eq!(serde_json::to_value(Language::System).unwrap(), "system");
}

#[test]
fn option_as_meta_defaults_and_persists_each_mode() {
    use runner_app::terminal_ime::OptionAsMeta;

    for json in [r#"{"appZoom":1.2}"#, r#"{"optionAsMeta":"future"}"#] {
        let settings: AppSettings = serde_json::from_str(json).unwrap();
        assert_eq!(settings.option_as_meta, OptionAsMeta::Automatic);
    }
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    for mode in OptionAsMeta::ALL {
        let settings = AppSettings {
            option_as_meta: mode,
            ..AppSettings::default()
        };
        settings.save(&path).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["optionAsMeta"], mode.key());
        assert_eq!(AppSettings::load(&path).unwrap(), settings);
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn terminal_ctrl_keys_default_to_runner_first_and_persist_each_mode() {
    use crate::keymap::TerminalCtrlKeys;

    for json in [r#"{"appZoom":1.2}"#, r#"{"terminalCtrlKeys":"future"}"#] {
        let settings: AppSettings = serde_json::from_str(json).unwrap();
        assert_eq!(settings.terminal_ctrl_keys(), TerminalCtrlKeys::RunnerFirst);
    }
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    for (mode, saved) in [
        (TerminalCtrlKeys::RunnerFirst, "runner-first"),
        (TerminalCtrlKeys::TerminalFirst, "terminal-first"),
    ] {
        let settings = AppSettings {
            terminal_ctrl_keys: mode,
            ..AppSettings::default()
        };
        settings.save(&path).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["terminalCtrlKeys"], saved);
        let loaded = AppSettings::load(&path).unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(loaded.terminal_ctrl_keys(), mode);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn terminal_ctrl_keys_do_not_exist_on_macos() {
    let settings: AppSettings =
        serde_json::from_str(r#"{"terminalCtrlKeys":"terminal-first"}"#).unwrap();
    assert_eq!(
        settings.terminal_ctrl_keys(),
        crate::keymap::TerminalCtrlKeys::RunnerFirst
    );
    let json = serde_json::to_value(&settings).unwrap();
    assert!(json.get("terminalCtrlKeys").is_none());
}

#[test]
fn file_link_editor_defaults_to_the_default_app_for_pre_feature_settings() {
    let settings: AppSettings = serde_json::from_str(r#"{"appZoom":1.0}"#).unwrap();
    assert_eq!(settings.file_link_open_in, FileLinkOpenIn::Preview);
    assert_eq!(settings.file_link_editor, FileLinkEditor::DefaultApp);

    // Upgrading a settings file that already chose an editor moves to Runner
    // preview while keeping the saved editor for Open in and fallback.
    let upgraded: AppSettings = serde_json::from_str(r#"{"fileLinkEditor":"vscode"}"#).unwrap();
    assert_eq!(upgraded.file_link_open_in, FileLinkOpenIn::Preview);
    assert_eq!(upgraded.file_link_editor, FileLinkEditor::VsCode);

    // An unknown fileLinkOpenIn value falls back to Preview.
    let unknown: AppSettings =
        serde_json::from_str(r#"{"fileLinkOpenIn":"future","fileLinkEditor":"cursor"}"#).unwrap();
    assert_eq!(unknown.file_link_open_in, FileLinkOpenIn::Preview);
    assert_eq!(unknown.file_link_editor, FileLinkEditor::Cursor);

    let json = serde_json::to_string(&AppSettings {
        file_link_open_in: FileLinkOpenIn::Editor,
        file_link_editor: FileLinkEditor::VsCode,
        ..AppSettings::default()
    })
    .unwrap();
    assert!(json.contains(r#""fileLinkOpenIn":"editor""#), "{json}");
    assert!(json.contains(r#""fileLinkEditor":"vscode""#), "{json}");
    let reloaded: AppSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(reloaded.file_link_open_in, FileLinkOpenIn::Editor);
    assert_eq!(reloaded.file_link_editor, FileLinkEditor::VsCode);
}

#[test]
fn side_panel_settings_default_to_todays_behaviour_and_round_trip() {
    use crate::file_icons::IconSet;
    let old: AppSettings = serde_json::from_str(r#"{"appZoom":1.0}"#).unwrap();
    assert!(old.files_view && old.changes_view);
    assert_eq!(old.file_icons, IconSet::Catppuccin);
    assert_eq!(old.files_font_family, None);
    assert_eq!(old.files_font_size, None);
    assert_eq!(old.files_font_size(), TERMINAL_FONT_SIZE_DEFAULT);
    assert_eq!(old.markdown_open_as, MarkdownOpenAs::Rendered);
    assert_eq!(old, AppSettings::default());

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");
    let settings = AppSettings {
        files_view: false,
        changes_view: false,
        file_icons: IconSet::Minimal,
        files_font_family: Some(TerminalFontFamily::new("Berkeley Mono")),
        files_font_size: Some(17),
        markdown_open_as: MarkdownOpenAs::Source,
        ..AppSettings::default()
    };
    settings.save(&path).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(
        json.get("showSidePanel").is_none(),
        "retired showSidePanel must be omitted on new saves"
    );
    assert_eq!(json["filesView"], false);
    assert_eq!(json["changesView"], false);
    assert!(json.get("infoView").is_none());
    assert!(json.get("chatPanelOpen").is_none());
    assert!(json.get("missionRailOpen").is_none());
    assert_eq!(json["fileIcons"], "minimal");
    assert_eq!(json["filesFontFamily"], "Berkeley Mono");
    assert_eq!(json["filesFontSize"], 17);
    assert_eq!(json["markdownOpenAs"], "source");
    assert_eq!(AppSettings::load(&path).unwrap(), settings);

    // Legacy side-panel keys (including obsolete `showSidePanel: false`) are
    // ignored cleanly on load without blocking access, while preserving explicit
    // `filesView`, `changesView`, viewer, and editor preferences.
    let legacy_path = temp.path().join("legacy-show-side-panel-off.json");
    fs::write(
        &legacy_path,
        r#"{
            "appZoom": 1.0,
            "showSidePanel": false,
            "filesView": false,
            "changesView": true,
            "fileIcons": "material",
            "filesFontFamily": "Berkeley Mono",
            "filesFontSize": 15,
            "markdownOpenAs": "source",
            "fileLinkOpenIn": "editor",
            "fileLinkEditor": "zed",
            "infoView": false,
            "chatPanelOpen": false,
            "missionRailOpen": false,
            "filesSingleClick": false,
            "newChatPanel": "info",
            "filesSyntaxHighlighting": false
        }"#,
    )
    .unwrap();
    let upgraded = AppSettings::load(&legacy_path).unwrap();
    assert!(!upgraded.files_view);
    assert!(upgraded.changes_view);
    assert_eq!(upgraded.file_icons, IconSet::Material);
    assert_eq!(
        upgraded.files_font_family,
        Some(TerminalFontFamily::new("Berkeley Mono"))
    );
    assert_eq!(upgraded.files_font_size, Some(15));
    assert_eq!(upgraded.markdown_open_as, MarkdownOpenAs::Source);
    assert_eq!(upgraded.file_link_open_in, FileLinkOpenIn::Editor);
    assert_eq!(upgraded.file_link_editor, FileLinkEditor::Zed);
    upgraded.save(&legacy_path).unwrap();
    let re_saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&legacy_path).unwrap()).unwrap();
    assert!(
        re_saved.get("showSidePanel").is_none(),
        "re-saving upgraded settings must omit retired showSidePanel"
    );

    let legacy_only_off: AppSettings =
        serde_json::from_str(r#"{"appZoom":1.0,"showSidePanel":false}"#).unwrap();
    assert!(legacy_only_off.files_view && legacy_only_off.changes_view);
    assert!(legacy_only_off.files_pane_enabled());
    assert_eq!(legacy_only_off, AppSettings::default());

    for set in IconSet::ALL {
        assert_eq!(IconSet::from_key(set.key()), Some(set));
    }
    for mode in MarkdownOpenAs::ALL {
        assert_eq!(MarkdownOpenAs::parse(mode.key()), Some(mode));
    }
}

#[test]
fn enable_files_master_switch_restores_prior_views_across_restart_and_handles_upgrades() {
    use crate::file_icons::IconSet;
    let temp = tempfile::tempdir().unwrap();

    // 1. All three nonempty starting combinations round-trip disable -> disk reload -> re-enable,
    //    preserving custom tree/viewer/editor settings and omitting filesDisabledViews once enabled.
    for (initial_files, initial_changes) in [(true, true), (true, false), (false, true)] {
        let path = temp
            .path()
            .join(format!("roundtrip-{initial_files}-{initial_changes}.json"));
        let mut settings = AppSettings {
            files_view: initial_files,
            changes_view: initial_changes,
            file_icons: IconSet::Minimal,
            files_font_family: Some(TerminalFontFamily::new("Berkeley Mono")),
            files_font_size: Some(17),
            markdown_open_as: MarkdownOpenAs::Source,
            changes_diff_mode: DiffViewMode::Split,
            file_tree_width: 310.,
            file_link_open_in: FileLinkOpenIn::Preview,
            file_link_editor: FileLinkEditor::Zed,
            ..AppSettings::default()
        };
        assert!(settings.files_pane_enabled());
        assert!(settings.set_files_pane_enabled(false));
        assert!(!settings.files_pane_enabled());
        assert!(!settings.files_view && !settings.changes_view);
        assert!(!settings.set_files_pane_enabled(false), "idempotent off");

        settings.save(&path).unwrap();
        let raw_off: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(raw_off.get("showSidePanel").is_none());
        assert_eq!(raw_off["filesView"], false);
        assert_eq!(raw_off["changesView"], false);
        assert_eq!(
            raw_off["filesDisabledViews"],
            serde_json::json!({
                "filesView": initial_files,
                "changesView": initial_changes,
            })
        );

        let mut reloaded = AppSettings::load(&path).unwrap();
        assert!(!reloaded.files_pane_enabled());
        assert!(reloaded.set_files_pane_enabled(true));
        assert!(reloaded.files_pane_enabled());
        assert_eq!(
            (reloaded.files_view, reloaded.changes_view),
            (initial_files, initial_changes)
        );
        assert_eq!(reloaded.files_disabled_views, None);
        assert_eq!(reloaded.file_icons, IconSet::Minimal);
        assert_eq!(
            reloaded.files_font_family,
            Some(TerminalFontFamily::new("Berkeley Mono"))
        );
        assert_eq!(reloaded.files_font_size, Some(17));
        assert_eq!(reloaded.markdown_open_as, MarkdownOpenAs::Source);
        assert_eq!(reloaded.changes_diff_mode, DiffViewMode::Split);
        assert_eq!(reloaded.file_tree_width, 310.);
        assert_eq!(reloaded.file_link_open_in, FileLinkOpenIn::Preview);
        assert_eq!(reloaded.file_link_editor, FileLinkEditor::Zed);

        reloaded.save(&path).unwrap();
        let raw_on: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(raw_on.get("showSidePanel").is_none());
        assert!(
            raw_on.get("filesDisabledViews").is_none(),
            "filesDisabledViews must be omitted once re-enabled"
        );
    }

    // 2. Turning off the final view individually reflects in Enable Files and remembers that view.
    let mut final_tree = AppSettings {
        files_view: true,
        changes_view: false,
        ..AppSettings::default()
    };
    assert!(final_tree.set_files_view_enabled(false));
    assert!(!final_tree.files_pane_enabled());
    assert!(final_tree.set_files_pane_enabled(true));
    assert_eq!(
        (final_tree.files_view, final_tree.changes_view),
        (true, false)
    );

    let mut final_changes = AppSettings {
        files_view: false,
        changes_view: true,
        ..AppSettings::default()
    };
    assert!(final_changes.set_changes_view_enabled(false));
    assert!(!final_changes.files_pane_enabled());
    assert!(final_changes.set_files_pane_enabled(true));
    assert_eq!(
        (final_changes.files_view, final_changes.changes_view),
        (false, true)
    );

    // 3. Upgrades with both views off (with or without legacy showSidePanel or empty
    //    filesDisabledViews) load as disabled and default to both on when re-enabled.
    for (name, payload) in [
        ("both-off", r#"{"filesView":false,"changesView":false}"#),
        (
            "both-off-legacy-false",
            r#"{"showSidePanel":false,"filesView":false,"changesView":false}"#,
        ),
        (
            "both-off-legacy-true",
            r#"{"showSidePanel":true,"filesView":false,"changesView":false}"#,
        ),
        (
            "both-off-empty-saved",
            r#"{"filesView":false,"changesView":false,"filesDisabledViews":{"filesView":false,"changesView":false}}"#,
        ),
    ] {
        let path = temp.path().join(format!("{name}.json"));
        fs::write(&path, payload).unwrap();
        let mut upgraded = AppSettings::load(&path).unwrap();
        assert!(!upgraded.files_pane_enabled(), "{name}");
        assert_eq!(upgraded.files_disabled_views, None, "{name}");
        assert!(upgraded.set_files_pane_enabled(true), "{name}");
        assert!(upgraded.files_view && upgraded.changes_view, "{name}");
        upgraded.save(&path).unwrap();
        let raw: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(raw.get("showSidePanel").is_none(), "{name}");
        assert!(raw.get("filesDisabledViews").is_none(), "{name}");
    }

    // 4. Stale filesDisabledViews on an enabled file is normalized away.
    let stale_path = temp.path().join("stale-enabled.json");
    fs::write(
        &stale_path,
        r#"{"filesView":true,"changesView":false,"filesDisabledViews":{"filesView":false,"changesView":true}}"#,
    )
    .unwrap();
    let normalized = AppSettings::load(&stale_path).unwrap();
    assert!(normalized.files_view && !normalized.changes_view);
    assert_eq!(normalized.files_disabled_views, None);
}

#[test]
fn bad_side_panel_values_normalize_to_their_defaults() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");
    for (json, size) in [
        (
            r#"{"fileIcons":"seti","markdownOpenAs":"preview","newChatPanel":"changes","filesFontFamily":"  ","filesFontSize":0}"#,
            None,
        ),
        (
            r#"{"filesFontFamily":"","filesFontSize":99}"#,
            Some(TERMINAL_FONT_SIZE_MAX),
        ),
        (
            r#"{"filesFontFamily":null,"filesFontSize":3}"#,
            Some(TERMINAL_FONT_SIZE_MIN),
        ),
    ] {
        fs::write(&path, json).unwrap();
        let settings = AppSettings::load(&path).unwrap();
        assert_eq!(settings.file_icons, crate::file_icons::IconSet::Catppuccin);
        assert_eq!(settings.markdown_open_as, MarkdownOpenAs::Rendered);
        assert_eq!(settings.files_font_family, None, "{json}");
        assert_eq!(settings.files_font_size, size, "{json}");
    }
}

#[test]
fn the_viewer_font_follows_the_terminal_and_a_missing_one_draws_bundled() {
    let terminal = AppSettings {
        terminal_font_size: 15,
        ..AppSettings::default()
    };
    assert_eq!(terminal.files_font_size(), 15, "follows the terminal");
    let own = AppSettings {
        files_font_size: Some(11),
        ..terminal.clone()
    };
    assert_eq!(own.files_font_size(), 11);
    assert_eq!(
        AppSettings {
            files_font_size: None,
            ..own
        }
        .files_font_size(),
        15,
        "Reset follows the terminal again"
    );

    // A saved font that is not installed draws as the bundled font,
    // and the choice survives a save.
    let missing = TerminalFontFamily::new("Gone Mono");
    assert_eq!(
        missing.resolved_font(false).family.as_ref(),
        crate::terminal::fonts::BUNDLED_FONT
    );
    assert_eq!(missing.resolved_font(true).family.as_ref(), "Gone Mono");
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");
    AppSettings {
        files_font_family: Some(missing.clone()),
        ..AppSettings::default()
    }
    .save(&path)
    .unwrap();
    assert_eq!(
        AppSettings::load(&path).unwrap().files_font_family,
        Some(missing)
    );
}

#[test]
fn old_mission_permission_setting_is_ignored() {
    let settings: AppSettings =
        serde_json::from_str(r#"{"missionPermissionMode":"auto"}"#).unwrap();
    let saved = serde_json::to_string(&settings).unwrap();
    assert!(!saved.contains("missionPermissionMode"));
}

#[test]
fn zoom_values_snap_and_nudge_within_the_shipped_domain() {
    assert_eq!(normalize_zoom(1.16), 1.2);
    assert_eq!(normalize_zoom(99.), 2.);
    assert_eq!(normalize_zoom(0.01), 0.6);
    assert_eq!(normalize_zoom(-1.), 1.);
    assert_eq!(normalize_zoom(f32::NAN), 1.);
    assert_eq!(nudge_zoom(1., 1), 1.1);
    assert_eq!(nudge_zoom(0.6, -1), 0.6);
    assert_eq!(nudge_zoom(2., 1), 2.);
    assert_eq!(nudge_zoom(1.3, 0), 1.);
}

#[test]
fn sidebar_width_and_collapse_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");
    let mut settings = AppSettings {
        sidebar_width: 376.,
        sidebar_collapsed: true,
        ..AppSettings::default()
    };
    settings
        .sidebar
        .select(SidebarSelection::View(PresetKind::Active));
    settings.save(&path).unwrap();

    let loaded = AppSettings::load(&path).unwrap();
    assert_eq!(loaded.sidebar_width, 376.);
    assert!(loaded.sidebar_collapsed);
    assert_eq!(
        loaded.sidebar.current,
        SidebarSelection::View(PresetKind::Active)
    );
    assert_eq!(loaded.sidebar.last_view, PresetKind::Active);
}

#[test]
fn sidebar_settings_migrate_legacy_active_only_and_enforce_guardrails() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");

    // Legacy sidebarActiveOnly (camelCase) and sidebar_active_only (snake_case) migrate.
    for (key, active_only, expected) in [
        ("sidebarActiveOnly", true, PresetKind::Active),
        ("sidebarActiveOnly", false, PresetKind::Projects),
        ("sidebar_active_only", true, PresetKind::Active),
        ("sidebar_active_only", false, PresetKind::Projects),
    ] {
        std::fs::write(&path, serde_json::json!({ (key): active_only }).to_string()).unwrap();
        let loaded = AppSettings::load(&path).unwrap();
        assert_eq!(loaded.sidebar.current, SidebarSelection::View(expected));
        assert_eq!(loaded.sidebar.last_view, expected);
        assert_eq!(
            loaded
                .sidebar
                .available_views(false)
                .map(|view| view.preset)
                .collect::<Vec<_>>(),
            vec![PresetKind::Projects, PresetKind::Active]
        );
        let projects = loaded.sidebar.view(PresetKind::Projects);
        assert!(
            projects.enabled
                && projects.pinned_section
                && !projects.roles_section
                && !projects.shows_roles_section()
                && projects.statuses == StatusFlags::all()
        );
        let active = loaded.sidebar.view(PresetKind::Active);
        assert!(
            active.enabled
                && active.pinned_section
                && active.roles_section
                && active.shows_roles_section()
                && active.statuses == StatusFlags::active()
        );
        loaded.save(&path).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(saved.get(key).is_none());
        assert!(saved.get("sidebar").is_some());
    }

    // Order, enable flags, pinned_section, statuses and team selection survive restart.
    let mut custom = AppSettings::default();
    assert!(custom.sidebar.move_view(PresetKind::Active, 0));
    custom
        .sidebar
        .view_mut(PresetKind::Active)
        .unwrap()
        .roles_section = false;
    custom
        .sidebar
        .view_mut(PresetKind::Projects)
        .unwrap()
        .pinned_section = false;
    custom
        .sidebar
        .view_mut(PresetKind::Projects)
        .unwrap()
        .statuses = StatusFlags {
        running: true,
        attention: false,
        stopped: false,
    };
    assert!(custom
        .sidebar
        .select(SidebarSelection::View(PresetKind::Active)));
    assert!(custom.sidebar.select(SidebarSelection::Crews));
    custom.save(&path).unwrap();
    let reloaded = AppSettings::load(&path).unwrap();
    assert_eq!(reloaded.sidebar.current, SidebarSelection::Crews);
    assert_eq!(reloaded.sidebar.last_view, PresetKind::Active);
    assert_eq!(
        reloaded
            .sidebar
            .available_views(false)
            .map(|view| view.preset)
            .collect::<Vec<_>>(),
        vec![PresetKind::Active, PresetKind::Projects]
    );
    let projects = reloaded.sidebar.view(PresetKind::Projects);
    assert!(!projects.pinned_section);
    assert!(!projects.roles_section);
    assert!(!reloaded.sidebar.view(PresetKind::Active).roles_section);
    assert_eq!(
        projects.statuses,
        StatusFlags {
            running: true,
            attention: false,
            stopped: false
        }
    );

    // Guardrail: at least one view stays enabled.
    let mut guarded = reloaded.sidebar.clone();
    assert!(guarded.set_enabled(PresetKind::Projects, false));
    assert!(!guarded.set_enabled(PresetKind::Active, false));
    assert!(guarded.is_preset_enabled(PresetKind::Active));
    assert_eq!(guarded.enabled_count(), 1);

    // Cycle from Crews returns to last_view, and Reset defaults restores spec defaults.
    assert!(guarded.cycle_session_view());
    assert_eq!(guarded.current, SidebarSelection::View(PresetKind::Active));
    assert!(guarded.reset_view_defaults(PresetKind::Projects));
    let reset_projects = guarded.view(PresetKind::Projects);
    assert!(reset_projects.pinned_section);
    assert!(!reset_projects.roles_section);
    assert_eq!(reset_projects.statuses, StatusFlags::all());
    assert!(!reset_projects.enabled);
    assert!(guarded.reset_view_defaults(PresetKind::Active));
    let reset_active = guarded.view(PresetKind::Active);
    assert!(reset_active.pinned_section);
    assert!(reset_active.roles_section);
    assert_eq!(reset_active.statuses, StatusFlags::active());
}

#[test]
fn saved_projects_and_active_roles_preferences_migrate_and_preserve_opt_outs() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");

    // 1. Pre-#1753 settings without rolesSection default Active to on and Projects to off.
    std::fs::write(
        &path,
        r#"{
            "sidebar": {
                "current": {"view": "projects"},
                "lastView": "projects",
                "views": [
                    {
                        "preset": "active",
                        "enabled": true,
                        "pinnedSection": true,
                        "statuses": {"running": true, "attention": true, "stopped": true}
                    },
                    {
                        "preset": "projects",
                        "enabled": true,
                        "pinnedSection": false,
                        "statuses": {"running": true, "attention": false, "stopped": false}
                    }
                ]
            },
            "sidebarCollapsedProjects": ["proj-folded"],
            "sidebarCollapsedActiveGroups": ["agents", "terminals"]
        }"#,
    )
    .unwrap();

    let loaded = AppSettings::load(&path).unwrap();
    assert_eq!(
        loaded.sidebar.current,
        SidebarSelection::View(PresetKind::Projects)
    );
    assert_eq!(loaded.sidebar.last_view, PresetKind::Projects);
    assert_eq!(PresetKind::Projects.key(), "projects");
    assert_eq!(PresetKind::Projects.label(), "Projects");
    assert_eq!(PresetKind::Projects.icon(), "folder.svg");
    assert!(!PresetKind::Projects.supports_roles_section());
    assert!(PresetKind::Active.supports_roles_section());
    assert_eq!(
        loaded
            .sidebar
            .available_views(false)
            .map(|view| view.preset)
            .collect::<Vec<_>>(),
        vec![PresetKind::Active, PresetKind::Projects]
    );
    let projects = loaded.sidebar.view(PresetKind::Projects);
    assert!(!projects.pinned_section);
    assert!(!projects.roles_section);
    assert!(!projects.shows_roles_section());
    assert_eq!(
        projects.statuses,
        StatusFlags {
            running: true,
            attention: false,
            stopped: false,
        }
    );
    let active = loaded.sidebar.view(PresetKind::Active);
    assert!(active.roles_section);
    assert!(active.shows_roles_section());
    assert!(loaded.sidebar_collapsed_projects.contains("proj-folded"));
    // Old Agents/Terminals folds never collapse the new Sessions/Missions headings.
    assert!(!loaded.sidebar_collapsed_active_groups.contains("sessions"));
    assert!(!loaded.sidebar_collapsed_active_groups.contains("missions"));

    // 2. Older #1753/#1768 settings with projects.rolesSection=true and explicit active.rolesSection=false
    // ignore/clear Projects' rolesSection while preserving Active's explicit opt-out.
    std::fs::write(
        &path,
        r#"{
            "sidebar": {
                "current": {"view": "projects"},
                "lastView": "projects",
                "views": [
                    {
                        "preset": "projects",
                        "enabled": true,
                        "pinnedSection": true,
                        "rolesSection": true,
                        "statuses": {"running": true, "attention": true, "stopped": true}
                    },
                    {
                        "preset": "active",
                        "enabled": true,
                        "pinnedSection": true,
                        "rolesSection": false,
                        "statuses": {"running": true, "attention": true, "stopped": false}
                    }
                ]
            }
        }"#,
    )
    .unwrap();
    let migrated = AppSettings::load(&path).unwrap();
    assert!(!migrated.sidebar.view(PresetKind::Projects).roles_section);
    assert!(!migrated
        .sidebar
        .view(PresetKind::Projects)
        .shows_roles_section());
    assert!(!migrated.sidebar.view(PresetKind::Active).roles_section);
    assert!(!migrated
        .sidebar
        .view(PresetKind::Active)
        .shows_roles_section());
    migrated.save(&path).unwrap();
    let resaved = AppSettings::load(&path).unwrap();
    assert!(!resaved.sidebar.view(PresetKind::Projects).roles_section);
    assert!(!resaved.sidebar.view(PresetKind::Active).roles_section);
}

#[test]
fn list_page_sizes_default_and_persist_independently() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");
    std::fs::write(&path, "{}").unwrap();
    let old = AppSettings::load(&path).unwrap();
    assert_eq!((old.roles_page_size, old.crews_page_size), (10, 10));
    let settings = AppSettings {
        roles_page_size: 25,
        crews_page_size: 50,
        ..old
    };
    settings.save(&path).unwrap();
    let loaded = AppSettings::load(&path).unwrap();
    assert_eq!((loaded.roles_page_size, loaded.crews_page_size), (25, 50));
    std::fs::write(&path, r#"{"rolesPageSize":0,"crewsPageSize":8}"#).unwrap();
    let invalid = AppSettings::load(&path).unwrap();
    assert_eq!((invalid.roles_page_size, invalid.crews_page_size), (10, 10));
}

#[test]
fn terminal_and_chat_panel_settings_follow_the_shipped_domains() {
    assert_eq!(normalize_chat_panel_width(376.), 376.);
    assert_eq!(normalize_chat_panel_width(f32::NAN), CHAT_PANEL_DEFAULT);
    assert_eq!(clamp_chat_panel_width(999.), 480.);
    assert_eq!(normalize_file_viewer_width(f32::NAN), 460.);
    assert_eq!(normalize_file_viewer_width(9999.), 460.);
    assert_eq!(clamp_file_viewer_width(9999.), 1200.);
    assert_eq!(normalize_file_tree_width(320.), 320.);
    assert_eq!(normalize_file_tree_width(f32::NAN), 240.);
    assert_eq!(normalize_file_tree_width(100.), 240.);
    assert_eq!(normalize_file_tree_width(481.), 240.);
    assert_eq!(clamp_file_tree_width(100.), 160.);
    assert_eq!(clamp_file_tree_width(9999.), 480.);

    let serialized = serde_json::to_value(AppSettings {
        terminal_cursor_style: TerminalCursorStyle::Bar,
        chat_panel_width: 440.,
        file_viewer_width: 620.,
        ..AppSettings::default()
    })
    .unwrap();
    assert_eq!(serialized["terminalCursorStyle"], "bar");
    assert!(serialized.get("terminalScrollback").is_none());
    assert!(serialized.get("chatPanelOpen").is_none());
    assert!(serialized.get("changesViewerWidth").is_none());
    assert_eq!(serialized["chatPanelWidth"], 440.);
    assert_eq!(serialized["fileViewerWidth"], 620.);

    // Legacy `changesViewerWidth` deserializes cleanly without error and is dropped on save.
    let legacy: AppSettings =
        serde_json::from_str(r#"{"changesViewerWidth":520,"fileViewerWidth":540}"#).unwrap();
    assert_eq!(legacy.file_viewer_width, 540.);
    let legacy_only: AppSettings = serde_json::from_str(r#"{"changesViewerWidth":520}"#).unwrap();
    assert_eq!(legacy_only.file_viewer_width, FILE_VIEWER_DEFAULT);
    assert!(serde_json::to_value(&legacy_only)
        .unwrap()
        .get("changesViewerWidth")
        .is_none());
}

#[test]
fn mission_workspace_preferences_round_trip_and_normalize() {
    let mut settings = AppSettings {
        mission_rail_width: 412.,
        ..AppSettings::default()
    };
    settings
        .last_mission_terminal_ids
        .insert("mission".into(), "session".into());
    let value = serde_json::to_value(&settings).unwrap();
    assert!(value.get("missionRailOpen").is_none());
    assert_eq!(value["missionRailWidth"], 412.);
    assert_eq!(value["lastMissionTerminalIds"]["mission"], "session");

    settings.mission_rail_width = f32::NAN;
    settings
        .last_mission_terminal_ids
        .insert(String::new(), String::new());
    settings.normalize();
    assert_eq!(settings.mission_rail_width, MISSION_RAIL_DEFAULT);
    assert_eq!(settings.last_mission_terminal_ids.len(), 1);
}

#[test]
fn invalid_persisted_values_follow_react_fallbacks() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");
    fs::write(
            &path,
            r#"{"appZoom":1.26,"windowWidth":0,"windowHeight":-1,"terminalFontSize":99,"sidebarWidth":900}"#,
        )
        .unwrap();

    let loaded = AppSettings::load(&path).unwrap();
    assert_eq!(loaded.app_zoom, 1.3);
    assert_eq!(loaded.terminal_font_size, TERMINAL_FONT_SIZE_MAX);
    assert_eq!(loaded.sidebar_width, SIDEBAR_DEFAULT);
    assert!(!loaded.sidebar_collapsed);
    assert_eq!(
        loaded.sidebar.current,
        SidebarSelection::View(PresetKind::Projects)
    );
    assert!(loaded.sidebar_projects_open);
    assert!(loaded.sidebar_chats_open);

    fs::write(&path, r#"{"sidebarWidth":200}"#).unwrap();
    assert_eq!(AppSettings::load(&path).unwrap().sidebar_width, SIDEBAR_MIN);

    assert_eq!(normalize_terminal_font_size(0), TERMINAL_FONT_SIZE_DEFAULT);
    assert_eq!(normalize_terminal_font_size(1), TERMINAL_FONT_SIZE_MIN);
}

#[test]
fn terminal_settings_default_round_trip_and_normalize() {
    let old: AppSettings =
        serde_json::from_str(r#"{"terminalFontSize":14,"terminalCursorStyle":"bar"}"#).unwrap();
    assert_eq!(old.terminal_font_size, 14);
    assert_eq!(old.terminal_line_height, 1.4);
    assert!(!old.terminal_cursor_blink);
    assert_eq!(old.terminal_scrollback_lines, 10_000);
    assert!(!old.terminal_copy_on_select);

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");
    let settings = AppSettings {
        terminal_font_size: 8,
        terminal_line_height: 1.1,
        terminal_cursor_blink: true,
        terminal_scrollback_lines: 50_000,
        terminal_copy_on_select: true,
        ..AppSettings::default()
    };
    settings.save(&path).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(json["terminalLineHeight"], serde_json::json!(1.1));
    assert_eq!(json["terminalCursorBlink"], true);
    assert_eq!(json["terminalScrollbackLines"], 50_000);
    assert_eq!(json["terminalCopyOnSelect"], true);
    assert_eq!(AppSettings::load(&path).unwrap(), settings);

    fs::write(
        &path,
        r#"{"terminalFontSize":40,"terminalLineHeight":1.94,"terminalScrollbackLines":7000}"#,
    )
    .unwrap();
    let loaded = AppSettings::load(&path).unwrap();
    assert_eq!(loaded.terminal_font_size, 32);
    assert_eq!(loaded.terminal_line_height, 1.6);
    assert_eq!(loaded.terminal_scrollback_lines, 7_000);

    assert_eq!(normalize_terminal_font_size(7), 8);
    assert_eq!(normalize_terminal_font_size(20), 20);
    assert_eq!(normalize_terminal_line_height(1.24), 1.2);
    assert_eq!(normalize_terminal_line_height(1.25), 1.3);
    assert_eq!(normalize_terminal_line_height(0.5), 1.0);
    assert_eq!(normalize_terminal_line_height(f32::NAN), 1.4);
    assert_eq!(normalize_terminal_scrollback(0), 1_000);
    assert_eq!(normalize_terminal_scrollback(1_000_000), 50_000);
    for preset in TERMINAL_SCROLLBACK_PRESETS {
        assert_eq!(normalize_terminal_scrollback(preset), preset);
    }
}

#[test]
fn a_skipped_update_version_survives_a_restart() {
    let settings = AppSettings {
        skipped_update_version: Some("0.19.5".into()),
        ..AppSettings::default()
    };
    let saved = serde_json::to_string(&settings).unwrap();
    let loaded: AppSettings = serde_json::from_str(&saved).unwrap();
    assert_eq!(loaded.skipped_update_version.as_deref(), Some("0.19.5"));
    let older: AppSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(older.skipped_update_version, None);
}

#[test]
fn persisted_settings_use_the_current_contract() {
    let value = serde_json::to_value(AppSettings::default()).unwrap();
    assert_eq!(value["appTheme"], "auto");
    assert_eq!(value["lightAppTheme"], "runner-light");
    assert_eq!(value["darkAppTheme"], "carbon");
    assert!(value.get("lightTerminalTheme").is_none());
    assert!(value.get("darkTerminalTheme").is_none());
    assert!(value.get("terminalTheme").is_none());
    assert_eq!(
        value["terminalFontFamily"],
        crate::terminal::fonts::BUNDLED_FONT
    );
    assert!(value.get("defaultCrewId").is_none());
    assert_eq!(value["defaultWorkingDir"], "");
    assert_eq!(value["resumeOnLaunch"], true);
    assert_eq!(value["automaticallyCheckForUpdates"], true);
    assert!(value["skippedUpdateVersion"].is_null());
    assert_eq!(value["defaultRuntime"], "");
    assert_eq!(value["initializedCommandInstall"], false);
    assert_eq!(value["runnerSkillEnabled"], true);
    assert_eq!(value["keymapOverrides"], serde_json::json!({}));
}

#[test]
fn legacy_default_crew_is_ignored_and_dropped_on_save() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");
    fs::write(
        &path,
        r#"{"defaultCrewId":"old-crew","resumeOnLaunch":false}"#,
    )
    .unwrap();

    let settings = AppSettings::load(&path).unwrap();
    assert!(!settings.resume_on_launch);
    settings.save(&path).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["resumeOnLaunch"], false);
    assert!(saved.get("defaultCrewId").is_none());
}

#[test]
fn legacy_theme_settings_migrate_and_drop_terminal_theme_keys_on_save() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");

    for json in [
        r#"{"terminalTheme":"catppuccin-mocha","lightTerminalTheme":"runner","darkTerminalTheme":"catppuccin-mocha","lightAppTheme":"codex","darkAppTheme":"unknown-dark","sidebarWidth":376}"#,
        r#"{"lightTerminalTheme":"rose-pine-dawn","darkTerminalTheme":"runner","sidebarWidth":376}"#,
        r#"{"sidebarWidth":376}"#,
    ] {
        fs::write(&path, json).unwrap();
        let loaded = AppSettings::load(&path).unwrap();
        assert_eq!(loaded.light_app_theme, LightTheme::RunnerLight);
        assert_eq!(loaded.dark_app_theme, DarkTheme::Runner);
        assert_eq!(loaded.sidebar_width, 376.);

        loaded.save(&path).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(saved.get("lightTerminalTheme").is_none());
        assert!(saved.get("darkTerminalTheme").is_none());
        assert!(saved.get("terminalTheme").is_none());
    }

    fs::write(
            &path,
            r#"{"lightAppTheme":"gruvbox-light","darkAppTheme":"tokyo-night","lightTerminalTheme":"runner","darkTerminalTheme":"catppuccin-mocha","terminalTheme":"runner","sidebarWidth":376}"#,
        )
        .unwrap();
    let loaded = AppSettings::load(&path).unwrap();
    assert_eq!(loaded.light_app_theme, LightTheme::GruvboxLight);
    assert_eq!(loaded.dark_app_theme, DarkTheme::TokyoNight);
    assert_eq!(loaded.sidebar_width, 376.);

    loaded.save(&path).unwrap();
    let saved: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved["lightAppTheme"], "gruvbox-light");
    assert_eq!(saved["darkAppTheme"], "tokyo-night");
    assert!(saved.get("lightTerminalTheme").is_none());
    assert!(saved.get("darkTerminalTheme").is_none());
    assert!(saved.get("terminalTheme").is_none());
}

#[test]
fn app_themes_round_trip_every_light_and_dark_choice() {
    for (light, dark) in LightTheme::ALL.into_iter().zip(DarkTheme::ALL) {
        let json = serde_json::to_value(AppSettings {
            light_app_theme: light,
            dark_app_theme: dark,
            ..AppSettings::default()
        })
        .unwrap();
        assert_eq!(json["lightAppTheme"], light.key());
        assert_eq!(json["darkAppTheme"], dark.key());
        assert!(json.get("lightTerminalTheme").is_none());
        assert!(json.get("darkTerminalTheme").is_none());
        assert!(json.get("terminalTheme").is_none());

        let reloaded: AppSettings = serde_json::from_value(json).unwrap();
        assert_eq!(reloaded.light_app_theme, light);
        assert_eq!(reloaded.dark_app_theme, dark);
        assert_eq!(LightTheme::parse(light.key()), Some(light));
        assert_eq!(DarkTheme::parse(dark.key()), Some(dark));
    }

    assert_eq!(LightTheme::parse("unknown"), None);
    assert_eq!(DarkTheme::parse("runner-dark"), None);
    let fallback: AppSettings =
        serde_json::from_str(r#"{"lightAppTheme":"invalid","darkAppTheme":"invalid"}"#).unwrap();
    assert_eq!(fallback.light_app_theme, LightTheme::RunnerLight);
    assert_eq!(fallback.dark_app_theme, DarkTheme::Runner);
}

#[test]
fn terminal_palette_comes_from_the_resolved_variant() {
    use runner_terminal::palette;
    assert_eq!(
        terminal_palette(&AppSettings::default(), ThemeVariant::RunnerLight),
        palette::ROSE_PINE_DAWN
    );
    assert_eq!(
        terminal_palette(&AppSettings::default(), ThemeVariant::Carbon),
        palette::RUNNER
    );
    for variant in ThemeVariant::ALL {
        assert_eq!(
            terminal_palette(&AppSettings::default(), variant),
            variant.terminal_palette(),
            "{variant:?}"
        );
    }
}

#[test]
fn keymap_overrides_round_trip_null_and_normalize_bad_entries() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");
    fs::write(
        &path,
        r#"{
                "keymapOverrides": {
                    "command-palette": null,
                    "toggle-sidebar": {
                        "meta": true,
                        "ctrl": false,
                        "alt": false,
                        "shift": false,
                        "code": "KeyP"
                    },
                    "zoom-in": { "meta": "yes", "code": "Equal" },
                    "future-action": null
                }
            }"#,
    )
    .unwrap();

    let loaded = AppSettings::load(&path).unwrap();
    assert_eq!(loaded.keymap_overrides.len(), 2);
    assert!(loaded.keymap_overrides["command-palette"].is_none());
    assert_eq!(
        loaded.keymap_overrides["toggle-sidebar"]
            .as_ref()
            .unwrap()
            .code,
        "KeyP"
    );
    loaded.save(&path).unwrap();
    let saved: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(saved["keymapOverrides"]["command-palette"].is_null());
    assert!(saved["keymapOverrides"].get("future-action").is_none());

    fs::write(&path, r#"{"keymapOverrides": ["bad"]}"#).unwrap();
    assert!(AppSettings::load(&path)
        .unwrap()
        .keymap_overrides
        .is_empty());
}

#[test]
fn terminal_fonts_migrate_each_legacy_choice() {
    assert_eq!(
        AppSettings::default().terminal_font_family.family(),
        crate::terminal::fonts::BUNDLED_FONT
    );
    for (saved, expected) in [
        ("JetBrains Mono", crate::terminal::fonts::BUNDLED_FONT),
        ("Meslo Nerd Font", crate::terminal::fonts::BUNDLED_FONT),
        ("Menlo", runner_app::theme::SYSTEM_MONOSPACE_FONT),
        ("System default", "System default"),
        ("Monaco", "Monaco"),
        ("SF Mono", "SF Mono"),
        ("Fira Code", "Fira Code"),
    ] {
        let parsed: TerminalFontFamily = serde_json::from_value(serde_json::json!(saved)).unwrap();
        assert_eq!(parsed.family(), expected, "{saved}");
    }
}

#[test]
fn missing_terminal_font_falls_back_without_overwriting_saved_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ui-settings.json");
    fs::write(&path, r#"{"terminalFontFamily":"Runner Missing Font 931"}"#).unwrap();
    let settings = AppSettings::load(&path).unwrap();
    assert_eq!(
        settings
            .terminal_font_family
            .resolved_font(false)
            .family
            .as_ref(),
        crate::terminal::fonts::BUNDLED_FONT
    );
    settings.save(&path).unwrap();
    assert_eq!(
        AppSettings::load(&path)
            .unwrap()
            .terminal_font_family
            .family(),
        "Runner Missing Font 931"
    );
}

#[test]
fn terminal_fonts_use_bundled_icons_and_platform_fallbacks() {
    let family = TerminalFontFamily::new("SF Mono");
    let font = family.resolved_font(true);
    assert_eq!(font.family.as_ref(), "SF Mono");
    let expected = std::iter::once(crate::terminal::fonts::BUNDLED_FONT)
        .chain(
            runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS
                .iter()
                .copied(),
        )
        .collect::<Vec<_>>();
    assert_eq!(font.fallbacks.unwrap().fallback_list(), expected);
}

#[test]
fn terminal_text_fallback_follows_primary_and_ordered_list_without_automatic_bundled_step() {
    let family = TerminalFontFamily::new("SF Mono");

    // Empty fallback list with a custom primary uses platform fallbacks only (no BUNDLED_FONT).
    let system_default = family.resolved_terminal_text_font(&[], true);
    assert_eq!(system_default.family.as_ref(), "SF Mono");
    let platform_only: Vec<&str> = runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS.to_vec();
    assert_eq!(
        system_default.fallbacks.unwrap().fallback_list(),
        platform_only
    );

    // Explicit ordered fallbacks go ahead of platform fallbacks in exact order
    // and still omit BUNDLED_FONT.
    let order_a = ["Songti SC", "Kaiti SC"];
    let order_b = ["Kaiti SC", "Songti SC"];
    let with_a = family.resolved_terminal_text_font(&order_a, true);
    let with_b = family.resolved_terminal_text_font(&order_b, true);
    assert_eq!(with_a.family.as_ref(), "SF Mono");
    let expected_a = ["Songti SC", "Kaiti SC"]
        .into_iter()
        .chain(
            runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS
                .iter()
                .copied(),
        )
        .collect::<Vec<_>>();
    let expected_b = ["Kaiti SC", "Songti SC"]
        .into_iter()
        .chain(
            runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS
                .iter()
                .copied(),
        )
        .collect::<Vec<_>>();
    assert_eq!(
        with_a.fallbacks.clone().unwrap().fallback_list(),
        expected_a
    );
    assert_eq!(
        with_b.fallbacks.clone().unwrap().fallback_list(),
        expected_b
    );
    assert_ne!(with_a, with_b);

    // Unavailable primary substitutes BUNDLED_FONT while keeping the ordered fallbacks.
    let missing = family.resolved_terminal_text_font(&order_a, false);
    assert_eq!(
        missing.family.as_ref(),
        crate::terminal::fonts::BUNDLED_FONT
    );
    assert_eq!(missing.fallbacks.unwrap().fallback_list(), expected_a);
}

#[test]
fn terminal_icon_font_uses_bundled_fallback_only_for_installed_custom_primary() {
    let bundled = TerminalFontFamily::new(crate::terminal::fonts::BUNDLED_FONT);
    let order = ["Songti SC", "Kaiti SC"];
    assert!(bundled.resolved_terminal_icon_font(&[], true).is_none());
    assert!(bundled.resolved_terminal_icon_font(&order, true).is_none());

    let custom = TerminalFontFamily::new("SF Mono");
    assert!(custom.resolved_terminal_icon_font(&[], false).is_none());
    assert!(custom.resolved_terminal_icon_font(&order, false).is_none());

    // Custom primary without user fallbacks: [BUNDLED_FONT, ...TERMINAL_FONT_FALLBACKS].
    let icon_default = custom.resolved_terminal_icon_font(&[], true).unwrap();
    assert_eq!(icon_default.family.as_ref(), "SF Mono");
    let expected_default = std::iter::once(crate::terminal::fonts::BUNDLED_FONT)
        .chain(
            runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS
                .iter()
                .copied(),
        )
        .collect::<Vec<_>>();
    assert_eq!(
        icon_default.fallbacks.unwrap().fallback_list(),
        expected_default
    );

    // Custom primary with ordered fallbacks: [BUNDLED_FONT, ...user_fallbacks, ...TERMINAL_FONT_FALLBACKS].
    let icon_with_fallbacks = custom.resolved_terminal_icon_font(&order, true).unwrap();
    assert_eq!(icon_with_fallbacks.family.as_ref(), "SF Mono");
    let expected_with_fallbacks = [
        crate::terminal::fonts::BUNDLED_FONT,
        "Songti SC",
        "Kaiti SC",
    ]
    .into_iter()
    .chain(
        runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS
            .iter()
            .copied(),
    )
    .collect::<Vec<_>>();
    assert_eq!(
        icon_with_fallbacks.fallbacks.unwrap().fallback_list(),
        expected_with_fallbacks
    );
}

#[test]
fn terminal_fallback_ignores_empty_same_duplicate_and_bundled_entries() {
    let family = TerminalFontFamily::new("SF Mono");
    let baseline = family.resolved_terminal_text_font(&[], true);
    for choice in ["", "   ", "SF Mono", crate::terminal::fonts::BUNDLED_FONT] {
        assert_eq!(
            family.resolved_terminal_text_font(&[choice], true),
            baseline,
            "{choice}"
        );
    }

    // Skipped entries (primary, blank, bundled, duplicate) do not block later valid entries.
    let mixed = [
        "",
        "SF Mono",
        crate::terminal::fonts::BUNDLED_FONT,
        " Songti SC ",
        "Songti SC",
        "Kaiti SC",
    ];
    assert_eq!(
        family.resolved_terminal_text_font(&mixed, true),
        family.resolved_terminal_text_font(&["Songti SC", "Kaiti SC"], true)
    );
}

#[test]
fn terminal_fallback_excludes_bundled_in_memory_inter_on_macos_and_windows() {
    use crate::terminal::fonts::BUNDLED_UI_FONT;

    assert_eq!(
        terminal_fallback_is_supported(BUNDLED_UI_FONT),
        !cfg!(any(target_os = "macos", windows))
    );
    let family = TerminalFontFamily::new("SF Mono");
    let resolved = family.resolved_terminal_text_font(&[BUNDLED_UI_FONT], true);
    assert_eq!(
        resolved
            .fallbacks
            .unwrap()
            .fallback_list()
            .first()
            .map(String::as_str)
            == Some(BUNDLED_UI_FONT),
        !cfg!(any(target_os = "macos", windows))
    );
}

#[test]
#[cfg(target_os = "macos")]
fn pingfang_is_not_used_as_an_explicit_cascade_family() {
    assert!(!terminal_fallback_is_supported("PingFang SC"));
    assert!(!terminal_fallback_is_supported("PingFang HK"));
    assert!(terminal_fallback_is_supported("Songti SC"));
    let family = TerminalFontFamily::new("SF Mono");
    assert_eq!(
        family.resolved_terminal_text_font(&["PingFang SC"], true),
        family.resolved_terminal_text_font(&[], true)
    );
    // PingFang in position 1 must not stop a valid entry in position 2.
    assert_eq!(
        family
            .resolved_terminal_text_font(&["PingFang SC", "Songti SC"], true)
            .fallbacks
            .unwrap()
            .fallback_list()[0],
        "Songti SC"
    );
}

#[test]
fn terminal_fallback_persists_plural_key_normalizes_before_cap_and_migrates_legacy_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ui-settings.json");

    // Round-trip writes ONLY `terminalFallbackFontFamilies` and never the legacy singular key.
    let settings = AppSettings {
        terminal_fallback_font_families: vec!["Songti SC".to_owned(), "Kaiti SC".to_owned()],
        ..Default::default()
    };
    settings.save(&path).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        saved["terminalFallbackFontFamilies"],
        serde_json::json!(["Songti SC", "Kaiti SC"])
    );
    assert!(saved.get("terminalFallbackFontFamily").is_none());
    assert_eq!(
        AppSettings::load(&path)
            .unwrap()
            .terminal_fallback_font_families,
        vec!["Songti SC".to_owned(), "Kaiti SC".to_owned()]
    );

    // Raw family names are preserved without applying primary-font legacy migrations.
    fs::write(
        &path,
        r#"{"terminalFallbackFontFamilies":["JetBrains Mono","Menlo"]}"#,
    )
    .unwrap();
    assert_eq!(
        AppSettings::load(&path)
            .unwrap()
            .terminal_fallback_font_families,
        vec!["JetBrains Mono".to_owned(), "Menlo".to_owned()]
    );

    // Legacy singular key migrates as a single-entry list when the plural key is absent,
    // and saving writes only the plural key.
    fs::write(&path, r#"{"terminalFallbackFontFamily":"  Songti SC  "}"#).unwrap();
    let migrated = AppSettings::load(&path).unwrap();
    assert_eq!(
        migrated.terminal_fallback_font_families,
        vec!["Songti SC".to_owned()]
    );
    migrated.save(&path).unwrap();
    let migrated_json: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        migrated_json["terminalFallbackFontFamilies"],
        serde_json::json!(["Songti SC"])
    );
    assert!(migrated_json.get("terminalFallbackFontFamily").is_none());

    // Explicit `[]` or `null` for the plural key takes precedence over a legacy singular value.
    for raw in [
        r#"{"terminalFallbackFontFamilies":[],"terminalFallbackFontFamily":"Songti SC"}"#,
        r#"{"terminalFallbackFontFamilies":null,"terminalFallbackFontFamily":"Songti SC"}"#,
        r#"{"terminalFallbackFontFamily":null}"#,
        r#"{"terminalFallbackFontFamily":""}"#,
        r#"{"terminalFallbackFontFamily":"   "}"#,
        r#"{"terminalFontFamily":"Menlo"}"#,
    ] {
        fs::write(&path, raw).unwrap();
        assert!(
            AppSettings::load(&path)
                .unwrap()
                .terminal_fallback_font_families
                .is_empty(),
            "{raw}"
        );
    }

    // Normalization trims, drops blanks, and deduplicates preserving first occurrence
    // BEFORE applying the 8-entry cap.
    fs::write(
        &path,
        serde_json::json!({
            "terminalFallbackFontFamilies": [
                "  ",
                " F1 ",
                "",
                "F2",
                "F1",
                "F3",
                "F4",
                "F2",
                "F5",
                "F6",
                "F7",
                "F8",
                "F9",
                "F10"
            ]
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        AppSettings::load(&path)
            .unwrap()
            .terminal_fallback_font_families,
        vec!["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8"]
    );
}

#[test]
fn terminal_fallback_helpers_and_disk_preservation_enforce_order_and_cap() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ui-settings.json");

    // Unavailable families and entries matching the primary stay preserved on disk.
    fs::write(
        &path,
        r#"{"terminalFontFamily":"SF Mono","terminalFallbackFontFamilies":["Runner Missing Fallback 1579","SF Mono","Songti SC"]}"#,
    )
    .unwrap();
    let loaded = AppSettings::load(&path).unwrap();
    assert_eq!(
        loaded.terminal_fallback_font_families,
        vec!["Runner Missing Fallback 1579", "SF Mono", "Songti SC"]
    );
    loaded.save(&path).unwrap();
    assert_eq!(
        AppSettings::load(&path)
            .unwrap()
            .terminal_fallback_font_families,
        vec!["Runner Missing Fallback 1579", "SF Mono", "Songti SC"]
    );

    // Add, dedup, cap at 8, move, and remove helpers.
    let mut settings = AppSettings::default();
    assert!(!settings.add_terminal_fallback_font("   "));
    for i in 1..=TERMINAL_FALLBACK_FONTS_MAX {
        assert!(settings.add_terminal_fallback_font(&format!(" Font {i} ")));
    }
    assert!(!settings.add_terminal_fallback_font("Font 3"));
    assert!(!settings.add_terminal_fallback_font("Font 9"));
    assert_eq!(
        settings.terminal_fallback_font_families.len(),
        TERMINAL_FALLBACK_FONTS_MAX
    );
    assert!(!settings.move_terminal_fallback_font("Font 1", 0));
    assert!(!settings.move_terminal_fallback_font("Missing", 2));
    assert!(settings.move_terminal_fallback_font("Font 8", 0));
    assert_eq!(settings.terminal_fallback_font_families[0], "Font 8");
    assert_eq!(settings.terminal_fallback_font_families[1], "Font 1");
    assert!(settings.move_terminal_fallback_font("Font 8", 99));
    assert_eq!(
        settings.terminal_fallback_font_families.last().unwrap(),
        "Font 8"
    );
    assert!(settings.remove_terminal_fallback_font("Font 4"));
    assert!(!settings.remove_terminal_fallback_font("Font 4"));
    assert_eq!(settings.terminal_fallback_font_families.len(), 7);
    assert!(settings.add_terminal_fallback_font("Font 9"));
    assert_eq!(
        settings.terminal_fallback_font_families.last().unwrap(),
        "Font 9"
    );
}

#[test]
fn terminal_fallback_excludes_reserved_dot_families_and_deduplicates_platform_fallbacks() {
    let family = TerminalFontFamily::new("SF Mono");
    let baseline = family.resolved_terminal_text_font(&[], true);
    for reserved in [".AppleSystemUIFont", ".PingFang SC", ".SF NS"] {
        assert!(!terminal_fallback_is_supported(reserved), "{reserved}");
        assert_eq!(
            family.resolved_terminal_text_font(&[reserved], true),
            baseline,
            "{reserved}"
        );
    }

    let platform = runner_app::platform_fonts::TERMINAL_FONT_FALLBACKS[0];
    let promoted = family.resolved_terminal_text_font(&["Songti SC", platform], true);
    let list = promoted.fallbacks.unwrap();
    let list = list.fallback_list();
    assert_eq!(list[0], "Songti SC");
    assert_eq!(list[1], platform);
    assert!(!list
        .iter()
        .any(|name| name == crate::terminal::fonts::BUNDLED_FONT));
    assert_eq!(
        list.iter().filter(|name| name.as_str() == platform).count(),
        1,
        "promoted platform fallback must not be duplicated: {list:?}"
    );

    // When the resolved primary is itself in TERMINAL_FONT_FALLBACKS (e.g.
    // Linux Noto Sans Mono), neither the text chain nor the icon chain may
    // reinsert the primary in the platform tail, while the icon chain keeps
    // BUNDLED_FONT first ahead of user fallbacks.
    let platform_primary = TerminalFontFamily::new(platform);
    let primary_text = platform_primary.resolved_terminal_text_font(&[platform, "Songti SC"], true);
    let primary_text_list = primary_text.fallbacks.unwrap();
    let primary_text_list = primary_text_list.fallback_list();
    assert_eq!(primary_text.family.as_ref(), platform);
    assert_eq!(primary_text_list[0], "Songti SC");
    assert!(
        !primary_text_list.iter().any(|name| name == platform),
        "text fallback chain must not reinsert resolved primary {platform}: {primary_text_list:?}"
    );
    assert!(!primary_text_list
        .iter()
        .any(|name| name == crate::terminal::fonts::BUNDLED_FONT));

    let primary_icon = platform_primary
        .resolved_terminal_icon_font(&[platform, "Songti SC"], true)
        .unwrap();
    let primary_icon_list = primary_icon.fallbacks.unwrap();
    let primary_icon_list = primary_icon_list.fallback_list();
    assert_eq!(primary_icon.family.as_ref(), platform);
    assert_eq!(primary_icon_list[0], crate::terminal::fonts::BUNDLED_FONT);
    assert_eq!(primary_icon_list[1], "Songti SC");
    assert!(
        !primary_icon_list.iter().any(|name| name == platform),
        "icon fallback chain must not reinsert resolved primary {platform}: {primary_icon_list:?}"
    );
}

#[test]
fn terminal_fallback_requires_loaded_installed_family_and_leaves_files_font_unchanged() {
    use crate::terminal::fonts::{FontFamilies, FontFamilyCache, BUNDLED_FONT};

    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        let mut settings = AppSettings {
            terminal_font_family: TerminalFontFamily::new("SF Mono"),
            terminal_fallback_font_families: vec![
                "Gone Fallback".to_owned(),
                "SF Mono".to_owned(),
                "Songti SC".to_owned(),
                "Kaiti SC".to_owned(),
            ],
            ..Default::default()
        };

        // Before the font cache loads, neither primary nor fallbacks name an
        // unverified family, and icon_font is None because primary resolves to BUNDLED_FONT.
        let preloaded = settings
            .terminal_font_family
            .terminal_text_font(&settings.terminal_fallback_font_families, cx);
        assert_eq!(preloaded.family.as_ref(), BUNDLED_FONT);
        assert!(!preloaded
            .fallbacks
            .unwrap()
            .fallback_list()
            .iter()
            .any(|name| name == "Songti SC" || name == "Kaiti SC" || name == "Gone Fallback"));
        assert_eq!(
            settings
                .terminal_font_family
                .terminal_icon_font(&settings.terminal_fallback_font_families, cx),
            None
        );

        FontFamilyCache::set_for_test(
            Some(FontFamilies {
                all: vec![
                    BUNDLED_FONT.to_owned(),
                    crate::terminal::fonts::BUNDLED_UI_FONT.to_owned(),
                    "SF Mono".to_owned(),
                    "Songti SC".to_owned(),
                    "Kaiti SC".to_owned(),
                    "PingFang SC".to_owned(),
                    ".AppleSystemUIFont".to_owned(),
                ],
                monospace: vec!["SF Mono".to_owned()],
            }),
            cx,
        );

        // Missing entry ("Gone Fallback") and primary-matching entry ("SF Mono")
        // are skipped without stopping later valid fallbacks ("Songti SC", "Kaiti SC");
        // text chain omits BUNDLED_FONT, icon chain puts BUNDLED_FONT first.
        let text = settings
            .terminal_font_family
            .terminal_text_font(&settings.terminal_fallback_font_families, cx);
        assert_eq!(text.family.as_ref(), "SF Mono");
        let text_fallbacks = text.fallbacks.unwrap();
        assert_eq!(text_fallbacks.fallback_list()[0], "Songti SC");
        assert_eq!(text_fallbacks.fallback_list()[1], "Kaiti SC");
        assert!(!text_fallbacks
            .fallback_list()
            .iter()
            .any(|name| name == BUNDLED_FONT || name == "Gone Fallback" || name == "SF Mono"));

        let icon = settings
            .terminal_font_family
            .terminal_icon_font(&settings.terminal_fallback_font_families, cx)
            .unwrap();
        assert_eq!(icon.family.as_ref(), "SF Mono");
        let icon_fallbacks = icon.fallbacks.unwrap();
        assert_eq!(icon_fallbacks.fallback_list()[0], BUNDLED_FONT);
        assert_eq!(icon_fallbacks.fallback_list()[1], "Songti SC");
        assert_eq!(icon_fallbacks.fallback_list()[2], "Kaiti SC");

        // Swapping fallback order changes the resolved text and icon chains.
        let swapped = vec!["Kaiti SC".to_owned(), "Songti SC".to_owned()];
        let swapped_text = settings
            .terminal_font_family
            .terminal_text_font(&swapped, cx);
        assert_eq!(
            swapped_text.fallbacks.unwrap().fallback_list()[..2],
            ["Kaiti SC", "Songti SC"]
        );

        // Files font stays confined to the primary code font chain (unchanged).
        let files_font = settings.files_font(cx);
        assert_eq!(files_font.family.as_ref(), "SF Mono");
        let files_fallbacks = files_font.fallbacks.unwrap();
        assert_eq!(files_fallbacks.fallback_list()[0], BUNDLED_FONT);
        assert!(!files_fallbacks
            .fallback_list()
            .iter()
            .any(|name| name == "Songti SC" || name == "Kaiti SC"));

        // Reserved `.` families, missing families, PingFang (macOS), and bundled
        // Inter (macOS/Windows) are skipped.
        let baseline = settings.terminal_font_family.terminal_text_font(&[], cx);
        assert_eq!(
            settings
                .terminal_font_family
                .terminal_text_font(&["Gone Fallback".to_owned()], cx),
            baseline
        );
        assert_eq!(
            settings
                .terminal_font_family
                .terminal_text_font(&[".AppleSystemUIFont".to_owned()], cx),
            baseline
        );
        let pingfang = settings
            .terminal_font_family
            .terminal_text_font(&["PingFang SC".to_owned()], cx);
        assert_eq!(
            pingfang
                .fallbacks
                .unwrap()
                .fallback_list()
                .first()
                .map(String::as_str)
                == Some("PingFang SC"),
            !cfg!(target_os = "macos")
        );
        let inter = settings
            .terminal_font_family
            .terminal_text_font(&[crate::terminal::fonts::BUNDLED_UI_FONT.to_owned()], cx);
        assert_eq!(
            inter
                .fallbacks
                .unwrap()
                .fallback_list()
                .first()
                .map(String::as_str)
                == Some(crate::terminal::fonts::BUNDLED_UI_FONT),
            !cfg!(any(target_os = "macos", windows))
        );

        // Missing primary falls back to BUNDLED_FONT while keeping installed fallbacks
        // in order; icon_font returns None because the resolved primary is already BUNDLED_FONT.
        settings.terminal_font_family = TerminalFontFamily::new("Gone Mono");
        let missing_primary = settings
            .terminal_font_family
            .terminal_text_font(&["Songti SC".to_owned(), "Kaiti SC".to_owned()], cx);
        assert_eq!(missing_primary.family.as_ref(), BUNDLED_FONT);
        assert_eq!(
            missing_primary.fallbacks.unwrap().fallback_list()[..2],
            ["Songti SC", "Kaiti SC"]
        );
        assert_eq!(
            settings
                .terminal_font_family
                .terminal_icon_font(&["Songti SC".to_owned(), "Kaiti SC".to_owned()], cx),
            None
        );
    });
}

#[test]
fn agent_enablement_preserves_shipped_defaults_and_explicit_overrides() {
    let default_enabled = runner_core::protocol::runtime_metadata::runtime_default_enabled;
    let mut settings = AppSettings::default();
    assert_eq!(
        Runtime::ALL
            .into_iter()
            .filter(|runtime| settings.is_agent_enabled(*runtime, default_enabled(*runtime)))
            .collect::<Vec<_>>(),
        [
            Runtime::Codex,
            Runtime::ClaudeCode,
            Runtime::Antigravity,
            Runtime::Pi,
            Runtime::Copilot,
            Runtime::Cursor,
            Runtime::Grok,
            Runtime::OpenCode,
            Runtime::Omp,
        ]
    );
    settings.disabled_agents.extend([
        "codex".into(),
        "copilot".into(),
        "cursor".into(),
        "grok".into(),
        "opencode".into(),
    ]);
    settings.enabled_agents.insert("trae".into());
    let settings: AppSettings =
        serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
    for runtime in [
        Runtime::Codex,
        Runtime::Copilot,
        Runtime::Cursor,
        Runtime::Grok,
        Runtime::OpenCode,
    ] {
        assert!(!settings.is_agent_enabled(runtime, default_enabled(runtime)));
    }
    assert!(settings.is_agent_enabled(Runtime::Trae, default_enabled(Runtime::Trae)));
}

#[test]
fn cursor_and_grok_model_discovery_follow_defaults_and_explicit_disablement() {
    for runtime in [Runtime::Cursor, Runtime::Grok, Runtime::OpenCode] {
        let mut settings = AppSettings::default();
        assert!(settings.model_runtimes().contains(&runtime));
        settings.disabled_agents.insert(runtime.key().into());
        assert!(!settings.model_runtimes().contains(&runtime));
    }
}

#[test]
fn enabled_runtimes_and_usage_sidebar_runtimes_follow_settings() {
    let mut settings = AppSettings::default();
    assert!(settings.enabled_runtimes().contains(&Runtime::Copilot));
    assert!(!settings.enabled_runtimes().contains(&Runtime::Trae));
    assert!(!settings.enabled_runtimes().contains(&Runtime::Shell));
    assert!(!settings.model_runtimes().contains(&Runtime::Copilot));
    assert!(!settings.model_runtimes().contains(&Runtime::Trae));

    settings
        .disabled_agents
        .insert(Runtime::Copilot.key().into());
    settings.enabled_agents.insert(Runtime::Trae.key().into());
    assert!(!settings.enabled_runtimes().contains(&Runtime::Copilot));
    assert!(settings.enabled_runtimes().contains(&Runtime::Trae));
    assert!(!settings.model_runtimes().contains(&Runtime::Trae));

    assert_eq!(
        settings.usage.sidebar_runtimes(),
        vec![Runtime::Codex, Runtime::ClaudeCode, Runtime::Antigravity]
    );
    settings.usage.codex = false;
    assert_eq!(
        settings.usage.sidebar_runtimes(),
        vec![Runtime::ClaudeCode, Runtime::Antigravity]
    );
    settings.usage.sidebar = false;
    assert!(settings.usage.sidebar_runtimes().is_empty());
}

#[test]
fn app_font_is_inter_with_the_platform_fallback_chain() {
    let inter = app_font(&AppSettings::default());
    assert_eq!(inter.family.as_ref(), "Inter");
    #[cfg(windows)]
    assert_eq!(
        inter.fallbacks.unwrap().fallback_list(),
        ["Segoe UI", "Microsoft YaHei"]
    );
    #[cfg(target_os = "linux")]
    assert_eq!(
        inter.fallbacks.clone().unwrap().fallback_list(),
        runner_app::platform_fonts::APP_FONT_FALLBACKS
    );
    #[cfg(target_os = "macos")]
    assert_eq!(
        inter.fallbacks.unwrap().fallback_list(),
        [
            "Inter Variable",
            "Segoe UI",
            "Microsoft YaHei",
            "sans-serif"
        ]
    );
}

#[test]
#[cfg(target_os = "macos")]
fn app_font_smoothing_is_part_of_the_font_identity() {
    let enabled = app_font(&AppSettings {
        ui_font_smoothing: true,
        ..AppSettings::default()
    });
    let disabled = app_font(&AppSettings {
        ui_font_smoothing: false,
        ..AppSettings::default()
    });
    assert_ne!(
        enabled.features.tag_value_list(),
        disabled.features.tag_value_list()
    );
    assert_eq!(enabled.features.tag_value_list()[0].0, "zzzz");
    assert_eq!(enabled.features.tag_value_list()[0].1, 1);
    assert_eq!(disabled.features.tag_value_list()[0].1, 0);
}

#[test]
#[cfg(target_os = "macos")]
fn app_font_smoothing_persists_and_defaults_to_enabled() {
    let defaults = AppSettings::default();
    assert!(defaults.ui_font_smoothing);

    let settings = AppSettings {
        ui_font_smoothing: false,
        ..defaults
    };
    let json = serde_json::to_string(&settings).unwrap();
    let loaded: AppSettings = serde_json::from_str(&json).unwrap();
    assert!(!loaded.ui_font_smoothing);
}

#[test]
#[cfg(target_os = "macos")]
fn app_font_smoothing_survives_core_text_fallback_runs() {
    use gpui::{font, px, FontFeatures, FontRun, PlatformTextSystem};
    use gpui_platform_apple::AppleTextSystem;

    let fonts = AppleTextSystem::new();
    let text = "A中";
    let layout = |font: &gpui::Font| {
        let font_id = fonts.font_id(font).unwrap();
        let line = fonts.layout_line(
            text,
            px(16.),
            &[FontRun {
                len: text.len(),
                font_id,
            }],
        );
        (font_id, line)
    };
    let fallback_id = |layout: &gpui::LineLayout, source: gpui::FontId| {
        layout
            .runs
            .iter()
            .map(|run| run.font_id)
            .find(|font_id| *font_id != source)
            .expect("expected a fallback run for 中")
    };

    let mut smoothing_off = font("Helvetica");
    smoothing_off.features = FontFeatures(std::sync::Arc::new(vec![("zzzz".into(), 0)]));
    let (off_id, off_layout) = layout(&smoothing_off);
    assert!(off_layout.runs.len() > 1);
    let off_fallback = fallback_id(&off_layout, off_id);

    let mut smoothing_on = font("Helvetica");
    smoothing_on.features = FontFeatures(std::sync::Arc::new(vec![("zzzz".into(), 1)]));
    let (on_id, on_layout) = layout(&smoothing_on);
    let on_fallback = fallback_id(&on_layout, on_id);
    assert_ne!(on_fallback, off_fallback);

    let (repeat_id, repeat_layout) = layout(&smoothing_off);
    assert_eq!(fallback_id(&repeat_layout, repeat_id), off_fallback);
}

#[test]
fn legacy_app_font_choices_still_load() {
    for legacy in ["Inter", "Geist", "Roboto", "System UI"] {
        let json = format!(r#"{{"appFontFamily":"{legacy}","appZoom":1.25}}"#);
        let settings: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(settings.app_zoom, 1.25, "{legacy}");
    }
    let value = serde_json::to_value(AppSettings::default()).unwrap();
    assert!(value.get("appFontFamily").is_none());
}

#[test]
fn settings_without_initialized_mcp_clients_decode_to_empty() {
    let settings: AppSettings = serde_json::from_str(r#"{"appZoom":1.25}"#).unwrap();
    assert!(settings.initialized_mcp_clients.is_empty());
    let settings: AppSettings =
        serde_json::from_str(r#"{"initializedMcpClients":["codex"]}"#).unwrap();
    assert_eq!(
        settings.initialized_mcp_clients,
        ["codex".to_owned()].into_iter().collect()
    );
    assert!(!settings.mcp_registrations_removed);
}

#[test]
fn settings_without_initialized_skill_roots_decode_to_empty() {
    let settings: AppSettings = serde_json::from_str(r#"{"appZoom":1.25}"#).unwrap();
    assert!(settings.initialized_skill_roots.is_empty());
    let settings: AppSettings =
        serde_json::from_str(r#"{"initializedSkillRoots":[".agents/skills"]}"#).unwrap();
    assert_eq!(
        settings.initialized_skill_roots,
        [".agents/skills".to_owned()].into_iter().collect()
    );
    assert!(settings.runner_skill_enabled);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn automatic_downloads_default_on_and_persist_independently_of_checks() {
    let mut settings: AppSettings =
        serde_json::from_str(r#"{"automaticallyCheckForUpdates":false}"#).unwrap();
    assert!(settings.automatically_download_updates);
    settings.automatically_download_updates = false;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    settings.save(&path).unwrap();
    let loaded = AppSettings::load(&path).unwrap();
    assert!(!loaded.automatically_download_updates);
    assert!(!loaded.automatically_check_for_updates);
}

#[test]
fn palette_recents_default_empty_normalize_and_round_trip() {
    let old: AppSettings = serde_json::from_str(r#"{"appZoom":1.0}"#).unwrap();
    assert!(old.palette_recent_commands.is_empty());
    assert!(old.palette_recent_places.is_empty());
    assert!(old.palette_recent_remote_places.is_empty());

    let mut commands = Vec::new();
    for index in 0..25 {
        assert!(record_palette_recent(
            &mut commands,
            &format!("cmd-{index}")
        ));
    }
    assert_eq!(commands.len(), PALETTE_RECENTS_LIMIT);
    assert_eq!(commands[0], "cmd-24");
    assert!(!record_palette_recent(&mut commands, "cmd-24"));
    assert!(record_palette_recent(&mut commands, "cmd-10"));
    assert_eq!(commands[0], "cmd-10");
    assert_eq!(
        commands
            .iter()
            .filter(|key| key.as_str() == "cmd-10")
            .count(),
        1
    );

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ui-settings.json");
    let raw = serde_json::json!({
        "paletteRecentCommands": [" ", "zoom-in", "zoom-in", "switch-theme"],
        "paletteRecentPlaces": ["chat:1", "", "chat:1", "mission:2"],
        "paletteRecentRemotePlaces": {
            "  ": ["chat:ignored"],
            "host-a": ["chat:1", "", "chat:1", "mission:2"],
            "host-empty": ["  "]
        }
    });
    fs::write(&path, raw.to_string()).unwrap();
    let loaded = AppSettings::load(&path).unwrap();
    assert_eq!(loaded.palette_recent_commands, ["zoom-in", "switch-theme"]);
    assert_eq!(loaded.palette_recent_places, ["chat:1", "mission:2"]);
    assert_eq!(
        loaded.palette_recent_places_for(Some("host-a")),
        ["chat:1", "mission:2"]
    );
    assert!(loaded.palette_recent_places_for(Some("host-b")).is_empty());
    assert_eq!(loaded.palette_recent_remote_places.len(), 1);

    loaded.save(&path).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        saved["paletteRecentCommands"],
        serde_json::json!(["zoom-in", "switch-theme"])
    );
    assert_eq!(
        saved["paletteRecentPlaces"],
        serde_json::json!(["chat:1", "mission:2"])
    );
    assert_eq!(
        saved["paletteRecentRemotePlaces"],
        serde_json::json!({"host-a": ["chat:1", "mission:2"]})
    );
}

#[test]
fn all_hosts_settings_availability_host_scope_persistence_and_guardrails() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ui-settings.json");

    // 1. Default settings hide AllHosts when 0 paired computers exist and reveal it when paired.
    let defaults = AppSettings::default();
    assert_eq!(
        defaults
            .sidebar
            .available_views(false)
            .map(|v| v.preset)
            .collect::<Vec<_>>(),
        vec![PresetKind::Projects, PresetKind::Active]
    );
    assert_eq!(
        defaults
            .sidebar
            .available_views(true)
            .map(|v| v.preset)
            .collect::<Vec<_>>(),
        vec![
            PresetKind::Projects,
            PresetKind::Active,
            PresetKind::AllHosts
        ]
    );
    let all_hosts = defaults.sidebar.view(PresetKind::AllHosts);
    assert!(all_hosts.enabled);
    assert!(!all_hosts.pinned_section);
    assert!(!all_hosts.roles_section);
    assert!(!PresetKind::AllHosts.supports_roles_section());
    assert!(!all_hosts.shows_roles_section());
    assert_eq!(all_hosts.statuses, StatusFlags::active());
    assert_eq!(all_hosts.hosts, HostScope::AllConnected);

    // 2. Selection, cycling, and fallback when the last paired computer is forgotten.
    let mut sidebar = defaults.sidebar.clone();
    assert!(!sidebar.select_for(SidebarSelection::View(PresetKind::AllHosts), false));
    assert!(sidebar.select_for(SidebarSelection::View(PresetKind::Active), true));
    assert!(sidebar.select_for(SidebarSelection::View(PresetKind::AllHosts), true));
    assert_eq!(
        sidebar.current,
        SidebarSelection::View(PresetKind::AllHosts)
    );
    assert_eq!(sidebar.last_view, PresetKind::AllHosts);
    assert_eq!(sidebar.last_single_host_view, Some(PresetKind::Active));

    // Cycling from Crews returns to AllHosts when paired.
    assert!(sidebar.select_for(SidebarSelection::Crews, true));
    assert!(sidebar.cycle_session_view_for(true));
    assert_eq!(
        sidebar.current,
        SidebarSelection::View(PresetKind::AllHosts)
    );

    // Cycling without paired computers skips AllHosts.
    let mut no_paired = defaults.sidebar.clone();
    assert!(no_paired.cycle_session_view_for(false));
    assert_eq!(
        no_paired.current,
        SidebarSelection::View(PresetKind::Active)
    );
    assert!(no_paired.cycle_session_view_for(false));
    assert_eq!(
        no_paired.current,
        SidebarSelection::View(PresetKind::Projects)
    );

    // Forgetting the last paired computer falls back cleanly to last_single_host_view (Active).
    assert!(sidebar.reconcile_availability(false));
    assert_eq!(sidebar.current, SidebarSelection::View(PresetKind::Active));
    assert_eq!(sidebar.last_view, PresetKind::Active);

    // If only AllHosts was enabled and the last computer is forgotten, a single-host view re-enables.
    let mut only_all_hosts = defaults.sidebar.clone();
    assert!(only_all_hosts.set_enabled_for(PresetKind::Projects, false, true));
    assert!(only_all_hosts.set_enabled_for(PresetKind::Active, false, true));
    assert!(!only_all_hosts.set_enabled_for(PresetKind::AllHosts, false, true));
    assert_eq!(
        only_all_hosts.current,
        SidebarSelection::View(PresetKind::AllHosts)
    );
    assert!(only_all_hosts.reconcile_availability(false));
    assert_eq!(
        only_all_hosts.current,
        SidebarSelection::View(PresetKind::Projects)
    );
    assert!(only_all_hosts.is_preset_enabled_for(PresetKind::Projects, false));

    // 3. HostScope::AllConnected vs Specific helpers, Reset defaults, and JSON normalization.
    let mut scope = HostScope::AllConnected;
    assert!(scope.includes("win-pc"));
    scope.exclude_host("win-pc", &["win-pc".into(), "mac-studio".into()]);
    assert_eq!(scope, HostScope::Specific(vec!["mac-studio".into()]));
    assert!(!scope.includes("win-pc"));
    assert!(scope.includes("mac-studio"));
    scope.toggle_host("win-pc", &["win-pc".into(), "mac-studio".into()]);
    assert_eq!(
        scope,
        HostScope::Specific(vec!["mac-studio".into(), "win-pc".into()])
    );
    assert!(scope.includes("win-pc"));
    assert!(scope.includes("mac-studio"));

    std::fs::write(
        &path,
        serde_json::json!({
            "sidebar": {
                "current": {"view": "all-hosts"},
                "lastView": "all-hosts",
                "lastSingleHostView": "active",
                "views": [
                    {
                        "preset": "all-hosts",
                        "enabled": true,
                        "pinnedSection": true,
                        "rolesSection": true,
                        "statuses": {"running": true, "attention": false, "stopped": true},
                        "hosts": {"specific": [" 42 ", "", "42", "mac-studio"]}
                    },
                    {
                        "preset": "projects",
                        "enabled": true,
                        "pinnedSection": true,
                        "statuses": {"running": true, "attention": true, "stopped": true},
                        "hosts": null
                    },
                    {
                        "preset": "active",
                        "enabled": true,
                        "pinnedSection": true,
                        "rolesSection": true,
                        "statuses": {"running": true, "attention": true, "stopped": false},
                        "hosts": "unrecognized_variant"
                    }
                ]
            },
            "sidebarCollapsedHosts": [" ", "42", "42", "mac-studio"]
        })
        .to_string(),
    )
    .unwrap();
    let mut loaded = AppSettings::load(&path).unwrap();
    assert_eq!(
        loaded.sidebar.current,
        SidebarSelection::View(PresetKind::AllHosts)
    );
    let loaded_all = loaded.sidebar.view(PresetKind::AllHosts);
    assert!(loaded_all.pinned_section);
    assert!(!loaded_all.roles_section);
    assert!(!loaded_all.shows_roles_section());
    assert_eq!(
        loaded_all.hosts,
        HostScope::Specific(vec!["42".into(), "mac-studio".into()])
    );
    assert_eq!(
        loaded.sidebar.view(PresetKind::Projects).hosts,
        HostScope::AllConnected
    );
    assert_eq!(
        loaded.sidebar.view(PresetKind::Active).hosts,
        HostScope::AllConnected
    );
    assert_eq!(
        loaded.sidebar_collapsed_hosts,
        ["42".to_owned(), "mac-studio".to_owned()]
            .into_iter()
            .collect()
    );

    // migrate_remote_computers updates HostScope::Specific and sidebar_collapsed_hosts.
    let migrated_computer = runner_core::remote::Computer {
        id: "fp-win-pc".into(),
        relay_host_id: Some("42".into()),
        ..Default::default()
    };
    assert!(loaded.migrate_remote_computers(&[migrated_computer]));
    assert_eq!(
        loaded.sidebar.view(PresetKind::AllHosts).hosts,
        HostScope::Specific(vec!["fp-win-pc".into(), "mac-studio".into()])
    );
    assert!(loaded.sidebar_collapsed_hosts.contains("fp-win-pc"));
    assert!(!loaded.sidebar_collapsed_hosts.contains("42"));

    // Reset defaults restores AllConnected, pinned_section=false, Running+Attention, preserving enabled.
    loaded
        .sidebar
        .view_mut(PresetKind::AllHosts)
        .unwrap()
        .enabled = false;
    assert!(loaded.sidebar.reset_view_defaults(PresetKind::AllHosts));
    let reset = loaded.sidebar.view(PresetKind::AllHosts);
    assert!(!reset.enabled);
    assert!(!reset.pinned_section);
    assert!(!reset.roles_section);
    assert_eq!(reset.hosts, HostScope::AllConnected);
    assert_eq!(reset.statuses, StatusFlags::active());

    // RemoteSidebarSettings::apply_to clamps AllHosts back to a single-host preset.
    let mut remote_target = AppSettings::default();
    let remote_saved = RemoteSidebarSettings {
        current: SidebarSelection::View(PresetKind::AllHosts),
        last_view: PresetKind::AllHosts,
        ..Default::default()
    };
    remote_saved.apply_to(&mut remote_target);
    assert_eq!(
        remote_target.sidebar.current,
        SidebarSelection::View(PresetKind::Projects)
    );
    assert_eq!(remote_target.sidebar.last_view, PresetKind::Projects);
}

#[test]
fn seen_tips_default_omitted_round_trips_and_normalizes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ui-settings.json");

    // Empty seen_tips is omitted from JSON and defaults cleanly when missing.
    let default_settings = AppSettings::default();
    assert!(!default_settings.is_tip_seen("split-files"));
    let default_json = serde_json::to_value(&default_settings).unwrap();
    assert!(default_json.get("seenTips").is_none());

    // Malformed / whitespace / duplicate entries normalize cleanly.
    fs::write(
        &path,
        r#"{"seenTips":["  split-files ","","   ","split-files"]}"#,
    )
    .unwrap();
    let mut loaded = AppSettings::load(&path).unwrap();
    assert!(loaded.is_tip_seen("split-files"));
    assert_eq!(loaded.seen_tips.len(), 1);
    assert!(!loaded.mark_tip_seen("split-files"));
    assert!(!loaded.mark_tip_seen("   "));
    assert!(loaded.mark_tip_seen("future-tip"));

    loaded.save(&path).unwrap();
    let saved_json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        saved_json["seenTips"],
        serde_json::json!(["future-tip", "split-files"])
    );
    let reloaded = AppSettings::load(&path).unwrap();
    assert!(reloaded.is_tip_seen("split-files"));
    assert!(reloaded.is_tip_seen("future-tip"));
}
