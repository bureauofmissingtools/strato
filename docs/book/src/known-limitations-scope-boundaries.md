# What a clean run means

Exit 0 means the configured policy passed. Advisory findings, accepted debt and gaps in analysis can all coexist with a passing run. Even `--strict` only checks the gaps Strato can count.

## A resolved built-in with an unknown receiver

Save [A56](./appendix-b-acceptance-test-cases.md#fixture-index) as `main.py` in an empty directory and run `strato check . --strict -v`.

```python
{{#include ../../../tests/fixtures/a56_implicit_unknown/main.py}}
```

**Exit 1, one unresolved call, no blocking findings.** Strato resolves the built-in `str` but cannot tell which implementation of `__str__` will run. `strato check . --explain-coverage` shows the skipped operation at `main.py:9:11`. Without `--strict` or `fail_on_unresolved`, the check exits 0. Neither mode assumes that `obj` is a `RemoteObject`.

Try changing just the signature, then repeat the strict check.

- `async def log_status(obj: RemoteObject):` (A57) produces STRATO004 at `str(obj)` and exits 1. The chain reaches `time.sleep` through `RemoteObject.__str__`.
- `async def log_status(obj: str):` (A58) exits 0 with no unresolved calls.

Use an annotation only when it describes the actual input. The counters cover modeled operations. A library that chooses a concrete implementation from a runtime registry can still hide a [blocking property](./appendix-d-configuration-schema.md#runtime-property-dispatch).

## Investigate a missing finding

Run [`strato check . --explain-coverage`](./supporting-systems.md#inspect-coverage) in the same environment and with the same selection as the check. Verify the project root, target Python version, package roots and installed dependencies. Add `--output json` to compare `coverage.selected_files` with `analyzed_files`. Look at `failed_files`, `skipped`, `stub_files` and `omitted_local_files` before interpreting counts. [Selection rules](./appendix-d-configuration-schema.md#source-selection-and-python-version) explain why a helper may be missing.

For otherwise clean inputs under the default policy, these are separate situations.

| Example | Evidence in the JSON report | Exit with `--strict` |
|---|---|---|
| Import from a missing module (A51) | `unresolved_imports` and an import warning, even with zero unresolved calls | 1 |
| Call an untyped callback (A31) | `unresolved_calls` and `unresolved_sites`, no warning required | 1 |
| Resolve an external API without a blocking rule, such as `time.time()` | No blocking edge or gap required | 0 |
| Implicit method on an unknown receiver, as above | `unresolved_sites` names the skipped `implicit_operation` | 1 |

Use [the fixture index](./appendix-b-acceptance-test-cases.md) to reproduce A31 and A51. Default checks of both fixtures exit 0.

## Check the path before acting

For a factory registered at startup, Strato can connect a lookup on the same registry to the registered function. A dynamic key can admit several possible implementations. Check which one your configuration selects. Plugins imported by name at runtime can remain invisible.

For `async with`, Strato can follow both hooks on a directly constructed project class with a known class hierarchy. A type annotation alone does not establish which hooks run. Abstract bases, custom construction and decorated methods can prevent this inference.

A cached lookup can appear on several paths. Strato prefers the first setup call it can identify and recognizes some properties evaluated in a constructor. It can miss later cache eviction or report work that a previous call already completed. Check the first invocation and any changes to the key.

## Give the analyzer the missing fact

- **Unknown receiver.** Use a truthful type annotation, construct a known implementation or narrow a union with `isinstance`. An abstract file interface may also represent an in-memory stream.
- **Known target, opaque behavior.** Add a [rule](./appendix-d-configuration-schema.md#blocking-rules) or [annotated stub](./blocking-function-database-annotations.md#stub-file-support-pyi). A decorator can classify a resolved target. Decorating a plugin implementation cannot connect an unknown `registry[key]()` call to it. If every use blocks, annotate a wrapper the caller can actually resolve.
- **Runtime subtype.** For a verified registry mapping only, consider [property dispatch](./appendix-d-configuration-schema.md#runtime-property-dispatch). Recheck the assumption after upgrades.
- **External callers.** If a public coroutine accepts arguments that local callers never pass, check it as an [independent entry point](./supporting-systems.md#public-api-entry-points).
- **Runtime-only behavior.** [Record a trusted asyncio workload](./runtime.md) to look for supported calls on the event loop. Imports through hooks, monkey patches, generated classes, opaque decorators, unfamiliar generator consumers and callbacks escaping simple forwarders can hide work.

## Scope

Strato follows first-party code across packages within a project. For dependencies it can follow [installed Python implementations](./conditional-blocking.md#installed-libraries) and use resolved names, stubs and configured rules. Analyze independent projects with their own settings. Built-in executor handling targets asyncio. Trio, AnyIO and Curio scheduling semantics are outside this scope.

A reported path indicates a potentially blocking operation. Runtime guards, cached values and resource state can affect whether it runs. [Report a missed call or false positive](./appendix-e-repository-structure-implementation-plan.md#report-a-problem).
