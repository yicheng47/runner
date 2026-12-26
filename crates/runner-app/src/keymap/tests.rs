use super::*;

fn combo_for(code: &str, shift: bool) -> KeyCombo {
    key_combo(code, true, false, false, shift, None, false)
}

fn default_of(entry: &KeymapEntry) -> &KeyCombo {
    entry
        .default
        .as_ref()
        .unwrap_or_else(|| panic!("{} has no default binding", entry.id))
}

#[test]
fn find_in_terminal_follows_toggle_terminal_drawer_and_reaches_the_open_bar() {
    let ids = entries().iter().map(|entry| entry.id).collect::<Vec<_>>();
    let drawer = ids
        .iter()
        .position(|id| *id == "toggle-terminal-drawer")
        .unwrap();
    assert_eq!(ids[drawer + 1], "find-in-terminal");
    let entry = entry("find-in-terminal").unwrap();
    assert_eq!(entry.scope, KeymapScope::Terminal);
    assert!(!entry.fixed);
    assert_eq!(
        binding_strings(default_of(entry)),
        [platform_default("cmd-f")]
    );
    #[cfg(target_os = "macos")]
    assert_eq!(format_combo(default_of(entry)), "⌘F");
    assert!(find_conflict(default_of(entry), entry.id, &KeymapOverrides::new()).is_none());
    let predicate =
        gpui::KeyBindingContextPredicate::parse(binding_context(entry, default_of(entry)).unwrap())
            .unwrap();
    for (stack, reaches) in [
        (&["Root", "Terminal"][..], true),
        (&["Root", "TerminalFind", "TextInput"][..], true),
        (&["Root", "TextInput"][..], false),
    ] {
        let contexts = stack
            .iter()
            .map(|context| gpui::KeyContext::parse(context).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            predicate.depth_of(&contexts).is_some(),
            reaches,
            "{stack:?}"
        );
    }
}

#[test]
fn terminal_drawer_binding_is_only_available_in_missions() {
    let entry = entry("toggle-terminal-drawer").unwrap();
    assert_eq!(binding_context(entry, default_of(entry)), Some("Mission"));
}

#[test]
#[cfg(target_os = "macos")]
fn registry_matches_the_shipped_defaults_and_fixed_entries() {
    assert_eq!(entries().len(), 46);
    assert_eq!(entries().iter().filter(|entry| entry.fixed).count(), 12);
    assert_eq!(format_combo(default_of(entry("commands").unwrap())), "⇧⌘P");
    assert!(!entry("commands").unwrap().fixed);
    assert_eq!(
        format_combo(default_of(entry("toggle-session-info").unwrap())),
        "⌘I"
    );
    assert!(!entry("toggle-session-info").unwrap().fixed);
    assert!(entry("new-window").unwrap().fixed);
    assert!(entry("close-pane").unwrap().fixed);
    assert!(entry("system-close-window").unwrap().fixed);
    assert_eq!(format_combo(default_of(entry("close-pane").unwrap())), "⌘W");
    assert_eq!(
        format_combo(default_of(entry("system-close-window").unwrap())),
        "⇧⌘W"
    );
    assert!(entry("copy").is_none());
    assert_eq!(
        format_combo(default_of(entry("new-window").unwrap())),
        "⇧⌘N"
    );
    assert_eq!(
        format_combo(default_of(entry("page-previous").unwrap())),
        "⇧⌘["
    );
    assert_eq!(format_combo(default_of(entry("zoom-in").unwrap())), "⌘+");
    assert_eq!(
        format_combo(default_of(entry("stop-session").unwrap())),
        "⇧⌘X"
    );
    assert_eq!(
        format_combo(default_of(entry("resume-session").unwrap())),
        "⇧⌘R"
    );
    assert_eq!(
        format_combo(default_of(entry("split-pane-right").unwrap())),
        "⌘D"
    );
    assert_eq!(
        format_combo(default_of(entry("split-pane-down").unwrap())),
        "⇧⌘D"
    );
    assert_eq!(
        format_combo(default_of(entry("toggle-maximize-pane").unwrap())),
        "⇧⌘↩"
    );
    assert!(!entry("toggle-maximize-pane").unwrap().fixed);
    assert_eq!(
        format_combo(default_of(entry("new-terminal").unwrap())),
        "⌘T"
    );
    assert_eq!(format_combo(default_of(entry("pin-tab").unwrap())), "⌥⌘P");
    assert_eq!(
        format_combo(default_of(entry("toggle-right-sidebar").unwrap())),
        "⌘/"
    );
    assert_eq!(
        format_combo(default_of(entry("show-files").unwrap())),
        "⇧⌘E"
    );
    assert_eq!(
        format_combo(default_of(entry("show-changes").unwrap())),
        "⇧⌘G"
    );
    assert_eq!(
        format_combo(default_of(entry("show-sessions").unwrap())),
        "⇧⌘S"
    );
    assert_eq!(
        format_combo(default_of(entry("switch-computer").unwrap())),
        "⇧⌘H"
    );
    assert_eq!(entry("return-to-this-computer").unwrap().default, None);
    assert_eq!(entry("reconnect-computer").unwrap().default, None);
    assert_eq!(
        entry("pane-previous").unwrap().default,
        entry("mission-tab-previous").unwrap().default
    );
}

#[test]
fn tab_shortcuts_are_global_fixed_and_ignore_overrides() {
    let ids = (1..=9)
        .map(|index| format!("select-tab-{index}"))
        .collect::<Vec<_>>();
    let tab_entries = tab_selection_entries().collect::<Vec<_>>();
    assert_eq!(
        tab_entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        ids.iter().map(String::as_str).collect::<Vec<_>>()
    );
    for (index, entry) in (1..=9).zip(tab_entries) {
        assert_eq!(entry.title(), format!("Go to tab {index}"));
        assert_eq!(entry.scope, KeymapScope::Global);
        assert!(entry.fixed);
        assert_eq!(
            binding_strings(default_of(entry)),
            [platform_default(&format!("cmd-{index}"))]
        );
        assert_eq!(binding_context(entry, default_of(entry)), None);
        let overrides =
            KeymapOverrides::from([(entry.id.to_owned(), Some(combo_for("KeyP", false)))]);
        assert_eq!(effective_binding(entry.id, &overrides), entry.default);
    }
}

#[test]
fn fixed_shortcuts_turn_off_but_stay_reserved() {
    let mut overrides = KeymapOverrides::from([
        ("close-pane".to_owned(), None),
        ("new-window".to_owned(), Some(combo_for("KeyP", false))),
    ]);
    assert_eq!(effective_binding("close-pane", &overrides), None);
    assert!(is_overridden("close-pane", &overrides));
    assert_eq!(
        effective_binding("new-window", &overrides),
        entry("new-window").unwrap().default
    );
    assert!(!is_overridden("new-window", &overrides));

    overrides.insert("select-tab-3".into(), None);
    assert!(!tab_selection_unbound(&overrides));
    assert!(effective_binding("select-tab-3", &overrides).is_some());
    assert!(!is_overridden("select-tab-3", &overrides));
    for entry in tab_selection_entries() {
        overrides.insert(entry.id.into(), None);
    }
    assert!(tab_selection_unbound(&overrides));
    assert!(tab_selection_entries().all(|entry| effective_binding(entry.id, &overrides).is_none()));
    assert!(is_overridden("select-tab-1", &overrides));

    let tab_one = default_of(entry("select-tab-1").unwrap()).clone();
    assert_eq!(
        find_conflict(&tab_one, "new-chat", &overrides).unwrap().id,
        "select-tab-1"
    );
}

#[test]
fn overrides_preserve_null_and_absent_as_different_states() {
    let mut overrides = KeymapOverrides::new();
    assert_eq!(
        effective_binding("command-palette", &overrides),
        entry("command-palette").unwrap().default
    );
    overrides.insert("command-palette".into(), None);
    assert_eq!(effective_binding("command-palette", &overrides), None);
    overrides.insert("new-window".into(), Some(combo_for("KeyP", false)));
    assert_eq!(
        effective_binding("new-window", &overrides),
        entry("new-window").unwrap().default
    );
}

#[test]
fn normalization_drops_unknown_and_malformed_values() {
    let values = serde_json::from_value::<BTreeMap<String, serde_json::Value>>(serde_json::json!({
        "command-palette": null,
        "toggle-sidebar": {
            "meta": true, "ctrl": false, "alt": false, "shift": false, "code": "KeyP"
        },
        "zoom-in": { "meta": "yes", "code": "Equal" },
        "zoom-out": {
            "meta": true, "ctrl": false, "alt": false, "shift": false, "code": "a-b"
        },
        "unknown": {
            "meta": true, "ctrl": false, "alt": false, "shift": false, "code": "KeyU"
        }
    }))
    .unwrap();
    let normalized = normalize_override_values(values);
    assert_eq!(normalized.len(), 2);
    assert!(normalized.contains_key("command-palette"));
    assert!(normalized["command-palette"].is_none());
    assert_eq!(normalized["toggle-sidebar"].as_ref().unwrap().code, "KeyP");
    assert!(!normalized.contains_key("zoom-out"));
}

#[test]
fn conflicts_follow_scope_overlap_and_refuse_conflicting_restore() {
    let mut overrides = KeymapOverrides::new();
    overrides.insert("pane-previous".into(), Some(combo_for("KeyJ", false)));
    overrides.insert(
        "mission-tab-next".into(),
        entry("pane-previous").unwrap().default.clone(),
    );
    assert!(find_conflict(
        default_of(entry("pane-previous").unwrap()),
        "pane-previous",
        &overrides
    )
    .is_none());

    overrides.insert(
        "toggle-sidebar".into(),
        entry("pane-previous").unwrap().default.clone(),
    );
    let conflict = clear_override("pane-previous", &mut overrides).unwrap_err();
    assert_eq!(conflict.id, "toggle-sidebar");
    assert!(overrides.contains_key("pane-previous"));
}

