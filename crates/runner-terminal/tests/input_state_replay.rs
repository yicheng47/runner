use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use runner_terminal::fixtures::{decode_chunk, Fixture, FixtureEvent, FixtureInput};
use runner_terminal::input_state::{InputEvent, InputObservation, InputState, InputTracker};
use runner_terminal::mappings::InputKind;
use runner_terminal::replay::{feed, new_term};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

fn transition(ms: u64, observation: InputObservation) -> String {
    format!(
        "{ms} {:?} composing={} visible={}",
        observation.state, observation.composing, observation.composer_visible
    )
}

#[test]
fn native_submit_before_echo_releases_at_a_new_empty_composer() {
    for (cols, empty) in [
        (40, "Ask Codex to do anything"),
        (120, "Ask Codex to do anything"),
        (120, "Review this repository"),
        (120, ""),
    ] {
        for pasted in [false, true] {
            for delayed_empty in [false, true] {
                submitted_history_releases_at_a_new_empty_composer(
                    false,
                    cols,
                    pasted,
                    delayed_empty,
                    empty,
                );
            }
        }
    }
}

#[test]
fn native_submit_after_echo_releases_at_a_new_empty_composer() {
    for (cols, empty) in [
        (40, "Ask Codex to do anything"),
        (120, "Ask Codex to do anything"),
        (120, "Review this repository"),
        (120, ""),
    ] {
        for pasted in [false, true] {
            for delayed_empty in [false, true] {
                submitted_history_releases_at_a_new_empty_composer(
                    true,
                    cols,
                    pasted,
                    delayed_empty,
                    empty,
                );
            }
        }
    }
}

fn submitted_history_releases_at_a_new_empty_composer(
    echo_before_submit: bool,
    cols: u16,
    pasted: bool,
    delayed_empty: bool,
    empty: &str,
) {
    let start = Instant::now();
    let mut term = new_term(cols, 10);
    feed(
        &mut term,
        "\x1b[2;1H› \x1b[90mAsk Codex to do anything\x1b[39m\x1b[2;3H".as_bytes(),
    );
    let mut tracker = InputTracker::new(start);
    let mut state = tracker.initial_observation(start).state;
    let text =
        "Run python3 /private/tmp/runner-940.fixture/qa_worker.py read once. Then ACK QA940.";
    if pasted {
        tracker.observe_input(
            &InputEvent::Paste { text: text.into() },
            start,
            &term.screen(),
        );
    } else {
        for character in text.chars() {
            tracker.observe_input(
                &InputEvent::Key {
                    kind: InputKind::Content {
                        text: character.to_string(),
                    },
                },
                start,
                &term.screen(),
            );
        }
    }
    if echo_before_submit {
        feed(&mut term, format!("\x1b[2;1H\x1b[K› {text}").as_bytes());
        state = tracker.observe_output(start, &term.screen()).unwrap().state;
        assert_eq!(state, InputState::Drafting);
    }
    if let Some(observation) = tracker.observe_input(
        &InputEvent::Key {
            kind: InputKind::Submit,
        },
        start,
        &term.screen(),
    ) {
        state = observation.state;
    }
    if delayed_empty {
        feed(
            &mut term,
            format!("\x1b[2;1H\x1b[K› {text}\x1b[4;1HACK QA940").as_bytes(),
        );
        if let Some(observation) =
            tracker.observe_output(start + Duration::from_millis(1), &term.screen())
        {
            state = observation.state;
        }
        assert_eq!(state, InputState::Drafting);
    }
    feed(
        &mut term,
        format!(
            "\x1b[2;1H\x1b[K› {text}\x1b[4;1HACK QA940\x1b[7;1H› \x1b[90m{empty}\x1b[39m\x1b[7;3H"
        )
        .as_bytes(),
    );
    if let Some(observation) =
        tracker.observe_output(start + Duration::from_millis(30), &term.screen())
    {
        state = observation.state;
    }
    assert_eq!(state, InputState::Idle);
    assert!(tracker
        .observe_output(start + Duration::from_secs(30), &term.screen())
        .is_none());

    tracker.observe_input(
        &InputEvent::Key {
            kind: InputKind::Content {
                text: "unsent".into(),
            },
        },
        start + Duration::from_secs(31),
        &term.screen(),
    );
    feed(&mut term, "\x1b[7;1H\x1b[K› unsent".as_bytes());
    assert_eq!(
        tracker
            .observe_output(start + Duration::from_secs(31), &term.screen())
            .unwrap()
            .state,
        InputState::Drafting
    );
    feed(&mut term, b"\x1b[3S\x1b[4;9H");
    assert!(tracker
        .observe_output(start + Duration::from_secs(60), &term.screen())
        .is_none());
    feed(
        &mut term,
        format!("\x1b[4;1H\x1b[K› \x1b[90m{empty}\x1b[39m\x1b[4;3H").as_bytes(),
    );
    assert_eq!(
        tracker
            .observe_output(start + Duration::from_secs(61), &term.screen())
            .unwrap()
            .state,
        InputState::Idle
    );
}

#[test]
fn a_rejected_native_probe_submit_holds_on_its_only_redraw() {
    for reprobe in [false, true] {
        let start = Instant::now();
        let mut term = new_term(80, 10);
        feed(&mut term, "\x1b[2;1H› Ask Codex".as_bytes());
        let mut tracker = InputTracker::new(start);
        tracker.initial_observation(start);
        let submit = InputEvent::Key {
            kind: InputKind::Submit,
        };
        if reprobe {
            tracker.observe_input(
                &InputEvent::Paste { text: "old".into() },
                start,
                &term.screen(),
            );
            feed(&mut term, "\x1b[2;1H\x1b[K› old".as_bytes());
            tracker.observe_output(start, &term.screen());
            tracker.observe_input(&submit, start, &term.screen());
        }
        tracker.observe_input(
            &InputEvent::Paste {
                text: "line one\nline two".into(),
            },
            start,
            &term.screen(),
        );
        tracker.observe_input(&submit, start, &term.screen());
        feed(
            &mut term,
            "\x1b[2;1H\x1b[K› line one\x1b[3;1H  line two\x1b[4;3H".as_bytes(),
        );
        let observation = tracker
            .observe_output(start + Duration::from_millis(1), &term.screen())
            .unwrap();
        assert_eq!(observation.state, InputState::Drafting, "reprobe={reprobe}");
    }
}

#[test]
fn native_submit_during_reprobe_releases_at_a_new_empty_composer() {
    let start = Instant::now();
    let mut term = new_term(80, 10);
    feed(&mut term, "\x1b[2;1H› Ask Codex".as_bytes());
    let mut tracker = InputTracker::new(start);
    tracker.initial_observation(start);
    tracker.observe_input(
        &InputEvent::Paste { text: "old".into() },
        start,
        &term.screen(),
    );
    feed(&mut term, "\x1b[2;1H\x1b[K› old".as_bytes());
    tracker.observe_output(start, &term.screen());
    let submit = InputEvent::Key {
        kind: InputKind::Submit,
    };
    tracker.observe_input(&submit, start, &term.screen());
    tracker.observe_input(
        &InputEvent::Paste { text: "new".into() },
        start,
        &term.screen(),
    );
    tracker.observe_input(&submit, start, &term.screen());
    feed(
        &mut term,
        "\x1b[2J\x1b[1;1H› old\x1b[4;1H› new\x1b[7;1H› Ask Codex\x1b[7;3H".as_bytes(),
    );
    assert_eq!(
        tracker
            .observe_output(start + Duration::from_millis(1), &term.screen())
            .unwrap()
            .state,
        InputState::Idle
    );
}

