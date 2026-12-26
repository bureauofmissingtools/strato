# Fresh scans with system Python packages on Linux

[Strato 596437b](https://github.com/bureauofmissingtools/strato/commit/596437b00fae2ebbac9a8b78c7cb56c19d714205) with native profile-guided optimization (PGO) took **1.7% less time than async-doctor 0.2.4** across the pooled fresh scans on all 32 logical CPUs. That lead was within run-to-run variation. The first comparison favored Strato by 2.2% and the reverse-order confirmation favored async-doctor by 0.4%. The portable release and the eight-core configuration still trailed on aggregate fresh time.

## Full machine

The [combined results and samples](linux-2026-12-26-fresh-samples.csv) use the median of all eight timed observations for each project, summed over the 35 projects. The first five rounds and the three-round confirmation are also shown separately below. The system Python installation was available in every run.

| Phase | Native Strato | async-doctor | Time saved | Strato wins |
| --- | ---: | ---: | ---: | ---: |
| Fresh | 5.334 s | 5.426 s | 1.7% | 21/35 |
| Unchanged | 0.180 s | 0.479 s | 62.4% | 35/35 |
| Edited | 2.365 s | 5.249 s | 55.0% | 35/35 |

### First comparison

The [native measurements](linux-2026-12-26-fresh-native.csv) used one warm-up followed by five measured rounds with alternating order. Each row sums the median wall time for each of the 35 projects. System packages remained available in every phase.

| Phase | Native Strato | async-doctor | Time saved | Strato wins |
| --- | ---: | ---: | ---: | ---: |
| Fresh | 5.474 s | 5.596 s | 2.2% | 21/35 |
| Unchanged | 0.181 s | 0.484 s | 62.5% | 35/35 |
| Edited | 2.415 s | 5.385 s | 55.2% | 35/35 |

The sum of medians favored Strato by 122 ms. Summing raw fresh times separately in each round, Strato led in three rounds by 126, 149 and 234 ms. It trailed by 115 and 8 ms in the other two. The difference is too small to predict a win on every run.

- On the 25 projects excluded from PGO training, native Strato took 2.868 s fresh against 3.011 s.
- On the 21 projects where Strato actually followed installed dependency files, native Strato took 4.413 s fresh against 3.739 s. Gains on the other 14 projects offset that deficit. The same installed packages were available to all 35.
- The largest process high-water marks were 754 MiB for Strato and 430 MiB for async-doctor. All 630 native Strato reports matched their cache-disabled controls.

### Confirmation

A [second comparison](linux-2026-12-26-fresh-confirmation.csv) reversed the starting order and ran one warm-up and three measured rounds on the full machine. All 420 additional reports matched their controls.

| Phase | Native Strato | async-doctor | Strato wins |
| --- | ---: | ---: | ---: |
| Fresh | 5.248 s | 5.225 s | 21/35 |
| Unchanged | 0.181 s | 0.477 s | 35/35 |
| Edited | 2.330 s | 5.115 s | 35/35 |

On the 25 projects outside training, the confirmation also favored native Strato, at 2.797 s fresh against 2.898 s. The 21 projects that required installed dependency analysis again favored async-doctor, at 3.527 s against 4.307 s for Strato.

### Portable release

In a [separate full-machine comparison](linux-2026-12-26-fresh-portable.csv), the portable release won 21 of 35 fresh workloads but took **4.0% longer** in aggregate. It won all unchanged and edited workloads. This run alternated order for one warm-up and three measured rounds. All 420 Strato reports matched their controls. Compare each build with the async-doctor measurements taken alongside it.

| Phase | Portable Strato | async-doctor |
| --- | ---: | ---: |
| Fresh | 6.099 s | 5.864 s |
| Unchanged | 0.184 s | 0.493 s |
| Edited | 2.717 s | 5.633 s |

## Eight pinned cores

These runs used the same CPU set as the [previous comparison](performance-2026-12-26.md).

[Per-workload results](linux-2026-12-26-fresh-8.csv) cover 4,262 source files across 35 projects. Each cell sums the median wall time for each project. Lower is faster.

| Phase | Standard release | Native PGO | async-doctor | Release wins | Native wins |
| --- | ---: | ---: | ---: | ---: | ---: |
| Fresh | 6.401 s | 6.020 s | 5.618 s | 18/35 | 19/35 |
| Unchanged | 0.179 s | 0.174 s | 0.461 s | 34/35 | 34/35 |
| Edited | 2.211 s | 2.078 s | 5.435 s | 35/35 | 35/35 |

The release build won a majority of projects but took 14.0% longer in aggregate fresh. Profile guidance narrowed that gap to 7.2%. The geometric mean of project-level fresh time ratios was 0.918 for release and 0.865 for native PGO relative to async-doctor. That measure gives a small and a large project equal weight. The summed medians above remain the primary comparison.

On the 21 projects where Strato followed installed dependencies, the native fresh total was 4.882 s against 3.784 s. The largest remaining differences were stack-500 (+220 ms), JupyterHub (+166 ms), Tracecat (+139 ms) and HTTPX (+118 ms). The other 14 projects saved 696 ms. Across all 25 projects excluded from profile training the native build took 2.935 s fresh against 2.939 s, effectively a tie. The only unchanged loss was stack-500, with the native build taking 14.16 ms against 13.95 ms.

Peak RSS across phases reached 741 MiB for the native build and 415 MiB for async-doctor. A live Strato worker retains the ty database. Its high-water mark includes earlier phases, so the unchanged peak is neither current memory use nor the sum of worker and client RSS.

## Measurement details

- The machine ran x86-64 Linux on an AMD Ryzen 9 7950X3D, with Rust 1.100.1 and system Python 3.12.3. Both tools saw the same source inventory, edit and installed packages. Only static analysis ran on the pinned projects.
- Each round used a new temporary project, home and cache for each tool. Within a round we timed three CLI processes on the fresh project, the same tree, then a one-file edit. Timings include process startup and JSON output. OS page caches remained available.
- Strato ran `check . --output json` with the standard workload flags. async-doctor 0.2.4 ran `--json --include-non-production --python /usr/bin/python3 .`. The harness verified system mode, matching file counts and complete scans. The two analyzers have different detection coverage.
- The three-way comparison rotated invocation order on CPUs 0–7 with one warm-up and three measured rounds. All 840 Strato reports, including warm-ups, matched the corresponding cache-disabled reference hash. Some independent build and validation work ran on the other CPU group.
- The native build used [ten training workloads](train.py) with their original and edited sources. [Build instructions](README.md#profile-guided-linux-build) reproduce host tuning. This is a separate binary from the portable release.

## Comparison with the previous Strato build

[Per-workload medians and peak memory](linux-2026-12-26-fresh-release.csv) come from the standard locked Cargo release profile. The previous binary had the analyzer from [94faca4](https://github.com/bureauofmissingtools/strato/commit/94faca42ea9c981f7aad3c94431ea2ea9fe8da1a). The candidate used [596437b](https://github.com/bureauofmissingtools/strato/commit/596437b00fae2ebbac9a8b78c7cb56c19d714205). Each cell sums 35 per-project medians in seconds.

| Cache mode | Build | Fresh | Unchanged | Edited | Uncached | Edited uncached |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Defaults | Previous | 11.213 | 0.205 | 3.104 | 10.474 | 10.412 |
| Defaults | Candidate | 7.672 | 0.207 | 2.620 | 7.637 | 7.667 |
| Explicit | Previous | 9.364 | 0.227 | 2.592 | 8.698 | 8.713 |
| Explicit | Candidate | 6.462 | 0.229 | 2.201 | 6.327 | 6.297 |

Fresh totals fell 31.6% and 31.0%. Edited totals fell 15.6% and 15.1%. Unchanged totals rose 2.4 ms and 1.9 ms across 35 projects. The largest process high-water mark fell from 762 to 737 MiB. All 70 comparisons matched the previous reports. None of the 350 phase comparisons crossed both slowdown thresholds of 15% and 10 ms.

The two suites ran concurrently on separate CPU sets and in separate socket namespaces. Defaults used CPUs 8–15. Explicit caching used CPUs 0–7. Some compilation and pilot work ran on other logical CPUs during this comparison. Compare the two builds within each row pair. Absolute times vary between CPU groups.

```bash
python3 benchmark/run.py --suite all --fetch --defaults --warmups 1 --samples 3 \
    --binary "$candidate" --compare-binary "$previous" --output defaults.json
python3 benchmark/run.py --suite all --fetch --warmups 1 --samples 3 \
    --binary "$candidate" --compare-binary "$previous" --output explicit.json
```

## What changed

- On projects where the source snapshot accounts for all possible PEP 723 scripts and has no script markers, Strato skips collecting unused ty lint diagnostics. The resolver still sees the full project. Changing script status invalidates reuse.
- While first-party results arrive, a bounded worker pool runs type queries for likely installed dependencies. Those results inform scheduling. The ordered traversal still checks resolver roots, syntax, rules, membership and the 48-file and 2 MiB limits. It discards prepared rows when the predicted membership differs. Final dispatch uses the complete admitted set.
- Tracked queries share member tables and qualified definition targets across call sites. The graph builder reuses caller identities and external alias lookups. It retains per-call guards and callback handling.

Both the standard release and native profile-guided build passed all 35 accuracy scenarios. The runtime probes had no unexpected differences. The existing A61 limitation remains for a callback retrieved from a mutable container. Matching the reference build establishes consistency on these inputs and does not establish perfect detection on arbitrary Python code.
