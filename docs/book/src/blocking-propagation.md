# Blocking propagation

If a synchronous helper calls a blocking root, a caller can reach that root through the helper. Mutual recursion makes this a graph reachability problem. A cycle without a path to a blocking root contributes no blocking effect. A cycle with such a path can transmit the effect to every member.

## Why components?

For Boolean reachability, a node can become blocking only once. Repeated full scans therefore terminate even on a cycle, but an unfortunate ordering can require a pass per node. A reverse worklist with adjacency lists and constant-time marks could also solve reachability deterministically in O(V + E).

Strato uses Tarjan's algorithm because it also needs groups of mutually recursive functions for reporting. Sink-first component order lets the analysis decide each group once, with its callees already classified. A direct finding inside a recursive group stays visible. The [implementation](https://github.com/tasercake/strato/blob/main/crates/strato_core/src/propagator.rs) keeps propagation separate from explanation selection.

## SCC-based algorithm

Filter out protected executor edges and edges into or out of `@non_blocking` definitions. Run iterative Tarjan decomposition over the remaining edges. Tarjan emits sink components first, so each component can be decided in one pass.

```text
for each component in sink-first order:
    if any member is a known blocking root
       or any member calls a blocking component:
        mark the component blocking
```

For example, an executor-protected back edge can close a cycle in the full graph. Excluding it from propagation prevents an unprotected call elsewhere in that cycle from making offloaded work appear synchronous. The structural graph still records the protected edge for inspection.

## Edge aggregation rules

For a pair of distinct structural components, the condensation edge records whether every underlying call is protected. One ordinary call preserves a route for propagation unless a local non-blocking annotation cuts it. The annotation affects its own definition. Other functions in the original cycle can still reach blockers through independent routes.

A wrapper protects its designated callback. Its own synchronous setup still has an ordinary edge. See [synthetic edges](./escape-hatches-executor-wrappers.md#synthetic-edge-rule).

## Blocking path tracing

After Tarjan decomposition and propagation over the condensation graph, start a breadth-first traversal at the async members of each reportable blocking component. An async component called from another async component contributes to the outer explanation. Calls within a recursive component cannot suppress its own direct findings. Mere creation of a suspended coroutine does not attach its body to the creator.

Visit blocking successors in stable order. Keep the async prefix, then explore one async intervention at a time. Track each node together with known argument facts and whether the path touches the requested files. Skip an edge when a required branch contradicts a known fact. This keeps separate calls to the same helper visible and prevents a shorter route through unrelated files from hiding a selected route. Reconstruct a path at each terminal blocking call. Inline callback edges expand to include the forwarding function and its actual invocation site. The CLI groups paths with the same code, primary location, terminal site and root cause by default. See [path selection](./error-reporting-diagnostics.md#blocking-reason-path-selection).

## Complexity analysis

Tarjan traversal is linear in nodes and edges. Deterministic sorting and ordered collections add indexing costs. Explanation traversal can revisit a subgraph for different interventions and argument facts. Streaming the explanations bounds the retained search state to the pending async prefixes and current intervention. Expanded reports and baseline creation still allocate one record per reported path. Many callers reaching many blocking sites can still multiply that work. Grouping avoids building full diagnostics and repeated JSON for every such path. See the [fan-out benchmark](./validation.md#performance-targets).
