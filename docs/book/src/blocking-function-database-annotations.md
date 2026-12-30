# Annotations and stubs

Use a [project rule](./appendix-d-configuration-schema.md#blocking-rules) for a library you cannot edit. For a function you own, a decorator keeps the decision next to its definition. Install the [Python package](./installation.md#python-installation) before importing `strato` in your application.

To avoid a runtime dependency, use a [declaration comment or optional metadata file](./conditional-blocking.md#optional-library-metadata). With the decorator package installed, `@blocking(reason="Waits for a native client")` adds the explanation to diagnostic help.

## Annotations API

The decorators return the original function. They set no runtime attributes and perform no scheduling. Strato resolves the decorator's identity statically, including aliases and re-exports. An unrelated decorator with the same spelling has no effect.

### Declare a blocking root

A6 uses an empty function to show what `@blocking` adds. The call in `handler` produces STRATO001 even when the implementation is opaque.

```python
{{#include ../../../tests/fixtures/a06_blocking_annotation/main.py}}
```

### Stop propagation through one function

Strato trusts `@non_blocking` for every caller, without checking the promise. Reserve it for an invariant such as a private wakeup pipe whose owner always keeps its read descriptor in non-blocking mode. A later blocking operation added to the helper will also be hidden. A7 deliberately makes a false promise.

```python
{{#include ../../../tests/fixtures/a07_non_blocking_override/main.py}}
```

Strato reports nothing, but calling `actually_safe` still stalls the loop for a second. The override applies to this function. Its callees and other functions in a recursive cycle retain their own status. Prefer a [caller-specific waiver](./suppressions.md) for a local exception.

### Identify an executor wrapper

A14 offloads the callback and leaves an independent, direct call visible. Only `unsafe_handler` gets a finding.

```python
{{#include ../../../tests/fixtures/a14_unblocker_basic/main.py}}
```

`@unblocker` selects positional argument zero. Use `@unblocker(callable_param=1)` for a second positional argument or `@unblocker(callable_param="target")` for a keyword. This declaration overrides the [wrapper configuration](./escape-hatches-executor-wrappers.md). It trusts the wrapper to offload its callback.

## Stub file support (.pyi)

A26 marks a library call using three files. Save these relative to one project root.

**`pyproject.toml`**

```toml
{{#include ../../../tests/fixtures/a26_stub_annotation/pyproject.toml}}
```

**`stubs/thirdparty.pyi`**

```python
{{#include ../../../tests/fixtures/a26_stub_annotation/stubs/thirdparty.pyi}}
```

**`main.py`**

```python
{{#include ../../../tests/fixtures/a26_stub_annotation/main.py}}
```

Run `strato check .`. Expect STRATO001 for `slow()`. A stub supplies metadata. Strato analyzes a matching selected `.py` body and associates annotations by resolved module, member and accessor role. Stub paths add import search locations without adding first-party source roots.

## Override precedence

For a resolved function, `@non_blocking` takes priority over `@blocking`, which takes priority over custom rules, followed by built-ins. Built-in rules normally target external symbols. A [library override](./library-overrides.md#how-selection-works) can also recognize a synchronous API by checking how the selected source delegates work. You can explicitly name a first-party function in configuration. A rule cannot repair [a missing call edge](./supporting-systems.md#inspect-coverage).
