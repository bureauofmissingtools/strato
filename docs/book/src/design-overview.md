# Design decisions

## Transitive call graph

A synchronous helper can be safe to call in a worker and expensive on the event loop. Looking only inside each coroutine misses that difference. Strato builds one graph across the selected project and its surrounding sources. It keeps the call sites so a reader can see both where blocking occurs and where the coroutine hands off control. [A2 and A13](./appendix-b-acceptance-test-cases.md#fixture-index) exercise transitive and mixed safe and unsafe paths.

## Precision policy

Guessing which plugin, descriptor or callback will execute can produce a misleading chain. Strato skips an unresolved target. This can hide real bugs. A known local definition with `BlockingStatus::Unknown` still participates in the graph and can become `PropagatedBlocking`. The [clean-run example](./known-limitations-scope-boundaries.md) shows a missing edge that strict mode cannot count.

## Semantic substrate

Python aliases, inheritance, re-exports and descriptors make a second import resolver expensive to maintain. Strato uses public APIs from a pinned Ruff checkout behind `strato_ty_adapter`. A small normalized interface limits the impact of upstream API changes. The current pin has no local patches. Follow the [upgrade ledger](https://github.com/bureauofmissingtools/strato/blob/main/vendor/ruff-strato-patches.md) when changing it.

## Blocking propagation

[Strongly connected components](./blocking-propagation.md) group mutually recursive functions and expose sink-first evaluation order. Filtering executor and explicit non-blocking edges before grouping prevents protected calls from closing a transmitting cycle. The reporting pass separately selects feasible explanations using available argument facts.

## Caching strategy

Strato persists only [its own discovery and syntax artifacts](./analysis-pipeline.md#caching-strategy). A change to a dependency can change the meaning of an unchanged file. Recomputing semantic facts avoids carrying stale edges into the next run. [Matched benchmarks](./validation.md#compare-matched-inputs) measure the cost.

## Determinism contract

Normalize file identities, merge worker results in stable order, use ordered collections for output-affecting data and break equal-length path ties consistently. [The acceptance runner](./appendix-b-acceptance-test-cases.md#what-the-runner-does) checks repeated output. Fix the version, environment, configuration and inputs when comparing runs. Remember that a waiver can expire at midnight UTC.
