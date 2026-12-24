# Performance and validation

## Performance targets

| Scenario | Target on 500 files |
|----------|---------------------|
| Unchanged syntax cache | Under 500 ms |
| Empty syntax cache | Under 5 s |
| One changed source file | Under 1 s |

These are design targets. Actual timings depend on the project and hardware.

## Reviewed asyncio examples

The runtime probes replace `time.sleep` with a recorder in 21 small Python examples. Two compare a file-backed getter and method with in-memory overrides on the same [instance field](./call-graph-type-resolution.md#instance-fields-and-overrides). Two pass a concrete receiver through async helpers and check that only the subclass satisfying an `isinstance` guard reaches the sleep. The other probes cover guards, generators, context managers, constructors, callbacks and direct and transitive calls.

Run the probes with Python 3.12 from the repository root.

```bash
cargo build --locked -p strato_cli
python3 tests/pipeline_probes.py target/debug/strato
```

The probes exit with status 1 if a reported call path disagrees with the observed behavior. They cover specific regression cases and cannot estimate accuracy across projects.
