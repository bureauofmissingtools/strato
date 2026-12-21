# Measure an asyncio workload

Use `strato check` to find paths that could block. Use `strato record` to see how often a supported operation ran on the event loop and how long it took. The [unstable build](./installation.md#unstable) prints a summary after a successful run. Use `strato report` to review all sites or compare them with static paths.

**Only record commands you trust.** Recording executes the command with your permissions and environment. Choose a controlled workload and test data. The static check and the report reader do not run the application.

## Record one blocking call

Save this as `main.py` in an empty directory or work in [`examples/runtime`](https://github.com/bureauofmissingtools/strato/tree/main/examples/runtime) in a Strato checkout. Both runtime commands require `python3` or `python` on PATH. Use the default asyncio event loop. The second sleep yields to the loop so a delayed timer has a chance to fire.

```python
{{#include ../../../examples/runtime/main.py}}
```

From that directory, run `strato record -- python main.py` for a quick measurement. Expect exit 0. The summary on stderr shows loop coverage, timer lag and up to three sites ranked by total elapsed time. Your program keeps stdout. Each run replaces the previous recording at the same path. Use `--output FILE` to keep separate runs.

## Compare a recording with static paths

Capture the static paths from the same directory.

```bash
strato check . --all-paths --output json > check.json
```

Expect **exit 1**. The report contains the chain `preview → load → time.sleep`. Now run the program once and read the recording.

```bash
strato record -- python main.py
strato report --check check.json
```

Expect **exit 0** from each command. Use `python3` if that is your interpreter's name. The first command writes `strato-runtime.json`, replacing any previous recording at that path. The second should show one call to `time.sleep` on line 6, roughly 50 ms of elapsed time and one call at or above the default 10 ms threshold. Look for `preview` in the static callers column. Timing varies with system load and profiling overhead.

On Python 3.9 or newer, replace `load()` inside `preview` with `await asyncio.to_thread(load)`. Recreate both reports. The check now exits 0 and the sleep runs in a worker, outside the probe. The request still waits for the result, but the loop can run other tasks during that wait.

## Interpret a recording

Run `strato report` alone to rank observed sites by total elapsed time. If an older recording contains injected delays, capture a fresh measurement with `strato record`. Use the [recording options](./supporting-systems.md#record-and-report-options) to choose a different filename, project root or threshold. The threshold applies to **individual calls** and **timer delays**. Short calls still contribute to the count, total and maximum at each site.

The timer measures how late an asyncio callback runs, scheduled at 10 ms intervals. A delayed callback can reflect blocking work, scheduling pressure or profiling overhead. Strato measures lag separately from call times. A short loop run can end before the first tick.

For machine-readable results, use `strato report --check check.json --output json`. The report includes `loop_runs`, `profiled_runs`, `dropped_calls`, `threshold_ms`, `timer_lag` and `sites`. Each site records `calls`, `total_ms`, `max_ms`, `over_threshold`, possible `static_callers` and a `match` state.

| Match | Interpretation |
|---|---|
| `site` | One terminal location matches the file, line and operation. Several async entries may reach it. |
| `ambiguous` | Several static locations on this line match the same operation. The probe cannot choose a column. |
| `unmatched` | An observation has no corresponding terminal in the supplied check. |
| `unobserved` | A static site has no unique observation. It may be unexecuted or outside probe coverage. |
| `unchecked` | No check report was supplied. |

Use the same source revision and project root for both commands. Keep `--all-paths` on the static check to preserve all reported callers. A match identifies a source location. It cannot tell you which caller actually ran.

## Find operations the static report missed

With `--check`, the [development build](./installation.md#unstable) shows unmatched operations in analyzed files before the full list of sites. Review high-cost calls first. For example, if a file reader opens a cached file three times and the static scan reports no terminal there, expect one gap with three calls. Check the relative path and line against the original source, then trace the caller into the reader. A different root, changed source, suppressed finding or different runtime method name can also explain a gap.

In JSON, `reconciliation.gaps` lists those observations in descending order of total duration. Each includes the location, operation, timings, call count and a `reason`.

| Reason | Evidence to review |
|---|---|
| `unresolved_line` | The scan could not resolve a call on this line. Check `unresolved_columns` and receiver types. |
| `different_operation` | The scan reported other operations on this line. Compare `static_operations` with the runtime implementation. |
| `no_terminal` | No blocking terminal or unresolved call was reported on this line. Check how the workload reached it. |

Same-line evidence cannot establish which column ran. The `reconciliation` counts separate matched and ambiguous observations, unobserved static sites, external or unknown locations, and files outside the scan. Several static columns can remain unobserved for one ambiguous observation. Only operations in analyzed files contribute to `unmatched_sites` and `unmatched_calls`. Check `limitations` for incomplete comparisons.

Run `strato report --check check.json --fail-on-unmatched` on the original sleep example above. Expect **exit 0** for its matching call. The option returns **1** if the recording contains a gap in an analyzed file, regardless of duration. It returns **2** for invalid inputs or a limited comparison. Use a full project scan with `--all-paths`, no baseline, waivers or failed files, and a recording with every loop run profiled and no dropped calls. Without this option, gaps remain advisory. A clean comparison says nothing about paths the workload did not exercise.

## Operations and attribution

The [development build](./installation.md#unstable) extends recording beyond the five operations supported in 0.2.0 (`time.sleep`, `builtins.open`, `os.read`, `os.write` and `os.fsync`). The probe uses the implementation it sees at runtime. It does not import optional client libraries into the workload.

| Work | Examples recorded |
|---|---|
| Filesystem | `os.stat`, `os.listdir`, `os.path.isfile`, `Path.resolve`, `Path.read_bytes`, `Path.write_text` and reads, writes and flushes on standard file streams |
| SQLite | `sqlite3.connect`, statement execution on connections and cursors, cursor fetches, commits and rollbacks |
| SQLAlchemy | Synchronous `Session.execute`, `scoped_session.execute`, `Connection.execute` and selected scalar and transaction methods |
| HTTP | `urllib.request.urlopen`, `http.client` requests and response reads, Requests and synchronous HTTPX client calls |

Strato times the **outermost supported operation** at the line that called it. For example, `Path.read_bytes()` includes opening and reading the file. Its inner operations get no separate timing. Calling `open()` and then `stream.read()` yourself records each operation separately. Operations that raise exceptions also count.

A duration includes processing inside the client, callbacks and profiler overhead. It cannot isolate time spent by the database or remote server. A stream can refer to a console or pipe, and buffering or caching can make an observed operation cheap. Compare repeated runs with representative inputs.

## Check probe coverage

- **Startup.** Strato uses a temporary `sitecustomize` on `PYTHONPATH`. Run the Python interpreter directly without `-I`, `-E` or `-S`. The target environment does not need Strato installed. Let the program exit normally so it can save the recording.
- **Loops.** The probe watches the thread running the standard `asyncio.BaseEventLoop.run_forever` method. It skips call profiling if another profiler is already active. Check the profiled run count before interpreting an empty report. Worker threads, child processes and alternative loop implementations can escape observation.
- **Operations.** The probe covers selected implementations. Different drivers, patched methods, async clients, import machinery and native calls without profiler events can escape detection. An inherited method may use its defining class name, leaving the static site unmatched.
- **Data.** The recording contains project-relative locations, operation names and aggregate measurements. It omits arguments such as query text, URLs and file paths passed to operations, along with locals and source text. External or unknown paths have no file or line. After 4,096 distinct sites the probe counts calls at additional sites in `dropped_calls`.

Repeat the measurement with representative inputs. A quiet run covers only the operations and paths exercised under those conditions.
