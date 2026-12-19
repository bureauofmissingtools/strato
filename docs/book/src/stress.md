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

## Run a test suite

Pass a command such as `-- python -m pytest tests/test_preview.py` using your test environment's interpreter. Choose a representative input and a budget above the scheduling noise you see in repeated runs. The installation and [probe coverage limits](./runtime.md#check-probe-coverage) for recording also apply here.

| Option | Behavior |
|---|---|
| `--filesystem-delay MS` | Required delay per call, above zero and at most 1000 ms. Accepts `5` or `5ms`. |
| `--max-lag-ms MS` | Optional positive limit on the maximum timer lag. The report's separate 10 ms threshold counts slow events. |
| `--root DIR` | Restrict delays to calls made from Python source files under this directory. Defaults to the working directory. |
| `--output FILE` | Save the recording to this file. Defaults to `strato-stress.json`. A completed recording replaces an existing file, including on budget or workload failure. |

A failing child command takes precedence and keeps its status. For a successful child, exit 1 means the measured lag exceeded the budget. Exit 2 means setup or recording failed, the probe could not profile every loop run, no standard loop ran, or a budget was requested without a timer sample. Otherwise expect exit 0. Zero injections produce a separate notice. The summary goes to stderr and the child's output stays visible.

## What receives a delay

The probe watches the current loop thread. It uses the file of the **calling code** to decide whether to inject a delay. The file being accessed can be anywhere. Keep third-party code and virtual environments outside `--root` if you want to exclude them.

- `builtins.open` and `os.open`, `os.read`, `os.write`, `os.fsync`, `os.stat`, `os.listdir` and `os.scandir`. Descriptor operations also include pipes and other non-file descriptors.
- `os.path.exists`, `os.path.isfile`, `os.path.isdir` and `glob.glob`.
- `pathlib.Path` methods `open`, `stat`, `exists`, `is_file`, `is_dir`, `read_text`, `read_bytes`, `write_text` and `write_bytes`.

Calls that raise an exception also receive a delay. The probe skips workers, code without a source filename and calls from outside the root. It cannot exercise every filesystem operation, including individual buffered reads and writes on an open file. A stress recording lists only delayed sites. Timer lag can also include other work, scheduling pressure and profiler overhead.
