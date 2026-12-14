//! Phase 6 SCC-based blocking propagation.

use std::collections::{BTreeMap, VecDeque};

use crate::{
    graph::{BlockingStatus, CallEdge, CallGraph, EdgeKind, NodeId},
    types::SourceLocation,
};

/// Propagation output consumed by later reporting phases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropagationResult {
    /// Strongly connected components in deterministic component order.
    pub sccs: Vec<Vec<NodeId>>,
    /// Deterministic condensation DAG edges.
    pub condensation_edges: Vec<CondensedEdge>,
    /// Shortest explanations for each reportable async entry and distinct blocking site.
    pub blocking_reasons: BTreeMap<NodeId, Vec<BlockingReason>>,
}

/// One edge in the SCC condensation DAG.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CondensedEdge {
    /// Caller SCC id.
    pub from_scc: usize,
    /// Callee SCC id.
    pub to_scc: usize,
    /// True only when every underlying call edge is executor-protected.
    pub all_calls_in_executor: bool,
}

/// The deterministic root and call path that make a node blocking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingReason {
    /// Ultimate blocking node.
    pub root_cause: NodeId,
    /// Caller-to-callee chain from the propagated node to the root.
    pub chain_links: Vec<ChainLink>,
}

/// One call in a blocking path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ChainLink {
    /// Calling function qualified name.
    pub function_name: String,
    /// Calling function definition location.
    pub function_location: Option<SourceLocation>,
    /// Call expression location.
    pub call_site_location: Option<SourceLocation>,
    /// Callee qualified name.
    pub callee_name: String,
    /// Semantic edge kind.
    pub edge_kind: EdgeKind,
    /// Whether the caller is async.
    pub is_async: bool,
    /// Whether the caller is first-party.
    pub is_first_party: bool,
}

/// Propagate blocking facts over a Tarjan condensation DAG.
#[must_use]
pub fn propagate_blocking(graph: &mut CallGraph) -> PropagationResult {
    let mut filtered = false;
    let mut outgoing = vec![Vec::new(); graph.nodes().len()];
    for edge in graph.edges() {
        if !edge_is_protected(edge)
            && graph.nodes()[edge.from.0].blocking_status != BlockingStatus::KnownNonBlocking
            && graph.nodes()[edge.to.0].blocking_status != BlockingStatus::KnownNonBlocking
        {
            outgoing[edge.from.0].push(edge);
        } else {
            filtered = true;
        }
    }

    // Tarjan emits sinks first. Only edges that transmit the effect participate
    // in cycles, so each component can be classified once in this order.
    let mut sccs = components(&outgoing);
    let mut blocking = vec![false; graph.nodes().len()];
    for component in &sccs {
        if component.iter().any(|id| {
            graph.nodes()[id.0].blocking_status == BlockingStatus::KnownBlocking
                || outgoing[id.0].iter().any(|edge| blocking[edge.to.0])
        }) {
            for id in component {
                blocking[id.0] = true;
            }
        }
    }
    sccs.sort_unstable_by_key(|component| component[0]);
    let mut component_of = vec![0; graph.nodes().len()];
    index_components(&mut component_of, &sccs);
    let blocking_reasons = explanations(graph, &outgoing, &sccs, &component_of, &blocking);
    // The public graph metadata describes all calls. A protected back-edge
    // may close a structural cycle even though it transmits no effect.
    if filtered {
        sccs = tarjan_scc(graph);
        index_components(&mut component_of, &sccs);
    }
    let condensation_edges = condensed_edges(graph, &component_of);
    for (index, blocked) in blocking.into_iter().enumerate() {
        if blocked && graph.nodes()[index].blocking_status == BlockingStatus::Unknown {
            graph.set_blocking_status(NodeId(index), BlockingStatus::PropagatedBlocking);
        }
    }
    PropagationResult {
        sccs,
        condensation_edges,
        blocking_reasons,
    }
}

fn index_components(component_of: &mut [usize], sccs: &[Vec<NodeId>]) {
    for (index, component) in sccs.iter().enumerate() {
        for node in component {
            component_of[node.0] = index;
        }
    }
}

fn condensed_edges(graph: &CallGraph, component_of: &[usize]) -> Vec<CondensedEdge> {
    let mut pairs = BTreeMap::new();
    for edge in graph.edges() {
        let pair = (component_of[edge.from.0], component_of[edge.to.0]);
        if pair.0 != pair.1 {
            *pairs.entry(pair).or_insert(true) &= edge_is_protected(edge);
        }
    }
    pairs
        .into_iter()
        .map(
            |((from_scc, to_scc), all_calls_in_executor)| CondensedEdge {
                from_scc,
                to_scc,
                all_calls_in_executor,
            },
        )
        .collect()
}

