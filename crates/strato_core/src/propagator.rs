//! Phase 6 SCC-based blocking propagation.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use camino::{Utf8Path, Utf8PathBuf};
use serde::Serialize;
use strato_ty_adapter::predicates::{contradicts, entails, forward};

use crate::{
    context::framework_entries,
    graph::{BlockingStatus, CallEdge, CallGraph, EdgeKind, NodeId},
    reporter::relative_path,
    types::{FileKind, FileSyntax, SourceLocation, definition_key},
};

/// Source of an async entry, independent of its downstream call sites.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceContext {
    /// Application or library code.
    #[default]
    Application,
    /// Tests and their fixtures.
    Test,
    /// Example programs.
    Example,
}

impl SourceContext {
    /// Classify a project-relative source path using directory and file names.
    #[must_use]
    pub fn from_path(relative: &str) -> Self {
        let mut parts = relative.rsplit(['/', '\\']);
        let filename = parts.next().unwrap_or_default();
        let stem = filename.strip_suffix(".py").unwrap_or(filename);
        if matches!(stem, "test" | "tests" | "conftest")
            || stem.starts_with("test_")
            || stem.ends_with("_test")
            || parts.clone().any(|part| matches!(part, "test" | "tests"))
        {
            Self::Test
        } else if matches!(stem, "example" | "examples")
            || stem.starts_with("example_")
            || stem.ends_with("_example")
            || parts.any(|part| matches!(part, "example" | "examples"))
        {
            Self::Example
        } else {
            Self::Application
        }
    }
}

/// Propagation output consumed by later reporting phases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropagationResult {
    /// Strongly connected components in deterministic component order.
    pub sccs: Vec<Vec<NodeId>>,
    /// Deterministic condensation DAG edges.
    pub condensation_edges: Vec<CondensedEdge>,
    /// Shortest explanations for each reportable async entry and distinct blocking site.
    pub blocking_reasons: BTreeMap<NodeId, Vec<BlockingReason>>,
    // The reporting pipeline visits explanations one at a time to avoid
    // retaining a full cartesian product of callers and shared sinks.
    entries: Vec<Vec<NodeId>>,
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
    /// Unsettled argument or path budget behind a conditional finding.
    pub uncertainty: Option<String>,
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
    /// A modeled condition on this call was not established by incoming argument facts.
    pub conditional: bool,
    /// Whether the caller is async.
    pub is_async: bool,
    /// Whether the caller is first-party.
    pub is_first_party: bool,
}

/// Propagate blocking facts over a Tarjan condensation DAG.
#[must_use]
pub fn propagate_blocking(graph: &mut CallGraph) -> PropagationResult {
    let mut result = propagate_for_report(graph);
    explanations(graph, &result.entries, None, |entry, reason| {
        result
            .blocking_reasons
            .entry(entry)
            .or_default()
            .push(reason);
    });
    result
}

// Source offsets of all callable definitions on potentially reportable
// routes. Stub-only paths are retained with an empty set.
pub(crate) type ReportFiles<'a> = hashbrown::HashMap<&'a Utf8Path, BTreeSet<u32>>;

impl PropagationResult {
    pub(crate) fn has_entries(&self) -> bool {
        !self.blocking_reasons.is_empty() || !self.entries.is_empty()
    }

    // Only index source locations in files that could contribute to a route.
    // Follow all blocking alternatives before applying guards or selection.
    // A synthetic edge also attributes its invocation to the forwarder's file,
    // even if the forwarder itself has no outgoing blocking edge.
    pub(crate) fn report_files<'g>(&self, graph: &'g CallGraph) -> Option<ReportFiles<'g>> {
        // Public callers can supply their own materialized reasons.
        if !self.blocking_reasons.is_empty() {
            return None;
        }
        let mut files = ReportFiles::new();
        let mut include = |id: NodeId| {
            let node = &graph.nodes()[id.0];
            if let Some(location) = node.location {
                let (path, _) = node.identity.rsplit_once(':')?;
                files
                    .entry(Utf8Path::new(path))
                    .or_default()
                    .insert(location.start);
            }
            Some(())
        };
        let mut seen = vec![false; graph.nodes().len()];
        let mut stack: Vec<_> = self.entries.iter().flatten().copied().collect();
        while let Some(id) = stack.pop() {
            if std::mem::replace(&mut seen[id.0], true) {
                continue;
            }
            include(id)?;
            // Project edges are sorted by caller in CallGraph::finish_edges.
            let edges = graph.edges();
            let start = edges.partition_point(|edge| edge.from < id);
            for edge in edges[start..].iter().take_while(|edge| edge.from == id) {
                if !edge_is_protected(edge)
                    && matches!(
                        graph.nodes()[edge.to.0].blocking_status,
                        BlockingStatus::KnownBlocking | BlockingStatus::PropagatedBlocking
                    )
                {
                    if let Some(via) = edge.via {
                        include(via)?;
                    }
                    stack.push(edge.to);
                }
            }
        }
        for (_, path, _) in graph.stub_origins() {
            files.entry(path).or_default();
        }
        Some(files)
    }

    /// Stream the shortest reasons without retaining all of them before grouping.
    pub(crate) fn visit_reasons(
        &self,
        graph: &CallGraph,
        selected: Option<&[bool]>,
        mut visit: impl FnMut(NodeId, &BlockingReason),
    ) {
        for (&node, reasons) in &self.blocking_reasons {
            for reason in reasons {
                visit(node, reason);
            }
        }
        if self.blocking_reasons.is_empty() && !self.entries.is_empty() {
            explanations(graph, &self.entries, selected, |entry, reason| {
                visit(entry, &reason);
            });
        }
    }
}

