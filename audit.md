# Read-only Strato audit

Audit the current repository for blocking calls that can stall Python’s asyncio event loop. Report the changes most likely to improve responsiveness with the least effort and risk.

## Inspect without changing the repository

Read the repository instructions and identify the Python project roots. Do not edit files, install project dependencies, run application code, or write reports or baselines in the repository. Return the report in chat.

From the repository root, run the following command. If the repository contains independent Python projects with separate configurations, run it from each project root instead.

```bash
uvx strato check . --all-paths --output json
```

If uvx is unavailable, use an installed `strato` with the same arguments. If neither is available, report the blocker and link to the [quickstart](https://missingtools.dev/strato/#quickstart).

Read the JSON even on exit 1. It can indicate findings or a coverage policy failure. For [exits 2 or 3](https://missingtools.dev/strato/supporting-systems.html#exit-codes), explain what prevented analysis. Keep failed scans separate from clean ones.

## Check the evidence

If the report includes `summary`, use its origin counts and ranked candidates as a starting point. Verify them against the individual paths. Treat framework, lifecycle and loop labels as hints. If confidence is present, check its reason. Even a high-confidence path can be unreachable with the actual arguments. Keep the audit static even if runtime recording is available.

Group paths that share a fix. Trace representative chains from the async entry point to the blocking operation. Check whether the actual arguments, branch conditions, and execution context allow the call to run on the event loop. A test can reach a library function without showing that it runs on a production request. Distinguish repeated work from startup, tests, and examples. Path counts cannot establish frequency or latency.

## Report in chat

Start with a compact Markdown table of raw Strato findings, before any recommendations. Use these columns.

| Blocking operation and example location | Reported paths | Distinct sites | Where paths start |
|---|---:|---:|---|

Group related blocking operations together. Count each diagnostic once, including conditional and unlikely paths. Count distinct sites by project and `terminal_location` file, line, and column. Use the first frame of `chain` to distinguish tests, examples, and library or application code. Combine small groups into an “Other” row if needed. Include a total row and reconcile paths with `coverage.findings`. For a clean scan, show zero counts. Mark failed scans as unavailable.

Below the table, summarize scope, warnings, skipped files, and unresolved calls in one line. Flag misleading counts or unreachable branches.

Recommend up to three changes tied to reported blocking sites, starting with the strongest evidence of a recurring stall and a low-risk fix. If none qualify, say so. Label any additional caller you traced manually. Put closely related issues found only through source review in a separate, optional note. Omit unrelated performance tips.

For each recommendation, give the following details.

- Cite the repository-relative `file:line`, Strato code, and a short call chain.
- Explain which tasks may stall and why this fix ranks highly.
- Suggest the smallest safe change and name any important tradeoff. Prefer an async API where available. Check thread safety before recommending `asyncio.to_thread` for blocking I/O.
- Suggest a way to verify the improvement, such as comparing event-loop lag under the same workload. Leave the change and measurement to the user.

If the scan is clean, explain [what a clean run covers](https://missingtools.dev/strato/known-limitations-scope-boundaries.html).