#[test]
fn submit_before_echo_with_scrolled_transcript_and_pinned_composer_releases_1381() {
    let wrapped = "QA1377-WORK-TURN: Run python3 /tmp/runner-qa-1377/mission/working.py. \
        Handle any inbox notification during the turn, read and ACK it once as instructed, \
        then finish with WORK-DONE-QA1377. No other work.";
    for cols in [40, 78] {
        for empty in ["Ask Codex to do anything", ""] {
            for text in [wrapped, "hi"] {
                for pasted in [false, true] {
                    for submitted_row in [4, 6] {
                        let start = Instant::now();
                        let mut term = new_term(cols, 10);
                        feed(
                            &mut term,
                            format!(
                                "\x1b[2;1HWorked for 18s\
                                 \x1b[4;1H› [inbox] 1 new messages — run `runner msg read` to view.\
                                 \x1b[9;1H› \x1b[2m{empty}\x1b[22m\x1b[9;3H"
                            )
                            .as_bytes(),
                        );
                        let mut tracker = InputTracker::new(start);
                        let mut state = tracker.initial_observation(start).state;
                        if pasted {
                            tracker.observe_input(
                                &InputEvent::Paste { text: text.into() },
                                start,
                                &term.screen(),
                            );
                        } else {
                            for character in text.chars() {
                                tracker.observe_input(
                                    &InputEvent::Key {
                                        kind: InputKind::Content {
                                            text: character.to_string(),
                                        },
                                    },
                                    start,
                                    &term.screen(),
                                );
                            }
                        }
                        if let Some(observation) = tracker.observe_input(
                            &InputEvent::Key {
                                kind: InputKind::Submit,
                            },
                            start,
                            &term.screen(),
                        ) {
                            state = observation.state;
                        }
                        let head = text
                            .chars()
                            .take(usize::from(cols).saturating_sub(2))
                            .collect::<String>();
                        feed(
                            &mut term,
                            format!(
                                "\x1b[2J\x1b[1;1H› [inbox] 1 new messages — run `runner msg read` to view.\
                                 \x1b[{submitted_row};1H› {head}\
                                 \x1b[7;1H• Working (0s • esc to interrupt)\
                                 \x1b[9;1H› \x1b[2m{empty}\x1b[22m\x1b[9;3H"
                            )
                            .as_bytes(),
                        );
                        if let Some(observation) = tracker
                            .observe_output(start + Duration::from_millis(20), &term.screen())
                        {
                            state = observation.state;
                        }
                        assert_eq!(
                            state, InputState::Idle,
                            "cols={cols} empty={empty:?} text={text:?} pasted={pasted} row={submitted_row}"
                        );
                        assert!(tracker
                            .recheck_delivery(start + Duration::from_secs(30), &term.screen())
                            .is_none());

                        tracker.observe_input(
                            &InputEvent::Key {
                                kind: InputKind::Content {
                                    text: "draft".into(),
                                },
                            },
                            start + Duration::from_secs(31),
                            &term.screen(),
                        );
                        feed(&mut term, "\x1b[9;1H\x1b[K› draft\x1b[9;8H".as_bytes());
                        assert_eq!(
                            tracker
                                .observe_output(start + Duration::from_secs(31), &term.screen())
                                .unwrap()
                                .state,
                            InputState::Drafting
                        );
                        feed(
                            &mut term,
                            format!("\x1b[9;1H\x1b[K› \x1b[2m{empty}\x1b[22m\x1b[9;3H").as_bytes(),
                        );
                        assert_eq!(
                            tracker
                                .observe_output(start + Duration::from_secs(32), &term.screen())
                                .unwrap()
                                .state,
                            InputState::Idle
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn wrapped_draft_with_nearby_scrolled_transcript_keeps_cursor_composer_empty_form_1381() {
    let start = Instant::now();
    let mut term = new_term(40, 10);
    feed(
        &mut term,
        "\x1b[5;1H› earlier transcript prompt\
         \x1b[9;1H› \x1b[2mAsk Codex to do anything\x1b[22m\x1b[9;3H"
            .as_bytes(),
    );
    let mut tracker = InputTracker::new(start);
    tracker.initial_observation(start);
    tracker.observe_input(
        &InputEvent::Paste {
            text: "first wrapped draft line that scrolls the screen\nand a continuation\nand third\nand fourth"
                .into(),
        },
        start,
        &term.screen(),
    );
    feed(
        &mut term,
        "\x1b[2J\x1b[2;1H› earlier transcript prompt\
         \x1b[6;1H› first wrapped draft line that scrolls\
         \x1b[7;1H  the screen\
         \x1b[8;1H  and a continuation\
         \x1b[9;1H  and fourth\x1b[9;13H"
            .as_bytes(),
    );
    assert_eq!(
        tracker
            .observe_output(start + Duration::from_millis(10), &term.screen())
            .unwrap()
            .state,
        InputState::Drafting
    );
    tracker.observe_input(
        &InputEvent::Key {
            kind: InputKind::Submit,
        },
        start + Duration::from_millis(20),
        &term.screen(),
    );
    feed(
        &mut term,
        "\x1b[2J\x1b[1;1H› earlier transcript prompt\
         \x1b[3;1H› first wrapped draft line that scrolls\
         \x1b[9;1H› \x1b[2mAsk Codex to do anything\x1b[22m\x1b[9;3H"
            .as_bytes(),
    );
    assert_eq!(
        tracker
            .observe_output(start + Duration::from_millis(30), &term.screen())
            .unwrap()
            .state,
        InputState::Idle
    );
}

#[test]
fn delivery_submit_before_echo_with_pinned_composer_marks_delivery_held_and_releases_1381() {
    let start = Instant::now();
    let mut term = new_term(78, 10);
    feed(
        &mut term,
        "\x1b[3;1H› prior user prompt\
         \x1b[9;1H› \x1b[2mAsk Codex to do anything\x1b[22m\x1b[9;3H"
            .as_bytes(),
    );
    let mut tracker = InputTracker::new(start);
    tracker.initial_observation(start);
    let notice = "[inbox] 1 new messages — run `runner msg read` to view.";
    tracker.track_delivery_input(notice, start, &term.screen());
    tracker.track_delivery_submit(start + Duration::from_millis(10), &term.screen());
    feed(
        &mut term,
        format!(
            "\x1b[2J\x1b[1;1H› prior user prompt\
             \x1b[5;1H› {notice}\
             \x1b[9;1H› \x1b[2mAsk Codex to do anything\x1b[22m\x1b[9;3H"
        )
        .as_bytes(),
    );
    assert!(tracker
        .observe_output(start + Duration::from_millis(20), &term.screen())
        .is_none());
    assert_eq!(tracker.latest_observation().state, InputState::Idle);
    assert!(tracker.delivery_held());
}

#[test]
fn reprobe_submit_before_echo_with_pinned_composer_and_scrolled_history_releases_1381() {
    let start = Instant::now();
    let mut term = new_term(78, 10);
    feed(
        &mut term,
        "\x1b[3;1H› [inbox] 1 new messages — run `runner msg read` to view.\
         \x1b[9;1H› \x1b[2mAsk Codex to do anything\x1b[22m\x1b[9;3H"
            .as_bytes(),
    );
    let mut tracker = InputTracker::new(start);
    tracker.initial_observation(start);
    let submit = InputEvent::Key {
        kind: InputKind::Submit,
    };

    tracker.observe_input(
        &InputEvent::Paste {
            text: "first".into(),
        },
        start,
        &term.screen(),
    );
    feed(&mut term, "\x1b[9;1H\x1b[K› first\x1b[9;8H".as_bytes());
    tracker.observe_output(start + Duration::from_millis(5), &term.screen());
    tracker.observe_input(&submit, start + Duration::from_millis(10), &term.screen());

    // Before the first submit's empty composer renders, a second wrapped prompt is pasted and
    // submitted, and the next frame shows the pinned empty composer back on row 9.
    feed(
        &mut term,
        "\x1b[9;1H\x1b[K› \x1b[2mReview this repository\x1b[22m\x1b[9;3H".as_bytes(),
    );
    tracker.observe_input(
        &InputEvent::Paste {
            text: "second multiline prompt\nwith continuation".into(),
        },
        start + Duration::from_millis(15),
        &term.screen(),
    );
    tracker.observe_input(&submit, start + Duration::from_millis(20), &term.screen());
    feed(
        &mut term,
        "\x1b[2J\x1b[1;1H› [inbox] 1 new messages — run `runner msg read` to view.\
         \x1b[3;1H› first\
         \x1b[5;1H› second multiline prompt\
         \x1b[6;1H  with continuation\
         \x1b[9;1H› \x1b[2mReview this repository\x1b[22m\x1b[9;3H"
            .as_bytes(),
    );
    assert_eq!(
        tracker
            .observe_output(start + Duration::from_millis(30), &term.screen())
            .unwrap()
            .state,
        InputState::Idle
    );
}

#[test]
fn history_only_redraw_before_rejected_submit_echo_preserves_pending_probe_1381() {
    for history_frame in [
        "\x1b[2J\x1b[1;1H› prior user prompt\x1b[9;1H› \x1b[2mAsk Codex to do anything\x1b[22m\x1b[9;3H",
        "\x1b[2J\x1b[1;1H› prior user prompt\x1b[4;1H› unrelated streamed prompt\x1b[9;1H› \x1b[2mAsk Codex to do anything\x1b[22m\x1b[9;3H",
    ] {
        for reprobe in [false, true] {
            let start = Instant::now();
            let mut term = new_term(78, 10);
            feed(
                &mut term,
                "\x1b[3;1H› prior user prompt\
                 \x1b[9;1H› \x1b[2mAsk Codex to do anything\x1b[22m\x1b[9;3H"
                    .as_bytes(),
            );
            let mut tracker = InputTracker::new(start);
            tracker.initial_observation(start);
            let submit = InputEvent::Key {
                kind: InputKind::Submit,
            };

            if reprobe {
                tracker.observe_input(&InputEvent::Paste { text: "old".into() }, start, &term.screen());
                feed(&mut term, "\x1b[9;1H\x1b[K› old\x1b[9;6H".as_bytes());
                tracker.observe_output(start + Duration::from_millis(2), &term.screen());
                tracker.observe_input(&submit, start + Duration::from_millis(4), &term.screen());
                feed(
                    &mut term,
                    "\x1b[9;1H\x1b[K› \x1b[2mAsk Codex to do anything\x1b[22m\x1b[9;3H"
                        .as_bytes(),
                );
            }

            tracker.observe_input(
                &InputEvent::Paste {
                    text: "new line one\nnew line two".into(),
                },
                start + Duration::from_millis(5),
                &term.screen(),
            );
            tracker.observe_input(&submit, start + Duration::from_millis(6), &term.screen());

            // Only transcript history redraws before the pasted draft reaches the composer.
            feed(&mut term, history_frame.as_bytes());
            tracker.observe_output(start + Duration::from_millis(10), &term.screen());

            // The paste echoes next with Return rejected, leaving the draft in the composer.
            feed(
                &mut term,
                "\x1b[9;1H\x1b[K› new line one\x1b[10;1H  new line two\x1b[10;15H".as_bytes(),
            );
            tracker.observe_output(start + Duration::from_millis(20), &term.screen());
            tracker.recheck_delivery(start + Duration::from_secs(30), &term.screen());
            assert_eq!(
                tracker.latest_observation().state,
                InputState::Drafting,
                "reprobe={reprobe} history_frame={history_frame:?}"
            );
        }
    }
}

#[test]
fn collapsed_paste_submit_with_pinned_composer_ignores_scrolled_paste_and_releases_on_new_one_1381()
{
    let start = Instant::now();
    let mut term = new_term(78, 10);
    feed(
        &mut term,
        "\x1b[3;1H❯ [Pasted text #1 +19 lines]\
         \x1b[9;1H❯ \x1b[2mTry a task\x1b[22m\x1b[9;3H"
            .as_bytes(),
    );
    let mut tracker = InputTracker::new(start);
    tracker.initial_observation(start);
    tracker.track_delivery_input("line one\nline two", start, &term.screen());
    tracker.track_delivery_submit(start + Duration::from_millis(2), &term.screen());

    // Scrolling the prior collapsed paste alone does not satisfy the pending delivery probe.
    feed(
        &mut term,
        "\x1b[2J\x1b[1;1H❯ [Pasted text #1 +19 lines]\
         \x1b[9;1H❯ \x1b[2mTry a task\x1b[22m\x1b[9;3H"
            .as_bytes(),
    );
    tracker.observe_output(start + Duration::from_millis(8), &term.screen());
    assert!(!tracker.delivery_held());

    // Rendering the new collapsed paste in transcript while restoring the pinned composer does.
    feed(
        &mut term,
        "\x1b[2J\x1b[1;1H❯ [Pasted text #1 +19 lines]\
         \x1b[5;1H❯ [Pasted text #2 +1 lines]\
         \x1b[9;1H❯ \x1b[2mTry a task\x1b[22m\x1b[9;3H"
            .as_bytes(),
    );
    tracker.observe_output(start + Duration::from_millis(16), &term.screen());
    assert_eq!(tracker.latest_observation().state, InputState::Idle);
    assert!(tracker.delivery_held());
}

#[test]
fn a_rejected_multiline_submit_holds_with_the_cursor_on_a_blank_continuation() {
    let start = Instant::now();
    let mut term = new_term(80, 10);
    feed(&mut term, "\x1b[2;1H› Ask Codex".as_bytes());
    let mut tracker = InputTracker::new(start);
    tracker.initial_observation(start);
    tracker.observe_input(
        &InputEvent::Paste {
            text: "line one\nline two".into(),
        },
        start,
        &term.screen(),
    );
    feed(
        &mut term,
        "\x1b[2;1H\x1b[K› line one\x1b[3;1H  line two".as_bytes(),
    );
    tracker.observe_output(start, &term.screen());
    tracker.observe_input(
        &InputEvent::Key {
            kind: InputKind::Submit,
        },
        start,
        &term.screen(),
    );
    feed(&mut term, b"\x1b[4;3H");
    assert_eq!(
        tracker
            .observe_output(start + Duration::from_millis(1), &term.screen())
            .unwrap()
            .state,
        InputState::Drafting
    );
    assert!(tracker
        .observe_output(start + Duration::from_secs(30), &term.screen())
        .is_none());
}

#[test]
fn a_composition_return_cannot_clear_a_draft_using_another_empty_prompt() {
    let start = Instant::now();
    let mut term = new_term(80, 10);
    feed(
        &mut term,
        "\x1b[2;1H› Ask Codex\x1b[7;1H› Ask Codex\x1b[2;3H".as_bytes(),
    );
    let mut tracker = InputTracker::new(start);
    tracker.initial_observation(start);
    tracker.observe_input(
        &InputEvent::Paste {
            text: "line one\nline two".into(),
        },
        start,
        &term.screen(),
    );
    tracker.observe_input(
        &InputEvent::Composing { composing: true },
        start,
        &term.screen(),
    );
    tracker.observe_input(
        &InputEvent::Key {
            kind: InputKind::Submit,
        },
        start,
        &term.screen(),
    );
    feed(
        &mut term,
        "\x1b[2;1H\x1b[K› line one\x1b[3;1H  line two\x1b[7;3H".as_bytes(),
    );
    tracker.observe_output(start + Duration::from_millis(1), &term.screen());
    let observation = tracker
        .observe_input(
            &InputEvent::Composing { composing: false },
            start + Duration::from_millis(2),
            &term.screen(),
        )
        .unwrap();
    assert_eq!(observation.state, InputState::Drafting);
    assert!(tracker
        .observe_output(start + Duration::from_secs(30), &term.screen())
        .is_none());
}

#[test]
fn claude_wrapped_paste_submit_before_and_after_echo_with_shifted_transcript_1404() {
    let wrapped = "Run /bin/sleep 25 using Bash. While it is running, check for any addressed \
                   inbox notice from another crew member, run `runner msg read`, acknowledge it \
                   once, and finish with QA1404-DONE in one concise reply.";
    assert_eq!(wrapped.len(), 207);
    let row1 = &wrapped[..74];
    let row2 = &wrapped[74..148];
    let row3 = &wrapped[148..];
    let border = "─".repeat(78);

    for (case, submit_before_echo, one_frame_submit, empty_after) in [
        ("submit after echo, blank recovery", false, false, ""),
        (
            "submit after echo, dim recovery",
            false,
            false,
            "\x1b[2mTry refactoring this\x1b[22m",
        ),
        ("submit before echo, two-frame", true, false, ""),
        ("submit before echo, one-frame pinned", true, true, ""),
    ] {
        let start = Instant::now();
        let mut term = new_term(78, 24);
        feed(
            &mut term,
            format!(
                "\x1b[10;1H❯ seed turn\
                 \x1b[12;1H● Done.\
                 \x1b[13;1H- first bullet\
                 \x1b[14;1H- second bullet\
                 \x1b[16;1H✻ Churned for 4s\
                 \x1b[18;1H{border}\
                 \x1b[19;1H❯\u{a0}\
                 \x1b[20;1H{border}\
                 \x1b[19;3H"
            )
            .as_bytes(),
        );
        let mut tracker = InputTracker::new(start);
        tracker.initial_observation(start);
        let submit = InputEvent::Key {
            kind: InputKind::Submit,
        };

        tracker.observe_input(
            &InputEvent::Paste {
                text: wrapped.into(),
            },
            start,
            &term.screen(),
        );
        if submit_before_echo {
            tracker.observe_input(&submit, start + Duration::from_millis(2), &term.screen());
        }

        if !one_frame_submit {
            // 3-row wrapped composer shifts bullets and spinner up 2 rows.
            feed(
                &mut term,
                format!(
                    "\x1b[2J\x1b[8;1H❯ seed turn\
                     \x1b[10;1H● Done.\
                     \x1b[11;1H- first bullet\
                     \x1b[12;1H- second bullet\
                     \x1b[14;1H✻ Churned for 4s\
                     \x1b[16;1H{border}\
                     \x1b[17;1H❯\u{a0}{row1}\
                     \x1b[18;1H  {row2}\
                     \x1b[19;1H  {row3}\
                     \x1b[20;1H{border}\
                     \x1b[19;62H"
                )
                .as_bytes(),
            );
            assert_eq!(
                tracker
                    .observe_output(start + Duration::from_millis(10), &term.screen())
                    .unwrap()
                    .state,
                InputState::Drafting,
                "{case}"
            );
            if !submit_before_echo {
                assert_eq!(
                    tracker
                        .observe_input(&submit, start + Duration::from_millis(20), &term.screen())
                        .unwrap()
                        .state,
                    InputState::Submitted,
                    "{case}"
                );
            }
        }

        // Active turn frame: submitted prompt in transcript with ASCII space, empty NBSP composer.
        feed(
            &mut term,
            format!(
                "\x1b[2J\x1b[8;1H- first bullet\
                 \x1b[9;1H- second bullet\
                 \x1b[11;1H✻ Churned for 4s\
                 \x1b[13;1H❯ {row1}\
                 \x1b[14;1H  {row2}\
                 \x1b[15;1H  {row3}\
                 \x1b[16;1H● Bash(/bin/sleep 25)\
                 \x1b[17;1H  ⎿  Running…\
                 \x1b[18;1H{border}\
                 \x1b[19;1H❯\u{a0}{empty_after}\
                 \x1b[20;1H{border}\
                 \x1b[19;3H"
            )
            .as_bytes(),
        );
        tracker.observe_output(start + Duration::from_millis(30), &term.screen());
        assert_eq!(
            tracker.latest_observation().state,
            InputState::Idle,
            "{case}: active turn with empty composer must be Idle"
        );
        assert!(
            tracker
                .recheck_delivery(start + Duration::from_secs(15), &term.screen())
                .is_none(),
            "{case}: mid-turn recheck must stay Idle"
        );

        // Follow-up unsubmitted wrapped paste still holds as Drafting until cleared.
        let draft_start = start + Duration::from_secs(20);
        tracker.observe_input(
            &InputEvent::Paste {
                text: wrapped.into(),
            },
            draft_start,
            &term.screen(),
        );
        feed(
            &mut term,
            format!(
                "\x1b[2J\x1b[11;1H- first bullet\
                 \x1b[12;1H- second bullet\
                 \x1b[14;1H✻ Churned for 4s\
                 \x1b[16;1H{border}\
                 \x1b[17;1H❯\u{a0}{row1}\
                 \x1b[18;1H  {row2}\
                 \x1b[19;1H  {row3}\
                 \x1b[20;1H{border}\
                 \x1b[19;62H"
            )
            .as_bytes(),
        );
        assert_eq!(
            tracker
                .observe_output(draft_start + Duration::from_millis(10), &term.screen())
                .unwrap()
                .state,
            InputState::Drafting,
            "{case}: unsubmitted wrapped paste must hold"
        );
        assert!(
            tracker
                .recheck_delivery(draft_start + Duration::from_secs(30), &term.screen())
                .is_none(),
            "{case}: recheck must keep genuine wrapped draft held"
        );
        assert_eq!(
            tracker.latest_observation().state,
            InputState::Drafting,
            "{case}"
        );

        feed(
            &mut term,
            format!(
                "\x1b[2J\x1b[13;1H- first bullet\
                 \x1b[14;1H- second bullet\
                 \x1b[16;1H✻ Churned for 4s\
                 \x1b[18;1H{border}\
                 \x1b[19;1H❯\u{a0}{empty_after}\
                 \x1b[20;1H{border}\
                 \x1b[19;3H"
            )
            .as_bytes(),
        );
        assert_eq!(
            tracker
                .observe_output(draft_start + Duration::from_secs(31), &term.screen())
                .unwrap()
                .state,
            InputState::Idle,
            "{case}: clearing wrapped draft releases to Idle"
        );
    }
}

#[test]
fn trimmed_empty_ascii_and_nbsp_prompts_handle_wrapped_and_collapsed_pastes_1404() {
    let wrapped = "Run /bin/sleep 25 using Bash. While it is running, check for any addressed \
                   inbox notice from another crew member, run `runner msg read`, acknowledge it \
                   once, and finish with QA1404-DONE in one concise reply.";
    let collapsed_input = "line one\nline two\nline three\nline four\nline five\nline six";

    for prefix in ["❯\u{a0}", "❯ ", "> ", "› ", "$ "] {
        for collapsed in [false, true] {
            let start = Instant::now();
            let mut term = new_term(78, 16);
            feed(
                &mut term,
                format!(
                    "\x1b[5;1H- first bullet\
                     \x1b[6;1H- second bullet\
                     \x1b[8;1H✻ Churned for 4s\
                     \x1b[12;1H{prefix}\x1b[12;3H"
                )
                .as_bytes(),
            );
            let mut tracker = InputTracker::new(start);
            tracker.initial_observation(start);

            let text = if collapsed { collapsed_input } else { wrapped };
            tracker.observe_input(
                &InputEvent::Paste { text: text.into() },
                start,
                &term.screen(),
            );
            let echo = if collapsed {
                format!("\x1b[12;1H{prefix}[Pasted text #1 +5 lines]\x1b[12;29H")
            } else {
                format!(
                    "\x1b[10;1H{prefix}{}\
                     \x1b[11;1H  {}\
                     \x1b[12;1H  {}\x1b[12;62H",
                    &wrapped[..74],
                    &wrapped[74..148],
                    &wrapped[148..],
                )
            };
            feed(
                &mut term,
                format!(
                    "\x1b[2J\x1b[3;1H- first bullet\
                     \x1b[4;1H- second bullet\
                     \x1b[6;1H✻ Churned for 4s\
                     {echo}"
                )
                .as_bytes(),
            );
            assert_eq!(
                tracker
                    .observe_output(start + Duration::from_millis(10), &term.screen())
                    .unwrap()
                    .state,
                InputState::Drafting,
                "prefix={prefix:?} collapsed={collapsed}"
            );
            assert!(
                tracker
                    .recheck_delivery(start + Duration::from_secs(5), &term.screen())
                    .is_none(),
                "prefix={prefix:?} collapsed={collapsed}"
            );
            assert_eq!(
                tracker.latest_observation().state,
                InputState::Drafting,
                "prefix={prefix:?} collapsed={collapsed}"
            );

            tracker.observe_input(
                &InputEvent::Key {
                    kind: InputKind::Submit,
                },
                start + Duration::from_secs(6),
                &term.screen(),
            );
            feed(
                &mut term,
                format!(
                    "\x1b[2J\x1b[3;1H- first bullet\
                     \x1b[4;1H- second bullet\
                     \x1b[6;1H✻ Churned for 4s\
                     \x1b[12;1H{prefix}\x1b[12;3H"
                )
                .as_bytes(),
            );
            assert_eq!(
                tracker
                    .observe_output(
                        start + Duration::from_secs(6) + Duration::from_millis(10),
                        &term.screen(),
                    )
                    .unwrap()
                    .state,
                InputState::Idle,
                "prefix={prefix:?} collapsed={collapsed}"
            );
        }
    }
}

#[test]
fn repeated_wrapped_paste_pushing_identical_history_offscreen_holds_drafting_1404() {
    let twice = "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz";

    for (case, row2, row3, cursor_col) in [
        (
            "unindented wrap",
            "stuvwxyzabcdefghijkl",
            "mnopqrstuvwxyz",
            15,
        ),
        (
            "indented wrap",
            "  stuvwxyzabcdefghij",
            "  klmnopqrstuvwxyz",
            19,
        ),
    ] {
        let start = Instant::now();
        let mut term = new_term(20, 6);
        feed(
            &mut term,
            "\x1b[1;1H> abcdefghijklmnopqr\x1b[6;1H> Try a task\x1b[6;3H".as_bytes(),
        );
        let mut tracker = InputTracker::new(start);
        tracker.initial_observation(start);

        tracker.observe_input(
            &InputEvent::Paste { text: twice.into() },
            start,
            &term.screen(),
        );
        // A history-only scroll moving the old row without live composer continuations does not
        // falsely satisfy the probe.
        feed(
            &mut term,
            "\x1b[2J\x1b[2;1H> abcdefghijklmnopqr\x1b[6;1H> Try a task\x1b[6;3H".as_bytes(),
        );
        assert!(
            tracker
                .observe_output(start + Duration::from_millis(5), &term.screen())
                .is_none(),
            "{case}: history-only scroll must stay pending"
        );
        assert_eq!(
            tracker.latest_observation().state,
            InputState::Idle,
            "{case}"
        );

        // The 3-row composer pushes the identical history row offscreen so count stays 1 -> 1.
        feed(
            &mut term,
            format!(
                "\x1b[2J\x1b[4;1H> abcdefghijklmnopqr\
                 \x1b[5;1H{row2}\
                 \x1b[6;1H{row3}\x1b[6;{cursor_col}H"
            )
            .as_bytes(),
        );
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_millis(15), &term.screen())
                .unwrap()
                .state,
            InputState::Drafting,
            "{case}: live repeated wrapped draft must enter Drafting"
        );
        // Past ECHO_WINDOW and across recheck, the genuine draft remains held.
        assert!(
            tracker
                .observe_output(start + Duration::from_secs(2), &term.screen())
                .is_none(),
            "{case}"
        );
        assert!(
            tracker
                .recheck_delivery(start + Duration::from_secs(30), &term.screen())
                .is_none(),
            "{case}"
        );
        assert_eq!(
            tracker.latest_observation().state,
            InputState::Drafting,
            "{case}: repeated wrapped draft must stay Drafting through recheck"
        );

        // Clearing the composer returns to Idle.
        feed(
            &mut term,
            "\x1b[2J\x1b[6;1H> Try a task\x1b[6;3H".as_bytes(),
        );
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_secs(31), &term.screen())
                .unwrap()
                .state,
            InputState::Idle,
            "{case}: clear returns to Idle"
        );
    }
}

#[test]
fn shifted_bullet_matching_paste_first_line_cannot_beat_anchored_collapsed_paste_1404() {
    let six_lines = "Run\nline two\nline three\nline four\nline five\nline six";

    for (case, early_history_frame, brand_new_bullet, clear_instead_of_submit) in [
        ("combined shift + submit", false, false, false),
        ("early shift frame + submit", true, false, false),
        ("brand-new bullet + submit", false, true, false),
        ("combined shift + clear", false, false, true),
    ] {
        let start = Instant::now();
        let mut term = new_term(78, 12);
        let initial_rows = if brand_new_bullet {
            "\x1b[2;1H- previous\x1b[9;1H❯\u{a0}\x1b[9;3H"
        } else {
            "\x1b[2;1H- previous\x1b[3;1H- Run\x1b[9;1H❯\u{a0}\x1b[9;3H"
        };
        feed(&mut term, initial_rows.as_bytes());
        let mut tracker = InputTracker::new(start);
        tracker.initial_observation(start);

        tracker.observe_input(
            &InputEvent::Paste {
                text: six_lines.into(),
            },
            start,
            &term.screen(),
        );

        if early_history_frame {
            // Frame 1 only shifts "- Run" up one row while the empty composer has not echoed yet.
            feed(
                &mut term,
                "\x1b[2J\x1b[2;1H- Run\x1b[9;1H❯\u{a0}\x1b[9;3H".as_bytes(),
            );
            assert!(
                tracker
                    .observe_output(start + Duration::from_millis(5), &term.screen())
                    .is_none(),
                "{case}: early shifted bullet must not match"
            );
            assert_eq!(
                tracker.latest_observation().state,
                InputState::Idle,
                "{case}"
            );
        }

        // Repaint shifts/shows "- Run" in history and paints the collapsed paste in the composer.
        feed(
            &mut term,
            "\x1b[2J\x1b[2;1H- Run\x1b[9;1H❯\u{a0}[Pasted text #1 +5 lines]\x1b[9;28H".as_bytes(),
        );
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_millis(15), &term.screen())
                .unwrap()
                .state,
            InputState::Drafting,
            "{case}: collapsed paste must enter Drafting"
        );

        if clear_instead_of_submit {
            feed(
                &mut term,
                "\x1b[2J\x1b[2;1H- Run\x1b[9;1H❯\u{a0}\x1b[9;3H".as_bytes(),
            );
            assert_eq!(
                tracker
                    .observe_output(start + Duration::from_secs(1), &term.screen())
                    .unwrap()
                    .state,
                InputState::Idle,
                "{case}: clearing composer must return to Idle despite bullet"
            );
        } else {
            assert_eq!(
                tracker
                    .observe_input(
                        &InputEvent::Key {
                            kind: InputKind::Submit,
                        },
                        start + Duration::from_millis(50),
                        &term.screen(),
                    )
                    .unwrap()
                    .state,
                InputState::Submitted,
                "{case}"
            );
            // Bullet stays on screen while composer returns to empty "❯\u{a0}".
            feed(
                &mut term,
                "\x1b[2J\x1b[2;1H- Run\x1b[5;1H❯ [Pasted text #1 +5 lines]\x1b[9;1H❯\u{a0}\x1b[9;3H"
                    .as_bytes(),
            );
            assert_eq!(
                tracker
                    .observe_output(start + Duration::from_millis(80), &term.screen())
                    .unwrap()
                    .state,
                InputState::Idle,
                "{case}: submit with empty composer must release to Idle"
            );
        }

        assert!(
            tracker
                .recheck_delivery(start + Duration::from_secs(30), &term.screen())
                .is_none(),
            "{case}: 30s recheck must stay Idle"
        );
        assert_eq!(
            tracker.latest_observation().state,
            InputState::Idle,
            "{case}"
        );
    }
}

#[test]
fn early_history_only_bullet_and_substring_continuation_keep_probe_pending_1404() {
    let six_lines = "Run\nline two\nline three\nline four\nline five\nline six";

    for (case, initial, early_frame) in [
        (
            "brand-new bullet while empty composer stays untouched",
            "\x1b[2;1H- previous\x1b[9;1H❯\u{a0}\x1b[9;3H",
            "\x1b[2;1H\x1b[K- Run\x1b[9;3H",
        ),
        (
            "shifted bullet + stray substring line while empty composer stays untouched",
            "\x1b[2;1H- previous\x1b[3;1H- Run\x1b[9;1H❯\u{a0}\x1b[9;3H",
            "\x1b[2J\x1b[2;1H- Run\x1b[3;1H  two\x1b[9;1H❯\u{a0}\x1b[9;3H",
        ),
        (
            "shifted bullet + stray substring line while composer row temporarily clears",
            "\x1b[2;1H- previous\x1b[3;1H- Run\x1b[9;1H❯\u{a0}\x1b[9;3H",
            "\x1b[2J\x1b[2;1H- Run\x1b[3;1H  two\x1b[9;1H\x1b[K\x1b[9;1H",
        ),
        (
            "split transcript repaint leaving paint cursor at end of shifted bullet",
            "\x1b[2;1H- previous\x1b[3;1H- Run\x1b[9;1H❯\u{a0}\x1b[9;3H",
            "\x1b[3;1H\x1b[K\x1b[2;1H\x1b[K- Run",
        ),
        (
            "split full-screen redraw ending after shifted bullet before composer paint",
            "\x1b[2;1H- previous\x1b[3;1H- Run\x1b[9;1H❯\u{a0}\x1b[9;3H",
            "\x1b[2J\x1b[2;1H- Run",
        ),
    ] {
        let start = Instant::now();
        let mut term = new_term(78, 12);
        feed(&mut term, initial.as_bytes());
        let mut tracker = InputTracker::new(start);
        tracker.initial_observation(start);

        tracker.observe_input(
            &InputEvent::Paste {
                text: six_lines.into(),
            },
            start,
            &term.screen(),
        );

        // Early history-only frame before the composer echoes must keep the probe pending.
        feed(&mut term, early_frame.as_bytes());
        assert!(
            tracker
                .observe_output(start + Duration::from_millis(5), &term.screen())
                .is_none(),
            "{case}: early history-only frame must not emit Drafting"
        );
        assert_eq!(
            tracker.latest_observation().state,
            InputState::Idle,
            "{case}"
        );

        // Next frame paints the real collapsed composer echo.
        feed(
            &mut term,
            "\x1b[9;1H\x1b[K❯\u{a0}[Pasted text #1 +5 lines]\x1b[9;28H".as_bytes(),
        );
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_millis(15), &term.screen())
                .unwrap()
                .state,
            InputState::Drafting,
            "{case}: real collapsed composer must enter Drafting"
        );

        // Submitting and returning to the empty composer with the bullet still visible clears
        // Drafting and stays Idle through the 30s recheck.
        assert_eq!(
            tracker
                .observe_input(
                    &InputEvent::Key {
                        kind: InputKind::Submit,
                    },
                    start + Duration::from_millis(50),
                    &term.screen(),
                )
                .unwrap()
                .state,
            InputState::Submitted,
            "{case}"
        );
        feed(&mut term, "\x1b[9;1H\x1b[K❯\u{a0}\x1b[9;3H".as_bytes());
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_millis(80), &term.screen())
                .unwrap()
                .state,
            InputState::Idle,
            "{case}: empty composer after submit must clear to Idle"
        );
        assert!(
            tracker
                .recheck_delivery(start + Duration::from_secs(30), &term.screen())
                .is_none(),
            "{case}: 30s recheck must remain Idle"
        );
        assert_eq!(
            tracker.latest_observation().state,
            InputState::Idle,
            "{case}"
        );
    }

    // Split repaint: chunk 1 leaves the paint cursor at the end of "- Run", chunk 2 restores the
    // cursor to the empty composer, and chunk 3 moves the composer to another row with the echo.
    let start = Instant::now();
    let mut term = new_term(78, 12);
    feed(
        &mut term,
        "\x1b[2;1H- previous\x1b[3;1H- Run\x1b[9;1H❯\u{a0}\x1b[9;3H".as_bytes(),
    );
    let mut tracker = InputTracker::new(start);
    tracker.initial_observation(start);
    tracker.observe_input(
        &InputEvent::Paste {
            text: six_lines.into(),
        },
        start,
        &term.screen(),
    );
    feed(&mut term, b"\x1b[3;1H\x1b[K\x1b[2;1H\x1b[K- Run");
    assert!(tracker
        .observe_output(start + Duration::from_millis(5), &term.screen())
        .is_none());
    assert_eq!(tracker.latest_observation().state, InputState::Idle);

    feed(&mut term, b"\x1b[9;3H");
    assert!(tracker
        .observe_output(start + Duration::from_millis(10), &term.screen())
        .is_none());
    assert_eq!(tracker.latest_observation().state, InputState::Idle);

    feed(
        &mut term,
        "\x1b[9;1H\x1b[K\x1b[7;1H❯\u{a0}[Pasted text #1 +5 lines]\x1b[7;28H".as_bytes(),
    );
    assert_eq!(
        tracker
            .observe_output(start + Duration::from_millis(20), &term.screen())
            .unwrap()
            .state,
        InputState::Drafting
    );
    assert_eq!(
        tracker
            .observe_input(
                &InputEvent::Key {
                    kind: InputKind::Submit,
                },
                start + Duration::from_millis(50),
                &term.screen(),
            )
            .unwrap()
            .state,
        InputState::Submitted
    );
    feed(
        &mut term,
        "\x1b[7;1H\x1b[K\x1b[9;1H❯\u{a0}\x1b[9;3H".as_bytes(),
    );
    assert_eq!(
        tracker
            .observe_output(start + Duration::from_millis(80), &term.screen())
            .unwrap()
            .state,
        InputState::Idle
    );
    assert!(tracker
        .recheck_delivery(start + Duration::from_secs(30), &term.screen())
        .is_none());
    assert_eq!(tracker.latest_observation().state, InputState::Idle);
}

