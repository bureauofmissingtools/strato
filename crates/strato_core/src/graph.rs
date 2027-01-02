//! Deterministic callable-level call graph data model.

mod caches;
mod imports;

use std::{collections::BTreeMap, hash::BuildHasher};

use hashbrown::{DefaultHashBuilder, HashTable, hash_table::Entry};

use crate::types::SourceLocation;

/// Stable graph node identifier assigned in deterministic node order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct NodeId(pub usize);

/// Callable categories represented by the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CallableKind {
    /// Top-level or nested synchronous function.
    Function,
    /// Top-level or nested asynchronous function.
    AsyncFunction,
    /// Instance method.
    Method,
    /// Asynchronous instance method.
    AsyncMethod,
    /// Property getter.
    Property,
    /// Property setter.
    PropertySetter,
    /// Property deleter.
    PropertyDeleter,
    /// Class method.
    ClassMethod,
    /// Static method.
    StaticMethod,
    /// Lambda callable.
    Lambda,
    /// Python dunder method.
    DunderMethod,
}

/// Blocking state owned by graph/annotation/propagation phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BlockingStatus {
    /// No blocking information is known yet.
    Unknown,
    /// Explicitly known blocking root.
    KnownBlocking,
    /// Explicitly known non-blocking root.
    KnownNonBlocking,
    /// Blocking inferred by later propagation.
    PropagatedBlocking,
}

/// One callable graph node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallGraphNode {
    /// Stable node id.
    pub id: NodeId,
    /// Module-scoped stable identity used for graph lookup.
    pub identity: String,
    /// Deterministic callable name for display.
    pub qualified_name: String,
    /// Callable kind.
    pub kind: CallableKind,
    /// Whether the callable is asynchronous.
    pub is_async: bool,
    /// Source location, absent for external phantom nodes.
    pub location: Option<SourceLocation>,
    /// Current blocking status.
    pub blocking_status: BlockingStatus,
}

/// Edge mechanism between two callable nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EdgeKind {
    /// A first import may execute this module body.
    ModuleImport,
    /// Direct function call.
    DirectCall,
    /// Method invocation.
    MethodCall,
    /// Property getter access.
    PropertyAccess,
    /// Implicit dunder operation.
    ImplicitDunder,
    /// Super method call.
    SuperCall,
    /// Decorator application.
    DecoratorCall,
}

/// One directed call edge.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CallEdge {
    /// Caller node id.
    pub from: NodeId,
    /// Callee node id.
    pub to: NodeId,
    /// Edge mechanism.
    pub kind: EdgeKind,
    /// Source location for the call/access.
    pub location: SourceLocation,
    /// True when the edge is protected by an executor wrapper.
    pub in_executor: bool,
    /// Wrapper node or phantom node used for attribution.
    pub via: Option<NodeId>,
    /// Invocation site inside a callback forwarder, in the forwarder file.
    pub via_location: Option<SourceLocation>,
    /// True for synthetic executor-protected callable-argument edges.
    pub protected: bool,
    /// Predicates of the caller required for the edge to execute.
    pub conditions: Vec<(String, bool)>,
    /// Parameter facts passed to the target by this call.
    pub bindings: Vec<(String, bool)>,
    /// Callee parameter supplied by an unchanged caller parameter.
    pub forwarded: Vec<(String, String)>,
}

// The index stores only ordinals. The canonical strings live on the
// nodes, so a long module path is never allocated twice for lookup.
#[derive(Debug, Clone, Default)]
struct Declarations {
    nodes: Vec<CallGraphNode>,
    by_identity: HashTable<NodeId>,
    hasher: DefaultHashBuilder,
}

// The lookup table is derived solely from the ordered declarations. Its
// randomized bucket assignment must not affect equality or iteration.
impl PartialEq for Declarations {
    fn eq(&self, other: &Self) -> bool {
        self.nodes == other.nodes
    }
}

impl Eq for Declarations {}

