/// Wire grid bounds enforced by the companion protocol (`ViewportRequest::clamped_size`).
pub const REMOTE_MIN_COLS: u16 = 20;
pub const REMOTE_MAX_COLS: u16 = 512;
pub const REMOTE_MIN_ROWS: u16 = 8;
pub const REMOTE_MAX_ROWS: u16 = 256;

/// Maximum unacknowledged pushes for the same `(epoch, clamped_size)` when a
/// remote host still reports a zero cell size. Allows recovery if a current
/// host transiently drops or rejects the first same-grid resize while keeping
/// a legacy zero-cell host from spinning across subsequent repaints.
pub const REMOTE_ZERO_CELL_MAX_ATTEMPTS: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalGridSize {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl TerminalGridSize {
    pub fn clamped_remote(self) -> Self {
        Self {
            cols: self.cols.clamp(REMOTE_MIN_COLS, REMOTE_MAX_COLS),
            rows: self.rows.clamp(REMOTE_MIN_ROWS, REMOTE_MAX_ROWS),
            cell_width: self.cell_width,
            cell_height: self.cell_height,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RemoteZeroCellState {
    last: Option<RemoteZeroCellAttempt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RemoteZeroCellAttempt {
    attach_epoch: u64,
    resize_epoch: u64,
    cols: u16,
    rows: u16,
    attempts: u8,
}

impl RemoteZeroCellState {
    pub fn clear(&mut self) {
        self.last = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizePushVerdict {
    Push(TerminalGridSize),
    Unchanged,
    SuppressedUnplaced,
    SuppressedNonOwner,
}

/// Decides whether prepaint should push a resize, clamping the compared and
/// pushed grid to the companion wire bounds for remote mirrors (while leaving
/// local measurements untouched) and bounding unacknowledged pushes when a
/// remote host reports a zero cell size.
///
/// A zero-cell `Resized` does not establish peer capability (a current host can
/// legitimately report zero before any desktop pane has measured it, including
/// on a controller-only event), so the first measured push for a `(cols, rows)`
/// target is always allowed up to `REMOTE_ZERO_CELL_MAX_ATTEMPTS`. Once that
/// bound is spent on a same-grid zero-cell session, further same-grid pushes
/// (including across zero-cell `Resized` echoes or display scale changes) stay
/// suppressed until the grid changes, control changes, or the mirror reattaches.
#[allow(clippy::too_many_arguments)]
pub fn resolve_size_push(
    measured: Option<TerminalGridSize>,
    session_cols: u16,
    session_rows: u16,
    session_cell: (u16, u16),
    is_remote: bool,
    resize_owner: bool,
    desktop_control: bool,
    attach_epoch: u64,
    resize_epoch: u64,
    zero_cell_state: &mut RemoteZeroCellState,
) -> SizePushVerdict {
    let effective = measured.map(|size| {
        if is_remote {
            size.clamped_remote()
        } else {
            size
        }
    });
    let same_target = |attempt: RemoteZeroCellAttempt, target: TerminalGridSize| -> bool {
        if attempt.attach_epoch != attach_epoch
            || attempt.cols != target.cols
            || attempt.rows != target.rows
        {
            return false;
        }
        let same_grid = target.cols == session_cols && target.rows == session_rows;
        same_grid || attempt.resize_epoch == resize_epoch
    };
    let has_cell = session_cell.0 > 0 && session_cell.1 > 0;
    let last_pushed = if has_cell {
        zero_cell_state.clear();
        TerminalGridSize {
            cols: session_cols,
            rows: session_rows,
            cell_width: session_cell.0,
            cell_height: session_cell.1,
        }
    } else if !is_remote || !resize_owner || !desktop_control {
        zero_cell_state.clear();
        TerminalGridSize {
            cols: session_cols,
            rows: session_rows,
            cell_width: 0,
            cell_height: 0,
        }
    } else if let Some(attempt) = zero_cell_state.last {
        if let Some(target) = effective.filter(|target| same_target(attempt, *target)) {
            if attempt.attempts >= REMOTE_ZERO_CELL_MAX_ATTEMPTS {
                target
            } else {
                TerminalGridSize {
                    cols: session_cols,
                    rows: session_rows,
                    cell_width: 0,
                    cell_height: 0,
                }
            }
        } else {
            zero_cell_state.clear();
            TerminalGridSize {
                cols: session_cols,
                rows: session_rows,
                cell_width: 0,
                cell_height: 0,
            }
        }
    } else {
        TerminalGridSize {
            cols: session_cols,
            rows: session_rows,
            cell_width: 0,
            cell_height: 0,
        }
    };

    let verdict = size_push_verdict(effective, last_pushed, resize_owner);
    if let SizePushVerdict::Push(size) = verdict {
        if is_remote && desktop_control && !has_cell {
            zero_cell_state.last = match zero_cell_state.last {
                Some(prev) if same_target(prev, size) => Some(RemoteZeroCellAttempt {
                    attach_epoch,
                    resize_epoch,
                    cols: size.cols,
                    rows: size.rows,
                    attempts: prev.attempts.saturating_add(1),
                }),
                _ => Some(RemoteZeroCellAttempt {
                    attach_epoch,
                    resize_epoch,
                    cols: size.cols,
                    rows: size.rows,
                    attempts: 1,
                }),
            };
        }
    }
    verdict
}

/// Converts logical cell metrics and display scale into device pixels, clamped
/// to the Kitty/wire range of `1..=1024` pixels per side.
pub fn device_cell_size(cell_width: f32, line_height: f32, scale_factor: f32) -> (u16, u16) {
    super::grid::device_cell_size_dp(cell_width, line_height, scale_factor)
}

pub fn terminal_grid_size(
    width: f32,
    height: f32,
    cell_width: f32,
    line_height: f32,
    scale_factor: f32,
) -> Option<TerminalGridSize> {
    super::grid::measure_terminal_grid(width, height, cell_width, line_height, scale_factor)
}

pub fn size_push_verdict(
    current: Option<TerminalGridSize>,
    last_pushed: TerminalGridSize,
    owner: bool,
) -> SizePushVerdict {
    let Some(current) = current else {
        return SizePushVerdict::SuppressedUnplaced;
    };
    if current == last_pushed {
        return SizePushVerdict::Unchanged;
    }
    if !owner {
        return SizePushVerdict::SuppressedNonOwner;
    }
    SizePushVerdict::Push(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CURRENT: TerminalGridSize = TerminalGridSize {
        cols: 209,
        rows: 59,
        cell_width: 16,
        cell_height: 36,
    };
    const LAST: TerminalGridSize = TerminalGridSize {
        cols: 76,
        rows: 59,
        cell_width: 16,
        cell_height: 36,
    };

    #[test]
    fn owner_pushes_a_changed_size() {
        assert_eq!(
            size_push_verdict(Some(CURRENT), LAST, true),
            SizePushVerdict::Push(CURRENT)
        );
    }

    #[test]
    fn scale_only_change_pushes_new_cell_size() {
        let retina = terminal_grid_size(1200., 800., 8., 20., 2.0).unwrap();
        let standard = terminal_grid_size(1200., 800., 8., 20., 1.0).unwrap();
        assert_eq!((retina.cols, retina.rows), (standard.cols, standard.rows));
        assert_eq!((retina.cell_width, retina.cell_height), (16, 40));
        assert_eq!((standard.cell_width, standard.cell_height), (8, 20));
        assert_eq!(
            size_push_verdict(Some(standard), retina, true),
            SizePushVerdict::Push(standard)
        );
        assert_eq!(
            size_push_verdict(Some(standard), retina, false),
            SizePushVerdict::SuppressedNonOwner
        );

        // Fractional logical cell advances round per display scale, so moving
        // between 1.0x and 2.0x triggers one clean reflow alongside the cell size.
        let frac_1x = terminal_grid_size(800., 400., 8.4, 19.6, 1.0).unwrap();
        let frac_2x = terminal_grid_size(800., 400., 8.4, 19.6, 2.0).unwrap();
        assert_eq!((frac_1x.cell_width, frac_1x.cell_height), (8, 20));
        assert_eq!((frac_2x.cell_width, frac_2x.cell_height), (17, 39));
        assert_eq!((frac_1x.cols, frac_1x.rows), (100, 20));
        assert_eq!((frac_2x.cols, frac_2x.rows), (94, 20));
        assert_eq!(
            size_push_verdict(Some(frac_2x), frac_1x, true),
            SizePushVerdict::Push(frac_2x)
        );
    }

    #[test]
    fn non_owner_neither_refits_nor_pushes() {
        assert_eq!(
            size_push_verdict(Some(CURRENT), LAST, false),
            SizePushVerdict::SuppressedNonOwner
        );
    }

    #[test]
    fn unchanged_size_dedupes_before_ownership() {
        assert_eq!(
            size_push_verdict(Some(CURRENT), CURRENT, false),
            SizePushVerdict::Unchanged
        );
    }

    #[test]
    fn unplaced_and_sub_pixel_panes_have_no_grid_size() {
        assert_eq!(
            terminal_grid_size(0., 800., 8., 18., 2.0),
            None,
            "zero-width layout must not become a plausible PTY fit"
        );
        assert_eq!(
            terminal_grid_size(0.4, 800., 8., 18., 2.0),
            None,
            "sub-1-device-pixel layout must stay suppressed"
        );
        assert_eq!(
            size_push_verdict(None, LAST, true),
            SizePushVerdict::SuppressedUnplaced
        );
    }

    #[test]
    fn placed_pane_uses_its_real_body_geometry() {
        assert_eq!(
            terminal_grid_size(1200., 800., 8., 20., 2.0),
            Some(TerminalGridSize {
                cols: 150,
                rows: 40,
                cell_width: 16,
                cell_height: 40,
            })
        );
    }

    #[test]
    fn device_cell_size_clamps_to_protocol_bounds() {
        assert_eq!(device_cell_size(0.1, 0.2, 1.0), (1, 1));
        assert_eq!(device_cell_size(800.0, 900.0, 2.0), (1024, 1024));
        assert_eq!(device_cell_size(8.4, 18.0, 2.0), (17, 36));
        assert_eq!(device_cell_size(8.0, 18.0, 0.0), (8, 18));
    }

    #[test]
    fn remote_resize_clamps_both_bounds_recovers_from_failure_and_bounds_legacy_hosts() {
        fn run_sim(
            cols: u16,
            rows: u16,
            legacy: bool,
            drop_first: bool,
            prepaints: usize,
        ) -> (usize, (u16, u16), (u16, u16)) {
            let mut host_grid = (
                cols.clamp(REMOTE_MIN_COLS, REMOTE_MAX_COLS),
                rows.clamp(REMOTE_MIN_ROWS, REMOTE_MAX_ROWS),
            );
            let mut host_cell = (0u16, 0u16);
            let mut state = RemoteZeroCellState::default();
            let mut sends = 0usize;
            let measured = Some(TerminalGridSize {
                cols,
                rows,
                cell_width: 9,
                cell_height: 18,
            });
            for _ in 0..prepaints {
                if let SizePushVerdict::Push(size) = resolve_size_push(
                    measured,
                    host_grid.0,
                    host_grid.1,
                    host_cell,
                    true,
                    true,
                    true,
                    1,
                    1,
                    &mut state,
                ) {
                    sends += 1;
                    assert!(
                        (REMOTE_MIN_COLS..=REMOTE_MAX_COLS).contains(&size.cols)
                            && (REMOTE_MIN_ROWS..=REMOTE_MAX_ROWS).contains(&size.rows),
                        "remote push must use clamped wire grid: {size:?}"
                    );
                    if drop_first && sends == 1 {
                        continue;
                    }
                    host_grid = (
                        size.cols.clamp(REMOTE_MIN_COLS, REMOTE_MAX_COLS),
                        size.rows.clamp(REMOTE_MIN_ROWS, REMOTE_MAX_ROWS),
                    );
                    if !legacy {
                        host_cell = (size.cell_width, size.cell_height);
                    }
                }
            }
            (sends, host_grid, host_cell)
        }

        assert_eq!(run_sim(10, 6, false, false, 5), (1, (20, 8), (9, 18)));
        assert_eq!(run_sim(520, 260, false, false, 5), (1, (512, 256), (9, 18)));

        assert_eq!(run_sim(80, 24, false, true, 5), (2, (80, 24), (9, 18)));
        assert_eq!(run_sim(10, 6, false, true, 5), (2, (20, 8), (9, 18)));
        assert_eq!(run_sim(520, 260, false, true, 5), (2, (512, 256), (9, 18)));

        let cap = usize::from(REMOTE_ZERO_CELL_MAX_ATTEMPTS);
        assert_eq!(run_sim(80, 24, true, false, 10), (cap, (80, 24), (0, 0)));
        assert_eq!(run_sim(10, 6, true, false, 10), (cap, (20, 8), (0, 0)));
        assert_eq!(
            run_sim(520, 260, true, false, 10),
            (cap, (512, 256), (0, 0))
        );

        // Current peer reports an unsolicited/controller-only zero-cell Resized (epoch 2)
        // before this view has sent anything: view must allow a bounded push and settle
        // once the current peer accepts it.
        let mut current_after_zero = RemoteZeroCellState::default();
        let grid_80 = TerminalGridSize {
            cols: 80,
            rows: 24,
            cell_width: 16,
            cell_height: 36,
        };
        assert_eq!(
            resolve_size_push(
                Some(grid_80),
                80,
                24,
                (0, 0),
                true,
                true,
                true,
                1,
                2,
                &mut current_after_zero,
            ),
            SizePushVerdict::Push(grid_80),
            "unsolicited zero-cell Resized must not block the view's first measured push"
        );
        for _ in 0..5 {
            assert_eq!(
                resolve_size_push(
                    Some(grid_80),
                    80,
                    24,
                    (16, 36),
                    true,
                    true,
                    true,
                    1,
                    3,
                    &mut current_after_zero,
                ),
                SizePushVerdict::Unchanged,
                "once the current peer accepts the push, further prepaints must stay unchanged"
            );
        }

        // Older peer echoes zero-cell Resized on every push (bumping resize_epoch each time):
        // total pushes stay bounded at REMOTE_ZERO_CELL_MAX_ATTEMPTS, including across scale changes.
        let mut older_after_zero = RemoteZeroCellState::default();
        let mut older_epoch = 2u64;
        let mut older_sends = 0usize;
        for _ in 0..10 {
            if let SizePushVerdict::Push(pushed) = resolve_size_push(
                Some(grid_80),
                80,
                24,
                (0, 0),
                true,
                true,
                true,
                1,
                older_epoch,
                &mut older_after_zero,
            ) {
                assert_eq!(pushed, grid_80);
                older_sends += 1;
                older_epoch += 1;
            }
        }
        assert_eq!(
            older_sends, cap,
            "older peer echoing zero-cell Resized must stay bounded at REMOTE_ZERO_CELL_MAX_ATTEMPTS"
        );
        let grid_80_rescaled = TerminalGridSize {
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 18,
        };
        for _ in 0..5 {
            assert_eq!(
                resolve_size_push(
                    Some(grid_80_rescaled),
                    80,
                    24,
                    (0, 0),
                    true,
                    true,
                    true,
                    1,
                    older_epoch,
                    &mut older_after_zero,
                ),
                SizePushVerdict::Unchanged,
                "scale-only change on a zero-cell older peer must not restart same-grid pushes"
            );
        }
        // Reattaching (attach_epoch bumps) allows a fresh bounded push.
        assert_eq!(
            resolve_size_push(
                Some(grid_80_rescaled),
                80,
                24,
                (0, 0),
                true,
                true,
                true,
                2,
                older_epoch,
                &mut older_after_zero,
            ),
            SizePushVerdict::Push(grid_80_rescaled)
        );

        let mut ack_state = RemoteZeroCellState::default();
        let grid_101 = TerminalGridSize {
            cols: 101,
            rows: 30,
            cell_width: 16,
            cell_height: 36,
        };
        assert_eq!(
            resolve_size_push(
                Some(grid_101),
                80,
                24,
                (0, 0),
                true,
                true,
                true,
                1,
                1,
                &mut ack_state,
            ),
            SizePushVerdict::Push(grid_101)
        );
        // Peer echoes (101, 30, 0, 0) at epoch 2: at most one remaining bounded retry, then unchanged.
        let mut remaining_101_pushes = 0usize;
        for cell in [(16, 36), (8, 18)] {
            let scaled = TerminalGridSize {
                cols: 101,
                rows: 30,
                cell_width: cell.0,
                cell_height: cell.1,
            };
            for _ in 0..5 {
                if matches!(
                    resolve_size_push(
                        Some(scaled),
                        101,
                        30,
                        (0, 0),
                        true,
                        true,
                        true,
                        1,
                        2,
                        &mut ack_state,
                    ),
                    SizePushVerdict::Push(_)
                ) {
                    remaining_101_pushes += 1;
                }
            }
        }
        assert_eq!(
            remaining_101_pushes,
            cap - 1,
            "grid resize followed by zero-cell echo must stay within REMOTE_ZERO_CELL_MAX_ATTEMPTS total"
        );
        let grid_110 = TerminalGridSize {
            cols: 110,
            rows: 30,
            cell_width: 16,
            cell_height: 36,
        };
        let legacy_grid_pushes: usize = (0..10)
            .filter(|_| {
                matches!(
                    resolve_size_push(
                        Some(grid_110),
                        101,
                        30,
                        (0, 0),
                        true,
                        true,
                        true,
                        1,
                        2,
                        &mut ack_state,
                    ),
                    SizePushVerdict::Push(pushed) if pushed == grid_110
                )
            })
            .count();
        assert_eq!(
            legacy_grid_pushes, cap,
            "delayed grid ack on zero-cell peer must cap identical pushes"
        );
        let grid_110_rescaled = TerminalGridSize {
            cols: 110,
            rows: 30,
            cell_width: 8,
            cell_height: 18,
        };
        for _ in 0..5 {
            assert_eq!(
                resolve_size_push(
                    Some(grid_110_rescaled),
                    101,
                    30,
                    (0, 0),
                    true,
                    true,
                    true,
                    1,
                    2,
                    &mut ack_state,
                ),
                SizePushVerdict::Unchanged,
                "scale-only change must not restart pending grid work on a zero-cell peer"
            );
        }
        for _ in 0..10 {
            assert_eq!(
                resolve_size_push(
                    Some(grid_110_rescaled),
                    110,
                    30,
                    (0, 0),
                    true,
                    true,
                    true,
                    1,
                    3,
                    &mut ack_state,
                ),
                SizePushVerdict::Unchanged
            );
        }

        let mut delayed_state = RemoteZeroCellState::default();
        let narrow = TerminalGridSize {
            cols: 20,
            rows: 8,
            cell_width: 9,
            cell_height: 18,
        };
        let pushes: usize = (0..10)
            .filter(|_| {
                matches!(
                    resolve_size_push(
                        Some(narrow),
                        80,
                        24,
                        (0, 0),
                        true,
                        true,
                        true,
                        1,
                        1,
                        &mut delayed_state,
                    ),
                    SizePushVerdict::Push(_)
                )
            })
            .count();
        assert_eq!(
            pushes, cap,
            "delayed zero-cell peer at a different grid must cap identical pushes"
        );
        let wider = TerminalGridSize {
            cols: 40,
            rows: 12,
            cell_width: 9,
            cell_height: 18,
        };
        assert_eq!(
            resolve_size_push(
                Some(wider),
                80,
                24,
                (0, 0),
                true,
                true,
                true,
                1,
                1,
                &mut delayed_state,
            ),
            SizePushVerdict::Push(wider)
        );
        assert_eq!(
            resolve_size_push(
                Some(wider),
                80,
                24,
                (0, 0),
                true,
                true,
                true,
                1,
                2,
                &mut delayed_state,
            ),
            SizePushVerdict::Push(wider)
        );
        for _ in 0..5 {
            assert_eq!(
                resolve_size_push(
                    Some(wider),
                    40,
                    12,
                    (9, 18),
                    true,
                    true,
                    true,
                    1,
                    2,
                    &mut delayed_state,
                ),
                SizePushVerdict::Unchanged
            );
        }

        let mut local_state = RemoteZeroCellState::default();
        let small = TerminalGridSize {
            cols: 10,
            rows: 6,
            cell_width: 9,
            cell_height: 18,
        };
        for _ in 0..4 {
            assert_eq!(
                resolve_size_push(
                    Some(small),
                    10,
                    6,
                    (0, 0),
                    false,
                    true,
                    true,
                    1,
                    1,
                    &mut local_state,
                ),
                SizePushVerdict::Push(small)
            );
        }
    }
}
