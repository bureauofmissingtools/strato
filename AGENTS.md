# Strato Agent Notes

## Linear roadmap
- Automatically keep the [Strato initiative](https://linear.app/penukonda/initiative/strato-49c612127b53) in the Penukonda Linear workspace (team `PEN`) current as work is planned, started, or completed.
- Search for matching projects and issues first. Update existing records or create missing ones under the initiative. Track explorations separately from delivery commitments.
- Keep issue and project statuses, blockers, and milestones aligned with progress. When work is complete, record the outcome, completion date, and relevant commit, PR, or experiment links. If Linear is unavailable, report what remains to sync.

## Acceptance Fixtures
- Production-style fixture cases live in `tests/fixtures/a01_*` through `a55_*` (A27 and A28 are covered by A38 and A39). Fixtures can include multiple modules, stubs, configuration and `expected.json`.
- Some fixtures include local `pyproject.toml` with `[tool.strato.executor-wrappers]`; keep fixture config paths relative to the fixture root.

## Design Constraints
- Core value is transitive call-graph analysis, not direct pattern matching alone.
- Precision policy: unresolved/unknown calls should be skipped rather than flagged; avoid false positives.
- Blocking propagation is specified as SCC/Tarjan-based, not iterative fixpoint.
- Output-affecting data and diagnostics must be deterministic; prefer sorted collections/order (`BTreeMap`-style behavior) where output order can change.
- Strato's cross-run cache boundary is Strato-owned discovery/syntax artifacts only; Ruff parsed modules, ty's Salsa database, semantic facts, call graph, propagation results, and diagnostics are not serialized.
- Individual syntax errors, unresolvable imports, facade failures, and recoverable facade-boundary panics are warnings; config errors, I/O errors, and no analyzable source files are fatal.
- Performance targets in the docs are <5s fresh analysis and <500ms cached on 500 files; treat them as validation targets until implementation exists.
- v1 scope is asyncio-first; trio/anyio support is explicitly out of scope in the design docs.

## Docs
- Design docs live under `docs/book/src`; that subtree has its own `docs/book/AGENTS.md` with chapter conventions.
- For design context, start with `docs/book/src/intro.md`, `architecture-overview.md`, `analysis-pipeline.md`, and `design-overview.md`; acceptance-case details live in `appendix-b-acceptance-test-cases.md`.
- Never edit generated `docs/book/book/` by hand.
- Keep mdBook’s built-in markup and controls. Edit Strato styles, shortcuts and Mermaid assets in `docs/book/theme/`.
- `docs/book/book.toml` has `create-missing = false`; adding a chapter requires both the `.md` file and a `SUMMARY.md` entry.
- Local `mdbook build docs/book` requires both `mdbook` and `mdbook-mermaid`. Verified failure mode when missing: `mdbook-mermaid` preprocessor not found.
- Serve docs locally with `mdbook serve docs/book` with the same `mdbook-mermaid` requirement.
- Install the pinned book tools with `scripts/install-docs.sh`. Build the manual for `https://missingtools.dev/strato/` and test it under that prefix.

## Infrastructure

- Manage all site infrastructure through OpenTofu in `infra/`. Never deploy with Wrangler or change production through the dashboard. No manual deployments of any kind.
- The domain repository `bureauofmissingtools/missingtools.dev` owns the production infrastructure, state and routing. Keep deployment credentials out of this public repository.
- Release only through production GitHub Actions workflows on main. Never run a production plan or apply locally. Verify the workflow’s plan guard, clean follow-up plan and live checks before reporting deployment success.
- `Publish manual` publishes only tested files on `docs-static`. Never edit that branch by hand. The domain workflow picks up new builds automatically. Revert the source change on main to roll back.
