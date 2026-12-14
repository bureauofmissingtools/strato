# Error Reporting & Diagnostics

> **Decision recap:** [Error Reporting](./design-overview.md#error-reporting) established the intervention point strategy (first-party-deepest vs async-boundary) to guide users to the most actionable fix location. [Determinism Contract](./design-overview.md#determinism-contract) mandates deterministic output ordering for test stability and reproducible CI runs.

[async] [tooling]

### Error Codes

Strato emits four error codes, each corresponding to a distinct pattern of blocking call reachability from async contexts:

| Code | Meaning | Severity | Trigger Condition |
|------|---------|----------|-------------------|
| `STRATO001` | Direct blocking call in async function | Error | Async function directly calls a blocking function with no intermediary call edges |
| `STRATO002` | Transitive blocking call reachable from async context | Error | Async function reaches a blocking function through one or more non-special call edges |
| `STRATO003` | Blocking `@property` accessed in async context | Error | A property read, write or deletion reaches a blocker |
| `STRATO004` | Blocking dunder method invoked in async context | Error | Implicit dunder method call (e.g., `str(obj)`, `x + y`) transitively blocks |

#### Message Templates

The text renderer shows source context, a chain, related locations and a suggested fix. See [Appendix C](./appendix-c-output-format-specifications.md#text-format) for output from a real fixture. Use structured fields for programmatic comparisons.

#### Wrapper Attribution

An inline callback invocation retains the forwarding function and its invocation location. A protected executor callback does not generate a diagnostic. Blocking setup inside the wrapper can still appear on an ordinary call path.

### Error Code Classification Algorithm

The first special edge on the selected chain determines STRATO003 (property) or STRATO004 (implicit protocol invocation). For ordinary calls, a blocker called directly by the innermost async function remains STRATO001 even when another coroutine awaits it. A synchronous helper between that boundary and the blocker yields STRATO002.

### Intervention Point Strategy

The primary location is the suggested place to intervene. For STRATO003 and STRATO004 it is always the first property or implicit protocol operation. The following choice applies to ordinary calls.

#### Strategy: `first-party-deepest` (Default)

Select the deepest first-party link with a call site. This identifies the expression closest to the blocking operation.

#### Strategy: `async-boundary`

Choose the first transition from an async caller to a synchronous helper. If no pair of first-party links crosses this boundary, use the final call site.

#### Example Comparison

```python
import time

async def handle():
    await process()

async def process():
    validate()

def validate():
    time.sleep(1)
```

The default points at `time.sleep(1)`. With `--intervention-strategy async-boundary` the primary location moves to `validate()` inside `process`. The chain retains both async frames and the synchronous helper.

#### Tie-Breaking Rules

Stable traversal chooses a shortest path before selecting the primary link. [A55](./appendix-b-acceptance-test-cases.md#a40a55-additional-executable-cases) exercises two equal-length alternatives and one longer detour.

### Diagnostic Structure

The typed `Report` carries a version, diagnostics and recoverable warnings. The [JSON example](./appendix-c-output-format-specifications.md#json-format) shows the diagnostic fields. A grouped result can also include `additional_paths`.

#### Location Derivation from Ruff AST

Use definition and call-site byte ranges from the same snapshot as the parser. The reporter indexes line starts for coordinate conversion. A resolved stub can provide a related declaration even if a library has no analyzed body.

#### Column Convention (End-to-End)

Lines and columns are one-based. Columns count Unicode code points. SARIF specifies `unicodeCodePoints`.

### Related Locations

#### Related Location Rules by Error Code

Each diagnostic includes the async entry definition when known. STRATO002 can add intermediate definitions and the async boundary. STRATO003 and STRATO004 include the accessor or protocol definition. All three preserve the terminal call site, including when two blockers occur in one accessor. A known source or stub root can supply another definition. The text renderer avoids repeating the primary coordinate.

#### Example: STRATO002 with Related Locations

For `handler → helper → time.sleep`, the default points at `time.sleep` inside `helper`. The reader can follow related locations to the definitions of `handler` and `helper` and to the call at the async boundary.

### Deterministic Output Rules

#### Diagnostic Ordering

Order diagnostics by primary file, line, column, code, chain, message and related locations. Sort warnings by file and message.

#### Blocking Reason Path Selection

Retain a shortest explanation per async intervention and terminal site, breaking ties by stable graph order. Two calls to one helper at different locations are distinct interventions. The CLI streams these explanations through selection, waiver and baseline checks, then groups by code, primary location, terminal and root cause. Each group shows a shortest representative and counts additional paths. Use `--all-paths` for individual interventions. Cyclic detours are omitted.

#### BTreeMap Usage

Ordered maps and sets keep graph registration, stub joins and grouping deterministic.

#### Determinism Contract

The same selected files, environment, configuration and version should produce the same report regardless of worker completion order. Timings are measured separately.

### Output Formats

Strato supports three output formats:

| Format | Use Case | Audience |
|--------|----------|----------|
| **Text** | Terminal output, CI logs | Developers reading diagnostics directly |
| **JSON** | Programmatic consumption, IDE integration | Tools parsing Strato output |
| **SARIF** | GitHub Code Scanning, IDE integration | Security/quality platforms |

Format is controlled by the `--output` CLI flag:

```bash
strato check . --output text    # Default
strato check . --output json
strato check . --output sarif
```

Full specifications for each output format are provided in [Appendix C: Output Format Specifications](./appendix-c-output-format-specifications.md#appendix-c-output-format-specifications).