fn explanations(
    graph: &CallGraph,
    outgoing: &[Vec<&CallEdge>],
    components: &[Vec<NodeId>],
    component_of: &[usize],
    blocking: &[bool],
) -> BTreeMap<NodeId, Vec<BlockingReason>> {
    let is_async = |id: NodeId| {
        let node = &graph.nodes()[id.0];
        node.is_async && node.location.is_some()
    };
    let mut nested = vec![false; components.len()];
    for edge in outgoing.iter().flatten() {
        if is_async(edge.from)
            && is_async(edge.to)
            && component_of[edge.from.0] != component_of[edge.to.0]
        {
            nested[component_of[edge.to.0]] = true;
        }
    }

    let mut result = BTreeMap::<NodeId, Vec<BlockingReason>>::new();
    let mut visited = vec![None; graph.nodes().len()];
    let mut parent = vec![None; graph.nodes().len()];
    for (index, component) in components.iter().enumerate() {
        if nested[index] || !blocking[component[0].0] {
            continue;
        }
        // Start together at all async members of a recursive component. A
        // recursive call must never suppress a direct blocker in its caller.
        let mut queue = VecDeque::new();
        for &id in component {
            if is_async(id) {
                parent[id.0] = None;
                visited[id.0] = Some(index);
                queue.push_back(id);
            }
        }
        // One predecessor per visited node. Reconstruct a chain only for
        // terminal calls, including separate call sites to the same blocker.
        while let Some(node) = queue.pop_front() {
            for &edge in &outgoing[node.0] {
                if !blocking[edge.to.0] {
                    continue;
                }
                if graph.nodes()[edge.to.0].blocking_status == BlockingStatus::KnownBlocking {
                    let (entry, reason) = explain(graph, edge, &parent);
                    result.entry(entry).or_default().push(reason);
                } else if visited[edge.to.0] != Some(index) {
                    parent[edge.to.0] = Some(edge);
                    visited[edge.to.0] = Some(index);
                    queue.push_back(edge.to);
                }
            }
        }
    }
    result
}

fn explain(
    graph: &CallGraph,
    terminal: &CallEdge,
    parent: &[Option<&CallEdge>],
) -> (NodeId, BlockingReason) {
    let mut chain_links = Vec::new();
    let mut edge = terminal;
    loop {
        let source = &graph.nodes()[edge.from.0];
        let destination = &graph.nodes()[edge.to.0];
        let callee = if let (Some(via), Some(site)) = (edge.via, edge.via_location) {
            let forwarder = &graph.nodes()[via.0];
            chain_links.push(ChainLink {
                function_name: forwarder.identity.clone(),
                function_location: forwarder.location,
                call_site_location: Some(site),
                callee_name: destination.identity.clone(),
                edge_kind: EdgeKind::DirectCall,
                is_async: forwarder.is_async,
                is_first_party: forwarder.location.is_some(),
            });
            forwarder
        } else {
            destination
        };
        chain_links.push(ChainLink {
            function_name: source.identity.clone(),
            function_location: source.location,
            call_site_location: Some(edge.location),
            callee_name: callee.identity.clone(),
            edge_kind: edge.kind,
            is_async: source.is_async,
            is_first_party: source.location.is_some(),
        });
        let Some(previous) = parent[edge.from.0] else {
            break;
        };
        edge = previous;
    }
    chain_links.reverse();
    (
        edge.from,
        BlockingReason {
            root_cause: terminal.to,
            chain_links,
        },
    )
}

fn edge_is_protected(edge: &CallEdge) -> bool {
    edge.protected || edge.in_executor
}

/// Decompose all edges in the supplied graph, including protected calls.
#[must_use]
pub fn tarjan_scc(graph: &CallGraph) -> Vec<Vec<NodeId>> {
    let mut outgoing = vec![Vec::new(); graph.nodes().len()];
    for edge in graph.edges() {
        outgoing[edge.from.0].push(edge);
    }
    let mut sccs = components(&outgoing);
    sccs.sort_unstable_by_key(|component| component[0]);
    sccs
}

