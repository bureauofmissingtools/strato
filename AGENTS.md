<!-- BEGIN bureauofmissingtools/.github/ORG-AGENTS.md -->
<!--
GitHub Actions syncs these instructions from bureauofmissingtools/.github/ORG-AGENTS.md
into participating repositories. For setup and manual updates, see
https://github.com/bureauofmissingtools/.github/blob/main/README.md
-->

# Bureau of Missing Tools engineering standards

## Work tracking

- For projects tracked in Linear, search for matching issues and projects before creating records. Track exploration separately from delivery commitments.
- Automatically update issue and project statuses, blockers and milestones as work progresses. On completion, record the outcome, date and links to relevant commits, pull requests or experiments. If Linear is unavailable, report what remains to sync.

## Engineering and interfaces

- Preserve strict type checks. Fix compiler and linter errors. Avoid suppressions and justify any necessary exception at the narrowest scope.
- Test behavior changes, including error paths and edge cases. Never weaken tests, coverage requirements or lint rules just to pass CI.
- Prefer event-driven updates for real-time progress and state changes. Restore current state on reconnect.
- Keep interfaces keyboard accessible, make focus visible and expose meaningful names, roles, values, states and actions to assistive technology. Check web layouts at phone and desktop widths.

## Performance and design

- Make the fastest correct implementation the default. Measure representative workloads before and after changes, including startup, repeated use and resource consumption. Verify correctness and coverage with the regression suite.
- Challenge existing architecture when it limits performance. Seriously evaluate a ground-up rewrite alongside incremental changes. Replace slower designs when measurements justify it. Keep compatibility layers only for a demonstrated need, and document breaking changes and migration steps.

## Infrastructure and releases

- Manage web infrastructure through OpenTofu. Run production plans, infrastructure changes and deployments only through the designated GitHub Actions workflows. Never run a production plan or apply locally, deploy directly with Wrangler or edit production through a dashboard.
- Keep credentials, infrastructure state and saved plans out of Git and logs.
- Before reporting deployment success, verify the deployed revision and live service. Where the workflow checks the plan and runs a follow-up plan, confirm the guard passed and no unexpected changes remain.
<!-- END bureauofmissingtools/.github/ORG-AGENTS.md -->

# Strato Agent Notes

## Product direction
- Start with [VISION.md](VISION.md) for all Strato work. Protect both core strengths, **speed** and **static, transitive blocking analysis** across asyncio call chains.
- Long term, help small teams make software faster, slash compute costs and keep those gains with continuous monitoring before and after release and automated patching.

## Linear roadmap
- Track planned, active and completed work under the [Strato initiative](https://linear.app/missing-tools/initiative/strato-31dbe28410f4) in the `missing-tools` Linear workspace (team `BUE`). Create missing projects and issues there.

## Accuracy experiments
- For each proposed real-world project, pin update or synthetic accuracy case, audit the full report against source once. Check reachability, false positives, missed work and actionability. Track the experiment and fixes together in Linear. Keep only reproducible checks in [tests/accuracy](tests/accuracy/README.md). Never import or execute the pinned projects.

## Acceptance Fixtures
- Production-style fixture cases live in `tests/fixtures/a01_*` through `a62_*` (A27 and A28 are covered by A38 and A39). Fixtures can include multiple modules, stubs, configuration and `expected.json`.
- Some fixtures include local `pyproject.toml` with `[tool.strato.executor-wrappers]`; keep fixture config paths relative to the fixture root.

## Design Constraints
- Precision policy: unresolved/unknown calls should be skipped rather than flagged; avoid false positives.
- Blocking propagation is specified as SCC/Tarjan-based, not iterative fixpoint.
- Output-affecting data and diagnostics must be deterministic; prefer sorted collections/order (`BTreeMap`-style behavior) where output order can change.
- Persist only Strato-owned discovery and syntax artifacts. A live session can reuse the ty database and tracked queries after revalidating inputs. Never persist Ruff modules, ty state, semantic facts, graph, propagation results or diagnostics.
- Individual syntax errors, unresolvable imports, facade failures, and recoverable facade-boundary panics are warnings; config errors, I/O errors, and no analyzable source files are fatal.
- Track performance per workload and phase across the [full suite](benchmark/README.md). Compare release binaries on one machine with `--suite all --fetch --compare-binary PATH`. Run with `--defaults` and again without it for the explicit syntax cache. Both include cache-disabled controls.
- Flag a regression only when the median increases by both **more than 15% and more than 10 ms** in the same phase on confirmation. Check fresh, unchanged, edited and both uncached phases separately. Investigate changed reports before interpreting timing. Keep inputs pinned and never install or execute benchmark projects.
- v1 scope is asyncio-first; trio/anyio support is explicitly out of scope in the design docs.

## Docs
- Design docs live under `docs/book/src`; that subtree has its own `docs/book/AGENTS.md` with chapter conventions.
- For design context, start with `docs/book/src/intro.md`, `architecture-overview.md`, `analysis-pipeline.md`, and `design-overview.md`; acceptance-case details live in `appendix-b-acceptance-test-cases.md`.
- Never edit generated `docs/book/book/` by hand.
- Keep mdBook’s built-in markup and controls. Edit Strato styles, shortcuts and Mermaid assets in `docs/book/theme/`.
- `docs/book/book.toml` has `create-missing = false`; adding a chapter requires both the `.md` file and a `SUMMARY.md` entry.
- Local `mdbook build docs/book` requires both `mdbook` and `mdbook-mermaid`. Verified failure mode when missing: `mdbook-mermaid` preprocessor not found.
- Serve docs locally with `mdbook serve docs/book` with the same `mdbook-mermaid` requirement.
- Install the pinned book tools with `scripts/install-docs.sh`. Build the manual for `https://missingtools.dev/strato/docs/` and test it under that prefix.

## Infrastructure

- Keep site infrastructure definitions in `infra/`.
- The domain repository `bureauofmissingtools/missingtools.dev` owns the production infrastructure, state and routing. Keep Cloudflare, state and Infisical credentials out of this public repository.
- Release the site only from `main` through the production workflow. Require the plan guard, a clean follow-up plan and passing live checks.
- `Publish manual` publishes only tested files on `docs-static`. Never edit that branch by hand. The isolated `docs-publisher` job pins the published revision in the domain repository, triggering its production workflow. Never expose its write key to builds, PRs or application code. Revert the source change on main to roll back.
- The domain repository pairs the first nested manual with the marketing site. Until `infra/revisions/strato-marketing` exists on its main branch, the publisher leaves the domain pin untouched. Use the tested `docs-static` revision in that first paired rollout. Later manual builds update `infra/revisions/strato` automatically.
