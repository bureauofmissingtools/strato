# Strato

[Strato](https://missingtools.dev/strato/) is a **fast static analyzer for blocking calls in async Python**. It follows calls through chains of synchronous helpers across files, so you can see how an asyncio task reaches blocking work without running your app.

```python
import time

async def handler():
    helper()

def helper():
    time.sleep(1)
```

Strato reports `STRATO002` at line 7 and traces `handler -> helper -> time.sleep`. For a delay, use `await asyncio.sleep(1)` in the coroutine. For a synchronous I/O helper you need to keep, pass the function to `await asyncio.to_thread(helper)` on Python 3.9+.

In our [500-file Linux benchmark](https://github.com/bureauofmissingtools/strato/blob/main/benchmark/performance-2026-12-25.md), median check time was **925 ms fresh**, **206 ms unchanged** and **271 ms after a one-file edit**.

**Early alpha, asyncio first.** A clean run can miss dynamic dispatch, even in strict mode. [Inspect a coverage gap](https://missingtools.dev/strato/docs/known-limitations-scope-boundaries.html) or [report a problem](https://github.com/bureauofmissingtools/strato/issues/new?template=analysis.yml).

## Quickstart with uvx

[Install uv](https://docs.astral.sh/uv/getting-started/installation/) and run this from your Python project root.

```bash
uvx strato check .
```

`uvx` gets the prebuilt CLI from PyPI. If the package is unavailable, [use the GitHub release](https://missingtools.dev/strato/docs/installation.html#github-release).

To try the example above, save it as `main.py` in an empty directory and run the command there. Expect **exit 1** with `main.py:7:5: error STRATO002`. Change `helper()` inside `handler` to `await asyncio.to_thread(helper)` and add `import asyncio`. Rerun on Python 3.9+ for **exit 0**.

### Unstable

To try the latest commit on `main` before the next release, use the command below. It fetches the source and builds the CLI locally. Install Git, rustup and a native linker first.

```bash
uvx --refresh --from "git+https://github.com/bureauofmissingtools/strato.git@main" strato check .
```

See [supported platforms and version pinning](https://missingtools.dev/strato/docs/installation.html), [source builds](https://missingtools.dev/strato/docs/installation.html#build-from-source) and [Python decorators](https://missingtools.dev/strato/docs/installation.html#python-installation).

## Choose a fix and measure it

On `main`, `strato check .` opens a [keyboard review](https://missingtools.dev/strato/docs/error-reporting-diagnostics.html#review-in-the-terminal) when you run it directly in a supported terminal. Use ↑/↓ to choose a fix, ←/→ to compare callers, **Enter** for next steps and **c** for coverage. Press **a** to preview an optional question for an installed coding agent. Sending requires [acpx](https://github.com/openclaw/acpx), a local agent or adapter and confirmation with **Shift+Y**. Press **q** to return to the shell.

For a plain report, use `strato check . --output text`. It shows up to three candidates and separates application paths from tests and examples. Use `--details` for all groups. Pipes and CI stay non-interactive by default.

To see how often supported calls run, [record a trusted asyncio workload](https://missingtools.dev/strato/docs/runtime.html) before and after your change. For example, if your project has a representative workload, run `strato record -- python workload.py`. This executes your program. Compare throughput or latency under the same load and rerun `strato check .` to verify the fix.

## Catch regressions in a pull request

Strato 0.5.0 and later compare Git snapshots directly. Run `strato diff` for local edits, `strato diff --staged` for the next commit or `strato diff origin/main` for the whole branch including your edits. Use `strato diff origin/main...HEAD` to compare committed changes only.

Save this as `.github/workflows/strato.yml`. The [GitHub Action](https://missingtools.dev/strato/docs/ci.html#github-actions) marks new blocking calls inline and writes a job summary. No checkout or installation step is needed. Use `@v1` for compatible updates or `@v1.0.0` for the first fixed version.

```yaml
name: Strato
on: pull_request
permissions:
  contents: read
jobs:
  strato:
    runs-on: ubuntu-24.04
    steps:
      - uses: bureauofmissingtools/strato@v1
```

## Documentation

[Product vision](https://github.com/bureauofmissingtools/strato/blob/main/VISION.md) explains how we want to help small teams make their applications faster, cut compute costs and keep those gains across releases.

[Read the manual](https://missingtools.dev/strato/docs/) or jump directly to a guide.

- [Fix a finding and verify the result](https://missingtools.dev/strato/docs/problem-statement-motivation.html)
- [Choose files, roots and Python version](https://missingtools.dev/strato/docs/appendix-d-configuration-schema.html)
- [Read diagnostics](https://missingtools.dev/strato/docs/error-reporting-diagnostics.html) and [check coverage](https://missingtools.dev/strato/docs/known-limitations-scope-boundaries.html)
- [Use annotations](https://missingtools.dev/strato/docs/blocking-function-database-annotations.html) and [model executor wrappers](https://missingtools.dev/strato/docs/escape-hatches-executor-wrappers.html)
- [Review waivers and baselines](https://missingtools.dev/strato/docs/suppressions.html) and [run in CI](https://missingtools.dev/strato/docs/ci.html)
- [CLI flags and exits](https://missingtools.dev/strato/docs/supporting-systems.html) · [JSON and SARIF](https://missingtools.dev/strato/docs/appendix-c-output-format-specifications.html)
- [Build, test and contribute](https://missingtools.dev/strato/docs/appendix-e-repository-structure-implementation-plan.html) · [Performance and validation](https://missingtools.dev/strato/docs/validation.html)
- [Check accuracy against independently reviewed paths in pinned Python projects](tests/accuracy/README.md)
- [Check for performance regressions across applications, libraries and synthetic projects](benchmark/README.md)
