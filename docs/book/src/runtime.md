# Measure an asyncio workload

Use `strato check` to find paths that could block. Run `strato record` to see how often a supported operation ran on the event loop and how long it took.

**Only record commands you trust.** Recording executes the command with your permissions and environment. Choose a controlled workload and test data.

## Record one blocking call

Save this as `main.py` in an empty directory or use [`docs/book/examples/runtime`](https://github.com/bureauofmissingtools/strato/tree/main/docs/book/examples/runtime) in a Strato checkout. The second sleep yields to the loop so a delayed timer has a chance to fire.

```python
{{#include ../examples/runtime/main.py}}
```

Run the two commands separately from that directory. Use `python3` if that is your interpreter's name.

```bash
strato check .
strato record -- python main.py
```

The check exits **1** and shows the chain `preview → load → time.sleep`. The recording exits **0**. Look for one call to `time.sleep` at `main.py:6` taking roughly 50 ms. Timing varies with system load and profiling overhead.

On Python 3.9 or newer, replace `load()` inside `preview` with `await asyncio.to_thread(load)`. Repeat both commands. The check now exits **0** and the sleep runs in a worker thread, outside the probe. The request still waits for the result, but the loop can run other tasks during that wait.

## Interpret a recording

The [development build](./installation.md#unstable) prints loop coverage, timer lag and up to three sites ranked by total elapsed time to stderr after a successful run. The program keeps stdout. Each recording replaces `strato-runtime.json` by default. Choose separate filenames with [`--output FILE`](./supporting-systems.md#record-options) to compare runs.

Open the JSON file to see all `observations`. Each entry gives a project-relative file and line when known, the operation, call count, total and maximum milliseconds, and number of calls at or above `threshold_ms` (10 by default). Short calls still contribute to the count and total. Times from concurrent workers can add up to more than the elapsed time of the job.

The timer measures how late an asyncio callback runs, scheduled at 10 ms intervals. A delayed callback can reflect blocking work, scheduling pressure or profiling overhead. Strato measures `timer_lag` separately from call times. A short loop run can end before the first tick.

Compare throughput or latency under the same load without profiling to verify a change.

## Operations and attribution

The probe uses the implementation it sees at runtime. It does not import optional client libraries into the workload.

| Work | Examples recorded |
|---|---|
| Delay | `time.sleep` |
| Filesystem | `open`, `os.stat`, `os.listdir`, `os.path.isfile`, `Path.resolve`, `Path.read_bytes`, `Path.write_text` and reads, writes and flushes on standard file streams |
| SQLite | `sqlite3.connect`, statement execution on connections and cursors, cursor fetches, commits and rollbacks |
| SQLAlchemy | Synchronous `Session.execute`, `scoped_session.execute`, `Connection.execute` and selected scalar and transaction methods |
| HTTP | `urllib.request.urlopen`, `http.client` requests and response reads, Requests and synchronous HTTPX client calls |

Strato times the **outermost supported operation** at the line that called it. For example, `Path.read_bytes()` includes opening and reading the file. Its inner operations get no separate timing. Calling `open()` and then `stream.read()` yourself records each operation separately. Operations that raise exceptions also count.

A duration includes processing inside the client, callbacks and profiler overhead. It cannot isolate time spent by the database or remote server. A stream can refer to a console or pipe, and buffering or caching can make an observed operation cheap.

## Check probe coverage

- **Startup.** Strato uses a temporary `sitecustomize` on `PYTHONPATH`. Run the Python interpreter directly without `-I`, `-E` or `-S`. The target environment does not need Strato installed.
- **Processes.** On systems with Python fork hooks, the development build combines measurements from the original interpreter and new loops in forked workers. Each worker saves its cumulative measurements when a loop run returns, even if the worker later uses `os._exit`. Wait for workers to finish and let the original interpreter exit normally. A killed worker can lose measurements since its last completed run. Separate interpreters started by spawn or exec do not inherit the probe. Record their workload directly.
- **Loops.** Check `profiled_runs` against `loop_runs`. The probe watches the thread running the standard `asyncio.BaseEventLoop.run_forever` method. An existing profiler can prevent call profiling and replacing the probe during a run can interrupt it. Executor threads and alternative loop implementations can escape observation.
- **Operations.** The probe covers selected implementations. Different drivers, patched methods, async clients, import machinery and native calls without profiler events can escape detection.
- **Data.** The recording omits arguments such as query text, URLs and file paths passed to operations, along with locals and source text. External or unknown paths have no file or line. Check `dropped_calls` for calls excluded by the limit of 4,096 distinct sites per process and in the combined recording.

An empty recording only covers the operations and paths exercised under these conditions.
