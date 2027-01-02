use super::*;

#[test]
#[cfg(target_os = "macos")]
fn shortcut_rows_keep_registry_order_with_one_tab_row_and_display_only_system_keys() {
    let overrides = keymap::KeymapOverrides::new();
    let rows = shortcut_rows("", &overrides);
    let titles = rows.iter().map(|row| row.title()).collect::<Vec<_>>();
    assert_eq!(titles.len(), 41);
    assert_eq!(titles[0], "New window");
    assert_eq!(
        titles[38..],
        ["Copy selection", "Paste", "Toggle fullscreen"]
    );
    let after = |title: &str| titles[titles.iter().position(|t| *t == title).unwrap() + 1];
    assert_eq!(after("Command palette"), "Commands");
    assert_eq!(after("Reset zoom"), "Go to tab 1–9");
    assert_eq!(after("Go to tab 1–9"), "Pin tab");
    assert_eq!(after("Toggle mission terminal drawer"), "Find in terminal");
    assert_eq!(after("Split pane down"), "Maximize pane");
    assert_eq!(after("Maximize pane"), "Close tab");
    assert_eq!(
        rows.iter()
            .filter(|row| row.fixed())
            .map(|row| row.title())
            .collect::<Vec<_>>(),
        [
            "New window",
            "Go to tab 1–9",
            "Close tab",
            "Close window",
            "Copy selection",
            "Paste",
            "Toggle fullscreen"
        ]
    );
    assert_eq!(ShortcutRow::TabSelection.binding_label(&overrides), "⌘1–⌘9");
    assert_eq!(
        rows[38..]
            .iter()
            .map(|row| row.binding_label(&overrides))
            .collect::<Vec<_>>(),
        ["⌘C", "⌘V", "⌃⌘F"]
    );
}

#[test]
fn shortcut_sections_follow_the_guide_and_hide_sections_without_a_match() {
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let overrides = keymap::KeymapOverrides::new();
        let sections = shortcut_sections("", &overrides, false);
        assert_eq!(
            sections
                .iter()
                .map(|(section, _)| section.title())
                .collect::<Vec<_>>(),
            [
                "Navigation and creation",
                "Panes and sessions",
                "Files",
                "Missions",
                "Terminal",
                "Remote access",
                "Zoom and window",
            ]
        );
        let ids = sections
            .iter()
            .map(|(_, rows)| rows.iter().map(|row| row.id()).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [
                &[
                    "new-window",
                    "new-chat",
                    "new-terminal",
                    "new-mission",
                    "command-palette",
                    "commands",
                    "toggle-session-info",
                    "toggle-sidebar",
                    "switch-sidebar-view",
                    "open-settings",
                    "page-previous",
                    "page-next",
                    TAB_SHORTCUT_ID,
                    "pin-tab",
                ][..],
                &[
                    "pane-previous",
                    "pane-next",
                    "split-pane-right",
                    "split-pane-down",
                    "toggle-maximize-pane",
                    "close-pane",
                    "stop-session",
                    "resume-session",
                ],
                &["show-files", "show-changes", "search-files"],
                &[
                    "toggle-right-sidebar",
                    "show-sessions",
                    "toggle-terminal-drawer",
                    "mission-tab-previous",
                    "mission-tab-next",
                ],
                &["find-in-terminal", "copy", "system-paste"],
                &[
                    "switch-computer",
                    "return-to-this-computer",
                    "reconnect-computer",
                ],
                &[
                    "zoom-in",
                    "zoom-out",
                    "zoom-reset",
                    "system-close-window",
                    "system-toggle-fullscreen",
                ],
            ]
        );
        let toggle_desc = keymap::entry("toggle-right-sidebar").unwrap().description();
        assert!(
            toggle_desc.contains("missions")
                && toggle_desc.contains("archived chats")
                && !toggle_desc.contains("Files pane"),
            "unexpected EN toggle-right-sidebar description: {toggle_desc}"
        );
        let archived_match = shortcut_sections("archived", &overrides, false);
        assert_eq!(archived_match.len(), 1);
        assert_eq!(archived_match[0].0, ShortcutSection::Missions);
        assert_eq!(archived_match[0].1[0].id(), "toggle-right-sidebar");
        let files_pane_match = shortcut_sections("files pane", &overrides, false);
        assert_eq!(files_pane_match.len(), 1);
        assert_eq!(files_pane_match[0].0, ShortcutSection::Files);
        assert_eq!(
            files_pane_match[0]
                .1
                .iter()
                .map(|row| row.id())
                .collect::<Vec<_>>(),
            ["show-files", "show-changes", "search-files"]
        );
        assert_eq!(
            ids.iter().map(Vec::len).sum::<usize>(),
            shortcut_rows("", &overrides).len()
        );
        for unassigned_id in ["return-to-this-computer", "reconnect-computer"] {
            let row = ShortcutRow::Entry(keymap::entry(unassigned_id).unwrap());
            assert_eq!(row.binding_label(&overrides), "Unassigned");
            assert!(!row.overridden(&overrides));
        }

        let zoom = shortcut_sections("zoom", &overrides, false);
        assert_eq!(zoom.len(), 1);
        assert_eq!(zoom[0].0, ShortcutSection::ZoomAndWindow);
        assert_eq!(zoom[0].1.len(), 3);
        let paste = shortcut_sections("paste", &overrides, false);
        assert_eq!(paste.len(), 1);
        assert_eq!(paste[0].0, ShortcutSection::Terminal);
        assert_eq!(paste[0].1.len(), 1);
        assert_eq!(paste[0].1[0].id(), "system-paste");
        for row in sections.iter().flat_map(|(_, rows)| rows) {
            if let ShortcutRow::DisplayOnly(entry) = row {
                assert!(row.fixed());
                assert!(row.entry_ids().is_empty());
                assert!(!row.overridden(&overrides));
                assert!(!row.freed_for_terminal(&overrides));
                assert_eq!(
                    row.binding_label(&overrides),
                    keymap::format_combo(entry.default.as_ref().unwrap())
                );
                assert!(keymap::entry(entry.id).is_none());
            }
        }

        assert!(ctrl_keys_setting_matches(""));
        assert!(ctrl_keys_setting_matches("ctrl keys"));
        assert!(!ctrl_keys_setting_matches("zoom"));
        let setting = shortcut_sections("ctrl keys", &overrides, true);
        assert_eq!(setting.len(), 1);
        assert_eq!(setting[0].0, ShortcutSection::Terminal);
        assert!(setting[0].1.is_empty());
        assert!(shortcut_sections("ctrl keys", &overrides, false).is_empty());
    });

    crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        let overrides = keymap::KeymapOverrides::new();
        let sections = shortcut_sections("", &overrides, false);
        assert_eq!(
            sections
                .iter()
                .map(|(section, _)| section.title())
                .collect::<Vec<_>>(),
            [
                "导航与新建",
                "窗格与会话",
                "文件",
                "任务",
                "终端",
                "远程访问",
                "缩放与窗口",
            ]
        );
        let toggle_desc = keymap::entry("toggle-right-sidebar").unwrap().description();
        assert!(
            toggle_desc.contains("任务")
                && toggle_desc.contains("已归档")
                && !toggle_desc.contains("文件窗格")
                && !toggle_desc.contains("文件面板"),
            "unexpected zh-Hans toggle-right-sidebar description: {toggle_desc}"
        );
        for id in ["show-files", "show-changes", "search-files"] {
            let desc = keymap::entry(id).unwrap().description();
            assert!(
                desc.contains("文件窗格") && !desc.contains("文件面板"),
                "{id} must use 文件窗格 in zh-Hans: {desc}"
            );
        }
        let zh_files = shortcut_sections("文件窗格", &overrides, false);
        assert_eq!(zh_files.len(), 1);
        assert_eq!(zh_files[0].0, ShortcutSection::Files);
        assert_eq!(
            zh_files[0].1.iter().map(|row| row.id()).collect::<Vec<_>>(),
            ["show-files", "show-changes", "search-files"]
        );
        let zh_archived = shortcut_sections("已归档", &overrides, false);
        assert_eq!(zh_archived.len(), 1);
        assert_eq!(zh_archived[0].0, ShortcutSection::Missions);
        assert_eq!(zh_archived[0].1[0].id(), "toggle-right-sidebar");
    });
}

#[test]
fn switch_sidebar_view_settings_row_is_editable_and_tracks_its_effective_key() {
    for locale in [
        crate::i18n::Locale::English,
        crate::i18n::Locale::SimplifiedChinese,
    ] {
        crate::i18n::testing::with_locale(locale, || {
            let mut overrides = keymap::KeymapOverrides::new();
            let entry = keymap::entry("switch-sidebar-view").unwrap();
            let rows = shortcut_rows(entry.title(), &overrides);
            assert_eq!(rows, [ShortcutRow::Entry(entry)]);
            let row = rows[0];
            assert!(!row.fixed());
            assert_eq!(ShortcutSection::of(row), ShortcutSection::Navigation);
            assert_eq!(
                row.binding_label(&overrides),
                keymap::format_combo(entry.default.as_ref().unwrap())
            );
            let mut combo = entry.default.clone().unwrap();
            combo.meta = false;
            combo.ctrl = true;
            overrides.insert(entry.id.into(), Some(combo.clone()));
            assert!(row.freed_for_terminal(&overrides));
            combo.shift = true;
            overrides.insert(entry.id.into(), Some(combo));
            assert!(!row.freed_for_terminal(&overrides));
            overrides.insert(entry.id.into(), None);
            assert!(!row.freed_for_terminal(&overrides));
            assert_eq!(
                row.binding_label(&overrides),
                crate::i18n::text("ui.unassigned")
            );
        });
    }
}

#[test]
fn outside_terminals_tags_follow_the_effective_binding() {
    let bare = keymap::KeyCombo {
        meta: false,
        ctrl: true,
        alt: false,
        shift: false,
        code: "KeyJ".into(),
        label: None,
        shift_optional: false,
    };
    let entry_row = |id| ShortcutRow::Entry(keymap::entry(id).unwrap());
    let overrides = keymap::KeymapOverrides::from([
        ("new-terminal".to_owned(), Some(bare.clone())),
        ("zoom-reset".to_owned(), Some(bare.clone())),
    ]);
    assert!(entry_row("new-terminal").freed_for_terminal(&overrides));
    assert!(!entry_row("zoom-reset").freed_for_terminal(&overrides));
    assert!(!entry_row("new-mission").freed_for_terminal(&overrides));
    let freed = cfg!(any(windows, target_os = "linux"));
    for id in [
        "new-chat",
        "toggle-sidebar",
        "switch-sidebar-view",
        "toggle-right-sidebar",
        "open-settings",
        "pane-next",
    ] {
        assert_eq!(entry_row(id).freed_for_terminal(&overrides), freed, "{id}");
    }
    assert_eq!(
        ShortcutRow::TabSelection.freed_for_terminal(&overrides),
        freed
    );
    let mut unbound = overrides.clone();
    for id in ShortcutRow::TabSelection.entry_ids() {
        unbound.insert(id.into(), None);
    }
    assert!(!ShortcutRow::TabSelection.freed_for_terminal(&unbound));
    for id in [
        "command-palette",
        "commands",
        "split-pane-right",
        "split-pane-down",
        "zoom-out",
    ] {
        assert!(!entry_row(id).freed_for_terminal(&overrides), "{id}");
    }
}

#[test]
fn conflicting_saved_overrides_hide_yielded_palette_defaults_in_settings_and_sidebar() {
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let entry_row = |id| ShortcutRow::Entry(keymap::entry(id).unwrap());
        let search_default = keymap::entry("command-palette")
            .unwrap()
            .default
            .clone()
            .unwrap();
        let commands_default = keymap::entry("commands").unwrap().default.clone().unwrap();
        let search_label = keymap::format_combo(&search_default);
        let commands_label = keymap::format_combo(&commands_default);

        // Saved override on New tab collides with Command palette's default.
        let overrides =
            keymap::KeymapOverrides::from([("new-chat".to_owned(), Some(search_default))]);
        assert_eq!(
            entry_row("new-chat").binding_label(&overrides),
            search_label
        );
        assert_eq!(
            entry_row("command-palette").binding_label(&overrides),
            "Unassigned"
        );
        assert_eq!(
            entry_row("commands").binding_label(&overrides),
            commands_label
        );
        assert!(entry_row("new-chat").matches(&search_label.to_lowercase(), &overrides));
        assert!(!entry_row("command-palette").matches(&search_label.to_lowercase(), &overrides));
        assert_eq!(
            crate::surfaces::app_shell::sidebar_search_tooltip(&overrides),
            "Command palette"
        );

        // Saved override moves Command palette and gives Commands' default to New tab.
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
        let overrides = keymap::KeymapOverrides::from([
            ("command-palette".to_owned(), Some(custom_search)),
            ("new-chat".to_owned(), Some(commands_default.clone())),
        ]);
        assert_eq!(
            entry_row("new-chat").binding_label(&overrides),
            commands_label
        );
        assert_eq!(
            entry_row("command-palette").binding_label(&overrides),
            custom_label
        );
        assert_eq!(
            entry_row("commands").binding_label(&overrides),
            "Unassigned"
        );
        assert!(!entry_row("commands").matches(&commands_label.to_lowercase(), &overrides));
        assert_eq!(
            crate::surfaces::app_shell::sidebar_search_tooltip(&overrides),
            format!("Command palette ({custom_label})")
        );

        // Saved override unbinds Command palette and gives Commands' default to New tab.
        let overrides = keymap::KeymapOverrides::from([
            ("command-palette".to_owned(), None),
            ("new-chat".to_owned(), Some(commands_default)),
        ]);
        assert_eq!(
            entry_row("new-chat").binding_label(&overrides),
            commands_label
        );
        assert_eq!(
            entry_row("command-palette").binding_label(&overrides),
            "Unassigned"
        );
        assert_eq!(
            entry_row("commands").binding_label(&overrides),
            "Unassigned"
        );
        assert_eq!(
            crate::surfaces::app_shell::sidebar_search_tooltip(&overrides),
            "Command palette"
        );
    });
}

#[test]
fn shortcuts_page_renders_sections_setting_row_and_tags() {
    use gpui::{size, TestAppContext, VisualTestContext};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "shortcut-sections".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            root.route = AppRoute::Settings;
            root.settings_page.pane = SettingsPane::Shortcuts;
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(1200.), px(4000.)));
        visual.run_until_parked();
        for selector in [
            "SHORTCUT_SECTION_navigation",
            "SHORTCUT_SECTION_panes",
            "SHORTCUT_SECTION_files",
            "SHORTCUT_SECTION_missions",
            "SHORTCUT_SECTION_terminal",
            "SHORTCUT_SECTION_zoom-and-window",
        ] {
            assert!(visual.debug_bounds(selector).is_some(), "{selector}");
        }
        assert!(visual
            .debug_bounds("SHORTCUT_SECTION_right-sidebar")
            .is_none());
        let files = visual.debug_bounds("SHORTCUT_SECTION_files").unwrap();
        let missions = visual.debug_bounds("SHORTCUT_SECTION_missions").unwrap();
        assert!(files.bottom() < missions.top());
        let terminal = visual.debug_bounds("SHORTCUT_SECTION_terminal").unwrap();
        assert!(missions.bottom() < terminal.top());
        assert!(
            terminal.bottom()
                < visual
                    .debug_bounds("SHORTCUT_SECTION_zoom-and-window")
                    .unwrap()
                    .top()
        );
        assert_eq!(
            visual.debug_bounds("SETTINGS_TERMINAL_CTRL_KEYS").is_some(),
            cfg!(any(windows, target_os = "linux"))
        );
        assert!(visual
            .debug_bounds("SHORTCUT_OUTSIDE_TERMINALS_new-chat")
            .is_none());
        for selector in [
            "SHORTCUT_LOCKED_copy",
            "SHORTCUT_LOCKED_system-paste",
            "SHORTCUT_LOCKED_system-toggle-fullscreen",
        ] {
            assert!(visual.debug_bounds(selector).is_some(), "{selector}");
        }
        let fullscreen = visual
            .debug_bounds("SHORTCUT_LOCKED_system-toggle-fullscreen")
            .unwrap();
        assert!(visual
            .debug_bounds("SHORTCUT_SECTION_zoom-and-window")
            .unwrap()
            .contains(&fullscreen.center()));
        assert!(terminal.contains(
            &visual
                .debug_bounds("SHORTCUT_LOCKED_system-paste")
                .unwrap()
                .center()
        ));
        assert!(visual.debug_bounds("SHORTCUT_LOCKED_close-pane").is_none());

        #[cfg(any(windows, target_os = "linux"))]
        {
            use crate::theme_snapshot::{assert_border, assert_fill_color};

            let setting = visual.debug_bounds("SETTINGS_TERMINAL_CTRL_KEYS").unwrap();
            assert!(terminal.contains(&setting.center()));
            assert_fill_color(
                &mut visual,
                "SETTINGS_TERMINAL_CTRL_KEYS_SEGMENTED",
                Some(theme::bg()),
            );
            assert_border(
                &mut visual,
                "SETTINGS_TERMINAL_CTRL_KEYS_SEGMENTED",
                theme::border_strong(),
            );
            assert_fill_color(
                &mut visual,
                "SETTINGS_TERMINAL_CTRL_KEYS_RUNNER_FIRST",
                Some(theme::seg_selected()),
            );
            assert_fill_color(
                &mut visual,
                "SETTINGS_TERMINAL_CTRL_KEYS_TERMINAL_FIRST",
                Some(gpui::transparent_black()),
            );
            let terminal_first = visual
                .debug_bounds("SETTINGS_TERMINAL_CTRL_KEYS_TERMINAL_FIRST")
                .unwrap();
            visual.simulate_click(terminal_first.center(), gpui::Modifiers::default());
            visual.run_until_parked();
            assert_fill_color(
                &mut visual,
                "SETTINGS_TERMINAL_CTRL_KEYS_TERMINAL_FIRST",
                Some(theme::seg_selected()),
            );
            assert_border(
                &mut visual,
                "SETTINGS_TERMINAL_CTRL_KEYS_TERMINAL_FIRST",
                theme::seg_selected_border(),
            );
            assert_fill_color(
                &mut visual,
                "SETTINGS_TERMINAL_CTRL_KEYS_RUNNER_FIRST",
                Some(gpui::transparent_black()),
            );
            // Real Shift-Tab + Space traverses back to Runner-first, then Tab + Enter restores
            // Terminal-first through the Settings key handler.
            visual.simulate_keystrokes("shift-tab");
            visual.run_until_parked();
            visual.simulate_keystrokes("space");
            visual.run_until_parked();
            assert_eq!(
                visual.read(|cx| store.read(cx).settings.terminal_ctrl_keys()),
                keymap::TerminalCtrlKeys::RunnerFirst
            );
            visual.simulate_keystrokes("tab");
            visual.run_until_parked();
            visual.simulate_keystrokes("enter");
            visual.run_until_parked();
            assert_eq!(
                visual.read(|cx| store.read(cx).settings.terminal_ctrl_keys()),
                keymap::TerminalCtrlKeys::TerminalFirst
            );
            for selector in [
                "SHORTCUT_OUTSIDE_TERMINALS_new-chat",
                "SHORTCUT_OUTSIDE_TERMINALS_toggle-sidebar",
                "SHORTCUT_OUTSIDE_TERMINALS_switch-sidebar-view",
                "SHORTCUT_OUTSIDE_TERMINALS_open-settings",
                "SHORTCUT_OUTSIDE_TERMINALS_select-tab",
                "SHORTCUT_OUTSIDE_TERMINALS_pane-previous",
                "SHORTCUT_OUTSIDE_TERMINALS_mission-tab-next",
            ] {
                assert!(visual.debug_bounds(selector).is_some(), "{selector}");
            }
            for selector in [
                "SHORTCUT_OUTSIDE_TERMINALS_command-palette",
                "SHORTCUT_OUTSIDE_TERMINALS_split-pane-right",
                "SHORTCUT_OUTSIDE_TERMINALS_zoom-reset",
                "SHORTCUT_OUTSIDE_TERMINALS_new-terminal",
            ] {
                assert!(visual.debug_bounds(selector).is_none(), "{selector}");
            }
            assert_eq!(
                AppSettings::load(&temp.path().join("settings.json"))
                    .unwrap()
                    .terminal_ctrl_keys(),
                keymap::TerminalCtrlKeys::TerminalFirst
            );
            visual.update(|_, cx| {
                let keymap = cx.key_bindings();
                let keymap = keymap.borrow();
                let in_terminal = ["Root", "ChatSplit", "Terminal"]
                    .map(|context| gpui::KeyContext::parse(context).unwrap());
                assert!(keymap
                    .bindings_for_input(&[gpui::Keystroke::parse("ctrl-n").unwrap()], &in_terminal)
                    .0
                    .is_empty());
            });
        }

        // Plain Tab / Shift-Tab traverse focusable controls on Shortcuts, while Ctrl+Tab and
        // active shortcut recording do not move focus.
        let nav_shortcuts = visual.debug_bounds("SETTINGS_NAV_shortcuts").unwrap();
        visual.simulate_click(nav_shortcuts.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        visual.simulate_keystrokes("tab");
        visual.run_until_parked();
        let first_focus = host
            .update(&mut visual, |_, window, cx| window.focused(cx).unwrap())
            .unwrap();
        visual.simulate_keystrokes("ctrl-tab");
        visual.run_until_parked();
        assert_eq!(
            host.update(&mut visual, |_, window, cx| window.focused(cx))
                .unwrap(),
            Some(first_focus.clone())
        );
        visual.simulate_keystrokes("tab");
        visual.run_until_parked();
        let second_focus = host
            .update(&mut visual, |_, window, cx| window.focused(cx).unwrap())
            .unwrap();
        assert_ne!(second_focus, first_focus);
        visual.simulate_keystrokes("shift-tab");
        visual.run_until_parked();
        assert_eq!(
            host.update(&mut visual, |_, window, cx| window.focused(cx))
                .unwrap(),
            Some(first_focus)
        );
        host.update(&mut visual, |root, window, cx| {
            root.start_shortcut_recording("new-chat", window, cx);
        })
        .unwrap();
        visual.run_until_parked();
        let recording_focus = host
            .update(&mut visual, |_, window, cx| window.focused(cx).unwrap())
            .unwrap();
        visual.simulate_keystrokes("tab");
        visual.run_until_parked();
        assert_eq!(
            host.update(&mut visual, |_, window, cx| window.focused(cx))
                .unwrap(),
            Some(recording_focus)
        );
    });
}