// The graph is already in caller order. Store references together and one
// start offset per node, rather than allocating a vector for each caller.
struct Outgoing<'g> {
    edges: Vec<&'g CallEdge>,
    offsets: Vec<usize>,
}

impl<'g> Outgoing<'g> {
    fn new(graph: &'g CallGraph, include: impl Fn(&CallEdge) -> bool) -> Self {
        let mut edges = Vec::with_capacity(graph.edges().len());
        let mut sorted = true;
        let mut last = NodeId(0);
        for edge in graph.edges() {
            if include(edge) {
                sorted &= last <= edge.from;
                last = edge.from;
                edges.push(edge);
            }
        }
        if !sorted {
            // A graph assembled directly need not have called finish_edges.
            // Preserve traversal order within each caller in that case too.
            edges.sort_by_key(|e| e.from);
        }
        let mut outgoing = Self {
            edges,
            offsets: Vec::with_capacity(graph.nodes().len() + 1),
        };
        outgoing.index(graph.nodes().len());
        outgoing
    }

    fn index(&mut self, nodes: usize) {
        self.offsets.clear();
        for (i, edge) in self.edges.iter().enumerate() {
            if self.offsets.len() <= edge.from.0 {
                self.offsets.resize(edge.from.0 + 1, i);
            }
        }
        self.offsets.resize(nodes + 1, self.edges.len());
    }

    fn retain(&mut self, mut keep: impl FnMut(&CallEdge) -> bool) {
        let before = self.edges.len();
        self.edges.retain(|edge| keep(edge));
        if self.edges.len() != before {
            self.index(self.offsets.len() - 1);
        }
    }

    fn get(&self, id: usize) -> &[&'g CallEdge] {
        &self.edges[self.offsets[id]..self.offsets[id + 1]]
    }
}

fn transmits(graph: &CallGraph, edge: &CallEdge) -> bool {
    !edge_is_protected(edge)
        && graph.nodes()[edge.from.0].blocking_status != BlockingStatus::KnownNonBlocking
        && graph.nodes()[edge.to.0].blocking_status != BlockingStatus::KnownNonBlocking
}

// After propagation, routes can discard unresolved destinations once when
// building the index, instead of checking them on every visit to the caller.
fn route_edges(graph: &CallGraph) -> Outgoing<'_> {
    Outgoing::new(graph, |edge| {
        graph.nodes()[edge.to.0].blocking_status != BlockingStatus::Unknown
            && transmits(graph, edge)
    })
}

#[derive(Clone, Copy, Default)]
struct EntryPolicy {
    context: SourceContext,
    public: bool,
    independent: bool,
}

pub(crate) fn propagate_for_project(
    graph: &mut CallGraph,
    syntax_by_path: &BTreeMap<Utf8PathBuf, FileSyntax>,
    root: &Utf8Path,
    public_api: bool,
) -> PropagationResult {
    let mut policies = vec![EntryPolicy::default(); graph.nodes().len()];
    for (path, syntax) in syntax_by_path {
        if syntax.kind != FileKind::Source || !syntax.functions.iter().any(|f| f.is_async) {
            continue;
        }
        let context = SourceContext::from_path(&relative_path(path, root));
        let framework = framework_entries(syntax);
        let classes: BTreeSet<_> = syntax
            .classes
            .iter()
            .map(|c| c.qualified_name.as_str())
            .collect();
        for function in syntax.functions.iter().filter(|f| f.is_async) {
            let Some(id) = graph.node_id(&definition_key(path, function)) else {
                continue;
            };
            // Every enclosing scope must be a public class. A local coroutine
            // inside another function cannot be invoked as a module API.
            let name = function.qualified_name.as_str();
            // Public managers expose both hooks through Python's async-with
            // protocol even when an in-package caller uses that same API.
            let public_name = match name.rsplit_once('.') {
                Some((class, "__aenter__" | "__aexit__")) if graph.implicit_async.contains(&id) => {
                    class
                }
                _ => name,
            };
            let public = public_name.split('.').all(|part| !part.starts_with('_'))
                && name
                    .match_indices('.')
                    .all(|(end, _)| classes.contains(&name[..end]));
            policies[id.0] = EntryPolicy {
                context,
                public,
                independent: graph.submitted.contains(&id)
                    || framework.contains(&function.location.start)
                    || (public_api && public && context == SourceContext::Application),
            };
        }
    }
    propagate_with_entries(graph, false, |edge| {
        let callee = policies[edge.to.0];
        callee.independent || (callee.public && policies[edge.from.0].context != callee.context)
    })
}

fn propagate_for_report(graph: &mut CallGraph) -> PropagationResult {
    propagate_with_entries(graph, true, |_| false)
}

