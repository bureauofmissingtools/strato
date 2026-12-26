# Call graph and type resolution

## Graph data model

### Nodes

Each executable definition receives its own node. The local key includes the canonical file path, qualified name and definition offset. This separates redefinitions and same-named accessors. The graph stores the accessor role separately. A stub contributes declaration metadata and can designate a matching implementation. An external node holds a library identity and has no executable source location.

### Edges

A `CallEdge` records the caller, callee, operation kind and byte range. The adapter classifies the AST operation independently of source text. A callback edge can additionally carry the forwarding function in `via` and the actual invocation range in `via_location`. Executor edges mark just the offloaded argument as protected.

## Building call edges

### Construction pseudocode

The adapter visits source in execution context. The graph builder consumes the resulting facts in stable order.

```text
register stubs and local definitions
for each analyzed source file:
    for each semantic operation in execution scope:
        resolve the enclosing definition by exact key
        add protected callback edges for known executor arguments
        retain unprotected callback invocations and their forwarders
        add an ordinary edge when the callee has an executable target
sort edges and remove duplicates
```

Decorator evaluation, default expressions and class bodies execute in the enclosing scope. The body of a function has a separate execution scope. Simple decorators that return an identifiable wrapper can change the implementation reached on invocation.

Creating a coroutine or generator evaluates its arguments. Its body waits for an appropriate consumer. For a generator expression, creation also evaluates its outer iterable and obtains the iterator. The adapter recognizes direct awaits, common asyncio schedulers, loops, and consumers such as `next`, `list` and `collections.deque`. A two-argument `itertools.islice` advances its input when consumed with a positive literal stop or `None`. A zero stop leaves the input suspended. Dynamic bounds and longer signatures are outside this model. It can resume a suspended value from a single reaching assignment. Unconsumed generators and closed coroutines do not create body-execution paths. A coroutine can still have an independently reportable async body. Unreachable statements are skipped where control-flow facts establish that they cannot run.

### Callee resolution