#[test]
#[cfg(target_os = "macos")]
fn fixed_rows_turn_off_and_restore_without_taking_a_custom_key() {
    let tabs = ShortcutRow::TabSelection;
    let close = ShortcutRow::Entry(keymap::entry("close-pane").unwrap());
    let mut overrides = keymap::KeymapOverrides::new();
    overrides.insert("close-pane".into(), None);
    for id in tabs.entry_ids() {
        overrides.insert(id.into(), None);
    }
    assert_eq!(close.binding_label(&overrides), "Unassigned");
    assert_eq!(tabs.binding_label(&overrides), "Unassigned");
    assert!(close.overridden(&overrides) && tabs.overridden(&overrides));

    let mut stale = keymap::KeymapOverrides::new();
    stale.insert(
        "close-pane".into(),
        keymap::entry("new-chat").unwrap().default.clone(),
    );
    stale.insert("select-tab-3".into(), None);
    assert_eq!(close.binding_label(&stale), "⌘W");
    assert_eq!(tabs.binding_label(&stale), "⌘1–⌘9");
    assert!(!close.overridden(&stale) && !tabs.overridden(&stale));
}

#[test]
#[cfg(target_os = "macos")]
fn shortcut_search_matches_grouped_tab_terms() {
    let overrides = keymap::KeymapOverrides::new();
    for query in ["tab 3", "⌘3", "go to tab"] {
        assert_eq!(
            shortcut_rows(query, &overrides),
            [ShortcutRow::TabSelection],
            "{query}"
        );
    }
    assert_eq!(
        shortcut_rows("resume focused", &overrides)
            .iter()
            .map(|row| row.title())
            .collect::<Vec<_>>(),
        ["Resume focused session"]
    );
    assert!(shortcut_rows("definitely missing", &overrides).is_empty());
}

#[test]
fn runner_skill_row_only_reports_exception_states() {
    let healthy = crate::app_store::RunnerSkillStatus {
        detected: true,
        foreign: None,
    };
    assert_eq!(runner_skill_status_line(true, &healthy), None);
    assert_eq!(runner_skill_status_line(false, &healthy), None);

    let missing_agent = crate::app_store::RunnerSkillStatus::default();
    assert_eq!(
        runner_skill_status_line(true, &missing_agent),
        Some((
            "No supported agent detected yet. The skill is added when one is installed.".into(),
            false,
        ))
    );
    assert_eq!(runner_skill_status_line(false, &missing_agent), None);

    let foreign = crate::app_store::RunnerSkillStatus {
        detected: false,
        foreign: Some(PathBuf::from("/tmp/home/.agents/skills/runner-dev")),
    };
    assert_eq!(
        runner_skill_status_line(false, &foreign),
        Some((
            "/tmp/home/.agents/skills/runner-dev was not installed by Runner and is left alone."
                .into(),
            true,
        ))
    );
}

#[test]
fn theme_galleries_list_six_light_and_six_dark_themes_with_unique_keys_and_matching_lightness() {
    use crate::theme::{DarkTheme, LightTheme};

    assert_eq!(LightTheme::ALL.len(), 6);
    assert_eq!(DarkTheme::ALL.len(), 6);

    let light_keys: Vec<_> = LightTheme::ALL.into_iter().map(LightTheme::key).collect();
    assert_eq!(
        light_keys,
        [
            "runner-light",
            "catppuccin-latte",
            "rose-pine-dawn",
            "tokyo-night-day",
            "gruvbox-light",
            "solarized-light",
        ]
    );
    let dark_keys: Vec<_> = DarkTheme::ALL.into_iter().map(DarkTheme::key).collect();
    assert_eq!(
        dark_keys,
        [
            "carbon",
            "catppuccin-mocha",
            "rose-pine-moon",
            "tokyo-night",
            "gruvbox-dark",
            "solarized-dark",
        ]
    );
    for light in LightTheme::ALL {
        assert_eq!(LightTheme::parse(light.key()), Some(light));
        assert!(light.variant().is_light());
        assert!(light.variant().terminal_palette().is_light());
    }
    for dark in DarkTheme::ALL {
        assert_eq!(DarkTheme::parse(dark.key()), Some(dark));
        assert!(!dark.variant().is_light());
        assert!(!dark.variant().terminal_palette().is_light());
    }
    assert_eq!(DarkTheme::Runner.label(), "Runner");
    assert_eq!(LightTheme::parse("codex"), None);
    assert_eq!(DarkTheme::parse("runner-dark"), None);
}

#[test]
fn usage_stays_solid_and_settings_gear_opens_usage_in_both_materials() {
    use crate::theme_snapshot::{assert_fill, ThemeGuard};
    use gpui::{size, Modifiers, TestAppContext, VisualTestContext};
    use runner_app::appearance::{Appearance, WindowMaterial};
    use runner_core::protocol::model::Runtime;

    let _theme = ThemeGuard::new();
    for material in [WindowMaterial::Solid, WindowMaterial::Glass] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        cx.update(|cx| {
            cx.set_global(Appearance {
                material,
                reduce_transparency: false,
            })
        });
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        store.update(&mut cx, |store, cx| {
            store.settings.window_material = material;
            cx.notify();
        });
        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "usage-settings-gear".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            root.usage.installed = vec![Runtime::Codex];
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(1200.), px(900.)));
        visual.run_until_parked();
        let usage = visual.debug_bounds("SIDEBAR_USAGE").unwrap();
        visual.simulate_click(usage.center(), Modifiers::default());
        visual.run_until_parked();
        assert_fill(&mut visual, "USAGE_POPOVER_PANEL", theme::colors().panel);
        visual.update(|_, cx| assert_eq!(cx.windows().len(), 1));
        let gear = visual.debug_bounds("USAGE_AGENT_SETTINGS").unwrap();
        visual.simulate_click(gear.center(), Modifiers::default());
        visual.run_until_parked();
        host.read_with(&visual, |root, _| {
            assert!(!root.usage.open);
            assert_eq!(root.route, AppRoute::Settings);
            assert_eq!(root.settings_page.pane, SettingsPane::Usage);
        })
        .unwrap();
        assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_none());
    }
}

#[test]
fn usage_preview_keeps_its_natural_size_and_wraps_inside_the_sidebar_card() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "usage-preview-size".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1440.), px(1000.)));
    host.update(&mut visual, |root, window, cx| {
        root.usage.installed = vec![
            runner_core::Runtime::ClaudeCode,
            runner_core::Runtime::Codex,
        ];
        root.enter_settings_pane(SettingsPane::Usage, window, cx);
    })
    .unwrap();
    for (width, zoom, sidebar_width, stacked) in [
        (1440., 1., 240., false),
        (1440., 1.5, 240., false),
        (800., 1., 360., true),
        (800., 1.5, 240., true),
    ] {
        visual.simulate_resize(gpui::size(
            px(width),
            px(if width == 800. { 600. } else { 1000. }),
        ));
        store.update(&mut visual, |store, cx| {
            store.update_settings(
                |s| {
                    s.app_zoom = zoom;
                    s.sidebar_width = sidebar_width;
                    true
                },
                false,
                cx,
            );
        });
        visual.run_until_parked();
        visual.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let sample = visual.debug_bounds("USAGE_PREVIEW_SIDEBAR").unwrap();
        let preview = visual.debug_bounds("USAGE_SIDEBAR_PREVIEW").unwrap();
        let label = visual.debug_bounds("USAGE_PREVIEW_LABEL").unwrap();
        let footer = visual.debug_bounds("SIDEBAR_FOOTER_ROW").unwrap();
        let badges = visual.debug_bounds("SIDEBAR_USAGE").unwrap();
        crate::theme_snapshot::assert_fill_color(&mut visual, "SIDEBAR_USAGE", None);
        crate::theme_snapshot::assert_border(
            &mut visual,
            "SIDEBAR_USAGE",
            gpui::transparent_black(),
        );
        let host = visual.debug_bounds("USAGE_PREVIEW_HOST").unwrap();
        let gear = visual.debug_bounds("USAGE_PREVIEW_SETTINGS").unwrap();
        assert!(visual.debug_bounds("USAGE_PREVIEW_RECENT").is_none());
        assert!((sample.size.width - px(240. * zoom)).abs() < px(1.));
        assert!((sample.size.height - px(52. * zoom)).abs() < px(1.));
        assert!((footer.size.height - px(28. * zoom)).abs() < px(1.));
        assert!((footer.left() - sample.left() - px(12. * zoom)).abs() < px(1.));
        assert!((sample.bottom() - footer.bottom() - px(12. * zoom)).abs() < px(1.));
        assert!(sample.left() >= preview.left() && sample.right() <= preview.right());
        if stacked {
            assert!(sample.top() >= label.bottom() + px(24. * zoom - 1.));
        } else {
            assert!((sample.center().y - label.center().y).abs() < px(1.));
            assert!((sample.right() - preview.right() + px(20. * zoom)).abs() < px(1.));
        }
        assert!((gear.left() - host.right() - px(4. * zoom)).abs() < px(1.));
        assert!(
            badges.size.width <= px((super::super::usage::USAGE_PREVIEW_WIDTH - 96.) * zoom + 1.)
        );
        assert!(badges.left() >= footer.left() && gear.right() <= footer.right() + px(1.));
    }
}

#[test]
fn usage_preview_tracks_badges_and_keeps_the_same_footer_anchors() {
    use runner_core::Runtime;

    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "usage-preview-states".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.usage.installed = vec![Runtime::Codex, Runtime::ClaudeCode, Runtime::Antigravity];
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    let mut anchors = None;
    for (sidebar, codex, claude, antigravity) in [
        (true, true, true, true),
        (true, true, true, false),
        (true, true, false, true),
        (true, false, true, false),
        (true, false, false, true),
        (true, false, false, false),
        (false, true, true, true),
    ] {
        store.update(&mut visual, |store, cx| {
            store.update_settings(
                |s| {
                    s.usage.sidebar = sidebar;
                    s.usage.codex = codex;
                    s.usage.claude_code = claude;
                    s.usage.antigravity = antigravity;
                    true
                },
                false,
                cx,
            );
        });
        let mut real_usage_width = None;
        for preview in [false, true] {
            host.update(&mut visual, |root, window, cx| {
                if preview {
                    root.enter_settings_pane(SettingsPane::Usage, window, cx);
                } else {
                    root.route = AppRoute::RoleDetail("role".into());
                    cx.notify();
                }
            })
            .unwrap();
            visual.run_until_parked();
            let usage = visual.debug_bounds("SIDEBAR_USAGE");
            assert_eq!(usage.is_some(), sidebar && (codex || claude || antigravity));
            for (selector, enabled) in [
                ("SIDEBAR_USAGE_VALUE_codex", codex),
                ("SIDEBAR_USAGE_VALUE_claude-code", claude),
                ("SIDEBAR_USAGE_VALUE_antigravity", antigravity),
            ] {
                assert_eq!(visual.debug_bounds(selector).is_some(), sidebar && enabled);
            }
            if preview {
                assert_eq!(usage.map(|bounds| bounds.size.width), real_usage_width);
                if sidebar && codex && claude && antigravity {
                    let codex_entry = visual.debug_bounds("SIDEBAR_USAGE_ENTRY_codex").unwrap();
                    let claude_entry = visual
                        .debug_bounds("SIDEBAR_USAGE_ENTRY_claude-code")
                        .unwrap();
                    let antigravity_entry = visual
                        .debug_bounds("SIDEBAR_USAGE_ENTRY_antigravity")
                        .unwrap();
                    assert!((claude_entry.left() - codex_entry.right() - px(8.)).abs() <= px(0.5));
                    assert!(
                        (antigravity_entry.left() - claude_entry.right() - px(8.)).abs() <= px(0.5)
                    );
                }
                let sample = visual.debug_bounds("USAGE_PREVIEW_SIDEBAR").unwrap();
                let host_button = visual.debug_bounds("USAGE_PREVIEW_HOST").unwrap();
                let gear = visual.debug_bounds("USAGE_PREVIEW_SETTINGS").unwrap();
                let offsets = (
                    host_button.left() - sample.left(),
                    gear.left() - sample.left(),
                );
                assert_eq!(*anchors.get_or_insert(offsets), offsets);
            } else {
                real_usage_width = usage.map(|bounds| bounds.size.width);
            }
        }
    }
}

#[test]
fn usage_settings_centers_codex_row_without_subtitle_and_labels_antigravity_gemini_pool() {
    use runner_core::Runtime;

    #[cfg(debug_assertions)]
    {
        crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            assert_eq!(
                crate::i18n::text("usage.antigravity_gemini_pool"),
                "Shows the Gemini Models weekly pool."
            );
        });
        crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
            assert_eq!(
                crate::i18n::text("usage.antigravity_gemini_pool"),
                "显示 Gemini 模型的每周模型池。"
            );
        });
    }

    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "usage-badge-rows".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.usage.installed = vec![Runtime::Codex, Runtime::ClaudeCode, Runtime::Antigravity];
        root.enter_settings_pane(SettingsPane::Usage, window, cx);
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    visual.run_until_parked();

    assert!(visual.debug_bounds("USAGE_BADGE_codex_SUBTITLE").is_none());
    assert!(visual
        .debug_bounds("USAGE_BADGE_claude-code_SUBTITLE")
        .is_some());
    assert!(visual
        .debug_bounds("USAGE_BADGE_antigravity_SUBTITLE")
        .is_some());

    let codex_row = visual.debug_bounds("USAGE_BADGE_ROW_codex").unwrap();
    let claude_row = visual.debug_bounds("USAGE_BADGE_ROW_claude-code").unwrap();
    let antigravity_row = visual.debug_bounds("USAGE_BADGE_ROW_antigravity").unwrap();
    assert!(codex_row.size.height < claude_row.size.height);
    assert!(codex_row.size.height < antigravity_row.size.height);

    let codex_label = visual.debug_bounds("USAGE_BADGE_codex_LABEL").unwrap();
    let codex_control = visual.debug_bounds("USAGE_BADGE_codex_CONTROL").unwrap();
    assert!((codex_label.center().y - codex_control.center().y).abs() < px(1.));
}

#[test]
fn usage_preview_buttons_never_open_pickers_or_navigate() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "usage-preview".into(),
            temp.path().join("logs"),
            None,
            None,
            store,
            window,
            cx,
        )
    });
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Usage, window, cx)
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_HOST_BUTTON").is_none());
    assert!(visual.debug_bounds("SIDEBAR_SETTINGS").is_none());
    let anchor = host
        .read_with(&visual, |root, _| root.remote_client.ui.anchor)
        .unwrap();
    for selector in ["USAGE_PREVIEW_HOST", "USAGE_PREVIEW_SETTINGS"] {
        let button = visual.debug_bounds(selector).unwrap();
        visual.simulate_click(button.center(), gpui::Modifiers::default());
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();
        host.read_with(&visual, |root, _| {
            assert_eq!(root.settings_page.pane, SettingsPane::Usage);
            assert!(!root.remote_client.ui.picker_open);
            assert_eq!(root.remote_client.ui.anchor, anchor);
        })
        .unwrap();
    }
}

#[test]
fn usage_page_account_picker_follows_refreshed_accounts_and_usage() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        store.claude_accounts = runner_core::protocol::ClaudeAccounts {
            accounts: ["personal", "work"]
                .into_iter()
                .map(|id| runner_core::protocol::ClaudeAccount {
                    id: id.into(),
                    name: id.into(),
                    folder: format!("/tmp/{id}"),
                    native: false,
                })
                .collect(),
            main_id: "personal".into(),
            active_id: "personal".into(),
            statuses: ["personal", "work"]
                .into_iter()
                .map(|id| {
                    (
                        id.into(),
                        runner_core::protocol::ClaudeAuthStatus {
                            logged_in: true,
                            ..Default::default()
                        },
                    )
                })
                .collect(),
            ..Default::default()
        };
    });
    let accounts = store.read_with(&cx, |store, _| store.claude_accounts.clone());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "usage-picker".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(900.)));
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Usage, window, cx)
    })
    .unwrap();
    visual.run_until_parked();
    host.read_with(&visual, |root, cx| {
        assert_eq!(
            root.usage
                .claude_account_picker
                .as_ref()
                .unwrap()
                .read(cx)
                .value(),
            "personal"
        )
    })
    .unwrap();
    store.update(&mut visual, |store, cx| {
        store.claude_accounts = accounts;
        store.claude_accounts.active_id = "work".into();
        store.revisions.activity = store.revisions.activity.wrapping_add(1);
        store.claude_account_usage.insert(
            "work".into(),
            runner_core::protocol::RuntimeUsage {
                value: Some(runner_core::protocol::AgentUsage {
                    credits: None,
                    updated_at: chrono::Utc::now(),
                    windows: vec![runner_core::protocol::UsageWindow {
                        name: "Week".into(),
                        used_percent: 91.,
                        resets_at: None,
                    }],
                }),
                error: None,
            },
        );
        cx.notify();
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.refresh();
        let _ = window.draw(cx);
    });
    host.read_with(&visual, |root, cx| {
        assert_eq!(
            root.app_store.read(cx).claude_accounts.active_id,
            "work",
            "refreshed account snapshot"
        );
        let picker = root.usage.claude_account_picker.as_ref().unwrap().read(cx);
        assert_eq!(picker.value(), "work");
        assert_eq!(
            picker
                .selected()
                .unwrap()
                .description
                .as_ref()
                .unwrap()
                .as_ref(),
            "91%"
        );
    })
    .unwrap();
}

#[test]
fn legacy_catalog_routes_redirect_to_agent_tabs_and_reset_on_other_agent() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "integration-routes".into(),
            temp.path().join("logs"),
            None,
            None,
            store,
            window,
            cx,
        )
    });
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    for (route, tab) in [
        ("skills", settings::agents::AgentTab::Skills),
        ("mcp", settings::agents::AgentTab::Mcp),
    ] {
        host.update(&mut visual, |root, window, cx| {
            root.enter_settings_pane(SettingsPane::from_route(Some(route)), window, cx);
            assert_eq!(root.settings_page.pane, SettingsPane::Agents);
            let agents = root.settings_page.agents.as_ref().unwrap().clone();
            assert_eq!(agents.read(cx).tab, tab);
            agents.update(cx, |pane, cx| {
                pane.open_runtime(runner_core::Runtime::Codex, cx)
            });
            assert_eq!(agents.read(cx).tab, settings::agents::AgentTab::General);
        })
        .unwrap();
    }
}

#[test]
fn agent_page_keyboard_tabs_from_executable_to_browse_and_back() {
    use gpui::{point, size, KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "agent-settings-keyboard".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Agents, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let row = visual.debug_bounds("AGENT_CARD_codex").unwrap();
    visual.simulate_click(
        point(row.left() + px(24.), row.center().y),
        Modifiers::default(),
    );
    visual.run_until_parked();
    let executable = visual.debug_bounds("AGENT_EXECUTABLE_codex").unwrap();
    visual.simulate_click(
        point(executable.left() + px(24.), executable.center().y),
        Modifiers::default(),
    );
    visual.run_until_parked();
    let editor = host
        .update(&mut visual, |_, window, cx| window.focused(cx).unwrap())
        .unwrap();
    visual.simulate_keystrokes("tab");
    visual.run_until_parked();
    host.update(&mut visual, |_, window, _| {
        assert!(!editor.is_focused(window))
    })
    .unwrap();
    visual.simulate_keystrokes("space");
    visual.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);
    visual.run_until_parked();
    visual.simulate_keystrokes("shift-tab");
    visual.run_until_parked();
    host.update(&mut visual, |_, window, _| {
        assert!(editor.is_focused(window))
    })
    .unwrap();
    let back = visual.debug_bounds("AGENTS_BREADCRUMB").unwrap();
    visual.simulate_click(back.center(), Modifiers::default());
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.settings_page
            .search
            .read(cx)
            .focus_handle()
            .focus(window, cx);
    })
    .unwrap();
    visual.simulate_keystrokes("shift-tab");
    visual.run_until_parked();
    if visual.debug_bounds("AGENT_TOGGLE_omp").is_some() {
        visual.simulate_keystrokes("space");
        visual.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("space").unwrap(),
        });
        visual.run_until_parked();
        store.read_with(&visual, |store, _| {
            assert!(store.settings.disabled_agents.contains("omp"))
        });
        assert!(visual.debug_bounds("AGENT_CARD_omp").is_some());
        visual.simulate_keystrokes("shift-tab");
    }
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert!(visual.debug_bounds("AGENT_PAGE_omp").is_some());
}

