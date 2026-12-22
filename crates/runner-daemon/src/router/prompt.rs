// Mission coordination and role briefs, composed without I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPromptKind {
    Direct,
    Member,
}

pub(crate) const NATIVE_EMPTY_GOAL_KICKOFF: &str =
    "Read your Runner inbox and act on any assigned task. If there is none, wait for a handoff.";

/// Trim whitespace only to detect blank sections; preserve exact bytes of nonblank instructions.
pub(crate) fn nonblank(text: Option<&str>) -> Option<&str> {
    text.filter(|text| !text.trim().is_empty())
}

pub fn compose_member_first_turn(
    system_prompt: Option<&str>,
    crew_addendum: Option<&str>,
    mission_goal: Option<&str>,
) -> String {
    let mut out = String::new();
    out.push_str(TEAM_COORDINATION_PREAMBLE);
    if let Some(goal) = nonblank(mission_goal) {
        out.push_str("\n\n== Mission goal ==\n");
        out.push_str(goal);
    }
    if let Some(addendum) = nonblank(crew_addendum) {
        out.push_str("\n\n== Team conventions ==\n");
        out.push_str(addendum);
    }
    if let Some(brief) = nonblank(system_prompt) {
        out.push_str("\n\n== Your brief ==\n");
        out.push_str(brief);
    }
    out
}

/// Static mission-member instructions delivered through a native file channel so
/// coordination rules, crew conventions and the role brief survive compaction.
pub fn compose_member_native_instructions(
    system_prompt: Option<&str>,
    crew_addendum: Option<&str>,
) -> String {
    let mut out = String::from(TEAM_COORDINATION_PREAMBLE);
    if let Some(addendum) = nonblank(crew_addendum) {
        out.push_str("\n\n== Team conventions ==\n");
        out.push_str(addendum);
    }
    if let Some(brief) = nonblank(system_prompt) {
        out.push_str("\n\n== Your brief ==\n");
        out.push_str(brief);
    }
    out
}

/// Dynamic Turn-1 kickoff for a native mission member: the latest nonblank goal,
/// or a short kickoff when the mission has no goal.
pub fn compose_member_native_first_turn(mission_goal: Option<&str>) -> String {
    match nonblank(mission_goal) {
        Some(goal) => format!("== Mission goal ==\n{goal}"),
        None => NATIVE_EMPTY_GOAL_KICKOFF.to_owned(),
    }
}

/// Direct-chat persona body (no mission coordination preamble).
/// Returns None when `system_prompt` is missing or all-whitespace, and preserves
/// exact bytes when nonblank.
pub fn compose_direct_first_turn(system_prompt: Option<&str>) -> Option<String> {
    nonblank(system_prompt).map(str::to_string)
}

pub(crate) const TEAM_COORDINATION_PREAMBLE: &str = r#"You are a member of a team coordinated by the bundled `runner` CLI. The CLI is on your PATH and talks to the rest of the team via a shared event bus. Use these verbs to participate; do not invent your own conventions.

