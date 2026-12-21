# CLI and exit codes

This manual follows `main`. Use the [unstable build](./installation.md#unstable) for automatic coverage advice and fix projections. On Strato 0.4.0, use `strato doctor .` and `strato impact .` for the separate reports.

## CLI interface

Pass files or directories that belong to one project. File arguments with a project boundary pull in surrounding source for the call graph. The CLI reports chains touching selected files. See [source selection](./appendix-d-configuration-schema.md#source-selection-and-python-version) for directory and loose-file behavior.

Use `strato check` to report blocking calls and enforce a finding budget. Use [`--explain-coverage`](#inspect-coverage) to investigate coverage, [`--impact`](./impact.md) to compare fixes and [`diff`](./ci.md#compare-two-revisions) to catch new paths. To measure a trusted Python workload, see [`record` and `report`](./runtime.md).

## Check options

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
| `--public-api` | Treat [public async functions and methods](#public-api-entry-points) in application code as independent entry points. |
| `--no-gitignore` | Include Git-ignored sources. |
| `--cache` | Persist syntax artifacts locally. |
| `--no-cache` | Skip reading and populating the syntax cache. |
| `--clear-cache` | Clear Strato-owned cache artifacts before analysis. |
| `--first-party MODULES` | Restrict first-party analysis to comma-separated dotted module prefixes. |
| `--site-packages DIR` | Supply [installed library metadata](./library-overrides.md#how-selection-works). Repeat to combine directories. |
| `--python-version VER` | Target Python 3.7 through 3.15. Defaults to the lowest compatible minor in `project.requires-python`, falling back to 3.9. |
| `--impact` | Compare [helper fixes](#impact-options) without applying the finding budget. |
| `--explain-coverage` | Show only the [coverage report](#inspect-coverage). Only coverage gates apply. |
| `--details` | Print every grouped diagnostic and warning in text. |
| `--all-paths` | Expand grouped findings to show each selected async entry path. |
| `-q`, `--quiet` | Suppress progress, summaries and clean text output. Preserve diagnostics, warnings and machine-readable output. |
| `-v`, `--verbose` | Print input paths, source file count, unresolved call count and analysis warning count to stderr. Repeat as `-vv` for target version, roots and skipped paths. |

The CLI defaults to the current directory. Use `strato --version` to inspect the installed binary and `strato check --help` for the full option list.

In text, JSON and SARIF, the CLI groups paths with the same diagnostic code, primary site, terminal site, root cause and execution context. Each group shows a representative shortest chain and counts other paths. Two different terminal calls within the same getter remain separate.

The default text report shows up to three [fix candidates](./error-reporting-diagnostics.md) and three warnings. Use `--details` to see every group in text or `--all-paths` to inspect individual async callers. Neither flag changes the finding budget. Each caller still uses shortest paths to distinct terminal calls. Strato does not enumerate every possible route through cycles.

Use [`strato overrides`](./library-overrides.md#inspect-a-release) to inspect the installed library catalog. Version coverage advisories never fail a gate.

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

This mode counts findings but only enforces coverage gates. Use it separately from finding policies, baseline creation and display options such as `--details`. Existing scripts can still use `strato doctor`.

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
strato check [PATHS...] --impact [--fix FILE:LINE]... [--limit N] [--output text|json]
```

| Option | Behavior |
|--------|----------|
| `--fix FILE:LINE` | Simulate offloading a synchronous project helper. Copy the project-relative definition location, including the column when shown. Repeat in migration order. |
| `--limit N` | Show the top N helpers in text. The default is 10. Use a positive integer. Plans and JSON always include all rows. |
| `--output FORMAT` | Choose `text` (default) or [`json`](./appendix-c-output-format-specifications.md#impact-json), independently of the configured check format. |

Ordinary text checks [estimate the impact of competing helper fixes](./impact.md) automatically. Use `--impact` for the separate planning report. Keep the same selection, environment, baseline and coverage gates. The report counts findings without failing on them. It cannot be combined with `--explain-coverage`, finding policies, baseline creation or diagnostic display options. A plan never edits source files. Existing scripts can still use `strato impact`.

## Diff options

```text
strato diff BASE.json HEAD.json [--only-new] [--fail-on-coverage-loss] [--output text|json]
```

Compare two full, expanded `check` reports in base-to-head order. Text groups paths at the async boundary and explains likely causes. The default policy rejects every added exposure. Use `--only-new` to keep likely refactors and resolution changes advisory. Review those groups for real behavior changes. Use `--output json` to inspect every chain, including paths that disappeared. Add `--fail-on-coverage-loss` to reject [reported coverage losses](./ci.md#read-a-comparison) even when no new path appears. See [how to generate compatible reports](./ci.md#compare-two-revisions).

## Starvation options

```text
strato starvation [PATHS...] [--high-only] [--output text|json] [OPTIONS]
```

Run this [experimental static check](./starvation.md) separately to look for loops that can keep the event loop busy without suspending. Use the same project selection and Python target as `check`. Use `--output json` for structured loop evidence. Add `--high-only` to report and count only high-priority loops. Coverage policies still apply. The ordinary blocking scan remains unchanged.

## Stress options

```text
strato stress --filesystem-delay MS [--paired] [--max-lag-ms MS] [--root DIR] [--output FILE] -- python ...
```

**This executes the supplied command and deliberately delays supported filesystem calls.** Use [a trusted test workload](./stress.md). Specify a positive delay up to 1000 ms per call, such as `5` or `5ms`. The default root is the current directory. Use `--max-lag-ms` to fail if the maximum measured timer lag exceeds a positive budget. With `--paired`, the command runs **three times** in separate processes. Only a new crossing from an in-budget control to an over-budget injected run fails this lag policy. See [paired outcomes](./stress.md#compare-against-a-control). Read the saved recording with `strato report strato-stress.json` or pass the path you chose with `--output`.

## Record and report options

```text
strato record [--output FILE] [--root DIR] [--threshold-ms MS] -- python ...
strato report [FILE] [--check FILE [--fail-on-unmatched]] [--output text|json]
```

`record` **executes the command** following `--`. Its output file defaults to `strato-runtime.json`, the project root to the current directory and the threshold to 10 ms. Supply a positive finite threshold. `report` reads that default file or the named recording and prints text by default. Pass `--check` a JSON report from the same source revision to [compare observed calls with static paths](./runtime.md). Add `--fail-on-unmatched` to reject [observed gaps in analyzed files](./runtime.md#find-operations-the-static-report-missed).

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | Policy passed. Advisory findings and analysis warnings may still be present. |
| 1 | A coverage gate failed, `check` or `starvation` exceeded its finding budget, `diff` rejected new exposures, `report` rejected unmatched sites or `stress` failed the lag policy. |
| 2 | Invalid arguments, invalid configuration or fatal setup, I/O or reporting failure. |
| 3 | No usable selected sources, including when all selected files fail to parse. |

`check --impact` and `check --explain-coverage` return 0 with findings when the coverage policy passes. Use `--strict` to reject analysis warnings and unresolved calls. Unknown, ambiguous or repeated fix selectors exit with 2.

`diff` exits 0 for coverage losses alone unless `--fail-on-coverage-loss` is set. Incompatible reports exit 2. `report` ignores durations for exit status. Incomplete inputs to `--fail-on-unmatched` exit 2. `record` and `stress` preserve a failing child command's status, which can fall outside this table. If the child succeeds but recording fails, both exit 2. Incomplete loop profiling, mismatched paired workloads or missing timer samples for a pair or budget also make `stress` exit 2.

A clean result is limited to the paths Strato could resolve. Syntax errors, unresolved imports and recoverable adapter failures produce warnings. Unknown call targets are skipped. Use `strato check -v` to inspect analysis coverage, particularly after changing import paths.

See [policy and baselines](./ci.md), [machine-readable reports](./appendix-c-output-format-specifications.md) and [performance targets](./validation.md#performance-targets).
