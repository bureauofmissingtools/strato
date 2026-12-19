# Strato

Strato finds **blocking calls hidden behind synchronous helpers in async Python**. It follows resolved calls across your project and shows how the event loop reaches blocking work.

```python
import time

async def handler():
    helper()

def helper():
    time.sleep(1)
```

Strato reports `STRATO002` at line 7 and traces `handler -> helper -> time.sleep`. For a delay, use `await asyncio.sleep(1)` in the coroutine. For a synchronous I/O helper you need to keep, pass the function to `await asyncio.to_thread(helper)` on Python 3.9+.

**Early alpha, asyncio first.** A clean run can miss dynamic dispatch, even in strict mode. [See a reproducible miss](https://strato.penukonda.me/known-limitations-scope-boundaries.html) or [report a problem](https://github.com/tasercake/strato/issues/new?template=analysis.yml).

## Quickstart with uvx

[Install uv](https://docs.astral.sh/uv/getting-started/installation/) and run this from your Python project root. `uvx` picks the prebuilt CLI for your platform from the [latest GitHub release](https://github.com/tasercake/strato/releases/latest). No checkout or Rust toolchain required.

```bash
uvx --isolated --refresh --no-index --find-links https://github.com/tasercake/strato/releases/latest/download/wheels.html --from strato-cli strato check .
```

To try the example above, save it as `main.py` in an empty directory and run the command there. Expect **exit 1** with `main.py:7:5: error STRATO002`. Change `helper()` inside `handler` to `await asyncio.to_thread(helper)` and add `import asyncio`. Rerun on Python 3.9+ for **exit 0**.

### Unstable

To try the latest commit on `main` while release checks are still running, use the command below. It fetches the source and builds the CLI locally. Install Git, rustup and a native linker first.

```bash
uvx --refresh --from "git+https://github.com/tasercake/strato.git@main#subdirectory=crates/strato_cli" strato check .
```

See [supported platforms and version pinning](https://strato.penukonda.me/intro.html#quickstart-with-uvx), [source builds](https://strato.penukonda.me/intro.html#build-from-source) and [Python decorators](https://strato.penukonda.me/intro.html#python-installation).

## Documentation

[Read the manual](https://strato.penukonda.me) or jump directly to a guide.

- [Fix a finding and verify the result](https://strato.penukonda.me/problem-statement-motivation.html)
- [Choose files, roots and Python version](https://strato.penukonda.me/appendix-d-configuration-schema.html)
- [Read diagnostics](https://strato.penukonda.me/error-reporting-diagnostics.html) and [check coverage](https://strato.penukonda.me/known-limitations-scope-boundaries.html)
- [Use annotations](https://strato.penukonda.me/blocking-function-database-annotations.html) and [model executor wrappers](https://strato.penukonda.me/escape-hatches-executor-wrappers.html)
- [Review waivers and baselines](https://strato.penukonda.me/suppressions.html) and [run in CI](https://strato.penukonda.me/ci.html)
- [CLI flags and exits](https://strato.penukonda.me/supporting-systems.html) · [JSON and SARIF](https://strato.penukonda.me/appendix-c-output-format-specifications.html)
- [Build, test and contribute](https://strato.penukonda.me/appendix-e-repository-structure-implementation-plan.html) · [Performance and validation](https://strato.penukonda.me/validation.html)
