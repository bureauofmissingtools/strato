# What a clean run means

Exit 0 means the configured policy passed. Advisory findings, accepted debt and gaps in analysis can all coexist with a passing run. Even `--strict` only checks the gaps Strato can count.

## A missed call with perfect counters

Save this as `main.py` in an empty directory and run `strato check . --strict -v`.

```python
import time

class RemoteObject:
    def __str__(self):
        time.sleep(1)
        return "remote"

async def log_status(obj):
    print(str(obj))
```

**Exit 0, no warnings, zero unresolved calls.** Strato can resolve `str`. It has no evidence that `obj` is a `RemoteObject`, so it skips the implicit call to that class's `__str__`. If the real caller passes a `RemoteObject`, this will block.

Change only the signature to `async def log_status(obj: RemoteObject):` and run the same command. Now STRATO004 points at `str(obj)` on line 9 and the command exits 1. Only add a type hint that reflects the real input.

## Investigate a missing finding

Run [`strato check . --explain-coverage`](./supporting-systems.md#inspect-coverage) in the same environment and with the same selection as the check. Verify the project root, target Python version, package roots and installed dependencies. Add `--output json` to compare `coverage.selected_files` with `analyzed_files`. Look at `failed_files`, `skipped`, `stub_files` and `omitted_local_files` before interpreting counts. [Selection rules](./appendix-d-configuration-schema.md#source-selection-and-python-version) explain why a helper may be missing.

For otherwise clean inputs under the default policy, these are separate situations.

| Example | Evidence in the JSON report | Exit with `--strict` |
|---|---|---|
| Import from a missing module (A51) | `unresolved_imports` and an import warning, even with zero unresolved calls | 1 |
| Call an untyped callback (A31) | `unresolved_calls` and `unresolved_sites`, no warning required | 1 |
| Resolve an external API without a blocking rule, such as `time.time()` | No blocking edge or gap required | 0 |
| Implicit method on an unknown receiver, as above | The implicit edge may be missing from all counters | 0 |

Use [the fixture index](./appendix-b-acceptance-test-cases.md) to reproduce A31 and A51. Default checks of both fixtures exit 0.

## Give the analyzer the missing fact

- **Unknown receiver.** Use a truthful type annotation, construct a known implementation or narrow a union with `isinstance`. An abstract file interface may also represent an in-memory stream.
- **Known target, opaque behavior.** Add a [rule](./appendix-d-configuration-schema.md#blocking-rules) or [annotated stub](./blocking-function-database-annotations.md#stub-file-support-pyi). A decorator can classify a resolved target. Decorating a plugin implementation cannot connect an unknown `registry[key]()` call to it. If every use blocks, annotate a wrapper the caller can actually resolve.
- **Runtime subtype.** For a verified registry mapping only, consider [property dispatch](./appendix-d-configuration-schema.md#runtime-property-dispatch). Recheck the assumption after upgrades.
- **External callers.** If a public coroutine accepts arguments that local callers never pass, check it as an [independent entry point](./supporting-systems.md#public-api-entry-points).
- **Runtime-only behavior.** [Record a trusted asyncio workload](./runtime.md) to look for supported calls on the event loop. Imports through hooks, monkey patches, generated classes, opaque decorators, unfamiliar generator consumers and callbacks escaping simple forwarders can hide work.

## Scope

Strato follows first-party code across packages within a project. For dependencies it can follow [installed Python implementations](./conditional-blocking.md#installed-libraries) and use resolved names, stubs and configured rules. Analyze independent projects with their own settings. Built-in executor handling targets asyncio. Trio, AnyIO and Curio scheduling semantics are outside this scope.

A reported path indicates a potentially blocking operation. Runtime guards, cached values and resource state can affect whether it runs. [Report a missed call or false positive](./appendix-e-repository-structure-implementation-plan.md#report-a-problem).
