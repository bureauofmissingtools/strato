# Read diagnostics

Start at the highlighted expression, then follow `chain` from the async entry to the operation that can block. The first useful fix may be several frames away from the highlighted line.

## Review in the terminal

On `main`, run `strato check .` directly in your terminal. Try the [profile example](./problem-statement-motivation.md) before and after moving the read off the event loop. The first check shows the path from `handler` to `Path.read_text` and exits 1. After the fix, expect zero findings and exit 0. Use **q** to leave the review and keep a text summary in the terminal. Your choices in the review never change the check status.

| Key | Action |
| --- | --- |
| ↑ / ↓ | Select a ranked group. On narrow screens, one group fills the screen. |
| ← / → or Tab | Cycle through paths in the selected group. Compare the async boundary with the blocking site. |
| Enter | Review the suggested fix, its projected effect when available and what to measure. |
| c | Check warnings, unresolved calls and policy failures, even on a passing run. |
| Page Up / Page Down | Scroll long explanations. Space also pages down. |
| a | Choose a coding agent. |
| Esc | Go back or cancel a pending request. From findings, exit the review. |

For example, the [shared renderer](./impact.md#compare-helpers) has two callers. Select `render_page` and switch between `dashboard` and `preview`. Offloading the renderer would clear only one entry. The counter read still blocks `dashboard`. A projection counts paths. To tell whether other tasks finish sooner, [measure a trusted workload](./runtime.md).

### Ask a coding agent

Press **a** to list supported agents, with locally detected adapters first. Select an agent and press **Enter**. You can preview a request without installing anything. Strato checks executable names on your search path. It skips relative locations, the current directory, the analyzed project and their subdirectories. Opening the list never installs or contacts an agent.

To send a request, install [acpx](https://github.com/openclaw/acpx) with `npm install -g acpx` and set up the selected agent with its Agent Client Protocol (ACP) support. For example, OpenCode provides `opencode acp` directly. Codex needs the separate `codex-acp` adapter. Install the commands shown in the picker outside the project, sign in and reopen the list. Detection only confirms that the executables are present.

Review both executable paths and the exact message. The selected group and path come first among the findings. The message samples up to three groups, three paths per group and eight lines of coverage. It marks omissions and truncates long reports. Check file names, function names and warnings for sensitive information.

**Shift+Y** sends the preview to the selected agent and displays its reply. **Esc** backs out before sending. After sending, cancellation can stop the local process but cannot recall the data. A failed request leaves the original report available.

Strato runs acpx in a temporary directory, passes the prompt over standard input and asks for advice without edits. It disables acpx file access, terminal commands and MCP servers and denies permission requests. The agent can still use its own tools, account and provider. It may contact a remote service, retain the request or incur charges. Only use an agent you trust.

## Choose what to review

Strato 0.2.0 and later start a text report with a table. **Paths** count unsuppressed findings. **Sites** count distinct terminal file, line and column positions. A shared helper can appear in both the test and application rows and count once in the total. A thousand test callers can still lead to one fix.

The shortlist shows up to three candidates with one example each. Strato groups work behind the first synchronous helper shared by all callers of a leaf function. When callers take different routes, it uses the leaf itself. Direct calls in async functions stay separate by category. When application or library paths exist, only candidates reachable from those entries make the shortlist. Otherwise Strato shows examples and tests. Use `--details` for all groups and `--all-paths` for all reported paths. Both preserve the same exit status.

When there are multiple candidates, the default text view [projects the impact of offloading each helper](./impact.md). It prefers helpers that clear more async entries, then affect more entries, then remove more findings. If application callers exist, test and example callers do not contribute to the projections. Helpers that clear at least one entry move to the front. Direct calls have no helper to simulate and keep their priority among the remaining candidates. Use `--impact` to inspect the separate planning report.

For ties and the ordinary JSON summary, registered routes, message handlers, workers and background tasks rank first. Other application entries follow, then connection setup. Cached work, initialization and shutdown rank lower even when called by a busy route. Framework labels come from recognized imports and registrations. Method names can suggest lifecycle roles.

Within a priority group, Strato prefers stronger path evidence, then explicit waits, database, network and process calls over file operations. Repetition, shorter chains, application path counts and site counts break ties. Rank and path counts cannot establish traffic or elapsed time.

### Check path confidence

- **High** means the chain resolves and the modeled conditions hold. Verify the real caller and arguments. Strato can miss a condition.
- **Conditional** means a branch, iteration, cache hit or earlier import could prevent the operation. Check which inputs reach it and how often.

Both levels count toward the finding budget. For example, a route can call a cached helper on every request and open a file only once. Measure cold and warm requests separately before moving work to a thread.

For a trusted workload, [measure the event loop](./runtime.md) to see which supported operations ran. Use [`check --explain-coverage`](./supporting-systems.md#inspect-coverage) to investigate missing inputs.

## Error codes

**STRATO001 · Direct call.** An async function calls a blocking root directly. This includes a call to a function marked `@blocking`. An outer coroutine awaiting the async function does not turn the inner call into STRATO002.

**STRATO002 · Transitive call.** A synchronous helper connects the async boundary to the blocking operation. [Move the helper to a worker](./problem-statement-motivation.md#pass-the-function-to-the-worker) or make the entire path asynchronous.

**STRATO003 · Property.** A getter, setter or deleter reaches a blocker. Move I/O to an explicit method or obtain the value before reading the property.

**STRATO004 · Implicit method.** A protocol operation such as `str(obj)`, iteration or a synchronous context manager reaches a blocker. Keep conversions cheap and make expensive initialization or loading explicit.

All four default to error severity. The first property or implicit protocol operation on a selected path determines its special code, even inside an intermediate helper.

## Where Strato points

For ordinary calls, Strato highlights the deepest call in project code. Callers that reach the same blocking operation can share a finding. The chain also shows the async boundary where you can offload work. STRATO003 and STRATO004 highlight the property access or implicit operation.

A16 shows why the primary, intervention and terminal locations can all differ. From the repository root, run `strato check tests/fixtures/a16_intermediate_property`.

```text
{{#include ../examples/property.txt}}
```

Here the property read lives in a sync helper. To waive just the caller, [use the boundary on line 16](./suppressions.md#choose-the-line). A waiver on the highlighted line 12 has no effect.

## Blocking reason path selection

Strato keeps a shortest explanation for each async intervention and terminal call, breaking ties in stable graph order. Calling the same helper twice on different lines creates two interventions. Different blockers in one getter remain distinct. Inline callback chains retain the forwarder and its invocation site.

The CLI groups results sharing code, primary location, terminal site, root cause, execution context and confidence. The summary counts findings before grouping. `--all-paths` expands those findings, without enumerating longer detours through cycles. [See a two-caller example](./suppressions.md#how-many-findings-count). Use [`strato check --impact`](./impact.md) to check whether another route would still reach a blocker after a fix.

Diagnostics sort by primary file, line, column and code, then chain, message and related locations. Warnings sort by file and message. Use [structured output](./appendix-c-output-format-specifications.md) for automation.
