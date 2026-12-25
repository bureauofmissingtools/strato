# Repeated checks on Strato 0.6

The mixed 500-file check fell from **849 to 206 ms unchanged** and **845 to 271 ms after editing one file**. A fresh check rose from 848 to 925 ms. Peak memory increased from 519 to 692 MiB. Use `--no-cache` if you need a single check without a resident worker.

Across all 30 default workloads, the sum of unchanged medians fell **81%**, the sum after edits fell **64%**, and the sum of fresh medians rose **6%**. Every unchanged and edited median was under 500 ms. The mixed workload and SQLAlchemy still took longer than 500 ms fresh. Small commands below the worker threshold saw little change. Three samples help identify large effects but cannot resolve small differences reliably.

## What changed

The [0.5.0 audit](cache-audit/README.md) measured 501 syntax hits on an unchanged mixed scan. Yet each invocation created a new ty database, resolved calls for the whole project, then visited installed dependencies in admission order. Syntax hits saved little of that work.

On Linux, a read-only check of at least 32 KiB can keep a worker alive. By default it writes no cache files. Repeating the same command in the same directory and environment reuses tracked queries after checking the project and observed filesystem inputs. The worker exits after 15 seconds idle or 32 checks. Up to three workers can run per user. The [manual](../docs/book/src/analysis-pipeline.md#in-memory-sessions) covers eligibility, invalidation and opt-out.

Each file's raw semantic result depends on its source, type queries, context manager overrides and the ordered prefix of dependencies admitted at collection. Strato also tracks negative membership checks. When an external target becomes internal, it resolves that file again against final membership. Independent callee lookups within a large dependency run in parallel. The graph, dispatch, Tarjan propagation, policy and reports are computed for the current request.

An initial 256 KiB cutoff missed compact projects with costly imports. Lowering it to 32 KiB brought the explicit-cache unchanged check for Starlette from roughly 400 to 33 ms and Uvicorn from 299 to 27 ms. Starting and retaining a worker costs time and memory, especially on single checks.

## Default checks

Each cell shows the published Linux 0.5.0 wheel followed by the optimized [candidate](https://github.com/bureauofmissingtools/strato/commit/dce2911). Times are medians. Peak memory is the largest per-process peak across all phases, including a live worker's lifetime high-water mark. Worker and client memory can overlap.

| Project | Fresh ms | Unchanged ms | Edited ms | Peak MiB |
| --- | ---: | ---: | ---: | ---: |
| service | 31.4 → 32.9 | 31.7 → 32.3 | 32.1 → 32.6 | 44.5 → 44.8 |
| offload | 30.9 → 33.1 | 31.4 → 32.3 | 31.8 → 32.0 | 46.7 → 46.8 |
| pipeline | 25.0 → 25.2 | 24.7 → 24.2 | 23.9 → 24.6 | 41.2 → 41.5 |
| recursive | 21.7 → 22.3 | 21.3 → 22.0 | 20.7 → 21.4 | 38.8 → 39.0 |
| shared-500 | 51.4 → 56.4 | 51.4 → 36.0 | 50.9 → 36.8 | 47.7 → 60.7 |
| grouped-800 | 54.0 → 62.2 | 55.5 → 42.0 | 53.1 → 41.5 | 52.8 → 64.6 |
| stack-500 | 847.8 → 925.4 | 848.5 → 206.4 | 845.3 → 270.9 | 519.3 → 691.8 |
| aiobotocore | 129.9 → 159.5 | 130.2 → 17.4 | 129.6 → 29.1 | 80.5 → 103.6 |
| aiofiles | 52.8 → 52.4 | 52.9 → 53.8 | 53.4 → 53.3 | 48.2 → 48.5 |
| aiosmtpd | 134.1 → 130.0 | 135.3 → 22.7 | 133.2 → 72.0 | 106.3 → 136.1 |
| aiosqlite | 76.3 → 76.3 | 78.1 → 9.7 | 76.0 → 19.7 | 54.0 → 62.8 |
| apscheduler | 61.8 → 59.0 | 61.1 → 13.3 | 62.1 → 33.7 | 70.8 → 86.0 |
| arq | 218.9 → 233.7 | 218.8 → 18.0 | 217.9 → 46.7 | 92.4 → 116.8 |
| asyncssh | 455.2 → 488.6 | 453.0 → 68.7 | 458.4 → 221.8 | 207.3 → 288.4 |
| click | 84.3 → 83.0 | 85.3 → 15.1 | 85.0 → 59.0 | 84.1 → 107.3 |
| discord.py | 269.6 → 252.2 | 271.6 → 73.0 | 274.9 → 135.9 | 262.9 → 346.1 |
| fastapi | 65.8 → 61.0 | 63.5 → 16.1 | 65.7 → 37.2 | 81.3 → 102.6 |
| httpcore | 59.8 → 56.5 | 60.8 → 17.8 | 58.7 → 25.9 | 72.7 → 92.0 |
| httpx | 415.3 → 437.8 | 416.1 → 33.9 | 413.3 → 88.7 | 158.9 → 197.8 |
| jinja2 | 150.3 → 148.3 | 149.8 → 24.4 | 152.6 → 105.5 | 109.8 → 150.7 |
| mcp | 71.1 → 69.0 | 71.5 → 18.0 | 71.3 → 33.2 | 95.6 → 117.5 |
| pydantic | 398.6 → 392.0 | 386.1 → 51.9 | 384.1 → 111.9 | 206.2 → 266.9 |
| python-telegram-bot | 359.6 → 386.8 | 361.8 → 66.0 | 356.8 → 120.3 | 204.5 → 268.9 |
| redis | 358.3 → 374.5 | 355.2 → 49.4 | 352.3 → 95.6 | 171.5 → 221.6 |
| scrapy | 295.9 → 300.9 | 303.6 → 47.0 | 299.6 → 82.8 | 174.6 → 216.1 |
| sqlalchemy | 807.7 → 849.7 | 822.2 → 127.9 | 830.1 → 277.6 | 533.8 → 773.4 |
| starlette | 399.1 → 472.4 | 398.0 → 30.6 | 397.3 → 79.9 | 134.8 → 182.0 |
| tortoise-orm | 238.8 → 280.2 | 241.7 → 34.6 | 242.6 → 86.7 | 128.7 → 170.8 |
| uvicorn | 299.2 → 352.4 | 299.9 → 27.1 | 297.9 → 59.2 | 118.3 → 155.6 |
| websockets | 67.7 → 58.3 | 65.0 → 17.5 | 66.5 → 33.7 | 97.5 → 118.4 |
| Total ms | 6,532 → 6,932 | 6,546 → 1,249 | 6,537 → 2,369 | |

The sum of uncached control medians moved by less than 1% in both source states. All 60 complete report hashes matched 0.5.0 in both cache modes. The apparent gains come from reusing analysis inside the live session. In particular, also enabling the disk cache gave 956 ms fresh, 205 ms unchanged and 272 ms edited on the mixed scan.

## CPU scaling

For each row the CLI inherited affinity to logical CPUs 0 through N−1 on a fresh project. After a warm-up pair, three unchanged pairs alternated order. Wall time includes process creation, output and exit. CPU time includes CLI user and system time plus worker CPU deltas from Linux process accounting at 10 ms resolution. Each output matched the same original report. See the [raw pairs](linux-2026-12-25-affinity.json).

| Logical CPUs | Wall ms, 0.5 → 0.6 | CPU ms, 0.5 → 0.6 |
| ---: | ---: | ---: |
| 2 | 2,082 → 205 | 3,747 → 253 |
| 4 | 1,327 → 186 | 3,841 → 263 |
| 8 | 954 → 176 | 4,012 → 283 |
| 16 | 842 → 196 | 4,582 → 363 |

## Reproduction

Run the [suite](README.md#run-and-compare) on Linux with Python 3.12. The host was a Ryzen 9 7950X3D with 32 logical CPUs and 64 GiB of RAM. Each suite used one discarded round and three measured rounds of five CLI calls per workload. Each round began in a new directory. Fresh includes startup. Subsequent calls include client startup, validation, analysis, transport, reporting and exit. The operating system page cache stays warm.

```sh
cargo build --release --locked -p strato_cli
python3 benchmark/run.py --suite all --samples 3 --warmups 1 --defaults \
  --compare benchmark/linux-2026-12-25-old-default.json
python3 benchmark/run.py --suite all --samples 3 --warmups 1 \
  --compare benchmark/linux-2026-12-24-release.json
```

The runner checks the complete normalized JSON report for both source states against independent `--no-cache` scans, including warm-ups. Only the CLI version field is removed. The mixed workload reports 33 paths, 24 diagnostic groups, 308 warnings and 9,022 unresolved calls. Equality demonstrates consistency with the baseline, including its coverage limitations.

Raw samples and report hashes are available for [0.5 defaults](linux-2026-12-25-old-default.json), [new defaults](linux-2026-12-25-defaults.json), [0.5 explicit cache](linux-2026-12-24-release.json) and [new explicit cache](linux-2026-12-25-cache.json). The earlier explicit baseline reset disk state between rounds in the same directory. That version had no worker. The candidate uses Cargo's workspace version until the release workflow stamps the wheels.
