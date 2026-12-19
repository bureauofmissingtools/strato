# Run in CI

Pin the CLI revision, project dependencies, stubs and Python target consistently. Run at the project root. For a monorepo, check each independently configured service with its own baseline and SARIF category.

## Choose a policy

Start with `strato check . --severity warning -v` to review findings without failing on them under the default policy. Check [coverage](./known-limitations-scope-boundaries.md) before enabling a gate.

- `--fail-on warning` counts advisory blocking findings toward the budget.
- `--fail-on-warning` rejects analysis warnings, including unresolved imports.
- `--fail-on-unresolved` rejects unknown call targets.
- `--strict` combines the two coverage checks. Finding severity and budget still apply separately.
- `--max-findings N` allows N qualifying findings after waivers and baseline filtering, before grouping.

## Compare a reviewed baseline

[Create and review a baseline once](./suppressions.md#review-existing-debt-once). Commit it. In the build, use it read-only.

```bash
strato check . --baseline .strato-baseline.json --fail-on-warning --output json > report.json
```

Preserve the command's status. A failed policy can still produce a usable report. Handle [missing output](./appendix-c-output-format-specifications.md#when-is-there-a-report) before parsing. To use the same policy in a hook or Action, set `baseline` and `fail_on_warning` under `[tool.strato]`.

## Compare two revisions

Use `strato diff` to fail a pull request when a new async entry reaches a known blocker or a change introduces a new blocking site. A [baseline](./suppressions.md#baseline-format) accepts an intervention by fingerprint. A comparison also tracks **which async entry can reach it**.

Generate a full report at the project root of the base revision. Omit `--selected-only` and `--first-party`. Use a configuration without a baseline. Keep `base.json` as a build artifact.

```bash
status=0
strato check . --all-paths --output json > base.json || status=$?
if [ "$status" -gt 1 ]; then exit "$status"; fi
```

Repeat on the proposed revision with the same Strato version, Python target, source roots, analysis settings and library overrides. Bring `base.json` into this job before running the comparison.

```bash
status=0
strato check . --all-paths --output json > head.json || status=$?
if [ "$status" -gt 1 ]; then exit "$status"; fi
strato diff base.json head.json
```

Both `check` commands can exit 1 and still produce valid reports. The snippets let `diff` decide whether new exposures should fail the job. Enforce any required [coverage checks](#choose-a-policy) separately. A grouped report, partial scan, active baseline or waived finding can hide callers. Strato rejects these inputs and incompatible reports with exit 2.

To reproduce, copy [A12](https://github.com/tasercake/strato/tree/main/tests/fixtures/a12_multiple_callers) into an empty directory. Remove `handler_b` for the base scan and restore it for the second scan. Expect **exit 1**, one unchanged exposure and one new exposure. Both handlers reach the same `time.sleep`. Repeating the comparison with identical reports exits 0.

### Read a comparison

Use `strato diff base.json head.json --output json` for a versioned report. Each exposure combines the entry's file and function name with the [intervention fingerprint](./appendix-c-output-format-specifications.md#fingerprints). Moving a function down a few lines preserves its identity. Renaming it can produce a removal and an addition.

- `new_exposures` lists entries, intervention and terminal locations, fingerprints and targets. `existing_terminal` is true when the base report already contained the blocking site.
- `unchanged` counts matches. `no_longer_observed` lists paths missing from the second scan. Check why they disappeared before counting them as fixes.
- `coverage_losses` flags missing sources or stubs, failed files, newly missing imports, omitted local definitions, extra unresolved calls and new warnings. A deliberately deleted file can appear here. Review unexpected changes with [`strato doctor`](./supporting-systems.md#doctor-options).
- `exit_code` is 1 if there are new exposures and 0 otherwise. Coverage losses alone leave it at 0.

## GitHub Actions

The [working scan job](https://github.com/tasercake/strato/blob/main/.github/workflows/ci.yml#L12) downloads the tested Linux wheel, installs it, checks a directory and uploads SARIF. It grants `contents: read`, `actions: read` and `security-events: write` on pushes to main.

The [composite Action](https://github.com/tasercake/strato/blob/main/action.yml) expects `strato` on PATH. Pin the Action and binary together. It accepts `path` and `strict`, uses `--all-paths` and returns `exit-code` and, when available, `sarif`. Run the upload even on a policy rejection if the SARIF output exists. The scan step preserves failure status.

## Pre-commit

The [hook](https://github.com/tasercake/strato/blob/main/.pre-commit-hooks.yaml) runs `strato check .` using the installed binary when Python, stub or TOML files trigger it. It checks the whole project so changes in a helper can affect callers elsewhere. Pin its revision with the CLI.