#[test]
fn pre_input_paint_cursor_on_transcript_row_still_tracks_real_composer_echo_1404() {
    let six_lines = "Run\nline two\nline three\nline four\nline five\nline six";

    // Case 1: pre-input paint cursor at the end of "✻ Thinking… " while empty "❯\u{a0}" sits below.
    {
        let start = Instant::now();
        let mut term = new_term(78, 12);
        feed(
            &mut term,
            "\x1b[9;1H❯\u{a0}\x1b[2;1H✻ Thinking… ".as_bytes(),
        );
        let mut tracker = InputTracker::new(start);
        tracker.initial_observation(start);
        tracker.observe_input(
            &InputEvent::Paste {
                text: six_lines.into(),
            },
            start,
            &term.screen(),
        );
        feed(
            &mut term,
            "\x1b[9;1H\x1b[K❯\u{a0}[Pasted text #1 +5 lines]\x1b[9;28H".as_bytes(),
        );
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_millis(10), &term.screen())
                .unwrap()
                .state,
            InputState::Drafting
        );
        assert!(tracker
            .recheck_delivery(start + Duration::from_secs(30), &term.screen())
            .is_none());
        assert_eq!(tracker.latest_observation().state, InputState::Drafting);
        feed(&mut term, "\x1b[9;1H\x1b[K❯\u{a0}\x1b[9;3H".as_bytes());
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_secs(31), &term.screen())
                .unwrap()
                .state,
            InputState::Idle
        );
    }

    // Case 2: pre-input paint cursor on "- " while user types a single "x" into "❯\u{a0}".
    {
        let start = Instant::now();
        let mut term = new_term(78, 12);
        feed(&mut term, "\x1b[9;1H❯\u{a0}\x1b[2;1H- ".as_bytes());
        let mut tracker = InputTracker::new(start);
        tracker.initial_observation(start);
        tracker.observe_input(
            &InputEvent::Key {
                kind: InputKind::Content { text: "x".into() },
            },
            start,
            &term.screen(),
        );
        feed(&mut term, "\x1b[9;1H\x1b[K❯\u{a0}x\x1b[9;4H".as_bytes());
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_millis(10), &term.screen())
                .unwrap()
                .state,
            InputState::Drafting
        );
        assert!(tracker
            .recheck_delivery(start + Duration::from_secs(30), &term.screen())
            .is_none());
        assert_eq!(tracker.latest_observation().state, InputState::Drafting);
        feed(&mut term, "\x1b[9;1H\x1b[K❯\u{a0}\x1b[9;3H".as_bytes());
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_secs(31), &term.screen())
                .unwrap()
                .state,
            InputState::Idle
        );
    }

    // Case 3: pre-input paint cursor on "- ", next frame paints both "- Run" and the real
    // collapsed composer echo under the post-input cursor.
    {
        let start = Instant::now();
        let mut term = new_term(78, 12);
        feed(&mut term, "\x1b[9;1H❯\u{a0}\x1b[2;1H- ".as_bytes());
        let mut tracker = InputTracker::new(start);
        tracker.initial_observation(start);
        tracker.observe_input(
            &InputEvent::Paste {
                text: six_lines.into(),
            },
            start,
            &term.screen(),
        );
        feed(
            &mut term,
            "\x1b[2;1H\x1b[K- Run\x1b[9;1H\x1b[K❯\u{a0}[Pasted text #1 +5 lines]\x1b[9;28H"
                .as_bytes(),
        );
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_millis(10), &term.screen())
                .unwrap()
                .state,
            InputState::Drafting
        );
        assert_eq!(
            tracker
                .observe_input(
                    &InputEvent::Key {
                        kind: InputKind::Submit,
                    },
                    start + Duration::from_millis(20),
                    &term.screen(),
                )
                .unwrap()
                .state,
            InputState::Submitted
        );
        feed(&mut term, "\x1b[9;1H\x1b[K❯\u{a0}\x1b[9;3H".as_bytes());
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_millis(30), &term.screen())
                .unwrap()
                .state,
            InputState::Idle
        );
        assert!(tracker
            .recheck_delivery(start + Duration::from_secs(30), &term.screen())
            .is_none());
        assert_eq!(tracker.latest_observation().state, InputState::Idle);
    }
}

