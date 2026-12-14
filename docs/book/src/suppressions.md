# Waivers and baselines

Fix the underlying call whenever possible. For a reviewed exception, choose the narrowest scope that matches the decision.

## Choose the line

Use `# noqa: STRATO001` or `# strato: ignore[STRATO002] expires=2027-03-31 -- APP-42` on the **same line** as the intervention or terminal call. Replace the code and date with your own. Expiry is optional and inclusive through that date in UTC. Bare `# noqa` does nothing. Expired or malformed Strato directives can produce warnings and leave the finding active.

For [the A16 property example](./error-reporting-diagnostics.md#intervention-point-strategy), these are the results of placing `# noqa: STRATO003` on one line at a time.

| JSON field | Line | Result |
|---|---:|---|
| `primary_location` | 12 | Property highlighted. Finding remains without a warning. |
| `intervention_location` | 16 | Async caller waived. |
| `terminal_location` | 9 | HTTP call waived for every matching caller. |

The display strategy does not change the two eligible locations. Check `coverage.waived` and rerun with `--all-paths` to make sure you suppressed the intended calls.

## How many findings count?

A12 has two callers sharing a terminal. From the repository root, run this command to override the fixture's `async-boundary` setting.

```bash
strato check tests/fixtures/a12_multiple_callers --intervention-strategy first-party-deepest --max-findings 1
```

```text
{{#include ../examples/grouped.txt}}
```

**Exit 1.** The report has one diagnostic group, `additional_paths: 1`, `coverage.findings: 2` and two distinct fingerprints when expanded. A baseline would record two entries. With the fixture's own strategy, the two primary locations differ, so it displays two diagnostics.

## Review existing debt once

Start at your project root without an active baseline. Save the expanded report for review. This inspection handles an expected policy rejection in a fail-fast shell while preserving setup failures.

```bash
status=0
strato check . --all-paths --output json > findings.json || status=$?
if [ "$status" -gt 1 ]; then exit "$status"; fi
```

Read `findings.json`. Review coverage, policy failures and individual paths. Resolve unexpected gaps before accepting debt. After review, run this separately on the same revision.

```bash
strato check . --write-baseline .strato-baseline.json --fail-on-warning
```

Writing bypasses the finding budget and any configured baseline comparison. Inline waivers still apply. A failed coverage policy prevents publication. Strato writes atomically and refuses to replace unrelated files. A refresh can replace a valid baseline, so review its diff before committing it. Use [read-only comparison in CI](./ci.md).

## Baseline format

Baseline version `1` is independent of the CLI report version. The `findings` object maps each accepted intervention fingerprint to its file, line, code and target. Matching uses the fingerprint. The remaining fields help review changes. This is the baseline for A12.

```json
{{#include ../examples/baseline.json}}
```

Moving a call down the file usually preserves its identity. Editing an expression, renaming its enclosing function or moving it between files may invalidate an entry. Review repeated identical calls carefully because their occurrence numbers distinguish them. Keep separate baselines for independent projects.
