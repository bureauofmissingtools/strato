# Configure a project

Put optional defaults under `[tool.strato]` in `pyproject.toml`. Strato searches upward from the common directory of the supplied paths to the repository boundary. For paths below the system temporary directory, the search stops before that directory so unrelated temporary projects cannot supply configuration or Git markers. The nearest file with Strato settings wins. Otherwise the nearest `pyproject.toml` supplies project metadata. Use `--config PATH` to choose a file explicitly. Relative paths in TOML resolve from the file’s directory. Paths on the command line resolve from the working directory.

Start small. This example targets Python 3.11 and skips generated code.

```toml
[tool.strato]
python_version = "3.11"
exclude = ["generated/**"]
```

## Source selection and Python version

Automatic import roots include both the project directory and a detected `src` directory or setuptools package search paths. This covers workers and scripts alongside the package. A regular package may need its parent on the import path. Use `-vv` to see the effective roots and skipped paths.

When supplied individual files, Strato uses a project boundary from configuration, a Python project, a Git repository or a regular package to include surrounding callers and helpers. It reports chains touching the requested files. Loose files without a boundary need an explicit directory or additional paths for cross-file analysis. Directory arguments expand to the surrounding project when the project has Strato settings or `--config` supplies them. Exclusions and explicit `src_roots` still apply. A skipped explicit input generates a warning when other source files remain. An empty selection of analyzable source files exits with code 3.

`--python-version` takes precedence over `python_version`. In their absence, Strato uses the lowest supported Python minor admitting a stable release under `[project].requires-python`. For example, `">=3.11.4,<3.13"` selects Python 3.11. Without a requirement, the fallback is 3.9.

For example, suppose a repository with one `[tool.strato]` contains `pkg_a/main.py` importing `slow` from `pkg_b/utils.py`. Both packages have an `__init__.py`. If `slow` calls `time.sleep` from an async path, both `strato check .` and `strato check pkg_a` can report the path into `pkg_b`. Ignoring `pkg_b/` in `.gitignore` drops the implementation and can produce a skipped-definition warning. Inspect `coverage.omitted_local_files`.

## Core settings

CLI options take precedence. Use [the CI guide](./ci.md) for policy examples.

**`src_roots`** (`list[str]`, default auto-detected)

Nonempty list of directories containing first-party source. A configured list restricts analysis to those directories.

**`python_version`** (`str`, default inferred or `"3.9"`)

Target Python minor from `"3.7"` through `"3.15"`. Controls syntax, stdlib stubs, conditional definitions and availability of helpers such as `asyncio.to_thread`.

**`exclude`** (`list[str]`, default `[]`)

Project-relative globs such as `"tests/**"` and `"**/conftest.py"`.

**`respect_gitignore`** (`bool`, default `true`)

Apply repository and nested `.gitignore` rules. Use `--no-gitignore` to include ignored paths for one run.

**`stub_paths`** (`list[str]`, default `[]`)

Directories containing third-party `.pyi` files. Sibling directories such as `"../types"` are supported.

**`output_format`** (`str`, default `"text"`)

One of `"text"`, `"json"` or `"sarif"`.

**`severity`** (`str`, default `"error"`)

Assign `"error"` or `"warning"` to blocking findings.

**`fail_on`** (`str`, default `"error"`)

Minimum finding severity that counts toward failure. Use `"warning"` to include both levels.

**`max_findings`** (`int`, default `0`)

Number of qualifying findings allowed after suppression and baseline filtering, before display grouping.

**`fail_on_warning`** (`bool`, default `false`)

Fail on analysis warnings such as syntax errors, missing imports or skipped explicit inputs.

**`fail_on_unresolved`** (`bool`, default `false`)

Fail when calls have no proven target, including [implicit operations on unknown receivers](./known-limitations-scope-boundaries.md). These count toward `unresolved_calls` and also fail `--strict`.

**`baseline`** (`str`, default unset)

Path to an existing Strato baseline containing accepted interventions.

**`cache_enabled`** (optional `bool`)

