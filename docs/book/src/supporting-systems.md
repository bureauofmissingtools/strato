# Supporting Systems

### CLI Interface

Pass files or directories that belong to one project. File arguments with a project boundary pull in surrounding source for the call graph. The CLI reports chains touching selected files. See [source selection](./appendix-d-configuration-schema.md#source-selection-and-python-version) for directory and loose-file behavior.

```text
strato check [PATHS...] [OPTIONS]
```

| Option | Behavior |
|--------|----------|
| `--config PATH` | Use an explicit TOML configuration file. |
| `--output FORMAT` | Choose `text` (default), `json`, or `sarif`. |
| `--intervention-strategy STRATEGY` | Choose `first-party-deepest` (default) or `async-boundary`. |
| `--severity LEVEL` | Choose `error` (default) or `warning`. Warning findings are advisory by default. |
| `--fail-on LEVEL` | Minimum finding severity for CI, default `error`. |
| `--max-findings N` | Fail above N qualifying unsuppressed paths, default zero. |
| `--fail-on-warning` | Reject analysis warnings, including missing imports. |
| `--fail-on-unresolved` | Reject calls with unknown targets. |
| `--strict` | Activate both analysis coverage checks. |
| `--write-baseline PATH` | Record accepted interventions in a versioned JSON file. |
| `--baseline PATH` | Report interventions absent from this file. |
| `--selected-only` | Restrict graph construction to selected sources. |
| `--no-gitignore` | Include Git-ignored sources. |
| `--cache` | Persist syntax artifacts locally. |
| `--no-cache` | Skip reading and populating the syntax cache. |
| `--clear-cache` | Clear Strato-owned cache artifacts before analysis. |
| `--first-party MODULES` | Restrict first-party analysis to comma-separated dotted module prefixes. |
| `--python-version VER` | Target Python 3.7 through 3.15. Defaults to the lowest compatible minor in `project.requires-python`, falling back to 3.9. |
| `--all-paths` | Expand grouped findings to show each selected async entry path. |
| `-q`, `--quiet` | Suppress progress, summaries and clean text output. Preserve diagnostics, warnings and machine-readable output. |
| `-v`, `--verbose` | Print selected paths, source file count, unresolved call count and analysis warning count to stderr. |

The CLI defaults to the current directory. Use `strato --version` to inspect the installed binary and `strato check --help` for the full option list.

In text, JSON and SARIF, the CLI groups paths with the same diagnostic code, primary site, terminal site and root cause. The report shows a representative shortest chain and counts other paths. Two different terminal calls within the same getter remain separate. Use `--all-paths` to inspect the other async callers. Each caller still uses shortest paths to distinct terminal calls. Strato does not enumerate every possible route through cycles.

#### Binary Naming Convention

| Context | Name |
|---------|------|
| Cargo package | `strato_cli` |
| Compiled binary | `strato` |
| Python CLI distribution | `strato-cli` |
| User-facing command | `strato check src/` |

#### Exit Codes

| Code | Meaning |
|------|---------|
| 0 | Policy passed. Advisory findings and analysis warnings may still be present. |
| 1 | Findings exceed the budget or a configured analysis coverage check failed. |
| 2 | Invalid arguments, invalid configuration or fatal setup, I/O or reporting failure. |
| 3 | No usable selected sources, including when all selected files fail to parse. |

A clean result is limited to the paths Strato could resolve. Syntax errors, unresolved imports and recoverable adapter failures produce warnings. Unknown call targets are skipped. Use `-v` to check analysis coverage, particularly after changing import paths.

#### Accepting existing debt

Review the full report before writing a baseline. `--write-baseline` skips the finding budget for this invocation. A failed policy check prevents publication. Strato writes atomically and refuses to replace unrelated files. Check the JSON into version control and point `baseline` at that file. Avoid refreshing it on every build. A distinct new call to the same blocker has its own fingerprint. See [JSON output](./appendix-c-output-format-specifications.md#json-format).

On an intervention or terminal line, use `# noqa: STRATO001` or `# strato: ignore[STRATO002] expires=2027-03-31 -- APP-42`. The waiver covers that code on the same line. A terminal waiver may cover several callers. The expiry is optional and inclusive through the stated date in UTC. Invalid or expired Strato directives produce warnings and leave findings active. Bare `# noqa` has no effect.

#### Example Usage

```bash
strato check src/ -v
strato check src/ --output json > report.json
strato check src/ --output sarif --all-paths > results.sarif
strato check src/ --intervention-strategy async-boundary
strato check src/ --no-cache
```

### Configuration Loading

CLI flags override settings in `[tool.strato]`. Unspecified settings retain their built-in defaults.

#### Configuration Discovery

Without `--config`, Strato searches upward from the selected paths' common directory for a `pyproject.toml` containing `[tool.strato]`. If none has a Strato section, the closest `pyproject.toml` establishes the project directory. Otherwise, Strato uses the common directory.

Explicit `src_roots` restrict selection. Automatic roots include the project directory alongside detected package roots so a top-level worker remains in scope. The walker honors nested `.gitignore` files. Use `-vv` to inspect the target version, roots and skipped paths. JSON includes the full coverage inventory.

#### Configuration Validation

Unknown keys within Strato-owned tables and invalid option values cause exit code 2. An existing project with no selected Python sources produces exit code 3. See the [configuration schema](./appendix-d-configuration-schema.md#validation-rules) for the supported keys and validation rules.

### Caching Strategy

The cache is disabled by default. The [cache boundary](./design-overview.md#caching-strategy) covers Strato-owned file metadata and syntax. A cache hit saves syntax extraction. Resolving calls and imports still depends on the current project.

#### What Is Cached

The manifest associates each canonical file path and artifact kind with a SHA-256 content hash. Each syntax record contains the hash, declarations, import syntax, raw decorators and syntactic call sites. Call sites contain raw source expressions, so treat a shared cache as source-bearing data.

#### What Is NOT Cached

Ruff parsed modules, the ty database, semantic facts, call edges, propagation results, analysis warnings and diagnostics remain local to one run.

#### Cache Location and Format

The default directory is `.strato_cache/strato-v2/`. Each cache file has a format header, a checksum and a JSON payload. A marker identifies the owned directory. Strato publishes complete files using atomic renames. Clearing the cache preserves unrelated files and older namespaces.

#### Cache Invalidation

| Trigger | Action |
|---------|--------|
| Source or stub content changed | Extract new syntax from the current source snapshot. |
| File added or renamed | Use its new canonical path as the cache identity. |
| File deleted | Omit the file from the new manifest and graph. |
| Invalid checksum or mismatched path, hash or kind | Ignore the record and re-extract syntax. |
| Missing source hash | Bypass both reuse and publication for that entry. |
| Python target, manifest schema or Strato version changed | Discard incompatible manifest entries. |
| `--clear-cache` supplied | Remove owned artifacts before checking files. |

Presentation, thresholds and baseline settings leave syntax records reusable. Semantic analysis always uses the current dependency environment.

#### Caching Flow

1. Resolve selections and configured roots, including paths such as `../types` for shared stubs. Read each selected file once and hash that snapshot.
2. Initialize a run-local ty database using the same source text. Consult the syntax cache and extract missing syntax. Obtain current syntax warnings from Ruff even on a cache hit.
3. Query current semantic facts. Larger selections use read-only database handles across workers, then collect facts in deterministic file order.
4. Release the database, rebuild the graph and propagate blocking through strongly connected components. Render locations using the same text snapshot.

### Performance Targets

| Scenario | Target on 500 files |
|----------|---------------------|
| Unchanged syntax cache | Under 500 ms |
| Empty syntax cache | Under 5 s |
| One changed source file | Under 1 s |

#### Time Distribution (Fresh Run)

Measure the optimized CLI on the target machine. From the repository root, run the following commands after initializing the Ruff submodule.

```bash
cargo build --locked --release -p strato_cli
python3 scripts/benchmark.py target/release/strato --fanout 800 --max-rss-mib 200
```

The benchmark generates 499 distinct modules that import a shared clock function. It replaces the clock read with a synchronous sleep in one file and verifies all 499 interventions. The disabled control scans that edited tree and checks the same diagnostics. Each sample uses a separate CLI process. The default discards three warm-ups and reports five-run medians.

The second workload has 200, 400 and 800 handlers calling one helper with as many blocking sites. It checks the represented path count and measures peak RSS with GNU time on Linux. At 200 handlers it also expands all 40,000 paths. Use `--max-fresh-ms`, `--max-cached-ms` and `--max-rss-mib` to enforce local budgets. Hosted CI allows 5 s fresh, 2 s cached and 200 MiB for grouped reports. Measure the tighter targets above on representative hardware.

On Linux x86-64 with a Ryzen 9 7950X3D, the release wheel took 276 ms fresh, 273 ms cached, 272 ms after the edit and 273 ms with caching disabled (five-run medians). Grouped peak RSS for 200, 400 and 800 handlers was 34.3, 36.3 and 38.3 MiB respectively. The 800-handler case retained all 640,000 paths in the counts of 800 groups. The cache benefit on this workload was small.

#### Performance Complicating Factors

Import resolution, available CPU cores, filesystem latency and report size all affect elapsed time. Compare unchanged runs against the disabled control to estimate the benefit of syntax reuse. A speedup shared across modes can come from parallel queries or avoiding repeated file reads. Large projects can still spend most of their time in semantic analysis.

### Reviewed asyncio examples

The runtime probes replace `time.sleep` with a recorder in 17 small Python examples. They check guards, generators, context managers, constructors, callbacks and direct and transitive calls. The corpus script checks hand-reviewed sites in seven pinned trees. It rejects changed source hashes, new misses, unexpected paths, findings at negative sites, incomplete source inventories and non-reproducible reports. The HTTPX checks distinguish feasible request construction from two impossible response constructors and a redirect. Tornado covers the thread join, nonblocking wake-up socket and static file generator. The samples do not estimate accuracy on arbitrary projects.

The default scan found 28 of 29 labelled positive sites and stayed clear at 19 negative terminal sites. The known miss is `aiohttp/payload.py:560`. At `web_response.py:828`, `Response._start` reads the size of a payload supplied by a runtime registry. The metadata call depends on the concrete subtype. Strato follows the property on a known or narrowed receiver and skips speculative subclass dispatch. The script also checks [explicit runtime dispatch](./appendix-d-configuration-schema.md#runtime-property-dispatch) using `scripts/aiohttp-file-payload.toml` and requires the missing file operation in that run.

Run with Python 3.12. CI checks the six packages from wheels in isolated trees. To include CPython, supply Ubuntu's `libpython3.12-stdlib` version `3.12.3-1ubuntu0.18` as the optional asyncio path.

```bash
python3 scripts/pipeline_probes.py target/release/strato
packages=$(mktemp -d)
python3 -m pip install --only-binary=:all: --no-deps -r scripts/corpus-requirements.txt --target "$packages"
python3 scripts/review_corpus.py target/release/strato /usr/lib/python3.12/asyncio --packages "$packages"
```

### Distribution & Packaging

#### Package 1: `strato` (Pure Python Annotations)

The root setuptools project packages the three identity decorators and `py.typed`. It supports Python 3.7+ and has no required runtime dependencies.

#### Package 2: `strato-cli` (Rust Binary)

The maturin project under `crates/strato_cli` builds a native `strato` executable for the build platform using the locked Cargo workspace. The commands below use a local checkout with Rust and a Python virtual environment. They require no published Strato wheels.

```bash
git submodule update --init --depth 1 vendor/ruff
python -m pip install 'maturin>=1.9,<2'
python -m pip wheel --no-deps . -w dist
(cd crates/strato_cli && maturin build --release --locked --out ../../dist)
python -m pip install --no-index --find-links dist 'strato[cli]'
strato --version
```

#### Zero Binary Footprint Principle

Install just the annotations with `python -m pip install .`. The optional `cli` dependency pins the corresponding binary distribution. Bump both versions together and build on each target platform before distributing the wheels.
