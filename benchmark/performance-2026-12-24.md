# CLI performance on 30 Python projects

The sum of the 150 median scan times fell **41.8%**, from 55.98 to 32.60 seconds. Unchanged checks got faster on 25 of 30 projects. All 60 original and edited reports matched the baseline, including diagnostics, warnings, locations and coverage.

On the mixed 500-source project, fresh analysis took **863 ms** and the one-file edit took **852 ms**. Both met their targets. The unchanged scan fell from 1,638 to **863 ms**. That leaves a gap of about 363 ms to the 500 ms threshold. The mixed scan still reported 33 paths, 308 warnings and 9,022 unresolved calls. The shared-helper project met all three targets and retained all 499 interventions.

## What changed

Workers take the largest available sources first. Inside a large installed dependency, workers resolve independent callees while the coordinator preserves the order in which files enter the project. The 48-file and 2 MiB limits still apply. Within this invocation, Strato records which files each collector treated as external. If a file becomes local, affected collectors run again before global receiver dispatch. An unchanged project still needs a new semantic pass on the next invocation.

The CLI can release the frozen type database during graph and report processing. Graph lookup uses an index separate from the ordered node list. Reporting computes module and file paths once per source and skips building location tables when no entries need explanation. A cache miss writes the extracted syntax without copying the complete record. The [initial profile](profile-stack-500.md) explains why syntax hits save so little.

## Comparison

These are before → after medians in **milliseconds**. The last column gives the largest measured resident set for each project in **MiB**. The median change in peak memory across projects was +8.4%. Treat small differences as inconclusive across three samples.

Five unchanged medians rose by 0.7–3.3 ms on service, offload, pipeline, recursive and aiofiles. The largest workloads benefited most. The mixed scan used about the same peak memory, while the shared-helper project went from 40.5 to 48.2 MiB. Caching still offers no consistent wall-time advantage on either reference project.

| Workload | Fresh | Unchanged | Edited | Cache off | Edited, cache off | Peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| service | 32.6 → 32.6 | 30.0 → 33.3 | 31.1 → 32.5 | 28.5 → 31.7 | 31.7 → 32.8 | 41.5 → 44.8 |
| offload | 33.9 → 34.4 | 30.8 → 33.1 | 29.8 → 32.5 | 28.6 → 32.6 | 28.2 → 32.7 | 40.5 → 46.0 |
| pipeline | 24.6 → 26.4 | 23.2 → 25.0 | 23.5 → 24.5 | 23.5 → 24.9 | 22.9 → 25.5 | 36.2 → 41.2 |
| recursive | 20.4 → 21.1 | 19.0 → 21.3 | 18.9 → 22.1 | 19.7 → 21.8 | 19.1 → 21.7 | 35.8 → 38.8 |
| shared-500 | 63.4 → 61.8 | 56.2 → 52.3 | 54.7 → 52.5 | 53.6 → 50.7 | 55.4 → 52.3 | 40.5 → 48.2 |
| grouped-800 | 80.7 → 72.4 | 62.6 → 57.1 | 61.9 → 55.9 | 60.6 → 54.9 | 57.0 → 53.3 | 44.7 → 52.0 |
| stack-500 | 1,667.5 → 863.2 | 1,637.8 → 862.9 | 1,641.0 → 851.9 | 1,658.5 → 848.4 | 1,660.4 → 853.1 | 520.0 → 519.1 |
| aiobotocore | 218.3 → 130.6 | 218.3 → 130.5 | 215.6 → 132.3 | 212.7 → 132.9 | 218.7 → 130.4 | 73.8 → 80.4 |
| aiofiles | 55.3 → 53.4 | 53.5 → 54.2 | 54.4 → 54.3 | 52.7 → 53.2 | 57.5 → 55.2 | 45.5 → 48.5 |
| aiosmtpd | 275.6 → 135.5 | 274.8 → 139.8 | 274.6 → 135.9 | 272.0 → 135.8 | 278.2 → 134.4 | 94.5 → 105.9 |
| aiosqlite | 80.2 → 78.6 | 84.3 → 78.0 | 79.2 → 77.2 | 79.2 → 78.1 | 80.3 → 77.2 | 51.0 → 54.0 |
| apscheduler | 84.0 → 62.3 | 85.3 → 63.5 | 83.7 → 65.7 | 81.9 → 62.2 | 83.7 → 62.3 | 64.5 → 70.5 |
| arq | 374.2 → 219.4 | 372.9 → 218.9 | 371.9 → 219.4 | 373.0 → 217.3 | 374.5 → 219.7 | 84.8 → 92.5 |
| asyncssh | 700.2 → 452.4 | 707.2 → 450.5 | 698.1 → 458.3 | 702.4 → 451.3 | 707.0 → 450.0 | 198.8 → 207.1 |
| click | 159.0 → 82.7 | 158.5 → 84.3 | 159.6 → 83.2 | 159.6 → 82.4 | 159.1 → 83.5 | 72.8 → 85.0 |
| discord.py | 633.4 → 260.6 | 632.2 → 262.8 | 632.0 → 263.4 | 632.9 → 263.6 | 634.2 → 270.8 | 260.7 → 262.8 |
| fastapi | 95.2 → 66.0 | 85.9 → 65.7 | 94.5 → 63.9 | 90.1 → 62.9 | 92.1 → 65.2 | 70.8 → 81.9 |
| httpcore | 124.1 → 59.7 | 126.9 → 58.9 | 129.7 → 58.2 | 121.6 → 56.5 | 124.5 → 58.7 | 64.0 → 73.2 |
| httpx | 749.9 → 410.4 | 744.1 → 411.4 | 744.2 → 411.9 | 743.1 → 414.4 | 739.5 → 415.3 | 147.2 → 159.5 |
| jinja2 | 292.9 → 147.3 | 286.4 → 147.0 | 291.2 → 150.1 | 289.6 → 148.5 | 287.3 → 149.0 | 96.2 → 110.2 |
| mcp | 118.9 → 73.3 | 115.8 → 71.9 | 116.7 → 73.3 | 116.6 → 71.2 | 111.3 → 71.3 | 85.2 → 95.5 |
| pydantic | 660.3 → 384.3 | 668.3 → 377.4 | 655.5 → 383.3 | 656.3 → 387.6 | 661.0 → 382.4 | 199.7 → 207.1 |
| python-telegram-bot | 607.5 → 359.4 | 597.0 → 354.5 | 603.3 → 350.6 | 599.4 → 355.2 | 595.0 → 352.8 | 197.2 → 205.1 |
| redis | 571.3 → 356.1 | 544.5 → 351.2 | 545.1 → 347.8 | 539.8 → 350.7 | 538.7 → 347.7 | 161.0 → 171.1 |
| scrapy | 510.4 → 294.5 | 510.5 → 290.2 | 505.5 → 292.3 | 512.3 → 294.3 | 510.5 → 294.8 | 166.7 → 175.4 |
| sqlalchemy | 1,354.6 → 802.3 | 1,390.3 → 814.9 | 1,378.8 → 805.0 | 1,364.9 → 826.4 | 1,363.3 → 836.9 | 548.4 → 535.2 |
| starlette | 673.2 → 396.3 | 669.0 → 399.9 | 674.0 → 397.7 | 663.5 → 400.7 | 667.1 → 396.1 | 127.0 → 134.5 |
| tortoise-orm | 422.4 → 241.2 | 429.7 → 242.8 | 414.4 → 237.1 | 414.4 → 238.1 | 412.0 → 239.6 | 122.8 → 128.8 |
| uvicorn | 474.8 → 298.5 | 471.3 → 298.2 | 469.6 → 296.6 | 472.1 → 297.0 | 470.8 → 299.1 | 108.8 → 117.2 |
| websockets | 121.6 → 67.3 | 125.0 → 65.9 | 124.1 → 70.7 | 119.3 → 68.5 | 124.2 → 65.2 | 84.2 → 98.0 |