#[test]
fn collapsed_paste_followed_by_coalesced_key_holds_drafting_and_rejects_transcript_1404() {
    let six_lines = "line one\nline two\nline three\nline four\nline five\nline six";

    for (case, lead_key, tail_key, echoed_composer) in [
        (
            "paste + trailing key",
            None,
            "x",
            "❯\u{a0}[Pasted text #1 +5 lines]x",
        ),
        (
            "lead key + paste + trailing key",
            Some("hi "),
            "x",
            "❯\u{a0}hi [Pasted text #1 +5 lines]x",
        ),
    ] {
        let start = Instant::now();
        let mut term = new_term(78, 12);
        feed(
            &mut term,
            "\x1b[2;1H- prior\x1b[9;1H❯\u{a0}Try a task\x1b[9;3H".as_bytes(),
        );
        let mut tracker = InputTracker::new(start);
        tracker.initial_observation(start);

        if let Some(lead) = lead_key {
            tracker.observe_input(
                &InputEvent::Key {
                    kind: InputKind::Content { text: lead.into() },
                },
                start,
                &term.screen(),
            );
        }
        tracker.observe_input(
            &InputEvent::Paste {
                text: six_lines.into(),
            },
            start + Duration::from_millis(1),
            &term.screen(),
        );
        tracker.observe_input(
            &InputEvent::Key {
                kind: InputKind::Content {
                    text: tail_key.into(),
                },
            },
            start + Duration::from_millis(2),
            &term.screen(),
        );

        // An unrelated transcript row with a collapsed marker + mismatched suffix is rejected.
        feed(
            &mut term,
            "\x1b[2;1H\x1b[K- [Pasted text #1 +5 lines]y\x1b[9;3H".as_bytes(),
        );
        assert!(
            tracker
                .observe_output(start + Duration::from_millis(5), &term.screen())
                .is_none(),
            "{case}: mismatched transcript suffix must not match"
        );
        assert_eq!(
            tracker.latest_observation().state,
            InputState::Idle,
            "{case}"
        );

        // Painting the real composer holds as Drafting past ECHO_WINDOW and recheck.
        let cursor_col = echoed_composer.chars().count() + 1;
        feed(
            &mut term,
            format!("\x1b[9;1H\x1b[K{echoed_composer}\x1b[9;{cursor_col}H").as_bytes(),
        );
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_millis(15), &term.screen())
                .unwrap()
                .state,
            InputState::Drafting,
            "{case}: collapsed paste + coalesced key must enter Drafting"
        );
        assert!(
            tracker
                .observe_output(start + Duration::from_secs(2), &term.screen())
                .is_none(),
            "{case}"
        );
        assert!(
            tracker
                .recheck_delivery(start + Duration::from_secs(30), &term.screen())
                .is_none(),
            "{case}"
        );
        assert_eq!(
            tracker.latest_observation().state,
            InputState::Drafting,
            "{case}: genuine mixed paste/key draft must stay held"
        );

        // Clearing back to the placeholder returns to Idle.
        feed(
            &mut term,
            "\x1b[9;1H\x1b[K❯\u{a0}Try a task\x1b[9;3H".as_bytes(),
        );
        assert_eq!(
            tracker
                .observe_output(start + Duration::from_secs(31), &term.screen())
                .unwrap()
                .state,
            InputState::Idle,
            "{case}: clear releases to Idle"
        );
    }

    // Without a trailing key after the paste, trailing text after a collapsed marker in transcript
    // (even text matching the end of line 1, like " one") must not match.
    let start = Instant::now();
    let mut term = new_term(78, 12);
    feed(
        &mut term,
        "\x1b[2;1H- prior\x1b[9;1H❯\u{a0}Try a task\x1b[9;3H".as_bytes(),
    );
    let mut tracker = InputTracker::new(start);
    tracker.initial_observation(start);
    tracker.observe_input(
        &InputEvent::Paste {
            text: six_lines.into(),
        },
        start,
        &term.screen(),
    );
    feed(
        &mut term,
        "\x1b[2;1H\x1b[K- [Pasted text #1 +5 lines] one\x1b[9;3H".as_bytes(),
    );
    assert!(tracker
        .observe_output(start + Duration::from_millis(10), &term.screen())
        .is_none());
    assert_eq!(tracker.latest_observation().state, InputState::Idle);
}

