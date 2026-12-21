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

**Early alpha, asyncio first.** A clean run can miss dynamic dispatch, even in strict mode. [See a reproducible miss](https://missingtools.dev/strato/known-limitations-scope-boundaries.html) or [report a problem](https://github.com/bureauofmissingtools/strato/issues/new?template=analysis.yml).

## Quickstart with uvx

[Install uv](https://docs.astral.sh/uv/getting-started/installation/) and run this from your Python project root.

```bash
uvx strato check .
```

`uvx` gets the prebuilt CLI from PyPI. If the package is unavailable, [use the GitHub release](https://missingtools.dev/strato/installation.html#github-release).

To try the example above, save it as `main.py` in an empty directory and run the command there. Expect **exit 1** with `main.py:7:5: error STRATO002`. Change `helper()` inside `handler` to `await asyncio.to_thread(helper)` and add `import asyncio`. Rerun on Python 3.9+ for **exit 0**.

### Unstable

To try the latest commit on `main` before the next release, use the command below. It fetches the source and builds the CLI locally. Install Git, rustup and a native linker first.

```bash
uvx --refresh --from "git+https://github.com/bureauofmissingtools/strato.git@main" strato check .
```

See [supported platforms and version pinning](https://missingtools.dev/strato/installation.html), [source builds](https://missingtools.dev/strato/installation.html#build-from-source) and [Python decorators](https://missingtools.dev/strato/installation.html#python-installation).

## Choose what to fix first

Strato groups blocking sites by function and operation type, separates tests and examples, and shows up to three candidates. Run `strato check . --details` for all groups. Use [diff](https://missingtools.dev/strato/ci.html#compare-two-revisions) to catch new callers in CI and [record and report](https://missingtools.dev/strato/runtime.html) to measure a trusted asyncio workload.

On [main](#unstable), `check` suggests how to fix significant gaps in analysis. Run [`strato check . --explain-coverage`](https://missingtools.dev/strato/supporting-systems.html#inspect-coverage) to inspect the Python environment, skipped files and unresolved calls.

When several fixes are possible, the default text report on `main` estimates how many async entries would lose their last finding if you offloaded each helper. Run `strato check . --impact` to compare helpers or add `--fix FILE:LINE` to simulate a change at a helper definition. The simulation leaves source unchanged. Verify the actual edit with `strato check .`.

[Try a migration with two routes to the same blocker](https://missingtools.dev/strato/impact.html).

## Catch regressions in a pull request

The [unstable build](https://missingtools.dev/strato/installation.html#unstable) compares Git snapshots directly. Run `strato diff` for local edits, `strato diff --staged` for the next commit or `strato diff origin/main` for the whole branch including your edits. Use `strato diff origin/main...HEAD` to compare committed changes only.

Save this as `.github/workflows/strato.yml`. The [reusable workflow](https://missingtools.dev/strato/ci.html#github-actions) annotates new blocking paths and ignores existing debt. Pin a reviewed SHA in place of `main` for a stable rollout.

```yaml
name: Strato
on: pull_request
permissions:
  contents: read
jobs:
  strato:
    uses: bureauofmissingtools/strato/.github/workflows/diff.yml@main
```

## Test responsiveness on the unstable build

- **Find long loops.** Use `strato starvation . --high-only` to start with the [highest-priority loops](https://missingtools.dev/strato/starvation.html). Omit the flag to review all candidates and ranking evidence.
- **Test slow I/O.** For a trusted workload that's safe to run **three times**, use `strato stress --paired --filesystem-delay 5ms -- python -m pytest`. Compare the [control and injected timer lag](https://missingtools.dev/strato/stress.html#compare-against-a-control).
- **Find gaps.** Run `strato report strato-stress.json --check check.json` to [review observed operations missing from the scan](https://missingtools.dev/strato/runtime.html#find-operations-the-static-report-missed). Generate `check.json` with `strato check . --all-paths --output json > check.json` from the same project and revision.

## Documentation

[Read the manual](https://missingtools.dev/strato/) or jump directly to a guide.

- [Fix a finding and verify the result](https://missingtools.dev/strato/problem-statement-motivation.html)
- [Choose files, roots and Python version](https://missingtools.dev/strato/appendix-d-configuration-schema.html)
- [Read diagnostics](https://missingtools.dev/strato/error-reporting-diagnostics.html) and [check coverage](https://missingtools.dev/strato/known-limitations-scope-boundaries.html)
- [Use annotations](https://missingtools.dev/strato/blocking-function-database-annotations.html) and [model executor wrappers](https://missingtools.dev/strato/escape-hatches-executor-wrappers.html)
- [Review waivers and baselines](https://missingtools.dev/strato/suppressions.html) and [run in CI](https://missingtools.dev/strato/ci.html)
- [CLI flags and exits](https://missingtools.dev/strato/supporting-systems.html) · [JSON and SARIF](https://missingtools.dev/strato/appendix-c-output-format-specifications.html)
- [Build, test and contribute](https://missingtools.dev/strato/appendix-e-repository-structure-implementation-plan.html) · [Performance and validation](https://missingtools.dev/strato/validation.html)
