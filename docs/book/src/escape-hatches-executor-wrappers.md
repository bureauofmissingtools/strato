# Escape Hatches & Executor Wrappers

### Built-In Patterns

An "escape hatch" is a pattern that correctly offloads a blocking call to a thread pool, making it safe to use in async contexts. Strato recognizes four built-in patterns (asyncio only in v1):

```python
# Pattern 1: loop.run_in_executor()
loop = asyncio.get_running_loop()
await loop.run_in_executor(None, blocking_func, arg1, arg2)
await loop.run_in_executor(executor, blocking_func, arg1, arg2)

# Pattern 2: asyncio.to_thread() (Python 3.9+)
await asyncio.to_thread(blocking_func, arg1, arg2)

# Pattern 3: Combined with functools.partial
from functools import partial
await loop.run_in_executor(None, partial(blocking_func, arg1))

# Pattern 4: Lambda wrapping
await loop.run_in_executor(None, lambda: blocking_func(arg1))
```

**Key property**: When an escape hatch is detected, the callable argument (the function being offloaded) is protected. Blocking status does NOT propagate backward through edges marked `in_executor=true`.

### Detection Mechanism

During call edge construction (Phase 4), the visitor checks if the current call expression matches an escape hatch pattern.

#### Pattern Recognition

Resolve `asyncio.to_thread` by its imported identity, including aliases. It requires a target of Python 3.9 or newer. Recognize `run_in_executor` by event-loop method identity. Matching an arbitrary method with that spelling could hide a real blocker.

#### Synthetic Edge Rule

The designated callable reference adds a protected edge. Eager arguments, including arguments bound by `partial`, still run at the call site. A selected wrapper implementation retains its ordinary edge so synchronous setup can still block.

```python
await asyncio.to_thread(list, rows())  # generator body executes in the worker
await asyncio.to_thread(print, read_file())  # read_file executes before offloading
```

The first example assumes `rows` is a generator function. If it were an eager function returning a list, the call would execute before offloading.

### Generalized Wrapper Registry

The callback is positional argument 0 for `to_thread` and 1 for `run_in_executor`. Configured wrappers and `@unblocker` declarations support a zero-based index or a keyword name. The callback's execution boundary is trusted. It carries no guarantee about other work in the wrapper.

### Configuration Schema

Users can add custom escape hatches in `pyproject.toml`:

```toml
[tool.strato.executor-wrappers]
"asgiref.sync.sync_to_async" = { callable_param = 0 }
"myproject.utils.offload" = { callable_param = 0 }
"custom.wrapper" = { callable_param = "func" }  # Keyword argument
```

**Configuration semantics**:

- **Key**: Qualified name of the wrapper function
- **Value**: Object with `callable_param` field – integer (positional index, 0-based) or string (keyword argument name)
- Duplicate keys are rejected as a configuration error; Strato does not apply last-key-wins semantics
- Configured wrappers are trusted call-site policy. If the wrapper implementation is first-party code and should also be analyzed as ordinary source, list it in `source_files`; if it exists only to make imports resolvable for the fixture or project, keep it outside analyzed sources. Strato does not inspect a configured wrapper body to prove it truly offloads work.

**The `@unblocker` decorator** provides an annotation-based alternative to configuration for first-party wrappers (see [Annotations API](./blocking-function-database-annotations.md#annotations-api-blocking-non_blocking-unblocker)).

**Precedence**: Annotations take precedence over configuration. If a function has both `@unblocker` and a `[tool.strato.executor-wrappers]` entry, the annotation wins.
