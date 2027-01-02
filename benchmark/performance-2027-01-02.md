# Large-project performance on Linux

Revalidating PostHog’s two script environments cut the unchanged check from
19.29 seconds to 299 ms with CLI defaults. The edited check fell from 19.14
to 6.08 seconds. Peak memory fell from 10.59 to 8.12 GiB. All seven SaaS
projects used less peak memory in both modes.

We compared [a96e897](https://github.com/bureauofmissingtools/strato/commit/a96e897c29a148bd939fbf08a249a0de21505c09) with [fb82eb7](https://github.com/bureauofmissingtools/strato/commit/fb82eb78511518c13491c4c66cdb291b571193ba) on 2 January 2027. Both builds analyzed the same 52 pinned Python projects and seven controlled workloads. All benchmark reports agreed across builds and with the uncached controls.

## PostHog

First paired round, baseline → candidate. Times are milliseconds. The 18,057-source workload includes a shared ClickHouse connection edit.

| Cache mode | Fresh | Unchanged | Edited | Peak MiB |
|---|---:|---:|---:|---:|
| Defaults | 16,442.0 → 13,420.5 | 19,291.4 → 299.3 | 19,140.3 → 6,079.4 | 10,846.8 → 8,318.1 |
| Explicit | 15,855.5 → 13,425.1 | 18,992.3 → 420.7 | 19,123.7 → 5,747.9 | 10,886.9 → 8,427.0 |

### Repeated PostHog edits

We ran two additional fresh, unchanged and edited sequences per mode.
The candidate medians over all three sequences include the first paired
round. In the last session we reverted and reapplied the same edit twice,
then checked again without changes. Each response matched the corresponding
uncached report. We checked the worker PID throughout each sequence.

| Cache mode | Fresh ms | Unchanged ms | Edited ms | Peak after first edit, MiB | Peak after fifth change, MiB |
|---|---:|---:|---:|---:|---:|
| Defaults | 13,420.5 | 278.2 | 5,577.3 | 8,316.5 | 8,418.2 |
| Explicit | 14,011.7 | 412.2 | 5,772.7 | 8,428.5 | 8,560.8 |

[Additional measurements](linux-2027-01-02-edits.csv) include current and
peak worker RSS from Linux `/proc` after each response. The short sequence
checks repeated invalidation. It cannot establish a long-term memory bound.

## Other large projects

CLI defaults, first paired round. Times are in milliseconds and memory is in MiB.

| Workload | Fresh | Unchanged | Edited | Peak MiB |
|---|---:|---:|---:|---:|
| agenta | 1,155.6 → 1,018.2 | 27.0 → 16.7 | 441.5 → 332.7 | 890.5 → 737.7 |
| autogpt | 2,893.2 → 2,780.8 | 48.4 → 35.8 | 1,423.9 → 1,175.5 | 2,101.6 → 1,737.9 |
| homeassistant | 5,606.6 → 5,467.7 | 148.9 → 104.4 | 2,764.2 → 2,377.5 | 3,864.7 → 3,175.1 |
| jamaibase | 323.5 → 311.4 | 7.1 → 7.0 | 93.9 → 85.9 | 265.4 → 247.8 |
| litellm | 1,350.3 → 1,203.7 | 27.7 → 17.4 | 667.2 → 560.1 | 763.5 → 660.7 |
| onyx | 2,251.2 → 2,068.2 | 39.7 → 26.3 | 838.0 → 661.8 | 1,721.9 → 1,413.4 |
| polar | 1,179.3 → 1,093.4 | 27.1 → 17.8 | 446.8 → 344.3 | 884.5 → 746.3 |
| skyvern | 3,687.8 → 3,145.1 | 38.0 → 26.2 | 1,281.9 → 1,049.2 | 2,211.6 → 1,899.5 |
| sqlalchemy | 569.5 → 513.2 | 8.7 → 8.0 | 180.1 → 177.1 | 566.8 → 539.8 |
| stack-500 | 744.6 → 705.0 | 14.4 → 9.8 | 197.7 → 158.5 | 614.6 → 544.5 |

## Global checks

The [per-workload rule](README.md#how-ci-decides) compares each phase in each mode. A regression requires increases above both 15% and 10 ms in the same phase on confirmation. Neither mode showed a confirmed regression across the 590 phase comparisons.
The Redis edited uncached repeat took 229.1 → 229.6 ms with defaults.
The Distributed fresh repeat took 589.3 → 594.9 ms with the explicit cache.

Peak RSS fell on 54 of 59 workloads with defaults and 52 of 59 with explicit caching.
Among the 52 external projects it fell on 52 and 50 respectively. The median
paired reduction across the seven SaaS projects was 17.2% with defaults and
15.8% with explicit caching. No increase exceeded 1 MiB.

For the [35 workloads in the earlier memory comparison](inference-2026-12-26.md),
the maximum default peak fell from 614.6 to 544.5 MiB on stack-500. That still
exceeds the historical async-doctor peak of 416.3 MiB. We did not rerun
async-doctor. The regression rule has no absolute memory cap.

The earlier advisory targets (BUE-316) called for every workload below 1,000 / 250 / 500 ms fresh, unchanged and edited. The tighter goal was at least 90% below 500 / 100 / 200 ms on all three phases, both overall and for external projects alone. That requires at least 54 of 59 and 47 of 52. The original proposal covered 30 workloads. Here each count uses the first paired round on the expanded suite.

| Mode | Standard, all | Tighter, all | Tighter, external |
|---|---:|---:|---:|
| Defaults | 50 → 51 of 59 | 42 → 42 of 59 | 36 → 36 of 52 |
| Explicit | 50 → 51 of 59 | 42 → 42 of 59 | 36 → 36 of 52 |

Both builds met the standard goal on the [original 30 workload names](performance-2026-12-25.md)
with current pins in each mode. Both cleared the 90% target on that set,
with 28 of 30 overall and 22 of 23 external projects.

The expanded suite misses both targets. In both modes, Agenta and Polar
exceeded the standard fresh limit. AutoGPT, Home Assistant, LiteLLM, Onyx
and Skyvern exceeded the fresh and edited limits. PostHog exceeded all
three. The full CSV includes every project, including those near a cutoff.

## What changed

PostHog has two files with inline Python environment declarations (PEP 723),
`review_pr.py` and `review_local.py` under `products/stamphog/packages/pr-approval-agent/`.
One such file used to disable response reuse for the whole tree. A repeat also
constructed a new project and released the previous one. The script index
now tracks actual script tags, their paths and contents. Strato compares the
resolver's ordered script membership and revalidates external inputs before
reuse. An incomplete inventory or ambiguous include pattern keeps the full
index. A changed environment still forces a rebuild.

For large trees the worker overlaps source discovery and external validation.
It checks the bytes even when timestamps match. On an edit it can reuse clean
syntax for identical files in the same tracked project. Grouped output skips
copies of call expressions needed only for expanded JSON. Explicit syntax
cache entries are still checked on disk.

A separate instrumented baseline run put PostHog at 1,749 MiB resident
after parsing, 9,367 MiB after initial semantic collection and 10,590 MiB
after dependency processing. Initial collection alone took 9.4 seconds.
These are snapshots from the diagnostic build. The tables use uninstrumented
release builds.

Parsed trees remained resident while dispatch copied call data. Dependency enrollment also normalized calls
that a second pass would replace. Strato now finishes comment queries before
releasing reloadable trees and frees superseded calls before making the final
dispatch copies. It preserves original coverage, modeled APIs and fallback
data for rows that may need another query. Graph construction consumes the
same semantic results. Large temporary tables are reclaimed while the report
is prepared.

The report path uses compact module IDs and bit sets for import traversal.
It indexes locations only in files reachable on potential blocking paths,
including callback and stub origins. Blocking propagation still uses Tarjan's
algorithm. The public graph API retains its separate structural components,
and impact analysis retains its complete declaration index.

## Remaining cost

Even the candidate's uncached default PostHog scan reached 7,131 MiB.
Discarding the live worker cannot eliminate that cost. A syntax-only rewrite
would lose type-directed call resolution. The current design retains ty and
recomputes global receiver dispatch, graph construction and reporting after
edits. Avoiding those costs would require tracking dependencies of those
stages, including edits that change the target of an unchanged caller.
A changed-file-only scan would miss those effects.

## Validation and reproduction

The two release builds use the locked dependencies on the same Linux
Ryzen 9 7950X3D workstation, pinned to logical CPUs 0–7. The full comparison
uses one measured round per build and mode with no warm-up. Each suspected
slowdown triggers five additional rounds per build in reverse order.
The [phase table](linux-2027-01-02.csv) records the first pair and any
confirmation separately. Treat small differences as noisy. Peak RSS is
the largest per-process value across the five phases, in KiB in the CSV.
It does not sum processes or measure idle memory.

All 75 expanded accuracy reports were byte-identical to the baseline. Both
builds found all 498 reviewed paths, kept the 192 quiet scopes clear and
reported the same 62,470 unresolved async call positions. Python 3.14 parsed
all files for scoring. Strato targeted Python 3.12. No external project was
installed, imported or executed.

With the baseline executable at `$BASE` and the candidate in `target/release`,
run the following from the candidate checkout.

```sh
taskset -c 0-7 python3.12 benchmark/run.py --suite all --fetch --defaults \
    --compare-binary "$BASE" --samples 1 --warmups 0 --output benchmark/results/defaults.json
taskset -c 0-7 python3.12 benchmark/run.py --suite all --fetch \
    --compare-binary "$BASE" --samples 1 --warmups 0 --output benchmark/results/explicit.json
python3.14 tests/accuracy/check.py target/release/strato --fetch \
    --metrics benchmark/results/accuracy.json --audit-dir benchmark/results/accuracy-audit
```
