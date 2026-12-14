# Appendix C: Output Format Specifications

### Text Format

The following examples come from `strato check tests/fixtures/a02_transitive_blocking --no-cache`. All formats use one-based lines and Unicode code point columns. Use `-v` for file, unresolved call and warning counts on stderr.

```text
main.py:7:5: error STRATO002: Transitive blocking call reachable from async context
  7 |     time.sleep(1)
    |     ^
  chain: handler -> helper -> time.sleep
  main.py:3:11: async function handler defined here
  main.py:6:1: helper defined here
  main.py:4:5: async boundary: helper
  help: Offload the synchronous call at the async boundary or convert the chain to async. Use asyncio.sleep()
1 finding, 0 warnings across 1 source file
```

### JSON Format

With `--output json` the CLI writes the following typed report. The top-level fields are always present. Unknown external locations use null. Recoverable warnings contain a kind, message and optional file. End positions are exclusive. A grouped diagnostic includes a positive integer `additional_paths` when it represents other entry paths. Use `--all-paths` to expand them.

```json
{
  "version": "1.1",
  "diagnostics": [
    {
      "fingerprint": "a49f2f3a8b3c4963da79ad0bf8076ccc35e0e9b8fc1fee9fa4990222002e301c",
      "terminal_fingerprint": "61154fb89f9aedb2c3e830cc5c35bf55bede96f3d21a06a5fe254a0f4beccf13",
      "intervention_location": {
        "file": "main.py",
        "line": 4,
        "column": 5,
        "end_line": 4,
        "end_column": 13
      },
      "terminal_location": {
        "file": "main.py",
        "line": 7,
        "column": 5,
        "end_line": 7,
        "end_column": 18
      },
      "code": "STRATO002",
      "severity": "error",
      "message": "Transitive blocking call reachable from async context",
      "primary_location": {
        "file": "main.py",
        "line": 7,
        "column": 5,
        "end_line": 7,
        "end_column": 18
      },
      "related_locations": [
        {
          "file": "main.py",
          "line": 3,
          "column": 11,
          "message": "async function handler defined here"
        },
        {
          "file": "main.py",
          "line": 6,
          "column": 1,
          "message": "helper defined here"
        },
        {
          "file": "main.py",
          "line": 4,
          "column": 5,
          "message": "async boundary: helper"
        },
        {
          "file": "main.py",
          "line": 7,
          "column": 5,
          "message": "blocking call: time.sleep"
        }
      ],
      "chain": [
        {
          "function": "handler",
          "file": "main.py",
          "line": 3,
          "is_async": true,
          "is_first_party": true
        },
        {
          "function": "helper",
          "file": "main.py",
          "line": 6,
          "is_async": false,
          "is_first_party": true
        },
        {
          "function": "time.sleep",
          "file": null,
          "line": null,
          "is_async": false,
          "is_first_party": false
        }
      ],
      "help": "Offload the synchronous call at the async boundary or convert the chain to async. Use asyncio.sleep()",
      "intervention_strategy": "first-party-deepest"
    }
  ],
  "warnings": [],
  "coverage": {
    "python_version": "3.9",
    "source_roots": [
      "."
    ],
    "selected_files": [
      "main.py"
    ],
    "analyzed_files": [
      "main.py"
    ],
    "failed_files": [],
    "stub_files": [],
    "skipped": {},
    "source_files": 1,
    "unresolved_calls": 0,
    "unresolved_sites": {},
    "unresolved_imports": {},
    "omitted_local_files": {},
    "warning_count": 0,
    "waived": 0,
    "baselined": 0,
    "findings": 1,
    "policy_failures": [
      "findings"
    ]
  },
  "exit_code": 1
}
```

`fingerprint` identifies the async intervention paired with a terminal call. `terminal_fingerprint` identifies the blocker independently of the caller. Both use SHA-256 over project-relative source identity, enclosing callable, expression, occurrence and target. Moving a call down the file preserves its identity. Editing the expression, changing its file or renaming the enclosing function can change the hash. Identical repeated expressions use an occurrence number. Use a separate baseline for each project.

`coverage.findings` counts unsuppressed paths before grouping. Review `policy_failures` to distinguish findings, analysis warnings, unresolved calls and unusable input. Each skipped subtree appears once. Unknown external calls without a matching rule may resolve successfully and still contribute no blocking edge.

### SARIF v2.1.0 Format

Use `--output sarif` for one SARIF run. The CLI serializes results individually. Source paths are URI-encoded and columns use `unicodeCodePoints`.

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
