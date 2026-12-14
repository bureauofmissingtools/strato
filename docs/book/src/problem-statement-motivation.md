# Find and fix a blocking call

Create an empty directory and save this as `main.py`. The analyzer reads source, so you can try this without creating a profile file.

```python
import asyncio
from pathlib import Path

def load_profile():
    return Path("profile.txt").read_text()

async def handler():
    return load_profile()
```

## Follow the chain

Run `strato check .`. Expect exit 1.

```text
{{#include ../examples/profile.txt}}
```

The primary location points at the synchronous read. Follow the chain back to `handler` to find where to move work off the event loop. To start there instead, run `strato check . --intervention-strategy async-boundary`.

```text
{{#include ../examples/boundary.txt}}
```

## Pass the function to the worker

Keep `load_profile` available to synchronous callers. On Python 3.9 or later, change the handler so the worker thread calls the helper.

```python
import asyncio
from pathlib import Path

def load_profile():
    return Path("profile.txt").read_text()

async def handler():
    return await asyncio.to_thread(load_profile)
```

**Watch the parentheses.** Writing `await asyncio.to_thread(load_profile())` evaluates the read on the event loop and passes its result to the worker as if it were callable. Strato still reports STRATO002. For a helper that takes arguments, pass them separately, as in `await asyncio.to_thread(load_profile_for, user_id)`.

Replace `main.py` with the corrected version and rerun `strato check .`. Expect exit 0.

```text
{{#include ../examples/offloaded.txt}}
```

## Use an async operation when one exists

For a delay, replace `time.sleep(1)` with `await asyncio.sleep(1)` in the coroutine. For a child process, migrate both launch and completion. For example, replace a synchronous `subprocess.Popen` followed by `communicate()` with this coroutine.

```python
import asyncio
import sys

async def python_version():
    process = await asyncio.create_subprocess_exec(
        sys.executable, "--version", stdout=asyncio.subprocess.PIPE
    )
    stdout, _ = await process.communicate()
    if process.returncode:
        raise RuntimeError("Version check failed")
    return stdout.decode().strip()
```

Use `await process.wait()` for a child with no pipes to drain. Calling `create_subprocess_exec` again would launch another process.

Next, [test what a clean run can miss](./known-limitations-scope-boundaries.md).