/// Deterministic call graph.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallGraph {
    imports: imports::Imports,
    pub(crate) caches: caches::Caches,
    pub(crate) primed: std::collections::BTreeSet<NodeId>,
    // Later direct receiver calls preceded by a first-use forwarder.
    pub(super) repeats: std::collections::BTreeSet<(NodeId, u32, NodeId)>,
    declarations: Declarations,
    stub_origins: BTreeMap<NodeId, (camino::Utf8PathBuf, SourceLocation)>,
    edges: Vec<CallEdge>,
    database_names: BTreeMap<NodeId, String>,
    pub(crate) reasons: BTreeMap<NodeId, String>,
    // Only the entry determines the ambient loop. Calling into framework
    // code from another application does not change threads.
    pub(crate) home_assistant_entries: std::collections::BTreeSet<NodeId>,
    pub(crate) implicit_async: std::collections::BTreeSet<NodeId>,
    pub(crate) submitted: std::collections::BTreeSet<NodeId>,
    pub(crate) dependencies: std::collections::BTreeSet<NodeId>,
}

impl CallGraph {
    pub(crate) fn reserve_declarations(&mut self, count: usize) {
        let Declarations {
            nodes,
            by_identity,
            hasher,
        } = &mut self.declarations;
        // Leave space for external blocking roots. An exact declaration
        // reservation otherwise doubles the full allocation for one alias.
        nodes.reserve(count + count.min(128));
        by_identity.reserve(count, |id| hasher.hash_one(&nodes[id.0].identity));
    }

    /// Returns all nodes in stable id order.
    #[must_use]
    pub fn nodes(&self) -> &[CallGraphNode] {
        &self.declarations.nodes
    }

    /// Returns all edges in deterministic order.
    #[must_use]
    pub fn edges(&self) -> &[CallEdge] {
        &self.edges
    }

    /// Returns the exact node, or a unique display name for inspection.
    /// Only the strict identity index is used when constructing edges.
    #[must_use]
    pub fn node(&self, key: &str) -> Option<&CallGraphNode> {
        if let Some(id) = self.node_id(key) {
            return self.nodes().get(id.0);
        }
        let mut matches = self
            .nodes()
            .iter()
            .filter(|node| node.qualified_name == key);
        let only = matches.next()?;
        matches.next().is_none().then_some(only)
    }

    /// Returns a node id by lookup key.
    #[must_use]
    pub fn node_id(&self, key: &str) -> Option<NodeId> {
        let declarations = &self.declarations;
        declarations
            .by_identity
            .find(declarations.hasher.hash_one(key), |id| {
                declarations.nodes[id.0].identity == key
            })
            .copied()
    }

    pub(crate) fn add_node(
        &mut self,
        qualified_name: String,
        kind: CallableKind,
        is_async: bool,
        location: Option<SourceLocation>,
        blocking_status: BlockingStatus,
    ) -> NodeId {
        self.add_node_with_identity(
            qualified_name.clone(),
            qualified_name,
            kind,
            is_async,
            location,
            blocking_status,
        )
    }

    pub(crate) fn add_node_with_identity(
        &mut self,
        identity: String,
        qualified_name: String,
        kind: CallableKind,
        is_async: bool,
        location: Option<SourceLocation>,
        blocking_status: BlockingStatus,
    ) -> NodeId {
        let Declarations {
            nodes,
            by_identity,
            hasher,
        } = &mut self.declarations;
        let entry = match by_identity.entry(
            hasher.hash_one(&identity),
            |id| nodes[id.0].identity == identity,
            |id| hasher.hash_one(&nodes[id.0].identity),
        ) {
            Entry::Occupied(entry) => return *entry.get(),
            Entry::Vacant(entry) => entry,
        };
        let id = NodeId(nodes.len());
        nodes.push(CallGraphNode {
            id,
            identity,
            qualified_name,
            kind,
            is_async,
            location,
            blocking_status,
        });
        entry.insert(id);

        id
    }

    pub(crate) fn record_stub_origin(
        &mut self,
        id: NodeId,
        origin: (camino::Utf8PathBuf, SourceLocation),
    ) {
        self.stub_origins.insert(id, origin);
    }

    pub(crate) fn stub_origins(
        &self,
    ) -> impl Iterator<Item = (&str, &camino::Utf8Path, SourceLocation)> {
        self.stub_origins.iter().map(|(id, (path, location))| {
            (
                self.nodes()[id.0].identity.as_str(),
                path.as_path(),
                *location,
            )
        })
    }

    /// Record the fully qualified database match independently of display aliases.
    pub(crate) fn set_database_name(&mut self, id: NodeId, name: String) {
        self.database_names.insert(id, name);
    }