#[test]
fn conflicts_include_system_owned_shortcuts_and_distinct_close_keys() {
    let overrides = KeymapOverrides::new();
    let reserved = reserved_entries()
        .iter()
        .find(|entry| entry.id == "system-toggle-fullscreen")
        .unwrap();
    let conflict = find_conflict(default_of(reserved), "new-chat", &overrides).unwrap();
    assert_eq!(conflict.id, "system-toggle-fullscreen");
    let copy = reserved_entries()
        .iter()
        .find(|entry| entry.id == "copy")
        .unwrap();
    assert_eq!(
        find_conflict(default_of(copy), "new-chat", &overrides)
            .unwrap()
            .id,
        "copy"
    );
    for id in ["close-pane", "system-close-window"] {
        let close = entry(id).unwrap();
        assert!(find_conflict(default_of(close), id, &overrides).is_none());
        assert_eq!(
            find_conflict(default_of(close), "new-chat", &overrides)
                .unwrap()
                .id,
            id
        );
    }
}

#[test]
fn fixed_modal_confirm_wins_user_global_overrides_at_every_control_depth() {
    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        let key = Keystroke::parse_with_os(&platform_default("cmd-enter"), cx.platform_info().os)
            .unwrap();
        for (id, global_action) in [
            ("new-terminal", &NewTerminal as &dyn gpui::Action),
            ("new-mission", &NewMission),
            ("zoom-reset", &ZoomReset),
        ] {
            let overrides =
                KeymapOverrides::from([(id.into(), Some(default_combo("cmd-enter", None, false)))]);
            install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
            for (context, action) in [("StartChat", &ConfirmStartChat as &dyn gpui::Action)] {
                for nested in [false, true] {
                    let mut contexts = vec![
                        gpui::KeyContext::parse("Root").unwrap(),
                        gpui::KeyContext::parse(context).unwrap(),
                    ];
                    if nested {
                        contexts.push(gpui::KeyContext::parse("TextInput").unwrap());
                    }
                    let bindings = cx.key_bindings();
                    let bindings = bindings.borrow();
                    assert!(bindings
                        .bindings_for_input(std::slice::from_ref(&key), &contexts)
                        .0[0]
                        .action()
                        .partial_eq(action));
                }
            }
            let bindings = cx.key_bindings();
            let bindings = bindings.borrow();
            assert!(bindings
                .bindings_for_input(
                    std::slice::from_ref(&key),
                    &[gpui::KeyContext::parse("Root").unwrap()]
                )
                .0[0]
                .action()
                .partial_eq(global_action));
        }
    });
}

#[test]
fn create_bindings_are_global_rebindable_and_modal_keys_stay_out_of_settings() {
    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        for (id, action) in [
            ("new-terminal", &NewTerminal as &dyn gpui::Action),
            ("new-mission", &NewMission as &dyn gpui::Action),
        ] {
            assert_eq!(entry(id).unwrap().scope, KeymapScope::Global);
            assert!(!entry(id).unwrap().fixed);
            for combo in [
                entry(id).unwrap().default.clone(),
                Some(combo_for("KeyP", true)),
                None,
            ] {
                let overrides = KeymapOverrides::from([(id.into(), combo.clone())]);
                install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
                let keymap = cx.key_bindings();
                let keymap = keymap.borrow();
                let bindings = keymap.bindings_for_action(action).collect::<Vec<_>>();
                assert_eq!(bindings.len(), usize::from(combo.is_some()));
                if let Some(combo) = combo {
                    assert!(bindings[0].predicate().is_none());
                    assert_eq!(
                        bindings[0].match_keystrokes(&[Keystroke::parse_with_os(
                            &binding_strings(&combo)[0],
                            cx.platform_info().os,
                        )
                        .unwrap()]),
                        Some(false)
                    );
                }
            }
        }
        install_bindings(
            cx,
            &KeymapOverrides::new(),
            TerminalCtrlKeys::RunnerFirst,
            true,
        );
        let bindings = cx.key_bindings();
        let bindings = bindings.borrow();
        assert_eq!(bindings.bindings_for_action(&ConfirmStartChat).count(), 1);
        assert!(
            entries()
                .iter()
                .all(|entry| !entry.id.starts_with("confirm-")
                    && !entry.id.starts_with("start-chat-"))
        );
    });
    assert_eq!(
        fixed_shortcut("cmd-enter"),
        format_combo(&default_combo("cmd-enter", None, false))
    );
}

#[test]
fn installed_close_keys_match_fixed_defaults_without_a_focus_context() {
    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        install_bindings(
            cx,
            &KeymapOverrides::new(),
            TerminalCtrlKeys::RunnerFirst,
            false,
        );
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        for (id, action) in [
            ("close-pane", &CloseTab as &dyn gpui::Action),
            ("system-close-window", &CloseWindow as &dyn gpui::Action),
        ] {
            let bindings = keymap.bindings_for_action(action).collect::<Vec<_>>();
            assert_eq!(bindings.len(), 1);
            assert!(bindings[0].predicate().is_none());
            let key = Keystroke::parse_with_os(
                &binding_strings(default_of(entry(id).unwrap()))[0],
                cx.platform_info().os,
            )
            .unwrap();
            assert_eq!(bindings[0].match_keystrokes(&[key]), Some(false));
        }
        #[cfg(any(windows, target_os = "linux"))]
        assert!(keymap
            .all_bindings_for_input(&[Keystroke::parse("ctrl-w").unwrap()])
            .is_empty());
    });
}

#[test]
fn stop_and_resume_defaults_have_no_conflicts() {
    let overrides = KeymapOverrides::new();
    for id in ["stop-session", "resume-session"] {
        let entry = entry(id).unwrap();
        assert!(
            find_conflict(default_of(entry), id, &overrides).is_none(),
            "{id}"
        );
    }
}

#[test]
fn capture_validity_and_formatting_match_the_react_contract() {
    let bare = KeyEventLike {
        meta: false,
        ctrl: false,
        alt: false,
        shift: false,
        code: "KeyK".into(),
        key: "k".into(),
    };
    assert!(combo_from_event(&bare).is_none());
    let function = KeyEventLike {
        code: "F12".into(),
        key: "f12".into(),
        ..bare.clone()
    };
    assert_eq!(format_combo(&combo_from_event(&function).unwrap()), "F12");
    assert!(combo_from_keystroke(&Keystroke::parse("cmd-f24").unwrap()).is_some());
    assert!(combo_from_keystroke(&Keystroke::parse("cmd-f25").unwrap()).is_none());
    let plus = KeyEventLike {
        meta: true,
        shift: true,
        code: "Equal".into(),
        key: "+".into(),
        ..bare
    };
    assert_eq!(
        format_combo(&combo_from_event(&plus).unwrap()),
        if cfg!(target_os = "linux") {
            "Shift+Super++"
        } else if cfg!(windows) {
            "Shift+Win++"
        } else {
            "⇧⌘+"
        }
    );
}

#[test]
fn shift_optional_matches_both_zoom_in_forms_only() {
    let combo = default_of(entry("zoom-in").unwrap()).clone();
    #[cfg(target_os = "macos")]
    assert_eq!((combo.meta, combo.ctrl, combo.alt), (true, false, false));
    for shift in [false, true] {
        assert!(combo_matches_event(
            &combo,
            &KeyEventLike {
                meta: combo.meta,
                ctrl: combo.ctrl,
                alt: combo.alt,
                shift,
                code: "Equal".into(),
                key: if shift { "+" } else { "=" }.into(),
            }
        ));
    }
    let ordinary = combo_for("Equal", false);
    assert!(!combo_matches_event(
        &ordinary,
        &KeyEventLike {
            meta: true,
            ctrl: false,
            alt: false,
            shift: true,
            code: "Equal".into(),
            key: "+".into(),
        }
    ));
}

