# Strato performance benchmarks

Measure the release CLI on 30 projects, including 23 published Python packages.
Each case times five separate invocations of `strato check . --output json` per round.
The suite runs independently of the regression fixtures and CI. It never installs,
imports or runs the Python projects it scans.

See the [0.6 session measurements](performance-2026-12-25.md) and the
[0.5 before-and-after results](performance-2026-12-24.md) for all 30 projects. The [initial mixed-project profile](profile-stack-500.md)
breaks down phase timings, cache hit counts and scheduling experiments.
The [0.5.0 cache audit](cache-audit/README.md) compares paired CLI runs,
traces cache I/O and measures how much time predecoded syntax could save.

## Run and compare

Use Linux or macOS, Python 3.12 and the repository's Rust toolchain. The runner
uses the Python standard library. From the repository root, build the release
binary and take a baseline on a quiet machine.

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
A changed input hash stops the comparison. A changed report hides the deltas
for that case so reduced analysis coverage cannot masquerade as a speedup.

### Smaller runs

```sh
# No network or third-party sources required
python3 benchmark/run.py --list
python3 benchmark/run.py --suite controlled
python3 benchmark/run.py --case recursive --case pipeline --samples 1 --warmups 0

# Reproduce both 500-source measurements or focus on two packages
python3 benchmark/run.py --suite reference --fetch --samples 7 --host my-workstation
python3 benchmark/run.py --case httpx --case sqlalchemy --fetch
```

The default suite is `controlled`. Use `--suite packages` for just the published
packages. `--fetch` permits downloads of missing wheels from PyPI. Every use
checks the SHA-256 digests in [packages.json](packages.json). Only `.py` and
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

The first six are controlled cases. The two 500-source cases form the reference
suite. The mixed case treats all packages as first-party code, like a repository
that vendors its stack. Compare it with the individual package runs to see the
effect of analyzing imports together.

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
source module to edit in [packages.json](packages.json), then run the case with
`--fetch`. Keep the number of sources in the mixed case fixed when updating pins.

## Measurement protocol

| Phase | Source and syntax cache at process start |
| --- | --- |
| `fresh` | Original sources, empty cache, writes enabled |
| `unchanged` | Original sources, cache from the fresh scan |
| `edited` | One changed file, cache from the unchanged scan |
| `no-cache` | Original sources with `--no-cache` |
| `edited-no-cache` | Identical one-file edit with `--no-cache` |

Each round resets the project and alternates which block goes first, the three
cache-enabled scans or the two controls. Every edited run starts from the same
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

## Initial reference run

[Raw samples and metadata](reference.json) for [4015579](https://github.com/bureauofmissingtools/strato/commit/401557916b3fb0d54e40b45adb76faddb69e34b2)
on 2026-12-24. The Linux host `linux-7950x3d` used a Ryzen 9 7950X3D and
62.4 GiB of RAM. The locked release build used Rust 1.100.1. Each median below
uses seven measured rounds after one warm-up.

| Project | Lines | Fresh ms | Unchanged ms | Edited ms | No cache ms | Edited no cache ms | Peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| shared-500 | 2,499 | 71.3 | 61.0 | 60.0 | 55.9 | 55.6 | 40.2 |
| stack-500 | 154,585 | 1,694.7 | 1,690.9 | 1,701.7 | 1,715.8 | 1,695.3 | 518.9 |

Both projects met the [fresh target](../docs/book/src/validation.md) of under
5 seconds. Only the shared-helper workload met the unchanged and edited targets
of under 500 ms and 1 second. These targets are advisory. All 499 interventions
survived the shared edit. The mixed project reported 33 paths, 308 warnings
and 9,022 unresolved calls. Reports matched their respective controls.

On this host the mixed project's unchanged median was 25 ms faster with caching,
while the edited median was 6 ms slower. Both differences are smaller than the
variation within each set of samples. The [follow-up profile](profile-stack-500.md)
shows where Strato spent the remaining time.
