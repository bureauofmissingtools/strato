# Acceptance fixtures

Each row links to the actual inputs, `pyproject.toml`, `fixture.toml` and `expected.json`. To replay a case from the repository root, use the [installed CLI](./installation.md) and the fixture's `[run].args` from its directory. For example, A2 deliberately exits 1.

```bash
(cd tests/fixtures/a02_transitive_blocking && strato check . --output json)
```

## What the runner does

The [acceptance harness](https://github.com/bureauofmissingtools/strato/blob/main/crates/strato_cli/tests/acceptance.rs) copies `source_files`, `config_files` and `extra_files` into a temporary directory. These fields describe fixture inputs. Ordinary CLI discovery, flags and project settings determine which files are analyzed. A Python file in `extra_files` can enter the graph.

The runner checks the exit status and any expected error. For reports it compares complete JSON or a declared subset, preserving array length and order. Repeated runs and `--no-cache` must agree. Run `cargo test --locked -p strato_cli --test acceptance` to exercise the suite.

## Trusting an incorrect wrapper

A15 includes this `mylib.py` in `extra_files`.

```python
{{#include ../../../tests/fixtures/a15_executor_wrapper_config/mylib.py}}
```

Its `pyproject.toml` declares an executor.

```toml
{{#include ../../../tests/fixtures/a15_executor_wrapper_config/pyproject.toml}}
```

The caller in `main.py` passes a blocking function.

```python
{{#include ../../../tests/fixtures/a15_executor_wrapper_config/main.py}}
```

Both Python files appear in `coverage.analyzed_files`. Strato trusts the configuration and suppresses the path. The wrapper actually invokes the callback inline. In a scratch copy, remove the wrapper entry to expose STRATO002. A19 tests the same behavior through an alias. See [how to verify a real wrapper](./escape-hatches-executor-wrappers.md).

## Rule controls

A38 and A39 cover the earlier A27 and A28 scenarios. To compare each with its control, copy the directory outside the checkout and replace its configuration with just `[tool.strato]`.

- A38 adds `legacy.slow`. Its configured run reports STRATO001. Without the addition there are zero findings.
- A39 removes `time.sleep`. Its configured run has zero findings. Without the removal there is one STRATO001.

[A12](./suppressions.md#how-many-findings-count) groups two callers of one helper. A35 includes the six async callers that exercise its six dunder operations. A55 preserves three direct sites and selects the shortest representative via `alpha` for the grouped indirect paths.

[A56 through A58](./known-limitations-scope-boundaries.md) compare unknown, blocking and safe string conversions under `--strict`. [A59 through A62](./validation.md#reviewed-asyncio-examples) also run as Python programs in the runtime probes.

## Fixture index

{{#include ../examples/fixtures.md}}
