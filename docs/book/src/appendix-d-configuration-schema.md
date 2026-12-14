# Appendix D: Configuration Schema

All configuration is optional. Put project defaults in `pyproject.toml` under `[tool.strato]`. Relative paths resolve from the configuration file’s directory, including sibling stub directories such as `../types`. See [configuration discovery](./supporting-systems.md#configuration-discovery) for automatic import roots.

Use the CLI flags `--all-paths` to expand grouped findings and `-v` to show coverage information. These flags have no corresponding TOML keys.

### `[tool.strato]` – Core Configuration

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `src_roots` | `list[str]` | Auto-detected | Source roots for first-party code detection. Paths relative to `pyproject.toml`. |
| `python_version` | `str` | `"3.9"` | Python version used to configure vendored ty. Affects syntax, stdlib stubs, conditional type definitions, and escape hatch recognition (e.g., `asyncio.to_thread` requires 3.9+). Valid: `"3.7"`..`"3.15"`. |
| `exclude` | `list[str]` | `[]` | Glob patterns for paths to exclude (e.g., `"tests/**"`). |
| `intervention_strategy` | `str` | `"first-party-deepest"` | Error reporting strategy. Options: `"first-party-deepest"`, `"async-boundary"`. |
| `severity` | `str` | `"error"` | Diagnostic severity. Options: `"error"`, `"warning"`. Diagnostics produce exit code 1 regardless of selected severity. |
| `cache_dir` | `str` | `".strato_cache"` | Cache directory (relative to `pyproject.toml`). |
| `cache_enabled` | `bool` | `true` | Enable/disable caching. |
| `stub_paths` | `list[str]` | `[]` | Canonicalized directories with third-party `.pyi` annotations. Strato adds them to ty’s import search path and tracks changes to each stub. |
| `output_format` | `str` | `"text"` | Output format. Options: `"text"`, `"json"`, `"sarif"`. |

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

### Validation Rules

Strato rejects unknown keys in its core settings, blocking settings, individual `add` entries and wrapper settings. Each error identifies the offending key and lists valid keys. Other tools’ tables remain independent. An invalid setting exits with code 2.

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
cache_dir = ".strato_cache"
cache_enabled = true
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
