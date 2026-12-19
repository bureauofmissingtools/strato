# Comparing Strato builds on pinned Python projects

Use this experiment to see which findings changed, where their call chains start, and whether a change drops a reviewed positive or introduces a reviewed false alarm. The [13 pins](pins.tsv) retain the original five audit checkouts and add Django Channels, a FastAPI application backend, a trading bot, a Telegram bot framework, Scrapy, Dask Distributed, the OpenAI SDK and an async MySQL driver.

## Run a comparison

Use Python 3.11+ and Git. Give the runner two or more **existing Strato executables**, baseline first. Keep the executables stable for the run. The example uses a saved baseline and a current release build.

```bash
work=$(mktemp -d)
python3 experiments/audits/compare.py \
  --repos "$work/repos" --fetch --out "$work/results" \
  /path/to/before target/release/strato
```

The first run fetches only the pinned Git revisions with depth one. Subsequent runs can reuse `--repos` offline. Omit `--fetch` and choose a new output directory outside the checkouts. Existing checkouts must be clean, including ignored files, and match the full commit IDs. The runner never resets them. Select a subset with repeated options such as `--project channels --project aiomysql`. Run the offline harness tests with `python3 -m unittest discover -s experiments/audits`.

The runner invokes `check . --all-paths --output json --no-cache` from each pinned root, including tests and examples. The FastAPI template uses `backend/`. All other projects use the repository root. No application code, project installs or submodules are needed. Use a clean environment for consistent import resolution. The runner removes virtual environment and Python path overrides and leaves each project's Python version settings in force.

## Read the results

* `summary.json` records pins, binary hashes, per-project metrics, reviewed outcomes and each candidate's differences from build 0. Timings cover one process invocation per build and root, including JSON output. They exclude fetching and report parsing. Machine load and OS cache effects can vary.
* Numbered directories retain each scan's raw JSON and stderr. Each candidate's `*.changes.json` lists added and removed terminal sites and paths. A site is a project-relative terminal file, line and column within a project. A path includes the entry file and line, intervention position, terminal position and diagnostic code. Duplicate rows count separately. Intermediate chain choices can change without changing those identities.
* The first chain frame determines origin. Test and example directories and conventional file names such as `test_api.py` or `utils_test.py` take precedence over the fallback category. **Other** includes scripts and library code. No category establishes production traffic.
* An analyzer exit of 1 can include valid findings. The runner reconciles diagnostic and warning totals with coverage. Fatal exits, timeouts (default 180 seconds per scan), missing reviewed files and invalid reports have a failure field and no counts. It continues with other scans. A scan failure, failed files, a coverage policy failure beyond findings, or a new mismatch on a previously passing review makes the comparison exit nonzero. Existing mismatches remain visible in `reviews` and `review_misses`.

## Reference measurement

On Linux with the analyzer at [5dd2928](https://github.com/bureauofmissingtools/strato/tree/5dd2928), all 13 scans completed without failed files. Freqtrade skipped six Git-ignored paths. All warnings concerned imports. Dask Distributed supplied over half the reported paths. Looking at terminals and entry origins separately helps explain why large changes in path counts can result from a small set of shared helpers.

| Project | Files | Paths | Sites | Test starts | Example starts | Other starts | Import warnings | Unresolved calls |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| aiohttp | 174 | 226 | 158 | 223 | 3 | 0 | 258 | 4,059 |
| aiomysql | 53 | 3 | 3 | 3 | 0 | 0 | 58 | 1,775 |
| channels | 55 | 0 | 0 | 0 | 0 | 0 | 85 | 265 |
| discord.py | 201 | 7 | 5 | 0 | 3 | 4 | 72 | 1,416 |
| distributed | 337 | 19,230 | 184 | 18,657 | 0 | 573 | 780 | 8,794 |
| freqtrade | 489 | 2,532 | 44 | 2,451 | 0 | 81 | 582 | 6,046 |
| full-stack-fastapi-template | 40 | 0 | 0 | 0 | 0 | 0 | 68 | 86 |
| httpcore | 55 | 3 | 1 | 0 | 0 | 3 | 60 | 169 |
| httpx | 60 | 107 | 2 | 107 | 0 | 0 | 44 | 190 |
| openai-python | 2,901 | 7,887 | 200 | 7,516 | 262 | 109 | 1,025 | 8,778 |
| python-telegram-bot | 517 | 346 | 143 | 182 | 15 | 149 | 257 | 4,837 |
| scrapy | 557 | 756 | 134 | 752 | 0 | 4 | 608 | 2,020 |
| uvicorn | 83 | 2,215 | 11 | 2,210 | 0 | 5 | 92 | 603 |
| **Total** | **5,522** | **33,312** | **885** | **32,101** | **283** | **928** | **3,989** | **39,038** |

The [source reviews](reviews.tsv) pair an async entry and terminal by file and line within each pinned root. A positive means the operation can run inline under the described conditions. A negative identifies an excluded branch, an offload, or an operation whose arguments avoid the suspected blocking work. For example, Dask's numeric-only address check excludes synchronous hostname and service lookups. No timing guarantee follows from that classification.

The reference build reported all 13 reviewed positives and six of 12 reviewed negatives. The published 0.1.0 binary reported all 13 positives and seven negatives, including discord.py's in-memory attachment conversion. These deliberately selected cases support regression testing. They cannot estimate general precision, recall, latency or runtime frequency. A zero result can coexist with unresolved calls. Review source and labels again when changing a pin.
