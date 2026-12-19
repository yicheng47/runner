use std::time::{Duration, Instant};

use runner_terminal::input_state::{bench_relocate_row, InputEvent, InputState, InputTracker};
use runner_terminal::mappings::InputKind;
use runner_terminal::replay::{feed, new_term};

const WORKLOAD: &str = "input_tracker";
const COLS: u16 = 200;
const ROWS: u16 = 60;
const ITERATIONS: u32 = 20_000;

fn should_run_bench(name: &str) -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--list") {
        if args.iter().any(|arg| arg == "--bench") {
            println!("{name}: benchmark");
        }
        return false;
    }
    args.iter().any(|arg| arg == "--bench")
}

fn main() {
    if !should_run_bench(WORKLOAD) {
        return;
    }

    let start = Instant::now();
    let mut term = new_term(COLS, ROWS);
    feed(&mut term, b"\x1b[59;1H\xe2\x9d\xaf Placeholder");

    let mut idle = InputTracker::new(start);
    idle.initial_observation(start);
    let measured_at = Instant::now();
    for _ in 0..ITERATIONS {
        std::hint::black_box(idle.observe_output(Instant::now(), &term.screen()));
    }
    let idle_us = measured_at.elapsed().as_secs_f64() * 1_000_000.0 / ITERATIONS as f64;

    let mut drafting = InputTracker::new(start);
    drafting.initial_observation(start);
    drafting.observe_input(
        &InputEvent::Key {
            kind: InputKind::Content { text: "x".into() },
        },
        start,
        &term.screen(),
    );
    feed(&mut term, b"\r\x1b[K\xe2\x9d\xaf x");
    let observed = drafting
        .observe_output(start + Duration::from_millis(1), &term.screen())
        .expect("drafting benchmark fixture must emit InputObservation");
    assert_eq!(
        observed.state,
        InputState::Drafting,
        "drafting benchmark fixture must enter InputState::Drafting"
    );
    let measured_at = Instant::now();
    for _ in 0..ITERATIONS {
        std::hint::black_box(drafting.observe_output(Instant::now(), &term.screen()));
    }
    let drafting_us = measured_at.elapsed().as_secs_f64() * 1_000_000.0 / ITERATIONS as f64;

    let measured_at = Instant::now();
    for _ in 0..ITERATIONS {
        std::hint::black_box(bench_relocate_row(
            &term.screen(),
            "missing-prefix ",
            30,
            None,
        ));
    }
    let relocation_us = measured_at.elapsed().as_secs_f64() * 1_000_000.0 / ITERATIONS as f64;

    let measured_at = Instant::now();
    for _ in 0..ITERATIONS {
        std::hint::black_box(bench_relocate_row(
            &term.screen(),
            "missing-prefix ",
            30,
            Some('─'),
        ));
    }
    let framed_us = measured_at.elapsed().as_secs_f64() * 1_000_000.0 / ITERATIONS as f64;

    println!(
        "workload={WORKLOAD} platform={} arch={} grid={COLS}x{ROWS} iterations_per_case={ITERATIONS} cases=4 samples={} errors=0 unit=us_per_chunk idle_us={idle_us:.3} drafting_us={drafting_us:.3} relocation_us={relocation_us:.3} framed_us={framed_us:.3}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        u64::from(ITERATIONS) * 4,
    );
}
