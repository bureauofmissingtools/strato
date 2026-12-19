# Analysis and caching

## Discovery and parsing

1. **Discover.** Load [project settings](./appendix-d-configuration-schema.md), select roots and stubs, canonicalize paths and read source snapshots. Prepare the blocking database and wrapper registry.
2. **Parse.** Ruff supplies parsed modules and current syntax warnings. Strato extracts its own declarations or loads compatible ones from the optional syntax cache. Stub bodies never contribute executable paths.

## Semantic resolution

3. **Resolve.** `StratoTyFacade` uses the run-local ty database to normalize calls, properties, implicit operations, imports, aliases and decorator identities. Execution scope separates definition-time expressions from deferred bodies. Unresolvable targets supply no speculative edge. Syntax errors, missing imports and recoverable adapter errors can produce warnings. A recoverable unwinding panic at a facade boundary can be isolated. Process aborts cannot.

For examples of how argument values and startup dependencies affect individual paths, see [guards on helper arguments](./call-graph-type-resolution.md#guards-on-helper-arguments) and [first and repeated imports](./blocking-propagation.md#first-and-repeated-imports).

## Graph and reporting

4. **Build.** Enroll [installed dependencies](./conditional-blocking.md#installed-libraries) selected by resolved calls and finalize dispatch before releasing the facade. Register definitions by source identity, bind matching stubs and add [call edges](./call-graph-type-resolution.md). Preserve ordinary setup when protecting a wrapper's callback.
5. **Annotate.** This logical phase happens during graph construction. Apply [annotation precedence](./blocking-function-database-annotations.md#override-precedence) and match aliases against the effective database. Materialize external blocking roots on demand.
6. **Propagate.** Compute [blocking reachability](./blocking-propagation.md) on the transmitting graph.
7. **Report.** Trace explanations that touch the selection. Apply waivers and baseline matching before display grouping. Evaluate the policy with the full finding count and [coverage](./appendix-c-output-format-specifications.md#warnings-and-coverage). See how configuration, I/O and unusable input failures map to [exit codes](./supporting-systems.md#exit-codes).

## Caching strategy

The cache is disabled by default. The [cache boundary](./design-overview.md#caching-strategy) covers Strato-owned file metadata and syntax. A cache hit saves syntax extraction. Resolving calls and imports still depends on the current project.

### Stored artifacts

The manifest associates each canonical file path and artifact kind with a SHA-256 content hash. Each syntax record contains the hash, declarations, import syntax, raw decorators and syntactic call sites. Call sites contain raw source expressions, so treat a shared cache as source-bearing data.

### Run-local data

Ruff parsed modules, the ty database, semantic facts, call edges, propagation results, analysis warnings and diagnostics remain local to one run.

### Cache location and format

The default directory is `.strato_cache/strato-v2/`. Each cache file has a format header, a checksum and a JSON payload. A marker identifies the owned directory. Strato publishes complete files using atomic renames. Clearing the cache preserves unrelated files and older namespaces.

### Cache invalidation

| Trigger | Action |
|---------|--------|
| Source or stub content changed | Extract new syntax from the current source snapshot. |
| File added or renamed | Use its new canonical path as the cache identity. |
| File deleted | Omit the file from the new manifest and graph. |
| Invalid checksum or mismatched path, hash or kind | Ignore the record and re-extract syntax. |
| Missing source hash | Bypass both reuse and publication for that entry. |
| Python target, manifest schema or Strato version changed | Discard incompatible manifest entries. |
| `--clear-cache` supplied | Remove owned artifacts before checking files. |

Presentation, thresholds and baseline settings leave syntax records reusable. Semantic analysis always uses the current dependency environment.
