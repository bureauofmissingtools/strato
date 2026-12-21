# Conditional blocking

A blocking operation may wait synchronously for I/O, a resource, another actor or time to pass. A helper inherits that possibility on the paths that reach the operation. Strato reports those paths from asyncio entry points. A high-confidence finding means the call permits waiting, even if a particular invocation returns quickly.

## Follow a wait through a helper

Save this as `app.py` in an empty directory and run `strato check . --all-paths`.

```python
from queue import Queue

def take(q: Queue, wait: bool = True):
    return q.get(block=wait)

async def poll(q: Queue):
    return take(q, False)

async def consume(q: Queue):
    return take(q)

async def dynamic(q: Queue, wait: bool):
    return take(q, wait)
```

Expect exit 1 and two STRATO002 paths. The default in `consume` allows a wait. The value in `dynamic` is unknown, so the finding is conditional. The call in `poll` asks for an immediate result. Use `--all-paths` to see the two callers separately when locations coincide.

Strato follows literal arguments through supported positional and keyword calls, defaults, forwarding and simple negation. It uses branch conditions including equality with literals, early returns and [type guards](./call-graph-type-resolution.md#guards-on-helper-arguments). Unknown unpacking or mutation can prevent a decision. Unresolved calls supply no speculative target.

The parameter matters. Passing zero as the item in `q.put(0)` can still wait. A zero timeout in `event.wait(0)`, `lock.acquire(timeout=0)` or `future.result(timeout=0)` rules out that wait. It leaves unrelated work in the same helper visible.

## Project rules

For an opaque operation, supply the smallest rule that describes the API. Save the following files as `pyproject.toml` and `sdk.py` in a new directory.

```toml
[tool.strato.blocking]
add = ["sdk.flush"]

[[tool.strato.blocking.rules]]
name = "sdk.take"
unless = { wait = false }
reason = "May wait for the next message"
help = "Use the polling mode"
```

```python
def flush(): ...
def take(wait=True): ...

async def run():
    take(False)
    take()
    flush()
```

Run `strato check .`. Expect exit 1 for `take()` and `flush()`. The `unless` table accepts a single named parameter and a Boolean, string or numeric literal. Strato needs a known match to exempt the operation. Omitting `unless` makes the rule unconditional. A matching exemption applies only to this rule. Other blocking paths in the implementation can still produce findings.

## Installed libraries

Use the project's Python environment. Run `strato check . --explain-coverage` to inspect the resolver paths. Strato follows resolved calls into installed Python files and matching stubs without importing packages. Installed async definitions never become independent entry points. The primary location stays in project code. Inspect the chain for the library call and the JSON fields `coverage.dependency_files` and `coverage.skipped` for what was loaded or skipped.

The analysis stops at modeled external APIs, including names explicitly removed from the catalog. Selected project bodies still get analyzed. Strato limits extra source to 48 files and 2 MiB per scan. Dynamic imports, native code and ambiguous definitions can leave gaps. Supplying `--site-packages` for [catalog version selection](./library-overrides.md#how-selection-works) does not change import resolution.

## Optional library metadata

For one operation, put a comment on the line immediately above the definition in a Python file or stub. Consumers need no Strato import. Save this as `main.py` and run `strato check .`. Expect exit 1 and a STRATO001 finding with the reason.

```python
# strato: blocking -- Waits for a native client
def fetch(): ...

async def handler():
    fetch()
```

For a package named `sdk`, include `sdk/_strato.toml` as package data alongside the Python implementation or stub. A conditional rule needs a signature for positional and default arguments.

```toml
schema = 1

[[rules]]
name = "sdk.Client.take"
unless = { wait = false }
reason = "May wait for a message"
```

The file can describe symbols in its own package. A malformed optional file produces a warning. Explicit project settings take precedence. Only project-controlled [annotations](./blocking-function-database-annotations.md) can use `@non_blocking` to suppress propagation. For one accepted path use a [waiver](./suppressions.md#choose-the-line).

To use a separate reviewed file, add `distribution = "sdk"` and `version = "1.0"` at the top of the same file before `[[rules]]`. List its path in `library_files = ["sdk-rules.toml"]` under `[tool.strato.blocking]`. The distribution and exact installed version must match. A malformed explicitly selected file fails configuration with exit 2.
