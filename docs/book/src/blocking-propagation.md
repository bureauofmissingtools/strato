# Blocking Propagation

> **Decision recap**: [Blocking Propagation decision](./design-overview.md#blocking-propagation) – Use Tarjan's algorithm for strongly connected component decomposition, followed by topological propagation over the condensation graph. This eliminates cycles and enables single-pass O(V+E) propagation without iterative fixpoint computation.

### The Fixpoint Problem

Naive iterative propagation has a fundamental problem: **cycles in the call graph** (mutual recursion):

```python
def foo():
    bar()

def bar():
    foo()    # Cycle! Does foo block? Only if bar blocks, but bar blocks only if foo blocks...
```

A naive fixpoint algorithm would iterate: "Is foo blocking? Check if bar is blocking. Is bar blocking? Check if foo is blocking..." This can require multiple passes over the graph until no changes occur, and the termination condition is not obvious in the presence of complex cycles.

**Solution**: **Strongly Connected Component (SCC) decomposition** followed by **topological propagation**.

The key insight: cycles (mutual recursion) make naive fixpoint iteration risky. SCC decomposition eliminates cycles by collapsing each cycle into a single node, producing a directed acyclic graph (DAG) of SCCs. A topological ordering of this DAG ensures that when we process an SCC, all of its callees have already been processed. This guarantees single-pass propagation with no backtracking.

### SCC-Based Algorithm

Filter out protected executor edges and edges into or out of `@non_blocking` definitions. Run iterative Tarjan decomposition over the remaining edges. Tarjan emits sink components first, so each component can be decided in one pass.

```text
for each component in sink-first order:
    if any member is a known blocking root
       or any member calls a blocking component:
        mark the component blocking
```

For example, an executor-protected back edge can close a cycle in the full graph. Excluding it from propagation prevents an unprotected call elsewhere in that cycle from making offloaded work appear synchronous. The structural graph still records the protected edge for inspection.

### Edge Aggregation Rules

For a pair of distinct structural components, the condensation edge records whether every underlying call is protected. One ordinary call preserves a route for propagation unless a local non-blocking annotation cuts it. The annotation affects its own definition. Other functions in the original cycle can still reach blockers through independent routes.

A wrapper protects its designated callback. Its own synchronous setup still has an ordinary edge. See [synthetic edges](./escape-hatches-executor-wrappers.md#synthetic-edge-rule).

### Blocking Path Tracing

After Tarjan decomposition and propagation over the condensation graph, start a breadth-first traversal at the async members of each reportable blocking component. An async component called from another async component contributes to the outer explanation. Calls within a recursive component cannot suppress its own direct findings. Mere creation of a suspended coroutine does not attach its body to the creator.

Visit blocking successors in stable order. Keep the async prefix, then explore one async intervention at a time. Track each node together with known argument facts and whether the path touches the requested files. Skip an edge when a required branch contradicts a known fact. This keeps separate calls to the same helper visible and prevents a shorter route through unrelated files from hiding a selected route. Reconstruct a path at each terminal blocking call. Inline callback edges expand to include the forwarding function and its actual invocation site. The CLI then groups identical intervention and terminal sites by default. See [path selection](./error-reporting-diagnostics.md#blocking-reason-path-selection).

### Complexity Analysis

Tarjan traversal is linear in nodes and edges. Deterministic sorting and ordered collections add indexing costs. Explanation traversal can revisit a subgraph for different interventions and argument facts. Streaming the explanations bounds the retained search state to the pending async prefixes and current intervention. Expanded reports and baseline creation still allocate one record per reported path. Many callers reaching many blocking sites can still multiply that work. Grouping avoids building full diagnostics and repeated JSON for every such path. See the [fan-out benchmark](./supporting-systems.md#performance-targets).
