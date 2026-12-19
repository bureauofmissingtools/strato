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

Measure [event-loop lag](./runtime.md) with realistic inputs before deciding on a change. For long computations, consider moving the work to a process pool. If it can be split safely, process a batch and then yield with `await asyncio.sleep(0)`. Check that the intermediate state is safe to expose and consider cancellation between batches. A checkpoint on every iteration can add substantial overhead.

## Read the evidence

The analysis starts at each coroutine and follows direct, resolved project calls, including ordinary synchronous helpers. Passing a function to a recognized executor wrapper does not expose its body to the loop. Each finding identifies one loop with one example route touching your file selection.

| JSON `kind` | Evidence |
|---|---|
| `large_range` | A built-in `range` with literal integer arguments has at least 10,000 elements. The threshold is a review heuristic. |
| `busy_loop` | A literal `while True` has no visible early exit in its body. A call may still raise an exception that exits the loop. |
| `input_loop` | An iterable name or attribute has an unknown iteration count and the body repeatedly calls project code. Check whether real inputs can grow large. |

An `await` can finish synchronously. Strato follows direct awaits of undecorated project coroutines whose own awaits all meet the same condition. A reachable `await` of an unknown target, an unresolved cycle, an async context manager or async iteration prevents this conclusion. A possible suspension anywhere in a loop body is enough to skip it, even if it only occurs on some branches.

JSON version `1.0` contains `diagnostics`, `coverage`, `warnings` and `exit_code`. Each diagnostic includes the rule `code`, loop `file`, one-based `line` and `column`, `kind`, optional `iterations`, and a `chain` of definitions. Inspect `repeated_calls` for synchronous helper names and `immediate_awaits` for directly awaited coroutine names that have no known suspension point.

## Scope and exit codes

This pass skips generator bodies, loops with an explicit break, return or raise, and calls with ambiguous or conditional resolution. It does not bound individual call durations or detect every expensive comprehension, callback, dynamic iterator or CPU-intensive statement. Small inputs and cheap operations may finish quickly. No finding guarantees a stall, and a clean scan cannot establish responsiveness.

[Project scope and coverage options](./supporting-systems.md) apply. Each coroutine is already considered independently, so `--public-api` adds no entries. The project severity, failure threshold and finding budget apply to starvation findings separately. Blocking waivers and configured baselines do not hide loop findings. An explicit `--baseline` is rejected.

Expect **0** when policy passes, **1** for a failed finding or coverage policy, **2** for invalid options, configuration or I/O errors and **3** when no selected source can be analyzed.
