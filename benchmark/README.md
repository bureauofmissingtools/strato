# Strato performance benchmarks

See the [PostHog cold scan and peak memory results](cold-2027-01-02.md),
[large-project results](performance-2027-01-02.md),
[ty inference results](inference-2026-12-26.md),
[earlier peak memory comparison](memory-2026-12-26.md),
[installed-package benchmarks](performance-2026-12-26-fresh.md) and
[earlier Linux results](performance-2026-12-26.md) for release comparisons,
async-doctor measurements and profile-guided builds.

The [Performance workflow](../.github/workflows/performance.yml) checks **59 workloads**
on pull requests and pushes to main. They include the same 52 pinned projects as the
[accuracy suite](../tests/accuracy/README.md), six controlled cases and one mixed stack.
Each round times five separate invocations of `strato check . --output json`.
The runner never installs, imports or runs
the projects it scans.

## How CI decides

Compare the proposed merge with its pull request base, or a push to main with
the previous main tip. CI builds both revisions with the locked release profile
and uses the candidate runner and inputs for both. This gives even a newly
added workload a baseline on the same host.

For each case, compare the median wall time of **each of the five phases**
separately with CLI defaults and with the explicit syntax cache. A slowdown
must exceed **both 15% of the baseline and 10 ms**. Exactly 15% or exactly
10 ms does not count. A change from 100 to 116 ms qualifies. Neither 20 to
29 ms nor 500 to 550 ms qualifies. Memory is reported separately.

CI discards one warm-up and takes three samples per build. For any suspected
regression it repeats that case in reverse build order with at least five
measured rounds per build. Only a second breach in the same phase counts.
The job checks all workloads before failing for regressions. The workflow
summary lists medians, deltas and outcomes by case and mode. Inspect the log
for the case, phase, before and after times and deltas. The workflow retains
both modes' JSON artifacts for 14 days, including baseline measurements,
confirmation samples and the list of confirmed phases in `regressions`.

## Run and compare

Use Linux or macOS, Python 3.12 and the repository's Rust toolchain. The runner
uses the Python standard library. To reproduce CI, save a release binary
from the base revision, then build the candidate in the current checkout.
For example, from the repository root with a local `origin/main` ref:

```sh
git worktree add --detach ../strato-base origin/main
(cd ../strato-base && cargo build --release --locked -p strato_cli)
cargo build --release --locked -p strato_cli
base=../strato-base/target/release/strato
python3 benchmark/run.py --suite all --fetch --compare-binary "$base" --samples 3 --defaults \
    --output benchmark/results/defaults.json
python3 benchmark/run.py --suite all --fetch --compare-binary "$base" --samples 3 \
    --output benchmark/results/explicit.json
```

Exit 0 means no confirmed regression among comparable cases. Exit 1 means
a regression and exit 2 indicates a setup or measurement error. A changed
input hash stops the comparison. Different reports between builds produce a
warning and withhold deltas for that case. Review the report changes separately.
A mismatch with the same build's uncached control is always an error.

### Compare with a saved run

For a local experiment, take a baseline on a quiet machine. With `--compare`
the same strict thresholds apply in a single pass. The runner cannot repeat a
saved binary from JSON. Use `--compare-binary` to confirm the result.

```sh
cargo build --release --locked -p strato_cli
python3 benchmark/run.py --suite all --fetch --output benchmark/results/before.json
```

Rebuild after changing Strato, then repeat on the same machine.

```sh
cargo build --release --locked -p strato_cli
python3 benchmark/run.py --suite all --compare benchmark/results/before.json \
    --output benchmark/results/after.json
```

Use `--binary PATH` to test another build. Keep the same runner, inputs, build
profile, power settings and thread counts for both runs. Run one benchmark at a
time. The default is one discarded warm-up round and five measured rounds per
case. Allow several minutes for the full suite.

The table reports median milliseconds for each phase and the largest measured
peak RSS in MiB across phases. Comparison percentages follow the same column
order. Negative means faster or less memory. Compare each workload separately.
Look at the raw samples before attributing a small difference to a code change.

### Smaller runs

```sh
# No network or third-party sources required
python3 benchmark/run.py --list
python3 benchmark/run.py --suite controlled
python3 benchmark/run.py --case recursive --case pipeline --samples 1 --warmups 0

# Reproduce both 500-source measurements or focus on two packages
python3 benchmark/run.py --suite reference --fetch --samples 7 --host my-workstation
python3 benchmark/run.py --case httpx --case sqlalchemy --fetch
python3 benchmark/run.py --suite applications --fetch
python3 benchmark/run.py --suite saas --fetch
```