#[test]
fn general_quit_menu_renders_a_right_hand_tick_for_each_choice() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use runner_app::lifecycle::QuitBehavior;
    struct QuitSelectHost(Entity<NativeRoot>);
    impl Render for QuitSelectHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .p_6()
                .child(self.0.read(cx).settings_page.quit_behavior.clone())
        }
    }
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        QuitSelectHost(cx.new(|cx| {
            NativeRoot::new(
                "quit-select".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            )
        }))
    });
    cx.run_until_parked();
    let select = host
        .read_with(&cx, |host, cx| {
            host.0.read(cx).settings_page.quit_behavior.clone()
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    for (index, choice) in QuitBehavior::ALL.into_iter().enumerate() {
        select.update(&mut cx, |select, cx| select.set_value(choice.key(), cx));
        cx.run_until_parked();
        let trigger = visual.debug_bounds("STYLED_SELECT_TRIGGER").unwrap();
        visual.simulate_click(trigger.center(), Modifiers::default());
        cx.run_until_parked();
        let row = visual
            .debug_bounds(Box::leak(
                format!("STYLED_SELECT_OPTION_{index}").into_boxed_str(),
            ))
            .unwrap();
        let check = visual.debug_bounds("STYLED_SELECT_CHECK").unwrap();
        assert!(check.center().x > row.center().x);
        assert!(check.left() >= row.left() && check.right() <= row.right());
        assert!((check.center().y - row.center().y).abs() <= px(1.));
        visual.simulate_click(row.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            store.read_with(&cx, |store, _| store.settings.quit_behavior),
            choice
        );
    }
}

#[test]
fn appearance_theme_galleries_update_app_and_terminal_together_and_fit_six_cards() {
    use crate::theme::{DarkTheme, LightTheme, ThemeVariant};
    use crate::theme_snapshot::{
        assert_border, assert_fill, assert_fill_color, assert_text, ThemeGuard,
    };
    use gpui::{size, Modifiers, TestAppContext, VisualTestContext};
    use runner_daemon::{db, session, shell_path};
    use std::sync::{Arc, RwLock};

    fn packed(rgb: runner_terminal::palette::Rgb) -> u32 {
        u32::from(rgb.r) << 16 | u32::from(rgb.g) << 8 | u32::from(rgb.b)
    }

    let _theme = ThemeGuard::new();
    theme::set_active_variant(ThemeVariant::CatppuccinMocha);
    let temp = tempfile::tempdir().unwrap();
    let runtime_shell_env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let runtime_discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        Arc::new(db::open_fixture_pool(&temp.path().join("runner.db")).unwrap()),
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
            AppSettings {
                app_theme: ThemeIntent::Dark,
                light_app_theme: LightTheme::RunnerLight,
                dark_app_theme: DarkTheme::CatppuccinMocha,
                ..AppSettings::default()
            },
            None,
            cx,
        )
    });
    cx.update(|cx| {
        cx.set_global(GlobalAppStore(store.clone()));
        cx.set_global(WindowLayoutCheckpoint::default());
        #[cfg(target_os = "macos")]
        let updater = cx.new(|cx| Updater::new(false, cx));
        #[cfg(any(windows, target_os = "linux"))]
        let updater = cx.new(|cx| Updater::new(false, temp.path().join("updates"), cx));
        cx.set_global(GlobalUpdater(updater));
    });
    let bridge = cx.update(|cx| store.read(cx).bridge.clone());
    let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
        Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("term", (80, 24), &core.db, &events)
        .unwrap();
    let terminal = bridge.attach("term").unwrap();
    terminal.test_feed(1, b"ready");

    let host = cx.add_window(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        let mut root = NativeRoot::new(
            "theme-galleries".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.enter_settings_pane(SettingsPane::Appearance, window, cx);
        root
    });
    cx.run_until_parked();
    let mut window = VisualTestContext::from_window(host.into(), &cx);
    window.simulate_resize(size(px(1440.), px(900.)));
    window.run_until_parked();

    assert_eq!(theme::active_variant(), ThemeVariant::CatppuccinMocha);
    assert_eq!(
        bridge.session("term").unwrap().palette(),
        runner_terminal::palette::CATPPUCCIN_MOCHA
    );
    assert!(window
        .debug_bounds("SETTINGS_LIGHT_THEME_GALLERY")
        .is_some());
    assert!(window.debug_bounds("SETTINGS_DARK_THEME_GALLERY").is_some());
    assert!(window.debug_bounds("SETTINGS_APP_PALETTE").is_none());
    assert!(window.debug_bounds("SETTINGS_TERMINAL_COLORS").is_none());
    assert_eq!(
        window.debug_bounds("SETTINGS_WINDOW_MATERIAL").is_some(),
        cfg!(target_os = "macos")
    );
    // Mode and Window material use the shared segmented control surface tokens.
    assert_fill_color(&mut window, "SETTINGS_THEME_MODE", Some(theme::bg()));
    assert_border(&mut window, "SETTINGS_THEME_MODE", theme::border_strong());
    assert_fill_color(
        &mut window,
        "SETTINGS_THEME_MODE_DARK",
        Some(theme::seg_selected()),
    );
    assert_border(
        &mut window,
        "SETTINGS_THEME_MODE_DARK",
        theme::seg_selected_border(),
    );
    assert_text(&mut window, "SETTINGS_THEME_MODE_DARK", theme::text());
    assert_fill_color(
        &mut window,
        "SETTINGS_THEME_MODE_LIGHT",
        Some(gpui::transparent_black()),
    );
    assert_border(
        &mut window,
        "SETTINGS_THEME_MODE_LIGHT",
        gpui::transparent_black(),
    );
    assert_text(&mut window, "SETTINGS_THEME_MODE_LIGHT", theme::muted());
    #[cfg(target_os = "macos")]
    {
        assert_fill_color(&mut window, "SETTINGS_WINDOW_MATERIAL", Some(theme::bg()));
        assert_border(
            &mut window,
            "SETTINGS_WINDOW_MATERIAL",
            theme::border_strong(),
        );
        assert_fill_color(
            &mut window,
            "SETTINGS_WINDOW_MATERIAL_GLASS",
            Some(theme::seg_selected()),
        );
        assert_border(
            &mut window,
            "SETTINGS_WINDOW_MATERIAL_GLASS",
            theme::seg_selected_border(),
        );
        assert_fill_color(
            &mut window,
            "SETTINGS_WINDOW_MATERIAL_SOLID",
            Some(gpui::transparent_black()),
        );
        let solid = window
            .debug_bounds("SETTINGS_WINDOW_MATERIAL_SOLID")
            .unwrap();
        window.simulate_click(solid.center(), Modifiers::default());
        window.run_until_parked();
        assert_eq!(
            store.read_with(&window, |store, _| store.settings.window_material),
            runner_app::appearance::WindowMaterial::Solid
        );
        assert_fill_color(
            &mut window,
            "SETTINGS_WINDOW_MATERIAL_SOLID",
            Some(theme::seg_selected()),
        );
        assert_border(
            &mut window,
            "SETTINGS_WINDOW_MATERIAL_SOLID",
            theme::seg_selected_border(),
        );
        assert_fill_color(
            &mut window,
            "SETTINGS_WINDOW_MATERIAL_GLASS",
            Some(gpui::transparent_black()),
        );
        let glass = window
            .debug_bounds("SETTINGS_WINDOW_MATERIAL_GLASS")
            .unwrap();
        window.simulate_click(glass.center(), Modifiers::default());
        window.run_until_parked();
        assert_eq!(
            store.read_with(&window, |store, _| store.settings.window_material),
            runner_app::appearance::WindowMaterial::Glass
        );
    }

    // Active now pill marks only the Dark gallery while Dark mode is active.
    assert!(window
        .debug_bounds("SETTINGS_LIGHT_THEME_ACTIVE_PILL")
        .is_none());
    assert_fill_color(
        &mut window,
        "SETTINGS_DARK_THEME_ACTIVE_PILL",
        Some(theme::with_alpha(theme::accent(), 0.12)),
    );
    assert_text(&mut window, "SETTINGS_DARK_THEME_TITLE", theme::text());
    assert_text(&mut window, "SETTINGS_LIGHT_THEME_TITLE", theme::muted());

    // Every preview card paints with its own theme's ground and terminal palette.
    for light in LightTheme::ALL {
        let variant = light.variant();
        let preview_sel = static_selector(format!("APPEARANCE_THEME_PREVIEW_{}", light.key()));
        let term_sel = static_selector(format!("APPEARANCE_THEME_TERMINAL_{}", light.key()));
        assert_fill(&mut window, preview_sel, theme::colors_for(variant).bg);
        assert_fill(
            &mut window,
            term_sel,
            packed(variant.terminal_palette().background),
        );
    }
    for dark in DarkTheme::ALL {
        let variant = dark.variant();
        let preview_sel = static_selector(format!("APPEARANCE_THEME_PREVIEW_{}", dark.key()));
        let term_sel = static_selector(format!("APPEARANCE_THEME_TERMINAL_{}", dark.key()));
        assert_fill(&mut window, preview_sel, theme::colors_for(variant).bg);
        assert_fill(
            &mut window,
            term_sel,
            packed(variant.terminal_palette().background),
        );
    }

    // Both galleries stay on a single horizontal row with equal 144 px cards.
    for (strip_sel, mode_tag, keys) in [
        (
            "SETTINGS_LIGHT_THEME_STRIP",
            "LIGHT",
            LightTheme::ALL
                .into_iter()
                .map(LightTheme::key)
                .collect::<Vec<_>>(),
        ),
        (
            "SETTINGS_DARK_THEME_STRIP",
            "DARK",
            DarkTheme::ALL
                .into_iter()
                .map(DarkTheme::key)
                .collect::<Vec<_>>(),
        ),
    ] {
        let strip = window.debug_bounds(strip_sel).unwrap();
        let first_card = window
            .debug_bounds(static_selector(format!(
                "APPEARANCE_{mode_tag}_THEME_{}",
                keys[0]
            )))
            .unwrap();
        assert!(
            (f32::from(first_card.size.width) - 144.).abs() < 1.5,
            "{mode_tag}: expected 144 px card width, got {:?}",
            first_card.size.width
        );
        let row_top = first_card.top();
        let mut prev_right = strip.left();
        for key in &keys {
            let card = window
                .debug_bounds(static_selector(format!(
                    "APPEARANCE_{mode_tag}_THEME_{key}"
                )))
                .unwrap();
            assert!(card.left() >= prev_right, "{key}: {card:?} {prev_right:?}");
            assert!(
                (f32::from(card.top()) - f32::from(row_top)).abs() < 1.5,
                "{key}: wrapped onto another row: top {:?} vs {row_top:?}",
                card.top()
            );
            assert!(
                (f32::from(card.size.width) - f32::from(first_card.size.width)).abs() < 1.5,
                "{key}: card width {:?} stretched vs {:?}",
                card.size.width,
                first_card.size.width
            );
            let label = window
                .debug_bounds(static_selector(format!("APPEARANCE_THEME_LABEL_{key}")))
                .unwrap();
            assert!(
                label.size.height <= px(22.),
                "label wrapped unexpectedly: {key} {label:?}"
            );
            prev_right = card.right();
        }
    }

    // At desktop width both six-card galleries fit cleanly with zero overflow.
    for (mode_tag, last) in [("LIGHT", "solarized-light"), ("DARK", "solarized-dark")] {
        let strip = window
            .debug_bounds(static_selector(format!("SETTINGS_{mode_tag}_THEME_STRIP")))
            .unwrap();
        let last_card = window
            .debug_bounds(static_selector(format!(
                "APPEARANCE_{mode_tag}_THEME_{last}"
            )))
            .unwrap();
        assert!(
            last_card.right() <= strip.right(),
            "{mode_tag}: 6th card overflowed desktop strip: {last_card:?} vs {strip:?}"
        );
        for part in ["STEP_PREV", "STEP_NEXT", "FADE_LEFT", "FADE_RIGHT"] {
            assert!(
                window
                    .debug_bounds(static_selector(format!("SETTINGS_{mode_tag}_THEME_{part}")))
                    .is_none(),
                "{mode_tag}: unexpected {part} without overflow"
            );
        }
    }

    // Narrower, the Dark gallery overflows on one row, shows its right fade and step
    // controls, and steps to Solarized Dark.
    window.simulate_resize(size(px(960.), px(900.)));
    window.run_until_parked();
    let dark_strip = window.debug_bounds("SETTINGS_DARK_THEME_STRIP").unwrap();
    let dark_next = window
        .debug_bounds("SETTINGS_DARK_THEME_STEP_NEXT")
        .expect("the dark gallery should show its next step button at 960 px");
    assert!(window
        .debug_bounds("SETTINGS_DARK_THEME_STEP_PREV")
        .is_some());
    assert!(window
        .debug_bounds("SETTINGS_DARK_THEME_FADE_LEFT")
        .is_none());
    assert!(window
        .debug_bounds("SETTINGS_DARK_THEME_FADE_RIGHT")
        .is_some());
    let solarized_before = window
        .debug_bounds("APPEARANCE_DARK_THEME_solarized-dark")
        .unwrap();
    assert!(
        solarized_before.right() > dark_strip.right(),
        "the last dark card should start past the right edge: {solarized_before:?} vs {dark_strip:?}"
    );

    let mut steps = 0;
    let solarized_after = loop {
        let solarized = window
            .debug_bounds("APPEARANCE_DARK_THEME_solarized-dark")
            .unwrap();
        if solarized.right() <= dark_strip.right() - px(10.) {
            break solarized;
        }
        assert!(
            steps < DarkTheme::ALL.len(),
            "stepping right must bring Solarized Dark fully inside strip padding: {solarized:?} vs {dark_strip:?}"
        );
        window.simulate_click(dark_next.center(), Modifiers::default());
        window.run_until_parked();
        steps += 1;
    };
    assert!(steps > 0);
    assert!(window
        .debug_bounds("SETTINGS_DARK_THEME_FADE_LEFT")
        .is_some());
    assert!(window
        .debug_bounds("SETTINGS_DARK_THEME_FADE_RIGHT")
        .is_none());

    window.simulate_click(solarized_after.center(), Modifiers::default());
    window.run_until_parked();
    assert_eq!(
        store.read_with(&window, |store, _| store.settings.dark_app_theme),
        DarkTheme::SolarizedDark
    );
    assert_eq!(theme::active_variant(), ThemeVariant::SolarizedDark);

    // Step back left to the beginning, then return to desktop width and restore
    // Catppuccin Mocha for the remaining assertions.
    let dark_prev = window
        .debug_bounds("SETTINGS_DARK_THEME_STEP_PREV")
        .unwrap();
    for _ in 0..steps {
        window.simulate_click(dark_prev.center(), Modifiers::default());
        window.run_until_parked();
    }
    assert!(window
        .debug_bounds("SETTINGS_DARK_THEME_FADE_LEFT")
        .is_none());
    assert!(window
        .debug_bounds("SETTINGS_DARK_THEME_FADE_RIGHT")
        .is_some());
    window.simulate_resize(size(px(1440.), px(900.)));
    window.run_until_parked();
    let mocha_card = window
        .debug_bounds("APPEARANCE_DARK_THEME_catppuccin-mocha")
        .unwrap();
    window.simulate_click(mocha_card.center(), Modifiers::default());
    window.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::CatppuccinMocha);

    // Only the selected light and dark themes show checks; dark gallery meta says "in use now".
    assert!(window
        .debug_bounds("APPEARANCE_THEME_CHECK_runner-light")
        .is_some());
    assert!(window
        .debug_bounds("APPEARANCE_THEME_CHECK_catppuccin-latte")
        .is_none());
    assert!(window
        .debug_bounds("APPEARANCE_THEME_CHECK_catppuccin-mocha")
        .is_some());
    assert!(window
        .debug_bounds("APPEARANCE_THEME_CHECK_tokyo-night")
        .is_none());

    // Measure label fit for the longest names when selected.
    for (selector, label_selector, check_selector, label_text) in [
        (
            "APPEARANCE_DARK_THEME_catppuccin-mocha",
            "APPEARANCE_THEME_LABEL_catppuccin-mocha",
            "APPEARANCE_THEME_CHECK_catppuccin-mocha",
            "Catppuccin Mocha",
        ),
        (
            "APPEARANCE_LIGHT_THEME_catppuccin-latte",
            "APPEARANCE_THEME_LABEL_catppuccin-latte",
            "APPEARANCE_THEME_CHECK_catppuccin-latte",
            "Catppuccin Latte",
        ),
        (
            "APPEARANCE_LIGHT_THEME_tokyo-night-day",
            "APPEARANCE_THEME_LABEL_tokyo-night-day",
            "APPEARANCE_THEME_CHECK_tokyo-night-day",
            "Tokyo Night Day",
        ),
    ] {
        let card = window.debug_bounds(selector).unwrap();
        window.simulate_click(card.center(), Modifiers::default());
        window.run_until_parked();
        let label_bounds = window.debug_bounds(label_selector).unwrap();
        let check_bounds = window.debug_bounds(check_selector).unwrap();
        assert!(
            label_bounds.right() <= check_bounds.left(),
            "{label_text}: {label_bounds:?} vs {check_bounds:?}"
        );
        let shaped_width = shaped_ui_text_width(&mut window, label_text);
        assert!(
            shaped_width <= label_bounds.size.width,
            "{label_text} truncated at desktop width: needed {shaped_width:?}, got {:?}",
            label_bounds.size.width
        );
    }

    // Picking an inactive light theme stores it without leaving Dark mode.
    let gruvbox_light = window
        .debug_bounds("APPEARANCE_LIGHT_THEME_gruvbox-light")
        .unwrap();
    window.simulate_click(gruvbox_light.center(), Modifiers::default());
    window.run_until_parked();
    assert_eq!(
        store.read_with(&window, |store, _| store.settings.light_app_theme),
        LightTheme::GruvboxLight
    );
    assert_eq!(theme::active_variant(), ThemeVariant::CatppuccinMocha);

    // Picking an active dark theme updates the active variant and terminal palette immediately.
    let tokyo_night = window
        .debug_bounds("APPEARANCE_DARK_THEME_tokyo-night")
        .unwrap();
    window.simulate_click(tokyo_night.center(), Modifiers::default());
    window.run_until_parked();
    assert_eq!(
        store.read_with(&window, |store, _| store.settings.dark_app_theme),
        DarkTheme::TokyoNight
    );
    assert_eq!(theme::active_variant(), ThemeVariant::TokyoNight);
    assert_eq!(
        bridge.session("term").unwrap().palette(),
        runner_terminal::palette::TOKYO_NIGHT
    );

    // Switching Mode to Light via the segmented control activates the stored Light theme,
    // updates the terminal palette, and moves the Active now pill to the Light gallery.
    let light_mode = window.debug_bounds("SETTINGS_THEME_MODE_LIGHT").unwrap();
    window.simulate_click(light_mode.center(), Modifiers::default());
    window.run_until_parked();
    assert_eq!(theme::active_variant(), ThemeVariant::GruvboxLight);
    assert_eq!(
        bridge.session("term").unwrap().palette(),
        runner_terminal::palette::GRUVBOX_LIGHT
    );
    assert_fill_color(
        &mut window,
        "SETTINGS_THEME_MODE_LIGHT",
        Some(theme::seg_selected()),
    );
    assert_border(
        &mut window,
        "SETTINGS_THEME_MODE_LIGHT",
        theme::seg_selected_border(),
    );
    assert_fill_color(
        &mut window,
        "SETTINGS_THEME_MODE_DARK",
        Some(gpui::transparent_black()),
    );
    assert_fill_color(
        &mut window,
        "SETTINGS_LIGHT_THEME_ACTIVE_PILL",
        Some(theme::with_alpha(theme::accent(), 0.12)),
    );
    assert!(window
        .debug_bounds("SETTINGS_DARK_THEME_ACTIVE_PILL")
        .is_none());
    assert_text(&mut window, "SETTINGS_LIGHT_THEME_TITLE", theme::text());
    assert_text(&mut window, "SETTINGS_DARK_THEME_TITLE", theme::muted());
    assert!(window.debug_bounds("SETTINGS_LIGHT_THEME_META").is_some());
    assert!(window.debug_bounds("SETTINGS_DARK_THEME_META").is_some());
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        assert_eq!(
            crate::i18n::text("appearance.caption"),
            "Choose a mode, then the theme each mode uses. A theme sets the app and terminal colours together."
        );
        assert_eq!(crate::i18n::text("appearance.mode"), "Mode");
        assert_eq!(
            crate::i18n::text("appearance.mode_description"),
            "Follow the system, or always use light or dark."
        );
        assert_eq!(
            crate::i18n::text("appearance.light_mode_theme"),
            "Light mode theme"
        );
        assert_eq!(
            crate::i18n::text("appearance.dark_mode_theme"),
            "Dark mode theme"
        );
        assert_eq!(
            crate::i18n::text("appearance.used_while_light"),
            "Used while Runner is light"
        );
        assert_eq!(
            crate::i18n::text("appearance.used_while_dark"),
            "Used while Runner is dark"
        );
        assert_eq!(crate::i18n::text("appearance.active_now"), "Active now");
    });
    crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        assert_eq!(crate::i18n::text("appearance.mode"), "模式");
        assert_eq!(
            crate::i18n::text("appearance.light_mode_theme"),
            "浅色模式主题"
        );
        assert_eq!(
            crate::i18n::text("appearance.dark_mode_theme"),
            "深色模式主题"
        );
        assert_eq!(
            crate::i18n::text("appearance.used_while_light"),
            "Runner 为浅色时使用"
        );
        assert_eq!(
            crate::i18n::text("appearance.used_while_dark"),
            "Runner 为深色时使用"
        );
        assert_eq!(crate::i18n::text("appearance.active_now"), "当前生效");
    });

    // Narrow windows and zoomed viewports keep both galleries as single-row horizontal sliders
    // without wrapping or truncating labels, and keep Mode controls plus gallery
    // title/Active-now pill/meta/step controls non-overlapping in EN and zh-CN.
    for locale in [
        crate::i18n::Locale::English,
        crate::i18n::Locale::SimplifiedChinese,
    ] {
        crate::i18n::testing::with_locale(locale, || {
            for (win_w, win_h, zoom) in [(960., 700., 1.0_f32), (1440., 900., 1.3_f32)] {
                window.simulate_resize(size(px(win_w), px(win_h)));
                host.update(&mut window, |root, window, cx| {
                    root.set_zoom(zoom, window, cx);
                    window.refresh();
                })
                .unwrap();
                window.run_until_parked();

                window.update(|window, _| {
                    let quads = window.painted_quads();
                    for (variant, border) in [
                        (ThemeVariant::RunnerLight, 1.),
                        (ThemeVariant::TokyoNight, 2.),
                    ] {
                        let sidebar = gpui::rgb(theme::colors_for(variant).sidebar).into();
                        let radius = px(8. * zoom - border).scale(window.scale_factor());
                        let corners = gpui::Corners {
                            top_left: radius,
                            bottom_left: radius,
                            ..Default::default()
                        };
                        assert!(
                            quads.iter().any(|quad| {
                                quad.background.as_solid() == Some(sidebar)
                                    && quad.corner_radii == corners
                            }),
                            "{variant:?} sidebar should follow the preview border at {zoom}×"
                        );
                    }
                });

                let light_gallery = window.debug_bounds("SETTINGS_LIGHT_THEME_GALLERY").unwrap();
                let light_title = window.debug_bounds("SETTINGS_LIGHT_THEME_TITLE").unwrap();
                let light_pill = window
                    .debug_bounds("SETTINGS_LIGHT_THEME_ACTIVE_PILL")
                    .unwrap();
                let light_meta = window.debug_bounds("SETTINGS_LIGHT_THEME_META").unwrap();
                let light_prev = window
                    .debug_bounds("SETTINGS_LIGHT_THEME_STEP_PREV")
                    .expect("narrow/zoomed light gallery should show step controls");
                let light_next = window
                    .debug_bounds("SETTINGS_LIGHT_THEME_STEP_NEXT")
                    .expect("narrow/zoomed light gallery should show step controls");
                assert!(
                    light_title.right() < light_pill.left()
                        && light_pill.right() < light_meta.left()
                        && light_meta.right() < light_prev.left()
                        && light_prev.right() < light_next.left()
                        && light_next.right() <= light_gallery.right(),
                    "{locale:?} {win_w}x{win_h}@{zoom}: {light_title:?} {light_pill:?} {light_meta:?} {light_prev:?} {light_next:?} in {light_gallery:?}"
                );
                let mode_track = window.debug_bounds("SETTINGS_THEME_MODE").unwrap();
                assert!(
                    mode_track.right() <= light_gallery.right(),
                    "{locale:?} {win_w}x{win_h}@{zoom}: mode track {mode_track:?} overflowed {light_gallery:?}"
                );

                for (mode_tag, prev_sel, next_sel, keys) in [
                    (
                        "LIGHT",
                        "SETTINGS_LIGHT_THEME_STEP_PREV",
                        "SETTINGS_LIGHT_THEME_STEP_NEXT",
                        LightTheme::ALL
                            .into_iter()
                            .map(|choice| (choice.key(), choice.label()))
                            .collect::<Vec<_>>(),
                    ),
                    (
                        "DARK",
                        "SETTINGS_DARK_THEME_STEP_PREV",
                        "SETTINGS_DARK_THEME_STEP_NEXT",
                        DarkTheme::ALL
                            .into_iter()
                            .map(|choice| (choice.key(), choice.label()))
                            .collect::<Vec<_>>(),
                    ),
                ] {
                    assert!(
                        window.debug_bounds(prev_sel).is_some()
                            && window.debug_bounds(next_sel).is_some(),
                        "{win_w}x{win_h}@{zoom} {mode_tag}: expected overflow step buttons"
                    );
                    let first_card = window
                        .debug_bounds(static_selector(format!(
                            "APPEARANCE_{mode_tag}_THEME_{}",
                            keys[0].0
                        )))
                        .unwrap();
                    assert!(
                        (f32::from(first_card.size.width) - 144. * zoom).abs() < 2.0,
                        "{win_w}x{win_h}@{zoom} {mode_tag}: expected {:?} card width, got {:?}",
                        144. * zoom,
                        first_card.size.width
                    );
                    let expected_top = first_card.top();
                    let mut prev_right = first_card.left();
                    for (key, label_text) in &keys {
                        let card = window
                            .debug_bounds(static_selector(format!(
                                "APPEARANCE_{mode_tag}_THEME_{key}"
                            )))
                            .unwrap();
                        assert!(card.left() >= prev_right, "{key}: {card:?} {prev_right:?}");
                        assert!(
                            (f32::from(card.top()) - f32::from(expected_top)).abs() < 1.5,
                            "{win_w}x{win_h}@{zoom} {key}: wrapped onto another row: top {:?} vs {expected_top:?}",
                            card.top()
                        );
                        assert!(
                            (f32::from(card.size.width) - f32::from(first_card.size.width)).abs()
                                < 1.5,
                            "{key}: card width {:?} stretched vs {:?}",
                            card.size.width,
                            first_card.size.width
                        );
                        prev_right = card.right();

                        let label_bounds = window
                            .debug_bounds(static_selector(format!("APPEARANCE_THEME_LABEL_{key}")))
                            .unwrap();
                        assert!(
                            label_bounds.size.height <= px(22. * zoom),
                            "label wrapped at {win_w}x{win_h}@{zoom}: {key} {label_bounds:?}"
                        );
                        let shaped_width = shaped_ui_text_width(&mut window, label_text);
                        assert!(
                            shaped_width <= label_bounds.size.width,
                            "{label_text} truncated at {win_w}x{win_h}@{zoom}: needed {shaped_width:?}, got {:?}",
                            label_bounds.size.width
                        );
                    }
                }
            }
        });
    }
    window.simulate_resize(size(px(1440.), px(900.)));
    host.update(&mut window, |root, window, cx| {
        root.set_zoom(1.0, window, cx);
    })
    .unwrap();
    window.run_until_parked();

    // Terminal settings no longer has the Colors section.
    host.update(&mut window, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Terminal, window, cx);
    })
    .unwrap();
    window.run_until_parked();
    assert!(window
        .debug_bounds("SETTINGS_LIGHT_THEME_GALLERY")
        .is_none());
    assert!(window.debug_bounds("SETTINGS_DARK_THEME_GALLERY").is_none());
    assert!(window.debug_bounds("SETTINGS_APP_PALETTE").is_none());
    assert!(window.debug_bounds("SETTINGS_TERMINAL_COLORS").is_none());
    let sections = [
        "SETTINGS_TERMINAL_TEXT",
        "SETTINGS_TERMINAL_CURSOR",
        "SETTINGS_TERMINAL_KEYBOARD",
        "SETTINGS_TERMINAL_SCROLLBACK",
    ];
    let tops = sections
        .iter()
        .filter_map(|selector| window.debug_bounds(selector).map(|bounds| bounds.top()))
        .collect::<Vec<_>>();
    assert_eq!(
        window.debug_bounds("SETTINGS_TERMINAL_KEYBOARD").is_some(),
        cfg!(target_os = "macos")
    );
    assert_eq!(tops.len(), if cfg!(target_os = "macos") { 4 } else { 3 });
    assert!(tops.is_sorted(), "{tops:?}");
    assert!(window.debug_bounds("SETTINGS_OPTION_AS_META").is_some() == cfg!(target_os = "macos"));
    let pane = window.debug_bounds("SETTINGS_TERMINAL_PANE").unwrap();
    let font = window.debug_bounds("SETTINGS_TERMINAL_FONT").unwrap();
    assert!(
        font.top() >= pane.top() && font.bottom() <= pane.bottom(),
        "{pane:?} {font:?}"
    );
    let fallback = window
        .debug_bounds("SETTINGS_TERMINAL_FALLBACK_FONTS")
        .unwrap();
    assert!(
        fallback.top() >= font.bottom(),
        "the fallback fonts row sits below the primary font: {font:?} {fallback:?}"
    );
}

