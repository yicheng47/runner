# #1548 headless Kitty streaming measurements

On 2026-12-14, the two-process release benchmark ran three alternating relay → viewer pairs on one Apple M3 Ultra running macOS 26.6.2 with Low Power Mode off. Each build used the same synthetic producer and GPUI test pane at 1648×1200 device pixels, 96×30 cells. The benchmark covers the local socket through offscreen paint. Native display cadence, wheel latency and the browser presenter require the [separate native checks](../features/1548-kitty-streaming.md#native-qa).

The branch started at `b4d01615` and was rebased onto `e9d3991caac5553eddc1ad58771968cd057a5ad6`. We rebuilt both binaries and repeated all three pairs on that base. The unchanged relay with instrumentation is `67ba165530f586e3d0c973b6087c893a6a834481`. The viewer binary was built from local commit `09f3513092f1d1b61b97c6e6f58c0035fe87c21d`. Only tests and these measurements changed afterward. Both test binaries were built with `cargo test --locked --release -p runner-app --lib --no-run` and run with `--exact terminal::element::tests::kitty_transport_end_to_end_benchmark --ignored --nocapture`. Both executables are retained locally in `/tmp/runner-1548-01M9SJ0/rebased/`.

The executable SHA-256 hashes are `18bcf995efe4a8dd5305cc9d93dc485724e1161261745a0c547083c8d0d6d888` for `baseline` and `586b2723671a6562c31d7457787151d9a8d621a0aef11debaddc93320f5880c6` for `candidate`.

The [native QA record](runs/1548-kitty-streaming-mac.md) identifies the earlier builds that ran on macOS. The original relay binary at `2ac7a7b09b6d410f7b30df3b41c9e5f57d11f2f2` and its paired headless candidate remain in `/tmp/runner-1548-01M9SJ0/`.

## Comparison

Both 30 Hz controls use 90 regular-file replacements at 1648×1200. The second adds a subscriber that checks the ordered text markers. Each 60 and 120 Hz run uses a second of warmup followed by ten seconds of 1600×1080 shared-memory replacements inside synchronized output with cursor home. Startup, attachment and file setup finish before timing starts. The producer timestamps each numbered command immediately before PTY injection, after preparing its source. Each run waits for the final paint and checks the final shared-memory frame number. All controls painted 90/90 exact generations. All runs had zero blanks, fallbacks and resyncs.

Each comparison uses the median of three runs. CPU per distinct paint divides the sum of the two processes’ CPU times by all distinct generations painted in that run, including warmup. The percentage columns report reductions from the relay baseline.

| Scenario | Steady paints, relay → viewer | p95 ms, relay → viewer | p95 reduction | CPU ms/paint, relay → viewer | CPU reduction |
| --- | ---: | ---: | ---: | ---: | ---: |
| 30 Hz | 90 → 90 | 10.719 → 5.726 | 46.6% | 7.339 → 3.858 | 47.4% |
| 30 Hz + text | 90 → 90 | 5.253 → 6.117 | -16.4% | 4.951 → 4.277 | 13.6% |
| 60 Hz | 600 → 600 | 7.097 → 4.575 | 35.5% | 5.486 → 3.951 | 28.0% |
| 120 Hz | 1187 → 1200 | 5.999 → 3.484 | 41.9% | 4.408 → 3.363 | 23.7% |

The viewer painted all 600 steady generations at 60 Hz and all 1,200 at 120 Hz in each run. It produced zero relay files, created no daemon relay directory and consumed each shared-memory source. The daemon queue and mailbox each peaked at one frame on the viewer runs. All final markers painted.

The 30 Hz control with an extra text subscriber showed a 0.864 ms increase in median p95 producer-to-paint time despite a 13.6% CPU reduction. The three p95 values were 4.945, 5.253 and 11.282 ms for the relay and 5.398, 6.117 and 6.843 ms for the viewer. The medians for mirror processing and texture preparation both increased in this case. This metric measures production through headless paint, and the [native measurements](runs/1548-kitty-streaming-mac.md) cover input and visible updates separately.

## Delivery

The steady count includes distinct paints correlated to post-warmup markers. All paints and preparations count distinct generations and texture preparations over the full run. Final ms measures the final command to first paint of that frame, including drain. Queue columns give peak depth in frames. Each median is computed independently.

| Run | Steady paints | All paints | Preps | Preps/paint | Daemon queue | Mailbox | Final ms | Relay files | Relay bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 30 Hz · relay 1 | 90 | 90 | 90 | 1 | 1 | 1 | 10.081 | 90 | 711936000 |
| 30 Hz · relay 2 | 90 | 90 | 90 | 1 | 1 | 1 | 4.56 | 90 | 711936000 |
| 30 Hz · relay 3 | 90 | 90 | 90 | 1 | 1 | 1 | 4.215 | 90 | 711936000 |
| 30 Hz · relay median | 90 | 90 | 90 | 1 | 1 | 1 | 4.56 | 90 | 711936000 |
| 30 Hz + text · relay 1 | 90 | 90 | 90 | 1 | 1 | 1 | 4.861 | 90 | 711936000 |
| 30 Hz + text · relay 2 | 90 | 90 | 90 | 1 | 1 | 1 | 4.596 | 90 | 711936000 |
| 30 Hz + text · relay 3 | 90 | 90 | 90 | 1 | 1 | 1 | 10.176 | 90 | 711936000 |
| 30 Hz + text · relay median | 90 | 90 | 90 | 1 | 1 | 1 | 4.861 | 90 | 711936000 |
| 60 Hz · relay 1 | 600 | 660 | 660 | 1 | 1 | 1 | 3.398 | 660 | 4561920000 |
| 60 Hz · relay 2 | 599 | 659 | 659 | 1 | 2 | 2 | 6.899 | 660 | 4561920000 |
| 60 Hz · relay 3 | 600 | 660 | 660 | 1 | 1 | 1 | 3.224 | 660 | 4561920000 |
| 60 Hz · relay median | 600 | 660 | 660 | 1 | 1 | 1 | 3.398 | 660 | 4561920000 |
| 120 Hz · relay 1 | 1185 | 1305 | 1308 | 1.002 | 1 | 1 | 6.211 | 1320 | 9123840000 |
| 120 Hz · relay 2 | 1187 | 1307 | 1310 | 1.002 | 1 | 1 | 3.288 | 1320 | 9123840000 |
| 120 Hz · relay 3 | 1188 | 1308 | 1310 | 1.002 | 1 | 1 | 3.08 | 1320 | 9123840000 |
| 120 Hz · relay median | 1187 | 1307 | 1310 | 1.002 | 1 | 1 | 3.288 | 1320 | 9123840000 |
| 30 Hz · viewer 1 | 90 | 90 | 90 | 1 | 1 | 1 | 5.344 | 0 | 0 |
| 30 Hz · viewer 2 | 90 | 90 | 90 | 1 | 1 | 1 | 2.05 | 0 | 0 |
| 30 Hz · viewer 3 | 90 | 90 | 90 | 1 | 1 | 1 | 3.276 | 0 | 0 |
| 30 Hz · viewer median | 90 | 90 | 90 | 1 | 1 | 1 | 3.276 | 0 | 0 |
| 30 Hz + text · viewer 1 | 90 | 90 | 90 | 1 | 1 | 1 | 1.866 | 0 | 0 |
| 30 Hz + text · viewer 2 | 90 | 90 | 90 | 1 | 1 | 1 | 2.119 | 0 | 0 |
| 30 Hz + text · viewer 3 | 90 | 90 | 90 | 1 | 1 | 1 | 1.844 | 0 | 0 |
| 30 Hz + text · viewer median | 90 | 90 | 90 | 1 | 1 | 1 | 1.866 | 0 | 0 |
| 60 Hz · viewer 1 | 600 | 660 | 660 | 1 | 1 | 1 | 1.072 | 0 | 0 |
| 60 Hz · viewer 2 | 600 | 660 | 660 | 1 | 1 | 1 | 1.31 | 0 | 0 |
| 60 Hz · viewer 3 | 600 | 660 | 660 | 1 | 1 | 1 | 1.021 | 0 | 0 |
| 60 Hz · viewer median | 600 | 660 | 660 | 1 | 1 | 1 | 1.072 | 0 | 0 |
| 120 Hz · viewer 1 | 1200 | 1320 | 1320 | 1 | 1 | 1 | 1.09 | 0 | 0 |
| 120 Hz · viewer 2 | 1200 | 1320 | 1320 | 1 | 1 | 1 | 2.882 | 0 | 0 |
| 120 Hz · viewer 3 | 1200 | 1320 | 1320 | 1 | 1 | 1 | 2.527 | 0 | 0 |
| 120 Hz · viewer median | 1200 | 1320 | 1320 | 1 | 1 | 1 | 2.527 | 0 | 0 |

## Latency by stage

Each cell gives p50 / p95 in milliseconds across correlated steady paints. Monotonic timestamps cover consecutive intervals from producer submission to daemon ingestion, routing, socket receipt, mirror processing start, texture preparation start, preparation end, publication and first exact paint. Total spans producer submission to first exact paint.

| Run | Ingest | Route | Socket | Mirror queue | Mirror VT | Texture | Publish | Paint | Total |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 30 Hz · relay 1 | 0.023 / 0.039 | 6.669 / 8.574 | 0.068 / 0.1 | 0.015 / 0.022 | 2.441 / 2.859 | 0.648 / 0.879 | 0.003 / 0.006 | 0.337 / 0.449 | 10.295 / 12.817 |
| 30 Hz · relay 2 | 0.013 / 0.02 | 2.592 / 2.805 | 0.043 / 0.06 | 0.009 / 0.017 | 1.222 / 1.286 | 0.247 / 0.28 | 0.001 / 0.002 | 0.151 / 0.177 | 4.272 / 4.607 |
| 30 Hz · relay 3 | 0.014 / 0.039 | 2.905 / 6.928 | 0.047 / 0.104 | 0.011 / 0.025 | 1.291 / 2.579 | 0.296 / 0.919 | 0.001 / 0.004 | 0.168 / 0.406 | 4.687 / 10.719 |
| 30 Hz · relay median | 0.014 / 0.039 | 2.905 / 6.928 | 0.047 / 0.1 | 0.011 / 0.022 | 1.291 / 2.579 | 0.296 / 0.879 | 0.001 / 0.004 | 0.168 / 0.406 | 4.687 / 10.719 |
| 30 Hz + text · relay 1 | 0.012 / 0.018 | 2.648 / 2.998 | 0.047 / 0.06 | 0.01 / 0.015 | 1.257 / 1.388 | 0.272 / 0.35 | 0.001 / 0.002 | 0.15 / 0.188 | 4.397 / 4.945 |
| 30 Hz + text · relay 2 | 0.013 / 0.024 | 2.619 / 3.002 | 0.05 / 0.064 | 0.011 / 0.019 | 1.233 / 1.299 | 0.248 / 0.29 | 0.001 / 0.002 | 0.156 / 0.185 | 4.327 / 5.253 |
| 30 Hz + text · relay 3 | 0.02 / 0.043 | 6.503 / 7.488 | 0.073 / 0.109 | 0.015 / 0.026 | 2.282 / 2.625 | 0.63 / 0.769 | 0.003 / 0.005 | 0.338 / 0.43 | 9.968 / 11.282 |
| 30 Hz + text · relay median | 0.013 / 0.024 | 2.648 / 3.002 | 0.05 / 0.064 | 0.011 / 0.019 | 1.257 / 1.388 | 0.272 / 0.35 | 0.001 / 0.002 | 0.156 / 0.188 | 4.397 / 5.253 |
| 60 Hz · relay 1 | 0.018 / 0.033 | 3.852 / 4.649 | 0.052 / 0.083 | 0.012 / 0.021 | 1.242 / 2.11 | 0.266 / 0.543 | 0.001 / 0.004 | 0.134 / 0.324 | 5.969 / 7.482 |
| 60 Hz · relay 2 | 0.012 / 0.022 | 1.894 / 4.531 | 0.039 / 0.07 | 0.009 / 0.016 | 1.111 / 1.937 | 0.227 / 0.49 | 0.001 / 0.003 | 0.143 / 0.193 | 3.443 / 7.097 |
| 60 Hz · relay 3 | 0.01 / 0.031 | 1.785 / 4.375 | 0.037 / 0.073 | 0.008 / 0.016 | 1.119 / 1.984 | 0.243 / 0.49 | 0.001 / 0.003 | 0.13 / 0.293 | 3.345 / 7.009 |
| 60 Hz · relay median | 0.012 / 0.031 | 1.894 / 4.531 | 0.039 / 0.073 | 0.009 / 0.016 | 1.119 / 1.984 | 0.243 / 0.49 | 0.001 / 0.003 | 0.134 / 0.293 | 3.443 / 7.097 |
| 120 Hz · relay 1 | 0.008 / 0.017 | 1.714 / 3.639 | 0.031 / 0.049 | 0.007 / 0.013 | 1.087 / 1.249 | 0.235 / 0.278 | 0.001 / 0.002 | 0.121 / 0.145 | 3.213 / 5.772 |
| 120 Hz · relay 2 | 0.008 / 0.02 | 1.741 / 3.847 | 0.031 / 0.061 | 0.007 / 0.014 | 1.105 / 1.499 | 0.248 / 0.391 | 0.001 / 0.002 | 0.122 / 0.148 | 3.26 / 5.999 |
| 120 Hz · relay 3 | 0.008 / 0.021 | 1.703 / 3.867 | 0.03 / 0.06 | 0.007 / 0.014 | 1.093 / 1.702 | 0.237 / 0.461 | 0.001 / 0.002 | 0.119 / 0.14 | 3.208 / 6.144 |
| 120 Hz · relay median | 0.008 / 0.02 | 1.714 / 3.847 | 0.031 / 0.06 | 0.007 / 0.014 | 1.093 / 1.499 | 0.237 / 0.391 | 0.001 / 0.002 | 0.121 / 0.145 | 3.213 / 5.999 |
| 30 Hz · viewer 1 | 0.012 / 0.038 | 0.131 / 0.504 | 0.034 / 0.1 | 0.008 / 0.023 | 1.308 / 2.703 | 0.303 / 1.186 | 0.001 / 0.004 | 0.156 / 0.533 | 1.943 / 5.224 |
| 30 Hz · viewer 2 | 0.015 / 0.041 | 0.143 / 0.547 | 0.04 / 0.112 | 0.01 / 0.036 | 1.347 / 4.024 | 0.312 / 1.27 | 0.001 / 0.006 | 0.165 / 0.671 | 2.033 / 6.428 |
| 30 Hz · viewer 3 | 0.018 / 0.041 | 0.142 / 0.566 | 0.044 / 0.128 | 0.012 / 0.025 | 1.349 / 3.097 | 0.307 / 1.258 | 0.001 / 0.005 | 0.18 / 0.667 | 2.042 / 5.726 |
| 30 Hz · viewer median | 0.015 / 0.041 | 0.142 / 0.547 | 0.04 / 0.112 | 0.01 / 0.025 | 1.347 / 3.097 | 0.307 / 1.258 | 0.001 / 0.005 | 0.165 / 0.667 | 2.033 / 5.726 |
| 30 Hz + text · viewer 1 | 0.016 / 0.036 | 0.153 / 0.554 | 0.053 / 0.13 | 0.014 / 0.031 | 1.398 / 2.94 | 0.327 / 1.256 | 0.002 / 0.005 | 0.195 / 0.628 | 2.092 / 5.398 |
| 30 Hz + text · viewer 2 | 0.018 / 0.043 | 0.268 / 0.587 | 0.067 / 0.111 | 0.015 / 0.033 | 1.553 / 3.554 | 0.61 / 1.267 | 0.002 / 0.006 | 0.333 / 0.639 | 3.231 / 6.117 |
| 30 Hz + text · viewer 3 | 0.027 / 0.051 | 0.391 / 0.627 | 0.082 / 0.133 | 0.018 / 0.039 | 2.646 / 4.168 | 0.98 / 1.313 | 0.003 / 0.006 | 0.489 / 0.746 | 4.872 / 6.843 |
| 30 Hz + text · viewer median | 0.018 / 0.043 | 0.268 / 0.587 | 0.067 / 0.13 | 0.015 / 0.033 | 1.553 / 3.554 | 0.61 / 1.267 | 0.002 / 0.006 | 0.333 / 0.639 | 3.231 / 6.117 |
| 60 Hz · viewer 1 | 0.015 / 0.04 | 0.135 / 0.554 | 0.045 / 0.109 | 0.012 / 0.026 | 0.713 / 2.371 | 0.285 / 1.08 | 0.001 / 0.005 | 0.156 / 0.619 | 1.34 / 4.599 |
| 60 Hz · viewer 2 | 0.023 / 0.042 | 0.318 / 0.56 | 0.069 / 0.114 | 0.015 / 0.028 | 1.587 / 2.345 | 0.655 / 1.081 | 0.003 / 0.005 | 0.386 / 0.601 | 3.302 / 4.575 |
| 60 Hz · viewer 3 | 0.011 / 0.034 | 0.123 / 0.527 | 0.034 / 0.104 | 0.008 / 0.024 | 0.634 / 2.154 | 0.255 / 0.962 | 0.001 / 0.004 | 0.136 / 0.524 | 1.193 / 4.22 |
| 60 Hz · viewer median | 0.015 / 0.04 | 0.135 / 0.554 | 0.045 / 0.109 | 0.012 / 0.026 | 0.713 / 2.345 | 0.285 / 1.08 | 0.001 / 0.005 | 0.156 / 0.601 | 1.34 / 4.575 |
| 120 Hz · viewer 1 | 0.018 / 0.034 | 0.254 / 0.362 | 0.056 / 0.087 | 0.012 / 0.021 | 1.22 / 1.671 | 0.519 / 0.736 | 0.002 / 0.004 | 0.311 / 0.437 | 2.441 / 3.254 |
| 120 Hz · viewer 2 | 0.017 / 0.033 | 0.259 / 0.402 | 0.056 / 0.094 | 0.012 / 0.021 | 1.26 / 1.781 | 0.542 / 0.821 | 0.002 / 0.004 | 0.324 / 0.461 | 2.56 / 3.484 |
| 120 Hz · viewer 3 | 0.018 / 0.035 | 0.262 / 0.417 | 0.06 / 0.097 | 0.013 / 0.024 | 1.298 / 1.853 | 0.545 / 0.837 | 0.002 / 0.004 | 0.331 / 0.477 | 2.604 / 3.595 |
| 120 Hz · viewer median | 0.018 / 0.034 | 0.259 / 0.402 | 0.056 / 0.094 | 0.012 / 0.021 | 1.26 / 1.781 | 0.542 / 0.821 | 0.002 / 0.004 | 0.324 / 0.461 | 2.56 / 3.484 |

## Process costs

CPU and OS disk writes span the timed process workload including warmup and drain. Daemon CPU includes the synthetic producer. Logical bytes count the input pixel data once per submitted replacement. Memory pairs show the process high-water RSS and physical footprint at the end of the workload, in MiB.

| Run | Input bytes | Daemon CPU ms | App CPU ms | CPU ms/paint | Daemon writes B | App writes B | Daemon MiB | App MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 30 Hz · relay 1 | 711936000 | 614.49 | 344.86 | 10.659 | 712212480 | 0 | 65.59 / 47.58 | 56.12 / 40.34 |
| 30 Hz · relay 2 | 711936000 | 255.62 | 171.35 | 4.744 | 712212480 | 0 | 65.58 / 47.56 | 56.06 / 40.27 |
| 30 Hz · relay 3 | 711936000 | 411.68 | 248.85 | 7.339 | 712212480 | 0 | 65.59 / 47.59 | 56.17 / 40.39 |
| 30 Hz · relay median | 711936000 | 411.68 | 248.85 | 7.339 | 712212480 | 0 | 65.59 / 47.58 | 56.12 / 40.34 |
| 30 Hz + text · relay 1 | 711936000 | 263.4 | 179.3 | 4.919 | 712212480 | 0 | 65.53 / 47.52 | 56 / 40.16 |
| 30 Hz + text · relay 2 | 711936000 | 268.12 | 177.44 | 4.951 | 712212480 | 0 | 65.78 / 47.78 | 56.3 / 40.44 |
| 30 Hz + text · relay 3 | 711936000 | 526.94 | 305.82 | 9.253 | 712212480 | 0 | 65.81 / 47.81 | 56.33 / 40.45 |
| 30 Hz + text · relay median | 711936000 | 268.12 | 179.3 | 4.951 | 712212480 | 0 | 65.78 / 47.78 | 56.3 / 40.44 |
| 60 Hz · relay 1 | 4561920000 | 2920.58 | 1485.51 | 6.676 | 4563271680 | 0 | 67.44 / 43.2 | 53.17 / 37.39 |
| 60 Hz · relay 2 | 4561920000 | 2041.91 | 1214.78 | 4.942 | 4563271680 | 0 | 67.75 / 43.55 | 53.53 / 37.78 |
| 60 Hz · relay 3 | 4561920000 | 2328.64 | 1292.2 | 5.486 | 4563271680 | 0 | 67.75 / 43.52 | 53.02 / 37.25 |
| 60 Hz · relay median | 4561920000 | 2328.64 | 1292.2 | 5.486 | 4563271680 | 0 | 67.75 / 43.52 | 53.17 / 37.39 |
| 120 Hz · relay 1 | 9123840000 | 3555.3 | 2166.22 | 4.384 | 9126543360 | 0 | 74.38 / 43.67 | 53.75 / 38 |
| 120 Hz · relay 2 | 9123840000 | 3695.42 | 2223.13 | 4.528 | 9126543360 | 0 | 74.41 / 43.69 | 53.84 / 38.09 |
| 120 Hz · relay 3 | 9123840000 | 3592.95 | 2172.7 | 4.408 | 9126543360 | 0 | 74.62 / 43.92 | 54.12 / 38.14 |
| 120 Hz · relay median | 9123840000 | 3592.95 | 2172.7 | 4.408 | 9126543360 | 0 | 74.41 / 43.69 | 53.84 / 38.09 |
| 30 Hz · viewer 1 | 711936000 | 31.63 | 221.05 | 2.808 | 0 | 0 | 34.77 / 17.14 | 55.59 / 39.97 |
| 30 Hz · viewer 2 | 711936000 | 42.59 | 304.62 | 3.858 | 0 | 0 | 34.78 / 17.11 | 55.8 / 40.19 |
| 30 Hz · viewer 3 | 711936000 | 45.48 | 303.06 | 3.873 | 0 | 0 | 35.12 / 17.47 | 56 / 40.39 |
| 30 Hz · viewer median | 711936000 | 42.59 | 303.06 | 3.858 | 0 | 0 | 34.78 / 17.14 | 55.8 / 40.19 |
| 30 Hz + text · viewer 1 | 711936000 | 47.16 | 304.45 | 3.907 | 0 | 0 | 35.11 / 17.45 | 55.81 / 40.09 |
| 30 Hz + text · viewer 2 | 711936000 | 51.36 | 333.55 | 4.277 | 0 | 0 | 35.17 / 17.53 | 55.69 / 39.99 |
| 30 Hz + text · viewer 3 | 711936000 | 63.33 | 389.58 | 5.032 | 0 | 0 | 34.92 / 17.27 | 56.17 / 40.47 |
| 30 Hz + text · viewer median | 711936000 | 51.36 | 333.55 | 4.277 | 0 | 0 | 35.11 / 17.45 | 55.81 / 40.09 |
| 60 Hz · viewer 1 | 4561920000 | 982.88 | 1624.73 | 3.951 | 0 | 0 | 40.56 / 16.63 | 59.5 / 37.28 |
| 60 Hz · viewer 2 | 4561920000 | 1076.42 | 1772.21 | 4.316 | 0 | 0 | 40.52 / 16.61 | 59.3 / 37.08 |
| 60 Hz · viewer 3 | 4561920000 | 780.31 | 1226 | 3.04 | 0 | 0 | 40.59 / 16.69 | 59.58 / 37.36 |
| 60 Hz · viewer median | 4561920000 | 982.88 | 1624.73 | 3.951 | 0 | 0 | 40.56 / 16.63 | 59.5 / 37.28 |
| 120 Hz · viewer 1 | 9123840000 | 1743.64 | 2695.69 | 3.363 | 0 | 0 | 40.77 / 16.84 | 60.52 / 38.3 |
| 120 Hz · viewer 2 | 9123840000 | 1717.69 | 2647.22 | 3.307 | 0 | 0 | 40.95 / 17.05 | 59.61 / 37.39 |
| 120 Hz · viewer 3 | 9123840000 | 1837.21 | 2828.15 | 3.534 | 0 | 0 | 40.86 / 16.95 | 60.62 / 38.42 |
| 120 Hz · viewer median | 9123840000 | 1743.64 | 2695.69 | 3.363 | 0 | 0 | 40.86 / 16.95 | 60.52 / 38.3 |

## Automated checks on macOS

The socket tests cover ordered graphics and device replies under browser input control, cursor and history parity, detached cleanup during an upload, media consumption, a fresh reattach, 4 KiB chunks and the 48 MiB limit. The model and mirror tests exercise cancellation, transfer, hidden updates, synchronized resize and parity with a single VT through animation edits and eviction. These checks passed, including 20 nextest stress iterations of 14 graphics and worker tests and 20 iterations of 15 tests sharing the scripted attachment fixture (580 executions). The follow-ups passed another 20 iterations of two reply and cursor tests and 20 iterations of six tests covering the automatic `icat` probe and DA1 (160 executions).

The initial direct-VT comparison used process-wide image generation IDs. The corrected comparison checks each image's identity, timing, pixels, placements, cursor and replies independently of those allocations. A synchronized-resize test also exposed a text-only scripted attachment. The fixture now honors the local graphics claim, and the original assertion that the frozen image survives resize passes.

Before the rebase, workspace attempts encountered variable failures starting the CLI golden fixtures and running fake login, usage, model catalog and fork subprocesses. Each failed case passed on a targeted rerun. The complete `make verify` run then exited 0 with `CARGO_PROFILE_TEST_DEBUG=0` and `CARGO_PROFILE_TEST_STRIP=symbols` to reduce the copied CLI binary from 96 to 53 MiB. A local Cargo runner set `RUST_TEST_THREADS=1` for the daemon test binary and `6` for other binaries. All default tests and timeouts were preserved. The macOS linker warned about compact unwind offsets for the app test binary. Both Clippy passes, formatting, `python3 script/check-guide-translations.py` and `git diff --check` passed. The paired release benchmark used the normal release profile throughout.

After rebasing, the normal test profile passed 9 app graphics and title tests, 79 protocol tests, 256 active terminal library tests and 72 daemon tests. The two terminal fixtures adjusted for the remote title option each passed another 20 nextest stress iterations. Workspace and updater Clippy, formatting, guide parity and the whitespace check also passed.

Four title tests initially ran in the release benchmark harness. They failed on both the relay and viewer builds because GPUI disables the debug selectors used by those tests in release mode. All four passed with debug assertions enabled. The benchmark itself uses paint events and frame markers and ran in release mode for both builds.

Linux CI caught two test issues. The CLI fixture still expected a five-byte DA1, so it now reads the length of the expected response and checks the complete raw bytes, including any duplicates. The socket fixture now observes the split upload on the mirror before sending the final chunk that starts the 200 ms fence. Both corrected tests passed 20 local nextest stress iterations apiece.