fn propagate_with_entries(
    graph: &mut CallGraph,
    include_structure: bool,
    independent: impl Fn(&CallEdge) -> bool,
) -> PropagationResult {
    let mut outgoing = Outgoing::new(graph, |edge| transmits(graph, edge));
    let filtered = outgoing.edges.len() != graph.edges().len();
    let nodes = graph.nodes().len();
    let mut blocking = vec![false; nodes];
    let mut component_of = vec![0; nodes];
    let mut sccs = Vec::new();
    // Tarjan emits sinks first. Classify each component as soon as it
    // leaves the stack. A project's private report needs only the minimum
    // member as an ordering key, even for a cycle containing sync helpers.
    visit_components(&outgoing, |component| {
        let key = component.iter().min().expect("nonempty component").0;
        let blocked = component.iter().any(|id| {
            graph.nodes()[id.0].blocking_status == BlockingStatus::KnownBlocking
                || outgoing.get(id.0).iter().any(|edge| blocking[edge.to.0])
        });
        for id in component {
            blocking[id.0] = blocked;
            component_of[id.0] = key;
        }
        if include_structure && !filtered {
            sccs.push(sorted_members(component));
        }
    });

    // An independent entry still transmits blocking to its callers. Ignore
    // incoming async calls only for root selection, after propagation.
    let mut split = false;
    outgoing.retain(|edge| {
        if edge.from != edge.to && graph.nodes()[edge.from.0].is_async && independent(edge) {
            split |= component_of[edge.from.0] == component_of[edge.to.0];
            return false;
        }
        true
    });
    if split {
        // A recursive edge was removed. Recompute membership in Tarjan
        // emission order, preserving ties between independent origins.
        let mut index = 0;
        visit_components(&outgoing, |component| {
            for id in component {
                component_of[id.0] = index;
            }
            index += 1;
        });
    }
    let entries = entry_groups(graph, &outgoing.edges, &component_of, &blocking);
    drop(outgoing);

    // Only the public graph API needs a second Tarjan pass for structural
    // cycles closed by protected edges, or the sorted condensation metadata.
    let condensation_edges = if include_structure {
        if filtered {
            sccs = tarjan_scc(graph);
        } else {
            sccs.sort_unstable_by_key(|component| component[0]);
        }
        index_components(&mut component_of, &sccs);
        condensed_edges(graph, &component_of)
    } else {
        Vec::new()
    };
    for (index, blocked) in blocking.into_iter().enumerate() {
        if blocked && graph.nodes()[index].blocking_status == BlockingStatus::Unknown {
            graph.set_blocking_status(NodeId(index), BlockingStatus::PropagatedBlocking);
        }
    }
    PropagationResult {
        sccs,
        condensation_edges,
        blocking_reasons: BTreeMap::new(),
        entries,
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

fn entry_groups(
    graph: &CallGraph,
    edges: &[&CallEdge],
    component_of: &[usize],
    blocking: &[bool],
) -> Vec<Vec<NodeId>> {
    let is_async = |id: NodeId| {
        let node = &graph.nodes()[id.0];
        node.is_async && node.location.is_some() && !graph.dependencies.contains(&id)
    };
    let mut nested = vec![false; graph.nodes().len()];
    for edge in edges {
        if is_async(edge.from)
            && is_async(edge.to)
            && component_of[edge.from.0] != component_of[edge.to.0]
        {
            nested[component_of[edge.to.0]] = true;
        }
    }
    // Order just the surviving async entries, not every declaration.
    let mut entries: Vec<_> = graph
        .nodes()
        .iter()
        .map(|node| node.id)
        .filter(|id| blocking[id.0] && !nested[component_of[id.0]] && is_async(*id))
        .collect();
    entries.sort_unstable_by_key(|id| (component_of[id.0], *id));
    entries
        .chunk_by(|a, b| component_of[a.0] == component_of[b.0])
        .map(<[NodeId]>::to_vec)
        .collect()
}

type Site = (NodeId, SourceLocation);
type Facts<'g> = Cow<'g, [(String, bool)]>;

// Reuse the literal bindings unless the callee also receives a parameter
// unchanged. Both the incoming value and the current branch imply facts.
fn callee_facts<'g>(edge: &'g CallEdge, incoming: &[(String, bool)]) -> Facts<'g> {
    let mut next = Cow::Borrowed(edge.bindings.as_slice());
    for (callee, caller) in &edge.forwarded {
        if let Some(path) = caller.strip_prefix('!') {
            let test = [(path.to_owned(), true)];
            let facts = [incoming, &edge.conditions].concat();
            if entails(&facts, &test) || contradicts(&facts, &test) {
                let result = contradicts(&facts, &test);
                next.to_mut().extend([
                    (format!("{callee} truth"), result),
                    (format!("{callee} equals {}", u8::from(result)), true),
                    (format!("{callee} types builtins.bool"), true),
                    (format!("{callee} is None"), false),
                ]);
            }
            continue;
        }
        for (name, value) in incoming.iter().chain(&edge.conditions) {
            if let Some(key) = forward(name, caller, callee) {
                next.to_mut().push((key, *value));
            }
        }
    }
    if let Cow::Owned(facts) = &mut next {
        facts.sort_unstable();
        facts.dedup();
    }
    next
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ExecutionContext {
    on_home_loop: bool,
    primed: bool,
}

impl ExecutionContext {
    // A bare property read in __init__ forces resolution. On subsequent
    // accesses, don't speculate that a cached registry must rebuild it.
    // Keep all explicit calls, including operations in the getter itself.
    fn enter(self, graph: &CallGraph, edge: &CallEdge) -> Self {
        let primed = self.primed
            || (edge.kind == EdgeKind::PropertyAccess
                && graph.primed.contains(&edge.to)
                && !graph.nodes()[edge.from.0]
                    .qualified_name
                    .ends_with(".__init__"));
        Self { primed, ..self }
    }
}

/// One predecessor per (callable, async intervention, parameter context).
/// A second sync call in the same coroutine is a separate intervention.
/// Reconverging paths beyond it still share the shortest explanation.
struct Trace<'g> {
    node: NodeId,
    facts: Facts<'g>,
    widened: bool,
    context: ExecutionContext,
    warm: u64,
    // A shorter path entirely outside the selection must not hide a
    // longer path through a selected file that reaches the same target.
    in_selection: bool,
    parent: Option<(usize, &'g CallEdge)>,
    // Previous visit to this node in the same intervention. Queue entries
    // own the argument facts, so the visited index need not clone them.
    previous: Option<std::num::NonZeroUsize>,
}

impl Trace<'_> {
    fn rules_out(&self, edge: &CallEdge) -> bool {
        (self.parent.is_some()
            && edge
                .conditions
                .iter()
                .any(|(key, _)| key == strato_ty_adapter::predicates::ENTRY_ONLY))
            || (self.context.primed
                && edge
                    .conditions
                    .iter()
                    .any(|(key, _)| key == strato_ty_adapter::predicates::COLD_FACTORY))
            || (self.context.on_home_loop
                && edge.conditions.iter().any(|(key, expected)| {
                    !expected && key == strato_ty_adapter::predicates::HOME_ASSISTANT_LOOP
                }))
            || contradicts(&self.facts, &edge.conditions)
    }

    fn entry(graph: &CallGraph, node: NodeId, in_selection: bool) -> Self {
        Self {
            node,
            facts: Facts::default(),
            widened: false,
            context: ExecutionContext {
                primed: false,
                on_home_loop: graph.home_assistant_entries.contains(&node),
            },
            warm: graph.caches.entry(node),
            in_selection,
            parent: None,
            previous: None,
        }
    }
}

