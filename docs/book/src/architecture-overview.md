# Architecture and Rust API

Strato reads a project snapshot, asks ty which definitions the code uses and computes which async paths can reach a blocking operation. The [pipeline](./analysis-pipeline.md) describes seven conceptual phases. The diagram shows which data crosses the actual implementation boundaries.

```mermaid
flowchart TD
    A[Selection and configuration] --> B[Source snapshot and rules]
    B --> C[Ruff and ty via strato_ty_adapter]
    B --> D[Strato syntax cache]
    D --> E[Declarations and semantic facts]
    C --> E
    E --> F[Release facade and build graph]
    B -->|Rules| F
    F --> G[Annotated nodes and call edges]
    G --> H[Tarjan propagation]
    H --> I[Explain, filter and group paths]
    I --> J[Report, coverage and exit code]
```

The [core entry point](https://github.com/bureauofmissingtools/strato/blob/main/crates/strato_core/src/lib.rs) releases the facade before building the graph. The graph builder consumes Strato-owned declarations and normalized facts. It applies annotations while registering nodes. Only syntax and discovery metadata can persist on disk. A short-lived [session](./analysis-pipeline.md#in-memory-sessions) can retain the underlying database in memory between checks.

## Terminal review

The CLI builds an in-memory view from the completed check. It sets `retain_paths` on a grouped analysis to collect unsuppressed callers in `AnalysisOutput.individual_paths` while the reporter groups them. The text report, projections and policy decisions still use the original groups. [Ratatui](https://ratatui.rs/) runs only in the foreground client. On Linux, interactive and plain sessions have distinct socket identities. The worker returns review data and the text summary together, so selecting another caller requires no new analysis. Strato keeps review state in memory.

The [registry generator](https://github.com/bureauofmissingtools/strato/blob/main/scripts/update_agents.mjs) uses the pinned [acpx registry](https://github.com/openclaw/acpx) to select portable, locally installed launchers. Run `node scripts/update_agents.mjs` to regenerate the embedded list after updating the package version and checksum. Only an explicit [send](./error-reporting-diagnostics.md#ask-a-coding-agent) starts acpx.

## Public API contract (`strato_core`)

Call `analyze_path_with_options` for one path or `analyze_paths_with_options` to select several paths in one project. Library defaults preserve individual interventions. For Rust code that constructs `AnalysisOptions` directly, set `retain_paths: false` or inherit `..AnalysisOptions::defaults()` to skip collecting extra paths. To match CLI grouping, create a mutable `AnalysisOptions` value with `AnalysisOptions::defaults()` and set its `group_by_site` field to `true`.

For sequential checks in the same environment, create an `AnalysisSession::default()` and pass `Some(&mut session)` to `impact::check_in_session`. The library keeps the session in the calling process until you drop it. It never starts a background worker.

| Value | Contents |
|---|---|
| `output.report.to_json_value()` | `version`, `diagnostics`, `warnings` |
| [CLI JSON document](./appendix-c-output-format-specifications.md) | All report fields plus `coverage` and `exit_code` at top level |

`AnalysisOutput` also carries the project root, effective output format, source count, unresolved-call count and text excerpts. Inspect `exit_code` on successful Rust results. An all-syntax-error run can return a report with status 3. Discovery of no selected sources instead returns an error. Configuration and fatal I/O errors also return errors.

For [migration planning](./impact.md), call `analyze_impact(&paths, &options, &fixes)` with project paths, `AnalysisOptions` and an ordered slice of `String` selectors such as `"main.py:16"`. An empty slice requests only the ranking. The returned `impact::ImpactOutput` serializes to the [impact JSON format](./appendix-c-output-format-specifications.md#impact-json).

See the [report type](https://github.com/bureauofmissingtools/strato/blob/main/crates/strato_core/src/reporter.rs) and [CLI serializer](https://github.com/bureauofmissingtools/strato/blob/main/crates/strato_cli/src/output/json.rs).
