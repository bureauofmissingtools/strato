# Performance and validation

## Performance targets

| Scenario | Target on 500 files |
|----------|---------------------|
| Unchanged project in a live session | Under 500 ms |
| Fresh check | Under 5 s |
| One changed source file | Under 1 s |

These are design targets. Actual timings depend on the project, installed dependencies and hardware. The [performance suite](https://github.com/bureauofmissingtools/strato/tree/main/benchmark) measures fresh CLI processes on 30 workloads, including two 500-source projects. Each run compares the original and edited reports with cache-disabled controls. The suite can exercise [default sessions](./analysis-pipeline.md#in-memory-sessions) and the opt-in disk cache. Each measured round uses a new project directory.

## Reviewed asyncio examples

The runtime probes replace `time.sleep` with a recorder in 31 small Python examples. Two compare a file-backed getter and method with in-memory overrides on the same [instance field](./call-graph-type-resolution.md#instance-fields-and-overrides). Two pass a concrete receiver through async helpers and check that only the subclass satisfying an `isinstance` guard reaches the sleep. The first 21 examples also cover guards, generators, context managers, constructors, callbacks and direct and transitive calls.

Ten cases based on [A59 through A62](./appendix-b-acceptance-test-cases.md#fixture-index) record the thread, Python call stack and line that reached `time.sleep`. The probes compare the full chain and terminal line with `check --all-paths`.

| Case | Observed execution | Expected report |
|---|---|---|
| A59, invoke a returned callback | On the loop | `run → block → time.sleep` |
| A60, consume a stored `islice`, or A62, fill a `deque` | On the loop | `run → rows → time.sleep` |
| Return the callback or iterator, or consume a zero-length slice | No sleep | No finding |
| Offload the callback or iterator consumer with `asyncio.to_thread` | On a worker | No finding |
| A61, call an element of a mutable list | On the loop | Known miss, unresolved call at `main.py:8:5` |

A61 is a deliberate check on the limits of static resolution. The runtime sees `block`, but the analyzer cannot prove the identity of the element. The probe checks both the observed stack and the unresolved site. Returning the same list without calling the element produces no event or gap.

Run the probes with Python 3.12 from the repository root.

```bash
cargo build --locked -p strato_cli
python3 tests/pipeline_probes.py target/debug/strato
```

The probes exit with status 1 for unexpected differences, including a change to the known miss. They cover specific regression cases and cannot estimate accuracy across projects.