/// Reuse the baseline SCC entry groups and transmitting edges across proposed
/// fixes. Removing synchronous calls can only shrink reachability, so the old
/// blocking flags remain a safe upper bound. A surviving route must still be
/// traced all the way to a known root, including branches absent from the
/// original shortest explanation.
pub(crate) struct RouteIndex<'g> {
    graph: &'g CallGraph,
    outgoing: Outgoing<'g>,
    groups: &'g [Vec<NodeId>],
    group_of: BTreeMap<NodeId, usize>,
}

impl<'g> RouteIndex<'g> {
    pub(crate) fn new(graph: &'g CallGraph, propagation: &'g PropagationResult) -> Self {
        let groups = &propagation.entries;
        let group_of = groups
            .iter()
            .enumerate()
            .flat_map(|(index, group)| group.iter().map(move |&entry| (entry, index)))
            .collect();
        Self {
            graph,
            outgoing: route_edges(graph),
            groups,
            group_of,
        }
    }

    /// Restrict work to groups intersecting the requested entries. Always start
    /// all members of a recursive group together to preserve attribution and
    /// deterministic shortest-path ties. Selection is independent of this filter.
    pub(crate) fn visit(
        &self,
        excluded: &BTreeSet<NodeId>,
        entries: Option<&BTreeSet<NodeId>>,
        selected: Option<&[bool]>,
        mut visit: impl FnMut(NodeId, &BlockingReason),
    ) {
        let emit = |entry, reason| visit(entry, &reason);
        if let Some(entries) = entries {
            let indices = entries
                .iter()
                .filter_map(|entry| self.group_of.get(entry).copied())
                .collect::<BTreeSet<_>>();
            let groups = indices.into_iter().map(|index| &self.groups[index]);
            trace_routes(self.graph, &self.outgoing, groups, excluded, selected, emit);
        } else {
            trace_routes(
                self.graph,
                &self.outgoing,
                self.groups,
                excluded,
                selected,
                emit,
            );
        }
    }
}

fn explanations(
    graph: &CallGraph,
    entries: &[Vec<NodeId>],
    selected: Option<&[bool]>,
    visit: impl FnMut(NodeId, BlockingReason),
) {
    let outgoing = route_edges(graph);
    trace_routes(graph, &outgoing, entries, &BTreeSet::new(), selected, visit);
}

// A synthetic callback edge bypasses the forwarder. Use the same first
// async-to-sync transition as the expanded diagnostic chain. Multiple awaits
// of an async forwarder can reach a single invocation inside its body.
fn callback_boundary(graph: &CallGraph, edge: &CallEdge) -> Option<Site> {
    let site = (edge.from, edge.location);
    let invocation = match edge.via.zip(edge.via_location) {
        Some((via, location)) if graph.nodes()[via.0].is_async => (via, location),
        Some(_) => return Some(site),
        None => site,
    };
    (!graph.nodes()[edge.to.0].is_async).then_some(invocation)
}

fn edge_priority(graph: &CallGraph, edge: &CallEdge) -> usize {
    if graph
        .repeats
        .contains(&(edge.from, edge.location.start, edge.to))
    {
        3
    } else {
        1
    }
}

