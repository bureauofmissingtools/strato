//! Track guaranteed imports separately from possible execution edges. Two
//! async entries can reach the same helper with different modules loaded.

use super::{CallEdge, CallGraph, EdgeKind, NodeId};
use crate::types::SemanticFacts;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Imports {
    owners: BTreeMap<NodeId, NodeId>,
    dependencies: BTreeMap<NodeId, Vec<NodeId>>,
}

pub(crate) struct Initialized<'a> {
    imports: &'a Imports,
    group: &'a [NodeId],
    known: OnceCell<BTreeSet<NodeId>>,
}

impl Initialized<'_> {
    pub(crate) fn skips(&self, edge: &CallEdge) -> bool {
        // Most paths never encounter a potentially blocking import.
        if edge.kind != EdgeKind::ModuleImport {
            return false;
        }
        self.known
            .get_or_init(|| {
                // Async cycles can have several entry functions. Suppress an
                // import only when every member requires its initialization.
                let mut entries = self.group.iter().map(|&id| self.imports.loaded(id));
                let mut known = entries.next().unwrap_or_default();
                for other in entries {
                    known.retain(|id| other.contains(id));
                }
                known
            })
            .contains(&edge.to)
    }
}

impl Imports {
    fn loaded(&self, entry: NodeId) -> BTreeSet<NodeId> {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<_> = self.owners.get(&entry).copied().into_iter().collect();
        while let Some(module) = stack.pop() {
            if seen.insert(module)
                && let Some(deps) = self.dependencies.get(&module)
            {
                stack.extend(deps);
            }
        }
        seen
    }
}

impl CallGraph {
    pub(crate) fn index_imports(&mut self, facts: &SemanticFacts) {
        if !self
            .edges
            .iter()
            .any(|edge| edge.kind == EdgeKind::ModuleImport)
        {
            return;
        }
        let modules: BTreeMap<_, _> = self
            .nodes
            .iter()
            .filter_map(|node| Some((node.identity.strip_suffix(":<module>@0")?, node.id)))
            .collect();
        for (path, deps) in &facts.startup_imports {
            if let Some(&id) = modules.get(path.as_str()) {
                let targets = deps
                    .iter()
                    .filter_map(|dep| modules.get(dep.as_str()).copied())
                    .collect();
                self.imports.dependencies.insert(id, targets);
            }
        }
        for node in &self.nodes {
            if node.is_async
                && let Some((path, _)) = node.identity.rsplit_once(':')
                && let Some(&owner) = modules.get(path)
            {
                self.imports.owners.insert(node.id, owner);
            }
        }
    }

    pub(crate) fn initialized_before<'a>(&'a self, group: &'a [NodeId]) -> Initialized<'a> {
        Initialized {
            imports: &self.imports,
            group,
            known: OnceCell::new(),
        }
    }
}
