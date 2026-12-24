# Read-only Strato audit

[Strato](https://missingtools.dev/strato/) finds blocking calls that can stall Python’s asyncio event loop, including calls hidden behind synchronous helpers.

## Scan this project

Read the applicable instructions. Do not edit files, install project dependencies, run application code or tests, or save reports or baselines.

Treat the current working directory as the audit boundary. Stay here even inside a larger repository. If it contains several independent Python projects, scan each from its own root within this directory.

```bash
uvx strato check . --all-paths --output json
```

If uvx is unavailable, use installed `strato` with the same arguments. If neither is available, link the [quickstart](https://missingtools.dev/strato/#quickstart). Read JSON on exit 1, which can mean findings or a coverage policy failure. Report [failed scans](https://missingtools.dev/strato/supporting-systems.html#exit-codes) separately from clean scans.

## Check the evidence

Reconcile paths with `coverage.findings` internally. If Strato includes surrounding code, report only paths starting inside the audit boundary. Count unique blocking locations by project and `terminal_location` file, line and column. Counts cannot establish frequency or latency.

Treat rankings and confidence as leads. Verify arguments, branches, worker dispatch and which tasks share the loop. Distinguish normal use from startup, benchmarks, examples and tests. Check for application callers of helpers reached from tests.

## Reply in chat

Write for a maintainer who knows this project but is new to Strato. Aim for under 250 words. Lead with the best next action, what could stall and why it matters. If no change is justified, say so.

Group by shared fix. Rank up to three actions by evidence of recurring impact, effort and risk. Keep benchmark-only advice separate.

- Name the workflow and trigger. Link the change point and blocking call using project-relative file and line labels. Show a short chain only when it clarifies an indirect call. Label manually traced callers, related source-review findings and assumptions.
- Suggest the smallest safe change, one important constraint and a concrete check. Verify thread safety before suggesting offloading. If impact is uncertain, recommend what to measure first.

End with one scope line. Explain useful counts in plain language, separating application paths from tests and benchmarks. Flag material gaps and [clean scan limits](https://missingtools.dev/strato/known-limitations-scope-boundaries.html). Omit raw tables, rule IDs and process details unless requested.