// A proven type-specific branch can share a sink with a fallback whose
// local guards remain unknown. Move it past only those unresolved siblings,
// preserving the traversal order of all other callers.
fn prefer_proven_sibling(
    next: &mut [Trace<'_>],
    cursor: usize,
    edge: &CallEdge,
    facts: &[(String, bool)],
) {
    if next.len() < 2
        || facts.is_empty()
        || !strato_ty_adapter::predicates::proven_type_guard(facts, &edge.conditions)
    {
        return;
    }
    let mut index = next.len() - 1;
    while index > 0
        && let Some((parent, previous)) = next[index - 1].parent
        && parent == cursor
        && !entails(facts, &previous.conditions)
    {
        index -= 1;
    }
    next[index..].rotate_right(1);
}

// Only membership is relevant here. The pending queue decides visit order.
// A node normally has one context. Index additional contexts in the existing
// queue, whose entries remain live until this intervention finishes.
#[derive(Default)]
struct Visits {
    count: usize,
    last: Option<std::num::NonZeroUsize>,
}

impl Visits {
    fn admit(&mut self, trace: &mut Trace<'_>, queue: &[Trace<'_>]) -> bool {
        // Widen to an unknown input, never to a guessed dispatch target.
        if self.count >= 128 {
            trace.facts = Facts::default();
            trace.warm = 0;
            trace.widened = true;
        }
        let mut cursor = self.last;
        while let Some(index) = cursor {
            let other = &queue[index.get() - 1];
            if trace.in_selection == other.in_selection
                && trace.context == other.context
                && trace.warm == other.warm
                && trace.facts == other.facts
            {
                return false;
            }
            cursor = other.previous;
        }
        trace.previous = self.last;
        self.last = std::num::NonZeroUsize::new(queue.len() + 1);
        self.count += 1;
        true
    }
}

fn trace_routes<'a>(
    graph: &CallGraph,
    outgoing: &Outgoing<'_>,
    entries: impl IntoIterator<Item = &'a Vec<NodeId>>,
    excluded: &BTreeSet<NodeId>,
    selected: Option<&[bool]>,
    mut visit: impl FnMut(NodeId, BlockingReason),
) {
    let matches = |id: NodeId| selected.is_none_or(|nodes| nodes[id.0]);
    for group in entries {
        let initialized = graph.initialized_before(group);
        let mut queue = Vec::new();
        let mut visits = BTreeMap::<NodeId, Visits>::new();
        let mut reported = BTreeSet::new();
        let mut pending: BTreeMap<(Option<Site>, usize), Vec<Trace<'_>>> = BTreeMap::new();
        for &node in group {
            if excluded.contains(&node) {
                continue;
            }
            pending
                .entry((None, 0))
                .or_default()
                .push(Trace::entry(graph, node, matches(node)));
        }
        // Process all async prefixes first (None sorts before Some). Then
        // finish one intervention at a time, freeing its search state before
        // starting the next. Within each intervention, order by total depth
        // including the prefix so guard-dependent paths remain shortest.
        let mut active = None;
        let mut prefix_len = 0;
        while let Some(((boundary, depth), batch)) = pending.pop_first() {
            if active != boundary {
                queue.truncate(prefix_len);
                visits.clear();
                reported.clear();
                active = boundary;
            }
            for mut trace in batch {
                let node = trace.node;
                if !visits.entry(node).or_default().admit(&mut trace, &queue) {
                    continue;
                }
                let cursor = queue.len();
                queue.push(trace);
                for &edge in outgoing.get(node.0) {
                    let callee = &graph.nodes()[edge.to.0];
                    // A callback edge can bypass its forwarder in the adjacency
                    // list. Offloading the forwarder also removes that edge.
                    if initialized.skips(edge)
                        || excluded.contains(&edge.to)
                        || edge.via.is_some_and(|via| excluded.contains(&via))
                        || queue[cursor].rules_out(edge)
                    {
                        continue;
                    }
                    let Some(warm) = graph.caches.enter(queue[cursor].warm, edge) else {
                        continue;
                    };
                    let boundary = boundary.or_else(|| callback_boundary(graph, edge));
                    let in_selection = queue[cursor].in_selection
                        || matches(edge.to)
                        || edge.via.is_some_and(matches);
                    if callee.blocking_status == BlockingStatus::KnownBlocking {
                        let terminal = edge
                            .via
                            .zip(edge.via_location)
                            .unwrap_or((node, edge.location));
                        if in_selection
                            && reported.insert((boundary.unwrap_or(terminal), terminal, edge.to))
                        {
                            let (entry, reason) = explain(graph, edge, &queue, cursor);
                            visit(entry, reason);
                        }
                    } else {
                        // A completed forwarder takes one extra hop. Visit it
                        // first even on ties, retaining the direct path when
                        // guards, selection or exclusions rule that route out.
                        let step = edge_priority(graph, edge);
                        let next = pending.entry((boundary, depth + step)).or_default();
                        next.push(Trace {
                            node: edge.to,
                            context: queue[cursor].context.enter(graph, edge),
                            warm,
                            facts: callee_facts(edge, &queue[cursor].facts),
                            widened: queue[cursor].widened,
                            in_selection,
                            parent: Some((cursor, edge)),
                            previous: None,
                        });
                        prefer_proven_sibling(next, cursor, edge, &queue[cursor].facts);
                    }
                }
            }
            if boundary.is_none() {
                prefix_len = queue.len();
            }
        }
    }
}

