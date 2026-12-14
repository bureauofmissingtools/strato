# Appendix E: Repository Structure & Implementation Plan

### Repository Layout

| Path | Contents |
|---|---|
| `crates/strato_ty_adapter/src` | Project snapshot, ty queries, definition identities, callback and execution analysis |
| `crates/strato_core/src` | Discovery, syntax and semantic normalization, graph construction, blocking policy, Tarjan propagation and typed reports |
| `crates/strato_cache/src` | Syntax cache records, manifests and storage |
| `crates/strato_cli` | CLI, renderers, acceptance harness and maturin configuration |
| `vendor/ruff` | Pinned Ruff submodule. See `vendor/ruff-strato-patches.md` for the ledger. |
| `python/strato` | Typed identity decorators packaged by the root setuptools project |
| `tests/fixtures` | Executable scenarios documented in [Appendix B](./appendix-b-acceptance-test-cases.md#appendix-b-acceptance-test-cases) |
| `scripts` | Documentation tooling, synthetic benchmarks and reviewed source checks |
| `docs/book/src` | mdBook sources |

### Cargo Workspace

**Workspace Members:**

| Crate | Purpose | Dependencies |
|-------|---------|--------------|
| `strato_ty_adapter` | Stable facade over vendored Ruff/ty project, parser, resolver, and semantic APIs | `ruff_db`, `ruff_python_ast`, `ty_project`, `ty_module_resolver`, `ty_python_core`, `ty_python_semantic` via `vendor/ruff` paths |
| `strato_core` | Core analysis library (7-phase pipeline) | `strato_ty_adapter`, `strato_cache`, `serde`, `globset`, `thiserror` |
| `strato_cache` | Incremental caching subsystem | `serde`, `serde_json`, `sha2` |
| `strato_cli` | CLI binary and output formatters | `strato_core`, `clap`, `serde_json` |

**Vendored Ruff/ty Dependencies:**

| Dependency | Version/Source | Purpose |
|------------|----------------|---------|
| `vendor/ruff` | Git submodule pinned to an audited Ruff commit | Source for Ruff parser, AST, database, and ty crates |
| `ruff_db` | Path dependency from `vendor/ruff/crates/ruff_db` | Source text, file IDs, parsed modules, Salsa database traits |
| `ruff_python_parser` | Path dependency from `vendor/ruff/crates/ruff_python_parser` | Python parser used by `ruff_db::parsed_module` |
| `ruff_python_ast` | Path dependency from `vendor/ruff/crates/ruff_python_ast` | Python AST types and visitors |
| `ty_project` | Path dependency from `vendor/ruff/crates/ty_project` | Project discovery/indexing and `ProjectDatabase` |
| `ty_module_resolver` | Path dependency from `vendor/ruff/crates/ty_module_resolver` | Module/search-path resolution |
| `ty_python_core` | Path dependency from `vendor/ruff/crates/ty_python_core` | Core semantic IDs, definitions, scopes, and program state |
| `ty_python_semantic` | Path dependency from `vendor/ruff/crates/ty_python_semantic`, patched if needed | Type/name/attribute/call semantic facts |

The crate list above identifies key consumed crates, not a partial checkout. Strato vendors the entire Ruff monorepo because these crates depend on additional internal Ruff/ty crates such as `ty_vendored`, `ty_static`, `ty_combine`, `ty_site_packages`, and other workspace members.

**Other External Dependencies:**

| Dependency | Version/Source | Purpose |
|------------|----------------|---------|
| `serde` | `1` (derive) | Serialization |
| `serde_json` | `1` | Cache payloads and structured output |
| `clap` | `4` (derive) | CLI argument parsing |
| `sha2` | `0.11` | File content hashing |

### Implementation Milestones

| Milestone | Name | Key Deliverable | Effort |
|-----------|------|-----------------|--------|
| M-2 | Vendor Ruff Baseline | Add pinned `vendor/ruff` submodule, path dependencies, patch ledger, and documented upgrade procedure | Medium |
| M-1 | Facade | Adapt public Ruff/ty APIs in `strato_ty_adapter` and validate facade queries on fixtures | Large |
| M0 | Project Scaffolding | Compiling workspace with stub modules and vendored Ruff/ty path dependencies | Small |
| M1 | Parser + Discovery | Index project via `ty_project`, load Ruff parsed modules for `.py` and `.pyi`, extract `FileSyntax`, and load the effective blocking database before graph construction | Medium |
| M2 | Semantic Layer | Facade-backed module/name/type/call/property/dunder facts normalized for Strato | Large |
| M3 | Call Graph | Project-wide call graph construction | Large |
| M4 | Blocking Database | 254 known blocking functions with help text | Medium |
| M5 | Propagation | SCC-based blocking propagation (Tarjan's algorithm) | Medium |
| M6 | Escape Hatches | `run_in_executor`, `to_thread`, `@unblocker` detection | Small |
| M7 | Properties + Dunders | Implicit call detection (`@property`, `__str__`, etc.) | Medium |
| M8 | Diagnostics | Error reporting with intervention strategies | Medium |
| M9 | CLI + Output | Working binary with text/JSON/SARIF output | Medium |
| M10 | Caching | Incremental analysis with content-based invalidation | Medium |
| M11 | Integration Tests | All 53 acceptance fixtures pass | Medium |
| M12 | Performance + Polish | Performance validated, README, maturin build | Medium |

**Critical Path:** M-2 -> M-1 -> M0 -> M1 -> M2 -> M3 -> M4 -> M5 -> M6 -> M7 -> M8 -> M9 -> M10 -> M11 -> M12 (strictly sequential)

### Vendored Ruff Patch Policy

Ruff/ty patches are allowed, but must stay narrow and auditable.

| Rule | Requirement |
|------|-------------|
| Patch location | All modifications live under `vendor/ruff` on a Strato-maintained branch or patch queue |
| Patch purpose | Expose semantic facts needed by `strato_ty_adapter`; never implement Strato blocking policy in Ruff/ty |
| Patch ledger | Every change is recorded in `vendor/ruff-strato-patches.md` with file, rationale, upstreamability, and test coverage |
| Facade boundary | Only `strato_ty_adapter` may depend directly on Ruff/ty internals |
| Upgrade process | Updating Ruff requires reviewing the pin and any patches, running facade conformance tests, all acceptance fixtures, and determinism tests |

The adapter obtains these facts from the current unmodified pin.

| Fact | Needed For |
|------|------------|
| Resolved call targets | Direct calls, aliases, methods, constructors, callable objects |
| Callable references passed as values | Synthetic `in_executor=true` edges and configured wrapper callable arguments |
| Descriptor-aware property getter target for `ExprAttribute` | STRATO003, returning the `property.fget` definition rather than only the descriptor object |
| Protocol method targets | STRATO004 for unary, binary, comparison, conversion, formatting, subscript, iterator, context-manager, and `__call__` operations |
| Event-loop `run_in_executor` target identity | Built-in executor-wrapper detection without Strato-owned assignment heuristics |
| Deterministic qualified display name for `Definition` | Node display, config matching, diagnostics |
| External qualified aliases for resolved non-first-party calls | Blocking DB phantom matching across public names, re-exports, inherited definitions, and implementation modules |
| Parsed module access from the same ty database | Avoid independent double parsing |

Only the Ruff monorepo is vendored under `vendor/ruff`. Strato does not vendor the standalone `ty` package wrapper; all Rust path dependencies point directly at `vendor/ruff/crates/...`.

### Build & Test

```bash
# Build all crates
cargo build

# Build release binary
cargo build --release -p strato_cli

# Run all tests
cargo test

# Run performance tests
python3 scripts/benchmark.py target/release/strato

# Build Python wheel (requires maturin)
(cd crates/strato_cli && maturin build --release --locked)

# Install annotations package
pip install -e .

# Run analysis
cargo run -p strato_cli -- check <path>
cargo run -p strato_cli -- check <path> --output json
cargo run -p strato_cli -- check <path> --output sarif
```
