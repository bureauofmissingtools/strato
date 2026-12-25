# Performance and validation

## Performance regression checks

On each pull request and push to main, [Performance](https://github.com/bureauofmissingtools/strato/blob/main/.github/workflows/performance.yml) compares two release builds on one Linux runner. Pull requests use the base revision and the proposed merge. Pushes use the previous and new main revisions.

The [benchmark suite](https://github.com/bureauofmissingtools/strato/tree/main/benchmark) covers six controlled projects, a mixed project, 23 packages and five applications. The applications include Streamlit, Jupyter Server, JupyterHub, Flower for Celery and Tracecat for Temporal. Strato scans Python sources without running the applications.

Each workload has its own baseline for each phase. The runner measures fresh, unchanged and single-file edits, plus original and edited scans with `--no-cache`. It checks [default sessions](./analysis-pipeline.md#in-memory-sessions) and the explicit syntax cache separately.

A median increase must exceed **both 15% and 10 ms**. For example, a change from 100 to 116 ms triggers a repeat. A change from 20 to 29 ms does not. CI fails if the same workload and phase exceed both limits again with the build order reversed. Faster cases cannot offset a slowdown.

Check the workflow log for affected cases and the results artifact for raw samples. If the two builds produce different reports, the runner warns and withholds timing comparisons for that case. Review coverage and diagnostics before drawing conclusions about speed.

## Accuracy on pinned projects

The [accuracy suite](https://github.com/bureauofmissingtools/strato/tree/main/tests/accuracy) scans eight pinned projects without executing them. The Linux wheel job checks specific async call chains, intervention lines, terminal sites and safe controls. For example, Jupyter Server opens a file on the event loop and offloads the write. Moving the write inline in a temporary copy must produce one additional finding in that helper.

These cases catch regressions in reviewed paths. They cannot establish precision or recall across all findings in a project. The [review notes](https://github.com/bureauofmissingtools/strato/blob/main/tests/accuracy/README.md) describe the selected functions and how to reproduce the checks.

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
