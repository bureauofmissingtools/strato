# Find loops that can starve other tasks

A coroutine can keep the event-loop thread busy even when it never calls a blocking API. The experimental `strato starvation` command looks for loops that could run many iterations without letting another task run. It analyzes source without executing your application.

## Check a loop

Save this as `main.py` in an empty directory or use [the example](https://github.com/bureauofmissingtools/strato/tree/main/examples/starvation) in a Strato checkout.

```python
{{#include ../../../examples/starvation/main.py}}
```

Run these commands from that directory with the default settings.

```bash
strato check .
strato starvation . --output json
```

The blocking check exits **0**. The starvation check exits **1** with one `STARVATION001` finding on line 3. The range has 100,000 elements and the body contains no suspension point. Omit `--output json` for a text explanation.

To review the strongest signals first, run `strato starvation . --high-only`. The example still exits **1** because the large range has high priority. On a larger project the filter can reduce the number of findings. Omit it to see the full list.

Measure [event-loop lag](./runtime.md) with realistic inputs before deciding on a change. For long computations, consider moving the work to a process pool. If it can be split safely, process a batch and then yield with `await asyncio.sleep(0)`. Check that the intermediate state is safe to expose and consider cancellation between batches. A checkpoint on every iteration can add substantial overhead.

## Choose what to measure

Strato orders loops by review priority, then by file and position. The priority estimates where to spend profiling time. It cannot predict duration.

| JSON `priority` | What to review |
|---|---|
| `high` | Large ranges and unconditional loops, plus candidates with nested scans, repeated filesystem work or multiple list writes. For nested scans, vary both collection sizes. For filesystem calls, compare cold and warm storage. |
| `medium` | Input-dependent work with little evidence about cost. Check the usual batch size and frequency. |
| `low` | Possible exits through exception handlers, placeholder coroutine bodies, setup or teardown routes, and paths suggesting a Trio backend. Confirm the actual runtime context. |

An awaited method can have a different implementation at runtime. This lowers priority when the await is the main evidence. Independent work such as several list writes in the same loop can still warrant high priority. A method that only raises or contains a stub provides especially weak evidence.

The `evidence` field explains the ranking. Nested scans include eager comprehensions over recognized inputs. The list heuristic counts separate `append` or `extend` statements resolved to built-in lists directly in the loop body. The `file_operations` field shows example operations reachable from repeated calls through resolved, inline helpers. An operation can be conditional. The project may already have a related [blocking finding](./supporting-systems.md). A standalone filesystem call does not by itself qualify an input-sized loop for this pass.

Names such as `setup`, `startup`, `shutdown`, `close` and `teardown` and source paths such as `_trio.py` are hints. They can misclassify a frequently used helper. The default report keeps these loops visible.

## Read the evidence

The analysis starts at each coroutine and follows direct, resolved project calls, including ordinary synchronous helpers. Passing a function to a recognized executor wrapper does not expose its body to the loop. Each finding identifies one loop with one example route touching your file selection.

| JSON `kind` | Evidence |
|---|---|
| `large_range` | A built-in `range` with literal integer arguments has at least 10,000 elements. The threshold is a review heuristic. |
| `busy_loop` | A literal `while True` has no visible early exit in its body. A call may still raise an exception that exits the loop. |
| `input_loop` | An iterable name or attribute has an unknown iteration count and the body repeatedly calls project code. Check whether real inputs can grow large. |

An `await` can finish synchronously. Strato follows direct awaits of undecorated project coroutines whose own awaits all meet the same condition. A reachable `await` of an unknown target, an unresolved cycle, an async context manager or async iteration prevents this conclusion. A possible suspension anywhere in a loop body is enough to skip it, even if it only occurs on some branches.

JSON version `1.0` contains `diagnostics`, `filtered`, `coverage`, `warnings` and `exit_code`. Each diagnostic includes the rule `code`, loop `file`, one-based `line` and `column`, `kind`, optional `iterations`, and a `chain` of definitions. Inspect `repeated_calls` for synchronous helper names and `immediate_awaits` for directly awaited coroutine names that have no known suspension point.

## Scope and exit codes

This pass skips generator bodies, loops with an explicit break, return or raise, and calls with ambiguous or conditional resolution. A branch can control whether a known call runs without changing which function it calls. Strato keeps such routes when the guard contributes only uncertainty about execution. It does not bound individual call durations or detect every expensive comprehension, callback, dynamic iterator or CPU-intensive statement. Small inputs and cheap operations may finish quickly. No finding guarantees a stall, and a clean scan cannot establish responsiveness.

`--high-only` counts only high-priority loops toward the finding budget and failure policy. The top-level `filtered` count records how many loops the option omitted. Coverage policies still apply, including `--strict`.

[Project scope and coverage options](./supporting-systems.md) apply. Each coroutine is already considered independently, so `--public-api` adds no entries. The project severity, failure threshold and finding budget apply to starvation findings separately. Blocking waivers and configured baselines do not hide loop findings. An explicit `--baseline` is rejected.

Expect **0** when policy passes, **1** for a failed finding or coverage policy, **2** for invalid options, configuration or I/O errors and **3** when no selected source can be analyzed.
