# Analysis and caching

## Discovery and parsing

1. **Discover.** Load [project settings](./appendix-d-configuration-schema.md), select roots and stubs, canonicalize paths and read source snapshots. Prepare the blocking database and wrapper registry.
2. **Parse.** Ruff supplies parsed modules and current syntax warnings. Strato extracts its own declarations or loads compatible ones from the optional syntax cache. Stub bodies never contribute executable paths.

## Semantic resolution

3. **Resolve.** `StratoTyFacade` uses the ty database for the current snapshot to normalize calls, properties, implicit operations, imports, aliases and decorator identities. Execution scope separates definition-time expressions from deferred bodies. Unresolvable targets supply no speculative edge. Syntax errors, missing imports and recoverable adapter errors can produce warnings. A recoverable unwinding panic at a facade boundary can be isolated. Process aborts cannot.

For examples of how argument values and startup dependencies affect individual paths, see [guards on helper arguments](./call-graph-type-resolution.md#guards-on-helper-arguments) and [first and repeated imports](./blocking-propagation.md#first-and-repeated-imports).

## Graph and reporting

4. **Build.** Enroll [installed dependencies](./conditional-blocking.md#installed-libraries) selected by resolved calls and finalize dispatch before releasing the facade. Register definitions by source identity, bind matching stubs and add [call edges](./call-graph-type-resolution.md). Preserve ordinary setup when protecting a wrapper's callback.
5. **Annotate.** This logical phase happens during graph construction. Apply [annotation precedence](./blocking-function-database-annotations.md#override-precedence) and match aliases against the effective database. Materialize external blocking roots on demand.
6. **Propagate.** Compute [blocking reachability](./blocking-propagation.md) on the transmitting graph.
7. **Report.** Trace explanations that touch the selection. Apply waivers and baseline matching before display grouping. Evaluate the policy with the full finding count and [coverage](./appendix-c-output-format-specifications.md#warnings-and-coverage). See how configuration, I/O and unusable input failures map to [exit codes](./supporting-systems.md#exit-codes).

## Caching strategy

Run the same `strato check .` command again after editing a file. On Linux, ordinary read-only checks can reuse a local worker. The first check starts the worker. Each subsequent check reads current sources and configuration before reusing any work. No files are written by default.

### In-memory sessions

The worker keeps the ty database, parsed modules and file-level semantic queries in memory. It accepts only local clients with the same effective user and group. The executable, working directory, command arguments and environment must match. A check sends no source or command to the worker. It receives the ordinary report and exit status.

Strato compares source bytes, including stubs, and updates changed file revisions. Salsa invalidates dependent queries, including those in unchanged callers. Strato checks observed external files, directory listings and failed import probes. Changes to external inputs, project membership or resolver settings trigger a new database. The worker can return its last response from memory when the inputs match, including dependency metadata, library selections and configuration. A baseline, a missing syntax cache entry when explicit caching is enabled, or an input that cannot be validated forces a new check. A new check rebuilds the graph, propagation, coverage, warnings and diagnostics.

On a fresh check Strato can resolve several dependency candidates concurrently. It admits files in the usual order within the file and byte budgets. If a newly discovered dependency changes that order, Strato rechecks affected candidates with the correct set of preceding files.

Each worker exits after 15 seconds idle or 32 checks. Up to three workers per user can retain memory. When a worker is unavailable, Strato checks in the foreground. Other platforms, verbose runs, baseline writes, diffs, impact and coverage reports use a single invocation. Use `--no-cache` to skip both forms of reuse, or [set `cache_enabled = false`](./appendix-d-configuration-schema.md#core-settings) for the project.

### Stored artifacts

The manifest associates each canonical file path and artifact kind with a SHA-256 content hash. Each syntax record contains the hash, declarations, import syntax, raw decorators and syntactic call sites. Call sites contain raw source expressions, so treat a shared cache as source-bearing data.

The [persistent cache](./design-overview.md#caching-strategy) is opt-in. Only Strato-owned syntax artifacts and the manifest go to disk.

### Cache location and format

The default directory is `.strato_cache/strato-v2/`. Each cache file has a format header, a checksum and a JSON payload. A marker identifies the owned directory. Strato publishes complete files using atomic renames.

### Cache invalidation

| Trigger | Action |
|---------|--------|
| Source or stub content changed | Extract new syntax from the current source snapshot. |
| File added or renamed | Use its new canonical path as the cache identity. |
| File deleted | Omit the file from the new manifest and graph. |
| Invalid checksum or mismatched path, hash or kind | Ignore the record and re-extract syntax. |
| Missing source hash | Bypass both reuse and publication for that entry. |
| Python target, manifest schema or Strato version changed | Discard incompatible manifest entries. |

Presentation, thresholds and baseline settings leave syntax records reusable. Semantic analysis always uses the current dependency environment.