## Additional checks

For the mixed project, we pinned each child to logical CPUs 0 through N−1 with `taskset`. After a warm-up pair, three pairs alternated the order of the two builds on unchanged sources. Wall time includes startup and teardown. CPU time sums user and system time across all threads. These separate measurements show the effect of limiting available parallelism.

| Logical CPUs | Wall ms | CPU ms | Peak MiB |
| ---: | ---: | ---: | ---: |
| 2 | 3,303.9 → 2,066.1 | 4,873.0 → 3,741.9 | 507.5 → 500.2 |
| 4 | 2,458.5 → 1,336.9 | 4,970.3 → 3,862.8 | 509.1 → 502.3 |
| 8 | 1,844.5 → 964.4 | 5,109.8 → 4,014.4 | 512.8 → 506.6 |
| 16 | 1,694.7 → 843.7 | 5,789.3 → 4,545.6 | 517.0 → 517.2 |

The Linux CLI uses jemalloc. In a separate rotating comparison, four unchanged mixed scans per build gave medians of 849 ms with jemalloc and 1,249 ms with mimalloc 3.7.3. Disabling transparent huge pages for mimalloc reduced its median to 935 ms in a second comparison, against 850 ms for jemalloc. The library and other platforms keep their existing allocators.

On both reference projects, replacing one syntax record with invalid bytes led to an exact repair. Reports matched the original control during recovery and on the following scan. The regression suite also checks the newly local identities and receiver dispatch against full recomputation, plus dependency admission order at the file limit.

## Method and raw data

- [Before](linux-2026-12-24-before.json) used the locked release binary from [4015579](https://github.com/bureauofmissingtools/strato/commit/401557916b3fb0d54e40b45adb76faddb69e34b2). Its runner checkout includes the benchmark and documentation changes. [After](linux-2026-12-24-after.json) used [0d9716c](https://github.com/bureauofmissingtools/strato/commit/0d9716c90c5b9896ed2649b0f5811c5822d48e30). Both builds used Rust 1.100.1 on the same Ryzen 9 7950X3D Linux host with the same Python environment. Results measure these source builds before release version stamping.
- Each build ran once through [all workloads](README.md#run-and-compare) with `--suite all --samples 3 --warmups 1 --host linux-7950x3d`. Each of 30 workloads ran five fresh CLI processes per round, for 600 invocations per build including warm-ups. The aggregate adds the median time of each workload and mode once. Larger projects therefore contribute more time.
- The runner checked each report against the corresponding cache-disabled result. Input hashes and normalized report digests matched between builds. Only the CLI version was omitted from report comparisons.
