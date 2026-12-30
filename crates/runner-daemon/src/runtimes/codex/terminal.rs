use crate::runtimes::{TerminalAdapter, TerminalEvent, TerminalInput};
use crate::session::runtime::SessionActivityState;
use crate::session::state::agent::AgentEvent;

pub(crate) struct CodexTerminal {
    startup: Option<CodexStartup>,
    title: CodexTitleHint,
    hook_owned: bool,
    // Outlives the startup state so a SessionStart that reaches a recovered bridge
    // late cannot end the turn submitted during the output fallback.
    fallback_turn: bool,
    program_status: runner_terminal::program_status::ActivityFilter,
}

impl CodexTerminal {
    pub(crate) fn new(pending_turn: bool) -> Self {
        Self {
            startup: Some(CodexStartup {
                pending_turn,
                input_pending: false,
                submitted_input: false,
                hooks_available: true,
                ready: false,
                readiness: Default::default(),
            }),
            title: Default::default(),
            hook_owned: false,
            fallback_turn: false,
            program_status: Default::default(),
        }
    }
}

impl TerminalAdapter for CodexTerminal {
    fn on_output(&mut self, bytes: &[u8]) -> Option<TerminalEvent> {
        let activity_bytes = self.program_status.observe(bytes);
        let title_activity = (!self.hook_owned)
            .then(|| self.title.observe(bytes))
            .flatten();
        if let Some(startup) = self.startup.as_mut() {
            startup.ready |= startup.readiness.observe(bytes)[0];
            if activity_bytes > 0
                && !startup.submitted_input
                && (startup.pending_turn || startup.ready)
            {
                let state = if startup.pending_turn {
                    SessionActivityState::Busy
                } else {
                    SessionActivityState::Idle
                };
                self.title.reset();
                return Some(TerminalEvent::Ready(state));
            }
        }
        title_activity
            .filter(|_| activity_bytes > 0)
            .map(TerminalEvent::Title)
    }
    fn output_activity_bytes(&self, _bytes: &[u8]) -> usize {
        self.program_status.activity_bytes()
    }
    fn on_input(&mut self, bytes: &[u8]) -> TerminalInput {
        let mut input = TerminalInput::default();
        if bytes == b"\r" {
            let title_was_idle = self.title.classifier.activity == Some(SessionActivityState::Idle);
            self.title.reset();
            if title_was_idle {
                input.state = Some(SessionActivityState::Busy);
                input.refresh = true;
                input.announce = true;
            }
        }
        if let Some(startup) = self.startup.as_mut() {
            if bytes == b"\r" {
                // A local submission can be a native command, not a model turn.
                if startup.input_pending && !startup.pending_turn {
                    startup.submitted_input = true;
                    input.state = Some(SessionActivityState::Busy);
                    input.refresh = true;
                }
                startup.input_pending = false;
                input.announce = true;
                if (startup.pending_turn || startup.submitted_input) && !startup.hooks_available {
                    self.startup = None;
                    self.fallback_turn = true;
                    input.state = Some(SessionActivityState::Busy);
                    input.refresh = true;
                }
            } else {
                use crate::session::manager::{classify_local_input, LocalInputClass};
                let input = if matches!(bytes, b"\x1b[A" | b"\x1b[B" | b"\x1bOA" | b"\x1bOB") {
                    Some(LocalInputClass::SetPending)
                } else {
                    classify_local_input(bytes)
                };
                match input {
                    Some(LocalInputClass::SetPending) => startup.input_pending = true,
                    Some(LocalInputClass::ClearPending) => startup.input_pending = false,
                    _ => {}
                }
            }
        }
        input
    }
    fn held_activity(&self) -> Option<SessionActivityState> {
        self.startup
            .as_ref()
            .filter(|startup| !startup.submitted_input && (startup.pending_turn || startup.ready))
            .map(|startup| {
                if startup.pending_turn {
                    SessionActivityState::Busy
                } else {
                    SessionActivityState::Idle
                }
            })
    }
    fn hooks_unavailable(&mut self) {
        self.hook_owned = false;
        self.title.reset();
        if let Some(startup) = self.startup.as_mut() {
            startup.hooks_available = false;
            if startup.pending_turn || startup.submitted_input {
                self.startup = None;
                self.fallback_turn = true;
            }
        }
    }
    fn accept_event(&mut self, event: &AgentEvent) -> bool {
        if matches!(
            event,
            AgentEvent::ProgramSessionStarted { .. }
                | AgentEvent::ProgramTurnConfirmed { .. }
                | AgentEvent::ProgramTurnFinished
                | AgentEvent::ProgramSessionFinished { .. }
                | AgentEvent::ProgramTurnOutcome { .. }
                | AgentEvent::ProgramSessionOutcome { .. }
                | AgentEvent::ProgramWaitOverlay { .. }
                | AgentEvent::ProgramIdentityUnavailable
                | AgentEvent::ProgramOutcomeUnavailable
        ) {
            return true;
        }
        if matches!(event, AgentEvent::ConversationRecovered)
            || matches!(event, AgentEvent::Batch { events, .. } if !events.is_empty() && events.iter().all(|event| matches!(event, AgentEvent::ConversationRecovered)))
        {
            self.hook_owned = false;
            self.title.reset();
            self.startup = None;
            self.fallback_turn = false;
            return true;
        }
        if (self.fallback_turn
            || self
                .startup
                .as_ref()
                .is_some_and(|startup| startup.pending_turn || startup.submitted_input))
            && event.startup_ready()
        {
            return false;
        }
        self.hook_owned = true;
        self.title.reset();
        self.startup = None;
        self.fallback_turn = false;
        true
    }
}

