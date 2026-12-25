# Accuracy checks on pinned Python sources

Run these checks from the repository root with Python 3.12 and a release build.

```sh
cargo build --release --locked -p strato_cli
python3 -m unittest discover -s tests/accuracy
python3 tests/accuracy/check.py target/release/strato --fetch
```

A successful run prints 14 `OK` lines and exits 0. Repeat `--project NAME` to select a subset. After the first download, omit `--fetch` to use only the local archive cache. The [Linux wheel job](../../.github/workflows/checks.yml) runs the same checks against the installed CLI.

## What is scored

The runner stages all Python files and stubs from each [benchmark archive](../../benchmark/packages.json) in an isolated directory. It never installs, imports or runs the projects. The [review pins](pins.json) lock the archive SHA-256 values and Python source counts separately so a performance update cannot silently change the accuracy inputs.

Each scan uses `check . --public-api --all-paths --no-cache --python-version 3.12 --output json`. Public API mode lets a library entry run with inputs that callers elsewhere in the package may never supply. The [reviews](reviews.py) name the async entries or call prefixes being scored. Within those scopes, require the exact chain of function names, intervention file and line, terminal file and line, diagnostic code and multiplicity. Missing, duplicate or unexpected findings fail the check. So do missing reviewed definitions, partial source inventories, suppressions, non-import warnings and inconsistent reports. Missing dependencies can cause import warnings and unresolved calls.

Two Codex threads independently read the pinned sources. The second reviewed the selected functions and proposed controls without using Strato's reports to decide expected behavior. These are source judgments about feasible paths. No human adjudication or production traces were used. The cases are deliberately selected for regression testing. They cannot estimate precision or recall on unreviewed paths.

## Review evidence

| Target | Expected behavior in the original source |
|---|---|
| aiosmtpd 1.4.6 | In `handlers.py`, `Proxy.handle_DATA` calls `_deliver` at 143. The client at 156 omits the local hostname, so [Python 3.12 SMTP](https://github.com/python/cpython/blob/v3.12.3/Lib/smtplib.py#L229-L275) can resolve it. Connect, message delivery and QUIT block at 157, 159 and 161. |
| python-telegram-bot 22.0 | Three downloads in `telegram/_files/file.py` call `is_local_file` at 189, 277 and 349. All reach `Path.is_file` in `_utils/files.py` at 91. Local decryption, copying, remote output and local reads add six direct sites. The caller's output stream at 292 may be in memory. |
| Uvicorn 0.34.2 | `Server.startup` in `server.py` can take the Unix socket branch with no passed sockets or file descriptor. An existing path triggers the existence check, stat and chmod at 150, 151 and 155. |
| Jupyter Server 2.16.0 | In `largefilemanager.py`, a later upload chunk takes `save → _save_large_file`. Link checks and opening the file at 152–154 run inline. Only the write at 155 runs on a worker. Other branches of `save` are outside this review. |
| Tracecat [9bbeb9a](https://github.com/tracecathq/tracecat/blob/9bbeb9a579f18fcd9ea11c097bd1ce8d290c9d93/tracecat/ssh.py) | In `ssh.py`, directory creation at 198 and chmod at 207 surround an async write. The agent startup and both synchronous helper callbacks are passed to `asyncio.to_thread` at 50, 144 and 183. |
| Starlette 0.46.2 | In `staticfiles.py`, response lookups at 117, 135 and 146 and the configuration stat at 193 run on workers. |
| aiofiles 24.1.0 | In `threadpool/__init__.py`, `_open` binds a partial at 81. The executor invokes the aliased built-in open at 92. |
| Flower 2.0.1 | In `api/tasks.py`, `TaskApply.post` dispatches the result wait at 139–140. The task selected from the registry at runtime is unresolved. This check makes no claim about the cost of publishing it. |

The eight originals cover 21 positive paths and seven entries expected to have no findings. Five temporary edits deliberately execute worker operations inline. These add eight expected paths, including two realpath calls and a stat through Starlette's lookup helper. Flower also has a worker control with a known sleep in place of the dynamically dispatched result wait. The sleep must appear only when the callback runs inline.

## Updating a pin

Read the new source and its callers before looking at analyzer output. Have a second reviewer check each reachable operation and each safe branch independently. Record the conditions and exact sites, update the archive digest, and run the original and altered cases against both builds. Investigate each disagreement before changing expectations. Keep the downloaded sources and generated reports out of Git.
