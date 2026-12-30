# Accuracy checks on pinned Python sources

Run these checks from the repository root with Python 3.12 and a release build.

```sh
cargo build --release --locked -p strato_cli
python3 -m unittest discover -s tests/accuracy
python3 tests/accuracy/check.py target/release/strato --fetch
```

A successful run checks **52 projects**, prints one `OK` line for each of 75 scans and exits 0. Repeat `--project NAME` to select a subset. After the first download, omit `--fetch` to use only the local archive cache. The [Linux wheel job](../../.github/workflows/checks.yml) runs the same checks against the installed CLI.

For an audit, add `--audit-dir /tmp/strato-before` and repeat with a second binary and a fresh directory. Each project and variant gets an isolated source tree, the full `report.json` and per-scope counts in `scores.json`. A mismatch still exits 1 after checking the remaining cases. Inspect both reports and source before classifying discrepancies. A changed chain can count as both missing and unexpected for a single operation.

## What is scored

The runner stages the selected Python files and stubs from each pinned archive in an isolated directory with an empty Python environment. It never installs, imports or runs the projects. The [review pins](pins.json) lock archive hashes and Python source counts. All 52 projects use the [performance archives](../../benchmark/packages.json), covering 40,805 Python files plus stubs. The runner rejects an unpaired project or a different archive hash before scanning. Scrapy uses 2.13.2 in both suites.

Each scan uses `check . --public-api --all-paths --no-cache --python-version 3.12 --output json`. Public API mode lets a library entry run with inputs that callers elsewhere in the package may never supply. The [original reviews](reviews.py) and [application cases](cases/) name the async entries or call prefixes being scored. Within those scopes, require the exact chain of function names, intervention file and line, terminal file and line, diagnostic code and multiplicity. Missing, duplicate or unexpected findings fail the check. So do missing reviewed definitions, partial source inventories, suppressions, non-import warnings and inconsistent reports. Missing dependencies can cause import warnings and unresolved calls.

## Quality and latency measurements

For coverage measurements, use Python 3.14 to parse newer syntax in
Polar and Home Assistant. Strato still analyzes the same sources with
`--python-version 3.12`.

```sh
uv run --no-project --python 3.14 tests/accuracy/check.py target/release/strato --fetch --metrics /tmp/strato-accuracy.json
```

The JSON file includes one row per project and variant, including on a
completed run with mismatches. Use a new output path. The Linux wheel job keeps this file for 14 days and shows the seven
platforms in its summary. Compare like variants. A synthetic caller or a
deliberately inlined operation changes what can be reached.

| Question | Measurement |
| --- | --- |
| Where could a developer intervene? | Count distinct file, line and column combinations at async intervention sites and terminal operations across the full report. Several paths can share one fix, and a shared helper change can address several sites. |
| How often is resolution incomplete? | Match Strato's explicit unresolved positions to distinct call starts in async bodies. Nested synchronous bodies and implicit operations are excluded. `async_positions_without_gap_fraction` measures the share without a reported gap. It cannot prove target correctness or account for missing dependencies. Python files the host parser cannot inspect are listed separately. |
| How often do quiet controls trigger? | Count each reviewed quiet scope with any finding once, divided by the number of reviewed quiet scopes. The rate is null without controls. Review `missing` and `unexpected` separately. This sample cannot estimate the false-positive rate on arbitrary production code. |
| When does the first useful result arrive? | Time from launch to receipt of the stdout chunk completing the first diagnostic that exactly matches a reviewed path. `first_reviewed_rank` is one-based. Both values are null if no reviewed path matched. These are single cold CLI observations, including serialization and pipe buffering. |

