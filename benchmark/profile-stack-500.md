# Where the mixed 500-file scan spends its time

**Start with dependency analysis, worker scheduling and teardown. Keep the syntax cache opt-in.** The unchanged scan hit every syntax record. It still collected semantic facts 1,098 times and rebuilt the call graph. Even eliminating the entire 29 ms parsing and cache phase would barely affect the gap.

On 2026-12-24 the unmodified release took 1,724 ms fresh, 1,721 ms unchanged and 1,725 ms edited on the reference Linux workstation. The fresh scan met the 5 s target. Reaching the other targets requires cutting about **1,221 ms unchanged** and **725 ms edited**. These are fresh CLI processes with the same 500 Python sources and one stub as the [original benchmark](README.md#initial-reference-run).

## Wall time and CPU samples

The following medians come from separate instrumented runs. Host load varied, so use the unmodified release for end-to-end comparisons. The proportions refer to the 1,985 ms instrumented unchanged median.

| Phase | Unchanged | Edited | Unchanged share |
| --- | ---: | ---: | ---: |
| Installed dependencies, including finalization | 905 ms | 839 ms | 46% |
| Initial project semantics, dispatch and normalization | 532 ms | 510 ms | 27% |
| Release the ty facade and its database | 255 ms | 265 ms | 13% |
| Build the report and trace explanations | 78 ms | 81 ms | 4% |
| Build the graph | 60 ms | 61 ms | 3% |
| Initialize the project, parse and handle syntax cache | 29 ms | 29 ms | 1.5% |
| Discovery, including source hashing | 11 ms | 11 ms | 0.6% |
| SCC propagation | 7 ms | 7 ms | 0.4% |
| **Whole process, including remaining setup and cleanup** | **1,985 ms** | **1,905 ms** | **100%** |

[Dependency loading](../crates/strato_core/src/dependencies.rs) has two distinct costs.

1. Project semantic collection visits **501 files**. The loader then processes **48 more files serially** as it discovers new call targets. Semantic collection for those files alone took 629 ms. The largest contributors were cryptography (254 ms), Click (158 ms) and Jinja2 (118 ms).
2. With the selected implementations enrolled, `finalize` calls `project_semantics` again. That recollects **all 549 files** against the same run-local database. The parallel pass took 168 ms and receiver dispatch took another 26 ms. File handling, syntax work and merging account for most of the remainder.

On the first parallel pass, the busiest of 16 workers spent a median 488 ms inside file collectors. The least busy spent 99 ms or less in two of the three scans. The same worker handled Redis's large command, client and cluster modules in every scan. The coordinator waits for the last worker.

I sampled CPU stacks separately with gperftools 2.15 at a requested 400 Hz. The host disallowed kernel perf events. Of 1,434 unchanged and 1,455 cache-disabled samples, **79.1% and 78.6%** included `semantic_facts_in_file`. On the unchanged scan, 32.6% included type inference in `infer_region`, 24.0% included Strato's `reference` resolver, 21.2% included member lookup and 14.6% included `unreachable_ranges`. These percentages overlap and describe CPU activity inside the workers. Only three unchanged samples included SCC propagation.

## Why a full cache hit saves so little

[The parser](../crates/strato_core/src/parser.rs) reuses Strato declarations and call-site syntax. The [adapter](../crates/strato_ty_adapter/src/facade.rs) still loads a Ruff module for current syntax errors. With caching disabled that load happens during extraction. With a hit, it moves to the syntax-error query. Project semantics, dependency enrollment, graph building and reporting still run.

| Median work summed across files | Mixed unchanged | Mixed cache disabled | Shared unchanged | Shared cache disabled |
| --- | ---: | ---: | ---: | ---: |
| Source hashing | 2.4 ms | 2.5 ms | 0.1 ms | 0.1 ms |
| Lookup including validation and decoding | 88.4 ms | — | 15.1 ms | — |
| Syntax extraction including first module load on misses | — | 191.7 ms | — | 6.9 ms |
| Current syntax-error query | 152.3 ms | 0.4 ms | 4.7 ms | 0.2 ms |
| **Observed wall time for the entire parse phase** | **29.3 ms** | **25.1 ms** | **8.0 ms** | **7.0 ms** |

The mixed cache held 7,211,817 bytes. Across workers, file reads took 34.9 ms, checksum calculations 3.1 ms and JSON decoding 41.3 ms on the unchanged scan. These overlap in wall time. Source hashing runs in both modes. The edited case reused 500 entries and extracted one. Corrupting the retry helper's record also gave 500 hits, one exact repair and 501 hits on the next scan. The shared case went from 500 to 499 hits and back. Every phase and recovery probe matched the appropriate uncached report, including all 499 shared interventions.

Leave caching off by default. Enable it for a workload only after repeated same-host measurements show a benefit beyond the spread of its own cache-disabled controls. The [initial seven rounds](reference.json) found 1,691 vs 1,716 ms unchanged and 1,702 vs 1,695 ms edited. Small differences changed direction across runs.

## A benchmark variable worth controlling

The wheels pin the project sources. The resolver also found 48 files (883,188 bytes) under the host's Python distribution directories. The [sample data](profile-stack-500.json) lists the selected files, package versions and a digest of their contents. Clearing shell environment variables alone left those imports available.

I repeated the unchanged release scan with an empty local Python 3.12 virtual environment. After one coverage scan in each environment, the three-run median fell from 1,995 to 991 ms. Both reported 33 paths, but warnings rose from 308 to 345 and unresolved calls from 9,022 to 9,122. **This changes coverage and cannot count as a speedup.** The difference includes changes in type resolution as well as dependency loading. Pin the resolver environment for future comparisons and retain the empty environment as a separately labeled diagnostic control.

## A plan for the two latency targets

Use the current CLI contract for both targets. Unchanged and edited checks each start a new process. A one-file edit saves only one fewer syntax extraction than an unchanged scan. A change that only helps unchanged projects needs a separate explanation of what it safely reuses.

### 1. Balance work and measure teardown costs — [BUE-301](https://linear.app/missing-tools/issue/BUE-301)

[The worker loop](../crates/strato_ty_adapter/src/parallel.rs) assigns contiguous chunks of the sorted file list. Large Redis modules land on the same worker. Start by scheduling the largest files first using the byte counts already available in the snapshot. Give workers more files as they finish. Retain indexed results in manifest order, the existing stack size, panic handling and fallback if a thread fails.

I tested this in a disposable build with a shared queue ordered by file size. I also tested jemalloc 5.3.0, loaded only into the child process, to distinguish allocation costs from scheduling. Four measured unchanged runs per variant followed one warm-up each, rotating the order. All reports matched. Times are median milliseconds in this experiment only.

| Variant | Initial parallel pass | Parallel pass during finalization | Drop ty | Whole CLI |
| --- | ---: | ---: | ---: | ---: |
| Current scheduling and allocator | 475 | 154 | 241 | 1,902 |
| Balanced scheduling | 273 | 103 | 266 | 1,689 |
| jemalloc | 423 | 153 | 101 | 1,579 |
| Both | 269 | 101 | 111 | 1,451 |

The combination was 24% faster in this trial. Balancing alone raised process CPU time from 6.63 to 7.24 seconds. Repeat with small projects and 2, 4, 8 and 16 workers. Measure peak memory and CPU as well as latency. On the uninstrumented binary, a separate four-pair test reduced median time from 1,844 to 1,644 ms with jemalloc. Test allocation reduction and supported-platform behavior before adopting an allocator. These trials used a shared host with variable load. They establish candidates for further testing. The savings overlap.

### 2. Remove repeated dependency work — [BUE-302](https://linear.app/missing-tools/issue/BUE-302)

This is the highest priority for the **under 1 s edited** target. Start by counting how many initial targets and dispatch sites actually change when each dependency joins the project.

1. Separate candidate discovery from resolving final identities. Keep the existing sorted admission order, the 48-file and 2 MiB limits, root checks, package rules, stub pairing and warnings. A new candidate can sort ahead of a previously queued one. A parallel batch must not change which files fit the budget.
2. Prepare independent source and syntax work concurrently. Measure the serial semantic walk separately. Prototype collecting dependency candidates from a stable snapshot, then reconciling newly local definitions and dispatch at the end. Keep the current path as an oracle during development.
3. Retain pre-dispatch facts for this invocation. Reuse them only where enrollment cannot affect identity. Revisit affected calls, aliases, decorators and receiver evidence. Rebuild cross-file dispatch from the complete set. [Definition keys](../crates/strato_ty_adapter/src/identity.rs) depend on project membership, so simply deleting the second pass would be unsound. Preserve public API overrides, trusted effects and first-party coverage.

With both prototypes the dependency phase still took about 805 ms. From 1,451 ms, reducing it to roughly 300 ms would leave about 946 ms if other work held steady. Use this as an experimental budget. Verify the edited median directly.

### 3. Reduce the remaining semantic and reporting work — [BUE-303](https://linear.app/missing-tools/issue/BUE-303)

Even removing all 805 ms in that calculation would leave about 646 ms. The **under 500 ms unchanged** target needs a second source of savings.

- Count repeated [call target, signature and argument queries](../crates/strato_ty_adapter/src/facade/execution.rs) by file, expression range, operation and evaluation context. Reuse resolution within one immutable project snapshot where identities agree. Profile first-use type inference separately from repeated lookups. Count the cases before adding another cache on top of Salsa.
- Reprofile after the dependency changes. Reduce repeated string, path and location allocation in semantic conversion and graph construction. Measure reporting context construction separately from [explanation traversal](../crates/strato_core/src/reporter.rs). Preserve Tarjan propagation, shortest paths, unknown-call handling and deterministic ordering.
- Use a working budget of 150 ms for initial semantics, 100 ms for dependency handling, 50 ms for ty teardown, 90 ms for graph construction, propagation and reporting, and 80 ms for everything else. That totals 470 ms. If measured lower bounds exceed it, document the gap and revisit the architecture explicitly. Keep Ruff modules, Salsa, semantic facts, graph state and reports run-local.

### Acceptance checks

Keep the fresh median below 5 s throughout. For each isolated change and the combination, compare seven or more samples per phase on the same host, then repeat in reverse build order. Compare both cache-disabled controls. Require matching full report hashes for the same sources and environment, identical dependency selection and coverage, 499 expanded interventions, and one 800-path group. Review raw spread, CPU and peak RSS on small and mixed projects. Run the [regression suite](../docs/book/src/appendix-e-repository-structure-implementation-plan.md) and all 30 benchmark cases before accepting a change. Set CI allowances separately after measuring runner variance.

## How to repeat the comparison

Use the [benchmark instructions](README.md) to fetch the pinned wheels. On a quiet host, build the locked release and run both 500-source cases against the same checkout and machine.

```sh
cargo build --release --locked -p strato_cli
python3 benchmark/run.py --suite reference --fetch --samples 7 \
    --host my-workstation --output benchmark/results/before.json
# Rebuild after one change, then repeat without fetching.
cargo build --release --locked -p strato_cli
python3 benchmark/run.py --suite reference --samples 7 \
    --host my-workstation --compare benchmark/results/before.json \
    --output benchmark/results/after.json
```

The runner measures the unmodified CLI end to end. The [profile data](profile-stack-500.json) also contains measurements from a disposable copy instrumented for this experiment. These extra timers are absent from the shipping binary.

- **Control.** Linux on a Ryzen 9 7950X3D, Rust 1.100.1, revision [4015579](https://github.com/bureauofmissingtools/strato/commit/401557916b3fb0d54e40b45adb76faddb69e34b2), Python target 3.12. One warm-up and three measured rounds per case, alternating the cache-enabled and disabled blocks. Compare the distributions with the [initial seven rounds](reference.json).
- **Wall time.** In a symbol-preserving release build, take successive monotonic timestamps in [prepare_project and with_analysis](../crates/strato_core/src/lib.rs), including the drop of the facade. Split [project_semantics](../crates/strato_ty_adapter/src/facade.rs) around the parallel file pass and receiver dispatch. The report timer includes tracing explanations. Whole-process timing includes startup, JSON output and exit.
- **Overlapping work.** Time individual calls inside [discovery](../crates/strato_core/src/discovery.rs), [the parser](../crates/strato_core/src/parser.rs) and [cache storage](../crates/strato_cache/src/storage.rs). Sum worker intervals only to compare work. They include waits, and file operations overlap. Reading, digest verification and JSON decoding sit inside lookup. The manifest contributes one extra cache read on a warm run. Time each file's semantic collector, including reachability and the body walk, and group by worker. Nested timings and separately computed medians do not add up to wall time.
- **Validity.** Compare both source states with their original report hashes and coverage inventories. Change one payload byte in the cached retry module, verify an exact repair, then scan it again. Damage and recovery are separate probes excluded from timing distributions.