The default suite is `controlled`. Use `--suite packages` for the 23 library
cases or `--suite applications` for the 29 application cases.
`--fetch` permits downloads of missing PyPI wheels and pinned
GitHub ZIPs. Every use checks the SHA-256 digests in [packages.json](packages.json). Only `.py` and
`.pyi` members are copied into temporary projects. Once populated,
`benchmark/.wheels/` can be reused offline or removed. Results in
`benchmark/results/` and the wheel cache are ignored by Git.

## Workloads

| Case | What the scan exercises |
| --- | --- |
| `service` | A six-module export API and replay worker with a cached file lookup, HTTP retries and thread offloading |
| `offload` | 100 async jobs safely dispatching the same blocking helper via `asyncio.to_thread` |
| `pipeline` | An async worker reaching a blocker through 64 modules with aliased imports |
| `recursive` | A mutually recursive tree walk with a conditional blocking branch |
| `shared-500` | 499 entry modules calling one helper, with `--all-paths` to measure expanded output |
| `grouped-800` | 800 jobs sharing one helper, measuring memory and grouping 800 paths into one diagnostic |
| `stack-500` | The export service plus 494 real source files and one stub from 13 packages in a single analysis |

The first six are controlled cases. `--suite reference` selects the two
500-source cases for profiling. They use the same rule as every other case.
The mixed case treats all packages as first-party code, like a repository
that vendors its stack. Compare it with the individual package runs to see the
effect of analyzing imports together.

### Applications