For repeated wall time, shared edits and peak memory, run the
[performance suite](../../benchmark/README.md#saas-backends). The quality
measurements run separately so Python parsing and pipe reads do not affect
performance comparisons.

## Application cases

The 44 JSON case files check 375 expected paths and 122 entries expected to stay quiet. Some quiet entries exercise unknown dispatch. Silence there does not prove safety. The [original eight cases](#original-cases) have separate expectations.

The initial review of the 17 projects previously covered only by performance benchmarks added 76 path checks and 59 quiet entries to the JSON cases. Reviewers compared all 295 paths from the unmodified archives against source, grouping repeated call chains by operation. They also looked for missed operations, checked guards and worker boundaries, and reviewed the controlled variants. Selected checks cannot estimate precision or recall across the packages. For instance, the aiosqlite findings are in packaged tests, and unresolved calls can hide other work.

Ten extra scans stage a [caller](callers/) as `strato_caller.py` beside the original sources. APScheduler, Click, Jinja2, Pydantic, Scrapy, SQLAlchemy and websockets compare inline and worker calls. The aiobotocore, AsyncSSH and HTTPX callers distinguish real files from memory streams. The first scan always uses the original archive. Click and Pydantic have only caller cases, so the original scan requires zero findings. The caller scan repeats any native checks. The runner removes the caller before staging an inline control.

The [follow-up audit](https://linear.app/missing-tools/issue/BUE-457) adds checks for TLS file loads, redirects, subprocesses, file metadata and streaming operations. It checks synchronous database execution with SQLAlchemy source present, default SSH key selection and a direct websocket connection with proxies disabled. The Scrapy caller selects concrete queue and feed classes. The original scan leaves runtime-selected implementations unresolved.

Five more [inline controls](reviews.py) turn quiet entries into positive checks. In temporary copies, aiobotocore and ARQ use blocking sleeps, Scrapy replaces a deferred wait with a sleep, and Notebook checks the filesystem directly. FastAPI first dispatches a known file open to a worker and then calls it inline. Every project has at least one expected blocking path across its scans.

A second Home Assistant scan adds a temporary [caller](reviews.py) outside the framework. Its call to the same frame helper must still reach the cross-thread future wait. Both scans require the template worker join and check the same in-package callers. They also check every path ending at the three environment probes. Seven public entries can each reach three filesystem checks during YAML package loading. Four paths through system information can race with the executor warming the caches. Any other caller reaching those probes fails the check.

Two additional [route checks](reviews.py) reject impossible direct calls in Dask Distributed and LiteLLM. Each also requires a chain through the intermediate helper to prevent a blanket suppression from passing.

Each JSON object names a module and async entry. A path row contains the intervention line, terminal line and operation, optionally followed by the ordered helper names, terminal file, diagnostic code and intervention file. Both files default to the entry module. The intervention can be inside an async helper in another module. The default code is STRATO001 for direct calls and STRATO002 for transitive calls. An optional `prefix` selects one helper chain within the entry. An empty `paths` list requires silence for the entire entry.

### Seven SaaS backends

The [seven pinned backends](../../benchmark/README.md#saas-backends) add
20 expected paths and seven quiet entries. Each row describes a specific
source judgment. The runner checks all paths within the named scope.

| Backend | Positive case | Quiet control |
| --- | --- | --- |
| Agenta | Listing bundled app starters walks the local directory and reads manifests. | Agent starters await the mounts service. |
| AutoGPT Platform | A local file input resolves the candidate and base directories in the containment helper. Only the direct helper prefix is scored. | Google Sheets reads run via `asyncio.to_thread`. |
| JamAIBase | On a thumbnail cache miss, embedding a document can open an icon. Exporting data creates a temporary directory. | Importing table data reads the upload asynchronously into memory. |
| Onyx | The SMTP branch of password reset connects, optionally negotiates TLS and logs in, then sends the message. The prefix excludes other mail providers. | The token backoff check runs off-thread. |
| Polar | HTTP request middleware opens and reads scheduler counters and opens the cgroup counters file. | The credit note upload runs off-thread. |
| PostHog | Batch export monitoring can read the ClickHouse password file on both ping and query. Query tagging can invoke Git on a cold cache without an injected revision. | BigQuery table creation runs off-thread. |
| Skyvern | Download polling walks the directory and tests local file existence. | File hashing runs off-thread. |

## Original cases

Two Codex threads independently read the original eight pinned sources. The second reviewed the selected functions and proposed controls without using Strato's reports to decide expected behavior. These are source judgments about feasible paths. No human adjudication or production traces were used. The cases are deliberately selected for regression testing. They cannot estimate precision or recall on unreviewed paths.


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

## Adding or updating cases

Update [packages.json](../../benchmark/packages.json) and [pins.json](pins.json) together. Audit each new project, synthetic control or changed pin once. Read the source and callers, compare with the full report, and inspect disagreements before editing expectations. Distinguish unreachable chains, genuine blocking, unknown dispatch and low-impact work. Look for missed operations around the same boundaries. Record the experiment, evidence and remaining limitations in Linear. Keep archives and generated reports out of Git. Check the selected cases on both the baseline and the candidate.