#[test]
#[cfg(target_os = "macos")]
fn registry_defaults_compile_to_gpui_runtime_keystrokes() {
    type ExpectedBinding<'a> = (&'a str, &'a str, bool, bool, bool, bool);
    type ExpectedEntry<'a> = (&'a str, &'a [ExpectedBinding<'a>]);
    let expected: [ExpectedEntry<'_>; 40] = [
        (
            "new-window",
            &[("shift-cmd-n", "n", true, false, false, true)],
        ),
        ("new-chat", &[("cmd-n", "n", true, false, false, false)]),
        (
            "command-palette",
            &[("cmd-k", "k", true, false, false, false)],
        ),
        (
            "commands",
            &[("shift-cmd-p", "p", true, false, false, true)],
        ),
        (
            "search-files",
            &[("shift-cmd-o", "o", true, false, false, true)],
        ),
        (
            "toggle-sidebar",
            &[("cmd-s", "s", true, false, false, false)],
        ),
        (
            "switch-sidebar-view",
            &[("cmd-.", ".", true, false, false, false)],
        ),
        (
            "toggle-terminal-drawer",
            &[("alt-f12", "f12", false, false, true, false)],
        ),
        (
            "open-settings",
            &[("cmd-,", ",", true, false, false, false)],
        ),
        (
            "page-previous",
            &[("cmd-{", "{", true, false, false, false)],
        ),
        ("page-next", &[("cmd-}", "}", true, false, false, false)]),
        (
            "zoom-in",
            &[
                ("cmd-=", "=", true, false, false, false),
                ("cmd-+", "+", true, false, false, false),
            ],
        ),
        ("zoom-out", &[("cmd--", "-", true, false, false, false)]),
        ("zoom-reset", &[("cmd-0", "0", true, false, false, false)]),
        ("select-tab-1", &[("cmd-1", "1", true, false, false, false)]),
        ("select-tab-2", &[("cmd-2", "2", true, false, false, false)]),
        ("select-tab-3", &[("cmd-3", "3", true, false, false, false)]),
        ("select-tab-4", &[("cmd-4", "4", true, false, false, false)]),
        ("select-tab-5", &[("cmd-5", "5", true, false, false, false)]),
        ("select-tab-6", &[("cmd-6", "6", true, false, false, false)]),
        ("select-tab-7", &[("cmd-7", "7", true, false, false, false)]),
        ("select-tab-8", &[("cmd-8", "8", true, false, false, false)]),
        ("select-tab-9", &[("cmd-9", "9", true, false, false, false)]),
        ("pin-tab", &[("alt-cmd-p", "p", true, false, true, false)]),
        (
            "pane-previous",
            &[("cmd-[", "[", true, false, false, false)],
        ),
        ("pane-next", &[("cmd-]", "]", true, false, false, false)]),
        (
            "split-pane-right",
            &[("cmd-d", "d", true, false, false, false)],
        ),
        (
            "split-pane-down",
            &[("shift-cmd-d", "d", true, false, false, true)],
        ),
        (
            "toggle-maximize-pane",
            &[("shift-cmd-enter", "enter", true, false, false, true)],
        ),
        ("close-pane", &[("cmd-w", "w", true, false, false, false)]),
        (
            "system-close-window",
            &[("shift-cmd-w", "w", true, false, false, true)],
        ),
        (
            "stop-session",
            &[("shift-cmd-x", "x", true, false, false, true)],
        ),
        (
            "resume-session",
            &[("shift-cmd-r", "r", true, false, false, true)],
        ),
        (
            "toggle-right-sidebar",
            &[("cmd-/", "/", true, false, false, false)],
        ),
        (
            "show-files",
            &[("shift-cmd-e", "e", true, false, false, true)],
        ),
        (
            "show-changes",
            &[("shift-cmd-g", "g", true, false, false, true)],
        ),
        (
            "show-sessions",
            &[("shift-cmd-s", "s", true, false, false, true)],
        ),
        (
            "mission-tab-previous",
            &[("cmd-[", "[", true, false, false, false)],
        ),
        (
            "mission-tab-next",
            &[("cmd-]", "]", true, false, false, false)],
        ),
        (
            "switch-computer",
            &[("shift-cmd-h", "h", true, false, false, true)],
        ),
    ];

    for (id, bindings) in expected {
        assert_eq!(
            binding_strings(default_of(entry(id).unwrap())),
            bindings
                .iter()
                .map(|(binding, ..)| (*binding).to_owned())
                .collect::<Vec<_>>(),
            "{id}"
        );
        for (binding, key, platform, ctrl, alt, shift) in bindings {
            assert_eq!(
                Keystroke::parse(binding).unwrap(),
                Keystroke {
                    modifiers: gpui::Modifiers {
                        platform: *platform,
                        control: *ctrl,
                        alt: *alt,
                        shift: *shift,
                        ..Default::default()
                    },
                    key: (*key).to_owned(),
                    key_char: None,
                },
                "{id}: {binding}"
            );
        }
    }

    let recorded_bracket = combo_for("BracketLeft", true);
    assert_eq!(binding_strings(&recorded_bracket), ["cmd-{"]);
    assert_eq!(
        Keystroke::parse_with_os(&binding_strings(&recorded_bracket)[0], host_os()).unwrap(),
        Keystroke {
            modifiers: gpui::Modifiers {
                platform: true,
                ..Default::default()
            },
            key: "{".into(),
            key_char: None,
        }
    );

    let recorded_letter = combo_for("KeyK", true);
    assert_eq!(binding_strings(&recorded_letter), ["shift-cmd-k"]);
    assert!(
        Keystroke::parse_with_os(&binding_strings(&recorded_letter)[0], host_os())
            .unwrap()
            .modifiers
            .shift
    );
}
#[test]
#[cfg(target_os = "macos")]
fn macos_registry_defaults_match_expected_combos() {
    let expected: [(&str, Option<KeyCombo>); 54] = [
        (
            "new-window",
            Some(key_combo("KeyN", true, false, false, true, None, false)),
        ),
        (
            "new-chat",
            Some(key_combo("KeyN", true, false, false, false, None, false)),
        ),
        (
            "new-terminal",
            Some(key_combo("KeyT", true, false, false, false, None, false)),
        ),
        (
            "new-mission",
            Some(key_combo("KeyM", true, false, false, true, None, false)),
        ),
        (
            "command-palette",
            Some(key_combo("KeyK", true, false, false, false, None, false)),
        ),
        (
            "commands",
            Some(key_combo("KeyP", true, false, false, true, None, false)),
        ),
        (
            "toggle-session-info",
            Some(key_combo("KeyI", true, false, false, false, None, false)),
        ),
        (
            "toggle-sidebar",
            Some(key_combo("KeyS", true, false, false, false, None, false)),
        ),
        (
            "switch-sidebar-view",
            Some(key_combo("Period", true, false, false, false, None, false)),
        ),
        (
            "toggle-terminal-drawer",
            Some(key_combo("F12", false, false, true, false, None, false)),
        ),
        (
            "find-in-terminal",
            Some(key_combo("KeyF", true, false, false, false, None, false)),
        ),
        (
            "open-settings",
            Some(key_combo("Comma", true, false, false, false, None, false)),
        ),
        (
            "page-previous",
            Some(key_combo(
                "BracketLeft",
                true,
                false,
                false,
                true,
                None,
                false,
            )),
        ),
        (
            "page-next",
            Some(key_combo(
                "BracketRight",
                true,
                false,
                false,
                true,
                None,
                false,
            )),
        ),
        (
            "zoom-in",
            Some(key_combo(
                "Equal",
                true,
                false,
                false,
                false,
                Some("+"),
                true,
            )),
        ),
        (
            "zoom-out",
            Some(key_combo("Minus", true, false, false, false, None, false)),
        ),
        (
            "zoom-reset",
            Some(key_combo("Digit0", true, false, false, false, None, false)),
        ),
        (
            "select-tab-1",
            Some(key_combo("Digit1", true, false, false, false, None, false)),
        ),
        (
            "select-tab-2",
            Some(key_combo("Digit2", true, false, false, false, None, false)),
        ),
        (
            "select-tab-3",
            Some(key_combo("Digit3", true, false, false, false, None, false)),
        ),
        (
            "select-tab-4",
            Some(key_combo("Digit4", true, false, false, false, None, false)),
        ),
        (
            "select-tab-5",
            Some(key_combo("Digit5", true, false, false, false, None, false)),
        ),
        (
            "select-tab-6",
            Some(key_combo("Digit6", true, false, false, false, None, false)),
        ),
        (
            "select-tab-7",
            Some(key_combo("Digit7", true, false, false, false, None, false)),
        ),
        (
            "select-tab-8",
            Some(key_combo("Digit8", true, false, false, false, None, false)),
        ),
        (
            "select-tab-9",
            Some(key_combo("Digit9", true, false, false, false, None, false)),
        ),
        (
            "pin-tab",
            Some(key_combo("KeyP", true, false, true, false, None, false)),
        ),
        (
            "pane-previous",
            Some(key_combo(
                "BracketLeft",
                true,
                false,
                false,
                false,
                None,
                false,
            )),
        ),
        (
            "pane-next",
            Some(key_combo(
                "BracketRight",
                true,
                false,
                false,
                false,
                None,
                false,
            )),
        ),
        (
            "split-pane-right",
            Some(key_combo("KeyD", true, false, false, false, None, false)),
        ),
        (
            "split-pane-down",
            Some(key_combo("KeyD", true, false, false, true, None, false)),
        ),
        (
            "toggle-maximize-pane",
            Some(key_combo("Enter", true, false, false, true, None, false)),
        ),
        (
            "close-pane",
            Some(key_combo("KeyW", true, false, false, false, None, false)),
        ),
        (
            "system-close-window",
            Some(key_combo("KeyW", true, false, false, true, None, false)),
        ),
        (
            "stop-session",
            Some(key_combo("KeyX", true, false, false, true, None, false)),
        ),
        (
            "resume-session",
            Some(key_combo("KeyR", true, false, false, true, None, false)),
        ),
        (
            "toggle-right-sidebar",
            Some(key_combo("Slash", true, false, false, false, None, false)),
        ),
        (
            "show-files",
            Some(key_combo("KeyE", true, false, false, true, None, false)),
        ),
        (
            "show-changes",
            Some(key_combo("KeyG", true, false, false, true, None, false)),
        ),
        (
            "show-sessions",
            Some(key_combo("KeyS", true, false, false, true, None, false)),
        ),
        (
            "search-files",
            Some(key_combo("KeyO", true, false, false, true, None, false)),
        ),
        (
            "mission-tab-previous",
            Some(key_combo(
                "BracketLeft",
                true,
                false,
                false,
                false,
                None,
                false,
            )),
        ),
        (
            "mission-tab-next",
            Some(key_combo(
                "BracketRight",
                true,
                false,
                false,
                false,
                None,
                false,
            )),
        ),
        (
            "switch-computer",
            Some(key_combo("KeyH", true, false, false, true, None, false)),
        ),
        ("return-to-this-computer", None),
        ("reconnect-computer", None),
        (
            "system-quit",
            Some(key_combo("KeyQ", true, false, false, false, None, false)),
        ),
        (
            "system-quit-stop",
            Some(key_combo("KeyQ", true, false, true, false, None, false)),
        ),
        (
            "system-hide",
            Some(key_combo("KeyH", true, false, false, false, None, false)),
        ),
        (
            "system-hide-others",
            Some(key_combo("KeyH", true, false, true, false, None, false)),
        ),
        (
            "system-minimize",
            Some(key_combo("KeyM", true, false, false, false, None, false)),
        ),
        (
            "system-toggle-fullscreen",
            Some(key_combo("KeyF", true, true, false, false, None, false)),
        ),
        (
            "copy",
            Some(key_combo("KeyC", true, false, false, false, None, false)),
        ),
        (
            "system-paste",
            Some(key_combo("KeyV", true, false, false, false, None, false)),
        ),
    ];
    let actual = entries()
        .iter()
        .chain(reserved_entries())
        .map(|entry| (entry.id, &entry.default))
        .collect::<Vec<_>>();
    assert_eq!(
        serde_json::to_vec(&actual).unwrap(),
        serde_json::to_vec(expected.as_slice()).unwrap()
    );
}

