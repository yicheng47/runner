# Release performance baselines

This file tracks comparable live app-plus-daemon baselines across Runner releases using the procedure in [performance-benchmarks.md](performance-benchmarks.md) (`make perf` on macOS and the manual Windows procedure). Compare each new release against the previous comparable baseline on the same quiet host and build profile; raw run logs, commands, host metadata, and repeatability diffs stay in [runs/](runs/).

Historical Cargo microbenchmark numbers from earlier investigations are not universal thresholds; re-run them on the same host and profile when making a before-and-after change.

## macOS baselines

| Release / candidate | Commit | Profile / artifact | Host & OS | Status | Run record |
| --- | --- | --- | --- | --- | --- |
| `v0.13.3` (pre–Liquid Glass reference) | `14e96704` | Release DMG (`Runner-0.13.3-arm64.dmg`) | Pending initial QA run | Pending | Pending (`docs/tests/runs/831-performance-benchmarks-mac.md`) |
| `#831` baseline candidate (`v0.22.1`) | Pending final QA SHA | Release (`make perf`) | Pending initial QA run | Pending | Pending (`docs/tests/runs/831-performance-benchmarks-mac.md`) |

## Windows baselines

| Release / candidate | Commit | Profile / artifact | Host & OS | Status | Run record |
| --- | --- | --- | --- | --- | --- |
| `#831` baseline candidate (`v0.22.1`) | Pending | Manual Windows procedure | Not yet run on Windows host | Unrun gap | Pending Windows host run |
