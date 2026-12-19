# Release performance baselines

This file tracks comparable live app-plus-daemon baselines across Runner releases using the procedure in [performance-benchmarks.md](performance-benchmarks.md) (`make perf` on macOS and the manual Windows procedure). Compare each new release against the previous comparable baseline on the same quiet host and build profile; raw run logs, commands, host metadata, and repeatability diffs stay in [runs/](runs/).

Historical Cargo microbenchmark numbers from earlier investigations are not universal thresholds; re-run them on the same host and profile when making a before-and-after change.

## macOS baselines

| Release / candidate | Commit | Profile / artifact | Host & OS | Status | Run record |
| --- | --- | --- | --- | --- | --- |
| `v0.13.3` (pre–Liquid Glass reference) | `14e96704` | Release DMG (`Runner-0.13.3-arm64.dmg`) | M3 Ultra, macOS 26.6.2 (25G83) | Blocked. The isolated window passed startup foreground verification on the reviewed retry but did not report the Idle shell as visible. | [macOS QA record](runs/831-performance-benchmarks-mac.md#v0133-retry) |
| `#831` baseline candidate (`v0.22.1`) | `5cfb7b79` | Release (`make perf`) | M3 Ultra, macOS 26.6.2 (25G83) | Measured twice. All 20 comparable metrics met repeatability limits. 20 metrics were excluded where a capture or percentile was unavailable. | [macOS QA record](runs/831-performance-benchmarks-mac.md#reviewed-retry-on-5cfb7b79) |

## Windows baselines

| Release / candidate | Commit | Profile / artifact | Host & OS | Status | Run record |
| --- | --- | --- | --- | --- | --- |
| `#831` baseline candidate (`v0.22.1`) | `5cfb7b79` | Manual Windows procedure | Windows host unavailable in this run | Unrun | [macOS QA record](runs/831-performance-benchmarks-mac.md#windows) |
