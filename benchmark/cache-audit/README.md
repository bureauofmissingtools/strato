# Why a 100% syntax hit rate barely changes Strato 0.5.0 latency

**Loading the syntax cache costs more than repeating the traversal it saves.** On the mixed project, every unchanged scan reused 501 of 501 syntax records. A single edit reused 500. Neither case skipped the work that dominates latency. Project semantics and installed dependencies took about 79% of the instrumented warm process. Giving the parser already-decoded records reduced parser time by only 2.8 ms versus normal hits. The released CLI needs to save more than 360 ms to get below 500 ms on this host.

[Investigation BUE-311](https://linear.app/missing-tools/issue/BUE-311) · 2026-12-24 · [Release source](https://github.com/bureauofmissingtools/strato/commit/5f413e05ea06588d226ba1ed950a7a3d248e1630) · [Measurements](measurements.json)

## Does enabling the cache help?

The control is the same executable on the same bytes with `--no-cache`. A fresh cache-enabled run also writes hundreds of records. Comparing only fresh versus warm would credit the cache for avoiding its own population cost.

| Published Linux wheel, wall ms | Enabled | Disabled | Paired difference | Middle 50% of differences | Enabled faster |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mixed, unchanged | 860.3 | 863.1 | -2.8 | -16.2 to +6.7 | 8/16 |
| Mixed, edited | 934.6 | 949.0 | -11.4 | -63.1 to +15.6 | 10/16 |
| Shared, unchanged | 52.6 | 51.4 | +1.5 | -0.3 to +2.9 | 5/16 |
| Shared, edited | 55.3 | 53.3 | +1.4 | +0.6 to +2.2 | 3/16 |

Each row uses 16 pairs after two warm-up pairs, with order alternated and the cache present for both commands. Edits alternate between the two benchmark source states. Each invocation starts a fresh process. The enabled and disabled columns are medians. The paired difference is the median of enabled time minus disabled time within each pair. Negative favors the cache. The middle 50% describes the observed spread. The host is a 16-core Ryzen 9 7950X3D with 32 logical CPUs running Linux. The filesystem page cache was left intact.

**The unchanged mixed result was a tie on wins.** With a 2.8 ms median advantage inside a 22.9 ms interquartile range, the paired data give little evidence of a repeatable gain. Background work resumed during some launches, especially the edited mixed pairs. Compare only within a pair. On the shared project, the cache used more CPU time in all 32 measured pairs, with a median penalty of 13 ms in both modes.

The earlier **30-workload release verification** provides a second check. With three measured rounds per project, unchanged caching won 11 of 30 comparisons. The sum of medians was 6,500 ms enabled versus 6,519 ms disabled (0.3% faster), while the median per-project change was 0.58% slower. Edits won 17 of 30, totaling 6,524 versus 6,537 ms. Empty-cache runs took 6,595 ms in total. Small differences changed direction between workloads and runs.

## What a hit buys

The benchmark explicitly opts in with `[tool.strato] cache_enabled = true`. The [default](../../crates/strato_core/src/types.rs#L92) is off. `--no-cache` overrides the configuration and [diff](../../crates/strato_cli/src/diff.rs#L87) forces it off. These measurements apply to fresh processes running `strato check . --output json`.

1. [Discovery](../../crates/strato_core/src/discovery.rs#L60) walks the project and reads and hashes each source and stub in both modes. The discovery artifact type has no production reuse path here. A timestamp shortcut would miss the equal-size edit tested below.
2. [The parser](../../crates/strato_core/src/parser.rs#L60) sets up a new ty project from the snapshot before opening the manifest. Format version 5, the Strato version and target Python version must match. Syntax entries use the absolute path and source digest. Moving a checkout changes its keys. Record validation checks the payload checksum, artifact type, source hash, path and source/stub kind.
3. A hit supplies Strato's declarations, lexical call sites and context. Each project file still goes through [the current syntax-error query](../../crates/strato_ty_adapter/src/facade.rs#L203). Without a hit the first Ruff module load happens during extraction. With a hit it moves to that error query. Subsequent requests can share the module within the process. Counting every module request as a new parse would overstate the cost.
4. [Project analysis](../../crates/strato_core/src/lib.rs#L294) collects semantic facts for the entire project. The [ordered dependency walk](../../crates/strato_core/src/dependencies.rs#L185) discovers installed files through resolved calls. These files enter through [enrollment](../../crates/strato_ty_adapter/src/facade/enrollment.rs#L110), outside the disk cache. Enrollment can reuse raw facts **within this invocation**. It rechecks affected files and resolves dispatch against the final membership. The next CLI invocation starts again.
5. Coverage, the transitive call graph, SCC propagation, filtering and reporting still run. No Ruff module, ty database, semantic fact, graph, propagation result or diagnostic is restored from disk.

## Disk traffic

On the published binary, Linux `strace -f -e trace=%file` counted these operations beneath the mixed project's cache directory. The source count covers project files only. Timing samples exclude tracing.

| Operation | Disabled | Unchanged | One edit |
| --- | ---: | ---: | ---: |
| Project source and stub opens | 501 | 501 | 501 |
| Cache record opens including manifest | 0 | 502 | 501 |
| Ownership marker opens | 0 | 502 | 503 |
| Cache path statx calls with `.strato_cache/` in the path | 0 | 1,506 | 1,507 |
| Atomic record and manifest replacements | 0 | 0 | 2 |

[Storage](../../crates/strato_cache/src/storage.rs#L55) checks the namespace, ancestors and ownership for each read. Each `.bin` contains a header, a SHA-256 checksum and JSON. On this run, 5,586,895 source bytes produced 7,211,833 cache bytes. Of 7,137,154 bytes in syntax records, about 4,587,810 (64%) represent call sites, 1,083,551 functions and 780,937 imports. Section sizes use compact JSON re-encoding. Absolute paths affect these sizes. Call sites contribute to [coverage](../../crates/strato_core/src/coverage.rs#L217), so removing them wholesale risks changing the report. A separate copy of raw decorators (about 97 KB) is discarded on a hit.

## Where the time goes

The table gives wall medians in ms for the **instrumented** mixed scan, seven measured rounds after a warm-up. The warm process median was 882.5 ms. Fresh means empty Strato cache. Disabled uses original sources. These phases omit process startup, some configuration, output encoding and cleanup. Phase medians need not sum to the median process time.

| Phase | Fresh | Unchanged | Edited | Disabled |
| --- | ---: | ---: | ---: | ---: |
| Discovery and overrides from CLI options | 11.5 | 11.7 | 11.5 | 11.5 |
| Snapshot, syntax and cache | 23.7 | 15.3 | 15.8 | 13.4 |
| Project semantics, dispatch and normalization | 254.0 | 255.2 | 260.4 | 255.8 |
| Installed dependencies and finalization | 433.8 | 442.6 | 437.6 | 429.8 |
| Warnings and coverage | 4.0 | 4.2 | 4.0 | 4.0 |
| Call graph | 41.2 | 40.2 | 40.3 | 40.1 |
| SCC propagation | 6.0 | 5.7 | 5.8 | 5.7 |
| Report construction | 34.2 | 33.1 | 32.6 | 32.8 |

- Project file collection alone took 221.1 ms on a warm run. The initial pass visited 501 files. All 48 admitted installed files needed a first collection. Enrollment retained 513 of the final 549 files and re-queried 36, for 585 file collections even with a perfect syntax hit rate.
- Of the 442.6 ms dependency phase, the ordered walk took 371.0 ms. Admission, source, syntax and error handling summed to 2.6 ms, reference preparation to 144.9 ms and semantic collection to 221.1 ms. The coordinator admits one file at a time, with parallel resolution inside large files. The remaining phase time includes re-querying affected files (30.6 ms including retention checks), receiver dispatch and merging. Merely extending syntax hits to installed files would save little.
- Releasing the ty facade took 95.9 ms concurrently with later work. Adding that time to the table would double-count overlap.

### What extraction actually costs

These are medians of **summed elapsed time across file workers**. Nested measurements overlap and workers run in parallel. Use them to identify the work that changes. Wall-time savings must be measured separately.

| Operation, mixed project | Unchanged ms | Disabled ms |
| --- | ---: | ---: |
| Read source contents | 5.6 | 5.5 |
| Hash source contents | 2.4 | 2.4 |
| Per-file cache lookup and validation | 40.7 | 0 |
| Ruff module load during extraction | 0 | 74.1 |
| Remaining Strato extraction and conversion | 0 | 10.8 |
| Ruff module load during syntax-error queries | 67.6 | 0.3 |

Across storage loads including the manifest, namespace validation took 6.6 ms, reads 9.5 ms, checksum verification 3.2 ms and JSON decoding 19.6 ms. **Decoding alone cost more worker time than the traversal it replaced.** On the shared project, per-file lookup cost 14.8 ms to avoid 0.5 ms of Strato extraction. Its 500 small files produced 38,361 bytes of source and 521,082 bytes of cache.

### What if reading and decoding records were free?

The probe validates and decodes the complete warm cache **before starting the parse timer**. Each worker takes a ready record once. A fresh ty project, file mapping, Ruff queries and downstream analysis still run. The control includes prepayment in process time. Compare only the parser timer. It estimates the opportunity at this boundary, with some residual synchronization and allocation effects.

| Parser wall ms | Disk hit | Disabled | Records ready |
| --- | ---: | ---: | ---: |
| Mixed | 15.3 | 13.4 | 12.5 |
| Shared | 9.3 | 7.9 | 8.0 |

The disk-hit parser was slower than the disabled parser in **all seven rounds on both projects**. On mixed, the penalty ranged from 1.4 to 2.4 ms. Prepaying records saved 2.3 to 3.4 ms relative to the disk-hit parser. Those differences were far smaller than the variation in downstream analysis.

Even deleting the entire mixed parser phase would remove only 1.7% of the measured warm runtime. Some of that work would move to semantic analysis because [its collector also loads the module](../../crates/strato_ty_adapter/src/facade.rs#L239).

## Invalidation and correctness

I ran 20 states on each reference project. All 40 matched a separate `--no-cache` invocation, including the exit code and complete JSON. The mutation tests exercised report changes in addition to cache counters.

| Change on the mixed project | Hits | Syntax records written |
| --- | ---: | ---: |
| Default configuration | 0 | 0 |
| First enabled scan | 0 | 501 |
| Unchanged, timestamp only, or severity only | 501 | 0 |
| Missing or damaged record | 500 | 1 |
| Same-length edit preserving mtime, or revert | 500 | 1 |
| Remove the blocking call, introduce a syntax error, or repair it | 500 | 1 |
| Repeat with the blocker gone or the syntax error present | 501 | 0 |
| Add a file, then rename it (each step) | 501 of 502 | 1 |
| Delete the renamed file | 501 | 0 |
| Damaged manifest or changed Python target | 0 | 501 |
| Repeat on the new Python target | 501 | 0 |

Removing the shared `time.sleep` reduced the reported paths. The syntax error increased the warning count, even when the next scan hit every record. After source repair the complete original report returned. A damaged artifact was restored byte for byte. The timestamp and severity changes left the manifest timestamp untouched.

**Disk growth is a separate issue.** Both projects retained two unreferenced records after the add, rename and delete sequence. Old path keys disappear from the manifest, but their files stay in the namespace. Repeated edits to one unchanged path replace its record. Pruning needs to account for concurrent readers and publishers and stay within the owned namespace.

## Where to spend engineering time

1. **For the fresh-process target, tackle the ordered dependency walk and project semantics together.** Start with [BUE-309](https://linear.app/missing-tools/issue/BUE-309). Profile the cost of resolving references versus consuming them for each admitted dependency. Try parallel work on immutable inputs, committing results only in the existing order. Revalidate negative membership decisions when files become local. Retain the 48-file and 2 MiB budgets, full receiver dispatch, conservative unknown-call handling and deterministic output. Check exact admitted file identities, warnings, unresolved calls and diagnostics against the controls. Suppressing installed dependencies changes coverage.
2. **For much faster repeated checking, evaluate a separate long-lived session.** A process could keep ty's query database in memory and apply tracked changes. First prove a no-change second check can reuse expensive queries. Then test helper and stub changes, file additions and removals, import shadowing, environment and package changes, source roots, configuration and overrides against clean CLI reports. Rebuild on uncertain invalidation and measure memory growth. This changes the lifetime of the analyzer. Report its latency separately from the 500 ms fresh-process target. Keep cross-run persistence limited to Strato-owned syntax and discovery data.
3. **Keep the disk cache opt-in.** If reducing disk overhead is worthwhile, test a smaller representation with fewer allocations and fewer file opens, then a safe way to reuse namespace validation. Preserve symlink defenses, ownership, atomic publication and per-record recovery. Benchmark against cache-disabled checks on both workloads before enabling it more widely. Expose opt-in counts for hits, misses by reason and phase times to distinguish a stale cache from an expensive full hit. Defer a format rewrite for latency alone.

## Reproduce the audit

Run on Linux with Python 3.12, the pinned Rust toolchain, GNU patch and strace. Start in this repository. Use the same resolver environment for every comparison. The [benchmark](../README.md) pins Python project files. The installed dependencies found by ty also affect work and coverage. See the [earlier environment control](../profile-stack-500.md#a-benchmark-variable-worth-controlling). Do not compare runs with different reports.

Use a fresh temporary directory for the instrumented build. The [probe patch](probe.patch) applies only to the released source and is excluded from normal builds. Point `wheel` at the native 0.5.0 executable from the installed wheel. The fetch step may be skipped if the benchmark wheels are already present.

```bash
set -eu
wheel=$(command -v strato)
"$wheel" --version
lab=$(mktemp -d)
git archive release-2026-12-24 Cargo.toml Cargo.lock crates python rust-toolchain.toml scripts/release.py | tar -x -C "$lab"
(cd "$lab" && RELEASE_VERSION=0.5.0 python3 scripts/release.py stamp)
patch -d "$lab" -p1 < benchmark/cache-audit/probe.patch
(cd "$lab" && cargo build --release --locked -p strato_cli)
probe="$lab/target/release/strato"
export PYTHONPATH=benchmark
python3 -c 'import run; run.make_project("stack-500", True)'
audit=benchmark/cache-audit/audit.py
python3 "$audit" trace "$wheel" "$lab/io.json"
python3 "$audit" mutations "$probe" "$lab/checks.json"
export STRATO_BENCH_IDLE=1
python3 "$audit" profile "$probe" "$lab/phases.json" --rounds 7
python3 "$audit" paired "$wheel" "$lab/pairs.json" --pairs 16
echo "$lab"
```

The [runner](audit.py) checks project fingerprints against the [release benchmark inputs](../linux-2026-12-24-after.json). It compares normalized full JSON digests within each source state and flags differences from the reference environment. The mutation mode compares full JSON directly with a new disabled run for each change. All modes check the process exit code. Use `--case shared-500` or `--case stack-500` for a single project. Use a new output path for each run.

The timed runs used an idle check before each launch. With `STRATO_BENCH_IDLE=1`, the runner waits for a 150 ms interval with less than 2.5 cores busy according to Linux `/proc/stat`, outside the timer. It gives up after two minutes per launch. This reduces contention on a shared host but cannot prevent work starting mid-scan. Earlier runs that overlapped heavy compilation were excluded.

In [measurements.json](measurements.json), `release` holds the 30 workload medians from the separate wheel verification run. The other top-level metadata identifies each experiment. Each project's `paired` arrays align by pair index and the `profile` arrays align by round index within a phase. Durations are milliseconds. `cpu` sums child user and system time. Counters end in `_count` or use `deps`, `enrolled` and `retained`. The mutation arrays give hits, syntax writes, source reads and syntax-error queries in that order. `trace` reports syscall counts and byte sizes. `preloaded` bypasses ordinary lookup after prepayment, so its ordinary hit counter is zero.