struct CodexStartup {
    pending_turn: bool,
    input_pending: bool,
    submitted_input: bool,
    hooks_available: bool,
    ready: bool,
    readiness: crate::session::runtime::TuiReadiness,
}

const CODEX_TITLE_SPINNER_FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

#[derive(Default)]
struct CodexTitleHint {
    parser: runner_terminal::title_parser::TitleParser,
    classifier: CodexTitleClassifier,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CodexRenameTransition {
    WithSuffix { suffix: String, completed: bool },
    Bare { cleared: bool },
}

#[derive(Default)]
struct CodexTitleClassifier {
    confirmed: bool,
    candidate: Option<(char, String)>,
    activity: Option<SessionActivityState>,
    working_payload: Option<String>,
    idle_title: Option<String>,
    rename: Option<CodexRenameTransition>,
}

impl CodexTitleHint {
    fn observe(&mut self, bytes: &[u8]) -> Option<SessionActivityState> {
        use runner_terminal::title_parser::TitleEvent;
        for event in self.parser.advance(bytes) {
            match event {
                TitleEvent::Set(title) => self.classifier.observe(&title),
                TitleEvent::Clear => self.classifier.observe(""),
                TitleEvent::Reset => self.classifier.clear_authority(),
            }
        }
        self.classifier.activity
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

impl CodexTitleClassifier {
    fn observe(&mut self, title: &str) {
        if let Some((frame, payload)) = codex_working_title(title) {
            let confirmed = self.confirmed
                || self
                    .candidate
                    .as_ref()
                    .is_some_and(|(previous_frame, previous_payload)| {
                        *previous_frame != frame
                            && same_codex_spinner_shape(previous_payload, payload)
                    });
            self.candidate = Some((frame, payload.to_owned()));
            self.idle_title = None;
            self.rename = None;
            if confirmed {
                self.confirmed = true;
                self.activity = Some(SessionActivityState::Busy);
                self.working_payload = Some(payload.to_owned());
            } else {
                self.activity = None;
                self.working_payload = None;
            }
            return;
        }

        if self.confirmed
            && self.activity == Some(SessionActivityState::Busy)
            && self
                .working_payload
                .as_deref()
                .is_some_and(|payload| same_codex_spinner_shape(payload, title))
        {
            self.activity = Some(SessionActivityState::Idle);
            self.idle_title = Some(title.to_owned());
            self.rename = codex_rename_transition(title);
            self.candidate = None;
            return;
        }

        if self.activity == Some(SessionActivityState::Idle)
            && self
                .idle_title
                .as_deref()
                .is_some_and(|previous| same_codex_spinner_shape(previous, title))
        {
            self.idle_title = Some(title.to_owned());
            return;
        }

        if self.activity == Some(SessionActivityState::Idle) {
            match &mut self.rename {
                Some(CodexRenameTransition::WithSuffix { suffix, completed }) => {
                    if !*completed && suffix == title {
                        *completed = true;
                        self.idle_title = Some(title.to_owned());
                        return;
                    }
                    if *completed
                        && title
                            .strip_suffix(suffix.as_str())
                            .is_some_and(|prefix| !prefix.is_empty() && prefix.ends_with(" | "))
                    {
                        self.idle_title = Some(title.to_owned());
                        self.rename = None;
                        return;
                    }
                }
                Some(CodexRenameTransition::Bare { cleared }) => {
                    if !*cleared && (title.is_empty() || uuid::Uuid::try_parse(title).is_ok()) {
                        *cleared = true;
                        self.idle_title = Some(title.to_owned());
                        return;
                    }
                    if !title.is_empty() {
                        self.idle_title = Some(title.to_owned());
                        self.rename = None;
                        return;
                    }
                }
                None => {}
            }
        }

        self.clear_authority();
    }

    fn clear_authority(&mut self) {
        self.candidate = None;
        self.activity = None;
        self.working_payload = None;
        self.idle_title = None;
        self.rename = None;
    }
}

fn codex_working_title(title: &str) -> Option<(char, &str)> {
    let mut chars = title.chars();
    let frame = chars.next()?;
    if !CODEX_TITLE_SPINNER_FRAMES.contains(&frame) {
        return None;
    }
    match chars.next() {
        None => Some((frame, "")),
        Some(' ') => {
            let payload = chars.as_str();
            (!payload.is_empty()).then_some((frame, payload))
        }
        Some(_) => None,
    }
}

fn same_codex_spinner_shape(left: &str, right: &str) -> bool {
    let mut left = left.chars();
    let mut right = right.chars();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return true,
            (Some(left), Some(right))
                if left == right
                    || (CODEX_TITLE_SPINNER_FRAMES.contains(&left)
                        && CODEX_TITLE_SPINNER_FRAMES.contains(&right)) => {}
            _ => return false,
        }
    }
}

fn codex_rename_transition(title: &str) -> Option<CodexRenameTransition> {
    let mut rest = title.strip_prefix("renaming... ")?.chars();
    let frame = rest.next()?;
    if !CODEX_TITLE_SPINNER_FRAMES.contains(&frame) {
        return None;
    }
    let tail = rest.as_str();
    if tail.is_empty() {
        return Some(CodexRenameTransition::Bare { cleared: false });
    }
    let suffix = tail.strip_prefix(" | ")?;
    (!suffix.is_empty()).then(|| CodexRenameTransition::WithSuffix {
        suffix: suffix.to_owned(),
        completed: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn osc_title(title: &str) -> Vec<u8> {
        format!("\x1b]0;{title}\x07").into_bytes()
    }

    #[test]
    fn recovered_identity_with_a_valid_boundary_retains_hook_authority() {
        for boundary in [
            AgentEvent::TurnStarted,
            AgentEvent::Outcome {
                outcome: crate::session::status::TurnOutcome::Interrupted,
            },
        ] {
            let mut terminal = CodexTerminal::new(true);
            assert!(terminal.accept_event(&AgentEvent::Batch {
                runtime: crate::model::Runtime::Codex,
                events: vec![AgentEvent::ConversationRecovered, boundary],
            }));
            for title in ["⠙ project", "⠹ project", "project"] {
                assert!(terminal.on_output(&osc_title(title)).is_none());
            }
        }
    }

    #[test]
    fn codex_title_hint_requires_recorded_activity_frames_and_matching_rest() {
        let mut title = CodexTitleHint::default();
        assert_eq!(title.observe(&osc_title("⠙ project")), None);
        assert_eq!(
            title.observe(&osc_title("⠹ project")),
            Some(SessionActivityState::Busy)
        );
        assert_eq!(
            title.observe(&osc_title("project")),
            Some(SessionActivityState::Idle)
        );

        let mut rename = CodexTitleHint::default();
        assert_eq!(
            rename.observe(&osc_title("⠙ renaming... ⠙ | project")),
            None
        );
        assert_eq!(
            rename.observe(&osc_title("⠹ renaming... ⠹ | project")),
            Some(SessionActivityState::Busy)
        );
        assert_eq!(
            rename.observe(&osc_title("renaming... ⠹ | project")),
            Some(SessionActivityState::Idle)
        );

        let mut next_frame = CodexTitleHint::default();
        assert_eq!(
            next_frame.observe(&osc_title("⠹ renaming... ⠹ | project")),
            None
        );
        assert_eq!(
            next_frame.observe(&osc_title("⠸ renaming... ⠸ | project")),
            Some(SessionActivityState::Busy)
        );
        assert_eq!(
            next_frame.observe(&osc_title("renaming... ⠼ | project")),
            Some(SessionActivityState::Idle)
        );
        assert_eq!(
            rename.observe(&osc_title("renaming... ⠸ | project")),
            Some(SessionActivityState::Idle)
        );
        assert_eq!(
            rename.observe(&osc_title("project")),
            Some(SessionActivityState::Idle)
        );
        assert_eq!(
            rename.observe(&osc_title("Generated topic | project")),
            Some(SessionActivityState::Idle)
        );
    }

    #[test]
    fn codex_title_hint_rejects_missing_reset_custom_and_embedded_signals() {
        for title in [
            "project",
            "",
            "Ready | project",
            "Working | project",
            "topic ⠙ | project",
            "renaming... ⠙ | project",
            "user@host:~/⠙-project",
            "✳ Claude Code",
            "⠂ Claude Code",
        ] {
            let mut hint = CodexTitleHint::default();
            assert_eq!(hint.observe(&osc_title(title)), None, "{title:?}");
        }

        let mut hint = CodexTitleHint::default();
        assert_eq!(hint.observe(&osc_title("⠙ project")), None);
        assert_eq!(
            hint.observe(&osc_title("⠹ project")),
            Some(SessionActivityState::Busy)
        );
        assert_eq!(hint.observe(b"\x1b]0;\x07"), None);
        assert_eq!(hint.observe(&osc_title("project")), None);
        assert_eq!(
            hint.observe(&osc_title("⠙ project")),
            Some(SessionActivityState::Busy)
        );
        assert_eq!(hint.observe(b"\x1bc"), None);
        assert_eq!(hint.observe(&osc_title("project")), None);
    }

    #[test]
    fn codex_title_hint_parses_split_osc_and_preserves_semicolons() {
        let mut hint = CodexTitleHint::default();
        let first = osc_title("⠙ project; branch");
        let second = osc_title("⠹ project; branch");
        for split in 1..first.len() {
            let mut hint = CodexTitleHint::default();
            assert_eq!(hint.observe(&first[..split]), None);
            assert_eq!(hint.observe(&first[split..]), None);
            assert_eq!(
                hint.observe(&second),
                Some(SessionActivityState::Busy),
                "split {split}"
            );
        }
        assert_eq!(hint.observe(&first), None);
        assert_eq!(hint.observe(&second), Some(SessionActivityState::Busy));
        assert_eq!(
            hint.observe(&osc_title("project; branch")),
            Some(SessionActivityState::Idle)
        );
    }

    #[test]
    fn codex_title_authority_does_not_survive_a_new_runtime() {
        let mut first = CodexTitleHint::default();
        assert_eq!(first.observe(&osc_title("⠙ project")), None);
        assert_eq!(
            first.observe(&osc_title("⠹ project")),
            Some(SessionActivityState::Busy)
        );
        assert_eq!(
            first.observe(&osc_title("project")),
            Some(SessionActivityState::Idle)
        );

        let mut resumed = CodexTitleHint::default();
        assert_eq!(resumed.observe(&osc_title("project")), None);
    }

    #[test]
    fn codex_title_hint_handles_activity_and_thread_title_without_project_name() {
        // Bare spinner while thread title is absent clears to empty OSC 0 on Idle,
        // while RIS still clears authority.
        let mut bare = CodexTitleHint::default();
        assert_eq!(bare.observe(&osc_title("⠙")), None);
        assert_eq!(
            bare.observe(&osc_title("⠹")),
            Some(SessionActivityState::Busy)
        );
        assert_eq!(
            bare.observe(b"\x1b]0;\x07"),
            Some(SessionActivityState::Idle)
        );
        assert_eq!(
            bare.observe(b"\x1b]0;\x07"),
            Some(SessionActivityState::Idle)
        );
        assert_eq!(
            bare.observe(&osc_title("⠙")),
            Some(SessionActivityState::Busy)
        );
        assert_eq!(bare.observe(b"\x1bc"), None);
        assert_eq!(bare.observe(b"\x1b]0;\x07"), None);

        // Named thread title without project suffix.
        let mut named = CodexTitleHint::default();
        assert_eq!(named.observe(&osc_title("⠙ Review")), None);
        assert_eq!(
            named.observe(&osc_title("⠹ Review")),
            Some(SessionActivityState::Busy)
        );
        assert_eq!(
            named.observe(&osc_title("Review")),
            Some(SessionActivityState::Idle)
        );
        assert_eq!(
            named.observe(&osc_title("⠸ Review")),
            Some(SessionActivityState::Busy)
        );

        // Bare spinner upgrading mid-turn to `renaming... <frame>`, then finishing
        // directly to the generated topic without ` | <project>`.
        let mut direct_rename = CodexTitleHint::default();
        assert_eq!(direct_rename.observe(&osc_title("⠙")), None);
        assert_eq!(
            direct_rename.observe(&osc_title("⠹")),
            Some(SessionActivityState::Busy)
        );
        assert_eq!(
            direct_rename.observe(&osc_title("⠸ renaming... ⠸")),
            Some(SessionActivityState::Busy)
        );
        assert_eq!(
            direct_rename.observe(&osc_title("renaming... ⠼")),
            Some(SessionActivityState::Idle)
        );
        assert_eq!(
            direct_rename.observe(&osc_title("renaming... ⠴")),
            Some(SessionActivityState::Idle)
        );
        assert_eq!(
            direct_rename.observe(&osc_title("Generated topic")),
            Some(SessionActivityState::Idle)
        );
        // Only one post-rename topic is absorbed; a later unrelated title drops authority.
        assert_eq!(direct_rename.observe(&osc_title("Unrelated change")), None);
        assert_eq!(
            direct_rename.observe(&osc_title("⠙ Unrelated change")),
            Some(SessionActivityState::Busy)
        );

        // Bare rename finishing via an empty clear or temporary UUID before the final topic.
        for intermediate in [
            b"\x1b]0;\x07".to_vec(),
            osc_title("019fa1b9-a133-7841-b4dd-730d376ab1d1"),
        ] {
            let mut hint = CodexTitleHint::default();
            assert_eq!(hint.observe(&osc_title("⠙ renaming... ⠙")), None);
            assert_eq!(
                hint.observe(&osc_title("⠹ renaming... ⠹")),
                Some(SessionActivityState::Busy)
            );
            assert_eq!(
                hint.observe(&osc_title("renaming... ⠸")),
                Some(SessionActivityState::Idle)
            );
            assert_eq!(
                hint.observe(&intermediate),
                Some(SessionActivityState::Idle)
            );
            assert_eq!(
                hint.observe(&osc_title("Generated topic")),
                Some(SessionActivityState::Idle)
            );
            assert_eq!(
                hint.observe(&osc_title("Generated topic")),
                Some(SessionActivityState::Idle)
            );
            assert_eq!(hint.observe(&osc_title("Another topic")), None);
        }

        // Non-Codex bare spinner glyph (e.g. Claude) and trailing space are rejected.
        for invalid in ["⠂", "⠙ ", "⠙topic"] {
            let mut hint = CodexTitleHint::default();
            assert_eq!(hint.observe(&osc_title(invalid)), None, "{invalid:?}");
        }
    }
}