#[test]
fn terminal_fallback_add_options_sort_filter_and_exclude_primary_and_selected() {
    use crate::terminal::fonts::{FontFamilies, FontFamilyCache, BUNDLED_FONT};

    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let cx = gpui::TestAppContext::single();
        cx.update(|cx| {
            let primary = TerminalFontFamily::new("Menlo");
            // Before the font cache loads, no unverified families are offered.
            assert!(terminal_fallback_add_options(&primary, &[], cx).is_empty());

            FontFamilyCache::set_for_test(
                Some(FontFamilies {
                    all: vec![
                        BUNDLED_FONT.to_owned(),
                        crate::terminal::fonts::BUNDLED_UI_FONT.to_owned(),
                        ".AppleSystemUIFont".to_owned(),
                        ".PingFang SC".to_owned(),
                        "PingFang SC".to_owned(),
                        "PingFang HK".to_owned(),
                        "Menlo".to_owned(),
                        "SF Mono".to_owned(),
                        "zebra Sans".to_owned(),
                        "Songti SC".to_owned(),
                        "Songti SC".to_owned(),
                        "Alpha Serif".to_owned(),
                        "Kaiti SC".to_owned(),
                    ],
                    monospace: vec!["Menlo".to_owned(), "SF Mono".to_owned()],
                }),
                cx,
            );

            let options = terminal_fallback_add_options(&primary, &["Songti SC".to_owned()], cx);
            let mut expected = vec!["Alpha Serif"];
            if !cfg!(any(target_os = "macos", windows)) {
                expected.push(crate::terminal::fonts::BUNDLED_UI_FONT);
            }
            expected.push("Kaiti SC");
            if !cfg!(target_os = "macos") {
                expected.extend(["PingFang HK", "PingFang SC"]);
            }
            expected.extend(["SF Mono", "zebra Sans"]);
            assert_eq!(
                options
                    .iter()
                    .map(|option| option.value.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(options[0].section_text().as_deref(), Some("Installed"));
            assert!(!options.iter().any(|o| o.value == "Menlo"));
            assert!(!options.iter().any(|o| o.value == "Songti SC"));
            assert!(!options.iter().any(|o| o.value == BUNDLED_FONT));
            assert!(!options.iter().any(|o| o.value.starts_with('.')));

            // Changing primary excludes the new primary and makes the old primary available.
            let next_primary = TerminalFontFamily::new("SF Mono");
            let updated = terminal_fallback_add_options(&next_primary, &[], cx);
            assert!(updated.iter().any(|o| o.value == "Menlo"));
            assert!(!updated.iter().any(|o| o.value == "SF Mono"));
            assert!(updated.iter().any(|o| o.value == "Songti SC"));
        });
    });

    // Drop target index calculation rejects self and adjacent no-ops and resolves moves.
    let order: Vec<String> = ["A", "B", "C", "D"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(terminal_fallback_drop_index(&order, "B", "B", false), None);
    assert_eq!(terminal_fallback_drop_index(&order, "B", "A", true), None);
    assert_eq!(terminal_fallback_drop_index(&order, "B", "C", false), None);
    assert_eq!(
        terminal_fallback_drop_index(&order, "B", "A", false),
        Some(0)
    );
    assert_eq!(
        terminal_fallback_drop_index(&order, "B", "C", true),
        Some(2)
    );
    assert_eq!(
        terminal_fallback_drop_index(&order, "B", "D", true),
        Some(3)
    );
    assert_eq!(
        terminal_fallback_drop_index(&order, "D", "A", false),
        Some(0)
    );
}

#[test]
fn terminal_fallback_fonts_popover_add_remove_collapse_cap_and_themes() {
    use crate::terminal::fonts::{FontFamilies, FontFamilyCache, BUNDLED_FONT};
    use crate::theme::ThemeVariant;
    use crate::theme_snapshot::{assert_fill_color, ThemeGuard};

    let _theme = ThemeGuard::new();
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = gpui::TestAppContext::single();
        let long_family = "Very Long Custom Fallback Font Family Name That Must Truncate Cleanly";
        cx.update(|cx| {
            FontFamilyCache::set_for_test(
                Some(FontFamilies {
                    all: vec![
                        BUNDLED_FONT.to_owned(),
                        "Menlo".to_owned(),
                        "Songti SC".to_owned(),
                        "Kaiti SC".to_owned(),
                        "Hiragino Sans".to_owned(),
                        "Apple SD Gothic Neo".to_owned(),
                        "Noto Serif".to_owned(),
                        "Georgia".to_owned(),
                        "Helvetica Neue".to_owned(),
                        "STHeiti".to_owned(),
                        long_family.to_owned(),
                    ],
                    monospace: vec!["Menlo".to_owned()],
                }),
                cx,
            );
        });
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let host = cx.add_window(|window, cx| {
            NativeRoot::new(
                "terminal-fallback-fonts".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            )
        });
        let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(1440.), px(900.)));
        host.update(&mut visual, |root, window, cx| {
            root.enter_settings_pane(SettingsPane::Terminal, window, cx);
        })
        .unwrap();
        visual.run_until_parked();

        // Empty state: + Add font visible, no chips container or count badge.
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_FONTS")
            .is_some());
        let add_bounds = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_ADD")
            .unwrap();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIPS")
            .is_none());
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_COUNT")
            .is_none());

        // Clicking + Add font opens the searchable popover; Escape closes it
        // without leaving Settings or mutating the list.
        visual.simulate_click(add_bounds.center(), Default::default());
        visual.run_until_parked();
        host.read_with(&visual, |root, cx| {
            assert!(root.settings_page.terminal_fallback_add.read(cx).is_open());
        })
        .unwrap();
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        host.read_with(&visual, |root, cx| {
            assert_eq!(root.route, AppRoute::Settings);
            assert!(!root.settings_page.terminal_fallback_add.read(cx).is_open());
            assert!(root.settings(cx).terminal_fallback_font_families.is_empty());
        })
        .unwrap();

        // Opening + Add font, filtering via search, and pressing Enter appends
        // the family cleanly with no re-entrancy panic and excludes it from options.
        visual.simulate_click(add_bounds.center(), Default::default());
        visual.run_until_parked();
        visual.simulate_input("Songti");
        visual.run_until_parked();
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();
        host.read_with(&visual, |root, cx| {
            assert_eq!(
                root.settings(cx).terminal_fallback_font_families,
                vec!["Songti SC"]
            );
            let add = root.settings_page.terminal_fallback_add.read(cx);
            assert!(!add.is_open());
            assert!(!add.options().iter().any(|o| o.value == "Songti SC"));
        })
        .unwrap();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:0")
            .is_some());

        // Verify chip surface fill in both dark (Carbon) and light (RunnerLight) themes.
        for variant in [ThemeVariant::Carbon, ThemeVariant::RunnerLight] {
            theme::set_active_variant(variant);
            host.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
            visual.run_until_parked();
            assert_fill_color(
                &mut visual,
                "SETTINGS_TERMINAL_FALLBACK_CHIP:0",
                Some(theme::raised()),
            );
        }
        theme::set_active_variant(ThemeVariant::Carbon);

        // Long family name truncates at max-w 220px, and missing saved families
        // display the `Not installed` tag while staying removable via ×.
        store.update(&mut visual, |store, cx| {
            store.update_settings(
                |s| {
                    s.terminal_fallback_font_families =
                        vec![long_family.to_owned(), "Gone Saved Fallback".to_owned()];
                    true
                },
                true,
                cx,
            );
        });
        visual.run_until_parked();
        let long_name_bounds = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_NAME:0")
            .unwrap();
        assert!(
            long_name_bounds.size.width <= px(221.),
            "long family name must truncate at 220px: {long_name_bounds:?}"
        );
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_MISSING:0")
            .is_none());
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_MISSING:1")
            .is_some());

        // Clicking the chip remove button removes only that entry; removing the
        // last entry restores the empty state.
        let remove_missing = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_REMOVE:1")
            .unwrap();
        visual.simulate_click(remove_missing.center(), Default::default());
        visual.run_until_parked();
        host.read_with(&visual, |root, cx| {
            assert_eq!(
                root.settings(cx).terminal_fallback_font_families,
                vec![long_family]
            );
        })
        .unwrap();
        let remove_last = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_REMOVE:0")
            .unwrap();
        visual.simulate_click(remove_last.center(), Default::default());
        visual.run_until_parked();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIPS")
            .is_none());

        // A2 collapse/expand + 8-font cap lifecycle.
        let six = [
            "Songti SC",
            "Kaiti SC",
            "Hiragino Sans",
            "Apple SD Gothic Neo",
            "Noto Serif",
            "Georgia",
        ];
        host.update(&mut visual, |root, window, cx| {
            for font in six {
                root.apply_settings_selection(
                    SettingsSelection::TerminalFallbackAdd,
                    font,
                    window,
                    cx,
                );
            }
        })
        .unwrap();
        visual.run_until_parked();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:5")
            .is_some());
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_COUNT")
            .is_none());
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_MORE")
            .is_none());
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_LESS")
            .is_none());
        host.read_with(&visual, |root, cx| {
            assert!(!root
                .settings_page
                .terminal_fallback_add
                .read(cx)
                .is_disabled());
        })
        .unwrap();

        // Adding 7th auto-expands, shows count badge and Show less.
        host.update(&mut visual, |root, window, cx| {
            root.apply_settings_selection(
                SettingsSelection::TerminalFallbackAdd,
                "Helvetica Neue",
                window,
                cx,
            );
        })
        .unwrap();
        visual.run_until_parked();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_COUNT")
            .is_some());
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:6")
            .is_some());
        let less = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_LESS")
            .unwrap();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_MORE")
            .is_none());

        // Clicking Show less folds 7th behind +1 more.
        visual.simulate_click(less.center(), Default::default());
        visual.run_until_parked();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:5")
            .is_some());
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:6")
            .is_none());
        let more = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_MORE")
            .unwrap();
        visual.simulate_click(more.center(), Default::default());
        visual.run_until_parked();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:6")
            .is_some());
        let less = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_LESS")
            .unwrap();
        visual.simulate_click(less.center(), Default::default());
        visual.run_until_parked();

        // Adding 8th while collapsed auto-expands, disables + Add font, and shows localized tooltip.
        host.update(&mut visual, |root, window, cx| {
            root.apply_settings_selection(
                SettingsSelection::TerminalFallbackAdd,
                "STHeiti",
                window,
                cx,
            );
        })
        .unwrap();
        visual.run_until_parked();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:7")
            .is_some());
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_LESS")
            .is_some());
        host.read_with(&visual, |root, cx| {
            let add = root.settings_page.terminal_fallback_add.read(cx);
            assert!(add.is_disabled());
            assert_eq!(
                add.disabled_tooltip_text().as_deref(),
                Some("Up to 8 fallback fonts")
            );
        })
        .unwrap();
        crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
            host.read_with(&visual, |root, cx| {
                assert_eq!(
                    root.settings_page
                        .terminal_fallback_add
                        .read(cx)
                        .disabled_tooltip_text()
                        .as_deref(),
                    Some("最多添加 8 个回退字体")
                );
            })
            .unwrap();
        });

        // Removing back down to 6 resets expanded state, hides count/toggle, and re-enables + Add font.
        for _ in 0..2 {
            let remove = visual
                .debug_bounds("SETTINGS_TERMINAL_FALLBACK_REMOVE:0")
                .unwrap();
            visual.simulate_click(remove.center(), Default::default());
            visual.run_until_parked();
        }
        host.read_with(&visual, |root, cx| {
            assert_eq!(root.settings(cx).terminal_fallback_font_families.len(), 6);
            assert!(!root.settings_page.terminal_fallback_fonts.expanded);
            assert!(!root
                .settings_page
                .terminal_fallback_add
                .read(cx)
                .is_disabled());
        })
        .unwrap();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_COUNT")
            .is_none());
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_MORE")
            .is_none());
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_LESS")
            .is_none());
    });
}

#[test]
fn terminal_fallback_fonts_drag_reorder_wraps_auto_expands_and_cancels() {
    use crate::terminal::fonts::{FontFamilies, FontFamilyCache, BUNDLED_FONT};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = gpui::TestAppContext::single();
        let initial = vec![
            "Songti SC".to_owned(),
            "Kaiti SC".to_owned(),
            "Hiragino Sans".to_owned(),
            "Apple SD Gothic Neo".to_owned(),
            "Noto Serif".to_owned(),
            "Georgia".to_owned(),
            "Helvetica Neue".to_owned(),
        ];
        cx.update(|cx| {
            let mut all = vec![BUNDLED_FONT.to_owned(), "Menlo".to_owned()];
            all.extend(initial.clone());
            FontFamilyCache::set_for_test(
                Some(FontFamilies {
                    all,
                    monospace: vec!["Menlo".to_owned()],
                }),
                cx,
            );
        });
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        store.update(&mut cx, |store, _| {
            store.settings.terminal_fallback_font_families = initial.clone();
        });
        let host = cx.add_window(|window, cx| {
            NativeRoot::new(
                "terminal-fallback-drag".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            )
        });
        let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
        // Narrow viewport forces the 6–7 chips to wrap across multiple rows.
        visual.simulate_resize(size(px(680.), px(900.)));
        host.update(&mut visual, |root, window, cx| {
            root.enter_settings_pane(SettingsPane::Terminal, window, cx);
        })
        .unwrap();
        visual.run_until_parked();

        // Starts collapsed with 6 visible chips wrapping across multiple rows + `+1 more`.
        let chip0 = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:0")
            .unwrap();
        let chip5 = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:5")
            .unwrap();
        assert!(
            chip5.top() > chip0.top(),
            "narrow viewport must wrap chips onto multiple rows: {chip0:?} {chip5:?}"
        );
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:6")
            .is_none());
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_MORE")
            .is_some());

        // Starting a drag on a collapsed 7-font list auto-expands all 7 chips,
        // then dropping onto the right half of chip 6 moves Songti SC to the end.
        let start = chip0.center();
        let moved = gpui::point(start.x + px(10.), start.y);
        visual.simulate_mouse_move(start, None, Default::default());
        visual.simulate_mouse_down(start, gpui::MouseButton::Left, Default::default());
        visual.run_until_parked();
        visual.simulate_mouse_move(moved, Some(gpui::MouseButton::Left), Default::default());
        visual.run_until_parked();
        host.read_with(&visual, |root, cx| {
            assert!(cx.has_active_drag(), "dragging chip 0 must start GPUI drag");
            assert!(root.settings_page.terminal_fallback_fonts.expanded);
            assert_eq!(
                root.settings_page
                    .terminal_fallback_fonts
                    .dragged
                    .as_deref(),
                Some("Songti SC")
            );
        })
        .unwrap();
        let chip6 = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:6")
            .expect("starting drag must auto-expand hidden 7th chip");
        let after_chip6 = gpui::point(chip6.right() - px(8.), chip6.center().y);
        visual.simulate_mouse_move(
            after_chip6,
            Some(gpui::MouseButton::Left),
            Default::default(),
        );
        visual.run_until_parked();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_DROP_AFTER")
            .is_some());
        visual.simulate_mouse_up(after_chip6, gpui::MouseButton::Left, Default::default());
        visual.run_until_parked();
        let after_forward = store.read_with(&visual, |store, _| {
            store.settings.terminal_fallback_font_families.clone()
        });
        assert_eq!(
            after_forward,
            vec![
                "Kaiti SC",
                "Hiragino Sans",
                "Apple SD Gothic Neo",
                "Noto Serif",
                "Georgia",
                "Helvetica Neue",
                "Songti SC",
            ]
        );

        // Reverse drag across wrapped rows: drag Songti SC (now chip 6) back
        // onto the left half of chip 0 (Kaiti SC) -> returns to index 0.
        let chip6_now = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:6")
            .unwrap();
        let chip0_now = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:0")
            .unwrap();
        let rev_start = chip6_now.center();
        let rev_moved = gpui::point(rev_start.x - px(10.), rev_start.y);
        let before_chip0 = gpui::point(chip0_now.left() + px(8.), chip0_now.center().y);
        visual.simulate_mouse_down(rev_start, gpui::MouseButton::Left, Default::default());
        visual.run_until_parked();
        visual.simulate_mouse_move(rev_moved, Some(gpui::MouseButton::Left), Default::default());
        visual.run_until_parked();
        visual.simulate_mouse_move(
            before_chip0,
            Some(gpui::MouseButton::Left),
            Default::default(),
        );
        visual.run_until_parked();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_DROP_BEFORE")
            .is_some());
        visual.simulate_mouse_up(before_chip0, gpui::MouseButton::Left, Default::default());
        visual.run_until_parked();
        assert_eq!(
            store.read_with(&visual, |store, _| {
                store.settings.terminal_fallback_font_families.clone()
            }),
            initial
        );

        // Dragging outside the chips container clears drop_target and cancels on mouse-up.
        let chips_box = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIPS")
            .unwrap();
        let c0 = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:0")
            .unwrap();
        let c2 = visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:2")
            .unwrap();
        let outside = gpui::point(chips_box.center().x, chips_box.bottom() + px(80.));
        visual.simulate_mouse_down(c0.center(), gpui::MouseButton::Left, Default::default());
        visual.run_until_parked();
        visual.simulate_mouse_move(
            gpui::point(c0.center().x + px(10.), c0.center().y),
            Some(gpui::MouseButton::Left),
            Default::default(),
        );
        visual.run_until_parked();
        visual.simulate_mouse_move(
            gpui::point(c2.right() - px(8.), c2.center().y),
            Some(gpui::MouseButton::Left),
            Default::default(),
        );
        visual.run_until_parked();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_DROP_AFTER")
            .is_some());
        visual.simulate_mouse_move(outside, Some(gpui::MouseButton::Left), Default::default());
        visual.run_until_parked();
        assert!(visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_DROP_AFTER")
            .is_none());
        visual.simulate_mouse_up(outside, gpui::MouseButton::Left, Default::default());
        visual.run_until_parked();
        host.read_with(&visual, |root, cx| {
            assert_eq!(root.settings(cx).terminal_fallback_font_families, initial);
            assert!(root.settings_page.terminal_fallback_fonts.dragged.is_none());
        })
        .unwrap();

        // Pressing Escape mid-drag cancels the drag without leaving Settings or reordering.
        visual.simulate_mouse_down(c0.center(), gpui::MouseButton::Left, Default::default());
        visual.run_until_parked();
        visual.simulate_mouse_move(
            gpui::point(c2.right() - px(8.), c2.center().y),
            Some(gpui::MouseButton::Left),
            Default::default(),
        );
        visual.run_until_parked();
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        host.read_with(&visual, |root, cx| {
            assert_eq!(root.route, AppRoute::Settings);
            assert!(!cx.has_active_drag());
            assert!(root.settings_page.terminal_fallback_fonts.dragged.is_none());
            assert_eq!(root.settings(cx).terminal_fallback_font_families, initial);
        })
        .unwrap();
    });
}

