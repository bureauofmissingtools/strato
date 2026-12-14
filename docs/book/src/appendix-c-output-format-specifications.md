# JSON and SARIF

Use `strato check . --output json` or `strato check . --output sarif`. Read stdout separately from progress and errors on stderr. Use the process exit status even when the report is empty.

## When is there a report?

| Example | Exit | JSON stdout |
|---|---:|---|
| Policy passes, even with advisory findings | 0 | Report |
| A2, transitive blocker | 1 | Report with `findings` in `coverage.policy_failures` |
| Unknown configuration key | 2 | Empty |
| A44, every source excluded at discovery | 3 | Empty |
| Only selected file has invalid syntax | 3 | Report with a syntax warning and `no_analyzable_sources` |

Fatal setup failures can precede serialization. A write failure can leave partial data. Check for a complete document before parsing. Use [the CLI reference](./supporting-systems.md#exit-codes) for policy semantics.

## JSON format

The CLI emits one object with `version` (currently the string `"1.1"`), `diagnostics`, `warnings`, `coverage` and integer `exit_code`. The [Rust report](./architecture-overview.md#public-api-contract-strato_core) supplies only the first three. Pin a tested version during alpha, check the schema version and tolerate extra fields. Use codes and structured locations for comparisons. Human wording can change.

### Diagnostic fields

- `code` is STRATO001 through STRATO004. `severity` is `error` or `warning`. `message` and `help` are strings. `intervention_strategy` records the selected strategy.
- `primary_location` is displayed. `intervention_location` and `terminal_location` determine [waivers](./suppressions.md#choose-the-line). Each has project-relative `file`, one-based `line` and Unicode code point `column`. Optional `end_line` and `end_column` describe an exclusive end.
- `related_locations` adds messages to source positions. `chain` lists functions in call order, with `is_async` and `is_first_party` flags. Unknown external files and lines are null. `additional_paths` is a positive integer only when more paths share the group.
- `fingerprint` and `terminal_fingerprint` identify the intervention pair and blocking site respectively.

### Warnings and coverage

A warning has `kind`, `message` and an optional `file`. Kinds are `syntax`, `adapter`, `import`, `coverage`, `configuration` and `general`.

- `python_version` and `source_roots` describe the analysis environment. `property_dispatch` appears only for active rules.
- `selected_files` records the request after selection. `analyzed_files` and `failed_files` can include surrounding project sources. `source_files` counts attempts. `stub_files` tracks declarations separately.
- `skipped` maps paths to reasons. `omitted_local_files` maps referring files to excluded local definitions' paths. `unresolved_imports` maps files to missing symbols or modules. `unresolved_sites` maps files to arrays of line and column positions.
- `warning_count`, `unresolved_calls`, `waived`, `baselined` and `findings` are counts. `policy_failures` is an array of `findings`, `analysis_warnings`, `unresolved_calls` or `no_analyzable_sources`. An empty array means the policy passed.

### Grouped report

This is the [two-caller example](./suppressions.md#how-many-findings-count) with `--output json`. Use `--all-paths` to expand it.

```json
{{#include ../examples/grouped.json}}
```

### Missing import

A51 with `--strict --output json` fails the coverage policy without a blocking diagnostic.

```json
{{#include ../examples/gap.json}}
```

## Fingerprints

`fingerprint` identifies the async intervention paired with a terminal call. `terminal_fingerprint` identifies the blocker independently of the caller. Both use SHA-256 over project-relative source identity, enclosing callable, expression, occurrence and target. Moving a call down the file preserves its identity. Editing the expression, changing its file or renaming the enclosing function can change the hash. Identical repeated expressions use an occurrence number. Use a separate baseline for each project.

`coverage.findings` counts unsuppressed paths before grouping. Review `policy_failures` to distinguish findings, analysis warnings, unresolved calls and unusable input. Each skipped subtree appears once. Unknown external calls without a matching rule may resolve successfully and still contribute no blocking edge.

## SARIF v2.1.0 format

Use `--output sarif` for one SARIF run. Each displayed diagnostic produces a result. Use `--all-paths` for ungrouped output. Source paths are URI-encoded and columns use `unicodeCodePoints`.

| Strato field | SARIF location |
|---|---|
| Diagnostic code | `ruleId` |
| Severity | `level` |
| Primary site | `locations[0].physicalLocation` |
| Related sites | `relatedLocations` |
| Chain | `codeFlows[0].threadFlows[0].locations` |
| Additional entry paths | `properties.additionalPaths` when grouped |
| Warnings | `invocations[0].toolExecutionNotifications` |
| Intervention and terminal hashes | `partialFingerprints` |
| Run inventory and project directory | `invocations[0].properties` |
| Policy status | `invocations[0].exitCode` |

Paths use the nearest Git root, falling back to the working directory when it contains the project. An external link can omit a physical location. A policy rejection leaves `executionSuccessful` true. A run with no usable selected source sets it to false when an analysis report is available. Fatal setup failures can exit before producing a report.