Omit this setting for automatic [in-memory sessions](./analysis-pipeline.md#in-memory-sessions) on eligible Linux checks and no persistent files. Set it to `true` to also store syntax artifacts that can contain source code. Set it to `false` to disable both. Use `--no-cache` to skip all reuse for one run.

**`cache_dir`** (`str`, default `".strato_cache"`)

Directory for those artifacts.

## Git comparison policy

Set `fail_on_coverage_loss = true` under `[tool.strato.diff]` to fail when [coverage declines](./ci.md#read-a-comparison). The default is false. Comparison policy is independent of the check budget.

## Blocking rules

Put these keys in `[tool.strato.blocking]`.

**`add`** (list, default `[]`)

Supply qualified name strings or tables with `name`, `help` and `category`.

**`rules`** (list of tables, default `[]`)

Declare a qualified `name` with optional `unless`, `reason`, `help` and `category`. See [conditional rules](./conditional-blocking.md#project-rules).

**`library_files`** (list of paths, default `[]`)

Select [version-specific rule files](./conditional-blocking.md#optional-library-metadata) relative to the project configuration.

**`remove`** (`list[str]`, default `[]`)

Remove built-in entries by qualified name. [Version-specific rules](./library-overrides.md) can be removed even when the matching version is absent.

**`blocking_modules`** (`list[str]`, default `[]`)

Mark all resolved call targets under these module prefixes as blocking using module-boundary prefix matching.

Each table in `add` requires a fully qualified `name`, a remediation suggestion in `help` and a `category` selected from `sleep`, `network-io`, `file-io`, `subprocess`, `database-io`, `user-input` or `other`. Custom entries can explicitly target local functions. Built-in rules apply to external library symbols.

Use the [public name](./appendix-a-blocking-function-database.md) to remove a built-in. A prefix such as `legacy` covers `legacy.db` but leaves `legacy_extra` alone. See [the add and remove controls](./appendix-b-acceptance-test-cases.md#rule-controls).

## Executor wrappers

Under `[tool.strato.executor-wrappers]`, each key names a qualified function. Select a zero-based positional index or a keyword string with `callable_param`. Duplicate keys are invalid TOML. A wrapper’s `@unblocker` takes precedence. [Test a complete wrapper project](./escape-hatches-executor-wrappers.md#configure-a-wrapper).

## Runtime property dispatch

Use `[[tool.strato.property-dispatch]]` when a runtime registry selects a known subclass. Set `caller` to the function that reads the property, `declared` to the declared getter and `implementation` to the concrete getter. Use fully qualified names from the analyzed source.

The rule preserves the declared getter, applies to every matching read in that caller and follows the implementation through the ordinary graph. Each getter and the caller must resolve uniquely in analyzed source. The getters must share the same property name and the caller must already read the declared property. Stale or mismatched rules fail with exit 2. The project supplies the runtime relationship. Verify it when upgrading dependencies. The active rules appear in `coverage.property_dispatch`.

## Validation Rules

Strato rejects unknown keys in its core settings, blocking settings, individual `add` entries and wrapper settings. Each error identifies the offending key and lists valid keys. Other tools’ tables remain independent. An invalid setting exits with code 2. Each callable name must use dotted identifiers. Strato rejects duplicate additions, unknown built-in removals, empty names or help text, invalid globs, negative thresholds and unsupported Python requirements without an explicit target override.

With `python_version = "3.8"`, Strato warns that `asyncio.to_thread` is unavailable and skips executor protection. Merely passing a callback reference does not trigger a direct blocking diagnostic.

## Example for a larger project

Create `src`, `lib` and `stubs` before using this configuration. Keep only the rules and trusted offload boundaries you have verified.

```toml
[tool.strato]
src_roots = ["src", "lib"]
python_version = "3.11"
exclude = [
    "tests/**",
    "migrations/**",
    "**/conftest.py",
]
severity = "error"
fail_on = "error"
max_findings = 0
fail_on_warning = true
fail_on_unresolved = false
respect_gitignore = true
# Enable after creating and reviewing the baseline.
# baseline = ".strato-baseline.json"
cache_dir = ".strato_cache"
# cache_enabled = false  # Uncomment to disable in-memory reuse too.
stub_paths = ["stubs/"]
output_format = "text"

[tool.strato.blocking]
add = [
    { name = "redis.Redis.get", help = "Use redis.asyncio.Redis", category = "network-io" },
    { name = "redis.Redis.set", help = "Use redis.asyncio.Redis", category = "network-io" },
    { name = "mylib.slow_computation", help = "Use asyncio.to_thread()", category = "other" },
]
remove = [
    # Only remove a built-in after verifying the replacement is safe.
    # "builtins.open",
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