fn explain<'g>(
    graph: &CallGraph,
    terminal: &'g CallEdge,
    queue: &[Trace<'g>],
    mut cursor: usize,
) -> (NodeId, BlockingReason) {
    let uncertainty = if queue[cursor].widened {
        Some("Argument analysis reached its per-call limit".to_owned())
    } else {
        terminal.conditions.iter().find_map(|(key, expected)| {
            let (param, val) = key.split_once(" equals ")?;
            (!*expected && !entails(&queue[cursor].facts, &[(key.clone(), false)]))
                .then(|| format!("This operation may wait when {param} differs from {val}"))
        })
    };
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
                conditional: false,
                is_async: forwarder.is_async,
                is_first_party: forwarder.location.is_some()
                    && !graph.dependencies.contains(&forwarder.id),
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
            conditional: queue[cursor].widened || !entails(&queue[cursor].facts, &edge.conditions),
            is_async: source.is_async,
            is_first_party: source.location.is_some() && !graph.dependencies.contains(&source.id),
        });
        let Some((index, previous)) = queue[cursor].parent else {
            break;
        };
        cursor = index;
        edge = previous;
    }
    chain_links.reverse();
    (
        edge.from,
        BlockingReason {
            root_cause: terminal.to,
            uncertainty,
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
    let outgoing = Outgoing::new(graph, |_| true);
    let mut sccs = Vec::new();
    visit_components(&outgoing, |scc| sccs.push(sorted_members(scc)));
    sccs.sort_unstable_by_key(|component| component[0]);
    sccs
}

fn sorted_members(component: &[NodeId]) -> Vec<NodeId> {
    let mut members = component.to_vec();
    members.sort_unstable();
    members
}

// Reuse DFS frames for each root. Visit each component as a slice of the
// active stack so even a forest of singletons needs no per-component heap
// allocation. Both sentinels exceed every possible index of a graph node.
fn visit_components(outgoing: &Outgoing<'_>, mut visit: impl FnMut(&[NodeId])) {
    const UNSEEN: usize = usize::MAX;
    const FINISHED: usize = usize::MAX - 1;
    let nodes = outgoing.offsets.len() - 1;
    let mut next = 0;
    let mut indices = vec![UNSEEN; nodes];
    let mut low = vec![0; nodes];
    let mut stack = Vec::new();
    let mut frames = Vec::new();
    for root in 0..nodes {
        if indices[root] != UNSEEN {
            continue;
        }
        frames.push((root, 0));
        while let Some((id, cursor)) = frames.last_mut() {
            let id = *id;
            if *cursor == 0 {
                indices[id] = next;
                low[id] = next;
                next += 1;
                stack.push(NodeId(id));
            }
            if let Some(edge) = outgoing.get(id).get(*cursor) {
                *cursor += 1;
                let child = edge.to.0;
                if indices[child] == UNSEEN {
                    frames.push((child, 0));
                } else {
                    // Edges into finished components cannot lower this link.
                    low[id] = low[id].min(indices[child]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(low[id]);
            }
            if low[id] == indices[id] {
                let mut start = stack.len();
                loop {
                    start -= 1;
                    let member = stack[start].0;
                    indices[member] = FINISHED;
                    if member == id {
                        break;
                    }
                }
                visit(&stack[start..]);
                stack.truncate(start);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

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
        graph.add_edge(edge(from, to, protected, start));
    }

    fn edge(from: NodeId, to: NodeId, protected: bool, start: u32) -> CallEdge {
        CallEdge {
            conditions: Vec::new(),
            bindings: Vec::new(),
            forwarded: Vec::new(),
            from,
            to,
            kind: EdgeKind::DirectCall,
            location: loc(start),
            in_executor: protected,
            via: None,
            via_location: None,
            protected,
        }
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

    fn routes(
        index: &super::RouteIndex<'_>,
        excluded: &[NodeId],
        entries: Option<&[NodeId]>,
        selected: Option<&[bool]>,
    ) -> Vec<(NodeId, Vec<String>)> {
        let mut results = Vec::new();
        let requested = entries.map(|ids| ids.iter().copied().collect::<BTreeSet<_>>());
        index.visit(
            &excluded.iter().copied().collect(),
            requested.as_ref(),
            selected,
            |entry, reason| {
                let chain = reason
                    .chain_links
                    .iter()
                    .map(|link| link.function_name.clone())
                    .collect();
                results.push((entry, chain));
            },
        );
        results
    }

    #[test]
    fn source_context_uses_whole_path_components_and_test_file_conventions() {
        use super::SourceContext::{self, Application, Example, Test};

        for (path, expected) in [
            ("contest/examples.py", Example),
            ("examples/client.py", Example),
            ("examples/test_client.py", Test),
            ("src/tests/support.py", Test),
            ("src\\test\\client.py", Test),
            ("src/client_test.py", Test),
            ("src/conftest.py", Test),
            ("src/latest.py", Application),
            ("src/examples_client/contest.py", Application),
        ] {
            assert_eq!(SourceContext::from_path(path), expected, "{path}");
        }
    }

    #[test]
    fn private_entries_use_the_smallest_member_even_if_it_is_synchronous() {
        let mut graph = CallGraph::default();
        let helper = function(&mut graph, "helper", false, BlockingStatus::Unknown, 0);
        let other = function(&mut graph, "other", true, BlockingStatus::Unknown, 1);
        let left = function(&mut graph, "left", true, BlockingStatus::Unknown, 2);
        let right = function(&mut graph, "right", true, BlockingStatus::Unknown, 3);
        let sink = external(&mut graph, "sleep", BlockingStatus::KnownBlocking);
        let unused = function(&mut graph, "unused", true, BlockingStatus::Unknown, 4);
        // Interleave callers and leave the two trailing nodes without edges.
        call(&mut graph, right, helper, false, 5);
        call(&mut graph, other, sink, false, 6);
        call(&mut graph, left, right, false, 7);
        call(&mut graph, helper, left, false, 8);
        call(&mut graph, left, sink, false, 9);
        call(&mut graph, other, right, true, 10);
        let result = super::propagate_with_entries(&mut graph, false, |_| false);
        assert_eq!(result.entries, [vec![left, right], vec![other]]);
        assert_eq!(result.sccs, Vec::<Vec<super::NodeId>>::new());
        assert_eq!(
            result.condensation_edges,
            Vec::<super::CondensedEdge>::new()
        );
        assert_eq!(
            tarjan_scc(&graph),
            [
                vec![helper, left, right],
                vec![other],
                vec![sink],
                vec![unused]
            ]
        );
        assert_eq!(
            graph.nodes()[unused.0].blocking_status,
            BlockingStatus::Unknown
        );
    }

    #[test]
    fn splitting_a_recursive_entry_preserves_sink_first_order() {
        let mut graph = CallGraph::default();
        let a = function(&mut graph, "a", true, BlockingStatus::Unknown, 0);
        let b = function(&mut graph, "b", true, BlockingStatus::Unknown, 1);
        let helper = function(&mut graph, "helper", false, BlockingStatus::Unknown, 2);
        let sink = external(&mut graph, "sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, a, helper, false, 3);
        call(&mut graph, helper, b, false, 4);
        call(&mut graph, b, a, false, 5);
        call(&mut graph, b, sink, false, 6);
        graph.finish_edges();
        // Ignore the recursive edge only while choosing entries. The sync
        // intermediary leaves both origins independent, with b visited first.
        let result = super::propagate_with_entries(&mut graph, false, |edge| edge.to == a);
        assert_eq!(result.entries, [vec![b], vec![a]]);
        assert_eq!(tarjan_scc(&graph), [vec![a, b, helper], vec![sink]]);
    }

    #[test]
    fn independent_entries_in_a_cycle_preserve_structural_components_and_full_routes() {
        let mut graph = CallGraph::default();
        let app = function(&mut graph, "send", true, BlockingStatus::Unknown, 1);
        let test = function(&mut graph, "test_send", true, BlockingStatus::Unknown, 2);
        let sink = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, app, test, false, 3);
        call(&mut graph, test, app, false, 4);
        call(&mut graph, app, sink, false, 5);
        let result = super::propagate_with_entries(&mut graph, true, |edge| {
            edge.to == test || edge.to == app
        });
        assert_eq!(result.sccs, tarjan_scc(&graph));
        assert_eq!(result.condensation_edges.len(), 1);
        let index = super::RouteIndex::new(&graph, &result);
        let mut paths = routes(&index, &[], None, None);
        paths.sort();
        assert_eq!(
            paths,
            [
                (app, vec!["send".to_string()]),
                (test, vec!["test_send".to_string(), "send".to_string()])
            ]
        );
    }

    #[test]
    fn route_index_finds_hidden_paths_and_respects_selection_in_cycles() {
        let mut graph = CallGraph::default();
        let handler = function(&mut graph, "handler", true, BlockingStatus::Unknown, 1);
        let dispatch = function(&mut graph, "dispatch", false, BlockingStatus::Unknown, 2);
        let left = function(&mut graph, "left", false, BlockingStatus::Unknown, 3);
        let right = function(&mut graph, "right", false, BlockingStatus::Unknown, 4);
        let shared = function(&mut graph, "shared", false, BlockingStatus::Unknown, 5);
        let sink = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, handler, dispatch, false, 6);
        call(&mut graph, dispatch, left, false, 7);
        call(&mut graph, dispatch, right, false, 8);
        call(&mut graph, dispatch, shared, true, 9);
        call(&mut graph, left, shared, false, 10);
        call(&mut graph, right, dispatch, false, 11);
        call(&mut graph, right, shared, false, 12);
        call(&mut graph, shared, sink, false, 13);
        graph.finish_edges();

        let result = super::propagate_for_report(&mut graph);
        let index = super::RouteIndex::new(&graph, &result);
        let baseline = routes(&index, &[], None, None);
        assert_eq!(baseline.len(), 1);
        assert_eq!(baseline[0].1, ["handler", "dispatch", "left", "shared"]);
        let alternate = routes(&index, &[left], None, None);
        assert_eq!(alternate.len(), 1);
        assert_eq!(alternate[0].1, ["handler", "dispatch", "right", "shared"]);
        assert_eq!(routes(&index, &[left, right], None, None), []);
        assert_eq!(routes(&index, &[shared], None, None), []);
        let mut selected = vec![false; graph.nodes().len()];
        selected[left.0] = true;
        assert_eq!(routes(&index, &[left], None, Some(&selected)), []);
        assert_eq!(routes(&index, &[], None, None), baseline);
    }

    #[test]
    fn route_index_checks_guard_facts_on_the_remaining_paths() {
        let mut graph = CallGraph::default();
        let off = function(&mut graph, "off", true, BlockingStatus::Unknown, 1);
        let on = function(&mut graph, "on", true, BlockingStatus::Unknown, 2);
        let outer = function(&mut graph, "outer", false, BlockingStatus::Unknown, 3);
        let inner = function(&mut graph, "inner", false, BlockingStatus::Unknown, 4);
        let always = function(&mut graph, "always", false, BlockingStatus::Unknown, 5);
        let sink = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        for (entry, flag) in [(off, false), (on, true)] {
            graph.add_edge(CallEdge {
                bindings: vec![("enabled".into(), flag)],
                ..edge(entry, outer, false, 6)
            });
        }
        call(&mut graph, outer, always, false, 7);
        call(&mut graph, always, sink, false, 8);
        graph.add_edge(CallEdge {
            forwarded: vec![("check".into(), "enabled".into())],
            ..edge(outer, inner, false, 9)
        });
        graph.add_edge(CallEdge {
            conditions: vec![("check".into(), true)],
            ..edge(inner, sink, false, 10)
        });

        let result = super::propagate_for_report(&mut graph);
        let index = super::RouteIndex::new(&graph, &result);
        assert_eq!(routes(&index, &[], None, None).len(), 3);
        let remaining = routes(&index, &[always], None, None);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].0, on);
        assert_eq!(remaining[0].1, ["on", "outer", "inner"]);
    }

    #[test]
    fn route_index_respects_forwarders_and_visits_whole_async_groups_once() {
        let mut graph = CallGraph::default();
        let a = function(&mut graph, "a", true, BlockingStatus::Unknown, 1);
        let b = function(&mut graph, "b", true, BlockingStatus::Unknown, 2);
        let c = function(&mut graph, "c", true, BlockingStatus::Unknown, 3);
        let via = function(&mut graph, "invoke", false, BlockingStatus::Unknown, 4);
        let sink = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, a, b, false, 5);
        call(&mut graph, b, a, false, 6);
        call(&mut graph, a, sink, false, 7);
        graph.add_edge(CallEdge {
            via: Some(via),
            via_location: Some(loc(9)),
            ..edge(b, sink, false, 8)
        });
        call(&mut graph, c, sink, false, 10);

        let result = propagate_blocking(&mut graph);
        let index = super::RouteIndex::new(&graph, &result);
        assert_eq!(routes(&index, &[], None, None).len(), 3);
        assert_eq!(routes(&index, &[], Some(&[]), None), []);
        let group = routes(&index, &[], Some(&[a]), None);
        assert_eq!(group.len(), 2);
        assert_eq!(group[1].1, ["b", "invoke"]);
        assert_eq!(routes(&index, &[], Some(&[a, b]), None), group);
        assert_eq!(routes(&index, &[via], Some(&[b]), None), group[..1]);
        let mut selected = vec![false; graph.nodes().len()];
        selected[via.0] = true;
        assert_eq!(routes(&index, &[], None, Some(&selected)), group[1..]);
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
    fn reconverging_paths_only_multiply_for_distinct_async_interventions() {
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
        assert_eq!(reasons.len(), 3);
        let by_site = reasons
            .iter()
            .map(|reason| {
                (
                    reason.chain_links[0].call_site_location.unwrap().start,
                    reason.chain_links.len(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(by_site, BTreeMap::from([(1, 32), (3, 31), (4, 31)]));
    }

    #[test]
    fn visits_keep_distinct_contexts_and_widen_only_after_the_limit() {
        let mut graph = CallGraph::default();
        let entry = function(&mut graph, "run", true, BlockingStatus::Unknown, 0);
        let mut visits = super::Visits::default();
        let mut queue = Vec::new();
        for i in 0..=128 {
            let mut trace = super::Trace::entry(&graph, entry, true);
            trace.facts = super::Facts::Owned(vec![(format!("x equals {i}"), true)]);
            trace.warm = 1;
            assert!(visits.admit(&mut trace, &queue));
            assert_eq!(trace.widened, i == 128);
            queue.push(trace);
            // A duplicate must not consume any of the 128 distinct slots.
            let mut duplicate = super::Trace::entry(&graph, entry, true);
            duplicate.facts = queue[0].facts.clone();
            duplicate.warm = 1;
            if i == 127 {
                continue;
            }
            assert!(!visits.admit(&mut duplicate, &queue));
        }
        let mut other = super::Trace::entry(&graph, entry, false);
        assert!(visits.admit(&mut other, &queue));
        assert!(other.widened);
        assert_eq!(other.warm, 0);
        assert!(other.facts.is_empty());
    }

    #[test]
    fn streaming_reports_visit_each_intervention_without_storing_the_product() {
        let mut graph = CallGraph::default();
        let outer = function(&mut graph, "outer", true, BlockingStatus::Unknown, 0);
        let inner = function(&mut graph, "inner", true, BlockingStatus::Unknown, 1);
        let helper = function(&mut graph, "helper", false, BlockingStatus::Unknown, 2);
        let sleep = external(&mut graph, "time.sleep", BlockingStatus::KnownBlocking);
        call(&mut graph, outer, inner, false, 3);
        for i in 0..100 {
            call(&mut graph, inner, helper, false, 10 + i);
            call(&mut graph, helper, sleep, false, 110 + i);
        }
        graph.finish_edges();
        let result = super::propagate_for_report(&mut graph);
        assert!(result.blocking_reasons.is_empty());
        let mut counts = BTreeMap::new();
        result.visit_reasons(&graph, None, |entry, reason| {
            assert_eq!(entry, outer);
            assert_eq!(reason.chain_links.len(), 3);
            let intervention = reason.chain_links[1].call_site_location.unwrap();
            *counts.entry(intervention).or_insert(0) += 1;
        });
        assert_eq!(counts.len(), 100);
        assert!(counts.values().all(|&n| n == 100));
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
