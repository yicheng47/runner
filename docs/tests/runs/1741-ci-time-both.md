# 1741 — CI Time and macOS Queue Pressure Validation

Tracking issue [#1741](https://github.com/yicheng47/runner/issues/1741), PR [#1750](https://github.com/yicheng47/runner/pull/1750), spec [docs/features/1741-ci-time.md](../../features/1741-ci-time.md).

- **Date:** 2026-12-17
- **Matched base:** `0937bd6bb9549543fdb526f13dcbdedae20f691e` (`origin/main`)
- **Single-job Windows trial commit:** `acb11194` (run [49994144053](https://github.com/yicheng47/runner/actions/runs/49994144053), attempts 1–3)
- **Final settled layout commit:** `eace0c1f` (run [50009067651](https://github.com/yicheng47/runner/actions/runs/50009067651), attempts 1–3)
- **Scope & verdict:** CI/build-only change; no app UI, guide page, or live app QA required per spec and `AGENTS.md`. All local validation gates and hosted CI runs passed.

## Sharding vs. Consolidation Recommendations

Each platform was evaluated by separating queue wait, cache and artifact transfer, compilation, Ghostty build-script duration, and test execution, comparing both elapsed time to required gate and total runner minutes.

- **macOS — Consolidate to 1 test job alongside `checks` (2 `macos-15` jobs instead of 3).** Caching the prebuilt `libghostty-vt` static archive cuts `ghostty-vt-sys` build-script time from `261.6s–276.2s` to `3.18s–5.76s` per job and skips Zig installation and dependency fetch. Consolidating two test shards into one complete workspace test job cuts concurrent `macos-15` runner slots from 3 to 2 (-33%) and cuts total macOS machine time across all five warm runs (`28m 07s–43m 02s`, median `35m 29s`) compared with the matched base (`49m 36s`, saving `13%–43%`) and earlier December 17 baselines (`55m 07s–55m 55s`). Wall time from first macOS start through the gate ranged from `20m 18s` to `32m 19s` (median `26m 39s`) versus `25m 38s` on the matched base; on `50009067651/2` (`32m 19s` gate) and `50009067651/3` (`26m 39s` gate), `cargo-timings` showed slower overlapping workspace compiles (`runner-app` test compile `884.8s` and `679.7s` vs `329.4s–410.7s` on base) even though Ghostty took only `5.76s` and `3.18s`, making `macos-15` host variability a plausible factor in the wall-time spread. Keep consolidated macOS to reduce queue contention and macOS runner consumption.
- **Windows — Keep 3 hash-partitioned test shards alongside `checks` (4 Windows jobs) and drop the redundant shard-1 `ghostty-vt-sys` step.** Preserved single-job trial runs on `acb11194` showed `17m 19s–25m 22s` of test execution on one 4-thread VM (`27m 25s–33m 17s` from first Windows start to gate vs `20m 39s` base, a `+6m 46s` to `+12m 38s` gate regression even when warm), as consolidating reduced cross-shard test parallelism and exposed the full suite to single-VM throughput variability. Retaining 3 hash-partitioned shards while caching the prebuilt `libghostty-vt` archive and removing the separate shard-1 `ghostty-vt-sys` invocation improved both metrics on every warm run: Windows gate dropped to `15m 51s–16m 54s` (`-3m 45s` to `-4m 48s`, `-18%` to `-23%` vs `20m 39s` base) and total Windows machine time dropped to `46m 30s–51m 47s` (`-10m 01s` to `-15m 18s`, `-16%` to `-25%` vs `61m 48s` base).
- **Linux — Keep both full architectures (`x86_64` and `aarch64`) unsharded.** Caching the prebuilt `libghostty-vt` archive cut the `Build and test ghostty-vt-sys` step from `2m 29s` (`x86_64`) and `4m 22s` (`aarch64`) to `3–7s` (build-script `0.24s–0.41s`), bringing total Linux machine time from `29m 15s` down to `20m 13s–27m 13s` and the slowest Linux job from `17m 06s` down to `10m 36s–14m 28s` across warm runs.
- **Docs-only skip — Keep the `Detect changes` Linux classifier job.** It adds `7–12s` of runtime (`2–18s` queue) on full CI runs and skips all 8 Rust jobs only on verified docs-only diffs while running `script/check-guide-translations.py` and reporting both required summary checks (`Rust / macOS` and `Rust / Windows`).

## Comparable Hosted CI Runs

All timestamps below come from GitHub Actions run/job metadata and job logs. `Start→Gate` measures from the first platform worker job start to the platform's required summary check completion (excluding platform queue wait and `Detect changes`); `Created→Gate` measures from the run's first created job to summary completion (including `Detect changes` and queue wait); `Machine` sums worker job durations for that platform.

| Run | Commit & Layout | Ghostty Cache State | macOS Start→Gate | macOS Created→Gate | macOS Machine (Queue) | Win Start→Gate | Win Created→Gate | Win Machine (Queue) | Linux Start→Gate / Machine |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [49959058480](https://github.com/yicheng47/runner/actions/runs/49959058480) | Dec 17 PR #1733 (`e6d498b3`, `3 mac / 4 win / 2 lin`) | No archive cache | 22m 44s | 22m 46s | 55m 07s (2–10s) | 21m 23s | 21m 25s | 62m 12s (2–3s) | 17m 15s / 29m 23s |
| [49963515542](https://github.com/yicheng47/runner/actions/runs/49963515542) | Dec 17 `main` (`3 mac / 4 win / 2 lin`) | No archive cache | 23m 24s | 23m 26s | 55m 55s (2–3s) | 20m 17s | 20m 19s | 64m 47s (2s) | 19m 12s / 34m 33s |
| [49986238419](https://github.com/yicheng47/runner/actions/runs/49986238419) | **Matched base `0937bd6b`** (`3 mac / 4 win / 2 lin`) | No archive cache | 25m 38s | 33m 25s | 49m 36s (7m 47s–11m 04s) | 20m 39s | 20m 41s | 61m 48s (2–3s) | 17m 08s / 29m 15s |
| [49994144053/1](https://github.com/yicheng47/runner/actions/runs/49994144053/attempts/1) | Single-job trial `acb11194` (`2 mac / 2 win / 2 lin`) | Cold all 4 targets | 29m 27s | 29m 41s | 43m 30s (3s) | 27m 25s | 27m 38s | 35m 20s (2s) | 17m 01s / 30m 40s |
| [49994144053/2](https://github.com/yicheng47/runner/actions/runs/49994144053/attempts/2) | Single-job trial `acb11194` (`2 mac / 2 win / 2 lin`) | Warm all 4 targets | 20m 18s | 20m 31s | 28m 07s (2–3s) | 33m 17s | 33m 30s | 36m 33s (2s) | 13m 10s / 23m 15s |
| [49994144053/3](https://github.com/yicheng47/runner/actions/runs/49994144053/attempts/3) | Single-job trial `acb11194` (`2 mac / 2 win / 2 lin`) | Mac/Lin warm; Win cold (VS IDE roll) | 23m 18s | 23m 33s | 33m 18s (5–6s) | 27m 27s | 27m 39s | 34m 20s (2s) | 10m 36s / 20m 13s |
| [50009067651/1](https://github.com/yicheng47/runner/actions/runs/50009067651/attempts/1) | **Final layout `eace0c1f`** (`2 mac / 4 win / 2 lin`) | Mac/Lin warm; Win cold (new key) | 29m 13s | 29m 46s | 35m 29s (3s) | 21m 31s | 22m 03s | 61m 03s (2s) | 13m 04s / 24m 45s |
| [50009067651/2](https://github.com/yicheng47/runner/actions/runs/50009067651/attempts/2) | **Final layout `eace0c1f`** (`2 mac / 4 win / 2 lin`) | **Warm #1 (all 4 targets hit)** | 32m 19s | 42m 38s | 43m 02s (10m 04s) | **15m 51s** | **16m 08s** | **46m 30s** (2–3s) | 14m 28s / 27m 13s |
| [50009067651/3](https://github.com/yicheng47/runner/actions/runs/50009067651/attempts/3) | **Final layout `eace0c1f`** (`2 mac / 4 win / 2 lin`) | **Warm #2 (all 4 targets hit)** | 26m 39s | 27m 07s | 36m 55s (19s) | **16m 54s** | **17m 06s** | **51m 47s** (3s) | 12m 27s / 24m 19s |

## Per-Job Time Breakdown (Queue, Transfer, Compile, Ghostty, Test)

`Transfer` sums `Cache Rust build`, `Restore prebuilt libghostty-vt`, `Cache libghostty-vt Zig deps`, `Save prebuilt libghostty-vt`, `Upload build timings`, and `Post Cache Rust build`. `Ghostty` is `ghostty-vt-sys build-script (run)` from each job's `cargo-timings` HTML artifact (or the separate `Build and test ghostty-vt-sys` step when compiled before `Test`).

### Matched Base (`49986238419`, `0937bd6b`, No Ghostty Archive Cache)

| Job | Runner Image | Queue | Total Run | Transfer | Cargo Compile | Ghostty Build-Script | Test Exec |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `Rust / macOS (checks)` | `macos-15-arm64` `20261207.0585.1` | 7m 47s | 8m 20s | 18s | 5m 42s + 1m 18s | compiled in Clippy | — |
| `Rust / macOS (1/2)` | `macos-15-arm64` `20261207.0585.1` | 11m 04s | 22m 16s | 27s | 14m 40s + 10.8s | 261.56s | 5m 42s (`2,814`) + 0.1s (`16`) |
| `Rust / macOS (2/2)` | `macos-15-arm64` `20261207.0585.1` | 8m 48s | 19m 00s | 25s | 12m 42s | 276.23s | 4m 42s (`2,806`) |
| `Rust / Windows (checks)` | `windows-2025-vs2026` `20261207.335.1` | 3s | 8m 29s | 20s | 6m 35s | compiled in Clippy | — |
| `Rust / Windows (1/3)` | `windows-2025-vs2026` `20261207.335.1` | 3s | 16m 21s | 30s | 3m 29s + 4m 44s | in 3m 29s pre-step (`1.19s` in Test) | 0.1s (`16`) + 6m 03s (`1,827`) |
| `Rust / Windows (2/3)` | `windows-2025-vs2026` `20261207.335.1` | 2s | 20m 34s | 24s | 10m 00s | 277.23s | 8m 43s (`1,793`) |
| `Rust / Windows (3/3)` | `windows-2025-vs2026` `20261207.335.1` | 3s | 16m 24s | 26s | 7m 46s | 213.27s | 5m 37s (`1,776`) |
| `Rust / Linux (x86_64)` | `ubuntu` `20261129.29.1` | 2s | 12m 09s | 38s | 2m 26s + 43.7s + 2m 04s | in 2m 26s pre-step (`0.45s` in Test) | 0.04s (`16`) + 5m 04s (`5,648`) |
| `Rust / Linux (aarch64)` | `ubuntu-arm64` `20261213.212.1` | 4s | 17m 06s | 36s | 4m 19s + 1m 03s + 3m 47s | in 4m 19s pre-step (`0.38s` in Test) | 0.06s (`16`) + 5m 57s (`5,648`) |

### Final Layout — Warm Run #1 (`50009067651/2`, `eace0c1f`, 100% Archive Hits)

| Job | Runner Image | Queue | Total Run | Transfer | Cargo Compile | Ghostty Build-Script | Test Exec |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `Detect changes` | `ubuntu-latest` | 3s | 12s | 0s | — | — | — |
| `Rust / macOS (checks)` | `macos-15-arm64` `20261207.0585.1` | 10m 04s | 10m 48s | 33s | 6m 33s + 2m 32s | `usable=true` (Zig skipped) | — |
| `Rust / macOS (test)` | `macos-15-arm64` `20261207.0585.1` | 10m 04s | 32m 14s | 34s | 17m 59s | **5.76s** (`usable=true`) | 12m 34s (`5,620`) |
| `Rust / Windows (checks)` | `windows-2025-vs2026` `20261207.335.1` | 2s | 3m 18s | 20s | 1m 40s | `usable=true` (Zig skipped) | — |
| `Rust / Windows (1/3)` | `windows-2025-vs2026` `20261213.340.1` | 3s | 14m 44s | 29s | 4m 58s | **7.01s** (`status=hit`) | 7m 39s (`1,827`) |
| `Rust / Windows (2/3)` | `windows-2025-vs2026` `20261213.340.1` | 3s | 12m 44s | 25s | 4m 20s | **8.45s** (`usable=true`) | 6m 34s (`1,793`) |
| `Rust / Windows (3/3)` | `windows-2025-vs2026` `20261207.335.1` | 2s | 15m 44s | 28s | 5m 43s | **7.39s** (`usable=true`) | 8m 13s (`1,776`) |
| `Rust / Linux (x86_64)` | `ubuntu` `20261129.29.1` | 2s | 14m 28s | 47s | 3.3s + 1m 16s + 3m 33s | **0.37s** (`usable=true`) | 0.07s (`16`) + 7m 21s (`5,648`) |
| `Rust / Linux (aarch64)` | `ubuntu-arm64` `20261207.207.1` | 5s | 12m 45s | 37s | 3.5s + 1m 09s + 3m 24s | **0.33s** (`usable=true`) | 0.06s (`16`) + 6m 15s (`5,648`) |

### Final Layout — Warm Run #2 (`50009067651/3`, `eace0c1f`, 100% Archive Hits)

| Job | Runner Image | Queue | Total Run | Transfer | Cargo Compile | Ghostty Build-Script | Test Exec |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `Detect changes` | `ubuntu-latest` | 2s | 7s | 0s | — | — | — |
| `Rust / macOS (checks)` | `macos-15-arm64` `20261207.0585.1` | 19s | 10m 23s | 33s | 6m 41s + 1m 59s | `usable=true` (Zig skipped) | — |
| `Rust / macOS (test)` | `macos-15-arm64` `20261207.0585.1` | 19s | 26m 32s | 24s | 13m 41s | **3.18s** (`usable=true`) | 11m 27s (`5,620`) |
| `Rust / Windows (checks)` | `windows-2025-vs2026` `20261213.340.1` | 3s | 3m 41s | 22s | 2m 00s | `usable=true` (Zig skipped) | — |
| `Rust / Windows (1/3)` | `windows-2025-vs2026` `20261213.340.1` | 3s | 15m 29s | 29s | 5m 22s | **7.28s** (`status=hit`) | 7m 58s (`1,827`) |
| `Rust / Windows (2/3)` | `windows-2025-vs2026` `20261213.340.1` | 3s | 16m 50s | 28s | 6m 15s | **6.71s** (`usable=true`) | 8m 40s (`1,793`) |
| `Rust / Windows (3/3)` | `windows-2025-vs2026` `20261213.340.1` | 3s | 15m 47s | 27s | 5m 52s | **6.68s** (`usable=true`) | 7m 57s (`1,776`) |
| `Rust / Linux (x86_64)` | `ubuntu` `20261129.29.1` | 2s | 12m 27s | 41s | 2.6s + 1m 02s + 2m 52s | **0.41s** (`usable=true`) | 0.06s (`16`) + 6m 27s (`5,648`) |
| `Rust / Linux (aarch64)` | `ubuntu-arm64` `20261207.207.1` | 5s | 11m 52s | 33s | 3.2s + 59.7s + 3m 13s | **0.31s** (`usable=true`) | 0.06s (`16`) + 5m 57s (`5,648`) |

### Observed Comparisons: Caching, Sharding, and Runner Load

- **Observed caching comparison (holding shard count constant):** On the 3-shard Windows layout, comparing cold Windows (`50009067651/1`: gate `21m 31s`, machine `61m 03s`, `checks` `5m 51s`, shard builds `7m 40s–10m 10s`) and the matched base (`49986238419`: gate `20m 39s`, machine `61m 48s`, `checks` `8m 29s`, shard builds `7m 46s–10m 00s` with shard 1 split as `3m 29s + 4m 44s = 8m 13s` because Cargo reused outputs from the separate `ghostty-vt-sys` pre-step, so dropping the duplicate invocation does not independently save `3m 29s`) against warm Windows (`50009067651/2,3`: gate `15m 51s–16m 54s`, machine `46m 30s–51m 47s`, `checks` `3m 18s–3m 41s`, shard builds `4m 20s–6m 15s`) shows an observed reduction of `3m 45s–4m 48s` on elapsed gate and `10m 01s–15m 18s` on Windows machine minutes. On unsharded Linux, caching drops `Build and test ghostty-vt-sys` from `2m 29s` (`x86_64`) / `4m 22s` (`aarch64`) to `3–7s`.
- **Observed sharding comparison (warm Ghostty cache):** On Windows, comparing the warm single-job run (`49994144053/2`: gate `33m 17s`, machine `36m 33s`, test exec `25m 22s`) against the two warm 3-shard runs (`50009067651/2,3`: gate `15m 51s` / `16m 54s`, machine `46m 30s` / `51m 47s`, per-shard test exec `6m 34s–8m 40s`) shows a `16m 23s–17m 26s` gate difference at a cost of `9m 57s–15m 14s` additional Windows machine time (the two cold single-job runs `49994144053/1,3` had `27m 25s–27m 27s` gates and `17m 19s–17m 55s` test execution). On macOS, consolidating 2 test shards to 1 test job removes one full workspace build and one concurrent `macos-15` allocation (`3 -> 2`) while running all 5,620 tests on one host (`8m 49s–12m 34s` vs `5m 42s` on the slower base shard), partially offset by the observed Ghostty build-script drop (`261.6s–276.2s` to `3.18s–5.76s`).
- **Observed compile spread & queue variability:** `cargo-timings` shows overlapping `runner-app` (`lib` test) and `runner-daemon` (`lib` test) compile durations on `macos-15` ranged from `329.4s–410.7s` and `369.3s–477.5s` on `49986238419` to `590.2s` / `612.6s` (`49994144053/3`), `679.7s` / `664.5s` (`50009067651/3`), and `884.8s` / `870.3s` (`50009067651/2`, paired with a `10m 04s` macOS queue spike). While `cargo-timings` alone does not prove host throttling, runner variability is a plausible contributor to the macOS wall-time range. Queue wait on macOS ranged from `2–19s` on low-traffic runs to `7m 47s–11m 04s` on the matched base and `10m 04s` on `50009067651/2`. Transfer steps stayed small (`18–54s` total per job, with Ghostty archive restore taking `0–3s` and save taking `1–3s`).

## Windows Single-Job Diagnosis & Rolling Image Fix

PR [#1525](https://github.com/yicheng47/runner/pull/1525) had already eliminated Windows Defender overhead (disabled on the image) and `C:` OS disk contention (`TMP`/`TEMP` redirected to `runner.temp`). Profiling `49994144053` attempts 1–3 against `49986238419` showed why single-job Windows regressed wall time:

- **Dominant crate and fixtures:** On `49994144053/2`, `runner-app` accounted for `80.2%` of summed overlapping test-case durations (`4,867.5s` of `6,073.0s`), with 236 `surfaces::changes` (40 cases, `725s–1,097s`) and `surfaces::files` (196 cases, `730s–988s`) tests representing `34.3%` (`34.5%` on the matched base). Seven cases exceeded 60s on Windows during `49994144053/2` (six in Changes, one in Files); notable examples include `crates/runner-app/src/surfaces/changes/tests.rs:976` (`99.75s` on Windows vs `10.2s` macOS and `5.7s` Linux, exercising two real git/worktree and watcher cycles), `crates/runner-app/src/surfaces/changes/tests.rs:2760` (`94.01s`, 28 context switches plus watcher eviction), and `crates/runner-app/src/surfaces/files/tests.rs:2385` (`61.59s`, 10 MiB syntax highlighting). Optimizing those fixtures is tracked separately outside #1741.
- **Reduced concurrency and VM variability:** Dividing summed case durations by nextest wall time yields ~4 concurrent tests per 4-thread VM. Moving from 3 shards (three 4-thread VMs) to 1 VM (4 threads) reduced available parallel test concurrency across shards and left the entire suite exposed to single-VM throughput variance (`4,322` of `5,396` tests ran >25% slower on `49994144053/2` than on `49994144053/1` in integer-millisecond comparison, including `4,140` outside Changes/Files, making host variability a plausible factor alongside reduced parallelism).
- **Rolling `windows-2025-vs2026` image fix:** On `49994144053/3`, Windows missed the archive cache because the runner pool rotated between image `20261207.335.1` (VS IDE `18.12.12412.261`) and `20261213.340.1` (VS IDE `18.13.12503.80`) even though both images had identical MSVC toolsets (`14.29.30133,14.44.35207,14.52.37025`) and Windows SDK (`10.0.26100.0`). Commit `eace0c1f` removed `vs_install_version` from `script/ghostty-vt-cache-key.py` while keeping `msvc_versions`, `windows_sdks`, `image_os`, and `windows_libc_sha256`. On `50009067651/2`, jobs on `20261213.340.1` (`1/3`, `2/3`) and `20261207.335.1` (`3/3`, `checks`) all verified `usable=true` on the same key (`libghostty-vt-static-v1-x86_64-pc-windows-msvc-4373e9ec000da1413409cab3b0a3efec`) in the same run.

## Test Identity Coverage & Required Check Enforcement

Exact binary and test-name identities were compared between the matched base (`49986238419`) and both the single-job trial (`49994144053`) and final settled layout (`50009067651`):

| Platform | Matched Base (`49986238419`) | Final Layout (`50009067651`) | Ghostty Tests | Identity Diff |
| --- | --- | --- | --- | --- |
| macOS | `2,814 + 2,806 = 5,620` | `5,620` (single job) | `16/16` in workspace suite | `0` missing, `0` extra |
| Windows | `1,827 + 1,793 + 1,776 = 5,396` (plus redundant 16 pre-step) | `1,827 + 1,793 + 1,776 = 5,396` | `16/16` in workspace union | `0` missing, `0` extra, `0` duplicates |
| Linux `x86_64` | `5,648` (+ `16` pre-step) | `5,648` (+ `16` pre-step) | `16/16` | `0` missing, `0` extra |
| Linux `aarch64` | `5,648` (+ `16` pre-step) | `5,648` (+ `16` pre-step) | `16/16` | `0` missing, `0` extra |

Both required checks (`Rust / macOS` and `Rust / Windows`) remain active and fail-closed on every run. Each summary job runs with `if: ${{ always() }}` and accepts skipped platform jobs only when `needs.changes.result == 'success' && needs.changes.outputs.docs_only == 'true'`; any failure, cancellation, classifier failure, or unexpected skip exits non-zero. `script/test-ci.py` verifies `128` (`2 × 4³`) summary-gate outcome combinations plus `48` (`3 × 4²`) platform-job predicate combinations.

## Cache Sizes & Pre-Merge Comparison Limits

The four current compressed prebuilt `libghostty-vt` static archive keys on `refs/pull/1750/merge` total `15.78 MiB` (`16,548,709 B`) against the repository's 10 GB cache limit (two earlier superseded Windows keys from `acb11194` totaling `6.34 MiB` also remain on the PR ref until expiry, and total active repository cache stood at `10,694,934,766 B` across 22 entries on December 17):

| Target | Cache Key | Compressed Size |
| --- | --- | ---: |
| `aarch64-apple-darwin` | `libghostty-vt-static-v1-aarch64-apple-darwin-6300742c9b2f89ac94a05cc31687af7c` | `3.62 MiB` (`3,793,985 B`) |
| `x86_64-pc-windows-msvc` | `libghostty-vt-static-v1-x86_64-pc-windows-msvc-4373e9ec000da1413409cab3b0a3efec` | `3.17 MiB` (`3,325,115 B`) |
| `aarch64-unknown-linux-gnu` | `libghostty-vt-static-v1-aarch64-unknown-linux-gnu-1271a5026cb95ce65afc672c26189265` | `4.42 MiB` (`4,631,704 B`) |
| `x86_64-unknown-linux-gnu` | `libghostty-vt-static-v1-x86_64-unknown-linux-gnu-dc32e802d759bc65208e87b4cd267e68` | `4.58 MiB` (`4,797,905 B`) |

Known limits on pre-merge hosted evidence:

- **PR-scoped Ghostty caches:** Caches created on `refs/pull/1750/merge` are not visible to `main`, nightlies, or releases. The first post-merge `main` CI run will rebuild the four CI target archives cold once, and the first post-merge `nightly.yml` run on `main` will build `x86_64-apple-darwin` (using `script/bundle-mac`'s `MINIMUM_SYSTEM_VERSION`) cold once before subsequent PRs, nightlies, and releases hit them.
- **`Swatinem/rust-cache` scope:** Rust dependency caches only save on `refs/heads/main`. All PR runs restored `main`'s Rust cache via `restore-key` fallback (`Cargo.lock` added one edge to existing `sha2 0.10.9` in `ghostty-vt-sys`, so external dependencies stayed cached while workspace crates and `ghostty-vt-sys` recompiled).
- **Nightly and release workflows:** Live `nightly.yml` and `release.yml` runs are outside mission authorization. Their cache keys (`--from-bundle-mac`, distinct `arm64` and `x64` keys on the same macOS host), restore-only `release.yml` behavior, and exact-commit release gate were verified via `actionlint`, `script/test-ci.py`, `make test-nightly`, and local `x86_64-apple-darwin` cross-build tests.
- **Docs-only PR run:** PR #1750 modifies workflow and Rust files, so its live runs always execute full CI. Docs-only path classification (docs sweep, both CLI references, Markdown fixtures, code-to-docs renames, mixed PRs, multi-commit pushes, version bumps, missing base) and summary-gate skip logic were verified in `script/test-ci.py`.

## Local Validation Summary

- `uv run --no-project --with pyyaml python script/test-ci.py -v`: 18/18 passed (classifier edge cases, 128 summary-gate combinations plus 48 platform-job predicate combinations, workflow structural checks, cache key invalidation, macOS `arm64` vs `x64` key isolation, `--from-bundle-mac`, `--verify-prebuilt` including CRLF metadata and 1-byte archive tamper rejection, Windows no-`vs_install_version`).
- `make test-nightly`: 20/20 passed.
- `python3 script/check-guide-translations.py`: passed (21 pages per locale).
- `actionlint`: clean across `.github/workflows/{ci.yaml,nightly.yml,release.yml}`.
- `cargo fmt --all --check` and `cargo clippy --locked -p ghostty-vt-sys --all-targets -- -D warnings`: clean.
- Local `ghostty-vt-sys` prebuilt verification on macOS: cold populate, warm hit with `ZIG=/nonexistent-zig` (`9.37s`, `status=hit`, fresh `bindings.rs` regeneration), corrupted and 1-byte-tampered cache rejection with Zig fallback recovery, and `x86_64-apple-darwin` cross-build archive verified via `lipo -archs` alongside `arm64`.

## Unrelated Flaky Tests Observed

All `FLAKY 2/2` cases observed across every hosted run passed on nextest retry and are unrelated to CI workflow or `libghostty-vt` caching changes (`50009067651/3` had zero flaky tests):

| Run | Job | Flaky Test (Passed on Retry 2/2) |
| --- | --- | --- |
| `49986238419` (base) | `Rust / Linux (aarch64)` | `runner-daemon remote::client::tests::lan_route_tests::deferred_upgrade_rechecks_policy_cooldown_backoff_isolation_and_future_deadline` |
| `49986238419` (base) | `Rust / Linux (x86_64)` | `runner-daemon daemon::server::tests::kitty_socket_owner_hidden_media_and_fresh_reattach` |
| `49986238419` (base) | `Rust / macOS (2/2)` | `runner-app surfaces::agent_update::tests::an_open_update_terminal_follows_terminal_settings_changes` |
| `49994144053/1` | `Rust / Windows (test)` | `runner-daemon remote::client::tests::lan_route_tests::deferred_upgrade_rechecks_policy_cooldown_backoff_isolation_and_future_deadline` |
| `49994144053/2` | `Rust / Linux (aarch64)` | `runner-daemon daemon::server::tests::kitty_socket_owner_hidden_media_and_fresh_reattach` |
| `49994144053/2` | `Rust / macOS (test)` | `runner-daemon session::manager::terminal::tests::shell_titles_keep_braille_without_persistence` |
| `49994144053/3` | `Rust / Linux (aarch64)` | `runner-daemon daemon::server::tests::kitty_socket_owner_hidden_media_and_fresh_reattach` |
| `49994144053/3` | `Rust / Linux (aarch64)` | `runner-daemon session::manager::terminal::tests::shell_titles_keep_braille_without_persistence` |
| `49994144053/3` | `Rust / Windows (test)` | `runner-app surfaces::panes::tests::narrow_sheet_show_commands_reveal_visible_tool_bounds_and_preserve_open_tabs` |
| `50009067651/1` | `Rust / Linux (aarch64)` | `runner-daemon daemon::server::tests::kitty_socket_owner_hidden_media_and_fresh_reattach` |
| `50009067651/1` | `Rust / Linux (x86_64)` | `runner-daemon remote::client::tests::lan_route_tests::deferred_upgrade_rechecks_policy_cooldown_backoff_isolation_and_future_deadline` |
| `50009067651/2` | `Rust / Linux (x86_64)` | `runner-daemon remote::client::tests::lan_route_tests::deferred_upgrade_rechecks_policy_cooldown_backoff_isolation_and_future_deadline` |
| `50009067651/2` | `Rust / macOS (test)` | `runner-daemon daemon::server::tests::kitty_socket_large_inline_and_chunked_uploads_keep_prior_images` |
| `50009067651/3` | — | None |