// Explicit DFS frames keep deeply nested call graphs off the Rust stack.
fn components(outgoing: &[Vec<&CallEdge>]) -> Vec<Vec<NodeId>> {
    let mut next = 0;
    let mut indices = vec![None; outgoing.len()];
    let mut low = vec![0; outgoing.len()];
    let mut stack = Vec::new();
    let mut active = vec![false; outgoing.len()];
    let mut components = Vec::new();
    for root in 0..outgoing.len() {
        if indices[root].is_some() {
            continue;
        }
        let mut frames = vec![(root, 0)];
        while let Some((id, cursor)) = frames.last_mut() {
            let id = *id;
            if *cursor == 0 {
                indices[id] = Some(next);
                low[id] = next;
                next += 1;
                stack.push(id);
                active[id] = true;
            }
            if let Some(edge) = outgoing[id].get(*cursor) {
                *cursor += 1;
                let child = edge.to.0;
                if let Some(index) = indices[child] {
                    if active[child] {
                        low[id] = low[id].min(index);
                    }
                } else {
                    frames.push((child, 0));
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(low[id]);
            }
            if Some(low[id]) == indices[id] {
                let mut component = Vec::new();
                while let Some(member) = stack.pop() {
                    active[member] = false;
                    component.push(NodeId(member));
                    if member == id {
                        break;
                    }
                }
                component.sort_unstable();
                components.push(component);
            }
        }
    }
    components
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::{
        graph::{BlockingStatus, CallEdge, CallGraph, CallableKind, EdgeKind, NodeId},
        propagator::{propagate_blocking, tarjan_scc},
        types::SourceLocation,
    };

    fn loc(start: u32) -> SourceLocation {
        SourceLocation {
            start,
            end: start + 1,
        }
    }

    fn function(
        graph: &mut CallGraph,
        name: &str,
        is_async: bool,
        status: BlockingStatus,
        start: u32,
    ) -> NodeId {
        graph.add_node(
            name.to_string(),
            if is_async {
                CallableKind::AsyncFunction
            } else {
                CallableKind::Function
            },
            is_async,
            Some(loc(start)),
            status,
        )
    }

    fn external(graph: &mut CallGraph, name: &str, status: BlockingStatus) -> NodeId {
        graph.add_node(
            name.to_string(),
            CallableKind::Function,
            false,
            None,
            status,
        )
    }

    fn call(graph: &mut CallGraph, from: NodeId, to: NodeId, protected: bool, start: u32) {
        graph.add_edge(CallEdge {
            from,
            to,
            kind: EdgeKind::DirectCall,
            location: loc(start),
            in_executor: protected,
            via: None,
            via_location: None,
            protected,
        });
    }

    fn statuses(graph: &CallGraph) -> BTreeMap<String, BlockingStatus> {
        graph
            .nodes()
            .iter()
            .map(|node| (node.qualified_name.clone(), node.blocking_status))
            .collect()
    }

    fn scc_names(graph: &CallGraph, sccs: &[Vec<NodeId>]) -> Vec<Vec<String>> {
        sccs.iter()
            .map(|scc| {
                scc.iter()
                    .map(|id| graph.nodes()[id.0].qualified_name.clone())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn scc_containing(sccs: &[Vec<NodeId>], node: NodeId) -> usize {
        sccs.iter()
            .position(|scc| scc.contains(&node))
            .expect("node belongs to one SCC")
    }

    fn reason_snapshot(graph: &CallGraph, result: &super::PropagationResult) -> Vec<String> {
        result
            .blocking_reasons
            .iter()
            .flat_map(|(node, reasons)| {
                reasons.iter().map(|reason| {
                    let node_name = &graph.nodes()[node.0].qualified_name;
                    let root_name = &graph.nodes()[reason.root_cause.0].qualified_name;
                    let chain = reason
                        .chain_links
                        .iter()
                        .map(|link| {
                            format!(
                                "{}@{}->{}",
                                link.function_name,
                                link.call_site_location.map_or_else(
                                    || "-".to_string(),
                                    |location| location.start.to_string()
                                ),
                                link.callee_name
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("|");
                    format!("{node_name}:{root_name}:{chain}")
                })
            })
            .collect()
    }

    #[test]
    fn propagator_tarjan_simple_chain_marks_callers_and_paths() {
        let mut graph = CallGraph::default();
        let handler = function(&mut graph, "handler", true, BlockingStatus::Unknown, 1);
        let helper = function(&mut graph, "helper", false, BlockingStatus::Unknown, 10);
        let sleep = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, handler, helper, false, 20);
        call(&mut graph, helper, sleep, false, 30);

        let result = propagate_blocking(&mut graph);

        let statuses = statuses(&graph);
        assert_eq!(statuses["handler"], BlockingStatus::PropagatedBlocking);
        assert_eq!(statuses["helper"], BlockingStatus::PropagatedBlocking);
        assert_eq!(statuses["time.sleep"], BlockingStatus::KnownBlocking);

        let handler_reason = &result.blocking_reasons[&handler][0];
        assert_eq!(handler_reason.root_cause, sleep);
        assert_eq!(handler_reason.chain_links.len(), 2);
        assert_eq!(handler_reason.chain_links[0].function_name, "handler");
        assert_eq!(handler_reason.chain_links[0].callee_name, "helper");
        assert_eq!(handler_reason.chain_links[1].function_name, "helper");
        assert_eq!(handler_reason.chain_links[1].callee_name, "time.sleep");
    }

    #[test]
    fn tarjan_scc_cycle_propagates_blocking_to_unannotated_members() {
        let mut graph = CallGraph::default();
        let cycle_a = function(&mut graph, "cycle_a", false, BlockingStatus::Unknown, 1);
        let cycle_b = function(&mut graph, "cycle_b", false, BlockingStatus::Unknown, 10);
        let sleep = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, cycle_a, cycle_b, false, 20);
        call(&mut graph, cycle_b, cycle_a, false, 30);
        call(&mut graph, cycle_b, sleep, false, 40);

        let sccs = tarjan_scc(&graph);
        assert!(
            scc_names(&graph, &sccs).contains(&vec!["cycle_a".to_string(), "cycle_b".to_string(),])
        );

        let _ = propagate_blocking(&mut graph);

        let statuses = statuses(&graph);
        assert_eq!(statuses["cycle_a"], BlockingStatus::PropagatedBlocking);
        assert_eq!(statuses["cycle_b"], BlockingStatus::PropagatedBlocking);
    }

    #[test]
    fn propagator_protected_executor_edge_prevents_propagation_and_unprotected_equivalent_propagates()
     {
        let mut graph = CallGraph::default();
        let protected_handler = function(
            &mut graph,
            "protected_handler",
            true,
            BlockingStatus::Unknown,
            1,
        );
        let unprotected_handler = function(
            &mut graph,
            "unprotected_handler",
            true,
            BlockingStatus::Unknown,
            10,
        );
        let sleep = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, protected_handler, sleep, true, 20);
        call(&mut graph, unprotected_handler, sleep, false, 30);

        let result = propagate_blocking(&mut graph);

        let statuses = statuses(&graph);
        assert_eq!(statuses["protected_handler"], BlockingStatus::Unknown);
        assert_eq!(
            statuses["unprotected_handler"],
            BlockingStatus::PropagatedBlocking
        );
        assert!(!result.blocking_reasons.contains_key(&protected_handler));
        assert!(result.blocking_reasons.contains_key(&unprotected_handler));
    }

    #[test]
    fn propagator_mixed_condensed_edges_are_unprotected_if_any_underlying_edge_is_unprotected() {
        let mut graph = CallGraph::default();
        let caller_a = function(&mut graph, "caller_a", false, BlockingStatus::Unknown, 1);
        let caller_b = function(&mut graph, "caller_b", false, BlockingStatus::Unknown, 10);
        let sleep = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, caller_a, caller_b, false, 20);
        call(&mut graph, caller_b, caller_a, false, 30);
        call(&mut graph, caller_a, sleep, true, 40);
        call(&mut graph, caller_b, sleep, false, 50);

        let result = propagate_blocking(&mut graph);

        let caller_scc = scc_containing(&result.sccs, caller_a);
        let root_scc = scc_containing(&result.sccs, sleep);
        assert!(result.condensation_edges.iter().any(|edge| {
            edge.from_scc == caller_scc && edge.to_scc == root_scc && !edge.all_calls_in_executor
        }));
        let statuses = statuses(&graph);
        assert_eq!(statuses["caller_a"], BlockingStatus::PropagatedBlocking);
        assert_eq!(statuses["caller_b"], BlockingStatus::PropagatedBlocking);
    }

    #[test]
    fn propagator_known_non_blocking_remains_local_only_and_does_not_erase_peer_or_callee() {
        let mut graph = CallGraph::default();
        let safe = function(
            &mut graph,
            "safe",
            false,
            BlockingStatus::KnownNonBlocking,
            1,
        );
        let unsafe_peer = function(
            &mut graph,
            "unsafe_peer",
            false,
            BlockingStatus::Unknown,
            10,
        );
        let sleep = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, safe, unsafe_peer, false, 20);
        call(&mut graph, unsafe_peer, safe, false, 30);
        call(&mut graph, unsafe_peer, sleep, false, 40);

        let result = propagate_blocking(&mut graph);

        let statuses = statuses(&graph);
        assert_eq!(statuses["safe"], BlockingStatus::KnownNonBlocking);
        assert_eq!(statuses["unsafe_peer"], BlockingStatus::PropagatedBlocking);
        assert_eq!(statuses["time.sleep"], BlockingStatus::KnownBlocking);
        assert!(!result.blocking_reasons.contains_key(&safe));
        assert!(
            result.blocking_reasons.is_empty(),
            "sync-only paths need no diagnostics"
        );
    }

    #[test]
    fn propagator_deterministic_repeated_runs_choose_same_paths() {
        let mut graph = CallGraph::default();
        let handler = function(&mut graph, "handler", true, BlockingStatus::Unknown, 1);
        let helper_a = function(&mut graph, "helper_a", false, BlockingStatus::Unknown, 10);
        let helper_b = function(&mut graph, "helper_b", false, BlockingStatus::Unknown, 20);
        let root_a = external(&mut graph, "a.blocking", BlockingStatus::KnownBlocking);
        let root_b = external(&mut graph, "b.blocking", BlockingStatus::KnownBlocking);
        call(&mut graph, handler, helper_b, false, 50);
        call(&mut graph, handler, helper_a, false, 40);
        call(&mut graph, helper_b, root_b, false, 70);
        call(&mut graph, helper_a, root_a, false, 60);

        let mut first_graph = graph.clone();
        let mut second_graph = graph.clone();
        let first = propagate_blocking(&mut first_graph);
        let second = propagate_blocking(&mut second_graph);

        assert_eq!(first_graph.node_snapshots(), second_graph.node_snapshots());
        assert_eq!(
            reason_snapshot(&first_graph, &first),
            reason_snapshot(&second_graph, &second)
        );
    }

    #[test]
    fn recursion_retains_every_distinct_blocking_site() {
        let mut graph = CallGraph::default();
        let a = function(&mut graph, "a", true, BlockingStatus::Unknown, 1);
        let b = function(&mut graph, "b", true, BlockingStatus::Unknown, 10);
        let sleep = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, a, a, false, 20);
        call(&mut graph, a, b, false, 21);
        call(&mut graph, b, a, false, 22);
        call(&mut graph, a, sleep, false, 23);
        call(&mut graph, b, sleep, false, 24);
        call(&mut graph, b, sleep, false, 25);
        let result = propagate_blocking(&mut graph);
        assert_eq!(result.blocking_reasons[&a].len(), 1);
        assert_eq!(result.blocking_reasons[&b].len(), 2);
        assert!(
            result
                .blocking_reasons
                .values()
                .flatten()
                .all(|reason| reason.chain_links.len() == 1)
        );
    }

    #[test]
    fn reconverging_paths_do_not_multiply_diagnostics() {
        let mut graph = CallGraph::default();
        let handler = function(&mut graph, "handler", true, BlockingStatus::Unknown, 0);
        let mut prev = handler;
        for i in 1..=30 {
            let next = function(
                &mut graph,
                &format!("level{i}"),
                false,
                BlockingStatus::Unknown,
                i,
            );
            let alternate = function(
                &mut graph,
                &format!("detour{i}"),
                false,
                BlockingStatus::Unknown,
                i,
            );
            call(&mut graph, prev, alternate, false, 1);
            call(&mut graph, alternate, next, false, 2);
            call(&mut graph, prev, next, false, 3);
            call(&mut graph, prev, next, false, 4);
            prev = next;
        }
        let sleep = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, prev, sleep, false, 5);
        graph.finish_edges();
        let result = propagate_blocking(&mut graph);
        let reasons = &result.blocking_reasons[&handler];
        assert_eq!(reasons.len(), 1);
        assert_eq!(reasons[0].chain_links.len(), 31);
        assert_eq!(reasons[0].chain_links[0].call_site_location, Some(loc(3)));
    }

    #[test]
    fn protected_edges_can_close_structural_cycles_without_transmitting_blocking() {
        let mut graph = CallGraph::default();
        let a = function(&mut graph, "a", true, BlockingStatus::Unknown, 1);
        let b = function(&mut graph, "b", false, BlockingStatus::Unknown, 10);
        let sleep = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, a, b, true, 21);
        call(&mut graph, b, a, false, 22);
        call(&mut graph, b, sleep, false, 24);
        let result = propagate_blocking(&mut graph);
        assert_eq!(result.sccs, tarjan_scc(&graph));
        assert_eq!(graph.nodes()[a.0].blocking_status, BlockingStatus::Unknown);
        assert_eq!(
            graph.nodes()[b.0].blocking_status,
            BlockingStatus::PropagatedBlocking
        );
        assert!(result.blocking_reasons.is_empty());
    }
}
