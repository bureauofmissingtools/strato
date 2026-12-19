# Read-only Strato audit

Audit the current repository for blocking calls that can stall Python’s asyncio event loop. Report the changes most likely to improve responsiveness with the least effort and risk.

## Inspect without changing the repository

Read the repository instructions and identify the Python project roots. Do not edit files, install project dependencies, run application code, or write reports, caches, or baselines in the repository. Return the report in chat.

From the repository root, run the following command. If the repository contains independent Python projects with separate configurations, run it from each project root instead.

```bash
uvx strato check . --no-cache --all-paths --output json
```

If uvx is unavailable, use an installed `strato` with the same arguments. If neither is available, report the blocker and link to the [quickstart](https://strato.penukonda.me/#quickstart).

Read the JSON even on exit 1. It can indicate findings or a coverage policy failure. For [exits 2 or 3](https://strato.penukonda.me/supporting-systems.html#exit-codes), explain what prevented analysis. Keep failed scans separate from clean ones.

## Prioritize fixes

Trace each finding from its async entry point to the blocking operation in the source. Group paths that share a fix. Prioritize repeated work in request handlers, loops, or shared helpers over one-time startup work and test code. Use evidence from the repository to explain how often a path might run. Call counts and reachability alone cannot establish latency or speedup.

## Report in chat

Lead with up to three changes worth making first, in priority order. For each, give the following details.

- Cite the repository-relative `file:line`, Strato code, and a short call chain.
- Explain which tasks may stall and why this fix ranks highly.
- Suggest the smallest safe change and name any important tradeoff. Prefer an async API where available. Check thread safety before recommending `asyncio.to_thread` for blocking I/O.
- Suggest a way to verify the improvement, such as comparing event-loop lag under the same workload. Leave the change and measurement to the user.

End with the scope, finding count, and any warnings, skipped files, or unresolved calls that limit confidence. If there are no actionable findings, say so and explain [what a clean run covers](https://strato.penukonda.me/known-limitations-scope-boundaries.html).
