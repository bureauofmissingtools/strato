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

With `--output json` the CLI writes the following typed report. The top-level fields are always present. Unknown external locations use null. Recoverable warnings contain a message and an optional file. A grouped diagnostic includes a positive integer `additional_paths` when it represents other entry paths. Use `--all-paths` to expand them.

```json
{
  "version": "1.0",
  "diagnostics": [
    {
      "code": "STRATO002",
      "severity": "error",
      "message": "Transitive blocking call reachable from async context",
      "primary_location": {
        "file": "main.py",
        "line": 7,
        "column": 5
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
  "warnings": []
}
```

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

An external chain entry can have a message without a physical location. An analysis warning alone does not make the invocation unsuccessful.
