# Strato

Strato detects **transitive blocking calls in async Python**: the `async handler → sync helper → blocking I/O` bugs that direct async linters usually miss.

> 🔎 Strato is early alpha. Do not treat it as production-ready yet — please try it on real async Python code and send weird cases, false positives, and missed blockers.

## The bug Strato is built for

Async Python is efficient only while the event loop can keep making progress. A single blocking operation — `requests.get`, `time.sleep`, sync file I/O, sync DB drivers, subprocess calls — can freeze the loop and make every other coroutine wait.

Existing tools such as Ruff's `ASYNC` rules and `flake8-async` are good at the direct case:

```python
async def handler():
    time.sleep(1)  # direct blocking call
```

The production bug is often one or more functions away:

```python
import requests

async def handler():
    load_profile()  # looks harmless, but blocks the event loop

def load_profile():
    return requests.get("https://api.example.com/profile").json()
```

`load_profile()` is a perfectly valid synchronous function. The bug is calling it from an async context without offloading it. Strato follows the call graph and shows how the handler reaches blocking I/O. By default the primary location is the deepest first-party call. Use `--intervention-strategy async-boundary` to highlight the async caller instead.

```text
STRATO002: transitive blocking call reachable from async context
  chain: handler -> load_profile -> requests.get
  help: use an async client, or offload with asyncio.to_thread / run_in_executor
```

That is Strato's core job: find hidden event-loop blockers before teams compensate with extra workers, replicas, and CPU.

## What Strato does

Strato statically analyzes your first-party Python code and:

- marks known blocking functions from a curated database,
- builds a project call graph using semantic resolution from Astral's [`ty`](https://docs.astral.sh/ty/),
- propagates the blocking effect through ordinary sync helpers,
- suppresses propagation through known executor wrappers such as `asyncio.to_thread` and `loop.run_in_executor`,
- reports blocking paths reachable from async code without an offload boundary.

It is complementary to Ruff and `flake8-async`: they catch direct async footguns; Strato targets the transitive call paths that require whole-project analysis.

## Quickstart

From a checkout with rustup installed, fetch the pinned Ruff submodule and run the CLI. The first build downloads the toolchain and compiles ty.

```bash
git submodule update --init --depth 1 vendor/ruff
```

Pass a project, a directory, or individual files. For file arguments inside a project, Strato builds the surrounding call graph and reports chains touching the selected files. For loose scripts without a project marker, pass the directory or all relevant files.

```bash
cargo run -p strato_cli -- check path/to/project
```

For example, from this repository:

```bash
cargo run -p strato_cli -- check tests/fixtures/a02_transitive_blocking --no-cache
```

Machine-readable output is available for CI and code-scanning workflows:

```bash
cargo run -p strato_cli -- check path/to/project --output json
cargo run -p strato_cli -- check path/to/project --output sarif
```

The CLI groups repeated paths to the same intervention and blocking site. Use `--all-paths` for each async caller's selected shortest chain. Add `-v` to see file, unresolved call and warning counts on stderr. Strato skips uncertain calls, so a clean result has limits.

## Running in CI

Pin Strato and install the same project dependencies and stubs on developer machines and runners. Automatic discovery includes workers beside `src/`, respects `.gitignore`, and reads `project.requires-python`. Pin `python_version` in `[tool.strato]` or pass `--python-version` for a different deployment target. See [selection and configuration](docs/book/src/appendix-d-configuration-schema.md).

```bash
# Inspect existing findings before accepting a baseline.
strato check . --all-paths --output json > findings.json
strato check . --write-baseline .strato-baseline.json
# Commit the reviewed baseline. Use it read-only in CI.
strato check . --baseline .strato-baseline.json --fail-on-warning --output json
```

JSON 1.1 includes `coverage`, `exit_code`, typed warnings and stable fingerprints. Check `coverage.analyzed_files` against the sources you expect. Review `skipped`, `failed_files`, `omitted_local_files`, `unresolved_sites` and `unresolved_imports` before trusting a green job. `--strict` rejects analysis warnings and unresolved calls. Unknown targets can still hide blockers. Keep the source-bearing syntax cache local and opt in with `--cache` only after measuring it.

| Exit | Meaning |
|---|---|
| 0 | Configured checks passed. Advisory findings and warnings may exist. |
| 1 | Findings exceeded the budget or an analysis policy failed. |
| 2 | Invalid configuration, arguments, I/O or tool failure. |
| 3 | No selected Python source could be analyzed. |

Use `--severity warning` for advisory findings. Use `--fail-on warning` to gate on them. `--max-findings N` counts individual unsuppressed interventions before display grouping. Inline exceptions apply to the named code on a single line. Prefer the async boundary to waive one caller.

```python
async def handler():
    load_profile()  # strato: ignore[STRATO002] expires=2027-03-31 -- tracked in APP-42
```

The [pre-commit hook](.pre-commit-hooks.yaml) runs a full project check with the installed binary. Pin the hook revision and the CLI together. The [GitHub Action](action.yml) also uses the installed binary and writes SARIF even on a policy failure. The [CI workflow](.github/workflows/ci.yml) demonstrates installation and upload. Use a unique SARIF category per service.

```yaml
- uses: tasercake/strato@<pinned-commit>
  id: strato
  with:
    path: services/api
- uses: github/codeql-action/upload-sarif@v4.39.6
  if: always() && steps.strato.outputs.sarif != ''
  with:
    sarif_file: ${{ steps.strato.outputs.sarif }}
    category: strato-api
```

## Optional Python installation

Build local wheels from this checkout with Rust and an active Python virtual environment. The default `strato` package contains only the decorators and typing marker. The `cli` extra pulls in the matching native `strato-cli` wheel.

```bash
git submodule update --init --depth 1 vendor/ruff
python -m pip install 'maturin>=1.9,<2'
python -m pip wheel --no-deps . -w dist
(cd crates/strato_cli && maturin build --release --locked --out ../../dist)
python -m pip install --no-index --find-links dist 'strato[cli]'
strato --version
```

## Safe offloading

Strato should not flag a blocking helper when it is explicitly moved off the event loop:

```python
import asyncio
import requests

def load_profile():
    return requests.get("https://api.example.com/profile").json()

async def handler():
    return await asyncio.to_thread(load_profile)  # OK: offloaded
```

Custom wrappers and project-specific knowledge can be modeled with configuration and decorators such as `@blocking`, `@non_blocking`, and `@unblocker`; see the docs for details.

## Documentation

The mdBook docs live under [`docs/book`](docs/book):

- motivation and problem statement
- analysis pipeline
- call graph and type resolution
- blocking propagation
- blocking database and annotations
- escape hatches / executor wrappers
- output formats including JSON and SARIF

## Status

Strato is an asyncio-first alpha. Dynamic dispatch, unfamiliar generator consumers and opaque decorators can hide blockers. See the [benchmark and reviewed examples](docs/book/src/supporting-systems.md#performance-targets) for reproducible measurements and scope.