#[test]
fn recorded_input_transitions_follow_the_grid() {
    let mut paths = std::fs::read_dir(fixtures_dir())
        .expect("fixtures dir")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("input-") && name.ends_with(".ndjson"))
        })
        .collect::<Vec<_>>();
    paths.sort();
    assert!(!paths.is_empty(), "input fixture corpus is empty");

    for path in paths {
        let fixture = Fixture::load(&path).unwrap_or_else(|error| {
            panic!("load {}: {error:#}", path.display());
        });
        let started = Instant::now();
        let mut term = new_term(fixture.header.cols, fixture.header.rows);
        let mut tracker = InputTracker::new(started);
        let mut actual = vec![transition(0, tracker.initial_observation(started))];
        for event in fixture.events {
            let (ms, observation) = match event {
                FixtureEvent::Data { ms, data } => {
                    feed(&mut term, &decode_chunk(&data).unwrap());
                    (
                        ms,
                        tracker.observe_output(started + Duration::from_millis(ms), &term.screen()),
                    )
                }
                FixtureEvent::Input {
                    ms,
                    input: FixtureInput::Event(input),
                } => (
                    ms,
                    tracker.observe_input(
                        &input,
                        started + Duration::from_millis(ms),
                        &term.screen(),
                    ),
                ),
                FixtureEvent::Input {
                    input: FixtureInput::LegacyBytes(_),
                    ..
                }
                | FixtureEvent::Exit { .. } => continue,
                FixtureEvent::Resize { cols, rows, .. } => {
                    term.resize(cols, rows);
                    continue;
                }
            };
            if let Some(observation) = observation {
                actual.push(transition(ms, observation));
            }
        }
        let actual = format!("{}\n", actual.join("\n"));
        let expected_path = path.with_extension("expected.txt");
        let expected = std::fs::read_to_string(&expected_path)
            .unwrap_or_else(|_| panic!("missing {}", expected_path.display()));
        assert_eq!(actual, expected, "transition drift in {}", path.display());
    }
}
