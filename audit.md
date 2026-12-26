# Read-only Strato audit

[Strato](https://missingtools.dev/strato/) finds blocking calls that can stall Python’s asyncio event loop, including calls hidden behind synchronous helpers.

## Scan this project

Read the applicable instructions. Do not edit files, install project dependencies, run application code or tests, or save reports or baselines.

Treat the current working directory as the audit boundary. Stay here even inside a larger repository. If it contains several independent Python projects, scan each from its own root within this directory.

```bash
uvx strato check . --all-paths --output json
```

If uvx is unavailable, use installed `strato` with the same arguments. If neither is available, link the [quickstart](https://missingtools.dev/strato/docs/#quickstart). Read JSON on exit 1, which can mean findings or a coverage policy failure. Report [failed scans](https://missingtools.dev/strato/docs/supporting-systems.html#exit-codes) separately from clean scans.

## Check the evidence

Reconcile paths with `coverage.findings` internally. If Strato includes surrounding code, report only paths starting inside the audit boundary. Count unique blocking locations by project and `terminal_location` file, line and column. Counts cannot establish frequency or latency.

Treat rankings and confidence as leads. Verify arguments, branches, worker dispatch and which tasks share the loop. Distinguish normal use from startup, benchmarks, examples and tests. Check for application callers of helpers reached from tests.

## Reply in chat

Write for a maintainer who knows this project but is new to Strato. Aim for under 300 words, excluding tables and graphs.

1. **Verdict.** Lead with one or two sentences identifying the best next action and what could stall, or explain why no change is justified.

2. **Strato findings.** Group reported paths by recognizable workflow and blocking operation in a compact table. Show path counts by origin (application, benchmarks, tests and examples as applicable), distinct blocking locations and totals. Classify each path by the first frame of `chain`. Prioritize application findings and large groups. Combine the rest into “Other”.

   Show the most consequential application call chains as a compact text tree. Merge shared prefixes and include project-relative `file:line` references at blocking operations. Omit the tree when it adds no information.

   Briefly explain the counts and flag material coverage gaps. For a clean scan, summarize [what zero findings means](https://missingtools.dev/strato/docs/supporting-systems.html#inspect-coverage) instead of showing an empty table.

3. **Recommendations.** Rank up to three fixes by likely impact, effort and risk. Link the change point. Explain the trigger, consequence, smallest safe change and how to verify it. Check thread safety before suggesting offloading. When impact is uncertain, say what to measure first. Explain why prominent findings can wait. Keep benchmark-only advice separate.

Distinguish static findings from measurements and engineering judgment. Label manually traced callers, source-review findings and assumptions. Omit rule IDs and process details unless useful to the reader.
