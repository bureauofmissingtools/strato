# Supporting Systems

### CLI Interface

Run `strato check` on the files or directories that belong in one call graph. Include the files containing the helper implementations. Import resolution alone does not add an unselected source file to the analysis.

```text
strato check [PATHS...] [OPTIONS]
```

| Option | Behavior |
|--------|----------|
| `--config PATH` | Use an explicit TOML configuration file. |
| `--output FORMAT` | Choose `text` (default), `json`, or `sarif`. |
| `--intervention-strategy STRATEGY` | Choose `first-party-deepest` (default) or `async-boundary`. |
| `--severity LEVEL` | Choose `error` (default) or `warning`. Both return exit code 1 on findings. |
| `--no-cache` | Skip reading and populating the syntax cache. |
| `--clear-cache` | Clear Strato-owned cache artifacts before analysis. |
| `--first-party MODULES` | Restrict first-party analysis to comma-separated dotted module prefixes. |
| `--python-version VER` | Target Python 3.7 through 3.15. The default is 3.9. |
| `--all-paths` | Expand grouped findings to show each selected async entry path. |
| `-q`, `--quiet` | Suppress progress, summaries and clean text output. Preserve diagnostics, warnings and machine-readable output. |
| `-v`, `--verbose` | Print selected paths, source file count, unresolved call count and analysis warning count to stderr. |

The CLI defaults to the current directory. Use `strato --version` to inspect the installed binary and `strato check --help` for the full option list.

In text, JSON and SARIF, the CLI groups paths with the same diagnostic code, intervention site and terminal blocking site. The report shows a representative shortest chain and counts other paths. Two different terminal calls within the same getter remain separate. Use `--all-paths` to inspect the other async callers. Each caller still uses shortest paths to distinct terminal calls. Strato does not enumerate every possible route through cycles.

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
| 0 | No blocking issues found. Analysis warnings may still be present. |
| 1 | At least one blocking issue found. |
| 2 | Invalid arguments, invalid configuration or fatal setup, I/O or reporting failure. |
| 3 | No analyzable Python source files selected. |

A clean result is limited to the paths Strato could resolve. Syntax errors, unresolved imports and recoverable adapter failures produce warnings. Unknown call targets are skipped. Use `-v` to check analysis coverage, particularly after changing import paths.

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

Explicit `src_roots` determine the import search roots and restrict first-party selection. Automatic discovery checks the setuptools package search directories, recognizes regular packages, then looks for `src/` or uses the project directory. Selecting a package containing `__init__.py` or `__init__.pyi` can require climbing to its parent to resolve relative imports. This does not expand selection to unrelated siblings.

#### Configuration Validation

Unknown keys within Strato-owned tables and invalid option values cause exit code 2. An existing project with no selected Python sources produces exit code 3. See the [configuration schema](./appendix-d-configuration-schema.md#validation-rules) for the supported keys and validation rules.

### Caching Strategy

The [cache boundary](./design-overview.md#caching-strategy) covers Strato-owned file metadata and syntax. A cache hit saves syntax extraction. Resolving calls and imports still depends on the current project.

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
| Configuration, manifest schema or Strato version changed | Discard incompatible manifest entries. |
| `--clear-cache` supplied | Remove owned artifacts before checking files. |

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
python3 scripts/benchmark.py target/release/strato
```

The benchmark generates 500 modules of 102 lines each in a temporary project. It times separate CLI processes in four modes, including a cache-disabled control. By default it discards three warm-up rounds and reports the median of five timed rounds for each mode. Fresh runs clear the Strato cache and leave operating system caches alone. The one-file edit changes a comment.

The script also compares grouped and expanded JSON for 200 async handlers calling one helper containing 200 distinct blocking sites. It checks the number of represented paths, measures output size and reports peak resident memory on Linux when GNU time is available as `/usr/bin/time`.

A local Linux release run on a Ryzen 9 7950X3D measured medians of 252 ms fresh, 247 ms unchanged, 249 ms after the edit and 246 ms with caching disabled. Parallel analysis and source reuse improved all four modes. The unchanged cache alone provided no clear speedup here.

The 200-by-200 case produced 200 grouped findings in 317,056 bytes of JSON and peaked at 47,104 KiB RSS. Expanding the same paths produced 40,000 findings in 62,274,464 bytes at 112,896 KiB RSS.

#### Performance Complicating Factors

Import resolution, available CPU cores, filesystem latency and report size all affect elapsed time. Compare unchanged runs against the disabled control to estimate the benefit of syntax reuse. A speedup shared across modes can come from parallel queries or avoiding repeated file reads. Large projects can still spend most of their time in semantic analysis.

### Reviewed asyncio examples

The release CLI checked two source trees against 18 hand-labelled sites. The labels cover synchronous filesystem operations, certificate loading and work delegated to an executor. This small sample cannot establish accuracy on other projects or versions.

| Source | Files | Hits | Misses | Negative labels | False positives | Unresolved calls | Warnings | Median |
|--------|------:|-----:|-------:|----------------:|----------------:|-----------------:|---------:|-------:|
| CPython 3.12.3 `asyncio` | 33 | 6 | 0 | 4 | 0 | 787 | 6 | 146 ms |
| aiohttp 3.14.5 | 54 | 2 | 1 | 5 | 0 | 499 | 50 | 426 ms |

Strato found both certificate loads in `GunicornWebWorker._create_ssl_context`. It missed `os.fstat` in `payload.py` line 560. At `web_response.py` line 828, `Response._start` reads a payload's size. The file metadata call depends on the runtime object being an `IOBasePayload`. Strato could not establish that subtype.

To reproduce the review, supply the package directories from Ubuntu's `libpython3.12-stdlib` version `3.12.3-1ubuntu0.18` and the aiohttp 3.14.5 wheel.

```bash
python3 scripts/review_corpus.py target/release/strato /usr/lib/python3.12/asyncio /path/to/aiohttp
```

The script verifies source hashes and copies each package's Python files to a separate temporary project without its dependencies. Missing imports contribute to the warnings. The table shows whole-package coverage and median elapsed time for five cache-disabled CLI runs targeting Python 3.12 on a Ryzen 9 7950X3D. The script flags new misses, false positives, unreviewed findings and inconsistent reports. It reports the known subtype miss separately.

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
