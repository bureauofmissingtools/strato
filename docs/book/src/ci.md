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

Both `check` commands can exit 1 and still produce valid reports. The snippets let `diff` decide whether the change should fail the job. A grouped report, partial scan, active baseline or waived finding can hide callers. Strato rejects these inputs and incompatible reports with exit 2.

Add `--fail-on-coverage-loss` to the `diff` command to fail with exit 1 when the comparison detects a coverage loss, even if no new exposure appears. Existing gaps shared by both revisions do not trigger this option. Use the [check policies](#choose-a-policy) to reject existing gaps too.

To reproduce, copy [A12](https://github.com/bureauofmissingtools/strato/tree/main/tests/fixtures/a12_multiple_callers) into an empty directory. Remove `handler_b` for the base scan and restore it for the second scan. Expect **exit 1**, one unchanged exposure and one new exposure. Both handlers reach the same `time.sleep`. The call to `helper()` in `handler_b` is a new async boundary, so the change is `new_intervention`. Repeating the comparison with identical reports exits 0.

### Read a comparison

Strato groups new paths by the async function that calls synchronous code, the kind of change and its likely cause. Suppose four callers each upload two files through the same async helper. If the helper checks and opens each file inline, the comparison can show all 16 paths as a single group. The text view gives a shortest example chain and counts callers, boundary calls and blocking sites. Use `strato diff base.json head.json --output json` to inspect every path. Each exposure combines the entry's file and function name with the [intervention fingerprint](./appendix-c-output-format-specifications.md#fingerprints). Moving a function down a few lines preserves its identity. Renaming it can produce a removal and an addition.

| `change` in `new_exposures` | What to review |
|---|---|
| `new_entry` | A different async caller reaches an existing intervention. Check the caller even if a baseline already accepts that intervention. |
| `new_intervention` | A different async boundary reaches an existing blocking site. Inspect the call at `intervention_location`. |
| `new_terminal` | The base scan had no matching blocking site. Check `terminal_location` for a new operation or a change to its identity. |

- `groups` lists the boundary `owner`, distinct `entries`, `interventions`, `terminals`, operation `targets`, a representative `chain` and the number of `paths`. Grouping leaves the individual exposures and exit status intact.
- `new_exposures` lists the entry, `chain`, intervention and terminal locations, fingerprints and target for each addition. `existing_terminal` is true when the base report already contained the blocking site.
- `unchanged` counts matches. `no_longer_observed` lists missing paths with their original chains. Check why they disappeared before counting them as fixes.
- `coverage_losses` flags missing sources or stubs, failed files, newly missing imports, omitted local definitions, extra unresolved calls and new warnings. A deliberately deleted file can appear here. Unresolved calls are compared by count per file, so one newly unresolved call can replace another undetected. Review unexpected changes with [`strato check --explain-coverage`](./supporting-systems.md#inspect-coverage).
- `gated_exposures` counts paths with `gated` set to true. A positive count or a coverage loss with `fail_on_coverage_loss` enabled gives `exit_code` 1. Otherwise it is 0.

### Review likely refactors and resolution changes

By default every new path counts. To make likely refactors and improved resolution advisory, run `strato diff base.json head.json --only-new`. Expect exit 0 if every new path is advisory and any separate coverage policy passes. In the A12 example above, the new caller still gives exit 1. The JSON flag `only_new` records the policy. Each group and new exposure has an `attribution` and a `gated` flag.

| Attribution | Evidence | Counts with `--only-new` |
|---|---|---|
| `new_exposure` | A new caller, a new operation or insufficient evidence to pair the addition | Yes |
| `boundary_changed` | The same async entry lost a path to the same terminal fingerprint and gained one through a different boundary | No |
| `possible_refactor` | The same async entry lost a path with the same operation and identical call expression, for example after moving code to another helper | No |
| `newly_resolved` | A direct call to the same unique callee in the same async definition and file was unresolved in the base | No |

After removing exact matches, Strato assigns `boundary_changed` or `possible_refactor` only when the evidence pairs one removed path with one addition. The new path includes `previous_location` for the earlier boundary. The removed path stays visible in `no_longer_observed`. Expanded JSON checks can include `coverage.call_origins` with source positions and hashes of the call expression or the enclosing name and callee. Older reports without these hints can still match terminal fingerprints.

Review advisory paths too. New argument values, a change in receiver type or a loop around an existing call can make an operation much more expensive. The callee match ignores arguments, so use the default gate if you need to review every new path. Neither policy measures runtime frequency.

## GitHub Actions

The [working scan job](https://github.com/bureauofmissingtools/strato/blob/main/.github/workflows/ci.yml#L12) downloads the tested Linux wheel, installs it, checks a directory and uploads SARIF. It grants `contents: read`, `actions: read` and `security-events: write` on pushes to main.

The [composite Action](https://github.com/bureauofmissingtools/strato/blob/main/action.yml) expects `strato` on PATH. Pin the Action and binary together. It accepts `path` and `strict`, uses `--all-paths` and returns `exit-code` and, when available, `sarif`. Run the upload even on a policy rejection if the SARIF output exists. The scan step preserves failure status.

### Compare pull request checkouts

To gate new exposures, check out the base and proposed revisions side by side. With a matching [unstable CLI](./installation.md#unstable) already on PATH, add these steps to a `pull_request` job. This example uses the Action from the base checkout of Strato itself. In another repository, replace `./base` in the `uses` field with `bureauofmissingtools/strato@<pinned-commit>`.

```yaml
- uses: actions/checkout@v7.0.1
  with:
    ref: ${{ github.event.pull_request.base.sha }}
    path: base
- uses: actions/checkout@v7.0.1
  with:
    ref: ${{ github.event.pull_request.head.sha }}
    path: proposed
- uses: ./base
  with:
    base-path: base
    path: proposed
    fail-on-coverage-loss: 'true'
```

Use the two project roots as the paths. With `base-path`, the Action runs two uncached full scans, prints the comparison and returns its status in `exit-code`. This mode produces no SARIF. Expect exit 0 for unchanged exposures and coverage, 1 for a new exposure or a coverage loss with the option above, and 2 for incompatible reports. Set `only-new: 'true'` for the advisory policy above. Set `strict: 'true'` to also run `strato check . --explain-coverage --strict` on the proposed revision if the comparison passes.

## Pre-commit

The [hook](https://github.com/bureauofmissingtools/strato/blob/main/.pre-commit-hooks.yaml) runs `strato check .` using the installed binary when Python, stub or TOML files trigger it. It checks the whole project so changes in a helper can affect callers elsewhere. Pin its revision with the CLI.
