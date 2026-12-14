# CLI and exit codes

## CLI interface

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
| `-v`, `--verbose` | Print input paths, source file count, unresolved call count and analysis warning count to stderr. Repeat as `-vv` for target version, roots and skipped paths. |

The CLI defaults to the current directory. Use `strato --version` to inspect the installed binary and `strato check --help` for the full option list.

In text, JSON and SARIF, the CLI groups paths with the same diagnostic code, primary site, terminal site and root cause. The report shows a representative shortest chain and counts other paths. Two different terminal calls within the same getter remain separate. Use `--all-paths` to inspect the other async callers. Each caller still uses shortest paths to distinct terminal calls. Strato does not enumerate every possible route through cycles.

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | Policy passed. Advisory findings and analysis warnings may still be present. |
| 1 | Findings exceed the budget or a configured analysis coverage check failed. |
| 2 | Invalid arguments, invalid configuration or fatal setup, I/O or reporting failure. |
| 3 | No usable selected sources, including when all selected files fail to parse. |

A clean result is limited to the paths Strato could resolve. Syntax errors, unresolved imports and recoverable adapter failures produce warnings. Unknown call targets are skipped. Use `-v` to check analysis coverage, particularly after changing import paths.

See [policy and baselines](./ci.md), [machine-readable reports](./appendix-c-output-format-specifications.md) and [performance targets](./validation.md#performance-targets).