    pub(crate) fn database_name(&self, id: NodeId) -> &str {
        self.database_names
            .get(&id)
            .unwrap_or(&self.nodes()[id.0].qualified_name)
    }

    pub(crate) fn add_edge(&mut self, edge: CallEdge) {
        self.edges.push(edge);
    }

    /// Join a worker's edges in file order. Workers share the first
    /// `base` node IDs and assign temporary IDs above that boundary to
    /// external aliases, in local first-use order. Resolve those aliases
    /// centrally so that the first occurrence always wins.
    pub(super) fn join_edges(&mut self, base: usize, part: Self) {
        let mapped = part
            .declarations
            .nodes
            .into_iter()
            .map(|node| {
                self.add_node_with_identity(
                    node.identity,
                    node.qualified_name,
                    node.kind,
                    node.is_async,
                    node.location,
                    node.blocking_status,
                )
            })
            .collect::<Vec<_>>();
        let remap = |id: NodeId| if id.0 < base { id } else { mapped[id.0 - base] };
        for (id, reason) in part.reasons {
            self.reasons.insert(remap(id), reason);
        }
        for (id, origin) in part.stub_origins {
            self.record_stub_origin(remap(id), origin);
        }
        self.implicit_async
            .extend(part.implicit_async.into_iter().map(remap));
        self.edges.extend(part.edges.into_iter().map(|mut edge| {
            edge.from = remap(edge.from);
            edge.to = remap(edge.to);
            edge.via = edge.via.map(remap);
            edge
        }));
    }

    pub(super) fn reserve_edges(&mut self, count: usize) {
        self.edges.reserve(count);
    }

    /// Canonicalize once after all files have contributed their semantic edges.
    pub(crate) fn finish_edges(&mut self) {
        self.edges.sort_unstable();
        self.edges.dedup();
    }

    pub(crate) fn set_blocking_status(&mut self, id: NodeId, status: BlockingStatus) {
        if let Some(node) = self.declarations.nodes.get_mut(id.0) {
            node.blocking_status = status;
        }
    }

    /// Deterministic node snapshot useful for tests and evidence.
    #[must_use]
    pub fn node_snapshots(&self) -> Vec<String> {
        self.nodes()
            .iter()
            .map(|node| {
                format!(
                    "{} [{:?} async={} status={:?} location={}]",
                    node.qualified_name,
                    node.kind,
                    node.is_async,
                    node.blocking_status,
                    node.location.map_or_else(
                        || "-".to_string(),
                        |location| format!("{}..{}", location.start, location.end)
                    )
                )
            })
            .collect()
    }

    /// Deterministic edge snapshot useful for tests and evidence.
    #[must_use]
    pub fn edge_snapshots(&self) -> Vec<String> {
        self.edges
            .iter()
            .map(|edge| {
                let from = &self.nodes()[edge.from.0].qualified_name;
                let to = &self.nodes()[edge.to.0].qualified_name;
                let via = edge.via.map_or_else(
                    || "-".to_string(),
                    |id| self.nodes()[id.0].qualified_name.clone(),
                );
                format!(
                    "{from} -> {to} [{:?} executor={} via={} protected={}]",
                    edge.kind, edge.in_executor, via, edge.protected
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{BlockingStatus, CallGraph, CallableKind, NodeId};

    #[test]
    fn declaration_lookup_survives_growth_duplicate_names_and_cloning() {
        let build = || {
            let mut graph = CallGraph::default();
            graph.reserve_declarations(2);
            for i in 0..128 {
                let id = graph.add_node_with_identity(
                    format!("/pkg/submodule_{i}.py:run@1"),
                    "run".to_owned(),
                    CallableKind::Function,
                    false,
                    None,
                    BlockingStatus::Unknown,
                );
                assert_eq!(id, NodeId(i));
            }
            graph
        };
        let graph = build();
        assert_eq!(graph, build());
        let mut copy = graph.clone();
        assert!(copy.node("run").is_none());
        for node in graph.nodes() {
            assert_eq!(copy.node(&node.identity), Some(node));
            assert_eq!(
                copy.add_node(
                    node.identity.clone(),
                    CallableKind::Method,
                    true,
                    None,
                    BlockingStatus::KnownBlocking
                ),
                node.id
            );
        }
        assert_eq!(graph, copy);
    }
}