#[test]
fn windows_defaults_replace_command_with_control() {
    for (macos, windows) in [
        ("cmd-n", "ctrl-n"),
        ("cmd-w", "ctrl-shift-w"),
        ("cmd-t", "ctrl-shift-t"),
        ("shift-cmd-m", "shift-ctrl-m"),
        ("cmd-enter", "ctrl-enter"),
        ("shift-cmd-w", "alt-f4"),
        ("shift-cmd-n", "shift-ctrl-n"),
        ("cmd-d", "ctrl-shift-d"),
        ("shift-cmd-d", "alt-shift-d"),
        ("cmd-k", "ctrl-shift-k"),
        ("cmd-s", "ctrl-b"),
        ("alt-cmd-p", "alt-ctrl-p"),
        ("cmd-/", "ctrl-/"),
        ("shift-cmd-e", "shift-ctrl-e"),
        ("shift-cmd-g", "shift-ctrl-g"),
        ("shift-cmd-s", "shift-ctrl-s"),
        ("shift-cmd-h", "shift-ctrl-h"),
        ("shift-cmd-k", "shift-ctrl-k"),
        ("shift-cmd-p", "shift-ctrl-p"),
        ("shift-cmd-r", "shift-ctrl-r"),
        ("shift-cmd-x", "shift-ctrl-x"),
        ("shift-cmd-z", "shift-ctrl-z"),
        ("cmd-c", "ctrl-c"),
        ("cmd-v", "ctrl-v"),
        ("cmd-h", "ctrl-h"),
        ("cmd-alt-h", "ctrl-alt-h"),
        ("cmd-,", "ctrl-,"),
        ("cmd--", "ctrl--"),
        ("cmd-1", "ctrl-1"),
        ("cmd-[", "ctrl-["),
        ("shift-cmd-[", "shift-ctrl-["),
        ("cmd-]", "ctrl-]"),
        ("shift-cmd-]", "shift-ctrl-]"),
        ("cmd-{", "ctrl-{"),
        ("cmd-}", "ctrl-}"),
        ("cmd-left", "ctrl-left"),
        ("ctrl-cmd-f", "f11"),
        ("cmd-f", "ctrl-shift-f"),
        ("cmd-i", "ctrl-shift-i"),
        ("alt-f12", "alt-f12"),
    ] {
        let actual = windows_default(macos);
        assert_eq!(actual, windows, "{macos}");
        let keystroke = Keystroke::parse_with_os(&actual, gpui::OperatingSystem::Windows).unwrap();
        assert!(!keystroke.modifiers.platform);
        assert!(code_from_gpui_key(&keystroke.key).is_some(), "{macos}");
        #[cfg(target_os = "macos")]
        assert_eq!(platform_default(macos).as_bytes(), macos.as_bytes());
    }
    for entry in entries().iter().chain(reserved_entries()) {
        let Some(default) = entry.default.as_ref() else {
            continue;
        };
        for binding in binding_strings(default) {
            assert_ne!(windows_default(&binding), "ctrl-w", "{}", entry.id);
            let windows = Keystroke::parse_with_os(
                &windows_default(&binding),
                gpui::OperatingSystem::Windows,
            )
            .unwrap();
            assert!(!windows.modifiers.platform, "{}", entry.id);
            assert!(code_from_gpui_key(&windows.key).is_some(), "{}", entry.id);
            if windows.key.len() == 1 && windows.key.as_bytes()[0].is_ascii_alphabetic() {
                assert!(
                    windows.modifiers.control || windows.modifiers.alt,
                    "{}",
                    entry.id
                );
            }
            // Ctrl+Alt is AltGr text input on Windows and many Linux layouts;
            // pin-tab (#1482) explicitly uses Ctrl+Alt+P and stays out of TextInput.
            if entries().contains(entry) && entry.id != "pin-tab" {
                assert!(
                    !(windows.modifiers.control && windows.modifiers.alt),
                    "{}",
                    entry.id
                );
            }
        }
    }
}

#[test]
fn windows_defaults_have_no_unexpected_scope_collisions() {
    let defaults = entries()
        .iter()
        .chain(reserved_entries())
        .filter(|entry| {
            !matches!(
                entry.id,
                "system-quit"
                    | "system-quit-stop"
                    | "system-hide"
                    | "system-hide-others"
                    | "system-minimize"
            )
        })
        .filter_map(|entry| {
            let default = entry.default.as_ref()?;
            let binding = windows_default(&binding_strings(default)[0]);
            let keystroke =
                Keystroke::parse_with_os(&binding, gpui::OperatingSystem::Windows).unwrap();
            let mut combo = combo_from_keystroke(&keystroke).unwrap();
            combo.shift_optional = default.shift_optional;
            Some((entry, combo))
        })
        .collect::<Vec<_>>();
    for (index, (left, left_combo)) in defaults.iter().enumerate() {
        for (right, right_combo) in &defaults[index + 1..] {
            assert!(
                !left.scope.overlaps(right.scope) || !combos_collide(left_combo, right_combo),
                "{} collides with {}",
                left.id,
                right.id
            );
        }
    }
    let fullscreen = Keystroke::parse_with_os(
        &windows_default("ctrl-cmd-f"),
        gpui::OperatingSystem::Windows,
    )
    .unwrap();
    assert_eq!(
        code_from_gpui_key(&fullscreen.key),
        Some(("F11".into(), false))
    );
}

#[test]
fn default_navigation_reaches_terminals_and_user_overrides_keep_their_modifiers() {
    let ids = [
        "new-chat",
        "command-palette",
        "commands",
        "page-previous",
        "page-next",
    ];
    for id in ids {
        let entry = entry(id).unwrap();
        assert_eq!(
            binding_context(entry, default_of(entry)),
            Some(
                if matches!(id, "new-chat" | "command-palette" | "commands") {
                    "!(TextInput && !LauncherSearch) && !Settings"
                } else {
                    "!TextInput && !Settings"
                }
            )
        );
        let user_combo = key_combo("KeyP", false, true, false, false, None, false);
        let overrides = KeymapOverrides::from([(id.into(), Some(user_combo.clone()))]);
        assert_eq!(effective_binding(id, &overrides), Some(user_combo.clone()));
        assert_eq!(binding_strings(&user_combo), ["ctrl-p"]);
        assert_eq!(
            binding_context(entry, &user_combo),
            if cfg!(any(windows, target_os = "linux")) {
                binding_context(entry, default_of(entry))
            } else {
                Some("!TextInput && !Settings && !Terminal")
            }
        );
        let alt_combo = key_combo("KeyP", false, false, true, false, None, false);
        assert_eq!(
            binding_context(entry, &alt_combo),
            Some("!TextInput && !Settings && !Terminal")
        );
    }
    for id in ["command-palette", "toggle-sidebar"] {
        let entry = entry(id).unwrap();
        let predicate = gpui::KeyBindingContextPredicate::parse(
            binding_context(entry, default_of(entry)).unwrap(),
        )
        .unwrap();
        for (stack, fires) in [
            (&["Root"][..], true),
            (&["Root", "LauncherSearch", "TextInput"][..], true),
            (&["Root", "TextInput"][..], false),
            (&["Root", "Settings", "TextInput"][..], false),
        ] {
            let contexts = stack
                .iter()
                .map(|context| gpui::KeyContext::parse(context).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(predicate.eval(&contexts), fires, "{id} {stack:?}");
        }
    }
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
fn windows_table_has_no_command_modifier_or_quit_binding() {
    for entry in entries().iter().chain(reserved_entries()) {
        assert!(!matches!(
            entry.id,
            "system-quit"
                | "system-quit-stop"
                | "system-hide"
                | "system-hide-others"
                | "system-minimize"
        ));
        let Some(default) = entry.default.as_ref() else {
            continue;
        };
        assert!(!default.meta, "{}", entry.id);
        for binding in binding_strings(default) {
            assert!(!binding.contains("cmd-"), "{}: {binding}", entry.id);
            assert!(
                !Keystroke::parse_with_os(&binding, host_os())
                    .unwrap()
                    .modifiers
                    .platform
            );
        }
        if entries().iter().any(|candidate| candidate.id == entry.id) {
            assert!(
                find_conflict(default, entry.id, &KeymapOverrides::new()).is_none(),
                "{}",
                entry.id
            );
        }
    }
    for (id, hint) in [
        ("new-chat", "Ctrl+N"),
        ("new-terminal", "Ctrl+Shift+T"),
        ("new-mission", "Ctrl+Shift+M"),
        ("new-window", "Ctrl+Shift+N"),
        ("command-palette", "Ctrl+Shift+K"),
        ("commands", "Ctrl+Shift+P"),
        ("search-files", "Ctrl+Shift+O"),
        ("toggle-session-info", "Ctrl+Shift+I"),
        ("toggle-sidebar", "Ctrl+B"),
        ("switch-sidebar-view", "Ctrl+."),
        ("pin-tab", "Ctrl+Alt+P"),
        ("toggle-right-sidebar", "Ctrl+/"),
        ("show-files", "Ctrl+Shift+E"),
        ("show-changes", "Ctrl+Shift+G"),
        ("show-sessions", "Ctrl+Shift+S"),
        ("switch-computer", "Ctrl+Shift+H"),
        ("split-pane-right", "Ctrl+Shift+D"),
        ("split-pane-down", "Alt+Shift+D"),
        ("toggle-maximize-pane", "Ctrl+Shift+Enter"),
        ("close-pane", "Ctrl+Shift+W"),
        ("system-close-window", "Alt+F4"),
        ("stop-session", "Ctrl+Shift+X"),
        ("resume-session", "Ctrl+Shift+R"),
        ("pane-previous", "Ctrl+["),
        ("pane-next", "Ctrl+]"),
        ("mission-tab-previous", "Ctrl+["),
        ("mission-tab-next", "Ctrl+]"),
        ("page-previous", "Ctrl+Shift+["),
        ("page-next", "Ctrl+Shift+]"),
        ("open-settings", "Ctrl+,"),
        ("zoom-in", "Ctrl++"),
        ("find-in-terminal", "Ctrl+Shift+F"),
    ] {
        assert_eq!(format_combo(default_of(entry(id).unwrap())), hint);
    }
    assert_eq!(entry("return-to-this-computer").unwrap().default, None);
    assert_eq!(entry("reconnect-computer").unwrap().default, None);
    let copy = reserved_entries()
        .iter()
        .find(|entry| entry.id == "copy")
        .unwrap();
    assert_eq!(format_combo(default_of(copy)), "Ctrl+C");
    assert!(find_conflict(
        &key_combo("KeyQ", false, true, false, true, None, false),
        "new-chat",
        &KeymapOverrides::new()
    )
    .is_none());
}

fn fired(cx: &App, key: &str, stack: &[&str]) -> Option<Box<dyn gpui::Action>> {
    let contexts = stack
        .iter()
        .map(|context| gpui::KeyContext::parse(context).unwrap())
        .collect::<Vec<_>>();
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    keymap
        .bindings_for_input(
            &[Keystroke::parse_with_os(key, cx.platform_info().os).unwrap()],
            &contexts,
        )
        .0
        .first()
        .map(|binding| binding.action().boxed_clone())
}

fn assert_fires(cx: &App, key: &str, stack: &[&str], action: Option<&dyn gpui::Action>) {
    let actual = fired(cx, key, stack);
    match (action, &actual) {
        (Some(expected), Some(actual)) => {
            assert!(
                actual.partial_eq(expected),
                "{key} in {stack:?}: {actual:?}"
            )
        }
        (None, None) => {}
        _ => panic!("{key} in {stack:?}: expected {action:?}, got {actual:?}"),
    }
}

#[test]
fn zoom_keys_and_their_rebinds_step_the_file_text_only_in_the_viewer() {
    let mut overrides = KeymapOverrides::new();
    let rebound = combo_for("KeyK", false);
    overrides.insert("zoom-in".into(), Some(rebound.clone()));
    let rebound = binding_strings(&rebound)[0].clone();
    let reset = binding_strings(default_of(entry("zoom-reset").unwrap()))[0].clone();
    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
        for viewer in [
            &["Root", "FileViewer"][..],
            &["Root", "FileViewer", "TextInput"],
        ] {
            assert_fires(cx, &rebound, viewer, Some(&crate::ZoomFileIn));
            assert_fires(cx, &reset, viewer, Some(&ZoomReset));
        }
        for elsewhere in [TERMINAL, SIDEBAR] {
            assert_fires(cx, &rebound, elsewhere, Some(&ZoomIn));
            assert_fires(cx, &reset, elsewhere, Some(&ZoomReset));
        }
    });
}

