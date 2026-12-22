use gpui::{Modifiers, TestAppContext, VisualTestContext, WindowHandle};
use runner_core::protocol::changes::DiffOp;

use super::*;

const WIDTH: f32 = 500.;
const HEIGHT: f32 = 300.;

fn open(
    mode: DiffViewMode,
    lines: u32,
    columns: usize,
) -> (WindowHandle<UnifiedDiffView>, VisualTestContext) {
    let text = format!("{}\n", "x".repeat(columns)).repeat(lines as usize);
    open_sides(
        mode,
        lines,
        &text,
        &text,
        vec![DiffOp::Context { count: lines }],
    )
}

fn open_sides(
    mode: DiffViewMode,
    lines: u32,
    old: &str,
    new: &str,
    ops: Vec<DiffOp>,
) -> (WindowHandle<UnifiedDiffView>, VisualTestContext) {
    let old = Arc::new(Document::decode(old.as_bytes()));
    let new = Arc::new(Document::decode(new.as_bytes()));
    let hunk = DiffHunk {
        header: "@@".into(),
        old_start: 1,
        old_lines: lines,
        new_start: 1,
        new_lines: lines,
        ops,
    };
    let cx = &mut TestAppContext::single();
    let window = cx.add_window(|_, cx| {
        let mut view =
            UnifiedDiffView::new(old, new, &[hunk], None, "file.rs".into(), false, false, cx);
        view.set_mode(mode, cx);
        view.set_show_viewed_footer(true);
        view
    });
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(size(px(WIDTH), px(HEIGHT)));
    // The pointer starts over the view, which shows the bars.
    visual.simulate_mouse_move(point(px(-10.), px(-10.)), None, Modifiers::default());
    visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(1));
    visual.run_until_parked();
    (window, visual)
}

fn metrics(window: &WindowHandle<UnifiedDiffView>, visual: &VisualTestContext) -> Metrics {
    window
        .read_with(visual, |view, _| view.metrics.get().unwrap())
        .unwrap()
}

#[test]
fn the_scrollbars_reserve_permanent_right_inset_and_show_when_overflowing() {
    for mode in [DiffViewMode::Unified, DiffViewMode::Split] {
        for (lines, columns, vertical_overflow, horizontal_overflow) in [
            (3, 5, false, false),
            (200, 5, true, false),
            (3, 500, false, true),
            (200, 500, true, true),
        ] {
            let expected_bottom = if horizontal_overflow { 16. } else { 8. };
            let (window, mut visual) = open(mode, lines, columns);
            let resting = metrics(&window, &visual);
            let viewport = resting.viewport();
            assert_eq!(
                viewport.right(),
                px(WIDTH - 12.),
                "{mode:?} {lines}x{columns}"
            );
            assert_eq!(
                viewport.bottom(),
                px(HEIGHT - expected_bottom),
                "{mode:?} {lines}x{columns}"
            );
            let divider = ((px(WIDTH) - px(1.)) * 0.5).floor();
            assert_eq!(resting.left_col_width, divider, "the divider stays centred");
            if mode == DiffViewMode::Split {
                assert_eq!(
                    resting.side_right_abs(DiffSide::Left),
                    divider - px(8.),
                    "left pane keeps 8 px inset before centered divider"
                );
                assert_eq!(
                    resting.side_text_left_abs(DiffSide::Left) + resting.left_text_width(),
                    divider - px(8.)
                );
            }
            let text_right = resting.side_text_left_abs(DiffSide::Right)
                + match mode {
                    DiffViewMode::Unified => resting.scroll_viewport_width(),
                    DiffViewMode::Split => resting.right_text_width(),
                };
            assert_eq!(text_right, viewport.right());
            assert_eq!(resting.side_right_abs(DiffSide::Right), viewport.right());

            // Overflowing axes keep quiet thumbs visible even unfocused.
            let vertical = visual.debug_bounds("SCROLLBAR_THUMB");
            let horizontal = visual.debug_bounds("SCROLLBAR_THUMB_X");
            assert_eq!(
                vertical.is_some(),
                vertical_overflow,
                "{mode:?} {lines}x{columns}"
            );
            assert_eq!(
                horizontal.is_some(),
                horizontal_overflow,
                "{mode:?} {lines}x{columns}"
            );
            assert!(vertical.is_none_or(|thumb| {
                thumb.left() >= viewport.right() && thumb.bottom() <= viewport.bottom()
            }));
            assert!(horizontal.is_none_or(|thumb| thumb.top() >= viewport.bottom()));

            let v_track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
            assert_eq!(v_track.right(), px(WIDTH));
            assert!((v_track.size.width - px(12.)).abs() < px(0.5));
            assert_eq!(v_track.bottom(), viewport.bottom());
            if horizontal_overflow {
                let h_track = visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
                let expected_left = match mode {
                    DiffViewMode::Unified => resting.text_left.max(px(10.)),
                    DiffViewMode::Split => px(10.),
                };
                assert!((h_track.left() - expected_left).abs() <= px(0.55));
                assert_eq!(h_track.right(), viewport.right());
                assert_eq!(h_track.bottom(), px(HEIGHT));
                assert!((h_track.size.height - px(16.)).abs() <= px(0.55));
            }

            visual.simulate_mouse_move(viewport.center(), None, Modifiers::default());
            visual.run_until_parked();
            assert_eq!(metrics(&window, &visual).lanes, resting.lanes);
        }
    }
}

