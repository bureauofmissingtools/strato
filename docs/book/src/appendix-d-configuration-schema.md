# Appendix D: Configuration Schema

Put optional defaults under `[tool.strato]` in `pyproject.toml`. Strato searches upward from the common directory of the supplied paths to the repository boundary. The nearest file with Strato settings wins. Otherwise the nearest `pyproject.toml` supplies project metadata. Use `--config PATH` to choose a file explicitly. Relative paths in TOML resolve from the file’s directory. Paths on the command line resolve from the working directory.

### `[tool.strato]` – Core Configuration

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `src_roots` | `list[str]` | Auto-detected | Nonempty list of directories containing first-party source. A configured list restricts analysis to those directories. |
| `python_version` | `str` | Inferred or `"3.9"` | Target Python minor from `"3.7"` through `"3.15"`. Controls syntax, stdlib stubs, conditional definitions and availability of helpers such as `asyncio.to_thread`. |
| `exclude` | `list[str]` | `[]` | Project-relative globs such as `"tests/**"` and `"**/conftest.py"`. |
| `respect_gitignore` | `bool` | `true` | Apply repository and nested `.gitignore` rules. Use `--no-gitignore` to include ignored paths for one run. |
| `stub_paths` | `list[str]` | `[]` | Directories containing third-party `.pyi` files. Sibling directories such as `"../types"` are supported. |
| `intervention_strategy` | `str` | `"first-party-deepest"` | Choose the deepest first-party site or use `"async-boundary"` to report at the async boundary. |
| `output_format` | `str` | `"text"` | One of `"text"`, `"json"` or `"sarif"`. |
| `severity` | `str` | `"error"` | Assign `"error"` or `"warning"` to blocking findings. |
| `fail_on` | `str` | `"error"` | Minimum finding severity that counts toward failure. Use `"warning"` to include both levels. |
| `max_findings` | `int` | `0` | Number of qualifying findings allowed after suppression and baseline filtering, before display grouping. |
| `fail_on_warning` | `bool` | `false` | Fail on analysis warnings such as syntax errors, missing imports or skipped explicit inputs. |
| `fail_on_unresolved` | `bool` | `false` | Fail when calls have no proven target. |
| `baseline` | `str` | Unset | Path to an existing Strato baseline containing accepted interventions. |
| `cache_enabled` | `bool` | `false` | Opt in to persistent syntax artifacts that can contain source code. Override with `--cache` or `--no-cache`. |
| `cache_dir` | `str` | `".strato_cache"` | Directory for those artifacts. |

#### Source selection and Python version