#[test]
fn terminal_fallback_fonts_sync_across_windows_and_track_font_cache_and_missing_families() {
    use crate::terminal::fonts::{FontFamilies, FontFamilyCache, BUNDLED_FONT};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = gpui::TestAppContext::single();
        cx.update(|cx| {
            FontFamilyCache::set_for_test(None, cx);
        });
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        store.update(&mut cx, |store, _| {
            store.settings.terminal_font_family = TerminalFontFamily::new("Menlo");
            store.settings.terminal_fallback_font_families = vec![
                "Gone Fallback".to_owned(),
                "Menlo".to_owned(),
                "Songti SC".to_owned(),
            ];
        });
        let open_window = |label: &'static str, cx: &mut gpui::TestAppContext| {
            let store = store.clone();
            let logs = temp.path().join(label);
            let host = cx.add_window(move |window, cx| {
                NativeRoot::new(label.into(), logs, None, None, store, window, cx)
            });
            let visual = gpui::VisualTestContext::from_window(host.into(), cx);
            visual.simulate_resize(size(px(1440.), px(900.)));
            visual.run_until_parked();
            (host, visual)
        };
        let (here, mut here_visual) = open_window("fallback-here", &mut cx);
        let (there, mut there_visual) = open_window("fallback-there", &mut cx);
        for (host, visual) in [(&here, &mut here_visual), (&there, &mut there_visual)] {
            host.update(visual, |root, window, cx| {
                root.enter_settings_pane(SettingsPane::Terminal, window, cx);
            })
            .unwrap();
            visual.run_until_parked();
        }

        // Before the font cache loads, chips stay rendered without false Not installed
        // tags and terminals resolve to BUNDLED_FONT without unverified fallbacks.
        for (host, visual) in [(&here, &mut here_visual), (&there, &mut there_visual)] {
            assert!(visual
                .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:0")
                .is_some());
            assert!(visual
                .debug_bounds("SETTINGS_TERMINAL_FALLBACK_MISSING:0")
                .is_none());
            let style = host
                .read_with(visual, |root, cx| root.terminal_style(cx))
                .unwrap();
            assert_eq!(style.font.family.as_ref(), BUNDLED_FONT);
            assert!(style.icon_font.is_none());
        }

        // Loading the font cache marks Gone Fallback Not installed in both windows,
        // skips Gone Fallback and Menlo (primary) without stopping Songti SC,
        // omits BUNDLED_FONT in ordinary text, and activates icon_font.
        cx.update(|cx| {
            FontFamilyCache::set_for_test(
                Some(FontFamilies {
                    all: vec![
                        BUNDLED_FONT.to_owned(),
                        "Menlo".to_owned(),
                        "SF Mono".to_owned(),
                        "Songti SC".to_owned(),
                        "Kaiti SC".to_owned(),
                        "PingFang SC".to_owned(),
                    ],
                    monospace: vec!["Menlo".to_owned(), "SF Mono".to_owned()],
                }),
                cx,
            );
        });
        here_visual.run_until_parked();
        there_visual.run_until_parked();

        for (host, visual) in [(&here, &mut here_visual), (&there, &mut there_visual)] {
            assert!(visual
                .debug_bounds("SETTINGS_TERMINAL_FALLBACK_MISSING:0")
                .is_some());
            assert!(visual
                .debug_bounds("SETTINGS_TERMINAL_FALLBACK_MISSING:2")
                .is_none());
            let style = host
                .read_with(visual, |root, cx| root.terminal_style(cx))
                .unwrap();
            assert_eq!(style.font.family.as_ref(), "Menlo");
            let text_fallbacks = style.font.fallbacks.unwrap();
            assert_eq!(text_fallbacks.fallback_list()[0], "Songti SC");
            assert!(!text_fallbacks
                .fallback_list()
                .iter()
                .any(|name| name == "Gone Fallback" || name == "Menlo" || name == BUNDLED_FONT));
            let icon = style
                .icon_font
                .expect("custom primary must provide icon_font");
            assert_eq!(icon.family.as_ref(), "Menlo");
            let icon_fb = icon.fallbacks.unwrap();
            assert_eq!(icon_fb.fallback_list()[0], BUNDLED_FONT);
            assert_eq!(icon_fb.fallback_list()[1], "Songti SC");
        }

        // Adding Kaiti SC in window 1 propagates to window 2's chips, add options,
        // and live terminal style while leaving Files untouched.
        here.update(&mut here_visual, |root, window, cx| {
            root.apply_settings_selection(
                SettingsSelection::TerminalFallbackAdd,
                "Kaiti SC",
                window,
                cx,
            );
        })
        .unwrap();
        here_visual.run_until_parked();
        there_visual.run_until_parked();

        let (there_add_has_kaiti, there_style, there_files) = there
            .read_with(&there_visual, |root, cx| {
                (
                    root.settings_page
                        .terminal_fallback_add
                        .read(cx)
                        .options()
                        .iter()
                        .any(|o| o.value == "Kaiti SC"),
                    root.terminal_style(cx),
                    root.settings(cx).files_font(cx),
                )
            })
            .unwrap();
        assert!(!there_add_has_kaiti);
        assert!(there_visual
            .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIP:3")
            .is_some());
        assert_eq!(
            there_style.font.fallbacks.unwrap().fallback_list()[..2],
            ["Songti SC", "Kaiti SC"]
        );
        assert_eq!(
            there_style
                .icon_font
                .unwrap()
                .fallbacks
                .unwrap()
                .fallback_list()[..3],
            [BUNDLED_FONT, "Songti SC", "Kaiti SC"]
        );
        assert!(!there_files
            .fallbacks
            .unwrap()
            .fallback_list()
            .iter()
            .any(|name| name == "Songti SC" || name == "Kaiti SC"));

        // Reordering Kaiti SC ahead of Songti SC in window 1 updates window 2's
        // resolved text and icon fallback chains immediately.
        here.update(&mut here_visual, |root, _, cx| {
            root.update_app_settings(cx, true, |settings| {
                settings.move_terminal_fallback_font("Kaiti SC", 0)
            });
        })
        .unwrap();
        here_visual.run_until_parked();
        there_visual.run_until_parked();

        let there_style = there
            .read_with(&there_visual, |root, cx| root.terminal_style(cx))
            .unwrap();
        assert_eq!(
            there_style.font.fallbacks.unwrap().fallback_list()[..2],
            ["Kaiti SC", "Songti SC"]
        );
        assert_eq!(
            there_style
                .icon_font
                .unwrap()
                .fallbacks
                .unwrap()
                .fallback_list()[..3],
            [BUNDLED_FONT, "Kaiti SC", "Songti SC"]
        );

        // Switching primary to SF Mono preserves the existing "Menlo" fallback chip
        // on disk and now activates Menlo in the fallback chain of both windows.
        here.update(&mut here_visual, |root, window, cx| {
            root.apply_settings_selection(SettingsSelection::TerminalFont, "SF Mono", window, cx);
        })
        .unwrap();
        here_visual.run_until_parked();
        there_visual.run_until_parked();
        let there_style = there
            .read_with(&there_visual, |root, cx| root.terminal_style(cx))
            .unwrap();
        assert_eq!(there_style.font.family.as_ref(), "SF Mono");
        assert_eq!(
            there_style.font.fallbacks.unwrap().fallback_list()[..3],
            ["Kaiti SC", "Menlo", "Songti SC"]
        );

        // Removing all entries in window 1 clears both windows while keeping SF Mono's
        // icon_font active and omitting BUNDLED_FONT from ordinary text.
        for family in ["Kaiti SC", "Gone Fallback", "Menlo", "Songti SC"] {
            here.update(&mut here_visual, |root, _, cx| {
                root.remove_terminal_fallback_font(family, cx);
            })
            .unwrap();
        }
        here_visual.run_until_parked();
        there_visual.run_until_parked();

        for (host, visual) in [(&here, &mut here_visual), (&there, &mut there_visual)] {
            assert!(visual
                .debug_bounds("SETTINGS_TERMINAL_FALLBACK_CHIPS")
                .is_none());
            let (saved, style) = host
                .read_with(visual, |root, cx| {
                    (
                        root.settings(cx).terminal_fallback_font_families.clone(),
                        root.terminal_style(cx),
                    )
                })
                .unwrap();
            assert!(saved.is_empty());
            assert_eq!(style.font.family.as_ref(), "SF Mono");
            let text_fb = style.font.fallbacks.unwrap();
            assert!(!text_fb
                .fallback_list()
                .iter()
                .any(|name| name == "Songti SC" || name == "Kaiti SC" || name == BUNDLED_FONT));
            let icon = style.icon_font.unwrap();
            assert_eq!(icon.family.as_ref(), "SF Mono");
            assert_eq!(icon.fallbacks.unwrap().fallback_list()[0], BUNDLED_FONT);
        }
    });
}

#[test]
fn settings_routes_fall_back_to_general() {
    assert_eq!(SettingsPane::from_route(None), SettingsPane::General);
    assert_eq!(
        SettingsPane::from_route(Some("account")),
        SettingsPane::Account
    );
    assert_eq!(SettingsPane::Account.key(), "account");
    assert_eq!(SettingsPane::Account.icon(), "user-round.svg");
    assert_eq!(
        SettingsPane::from_route(Some("appearance")),
        SettingsPane::Appearance
    );
    assert_eq!(
        SettingsPane::from_route(Some("sidebar")),
        SettingsPane::Sidebar
    );
    assert_eq!(SettingsPane::Sidebar.key(), "sidebar");
    assert_eq!(SettingsPane::Sidebar.icon(), "panel-left-open.svg");
    assert_eq!(
        SettingsPane::from_route(Some("not-a-pane")),
        SettingsPane::General
    );
    assert_eq!(
        SettingsPane::from_route(Some("missions")),
        SettingsPane::General
    );
    assert_eq!(
        SettingsPane::from_route(Some("notifications")),
        SettingsPane::Notifications
    );
    assert_eq!(SettingsPane::Notifications.key(), "notifications");
    assert_eq!(SettingsPane::Notifications.icon(), "bell.svg");
}

#[test]
fn nav_search_filters_labels_and_removes_empty_groups() {
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let all = filtered_nav_groups("");
        assert_eq!(
            all.iter().map(|(label, _)| *label).collect::<Vec<_>>(),
            ["App", "Panes", "Remote", "Integrations", "System"]
        );
        assert_eq!(all.iter().map(|(_, panes)| panes.len()).sum::<usize>(), 15);
        assert_eq!(
            all[0],
            (
                "App",
                vec![
                    SettingsPane::General,
                    SettingsPane::Appearance,
                    SettingsPane::Sidebar,
                    SettingsPane::Notifications,
                    SettingsPane::Terminal,
                    SettingsPane::Shortcuts,
                    SettingsPane::Archived,
                ],
            )
        );
        assert_eq!(all[1], ("Panes", vec![SettingsPane::Files]));

        for query in [
            "panes",
            "enable files",
            "files",
            "file tree",
            "changes",
            "diff layout",
            "unified",
            "split",
        ] {
            assert_eq!(
                filtered_nav_groups(query),
                vec![("Panes", vec![SettingsPane::Files])],
                "{query}"
            );
        }
        assert_eq!(
            filtered_nav_groups("views"),
            vec![
                ("App", vec![SettingsPane::Sidebar]),
                ("Panes", vec![SettingsPane::Files]),
            ]
        );
        assert_eq!(
            SettingsPane::from_route(Some("side-panel")),
            SettingsPane::Files,
            "legacy side-panel settings links route to Files"
        );
        assert_eq!(SettingsPane::from_route(Some("files")), SettingsPane::Files);
        assert_eq!(all[2], ("Remote", vec![SettingsPane::Remote]));
        assert_eq!(
            all[3],
            (
                "Integrations",
                vec![SettingsPane::Agents, SettingsPane::Usage]
            )
        );
        assert_eq!(
            all[4],
            (
                "System",
                vec![
                    SettingsPane::Account,
                    SettingsPane::Privacy,
                    SettingsPane::Updates,
                    SettingsPane::About,
                ]
            )
        );
        assert_eq!(
            filtered_nav_groups("remote"),
            vec![("Remote", vec![SettingsPane::Remote])]
        );
        assert_eq!(
            filtered_nav_groups("account"),
            vec![("System", vec![SettingsPane::Account])]
        );
        assert_eq!(
            SettingsPane::from_route(Some("skills")),
            SettingsPane::Skills
        );
        assert_eq!(SettingsPane::from_route(Some("mcp")), SettingsPane::Mcp);
        assert_eq!(
            filtered_nav_groups("mcp"),
            vec![("Integrations", vec![SettingsPane::Mcp])]
        );
        assert_eq!(
            filtered_nav_groups("skills"),
            vec![("Integrations", vec![SettingsPane::Skills])]
        );

        let terminal = filtered_nav_groups("  TERM  ");
        assert_eq!(terminal, vec![("App", vec![SettingsPane::Terminal])]);
        for row in [
            "line height",
            "scrollback",
            "copy on select",
            "blink",
            "fallback",
            "fallback fonts",
            "add font",
        ] {
            assert_eq!(
                filtered_nav_groups(row),
                vec![("App", vec![SettingsPane::Terminal])],
                "{row}"
            );
        }
        for row in [
            "mode",
            "theme",
            "light theme",
            "dark theme",
            "light mode theme",
            "dark mode theme",
        ] {
            assert_eq!(
                filtered_nav_groups(row),
                vec![("App", vec![SettingsPane::Appearance])],
                "{row}"
            );
        }
        assert!(filtered_nav_groups("missions").is_empty());
        assert!(filtered_nav_groups("palette").is_empty());
        assert_eq!(
            filtered_nav_groups("option as meta").is_empty(),
            !cfg!(target_os = "macos")
        );

        let archived = filtered_nav_groups("archived");
        assert_eq!(archived, vec![("App", vec![SettingsPane::Archived])]);
        assert!(filtered_nav_groups("no such setting").is_empty());
        assert_eq!(
            filtered_nav_groups("updates"),
            vec![("System", vec![SettingsPane::Updates])]
        );
        assert_eq!(
            SettingsPane::from_route(Some("updates")),
            SettingsPane::Updates
        );
    });
    crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        let all_zh = filtered_nav_groups("");
        assert_eq!(
            all_zh.iter().map(|(label, _)| *label).collect::<Vec<_>>(),
            ["应用", "窗格", "远程", "集成", "系统"]
        );
        for row in [
            "窗格",
            "启用文件",
            "文件树",
            "更改",
            "差异布局",
            "统一",
            "并排",
        ] {
            assert_eq!(
                filtered_nav_groups(row),
                vec![("窗格", vec![SettingsPane::Files])],
                "{row}"
            );
        }
        assert_eq!(
            filtered_nav_groups("文件"),
            vec![
                ("应用", vec![SettingsPane::General]),
                ("窗格", vec![SettingsPane::Files]),
            ]
        );
        for row in [
            "模式",
            "主题",
            "浅色主题",
            "深色主题",
            "浅色模式主题",
            "深色模式主题",
        ] {
            assert_eq!(
                filtered_nav_groups(row),
                vec![("应用", vec![SettingsPane::Appearance])],
                "{row}"
            );
        }
        for row in ["回退", "回退字体", "添加字体"] {
            assert_eq!(
                filtered_nav_groups(row),
                vec![("应用", vec![SettingsPane::Terminal])],
                "{row}"
            );
        }
    });
}

#[test]
fn content_scrollbar_starts_below_the_drag_strip_at_the_window_edge() {
    use gpui::{point, size, Modifiers, Pixels, Point, Render, TestAppContext, VisualTestContext};

    use crate::app_settings::SIDEBAR_DEFAULT;

    const HEIGHT: f32 = 320.;
    // ScrollbarKind::App's track width, private to ui/scrollbar.rs.
    const GUTTER: f32 = 10.;

    struct ColumnHost {
        content_scroll: ScrollHandle,
        content_scrollbar: Entity<Scrollbar>,
    }
    impl Render for ColumnHost {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let zoom = f32::from(window.rem_size()) / 16.;
            div()
                .size_full()
                .flex()
                .child(div().flex_none().h_full().w(px(SIDEBAR_DEFAULT * zoom)))
                .child(settings_content_column(
                    (SETTINGS_DRAG_INSET > 0.).then(|| {
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(TITLEBAR_DRAG_HEIGHT * zoom))
                    }),
                    Some(
                        div()
                            .debug_selector(|| "TEST_SETTINGS_PANE".into())
                            .h(px(600. * zoom))
                            .into_any_element(),
                    ),
                    &self.content_scroll,
                    self.content_scrollbar.clone(),
                    zoom,
                    px(40. * zoom),
                    SETTINGS_CONTENT_MAX_WIDTH,
                ))
        }
    }

    let mut cx = TestAppContext::single();
    let host = cx.add_window(|_, cx| {
        let content_scroll = ScrollHandle::new();
        let owner = cx.entity_id();
        let content_scrollbar = cx.new(|_| Scrollbar::app(content_scroll.clone(), owner));
        ColumnHost {
            content_scroll,
            content_scrollbar,
        }
    });
    cx.run_until_parked();
    let mut window = VisualTestContext::from_window(host.into(), &cx);
    let scroll = host
        .update(&mut window, |host, _, _| host.content_scroll.clone())
        .unwrap();
    let near = |a: Pixels, b: Pixels| (f32::from(a) - f32::from(b)).abs() <= 0.5;

    for width in [1000., 2000.] {
        for rem in [16., 20.8] {
            let zoom = rem / 16.;
            let track_top = px(SETTINGS_DRAG_INSET * zoom);
            let content_top = px(SETTINGS_CONTENT_TOP * zoom);
            window.simulate_resize(size(px(width), px(HEIGHT)));
            scroll.set_offset(point(px(0.), px(0.)));
            host.update(&mut window, |_, window, _| {
                window.set_rem_size(px(rem));
                window.refresh();
            })
            .unwrap();
            window.run_until_parked();

            let track = window
                .debug_bounds("SETTINGS_CONTENT_SCROLLBAR_TRACK")
                .unwrap();
            let label = format!("{width}x{rem}: track {track:?}");

            assert!(near(track.right(), px(width)), "{label}");
            assert!(near(track.left(), px(SIDEBAR_DEFAULT * zoom)), "{label}");
            assert!(near(track.top(), track_top), "{label}");
            assert!(
                near(track.bottom(), px(HEIGHT - TITLEBAR_DRAG_HEIGHT * zoom)),
                "{label}"
            );
            let pane = window.debug_bounds("TEST_SETTINGS_PANE").unwrap();
            assert!(
                near(pane.top(), content_top),
                "{label}: pane {pane:?} content {content_top:?}"
            );

            let hit_strip = window.debug_bounds("SCROLLBAR_TRACK").unwrap();
            assert!(near(hit_strip.left(), px(width - GUTTER * zoom)), "{label}");
            assert!(near(hit_strip.right(), px(width)), "{label}");
            assert!(near(hit_strip.top(), track.top()), "{label}");
            assert!(near(hit_strip.bottom(), track.bottom()), "{label}");

            // Hover reveals the track before probing its clicks.
            let max = scroll.max_offset().y;
            assert!(max > px(0.), "{label}: the pane should overflow");
            let inside_left = px(width - GUTTER * zoom + 1.);
            let outside_left = px(width - GUTTER * zoom - 1.);
            let inside_right = px(width - 1.);
            let below_top = track.top() + px(1.);
            let bottom = track.bottom() - px(1.);
            let below_bottom = track.bottom() + px(1.);
            let mut click_from = |from: Pixels, at: Point<Pixels>| {
                scroll.set_offset(point(px(0.), from));
                host.update(&mut window, |_, window, _| window.refresh())
                    .unwrap();
                window.run_until_parked();
                window.simulate_mouse_move(at, None, Modifiers::default());
                window.simulate_click(at, Modifiers::default());
                scroll.offset().y
            };
            assert!(
                near(click_from(-max, point(inside_left, below_top)), px(0.)),
                "{label}: a click on the gutter's left edge should jump to the top"
            );
            assert!(
                near(click_from(-max, point(inside_right, below_top)), px(0.)),
                "{label}: a click on the gutter's right edge should jump to the top"
            );
            assert!(
                near(click_from(px(0.), point(inside_right, bottom)), -max),
                "{label}: a click at the track's bottom should jump to the bottom"
            );
            assert!(
                near(click_from(-max, point(outside_left, below_top)), -max),
                "{label}: a click left of the gutter should not scroll"
            );
            if SETTINGS_DRAG_INSET > 0. {
                assert!(
                    near(
                        click_from(-max, point(inside_right, track.top() - px(1.))),
                        -max
                    ),
                    "{label}: a click in the drag strip should not scroll"
                );
            }
            assert!(
                near(
                    click_from(px(0.), point(inside_right, below_bottom)),
                    px(0.)
                ),
                "{label}: a click below the track should not scroll"
            );
        }
    }
}