const TERMINAL: &[&str] = &["Root", "ChatSplit", "Terminal"];
const MISSION_TERMINAL: &[&str] = &["Root", "Mission", "Terminal"];
const SIDEBAR: &[&str] = &["Root"];

#[test]
fn minimize_keeps_command_m_on_macos_and_no_ctrl_m_elsewhere() {
    let minimize = reserved_entries()
        .iter()
        .find(|entry| entry.id == "system-minimize");
    assert_eq!(minimize.is_some(), cfg!(target_os = "macos"));
    assert!(entries().iter().all(|entry| entry.id != "system-minimize"));
    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        for mode in [
            TerminalCtrlKeys::RunnerFirst,
            TerminalCtrlKeys::TerminalFirst,
        ] {
            install_bindings(cx, &KeymapOverrides::new(), mode, false);
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            let bindings = keymap
                .bindings_for_action(&crate::Minimize)
                .collect::<Vec<_>>();
            #[cfg(target_os = "macos")]
            {
                assert_eq!(bindings.len(), 1);
                assert!(bindings[0].predicate().is_none());
                assert_eq!(
                    bindings[0].match_keystrokes(&[Keystroke::parse("cmd-m").unwrap()]),
                    Some(false)
                );
            }
            #[cfg(any(windows, target_os = "linux"))]
            {
                assert!(bindings.is_empty());
                assert!(keymap
                    .all_bindings_for_input(&[Keystroke::parse("ctrl-m").unwrap()])
                    .is_empty());
            }
        }
    });
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
fn windows_defaults_leave_terminal_editing_keys_to_terminals() {
    for (id, binding) in [
        ("split-pane-right", "ctrl-shift-d"),
        ("split-pane-down", "alt-shift-d"),
        ("command-palette", "ctrl-shift-k"),
        ("commands", "ctrl-shift-p"),
        ("toggle-sidebar", "ctrl-b"),
    ] {
        assert_eq!(binding_strings(default_of(entry(id).unwrap())), [binding]);
    }
    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        for mode in [
            TerminalCtrlKeys::RunnerFirst,
            TerminalCtrlKeys::TerminalFirst,
        ] {
            install_bindings(cx, &KeymapOverrides::new(), mode, false);
            for key in ["ctrl-d", "ctrl-k", "ctrl-s", "ctrl-m"] {
                assert_fires(cx, key, TERMINAL, None);
            }
            for stack in [TERMINAL, SIDEBAR] {
                assert_fires(cx, "ctrl-shift-d", stack, Some(&SplitPaneRight));
                assert_fires(cx, "alt-shift-d", stack, Some(&SplitPaneDown));
                assert_fires(cx, "ctrl-shift-k", stack, Some(&CommandPalette));
                assert_fires(cx, "ctrl-shift-p", stack, Some(&OpenCommands));
            }
            assert_fires(cx, "ctrl-b", SIDEBAR, Some(&ToggleSidebar));
        }
    });
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
fn terminal_first_frees_bare_ctrl_defaults_only_inside_terminals() {
    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        type FreedKey<'a> = (&'a str, &'a [&'a str], &'a [&'a str], &'a dyn gpui::Action);
        let bare: [FreedKey<'_>; 7] = [
            ("ctrl-n", TERMINAL, SIDEBAR, &NewTab),
            ("ctrl-b", TERMINAL, SIDEBAR, &ToggleSidebar),
            ("ctrl-.", TERMINAL, SIDEBAR, &SwitchSidebarView),
            (
                "ctrl-/",
                &["Root RightSidebar", "Mission", "Terminal"],
                &["Root RightSidebar"],
                &ToggleRightSidebar,
            ),
            (
                "ctrl-[",
                TERMINAL,
                &["Root", "ChatSplit"],
                &FocusPreviousPane,
            ),
            (
                "ctrl-]",
                MISSION_TERMINAL,
                &["Root", "Mission"],
                &MissionTabNext,
            ),
            ("ctrl-1", TERMINAL, SIDEBAR, &SelectTab1),
        ];
        install_bindings(
            cx,
            &KeymapOverrides::new(),
            TerminalCtrlKeys::RunnerFirst,
            false,
        );
        for (key, inside, _, action) in bare {
            assert_fires(cx, key, inside, Some(action));
        }
        assert_fires(cx, "ctrl-,", TERMINAL, Some(&OpenSettings));

        install_bindings(
            cx,
            &KeymapOverrides::new(),
            TerminalCtrlKeys::TerminalFirst,
            false,
        );
        for (key, inside, outside, action) in bare {
            assert_fires(cx, key, inside, None);
            assert_fires(cx, key, outside, Some(action));
        }
        assert_fires(cx, "ctrl-,", TERMINAL, None);
        for (key, action) in [
            ("ctrl-shift-k", &CommandPalette as &dyn gpui::Action),
            ("ctrl-shift-p", &OpenCommands),
            ("ctrl-shift-d", &SplitPaneRight),
            ("ctrl-v", &Paste),
            ("ctrl-=", &ZoomIn),
            ("ctrl-+", &ZoomIn),
            ("ctrl--", &ZoomOut),
            ("ctrl-0", &ZoomReset),
            ("ctrl-shift-t", &NewTerminal),
        ] {
            assert_fires(cx, key, TERMINAL, Some(action));
        }
        assert_fires(
            cx,
            "ctrl-shift-f",
            &["Root", "TerminalFind", "TextInput"],
            Some(&FindInTerminal),
        );
    });
}

#[test]
fn switch_sidebar_view_dispatches_defaults_rebinds_and_unbinding() {
    let entry = entry("switch-sidebar-view").unwrap();
    assert!(!entry.fixed);
    assert_eq!(default_of(entry).code, "Period");
    assert_eq!(windows_default("cmd-."), "ctrl-.");
    let default_key = binding_strings(default_of(entry))[0].clone();
    let bare = key_combo("KeyJ", false, true, false, false, None, false);
    let overrides = KeymapOverrides::from([(entry.id.into(), Some(bare))]);
    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        install_bindings(
            cx,
            &KeymapOverrides::new(),
            TerminalCtrlKeys::RunnerFirst,
            false,
        );
        const TEAM_FILTER: &[&str] = &["Root", "SidebarTeamFilter", "TextInput"];
        const LAUNCHER_SEARCH: &[&str] = &["Root", "LauncherSearch", "TextInput"];
        for stack in [
            TERMINAL,
            MISSION_TERMINAL,
            SIDEBAR,
            TEAM_FILTER,
            LAUNCHER_SEARCH,
        ] {
            assert_fires(cx, &default_key, stack, Some(&SwitchSidebarView));
        }
        for stack in [&["Root", "TextInput"][..], &["Root", "Settings"]] {
            assert_fires(cx, &default_key, stack, None);
        }
        install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
        for stack in [SIDEBAR, TEAM_FILTER, LAUNCHER_SEARCH] {
            assert_fires(cx, &default_key, stack, None);
        }
        for stack in [TERMINAL, TEAM_FILTER, LAUNCHER_SEARCH] {
            assert_fires(cx, "ctrl-j", stack, Some(&SwitchSidebarView));
        }
        install_bindings(cx, &overrides, TerminalCtrlKeys::TerminalFirst, false);
        for stack in [TERMINAL, MISSION_TERMINAL] {
            assert_fires(cx, "ctrl-j", stack, None);
        }
        for stack in [SIDEBAR, TEAM_FILTER, LAUNCHER_SEARCH] {
            assert_fires(cx, "ctrl-j", stack, Some(&SwitchSidebarView));
        }
        let unbound = KeymapOverrides::from([(entry.id.into(), None)]);
        install_bindings(cx, &unbound, TerminalCtrlKeys::RunnerFirst, false);
        assert_fires(cx, &default_key, SIDEBAR, None);
        assert_fires(cx, "ctrl-j", SIDEBAR, None);
        install_bindings(
            cx,
            &KeymapOverrides::new(),
            TerminalCtrlKeys::RunnerFirst,
            false,
        );
        assert_fires(cx, &default_key, SIDEBAR, Some(&SwitchSidebarView));
    });
}