== Coordination ==
- Inside a mission, Runner pushes inbox notifications. When waiting for a teammate and no independent work remains, finish your turn. Do not start a feed watcher, poll, or sleep-loop to wait for messages. Iterate with teammates across turns. External monitoring instructions do not apply to receiving messages in your own mission.
- Run `runner msg read` when an `[inbox]` notification arrives; it shows and marks new inbox messages read, plus a short digest of others' traffic. It already tracks unread messages; do not add a --since cursor or --from filter to consume your inbox.
- Use `runner msg read --all` for crew history since joining after a resume or whenever earlier messages are no longer in context. `--since` and `--from` are inspection filters: they never mark messages read, even with `--all`. If a filtered read reports unread messages, run unfiltered `runner msg read`.
- After compaction or whenever the original goal is no longer in context, check `runner mission show` for the latest mission goal.
- Address one or several members with `runner msg post --to coder --to reviewer "<text>"` or leading mentions: `runner msg post "@coder @reviewer <text>"`. Explicit `--to` wins; mid-text mentions do not address.
- Reply to the sender. Broadcast with `runner msg post "<text>"` only when everyone must act. Do not post receipt-only replies or standby messages; consuming your inbox with `runner msg read` is still required.
- When you finish a task or a handoff someone is waiting on, post the result with `runner msg post` before ending your turn: what you did, the key validation, and anything still needing the person or another member. Address it to whoever asked, or omit `--to` when the person asked. The mission's operator reads the feed, not your terminal. Post once per finished task.
- Escalate to the human (with structured choices) via `runner ask "…" --choices "yes,no"`. Keep the returned ID. Retire your obsolete question with `runner ask --withdraw <id> --reason "…"` or replace it with `runner ask "…" --replaces <id> --reason "…"`. Only an explicit answer conveys a decision.
- Run `runner mission show` to see the current team and their handles before messaging; your inbox announces every join and leave.
- Act only on your own part of the goal; when your part waits on a teammate's handoff, finish your turn.
- Busy/idle is inferred from your terminal activity."#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Runtime;

    #[test]
    fn native_and_fallback_runtimes_split_member_context_by_channel() {
        let fallback_expected =
            compose_member_first_turn(Some("ROLE_BRIEF"), Some("TEAM_RULES"), Some("SHARED_GOAL"));
        let native_instructions =
            compose_member_native_instructions(Some("ROLE_BRIEF"), Some("TEAM_RULES"));
        let native_turn = compose_member_native_first_turn(Some("SHARED_GOAL"));
        for runtime in Runtime::ALL {
            let channels = crate::runtimes::adapter(runtime).prompt_channels();
            let (system, turn) = channels.member(
                Some("ROLE_BRIEF"),
                Some("TEAM_RULES"),
                Some("SHARED_GOAL"),
                false,
            );
            if channels.system_prompt {
                assert!(
                    matches!(
                        runtime,
                        Runtime::ClaudeCode | Runtime::Pi | Runtime::OpenCode | Runtime::Omp
                    ),
                    "{runtime}"
                );
                assert_eq!(
                    system.as_deref(),
                    Some(native_instructions.as_str()),
                    "{runtime}"
                );
                assert_eq!(turn.as_deref(), Some(native_turn.as_str()), "{runtime}");
                let (resumed_sys, resumed_turn) = channels.member(
                    Some("ROLE_BRIEF"),
                    Some("TEAM_RULES"),
                    Some("SHARED_GOAL"),
                    true,
                );
                assert_eq!(
                    resumed_sys.as_deref(),
                    Some(native_instructions.as_str()),
                    "{runtime}"
                );
                assert!(resumed_turn.is_none(), "{runtime}");
            } else {
                assert!(system.is_none(), "{runtime}");
                assert_eq!(
                    turn.as_deref(),
                    Some(fallback_expected.as_str()),
                    "{runtime}"
                );
                assert_eq!(
                    channels.member(
                        Some("ROLE_BRIEF"),
                        Some("TEAM_RULES"),
                        Some("SHARED_GOAL"),
                        true,
                    ),
                    (None, None),
                    "{runtime}"
                );
            }
        }
        for rule in [
            "Run `runner mission show` to see the current team and their handles before messaging",
            "Act only on your own part of the goal",
            "when your part waits on a teammate's handoff, finish your turn",
            "your inbox announces every join and leave",
            "shows and marks new inbox messages read",
            "already tracks unread messages",
            "msg read --all",
            "check `runner mission show` for the latest mission goal",
            "--since",
            "--from",
            "never mark messages read",
            "--to coder --to reviewer",
            "mid-text mentions do not address",
            "Reply to the sender",
            "only when everyone must act",
            "run unfiltered `runner msg read`",
            "Do not post receipt-only replies or standby messages",
            "Do not start a feed watcher, poll, or sleep-loop to wait for messages",
            "When you finish a task or a handoff someone is waiting on, post the result with `runner msg post` before ending your turn",
            "what you did, the key validation, and anything still needing the person or another member",
            "Address it to whoever asked, or omit `--to` when the person asked",
            "The mission's operator reads the feed, not your terminal",
            "Post once per finished task",
        ] {
            assert!(fallback_expected.contains(rule), "missing {rule}");
            assert!(native_instructions.contains(rule), "missing {rule}");
        }
        assert!(!fallback_expected
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| word.eq_ignore_ascii_case("lead")));
        assert!(!fallback_expected.contains("on_behalf_of"));
        let positions = [
            TEAM_COORDINATION_PREAMBLE,
            "== Mission goal ==",
            "SHARED_GOAL",
            "== Team conventions ==",
            "TEAM_RULES",
            "== Your brief ==",
            "ROLE_BRIEF",
        ]
        .map(|text| fallback_expected.find(text).unwrap());
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));

        let native_positions = [
            TEAM_COORDINATION_PREAMBLE,
            "== Team conventions ==",
            "TEAM_RULES",
            "== Your brief ==",
            "ROLE_BRIEF",
        ]
        .map(|text| native_instructions.find(text).unwrap());
        assert!(native_positions.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(!native_instructions.contains("== Mission goal =="));
        assert_eq!(native_turn, "== Mission goal ==\nSHARED_GOAL");
        assert_eq!(
            compose_member_native_first_turn(Some(" \n\t ")),
            NATIVE_EMPTY_GOAL_KICKOFF
        );
        assert_eq!(
            compose_member_native_first_turn(None),
            NATIVE_EMPTY_GOAL_KICKOFF
        );
    }

    #[test]
    fn blank_sections_are_omitted_and_exact_nonblank_bytes_are_preserved() {
        assert_eq!(
            compose_member_first_turn(Some(" \n"), Some("\t"), Some(" ")),
            TEAM_COORDINATION_PREAMBLE
        );
        assert_eq!(
            compose_member_first_turn(None, None, None),
            TEAM_COORDINATION_PREAMBLE
        );
        assert_eq!(
            compose_member_native_instructions(Some(" \n"), Some("\t")),
            TEAM_COORDINATION_PREAMBLE
        );
        assert_eq!(
            compose_direct_first_turn(Some("  persona\n")),
            Some("  persona\n".into())
        );
        assert_eq!(
            compose_member_native_instructions(Some("  brief\n"), Some("\tteam  ")),
            format!(
                "{TEAM_COORDINATION_PREAMBLE}\n\n== Team conventions ==\n\tteam  \n\n== Your brief ==\n  brief\n"
            )
        );
        assert_eq!(
            compose_member_native_first_turn(Some("  goal\n")),
            "== Mission goal ==\n  goal\n"
        );
        assert_eq!(compose_direct_first_turn(Some(" \n")), None);
        for runtime in Runtime::ALL {
            let channels = crate::runtimes::adapter(runtime).prompt_channels();
            let split = channels.split(SessionPromptKind::Direct, Some("persona".into()));
            assert_eq!(
                split,
                if channels.system_prompt {
                    (Some("persona".into()), None)
                } else {
                    (None, Some("persona".into()))
                }
            );
        }
    }

    #[test]
    fn direct_and_member_composition_table_across_native_and_fallback_runtimes() {
        let cases = [None, Some(""), Some("  \n\t "), Some("  exact body\n")];
        for runtime in Runtime::ALL {
            let channels = crate::runtimes::adapter(runtime).prompt_channels();
            let native = matches!(
                runtime,
                Runtime::ClaudeCode | Runtime::Pi | Runtime::OpenCode | Runtime::Omp
            );
            assert_eq!(channels.system_prompt, native, "{runtime:?}");
            for role in cases {
                let direct_body = compose_direct_first_turn(role);
                let expected_direct = match role {
                    Some("  exact body\n") => Some("  exact body\n".to_string()),
                    _ => None,
                };
                assert_eq!(direct_body, expected_direct);
                let (sys, turn) = channels.split(SessionPromptKind::Direct, direct_body.clone());
                if native {
                    assert_eq!(sys, expected_direct);
                    assert_eq!(turn, None);
                } else {
                    assert_eq!(sys, None);
                    assert_eq!(turn, expected_direct);
                }
                for addendum in cases {
                    for goal in cases {
                        let (sys, turn) = channels.member(role, addendum, goal, false);
                        let (resume_sys, resume_turn) = channels.member(role, addendum, goal, true);
                        let effective_role = crate::model::Role {
                            id: "r".into(),
                            handle: "h".into(),
                            display_name: "H".into(),
                            runtime: runtime.key().into(),
                            command: runtime.key().into(),
                            args: Vec::new(),
                            working_dir: None,
                            system_prompt: role.map(str::to_owned),
                            env: std::collections::HashMap::new(),
                            model: None,
                            effort: None,
                            codex_speed: None,
                            created_at: chrono::Utc::now(),
                            updated_at: chrono::Utc::now(),
                        };
                        let planned =
                            crate::session::SessionManager::plan_fresh_member_prompt_for_effective(
                                &effective_role,
                                "slot",
                                addendum,
                                goal,
                                &[],
                                &std::collections::BTreeMap::new(),
                            )
                            .unwrap();
                        assert_eq!(planned.system_prompt, sys);
                        assert_eq!(planned.first_turn, turn);
                        if native {
                            let expected_sys = compose_member_native_instructions(role, addendum);
                            let expected_turn = compose_member_native_first_turn(goal);
                            assert_eq!(planned.delivery, crate::model::PromptDelivery::NativeFile);
                            assert_eq!(sys.as_deref(), Some(expected_sys.as_str()));
                            assert_eq!(turn.as_deref(), Some(expected_turn.as_str()));
                            assert_eq!(resume_sys.as_deref(), Some(expected_sys.as_str()));
                            assert_eq!(resume_turn, None);
                            assert!(expected_sys.contains("runner mission show"));
                            assert!(!expected_sys.contains("== Mission goal =="));
                        } else {
                            let expected_turn = compose_member_first_turn(role, addendum, goal);
                            assert_eq!(planned.delivery, crate::model::PromptDelivery::Legacy);
                            assert_eq!(sys, None);
                            assert_eq!(turn.as_deref(), Some(expected_turn.as_str()));
                            assert_eq!(resume_sys, None);
                            assert_eq!(resume_turn, None);
                        }
                    }
                }
            }
        }
    }
}
