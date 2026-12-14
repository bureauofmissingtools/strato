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

## GitHub Actions

The [working scan job](https://github.com/tasercake/strato/blob/main/.github/workflows/ci.yml#L100) downloads wheels built earlier in the workflow, installs them, checks a directory and uploads SARIF. It grants `contents: read`, `actions: read` and `security-events: write` on pushes to main.

The [composite Action](https://github.com/tasercake/strato/blob/main/action.yml) expects `strato` on PATH. Pin the Action and binary together. It accepts `path` and `strict`, uses `--all-paths` and returns `exit-code` and, when available, `sarif`. Run the upload even on a policy rejection if the SARIF output exists. The scan step preserves failure status.

## Pre-commit

The [hook](https://github.com/tasercake/strato/blob/main/.pre-commit-hooks.yaml) runs `strato check .` using the installed binary when Python, stub or TOML files trigger it. It checks the whole project so changes in a helper can affect callers elsewhere. Pin its revision with the CLI.
