# Run in CI

Use `strato diff` to stop a pull request from introducing blocking paths. Existing paths can stay in the project. No baseline, report files or second checkout are required. For the Git interface, use the [development build](./installation.md#unstable) until the next release.

## GitHub Actions

Save this as `.github/workflows/strato.yml` in the project you want to check.

```yaml
name: Strato
on: pull_request
permissions:
  contents: read
jobs:
  strato:
    runs-on: ubuntu-24.04
    steps:
      - uses: bureauofmissingtools/strato@v1
```

The [Strato Action](https://github.com/bureauofmissingtools/strato/blob/v1/action.yml) compares the pull request head with its common ancestor with the target branch. It marks new blocking calls inline and writes a job summary with a local reproduction command. Existing blocking paths can stay.

Use the step in any `pull_request` job on GitHub-hosted Ubuntu. It fetches both commits and their history into a temporary repository using the job's read-only token. It leaves your checkout alone and runs no project code or dependency installation. On a cache miss it builds a pinned Strato CLI and saves it before running the comparison.

Use `@v1` for compatible Action updates, `@v1.0.0` for a fixed version or a reviewed commit SHA for an immutable pin. Action versions are independent of the Python package version.

To try it without blocking merges, set `advisory` on the step. Set `path` to a service directory to check a single project. Both inputs are optional.

```yaml
steps:
  - uses: bureauofmissingtools/strato@v1
    with:
      path: services/catalog
      advisory: true
```

Advisory mode turns findings into warnings and accepts exit 1. Invalid paths, missing commits and analysis failures still fail the job. Give the step an `id` to read its original CLI status through the `exit-code` output. Use separate jobs for independently configured services. If analysis requires installed libraries or stubs, run the CLI in your own prepared environment.

To delegate the entire job, use the [reusable workflow](https://github.com/bureauofmissingtools/strato/blob/v1/.github/workflows/diff.yml) with the same optional inputs and permissions.

```yaml
jobs:
  strato:
    uses: bureauofmissingtools/strato/.github/workflows/diff.yml@v1
```

### Compare pull request checkouts

In other CI systems, install the same Strato revision used by your team and fetch both commits and their history into one checkout. Run from the project root. Replace `origin/main` and `HEAD` with the target and actual proposal SHAs when the runner checks out a synthetic merge.

```bash
strato diff origin/main...HEAD
```

Exit **0** permits the change, **1** rejects a regression or configured coverage loss and **2** means the comparison failed. With `CI=true` or `CI=1`, bare `strato diff` returns 2 to avoid accidentally testing a clean checkout. If history is missing, fetch the refs and deepen the clone. For GitHub's checkout action, use `fetch-depth: 0`.

### Upload a full scan

For SARIF, the [full-scan Action](https://github.com/bureauofmissingtools/strato/blob/v1/.github/actions/check/action.yml) (`bureauofmissingtools/strato/.github/actions/check@v1`) runs a separate full `check` with the installed Strato binary. It accepts `path` and `strict`, uses `--all-paths` and returns `exit-code` and `sarif`. The [scan job](https://github.com/bureauofmissingtools/strato/blob/main/.github/workflows/ci.yml) demonstrates uploading a full report after a policy rejection.

## Compare two revisions

Work from the service directory containing its `pyproject.toml`, or the directory containing the complete project if it has no configuration.

```bash
strato diff
strato diff --staged
strato diff origin/main
strato diff origin/main...HEAD
```

| Command | What Strato compares |
|---|---|
| `strato diff` | HEAD against local files, including staged, unstaged and nonignored untracked files |
| `strato diff --staged` | HEAD against the Git index, including staged deletions |
| `strato diff origin/main` | The merge base of origin/main and HEAD against local files |
| `strato diff A...B` | The merge base of A and B against commit B, ignoring local edits |

The merge base is the last common ancestor. If the target branch fixed an old blocker after you branched, the unchanged path on your branch does not count as a regression. Strato uses local Git objects and never switches branches, stashes changes or fetches history.

Try [A12](https://github.com/bureauofmissingtools/strato/tree/main/tests/fixtures/a12_multiple_callers) in a fresh repository. Commit the example without `handler_b`, then restore that function. Expect `strato diff` to exit 1 with a new path through `handler_b` and one unchanged path. Before staging, `strato diff --staged` exits 0. Stage the file and it exits 1.

### What is analyzed

Both snapshots include Python sources, stubs, TOML files and Git ignore rules. Strato analyzes the entire selected service on each side, including unchanged callers of edited helpers. The project directory is the configuration root. Use repository-relative project layouts and keep source roots, stub roots and TOML library rules inside the repository. Linked sources, unmerged index entries, incompatible analysis settings and snapshots with no analyzable sources can prevent comparison. Submodule contents are outside the parent Git tree.

Both scans share the current Python environment. For reproducibility, pin the CLI and dependencies. Python targets, source roots, library selections and analysis rules must match. Strato bypasses the syntax cache, baselines and inline waivers for comparisons. A baseline accepts a blocking intervention. A new caller of an accepted intervention can still introduce a regression.

## Read a comparison

Review each regression once. Several operations behind the same async boundary can appear in one group. Strato highlights a changed call on a representative chain when available, otherwise the async boundary. Follow the chain to the terminal operation. A path count does not measure latency or frequency.

Use `strato diff origin/main...HEAD --output json` for structured results. Version `2.0` includes the resolved `base` and `head`, project prefix, `reproduce` command, `regressions`, `groups`, `new_exposures`, `unchanged`, `no_longer_observed`, `coverage_losses` and `exit_code`. Each group has a representative `location`, a `changed_line` flag, a chain and remediation help. The number of individual gated paths is `gated_exposures`.

Exposure identity includes the entry file, async function and [intervention fingerprint](./appendix-c-output-format-specifications.md#fingerprints). Moving a function down the file preserves identity. Renaming it can produce a removal and an addition.

| Change | Meaning |
|---|---|
| `new_entry` | A new caller reaches an existing async boundary and blocking site. |
| `new_intervention` | A new async boundary reaches an existing blocking site. |
| `new_terminal` | The blocking site or its identity is new. |

### Review likely refactors and resolution changes

Only `new_exposure` fails by default. Strato keeps `boundary_changed`, `possible_refactor` and `newly_resolved` paths advisory. Refactor attribution requires a unique pairing within the same entry. A matching callee can still receive different arguments, so review the advisory groups too.

Coverage losses include missing files or stubs, failed sources, additional unresolved calls, newly missing imports and new warnings. A deletion can be intentional. Unresolved calls are compared by count per file. Investigate unexpected changes with [coverage details](./supporting-systems.md#inspect-coverage). Disappearing paths alone cannot prove a fix.

For example, removing the [receiver annotation](./known-limitations-scope-boundaries.md) from A57 puts the old STRATO004 path in `no_longer_observed`. The comparison also lists an `unresolved_calls` increase in `coverage_losses`. Run `check --output json` on the new revision to find `implicit_operation` in `coverage.unresolved_sites`. Changing to the safe receiver in A58 removes the path without a coverage loss.

Use `--fail-on-coverage-loss` to gate losses, or commit the following setting. The policy applies if enabled on either side. Existing gaps shared by both scans do not fail it.

```toml
[tool.strato.diff]
fail_on_coverage_loss = true
```

## Choose a policy

Start with `strato check . --severity warning -v` to review findings without failing on them under the default policy. Check [coverage](./known-limitations-scope-boundaries.md) before enabling a gate.

Use `--strict` to reject analysis warnings and unresolved calls. To set individual checks or a finding budget for the project, use the [policy settings](./appendix-d-configuration-schema.md#core-settings) in `pyproject.toml`. For example, this configuration counts warning-level findings and rejects analysis warnings.

```toml
[tool.strato]
fail_on = "warning"
fail_on_warning = true
```

## Compare a reviewed baseline

[Create and review a baseline once](./suppressions.md#review-existing-debt-once). Commit it. In the build, use it read-only.

```bash
strato check . --baseline .strato-baseline.json --output json > report.json
```

Preserve the command's status. A failed policy can still produce a usable report. Handle [missing output](./appendix-c-output-format-specifications.md#when-is-there-a-report) before parsing. To use the same policy in a hook or Action, set `baseline` and `fail_on_warning` under `[tool.strato]`.

## Pre-commit

The [hook](https://github.com/bureauofmissingtools/strato/blob/main/.pre-commit-hooks.yaml) runs `strato check .` using the installed binary when Python, stub or TOML files trigger it. It checks the whole project so changes in a helper can affect callers elsewhere. Pin its revision with the CLI.
