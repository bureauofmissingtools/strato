//! Evidence for modeled synchronous APIs when library source is selected.
//! A matching module or method name alone never overrides a project body.

use std::collections::BTreeMap;

use camino::Utf8PathBuf;
use strato_ty_adapter::predicates::{entails, only_opaque};

use crate::{
    graph::{BlockingStatus, CallGraph, CallableKind, EdgeKind, NodeId},
    types::{BlockingDatabase, FileSyntax, SemanticFacts, definition_key},
};

pub(crate) fn apply(
    graph: &mut CallGraph,
    syntax: &BTreeMap<Utf8PathBuf, FileSyntax>,
    facts: &SemanticFacts,
    db: &BlockingDatabase,
) {
    for (from, to) in super::CATALOG
        .values()
        .flat_map(|lib| &lib.source_delegates)
    {
        let Some(public) = db.canonical_name(from) else {
            continue;
        };
        if db.canonical_name(to).is_none() {
            continue;
        }
        let implementation = |name| implementation(graph, syntax, facts, name);
        if let (Some(entry), Some(delegate)) = (implementation(from), implementation(to))
            && delegates(graph, entry, delegate)
        {
            graph.set_database_name(entry, public.to_owned());
            graph.set_blocking_status(entry, BlockingStatus::KnownBlocking);
        }
    }
}

fn implementation(
    graph: &CallGraph,
    syntax: &BTreeMap<Utf8PathBuf, FileSyntax>,
    facts: &SemanticFacts,
    name: &str,
) -> Option<NodeId> {
    let (owner, member) = name.rsplit_once('.')?;
    let (module, class) = owner.rsplit_once('.')?;
    let mut result = None;
    for (path, m) in &facts.module_names {
        if m != module {
            continue;
        }
        for f in &syntax.get(path)?.functions {
            if f.qualified_name.rsplit_once('.') != Some((class, member))
                || !f.decorators.is_empty()
                || f.is_async
            {
                continue;
            }
            let id = graph.node_id(&definition_key(path, f))?;
            let node = &graph.nodes()[id.0];
            if node.kind != CallableKind::Method
                || node.blocking_status != BlockingStatus::Unknown
                || result.replace(id).is_some()
            {
                return None;
            }
        }
    }
    result
}

fn delegates(graph: &CallGraph, entry: NodeId, delegate: NodeId) -> bool {
    let calls = |id| {
        let edges = graph.edges();
        let start = edges.partition_point(|e| e.from < id);
        edges[start..]
            .iter()
            .take_while(move |e| e.from == id)
            .filter(|e| {
                !e.protected
                    && !e.in_executor
                    && e.via.is_none()
                    && matches!(e.kind, EdgeKind::DirectCall | EdgeKind::MethodCall)
            })
    };
    let owner = |id: NodeId| {
        graph.nodes()[id.0]
            .identity
            .rsplit_once('.')
            .map(|(name, _)| name)
    };
    // The delegated implementation must itself pass its receiver on to a
    // synchronous project operation. An empty shim or a local method merely
    // preparing an in-memory value does not establish this API contract.
    calls(delegate).any(|edge| {
        let target = &graph.nodes()[edge.to.0];
        target.location.is_some()
            && !target.is_async
            && edge.forwarded.iter().any(|(_, source)| source == "self")
    }) && calls(entry).any(|e| {
        let helper = &graph.nodes()[e.to.0];
        e.conditions.is_empty()
            && (e.to == delegate
                || (helper.kind == CallableKind::Method
                    && helper.blocking_status == BlockingStatus::Unknown
                    && owner(entry) == owner(e.to)
                    && calls(e.to).any(|inner| {
                        inner.to == delegate
                            && inner.conditions.iter().all(|condition| {
                                let guard = std::slice::from_ref(condition);
                                only_opaque(guard) || entails(&e.bindings, guard)
                            })
                    })))
    })
}