#[test]
fn terminal_first_follows_the_effective_binding() {
    let bare = key_combo("KeyJ", false, true, false, false, None, false);
    let shifted = key_combo("KeyJ", false, true, false, true, None, false);
    let bare_zoom = key_combo("KeyU", false, true, false, false, None, false);
    let overrides = KeymapOverrides::from([
        ("new-terminal".to_owned(), Some(bare.clone())),
        ("new-mission".to_owned(), Some(shifted.clone())),
        ("zoom-reset".to_owned(), Some(bare_zoom.clone())),
        (
            "split-pane-right".to_owned(),
            Some(key_combo("KeyY", false, true, false, false, None, false)),
        ),
    ]);
    assert!(frees_for_terminal(entry("new-terminal").unwrap(), &bare));
    assert!(!frees_for_terminal(entry("new-mission").unwrap(), &shifted));
    assert!(!frees_for_terminal(
        entry("zoom-reset").unwrap(),
        &bare_zoom
    ));
    assert!(!frees_for_terminal(
        entry("new-terminal").unwrap(),
        &key_combo("KeyJ", true, false, false, false, None, false)
    ));
    assert!(!frees_for_terminal(
        entry("new-terminal").unwrap(),
        &key_combo("KeyJ", false, true, true, false, None, false)
    ));
    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
        assert_fires(cx, "ctrl-j", TERMINAL, Some(&NewTerminal));
        assert_fires(cx, "ctrl-y", TERMINAL, Some(&SplitPaneRight));

        install_bindings(cx, &overrides, TerminalCtrlKeys::TerminalFirst, false);
        assert_fires(cx, "ctrl-j", TERMINAL, None);
        assert_fires(cx, "ctrl-j", MISSION_TERMINAL, None);
        assert_fires(cx, "ctrl-j", SIDEBAR, Some(&NewTerminal));
        assert_fires(cx, "ctrl-y", TERMINAL, None);
        assert_fires(cx, "ctrl-y", SIDEBAR, Some(&SplitPaneRight));
        assert_fires(cx, "ctrl-shift-j", TERMINAL, Some(&NewMission));
        assert_fires(cx, "ctrl-u", TERMINAL, Some(&ZoomReset));
        // macOS defaults use ⌘ and are never freed.
        #[cfg(target_os = "macos")]
        for (key, action) in [
            ("cmd-n", &NewTab as &dyn gpui::Action),
            ("cmd-s", &ToggleSidebar),
            ("cmd-1", &SelectTab1),
        ] {
            assert_fires(cx, key, TERMINAL, Some(action));
        }
    });
}

#[test]
fn terminal_first_contexts_parse_and_keep_their_outside_rules() {
    let combo = key_combo("KeyJ", false, true, false, false, None, false);
    let in_terminal = TERMINAL
        .iter()
        .map(|context| gpui::KeyContext::parse(context).unwrap())
        .collect::<Vec<_>>();
    for entry in entries() {
        let context = installed_context(entry, &combo, TerminalCtrlKeys::TerminalFirst);
        let reaches_terminal = context.as_deref().is_none_or(|context| {
            gpui::KeyBindingContextPredicate::parse(context)
                .unwrap()
                .depth_of(&in_terminal)
                .is_some()
        });
        if frees_for_terminal(entry, &combo) {
            assert!(!reaches_terminal, "{}", entry.id);
        } else {
            assert!(entry.id.starts_with("zoom-"), "{}", entry.id);
            assert!(reaches_terminal, "{}", entry.id);
        }
        assert_eq!(
            installed_context(entry, &combo, TerminalCtrlKeys::RunnerFirst).as_deref(),
            binding_context(entry, &combo),
            "{}",
            entry.id
        );
    }
    let settings = entry("open-settings").unwrap();
    let predicate = gpui::KeyBindingContextPredicate::parse(
        &installed_context(settings, &combo, TerminalCtrlKeys::TerminalFirst).unwrap(),
    )
    .unwrap();
    let in_settings_field =
        ["Root", "Settings", "TextInput"].map(|context| gpui::KeyContext::parse(context).unwrap());
    assert!(predicate.depth_of(&in_settings_field).is_some());
    let toggle = entry("toggle-sidebar").unwrap();
    let predicate = gpui::KeyBindingContextPredicate::parse(
        &installed_context(toggle, &combo, TerminalCtrlKeys::TerminalFirst).unwrap(),
    )
    .unwrap();
    assert!(!predicate.eval(&in_settings_field));
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
fn saved_ctrl_k_palette_override_follows_the_terminal_policy() {
    let ctrl_k = key_combo("KeyK", false, true, false, false, None, false);
    let overrides = KeymapOverrides::from([("command-palette".to_owned(), Some(ctrl_k))]);
    let launcher: &[&str] = &["Root", "LauncherSearch", "TextInput"];
    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
        for stack in [TERMINAL, launcher, SIDEBAR] {
            assert_fires(cx, "ctrl-k", stack, Some(&CommandPalette));
        }
        assert_fires(cx, "ctrl-shift-k", TERMINAL, None);
        assert_fires(cx, "ctrl-shift-p", TERMINAL, Some(&OpenCommands));
        assert_fires(cx, "ctrl-k", &["Root", "Settings", "TextInput"], None);

        install_bindings(cx, &overrides, TerminalCtrlKeys::TerminalFirst, false);
        assert_fires(cx, "ctrl-k", TERMINAL, None);
        for stack in [launcher, SIDEBAR] {
            assert_fires(cx, "ctrl-k", stack, Some(&CommandPalette));
        }
    });
}

#[test]
fn right_sidebar_pin_and_remote_defaults_have_no_conflicts_and_honor_contexts() {
    let overrides = KeymapOverrides::new();
    for entry in entries() {
        if let Some(default) = entry.default.as_ref() {
            assert!(
                find_conflict(default, entry.id, &overrides).is_none(),
                "default conflict for {}",
                entry.id
            );
        }
    }

    // Ctrl+/ is freed inside terminals under Terminal first.
    let ctrl_slash = key_combo("Slash", false, true, false, false, None, false);
    assert!(frees_for_terminal(
        entry("toggle-right-sidebar").unwrap(),
        &ctrl_slash
    ));
    assert!(installed_context(
        entry("toggle-right-sidebar").unwrap(),
        &ctrl_slash,
        TerminalCtrlKeys::TerminalFirst
    )
    .unwrap()
    .contains("!Terminal"));

    // Unassigned defaults: return-to-this-computer & reconnect-computer.
    for id in ["return-to-this-computer", "reconnect-computer"] {
        let mut custom = KeymapOverrides::new();
        assert_eq!(effective_binding(id, &custom), None);
        assert_eq!(shortcut_hint(id, &custom), None);
        assert!(!is_overridden(id, &custom));
        let bound = combo_for("KeyL", true);
        custom.insert(id.into(), Some(bound.clone()));
        assert_eq!(effective_binding(id, &custom), Some(bound.clone()));
        assert_eq!(shortcut_hint(id, &custom), Some(format_combo(&bound)));
        assert!(is_overridden(id, &custom));
        assert_eq!(clear_override(id, &mut custom), Ok(true));
        assert_eq!(effective_binding(id, &custom), None);
        assert!(!is_overridden(id, &custom));
        custom.insert(id.into(), None);
        assert!(!is_overridden(id, &custom));
    }

    let toggle_key = binding_strings(default_of(entry("toggle-right-sidebar").unwrap()))[0].clone();
    let files_key = binding_strings(default_of(entry("show-files").unwrap()))[0].clone();
    let changes_key = binding_strings(default_of(entry("show-changes").unwrap()))[0].clone();
    let sessions_key = binding_strings(default_of(entry("show-sessions").unwrap()))[0].clone();
    let pin_key = binding_strings(default_of(entry("pin-tab").unwrap()))[0].clone();
    let switch_key = binding_strings(default_of(entry("switch-computer").unwrap()))[0].clone();

    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);

        assert_fires(cx, &toggle_key, TERMINAL, None);
        assert_fires(cx, &toggle_key, &["Root", "Terminal"], None);
        assert_fires(cx, &toggle_key, &["Root", "FileViewer"], None);
        assert_fires(cx, &toggle_key, &["Root", "ChatSplit", "FileViewer"], None);
        assert_fires(cx, &toggle_key, SIDEBAR, None);
        assert_fires(
            cx,
            &toggle_key,
            &["Root RightSidebar", "Mission", "Terminal"],
            Some(&ToggleRightSidebar),
        );
        assert_fires(
            cx,
            &toggle_key,
            &["Root RightSidebar"],
            Some(&ToggleRightSidebar),
        );
        assert_fires(
            cx,
            &toggle_key,
            &["Root RightSidebar", "SidebarTeamFilter", "TextInput"],
            Some(&ToggleRightSidebar),
        );
        assert_fires(
            cx,
            &toggle_key,
            &["Root RightSidebar", "FileViewer"],
            Some(&ToggleRightSidebar),
        );
        assert_fires(cx, &toggle_key, &["Root", "Settings"], None);
        assert_fires(cx, &toggle_key, &["Root RightSidebar", "Settings"], None);
        assert_fires(cx, &files_key, TERMINAL, Some(&ShowFiles));
        assert_fires(cx, &files_key, &["Root", "Settings"], None);

        // Show Changes fires outside find bars, never inside TerminalFind or FileFind.
        assert_fires(cx, &changes_key, TERMINAL, Some(&ShowChanges));
        assert_fires(cx, &changes_key, MISSION_TERMINAL, Some(&ShowChanges));
        assert_fires(cx, &changes_key, SIDEBAR, Some(&ShowChanges));
        assert_fires(
            cx,
            &changes_key,
            &["Root", "TerminalFind", "TextInput"],
            None,
        );
        assert_fires(
            cx,
            &changes_key,
            &["Root", "FileViewer", "FileFind", "TextInput"],
            None,
        );
        assert_fires(cx, &changes_key, &["Root", "Settings"], None);

        // Show Sessions is Mission-scoped only.
        assert_fires(cx, &sessions_key, MISSION_TERMINAL, Some(&ShowSessions));
        assert_fires(cx, &sessions_key, &["Root", "Mission"], Some(&ShowSessions));
        assert_fires(cx, &sessions_key, TERMINAL, None);
        assert_fires(cx, &sessions_key, SIDEBAR, None);

        // Pin tab stays out of TextInput and Settings.
        assert_fires(cx, &pin_key, TERMINAL, Some(&PinTab));
        assert_fires(cx, &pin_key, SIDEBAR, Some(&PinTab));
        assert_fires(cx, &pin_key, &["Root", "TextInput"], None);
        assert_fires(cx, &pin_key, &["Root", "Settings"], None);

        // Switch computer works globally except Settings.
        assert_fires(cx, &switch_key, TERMINAL, Some(&SwitchComputer));
        assert_fires(cx, &switch_key, SIDEBAR, Some(&SwitchComputer));
        assert_fires(cx, &switch_key, &["Root", "Settings"], None);

        // Binding a custom shortcut to ReturnToThisComputer / ReconnectComputer installs it.
        let mut remote_overrides = KeymapOverrides::new();
        remote_overrides.insert(
            "return-to-this-computer".into(),
            Some(combo_for("KeyL", true)),
        );
        remote_overrides.insert("reconnect-computer".into(), Some(combo_for("KeyU", true)));
        install_bindings(cx, &remote_overrides, TerminalCtrlKeys::RunnerFirst, false);
        let return_key = binding_strings(&combo_for("KeyL", true))[0].clone();
        let reconnect_key = binding_strings(&combo_for("KeyU", true))[0].clone();
        assert_fires(cx, &return_key, TERMINAL, Some(&ReturnToThisComputer));
        assert_fires(cx, &return_key, &["Root", "Settings"], None);
        assert_fires(cx, &reconnect_key, TERMINAL, Some(&ReconnectComputer));
        assert_fires(cx, &reconnect_key, &["Root", "Settings"], None);

        // None of the new right-sidebar, Pin tab, or Remote access bindings fire while CommandPalette is open.
        for key in [
            &toggle_key,
            &files_key,
            &changes_key,
            &sessions_key,
            &pin_key,
            &switch_key,
            &return_key,
            &reconnect_key,
        ] {
            assert_fires(cx, key, &["Root", "CommandPalette", "TextInput"], None);
            assert_fires(
                cx,
                key,
                &["Root RightSidebar", "CommandPalette", "TextInput"],
                None,
            );
            assert_fires(
                cx,
                key,
                &[
                    "Root RightSidebar",
                    "Mission",
                    "CommandPalette",
                    "TextInput",
                ],
                None,
            );
        }
    });
}