#[test]
fn settings_back_button_clears_window_navigation() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "settings-back".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Settings;
        root
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    for zoom in [1.0, 1.3] {
        for width in [1440., 2400.] {
            visual.simulate_resize(size(px(width), px(900.)));
            window
                .update(&mut cx, |root, window, cx| {
                    root.set_zoom(zoom, window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            let back = visual.debug_bounds("SETTINGS_BACK").unwrap();
            let sidebar_top = if cfg!(any(windows, target_os = "linux")) {
                12. + 32.
            } else {
                52.
            };
            assert!(
                back.top()
                    >= visual
                        .debug_bounds("WINDOW_TITLEBAR_CONTROLS")
                        .unwrap()
                        .bottom()
                    && back.top() >= px(sidebar_top * zoom)
                    && back.top() < px((sidebar_top + 16.) * zoom),
                "zoom {zoom} width {width}: {back:?}"
            );
        }
    }
}

#[test]
fn launch_dims_prefer_direct_layouts_and_fall_back_to_mission_geometry() {
    let direct = HashMap::from([("direct".to_owned(), (132, 38))]);

    assert_eq!(
        launch_dims_for("direct", &direct, (104, 42)),
        Some((132, 38))
    );
    assert_eq!(
        launch_dims_for("mission", &direct, (104, 42)),
        Some((104, 42))
    );
}

#[test]
fn appearance_keyboard_tabs_between_theme_cards_and_applies_selection() {
    use crate::theme::{DarkTheme, ThemeVariant};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, Modifiers, ScrollEvent, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "appearance-settings-keyboard".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(960.), px(700.)));
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Appearance, window, cx);
        root.set_theme_intent(ThemeIntent::Dark, cx);
        root.set_dark_theme(DarkTheme::Runner, cx);
        window.refresh();
    })
    .unwrap();
    visual.run_until_parked();

    let mut catppuccin = visual
        .debug_bounds("APPEARANCE_DARK_THEME_catppuccin-mocha")
        .unwrap();
    if catppuccin.bottom() > px(680.) {
        let scroll_target = visual
            .debug_bounds("SETTINGS_LIGHT_THEME_GALLERY")
            .unwrap()
            .center();
        visual.simulate_event(ScrollEvent {
            position: scroll_target,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-320.))),
            ..Default::default()
        });
        visual.run_until_parked();
        catppuccin = visual
            .debug_bounds("APPEARANCE_DARK_THEME_catppuccin-mocha")
            .unwrap();
    }

    visual.simulate_click(catppuccin.center(), Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| store.read(cx).settings.dark_app_theme),
        DarkTheme::CatppuccinMocha
    );
    let catppuccin_focus = host
        .update(&mut visual, |_, window, cx| window.focused(cx).unwrap())
        .unwrap();

    visual.simulate_keystrokes("ctrl-tab");
    visual.run_until_parked();
    assert_eq!(
        host.update(&mut visual, |_, window, cx| window.focused(cx))
            .unwrap(),
        Some(catppuccin_focus.clone())
    );

    visual.simulate_keystrokes("tab");
    visual.run_until_parked();
    let rose_pine_focus = host
        .update(&mut visual, |_, window, cx| window.focused(cx).unwrap())
        .unwrap();
    assert_ne!(rose_pine_focus, catppuccin_focus);

    visual.simulate_keystrokes("space");
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| store.read(cx).settings.dark_app_theme),
        DarkTheme::RosePineMoon
    );
    assert_eq!(theme::active_variant(), ThemeVariant::RosePineMoon);
    assert!(visual
        .debug_bounds("APPEARANCE_THEME_CHECK_rose-pine-moon")
        .is_some());
    assert!(visual
        .debug_bounds("APPEARANCE_THEME_CHECK_catppuccin-mocha")
        .is_none());

    visual.simulate_keystrokes("tab");
    visual.run_until_parked();
    let tokyo_focus = host
        .update(&mut visual, |_, window, cx| window.focused(cx).unwrap())
        .unwrap();
    assert_ne!(tokyo_focus, rose_pine_focus);

    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| store.read(cx).settings.dark_app_theme),
        DarkTheme::TokyoNight
    );
    assert_eq!(theme::active_variant(), ThemeVariant::TokyoNight);

    visual.simulate_keystrokes("shift-tab");
    visual.run_until_parked();
    assert_eq!(
        host.update(&mut visual, |_, window, cx| window.focused(cx))
            .unwrap(),
        Some(rose_pine_focus)
    );

    visual.simulate_keystrokes("space");
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| store.read(cx).settings.dark_app_theme),
        DarkTheme::RosePineMoon
    );
    assert_eq!(theme::active_variant(), ThemeVariant::RosePineMoon);

    // Tabbing further to the last card (Solarized Dark) scrolls it cleanly inside the strip.
    let dark_strip = visual.debug_bounds("SETTINGS_DARK_THEME_STRIP").unwrap();
    for _ in 0..3 {
        visual.simulate_keystrokes("tab");
        visual.run_until_parked();
    }
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| store.read(cx).settings.dark_app_theme),
        DarkTheme::SolarizedDark
    );
    let solarized = visual
        .debug_bounds("APPEARANCE_DARK_THEME_solarized-dark")
        .unwrap();
    assert!(
        solarized.left() >= dark_strip.left() && solarized.right() <= dark_strip.right(),
        "keyboard focus must scroll Solarized Dark into strip view: {solarized:?} vs {dark_strip:?}"
    );

    // Leaving and re-entering Appearance with an off-screen theme selected scrolls it into view.
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::General, window, cx);
        root.settings_page
            .dark_theme_scroll
            .set_offset(gpui::point(px(0.), px(0.)));
    })
    .unwrap();
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Appearance, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let dark_strip = visual.debug_bounds("SETTINGS_DARK_THEME_STRIP").unwrap();
    let solarized_reentered = visual
        .debug_bounds("APPEARANCE_DARK_THEME_solarized-dark")
        .unwrap();
    assert!(
        solarized_reentered.left() >= dark_strip.left()
            && solarized_reentered.right() <= dark_strip.right(),
        "re-entering Appearance must scroll selected Solarized Dark into view: {solarized_reentered:?} vs {dark_strip:?}"
    );

    // Pressing and releasing on the visible edge of a partially clipped card must not
    // shift the card out from under the cursor on mouse-down before mouse-up delivers the click.
    host.update(&mut visual, |root, window, cx| {
        root.set_dark_theme(DarkTheme::Runner, cx);
        root.settings_page
            .dark_theme_scroll
            .set_offset(gpui::point(px(0.), px(0.)));
        window.refresh();
    })
    .unwrap();
    visual.run_until_parked();
    let dark_strip = visual.debug_bounds("SETTINGS_DARK_THEME_STRIP").unwrap();
    let (clipped_choice, clipped_before) = DarkTheme::ALL
        .into_iter()
        .find_map(|choice| {
            let bounds = visual
                .debug_bounds(static_selector(format!(
                    "APPEARANCE_DARK_THEME_{}",
                    choice.key()
                )))
                .unwrap();
            (bounds.left() < dark_strip.right() - px(4.) && bounds.right() > dark_strip.right())
                .then_some((choice, bounds))
        })
        .expect("960×700 dark strip must have a partially clipped card at its right edge");
    let visible_right = clipped_before.right().min(dark_strip.right());
    let edge_point = gpui::point(visible_right - px(3.), clipped_before.center().y);
    visual.simulate_mouse_down(edge_point, gpui::MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    let clipped_mid = visual
        .debug_bounds(static_selector(format!(
            "APPEARANCE_DARK_THEME_{}",
            clipped_choice.key()
        )))
        .unwrap();
    assert!(
        (f32::from(clipped_mid.left()) - f32::from(clipped_before.left())).abs() < 0.5,
        "mouse-down on partially clipped card must not scroll it away before mouse-up: before={clipped_before:?} mid={clipped_mid:?}"
    );
    assert_eq!(
        visual.read(|cx| store.read(cx).settings.dark_app_theme),
        DarkTheme::Runner
    );
    visual.simulate_mouse_up(edge_point, gpui::MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| store.read(cx).settings.dark_app_theme),
        clipped_choice,
        "releasing on the visible edge must still activate the partially clipped card"
    );
    let clipped_after = visual
        .debug_bounds(static_selector(format!(
            "APPEARANCE_DARK_THEME_{}",
            clipped_choice.key()
        )))
        .unwrap();
    assert!(
        clipped_after.left() >= dark_strip.left() && clipped_after.right() <= dark_strip.right(),
        "activating the partially clipped card must reveal it cleanly after click: {clipped_after:?} vs {dark_strip:?}"
    );
}

#[test]
fn appearance_mode_segmented_supports_keyboard_navigation_and_moves_active_pill() {
    use crate::theme::{DarkTheme, LightTheme, ThemeVariant};
    use crate::theme_snapshot::{assert_border, assert_fill_color, ThemeGuard};
    use gpui::{size, Modifiers, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "appearance-mode-keyboard".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Appearance, window, cx);
        root.set_light_theme(LightTheme::RunnerLight, cx);
        root.set_dark_theme(DarkTheme::Runner, cx);
        root.set_theme_intent(ThemeIntent::Light, cx);
        window.refresh();
    })
    .unwrap();
    visual.run_until_parked();

    assert_eq!(theme::active_variant(), ThemeVariant::RunnerLight);
    assert!(visual
        .debug_bounds("SETTINGS_LIGHT_THEME_ACTIVE_PILL")
        .is_some());
    assert!(visual
        .debug_bounds("SETTINGS_DARK_THEME_ACTIVE_PILL")
        .is_none());

    // Click Light to put keyboard focus on the Mode segmented control, then Tab to Dark and press Space.
    let light_mode = visual.debug_bounds("SETTINGS_THEME_MODE_LIGHT").unwrap();
    visual.simulate_click(light_mode.center(), Modifiers::default());
    visual.run_until_parked();

    visual.simulate_keystrokes("tab");
    visual.run_until_parked();
    visual.simulate_keystrokes("space");
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| store.read(cx).settings.app_theme),
        ThemeIntent::Dark
    );
    assert_eq!(theme::active_variant(), ThemeVariant::Carbon);
    assert_fill_color(
        &mut visual,
        "SETTINGS_THEME_MODE_DARK",
        Some(theme::seg_selected()),
    );
    assert_border(
        &mut visual,
        "SETTINGS_THEME_MODE_DARK",
        theme::seg_selected_border(),
    );
    assert!(visual
        .debug_bounds("SETTINGS_LIGHT_THEME_ACTIVE_PILL")
        .is_none());
    assert!(visual
        .debug_bounds("SETTINGS_DARK_THEME_ACTIVE_PILL")
        .is_some());

    // Shift-Tab back to Light and activate with Enter.
    visual.simulate_keystrokes("shift-tab");
    visual.run_until_parked();
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| store.read(cx).settings.app_theme),
        ThemeIntent::Light
    );
    assert_eq!(theme::active_variant(), ThemeVariant::RunnerLight);
    assert!(visual
        .debug_bounds("SETTINGS_LIGHT_THEME_ACTIVE_PILL")
        .is_some());
    assert!(visual
        .debug_bounds("SETTINGS_DARK_THEME_ACTIVE_PILL")
        .is_none());
}

#[test]
fn file_links_section_switches_open_in_shows_panel_fallback_and_syncs_editor_menu() {
    use crate::app_settings::{FileLinkEditor, FileLinkOpenIn};
    use crate::i18n::{testing::with_locale, Locale};
    use gpui::{size, Modifiers, TestAppContext, VisualTestContext};

    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            store.update(&mut cx, |store, cx| {
                let mut found = std::collections::HashMap::new();
                found.insert("zed".into(), true);
                found.insert("code".into(), false);
                found.insert("cursor".into(), false);
                store.file_link_environment = (String::new(), found);
                store.update_settings(
                    |settings| {
                        settings.file_link_open_in = FileLinkOpenIn::Preview;
                        settings.file_link_editor = FileLinkEditor::Zed;
                        settings.files_view = true;
                        true
                    },
                    false,
                    cx,
                );
            });
            let host = cx.add_window(|window, cx| {
                NativeRoot::new(
                    "file-links-settings".into(),
                    temp.path().join("logs"),
                    None,
                    None,
                    store.clone(),
                    window,
                    cx,
                )
            });
            let mut visual = VisualTestContext::from_window(host.into(), &cx);
            visual.simulate_resize(size(px(1200.), px(900.)));
            host.update(&mut visual, |root, window, cx| {
                root.enter_settings_pane(SettingsPane::General, window, cx);
                window.refresh();
            })
            .unwrap();
            visual.run_until_parked();

            // File links section and controls render; no fallback note while panel & Files are on.
            assert!(visual.debug_bounds("SETTINGS_FILE_LINKS_SECTION").is_some());
            assert!(visual
                .debug_bounds("SETTINGS_FILE_LINK_OPEN_IN_PREVIEW")
                .is_some());
            assert!(visual
                .debug_bounds("SETTINGS_FILE_LINK_OPEN_IN_EDITOR")
                .is_some());
            assert!(visual.debug_bounds("SETTINGS_FILE_LINK_EDITOR").is_some());
            assert!(visual
                .debug_bounds("SETTINGS_FILE_LINK_FALLBACK_NOTE")
                .is_none());

            // Shared Editor menu lists Zed (enabled), VS Code & Cursor (disabled with PATH hint),
            // and Default app (enabled).
            let options =
                visual.update(|_, cx| crate::surfaces::files::file_link_editor_options(cx));
            assert_eq!(options.len(), 4);
            assert!(!options[0].disabled && options[0].trailing_hint.is_none());
            assert!(options[1].disabled);
            assert!(options[2].disabled);
            assert!(!options[3].disabled && options[3].separator_before);
            let code_hint = options[1].trailing_hint.as_ref().unwrap().as_str();
            assert!(code_hint.contains("code"), "{locale:?}: {code_hint}");

            // Clicking Editor and Runner preview updates settings.
            let editor_btn = visual
                .debug_bounds("SETTINGS_FILE_LINK_OPEN_IN_EDITOR")
                .unwrap();
            visual.simulate_click(editor_btn.center(), Modifiers::default());
            visual.run_until_parked();
            assert_eq!(
                visual.read(|cx| store.read(cx).settings.file_link_open_in),
                FileLinkOpenIn::Editor
            );
            let preview_btn = visual
                .debug_bounds("SETTINGS_FILE_LINK_OPEN_IN_PREVIEW")
                .unwrap();
            visual.simulate_click(preview_btn.center(), Modifiers::default());
            visual.run_until_parked();
            assert_eq!(
                visual.read(|cx| store.read(cx).settings.file_link_open_in),
                FileLinkOpenIn::Preview
            );

            // Files off with Preview -> fallback note appears; switching to Editor hides it.
            store.update(&mut visual, |store, cx| {
                store.update_settings(
                    |settings| {
                        settings.file_link_open_in = FileLinkOpenIn::Preview;
                        settings.files_view = false;
                        true
                    },
                    false,
                    cx,
                );
            });
            visual.run_until_parked();
            assert!(visual
                .debug_bounds("SETTINGS_FILE_LINK_FALLBACK_NOTE")
                .is_some());

            let editor_btn = visual
                .debug_bounds("SETTINGS_FILE_LINK_OPEN_IN_EDITOR")
                .unwrap();
            visual.simulate_click(editor_btn.center(), Modifiers::default());
            visual.run_until_parked();
            assert!(visual
                .debug_bounds("SETTINGS_FILE_LINK_FALLBACK_NOTE")
                .is_none());

            let preview_btn = visual
                .debug_bounds("SETTINGS_FILE_LINK_OPEN_IN_PREVIEW")
                .unwrap();
            visual.simulate_click(preview_btn.center(), Modifiers::default());
            visual.run_until_parked();
            assert!(visual
                .debug_bounds("SETTINGS_FILE_LINK_FALLBACK_NOTE")
                .is_some());

            // Files disabled via Enable Files (both views off) with Preview also shows fallback note.
            store.update(&mut visual, |store, cx| {
                store.update_settings(|settings| settings.set_files_pane_enabled(false), false, cx);
            });
            visual.run_until_parked();
            assert!(visual
                .debug_bounds("SETTINGS_FILE_LINK_FALLBACK_NOTE")
                .is_some());
            // Re-enable restores File-tree-off (Changes-only), keeping the fallback note visible.
            store.update(&mut visual, |store, cx| {
                store.update_settings(|settings| settings.set_files_pane_enabled(true), false, cx);
            });
            visual.run_until_parked();
            assert!(visual
                .debug_bounds("SETTINGS_FILE_LINK_FALLBACK_NOTE")
                .is_some());

            // Changing file_link_editor via store (as the viewer's Open in chevron does)
            // updates Settings' Editor select immediately.
            store.update(&mut visual, |store, cx| {
                store.update_settings(
                    |settings| {
                        settings.file_link_editor = FileLinkEditor::DefaultApp;
                        true
                    },
                    false,
                    cx,
                );
            });
            visual.run_until_parked();
            let select_value = host
                .read_with(&visual, |root, cx| {
                    root.settings_page
                        .file_link_editor
                        .read(cx)
                        .value()
                        .to_owned()
                })
                .unwrap();
            assert_eq!(select_value, FileLinkEditor::DefaultApp.key());

            // Nav search finds General for "file links" / "editor".
            if locale == Locale::English {
                assert_eq!(
                    filtered_nav_groups("file links"),
                    vec![("App", vec![SettingsPane::General])]
                );
            }
        });
    }
}

#[test]
fn theme_card_focus_style_occludes_shadow_with_opaque_panel_background() {
    use crate::theme::ThemeVariant;
    use crate::theme_snapshot::ThemeGuard;

    let _theme = ThemeGuard::new();
    for variant in ThemeVariant::ALL {
        theme::set_active_variant(variant);
        let focused = appearance::theme_card_focus_style(Default::default());
        assert_eq!(focused.background, Some(gpui::Fill::from(theme::panel())));
        assert_eq!(theme::panel().a, 1.0);
        assert_ne!(theme::panel(), theme::accent());
        let shadows = focused.box_shadow.expect("focus ring shadows");
        assert_eq!(shadows.len(), 2, "{variant:?}");
        assert_eq!(shadows[0].color, theme::accent(), "{variant:?}");
        assert_eq!(shadows[0].spread_radius, px(4.), "{variant:?}");
        assert!(!shadows[0].inset, "{variant:?}");
        assert_eq!(shadows[1].color, theme::panel(), "{variant:?}");
        assert_eq!(shadows[1].spread_radius, px(2.), "{variant:?}");
        assert!(!shadows[1].inset, "{variant:?}");
    }
}

fn static_selector(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
}

