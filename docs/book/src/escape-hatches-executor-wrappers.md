# Executor wrappers

An executor boundary protects the work scheduled for a worker. Arguments evaluated by the caller and synchronous setup in the wrapper can still block the event loop.

## Built-in patterns

The callable is positional argument 0 of `asyncio.to_thread` (Python 3.9+) and argument 1 of the event loop's `run_in_executor`. Strato checks imported identity and the event-loop method, including resolvable aliases. A random object with a method named `run_in_executor` does not qualify.

Strato also recognizes `run_in_threadpool` from [Starlette](https://github.com/encode/starlette/blob/master/starlette/concurrency.py) and [FastAPI](https://github.com/fastapi/fastapi/blob/master/fastapi/concurrency.py), [`asgiref.sync.sync_to_async`](https://docs.djangoproject.com/en/5.2/topics/async/#sync-to-async) and [`channels.db.database_sync_to_async`](https://channels.readthedocs.io/en/stable/topics/databases.html). The callback can be the first positional argument or the `func` keyword. Strato treats a synchronous function decorated with either sync adapter as offloaded. For example, `await sync_to_async(load)(key())` still evaluates `key()` on the caller's thread.

Strato treats a synchronous method decorated with `@tornado.concurrent.run_on_executor` as worker code. Arguments to the method still run on the calling thread.

A32 binds a delay before scheduling the call. The worker runs `time.sleep`.

```python
{{#include ../../../tests/fixtures/a32_partial_executor_wrapper/main.py}}
```

## Configure a wrapper

Suppose a project has a wrapper you can verify but cannot annotate. Here `pool.py` stays in the graph. A separate vendor tree is excluded.

```text
project/
  pyproject.toml
  main.py
  pool.py
  vendor/
    dependency.py
```

**`pyproject.toml`**

```toml
[tool.strato]
src_roots = ["."]
exclude = ["vendor/**"]

[tool.strato.executor-wrappers]
"pool.offload" = { callable_param = 0 }
```

**`pool.py`**

```python
import asyncio

async def offload(func, *args):
    return await asyncio.to_thread(func, *args)
```

**`main.py`**

```python
from pathlib import Path
from pool import offload

async def handler():
    path = Path("profile.txt")
    await offload(path.read_text)
    await offload(len, path.read_text())
```

Run `strato check . --output json` at the project root. The first call passes a method. The second reads the file **before** scheduling `len` and produces a finding on line 7. Check that `main.py` and `pool.py` appear in `coverage.analyzed_files`. The `vendor` directory may be empty.

## Synthetic edge rule

The graph records a protected edge to the designated callback. An ordinary edge to a selected wrapper implementation keeps its own setup visible. Binding a value in `partial` evaluates it immediately. A lambda defers its body. A generator can also defer work until consumption, though creation evaluates the outer iterable of a generator expression.

## Verify the trust boundary

[A15 and A19](./appendix-b-acceptance-test-cases.md#trusting-an-incorrect-wrapper) deliberately configure an inline call as an executor. That suppresses a real path. Before adding a wrapper, verify how it schedules work, test the eager-argument case and check the coverage inventory. Use [source selection](./appendix-d-configuration-schema.md#source-selection-and-python-version) to control which bodies enter the graph.