#[test]
fn toggle_right_sidebar_binding_scopes_to_missions_and_archived_chats_only() {
    let default_key =
        binding_strings(default_of(entry("toggle-right-sidebar").unwrap()))[0].clone();
    let custom_alt = key_combo("KeyR", false, false, true, true, None, false);
    let custom_alt_key = binding_strings(&custom_alt)[0].clone();
    let custom_ctrl = key_combo("Slash", false, true, false, false, None, false);
    let custom_ctrl_key = binding_strings(&custom_ctrl)[0].clone();

    let live_stacks: &[&[&str]] = &[
        &["Root", "Terminal"],
        TERMINAL,
        &["Root", "FileViewer"],
        &["Root", "ChatSplit", "FileViewer"],
        &["Root", "FileViewer", "FileFind", "TextInput"],
        &["Root", "LauncherSearch", "TextInput"],
        &["Root", "SidebarTeamFilter", "TextInput"],
        SIDEBAR,
        &["Root", "Settings"],
        &["Root RightSidebar", "Settings"],
        &["Root", "CommandPalette", "TextInput"],
        &["Root RightSidebar", "CommandPalette", "TextInput"],
        &[
            "Root RightSidebar",
            "Mission",
            "CommandPalette",
            "TextInput",
        ],
    ];
    let sidebar_non_terminal_stacks: &[&[&str]] = &[
        &["Root RightSidebar"],
        &["Root RightSidebar", "SidebarTeamFilter", "TextInput"],
        &["Root RightSidebar", "Mission"],
        &["Root RightSidebar", "Mission", "MissionFeed"],
        &[
            "Root RightSidebar",
            "Mission",
            "MissionComposer",
            "TextInput",
        ],
        &["Root RightSidebar", "Mission", "FileViewer"],
        &["Root RightSidebar", "FileViewer"],
        &["Root RightSidebar", "FileViewer", "FileFind", "TextInput"],
    ];
    const SIDEBAR_MISSION_TERMINAL: &[&str] = &["Root RightSidebar", "Mission", "Terminal"];

    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        // 1. Default binding in both RunnerFirst and TerminalFirst.
        for mode in [
            TerminalCtrlKeys::RunnerFirst,
            TerminalCtrlKeys::TerminalFirst,
        ] {
            install_bindings(cx, &KeymapOverrides::new(), mode, false);
            for stack in live_stacks {
                assert_fires(cx, &default_key, stack, None);
            }
            for stack in sidebar_non_terminal_stacks {
                assert_fires(cx, &default_key, stack, Some(&ToggleRightSidebar));
            }
            let expected_mission_terminal = if cfg!(any(windows, target_os = "linux"))
                && mode == TerminalCtrlKeys::TerminalFirst
            {
                None
            } else {
                Some(&ToggleRightSidebar as &dyn gpui::Action)
            };
            assert_fires(
                cx,
                &default_key,
                SIDEBAR_MISSION_TERMINAL,
                expected_mission_terminal,
            );

            // RightSidebar on Root must NOT extend Mission-only shortcuts onto root/sidebar focus.
            for id in [
                "show-sessions",
                "toggle-terminal-drawer",
                "mission-tab-previous",
                "mission-tab-next",
            ] {
                let key = binding_strings(default_of(entry(id).unwrap()))[0].clone();
                assert_fires(cx, &key, &["Root RightSidebar"], None);
                assert_fires(
                    cx,
                    &key,
                    &["Root RightSidebar", "SidebarTeamFilter", "TextInput"],
                    None,
                );
            }
        }

        // 2. Custom non-bare-Ctrl binding follows the exact same scope.
        let custom_alt_overrides =
            KeymapOverrides::from([("toggle-right-sidebar".into(), Some(custom_alt))]);
        for mode in [
            TerminalCtrlKeys::RunnerFirst,
            TerminalCtrlKeys::TerminalFirst,
        ] {
            install_bindings(cx, &custom_alt_overrides, mode, false);
            for stack in live_stacks {
                assert_fires(cx, &custom_alt_key, stack, None);
                assert_fires(cx, &default_key, stack, None);
            }
            for stack in sidebar_non_terminal_stacks {
                assert_fires(cx, &custom_alt_key, stack, Some(&ToggleRightSidebar));
                assert_fires(cx, &default_key, stack, None);
            }
            assert_fires(
                cx,
                &custom_alt_key,
                SIDEBAR_MISSION_TERMINAL,
                Some(&ToggleRightSidebar),
            );
        }

        // 3. Custom bare-Ctrl binding (Ctrl+/) stays unbound in live terminals even in RunnerFirst,
        //    and honors TerminalFirst in mission terminals while keeping mission/archived non-terminals.
        let custom_ctrl_overrides =
            KeymapOverrides::from([("toggle-right-sidebar".into(), Some(custom_ctrl))]);
        install_bindings(
            cx,
            &custom_ctrl_overrides,
            TerminalCtrlKeys::RunnerFirst,
            false,
        );
        for stack in live_stacks {
            assert_fires(cx, &custom_ctrl_key, stack, None);
        }
        for stack in sidebar_non_terminal_stacks {
            assert_fires(cx, &custom_ctrl_key, stack, Some(&ToggleRightSidebar));
        }
        assert_fires(
            cx,
            &custom_ctrl_key,
            SIDEBAR_MISSION_TERMINAL,
            Some(&ToggleRightSidebar),
        );

        install_bindings(
            cx,
            &custom_ctrl_overrides,
            TerminalCtrlKeys::TerminalFirst,
            false,
        );
        for stack in live_stacks {
            assert_fires(cx, &custom_ctrl_key, stack, None);
        }
        for stack in sidebar_non_terminal_stacks {
            assert_fires(cx, &custom_ctrl_key, stack, Some(&ToggleRightSidebar));
        }
        assert_fires(cx, &custom_ctrl_key, SIDEBAR_MISSION_TERMINAL, None);

        // 4. Unbound toggle-right-sidebar fires nowhere.
        let unbound = KeymapOverrides::from([("toggle-right-sidebar".into(), None)]);
        install_bindings(cx, &unbound, TerminalCtrlKeys::RunnerFirst, false);
        for stack in live_stacks
            .iter()
            .chain(sidebar_non_terminal_stacks)
            .chain(std::iter::once(&SIDEBAR_MISSION_TERMINAL))
        {
            assert_fires(cx, &default_key, stack, None);
            assert_fires(cx, &custom_alt_key, stack, None);
            assert_fires(cx, &custom_ctrl_key, stack, None);
        }
    });
}