| Case | Sources | Existing async path edited |
| --- | --- | --- |
| `apache-airflow-core` | Apache Airflow Core 3.0.2 | JWT validation key lookup |
| `bentoml` | BentoML 1.4.15 | HTTP context middleware |
| `chainlit` | Chainlit 2.5.5 | Public file handler |
| `dagster` | Dagster 1.10.21 | gRPC repository listing |
| `datasette` | Datasette 0.65.1 | Template rendering |
| `distributed` | Dask Distributed 2025.5.1 | Server file upload |
| `flower` | Flower 2.0.1 | Celery task API before dispatching the result wait to an executor |
| `freqtrade` | Freqtrade 2025.5 | Web UI version lookup |
| `gradio` | Gradio 5.33.0 | Audio streaming output |
| `homeassistant` | Home Assistant 2025.6.2 | WebSocket template rendering |
| `jupyter-server` | Jupyter Server 2.16.0 | Notebook contents handler before saving a file |
| `jupyterhub` | JupyterHub 5.3.0 | User initialization and authentication state |
| `jupyterlab` | JupyterLab 4.4.3 | Async subprocess launch |
| `kopf` | Kopf 1.38.0 | API session shutdown |
| `litellm` | LiteLLM 1.72.6 | S3 cache write |
| `mitmproxy` | mitmproxy 11.0.2 | Flow file loading |
| `mlflow` | MLflow 2.22.0 | Anthropic tracing session setup |
| `notebook` | Jupyter Notebook 7.4.3 | Tree handler file check |
| `open-webui` | Open WebUI 0.6.15 | ComfyUI image generation |
| `prefect` | Prefect 3.4.7 | Webhook validation |
| `streamlit` | Streamlit 1.45.1 | Web server startup before the runtime starts |
| `tracecat` | [Tracecat backend](https://github.com/TracecatHQ/tracecat/tree/9bbeb9a579f18fcd9ea11c097bd1ce8d290c9d93/tracecat) | Worker startup before connecting to Temporal |

Each application edit inserts a synchronous debug log write before a unique
statement in the pinned code. The 21 wheel cases scan the Python sources shipped
in each wheel. Tracecat scans the `tracecat/` backend package from the pinned
archive, excluding the frontend and repository tests. The workloads measure
static analysis without starting servers, workers or brokers.

### SaaS backends

`--suite saas` selects seven of the application cases. Each also appears
once in `--suite all`. The benchmark inserts the debug write into a shared
helper so that a single edit affects callers in other parts of the backend.
The CI summary shows path counts before and after the edit, edited timings
with and without reuse, and peak RSS. Compare the two edited phases on the
same build to see the effect of reuse. The [accuracy runner](../tests/accuracy/README.md)
measures reviewed findings on the untouched sources.

| Case and revision | Python files | Import roots or packages staged | Shared helper edited |
| --- | ---: | --- | --- |
| [`agenta` 013c822](https://github.com/agenta-ai/agenta/tree/013c822b2e75ba9692db16d16d8882f86992f20d) | 1,016 | `api/oss` | List bundled app starters |
| [`autogpt` 5b8cc8d](https://github.com/Significant-Gravitas/AutoGPT/tree/5b8cc8d9cd4cf7f6c5c0a873c37732f96e1d6bcd) | 2,425 | `autogpt_platform/backend/backend` | Discover registered blocks |
| [`jamaibase` b5d4c96](https://github.com/EmbeddedLLM/JamAIBase/tree/b5d4c96ea88faf2b4da2066b6db0d2b2b893ea46) | 70 | `services/api/src/owl` | Load the document thumbnail icon |
| [`onyx` 8d1aeb2](https://github.com/onyx-dot-app/onyx/tree/8d1aeb2b7abe35eb007ba3a234abb58dc8b30073) | 1,699 | `backend/onyx` | Initialize shared shard specifications |
| [`polar` d042fbe](https://github.com/polarsource/polar/tree/d042fbe58fa19fb6370152a2036fa735712bb07b) | 1,233 | `server/polar` | Hash a versioned static file |
| [`posthog` 91bf421](https://github.com/PostHog/posthog/tree/91bf421c3992a75773e7b2a5194978f76b57fa22) | 18,057 | `posthog/, products/` | Read the rotating ClickHouse password file |
| [`skyvern` a981d38](https://github.com/Skyvern-AI/skyvern/tree/a981d380cad924f033f874731ae7f8d83b305d88) | 839 | `skyvern/{forge,services,webeye,utils,core}, config.py and __init__.py` | Read cgroup membership for browser health checks |

`packages.json` pins the ZIP hash, the prefix to strip and the included
paths relative to the import root. For these seven cases the runner excludes
test directories and files, `conftest.py`, migrations and Alembic. This keeps
production imports together while omitting frontends and unrelated services.
AutoGPT Platform is source-available under [PolyForm Shield](https://github.com/Significant-Gravitas/AutoGPT/blob/5b8cc8d9cd4cf7f6c5c0a873c37732f96e1d6bcd/README.md#license).
Archives and reports stay out of Git.

### Packages

| Package cases | Area |
| --- | --- |
| FastAPI, Starlette, Uvicorn, websockets | Routing, middleware, servers and protocols |
| HTTPX, HTTP Core, aiobotocore, AsyncSSH | HTTP, cloud clients and remote sessions |
| SQLAlchemy, Tortoise ORM, Redis, aiosqlite, aiofiles | Persistence, caching, file access and sync/async adapters |
| arq, APScheduler, aiosmtpd, Scrapy | Workers, scheduling, mail and crawling |
| discord.py, python-telegram-bot, MCP | Event handlers, bots and tool servers |
| Pydantic, Jinja2, Click | Model construction, templates and synchronous CLI code |

These snapshots cover the Python sources shipped in each wheel. Optional and
transitive dependencies can be absent. Expect unresolved calls and import
warnings. The JSON records both counts. Use the regression suite for accuracy
questions. To add a package, pin its exact wheel URL, SHA-256 and an existing
source module to edit in [packages.json](packages.json). Add or update the
[reviewed accuracy checks](../tests/accuracy/README.md) for the same archive. Run the case with
`--fetch`. For applications include an exact `insert_before` line with indentation.
For a repository ZIP, set `prefix` to the archive root and application directory
with a trailing slash. The runner strips the archive root. Keep the number of
sources in the mixed case fixed when updating pins.

## Measurement protocol

| Phase | Source and syntax cache at process start |
| --- | --- |
| `fresh` | Original sources, new directory, no session or syntax cache |
| `unchanged` | Original sources, reuse eligible state from the fresh scan |
| `edited` | One changed file, reuse eligible state from the unchanged scan |
| `no-cache` | Original sources with `--no-cache` |
| `edited-no-cache` | Identical one-file edit with `--no-cache` |

Each round alternates which block goes first, the three cache-enabled scans
or the two controls. Each block gets a separate temporary tree. Removing the
cached tree releases its live worker before the controls need the same memory. Every edited run starts from the same
original state. Controlled and mixed cases change the shared retry delay.
Individual package cases append an async debug snapshot writer to a selected
module. This adds a file write even in normally clean packages.

Keep the resolver environment fixed. Strato can still analyze installed Python
files outside the staged project. The [profile](profile-stack-500.md#a-benchmark-variable-worth-controlling)
shows how this affects coverage and timing.

The runner targets Python 3.12 and clears `VIRTUAL_ENV`, `CONDA_PREFIX` and
`PYTHONPATH` for scans. By default the runner explicitly enables the syntax cache for
comparisons with earlier results. Pass `--defaults` to omit the cache setting
and verify that the CLI creates no cache files. Use the same mode on both
sides of a comparison. Each round uses a new directory so the fresh sample
has neither a reusable session nor a syntax cache. The OS page cache stays warm. A small launcher times
process creation through exit with a monotonic clock and reads peak RSS. On Linux
it also checks the matching worker's lifetime high-water mark in `/proc`
after timing. RSS is the largest individual process peak, not a sum. A
worker's peak includes earlier checks in the same round. Timing includes JSON output to a temporary file. Downloading,
staging, cache cleanup, editing, launcher startup and report validation are
outside the interval.

The runner accepts exits 0 and 1 with matching complete reports. It checks the
source inventory, diagnostic path totals, all 499 distinct intervention files
and the 800-path group. It rejects inconsistent reports for identical sources
across controls, repetitions and warm-ups. Report hashes omit the CLI version.
The result file records the binary digest, checkout revision, local toolchain,
host details, input sizes, hashes, report counts, wall times and peak RSS samples
in KiB. For a separately built binary, the checkout and toolchain identify the
runner environment. Record the binary's source revision separately.

Run the offline harness tests with `python3 -m unittest discover -s benchmark`.

## Historical measurements

The [0.6 sessions](performance-2026-12-25.md) and [0.5 comparison](performance-2026-12-24.md)
cover the original 30 workloads. The [mixed-project profile](profile-stack-500.md)
and [cache audit](cache-audit/README.md) explain the earlier cache experiments.

## Initial reference run

[Raw samples and metadata](reference.json) for [4015579](https://github.com/bureauofmissingtools/strato/commit/401557916b3fb0d54e40b45adb76faddb69e34b2)
on 2026-12-24. The Linux host `linux-7950x3d` used a Ryzen 9 7950X3D and
62.4 GiB of RAM. The locked release build used Rust 1.100.1. Each median below
uses seven measured rounds after one warm-up.

| Project | Lines | Fresh ms | Unchanged ms | Edited ms | No cache ms | Edited no cache ms | Peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| shared-500 | 2,499 | 71.3 | 61.0 | 60.0 | 55.9 | 55.6 | 40.2 |
| stack-500 | 154,585 | 1,694.7 | 1,690.9 | 1,701.7 | 1,715.8 | 1,695.3 | 518.9 |

All 499 interventions survived the shared edit. The mixed project reported
33 paths, 308 warnings and 9,022 unresolved calls. Reports matched their
respective controls.

On this host the mixed project's unchanged median was 25 ms faster with caching,
while the edited median was 6 ms slower. Both differences are smaller than the
variation within each set of samples. The [follow-up profile](profile-stack-500.md)
shows where Strato spent the remaining time.

## Profile-guided Linux build

For a CLI optimized for the current machine, install `llvm-tools` with
`rustup component add llvm-tools` and run `benchmark/build-native.sh --fetch`.
It profiles static analysis of the ten training workloads, builds with native
CPU instructions, thin LTO and eight codegen units, then runs the accuracy
suite. The script prints the path to the resulting CLI. Copy it out before
deleting the temporary build workspace. Use this build on the same CPU
class, since the generated instructions can be unsupported on other hosts.
The standard Cargo release build and distributed wheels remain portable.

To measure how Rust profile-guided optimization (PGO) affects analysis, run the
following from the repository root on a Linux host. This builds twice and
requires several GiB of free space. The first binary scans the ten workloads
listed in [train.py](train.py), each before and after the standard edit.
The script checks each report and never runs the input projects. Omit
`--fetch` if all pinned archives are already available.

```bash
set -eu
rustup component add llvm-tools
host=$(rustc -vV | sed -n 's/host: //p')
profdata="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata"
work=$(mktemp -d)
mkdir "$work/raw"
CARGO_TARGET_DIR="$work/instrumented" RUSTFLAGS="-Cprofile-generate=$work/raw" \
    cargo build --locked --release --target "$host" -p strato_cli
python3 benchmark/train.py "$work/instrumented/$host/release/strato" --fetch
"$profdata" merge -o "$work/strato.profdata" "$work/raw"
CARGO_TARGET_DIR="$work/optimized" RUSTFLAGS="-Cprofile-use=$work/strato.profdata" \
    cargo build --locked --release --target "$host" -p strato_cli
binary="$work/optimized/$host/release/strato"
python3 tests/accuracy/check.py "$binary" --fetch
printf 'Profile-guided CLI at %s\n' "$binary"
```

Pass that binary to the regular benchmark with `--binary "$binary"`. Keep it
separate from the normal release build. Report the 25 workloads excluded from
training separately to check whether improvements carry over. Copy the binary
you want to keep before removing the temporary build directory printed above.
