# Left sidebar scrollbar on macOS

Jason requested this inline live check on 2026-12-29. The selected [WS-SCROLL-02](../regression/workspace.md#sidebar-windows-and-platform-chrome) checks cover the two sidebar implementations, Projects and Roles, with a long list in both themes. The drag check uses Projects. The run took place from 10:40 to 10:49 UTC+8 on macOS 26.6.2 (25G83), arm64, at 100% app zoom in a 1440 × 900 point window on a 2× display.

## Candidate and isolation

The uncommitted candidate on `fix/sidebar-scrollbar` used base `4e4839f3fd18790d356a1f607e1c5276ea4c06a3`. The SHA-256 of `git diff --binary` before this record was `6cbf5ec56473177495b61fe6aefbdd10982702bffe7c6e584dcda6688adbd97e`. The diff matched again after the check. Review subsequently assigned the new behavior its own regression case ID. Only the regression table and this record changed.

The private home was `/private/tmp/rsb.Jx59Y3`. It contains `candidate.diff`, the `Runner Sidebar QA.app` wrapper and the `evidence/` directory referenced below. Runner 0.23.0 (dev), the CLI and the daemon came from this worktree's `make run` build with `NO_COLOR` unset. The app and CLI copies matched byte for byte. The installed test CLI and daemon matched the CLI build. See `build-hashes.txt`, `sidecars.txt` and `wrapper-status.json`.

| Artifact | SHA-256 |
| --- | --- |
| Runner | `d343931bb7260e00b36808e3ce0c8c78e21d2a8a9307b5086c9bbe2c55af6ff4` |
| CLI and runnerd | `6e0f9f4f78ebf80239665adc4d472a67515cb5a91aa38368799bf3baee0bb301` |

The test CLI reported `~/Library/Application Support/com.wycstudios.runner-dev/runnerd.sock` inside the private home. It created 40 projects and 25 roles, listed in `projects.txt` and `roles.txt`. No agent sessions or missions ran. The test used no account credentials or existing Runner data.

## Live results

Native computer use supplied wheel input and changed sidebar views and themes. The initial background capture stayed on the previous frame, so the checks below used the foreground window. The Mac Drag script verified its aim with a dry run, a highlighted row and a sidebar resize from 245 to 277 points and back. It supplied real cursor movement and dragging. The numbered screenshot sequences include capture times in `times.txt`.

| Case | Result | Evidence |
| --- | --- | --- |
| Projects, dark | Passed | Hover highlighted project 30 without a scrollbar. Scrolling revealed the bar. It hid with project 17 still highlighted. See `hover2.png`, `projects-dark/070.jpg` and `after-up.png`. |
| Projects, dark, track and drag | Passed | Hover over the hidden track left it hidden. Scrolling there revealed the wider bar, which stayed visible past the timeout. Dragging down and away from the track moved the list, kept the bar visible through a 1.37 s hold, then hid it on release. See `edge-before.png`, `strip-hover.png`, `drag-held.png`, `drag-released.png` and `drag.json`. |
| Roles, dark | Passed | The scrollbar stayed hidden on row hover, appeared on scroll, then hid with role 17 still highlighted. See `roles-dark/025.jpg`, `033.jpg` and `040.jpg`. |
| Roles and Projects, light | Passed | The bar appeared on scroll and disappeared with the pointer over a row in each list. See `light/044.jpg`, `048.jpg`, `057.jpg` for Roles and `light/081.jpg`, `087.jpg`, `098.jpg` for Projects. |

The test app quit, its private daemon stopped, and the wrapper was unregistered. Both processes exited before the QA lock was released.

## Automated checks

The revised Roles test reproduced the hover failure before the fix. After the fix, `cargo test --locked --profile ci -p runner-app` passed 2,502 tests with four ignored. Both changed tests passed 20 nextest stress iterations each. The Roles test checks visibility at 899 ms and disappearance at 900 ms at 100% and 130% zoom. Both Clippy passes, formatting and guide parity passed. See `app-tests.log`, `scrollbar-stress.log`, `workspace-clippy.log` and `updater-clippy.log`.
