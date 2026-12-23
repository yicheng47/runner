# #818 terminal round trips

## macOS baseline, 2026-12-23

Mac Studio, Apple M3 Ultra, 28 CPU cores, 96 GiB RAM, macOS 26.6.2 (25G83), arm64. Two consecutive runs of `cargo bench --locked -p runner-cli --bench socket_terminal` with the Phase 0 harness and unchanged production sources from `082ba2be267d8d56930320ed394d8922d9c34dd0`.

Each run used a single isolated daemon connection and 80×24 mirrors. W1 measures 10,000 quiet echoes. W2 emits 52,428,800 payload bytes. W3 and W4 measure 2,000 quiet echoes while four other sessions stream output. W4 also sends inputs to one of the busy sessions. Call and echo latencies are p50 / p99 / max in milliseconds. Lifecycle counts include startup through helper readiness. Output attribution covers only the timed window and is invalid on lifecycle or recovery overlap. Stream totals include warmup and drain.

| Run | Window | Call (ms) | Echo (ms) | Output metadata | Lifecycle metadata | Observe input | Resyncs | Payload or streams | Busy sent / consumed |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: | --- | --- |
| before1 | W1 | 0.624083 / 2.838584 / 10.281583 | 0.780792 / 5.415666 / 16.375542 | 10150 | 7 | 10000 | 0 | — | — |
| before1 | W2 | — | — | 347 | 6 | 0 | 0 | 0.542516 s, 92.163117 MiB/s | — |
| before1 | W3 | 0.210416 / 0.363959 / 0.486292 | 0.416417 / 0.641875 / 0.808000 | 6395 | 38 | 2000 | 0 | 13843200 B | — |
| before1 | W4 | 0.214250 / 0.390875 / 0.522250 | 0.435750 / 0.715750 / 0.917333 | 6619 | 33 | 2537 | 0 | 14624000 B | 537 / 537 |
| before2 | W1 | 0.649500 / 1.211041 / 1.475083 | 0.848667 / 1.416333 / 1.839792 | 10150 | 8 | 10000 | 0 | — | — |
| before2 | W2 | — | — | 163 | 7 | 0 | 0 | 0.388303 s, 128.765450 MiB/s | — |
| before2 | W3 | 0.195417 / 0.380375 / 0.648833 | 0.381667 / 0.650709 / 0.970917 | 6032 | 34 | 2000 | 0 | 12761600 B | — |
| before2 | W4 | 0.207458 / 0.392959 / 0.662750 | 0.408459 / 0.720333 / 1.056000 | 6354 | 35 | 2507 | 0 | 13766400 B | 507 / 507 |

Both runs had clean attribution, no lag, input errors, early exits or helper timeouts, and all four streams advanced during W3 and W4. Quiet echo p99 varied from 1.416 to 5.416 ms. The exact input counts confirm the harness observes the existing synchronous typing path.

## Windows

Pending a Windows host for named-pipe benchmarks and live checks. Windows CI compilation alone cannot establish latency or RPC counts.
