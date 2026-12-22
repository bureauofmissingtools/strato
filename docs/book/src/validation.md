# Performance and validation

## Performance targets

| Scenario | Target on 500 files |
|----------|---------------------|
| Unchanged syntax cache | Under 500 ms |
| Empty syntax cache | Under 5 s |
| One changed source file | Under 1 s |

### Measure a release build

Measure the optimized CLI on the target machine. From the repository root, run the following commands after initializing the Ruff submodule.

```bash
cargo build --locked --release -p strato_cli
python3 scripts/benchmark.py target/release/strato --fanout 800 --max-rss-mib 200
```

The benchmark generates 499 distinct modules that import a shared clock function. It replaces the clock read with a synchronous sleep in one file and verifies all 499 interventions. Each sample uses a separate CLI process. The default discards three warm-ups and reports five-run medians.

The second workload has 200, 400 and 800 handlers calling one helper with as many blocking sites. It checks the represented path count and measures peak RSS with GNU time on Linux. At 200 handlers it also expands all 40,000 paths. Use `--max-fresh-ms`, `--max-cached-ms` and `--max-rss-mib` to enforce local budgets. Hosted CI allows 5 s fresh, 2 s cached and 200 MiB for grouped reports. Measure the tighter targets above on representative hardware.

### Compare matched inputs

Compare `cached` against `unchanged_disabled` for the original, clean tree. Compare `edit` against `edited_disabled` for the changed tree with 499 findings. The script checks the edited diagnostics for equality. The `fresh` run creates an empty cache and populates it. Compare repeated runs on the same hardware. The default CLI leaves caching off.

## Whole-project comparisons

CI tests both tools and validates their review data offline. Run the comparisons locally to scan the pinned repositories.

The [accuracy benchmark](https://github.com/bureauofmissingtools/strato/tree/main/tests/accuracy) checks 540 source-reviewed entry and operation pairs across 37 repositories. It downloads each pinned commit into a temporary directory on demand and deletes the checkout after scoring. The 24 held-out projects measure how often the first three application recommendations are feasible and how many independently selected blocking paths Strato finds. These are separate questions. A short, accurate list can still miss a frequent stall. The benchmark measures neither runtime cost nor traffic.

Use the [pinned audit suite](https://github.com/bureauofmissingtools/strato/tree/main/tests/audits) to compare two binaries on 13 Python repositories. It scans applications, libraries, tests and examples without installing dependencies. Check the inventory and unresolved calls alongside changes in sites and paths. Its 25 manually reviewed entry and terminal pairs are regression cases. They cannot predict the false alarm rate on a new project.

## Reviewed asyncio examples

The runtime probes replace `time.sleep` with a recorder in 21 small Python examples. Two compare a file-backed getter and method with in-memory overrides on the same [instance field](./call-graph-type-resolution.md#instance-fields-and-overrides). Two pass a concrete receiver through async helpers and check that only the subclass satisfying an `isinstance` guard reaches the sleep. The other probes cover guards, generators, context managers, constructors, callbacks and direct and transitive calls. The corpus script checks hand-reviewed sites in seven pinned trees. It rejects changed source hashes, new misses, unexpected paths, findings at negative sites, incomplete source inventories and non-reproducible reports. The HTTPX checks distinguish feasible request construction from two impossible response constructors and a redirect. Tornado covers the thread join, nonblocking wake-up socket and static file generator. The samples do not estimate accuracy on arbitrary projects.

Across all seven trees including CPython, the unconfigured scan found 28 of 29 labelled positive sites and stayed clear at 19 negative terminal sites. The six-package CI subset accounts for 21 of 22 positives and 15 negative sites. The known miss is `aiohttp/payload.py:560`. At `web_response.py:828`, `Response._start` reads the size of a payload supplied by a runtime registry. The metadata call depends on the concrete subtype. Strato follows the property on a known or narrowed receiver and skips speculative subclass dispatch. The script also checks [explicit runtime dispatch](./appendix-d-configuration-schema.md#runtime-property-dispatch) using `tests/corpus/aiohttp-file-payload.toml` and requires the missing file operation in that run.

A separate check adds four small callers alongside the original aiohttp source. Each stores a payload in the same field and reads its size through the same async method. Only the `BufferedReaderPayload` caller should reach `IOBasePayload.size` and `os.fstat`. The `BytesIOPayload` override returns a stored size. An unknown payload and a registry result supply insufficient evidence for that file operation. These added callers have no dispatch configuration and do not contribute to the counts above.

Run with Python 3.12. CI checks the six packages from wheels in isolated trees. To include CPython, supply Ubuntu's `libpython3.12-stdlib` version `3.12.3-1ubuntu0.18` as the optional asyncio path.

```bash
python3 tests/pipeline_probes.py target/release/strato
packages=$(mktemp -d)
python3 -m pip install --only-binary=:all: --no-deps -r tests/corpus/requirements.txt --target "$packages"
python3 tests/corpus/review.py target/release/strato --packages "$packages"
# Optional, with the exact CPython tree described above
python3 tests/corpus/review.py target/release/strato /usr/lib/python3.12/asyncio --packages "$packages"
```