fn shaped_ui_text_width(window: &mut gpui::VisualTestContext, text: &str) -> gpui::Pixels {
    let owned = text.to_owned();
    window.update(|window, _| {
        let style = window.text_style();
        let font_size = theme::text_ui().to_pixels(window.rem_size());
        window
            .text_system()
            .shape_line(
                owned.into(),
                font_size,
                &[gpui::TextRun {
                    len: text.len(),
                    font: style.font(),
                    color: theme::text(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            )
            .width
    })
}

#[test]
fn settings_sidebar_edits_views_enforces_guardrail_and_updates_live_preview() {
    use crate::app_settings::{PresetKind, StatusFlags};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "settings-sidebar".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(800.)));
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Sidebar, window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    assert!(visual.debug_bounds("SETTINGS_SIDEBAR_PANE").is_some());
    assert!(visual.debug_bounds("SETTINGS_SIDEBAR_PREVIEW").is_some());
    assert!(visual
        .debug_bounds("SETTINGS_SIDEBAR_EDITING:projects")
        .is_some());
    // Projects hides the Roles section toggle and renders Pinned, Projects and Recents only,
    // with ordinary individual role-chat pins in PINNED (showing role avatars) and unpinned
    // role chats in their projects.
    assert!(
        visual
            .debug_bounds("SETTINGS_SIDEBAR_ROLES_TOGGLE")
            .is_none(),
        "Projects edit card must not show Roles section toggle"
    );
    assert!(
        visual
            .debug_bounds("SETTINGS_PREVIEW_SECTION:roles")
            .is_none()
            && visual.debug_bounds("SETTINGS_PREVIEW_ROLE:rei").is_none()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE:reviewer")
                .is_none()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE_PIN:rei")
                .is_none(),
        "Projects sample preview must not show a Roles section or pinned roles"
    );
    let projects_preview_project = visual
        .debug_bounds("SETTINGS_PREVIEW_PROJECT:sample-proj-runner")
        .expect("Projects sample preview renders runner project header");
    let projects_pinned_frontman = visual
        .debug_bounds("SETTINGS_PREVIEW_ROW:sample-frontman")
        .expect("Projects sample preview renders individually pinned frontman");
    let projects_pinned_ship = visual
        .debug_bounds("SETTINGS_PREVIEW_ROW:sample-ship")
        .expect("Projects sample preview renders individually pinned role chat");
    let projects_role_row = visual
        .debug_bounds("SETTINGS_PREVIEW_ROW:sample-reviewer")
        .expect("Projects sample preview renders unpinned role chat under project");
    assert!(
        projects_pinned_frontman.bottom() <= projects_pinned_ship.top()
            && projects_pinned_ship.bottom() <= projects_preview_project.top()
            && projects_preview_project.bottom() <= projects_role_row.top()
            && visual.debug_bounds("SETTINGS_PREVIEW_PIN:sample-ship").is_some()
            && visual.debug_bounds("CHAT_ROLE_AVATAR:rei").is_some()
            && visual.debug_bounds("CHAT_ROLE_AVATAR:reviewer").is_some()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_SUBTITLE:sample-reviewer")
                .is_none()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_SUBTITLE:sample-rei")
                .is_none(),
        "Projects sample preview places pinned role chat in PINNED with pin mark and avatar, and unpinned role chats compactly under projects"
    );
    let projects_sample_role_height = projects_role_row.size.height;
    assert!(
        visual
            .debug_bounds("SETTINGS_PREVIEW_MARK:sample-frontman")
            .is_some()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_MARK:sample-epub")
                .is_some(),
        "Pinned and ordinary sample rows preserve their icons"
    );

    // Turning Pinned off in Projects places qualifying pinned rows (including sample-ship)
    // first in pin order inside their project rather than dropping Ship checklist past the cap.
    let projects_pinned_toggle = visual
        .debug_bounds("SETTINGS_SIDEBAR_PINNED_TOGGLE")
        .expect("Projects Pinned section toggle");
    visual.simulate_click(projects_pinned_toggle.center(), Default::default());
    visual.run_until_parked();
    let projects_off_runner = visual
        .debug_bounds("SETTINGS_PREVIEW_PROJECT:sample-proj-runner")
        .expect("Projects Pinned-off preview renders runner project");
    let projects_off_frontman = visual
        .debug_bounds("SETTINGS_PREVIEW_ROW:sample-frontman")
        .expect("Projects Pinned-off preview renders pinned Frontman in runner");
    let projects_off_release = visual
        .debug_bounds("SETTINGS_PREVIEW_ROW:sample-release")
        .expect("Projects Pinned-off preview renders pinned Release v0.21 in runner");
    let projects_off_ship = visual
        .debug_bounds("SETTINGS_PREVIEW_ROW:sample-ship")
        .expect("Projects Pinned-off preview renders pinned Ship checklist in runner");
    assert!(
        visual
            .debug_bounds("SETTINGS_PREVIEW_SECTION:pinned")
            .is_none()
            && projects_off_runner.bottom() <= projects_off_frontman.top()
            && projects_off_frontman.bottom() <= projects_off_release.top()
            && projects_off_release.bottom() <= projects_off_ship.top()
            && visual.debug_bounds("SETTINGS_PREVIEW_PIN:sample-ship").is_some()
            && visual.debug_bounds("CHAT_ROLE_AVATAR:rei").is_some(),
        "Projects Pinned-off sample preview keeps pinned items first in pin order inside runner with Ship checklist visible and marked pinned"
    );
    let projects_pinned_toggle = visual
        .debug_bounds("SETTINGS_SIDEBAR_PINNED_TOGGLE")
        .expect("Projects Pinned section toggle");
    visual.simulate_click(projects_pinned_toggle.center(), Default::default());
    visual.run_until_parked();

    // Selecting Active moves the Editing tag, shows Roles section off by default (keeping
    // sample-ship in PINNED with its pin mark and role avatar and unpinned role chats in
    // Sessions), and exposes the Roles section toggle.
    let active_row = visual.debug_bounds("SETTINGS_SIDEBAR_VIEW:active").unwrap();
    visual.simulate_click(active_row.center(), Default::default());
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SETTINGS_SIDEBAR_EDITING:active")
        .is_some());
    assert!(visual
        .debug_bounds("SETTINGS_SIDEBAR_ROLES_TOGGLE")
        .is_some());
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_SECTION:pinned")
        .is_some());
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_SECTION:roles")
        .is_none());
    assert!(visual.debug_bounds("SETTINGS_PREVIEW_ROLE:rei").is_none());
    let default_ship = visual
        .debug_bounds("SETTINGS_PREVIEW_ROW:sample-ship")
        .expect("default Active keeps sample-ship in PINNED when Roles is off");
    let default_sessions = visual
        .debug_bounds("SETTINGS_PREVIEW_SECTION:sessions")
        .expect("default Active renders Sessions heading");
    assert!(
        default_ship.bottom() <= default_sessions.top()
            && visual.debug_bounds("SETTINGS_PREVIEW_PIN:sample-ship").is_some()
            && visual.debug_bounds("CHAT_ROLE_AVATAR:rei").is_some(),
        "Default Active (Roles off) keeps individually pinned role chat in PINNED with role avatar and pin mark"
    );
    store.read_with(&visual, |store, _| {
        assert!(
            !store
                .settings
                .sidebar
                .view(PresetKind::Active)
                .roles_section
        );
    });

    // Turning Roles section on groups all Rei chats (including sample-ship, individually pinned
    // in Projects) under ROLES with runtime icons, chat counts, and no whole-role or individual
    // pin marks.
    let roles_toggle = visual
        .debug_bounds("SETTINGS_SIDEBAR_ROLES_TOGGLE")
        .unwrap();
    visual.simulate_click(roles_toggle.center(), Default::default());
    visual.run_until_parked();
    store.read_with(&visual, |store, _| {
        assert!(
            store
                .settings
                .sidebar
                .view(PresetKind::Active)
                .roles_section
        );
    });
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_SECTION:roles")
        .is_some());
    let active_preview_role = visual
        .debug_bounds("SETTINGS_PREVIEW_ROLE:reviewer")
        .expect("Active sample preview renders reviewer role header");
    let active_preview_avatar = visual
        .debug_bounds("SETTINGS_PREVIEW_ROLE_AVATAR:reviewer")
        .expect("Active sample preview renders compact role avatar");
    let active_preview_chevron = visual
        .debug_bounds("SETTINGS_PREVIEW_ROLE_CHEVRON:reviewer")
        .expect("Active sample preview renders role chevron");
    let active_preview_count = visual
        .debug_bounds("SETTINGS_PREVIEW_ROLE_COUNT:reviewer")
        .expect("Active sample preview renders role chat count");
    assert!(
        (active_preview_avatar.center().y - active_preview_chevron.center().y).abs() < px(2.0)
            && active_preview_chevron.right() <= active_preview_avatar.left()
            && active_preview_avatar.right() <= active_preview_count.left()
            && active_preview_role.contains(&active_preview_count.center())
            && visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE_COUNT_TEXT:rei:2 chats")
                .is_some()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE_COUNT_TEXT:reviewer:1 chat")
                .is_some(),
        "Active preview role header shows leading chevron, avatar, name and localized chat count"
    );
    assert!(
        visual.debug_bounds("CHAT_ROLE_AVATAR:reviewer").is_none()
            && visual.debug_bounds("CHAT_ROLE_AVATAR:rei").is_none(),
        "grouped role chats in Active preview must not show role avatars on child rows"
    );
    let sample_mark = visual
        .debug_bounds("SETTINGS_PREVIEW_MARK:sample-reviewer")
        .expect("Active sample preview shows the chat runtime");
    let active_sample_role_row = visual
        .debug_bounds("SETTINGS_PREVIEW_ROW:sample-reviewer")
        .expect("Active sample preview renders sample-reviewer row");
    let sample_role_title = visual
        .debug_bounds("SETTINGS_PREVIEW_TITLE:sample-reviewer")
        .expect("Active sample preview renders sample-reviewer title");
    assert!(
        (sample_mark.left() - active_sample_role_row.left() - px(6.)).abs() < px(1.5)
            && (sample_role_title.left() - sample_mark.right() - px(5.)).abs() < px(1.5),
        "Active preview puts the runtime icon between row padding and title"
    );
    assert!(
        visual
            .debug_bounds("SETTINGS_PREVIEW_SUBTITLE:sample-reviewer")
            .is_some()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_SUBTITLE:sample-ship")
                .is_some()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_SUBTITLE:sample-rei")
                .is_some()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_SUBTITLE:sample-epub")
                .is_some()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_SUBTITLE:sample-m1")
                .is_some()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_SUBTITLE:sample-m2")
                .is_some()
            && active_sample_role_row.size.height > projects_sample_role_height + px(4.0),
        "Active sample preview shows two-line location rows under Roles and linked missions matching Sessions (projects={projects_sample_role_height:?}, active={active_sample_role_row:?})"
    );
    let active_rei_role = visual
        .debug_bounds("SETTINGS_PREVIEW_ROLE:rei")
        .expect("Active sample preview renders role Rei under ROLES");
    let active_pinned_frontman = visual
        .debug_bounds("SETTINGS_PREVIEW_ROW:sample-frontman")
        .expect("Active sample preview renders individually pinned frontman");
    let active_rei_row = visual
        .debug_bounds("SETTINGS_PREVIEW_ROW:sample-rei")
        .expect("Active sample preview renders Release notes inside Rei");
    let active_ship_row = visual
        .debug_bounds("SETTINGS_PREVIEW_ROW:sample-ship")
        .expect("Active sample preview renders Ship checklist inside Rei");
    let active_roles_heading = visual
        .debug_bounds("SETTINGS_PREVIEW_SECTION:roles")
        .expect("Active sample preview renders Roles heading");
    assert!(
        active_pinned_frontman.bottom() <= active_roles_heading.top()
            && active_roles_heading.bottom() <= active_rei_role.top()
            && active_rei_role.bottom() <= active_rei_row.top()
            && active_rei_row.bottom() <= active_ship_row.top()
            && active_ship_row.bottom() <= active_preview_role.top()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_PIN:sample-ship")
                .is_none()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE_PIN:rei")
                .is_none()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE_PIN:reviewer")
                .is_none(),
        "Active sample preview keeps all roles in ROLES in handle order with no role pin marks and no individual pin mark on Ship checklist"
    );
    assert!(
        visual
            .debug_bounds("SETTINGS_PREVIEW_MARK:sample-frontman")
            .is_some()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_MARK:sample-epub")
                .is_some(),
        "Active sample preview keeps Pinned and ordinary session icons"
    );
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_SECTION:sessions")
        .is_some());
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_SECTION:missions")
        .is_some());

    // Turning Roles off in Active restores sample-ship into PINNED with its pin mark and role
    // avatar, while unpinned role chats move to Sessions.
    let roles_toggle = visual
        .debug_bounds("SETTINGS_SIDEBAR_ROLES_TOGGLE")
        .unwrap();
    visual.simulate_click(roles_toggle.center(), Default::default());
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_SECTION:roles")
        .is_none());
    assert!(visual.debug_bounds("SETTINGS_PREVIEW_ROLE:rei").is_none());
    let ungrouped_ship = visual
        .debug_bounds("SETTINGS_PREVIEW_ROW:sample-ship")
        .expect("sample-ship restored to PINNED when Roles is off");
    let sessions_heading = visual
        .debug_bounds("SETTINGS_PREVIEW_SECTION:sessions")
        .expect("Sessions heading visible when Roles is off");
    assert!(
        ungrouped_ship.bottom() <= sessions_heading.top()
            && visual.debug_bounds("SETTINGS_PREVIEW_PIN:sample-ship").is_some()
            && visual.debug_bounds("CHAT_ROLE_AVATAR:rei").is_some(),
        "Turning Roles off in Active restores individual role-chat pins to PINNED with role avatar and pin mark"
    );
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_MARK:sample-reviewer")
        .is_some());
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_MARK:sample-rei")
        .is_some());
    assert!(
        visual
            .debug_bounds("SETTINGS_PREVIEW_SUBTITLE:sample-reviewer")
            .is_some()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_SUBTITLE:sample-rei")
                .is_some(),
        "Turning Roles off in Active falls back unpinned role chats into Sessions with location lines"
    );
    store.read_with(&visual, |store, _| {
        assert!(
            !store
                .settings
                .sidebar
                .view(PresetKind::Active)
                .roles_section
        );
        assert!(
            !store
                .settings
                .sidebar
                .view(PresetKind::Projects)
                .roles_section
        );
    });

    // Turning off Pinned section immediately removes PINNED from the live preview.
    let pinned_toggle = visual
        .debug_bounds("SETTINGS_SIDEBAR_PINNED_TOGGLE")
        .unwrap();
    visual.simulate_click(pinned_toggle.center(), Default::default());
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_SECTION:pinned")
        .is_none());
    store.read_with(&visual, |store, _| {
        assert!(
            !store
                .settings
                .sidebar
                .view(PresetKind::Active)
                .pinned_section
        );
    });
    // With Roles back on and Pinned still off, Rei stays under ROLES with no pin marks
    // and sample-ship stays inside Rei with no individual pin mark.
    let roles_toggle = visual
        .debug_bounds("SETTINGS_SIDEBAR_ROLES_TOGGLE")
        .unwrap();
    visual.simulate_click(roles_toggle.center(), Default::default());
    visual.run_until_parked();
    assert!(
        visual
            .debug_bounds("SETTINGS_PREVIEW_SECTION:pinned")
            .is_none()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_SECTION:roles")
                .is_some()
            && visual.debug_bounds("SETTINGS_PREVIEW_ROLE:rei").is_some()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE_PIN:rei")
                .is_none()
            && visual
                .debug_bounds("SETTINGS_PREVIEW_PIN:sample-ship")
                .is_none(),
        "Turning Pinned off with Roles on keeps Rei under ROLES with no pin marks"
    );

    // Opening Status menu allows toggling Stopped without closing the menu.
    // Status trigger and unchecked checkbox use solid theme::bg() (matching StyledSelect),
    // even under Glass window material.
    let status_trigger = visual
        .debug_bounds("SETTINGS_SIDEBAR_STATUS_TRIGGER")
        .unwrap();
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "SETTINGS_SIDEBAR_STATUS_TRIGGER",
        Some(crate::theme::bg()),
    );
    visual.simulate_click(status_trigger.center(), Default::default());
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SETTINGS_SIDEBAR_STATUS_MENU")
        .is_some());
    assert_eq!(
        crate::theme_snapshot::recorded_fill("SETTINGS_SIDEBAR_STATUS_CHECKBOX_UNCHECKED"),
        Some(gpui::Fill::from(crate::theme::bg()))
    );
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.window_material = runner_app::appearance::WindowMaterial::Glass;
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    crate::theme_snapshot::assert_fill_color(
        &mut visual,
        "SETTINGS_SIDEBAR_STATUS_TRIGGER",
        Some(crate::theme::bg()),
    );
    assert_eq!(
        crate::theme_snapshot::recorded_fill("SETTINGS_SIDEBAR_STATUS_CHECKBOX_UNCHECKED"),
        Some(gpui::Fill::from(crate::theme::bg()))
    );
    let stopped_opt = visual
        .debug_bounds("SETTINGS_SIDEBAR_STATUS_OPT:stopped")
        .unwrap();
    visual.simulate_click(stopped_opt.center(), Default::default());
    visual.run_until_parked();
    assert!(
        visual
            .debug_bounds("SETTINGS_SIDEBAR_STATUS_MENU")
            .is_some(),
        "multi-select status dropdown stays open after toggling an option"
    );
    store.read_with(&visual, |store, _| {
        assert_eq!(
            store.settings.sidebar.view(PresetKind::Active).statuses,
            StatusFlags::all()
        );
    });

    // Escape closes the Status dropdown without leaving Settings.
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SETTINGS_SIDEBAR_STATUS_MENU")
        .is_none());
    host.read_with(&visual, |root, _| {
        assert_eq!(root.route, AppRoute::Settings);
    })
    .unwrap();

    // Reset defaults restores Active's Pinned section (on), Roles section (off), and Status defaults.
    let reset = visual
        .debug_bounds("SETTINGS_SIDEBAR_RESET_DEFAULTS")
        .unwrap();
    visual.simulate_click(reset.center(), Default::default());
    visual.run_until_parked();
    store.read_with(&visual, |store, _| {
        let active = store.settings.sidebar.view(PresetKind::Active);
        assert!(active.pinned_section);
        assert!(!active.roles_section);
        assert_eq!(active.statuses, StatusFlags::active());
    });
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_SECTION:pinned")
        .is_some());
    assert!(visual
        .debug_bounds("SETTINGS_PREVIEW_SECTION:roles")
        .is_none());

    // Reordering Views via real mouse drag (Active -> upper half of Projects, then Active ->
    // lower half of Projects, plus cancelling by dragging outside the Views card) must update
    // the drop target, reorder views, and persist without being cleared by Settings capture.
    let active_bounds = visual
        .debug_bounds("SETTINGS_SIDEBAR_VIEW:active")
        .expect("Active row bounds");
    let projects_bounds = visual
        .debug_bounds("SETTINGS_SIDEBAR_VIEW:projects")
        .expect("Projects row bounds");
    let drag_start = active_bounds.center();
    let drag_mid = gpui::point(drag_start.x, drag_start.y - px(10.));
    let drag_end = gpui::point(projects_bounds.center().x, projects_bounds.top() + px(8.));
    visual.simulate_mouse_move(drag_start, None, Default::default());
    visual.simulate_mouse_down(drag_start, gpui::MouseButton::Left, Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_move(drag_mid, Some(gpui::MouseButton::Left), Default::default());
    visual.run_until_parked();
    host.read_with(&visual, |root, cx| {
        assert!(cx.has_active_drag(), "dragging Active must start GPUI drag");
        assert_eq!(root.settings_page.sidebar.dragged, Some(PresetKind::Active));
    })
    .unwrap();
    visual.simulate_mouse_move(drag_end, Some(gpui::MouseButton::Left), Default::default());
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        assert_eq!(
            root.settings_page.sidebar.drop_target,
            Some((PresetKind::Projects, false))
        );
    })
    .unwrap();
    visual.simulate_mouse_up(drag_end, gpui::MouseButton::Left, Default::default());
    visual.run_until_parked();
    let order_after_up = store.read_with(&visual, |store, _| {
        store
            .settings
            .sidebar
            .available_views(false)
            .map(|v| v.preset)
            .collect::<Vec<_>>()
    });
    assert_eq!(
        order_after_up,
        vec![PresetKind::Active, PresetKind::Projects],
        "dragging Active onto upper half of Projects must reorder Views"
    );

    // Dragging Active out of the Views card clears drop_target and cancels without reordering.
    let active_top = visual
        .debug_bounds("SETTINGS_SIDEBAR_VIEW:active")
        .expect("Active row at top");
    let projects_bottom = visual
        .debug_bounds("SETTINGS_SIDEBAR_VIEW:projects")
        .expect("Projects row at bottom");
    let cancel_start = active_top.center();
    let cancel_mid = gpui::point(cancel_start.x, cancel_start.y + px(10.));
    let cancel_over = gpui::point(
        projects_bottom.center().x,
        projects_bottom.bottom() - px(8.),
    );
    let cancel_outside = gpui::point(
        projects_bottom.center().x,
        projects_bottom.bottom() + px(80.),
    );
    visual.simulate_mouse_down(cancel_start, gpui::MouseButton::Left, Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_move(
        cancel_mid,
        Some(gpui::MouseButton::Left),
        Default::default(),
    );
    visual.run_until_parked();
    visual.simulate_mouse_move(
        cancel_over,
        Some(gpui::MouseButton::Left),
        Default::default(),
    );
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        assert_eq!(
            root.settings_page.sidebar.drop_target,
            Some((PresetKind::Projects, true))
        );
    })
    .unwrap();
    visual.simulate_mouse_move(
        cancel_outside,
        Some(gpui::MouseButton::Left),
        Default::default(),
    );
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        assert_eq!(
            root.settings_page.sidebar.drop_target, None,
            "leaving the Views card must clear drop_target"
        );
    })
    .unwrap();
    visual.simulate_mouse_up(cancel_outside, gpui::MouseButton::Left, Default::default());
    visual.run_until_parked();
    let order_after_cancel = store.read_with(&visual, |store, _| {
        store
            .settings
            .sidebar
            .available_views(false)
            .map(|v| v.preset)
            .collect::<Vec<_>>()
    });
    assert_eq!(
        order_after_cancel,
        vec![PresetKind::Active, PresetKind::Projects],
        "releasing outside the Views card must cancel without reordering"
    );

    // Drag Active back down onto lower half of Projects to restore [Projects, Active].
    let rev_start = gpui::point(active_top.left() + px(16.), active_top.center().y);
    let rev_mid = gpui::point(rev_start.x, rev_start.y + px(10.));
    let rev_end = gpui::point(
        projects_bottom.center().x,
        projects_bottom.bottom() - px(8.),
    );
    visual.simulate_mouse_down(rev_start, gpui::MouseButton::Left, Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_move(rev_mid, Some(gpui::MouseButton::Left), Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_move(rev_end, Some(gpui::MouseButton::Left), Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_up(rev_end, gpui::MouseButton::Left, Default::default());
    visual.run_until_parked();
    let order_restored = store.read_with(&visual, |store, _| {
        store
            .settings
            .sidebar
            .available_views(false)
            .map(|v| v.preset)
            .collect::<Vec<_>>()
    });
    assert_eq!(
        order_restored,
        vec![PresetKind::Projects, PresetKind::Active],
        "dragging from the grip onto lower half of Projects must restore [Projects, Active]"
    );

    // Disabling Active succeeds, then attempting to disable Projects (last enabled) is rejected.
    let active_toggle = visual
        .debug_bounds("SETTINGS_SIDEBAR_TOGGLE:active")
        .unwrap();
    visual.simulate_click(active_toggle.center(), Default::default());
    visual.run_until_parked();
    store.read_with(&visual, |store, _| {
        assert!(!store.settings.sidebar.is_preset_enabled(PresetKind::Active));
        assert!(store
            .settings
            .sidebar
            .is_preset_enabled(PresetKind::Projects));
    });
    let projects_toggle = visual
        .debug_bounds("SETTINGS_SIDEBAR_TOGGLE:projects")
        .unwrap();
    visual.simulate_click(projects_toggle.center(), Default::default());
    visual.run_until_parked();
    store.read_with(&visual, |store, _| {
        assert!(
            store
                .settings
                .sidebar
                .is_preset_enabled(PresetKind::Projects),
            "at least one view must stay enabled"
        );
    });
}

#[test]
fn settings_sidebar_preview_reuses_real_projection_and_respects_unbound_shortcut() {
    use crate::app_settings::PresetKind;
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{px, size, TestAppContext, VisualTestContext};
    use runner_app::pane_layout::PaneLayout;

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let zeta_dir = temp.path().join("zeta");
    let alpha_dir = temp.path().join("alpha");
    let pinned_only_dir = temp.path().join("pinned-only");
    std::fs::create_dir_all(&zeta_dir).unwrap();
    std::fs::create_dir_all(&alpha_dir).unwrap();
    std::fs::create_dir_all(&pinned_only_dir).unwrap();
    let zeta = runner_daemon::ops::project::project_create(
        &core,
        "Zeta".into(),
        Some(zeta_dir.to_string_lossy().into_owned()),
    )
    .unwrap();
    let alpha = runner_daemon::ops::project::project_create(
        &core,
        "Alpha".into(),
        Some(alpha_dir.to_string_lossy().into_owned()),
    )
    .unwrap();
    let pinned_only = runner_daemon::ops::project::project_create(
        &core,
        "PinnedOnly".into(),
        Some(pinned_only_dir.to_string_lossy().into_owned()),
    )
    .unwrap();

    let conn = core.db.get().unwrap();
    let nodes = runner_daemon::repo::node::list(&conn).unwrap();
    let zeta_node = nodes
        .iter()
        .find(|n| n.ref_id.as_deref() == Some(zeta.id.as_str()))
        .unwrap()
        .clone();
    let alpha_node = nodes
        .iter()
        .find(|n| n.ref_id.as_deref() == Some(alpha.id.as_str()))
        .unwrap()
        .clone();
    let pinned_only_node = nodes
        .iter()
        .find(|n| n.ref_id.as_deref() == Some(pinned_only.id.as_str()))
        .unwrap()
        .clone();
    // Place Zeta BEFORE Alpha, then PinnedOnly in node drag order (non-alphabetical).
    conn.execute(
        "UPDATE nodes SET position = 0 WHERE id = ?1",
        [&zeta_node.id],
    )
    .unwrap();
    conn.execute(
        "UPDATE nodes SET position = 1 WHERE id = ?1",
        [&alpha_node.id],
    )
    .unwrap();
    conn.execute(
        "UPDATE nodes SET position = 2 WHERE id = ?1",
        [&pinned_only_node.id],
    )
    .unwrap();

    // Seed two running tabs whose creation order (older in Alpha, newer in Zeta) disagrees with
    // node order, a pinned tab inside PinnedOnly, plus a linked mission whose chat has no tab.
    conn.execute_batch(&format!(
        "INSERT INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
         VALUES ('role-preview', 'agent', 'Agent', 'codex', 'codex', '2026-10-15T00:00:00Z', '2026-10-15T00:00:00Z');
         INSERT INTO crews (id, name, created_at, updated_at)
         VALUES ('crew-preview', 'Preview Crew', '2026-10-15T00:00:00Z', '2026-10-15T00:00:00Z');
         INSERT INTO slots (id, crew_id, role_id, slot_handle, position, lead, added_at)
         VALUES ('slot-preview', 'crew-preview', 'role-preview', 'agent', 0, 1, '2026-10-15T00:00:00Z');
         INSERT INTO sessions (id, status, agent_runtime, agent_command, title, project_id, started_at)
         VALUES ('s-newer', 'running', 'codex', 'codex', 'Newer tab', '{}', '2026-10-15T00:05:00Z'),
                ('s-older', 'running', 'codex', 'codex', 'Older tab', '{}', '2026-10-15T00:01:00Z'),
                ('s-pinned-only', 'running', 'codex', 'codex', 'Pinned only', '{}', '2026-10-15T00:02:00Z'),
                ('s-orphan-chat', 'stopped', 'codex', 'codex', 'Missing tab chat', NULL, '2026-10-15T00:00:00Z');
         INSERT INTO missions (id, crew_id, title, status, started_at, linked_session_id)
         VALUES ('m-orphan', 'crew-preview', 'Orphan linked mission', 'running', '2026-10-15T00:03:00Z', 's-orphan-chat');
         INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command, started_at)
         VALUES ('m-orphan-member', 'role-preview', 'm-orphan', 'slot-preview', 'running', 'codex', 'codex', '2026-10-15T00:03:00Z');",
        zeta.id, alpha.id, pinned_only.id
    ))
    .unwrap();
    let newer_tab = runner_daemon::repo::node::create_tab(
        &conn,
        Some(&zeta_node.id),
        "Newer tab",
        0,
        &PaneLayout::single(Some("s-newer"), &["s-newer".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let older_tab = runner_daemon::repo::node::create_tab(
        &conn,
        Some(&alpha_node.id),
        "Older tab",
        0,
        &PaneLayout::single(Some("s-older"), &["s-older".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let pinned_only_tab = runner_daemon::repo::node::create_tab(
        &conn,
        Some(&pinned_only_node.id),
        "Pinned only",
        0,
        &PaneLayout::single(Some("s-pinned-only"), &["s-pinned-only".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    runner_daemon::repo::node::set_pinned(&conn, &pinned_only_tab.id, true).unwrap();
    // Explicitly backdate older_tab.created_at before newer_tab.created_at so Active creation order
    // puts older_tab above newer_tab.
    conn.execute(
        "UPDATE nodes SET created_at = '2026-10-15T00:01:00Z' WHERE id = ?1",
        [&older_tab.id],
    )
    .unwrap();
    conn.execute(
        "UPDATE nodes SET created_at = '2026-10-15T00:05:00Z' WHERE id = ?1",
        [&newer_tab.id],
    )
    .unwrap();
    let orphan_mission_node =
        runner_daemon::repo::node::ensure_mission_node(&conn, "m-orphan", None).unwrap();
    drop(conn);

    store.update(&mut cx, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        // Also unbind switch-sidebar-view to verify Finding 9 (unbound copy).
        store.update_settings(
            |settings| {
                settings
                    .keymap_overrides
                    .insert("switch-sidebar-view".into(), None);
                true
            },
            false,
            cx,
        );
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "settings-sidebar-real-preview".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_route(Some("sidebar"), window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    // 1. Projects preview keeps user drag order (Zeta above Alpha, NOT alphabetical)
    //    and keeps the linked mission without a visible chat standalone.
    let zeta_sel: &'static str =
        Box::leak(format!("SETTINGS_PREVIEW_PROJECT:{}", zeta_node.id).into_boxed_str());
    let alpha_sel: &'static str =
        Box::leak(format!("SETTINGS_PREVIEW_PROJECT:{}", alpha_node.id).into_boxed_str());
    let pinned_only_sel: &'static str =
        Box::leak(format!("SETTINGS_PREVIEW_PROJECT:{}", pinned_only_node.id).into_boxed_str());
    let orphan_sel: &'static str =
        Box::leak(format!("SETTINGS_PREVIEW_ROW:{}", orphan_mission_node.id).into_boxed_str());
    let zeta_bounds = visual
        .debug_bounds(zeta_sel)
        .expect("Zeta project shown in preview");
    let alpha_bounds = visual
        .debug_bounds(alpha_sel)
        .expect("Alpha project shown in preview");
    assert!(
        zeta_bounds.top() < alpha_bounds.top(),
        "Projects preview must follow user drag order (Zeta above Alpha): {zeta_bounds:?} vs {alpha_bounds:?}"
    );
    assert!(
        visual.debug_bounds(pinned_only_sel).is_some(),
        "project whose only tab is in PINNED must still render as a folder in Projects preview"
    );
    assert!(
        visual.debug_bounds(orphan_sel).is_some(),
        "linked mission whose chat has no visible tab must render standalone in Projects preview"
    );

    // Filtering Projects to Stopped-only removes Zeta/Alpha's running tabs, yet real folders remain.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                let proj = settings.sidebar.view_mut(PresetKind::Projects).unwrap();
                proj.statuses = crate::app_settings::StatusFlags {
                    running: false,
                    attention: false,
                    stopped: true,
                };
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    assert!(
        visual.debug_bounds(zeta_sel).is_some() && visual.debug_bounds(alpha_sel).is_some(),
        "real project folders must stay visible in Projects preview when Status filters out all children"
    );
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::Projects)
                    .unwrap()
                    .statuses = crate::app_settings::StatusFlags::all();
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();

    // 2. Unbound switch-sidebar-view uses unbound copy without advertising ⌘./Ctrl+.
    host.read_with(&visual, |root, cx| {
        let subtitle = root.sidebar_subtitle_text(cx);
        let hint = root.sidebar_drag_hint_text(cx);
        assert_eq!(
            subtitle,
            crate::i18n::text("sidebar_settings.subtitle_unbound")
        );
        assert_eq!(
            hint,
            crate::i18n::text("sidebar_settings.drag_hint_unbound")
        );
        assert!(!subtitle.contains("⌘.") && !subtitle.contains("Ctrl+."));
        assert!(!hint.contains("⌘.") && !hint.contains("Ctrl+."));
    })
    .unwrap();

    // 3. Active preview uses real creation order (older_tab above newer_tab) and keeps orphan mission.
    let active_row = visual.debug_bounds("SETTINGS_SIDEBAR_VIEW:active").unwrap();
    visual.simulate_click(active_row.center(), Default::default());
    visual.run_until_parked();
    let older_sel: &'static str =
        Box::leak(format!("SETTINGS_PREVIEW_ROW:{}", older_tab.id).into_boxed_str());
    let newer_sel: &'static str =
        Box::leak(format!("SETTINGS_PREVIEW_ROW:{}", newer_tab.id).into_boxed_str());
    let older_bounds = visual
        .debug_bounds(older_sel)
        .expect("older_tab shown in Active preview");
    let newer_bounds = visual
        .debug_bounds(newer_sel)
        .expect("newer_tab shown in Active preview");
    assert!(
        older_bounds.top() < newer_bounds.top(),
        "Active preview must order rows by creation order (older above newer): {older_bounds:?} vs {newer_bounds:?}"
    );
    assert!(
        visual.debug_bounds(orphan_sel).is_some(),
        "linked mission without visible chat must render standalone in Active preview too"
    );
    let _ = PresetKind::Active;
}

#[test]
fn unassigned_default_shortcuts_stay_unassigned_and_clear_back_to_unassigned() {
    for (locale, expected) in [
        (crate::i18n::Locale::English, "Unassigned"),
        (crate::i18n::Locale::SimplifiedChinese, "未分配"),
    ] {
        crate::i18n::testing::with_locale(locale, || {
            for id in ["return-to-this-computer", "reconnect-computer"] {
                let row = ShortcutRow::Entry(keymap::entry(id).unwrap());
                assert_eq!(ShortcutSection::of(row), ShortcutSection::RemoteAccess);
                let mut overrides = keymap::KeymapOverrides::new();
                assert_eq!(row.binding_label(&overrides), expected);
                assert!(!row.overridden(&overrides));

                let custom = keymap::KeyCombo {
                    meta: true,
                    ctrl: false,
                    alt: false,
                    shift: true,
                    code: "KeyL".into(),
                    label: None,
                    shift_optional: false,
                };
                overrides.insert(id.into(), Some(custom.clone()));
                assert_eq!(row.binding_label(&overrides), keymap::format_combo(&custom));
                assert!(row.overridden(&overrides));

                overrides.remove(id);
                assert_eq!(row.binding_label(&overrides), expected);
                assert!(!row.overridden(&overrides));
            }
        });
    }
}

fn settings_find_keystroke() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    }
}

fn test_runtime_status(
    name: runner_core::Runtime,
    display_name: &str,
    command: &str,
    state: runner_core::protocol::runtime::RuntimeRowState,
) -> runner_core::protocol::runtime::RuntimeExecutableStatus {
    runner_core::protocol::runtime::RuntimeExecutableStatus {
        install_command: None,
        can_install: false,
        install_missing_tool: None,
        launch_options: Default::default(),
        name,
        display_name: display_name.into(),
        command: command.into(),
        default_model: None,
        default_effort: None,
        detected_path: (state == runner_core::protocol::runtime::RuntimeRowState::Detected)
            .then(|| format!("/usr/local/bin/{command}")),
        override_path: None,
        effective_command: (state == runner_core::protocol::runtime::RuntimeRowState::Detected)
            .then(|| format!("/usr/local/bin/{command}")),
        effective_source: None,
        state,
        invalid_reason: None,
        installed_version: None,
        available_version: None,
        min_version: None,
        below_minimum: false,
        sign_in: Default::default(),
        execution_preference: Default::default(),
        wsl_supported: runner_core::wsl_paths::wsl_v1_supported(name),
        wsl: None,
    }
}

#[test]
fn settings_find_shortcut_focuses_visible_search_selects_query_and_resets_pane_scroll() {
    use gpui::{point, size, TestAppContext, VisualTestContext};
    use runner_core::protocol::runtime::{
        RuntimeRowState, RuntimeStatusResponse, ShellDiscoveryStatus,
    };

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        keymap::install_bindings(
            cx,
            &keymap::KeymapOverrides::new(),
            keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "settings-find-shortcut".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    let find_key = settings_find_keystroke();

    // General pane: focuses left-rail "Search settings..." and selects existing query on repeat.
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::General, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(root.settings_page.search.read(cx).text().is_empty());
        assert!(root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
    })
    .unwrap();
    visual.simulate_input("term");
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert_eq!(root.settings_page.search.read(cx).text(), "term");
        root.focus_settings_page(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    visual.simulate_input("font");
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        assert_eq!(
            root.settings_page.search.read(cx).text(),
            "font",
            "re-pressing Find should select the existing query so typing replaces it"
        );
    })
    .unwrap();

    // Unfocused and root-focused fallbacks on Settings still reach the search field.
    host.update(&mut visual, |_, window, cx| {
        window.blur(cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        root.root_focus.focus(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
    })
    .unwrap();

    // Shortcuts pane: focuses shortcut_search, resets content scroll, and selects existing query.
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Shortcuts, window, cx);
        root.settings_page
            .content_scroll
            .set_offset(point(px(0.), px(-240.)));
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(root
            .settings_page
            .shortcut_search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        assert!(!root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        assert_eq!(root.settings_page.content_scroll.offset().y, px(0.));
    })
    .unwrap();
    visual.simulate_input("zoom");
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert_eq!(root.settings_page.shortcut_search.read(cx).text(), "zoom");
        root.focus_settings_page(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    visual.simulate_input("pin");
    visual.run_until_parked();
    host.update(&mut visual, |root, _, cx| {
        assert_eq!(root.settings_page.shortcut_search.read(cx).text(), "pin");
    })
    .unwrap();

    // Archived pane: focuses archived search and resets content scroll.
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Archived, window, cx);
        root.settings_page
            .content_scroll
            .set_offset(point(px(0.), px(-180.)));
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        let archived_search = root
            .settings_page
            .archived
            .as_ref()
            .unwrap()
            .read(cx)
            .search_field();
        assert!(archived_search.read(cx).focus_handle().is_focused(window));
        assert!(!root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        assert_eq!(root.settings_page.content_scroll.offset().y, px(0.));
    })
    .unwrap();

    // Agents pane: list and General tab focus left-rail search; installed Skills/MCP tabs focus
    // their pane search and reset scroll; uninstalled agent falls back to left-rail search.
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Agents, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let agents = host
        .read_with(&visual, |root, cx| {
            let agents = root.settings_page.agents.clone().unwrap();
            assert!(!agents.read(cx).is_loading());
            agents
        })
        .unwrap();
    agents.update(&mut visual, |pane, cx| {
        pane.set_status_for_test(
            RuntimeStatusResponse {
                shell: ShellDiscoveryStatus {
                    shell: Some("/bin/zsh".into()),
                    outcome: None,
                    duration_ms: None,
                    checking: false,
                    using_last_known_good: false,
                    last_known_good_captured_at: None,
                },
                npm_available: false,
                runtimes: vec![
                    test_runtime_status(
                        runner_core::Runtime::Codex,
                        "Codex",
                        "codex",
                        RuntimeRowState::Detected,
                    ),
                    test_runtime_status(
                        runner_core::Runtime::Pi,
                        "pi",
                        "pi",
                        RuntimeRowState::NotFound,
                    ),
                ],
                wsl: None,
            },
            cx,
        );
    });
    visual.run_until_parked();

    // Agents list -> left-rail search.
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        root.focus_settings_page(window, cx);
    })
    .unwrap();

    // Installed Codex -> General tab -> left-rail search.
    agents.update(&mut visual, |pane, cx| {
        pane.open_runtime(runner_core::Runtime::Codex, cx);
    });
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        root.focus_settings_page(window, cx);
    })
    .unwrap();

    // Installed Codex -> Skills tab -> skills search + scroll reset.
    agents.update(&mut visual, |pane, cx| {
        pane.select_tab_for_test(settings::agents::AgentTab::Skills, cx);
    });
    host.update(&mut visual, |root, _, _| {
        root.settings_page
            .content_scroll
            .set_offset(point(px(0.), px(-160.)));
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        let skills_search = agents.read(cx).skills.read(cx).search_field();
        assert!(skills_search.read(cx).focus_handle().is_focused(window));
        assert_eq!(root.settings_page.content_scroll.offset().y, px(0.));
        root.focus_settings_page(window, cx);
    })
    .unwrap();

    // Installed Codex -> MCP tab -> mcp search + scroll reset.
    agents.update(&mut visual, |pane, cx| {
        pane.select_tab_for_test(settings::agents::AgentTab::Mcp, cx);
    });
    host.update(&mut visual, |root, _, _| {
        root.settings_page
            .content_scroll
            .set_offset(point(px(0.), px(-160.)));
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        let mcp_search = agents.read(cx).mcp.read(cx).search_field();
        assert!(mcp_search.read(cx).focus_handle().is_focused(window));
        assert_eq!(root.settings_page.content_scroll.offset().y, px(0.));
        root.focus_settings_page(window, cx);
    })
    .unwrap();

    // Uninstalled agent (NotFound) still renders supported Skills/MCP tabs: Skills focuses
    // skills.search and resets scroll, while General and unsupported MCP fall back to the rail.
    agents.update(&mut visual, |pane, cx| {
        pane.open_runtime(runner_core::Runtime::Pi, cx);
    });
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        root.focus_settings_page(window, cx);
    })
    .unwrap();

    agents.update(&mut visual, |pane, cx| {
        pane.select_tab_for_test(settings::agents::AgentTab::Skills, cx);
    });
    host.update(&mut visual, |root, _, _| {
        root.settings_page
            .content_scroll
            .set_offset(point(px(0.), px(-160.)));
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        let skills_search = agents.read(cx).skills.read(cx).search_field();
        assert!(skills_search.read(cx).focus_handle().is_focused(window));
        assert!(!root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        assert_eq!(root.settings_page.content_scroll.offset().y, px(0.));
        root.focus_settings_page(window, cx);
    })
    .unwrap();

    agents.update(&mut visual, |pane, cx| {
        pane.select_tab_for_test(settings::agents::AgentTab::Mcp, cx);
    });
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
    })
    .unwrap();
}

#[test]
fn settings_find_shortcut_yields_to_recording_popups_and_overlays() {
    use gpui::{size, TestAppContext, VisualTestContext};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        keymap::install_bindings(
            cx,
            &keymap::KeymapOverrides::new(),
            keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "settings-find-guards".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    let find_key = settings_find_keystroke();

    // 1. Shortcut recording still captures Cmd+F / Ctrl+F instead of jumping to search.
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Shortcuts, window, cx);
        root.start_shortcut_recording("new-chat", window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(!root
            .settings_page
            .shortcut_search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        assert!(!root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        #[cfg(target_os = "macos")]
        {
            assert!(root.shortcut_recording_active());
            assert!(root.settings_page.shortcut_conflict.is_some());
        }
        #[cfg(any(windows, target_os = "linux"))]
        {
            assert!(!root.shortcut_recording_active());
            let saved = root
                .settings(cx)
                .keymap_overrides
                .get("new-chat")
                .and_then(|combo| combo.as_ref())
                .expect("Ctrl+F should be recorded as the new-chat override");
            assert_eq!(saved.code, "KeyF");
            assert!(saved.ctrl);
        }
        root.finish_shortcut_recording(window, cx);
        root.reset_shortcut_overrides(window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    // 2. Open StyledSelect dropdown prevents stealing focus behind the menu.
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::General, window, cx);
        root.settings_page
            .language
            .read(cx)
            .focus_handle()
            .focus(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes("space");
    visual.run_until_parked();
    host.read_with(&visual, |root, cx| {
        assert!(root.settings_page.language.read(cx).is_open());
    })
    .unwrap();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(root.settings_page.language.read(cx).is_open());
        assert!(!root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        root.settings_page
            .language
            .update(cx, |select, cx| select.close(cx));
        root.focus_settings_page(window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    // 3. Open Usage popover blocks Find in Settings.
    host.update(&mut visual, |root, _, _| {
        root.usage.open = true;
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(!root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        root.usage.close();
    })
    .unwrap();
    visual.run_until_parked();

    // 4. Open Sidebar status menu blocks Find in Settings.
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Sidebar, window, cx);
        root.settings_page.sidebar.status_menu_open = true;
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(!root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        root.settings_page.sidebar.close_status_menu();
    })
    .unwrap();
    visual.run_until_parked();

    // 5. Expanded background-task list mounted outside SETTINGS_CHROME blocks Find (both inside
    // chrome and on the outside-chrome interceptor path); collapsing to the pill unblocks it.
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::General, window, cx);
        root.agent_tasks
            .apply(vec![runner_core::protocol::RuntimeUpdateTask {
                install_command: None,
                id: "codex".into(),
                runtime: runner_core::Runtime::Codex,
                kind: runner_core::protocol::RuntimeTaskKind::Update,
                state: runner_core::protocol::RuntimeUpdateState::Running,
                from_version: Some("0.166.0".into()),
                to_version: Some("0.167.0".into()),
                step: "Updating…".into(),
                message: None,
                exit_code: None,
                installed_version: None,
                running_sessions: 0,
            }]);
        root.agent_tasks.open = true;
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("BACKGROUND_TASK_LIST").is_some());

    // Inside SETTINGS_CHROME -> FindInSettings action yields.
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(!root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        // Outside SETTINGS_CHROME (focused task-list button via Tab navigation) -> interceptor yields.
        root.root_focus.focus(window, cx);
        window.focus_prev(cx);
    })
    .unwrap();
    visual.run_until_parked();
    let task_button_focus = host
        .update(&mut visual, |root, window, cx| {
            let focused = window
                .focused(cx)
                .expect("focus_prev should focus a background-task button");
            assert!(
                !root.settings_page_contains_focused(window, cx),
                "background-task button focus must sit outside SETTINGS_CHROME"
            );
            focused
        })
        .unwrap();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(task_button_focus.is_focused(window));
        assert!(!root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        // Unfocused outside SETTINGS_CHROME -> interceptor yields while list is open.
        window.blur(cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(!root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        // Collapsed pill alone does not block Settings search.
        root.agent_tasks.open = false;
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(find_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(root
            .settings_page
            .search
            .read(cx)
            .focus_handle()
            .is_focused(window));
        root.agent_tasks.apply(Vec::new());
    })
    .unwrap();
}
