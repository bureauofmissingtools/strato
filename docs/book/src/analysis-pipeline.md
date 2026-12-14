# Analysis Pipeline

Strato's analysis runs as a seven-phase pipeline, each phase consuming the outputs of the previous.

```text
Discovery → Parse → Semantics → Build → Annotate → Propagate → Report
```

Each phase is designed for isolation, testability, and graceful degradation. Failures in early phases (syntax errors, semantic resolution failures) are collected as warnings but do not halt analysis.

### Phase 1: Discovery

**Objective:** Enumerate all Python files in the project and classify them as first-party or third-party.

Resolve [configuration](./supporting-systems.md#configuration-loading), source roots and stub paths. Infer the import base by walking regular package parents independently of the files selected for analysis. Canonicalize source and stub identities, apply exclusions and keep one source snapshot and content hash per file. Build the effective database and wrapper configuration. Unknown keys in Strato tables are configuration errors.

### Phase 2: Parse

**Objective:** Load Ruff parsed modules from the vendored Ruff/ty project database and extract Strato-owned syntactic declarations needed by later phases.

Use the pinned Ruff and ty project database over the source snapshot. A valid syntax-cache hit supplies declarations. Ruff supplies current syntax warnings on every run. A miss extracts Strato-owned declarations and positions from Ruff's parsed module. Stub declarations contribute metadata only. Parsing and semantic work can run across files in parallel, with results merged in stable file order. See [cache invalidation](./supporting-systems.md#cache-invalidation).

### Phase 3: Semantics (Strato ty Facade)

**Objective:** Query a narrow Strato-owned facade over vendored Ruff/ty and expose only the semantic facts Strato needs for blocking analysis.

#### Strato-owned setup

The pinned Ruff submodule is unmodified. `strato_ty_adapter` owns the integration with ty's project database, module resolver and semantic model. A new database is created per run. The adapter normalizes results before passing them to the core.

#### Facade API surface

`StratoTyFacade::syntax_in_file` exposes syntax, while `semantic_facts_in_file` returns calls, operations, annotation identities, module information, unresolved imports and a count of unknown calls. The adapter records execution scope separately from lexical scope so definition-time expressions and deferred bodies can have different callers. It uses public definition and type queries at the current pin. See the [semantic resolution chapter](./call-graph-type-resolution.md#semantic-resolution-via-vendored-ruffty).

#### Facts Strato consumes from ty

| Fact | Used For |
|------|----------|
| Resolved callable target for a call expression | Direct call and alias edge construction |
| Resolved callable target for a callable reference | Executor-wrapper synthetic edges |
| Resolved first-party definition identity | Mapping semantic targets to `CallGraphNode`s |
| External qualified aliases when available | Matching calls against blocking database phantom nodes, including public aliases and implementation-definition names |
| Attribute target and owning class | Method/property edge construction |
| Class hierarchy lookup for an operation | Dunder edge construction |
| Decorator target identity | Classification of `@blocking`, `@non_blocking`, and `@unblocker` syntax |
| Event-loop `run_in_executor` target identity | Executor-wrapper detection without a Strato-owned local resolver |

Strato does not serialize ty facts, expose ty's internal types from `strato_core`, or maintain a parallel import resolver. If a supported facade query returns `Unknown` for an individual expression, Strato creates no edge for that expression. External targets carry a deterministic set of possible qualified aliases because ty/typeshed may resolve a public symbol through an implementation module, inherited base class, or re-exported definition.

**Output:** `StratoProject` plus deterministic normalized semantic targets queried during this run. The ty project database and facade state are in-memory only.

### Phase 4: Build (Call Graph Construction)

**Objective:** Construct a directed graph of all function calls in the codebase.

Register source definitions by path, lexical name and offset. Bind stub annotations by resolved module, member and accessor role. Construct edges from semantic operations, including explicit callback invocation sites. Match external aliases against the effective database and stub metadata. A first-party definition needs an explicit project rule or annotation to be marked as a root.

**Detailed algorithm in [Call Graph & Type Resolution](./call-graph-type-resolution.md#call-graph--type-resolution).**

**Output:** `CallGraph = { nodes: Vec<CallGraphNode>, edges: Vec<CallEdge> }`

### Phase 5: Annotate

**Objective:** Mark known blocking functions using the blocking database and decorator annotations.

Graph construction applies annotation effects during registration. Explicit `@non_blocking` wins over `@blocking`, then project rules and built-ins. Stub bodies add no edges. An executor wrapper protects the designated callback, while its own synchronous setup remains visible.

### Phase 6: Propagate

**Objective:** Propagate blocking status through the call graph to infer blocking behavior of unannotated functions.

If function `f` calls blocking function `g`, then `f` is also blocking (unless the call is wrapped in `asyncio.to_thread` or similar executor).

**Detailed algorithm in [Blocking Propagation](./blocking-propagation.md#blocking-propagation).**

**Output:** Fully annotated `CallGraph` with `PropagatedBlocking` status

### Phase 7: Report

**Objective:** Generate violation reports for blocking calls in async contexts.

Select shortest explanations from the propagation results. Keep distinct terminal sites and include forwarding calls in the chain. Apply selection, inline waivers and baseline matching before grouping. The CLI retains a representative of each group and records the counts of additional paths. Expanded output retains each intervention.

See [Error Reporting & Diagnostics](./error-reporting-diagnostics.md#error-reporting--diagnostics).
