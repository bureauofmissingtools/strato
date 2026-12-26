# CLI and exit codes

Run `strato check .` from your project root. Pass files or directories to [limit the report](./appendix-d-configuration-schema.md#source-selection-and-python-version). Use `strato check --help` for all options.

| Task | Command |
|------|---------|
| Print [diagnostics](./error-reporting-diagnostics.md) in a script | `strato check . --output text` |
| Show every group | `strato check . --details` |
| Write a [machine-readable report](./appendix-c-output-format-specifications.md) to stdout | `strato check . --output json` or `--output sarif` |
| [Compare potential fixes](./impact.md) | `strato check . --impact` |
| [Check local changes against HEAD](./ci.md#compare-two-revisions) | `strato diff` |
| [Measure a trusted workload](./runtime.md) | `strato record -- python app.py` |

An interactive shell may open [terminal review](./error-reporting-diagnostics.md#review-in-the-terminal). Use `--tui` to request it explicitly. Only `record` runs your command.

## Inspect coverage

A check can pass even when Strato skips calls it cannot resolve. Run `strato check . --explain-coverage` with the same paths and environment. Check the source roots, skipped files, missing imports and unresolved calls.

Use `--strict` to fail on analysis warnings or unresolved calls. Add `--public-api` to check public async functions and methods independently when external callers may pass different arguments.

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | Policy passed. Advisory findings and warnings may remain. |
| 1 | A coverage gate failed, `check` exceeded its [finding budget](./appendix-d-configuration-schema.md#core-settings), or `diff` rejected new exposures. |
| 2 | Invalid arguments or configuration, or a setup, I/O or reporting failure. |
| 3 | No usable selected sources, including when all selected files fail to parse. |

`--impact` and `--explain-coverage` enforce only coverage gates. For `diff`, enable `--fail-on-coverage-loss` to reject coverage losses.

`record` preserves a failing command’s exit status. If the command succeeds but recording fails, it exits 2.