Automatic import roots include both the project directory and a detected `src` directory or setuptools package search paths. This covers workers and scripts alongside the package. A regular package may need its parent on the import path. See [configuration discovery](./supporting-systems.md#configuration-discovery).

When supplied individual files, Strato uses a project boundary from configuration, a Python project, a Git repository or a regular package to include surrounding callers and helpers. It reports chains touching the requested files. Loose files without a boundary need an explicit directory or additional paths for cross-file analysis. Directory arguments expand to the surrounding project when the project has Strato settings or `--config` supplies them. Use `--selected-only` to restrict discovery to the requested paths. Exclusions and explicit `src_roots` still apply. A skipped explicit input generates a warning when other source files remain. An empty selection of analyzable source files exits with code 3.

`--python-version` takes precedence over `python_version`. In their absence, Strato uses the lowest supported Python minor admitting a stable release under `[project].requires-python`. For example, `">=3.11.4,<3.13"` selects Python 3.11. Without a requirement, the fallback is 3.9.

#### CI policy

`--severity warning` makes blocking findings advisory by default. Use `--fail-on warning` to count them toward the threshold. `--fail-on-warning` applies to analysis warnings. `--strict` combines `--fail-on-warning` and `--fail-on-unresolved`. Neither depends on finding severity. `--all-paths` expands grouped results and `-v` shows analysis coverage.

Create a baseline on a reviewed revision, then check future changes against it. The two CLI options are mutually exclusive.

```bash
strato check . --write-baseline .strato-baseline.json
strato check . --baseline .strato-baseline.json
```

### `[tool.strato.blocking]` – Blocking Function Database

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `add` | `list[object]` | `[]` | Custom blocking functions with `name`, `help` and `category` fields. |
| `remove` | `list[str]` | `[]` | Remove built-in entries by qualified name. |
| `blocking_modules` | `list[str]` | `[]` | Mark all resolved call targets under these module prefixes as blocking using module-boundary prefix matching. |

Each `add` entry requires a fully qualified `name`, a remediation suggestion in `help` and a `category` selected from `sleep`, `network-io`, `file-io`, `subprocess`, `database-io`, `user-input` or `other`. Custom entries can explicitly target local functions. Built-in rules apply to external library symbols.

### `[tool.strato.executor-wrappers]` – Custom Escape Hatches

Each key names a wrapper. The `callable_param` value identifies the argument the wrapper offloads. Use a nonnegative integer for a zero-based positional index or a string for a keyword name.

```toml
[tool.strato.executor-wrappers]
"myapp.offload" = { callable_param = 0 }
"myapp.run" = { callable_param = "func" }
```

Duplicate keys are invalid TOML. A wrapper’s `@unblocker` annotation takes precedence over its configuration entry.

### Runtime property dispatch

A registry can select different subclasses at runtime. If a deployment serves files through aiohttp's payload registry, the following optional model adds the concrete getter to the existing read. Supply the qualified names as they appear in the analyzed project.

```toml
[[tool.strato.property-dispatch]]
caller = "aiohttp.web_response.Response._start"
declared = "aiohttp.payload.Payload.size"
implementation = "aiohttp.payload.IOBasePayload.size"
```

The rule preserves the declared getter, applies to every matching read in that caller and follows the implementation through the ordinary graph. Each getter and the caller must resolve uniquely in analyzed source. The getters must share the same property name and the caller must already read the declared property. Stale or mismatched rules fail with exit 2. The project supplies the runtime relationship. Verify it when upgrading dependencies. The active rules appear in `coverage.property_dispatch`.

### Validation Rules

Strato rejects unknown keys in its core settings, blocking settings, individual `add` entries and wrapper settings. Each error identifies the offending key and lists valid keys. Other tools’ tables remain independent. An invalid setting exits with code 2. Each callable name must use dotted identifiers. Strato rejects duplicate additions, unknown built-in removals, empty names or help text, invalid globs, negative thresholds and unsupported Python requirements without an explicit target override.

| Check | Error Message |
|-------|---------------|
| Unknown setting | `Unknown key '{key}' in [{section}]. Valid keys: ...` |
| Missing or invalid `stub_paths` directory | `Stub root '{path}' is not a directory` |
| `src_roots` path missing | `Source root '{path}' does not exist` |
| Invalid `python_version` | `Invalid python_version: must be '3.7'...'3.15'` |
| Invalid `intervention_strategy` | `Invalid strategy: must be 'first-party-deepest' or 'async-boundary'` |
| Invalid `severity` | `Invalid severity: must be 'error' or 'warning'` |
| Invalid `output_format` | `Invalid output_format: must be 'text', 'json', or 'sarif'` |
| Missing `name` in `blocking.add` | `Blocking entry missing required field 'name'` |
| Invalid `category` | `Unknown category '{cat}'. Valid: sleep, network-io, file-io, subprocess, database-io, user-input, other` |
| Missing `callable_param` | `Executor wrapper '{name}' missing required field 'callable_param'` |
| Invalid `callable_param` | `Executor wrapper '{name}' callable_param must be an integer index or keyword name` |

With `python_version = "3.8"`, Strato warns that `asyncio.to_thread` is unavailable and skips executor protection. Merely passing a callback reference does not trigger a direct blocking diagnostic.

### Complete Annotated Example

```toml
[tool.strato]
src_roots = ["src", "lib"]
python_version = "3.11"
exclude = [
    "tests/**",
    "migrations/**",
    "**/conftest.py",
]
intervention_strategy = "first-party-deepest"
severity = "error"
fail_on = "error"
max_findings = 0
fail_on_warning = true
fail_on_unresolved = false
respect_gitignore = true
# Enable after creating and reviewing the baseline.
# baseline = ".strato-baseline.json"
cache_dir = ".strato_cache"
cache_enabled = false
stub_paths = ["stubs/"]
output_format = "text"

[tool.strato.blocking]
add = [
    { name = "redis.Redis.get", help = "Use redis.asyncio.Redis", category = "network-io" },
    { name = "redis.Redis.set", help = "Use redis.asyncio.Redis", category = "network-io" },
    { name = "mylib.slow_computation", help = "Use asyncio.to_thread()", category = "other" },
]
remove = [
    "builtins.open",  # Our open() is monkeypatched to be async-safe
]
blocking_modules = [
    "legacy_sync_module",
]

[tool.strato.executor-wrappers]
# Third-party wrappers
"asgiref.sync.sync_to_async" = { callable_param = 0 }

# Project-specific wrappers
"myproject.utils.offload" = { callable_param = 0 }
"myproject.async_helpers.run_blocking" = { callable_param = "func" }
```
