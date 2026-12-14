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

## Try it from a checkout

With rustup installed, run these commands at the repository root. The first build downloads the pinned Rust toolchain and compiles Ruff and ty.

```bash
git submodule update --init --depth 1 vendor/ruff
cargo run --locked -p strato_cli -- check tests/fixtures/a02_transitive_blocking
```

**Expect exit 1** and `main.py:7:5: error STRATO002`. That finding is the point of the example. Now check the offloaded case separately.

```bash
cargo run --locked -p strato_cli -- check tests/fixtures/a04_to_thread_safe
```

**Expect exit 0** with no findings. Replace the fixture path with your project directory to scan your code.

## Install the CLI

`cargo run` runs a local build. To put `strato` in Cargo's bin directory, run this from the initialized checkout and ensure that directory is on PATH.

```bash
cargo install --locked --path crates/strato_cli
strato --version
```

From your Python project root, run `strato check . -v`. For a Python environment, [build local wheels](https://strato.penukonda.me/intro.html#python-installation). The `strato` package alone supplies decorators. The `cli` extra installs the matching native `strato-cli` package.

## Documentation

[Read the manual](https://strato.penukonda.me) or jump directly to a guide.

- [Fix a finding and verify the result](https://strato.penukonda.me/problem-statement-motivation.html)
- [Choose files, roots and Python version](https://strato.penukonda.me/appendix-d-configuration-schema.html)
- [Read diagnostics](https://strato.penukonda.me/error-reporting-diagnostics.html) and [check coverage](https://strato.penukonda.me/known-limitations-scope-boundaries.html)
- [Use annotations](https://strato.penukonda.me/blocking-function-database-annotations.html) and [model executor wrappers](https://strato.penukonda.me/escape-hatches-executor-wrappers.html)
- [Review waivers and baselines](https://strato.penukonda.me/suppressions.html) and [run in CI](https://strato.penukonda.me/ci.html)
- [CLI flags and exits](https://strato.penukonda.me/supporting-systems.html) · [JSON and SARIF](https://strato.penukonda.me/appendix-c-output-format-specifications.html)
- [Build, test and contribute](https://strato.penukonda.me/appendix-e-repository-structure-implementation-plan.html) · [Performance and validation](https://strato.penukonda.me/validation.html)
