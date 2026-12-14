# Architecture Overview

### System Diagram

```mermaid
flowchart TD
    A[pyproject.toml] --> B[1. Discovery<br/>Find Python files<br/>Load config]
    B -->|File paths + config| C[2. Parse<br/>Load parsed modules<br/>Extract syntax]
    C -.->|vendored Ruff/ty<br/>ProjectDatabase + parsed_module| C
    C -->|Parsed modules + syntax| D[3. Semantics<br/>Query StratoTyFacade<br/>Normalize facts]
    D -->|Facade facts + parsed modules| E[4. Build<br/>Construct project-wide call graph]
    E -->|Call graph| F[5. Annotate<br/>Mark known blocking functions<br/>from DB + @blocking]
    F -->|Annotated call graph| G[6. Propagate<br/>SCC decomposition<br/>+ topological blocking spread]
    G -->|Fully propagated graph| H[7. Report<br/>Find async->block paths<br/>Format diagnostics]
    H --> I[Text / JSON / SARIF output]
```

### Component Map

```
strato-cli (Rust binary)
├── strato_core          # Core analysis library
│   ├── discovery        # File finder, config loader
│   ├── parser           # Extracts syntax from Ruff parsed modules
│   ├── semantics        # Strato facade over vendored Ruff/ty semantic APIs
│   ├── graph            # Call graph data structures
│   ├── annotator        # Blocking function database + decorator detection
│   ├── propagator       # SCC-based blocking propagation
│   └── reporter         # Diagnostic generation + formatting
├── strato_ty_adapter    # Narrow compatibility layer over vendored Ruff/ty
├── strato_cache         # Incremental caching system
└── strato_cli           # CLI entry point, arg parsing, output formatting

vendor/ruff              # Pinned Ruff monorepo submodule
└── crates/
    ├── ruff_db
    ├── ruff_python_ast
    ├── ruff_python_parser
    ├── ty_project
    ├── ty_module_resolver
    ├── ty_python_core
    └── ty_python_semantic

strato (Python package)
└── strato/
    ├── __init__.py      # Re-exports decorators
    ├── _annotations.py  # @blocking, @non_blocking, @unblocker definitions
    └── py.typed         # PEP 561 marker
```

### Key Data Structures

| Structure | Purpose | Defined In |
|-----------|---------|------------|
| `StratoProject` | Owns the vendored Ruff/ty `ProjectDatabase` and exposes parsed modules, files, and semantic queries | [Phase 3: Semantics](./analysis-pipeline.md#phase-3-semantics-strato-ty-facade) |
| `StratoTyFacade` | Small Strato-owned API over vendored Ruff/ty helpers for call, attribute, property, and dunder target resolution | [Phase 3: Semantics](./analysis-pipeline.md#phase-3-semantics-strato-ty-facade) |
| `ResolvedTarget` | Normalized semantic target: first-party definition, external qualified aliases, or unknown | [Phase 3: Semantics](./analysis-pipeline.md#phase-3-semantics-strato-ty-facade) |
| `CallGraph` | Directed graph of function call relationships | [Graph Data Model](./call-graph-type-resolution.md#graph-data-model) |
| `BlockingDatabase` | Registry of known blocking functions | [Database Structure](./blocking-function-database-annotations.md#database-structure) |
| `EscapeHatchConfig` | Patterns recognized as safe executor wrapping | [Generalized Wrapper Registry](./escape-hatches-executor-wrappers.md#generalized-wrapper-registry) |
| `Diagnostic` | Reported issue with location, chain, and help text | [Error Codes](./error-reporting-diagnostics.md#error-codes) |
| `CacheStorage` | Strato-owned manifests and syntax for incremental analysis | [Caching Strategy](./supporting-systems.md#caching-strategy) |

### Public API Contract (`strato_core`)

```rust
use strato_core::{AnalysisError, AnalysisOptions, analyze_path_with_options};

fn inspect() -> Result<(), AnalysisError> {
    let mut options = AnalysisOptions::defaults();
    options.group_by_site = true;
    let output = analyze_path_with_options("src", &options)?;
    for issue in &output.report.diagnostics {
        println!("{} {}", issue.primary_location.file, issue.message);
    }
    Ok(())
}
```

Use `analyze_paths_with_options` for several selections in a single graph. `AnalysisOutput` carries a typed `report` with diagnostics and warnings, plus `exit_code`, `output_format`, `source_files`, `unresolved_calls` and text excerpts. Consumers that need a JSON value can call `output.report.to_json_value()`. The CLI serializes the report directly. Library defaults preserve individual entry paths. Set `group_by_site` for the CLI default.

Configuration and I/O failures and empty source selections return an error. Individual syntax, import and recoverable facade failures become warnings. See [exit codes](./supporting-systems.md#exit-codes).
