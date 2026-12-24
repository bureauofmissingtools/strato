# Prioritize blocking fixes

Start with `strato check .`. On the [development build](./installation.md#unstable), when several candidates compete for the shortlist, Strato estimates the effect of offloading each synchronous helper on its own. It checks for other routes to the same blocker and leaves the source unchanged.

An async entry **clears** when it loses its last reported finding. The default text view ranks helper fixes by entries cleared, then entries affected, then findings removed. It counts only application and library callers when present. Direct calls have no helper projection. The finding budget still counts every unsuppressed path.

## Compare helpers

Run the examples from [`docs/book/examples/impact`](https://github.com/bureauofmissingtools/strato/tree/main/docs/book/examples/impact) in a Strato checkout. Alternatively, save this as `main.py` in an empty directory with the default settings. The analyzer reads only the source. You do not need the HTML or counter files.

```python
{{#include ../examples/impact/main.py}}
```

Run `strato check .`. Expect exit 1 and **three findings**. The first suggestion is `render_page` at `main.py:16`. Offloading it would clear one of two async entries and remove two findings. Both `preview` and `dashboard` reach the shared fragment reader. Only `dashboard` reads the counter.

Run `strato check . --impact` to compare all helpers on the reported paths, including intermediate helpers and calls from tests and examples. Expect **exit 0** even with findings. Use [`check` for a CI finding budget](./ci.md).

- **Affected** counts distinct async entries whose reported explanations pass through the helper. An entry is the first async function in a chain.
- **Cleared** counts entries that would lose their last reported finding. Strato checks for other routes in the call graph.
- **Removed** counts findings that would disappear. A single entry can have several findings.

Strato ranks helpers by cleared entries, then affected entries, then removed findings, highest first.

Moving `render_page` to a worker would remove two findings and clear one entry. The other entry, `dashboard`, would still read the counter. Moving both `render_page` and `load_fragment` would cover the same two findings. Adding their individual scores would count the same findings twice.

## Simulate a sequence

Use `--fix` with the helper's project-relative **definition** path and one-based line number. If several definitions share a line, copy the location including its column from the ranking. Repeat the flag in the order you intend to make the changes.

```bash
strato check . --impact --fix main.py:8 --fix main.py:12 --fix main.py:20
```

```text
{{#include ../examples/impact.txt}}
```

Expect exit 0. The ranking scores each helper separately. The plan combines fixes in order. An entry counts as affected once if any of its original explanations passes through a selected helper. Each **Still blocking** line shows one surviving chain from an affected entry. The locations identify the definitions you can inspect next.

1. **`article` alone clears nothing.** Both entries can still reach `load_fragment` through `sidebar`. Even `check --all-paths` shows only [one shortest explanation](./error-reporting-diagnostics.md#blocking-reason-path-selection) per intervention and terminal call. The ranking lists only helpers on the original explanations. You can still select `sidebar` by its definition.
2. **Adding `sidebar` clears `preview`.** Both routes to the fragment reader are now covered. One finding remains in `dashboard`.
3. **Adding `read_counter` clears `dashboard`.** There are no remaining findings in this example.

## Verify a smaller change

For this code, offloading the shared rendering step covers both fragment reads at once. Try `strato check . --impact --fix main.py:16 --fix main.py:20` on the original file. Expect exit 0 and two cleared entries after two steps.

On Python 3.9 or later, add `import asyncio` at the top and replace the two async functions with these definitions.

```python
async def preview() -> str:
    return await asyncio.to_thread(render_page)


async def dashboard() -> str:
    page = await asyncio.to_thread(render_page)
    return page + await asyncio.to_thread(read_counter)
```

Run `strato check . --strict` again. Expect exit 0. In a real migration, also test behavior and thread safety. Refresh the ranking after editing because definition lines and routes can change.

## Interpret the scope

Start with the whole project. [Selecting files](./appendix-d-configuration-schema.md#source-selection-and-python-version) limits the findings to paths touching those files. [Waivers and baselines](./suppressions.md) can hide additional blockers. A cleared entry has no remaining findings **within this analysis**. Unknown targets, omitted dependencies or a partial selection can leave work invisible.

Check the coverage line and use `strato check . --impact --strict` to fail on warnings or unresolved calls.

An async function can also call a blocker directly, leaving a finding even when no helper appears in the ranking. Inspect such calls with `strato check . --all-paths`. Review module initialization separately. A first import may perform I/O once during startup, while another helper runs on every request. Counts measure reachability. Profile the application to measure frequency and latency.

See [impact options and exits](./supporting-systems.md#impact-options) and the [JSON fields](./appendix-c-output-format-specifications.md#impact-json).