The adapter follows resolved definitions, re-exports and inherited members, including inherited initializers. A single reaching assignment can identify a lambda or `functools.partial`. Inline callback forwarding uses the invoked parameter and its call site, so logging before invocation does not break the chain. For a local function whose entire body returns its single positional parameter, the adapter can follow a named synchronous callback passed through it. Returning the callback alone does not execute it. A [mutable container lookup](./validation.md#reviewed-asyncio-examples) can still lose the target.

Consistent local arguments can supply a missing receiver type. Conflicting bindings are left unresolved.

For example, a repository might call `fn(self.connection)` directly on one branch and submit work to an executor on another. On the direct branch, a proven SQLite connection can identify cursor operations in `fn`. The adapter also follows an unambiguous constructor argument stored on the repository back to its owner's setup method. Competing field writes, a custom connection factory or conflicting owners can prevent resolution. The evidence applies to that invocation alone. A callback's name does not determine which thread runs it.

Strato follows simple path joins with a concrete `pathlib.Path` and a known string component. It also recognizes a returned wrapper inside `typing.cast` and a synchronous wrapper that schedules a coroutine which awaits the original function. Registering a callback alone supplies no execution edge.

## Semantic resolution with Ruff and ty

### Facts consumed by graph construction

`strato_ty_adapter` exposes local definition identities, external aliases and unknown targets. It retains operation kinds and resolved annotation facts for declarations in both source and stub files. See [semantic resolution](./analysis-pipeline.md#semantic-resolution).

Rust consumers of `AdapterCallSemantic.invoked` and `SemanticCall.invoked` now receive `CallbackInvocation` records. Replace tuple destructuring with the `selector` and `site` fields. Preserve `bindings` and `forwarded` when converting records so the call graph can distinguish callback arguments from values captured in the surrounding function.

### Queries used by the adapter

The adapter uses ty name and attribute definitions, the semantic model's type and reaching-definition queries, static descriptor slots, member lookup and operator definitions. Public import aliases complement implementation names.

### What Strato does not consume from ty

The core owns blocking classifications, executor policy, graph propagation and diagnostics. The syntax cache excludes the semantic database, resolved targets and graph.

### Missing information

A supported query with an unknown target produces no speculative blocking edge. The verbose summary counts unresolved calls. Unresolved modules and missing imported symbols can generate warnings. Known external rules allow some calls to be classified without a local installation.

### Adapter failures and panics

The facade catches recoverable unwinding panics at query boundaries. The caller records a warning and can continue on other files. This cannot recover from process aborts or fatal setup errors.

## Guards on helper arguments

A helper may accept either a file path or an open stream. If the helper calls `open` only when `isinstance(value, io.IOBase)` is false, passing `io.BytesIO()` rules out that call. Passing an unknown value keeps it possible. The decision applies separately to each caller.

Strato follows supported literals, constructor results and unmodified arguments through aliases and forwarding calls. It uses resolved class identities and known base classes for the built-in `isinstance`, including tests against a tuple of classes. A guard that exits with `return` or `raise` can constrain the following statements in the same block. A concrete receiver can also pass through a method as `self`.

An annotation or the class containing a method does not establish the exact runtime type. Subclasses, ambiguous assignments, custom constructors and dynamic class behavior can prevent a decision. For the supported I/O abstract base classes, an absent base alone cannot disprove membership because Python allows virtual subclasses. See the [guard regression cases](https://github.com/bureauofmissingtools/strato/blob/main/crates/strato_core/tests/type_guards.rs).

## Instance fields and overrides

Consider two calls to the same async method, `Response(file).send()` and `Response(buffer).send()`. The initializer stores its argument in `self.body`. When `send` reads `self.body.size` or calls `self.body.read()`, Python selects an implementation based on the object stored there. A file may inherit a getter that calls `os.fstat`, while a buffer overrides it to return a stored length.

Strato follows concrete construction through plain initializer stores, local copies, direct field assignments and forwarded arguments. Each call carries its own evidence. For an ordinary method or `@property` getter on a supported project class, the search follows the matching implementation, including an inherited one. A safe override can therefore rule out a blocking base implementation for that caller. With no concrete evidence, the original statically resolved target still applies. Strato skips unknown targets.

A direct write replaces earlier evidence for that object, including through a local alias. A conditional write, deletion or passing the object to code that could mutate it can lose field information. An earlier local copy of the field still refers to its original value. The analysis tracks up to three nested field names to bound recursive forwarding. It handles straight-line initializers and single inheritance. Complex initializers, arbitrary decorators, custom attribute hooks and indirect mutation can leave gaps.

See the [receiver regression cases](https://github.com/bureauofmissingtools/strato/blob/main/crates/strato_core/tests/object_dispatch.rs). A factory or registry can hide the concrete type. For a verified runtime mapping, use [property dispatch](./appendix-d-configuration-schema.md#runtime-property-dispatch).

## External symbols

### Creating phantom nodes

A resolved external alias may identify a selected implementation via a stub. Otherwise blocking stub annotations and the effective database can introduce an external root. External wrapper nodes can also record attribution for a protected edge. Source nodes use explicit annotations and configured rules. An unrelated class named `time` cannot intercept an import of the standard library.

### Resolving aliases

Aliases include public spellings and available implementation names. For example, `requests.get` can resolve through `requests.api.get`. Recognition of a method such as `Session.get` depends on the receiver. An arbitrary method named `get` carries no network classification.

### Unmodeled libraries

Strato can follow [resolved installed implementations](./conditional-blocking.md#installed-libraries). If there is no readable implementation or known blocking effect, there is no blocking path to propagate. Use a stub, a configured entry or a module prefix to add knowledge about that library.

## Properties and dunder methods

### Property detection

Descriptor access selects a getter, setter or deleter according to the AST context. Reading a property on a class returns the descriptor. An instance read may invoke a resolved `@property` or `functools.cached_property` getter. Strato cannot determine whether an instance cache is already populated at runtime.

### Dunder method mapping

These are the main supported operations. The adapter requires a resolved receiver and method. Dynamic dispatch, reflected operands, custom descriptors and arbitrary iterator factories can leave gaps.

| Python operation | Possible targets |
|---|---|
| `x()`, `len(x)`, `hash(x)` | `__call__`, `__len__`, `__hash__` |
| `str`, `repr`, `ascii`, `bool`, `int`, `float` | Corresponding conversions, including `__repr__` for `ascii` and a length fallback for truth testing |
| Binary and unary operators | Operator definitions supplied by ty |
| Comparisons, membership | Rich comparison methods, `__contains__` |
| `x[i]`, assignment, deletion | `__getitem__`, `__setitem__`, `__delitem__` |
| `iter(x)`, `next(x)`, iteration | `__iter__` on the iterable and `__next__` on a known iterator |
| `format(x)`, f-strings | `__format__` or plain-field string fallback. Explicit `!r` and `!a` use `__repr__` and `!s` uses string conversion. |

### Context manager detection

A synchronous `with` statement can call both `__enter__` and `__exit__`. The adapter also recognizes known context managers that return the same receiver, including Requests sessions and synchronous HTTPX clients.

## Qualified names

A display name is for explanations. Graph construction never looks up an edge by a first-party display name. Source positions survive through the reporter even when two links have identical names.

### Module paths

Use ty's resolved module for joining stubs and implementations and for applying configured rules. Display source paths relative to the project root, including `..` for a sibling stub directory. The reporter receives the actual stub location from graph construction.
