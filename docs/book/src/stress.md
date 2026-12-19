# Test responsiveness under slow I/O

Use `strato stress` to find out whether slow filesystem calls on the asyncio thread could delay other tasks. The command adds a fixed pause before each supported call and measures how late a 1 ms timer runs.

**Use a trusted test workload with disposable data.** The command runs with your permissions. It still performs the real reads, writes and other operations. Added delays can compound in loops and trigger application timeouts. Start small.

## Reproduce a stall

Work in [examples/stress](https://github.com/bureauofmissingtools/strato/tree/main/examples/stress) or save this as `main.py` in an empty directory. Use the standard asyncio event loop.

```python
{{#include ../../../examples/stress/main.py}}
```

Give the file open a 20 ms delay. Set a 5 ms budget for the worst timer lag.

```bash
strato stress --filesystem-delay 20ms --max-lag-ms 5 -- python main.py
strato report strato-stress.json --output json
```

Expect the first command to exit **1**. Even though the script succeeds, the timer runs late while `preview` opens the file. Run the second command separately if your shell stops on errors. Expect **exit 0**, `stress.injections` of 1, a `builtins.open` site and `timer_lag.max_ms` above 5. The recording includes the artificial delay. Use [record](./runtime.md) for ordinary measurements.

On Python 3.9 or newer, try putting the whole `with` block in a synchronous helper and awaiting it with `asyncio.to_thread`. Repeat the test. Expect **zero injections** because worker threads run at their ordinary speed. Check that your test still exercises the helper and verifies its output. A quiet run can also mean the probe missed the operation.

## Compare against a control

Choose `--paired` only when the command is safe to run **three times**. Each run starts a new process with the same command and working directory. Files and other side effects persist across runs. The first run can warm filesystem caches. For process-local warm-up, prepare the interpreter and application inside the workload before starting the measured loop.

Try the original example with a 100 ms delay and a 60 ms budget.

```bash
strato stress --paired --filesystem-delay 100ms --max-lag-ms 60 -- python main.py
strato report strato-stress.json
```

The warm-up and control use the same profiler, filesystem hooks and 1 ms timer as the final run. Only the final run injects delays. Expect **exit 1** if the control stays within budget and the injected run exceeds it. Run the report separately to see all three maximum lags, the signed difference between injected and control maxima, and the outcome. Expect **exit 0** from the report. In JSON, `paired.delta_ms` holds the difference and `paired.outcome` explains the decision. The usual site and timer fields describe only the injected run.

| Outcome | Exit | Interpretation |
|---|---:|---|
| `injected_over_budget` | 1 | Only the delayed run crossed the budget among the two measured runs. |
| `control_over_budget` | 0 | The control already exceeded the budget. Investigate ordinary lag and profiler overhead. |
| `no_injections` | 0 | No supported call received a delay. Check coverage before interpreting lag. |
| `within_budget` | 0 | Both measured runs stayed within budget. |
| `measured` | 0 | No budget was requested. |
| `mismatched_workload` | 2 | Control and injected loop counts or call counts by site differed, or calls were dropped. The difference is null. |

The comparison checks site, operation and count, without comparing arguments or results. Run several pairs to assess scheduling noise. A difference between peaks alone cannot establish which operation caused the lag. Use single-run mode if any budget overrun must fail.

The first failed child stops the experiment with that child's status. Missing timer samples or incomplete profiling in any phase stop it with exit 2. These early stops leave the previous recording untouched. A completed comparison replaces the output even if the workloads differ or the budget fails.

## Run a test suite

Pass a command such as `-- python -m pytest tests/test_preview.py` using your test environment's interpreter. Choose a representative input and a budget above the scheduling noise you see in repeated runs. The installation and [probe coverage limits](./runtime.md#check-probe-coverage) for recording also apply here.

| Option | Behavior |
|---|---|
| `--filesystem-delay MS` | Required delay per call, above zero and at most 1000 ms. Accepts `5` or `5ms`. |
| `--paired` | Run a warm-up, control and delayed workload. See [comparison outcomes](#compare-against-a-control). |
| `--max-lag-ms MS` | Optional positive limit on the maximum timer lag. The report's separate 10 ms threshold counts slow events. |
| `--root DIR` | Restrict delays to calls made from Python source files under this directory. Defaults to the working directory. |
| `--output FILE` | Save the recording to this file. Defaults to `strato-stress.json`. Single-run mode replaces an existing file after a completed recording, including on budget or workload failure. |

In single-run mode a failing child command takes precedence and keeps its status. For a successful child, exit 1 means the measured lag exceeded the budget. Exit 2 means setup or recording failed, the probe could not profile every loop run, no standard loop ran, or a budget was requested without a timer sample. Otherwise expect exit 0. Zero injections produce a separate notice. The summary goes to stderr and each child's output stays visible.

## What receives a delay

The probe watches the current loop thread. It uses the file of the **calling code** to decide whether to inject a delay. The file being accessed can be anywhere. Keep third-party code and virtual environments outside `--root` if you want to exclude them.

- `builtins.open` and `os.open`, `os.read`, `os.write`, `os.fsync`, `os.stat`, `os.listdir` and `os.scandir`. Descriptor operations also include pipes and other non-file descriptors.
- `os.path.exists`, `os.path.isfile`, `os.path.isdir` and `glob.glob`.
- `pathlib.Path` methods `open`, `stat`, `exists`, `is_file`, `is_dir`, `read_text`, `read_bytes`, `write_text` and `write_bytes`.

Calls that raise an exception also receive a delay. The probe skips workers, code without a source filename and calls from outside the root. It cannot exercise every filesystem operation, including individual buffered reads and writes on an open file. A stress recording lists only delayed sites. Timer lag can also include other work, scheduling pressure and profiler overhead.