#[test]
fn a_line_that_fits_only_the_left_of_a_split_takes_no_bottom_lane() {
    let short = "x\n".repeat(200);
    let context = vec![DiffOp::Context { count: 200 }];
    let (window, visual) = open_sides(DiffViewMode::Split, 200, &short, &short, context);
    let empty = metrics(&window, &visual);
    assert_eq!(empty.lanes.right, px(12.));
    assert_eq!(empty.lanes.bottom, px(8.));
    // Make `old` have 2 digits (99 lines) and `new` 3 digits (200 lines) or pick a
    // column count that fits `left_text_width()` while exceeding `right_text_width()`.
    let diff_ops = || {
        vec![
            DiffOp::Removed { count: 1 },
            DiffOp::Added { count: 1 },
            DiffOp::Context { count: 199 },
        ]
    };
    let short_old = "x\n".repeat(9);
    let (probe_window, probe_visual) = open_sides(
        DiffViewMode::Split,
        9,
        &short_old,
        &short,
        vec![
            DiffOp::Removed { count: 1 },
            DiffOp::Added { count: 100 },
            DiffOp::Context { count: 8 },
        ],
    );
    let probe = metrics(&probe_window, &probe_visual);
    let columns =
        ((probe.left_text_width() - px(TEXT_PAD_RIGHT)) / probe.char_width).floor() as usize;
    let width = probe.char_width * columns as f32 + px(TEXT_PAD_RIGHT);
    assert!(
        width > probe.right_text_width(),
        "the line fits only the left"
    );
    let old = format!("{}\n{}", "x".repeat(columns), "x\n".repeat(8));
    let (window, mut visual) = open_sides(
        DiffViewMode::Split,
        9,
        &old,
        &short,
        vec![
            DiffOp::Removed { count: 1 },
            DiffOp::Added { count: 100 },
            DiffOp::Context { count: 8 },
        ],
    );
    let lanes = metrics(&window, &visual).lanes;
    assert_eq!((lanes.right, lanes.bottom), (px(12.), px(8.)));
    visual.simulate_mouse_move(point(px(100.), px(100.)), None, Modifiers::default());
    window
        .update(&mut visual, |view, _, cx| {
            view.scroll_by(point(px(-1e6), px(0.)), cx)
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SCROLLBAR_THUMB_X").is_none());
    let scroll = window.read_with(&visual, |view, _| view.scroll).unwrap();
    assert_eq!(scroll.x, px(0.));

    // A removed line that does overflow the left side scrolls only by its
    // own column's overflow, not the narrower right column's.
    let overflow_cols = columns + 10;
    let old_wide = format!("{}\n{}", "x".repeat(overflow_cols), "x\n".repeat(199));
    let (window, mut visual) = open_sides(DiffViewMode::Split, 200, &old_wide, &short, diff_ops());
    let wide_metrics = metrics(&window, &visual);
    assert_eq!(
        (wide_metrics.lanes.right, wide_metrics.lanes.bottom),
        (px(12.), px(16.))
    );
    window
        .update(&mut visual, |view, _, cx| {
            view.scroll_by(point(px(-1e6), px(0.)), cx)
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SCROLLBAR_THUMB_X").is_some());
    let expected_max = wide_metrics.char_width * overflow_cols as f32 + px(TEXT_PAD_RIGHT)
        - wide_metrics.left_text_width();
    let scroll = window.read_with(&visual, |view, _| view.scroll).unwrap();
    assert!((scroll.x - expected_max).abs() < px(0.5));
}

#[test]
fn the_end_of_the_diff_and_its_footer_scroll_clear_of_the_lanes() {
    for mode in [DiffViewMode::Unified, DiffViewMode::Split] {
        for columns in [5, 500] {
            let (window, mut visual) = open(mode, 200, columns);
            window
                .update(&mut visual, |view, _, cx| {
                    view.scroll_by(point(px(-1e6), px(-1e6)), cx)
                })
                .unwrap();
            visual.run_until_parked();
            let metrics = metrics(&window, &visual);
            let viewport = metrics.viewport();
            let (scroll, doc_columns) = window
                .read_with(&visual, |view, _| (view.scroll, view.new_doc.columns()))
                .unwrap();
            let end = metrics.side_text_left_abs(DiffSide::Right)
                + metrics.char_width * doc_columns as f32
                - scroll.x;
            assert!(end <= viewport.right());
            let footer = visual.debug_bounds("CHANGES_DIFF_VIEWED").unwrap();
            assert!(footer.bottom() <= viewport.bottom());
            assert_eq!(footer.right(), viewport.right());
        }
    }
}

#[test]
fn fresh_overflowing_diff_view_shows_scrollbars_without_pointer_movement() {
    for mode in [DiffViewMode::Unified, DiffViewMode::Split] {
        let text = format!("{}\n", "x".repeat(500)).repeat(200);
        let old = Arc::new(Document::decode(text.as_bytes()));
        let new = Arc::new(Document::decode(text.as_bytes()));
        let hunk = DiffHunk {
            header: "@@".into(),
            old_start: 1,
            old_lines: 200,
            new_start: 1,
            new_lines: 200,
            ops: vec![DiffOp::Context { count: 200 }],
        };
        let cx = &mut TestAppContext::single();
        let window = cx.add_window(|_, cx| {
            let mut view =
                UnifiedDiffView::new(old, new, &[hunk], None, "file.txt".into(), false, false, cx);
            view.set_mode(mode, cx);
            view.set_show_viewed_footer(true);
            view
        });
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_resize(size(px(WIDTH), px(HEIGHT)));
        visual.run_until_parked();

        // Both thumbs and inset tracks paint automatically without any pointer event or extra refresh.
        let m = metrics(&window, &visual);
        let v_track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
        let h_track = visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
        assert_eq!(v_track.bottom(), m.viewport().bottom());
        assert_eq!(h_track.right(), m.viewport().right());
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_some());
        assert!(visual.debug_bounds("SCROLLBAR_THUMB_X").is_some());
    }
}

#[test]
fn diff_lanes_and_insets_follow_app_zoom() {
    for mode in [DiffViewMode::Unified, DiffViewMode::Split] {
        let (window, mut visual) = open(mode, 200, 500);
        visual.update(|window, _| {
            window.set_rem_size(px(24.));
            window.refresh();
        });
        visual.run_until_parked();
        let m = metrics(&window, &visual);
        assert_eq!((m.lanes.right, m.lanes.bottom), (px(18.), px(24.)));
        assert_eq!(m.split_left_inset, px(12.));
        let v_track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
        assert!((v_track.size.width - px(18.)).abs() <= px(0.55));
        assert_eq!(v_track.bottom(), px(HEIGHT - 24.));
        let h_track = visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
        assert!((h_track.size.height - px(24.)).abs() <= px(0.55));
        assert!(h_track.left() >= px(15.));
        assert_eq!(h_track.right(), px(WIDTH - 18.));
    }
}
