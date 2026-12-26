# CLI and exit codes

This manual follows `main`. Use Strato 0.5.0 or later for Git comparisons, automatic coverage advice and fix projections.

## CLI interface

Use `strato -h` for the main commands and `strato check -h` for everyday options. Use `strato check --help` for the full list of options grouped by purpose.

Pass files or directories that belong to one project. File arguments with a project boundary pull in surrounding source for the call graph. The CLI reports chains touching selected files. See [source selection](./appendix-d-configuration-schema.md#source-selection-and-python-version) for directory and loose-file behavior.

Use `strato check` to report blocking calls and enforce a finding budget. Use [`--explain-coverage`](#inspect-coverage) to investigate coverage, [`--impact`](./impact.md) to compare fixes and [`diff`](./ci.md#compare-two-revisions) to catch new paths. To measure a trusted Python workload, see [`record`](./runtime.md).

## Interactive and scripted use

On `main`, an ordinary `strato check` opens the [interactive review](./error-reporting-diagnostics.md#review-in-the-terminal) when Strato recognizes a foreground command from an interactive shell. It also recognizes common `uvx` and `uv run` launches. All three standard streams must be terminals and the window must be at least 30 columns by 8 rows.

Automatic review stays off for pipes, redirected input or output, CI, detected coding agents, `NO_COLOR`, `NONINTERACTIVE`, dumb terminals and unfamiliar launchers. Detection is best effort. **Use `--output text` in scripts that inherit a terminal**, especially those that emulate interactive shells. Explicit output formats, quiet or verbose output, `--details`, `--all-paths`, baseline writing, coverage and impact reports stay non-interactive. Configured JSON and SARIF reports also stay non-interactive.

## Check options

```text
strato check [PATHS...] [OPTIONS]
```

| Option | Behavior |
|--------|----------|
| `--config PATH` | Use an explicit TOML configuration file. |
| `--output FORMAT` | Request non-interactive `text`, `json` or `sarif`. |
| `--tui` | Explicitly request review in a usable foreground terminal, including an unrecognized shell. |
| `--severity LEVEL` | Choose `error` (default) or `warning`. Warning findings are advisory by default. |
| `--strict` | Activate both analysis coverage checks. |
| `--write-baseline PATH` | Record accepted interventions in a versioned JSON file. |
| `--baseline PATH` | Report interventions absent from this file. |
| `--public-api` | Treat [public async functions and methods](#public-api-entry-points) in application code as independent entry points. |
| `--no-gitignore` | Include Git-ignored sources. |
| `--no-cache` | Skip both the live session and the disk cache. |
| `--site-packages DIR` | Supply [installed library metadata](./library-overrides.md#how-selection-works). Repeat to combine directories. |
| `--python-version VER` | Target Python 3.7 through 3.15. Defaults to the lowest compatible minor in `project.requires-python`, falling back to 3.9. |
| `--impact` | Compare [helper fixes](#impact-options) without applying the finding budget. |
| `--explain-coverage` | Show only the [coverage report](#inspect-coverage). Only coverage gates apply. |
| `--details` | Print every grouped diagnostic and warning in text. |
| `--all-paths` | Expand grouped findings to show each selected async entry path. |
| `-q`, `--quiet` | Keep the shortlist and warning cap. Show compact locations and chains. Use `--details` or `--all-paths` for more results. Machine output is unchanged. |
| `-v`, `--verbose` | Print input paths, source file count, unresolved call count and analysis warning count to stderr. Repeat as `-vv` for target version, roots and skipped paths. |

The CLI defaults to the current directory. Use `strato --version` to inspect the installed binary and `strato check --help` for the full option list.

In text, JSON and SARIF, the CLI groups paths with the same diagnostic code, primary site, terminal site, root cause and execution context. Each group shows a representative shortest chain and counts other paths. Two different terminal calls within the same getter remain separate.

The default text report shows up to three [fix candidates](./error-reporting-diagnostics.md) and three warnings. Use `--details` to see every group in text or `--all-paths` to inspect individual async callers. Neither flag changes the finding budget. Each caller still uses shortest paths to distinct terminal calls. Strato does not enumerate every possible route through cycles.

Set the finding budget and individual coverage checks in [project configuration](./appendix-d-configuration-schema.md#core-settings). Use `--strict` for both coverage checks on one run.

## Public API entry points

Use `--public-api` when callers outside the project can invoke an async function with arguments that local callers never supply. Save this as `app.py` in an empty directory.

```python
import time

async def send(slow=True):
    if slow:
        time.sleep(1)

async def fast():
    await send(False)
```

`strato check .` follows the call from `fast`. Its argument rules out the blocking branch, so the check exits 0. Run `strato check . --public-api` and expect exit 1. Strato now also considers `send` on its own and reports the path to `time.sleep`.

The function and any enclosing classes must have names without leading underscores. Functions nested inside other functions do not qualify. Public application functions already remain independent when their only callers are tests or examples. The option extends this behavior to callers in application code. It applies to ordinary checks and both report modes. Use the same setting for both sides of a [comparison](./ci.md#compare-two-revisions).

<a id="doctor-options"></a>

## Inspect coverage

When a file fails analysis, a local definition is omitted or an import is missing, `strato check` suggests what to fix in its text output. For unresolved calls, it shows the count and adds advice with a sample location at 10 or more calls, or when the unresolved-call gate fails. These hints leave exit codes unchanged. Quiet mode, JSON and SARIF omit the extra text.

Run `strato check . --explain-coverage` with the same project, environment and selection to inspect the scan even when there are no findings. Check the project root, configuration, Python target and source roots first. Then look for skipped files, missing imports and unresolved calls.

This mode counts findings but only enforces coverage gates. Use it separately from finding policies, baseline creation and display options such as `--details`.

Compare **Import site-packages** with **Metadata** if Strato appears to use the wrong dependency version. `--site-packages DIR` selects installed version metadata for [library overrides](./library-overrides.md#how-selection-works). Import resolution still uses the Python environment. The catalog lists reviewed versions for the target even when Strato detected no installed version.

The default format is text. Use `--output json` for scan settings, `environment`, `catalog`, [`coverage`](./appendix-c-output-format-specifications.md#warnings-and-coverage), `warnings`, `advice` and `exit_code`. Compare `environment.site_packages` with `environment.metadata_directories` and inspect `coverage.library_overrides` for detected versions. Review local paths before sharing the report.

For example, run these commands from the root of a Strato checkout.

```bash
strato check tests/fixtures/a51_unresolved_import_precision
strato check tests/fixtures/a51_unresolved_import_precision --explain-coverage --strict --output json
```

The first command exits 0 and shows the missing import from `does_not_exist` and suggests checking the active environment, dependencies and import roots. The second exits 1 because `--strict` rejects the import warning, even though `coverage.unresolved_calls` is zero.

## Impact options

```text
strato check [PATHS...] --impact [--fix FILE:LINE]... [--output text|json]
```

| Option | Behavior |
|--------|----------|
| `--fix FILE:LINE` | Simulate offloading a synchronous project helper. Copy the project-relative definition location, including the column when shown. Repeat in migration order. |
| `--output FORMAT` | Choose `text` (default) or [`json`](./appendix-c-output-format-specifications.md#impact-json), independently of the configured check format. |

Ordinary text checks [estimate the impact of competing helper fixes](./impact.md) automatically. Use `--impact` for the separate planning report. Keep the same selection, environment, baseline and coverage gates. The report counts findings without failing on them. It cannot be combined with `--explain-coverage`, finding policies, baseline creation or diagnostic display options. A plan never edits source files.

## Diff options

```text
strato diff [BASE|BASE...HEAD] [--staged] [--fail-on-coverage-loss] [--output text|json|github]
```

Run from the project root. Compare local edits with HEAD, pass `--staged` for index changes only, or name a target branch to include committed work since the merge base. Use `BASE...HEAD` for committed changes alone. `--staged` and a revision are mutually exclusive. Use `--output github` for annotations and a job summary. See [Git comparisons](./ci.md#compare-two-revisions) and [the GitHub Action](./ci.md#github-actions).

## Record options

```text
strato record [--output FILE] [--root DIR] [--threshold-ms MS] -- python ...
```

`record` **executes the command** following `--`. The recording defaults to `strato-runtime.json`, the project root to the current directory and the threshold to 10 ms. Supply a positive finite threshold. The summary goes to stderr on success. The workload keeps stdout. See [recordings and worker coverage](./runtime.md).

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | Policy passed. Advisory findings and analysis warnings may still be present. |
| 1 | A coverage gate failed, `check` exceeded its finding budget, or `diff` rejected new exposures. |
| 2 | Invalid arguments, invalid configuration or fatal setup, I/O or reporting failure. |
| 3 | No usable selected sources, including when all selected files fail to parse. |

`check --impact` and `check --explain-coverage` return 0 with findings when the coverage policy passes. Use `--strict` to reject analysis warnings and unresolved calls. Unknown, ambiguous or repeated fix selectors exit with 2.

`diff` exits 0 for coverage losses alone unless the coverage-loss gate is enabled. Missing history, incompatible scans and unusable snapshots exit 2. `record` preserves a failing child command's status, which can fall outside this table. If the child succeeds but recording fails, `record` exits 2.

A clean result is limited to the paths Strato could resolve. Syntax errors, unresolved imports and recoverable adapter failures produce warnings. Unknown call targets are skipped. Use `strato check -v` to inspect analysis coverage, particularly after changing import paths.

See [policy and baselines](./ci.md), [machine-readable reports](./appendix-c-output-format-specifications.md) and [performance regression checks](./validation.md#performance-regression-checks).
