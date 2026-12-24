# JSON and SARIF

Use `strato check . --output json` or `strato check . --output sarif`. Read stdout separately from progress and errors on stderr. Use the process exit status even when the report is empty.

For the separate `strato check . --impact --output json` report, see [Impact JSON](#impact-json).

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

The CLI emits one object with `version` (currently the string `"2.0"`), `diagnostics`, `warnings`, `scan`, `summary`, `coverage` and integer `exit_code`. The [Rust report](./architecture-overview.md#public-api-contract-strato_core) supplies only the first three. Pin a tested version during alpha, check the schema version and tolerate extra fields. Use codes and structured locations for comparisons. Human wording can change.

### Scan and summary

Since version 0.2.0, `scan` records the Strato version, full-project selection, path expansion, baseline and public API settings and a configuration fingerprint. [Diff](./ci.md#compare-two-revisions) checks compatibility before comparing callers.

`summary.paths` equals `coverage.findings`. `summary.sites` counts distinct terminal positions. `origins` gives both counts for each source category present. A shared site can appear in multiple categories. `candidates` contains the full [ranked list](./error-reporting-diagnostics.md#choose-what-to-review), including tests and examples. Each candidate supplies an example terminal location and context, the function to review, category, operations, counts of paths, application paths and sites, and review guidance.

The [development build](./installation.md#unstable) adds `entry` (the example's first chain frame), `confidence` and a priority `rationale`. When the function is a shared helper, `categories` lists all operation families and `category` describes the chosen example. Confidence applies to that example. Check each diagnostic before generalizing to the whole group.

### Diagnostic fields

- `code` is STRATO001 through STRATO004. `severity` is `error` or `warning`. `message` and `help` are strings.
- `category` describes the operation. `context` includes the entry file's `source` (`application`, `test` or `example`), an `entry` role or `unknown`, an optional `framework` and a `repeated` flag for a loop or comprehension.
- On the development build, `confidence.level` is `high` or `conditional`. Read `confidence.reason` for the static evidence. SARIF includes the same object in `result.properties.confidence`. An optional `context.cached` marks potential cache misses or first imports.
- `primary_location` is displayed. `intervention_location` and `terminal_location` determine [waivers](./suppressions.md#choose-the-line). Each has project-relative `file`, one-based `line` and Unicode code point `column`. Optional `end_line` and `end_column` describe an exclusive end.
- `related_locations` adds messages to source positions. `chain` lists functions in call order, with `is_async` and `is_first_party` flags. Unknown external files and lines are null. `additional_paths` is a positive integer only when more paths share the group.
- `fingerprint` and `terminal_fingerprint` identify the intervention pair and blocking site respectively.

### Warnings and coverage

A warning has `kind`, `message` and an optional `file`. Kinds are `syntax`, `adapter`, `import`, `coverage`, `configuration`, `general` and `library_override`. The last kind counts toward `warning_count` and appears in SARIF notifications, but never trips the warning gate.

Expanded check reports may include `coverage.call_origins` for [comparing revisions](./ci.md#read-a-comparison). The entries contain source positions and optional hashes for a call expression or a callee within its enclosing function. These hints are optional, can change as code moves and do not establish that two calls behave identically.

When versioned libraries are detected, `coverage.library_overrides` maps each distribution name to `revision`, `versions`, `platform` and `status` (`matched`, `unsupported`, `ambiguous` or `invalid_metadata`). A match describes the selected [library rules](./library-overrides.md) before project settings.

- `python_version` and `source_roots` describe the analysis environment. `property_dispatch` appears only for active rules.
- `selected_files` records the request after selection. `analyzed_files` and `failed_files` can include surrounding project sources. `source_files` counts attempts. `stub_files` tracks declarations separately.
- `skipped` maps paths to reasons. `omitted_local_files` maps referring files to excluded local definitions' paths. `unresolved_imports` maps files to missing symbols or modules. `unresolved_sites` maps files to arrays of one-based line and Unicode column positions. For a skipped protocol call, `implicit_operation` names the method (for example, `__str__`). Entries sort by line, column and operation within each file. Two operations at one position, such as `__enter__` and `__exit__`, count separately.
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

## Impact JSON

Run `strato check . --impact --output json` to get the full [migration ranking](./impact.md). The top-level object contains `version` (currently `"1.0"`), `summary`, `helpers`, `plan`, `warnings`, `coverage` and `exit_code`. The [coverage fields](#warnings-and-coverage) describe the original scan.

- `summary` counts async `entries` with findings, expanded `findings`, distinct `terminal_sites`, `findings_without_helper` and `module_findings` involving module initialization.
- Each `helpers` row identifies a synchronous helper by `name` and `location` (`FILE:LINE`, or `FILE:LINE:COLUMN` for definitions sharing a line). It reports `affected` and `cleared` entries, `removed` and `remaining` findings, and the count `via_module` of original findings through the helper that involved module initialization.
- `plan` is empty unless you supply `--fix`. Each step identifies the added helper and reports cumulative `affected`, `cleared`, `removed` and `remaining` counts. An entry counts once toward `affected` when at least one original explanation passes through any selected helper. `newly_cleared` counts entries that this step clears beyond the preceding steps.
- Each step’s `remaining_example` is an array of labels for one surviving chain from an affected entry. It includes definition locations for project functions. An empty array means no affected entry has a remaining finding. Other entries can still have findings.

## SARIF v2.1.0 format

Use `--output sarif` for one SARIF run. Each displayed diagnostic produces a result. Use `--all-paths` for ungrouped output. Source paths are URI-encoded and columns use `unicodeCodePoints`.

| Strato field | SARIF location |
|---|---|
| Diagnostic code | `ruleId` |
| Severity | `level` |
| Primary site | `locations[0].physicalLocation` |
| Related sites | `relatedLocations` |
| Chain | `codeFlows[0].threadFlows[0].locations` |
| Operation and execution context | `properties.category` and `properties.context` |
| Additional entry paths | `properties.additionalPaths` when grouped |
| Warnings | `invocations[0].toolExecutionNotifications` |
| Intervention and terminal hashes | `partialFingerprints` |
| Run inventory and project directory | `invocations[0].properties` |
| Policy status | `invocations[0].exitCode` |

Paths use the nearest Git root, falling back to the working directory when it contains the project. An external link can omit a physical location. A policy rejection leaves `executionSuccessful` true. A run with no usable selected source sets it to false when an analysis report is available. Fatal setup failures can exit before producing a report.