#[test]
fn default_yields_to_conflicting_saved_override_in_overlapping_scope() {
    let search_default = default_of(entry("command-palette").unwrap()).clone();
    let commands_default = default_of(entry("commands").unwrap()).clone();
    let search_key = binding_strings(&search_default)[0].clone();
    let commands_key = binding_strings(&commands_default)[0].clone();

    // Case 1: explicit override on New tab takes Command palette's default chord.
    let mut overrides = KeymapOverrides::from([("new-chat".into(), Some(search_default.clone()))]);
    assert_eq!(
        effective_binding("new-chat", &overrides),
        Some(search_default.clone())
    );
    assert_eq!(effective_binding("command-palette", &overrides), None);
    assert_eq!(
        effective_binding("commands", &overrides),
        Some(commands_default.clone())
    );
    assert_eq!(
        find_conflict(&search_default, "command-palette", &overrides)
            .unwrap()
            .id,
        "new-chat"
    );
    assert!(find_conflict(&search_default, "new-chat", &overrides).is_none());

    let launcher: &[&str] = &["Root", "LauncherSearch", "TextInput"];
    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
        for stack in [TERMINAL, SIDEBAR, launcher] {
            assert_fires(cx, &search_key, stack, Some(&NewTab));
            assert_fires(cx, &commands_key, stack, Some(&OpenCommands));
        }
    });

    // Clearing the New tab override restores Command palette's default.
    assert!(clear_override("new-chat", &mut overrides).unwrap());
    assert_eq!(
        effective_binding("command-palette", &overrides),
        Some(search_default.clone())
    );

    // Case 2: Command palette unbound and New tab takes Commands' default chord.
    let overrides = KeymapOverrides::from([
        ("command-palette".into(), None),
        ("new-chat".into(), Some(commands_default.clone())),
    ]);
    assert_eq!(
        effective_binding("new-chat", &overrides),
        Some(commands_default)
    );
    assert_eq!(effective_binding("command-palette", &overrides), None);
    assert_eq!(effective_binding("commands", &overrides), None);
    cx.update(|cx| {
        install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
        for stack in [TERMINAL, SIDEBAR, launcher] {
            assert_fires(cx, &commands_key, stack, Some(&NewTab));
            assert_fires(cx, &search_key, stack, None);
        }
    });

    // Non-overlapping scopes and ignored overrides on fixed entries never suppress defaults.
    let pane_default = default_of(entry("pane-previous").unwrap()).clone();
    let non_overlapping = KeymapOverrides::from([
        ("toggle-terminal-drawer".into(), Some(pane_default.clone())),
        ("new-window".into(), Some(search_default.clone())),
    ]);
    assert_eq!(
        effective_binding("pane-previous", &non_overlapping),
        Some(pane_default)
    );
    assert_eq!(
        effective_binding("command-palette", &non_overlapping),
        Some(search_default)
    );
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
fn saved_0_21_1_windows_shortcuts_are_not_taken_over_by_new_palette_defaults() {
    let ctrl_shift_k = key_combo("KeyK", false, true, false, true, None, false);
    let ctrl_shift_p = key_combo("KeyP", false, true, false, true, None, false);
    let ctrl_k = key_combo("KeyK", false, true, false, false, None, false);
    let launcher: &[&str] = &["Root", "LauncherSearch", "TextInput"];
    let cx = gpui::TestAppContext::single();

    // 0.21.1 config A: New tab assigned to Ctrl+Shift+K (previously unbound on Windows/Linux).
    let overrides = KeymapOverrides::from([("new-chat".into(), Some(ctrl_shift_k.clone()))]);
    assert_eq!(
        effective_binding("new-chat", &overrides),
        Some(ctrl_shift_k)
    );
    assert_eq!(effective_binding("command-palette", &overrides), None);
    assert_eq!(
        effective_binding("commands", &overrides),
        Some(ctrl_shift_p.clone())
    );
    assert_eq!(
        shortcut_hint("new-chat", &overrides).as_deref(),
        Some("Ctrl+Shift+K")
    );
    assert_eq!(shortcut_hint("command-palette", &overrides), None);
    assert_eq!(
        shortcut_hint("commands", &overrides).as_deref(),
        Some("Ctrl+Shift+P")
    );
    cx.update(|cx| {
        install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
        for stack in [TERMINAL, SIDEBAR, launcher] {
            assert_fires(cx, "ctrl-shift-k", stack, Some(&NewTab));
            assert_fires(cx, "ctrl-shift-p", stack, Some(&OpenCommands));
        }
    });

    // 0.21.1 config B: Command palette unbound and New tab assigned to Ctrl+Shift+P.
    let overrides = KeymapOverrides::from([
        ("command-palette".into(), None),
        ("new-chat".into(), Some(ctrl_shift_p.clone())),
    ]);
    assert_eq!(
        effective_binding("new-chat", &overrides),
        Some(ctrl_shift_p.clone())
    );
    assert_eq!(effective_binding("command-palette", &overrides), None);
    assert_eq!(effective_binding("commands", &overrides), None);
    assert_eq!(
        shortcut_hint("new-chat", &overrides).as_deref(),
        Some("Ctrl+Shift+P")
    );
    assert_eq!(shortcut_hint("command-palette", &overrides), None);
    assert_eq!(shortcut_hint("commands", &overrides), None);
    cx.update(|cx| {
        install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
        for stack in [TERMINAL, SIDEBAR, launcher] {
            assert_fires(cx, "ctrl-shift-p", stack, Some(&NewTab));
            assert_fires(cx, "ctrl-shift-k", stack, None);
        }
    });

    // 0.21.1 config C: Command palette moved to Ctrl+K and New tab assigned to Ctrl+Shift+P.
    let overrides = KeymapOverrides::from([
        ("command-palette".into(), Some(ctrl_k.clone())),
        ("new-chat".into(), Some(ctrl_shift_p.clone())),
    ]);
    assert_eq!(
        effective_binding("new-chat", &overrides),
        Some(ctrl_shift_p.clone())
    );
    assert_eq!(
        effective_binding("command-palette", &overrides),
        Some(ctrl_k)
    );
    assert_eq!(effective_binding("commands", &overrides), None);
    assert_eq!(
        shortcut_hint("new-chat", &overrides).as_deref(),
        Some("Ctrl+Shift+P")
    );
    assert_eq!(
        shortcut_hint("command-palette", &overrides).as_deref(),
        Some("Ctrl+K")
    );
    assert_eq!(shortcut_hint("commands", &overrides), None);
    cx.update(|cx| {
        install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
        for stack in [TERMINAL, SIDEBAR, launcher] {
            assert_fires(cx, "ctrl-shift-p", stack, Some(&NewTab));
            assert_fires(cx, "ctrl-k", stack, Some(&CommandPalette));
            assert_fires(cx, "ctrl-shift-k", stack, None);
        }
    });

    // 0.21.1 config D: Command palette explicitly saved on Ctrl+Shift+P keeps it over Commands.
    let overrides = KeymapOverrides::from([("command-palette".into(), Some(ctrl_shift_p.clone()))]);
    assert_eq!(
        effective_binding("command-palette", &overrides),
        Some(ctrl_shift_p)
    );
    assert_eq!(effective_binding("commands", &overrides), None);
    cx.update(|cx| {
        install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
        for stack in [TERMINAL, SIDEBAR, launcher] {
            assert_fires(cx, "ctrl-shift-p", stack, Some(&CommandPalette));
            assert_fires(cx, "ctrl-shift-k", stack, None);
        }
    });
}

#[test]
fn find_in_settings_binds_cmd_or_ctrl_f_only_inside_settings_and_suspends_during_recording() {
    let settings_find = if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    };
    assert!(entries()
        .iter()
        .all(|entry| entry.id != "find-in-settings" && entry.id != "search-settings"));

    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        for mode in [
            TerminalCtrlKeys::RunnerFirst,
            TerminalCtrlKeys::TerminalFirst,
        ] {
            install_bindings(cx, &KeymapOverrides::new(), mode, false);
            for stack in [
                &["Root", "Settings"][..],
                &["Root", "Settings", "TextInput"],
            ] {
                assert_fires(cx, settings_find, stack, Some(&crate::FindInSettings));
            }
            assert_fires(cx, settings_find, SIDEBAR, None);
            assert_fires(
                cx,
                settings_find,
                &["Root", "FileViewer"],
                Some(&FindInFile),
            );
            #[cfg(target_os = "macos")]
            assert_fires(cx, settings_find, TERMINAL, Some(&FindInTerminal));
            #[cfg(any(windows, target_os = "linux"))]
            {
                assert_fires(cx, "ctrl-f", TERMINAL, None);
                assert_fires(cx, "ctrl-shift-f", &["Root", "Settings"], None);
                assert_fires(cx, "ctrl-shift-f", TERMINAL, Some(&FindInTerminal));
            }
        }

        // Inside Settings, FindInSettings still wins over a global shortcut
        // explicitly rebound to Cmd+F / Ctrl+F.
        let mut overrides = KeymapOverrides::new();
        overrides.insert("find-in-terminal".into(), None);
        let find_combo =
            combo_from_keystroke(&Keystroke::parse_with_os(settings_find, host_os()).unwrap())
                .unwrap();
        overrides.insert("open-settings".into(), Some(find_combo));
        install_bindings(cx, &overrides, TerminalCtrlKeys::RunnerFirst, false);
        for stack in [
            &["Root", "Settings"][..],
            &["Root", "Settings", "TextInput"],
        ] {
            assert_fires(cx, settings_find, stack, Some(&crate::FindInSettings));
        }
        assert_fires(cx, settings_find, SIDEBAR, Some(&OpenSettings));

        // Suspending shortcuts during key recording drops FindInSettings so
        // users can record Cmd+F / Ctrl+F cleanly.
        install_bindings(
            cx,
            &KeymapOverrides::new(),
            TerminalCtrlKeys::RunnerFirst,
            true,
        );
        let keymap = cx.key_bindings();
        assert_eq!(
            keymap
                .borrow()
                .bindings_for_action(&crate::FindInSettings)
                .count(),
            0
        );
        assert_fires(cx, settings_find, &["Root", "Settings"], None);
    });

    assert!(is_settings_find_keystroke(
        &Keystroke::parse_with_os(settings_find, host_os()).unwrap()
    ));
    assert!(!is_settings_find_keystroke(
        &Keystroke::parse_with_os("ctrl-shift-f", host_os()).unwrap()
    ));
    assert!(!is_settings_find_keystroke(
        &Keystroke::parse_with_os("shift-cmd-f", host_os()).unwrap()
    ));
    #[cfg(target_os = "macos")]
    assert!(!is_settings_find_keystroke(
        &Keystroke::parse_with_os("ctrl-f", host_os()).unwrap()
    ));
    #[cfg(any(windows, target_os = "linux"))]
    assert!(!is_settings_find_keystroke(
        &Keystroke::parse_with_os("cmd-f", host_os()).unwrap()
    ));
}

#[test]
fn ctrl_insert_binds_copy_keep_selection_only_in_windows_terminals() {
    let cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        for mode in [
            TerminalCtrlKeys::RunnerFirst,
            TerminalCtrlKeys::TerminalFirst,
        ] {
            install_bindings(cx, &KeymapOverrides::new(), mode, false);
            #[cfg(windows)]
            {
                assert_fires(cx, "ctrl-insert", TERMINAL, Some(&crate::CopyKeepSelection));
                assert_fires(
                    cx,
                    "ctrl-insert",
                    MISSION_TERMINAL,
                    Some(&crate::CopyKeepSelection),
                );
                assert_fires(cx, "ctrl-c", TERMINAL, Some(&Copy));
                for outside in [
                    SIDEBAR,
                    &["Root", "TextInput"][..],
                    &["Root", "FileViewer"][..],
                    &["Root", "MissionFeed"][..],
                    &["Root", "Settings"][..],
                ] {
                    assert_fires(cx, "ctrl-insert", outside, None);
                }
                for other_insert in [
                    "insert",
                    "shift-insert",
                    "alt-insert",
                    "ctrl-shift-insert",
                    "ctrl-alt-insert",
                ] {
                    assert_fires(cx, other_insert, TERMINAL, None);
                }
            }
            #[cfg(not(windows))]
            {
                assert_fires(cx, "ctrl-insert", TERMINAL, None);
                assert_fires(cx, "ctrl-insert", MISSION_TERMINAL, None);
                assert_eq!(
                    cx.key_bindings()
                        .borrow()
                        .bindings_for_action(&crate::CopyKeepSelection)
                        .count(),
                    0
                );
            }
        }
    });
}
